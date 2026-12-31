# Endorse only the exact GitHub-hosted candidate matching the reviewed local checkout.
# No executable, build script, or verification tool from the ZIP is ever run here.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][ValidateScript({ $_ -cmatch '\A[0-9a-f]{40}\z' })][string]$Commit
)
$ErrorActionPreference='Stop'
$env:GH_HOST='github.com'
$env:GH_PROMPT_DISABLED='1'
$env:GH_NO_UPDATE_NOTIFIER='1'
$env:GIT_TERMINAL_PROMPT='0'
$env:GIT_NO_REPLACE_OBJECTS='1'
$repo='LesilyMaple/LesPortal'
$root=Split-Path -Parent $PSScriptRoot
$stage=(Get-Item -LiteralPath $Directory -Force).FullName
$zip=(Get-Item -LiteralPath $Archive -Force).FullName

function Assert-CleanTree([string]$expected) {
    $head=& git.exe -C $root rev-parse --verify 'HEAD^{tree}'
    if ($LASTEXITCODE -or $head -cne $expected) { throw 'Cloud commit differs from the local release tree' }
    $changes=& git.exe -C $root status --porcelain=v1 --untracked-files=all
    if ($LASTEXITCODE -or $changes) { throw 'Commit all release inputs before endorsing a build' }
}

# Use the independently installed authority, never a candidate-supplied verifier.
foreach ($name in 'GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE','GIT_COMMON_DIR') {
    if ([Environment]::GetEnvironmentVariable($name)) { throw "Unexpected Git override: $name" }
}
$gitDir=& git.exe -C $root rev-parse --absolute-git-dir
if ($LASTEXITCODE -or !$gitDir) { throw 'Cannot locate installed verifier' }
$base=Join-Path $gitDir 'lesportal-ui-trust'
$authority=Join-Path $base 'Trust.ps1'
$checker=Join-Path $base 'lesportal-ui-lint.exe'
. $authority -Root $root
& $authority -Root $root -Tool $checker -Publisher
$policy=[IO.File]::ReadAllLines((Join-Path $root 'crates/ui-lint/ui.policy'))
$issuer=$policy[4]
$policyHash=ConvertTo-LpHex $sha.ComputeHash($utf8.GetBytes(($policy[0..4] -join [char]10)+[char]10))

$tree=& gh.exe api --hostname github.com "repos/$repo/git/commits/$Commit" --jq .tree.sha
if ($LASTEXITCODE -or $tree -cnotmatch '\A[0-9a-f]{40}\z') { throw 'Cannot identify GitHub source tree' }
Assert-CleanTree $tree

# Keep the attested archive open without write or delete sharing until the
# inventory, original receipts, and file digests have been read from it.
$locked=[IO.File]::Open($zip,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
try {
    & gh.exe attestation verify $zip --hostname github.com --repo $repo `
        --signer-workflow "$repo/.github/workflows/cloud-build.yml" --source-digest $Commit `
        --source-ref refs/heads/main --deny-self-hosted-runners
    if ($LASTEXITCODE) { throw 'Missing matching GitHub-hosted build attestation' }

    # Re-read the locked archive using the same protected PE and package checks
    # as the downloader. Compare a fresh private extraction to every staged byte.
    $inventory=@'
import hashlib, json, re, stat, sys, tempfile, zipfile
from pathlib import Path

root, stage, archive, checker = map(Path, sys.argv[1:5])
commit, tree = sys.argv[5:]
sys.path.append(str(root / "scripts"))
from cloud_release import _unique, get_run, read_candidate
from official_plugins import digest
from release_build import receipt_path

def require(ok, text):
    if not ok:
        raise ValueError(text)

def plain(path, directory=False):
    info = path.lstat()
    require(not (info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)
            and (stat.S_ISDIR(info.st_mode) if directory else stat.S_ISREG(info.st_mode) and info.st_nlink == 1)
            and path.resolve(strict=True) == path, f"Unsafe file: {path}")

plain(archive)
require(archive.stat().st_size <= 512 * 1024 * 1024, "Candidate too large")
plain(stage, True)
proofs = stage / ".lesportal-ui"
plain(proofs, True)
with zipfile.ZipFile(archive) as bundle:
    for entry in bundle.infolist():
        require(entry.filename == entry.orig_filename and stat.S_IFMT(entry.external_attr >> 16)
                in (0, stat.S_IFREG), "Invalid ZIP entry")
    require(bundle.getinfo("metadata.json").file_size <= 1024, "Invalid metadata size")
    meta = json.loads(bundle.read("metadata.json").decode("ascii"), object_pairs_hook=_unique)
    require(type(meta["format"]) is int and meta["commit"] == commit and meta["tree"] == tree
            and re.fullmatch(r"[1-9][0-9]*", meta["run"]), "Invalid candidate metadata")
expected = get_run(int(meta["run"]), tree)
with tempfile.TemporaryDirectory() as tmp:
    fresh = Path(tmp)
    names = read_candidate(archive, fresh, expected, checker=checker)
    require({p.name for p in stage.iterdir()} == {name + ".exe" for name in names} | {proofs.name},
            "Unexpected staged executable")
    rows, records = [], set()
    for name in sorted(names):
        exe = stage / (name + ".exe")
        plain(exe)
        sha = digest(fresh / exe.name)
        require(sha == digest(exe), "Staged EXE differs from ZIP")
        record = receipt_path(sha)
        records.add(record.name)
        plain(stage / record)
        raw = (fresh / record).read_bytes()
        require((stage / record).read_bytes() == raw, "Staged receipt differs from ZIP")
        receipt = json.loads(raw.decode("ascii"), object_pairs_hook=_unique)
        require(set(receipt) == {
            "format", "runtime", "package", "bin", "sha256", "inputs", "policy",
            "compiler", "driver", "arguments", "key", "signature"
        }, "Invalid original receipt")
        for field in ("inputs", "policy", "compiler", "driver", "arguments", "key", "signature"):
            size = {"key": 144, "signature": 128}.get(field, 64)
            value = receipt[field]
            require(type(value) is str and len(value) == size and re.fullmatch("[0-9a-f]+", value), field)
        rows.append(dict(proof=receipt, original=hashlib.sha256(raw).hexdigest()))
    require({p.name for p in proofs.iterdir()} == records, "Unexpected staged receipt")
print(json.dumps(rows, separators=(",", ":")))
'@ | & python.exe -I -S -B -X utf8 - $root $stage $zip $checker $Commit $tree
    if ($LASTEXITCODE -or !$inventory) { throw 'Invalid candidate inventory' }
    $rows=$inventory | ConvertFrom-Json
} finally {
    $locked.Dispose()
}

# Authenticate the original batch as data. All receipts must be from one
# compiler installation and match this checkout before opening a signing key.
if ($rows.Count -lt 2) { throw 'Incomplete cloud batch' }
$first=$rows[0].proof
foreach ($row in $rows) {
    $proof=$row.proof
    if ($proof.key -ceq $issuer -or $proof.key -ceq $reviewer -or $proof.policy -cne $policyHash -or
        $proof.key -cne $first.key -or $proof.compiler -cne $first.compiler -or $proof.driver -cne $first.driver) {
        throw 'Invalid cloud builder, compiler, driver, or policy'
    }
    $data=(@('LesPortal.Build/4',$proof.package,$proof.bin,$proof.sha256,$proof.inputs,$proof.policy,
             $proof.compiler,$proof.driver,$proof.arguments,$proof.key,'UI018=pass','') -join [char]10)
    Assert-LpSignature $proof.key $data $proof.signature
    $claim="LesPortal.BuildEndorsement/1`n"+$data+$proof.signature+"`n"
    $row | Add-Member -NotePropertyName claim -NotePropertyValue $claim
}
Assert-CleanTree $tree
$key=[Security.Cryptography.CngKey]::Open('LesPortal.UI.Builder.v1',
    [Security.Cryptography.CngProvider]::MicrosoftSoftwareKeyStorageProvider,
    [Security.Cryptography.CngKeyOpenOptions]::Silent)
try {
    $public=ConvertTo-LpHex $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
    if ($public -cne $issuer) { throw 'This is not the approved release builder' }
    $signer=[Security.Cryptography.ECDsaCng]::new($key)
    try {
        foreach ($row in $rows) {
            $signature=ConvertTo-LpHex $signer.SignHash($sha.ComputeHash($utf8.GetBytes($row.claim)))
            Assert-LpSignature $issuer $row.claim $signature
            $row.proof | Add-Member -NotePropertyName publisherSignature -NotePropertyValue $signature
        }
    } finally { $signer.Dispose() }
} finally { $key.Dispose() }

foreach ($row in $rows) {
    $record=$row.proof | ConvertTo-Json -Compress
    $record | & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $authority -Root $root -Publisher -Receipt
    if ($LASTEXITCODE) { throw 'Final publisher verification failed' }
    $path=Join-Path $stage ('.lesportal-ui\'+$row.proof.sha256+'.json')
    $stream=[IO.File]::Open($path,[IO.FileMode]::Open,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    try {
        if ((ConvertTo-LpHex $sha.ComputeHash($stream)) -cne $row.original) { throw 'Staged receipt changed' }
        $bytes=$utf8.GetBytes($record)
        $stream.Position=0
        $stream.Write($bytes,0,$bytes.Length)
        $stream.SetLength($bytes.Length)
        $stream.Position=0
        if ((ConvertTo-LpHex $sha.ComputeHash($stream)) -cne (ConvertTo-LpHex $sha.ComputeHash($bytes))) {
            throw 'Unable to confirm the endorsed receipt'
        }
    } finally { $stream.Dispose() }
}
Write-Output "Verified and endorsed $($rows.Count) cloud build receipts."
