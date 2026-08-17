/// <reference types="node" />
import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { COMMANDS } from "../tauri/invoke";

/**
 * Repository guard for the Phase 14 boundary: elevation is a request the
 * backend interprets, never something the frontend drives. ARCHITECTURE.md §11
 * says it twice — "do not create a general privileged command runner" — and
 * ADR-015 decisions 6 and 10 make it structural: authority is fixed at launch,
 * destinations are validated references rather than free-form strings, and no
 * field anywhere in the schema may carry a key, token or handle.
 *
 * Runtime tests prove the current UI behaves. This one reads the source tree so
 * a *future* change that starts assembling a command line, adds a fifth
 * elevation command, or puts a pipe name in a DTO fails here instead of
 * shipping.
 */
const SRC = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

/**
 * Anything that would hand a string to an interpreter rather than a path to the
 * backend. `.exec(` on a regular expression is deliberately excluded — the
 * pattern requires a non-identifier, non-dot character before the call.
 */
const PROCESS_LAUNCH =
  /child_process|(^|[^.\w])(spawn|spawnSync|execFile|execFileSync|execSync)\s*\(|Command\.create|@tauri-apps\/plugin-shell/;

/**
 * Fragments of a hand-built command line. If any of these appear in frontend
 * source, something is composing what an OS will parse instead of naming a
 * folder the backend opens by handle.
 */
const COMMAND_STRING =
  /ShellExecute|CreateProcess|\brunas\b|cmd\.exe|powershell|\/c\s+["']|-Command\b|--elevate\b/i;

/**
 * Files allowed to reference a process launch or a command fragment. Empty on
 * purpose: no frontend file has ever needed either, and the day one appears to
 * it should be an argued exception rather than a quiet addition.
 */
const LAUNCH_ALLOWLIST = new Set<string>([]);

/** The complete elevation surface. Four verbs, and none of them runs anything. */
const ALLOWED_ELEVATION_COMMANDS = [
  "cancel_elevated_task",
  "get_denied_paths",
  "get_elevation_capabilities",
  "start_elevated_scan",
];

/**
 * Command names that would belong to an elevation path, however spelled.
 * `denied` is in the list because `get_denied_paths` is part of this surface
 * and would otherwise be counted as an ordinary query.
 */
const ELEVATION_SHAPED = /elevat|privileg|admin|uac|helper|runas|impersonat|denied/i;

/**
 * Handles, tokens and pipe names the app is not allowed to hold. The helper
 * owns the pipe and the app owns the process handle; neither ever crosses into
 * the webview (ADR-015 decisions 3 and 4).
 */
const TRANSPORT_MATERIAL =
  /\b(token|handle|pipe|pipeName|pipe_name|hProcess|processId|nonce|secret|credential)\b/i;

/**
 * Comments are stripped before scanning: a doc comment that *says* "the pipe
 * name never reaches the frontend" is the opposite of a violation, and should
 * not be what trips this guard.
 */
function stripComments(source: string): string {
  return source.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/(^|[^:])\/\/.*$/gm, "$1");
}

function sourceFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      if (entry === "__tests__" || entry === "node_modules") continue;
      out.push(...sourceFiles(full));
      continue;
    }
    if (/\.(ts|tsx)$/.test(entry)) out.push(full);
  }
  return out;
}

const FILES = sourceFiles(SRC).map((path) => {
  const raw = readFileSync(path, "utf-8");
  return {
    path: relative(SRC, path).replaceAll("\\", "/"),
    text: raw,
    code: stripComments(raw),
  };
});

/** Field declarations inside an `export interface Name { ... }` block. */
function interfaceBodies(source: string): { name: string; body: string }[] {
  const out: { name: string; body: string }[] = [];
  const pattern = /export interface (\w+) \{([\s\S]*?)\n\}/g;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(source)) !== null) {
    out.push({ name: match[1] ?? "", body: match[2] ?? "" });
  }
  return out;
}

describe("the frontend cannot reach a privileged command runner", () => {
  it("finds source files to scan", () => {
    expect(FILES.length).toBeGreaterThan(20);
  });

  it("never launches a process from frontend code", () => {
    const offenders = FILES.filter(
      (f) => PROCESS_LAUNCH.test(f.code) && !LAUNCH_ALLOWLIST.has(f.path),
    ).map((f) => f.path);
    expect(
      offenders,
      `These files spawn or execute a process: ${offenders.join(", ")}. The webview never starts ` +
        `anything. Elevation goes through start_elevated_scan, which hands the backend one root ` +
        `and lets it launch the helper with authority fixed on the command line before any ` +
        `attacker-influenced byte is read (ADR-015 decision 6). If a genuine exception appears, ` +
        `add it to LAUNCH_ALLOWLIST in src/lib/__tests__/no-frontend-elevation-bypass.test.ts ` +
        `with a note saying why it is not a privileged runner.`,
    ).toEqual([]);
  });

  it("never assembles a command string", () => {
    const offenders = FILES.filter(
      (f) => COMMAND_STRING.test(f.code) && !LAUNCH_ALLOWLIST.has(f.path),
    ).map((f) => f.path);
    expect(
      offenders,
      `These files contain fragments of a command line: ${offenders.join(", ")}. Paths are opaque ` +
        `filesystem inputs, not interpolated command strings (PRD §11). The string-to-object ` +
        `mapping is many-to-one and mutable, which is why the backend validates by interrogating ` +
        `handles rather than inspecting strings (ADR-015 decision 7) -- a command built here ` +
        `would bypass all of that.`,
    ).toEqual([]);
  });

  it("declares exactly four elevation commands and no fifth", () => {
    const declared = Object.values(COMMANDS)
      .filter((name) => ELEVATION_SHAPED.test(name))
      .sort();
    expect(
      declared,
      `COMMANDS (src/lib/tauri/invoke.ts) declares elevation-shaped command(s) ` +
        `${declared.join(", ")}, but the phase's contract is exactly ` +
        `${ALLOWED_ELEVATION_COMMANDS.join(", ")}. Adding a fifth is how a scoped elevated scan ` +
        `becomes a general privileged command runner, which ARCHITECTURE.md §11 and ` +
        `SECURITY_AND_PRIVACY.md §2 both prohibit outright. A new verb needs a new ADR, not a ` +
        `new line here.`,
    ).toEqual(ALLOWED_ELEVATION_COMMANDS);
  });

  it("declares no transport material on any elevation DTO", () => {
    const dto = FILES.find((f) => f.path === "lib/tauri/dto/elevation.ts");
    expect(dto, "src/lib/tauri/dto/elevation.ts is missing").toBeDefined();
    const interfaces = interfaceBodies(dto?.text ?? "");
    expect(
      interfaces.map((i) => i.name).sort(),
      "The elevation DTO should declare ElevationCapabilities, ElevationDeniedPath and ElevationTask.",
    ).toEqual(["ElevationCapabilities", "ElevationDeniedPath", "ElevationTask"]);

    const offenders = interfaces
      .filter((i) => TRANSPORT_MATERIAL.test(stripComments(i.body)))
      .map((i) => i.name);
    expect(
      offenders,
      `${offenders.join(", ")} carries a token, handle or pipe name. The helper creates and owns ` +
        `the pipe and the app holds the process handle; neither is the webview's business, and a ` +
        `field that carried one would make the frontend part of the authentication path it ` +
        `cannot participate in (ADR-015 decisions 3 and 4).`,
    ).toEqual([]);
  });
});
