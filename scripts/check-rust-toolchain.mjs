#!/usr/bin/env node
/**
 * Verifies that the Rust compiler which will actually build this repository is
 * the one `rust-toolchain.toml` pins.
 *
 * Why this exists: `rust-toolchain.toml` is a rustup feature. Rustup installs
 * proxy binaries for `cargo`/`rustc` and those proxies are what read the file.
 * A Homebrew or distro `cargo` is a single fixed binary with no override logic,
 * so it ignores the pin completely and keeps compiling with whatever version it
 * shipped with -- silently. That is exactly how a locally-clean `cargo clippy`
 * passed here and then failed CI on a lint the older clippy did not have
 * (issue #5). A pin that can be ignored without a word is not a pin.
 *
 * Escape hatch: set OMNISPACE_SKIP_TOOLCHAIN_CHECK=1. Use it knowingly -- it
 * means local Rust results are no longer evidence about CI.
 */

import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const toolchainFile = join(repoRoot, "rust-toolchain.toml");

/** Reads the pinned `channel` out of rust-toolchain.toml. */
function readPinnedChannel() {
  let contents;
  try {
    contents = readFileSync(toolchainFile, "utf8");
  } catch {
    fail(
      `Could not read ${toolchainFile}.`,
      "That file is the single source of truth for which compiler builds this",
      "repository, in CI and here. It should not be missing.",
    );
  }
  // Ignore commented-out lines; take the first real `channel = "..."`.
  const match = contents
    .split("\n")
    .filter((line) => !line.trimStart().startsWith("#"))
    .map((line) => /^\s*channel\s*=\s*"([^"]+)"/.exec(line))
    .find(Boolean);
  if (!match) {
    fail(
      'rust-toolchain.toml has no `channel = "..."` entry.',
      "Nothing else can tell CI and this machine to agree on a compiler.",
    );
  }
  return match[1];
}

/** Runs a command, returning its stdout, or null if it is not installed. */
function tryRun(command, args) {
  try {
    return execFileSync(command, args, {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return null;
  }
}

function fail(...lines) {
  console.error(`\n  Rust toolchain check failed.\n`);
  for (const line of lines) console.error(`  ${line}`);
  console.error(`\n  To bypass knowingly: OMNISPACE_SKIP_TOOLCHAIN_CHECK=1 pnpm check\n`);
  process.exit(1);
}

if (process.env.OMNISPACE_SKIP_TOOLCHAIN_CHECK === "1") {
  console.log(
    "rust toolchain check skipped (OMNISPACE_SKIP_TOOLCHAIN_CHECK=1); " +
      "local Rust results are not evidence about CI.",
  );
  process.exit(0);
}

const pinned = readPinnedChannel();
const rustcVersion = tryRun("rustc", ["--version"]);

if (rustcVersion === null) {
  fail(
    "No `rustc` on PATH. Install the pinned toolchain with rustup:",
    "",
    "    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh",
    "",
    `rustup then installs ${pinned} automatically from rust-toolchain.toml.`,
  );
}

const hasRustup = tryRun("rustup", ["--version"]) !== null;

// `rustc 1.97.1 (abcdef012 2026-07-16)` -- also matches nightly/beta suffixes.
const versionMatch = /^rustc (\S+)/.exec(rustcVersion);
const active = versionMatch ? versionMatch[1] : rustcVersion;

// A pin like "stable" or "nightly-2026-07-16" has no single right version
// number; all we can check is that rustup is the one resolving it.
const pinIsExactVersion = /^\d+\.\d+(\.\d+)?$/.test(pinned);

if (!hasRustup) {
  fail(
    `rust-toolchain.toml pins ${pinned}, but this machine has no rustup.`,
    `Only rustup reads that file, so \`${rustcVersion}\` is what actually`,
    "compiles here -- the pin is being ignored, not enforced.",
    "",
    "A non-rustup cargo is not a smaller version of CI; it is a different",
    "compiler with a different clippy, which is how locally-clean code has",
    "already failed CI on this repository.",
    "",
    "Install rustup (it replaces a Homebrew `rust` formula -- run",
    "`brew uninstall rust` first if you have one):",
    "",
    "    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh",
  );
}

if (pinIsExactVersion && active !== pinned) {
  fail(
    `rust-toolchain.toml pins ${pinned}, but \`rustc --version\` reports ${active}.`,
    "",
    "rustup should have resolved the pin on its own, so something is",
    "overriding it -- most often a directory override or RUSTUP_TOOLCHAIN,",
    "both of which outrank rust-toolchain.toml. Check with:",
    "",
    "    rustup show",
    "    rustup override list",
  );
}

console.log(`rust toolchain ok: ${active} (pinned ${pinned})`);
