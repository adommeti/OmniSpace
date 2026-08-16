# ADR-008: Multi-scan governance (admission, fair budgets, pause, disconnect)

- Status: accepted
- Date: 2026-08-16
- Phase: 08 (multi-scan UX and resource governance)

## Context

Phase 04 gave every scan its own session, database, cancellation token and a
single global `WorkerBudget`; each scan acquired its whole worker allowance
up front and held it until it finished. That is safe but not fair: with a
budget of 8 and two scans asking for 4 workers each, a third scan blocked
until one of them completed, and `start_scan` refused anything beyond
`max_concurrent_scans` instead of queueing. There was also no way to pause, no
handling for a share that disappears mid-scan, and no way to see what the
machine was actually spending on scanning (PRD FR-201, FR-202, FR-1300,
FR-1400, PR-4/PR-5; UX_SPEC §4 active scan card).

## Decisions

1. **A `ScanGovernor` owns four separate budgets** (`scan/governor.rs`):
   admission (how many scans run at once), metadata workers (enumeration),
   network workers (SMB), owner workers (SID resolution). Owner work no longer
   borrows the enumeration allowance, and PR-5's "separate concurrency limits
   for network work" is a real limit rather than a comment. Every budget is an
   RAII permit, so a scan that ends, panics or pauses returns everything.

2. **Fairness rule: one guaranteed worker, extras only from the surplus.**
   `ScanResourceConfig::validated` clamps `max_concurrent_scans` to
   `global_worker_budget`, so an admitted scan always finds one permit. Beyond
   that a scan may take extras only while one permit stays free for every scan
   slot that is still empty. A 20 TB SMB scan therefore cannot starve a local
   scan started a minute later; the worst case for the newcomer is
   single-worker operation. Network targets get a smaller per-scan cap
   (`max_workers_per_network_scan`, default 2) on top.

3. **Extra scans queue instead of being refused.** `start_scan` now registers
   the session and its runner thread blocks on admission (state `Queued`,
   holding no resources, cancellable). `SCAN_LIMIT_REACHED` moved to
   `max_registered_scans` (default 16), which bounds how many waiting runner
   threads may exist — the backlog is capped, not the useful concurrency.

4. **Pause is real, or it is not offered.** `ScanControl` (cancellation + a
   pause gate) replaces the bare `CancellationToken` in the `Scanner` trait.
   Scanners park at a _job_ boundary — a fully enumerated directory with its
   handles closed — because an idle SMB directory handle can be dropped by the
   server. The pipeline's writer loop uses `recv_timeout`, so it only parks
   once the channel has gone quiet (all producers parked); at that moment the
   orchestrator drops the scan's `WorkerGrant`, reports `Paused`, and blocks
   until the user resumes or cancels. Resuming re-acquires _exactly_ the same
   worker count (`regrant`) because the scanner's threads already exist; while
   it waits the scan shows as `Queued`. Pause is refused with
   `SCAN_NOT_PAUSABLE` once the scan has left the enumeration phase — there is
   nothing left to park, and a request that cannot be honoured must not look
   like it was.

5. **A disconnect ends the scan without discarding it.** Errors carry Win32
   codes; `ErrorCategory::for_os_code` classifies the 51–71/1231 network
   family. For network targets the pipeline counts consecutive network errors
   and, past `network_error_streak_limit` (default 64), stops enumerating and
   finalizes as `CompletedWithErrors` with a retryable `TARGET_DISCONNECTED`
   failure. Everything committed before the interruption stays queryable; only
   a disconnect with nothing committed is a `Failed` scan.

6. **Lifecycle metadata is persisted while the scan runs.** Catalog schema v2
   adds `phase`, `heartbeat_at` and `paused_ms`, written through a cheap
   `update_scan_lifecycle` UPDATE at most every `heartbeat_interval_ms`
   (default 5 s). Recovery uses it to say _what_ was interrupted and when
   ("Last alive … while enumerating; N objects had been committed") instead of
   a bare "something happened". Per-scan databases remain the only high-volume
   writers; the shared catalog is touched only at lifecycle transitions and
   heartbeats.

7. **Diagnostics are a bounded, secret-free snapshot.**
   `get_scan_diagnostics` returns the four budgets, per-session worker counts,
   throughput (records/s and bytes/s over _working_ time, pauses excluded),
   queue depth, backpressure waits and pause totals — no file contents, no
   credentials, no per-node data. The dashboard polls it only while scans are
   active (2 s).

8. **The dashboard explains the governor.** `ResourcePanel` shows the budgets
   as segmented meters (real permits, not percentages) plus batch size, queue
   capacity, peak queue depth and backpressure waits; each active card carries
   its own pause/resume/cancel/open controls, worker count, throughput and a
   "waiting for resources" chip. A paused card offers "Inspect partial
   results", because a parked scan's database is queryable like any other.

## Consequences

- Positive: three or more scans coexist predictably; an SMB scan cannot
  monopolise the machine; pausing genuinely returns resources; an interrupted
  share leaves an inspectable, clearly labelled scan; the UI can explain why a
  scan is queued or single-worker.
- Negative / follow-ups (genuinely deferred):
  - Pause takes effect only at a directory boundary, so a single enormous
    directory delays it; the UI says "pausing at the next folder boundary".
  - Worker allowances are not re-balanced mid-run: a scan that started while
    the machine was busy keeps its smaller allowance until it ends (or is
    paused and resumed).
  - A network scan may hold one surplus network permit if it won fewer
    metadata permits than the network budget allowed.
  - `get_app_settings`/`update_app_settings` are still mock-only, so the
    budgets come from the `scan.resources` catalog setting and are read at
    start-up; a Settings phase will make them editable at runtime.
- Windows validation required: pause/resume against a real SMB share
  (confirming no handle is held while parked and that resume does not hit
  `ERROR_NETNAME_DELETED`), a genuine mid-scan disconnect (cable/VPN drop) to
  confirm the streak watchdog fires on real Win32 codes, and three concurrent
  real scans to sanity-check worker counts against Task Manager.
