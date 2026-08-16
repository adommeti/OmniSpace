# ADR-011: Toolchain pin and the limits of local Windows verification

- Status: accepted
- Date: 2026-08-16
- Issue: #5 (local checks cannot reproduce CI: unpinned toolchain and
  uncompiled Windows code)

## Context

A clean `pnpm check` on a dev machine was not evidence CI would pass. PR #2
opened green locally and failed all three Rust CI jobs, costing a full review
cycle. Two independent causes were found.

First, toolchain drift. CI selected its toolchain with
`dtolnay/rust-toolchain@stable`; the dev machine runs Homebrew rustc 1.90.0
with no rustup installed. A newer clippy has lints the older one does not
carry. The first to bite was `explicit_counter_loop` in
`src-tauri/src/db/migrations.rs`, which local `cargo clippy -- -D warnings`
called clean (fixed in commit 9ba8a3f).

Second, `cfg(windows)` code is never compiled locally.
`src-tauri/tests/windows_scanner.rs` had drifted out of sync with
`ScanResourceConfig` when Phase 08 added fields, unnoticed because no macOS or
Linux job compiles that file; three of its assertions were also wrong and had
never run. Most recently `src/locations/volumes/win32_volumes.rs` sat one
directory above where its `mod` declaration resolves, producing `error[E0583]`
on Windows only, invisible to a fully green macOS suite.

## Decision

1. **Pin the toolchain in one file.** `/rust-toolchain.toml` sets
   `channel = "1.97.1"`, components `rustfmt` and `clippy`, profile
   `minimal`. Only rustup reads this file; it works through proxy binaries
   for `cargo`/`rustc` that contain the override-resolution logic. rustup's
   override precedence, highest to lowest, is: a command-line shorthand such
   as `cargo +beta`; the `RUSTUP_TOOLCHAIN` env var; a directory override
   set with `rustup override`; `rust-toolchain.toml`; then the default
   toolchain. A Homebrew or distro `cargo` is a single fixed binary with none
   of that resolution logic, so it ignores the file entirely — the reason
   the pin needs a guard script to mean anything on a machine like that.

2. **CI reads the pin instead of naming a channel on the action.**
   `dtolnay/rust-toolchain` selects its toolchain from the action `@rev`,
   never from `rust-toolchain.toml`; its composite steps only run
   `rustup toolchain install` and `rustup default`, i.e. they only set
   precedence level five. With `@stable` present alongside a pinned file,
   the file would quietly win at compile time while the action installed
   clippy/rustfmt for a different toolchain. `.github/workflows/ci.yml` now
   has both the `rust` matrix job and the `windows` job read the channel out
   of `rust-toolchain.toml` in a shell step, pass it explicitly to
   `dtolnay/rust-toolchain@master`, and assert `rustc --version` matches the
   pin before anything else runs.

3. **A guard script makes the pin fail loudly, not silently, off CI.**
   `scripts/check-rust-toolchain.mjs` (`pnpm rust:toolchain`) is wired into
   `pnpm check` ahead of every cargo command. It fails when rustup is absent
   or the active rustc is not the pinned version. `OMNISPACE_SKIP_TOOLCHAIN_CHECK=1`
   is the escape hatch.

4. **The pin is tested, not just documented.**
   `src/lib/__tests__/toolchain-pin.test.ts` asserts the pin is an exact
   version, that no workflow selects a toolchain by action rev, that every
   job reads the file, that CI's shell extraction agrees with the file, and
   that `pnpm check` verifies the toolchain before running cargo.

5. **Cross-compiling to type-check Windows code was evaluated and
   rejected.** The candidate was `cargo check --target x86_64-pc-windows-msvc`
   from macOS/Linux CI, backed by `cargo-xwin`. Reading the pinned sources
   ruled it out:
   - `src-tauri/build.rs` calls `tauri_build::build()`. In tauri-build 2.6.3
     the Windows branch is chosen by `CARGO_CFG_TARGET_OS` — the target, not
     the host — so it fires during a cross check. It resolves
     `bundle.icon` (`icons/icon.ico`, present, 86642 bytes) and calls
     `tauri_winres::WindowsResource::compile()` unconditionally, which
     reaches embed-resource 3.0.11. On a non-Windows host that crate takes
     its generic `windres` path, defaults to invoking `llvm-rc` for
     `*-pc-windows-msvc`, and first runs a C-preprocessor pass via `cc::Build`
     for the Windows target. On failure, `tauri-build` prints and calls
     `std::process::exit(1)` — a hard abort before a line of Rust is
     type-checked.
   - rusqlite 0.40 is built with feature `bundled`, so libsqlite3-sys 0.38.2
     compiles the sqlite3 amalgamation with `cc` for the target. Build
     scripts run during `cargo check`, so this also needs an MSVC-target C
     compiler.
   - `cargo-xwin` can supply both, but it downloads and caches the MSVC CRT
     and Windows SDK, adding a network dependency and a Microsoft licence
     acceptance to a routine type-check.
   - `cargo check` needs no linker, but `cargo build`/`cargo test` do, and a
     cross `cargo test` additionally cannot execute a Windows binary on a
     Unix host. Whether `cargo clippy` needs a linker was not settled during
     this evaluation.

   The Windows CI job remains the only place `cfg(windows)` code compiles.
   In partial mitigation, that job already orders
   `cargo clippy --all-targets -- -D warnings` before the tests and the
   Tauri build, so a Windows-only compile error surfaces in minutes rather
   than at the end of a roughly 14-minute job.

## Consequences

- A dev machine without rustup now fails `pnpm check` until rustup is
  installed. That is intended: the alternative is a green check that means
  nothing.
- Toolchain upgrades become a deliberate, reviewable commit that carries
  whatever new clippy lints the release brings. Rust 1.97.1 was released
  2026-07-16; 1.98.0 is due around 2026-08-20 on the six-week train, which
  will be the first exercise of this.
- Windows-only code — roughly 1,099 lines across `src/scan/windows/win32.rs`,
  `src/scan/windows/win32_owner.rs`, `src/operations/windows.rs` and
  `src/locations/volumes/win32_volumes.rs`, plus the Windows arms of about a
  dozen mixed-platform files — still gets its first and only compile in CI.
  The pin does not change that; it only makes the rest of the tree honest
  about what it has and has not verified.
