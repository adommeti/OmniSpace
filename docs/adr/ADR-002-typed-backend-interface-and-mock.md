# ADR-002: Typed backend interface with an in-process mock

- Status: accepted
- Date: 2026-08-15
- Phase: 02 (location management and mock scan workflow)

## Context

The add-location / start-scan experience must ship before the Windows scanner
exists, and it must keep working on macOS/Linux dev machines and in CI. At the
same time the frontend must never scatter ad hoc `invoke` strings or grow a
parallel "mock mode" inside components.

## Decision

1. Features depend on one TypeScript interface, `OmniSpaceBackend`
   (`src/lib/backend/types.ts`): volumes, location validation, saved locations,
   scans (start/cancel/list/get + bounded event stream) and non-secret settings.
   Every method uses the DTOs in `src/lib/tauri/dto/*`, which mirror Rust types.
2. `createTauriBackend()` is a thin mapping onto typed command wrappers in
   `src/lib/tauri/commands/*` and the `scan://state` / `scan://progress` events.
   Command names are declared once in `COMMANDS` and must match
   `src-tauri/src/commands`.
3. `createMockBackend()` implements the same interface in-process with a
   deterministic scan engine (`MockScanEngine`): per-path simulated trees,
   independent progress per scan, queueing beyond `globalScanConcurrency`,
   cancellation, denied/unreachable rules, and per-target rejection in
   `startScans`. Timers are optional (`tickMs: null`) so tests drive `tick()`.
4. Backend choice is made once (`resolveDefaultBackend()`); the mock is the
   default until the Rust handlers exist, `VITE_OMNISPACE_BACKEND=tauri` opts in.
   Tests inject a backend through `<BackendProvider>` / `<App backend>`.
5. Scan events are pushed straight into the TanStack Query cache by a single
   `useScanEventSync()` bridge; screens read `useScans()` / `useScan(id)` and
   never subscribe individually.
6. Client-side path syntax validation (`src/lib/validation/paths.ts`) gives
   immediate feedback; reachability/access/mapped-drive classification stays a
   backend responsibility. No credential prompts or storage anywhere.

## Consequences

- Swapping the real backend in is a one-line default change; features and tests
  do not change.
- Rust `ScanProfile` was aligned to PRD FR-205 (`Quick/Standard/Admin/Custom`)
  and `ScanOptions` gained `ReparsePolicy`, `PerformancePreset` and granular
  collect flags so both sides share one contract.
- The mock's non-secret persistence (`localStorage`) is a stand-in for the
  catalog DB settings tables; it is not a durable store and is namespaced
  `omnispace.mock.*`.
