# Builds Ryoku and puts it, with the Helium engine, in dist\Ryoku.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Version = "0.22.7.1"
$Hash = "3e78fd83315fd12c8e65ff6860eaf0af6e6e470ad045de15e79037f19145b449"
$Name = "helium_${Version}_x64-windows"
$Url = "https://github.com/imputnet/helium-windows/releases/download/$Version/$Name.zip"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Out = Join-Path $Root "dist\Ryoku"
$Old = Join-Path $Root "dist\Ryoku-old"
$Engine = Join-Path $Out "engine"
$Mark = Join-Path $Engine "version.txt"
$Cache = Join-Path $Root "dist\download"

Write-Host "[1/3] Building Ryoku..." -ForegroundColor Cyan
Push-Location $Root
try {
    # cargo writes progress to stderr, which must not count as an error.
    $ErrorActionPreference = "Continue"
    & cargo build -p ryoku --release
    $code = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    if ($code -ne 0) { throw "Cargo build failed ($code)." }
} finally { Pop-Location }

# The previous Ryoku (CEF) stays as dist\Ryoku-old.
if (Test-Path (Join-Path $Out "libcef.dll")) {
    if (Test-Path $Old) { Remove-Item -Recurse -Force $Old }
    try { Rename-Item $Out "Ryoku-old" } catch { throw "Close Ryoku first, then run BUILD.bat again." }
}
New-Item -ItemType Directory -Force $Out | Out-Null

$have = if (Test-Path $Mark) { (Get-Content $Mark -TotalCount 1).Trim() } else { "" }
if ($have -ne $Version) {
    New-Item -ItemType Directory -Force $Cache | Out-Null
    $Zip = Join-Path $Cache "$Name.zip"
    $good = { (Test-Path $Zip) -and ((Get-FileHash $Zip -Algorithm SHA256).Hash -eq $Hash) }
    # The engine can also come in pieces, for when GitHub cannot be reached.
    $Parts = @(Get-ChildItem $Cache -Filter "helium.zip.part*" -ErrorAction SilentlyContinue | Sort-Object Name)
    if ($Parts.Count -gt 0 -and -not (& $good)) {
        Write-Host "[2/3] Joining the engine's $($Parts.Count) pieces..." -ForegroundColor Cyan
        $to = [IO.File]::Create($Zip)
        try {
            foreach ($part in $Parts) {
                $from = [IO.File]::OpenRead($part.FullName)
                try { $from.CopyTo($to) } finally { $from.Close() }
            }
        } finally { $to.Close() }
    }
    if (-not (& $good)) {
        Write-Host "[2/3] Downloading the Helium engine (205 MB, once)..." -ForegroundColor Cyan
        if (Test-Path $Zip) { Remove-Item -Force $Zip }
        if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
            & curl.exe -L --fail --retry 5 --progress-bar -o $Zip $Url
        } else {
            Invoke-WebRequest $Url -OutFile $Zip -UseBasicParsing
        }
        if (-not (& $good)) { throw "The engine did not download correctly. Check your internet and run BUILD.bat again." }
    }
    Write-Host "      Unpacking..."
    $Temp = Join-Path $Cache "unpacked"
    if (Test-Path $Temp) { Remove-Item -Recurse -Force $Temp }
    Expand-Archive $Zip $Temp -Force
    if (Test-Path $Engine) {
        try { Remove-Item -Recurse -Force $Engine } catch { throw "Close Ryoku first, then run BUILD.bat again." }
    }
    Move-Item (Join-Path $Temp $Name) $Engine
    Set-Content $Mark $Version
    Remove-Item -Recurse -Force $Temp
    Remove-Item -Force $Zip
    $Parts | Remove-Item -Force
} else {
    Write-Host "[2/3] Helium engine $Version is already here." -ForegroundColor Cyan
}

Write-Host "[3/3] Finishing..." -ForegroundColor Cyan
try { Copy-Item (Join-Path $Root "target\release\ryoku.exe") (Join-Path $Out "Ryoku.exe") -Force }
catch { throw "Close Ryoku first, then run BUILD.bat again." }
foreach ($f in "CREDITS.txt", "LICENSE", "NOTICE", "licenses") { Copy-Item (Join-Path $Root $f) $Out -Recurse -Force }
Write-Host "Done: $Out\Ryoku.exe" -ForegroundColor Green
