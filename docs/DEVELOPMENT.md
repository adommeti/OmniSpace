# Development Guide

Everything needed to build, test and benchmark OmniSpace AI from source. For
what the product does, see the [README](../README.md); for the release
engineering process, see [`windows-release.md`](windows-release.md).

Product and engineering specs: [`PRD.md`](../PRD.md),
[`ARCHITECTURE.md`](../ARCHITECTURE.md), [`UX_SPEC.md`](../UX_SPEC.md),
[`SECURITY_AND_PRIVACY.md`](../SECURITY_AND_PRIVACY.md),
[`TEST_STRATEGY.md`](../TEST_STRATEGY.md). Decisions: [`adr/`](adr/).

## Prerequisites

- **Node.js 24** and pnpm 9 (`corepack enable`). CI pins Node 24 in every job;
  `package.json` declares `engines.node >= 22`, but 24 is the supported version.
- **Rust via rustup** — not a Homebrew or distro `cargo`, which cannot read
  `/rust-toolchain.toml`. The exact pinned version is in that file; rustup
  installs it automatically.
- **Tauri 2 platform prerequisites**: https://tauri.app/start/prerequisites/
  - Windows: Microsoft C++ Build Tools + WebView2 (preinstalled on Win 10/11).
    `.github/runner-setup/windows.ps1` installs the whole set unattended.
  - macOS: Xcode command line tools
  - Linux: `libwebkit2gtk-4.1-dev` and friends (see the CI workflow)

## Running locally

```sh
pnpm install
pnpm tauri dev          # desktop app with hot reload
pnpm dev                # frontend only in a browser
```

### Which backend you are talking to

Features talk to one typed interface, `OmniSpaceBackend` (`src/lib/backend`),
and two implementations exist:

- `createTauriBackend()` maps every method onto a Tauri command or event
  (`src/lib/tauri/commands/*`).
- `createMockBackend()` simulates volumes, path probing, saved locations,
  settings, scans, queries, duplicates, operations and AI replies in-process.

`resolveDefaultBackend()` (`src/lib/backend/resolve.ts`) picks the mock unless
**both** `VITE_OMNISPACE_BACKEND=tauri` is set at build time **and**
`isBackendAvailable()` reports a Tauri runtime. The Settings page shows which
one is live: a `Simulated backend` or `Rust core` badge.

The variable comes from `.env.tauri`, which Vite loads for `--mode tauri` and
for no other mode. `pnpm build:tauri` selects that mode, and
`tauri.conf.json`'s `beforeBuildCommand` runs it — so any `tauri build`
produces an application bound to the Rust core, whether it runs here or on the
build agent.

That chain is asserted by
`src/lib/backend/__tests__/packaged-build-binding.test.ts`. It exists because
the chain once had a hole in it and nothing failed: releases shipped bound to
the simulation, and the only visible symptom was a badge. See
[`ADR-018`](adr/ADR-018-update-channel-signing-and-what-uninstall-owns.md).

The mock persists only non-secret data (saved locations, scan defaults, worker
budgets) under `omnispace.mock.*` keys in `localStorage`; it never stores
credentials. Mock rules worth knowing: `\\nas-old\…` and `\\offline*` are
unreachable, `\\fs02…\home$` and any share containing `denied` are
access-denied, `Y:` is a disconnected mapped drive, and `F:` has no media.

On macOS and Linux the Rust core also substitutes a mock _scanner_, chosen by
`cfg` rather than by a flag (`src-tauri/src/app_state.rs`). Every scan
generates a deterministic synthetic tree seeded from the target path — 96,000
files by default, with no filesystem access at all. To exercise the workspace
against a multi-million-row per-scan database off Windows:

```sh
OMNISPACE_MOCK_FILES=1920000 VITE_OMNISPACE_BACKEND=tauri pnpm tauri dev
```

`OMNISPACE_MOCK_FILES` accepts 1 to 50,000,000.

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

`pnpm check` refuses to run any cargo command until `pnpm rust:toolchain`
confirms the active `rustc` matches the pin in `/rust-toolchain.toml`. A
non-rustup `cargo` ignores that pin silently and keeps compiling with whatever
version it shipped with, so its clippy output is not evidence about what CI's
pinned clippy will say; this is what let a locally-clean run pass and then fail
CI (issue #5).

**A fully green `pnpm check` says nothing about `#[cfg(windows)]` code.** No job
it runs compiles a single line of it. The Windows CI job is the only thing that
does. See [`CONTRIBUTING.md`](../CONTRIBUTING.md) and
[`ADR-011`](adr/ADR-011-toolchain-pin-and-windows-verification.md).

### Windows-only integration tests

```powershell
cd src-tauri; cargo test --test windows_scanner
```

Sandbox trees under `%TEMP%`. The permission test uses `icacls`, the junction
test `mklink /J`, the sparse and compressed fixtures `fsutil sparse` and
`compact /C`; symlinks need developer mode or `SeCreateSymbolicLinkPrivilege`
and are skipped otherwise; the UNC test reads `OMNISPACE_TEST_UNC_ROOT` or
tries `\\localhost\<drive>$`. This suite runs only on the Windows CI job or a
Windows machine — no macOS or Linux job in this repository compiles it.

## Benchmarks

Measured results, the machine they came from, and what they do **not** cover
are in [`BENCHMARKS.md`](BENCHMARKS.md). Read that before quoting a number: the
benchmarks run on macOS against an in-process synthetic generator, so no figure
describes NTFS, Win32 enumeration or SMB. **Windows performance is
unmeasured.** `.github/workflows/windows-bench.yml` (manual dispatch or
weekly) and the `bench_compare` example exist to produce and diff a Windows
number once a run has been recorded — see BENCHMARKS.md "Regression tracking".

All three benchmarks share one fixture definition — seed, batch size and cache
path live in `src-tauri/src/fixtures/bench.rs`, so they describe the _same_
2,000,001-row database rather than three different ones.

```sh
cd src-tauri && cargo run --release --example query_bench            # 2M rows
cd src-tauri && cargo run --release --example query_bench -- 100000  # ~104k rows
```

Always `--release`. A debug build reorders which queries are slowest, so its
numbers are not merely scaled-down; the benchmark prints a loud warning.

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

Neither asserts a wall-clock time — absolute speed assertions are brittle
across machines. The pipeline test asserts the _memory_ bound (peak queue
depth) and prints its throughput for a human to read.

There is no benchmark job in CI, and nothing compares two reports (issue #48).

## Tuning knobs

| Concern                                                            | Type                    | Location                                  | ADR     |
| ------------------------------------------------------------------ | ----------------------- | ----------------------------------------- | ------- |
| Batch size, queue depth, worker budget, progress interval          | `ScanResourceConfig`    | `src-tauri/src/scan/config.rs`            | ADR-004 |
| Chunk size, worker↔scan channel depth, worker ceiling, depth limit | `EnumeratorConfig`      | `src-tauri/src/scan/windows/enumerate.rs` | ADR-005 |
| Owner enrichment workers and cache                                 | `OwnerEnrichmentConfig` | `src-tauri/src/enrichment/engine.rs`      | ADR-006 |
| Index decisions                                                    | —                       | —                                         | ADR-003 |

`ScanResourceConfig` can be overridden at runtime through the catalog setting
`scan.resources`.

## UI development notes

- Routes are hash-based (`#/home`, `#/scans`, …). A **Design system** route
  (`#/design`) catalogues shared components and every mock scan state; it
  stands in for Storybook, which the repo does not use. It is `devOnly` and
  falls back to Home in a production build.
- Shortcuts: `Ctrl/Cmd+B` toggles the navigation rail, `Ctrl/Cmd+J` toggles the
  AI panel.
- Breakpoints (UX_SPEC §3): rail is icon-only below 1280px; the AI panel docks
  inline at ≥1600px and is a slide-over below.
- The real minimum viewport is **1024×700** — `tauri.conf.json` sets
  `minHeight: 700`. `docs/ACCESSIBILITY.md` supersedes the 1024×768 figure in
  `UX_SPEC.md`.
- Scan detail lives at `#/scans/<scanId>` and can be opened while a scan runs.

## Building installers

```sh
pnpm tauri build --no-bundle          # binary only, any platform
pnpm tauri build --bundles nsis       # Windows only
```

`bundle.createUpdaterArtifacts` is on, so a bundling build signs the update
payload and needs the updater's private key:

```powershell
$env:TAURI_SIGNING_PRIVATE_KEY = Get-Content path\to\omnispace-updater.key -Raw
pnpm tauri build --bundles nsis
```

Without it the bundler refuses to produce updater artifacts. To build an
installer locally without the key — for a smoke test that will never be
published — turn the artifacts off for that invocation:

```sh
pnpm tauri build --bundles nsis --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

Do not commit that override. A release built without updater artifacts is one
that no installed copy can ever update to, which is why
`scripts/windows/package-release.ps1` refuses to package it unless
`-AllowMissingUpdater` says so out loud.

Installer generation is only authoritative from Windows CI. Read
[`windows-release.md`](windows-release.md) before shipping or describing any of
it.

## Repository layout

```
src/                 React frontend
  app/               shell, providers, routing
  components/ui/     shadcn/ui-compatible primitives
  features/*/        ai, analytics, diagnostics, duplicates, elevation, explorer,
                     import-export, locations, operations, scans, settings
  lib/tauri/         the ONLY place that talks to the Tauri runtime (DTOs, commands, events)
  lib/backend/       OmniSpaceBackend interface + Tauri and mock implementations
  lib/validation/    pure validators (Windows path syntax, exclusions)
src-tauri/           Rust core (see src-tauri/src/lib.rs for the module map)
  src/db/            catalog.db + per-scan SQLite: migrations, ScanWriter, codec
  src/query/         QueryService trait + SQLite implementation (sole read path)
  src/scan/          ScanManager/sessions, bounded pipeline, worker budget, recovery, mock scanner
  src/scan/windows/  Windows enumerator: path adapter, walker, reparse policy;
                     win32.rs / win32_owner.rs hold all unsafe and FFI code
  src/enrichment/    owner-SID enrichment engine (bounded workers, cached SID→account)
  src/duplicates/    staged candidate/fingerprint/hash/verify engine + per-run database
  src/operations/    preview, journal, TOCTOU revalidation, recycle/quarantine/delete
  src/import_export/ .omniscan packages, hostile-import validation, CSV and XLSX reports
  src/ai/            read-only tool registry, grounding prompt, Synthetic provider client
  src/elevation/     UAC launch site, capability probe, helper client
  src/security/      OS credential store (Windows Credential Manager / macOS Keychain)
  src/diagnostics/   redacted support bundle
  src/locations/     volume enumeration and path probing
  src/domain/        shared record and DTO types
  src/fixtures/      deterministic synthetic scan trees (tests, benchmarks)
  src/commands/      thin Tauri commands (57 across 11 families)
  helper/            the privileged helper crate (separate workspace member)
  helper/tests/      uac_fixture.rs — Windows-only, env-gated runner fixture assertion
  examples/          query_bench (2M-row fixture + timings + query plans)
  tests/             integration tests; windows_scanner.rs is Windows-only
  windows/           the application manifest embedded into the Windows binary
docs/adr/            architecture decision records (ADR-001 … ADR-017)
scripts/windows/     release packaging, checksums, install/uninstall smoke tests
.github/workflows/   ci.yml (4 jobs, self-hosted), windows-release.yml,
                     rerun-lost-runner.yml, runner-watchdog.yml
.github/runner-setup/ one-time provisioning for the self-hosted runners
```

Frontend code must call the backend through typed wrappers in `src/lib/tauri`
(enforced by ESLint). Tauri commands are thin; business logic lives in Rust
service modules.
