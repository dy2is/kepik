#Requires -Version 7.4
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][ValidatePattern('^[1-9][0-9]*$')][string]$BuildNumber
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$env:CARGO_TERM_COLOR = 'never'
$env:KEPIK_PREVIEW_BUILD = $BuildNumber
$metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
if ($LASTEXITCODE) { throw 'Cannot read workspace metadata.' }
$versions = @($metadata.packages.version | Sort-Object -Unique)
if ($versions.Count -ne 1 -or $versions[0] -cnotmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
    throw 'Preview builds require one shared X.Y.Z workspace version.'
}
Write-Host "Building preview-$($versions[0]).$BuildNumber"
if ($env:KEPIK_RELEASE_CERT_SHA256 -or $env:KEPIK_SETUP_SOURCE) {
    throw 'Expected a fresh preview build environment.'
}
function Invoke-CargoStep {
    & cargo @args 2>&1 | ForEach-Object {
        if ("$_" -cmatch '^error|^test .* FAILED$|panicked at crates/|^called .Result.*Err') { Write-Host "::error::$_" }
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
