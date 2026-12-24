param(
    [string]$Triplet = "x64-windows-static-md",
    [switch]$WriteEnvironment
)

$ErrorActionPreference = "Stop"

$vcpkg = (Get-Command vcpkg.exe -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (-not $vcpkg) {
    foreach ($root in @($env:VCPKG_ROOT, $env:VCPKG_INSTALLATION_ROOT)) {
        if (-not $root) {
            continue
        }
        $candidate = Join-Path $root "vcpkg.exe"
        if (Test-Path $candidate) {
            $vcpkg = $candidate
            break
        }
    }
}
if (-not $vcpkg) {
    throw "A standalone classic-mode vcpkg is required to install libvpx for Windows screen sharing. Install vcpkg and add it to PATH or set VCPKG_ROOT."
}

& $vcpkg install "libvpx:$Triplet"
if ($LASTEXITCODE -ne 0) {
    throw "vcpkg could not install libvpx:$Triplet."
}

$roots = @()
if ($vcpkg) {
    $roots += Split-Path -Parent $vcpkg
}
foreach ($candidate in @($env:VCPKG_ROOT, $env:VCPKG_INSTALLATION_ROOT)) {
    if ($candidate) {
        $roots += $candidate
    }
}
$prefix = $null
$include = $null
foreach ($root in ($roots | Where-Object { $_ } | Select-Object -Unique)) {
    $candidatePrefix = Join-Path $root "installed/$Triplet"
    $candidateInclude = Join-Path $candidatePrefix "include"
    if (Test-Path (Join-Path $candidateInclude "vpx/vpx_encoder.h")) {
        $prefix = $candidatePrefix
        $include = $candidateInclude
        break
    }
}
if (-not $prefix) {
    throw "Could not find the installed libvpx package under $Triplet in: $($roots -join ', ')."
}
$header = Join-Path $include "vpx/vpx_encoder.h"
if (-not (Test-Path $header)) {
    throw "The libvpx package is missing vpx/vpx_encoder.h under $prefix."
}
$library = Get-ChildItem -Path $prefix -Recurse -Filter "vpx.lib" |
    Where-Object { $_.FullName -notmatch '[\\/]debug[\\/]' } |
    Select-Object -First 1
if (-not $library) {
    throw "The libvpx package is missing vpx.lib under $prefix."
}
$libdir = $library.DirectoryName

$env:VPX_INCLUDE_DIR = $include
$env:VPX_LIB_DIR = $libdir
if ($WriteEnvironment -and $env:GITHUB_ENV) {
    Add-Content -Path $env:GITHUB_ENV -Value "VPX_INCLUDE_DIR=$include"
    Add-Content -Path $env:GITHUB_ENV -Value "VPX_LIB_DIR=$libdir"
}
Write-Output "libvpx ready: VPX_INCLUDE_DIR=$include VPX_LIB_DIR=$libdir"
