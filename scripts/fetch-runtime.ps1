<#
.SYNOPSIS
    Fetches dev-time native runtime binaries and dictionaries into .dev-runtime/ (gitignored).
    Owned by Track B (implemented in M1).
#>
param(
    [switch]$Force
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$RuntimeDir = Join-Path $RepoRoot ".dev-runtime"

New-Item -ItemType Directory -Force -Path $RuntimeDir | Out-Null
Write-Host "[fetch-runtime] M0 stub ready. Target dir: $RuntimeDir"
Write-Host "[fetch-runtime] Track B (M1) will populate voicevox_core 0.16, whisper.cpp dynamic DLLs, and external lindera IPADIC here."
