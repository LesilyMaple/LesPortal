"""Make independently installable Windows packages with the production SDK."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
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
    4: "截图、标注、钉图、离线文字与二维码识别、滚动长截图和 MP4 区域录屏。",
}


def digest(file):
    with file.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def build_package(phase, manifest, binary_dir, media_dir, target):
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
        if phase >= 2:
            inventory = json.loads((media_dir / "media-index.json").read_text(encoding="utf-8"))
            selected = [f for f in inventory["files"]
                        if f["group"] == "recognition" or phase == 4 and f["group"] == "recording"]
            names = {f["path"] for f in selected}
            tools = {f"assets/media/{name}" for name in (
                "screenshot-ocr.exe", "screenshot-qr.exe", "onnxruntime.dll",
                "onnxruntime_providers_shared.dll", "models/ch_PP-OCRv5_mobile_det.onnx",
                "models/ch_PP-OCRv5_rec_mobile.onnx", "models/ppocrv5_dict.txt",
                "models/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
            )}
            if phase == 4:
                tools.update(("assets/media/ffmpeg.exe", "assets/media/screenshot-displays.exe"))
            if not tools.issubset(names):
                raise ValueError("媒体资源索引缺少当前阶段的程序")
            for item in selected:
                relative = item["path"]
                path = Path(relative)
                if path.is_absolute() or path.drive or ".." in path.parts:
                    raise ValueError(f"非法资源路径：{relative}")
                add(relative, media_dir / path)
                if files[-1]["sha256"] != item["sha256"].lower():
                    raise ValueError(f"资源摘要与准备记录不同：{relative}")
            notices = scratch / "third-party.json"
            write_json(notices, {"files": selected})
            add("licenses/third-party.json", notices)
        manifest["packageFiles"] = sorted(files, key=lambda f: f["path"])
        write_json(source / "manifest.json", manifest)
        bundle = scratch / "package"
        subprocess.run([binary_dir / "lesportal-sdk.exe", "package", source / "manifest.json",
                        binary_dir / manifest["entrypoint"], bundle], check=True)
        ready = scratch / archive.name
        with zipfile.ZipFile(ready, "x", zipfile.ZIP_DEFLATED, compresslevel=6) as out:
            for path in sorted(bundle.rglob("*")):
                if path.is_file():
                    out.write(path, path.relative_to(bundle).as_posix())
        # Windows rename publishes on the same volume and refuses an existing destination.
        os.rename(ready, archive)
    print(f"{digest(archive)}  {archive}")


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
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    if args.dev_version is not None and (
        args.stage != [max(DESCRIPTIONS)] or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+\+dev", args.dev_version)
    ):
        parser.error("--dev-version 需要 --stage 4，版本格式为 x.y.z+dev")
    template = json.loads((PLUGIN / "package/manifest.json").read_text(encoding="utf-8"))
    with (PLUGIN / "Cargo.toml").open("rb") as source:
        latest = tomllib.load(source)["package"]["version"]
    series, patch = template["version"].rsplit(".", 1)
    if series != "0.1" or not patch.isdecimal() or latest != f"0.{max(DESCRIPTIONS)}.{patch}":
        raise ValueError("第一期清单与完整版 Cargo 版本必须使用相同的发行补丁号")
    args.output.mkdir(parents=True, exist_ok=True)
    for stage in dict.fromkeys(args.stage or DESCRIPTIONS):
        manifest = dict(template, version=args.dev_version or f"0.{stage}.{patch}", description=DESCRIPTIONS[stage])
        build_package(stage, manifest, args.bin.resolve(), args.media.resolve(), args.output.resolve())
    if args.with_host:
        package_host(args.bin.resolve(), args.output.resolve())


if __name__ == "__main__":
    main()
