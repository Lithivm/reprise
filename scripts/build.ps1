param(
    [switch]$Release,
    [switch]$Timings,
    [switch]$NoLaunch
)

# Fast incremental build of the GUI by default, update dist\Reprise.exe, and launch it
# with the repo root as cwd (state/reprise.toml/downloads are cwd-relative).
# -Release uses the optimized release profile (see scripts\release.ps1 for formal builds).

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root

# Only affects this process: inherits persisted user env, or auto-detects without persisting.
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

if ($Release) {
    $profile = "release"
    $cargoArgs = @("build", "--release", "-p", "reprise-gui")
} else {
    $profile = "debug"
    $cargoArgs = @("build", "-p", "reprise-gui")
}
$src = Join-Path $root "target\$profile\reprise-gui.exe"
if ($Timings) { $cargoArgs += "--timings" }
$sw = [Diagnostics.Stopwatch]::StartNew()
Write-Host "Building reprise-gui ($profile)..."
& $cargo @cargoArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$sw.Stop()
Write-Host ("Build finished in {0:N1}s" -f $sw.Elapsed.TotalSeconds)

# 目标目录超过阈值时自动回收旧产物（只删旧 hash/incremental，保留当前缓存）。
& (Join-Path $PSScriptRoot "clean-target.ps1") -Profile $profile -Apply

$distDir = Join-Path $root "dist"
$dst = Join-Path $distDir "Reprise.exe"
# The dev build is a debug binary: keep it under a distinct name so dist\Reprise.exe
# always stays the optimized release artifact produced by scripts\release.ps1.
if (-not $Release) { $dst = Join-Path $distDir "Reprise-dev.exe" }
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

if ($NoLaunch) {
    Write-Host "Built (not launched): $dst"
    exit 0
}

Start-Process -FilePath $dst -WorkingDirectory $root
