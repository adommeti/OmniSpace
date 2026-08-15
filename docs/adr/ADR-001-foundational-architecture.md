# ADR-001: Foundational architecture contracts

- Status: Accepted
- Date: 2026-08-15
- Phase: 00 (repository bootstrap)

## Context

OmniSpace AI is a Tauri 2 desktop application (React/TypeScript frontend, Rust
core) that must analyse filesystems containing millions of objects while
keeping memory bounded, keeping AI strictly read-only, and remaining testable
on macOS/Linux even though the production scanner is Windows-only.

This ADR records the four contracts every later phase builds on. They are
already mandated by `ARCHITECTURE.md`; this document fixes how they are realised
in code.

## Decisions

### 1. One SQLite database per scan plus a lightweight catalog

- `catalog.db` holds scans, saved locations, migrations and non-secret settings.
- Each scan writes to its own `scans/{scan-id}.db`. Scans are therefore
  isolated, independently deletable/exportable, and can run concurrently
  without write contention on one file.
- Storage layout is owned by `src-tauri/src/db/paths.rs` (`AppDirs`). Scan ids
  are validated before being used in a path so an id from imported metadata can
  never escape `scans/`.
- Schema changes go through the forward-only migration runner in
  `src-tauri/src/db/migrations.rs` from day one (`PRAGMA user_version`, one
  transaction per step).
- `rusqlite` (bundled SQLite) is the driver. All SQL is parameterized; there is
  no `execute_sql` IPC command and there never will be.

### 2. Query-backed UI

- The frontend never receives a whole scan tree or file list. Every screen
  reads through `src-tauri/src/query` (`QueryService`) with paging
  (`PageRequest`, capped at `MAX_PAGE_SIZE`), sorting and scope parameters.
- Frontend state holds only what is on screen (TanStack Query cache) plus
  ephemeral UI state. Long operations return ids and stream bounded progress
  events; result sets are fetched lazily.
- IPC is a set of narrow commands with explicit request/response DTOs. On the
  TypeScript side every command has a typed wrapper in `src/lib/tauri`; ESLint
  forbids importing `@tauri-apps/api` anywhere else.
- Errors cross IPC as the single `AppError` DTO
  (`src-tauri/src/error.rs` ↔ `src/lib/tauri/errors.ts`).

### 3. AI read-only boundary

- The AI module (`src-tauri/src/ai`) depends on `query` and never on
  `operations`. Tools are registered through `ReadOnlyToolRegistry`, which
  accepts only `ReadOnlyTool` implementations; there is no code path by which a
  `FileOperationService` becomes a tool.
- The invariant is structural (module dependencies, types), not just prompt
  text. Tests in later phases assert the registry exposes no mutation tool.
- File contents never leave the machine; only metadata may be sent, and
  secrets are backend-only (`security::SecretStore`).

### 4. Windows-specific scanner abstraction

- Enumeration is behind the platform-agnostic `Scanner` trait
  (`src-tauri/src/scan/traits.rs`) which emits records/errors/progress into a
  `ScanSink` and observes a `CancellationToken`.
- `MockScanner` (all platforms) drives dev and tests; `WindowsDirectoryScanner`
  (`src-tauri/src/scan/windows`, `#[cfg(windows)]`) is the production V1
  implementation and the only place Win32/FFI code may live.
- The crate forbids `unsafe_code`; if the Windows adapter needs `unsafe`, the
  lint is relaxed for that module alone with documented invariants and a safe
  wrapper.
- `ScanManager` (`src-tauri/src/scan/orchestrator.rs`) owns concurrent
  sessions with per-scan cancellation and a global concurrency limit.
- Anything Windows-specific is validated by the Windows CI job; macOS/Linux
  jobs cover shared logic only.

## Consequences

- Cross-scan queries (e.g. duplicate runs across roots) must attach or open
  multiple databases; this is accepted for the isolation benefits.
- Every new UI screen must be designed around a query, not a data dump.
- Adding an AI capability that mutates state requires a new ADR and a change to
  the security invariants — it is not a local decision.
- Scanner features are developed twice conceptually (mock + Windows), which is
  the price of macOS testability.
