# ADR-009: Staged duplicate detection and the per-run results database

- Status: accepted
- Date: 2026-08-16
- Phase: 09 (true duplicate detection engine and UI)

## Context

Phase 00 left `src-tauri/src/duplicates` as a trait and a config struct. The
product requirement is narrow and strict: duplicate detection must be an
explicit, cancellable, local operation that proves equality by content, spans
several scans, reports what it could not read, and never proposes a deletion
(PRD FR-800…FR-805, PR-5; ARCHITECTURE.md §15; UX_SPEC §10;
SECURITY_AND_PRIVACY.md "file contents never leave the machine").

Three things had to be decided before writing the engine: where the results
live, how much of a file gets read, and what "changed underneath us" means.

## Decisions

1. **One SQLite database per run, indexed in the catalog** — `duplicates/{run-id}.db`
   alongside `scans/{scan-id}.db`. A run is cross-scan by definition (FR-802),
   so its groups cannot live in any one scan database; and a run over a 2M-file
   selection produces far too many rows for a catalog that must stay small and
   exportable. The catalog therefore holds a `duplicate_runs` row (state,
   scopes, counters, `db_file`) and the run database holds the staged working
   set plus the confirmed results. Deleting a run is one row and one file.

   This diverges from PRD §9.2, which lists `duplicate_runs`/`duplicate_groups`/
   `duplicate_files` among the _per-scan_ tables. That layout cannot express a
   group whose members come from two scans, so the requirement's intent
   (FR-802) wins over its suggested schema. PRD §9.2 is a suggestion — it is
   left unedited rather than quietly rewritten to match the implementation.

2. **Four stages, and stage B only where it can pay for itself.**
   A — group by logical size in SQL, across every scope, dropping sizes only one
   file has. B — SHA-256 over the first and last `fingerprint_block_bytes` of a
   file, used to _exclude_ only. C — SHA-256 of the whole file. D — optional
   byte-for-byte comparison against the first member of each class.

   Stage B costs a second open per file, so it runs only for size classes with
   more than two members or files of at least 4 MB
   (`DuplicateRunConfig::fingerprint_worthwhile`). For two small files a full
   hash is cheaper than sampling them twice. The digest is seeded with the file
   size, so a short file can never collide with the head of a longer one.

   Only stage C (and D) may confirm. A shared fingerprint proves nothing.

3. **Revalidate around every read, against what the scan recorded.**
   Before opening, the file must still have the size and modification time the
   scan indexed; after the digest, the size and mtime must be unchanged since
   the pre-read `stat`. Either mismatch is recorded as a `changed` failure and
   the candidate leaves the run. This is the mechanism behind invariant 12
   ("revalidate filesystem objects before destructive mutation") one phase
   early: a group built on stale metadata is exactly what a later file
   operation must not act on.

4. **Failures are results.** `inaccessible`, `missing`, `changed`, `readError`
   and `verifyMismatch` are stored with the OS error code and surfaced in the
   UI as "skipped candidates", and a run that has any finishes as
   `completedWithErrors`. A file nobody could read is not a file without
   duplicates, and the UI must not imply otherwise (invariant 13).

5. **Hash workers are budgeted separately from scan workers, and one run at a
   time.** `DuplicateResourceConfig` (catalog key `duplicates.resources`) carries
   `local_hash_workers` and `network_hash_workers`; a run touching any UNC or
   mapped scope is throttled to the network budget for all of its scopes
   (PR-5). Reads run on a fixed pool of scoped threads per batch — no unbounded
   spawning, and the batch size bounds memory. `MAX_ACTIVE_RUNS = 1`: content
   hashing saturates a disk long before a CPU, so a second concurrent run would
   only make both slower.

6. **Recoverable bytes count distinct physical files.** Members that share a
   `file_identity` (namespaced by volume) are hard links to the same bytes;
   removing one frees nothing. `redundant_bytes` is therefore
   `size * (distinct identities - 1)`, not `size * (members - 1)`. Where the
   scan collected no identity, each member counts as its own file.

7. **The engine reports, it does not recommend.** No command ranks members, no
   member is preselected, and the UI says "recoverable" rather than
   "reclaimable" or "safe to delete" (FR-805, UX_SPEC §10). Acting on a group
   is the file-operations phase, through its own preview and confirmation flow.

## Consequences

- A third database kind exists (catalog, per scan, per run). The layout stays
  legible because a run database is created, written and deleted as a unit, and
  `AppDirs::duplicate_run_db` validates the id the same way scan ids are
  validated, so an id from an imported package cannot escape `duplicates/`.
- Import/export (Phase 11) must decide whether `.omniscan` carries duplicate
  runs. Nothing here depends on that; a run references scans by id and keeps
  its own copy of the scope display paths so it still reads correctly after one
  of the scans is deleted.
- The Settings screen already exposes local/network hash workers in
  `AppSettings.performance`, but the Rust `get_app_settings`/`update_app_settings`
  commands do not exist yet. Until they land, the engine reads
  `duplicates.resources` from the catalog and the Settings values are mock-only;
  wiring the two together belongs to the settings phase.
- `sha2` is the only new Rust dependency (RustCrypto, pure Rust, no C toolchain
  requirement on Windows). Using it for the fingerprint as well avoids a second
  hashing dependency.
- Stage D doubles the bytes read. It is off by default and labelled as high
  assurance in the UI.

## Verification

`src-tauri/tests/duplicate_engine.rs` builds a real temporary tree — exact
duplicates, a same-size pair differing in one byte, a file rewritten after the
scan indexed it, an unreadable candidate, and a copy in a second root — indexes
it through the production `ScanWriter`, and asserts that exactly one group of
three forms across the two roots, that the byte math is
`size * (members - 1)`, and that the two broken candidates appear as failures
rather than disappearing (PRD AT-07).

Windows path handling (`\\?\`, UNC) is exercised only by the `internal_path_for`
unit tests; the engine has not run against a real Windows volume or SMB share.
