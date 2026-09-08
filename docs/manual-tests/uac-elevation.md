# Manual test: UAC elevation flow

Refs #29. ADR-015 ("Windows validation required", §"Windows validation
required") lists this flow as needing a real Windows run before its status can
flip from "accepted (Windows validation pending)". ADR-011 explains why: no CI
job can exercise a real UAC prompt, only compile and unit-test the code around
it. This document is that run's script.

## Purpose

Confirm, on real Windows with a real UAC prompt, that:

- consent is informed before the prompt appears;
- declining the prompt is a normal outcome, not an error;
- an unsigned build tells the user what the prompt will (and will not) say
  about the publisher, before they see it;
- the elevated read actually reads, and cleans up after itself.

## Fixture preconditions

Everything below assumes a **split-token administrator account with UAC
enabled**, run from an **unelevated** terminal — the same fixture
`helper/tests/uac_fixture.rs` checks automatically (see
`.github/runner-setup/README.md`). Confirm it before starting:

```powershell
whoami /groups | findstr /C:"S-1-5-32-544"
```

must show `BUILTIN\Administrators` with `Group used for deny only` — that is
the linked-token signature; an unfiltered admin token lists the group as
enabled instead.

```powershell
whoami /groups | findstr /C:"S-1-16-8192"
```

must show `Mandatory Label\Medium Mandatory Level` — this shell is running
unelevated.

```powershell
reg query HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System /v EnableLUA
```

must show `0x1`.

The automated equivalent of all three, run from `src-tauri`:

```powershell
$env:OMNISPACE_ASSERT_SPLIT_TOKEN_RUNNER = '1'
cargo test -p omnispace-helper --test uac_fixture -- --nocapture
```

This must pass before continuing. If it fails, it names which of the three
checks above is not met.

## Build and placement

The helper is never bundled with the app (`docs/windows-release.md` §"What is
not in the box"; `docs/USER_GUIDE.md`), so build both pieces separately, from
`src-tauri`:

```powershell
pnpm tauri build --no-bundle
cargo build -p omnispace-helper --release
```

The app binary lands as `OmniSpace AI.exe` (or `omnispace.exe` on an older
build) and the helper as `omnispace-helper.exe`, both under
`src-tauri\target\release`.

`check_helper_path` (`src-tauri/src/elevation/launch.rs`) refuses a helper
that is not a sibling of the app executable, and separately refuses any path
under `%TEMP%`/`%TMP%`, under `%LOCALAPPDATA%`, containing a `Downloads`
component, a UNC path, or a non-fixed (removable/mapped) drive. Run the build
from the clone on a fixed disk — `C:\Users\<you>\source\...` is fine, a clone
extracted into `Downloads` is not — or copy both executables into
`C:\Program Files\OmniSpace` and run from there.

## Produce a denied folder

Start a scan of a folder this account cannot fully read, so the scan records
some access-denied (Windows error 5) entries:

- `C:\Windows\System32` — its `config` subfolder is SYSTEM/Administrators-only
  and reliably denies a standard read; or
- another user's profile directory.

Open the scan's **Errors** view once it finishes — this is the only place the
elevation panel appears (`src/features/explorer/components/ErrorsView.tsx`
mounts `ElevationPanel`).

## Test 1 — consent and a successful elevated read

1. Click **Rescan elevated…**.
2. The dialog titled **"Read this folder as administrator?"** must show:
   - the exact root folder being authorised;
   - the line `<n> recorded paths under it could not be read by the current
account.` (singular wording for exactly one path);
   - the unsigned-publisher note box (see Test 3) if this build is unsigned.
3. Click **Show the Windows prompt**.
4. On the UAC prompt, expand **Show more details** and confirm the program
   location is the helper's path — the one under `target\release` from the
   build step above, not a temp copy.
5. Click **Yes**.
6. Expect the task badge to move `requesting` → `running` → `completed`, and
   the panel to read `Read N entries under this folder with administrator
rights.`
7. Open Task Manager and confirm no `omnispace-helper.exe` process remains
   once the badge reaches `completed`.

## Test 2 — cancellation

1. Repeat steps 1–3 above.
2. On the UAC prompt, click **No**.
3. Expect the task state `declined`, with the text `The prompt was declined,
so nothing was read with administrator rights. The scan is unchanged and
you can ask again.`
4. Confirm there is **no** error toast and the task does **not** reach
   `failed` — user cancellation is Win32 `ERROR_CANCELLED` (1223), returned as
   `Ok(None)` (`src-tauri/src/elevation/launch.rs`), then
   `ElevationOutcome::Declined` (`src-tauri/src/elevation/client.rs`), then
   `ElevationTaskState::Declined` (`src-tauri/src/elevation/task.rs`) — a
   normal outcome throughout, never an error.
5. Confirm the **Rescan elevated…** button re-enables and a second click
   raises a fresh prompt.

## Test 3 — unsigned-publisher warning

This build has `BUILD_IS_SIGNED = false`
(`src-tauri/src/elevation/capability.rs`), so:

1. In the dialog from Test 1, confirm the `role="note"` box reads exactly:
   > This build is not code-signed, so the Windows prompt will say the
   > publisher is unknown. Only continue if you started this scan yourself.
2. On the UAC prompt itself, confirm the banner is the yellow "unknown
   publisher" style and reads `Publisher: Unknown`.
3. Record the banner colour and the publisher line verbatim in the results.

## Test 4 (optional) — mid-run cancel

Start an elevated scan of a large denied tree, click **Cancel** while the
badge reads `running`, and confirm the task reaches `cancelled` and the helper
process is no longer running.

## What to record

Post a comment on #29 with:

- date, `winver` build number;
- the three account/fixture checks from "Fixture preconditions", plus the
  `uac_fixture` test output;
- pass/fail for each test above, with screenshot filenames;
- for any `failed` state encountered, the helper's exit code from the task's
  failure details.

## Still uncovered by this script

- Divergence between a mapped drive's linked-token behaviour and its 8.3 short
  name form.

These gaps are inherited from ADR-015's own "Windows validation required"
list and are not resolved by this document — they need their own follow-up if
they turn out to matter.
