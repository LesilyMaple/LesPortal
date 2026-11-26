"""从 VS x64 命令环境运行。只调用 M4 的无界面用例，不启动 Host 主程序。"""

import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "target/m4-build"
PACKAGES = ROOT / "target/m4-packages"
VERIFICATION = ROOT / "target/m4-verification"
TRIPLE = "x86_64-pc-windows-msvc"


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def check_archives(run):
    pointer = json.loads((PACKAGES / "LesPortal-M4-latest.json").read_text("utf-8-sig"))
    dist = (PACKAGES / pointer["directory"]).resolve()
    if pointer["milestone"] != "M4" or not dist.is_relative_to(PACKAGES):
        raise ValueError(f"无效的发行目录 {dist}")
    release = BUILD / "cargo" / TRIPLE / "release"
    manifest = ROOT / "examples/process-plugin/package/manifest.json"
    entry = json.loads(manifest.read_bytes())["entrypoint"]
    example = "LesPortal-Example-M4-win-x64.zip"
    expected = {
        "LesPortal-M4-win-x64.zip": {"lesportal-host.exe": release / "lesportal-host.exe"},
        example: {"manifest.json": manifest, entry: release / "lesportal-example.exe"},
    }
    if {f.name for f in dist.glob("*.zip")} != expected.keys():
        raise ValueError(f"M4 发布目录的 ZIP 清单异常 {dist}")
    archives = []
    for name, files in expected.items():
        archive = dist / name
        members = {}
        with zipfile.ZipFile(archive) as z:
            if sorted(z.namelist()) != sorted(files) or z.testzip() is not None:
                raise ValueError(f"ZIP 成员或 CRC 异常 {archive}")
            for member, source in files.items():
                data = z.read(member)
                if data != source.read_bytes():
                    raise ValueError(f"归档成员与构建输入不一致 {member}")
                members[member] = dict(bytes=len(data), sha256=sha256(data))
        archives.append(dict(path=str(archive), sha256=sha256(archive.read_bytes()), members=members))
    before = BUILD / "previous-releases.json"
    previous = {}
    if before.exists():
        for rel, digest in json.loads(before.read_text("utf8")).items():
            actual = sha256((ROOT / rel).read_bytes())
            if actual != digest:
                raise ValueError(f"旧版发行文件已变更 {rel}")
            previous[rel] = actual
    (run / "archives.json").write_text(
        json.dumps(dict(archives=archives, previous=previous), ensure_ascii=False, indent=2),
        encoding="utf8",
    )
    return dist / example


def main():
    VERIFICATION.mkdir(parents=True, exist_ok=True)
    run = Path(tempfile.mkdtemp(prefix="run-", dir=VERIFICATION))
    print(run, flush=True)
    tmp = run / "temp"
    tmp.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("LESPORTAL_")}
    package = check_archives(run)
    env.update(
        TEMP=str(tmp), TMP=str(tmp), LESPORTAL_M4_CASE_DIR=str(run),
        LESPORTAL_M4_EXAMPLE_ZIP=str(package),
    )
    command = [
        "cargo", "+1.98.1-x86_64-pc-windows-msvc", "test", "--manifest-path",
        str(ROOT / "Cargo.toml"), "-p", "lesportal-host", "--bin", "lesportal-host",
        "--locked", "--offline", "--release", "--target", TRIPLE,
        "--target-dir", str(BUILD / "cargo"), "-j", "6", "m4_",
        "--", "--include-ignored", "--nocapture", "--test-threads=1",
    ]
    with (run / "suite.log").open("wb") as log:
        result = subprocess.run(
            command, cwd=run, env=env, stdin=subprocess.DEVNULL,
            stdout=log, stderr=subprocess.STDOUT, creationflags=subprocess.CREATE_NO_WINDOW,
        )
    record = dict(command=command, cwd=str(run), system=platform.platform(),
                  temp=str(tmp), example=str(package), exit_code=result.returncode,
                  cargo_lock_sha256=sha256((ROOT / "Cargo.lock").read_bytes()))
    (run / "command.json").write_text(json.dumps(record, ensure_ascii=False, indent=2), "utf8")
    result.check_returncode()
    lines = (run / "suite.log").read_text("utf8", errors="replace").splitlines()
    summary = next(line for line in reversed(lines) if line.startswith("test result:"))
    if " 0 passed;" in summary:
        raise RuntimeError("没有匹配到 M4 验证用例")
    print(summary)


if __name__ == "__main__":
    main()
