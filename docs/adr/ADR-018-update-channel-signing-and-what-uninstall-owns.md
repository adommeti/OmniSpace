# ADR-018: The update channel, the signature that makes it trustworthy, and what uninstall is allowed to delete

- Status: accepted (no part of this has executed on Windows; the Windows Release workflow is the only thing that can validate it)
- Date: 2026-08-21
- Phase: 19 (packaging for install, uninstall and update)

## Context

ADR-017 produced files a person can double-click and deliberately stopped
there. Three of the things it listed under "what this does not decide" turn out
to be the same decision viewed from different angles, and all three were
blocking a product that expects to ship more than once:

- Auto-update. `createUpdaterArtifacts` was off and no endpoint existed.
- Whether to ship anything signed.
- Whether `allowDowngrades` should stay at Tauri's permissive default.

A fourth problem was not in ADR-017 at all, because nobody had noticed it: the
packaged application was bound to the in-process simulation rather than to the
Rust core. `resolveDefaultBackend()` selects the real backend only when
`VITE_OMNISPACE_BACKEND=tauri` is set at build time, and no build set it. The
installer produced a convincing demo. That is the first decision below, because
an update channel that ships a demo faster is not an improvement.

## Decisions

### 1. The backend binding is a property of the build, not of the workflow

A mode file, `.env.tauri`, carries `VITE_OMNISPACE_BACKEND=tauri`, and
`beforeBuildCommand` runs `pnpm build:tauri`, which is `vite build --mode
tauri`.

The alternative was an `env:` entry in `windows-release.yml`. It was rejected
because it makes the correctness of the artifact depend on the workflow
remembering something, which is exactly how the bug happened. Anyone running
`pnpm tauri build` on any machine now gets the same binding CI gets.

The runtime guard is unchanged: `resolveDefaultBackend()` still requires a live
Tauri runtime, so a browser preview of these assets falls back to the
simulation rather than failing against an IPC channel that is not there.

`packaged-build-binding.test.ts` asserts the whole chain — the mode file exists
and says the right thing, Vite loads it for that mode and no other, and
`beforeBuildCommand` still routes through the script that selects it. The bug
was silent, so the test has to be about the plumbing rather than about a
behaviour someone would notice.

### 2. Updates come from public GitHub Releases, and the source stays private

`plugins.updater.endpoints` names one URL:
`releases/latest/download/latest.json`. The updater fetches it with no
credentials, so the releases must be public. The repository does not have to
be, and is not.

`latest.json` is written by `package-release.ps1`, not by the bundler. Tauri
emits the signed payload — a zipped installer and a detached signature — but
nothing in the bundle knows which tag it will be published under, and the
manifest has to name absolute download URLs. The tag therefore arrives as a
parameter.

### 3. The updater is asked, never automatic

There is no check on launch, no timer and no background download. The Settings
page has a button.

A storage tool that reaches the network without being asked is a support
conversation nobody wants, and it would make a second sentence necessary
everywhere the product currently says the AI analyst is the only outbound
traffic. Keeping the check explicit keeps that sentence true: with the analyst
disabled and nobody pressing the button, the application makes no outbound
connection at all.

The capability grants `updater:allow-check` and
`updater:allow-download-and-install`, not the plugin's default set. The
separate `download` and `install` halves are not reachable from the window.

### 4. Two signatures, doing two different jobs

They are routinely confused, so: the **updater key** is a minisign keypair that
signs the update payload, and it is what stops a compromised endpoint from
serving a malicious installer to an existing installation. The **Authenticode
certificate** signs the installer and the executable, and it is what stops
SmartScreen and names a publisher in the UAC prompt.

The updater key's public half lives in `tauri.conf.json`. Its private half is
`TAURI_SIGNING_PRIVATE_KEY` in CI and exists nowhere else. Losing it means no
existing installation can ever be updated again, because the public key baked
into every shipped copy will not verify anything signed by a replacement.

The Authenticode certificate arrives as a base64 PFX secret, is imported into
the runner's per-user store for the length of the job, and is named to the
bundler by thumbprint through `--config`. The thumbprint is machine-specific
rather than secret, which is why it is merged at build time instead of
committed.

Both degrade rather than fail. With no certificate the job builds unsigned and
says so in the run summary, because unsigned is the documented state of this
project until a certificate exists and a contributor without access to one must
still be able to produce a complete release. With no updater key the bundler
emits no updater artifacts, and `package-release.ps1` refuses unless
`-AllowMissingUpdater` is passed — the asymmetry is deliberate, since an
unsigned build is a known trade-off but a release that silently cannot be
updated to is a trap.

### 5. Downgrades are refused

`allowDowngrades` is `false`. ADR-017 left this open on the grounds that at
0.1.0 there was nothing to downgrade from; there is now.

The deciding reason is not installer hygiene, it is the database. Schema
migrations are forward-only, so an older binary opening a newer catalog is a
state this codebase has no path out of. Rolling back is an explicit uninstall
and reinstall, which is slow enough that the person doing it will notice what
they are agreeing to.

### 6. Prereleases are published and installable, but are not offered as updates

A tag with a semver prerelease is marked as a prerelease, and GitHub excludes
prereleases from `releases/latest`. The updater's endpoint therefore does not
see them.

This falls out of the endpoint choice rather than being engineered, but it is
the behaviour we want and so it is recorded as a decision: an RC can be handed
to someone deliberately, and nobody is moved onto one by pressing a button that
says "check for updates".

### 7. Releases are drafted automatically and published by a human

ADR-017 decision 6 said nothing is published automatically. That still holds. A
tag build now creates a **draft** release with every artifact attached, and a
draft's assets are unreachable at `releases/latest/download/...`, so no
installed copy can see it until a person presses publish.

What this removes is the manual asset upload, which is the step where a release
most easily ends up missing the one file — `latest.json` — whose absence makes
updating fail in a way nobody discovers until the next release.

### 8. Uninstall extends Tauri's own data checkbox across profiles

Tauri's generated uninstaller already asks. Its confirmation page carries a
**Delete application data** checkbox, unticked by default, and the generated
`Section Uninstall` acts on it — removing `$APPDATA\${BUNDLEID}` and
`$LOCALAPPDATA\${BUNDLEID}` when it is ticked and the run is not an update.

So the hook adds no prompt of its own. A second control asking the same
question can disagree with the first, and there is no good answer for what to
do when it does.

What the hook adds is reach. Tauri deletes the _current_ user's data, and the
install is perMachine, so the uninstaller runs elevated and
`SetShellVarContext current` resolves to whichever administrator approved the
UAC prompt — not to the people who ran the application. On a shared or managed
machine, Tauri's deletion removes nothing worth removing. The hook applies the
same deletion to every profile, enumerating `ProfileList`'s per-SID subkeys and
reading each `ProfileImagePath`.

**An earlier version of this decision was wrong, and the correction matters.**
It gated on `${Silent}`, on the stated premise that "a silent uninstall, which
is what the updater runs, must never prompt and must never delete." Tauri never
passes `/S` to the old uninstaller: when a newer installer removes a previous
version it appends `/UPDATE`, plus `/P` in passive mode, and nothing else. A
`${Silent}` guard is therefore false during an interactive upgrade, and the
prompt that version raised would have offered to wipe every profile's scan
history in the middle of what the user believed was an update. In a passive
install it would have blocked on a modal with nobody present to dismiss it.
The gate is now `$DeleteAppDataCheckboxState = 1` and `$UpdateMode <> 1`, both
parsed by the uninstaller before the hook is inserted — which is also how
Tauri's own deletion is gated.

Two smaller things the hook is careful about. It refuses to descend a reparse
point, because `RMDir /r` is plain recursion with no junction check and
relocating a multi-gigabyte data directory to another volume with `mklink /J`
is a reasonable thing for an administrator to have done. And it enumerates
`ProfileList` rather than listing the children of `ProfilesDirectory`, which is
only the default location for newly created profiles — precisely the case that
breaks on the managed images this exists for.

Credentials are still not removed. The API key is in each user's Windows
Credential Manager, encrypted with that user's key material, and an elevated
uninstaller cannot reach another account's vault.

## Consequences

- The packaged application talks to the Rust core. Every performance and
  accuracy claim about a shipped build becomes meaningful for the first time.
- Shipping a second version is now a tag, a green workflow and a click.
- Two secrets are load-bearing, and one of them — the updater private key —
  cannot be rotated without stranding every installation that already exists.
  It needs to be backed up somewhere that outlives the CI configuration.
- `createUpdaterArtifacts` is on, so a local `pnpm tauri build --bundles nsis`
  needs `TAURI_SIGNING_PRIVATE_KEY` or an explicit override. Documented in
  `docs/DEVELOPMENT.md`. This is a real cost imposed on contributors to keep
  the release path from having a mode where it quietly produces less.
- The uninstall hook is one more thing that has never run on Windows, and it
  deletes recursively when it does.

## What this does not decide

- Whether the repository itself becomes public. Only the releases must be.
- A rollback story better than uninstall-and-reinstall.
- ARM64. Every artifact is still x64.
- Whether the privileged helper is bundled. It is still not, and ADR-017's
  reasoning stands: that waits on a certificate actually existing, not on the
  configuration being ready for one.

## Status of verification

None of this has run. It was written on macOS, where no `#[cfg(windows)]` line
compiles, no NSIS script is parsed, and no installer is produced. The
PowerShell in `package-release.ps1` was not syntax-checked, because there is no
`pwsh` on the machine it was written on.

The first Windows Release run against a tag is the first evidence any of it
works, and until then every claim here is a claim about code read rather than
code run. This is the same limitation ADR-011 describes, and it applies to this
ADR more completely than to any before it.

## Revision — the uninstall hook is now parsed on every pull request (2026-08-29)

"No NSIS script is parsed" above described the state when this ADR was
written; it is no longer true. Since PR #52 the Rust (Linux) CI job runs
`makensis -V2 -WX` over `src-tauri/windows/installer-hooks.nsh` on every pull
request (step "Syntax-check the NSIS uninstall hook"), with `nsis` installed by
`.github/runner-setup/linux.sh`. `makensis` is cross-platform, so the check
needs no Windows runner.

What that changes: a syntax error or unresolved symbol in the hook now fails
the pull request instead of surfacing twenty minutes into a tagged release.

What it does not change: the check builds no installer and runs nothing. The
recursive delete the hook performs, the checkbox gating it, and everything
else in "Status of verification" still have only the Windows Release workflow
as evidence.
