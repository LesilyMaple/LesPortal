[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Manifest,
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$OutputZip,
    [string]$Sdk,
    [string]$DevVersion
)
$ErrorActionPreference = 'Stop'
if (-not $Sdk) { $Sdk = Join-Path $PSScriptRoot 'lesportal-sdk.exe' }
$destination = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputZip))
$parent = [IO.Path]::GetDirectoryName($destination)
if ([IO.Path]::GetExtension($destination) -ine '.zip' -or -not $parent) { throw 'Specify a new .zip output file.' }
if (Test-Path -LiteralPath $destination) { throw "Output already exists: $destination" }
[void][IO.Directory]::CreateDirectory($parent)
$temp = Join-Path $parent ('.lesportal-plugin-' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($temp)
try {
    $payload = Join-Path $temp 'package'
    $versionOption = @()
    if ($DevVersion) { $versionOption = @('--dev-version', $DevVersion) }
    & $Sdk package $Manifest $Executable $payload @versionOption
    if ($LASTEXITCODE -ne 0) { throw 'SDK contract gate rejected the plugin.' }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = Join-Path $temp 'plugin.zip'
    # Include the SDK's complete verified layout with UTF-8 archive member names.
    [IO.Compression.ZipFile]::CreateFromDirectory($payload, $zip, [IO.Compression.CompressionLevel]::Optimal, $false, [Text.Encoding]::UTF8)
    [IO.File]::Move($zip,$destination)
} finally {
    if (([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($temp)) -eq $parent) -and
        ([IO.Path]::GetFileName($temp) -match '^\.lesportal-plugin-[a-f0-9]{32}$') -and [IO.Directory]::Exists($temp)) {
        [IO.Directory]::Delete($temp,$true)
    }
}
Get-FileHash -LiteralPath $destination -Algorithm SHA256
