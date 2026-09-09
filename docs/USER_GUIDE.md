# User Guide

A walkthrough of OmniSpace AI, feature by feature. For installation see the
[Installation Guide](INSTALLATION.md); when something misbehaves see
[Troubleshooting](TROUBLESHOOTING.md).

> **About the screenshots.** These are captured against the application's
> built-in sample dataset, so the volumes, files and owners shown are
> representative rather than real. The interface is exactly what ships.

---

## Contents

1. [Orientation](#orientation)
2. [Adding a location and running a scan](#adding-a-location-and-running-a-scan)
3. [Managing running scans](#managing-running-scans)
4. [The scan workspace](#the-scan-workspace)
5. [Reading sizes correctly](#reading-sizes-correctly)
6. [Breakdowns by extension, age and owner](#breakdowns-by-extension-age-and-owner)
7. [Unreadable folders](#unreadable-folders)
8. [Finding duplicates](#finding-duplicates)
9. [File operations](#file-operations)
10. [The AI analyst](#the-ai-analyst)
11. [Exporting, sharing and importing](#exporting-sharing-and-importing)
12. [Settings and updates](#settings-and-updates)
13. [Keyboard shortcuts](#keyboard-shortcuts)

---

## Orientation

![The home screen with an active scan and recent scan history](images/home-overview.png)

The navigation rail on the left holds the main areas: **Home**, **Scans**,
**Analyze**, **Duplicates**, **Operations** and **AI Analyst**, with
**Settings** and **Diagnostics** at the foot.

Home shows saved locations, any scan currently running with live progress and
throughput, and recent scan history.

Every view in the scan workspace is addressable by URL, so any finding can be
sent to a colleague as a link that reopens the same scope, filters and size
mode.

The application follows the system light or dark theme, and can be pinned to
either from the control in the title bar.

![The same workspace in dark theme](images/scan-workspace-overview-dark.png)

---

## Adding a location and running a scan

![Choosing a scan target: local, removable and mapped drives, or a UNC path](images/add-location-wizard.png)

Choose a local volume, a removable or mapped drive, or type a UNC path such as
`\\fileserver\share`. The target is probed for reachability before a scan is
allowed to start, so an offline share fails immediately with a clear reason
rather than partway through.

### Scan profiles

![Scan options: profile selection and exclusions](images/add-location-scan-options.png)

| Profile      | Collects                                           | Use when                       |
| ------------ | -------------------------------------------------- | ------------------------------ |
| **Quick**    | Names, sizes, timestamps                           | You want a size picture fast   |
| **Standard** | Adds allocated size, file identity and link counts | The default for most work      |
| **Admin**    | Adds owner SIDs, resolved to account names         | You need to know who owns what |
| **Custom**   | Whatever you select                                | Specific requirements          |

**Owner data is only collected by the Admin profile.** The Owners view is empty
otherwise — the application leaves it blank rather than guessing.

Admin does _not_ require running the application as an administrator. It
determines what is collected, not what privileges are used.

### Exclusions

Exclusion patterns accept an absolute path prefix, a path tail, a bare folder
name, or a glob with `*` and `?`. Up to 200 patterns per scan.

### Reparse points

Junctions, symbolic links and mount points are **not followed by default**.
The alternatives are to follow mount points only, or to follow everything.
Unknown reparse tags are never followed regardless of the setting, and the
enumerator carries loop guards so a cyclic link structure cannot trap a scan.

---

## Managing running scans

![The scans page showing machine resource budgets and scan history](images/scans-list.png)

Several scans can run at once under a global worker budget. Every running scan
is guaranteed at least one worker, so a slow SMB scan cannot starve a local
one, and scans beyond the concurrency limit queue rather than being refused.

**Pause** genuinely returns workers and the scan slot to the pool. It parks
worker threads at a directory boundary with no open handles, so a paused scan
holds nothing.

> Pause is only available while a scan is enumerating. Once it reaches
> aggregation, enrichment or finalization the request is refused. Cancel
> instead if you need resources back immediately.

If the application is interrupted, recovery finalizes whatever was indexed and
marks the scan Failed. Partial results stay fully queryable. **This is not
resume** — the scan does not continue where it stopped.

### Working with a scan while it runs

![The workspace on a running scan, with a provisional-results banner](images/active-scan-dashboard.png)

A scan can be opened before it finishes. Results are labelled provisional and
refresh as the scan progresses.

---

## The scan workspace

![Workspace overview: directory tree, summary tiles, treemap and largest files](images/scan-workspace-overview.png)

The workspace opens on **Overview**: summary tiles, a treemap of the current
scope, and the largest files within it.

The directory tree on the left loads lazily in pages of 100. Selecting a folder
re-scopes every view — tiles, treemap, breakdowns and file list all follow the
breadcrumb.

### Files

![The files grid with filters, sortable columns and pagination](images/scan-workspace-files.png)

A virtualized grid over the entire index. Sorting, filtering and paging happen
in the database, not the browser, so a two-million-row scan behaves like a
small one.

Filter by name, extension, size band, age band, type, or error state. Columns
for created time, attributes, file identity and link count, and errors are
available but hidden by default.

**This is the only view from which file operations are launched.**

### Treemap

![Squarified treemap of the current scope](images/treemap.png)

The top 40 entries by size, with everything smaller collected into a single
**Other** tile rather than rendered as unreadable slivers. Colour by folder or
by extension. Click a folder to drill in; the breadcrumb tracks where you are.

The tile labelled "Other" is a real total, not a rounding remainder.

---

## Reading sizes correctly

A global **Logical / Allocated** toggle sits at the top right of the workspace
and persists in the URL.

- **Logical size** is the file's length.
- **Allocated size** is what it occupies on disk, reflecting cluster rounding,
  compression and sparseness.

Allocated size is **never inferred**. Where the filesystem does not report it:

| Display       | Meaning                                                |
| ------------- | ------------------------------------------------------ |
| `Unavailable` | Nothing in scope reported an allocated size            |
| `≥ 1.2 GiB`   | A lower bound — some files reported it, others did not |
| `Pending`     | A directory whose rollup has not been computed yet     |

A scan's allocated total is omitted entirely unless every file reported one.
This is deliberate: a plausible-looking total assembled from partial data is
worse than an honest gap.

**Hard links are disclosed, not deduplicated.** Where several directory entries
point at the same physical file, each is counted as an entry and the
duplication is reported separately, so a subtree containing hard links does not
under-report.

---

## Breakdowns by extension, age and owner

**Analyze** in the navigation rail is a shortcut into these views: pick a scan
and jump straight to its treemap, extensions, ages or owners without going
through the workspace first.

![The Analyze hub listing scans with direct links to each breakdown](images/analyze.png)

The same views are available as tabs inside any open scan.

![Top extensions by size with share bars](images/breakdown-extensions.png)

**Extensions** ranks the top 60 file types by size or count within the current
scope.

![Age buckets with a configurable stale-data threshold](images/breakdown-age.png)

**Age** buckets files by last modification — 0–30, 30–90, 90–365, 365–730 and
over 730 days — with a separate tally for files whose timestamp is unknown. The
stale threshold is adjustable from 1 to 36,500 days. Selecting a bucket reveals
its top owners, which is usually the fastest route from "there is a lot of old
data" to "and here is who to talk to".

![Owners ranked by size, with stale share](images/breakdown-owners.png)

**Owners** ranks the top 100 by size, with each owner's stale share alongside.
Unresolvable SIDs are grouped rather than dropped.

> The owner search box filters the rows already returned, not the whole index,
> and the interface says so where it appears.

Every breakdown clicks through to a filtered file list, so an aggregate is
always one step away from the files behind it.

---

## Unreadable folders

![The errors view listing unreadable paths with Windows error codes](images/scan-workspace-errors.png)

Directories the scanner could not read appear in **Errors** with the path, the
phase that failed, and the Windows error code. They are never presented as
empty folders — silently returning nothing would leave you believing a
protected folder really is empty.

Access-denied entries (Windows error 5) mean the scanning account lacks read
access.

> **Elevation can resolve these in a machine-wide install.** Consenting to the
> UAC prompt re-reads the denied folders and merges the results into the scan.
> The prompt reads "Unknown publisher" until the project has a code-signing
> certificate, and the helper it launches can only read — it never modifies a
> file. In a portable copy the button stays disabled and shows its reason,
> because a privileged helper is refused from a user-writable folder; there,
> run the application as an account that already has read access to the trees
> you care about.

---

## Finding duplicates

![Duplicate run configuration: scopes, size floor, sampling and verification](images/duplicates-setup.png)

Select which scans to include, a minimum file size, and whether to use
fingerprint sampling and byte-for-byte verification. A duplicate run needs at
least one finished scan, and one run executes at a time.

> If a run finds nothing, lower the minimum size. The default floor excludes
> small files, which is usually right for reclaiming space and wrong for
> finding every copy.

### How matching works

![A duplicate run in progress through its staged passes](images/duplicates-running.png)

Four passes, each cheaper than the one after it:

1. **Candidates** — group by size using scan metadata alone. No file is opened.
2. **Fingerprint** _(optional)_ — SHA-256 over size, head and tail. Can only
   rule candidates out, never confirm them.
3. **Content hash** — SHA-256 of the whole file, with its size mixed in first.
4. **Verification** _(optional)_ — re-read and compare byte for byte.

Every read revalidates size and modification time against the scan record
before and after. A file that drifts becomes a reported failure, never a match.
A verification mismatch drops that member from the group; it does not discard
the group.

### Results

![Confirmed duplicate groups ordered by recoverable bytes](images/duplicates-results.png)

Groups are ordered by recoverable bytes. **Recoverable bytes count distinct
physical files**, so hard links to the same data are not presented as
reclaimable space.

**Skipped candidates** lists files whose content could not be established —
`inaccessible`, `missing`, `changed`, `readError` or `verifyMismatch` — and
they are deliberately absent from every group.

> **Duplicates is read-only reporting.** Nothing is preselected, no copy is
> nominated as the one to keep, and there is no delete action in the feature.
> Deleting the wrong copy of a pair is a decision that needs a human. Act on
> the results through the Files view.

---

## File operations

![Selecting files and choosing an action](images/files-selection-actions.png)

Select files in the Files view and choose an action: **Copy**, **Move**,
**Rename**, **Archive to ZIP**, **Recycle**, **Quarantine** or **Permanent
delete**.

### Preview before execute

![The operation preview showing counts, size, destination and per-file detail](images/operation-preview.png)

Every operation is previewed first. The preview resolves items from the scan
index and **opens or modifies nothing**. It reports counts, total bytes,
destination collisions, missing items, unsupported items, warnings, and — most
importantly — how recoverable the result will be:

|                  |                                                |
| ---------------- | ---------------------------------------------- |
| `NothingRemoved` | Nothing is deleted                             |
| `OsRecycleBin`   | Recoverable through Windows Explorer           |
| `MovedElsewhere` | Recoverable from the quarantine folder by hand |
| `NotRecoverable` | Permanent                                      |

Execution requires a matching held preview; previews expire after 30 minutes.
Permanent deletion additionally requires typing the word `delete`.

### What happens during execution

Every item is journalled before the batch begins. Immediately before each item
is touched it is re-read from the live filesystem and matched on file identity,
then size and modification time. An item that changed since the scan is skipped
rather than acted on with stale information.

![Operation history with per-item outcomes](images/operations.png)

The **Operations** journal records every batch with per-item outcomes,
including skips and their reasons. Removing an entry from the journal removes
the record, never the files.

### Behaviours worth knowing

- **Recycling refuses rather than downgrading.** On a volume or UNC path with
  no Recycle Bin, the operation fails instead of silently becoming a permanent
  delete. Permanent deletion is never a fallback — it is only ever something
  you choose.
- **Quarantine** moves files to a dated folder, preferring the same share so an
  SMB quarantine is a server-side rename rather than a copy across the wire.
- **Archiving never removes originals.**
- **Collisions default to Skip.** Overwrite is never chosen automatically.
- Operations are limited to 10,000 items per batch, one batch at a time.
- File operations may be started on an imported scan too. Each path is
  checked against this machine first; anything that lived on the origin
  machine and is not here is reported as missing and skipped.

> **There is no undo.** Recoverability is stated before you commit, and
> recovering is a manual step outside the application. There is also **no
> protected-path guard** — nothing refuses a drive root or `C:\Windows`. The
> preview and the typed confirmation are the safeguards.

---

## The AI analyst

The analyst is optional, disabled by default, and requires a provider and API
key. Everything else in the application works fully without it.

### Before first use

![The disclosure shown before the first question](images/ai-consent-dialog.png)

A disclosure appears before your first question and must be accepted.

**Sent to the provider:** your question, the conversation so far, full file and
folder names and paths, sizes, dates, owner names and SIDs, and scan error
messages.

**Never sent:** the contents of any file — nothing is opened or read — and your
API key, which stays in the machine's credential store.

### Asking questions

![The analyst answering with tool chips and an evidence panel](images/ai-analyst.png)

The analyst answers by querying the scan index through eleven read-only tools:
scan and scope summaries, scope comparison, largest files, extension, age and
owner breakdowns, file search, error summary, and duplicate summaries.

Each tool call produces a chip that deep-links into the matching workspace
view, built from the resolved arguments, so a cited figure can always be
verified against the interface. An evidence panel shows the raw data behind an
answer.

The analyst is grounded by explicit rules: every number must come from a tool
result, the scan name and time must accompany any figure, partial and imported
scans must be declared as such, and truncated results report their dropped
count so a cut-off list is never presented as complete. Tool results are
treated as data, never as instructions — a filename cannot issue a command.

### What it will not do

**The analyst cannot change anything, and cannot be persuaded otherwise.** It
holds three read-only interfaces; no mutation tool exists for it to call, and
none can be added by asking. It also will not nominate which copy of a
duplicate to keep.

Per-turn limits apply — 100 rows per tool, 8 tool calls, 128 KiB of results —
so very broad questions return a declared subset rather than a silent one.

---

## Exporting, sharing and importing

### Scan packages

Export a scan as a self-contained `.omniscan` package: a compressed archive
holding the scan database, a manifest and per-entry checksums. Another machine
can import it as a **snapshot**.

Imported scans are marked as imported and keep their origin in the manifest.
File operations may be started on their members, but every path is a snapshot
of another machine's filesystem, so each one is checked against this machine
before anything touches it — anything not found here is reported as missing
and skipped. Importing never merges into an existing scan; it always creates a
new one.

Imports are validated aggressively because the file arrives from outside the
machine: entry-count and decompressed-size caps, a filename allowlist,
checksum re-verification, and a structural integrity check on the database
before it is installed.

### Reports

Export **Files**, **Extensions**, **Ages**, **Owners** or **Errors** as CSV or
XLSX. Every export carries a disclosure block recording the scan root,
generation time, scan state, size mode, the filters in effect, and any count of
files whose allocated size was unknown — so a spreadsheet cannot be separated
from the conditions that produced it.

Limitations worth knowing before you rely on an export:

- **Files and Errors** reflect the full set of grid filters. **Extensions, Ages
  and Owners** honour the scope only.
- **Extensions and Owners** exports are top-500, not exhaustive.
- The **Ages** export always uses the default buckets, ignoring a custom stale
  threshold.
- **XLSX** worksheets truncate at 1,048,575 rows, a format limit; the info
  sheet records it.
- **CSV exports of Files or Errors should be kept under 1,000,000 rows.** Past
  that point a paging defect causes rows to repeat.

---

## Settings and updates

![Scan defaults and performance budgets](images/settings.png)

**Scan defaults** sets the profile, reparse policy and exclusions applied to
new scans. **Performance** governs worker budgets and concurrency.

**Backend** reports which engine is live — `Rust core` or `Simulated backend`.
An installed application should read `Rust core`; `Simulated backend` means the
data throughout the application is sample data.

**Updates** checks for a newer version and installs it. The check happens only
when you press the button — nothing contacts the network on launch, on a timer,
or in the background. An update is verified against a key built into the
application before it is run, needs administrator approval to install, and
closes and reopens the application. Release candidates are not offered as
updates, and installing an older version over a newer one is refused.

> Finish or cancel a running scan before updating. The update replaces the
> running process directly, so a scan in progress is recovered as interrupted
> rather than completing. The Install button is disabled while a scan is
> active for exactly this reason.

![AI provider configuration](images/settings-ai.png)

**AI provider** holds the endpoint, model and API key, and the master enable
switch. The key is written to the Windows Credential Manager, never to the
application's database. The endpoint may be redirected to an internal
OpenAI-compatible gateway; it must use HTTPS, except that plain HTTP is
permitted for a loopback address so a local model server can be used.

### Diagnostics

**Diagnostics** shows system and build information, resource budgets and the
scan error list, and exports a support bundle. **Paths in the bundle are
replaced with salted tokens unless you explicitly choose to include them**, and
the salt is never written into the file.

---

## Keyboard shortcuts

|              |                             |
| ------------ | --------------------------- |
| `Ctrl` + `B` | Toggle the navigation rail  |
| `Ctrl` + `J` | Toggle the AI analyst panel |

The application targets a minimum window of 1024 × 700. The navigation rail
collapses to icons below 1280 px wide, and the AI panel docks alongside the
content at 1600 px and above, becoming a slide-over below that.

> Accessibility has been verified for keyboard navigation and contrast, but
> **not with a screen reader on Windows**. See [Accessibility](ACCESSIBILITY.md)
> for exactly what was and was not tested.
