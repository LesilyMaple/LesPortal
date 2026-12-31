# Maintainer tool. No build, hook, CI job or template invokes this script.
[CmdletBinding()]
param([string]$ApproveDigest)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$utf8=[Text.UTF8Encoding]::new($false)
function ConvertTo-ApprovalHex([byte[]]$value) {
    [BitConverter]::ToString($value).Replace('-','').ToLowerInvariant()
}
function Get-ApprovalPublicKey([string]$name) {
    $key=[Security.Cryptography.CngKey]::Open($name)
    try { ConvertTo-ApprovalHex $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob) }
    finally { $key.Dispose() }
}
$driver=Join-Path $root 'crates/ui-lint/driver'
$groups=@(& (Join-Path $driver 'Trust.ps1') -Root $root -Describe)
if ($groups.Count -ne 3) { throw 'Incomplete UI policy' }
$builder=Get-ApprovalPublicKey 'LesPortal.UI.Builder.v1'
$serial=1L
$policy=Join-Path $root 'crates/ui-lint/ui.policy'
if (Test-Path -LiteralPath $policy) {
    $header=[IO.File]::ReadAllLines($policy,$utf8)[0]
    if ($header -cmatch '^LesPortal\.Policy/2/([1-9][0-9]{0,17})$') { $serial=[long]$Matches[1]+1L }
}
$payload=(@("LesPortal.Policy/2/$serial") + $groups + @($builder,'')) -join [char]10
$digest=[Security.Cryptography.SHA256]::Create().ComputeHash($utf8.GetBytes($payload))
$expected=ConvertTo-ApprovalHex $digest
if (!$ApproveDigest) {
    Write-Output "Review the engine, components and release gates before approving. SHA256 $expected"
    return
}
if ($ApproveDigest -cne $expected) { throw 'Changes since review. Inspect the current diff.' }
$reviewer='LesPortal.UI.Review.v1'
$anchor=[IO.File]::ReadAllText((Join-Path $driver 'reviewer.pub')).Trim()
if ($builder -ceq $anchor -or (Get-ApprovalPublicKey $reviewer) -cne $anchor) { throw 'Wrong review authority' }
$key=[Security.Cryptography.CngKey]::Open($reviewer)
try {
    $signer=[Security.Cryptography.ECDsaCng]::new($key)
    try { $sig=ConvertTo-ApprovalHex $signer.SignHash($digest) }
    finally { $signer.Dispose() }
} finally { $key.Dispose() }
[IO.File]::WriteAllText((Join-Path $root 'crates/ui-lint/ui.policy'),$payload+$sig+[char]10,$utf8)
& (Join-Path $driver 'Trust.ps1') -Root $root
