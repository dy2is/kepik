# Run on Windows only. Never launch any downloaded file.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Get-Item -LiteralPath $Directory).FullName
$files = 'kepik.exe','kepik-desktop.exe','kepik-daemon.exe','kepik-tui.exe','KepikSetup.exe'
$archive = 'Kepik-windows-x64.zip'
$manifest = Join-Path $root SHA256SUMS
$before = (Get-FileHash -LiteralPath $manifest).Hash
$lines = @(Get-Content -LiteralPath $manifest)
if ($lines.Count -ne 6 -or @(Get-ChildItem -LiteralPath $root -Force).Count -ne 7) {
    throw 'Expected only the five executables, ZIP and checksum manifest.'
}
$hashes = @{}
foreach ($name in $files + $archive) {
    $file = Get-Item -LiteralPath (Join-Path $root $name)
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a regular file for $name"
    }
    $hashes[$name] = (Get-FileHash -LiteralPath $file.FullName).Hash.ToLowerInvariant()
    if ($lines -cnotcontains "$($hashes[$name])  $name") { throw "Checksum mismatch for $name" }
}
& "$PSScriptRoot/Test-RuntimeImports.ps1" -Directory $root
$zip = [IO.Compression.ZipFile]::OpenRead((Join-Path $root $archive))
try {
    if ($zip.Entries.Count -ne $files.Count) { throw 'Unexpected ZIP contents.' }
    foreach ($name in $files) {
        $member = if ($name -eq 'KepikSetup.exe') { $name } else { "app/$name" }
        $stream = $zip.GetEntry($member).Open()
        try {
            if ((Get-FileHash -InputStream $stream).Hash -ne $hashes[$name]) {
                throw "ZIP mismatch for $name"
            }
        } finally { $stream.Dispose() }
    }
} finally { $zip.Dispose() }

$scan = Join-Path $env:ProgramFiles 'Windows Defender\MpCmdRun.exe'
foreach ($name in $files + $archive) {
    $status = Get-MpComputerStatus
    if (!$status.AntivirusEnabled -or !$status.RealTimeProtectionEnabled -or
        $status.DefenderSignaturesOutOfDate -or !$status.AntivirusSignatureVersion) {
        throw 'Current active Defender required.'
    }
    $file = Join-Path $root $name
    & $scan -Scan -ScanType 3 -File $file | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Scan failed for $name ($LASTEXITCODE)" }
    Write-Output "$name $($hashes[$name]) Defender $($status.AntivirusSignatureVersion)"
}
$detections = Get-MpThreatDetection -ErrorAction Stop | Where-Object {
    ($_.Resources -join ' ').IndexOf($root, [StringComparison]::OrdinalIgnoreCase) -ge 0
}
if ($detections) { throw 'Defender reported a detection in the preview directory.' }
$hashes['SHA256SUMS'] = $before
foreach ($name in $hashes.Keys) {
    if ((Get-FileHash -LiteralPath (Join-Path $root $name)).Hash -ne $hashes[$name]) {
        throw "Modified during verification: $name"
    }
}
