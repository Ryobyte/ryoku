<#
.SYNOPSIS
    Builds and packages NovaRust Browser (Rust + CEF Chrome Runtime + Native Metasearch)
    for Windows (x86_64-pc-windows-msvc) into a standalone portable .zip bundle (and optional Inno Setup installer).

.PARAMETER Profile
    Cargo build profile: 'release' (default) or 'debug'.

.PARAMETER SkipZip
    Skip creating the portable .zip archive (useful during rapid local testing).

.PARAMETER BuildInstaller
    Attempt to compile scripts\installer-windows.iss using Inno Setup (iscc.exe) if installed.
#>
[CmdletBinding()]
param(
    [ValidateSet("release", "debug")]
    [string]$Profile = "release",
    [switch]$SkipZip,
    [switch]$BuildInstaller
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$CefRoot = if ($env:CEF_PATH) { $env:CEF_PATH } else { Join-Path $RepoRoot "cef_binaries" }
$env:CEF_PATH = $CefRoot

Write-Host "==> NovaRust Browser Windows Build & Packaging ($Profile)" -ForegroundColor Cyan
Write-Host "    Repository : $RepoRoot"
Write-Host "    CEF_PATH   : $CefRoot"

# ---------------------------------------------------------------------------
# 1. Auto-locate CMake & Ninja from Visual Studio Build Tools if not on PATH
# ---------------------------------------------------------------------------
function Ensure-BuildToolsOnPath {
    $hasCmake = [bool](Get-Command cmake -ErrorAction SilentlyContinue)
    $hasNinja = [bool](Get-Command ninja -ErrorAction SilentlyContinue)
    if ($hasCmake -and $hasNinja) {
        return
    }

    $vsRoots = @(
        "C:\Program Files\Microsoft Visual Studio",
        "C:\Program Files (x86)\Microsoft Visual Studio"
    )
    foreach ($root in $vsRoots) {
        if (-not (Test-Path $root)) { continue }
        $cmakeDirs = Get-ChildItem -Path $root -Recurse -Filter "cmake.exe" -ErrorAction SilentlyContinue |
            Select-Object -First 1
        $ninjaDirs = Get-ChildItem -Path $root -Recurse -Filter "ninja.exe" -ErrorAction SilentlyContinue |
            Select-Object -First 1

        if ($cmakeDirs) {
            $env:PATH = "$($cmakeDirs.DirectoryName);$env:PATH"
            $hasCmake = $true
        }
        if ($ninjaDirs) {
            $env:PATH = "$($ninjaDirs.DirectoryName);$env:PATH"
            $hasNinja = $true
        }
        if ($hasCmake -and $hasNinja) {
            Write-Host "    Found VS BuildTools CMake & Ninja automatically." -ForegroundColor Green
            return
        }
    }

    if (-not $hasCmake) {
        throw "CMake was not found on PATH or inside Visual Studio Build Tools. Install CMake or Visual Studio C++ CMake tools."
    }
}

Ensure-BuildToolsOnPath

# ---------------------------------------------------------------------------
# 2. Build novarust-browser (cef-dll-sys downloads CEF automatically into CEF_PATH if needed)
# ---------------------------------------------------------------------------
Push-Location $RepoRoot
try {
    $cargoArgs = @("build", "-p", "novarust-browser")
    if ($Profile -eq "release") {
        $cargoArgs += "--release"
    }
    Write-Host "==> Running: cargo $($cargoArgs -join ' ')" -ForegroundColor Cyan
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "Cargo build failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

# ---------------------------------------------------------------------------
# 3. Locate compiled binary and extracted CEF runtime directory
# ---------------------------------------------------------------------------
$BinPath = Join-Path $RepoRoot "target\$Profile\novarust-browser.exe"
if (-not (Test-Path $BinPath)) {
    $BinPath = Join-Path $RepoRoot "target\x86_64-pc-windows-msvc\$Profile\novarust-browser.exe"
}
if (-not (Test-Path $BinPath)) {
    throw "Could not locate built executable at $BinPath"
}

$CefBinDir = Get-ChildItem -Path $CefRoot -Recurse -Filter "libcef.dll" -ErrorAction SilentlyContinue |
    Select-Object -First 1 |
    ForEach-Object { $_.DirectoryName }

if (-not $CefBinDir) {
    throw "Could not locate libcef.dll under $CefRoot. Ensure CEF binaries were downloaded."
}
Write-Host "    CEF runtime dir : $CefBinDir"

# Support both flat download-cef layout and classic Release/ + Resources/ layout
$CefResDir = $CefBinDir
$ParentDir = Split-Path $CefBinDir -Parent
$ClassicRes = Join-Path $ParentDir "Resources"
if (Test-Path $ClassicRes) {
    $CefResDir = $ClassicRes
}

# ---------------------------------------------------------------------------
# 4. Assemble standalone portable bundle in dist/novarust-browser-windows-x86_64
# ---------------------------------------------------------------------------
$DistRoot = Join-Path $RepoRoot "dist"
$StageDir = Join-Path $DistRoot "Ryoku"

if (Test-Path $StageDir) {
    Remove-Item -Recurse -Force $StageDir
}
New-Item -ItemType Directory -Path $StageDir -Force | Out-Null

Write-Host "==> Bundling executable, CEF DLLs, and Chromium resources..." -ForegroundColor Cyan
Copy-Item -Path $BinPath -Destination (Join-Path $StageDir "Ryoku.exe") -Force

$RuntimePatterns = @("*.dll", "*.bin", "*.json", "icudtl.dat", "*.pak")
foreach ($pattern in $RuntimePatterns) {
    Get-ChildItem -Path $CefBinDir -Filter $pattern -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -ne "archive.json" } |
        ForEach-Object { Copy-Item -Path $_.FullName -Destination $StageDir -Force }
}

if ($CefResDir -ne $CefBinDir) {
    foreach ($pattern in @("icudtl.dat", "*.pak")) {
        Get-ChildItem -Path $CefResDir -Filter $pattern -File -ErrorAction SilentlyContinue |
            ForEach-Object { Copy-Item -Path $_.FullName -Destination $StageDir -Force }
    }
}

$LocalesSrc = Join-Path $CefResDir "locales"
if (Test-Path $LocalesSrc) {
    Copy-Item -Path $LocalesSrc -Destination (Join-Path $StageDir "locales") -Recurse -Force
} else {
    throw "Missing CEF locales directory at $LocalesSrc"
}

$SwiftShaderSrc = Join-Path $CefBinDir "swiftshader"
if (Test-Path $SwiftShaderSrc) {
    Copy-Item -Path $SwiftShaderSrc -Destination (Join-Path $StageDir "swiftshader") -Recurse -Force
}

# Verify critical CEF runtime files are bundled
foreach ($required in @("Ryoku.exe", "libcef.dll", "chrome_elf.dll", "icudtl.dat", "resources.pak", "v8_context_snapshot.bin")) {
    if (-not (Test-Path (Join-Path $StageDir $required))) {
        throw "Verification failed: missing required runtime file '$required' in $StageDir"
    }
}

Write-Host "    Portable bundle ready: $StageDir" -ForegroundColor Green

# ---------------------------------------------------------------------------
# 5. Create portable .zip archive
# ---------------------------------------------------------------------------
if (-not $SkipZip) {
    $ZipPath = Join-Path $DistRoot "novarust-browser-windows-x86_64.zip"
    if (Test-Path $ZipPath) {
        Remove-Item -Force $ZipPath
    }
    Write-Host "==> Creating portable archive: $ZipPath" -ForegroundColor Cyan
    Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal
    Write-Host "    Created: $ZipPath" -ForegroundColor Green
}

# ---------------------------------------------------------------------------
# 6. Optional Inno Setup Windows installer
# ---------------------------------------------------------------------------
if ($BuildInstaller) {
    $Iscc = Get-Command iscc -ErrorAction SilentlyContinue
    if ($Iscc) {
        $IssPath = Join-Path $PSScriptRoot "installer-windows.iss"
        Write-Host "==> Building Inno Setup installer via $IssPath" -ForegroundColor Cyan
        & $Iscc.Source "/DSourceDir=$StageDir" "/DOutputDir=$DistRoot" $IssPath
        if ($LASTEXITCODE -ne 0) {
            throw "Inno Setup compilation failed with exit code $LASTEXITCODE"
        }
    } else {
        Write-Warning "Inno Setup (iscc.exe) not found on PATH; skipping installer generation."
    }
}

Write-Host "==> Windows packaging completed successfully!" -ForegroundColor Green
