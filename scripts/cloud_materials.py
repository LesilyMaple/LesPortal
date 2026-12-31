"""Restore reviewed release inputs from a pinned, public Windows distribution."""
import argparse
import hashlib
from io import BytesIO
import json
from pathlib import Path, PureWindowsPath
import re
import tempfile
from urllib.request import urlopen
from zipfile import ZipFile


# Review the entire distribution before advancing this pin. Never resolve "latest".
ARCHIVE_URL = ("https://github.com/LesilyMaple/LesPortal/releases/download/windows-0.2.1/"
               "LesPortal-Standalone-0.2.1-win-x64.zip")
ARCHIVE_SIZE = 152248066
ARCHIVE_SHA256 = "a9ce61afb2e268f96afeb0b49f1cee614e5c81e12f10f188bea56a6bca0057ea"


def download(path):
    with urlopen(ARCHIVE_URL, timeout=90) as source, path.open("xb") as target:
        while block := source.read(1024 * 1024):
            if target.tell() + len(block) > ARCHIVE_SIZE:
                raise ValueError("Distribution exceeds the reviewed size")
            target.write(block)


def write_file(root, name, data):
    # Never extract a directory, symlink, drive path, stream or arbitrary ZIP member.
    for part in name.split("/"):
        if (not re.fullmatch(r"[A-Za-z0-9_+.-]+", part) or part.endswith(".")
                or PureWindowsPath(part).is_reserved()):
            raise ValueError(f"Invalid material path: {name}")
    dest = root / name
    dest.parent.mkdir(parents=True, exist_ok=True)
    with dest.open("xb") as stream:
        stream.write(data)


def collect_notices(archive, prefix, packages, files):
    # host_notices.stage_notices selects the active dependency graph and verifies
    # it against Cargo.lock. It gets the Rust library notices from the toolchain.
    for record in json.loads(archive.read(prefix + "cargo-packages.json")):
        key = record["name"], record["version"]
        users = record.pop("usedBy")
        saved, used_by = packages.setdefault(key, (record, set()))
        if saved != record:
            raise ValueError(f"Conflicting third-party metadata: {key}")
        used_by.update(users)
        paths = [n["file"] for n in record["notices"] if n["file"].startswith("licenses/")]
        if "sourceInArchive" in record:
            paths.append(record["sourceInArchive"])
        for name in paths:
            data = archive.read(prefix + name)
            if name == record.get("sourceInArchive") and hashlib.sha256(data).hexdigest() != record["crateSha256"]:
                raise ValueError(f"Invalid source archive: {name}")
            if files.setdefault(name, data) != data:
                raise ValueError(f"Conflicting third-party file: {name}")


def checked_file(archive, name, size, digest):
    data = archive.read(name)
    if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"Invalid package content: {name}")
    return data


def restore_media(plugin, destination):
    # This is the inventory used by plugins/screenshot/package.py, including
    # source and license metadata for the exact helpers, models and runtimes.
    inventory = plugin.read("licenses/third-party.json")
    for entry in json.loads(inventory)["files"]:
        name = entry["path"]
        if not name.startswith("assets/media/") or name.lower().endswith("/ffmpeg.exe"):
            raise ValueError(f"Unexpected screenshot material: {name}")
        data = checked_file(plugin, name, entry["bytes"], entry["sha256"])
        write_file(destination, name, data)
    write_file(destination, "media-index.json", inventory)


def restore(distribution, stage):
    packages, files = {}, {}
    collect_notices(distribution, "App/Resources/THIRD-PARTY/", packages, files)
    catalog = json.loads(distribution.read("App/Bundled/catalog-v1.json"))
    for item in json.loads(catalog["payload"])["plugins"]:
        name = "App/Bundled/" + item["filename"]
        data = checked_file(distribution, name, item["size"], item["sha256"])
        with ZipFile(BytesIO(data)) as plugin:
            with ZipFile(BytesIO(plugin.read("licenses/THIRD-PARTY.zip"))) as notices:
                collect_notices(notices, "", packages, files)
            if item["pluginId"] == "org.lesportal.screenshot":
                restore_media(plugin, stage / "media")
    if not (stage / "media/media-index.json").is_file():
        raise ValueError("Missing official screenshot package")
    index = [dict(record, usedBy=sorted(users)) for _, (record, users) in sorted(packages.items())]
    notices = stage / "THIRD-PARTY"
    for name, data in files.items():
        write_file(notices, name, data)
    write_file(notices, "cargo-packages.json", (json.dumps(index, ensure_ascii=False, indent=2) + "\n").encode())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path, help="New directory for THIRD-PARTY and media")
    parser.add_argument("--archive", type=Path, help="Offline copy of the pinned standalone ZIP")
    args = parser.parse_args()
    if args.output.exists() or args.output.is_symlink():
        raise FileExistsError(args.output)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent, prefix=".materials-") as scratch:
        archive = args.archive or Path(scratch) / "standalone.zip"
        if not args.archive:
            download(archive)
        stage = Path(scratch) / "inputs"
        with archive.open("rb") as stream:
            if (archive.stat().st_size != ARCHIVE_SIZE
                    or hashlib.file_digest(stream, "sha256").hexdigest() != ARCHIVE_SHA256):
                raise ValueError("The standalone distribution does not match the reviewed SHA-256")
            stream.seek(0)
            with ZipFile(stream) as distribution:
                restore(distribution, stage)
        stage.rename(args.output)
    print(f"Restored reviewed inputs: {args.output}")


if __name__ == "__main__":
    main()
