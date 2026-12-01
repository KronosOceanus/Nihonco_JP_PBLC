<#
.SYNOPSIS
    Fetches dev-time native runtime binaries, dictionaries, and M1 test voice model
    into .dev-runtime/ (gitignored; NEVER committed to Git).
.DESCRIPTION
    Owned by Track B (crates/nihonco-audio).
    Uses direct release asset URLs (zero GitHub REST API rate-limit risk).
    Downloads:
      1. voicevox_core 0.16.3 C API + voicevox_onnxruntime 1.17.3 + Open JTalk dict 1.11
      2. voicevox_vvm 0.16.3 / 15.vvm (小夜/SAYO, skippable via -SkipVvm)
      3. whisper.cpp Windows x64 Vulkan + CPU dynamic DLLs (via Whisper.net.Runtime.Vulkan 1.9.1)
      4. lindera external IPADIC 7.2.0 dictionary (NEVER embedded-ipadic)
#>
param(
    [switch]$Force,
    [switch]$SkipVvm
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$RuntimeDir = Join-Path $RepoRoot ".dev-runtime"
$TmpDir = Join-Path $RuntimeDir "_tmp"

$VoicevoxVersion = "0.16.3"
$OnnxVersion = "1.17.3"
$WhisperVulkanNugetVersion = "1.9.1"
$LinderaVersion = "7.2.0"

New-Item -ItemType Directory -Force -Path $RuntimeDir | Out-Null
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

function Invoke-FastDownload {
    param(
        [Parameter(Mandatory = $true)][string]$Url,
        [Parameter(Mandatory = $true)][string]$OutFile
    )
    Write-Host "  -> Downloading $Url"
    & curl.exe -fSL --retry 3 --retry-delay 2 -o $OutFile $Url
    if ($LASTEXITCODE -ne 0) {
        throw "curl failed ($LASTEXITCODE) downloading $Url"
    }
}

function Expand-ZipEntryPrefix {
    param(
        [Parameter(Mandatory = $true)][string]$ZipPath,
        [Parameter(Mandatory = $true)][string]$Prefix,
        [Parameter(Mandatory = $true)][string]$DestDir
    )
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
    $zip = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($entry in $zip.Entries) {
            if ($entry.FullName.StartsWith($Prefix, [System.StringComparison]::OrdinalIgnoreCase) -and -not $entry.FullName.EndsWith("/")) {
                $rel = $entry.FullName.Substring($Prefix.Length).Replace("/", "\")
                $outPath = Join-Path $DestDir $rel
                $parent = Split-Path -Parent $outPath
                if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $outPath, $true)
            }
        }
    } finally {
        $zip.Dispose()
    }
}

# ---------------------------------------------------------------------------
# 1. VOICEVOX Core 0.16.3 (C API DLL + ONNX Runtime CPU + Open JTalk dict)
# ---------------------------------------------------------------------------
$VvDir = Join-Path $RuntimeDir "voicevox"
$VvLibDir = Join-Path $VvDir "lib"
$VvIncludeDir = Join-Path $VvDir "include"
$VvDictDir = Join-Path $VvDir "dict\open_jtalk_dic_utf_8-1.11"
$VvDll = Join-Path $VvLibDir "voicevox_core.dll"
$OnnxDll = Join-Path $VvLibDir "voicevox_onnxruntime.dll"

if ($Force -or -not (Test-Path $VvDll)) {
    Write-Host "[1a/4] Fetching voicevox_core $VoicevoxVersion C API..."
    $vvZip = Join-Path $TmpDir "voicevox_core-windows-x64-$VoicevoxVersion.zip"
    Invoke-FastDownload `
        -Url "https://github.com/VOICEVOX/voicevox_core/releases/download/$VoicevoxVersion/voicevox_core-windows-x64-$VoicevoxVersion.zip" `
        -OutFile $vvZip
    $vvExtract = Join-Path $TmpDir "vv-capi"
    if (Test-Path $vvExtract) { Remove-Item -Recurse -Force $vvExtract }
    Expand-Archive -Path $vvZip -DestinationPath $vvExtract -Force
    New-Item -ItemType Directory -Force -Path $VvLibDir, $VvIncludeDir | Out-Null
    $dllFile = Get-ChildItem -Path $vvExtract -Recurse -Filter "voicevox_core.dll" | Select-Object -First 1
    if (-not $dllFile) { throw "voicevox_core.dll not found in archive" }
    Copy-Item -Path (Join-Path $dllFile.DirectoryName "*") -Destination $VvLibDir -Force
    $hdrFile = Get-ChildItem -Path $vvExtract -Recurse -Filter "voicevox_core.h" | Select-Object -First 1
    if ($hdrFile) {
        Copy-Item -Path $hdrFile.FullName -Destination (Join-Path $VvIncludeDir "voicevox_core.h") -Force
    }
} else {
    Write-Host "[1a/4] voicevox_core.dll already present"
}

if ($Force -or -not (Test-Path $OnnxDll)) {
    Write-Host "[1b/4] Fetching voicevox_onnxruntime $OnnxVersion (win-x64 CPU)..."
    $onnxTgz = Join-Path $TmpDir "voicevox_onnxruntime-win-x64-$OnnxVersion.tgz"
    Invoke-FastDownload `
        -Url "https://github.com/VOICEVOX/onnxruntime-builder/releases/download/voicevox_onnxruntime-$OnnxVersion/voicevox_onnxruntime-win-x64-$OnnxVersion.tgz" `
        -OutFile $onnxTgz
    $onnxExtract = Join-Path $TmpDir "vv-onnx"
    if (Test-Path $onnxExtract) { Remove-Item -Recurse -Force $onnxExtract }
    New-Item -ItemType Directory -Force -Path $onnxExtract | Out-Null
    & tar.exe -xzf $onnxTgz -C $onnxExtract
    if ($LASTEXITCODE -ne 0) { throw "tar failed extracting onnxruntime ($LASTEXITCODE)" }
    New-Item -ItemType Directory -Force -Path $VvLibDir | Out-Null
    Get-ChildItem -Path $onnxExtract -Recurse -Filter "*.dll" | ForEach-Object {
        Copy-Item -Path $_.FullName -Destination (Join-Path $VvLibDir $_.Name) -Force
    }
} else {
    Write-Host "[1b/4] voicevox_onnxruntime.dll already present"
}

if ($Force -or -not (Test-Path (Join-Path $VvDictDir "sys.dic"))) {
    Write-Host "[1c/4] Fetching Open JTalk UTF-8 dictionary 1.11..."
    $dictTgz = Join-Path $TmpDir "open_jtalk_dic_utf_8-1.11.tar.gz"
    try {
        Invoke-FastDownload `
            -Url "https://github.com/r9y9/open_jtalk/releases/download/v1.11.1/open_jtalk_dic_utf_8-1.11.tar.gz" `
            -OutFile $dictTgz
    } catch {
        Write-Host "  -> GitHub mirror failed, falling back to SourceForge..."
        Invoke-FastDownload `
            -Url "https://downloads.sourceforge.net/project/open-jtalk/Dictionary/open_jtalk_dic-1.11/open_jtalk_dic_utf_8-1.11.tar.gz" `
            -OutFile $dictTgz
    }
    $dictParent = Join-Path $VvDir "dict"
    New-Item -ItemType Directory -Force -Path $dictParent | Out-Null
    & tar.exe -xzf $dictTgz -C $dictParent
    if ($LASTEXITCODE -ne 0) { throw "tar failed extracting open_jtalk_dic ($LASTEXITCODE)" }
} else {
    Write-Host "[1c/4] Open JTalk dictionary already present"
}

# ---------------------------------------------------------------------------
# 2. VOICEVOX VVM 15.vvm (小夜/SAYO, for M1 dev verification)
# ---------------------------------------------------------------------------
$VvmDir = Join-Path $VvDir "models\vvms"
$Vvm15 = Join-Path $VvmDir "15.vvm"
if (-not $SkipVvm) {
    if ($Force -or -not (Test-Path $Vvm15)) {
        Write-Host "[2/4] Fetching voicevox_vvm $VoicevoxVersion / 15.vvm (小夜/SAYO)..."
        New-Item -ItemType Directory -Force -Path $VvmDir | Out-Null
        Invoke-FastDownload `
            -Url "https://github.com/VOICEVOX/voicevox_vvm/releases/download/$VoicevoxVersion/15.vvm" `
            -OutFile $Vvm15
    } else {
        Write-Host "[2/4] 15.vvm already present"
    }
} else {
    Write-Host "[2/4] Skipping 15.vvm (-SkipVvm)"
}

# ---------------------------------------------------------------------------
# 3. whisper.cpp Windows x64 Vulkan + CPU dynamic DLLs
# ---------------------------------------------------------------------------
$WhisperVkDir = Join-Path $RuntimeDir "whisper\vulkan"
$WhisperVkDll = Join-Path $WhisperVkDir "whisper.dll"
if ($Force -or -not (Test-Path $WhisperVkDll)) {
    Write-Host "[3/4] Fetching whisper.cpp Windows x64 Vulkan + CPU DLLs ($WhisperVulkanNugetVersion)..."
    $nupkg = Join-Path $TmpDir "whisper.net.runtime.vulkan.$WhisperVulkanNugetVersion.nupkg"
    Invoke-FastDownload `
        -Url "https://api.nuget.org/v3-flatcontainer/whisper.net.runtime.vulkan/$WhisperVulkanNugetVersion/whisper.net.runtime.vulkan.$WhisperVulkanNugetVersion.nupkg" `
        -OutFile $nupkg
    Expand-ZipEntryPrefix -ZipPath $nupkg -Prefix "build/win-x64/" -DestDir $WhisperVkDir
} else {
    Write-Host "[3/4] whisper.cpp Vulkan DLLs already present"
}

# ---------------------------------------------------------------------------
# 4. Lindera external IPADIC dictionary (7.2.0)
# ---------------------------------------------------------------------------
$LinderaDir = Join-Path $RuntimeDir "lindera-ipadic"
$LinderaMarker = Join-Path $LinderaDir "dict.trie"
if ($Force -or -not (Test-Path $LinderaMarker)) {
    Write-Host "[4/4] Fetching lindera external IPADIC dictionary ($LinderaVersion)..."
    $zipPath = Join-Path $TmpDir "lindera-ipadic-$LinderaVersion.zip"
    if ($Force -or -not (Test-Path $zipPath)) {
        Invoke-FastDownload `
            -Url "https://github.com/lindera/lindera/releases/download/v$LinderaVersion/lindera-ipadic-$LinderaVersion.zip" `
            -OutFile $zipPath
    }
    $extractTmp = Join-Path $TmpDir "lindera-extract"
    if (Test-Path $extractTmp) { Remove-Item -Recurse -Force $extractTmp }
    Expand-Archive -Path $zipPath -DestinationPath $extractTmp -Force
    New-Item -ItemType Directory -Force -Path $LinderaDir | Out-Null
    $trieFile = Get-ChildItem -Path $extractTmp -Recurse -Filter "dict.trie" | Select-Object -First 1
    if (-not $trieFile) {
        throw "Could not find dict.trie inside lindera-ipadic-$LinderaVersion.zip"
    }
    Copy-Item -Path (Join-Path $trieFile.DirectoryName "*") -Destination $LinderaDir -Recurse -Force
} else {
    Write-Host "[4/4] lindera IPADIC already present"
}

# Clean temporary archives
if (Test-Path $TmpDir) {
    Remove-Item -Recurse -Force $TmpDir
}

Write-Host ""
Write-Host "=== .dev-runtime ready ==="
Write-Host "  VOICEVOX Lib  : $VvLibDir"
Write-Host "  VOICEVOX Dict : $VvDictDir"
Write-Host "  VOICEVOX 15vvm: $Vvm15"
Write-Host "  Whisper Vulkan: $WhisperVkDir"
Write-Host "  Lindera IPADIC: $LinderaDir"
