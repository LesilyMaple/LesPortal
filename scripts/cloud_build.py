"""Build a Windows candidate on a disposable GitHub runner. No publisher credentials."""
import hashlib
import json
import os
import re
import subprocess
import zipfile

from official_plugins import discover
from release_build import BIN, CARGO, ROOT, build_release, check_ui, receipt_path, verify_artifact
from release_local import local_build


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def line_endings(request=None):
    """Match the signer's actual source bytes without uploading working copies.

    The reviewed receipt includes line endings. Map the tracked files in Git order
    with a single bit per file. Reject mixed line endings. Never rewrite the signer.
    """
    paths = git("ls-files", "-z").split(b"\0")[:-1]
    if request is not None:
        if not re.fullmatch("[0-9a-f]+", request) or int(request, 16).bit_length() > len(paths):
            raise ValueError("Invalid line ending map")
        flags = int(request, 16)
    mask = 0
    for i, raw in enumerate(paths):
        path = ROOT / raw.decode("utf-8")
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"Expected a regular source file: {path}")
        data = path.read_bytes()
        if raw == b"crates/host/catalog-key.bin" or b"\x00" in data or b"\n" not in data:
            continue
        normalized = data.replace(b"\r\n", b"\n")
        if request is None:
            if data != normalized:
                if normalized.replace(b"\n", b"\r\n") != data:
                    raise ValueError(f"Mixed line endings: {path}")
                mask |= 1 << i
        else:
            wanted = normalized.replace(b"\n", b"\r\n") if flags & (1 << i) else normalized
            if data != wanted:
                path.write_bytes(wanted)
    return format(mask, "x")


def packages(plugins):
    selected = discover(plugins) if plugins else {}
    return ["lesportal-host", "lesportal-sdk", *(cargo["name"] for _, cargo, _ in selected.values())]


def checkout_inputs(commit):
    """Compare the actual Windows build bytes independently of Git's EOL settings."""
    if git("rev-parse", "HEAD").decode().strip() != commit:
        raise ValueError("Checkout moved during build")
    staged = git("diff", "--cached", "--name-only", "-z", commit)
    extra = git("ls-files", "--others", "--exclude-standard", "-z")
    if staged or extra:
        raise ValueError(f"Unexpected index changes or untracked paths: {staged!r} {extra!r}")
    result = {}
    for raw in git("ls-files", "-z").split(b"\0")[:-1]:
        path = ROOT / raw.decode("utf-8")
        if not path.is_file() or path.resolve(strict=True) != path or path.is_symlink():
            raise ValueError(f"Missing or redirected source: {path}")
        result[raw] = hashlib.sha256(path.read_bytes()).digest()
    return result


def build():
    commit = os.environ["GITHUB_SHA"]
    if (os.environ.get("GITHUB_ACTIONS") != "true" or os.environ.get("GITHUB_REF") != "refs/heads/main"
            or git("rev-parse", "HEAD").decode().strip() != commit):
        raise ValueError("A clean main checkout from the requested run is required")
    if changes := git("status", "--porcelain", "--untracked-files=all"):
        raise ValueError(f"Unexpected changes before applying line endings: {changes!r}")
    if endings := os.environ.get("LP_ENDINGS"):
        line_endings(endings)
        if line_endings() != endings:
            raise ValueError("Checkout differs from the requested line ending map")
    before = checkout_inputs(commit)
    # A checkout may use a different EOL filter from the signing machine.
    # Show Git's view before compiling, then require byte-for-byte stability.
    if changes := git("status", "--porcelain"):
        print("Status after applying requested line endings:", changes, flush=True)
    names = os.environ["LP_PLUGINS"]
    plugins = [folder.name for folder, _, _ in discover([]).values()] if names == "all" else (
        names.split(",") if names else [])
    metadata = dict(format=1, commit=commit, run=os.environ["GITHUB_RUN_ID"],
                    attempt=os.environ["GITHUB_RUN_ATTEMPT"], tree=git("rev-parse", "HEAD^{tree}").decode().strip())
    checker = build_release("lesportal-ui-lint", CARGO)
    check_ui()
    with zipfile.ZipFile(ROOT / "target/windows-candidate.zip", "x", zipfile.ZIP_DEFLATED,
                         compresslevel=3) as archive:
        archive.writestr("metadata.json", json.dumps(metadata))
        for name in packages(plugins):
            print("Compiling", name, flush=True)
            exe = build_release(name, CARGO, public=name in ("lesportal-host", "lesportal-translation"))
            verify_artifact(exe, name, checker=checker)
            with exe.open("rb") as stream:
                proof = receipt_path(hashlib.file_digest(stream, "sha256").hexdigest())
            archive.write(exe, exe.name)
            archive.write(BIN / proof, proof.as_posix())
    after = checkout_inputs(commit)
    if before != after:
        paths = sorted(p for p in before.keys() | after.keys() if before.get(p) != after.get(p))
        raise ValueError(f"Build changed tracked inputs: {paths!r}")


if __name__ == "__main__":
    with local_build(manage_desktop=False):
        build()
