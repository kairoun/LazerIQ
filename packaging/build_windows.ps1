param(
    [string]$Version = "dev"
)

$ErrorActionPreference = "Stop"

$RootDir  = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$BuildDir = Join-Path $RootDir "build\windows"
$StageDir = Join-Path $BuildDir "LAZERIQ"
$DistDir  = Join-Path $RootDir "dist"

Write-Host "==> Building native Rust LAZERIQ Windows x64 ($Version)"
if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
New-Item -ItemType Directory -Force -Path $StageDir, (Join-Path $StageDir "realm_bridge"), $DistDir | Out-Null

# 1. Build native windowless LAZERIQ.exe (Rust release binary with embedded frontend/, locales/ and lazeriq.ico)
Write-Host "==> Compiling LAZERIQ Rust release binary (win-x64)..."
Push-Location $RootDir
try {
    $env:LAZERIQ_BUILD_VERSION = $Version
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed" }
} finally {
    Pop-Location
}

$RustExe = Join-Path $RootDir "target\release\lazeriq.exe"
if (-not (Test-Path $RustExe)) { throw "Built binary not found at $RustExe" }
Copy-Item -Force $RustExe (Join-Path $StageDir "LAZERIQ.exe")

# 2. Publish self-contained RealmBridge.exe (.NET win-x64)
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

# 3. Write VERSION metadata (frontend/ and locales/ are embedded inside LAZERIQ.exe via rust-embed)
Set-Content -Path (Join-Path $StageDir "VERSION") -Value $Version -NoNewline -Encoding UTF8

# 4. Create portable ZIP
$ZipName = "LAZERIQ-$Version-win64-portable.zip"
$ZipPath = Join-Path $DistDir $ZipName
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Write-Host "==> Packaging $ZipName ..."
Compress-Archive -Path $StageDir -DestinationPath $ZipPath -CompressionLevel Optimal

# 5. Build Inno Setup installer (.exe) if ISCC is available (preinstalled on GitHub windows-latest)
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
