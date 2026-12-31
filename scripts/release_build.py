"""Build Windows release tools and check UI sources before packaging."""
from functools import cache
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import struct
import subprocess
import tarfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc"
CARGO = ROOT / "target/m4-build/cargo"
BIN = CARGO / TARGET / "release"
_cloud_bin = None


def use_cloud_binaries(directory):
    """Set only by cloud_release after provenance and publisher verification."""
    global _cloud_bin
    if _cloud_bin is not None:
        raise RuntimeError("Cloud build already selected")
    _cloud_bin = directory.resolve(strict=True)


def cloud_binaries():
    return _cloud_bin

# Cargo gives the stock and Fast backends the same Rust library names.
# Check the packages behind those libraries, including fresh (cached) builds.
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
GPUI_LIBS = {
    "gpui_kit": ("gpui-kit", "1.0.0"),
    "gpui": ("gpui-fast", "0.1.24"),
    "gpui_platform": ("gpui-fast-platform", "0.1.24"),
    "gpui_platform_windows": ("gpui-fast-windows", "0.1.24"),
    "gpui_renderer_d3d11": ("gpui-fast-d3d11", "0.1.24"),
}


def _gpui_sources(packages, env):
    """Bind Cargo.lock to the reviewed UI013 registry and the actual crates.io cache."""
    registry = json.loads((ROOT / "crates/ui-lint/src/registry.json").read_text(encoding="utf-8"))
    approved = {(name, version): digest for name, version, digest, _ in registry}
    base = Path(env.get("CARGO_HOME", Path.home() / ".cargo")) / "registry"
    sources = {}
    for lib, (name, version) in GPUI_LIBS.items():
        locked = [(p["version"], p.get("source"), p.get("checksum"))
                  for p in packages if p["name"] == name]
        digest = approved.get((name, version))
        if not digest or locked != [(version, CRATES_IO, digest)]:
            raise ValueError(f"UI013 GPUI 依赖与审核版本或来源不符 · {name}")
        package = f"{name}-{version}"
        for index in ("index.crates.io-1949cf8c6b5b557f", "github.com-1ecc6299db9ec823"):
            source = base / "src" / index / package
            if not source.is_dir():
                continue
            archive = base / "cache" / index / f"{package}.crate"
            data = archive.read_bytes()
            if hashlib.sha256(data).hexdigest() != digest:
                raise ValueError(f"UI013 GPUI 原始源码包校验失败 · {archive}")
            # Compare in memory. Never extract to, patch, or redirect Cargo's sources.
            with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as crate:
                files = {entry.name.removeprefix(package + "/"): crate.extractfile(entry).read()
                         for entry in crate if entry.isfile()}
            sources.setdefault(lib, {})[source] = files
        if lib not in sources:
            raise ValueError(f"UI013 缺少 GPUI 离线源码，请先 cargo fetch --locked · {package}")
    return sources


def _verify_gpui(source, files):
    # Cargo does not re-check an already unpacked registry tree on every build.
    if source.resolve(strict=True) != source:
        raise ValueError(f"UI013 GPUI 源码目录被重定向 · {source}")
    pending = [source]
    seen = set()
    while pending:
        directory = pending.pop()
        for path in directory.iterdir():
            info = path.lstat()
            name = path.relative_to(source).as_posix()
            if info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError(f"UI013 GPUI 源码路径被重定向 · {path}")
            if stat.S_ISDIR(info.st_mode) and any(f.startswith(name + "/") for f in files):
                pending.append(path)
                continue
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                raise ValueError(f"UI013 GPUI 源码文件无效 · {path}")
            if name == ".cargo-ok":  # Cargo's own extraction marker.
                continue
            if name not in files or info.st_size != len(files[name]) or path.read_bytes() != files[name]:
                raise ValueError(f"UI013 GPUI 源码与审核版本不符 · {path}")
            seen.add(name)
    if seen != files.keys():
        raise ValueError(f"UI013 GPUI 源码不完整 · {source}")


def _build_gpui(command, env, packages, executable):
    sources = _gpui_sources(packages, env)
    for candidates in sources.values():
        for source, files in candidates.items():
            _verify_gpui(source, files)
    result = subprocess.run([*command, "--message-format=json-render-diagnostics"],
                            cwd=ROOT, env=env, stdout=subprocess.PIPE, check=True)
    artifacts = [msg for msg in map(json.loads, result.stdout.splitlines())
                 if msg.get("reason") == "compiler-artifact"]
    binaries = [a for a in artifacts if a["target"]["kind"] == ["bin"]
                and a["target"]["name"] == executable.stem]
    if len(binaries) != 1 or Path(binaries[0]["executable"]) != executable:
        raise ValueError(f"UI013 无法确认本次 GPUI 构建的程序 · {executable}")
    for lib, (name, version) in GPUI_LIBS.items():
        matches = [a for a in artifacts if a["target"]["name"] == lib]
        if len(matches) != 1 or matches[0]["package_id"] != f"{CRATES_IO}#{name}@{version}":
            raise ValueError(f"UI013 GPUI 后端缺失、重复或来源不符 · {name}")
        artifact = matches[0]
        manifest = Path(artifact["manifest_path"])
        source = manifest.parent
        files = sources[lib].get(source)
        if not files or manifest != source / "Cargo.toml":
            raise ValueError(f"UI013 GPUI 清单与审核来源不符 · {manifest}")
        _verify_gpui(source, files)
        expected = tomllib.loads(files["Cargo.toml"].decode("utf-8"))["lib"]
        if (artifact["target"]["kind"] != ["lib"]
                or Path(artifact["target"]["src_path"]) != source / expected["path"]):
            raise ValueError(f"UI013 GPUI 编译入口与审核来源不符 · {name}")
        features = set(artifact["features"])
        if lib == "gpui_kit" and ("gpui-fast" not in features or "gpui-pre" in features):
            raise ValueError("UI013 GPUI Kit 必须只启用 Fast 后端。")
        if lib == "gpui_platform_windows" and (not {"d3d11", "windows-manifest"} <= features
                                               or "windows-manifest-provided-by-host" in features):
            raise ValueError("UI013 GPUI Fast 缺少 D3D11 渲染器或 Windows 清单。")


def _authority() -> Path:
    # A locally installed, previously reviewed verifier takes priority over
    # the candidate. A source archive uses the verifier from its trusted kit.
    meta = subprocess.run(["git", "rev-parse", "--absolute-git-dir"], cwd=ROOT,
                          capture_output=True, text=True)
    if not meta.returncode:
        trusted = Path(meta.stdout.strip()) / "lesportal-ui-trust"
        if trusted.is_dir():
            return trusted / "Trust.ps1"
    return ROOT / "crates/ui-lint/driver/Trust.ps1"


def _verify_policy(*, receipt: bytes | None = None, publisher=False):
    mode = ["-Receipt"] if receipt is not None else []
    if publisher:
        mode.append("-Publisher")
    subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                    "-File", _authority(), "-Root", ROOT, *mode], cwd=ROOT, input=receipt, check=True)


def ensure_driver():
    # Only prepare tools in the local build path. Never run scripts from a
    # prebuilt archive, a Git index, or a plugin provided to the packager.
    _verify_policy()
    if os.environ.get("RUSTC_WORKSPACE_WRAPPER"):
        raise RuntimeError("UI019 use the approved workspace wrapper in .cargo/config.toml")
    verify = ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
              "-File", _authority(), "-Root", ROOT, "-CheckDriver"]
    if subprocess.run(verify, cwd=ROOT, capture_output=True).returncode:
        subprocess.run(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass",
                        "-File", ROOT / "crates/ui-lint/driver/Prepare.ps1"], cwd=ROOT, check=True)
        subprocess.run(verify, cwd=ROOT, check=True)


def build_release(package: str, target_dir: Path, *, public=False, also=()) -> Path:
    if _cloud_bin is not None:
        if also or public != (package in ("lesportal-host", "lesportal-translation")):
            raise ValueError(f"Unsupported cloud build request for {package}")
        binary = _cloud_bin / f"{package}.exe"
        verify_artifact(binary, package, checker=_authority().parent / "lesportal-ui-lint.exe", publisher=True)
        return binary
    ensure_driver()
    env = os.environ.copy()
    flags = env.get("CARGO_ENCODED_RUSTFLAGS") or "\x1f".join(env.get("RUSTFLAGS", "").split())
    remap = [
        (Path.home(), "profile"), (env.get("CARGO_HOME", Path.home() / ".cargo"), "cargo"),
        (env.get("RUSTUP_HOME", Path.home() / ".rustup"), "rustup"), (ROOT, "workspace"),
    ]
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(
        ([flags] if flags else []) + [f"--remap-path-prefix={path}={name}" for path, name in remap]
        + ["-Clink-arg=/PDBALTPATH:%_PDB%"]
    )
    features = ["--features", "public-release"] if public else []
    packages = [arg for name in (package, *also) for arg in ("-p", name)]
    command = ["cargo", "build", "--release", "--locked", "--offline", "--target", TARGET,
               "--target-dir", target_dir, *packages, *features]
    locked = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))["package"]
    windows = {p["name"] for p in locked if "source" not in p
               and any(dep.split()[0] == "gpui-kit" for dep in p.get("dependencies", []))}
    executable = target_dir / TARGET / "release" / f"{package}.exe"
    if (windows | {"lesportal-host"}).intersection((package, *also)):
        if also:
            raise ValueError("请单独构建 GPUI 程序，以核对该程序使用的后端。")
        _build_gpui(command, env, locked, executable)
    else:
        subprocess.run(command, cwd=ROOT, env=env, check=True)
    return executable


@cache
def build_signing_tools():
    if _cloud_bin is not None:
        # Never replace or download the publisher's own tools.
        if not (BIN / "lesportal-catalog-signer.exe").is_file():
            raise ValueError("Missing local catalog signer")
        check_ui()
        return
    # One Cargo invocation per process, including first-time release.py bootstrap.
    build_release("lesportal-ui-lint", CARGO, also=("lesportal-catalog-signer",))


def _current_checker(executable: Path) -> bool:
    # Early releases shared the SDK version number. A recent timestamp or the
    # presence of ui-check alone cannot establish which rules were compiled.
    if not executable.is_file():
        return False
    try:
        # Authenticate a reused verifier as data before executing it.
        identity = subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy",
                                   "Bypass", "-File", _authority(), "-Root", ROOT, "-Tool", executable],
                                  cwd=ROOT, capture_output=True)
        if identity.returncode:
            return False
        probe = subprocess.run([executable, "verify-workspace", ROOT], cwd=ROOT, capture_output=True)
    except OSError:
        return False
    return probe.returncode == 0 and probe.stdout.strip() == b"lesportal-ui-lint-current-v1"


def _checker(binary: Path):
    directories = (binary, BIN, ROOT / "target" / TARGET / "release", ROOT / "target/release",
                   ROOT / "target/sdk-build" / TARGET / "release")
    authority = _authority().parent
    if authority.name == "lesportal-ui-trust":
        directories = (authority, *directories)
    for tool, mode in (("lesportal-ui-lint.exe", "workspace"), ("lesportal-sdk.exe", "ui-check")):
        for directory in dict.fromkeys(directories):
            executable = directory / tool
            if _current_checker(executable):
                # Fall back only for absent or obsolete tools. A failed check
                # from a matching tool must stop the release immediately.
                return executable, mode
    raise RuntimeError("没有与当前 UI 规则匹配的检查器，请更新 Release 版 lesportal-ui-lint 或 lesportal-sdk。")


def receipt_path(sha256: str) -> Path:
    return Path(".lesportal-ui") / f"{sha256}.json"


def _read_only_stamp(stream, section: bytes, expected: bytes) -> bool:
    """Read only PE headers and a single read-only section, never an overlay."""
    stream.seek(0)
    dos = stream.read(64)
    if len(dos) != 64 or dos[:2] != b"MZ":
        return False
    pe, = struct.unpack_from("<I", dos, 60)
    if pe < len(dos):
        return False
    stream.seek(pe)
    header = stream.read(24)
    if len(header) != 24 or header[:4] != b"PE\0\0":
        return False
    machine, count, optional = struct.unpack_from("<HH12xH", header, 4)
    if machine != 0x8664 or not 1 <= count <= 96 or optional < 2 or stream.read(2) != b"\x0b\x02":
        return False
    stream.seek(pe + 24 + optional)
    sections = stream.read(count * 40)
    if len(sections) != count * 40:
        return False
    stamps = [entry for entry in struct.iter_unpack("<8sIIII12xI", sections) if entry[0] == section]
    if len(stamps) != 1:
        return False
    _, virtual, _, size, offset, flags = stamps[0]
    # Keep the virtual size and initialized/read-only bits in sync with
    # the Rust PE verifier. Only raw file-alignment padding may follow.
    if (flags & 0xe0000040 != 0x40000040 or offset < stream.tell()
            or virtual != len(expected) or not virtual <= size <= 65536):
        return False
    stream.seek(offset)
    data = stream.read(size)
    return len(data) == size and data.rstrip(b"\0") == expected


def check_receipt(data: bytes, package: str, sha256: str, stream, *, publisher=False):
    # First-party release binaries use the package name as their bin target.
    # Independent plugin bin names are checked by the SDK against their own project.
    if len(data) > 4096:
        raise ValueError(f"{package} 的 UI 编译回执过大。")
    receipt = json.loads(data)
    if (not isinstance(receipt, dict) or type(receipt.get("format")) is not int
            or receipt["format"] != 4 or receipt.get("package") != package or receipt.get("bin") != package
            or receipt.get("sha256") != sha256 or not isinstance(receipt.get("inputs"), str)
            or receipt.get("runtime") != "UI018=pass"
            or any(not isinstance(receipt.get(field), str) or not re.fullmatch("[0-9a-f]{64}", receipt[field])
                   for field in ("inputs", "policy", "compiler", "driver", "arguments"))):
        raise ValueError(f"{package} 的 UI 编译回执与程序不匹配，请重新构建。")
    _verify_policy(receipt=data, publisher=publisher)
    stamp = f"LesPortal.UI/2\n{package}\n{package}\n{receipt['inputs']}\n".encode()
    if not _read_only_stamp(stream, b".lpui\0\0\0", stamp):
        raise ValueError(f"{package} 的只读 .lpui 节与编译回执不匹配，请重新构建。")


def verify_artifact(executable: Path, package: str, *, checker: Path | None = None, publisher=False):
    """Bind a build to the intended package as well as this checkout's source inputs."""
    executable = executable.resolve(strict=True)
    _verify_policy()
    with executable.open("rb") as stream:
        sha256 = hashlib.file_digest(stream, "sha256").hexdigest()
        with (executable.parent / receipt_path(sha256)).open("rb") as receipt:
            check_receipt(receipt.read(4097), package, sha256, stream, publisher=publisher)
    if checker is None:
        checker, _ = _checker(executable.parent)
    elif not _current_checker(checker):
        raise RuntimeError(f"UI020 无法核对用于验证产物的程序 {checker}")
    subprocess.run([checker, "verify-artifact", ROOT, executable], cwd=ROOT, check=True)


def check_sdk_ui(sdk: Path, source: Path = ROOT, *, publisher=False):
    """Require the particular SDK that is about to process a manifest or ship."""
    sdk = sdk.resolve()
    verify_artifact(sdk, "lesportal-sdk", checker=sdk, publisher=publisher)
    subprocess.run([sdk, "ui-check", source.resolve()], cwd=ROOT, check=True)


def check_ui(binary: Path = BIN):
    """Read this checkout even if packaging reuses signed ZIPs or prebuilt executables.

    Never start Cargo here. A resumed release can run while the desktop Host is live.
    """
    _verify_policy()
    executable, mode = _checker(binary)
    subprocess.run([executable, mode, ROOT], cwd=ROOT, check=True)


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description="核对桌面同步所用的 Host 及其 UI 编译回执")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--verify-host", type=Path)
    mode.add_argument("--prepare-ui", action="store_true")
    args = parser.parse_args()
    if args.prepare_ui:
        ensure_driver()
    else:
        host = args.verify_host.resolve(strict=True)
        check_ui(host.parent)
        verify_artifact(host, "lesportal-host")
