# OmniSpace AI

Open-source Windows storage analysis for power users and infrastructure
administrators. Tauri 2 desktop app: React + TypeScript frontend, Rust core,
one SQLite database per scan, read-only AI analyst.

Product and engineering specs: `PRD.md`, `ARCHITECTURE.md`, `UX_SPEC.md`,
`SECURITY_AND_PRIVACY.md`, `TEST_STRATEGY.md`. Decisions: `docs/adr/`.

## Status

Phases 00–08 done: shell and design system, add-location wizard against a
simulated backend, the Rust data foundation (catalog + per-scan SQLite, batch
writer, query service, typed query commands), the scan orchestrator (bounded
producer→writer pipeline, per-scan sessions, global worker budget, throttled
`scan://*` events, crash recovery, `start_scans`/`cancel_scan` commands), the
native Windows enumerator (`FindFirstFileExW`-based, long-path/UNC/Unicode
safe, bounded worker pool, reparse-aware, per-path Win32 errors) and metadata
enrichment (per-file allocated size, 128-bit file identity and link count via
`GetFileInformationByHandleEx`; hard-link entry-vs-physical accounting; an
asynchronous owner-SID pass with cached SID→account resolution for the Admin
profile), and the query-backed scan workspace (lazy folder tree, breadcrumb
scope, global logical/allocated toggle, summary cards, virtualized files grid
with server-side sort/filter/paging, squarified treemap with "Other", extension
/ age / owner / error views, all restorable from the URL — every request is a
bounded page or breakdown, proven against a synthetic 2M-row backend in
`src/features/explorer/__tests__`), and multi-scan governance (a global
resource manager with separate admission, enumeration, network and owner
budgets; extra scans queue instead of being refused; every running scan is
guaranteed a worker so one SMB scan cannot starve a local one; pause/resume
that really hands the workers and the scan slot back; a disconnect watchdog
that keeps and labels partial results; lifecycle heartbeats for honest crash
recovery; and a `get_scan_diagnostics` command behind the active-scan
dashboard with worker meters, throughput and queue/backpressure metrics).
Phases 05–06 are implemented and unit-tested on every platform
against fake adapters, but their Windows integration suite
(`src-tauri/tests/windows_scanner.rs`) still has to pass on Windows before
they are called complete; see `docs/windows-filesystem-semantics.md` for the
NTFS/ReFS/SMB behaviours that need observing there. Duplicates, file
operations, import/export and AI arrive in later phases. On macOS/Linux the
app scans deterministic mock trees.

## Prerequisites

- Node.js ≥ 22 and pnpm 9 (`corepack enable`)
- Rust via rustup — not a Homebrew or distro `cargo`, which cannot read
  `/rust-toolchain.toml`. The exact pinned version is in that file; rustup
  installs it automatically.
- Tauri 2 platform prerequisites: https://tauri.app/start/prerequisites/
  - Windows: Microsoft C++ Build Tools + WebView2 (preinstalled on Win 10/11).
    `.github/runner-setup/windows.ps1` installs the whole set unattended, and
    `docs/windows-release.md` covers building installers.
  - macOS: Xcode command line tools
  - Linux: `libwebkit2gtk-4.1-dev` and friends (see CI workflow)

## Local development

```sh
pnpm install
pnpm tauri dev          # desktop app with hot reload
pnpm dev                # frontend only in a browser (backend shows "not connected")
```

`pnpm dev` runs against the in-process mock backend (deterministic seeded scans
and a bounded synthetic query engine). To exercise the workspace against a real
multi-million-row per-scan database on macOS/Linux, run the desktop app with
the mock scanner told to generate ~2M rows, start a scan, then open it:

```sh
OMNISPACE_MOCK_FILES=1920000 VITE_OMNISPACE_BACKEND=tauri pnpm tauri dev
```

The Rust benchmark that replays the workspace's exact request set against the
2M-row fixture (and prints per-request timings) is
`cargo test --release --test query_service two_million -- --ignored --nocapture`.
See [Benchmarks](#benchmarks) below and `docs/BENCHMARKS.md` for measured
results and what they do not cover.

## Checks

```sh
pnpm lint
pnpm typecheck
pnpm test               # vitest (jsdom, Testing Library)
pnpm format:check
pnpm build              # frontend production build

pnpm rust:toolchain     # verify local rustc matches rust-toolchain.toml
pnpm rust:fmt           # cargo fmt --check
pnpm rust:clippy        # cargo clippy -D warnings
pnpm rust:test          # cargo test

pnpm check              # all of the above
```

`pnpm check` now refuses to run any cargo command until `pnpm rust:toolchain`
confirms the active `rustc` matches the pin in `/rust-toolchain.toml`. A
non-rustup `cargo` ignores that pin silently and keeps compiling with
whatever version it shipped with, so its clippy output is not evidence about
what CI's pinned clippy will say; this is what let a locally-clean run pass
here and then fail CI (issue #5). Even a fully green `pnpm check` says
nothing about `#[cfg(windows)]` code — no job it runs compiles a single line
of it. The Windows CI job is the only thing that does. See CONTRIBUTING.md
and `docs/adr/ADR-011-toolchain-pin-and-windows-verification.md`.

## Windows installers and releases

`pnpm tauri build --bundles msi,nsis` on Windows produces an MSI and an NSIS
setup executable; `scripts/windows/package-release.ps1` collects those, adds a
portable zip and writes `SHA256SUMS.txt`. The **Windows Release** workflow
(`.github/workflows/windows-release.yml`) does all of it from a clean checkout
on a `v*` tag or a manual dispatch.

Read [`docs/windows-release.md`](docs/windows-release.md) before shipping or
describing any of it. Two things there are easy to get wrong: the artifacts
require the WebView2 runtime and do not all carry it, so the portable zip is
portable but **not** zero-dependency; and long paths work for scanning
unconditionally while file operations additionally need the machine's
`LongPathsEnabled` setting, which Windows ships off.

## Benchmarks

Measured results, the machine they came from, and — importantly — what they do
**not** cover are in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md). Read that
before quoting a number: the benchmarks run on macOS against an in-process
synthetic generator, so no figure here describes NTFS, Win32 enumeration or SMB.

All three benchmarks share one fixture definition — seed, batch size and cache
path live in `src-tauri/src/fixtures/bench.rs`, so they describe the _same_
2,000,001-row database rather than three different ones.

Main benchmark: write throughput, per-query p50/p95, RSS, owner-enrichment
throughput, hashing throughput and `EXPLAIN QUERY PLAN` for every statement
shape. The database is built once into `src-tauri/target/fixtures/` (~600 MiB,
git-ignored) and reused; pass a file count to shrink it.

```sh
cd src-tauri && cargo run --release --example query_bench            # 2M rows
cd src-tauri && cargo run --release --example query_bench -- 100000  # ~104k rows
```

Always `--release`. A debug build reorders which queries are slowest, so its
numbers are not merely scaled-down — the benchmark prints a loud warning.

Environment variables (all optional):

| Variable                  | Default                     | Effect                                             |
| ------------------------- | --------------------------- | -------------------------------------------------- |
| `OMNISPACE_BENCH_DIR`     | `src-tauri/target/fixtures` | Where the ~600 MiB fixture lives                   |
| `OMNISPACE_BENCH_SAMPLES` | `20`                        | Measured runs per query, after one excluded warmup |
| `OMNISPACE_BENCH_JSON`    | unset                       | Write a machine-readable report to this path       |

The JSON report carries the environment block plus p50/p95/min/max/n per
measurement, so a benchmark job can diff two runs instead of a human reading
stdout. Percentiles use the nearest-rank method; at the default 20 samples a
p95 is the second-slowest run, not a converged tail estimate.

The workspace's exact request set against the same fixture, and streaming 2M
records through the bounded pipeline with no SQLite at all:

```sh
cd src-tauri && cargo test --release --test query_service two_million -- --ignored --nocapture
cd src-tauri && cargo test --release --test scan_pipeline -- --ignored --nocapture
```

Neither asserts a wall-clock time — absolute speed assertions are brittle across
machines. The pipeline test asserts the _memory_ bound (peak queue depth) and
prints its throughput for a human to read.

Index decisions are recorded in `docs/adr/ADR-003`.

Scan resource bounds (batch size, queue depth, worker budget, progress event
interval) live in `ScanResourceConfig` (`src-tauri/src/scan/config.rs`) and can
be overridden through the catalog setting `scan.resources`; see `ADR-004`.
The enumerator's own bounds (chunk size, worker↔scan-thread channel depth,
worker ceiling, depth limit) are `EnumeratorConfig` in
`src-tauri/src/scan/windows/enumerate.rs`; see `ADR-005`. Owner enrichment
runs after enumeration with the scan's own worker permits
(`OwnerEnrichmentConfig`, `src-tauri/src/enrichment/engine.rs`); see `ADR-006`.

Windows-only scanner integration tests (sandbox trees under `%TEMP%`; the
permission test uses `icacls`, the junction test `mklink /J`, the sparse and
compressed fixtures `fsutil sparse` / `compact /C`, symlinks need developer
mode or `SeCreateSymbolicLinkPrivilege` (skipped otherwise), and the UNC test
reads `OMNISPACE_TEST_UNC_ROOT` or tries `\\localhost\<drive>$`):

```powershell
cd src-tauri; cargo test --test windows_scanner
```

This suite only runs on the Windows CI job or a Windows machine; no macOS or
Linux job in this repository compiles it.

Build the desktop binary without an installer: `pnpm tauri build --no-bundle`.
Installer (MSI/NSIS) generation is only authoritative from Windows CI.

## UI development notes

- Routes are hash-based (`#/home`, `#/scans`, …). In dev builds a **Design system**
  route (`#/design`) catalogues shared components and every mock scan state; it
  stands in for Storybook, which the repo does not use.
- Shortcuts: `Ctrl/Cmd+B` toggles the navigation rail, `Ctrl/Cmd+J` toggles the AI panel.
- Breakpoints (UX_SPEC §3): rail is icon-only below 1280px; the AI panel docks
  inline at ≥1600px and is a slide-over below. Test layouts at 1024×768 first.
- Scan detail lives at `#/scans/<scanId>` and can be opened while a scan runs.

## Backend selection (mock vs Rust)

Features talk to one typed interface, `OmniSpaceBackend` (`src/lib/backend`).
Two implementations exist:

- `createTauriBackend()` maps every method onto a Tauri command / event
  (`src/lib/tauri/commands/*`). The Rust handlers land with the Windows scanner.
- `createMockBackend()` simulates volumes, path probing, saved locations,
  settings and concurrent scans in-process. It is the default everywhere until
  the Rust commands exist, so `pnpm dev`, `pnpm tauri dev` and tests all show
  the same behaviour on macOS/Linux/Windows.

Set `VITE_OMNISPACE_BACKEND=tauri` to opt into the real IPC early. The mock
persists only non-secret data (saved locations, scan defaults, worker budgets)
under `omnispace.mock.*` keys in `localStorage`; it never stores credentials.
Mock rules worth knowing: `\\nas-old\…`/`\\offline*` are unreachable,
`\\fs02…\home$` and any share containing `denied` are access-denied,
`Y:` is a disconnected mapped drive and `F:` has no media.

## Repository layout

```
src/                 React frontend
  app/               shell, providers, routing
  components/ui/     shadcn/ui-compatible primitives
  features/*/        feature-owned components, hooks, query keys, tests
  lib/tauri/         the ONLY place that talks to the Tauri runtime (DTOs, commands, events)
  lib/backend/       OmniSpaceBackend interface + Tauri and mock implementations
  lib/validation/    pure validators (Windows path syntax, exclusions)
src-tauri/           Rust core (see src-tauri/src/lib.rs for module map)
  src/db/            catalog.db + per-scan SQLite: migrations, ScanWriter, codec
  src/query/         QueryService trait + SQLite implementation (sole read path)
  src/scan/          ScanManager/sessions, bounded pipeline, worker budget, recovery, mock scanner
  src/scan/windows/  Windows enumerator: path adapter, walker, reparse policy; win32.rs/win32_owner.rs hold all unsafe/FFI code
  src/enrichment/    owner-SID enrichment engine (bounded workers, cached SID→account), mock providers
  src/fixtures/      deterministic synthetic scan trees (tests, benchmarks)
  src/commands/      thin Tauri commands (app info, scans, query)
  examples/          query_bench (2M-row fixture + timings + query plans)
  tests/             database, scan pipeline and owner-enrichment integration tests; windows_scanner.rs (Windows only)
  windows/           the application manifest embedded into the Windows binary (long paths, Common Controls, asInvoker)
docs/adr/            architecture decision records
scripts/windows/     release packaging, checksums and install/uninstall smoke tests (PowerShell)
.github/workflows/   ci.yml (4 jobs, self-hosted) + windows-release.yml (tag/dispatch: MSI, NSIS, portable, checksums)
.github/runner-setup/ one-time provisioning for the self-hosted Linux, macOS and Windows runners
```

Frontend code must call the backend through typed wrappers in `src/lib/tauri`
(enforced by ESLint). Tauri commands are thin; business logic lives in Rust
service modules.
