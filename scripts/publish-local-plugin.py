"""将正式 ZIP 原件投放到当前 Release 库。日常免安装版只接收签名目录中的公开包。"""
import argparse
from contextlib import closing
import json
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import zipfile

import daily_install
from official_plugins import digest
from daily_plugins import workspace_snapshot
from portable_host import check_public_translation


ROOT = Path(__file__).resolve().parents[1]
INBOX = ROOT / "target/x86_64-pc-windows-msvc/release/plugin-updates/release"
# Mirrors the stable SemVer check in the Release updater. Build metadata is optional.
NUMBER = r"(?:0|[1-9][0-9]*)"
RELEASE_VERSION = re.compile(rf"{NUMBER}\.{NUMBER}\.{NUMBER}(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?")


def plugin_identity(staged):
    with zipfile.ZipFile(staged) as package:
        manifests = [entry for entry in package.infolist()
                     if entry.filename.rsplit("/", 1)[-1] == "manifest.json"]
        if len(manifests) != 1 or manifests[0].filename != "manifest.json":
            raise ValueError("请选择正式打包脚本生成的单个插件 ZIP。")
        if manifests[0].file_size > 256 * 1024:
            raise ValueError("插件清单超过 256 KiB。")
        manifest = json.loads(package.read(manifests[0]))
        if not isinstance(manifest, dict) or manifest.get("entrypoint") not in package.namelist():
            raise ValueError("归档缺少插件清单声明的入口程序。")
    plugin_id = manifest.get("pluginId")
    version = manifest.get("version")
    if not isinstance(plugin_id, str) or not plugin_id:
        raise ValueError("插件清单缺少 pluginId。")
    match = RELEASE_VERSION.fullmatch(version) if isinstance(version, str) else None
    if not match or "dev" in re.split(r"[.-]", (match[1] or "").lower()):
        raise ValueError("Release 接受正式版本的插件包，开发包请投放到 Debug。")
    return plugin_id, version


def public_entry(staged, plugin_id, version, checksum):
    # The source ZIP can come from a delta batch. Only the complete catalog
    # already verified and synced beside the daily Host authorizes delivery.
    _, entries = workspace_snapshot(daily_install.program_dir() / daily_install.BUNDLE)
    entry = entries.get(plugin_id)
    if (not entry or entry["version"] != version or entry["sha256"] != checksum
            or entry["size"] != staged.stat().st_size):
        raise ValueError("插件与当前免安装版的签名目录不符，请先同步完整目录，再投放对应的原始 ZIP。")
    if plugin_id == "org.lesportal.translation":
        check_public_translation(staged)
    return entry


def needs_upgrade(database, entry):
    plugin_id, version = entry["pluginId"], entry["version"]
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        row = db.execute("SELECT manifest, content_hash FROM installations "
                         "WHERE plugin_id=? AND state='installed'", (plugin_id,)).fetchone()
        receipt = None
        if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' "
                      "AND name='debug_update_receipts'").fetchone():
            receipt = db.execute("SELECT status FROM debug_update_receipts WHERE archive_sha256=?",
                                 (entry["sha256"],)).fetchone()
    if not row:
        print(f"{plugin_id} 尚未安装，已跳过自动升级。首次安装请从官方插件目录选择。")
        return False
    current = json.loads(row[0])["version"]
    # SemVer ignores build metadata. A stable release outranks its prereleases.
    core, prerelease, _ = current.partition("+")[0].partition("-")
    if core == version and not prerelease:
        if row[1] != entry["contentHash"]:
            raise ValueError(f"{plugin_id} {version} 已安装其他内容，请递增插件版本再签署。")
        print(f"{plugin_id} {version} 已安装，内容与签名目录一致。")
        return False
    if tuple(map(int, core.split("."))) > tuple(map(int, version.split("."))):
        raise ValueError(f"{plugin_id} 待投放版本 {version} 低于当前版本 {current}。")
    if receipt:
        raise ValueError(f"{plugin_id} {version} 已有回执 {receipt[0]}，当前仍为 {current}。"
                         "Host 不会重复处理相同摘要，请核对升级记录或手动导入已验签原包。")
    return True


def check_pending(inbox, entry):
    for package in inbox.glob("*.zip"):
        if not package.is_file() or package.resolve(strict=True) != package:
            continue
        try:
            plugin_id, version = plugin_identity(package)
        except (ValueError, zipfile.BadZipFile):
            # Unrelated malformed packages have their own Host diagnostics.
            continue
        if (plugin_id == entry["pluginId"] and version.partition("+")[0] == entry["version"]
                and digest(package) != entry["sha256"]):
            raise ValueError(f"收件箱已有同版不同内容的插件包，请核对 {package}")


def publish(archive, packaged=False):
    if archive.suffix.lower() != ".zip":
        raise ValueError("请选择已经打包完成的插件 ZIP。")
    daily = daily_install.configured()
    if daily and packaged:
        print("已生成本地包。日常免安装版只自动投放签名批次中的公开 ZIP。")
        return
    inbox = INBOX
    if daily:
        profile = daily_install.profile_dir()
        database = profile / daily_install.DATABASE
        if not database.is_file():
            print("当前免安装版尚未初始化插件库，首次启动时使用随附签名目录。")
            return
        inbox = profile / "Updates"
        inbox.mkdir(exist_ok=True)
        daily_install._regular(inbox)
    elif not inbox.is_dir():
        if packaged:
            return
        raise ValueError(f"本机 Release 尚未开启自动升级，更新目录为 {inbox}")
    elif inbox.resolve(strict=True) != inbox:
        raise ValueError("Release 更新目录必须位于本机便携目录中。")
    # The watcher ignores directories. Inspect the staged copy so publication uses
    # the same bytes even if a different process later replaces the source ZIP.
    with tempfile.TemporaryDirectory(prefix=".publish-", dir=inbox) as scratch:
        staged = Path(scratch) / "plugin.zip"
        shutil.copyfile(archive, staged)
        plugin_id, version = plugin_identity(staged)
        checksum = digest(staged)
        if daily:
            entry = public_entry(staged, plugin_id, version, checksum)
            if not needs_upgrade(database, entry):
                return
            check_pending(inbox, entry)
        destination = inbox / f"{checksum}.zip"
        try:
            # Same-volume Windows rename publishes only a complete, closed archive.
            staged.rename(destination)
        except FileExistsError:
            pass  # A previous delivery must match the checked bytes as well.
        try:
            if destination.resolve(strict=True) != destination or digest(destination) != checksum:
                raise ValueError(f"投放后的插件路径或摘要不符：{destination}")
        except FileNotFoundError:
            # A running Host may have committed and consumed the ZIP already.
            if not daily or needs_upgrade(database, entry):
                raise
    print(f"已投放 {plugin_id} v{version}\n{destination}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="已生成的正式插件 ZIP")
    parser.add_argument("--packaged", action="store_true", help="普通打包器回调，仅兼容旧版自动投放")
    try:
        args = parser.parse_args()
        publish(args.archive, args.packaged)
    except (OSError, ValueError, KeyError, sqlite3.Error, subprocess.CalledProcessError,
            zipfile.BadZipFile, RuntimeError) as error:
        sys.exit(f"正式插件投放失败：{error}")
