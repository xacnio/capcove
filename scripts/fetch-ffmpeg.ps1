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

# Pinned BtbN/FFmpeg-Builds exes, mirrored on this repo's release since BtbN prunes old autobuilds.
# Bump alongside capcove-engine/src/integrity.rs's hash pins and build.yml's download step.
$Tag = "ffmpeg-N-129746-g840e827cc0"
$Repository = "xacnio/capcove"

$ArchInfo = @{
    x64   = @{ Target = "x86_64-pc-windows-msvc";  FfmpegSha256 = "b4072916713151c485cd4cb7cdb51687f0ad58c8d20638988019ee0597c20ade"; FfprobeSha256 = "5744232691dde37c2429d90ad56edf221791b401166b5085586ec7948bd24a01" }
    arm64 = @{ Target = "aarch64-pc-windows-msvc"; FfmpegSha256 = "19e67e71ad1e89a1380aba7c26078e33128844902cd991d77a3042a24540e60f"; FfprobeSha256 = "30a19b01def556acf571ed52137b868ded952b2731254d1a69f67261b387a24e" }
}
$Info = $ArchInfo[$Arch]

function Assert-Sha256([string]$Path, [string]$Expected) {
    $actual = (Get-FileHash -Path $Path -Algorithm SHA256).Hash
    if ($actual -ne $Expected.ToUpper()) {
        throw "Hash mismatch for $Path`nexpected: $Expected`nactual:   $actual"
    }
}

New-Item -ItemType Directory -Path $BinariesDir -Force | Out-Null
foreach ($tool in @("ffmpeg", "ffprobe")) {
    $name = "$tool-$($Info.Target).exe"
    $dest = Join-Path $BinariesDir $name
    Write-Host "==> Downloading $name" -ForegroundColor Cyan
    Invoke-WebRequest "https://github.com/$Repository/releases/download/$Tag/$name" -OutFile $dest
    Assert-Sha256 $dest $(if ($tool -eq "ffmpeg") { $Info.FfmpegSha256 } else { $Info.FfprobeSha256 })
    Write-Host "==> Done: $dest" -ForegroundColor Green
}
