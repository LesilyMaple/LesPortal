"""Stage the standalone Windows ZIP, signed Host update and SDK. No upload."""
import argparse
from datetime import date
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import tomllib
import zipfile

from host_catalog import (HOST_EXE, HOST_INDEX, MIN_VERSION, full_name, update_name, verify_release,
                          version_key, write_host_index)
from host_notices import HOST, stage_notices
from official_plugins import INDEX, RULES, digest, discover, verify_batch, write_index
from package_sdk import verify_sdk_archive
from portable_host import check_member, workstation_paths
from release_build import CARGO, ROOT, build_release, build_signing_tools, verify_artifact


def host_version():
    version = tomllib.loads((ROOT / "crates/host/Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    if version_key(version) < version_key(MIN_VERSION):
        raise ValueError("This Host predates the standalone v2 update feed")
    return version


def copy_sdk(sdk, stage):
    if not re.fullmatch(r"LesPortal-Plugin-SDK-[\w.-]+-win-x64\.zip", sdk.name):
        raise ValueError(f"Expected standalone SDK ZIP: {sdk}")
    target = stage / sdk.name
    shutil.copyfile(sdk, target)
    checksum = sdk.with_suffix(".zip.sha256").read_text(encoding="utf-8").strip()
    if checksum != f"{digest(target)}  {target.name}":
        raise ValueError(f"SDK checksum mismatch: {sdk}")
    verify_sdk_archive(target)


def package(args):
    version = host_version()
    notes = args.notes or f"LesPortal {version} 主程序更新。"
    out = (args.output or ROOT / "target/windows-releases" / version).resolve()
    if out.exists():
        raise FileExistsError(f"Choose a new release directory: {out}")
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent, prefix=".windows-") as temporary:
        work = Path(temporary)
        stage = work / "release"
        stage.mkdir()
        copy_sdk(args.sdk_zip, stage)
        notices = work / "App/Resources/THIRD-PARTY"
        stage_notices(notices, args.notices)
        if args.build:
            build_signing_tools()
            host = build_release(HOST, CARGO, public=True)
        else:
            host = args.host.resolve()
        if host.name != f"{HOST}.exe" or host.parent.name != "release" or not host.stat().st_size:
            raise ValueError(f"Expected a Release Host: {host}")
        verify_artifact(host, HOST, publisher=True)
        check_member(host, host.name, workstation_paths(ROOT / "scripts/portable-plugins.json", host.parent))
        # Reject a local Host even when a maintainer supplies an explicit --host.
        private = (b"dict.youdao.com", b"fanyi.youdao.com", b"YOUDAO_",
                   "有道词典".encode(), "有道词典".encode("utf-16le"))
        contents = host.read_bytes()
        if any(marker in contents for marker in private):
            raise ValueError("Host 含有自用翻译来源，请启用 public-release 后重新构建。")
        del contents

        # Never ship the publisher's database or scan its inbox.
        bundle = work / "App/Bundled"
        bundle.mkdir()
        # Pre-integration snapshots are immutable. Retain the original ZIPs and
        # sign just the smaller catalog when the source includes a retired plugin.
        original = verify_batch(args.plugins)
        retired = json.loads(RULES.read_text(encoding="utf-8"))["retiredAfterHost"]
        entries = {k: v for k, v in original.items() if k not in retired}
        if entries.keys() != discover([]).keys():
            raise ValueError("Expected every eligible official plugin, without deferred packages. "
                             "Fetch the full catalog instead of using a partial batch.")
        if entries == original:
            shutil.copyfile(args.plugins / INDEX, bundle / INDEX)
        else:
            write_index(bundle, entries.values())
        for filename in (e["filename"] for e in entries.values()):
            shutil.copyfile(args.plugins / filename, bundle / filename)
        plugins = sorted(bundle.iterdir())
        subprocess.run([host, "--verify-official-bundle", bundle], check=True)
        plugin_names = "、".join(e["name"] for e in entries.values())
        license_file = ROOT / "LICENSE"
        portable = stage / full_name(version)
        update_zip = stage / update_name(version)
        with zipfile.ZipFile(update_zip, "x", zipfile.ZIP_DEFLATED, strict_timestamps=False) as archive:
            archive.write(host, HOST_EXE)
            archive.write(license_file, "App/Resources/LICENSE")
            for file in sorted(notices.rglob("*")):
                if file.is_file():
                    archive.write(file, file.relative_to(work))
        # The complete standalone distribution adds only the pre-verified offline bundle.
        shutil.copyfile(update_zip, portable)
        with zipfile.ZipFile(portable, "a", strict_timestamps=False) as archive:
            for file in plugins:
                archive.write(file, file.relative_to(work), compress_type=zipfile.ZIP_STORED)
        write_host_index(stage, version, args.published_at, notes)
        subprocess.run([host, "--verify-host-update", update_zip], check=True)
        sums = "".join(f"{digest(file)}  {file.name}\n" for file in sorted(stage.iterdir()))
        (stage / "SHA256SUMS.txt").write_text(sums, encoding="utf-8")
        (stage / "RELEASE.md").write_text(fr"""# LesPortal {version} · Windows 10/11 x64

{notes}

## 首次使用

下载完整包 `{portable.name}`，解压到独立可写目录，运行 `{HOST_EXE}`。完整包包含 {len(entries)} 款官方插件，首次打开时勾选要启用的项目，其余保持关闭。

请下载下方带版本号的附件。GitHub 自动生成的 Source code 压缩包仅含分发记录。

随包提供{plugin_names}。剪贴板历史启用后会在后台记录复制内容。录屏需自行安装兼容的 FFmpeg 6.0 及以上版本，在录屏设置中选择并确认。截图附带的 ZXing-C++ 3.0.2 将三处 #line 改为相对路径，详见插件内的 licenses/zxing-changes.txt。

首次使用请到「插件设置 → 翻译」选择来源。UApiPro、B站翻译、腾讯翻译君和 MyMemory 免密钥，也可选择平台 AI。原文会发送给每个已选来源。腾讯翻译君经慕名 API 中转，MyMemory 可能长期保留原文和译文。请勿提交敏感内容。主程序已内置 AI 服务，可在「平台设置 → AI 服务」启停服务、配置连接和模型、管理后台授权。验证连接和生成文本可能产生费用。

`{args.sdk_zip.name}` 供插件开发者使用，解压后从 README 开始，内含中文版开发规范与 Skill。无需导入 Host。

## 更新主程序

**首次切换到新版目录结构**　先从托盘完全退出，备份旧程序和实际资料库。将完整 ZIP 解压到新的独立目录，保留旧目录。旧版不能在应用内切换到新版更新目录。

**后续更新**　在「关于与更新」中检查主程序版本。首次提示可关闭每天自动检查，检查后由你选择「下载更新」和「重启并更新」。离线升级时，将同次发行的 `{HOST_INDEX}` 和 `{update_zip.name}` 下载到同一目录，保留原文件名，点「选择本地更新包」并选中 ZIP。应用内只接受更高版本。

主程序更新包不含插件。已安装的插件请到「插件管理」中点「检查更新」。如需重新安装，可从原始完整包的 `App/Bundled/` 提取对应插件 ZIP，在「插件管理」中点「导入插件」。

## 数据目录

资料库默认保存在 `UserData`。自定义位置由 `App/location.json` 记录。更换程序或清理旧目录前，请在「数据存储」核对实际位置并备份资料库。主程序更新只替换 `{HOST_EXE}` 和 `App/Resources` 内的许可材料。

## 文件校验

程序未做 Windows 代码签名。主程序更新目录和官方插件目录使用 Ed25519 签名。请核对下载来源，用 `Get-FileHash -Algorithm SHA256 文件名` 将下载文件的摘要与 `SHA256SUMS.txt` 对照。
""", encoding="utf-8")
        verify_release(stage)
        stage.rename(out)
    print(f"{out}\n{sums}", end="")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--build", action="store_true", help="Build the locked offline Release Host")
    source.add_argument("--host", type=Path, help="Use a Release Host built from this checkout")
    parser.add_argument("--notices", type=Path, required=True, help="Reviewed THIRD-PARTY directory")
    parser.add_argument("--plugins", type=Path, required=True, help="Complete signed official plugin directory")
    parser.add_argument("--sdk-zip", type=Path, required=True, help="SDK with adjacent .zip.sha256")
    parser.add_argument("--published-at", type=date.fromisoformat, default=date.today(), help="Release date YYYY-MM-DD")
    parser.add_argument("--notes", help="Short update notes for the signed Host catalog and Release")
    parser.add_argument("--output", type=Path, help="New directory, defaults to target/windows-releases/<version>")
    package(parser.parse_args())
