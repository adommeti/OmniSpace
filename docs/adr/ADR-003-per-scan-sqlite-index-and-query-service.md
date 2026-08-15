# ADR-003: Per-scan SQLite index, batch writer and query service

- Status: accepted
- Date: 2026-08-15
- Phase: 03 (Rust domain model, SQLite per-scan index, query contracts)

## Context

Every later feature (explorer, analytics, duplicates, AI tools, export) reads
scan data through one path. That path must scale to millions of rows without
holding them in Rust or React memory, must be readable while a scan is still
writing, and must keep concurrent scans fully isolated (CLAUDE.md invariants
4–6). Index choices trade query latency against scan write throughput, so they
have to be measured, not guessed.

## Decision

1. **Two database kinds, versioned migrations from day one.**
   `catalog.db` (`db/catalog.rs`, schema v1: `scans`, `saved_locations`,
   `settings` key/JSON, `recent_imports`) and one `scans/<id>.db` per scan
   (`db/scan_db.rs`, schema v1: `scan_metadata`, `nodes`, `scan_errors`,
   `directory_stats`). Both use the forward-only `user_version` runner in
   `db/migrations.rs`; opening a newer schema fails with a typed error instead
   of migrating downwards. `ScanDb::create` refuses to reuse a file, so two
   scans can never share a database. WAL mode lets the UI read while the
   writer commits.
2. **Enum columns store the serde camelCase string** (`db/codec.rs`) so DB
   values, Rust and the IPC wire format never drift.
3. **`ScanWriter` implements `ScanSink`.** Each `records` batch is one
   transaction with a cached prepared statement; the extension is derived on
   write (lower-case, no dot). `finalize(state)` runs for every terminal state
   (cancelled included) and, in one transaction: builds the secondary indexes,
   materialises `directory_stats` bottom-up (one `INSERT … SELECT` per depth
   level, deepest first — nodes carry `depth`, supplied by the scanner),
   recomputes totals from the stored rows, sets `aggregates_ready`, then runs
   `ANALYZE`. Nothing is aggregated in Rust collections.
4. **Indexes are evidence-based** (2,000,001-row fixture,
   `cargo run --release --example query_bench`, Apple silicon, release build):
   - During the scan only `nodes(parent_id)`, `nodes(object_type, depth)` and
     `scan_errors(node_id)` exist. Maintaining the four secondary indexes during
     random inserts dropped bulk load from ~131k rows/s (300k rows) to 37k
     rows/s at 2M rows; building them sorted at finalize gives 91k rows/s for
     the load plus 7.9 s finalize (indexes + rollups + ANALYZE).
   - The secondary indexes are partial (`WHERE object_type <> 1`) and
     _covering_ for their aggregate: `(extension, logical_size,
allocated_size)`, `(modified_at, logical_size, allocated_size)`,
     `(owner_sid, modified_at, logical_size, allocated_size)`, plus
     `(logical_size DESC)` for top-N. Single-column partial indexes were
     actively harmful: SQLite chose them for whole-table aggregates and paid a
     table lookup per row (age breakdown 3.0 s vs 0.28 s covering, extension
     1.15 s vs 0.10 s).
   - Even with covering indexes present the planner still picks a
     non-covering one for `GROUP BY <expression>` (age buckets), so root-scope
     aggregates use `INDEXED BY` once `aggregates_ready`; sub-tree scopes use
     the parent index through a recursive directory CTE. The CTE's
     `+n2.object_type = 1` stops the planner from walking the
     `(object_type, depth)` index per recursion step (82 s → 0.4 s before
     `ANALYZE` statistics exist).
   - Measured medians on the 2M-row DB: children page 2 ms; scope summary
     <1 ms (from `directory_stats`); top-100 files root <1 ms / large subtree
     330 ms; extension breakdown root 82 ms / subtree 350 ms; age buckets
     270 ms; owner stale ranking 141 ms; filtered search page 130–160 ms
     (+135 ms with totals); errors page <1 ms.
5. **`QueryService` trait + `SqliteQueryService`.** Eight read-only operations
   (scope summary, children, largest files, search with AND filters/sort/page,
   extension/age/owner breakdowns, scan errors). All SQL is parameterised;
   `LIKE` input is escaped; page size is clamped to 1,000, breakdown limits to
   500, filter lists to 200 entries; timestamps for age/staleness are supplied
   by the caller for determinism. Results carry `partial` (scan not terminal).
   Directories sort by their rolled-up size once aggregates exist. One cached
   read-only connection per scan sits behind a mutex.
6. **Tauri commands are thin.** `commands/query.rs` validates the scan id and
   delegates to plain functions over `AppState` (unit-testable without a Tauri
   runtime). No `execute_sql` or raw filter strings cross IPC. The TypeScript
   mirror lives in `src/lib/tauri/dto/query.ts` + `commands/query.ts`.
7. **Fixtures never touch the filesystem.** `fixtures::generate` streams a
   deterministic tree (xorshift PRNG, weighted extensions, skewed owners and
   ages, unicode names, zero-byte files, junction reparse points, denied and
   detached errors) into any `ScanSink`; `FixtureScanner` adapts it to the
   `Scanner` trait. Tests compute expectations from the emitted records
   independently of SQL. The 2M-row DB is generated on demand into
   `src-tauri/target/fixtures/` (git-ignored), never checked in.

## Review hardening (same phase)

A hostile-review pass added, with tests:

- Query commands are `async` and run on the blocking pool
  (`commands/query.rs::blocking`); a plain `#[tauri::command]` executes on the
  invoking thread (tauri-macros `ExecutionContext::Blocking`) and would freeze
  the webview for the duration of a 2M-row aggregate.
- `ScanWriter` maintains `scan_metadata` counters inside the same transaction
  as each batch/error insert, so the root `scope_summary` of a running scan is
  O(1) from metadata instead of a table scan per poll (progress snapshots are
  no longer a correctness dependency).
- `ScanDb::open_read_only` verifies the four core objects are real tables
  (imports are treated as malicious; a view named `nodes` is rejected).
- IPC lists are bounded/deduped (`object_types`, `extensions`, `owner_sids`)
  and timestamp arithmetic saturates.
- `CatalogDb::set_setting` rejects keys that name secrets.

## Consequences

- Queries against a scan that is still running use live aggregation over the
  parent index (no rollups, no covering indexes yet); they are correct but
  slower on very large partial trees. The UI marks them partial.
- A scan whose process died before `finalize` has no secondary indexes or
  rollups; a later "repair" (re-run finalize) is straightforward because
  finalize is idempotent (`CREATE INDEX IF NOT EXISTS`, `DELETE` + rebuild).
- Adding an index means re-running the benchmark and updating this ADR; the
  schema comment in `scan_db.rs` says so.
- Substring search over 2M paths is a table/index scan (~150 ms). Acceptable
  for V1; an FTS/trigram index is a possible future migration.
