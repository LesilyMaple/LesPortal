# A verifier from an already trusted checkout can inspect a candidate without
# executing its code. Templates include only the engine and optionally the UI.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Root,
    [switch]$Template,
    [switch]$Describe,
    [switch]$Receipt,
    [string]$Tool,
    [switch]$Publisher,
    [switch]$Watch,
    [switch]$CheckDriver,
    [switch]$Provision
)
$ErrorActionPreference = 'Stop'
$Root = (Get-Item -LiteralPath $Root).FullName
$utf8 = [Text.UTF8Encoding]::new($false,$true)
$sha = [Security.Cryptography.SHA256]::Create()
function ConvertTo-LpHex([byte[]]$bytes) {
    [BitConverter]::ToString($bytes).Replace('-','').ToLowerInvariant()
}
function ConvertFrom-LpHex([string]$text,[int]$length) {
    if ($text.Length -ne 2*$length -or $text -cnotmatch '\A[0-9a-f]+\z') { throw 'UI019 invalid key or signature' }
    $bytes = [byte[]]::new($length)
    for ($i=0; $i -lt $length; ++$i) { $bytes[$i]=[Convert]::ToByte($text.Substring(2*$i,2),16) }
    return ,$bytes
}
function Assert-LpSignature([string]$key,[string]$data,[string]$signature) {
    $pub = [Security.Cryptography.CngKey]::Import((ConvertFrom-LpHex $key 72),[Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
    try {
        $ecdsa = [Security.Cryptography.ECDsaCng]::new($pub)
        try {
            if (!$ecdsa.VerifyHash($sha.ComputeHash($utf8.GetBytes($data)),(ConvertFrom-LpHex $signature 64))) {
                throw 'UI019/UI020 invalid signature'
            }
        } finally { $ecdsa.Dispose() }
    } finally { $pub.Dispose() }
}
function Get-LpFile([string]$name) {
    $path = $Root
    foreach ($segment in $name.Split('/')) {
        $path = Join-Path $path $segment
        $item = Get-Item -LiteralPath $path -Force
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "UI019 reparse point: $name" }
    }
    return $item
}
function Get-LpGroup([string[]]$paths) {
    $pending = [Collections.Generic.Stack[string]]::new()
    foreach ($name in $paths) {
        if ($Watch) { [Console]::WriteLine("cargo:rerun-if-changed=../../$name") }
        $pending.Push($name)
    }
    $lines = [Collections.Generic.List[string]]::new()
    while ($pending.Count) {
        $name=$pending.Pop()
        $file=Get-LpFile $name
        if ($file.PSIsContainer) {
            foreach ($child in [IO.Directory]::EnumerateFileSystemEntries($file.FullName)) {
                $pending.Push("$name/"+[IO.Path]::GetFileName($child))
            }
        } else {
            $s = $utf8.GetString([IO.File]::ReadAllBytes($file.FullName)).Replace("`r`n","`n")
            $lines.Add($name + ' ' + (ConvertTo-LpHex $sha.ComputeHash($utf8.GetBytes($s))))
        }
    }
    $lines.Sort([StringComparer]::Ordinal)
    return ConvertTo-LpHex $sha.ComputeHash($utf8.GetBytes([string]::Join([char]10,$lines)))
}

$builder='LesPortal.UI.Builder.v1'
$reviewer=[IO.File]::ReadAllText((Join-Path $PSScriptRoot 'reviewer.pub')).Trim()
$policyPath='crates/ui-lint/ui.policy'
if (!$Describe) {
    $p=[IO.File]::ReadAllLines((Get-LpFile $policyPath).FullName,$utf8)
    if ($p.Length -ne 6 -or $p[0] -cnotmatch '\ALesPortal\.Policy/2/[1-9][0-9]{0,17}\z') {throw 'UI019 missing reviewed policy'}
    $body=($p[0..4] -join [char]10)+[char]10
    Assert-LpSignature $reviewer $body $p[5]
    # A valid signature over an old policy may not downgrade the base checkout
    # or an independently installed copy. A template can only use its own kit.
    $floor = Join-Path $PSScriptRoot 'ui.policy'
    if (!(Test-Path -LiteralPath $floor)) { $floor = Join-Path $PSScriptRoot '../ui.policy' }
    if (!(Test-Path -LiteralPath $floor)) { throw 'UI019 missing trusted baseline' }
    $prior=[IO.File]::ReadAllLines($floor,$utf8)
    if ($prior.Length -ne 6 -or $prior[0] -cnotmatch '\ALesPortal\.Policy/2/[1-9][0-9]{0,17}\z') {throw 'UI019 invalid trusted baseline'}
    $priorBody=($prior[0..4] -join [char]10)+[char]10
    Assert-LpSignature $reviewer $priorBody $prior[5]
    if ($body -cne $priorBody -and [long]($p[0].Split('/')[2]) -le [long]($prior[0].Split('/')[2])) {
        throw 'UI019 rejected older or conflicting policy'
    }
}
if ($Receipt -or $Tool) {
    # Input comes from the release verifier, never invoke the program in an archive.
    if ($Tool) {
        $exe=Get-Item -LiteralPath $Tool
        $id=$exe.BaseName
        if ($id -cnotin @('lesportal-ui-lint','lesportal-sdk')) { throw 'UI020 unknown verifier' }
        $hash=(Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $source=Get-Item -LiteralPath (Join-Path $exe.DirectoryName ".lesportal-ui\$hash.json")
        if ($source.Length -gt 4096) { throw 'UI020 oversized verifier proof' }
        $proof=[IO.File]::ReadAllText($source.FullName) | ConvertFrom-Json
        if ($proof.package -cne $id -or $proof.bin -cne $id -or $proof.sha256 -cne $hash -or
            ($id -ceq 'lesportal-ui-lint' -and $proof.inputs -cne $proof.policy)) {
            throw 'UI020 unverified checker binary'
        }
    } else {
        $proof=[Console]::In.ReadToEnd() | ConvertFrom-Json
    }
    if ($proof -isnot [PSCustomObject] -or
        ($proof.format -isnot [int] -and $proof.format -isnot [long]) -or $proof.format -ne 4 -or
        $proof.runtime -isnot [string] -or $proof.runtime -cne 'UI018=pass') { throw 'UI020 invalid receipt version' }
    $fields=@('package','bin','sha256','inputs','policy','compiler','driver','arguments','key','signature')
    foreach ($name in $proof.PSObject.Properties.Name) {
        if ($name -cnotin $fields -and $name -cnotin 'format','runtime','publisherSignature') {
            throw 'UI020 unknown receipt field'
        }
    }
    foreach ($name in $fields) {
        $value = $proof.$name
        $pattern = if ($name -in 'package','bin') { '\A[a-zA-Z0-9_-]+\z' }
            elseif ($name -eq 'signature') { '\A[0-9a-f]{128}\z' }
            elseif ($name -eq 'key') { '\A[0-9a-f]{144}\z' }
            else { '\A[0-9a-f]{64}\z' }
        if ($value -isnot [string] -or $value -cnotmatch $pattern) { throw "UI020 malformed field $name" }
    }
    if ($proof.policy -cne (ConvertTo-LpHex $sha.ComputeHash($utf8.GetBytes($body)))) {
        throw 'UI020 untrusted build policy'
    }
    $data = (@('LesPortal.Build/4',$proof.package,$proof.bin,$proof.sha256,$proof.inputs,$proof.policy,
                $proof.compiler,$proof.driver,$proof.arguments,$proof.key,'UI018=pass','') -join [char]10)
    if ($null -ne $proof.PSObject.Properties['publisherSignature']) {
        # The publisher endorses just this signed receipt, never the builder key by itself.
        if ($proof.key -ceq $p[4] -or $proof.publisherSignature -isnot [string]) {
            throw 'UI020 invalid build endorsement'
        }
        $endorsement="LesPortal.BuildEndorsement/1`n"+$data+$proof.signature+"`n"
        Assert-LpSignature $p[4] $endorsement $proof.publisherSignature
    } elseif ($proof.key -cne $p[4]) {
        if ($Publisher) { throw 'UI020 untrusted build identity' }
        $key=[Security.Cryptography.CngKey]::Open($builder)
        try { $localKey=ConvertTo-LpHex $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob) }
        finally { $key.Dispose() }
        if ($proof.key -cne $localKey) { throw 'UI020 untrusted build identity' }
    }
    Assert-LpSignature $proof.key $data $proof.signature
    return
}
$engine = Get-LpGroup @('.cargo/config.toml','rust-toolchain.toml','crates/ui-lint/Cargo.toml',
    'crates/ui-lint/build.rs','crates/ui-lint/build','crates/ui-lint/driver','crates/ui-lint/src')
# Authenticate the inventory before using its paths in a base-branch job.
if (!$Describe -and $p[1] -cne $engine) { throw 'UI019 checker differs from the approved policy' }
$inventory = [IO.File]::ReadAllText((Get-LpFile 'crates/ui-lint/build/review.json').FullName,$utf8) | ConvertFrom-Json
$ui = if (!$Template -or (Test-Path -LiteralPath (Join-Path $Root 'crates/ui'))) {
    Get-LpGroup $inventory.ui
}
if (!$Template) { $release = Get-LpGroup $inventory.repository }
if ($Describe) {
    if ($Template) { throw 'Only a full source checkout can be reviewed' }
    $engine
    $ui
    $release
    return
}
if ($p[1] -cne $engine -or ($ui -and $p[2] -cne $ui) -or (!$Template -and $p[3] -cne $release)) {
    throw 'UI019 protected files differ from reviewed policy. Review separately, then rebuild.'
}
if ($CheckDriver -or $Provision) {
    foreach ($name in 'RUSTC_WRAPPER','CARGO_BUILD_RUSTC_WRAPPER','CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER',
            'RUSTC_BOOTSTRAP','CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER') {
        if ([Environment]::GetEnvironmentVariable($name)) { throw "UI019 unexpected override: $name" }
    }
    if ($Provision) {
        [void](Get-LpFile '.cargo')
        foreach ($name in 'lesportal-ui-compiler.exe','lesportal-ui-driver.exe','lesportal-ui-tools.txt') {
            if (Test-Path -LiteralPath (Join-Path $Root ".cargo/$name")) { [void](Get-LpFile ".cargo/$name") }
        }
    }
}
if ($CheckDriver) {
    $file=Get-LpFile '.cargo/lesportal-ui-tools.txt'
    if ($file.Length -gt 2048) {throw 'UI019 oversized driver receipt'}
    $tools=[IO.File]::ReadAllLines($file.FullName,$utf8)
    $compiler=(Get-FileHash -LiteralPath (Get-LpFile '.cargo/lesportal-ui-compiler.exe').FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $launcher=(Get-FileHash -LiteralPath (Get-LpFile '.cargo/lesportal-ui-driver.exe').FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $key=[Security.Cryptography.CngKey]::Open($builder)
    try { $pub=ConvertTo-LpHex $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob) }
    finally { $key.Dispose() }
    $hash=ConvertTo-LpHex $sha.ComputeHash($utf8.GetBytes($body))
    if ($tools.Length -ne 6 -or $tools[0] -cne 'LesPortal.Tools/1' -or $tools[1] -cne $hash -or
        $tools[2] -cne $compiler -or $tools[3] -cne $launcher -or $tools[4] -cne $pub) {
        throw 'UI019 stale or untrusted compiler installation'
    }
    Assert-LpSignature $pub (($tools[0..4] -join [char]10)+[char]10) $tools[5]
}
if ($Provision -and ![Security.Cryptography.CngKey]::Exists($builder)) {
    $options=[Security.Cryptography.CngKeyCreationParameters]::new()
    $options.ExportPolicy=[Security.Cryptography.CngExportPolicies]::None
    $options.KeyUsage=[Security.Cryptography.CngKeyUsages]::Signing
    $k=[Security.Cryptography.CngKey]::Create([Security.Cryptography.CngAlgorithm]::ECDsaP256,$builder,$options)
    $k.Dispose()
}
