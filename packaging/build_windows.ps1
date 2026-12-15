param(
    [string]$Version = "dev"
)

$ErrorActionPreference = "Stop"

$RootDir  = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$BuildDir = Join-Path $RootDir "build\windows"
$StageDir = Join-Path $BuildDir "LAZERIQ"
$CacheDir = Join-Path $RootDir "build\cache"
$DistDir  = Join-Path $RootDir "dist"

# Pinned relocatable standalone Python 3.12 for Windows x64 (astral-sh/python-build-standalone)
$PyTag = "20250212"
$PyTar = "cpython-3.12.9+$PyTag-x86_64-pc-windows-msvc-install_only_stripped.tar.gz"
$PyUrl = "https://github.com/astral-sh/python-build-standalone/releases/download/$PyTag/$PyTar"

Write-Host "==> Building LAZERIQ Windows x64 ($Version)"
if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
New-Item -ItemType Directory -Force -Path $StageDir, (Join-Path $StageDir "app"), (Join-Path $StageDir "realm_bridge"), $CacheDir, $DistDir | Out-Null

# 1. Fetch & unpack standalone relocatable Python 3.12 (win-x64)
$PyTarPath = Join-Path $CacheDir $PyTar
if (-not (Test-Path $PyTarPath)) {
    Write-Host "==> Downloading standalone Python ($PyTar)..."
    curl.exe -fL --retry 3 -o $PyTarPath $PyUrl
    if ($LASTEXITCODE -ne 0) { throw "Failed to download standalone Python" }
}

Write-Host "==> Extracting Python into staging directory..."
tar.exe -xzf $PyTarPath -C $StageDir
if ($LASTEXITCODE -ne 0) { throw "Failed to extract standalone Python" }

$PyBin = Join-Path $StageDir "python\python.exe"
if (-not (Test-Path $PyBin)) { throw "python.exe not found at $PyBin" }

# 2. Install runtime Python dependencies cleanly
Write-Host "==> Installing Python runtime dependencies..."
& $PyBin -m pip install --no-cache-dir --upgrade pip -q
if ($LASTEXITCODE -ne 0) { throw "pip upgrade failed" }

& $PyBin -m pip install --no-cache-dir `
    "fastapi>=0.115.0" `
    "uvicorn[standard]>=0.32.0" `
    "websockets>=14.0" `
    "numpy>=2.0.0" `
    "rosu-pp-py>=4.0.0" `
    "pystray>=0.19.5" `
    "pillow>=10.0.0"
if ($LASTEXITCODE -ne 0) { throw "pip install dependencies failed" }

# Trim caches & test suites inside bundled Python
Get-ChildItem -Path (Join-Path $StageDir "python") -Recurse -Directory -Filter "__pycache__" -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
foreach ($trim in @("python\Lib\test", "python\Lib\idlelib", "python\Lib\tkinter")) {
    $tp = Join-Path $StageDir $trim
    if (Test-Path $tp) { Remove-Item -Recurse -Force $tp }
}

# 3. Publish self-contained RealmBridge.exe (.NET win-x64)
Write-Host "==> Publishing self-contained RealmBridge.exe (win-x64)..."
Push-Location (Join-Path $RootDir "realm_bridge")
try {
    dotnet publish -c Release -r win-x64 --self-contained true `
        -o (Join-Path $StageDir "realm_bridge") `
        /p:DebugType=None /p:DebugSymbols=false
    if ($LASTEXITCODE -ne 0) { throw "RealmBridge publish failed" }
} finally {
    Pop-Location
}

# 4. Publish native windowless LAZERIQ.exe launcher (with lazeriq.ico)
Write-Host "==> Publishing native LAZERIQ.exe launcher (win-x64)..."
$LauncherOut = Join-Path $BuildDir "launcher_pub"
if (Test-Path $LauncherOut) { Remove-Item -Recurse -Force $LauncherOut }
Push-Location (Join-Path $RootDir "packaging\windows_launcher")
try {
    dotnet publish -c Release -r win-x64 --self-contained true `
        -o $LauncherOut `
        /p:PublishSingleFile=true /p:DebugType=None /p:DebugSymbols=false
    if ($LASTEXITCODE -ne 0) { throw "LAZERIQ launcher publish failed" }
} finally {
    Pop-Location
}
Copy-Item -Force (Join-Path $LauncherOut "LAZERIQ.exe") (Join-Path $StageDir "LAZERIQ.exe")

# 5. Copy LAZERIQ backend, frontend assets, locales & VERSION
Write-Host "==> Copying backend, frontend & locales..."
Copy-Item -Recurse -Force (Join-Path $RootDir "backend") (Join-Path $StageDir "app\backend")
Copy-Item -Recurse -Force (Join-Path $RootDir "frontend") (Join-Path $StageDir "app\frontend")
Copy-Item -Recurse -Force (Join-Path $RootDir "locales") (Join-Path $StageDir "app\locales")
Set-Content -Path (Join-Path $StageDir "app\VERSION") -Value $Version -NoNewline -Encoding UTF8
Get-ChildItem -Path (Join-Path $StageDir "app") -Recurse -Directory -Filter "__pycache__" -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue

# 6. Create portable ZIP
$ZipName = "LAZERIQ-$Version-win64-portable.zip"
$ZipPath = Join-Path $DistDir $ZipName
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Write-Host "==> Packaging $ZipName ..."
Compress-Archive -Path $StageDir -DestinationPath $ZipPath -CompressionLevel Optimal

# 7. Build Inno Setup installer (.exe) if ISCC is available (preinstalled on GitHub windows-latest)
$Iscc = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
if (-not $Iscc) {
    $DefaultIscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    if (Test-Path $DefaultIscc) { $Iscc = $DefaultIscc }
}
if ($Iscc) {
    $IsccBin = if ($Iscc -is [string]) { $Iscc } else { $Iscc.Source }
    Write-Host "==> Building Inno Setup installer via $IsccBin ..."
    $IssFile = Join-Path $RootDir "packaging\lazeriq.iss"
    & $IsccBin "/DAppVersion=$Version" "/DStageDir=$StageDir" "/DOutDir=$DistDir" $IssFile
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup build failed" }
} else {
    Write-Host "==> ISCC.exe not found; skipping setup.exe (portable ZIP created)."
}

Write-Host "==> Windows build artifacts:"
Get-ChildItem -Path $DistDir | Format-Table Name, Length
