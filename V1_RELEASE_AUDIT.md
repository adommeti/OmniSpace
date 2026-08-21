# V1 Release Audit

> **This is a point-in-time record, not a description of the current build.**
> It reports what was true at `c1df0dc` on 2026-08-20 and is kept unedited so
> the review can be audited against what it actually reviewed. Findings have
> been acted on since — notably the packaged build's backend binding, update
> channel, signing and uninstall behaviour, recorded in
> [ADR-018](docs/adr/ADR-018-update-channel-signing-and-what-uninstall-owns.md).
> For the state of the current release, read
> [RELEASE_NOTES.md](RELEASE_NOTES.md).

Adversarial review of OmniSpace AI before declaring V1 complete. The brief was
to act as a hostile reviewer across 22 categories, fix what is Critical or
High, fix Medium findings that are low-risk and clearly correct, and write the
rest down rather than quietly carrying them.

|                         |                                                                                                                       |
| ----------------------- | --------------------------------------------------------------------------------------------------------------------- |
| Date                    | 2026-08-20                                                                                                            |
| Branch                  | `feat/phase-18-v1-audit` (stacked on `feat/windows-release-pipeline`, PR #45)                                         |
| Base reviewed           | `c1df0dc`                                                                                                             |
| Rust reviewed           | ~48,000 lines across `src-tauri/src` and `src-tauri/helper/src`                                                       |
| Frontend reviewed       | ~29,000 lines across `src/`                                                                                           |
| Findings                | 3 fixed (1 High, 2 Medium), 5 recorded as accepted risk                                                               |
| Gate at time of writing | Rust fmt/clippy/test green, frontend lint/typecheck/format/test green, Windows build job green (CI run `32441643563`) |

**A word on what this audit is worth.** The _reading_ below was all done on
macOS. No `#[cfg(windows)]` line in this repository compiles on this machine, so
every Windows-specific judgement here started as a claim about _code read_, not
code run. The Windows CI job is the only gate that executes any of it (ADR-011);
it has since passed on this branch, which promotes the fixes from reviewed to
verified but does not promote the wider Windows surface — one self-hosted
machine is the whole of the coverage. Category 20 exists to keep that
distinction honest, and it is why the final recommendation is still not an
unqualified yes.

---

## Pass / fail by category

Legend: **PASS** — examined, no finding. **FIXED** — finding found and fixed in
this phase. **RISK** — finding accepted and documented, not fixed.

| #   | Category                                           | Verdict            | Note                                                                                                                                                                                                                                                                                                                    |
| --- | -------------------------------------------------- | ------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1   | Unbounded memory / task / channel growth           | PASS · RISK-4      | Both scan queues are `sync_channel` with real backpressure; admission is capped, previews are bounded by count _and_ TTL. One unbounded cache remains (RISK-4).                                                                                                                                                         |
| 2   | React over-fetching / giant DOM                    | PASS               | `FilesGrid` is virtualised via `@tanstack/react-virtual`; page sizes are bounds-checked against `MAX_PAGE_SIZE` at module load; `staleTime` set, `refetchOnWindowFocus` off, polling conditional on a scan actually being active.                                                                                       |
| 3   | SQLite contention / query plans / migration safety | PASS               | WAL + `busy_timeout` + a dedicated retry layer; migrations are forward-only, sequence-validated, and each runs in its own transaction. Query plans are measured, not assumed (`docs/BENCHMARKS.md`).                                                                                                                    |
| 4   | Long-path and Unicode                              | PASS               | `WinPath` works in `\\?\` form internally and keeps a separate display form; the app manifest declares `longPathAware` and `src-tauri/tests/windows_manifest.rs` asserts it on every platform.                                                                                                                          |
| 5   | UNC / mapped-drive assumptions                     | PASS               | UNC is handled explicitly (`\\?\UNC\`), and UNC paths are correctly treated as having no Recycle Bin.                                                                                                                                                                                                                   |
| 6   | Reparse loops and hard-link double counting        | PASS               | Three independent loop guards (self-ancestor, inside-scan-root, process-wide followed-set) plus a depth cap; unknown surrogate tags are never followed. Hard links are **disclosed, not silently deduplicated** — `HardLinkStats` reports the double-counted bytes.                                                     |
| 7   | Allocated-size mislabeling                         | PASS               | `allocated_unknown_count` is threaded through every report and every AI tool result, and the AI prompt forbids presenting a partial allocated sum as a total.                                                                                                                                                           |
| 8   | Owner SID resolution performance                   | PASS · RISK-4      | Process-wide cache; transient failures deliberately not cached; **the lock is released before the `LookupAccountSidW` call**, so a slow domain controller does not serialise the scan.                                                                                                                                  |
| 9   | Duplicate false positives / changed-file races     | PASS               | Identity + size + mtime revalidation before action; duplicate group bytes are reported as _recoverable_, and the AI is forbidden from nominating which copy to keep.                                                                                                                                                    |
| 10  | File-operation TOCTOU                              | PASS               | Every item is revalidated against the live filesystem immediately before mutation, keyed on the 24-byte volume-serial + file-id identity, which is the only check that catches a byte-identical impostor. Covered by `a_file_replaced_after_the_scan_is_not_deleted_under_its_old_identity`.                            |
| 11  | Permanent-delete fallback                          | PASS               | The strongest result in the audit. Recycle **refuses** on a volume with no Recycle Bin rather than letting `FOF_ALLOWUNDO` quietly become a permanent delete, and permanent delete deliberately bypasses the Shell so it is exactly what it says.                                                                       |
| 12  | SMB quarantine collision / permissions             | PASS               | Quarantine requires the destination to be on the same share as every item (a server-side rename, which cannot half-succeed); collisions go through the same explicit policy as every other operation.                                                                                                                   |
| 13  | Malicious `.omniscan`                              | **FIXED** (F-3)    | Entry allowlisting by _raw_ stored name, duplicate rejection, per-entry caps counted on decompressed bytes. Gap found and closed: a structurally damaged database was installed successfully.                                                                                                                           |
| 14  | CSV / XLSX injection                               | **FIXED** (F-2)    | Data cells were already correct, and XLSX is structurally immune. Gap found and closed in the CSV disclosure preamble.                                                                                                                                                                                                  |
| 15  | Tauri capability over-permission                   | PASS               | `capabilities/default.json` grants `core:default` and nothing else — no `fs`, `shell`, or `opener` plugin permission exists to abuse. CSP has no `unsafe-eval` and no remote origin.                                                                                                                                    |
| 16  | Elevation-helper abuse                             | PASS               | The helper refuses the device namespace, caller-supplied `\\?\` prefixes, alternate data streams, reserved device names, traversal, embedded NUL, wildcards, and trailing dots/spaces — before opening any handle. Launch-site checks refuse `%LOCALAPPDATA%`, `%TEMP%`, Downloads, non-siblings and removable volumes. |
| 17  | API-key leakage                                    | PASS               | Key lives in the OS credential store, is wrapped in `SecretString`, travels as a bearer header, and is asserted absent from status payloads and provider messages. Base URLs reject embedded credentials, query strings and non-HTTP(S) schemes.                                                                        |
| 18  | Prompt injection through filenames / paths         | PASS               | Rule 8 of the system prompt names the vector explicitly; context is delivered as a JSON _value_, not interpolated prose, with a test that a hostile folder name lands quoted. The prompt is documented as not being the security boundary — category 19 is.                                                             |
| 19  | AI accidental access to mutation service           | PASS               | The strongest structural guarantee in the codebase. `AiToolContext` holds three narrow read traits and has no field through which `OperationManager` is reachable, so a mutating tool cannot be _written_ without changing the type first.                                                                              |
| 20  | Windows behaviour claimed only from mocks          | PASS · RISK-1      | Correctly disclosed in `CONTRIBUTING.md`, `docs/BENCHMARKS.md` and ADR-011. The Windows build job has now passed on this branch, so this phase's changes are gate-verified, and the pipeline now records which Windows it built on. One machine is still the whole of the coverage (RISK-1).                            |
| 21  | Accessibility / responsive regressions             | PASS               | 249 frontend tests pass, including axe scans over each surface.                                                                                                                                                                                                                                                         |
| 22  | Installer / runtime assumptions                    | **RISK-2, RISK-3** | Honest about WebView2 and about "portable ≠ zero-dependency". Still incomplete: no MSI is produced yet, and nothing is code signed.                                                                                                                                                                                     |

---

## Findings fixed in this phase

### F-1 · High · Terminal operation events were emitted before the session was retired

**Where:** `src-tauri/src/operations/service.rs`, `OperationManager::run`

**Evidence.** The finishing sequence was: write the terminal state to the
catalog → **emit the terminal `State` event** → remove the operation from the
in-memory `sessions` map. But `delete` and `cancel` both key off that map:

```rust
if self.sessions.lock()…contains_key(operation_id) {
    return Err(AppError::validation(
        "OPERATION_RUNNING",
        "Cancel the operation before removing its journal entry",
    ));
}
```

So between the emit and the removal there is a window in which a subscriber has
been told an operation is `Completed` and the service still describes it as
running.

**Impact.** A user whose UI has just enabled "remove from journal" on a
completed batch clicks it and is told _"Cancel the operation before removing its
journal entry"_ — about an operation that is finished and has nothing to cancel.
`cancel` is wrong in the mirror image: it succeeds on a batch that has already
terminated. This was not theoretical; it is what made
`the_journal_survives_the_operation_and_can_be_removed_afterwards` fail on the
Linux CI runner for run `32438793294`, where the scheduler happened to widen the
window.

**Fix.** Retire the session _before_ announcing the terminal state. This is safe
because the catalog row already carries the final state and counters at that
point, so `get`/`list` return the same answer with or without the session
present.

**Regression test.**
`file_operations::a_finished_operation_is_deletable_the_instant_its_terminal_event_is_delivered`
uses a sink that attempts the delete from _inside_ `emit` — i.e. at the exact
instant the UI would act. Reintroducing the bug fails it in 0.02 s,
deterministically, rather than by timing luck the way the old polling test did.

### F-2 · Medium · A disclosure value could break out of the CSV comment preamble

**Where:** `src-tauri/src/import_export/report/csv.rs`, `write_preamble`

**Evidence.** The module claimed that every untrusted string "and the disclosure
values themselves" passes through `neutralise` "before RFC 4180 quoting is
applied". Data cells did. Preamble lines got `neutralise` but never
`quote_field`, and `neutralise` only inspects the _first_ character. One
embedded newline therefore ends the comment line early and starts a fresh line
that carries no `#`, was never offered to `neutralise` as a first character, and
is read by a spreadsheet as data.

Two preamble values can carry one. `Scan root` is a filesystem path, and NTFS
permits `\n` in a name (a share exported by a non-Windows server permits more);
`Active filters` embeds the user's own search text verbatim via
`describeFilterLabels`.

**Impact.** The single defence the file exists to provide — no cell a
spreadsheet will evaluate as a formula — was bypassable through the disclosure
block. Low likelihood, because the strongest vector is a path the user chose
themselves; but the failure is silent and lands in a file that gets emailed.

**Fix.** `single_line` folds every control character to a space, applied
_before_ `neutralise` so a payload that becomes leading text is still caught.
Quoting is deliberately not the fix here: a preamble value is not a field, so
quoting would add visible quote marks and leave the line break intact.

**Regression tests.** `a_disclosure_value_cannot_break_out_of_its_comment_line`
asserts every preamble line still starts with `#` given a hostile scan root and
a hostile filter label, plus `single_line_folds_every_control_character…`.

### F-3 · Medium · A structurally damaged `.omniscan` database imported successfully

**Where:** `src-tauri/src/import_export/import.rs`, `src-tauri/src/db/scan_db.rs`

**Evidence.** Import validated the SQLite header magic and the schema, and
`check_core_tables` even rejects a file that defines `nodes` as a view — the
malicious-schema vector had clearly been considered. But header magic proves
sixteen bytes and says nothing about the b-trees behind them. With a 4,000-row
database and a single corrupted page in the middle of the node data, the import
**succeeded**:

```
called `Result::unwrap_err()` on an `Ok` value: ImportedScan {
    scan_id: ScanId("import-1a02236edd2-000"), display_name: "Data (D:)",
    file_count: 3998, logical_bytes: 4093952, partial: false }
```

**Impact.** The user gets a scan in their list that claims 3,998 files and
errors every time they open it, with no way to connect the failure back to the
package they imported. SQLite discovers the damage lazily, mid-query, long after
the import reported success.

**Fix, in two parts.**

1. `PRAGMA quick_check(1)` on the staged database before it is installed,
   reported as `IMPORT_DB_CORRUPT` — "The scan database in this package is
   damaged and was not imported". `quick_check` rather than `integrity_check`
   keeps the cost proportional to a check rather than to a second import.
2. `PRAGMA trusted_schema = OFF` on every scan-database connection. A `.omniscan`
   file arrives from outside the machine, and SQLite's guidance for that case is
   that the schema of an untrusted file is attacker-supplied data. Verified to
   take effect rather than being silently ignored — an unknown pragma is a
   no-op in SQLite, so this was checked directly: SQLite 3.53.2, `trusted_schema`
   1 → 0. It costs nothing here because our schema is plain tables and indexes.

**Regression test.**
`import_export::a_package_whose_database_is_structurally_damaged_is_rejected_before_installation`,
which also asserts the catalog is left empty — a rejected package must not
register a scan the user can open.

### Partially addressed · The pipeline did not record which Windows it built on

The Windows Release workflow reported the runner identity and the Windows
Installer service state, but never the OS itself, so "tested on Windows …" was a
claim with no evidence anywhere in CI. The report step now prints the caption,
version, build number and architecture into both the log and the job summary.
This is why the "Tested Windows versions" section below is thinner than it
should be: **the evidence starts being collected from the next run, not
retroactively.**

---

## Remaining risks

These are not fixed. They are listed here rather than in a commit message
because they should be visible in the release notes.

### RISK-1 · Low · Windows coverage is one job on one machine — RESOLVED for this branch

**Cleared 2026-08-21.** The Windows build job passed on this branch (CI run
`32441643563`, completed 03:18 UTC), alongside Rust (Linux), Rust (macOS) and
the frontend job. That is the gate ADR-011 names, so this phase's changes are
Windows-verified: F-3's `trusted_schema` and `quick_check` changes touch every
scan-database open on every platform, and they compiled and ran there.

What this does _not_ clear, and what keeps the risk open at Low: the job
compiles and tests Windows code on a single self-hosted machine. It is not
coverage of Windows 10 vs 11 vs Server, of a domain-joined host, of a real SMB
share, or of a volume without a Recycle Bin. Those paths are written and
reviewed; they are not exercised anywhere.

The original wording of this risk — that the audit was a code review rather than
a validation — was accurate when written and is no longer. It is kept here
rather than deleted so the sequence stays legible.

### RISK-2 · High · No MSI is produced, and the runner is still `NETWORK SERVICE`

_Tracked as [#46](https://github.com/adommeti/OmniSpace/issues/46)._

The most recent Windows Release run (`c1df0dc`, 2026-08-21) reports:

```
runner identity: NT AUTHORITY\NETWORK SERVICE
elevated: False
msiserver: state=Stopped startMode=Manual account=LocalSystem
```

WiX's linker runs the ICE validation suite through the Windows Installer
service, which `NETWORK SERVICE` cannot reach, so `light.exe` fails with
`LGHT0217`/`LGHT0216`. The remedy is written and committed
(`.github/runner-setup/windows-runner-account.ps1`) but **has not been run on
ghwindows01**. Until it is, the MSI step is `continue-on-error` and the release
ships NSIS + portable only. ADR-017 decision 9 records the underlying point:
MSI packaging is a property of the runner account, not of this repository.

### RISK-3 · Medium · Nothing is code signed

_Tracked as [#47](https://github.com/adommeti/OmniSpace/issues/47), with [#26](https://github.com/adommeti/OmniSpace/issues/26) for the helper consequence._

Both the NSIS installer and the portable executable are unsigned. Users get a
SmartScreen warning. This is a deliberate, documented choice for open-source
local development (ADR-017 decision 7), not an oversight — but it is a real
first-run experience cost and it is also the gate on the `elevated-writes`
helper configuration ever shipping.

### RISK-4 · Low · Two unbounded-in-principle caches

_Tracked as [#49](https://github.com/adommeti/OmniSpace/issues/49)._

`Win32SidResolver`'s SID→name map and the process-wide followed-reparse-target
set both grow without eviction for the life of a scan. Neither is a practical
problem — one is bounded by the number of distinct principals on the volume, the
other by the number of directory reparse points — and both are correctness
mechanisms whose bound _is_ the point. Recorded so that a future change that
makes either key unbounded (per-file rather than per-principal) is recognised as
a regression rather than a tuning question.

### RISK-5 · Low · Windows performance is entirely unmeasured

_Tracked as [#48](https://github.com/adommeti/OmniSpace/issues/48)._

Restating what `docs/BENCHMARKS.md` already says, because it belongs in a
release audit: no number anywhere in this project describes Windows. No NTFS, no
`FindFirstFileEx`, no `GetNamedSecurityInfo`, no SMB, no WebView2, no cold
cache. Owner enrichment uses a mock and is a floor on engine overhead, not a
forecast — the real cost is domain-controller round trips, a different kind of
cost rather than a larger one. Nothing in CI benchmarks anything, and nothing
diffs two benchmark reports.

---

## Benchmark summary

From `docs/BENCHMARKS.md`, run 2026-08-17 against the 2,000,001-row synthetic
fixture (seed 2026, batch size 2,000 — the shipped default). **Apple M5 Pro,
macOS 27.0, `rustc 1.97.1`, release profile.** Not re-run for this audit; no
change in this phase touches a query plan or an index.

| Measurement                               |           Value |
| ----------------------------------------- | --------------: |
| DB write throughput                       |   43,085 rows/s |
| Write wall clock                          |          46.4 s |
| Finalize (6 indexes + rollup + `ANALYZE`) |          16.2 s |
| Resulting DB file size                    |       615.3 MiB |
| Process RSS after the full query set      |       426.7 MiB |
| Owner enrichment (mock enricher)          | 475,916 nodes/s |

Query set, p50 / p95 over 20 runs, post-finalize:

| Query                                  | p50 (ms) | p95 (ms) |
| -------------------------------------- | -------: | -------: |
| age buckets (root)                     |   408.93 |   412.34 |
| extension breakdown (subdir)           |   368.31 |   891.23 |
| search name contains 'report' (page 1) |   222.77 |   549.92 |
| owner stale ranking (root)             |   212.35 |   214.50 |
| extension breakdown (root)             |   122.85 |   123.47 |
| top 100 files (subdir)                 |     5.75 |     6.08 |
| children of root (size desc, 100)      |     2.56 |     2.74 |
| scope summary (root)                   |     0.02 |     0.02 |

**Every figure is a warm-cache, post-finalize figure.** A scan still running has
no secondary indexes and no planner statistics; ADR-003 records the gap
concretely — the subtree CTE measured 3.25 s without `idx_nodes_dir_parent`
versus 0.047 s with it. Do not quote these for a partial scan, and see RISK-5
before quoting them for Windows at all.

---

## Tested Windows versions and environments

**This section is weaker than it should be, and that is itself a finding.**

|                           |                                                                                                                  |
| ------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| Windows CI runner         | `ghwindows01` — self-hosted, labels `self-hosted, Windows, X64`                                                  |
| Runner service account    | `NT AUTHORITY\NETWORK SERVICE`, not elevated (as of `c1df0dc`)                                                   |
| OS caption / build        | **Not recorded.** Instrumentation added in this phase; first data point arrives on the next Windows Release run. |
| Windows Installer service | `msiserver` present, `state=Stopped startMode=Manual account=LocalSystem`                                        |
| Verified on this branch   | Windows build job **passed** — CI run `32441643563`, 2026-08-21 03:18 UTC.                                       |

There is exactly one Windows machine in the loop, and no coverage of Windows 10
vs 11 vs Server, of a domain-joined machine, of a real SMB share, or of a
volume without a Recycle Bin. The code paths for those are written and
reviewed; they are not exercised.

---

## Installer artifacts

From the last green Windows Release run (`4106eab`, run `32406333350`):

| Artifact                                              |    Size | Status                             |
| ----------------------------------------------------- | ------: | ---------------------------------- |
| `OmniSpace AI_0.1.0_x64-setup.exe` (NSIS, perMachine) | 4.81 MB | Produced                           |
| `OmniSpace AI_0.1.0_x64-portable.zip`                 | 6.92 MB | Produced                           |
| `SHA256SUMS.txt`                                      |       — | Produced, both entries re-verified |
| `OmniSpace AI_0.1.0_x64_en-US.msi`                    |       — | **Not produced** (RISK-2)          |

Verification that did run: checksums re-hashed against `SHA256SUMS.txt`; the
portable zip validated to contain exactly one executable, a real PE image
reporting version 0.1.0, with its README rendered (no unsubstituted `{{…}}`
placeholders) and still stating the WebView2 dependency. Three checks reported
an honest SKIP rather than a pass: MSI administrative extraction, and both
halves of the `-Full` install/uninstall tier, which needs an elevated runner.

---

## Known limitations

Carried into the release notes as-is:

1. **WebView2 is required and is not bundled.** The installer uses
   `downloadBootstrapper`, so a machine without WebView2 needs internet access
   during install. The portable zip is **not zero-dependency** and does not
   claim to be.
2. **No MSI.** NSIS and portable only, until the runner account changes.
3. **Nothing is code signed.** Expect SmartScreen.
4. **NSIS installs per-machine and needs administrator.** This is required, not
   preferred: `check_helper_path` refuses `%LOCALAPPDATA%` as an elevation
   launch site, so a per-user install would permanently foreclose ADR-015's
   elevation path.
5. **Long paths need both halves.** The manifest declares `longPathAware`, but
   `IFileOperation` still requires the machine-wide
   `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled`, because
   `SHCreateItemFromParsingName` rejects `\\?\` prefixes and so has no
   extended-length escape hatch.
6. **The AI is read-only and cannot be talked into being otherwise.** No
   mutation tool exists to call. File contents never leave the machine; only
   metadata and aggregates are sent.
7. **Windows performance is unmeasured** (RISK-5).
8. **One Windows environment is tested**, and its OS build is not yet on record.

---

## Final release recommendation

**Do not tag V1 yet. Ship it as a pre-release once two things are true.**

The engineering is in better shape than most of this document's length
suggests. Several categories are not merely adequate but are the strongest
version of the thing: recycle refuses rather than silently permanently deleting
(11); the AI's read-only guarantee is a _type_ rather than a convention (19);
reparse loops have three independent guards (6); hard links and unknown
allocated sizes are disclosed rather than quietly rounded away (6, 7). The three
defects found were real but narrow, and all three are fixed with tests that were
each verified to fail when the bug is put back.

What blocks a V1 tag is not code quality. It is that **the release still cannot
produce its own release artifacts**. One of the two original blockers has since
cleared:

1. **Run `.github/runner-setup/windows-runner-account.ps1` on ghwindows01**, then
   re-run the Windows Release workflow and confirm the MSI builds. Until then
   RISK-2 stands and the artifact set is incomplete. **Still open — this is the
   one thing standing between here and a taggable release.**
2. ~~Get a green Windows build job on this branch.~~ **Done** — CI run
   `32441643563`. The fixes in this phase are gate-verified on Windows.

After the first, the temporary scaffolding from Phase 17 comes out (the branch
`push` trigger, `continue-on-error` on the MSI step, and the `-AllowMissingMsi`
arguments in the workflow — the switches themselves are documented behaviour and
stay), and this document's installer table gets an MSI row with a real size.

Code signing (RISK-3) and Windows performance measurement (RISK-5) are real
gaps, but they are **known, documented, and reasonable to ship a 0.1 with** —
provided the release notes say so plainly, which is what the Known limitations
section above is for.
