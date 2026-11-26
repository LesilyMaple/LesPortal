[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$BuildDirectory
)

$ErrorActionPreference = 'Stop'
$build = (Get-Item -LiteralPath $BuildDirectory).FullName
$hostBuild = Get-Item -LiteralPath (Join-Path $build 'lesportal-host.exe')
$example = Get-Item -LiteralPath (Join-Path $build 'lesportal-example.exe')
$root = Split-Path -Parent $PSScriptRoot
# This existing portable root owns the desktop user's database and plugins.
$portable = Join-Path $root 'target\x86_64-pc-windows-msvc\release'
[void][IO.Directory]::CreateDirectory($portable)
$installed = Join-Path $portable 'lesportal-desktop.exe'
$expected = (Get-FileHash -LiteralPath $hostBuild.FullName).Hash
if (!(Test-Path -LiteralPath $installed) -or (Get-FileHash -LiteralPath $installed).Hash -ne $expected) {
    $staged = Join-Path $portable ('.desktop-' + [guid]::NewGuid().ToString('N') + '.tmp')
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
}

$desktop = [Environment]::GetFolderPath('DesktopDirectory')
$shell = New-Object -ComObject WScript.Shell
function Set-DesktopLink([string]$Name, [string]$Target, [string]$LaunchArgs) {
    $path = Join-Path $desktop "$Name.lnk"
    $link = $shell.CreateShortcut($path)
    $link.TargetPath = $Target
    $link.WorkingDirectory = [IO.Path]::GetDirectoryName($Target)
    $link.Arguments = $LaunchArgs
    $link.IconLocation = "$Target,0"
    $link.Save()
    $saved = $shell.CreateShortcut($path)
    if ($saved.TargetPath -ne $Target -or $saved.Arguments -cne $LaunchArgs -or
        $saved.WorkingDirectory -ne $link.WorkingDirectory -or (Get-FileHash -LiteralPath $saved.TargetPath).Hash -ne $expected) {
        throw "Desktop shortcut verification failed: $path"
    }
    Write-Output "$path -> $($saved.TargetPath) $($saved.Arguments) [SHA256 $expected]"
}

Set-DesktopLink 'LesPortal' $installed ''
Set-DesktopLink 'LesPortal 开发模式' $hostBuild.FullName ('--dev-plugin "' + $example.FullName + '"')
