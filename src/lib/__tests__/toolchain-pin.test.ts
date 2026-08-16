/// <reference types="node" />
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

/**
 * Guard for GitHub issue #5: a local `pnpm check` was not evidence that CI
 * would pass, because CI compiled with whatever `stable` resolved to that week
 * while a dev machine compiled with an older clippy that lacked the lints CI
 * enforces.
 *
 * `rust-toolchain.toml` fixes that only while three things stay true, and none
 * of them are self-enforcing:
 *
 *  1. the pin names an exact version -- `channel = "stable"` would pin nothing;
 *  2. no workflow selects a toolchain by any other means, because
 *     `dtolnay/rust-toolchain@stable` reads the @rev, never the file;
 *  3. the shell that CI uses to read the file agrees with what the file says
 *     -- a comment line or a quoting slip there would silently install the
 *     wrong compiler.
 *
 * This test asserts all three off disk, so drift fails here rather than in a
 * review cycle.
 */
const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
const TOOLCHAIN_FILE = resolve(REPO_ROOT, "rust-toolchain.toml");
const WORKFLOW_FILE = resolve(REPO_ROOT, ".github/workflows/ci.yml");
const CARGO_TOML = resolve(REPO_ROOT, "src-tauri/Cargo.toml");
const PACKAGE_JSON = resolve(REPO_ROOT, "package.json");

/**
 * The exact pipeline CI uses to read the pin. Kept here as a literal so the
 * test fails if the workflow's copy is edited without re-checking it against a
 * real shell.
 */
const CI_EXTRACTION =
  `grep -E '^[[:space:]]*channel[[:space:]]*=' rust-toolchain.toml ` +
  `| head -1 | sed -E 's/.*"([^"]+)".*/\\1/'`;

function read(path: string, what: string): string {
  try {
    return readFileSync(path, "utf-8");
  } catch (cause) {
    throw new Error(
      `toolchain-pin: could not read "${path}". This test locates ${what} relative to its own ` +
        `file (src/lib/__tests__/toolchain-pin.test.ts) rather than the working directory -- ` +
        `if it has moved, update the path there.`,
      { cause },
    );
  }
}

/** Strips comments, then reads the pinned channel. */
function pinnedChannel(): string {
  for (const line of read(TOOLCHAIN_FILE, "the toolchain pin").split("\n")) {
    if (line.trimStart().startsWith("#")) continue;
    const channel = /^\s*channel\s*=\s*"([^"]+)"/.exec(line)?.[1];
    if (channel) return channel;
  }
  throw new Error("rust-toolchain.toml has no channel entry");
}

/** Orders `x.y[.z]` versions by major then minor; patch does not affect MSRV. */
function versionRank(version: string): number {
  const [major = 0, minor = 0] = version.split(".").map(Number);
  return major * 1000 + minor;
}

/** Joins YAML line continuations and collapses runs of whitespace. */
function flatten(source: string): string {
  return source.replace(/\\\n\s*/g, "").replace(/[ \t]+/g, " ");
}

describe("rust toolchain pin", () => {
  it("names an exact version rather than a moving channel", () => {
    const channel = pinnedChannel();
    expect(
      channel,
      `rust-toolchain.toml pins "${channel}". A moving channel ("stable", "beta", a bare ` +
        `"nightly") re-introduces the drift the pin exists to remove: CI would silently ` +
        `upgrade mid-review. Pin an exact x.y.z and bump it in its own commit.`,
    ).toMatch(/^\d+\.\d+\.\d+$/);
  });

  it("is at least the MSRV that Cargo.toml advertises", () => {
    const cargo = read(CARGO_TOML, "the crate manifest");
    const msrv = /^rust-version\s*=\s*"([^"]+)"/m.exec(cargo)?.[1];
    expect(msrv, "src-tauri/Cargo.toml has no rust-version").toBeDefined();

    expect(
      versionRank(pinnedChannel()),
      `rust-toolchain.toml pins ${pinnedChannel()} but Cargo.toml claims an MSRV of ${msrv}. ` +
        `The pin must be able to build what the manifest promises.`,
    ).toBeGreaterThanOrEqual(versionRank(msrv as string));
  });

  it("is the only thing that selects a toolchain in CI", () => {
    const workflow = read(WORKFLOW_FILE, "the CI workflow");

    // `dtolnay/rust-toolchain@<rev>` picks the toolchain from the rev itself and
    // never reads rust-toolchain.toml -- only `@master` takes an explicit input.
    const pinnedByRev = [...workflow.matchAll(/dtolnay\/rust-toolchain@(\S+)/g)]
      .map((m) => m[1])
      .filter((rev) => rev !== "master");
    expect(
      pinnedByRev,
      `.github/workflows/ci.yml selects a Rust toolchain by action rev (${pinnedByRev.join(", ")}). ` +
        `That rev, not rust-toolchain.toml, decides which compiler CI installs components for. ` +
        `Use dtolnay/rust-toolchain@master with an explicit toolchain: input read from the file.`,
    ).toEqual([]);

    const resolveSteps = workflow.match(/dtolnay\/rust-toolchain@master/g) ?? [];
    expect(resolveSteps.length, "no job installs a Rust toolchain").toBeGreaterThan(0);

    const extractions = flatten(workflow).split(CI_EXTRACTION).length - 1;
    expect(
      extractions,
      `every job that installs Rust must read the channel out of rust-toolchain.toml, but ` +
        `${resolveSteps.length} job(s) use the action and only ${extractions} read the file.`,
    ).toBe(resolveSteps.length);

    // Reading the pin and installing it are two different things: the action
    // could still resolve something else. Every such job asserts what it got.
    const confirmations = workflow.match(/Confirm the pinned toolchain is the one running/g) ?? [];
    expect(
      confirmations.length,
      `${resolveSteps.length} job(s) install a toolchain but only ${confirmations.length} ` +
        `assert that \`rustc --version\` is the pinned one afterwards.`,
    ).toBe(resolveSteps.length);
  });

  it("reads the same channel through CI's shell as through this parser", () => {
    // The workflow's `run:` blocks are bash; Windows dev machines may not have
    // one, and the frontend CI job that runs vitest is ubuntu.
    if (process.platform === "win32") return;

    const viaShell = execFileSync("bash", ["-c", CI_EXTRACTION], {
      cwd: REPO_ROOT,
      encoding: "utf-8",
    }).trim();

    expect(
      viaShell,
      `CI's shell reads "${viaShell}" from rust-toolchain.toml but the file pins ` +
        `"${pinnedChannel()}". CI would install a compiler nobody asked for.`,
    ).toBe(pinnedChannel());
  });

  it("is verified by pnpm check before any cargo command runs", () => {
    const scripts = JSON.parse(read(PACKAGE_JSON, "the package manifest")).scripts as Record<
      string,
      string
    >;
    expect(scripts["rust:toolchain"]).toBeDefined();

    const check = scripts.check ?? "";
    const guardAt = check.indexOf("rust:toolchain");
    const firstCargoAt = Math.min(
      ...["rust:fmt", "rust:clippy", "rust:test"]
        .map((s) => check.indexOf(s))
        .filter((i) => i >= 0),
    );
    expect(guardAt, "`pnpm check` does not run rust:toolchain").toBeGreaterThanOrEqual(0);
    expect(
      guardAt,
      "`pnpm check` runs cargo before verifying which cargo it is running, so a wrong-compiler " +
        "run still prints a wall of results that look authoritative.",
    ).toBeLessThan(firstCargoAt);
  });
});
