"""Build and update the opted-in public standalone installation, without publishing."""
import argparse
from contextlib import closing, contextmanager
import ctypes
import hashlib
import json
import msvcrt
import os
from pathlib import Path
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import zipfile

from host_catalog import HOST_INDEX, read_host_index, version_key
import official_plugins as plugins
from package_windows import host_version
from portable_host import check_member, workstation_paths
from release_build import CARGO, ROOT, build_release, build_signing_tools, check_ui, verify_artifact
from release_local import daily_primary, hosts_for, local_build, restart_host, _stop_host
import sync_official


CONFIG = ROOT / ".lesportal-daily.json"
EXE = "LesPortal.exe"
BUILD_EXE = "lesportal-host.exe"
DATABASE = "Data/Platform/platform.sqlite"
BUNDLE = "App/Bundled"
UPDATER = "App/Runtime/host-update"
BACKGROUND_MARKER = b"LesPortal.Host.Background.v1"


def configured():
    return os.path.lexists(CONFIG)


def _regular(path):
    if (not path.is_absolute() or path.resolve(strict=True) != path or
            any(p.stat().st_file_attributes & 0x400 for p in (path, *path.parents))):
        raise ValueError(f"路径存在重定向或不是绝对路径：{path}")
    return path


def _read(path):
    if _regular(path).stat().st_size > 128 * 1024:
        raise ValueError(f"配置文件过大：{path}")
    return json.loads(path.read_bytes())


def program_dir():
    folder = _regular(Path(_read(CONFIG)["program"]))
    if folder.is_relative_to(ROOT) or not _regular(folder / EXE).is_file():
        raise ValueError("请为日常免安装版指定工作区外的独立目录。")
    return folder


def profile_dir():
    program = program_dir()
    default = program / "UserData"
    marker = program / "App/location.json"
    root = default
    if os.path.lexists(marker):
        if _regular(marker).stat().st_nlink != 1:
            raise ValueError("数据目录配置文件有多个硬链接。")
        state = _read(marker)
        if (set(state) != {"version", "profile"} or type(state["version"]) is not int
                or state["version"] != 1 or not isinstance(state["profile"], str)):
            raise ValueError("无法识别免安装版的数据位置配置。")
        root = Path(state["profile"].removeprefix("\\\\?\\"))
    if (not root.is_absolute() or root.parent == root or len(root.drive) != 2
            or ".." in root.parts or ctypes.windll.kernel32.GetDriveTypeW(root.anchor) not in (2, 3)):
        raise ValueError("数据目录必须是本机磁盘或移动磁盘上的独立目录。")
    if root != default and (root.is_relative_to(program) or program.is_relative_to(root)):
        raise ValueError("自定义资料库不能与程序目录重叠。")
    parents = [p for p in (root, *root.parents) if p.parent != p]
    if (any(os.path.lexists(p / DATABASE) for p in parents[1:])
            or any(os.path.lexists(p / entry) for p in parents if p != program
                   for entry in (EXE, "lesportal-debug.exe", "lesportal-desktop.exe"))):
        raise ValueError("不能向其他版本的程序目录或数据目录投放。")
    if root == default and not os.path.lexists(marker) and not os.path.lexists(root):
        return root
    _regular(root)
    if os.path.lexists(marker) or any(os.path.lexists(root / d) for d in ("Plugins", "Updates", "Data")):
        if _regular(root / DATABASE).stat().st_nlink != 1:
            raise ValueError("平台数据库有多个硬链接。")
    return root


def _record(version, checksum):
    state = dict(program=str(program_dir()), version=version, sha256=checksum)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        out = Path(tmp) / CONFIG.name
        out.write_text(json.dumps(state, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        out.replace(CONFIG)


def _identify():
    state = _read(CONFIG)
    exe = program_dir() / EXE
    version_key(state["version"])
    if plugins.digest(exe) != state["sha256"]:
        raise ValueError("日常程序已由其他流程更新。用 --record-update 和同版已签名的主程序更新 ZIP 核对后再部署。")
    return exe, state


def _record_update(archive):
    """An in-app upgrade was installed independently. Never execute an unknown EXE."""
    doc = read_host_index((archive.parent / HOST_INDEX).read_bytes())
    spec, = [a for a in doc["assets"] if a["edition"] == "standalone"]
    if (archive.name != spec["filename"] or plugins.digest(archive) != spec["sha256"]
            or version_key(doc["version"]) < version_key(_read(CONFIG)["version"])):
        raise ValueError("更新包与签名目录不符或比已记录版本更旧。")
    with zipfile.ZipFile(archive) as package:
        checksum = hashlib.sha256(package.read(EXE)).hexdigest()
    if plugins.digest(program_dir() / EXE) != checksum:
        raise ValueError("更新包与已安装程序不一致。")
    _record(doc["version"], checksum)


@contextmanager
def _lock(path):
    # Non-blocking byte-range lock also conflicts with the Host's whole-file locks.
    _regular(path.parent.parent)
    path.parent.mkdir(exist_ok=True)
    _regular(path.parent)
    if os.path.lexists(path):
        _regular(path)
    with path.open("a+b") as stream:
        stream.seek(0)
        msvcrt.locking(stream.fileno(), msvcrt.LK_NBLCK, 1)
        yield


def _backup_directory(program, profile):
    # Keep backups outside the portable tree and any custom library.
    root = program.parent / "LesPortal-Backups"
    if any(root.is_relative_to(path) or path.is_relative_to(root) for path in (program, profile)):
        raise ValueError("日常备份目录必须与程序目录和数据目录分离。")
    if os.path.lexists(root):
        _regular(root)
    folder = root / ("previous-" + secrets.token_hex(12))
    # Python 3.11.6 ignores mkdir(0o700) on Windows. Supply the protected
    # DACL at creation, check existing roots without changing their ACLs,
    # and fail before stopping the Host or writing any private data.
    script = r"""
$ErrorActionPreference = 'Stop'
$user = [Security.Principal.WindowsIdentity]::GetCurrent().User
$system = [Security.Principal.SecurityIdentifier]::new('S-1-5-18')
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetOwner($user)
$acl.SetAccessRuleProtection($true, $false)
foreach ($who in $user, $system) {
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        $who, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
}
foreach ($path in $env:LP_BACKUP_ROOT, $env:LP_BACKUP_FOLDER) {
    $dir = [IO.DirectoryInfo]::new($path)
    if (!$dir.Exists) { $dir.Create($acl) }
    elseif ($path -eq $env:LP_BACKUP_FOLDER) { throw 'Backup folder already exists' }
    $dir.Refresh()
    if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Redirected backup path' }
    $actual = $dir.GetAccessControl()
    $rules = $actual.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
    if (!$actual.AreAccessRulesProtected -or $actual.GetOwner([Security.Principal.SecurityIdentifier]) -ne $user -or
        $rules.Count -ne 2 -or $user -notin $rules.IdentityReference -or $system -notin $rules.IdentityReference) {
        throw 'Expected a private backup directory for this user and SYSTEM'
    }
    foreach ($rule in $rules) {
        if ($rule.AccessControlType -ne 'Allow' -or $rule.FileSystemRights -ne 'FullControl' -or
            $rule.InheritanceFlags -ne 'ContainerInherit, ObjectInherit' -or $rule.PropagationFlags -ne 'None') {
            throw 'Invalid backup access rule'
        }
    }
}
"""
    subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script],
                   env={**os.environ, "LP_BACKUP_ROOT": str(root), "LP_BACKUP_FOLDER": str(folder)},
                   creationflags=subprocess.CREATE_NO_WINDOW, check=True)
    return _regular(folder)


def _backup(exe, profile, state, folder):
    _regular(folder)
    saved = folder / EXE
    shutil.copy2(exe, saved)
    if plugins.digest(saved) != state["sha256"]:
        raise ValueError("原程序备份校验失败。")
    database = profile / DATABASE
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as src, \
            closing(sqlite3.connect(folder / "platform.sqlite")) as dst:
        src.backup(dst)
        if dst.execute("PRAGMA quick_check(1)").fetchone() != ("ok",):
            raise ValueError("平台数据库备份未通过检查。")
    (folder / "deployment.json").write_text(json.dumps(dict(state, profile=str(profile))), encoding="utf-8")


def _replace(source, exe, expected):
    with tempfile.TemporaryDirectory(prefix=".daily-", dir=exe.parent) as tmp:
        candidate = Path(tmp) / EXE
        shutil.copyfile(source, candidate)
        if plugins.digest(candidate) != expected:
            raise ValueError("程序暂存校验失败。")
        candidate.replace(exe)
    if plugins.digest(exe) != expected:
        raise ValueError("日常程序回读校验失败。")


def _background_blocker(binary):
    if BACKGROUND_MARKER not in binary.read_bytes():
        return "此版本不支持后台恢复"
    return None


def _wait_for_exit(exe):
    # The same executable may still be releasing its helper after the Host
    # exited. Never send a quit message to a helper or relaunch one directly.
    deadline = time.monotonic() + 5
    while hosts_for(exe):
        if time.monotonic() >= deadline:
            raise RuntimeError("日常主程序或输入助手尚未退出，已停止投放。")
        time.sleep(0.1)


def _restore_background(restart, profile, expected):
    argv, cwd = restart
    exe = Path(argv[0])
    if _identify() != (exe, expected) or profile_dir() != profile:
        raise RuntimeError("程序或数据位置变化，未自动重启 LesPortal。")
    if reason := _background_blocker(exe):
        raise RuntimeError(f"{reason}，未自动重启 LesPortal。请方便时手动启动。")
    restart_host([argv[0], "--background"], cwd)


def _install(exe, state, host, checksum, version, profile, backup):
    active = hosts_for(exe)
    restart = None
    if active:
        if reason := _background_blocker(host):
            raise RuntimeError(f"{reason}。已保留运行状态，请从托盘退出后再投放。")
        primary = daily_primary(active)
        if primary:
            restart = _stop_host(*primary)
    changed = False
    try:
        if active:
            _wait_for_exit(exe)
        with _lock(exe.parent / UPDATER / "update.lock"), \
                _lock(profile / "Data/Platform/host.lock"):
            if hosts_for(exe) or profile_dir() != profile or _identify() != (exe, state):
                raise RuntimeError("部署期间程序或数据位置变化。")
            if ((exe.parent / UPDATER / "pending").exists()
                    or (profile / "Data/Platform/host-update.pending").exists()):
                raise RuntimeError("应用内升级尚未结束，请先完成恢复。")
            _backup(exe, profile, state, backup)
            changed = True
            _replace(host, exe, checksum)
            _record(version, checksum)
        if restart:
            _restore_background(restart, profile, dict(state, version=version, sha256=checksum))
    except Exception:
        if hosts_for(exe):
            raise RuntimeError(f"程序仍在运行，未强制结束。请核对部署及备份目录 {backup}")
        if changed:
            _replace(backup / EXE, exe, state["sha256"])
            _record(state["version"], state["sha256"])
            print(f"已还原旧程序。数据库备份保存在 {backup}，未覆盖当前数据。", file=sys.stderr)
        if restart:
            try:
                _restore_background(restart, profile, state)
            except Exception as error:
                print(f"原程序未能自动恢复：{error}", file=sys.stderr)
        raise
    print(f"已更新 {exe}，版本 {version}，SHA-256 {checksum}，上次程序及平台库备份 {backup}")


def _check_public(host):
    if host.name != BUILD_EXE or host.parent.name != "release":
        raise ValueError("需要公开免安装版的 Release 产物和对应证明。")
    check_ui(host.parent)
    verify_artifact(host, "lesportal-host", publisher=True)
    check_member(host, EXE, workstation_paths(ROOT / "scripts/portable-plugins.json", host.parent))
    binary = host.read_bytes()
    private = (b"dict.youdao.com", b"fanyi.youdao.com", b"YOUDAO_",
               "有道词典".encode(), "有道词典".encode("utf-16le"))
    if b"--apply-host-update" not in binary or any(marker in binary for marker in private):
        raise ValueError("主程序缺少公开更新入口或含自用翻译，请用 public-release 构建。")


def deploy(host: Path | None, snapshot: Path | None):
    exe, state = _identify()
    profile = profile_dir()
    with _lock(exe.parent / "App/Runtime/daily-deploy.lock"):
        if _identify() != (exe, state) or profile_dir() != profile:
            raise ValueError("日常程序已更新，请重新核对。")
        backup = None
        if host:
            host = host.resolve(strict=True)
            checksum = plugins.digest(host)
            _check_public(host)
            version = host_version()
            if version_key(version) < version_key(state["version"]):
                raise ValueError("日常程序版本更高，已取消覆盖。")
            if checksum != state["sha256"]:
                _regular(profile / DATABASE)
                backup = _backup_directory(exe.parent, profile)
        if snapshot:
            if plugins.verify_batch(snapshot).keys() != plugins.discover([]).keys():
                raise ValueError("只能用完整的公开签名快照更新离线目录。")
            sync_official.sync(snapshot, host or exe, exe.parent, profile=profile)
        if backup is not None:
            # Keep a recoverable copy even if Windows interrupts the replacement.
            _install(exe, state, host, checksum, version, profile, backup)
        elif host:
            print(f"当前程序已是本次构建，保持运行状态。SHA-256 {checksum}")


def check_installation():
    exe, state = _identify()
    profile = profile_dir()
    from daily_plugins import workspace_snapshot
    bundle = exe.parent / BUNDLE
    source, entries = workspace_snapshot(bundle)
    subprocess.run([exe, "--verify-official-bundle", source], check=True)
    print(f"已验证程序旁签名索引和工作区原件 {source}")
    print(f"{exe}  {state['version']}  SHA-256 {state['sha256']}\n当前数据目录 {profile}")
    from release import local_receipts
    local_receipts(entries)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--build", action="store_true", help="编译并部署公开版主程序")
    action.add_argument("--host", type=Path, help="部署本次已编译的公开版主程序")
    action.add_argument("--check", action="store_true", help="回读日常程序、离线目录和安装记录")
    action.add_argument("--record-update", type=Path, help="核对由应用内更新安装的主程序及签名 ZIP")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--snapshot", type=Path, help="同步已有的完整签名目录")
    source.add_argument("--plugin", action="append", help="升版、签署并投放指定插件，可多次使用")
    args = parser.parse_args()
    if not configured():
        parser.error("此工作区未启用日常免安装版。")
    if args.check or args.record_update:
        if args.snapshot or args.plugin:
            parser.error("核验操作不能同时指定投放。")
        if args.record_update:
            _record_update(args.record_update)
        check_installation()
        return
    if not (args.host or args.build or args.plugin or args.snapshot):
        parser.error("请选择 --build、--host、--plugin、--snapshot 或 --check。")
    with _lock(program_dir() / "App/Runtime/daily-build.lock"):
        _deliver(args)


def _deliver(args):
    _identify()
    host, snapshot = args.host, args.snapshot
    if args.build or args.plugin:
        with local_build():
            build_signing_tools()
            if args.plugin:
                from daily_plugins import prepare
                snapshot = prepare(args.plugin)
            # Shared crates and Cargo.lock may have changed during plugin preparation.
            if args.build:
                host = build_release("lesportal-host", CARGO, public=True)
    deploy(host, snapshot)
    if args.plugin or args.snapshot:
        from release import deliver_plugins, local_receipts
        entries = plugins.verify_batch(snapshot)
        if args.plugin:
            selected = plugins.discover(args.plugin)
            entries = {pid: entries[pid] for pid in selected}
        deliver_plugins(snapshot, entries, daily=True)
        local_receipts(entries)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, KeyError, ValueError, sqlite3.Error,
            subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        sys.exit(f"日常免安装版交付失败：{error}")
