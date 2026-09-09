# Troubleshooting

Symptoms are grouped by where they appear. If nothing here matches, export a
diagnostic bundle (**Diagnostics → Export**) and include it in your report —
paths are replaced with salted tokens unless you explicitly opt to include
them, and the salt is never written into the bundle.

---

## Installation and start-up

### The installer is blocked by "Windows protected your PC"

Expected. No artifact in this release is code signed. Choose **More info → Run
anyway**.

Verify the download first, since the checksum is the only provenance available:

```powershell
Get-FileHash ".\OmniSpace AI_1.0.0-rc.1_x64-setup.exe" -Algorithm SHA256
```

Compare against `SHA256SUMS.txt`. If they differ, do not run it.

### The UAC prompt says "Unknown publisher"

Same cause. The installer is per-machine, so a UAC prompt is mandatory, and
without a signature Windows has no publisher name to display.

### The application starts and immediately exits, with no window

WebView2 is missing. The whole interface is rendered by it, so its absence is
fatal rather than degrading.

Install the [Evergreen WebView2 Runtime][webview2] and try again. This is
common on Windows Server, LTSC and N editions, and on machines where WebView2
was removed by policy.

[webview2]: https://developer.microsoft.com/microsoft-edge/webview2/

### Installation fails on a machine with no internet access

The installer downloads WebView2 when it is missing, which needs a connection.
Pre-stage the runtime with the Evergreen Standalone Installer or the Fixed
Version runtime, then install OmniSpace AI.

### Will uninstalling delete my scans?

Not unless you tick **Delete application data** on the uninstaller's
confirmation page, which is unticked by default. An update never removes data
regardless of that checkbox. Ticking it removes scan databases for every user
profile on the machine; it does not remove API keys, which are per-user in
Windows Credential Manager.

### The installer refuses to run without administrator rights

By design. Installation is per-machine into `C:\Program Files`. Use the
portable ZIP if you cannot elevate — it needs no administrator rights, though
it still requires WebView2.

---

## Data accuracy

### Settings shows "Simulated backend"

**The application is not scanning your disks.** It is bound to the in-process
demo backend, and every volume, scan, size and owner shown is fabricated.

An installed application should read **Rust core**. The binding is fixed when
the application is built and no setting changes it at runtime, so this means
the build itself was produced without the Tauri build mode — most likely a
frontend-only preview, or a build that ran `pnpm build` instead of
`pnpm build:tauri`.

Reinstall from an official release artifact. If you built it yourself, build
through `pnpm tauri build`, which selects the correct mode on its own.

---

## Scanning

### A scan finishes but a folder is missing or looks empty

Check the **Errors** view for the scan. Directories the scanner could not read
are recorded there with the Windows error code, not silently omitted.

`ERROR_ACCESS_DENIED` (code 5) means the scanning account lacks read access.

**A machine-wide install can resolve it.** The Errors view offers an
elevation panel; consenting to the UAC prompt re-reads the denied folders and
merges what it finds into the scan. Two things to expect: the prompt reads
"Unknown publisher" until the project has a code-signing certificate, and the
helper it launches can only enumerate directories — it never modifies a file.

**A portable copy cannot.** The zip unpacks wherever you put it, which is
normally a user-writable folder, and the application refuses to launch a
privileged helper from one. The panel shows that as its reason and the button
stays disabled. The same refusal applies to any copy running from
`%LOCALAPPDATA%`, `%TEMP%`, `Downloads` or a removable volume.

Where elevation is unavailable, the workaround is operational: run the
application as an account that already has read access to the trees you care
about — for example a member of Backup Operators, or a server administrator
account.

### Owner column is empty

Owner SIDs are only collected by the **Admin** scan profile. Other profiles
leave the column empty rather than guessing. Re-scan with the Admin profile.

Owner data is Windows-only. On other platforms the field is always empty.

### Allocated size shows "Unavailable", "Pending" or a "≥" prefix

These are deliberate and distinct:

| Display       | Meaning                                                            |
| ------------- | ------------------------------------------------------------------ |
| `Unavailable` | The filesystem reported no allocated size for anything in scope    |
| `≥ 1.2 GiB`   | A lower bound — some files reported allocated size, others did not |
| `Pending`     | A directory whose rollup has not been computed yet                 |

Allocated size is never quietly replaced with logical size. A scan's allocated
total is omitted entirely unless every file reported one.

### Sizes look too large in a folder containing hard links

Hard links are **disclosed, not deduplicated**. Additional links are counted as
entries and reported separately, so nothing is silently under-reported. The
Identity and links column shows the link count.

### The scan will not pause

Pause is only available during enumeration. Once a scan reaches aggregation,
enrichment or finalization it is refused with `SCAN_NOT_PAUSABLE`. Cancel
instead if you need the resources back.

### A scan was interrupted and I cannot resume it

There is no resume. Crash recovery preserves and finalizes whatever was
indexed, marks the scan Failed, and leaves the partial results fully queryable.
Start a new scan to get a complete picture.

### A network scan stops making progress

Reachability is probed before a scan starts, but a share can disconnect
mid-scan. The disconnect watchdog keeps and labels partial results rather than
discarding them. Check the Errors view for the failure, and confirm the share
is reachable before re-running.

Note that volume probing has no timeout, so a stale mapped drive can make the
location picker slow to respond.

---

## File operations

### Copy, move or rename fails on a long path

Scanning handles paths beyond 260 characters unconditionally; file operations
do not. They go through the Windows shell, which rejects the extended-length
`\\?\` prefix and so has no escape hatch.

Enable long paths machine-wide and restart:

```
HKLM\SYSTEM\CurrentControlSet\Control\FileSystem
    LongPathsEnabled  (DWORD) = 1
```

Group Policy: **Computer Configuration → Administrative Templates → System →
Filesystem → Enable Win32 long paths**.

### Recycling a file fails instead of deleting it

Deliberate. On a volume or UNC path with no Recycle Bin, the operation refuses
rather than falling back to a permanent delete. Use **Permanent delete**
explicitly if that is genuinely what you want — it requires typing `delete` to
confirm.

### An operation reports that items changed

Every item is re-read from the live filesystem and matched on file identity,
then size and modification time, immediately before it is touched. A file
modified between the scan and the operation is skipped rather than acted on
with stale information. Re-scan and retry.

### An operation on an imported scan skipped everything

An imported scan records the origin machine's paths, and they are not
re-rooted to this one. On a different machine, every item in it revalidates
as missing and is skipped — the preview says so before anything runs. To act
on the files themselves, rescan the location on this machine and operate on
that scan instead.

### I need to undo an operation

There is no undo. Recoverability is stated in the preview before you commit:

|                  |                                            |
| ---------------- | ------------------------------------------ |
| `NothingRemoved` | Nothing was deleted                        |
| `OsRecycleBin`   | Recover through Windows Explorer           |
| `MovedElsewhere` | Recover from the quarantine folder by hand |
| `NotRecoverable` | Gone                                       |

Recovery is a manual step outside the application in every case.

---

## Duplicates

### A duplicate run will not start

It needs at least one scan in a terminal state. A scan still running cannot be
analysed. Only one duplicate run executes at a time.

### Files I expected to match are in "Skipped candidates"

That list holds files whose content could not be established, and they are
deliberately absent from every group. The reason is given per file:

| Reason           | Meaning                                 |
| ---------------- | --------------------------------------- |
| `inaccessible`   | Could not be opened                     |
| `missing`        | No longer exists                        |
| `changed`        | Size or timestamp drifted between reads |
| `readError`      | Failed during reading                   |
| `verifyMismatch` | Byte comparison contradicted the hash   |

Drift is always resolved as a non-match. The engine will not report a match it
cannot stand behind.

### Recoverable bytes look lower than expected

Recoverable bytes count distinct physical files. Hard links pointing at the
same data are not counted as reclaimable, because deleting one reclaims
nothing.

### There is no delete button in Duplicates

Duplicate detection is read-only reporting. Nothing is preselected and no copy
is nominated as the one to keep — that judgement is yours. Act on the results
through the Files view, where the operation preview and confirmation apply.

---

## Import and export

### A CSV export of Files or Errors contains repeated rows

A known defect. Past 1,000,000 rows the page cursor advances beyond a clamped
offset and the same page repeats indefinitely. Keep exports of those two
datasets under a million rows, filtering or narrowing the scope first.

### An XLSX export is truncated

Worksheets are limited to 1,048,575 rows by the file format. The export's info
sheet records the truncation and directs you to CSV.

### An Extension or Owner export looks incomplete

Those exports are top-500 by design, not exhaustive.

### An export does not reflect my filters

Only **Files** and **Errors** exports reflect the full set of grid filters.
Extension, Age and Owner exports honour the scope only. The Age export always
uses the default buckets, ignoring any custom stale-days threshold.

### Dragging an .omniscan file onto the import dialog does nothing

Drag and drop is not wired in this release. Use the file picker.

### An .omniscan package is rejected

Imports are validated aggressively because the file arrives from outside the
machine: entry-count and decompressed-size caps, a filename allowlist,
per-entry checksum verification, a SQLite header check, and a structural
integrity check on the database.

| Error                  | Meaning                              |
| ---------------------- | ------------------------------------ |
| `IMPORT_DB_CORRUPT`    | The database is structurally damaged |
| `IMPORT_DB_UNREADABLE` | The database could not be opened     |

A package produced by a different format version is refused rather than
guessed at. Re-export from the source machine.

---

## Updates

### "Check for updates" reports a failure

The updater fetches one document from `https://github.com`. A proxy or firewall
that blocks it will fail the check. Nothing else in the application is affected.

### An update is available but installing it fails

Installing requires administrator approval, because the application is
installed per machine. Declining the elevation prompt cancels the update.

If the payload fails verification, the update is refused deliberately — an
installation only accepts an update signed by the key built into it. Download
the installer from the releases page instead and verify its checksum by hand.

### The update check never offers a release candidate

Working as intended. Prereleases are published and can be installed
deliberately, but are not offered through the update check, so nobody is moved
onto one unintentionally.

### Installing an older version fails

Downgrades are refused. Scan database migrations are forward-only, so an older
binary cannot safely open a catalog a newer one has written. Uninstall first,
then install the older version — and note that if you keep your data, the older
build will still refuse to open the newer catalog.

### I updated the portable build and nothing changed

Installing an update runs the machine-wide setup executable. From a portable
copy that installs the application into `C:\Program Files` rather than
updating the folder you launched. Replace the portable folder with a newer zip
instead.

### A scan was interrupted by an update

The update replaces the running process directly, so a scan in progress does
not get to flush its state and is recovered as interrupted. Finish or cancel
scans before updating — the Install button is disabled while a scan is active.

## AI analyst

### The analyst is unavailable

It is disabled until configured, and the rest of the application is fully
functional without it. Add a provider and API key in **Settings**, then accept
the data-sharing disclosure on first use.

### The API key will not save

The key is stored in the Windows Credential Manager. On a platform with no
supported credential store the application refuses with
`SECRET_STORE_UNAVAILABLE` rather than writing the key unprotected. Keys are
capped at 512 characters.

### The analyst will not delete, move or clean up anything

It cannot, and this is structural rather than a setting. The analyst holds
three read-only interfaces and eleven query tools; no mutation tool exists for
it to call. Asking differently will not produce one. Use the Files view for
anything that changes the filesystem.

### The analyst says a list is incomplete

Results are capped per turn — 100 rows per tool, 64 KiB per result, 128 KiB and
8 tool calls per turn. Truncation happens at a row boundary and the dropped
count is reported, so a cut-off list is never presented as complete. Narrow the
question.

---

## Getting help

Export a diagnostic bundle from **Diagnostics → Export**. It contains system
information, scan errors and configuration. Paths are redacted to salted tokens
by default.

Include the version from **Settings**, the backend badge, and the Windows
edition and build.
