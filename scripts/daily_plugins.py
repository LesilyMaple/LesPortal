"""为本机免安装版离线准备官方插件增量和完整签名目录。"""
from contextlib import closing
from datetime import datetime
import json
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import tempfile

import official_plugins as plugins
from release_build import ROOT, cloud_binaries
from release_inputs import OFFICIAL, prepare_changes


def _version(value):
    if not plugins.VERSION.fullmatch(value):
        raise ValueError(f"不是正式插件版本：{value}")
    return tuple(map(int, value.split(".")))


def _latest(selected, current, database):
    # Signed, unpublished ZIPs already reserve their version for release.py.
    latest = {pid: () for pid in selected}
    seen = {}

    def include(entries):
        for pid in latest.keys() & entries.keys():
            item = entries[pid]
            version = _version(item["version"])
            if seen.setdefault((pid, version), item["sha256"]) != item["sha256"]:
                raise ValueError(f"{pid} {item['version']} 有同版不同内容的签名包，请先核对。")
            latest[pid] = max(latest[pid], version)

    include(current)
    batches = ROOT / "target/release-batches"
    for folder, pattern in ((OFFICIAL, "*"), (batches, "*/updates"), (batches, "*/snapshot")):
        for index in folder.glob(f"{pattern}/{plugins.INDEX}"):
            include(plugins.read_index(index.read_bytes()))
    if database.is_file():
        with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
            for pid in latest:
                for (raw,) in db.execute("SELECT manifest FROM installations WHERE plugin_id=?", (pid,)):
                    core = re.split(r"[+-]", json.loads(raw)["version"], 1)[0]
                    latest[pid] = max(latest[pid], _version(core))
                for (version,) in db.execute("SELECT version FROM official_content WHERE plugin_id=?", (pid,)):
                    latest[pid] = max(latest[pid], _version(version))
    return latest


def _plan(selected, latest):
    # Edit only the version spans. Preserve encoding, line endings and other
    # local changes, including multiple package edits in the same Cargo.lock.
    original, updated, targets = {}, {}, {}
    for pid, (folder, cargo, _) in selected.items():
        package = rb'^name = "' + re.escape(cargo["name"].encode()) + rb'"\r?\nversion = "'
        manifest = rb'^[ \t]*"version"[ \t]*:[ \t]*"'
        fields = [(folder / "Cargo.toml", package), (ROOT / "Cargo.lock", package),
                  (folder / "package/manifest.json", manifest)]
        versions, spans = [], []
        for path, prefix in fields:
            if path not in original:
                original[path] = updated[path] = path.read_bytes()
            matches = list(re.finditer(prefix + rb'([^"]+)"', updated[path], re.MULTILINE))
            if len(matches) != 1:
                raise ValueError(f"无法唯一确定 {pid} 的版本字段：{path}")
            old = _version(matches[0][1].decode())
            template = folder.name == "screenshot" and path.suffix == ".json"
            if template:
                if old[:2] != (0, 1):
                    raise ValueError("截图第一期清单必须使用 0.1.x 版本。")
                old = (0, 4, old[2])
            versions.append(old)
            spans.append((path, matches[0].span(1), template))
        # Keep a version explicitly advanced beyond all known packages.
        version = max(versions)
        if version <= latest[pid]:
            major, minor, patch = latest[pid]
            version = major, minor, patch + 1
        targets[pid] = ".".join(map(str, version))
        for path, (start, end), template in spans:
            replacement = f"0.1.{version[2]}" if template else targets[pid]
            updated[path] = updated[path][:start] + replacement.encode() + updated[path][end:]
    return original, updated, targets


def workspace_snapshot(bundle, *, building=()):
    """Match the deployed signed index to complete, immutable workspace originals."""
    index = bundle / plugins.INDEX
    data = index.read_bytes()
    entries = plugins.read_index(data)
    # A new official plugin has no predecessor in the installed catalog.
    # Only this explicit build may supply the difference. Readback and
    # deployment always require the complete signed snapshot.
    if entries.keys() | set(building) != plugins.discover([]).keys():
        raise ValueError("当前签名目录未包含完整的官方插件清单。")
    for path in OFFICIAL.glob(f"snapshot-*/{plugins.INDEX}"):
        if path.read_bytes() == data:
            if plugins.verify_batch(path.parent) != entries:
                raise ValueError("工作区原件与程序旁签名索引不匹配。")
            return path.parent, entries
    raise ValueError("工作区缺少与程序旁签名索引匹配的完整快照，请用 --snapshot 同步已签名原件。")


def prepare(names: list[str]) -> Path:
    from daily_install import BUNDLE, DATABASE, configured, profile_dir, program_dir

    if not configured() or not names:
        raise ValueError("请配置日常免安装版并用 --plugin 指定要升级的官方插件目录名。")
    selected = plugins.discover(names)
    source, current = workspace_snapshot(program_dir() / BUNDLE, building=selected)
    latest = _latest(selected, current, profile_dir() / DATABASE)
    original, updated, targets = _plan(selected, latest)
    if cloud_binaries() is not None and original != updated:
        raise ValueError("云端编译前须先在源码中单独提交插件版本和清单。")
    notices = ROOT / "target/legal/THIRD-PARTY"
    if not notices.is_dir():
        notices = ROOT / "target/github-portable-work-20261211/legal/THIRD-PARTY"
    media = ROOT / "target/screenshot-third-party/official-0.4.14"
    tag = datetime.now().strftime("plugins-%Y.%m.%d.%H%M%S%f")
    snapshot = OFFICIAL / f"snapshot-{tag}"
    OFFICIAL.mkdir(parents=True, exist_ok=True)
    written = []
    try:
        for path, data in updated.items():
            if path.read_bytes() != original[path]:
                raise ValueError(f"准备期间文件已变化：{path}")
            if data != original[path]:
                path.write_bytes(data)
                written.append(path)
        subprocess.run(["cargo", "metadata", "--offline", "--locked", "--no-deps", "--format-version=1"],
                       cwd=ROOT, stdout=subprocess.DEVNULL, check=True)
        with tempfile.TemporaryDirectory(dir=OFFICIAL, prefix=".daily-") as tmp:
            delta, full = Path(tmp) / tag, Path(tmp) / "snapshot"
            updates = prepare_changes(selected, {}, tag, delta, notices, media)
            if {pid: item["version"] for pid, item in updates.items()} != targets:
                raise ValueError("签名增量与本次插件升版计划不符。")
            # Copy untouched originals locally. The online release path can fetch
            # missing files from GitHub, which a daily build must never do.
            full.mkdir()
            entries = current | updates
            if entries.keys() != plugins.discover([]).keys():
                raise ValueError("签名增量与原件未组成完整的官方插件目录。")
            for pid, item in entries.items():
                name = item["filename"]
                shutil.copyfile((delta if pid in updates else source) / name, full / name)
            plugins.write_index(full, entries.values())
            if plugins.verify_batch(full) != entries:
                raise ValueError("完整签名目录与本次计划不符。")
            plugins.sums(full, full.iterdir())
            if any(path.read_bytes() != data for path, data in updated.items()):
                raise ValueError("插件构建期间版本文件已变化。")
            delta.rename(OFFICIAL / tag)
            full.rename(snapshot)
    except BaseException:
        for path in reversed(written):
            if path.is_file() and path.read_bytes() == updated[path]:
                path.write_bytes(original[path])
        raise
    return snapshot
