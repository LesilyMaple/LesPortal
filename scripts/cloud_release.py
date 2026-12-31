"""Dispatch a reviewed Windows build and import only its authenticated binaries."""
import argparse
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

import cloud_build
import daily_install
import official_plugins
import publish_official as github
import release
import release_build as build

WORKFLOW = "cloud-build.yml"
PATH = ".github/workflows/" + WORKFLOW
REPO = github.REPO
HOST = "lesportal-host"


def reviewed_tree():
    if cloud_build.git("status", "--porcelain", "--untracked-files=all"):
        raise ValueError("请先审核并提交本次完整源码和版本。不会自动推送工作区。")
    installed = build._authority()
    if installed.parent.name != "lesportal-ui-trust":
        raise ValueError("签署端必须先安装独立审核的本机验证器。")
    build.check_ui()
    return cloud_build.git("rev-parse", "HEAD^{tree}").decode().strip()


def dispatch(tree, names):
    head = github.api("commits/main")
    if head["commit"]["tree"]["sha"] != tree:
        raise ValueError("公开 main 与本机 Git 树不一致。请先复核公开快照。")
    request = secrets.token_hex(12)
    github.gh("workflow", "run", WORKFLOW, "--ref", "main", "--repo", REPO, "--json",
              data=json.dumps(dict(request=request, plugins=",".join(names),
                                   endings=cloud_build.line_endings())).encode())
    for delay in (1, 2, 3, 5, 10, 15, 20):
        time.sleep(delay)
        runs = github.api(f"actions/workflows/{WORKFLOW}/runs?branch=main&event=workflow_dispatch")
        for run in runs["workflow_runs"]:
            if run["display_title"] == "Windows candidate " + request and run["head_sha"] == head["sha"]:
                print(run["html_url"], flush=True)
                return run["id"]
    raise ValueError("已提交构建，请在 Actions 查找 " + request + "，完成后用 --run 续接。")


def get_run(number, tree):
    run = github.api(f"actions/runs/{number}")
    commit = run["head_sha"]
    if (run["id"] != number or run["path"] != PATH or run["head_branch"] != "main"
            or run["event"] != "workflow_dispatch" or run["head_repository"]["full_name"] != REPO
            or run["status"] != "completed" or run["conclusion"] != "success"
            or not re.fullmatch("[a-f0-9]{40}", commit) or github.api(f"git/commits/{commit}")["tree"]["sha"] != tree):
        raise ValueError("需要已通过的主仓库 main 手动构建，本机须与该提交的 Git 树完全一致。")
    return dict(format=1, commit=commit, tree=tree, run=str(number), attempt=str(run["run_attempt"]))


def _unique(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("Repeated JSON field")
    return obj


def read_candidate(archive, directory, expected, checker=None):
    """Do not extract arbitrary member paths, load a remote checker or run a remote signer."""
    checker = checker or build._authority().parent / "lesportal-ui-lint.exe"
    if not build._current_checker(checker):
        raise ValueError("本机校验工具需要先更新")
    allowed = set(cloud_build.packages([folder.name for folder, _, _ in official_plugins.discover([]).values()]))
    with zipfile.ZipFile(archive) as z:
        members = set(z.namelist())
        if len(members) != len(z.infolist()) or z.getinfo("metadata.json").file_size > 1024:
            raise ValueError("Invalid candidate layout")
        actual = json.loads(z.read("metadata.json"), object_pairs_hook=_unique)
        if actual != expected or type(actual["format"]) is not int:
            raise ValueError("云端归档与构建记录不符")
        names = {name for name in allowed if name + ".exe" in members}
        if not {HOST, "lesportal-sdk"} <= names:
            raise ValueError("缺少主程序或 SDK")
        valid = {"metadata.json"}
        for name in sorted(names):
            filename = name + ".exe"
            exe = directory / filename
            if not 0 < z.getinfo(filename).file_size <= 128 * 1024 * 1024:
                raise ValueError(filename)
            with z.open(filename) as src, exe.open("xb") as dst:
                shutil.copyfileobj(src, dst)
            digest = official_plugins.digest(exe)
            proof = build.receipt_path(digest)
            if z.getinfo(proof.as_posix()).file_size > 4096:
                raise ValueError(filename)
            raw = z.read(proof.as_posix())
            doc = json.loads(raw, object_pairs_hook=_unique)
            inputs = subprocess.check_output([checker, "artifact-inputs", build.ROOT, name]).decode().strip()
            stamp = f"LesPortal.UI/2\n{name}\n{name}\n{inputs}\n".encode()
            with exe.open("rb") as stream:
                if (type(doc["format"]) is not int or doc["format"] != 4 or doc["runtime"] != "UI018=pass"
                        or doc["package"] != name or doc["bin"] != name or doc["sha256"] != digest
                        or not re.fullmatch("[0-9a-f]{64}", inputs) or doc["inputs"] != inputs
                        or "publisherSignature" in doc or not build._read_only_stamp(stream, b".lpui\0\0\0", stamp)):
                    raise ValueError(f"错误的云端编译回执或 .lpui 节：{name}")
            (directory / proof).parent.mkdir(exist_ok=True)
            (directory / proof).write_bytes(raw)
            valid.update([filename, proof.as_posix()])
        if members != valid:
            raise ValueError("Unexpected candidate files")
    return names


def check_release_gates(commit):
    runs = github.api(f"actions/workflows/ui-lint.yml/runs?head_sha={commit}&branch=main")["workflow_runs"]
    latest = max((run for run in runs if run["head_sha"] == commit
                  and run["event"] in ("push", "workflow_dispatch")), key=lambda run: run["id"], default=None)
    if not latest or latest["conclusion"] != "success":
        raise ValueError("请先通过同一提交的 UI 和五类独立模板检查。")
    statuses = github.api(f"commits/{commit}/statuses?per_page=100")
    policy = next((s for s in statuses if s["context"] == "lesportal/ui-policy"), None)
    if not policy or policy["state"] != "success" or policy["creator"]["login"] != "github-actions[bot]":
        raise ValueError("请先通过同一提交的 UI 策略审批检查。")


def import_run(number, tree, temp, *, formal=False):
    meta = get_run(number, tree)
    if formal:
        check_release_gates(meta["commit"])
    github.gh("run", "download", str(number), "--repo", REPO, "--name", "candidate-" + meta["attempt"],
              "--dir", temp / "download")
    archive = temp / "download/windows-candidate.zip"
    if archive.is_symlink() or not archive.is_file() or archive.stat().st_size > 512 * 1024 * 1024:
        raise ValueError("Invalid Actions artifact")
    directory = temp / "release"
    directory.mkdir()
    names = read_candidate(archive, directory, meta)
    # The protected signing helper performs gh attestation verify itself, re-reads
    # the ZIP and validates all original v4 signatures before opening any key.
    subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                    "-File", build.ROOT / "scripts/Endorse-CloudBuild.ps1", "-Archive", archive,
                    "-Directory", directory, "-Commit", meta["commit"]], cwd=build.ROOT, check=True)
    for name in sorted(names):
        build.verify_artifact(directory / (name + ".exe"), name, checker=build._authority().parent / "lesportal-ui-lint.exe",
                              publisher=True)
    if reviewed_tree() != tree:
        raise ValueError("签署期间工作区发生变更")
    print(f"来源、编译回执和发布加签核对完成，{len(names)} 个程序。", flush=True)
    return directory


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    origin = parser.add_mutually_exclusive_group()
    origin.add_argument("--dispatch-only", action="store_true", help="只触发构建，稍后通过 --run 续接")
    origin.add_argument("--run", type=int, help="同一源码树上已成功的 Actions run ID")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--daily", action="store_true", help="投放已升版的 Fast 主程序和指定插件")
    action.add_argument("--prepare", action="store_true", help="制作正式候选批次，不发布")
    action.add_argument("--publish", action="store_true", help="明确发布到 GitHub")
    parser.add_argument("--plugin", action="append", default=[], help="日常投放的插件目录名，可重复传入")
    parser.add_argument("--notes")
    parser.add_argument("--no-deploy", action="store_true")
    args = parser.parse_args()
    if args.dispatch_only and (args.daily or args.prepare or args.publish):
        parser.error("--dispatch-only 不能同时指定投放、准备或发布")
    if (args.notes or args.no_deploy) and not (args.prepare or args.publish):
        parser.error("--notes 和 --no-deploy 仅用于正式批次")
    if args.daily and not daily_install.configured():
        parser.error("未配置 Fast 日常交付")
    if (args.prepare or args.publish) and args.plugin:
        parser.error("正式发行按版本自动选择插件")
    if args.plugin:
        official_plugins.discover(args.plugin)
    names = args.plugin if args.plugin or args.daily else ["all"]
    os.environ["GH_PROMPT_DISABLED"] = "1"
    tree = reviewed_tree()
    number = args.run or dispatch(tree, names)
    if args.dispatch_only:
        return
    if not args.run:
        subprocess.run(["gh", "run", "watch", str(number), "--repo", REPO, "--interval", "30",
                        "--exit-status", "--compact"], check=True)
    parent = build.ROOT / "target/cloud-builds"
    parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=parent) as temp:
        binaries = import_run(number, tree, Path(temp), formal=args.prepare or args.publish)
        build.use_cloud_binaries(binaries)
        if args.daily:
            sys.argv = ["daily_install.py", "--build", *(v for name in args.plugin for v in ("--plugin", name))]
            daily_install.main()
            daily_install.check_installation()
        elif args.prepare or args.publish:
            sys.argv = ["release.py", "--publish" if args.publish else "--prepare"]
            if args.notes:
                sys.argv.extend(["--notes", args.notes])
            if args.no_deploy or not daily_install.configured():
                sys.argv.append("--no-deploy")
            release.main()


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, RuntimeError, OSError, zipfile.BadZipFile, subprocess.CalledProcessError) as exc:
        sys.exit(f"云端交付停止：{exc}")
