# Inspect the PE imports without loading any candidate code.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory)
$ErrorActionPreference = 'Stop'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$tool = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
if (!$tool) { throw 'MSVC dumpbin was not found.' }
foreach ($name in 'KepikSetup.exe','kepik-desktop.exe','kepik-daemon.exe','kepik.exe','kepik-tui.exe') {
    $imports = & $tool /nologo /dependents (Join-Path $Directory $name)
    if ($LASTEXITCODE -or !($imports -match 'KERNEL32[.]dll')) {
        throw "Cannot inspect Windows imports for $name"
    }
    $external = $imports -match '^\s*(VCRUNTIME|MSVCP|MSVCR|CONCRT|VCOMP)[0-9][^\s]*[.]dll\s*$'
    if ($external) { throw "$name requires a Visual C++ redistributable DLL: $external" }
    Write-Host "$name passed runtime import checks."
}
