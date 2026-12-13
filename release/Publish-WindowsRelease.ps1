# GitHub.com only. A failed upload or digest check leaves an unpublished draft.
#Requires -Version 7.4
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$Checksum,
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$WorkspaceVersion,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{40}$')][string]$Commit
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$channel = & "$PSScriptRoot\Get-ReleaseChannel.ps1" -Tag $Tag -WorkspaceVersions $WorkspaceVersion
$nightly = $channel -ceq 'Nightly'
$repo = $env:GITHUB_REPOSITORY
$api = "https://api.github.com/repos/$repo"
$headers = @{ Authorization = "Bearer $env:GH_TOKEN"; Accept = 'application/vnd.github+json' }
$names = 'kepik.exe', 'kepik-tui.exe', 'kepik-daemon.exe', 'kepik-desktop.exe', 'KepikSetup.exe', 'Kepik-windows-x64.zip'
$locks = @{}
$digests = @{ SHA256SUMS = $Checksum }

function Assert-ReleaseTag {
    $head = Invoke-RestMethod -Headers $headers -Uri "$api/commits/refs/tags/$Tag"
    if ($head.sha -ne $Commit) { throw 'The release tag no longer points at this build.' }
}

try {
    # Hold read locks across both validation and upload. Ignore all other
    # files in this directory, including Cargo build products.
    foreach ($name in @('SHA256SUMS') + $names) {
        $path = Join-Path $Directory $name
        $locks[$name] = [IO.File]::OpenRead($path)
        $hash = (Get-FileHash -InputStream $locks[$name] -Algorithm SHA256).Hash
        if ($name -eq 'SHA256SUMS') {
            if ($hash -ne $Checksum) { throw 'SHA256SUMS changed after preflight.' }
            $lines = @(Get-Content -LiteralPath $path)
            if ($lines.Count -ne $names.Count) { throw 'Unexpected checksum count.' }
        } else {
            if ($lines -cnotcontains "$($hash.ToLowerInvariant())  $name") {
                throw "No matching verified checksum for $name"
            }
            $digests[$name] = $hash
        }
    }

    Assert-ReleaseTag
    $body = @{
        draft = $true
        prerelease = $nightly
        make_latest = 'false'
        tag_name = $Tag
        target_commitish = $Commit
        name = "Kepik $channel $Tag"
        body = 'Windows x64: extract Kepik-windows-x64.zip and run KepikSetup.exe beside the app folder. The four application executables and the updater are also available individually.'
        generate_release_notes = $true
    } | ConvertTo-Json
    $draft = Invoke-RestMethod -Method Post -Uri "$api/releases" -Headers $headers -ContentType application/json -Body $body
    if (!$draft.draft -or !$draft.id -or $draft.prerelease -ne $nightly) { throw 'Expected a new draft release.' }
    $id = $draft.id
    $upload = "https://uploads.github.com/repos/$repo/releases/$id/assets"
    foreach ($name in $digests.Keys) {
        Invoke-RestMethod -Method Post -Uri "$($upload)?name=$name" -Headers $headers -ContentType application/octet-stream -InFile (Join-Path $Directory $name) | Out-Null
    }
} finally { foreach ($lock in $locks.Values) { $lock.Dispose() } }

Assert-ReleaseTag
$url = "$api/releases/$id"
$current = Invoke-RestMethod -Uri $url -Headers $headers
if (!$current.draft -or $current.prerelease -ne $nightly -or $current.tag_name -cne $Tag -or $current.assets.Count -ne $digests.Count) {
    throw 'Unexpected draft state or asset count.'
}
foreach ($name in $digests.Keys) {
    $asset = @($current.assets | Where-Object name -CEQ $name)
    if ($asset.Count -ne 1 -or $asset[0].state -ne 'uploaded' -or $asset[0].digest -ne "sha256:$($digests[$name])") {
        throw "GitHub did not confirm the verified asset: $name"
    }
}
$publishBody = @{
    draft = $false
    prerelease = $nightly
    make_latest = if ($nightly) { 'false' } else { 'true' }
} | ConvertTo-Json
$published = Invoke-RestMethod -Method Patch -Uri $url -Headers $headers -ContentType application/json -Body $publishBody
if ($published.draft -or $published.id -ne $id -or $published.prerelease -ne $nightly) { throw 'GitHub did not confirm publication.' }
$published.html_url
