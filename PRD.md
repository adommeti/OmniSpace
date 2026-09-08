# OmniSpace AI — Product Requirements Document

**Version:** 2.0  
**Status:** Implementation baseline  
**Primary platform:** Windows 10/11 and supported Windows Server desktop sessions  
**Application architecture:** Tauri 2 + Rust + React/TypeScript  
**License intent:** Open source  
**Primary users:** Windows power users and infrastructure/storage administrators

---

## 1. Product vision

OmniSpace AI is a modern Windows storage intelligence application that combines fast storage scanning, TreeSize-class interactive analysis, owner and staleness analytics, true duplicate detection, safe file operations, portable scan snapshots, and a read-only AI analyst.

The application must answer both visual and conversational questions such as:

- What consumes the most allocated space under this share?
- Which folders contain the most data untouched for more than one year?
- Which users own the most stale data?
- Which extensions account for most growth or capacity?
- What are the top 100 largest files below the selected folder?
- Where are the confirmed duplicate files, and how much space is redundant?
- Summarize the storage profile of `\\fileserver01\engineering`.
- Explain this scan to an administrator in plain English.

OmniSpace must remain deterministic for filesystem state and operations. AI may explain and query indexed facts but must not mutate files in V1.

---

## 2. Product principles

1. **Windows correctness before cross-platform purity.** The product UI may be developed on macOS, but filesystem semantics must be designed for Windows.
2. **Index, do not materialize.** Never send or retain the entire filesystem tree in React memory.
3. **Responsive at millions of objects.** UI operations must query paged/aggregated data.
4. **Permission truthful.** Report what the current/elevated identity could enumerate; never imply inaccessible data was scanned.
5. **Allocated and logical size are separate concepts.**
6. **File operations are explicit, reviewable, and journaled.**
7. **AI is read-only in V1.**
8. **File contents never leave the machine.**
9. **Duplicate hashing is opt-in and local.**
10. **Import files are untrusted input.**
11. **A scan must be useful while it is still running.**
12. **Cancellation and partial failure are normal states, not exceptional states.**

---

## 3. Goals

### 3.1 V1 goals

- Scan local Windows volumes, removable drives, mapped drives, and UNC/SMB paths.
- Support multiple simultaneous scans.
- Support normal-user and administrator/elevated scanning.
- Index at least 2 million filesystem objects per scan.
- Support expected workstation scans around 2–3 TB.
- Remain usable for SMB targets up to approximately 20 TB, subject to network throughput and server behavior.
- Provide tree, treemap, table, owner, age, extension, size, and duplicate views.
- Support true content-based duplicate verification.
- Support logical size and allocated size.
- Support owner SID/name enrichment.
- Support file operations: copy, move, rename, archive, Recycle Bin where supported, safe network quarantine where configured, and permanent delete.
- Export and import complete scan snapshots.
- Export report data to CSV and XLSX.
- Integrate Synthetic's OpenAI-compatible API for read-only analysis.
- Provide a polished responsive Windows desktop experience across common desktop sizes.
- Build installable Windows artifacts without requiring Node.js, Rust, Java, or .NET runtimes on the target machine.

### 3.2 Success criteria

A successful V1 allows an infrastructure administrator to:

1. Add `C:\`, `Z:\`, and `\\server\share` as scan locations.
2. Run two or more scans concurrently.
3. Navigate results before the scan completes.
4. identify the largest folders/files and allocated-space consumers.
5. filter data by owner, extension, age, path, size, and object type.
6. identify stale data by configurable time thresholds.
7. verify true duplicates without hashing unrelated files.
8. safely move/copy/rename/archive/delete selected items.
9. export a scan, close the application, re-import it, and reproduce the same analysis.
10. ask AI questions whose answers are grounded in deterministic query results.

---

## 4. Non-goals for V1

- OneDrive, SharePoint, S3, Azure Blob, Google Drive, or other cloud crawlers.
- autonomous cleanup agents.
- AI-initiated file modifications.
- distributed agents scanning remote hosts.
- enterprise SaaS management plane.
- scheduled unattended scans.
- full ACL/ACE analysis beyond owner identity.
- NTFS MFT/USN-journal accelerated scanning.
- storage forecasting from months of snapshots.
- antivirus or malware analysis.
- file-content semantic search.
- commercial licensing/activation.
- mobile/tablet application.

---

## 5. Personas

### 5.1 Infrastructure administrator

Needs:

- UNC scanning;
- owner visibility;
- stale data analysis;
- duplicate detection;
- access-denied reporting;
- operations on large batches;
- scan portability;
- strong audit trail.

### 5.2 Windows power user

Needs:

- visually understandable disk usage;
- largest-file discovery;
- extension and age analysis;
- duplicate detection;
- safe local cleanup;
- fast, modern UX.

---

## 6. Supported storage and path behavior

### Required

- NTFS local volumes.
- ReFS local volumes through supported Win32 enumeration/metadata APIs.
- FAT/exFAT/removable storage where metadata is available.
- mapped drive letters.
- UNC shares such as `\\server\share`.
- extended-length local and UNC paths.
- Unicode paths.
- inaccessible folders and partial scans.

### Path requirements

- Preserve original display path.
- Maintain a normalized internal Windows path representation.
- Never use naive string concatenation for Windows paths.
- Support `\\?\` and `\\?\UNC\` internal extended paths where needed.
- Do not assume MAX_PATH 260.
- Do not silently normalize case in a manner that loses original names.

---

## 7. Primary user journeys

### 7.1 First launch / add location

1. Home displays empty-state call to action: **Add location**.
2. Dialog offers:
   - detected local volumes;
   - removable volumes;
   - mapped drives;
   - manual UNC path.
3. User selects one or more locations.
4. User chooses scan profile:
   - Quick metadata;
   - Standard;
   - Administrator/owner enrichment;
   - Custom.
5. User starts scans.
6. Each scan becomes a card/tab with independent progress.

### 7.2 Open previous scan

1. User chooses **Import Scan**.
2. Selects `.omniscan`.
3. Application validates package/schema/checksum.
4. Imports or opens a local immutable copy.
5. Scan appears in recent scans and is marked **Imported / Offline Snapshot**.
6. File operations are available; each selected path is revalidated against the live filesystem under FR-904 at operation time, and anything missing, changed or replaced is excluded and reported.

### 7.3 Export scan

1. User opens a scan.
2. Selects **Export Scan**.
3. Application creates a versioned `.omniscan` package containing the scan database and manifest.
4. Export may optionally omit operation history and AI conversation.
5. Export does not contain file contents.

### 7.4 Analyze stale storage

1. Open scan.
2. Choose Analyze > Age.
3. Select threshold, e.g. modified >365 days ago.
4. View capacity, file count, owner distribution, extensions, and folders.
5. Drill into matching files.

### 7.5 Detect duplicates

1. Choose Duplicates.
2. Select one or more scan roots.
3. Choose scope/exclusions.
4. Run staged duplicate analysis.
5. View confirmed duplicate groups and redundant bytes.
6. User may select files and invoke manual file operations.

### 7.6 Ask AI

1. Open AI panel.
2. Ask: "Which users own the most stale data older than 2 years?"
3. Rust AI service selects deterministic read-only query tools.
4. Tool returns bounded records/aggregates.
5. AI explains the result and cites scan/folder context in the UI.
6. No mutation command exists in the AI tool registry.

---

## 8. Functional requirements

## FR-100 Location management

### FR-101 Add locations

Support:

- local fixed drive;
- removable drive;
- mapped drive;
- manual UNC path.

### FR-102 Validate location

Display:

- reachable/unreachable;
- path type;
- filesystem when discoverable;
- capacity/free space where discoverable;
- current access state.

Do not require an up-front recursive permissions check.

### FR-103 Saved locations

Allow:

- friendly display name;
- pinned/favorite locations;
- default scan profile;
- default exclusions;
- remove from recent list.

Never persist network credentials.

---

## FR-200 Scan orchestration

### FR-201 Concurrent scans

- Multiple scans may run simultaneously.
- Each scan has an independent cancellation token, database, worker budget, progress state, and error stream.
- Global concurrency limits prevent resource starvation.

### FR-202 Lifecycle

States:

- queued;
- initializing;
- scanning;
- enriching;
- finalizing;
- completed;
- completed_with_errors;
- paused where supported;
- cancelling;
- cancelled;
- failed;
- imported.

### FR-203 Progressive availability

- Persist batches continuously.
- UI may query completed portions while scanning.
- Aggregate values may be marked provisional until finalization.

### FR-204 Cancellation

- Cancellation must stop new work promptly.
- Flush committed batches.
- Mark the scan cancelled and retain partial results unless user discards them.

### FR-205 Scan profiles

At minimum:

- **Quick:** enumeration + basic size/timestamps.
- **Standard:** Quick + allocated size + reparse/file identity metadata.
- **Admin:** Standard + owner SID enrichment.
- **Custom:** granular toggles.

---

## FR-300 Windows filesystem scanner

### FR-301 Metadata

For each filesystem object where available:

- stable internal node ID;
- parent ID;
- original name;
- full path;
- object type;
- extension;
- logical size;
- allocated size;
- creation time;
- last-write time;
- attributes;
- reparse-point flag/tag;
- volume identity;
- file identity;
- hard-link count where available;
- owner SID when enrichment enabled;
- scan/error status.

### FR-302 Directory aggregation

Compute recursively:

- logical size;
- allocated size;
- file count;
- folder count;
- age buckets;
- extension rollups;
- owner rollups.

### FR-303 Reparse points

Default:

- detect;
- display;
- do not recursively follow unknown reparse points;
- prevent cycles;
- clearly mark junction/symlink/mount-point behavior.

Custom profiles may permit explicit following policies.

### FR-304 Hard links

- detect when stable file identity/link count is available;
- expose logical file entries;
- provide a non-double-counted physical-capacity interpretation where feasible;
- never delete multiple names automatically based solely on hard-link inference.

### FR-305 Errors

Record per-path errors:

- access denied;
- path not found;
- sharing violation;
- network unavailable;
- invalid/reparse problem;
- metadata unavailable;
- other Win32 error code/message.

Do not fail the entire scan for isolated errors.

---

## FR-400 Owner enrichment

### FR-401 Owner SID

Owner collection is enabled by default for Admin profile and optional elsewhere.

### FR-402 Asynchronous enrichment

Owner retrieval must not serialize the core enumeration loop.

### FR-403 SID resolution cache

- store SID string;
- resolve SID to `DOMAIN\name`;
- cache unique mappings;
- allow unresolved/deleted SID display.

### FR-404 Owner analytics

For any selected folder:

- top owners by logical/allocated size;
- top owners by file count;
- stale size by owner;
- filter by owner.

---

## FR-500 Age and staleness analytics

Default modification-age buckets:

- <30 days;
- 30–90 days;
- 90–365 days;
- 1–2 years;
- > 2 years.

User can choose custom threshold.

Display for each bucket:

- logical size;
- allocated size;
- file count;
- percentage of selected scope.

Stale analytics support:

- folder;
- owner;
- extension;
- largest stale files.

Modification time is the default staleness field. Creation time is separately filterable but must not be mislabeled as last-access time.

---

## FR-600 Search and filtering

Support composable filters:

- path contains/starts with;
- filename;
- extension;
- object type;
- logical size;
- allocated size;
- modified before/after;
- created before/after;
- owner;
- error/access state;
- duplicate status.

Support:

- AND composition in V1;
- saved filters;
- clear-all;
- results count and capacity total;
- server-side/database pagination and sorting.

Do not load the complete result set into React.

---

## FR-700 Visual analysis

### FR-701 Summary cards

- total logical size;
- total allocated size;
- files;
- folders;
- scan errors;
- selected scope.

### FR-702 Directory tree

- lazy-loaded;
- expandable;
- displays size and optional percent bars;
- supports logical/allocated toggle;
- supports keyboard navigation.

### FR-703 Treemap

- proportional to selected size mode;
- interactive drill-down;
- tooltip with path/size/count;
- bounded node count with aggregation into "Other".

### FR-704 Extension analysis

- top extensions by size;
- count;
- percentage;
- drill-through.

### FR-705 Age analysis

- bucket chart;
- threshold controls;
- drill-through.

### FR-706 Owner analysis

- owner capacity chart/table;
- stale-data ranking;
- drill-through.

### FR-707 Files grid

Virtualized or paged table:

- name;
- path;
- logical size;
- allocated size;
- extension/type;
- modified;
- created;
- owner;
- duplicate indicator;
- status.

---

## FR-800 Duplicate detection

### FR-801 Explicit operation

Duplicate detection never runs automatically during base scanning.

### FR-802 Cross-root scope

User may select one or more scans/roots.

### FR-803 Staged algorithm

1. candidate grouping by logical size;
2. optional lightweight fingerprint;
3. full cryptographic hash for remaining candidates;
4. optional byte-for-byte verification for high-assurance mode.

Never call files duplicates solely because size/name match.

### FR-804 Hashing

- local-only file reads;
- configurable worker count;
- network-aware throttling;
- progress and bytes-read counters;
- cancellation support;
- failed hashes recorded.

### FR-805 Results

For each group:

- confirmed members;
- file size;
- group total bytes;
- potential redundant bytes;
- paths;
- owners;
- modified timestamps.

No automatic duplicate deletion recommendation is required in V1.

---

## FR-900 File operations

### FR-901 Supported operations

- open/reveal in Explorer;
- copy;
- move;
- rename;
- archive to ZIP;
- send to Recycle Bin where supported;
- move to configured SMB quarantine when supported;
- permanent delete.

### FR-902 Explicit user action

File operations originate only from user interaction in V1.

### FR-903 Preview

Batch operations show:

- item count;
- total logical size;
- source scope;
- destination;
- collisions;
- network/permanent-delete warnings.

### FR-904 Revalidation

Immediately before destructive mutation, revalidate target existence and key metadata/file identity where available. Changed items are excluded or require explicit renewed confirmation.

### FR-905 SMB safety

Do not imply network deletion is recoverable.

- Recycle Bin option shown only when the operation path is known to support it.
- Prefer same-share OmniSpace quarantine when configured and writable.
- Permanent delete must be visually distinct and require explicit confirmation.

### FR-906 Journal

Persist:

- operation type;
- timestamp;
- source;
- destination;
- success/failure;
- error;
- initiating UI action;
- affected scan ID.

Never log secrets.

---

## FR-1000 Import, export, and reports

### FR-1001 Full scan export

Native extension: `.omniscan`.

Package contains:

- `manifest.json`;
- scan SQLite database;
- optional thumbnail/summary metadata;
- package checksum metadata;
- schema/application version.

Must not contain source file contents.

### FR-1002 Import validation

- reject unsupported schema versions cleanly;
- defend against path traversal/zip-slip;
- enforce reasonable archive limits;
- validate package manifest and database;
- never overwrite application config/secrets;
- mark the imported scan as a snapshot; its items are revalidated individually against the live filesystem under FR-904 immediately before any operation touches them, and items that cannot be revalidated are excluded.

### FR-1003 CSV export

Export current filtered table or chosen analysis dataset.

### FR-1004 XLSX export

Export selected analysis/report with typed numeric/date columns and human-readable headers.

### FR-1005 Export scope

Exports must clearly indicate:

- scan root;
- scan time;
- partial/completed state;
- size mode;
- active filters.

---

## FR-1100 AI analyst

### FR-1101 Provider

Synthetic API via Rust backend.

Default base URL must be configurable and derived from current official Synthetic OpenAI-compatible API documentation; do not hard-code model IDs that are expected to rotate.

### FR-1102 Secret handling

- API key never enters frontend persistence.
- never store in localStorage/sessionStorage.
- use a secure Rust-side store such as Tauri Stronghold or OS-protected equivalent.
- frontend receives only `configured: true/false`.

### FR-1103 Model discovery

Query provider model endpoint and cache display list.
Support `syn:` aliases and exact model IDs.

### FR-1104 Read-only AI tool registry

Allowed tool categories:

- scan summaries;
- folder summaries;
- largest files;
- extension breakdown;
- age/stale breakdown;
- owner breakdown;
- search/filter queries;
- duplicate summaries/groups;
- scan-error summaries;
- compare selected folders/scans.

Prohibited:

- delete;
- recycle;
- move;
- copy;
- rename;
- archive;
- execute shell/PowerShell;
- change ACLs;
- start elevation.

### FR-1105 Context privacy

Default V1 permits full filenames and paths to be sent when AI is enabled, as requested by product owner.

Required controls:

- first-use disclosure;
- global AI off switch;
- per-request "metadata being shared" indicator;
- never send file contents;
- never send API key as model content;
- redact operation logs containing credentials if any are ever added.

### FR-1106 Grounding

AI responses must be derived from tool output.
The system prompt must instruct the model to:

- distinguish fact from inference;
- state scan time/root;
- mention partial/incomplete scan status;
- never claim access to unindexed content;
- never imply that a recommendation was executed.

### FR-1107 Streaming

Support streamed responses to the UI when provider/client supports it.

---

## FR-1200 Responsive modern UI

### FR-1201 Technology baseline

- React + TypeScript;
- Tailwind CSS;
- shadcn/ui-style accessible primitives;
- Lucide-style iconography;
- TanStack Table + virtualization or equivalent;
- Recharts or equivalent for charts.

Exact package versions are chosen from latest compatible stable releases during implementation.

### FR-1202 Visual character

- restrained professional admin-tool aesthetic;
- light and dark themes;
- high information density without looking legacy;
- subtle borders/elevation;
- strong typography hierarchy;
- no excessive gradients or novelty animation;
- charts reuse semantic design tokens;
- all destructive actions use consistent warning semantics.

### FR-1203 Desktop responsiveness

Must work at:

- 1024×768;
- 1366×768;
- 1440×900;
- 1920×1080;
- 2560×1440;
- high-DPI/4K scaling.

Behavior:

- large widths: tree + content + optional AI panel;
- medium widths: tree collapsible, AI as drawer;
- narrow desktop widths: single primary content pane, navigation/tree become drawers;
- tables use column priority and horizontal overflow rather than unreadable compression.

### FR-1204 Accessibility

Target WCAG 2.2 AA principles where applicable:

- keyboard navigation;
- visible focus;
- sufficient contrast;
- labels for icon-only controls;
- reduced-motion respect;
- screen-reader accessible progress/status;
- no color-only status encoding.

---

## FR-1300 Settings

Sections:

- Appearance;
- Scan defaults;
- Performance;
- Exclusions;
- File operations;
- SMB quarantine;
- AI provider;
- Privacy;
- Diagnostics.

Performance options:

- global scan concurrency;
- per-scan metadata workers;
- owner workers;
- local hash workers;
- network hash workers;
- low/balanced/maximum presets.

---

## FR-1400 Diagnostics

Provide:

- application version;
- Tauri/Rust/frontend versions;
- OS version/architecture;
- scan logs;
- errors by path/code;
- exportable diagnostic bundle that excludes API keys and file contents.

---

## 9. Data and persistence requirements

### 9.1 Database strategy

- `catalog.db` for scan catalog, preferences metadata, package references, and recent items.
- separate SQLite database per scan to isolate write contention and simplify import/export.
- WAL mode where appropriate.
- parameterized SQL only.
- schema migrations are versioned and tested.

### 9.2 Suggested scan database tables

- `scan_metadata`;
- `nodes`;
- `directory_stats`;
- `age_stats`;
- `extension_stats`;
- `owner_stats`;
- `sid_cache`;
- `duplicate_runs`;
- `duplicate_groups`;
- `duplicate_files`;
- `scan_errors`;
- `operation_refs`.

### 9.3 Retention

User controls scan retention. Deleting a stored scan removes its local scan DB only; it never affects source files.

---

## 10. Performance requirements

### PR-1 Object scale

Target: at least 2,000,000 indexed objects in one scan.

### PR-2 Memory

Target less than approximately 500 MB application working set for a 2-million-object metadata scan under the standard benchmark, excluding OS filesystem cache and acknowledging WebView2 variability.

Hard rule: memory growth must be bounded by batch/window sizes rather than proportional retention of all nodes in Rust or React.

### PR-3 UI

- navigation/filter actions should normally acknowledge within 100 ms;
- indexed queries should target sub-second response for common aggregates;
- no main-thread freezes longer than one animation frame for routine UI work;
- tables must never render millions of DOM rows.

### PR-4 Scan pipeline

- batch database writes;
- bounded channels;
- adaptive worker limits;
- no unbounded task spawning;
- graceful backpressure.

### PR-5 Network friendliness

Duplicate hashing and expensive SMB metadata operations must have separate concurrency limits.

---

## 11. Security requirements

- Least-privilege default application process.
- Elevation only for explicitly requested privileged scan/operation scopes.
- Frontend must not expose arbitrary filesystem or shell primitives.
- Tauri capabilities/permissions must be narrow and explicit.
- No generic `execute(command)` IPC.
- No arbitrary SQL IPC.
- All paths validated and represented as opaque filesystem inputs rather than interpolated command strings.
- Imported `.omniscan` treated as malicious input.
- Permanent-delete confirmations cannot be suppressed globally in V1.
- AI cannot invoke mutation or elevation.
- API key stored in secure backend storage.
- Logs exclude secrets.

See `SECURITY_AND_PRIVACY.md`.

---

## 12. Reliability requirements

- Crash-safe batch commits.
- Scan resumes are desirable but not mandatory for V1; cancelled partial scans must remain inspectable.
- SMB disconnect transitions scan to recoverable/partial failure rather than corrupting database.
- Application restart must discover incomplete local scan DBs and label them safely.
- Import/export is atomic: write temp then rename on success.
- Operations journal records partial batch success accurately.

---

## 13. Packaging and development requirements

### Development

Primary day-to-day development may occur on macOS for:

- frontend;
- shared Rust domain logic;
- SQLite/query engine;
- AI client abstractions;
- mocked scanner;
- unit/integration tests.

### Windows validation

Required for:

- Win32 scanner;
- mapped-drive/elevation behavior;
- UNC/SMB integration;
- owner SID resolution;
- allocated-size semantics;
- reparse/hard-link behavior;
- Shell file operations;
- long paths;
- WebView2 behavior;
- installers.

### Distribution

Produce:

- `.msi`;
- NSIS setup `.exe`;
- portable application artifact if technically safe and supportable.

Target machines must not require Node.js or Rust. WebView2 is an application runtime dependency and installer strategy must handle its availability.

---

## 14. Acceptance test scenarios

### AT-01 Local scan

Given a generated tree with known sizes, hard links, reparse points, long paths, denied folders and Unicode names, totals and errors match expected values.

### AT-02 UNC scan

Scan `\\server\share` with 100k+ test objects, temporary disconnect, access-denied subtree, and recovery/partial completion.

### AT-03 Concurrent scans

Run three scans. Cancelling one does not cancel or corrupt the others.

### AT-04 UI scale

Load a 2-million-row scan DB fixture. Expand tree, filter, sort and paginate without loading all rows to JavaScript.

### AT-05 Allocated vs logical

Fixture includes sparse/compressed files where available. UI clearly shows different totals.

### AT-06 Owner

Known SID owners aggregate correctly; unresolved SID remains visible rather than dropped.

### AT-07 Duplicate pipeline

Same-size nonduplicates are rejected; exact duplicates form confirmed groups; cancelled hashes leave recoverable state.

### AT-08 Import/export

Export a completed scan, delete its local app copy, import the exported package, re-run duplicates, and reproduce summary, filters and duplicate results.

### AT-09 Malicious import

Reject path traversal archive entries and malformed manifest/DB.

### AT-10 Operations

Copy/move/rename/archive/recycle/permanent-delete batches correctly handle changed files and collisions.

### AT-11 AI grounding

Ask for stale owners. AI calls read-only query function and answer matches deterministic test fixture. Mutation requests are refused by tool registry.

### AT-12 Responsive UI

Exercise key workflows at 1024×768, 1366×768, 1920×1080, and 2560×1440 with no inaccessible primary actions.

---

## 15. Delivery phases

### Milestone 0 — foundation

Architecture, types, mock data, CI, design tokens.

### Milestone 1 — responsive shell

Home, add-location flow, scans workspace, responsive navigation, mock scan UI.

### Milestone 2 — index/query core

SQLite schema, repositories, scan-domain events, pagination/aggregation.

### Milestone 3 — Windows scanning

Local/UNC enumeration, long paths, metadata, progress, cancellation, errors.

### Milestone 4 — analytics

Tree, grid, treemap, extension, age, owner.

### Milestone 5 — duplicates

Staged hashing and duplicate views.

### Milestone 6 — file operations

Copy/move/rename/archive/recycle/quarantine/permanent delete.

### Milestone 7 — import/export

`.omniscan`, CSV, XLSX.

### Milestone 8 — AI

Secure settings, model discovery, read-only tools, streaming chat.

### Milestone 9 — hardening

Performance, security, accessibility, Windows installers, release documentation.

---

## 16. Deferred roadmap

- NTFS MFT accelerated scanner;
- USN Journal incremental refresh;
- scheduled scans;
- scan-to-scan growth history;
- full ACL analytics;
- scripted/CLI mode;
- duplicate hard-link replacement;
- richer archive formats;
- policy-based cleanup workflows;
- optional local LLM provider.

---

## 17. Verified platform constraints / implementation references

Implementation must re-check current official documentation before coding platform-specific behavior.

- Claude Code persistent project instructions: Anthropic Claude Code documentation for `CLAUDE.md`.
- Tauri 2 Windows installers and WebView2: official Tauri documentation.
- Tauri capabilities/permissions: official Tauri security documentation.
- Windows long paths: Microsoft Learn, Maximum Path Length Limitation.
- Windows file operations: Microsoft Learn, `IFileOperation`.
- Windows security/owner APIs: Microsoft Learn authorization APIs.
- Synthetic API/model discovery: official Synthetic developer documentation.

Do not use this PRD as a substitute for checking current function signatures and crate APIs.
