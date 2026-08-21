<#
.SYNOPSIS
  Moves the GitHub Actions runner service on ghwindows01 off NETWORK SERVICE and
  onto a dedicated, non-administrator local user.

.DESCRIPTION
  WiX's linker runs the MSI validation suite (ICE01..ICE09) through the Windows
  Installer service. `NT AUTHORITY\NETWORK SERVICE` cannot reach that service:
  every ICE action fails with "The Windows Installer Service could not be
  accessed" and `light.exe` exits non-zero, so no `.msi` can be produced at all
  (ADR-017). Validation installs nothing, so a plain user token is enough --
  this deliberately does not put the account in Administrators.

  What this changes, and what it does not:

    * a local account is created if it does not exist, in `Users` only;
    * it is granted "Log on as a service", which `sc.exe config` does not do
      for you the way the Services console does;
    * it is granted Modify on the runner directory, which it needs to check
      code out and build;
    * the service is reconfigured and restarted.

  Machine-wide state provisioned by `windows.ps1` -- Git, PowerShell 7, the
  MSVC build tools, WebView2, the system PATH, the long-path registry setting --
  is unaffected, which is exactly why that script split them out under
  `-MachineOnly`.

  Per-user state does not carry over, and that is expected: rustup, cargo's
  registry, the pnpm store, the parked `cargo-target` directory and Tauri's
  downloaded WiX tools all live in NETWORK SERVICE's profile and will be
  rebuilt in the new one. The first CI run afterwards is slow; the ones after
  it are not. Nothing needs reinstalling by hand -- `dtolnay/rust-toolchain`
  and the Tauri CLI fetch what they need.

      powershell -ExecutionPolicy Bypass -File windows-runner-account.ps1

  Idempotent. Re-running with the same account is a no-op apart from the
  service restart.

.PARAMETER AccountName
  Local account to create and use. Defaults to `ghrunner`.

.PARAMETER Password
  Password for the account. Prompted for if omitted. If the account already
  exists this is used only to authenticate the service logon, and the existing
  password is not changed -- pass the current one.

.PARAMETER RunnerRoot
  The runner installation directory. Defaults to `C:\actions-runner`.
#>
[CmdletBinding()]
param(
    [string]$AccountName = 'ghrunner',
    [securestring]$Password,
    [string]$RunnerRoot = 'C:\actions-runner'
)

$ErrorActionPreference = 'Stop'

function Say { param($m) Write-Host "`n==> $m" -ForegroundColor Cyan }
function Note { param($m) Write-Host "    note: $m" -ForegroundColor Yellow }
function Ok { param($m) Write-Host "    $m" -ForegroundColor Green }
function Die { param($m) Write-Host "`nerror: $m" -ForegroundColor Red; exit 1 }

if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    ).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Die 'run this from an elevated PowerShell -- creating an account, granting a logon right and reconfiguring a service are all machine-wide'
}

if (-not (Test-Path $RunnerRoot)) {
    Die "no runner directory at $RunnerRoot -- pass -RunnerRoot if it lives elsewhere"
}

$service = Get-CimInstance Win32_Service -Filter "Name LIKE 'actions.runner.%'" | Select-Object -First 1
if ($null -eq $service) {
    Die 'no actions.runner.* service found on this machine'
}
Say "Runner service: $($service.Name)"
Ok "currently runs as $($service.StartName)"

if (-not $Password) {
    $Password = Read-Host -AsSecureString "Password for $AccountName (existing password if the account already exists)"
}

# ---------------------------------------------------------------------------
# The account
# ---------------------------------------------------------------------------

Say "Local account $AccountName"
$existing = Get-LocalUser -Name $AccountName -ErrorAction SilentlyContinue
if ($null -eq $existing) {
    New-LocalUser -Name $AccountName -Password $Password `
        -FullName 'GitHub Actions runner' `
        -Description 'Runs the self-hosted Actions runner service. Not an administrator.' `
        -PasswordNeverExpires -UserMayNotChangePassword | Out-Null
    Ok 'created'
} else {
    Ok 'already exists; password not changed'
}

# Deliberately not Administrators. The point of this script is the smallest
# identity that can talk to the Windows Installer service.
Add-LocalGroupMember -Group 'Users' -Member $AccountName -ErrorAction SilentlyContinue
foreach ($group in @('Administrators')) {
    if (Get-LocalGroupMember -Group $group -Member $AccountName -ErrorAction SilentlyContinue) {
        Note "$AccountName is a member of $group. This script does not add that, and does not need it."
    }
}

$sid = (New-Object System.Security.Principal.NTAccount($AccountName)
).Translate([System.Security.Principal.SecurityIdentifier]).Value
Ok "SID $sid"

# ---------------------------------------------------------------------------
# Log on as a service
# ---------------------------------------------------------------------------

# There is no cmdlet for this. The Services console grants the right silently
# when you set an account there; `sc.exe config` does not, and the service then
# fails to start with error 1069 and no explanation of what is missing.
Say 'Log on as a service right'
$work = Join-Path $env:TEMP ("runner-acct-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
try {
    $exported = Join-Path $work 'export.inf'
    $db = Join-Path $work 'secedit.sdb'
    & secedit /export /cfg $exported /areas USER_RIGHTS | Out-Null
    if ($LASTEXITCODE -ne 0) { Die 'secedit /export failed' }

    $current = (Get-Content $exported | Where-Object { $_ -match '^SeServiceLogonRight' } |
        Select-Object -First 1)
    if ($null -eq $current) { $current = 'SeServiceLogonRight =' }

    if ($current -match [regex]::Escape("*$sid")) {
        Ok 'already granted'
    } else {
        $value = ($current -replace '^SeServiceLogonRight\s*=\s*', '').Trim()
        $updated = if ($value) { "SeServiceLogonRight = $value,*$sid" } else { "SeServiceLogonRight = *$sid" }

        # Written as UTF-16; secedit rejects anything else. `$CHICAGO$` is a
        # literal, hence single quotes -- in double quotes PowerShell would
        # expand it to nothing and secedit would reject the file.
        $inf = Join-Path $work 'grant.inf'
        @(
            '[Unicode]'
            'Unicode=yes'
            '[Version]'
            'signature="$CHICAGO$"'
            'Revision=1'
            '[Privilege Rights]'
            $updated
        ) | Out-File -FilePath $inf -Encoding unicode

        & secedit /configure /db $db /cfg $inf /areas USER_RIGHTS | Out-Null
        if ($LASTEXITCODE -ne 0) { Die 'secedit /configure failed; the account cannot log on as a service' }
        Ok 'granted'
    }
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

# ---------------------------------------------------------------------------
# The runner directory
# ---------------------------------------------------------------------------

Say "Permissions on $RunnerRoot"
# The account checks out code, writes _work, and builds there. Modify, not Full
# control: it has no business rewriting the directory's own ACL.
$acl = Get-Acl -Path $RunnerRoot
$rule = New-Object System.Security.AccessControl.FileSystemAccessRule(
    $AccountName,
    'Modify',
    'ContainerInherit,ObjectInherit',
    'None',
    'Allow')
$acl.SetAccessRule($rule)
Set-Acl -Path $RunnerRoot -AclObject $acl
Ok "granted Modify to $AccountName"

# ---------------------------------------------------------------------------
# The service
# ---------------------------------------------------------------------------

Say 'Reconfiguring the service'
$plain = [System.Net.NetworkCredential]::new('', $Password).Password
$account = ".\$AccountName"
& sc.exe config $service.Name obj= $account password= $plain | Out-Null
$configured = $LASTEXITCODE
$plain = $null
if ($configured -ne 0) { Die "sc.exe config failed with exit code $configured" }
Ok "set to $account"

Restart-Service -Name $service.Name -Force
Start-Sleep -Seconds 3
$after = Get-CimInstance Win32_Service -Filter "Name='$($service.Name)'"
if ($after.State -ne 'Running') {
    Die "the service is $($after.State) after the change. Check the System event log; error 1069 means the password was wrong."
}
Ok "running as $($after.StartName)"

# ---------------------------------------------------------------------------
# Did it actually fix the thing it was for
# ---------------------------------------------------------------------------

Say 'Windows Installer service'
$msi = Get-CimInstance Win32_Service -Filter "Name='msiserver'" -ErrorAction SilentlyContinue
if ($null -eq $msi) {
    Note 'msiserver is not present on this machine; MSI packaging cannot work here at all'
} else {
    Ok "state=$($msi.State) startMode=$($msi.StartMode) account=$($msi.StartName)"
    if ($msi.StartMode -eq 'Disabled') {
        Note 'msiserver is Disabled. Run: sc.exe config msiserver start= demand'
    }
}

Write-Host ''
Write-Host 'Done. What happens next:' -ForegroundColor Cyan
Write-Host '  * The runner appears online again under Settings -> Actions -> Runners.'
Write-Host '  * The first CI run is slow: rustup, the cargo registry, the pnpm store'
Write-Host "    and the parked build directory are all rebuilt under $AccountName's"
Write-Host '    profile. Nothing needs installing by hand.'
Write-Host '  * Re-run the Windows Release workflow; the MSI step should now pass.'
Write-Host ''
