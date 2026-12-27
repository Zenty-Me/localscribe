# Prepare LocalScribe Windows x64 Native Runtime & Silero VAD
# Downloads and verifies official sherpa-onnx v2.0.4 win-x64 shared MT Release (no-tts) DLLs
# and Silero VAD v6.3 ONNX model. Safe to re-run (skips already-verified files).

[CmdletBinding()]
param(
    [string]$OutDir = "",
    [string]$CacheDir = "",
    [string]$HeaderOut = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $OutDir) {
    $OutDir = Join-Path $RepoRoot "apps\desktop\src-tauri\resources\native\win-x64"
}
if (-not $CacheDir) {
    $CacheDir = Join-Path $RepoRoot ".tmp\runtime-cache"
}
if (-not $HeaderOut) {
    $HeaderOut = Join-Path $RepoRoot "crates\asr\vendor\c-api.h"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path $CacheDir | Out-Null
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $HeaderOut) | Out-Null

$SherpaUrl = "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-win-x64-shared-MT-Release-no-tts-lib.tar.bz2"
$SherpaArchiveName = "sherpa-onnx-v2.0.4-win-x64-shared-MT-Release-no-tts-lib.tar.bz2"
$SherpaArchiveSha256 = "cb82aa455d4058ab68b64ba0db79f35aabc407c93b679608116555ea1b6a18ae"

$ExpectedDlls = @{
    "sherpa-onnx-c-api.dll"            = "7040c4df0b2ef8aceed05e63e5ed97fc23377122b84a6b86798695f879dac57e"
    "onnxruntime.dll"                  = "7f66f939a881baf4f46a2216496798edf4a1429878b646d12674aa62f27d8a25"
    "onnxruntime_providers_shared.dll" = "551d0e1fe4c227d8542314ba718d52f4379e0c7bfe729a37c59833a884e27b4d"
}

$SileroUrls = @(
    "https://cdn.jsdelivr.net/gh/snakers4/silero-vad@v6.3/src/silero_vad/data/silero_vad.onnx",
    "https://raw.githubusercontent.com/snakers4/silero-vad/v6.3/src/silero_vad/data/silero_vad.onnx"
)
$SileroSha256 = "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31"

function Get-Sha256Hex {
    param([string]$Path)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            $hash = $sha.ComputeHash($stream)
            return ([System.BitConverter]::ToString($hash) -replace "-", "").ToLowerInvariant()
        } finally {
            $stream.Dispose()
        }
    } finally {
        $sha.Dispose()
    }
}

function Test-FileSha256 {
    param([string]$Path, [string]$Expected)
    if (-not (Test-Path $Path)) { return $false }
    $actual = Get-Sha256Hex -Path $Path
    return ($actual -eq $Expected.ToLowerInvariant())
}

function Get-EffectiveProxy {
    if ($env:HTTPS_PROXY) { return $env:HTTPS_PROXY }
    if ($env:HTTP_PROXY) { return $env:HTTP_PROXY }
    $reg = Get-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings" -ErrorAction SilentlyContinue
    if ($reg -and $reg.ProxyEnable -eq 1 -and $reg.ProxyServer) {
        $p = [string]$reg.ProxyServer
        if ($p -notmatch "^https?://") { $p = "http://$p" }
        return $p
    }
    return $null
}

function Invoke-DownloadWithRetry {
    param([string[]]$Urls, [string]$Destination, [string]$ExpectedSha256)
    $proxy = Get-EffectiveProxy
    foreach ($url in $Urls) {
        $tmp = "$Destination.part"
        try {
            Write-Host "Downloading $url ..."
            $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
            if ($curl) {
                $curlArgs = @("-fL", "--retry", "3", "--retry-delay", "2", "--retry-all-errors", "-o", $tmp)
                if ($proxy) { $curlArgs += @("-x", $proxy) }
                $curlArgs += $url
                & curl.exe @curlArgs
                if ($LASTEXITCODE -ne 0) { throw "curl exit $LASTEXITCODE" }
            } else {
                Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing
            }
            if (-not (Test-FileSha256 -Path $tmp -Expected $ExpectedSha256)) {
                $actual = Get-Sha256Hex -Path $tmp
                throw "SHA256 mismatch: expected $ExpectedSha256 got $actual"
            }
            Move-Item -Force $tmp $Destination
            return
        } catch {
            Write-Warning "Failed from $url : $_"
            if (Test-Path $tmp) { Remove-Item -Force $tmp }
        }
    }
    throw "Failed to download verified file to $Destination"
}

# 1. Check if all DLLs + header already verified
$allDllsReady = $true
foreach ($kv in $ExpectedDlls.GetEnumerator()) {
    $dest = Join-Path $OutDir $kv.Key
    if (-not (Test-FileSha256 -Path $dest -Expected $kv.Value)) {
        $allDllsReady = $false
    }
}
if (-not (Test-Path $HeaderOut)) { $allDllsReady = $false }

if (-not $allDllsReady) {
    $archivePath = Join-Path $CacheDir $SherpaArchiveName
    if (-not (Test-FileSha256 -Path $archivePath -Expected $SherpaArchiveSha256)) {
        Invoke-DownloadWithRetry -Urls @($SherpaUrl) -Destination $archivePath -ExpectedSha256 $SherpaArchiveSha256
    }

    $extractDir = Join-Path $CacheDir "extracted"
    if (Test-Path $extractDir) { Remove-Item -Recurse -Force $extractDir }
    New-Item -ItemType Directory -Force -Path $extractDir | Out-Null

    Write-Host "Extracting $SherpaArchiveName ..."
    & tar.exe -xjf $archivePath -C $extractDir
    if ($LASTEXITCODE -ne 0) { throw "tar extraction failed with code $LASTEXITCODE" }

    foreach ($kv in $ExpectedDlls.GetEnumerator()) {
        $found = Get-ChildItem -Path $extractDir -Recurse -Filter $kv.Key | Select-Object -First 1
        if (-not $found) { throw "Missing $($kv.Key) inside archive" }
        $dest = Join-Path $OutDir $kv.Key
        Copy-Item -Force $found.FullName $dest
        if (-not (Test-FileSha256 -Path $dest -Expected $kv.Value)) {
            throw "Extracted DLL $($kv.Key) failed SHA256 verification"
        }
        Write-Host "Verified $($kv.Key)"
    }

    $hdr = Get-ChildItem -Path $extractDir -Recurse -Filter "c-api.h" | Select-Object -First 1
    if ($hdr) {
        Copy-Item -Force $hdr.FullName $HeaderOut
        Write-Host "Copied header to $HeaderOut"
    }
} else {
    Write-Host "All sherpa-onnx DLLs already verified in $OutDir"
}

# 2. Silero VAD v6.3
$sileroDest = Join-Path $OutDir "silero_vad.onnx"
if (-not (Test-FileSha256 -Path $sileroDest -Expected $SileroSha256)) {
    Invoke-DownloadWithRetry -Urls $SileroUrls -Destination $sileroDest -ExpectedSha256 $SileroSha256
}
Write-Host "Verified silero_vad.onnx in $OutDir"

# 3. Write runtime-manifest.json alongside DLLs
$runtimeManifest = [ordered]@{
    schema_version = 1
    sherpa_onnx_version = "2.0.4"
    onnxruntime_version = "1.28.2"
    silero_vad_version = "6.3"
    arch = "win-x64"
    files = [ordered]@{
        "sherpa-onnx-c-api.dll"            = $ExpectedDlls["sherpa-onnx-c-api.dll"]
        "onnxruntime.dll"                  = $ExpectedDlls["onnxruntime.dll"]
        "onnxruntime_providers_shared.dll" = $ExpectedDlls["onnxruntime_providers_shared.dll"]
        "silero_vad.onnx"                  = $SileroSha256
    }
}
$manifestJson = $runtimeManifest | ConvertTo-Json -Depth 4
Set-Content -Path (Join-Path $OutDir "runtime-manifest.json") -Value $manifestJson -Encoding UTF8
Write-Host "Runtime preparation complete: $OutDir"
