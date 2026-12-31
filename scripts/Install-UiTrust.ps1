# Run only from a reviewed checkout. Install the policy verifier and the exact
# Release checker outside the mutable working tree. Never sign a policy here.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Checker)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$checkerPath=(Get-Item -LiteralPath $Checker).FullName
$driver=Join-Path $root 'crates/ui-lint/driver'
$dir = & git -C $root rev-parse --absolute-git-dir
if ($LASTEXITCODE) { throw 'Not a checkout' }
$base=Join-Path $dir 'lesportal-ui-trust'
$hooks=Join-Path $base 'hooks'
$current=& git -C $root config --get core.hooksPath
$common=& git -C $root rev-parse --path-format=absolute --git-common-dir
if ($LASTEXITCODE) { throw 'Cannot determine the shared Git directory' }
$linked=$common -ne $dir
if ($linked) {
    # The installed hook locates the verifier via --absolute-git-dir. Keep that
    # hook and its authority intact; this checkout gets a separate verifier.
    $shared=Join-Path $common 'lesportal-ui-trust'
    if ($current -ne (Join-Path $shared 'hooks') -or
        (Get-FileHash -LiteralPath (Join-Path $current 'pre-commit')).Hash -ne
        (Get-FileHash -LiteralPath (Join-Path $root '.githooks/pre-commit')).Hash) {
        throw 'Install the matching trusted hook in the primary checkout first.'
    }
    if ((Get-FileHash -LiteralPath (Join-Path $shared 'reviewer.pub')).Hash -ne
        (Get-FileHash -LiteralPath (Join-Path $driver 'reviewer.pub')).Hash) {
        throw 'UI019 conflicting review authority in linked checkout'
    }
    & (Join-Path $shared 'Trust.ps1') -Root $root -CheckDriver
} elseif ($current -and $current -notin @('.githooks',$hooks)) {
    throw 'A different hooks directory is already active.'
}
foreach ($name in 'Trust.ps1','reviewer.pub') {
    $from=Join-Path $driver $name
    $to=Join-Path $base $name
    if ($name -eq 'reviewer.pub' -and (Test-Path -LiteralPath $to) -and
        (Get-FileHash -LiteralPath $to).Hash -ne (Get-FileHash -LiteralPath $from).Hash) {
        throw 'UI019 changing the local review authority requires independent verification'
    }
}
# Never let an incoming script choose its own trust root on an upgrade.
# The initial install (including migration from the first, unversioned kit)
# must be run from a checkout already inspected by the maintainer.
$verifier=Join-Path $driver 'Trust.ps1'
if (Test-Path -LiteralPath (Join-Path $base 'ui.policy')) {
    $verifier=Join-Path $base 'Trust.ps1'
} elseif ($current -eq $hooks -and !(Test-Path -LiteralPath (Join-Path $base 'reviewer.pub'))) {
    throw 'UI019 missing installed review authority'
}
& $verifier -Root $root -CheckDriver
& $verifier -Root $root -Tool $checkerPath
& $checkerPath workspace $root
if ($LASTEXITCODE) { throw 'UI checker does not match this policy' }
[void][IO.Directory]::CreateDirectory($hooks)
Copy-Item -LiteralPath (Join-Path $driver 'reviewer.pub'),(Join-Path $driver 'Trust.ps1') -Destination $base
$hash=(Get-FileHash -LiteralPath $checkerPath -Algorithm SHA256).Hash.ToLowerInvariant()
$proofs=Join-Path $base '.lesportal-ui'
[void][IO.Directory]::CreateDirectory($proofs)
Copy-Item -LiteralPath (Join-Path (Split-Path -Parent $checkerPath) ".lesportal-ui\$hash.json") -Destination $proofs
Copy-Item -LiteralPath (Join-Path $root 'crates/ui-lint/ui.policy') -Destination $base
Copy-Item -LiteralPath $checkerPath -Destination (Join-Path $base 'lesportal-ui-lint.exe')
Copy-Item -LiteralPath (Join-Path $root '.githooks/pre-commit') -Destination $hooks
if (!$linked) {
    & git -C $root config --local core.hooksPath $hooks
    if ($LASTEXITCODE) { throw 'Could not activate UI gate' }
}
