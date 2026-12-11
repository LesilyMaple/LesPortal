[CmdletBinding()]
param([switch]$Build)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$portable = Join-Path $root 'target\debug-portable'
$entry = Join-Path $portable 'lesportal-debug.exe'
if ($Build -or -not [IO.File]::Exists($entry)) {
    $target = Join-Path $root 'target\dev-plugin-build\cargo'
    & cargo build --manifest-path (Join-Path $root 'Cargo.toml') --release --locked --target x86_64-pc-windows-msvc --target-dir $target -p lesportal-host --bin lesportal-host
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the development Host.' }
    $binary = Join-Path $target 'x86_64-pc-windows-msvc\release\lesportal-host.exe'
    [void][IO.Directory]::CreateDirectory($portable)
    $temp = Join-Path $portable ('.lesportal-debug-' + [guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [IO.File]::Copy($binary, $temp)
        if ([IO.File]::Exists($entry)) {
            [IO.File]::Replace($temp, $entry, [System.Management.Automation.Language.NullString]::Value)
        } else {
            [IO.File]::Move($temp, $entry)
        }
    } finally {
        [IO.File]::Delete($temp)
    }
}
[void][IO.Directory]::CreateDirectory((Join-Path $portable 'plugin-updates'))
Start-Process -FilePath $entry -WorkingDirectory $portable
