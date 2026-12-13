# Negative control for the distribution preflight. Both fixtures are inert text.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Join-Path ([IO.Path]::GetTempPath()) ("kepik-preflight-" + [guid]::NewGuid().ToString('N'))
$directory = New-Item -ItemType Directory -Path $root
$daemon = Join-Path $directory.FullName 'kepik-daemon.exe'
$desktop = Join-Path $directory.FullName 'kepik-desktop.exe'
try {
    Set-Content -LiteralPath $daemon -Value 'Unsigned daemon test fixture' -Encoding ascii
    Set-Content -LiteralPath $desktop -Value 'Unsigned desktop test fixture' -Encoding ascii
    $failure = $null
    try {
        & (Join-Path $PSScriptRoot 'Verify-Windows.ps1') -Directory $root -SignerCertificateSha256 ('0' * 64)
    } catch { $failure = $_.Exception.Message }
    if ($failure -notlike 'Distribution blocked. kepik-daemon.exe Authenticode status *') {
        throw "Expected a signature refusal for the unsigned daemon. Observed [$failure]"
    }
    Write-Output "PASS $failure"
} finally {
    Remove-Item -LiteralPath $daemon, $desktop -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $directory.FullName
}
