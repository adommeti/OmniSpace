# ADR-016: What we measured, what the instrumentation was lying about, and what a diagnostic bundle may contain

- Status: accepted (Windows performance unmeasured)
- Date: 2026-08-18
- Phase: 15 (performance, resilience, and diagnostics hardening)

## Context

Phase 15 was framed as "prove the architecture holds at expected scale". The
first finding was that most of the proving apparatus already existed and had
been quietly drifting.

`FixtureSpec::large` has generated exactly 2,000,001 deterministic rows since
Phase 03. `examples/query_bench.rs` has timed sixteen query shapes against it
and dumped `EXPLAIN QUERY PLAN`. Two `#[ignore]`d integration tests have run
2M-row workloads. ADR-003 carries measured numbers from that harness and a
standing obligation: _"Adding an index means re-running the benchmark and
updating this ADR."_

But the three benchmarks used three different seeds (2026, 7, 1), two batch
sizes and two cache locations, so they described three unrelated databases and
their numbers were never comparable. None of them computed percentiles, though
TEST_STRATEGY.md §5 asks for "common query p50/p95". None measured memory,
though PRD.md sets a ~500 MB working-set target. And none emitted anything a
machine could diff.

Worse, the live instrumentation was reporting zeros. `PipelineMetrics` tracked
queue depth and backpressure waits, but the counters were only harvested after
`producer.join()`, so `ScanSessionSnapshot.metrics` stayed at zero for a scan's
entire duration — while `ResourcePanel.tsx` and `ActiveScanCard.tsx` rendered
those very fields live. The dashboard had always shown "0 backpressure waits".

So the phase's real subject was not building measurement. It was making the
measurement that already existed honest, and then acting on what it revealed.

## Decisions

### 1. One fixture definition, in one place

`src/fixtures/bench.rs` owns the seed (2026), the batch size (2,000 — the
shipped `ScanResourceConfig` default, so the benchmark measures the shipped
configuration and not a benchmark-only one), the cache location and the
sampling policy. All three benchmarks read from it.

The seed is part of the cache filename (`bench-2000001-s2026.db`). Changing
`BENCH_SEED` now misses the cache instead of silently reporting new-seed numbers
measured against an old-seed database.

### 2. Percentiles are nearest-rank, and their weakness is stated

p50/p95 over 20 samples with one discarded warmup. Nearest-rank returns a real
observed run rather than interpolating between two. p95 at N=20 is the
second-slowest of twenty runs, which is not a converged tail estimate, and
`docs/BENCHMARKS.md` says so at the point of use rather than in a footnote. The
two widest p50→p95 gaps in the results are labelled as exactly that
imprecision.

### 3. Memory is measured by `ps`, or not at all

The crate sets `unsafe_code = "deny"` and that applies to examples, so
`task_info` and `GetProcessMemoryInfo` are unreachable without either an
`allow` or a new dependency. Neither is worth it for a benchmark. RSS comes from
`ps -o rss=`; where that cannot produce a trustworthy number the harness reports
"not measured" rather than estimating one.

The measured 425.9 MiB sits under PRD.md's ~500 MB target, but the benchmark
process has no WebView2, no UI and no Tauri runtime. It is evidence about the
scan and query engine, not about the shipped application, and BENCHMARKS.md
refuses the stronger claim.

### 4. Live counters are published on the existing throttle

The writer loop already publishes throttled progress every
`progress_interval_ms` (250 ms default). The queue counters are lock-free
atomics that were already being maintained. Publishing them on that same tick
costs nothing and makes `peak_queue_depth` and `backpressure_waits` truthful
while a scan runs, which is what the UI was always claiming to show.

### 5. Both queues are instrumented, and reported separately

There are two chained bounded channels, not one: enumerate→collector (capacity
16, carrying chunks of up to 256 records) and collector→writer (capacity 8,
carrying batches of 2,000). Only the second was ever measured, so the published
`peak_queue_depth` understated resident records by roughly 45%.

`peak_scanner_queue_depth` is reported alongside it rather than summed into it.
They have different units — chunks and batches — and one has many producers
while the other has one, so a single number would be a worse lie than the one
being fixed.

ADR-004 decision 1 said `peak_queue_depth` is bounded by
`queue_capacity_batches + 2`. That is a single-producer bound; with N
enumeration workers the scanner-side bound is `capacity + workers + 1`. The
assertion and the ADR text were both wrong and are both corrected.

### 6. Terminal sessions are evicted, not accumulated

`ScanManager::prune_finished()` existed and was called only from a test. The
registration cap counts non-terminal sessions only, so finished `Session`
structs — target, display name, progress, metrics, failure, join handle — were
retained for the process lifetime, and `list_sessions()` fed a payload the UI
polls every two seconds.

`TERMINAL_SESSION_RETENTION = 8` keeps the most recently retired sessions so the
dashboard can still show a just-finished scan, and evicts the rest. Nothing is
lost: `complete_session` has already written authoritative counters to the
catalog, so a terminal `Session` is a cache. `cancel` continues to distinguish
`SCAN_NOT_ACTIVE` from `SCAN_NOT_FOUND`.

**This is the decision the phase's acceptance criterion is about.** The obvious
fix — raise `max_registered_scans` — is precisely "solving memory issues by
raising arbitrary limits while retaining all records", and was rejected.

### 7. The duplicate engine gets the bounds the scan pipeline already had

`read_candidates` materialised one `Vec<CandidateRow>` spanning up to 500 size
classes, each row carrying two path strings, before writing anything.
`confirmed_members` had no `LIMIT` and loaded every member of a hash class.
Both are now paged. The scan pipeline has documented its memory bound as
`queue_capacity_batches × batch_size` since Phase 04; the duplicate engine had
no equivalent, which is why it was where the memory actually went.

### 8. Indexes: measure, then decide — and one candidate was rejected

`created_at` is indexed by nothing, so `created_after`/`created_before` filters
and `SortKey::CreatedAt` are full passes over 2M rows. The obvious fix is a
covering partial index mirroring `idx_nodes_modified`.

**It was not added in this phase.** Every secondary index is built at finalize,
and finalize already costs 16.2 s of the 62.6 s total ingest. Adding a seventh
index is a real write-path cost paid by every scan, against a filter the UI does
not expose by default. The measurement to justify it was not completed before
the phase ended, and adding an index on the strength of a plausible argument is
exactly what ADR-003 forbids. It is recorded as outstanding, with the number
that would settle it.

What was changed instead is documented in ADR-003: stating `object_type <> 1` as
a redundant conjunct when a filter is provably files-only (180.5 ms → 0.1 ms),
a size-threshold-gated `INDEXED BY` for scoped top-N, binding the age-breakdown
cutoffs so `prepare_cached` stops missing on every call, and caching the
per-call metadata read.

### 9. `OFFSET` is clamped

`PageRequest::clamped` clamped `limit` and passed `offset: u64` through
untouched. The AI tool layer defended itself with `MAX_TOOL_OFFSET` and called
this "the only caller-controlled unbounded input in the query surface"; the
query layer did not. `MAX_PAGE_OFFSET = 1_000_000` is far past any reachable UI
page while refusing an arbitrary walk.

### 10. A busy database is not a broken one

Every `rusqlite::Error` collapsed into `SQLITE_FAILURE` / `retryable: false`, so
transient lock contention was indistinguishable from a schema violation — and a
writer error is fatal to a scan. `DB_BUSY` (retryable) and `DISK_FULL` are now
distinct, and `db::retry::with_retry` wraps the batch write and error write with
five bounded attempts.

The retry predicate keys on the _code_, not on `retryable`. Several unrelated
errors set `retryable` — a disconnected share, a scan-limit refusal — and must
not be pulled into a retry loop. A primary-key violation still fails on the
first attempt.

### 11. Failure injection is a test seam in production code, deliberately

`MockScanner` emitted all records and then all errors, so every existing
"SMB disconnect" test tripped the watchdog _after_ enumeration had already
finished. The behaviour that matters — the watchdog cancelling a live producer
mid-scan — had never been exercised. `RecordFault` interleaves errors into the
record stream. It is a seam in shipped code and is documented as such; the
alternative was continuing to assert a property nothing tested.

### 12. Diagnostics redaction: token, never mangle

ADR-014 decision 5 refuses to rewrite path text in AI tool results, because
paths are what navigation addresses and silently altering what is on disk
violates the product's truthfulness principle. SECURITY_AND_PRIVACY.md §10
allows "path when diagnostics policy permits" and requires "a privacy-aware
diagnostic export mode".

The export takes `includePaths`, defaulting to **false**. Redacted, every path
becomes an opaque token derived from a per-export random salt: identical paths
correlate within one bundle, and nothing correlates across bundles or reverses.
Unredacted, paths are included verbatim — never mangled, honouring ADR-014.

Redaction applies to the exported artifact only. The in-app screen shows the
user real data about their own machine.

The redactor also scrubs free text, not just structured path fields.
`AppError.details` carries `err.to_string()` from rusqlite and `std::io`, which
routinely contains a path; a redactor that only walked typed fields would leak
through the error strings.

### 13. Diagnostics is a secondary rail item, and the specs disagreed

UX_SPEC.md §4 puts "diagnostics/help" in the Home header. PRD.md §FR-1300 lists
Diagnostics as a Settings section. UX_SPEC.md §2's primary navigation names
neither. It is a secondary nav-rail item beside Settings — the simplest
placement that satisfies both readings without inventing a third place to look.

### 14. No logging subsystem was built

PRD FR-1400 asks the bundle to include "scan logs". There is no logger: the
`logs/` directory is created by `AppDirs::ensure()` and nothing has ever written
to it. Building one is a phase of its own, and shipping an empty `logs` key
would imply coverage that does not exist. The bundle carries what genuinely
exists — counters, resource snapshot, session snapshots, and scan errors — and
the omission is recorded here rather than disguised.

## Consequences

- The benchmark is reproducible and its output is machine-readable, but
  **nothing compares two reports**. There is no benchmark job in CI and no
  enforced threshold. TEST_STRATEGY.md §5 asks for "regression thresholds or
  dedicated benchmark jobs"; this phase delivered the artifact, not the job.
- The interactive browse path is comfortably fast — every `list_children`,
  `scope_summary`, `largest_files` and error page lands under 6 ms on the 2M
  fixture, most under 1 ms. Whole-scan aggregates cost 100–400 ms and are the
  numbers to watch for regression.
- `include_totals` costs ~270× the page it accompanies (0.29 ms → 77.83 ms for
  the same filter). The `COUNT` is the entire cost.
- The `created_at` index remains unbuilt, and substring search remains an
  unindexed scan by ADR-003's earlier decision.
- `PRD.md`'s ~500 MB target is met by the engine but has never been measured for
  the shipped application, because nothing measures WebView2.

## What is not measured

**Windows performance is unmeasured.** Every number in `docs/BENCHMARKS.md` is
macOS on Apple Silicon against an in-process synthetic generator. Nothing here
touched NTFS, ran `FindFirstFileEx`, called `GetNamedSecurityInfo`, crossed SMB,
or read a byte of real file content on the scan path. The Windows CI job
compiles the platform-specific code; it does not benchmark it (ADR-011).

The owner-enrichment figure uses a mock enricher and is a floor on engine
overhead, not a forecast — the real Windows cost is network round-trips to a
domain controller, a different kind of cost rather than a larger one. The
duplicate-hash figure is a single page-cached file, so it is a CPU rate and not
a disk rate, and it is not an end-to-end duplicate run.

"React initial visible rows" from TEST_STRATEGY.md §5 is not measured by
anything, because no UI runs in any benchmark here.

Three resilience properties are asserted only in simulation and would need a
size-limited volume to prove: that SQLite raises `SQLITE_FULL` rather than a
generic `SQLITE_IOERR` at the real boundary, that `VACUUM INTO` fails cleanly on
a full volume, and anything about the Windows disk-full codes.

## Revision — regression comparison (2026-09-08)

The Consequences bullet above ("nothing compares two reports... this phase
delivered the artifact, not the job") is now half stale. `omnispace_lib::
fixtures::bench_compare` and the `bench_compare` example exist and diff two
`OMNISPACE_BENCH_JSON` reports' p50s against a threshold, refusing when the
environment blocks do not describe the same database or build
(`docs/BENCHMARKS.md` "Regression tracking"). `.github/workflows/
windows-bench.yml` runs `query_bench` on the self-hosted Windows runner
(manual dispatch or weekly) and compares its report against a committed
baseline the same way.

What has not changed: no Windows run has been recorded yet, so the artifact
half of this ADR's finding stands until one is. The status line above stays
"accepted (Windows performance unmeasured)" until that first run's report is
committed as `docs/bench-baselines/windows-x64.json` and its environment block
lands in `docs/BENCHMARKS.md` (#48).
