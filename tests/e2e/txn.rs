//! adelie-6o1.1: public-API tests for `Store::begin` transactions (SPEC §6, D0018):
//! all-or-nothing commits through kills, isolation, conflicts, the byte budget and DDL.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Barrier, Mutex};
use std::time::Duration;

use adelie::exec::{Batch, Column, Field};
use adelie::storage::manifest::{CmpOp, Manifest, Predicate, TableName};
use adelie::storage::{Alter, Error, Reader, Store, StoreOptions, TableSpec, View};
use adelie::types::{DataType, Value};
use adelie_harness::crash::{CrashTarget, Kill, Plan, Row, run};

fn opts() -> StoreOptions {
    StoreOptions {
        flush_interval: Duration::from_millis(5),
        gc_grace: Duration::ZERO,
        compact_min_inputs: 2,
        retain_manifests: 0,
        ..Default::default()
    }
}

fn schema() -> Vec<Field> {
    vec![
        Field {
            name: "batch".to_string(),
            ty: DataType::UInt64,
        },
        Field {
            name: "idx".to_string(),
            ty: DataType::UInt64,
        },
    ]
}

fn table_a() -> TableName {
    TableName::new("main", "a")
}

fn table_b() -> TableName {
    TableName::new("main", "b")
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "adelie-e2e-txn-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

fn to_io(e: Error) -> io::Error {
    io::Error::other(e.to_string())
}

/// Builds one `Batch { batch: UInt64, idx: UInt64 }` from a crash-harness row slice.
fn row_batch(rows: &[Row]) -> Batch {
    let batch_col: Vec<Value> = rows.iter().map(|&(b, _)| Value::UInt64(b)).collect();
    let idx_col: Vec<Value> = rows
        .iter()
        .map(|&(_, i)| Value::UInt64(u64::from(i)))
        .collect();
    Batch::new(
        schema(),
        vec![
            Column::from_values(&DataType::UInt64, &batch_col).unwrap(),
            Column::from_values(&DataType::UInt64, &idx_col).unwrap(),
        ],
    )
    .unwrap()
}

/// The reverse of `row_batch`, over every batch a scan returned.
fn flatten(batches: &[Batch]) -> Vec<Row> {
    let mut rows = Vec::new();
    for b in batches {
        let batch_col = b.column_by_name("batch").unwrap();
        let idx_col = b.column_by_name("idx").unwrap();
        for i in 0..b.rows() {
            let Value::UInt64(batch_no) = batch_col.get(i) else {
                unreachable!("batch column is UInt64")
            };
            let Value::UInt64(idx) = idx_col.get(i) else {
                unreachable!("idx column is UInt64")
            };
            rows.push((batch_no, idx as u32));
        }
    }
    rows
}

/// Opens `dir`, creating every table in `tables` only if it is not already there.
fn open_with_tables(dir: &Path, tables: &[TableName]) -> io::Result<Store> {
    let store = Store::open(dir, opts()).map_err(to_io)?;
    let existing = store.snapshot();
    for t in tables {
        if existing.table(t).is_none() {
            store
                .create_table(TableSpec::new(t.clone(), schema()))
                .map_err(to_io)?;
        }
    }
    Ok(store)
}

/// A batch of rows `(batch, i)` for each `i` in `idxs`.
fn rows_of(batch: u64, idxs: impl IntoIterator<Item = u32>) -> Batch {
    let rows: Vec<Row> = idxs.into_iter().map(|i| (batch, i)).collect();
    row_batch(&rows)
}

/// Every row of `table` in `view`, sorted.
fn sorted(view: &View, table: &TableName) -> Vec<Row> {
    let mut rows = flatten(&view.scan(table).unwrap());
    rows.sort_unstable();
    rows
}

/// The `idx` values of `a` in `view`, sorted.
fn xs(view: &View) -> Vec<u32> {
    sorted(view, &table_a())
        .into_iter()
        .map(|(_, i)| i)
        .collect()
}

/// `idx <op> v` as a delete predicate.
fn idx(op: CmpOp, v: u64) -> Vec<Predicate> {
    vec![Predicate {
        column: "idx".to_string(),
        op,
        value: Value::UInt64(v),
    }]
}

fn is_conflict(r: &Result<u64, Error>, table: &TableName) -> bool {
    matches!(r, Err(Error::TxnConflict { table: t, .. }) if *t == table.to_string())
}

/// Counts `.seg` files below `dir`; zero when `dir` does not exist.
fn count_seg_files(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .map(|e| e.unwrap().path())
        .map(|p| {
            if p.is_dir() {
                count_seg_files(&p)
            } else {
                usize::from(p.extension().is_some_and(|x| x == "seg"))
            }
        })
        .sum()
}

// ── Crash targets ───────────────────────────────────────────────────────────

/// Two tables written through one transaction per batch.
struct TxnPairTarget;

impl CrashTarget for TxnPairTarget {
    type Store = Store;

    fn open(dir: &Path) -> io::Result<Store> {
        open_with_tables(dir, &[table_a(), table_b()])
    }

    fn write(store: &mut Store, batch: &[Row]) -> io::Result<()> {
        let b = row_batch(batch);
        let mut t = store.begin().map_err(to_io)?;
        t.write(&table_a(), b.clone()).map_err(to_io)?;
        t.write(&table_b(), b).map_err(to_io)?;
        t.commit().map_err(to_io)?;
        Ok(())
    }

    /// `a`'s rows, but only if `b` holds the identical set: a torn commit shows up as a
    /// mismatch, which the harness reports as `Violation::Reopen`.
    fn read_all(store: &Store) -> io::Result<Vec<Row>> {
        let view = store.snapshot();
        let a = flatten(&view.scan(&table_a()).map_err(to_io)?);
        let b = flatten(&view.scan(&table_b()).map_err(to_io)?);
        if a == b {
            Ok(a)
        } else {
            Err(io::Error::other("main.a and main.b diverged"))
        }
    }
}

/// Each write commits one transaction, then opens a second, writes rows no batch number
/// owns (`u64::MAX`, a `Phantom` if it ever shows) and drops it.
struct AbandonTarget;

impl CrashTarget for AbandonTarget {
    type Store = Store;

    fn open(dir: &Path) -> io::Result<Store> {
        open_with_tables(dir, &[table_a()])
    }

    fn write(store: &mut Store, batch: &[Row]) -> io::Result<()> {
        let mut t = store.begin().map_err(to_io)?;
        t.write(&table_a(), row_batch(batch)).map_err(to_io)?;
        t.commit().map_err(to_io)?;
        let junk: Vec<Row> = batch.iter().map(|&(_, i)| (u64::MAX, i)).collect();
        let mut abandoned = store.begin().map_err(to_io)?;
        abandoned
            .write(&table_a(), row_batch(&junk))
            .map_err(to_io)?;
        Ok(())
    }

    fn read_all(store: &Store) -> io::Result<Vec<Row>> {
        let view = store.snapshot();
        Ok(flatten(&view.scan(&table_a()).map_err(to_io)?))
    }
}

/// Runs `plan` under `Kill::Failpoint(name)` and asserts it fired: a misspelled or never-hit
/// failpoint name would otherwise pass vacuously.
fn assert_failpoint<T: CrashTarget>(test_path: &str, name: &'static str, seed: u64) {
    let plan = Plan {
        runs: 8,
        batches: 12,
        rows_per_batch: 16,
        seed,
        kill: Kill::Failpoint(name),
    };
    let summary = run::<T>(test_path, &plan).expect("a transaction must survive this kill");
    assert!(summary.killed > 0, "{name} was never hit in 8 runs");
}

/// A6. Fails if a kill between the segment sync and the publish leaves one table of the
/// pair with rows the other lacks.
#[test]
#[cfg_attr(miri, ignore)] // spawns and kills a child process
fn crash_txn_pre_segment_sync() {
    assert_failpoint::<TxnPairTarget>(
        concat!(module_path!(), "::crash_txn_pre_segment_sync"),
        "txn.pre_segment_sync",
        21,
    );
}

/// A6. Fails if segments written for a transaction that never published become visible.
#[test]
#[cfg_attr(miri, ignore)] // spawns and kills a child process
fn crash_txn_pre_publish() {
    assert_failpoint::<TxnPairTarget>(
        concat!(module_path!(), "::crash_txn_pre_publish"),
        "txn.pre_publish",
        22,
    );
}

/// A6. Fails if a kill before the manifest rename tears the two-table commit.
#[test]
#[cfg_attr(miri, ignore)] // spawns and kills a child process
fn crash_txn_manifest_pre_rename() {
    assert_failpoint::<TxnPairTarget>(
        concat!(module_path!(), "::crash_txn_manifest_pre_rename"),
        "manifest.pre_rename",
        23,
    );
}

/// A6. Fails if a kill after the rename but before the directory sync tears the commit.
#[test]
#[cfg_attr(miri, ignore)] // spawns and kills a child process
fn crash_txn_manifest_pre_dir_sync() {
    assert_failpoint::<TxnPairTarget>(
        concat!(module_path!(), "::crash_txn_manifest_pre_dir_sync"),
        "manifest.pre_dir_sync",
        24,
    );
}

/// A6. Fails if rows of a dropped, never-committed transaction reach disk: they would reopen
/// as a `Phantom` batch. Killed at `txn.pre_publish`: a transaction's rows never enter
/// `State.pending`, so `flush.pre_publish` is not reachable from this target.
#[test]
#[cfg_attr(miri, ignore)] // spawns and kills a child process
fn crash_abandoned_txn_never_appears() {
    assert_failpoint::<AbandonTarget>(
        concat!(module_path!(), "::crash_abandoned_txn_never_appears"),
        "txn.pre_publish",
        25,
    );
}

// ── Isolation ───────────────────────────────────────────────────────────────

/// A1. Fails if a transaction's rows leak to `Store::snapshot` or `Reader` before commit, or
/// if the transaction cannot see its own rows.
#[test]
#[cfg_attr(miri, ignore)] // touches the real filesystem
fn a_transactions_rows_are_private_until_commit() {
    let dir = temp_dir("private");
    let store = open_with_tables(&dir, &[table_a()]).unwrap();
    let mut t = store.begin().unwrap();
    t.write(&table_a(), rows_of(1, 0..5)).unwrap();

    for round in ["before flush", "after flush"] {
        assert_eq!(
            sorted(&t.snapshot(), &table_a()).len(),
            5,
            "own view {round}"
        );
        assert_eq!(
            sorted(&store.snapshot(), &table_a()).len(),
            0,
            "store snapshot {round}"
        );
        let reader = Reader::open(&dir).unwrap();
        assert_eq!(
            sorted(&reader.snapshot().unwrap(), &table_a()).len(),
            0,
            "reader {round}"
        );
        store.flush().unwrap();
    }
    t.commit().unwrap();
    assert_eq!(sorted(&store.snapshot(), &table_a()).len(), 5);
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A2. Fails if a snapshot ever shows one table of a two-table commit without the other.
#[test]
#[cfg_attr(miri, ignore)] // spawns threads, touches the real filesystem
fn a_concurrent_reader_never_sees_half_a_commit() {
    let dir = temp_dir("half");
    let store = open_with_tables(&dir, &[table_a(), table_b()]).unwrap();
    let start = Barrier::new(2);
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            start.wait();
            loop {
                let done = stop.load(Ordering::SeqCst);
                let view = store.snapshot();
                let a = sorted(&view, &table_a()).len();
                let b = sorted(&view, &table_b()).len();
                assert_eq!(a, b, "a snapshot saw half a transaction");
                if done {
                    break;
                }
            }
        });
        start.wait();
        for n in 0..50u64 {
            let mut t = store.begin().unwrap();
            t.write(&table_a(), rows_of(n, 0..8)).unwrap();
            t.write(&table_b(), rows_of(n, 0..8)).unwrap();
            t.commit().unwrap();
        }
        stop.store(true, Ordering::SeqCst);
    });
    assert_eq!(sorted(&store.snapshot(), &table_a()).len(), 400);
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

// ── Conflicts ───────────────────────────────────────────────────────────────

/// Opens a store with `a` and `b`, `a` holding one committed row (batch 0), then runs `race`
/// against the store while a transaction that wrote both tables (batch 9) is open. The commit
/// must be a `TxnConflict` on `a`, neither table may hold batch 9, and a reopen finds no
/// files of the lost commit.
fn assert_conflict_after(tag: &str, race: impl FnOnce(&Store)) {
    let dir = temp_dir(tag);
    let store = open_with_tables(&dir, &[table_a(), table_b()]).unwrap();
    store.write(&table_a(), rows_of(0, 0..1)).unwrap();
    store.flush().unwrap();

    let mut t = store.begin().unwrap();
    t.write(&table_a(), rows_of(9, 0..4)).unwrap();
    t.write(&table_b(), rows_of(9, 0..4)).unwrap();
    race(&store);
    let result = t.commit();
    assert!(is_conflict(&result, &table_a()), "{result:?}");

    let view = store.snapshot();
    for table in [table_a(), table_b()] {
        assert!(
            sorted(&view, &table).iter().all(|&(b, _)| b != 9),
            "{table} holds the lost transaction's rows"
        );
    }
    let b_dir = Manifest::table_dir(&dir, &view.table(&table_b()).unwrap().dir());
    // Counted with the store still open: a reopen runs orphan cleanup and would hide a leak.
    assert_eq!(count_seg_files(&b_dir), 0, "files of the lost commit");
    drop(view);
    drop(store);

    let reopened = Store::open(&dir, opts()).unwrap();
    assert!(sorted(&reopened.snapshot(), &table_b()).is_empty());
    drop(reopened);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A3 and orphans. Fails if a commit succeeds, or leaves files behind, after the store
/// truncated a table the transaction wrote.
#[test]
#[cfg_attr(miri, ignore)] // touches the real filesystem
fn commit_after_a_truncate_is_a_conflict() {
    assert_conflict_after("truncate", |s| {
        s.truncate_table(&table_a()).unwrap();
    });
}

/// A3. Fails if dropping and recreating a table with the same schema passes: the name
/// matches, the incarnation does not.
#[test]
#[cfg_attr(miri, ignore)] // touches the real filesystem
fn commit_after_a_drop_and_recreate_is_a_conflict() {
    assert_conflict_after("recreate", |s| {
        s.drop_table(&table_a()).unwrap();
        s.create_table(TableSpec::new(table_a(), schema())).unwrap();
    });
}

/// A3. Fails if a migrate followed by a revert (same schema, new incarnation) passes.
#[test]
#[cfg_attr(miri, ignore)] // touches the real filesystem
fn commit_after_a_migrate_and_revert_is_a_conflict() {
    assert_conflict_after("revert", |s| {
        let add = Alter::AddColumn(Field {
            name: "extra".to_string(),
            ty: DataType::String,
        });
        s.migrate(&table_a(), vec![add]).unwrap();
        s.revert_table(&table_a()).unwrap();
    });
}

/// A4. Fails if two transactions appending to one table conflict, or one loses its rows.
#[test]
#[cfg_attr(miri, ignore)] // touches the real filesystem
fn two_appending_transactions_both_commit() {
    let dir = temp_dir("append");
    let store = open_with_tables(&dir, &[table_a()]).unwrap();
    let mut t1 = store.begin().unwrap();
    let mut t2 = store.begin().unwrap();
    t1.write(&table_a(), rows_of(1, 0..3)).unwrap();
    t2.write(&table_a(), rows_of(2, 0..3)).unwrap();
    t1.commit().unwrap();
    t2.commit().unwrap();

    let want: Vec<Row> = [1, 1, 1, 2, 2, 2]
        .into_iter()
        .zip([0, 1, 2, 0, 1, 2])
        .collect();
    assert_eq!(sorted(&store.snapshot(), &table_a()), want);
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A7. Fails if the byte pool is not enforced, if a refused write poisons the transaction,
/// or if a rolled-back transaction does not return its bytes.
#[test]
#[cfg_attr(miri, ignore)] // touches the real filesystem
fn the_byte_budget_refuses_and_rollback_releases() {
    let dir = temp_dir("budget");
    let one = rows_of(1, 0..16).byte_size();
    let store = Store::open(
        &dir,
        StoreOptions {
            txn_max_bytes: one + 1,
            ..opts()
        },
    )
    .unwrap();
    store
        .create_table(TableSpec::new(table_a(), schema()))
        .unwrap();

    let mut t = store.begin().unwrap();
    t.write(&table_a(), rows_of(1, 0..16)).unwrap();
    let refused = t.write(&table_a(), rows_of(2, 0..16));
    assert!(
        matches!(refused, Err(Error::TxnBudgetExceeded { .. })),
        "{refused:?}"
    );
    t.commit().unwrap();
    assert_eq!(sorted(&store.snapshot(), &table_a()).len(), 16);

    let mut rolled_back = store.begin().unwrap();
    rolled_back.write(&table_a(), rows_of(3, 0..16)).unwrap();
    rolled_back.rollback();
    assert_eq!(sorted(&store.snapshot(), &table_a()).len(), 16);

    let mut fresh = store.begin().unwrap();
    fresh.write(&table_a(), rows_of(4, 0..16)).unwrap();
    fresh.commit().unwrap();
    assert_eq!(sorted(&store.snapshot(), &table_a()).len(), 32);
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A8. Fails if a delete in a transaction hits rows written after it, misses rows written
/// before it, leaks to another snapshot, or does not survive a reopen.
#[test]
#[cfg_attr(miri, ignore)] // touches the real filesystem
fn deletes_and_inserts_inside_a_transaction_compose() {
    let dir = temp_dir("delete");
    let store = open_with_tables(&dir, &[table_a()]).unwrap();
    store.write(&table_a(), rows_of(0, 1..=10)).unwrap();
    store.flush().unwrap();

    let mut t = store.begin().unwrap();
    t.delete(&table_a(), idx(CmpOp::Lt, 5)).unwrap();
    t.write(&table_a(), rows_of(0, [2])).unwrap();
    t.write(&table_a(), rows_of(0, [20])).unwrap();
    t.delete(&table_a(), idx(CmpOp::Eq, 20)).unwrap();

    let want: Vec<u32> = [2].into_iter().chain(5..=10).collect();
    assert_eq!(xs(&t.snapshot()), want, "own view");
    assert_eq!(
        xs(&store.snapshot()),
        (1..=10).collect::<Vec<u32>>(),
        "another snapshot"
    );
    t.commit().unwrap();
    assert_eq!(xs(&store.snapshot()), want, "after commit");
    store.close().unwrap();

    let reopened = Store::open(&dir, opts()).unwrap();
    assert_eq!(xs(&reopened.snapshot()), want, "after reopen");
    drop(reopened);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A8b. Fails if a `DELETE` in a transaction commits as a tombstone that silently covers a
/// row another writer appended after `BEGIN`: it must be a `TxnConflict`, and the row stays.
#[test]
#[cfg_attr(miri, ignore)] // spawns threads, touches the real filesystem
fn a_delete_conflicts_with_a_row_appended_since_begin() {
    let dir = temp_dir("delete-race");
    let store = open_with_tables(&dir, &[table_a()]).unwrap();
    store.write(&table_a(), rows_of(0, 1..=10)).unwrap();
    store.flush().unwrap();

    let mut t = store.begin().unwrap();
    t.delete(&table_a(), idx(CmpOp::Lt, 5)).unwrap();
    let appended = Mutex::new(None);
    std::thread::scope(|s| {
        s.spawn(|| {
            *appended.lock().unwrap() = Some(store.write(&table_a(), rows_of(1, [3])));
        });
    });
    appended.into_inner().unwrap().unwrap().unwrap();

    let result = t.commit();
    assert!(is_conflict(&result, &table_a()), "{result:?}");
    let got = xs(&store.snapshot());
    assert_eq!(got.len(), 11, "{got:?}");
    assert_eq!(got.iter().filter(|&&x| x == 3).count(), 2, "{got:?}");
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A9. Fails if a table created inside a transaction is visible before commit, or if a
/// commit succeeds after another writer created the same table first.
#[test]
#[cfg_attr(miri, ignore)] // touches the real filesystem
fn a_table_created_in_a_transaction_races_a_plain_create() {
    let dir = temp_dir("create-race");
    let store = open_with_tables(&dir, &[]).unwrap();
    let t2 = TableName::new("main", "t2");

    let mut t = store.begin().unwrap();
    t.create_table(TableSpec::new(t2.clone(), schema()))
        .unwrap();
    t.write(&t2, rows_of(9, 0..4)).unwrap();
    assert!(t.table(&t2).is_some(), "own view");
    assert!(
        store.snapshot().table(&t2).is_none(),
        "visible before commit"
    );

    store
        .create_table(TableSpec::new(t2.clone(), schema()))
        .unwrap();
    let result = t.commit();
    assert!(
        matches!(result, Err(Error::TxnConflict { .. })),
        "{result:?}"
    );
    assert!(sorted(&store.snapshot(), &t2).is_empty());
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}
