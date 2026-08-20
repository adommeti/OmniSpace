<#
.SYNOPSIS
    Collect the Windows release artifacts produced by `tauri build` into one
    directory, add a portable zip, and write a checksum file for all of them.

.DESCRIPTION
    Run this after `pnpm tauri build --bundles msi,nsis` on Windows. It does not
    build anything itself -- it finds what the build produced, so that CI and a
    developer at a command prompt end up with byte-identical layouts and the
    same SHA256SUMS.txt format.

    The bundle location is resolved from `cargo metadata`, not assumed to be
    `src-tauri/target`: CI parks CARGO_TARGET_DIR outside the workspace so the
    build survives `actions/checkout`'s `git clean -ffdx`.

.PARAMETER OutDir
    Where to stage the artifacts. Wiped and recreated on each run, so it must be
    inside the repository and must not be the repository root. Defaults to
    `dist-windows`, which .gitignore excludes.

.PARAMETER Configuration
    `release` (default) or `debug`, matching the `tauri build` invocation.

.PARAMETER AllowMissingMsi
    Package a release with no `.msi`. WiX's linker runs the MSI validation
    suite through the Windows Installer service, and a runner account that
    cannot reach that service cannot produce an MSI at all. This makes the
    omission an explicit, logged decision instead of a silent one: the missing
    artifact is named in the output and in SHA256SUMS.txt's absence of a line
    for it. Do not use it for a published release.

.EXAMPLE
    pnpm tauri build --bundles msi,nsis
    ./scripts/windows/package-release.ps1
#>
[CmdletBinding()]
param(
    [string]$OutDir = 'dist-windows',
    [ValidateSet('release', 'debug')]
    [string]$Configuration = 'release',
    [switch]$AllowMissingMsi
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Say([string]$message) { Write-Host "==> $message" }
function Die([string]$message) { Write-Error $message; exit 1 }

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..' '..')).Path
$confPath = Join-Path $repoRoot 'src-tauri/tauri.conf.json'
if (-not (Test-Path $confPath)) { Die "not a checkout of this repository: $confPath is missing" }

$conf = Get-Content $confPath -Raw | ConvertFrom-Json
$productName = $conf.productName
$version = $conf.version
Say "$productName $version"

# --- where the build put things ------------------------------------------

$manifest = Join-Path $repoRoot 'src-tauri/Cargo.toml'
$metadataJson = & cargo metadata --format-version 1 --no-deps --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { Die 'cargo metadata failed; is cargo on PATH?' }
$targetDir = ($metadataJson | ConvertFrom-Json).target_directory
$bundleDir = Join-Path $targetDir "$Configuration/bundle"
Say "bundle directory: $bundleDir"
if (-not (Test-Path $bundleDir)) {
    Die "no bundle directory at $bundleDir -- run ``pnpm tauri build --bundles msi,nsis`` first"
}

# One installer of each kind is expected. Two means a stale artifact from an
# earlier version is still sitting there, and shipping the wrong one is worse
# than failing here.
function Find-One([string]$dir, [string]$pattern, [string]$what) {
    if (-not (Test-Path $dir)) { Die "no $what was produced: $dir does not exist" }
    $found = @(Get-ChildItem -Path $dir -Filter $pattern -File)
    if ($found.Count -eq 0) { Die "no $what matching $pattern in $dir" }
    if ($found.Count -gt 1) {
        $names = ($found | ForEach-Object { $_.Name }) -join ', '
        Die "$($found.Count) files match $pattern in $dir ($names); clean the bundle directory and rebuild"
    }
    return $found[0]
}

$msiDir = Join-Path $bundleDir 'msi'
$msi = $null
if ($AllowMissingMsi -and -not (Get-ChildItem -Path $msiDir -Filter '*.msi' -File -ErrorAction SilentlyContinue)) {
    Write-Host ''
    Write-Host '!! No MSI was produced, and -AllowMissingMsi permitted it.'
    Write-Host '!! This release is incomplete. See docs/windows-release.md.'
    Write-Host ''
} else {
    $msi = Find-One $msiDir '*.msi' 'MSI package'
}
$nsis = Find-One (Join-Path $bundleDir 'nsis') '*-setup.exe' 'NSIS setup executable'

# The main binary is named from `productName` by the Tauri CLI, but a build that
# pins `mainBinaryName` or predates that behaviour produces the cargo package
# name instead. Both are accepted; neither is guessed silently.
$exeDir = Join-Path $targetDir $Configuration
$exeCandidates = @("$productName.exe", 'omnispace.exe')
$exe = $null
foreach ($candidate in $exeCandidates) {
    $path = Join-Path $exeDir $candidate
    if (Test-Path $path) { $exe = Get-Item $path; break }
}
if ($null -eq $exe) {
    Die "no application executable in $exeDir (looked for: $($exeCandidates -join ', '))"
}
Say "application binary: $($exe.Name) ($([math]::Round($exe.Length / 1MB, 1)) MB)"

# --- staging directory ----------------------------------------------------

$outPath = [System.IO.Path]::GetFullPath((Join-Path $repoRoot $OutDir))
if ($outPath -eq $repoRoot) { Die '-OutDir must not be the repository root' }
if (-not $outPath.StartsWith($repoRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
    Die "-OutDir must be inside the repository, got $outPath"
}
if (Test-Path $outPath) {
    Say "clearing $outPath"
    Remove-Item -LiteralPath $outPath -Recurse -Force
}
New-Item -ItemType Directory -Path $outPath | Out-Null

if ($null -ne $msi) { Copy-Item -LiteralPath $msi.FullName -Destination $outPath }
Copy-Item -LiteralPath $nsis.FullName -Destination $outPath

# --- portable zip ---------------------------------------------------------

$commit = & git -C $repoRoot rev-parse --short HEAD 2>$null
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($commit)) { $commit = 'unknown' }

$staging = Join-Path $outPath '.portable'
New-Item -ItemType Directory -Path $staging | Out-Null
Copy-Item -LiteralPath $exe.FullName -Destination $staging

$readmeTemplate = Join-Path $PSScriptRoot 'PORTABLE-README.txt'
$readme = (Get-Content $readmeTemplate -Raw).
    Replace('{{VERSION}}', $version).
    Replace('{{COMMIT}}', $commit).
    Replace('{{EXE}}', $exe.Name)
# CRLF, because this file is read in Notepad on a machine that may have nothing
# else, and LF-only text renders there as one long line on older Windows 10.
$readme = ($readme -replace "`r`n", "`n") -replace "`n", "`r`n"
[System.IO.File]::WriteAllText(
    (Join-Path $staging 'README.txt'), $readme, [System.Text.UTF8Encoding]::new($false))

$portableName = "${productName}_${version}_x64-portable.zip"
$portablePath = Join-Path $outPath $portableName
Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $portablePath -CompressionLevel Optimal
Remove-Item -LiteralPath $staging -Recurse -Force

# --- checksums ------------------------------------------------------------

# `sha256sum -c` format: lowercase hex, two spaces, bare file name. Written as
# UTF-8 without a BOM and with LF endings, because a BOM or a CR ends up inside
# the first file name and makes every line fail to verify on Linux.
$lines = @()
foreach ($file in Get-ChildItem -Path $outPath -File | Sort-Object Name) {
    $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $lines += "$hash  $($file.Name)"
}
$sumsPath = Join-Path $outPath 'SHA256SUMS.txt'
[System.IO.File]::WriteAllText(
    $sumsPath, (($lines -join "`n") + "`n"), [System.Text.UTF8Encoding]::new($false))

Say "staged $($lines.Count) artifacts in $outPath"
Get-ChildItem -Path $outPath -File |
    Sort-Object Name |
    Select-Object Name, @{ Name = 'MB'; Expression = { [math]::Round($_.Length / 1MB, 2) } } |
    Format-Table -AutoSize |
    Out-String |
    Write-Host
Write-Host (Get-Content $sumsPath -Raw)
