"""Make independently installable Windows packages with the production SDK."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile

PLUGIN = Path(__file__).resolve().parent
ROOT = PLUGIN.parents[1]
DEFAULT_BIN = ROOT / "target/m4-build/cargo/x86_64-pc-windows-msvc/release"
DEFAULT_MEDIA = ROOT / "target/screenshot-third-party/package"
DESCRIPTIONS = {
    1: "框选窗口或跨屏区域，标注后复制、另存或钉图。",
    2: "框选和标注截图、钉图，离线识别文字和二维码。",
    3: "截图、标注、钉图和离线识别，手动滚动拼接长图。",
    4: "截图、标注、钉图、离线文字与二维码识别、滚动长截图。区域录屏需自行安装并选择 FFmpeg。",
}


def digest(file):
    with file.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def build_package(phase, manifest, binary_dir, media_dir, target, licenses=None):
    version = manifest["version"]
    archive = target / f"LesPortal-Screenshot-{version}-win-x64.zip"
    if archive.exists():
        raise FileExistsError(f"当前目录已有同名发行包：{archive}")
    with tempfile.TemporaryDirectory(prefix=".screenshot-", dir=target) as scratch:
        scratch = Path(scratch)
        source = scratch / "input"
        source.mkdir()
        files = []

        def add(relative, origin):
            dest = source / relative
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(origin, dest)
            files.append({"path": relative, "size": dest.stat().st_size, "sha256": digest(dest)})

        add("licenses/LesTool-MIT.txt", PLUGIN / "LICENSE")
        add("licenses/Lucide.txt", PLUGIN / "assets/toolbar/LICENSE-LUCIDE.txt")
        add("licenses/toolbar-NOTICE.txt", PLUGIN / "assets/toolbar/NOTICE.txt")
        if licenses is not None:
            for name in ("LICENSE", "THIRD-PARTY.zip"):
                add("licenses/" + name, licenses / name)
        if phase >= 2:
            inventory = json.loads((media_dir / "media-index.json").read_text(encoding="utf-8"))
            # Older inventories also contain an encoder and its notices. Package only
            # the enumerated offline tools and resources, even with an older cache.
            tools = {f"assets/media/{name}" for name in (
                "screenshot-ocr.exe", "screenshot-qr.exe", "onnxruntime.dll",
                "onnxruntime_providers_shared.dll", "models/ch_PP-OCRv5_mobile_det.onnx",
                "models/ch_PP-OCRv5_rec_mobile.onnx", "models/ppocrv5_dict.txt",
                "models/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                "msvcp140.dll", "msvcp140_1.dll", "vcruntime140.dll", "vcruntime140_1.dll",
                "licenses/msvc-runtime.txt", "licenses/onnxruntime.txt",
                "licenses/onnxruntime-third-party.txt", "licenses/ppocr-license.txt",
                "licenses/ppocr-notice.txt", "licenses/zxing-cpp.txt",
            )}
            if phase == 4:
                tools.add("assets/media/screenshot-displays.exe")
            selected = [f for f in inventory["files"] if f["path"] in tools]
            if len(selected) != len(tools) or {f["path"] for f in selected} != tools:
                raise ValueError("媒体资源索引缺少当前阶段的文件或存在重复项")
            for item in selected:
                relative = item["path"]
                path = Path(relative)
                if path.is_absolute() or path.drive or ".." in path.parts:
                    raise ValueError(f"非法资源路径：{relative}")
                add(relative, media_dir / path)
                if files[-1]["sha256"] != item["sha256"].lower() or files[-1]["size"] != item["bytes"]:
                    raise ValueError(f"资源摘要与准备记录不同：{relative}")
                if item["sha256"].lower() == "ae41850737e1b5621204db6ffc2fdcb9c2229c5a52dea3f6cb019201c7238486":
                    change = scratch / "zxing-changes.txt"
                    change.write_text(
                        "LesPortal modified ZXing-C++ 3.0.2 to use relative diagnostic paths via #line "
                        "in ZXAlgorithms.h, QRDecoder.cpp and QRCodecMode.cpp.\n", encoding="utf-8")
                    add("licenses/zxing-changes.txt", change)
            notices = scratch / "third-party.json"
            write_json(notices, {"files": selected})
            add("licenses/third-party.json", notices)
        manifest["packageFiles"] = sorted(files, key=lambda f: f["path"])
        write_json(source / "manifest.json", manifest)
        bundle = scratch / "package"
        subprocess.run([binary_dir / "lesportal-sdk.exe", "package", source / "manifest.json",
                        binary_dir / manifest["entrypoint"], bundle], cwd=PLUGIN, check=True)
        ready = scratch / archive.name
        with zipfile.ZipFile(ready, "x", zipfile.ZIP_DEFLATED, compresslevel=6) as out:
            for path in sorted(bundle.rglob("*")):
                if path.is_file():
                    out.write(path, path.relative_to(bundle).as_posix())
        # Windows rename publishes on the same volume and refuses an existing destination.
        os.rename(ready, archive)
    print(f"{digest(archive)}  {archive}")
    return archive


def package_host(binary_dir, output):
    archive = output / "LesPortal-Host-win-x64.zip"
    if archive.exists():
        raise FileExistsError(archive)
    with tempfile.TemporaryDirectory(prefix=".host-", dir=output) as scratch:
        ready = Path(scratch) / archive.name
        with zipfile.ZipFile(ready, "x", zipfile.ZIP_DEFLATED, compresslevel=6) as out:
            out.write(binary_dir / "lesportal-host.exe", "lesportal-host.exe")
            out.write(ROOT / "LICENSE", "LICENSE")
        os.rename(ready, archive)
    print(f"{digest(archive)}  {archive}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--with-host", action="store_true", help="同时归档本次兼容 Host")
    parser.add_argument("--stage", choices=DESCRIPTIONS, type=int, action="append",
                        help="选择累计发行阶段，可多次指定；默认生成全部四期")
    parser.add_argument("--dev-version", help="与本次开发编译对应的版本，用于第四期完整包")
    parser.add_argument("--bin", type=Path, default=DEFAULT_BIN)
    parser.add_argument("--media", type=Path, default=DEFAULT_MEDIA)
    parser.add_argument("--licenses", type=Path, help="正式发行材料目录，含 LICENSE 和 THIRD-PARTY.zip，关闭本机自动投放")
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    if args.dev_version is not None and (
        args.stage != [max(DESCRIPTIONS)] or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+\+dev", args.dev_version)
    ):
        parser.error("--dev-version 需要 --stage 4，版本格式为 x.y.z+dev")
    # The SDK package step sees a generated manifest outside the source tree.
    sys.path.insert(0, str(ROOT / "scripts"))
    from release_build import check_sdk_ui, verify_artifact
    sdk = args.bin.resolve() / "lesportal-sdk.exe"
    check_sdk_ui(sdk, ROOT if args.with_host else PLUGIN)
    if args.with_host:
        verify_artifact(args.bin / "lesportal-host.exe", "lesportal-host", checker=sdk)
    template = json.loads((PLUGIN / "package/manifest.json").read_text(encoding="utf-8"))
    with (PLUGIN / "Cargo.toml").open("rb") as source:
        latest = tomllib.load(source)["package"]["version"]
    series, patch = template["version"].rsplit(".", 1)
    if series != "0.1" or not patch.isdecimal() or latest != f"0.{max(DESCRIPTIONS)}.{patch}":
        raise ValueError("第一期清单与完整版 Cargo 版本必须使用相同的发行补丁号")
    args.output.mkdir(parents=True, exist_ok=True)
    output = args.output.resolve()
    full_archive = None
    for stage in dict.fromkeys(args.stage or DESCRIPTIONS):
        manifest = dict(template, version=args.dev_version or f"0.{stage}.{patch}", description=DESCRIPTIONS[stage])
        archive = build_package(stage, manifest, args.bin.resolve(), args.media.resolve(), output, args.licenses)
        if stage == max(DESCRIPTIONS):
            full_archive = archive
    if args.with_host:
        package_host(args.bin.resolve(), output)
    # All stages share one ID. Only the legacy inbox accepts this unsigned
    # package, after every requested archive has succeeded.
    if (full_archive and not args.dev_version and args.licenses is None
            and output.parent == ROOT / "target/screenshot-releases"
            and (output.name == latest or output.name.endswith(f"-{latest}-win-x64"))):
        subprocess.run([sys.executable, "-X", "utf8", ROOT / "scripts/publish-local-plugin.py",
                        "--packaged", full_archive], check=True)


if __name__ == "__main__":
    main()
