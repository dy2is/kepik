# Negative control for the distribution preflight. The fixtures are inert text.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Join-Path ([IO.Path]::GetTempPath()) ("kepik-preflight-" + [guid]::NewGuid().ToString('N'))
$directory = New-Item -ItemType Directory -Path $root
$daemon = Join-Path $directory.FullName 'kepik-daemon.exe'
$setup = Join-Path $directory.FullName 'KepikSetup.exe'

function Assert-Refusal($scope, $pin, $expected) {
    $failure = $null
    try {
        & (Join-Path $PSScriptRoot 'Verify-Windows.ps1') -Directory $root -Scope $scope -SignerCertificateSha256 $pin
    } catch { $failure = $_.Exception.Message }
    if ($failure -notlike "Distribution blocked. $expected*") {
        throw "Expected $expected. Observed [$failure]"
    }
    Write-Output "PASS $failure"
}
try {
    Set-Content -LiteralPath $daemon -Value 'Unsigned daemon test fixture' -Encoding ascii
    Set-Content -LiteralPath $setup -Value 'Unsigned installer test fixture' -Encoding ascii
    Assert-Refusal Desktop ('0' * 64) 'kepik-daemon.exe Authenticode status '
    Assert-Refusal Applications ('0' * 64) 'kepik-daemon.exe Authenticode status '
    Assert-Refusal Installer ('0' * 64) 'KepikSetup.exe Authenticode status '

    # Exercise publisher and Defender policy with a simulated certificate.
    function Get-AuthenticodeSignature($LiteralPath) {
        [pscustomobject]@{ Status = 'Valid'; SignerCertificate = @{ RawData = [byte[]]@(1, 2, 3) } }
    }
    function Get-MpComputerStatus { [pscustomobject]@{ AntivirusEnabled = $false } }
    Assert-Refusal Installer ('0' * 64) 'Unexpected publisher for KepikSetup.exe'
    Assert-Refusal Installer '039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81' 'Current active Microsoft Defender required.'
} finally {
    Remove-Item -LiteralPath $daemon, $setup -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $directory.FullName
}
