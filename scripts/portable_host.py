"""Assemble only the selected packages and a fresh portable catalog."""
import json
import mmap
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

if __package__:
    from .release_build import ROOT, check_sdk_ui, check_ui, verify_artifact
else:
    from release_build import ROOT, check_sdk_ui, check_ui, verify_artifact


def check_public_translation(archive):
    """Reject a personal translation build before signing, bundling or uploading it."""
    with zipfile.ZipFile(archive) as package:
        # The legacy preinstall path can receive unverified ZIPs. Match MAX_MANIFEST_BYTES.
        if package.getinfo("manifest.json").file_size > 256 * 1024:
            raise ValueError(f"插件清单过大：{archive.name}")
        manifest = json.loads(package.read("manifest.json"))
        if manifest["pluginId"] != "org.lesportal.translation":
            return
        markers = (b"dict.youdao.com", b"fanyi.youdao.com", b"YOUDAO_")
        if "有道" in json.dumps(manifest, ensure_ascii=False):
            raise ValueError(f"{archive.name} 的清单包含自用有道来源，不能公开发行")
        if "translation.sources.public.v1" not in manifest.get("requiredFeatures", []):
            raise ValueError(f"{archive.name} 缺少公开翻译来源标记")
        # A changed manifest cannot sanitize a previously built local executable.
        with package.open(manifest["entrypoint"]) as executable:
            tail = b""
            while block := executable.read(1024 * 1024):
                data = tail + block
                if any(marker in data for marker in markers):
                    raise ValueError(f"{archive.name} 包含自用有道实现，不能公开发行")
                tail = data[-max(map(len, markers)):]


def package_inputs(selection, binary_dir, work):
    document = json.loads(selection.read_text(encoding="utf-8-sig"))
    if not isinstance(document, dict) or document.keys() != {"plugins"} or not isinstance(document["plugins"], list):
        raise ValueError("预装清单应包含 plugins 数组")
    inputs = []
    for index, entry in enumerate(document["plugins"], 1):
        if not isinstance(entry, dict) or entry.keys() not in ({"package", "enabled"}, {"manifest", "enabled"}):
            raise ValueError(f"预装清单第 {index} 项需要 package 或 manifest，以及 enabled")
        key = "manifest" if "manifest" in entry else "package"
        if not isinstance(entry[key], str) or type(entry["enabled"]) is not bool:
            raise ValueError(f"预装清单第 {index} 项需要字符串路径及布尔值 enabled")
        path = Path(entry[key])
        if path.anchor or not path.name:
            raise ValueError(f"请使用相对于预装清单的路径：{path}")
        source = selection.parent / path
        if key == "manifest":
            manifest = json.loads(source.read_text(encoding="utf-8"))
            exe = binary_dir / Path(manifest["entrypoint"]).name
            verified = work / f"package-{index}"
            subprocess.run([binary_dir / "lesportal-sdk.exe", "package", source, exe, verified], check=True)
            source = work / f"selected-{index}.zip"
            with zipfile.ZipFile(source, "x", zipfile.ZIP_STORED) as package:
                for file in sorted(verified.rglob("*")):
                    if file.is_file():
                        package.write(file, file.relative_to(verified).as_posix())
        elif source.suffix.lower() != ".zip":
            raise ValueError(f"所选的插件包需为 ZIP：{path}")
        check_public_translation(source)
        inputs.append((str(source.absolute()), entry["enabled"]))
    return inputs


def workstation_paths(selection, binary_dir):
    roots = {ROOT, Path.home(), binary_dir, selection.parent}
    roots.update(Path(os.environ[k]).resolve() for k in ("CARGO_HOME", "RUSTUP_HOME", "TEMP") if os.environ.get(k))
    patterns = set()
    for root in roots:
        if root == Path(root.anchor):
            continue
        original = str(root)
        # Include Rust paths, JSON-escaped paths and MSVC's UTF-16 strings.
        for prefix in (original, original.replace("\\", "/"), original.replace("\\", "\\\\")):
            for variant in (prefix, prefix.lower()):
                patterns.update((variant.encode(), variant.encode("utf-16le")))
    return patterns


def check_member(path, name, patterns):
    with path.open("rb") as file:
        if not file.seek(0, os.SEEK_END):
            return
        with mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as content:
            if any(content.find(prefix) >= 0 for prefix in patterns):
                raise ValueError(f"{name} 含发布机绝对路径。请使用 -Build，预制插件 ZIP 也需用已映射路径的程序重新制作。")


def build(host, selection, destination):
    sdk = host.parent / "lesportal-sdk.exe"
    if sdk.is_file():
        check_sdk_ui(sdk)
    else:
        check_ui(host.parent)
    verify_artifact(host, "lesportal-host")
    patterns = workstation_paths(selection, host.parent)
    members = [(host, "lesportal-host.exe"), (ROOT / "LICENSE", "LICENSE")]
    for file, name in members:
        check_member(file, name, patterns)
    with tempfile.TemporaryDirectory(dir=destination.parent, prefix=".portable-host-") as temporary:
        work = Path(temporary)
        inputs = package_inputs(selection, host.parent, work)
        payload = work / "payload"
        if inputs:
            order = work / "install.json"
            order.write_text(json.dumps(inputs, ensure_ascii=False), encoding="utf-8")
            # subprocess waits for a GUI-subsystem Host as well. The command only
            # opens a catalog in its own new directory and never launches a plugin.
            subprocess.run([host, "--prepare-portable", order, payload], check=True)
            for file in sorted(payload.rglob("*")):
                name = file.relative_to(payload).as_posix()
                if file.is_file():
                    check_member(file, name, patterns)
                    members.append((file, name))
                elif file.is_dir() and not any(file.iterdir()):
                    members.append((file, name + "/"))
        with zipfile.ZipFile(destination, "x", zipfile.ZIP_DEFLATED, compresslevel=6) as archive:
            for file, name in members:
                archive.write(file, name)


if __name__ == "__main__":
    build(*(Path(arg).absolute() for arg in sys.argv[1:]))
