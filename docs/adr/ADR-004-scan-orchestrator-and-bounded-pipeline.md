# ADR-004: Scan orchestrator, bounded pipeline and crash recovery

- Status: accepted
- Date: 2026-08-15
- Phase: 04 (scan orchestrator, bounded pipeline, mock scanner, progress events)

## Context

Scans must run concurrently, be cancellable one at a time, keep memory flat
regardless of tree size (PRD PR-2/PR-4), stay queryable while running, and
survive crashes without leaving phantom "running" scans (PRD §12). The
Windows enumerator arrives in the next phase, so the concurrency and
cancellation architecture is built and tested against deterministic mock
scanners first.

## Decision

1. **Thread-based pipeline, no async runtime dependency.** `scan/pipeline.rs`
   runs the `Scanner` on one dedicated thread and the writer loop on the
   session's runner thread — two threads per running scan, plus the `workers`
   enumeration threads the Windows scanner spawns (`2 + workers`; this ADR was
   written in Phase 04 against the mock scanner and said "exactly two" until
   Phase 15 corrected it). All of those counts are bounded by
   `max_concurrent_scans` and `max_workers_per_scan`.
   `std::sync::mpsc::sync_channel` provides the bounded queue; when the writer
   is saturated the scanner blocks in `send` (backpressure). Records are never
   retained after `write_records`; the memory bound per scan is
   `queue_capacity_batches × batch_size` records.
   Tauri commands stay `async` and hop to `spawn_blocking`, so nothing here
   needs tokio and the manager is fully testable in plain `cargo test`.
   Queue occupancy is tracked with a signed counter updated before the
   handoff, so `peak_queue_depth` is bounded by `queue_capacity_batches + 2`
   (queued messages, the one in flight, and the one just received but not yet
   uncounted) and can never underflow. That is a _single-producer_ bound and it
   describes the writer channel only. The scanner-side channel has N producers,
   so its bound is `channel_capacity + workers + 1`; Phase 15 instrumented it
   separately as `peak_scanner_queue_depth` rather than folding two different
   units into one number (ADR-016 decision 5).
2. **Every bound is explicit configuration** (`ScanResourceConfig`:
   `max_concurrent_scans`, `global_worker_budget`, `max_workers_per_scan`,
   `batch_size`, `queue_capacity_batches`, `progress_interval_ms`). Read from
   the catalog `settings` row `scan.resources`, always passed through
   `validated()` so a corrupt/hostile row cannot disable a bound.
3. **Global worker budget** is a cancellation-aware counting semaphore
   (`scan/budget.rs`). A session acquires its permits _before_ moving from
   `Queued` to `Running`; a scan cancelled while queued still finalizes an
   empty, inspectable database. Permits are RAII and always returned.
4. **One `ScanSession` per scan** with its own cancellation token, progress
   cell, permits, runner thread and database (`ScanDb::create` refuses an
   existing file). Cancellation is observed by the scanner at batch
   boundaries; the writer always drains what is queued and then `finalize`s
   with the terminal state, so partial results are persisted and aggregated
   for every outcome (cancelled, failed, completed).
5. **Failure semantics.** Writer failure closes the channel → the scanner's
   next `send` fails with `SCAN_WRITER_STOPPED` → state `Failed` with the
   original writer error. Scanner/thread panics are caught and become
   `SCAN_PANIC`. A failed `finalize` never hides the first error (attached as
   detail). The catalog row is filled from the database's own counters after
   finalize; the session state wins if the two disagree.
6. **Progress events are throttled per scan** (`progress_interval_ms`,
   default 250 ms → ≤4/s) plus one forced final event; state changes always
   emit. Payload is the full `ScanSummary` on `scan://progress` /
   `scan://state` (the plain channel names the frontend already subscribes
   to; the scan id is inside the payload). "Seen" counters flow from the
   scanner into a shared `ProgressCell` without taking a queue slot;
   "committed" counters come from the writer, so the UI never sees more
   committed than seen.
7. **Crash/restart discovery** (`scan/recovery.rs`): at start-up, catalog rows
   still non-terminal are labelled `failed`/`SCAN_INTERRUPTED` first (cheap),
   orphan `scans/*.db` files are registered, rows whose file is missing get
   `SCAN_DB_MISSING`, then each interrupted database is finalized
   (`ScanWriter::resume` + `finalize(Failed)`) so its partial data is fully
   queryable. Runs on a background thread from `setup`. On exit the app cancels
   all scans and waits up to 3 s for them to persist; anything slower is
   picked up by recovery next time.
8. **Mock scanner streams generated trees.** `MockScanner::generated(FixtureSpec)`
   reuses the Phase 03 fixture generator (nested directories, junctions,
   denied/detached errors) so multi-million-record scans are simulated with
   flat memory; `with_batch_delay` paces emission for tests that observe a
   running scan. `MockScannerFactory` seeds the tree from the target path so
   dev scans are repeatable on every platform until `WindowsDirectoryScanner`
   replaces it.

## Review hardening (Phase 08 hostile review)

**The catalog lock is the interlock between `start_scan` and start-up
recovery.** `AppState::recover_incomplete_scans` labels every non-terminal
catalog row `failed` and calls `ScanWriter::resume(..).finalize(..)` on its
database. It read the set of live sessions _before_ taking the catalog lock, so
a scan that registered in that window was treated as a crash victim: recovery
finalized the database its own writer was still committing to, which builds the
rollups and flips `scan_metadata.state` to a terminal value — so
`ScanMetadata::is_partial()` turns false and the still-growing scan starts
reporting itself as complete with partial aggregates. Reproduced in 3-4 of 40
concurrent start-ups before the fix.

Now `start_scan` holds the catalog guard across estimation, session
registration, database creation and the catalog upsert, and recovery reads the
live set _after_ locking. Neither an unregistered database file nor a catalog
row without a live session can exist while recovery runs.
`tests/scan_recovery.rs` runs the start-up interleaving 40 times.

## Consequences

- Backpressure, cancellation, three-way concurrency, writer failure, error
  stream preservation, live queries during a scan, queue bounds, event
  throttling and recovery are covered by `tests/scan_pipeline.rs`; a
  2M-record streaming run is available as an ignored test
  (`two_million_record_mock_scan_streams_with_flat_memory`, run with
  `cargo test --release --test scan_pipeline -- --ignored`). Since Phase 15 it
  shares one seed and batch size with the other 2M benchmarks via
  `fixtures::bench`, so the three are finally comparable; see
  `docs/BENCHMARKS.md`.
- Live pipeline counters were published only after the run finished until
  Phase 15, so the dashboard read zeros for a scan's whole duration. They are
  now published on the existing progress throttle (ADR-016 decision 4), and
  terminal sessions are evicted rather than retained for the process lifetime
  (ADR-016 decision 6).
- The catalog lock is held for the whole recovery pass; with very large
  interrupted databases `list_scans` may wait a few seconds right after
  start-up. Chunked recovery is a follow-up if this shows up in practice.
- Windows-specific behaviour (long paths, UNC, reparse, permissions) is not
  exercised here; `internal_path_for` only builds strings and must be verified
  on Windows in the scanner phase.
