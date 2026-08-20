<#
.SYNOPSIS
  Provisions ghwindows01 -- the self-hosted runner that carries the Windows job.

.DESCRIPTION
  The Windows job is the only one in this workflow that compiles a single line
  of `#[cfg(windows)]` code (ADR-011, CONTRIBUTING.md). It is also the heaviest
  to provision: it needs the MSVC toolchain, a WebView2 runtime, and a real
  `bash` for the workflow's `shell: bash` steps.

  Run once, from an elevated PowerShell, from a clone of this repository:

      powershell -ExecutionPolicy Bypass -File .github\runner-setup\windows.ps1

  Idempotent. Re-run after a `rust-toolchain.toml` or `packageManager` bump.

.PARAMETER Force
  Proceed even when this session's account differs from the account the runner
  service runs as. See the account check below before reaching for it.
#>
[CmdletBinding()]
param([switch]$Force)

$ErrorActionPreference = 'Stop'
function Say  { param($m) Write-Host "`n==> $m" -ForegroundColor Cyan }
function Note { param($m) Write-Host "note: $m" -ForegroundColor Yellow }
function Die  { param($m) Write-Host "`nerror: $m" -ForegroundColor Red; exit 1 }

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
Set-Location $repoRoot
if (-not (Test-Path 'rust-toolchain.toml')) {
  Die "run this from a clone of the repository -- rust-toolchain.toml not found at $repoRoot"
}

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
         ).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { Die "run this from an elevated PowerShell -- the build tools and the long-path setting are machine-wide" }

# ---------------------------------------------------------------------------
# Account check.
#
# Rust is installed per-user on purpose: `dtolnay/rust-toolchain` writes into
# RUSTUP_HOME to install a toolchain, and a machine-wide writable directory on
# the PATH is a privilege-escalation surface. The cost of that choice is that
# this script must run as the account the runner service uses -- a per-user
# install under some other profile is invisible to the jobs. If the service
# still runs as the default NT AUTHORITY\NetworkService, reconfigure it to a
# dedicated local account first; that account cannot log in to install this.
# ---------------------------------------------------------------------------
$svc = Get-CimInstance Win32_Service -Filter "Name LIKE 'actions.runner.%'" -ErrorAction SilentlyContinue |
       Select-Object -First 1
$me = "$env:USERDOMAIN\$env:USERNAME"
if ($svc) {
  $runAs = $svc.StartName
  Say "Runner service '$($svc.Name)' runs as $runAs; this session is $me"
  $sameAccount = $runAs -and ($runAs.Split('\')[-1] -ieq $env:USERNAME)
  if (-not $sameAccount -and -not $Force) {
    Die @"
this session ($me) is not the runner's account ($runAs), so a per-user Rust
install here would be invisible to CI. Either run this script as $runAs, or
reconfigure the service to run as this account, or re-run with -Force if you
have already arranged for Rust to be visible to $runAs.
"@
  }
} else {
  Note "no actions.runner.* service found -- cannot confirm this session matches the runner account"
}

# Both pins are read from the repository rather than restated, so this script
# cannot drift away from what CI enforces.
$rustChannel = (Select-String -Path 'rust-toolchain.toml' -Pattern '^\s*channel\s*=' |
                Select-Object -First 1).Line -replace '.*"([^"]+)".*', '$1'
$pnpmSpec    = (Select-String -Path 'package.json' -Pattern '"packageManager"' |
                Select-Object -First 1).Line -replace '.*"(pnpm@[^"]+)".*', '$1'
$nodeMajor   = 24
if (-not $rustChannel) { Die "rust-toolchain.toml has no channel entry" }
if (-not $pnpmSpec)    { Die "package.json has no packageManager entry" }
Say "Provisioning for rust $rustChannel, $pnpmSpec, node $nodeMajor"

if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
  Die "winget not found. Install 'App Installer' from the Microsoft Store, or install Git, Node $nodeMajor, VS 2022 Build Tools and the WebView2 runtime by hand, then re-run."
}

function Install-Pkg {
  param([string]$Id, [string]$Label, [string[]]$Extra = @())
  Say $Label
  # Not $args: that is an automatic variable in PowerShell, and assigning to it
  # inside a function shadows the caller's argument list.
  $wingetArgs = @('install', '--id', $Id, '--exact', '--silent',
                  '--accept-package-agreements', '--accept-source-agreements',
                  '--disable-interactivity') + $Extra
  & winget @wingetArgs
  # 0 = installed. The other two are winget's "nothing to do" codes:
  # 0x8A15002B no applicable update, 0x8A150061 already installed. Both mean
  # this script is being re-run, which is a supported thing to do.
  if ($LASTEXITCODE -notin @(0, -1978335189, -1978335135)) {
    Die "$Label failed (winget exit $LASTEXITCODE)"
  }
}

# ---------------------------------------------------------------------------
# Git for Windows.
#
# Not optional and not merely a convenience: the workflow's toolchain-pin steps
# are `shell: bash`, and on a Windows runner that resolves to Git Bash. A box
# without it fails those steps before it reaches any Rust.
# ---------------------------------------------------------------------------
Install-Pkg -Id 'Git.Git' -Label 'Git for Windows (supplies the bash the workflow needs)' -Extra @('--scope','machine')

# ---------------------------------------------------------------------------
# PowerShell 7.
#
# Mandatory, and easy to miss: GitHub's default shell for a Windows job is
# `pwsh`, not the Windows PowerShell 5.1 that ships with the OS. Every `run:`
# step in the Windows job that does not name a shell -- the clippy runs, the
# tests, the Tauri build -- resolves to `pwsh` and fails to launch without it.
# ---------------------------------------------------------------------------
Install-Pkg -Id 'Microsoft.PowerShell' -Label 'PowerShell 7 (the default shell for Windows jobs)' -Extra @('--scope','machine')

# ---------------------------------------------------------------------------
# MSVC build tools. The linker every Rust build on this box shells out to.
# `--override` replaces winget's own argument list, so the workload has to be
# named explicitly -- the default Build Tools install carries no C++ compiler.
# ---------------------------------------------------------------------------
Install-Pkg -Id 'Microsoft.VisualStudio.2022.BuildTools' -Label 'Visual Studio 2022 Build Tools (MSVC + Windows SDK)' -Extra @(
  '--scope','machine',
  '--override','--quiet --wait --norestart --nocache --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
)

# ---------------------------------------------------------------------------
# WebView2 runtime. What `pnpm tauri build` links the shell against. Present by
# default on Windows 11 and evergreen Windows 10, absent on Server images.
# ---------------------------------------------------------------------------
Install-Pkg -Id 'Microsoft.EdgeWebView2Runtime' -Label 'WebView2 runtime' -Extra @('--scope','machine')

# Node, for hand-run debugging on the box and for corepack below. CI does not
# depend on this version: `actions/setup-node` resolves node $nodeMajor into the
# runner tool cache itself, and that is what the job runs against.
Install-Pkg -Id 'OpenJS.NodeJS.LTS' -Label 'Node (current LTS)' -Extra @('--scope','machine')

# Refresh this session's PATH so the freshly installed tools are callable below.
$env:PATH = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' +
            [Environment]::GetEnvironmentVariable('Path','User')

if (Get-Command node -ErrorAction SilentlyContinue) {
  $have = (node -v) -replace 'v(\d+).*', '$1'
  if ($have -ne "$nodeMajor") {
    Note "node $(node -v) is installed but CI pins node $nodeMajor; actions/setup-node will fetch the right one into the tool cache, so this only affects hand-run debugging"
  }
} else {
  Note "node is not on PATH in this session -- open a new shell to pick it up"
}

# pnpm, for hand-run debugging only -- CI installs its own via
# `pnpm/action-setup`, which reads the same `packageManager` pin. Corepack ships
# with Node 24 but was dropped from later majors, and the LTS winget hands us is
# not pinned, so this falls back rather than failing the whole provisioning run
# over a convenience tool.
Say "pnpm ($pnpmSpec)"
$pnpmOk = $false
if (Get-Command corepack -ErrorAction SilentlyContinue) {
  corepack enable
  corepack prepare $pnpmSpec --activate
  $pnpmOk = ($LASTEXITCODE -eq 0)
}
if (-not $pnpmOk) {
  Note 'corepack unavailable or failed; falling back to a global npm install'
  npm install --global $pnpmSpec
  if ($LASTEXITCODE -ne 0) { Note "could not install $pnpmSpec -- CI is unaffected, but hand-run pnpm will not work on this box" }
}

# ---------------------------------------------------------------------------
# Rust. Per-user, under the runner's own account -- see the account check above.
# ---------------------------------------------------------------------------
if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) {
  Say 'rustup'
  $init = Join-Path $env:TEMP 'rustup-init.exe'
  Invoke-WebRequest -Uri 'https://win.rustup.rs/x86_64' -OutFile $init -UseBasicParsing
  & $init -y --profile minimal --default-toolchain none
  if ($LASTEXITCODE -ne 0) { Die "rustup-init failed (exit $LASTEXITCODE)" }
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}

Say "Rust toolchain $rustChannel"
rustup toolchain install $rustChannel --profile minimal --component rustfmt clippy
rustup default $rustChannel

# ---------------------------------------------------------------------------
# Long paths.
#
# Not cosmetic here: `node_modules` plus a cargo target directory nested under
# the runner's `_work\OmniSpace\OmniSpace` path clears 260 characters easily,
# and the failure it produces names a file rather than the limit.
# ---------------------------------------------------------------------------
Say 'Long path support'
Set-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' `
                 -Name 'LongPathsEnabled' -Value 1 -Type DWord
git config --system core.longpaths true

# ---------------------------------------------------------------------------
# Persistent build cache -- `actions/checkout` runs `git clean -ffdx` on an
# existing workspace, which would delete an in-workspace target/ every run.
# ---------------------------------------------------------------------------
Say 'Persistent cargo target directory'
New-Item -ItemType Directory -Force -Path "$env:USERPROFILE\.cache\omnispace\cargo-target" | Out-Null

Say 'Done. Versions now on this box:'
rustc --version
cargo clippy --version
if (Get-Command pwsh  -ErrorAction SilentlyContinue) { pwsh -NoProfile -Command '$PSVersionTable.PSVersion.ToString()' } else { Note 'pwsh is NOT on PATH -- the Windows job will fail to launch its default shell' }
if (Get-Command bash  -ErrorAction SilentlyContinue) { bash --version | Select-Object -First 1 } else { Note 'bash is NOT on PATH -- the workflow shell: bash steps will fail' }
if (Get-Command node  -ErrorAction SilentlyContinue) { node -v }
if (Get-Command pnpm  -ErrorAction SilentlyContinue) { pnpm -v }
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
  & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationVersion
} else {
  Note 'vswhere not found -- could not confirm the MSVC workload landed'
}
