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
# Check the SDK's own identity separately from the plugin. The SDK package
# command verifies the plugin's sources, receipt and actual Cargo bin target.
$root = Split-Path -Parent $PSScriptRoot
$record = Join-Path $PSScriptRoot 'UI-CHECK.json'
$checkout = Test-Path -LiteralPath (Join-Path $PSScriptRoot 'release_build.py') -PathType Leaf
$Sdk = (Get-Item -LiteralPath $Sdk -ErrorAction Stop).FullName
$expected = (Get-FileHash -LiteralPath $Sdk -Algorithm SHA256).Hash.ToLowerInvariant()
$receiptRoot = Split-Path -Parent $Sdk
if (!$checkout) {
    if (!(Test-Path -LiteralPath $record -PathType Leaf)) {
        throw 'Missing UI-CHECK.json. Extract the complete SDK archive before packaging.'
    }
    $identity = Get-Content -Raw -LiteralPath $record -Encoding UTF8 | ConvertFrom-Json
    foreach ($field in 'sdkSha256', 'rulesSha256', 'foundationSha256') {
        if ($identity.$field -isnot [string] -or $identity.$field -cnotmatch '\A[0-9a-f]{64}\z') {
            throw 'Invalid UI-CHECK.json. Extract the complete SDK archive before packaging.'
        }
    }
    if ($identity.sdkSha256 -cne $expected) { throw 'Use the SDK executable shipped with this packager.' }
    $receiptRoot = $PSScriptRoot
}
$receipt = Join-Path $receiptRoot ".lesportal-ui\$expected.json"
if ((Get-Item -LiteralPath $receipt -ErrorAction Stop).Length -gt 4096) { throw 'Invalid SDK build receipt.' }
$proof = Get-Content -Raw -LiteralPath $receipt -Encoding UTF8 | ConvertFrom-Json
if (($proof.format -isnot [int] -and $proof.format -isnot [long]) -or $proof.format -ne 4 -or
    $proof.package -isnot [string] -or $proof.package -cne 'lesportal-sdk' -or
    $proof.bin -isnot [string] -or $proof.bin -cne 'lesportal-sdk' -or
    $proof.sha256 -isnot [string] -or $proof.sha256 -cne $expected -or
    $proof.inputs -isnot [string] -or $proof.inputs -cnotmatch '\A[0-9a-f]{64}\z') {
    throw 'Missing or invalid SDK build receipt. Rebuild the SDK or extract the complete SDK archive.'
}
$trustedRoot = if ($checkout) { $root } else { $PSScriptRoot }
$trust = Join-Path $trustedRoot 'crates/ui-lint/driver/Trust.ps1'
if ($checkout) {
    $gitDir=& git -C $root rev-parse --absolute-git-dir
    if (!$LASTEXITCODE) {
        $installed=Join-Path $gitDir 'lesportal-ui-trust'
        if (Test-Path -LiteralPath $installed) { $trust=Join-Path $installed 'Trust.ps1' }
    }
    & $trust -Root $root
}
& $trust -Root $trustedRoot -Tool $Sdk -Publisher:(!$checkout)
if ($checkout) {
    $current = & $Sdk verify-workspace $root
    if ($LASTEXITCODE -ne 0 -or [string]$current -cne 'lesportal-ui-lint-current-v1') {
        throw 'The SDK UI checker is out of date. Use the Release SDK built from this checkout.'
    }
    & $Sdk verify-artifact $root $Sdk
    if ($LASTEXITCODE -ne 0) { throw 'Missing or stale SDK build receipt.' }
    # A temporary manifest can be outside its original workspace.
    & $Sdk ui-check $root | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Workspace UI check failed.' }
} else {
    & $Sdk verify-kit $proof.inputs $identity.rulesSha256 $identity.foundationSha256
    if ($LASTEXITCODE -ne 0) { throw 'Extract a complete SDK with matching UI rules and components.' }
}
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

# The standalone SDK never publishes locally. The checkout's ordinary ZIPs
# are eligible only for the legacy inbox, never for the signed daily build.
$publisher = Join-Path $PSScriptRoot 'publish-local-plugin.py'
if (!$checkout -or $DevVersion -or ![IO.File]::Exists($publisher)) { return }
$manifestFile = Get-Item -LiteralPath $Manifest
$crate = $manifestFile.Directory.Parent
if ($manifestFile.Name -ine 'manifest.json' -or $manifestFile.Directory.Name -ine 'package' -or
    $crate.Parent.FullName -ine (Join-Path $root 'plugins') -or $crate.Name -ieq 'screenshot') { return }
$version = (Get-Content -LiteralPath $manifestFile.FullName -Encoding UTF8 -Raw | ConvertFrom-Json).version
$releaseDirectory = Join-Path $root ("target\{0}-releases\{1}" -f $crate.Name, $version)
$core, $metadata = $version -split '\+', 2
if ($parent -ieq $releaseDirectory -and !$core.Contains('-') -and ($metadata -split '[.-]') -inotcontains 'dev') {
    & python -X utf8 $publisher --packaged $destination | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Local Release publication failed. Retry with: python -X utf8 `"$publisher`" --packaged `"$destination`"" }
}
