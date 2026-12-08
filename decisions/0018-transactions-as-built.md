# D0018: Transactions as built

**Status:** accepted · 2026-12-07
**Rule:** A transaction holds a private buffer and a working copy of the manifest, and commits
once through `Shared::commit`. It loses only to a destructive change to a table it touched.

## Why

- **One commit point (D0011).** `Store::begin()` returns a `Txn` with its own row buffer and a
  working manifest (an `Arc<Snapshot>` over the BEGIN snapshot). Neither goes into the shared
  pending state, so other readers and the flusher never see a txn's rows. `COMMIT` writes and
  fsyncs every touched table's segments, then publishes one manifest. `ROLLBACK`, a dropped
  `Txn` and a failed `COMMIT` discard everything; segments already written are orphans that
  open-time cleanup and GC remove.
- **Statements.** `SELECT`, `INSERT`, `COPY`, `DELETE`, `CREATE TABLE`, `CREATE SCHEMA` and
  `DROP TABLE`. `TRUNCATE`, `UNDROP` and `ALTER` are rejected with an error naming the
  statement (`ALTER` waits for adelie-6o1.3). Rows written to a table the same txn then drops
  are discarded: that is the net effect.
- **Single-script sessions.** A txn lives inside one `execute` call: `BEGIN; …; COMMIT`. The
  CLI, MCP and HTTP surfaces get transactions with no session state. A script that ends with a
  txn open is an error (`transaction left open; rolled back`) and publishes nothing. The
  library API is `Store::begin() -> Txn<'_>`; the borrow stops `Store::close` while a txn is
  open.
- **Conflicts (SPEC §18).** A txn loses with `TxnConflict` naming the table when a table it
  touched was dropped, truncated, reverted or swapped by a migration since `BEGIN`. Appends
  never conflict (D0009), so two txns appending to one table both commit.
- **F1: DELETE narrows that rule.** A txn tombstone lands at the commit version and covers every
  segment below it, so it would delete rows another writer appended after `BEGIN` that its
  predicate never saw. So a txn that DELETEs from `t` also loses if `t` gained segments since
  `BEGIN`. This narrows D0009's "appends never conflict" for deleted-from tables only.
  Maintainer's call at the plan gate.
- **In-memory change map.** `Shared.changed` maps table name to the manifest version of its
  last destructive change, recorded by every publish. A txn conflicts when `changed[t]` exceeds
  its base version. The map is never persisted: no txn survives a restart, so there is no
  format change. It is pruned below the oldest open txn's base and empties with none open.
- **Store-wide pool.** `StoreOptions::txn_max_bytes` (default 256 MiB) bounds the bytes held by
  every open txn together. A write that would pass it is `TxnBudgetExceeded` at write time; the
  txn and store stay usable, and the bytes return on commit, rollback or drop.

## Consequences

- A txn's rows are queryable only by that txn until `COMMIT`; readers see all of it or none.
- `TxnConflict` is a new `storage::Error`, separate from the manifest's `Conflict` (which also
  means "table already exists"). HTTP maps `TxnConflict` to 409 and `TxnBudgetExceeded` to 413.
- A crash before the manifest rename loses the whole txn; after it, none of it.
- No format change: no new `Edit`, no manifest field.
- The `ledger` WAL commit protocol (Q15) is left to adelie-6o1.2; until then no txn touches a
  `ledger` table's WAL.
- A conflict is retried by the caller.
