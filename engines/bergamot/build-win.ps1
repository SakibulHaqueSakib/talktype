# Builds Bergamot + PCRE2 + OpenCC on Windows (MSVC x64) into
# engines/bergamot/build-win/dist/ (talktype_bergamot.dll, talktype_bergamot.lib,
# and opencc/ dictionaries). Equivalent of engines/bergamot/build.sh.
$ErrorActionPreference = "Stop"

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = (Resolve-Path (Join-Path $scriptDir "..\..")).Path
$build = if ($env:BERGAMOT_BUILD) { $env:BERGAMOT_BUILD } else { Join-Path $scriptDir "build-win" }
$deps = Join-Path $build "deps"
$dist = Join-Path $build "dist"
$srcRoot = Join-Path $build "sources"
$jobs = if ($env:BUILD_JOBS) { $env:BUILD_JOBS } else { [Environment]::ProcessorCount }

$bergamotPin = (Get-Content (Join-Path $scriptDir "PIN") -Raw).Trim()
$pcre2Pin = "6ae58beca071f13ccfed31d03b3f479ab520639b"   # pcre2-10.44
$openccPin = "556ed22496d650bd0b13b6c163be9814637970ae"  # ver.1.1.9

New-Item -ItemType Directory -Force -Path $build, $deps, $dist, $srcRoot | Out-Null

function Run-Checked {
    param([string]$Exe, [string[]]$CmdArgs)
    Write-Host ">> $Exe $($CmdArgs -join ' ')"
    & $Exe @CmdArgs
    if ($LASTEXITCODE -ne 0) {
        throw "$Exe exited with code $LASTEXITCODE"
    }
}

function Fetch-PinnedRepo {
    param([string]$Dir, [string]$Url, [string]$Pin)
    if (-not (Test-Path (Join-Path $Dir ".git"))) {
        Run-Checked git @("init", $Dir)
        Run-Checked git @("-C", $Dir, "remote", "add", "origin", $Url)
    }
    & git -C $Dir cat-file -e "$Pin^{commit}" 2>$null
    if ($LASTEXITCODE -ne 0) {
        Run-Checked git @("-C", $Dir, "fetch", "--depth=1", "origin", $Pin)
    }
    Run-Checked git @("-C", $Dir, "checkout", "--detach", $Pin)
}

# 1. PCRE2 (static, /MT) for ssplit-cpp
$pcre2Src = Join-Path $srcRoot "pcre2"
$pcre2Build = Join-Path $build "pcre2"
Fetch-PinnedRepo $pcre2Src "https://github.com/PCRE2Project/pcre2.git" $pcre2Pin
Run-Checked cmake @(
    "-S", $pcre2Src, "-B", $pcre2Build, "-A", "x64",
    "-DCMAKE_POLICY_DEFAULT_CMP0091=NEW",
    "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
    "-DCMAKE_INSTALL_PREFIX=$deps",
    "-DBUILD_SHARED_LIBS=OFF",
    "-DPCRE2_BUILD_PCRE2GREP=OFF",
    "-DPCRE2_BUILD_TESTS=OFF",
    "-DPCRE2_SUPPORT_JIT=OFF"
)
Run-Checked cmake @("--build", $pcre2Build, "--config", "Release", "--target", "install", "--parallel", "$jobs")

$pcre2Lib = Join-Path $deps "lib\pcre2-8-static.lib"
if (-not (Test-Path $pcre2Lib)) {
    $pcre2Lib = Join-Path $deps "lib\pcre2-8.lib"
}
if (-not (Test-Path $pcre2Lib)) {
    throw "PCRE2 static library not found under $deps\lib"
}

# 2. OpenCC (static, /MT) + dictionary data
$openccSrc = Join-Path $srcRoot "opencc"
$openccBuild = Join-Path $build "opencc"
Fetch-PinnedRepo $openccSrc "https://github.com/BYVoid/OpenCC.git" $openccPin
Run-Checked cmake @(
    "-S", $openccSrc, "-B", $openccBuild, "-A", "x64",
    "-DCMAKE_POLICY_DEFAULT_CMP0091=NEW",
    "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
    "-DCMAKE_INSTALL_PREFIX=$deps",
    "-DBUILD_SHARED_LIBS=OFF",
    "-DENABLE_GTEST=OFF",
    "-DENABLE_BENCHMARK=OFF",
    "-DENABLE_DARTS=OFF",
    "-DBUILD_DOCUMENTATION=OFF",
    "-DBUILD_PYTHON=OFF"
)
Run-Checked cmake @("--build", $openccBuild, "--config", "Release", "--target", "install", "--parallel", "$jobs")

$openccLib = (Get-ChildItem -Path (Join-Path $deps "lib") -Filter "*opencc*.lib" | Select-Object -First 1).FullName
$marisaLib = (Get-ChildItem -Path (Join-Path $deps "lib") -Filter "*marisa*.lib" | Select-Object -First 1).FullName
if (-not $openccLib -or -not $marisaLib) {
    Get-ChildItem -Path (Join-Path $deps "lib")
    throw "OpenCC or marisa static library not found under $deps\lib"
}

$openccShare = Join-Path $deps "share\opencc"
$openccDist = Join-Path $dist "opencc"
if (Test-Path $openccDist) { Remove-Item -Recurse -Force $openccDist }
Copy-Item -Recurse -Force $openccShare $openccDist

# 3. Bergamot inference + talktype_bergamot.dll (with OpenCC C API exported)
$bergamotSrc = Join-Path $srcRoot "bergamot"
$bergamotBuild = Join-Path $build "bergamot"
Fetch-PinnedRepo $bergamotSrc "https://github.com/mozilla/translations.git" $bergamotPin
Run-Checked git @("-C", $bergamotSrc, "config", "--replace-all", "submodule.active", "inference/3rd_party/ssplit-cpp")
foreach ($m in @("intgemm", "onnxjs", "ruy", "sentencepiece", "simd_utils")) {
    Run-Checked git @("-C", $bergamotSrc, "config", "--add", "submodule.active", "inference/marian-fork/src/3rd_party/$m")
}
Run-Checked git @("-C", $bergamotSrc, "submodule", "update", "--init", "--recursive", "--depth=1", "--jobs=4")

$shimCpp = (Join-Path $repoRoot "core\talktype-mt\src\shim.cpp") -replace "\\", "/"
$defFile = (Join-Path $scriptDir "talktype_bergamot.def") -replace "\\", "/"
$shimCmake = (Join-Path $scriptDir "windows-shim.cmake") -replace "\\", "/"
$pcre2LibNorm = $pcre2Lib -replace "\\", "/"
$pcre2IncNorm = (Join-Path $deps "include") -replace "\\", "/"
$openccLibNorm = $openccLib -replace "\\", "/"
$marisaLibNorm = $marisaLib -replace "\\", "/"

Run-Checked cmake @(
    "-S", (Join-Path $bergamotSrc "inference"), "-B", $bergamotBuild, "-A", "x64",
    "-DCMAKE_POLICY_VERSION_MINIMUM=3.5",
    "-DCMAKE_POLICY_DEFAULT_CMP0091=NEW",
    "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
    "-DGIT_SUBMODULE=OFF",
    "-DCOMPILE_CUDA=OFF",
    "-DUSE_CUDNN=OFF",
    "-DUSE_MKL=OFF",
    "-DUSE_DOXYGEN=OFF",
    "-DCOMPILE_LIBRARY_ONLY=ON",
    "-DUSE_WASM_COMPATIBLE_SOURCE=ON",
    "-DCOMPILE_WITHOUT_EXCEPTIONS=OFF",
    "-DUSE_THREADS=OFF",
    "-DUSE_INTGEMM=ON",
    "-DUSE_ONNX_SGEMM=ON",
    "-DSSPLIT_USE_INTERNAL_PCRE2=OFF",
    "-DPCRE2_LIBRARIES=$pcre2LibNorm",
    "-DPCRE2_INCLUDE_DIRS=$pcre2IncNorm",
    "-DTALKTYPE_SHIM_CPP=$shimCpp",
    "-DTALKTYPE_DEF_FILE=$defFile",
    "-DTALKTYPE_OPENCC_LIB=$openccLibNorm",
    "-DTALKTYPE_MARISA_LIB=$marisaLibNorm",
    "-DCMAKE_PROJECT_bergamot_translator_INCLUDE=$shimCmake"
)
Run-Checked cmake @("--build", $bergamotBuild, "--config", "Release", "--target", "talktype_bergamot", "--parallel", "$jobs")

Copy-Item -Force (Join-Path $bergamotBuild "dist\talktype_bergamot.dll") $dist
Copy-Item -Force (Join-Path $bergamotBuild "dist\talktype_bergamot.lib") $dist

Write-Host "Built Windows Bergamot + OpenCC artifacts in ${dist}:"
Get-ChildItem $dist
