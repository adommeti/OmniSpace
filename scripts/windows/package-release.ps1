<#
.SYNOPSIS
    Collect the Windows release artifacts produced by `tauri build` into one
    directory, add a portable zip, and write a checksum file for all of them.

.DESCRIPTION
    Run this after `pnpm helper:sidecar` and `pnpm tauri build --bundles
    msi,nsis` on Windows. It does not build anything itself -- it finds what
    the build produced, so that CI and a developer at a command prompt end up
    with byte-identical layouts and the same SHA256SUMS.txt format. The
    privileged helper travels inside the MSI and NSIS payloads on its own,
    because it is a Tauri externalBin and the bundler resource-copies
    externalBins automatically; this script does not stage it as a separate
    file, and deliberately excludes it from the portable zip below.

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
    pnpm helper:sidecar
    pnpm tauri build --bundles msi,nsis
    ./scripts/windows/package-release.ps1
#>
[CmdletBinding()]
param(
    [string]$OutDir = 'dist-windows',
    [ValidateSet('release', 'debug')]
    [string]$Configuration = 'release',
    [switch]$AllowMissingMsi,

    # Tag the artifacts will be published under. The updater's `latest.json`
    # has to name absolute download URLs, and those cannot be known from the
    # bundle alone. Defaults to `v<version>`, which is what the release
    # workflow tags.
    [string]$ReleaseTag,

    # Repository the release assets live under. Public, because the updater
    # fetches them with no credentials.
    [string]$RepoUrl = 'https://github.com/adommeti/OmniSpace',

    # Package a release with no updater artifacts. They are produced only when
    # `bundle.createUpdaterArtifacts` is on and a signing key is present, so a
    # local unsigned build legitimately has none.
    [switch]$AllowMissingUpdater
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Say([string]$message) { Write-Host "==> $message" }
function Die([string]$message) { Write-Error $message; exit 1 }

# Nested rather than three-argument: -AdditionalChildPath arrived in
# PowerShell 6, so the three-arg form fails on Windows PowerShell 5.1.
$repoRoot = (Resolve-Path (Join-Path (Join-Path $PSScriptRoot '..') '..')).Path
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

# GitHub's release API sanitises asset names on upload, replacing whitespace
# with dots. "OmniSpace AI_1.0.0_x64-setup.exe" is published as
# "OmniSpace.AI_1.0.0_x64-setup.exe" -- which would make every URL in
# latest.json a 404 and every line of SHA256SUMS.txt unverifiable against what
# a user actually downloaded. Staging the space-free name here means the file
# on disk, the checksum line and the published asset all agree, and the
# sanitiser has nothing left to rewrite.
function Publish-Name([string]$name) { return ($name -replace '\s', '.') }

function Stage-Artifact($file, [string]$dir) {
    $staged = Join-Path $dir (Publish-Name $file.Name)
    Copy-Item -LiteralPath $file.FullName -Destination $staged
    return $staged
}

if ($null -ne $msi) { Stage-Artifact $msi $outPath | Out-Null }
Stage-Artifact $nsis $outPath | Out-Null

# --- portable zip ---------------------------------------------------------

$commit = & git -C $repoRoot rev-parse --short HEAD 2>$null
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($commit)) { $commit = 'unknown' }

$staging = Join-Path $outPath '.portable'
New-Item -ItemType Directory -Path $staging | Out-Null
# Only the app executable, never the privileged helper. The MSI and NSIS
# installers get the helper for free -- it is declared as a Tauri externalBin,
# so the bundler resource-copies it in automatically -- but this zip is
# assembled by hand from `$exeDir`, so nothing lands here that is not copied
# explicitly. That is deliberate, not an oversight: this layout unpacks
# wherever the user chooses, which is exactly the non-user-writable-location
# ban that `check_helper_path` enforces (issue #25). Shipping the helper here
# would not gain elevation -- it is refused at launch by design -- it would
# only ship a binary nothing on this path is allowed to use.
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

$portableName = Publish-Name "${productName}_${version}_x64-portable.zip"
$portablePath = Join-Path $outPath $portableName
Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $portablePath -CompressionLevel Optimal
Remove-Item -LiteralPath $staging -Recurse -Force

# --- updater artifacts and latest.json -------------------------------------

# `bundle.createUpdaterArtifacts` makes Tauri emit a zipped copy of the NSIS
# installer plus a detached minisign signature. The updater plugin does not
# read the bundle directory, though -- it reads one JSON document from a URL,
# and that document has to name absolute download URLs. Nothing in the bundle
# knows what tag it will be published under, so the tag comes in as a
# parameter and the manifest is written here rather than by the bundler.

if ([string]::IsNullOrWhiteSpace($ReleaseTag)) { $ReleaseTag = "v$version" }

$nsisDir = Join-Path $bundleDir 'nsis'
$updaterZips = @(Get-ChildItem -Path $nsisDir -Filter '*-setup.nsis.zip' -File -ErrorAction SilentlyContinue)
if ($updaterZips.Count -gt 1) {
    Die ("more than one updater payload in $nsisDir. Shipping the wrong one is worse than " +
         'failing here: clear the bundle directory and rebuild.')
}
$updaterZip = $updaterZips | Select-Object -First 1
# Derived from the chosen zip, never globbed independently. Two globs can pair
# this version's payload with a stale signature from a previous build, and that
# mismatch only surfaces as a failed verification on a user's machine.
$updaterSig = $null
if ($null -ne $updaterZip) {
    $sigPath = "$($updaterZip.FullName).sig"
    if (Test-Path -LiteralPath $sigPath) { $updaterSig = Get-Item -LiteralPath $sigPath }
}

if ($null -eq $updaterZip -or $null -eq $updaterSig) {
    if (-not $AllowMissingUpdater) {
        $what = if ($null -eq $updaterZip) { 'no updater payload (*-setup.nsis.zip)' }
                else { "a payload but no signature beside it ($($updaterZip.Name).sig)" }
        Die ("found $what in $nsisDir. bundle.createUpdaterArtifacts is on, so this usually " +
             'means TAURI_SIGNING_PRIVATE_KEY was not set for the build. Pass ' +
             '-AllowMissingUpdater to package a release that cannot be auto-updated to.')
    }
    Write-Host ''
    Write-Host '!! No updater artifacts were produced, and -AllowMissingUpdater permitted it.'
    Write-Host '!! Installed copies of this application will not see this release.'
    Write-Host ''
} else {
    Stage-Artifact $updaterZip $outPath | Out-Null
    Stage-Artifact $updaterSig $outPath | Out-Null

    # Trimmed deliberately: the signature is base64-decoded by a strict Rust
    # engine, and a trailing newline from the file fails the decode.
    $signature = (Get-Content -LiteralPath $updaterSig.FullName -Raw).Trim()

    # The staged name is already space-free, so it needs no percent-encoding
    # and GitHub will not rewrite it.
    $assetName = Publish-Name $updaterZip.Name
    $downloadUrl = "$RepoUrl/releases/download/$ReleaseTag/$assetName"

    $manifestObj = [ordered]@{
        version   = $version
        notes     = "See the release notes for $version."
        pub_date  = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        platforms = [ordered]@{
            'windows-x86_64' = [ordered]@{
                signature = $signature
                url       = $downloadUrl
            }
        }
    }
    $latestPath = Join-Path $outPath 'latest.json'
    [System.IO.File]::WriteAllText(
        $latestPath,
        ($manifestObj | ConvertTo-Json -Depth 5) + "`n",
        [System.Text.UTF8Encoding]::new($false))
    Say "wrote latest.json pointing at $downloadUrl"
}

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
