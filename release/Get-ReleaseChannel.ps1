# Shared by the hosted version check and the protected publisher.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string[]]$WorkspaceVersions
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$versions = @($WorkspaceVersions | Sort-Object -Unique -CaseSensitive)
if ($versions.Count -ne 1 -or $Tag -cne "v$($versions[0])") {
    throw "Tag must match the Cargo.toml workspace version exactly. Found: $versions"
}
$number = '(?:0|[1-9][0-9]*)'
$base = "v$number\.$number\.$number"
if ($Tag -cmatch "^$base\z") { return 'Stable' }
if ($Tag -cmatch "^$base-nightly\.([1-9][0-9]{7})\.$number\z") {
    $date = [datetime]::MinValue
    if ([datetime]::TryParseExact($Matches[1], 'yyyyMMdd', [cultureinfo]::InvariantCulture, 'None', [ref]$date)) {
        return 'Nightly'
    }
}
throw 'Expected vX.Y.Z or vX.Y.Z-nightly.YYYYMMDD.N with a valid date and an unpadded run number.'
