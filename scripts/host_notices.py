"""Stage the Windows Host's notices from reviewed crate materials and the active Rust toolchain."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib

from release_build import ROOT, TARGET


HOST = "lesportal-host"


def _output(*command):
    return subprocess.check_output(command, cwd=ROOT, encoding="utf-8").strip()


def _release_crates(crate):
    # Match the standalone Host build, including proc macros but excluding dev/build-only tools.
    tree = _output("cargo", "tree", "--locked", "--offline", "--color", "never", "-p", crate,
                   "--target", TARGET, "--edges", "normal", "--prefix", "none", "--format", "{p}")
    selected = set()
    for line in tree.splitlines():
        name, version, *_ = line.split()
        selected.add((name, version.removeprefix("v")))
    packages = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))["package"]
    locked = {}
    for package in packages:
        key = package["name"], package["version"]
        if key in selected:
            if key in locked:
                raise ValueError(f"Ambiguous dependency in Cargo.lock: {key}")
            locked[key] = package
    if not selected or selected.difference(locked):
        raise ValueError("Host dependency graph does not match Cargo.lock")
    return {key: pkg["checksum"] for key, pkg in locked.items() if "source" in pkg}


def _copy(root, relative, stage, checksum=None):
    path = (root / relative).resolve(strict=True)
    if not path.is_relative_to(root) or not path.is_file() or not path.stat().st_size:
        raise ValueError(f"Invalid notice material: {relative}")
    target = stage / relative
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(path, target)
    if checksum:
        with target.open("rb") as handle:
            if hashlib.file_digest(handle, "sha256").hexdigest() != checksum:
                raise ValueError(f"Source archive checksum mismatch: {relative}")


def _stage_crates(stage, source, crate):
    records = json.loads((source / "cargo-packages.json").read_text(encoding="utf-8-sig"))
    index = {(entry["name"], entry["version"]): entry for entry in records}
    if len(index) != len(records):
        raise ValueError("Duplicate entries in cargo-packages.json")
    selected = []
    for (name, version), checksum in sorted(_release_crates(crate).items()):
        package = f"{name}-{version}"
        entry = index.get((name, version))
        if not entry or entry["crateSha256"] != checksum or not entry["license"] or not entry["notices"]:
            raise ValueError(f"Missing or stale reviewed notices for {package}")
        needs_source = "MPL-2.0" in entry["license"]
        for notice in entry["notices"]:
            relative = Path(notice["file"])
            if relative.anchor or ".." in relative.parts or ":" in str(relative):
                raise ValueError(f"Invalid notice path: {relative}")
            if relative.is_relative_to("rust-standard-library/licenses"):
                # Some declarations refer to standard license texts supplied by rustc.
                needs_source = True
                if not (stage / relative).is_file():
                    raise ValueError(f"Missing Rust license text: {relative}")
            elif relative.is_relative_to(Path("licenses") / package):
                _copy(source, relative, stage)
            else:
                raise ValueError(f"Unexpected notice path for {package}: {relative}")
        if "sourceInArchive" in entry or needs_source:
            archive = f"source/{package}.crate"
            if entry.get("sourceInArchive") != archive:
                raise ValueError(f"Missing or invalid source location for {package}")
            _copy(source, archive, stage, checksum)
        selected.append({**entry, "usedBy": [crate]})
    (stage / "cargo-packages.json").write_text(
        json.dumps(selected, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return {p["name"] for p in selected}, len(selected)


def stage_notices(destination: Path, source: Path, crate: str = HOST) -> None:
    """Publish a new THIRD-PARTY directory. Source holds the reviewed index, licenses/ and source/."""
    if destination.exists():
        raise FileExistsError(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent, prefix=".host-notices-") as work:
        stage = Path(work) / "THIRD-PARTY"
        rust = Path(_output("rustc", "--print", "sysroot")) / "share/doc/rust"
        library = stage / "rust-standard-library"
        shutil.copytree(rust / "licenses", library / "licenses", copy_function=shutil.copyfile)
        shutil.copyfile(rust / "COPYRIGHT-library.html", library / "COPYRIGHT-library.html")
        names, count = _stage_crates(stage, source.resolve(strict=True), crate)
        extra = ""
        if "gpui-kit-assets" in names:
            extra += "GPUI Kit Assets 内嵌的 Lucide 图标通知见清单中 gpui-kit-assets 项。\n"
        if "rusqlite" in names:
            extra += "通过 rusqlite 嵌入 SQLite，参见 [SQLite 版权说明](https://sqlite.org/copyright.html)。\n"
        (stage / "README.md").write_text(f"""# {crate} 第三方组件

[依赖清单](cargo-packages.json) 收录 Windows x64 发行程序的 {count} 个第三方 Rust 包。
范围依据 `{TARGET}` 目标下 `{crate}` 的普通依赖图，包括过程宏。
各项列出版本、上游、源码包 SHA-256 和许可文件路径。`source/` 保留清单中
`sourceInArchive` 指向的原始源码包。

{extra}

[Rust 标准库版权与许可](rust-standard-library/COPYRIGHT-library.html)
随 `{_output("rustc", "--version")}` 提供。
""", encoding="utf-8")
        stage.rename(destination)
