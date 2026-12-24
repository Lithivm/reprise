# Build the GUI release and produce dist\reprise-windows-x64.zip for GitHub Releases.
# Asset contract expected by the in-app updater:
#   - asset name: reprise-windows-x64.zip
#   - contains: Reprise.exe, LICENSE, LICENSE-MIT, README.txt

param(
    [string]$Version
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root

& (Join-Path $PSScriptRoot "setup-env.ps1") -NoPersist | Out-Host
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

function Find-Cargo {
    $cmd = Get-Command cargo.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $candidates = @()
    if ($env:CARGO_HOME) { $candidates += Join-Path $env:CARGO_HOME "bin\cargo.exe" }
    $candidates += Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c -PathType Leaf) { return $c }
    }
    return $null
}

$cargo = Find-Cargo
if (-not $cargo) {
    Write-Host "cargo.exe not found (install Rust or add %USERPROFILE%\.cargo\bin to PATH)" -ForegroundColor Red
    exit 1
}
$cargoBin = Split-Path -Parent $cargo
if (($env:PATH -split ';') -notcontains $cargoBin) {
    $env:PATH = "$cargoBin;$env:PATH"
}

if (-not $Version) {
    $manifest = Get-Content -LiteralPath (Join-Path $root "Cargo.toml") -Raw
    if ($manifest -notmatch '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        Write-Host "Failed to read workspace version from Cargo.toml" -ForegroundColor Red
        exit 1
    }
    $Version = $Matches[1]
}

Write-Host "Building reprise-gui $Version (release)..."
& $cargo build --release -p reprise-gui
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$exe = Join-Path $root "target\release\reprise-gui.exe"
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    Write-Host "Missing build output: $exe" -ForegroundColor Red
    exit 1
}

$stage = Join-Path $root "dist\release\reprise-windows-x64"
if (Test-Path -LiteralPath $stage) {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
New-Item -ItemType Directory -Path $stage -Force | Out-Null

Copy-Item -LiteralPath $exe -Destination (Join-Path $stage "Reprise.exe")
Copy-Item -LiteralPath (Join-Path $root "LICENSE") -Destination (Join-Path $stage "LICENSE")
Copy-Item -LiteralPath (Join-Path $root "LICENSE-MIT") -Destination (Join-Path $stage "LICENSE-MIT")

$readme = @"
Reprise $Version
===============

A multi-source music downloader for Windows.

Quick start
-----------
1. Extract this archive to a folder you can write to.
2. Run Reprise.exe. Settings, state and downloads are stored relative to
   the working directory, so launch it with that folder as the working directory
   or keep the folder together.
3. Open Settings to choose appearance, output folder, proxy, quality order and
   Apple ID login.

Updating
--------
Reprise checks GitHub Releases automatically (read-only). When a new version is
available, open Settings > About and updates, then click Download and update.
The app verifies the archive SHA-256, replaces itself and restarts. There is no
manual rollback.

License
-------
AGPL-3.0-only (see LICENSE). Portions derived from Kotone / KGG-Decryptor remain
under their MIT terms (see LICENSE-MIT).
"@
Set-Content -LiteralPath (Join-Path $stage "README.txt") -Value $readme -Encoding UTF8

$zip = Join-Path $root "dist\reprise-windows-x64.zip"
if (Test-Path -LiteralPath $zip) {
    Remove-Item -LiteralPath $zip -Force
}
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip -CompressionLevel Optimal
Copy-Item -LiteralPath $exe -Destination (Join-Path $root "dist\Reprise.exe") -Force

$hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host "Packaged: $zip"
Write-Host "SHA-256 : $hash"
Write-Host ""
Write-Host "Next steps (tag must equal the workspace version):"
Write-Host "  git tag v$Version"
Write-Host "  git push origin v$Version"
Write-Host "  gh release create v$Version dist/reprise-windows-x64.zip --title `"Reprise v$Version`" --notes `"...`""
