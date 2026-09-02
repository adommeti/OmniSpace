# Operation defaults, destination picker, and duplicate selection

Design for GitHub issues #8 (Settings: File operations and SMB quarantine),
#7 (destination folder picker) and #9 (selection in the duplicates view),
plus the product decision that closes #13 (AT-08). Agreed 2026-08-30.

## Goal

A user can configure where file operations go by default, pick destinations
with a native dialog instead of typing them, and act on duplicate-group
members with the same operations the explorer offers. Nothing here changes
which operations exist or how they execute (ADR-010); it changes how a
destination and a selection reach `operations::preview`.

## Decisions

| #   | Decision                                                                                                                                                                     | Rejected                                                                  |
| --- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------- |
| 1   | Defaults **prefill** the per-operation prompt; the prompt still opens.                                                                                                       | Skipping the prompt when a default exists; settings-only destinations.    |
| 2   | SMB quarantine is a **per-share table** (share → folder), honouring FR-905 same-share preference.                                                                            | One folder name on every share; one global root.                          |
| 3   | New fields live **inside `AppSettings`** (`app.settings` row) with `serde(default)`. No DB migration, `version` stays 1.                                                     | Separate keyed rows per section; resolving defaults in Rust at plan time. |
| 4   | Duplicate selection spans **all groups in a run**, survives paging, with a count indicator.                                                                                  | One group at a time; current page only.                                   |
| 5   | Selecting every copy in a group **warns in preview, does not block**.                                                                                                        | Blocking; silence.                                                        |
| 6   | Selection actions live in a **bottom action bar** that appears only when something is selected. This is now the pattern for every selectable view; the explorer moves to it. | Sticky top bar.                                                           |
| 7   | Picker is a **Rust command** on the already-initialised dialog plugin.                                                                                                       | Frontend `@tauri-apps/plugin-dialog` (would need new capability entries). |
| 8   | #13: imported scans get a **"Run duplicates"** entry point and AT-08 is amended. The package allowlist is untouched.                                                         | Multi-scan package format; run snapshot in `summary.json`.                |

## 1. Settings (#8)

### Data model

`src-tauri/src/commands/settings.rs` — `AppSettings` gains:

```rust
#[serde(default)] pub operations: OperationDefaults,
#[serde(default)] pub smb_quarantine: SmbQuarantineSettings,

pub struct OperationDefaults {
    pub collision_policy: CollisionPolicy,      // default Skip
    pub archive_folder: Option<String>,
    pub copy_move_destination: Option<String>,
}
pub struct SmbQuarantineSettings {
    pub shares: Vec<ShareQuarantine>,           // default empty
}
pub struct ShareQuarantine {
    pub share: String,                          // "\\\\server\\share", lowercase
    pub root: String,                           // absolute, on that share
}
```

Mirrored in `src/lib/tauri/dto/settings.ts` and the mock backend.

### Validation (`AppSettings::validated`)

- `collision_policy == Overwrite` → coerced to `Skip`. Overwrite is never a
  default; it stays a per-item choice in the preview.
- `archive_folder` / `copy_move_destination`: must be absolute, else `None`.
- `shares`: each `share` normalised to lowercase `\\server\share`; entries
  whose `root` is not absolute or is not on `share` (via
  `operations::quarantine::share_of`) are **dropped**; duplicate shares
  collapse, last wins. The row is never rejected as a whole.
- `update_app_settings` returns the row as stored, so the page shows what
  survived.

### UI

Two cards in `src/features/settings/SettingsPage.tsx`, placed after
Performance and before AI provider, following `PerformanceCard`:

**File operations** (`components/OperationsCard.tsx`)

- Radio: "Skip it and report" / "Keep both (suffix the new one)". Help text
  states Overwrite is never a default.
- Default archive folder — text field + **Edit…** (picker, `folder`).
- Default copy / move destination (optional) — text field + **Edit…**;
  placeholder "Leave empty to always ask".
- Save.

**SMB quarantine** (`components/SmbQuarantineCard.tsx`)

- Help text: quarantined files stay on the same share; shares without an
  entry are suggested `\\server\share\.omnispace-quarantine` and confirmed
  per run.
- Inline-editable table: Share (text), Quarantine folder (text + **Edit…**),
  Remove. "Add share" appends an empty row. Save (page-level).
- After save, rows the backend dropped disappear and a status line says
  "N entries were not saved: folder not on the share, or a duplicate share"
  (singular "1 entry was not saved: …"; `role="status"`).

## 2. How defaults reach an operation

Frontend, in `SelectionOperations` (already has `useAppSettings`):

| Operation   | Prompt prefill                                  | Picker kind                                |
| ----------- | ----------------------------------------------- | ------------------------------------------ |
| Copy / Move | `operations.copyMoveDestination` or empty       | `folder`                                   |
| Archive     | `operations.archiveFolder` or empty             | `archive` (save dialog, `<selection>.zip`) |
| Quarantine  | per-share roots from `resolve_quarantine_roots` | `folder` per row                           |

New Rust command `resolve_quarantine_roots(scan_id, node_ids) ->
Vec<{ share: Option<String>, root: String, suggested: bool }>`: groups the
selection by share (or local drive), returns the mapped root when the share
has an entry, else `quarantine::suggested_root()` with `suggested: true`.
The prompt shows one row per share; suggested rows carry a visible
"suggested — not configured" tag.

`OperationKind::Quarantine` carries a single `quarantine_root`, and that
stays. When a selection spans more than one share, the frontend submits
**one plan per share**, each previewed and confirmed in turn (the
operations service already treats them as independent journal entries).
The prompt says "This will run as N operations, one per share." The
alternative — widening the domain kind to a list of roots — would touch the
journal schema and every consumer for a rare case, and was not taken.

The plan's collision policy is initialised from `operations.collisionPolicy`;
per-item overrides in the preview are unchanged.

## 3. Destination picker (#7)

`commands/operations.rs`:

```rust
pick_destination(kind: "folder" | "archive", start_in: Option<String>) -> Option<String>
```

Uses `tauri_plugin_dialog::DialogExt` exactly as
`import_export::destination_from_picked` does; `None` on cancel. Start
directory: current field value if it is an existing directory → the
relevant Settings default → OS default (pure function `start_dir(...)`,
unit-tested). No new capability entries.

The destination prompt keeps its text field and gains **Edit…** beside it;
a pick replaces the field value. `operations::plan` validation is unchanged
and remains the gate for typed paths. Settings cards use the same command.

## 4. Duplicate selection (#9)

- **Store:** `DuplicatesPage` holds `selection: Map<groupId, Map<nodeId,
{scanId, nodeId, size, name}>>`, keyed by run id; switching runs clears
  it. Paging re-renders checkboxes from the map, so selection survives.
- **Rows:** `GroupMembers` gets a leading checkbox column
  (`aria-label="Select <name>"`); Space toggles the focused row. Group
  header shows "k of n selected". **No** group-level or run-level
  select-all, and nothing is preselected (FR-805).
- **Bar:** `SelectionOperations` becomes a bottom action bar (`role=
"region"`, `aria-label="Selection actions"`), rendered only when the
  selection is non-empty, showing "N selected across M groups · size ·
  Clear" then the operation buttons. Same component, same imported-scan
  `disabledReason` gate; the explorer's Files view picks up the bottom bar
  by virtue of sharing it. Its first appearance is announced through the
  existing live-region mechanism.
- **All-copies warning:** the plan gains optional
  `groups: [{ groupId, memberCount }]`. `operations::preview` counts
  selected items per group and adds `EVERY_COPY_SELECTED { groups: k }` to
  the preview warnings (FR-903 already lists warnings). The inline note
  under a fully-selected group is derived client-side from the same
  counts. Nothing blocks.
- **Test change:** `duplicates.test.tsx` "no checkboxes" assertion becomes:
  no checkbox is checked on load, and no control selects more than one
  row.

## 5. AT-08 and imported scans (#13)

Imported scans are read-only for file operations (ADR-012) but a duplicate
run only reads. The duplicates page's "New run" scope picker already lists
imported scans alongside local ones — it never filtered — but the two are
undifferentiated; it gains a badge and an aria-label suffix so a source's
provenance is visible, plus a help sentence, and the explorer's
disabled-operations explanation for imported scans
(`FilesView.tsx`, the "offline snapshot" `disabledReason`) adds one
sentence: "You can still find duplicates in it." `PRD.md` AT-08 is amended
to: "Export a
completed scan, delete its local app copy, import the exported package,
re-run duplicates, and reproduce summary, filters and duplicate results."
`ARCHITECTURE.md` §18's entry allowlist and ADR-012 decision 1 stand.

## 6. Error handling

- Picker failure (plugin error) surfaces as the existing `AppError` toast;
  the text field remains usable.
- A configured quarantine root that no longer exists or is unwritable is
  caught where it is today — `operations::plan` — and reported per share.
- A settings row that fails to decode still degrades to defaults
  (existing behaviour); the new fields add no new failure mode.

## 7. Testing

Rust: settings round-trip with and without the new fields; `validated()`
drop/coerce rules; `resolve_quarantine_roots` mapping vs suggestion vs
local drive; `start_dir` chain; preview `EVERY_COPY_SELECTED` counting.
Frontend (vitest + RTL): both Settings cards edit/save and show dropped
entries; prompt prefill per operation and picker cancel; duplicates
selection across pages, bar totals, no preselection, no select-all;
explorer selection still works with the bottom bar; imported scan can
start a duplicate run. Full `pnpm check` on each PR.

## 8. Delivery

Three PRs in order, each a full-gate green branch off `main`:

1. `feat(settings): file-operation defaults and per-share quarantine roots` (#8) — includes `resolve_quarantine_roots` and prompt prefill.
2. `feat(operations): native destination picker` (#7).
3. `feat(duplicates): select members and act on them` (#9, #13) — includes the bottom-bar restyle, the preview warning, the imported-scan entry point and the AT-08 amendment.

Docs amended in the PR that changes them: UX_SPEC §12 (prompt, picker,
bottom action bar) and §10 (duplicate selection); UX_SPEC gains a short
Settings section listing the two cards (it has none today); ADR-010
(picker no longer deferred); PRD AT-08.

## Out of scope

Folding `duplicates.resources` into `AppSettings`; Appearance, Exclusions,
Privacy and Diagnostics settings sections; drag-and-drop import (#14);
any change to the `.omniscan` format.
