# Self-hosted runner setup

CI runs on three self-hosted runners, one per operating system:

| Runner        | Labels                          | Jobs it carries                      |
| ------------- | ------------------------------- | ------------------------------------ |
| `ghlinux01`   | `self-hosted`, `Linux`, `X64`   | `Frontend`, `Rust (Linux)`           |
| `ghmacbook01` | `self-hosted`, `macOS`, `X64`   | `Rust (macOS)`                       |
| `ghwindows01` | `self-hosted`, `Windows`, `X64` | `Windows build`, `Windows benchmark` |

Each script is run **once, on its own machine**, from a clone of this
repository, as the account the runner service runs as:

```bash
./.github/runner-setup/linux.sh      # on ghlinux01
./.github/runner-setup/macos.sh      # on ghmacbook01
```

```powershell
# on ghwindows01, from an elevated PowerShell
powershell -ExecutionPolicy Bypass -File .github\runner-setup\windows.ps1
```

All three are idempotent. Re-run one after a `rust-toolchain.toml` bump, a
`packageManager` bump, or a CI failure that names a missing system library.
Neither script hard-codes a version: both read the pins out of the repository,
so they cannot drift away from what CI enforces.

`windows.ps1` fetches everything by direct download rather than through
winget: a plain Windows Server image has no winget at all, and where it does
exist it behaves badly under a service account. It also runs standalone — save
it anywhere on the runner and execute it, and it falls back to built-in pins
when it cannot find a clone above itself. It installs no Node: the Windows job
gets Node from `actions/setup-node` and pnpm from `pnpm/action-setup`, both of
which ran green on the unprovisioned box.

## Why run as the runner's own account

Rust is installed per-user on every platform, not machine-wide. That is a
deliberate trade. `dtolnay/rust-toolchain` needs write access to `RUSTUP_HOME`
to install a toolchain, so a machine-wide install would need a directory that
is both on the `PATH` and writable by the CI account — which is a standing
privilege-escalation surface on a box that executes code from pull requests.

The cost is that a per-user install under the wrong profile is invisible to the
jobs. `windows.ps1` checks this explicitly and refuses to continue on a
mismatch; if the Windows runner service still runs as the default
`NT AUTHORITY\NetworkService`, reconfigure it to a dedicated local account
before provisioning, because `NetworkService` cannot log in to run the script.

### When the Windows service runs as NETWORK SERVICE

That is the default the runner registers with, and there is no account to log
in as, so the per-user Rust install cannot be performed for it. Run the
machine-wide half instead:

```powershell
powershell -ExecutionPolicy Bypass -File windows.ps1 -MachineOnly
```

That installs what the job actually fails on — bash, PowerShell 7, MSVC,
WebView2, long paths — and leaves rustup to `dtolnay/rust-toolchain`, which
installs it into `C:\Windows\ServiceProfiles\NetworkService` on the first run
and finds it there on every run after. The cost is one slow first run.

Repointing the service at a dedicated local account is the other option, and
the better one if you want `cargo-audit` and a warm toolchain provisioned
ahead of time. Do not repoint it at an interactive administrator account: the
runner executes code from pull requests, and NETWORK SERVICE is the lower
privilege of the two.

### MSI packaging needs a real user account

`NETWORK SERVICE` is not merely inconvenient for the Windows Release workflow —
it makes half of it impossible. WiX's linker runs the MSI validation suite
(ICE01..ICE09) through the Windows Installer service, and `NETWORK SERVICE`
cannot reach it:

```
light.exe : error LGHT0217 : Error executing ICE action 'ICE01' ...
"The Windows Installer Service could not be accessed."
light.exe : error LGHT0216 : Win32 error 0x643 — Action 'ICE09' Fatal error
```

`tauri-bundler` hard-codes `light`'s arguments, so there is no `-sval` to pass
and no configuration that avoids it. No `.msi` can be produced under that
account, full stop. `msiserver` being `Stopped` with `StartMode=Manual` is
normal and is not the problem — the account is.

```powershell
# on ghwindows01, from an elevated PowerShell
powershell -ExecutionPolicy Bypass -File windows-runner-account.ps1
```

That creates a local `ghrunner` account **in `Users` only**, grants it "Log on
as a service" (which `sc.exe config` does not do for you, and whose absence
shows up as a bare error 1069), grants it Modify on the runner directory, and
repoints the service. MSI validation installs nothing, so administrator rights
are not required for it and are deliberately not granted.

Machine-wide state from `windows.ps1 -MachineOnly` — Git, PowerShell 7, MSVC,
WebView2, the system PATH, the long-path registry value — survives the change.
Per-user state does not: rustup, the cargo registry, the pnpm store, the parked
`cargo-target` directory and Tauri's downloaded WiX tools are all rebuilt in
the new profile. That costs one slow run and nothing else; every one of them is
fetched automatically.

What still will not work is the `-Full` tier of
`scripts/windows/smoke-install.ps1`, which installs and uninstalls per-machine
and needs administrator rights. That is the accepted trade: a runner that
executes pull-request code should not be an administrator, and payload-level
verification runs either way.

### The UAC fixture assertion is off by default

`helper/tests/uac_fixture.rs` (issue #29, ADR-015 "Windows validation
required") asserts that the process running the split-token/UAC peer-check
tests is actually the fixture those tests assume: a split-token administrator
— Administrators member, `EnableLUA` = 1 — holding the filtered
medium-integrity half of its token, not the elevated (full) half. Without that
shape the medium mandatory label on the pipe's security descriptor never does
anything, and a plain administrator with UAC off (or the built-in
`Administrator` account) passes every peer-check test while proving nothing.

The repository variable `OMNISPACE_SPLIT_TOKEN_RUNNER` (Settings > Secrets and
variables > Actions > Variables) set to `1` turns the test's SKIP into a hard
failure naming the actual fixture unless it is met. Leave it unset on
`ghwindows01` as provisioned:

- `NT AUTHORITY\NETWORK SERVICE` (today's default, before this runner is
  reconfigured) fails it outright — it is a service account.
- The `ghrunner` account from `windows-runner-account.ps1` above **also**
  fails it: it lives in `Users` only, by design, and must not be added to
  `Administrators` (see "Why run as the runner's own account" above).
- A service-hosted runner under an administrator account would not pass
  either. A service logon receives the unfiltered (full) token, so
  `runner_admin_fixture` would report "plain administrator (no linked
  token)" there, not "split-token administrator" — the first real run
  against such an account would confirm this.

The fixture this variable is for is an _interactive_ session of a split-token
administrator — for example a runner started with `run.cmd` inside a
logged-in session, or a dedicated validation runner set up for this purpose —
which is the same fixture `docs/manual-tests/uac-elevation.md` requires. A
green Windows job with the variable set on any other runner shape is
impossible by construction; that is the point.

## Why these runners are safe here, and when they would not be

This repository is **private**. Self-hosted runners and public repositories are
a bad combination: a pull request from a fork carries a workflow file that the
fork's author controls, and it would execute on your hardware, with your
network, against a disk these jobs deliberately keep warm between runs.

If this repository is ever made public, move CI back to GitHub-hosted runners
or gate `pull_request` runs behind an approval, before flipping the visibility.

## What is provisioned, and what CI stopped doing because of it

| Provisioned once                                                                         | Removed from every run                                                        |
| ---------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| Tauri's `-dev` libraries (`webkit2gtk-4.1`, `appindicator3`, `rsvg2`, `xdo`, `patchelf`) | `sudo apt-get update && apt-get install` of eight packages                    |
| `cargo-audit`                                                                            | `cargo install cargo-audit --locked`, compiled from source every run          |
| The pinned Rust toolchain plus `rustfmt` and `clippy`                                    | Most of what `dtolnay/rust-toolchain` did; it now finds the toolchain present |
| A cargo target directory at `~/.cache/omnispace/cargo-target`                            | `Swatinem/rust-cache`, which round-tripped the build dir through GitHub       |
| A warm pnpm store and cargo registry                                                     | `cache: pnpm`, which uploaded a store that never left the disk                |
| Windows: MSVC build tools, WebView2, Git Bash, PowerShell 7                              | Nothing — none of this was ever installable per-run                           |
| `nsis`, for the `makensis` syntax gate on the installer hook                             | Nothing — the hook was never parsed on a pull request at all                  |

The target directory lives outside the workspace on purpose. `actions/checkout`
runs `git clean -ffdx` on a workspace it finds already there, which deletes a
gitignored `target/` inside it; parked outside, it survives, and the Rust build
is incremental from one run to the next.

## Cost and scheduling notes

Self-hosted runner minutes are not billed. That is the reason CI here is no
longer subject to the Actions spending limit that blocked GitHub-hosted jobs.
The two ops workflows in [Recovery](#recovery) are the only GitHub-hosted
minutes this repository spends.

There is one runner per OS and a runner executes one job at a time, so the
`Frontend` and `Rust (Linux)` jobs queue behind each other on `ghlinux01`
rather than running side by side. The workflow's `cancel-in-progress`
concurrency group is what keeps a busy branch from building a backlog.

## Recovery

None of the three runners recovers on its own from a crash, and a runner that
loses network contact with GitHub mid-job gets killed and stays dead the same
way. Each install script now configures the OS's own restart mechanism, and
prints a one-line way to verify it:

| Script        | What it configures                                                                                                                              | Verify                                            |
| ------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------- |
| `linux.sh`    | A systemd drop-in: `Restart=always`, `RestartSec=30`                                                                                            | `systemctl show <unit> -p Restart -p RestartUSec` |
| `macos.sh`    | `KeepAlive` set to `true` in the launchd plist                                                                                                  | `launchctl list \| grep actions.runner`           |
| `windows.ps1` | `sc.exe failure` (restart, three times, one minute apart, counter resets after a day) plus `sc.exe failureflag 1` so a non-zero exit counts too | `sc.exe qfailure <service>`                       |

A restarting service does not help a machine that is asleep, powered off, or
off the network -- that is the owner's job, not the script's:

- macOS: `sudo pmset -a sleep 0 disksleep 0`
- Windows: `powercfg /change standby-timeout-ac 0`
- Linux: check the BIOS/UEFI power settings, and `systemctl mask sleep.target`
  if the distribution suspends on its own

Two workflows watch the runners themselves:

- **`.github/workflows/rerun-lost-runner.yml`** triggers when the `CI`
  workflow completes with `conclusion: failure`. It reruns the failed jobs,
  once (only on the first attempt), and only when a job's check-run
  annotations say "lost communication with the server" -- a real code failure
  is left alone. It comments on the pull request naming the runner and the
  job that was rerun.
- **`.github/workflows/runner-watchdog.yml`** runs every 30 minutes plus on
  manual dispatch. It matches every queued or in-progress job (from any
  workflow, not just CI) against the registered runners' labels, and for each
  runner that is offline with work queued for it, opens or updates an issue
  titled `Runner offline: <name>` labelled `runner-offline`. The issue is
  closed automatically, with a comment, once the runner is back online.

Setup: create a fine-grained personal access token scoped to this repository
only, with the **Administration: Read-only** permission (this also implies
read access to metadata) -- **not** `Issues: write`, because the watchdog
files issues with the workflow's own token, not the PAT. Store it as the
repository secret `RUNNER_ADMIN_TOKEN`. Without it the watchdog prints a
notice and exits green rather than failing. The PAT expires; put the expiry
on a calendar, because an expired PAT makes the watchdog go silent rather
than error.

Cost: both workflows run on GitHub-hosted `ubuntu-latest`, and a run bills a
minimum of one minute. The watchdog alone is roughly 48 runs a day, about
1,460 minutes a month; the rerun workflow adds about one minute per `CI`
completion. A private repository on the Free plan includes 2,000 minutes a
month, which is the same limit that stopped GitHub-hosted CI here before --
widen the cron to hourly if this one starts to bite.

GitHub disables `schedule`-triggered workflows after 60 days with no
repository activity. If the watchdog stops appearing in the Actions tab,
re-enable it there.

## Fallback

Nothing in the workflow hard-fails on an unprovisioned box except the missing
Tauri libraries and `nsis`, neither of which can be recovered without `sudo`.
`cargo-audit` installs itself for that run and says so in the log. If a machine
is rebuilt, re-run its script rather than letting CI limp.

The NSIS gate fails loudly by design rather than skipping itself. A check that
quietly disappears when its compiler is absent is worse than no check, because
the job still goes green and the hook still ships unparsed.
