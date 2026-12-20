# Incremental release build of the GUI, update dist\reprise-gui.exe, and launch it
# with the repo root as cwd (state/reprise.toml/downloads are cwd-relative).

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root

# Only affects this process: inherits persisted user env, or auto-detects without persisting.
& (Join-Path $PSScriptRoot "setup-env.ps1") -NoPersist | Out-Host
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "Building reprise-gui (release)..."
& cargo build --release -p reprise-gui
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$src = Join-Path $root "target\release\reprise-gui.exe"
$distDir = Join-Path $root "dist"
$dst = Join-Path $distDir "reprise-gui.exe"
if (-not (Test-Path -LiteralPath $distDir)) {
    New-Item -ItemType Directory -Path $distDir | Out-Null
}
try {
    Copy-Item -LiteralPath $src -Destination $dst -Force
} catch {
    Write-Host "Failed to update $dst (is the GUI still running?): $_" -ForegroundColor Red
    exit 1
}
Write-Host "Packaged: $dst"

Start-Process -FilePath $dst -WorkingDirectory $root
