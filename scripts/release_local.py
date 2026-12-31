"""Windows build environment and local Host lifecycle for a release."""
from contextlib import contextmanager
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess

from release_build import ROOT


POWERSHELL = ["powershell.exe", "-NoProfile", "-NonInteractive"]


def _msvc():
    if os.environ.get("VSCMD_ARG_TGT_ARCH") == "x64" and os.environ.get("VCToolsInstallDir"):
        return {}
    finder = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    vcvars = subprocess.check_output([
        finder, "-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
        "-find", "VC/Auxiliary/Build/vcvars64.bat", "-utf8",
    ], encoding="utf-8").strip()
    if not Path(vcvars).is_file():
        raise RuntimeError("未找到 MSVC x64 工具链，请检查 Visual Studio C++ 组件。")
    # cmd /u writes the environment as UTF-16, including non-ASCII paths.
    output = subprocess.check_output(
        r'cmd.exe /d /u /s /c "call "%LESPORTAL_VCVARS%" >nul && set"',
        env={**os.environ, "LESPORTAL_VCVARS": vcvars}, encoding="utf-16le",
    )
    changes = {}
    for line in output.splitlines():
        key, _, value = line.partition("=")
        if key and key != "LESPORTAL_VCVARS" and os.environ.get(key) != value:
            changes[key] = value
    return changes


def _session_hosts(name=None):
    query = """
        $ErrorActionPreference = 'Stop'
        [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
        $filter = 'SessionId=' + (Get-Process -Id $PID).SessionId
        $hosts = Get-CimInstance Win32_Process -Filter $filter -Property ProcessId,Name,ExecutablePath |
            Where-Object Name -in 'LesPortal.exe','lesportal-desktop.exe','lesportal-debug.exe','lesportal-host.exe' |
            Select-Object ProcessId,Name,ExecutablePath
        ConvertTo-Json -Compress -InputObject @($hosts)
    """
    hosts = json.loads(subprocess.check_output([*POWERSHELL, "-Command", query], encoding="utf-8"))
    for item in hosts:
        if name and item["Name"].lower() != name.lower():
            continue
        pid, path = item["ProcessId"], item["ExecutablePath"]
        if name and not path:
            # CIM can omit an elevated helper's path. Never assume that an
            # inaccessible process is ours, or that it has already stopped.
            psutil = _process_tools()
            try:
                path = psutil.Process(pid).exe()
            except psutil.NoSuchProcess:
                continue
            except psutil.Error:
                path = None
        if not path:
            raise RuntimeError("无法确认运行中的 LesPortal 路径，请先从托盘退出。")
        yield pid, Path(path).resolve()


def hosts_for(executable: Path):
    """Include all processes holding this installation, even input helpers."""
    target = executable.resolve()
    return [(pid, path) for pid, path in _session_hosts(target.name) if path == target]


def _project_hosts():
    return [(pid, path) for pid, path in _session_hosts() if path.is_relative_to(ROOT / "target")]


def _process_tools():
    try:
        import psutil
    except ImportError:
        raise RuntimeError("请先从托盘退出 LesPortal。自动恢复运行中的主程序需要 psutil。") from None
    return psutil


def daily_primary(active):
    """Only the ordinary desktop instance supports restoring in the background."""
    psutil = _process_tools()
    primary = None
    for pid, path in active:
        try:
            args = psutil.Process(pid).cmdline()
        except psutil.NoSuchProcess:
            continue
        except psutil.Error:
            raise RuntimeError(f"无法确认 LesPortal 进程用途（PID {pid}），请先从托盘退出。") from None
        if args[1:2] == ["--wheel-helper"]:
            continue
        if not args or args[1:] not in ([], ["--background"]):
            raise RuntimeError("当前启动模式不支持后台恢复，请先从托盘退出 LesPortal。")
        if primary:
            raise RuntimeError("无法唯一确认日常实例。")
        primary = pid, path
    return primary


def _stop_host(pid, path):
    import _winapi
    psutil = _process_tools()

    process = psutil.Process(pid)
    if Path(process.exe()).resolve() != path or process.username() != psutil.Process().username():
        raise RuntimeError("LesPortal 进程身份不符，已停止构建。")
    args, cwd = process.cmdline(), process.cwd()
    if not args or args[1:2] == ["--wheel-helper"] or not Path(cwd).is_dir():
        raise RuntimeError("无法记录 LesPortal 启动方式，请先从托盘退出。")

    # Match the Host's own marker even when the main window is hidden in the tray.
    user = ctypes.WinDLL("user32", use_last_error=True)
    threads = set()

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def inspect(hwnd, _):
        owner = wintypes.DWORD()
        thread = user.GetWindowThreadProcessId(wintypes.HWND(hwnd), ctypes.byref(owner))
        if owner.value == pid and user.GetPropW(wintypes.HWND(hwnd), "LesPortal.Host.ActivationMessage"):
            threads.add(thread)
        return True

    handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE | 0x1000, False, pid)
    try:
        if not user.EnumWindows(inspect, 0) or len(threads) != 1 or not process.is_running():
            raise RuntimeError("无法唯一定位 LesPortal 主线程，请待启动完成或从托盘退出。")
        print(f"等待 LesPortal 正常退出（PID {pid}）…", flush=True)
        if not user.PostThreadMessageW(threads.pop(), 0x0012, 0, 0):  # WM_QUIT
            raise ctypes.WinError(ctypes.get_last_error())
        if _winapi.WaitForSingleObject(handle, 120_000) != _winapi.WAIT_OBJECT_0:
            raise RuntimeError("LesPortal 尚未退出，已停止构建，未强制结束进程。")
        if _winapi.GetExitCodeProcess(handle) != 0:
            raise RuntimeError("LesPortal 退出异常，请检查本机诊断。")
    finally:
        _winapi.CloseHandle(handle)
    return [str(path), *args[1:]], cwd


def restart_host(argv, cwd):
    child = subprocess.Popen(argv, cwd=cwd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, creationflags=subprocess.DETACHED_PROCESS)
    try:
        child.wait(timeout=2)
    except subprocess.TimeoutExpired:
        print(f"已按原模式恢复 LesPortal（PID {child.pid}）。")
    else:
        raise RuntimeError(f"LesPortal 重启后提前退出，退出码 {child.returncode}。")


@contextmanager
def local_build(*, manage_desktop=True):
    """Only a legacy desktop deployment needs to stop a running build."""
    from daily_install import configured

    changes = _msvc()
    hosts = _project_hosts() if manage_desktop and not configured() else []
    if len(hosts) > 1:
        raise RuntimeError("检测到多个本项目的 LesPortal 进程，请先退出后再构建。")
    restart = _stop_host(*hosts[0]) if hosts else None
    if restart and _project_hosts():
        raise RuntimeError("检测到 LesPortal 已重新启动，已停止构建。")
    previous = {key: os.environ.get(key) for key in changes}
    try:
        os.environ.update(changes)
        yield
    finally:
        for key, value in previous.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
    if restart:
        restart_host(*restart)


def sync_desktop(directory: Path, snapshot: Path):
    """Pass the private Host build and complete signed bundle to the Release-only sync."""
    subprocess.run([*POWERSHELL, "-ExecutionPolicy", "Bypass", "-File", ROOT / "scripts/Update-Desktop.ps1",
                    "-BuildDirectory", directory.resolve(), "-OfficialDirectory", snapshot.resolve()], check=True)
