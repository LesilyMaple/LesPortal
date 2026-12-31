"""Sync a verified bundle beside a local Release Host. Never touch its installation database."""
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import shutil
import subprocess
import sys
import tempfile

from official_plugins import INDEX, digest, read_index, verify_batch
from release_inputs import OFFICIAL


def _preserve(source, files):
    # Publish a complete, independently reusable set of originals before the
    # running Host can consume the first ZIP. Never replace an existing snapshot.
    OFFICIAL.mkdir(parents=True, exist_ok=True)
    index = source / INDEX
    for saved in OFFICIAL.glob(f"snapshot-*/{INDEX}"):
        if saved.read_bytes() == index.read_bytes():
            if verify_batch(saved.parent) != files:
                raise ValueError("工作区已有快照与签名目录不一致。")
            return saved.parent
    target = OFFICIAL / ("snapshot-" + digest(index))
    with tempfile.TemporaryDirectory(dir=OFFICIAL, prefix=".preserve-") as tmp:
        stage = Path(tmp) / "snapshot"
        stage.mkdir()
        for name in [item["filename"] for item in files.values()] + [INDEX]:
            shutil.copyfile(source / name, stage / name)
        if verify_batch(stage) != files or stage.joinpath(INDEX).read_bytes() != index.read_bytes():
            raise ValueError("归档期间签名快照发生变化。")
        stage.rename(target)
    return target


def _needs_bundle(profile):
    database = profile / "Data/Platform/platform.sqlite"
    if not database.is_file():
        return True
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute("SELECT 1 FROM official_setup WHERE phase='pending'").fetchone() is not None


def sync(source, host, portable, *, profile=None):
    files = verify_batch(source)
    portable.mkdir(parents=True, exist_ok=True)
    if profile is not None:
        from daily_install import BUNDLE, _regular
        source = _preserve(source, files)
        destination = portable / BUNDLE
        _regular(destination.parent)
        full = _needs_bundle(profile)
    else:
        destination = portable / "official-plugins"
        full = True
    destination.mkdir(exist_ok=True)
    if destination.resolve(strict=True) != destination:
        raise ValueError("Expected a normal directory for the local bundle")
    # Verify complete originals even when an initialized library only receives
    # its signed identities. Each pending update is delivered to Updates/ once.
    index = (source / INDEX).read_bytes()
    if read_index(index) != files:
        raise ValueError("验证前签名索引已更改。")
    subprocess.run([host, "--verify-official-bundle", source], check=True)
    with tempfile.TemporaryDirectory(dir=destination.parent, prefix=".official-") as temporary:
        stage = Path(temporary)
        ordering = [e["filename"] for e in files.values()] if full else []
        ordering.append(INDEX)
        for filename in ordering:
            shutil.copyfile(source / filename, stage / filename)
        if (stage / INDEX).read_bytes() != index or full and verify_batch(stage) != files:
            raise ValueError("签名目录或文件在投放期间已更改。")
        # Publish the index last. Do not delete old or unknown files by name.
        for filename in ordering:
            old = destination / filename
            if os.path.lexists(old):
                if not old.is_file() or old.resolve() != old or old.stat().st_nlink != 1:
                    raise ValueError(f"Refusing to replace an unsafe local package: {filename}")
                if filename != INDEX:
                    if digest(old) != digest(stage / filename):
                        raise ValueError(f"Refusing to replace a different local package: {filename}")
                    continue
            (stage / filename).replace(old)
    print(f"{destination}: {len(files)} verified entries, {len(ordering) - 1} bundled ZIPs")


if __name__ == "__main__":
    sync(*(Path(arg).absolute() for arg in sys.argv[1:]))
