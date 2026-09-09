<#
.SYNOPSIS
    Verify the staged Windows release artifacts, and optionally install and
    uninstall them.

.DESCRIPTION
    Two tiers, because they need different privileges.

    Always, and without administrator rights:
      * every artifact named in SHA256SUMS.txt exists and still hashes to the
        recorded value;
      * the MSI is a well-formed package whose payload contains the application
        executable, proven by an administrative extraction (`msiexec /a`), which
        unpacks without installing and without elevation, and that payload also
        contains the privileged helper (issue #25 -- a helper the bundler
        silently dropped is exactly the bug this script exists to catch);
      * the portable zip contains a real PE image, and its file version matches
        tauri.conf.json, and does NOT contain the helper: that layout is
        user-writable, so `check_helper_path` refuses to launch a helper found
        there by design (see package-release.ps1), and a helper riding along
        anyway would be a silent, unusable payload bloat, not a feature.

    With -Full, and only with administrator rights:
      * the MSI installs silently, registers an uninstall entry, puts the
        executable AND the helper on disk beside each other, uninstalls
        silently, and takes all three away again;
      * the same for the NSIS setup executable.

    The second tier really installs software on the machine that runs it. It is
    opt-in for that reason: CI's Windows runner service account is not an
    administrator, so the default run reports honest SKIPs rather than silently
    covering less than it claims.

.PARAMETER Dir
    The directory `package-release.ps1` staged. Defaults to `dist-windows`.

.PARAMETER Full
    Also install and uninstall. Fails immediately if not elevated.

.PARAMETER AllowMissingMsi
    Accept a staged release with no `.msi`, reporting every MSI check as a SKIP
    rather than a failure. See the same switch on package-release.ps1.
#>
[CmdletBinding()]
param(
    [string]$Dir = 'dist-windows',
    [switch]$Full,
    [switch]$AllowMissingMsi
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$script:Failures = @()
$script:Skips = @()

# Must match `HELPER_FILE_NAME` in src-tauri/src/elevation/launch.rs -- that
# constant is what `check_helper_path` looks for beside the app executable at
# runtime, so this is the one name that proves elevation can find the helper
# at all, not just that some sidecar shipped.
$script:HelperFileName = 'omnispace-helper.exe'

function Say([string]$message) { Write-Host "==> $message" }
function Ok([string]$message) { Write-Host "    ok: $message" }
function Skip([string]$message) {
    $script:Skips += $message
    Write-Host "    SKIP: $message"
}
function Fail([string]$message) {
    $script:Failures += $message
    Write-Host "    FAIL: $message"
}
function Check([bool]$condition, [string]$message) {
    if ($condition) { Ok $message } else { Fail $message }
}


# --- helpers for the install/uninstall tier -------------------------------

# Both installers register under the standard uninstall keys. Searching by
# display name rather than by a hard-coded product code means this keeps
# working when the WiX upgrade code or the NSIS key name changes, and it finds
# an MSI install and an NSIS install with the same query.
function Get-UninstallEntry([string]$ProductName) {
    $roots = @(
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall'
    )
    foreach ($root in $roots) {
        if (-not (Test-Path $root)) { continue }
        foreach ($key in Get-ChildItem -Path $root -ErrorAction SilentlyContinue) {
            $props = Get-ItemProperty -Path $key.PSPath -ErrorAction SilentlyContinue
            if ($null -eq $props) { continue }
            $displayName = $props.PSObject.Properties['DisplayName']
            if ($null -eq $displayName) { continue }
            if ($displayName.Value -like "$ProductName*") { return $props }
        }
    }
    return $null
}

# Silent installers return before the machine state has settled -- NSIS in
# particular relaunches itself and exits immediately. Every assertion about
# installed state is therefore a poll with a deadline, not a single look.
function Wait-Until([scriptblock]$Condition, [int]$Seconds = 120) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        if (& $Condition) { return $true }
        Start-Sleep -Seconds 2
    }
    return [bool](& $Condition)
}

function Get-InstalledExe([object]$Entry, [string]$ProductName) {
    $candidates = @()
    $installLocation = $Entry.PSObject.Properties['InstallLocation']
    if ($null -ne $installLocation -and -not [string]::IsNullOrWhiteSpace($installLocation.Value)) {
        $candidates += $installLocation.Value
    }
    $candidates += (Join-Path $env:ProgramFiles $ProductName)
    $candidates += (Join-Path ${env:ProgramFiles(x86)} $ProductName)
    foreach ($dir in $candidates) {
        if ([string]::IsNullOrWhiteSpace($dir) -or -not (Test-Path $dir)) { continue }
        $exe = @(Get-ChildItem -Path $dir -Filter '*.exe' -File -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -ne 'uninstall.exe' })
        if ($exe.Count -ge 1) { return $exe[0] }
    }
    return $null
}

function Test-Roundtrip {
    param(
        [string]$Installer,
        [ValidateSet('msi', 'nsis')][string]$Kind,
        [string]$Scratch,
        [string]$ProductName
    )

    # Installing over an existing copy would make "it uninstalled cleanly"
    # unprovable, and would uninstall software this script did not put there.
    if ($null -ne (Get-UninstallEntry $ProductName)) {
        Fail "$ProductName is already installed on this machine; not installing over it"
        return
    }

    $log = Join-Path $Scratch "$Kind-install.log"
    if ($Kind -eq 'msi') {
        $proc = Start-Process -FilePath 'msiexec.exe' -Wait -PassThru -ArgumentList @(
            '/i', ('"' + $Installer + '"'), '/qn', '/norestart', '/l*v', ('"' + $log + '"')
        )
    } else {
        $proc = Start-Process -FilePath $Installer -Wait -PassThru -ArgumentList @('/S')
    }
    # 3010 is "success, reboot required" and is a pass for this purpose.
    if ($proc.ExitCode -ne 0 -and $proc.ExitCode -ne 3010) {
        Fail "$Kind install returned $($proc.ExitCode)$(if (Test-Path $log) { "; see $log" })"
        return
    }

    $installed = Wait-Until { $null -ne (Get-UninstallEntry $ProductName) }
    Check $installed "$Kind install registered an uninstall entry"
    if (-not $installed) { return }

    $entry = Get-UninstallEntry $ProductName
    $exe = Get-InstalledExe $entry $ProductName
    Check ($null -ne $exe) "$Kind install put an executable on disk"
    $helperPath = $null
    if ($null -ne $exe) {
        Ok "installed at $($exe.FullName)"
        # The helper has to land beside the app exe, not merely somewhere in
        # the install tree -- that sibling relationship is what
        # `check_helper_path` requires (issue #25).
        $helperPath = Join-Path $exe.DirectoryName $script:HelperFileName
        Check (Test-Path -LiteralPath $helperPath) `
            "$Kind install placed $script:HelperFileName beside the app executable"
    }

    if ($Kind -eq 'msi') {
        $proc = Start-Process -FilePath 'msiexec.exe' -Wait -PassThru -ArgumentList @(
            '/x', ('"' + $Installer + '"'), '/qn', '/norestart'
        )
    } else {
        $uninstaller = $null
        $quiet = $entry.PSObject.Properties['QuietUninstallString']
        if ($null -ne $exe) {
            $candidate = Join-Path $exe.DirectoryName 'uninstall.exe'
            if (Test-Path $candidate) { $uninstaller = $candidate }
        }
        if ($null -eq $uninstaller) {
            Fail "no uninstall.exe beside the NSIS install$(if ($null -ne $quiet) { " (QuietUninstallString was $($quiet.Value))" })"
            return
        }
        $proc = Start-Process -FilePath $uninstaller -Wait -PassThru -ArgumentList @('/S')
    }
    if ($proc.ExitCode -ne 0 -and $proc.ExitCode -ne 3010) {
        Fail "$Kind uninstall returned $($proc.ExitCode)"
        return
    }

    Check (Wait-Until { $null -eq (Get-UninstallEntry $ProductName) }) `
        "$Kind uninstall removed the uninstall entry"
    if ($null -ne $exe) {
        Check (Wait-Until { -not (Test-Path -LiteralPath $exe.FullName) } 60) `
            "$Kind uninstall removed the executable"
    }
    if ($null -ne $helperPath) {
        Check (Wait-Until { -not (Test-Path -LiteralPath $helperPath) } 60) `
            "$Kind uninstall removed $script:HelperFileName"
    }
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..' '..')).Path
$conf = Get-Content (Join-Path $repoRoot 'src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json
$productName = $conf.productName
$version = $conf.version

$dirPath = [System.IO.Path]::GetFullPath((Join-Path $repoRoot $Dir))
if (-not (Test-Path $dirPath)) {
    Write-Error "no staged artifacts at $dirPath -- run scripts/windows/package-release.ps1 first"
    exit 1
}
Say "verifying $productName $version in $dirPath"

$isAdmin = ([Security.Principal.WindowsPrincipal] `
        [Security.Principal.WindowsIdentity]::GetCurrent()
).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

# --- checksums ------------------------------------------------------------

Say 'checksums'
$sumsPath = Join-Path $dirPath 'SHA256SUMS.txt'
if (-not (Test-Path $sumsPath)) {
    Fail 'SHA256SUMS.txt is missing'
} else {
    foreach ($line in (Get-Content $sumsPath | Where-Object { $_.Trim() -ne '' })) {
        $parts = $line -split '\s+', 2
        $expected = $parts[0]
        $name = $parts[1].Trim()
        $path = Join-Path $dirPath $name
        if (-not (Test-Path $path)) {
            Fail "SHA256SUMS.txt names $name, which is not in the directory"
            continue
        }
        $actual = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
        Check ($actual -eq $expected) "$name matches its recorded SHA-256"
    }
}

$msi = @(Get-ChildItem -Path $dirPath -Filter '*.msi' -File)
$nsis = @(Get-ChildItem -Path $dirPath -Filter '*-setup.exe' -File)
$zip = @(Get-ChildItem -Path $dirPath -Filter '*-portable.zip' -File)
if ($AllowMissingMsi -and $msi.Count -eq 0) {
    Skip 'no .msi is staged and -AllowMissingMsi was given; nothing about the MSI is verified here'
} else {
    Check ($msi.Count -eq 1) 'exactly one .msi is staged'
}
Check ($nsis.Count -eq 1) 'exactly one -setup.exe is staged'
Check ($zip.Count -eq 1) 'exactly one -portable.zip is staged'

$scratch = Join-Path ([System.IO.Path]::GetTempPath()) ("omnispace-smoke-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null

try {
    # --- MSI payload, without installing ---------------------------------

    if ($msi.Count -eq 1) {
        Say 'MSI payload (administrative extraction, no install)'
        $extract = Join-Path $scratch 'msi-payload'
        New-Item -ItemType Directory -Path $extract | Out-Null
        $log = Join-Path $scratch 'msi-extract.log'
        $proc = Start-Process -FilePath 'msiexec.exe' -Wait -PassThru -ArgumentList @(
            '/a', ('"' + $msi[0].FullName + '"'), '/qn', ('TARGETDIR="' + $extract + '"'), '/l*v', ('"' + $log + '"')
        )
        if ($proc.ExitCode -ne 0) {
            Fail "msiexec /a returned $($proc.ExitCode); see $log"
        } else {
            $payload = @(Get-ChildItem -Path $extract -Recurse -Filter '*.exe' -File)
            Check ($payload.Count -ge 1) 'the MSI payload contains an executable'
            if ($payload.Count -ge 1) {
                $names = ($payload | ForEach-Object { $_.Name }) -join ', '
                Ok "payload executables: $names"
            }
            # Issue #25: tauri.conf.json declares the helper as an externalBin
            # with no matching sidecar file, and elevation quietly reports
            # itself unsupported in every packaged build -- no error, just a
            # missing capability nobody notices until someone needs it. This is
            # the check that fails loudly instead.
            Check (($payload | Where-Object { $_.Name -eq $script:HelperFileName }).Count -eq 1) `
                "the MSI payload contains $script:HelperFileName"
        }
    }

    # --- portable zip -----------------------------------------------------

    if ($zip.Count -eq 1) {
        Say 'portable zip'
        $unzipped = Join-Path $scratch 'portable'
        Expand-Archive -LiteralPath $zip[0].FullName -DestinationPath $unzipped
        $exes = @(Get-ChildItem -Path $unzipped -Filter '*.exe' -File)
        Check ($exes.Count -eq 1) 'the zip contains exactly one executable'
        # The portable layout unpacks somewhere user-writable, so
        # `check_helper_path` refuses to launch a helper found there --
        # elevation staying unsupported in a portable install is the security
        # design working, not a gap (see package-release.ps1). A helper file
        # showing up here anyway would mean that boundary is being packaged
        # around rather than respected.
        Check (-not (Test-Path (Join-Path $unzipped $script:HelperFileName))) `
            "the portable zip does not carry $script:HelperFileName"
        Check (Test-Path (Join-Path $unzipped 'README.txt')) 'the zip contains README.txt'
        if ($exes.Count -eq 1) {
            $header = [System.IO.File]::ReadAllBytes($exes[0].FullName)[0..1]
            Check (($header[0] -eq 0x4D) -and ($header[1] -eq 0x5A)) 'the executable is a PE image'
            $fileVersion = $exes[0].VersionInfo.FileVersion
            Check ($null -ne $fileVersion -and $fileVersion.StartsWith($version)) `
                "the executable reports version $version (got '$fileVersion')"
        }
        # A README that still carries its placeholders means package-release.ps1
        # copied the template instead of rendering it.
        $readmeText = Get-Content (Join-Path $unzipped 'README.txt') -Raw
        Check (-not ($readmeText -match '\{\{[A-Z_]+\}\}')) 'README.txt has no unrendered placeholders'
        Check ($readmeText -match 'NOT a zero-dependency build') `
            'README.txt still states the WebView2 dependency'
    }

    # --- install / uninstall ---------------------------------------------

    if (-not $Full) {
        Skip 'install/uninstall not attempted (-Full was not given)'
        Skip 'the NSIS setup executable was not run, so its install path and uninstaller are unverified'
    } elseif (-not $isAdmin) {
        Fail '-Full was requested but this process is not elevated; a per-machine install cannot be tested'
    } else {
        if ($msi.Count -eq 1) {
            Say 'MSI install and uninstall'
            Test-Roundtrip -Installer $msi[0].FullName -Kind 'msi' -Scratch $scratch -ProductName $productName
        }
        if ($nsis.Count -eq 1) {
            Say 'NSIS install and uninstall'
            Test-Roundtrip -Installer $nsis[0].FullName -Kind 'nsis' -Scratch $scratch -ProductName $productName
        }
    }
} finally {
    Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
}

# --- report ---------------------------------------------------------------

Write-Host ''
if ($script:Skips.Count -gt 0) {
    Write-Host "$($script:Skips.Count) check(s) skipped:"
    $script:Skips | ForEach-Object { Write-Host "  - $_" }
}
if ($script:Failures.Count -gt 0) {
    Write-Host ''
    Write-Host "$($script:Failures.Count) check(s) failed:"
    $script:Failures | ForEach-Object { Write-Host "  - $_" }
    exit 1
}
Write-Host 'all attempted checks passed'
