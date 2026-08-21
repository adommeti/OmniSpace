# Release Notes

## 1.0.0-rc.1 — Release candidate

OmniSpace AI 1.0.0-rc.1 is a **release candidate**, not a general-availability
release. It is feature-complete against the V1 scope and has passed a full
adversarial architecture and security audit ([`V1_RELEASE_AUDIT.md`](V1_RELEASE_AUDIT.md)),
but the packaging and verification gaps described below are open. Evaluate it in
a test environment before deploying it broadly.

---

## Release blockers

These must be closed before a `1.0.0` tag. They are listed first because they
change what the shipped artifact actually does.

### Elevated re-scan returns no results

**Impact: high. Access-denied folders stay denied.**

Requesting elevation from the scan Errors view raises a correctly scoped UAC
prompt and launches the privileged helper, but the application never opens the
named-pipe conversation the helper implements. The session is launch-only, so
the elevated pass reports `entriesSeen: 0` and contributes nothing to the scan
(`src-tauri/src/elevation/client.rs`). Two related gaps compound it: the helper
executable is not bundled by the installer at all, so the capability probe
reports `supported: false` in any packaged build; and the privileged write
verbs are compiled out by default pending code signing.

Treat elevation as **not available** in this release. Scan with an account that
already has read access to the paths you care about.

### No MSI package

**Impact: medium. Affects deployment method, not function.**

The build runner cannot reach the Windows Installer service, which WiX requires
for its ICE validation suite, so MSI generation fails. Releases carry the NSIS
installer and the portable zip only. If your deployment tooling requires an
MSI, this release cannot satisfy it.

---

## Known limitations

Carried forward from the V1 audit, and true as shipped.

**Installation and packaging**

1. **WebView2 is required and is not bundled.** The installer uses
   `downloadBootstrapper`, so a machine without WebView2 needs internet access
   during installation. The portable zip is portable but **not**
   zero-dependency.
2. **Signing depends on the build.** Authenticode signing is configured and is
   applied when the release agent holds the certificate. A build produced
   without it is unsigned, and every install of an unsigned build begins with a
   SmartScreen warning and a UAC prompt reading "Unknown publisher." Check the
   run summary of the build a given artifact came from, or verify the file's
   digital signature in its Properties dialog.
3. **Update artifacts are only produced when the build is signed.** A release
   built without the signing key cannot be updated to, and the packaging step
   refuses to proceed unless that omission is stated explicitly.
4. **The NSIS installer is per-machine and requires administrator rights.**
   This is required rather than preferred: the elevation launch-site check
   refuses `%LOCALAPPDATA%`, so a per-user install would permanently foreclose
   the elevation path.

**Scanning and analysis**

5. **Long paths need both halves.** The application manifest declares
   `longPathAware`, so scanning handles paths beyond `MAX_PATH`
   unconditionally. File _operations_ additionally require the machine-wide
   `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled`, which
   Windows ships disabled, because `SHCreateItemFromParsingName` rejects `\\?\`
   prefixes and so has no extended-length escape hatch.
6. **Allocated size is never inferred.** Where the filesystem does not report
   it, the application displays `Unavailable` or a `≥` lower bound rather than
   substituting logical size. A scan's allocated total is omitted entirely
   unless every file reported one.
7. **Hard links are disclosed, not deduplicated.** Additional links are counted
   as entries and reported separately, so a subtree containing hard links does
   not silently under-report.
8. **Owner data requires the Admin scan profile** and is Windows-only. Other
   profiles leave the Owners view empty rather than guessing.
9. **Scans can only be paused during enumeration.** Once a scan reaches
   aggregation, enrichment or finalization, pause is refused.
10. **Interrupted scans are not resumable.** Crash recovery preserves and
    finalizes partial results so they stay queryable, and marks the scan Failed.
    It does not continue where the scan stopped.
11. **Last-access times, alternate data streams and compression flags are not
    collected.**

**Duplicates**

12. **Duplicate detection is read-only reporting.** No delete, move or
    quarantine action exists within the feature, nothing is preselected, and no
    copy is ever nominated as the one to keep. Act on the results through the
    Files view.
13. **Minimum file size is the only content filter.** There are no extension or
    filename filters, and subtree scoping is not exposed in the interface.
14. **Recoverable bytes count distinct files.** Hard links to the same physical
    data are not counted as reclaimable space.

**File operations**

15. **There is no undo and no restore.** Recoverability is stated before you
    commit — `NothingRemoved`, `OsRecycleBin`, `MovedElsewhere` or
    `NotRecoverable` — but recovering from the Recycle Bin or a quarantine
    folder is a manual step outside the application.
16. **There is no protected-path guard.** Nothing refuses a drive root,
    `C:\Windows` or `Program Files`. The preview and the typed confirmation for
    permanent deletion are the only safeguards.
17. **Operations are limited to 10,000 items per batch**, one batch at a time.
18. **File operations are disabled for imported scans**, which are offline
    snapshots of another machine.

**Import and export**

19. **CSV export of Files or Errors stops being correct past 1,000,000 rows.**
    The page cursor advances beyond a clamped offset and repeats the same page.
    Keep CSV exports of those two datasets under a million rows.
20. **Extension and Owner exports are top-500, not exhaustive.**
21. **Extension, Age and Owner exports honour only the scope**, not the full
    set of grid filters. Only Files and Errors exports reflect the current view
    exactly.
22. **XLSX sheets truncate at 1,048,575 rows**, a format limit. The export's
    info sheet says so and directs you to CSV.
23. **Imported scans are permanently read-only.** There is no reconciliation
    flow back to a live filesystem.
24. **Drag-and-drop import is not wired.** Use the file picker.

**AI analyst**

25. **The analyst is read-only and cannot be talked into being otherwise.** The
    boundary is enforced by the type system rather than by prompt instructions:
    the tool context carries only read interfaces, so no mutation tool exists
    to call. Eleven tools are registered, all of them queries against the scan
    index.
26. **File contents never leave the machine.** Nothing is ever opened or read.
    **Full file and folder paths, filenames, sizes, dates, owner names and SIDs
    do leave the machine** and are sent to the configured provider when the AI
    is enabled. The in-application disclosure states this before first use.
27. **An API key and an external provider are required.** The AI is off until
    configured, and the rest of the application is fully functional without it.

**Verification**

28. **Windows performance is unmeasured.** Every published benchmark figure
    comes from macOS running an in-process synthetic generator. No number in
    this project describes NTFS, Win32 enumeration, SMB or a cold cache.
29. **One Windows environment has been tested.** There is no coverage of
    Windows 10 versus 11 versus Server, of a domain-joined host, of a real SMB
    share, or of a volume without a Recycle Bin. Those code paths are written
    and reviewed; they are not exercised anywhere.
30. **Accessibility has not been verified with real assistive technology.**
    Keyboard and contrast verification was performed on macOS Chromium. No
    NVDA, JAWS or Narrator testing has been done, and Windows high-contrast
    mode and OS text scaling are unverified.

---

## What changed in this release

### The packaged application now talks to the Rust core

Earlier builds of this release candidate bound the interface to the in-process
simulation, because the packaged build never set the variable that selects the
real backend. Installers presented sample volumes and fabricated scans.

The binding now comes from a build mode rather than from CI configuration, so
any `tauri build` — on a developer's machine or on the build agent — produces
an application wired to the real scanner. **Settings → Backend** reports which
engine is live; it should read `Rust core`.

### Updating no longer means downloading an installer

**Settings → Updates** checks for a newer version and installs it. The check is
manual: nothing contacts the network on launch, on a timer, or in the
background, so with the AI analyst disabled the application still makes no
outbound connection unless you press the button.

Updates are cryptographically signed, and an installation only accepts a
payload signed by the key whose public half is compiled into it. Release
candidates are published and installable but are deliberately **not** offered
as updates, so nobody is moved onto a prerelease by checking for one.

Installing an update requires administrator approval, because the application
is installed per machine, and it **closes and reopens the application**. Finish
or cancel any running scan before updating: the update terminates the process
directly, so a scan in progress does not get the chance to flush its state and
is recovered as interrupted on the next launch.

### Downgrades are refused

Installing an older build over a newer one now fails. Scan database migrations
are forward-only, so an older binary cannot safely open a newer catalog.
Rolling back means uninstalling first.

### Uninstalling can now remove your data across every profile

The uninstaller's **Delete application data** checkbox is unticked by default,
so uninstalling keeps scan history and an update never discards it. Ticking it
now removes the data for **every user profile on the machine**, where
previously it removed only the elevating administrator's — which on a shared
machine was usually nothing at all.

Stored API keys are held per user in Windows Credential Manager and are not
removed by that step.

### First release

2.0.0-rc.1 is the first published build. It follows an eighteen-phase
development programme; the final phase was an adversarial architecture and
security audit across 22 categories, recorded in
[`V1_RELEASE_AUDIT.md`](V1_RELEASE_AUDIT.md).

Three defects were found and fixed in that audit, each with a regression test
that fails when the fix is reverted:

- **Operation lifecycle race.** A completed operation announced its terminal
  state before leaving the active-session map, so a client acting on the event
  it had just received could be told the operation was still running.
- **CSV disclosure-block injection.** A control character in a disclosure value
  could break out of its comment line. Values are now folded to a single line
  before neutralisation, in that order.
- **Corrupt imported databases.** A structurally damaged `.omniscan` database
  could be installed and queried. Imports now run `PRAGMA quick_check(1)`
  before installation, and all connections set `trusted_schema = OFF`.

---

## Upgrade notes

None. This is the first release.

---

## Reporting problems

Include the redacted diagnostic bundle from **Diagnostics → Export**. Paths are
replaced with salted tokens unless you explicitly opt to include them, and the
salt is never written into the bundle.
