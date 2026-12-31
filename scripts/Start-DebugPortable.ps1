[CmdletBinding()]
param([switch]$Build)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$portable = Join-Path $root 'target\debug-portable'
$entry = Join-Path $portable 'lesportal-debug.exe'
if ($Build -or -not [IO.File]::Exists($entry)) {
    $target = Join-Path $root 'target\dev-plugin-build\cargo'
    Push-Location $root
    try {
        & python -X utf8 (Join-Path $PSScriptRoot 'release_build.py') --prepare-ui
        if ($LASTEXITCODE) { throw 'UI019 could not verify the UI compiler.' }
        & cargo build --release --locked --target x86_64-pc-windows-msvc --target-dir $target -p lesportal-host -p lesportal-ui-lint --bin lesportal-host --bin lesportal-ui-lint
        if ($LASTEXITCODE -ne 0) { throw 'Could not build the development Host.' }
    } finally { Pop-Location }
    $buildDirectory = Join-Path $target 'x86_64-pc-windows-msvc\release'
    & (Join-Path $PSScriptRoot 'Update-Desktop.ps1') -BuildDirectory $buildDirectory -DebugOnly
}
[void][IO.Directory]::CreateDirectory((Join-Path $portable 'plugin-updates'))
Start-Process -FilePath $entry -WorkingDirectory $portable
