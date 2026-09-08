# Contributing to OmniSpace AI

OmniSpace AI is an open-source Windows storage analysis application for power
users and infrastructure administrators. Product and engineering specs live
in `PRD.md`, `ARCHITECTURE.md`, `UX_SPEC.md`, `SECURITY_AND_PRIVACY.md` and
`TEST_STRATEGY.md`; architecture decisions are recorded in `docs/adr/`. Read
the relevant spec and ADRs before changing behaviour they cover.

## Toolchain

The Rust compiler version is pinned in `/rust-toolchain.toml`. Install it
through rustup, not a Homebrew or distro `cargo`.

The reason is precedence, not preference. `rust-toolchain.toml` is a rustup
feature: rustup installs proxy binaries for `cargo`/`rustc` that read the file
and resolve the pinned version on every invocation. A Homebrew or distro
`cargo` is a single fixed binary with no such logic — it ignores the pin
completely and keeps compiling with whatever version it shipped with,
silently. That gap is what caused issue #5: a locally-clean `cargo clippy`
on an unpinned, non-rustup compiler passed here and then failed CI on a lint
the older clippy did not have, costing a full review cycle.

Install rustup:

```sh
# uninstall a Homebrew `rust` formula first if you have one — the two conflict
brew uninstall rust
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

rustup then reads `rust-toolchain.toml` and installs the pinned version on
its own; no separate `rustup install` step is needed.

To upgrade the pin: bump `channel` in `rust-toolchain.toml`, run `pnpm check`,
and land whatever clippy fixes the new release requires in the same commit.
Do not bump the pin and defer the resulting lint fixes to a later commit.

If your local `rustc --version` disagrees with the pin, something is
overriding rustup's resolution. In override precedence, highest first:
a `cargo +toolchain` shorthand, then `RUSTUP_TOOLCHAIN`, then a directory
override set by `rustup override`, then `rust-toolchain.toml`, then the
default toolchain. Diagnose with:

```sh
rustup show
rustup override list
```

## Running checks

```sh
pnpm lint               # eslint
pnpm typecheck          # tsc -b --noEmit
pnpm test               # vitest
pnpm format:check       # prettier --check

pnpm rust:toolchain     # verify local rustc matches rust-toolchain.toml
pnpm rust:fmt           # cargo fmt --all --check
pnpm rust:clippy        # cargo clippy --workspace -D warnings
pnpm rust:test          # cargo test --workspace

pnpm check              # all of the above
```

`src-tauri/` is a Cargo workspace whose members are the app and the privileged
helper (`src-tauri/helper/`, ADR-015 decision 2). `src-tauri/Cargo.toml` is both
the workspace root and a package, so cargo defaults to that one package: without
`--workspace` the helper crate is neither linted nor tested. `cargo fmt` is the
exception — it has no `--workspace` flag, and `--all` already covers every
member.

`pnpm check` runs `pnpm rust:toolchain` before any cargo command, and fails
outright if rustup is missing or the active `rustc` is not the pinned
version — it will not silently fall back to whatever compiler happens to be
on PATH. The escape hatch is `OMNISPACE_SKIP_TOOLCHAIN_CHECK=1`; use it only
when you understand that the Rust results that follow are no longer evidence
about what CI will do.

A passing `pnpm check` is meaningful for everything except Windows-gated
code. No check it runs compiles a single `#[cfg(windows)]` line. See
"Windows-specific code" below.

## What CI verifies

CI runs four jobs, defined in `.github/workflows/ci.yml`:

- **Frontend** — lint, typecheck, format check, vitest, frontend build.
- **Rust (Linux)** and **Rust (macOS)** — the same matrix job on two OSes:
  toolchain pin verification, `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`. The Linux leg additionally runs `makensis -WX`
  over `src-tauri/windows/installer-hooks.nsh` (step "Syntax-check the NSIS
  uninstall hook"). That is a syntax and symbol-resolution check only: it
  builds no installer and says nothing about what the uninstaller does.
- **Windows build** — the authoritative job for anything Windows-specific.
  It resolves and verifies the pinned toolchain the same way the Rust job
  does, then runs `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, a clippy and test pass over the helper with
  `--features elevated-writes` (the only place that configuration is ever
  compiled — it is never shipped, ADR-015 decision 5), the Windows scanner
  integration suite, the UAC split-token fixture assertion (env-gated on the
  `OMNISPACE_SPLIT_TOKEN_RUNNER` repository variable, SKIP by default — see
  `.github/runner-setup/README.md` and issue #29), and a full Tauri build
  without a bundle.

Neither the Frontend job nor either Rust matrix run compiles Windows-only
code (the NSIS hook parse above reads a script, not Rust), so a fully green
`pnpm check` on macOS or Linux says nothing about it.
Do not describe Windows behaviour as verified until the Windows job has
passed; label anything still awaiting it.

All four jobs run on self-hosted runners — one machine per OS, labelled
`Linux`, `macOS` and `Windows` alongside `self-hosted` and `X64`. Their
toolchains and system libraries are machine state, established once by the
scripts in `.github/runner-setup/`, not installed per run. Two consequences
worth carrying: a job failing on a missing library is a provisioning problem
rather than a workflow problem, and the Rust build directory persists between
runs at `~/.cache/omnispace/cargo-target`, so a first run after a toolchain
bump is slow and the ones after it are not. `.github/runner-setup/README.md`
covers both, including why self-hosted runners would stop being safe if this
repository were ever made public.

One CI-only variable worth knowing: the Windows runner executes every test
binary at once, and a single scan has taken past a minute there. Timing-
sensitive tests carry generous deadlines for this reason (issue #6).

A fifth workflow, `.github/workflows/windows-release.yml`, does not run on
pull requests. It is triggered by a `v*` tag or a manual dispatch, re-runs the
whole gate above from a clean Windows checkout — including the frontend
quality gate, which runs nowhere else against a Windows checkout — and then
produces the NSIS setup executable, a portable zip and a checksum file. It is
_meant_ to produce an MSI as well; it currently cannot, because the build
runner's service account cannot reach the Windows Installer service that WiX
validation requires (issue #46). Until that is fixed the MSI step is
`continue-on-error` and releases ship without one.
Packaging is kept out of the pull-request path because WiX and NSIS add
tens of minutes to the slowest job in the matrix. The one exception is cheap:
the Rust (Linux) job parses the NSIS uninstall hook with `makensis` on every
pull request, so a syntax error in it fails the PR rather than a tagged
release. `docs/windows-release.md` covers what the release workflow produces
and how to build the same thing by hand.

A sixth workflow, `.github/workflows/windows-bench.yml`, never runs on pull
requests either — it is manual dispatch or a weekly cron. It runs
`query_bench` on `ghwindows01`, uploads the JSON report as a build artifact,
and compares it against `docs/bench-baselines/windows-x64.json` when that
file is committed. See `docs/BENCHMARKS.md` "Regression tracking" for what it
does and does not measure, and how to promote a run's artifact into that
baseline.

Two more workflows, `.github/workflows/rerun-lost-runner.yml` and
`.github/workflows/runner-watchdog.yml`, are operational rather than a gate —
they never run tests, they watch the self-hosted runners themselves and
retry or report on them. See
`.github/runner-setup/README.md#recovery`.

## Windows-specific code

The Windows-only surface is roughly 1,099 lines, concentrated in:

- `src-tauri/src/scan/windows/win32.rs`
- `src-tauri/src/scan/windows/win32_owner.rs`
- `src-tauri/src/operations/windows.rs`
- `src-tauri/src/locations/volumes/win32_volumes.rs`

plus the Windows arms of roughly a dozen mixed-platform files.

None of it type-checks on macOS or Linux, so mistakes there are invisible
until the Windows job runs. Two have already shipped this way:
`src-tauri/tests/windows_scanner.rs` drifted out of sync with
`ScanResourceConfig` and did not compile — three of its assertions were also
wrong, having never run — and `win32_volumes.rs` once sat one directory above
where its `mod` declaration resolved, producing `error[E0583]` on Windows
only while macOS stayed green.

When you add or move a `#[cfg(windows)]` module, its file must resolve to
`<parent_dir>/<parent_mod>/<name>.rs` — check this by hand; nothing local
will catch a mismatch.

One piece of Windows-only configuration does have a local signal, on purpose.
`src-tauri/windows/omnispace.manifest` is the application manifest embedded
into the shipped executable, and it carries `longPathAware`, the Common
Controls v6 dependency the native file dialogs need, and an explicit
`asInvoker` execution level. `src-tauri/tests/windows_manifest.rs` asserts all
of it on every platform, because the failure modes — the Shell refusing paths
past 260 characters, file pickers not opening, the app quietly asking for
administrator — are all invisible in CI and all appear only on a user's
machine. See ADR-017.

Cross-compiling to type-check Windows code from a unix host was evaluated
and rejected: `tauri-build` compiles the Windows icon resource whenever the
target is Windows and hard-aborts without `llvm-rc` plus an MSVC-target C
compiler, and `rusqlite`'s bundled SQLite has the same requirement. The
reasoning is recorded in
`docs/adr/ADR-011-toolchain-pin-and-windows-verification.md`.

## Tests

Every meaningful change includes tests. Do not delete tests to make a build
pass, and do not broadly disable lint or type rules to get past a failure —
fix the underlying issue.

## Commits and PRs

Commit subjects follow conventional-commit style (`feat:`, `fix:`,
`refactor:`, `perf:`, `test:`, `docs:`, `chore:`, `style:`), under 72
characters, describing why the change was made rather than restating what
changed.

The repository owner is the sole author of every commit. Do not add a
co-author, `Generated-by`, `Signed-off-by`, or any other AI/assistant
attribution trailer or tag to a commit message, PR body, tag, or release
note — ever.
