"""Resolve immutable plugin ZIPs and the standalone SDK for one Windows release."""
from argparse import Namespace
from pathlib import Path
import re
import shutil
import tempfile
import zipfile

import official_plugins as plugins
import package_sdk
from official_plugins import INDEX, digest, verify_batch
from publish_official import REPO, gh
from release_build import CARGO, ROOT, TARGET, build_release


OFFICIAL = ROOT / "target/official-releases"
SDK = ROOT / "target/sdk-releases"
LOCAL = ROOT / "target" / TARGET / "release"


def plugin_version(item):
    return tuple(map(int, item["version"].split(".")))


def plugin_changes(selected, published):
    """An already published version must keep its exact signed identity."""
    changed = {}
    for pid, (path, cargo, manifest) in selected.items():
        version = cargo["version"]
        # Screenshot builds four editions from a stage-1 manifest.
        expected = "0.1." + version.split(".")[2] if path.name == "screenshot" else version
        if manifest["version"] != expected:
            raise ValueError(f"{path.name} 的 Cargo 和公开清单版本不一致")
        old = published.get(pid)
        if old and old["version"] == version:
            continue
        if old and plugin_version(old) > plugin_version(cargo):
            raise ValueError(f"{pid} 本地 {version} 低于线上 {old['version']}，请检查源码版本")
        changed[pid] = (path, cargo, manifest)
    return changed


def staged_plugins(changes):
    """Find signed but unpublished versions, even across several daily batches."""
    found = {}
    if not changes:
        return found
    catalogs = list(OFFICIAL.glob(f"plugins-*/{INDEX}"))
    catalogs.extend((ROOT / "target/release-batches").glob(f"*/updates/{INDEX}"))
    for catalog in catalogs:
        for pid, item in plugins.read_index(catalog.read_bytes()).items():
            if pid not in changes or item["version"] != changes[pid][1]["version"]:
                continue
            source = catalog.parent / item["filename"]
            if digest(source) != item["sha256"]:
                raise ValueError(f"已签名的插件包损坏：{source}")
            if pid in found and found[pid][1]["sha256"] != item["sha256"]:
                raise ValueError(f"{pid} 存在不同内容的同版签名包，请先核对 {source} 与 {found[pid][0]}")
            found[pid] = source, item
    return found


def prepare_changes(changes, cached, tag, output, notices, media):
    args = Namespace(tag=tag, plugin=[p.name for p, _, _ in changes.values()], output=output,
                     build=True, bin=None, reuse_unpublished=None, notices=notices, media=media)
    plugins.prepare(args, signed_packages=cached)
    return verify_batch(output)


def copy_original(item, into):
    """Use only bytes named by the signed online entry; never repackage a release."""
    name = item["filename"]
    sources = [OFFICIAL / item["tag"] / name]
    sources.extend(OFFICIAL.glob(f"snapshot-*/{name}"))
    sources.extend((ROOT / "target/release-batches").glob(f"*/snapshot/{name}"))
    for source in sources:
        if source.is_file() and digest(source) == item["sha256"]:
            shutil.copyfile(source, into / name)
            return
    print(f"从 GitHub 下载已发布原包 {name}", flush=True)
    gh("release", "download", item["tag"], "--repo", REPO, "--pattern", name, "--dir", into)


def snapshot(directory, published, updates, delta):
    directory.mkdir()
    entries = published | updates
    for pid, item in entries.items():
        name = item["filename"]
        if pid in updates:
            shutil.copyfile(delta / name, directory / name)
        else:
            copy_original(item, directory)
    plugins.write_index(directory, entries.values())
    if verify_batch(directory) != entries:
        raise ValueError("完整插件目录与发行计划不一致")
    plugins.sums(directory, directory.iterdir())


def _same_files(first, second):
    # Repacking identical SDK inputs can change ZIP timestamps.
    with zipfile.ZipFile(first) as a, zipfile.ZipFile(second) as b:
        return sorted(a.namelist()) == sorted(b.namelist()) and all(
            a.read(name) == b.read(name) for name in a.namelist())


def developer_kit(latest_assets):
    """Reuse the current revision if unchanged. Never give two different kits the same name."""
    binary = build_release("lesportal-sdk", CARGO)
    version = package_sdk.output(binary, "--version").split()[1]
    base = f"LesPortal-Plugin-SDK-{version}"
    pattern = re.compile(re.escape(base) + r"(?:-r([1-9]\d*))?-win-x64\.zip")
    SDK.mkdir(parents=True, exist_ok=True)
    remote = {a["name"]: a.get("digest") for a in latest_assets if pattern.fullmatch(a["name"])}
    names = set(remote) | {f.name for f in SDK.glob("*.zip") if pattern.fullmatch(f.name)}
    revision = max((int(pattern.fullmatch(n)[1] or 1) for n in names), default=0)

    def filename(number):
        return base + (f"-r{number}" if number > 1 else "") + "-win-x64.zip"

    with tempfile.TemporaryDirectory(dir=SDK) as temp:
        new = Path(temp) / filename(revision + 1)
        package_sdk.publish(binary, new)
        old = SDK / filename(revision)
        if revision and old.is_file() and _same_files(old, new):
            checksum = digest(old)
            if old.name in remote and remote[old.name] != "sha256:" + checksum:
                raise ValueError(f"本机与线上同名 SDK 不一致：{old.name}")
            if old.with_suffix(".zip.sha256").read_text(encoding="utf-8").strip() != f"{checksum}  {old.name}":
                raise ValueError(f"本机 SDK 校验清单不匹配：{old.name}")
            print("沿用已核验 SDK", old.name)
            return old
        for file in (new, new.with_suffix(".zip.sha256")):
            file.rename(SDK / file.name)
        return SDK / new.name
