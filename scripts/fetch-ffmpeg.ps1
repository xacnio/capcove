<#
.SYNOPSIS
    Downloads the pinned ffmpeg/ffprobe build into packaging/binaries/ — the
    same one release.yml/build-artifacts.yml fetch in CI. Not committed to
    git (~137MB each, over GitHub's 100MB per-file push limit), so this is a
    one-time step before recording or packaging works.

.PARAMETER Arch
    "x64" or "arm64". Default: x64.

.EXAMPLE
    .\scripts\fetch-ffmpeg.ps1
    .\scripts\fetch-ffmpeg.ps1 -Arch arm64
#>
param(
    [ValidateSet("x64", "arm64")]
    [string]$Arch = "x64"
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$BinariesDir = Join-Path $RepoRoot "packaging\binaries"

# Pinned BtbN/FFmpeg-Builds release — a dated tag, not the rolling `latest`
# one (which gets its assets overwritten in place). Bump alongside
# capcove-engine/src/integrity.rs's hash pins and build.yml's
# download step when upgrading.
$Tag = "autobuild-2026-12-09-12-43"
$Build = "N-129746-g840e827cc0"

$ArchInfo = @{
    x64   = @{ Name = "win64";    Target = "x86_64-pc-windows-msvc";  ZipSha256 = "f1bfd24b6396e5a0ca00d2eb6740aee2d742a63dd10b7e96eb193be449bb2d78"; FfmpegSha256 = "b4072916713151c485cd4cb7cdb51687f0ad58c8d20638988019ee0597c20ade"; FfprobeSha256 = "5744232691dde37c2429d90ad56edf221791b401166b5085586ec7948bd24a01" }
    arm64 = @{ Name = "winarm64"; Target = "aarch64-pc-windows-msvc"; ZipSha256 = "dcda7d5ed1b8957c10e3f2bc88547a756c860272803b41893e697f5c8eb5e5a7"; FfmpegSha256 = "19e67e71ad1e89a1380aba7c26078e33128844902cd991d77a3042a24540e60f"; FfprobeSha256 = "30a19b01def556acf571ed52137b868ded952b2731254d1a69f67261b387a24e" }
}
$Info = $ArchInfo[$Arch]

function Assert-Sha256([string]$Path, [string]$Expected) {
    $actual = (Get-FileHash -Path $Path -Algorithm SHA256).Hash
    if ($actual -ne $Expected.ToUpper()) {
        throw "Hash mismatch for $Path`nexpected: $Expected`nactual:   $actual"
    }
}

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) "capcove-ffmpeg-fetch"
if (Test-Path $TempDir) { Remove-Item $TempDir -Recurse -Force }
New-Item -ItemType Directory -Path $TempDir -Force | Out-Null

try {
    $ZipName = "ffmpeg-$Build-$($Info.Name)-gpl.zip"
    $ZipPath = Join-Path $TempDir $ZipName
    Write-Host "==> Downloading $ZipName ($Arch)" -ForegroundColor Cyan
    Invoke-WebRequest "https://github.com/BtbN/FFmpeg-Builds/releases/download/$Tag/$ZipName" -OutFile $ZipPath

    Write-Host "==> Verifying archive checksum" -ForegroundColor Cyan
    Assert-Sha256 $ZipPath $Info.ZipSha256

    Write-Host "==> Extracting" -ForegroundColor Cyan
    $ExtractDir = Join-Path $TempDir "extracted"
    Expand-Archive $ZipPath -DestinationPath $ExtractDir -Force
    $BinDir = Split-Path (Get-ChildItem $ExtractDir -Recurse -Filter "ffmpeg.exe" | Select-Object -First 1).FullName

    New-Item -ItemType Directory -Path $BinariesDir -Force | Out-Null
    $FfmpegDest = Join-Path $BinariesDir "ffmpeg-$($Info.Target).exe"
    $FfprobeDest = Join-Path $BinariesDir "ffprobe-$($Info.Target).exe"
    Copy-Item (Join-Path $BinDir "ffmpeg.exe") $FfmpegDest -Force
    Copy-Item (Join-Path $BinDir "ffprobe.exe") $FfprobeDest -Force

    Write-Host "==> Verifying extracted binaries" -ForegroundColor Cyan
    Assert-Sha256 $FfmpegDest $Info.FfmpegSha256
    Assert-Sha256 $FfprobeDest $Info.FfprobeSha256

    Write-Host "==> Done: $FfmpegDest" -ForegroundColor Green
    Write-Host "==> Done: $FfprobeDest" -ForegroundColor Green
} finally {
    Remove-Item $TempDir -Recurse -Force -ErrorAction SilentlyContinue
}
