# Run from a Windows x64 developer shell. Never enable private compiler APIs
# for Cargo or for any of the binaries being audited.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
Push-Location $root
$previous = $env:RUSTC_BOOTSTRAP
try {
    $template = !(Test-Path -LiteralPath (Join-Path $root 'crates/host/Cargo.toml'))
    $verifier=Join-Path $PSScriptRoot 'Trust.ps1'
    if (!$template -and (Test-Path -LiteralPath (Join-Path $root '.git'))) {
        $gitDir=& git -C $root rev-parse --absolute-git-dir
        if ($LASTEXITCODE) { throw 'UI019 cannot locate the independent verifier' }
        $installed=Join-Path $gitDir 'lesportal-ui-trust'
        if (Test-Path -LiteralPath (Join-Path $installed 'ui.policy')) {
            $verifier=Join-Path $installed 'Trust.ps1'
        }
    }
    & $verifier -Root $root -Template:$template -Provision
    $release = & rustc --version
    if ($LASTEXITCODE -ne 0 -or $release -ne 'rustc 1.100.1 (20ddd0171 2026-11-25)') {
        throw 'Install the LesPortal toolchain (rustup toolchain install 1.100.1 --profile minimal).'
    }
    $env:UI_SYSROOT = & rustc --print sysroot
    if (-not (Test-Path -Path "$env:UI_SYSROOT\lib\rustlib\x86_64-pc-windows-msvc\lib\rustc_driver-*.dll.lib")) {
        throw 'Run rustup component add --toolchain 1.100.1 rustc-dev llvm-tools'
    }
    $env:RUSTC_BOOTSTRAP = 'lesportal_ui_compiler'
    & rustc --edition=2024 -Copt-level=2 --crate-name lesportal_ui_compiler crates/ui-lint/driver/compiler.rs -o .cargo/lesportal-ui-compiler.exe
    if ($LASTEXITCODE -ne 0) { throw 'UI compiler build failed' }
    $env:RUSTC_BOOTSTRAP = $previous
    $env:UI_COMPILER_SHA256 = (Get-FileHash -LiteralPath .cargo/lesportal-ui-compiler.exe -Algorithm SHA256).Hash.ToLowerInvariant()
    & rustc --edition=2024 -Copt-level=2 crates/ui-lint/driver/launcher.rs -o .cargo/lesportal-ui-driver.exe
    if ($LASTEXITCODE -ne 0) { throw 'UI wrapper build failed' }
    # Seal this exact pair after the reviewed sources have been compiled.
    # The trust verifier can authenticate both files before executing either.
    & $verifier -Root $root -Template:$template
    $sha=[Security.Cryptography.SHA256]::Create()
    function ConvertTo-DriverHex([byte[]]$v) { [BitConverter]::ToString($v).Replace('-','').ToLowerInvariant() }
    $policy=[IO.File]::ReadAllLines((Join-Path $root 'crates/ui-lint/ui.policy'))
    $body=($policy[0..4] -join [char]10)+[char]10
    $id=ConvertTo-DriverHex $sha.ComputeHash([Text.Encoding]::ASCII.GetBytes($body))
    $launcher=(Get-FileHash -LiteralPath .cargo/lesportal-ui-driver.exe -Algorithm SHA256).Hash.ToLowerInvariant()
    $key=[Security.Cryptography.CngKey]::Open('LesPortal.UI.Builder.v1')
    try {
        $pub=ConvertTo-DriverHex $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
        $claim=@('LesPortal.Tools/1',$id,$env:UI_COMPILER_SHA256,$launcher,$pub,'') -join [char]10
        $signer=[Security.Cryptography.ECDsaCng]::new($key)
        try { $sig=ConvertTo-DriverHex $signer.SignHash($sha.ComputeHash([Text.Encoding]::ASCII.GetBytes($claim))) }
        finally { $signer.Dispose() }
    } finally { $key.Dispose() }
    [IO.File]::WriteAllText((Join-Path $root '.cargo/lesportal-ui-tools.txt'),$claim+$sig+[char]10,[Text.Encoding]::ASCII)
    & $verifier -Root $root -Template:$template -CheckDriver
    & .\.cargo\lesportal-ui-driver.exe --verify-installation
    if ($LASTEXITCODE -ne 0) { throw 'UI wrapper verification failed' }
} finally {
    $env:RUSTC_BOOTSTRAP = $previous
    Remove-Item Env:UI_SYSROOT, Env:UI_COMPILER_SHA256 -ErrorAction SilentlyContinue
    Pop-Location
}
