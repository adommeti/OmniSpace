# Windows releases: what ships, what it needs, and how to build one

This is the release README for the Windows artifacts. It describes what a
release contains, what a machine must already have for those artifacts to work,
and what they deliberately do not do. Decisions and their reasoning are in
[ADR-017](adr/ADR-017-windows-packaging-and-release.md).

## What a release contains

> **Read this before the table.** The MSI row below describes what the
> workflow is designed to produce, not what it currently produces. The build
> runner's service account cannot reach the Windows Installer service that
> WiX's validation suite requires, so MSI generation fails and the step is
> marked `continue-on-error` (issue #46). **Releases today carry the NSIS
> installer, the portable zip and the checksum file — there is no MSI.** The
> full explanation is under [The MSI blocker](#the-msi-blocker) below.

`.github/workflows/windows-release.yml` is designed to produce four files:

| File                                      | What it is                                     | Needs admin to install    | Produced today |
| ----------------------------------------- | ---------------------------------------------- | ------------------------- | -------------- |
| `OmniSpace AI_<version>_x64_en-US.msi`    | Microsoft Installer package (WiX)              | Yes                       | **No** (#46)   |
| `OmniSpace AI_<version>_x64-setup.exe`    | Setup executable (NSIS), installs machine-wide | Yes                       | Yes            |
| `OmniSpace AI_<version>_x64-portable.zip` | The linked executable plus a README            | No — nothing is installed | Yes            |
| `SHA256SUMS.txt`                          | SHA-256 of each artifact produced              | —                         | Yes            |
| `*-setup.nsis.zip` + `.sig`               | The update payload and its minisign signature  | n/a — fetched by the app  | With a key     |
| `latest.json`                             | The update manifest the app polls              | n/a                       | With a key     |

All are x64. There is no ARM64 build.

### Secrets the release depends on

| Secret                               | Effect when absent                                                                                                                              |
| ------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| `TAURI_SIGNING_PRIVATE_KEY`          | No updater artifacts. `package-release.ps1` refuses unless `-AllowMissingUpdater` is passed. Existing installations will never see the release. |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Only needed if the key was generated with one.                                                                                                  |
| `WINDOWS_CERT_PFX_BASE64`            | Build is unsigned; the run summary says so. SmartScreen warns on every install.                                                                 |
| `WINDOWS_CERT_PASSWORD`              | Required alongside the PFX.                                                                                                                     |

The updater private key **cannot be rotated** without stranding every
installation that already exists: the public half is compiled into every
shipped copy, and a replacement key will not verify against it. Back it up
somewhere that outlives the CI configuration.

Generating a new one, for a project that has never published:

```sh
pnpm tauri signer generate -w omnispace-updater.key
```

The public half goes in `tauri.conf.json` under `plugins.updater.pubkey`; the
private half becomes the secret and is never committed.

### Publishing

A tag build drafts a GitHub release with every artifact attached. It is a
**draft**: its assets are not reachable at `releases/latest/download/...`, so
no installed copy can see it until a person publishes it. That is the human
gate ADR-017 decision 6 asked for, minus the manual asset upload.

A tag carrying a semver prerelease (`v1.0.0-rc.1`) is marked as a prerelease,
and GitHub excludes prereleases from `releases/latest` — so an RC is
installable but is never offered as an update.

Publishing a release whose `latest.json` is missing or wrong is the failure
mode to watch for: it does not break the release, it breaks the _next_ one,
and nobody discovers it until an update silently never arrives.

### The MSI blocker

The `.msi` can only be produced on Windows: WiX runs nowhere else. The NSIS
installer is cross-compilable in principle, but this project does not do that —
both come from the same Windows job, from the same compile.

## What the machine needs

- **Windows 10 or Windows 11**, x64, or a Windows Server release with the
  desktop experience. The application manifest declares Windows 10/11
  compatibility.
- **The Microsoft Edge WebView2 Runtime.** This is not optional and it is not
  bundled. See below.
- Nothing else. The Visual C++ runtime is statically linked into the executable,
  so there is no redistributable to install.

### WebView2, precisely

The entire user interface is rendered by WebView2. Without the runtime the
application exits at start-up with a WebView2 error and no window appears.

On **Windows 10 version 1803 (April 2018) and later, and on Windows 11**, the
Evergreen WebView2 Runtime is a component of the operating system and is
serviced by Windows Update. On those machines the requirement is already met.

It is commonly **absent** on:

- Windows Server images;
- LTSC, N and other reduced images;
- machines where it has been removed or blocked by policy.

How each artifact handles that:

- **MSI and setup EXE** — configured with `webviewInstallMode` set to
  `downloadBootstrapper`. The installer checks for the runtime and, if it is
  missing, silently downloads and installs it. **This requires an internet
  connection at install time.** On an offline machine with no runtime present,
  installation fails.
- **Portable zip** — carries nothing and installs nothing. If the runtime is
  missing, install it from
  <https://developer.microsoft.com/microsoft-edge/webview2/> or use one of the
  installers.

If you need an installer that works entirely offline, Tauri supports
`offlineInstaller` (embeds the WebView2 installer, roughly +127 MB) and
`fixedVersion` (embeds a pinned runtime, roughly +180 MB) in
`bundle.windows.webviewInstallMode`. Neither is used here; ADR-017 decision 4
explains why.

## Installing

### MSI or setup EXE

Both install per-machine into `C:\Program Files`, and both require
administrator rights. Silent install:

```powershell
msiexec /i "OmniSpace AI_<version>_x64_en-US.msi" /qn /norestart
# or
Start-Process ".\OmniSpace AI_<version>_x64-setup.exe" -ArgumentList "/S" -Wait
```

Uninstall through Settings → Apps, or `msiexec /x` with the same package, or the
`uninstall.exe` the NSIS installer leaves in the installation directory.

Per-machine is a deliberate choice rather than NSIS's per-user default: the
application's own elevation policy refuses to launch a privileged helper from
`%LOCALAPPDATA%`, which is where a per-user install would put it. ADR-017
decision 3 has the reasoning.

### Portable

Unzip and run. Nothing is installed and no administrator rights are needed.

Portable does not mean stateless. Wherever the executable lives, the application
writes to:

- `%LOCALAPPDATA%\dev.omnispace.app` — the location catalog, per-scan SQLite
  databases, settings. A scan of a large volume is measured in gigabytes here.
- the **Windows Credential Manager**, under the current user, if a Synthetic API
  key is configured.

Deleting the executable removes neither. Remove them by hand for a clean
machine.

## Long paths

Two different halves of the app behave differently, and the difference is worth
stating exactly.

**Scanning is unaffected by `MAX_PATH`.** The scanner addresses every file in
extended-length form (`\\?\C:\...`, `\\?\UNC\server\share\...`), which is exempt
from the 260-character limit no matter how the process or the machine is
configured. Deep trees enumerate, index, report and export correctly.

**File operations depend on a machine-wide setting.** Copy, move, rename and
recycle go through the Windows Shell (`IFileOperation`), which parses display
paths and rejects the `\\?\` prefix. For those to work past 260 characters, two
things must both be true:

1. the process declares itself long-path aware — this build does, via its
   embedded manifest; and
2. the machine has long paths enabled:

   ```
   HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled = 1 (DWORD)
   ```

   Windows ships this **off**. It can be set with Group Policy ("Enable Win32
   long paths") or directly in the registry, and it takes effect for processes
   started afterwards.

Only the first is ours to control. On a machine where the second is off,
operations on paths longer than 260 characters fail with a Windows error;
everything else keeps working.

## What is not in the box

- **Elevated writes.** The privileged helper is bundled and can enumerate a
  denied directory once elevated, but the destructive verbs (delete, move,
  copy, rename as administrator) are compiled out of every build —
  `elevated-writes` is a Cargo feature, off by default, gated on signing. See
  ADR-015 decision 5 and ADR-017 decisions 7 and 10.
- **Elevation from the portable zip.** The privileged helper is bundled with
  the MSI and NSIS installers, not with the portable zip, and it would not
  help there: `check_helper_path` refuses to launch a helper from a
  user-writable directory, which is exactly where the zip unpacks. Elevation
  is a machine-wide-install feature only.
- **Automatic update checks.** The application checks only when asked; there is
  no launch-time or scheduled check.
- **ARM64.**
- **A code signature.** See below.

## Code signing

Nothing in this repository requires a signing certificate. Building, testing and
releasing all work without one, which is the point: no contributor needs access
to a secret to produce a complete release.

The consequence is real, though, and users see it. Unsigned installers and
executables trigger a Microsoft SmartScreen warning that the publisher is
unknown; running them takes "More info" → "Run anyway". That warning is
accurate. The only evidence of provenance a release carries is `SHA256SUMS.txt`
and the commit the build names.

Signing is optional release hardening, not a build requirement. If a certificate
ever exists, it is configured in `src-tauri/tauri.conf.json` under
`bundle.windows`:

- `certificateThumbprint` — SHA-1 thumbprint of the certificate in the machine
  store;
- `digestAlgorithm` — `"sha256"`;
- `timestampUrl` — a timestamping authority, so signatures outlive the
  certificate;
- or `signCommand`, for an external signing tool such as a cloud HSM.

Signing is also the remaining gate on the privileged helper's write verbs
(ADR-015 decision 5): they require a signed binary installed machine-wide. The
machine-wide half is done.

The helper itself ships unsigned today, same as everything else in the
release, and that has a visible consequence at a different moment than the
installer's SmartScreen warning above: requesting an elevated (read-only)
scan raises its own UAC prompt, and until a certificate exists that prompt
reads "Unknown publisher." ADR-017 decision 10 has the reasoning for shipping
the file anyway — the certificate gates the destructive write verbs, which
stay compiled out regardless, not the helper's presence on disk.

## Building a release

### What the runner has to be

The runner service must run as an account that can reach the **Windows
Installer service**. WiX's linker runs the MSI validation suite through it, and
`NT AUTHORITY\NETWORK SERVICE` — the account the GitHub runner registers with
by default — cannot: every ICE action fails with "The Windows Installer Service
could not be accessed" and no `.msi` is produced. `tauri-bundler` hard-codes
`light`'s arguments, so nothing in this repository can work around it.

`.github/runner-setup/windows-runner-account.ps1` moves the service to a
dedicated non-administrator local account, which is enough: validation installs
nothing. The NSIS installer and the portable zip build fine either way.

### In CI

Run the **Windows Release** workflow — either push a `v*` tag or dispatch it
manually from the Actions tab. The optional `smoke` input installs and
uninstalls the artifacts on the runner, and needs an elevated runner to do it
(see "Verifying" below).

The workflow re-runs the entire quality gate from a clean checkout before it
packages anything: frontend lint, typecheck, format check, unit tests and audit;
`cargo fmt`, clippy and the workspace tests; the Windows scanner integration
suite; and a compile of the helper with `elevated-writes` on. Artifacts are
attached to the run and the checksums appear in the run summary.

### On a Windows machine

Prerequisites, once per machine:

- **Microsoft C++ Build Tools** — Visual Studio 2022 Build Tools with the
  "Desktop development with C++" workload (`Microsoft.VisualStudio.Workload.VCTools`).
- **Rust via rustup.** The version is pinned in `rust-toolchain.toml`; rustup
  installs it automatically. A distro or package-manager `cargo` cannot read
  that file.
- **Node.js 24 and pnpm** (`corepack enable`).
- **WebView2** — only needed to _run_ the result, not to build it.

`.github/runner-setup/windows.ps1` installs all of the above non-interactively,
and is the same script the CI runner was provisioned with. Running it is the
reproducible path; doing it by hand is the manual equivalent.

Then, from a clean checkout:

```powershell
pnpm install --frozen-lockfile
pnpm tauri build --bundles msi,nsis
./scripts/windows/package-release.ps1
```

`package-release.ps1` collects the installers, builds the portable zip, and
writes `SHA256SUMS.txt` into `dist-windows/`. It resolves the build output
directory from `cargo metadata` rather than assuming `src-tauri/target`, so it
works whether or not `CARGO_TARGET_DIR` is set — CI sets it.

The build is reproducible in the sense that matters here: the same commit, the
same pinned toolchain and the same lockfiles produce the same behaviour. It is
not bit-for-bit reproducible — timestamps and the linker see to that — so
compare behaviour and versions, not hashes, across two machines.

## Verifying

```powershell
./scripts/windows/smoke-install.ps1              # payload-level checks
./scripts/windows/smoke-install.ps1 -Full        # also installs and uninstalls
```

Without `-Full` the script re-hashes every artifact against `SHA256SUMS.txt`,
unpacks the MSI with `msiexec /a` (an administrative extraction — it validates
the package and its payload without installing anything or elevating), and opens
the portable zip to confirm it holds a real PE image whose file version matches
`tauri.conf.json`. It then prints SKIP lines naming what it did not cover.

`-Full` installs and uninstalls both installers for real and verifies that the
uninstall entry and the executable appear and then disappear. It requires an
elevated process and fails immediately without one. CI's Windows runner service
runs as `NT AUTHORITY\NETWORK SERVICE`, which is not an administrator, so the
default CI run is the first tier only.

### Checking a downloaded file by hand

```powershell
Get-FileHash .\"OmniSpace AI_<version>_x64_en-US.msi" -Algorithm SHA256
```

Compare against the matching line in `SHA256SUMS.txt`. On Linux or macOS the
file is in `sha256sum` format:

```sh
sha256sum -c SHA256SUMS.txt
```

## Publishing

The workflow deliberately does not create a GitHub release. Download the run
artifact, then, when you have looked at what is in it:

```sh
gh release create "v$VERSION" --draft --title "OmniSpace AI $VERSION" \
  dist-windows/*.msi dist-windows/*-setup.exe \
  dist-windows/*-portable.zip dist-windows/SHA256SUMS.txt
```

`--draft` on purpose. Publishing is the last human decision in the chain.

## Known gaps

- The install/uninstall tier has not yet run against an elevated runner, so
  "installs and uninstalls cleanly" is currently an untested claim rather than a
  verified one. The payload-level tier does run, and covers checksums, the MSI
  payload and the portable zip.
- Per the section above, the runner must run as a real user account or the MSI
  cannot be built at all. Until that change is made on `ghwindows01`, the
  workflow passes `-AllowMissingMsi` and releases carry only the NSIS installer
  and the portable zip. Both scripts say so loudly in their output; nothing is
  dropped quietly.
- The repository carries an MIT `LICENSE` file matching the declaration in
  `Cargo.toml`, `package.json` and the installer's copyright metadata.
- WiX and NSIS packaging is only exercised on a tag or a manual dispatch, so a
  packaging regression can sit undetected between releases. Two things are
  exercised on every pull request: compilation of the manifest into the
  binary, and a `makensis -WX` parse of `src-tauri/windows/installer-hooks.nsh`
  in the Rust (Linux) CI job. The parse catches syntax and unresolved symbols
  in the hook; it does not build or run an installer.
