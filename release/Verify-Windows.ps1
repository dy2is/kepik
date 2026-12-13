# Windows distribution preflight. Run against final signed files on a
# dedicated Windows machine. Never run any candidate executable here.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$SignerCertificateSha256,
    [ValidateSet('Desktop', 'Applications', 'Installer', 'Archive')][string]$Scope = 'Desktop'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$names = switch ($Scope) {
    Desktop { 'kepik-daemon.exe', 'kepik-desktop.exe' }
    Applications { 'kepik-daemon.exe', 'kepik-desktop.exe', 'kepik.exe', 'kepik-tui.exe' }
    Installer { 'KepikSetup.exe' }
    Archive { 'Kepik-windows-x64.zip' }
}
$results = foreach ($name in $names) {
    $file = Get-Item -LiteralPath (Join-Path $Directory $name)
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a regular file for $name"
    }
    $digest = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
    $pin = $null
    if ($Scope -ne 'Archive') {
        $signature = Get-AuthenticodeSignature -LiteralPath $file.FullName
        if ($signature.Status -ne 'Valid' -or !$signature.SignerCertificate) {
            throw "Distribution blocked. $name Authenticode status $($signature.Status)"
        }
        $sha = [Security.Cryptography.SHA256]::Create()
        try {
            $pin = [BitConverter]::ToString($sha.ComputeHash($signature.SignerCertificate.RawData)).Replace('-', '')
        } finally { $sha.Dispose() }
        if ($pin -ne $SignerCertificateSha256) {
            throw "Distribution blocked. Unexpected publisher for $name"
        }
    }
    $status = Get-MpComputerStatus
    if (!$status.AntivirusEnabled -or !$status.RealTimeProtectionEnabled -or
        $status.DefenderSignaturesOutOfDate -or !$status.AntivirusSignatureVersion) {
        throw 'Distribution blocked. Current active Microsoft Defender required.'
    }
    $scan = Join-Path $env:ProgramFiles 'Windows Defender\MpCmdRun.exe'
    & $scan -Scan -ScanType 3 -File $file.FullName | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Distribution blocked. Scan failed for $name" }
    # A successful scan exit can include remediation. Reject any detection
    # for the candidate and verify the bytes still match after the scan.
    $detections = Get-MpThreatDetection -ErrorAction Stop | Where-Object {
        ($_.Resources -join ' ').IndexOf($file.FullName, [StringComparison]::OrdinalIgnoreCase) -ge 0
    }
    if ($detections -or (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash -ne $digest) {
        throw "Distribution blocked. Detection or modified file for $name"
    }
    [pscustomobject]@{ File = $name; SHA256 = $digest; Signer = $pin; Definitions = $status.AntivirusSignatureVersion }
}
$results | ConvertTo-Json
