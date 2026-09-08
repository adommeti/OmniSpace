<#
.SYNOPSIS
  Provisions ghwindows01 -- the self-hosted runner that carries the Windows job.

.DESCRIPTION
  The Windows job is the only one in this workflow that compiles a single line
  of `#[cfg(windows)]` code (ADR-011, CONTRIBUTING.md), and the heaviest to
  provision: it needs a real `bash`, PowerShell 7, and the MSVC toolchain.

  Everything is fetched by direct download rather than through winget. A plain
  Windows Server image has no winget at all, and where it does exist it behaves
  badly under a service account -- neither is a dependency worth having on the
  one machine that gates Windows correctness.

  Runs standalone: save it anywhere on the runner and execute it from an
  elevated PowerShell. It reads the toolchain pins out of the repository when
  run from a clone, and falls back to the values below when it is not.

      powershell -ExecutionPolicy Bypass -File windows.ps1

  Idempotent -- each component is skipped when already present.

.PARAMETER Force
  Proceed even when this session's account differs from the runner service's.
#>
[CmdletBinding()]
param([switch]$Force, [switch]$MachineOnly)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

function Say  { param($m) Write-Host "`n==> $m" -ForegroundColor Cyan }
function Note { param($m) Write-Host "    note: $m" -ForegroundColor Yellow }
function Ok   { param($m) Write-Host "    $m" -ForegroundColor Green }
function Die  { param($m) Write-Host "`nerror: $m" -ForegroundColor Red; exit 1 }

# Fallbacks for a standalone run. When this script sits in a clone they are
# overwritten from the repository, so the two cannot drift.
$rustChannel = '1.97.1'

if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
        ).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
  Die 'run this from an elevated PowerShell -- the build tools and the long-path setting are machine-wide'
}

$repoRoot = $null
if ($PSScriptRoot) {
  $candidate = Join-Path $PSScriptRoot '..\..'
  if (Test-Path (Join-Path $candidate 'rust-toolchain.toml')) { $repoRoot = (Resolve-Path $candidate).Path }
}
if ($repoRoot) {
  $rustChannel = (Select-String -Path (Join-Path $repoRoot 'rust-toolchain.toml') -Pattern '^\s*channel\s*=' |
                  Select-Object -First 1).Line -replace '.*"([^"]+)".*', '$1'
  Say "Reading pins from the clone at $repoRoot"
} else {
  Say "Running standalone; using built-in pins"
}
Say "Target: rust $rustChannel"

# ---------------------------------------------------------------------------
# Account check.
#
# Rust is installed per-user on purpose: `dtolnay/rust-toolchain` writes into
# RUSTUP_HOME to install a toolchain, and a machine-wide writable directory on
# the PATH is a privilege-escalation surface on a box that runs code from pull
# requests. The cost is that a per-user install under the wrong profile is
# invisible to the jobs -- hence this check.
# ---------------------------------------------------------------------------
$svc = Get-CimInstance Win32_Service -Filter "Name LIKE 'actions.runner.%'" -ErrorAction SilentlyContinue |
       Select-Object -First 1
if ($MachineOnly) {
  Say 'Machine-only run: installing the machine-wide half, skipping Rust'
  Note 'CI will install rustup and the pinned toolchain itself on the first run'
} elseif ($svc) {
  $runAs = $svc.StartName
  Say "Runner service '$($svc.Name)' runs as $runAs; this session is $env:USERDOMAIN\$env:USERNAME"
  if ($runAs -and ($runAs.Split('\')[-1] -ine $env:USERNAME) -and -not $Force) {
    Die @"
this session ($env:USERDOMAIN\$env:USERNAME) is not the runner's account
($runAs), so a per-user Rust install here would be invisible to CI.

If that is NT AUTHORITY\NETWORK SERVICE there is nothing to log in as, and the
straightforward answer is to skip the Rust half entirely:

    powershell -ExecutionPolicy Bypass -File windows.ps1 -MachineOnly

That installs everything the job is actually failing on -- bash, pwsh, the MSVC
toolchain -- and leaves rustup to dtolnay/rust-toolchain, which installs it into
the service profile on the first run and finds it there on every run after.

The alternatives are to repoint the service at a real local account and re-run
this as that account, or -Force if Rust is already visible to $runAs.
"@
  }
} else {
  Note 'no actions.runner.* service found -- cannot confirm this session matches the runner account'
}

$tmp = Join-Path $env:TEMP 'omnispace-provision'
New-Item -ItemType Directory -Force -Path $tmp | Out-Null

function Get-File {
  param([string]$Uri, [string]$OutFile)
  Write-Host "    downloading $(Split-Path $OutFile -Leaf) ..."
  $pp = $ProgressPreference; $ProgressPreference = 'SilentlyContinue'
  try { Invoke-WebRequest -Uri $Uri -OutFile $OutFile -UseBasicParsing }
  finally { $ProgressPreference = $pp }
}

function Invoke-Installer {
  param([string]$Path, [string[]]$Arguments, [int[]]$OkExit = @(0, 3010))
  $p = Start-Process -FilePath $Path -ArgumentList $Arguments -Wait -PassThru
  if ($p.ExitCode -notin $OkExit) { Die "$(Split-Path $Path -Leaf) failed (exit $($p.ExitCode))" }
  if ($p.ExitCode -eq 3010) { Note 'installer requests a reboot; finish provisioning first, then reboot' }
}

function Add-MachinePath {
  param([string]$Dir)
  $cur = [Environment]::GetEnvironmentVariable('Path', 'Machine')
  if ($cur -split ';' -notcontains $Dir) {
    [Environment]::SetEnvironmentVariable('Path', "$cur;$Dir", 'Machine')
    Ok "added $Dir to the machine PATH"
  }
  if ($env:PATH -split ';' -notcontains $Dir) { $env:PATH = "$env:PATH;$Dir" }
}

# ---------------------------------------------------------------------------
# Git for Windows.
#
# This is what the current CI failure is: the workflow's toolchain-pin steps are
# `shell: bash`, and the job died with "bash: command not found" before it
# reached any Rust.
#
# Installed with PathOption=Cmd and an explicit `Git\bin` entry rather than
# PathOption=CmdTools. CmdTools would put all of Git's `usr\bin` on the system
# PATH, where its find.exe and sort.exe shadow the Windows ones for every
# process on the box. `Git\bin` holds bash, sh and git and nothing else.
# ---------------------------------------------------------------------------
Say 'Git for Windows (supplies the bash the workflow needs)'
$gitBin = "$env:ProgramFiles\Git\bin"
if (Test-Path (Join-Path $gitBin 'bash.exe')) {
  Ok 'already installed'
} else {
  $rel = Invoke-RestMethod 'https://api.github.com/repos/git-for-windows/git/releases/latest' -UseBasicParsing
  $asset = $rel.assets | Where-Object { $_.name -match '^Git-.*-64-bit\.exe$' } | Select-Object -First 1
  if (-not $asset) { Die 'could not find a 64-bit Git for Windows installer in the latest release' }
  $exe = Join-Path $tmp $asset.name
  Get-File -Uri $asset.browser_download_url -OutFile $exe
  Invoke-Installer -Path $exe -Arguments @(
    '/VERYSILENT', '/NORESTART', '/NOCANCEL', '/SP-', '/CLOSEAPPLICATIONS', '/o:PathOption=Cmd'
  )
  Ok "installed $($rel.tag_name)"
}
Add-MachinePath $gitBin

# ---------------------------------------------------------------------------
# PowerShell 7.
#
# Mandatory and easy to miss: GitHub's default shell for a Windows job is
# `pwsh`, not the Windows PowerShell 5.1 that ships with the OS. Every `run:`
# step in the Windows job that does not name a shell -- the clippy runs, the
# tests, the Tauri build -- resolves to `pwsh` and cannot launch without it.
# It is a second failure hiding behind the bash one, on the same job.
# ---------------------------------------------------------------------------
Say 'PowerShell 7 (the default shell for Windows jobs)'
$pwshExe = "$env:ProgramFiles\PowerShell\7\pwsh.exe"
if (Test-Path $pwshExe) {
  Ok "already installed ($(& $pwshExe -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'))"
} else {
  # The MSI is fetched and run directly rather than through
  # aka.ms/install-powershell.ps1. That bootstrapper reports success without
  # waiting for msiexec to finish, which is how a box ends up with this script
  # claiming PowerShell 7 is installed while the runner still cannot find pwsh.
  # msiexec invoked this way is synchronous and returns a real exit code.
  $rel = Invoke-RestMethod 'https://api.github.com/repos/PowerShell/PowerShell/releases/latest' -UseBasicParsing
  $asset = $rel.assets | Where-Object { $_.name -match '^PowerShell-.*-win-x64\.msi$' } | Select-Object -First 1
  if (-not $asset) { Die 'could not find a win-x64 MSI in the latest PowerShell release' }
  $msi = Join-Path $tmp $asset.name
  Get-File -Uri $asset.browser_download_url -OutFile $msi
  # Quoted by concatenation, not by an escape: PowerShell escapes with a
  # backtick, and the C-style \" that looks right here is a parse error.
  $quotedMsi = '"' + $msi + '"'
  Invoke-Installer -Path 'msiexec.exe' -Arguments @('/i', $quotedMsi, '/quiet', '/norestart', 'ADD_PATH=1')
  if (-not (Test-Path $pwshExe)) {
    Die "the PowerShell 7 MSI reported success but $pwshExe does not exist"
  }
  Ok "installed $($rel.tag_name)"
}
Add-MachinePath "$env:ProgramFiles\PowerShell\7"

# ---------------------------------------------------------------------------
# MSVC build tools. The linker every Rust build on this box shells out to.
# The workload has to be named explicitly -- a default Build Tools install
# carries no C++ compiler at all.
# ---------------------------------------------------------------------------
Say 'Visual Studio 2022 Build Tools (MSVC + Windows SDK)'
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$haveMsvc = (Test-Path $vswhere) -and
            (& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
if ($haveMsvc) {
  Ok 'already installed'
} else {
  $exe = Join-Path $tmp 'vs_BuildTools.exe'
  Get-File -Uri 'https://aka.ms/vs/17/release/vs_BuildTools.exe' -OutFile $exe
  Note 'this one takes several minutes and prints nothing while it works'
  Invoke-Installer -Path $exe -Arguments @(
    '--quiet', '--wait', '--norestart', '--nocache',
    '--add', 'Microsoft.VisualStudio.Workload.VCTools', '--includeRecommended'
  )
  Ok 'installed'
}

# ---------------------------------------------------------------------------
# WebView2 runtime. What a Tauri build links its shell against. Present by
# default on Windows 11 and evergreen Windows 10, absent on Server images.
# ---------------------------------------------------------------------------
Say 'WebView2 runtime'
$wv2Key = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
if (Test-Path $wv2Key) {
  Ok 'already installed'
} else {
  $exe = Join-Path $tmp 'MicrosoftEdgeWebview2Setup.exe'
  Get-File -Uri 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $exe
  Invoke-Installer -Path $exe -Arguments @('/silent', '/install')
  Ok 'installed'
}

# ---------------------------------------------------------------------------
# Rust. Per-user, under the runner's own account -- see the account check.
# `dtolnay/rust-toolchain` would install this itself, but doing it here is what
# turns that step into a one-second no-op on every future run.
# ---------------------------------------------------------------------------
$cargoBin = "$env:USERPROFILE\.cargo\bin"
if ($MachineOnly) {
  Say 'Rust: skipped (-MachineOnly)'
  Note 'dtolnay/rust-toolchain installs rustup into the runner account profile on first use'
} else {
Say "Rust toolchain $rustChannel"
if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) {
  $init = Join-Path $tmp 'rustup-init.exe'
  Get-File -Uri 'https://win.rustup.rs/x86_64' -OutFile $init
  & $init -y --profile minimal --default-toolchain none --no-modify-path
  if ($LASTEXITCODE -ne 0) { Die "rustup-init failed (exit $LASTEXITCODE)" }
  $env:PATH = "$cargoBin;$env:PATH"
}
$rustup = (Get-Command rustup -ErrorAction SilentlyContinue).Source
if (-not $rustup) { $rustup = "$cargoBin\rustup.exe" }
& $rustup toolchain install $rustChannel --profile minimal --component rustfmt --component clippy
& $rustup default $rustChannel
Add-MachinePath $cargoBin
}

# ---------------------------------------------------------------------------
# Long paths. Not cosmetic: node_modules plus a cargo target directory under
# the runner's `_work\OmniSpace\OmniSpace` path clears 260 characters easily,
# and the error it produces names a file rather than the limit.
# ---------------------------------------------------------------------------
Say 'Long path support'
Set-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' `
                 -Name 'LongPathsEnabled' -Value 1 -Type DWord
& "$gitBin\git.exe" config --system core.longpaths true
Ok 'enabled for Windows and for git'

# ---------------------------------------------------------------------------
# Service recovery. The runner's Windows Service Control Manager entry has no
# failure actions configured out of the box, so a crash or a runner that loses
# contact with GitHub just stays stopped. `sc.exe failure` sets three restart
# actions with a one-minute delay each and a counter that resets after a day;
# `failureflag` makes a non-zero exit count as a failure too, not just a crash
# -- without it only a crash triggers the actions above.
# ---------------------------------------------------------------------------
if ($svc) {
  Say 'Service recovery (restart after a crash or a lost connection)'
  & sc.exe failure $svc.Name reset= 86400 actions= restart/60000/restart/60000/restart/60000 | Out-Null
  if ($LASTEXITCODE -ne 0) { Die "sc.exe failure failed (exit $LASTEXITCODE)" }
  & sc.exe failureflag $svc.Name 1 | Out-Null
  if ($LASTEXITCODE -ne 0) { Die "sc.exe failureflag failed (exit $LASTEXITCODE)" }
  Ok 'restart 60s after each of three failures; counter resets after a day'
} else {
  Note 'no actions.runner.* service; run config.cmd --runasservice first, then re-run this script'
}

# ---------------------------------------------------------------------------
# Persistent build cache. `actions/checkout` runs `git clean -ffdx` on a
# workspace it finds already there, so an in-workspace target/ does not survive
# to the next run; parked here it does, and the build goes incremental.
# ---------------------------------------------------------------------------
if ($MachineOnly) {
  Say 'Persistent cargo target directory: skipped (-MachineOnly)'
  Note 'the workflow step creates it under whichever profile the runner uses'
} else {
  Say 'Persistent cargo target directory'
  New-Item -ItemType Directory -Force -Path "$env:USERPROFILE\.cache\omnispace\cargo-target" | Out-Null
  Ok "$env:USERPROFILE\.cache\omnispace\cargo-target"
}

# ---------------------------------------------------------------------------
# Verification. Checks the things the job actually failed on, not a version
# banner: an install that landed but never reached the PATH is the failure mode
# worth catching here rather than in CI.
# ---------------------------------------------------------------------------
Say 'Verification'
$fail = @()
$checks = @(
  @{ Cmd = 'bash'; Why = 'the workflow shell: bash steps' },
  @{ Cmd = 'pwsh'; Why = 'the default shell for every unqualified run: step' },
  @{ Cmd = 'git';  Why = 'actions/checkout' }
)
if (-not $MachineOnly) {
  $checks += @{ Cmd = 'rustc'; Why = 'the Rust build' }
  $checks += @{ Cmd = 'cargo'; Why = 'the Rust build' }
}
foreach ($t in $checks) {
  $found = Get-Command $t.Cmd -ErrorAction SilentlyContinue
  if ($found) { Ok "$($t.Cmd) -> $($found.Source)" }
  else { $fail += "$($t.Cmd) is NOT on PATH (needed for $($t.Why))" }
}

if (-not $MachineOnly) {
  $rustcPath = (Get-Command rustc -ErrorAction SilentlyContinue).Source
  if (-not $rustcPath) { $rustcPath = "$cargoBin\rustc.exe" }
  $rustcVersion = (& $rustcPath --version) -split ' ' | Select-Object -Index 1
  if ($rustcVersion -ne $rustChannel) { $fail += "rustc is $rustcVersion but the pin is $rustChannel" }
  else { Ok "rustc $rustcVersion matches the pin" }
}

if ((Test-Path $vswhere) -and (& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationVersion)) {
  Ok "MSVC $(& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationVersion)"
} else {
  $fail += 'the MSVC C++ workload is not installed; cargo will fail at link time'
}

if ($svc) {
  $q = (& sc.exe qfailure $svc.Name) -join "`n"
  if ($q -notmatch 'RESTART') { $fail += 'service recovery actions are not set' }
  else { Ok 'service recovery: restart' }
}

if ($fail) {
  Write-Host ''
  foreach ($f in $fail) { Write-Host "    FAIL: $f" -ForegroundColor Red }
  Die 'provisioning did not complete. Fix the above, or open a NEW elevated shell and re-run -- PATH changes do not reach an already-running session.'
}

Write-Host "`nAll checks passed. Restart the runner service so it picks up the new PATH:" -ForegroundColor Green
if ($svc) { Write-Host "    Restart-Service '$($svc.Name)'" } else { Write-Host '    Restart-Service actions.runner.*' }
