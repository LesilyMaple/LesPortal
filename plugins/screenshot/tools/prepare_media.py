"""Prepare versioned offline assets for the screenshot plugin using Python 3.11 and MSVC.

Run from any directory with python plugins/screenshot/tools/prepare_media.py.
The build-only downloads and outputs stay under target/screenshot-third-party.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.request import Request, urlopen
from zipfile import ZipFile
from xml.etree import ElementTree


TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parents[2]
BUILD = ROOT / "target" / "screenshot-third-party"
PACKAGE = BUILD / "package"
ASSET = PACKAGE / "assets" / "media"
LEGACY = ROOT.parent / "LesTool" / "src" / "Plugins" / "LesTool.Plugin.Screenshot" / "assets" / "models" / "v5"
NUGET = Path(os.environ.get("NUGET_PACKAGES", Path.home() / ".nuget" / "packages"))
ZX_URL = "https://github.com/zxing-cpp/zxing-cpp"
ZX_COMMIT = "8dd1cf5c4fd6fb6211bb96713db926ac6f2cf825"
ORT_URL = "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.29.0/microsoft.ml.onnxruntime.1.29.0.nupkg"
ORT_SHA = "4557021fec4da3924e2e12ff44b1cc50b176de0d2c5c7daa89ab11c208b3a454"
MODEL_URL = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/"
MODEL_NOTICE = "https://raw.githubusercontent.com/BobLd/RapidOcrNet/9d1f9f1f6c3ec6f0da123a420842390de9b97268/"
FF_URL = "https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.0.2-essentials_build.zip"
FF_SHA = "60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba"
VC_VERSION = "14.44.35112"
VC_URL = "https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution"
VC_LICENSE = "https://visualstudio.microsoft.com/wp-content/uploads/2021/09/Visual-C-Runtime-2015-2022-License-1.docx"
VC_FILES = {
    "msvcp140.dll": "1e2e2bcb916931f0ee6d0a567212511244e7442da574757c331c1b91087f2a0f",
    "msvcp140_1.dll": "c5ffd092ad78cbdde657e767af94eb2e83e4736c7558282e3571c9ccad85ca29",
    "vcruntime140.dll": "60b813f8b87ff4fa344f081c163c1a2234b5e3e41f748721c28fbdecbcfecb8a",
    "vcruntime140_1.dll": "e30b3f4979b63b50438d061858c9cde962f4494e585c627a11c98b6c5b7b2592",
}
MODELS = [
    ("ch_PP-OCRv5_mobile_det.onnx", "onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", "4d97c44a20d30a81aad087d6a396b08f786c4635742afc391f6621f5c6ae78ae"),
    ("ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", "onnx/PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", "54379ae5174d026780215fc748a7f31910dee36818e63d49e17dc598ecc82df7"),
    ("ch_PP-OCRv5_rec_mobile.onnx", "onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx", "5825fc7ebf84ae7a412be049820b4d86d77620f204a041697b0494669b1742c5"),
    ("ppocrv5_dict.txt", "paddle/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile/ppocrv5_dict.txt", "d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b"),
]


def digest(file):
    with file.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def obtain(name, url, expected, alternatives=()):
    cached = BUILD / name
    for existing in (cached, *alternatives):
        if existing.is_file() and digest(existing) == expected:
            return existing
    with tempfile.NamedTemporaryFile(dir=BUILD, delete=False) as staging:
        temp = Path(staging.name)
        try:
            with urlopen(Request(url, headers={"User-Agent": "LesPortal-resource-builder"}), timeout=120) as response:
                shutil.copyfileobj(response, staging)
        except BaseException:
            staging.close()
            temp.unlink(missing_ok=True)
            raise
    try:
        if digest(temp) != expected:
            raise ValueError(f"{name} upstream SHA-256 does not match {expected}")
        temp.replace(cached)
    finally:
        temp.unlink(missing_ok=True)
    return cached


def unpack_ort():
    filename = ORT_URL.rsplit("/", 1)[1]
    cached = NUGET / "microsoft.ml.onnxruntime" / "1.29.0" / filename
    nupkg = obtain(filename, ORT_URL, ORT_SHA, [cached])
    dest = BUILD / "onnxruntime-1.29.0"
    with ZipFile(nupkg) as package:
        for name in package.namelist():
            if name in {"LICENSE", "ThirdPartyNotices.txt"} or name.startswith(("build/native/include/", "runtimes/win-x64/native/")):
                package.extract(name, dest)
    return dest


def build_helpers(ort):
    zxing = BUILD / "zxing-cpp"
    if not zxing.exists():
        subprocess.run(["git", "clone", "--depth", "1", "--branch", "v3.0.2", ZX_URL, zxing], check=True)
    def git(*args):
        return subprocess.check_output(["git", "-C", zxing, *args], text=True).strip()
    if git("rev-parse", "HEAD") != ZX_COMMIT or git("status", "--porcelain", "--untracked-files=all"):
        raise ValueError("ZXing-C++ source is not the pinned, clean v3.0.2 checkout")
    out = BUILD / "vision-build"
    subprocess.run(["cmake", "-S", TOOLS / "vision", "-B", out, "-A", "x64",
                    f"-DZXING_SOURCE={zxing.as_posix()}", f"-DORT_ROOT={ort.as_posix()}"], check=True)
    subprocess.run(["cmake", "--build", out, "--config", "Release", "--parallel", "4"], check=True)
    return out / "Release", zxing


def redist_dir():
    override = os.environ.get("LESPORTAL_VC_REDIST")
    if override:
        return Path(override)
    vswhere = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
    installed = subprocess.check_output([vswhere, "-all", "-products", "*", "-property", "installationPath", "-utf8"], encoding="utf-8")
    for location in installed.splitlines():
        crt = Path(location) / "VC" / "Redist" / "MSVC" / VC_VERSION / "x64" / "Microsoft.VC143.CRT"
        if crt.is_dir():
            return crt
    raise RuntimeError(f"Install VS 2022 VC143 redist {VC_VERSION}, or set LESPORTAL_VC_REDIST to its Microsoft.VC143.CRT folder")


def main():
    BUILD.mkdir(parents=True, exist_ok=True)
    ASSET.mkdir(parents=True, exist_ok=True)
    ort = unpack_ort()
    binaries, zxing = build_helpers(ort)
    rows = []

    def install(name, src, group, version, source, license):
        target = ASSET / name
        target.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(src, bytes):
            target.write_bytes(src)
        else:
            shutil.copyfile(src, target)
        rows.append({"path": target.relative_to(PACKAGE).as_posix(), "group": group, "version": version,
                     "source": source, "license": license, "sha256": digest(target), "bytes": target.stat().st_size})

    for name in ("screenshot-ocr", "screenshot-qr", "screenshot-displays"):
        group = "recording" if name == "screenshot-displays" else "recognition"
        lic = "MIT AND Apache-2.0" if name == "screenshot-qr" else "MIT"
        install(name + ".exe", binaries / (name + ".exe"), group,
                "0.4.7" if name == "screenshot-qr" else "0.4.0", "LesPortal/plugins/screenshot/tools/vision", lic)
    install("licenses/zxing-cpp.txt", zxing / "LICENSE", "recognition", "3.0.2", ZX_URL + "/tree/" + ZX_COMMIT, "Apache-2.0")
    for name in ("onnxruntime.dll", "onnxruntime_providers_shared.dll"):
        install(name, ort / "runtimes/win-x64/native" / name, "recognition", "1.29.0", ORT_URL, "MIT")
    for source, name in (("LICENSE", "onnxruntime.txt"), ("ThirdPartyNotices.txt", "onnxruntime-third-party.txt")):
        install("licenses/" + name, ort / source, "recognition", "1.29.0", ORT_URL, "MIT and bundled notices")
    for name, suffix, sha in MODELS:
        url = MODEL_URL + suffix
        candidates = [LEGACY / name, NUGET / "rapidocrnet" / "4.2.0" / "models" / "v5" / name]
        path = obtain(name, url, sha, candidates)
        install("models/" + name, path, "recognition", "PP-OCRv5 (RapidOCR v3.10.0)", url, "Apache-2.0")
    for name, sha in [("LICENSE.txt", "1eb85fc97224598dad1852b5d6483bbcf0aa8608790dcc657a5a2a761ae9c8c6"),
                      ("NOTICE.txt", "f68895f97dadd67b3a85ef1f7c1cbb15899b161f02bf120fa9a9c28c1620d4eb")]:
        # Git for Windows may check a file out with CRLF, whereas GitHub serves LF.
        local = BUILD / "rapidocr-src" / name
        url = MODEL_NOTICE + name
        if local.is_file() and digest(local) == sha:
            data = local.read_bytes()
        else:
            with urlopen(url, timeout=60) as response:
                data = response.read()
            variants = [data, data.replace(b"\r\n", b"\n"), data.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")]
            matching = [raw for raw in variants if hashlib.sha256(raw).hexdigest() == sha]
            if not matching:
                raise ValueError(f"Invalid model notice: {name}")
            data = matching[0]
        install("licenses/ppocr-" + name.lower(), data, "recognition", "PP-OCRv5", url, "Apache-2.0")
    crt = redist_dir()
    for name, expected in VC_FILES.items():
        src = crt / name
        if digest(src) != expected:
            raise ValueError(f"Wrong VS redistributable version for {name}")
        install(name, src, "recognition", VC_VERSION, VC_URL, "Microsoft Visual C++ Runtime license")
    license_doc = obtain("msvc-runtime-license.docx", VC_LICENSE, "f1e3d56ceb2ad68aae0711b910375009e651ac5530fa0760f0dea6e81e54fae1")
    with ZipFile(license_doc) as doc:
        doc_xml = ElementTree.fromstring(doc.read("word/document.xml"))
    ns = {"w": "http://schemas.openxmlformats.org/wordprocessingml/2006/main"}
    paragraphs = ["".join(t.text or "" for t in p.findall(".//w:t", ns)) for p in doc_xml.findall(".//w:p", ns)]
    text = (VC_LICENSE + "\n\n" + "\n".join(paragraphs) + "\n").encode("utf-8")
    install("licenses/msvc-runtime.txt", text, "recognition", VC_VERSION, VC_LICENSE, "Microsoft Visual C++ Runtime license")
    archive = obtain("ffmpeg-9.0.2.zip", FF_URL, FF_SHA)
    with ZipFile(archive) as vendor:
        for member, name in [("bin/ffmpeg.exe", "ffmpeg.exe"), ("LICENSE", "licenses/ffmpeg-gplv3.txt"),
                             ("README.txt", "licenses/ffmpeg-build-and-source.txt")]:
            data = vendor.read("ffmpeg-9.0.2-essentials_build/" + member)
            if name == "ffmpeg.exe" and hashlib.sha256(data).hexdigest() != "3256173f3f8bffd7df12227c68adf68025edb1832273a9530688a7bb1ed8edec":
                raise ValueError("Wrong FFmpeg binary")
            install(name, data, "recording", "9.0.2 essentials", FF_URL, "GPL-3.0-or-later")
    rows.sort(key=lambda row: row["path"])
    index = PACKAGE / "media-index.json"
    index.write_text(json.dumps({"files": rows}, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(rows)} checked assets · {index}")


if __name__ == "__main__":
    main()
