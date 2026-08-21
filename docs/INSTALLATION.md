# Installation Guide

Covers system requirements, the available installation methods, enterprise
deployment considerations, and removal. For a walkthrough of the application
itself, see the [User Guide](USER_GUIDE.md). For problems during or after
installation, see [Troubleshooting](TROUBLESHOOTING.md).

> **Release candidate.** 1.0.0-rc.1 has open packaging gaps that affect
> installation directly: no MSI is produced, and artifacts are unsigned unless
> the build agent holds a certificate. Read
> [Release Notes](../RELEASE_NOTES.md) before deploying.

---

## System requirements

|                                |                                                                                                       |
| ------------------------------ | ----------------------------------------------------------------------------------------------------- |
| **Operating system**           | Windows 10 (1607 or later), Windows 11, Windows Server 2016 / 2019 / 2022 with the Desktop Experience |
| **Architecture**               | x64 only. There is no ARM64 build.                                                                    |
| **Runtime**                    | Microsoft Edge WebView2 — required, and not bundled                                                   |
| **.NET**                       | Not required                                                                                          |
| **Visual C++ redistributable** | Not required; statically linked                                                                       |
| **Privileges**                 | Administrator to install; the application itself runs unelevated                                      |
| **Disk (application)**         | Under 20 MB                                                                                           |
| **Disk (scan data)**           | Approximately **320 MB per million indexed objects** — see [Capacity planning](#capacity-planning)    |

Windows 10 1607 is the floor because that is the first release to honour the
`longPathAware` manifest setting the scanner depends on. Declaring support for
anything older would over-promise.

### WebView2

The entire user interface is rendered by WebView2. Without it the application
exits at start-up and **no window appears at all**.

It is present by default on Windows 10 1803 and later and on Windows 11, where
it is serviced by Windows Update. It is frequently **absent** on:

- Windows Server images
- LTSC, N and other reduced editions
- Machines where it has been removed or blocked by policy

The installer detects this and silently downloads the runtime, which **requires
an internet connection during installation**. On an offline machine with no
runtime present, installation fails. See
[Air-gapped and offline networks](#air-gapped-and-offline-networks).

---

## Choosing an installation method

|                              | Setup executable       | Portable ZIP             |
| ---------------------------- | ---------------------- | ------------------------ |
| Administrator required       | Yes                    | No                       |
| Install location             | `C:\Program Files`     | Anywhere you extract it  |
| Scope                        | Per machine, all users | Runs as the current user |
| Start Menu entry             | Yes                    | No                       |
| Installs WebView2 if missing | Yes                    | No                       |
| Appears in Apps & Features   | Yes                    | No                       |

The setup executable is the supported method. The portable build exists for
evaluation, for locked-down machines, and for running from removable media.

> **The portable build is portable, not stateless.** It still requires
> WebView2, and it still writes scan databases to your profile. See
> [Where data is stored](#where-data-is-stored).

There is **no MSI in this release**. If your deployment tooling requires one —
Group Policy software installation, or an MSI-based SCCM or Intune package —
this release cannot satisfy it.

---

## Installing

### Setup executable

1. Download `OmniSpace AI_1.0.0-rc.1_x64-setup.exe` and `SHA256SUMS.txt`.
2. **Verify the download** before running it. Artifacts are unsigned, so the
   checksum is the only provenance this release carries:

   ```powershell
   Get-FileHash ".\OmniSpace AI_1.0.0-rc.1_x64-setup.exe" -Algorithm SHA256
   ```

   Compare the result against the matching line in `SHA256SUMS.txt`. Do not
   proceed if they differ.

3. Run the installer. **Windows SmartScreen will block it** with "Windows
   protected your PC" — this is expected, because nothing in this release is
   code signed. Choose **More info → Run anyway**.
4. Accept the UAC prompt. It will read **"Unknown publisher"**, for the same
   reason.
5. The installer places the application in `C:\Program Files`, adds a Start
   Menu entry, and installs WebView2 if it is missing.

### Portable ZIP

1. Download and verify `OmniSpace AI_1.0.0-rc.1_x64-portable.zip` against
   `SHA256SUMS.txt` as above.
2. Extract it anywhere you have write access.
3. Run the executable. SmartScreen will warn on first run.

If the application starts and immediately exits with a WebView2 error, install
the [Evergreen WebView2 Runtime][webview2] and try again.

[webview2]: https://developer.microsoft.com/microsoft-edge/webview2/

### Silent installation

```powershell
& ".\OmniSpace AI_1.0.0-rc.1_x64-setup.exe" /S
```

The NSIS installer accepts the standard `/S` flag. It must still run from an
elevated context.

---

## Verifying the installation

Open **Settings** and check the **Backend** card.

![The Backend card in Settings, reporting which engine is live](images/settings.png)

| Badge                 | Meaning                                                                                               |
| --------------------- | ----------------------------------------------------------------------------------------------------- |
| **Rust core**         | Correct. The application is bound to the real scanning engine.                                        |
| **Simulated backend** | The build is bound to the in-process demo backend. Every volume, scan and figure shown is fabricated. |

A packaged installer binds to the Rust core at build time, so this should read
**Rust core**. If it reads `Simulated backend`, the build was produced without
the Tauri build mode — see [Troubleshooting](TROUBLESHOOTING.md) — and every
figure in the application is sample data rather than a measurement of your
disks.

---

## Updating

**Settings → Updates** checks for a newer version and installs it in place.

The check is manual. Nothing contacts the network on launch, on a timer, or in
the background, so an installation that never has the button pressed and never
enables the AI analyst makes no outbound connection at all.

What an update does:

1. Downloads a signed payload from the project's public releases.
2. Verifies it against a public key compiled into the installed application. A
   payload that does not verify is refused, so a compromised endpoint cannot
   serve a malicious installer to an existing installation.
3. Runs the installer, which requires **administrator approval** because the
   application is installed per machine.
4. Closes the application and reopens it on the new version. Your scan data is
   untouched.

Two behaviours worth knowing before you plan a rollout:

- **Release candidates are not offered as updates.** They are published and can
  be installed deliberately, but the update check does not surface them, so
  nobody is moved onto a prerelease by pressing the button.
- **Downgrades are refused.** Installing an older build over a newer one fails,
  because scan database migrations are forward-only and an older binary cannot
  safely open a newer catalog. Roll back by uninstalling first.

For a managed fleet, updates can be applied by deploying the new setup
executable exactly as the original was deployed; the in-application updater is
a convenience, not the only path.

> **The portable build cannot update itself.** The check works, but installing
> runs the machine-wide setup executable — which installs into
> `C:\Program Files` and leaves the portable copy you launched untouched and
> out of date. Update a portable installation by downloading the newer zip and
> replacing the folder; scan data lives outside it and is picked up again.

### Blocking the update check

The updater contacts `https://github.com` and nothing else. If outbound access
to it is blocked, the check reports a failure and the rest of the application
is unaffected.

---

## Enterprise deployment

### Privileges

The application runs `asInvoker` and never elevates itself. Administrator
rights are needed to install, not to run.

Installation is deliberately **per machine**. A per-user install into
`%LOCALAPPDATA%` is refused as an elevation launch site, so installing per-user
would permanently foreclose the privileged-helper path.

### Group Policy: enable long paths

**This is the one policy setting that materially affects the product.**

Scanning handles paths beyond the 260-character limit unconditionally. File
_operations_ do not: copy, move, rename and recycle go through the Windows
shell's `IFileOperation`, which parses display paths and rejects the `\\?\`
extended-length prefix, leaving it no escape hatch.

Without the machine-wide setting below, file operations fail on exactly the
deep trees this product exists to find:

```
HKLM\SYSTEM\CurrentControlSet\Control\FileSystem
    LongPathsEnabled  (DWORD) = 1
```

Or via Group Policy: **Computer Configuration → Administrative Templates →
System → Filesystem → Enable Win32 long paths**. A restart is required.

### Air-gapped and offline networks

The application itself works fully offline. Installation may not.

If WebView2 is already present, installation and use are entirely offline. If
it is missing, the installer's bootstrapper cannot reach Microsoft and
installation fails. Pre-stage the runtime by deploying the **Evergreen Standalone
Installer** or the **Fixed Version** runtime before rolling out OmniSpace AI.

The application does not bundle an offline WebView2 installer. Tauri supports
that packaging mode, and it is not used here — it would add roughly 127 MB to
every artifact.

### Network and firewall

**With the AI analyst disabled — which is the default — the application makes
no outbound network connections whatsoever.** Scanning, indexing, querying,
duplicate detection and report export are entirely local.

There is no telemetry, no analytics and no crash reporting anywhere in the
product, and nothing is contacted automatically. Two things can reach the
network, and only when a person asks:

| Trigger                                            | Destination             |
| -------------------------------------------------- | ----------------------- |
| **Settings → Updates**, when the button is pressed | `https://github.com`    |
| The AI analyst, when enabled and asked a question  | The configured provider |

Neither runs on a schedule or at launch.

When the AI analyst is enabled, the application talks to one destination:

|                      |                                         |
| -------------------- | --------------------------------------- |
| **Default endpoint** | `https://api.synthetic.new/openai/v1`   |
| **Requests**         | `GET /models`, `POST /chat/completions` |
| **Authentication**   | `Authorization: Bearer <key>`           |

The base URL is user-configurable and validated. It must be `https://`, except
that `http://` is permitted for a loopback address so a local model server can
be used. Embedded credentials, query strings and fragments are rejected.

**This means the endpoint can be redirected to an internal, self-hosted
OpenAI-compatible gateway**, keeping AI traffic inside your network.

What is transmitted when the AI is enabled: the user's question, the
conversation so far, and metadata drawn from the scan index — **full file and
folder paths, filenames, sizes, dates, owner names and SIDs**. What is never
transmitted: **the contents of any file.** No file is opened or read by the
analyst, and the API key never leaves the credential store.

### Deployment checklist

- [ ] Pre-stage WebView2 on Server, LTSC and N images
- [ ] Enable `LongPathsEnabled` by Group Policy
- [ ] Provision the account used for scanning with read access to the target
      trees — in-application elevation is unavailable in this release
- [ ] Decide whether the AI analyst is permitted, and if so whether it points
      at a self-hosted gateway
- [ ] Size local disk for scan databases (see below)
- [ ] Establish a checksum verification step, since artifacts are unsigned
- [ ] Decide whether the in-application update check is permitted, or whether
      updates are pushed as installer deployments
- [ ] Plan for data removal at decommission — the uninstaller's checkbox is
      unticked by default and cannot clear per-user credentials

---

## Where data is stored

Everything lives under a single directory in the user's profile:

```
%LOCALAPPDATA%\dev.omnispace.app\
  catalog.db                 saved locations, settings, AI provider config
  scans\{scan-id}.db         one SQLite database per scan
  duplicates\{run-id}.db     one database per duplicate analysis run
  imports\                   imported .omniscan packages
  cache\
  logs\
```

The API key is **not** stored here. It is held in the **Windows Credential
Manager** under the current user, service `OmniSpace AI`, key
`synthetic.api-key`. The catalog database is unencrypted and user-readable, and
holds only non-secret configuration.

### Capacity planning

A 2,000,001-row index occupies 615.3 MiB, or roughly **322 bytes per indexed
object** — about **320 MB per million files and folders**. A scan of a large
volume is measured in gigabytes. Allow transient headroom during the finalize
phase, when secondary indexes and directory rollups are built.

> This figure comes from a synthetic fixture measured on macOS. Real path
> lengths and owner-SID distributions on NTFS will move it. No performance
> figure in this project has been measured on Windows.

---

## Uninstalling

Remove the application through **Settings → Apps → Installed apps**, or by
running `uninstall.exe` from the installation directory. For the portable
build, delete the extracted folder.

The uninstaller's confirmation page carries a **Delete application data**
checkbox. It is **unticked by default**, so uninstalling keeps your scan data
unless you ask otherwise — and an update, which uninstalls the previous version
before installing the new one, never removes data regardless of the checkbox.

Ticking it removes `dev.omnispace.app` for **every user profile on the
machine**, not just the account running the uninstaller. That is deliberate: a
per-machine uninstall runs elevated, so the invoking profile is usually an
administrator's rather than the people who actually used the application.

If you leave it unticked, two things survive:

1. `%LOCALAPPDATA%\dev.omnispace.app` in its entirety — including every scan
   database, which may amount to many gigabytes.
2. The Windows Credential Manager entry holding the API key, if one was
   configured. Note that this is **per user**, so it survives a per-machine
   uninstall.

To remove them by hand afterwards, or to clear the credential the uninstaller
cannot reach:

```powershell
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\dev.omnispace.app"
cmdkey /delete:"OmniSpace AI"
```

Run these for every user profile that used the application.

> The uninstall path has been verified at the payload level only. A full
> install-and-uninstall cycle has not yet run against an elevated build agent,
> so "uninstalls cleanly" is currently a reasoned expectation rather than a
> verified result. The data-removal prompt in particular has never executed on
> Windows.
