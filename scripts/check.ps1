# Mandatory checks before merging. Usage: pwsh scripts/check.ps1
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $root 'src-tauri/Cargo.toml'
$failed = @()

function Step([string]$name, [scriptblock]$cmd) {
    Write-Host "==> $name" -ForegroundColor Cyan
    & $cmd
    if ($LASTEXITCODE -ne 0) { $script:failed += $name; Write-Host "FAILED: $name" -ForegroundColor Red }
}

Push-Location $root
try {
    $hasNextest = [bool](Get-Command cargo-nextest -ErrorAction SilentlyContinue)
    Step 'cargo fmt'    { cargo fmt --manifest-path $manifest --all --check }
    Step 'cargo clippy' { cargo clippy --manifest-path $manifest --workspace --all-targets -- -D warnings }
    if ($hasNextest) {
        Step 'cargo nextest' { cargo nextest run --manifest-path $manifest --workspace --no-tests=pass }
    } else {
        Step 'cargo test' { cargo test --manifest-path $manifest --workspace }
    }
    Step 'biome'        { pnpm biome check . }
    Step 'typecheck'    { pnpm typecheck }
    Step 'vitest'       { pnpm vitest run --passWithNoTests }
    Step 'bindings up to date' {
        pnpm gen:bindings | Out-Null
        if ($LASTEXITCODE -ne 0) { return }
        if (git ls-files --others --exclude-standard -- src/bindings.ts) {
            Write-Host 'src/bindings.ts is not tracked by git' -ForegroundColor Red
            $global:LASTEXITCODE = 1
            return
        }
        git diff --exit-code -- src/bindings.ts
    }
} finally {
    Pop-Location
}

if ($failed.Count -gt 0) {
    Write-Host "`nFailed checks: $($failed -join ', ')" -ForegroundColor Red
    exit 1
}
Write-Host "`nAll checks passed." -ForegroundColor Green
