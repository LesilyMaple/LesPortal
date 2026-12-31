[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('M1','M2','M3','M4')][string]$Milestone,
    [string]$OutputDirectory,
    [string]$PreinstallManifest,
    [switch]$Build,
    [switch]$IncludeUpgradeExample,
    [switch]$IncludeSdk,
    [switch]$IncludeRuntimeExamples
)

$ErrorActionPreference = 'Stop'
if (-not $PreinstallManifest) { $PreinstallManifest = Join-Path $PSScriptRoot 'portable-plugins.json' }
$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root 'target'
$cargoTarget = if ($Milestone -eq 'M1') { $target } else { Join-Path $target ($Milestone.ToLowerInvariant() + '-build\cargo') }
$release = Join-Path $cargoTarget 'x86_64-pc-windows-msvc\release'
$out = if ($OutputDirectory) {
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
} else { Join-Path $target ($Milestone.ToLowerInvariant() + '-packages') }
$out = [IO.Path]::GetFullPath($out)
$parent = [IO.Path]::GetDirectoryName($out)
if (-not $parent) { throw 'A volume root cannot be a release directory.' }
[void][IO.Directory]::CreateDirectory($parent)
$stage = Join-Path $parent ('.lesportal-release-' + [guid]::NewGuid().ToString('N'))
$validator = Join-Path $release 'lesportal-sdk.exe'
# Cargo discovers .cargo/config.toml from the invocation directory.
Push-Location $root
try {
    if ($Build -or !(Test-Path -LiteralPath $validator -PathType Leaf)) {
        & python -X utf8 (Join-Path $PSScriptRoot 'release_build.py') --prepare-ui
        if ($LASTEXITCODE) { throw 'UI019 could not verify the UI compiler.' }
    }
    if ($Build) {
        # Proc-macro/generated files as well as Cargo registry sources can otherwise
        # embed the publisher's absolute source locations in Release executables.
        $savedFlags = $env:CARGO_ENCODED_RUSTFLAGS
        $separator = [char]31
        $flags = @()
        if ($savedFlags) {
            $flags = @($savedFlags.Split($separator))
        } elseif ($env:RUSTFLAGS) {
            $flags = @($env:RUSTFLAGS -split '\s+' | Where-Object { $_ })
        }
        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
        $rustupDir = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
        $flags = @($flags) + @("--remap-path-prefix=$env:USERPROFILE=profile",
            "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$rustupDir=rustup",
            "--remap-path-prefix=$root=workspace", '-Clink-arg=/PDBALTPATH:%_PDB%')
        try {
            $env:CARGO_ENCODED_RUSTFLAGS = $flags -join $separator
            & cargo +1.100.1-x86_64-pc-windows-msvc build --manifest-path (Join-Path $root 'Cargo.toml') --workspace --release --locked --offline --target x86_64-pc-windows-msvc --target-dir $cargoTarget
            if ($LASTEXITCODE -ne 0) { throw 'Could not build the Windows release.' }
        } finally {
            $env:CARGO_ENCODED_RUSTFLAGS = $savedFlags
        }
    }
    if (-not (Test-Path -LiteralPath $validator -PathType Leaf)) {
        & cargo +1.100.1-x86_64-pc-windows-msvc build --manifest-path (Join-Path $root 'Cargo.toml') --release --locked --offline --target x86_64-pc-windows-msvc --target-dir $cargoTarget -p lesportal-sdk
        if ($LASTEXITCODE -ne 0) { throw 'Could not build the official plugin package validator.' }
    }
} finally { Pop-Location }
$validator = (Get-Item -LiteralPath $validator).FullName
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Add-Plugin([string]$Name, [string]$Directory, [string]$Manifest, [string]$Binary) {
    $payload = Join-Path $stage $Directory
    & $validator package (Join-Path $root $Manifest) (Join-Path $release $Binary) $payload
    if ($LASTEXITCODE -ne 0) { throw "Contract gate rejected $Name" }
    [IO.Compression.ZipFile]::CreateFromDirectory($payload, (Join-Path $stage "$Name.zip"))
}

function Require-Directory([string]$Path) {
    $item = Get-Item -LiteralPath $Path -Force
    if (-not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a regular directory: $Path"
    }
}

$pointerName = "LesPortal-$Milestone-latest.json"
[void][IO.Directory]::CreateDirectory($stage)
try {
    $hostExe = (Get-Item -LiteralPath (Join-Path $release 'lesportal-host.exe')).FullName
    & python -X utf8 (Join-Path $PSScriptRoot 'portable_host.py') $hostExe $PreinstallManifest (Join-Path $stage "LesPortal-$Milestone-win-x64.zip")
    if ($LASTEXITCODE -ne 0) { throw 'Could not prepare the portable Host archive.' }
    Add-Plugin "LesPortal-Example-$Milestone-win-x64" 'example' 'examples\process-plugin\package\manifest.json' 'lesportal-example.exe'
    if ($IncludeUpgradeExample) {
        Add-Plugin "LesPortal-Example-Upgrade-$Milestone-win-x64" 'example-upgrade' 'examples\process-plugin\package-upgrade\manifest.json' 'lesportal-example-upgrade.exe'
    }
    if ($IncludeSdk) {
        Add-Plugin "LesPortal-Action-$Milestone-win-x64" 'example-action' 'sdk\examples\action\package\manifest.json' 'lesportal-sdk-action.exe'
        Add-Plugin "LesPortal-Background-$Milestone-win-x64" 'example-background' 'sdk\examples\background\package\manifest.json' 'lesportal-sdk-background.exe'
        & python -X utf8 (Join-Path $PSScriptRoot 'package_sdk.py') --sdk $validator --output (Join-Path $stage "LesPortal-SDK-$Milestone-win-x64.zip")
        if ($LASTEXITCODE -ne 0) { throw 'Could not prepare the standalone SDK archive.' }
    }
    if ($IncludeRuntimeExamples) {
        foreach ($part in @('a','b','c')) {
            Add-Plugin ("LesPortal-Runtime-" + $part.ToUpperInvariant() + "-$Milestone-win-x64") "example-runtime-$part" "examples\process-plugin\package-runtime-$part\manifest.json" "lesportal-runtime-$part.exe"
        }
    }
    # The first build preserves the historical layout. Later builds publish a whole
    # generation and atomically switch the small pointer without touching earlier files.
    $published = $out
    if (-not (Test-Path -LiteralPath $out)) {
        $metadata = @{format='lesportal.portable-release/1';milestone=$Milestone;directory='.';hostLicense='LICENSE'} | ConvertTo-Json
        [IO.File]::WriteAllText((Join-Path $stage $pointerName), $metadata)
        [IO.Directory]::Move($stage,$out)
    } else {
        Require-Directory $out
        $pointer = Join-Path $out $pointerName
        $replacePointer = Test-Path -LiteralPath $pointer
        if ($replacePointer) {
            $item = Get-Item -LiteralPath $pointer -Force
            if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw "Unexpected release pointer: $pointer"
            }
            $registered = Get-Content -Raw -LiteralPath $pointer -Encoding UTF8 | ConvertFrom-Json
            if ($registered.format -ne 'lesportal.portable-release/1' -or $registered.milestone -ne $Milestone) {
                throw "An unrelated file already uses the release pointer name: $pointer"
            }
        }
        $versions = Join-Path $out 'LesPortal-releases'
        [void][IO.Directory]::CreateDirectory($versions)
        Require-Directory $versions
        $version = ([DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ') + '-' + [guid]::NewGuid().ToString('N'))
        $relative = "LesPortal-releases/$version"
        $published = Join-Path $versions $version
        $metadata = @{format='lesportal.portable-release/1';milestone=$Milestone;directory=$relative;hostLicense='LICENSE'} | ConvertTo-Json
        $pointerWork = [IO.Path]::Combine($out, ('.lesportal-pointer-' + [guid]::NewGuid().ToString('N')))
        [void][IO.Directory]::CreateDirectory($pointerWork)
        try {
            $next = Join-Path $pointerWork 'next.json'
            [IO.File]::WriteAllText($next, $metadata)
            [IO.Directory]::Move($stage, $published)
            if ($replacePointer) {
                [IO.File]::Replace($next,$pointer,(Join-Path $pointerWork 'previous.json'))
            } else {
                [IO.File]::Move($next,$pointer)
            }
        } finally {
            if ([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($pointerWork)) -eq $out -and
                [IO.Path]::GetFileName($pointerWork) -match '^\.lesportal-pointer-[a-f0-9]{32}$') {
                [IO.Directory]::Delete($pointerWork,$true)
            }
        }
    }
} finally {
    if (([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($stage)) -eq $parent) -and
        ([IO.Path]::GetFileName($stage) -match '^\.lesportal-release-[a-f0-9]{32}$') -and
        [IO.Directory]::Exists($stage)) {
        [IO.Directory]::Delete($stage,$true)
    }
}
Write-Output "Release directory: $published"
Write-Output "Current release pointer: $(Join-Path $out $pointerName)"
Get-ChildItem -LiteralPath $published -Filter '*.zip' -File | Get-FileHash -Algorithm SHA256 | Format-List Path,Hash
