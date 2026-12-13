<#
  Builds third_party\bin\lancc_pyrowave.dll (PyroWave, the GPU wavelet codec, plus the small C ABI
  the app talks to). The app embeds that file when it exists; without it the app builds and runs
  all the same, just without PyroWave.

    powershell -ExecutionPolicy Bypass -File third_party\build-pyrowave.ps1          # build if out of date
    powershell -ExecutionPolicy Bypass -File third_party\build-pyrowave.ps1 -Force   # rebuild

  Needs: git, and the Visual Studio C++ tools (Build Tools 2022 or newer, with CMake and Ninja,
  which Visual Studio installs itself). No Vulkan SDK: PyroWave's shaders are precompiled and the
  Vulkan driver is loaded from the PC at run time.
  Sources (fetched here when missing, at exactly these commits, all MIT):
    pyrowave          https://github.com/Themaister/pyrowave   a32b05e03d70826b19d4d11ff74fe166ed74371b
    pyrowave/Granite  https://github.com/Themaister/Granite    53090429539bf3404250d18fe58db971f0907c04
#>
param([switch]$Force)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$bin = Join-Path $here 'bin'
$dll = Join-Path $bin 'lancc_pyrowave.dll'
$src = Join-Path $here 'pyrowave'
$granite = Join-Path $src 'Granite'
$build = Join-Path $here 'pyrowave-build'
$pyroCommit = 'a32b05e03d70826b19d4d11ff74fe166ed74371b'
$graniteCommit = '53090429539bf3404250d18fe58db971f0907c04'

$inputs = @('lancc_pyrowave.cpp', 'CMakeLists.txt', 'build-pyrowave.ps1') | ForEach-Object { Get-Item (Join-Path $here $_) }
if (-not $Force -and (Test-Path $dll)) {
    $built = (Get-Item $dll).LastWriteTimeUtc
    if (-not ($inputs | Where-Object { $_.LastWriteTimeUtc -gt $built })) {
        Write-Host "PyroWave DLL is up to date: $dll"
        return
    }
}

function Git-Run { param([string]$dir, [string[]]$gitArgs) & git -C $dir @gitArgs; if ($LASTEXITCODE -ne 0) { throw "git $($gitArgs -join ' ') failed" } }

# --- sources at the pinned commits
if (-not (Test-Path (Join-Path $src 'CMakeLists.txt'))) {
    Write-Host 'Fetching PyroWave...' -ForegroundColor Cyan
    git clone https://github.com/Themaister/pyrowave.git $src
    if ($LASTEXITCODE -ne 0) { throw 'git clone pyrowave failed' }
}
if ((& git -C $src rev-parse HEAD).Trim() -ne $pyroCommit) { Git-Run $src @('checkout', '-q', $pyroCommit) }
if (-not (Test-Path (Join-Path $granite 'CMakeLists.txt'))) {
    Write-Host 'Fetching Granite (Vulkan layer only)...' -ForegroundColor Cyan
    New-Item -ItemType Directory -Force $granite | Out-Null
    Git-Run $granite @('init', '-q', '.')
    Git-Run $granite @('remote', 'add', 'origin', 'https://github.com/Themaister/Granite')
    Git-Run $granite @('fetch', '--depth', '1', 'origin', $graniteCommit)
    Git-Run $granite @('checkout', '-q', 'FETCH_HEAD')
}
if (-not (Test-Path (Join-Path $granite 'third_party\volk\volk.h')) -or -not (Test-Path (Join-Path $granite 'third_party\khronos\vulkan-headers\include'))) {
    Git-Run $granite @('submodule', 'update', '--init', '--depth', '1', 'third_party/volk', 'third_party/khronos/vulkan-headers')
}

# --- the MSVC environment and CMake/Ninja (from PATH, or from a Visual Studio install)
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$installs = @()
if (Test-Path $vswhere) {
    $installs = @(& $vswhere -all -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
}
if (-not $installs) { throw 'No Visual Studio C++ tools found (install "Build Tools for Visual Studio" with the C++ workload).' }
$vcvars = $installs | ForEach-Object { Join-Path $_ 'VC\Auxiliary\Build\vcvars64.bat' } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $vcvars) { throw 'vcvars64.bat not found.' }
$envDump = cmd /c "`"$vcvars`" >nul && set"
foreach ($line in $envDump) { if ($line -match '^([^=]+)=(.*)$') { Set-Item -Path "Env:$($Matches[1])" -Value $Matches[2] } }
if (-not (Get-Command cmake -ErrorAction SilentlyContinue) -or -not (Get-Command ninja -ErrorAction SilentlyContinue)) {
    foreach ($i in $installs) {
        $ext = Join-Path $i 'Common7\IDE\CommonExtensions\Microsoft\CMake'
        if (Test-Path (Join-Path $ext 'CMake\bin\cmake.exe')) {
            $env:PATH = "$ext\CMake\bin;$ext\Ninja;$env:PATH"
            break
        }
    }
}
if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) { throw 'cmake not found (install the "C++ CMake tools for Windows" component).' }
if (-not (Get-Command ninja -ErrorAction SilentlyContinue)) { throw 'ninja not found.' }

# --- build
Write-Host 'Building the PyroWave DLL (a few minutes the first time)...' -ForegroundColor Cyan
cmake -S $here -B $build -G Ninja -DCMAKE_BUILD_TYPE=Release
if ($LASTEXITCODE -ne 0) { throw 'cmake configure failed' }
cmake --build $build --target lancc_pyrowave
if ($LASTEXITCODE -ne 0) { throw 'cmake build failed' }
New-Item -ItemType Directory -Force $bin | Out-Null
Copy-Item (Join-Path $build 'lancc_pyrowave.dll') $dll -Force
Write-Host ("PyroWave DLL ready: {0} ({1:N0} bytes)" -f $dll, (Get-Item $dll).Length) -ForegroundColor Green
