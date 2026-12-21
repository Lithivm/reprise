param(
    [switch]$NoPersist
)

# Detect GPUI GUI build prerequisites (GPUI_FXC_PATH, WinLibs mingw64 windres/gcc) and
# apply them to the current process. By default also persist them to the user environment
# so plain `cargo build/run/test` works from any terminal.

$ErrorActionPreference = "Stop"

function Find-Fxc {
    if ($env:GPUI_FXC_PATH -and (Test-Path -LiteralPath $env:GPUI_FXC_PATH)) {
        return $env:GPUI_FXC_PATH
    }
    $roots = @(
        (Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"),
        (Join-Path $env:ProgramFiles "Windows Kits\10\bin"),
        (Join-Path $env:LOCALAPPDATA "Programs\Windows Kits\10\bin")
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
    foreach ($root in $roots) {
        $versions = Get-ChildItem -LiteralPath $root -Directory |
            Sort-Object { try { [version]$_.Name } catch { [version]"0.0" } } -Descending
        foreach ($dir in $versions) {
            foreach ($candidate in @((Join-Path $dir.FullName "x64\fxc.exe"), (Join-Path $dir.FullName "fxc.exe"))) {
                if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                    return $candidate
                }
            }
        }
    }
    return $null
}

function Find-MingwBin {
    $existing = Get-Command windres.exe -ErrorAction SilentlyContinue
    if ($existing) {
        $dir = Split-Path -Parent $existing.Source
        if (Test-Path -LiteralPath (Join-Path $dir "gcc.exe")) {
            return $dir
        }
    }
    $candidates = @()
    $winget = Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages"
    if (Test-Path -LiteralPath $winget) {
        $candidates += Get-ChildItem -LiteralPath $winget -Directory -Filter "*WinLibs*" -ErrorAction SilentlyContinue |
            ForEach-Object { Join-Path $_.FullName "mingw64\bin" }
    }
    $candidates += @(
        (Join-Path $env:LOCALAPPDATA "Programs\mingw64\bin"),
        "C:\msys64\mingw64\bin",
        "C:\msys64\ucrt64\bin",
        "C:\mingw64\bin",
        "C:\ProgramData\mingw64\mingw64\bin"
    )
    foreach ($dir in $candidates) {
        if ((Test-Path -LiteralPath (Join-Path $dir "windres.exe")) -and
            (Test-Path -LiteralPath (Join-Path $dir "gcc.exe"))) {
            return $dir
        }
    }
    return $null
}

$fxc = Find-Fxc
$mingw = Find-MingwBin
$missing = @()

if ($fxc) {
    $env:GPUI_FXC_PATH = $fxc
} else {
    $missing += "fxc.exe (Windows SDK)"
}

if ($mingw) {
    $parts = $env:PATH -split ';' | Where-Object { $_ }
    if ($parts -notcontains $mingw) {
        $env:PATH = "$mingw;$env:PATH"
    }
} else {
    $missing += "windres.exe/gcc.exe (WinLibs mingw64)"
}

if ($missing.Count -gt 0) {
    Write-Host "Missing build prerequisites:" -ForegroundColor Red
    $missing | ForEach-Object { Write-Host "  - $_" }
    Write-Host ""
    Write-Host "Install Windows SDK (fxc.exe) and WinLibs mingw64, e.g.:"
    Write-Host "  winget install BrechtSanders.WinLibs.POSIX.UCRT"
    Write-Host "Then re-run: powershell -ExecutionPolicy Bypass -File scripts\setup-env.ps1"
    exit 1
}

if (-not $NoPersist) {
    if ([Environment]::GetEnvironmentVariable("GPUI_FXC_PATH", "User") -ne $fxc) {
        [Environment]::SetEnvironmentVariable("GPUI_FXC_PATH", $fxc, "User")
    }
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($null -eq $userPath) { $userPath = "" }
    $entries = $userPath -split ';' | Where-Object { $_ }
    if ($entries -notcontains $mingw) {
        $newPath = (@($mingw) + $entries) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
        Write-Host "Added to user PATH: $mingw"
    }
    Write-Host "Saved GPUI_FXC_PATH (User): $fxc"
}

Write-Host "GPUI_FXC_PATH = $fxc"
Write-Host "WinLibs bin   = $mingw"

exit 0
