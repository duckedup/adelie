//! `Txn`: a multi-statement transaction over the store (SPEC §6). Rows and DDL stay private to
//! the transaction until `commit` publishes them as one manifest version; a table changed
//! destructively since `BEGIN` makes the commit fail with `TxnConflict`, never merge.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use crate::exec::{Batch, kernels};
use crate::storage::manifest::{
    self, Commit, Edit, Manifest, Predicate, SegmentEntry, Snapshot, TableEntry, TableName,
};

use super::scan::tombstone_keep_mask;
use super::{
    Error, Shared, State, Store, TableSpec, View, check_schema, check_spec, fail, flush, now_ms,
};

type Buffered = BTreeMap<TableName, Vec<Arc<Batch>>>;

/// Segments this commit wrote, per table, with the directory they went to.
type Written = BTreeMap<TableName, (String, Vec<SegmentEntry>)>;

const MAX_ATTEMPTS: usize = 64;

/// An open transaction. Borrows the `Store`, so the store cannot close while one is open.
pub struct Txn<'s> {
    store: &'s Store,
    /// The `BEGIN` snapshot, registered in `shared.live` like `Store::snapshot`.
    base: Arc<Snapshot>,
    /// `base` plus this transaction's DDL and tombstones, its version kept at `base`'s.
    work: Arc<Snapshot>,
    /// `CreateTable` / `DropTable` / `AddTombstone`, in statement order.
    ops: Vec<Edit>,
    /// Rows for each table's current incarnation. Never `State.pending`.
    buffer: Buffered,
    /// Tables that existed at `BEGIN` and were written, deleted or dropped.
    touched: BTreeSet<TableName>,
    /// Tables from `BEGIN` carrying one of this transaction's tombstones.
    tombstoned: BTreeSet<TableName>,
    /// Bytes held against `shared.txn_bytes`.
    charged: usize,
}

impl Store {
    /// Opens a transaction on the current version. `Err(Closed)` once the store is closing.
    pub fn begin(&self) -> Result<Txn<'_>, Error> {
        let state = self.shared.state.lock().unwrap();
        if state.closing {
            return Err(Error::Closed);
        }
        let base = state.current.clone();
        register_live(&self.shared, &base);
        // Under `state`, so `record_changed` either saw this base or ran before the swap that
        // made it `current`.
        *self
            .shared
            .txn_bases
            .lock()
            .unwrap()
            .entry(base.version())
            .or_insert(0) += 1;
        drop(state);
        Ok(Txn {
            store: self,
            work: base.clone(),
            base,
            ops: Vec::new(),
            buffer: BTreeMap::new(),
            touched: BTreeSet::new(),
            tombstoned: BTreeSet::new(),
            charged: 0,
        })
    }
}

/// Registered like `Store::snapshot`, so a held snapshot holds gc off its files.
fn register_live(shared: &Shared, snapshot: &Arc<Snapshot>) {
    let mut live = shared.live.lock().unwrap();
    live.retain(|w| w.strong_count() > 0);
    live.push(Arc::downgrade(snapshot));
}

impl<'s> Txn<'s> {
    /// Buffers `batch` for `table`; charged to the pool, and refused (the transaction is left
    /// unchanged) when that would pass `txn_max_bytes`.
    pub fn write(&mut self, table: &TableName, batch: Batch) -> Result<(), Error> {
        check_schema(self.work.manifest(), table, &batch)?;
        if batch.rows() == 0 {
            return Ok(());
        }
        let shared = &self.store.shared;
        let limit = shared.opts.txn_max_bytes;
        let requested = batch.byte_size();
        shared
            .txn_bytes
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                used.checked_add(requested).filter(|total| *total <= limit)
            })
            .map_err(|used| Error::TxnBudgetExceeded {
                limit,
                used,
                requested,
            })?;
        self.charged += requested;
        self.touch(table);
        self.buffer
            .entry(table.clone())
            .or_default()
            .push(Arc::new(batch));
        Ok(())
    }

    /// Deletes the rows of `table` matching `predicates`: committed rows through a tombstone,
    /// this transaction's own buffered rows by filtering them now, so rows written after the
    /// delete survive it.
    pub fn delete(&mut self, table: &TableName, predicates: Vec<Predicate>) -> Result<(), Error> {
        if self.work.manifest().table(table).is_none() {
            return Err(Error::UnknownTable(table.to_string()));
        }
        let edit = Edit::AddTombstone {
            table: table.clone(),
            predicates,
        };
        let staged = self.stage(&edit)?;
        let entry = staged
            .manifest()
            .table(table)
            .expect("a tombstone was just added to this table");
        let tombstone = entry
            .tombstones
            .last()
            .expect("a tombstone was just added to this table");
        let mut freed = 0;
        let mut filtered = None;
        if let Some(batches) = self.buffer.get(table) {
            let mut kept = Vec::with_capacity(batches.len());
            for b in batches {
                match tombstone_keep_mask(&[tombstone], b, &entry.schema, b.rows())? {
                    Some(keep) => {
                        let out = kernels::filter_batch(b, &keep);
                        freed += b.byte_size().saturating_sub(out.byte_size());
                        if out.rows() > 0 {
                            kept.push(Arc::new(out));
                        }
                    }
                    None => kept.push(b.clone()),
                }
            }
            filtered = Some(kept);
        }
        let same_incarnation = self.base.manifest().table(table).map(|e| e.id) == Some(entry.id);
        self.adopt(edit, staged);
        if let Some(kept) = filtered {
            self.set_buffer(table, kept);
        }
        self.release(freed);
        self.touch(table);
        if same_incarnation {
            self.tombstoned.insert(table.clone());
        }
        Ok(())
    }

    pub fn create_table(&mut self, spec: TableSpec) -> Result<(), Error> {
        check_spec(&spec)?;
        let edit = Edit::CreateTable { spec };
        let staged = self.stage(&edit)?;
        self.adopt(edit, staged);
        Ok(())
    }

    /// Drops `table`; rows this transaction buffered for it are discarded with it.
    pub fn drop_table(&mut self, table: &TableName) -> Result<(), Error> {
        let edit = Edit::DropTable {
            table: table.clone(),
        };
        let staged = self.stage(&edit)?;
        self.adopt(edit, staged);
        self.touch(table);
        self.tombstoned.remove(table);
        if let Some(batches) = self.buffer.remove(table) {
            self.release(batches.iter().map(|b| b.byte_size()).sum());
        }
        Ok(())
    }

    /// `table`'s definition as this transaction sees it.
    pub fn table(&self, name: &TableName) -> Option<&TableEntry> {
        self.work.manifest().table(name)
    }

    /// What a read inside the transaction sees: committed rows at `BEGIN` minus this
    /// transaction's deletes, plus its buffered rows.
    pub fn snapshot(&self) -> View {
        View {
            snapshot: self.work.clone(),
            buffered: self.buffer.clone(),
        }
    }

    /// Publishes everything as one manifest version and returns it. With nothing buffered and
    /// no DDL, publishes nothing and returns the current version.
    pub fn commit(self) -> Result<u64, Error> {
        let shared = &self.store.shared;
        if self.ops.is_empty() && self.buffer.is_empty() {
            return Ok(shared.state.lock().unwrap().current.version());
        }
        // Flushed first, as `Store::drop_table` does, so no acked row sits unflushed under the
        // drop. Never for tombstones: rows flushed later land above the commit's version.
        if self.drops().next().is_some() {
            self.store.flush()?;
        }
        let mut written = Written::new();
        let result = self.publish(&mut written);
        // Only a loss decided before the publish may delete: a publish error can come after
        // the rename made the manifest durable, and then these files are named by it. Those
        // are left to open-time orphan cleanup, which keeps whatever the manifest names.
        if let Err(Error::TxnConflict { .. } | Error::Usage(_)) = &result {
            for (_, segments) in written.values() {
                remove_files(shared, segments);
            }
        }
        result
    }

    pub fn rollback(self) {}

    fn touch(&mut self, table: &TableName) {
        if self.base.manifest().table(table).is_some() {
            self.touched.insert(table.clone());
        }
    }

    fn release(&mut self, bytes: usize) {
        let bytes = bytes.min(self.charged);
        self.charged -= bytes;
        self.store
            .shared
            .txn_bytes
            .fetch_sub(bytes, Ordering::SeqCst);
    }

    fn set_buffer(&mut self, table: &TableName, batches: Vec<Arc<Batch>>) {
        if batches.is_empty() {
            self.buffer.remove(table);
        } else {
            self.buffer.insert(table.clone(), batches);
        }
    }

    /// `edit` applied to `work` through the manifest's own rules (exists, already exists, job
    /// running), with the version held at `base`'s so no view names an unpublished version.
    fn stage(&self, edit: &Edit) -> Result<Arc<Snapshot>, Error> {
        let mut next = Commit {
            base: 0,
            edits: vec![edit.clone()],
        }
        .apply(self.work.manifest(), now_ms())?;
        next.version = self.base.version();
        Ok(Arc::new(Snapshot::new(
            self.base.root().to_path_buf(),
            next,
        )))
    }

    /// Registered once per change of `work`, not per `snapshot()`: a view handed out keeps
    /// gc off its files even after the transaction ends, without growing `live` per statement.
    fn adopt(&mut self, edit: Edit, staged: Arc<Snapshot>) {
        register_live(&self.store.shared, &staged);
        self.work = staged;
        self.ops.push(edit);
    }

    /// Tables from `BEGIN` that this transaction drops.
    fn drops(&self) -> impl Iterator<Item = &TableName> {
        self.ops.iter().filter_map(|e| match e {
            Edit::DropTable { table } if self.base.manifest().table(table).is_some() => Some(table),
            _ => None,
        })
    }

    /// Fails when a touched table changed destructively after `BEGIN`, or when a table this
    /// transaction tombstoned gained rows after `BEGIN` that the tombstone would now cover.
    fn check_conflict(&self, current: &Manifest) -> Result<(), Error> {
        let since = self.base.version();
        let changed = self.store.shared.changed.lock().unwrap();
        for t in &self.touched {
            if changed.get(t).is_some_and(|v| *v > since) {
                return Err(Error::TxnConflict {
                    table: t.to_string(),
                    detail: "changed since BEGIN (truncated, dropped, reverted or swapped); \
                             retry the transaction"
                        .to_string(),
                });
            }
        }
        for t in &self.tombstoned {
            let appended = current
                .table(t)
                .is_some_and(|e| e.segments.iter().any(|s| s.seq > since));
            if appended {
                return Err(Error::TxnConflict {
                    table: t.to_string(),
                    detail: "rows were appended since BEGIN that this DELETE would cover; \
                             retry the transaction"
                        .to_string(),
                });
            }
        }
        Ok(())
    }

    /// The commit loop (the `Store::drop_table` pattern): write segments outside every lock,
    /// then publish, backing off while the manifest or buffer moves underneath.
    fn publish(&self, written: &mut Written) -> Result<u64, Error> {
        let shared: &Shared = &self.store.shared;
        let creates = self
            .ops
            .iter()
            .any(|e| matches!(e, Edit::CreateTable { .. }));
        let drops: Vec<&TableName> = self.drops().collect();
        for _ in 0..MAX_ATTEMPTS {
            if !drops.is_empty() {
                self.store.flush()?;
            }
            let current = shared.state.lock().unwrap().current.clone();
            self.check_conflict(current.manifest())?;
            let target = Commit {
                base: 0,
                edits: self.ops.clone(),
            }
            .apply(current.manifest(), now_ms())
            .map_err(|e| as_conflict(e.into()))?;

            // A table from `BEGIN` keeps its directory; one this transaction created may have
            // moved with its id, so its files are rewritten.
            let mut todo = Buffered::new();
            for (table, batches) in &self.buffer {
                let entry = target
                    .table(table)
                    .ok_or_else(|| Error::UnknownTable(table.to_string()))?;
                match written.get(table) {
                    Some((dir, _)) if *dir == entry.dir() => continue,
                    Some((_, stale)) => remove_files(shared, stale),
                    None => {}
                }
                written.remove(table);
                todo.insert(table.clone(), batches.clone());
            }
            for (table, segments) in
                flush::write_segments(shared, &target, &todo, "txn.pre_segment_sync")?
            {
                let dir = target.table(&table).map(|e| e.dir()).unwrap_or_default();
                written.insert(table, (dir, segments));
            }

            fail::point("txn.pre_publish");
            let plan = |manifest: &Manifest, version: u64, state: Option<&State>| {
                self.check_conflict(manifest)?;
                if creates && manifest.next_table_id != current.manifest().next_table_id {
                    return Ok(None);
                }
                if let Some(state) = state {
                    let busy = drops.iter().any(|t| {
                        state.in_flight.contains_key(*t) || state.pending.contains_key(*t)
                    });
                    if busy {
                        return Ok(None);
                    }
                }
                let mut edits = self.ops.clone();
                for (table, (_, segments)) in written.iter() {
                    if segments.is_empty() {
                        continue;
                    }
                    let mut segments = segments.clone();
                    for s in &mut segments {
                        s.seq = version;
                    }
                    edits.push(Edit::AddSegments {
                        table: table.clone(),
                        segments,
                    });
                }
                Ok::<_, Error>(Some(edits))
            };
            let published = if drops.is_empty() {
                shared.commit_with(|m, v| plan(m, v, None), &[])
            } else {
                shared.commit_holding_state(|m, st, v| plan(m, v, Some(st)), |_| {})
            };
            match published.map_err(as_conflict)? {
                Some(version) => {
                    fail::point("txn.pre_ack");
                    shared.io.ack(version);
                    return Ok(version);
                }
                None => continue,
            }
        }
        Err(Error::Usage(
            "store is busy; retry the transaction".to_string(),
        ))
    }
}

impl Drop for Txn<'_> {
    fn drop(&mut self) {
        let shared = &self.store.shared;
        shared.txn_bytes.fetch_sub(self.charged, Ordering::SeqCst);
        let mut bases = shared
            .txn_bases
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let version = self.base.version();
        if let Some(n) = bases.get_mut(&version) {
            *n -= 1;
            if *n == 0 {
                bases.remove(&version);
            }
        }
        let floor = bases.keys().next().copied();
        let mut changed = shared
            .changed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match floor {
            Some(floor) => changed.retain(|_, v| *v > floor),
            None => changed.clear(),
        }
    }
}

/// A manifest `Conflict` at commit time is a transaction conflict; it must never surface as
/// `manifest::Error::Conflict`, which also means "table already exists".
fn as_conflict(e: Error) -> Error {
    match e {
        Error::Manifest(manifest::Error::Conflict { table, detail }) => {
            Error::TxnConflict { table, detail }
        }
        other => other,
    }
}

/// Nothing references these files; a failed removal is left to open-time orphan cleanup.
fn remove_files(shared: &Shared, segments: &[SegmentEntry]) {
    for seg in segments {
        let _ = shared.io.remove(&Manifest::segment_path(&shared.root, seg));
    }
}

/// Names whose live entry differs in id (dropped, swapped, reverted, created, undropped)
/// between `prev` and `next`, plus every same-id destructive edit in `edits`. The `match` has
/// no `_` arm, so a new `Edit` variant forces a decision here.
pub(crate) fn changed_tables(prev: &Manifest, next: &Manifest, edits: &[Edit]) -> Vec<TableName> {
    let mut out = BTreeSet::new();
    for entry in prev.tables.iter().chain(&next.tables) {
        let before = prev.table(&entry.name).map(|e| e.id);
        let after = next.table(&entry.name).map(|e| e.id);
        if before != after {
            out.insert(entry.name.clone());
        }
    }
    for edit in edits {
        match edit {
            Edit::TruncateTable { table } => {
                out.insert(table.clone());
            }
            Edit::CreateTable { .. }
            | Edit::AddSegments { .. }
            | Edit::RemoveSegments { .. }
            | Edit::AddTombstone { .. }
            | Edit::ForgetGarbage { .. }
            | Edit::ReserveSegmentIds { .. }
            | Edit::CreateJob { .. }
            | Edit::AdvanceJob { .. }
            | Edit::SwapJob { .. }
            | Edit::CancelJob { .. }
            | Edit::RevertTable { .. }
            | Edit::DropTable { .. }
            | Edit::UndropTable { .. }
            | Edit::ExpireRetired { .. }
            | Edit::RecordMigration { .. } => {}
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{Column, Field};
    use crate::storage::io::{Io, Op};
    use crate::storage::{StoreOptions, TableSpec};
    use crate::types::{DataType, Value};
    use std::path::PathBuf;

    fn schema() -> Vec<Field> {
        vec![Field {
            name: "a".to_string(),
            ty: DataType::UInt64,
        }]
    }

    fn batch(n: u64) -> Batch {
        let v: Vec<Value> = (0..n).map(Value::UInt64).collect();
        Batch::new(
            schema(),
            vec![Column::from_values(&DataType::UInt64, &v).unwrap()],
        )
        .unwrap()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("adelie-txn-{tag}-{}-{nanos}", std::process::id()))
    }

    fn apply(m: &Manifest, edits: Vec<Edit>) -> Manifest {
        Commit {
            base: m.version,
            edits,
        }
        .apply(m, 0)
        .unwrap()
    }

    fn create(name: &TableName) -> Edit {
        Edit::CreateTable {
            spec: TableSpec::new(name.clone(), schema()),
        }
    }

    #[test]
    fn changed_tables_names_destructive_edits_and_not_appends() {
        let t = TableName::new("d", "t");
        let u = TableName::new("d", "u");
        let m1 = apply(&Manifest::empty(), vec![create(&t), create(&u)]);
        let tombstone = |table: &TableName| Edit::AddTombstone {
            table: table.clone(),
            predicates: Vec::new(),
        };

        // A tombstone and an empty append change no table: appends never conflict.
        let append = Edit::AddSegments {
            table: t.clone(),
            segments: Vec::new(),
        };
        let after = apply(&m1, vec![append.clone(), tombstone(&u)]);
        assert!(changed_tables(&m1, &after, &[append, tombstone(&u)]).is_empty());

        // Truncate keeps the id, so only the edit names it.
        let truncate = Edit::TruncateTable { table: t.clone() };
        let after = apply(&m1, vec![truncate.clone()]);
        assert_eq!(changed_tables(&m1, &after, &[truncate]), vec![t.clone()]);

        // Drop, then undrop, then drop-and-recreate: each moves the live id.
        let drop_t = Edit::DropTable { table: t.clone() };
        let dropped = apply(&m1, vec![drop_t.clone()]);
        assert_eq!(
            changed_tables(&m1, &dropped, std::slice::from_ref(&drop_t)),
            vec![t.clone()]
        );
        let undrop = Edit::UndropTable { table: t.clone() };
        let undropped = apply(&dropped, vec![undrop.clone()]);
        assert_eq!(
            changed_tables(&dropped, &undropped, &[undrop]),
            vec![t.clone()]
        );
        let edits = vec![drop_t, create(&t)];
        let recreated = apply(&m1, edits.clone());
        assert_eq!(changed_tables(&m1, &recreated, &edits), vec![t.clone()]);
    }

    #[test]
    #[cfg_attr(miri, ignore)] // touches the real filesystem
    fn a_commit_syncs_every_file_and_dir_then_publishes_once() {
        let dir = temp_dir("io-order");
        let table = TableName::new("d", "t");
        let (io, log) = Io::recording();
        let store = Store::open_with_io(&dir, StoreOptions::default(), io).unwrap();
        store
            .create_table(TableSpec::new(table.clone(), schema()))
            .unwrap();
        log.lock().unwrap().clear();

        let mut txn = store.begin().unwrap();
        txn.write(&table, batch(3)).unwrap();
        txn.write(&table, batch(2)).unwrap();
        txn.commit().unwrap();

        let ops = log.lock().unwrap().clone();
        let renames = ops.iter().filter(|o| matches!(o, Op::Rename(..))).count();
        assert_eq!(renames, 1, "{ops:?}");
        let publish = ops
            .iter()
            .position(|o| matches!(o, Op::Rename(..)))
            .unwrap();
        let before = &ops[..publish];
        let last_sync_file = before
            .iter()
            .rposition(
                |o| matches!(o, Op::SyncFile(p) if p.extension().is_some_and(|e| e == "seg")),
            )
            .unwrap();
        let partition_sync = before
            .iter()
            .rposition(|o| matches!(o, Op::SyncDir(_)))
            .unwrap();
        assert!(last_sync_file < partition_sync, "{ops:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg_attr(miri, ignore)] // touches the real filesystem
    fn the_changed_map_empties_once_the_last_txn_drops() {
        let dir = temp_dir("changed");
        let table = TableName::new("d", "t");
        let store = Store::open(&dir, StoreOptions::default()).unwrap();
        store
            .create_table(TableSpec::new(table.clone(), schema()))
            .unwrap();
        store.write(&table, batch(1)).unwrap();

        let mut txn = store.begin().unwrap();
        txn.write(&table, batch(1)).unwrap();
        store.truncate_table(&table).unwrap();
        assert!(!store.shared.changed.lock().unwrap().is_empty());
        assert!(matches!(txn.commit(), Err(Error::TxnConflict { .. })));
        assert!(store.shared.changed.lock().unwrap().is_empty());
        assert!(store.shared.txn_bases.lock().unwrap().is_empty());
        assert_eq!(store.shared.txn_bytes.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
