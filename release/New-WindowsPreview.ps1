#Requires -Version 7.4
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$env:CARGO_TERM_COLOR = 'never'
$tag = (Get-Content -Raw "$PSScriptRoot/preview.txt").Trim()
$metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
if ($LASTEXITCODE -or $tag -cnotmatch '^preview-(\d+\.\d+\.\d+)\.[1-9]\d*$' -or
    @($metadata.packages.version | Where-Object { $_ -cne $Matches[1] }).Count) {
    throw 'Preview tag must match the workspace version and include a positive build number.'
}
if ($env:KEPIK_RELEASE_CERT_SHA256 -or $env:KEPIK_SETUP_SOURCE) {
    throw 'Expected a fresh preview build environment.'
}
function Invoke-CargoStep {
    & cargo @args 2>&1 | ForEach-Object {
        if ("$_" -match '^error|^test .* FAILED|panicked at crates/|^called .Result.*Err') { Write-Host "::error::$_" }
        Write-Host "$_"
    }
    if ($LASTEXITCODE) { throw "Cargo failed: $args" }
}
$root = (New-Item -ItemType Directory -Path $Directory).FullName
$apps = 'kepik.exe','kepik-desktop.exe','kepik-daemon.exe','kepik-tui.exe'
Invoke-CargoStep build --release --locked -p kepik-cli -p kepik-desktop -p kepik-daemon -p kepik-tui
foreach ($name in $apps) { Copy-Item -LiteralPath "target/release/$name" -Destination $root }
$env:KEPIK_SETUP_SOURCE = $root
try {
    Invoke-CargoStep build --release --locked -p kepik-setup
    Copy-Item -LiteralPath target/release/kepik-setup.exe -Destination "$root/KepikSetup.exe"
    Invoke-CargoStep test --release --locked -p kepik-setup -p kepik-updates
    Invoke-CargoStep test --release --locked -p kepik-desktop motion_tests
    Invoke-CargoStep test --release --locked -p kepik-desktop updates::tests
} finally { Remove-Item Env:KEPIK_SETUP_SOURCE }
$archive = 'Kepik-windows-x64.zip'
$zip = [IO.Compression.ZipFile]::Open("$root/$archive", 'Create')
try {
    foreach ($name in $apps + 'KepikSetup.exe') {
        $member = if ($name -eq 'KepikSetup.exe') { $name } else { "app/$name" }
        [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip,"$root/$name",$member) | Out-Null
    }
} finally { $zip.Dispose() }
$apps + 'KepikSetup.exe' + $archive | ForEach-Object {
    $digest = (Get-FileHash -LiteralPath "$root/$_").Hash.ToLowerInvariant()
    "$digest  $_"
} | Set-Content -Encoding ascii -LiteralPath "$root/SHA256SUMS"
