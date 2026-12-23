# Builds the installer to distribute: like "pnpm tauri build", but without this computer's folders in the executable.
# Usage: pwsh scripts/build-installer.ps1
# The compiler writes source paths, and with them the Windows user name, into panic messages: they are remapped here.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR, $root) } else { Join-Path $root 'src-tauri\target' }
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS) { throw 'unset RUSTFLAGS and CARGO_ENCODED_RUSTFLAGS first' }

# When several prefixes match, rustc uses the last one.
$maps = "$HOME=home", "$cargo=cargo", "$(rustc --print sysroot)=rust", "$root=downvid", "$target=target"
Push-Location $root
try {
    $env:CARGO_ENCODED_RUSTFLAGS = ($maps | ForEach-Object { "--remap-path-prefix=$_" }) -join [char]0x1f
    pnpm tauri build
    if ($LASTEXITCODE -ne 0) { throw 'build failed' }
} finally {
    Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
    Pop-Location
}

$bytes = [IO.File]::ReadAllBytes((Join-Path $target 'release\downvid.exe'))
$texts = [Text.Encoding]::Latin1.GetString($bytes), [Text.Encoding]::Unicode.GetString($bytes)
foreach ($folder in $HOME, $root, $target, $cargo) {
    foreach ($form in $folder, $folder.Replace('\', '/'), $folder.Replace('\', '\\')) {
        if ($texts.Where({ $_.Contains($form, 'OrdinalIgnoreCase') })) { throw "the executable contains a local path: $form" }
    }
}

$version = (Get-Content (Join-Path $root 'package.json') -Raw | ConvertFrom-Json).version
$installer = Get-Item (Join-Path $target "release\bundle\nsis\downVID_${version}_x64-setup.exe")
Write-Host "No local paths in the executable." -ForegroundColor Green
Write-Host "$($installer.FullName)`nSHA-256: $((Get-FileHash $installer).Hash.ToLower())"
