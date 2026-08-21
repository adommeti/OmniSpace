import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { loadEnv } from "vite";
import { describe, expect, it } from "vitest";

/**
 * The packaged application once shipped bound to the simulated backend.
 *
 * Nothing failed and nothing warned: `resolveDefaultBackend()` falls back to
 * the mock whenever `VITE_OMNISPACE_BACKEND` is not exactly `"tauri"`, the
 * release build never set it, and the result was an installer that presented
 * fabricated volumes and scans. The only visible symptom was a badge on the
 * settings page.
 *
 * The binding now comes from a mode file rather than from CI, so these tests
 * guard the chain that carries it into a build: the mode file exists and says
 * the right thing, Vite loads it for that mode and no other, and the build
 * script and `beforeBuildCommand` still select that mode.
 */
const root = resolve(__dirname, "../../../..");

describe("the packaged build binds to the Rust core", () => {
  it("loads the tauri backend selector in tauri mode", () => {
    expect(loadEnv("tauri", root, "VITE_")).toMatchObject({
      VITE_OMNISPACE_BACKEND: "tauri",
    });
  });

  it("leaves the selector unset in every other mode, so a browser build stays simulated", () => {
    for (const mode of ["production", "development", "test"]) {
      expect(loadEnv(mode, root, "VITE_")).not.toHaveProperty("VITE_OMNISPACE_BACKEND");
    }
  });

  it("builds the bundle Tauri packages with that mode selected", () => {
    const pkg: { scripts: Record<string, string> } = JSON.parse(
      readFileSync(resolve(root, "package.json"), "utf8"),
    );
    expect(pkg.scripts["build:tauri"]).toContain("--mode tauri");

    const conf: { build: { beforeBuildCommand: string } } = JSON.parse(
      readFileSync(resolve(root, "src-tauri/tauri.conf.json"), "utf8"),
    );
    // Whatever `beforeBuildCommand` runs is what ends up in the installer. If
    // it stops routing through `build:tauri`, the mode file above becomes
    // decoration and the mock ships again.
    expect(conf.build.beforeBuildCommand).toBe("pnpm build:tauri");
  });
});
