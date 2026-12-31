[CmdletBinding(DefaultParameterSetName='Desktop')]
param(
    [Parameter(Mandatory)][string]$BuildDirectory,
    [Parameter(ParameterSetName='Desktop')][string]$OfficialDirectory,
    [Parameter(ParameterSetName='Desktop')][switch]$IncludeDebug,
    [Parameter(ParameterSetName='Debug')][switch]$DebugOnly
)

$ErrorActionPreference = 'Stop'
$build = (Get-Item -LiteralPath $BuildDirectory).FullName
$hostBuild = Get-Item -LiteralPath (Join-Path $build 'lesportal-host.exe')
$root = Split-Path -Parent $PSScriptRoot
$daily = Test-Path -LiteralPath (Join-Path $root '.lesportal-daily.json')
$entries = @()
if ($daily -and !$DebugOnly) {
    # The daily installer verifies the public Host and owns the desktop shortcut.
    $deployArgs = @('--host', $hostBuild.FullName)
    if ($OfficialDirectory) {
        $deployArgs += @('--snapshot', (Get-Item -LiteralPath $OfficialDirectory).FullName)
    }
    & python -X utf8 (Join-Path $PSScriptRoot 'daily_install.py') @deployArgs
    if ($LASTEXITCODE) { throw 'Daily deployment failed.' }
} else {
    & python -X utf8 (Join-Path $PSScriptRoot 'release_build.py') --verify-host $hostBuild.FullName
    if ($LASTEXITCODE) { throw 'Host UI check failed. Rebuild the Host and UI checker before syncing.' }
}
if (!$daily -and !$DebugOnly) {
    $portable = Join-Path $root 'target\x86_64-pc-windows-msvc\release'
    $releaseEntry = Join-Path $portable 'lesportal-desktop.exe'
    if ($OfficialDirectory) {
        $source = (Get-Item -LiteralPath $OfficialDirectory).FullName
        & python -X utf8 (Join-Path $PSScriptRoot 'sync_official.py') $source $hostBuild.FullName $portable
        if ($LASTEXITCODE) { throw 'Could not sync the signed Release catalog.' }
    }
    $entries += $releaseEntry
}
if ($IncludeDebug -or $DebugOnly) {
    $entries += (Join-Path $root 'target\debug-portable\lesportal-debug.exe')
}
if (!$entries.Count) { return }
$expected = (Get-FileHash -LiteralPath $hostBuild.FullName).Hash
foreach ($installed in $entries) {
    if ((Test-Path -LiteralPath $installed) -and (Get-FileHash -LiteralPath $installed).Hash -eq $expected) {
        continue
    }
    $directory = [IO.Path]::GetDirectoryName($installed)
    [void][IO.Directory]::CreateDirectory($directory)
    $staged = Join-Path $directory ('.desktop-' + [guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [IO.File]::Copy($hostBuild.FullName, $staged)
        if ((Get-FileHash -LiteralPath $staged).Hash -ne $expected) { throw 'Host copy hash mismatch.' }
        if ([IO.File]::Exists($installed)) {
            [IO.File]::Replace($staged, $installed, [System.Management.Automation.Language.NullString]::Value)
        } else {
            [IO.File]::Move($staged, $installed)
        }
    } finally {
        [IO.File]::Delete($staged)
    }
    if ((Get-FileHash -LiteralPath $installed).Hash -ne $expected) {
        throw "Installed Host hash mismatch: $installed"
    }
}

if ($daily -or $DebugOnly) { return }
$desktop = [Environment]::GetFolderPath('DesktopDirectory')
$shell = New-Object -ComObject WScript.Shell
$path = Join-Path $desktop 'LesPortal.lnk'
$link = $shell.CreateShortcut($path)
$link.TargetPath = $releaseEntry
$link.WorkingDirectory = $portable
$link.Arguments = ''
$link.IconLocation = "$releaseEntry,0"
$link.Save()

$saved = $shell.CreateShortcut($path)
if ($saved.TargetPath -ne $releaseEntry -or $saved.Arguments -cne '' -or
    $saved.WorkingDirectory -ne $portable -or (Get-FileHash -LiteralPath $saved.TargetPath).Hash -ne $expected) {
    throw "Desktop shortcut verification failed: $path"
}
Write-Output "$path -> $($saved.TargetPath) [SHA256 $expected]"
