#Requires -Version 7.0
<#
.SYNOPSIS
    Downloads, verifies (SHA-256) and installs the sidecar binaries that Tauri bundles via `externalBin`.

.DESCRIPTION
    Sidecars: yt-dlp, deno (bundled via `externalBin`, placed in src-tauri/binaries/ with the Tauri target-triple
    suffix, e.g. `yt-dlp-x86_64-pc-windows-msvc.exe`) and ffmpeg + ffprobe in their LGPL *shared* build, which
    are installed together with their DLLs in src-tauri/binaries/ffmpeg/ (bundled via `bundle.resources`).
    A lock entry with `installDir` replaces that directory as a whole (no leftovers from older builds) and may
    list `legacyFiles` (relative to the output directory) that are deleted.

    Default mode  : reads src-tauri/sidecars.lock.json, downloads exactly the pinned URLs, verifies archive and
                    binary hashes, fails loudly on any mismatch. Binaries already present with a matching hash
                    are skipped.
    -Update mode  : resolves the latest stable versions through the GitHub API (honours $env:GITHUB_TOKEN),
                    verifies downloads against the checksums published by each upstream, installs them and
                    rewrites the lock file.

.PARAMETER Update
    Resolve latest versions and rewrite the lock file.
.PARAMETER Force
    Re-download even when a binary with a matching hash is already present.
.PARAMETER LockFile
    Path of the lock file (default: <repo>/src-tauri/sidecars.lock.json).
.PARAMETER OutDir
    Destination directory (default: <repo>/src-tauri/binaries).

.EXAMPLE
    pwsh scripts/fetch-sidecars.ps1            # reproduce what the lock file pins
    pwsh scripts/fetch-sidecars.ps1 -Update    # bump to the latest upstream releases
#>
[CmdletBinding()]
param(
    [switch]$Update,
    [switch]$Force,
    [string]$LockFile,
    [string]$OutDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is dramatically faster without the progress bar

# ---------------------------------------------------------------------------------------------------------------
# Constants
# ---------------------------------------------------------------------------------------------------------------
$Triple    = 'x86_64-pc-windows-msvc'
$RepoRoot  = Split-Path -Parent $PSScriptRoot
if (-not $LockFile) { $LockFile = Join-Path $RepoRoot 'src-tauri\sidecars.lock.json' }
if (-not $OutDir)   { $OutDir   = Join-Path $RepoRoot 'src-tauri\binaries' }
$UserAgent = 'downVID-fetch-sidecars/1.0 (+https://github.com)'

# ---------------------------------------------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------------------------------------------
function Write-Step([string]$Name, [string]$Message) { Write-Host ("[{0,-8}] {1}" -f $Name, $Message) }
function Write-Ok  ([string]$Name, [string]$Message) { Write-Host ("[{0,-8}] {1}" -f $Name, $Message) -ForegroundColor Green }
function Write-Warn([string]$Name, [string]$Message) { Write-Host ("[{0,-8}] {1}" -f $Name, $Message) -ForegroundColor Yellow }

function Get-Sha256([string]$Path) { (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant() }

function Get-GitHubHeaders {
    $h = @{ 'User-Agent' = $UserAgent; 'Accept' = 'application/vnd.github+json'; 'X-GitHub-Api-Version' = '2022-11-28' }
    if ($env:GITHUB_TOKEN) { $h['Authorization'] = "Bearer $($env:GITHUB_TOKEN)" }
    return $h
}

function Invoke-GitHubApi([string]$Path) {
    Invoke-RestMethod -Uri "https://api.github.com$Path" -Headers (Get-GitHubHeaders) -TimeoutSec 60
}

function Get-RemoteText([string]$Url) {
    # Invoke-WebRequest returns raw bytes for octet-stream responses; decode explicitly.
    $resp = Invoke-WebRequest -Uri $Url -Headers @{ 'User-Agent' = $UserAgent } -TimeoutSec 60
    if ($resp.Content -is [byte[]]) { return [Text.Encoding]::UTF8.GetString($resp.Content) }
    return [string]$resp.Content
}

function Save-RemoteFile([string]$Name, [string]$Url, [string]$Destination) {
    Write-Step $Name "downloading $Url"
    $sw = [Diagnostics.Stopwatch]::StartNew()
    Invoke-WebRequest -Uri $Url -Headers @{ 'User-Agent' = $UserAgent } -OutFile $Destination -TimeoutSec 900
    $mb = (Get-Item -LiteralPath $Destination).Length / 1MB
    Write-Step $Name ("downloaded {0:N1} MB in {1:N1}s" -f $mb, $sw.Elapsed.TotalSeconds)
}

function Assert-Sha256([string]$Name, [string]$Path, [string]$Expected, [string]$What) {
    $actual = Get-Sha256 $Path
    if ($actual -ne $Expected.ToLowerInvariant()) {
        throw "[$Name] SHA-256 MISMATCH for $What`n  expected: $Expected`n  actual:   $actual`n  file:     $Path"
    }
    Write-Ok $Name "$What sha256 OK ($actual)"
    return $actual
}

# Parse "<hash>  <filename>" style checksum lists (sha256sum / yt-dlp SHA2-256SUMS / FFmpeg-Builds checksums.sha256).
function Find-ChecksumFor([string]$Text, [string]$FileName) {
    foreach ($line in ($Text -split "`r?`n")) {
        if ($line -match '^\s*([0-9a-fA-F]{64})\s+\*?(.+?)\s*$' -and ($Matches[2] -eq $FileName -or $Matches[2] -like "*/$FileName")) {
            return $Matches[1].ToLowerInvariant()
        }
    }
    throw "checksum for '$FileName' not found in upstream checksum list"
}

# Extract only the requested entries from a zip (avoids unpacking 170 MB of ffmpeg docs/libs).
function Expand-ZipEntries([string]$ZipPath, [hashtable]$EntryToDest) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($pattern in $EntryToDest.Keys) {
            $entries = @($zip.Entries | Where-Object { $_.FullName -like $pattern })
            if ($entries.Count -ne 1) {
                throw "expected exactly one zip entry matching '$pattern', found $($entries.Count): $(($entries | ForEach-Object FullName) -join ', ')"
            }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0], $EntryToDest[$pattern], $true)
        }
    } finally { $zip.Dispose() }
}

# Files currently inside an install directory, relative to $OutDir with forward slashes (empty when missing).
function Get-InstalledFiles([string]$InstallDir) {
    $root = Join-Path $OutDir $InstallDir
    if (-not (Test-Path -LiteralPath $root)) { return @() }
    $base = (Resolve-Path -LiteralPath $OutDir).Path.TrimEnd('\', '/')
    @(Get-ChildItem -LiteralPath $root -Recurse -File | ForEach-Object {
        $_.FullName.Substring($base.Length + 1).Replace('\', '/')
    })
}

function Remove-LegacyFiles([System.Collections.IDictionary]$Entry) {
    if (-not $Entry.Contains('legacyFiles')) { return }
    foreach ($f in $Entry.legacyFiles) {
        $p = Join-Path $OutDir $f
        if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Force; Write-Warn $Entry.name "removed legacy file $f" }
    }
}

function Move-Atomic([string]$Source, [string]$Destination) {
    # Move-Item with -Force replaces the destination; File.Move with overwrite is atomic on the same volume.
    [IO.File]::Move($Source, $Destination, $true)
}

# ---------------------------------------------------------------------------------------------------------------
# Upstream resolvers (-Update): each returns a lock entry *without* hashes, plus the upstream-published checksum.
# ---------------------------------------------------------------------------------------------------------------
function Resolve-YtDlp {
    $rel = Invoke-GitHubApi '/repos/yt-dlp/yt-dlp/releases/latest'
    $asset = $rel.assets | Where-Object name -eq 'yt-dlp.exe'
    $sums  = $rel.assets | Where-Object name -eq 'SHA2-256SUMS'
    if (-not $asset -or -not $sums) { throw "yt-dlp release $($rel.tag_name) lacks yt-dlp.exe or SHA2-256SUMS" }
    $upstreamSha = Find-ChecksumFor (Get-RemoteText $sums.browser_download_url) 'yt-dlp.exe'
    [ordered]@{
        name     = 'yt-dlp'
        version  = $rel.tag_name
        source   = [ordered]@{ repo = 'yt-dlp/yt-dlp'; tag = $rel.tag_name; url = $asset.browser_download_url; checksumUrl = $sums.browser_download_url }
        archive  = $null
        binaries = @(
            [ordered]@{ file = "yt-dlp-$Triple.exe"; entry = $null; sha256 = $null }
        )
        _upstreamSha = $upstreamSha
    }
}

function Resolve-Ffmpeg {
    # The `latest` tag is a rolling release whose assets are replaced in place, and the dated daily builds
    # (`autobuild-YYYY-MM-DD-HH-MM`) are deleted after about two weeks. Only the last build of each month is kept
    # for years, so pin a dated build that is old enough to have survived the clean-up AND is the last dated
    # release of its calendar month among the listed ones (a retained monthly build). Its URL and archive hash
    # then stay reproducible. Candidates are tried newest first; the first with a matching asset and checksum file wins.
    $cutoff = (Get-Date).ToUniversalTime().AddDays(-20)
    $dated = [Collections.Generic.List[object]]::new()
    for ($page = 1; $page -le 15; $page++) {
        $batch = @(Invoke-GitHubApi "/repos/FFmpeg-Builds/FFmpeg-Builds/releases?per_page=100&page=$page" | ForEach-Object { $_ })
        if ($batch.Count -eq 0) { break }
        foreach ($r in $batch) {
            $m = [regex]::Match([string]$r.tag_name, '^autobuild-(\d{4})-(\d{2})-(\d{2})-(\d{2})-(\d{2})$')
            if ($m.Success -and -not $r.draft -and -not $r.prerelease) {
                $dated.Add([pscustomobject]@{
                    rel   = $r
                    month = "$($m.Groups[1].Value)-$($m.Groups[2].Value)"
                    date  = [datetime]::new([int]$m.Groups[1].Value, [int]$m.Groups[2].Value, [int]$m.Groups[3].Value)
                })
            }
        }
        if ($batch.Count -lt 100) { break }
    }
    # Tags embed a zero-padded timestamp, so the lexicographically greatest tag of a month is its last build.
    $lastOfMonth = @{}
    foreach ($d in $dated) {
        if (-not $lastOfMonth.ContainsKey($d.month) -or [string]$d.rel.tag_name -gt [string]$lastOfMonth[$d.month].rel.tag_name) { $lastOfMonth[$d.month] = $d }
    }
    $retained = @($lastOfMonth.Values | Where-Object { $_.date -le $cutoff } | Sort-Object { $_.rel.tag_name } -Descending)
    if ($retained.Count -eq 0) { throw 'could not find a retained (month-end) FFmpeg-Builds/FFmpeg-Builds autobuild release' }

    $skipped = [Collections.Generic.List[string]]::new()
    foreach ($c in $retained) {
        $rel = $c.rel
        # Release-branch (n<major>.<minor>...), shared, LGPL, win64. Pick the highest release branch.
        $assets = foreach ($a in $rel.assets) {
            if ($a.name -match '^ffmpeg-n(\d+)\.(\d+)[^/]*-win64-lgpl-shared-\1\.\2\.zip$') {
                [pscustomobject]@{ asset = $a; major = [int]$Matches[1]; minor = [int]$Matches[2] }
            }
        }
        $pick = $assets | Sort-Object major, minor -Descending | Select-Object -First 1
        $sums = $rel.assets | Where-Object name -eq 'checksums.sha256'
        if (-not $pick -or -not $sums) { $skipped.Add("$($rel.tag_name) (missing asset or checksums.sha256)"); continue }
        try { $upstreamSha = Find-ChecksumFor (Get-RemoteText $sums.browser_download_url) $pick.asset.name }
        catch { $skipped.Add("$($rel.tag_name) ($($_.Exception.Message))"); continue }
        $version = [IO.Path]::GetFileNameWithoutExtension($pick.asset.name) -replace '^ffmpeg-', '' -replace '-win64-lgpl-shared-[\d.]+$', ''
        return [ordered]@{
            name     = 'ffmpeg'
            version  = $version
            source   = [ordered]@{ repo = 'FFmpeg-Builds/FFmpeg-Builds'; tag = $rel.tag_name; url = $pick.asset.browser_download_url; checksumUrl = $sums.browser_download_url }
            archive  = [ordered]@{ sha256 = $null }
            installDir  = 'ffmpeg'
            legacyFiles = @("ffmpeg-$Triple.exe", "ffprobe-$Triple.exe")
            # Filled from the archive's bin/ folder (everything except ffplay) once it is downloaded.
            binaries = @()
            _upstreamSha = $upstreamSha
        }
    }
    throw "no retained month-end FFmpeg-Builds release has a win64 LGPL shared release-branch asset with a checksum. Tried: $($skipped -join '; ')"
}

function Resolve-Deno {
    $rel = Invoke-GitHubApi '/repos/denoland/deno/releases/latest'
    $zipName = "deno-$Triple.zip"
    $asset = $rel.assets | Where-Object name -eq $zipName
    $sums  = $rel.assets | Where-Object name -eq "$zipName.sha256sum"
    if (-not $asset -or -not $sums) { throw "deno release $($rel.tag_name) lacks $zipName or its .sha256sum" }
    # Deno publishes the output of PowerShell's `Get-FileHash | Format-List` for Windows assets, not sha256sum format.
    $txt = Get-RemoteText $sums.browser_download_url
    if ($txt -match '(?im)^\s*Hash\s*:\s*([0-9a-f]{64})\s*$') { $upstreamSha = $Matches[1].ToLowerInvariant() }
    else { $upstreamSha = Find-ChecksumFor $txt $zipName }
    [ordered]@{
        name     = 'deno'
        version  = $rel.tag_name
        source   = [ordered]@{ repo = 'denoland/deno'; tag = $rel.tag_name; url = $asset.browser_download_url; checksumUrl = $sums.browser_download_url }
        archive  = [ordered]@{ sha256 = $null }
        binaries = @(
            [ordered]@{ file = "deno-$Triple.exe"; entry = 'deno.exe'; sha256 = $null }
        )
        _upstreamSha = $upstreamSha
    }
}

# ---------------------------------------------------------------------------------------------------------------
# Install one entry. In verify mode the entry's hashes are the expectation; in update mode they are computed and
# the download is checked against $entry._upstreamSha instead.
# ---------------------------------------------------------------------------------------------------------------
function Install-Entry([System.Collections.IDictionary]$Entry, [string]$TempDir, [bool]$IsUpdate) {
    $name = $Entry.name
    $isArchive = $null -ne $Entry.archive

    if (-not $Force) {
        $allPresent = $Entry.binaries.Count -gt 0
        foreach ($b in $Entry.binaries) {
            $dest = Join-Path $OutDir $b.file
            if (-not $b.sha256 -or -not (Test-Path -LiteralPath $dest) -or (Get-Sha256 $dest) -ne $b.sha256) { $allPresent = $false; break }
        }
        if ($allPresent -and $Entry.Contains('installDir')) {
            # The directory must contain exactly the locked files: anything else is a leftover to clean up.
            $expectedFiles = @($Entry.binaries | ForEach-Object { $_.file }) | Sort-Object
            $actualFiles = @(Get-InstalledFiles $Entry.installDir) | Sort-Object
            if (($expectedFiles -join '|') -ne ($actualFiles -join '|')) { $allPresent = $false }
        }
        if ($allPresent) {
            Remove-LegacyFiles $Entry
            Write-Ok $name "already present with matching sha256, skipping ($($Entry.version))"
            return
        }
    }

    $downloadName = [IO.Path]::GetFileName(([uri]$Entry.source.url).AbsolutePath)
    $downloadPath = Join-Path $TempDir "$name-$downloadName"
    Save-RemoteFile $name $Entry.source.url $downloadPath

    # 1. Verify the downloaded artefact (archive, or the bare exe for yt-dlp).
    $downloadSha = Get-Sha256 $downloadPath
    if ($IsUpdate) {
        Assert-Sha256 $name $downloadPath $Entry._upstreamSha "upstream-published checksum of $downloadName" | Out-Null
    } else {
        $expected = if ($isArchive) { $Entry.archive.sha256 } else { $Entry.binaries[0].sha256 }
        Assert-Sha256 $name $downloadPath $expected "$downloadName" | Out-Null
    }
    if ($isArchive) { $Entry.archive.sha256 = $downloadSha }

    # 2. Produce the final binaries in the temp dir.
    $staged = @{}
    if ($isArchive) {
        if ($IsUpdate -and $Entry.Contains('installDir') -and $Entry.binaries.Count -eq 0) {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [IO.Compression.ZipFile]::OpenRead($downloadPath)
            try {
                $found = @($zip.Entries | Where-Object { $_.FullName -like '*/bin/*' -and $_.Length -gt 0 -and $_.Name -notlike 'ffplay*' } | Sort-Object Name)
            } finally { $zip.Dispose() }
            if (-not ($found.Name -contains 'ffmpeg.exe' -and $found.Name -contains 'ffprobe.exe')) { throw "[$name] archive lacks ffmpeg.exe/ffprobe.exe in bin/" }
            $Entry.binaries = @($found | ForEach-Object { [ordered]@{ file = "$($Entry.installDir)/$($_.Name)"; entry = "*/bin/$($_.Name)"; sha256 = $null } })
            # The license text travels with the binaries (the LGPL requires it) and is bundled like them.
            $Entry.binaries += [ordered]@{ file = "$($Entry.installDir)/LICENSE.txt"; entry = '*/LICENSE.txt'; sha256 = $null }
        }
        $map = @{}
        foreach ($b in $Entry.binaries) { $map[$b.entry] = Join-Path $TempDir "$name-$($b.file.Replace('/', '_'))" }
        Write-Step $name "extracting $($map.Count) file(s) from archive"
        Expand-ZipEntries $downloadPath $map
        foreach ($b in $Entry.binaries) { $staged[$b.file] = $map[$b.entry] }
    } else {
        $staged[$Entry.binaries[0].file] = $downloadPath
    }

    # 3. Verify (or record) each binary hash, then move into place atomically.
    #    Directory entries are first emptied so files of an older build cannot linger.
    foreach ($b in $Entry.binaries) {
        $src = $staged[$b.file]
        if (-not $IsUpdate -and $b.sha256 -and (Get-Sha256 $src) -ne $b.sha256) { throw "[$name] SHA-256 MISMATCH for extracted $($b.file)" }
    }
    if ($Entry.Contains('installDir')) {
        $dirPath = Join-Path $OutDir $Entry.installDir
        if (Test-Path -LiteralPath $dirPath) { Remove-Item -LiteralPath $dirPath -Recurse -Force }
    }
    Remove-LegacyFiles $Entry
    foreach ($b in $Entry.binaries) {
        $src  = $staged[$b.file]
        $dest = Join-Path $OutDir $b.file
        if ($IsUpdate -or -not $b.sha256) {
            $b.sha256 = Get-Sha256 $src
            Write-Step $name "$($b.file) sha256 = $($b.sha256)"
        } else {
            Assert-Sha256 $name $src $b.sha256 $b.file | Out-Null
        }
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dest) | Out-Null
        Move-Atomic $src $dest
        Write-Ok $name "installed $dest"
    }
}

# ---------------------------------------------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------------------------------------------
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$tempDir = Join-Path ([IO.Path]::GetTempPath()) ("downvid-sidecars-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tempDir | Out-Null

try {
    if ($Update) {
        Write-Host "== Resolving latest upstream releases (GitHub API$(if ($env:GITHUB_TOKEN) { ', authenticated' }))"
        $entries = @((Resolve-YtDlp), (Resolve-Ffmpeg), (Resolve-Deno))
        foreach ($e in $entries) { Write-Step $e.name "latest: $($e.version)  <- $($e.source.url)" }

        # Carry over hashes from the existing lock so unchanged versions can be skipped.
        if (Test-Path -LiteralPath $LockFile) {
            $old = Get-Content -LiteralPath $LockFile -Raw | ConvertFrom-Json -AsHashtable
            foreach ($e in $entries) {
                $prev = $old.sidecars | Where-Object { $_.name -eq $e.name -and $_.source.url -eq $e.source.url }
                if ($prev) {
                    if ($e.archive) { $e.archive.sha256 = $prev.archive.sha256 }
                    # FFmpeg's file list comes from the archive: reuse the locked one instead of downloading it again.
                    if ($e.binaries.Count -eq 0) { $e.binaries = @($prev.binaries); continue }
                    foreach ($b in $e.binaries) { $pb = $prev.binaries | Where-Object file -eq $b.file; if ($pb) { $b.sha256 = $pb.sha256 } }
                }
            }
        }

        foreach ($e in $entries) { Install-Entry $e $tempDir $true; $e.Remove('_upstreamSha') }

        $lock = [ordered]@{
            '$comment'  = 'Generated by scripts/fetch-sidecars.ps1 -Update. Do not edit by hand; run the script to verify/reinstall.'
            generatedAt = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
            target      = $Triple
            sidecars    = $entries
        }
        ($lock | ConvertTo-Json -Depth 10) + "`n" | Set-Content -LiteralPath $LockFile -Encoding utf8NoBOM -NoNewline
        Write-Ok 'lock' "wrote $LockFile"
    }
    else {
        if (-not (Test-Path -LiteralPath $LockFile)) { throw "lock file not found: $LockFile (run with -Update to create it)" }
        $lock = Get-Content -LiteralPath $LockFile -Raw | ConvertFrom-Json -AsHashtable
        if ($lock.target -ne $Triple) { throw "lock file targets '$($lock.target)', this script installs '$Triple'" }
        Write-Host "== Verifying sidecars pinned in $LockFile"
        foreach ($e in $lock.sidecars) {
            foreach ($b in $e.binaries) { if (-not $b.sha256) { throw "[$($e.name)] lock entry for $($b.file) has no sha256" } }
            if ($e.archive -and -not $e.archive.sha256) { throw "[$($e.name)] lock entry has no archive sha256" }
            Install-Entry $e $tempDir $false
        }
    }
    Write-Host "== Done. Binaries in $OutDir" -ForegroundColor Green
}
finally {
    if (Test-Path -LiteralPath $tempDir) { Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue }
}
