# OmniSpace AI — Responsive UX/UI Specification

## 1. UX objective

OmniSpace should feel like a modern 2026 administration tool rather than a legacy filesystem utility:

- fast;
- quiet;
- data dense;
- legible;
- discoverable;
- keyboard friendly;
- trustworthy around destructive actions.

The design should avoid both extremes:

- not a consumer "storage cleaner" full of oversized cards;
- not a 2005-era grid application.

## 2. Information architecture

Primary navigation:

1. **Home**
2. **Scans**
3. **Analyze**
4. **Duplicates**
5. **Operations**
6. **AI Analyst**
7. **Settings**

Contextual navigation inside a scan:

- Overview;
- Explorer;
- Files;
- Extensions;
- Age;
- Owners;
- Errors.

## 3. Application shell

### Large desktop >= 1600px

- 64–72px icon/navigation rail or 220px expanded sidebar.
- main workspace.
- optional right AI panel 360–440px.
- explorer pages may contain left directory tree 280–340px.

### Standard desktop 1200–1599px

- collapsible navigation.
- directory tree may collapse.
- AI is a slide-over panel.

### Narrow desktop 1024–1199px

- navigation becomes icon rail/drawer.
- directory tree becomes drawer.
- data table keeps minimum usable column widths and horizontal scroll.
- charts stack vertically.
- command bar prioritizes primary actions; overflow menu contains secondary actions.

Never target mobile touch layout as a V1 requirement.

## 4. Home screen

Header:

- product name;
- theme toggle;
- settings;
- diagnostics/help.

Hero is compact, not marketing-heavy.

Primary actions:

- **Add location**
- **Import scan**

Sections:

- Active scans;
- Recent scans;
- Saved locations.

Active scan card:

- target/friendly name;
- state;
- phase progress;
- files/folders;
- logical + allocated bytes;
- error count;
- cancel/pause action;
- open.

## 5. Add Location experience

Dialog/wizard should require no more than two screens.

Screen 1:

- detected local drives as compact cards;
- removable drives;
- mapped drives;
- "UNC path" input;
- multi-select.

UNC input:

- validates syntax immediately;
- connection test on explicit action or debounce;
- does not ask for/store credentials;
- shows access state.

Screen 2:

- scan profile;
- owner toggle;
- follow-reparse policy;
- exclusions;
- performance preset;
- Start Scan.

Advanced settings collapse by default.

## 6. Scan workspace

Top:

- breadcrumb;
- scan state;
- logical/allocated toggle;
- filter button;
- export;
- operations overflow;
- AI Analyst button.

Left:

- lazy tree;
- search tree;
- size bars;
- error/reparse badges.

Main overview:

- summary cards;
- treemap;
- extension breakdown;
- age chart;
- owner chart;
- top files.

Charts are selection controls: clicking filters/drills the file table.

## 7. Files table

Use a professional data-grid interaction model.

Default columns:

- checkbox;
- name;
- logical size;
- allocated;
- modified;
- owner;
- extension;
- path.

Optional:

- created;
- attributes;
- identity/link info;
- duplicate group;
- error.

Rules:

- database-backed sorting/filtering;
- sticky header;
- row virtualization/pagination;
- keyboard selection;
- shift multi-select where practical;
- path tooltip/copy action;
- column chooser;
- density setting.

Batch command bar appears when selection exists (§12 Bottom action bar):

- Copy;
- Move;
- Rename (single item);
- Archive;
- Delete menu.

## 8. Treemap

- use selected scope;
- color by top-level child or extension mode;
- size by selected logical/allocated mode;
- aggregate tiny nodes into "Other";
- breadcrumb drill navigation;
- tooltips include both logical and allocated size.

Do not render hundreds of unreadable labels.

## 9. Analyze views

### Age

- bucket bar chart;
- custom "older than" threshold;
- stale total callout;
- owner breakdown for selected bucket;
- file drill-through.

### Owners

- top owners table;
- allocated/logical toggle;
- stale percentage;
- owner search;
- unresolved SID grouping.

### Extensions

- top extensions;
- capacity;
- file count;
- average file size;
- drill-through.

## 10. Duplicate workspace

Top:

- root-scope picker;
- status/progress;
- Start/Cancel analysis;
- hashing performance preset.

Summary:

- confirmed duplicate groups;
- duplicate files;
- potential redundant bytes;
- bytes read during verification.

Group:

- hash;
- size;
- members;
- owners;
- modified times;
- path comparison.

Selection:

- one checkbox per member (`aria-label="Select <name>"`); Space toggles the focused row;
- selection spans every group and every page of the run; switching runs clears it;
- group header shows "k of n selected";
- no group-level or run-level select-all; nothing preselected (FR-805);
- the bottom action bar (§12) shows "N selected across M groups · size · Clear" and the operations;
- selecting every copy in a group shows an inline note under the group and a preview warning; nothing blocks.

Imported snapshots appear in the scope picker (an analysis only reads); file operations on their members stay disabled until the location is rescanned (ADR-012).

No default "delete duplicates" one-click action.

## 11. AI Analyst

Can be:

- global nav workspace;
- context side panel attached to current scan/folder.

Panel header:

- provider/model;
- current scan;
- current scope;
- privacy indicator.

Starter questions:

- "What is consuming the most allocated space here?"
- "Which owners have the most data older than one year?"
- "Summarize the duplicate profile."
- "Show the largest stale files."

Answer behavior:

- show tool/query chips such as "Owner analysis · 365d";
- display scan timestamp and scope;
- support links that navigate to the related folder/filter;
- AI never renders destructive action buttons in V1.

## 12. Operations UX

### Bottom action bar

The house pattern for every selectable view (Files table, Duplicates). A
`role="region"` landmark labelled "Selection actions", rendered only while the
selection is non-empty, pinned to the bottom of the view:

- summary first: "N selected across M groups · size" (the groups clause only where groups exist);
- Clear;
- then the operation buttons in the danger hierarchy below;
- announced once on first appearance through a polite live region that starts empty;
- for an imported snapshot the buttons are replaced by the explanation, which ends "You can still find duplicates in it."

No top or sticky-header toolbar remains.

### Preview drawer/modal

Show:

- operation type;
- source count;
- total bytes;
- destination;
- changed/missing items;
- collisions;
- recoverability;
- which check runs immediately before each item changes (file identity, size and time; or size and modification time only).

Danger hierarchy:

- Copy: neutral.
- Move/Rename/Archive: caution only when overwrite risk.
- Recycle: warning.
- SMB Quarantine: warning + destination.
- Permanent Delete: destructive red treatment + typed or explicit confirm for high-risk batches.

Never style Quarantine/Recycle and Permanent Delete identically.

### Destination prompt

Copy, Move, Archive and SMB Quarantine open a prompt before the preview; the
preview is still what the user confirms.

- A labelled text field prefilled from Settings when a default exists: "Path"
  for Copy, Move and Archive (File operations card), "New name" for Rename (no
  default). Quarantine's fields are labelled by share instead, with accessible
  name "Quarantine folder for &lt;share&gt;" (prefilled from the SMB
  quarantine table per share) — the Quarantine bullet below covers the row
  layout and picker. The prompt always opens — a default never skips it.
- An **Edit…** button beside the field opens the native dialog: a folder picker
  for Copy and Move (accessible name "Edit destination folder"), a save dialog
  for Archive (accessible name "Edit archive file", default file name the
  single item's name without its extension plus `.zip`, else `selection.zip`).
  This is the same **Edit…** convention the Settings cards use (§18).
- Quarantine shows one row per affected share, each with its own text field
  and **Edit…** button (accessible name "Edit quarantine folder for
  &lt;share&gt;", or "… for Local drive" when the item has no share). A row's
  dialog opens at that row's own current value, else at the resolved
  quarantine root for that share.
- The dialog opens at the typed path when there is one, else at the prefilled
  default, else where the backend chooses (Settings default, then OS default).
- A pick replaces the field value. Cancel leaves it untouched. A dialog failure
  is shown inline in the prompt (`role="alert"`), not as a toast, and the
  field stays editable.
- Rename asks for a name, not a path, and has no picker.
- The confirm button stays disabled while the field is empty; a typed or picked
  path is validated by the backend when the plan is previewed, never by the
  prompt.

## 13. Import/export UX

Import:

- drag/drop `.omniscan`;
- browse;
- validate state;
- package version;
- source scan metadata;
- import progress;
- offline snapshot badge.

Export:

- Full scan snapshot `.omniscan`;
- Current view CSV;
- Analysis workbook XLSX.

Explain that scan snapshots contain metadata, paths, filenames, owners, and hashes but no file contents.

## 14. Empty/loading/error states

Every main feature must implement:

- empty;
- loading/skeleton;
- partial;
- error;
- permission denied;
- offline network;
- cancelled;
- no results.

Avoid generic "Something went wrong" when actionable details exist.

## 15. Visual design system

Use CSS variables/design tokens:

- background/surface/elevated;
- text primary/muted;
- border;
- accent;
- success/warning/destructive/info;
- chart categorical tokens;
- focus ring.

Prefer:

- 4/8px spacing rhythm;
- 8–12px panel radii;
- subtle shadows;
- 13–14px dense data text;
- 16px normal body;
- 20–28px screen headings.

Animation:

- 120–220ms;
- opacity/transform;
- respect reduced motion;
- no decorative scan animations that waste CPU.

## 16. Accessibility acceptance

- Tab through full Add Location flow.
- Expand tree by keyboard.
- Operate table selection without mouse.
- Announce scan state/progress changes without excessive screen-reader chatter.
- Icon buttons have accessible names.
- 200% zoom remains usable.
- status never communicated by color alone.

## 17. Responsive test matrix

At minimum test:

- 1024×768 @ 100%;
- 1366×768 @ 100%;
- 1440×900 @ 100%;
- 1920×1080 @ 100/125%;
- 2560×1440 @ 125/150%;
- 3840×2160 @ 150/200%.

Key flows:

- add location;
- active scan;
- explorer;
- table filtering;
- duplicate group;
- AI drawer;
- operation preview;
- import/export.

## 18. Settings

Cards, in page order: Scan defaults; Performance; File operations; SMB
quarantine; Backend; Updates; AI provider. Scan defaults, Performance, File
operations and SMB quarantine each save their own slice of the one
`AppSettings` row and show "Unsaved changes" / "Saved"; the backend
normalises, never rejects the row, and the card shows what was stored.

### File operations

- Radio: "Skip it and report" / "Keep both (suffix the new one)". Help text
  says Overwrite is never a default; it stays a per-item choice in the
  preview.
- Default archive folder — text field + **Edit…** (native folder picker);
  placeholder "Leave empty to always ask".
- Default copy / move destination — text field + **Edit…**; placeholder
  "Leave empty to always ask".
- Defaults **prefill** the operation prompt; the prompt still opens.

### SMB quarantine

- Help text: quarantined files stay on the same share; shares without an
  entry are suggested `\\server\share\.omnispace-quarantine` and confirmed
  per run.
- Inline-editable table: Share, Quarantine folder (+ **Edit…**), Remove;
  "Add share" appends an empty row.
- After save, rows the backend dropped disappear and one `role="status"`
  line says "1 entry was not saved: folder not on the share, or a duplicate
  share" (or, for more than one, "N entries were not saved: folder not on
  the share, or a duplicate share").
- In the quarantine prompt, one row per share; rows without an entry carry a
  visible "suggested — not configured" tag; a selection across shares says
  "This will run as N operations, one per share" and is previewed and
  confirmed one share at a time.
