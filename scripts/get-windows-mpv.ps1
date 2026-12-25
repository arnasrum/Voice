param(
    [string]$Destination = (Join-Path ([System.IO.Path]::GetTempPath()) "voice-mpv"),
    [switch]$WriteEnvironment
)

$ErrorActionPreference = "Stop"
$url = "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z"
$expected = "9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5"
$archive = Join-Path $Destination "mpv-dev.7z"

New-Item -ItemType Directory -Force -Path $Destination | Out-Null
curl.exe -L --fail --retry 3 --output $archive $url
if ($LASTEXITCODE -ne 0) {
    throw "Could not download the libmpv development package."
}
$actual = (Get-FileHash -Algorithm SHA256 -Path $archive).Hash.ToLowerInvariant()
if ($actual -ne $expected) {
    throw "The libmpv development package checksum did not match."
}

$sevenZip = (Get-Command 7z.exe -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (-not $sevenZip) {
    $sevenZip = Join-Path ${env:ProgramFiles} "7-Zip\7z.exe"
}
if (-not (Test-Path $sevenZip)) {
    throw "7-Zip is required to extract the libmpv development package."
}
& $sevenZip x $archive "-o$Destination" -y | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "Could not extract the libmpv development package."
}

$importLibrary = Join-Path $Destination "libmpv.dll.a"
$runtime = Join-Path $Destination "libmpv-2.dll"
if (-not (Test-Path $importLibrary) -or -not (Test-Path $runtime)) {
    throw "The libmpv package is missing libmpv.dll.a or libmpv-2.dll."
}
Copy-Item $importLibrary (Join-Path $Destination "mpv.lib") -Force

if ($WriteEnvironment) {
    Add-Content -Path $env:GITHUB_ENV -Value "MPV_LIB_DIR=$Destination"
    Add-Content -Path $env:GITHUB_ENV -Value "MPV_DLL=$runtime"
    Add-Content -Path $env:GITHUB_PATH -Value $Destination
}
Write-Output "libmpv ready in $Destination"
