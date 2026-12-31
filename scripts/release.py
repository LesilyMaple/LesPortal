"""用一次命令准备或发布 LesPortal Windows 稳定版和官方插件。"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from datetime import date
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from urllib.request import Request, urlopen
import zipfile

import daily_install
from host_catalog import HOST_EXE, HOST_INDEX, verify_release, version_key
from official_plugins import INDEX, RULES, digest, discover, read_index, verify_batch
import package_windows
import publish_official as official
import publish_windows as windows
from release_build import BIN, CARGO, ROOT, build_release, build_signing_tools, check_ui, cloud_binaries, receipt_path
import release_inputs as inputs
from release_local import local_build, sync_desktop


BATCHES = ROOT / "target/release-batches"
HOST = "lesportal-host"
SIGNER = "lesportal-catalog-signer"


def change_version(old, new):
    """Only change the Host package, never HOST_API or the workspace version."""
    if new == old:
        return
    if cloud_binaries() is not None:
        raise ValueError("请先单独提交正式主程序版本，再执行云端构建。")
    edits = {}
    for path in (ROOT / "crates/host/Cargo.toml", ROOT / "Cargo.lock"):
        original = path.read_bytes()
        pattern = rb'(?:^|\n)name = "lesportal-host"\r?\nversion = "(' + re.escape(old.encode()) + rb')"'
        matches = list(re.finditer(pattern, original))
        if len(matches) != 1:
            raise ValueError(f"无法确认 {path} 中的主程序版本 {old}")
        start, end = matches[0].span(1)
        edits[path] = original, original[:start] + new.encode() + original[end:]
    try:
        for path, (_, updated) in edits.items():
            path.write_bytes(updated)
        subprocess.run(["cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version=1"],
                       cwd=ROOT, stdout=subprocess.DEVNULL, check=True)
    except BaseException:
        for path, (original, updated) in edits.items():
            if path.read_bytes() == updated:
                path.write_bytes(original)
        raise
    print(f"已同步主程序版本 {old} → {new}，未提交或推送源码。")


def next_plugin_tag():
    prefix = "plugins-" + date.today().strftime("%Y.%m.%d") + "."
    used = {d.name for d in inputs.OFFICIAL.glob(prefix + "*")}
    for index in BATCHES.glob(f"*/updates/{INDEX}"):
        used.update(e["tag"] for e in read_index(index.read_bytes()).values())
    used.update(r["tag_name"] for r in official.api("releases?per_page=100"))
    used.update(r["ref"].removeprefix("refs/tags/") for r in official.api("git/matching-refs/tags/" + prefix))
    number = 1
    while prefix + str(number) in used:
        number += 1
    return prefix + str(number)


def source_hash():
    # Protect a prepared release from silently publishing older inputs on a retry.
    paths = subprocess.check_output([
        "git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
        "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "LICENSE", "crates", "examples", "plugins", "sdk", "scripts",
    ], cwd=ROOT).split(b"\0")
    result = hashlib.sha256()
    for name in sorted(filter(None, paths)):
        file = ROOT / name.decode("utf-8")
        if file.is_file():
            result.update(name + b"\0" + digest(file).encode())
    return result.hexdigest()


def plugin_only_host(version, catalog, stage):
    """Validate a plugin-only update with the actual public Host, not a newer checkout."""
    if not catalog or catalog["version"] != version:
        raise ValueError("稳定主程序目录与 Latest 不一致，请先完成主程序发布")
    entry, = [e for e in catalog["assets"] if e["edition"] == "standalone"]
    name = entry["filename"]
    paths = [ROOT / "target/windows-releases" / version / name, BATCHES / f"windows-{version}/windows" / name]
    archive = next((p for p in paths if p.exists()), None)
    if archive is None:
        official.gh("release", "download", f"windows-{version}", "-R", official.REPO,
                    "--pattern", name, "--dir", stage)
        archive = stage / name
    if digest(archive) != entry["sha256"]:
        raise ValueError(f"已发布主程序更新包摘要不匹配：{name}")
    with zipfile.ZipFile(archive) as package:
        return Path(package.extract(HOST_EXE, stage))


def deliver_plugins(directory, updates, *, daily):
    inbox = inputs.LOCAL / "plugin-updates/release"
    for pid, item in updates.items():
        if not daily and pid == "org.lesportal.translation":
            print("保留本机自用翻译，不投放公开翻译 ZIP。")
            continue
        if not daily and not inbox.is_dir():
            print("本机未启用插件自动升级，仅同步离线目录。")
            break
        # The daily publisher checks the signed snapshot and current installation.
        # An identical installed package needs no inbox file.
        subprocess.run([sys.executable, "-X", "utf8", ROOT / "scripts/publish-local-plugin.py",
                        directory / item["filename"]], check=True)
        if not daily and digest(inbox / (item["sha256"] + ".zip")) != item["sha256"]:
            raise ValueError("Release 监听目录插件摘要不一致")


def local_receipts(updates):
    daily = daily_install.configured()
    profile = daily_install.profile_dir() if daily else inputs.LOCAL
    db = profile / (daily_install.DATABASE if daily else "data/platform/platform.sqlite")
    if not db.exists():
        print("未发现本机 Release 安装库，尚无回执。")
        return
    try:
        connection = sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)
        try:
            # The inbox watcher only creates its receipts table on its first scan.
            receipts = connection.execute("SELECT 1 FROM sqlite_master WHERE type='table' "
                                          "AND name='debug_update_receipts'").fetchone()
            for pid, item in updates.items():
                if not daily and pid == "org.lesportal.translation":
                    continue
                row = connection.execute("SELECT manifest, enabled, content_hash FROM installations "
                                         "WHERE plugin_id=? AND state='installed'", (pid,)).fetchone()
                status = connection.execute("SELECT status FROM debug_update_receipts WHERE archive_sha256=?",
                                            (item["sha256"],)).fetchone() if receipts else None
                installed = "未安装"
                if row:
                    installed = json.loads(row[0])["version"] + (" 已启用" if row[1] else " 已停用")
                    if daily:
                        installed += "，内容与本批一致" if row[2] == item["contentHash"] else "，内容与本批不同"
                print(f"本机 {item['name']} {installed}，{item['version']} 回执 {status[0] if status else '暂无记录'}")
        finally:
            connection.close()
    except sqlite3.Error as exc:
        print(f"本机升级回执暂不可读：{exc}", file=sys.stderr)


def build_batch(batch, args, version, latest, host_catalog, include_host, published, changes, cached):
    # An isolated build keeps the public receipt so an explicitly requested
    # deployment can later install the exact same verified batch.
    daily = args.no_deploy or daily_install.configured()
    tag = next_plugin_tag() if changes else None
    notices = args.notices or ROOT / "target/legal/THIRD-PARTY"
    if not args.notices and not notices.is_dir():
        notices = ROOT / "target/github-portable-work-20261211/legal/THIRD-PARTY"
    if (include_host or changes.keys() - cached.keys()) and not (notices / "cargo-packages.json").is_file():
        raise ValueError("请用 --notices 指定已审查的 THIRD-PARTY 目录")
    if "org.lesportal.screenshot" in changes.keys() - cached.keys() and not (args.media / "media-index.json").is_file():
        raise ValueError("请用 --media 指定已审查的截图插件材料目录")
    batch.parent.mkdir(parents=True, exist_ok=True)
    with (tempfile.TemporaryDirectory(dir=batch.parent, prefix=".prepare-") as tmp,
          local_build(manage_desktop=not args.no_deploy)):
        stage = Path(tmp) / "batch"
        stage.mkdir()
        # Check before changing Cargo versions. Keep the helper build inside local_build.
        build_signing_tools()
        check_ui()
        if include_host:
            change_version(package_windows.host_version(), version)
        source = source_hash()
        delta = stage / "updates"
        updates = inputs.prepare_changes(changes, cached, tag, delta, notices, args.media) if changes else {}
        snapshot = stage / "snapshot"
        inputs.snapshot(snapshot, published, updates, delta)
        private = None
        if include_host:
            sdk = inputs.developer_kit(latest["assets"])
            release = Path(tmp) / "release"
            release.mkdir()
            public = build_release(HOST, CARGO, public=True)
            try:
                host = Path(shutil.copyfile(public, release / public.name))
                receipt = receipt_path(digest(host))
                (release / receipt).parent.mkdir()
                shutil.copyfile(public.parent / receipt, release / receipt)
                if daily:
                    # The EXE is already in the signed Host update ZIP. Keep its
                    # original build proof outside every publishable directory.
                    shutil.copyfile(release / receipt, stage / "daily-ui-receipt.json")
            finally:
                if not daily:
                    # Restore the private build for checkouts using the legacy desktop.
                    private = build_release(HOST, CARGO)
            package_windows.package(argparse.Namespace(
                host=host, build=False, sdk_zip=sdk, plugins=snapshot, notices=notices, notes=args.notes,
                published_at=date.today(), output=stage / "windows"))
        else:
            host = plugin_only_host(version, host_catalog, Path(tmp))
            subprocess.run([host, "--verify-official-bundle", snapshot], check=True)
            if not daily:
                private = build_release(HOST, CARGO)
        if changes:
            subprocess.run([host, "--verify-official-bundle", delta], check=True)
        if private is not None and digest(private) == digest(host):
            raise ValueError("公开版和自用版主程序相同，已停止桌面同步")
        if source_hash() != source:
            raise ValueError("构建期间发行输入发生变化，请重新执行")
        metadata = {"source": source, "version": version, "host": include_host, "plugins": tag,
                    "daily": daily,
                    "files": {p.relative_to(stage).as_posix(): digest(p)
                              for p in stage.rglob("*") if p.is_file()}}
        (stage / "batch.json").write_text(json.dumps(metadata, indent=2), encoding="utf-8")
        if private is not None:
            sync_desktop(private.parent, snapshot)
            deliver_plugins(delta, updates, daily=False)
        # Keep signed originals even if daily deployment or a later plugin fails.
        stage.rename(batch)


def check_batch(batch, version, published, changes, notes):
    meta = json.loads((batch / "batch.json").read_text(encoding="utf-8"))
    if meta["version"] != version or meta["source"] != source_hash():
        raise ValueError(f"{batch} 的源码或版本已变化，未上传。请确认原批次后再选择新版本")
    if meta["files"] != {p.relative_to(batch).as_posix(): digest(p)
                         for p in batch.rglob("*") if p.is_file() and p != batch / "batch.json"}:
        raise ValueError("本地发行文件与首次准备时不一致，已停止")
    updates = verify_batch(batch / "updates") if meta["plugins"] else {}
    if (updates.keys() != changes.keys()
            or any(e["tag"] != meta["plugins"] or e["version"] != changes[k][1]["version"]
                   for k, e in updates.items())
            or verify_batch(batch / "snapshot") != published | updates):
        raise ValueError("批次中的插件与当前发行计划不一致，已停止")
    host = None
    if meta["host"]:
        doc, catalog, files = verify_release(batch / "windows")
        if doc["version"] != version or (notes and notes != doc["notes"]):
            raise ValueError("已有主程序包的版本或发行说明与请求不符")
        print(f"Windows {version} 的 {len(files)} 个附件核对完成。")
        host = doc, catalog, files
    return host, updates, meta.get("daily", False)


def deploy_daily(batch, host, updates):
    """Retry the unfinished steps only, leaving the verified batch immutable."""
    state = batch.parent / ".daily" / digest(batch / "batch.json")
    if (state / "complete").is_file():
        return
    state.mkdir(parents=True, exist_ok=True)
    if not (state / "deployed").is_file():
        with tempfile.TemporaryDirectory(dir=batch.parent, prefix=".deploy-") as tmp:
            executable = None
            if host:
                asset, = [item for item in host[0]["assets"] if item["edition"] == "standalone"]
                with zipfile.ZipFile(batch / "windows" / asset["filename"]) as archive:
                    public = Path(archive.extract(HOST_EXE, Path(tmp) / "release"))
                    executable = public.rename(public.with_name(daily_install.BUILD_EXE))
                proof = executable.parent / receipt_path(digest(executable))
                proof.parent.mkdir()
                shutil.copyfile(batch / "daily-ui-receipt.json", proof)
            daily_install.deploy(executable, batch / "snapshot")
            (state / "deployed").touch()
    deliver_plugins(batch / "updates", updates, daily=True)
    (state / "complete").touch()


def check_live():
    """Read the same two endpoints as the app, without GitHub credentials."""
    raw = f"https://raw.githubusercontent.com/{official.REPO}/{official.BRANCH}/"
    _, _, signed_host, host = windows.distribution_head()
    if not host:
        raise ValueError("缺少主程序更新目录")
    with urlopen(raw + HOST_INDEX, timeout=30) as response:
        data = response.read(262145)
    latest = official.api("releases/latest")
    if data != signed_host or latest["tag_name"] != host["tag"]:
        raise ValueError("公开主程序更新目录与 GitHub 最新版不一致，稍后可用 --check 复核")
    with urlopen(raw + INDEX, timeout=30) as response:
        catalog = read_index(response.read(1000001))
    if catalog != official.current()[2]:
        raise ValueError("公开插件目录与分发分支不一致，稍后可用 --check 复核")
    files = {a["name"]: a for a in latest["assets"]}
    for item in host["assets"]:
        info = files.get(item["filename"], {})
        if info.get("size") != item["size"] or info.get("digest") != "sha256:" + item["sha256"]:
            raise ValueError("GitHub 更新包与签名目录不一致")
    downloads = [(host["tag"], name, a["size"]) for name, a in files.items()]
    downloads.extend((e["tag"], e["filename"], e["size"]) for e in catalog.values())

    def probe(item):
        tag, name, size = item
        url = f"https://github.com/{official.REPO}/releases/download/{tag}/{name}"
        with urlopen(Request(url, headers={"Range": "bytes=0-0"}), timeout=30) as response:
            if response.status == 206:
                ok = response.headers.get("Content-Range") == f"bytes 0-0/{size}"
            else:
                ok = response.status == 200 and response.headers.get("Content-Length") == str(size)
            if not ok or not response.read(1):
                raise ValueError(f"请检查匿名下载链接 {url}")

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(probe, downloads))
    print(f"已核验两份公开签名目录及 {len(downloads)} 个下载链接，正式版 {host['version']}。")


def target_version(args, local, stable, active, published, first_feed):
    if args.plugins_only:
        if stable != active:
            raise ValueError("请先完成上次主程序目录同步，再单独发布插件")
        return stable
    if version_key(local) < version_key(stable):
        raise ValueError(f"本地主程序 {local} 低于线上 {stable}，请先核对源码")
    if args.version:
        if version_key(args.version) < version_key(local):
            raise ValueError(f"目标版本 {args.version} 低于本地 {local}")
        if first_feed and args.version == stable:
            raise ValueError("首次建立更新目录需要高于已发布版本")
        return args.version
    if first_feed and local == stable:
        major, minor, patch = version_key(stable)
        return f"{major}.{minor}.{patch + 1}"
    # Preparing a release already advanced Cargo.toml. Keep its version on any retry,
    # including a failure after GitHub marked it Latest but before both feeds were live.
    if local != stable or active != stable:
        return local
    batch = BATCHES / f"windows-{stable}"
    if batch.exists():
        meta = json.loads((batch / "batch.json").read_text(encoding="utf-8"))
        if meta["plugins"]:
            waiting = read_index((batch / "updates" / INDEX).read_bytes())
            if any(k not in published or inputs.plugin_version(published[k]) < inputs.plugin_version(v)
                   for k, v in waiting.items()):
                return stable
        if meta["source"] == source_hash():
            return stable
    major, minor, patch = version_key(stable)
    return f"{major}.{minor}.{patch + 1}"


def run(args):
    os.environ["GH_PROMPT_DISABLED"] = "1"
    if not (BIN / f"{SIGNER}.exe").is_file():
        if not args.prepare and not args.publish:
            raise ValueError("需要先构建 Release 目录签名工具，或直接使用 --prepare")
        with local_build(manage_desktop=not args.no_deploy):
            build_signing_tools()
    if args.check:
        return check_live()
    local = package_windows.host_version()
    latest = official.api("releases/latest")
    stable = latest["tag_name"].removeprefix("windows-")
    version_key(stable)
    head, _, catalog, host_doc = windows.distribution_head()
    plugin_head, _, published = official.current()
    if head != plugin_head or not published:
        raise ValueError("获取期间分发分支发生变化或插件目录为空，请重新检查")
    active = host_doc["version"] if host_doc else None
    # If Latest already carries the new catalog, a missing branch file is
    # an interrupted publish. Resume that batch instead of advancing again.
    first_feed = not host_doc and not any(a["name"] == HOST_INDEX for a in latest["assets"])
    version = target_version(args, local, stable, active, published, first_feed)
    version_key(version)
    selected = discover([])
    rules = json.loads(RULES.read_text(encoding="utf-8"))
    deferred = rules["deferred"]
    legacy = rules["retiredAfterHost"].keys() & published.keys()
    retired = legacy & official.retired_plugins(rules, version)
    if published.keys() - selected.keys() - deferred.keys() - legacy:
        raise ValueError("线上存在未登记的官方插件，请检查发行配置")
    changes = inputs.plugin_changes(selected, published)
    if not changes and published.keys() & deferred.keys():
        raise ValueError("已上线的插件被标为暂缓，需要先确认要从线上目录移除的插件")
    published = {k: v for k, v in published.items() if k in selected or k in legacy - retired}
    cached = inputs.staged_plugins(changes)
    include_host = version != stable or active != stable
    batch = BATCHES / f"windows-{version}"
    if not include_host and changes:
        # If the Host was published before an interruption, finish the same plugin batch.
        pending = batch / "updates" / INDEX
        planned = {k: v[1]["version"] for k, v in changes.items()}
        waiting = read_index(pending.read_bytes()) if pending.exists() else {}
        if planned != {k: v["version"] for k, v in waiting.items()}:
            identity = hashlib.sha256(json.dumps(planned, sort_keys=True).encode()).hexdigest()
            batch = BATCHES / f"plugins-{version}-{identity[:16]}"
    print(f"GitHub 最新正式版 {stable}，稳定目录 {active or '尚未发布'}，本地主程序 {local}。")
    if include_host:
        print(f"准备 Windows {version} 的完整 ZIP、更新 ZIP、独立 SDK、签名目录和校验清单。")
    for pid, (_, cargo, manifest) in changes.items():
        action = "复用已签名 ZIP" if pid in cached else "构建公开版 ZIP"
        print(f"{manifest['name']} {cargo['version']}，{action}。")
    if retired:
        print("从新版官方目录移除已停止独立发行的插件：" + "、".join(sorted(retired)))
    print(f"完整目录 {len(published.keys() | changes.keys())} 款，本次更新 {len(changes)} 款，暂缓 {len(deferred)} 款。")
    if not include_host and not changes and not retired:
        print("主程序与插件版本均已发布，无需操作。")
        return
    if args.notes and batch.name.startswith("plugins-"):
        raise ValueError("--notes 只用于主程序新版本")
    if not batch.exists() and version == stable and active != stable:
        raise ValueError("Latest 已发布但更新目录未同步，需要原 Windows 发行目录续传")
    if batch.exists():
        print("复核上次准备的文件", batch)
        if args.prepare:
            check_ui()
    elif not args.prepare and not args.publish:
        print("仅预览，未构建、修改版本或上传。")
        return
    else:
        print("准备发行批次", batch, flush=True)
        build_batch(batch, args, version, latest, host_doc, include_host, published, changes, cached)
    host, updates, daily = check_batch(batch, version, published, changes, args.notes)
    if include_host and not host:
        raise ValueError("缺少待发布的 Windows 发行物")
    if host and not include_host and host[1] != catalog:
        raise ValueError("同版本的线上主程序目录与待续传批次不一致")
    if not args.no_deploy:
        if daily and (args.prepare or args.publish) and daily_install.configured():
            # A plugin-only retry must never install the compatibility-check Host.
            deploy_daily(batch, host if include_host else None, updates)
        if updates:
            local_receipts(updates)
    if not args.publish:
        print("本地核验完成，未上传 GitHub。")
        return
    if windows.distribution_head()[0] != head:
        raise ValueError("准备期间线上目录发生变化，请重试以重新比对")
    if host and include_host:
        print("发布 Windows 稳定版，核对附件后更新主程序目录…", flush=True)
        windows.publish(batch / "windows", *host)
    if changes:
        print("发布官方插件并合并在线目录…", flush=True)
        official.publish(batch / "updates")
    elif retired:
        official.retire_from_snapshot(batch / "snapshot", retired)
    if (official.api("releases/latest")["tag_name"] != f"windows-{version}"
            or windows.distribution_head()[2] != (host[1] if host else catalog)
            or official.current()[2] != verify_batch(batch / "snapshot")):
        raise ValueError("线上目录与本次批次不一致，请核对 GitHub 发行状态")
    print("发布完成，Windows 最新正式版与两份签名目录已回读。")
    check_live()


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--plan", action="store_true", help="只读比较线上版本和本地版本（默认）")
    mode.add_argument("--check", action="store_true", help="仅核对线上签名目录和匿名下载链接")
    mode.add_argument("--prepare", action="store_true", help="在本机准备并校验发行批次，不发布")
    mode.add_argument("--publish", action="store_true", help="准备或续传同一批次，并正式发布到 GitHub")
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument("--version", help="指定主程序版本。默认递增末位，已准备的批次保持原版本")
    scope.add_argument("--plugins-only", action="store_true", help="只发有新版的官方插件，主程序不升版")
    parser.add_argument("--no-deploy", action="store_true",
                        help="本次不启停或同步桌面程序，不投放插件，不读取本机安装回执。配合 --publish 仍会对外发布")
    parser.add_argument("--notes", help="写入主程序签名目录和发行页的更新说明")
    parser.add_argument("--notices", type=Path, help="已审查的 THIRD-PARTY 目录")
    parser.add_argument("--media", type=Path, default=ROOT / "target/screenshot-third-party/official-0.4.14",
                        help="仅新打截图插件时使用的材料目录")
    try:
        args = parser.parse_args()
        if args.notes is not None and (not args.notes.strip() or len(args.notes.encode("utf-8")) > 16384):
            parser.error("更新说明不能为空，且最多为 16384 字节")
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError, zipfile.BadZipFile) as exc:
        sys.exit(f"发行流程停止：{exc}")


if __name__ == "__main__":
    main()
