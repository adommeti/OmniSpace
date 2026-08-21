# Release Notes

## 1.0.0-rc.1 — Release candidate

OmniSpace AI 1.0.0-rc.1 is a **release candidate**, not a general-availability
release. It is feature-complete against the V1 scope and has passed a full
adversarial architecture and security audit ([`V1_RELEASE_AUDIT.md`](V1_RELEASE_AUDIT.md)),
but three packaging and verification gaps described below are open. Evaluate it
in a test environment before deploying it broadly.

---

## Release blockers

These must be closed before a `1.0.0` tag. They are listed first because they
change what the shipped artifact actually does.

### The packaged build runs against the simulated backend

**Impact: critical. The installer does not scan real disks.**

The frontend selects its backend at build time
(`src/lib/backend/resolve.ts`): it binds to the Rust core only when
`VITE_OMNISPACE_BACKEND=tauri` is set **and** a Tauri runtime is present.
That variable is not set anywhere in the release pipeline — not in
`windows-release.yml`, not in `tauri.conf.json`'s `beforeBuildCommand`, and no
`.env` file exists. The packaged application therefore falls back to
`createMockBackend()` and presents simulated volumes and seeded sample scans.

The Rust core itself is complete and tested — 57 commands across 11 families,
with the Windows scanner suite green in CI. It is simply not wired to the
shipped window. The application is honest about it on screen: **Settings →
Backend** displays a `Simulated backend` badge instead of `Rust core`.

**Check this first.** If Settings shows `Simulated backend`, every figure in
the application is fabricated.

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
2. **Nothing is code signed.** Every install begins with a SmartScreen warning
   and a UAC prompt that reads "Unknown publisher."
3. **The NSIS installer is per-machine and requires administrator rights.**
   This is required rather than preferred: the elevation launch-site check
   refuses `%LOCALAPPDATA%`, so a per-user install would permanently foreclose
   the elevation path.

**Scanning and analysis**

4. **Long paths need both halves.** The application manifest declares
   `longPathAware`, so scanning handles paths beyond `MAX_PATH`
   unconditionally. File _operations_ additionally require the machine-wide
   `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled`, which
   Windows ships disabled, because `SHCreateItemFromParsingName` rejects `\\?\`
   prefixes and so has no extended-length escape hatch.
5. **Allocated size is never inferred.** Where the filesystem does not report
   it, the application displays `Unavailable` or a `≥` lower bound rather than
   substituting logical size. A scan's allocated total is omitted entirely
   unless every file reported one.
6. **Hard links are disclosed, not deduplicated.** Additional links are counted
   as entries and reported separately, so a subtree containing hard links does
   not silently under-report.
7. **Owner data requires the Admin scan profile** and is Windows-only. Other
   profiles leave the Owners view empty rather than guessing.
8. **Scans can only be paused during enumeration.** Once a scan reaches
   aggregation, enrichment or finalization, pause is refused.
9. **Interrupted scans are not resumable.** Crash recovery preserves and
   finalizes partial results so they stay queryable, and marks the scan Failed.
   It does not continue where the scan stopped.
10. **Last-access times, alternate data streams and compression flags are not
    collected.**

**Duplicates**

11. **Duplicate detection is read-only reporting.** No delete, move or
    quarantine action exists within the feature, nothing is preselected, and no
    copy is ever nominated as the one to keep. Act on the results through the
    Files view.
12. **Minimum file size is the only content filter.** There are no extension or
    filename filters, and subtree scoping is not exposed in the interface.
13. **Recoverable bytes count distinct files.** Hard links to the same physical
    data are not counted as reclaimable space.

**File operations**

14. **There is no undo and no restore.** Recoverability is stated before you
    commit — `NothingRemoved`, `OsRecycleBin`, `MovedElsewhere` or
    `NotRecoverable` — but recovering from the Recycle Bin or a quarantine
    folder is a manual step outside the application.
15. **There is no protected-path guard.** Nothing refuses a drive root,
    `C:\Windows` or `Program Files`. The preview and the typed confirmation for
    permanent deletion are the only safeguards.
16. **Operations are limited to 10,000 items per batch**, one batch at a time.
17. **File operations are disabled for imported scans**, which are offline
    snapshots of another machine.

**Import and export**

18. **CSV export of Files or Errors stops being correct past 1,000,000 rows.**
    The page cursor advances beyond a clamped offset and repeats the same page.
    Keep CSV exports of those two datasets under a million rows.
19. **Extension and Owner exports are top-500, not exhaustive.**
20. **Extension, Age and Owner exports honour only the scope**, not the full
    set of grid filters. Only Files and Errors exports reflect the current view
    exactly.
21. **XLSX sheets truncate at 1,048,575 rows**, a format limit. The export's
    info sheet says so and directs you to CSV.
22. **Imported scans are permanently read-only.** There is no reconciliation
    flow back to a live filesystem.
23. **Drag-and-drop import is not wired.** Use the file picker.

**AI analyst**

24. **The analyst is read-only and cannot be talked into being otherwise.** The
    boundary is enforced by the type system rather than by prompt instructions:
    the tool context carries only read interfaces, so no mutation tool exists
    to call. Eleven tools are registered, all of them queries against the scan
    index.
25. **File contents never leave the machine.** Nothing is ever opened or read.
    **Full file and folder paths, filenames, sizes, dates, owner names and SIDs
    do leave the machine** and are sent to the configured provider when the AI
    is enabled. The in-application disclosure states this before first use.
26. **An API key and an external provider are required.** The AI is off until
    configured, and the rest of the application is fully functional without it.

**Verification**

27. **Windows performance is unmeasured.** Every published benchmark figure
    comes from macOS running an in-process synthetic generator. No number in
    this project describes NTFS, Win32 enumeration, SMB or a cold cache.
28. **One Windows environment has been tested.** There is no coverage of
    Windows 10 versus 11 versus Server, of a domain-joined host, of a real SMB
    share, or of a volume without a Recycle Bin. Those code paths are written
    and reviewed; they are not exercised anywhere.
29. **Accessibility has not been verified with real assistive technology.**
    Keyboard and contrast verification was performed on macOS Chromium. No
    NVDA, JAWS or Narrator testing has been done, and Windows high-contrast
    mode and OS text scaling are unverified.

---

## What changed in this release

1.0.0-rc.1 is the first published build. It follows an eighteen-phase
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
