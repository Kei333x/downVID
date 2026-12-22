# End-to-end tests of the real UI: starts downvid.exe and drives the window over CDP.
# Usage: pwsh scripts/e2e.ps1 [-Build] [-Only 02,05] [-Exe path]
# Requires: network, the sidecars in src-tauri/binaries (scripts/fetch-sidecars.ps1) and the release exe
# (-Build compiles it with "pnpm tauri build --no-bundle"). Uses temporary profiles only.
param(
  [switch]$Build,
  [string[]]$Only = @(),
  [string]$Exe = ""
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $Exe) { $Exe = Join-Path $root "src-tauri\target\release\downvid.exe" }
if ($Build -or -not (Test-Path $Exe)) {
  pnpm tauri build --no-bundle
  if ($LASTEXITCODE -ne 0) { throw "build failed" }
}
foreach ($f in "yt-dlp-x86_64-pc-windows-msvc.exe", "deno-x86_64-pc-windows-msvc.exe", "ffmpeg\ffprobe.exe") {
  if (-not (Test-Path (Join-Path $root "src-tauri\binaries\$f"))) { throw "missing sidecar: $f" }
}

$nodeArgs = @("tests/e2e/run.mjs", "--exe", $Exe)
if ($Only) { $nodeArgs += @("--only", ($Only -join ",")) }
$before = @(Get-Process downvid -ErrorAction SilentlyContinue).Count
node @nodeArgs
$code = $LASTEXITCODE

# Safety net: closes any instances launched by the test (only if there were none before).
if ($before -eq 0) {
  Get-Process downvid, yt-dlp, ffmpeg, ffprobe -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -like "$root*" } | Stop-Process -Force -ErrorAction SilentlyContinue
}
exit $code
