#!/usr/bin/env bash
#
# Provisions ghlinux01 -- the self-hosted runner that carries the Frontend job
# and the Linux half of the Rust matrix.
#
# Run it once on the runner itself, from a clone of this repository, as the
# same account the runner service runs as:
#
#     ./.github/runner-setup/linux.sh
#
# Idempotent. Re-run it after a `rust-toolchain.toml` bump, a `packageManager`
# bump, or whenever CI starts failing on a missing system library.
#
# What this buys: the workflow used to `sudo apt-get install` eight -dev
# packages and compile `cargo-audit` from source on every single run. Both are
# now machine state, established once here.
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo_root"

say() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }
die() { printf '\n\033[31merror: %s\033[0m\n' "$*" >&2; exit 1; }

[ -f rust-toolchain.toml ] || die "run this from a clone of the repository -- rust-toolchain.toml not found at $repo_root"
command -v apt-get >/dev/null || die "this script targets Debian/Ubuntu; no apt-get found"

# Read both pins from the repository rather than restating them, so this script
# cannot drift away from what CI enforces.
rust_channel=$(grep -E '^[[:space:]]*channel[[:space:]]*=' rust-toolchain.toml | head -1 | sed -E 's/.*"([^"]+)".*/\1/')
pnpm_spec=$(grep -E '"packageManager"' package.json | sed -E 's/.*"(pnpm@[^"]+)".*/\1/')
node_major=24
[ -n "$rust_channel" ] || die "rust-toolchain.toml has no channel entry"
[ -n "$pnpm_spec" ]    || die "package.json has no packageManager entry"

say "Provisioning for rust $rust_channel, $pnpm_spec, node $node_major"

# ---------------------------------------------------------------------------
# System libraries.
#
# The Tauri set (webkit2gtk, appindicator, rsvg, xdo) is what `cargo test
# --workspace` links against; without it the Rust job fails at link time with a
# pkg-config error rather than anything that names Tauri. `patchelf` and `file`
# are used by the bundler, `pkg-config`/`libssl-dev` by native crates.
#
# `nsis` is here for a Windows artifact, which reads oddly on a Linux box. It
# is the compiler for `src-tauri/windows/installer-hooks.nsh`, and makensis is
# cross-platform -- it emits a real Windows PE from here. Checking the hook's
# syntax on this runner keeps it off the Windows one, which every Windows job
# already queues behind.
# ---------------------------------------------------------------------------
say "System libraries"
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  build-essential ca-certificates curl wget file git pkg-config unzip \
  libssl-dev libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev \
  libxdo-dev patchelf nsis

# ---------------------------------------------------------------------------
# Node and pnpm.
#
# `actions/setup-node` still runs in CI and will still resolve node 24 into the
# runner tool cache; installing it system-wide as well is what makes the box
# debuggable by hand when a job fails and you want to reproduce it over SSH.
# ---------------------------------------------------------------------------
if ! command -v node >/dev/null || [ "$(node -v | sed -E 's/v([0-9]+).*/\1/')" != "$node_major" ]; then
  say "Node $node_major"
  curl -fsSL "https://deb.nodesource.com/setup_${node_major}.x" | sudo -E bash -
  sudo apt-get install -y nodejs
else
  say "Node $(node -v) already present"
fi

say "pnpm ($pnpm_spec)"
sudo corepack enable
corepack prepare "$pnpm_spec" --activate

# ---------------------------------------------------------------------------
# Rust.
#
# Installed per-user, not machine-wide: `dtolnay/rust-toolchain` needs write
# access to RUSTUP_HOME to install a toolchain, and a shared writable directory
# on the PATH is a privilege-escalation surface. This is why the script must run
# as the runner's own account.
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
# Persistent build cache.
#
# `actions/checkout` runs `git clean -ffdx` on an existing workspace, which
# deletes a gitignored `target/` every run. Parking it here instead is what
# makes the Rust build incremental across runs, and is why the workflow no
# longer carries `Swatinem/rust-cache`.
# ---------------------------------------------------------------------------
say "Persistent cargo target directory"
mkdir -p "$HOME/.cache/omnispace/cargo-target"

# ---------------------------------------------------------------------------
# Runner service PATH.
#
# The runner runs under systemd and sources neither .bashrc nor .profile, so
# ~/.cargo/bin is invisible to it by default. The CI actions do add it to
# GITHUB_PATH themselves, but a `.env` entry means an interactive `sudo -u
# <runner> cargo ...` debugging session behaves the same way the jobs do.
# ---------------------------------------------------------------------------
runner_dir=$(find "$HOME" -maxdepth 3 -name .runner -type f -printf '%h\n' 2>/dev/null | head -1 || true)
if [ -n "$runner_dir" ]; then
  say "Runner PATH ($runner_dir/.env)"
  touch "$runner_dir/.env"
  grep -q '^PATH=' "$runner_dir/.env" \
    || echo "PATH=$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin" >> "$runner_dir/.env"
else
  printf '\n\033[33mnote: no runner directory found under %s -- add %s/.cargo/bin to the runner PATH by hand if you want interactive debugging to match CI\033[0m\n' "$HOME" "$HOME"
fi

# ---------------------------------------------------------------------------
# Service recovery.
#
# The stock actions/runner systemd unit has no `Restart=` directive: a crash,
# or a runner that loses contact with GitHub and gets killed, just stays dead
# until someone notices. A drop-in adds `Restart=always` without touching the
# generated unit file, so re-running `./svc.sh` (an upgrade, say) never clobbers
# it. Run this while the runner is idle -- the restart below kills a job in
# flight.
# ---------------------------------------------------------------------------
if [ -n "$runner_dir" ]; then
  unit=$(cat "$runner_dir/.service" 2>/dev/null || true)
  if [ -z "$unit" ]; then
    printf '\n\033[33mnote: no .service file in %s -- install the service with ./svc.sh install first, then re-run this script\033[0m\n' "$runner_dir"
  else
    say "Service recovery ($unit)"
    sudo mkdir -p "/etc/systemd/system/$unit.d"
    printf '[Service]\nRestart=always\nRestartSec=30\n' | sudo tee "/etc/systemd/system/$unit.d/restart.conf" >/dev/null
    sudo systemctl daemon-reload
    sudo systemctl restart "$unit"
  fi
fi

say "Done. Versions now on this box:"
node --version
pnpm --version
rustc --version
cargo clippy --version
cargo audit --version
pkg-config --modversion webkit2gtk-4.1
# -VERSION, not a bare invocation: makensis with no arguments prints usage and
# exits non-zero, which `set -e` would take as a failed provision.
makensis -VERSION
if [ -n "${unit:-}" ]; then
  systemctl show "$unit" -p Restart -p RestartUSec
fi
