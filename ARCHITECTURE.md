# OmniSpace AI — Technical Architecture

## 1. Architecture objective

Build a Windows-native storage engine behind a Tauri 2 desktop UI while preserving:

- bounded memory;
- deterministic data queries;
- isolated concurrent scans;
- least privilege;
- progressive scan availability;
- testability from macOS using platform abstractions.

## 2. High-level components

```text
React / TypeScript UI
        |
        | typed Tauri commands + events
        v
Tauri command layer
        |
        +-----------------------+
        | Rust application core |
        +-----------------------+
          |      |       |     |
          |      |       |     +--> AI service --> Synthetic
          |      |       +--------> File operation service
          |      +----------------> Query/analytics service
          +-----------------------> Scan orchestrator
                                      |
                     +----------------+----------------+
                     |                                 |
                Scanner trait                     Enrichment
                     |                                 |
            WindowsScanner / MockScanner          Owner/SID
                     |
                 batch channel
                     |
                 Scan writer
                     |
             per-scan SQLite DB
```

## 3. Repository layout

Recommended:

```text
/
  CLAUDE.md
  package.json
  pnpm-lock.yaml
  vite.config.ts
  src/
    app/
    components/
    features/
      locations/
      scans/
      explorer/
      analytics/
      duplicates/
      operations/
      ai/
      settings/
    lib/
      tauri/
      formatting/
      validation/
    state/
    styles/
    test/
  src-tauri/
    Cargo.toml
    src/
      lib.rs
      main.rs
      commands/
      domain/
      scan/
        mod.rs
        orchestrator.rs
        traits.rs
        mock.rs
        windows/
          mod.rs
          enumerate.rs
          metadata.rs
          path.rs
          reparse.rs
          identity.rs
      enrichment/
      db/
      query/
      duplicates/
      operations/
      ai/
      security/
      import_export/
      diagnostics/
    capabilities/
    tests/
  docs/
    adr/
    schemas/
  fixtures/
  scripts/
  .github/workflows/
```

Do not let `commands/` become the business-logic layer. Tauri commands adapt transport types to application services.

## 4. Core Rust domain types

Illustrative, not frozen syntax:

```rust
ScanId
NodeId
OperationId
DuplicateRunId

ScanTarget {
  display_path,
  internal_path,
  target_kind,
  scan_profile
}

FileRecord {
  node_id,
  parent_id,
  name,
  display_path,
  object_type,
  logical_size,
  allocated_size,
  created_at,
  modified_at,
  attributes,
  reparse_tag,
  owner_sid,
  file_identity,
  hard_link_count,
}

ScanProgress {
  phase,
  files_seen,
  folders_seen,
  logical_bytes,
  allocated_bytes,
  records_committed,
  errors,
  current_path?,
}
```

Use newtypes for IDs where practical.

## 5. Scanner abstraction

```text
trait Scanner {
  scan(target, options, sink, cancellation)
}
```

Implementations:

- `MockScanner`: macOS/dev/tests.
- `WindowsDirectoryScanner`: production V1.
- future `NtfsFastScanner`: optional MFT path.

The scanner emits records/batches and errors. It does not know React or SQLite table details.

### Windows implementation

Prefer Unicode Win32 functions through the Rust `windows` crate. Verify exact APIs at implementation time.

Requirements:

- long-path-safe internal representation;
- UNC support;
- reparse detection;
- no recursive cycle;
- bounded worker pool;
- error code preservation;
- no global process current-directory assumptions.

## 6. Scan pipeline

```text
enumerators
   |
   v
bounded metadata channel
   |
   +--> optional metadata workers
   |
   v
batch aggregator
   |
   v
transactional SQLite writer
   |
   +--> incremental directory aggregates
   +--> Tauri progress events
```

Rules:

- no unbounded `spawn`;
- batch size configurable;
- backpressure when DB writer is saturated;
- progress events throttled (for example, 4–10/sec, not per file);
- cancellation token checked at directory and batch boundaries.

## 7. Multiple scan isolation

Use:

- global `ScanManager`;
- one `ScanSession` per scan;
- one scan DB per scan;
- independent cancellation;
- bounded per-scan worker budget;
- global semaphore for total expensive work.

Suggested local storage:

```text
%LOCALAPPDATA%\OmniSpace\
  catalog.db
  scans\
    {scan-id}.db
  imports\
  cache\
  logs\
```

## 8. SQLite design

### Catalog database

Tables:

- `scans`;
- `saved_locations`;
- `app_migrations`;
- non-secret settings metadata;
- recent imports.

### Per-scan database

Suggested schema concepts:

```sql
scan_metadata(
  scan_id TEXT PRIMARY KEY,
  schema_version INTEGER NOT NULL,
  root_display_path TEXT NOT NULL,
  root_internal_path TEXT NOT NULL,
  target_kind TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  completed_at INTEGER,
  state TEXT NOT NULL,
  filesystem_type TEXT,
  volume_identity TEXT,
  logical_bytes INTEGER NOT NULL DEFAULT 0,
  allocated_bytes INTEGER NOT NULL DEFAULT 0,
  file_count INTEGER NOT NULL DEFAULT 0,
  folder_count INTEGER NOT NULL DEFAULT 0,
  error_count INTEGER NOT NULL DEFAULT 0
);

nodes(
  id INTEGER PRIMARY KEY,
  parent_id INTEGER,
  name TEXT NOT NULL,
  display_path TEXT NOT NULL,
  extension TEXT,
  object_type INTEGER NOT NULL,
  logical_size INTEGER NOT NULL DEFAULT 0,
  allocated_size INTEGER,
  created_at INTEGER,
  modified_at INTEGER,
  attributes INTEGER,
  reparse_tag INTEGER,
  owner_sid TEXT,
  file_identity BLOB,
  hard_link_count INTEGER,
  flags INTEGER NOT NULL DEFAULT 0
);

scan_errors(
  id INTEGER PRIMARY KEY,
  node_id INTEGER,
  path TEXT NOT NULL,
  phase TEXT NOT NULL,
  os_code INTEGER,
  message TEXT NOT NULL
);
```

Add indexes based on measured query plans:

- parent;
- size;
- extension;
- modified time;
- owner SID;
- filename/path search strategy.

Avoid indexing every candidate column without profiling; indexes increase scan write cost.

Aggregates can be materialized into:

- `directory_stats`;
- `extension_stats`;
- `age_stats`;
- `owner_stats`.

Use migrations from day one.

## 9. Query service

The query service is the sole normal read path for UI and AI.

Representative commands:

- `list_scan_children(scan_id, parent_id, sort, page)`;
- `get_scope_summary(scan_id, node_id)`;
- `get_extension_breakdown(...)`;
- `get_age_breakdown(...)`;
- `get_owner_breakdown(...)`;
- `search_nodes(scan_id, filter, sort, cursor/page)`;
- `get_largest_files(...)`;
- `get_scan_errors(...)`.

Never expose `execute_sql` to frontend.

## 10. Tauri IPC

### Rules

- narrow commands;
- strongly typed DTOs;
- validation at Rust boundary;
- commands return structured application errors;
- long work returns operation IDs and streams progress via events;
- do not pass huge result arrays.

### Command families

```text
locations:
  list_local_targets
  validate_target

scans:
  start_scan
  cancel_scan
  list_scans
  delete_saved_scan
  get_scan_status

query:
  list_children
  search_nodes
  get_scope_summary
  get_extension_stats
  get_age_stats
  get_owner_stats

duplicates:
  start_duplicate_run
  cancel_duplicate_run
  get_duplicate_groups

operations:
  preview_operation
  execute_file_operation
  get_operation_status
  get_operation_history

import_export:
  export_scan
  import_scan
  export_csv
  export_xlsx

ai:
  get_ai_configuration_status
  list_ai_models
  stream_ai_chat
  set_ai_secret
```

AI and UI use the same query-service semantics, not duplicate SQL.

## 11. Elevation architecture

Default process remains non-elevated.

Preferred model:

```text
OmniSpace UI/Core
      |
      | explicit elevated task request
      v
OmniSpace privileged helper
      |
      +--> restricted scan/operation contract
```

Do not create a general privileged command runner.

Requirements:

- authenticated local IPC appropriate for Windows;
- version/protocol handshake;
- allowlisted operations only;
- helper exits when task/session is complete;
- validate all paths and operation types;
- never pass API keys to helper;
- mapped drives may differ between normal and elevated tokens, so use canonical UNC where practical.

If helper complexity threatens MVP schedule, a temporary Windows-only "restart selected scan elevated" mode may be used behind an ADR, but do not silently elevate the entire application.

## 12. Owner enrichment

Pipeline:

1. core enumeration commits record;
2. owner worker obtains owner SID where allowed;
3. update node by ID;
4. resolve unique SID through cached resolver;
5. update aggregates asynchronously.

Do not perform domain lookup for every file.

## 13. Allocated size

Represent `allocated_size` as optional because not every target/filesystem/API combination will provide equivalent semantics.

UI:

- show "Unavailable" rather than substitute logical size silently;
- aggregate known vs unknown state;
- never label estimated allocation as exact.

Implementation must verify Windows API semantics for NTFS, ReFS, sparse/compressed files, and SMB.

## 14. Reparse and link safety

Track:

- reparse flag/tag;
- file identity where available;
- volume identity.

Maintain visited identities for followed directory links.
Default traversal does not follow potentially cyclic external reparse points.

Hard links:

- entries remain visible at each path;
- expose logical entry totals;
- calculate physical/deduplicated interpretation only with reliable identity.

## 15. Duplicate engine

### Phase A: candidates

SQL group by logical size > configurable minimum; ignore singleton sizes.

### Phase B: lightweight fingerprint

Read small blocks from start/end for candidates where useful.

### Phase C: full hash

Use a cryptographic hash (e.g. SHA-256) for remaining candidates.

### Phase D: optional byte verify

High assurance mode only.

Store duplicate run separately:

- scan scopes;
- algorithm/version;
- started/completed;
- failures;
- bytes read.

Network hash concurrency defaults low.

Do not hash directories or inaccessible files.
Revalidate size/mtime before accepting hash if the file may have changed during the run.

## 16. File operations architecture

`FileOperationService` with explicit operation plans.

Types:

- Copy;
- Move;
- Rename;
- ArchiveZip;
- Recycle;
- Quarantine;
- PermanentDelete.

Flow:

1. select items;
2. request preview — items are resolved against the scan databases and duplicate-group membership against the run store; the client sends run and group ids, never counts;
3. validate destination/collisions;
4. show UI confirmation;
5. execute Rust service;
6. emit progress;
7. journal result;
8. mark affected scan nodes stale and offer refresh/re-scan.

On Windows local Shell operations, evaluate `IFileOperation` for copy/move/rename/recycle semantics.

Never use shell command string construction for filesystem operations.

### SMB quarantine

Configurable root, ideally on same share:
`\\server\share\.omnispace-quarantine\YYYY-MM-DD\...`

Requirements:

- preserve relative path;
- collision-safe name;
- journal original destination;
- verify move behavior;
- if unavailable, do not label permanent delete as safe delete.

## 17. Archive ZIP

V1 meaning of "archive":

- create ZIP from explicitly selected files/folders;
- destination chosen by user;
- never delete originals as part of archive creation unless a separate later user operation is requested;
- progress/cancel;
- collision handling;
- preserve timestamps where library supports it.

Move-to-archive-directory remains a normal Move operation, not "Archive".

## 18. Import/export package

Extension: `.omniscan`

Format: ZIP container with fixed paths:

```text
manifest.json
scan.db
summary.json        optional
checksums.json
```

`manifest.json`:

```json
{
  "format": "omniscan",
  "formatVersion": 1,
  "appVersion": "...",
  "scanId": "...",
  "exportedAt": "...",
  "rootDisplayPath": "...",
  "state": "completed",
  "dbSchemaVersion": 1
}
```

Security:

- no absolute archive entries;
- no `..`;
- only expected filenames;
- compressed/uncompressed size ceilings;
- extract to private temp directory;
- validate SQLite header/schema;
- validate checksums;
- atomically install into imports directory;
- imported scans are snapshots; their paths are revalidated per item (FR-904) before any operation.

## 19. AI architecture

React never calls Synthetic directly.

```text
AI panel
  -> invoke/stream request
Rust AI service
  -> build tool registry
  -> call Synthetic
  -> execute read-only query tool(s)
  -> send bounded results
  -> stream grounded answer
```

The AI service has no dependency on `FileOperationService`.

### Suggested read-only tools

- `scan_summary`;
- `scope_summary`;
- `largest_files`;
- `extension_breakdown`;
- `age_breakdown`;
- `owner_breakdown`;
- `search_files`;
- `duplicate_summary`;
- `duplicate_group`;
- `scan_error_summary`;
- `compare_scopes`.

Each tool:

- validates scan/scope;
- has row/byte limits;
- returns typed JSON;
- never accepts raw SQL.

## 20. Frontend architecture

Recommended:

- React;
- TypeScript strict mode;
- Tailwind;
- shadcn/ui primitives;
- TanStack Query for async IPC data;
- TanStack Table + Virtual for large grids;
- lightweight local UI store such as Zustand only for cross-feature ephemeral UI state;
- Recharts for summary charts/treemap unless profiling proves inadequate.

Feature folders own:

- components;
- hooks;
- query keys;
- DTO mappers;
- tests.

Do not mirror entire backend databases in frontend state.

## 21. Events

Examples:

- `scan://progress/{scanId}`;
- `scan://state/{scanId}`;
- `duplicates://progress/{runId}`;
- `operation://progress/{operationId}`;
- `ai://chunk/{requestId}` if a direct stream abstraction is not used.

Event payloads must be versionable and bounded.

## 22. Error model

Backend error DTO:

```text
code
category
message
details?        safe, non-secret
retryable
path?           where appropriate
osCode?
```

Categories:

- validation;
- permission;
- filesystem;
- network;
- database;
- import;
- operation;
- AI/provider;
- internal.

UI maps categories to user-friendly remediation.

## 23. Build architecture

macOS:

- frontend build/lint/test;
- Rust shared-unit tests;
- DB/query tests;
- mock Tauri integration tests.

Windows CI:

- Rust Windows build;
- Win32 unit/integration tests;
- Tauri app build;
- Playwright/smoke tests where feasible;
- MSI/NSIS generation;
- artifact upload.

Do not claim MSI is produced reliably from macOS; Windows CI is authoritative.
