# D0019: Migrations work like sqlx

**Status:** accepted · 2026-12-07
**Rule:** Versioned migrations follow sqlx's model (files, ordering, checksum, dirty state).
The ledger grows additively; the code is adelie-2hh.5.

## Why

- Replaces SPEC §19's "Versioned migrations" paragraph (D0014's `adelie migrate <dir>`). A
  model people already know needs no new documentation; adelie's one addition is `--dry-run`.
- Transactions (D0018) let a migration and its ledger row commit together, which closes
  D0014's at-least-once gap.
- **Ledger upgrade rule (F8).** D0014's record (name, XXH64, applied_at_ms) is additive-only
  (D0009). A legacy record keeps its name and XXH64 and is verified by XXH64, never rewritten.
  A new record carries version, description, success, execution_time and a 48-byte SHA-384 as
  new trailing fields. So adelie-2hh.5 has no format decision left.
- **SHA-384 is hand-rolled, std-only.** A deliberate exception to D0017's "use widely used
  crates": it keeps the lean library's full migrator dependency-free (D0004). It is implemented
  in adelie-2hh.5, with its user.
- MCP dry-run-and-approve is dropped, and there is no HTTP surface: the migrator is CLI and
  library only.

## Consequences

- Files are `<VERSION>_<desc>.sql`, or `.up.sql` plus `.down.sql`; VERSION is an i64. A
  malformed `.sql` name is an error.
- `run` applies pending versions ascending, including ones older than the latest. A changed
  applied file is `VersionMismatch`; an applied version with no file is `VersionMissing`
  unless `--ignore-missing`; a `success = false` row is `Dirty` and stops everything.
- Each migration and its ledger row commit in one transaction. A file starting with
  `-- no-transaction` runs statement by statement (needed for `ALTER` until adelie-6o1.3).
- The store's writer lock replaces sqlx's advisory lock.
