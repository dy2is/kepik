# Run from the workspace root on a fresh Windows x64 MSVC signing runner.
# Only the digest of the final SHA256SUMS file goes to the success stream.
#Requires -Version 7.4
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{40}$')][string]$Thumbprint,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$SignerCertificateSha256,
    [Parameter(Mandatory)][ValidatePattern('^https?://\S+$')][string]$TimestampUrl
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$target = 'x86_64-pc-windows-msvc'
$root = (New-Item -ItemType Directory -Path $Directory).FullName
$build = Join-Path $root 'target'
$apps = 'kepik.exe', 'kepik-tui.exe', 'kepik-daemon.exe', 'kepik-desktop.exe'

function Copy-SignedExecutable($source, $name) {
    $file = Join-Path $root $name
    Copy-Item -LiteralPath (Join-Path $build "$target\release\$source") -Destination $file
    & signtool.exe sign /sha1 $Thumbprint /fd SHA256 /tr $TimestampUrl /td SHA256 $file | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Signing failed for $name" }
}

function Get-VerifiedHashes($scope, [string[]]$names) {
    $report = & "$PSScriptRoot\Verify-Windows.ps1" -Directory $root -Scope $scope -SignerCertificateSha256 $SignerCertificateSha256
    Write-Host $report
    $rows = $report | ConvertFrom-Json
    foreach ($name in $names) {
        $entry = @($rows | Where-Object File -CEQ $name)
        if ($entry.Count -ne 1 -or $entry[0].SHA256 -notmatch '^[a-f0-9]{64}$') {
            throw "Missing verification for $name"
        }
        $entry[0]
    }
}

# Desktop and Setup both compile the approved publisher pin into their update checks.
function Build-ReleaseBinaries([string[]]$packages) {
    $previousPin = $env:KEPIK_RELEASE_CERT_SHA256
    try {
        $env:KEPIK_RELEASE_CERT_SHA256 = $SignerCertificateSha256
        $selection = foreach ($package in $packages) { '-p'; $package }
        & cargo build --release --locked --target $target --target-dir $build @selection | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "Release build failed for $packages" }
    } finally { $env:KEPIK_RELEASE_CERT_SHA256 = $previousPin }
}

Build-ReleaseBinaries 'kepik-cli', 'kepik-tui', 'kepik-daemon', 'kepik-desktop'
foreach ($name in $apps) { Copy-SignedExecutable $name $name }
$verified = Get-VerifiedHashes Applications $apps

# Keep the signed inputs read-locked while setup embeds their hashes and
# the ZIP writer copies them. Never sign Cargo's cached build products.
$streams = @{}
try {
    foreach ($entry in $verified) {
        $inputFile = [IO.File]::OpenRead((Join-Path $root $entry.File))
        $streams[$entry.File] = $inputFile
        if ((Get-FileHash -InputStream $inputFile -Algorithm SHA256).Hash -ne $entry.SHA256) {
            throw "Application changed after verification: $($entry.File)"
        }
    }
    $previous = $env:KEPIK_SETUP_SOURCE
    try {
        $env:KEPIK_SETUP_SOURCE = $root
        Build-ReleaseBinaries 'kepik-setup'
    } finally { $env:KEPIK_SETUP_SOURCE = $previous }

    Copy-SignedExecutable 'kepik-setup.exe' 'KepikSetup.exe'
    & "$PSScriptRoot/Test-RuntimeImports.ps1" -Directory $root
    $setup = Get-VerifiedHashes Installer 'KepikSetup.exe'
    $streams[$setup.File] = [IO.File]::OpenRead((Join-Path $root $setup.File))
    $zipName = 'Kepik-windows-x64.zip'
    $path = Join-Path $root $zipName
    $zip = [IO.Compression.ZipFile]::Open($path, 'Create')
    try {
        foreach ($name in @($setup.File) + $apps) {
            $member = if ($name -eq $setup.File) { $name } else { "app/$name" }
            $streams[$name].Position = 0
            $dest = $zip.CreateEntry($member).Open()
            try { $streams[$name].CopyTo($dest) } finally { $dest.Dispose() }
        }
    } finally { $zip.Dispose() }
} finally { foreach ($stream in $streams.Values) { $stream.Dispose() } }

$archive = Get-VerifiedHashes Archive $zipName
$zip = [IO.Compression.ZipFile]::OpenRead($path)
try {
    if ($zip.Entries.Count -ne ($apps.Count + 1)) { throw 'Unexpected ZIP contents.' }
    foreach ($entry in @($setup) + $verified) {
        $name = if ($entry.File -eq $setup.File) { $setup.File } else { "app/$($entry.File)" }
        $stream = $zip.GetEntry($name).Open()
        try {
            if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $entry.SHA256) {
                throw "Unverified ZIP member: $name"
            }
        } finally { $stream.Dispose() }
    }
} finally { $zip.Dispose() }

$checksums = Join-Path $root 'SHA256SUMS'
$verified + $setup + $archive | ForEach-Object { "$($_.SHA256.ToLowerInvariant())  $($_.File)" } |
    Set-Content -LiteralPath $checksums -Encoding ascii
(Get-FileHash -LiteralPath $checksums -Algorithm SHA256).Hash
