#!/usr/bin/env bash
#
# Provisions ghmacbook01 -- the self-hosted runner that carries the macOS half
# of the Rust matrix, and nothing else.
#
# Run it once on the runner itself, from a clone of this repository, as the
# same account the runner service runs as:
#
#     ./.github/runner-setup/macos.sh
#
# Idempotent. Deliberately smaller than its Linux counterpart: this box runs no
# Frontend job, so it needs no Node and no pnpm. Tauri's system dependencies on
# macOS are WebKit and Cocoa, which ship with the OS -- the Command Line Tools
# are the only system prerequisite.
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo_root"

say() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }
die() { printf '\n\033[31merror: %s\033[0m\n' "$*" >&2; exit 1; }

[ -f rust-toolchain.toml ] || die "run this from a clone of the repository -- rust-toolchain.toml not found at $repo_root"
[ "$(uname -s)" = "Darwin" ] || die "this script targets macOS; uname says $(uname -s)"

rust_channel=$(grep -E '^[[:space:]]*channel[[:space:]]*=' rust-toolchain.toml | head -1 | sed -E 's/.*"([^"]+)".*/\1/')
[ -n "$rust_channel" ] || die "rust-toolchain.toml has no channel entry"

say "Provisioning for rust $rust_channel"

# ---------------------------------------------------------------------------
# Command Line Tools. Supplies `cc`, which is the linker every Rust build here
# shells out to. `xcode-select --install` opens a GUI dialog, so this cannot be
# completed unattended -- the script stops rather than pretending it succeeded.
# ---------------------------------------------------------------------------
if ! xcode-select -p >/dev/null 2>&1; then
  say "Xcode Command Line Tools"
  xcode-select --install || true
  die "accept the Command Line Tools dialog that just opened, wait for it to finish, then re-run this script"
fi
say "Command Line Tools at $(xcode-select -p)"

# ---------------------------------------------------------------------------
# Rust. Per-user for the same reason as on Linux: `dtolnay/rust-toolchain`
# writes into RUSTUP_HOME, and a shared writable directory on the PATH is a
# privilege-escalation surface.
# ---------------------------------------------------------------------------
if ! command -v rustup >/dev/null; then
  say "rustup"
  curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain none
fi
# shellcheck source=/dev/null
. "$HOME/.cargo/env"

say "Rust toolchain $rust_channel"
rustup toolchain install "$rust_channel" --profile minimal --component rustfmt --component clippy
rustup default "$rust_channel"

say "cargo-audit"
cargo install cargo-audit --locked

# ---------------------------------------------------------------------------
# Persistent build cache -- see the equivalent note in linux.sh. `actions/
# checkout` would otherwise `git clean -ffdx` the workspace target/ every run.
# ---------------------------------------------------------------------------
say "Persistent cargo target directory"
mkdir -p "$HOME/.cache/omnispace/cargo-target"

# ---------------------------------------------------------------------------
# Runner service PATH. The macOS runner runs under launchd, which sources no
# shell profile. As on Linux the CI actions add ~/.cargo/bin themselves; this
# entry is what makes an interactive debugging session match the job.
# ---------------------------------------------------------------------------
runner_dir=$(find "$HOME" -maxdepth 3 -name .runner -type f 2>/dev/null | head -1 | xargs -I{} dirname {} || true)
if [ -n "$runner_dir" ]; then
  say "Runner PATH ($runner_dir/.env)"
  touch "$runner_dir/.env"
  grep -q '^PATH=' "$runner_dir/.env" \
    || echo "PATH=$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin" >> "$runner_dir/.env"
else
  printf '\n\033[33mnote: no runner directory found under %s -- add %s/.cargo/bin to the runner PATH by hand if you want interactive debugging to match CI\033[0m\n' "$HOME" "$HOME"
fi

# ---------------------------------------------------------------------------
# Service recovery. The stock actions/runner launchd plist has no KeepAlive
# key, so a crashed runner process just stays dead. Run this while the runner
# is idle -- the reload below kills a job in flight.
#
# KeepAlive only restarts the process; it does nothing for a sleeping Mac.
# `sudo pmset -a sleep 0 disksleep 0` is the fix for that and is documented in
# README.md rather than scripted here, since it is a machine-wide setting the
# owner should decide on.
# ---------------------------------------------------------------------------
if [ -n "$runner_dir" ]; then
  service_name=$(cat "$runner_dir/.service" 2>/dev/null || true)
  if [ -z "$service_name" ]; then
    printf '\n\033[33mnote: no .service file in %s -- install the service with ./svc.sh install first, then re-run this script\033[0m\n' "$runner_dir"
  else
    # .service holds the launchd label (svc.sh writes it with or without the
    # .plist suffix depending on version) -- the plist itself always lives in
    # ~/Library/LaunchAgents, never in the runner directory.
    label="${service_name%.plist}"
    candidate="$HOME/Library/LaunchAgents/$label.plist"
    if [ ! -f "$candidate" ]; then
      printf '\n\033[33mnote: %s not found -- install the service with ./svc.sh install first, then re-run this script\033[0m\n' "$candidate"
    else
      plist="$candidate"
      say "Service recovery ($plist)"
      if ! /usr/libexec/PlistBuddy -c 'Print :KeepAlive' "$plist" >/dev/null 2>&1; then
        /usr/libexec/PlistBuddy -c 'Add :KeepAlive bool true' "$plist"
      else
        /usr/libexec/PlistBuddy -c 'Set :KeepAlive true' "$plist"
      fi
      launchctl unload "$plist" 2>/dev/null || true
      launchctl load -w "$plist"
      # launchctl's exit status is not trustworthy here (a load failure can
      # still exit 0), so confirm the label actually registered.
      launchctl list | grep -q "$label" \
        || die "launchctl did not register $label after loading $plist -- run 'launchctl load -w \"$plist\"' by hand and check its output"
    fi
  fi
fi

say "Done. Versions now on this box:"
rustc --version
cargo clippy --version
cargo audit --version
if [ -n "${plist:-}" ]; then
  /usr/libexec/PlistBuddy -c 'Print :KeepAlive' "$plist"
  launchctl list | grep actions.runner || true
fi
