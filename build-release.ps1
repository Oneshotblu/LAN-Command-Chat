<#
  Builds a release of LAN Command Chat and packages it into .\dist

    powershell -ExecutionPolicy Bypass -File .\build-release.ps1                 # test + build + package
    powershell -ExecutionPolicy Bypass -File .\build-release.ps1 -SkipTests
    powershell -ExecutionPolicy Bypass -File .\build-release.ps1 -Bump minor    # raise the version first
    powershell -ExecutionPolicy Bypass -File .\build-release.ps1 -Bump patch -SkipTests

  The version lives in one file, VERSION, as MAJOR.MINOR.PATCH:
  patch = bug fixes, minor = new features, major = big changes.
  -Bump raises it before building (none, the default, keeps it as it is): patch = x.y.(z+1),
  minor = x.(y+1).0, major = (x+1).0.0. The same version is written into the .exe and .apk
  version info, shown in Settings > About, and used in every file name:

    dist\LAN-Command-Chat-1.1.0.exe          standalone program (runs without installing)
    dist\LAN-Command-Chat-Setup-1.1.0.exe    setup wizard with the program inside (per user, no admin)
    dist\LAN-Command-Chat-1.1.0-win64.zip    portable package (program, installer shortcut, user guide)
    dist\LAN-Command-Chat-1.1.0.apk          Android app (if the Android SDK/NDK and cargo-apk are installed)

  The package version lines in Cargo.toml, setup\Cargo.toml and android\Cargo.toml are kept in sync
  with VERSION at the start of every release. Files of earlier versions are moved to dist\older\.
#>
param([switch]$SkipTests, [ValidateSet('none', 'patch', 'minor', 'major')][string]$Bump = 'none')
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# The one version, MAJOR.MINOR.PATCH, stored in VERSION.
$versionFile = Join-Path $PSScriptRoot 'VERSION'
$version = (Get-Content $versionFile -Raw).Trim()
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "VERSION must be MAJOR.MINOR.PATCH, found '$version'" }
$major, $minor, $patch = $version -split '\.' | ForEach-Object { [int]$_ }
switch ($Bump) {
    'patch' { $patch++ }
    'minor' { $minor++; $patch = 0 }
    'major' { $major++; $minor = 0; $patch = 0 }
}
$tag = "$major.$minor.$patch"
if ($tag -ne $version) {
    Set-Content -Encoding ascii -Path $versionFile -Value $tag
    $version = $tag
}
Write-Host "LAN Command Chat $tag" -ForegroundColor Cyan

# Keep the three Cargo.toml package versions equal to VERSION (only the first `version =` line).
foreach ($toml in @('Cargo.toml', 'setup\Cargo.toml', 'android\Cargo.toml')) {
    $path = Join-Path $PSScriptRoot $toml
    $content = Get-Content $path -Raw
    $content = [regex]::Replace($content, '(?m)^version\s*=\s*"[^"]*"', "version = `"$version`"", 1)
    [System.IO.File]::WriteAllText($path, $content, (New-Object System.Text.UTF8Encoding $false))
}

# PyroWave (GPU video for the remote desktop): its DLL is built once (third_party\build-pyrowave.ps1, needs git
# and the Visual Studio C++ tools) and embedded in the program by cargo. Run in its own PowerShell so the Visual
# Studio environment it sets up doesn't leak into the builds below. If it can't be built the release simply goes
# out without PyroWave.
Write-Host "PyroWave..." -ForegroundColor Cyan
powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'third_party\build-pyrowave.ps1')
if ($LASTEXITCODE -ne 0 -and -not (Test-Path (Join-Path $PSScriptRoot 'third_party\bin\lancc_pyrowave.dll'))) {
    Write-Host "PyroWave DLL not built: this release goes out without PyroWave." -ForegroundColor Yellow
}

if (-not $SkipTests) {
    Write-Host "Running tests..." -ForegroundColor Cyan
    cargo test --release
    if ($LASTEXITCODE -ne 0) { throw "Tests failed" }
}

Write-Host "Building release..." -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "Build failed" }

$dist = Join-Path $PSScriptRoot 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null
# Keep earlier revisions out of the way (but don't delete them).
$older = Join-Path $dist 'older'
Get-ChildItem $dist -File | Where-Object { $_.Name -like 'LAN-Command-Chat*' -or $_.Name -eq 'LAN Command Chat.exe' } | ForEach-Object {
    New-Item -ItemType Directory -Force $older | Out-Null
    Move-Item $_.FullName (Join-Path $older $_.Name) -Force
}
$stage = Join-Path $dist 'LAN Command Chat'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null

$exeName = "LAN-Command-Chat-$tag.exe"
$exe = Join-Path $dist $exeName
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
Copy-Item (Join-Path $targetDir 'release\lan_command_chat.exe') $exe -Force
Copy-Item $exe (Join-Path $stage $exeName) -Force
Copy-Item 'USER-GUIDE.md' (Join-Path $stage 'USER-GUIDE.md') -Force
Copy-Item 'third_party\NOTICE-PyroWave.txt' (Join-Path $stage 'NOTICE-PyroWave.txt') -Force
Set-Content -Encoding ascii -Path (Join-Path $stage 'Install LAN Command Chat.cmd') -Value @(
    '@echo off',
    'rem Installs LAN Command Chat for the current user (no admin rights needed).',
    "start `"`" `"%~dp0$exeName`" --install"
)
Write-Host "Program: $exe" -ForegroundColor Green

# Android app (needs the Android SDK + NDK, Java from Android Studio, and `cargo install cargo-apk`).
# Built before packaging so the APK goes beside the program in the portable zip and in the setup.
$apkBuilt = $null
$sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { "$env:LOCALAPPDATA\Android\Sdk" }
$ndk = Get-ChildItem "$sdk\ndk" -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending | Select-Object -First 1
$jbr = "C:\Program Files\Android\Android Studio\jbr"
if ($ndk -and (Get-Command cargo-apk -ErrorAction SilentlyContinue)) {
    Write-Host "Building the Android app..." -ForegroundColor Cyan
    $env:ANDROID_HOME = $sdk; $env:ANDROID_SDK_ROOT = $sdk; $env:ANDROID_NDK_ROOT = $ndk.FullName
    if (-not $env:JAVA_HOME -and (Test-Path $jbr)) { $env:JAVA_HOME = $jbr }
    if ($env:JAVA_HOME) { $env:PATH = "$env:JAVA_HOME\bin;$env:PATH" }
    Push-Location android
    $savedTargetDir = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = $null   # the Android app keeps its own android\target folder
    cargo apk build --release
    $ok = $LASTEXITCODE -eq 0
    $env:CARGO_TARGET_DIR = $savedTargetDir
    Pop-Location
    if ($ok) {
        $apk = Join-Path $dist "LAN-Command-Chat-$tag.apk"
        Copy-Item 'android\target\release\apk\LAN-Command-Chat.apk' $apk -Force
        $apkBuilt = $apk
        Write-Host "Android app: $apk" -ForegroundColor Green
    } else {
        Write-Host "Android build failed: this release goes out without the APK." -ForegroundColor Yellow
        $apkBuilt = $null
    }
} else {
    Write-Host "Android SDK/NDK or cargo-apk not found: skipped the Android app." -ForegroundColor Yellow
}
if ($apkBuilt) {
    Copy-Item $apkBuilt (Join-Path $stage 'LAN-Command-Chat.apk') -Force
}

$zip = Join-Path $dist "LAN-Command-Chat-$tag-win64.zip"
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -Force
Write-Host "Portable package: $zip" -ForegroundColor Green

# The dedicated setup program: carries the program inside it (compressed) and installs it for
# the current user with a small wizard (no administrator rights).
Write-Host "Building the setup program..." -ForegroundColor Cyan
$env:LANCC_SETUP_PAYLOAD = (Resolve-Path (Join-Path $targetDir 'release\lan_command_chat.exe')).Path
$env:LANCC_SETUP_APK = $apkBuilt
Push-Location setup
cargo build --release
$ok = $LASTEXITCODE -eq 0
Pop-Location
$env:LANCC_SETUP_PAYLOAD = $null
$env:LANCC_SETUP_APK = $null
if (-not $ok) { throw "Setup build failed" }
$setupTarget = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'setup\target' }
$setup = Join-Path $dist "LAN-Command-Chat-Setup-$tag.exe"
Copy-Item (Join-Path $setupTarget 'release\lancc_setup.exe') $setup -Force
Write-Host "Setup: $setup" -ForegroundColor Green
Write-Host "Done: version $tag." -ForegroundColor Green
