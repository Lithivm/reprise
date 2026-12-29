param(
    [ValidateSet("debug", "release")]
    [string]$Profile = "debug",
    [int]$ThresholdGB = 12,
    [switch]$Apply
)

# Reclaim stale Cargo 1.100 build artifacts.
#
# Cargo 1.100 stores unit outputs in target/{profile}/build/<crate>/<hash>/out.
# Switching profile/feature/flags creates a new <hash> dir per crate and the old
# ones are never removed, so target can grow to tens of GB.
#
# Safety: ask cargo which unit dirs the current build actually uses
# (compiler-artifact filenames + build-script-executed out_dir) and only delete
# dirs that are not in that whitelist AND were not touched for 24h. A mtime-only
# heuristic once deleted a live `windows` rlib and forced a full rebuild.

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root "target"
if (-not (Test-Path -LiteralPath $target)) { exit 0 }

function Get-DirSizeMB([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { return 0.0 }
    $bytes = (Get-ChildItem -LiteralPath $path -Recurse -File -Force -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum).Sum
    if ($null -eq $bytes) { return 0.0 }
    return $bytes / 1MB
}

$totalMB = Get-DirSizeMB $target
if (-not $Apply -and $totalMB -lt ($ThresholdGB * 1024)) {
    Write-Host ("target: {0:N1} MB (below {1} GB threshold)" -f $totalMB, $ThresholdGB)
    exit 0
}

$cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
if (-not $cargo) {
    $cargoPath = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
    if (Test-Path -LiteralPath $cargoPath) { $cargo = $cargoPath }
}
if (-not $cargo) { exit 0 }

$cargoArgs = @("build", "-p", "reprise-gui", "--message-format=json")
if ($Profile -eq "release") { $cargoArgs = @("build", "--release", "-p", "reprise-gui", "--message-format=json") }
$used = New-Object "System.Collections.Generic.HashSet[string]"
$prevEap = $ErrorActionPreference
$ErrorActionPreference = "Continue"
$cargoLines = & $cargo @cargoArgs 2>&1
$ErrorActionPreference = $prevEap
foreach ($line in $cargoLines) {
    try { $artifact = $line | ConvertFrom-Json } catch { continue }
    $paths = @()
    if ($artifact.reason -eq "compiler-artifact") { $paths = @($artifact.filenames) }
    elseif ($artifact.reason -eq "build-script-executed") { $paths = @($artifact.out_dir) }
    else { continue }
    foreach ($file in $paths) {
        if (-not $file) { continue }
        $m = [regex]::Match(($file -replace '\\', '/'), "/build/([^/]+)/([0-9a-f]{16})/out")
        if ($m.Success) {
            [void]$used.Add("$($m.Groups[1].Value)/$($m.Groups[2].Value)")
        }
    }
}
if ($used.Count -eq 0) {
    Write-Host "target cleanup: no live unit dirs detected, skip" -ForegroundColor Yellow
    exit 0
}

$toRemove = New-Object System.Collections.Generic.List[string]
$buildRoot = Join-Path $target "$Profile\build"
$cutoff = (Get-Date).AddHours(-24)
if (Test-Path -LiteralPath $buildRoot) {
    foreach ($crate in (Get-ChildItem -LiteralPath $buildRoot -Directory)) {
        foreach ($hash in (Get-ChildItem -LiteralPath $crate.FullName -Directory)) {
            if (-not $used.Contains("$($crate.Name)/$($hash.Name)")) {
                if ($hash.LastWriteTime -lt $cutoff) { $toRemove.Add($hash.FullName) }
            }
        }
    }
}

$incremental = Join-Path $target "$Profile\incremental"
if (Test-Path -LiteralPath $incremental) {
    $dirs = Get-ChildItem -LiteralPath $incremental -Directory |
        Sort-Object LastWriteTime -Descending
    foreach ($old in ($dirs | Select-Object -Skip 1)) {
        if ($old.LastWriteTime -lt $cutoff) { $toRemove.Add($old.FullName) }
    }
}

$timings = Join-Path $target "cargo-timings"
if (Test-Path -LiteralPath $timings) {
    $reports = Get-ChildItem -LiteralPath $timings -File -Filter "*.html" |
        Sort-Object LastWriteTime -Descending
    foreach ($old in ($reports | Select-Object -Skip 1)) { $toRemove.Add($old.FullName) }
}

$freedMB = 0.0
foreach ($path in $toRemove) {
    $freedMB += Get-DirSizeMB $path
    if ($Apply) {
        try { Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction Stop }
        catch { Write-Host ("skip (locked): {0}" -f $path) -ForegroundColor Yellow }
    }
}
$verb = if ($Apply) { "cleaned" } else { "dry-run: would clean" }
Write-Host ("target cleanup [{0}] ({1}): {2} stale items, {3:N1} MB; target {4:N1} MB now" -f `
    $Profile, $verb, $toRemove.Count, $freedMB, (Get-DirSizeMB $target))
