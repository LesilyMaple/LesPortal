"""Signed stable Windows Host updates. No GitHub access."""
from datetime import date
import re

from official_plugins import VERSION, digest, read_envelope, write_envelope


HOST_INDEX = "host-v2.json"
HOST_EXE = "LesPortal.exe"
MIN_VERSION = "0.1.6"  # First local Fast build with the ZIP-only reader.


def full_name(version):
    return f"LesPortal-Standalone-{version}-win-x64.zip"


def update_name(version):
    return f"LesPortal-Host-Update-{version}-win-x64.zip"


def version_key(version):
    if not VERSION.fullmatch(version):
        raise ValueError(f"Invalid Host version: {version}")
    fields = tuple(map(int, version.split(".")))
    if any(part >= 2**64 for part in fields):
        raise ValueError(f"Invalid Host version: {version}")
    return fields


def asset(directory, edition, filename):
    path = directory / filename
    return dict(edition=edition, filename=filename, size=path.stat().st_size, sha256=digest(path))


def write_host_index(directory, version, published_at, notes):
    assets = [asset(directory, "standalone", update_name(version))]
    write_envelope(directory / HOST_INDEX, dict(
        format=2, kind="lesportal-host", channel="stable", version=version,
        publishedAt=published_at.isoformat(), notes=notes, minVersion=MIN_VERSION,
        tag=f"windows-{version}", assets=assets,
    ))


def read_host_index(data):
    if len(data) > 256 * 1024:
        raise ValueError("Host catalog exceeds client limit")
    doc = read_envelope(data)
    version = doc["version"]
    if (doc["format"] != 2 or doc["kind"] != "lesportal-host" or doc["channel"] != "stable"
            or doc["tag"] != f"windows-{version}"
            or not version_key(MIN_VERSION) <= version_key(doc["minVersion"]) <= version_key(version)
            or date.fromisoformat(doc["publishedAt"]).isoformat() != doc["publishedAt"]
            or not isinstance(doc["notes"], str) or not doc["notes"].strip()
            or len(doc["notes"].encode("utf-8")) > 16384):
        raise ValueError("Invalid stable Windows update catalog")
    if not isinstance(doc["assets"], list) or len(doc["assets"]) != 1:
        raise ValueError("Expected one standalone Host update")
    item = doc["assets"][0]
    if (item["edition"] != "standalone" or item["filename"] != update_name(version)
            or type(item["size"]) is not int or not 0 < item["size"] <= 128 * 1024 * 1024
            or not re.fullmatch(r"[0-9a-f]{64}", item["sha256"])):
        raise ValueError("Invalid update asset")
    return doc


def verify_release(directory):
    catalog = (directory / HOST_INDEX).read_bytes()
    doc = read_host_index(catalog)
    version = doc["version"]
    for item in doc["assets"]:
        if asset(directory, item["edition"], item["filename"]) != item:
            raise ValueError(f"Update differs from signed catalog: {item['filename']}")
    sdk, = directory.glob("LesPortal-Plugin-SDK-*-win-x64.zip")
    if not re.fullmatch(r"LesPortal-Plugin-SDK-[\w.-]+-win-x64\.zip", sdk.name):
        raise ValueError("Invalid SDK filename")
    names = [full_name(version), update_name(version), sdk.name, HOST_INDEX]
    files = sorted(directory / name for name in names)
    checksums = directory / "SHA256SUMS.txt"
    for file in [*files, checksums, directory / "RELEASE.md"]:
        if not file.is_file() or file.is_symlink() or not file.stat().st_size:
            raise ValueError(f"Invalid release file: {file.name}")
    if checksums.read_text(encoding="utf-8") != "".join(f"{digest(p)}  {p.name}\n" for p in files):
        raise ValueError("Release files differ from SHA256SUMS.txt")
    if not (directory / "RELEASE.md").read_text(encoding="utf-8").startswith(f"# LesPortal {version} "):
        raise ValueError("Release notes are for a different version")
    return doc, catalog, [*files, checksums]
