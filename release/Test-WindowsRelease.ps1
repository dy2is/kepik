# Offline integration test. Only inert text fixtures, no signing key or GitHub access.
#Requires -Version 7.4
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) "kepik-release-$([guid]::NewGuid())")).FullName
$stage = Join-Path $root 'stage'
$names = 'kepik.exe', 'kepik-tui.exe', 'kepik-daemon.exe', 'kepik-desktop.exe'
$tag = 'v1.2.3'
$commit = 'a' * 40
$state = @{ published = 0; uploads = @(); draft = 0; badDigest = $false; nightly = $false }

function cargo {
    if ($env:KEPIK_RELEASE_CERT_SHA256 -cne ('0' * 64)) { throw 'Missing publisher pin at build time.' }
    $out = Join-Path $args[($args.IndexOf('--target-dir') + 1)] 'x86_64-pc-windows-msvc\release'
    if ($args -contains 'kepik-setup') {
        foreach ($file in $names) {
            if ((Get-Content -LiteralPath (Join-Path $env:KEPIK_SETUP_SOURCE $file)) -ne 'signed fixture') {
                throw 'Expected signed application inputs before the setup build.'
            }
        }
        Set-Content -LiteralPath (Join-Path $out 'kepik-setup.exe') -Value 'fixture'
    } else {
        New-Item -ItemType Directory -Path $out | Out-Null
        foreach ($file in $names) { Set-Content -LiteralPath (Join-Path $out $file) -Value 'fixture' }
    }
    $global:LASTEXITCODE = 0
}

function signtool.exe {
    Set-Content -LiteralPath $args[-1] -Value 'signed fixture'
    $global:LASTEXITCODE = 0
}

function Invoke-RestMethod($Uri, $Method, $Headers, $ContentType, $Body, $InFile) {
    if ($Uri -like "*/commits/refs/tags/$tag") { return @{ sha = $commit } }
    if ($Method -eq 'Post' -and $Uri -like '*/releases') {
        $request = $Body | ConvertFrom-Json
        if (!$request.draft -or $request.prerelease -ne $state.nightly -or $request.make_latest -cne 'false') {
            throw 'Unexpected draft channel.'
        }
        $state.draft++
        $state.uploads = @()
        return @{ draft = $true; prerelease = $request.prerelease; id = 42 }
    }
    if ($Method -eq 'Post' -and $Uri -like '*/42/assets?name=*') {
        $digest = (Get-FileHash -LiteralPath $InFile).Hash
        if ($state.badDigest) { $digest = '0' * 64 }
        $state.uploads += [pscustomobject]@{ name = (Split-Path $InFile -Leaf); digest = "sha256:$digest"; state = 'uploaded' }
        return
    }
    if ($Method -eq 'Patch' -and $Uri -like '*/releases/42') {
        $request = $Body | ConvertFrom-Json
        $expectedLatest = if ($state.nightly) { 'false' } else { 'true' }
        if ($request.draft -or $request.prerelease -ne $state.nightly -or $request.make_latest -cne $expectedLatest) {
            throw 'Unexpected publication channel or Latest flag.'
        }
        $state.published++
        return @{ draft = $false; prerelease = $request.prerelease; id = 42; html_url = 'fixture' }
    }
    if ($Uri -like '*/releases/42') { return @{ draft = $true; prerelease = $state.nightly; tag_name = $tag; assets = $state.uploads } }
    throw "Unexpected request $Uri"
}

function Assert-Blocked($reason, [scriptblock]$action) {
    try { & $action } catch {
        if ($_.Exception.Message -like "$reason*") { Write-Output "PASS $reason"; return }
        throw
    }
    throw "Missing refusal: $reason"
}

try {
    Copy-Item -LiteralPath "$PSScriptRoot\New-WindowsRelease.ps1" -Destination $root
    # The unsigned-file test separately exercises the real Authenticode gate.
    Set-Content -LiteralPath "$root\Verify-Windows.ps1" -Value @'
param($Directory, $Scope, $SignerCertificateSha256)
$files = switch ($Scope) {
    Applications { 'kepik.exe', 'kepik-tui.exe', 'kepik-daemon.exe', 'kepik-desktop.exe' }
    Installer { 'KepikSetup.exe' }
    Archive { 'Kepik-windows-x64.zip' }
    default { throw 'Unknown verification scope.' }
}
$files | ForEach-Object {
    $file = Join-Path $Directory $_
    if ($Scope -ne 'Archive' -and (Get-Content -LiteralPath $file) -ne 'signed fixture') { throw 'Unsigned fixture.' }
    [pscustomobject]@{ File = $_; SHA256 = (Get-FileHash -LiteralPath $file).Hash }
} | ConvertTo-Json
'@
    $originalPin = $env:KEPIK_RELEASE_CERT_SHA256
    $hash = & "$root\New-WindowsRelease.ps1" -Directory $stage -Thumbprint ('0' * 40) -SignerCertificateSha256 ('0' * 64) -TimestampUrl 'https://timestamp.invalid'
    if ($env:KEPIK_RELEASE_CERT_SHA256 -cne $originalPin) { throw 'Publisher pin was not restored.' }
    $zip = [IO.Compression.ZipFile]::OpenRead("$stage\Kepik-windows-x64.zip")
    try {
        $members = @('KepikSetup.exe') + @($names | ForEach-Object { "app/$_" })
        if (Compare-Object $members $zip.Entries.FullName -CaseSensitive) { throw 'Wrong ZIP layout.' }
    } finally { $zip.Dispose() }

    $publish = { & "$PSScriptRoot\Publish-WindowsRelease.ps1" -Directory $stage -Checksum $hash -Tag $tag -Commit $commit -WorkspaceVersion $tag.Substring(1) }
    & $publish | Out-Null
    if ($state.published -ne 1 -or $state.uploads.Count -ne 7 -or $state.uploads.name -cnotcontains 'KepikSetup.exe') { throw 'Expected seven assets and one publication.' }
    Write-Output 'PASS publisher pin, signed fixture order, ZIP layout, seven draft assets including Setup'
    $tag = 'v1.2.3-nightly.20261214.1'
    $state.nightly = $true
    & $publish | Out-Null
    if ($state.published -ne 2 -or $state.uploads.Count -ne 7 -or $state.uploads.name -cnotcontains 'KepikSetup.exe') { throw 'Missing Nightly publication.' }
    Write-Output 'PASS Stable is Latest and Nightly is a prerelease with Latest disabled'
    Assert-Blocked 'Tag must match' {
        & "$PSScriptRoot\Get-ReleaseChannel.ps1" -Tag $tag -WorkspaceVersions '1.2.3'
    }
    foreach ($bad in '1.2.3-rc.1', '1.2.3-nightly.20260229.1', '1.2.3-nightly.20261214.01', '1.2.3-nightly.20261214') {
        Assert-Blocked 'Expected vX.Y.Z' {
            & "$PSScriptRoot\Get-ReleaseChannel.ps1" -Tag "v$bad" -WorkspaceVersions $bad
        }
    }
    $state.badDigest = $true
    Assert-Blocked 'GitHub did not confirm the verified asset' $publish
    Add-Content -LiteralPath "$stage\kepik-tui.exe" -Value 'changed'
    Assert-Blocked 'No matching verified checksum' $publish
    Add-Content -LiteralPath "$stage\SHA256SUMS" -Value 'changed'
    Assert-Blocked 'SHA256SUMS changed after preflight' $publish
    if ($state.published -ne 2 -or $state.draft -ne 3) { throw 'Unexpected publication or draft.' }
} finally {
    if ($root -and ([IO.Path]::GetDirectoryName($root) -eq [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath())) -and
        (Split-Path $root -Leaf) -match '^kepik-release-[0-9a-f-]{36}$') {
        Remove-Item -LiteralPath $root -Recurse -Force
    }
}
