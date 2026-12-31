"""在 VS x64 命令环境中验证冻结的 M4 发行物或当前工作区。"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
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
    # The release pointer of a frozen, pre-license M4 generation lacks this field.
    if "hostLicense" in pointer:
        if pointer["hostLicense"] != "LICENSE":
            raise ValueError("M4 发行指针的 Host 许可证名称异常")
        expected["LesPortal-M4-win-x64.zip"]["LICENSE"] = ROOT / "LICENSE"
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


def workspace_example(run):
    manifest = ROOT / "examples/process-plugin/package/manifest.json"
    entry = json.loads(manifest.read_bytes())["entrypoint"]
    executable = BUILD / "cargo" / TRIPLE / "release" / entry
    package = run / "example.zip"
    with zipfile.ZipFile(package, "w", zipfile.ZIP_DEFLATED, compresslevel=1) as archive:
        archive.write(manifest, "manifest.json")
        archive.write(executable, entry)
    return package


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", action="store_true", help="使用当前 Release 示例运行整个工作区，含隔离发行用例")
    parser.add_argument("--case-root", type=Path, help="为本次隔离用例选择较短的本地目录，例如 D:\\lp-qa")
    args = parser.parse_args()
    workspace = args.workspace
    verification = (args.case_root or (ROOT / "target/workspace-verification" if workspace else VERIFICATION)).resolve()
    verification.mkdir(parents=True, exist_ok=True)
    run = Path(tempfile.mkdtemp(prefix="run-", dir=verification))
    print(run, flush=True)
    tmp = run / "temp"
    tmp.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("LESPORTAL_")}
    package = workspace_example(run) if workspace else check_archives(run)
    env.update(
        TEMP=str(tmp), TMP=str(tmp), LESPORTAL_M4_CASE_DIR=str(run),
        LESPORTAL_M4_EXAMPLE_ZIP=str(package),
    )
    command = [
        "cargo", "+1.100.1-x86_64-pc-windows-msvc", "test", "--manifest-path",
        str(ROOT / "Cargo.toml"),
        *(["--workspace"] if workspace else ["-p", "lesportal-host", "--bin", "lesportal-host"]),
        "--locked", "--offline", "--release", "--target", TRIPLE,
        "--target-dir", str(BUILD / "cargo"), "-j", "6", *([] if workspace else ["m4_"]),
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
    passed = sum(int(m[1]) for line in lines if (m := re.match(r"test result: ok\. (\d+) passed;", line)))
    if not passed:
        raise RuntimeError("没有匹配到验证用例")
    print(f"{passed} 项通过，日志 {run / 'suite.log'}")


if __name__ == "__main__":
    main()
