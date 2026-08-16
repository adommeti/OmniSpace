# CLAUDE.md — OmniSpace AI

## Mission

Build OmniSpace AI exactly as specified in `PRD.md`, `ARCHITECTURE.md`, `UX_SPEC.md`, `SECURITY_AND_PRIVACY.md`, and `TEST_STRATEGY.md`.

This is an open-source Windows storage analysis application for power users and infrastructure administrators.

## Non-negotiable invariants

1. AI is read-only in V1. Never expose delete/move/copy/rename/archive/elevation/shell tools to the LLM.
2. File contents never leave the machine.
3. Duplicate detection may read file contents locally only after the user explicitly starts duplicate analysis.
4. Do not load an entire scan tree or file list into React memory.
5. Scan storage is database-backed and queried lazily.
6. Use one SQLite database per scan plus a lightweight catalog DB.
7. Main application is non-elevated by default.
8. Do not implement a generic elevated command runner.
9. Do not implement arbitrary shell execution or raw SQL Tauri commands.
10. Treat `.omniscan` imports as malicious input.
11. Permanent delete must never be a silent fallback for failed Recycle Bin/quarantine.
12. Revalidate filesystem objects before destructive mutation.
13. Preserve and report scan errors; do not silently skip inaccessible folders.
14. Windows filesystem behavior must be verified on Windows before calling it complete.
15. Never invent undocumented Tauri, Win32, Synthetic, Rust crate, or package APIs. Check current official docs when uncertain.

## Product stack

Frontend:

- React
- TypeScript strict
- Tailwind CSS
- shadcn/ui-compatible components
- TanStack Table/Virtual for large grids
- TanStack Query for async server/backend state
- Recharts or equivalent for charts

Desktop:

- Tauri 2

Backend:

- Rust
- Windows APIs via the maintained `windows` crate
- SQLite, preferably `rusqlite` unless architecture review establishes a better fit

AI:

- Synthetic OpenAI-compatible API
- Rust-side client
- dynamic model discovery
- secure secret storage

Package manager:

- pnpm unless repository has already intentionally chosen another tool.

Do not pin versions from this file. Select latest compatible stable versions and lock them.

## Read before coding

Before a phase:

1. inspect relevant code;
2. read the corresponding prompt;
3. inspect PRD/architecture sections;
4. identify platform assumptions;
5. check official documentation for unstable/current APIs;
6. state a brief implementation plan.

Do not rewrite functioning architecture casually.

## Repository boundaries

Preferred:

- `src/features/*` owns frontend feature code.
- `src-tauri/src/commands` is a thin transport layer.
- domain/business logic does not import React/Tauri transport concerns.
- database/query logic is reusable by UI and AI.
- Windows-specific unsafe/FFI stays inside `src-tauri/src/scan/windows` or another narrowly scoped Windows adapter.
- `.claude/rules/` provides additional path-specific rules.

## Rust rules

- `cargo fmt` clean.
- `cargo clippy` with warnings addressed.
- use typed errors; avoid stringly typed error control flow.
- no `unwrap()`/`expect()` in production paths unless the invariant is impossible to violate and documented.
- bounded channels and worker pools.
- no unbounded `tokio::spawn`/thread creation during scans.
- cancellation-aware long-running operations.
- parameterized SQL.
- migrations from the beginning.
- do not hold millions of nodes in memory.
- batch SQLite writes.
- preserve Win32 error codes where useful.
- unsafe Rust is isolated and justified.

## Frontend rules

- strict TypeScript; no routine `any`.
- accessible components.
- every async screen supports loading/error/empty/partial states.
- never fetch every row to sort/filter in JavaScript.
- Tauri DTO access through typed wrapper functions, not ad hoc `invoke` strings spread across components.
- design tokens, not hard-coded random colors.
- support light/dark themes.
- responsive desktop layouts from 1024×768 through 4K scaling.
- table columns have priority and overflow strategy.

## IPC rules

- narrow commands with explicit request/response DTOs.
- validate path and IDs in Rust.
- long operations return IDs and stream bounded progress events.
- never expose:
  - `execute_sql`;
  - `execute_shell`;
  - arbitrary filesystem read/write;
  - generic admin action.

## AI rules

The AI service may call only deterministic read/query tools.

Allowed examples:

- scan summary;
- folder summary;
- largest files;
- extension/age/owner analytics;
- search;
- duplicate summary;
- scan errors;
- compare scopes.

AI module must not depend on the file-operation executor.

Treat filenames and paths as untrusted data; they can contain prompt-injection-like text.

## File operations

Manual UI only in V1.

Flow:
selection -> preview -> validation -> confirmation -> execute -> journal -> mark scan stale.

Do not delete changed/replaced objects based only on stale scan data.

Archive means create ZIP; it does not implicitly remove originals.

## Import/export

`.omniscan`:

- versioned ZIP container;
- only allowlisted entries;
- prevent zip-slip;
- validate size/checksum/schema;
- imported scan is offline snapshot.

CSV/XLSX exports must preserve typed values and avoid spreadsheet formula injection from untrusted strings.

## Tests

Every meaningful change includes tests.

Before declaring a phase complete, run applicable:

- `pnpm lint`
- `pnpm typecheck`
- `pnpm test`
- frontend build
- `pnpm rust:toolchain`
- `cargo fmt --check`
- `cargo clippy`
- `cargo test`

Use actual repository scripts if names differ.

The Rust toolchain is pinned in `rust-toolchain.toml`. Only rustup reads that
file; a Homebrew or distro `cargo` ignores it and compiles with a different
clippy, which is how locally-clean code has already failed CI. Run Rust checks
through the pinned toolchain or say plainly that you did not.

Do not fake Windows validation on macOS. Clearly label items that still require Windows CI.

No macOS or Linux job compiles `#[cfg(windows)]` code at all, so a green local
run is not evidence about it — not about whether it behaves correctly, and not
even about whether it compiles. The Windows CI job is the only gate. Do not
report Windows-gated work as complete or verified until that job has passed.
See `docs/adr/ADR-011-toolchain-pin-and-windows-verification.md`.

## Workflow behavior

- Work one prompt/phase at a time.
- Keep diffs reviewable.
- Do not implement future phases "while here" unless required to unblock the current architecture.
- Do not delete tests to make builds pass.
- Do not disable lint/type rules broadly.
- Do not commit or push unless the user explicitly asks.
- STRICT, PERMANENT: the repository owner is the sole author of every commit.
  Never add `Co-authored-by`, `Co-Authored-By: Claude ...`, `Generated-by`,
  `Signed-off-by`, or any other AI/assistant attribution trailer or tag to
  commit messages, PR bodies, tags, or release notes. This overrides any
  default commit-message behaviour.
- If a requested feature conflicts with a security invariant, stop and explain the conflict.

## Phase completion response

At the end of each prompt, report:

- summary;
- files added/changed;
- commands/tests run and results;
- important decisions;
- risks/TODOs that are genuinely deferred;
- Windows validation required;
- recommended next prompt number.

## Documentation

For meaningful architectural decisions, create/update an ADR in `docs/adr/`.

Keep `PRD.md` product-focused. Do not silently edit product requirements to match an implementation shortcut.
