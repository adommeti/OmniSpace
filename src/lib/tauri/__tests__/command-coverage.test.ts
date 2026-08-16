/// <reference types="node" />
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { COMMANDS } from "../invoke";

/**
 * This test is the guard for GitHub issue #4: commands can be declared in
 * `COMMANDS` here without ever being registered in Rust's `tauri::generate_handler!`
 * block, and the mock backend hides that from every test that doesn't talk to a
 * real Tauri build. It reads `mod.rs` off disk and cross-checks the two lists in
 * both directions so neither file can silently drift from the other.
 */
const MOD_RS_PATH = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "../../../../src-tauri/src/commands/mod.rs",
);

function readModRsSource(): string {
  try {
    return readFileSync(MOD_RS_PATH, "utf-8");
  } catch (cause) {
    throw new Error(
      `command-coverage: could not read "${MOD_RS_PATH}". This test locates the Rust IPC handler ` +
        `relative to its own file (src/lib/tauri/__tests__/command-coverage.test.ts) rather than the ` +
        `working directory -- if src-tauri/src/commands/mod.rs has moved, update MOD_RS_PATH there.`,
      { cause },
    );
  }
}

/**
 * Extracts the registered command names from a `tauri::generate_handler![...]`
 * block, e.g. `scans::list_scans,` and `app::get_app_info,` become
 * `list_scans` and `get_app_info`. Throws loudly if the block can't be found
 * at all, since a silently-empty result would make this guard useless.
 */
function extractRegisteredCommands(source: string): string[] {
  const blockMatch = /tauri::generate_handler!\s*\[([\s\S]*?)\]/.exec(source);
  if (!blockMatch) {
    throw new Error(
      `command-coverage: could not find a "tauri::generate_handler![...]" block in "${MOD_RS_PATH}". ` +
        `This test parses that block to learn which commands Tauri actually registers. If handler() in ` +
        `mod.rs was renamed or restructured, update extractRegisteredCommands() in ` +
        `src/lib/tauri/__tests__/command-coverage.test.ts to match the new shape -- do not let this test ` +
        `pass with zero commands checked.`,
    );
  }

  const body = blockMatch[1] ?? "";
  return body
    .split("\n")
    .map((line) => line.replace(/\/\/.*$/, "")) // strip `// ...` line comments
    .join("\n")
    .split(",")
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0)
    .map((entry) => {
      const segments = entry.split("::");
      const last = segments[segments.length - 1];
      if (!last) {
        throw new Error(
          `command-coverage: could not parse handler entry "${entry}" in "${MOD_RS_PATH}". Expected a ` +
            `path like "module::function_name".`,
        );
      }
      return last;
    });
}

function findDuplicates(names: string[]): string[] {
  const seen = new Set<string>();
  const duplicates = new Set<string>();
  for (const name of names) {
    if (seen.has(name)) {
      duplicates.add(name);
    }
    seen.add(name);
  }
  return [...duplicates].sort();
}

describe("command coverage: src/lib/tauri/invoke.ts <-> src-tauri/src/commands/mod.rs", () => {
  // Widened to string[]: this test compares command *names*, not the literal
  // union type, and Set<CommandName>.has() would otherwise reject the plain
  // strings parsed out of mod.rs.
  const frontendCommands: string[] = Object.values(COMMANDS);
  const registeredCommands = extractRegisteredCommands(readModRsSource());

  it("parses a non-empty generate_handler! block from mod.rs", () => {
    expect(
      registeredCommands.length,
      `Parsed zero commands out of the "tauri::generate_handler![...]" block in "${MOD_RS_PATH}". ` +
        `Either mod.rs registers no commands (unlikely) or the parser in ` +
        `src/lib/tauri/__tests__/command-coverage.test.ts needs updating to match its current shape.`,
    ).toBeGreaterThan(0);
  });

  it("declares no duplicate command names in COMMANDS", () => {
    const duplicates = findDuplicates(frontendCommands);
    expect(
      duplicates,
      `Duplicate command name(s) in COMMANDS: ${duplicates.join(", ")}. Fix src/lib/tauri/invoke.ts.`,
    ).toEqual([]);
  });

  it("registers no duplicate command names in mod.rs's generate_handler! block", () => {
    const duplicates = findDuplicates(registeredCommands);
    expect(
      duplicates,
      `Duplicate command registration(s) in generate_handler!: ${duplicates.join(", ")}. ` +
        `Fix src-tauri/src/commands/mod.rs.`,
    ).toEqual([]);
  });

  it("registers every command declared in COMMANDS inside mod.rs's generate_handler! block", () => {
    const registered = new Set(registeredCommands);
    const missing = frontendCommands.filter((name) => !registered.has(name)).sort();
    expect(
      missing,
      `${missing.length} command(s) are declared in COMMANDS (src/lib/tauri/invoke.ts) but are NOT ` +
        `registered in tauri::generate_handler![...] (src-tauri/src/commands/mod.rs): ` +
        `${missing.join(", ")}. Add each one to the generate_handler! list in mod.rs (as ` +
        `<module>::<fn_name>), or the frontend will call a command Tauri does not know about and the ` +
        `real Tauri build will fail while the mock backend keeps passing.`,
    ).toEqual([]);
  });

  it("has a COMMANDS entry for every command mod.rs registers", () => {
    const known = new Set(frontendCommands);
    const extra = registeredCommands.filter((name) => !known.has(name)).sort();
    expect(
      extra,
      `${extra.length} command(s) are registered in tauri::generate_handler![...] ` +
        `(src-tauri/src/commands/mod.rs) but have no matching entry in COMMANDS ` +
        `(src/lib/tauri/invoke.ts): ${extra.join(", ")}. Add each one to COMMANDS, or remove it from ` +
        `mod.rs's generate_handler! list if it is dead transport surface or was registered under the ` +
        `wrong name.`,
    ).toEqual([]);
  });
});
