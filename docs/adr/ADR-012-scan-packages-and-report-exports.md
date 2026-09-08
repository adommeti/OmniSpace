# ADR-012: `.omniscan` packages, hostile-import validation, and report exports

- Status: accepted
- Date: 2026-08-16
- Phase: 11 (scan import/export, CSV, XLSX)

## Context

Phase 00 reserved almost everything this phase needs and implemented none of
it: `src-tauri/src/import_export/mod.rs` held a manifest DTO, a four-name entry
allowlist and one unit test, and nothing called it. `AppDirs::imports_dir()`,
the `recent_imports` catalog table, `ScanSource::Imported` and
`ErrorCategory::Import` were all defined and unused.

The requirements are unusually prescriptive about the container
(ARCHITECTURE.md §18 fixes the entry names and the manifest fields) and
unusually vague about the numbers (SECURITY_AND_PRIVACY.md §8 says "cap file
count", "cap uncompressed size", "defend against compression bombs" without
giving a single figure). PRD FR-1001…FR-1005, TEST_STRATEGY.md §7 and
CLAUDE.md invariant 10 all restate the same posture: a `.omniscan` file is
hostile input.

Six decisions had to be made before writing any of it.

## Decisions

1. **The container is exactly what ARCHITECTURE.md §18 specifies, and the
   allowlist did not change.** Four entry names, `formatVersion` 1, the
   manifest field set as documented. `is_allowed_entry` — written in Phase 00
   and never called — is now the single gate every entry passes through.

   The temptation was to widen the allowlist to carry duplicate-run data,
   because AT-08 asked the round trip to reproduce duplicate metadata
   directly (it now asks for a re-run instead — see the 2026-08-30 revision
   below). Duplicate runs are cross-scan by construction (ADR-009): they live in
   `catalog.db` plus a per-run database under `duplicates/`, and a package
   scoped to one scan cannot carry one faithfully. Widening a security-critical
   allowlist to chase an acceptance-test phrase is the wrong order of
   operations, so the format is unchanged and the gap is recorded in "Known
   gaps" below for a product decision rather than closed silently.

2. **Imported scans install into `scans/`, not `imports/`.** ARCHITECTURE.md
   §18 says "atomically install into imports directory", and that is not
   implementable as written: the catalog's `db_file` column is _written_ by
   every producer and _read_ by nobody. `scan/recovery.rs`, `scan/orchestrator.rs`,
   `operations/plan.rs`, `query/sqlite.rs` and `duplicates/engine.rs` all
   recompute the location as `dirs.scan_db(&scan_id)` → `scans/<id>.db`. A
   database installed under `imports/` would import successfully and then be
   invisible to every reader in the application.

   The alternative — teaching all five call sites to honour `db_file` — is a
   cross-cutting refactor of shipped, working code, which CLAUDE.md's workflow
   rules put out of scope for this phase. So `imports/` becomes the staging and
   provenance area (extraction happens in `imports/.staging/<token>/`, and
   `recent_imports` records the source package), while the validated database
   is installed where the application can actually find it. This is a
   deliberate, documented deviation from §18's wording that preserves §18's
   intent.

3. **An imported scan gets a freshly minted local id.** `manifest.scanId` is
   attacker-controlled and may collide with a scan already on this machine.
   It is retained as provenance only; the installed scan is keyed by a new
   opaque id. `AppDirs::scan_db` already validates ids, so this is
   defence in depth rather than the only barrier — but it also removes the
   "import overwrites an existing scan" failure mode entirely, which
   validation alone would not.

4. **Ceilings are enforced by counting bytes as they are decompressed, never
   by trusting the archive.** A ZIP central directory states the uncompressed
   size of each entry; a hostile archive states whatever it likes. Every entry
   is streamed through a capped reader that aborts the moment the running total
   passes its ceiling, which makes the zip-bomb defence and the
   uncompressed-size cap the same mechanism rather than two.

   The specifications give no figures, so these are chosen here and are the
   project's numbers, not the documents':

   | Limit                             | Value       | Reason                                                                                                                |
   | --------------------------------- | ----------- | --------------------------------------------------------------------------------------------------------------------- |
   | Entries in the archive            | 16          | The allowlist permits 4; the margin only exists so the failure is "too many entries", not a confusing name rejection. |
   | Duplicate entry names             | rejected    | TEST_STRATEGY.md §7 "duplicate manifest".                                                                             |
   | Compressed package                | 4 GiB       | Above any plausible real export, below `u32` cliffs.                                                                  |
   | Total uncompressed                | 32 GiB      | A multi-million-node scan database is plausibly several GiB.                                                          |
   | `manifest.json`, `checksums.json` | 64 KiB each | Both are small, fixed-shape documents.                                                                                |
   | `summary.json`                    | 4 MiB       | Bounded aggregate data.                                                                                               |

5. **Schema validation reuses `ScanDb::open_read_only` rather than
   reimplementing it.** That function already opens read-only, refuses a
   database newer than this build, refuses a missing or outdated schema, and
   — per ADR-003 — verifies the core objects are real tables, so a view named
   `nodes` is rejected. That last check exists precisely because imports are
   hostile, and this is the phase that finally exercises it. Validation runs
   against the staged copy in the private temp directory, before anything is
   installed.

6. **CSV neutralises formula markers; XLSX does not need to.** In a real
   `.xlsx`, cell type is explicit in the XML, and `rust_xlsxwriter` models a
   formula as a distinct opaque `Formula` type reachable only through
   `write_formula*`. A filename handed to `write_string` is a string cell no
   matter what character it starts with, so the injection vector is closed
   structurally and numbers stay numbers (FR-1004).

   CSV has no type metadata, so the same filename is a live formula the moment
   a spreadsheet opens it. Untrusted string cells — names, paths, owners, error
   messages — are prefixed with `'` when they begin with `=`, `+`, `-`, `@`,
   tab or carriage return. SECURITY_AND_PRIVACY.md §9 says "where appropriate"
   and names no character set; this is the OWASP set, chosen here.

   Filenames and paths are untrusted data in both formats, per CLAUDE.md's AI
   and import rules — the difference is only in what the format does with them.

7. **Native file dialogs are called from Rust and never exposed to the
   webview.** `tauri-plugin-dialog` is registered in the builder, and
   `capabilities/default.json` stays at `core:default` with no `dialog:*` or
   `fs:*` permission. Tauri 2 capabilities gate the webview→backend IPC
   boundary; a Rust-side `app.dialog()` call is plain state access that never
   touches the ACL. So the frontend can ask _us_ to open a picker but cannot
   reach the plugin's own `open`/`save` commands, and no filesystem path is
   ever chosen by the webview. The frontend never supplies a destination path
   at all: it names a scan and a format, and the backend returns where it
   wrote. The npm guest binding is deliberately not installed, because nothing
   in the frontend may call the plugin directly.

8. **Exports stream from the query service in bounded pages.** Invariant 4
   forbids materialising a scan's rows in React, and the same reasoning applies
   in Rust: a report export pages through the existing query layer and writes
   each page out before fetching the next. The frontend sends the same
   `NodeFilter`/`SortSpec` it already sends to `search_nodes`, so an exported
   "current view" is the current view by construction rather than by a second
   implementation of the filter semantics.

9. **Every export writes to a temporary file in the destination directory and
   renames on success** (PRD.md §12: "Import/export is atomic: write temp then
   rename on success"). A cancelled or failed export leaves no partial
   `.omniscan`, `.csv` or `.xlsx` at the path the user chose. The same
   discipline covers install-on-import.

## Consequences

`rust_xlsxwriter` is a new dependency. It was chosen because it is pure Rust in
its default configuration — its only C path is the non-default `zlib` feature,
which this project does not enable — so it adds no build-time C toolchain
requirement to the Windows CI job, and because it can write typed numeric and
date cells from integer epochs without pulling in `chrono`. Its MSRV is 1.88,
above this crate's declared `rust-version = "1.85"`, so that floor is raised to
1.88. The pinned toolchain (1.97.1, ADR-011) already satisfies it, and the
`rust toolchain pin` vitest guard asserts pin ≥ MSRV, so the two stay
consistent.

`tauri-plugin-dialog` is a new dependency for the reasons in decision 7.

Exports disclose their own scope (FR-1005) in the only places each format
allows: a `#`-prefixed preamble in CSV, and a dedicated "Export info" sheet in
XLSX. Both carry scan root, scan time, completed/partial state, size mode and
the active filters. The specification requires the content and is silent on the
placement.

An imported scan is an offline snapshot: `ScanSource::Imported`, badged in the
UI, and file operations stay disabled on it. The scan is fully queryable —
imported and live scans go through the same query service, which is what keeps
analysis reproducible after a round trip.

## Known gaps

- **AT-08's "duplicate metadata" is not carried by the package**, for the
  reason in decision 1. Reproducing a duplicate run after a round trip needs
  either a package format that can express a cross-scan run, or a decision that
  duplicate runs are re-run locally after import. That is a product decision,
  and PRD.md must not be quietly edited to match whichever is cheaper.
  **Resolved 2026-08-30** — see the revision below: the decision is a local
  re-run, and PRD.md AT-08 was amended openly to say so.
- **"Explicit live reconciliation" is specified only by its bookends.** The
  documents say imported scans are offline and that file operations are
  disabled "until paths are revalidated against the live filesystem", but no
  document defines what triggers reconciliation or what it checks. This phase
  implements the offline state and the block; it does not invent the
  reconciliation flow. FR-904/ADR-010 revalidation is the obvious machinery to
  build it on when the flow is specified.
  **Resolved 2026-09-08** — see the revision below.
- **Export of an in-progress scan** is permitted and labelled truthfully
  (`state` in the manifest, and the partial flag in report metadata), because
  FR-1005 requires disclosing partial state and the documents never make
  completion an export precondition. AT-08 exercises the completed case only.

## Revision — AT-08 is a local re-run (2026-08-30)

The first "Known gap" above left duplicate-run reproduction after a round
trip as an open product decision: widen the package format to express a
cross-scan run, or decide that duplicate runs are re-run locally after
import. Issues #9/#13 forced the decision, made in
`docs/superpowers/specs/2026-08-30-operation-defaults-picker-and-duplicate-selection-design.md`
§5: the package format does not change, and reproducing duplicate results
after import means running a new duplicate analysis against the imported
scan, not replaying one carried in the package.

**What was added.** The duplicates page's scope picker now accepts imported
scans, not only locally scanned ones — an analysis only reads, so it needs
none of the write path that ADR-012 keeps disabled for imported scans. The
explorer's disabled-operations explanation for an imported scan gains one
sentence: "You can still find duplicates in it."

**What changed elsewhere.** `PRD.md` AT-08 is amended, openly and in the
same pull request as this decision (see PRD.md AT-08), from asking the round
trip to reproduce "summary/filters/duplicate metadata" to: "Export a completed scan,
delete its local app copy, import the exported package, re-run duplicates,
and reproduce summary, filters and duplicate results." Decision 1's
allowlist and the container format are unchanged — file operations on an
imported scan's members stay disabled until the location is rescanned, exactly
as before.

## Revision — reconciliation is FR-904 revalidation (2026-09-08)

The second "Known gap" above left "explicit live reconciliation" specified
only by its bookends: imported scans were offline, and file operations were
disabled "until paths are revalidated against the live filesystem", with no
document saying what triggered that or what it checked. Issue #15 forced the
decision.

**The three open questions are answered.** Reconciliation is not a separate
flow — it is the per-item revalidation FR-904 already specifies, implemented
by `operations::validate::revalidate` (src-tauri/src/operations/validate.rs)
and covered by ADR-010. It is triggered per object, not by a user action and
not in bulk: once at preview, and again immediately before mutation. It
checks existence, object type, size, modification time and, where the
platform supplies one in the same encoding, stable file identity.

**A bulk Reconcile action was considered and rejected.** It would duplicate
FR-904's guarantees with a weaker, staler one — a snapshot taken once at
"Reconcile" time would already be stale by the time an operation ran, which
is exactly the TOCTOU gap FR-904/ADR-010 exist to close. There is nothing
for a separate action to check that per-item revalidation does not already
check, more reliably.

**An imported scan is therefore plannable.** File operations are offered on
its selection exactly as for a live scan, and items that cannot be
revalidated — missing, changed or replaced — are excluded and reported
exactly as for a live scan; nothing about the exclusion or reporting path is
special-cased for `ScanSource::Imported`.

**Absent paths are the expected outcome on another machine, not a defect.**
`import_export/import.rs` stores the manifest's `root_display_path` verbatim
as `display_path` and never re-roots it to the importing machine. So on any
machine other than the one the scan was taken on, every item in an imported
scan revalidates as `Missing` and is skipped; the preview says so through the
"N selected item(s) are no longer where the scan found them" warning, and
nothing is touched. That is the intended, safe outcome — the snapshot
describes a filesystem this machine does not have, and FR-904 refuses to
touch what it cannot find, exactly as it would for a live scan whose files
moved out from under it.

**What changed in the app.** The UI-only gate introduced by Phase 11 —
`SelectionOperations`'s `disabledReason` prop and the
`IMPORTED_SCAN_DISABLED_REASON` copy that fed it from an imported scan's
`source` — is removed; nothing in `src-tauri` ever enforced it, so removing
it changes no backend behaviour. The `Imported snapshot` badge stays, its
copy reworded to say the snapshot is revalidated per item rather than that
it is read-only.
