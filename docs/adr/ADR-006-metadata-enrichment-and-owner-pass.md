# ADR-006: Per-file metadata enrichment and the asynchronous owner pass

- Status: accepted (Windows validation pending)
- Date: 2026-08-15
- Phase: 06 (allocated size, reparse/hard-link identity, owner enrichment)

## Context

Phase 05 records what a directory listing yields (`WIN32_FIND_DATAW`): names,
attributes, logical size, timestamps and reparse tags. Administrators need
more (PRD FR-301, FR-304, FR-400, ARCHITECTURE.md §12–§14): how much space
a file really occupies, whether two entries are the same data (hard links),
and who owns it — without lying when a filesystem or API cannot answer.

## Decisions

1. **Handle-based file metadata inside the enumeration workers.**
   For plain files (never directories, never links) and only when the profile
   asks for it, a worker opens the file once with `CreateFileW(FILE_READ_ATTRIBUTES,
share all, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)` and
   calls `GetFileInformationByHandleEx`:
   - `FileStandardInfo` → `AllocationSize` (allocated size) and `NumberOfLinks`;
   - `FileIdInfo` → `VolumeSerialNumber` + 128-bit `FileId` (identity).
     The seam is `DirectoryLister::file_info(path, FileInfoRequest)`; the walker,
     batching and error handling stay platform-neutral and are unit-tested with
     the fake lister. Quick profile passes an empty request and never opens a
     handle. Cost: one open per file for Standard/Admin, inside the same bounded
     worker pool — no extra threads.

2. **Optional means optional.** A failed `file_info` leaves `allocated_size`,
   `file_identity` and `hard_link_count` `None` and records a `scan_errors`
   row (`phase = "metadata"`, Win32 code, node id). Nothing ever substitutes
   the logical size. `FileIdInfo` not being implemented by the volume/redirector
   (`ERROR_INVALID_PARAMETER` / `ERROR_NOT_SUPPORTED` / `ERROR_INVALID_FUNCTION`)
   yields identity `None` without an error row (it is a capability, not a
   failure); everything else is an error.

3. **Explicit "allocated available" flag.** `scan_metadata.allocated_unknown_count`
   is computed at finalize; `allocated_available(meta)` is now
   `allocated_unknown_count == 0` (the previous `allocated_bytes > 0`
   heuristic could not distinguish "not collected" from "all zero").
   `ScopeSummary.allocated_unknown_count` already exposes the per-scope
   count for the UI's "Unavailable (N files)" rendering.

4. **Identity format.** `file_identity` is 24 bytes: volume serial (u64 LE)
   - `FILE_ID_128`. The 64-bit `BY_HANDLE_FILE_INFORMATION` index is not used
     because it is not unique on ReFS.

5. **Hard links: entries stay, physical view is derived.** Every path is a
   row and counts in the entry/logical totals. `HardLinkStats` (in
   `scan_metadata` for the scan, computed per scope by `hard_link_stats()`)
   reports `link_entries`, `unresolved_entries` (multi-link rows without
   identity), and `extra_entries/extra_logical_bytes/extra_allocated_bytes`
   (all-but-first per identity inside the scope). Physical = logical −
   extra, and is only labelled exact when `unresolved_entries == 0`. The
   partial index `idx_nodes_hardlink … WHERE hard_link_count > 1` keeps the
   GROUP BY cheap on trees without links.

6. **Owner enrichment is a second phase over the committed database.**
   After the pipeline finalizes with `Completed`/`CompletedWithErrors` and
   `collect_owner` is set (Admin profile default, custom toggle), the runner
   thread — still holding the scan's worker permits — runs
   `enrichment::enrich_owners`: pages `nodes` by id, fans chunks out to a
   bounded worker pool through a bounded channel, writes `owner_sid` back by
   id in one transaction per page, then resolves each _distinct_ SID once
   through a caching `SidResolver` into the new `owner_names(sid, account,
resolved_at)` table. Progress uses `ScanPhase::Enriching` and
   `ScanProgress.enriched_nodes`. Cancellation stops between chunks;
   `owner_state` is `partial` from the first write until success and
   `complete` afterwards, so a crash cannot claim complete owners.
   Failures are `scan_errors` rows (`phase = "owner"`); unresolved SIDs stay
   visible (`account IS NULL`). `idx_nodes_owner` is dropped before the bulk
   update and rebuilt after.

7. **Owner adapter.** `Win32OwnerEnricher` opens each object with
   `READ_CONTROL | FILE_FLAG_OPEN_REPARSE_POINT` (the link's own owner) and
   calls `GetSecurityInfo(SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION)` +
   `ConvertSidToStringSidW`; `Win32SidResolver` uses
   `ConvertStringSidToSidW` + `LookupAccountSidW` with a process-wide cache
   (`ERROR_NONE_MAPPED` cached as unresolved; transient errors not cached).
   These are the only new `unsafe` lines and live in
   `scan/windows/win32_owner.rs`; the Cargo lint comment and ADR-005 are
   updated accordingly.

8. **Schema migration v2** (`enrichment_owner_names_and_link_stats`) adds the
   metadata columns and `owner_names`. Read-only opens of an older schema now
   fail with `SCAN_DB_SCHEMA_OUTDATED` (read/write opens migrate); recovery
   and import go through read/write first.

9. **Query surface.** `OwnerStat.owner_name` (LEFT JOIN after the GROUP BY),
   `ScopeSummary.hard_links`, `ScanMetadata.{allocated_unknown_count,
owner_state, hard_links}`; TypeScript DTOs mirror them.

## Consequences

- Standard/Admin scans open one handle per file; throughput drops versus
  Quick, which is the documented trade-off of the profile.
- Owner lookups never slow enumeration; a scan without owners becomes
  queryable first and gains owners afterwards.
- ReFS/SMB semantics (allocation on SMB servers, missing `FileIdInfo` on old
  servers, WOF-compressed allocation) are documented in
  `docs/windows-filesystem-semantics.md` and **must be observed on Windows**;
  the fake-adapter tests prove the engine, not the OS.
- **Not complete until Windows CI/manual runs pass** the Phase 06 cases in
  `tests/windows_scanner.rs`: allocated size/identity/link count, hard-link
  fixture (entry + physical), sparse (`fsutil sparse`) and compressed
  (`compact /C`) files, file/dir symlinks (skipped without privilege), owner
  enrichment through the manager with the current user resolved and, when
  `icacls /setowner` is permitted, a second owner.
