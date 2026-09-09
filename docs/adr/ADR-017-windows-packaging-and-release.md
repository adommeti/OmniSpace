# ADR-017: Two installers, one manifest setting that actually matters, and what "portable" is not allowed to mean

- Status: accepted (install/uninstall verified only at the payload level; see decision 8)
- Date: 2026-08-20
- Phase: 17 (Windows CI, MSI/NSIS, portable artifact, release readiness)

## Context

Every phase up to here produced something that runs on a developer's machine
under `pnpm tauri dev`, or a binary that CI linked with `--no-bundle` and then
threw away. Nothing produced a file a person could double-click. Phase 17's job
is to close that gap, and closing it turns out to be less about bundling —
`tauri build` does that — than about four questions the bundler asks and that
nobody had answered.

**Where does the app install to?** The answer is not cosmetic. ADR-015's
elevation design refuses to launch the privileged helper from `%LOCALAPPDATA%`,
`%TEMP%`, `Downloads` or a removable volume, because an unsigned binary in a
user-writable directory can be swapped before the UAC prompt is answered.
NSIS's default install mode is per-user, into `%LOCALAPPDATA%`. Shipping that
default would have installed the application into the one directory its own
elevation policy is written to reject.

**Does the shipped binary handle long paths?** The scanner does — every path in
`src/scan/windows/path.rs` is extended-length (`\\?\C:\...`), which is exempt
from `MAX_PATH` regardless of anything else. It was easy to assume that settled
it. It does not. `src/operations/windows.rs` reaches `IFileOperation` through
`SHCreateItemFromParsingName`, and the Shell parses _display_ paths: it rejects
the `\\?\` prefix outright. Copy, move, rename and recycle therefore have no
extended-length escape hatch, and on a process that is not declared long-path
aware they fail at 260 characters — on precisely the deep trees this product
exists to find. The manifest `tauri-build` embeds by default does not declare
it.

**What does the app need at runtime that the installer does not contain?** The
WebView2 runtime renders the entire interface. On current Windows 10 and 11 it
is an OS component; on Server images, LTSC images and policy-stripped machines
it frequently is not.

**And what is a release, procedurally?** CI's Windows job takes between 13 and
36 minutes on the self-hosted runner without bundling at all. Adding WiX and
NSIS to the pull-request gate would have made the slowest check slower still,
for output nobody looks at on a pull request.

## Decisions

### 1. Two workflows: a fast gate and an authoritative build

`ci.yml`'s `Windows build` job is unchanged in character. It remains the only
job that compiles `#[cfg(windows)]` code, runs the Windows integration suite and
type-checks the helper's `elevated-writes` configuration, and it still links
with `--no-bundle` so a pull request fails in minutes rather than in an hour.

`.github/workflows/windows-release.yml` is the authoritative build. It re-runs
the entire gate from a clean checkout — the frontend quality gate, `cargo fmt`,
clippy, the workspace tests, the Windows integration tests, the helper's
feature-on compile — and only then bundles. It is triggered by `workflow_dispatch`
and by a `v*` tag, never by a pull request.

The duplication of the frontend gate is deliberate and is the one part of it
that is not redundant: this is the only place `pnpm lint`, `typecheck`,
`format:check` and `test` run against a _Windows_ checkout. That immediately
found a real problem — Git for Windows checks out CRLF by default and Prettier's
`endOfLine` default is `lf`, so `format:check` fails on Windows for files that
are correct everywhere else. `.gitattributes` now normalises to LF, which is a
fix the repository needed and had no way to discover before.

What this split gives up: WiX and NSIS packaging is only exercised on a tag or
a manual dispatch, so a packaging regression can sit undetected between
releases. Compilation of the manifest into the binary is _not_ in that category
— that happens on every pull request, in the `--no-bundle` link.

### 2. The application manifest is ours, and it declares `longPathAware`

`build.rs` now passes `windows/omnispace.manifest` to
`tauri_build::WindowsAttributes::app_manifest` instead of accepting the default.
The file carries four things: the Common Controls v6 dependency copied verbatim
from Tauri's default (dropping it is how a Tauri app loses `tauri-plugin-dialog`'s
native file pickers), an explicit `asInvoker` execution level, Windows 10/11
compatibility, and `longPathAware`.

`longPathAware` is the reason the file exists — see the Shell/`MAX_PATH` finding
above. It is also only half of the requirement: the other half is the machine's
`HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled`, which
Windows ships off and which the app has no business turning on. So the honest
claim is "scanning is unaffected by `MAX_PATH`; file operations are unaffected
on a machine where long paths are enabled", and that is what
`docs/windows-release.md` says.

`tests/windows_manifest.rs` asserts all four properties from the same
`include_str!` the build script uses, and runs on every platform. That matters
more than the usual test: the manifest is Windows-only configuration that a
macOS or Linux developer can delete with no local signal (ADR-011), and its
failure mode — the Shell refusing a path months later — is invisible in CI. The
`include_str!` in `build.rs` is unconditional rather than `cfg(windows)`-gated
for the same reason: a renamed manifest is a compile error everywhere, not a
silently dropped setting on the one platform nobody builds locally.

The first version of this shipped a manifest that was correct in every
property listed above and still broke every Windows binary in the workspace.
Its prose used `--` as an em dash inside an XML comment, which XML forbids. The
linker embedded it without complaint, the content assertions passed, and the
Windows job failed with

```text
The application has failed to start because its side-by-side configuration is
incorrect. (os error 14001)
```

The lesson is not "be careful with punctuation". It is that the manifest has
exactly one consumer, the side-by-side loader, and that a manifest which
asserts the right things and cannot be parsed is worse than no manifest at all.
`tests/windows_manifest.rs` therefore now has a structural half — no `--`
inside a comment, every comment terminated, `assemblyIdentity` present and
first, its version tracking the crate's — alongside the content half. Each of
those was verified to fail when its bug is reintroduced. No XML parser was
added: one dependency for one file is a poor trade, and these checks target the
ways this file has actually been broken.

The `assemblyIdentity` requirement came out of the same investigation.
Tauri's default manifest omits it and works, because a lone Common Controls
dependency is a shape Windows has always tolerated; a manifest that also
carries `compatibility`, `trustInfo` and `windowsSettings` is a full
application manifest and is held to the documented schema, whose first rule is
that `assemblyIdentity` comes first.

The `asInvoker` line deserves its own note. It is the default in the absence of
a `trustInfo` section, so it changes no behaviour. It is there so that a build
that started asking for `requireAdministrator` would be a one-line diff in a
file with a test watching it, rather than an invisible collapse of ADR-015's
entire premise.

### 3. NSIS installs per-machine

`bundle.windows.nsis.installMode` is `perMachine`. The installer now requires
administrator rights and the application lands in `C:\Program Files`.

This costs something real: a user without administrator rights on their own
machine cannot use the setup executable. They can use the portable zip.

It buys consistency with the MSI, which is per-machine, and — the deciding
reason — it keeps the install location out of `%LOCALAPPDATA%`. A per-user
install would put the application in a directory that `check_helper_path` in
`src/elevation/launch.rs` refuses as a launch site, which would mean the default
installation of the product could never, in any future phase, use the elevation
path the product was designed around. That is not a trade-off worth making to
save a UAC prompt at install time.

### 4. WebView2: download the bootstrapper

`webviewInstallMode` is `downloadBootstrapper` — Tauri's default, adopted
explicitly rather than by omission. The installers check for the runtime and
fetch it silently if it is missing, adding nothing to the download.

`offlineInstaller` (+127 MB) and `fixedVersion` (+180 MB) were both considered
and rejected for V1. `fixedVersion` in particular would move responsibility for
WebView2 security patches from Windows Update to us, which for a project that
does not yet sign its binaries is an obligation we would not meet. The cost of
the choice is that an installer run on a machine with no internet access and no
WebView2 present fails; `docs/windows-release.md` names that case, and the
offline options are documented there as the answer for anyone who needs them.

### 5. The portable artifact ships, and is not called zero-dependency

`scripts/windows/package-release.ps1` zips the linked executable with a
`README.txt`. The executable really is self-contained in the ways that usually
matter: the frontend is compiled into it and the Visual C++ runtime is
statically linked (`build.windows.staticVCRuntime`, Tauri's default), so the zip
contains exactly one file plus its documentation.

It is not zero-dependency and the README says so in a heading. It requires the
WebView2 runtime, which it does not carry and will not install. It is also not
stateless: scan databases and the catalog live in `%LOCALAPPDATA%\dev.omnispace.app`
and the Synthetic API key lives in the Windows Credential Manager, neither of
which is removed by deleting the executable. Both facts are in the README rather
than discovered by a user wondering where 40 GB went.

### 6. Checksums are generated; nothing is published automatically

`SHA256SUMS.txt` covers every staged artifact, in `sha256sum -c` format —
lowercase hex, two spaces, bare filename, LF endings, no BOM. Each of those
details is load-bearing: a UTF-8 BOM or a CR ends up inside the first filename
and makes every line fail to verify on Linux.

The workflow uploads the directory as a run artifact and prints the checksums to
the run summary. It does not create a GitHub release, does not push a tag and
does not upload anything to a public URL. Publishing is a human action with a
documented command, because an automated release is an outward-facing
publication and this pipeline has never run to completion yet.

### 7. Code signing is optional hardening — and the gate for `elevated-writes`

No signing certificate is required to build, test or release from this
repository, and none is configured. Unsigned artifacts trigger SmartScreen
warnings, which are accurate: nothing about the file proves who produced it
except the checksum and the commit it names.

Tauri's signing configuration (`certificateThumbprint`, `digestAlgorithm`,
`timestampUrl`, `signCommand`) is documented in `docs/windows-release.md` as
what to set if a certificate ever exists. Signing is not merely cosmetic for
this product: ADR-015 decision 5 gates the helper's privileged write verbs on
the binary being signed _and_ installed machine-wide. Decision 3 above delivers
the second half. Signing is the remaining precondition, which is why it is
recorded here rather than in a wishlist.

### 8. Smoke tests are tiered, and the skipped tier says what it did not cover

`scripts/windows/smoke-install.ps1` has two tiers because they need different
privileges.

The first always runs and needs nothing: every artifact named in
`SHA256SUMS.txt` is re-hashed, the MSI is unpacked with `msiexec /a` (an
administrative extraction, which validates the package and its payload without
installing or elevating), and the portable zip is opened and checked for a real
PE image whose file version matches `tauri.conf.json` and a README with no
unrendered placeholders.

The second installs and uninstalls both installers for real, and is `-Full`
only. The Windows runner service account is `NT AUTHORITY\NETWORK SERVICE`,
which is not an administrator, so a per-machine install cannot succeed there.
Rather than quietly test less than the name suggests, the script prints explicit
SKIP lines naming what went unverified — the same convention
`tests/windows_scanner.rs` already uses. `-Full` on a non-elevated process is a
hard failure, not a silent downgrade.

This is why this ADR's status says the install/uninstall path is verified only
at the payload level. It is a stated gap, not an assumption.

### 9. MSI packaging is a property of the runner account, not of this repository

The first end-to-end run got as far as WiX and stopped there. `candle`
succeeded; `light` failed every ICE action from ICE01 to ICE09 with "The
Windows Installer Service could not be accessed", then Win32 `0x643`. WiX runs
the MSI validation suite through the Windows Installer service, and
`NT AUTHORITY\NETWORK SERVICE` — the account the GitHub runner registers with
by default — cannot reach it. `tauri-bundler` hard-codes `light`'s arguments,
so there is no `-sval` and no configuration in this repository that avoids the
validation pass.

That makes this machine state, and it is fixed the way every other provisioning
problem here is fixed: with a script.
`.github/runner-setup/windows-runner-account.ps1` moves the runner service onto
a dedicated local account **in `Users` only**. Validation installs nothing, so
the smallest identity that can talk to the installer service is the right one;
putting the runner in `Administrators` would also have worked and would also
have meant pull-request code running as an administrator, which is not a trade
worth making for a packaging step.

Until that runs, `-AllowMissingMsi` lets a release be built without an MSI.
That switch exists so the omission is a decision with a name rather than an
empty directory: it prints "This release is incomplete" in the packaging
output, and every MSI check in the smoke script reports SKIP with its reason.
The NSIS installer and the portable zip are unaffected and build under either
account.

### 10. The helper ships as a sidecar, unsigned, and only for the read-only verb

Decision 7 gates `elevated-writes` on a signed binary. It says nothing about
whether the helper _file_ ships at all, and this ADR originally read those as
the same question — see "What this does not decide" below, which said
bundling "stays true until there is a certificate." It does not. The two
questions are reversed here because conflating them had a real cost: issue
#27 shipped a working pipe client with nothing installed for it to talk to.
`tauri.conf.json` declared no `externalBin` and no helper resource,
`check_helper_path` found nothing, and elevation reported itself unsupported
in every packaged build — unconditionally, whether or not a certificate was
anywhere near the picture.

The helper now ships as a Tauri sidecar. `pnpm helper:sidecar` resolves the
host build triple and produces
`src-tauri/binaries/omnispace-helper-<target-triple><exe-suffix>`;
`tauri.conf.json` names it under `bundle.externalBin` as
`"binaries/omnispace-helper"`, and Tauri appends the triple and suffix at
bundle time. Decision 3's per-machine NSIS and MSI installs already place the
main executable in `C:\Program Files`; a sidecar installs beside it, which is
exactly the location `helper_path_beside` and `check_helper_path`
(`src/elevation/launch.rs`) already required and every other location was
already refused for. No runtime check changes: the same location bans that
make the portable zip refuse elevation, below, were already correct before
this decision and remain so after it. What changes is that a file now exists
for the acceptance branch of that check to find.

What ships is the read-only surface, and nothing wider. `elevated-writes` is
a Cargo feature, off by default, and this decision does not touch it, enable
it, or open a path to enabling it without its own review. ADR-015 decision 5
gates the destructive _verbs_ on signing; nothing in the code, before or
after this decision, ties that gate to the file's presence. A default build's
operation enum still has exactly one variant, `EnumerateDir` — a `Delete`
request still fails to deserialize, because the variant does not exist in the
binary — so the file this decision bundles is the same file that could not
delete anything before it was bundled.

The honest cost is a prompt, not a new vulnerability class. Until a
certificate exists, requesting the elevated (read-only) scan raises a UAC
prompt reading "Unknown publisher." That is stated plainly because it is the
real cost of this decision, not because it is a large one: decision 5's
concern about an unsigned binary in a user-writable directory is about
substituting a _write_ payload before the prompt is answered, and does not
apply to a verb that can only enumerate. Waiting for a certificate would not
have changed where the file sits — only its signature — so there is no
security property left on the table by shipping now.

Two things this decision does not change, both deliberate. `elevated-writes`
stays compiled out, gated on signing exactly as ADR-015 decision 5 and
decision 7 above already required. And the portable zip gains nothing: it
unpacks to a user-writable location, `check_helper_path` refuses to launch a
helper from one, and that refusal is the security design working, not a gap
this decision happens to leave open.

## Consequences

- A tag or a manual dispatch produces three installable artifacts and a checksum
  file from a clean Windows checkout. `.msi` generation happens on Windows and
  can happen nowhere else, which is a WiX constraint, not a choice.
- Pull-request feedback time is unchanged.
- The default installation is per-machine, so the product's own elevation policy
  can accept it. Users without administrator rights get the portable zip.
- One machine-wide setting the app cannot control — `LongPathsEnabled` — bounds
  what file operations can do, and is documented rather than papered over.
- Packaging regressions can hide between releases. The mitigation is that
  releases are dispatched, not accidental, and the dispatch runs the whole gate.
- The Windows runner's working tree is reused across runs, so `.gitattributes`
  alone does not fix line endings that were already checked out wrong. The
  release workflow renormalises the tree explicitly, which touches every tracked
  file and therefore makes each release build a clean compile.
- Nothing here is signed, so nothing here can enable `elevated-writes`.
- MSI packaging depends on the runner's identity. A runner that cannot reach
  the Windows Installer service produces a release that is missing an artifact,
  loudly.
- Every machine-wide install now carries the helper, so the read-only elevated
  scan actually works instead of reporting itself unsupported — and every use
  of it shows an "Unknown publisher" UAC prompt until a certificate exists.
  That prompt is decision 10's stated cost, not a defect to fix here.

## What this does not decide

- ~~Whether to ship the privileged helper beside the application. It is still
  not in any bundle: `tauri.conf.json` declares no `externalBin` and no helper
  resource, so `check_helper_path` finds nothing and elevation reports itself
  unavailable. That stays true until there is a certificate.~~ Decided, and
  reversed, by decision 10 above: the certificate gates `elevated-writes`, not
  the file, so the file ships now. The line above was this ADR's original
  position and is left visible, struck through, because a reader who only
  remembers "bundling waits on a certificate" should land here and see that it
  no longer does, and why.
- Auto-update. `createUpdaterArtifacts` is off and no update endpoint exists.
- ARM64 Windows. Every artifact here is x64.
- Whether `allowDowngrades` should stay at Tauri's permissive default. At 0.1.0
  with no published release to downgrade from, there is nothing to decide yet.
