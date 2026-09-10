#!/usr/bin/env node
/**
 * Builds the privileged helper and drops it where Tauri's `externalBin`
 * expects a sidecar to be: `src-tauri/binaries/omnispace-helper-<target-triple><exe-suffix>`.
 *
 * Why this has to run on every platform, not just Windows: Tauri refuses to
 * build (dev or package) when a declared `externalBin` has no file for the
 * HOST triple, even on a target that will never actually launch the helper.
 * The elevation feature is Windows-only at runtime (`elevation::launch`), but
 * `pnpm tauri dev` / `pnpm tauri build` on macOS and Linux still need a sidecar
 * that resolves for *their* host triple or the build never gets that far.
 * `cargo build -p omnispace-helper` already works on every dev platform (the
 * crate depends on nothing Windows-specific unless `elevated-writes` is on,
 * which it is not here), so producing that sidecar cross-platform costs
 * nothing.
 *
 * `elevated-writes` is never passed here. Bundling the sidecar is only about
 * whether the helper file ships; whether the destructive verbs compile in is
 * a separate, signing-gated decision (ADR-015 decision 5 / ADR-017 decision 7)
 * that this script has no business touching.
 */

import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const tauriDir = join(repoRoot, "src-tauri");
const cargoManifest = join(tauriDir, "Cargo.toml");
const binariesDir = join(tauriDir, "binaries");

/** Runs a command, streaming its output, and fails loudly if it exits non-zero. */
function run(command, args, options = {}) {
  try {
    execFileSync(command, args, { stdio: "inherit", ...options });
  } catch (error) {
    fail(
      `\`${command} ${args.join(" ")}\` failed${options.cwd ? ` (cwd: ${options.cwd})` : ""}.`,
      error.message,
    );
  }
}

function fail(...lines) {
  console.error(`\n  Helper sidecar build failed.\n`);
  for (const line of lines) console.error(`  ${line}`);
  console.error(
    "\n  No sidecar was produced. A packaged build without one silently ships an app " +
      "that can never elevate (issue #25) -- this script refuses to leave that outcome " +
      "unreported.\n",
  );
  process.exit(1);
}

/** Resolves the host target triple the same way rustup/cargo do: `rustc -vV`'s `host:` line. */
function hostTriple() {
  let output;
  try {
    output = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  } catch (error) {
    fail(
      "Could not run `rustc -vV` to determine the host target triple.",
      "Is Rust installed? See scripts/check-rust-toolchain.mjs.",
      error.message,
    );
  }
  const match = /^host:\s*(\S+)/m.exec(output);
  if (!match) {
    fail("`rustc -vV` did not report a `host:` line.", output);
  }
  return match[1];
}

/**
 * Resolves the directory cargo actually writes to. It is not always
 * `src-tauri/target`: CI parks `CARGO_TARGET_DIR` outside the workspace so the
 * build cache survives a clean checkout, and `scripts/windows/package-release.ps1`
 * resolves the bundle location the same way and for the same reason. Assuming
 * the in-tree path produces a sidecar that is never found on exactly the
 * machines that matter.
 */
function targetDirectory() {
  let output;
  try {
    output = execFileSync(
      "cargo",
      ["metadata", "--format-version", "1", "--no-deps", "--manifest-path", cargoManifest],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );
  } catch (error) {
    fail("Could not run `cargo metadata` to locate the target directory.", error.message);
  }
  try {
    const { target_directory: dir } = JSON.parse(output);
    if (!dir) fail("`cargo metadata` reported no target_directory.");
    return dir;
  } catch (error) {
    fail("Could not parse `cargo metadata` output.", error.message);
  }
}

const triple = hostTriple();
const exeSuffix = triple.includes("windows") ? ".exe" : "";
const builtBinary = join(targetDirectory(), "release", `omnispace-helper${exeSuffix}`);
const sidecarPath = join(binariesDir, `omnispace-helper-${triple}${exeSuffix}`);

console.log(`Building omnispace-helper for host triple ${triple} (default features only)...`);
run("cargo", ["build", "-p", "omnispace-helper", "--release", "--manifest-path", cargoManifest]);

try {
  mkdirSync(binariesDir, { recursive: true });
  copyFileSync(builtBinary, sidecarPath);
} catch (error) {
  fail(`Could not copy ${builtBinary} to ${sidecarPath}.`, error.message);
}

console.log(`Sidecar ready: ${sidecarPath}`);
