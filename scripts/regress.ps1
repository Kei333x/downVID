# Regression run on real URLs. Usage: pwsh scripts/regress.ps1 [-Filter <text>]
# Actually downloads the content listed in tests/regress-urls.txt through the downVID queue: needs network.
param([string]$Filter = '')
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $root 'src-tauri/Cargo.toml'
$bin = Join-Path $root 'src-tauri/binaries'

$missing = @(
    'yt-dlp-x86_64-pc-windows-msvc.exe', 'deno-x86_64-pc-windows-msvc.exe',
    'ffmpeg/ffmpeg.exe', 'ffmpeg/ffprobe.exe'
) | Where-Object { -not (Test-Path (Join-Path $bin $_)) }
if ($missing) {
    Write-Host "Missing sidecars in src-tauri/binaries: $($missing -join ', ')" -ForegroundColor Red
    Write-Host 'Run this first: pwsh scripts/fetch-sidecars.ps1' -ForegroundColor Yellow
    exit 2
}

$report = Join-Path $root 'src-tauri/target/regress-report.md'
Remove-Item $report -ErrorAction SilentlyContinue
$env:DV_REGRESS = '1'
$env:DV_REGRESS_FILTER = $Filter
$env:DV_REGRESS_REPORT = $report
Push-Location $root
try {
    cargo test --manifest-path $manifest -p dv-queue --test regress -- --nocapture
    $code = $LASTEXITCODE
} finally {
    Pop-Location
    Remove-Item Env:DV_REGRESS, Env:DV_REGRESS_FILTER, Env:DV_REGRESS_REPORT -ErrorAction SilentlyContinue
}
if (Test-Path $report) {
    Write-Host ''
    Get-Content $report
} else {
    Write-Host 'No summary produced: the test did not run to the end.' -ForegroundColor Red
}
exit $code
