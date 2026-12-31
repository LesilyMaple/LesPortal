"""Build a workspace plugin and publish its next local version to Debug LesPortal."""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / "target/dev-plugin-build"
TARGET = "x86_64-pc-windows-msvc"
SCREENSHOT = ROOT / "plugins/screenshot"


def installed_version(portable, plugin_id):
    database = portable / "profile/data/platform/platform.sqlite"
    if not database.exists():
        return None
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        row = db.execute(
            "SELECT manifest FROM installations WHERE plugin_id = ? AND state = 'installed'",
            (plugin_id,),
        ).fetchone()
    return json.loads(row[0])["version"] if row else None


def next_version(*versions):
    # Host uses SemVer precedence: increment a numeric component, then add a display label.
    cores = []
    for version in filter(None, versions):
        core = re.split(r"[-+]", version, maxsplit=1)[0]
        if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", core):
            raise ValueError(f"无效的插件版本 {version!r}")
        cores.append(tuple(map(int, core.split("."))))
    major, minor, patch = max(cores)
    return f"{major}.{minor}.{patch + 1}+dev"


def build_archive(crate, cargo_name, manifest_path, manifest, version, staging):
    from release_build import ensure_driver

    ensure_driver()
    target_dir = CACHE / "cargo"
    binary_dir = target_dir / TARGET / "release"
    binary = Path(manifest["entrypoint"]).name
    subprocess.run(
        ["cargo", "build", "--manifest-path", crate / "Cargo.toml",
         "--release", "--locked", "--offline", "--target", TARGET,
         "--target-dir", target_dir, "-p", cargo_name, "-p", "lesportal-sdk",
         "--bin", Path(binary).stem, "--bin", "lesportal-sdk"],
        cwd=ROOT, env={**os.environ, "LESPORTAL_DEV_PLUGIN_VERSION": version}, check=True,
    )
    if crate == SCREENSHOT:
        # The full screenshot edition includes checked OCR models, helpers and media licenses.
        subprocess.run(
            [sys.executable, crate / "package.py", "--stage", "4", "--dev-version", version,
             "--bin", binary_dir, "--output", staging], check=True,
        )
        return staging / f"LesPortal-Screenshot-{version}-win-x64.zip"

    archive = staging / f"LesPortal-{manifest['pluginId']}-{version}.zip"
    subprocess.run(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
         "-File", ROOT / "scripts/Package-Plugin.ps1", "-Manifest", manifest_path,
         "-Executable", binary_dir / binary, "-Sdk", binary_dir / "lesportal-sdk.exe",
         "-OutputZip", archive, "-DevVersion", version], check=True,
    )
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plugin", type=Path, help="工作区插件目录，或该插件的 package*/manifest.json")
    parser.add_argument("--portable", type=Path, default=ROOT / "target/debug-portable",
                        help="Debug 便携目录")
    args = parser.parse_args()
    path = args.plugin.resolve(strict=True)
    manifest_path = path / "package/manifest.json" if path.is_dir() else path
    crate = manifest_path.parents[1]
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    plugin_id = manifest["pluginId"]
    if not re.fullmatch(r"[a-z0-9.-]{1,128}", plugin_id):
        raise ValueError("pluginId 不能用于包文件名")
    with (crate / "Cargo.toml").open("rb") as stream:
        cargo = tomllib.load(stream)["package"]
    base = cargo["version"] if crate == SCREENSHOT else manifest["version"]
    portable = args.portable.resolve()
    updates = portable / "plugin-updates"
    updates.mkdir(parents=True, exist_ok=True)
    CACHE.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".pack-", dir=updates) as work:
        # Serialize allocation, compilation and packaging. Concurrent Cargo builds use
        # the same executable path even when their embedded versions differ.
        with closing(sqlite3.connect(CACHE / "versions.sqlite", timeout=3600)) as state:
            state.execute("BEGIN IMMEDIATE")
            state.execute("CREATE TABLE IF NOT EXISTS builds (plugin_id TEXT PRIMARY KEY, version TEXT NOT NULL)")
            last = state.execute("SELECT version FROM builds WHERE plugin_id = ?", (plugin_id,)).fetchone()
            version = next_version(base, last[0] if last else None, installed_version(portable, plugin_id))
            archive = build_archive(crate, cargo["name"], manifest_path, manifest, version, Path(work))
            state.execute("INSERT OR REPLACE INTO builds VALUES (?, ?)", (plugin_id, version))
            state.commit()
        # Same-volume publication. A watcher can only see a finished ZIP at this path.
        destination = updates / archive.name
        archive.rename(destination)
        print(f"已投放 {plugin_id} v{version}\n{destination}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, sqlite3.Error, subprocess.CalledProcessError) as error:
        sys.exit(f"开发包投放失败：{error}")
