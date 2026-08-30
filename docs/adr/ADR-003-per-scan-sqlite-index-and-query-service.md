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

## Review hardening (Phase 08 hostile review)

A second review pass measured the _scoped_ request set (the user picks a folder
in the tree, everything re-queries with `filter.scope = <node>`), which the
original benchmark only covered for a small subdirectory:

- **`idx_nodes_dir_parent`** (`CREATE INDEX ... ON nodes(parent_id) WHERE
object_type = 1`) was added to `SCAN_DB_SECONDARY_INDEXES`. Without it the
  subtree CTE has to fetch the table row of _every_ child — 2M random row
  lookups — only to test `object_type`, because `idx_nodes_parent` covers the
  id but not the type. On the 2M-row fixture, whole-tree scope:

  | statement                              | before |   after |
  | -------------------------------------- | -----: | ------: |
  | subtree CTE alone                      | 3.96 s | 0.050 s |
  | largest files (scoped)                 | 7.71 s |  3.68 s |
  | extension breakdown (scoped)           | 8.32 s |  4.51 s |
  | scope summary aggregate (145k subtree) | 0.27 s | 0.014 s |

- The unary `+` hint on `object_type` (decision 3 above) _prevents_ the partial
  index from being used, so the CTE now has two forms and
  `query::sqlite::subtree_cte(aggregates_ready)` picks one. A finalized scan has
  the index and uses the plain predicate; a scan that is still running has no
  secondary indexes and no `ANALYZE` statistics, so it keeps the `+` and the
  protection this ADR originally documented. Databases finalized by an older
  build simply have neither index nor hint benefit — measured neutral.
- What is _not_ fixed: the second half of a scoped query (fanning out
  `parent_id IN sub` across 2M rows and sorting them) still costs seconds when
  the scope is the entire tree. Scoping to the root node is the pathological
  case; ordinary subtrees are far below the PR-3 budget. A per-directory
  materialisation would be the next step if it becomes a real complaint.
- **Connection cache bound.** `SqliteQueryService` cached one open connection
  per scan id and never released it; each carries a file handle and up to
  `cache_size` (64 MiB) of page cache, so a session that browsed many scans grew
  without limit (PR-2 is explicit that memory must be bounded by window sizes,
  not retention). It is now an LRU of `MAX_CACHED_CONNECTIONS` (4); an evicted
  handle stays alive through its `Arc` until the query using it finishes.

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

## Phase 15 revision — query-plan tuning (2026-08-18)

No index was added. Four changes were made to how existing indexes are reached,
each measured on the shared 2,000,001-row fixture (seed 2026) that
`docs/BENCHMARKS.md` now defines; that document holds the environment block and
the full p50/p95 table.

**1. State `object_type <> 1` when the filter is provably files-only.** Every
secondary index is partial on `WHERE object_type <> 1`, and SQLite uses one only
if it can _prove_ the query implies that predicate. It could not: the filter
emitted `+n.object_type IN (?)`, whose deliberate unary `+` is opaque to the
proof, and an `IN` list would not establish it anyway. A filter naming no
directory type — or naming any extension, since `extension_of` returns `None`
for every directory — now says `object_type <> 1` outright as a redundant
conjunct.

| statement                                   |   before |    after |
| ------------------------------------------- | -------: | -------: |
| `extension = 'pdf'`, sort size desc, page 1 | 180.5 ms |   0.1 ms |
| owner + `modified_before`, sort mtime desc  | 195.9 ms |   0.1 ms |
| whole-table sort (gains no index)           | 213.8 ms | 222.8 ms |

The last row is the cost: one extra predicate per row, ~4%, on shapes that
cannot benefit.

**2. Scoped top-N by size picks its plan by subtree size.** The two available
plans move in opposite directions — fanning the subtree out through
`idx_nodes_parent` costs proportionally to subtree size, while driving from the
global `idx_nodes_file_size` costs proportionally to total files ÷ subtree size.
Neither wins everywhere:

| subtree files |   fan-out | `INDEXED BY` |
| ------------: | --------: | -----------: |
|            16 |    0.0 ms |    2814.2 ms |
|         2 857 |    2.2 ms |     138.2 ms |
|        10 002 |    8.5 ms |      13.8 ms |
|        21 441 |   36.6 ms |       6.1 ms |
|     1 920 039 | 2878.3 ms |      71.6 ms |

`INDEXED BY` is a hard directive with no fallback, so the threshold sits at
20,000 — just above the ~12k crossover, where both plans are single-digit
milliseconds and a misjudgement is cheap either way. `largest_files` also stops
carrying the `LEFT JOIN directory_stats` into its ordering phase, where
`object_type <> 1` guarantees it can never match.

**3. Age-breakdown cutoffs are bound, not interpolated.** They derive from
`request.now`, so interpolating them made the SQL text different on every call.
`prepare_cached` missed every time, and each miss pushed another one-shot
statement into a fixed-size cache shared with every other query on that
connection.

**4. `scan_metadata` is read through `prepare_cached`.** `with_db` reads it
before _every_ query, and it was re-preparing 23 columns each time.

**Rejected, with the number:** a covering partial index on `created_at`
mirroring `idx_nodes_modified`. `created_at` is indexed by nothing, so
`created_after`/`created_before` and `SortKey::CreatedAt` are full passes. But
finalize already costs 16.2 s of 62.6 s total ingest, and a seventh index is a
write-path cost every scan pays for a filter the UI does not expose by default.
The measurement that would settle it was not completed. Per the rule above, an
index does not get added on the strength of an argument.

## Revision — trigram substring index (2026-08-29)

The Consequences section above records substring search as an unindexed scan
"acceptable for V1; an FTS/trigram index is a possible future migration". This
revision adds that index, as schema version 3, with the measurement the rule
above requires (issue #19). `docs/BENCHMARKS.md` holds the paired runs.

**What was added.** `nodes_fts`, an external-content FTS5 table over
`nodes(name, display_path)` with `tokenize='trigram'` and `detail='column'`.
There are no triggers: the scan's insert path is untouched, and the index is
filled once in `ScanWriter::finalize` (`INSERT INTO nodes_fts(nodes_fts)
VALUES('rebuild')`, idempotent like the rest of finalize) next to the secondary
indexes. `scan_metadata.fts_ready` records that this happened.

**How it is queried.** `name_contains` and `path_contains` add
`n.id IN (SELECT rowid FROM nodes_fts WHERE nodes_fts MATCH ?)` in front of the
existing `LIKE` predicate, which is kept. The `MATCH` argument is the term's
trigrams, column-qualified and AND-ed (`name:"rep" AND name:"epo" ...`). Two
facts forced that shape, both found by test rather than by reading:
`detail='none'` (the first choice, smallest index) rejects column-qualified
queries, and neither `none` nor `column` supports phrase queries. Keeping the
`LIKE` is what makes the result exact — FTS5's Unicode case folding is wider
than `LIKE`'s ASCII folding, and AND-ed trigrams need not be adjacent — so the
index only chooses candidates. The parity test runs every term through both
paths and against a computation that does not use SQLite.

**When it is not used.** Terms shorter than three characters (no trigram to
look up); scans that have not finalized; and databases finalized at schema 2,
which the read/write open migrates to an empty `nodes_fts` with `fts_ready =
0`. That last case is why `fts_ready` is a separate flag from
`aggregates_ready`: a migrated schema-2 database has `aggregates_ready = 1`
and nothing in the index, and routing its searches through it would return no
rows. `path_starts_with` stays `LIKE`; a prefix pattern already uses the
ordinary B-tree well enough and a trigram index adds nothing to it.

**Import.** `.omniscan` packages carry the schema of the build that exported
them, and import validated the staged copy through `open_read_only`, which
never migrates — so every schema-2 package would have been refused with
`SCAN_DB_SCHEMA_OUTDATED` on the first schema bump. Import now migrates the
staged copy (read/write open, then the read-only validation as before) only
when that specific refusal is returned; too-new, schema-less and crafted files
keep their own refusals.

**Measured (2,000,001-row fixture, seed 2026, same machine, same day):**

| measurement                                        |       before |      after |
| -------------------------------------------------- | -----------: | ---------: |
| `name contains 'report'`, page 1, p50 / p95        | 218 / 220 ms | 94 / 96 ms |
| same, with totals, cold single run (`two_million`) |        6.0 s |     178 ms |
| `path contains 'report'`, count (CLI, warm)        |       465 ms |     102 ms |
| term matching nothing, count (CLI, warm)           |       215 ms | 0.2–0.5 ms |
| finalize                                           |       19.6 s |     33.5 s |
| database file                                      |      615 MiB |   1098 MiB |

`'report'` matches 76,678 rows (3.8%), so its 94 ms is mostly 76k rowid
lookups after a 6.8 ms index probe; it was kept as the benchmark term because
it is the unflattering case. The cost is the file: `nodes_fts` is 480 MiB, of
which `display_path` is ~363 MiB (a name-only index measured 117 MiB, 3.4 s
to fill), because every row's path repeats all of its ancestors' trigrams.
Dropping `display_path` from the index — `path_contains` back to a 465 ms
scan, file +19% instead of +79% — is the first thing to reconsider if the size
matters more than path search; the number to decide it with is here.
