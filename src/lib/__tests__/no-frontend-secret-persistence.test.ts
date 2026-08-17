/// <reference types="node" />
import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { COMMANDS } from "../tauri/invoke";

/**
 * Repository guard for the Phase 12 acceptance criterion: "the secret is not
 * persisted in the frontend" (PRD FR-1102, SECURITY_AND_PRIVACY.md §5).
 *
 * Runtime tests prove the current code paths behave; this one reads the source
 * tree so a *future* change that starts writing key material into
 * localStorage/sessionStorage/IndexedDB/cookies fails here instead of shipping.
 */
const SRC = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

/** Browser persistence APIs. Anything that survives a reload. */
const PERSISTENCE = /localStorage|sessionStorage|indexedDB|document\.cookie/;

/** Identifiers that would carry an API key around the frontend. */
const KEY_MATERIAL = /\bapiKey\b|\bapi_key\b|["'`]key["'`]\s*:|secretValue|bearer/i;

/**
 * Files allowed to *call* a browser persistence API. Each stores non-secret UI
 * state only, which the second assertion re-checks.
 */
const PERSISTENCE_ALLOWLIST = new Set([
  "lib/backend/mock/storage.ts", // the mock's key/value shim: settings, saved locations
  "app/theme.tsx", // light/dark preference
  "app/AppShell.tsx", // navigation rail expanded/collapsed
  "features/explorer/prefs.ts", // column widths, sort, view mode
  "test/setup.ts", // clears storage between tests
]);

/**
 * Comments are stripped before scanning: a doc comment that *says* "never write
 * the key to localStorage" is the opposite of a violation, and should not be
 * what trips this guard.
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

describe("the AI API key never reaches frontend persistence", () => {
  it("finds source files to scan", () => {
    expect(FILES.length).toBeGreaterThan(20);
  });

  it("uses browser persistence only in known, non-secret places", () => {
    const offenders = FILES.filter(
      (f) => PERSISTENCE.test(f.code) && !PERSISTENCE_ALLOWLIST.has(f.path),
    ).map((f) => f.path);
    expect(
      offenders,
      `These files touch localStorage/sessionStorage/IndexedDB/cookies without being on the ` +
        `allowlist in src/lib/__tests__/no-frontend-secret-persistence.test.ts. If the new usage ` +
        `stores non-secret data, add it there with a note saying what it stores. The AI API key ` +
        `must never be written to any of them (PRD FR-1102).`,
    ).toEqual([]);
  });

  it("never mentions key material in a file that also persists to the browser", () => {
    const offenders = FILES.filter(
      (f) => PERSISTENCE.test(f.code) && KEY_MATERIAL.test(f.code),
    ).map((f) => f.path);
    expect(
      offenders,
      `Key material and browser persistence in one file: ${offenders.join(", ")}`,
    ).toEqual([]);
  });

  it("exposes no command that could read the stored key back", () => {
    const readers = Object.values(COMMANDS).filter((name) =>
      /(get|read|reveal|show)_.*(key|secret|token)/.test(name),
    );
    expect(
      readers,
      `COMMANDS declares ${readers.join(", ")}. The backend deliberately has no command that ` +
        `returns a stored secret; adding one breaks PRD FR-1102.`,
    ).toEqual([]);
  });

  it("declares no key field on the AI status DTO", () => {
    const dto = FILES.find((f) => f.path === "lib/tauri/dto/ai.ts");
    expect(dto, "src/lib/tauri/dto/ai.ts is missing").toBeDefined();
    const statusBlock =
      /export interface AiStatus \{([\s\S]*?)\n\}/.exec(dto?.text ?? "")?.[1] ?? "";
    expect(statusBlock.length).toBeGreaterThan(0);
    expect(statusBlock).not.toMatch(/apiKey|secret\s*:\s*string|token/i);
  });
});
