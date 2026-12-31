"""Prepare signed official plugin batches, without contacting GitHub."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile

from host_notices import stage_notices
from portable_host import check_member, check_public_translation, workstation_paths
from release_build import (BIN, CARGO, ROOT, build_release, build_signing_tools, check_sdk_ui, check_ui, cloud_binaries,
                           verify_artifact)


RULES = ROOT / "scripts/official-plugins.json"
PUBLIC = ROOT / "crates/host/catalog-key.bin"
INDEX = "catalog-v1.json"
TAG = re.compile(r"plugins-[A-Za-z0-9][A-Za-z0-9.-]{0,90}")
VERSION = re.compile(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write_envelope(path, document, binary=BIN):
    # Shared by fresh plugin batches, reused snapshots and the Host update catalog.
    check_ui(binary)
    payload = json.dumps(document, ensure_ascii=False, separators=(",", ":"))
    signature = subprocess.check_output([binary / "lesportal-catalog-signer.exe", "sign", PUBLIC],
                                        input=payload.encode("utf-8"))
    if len(signature) != 64:
        raise ValueError("Expected an Ed25519 signature")
    path.write_text(json.dumps({"payload": payload, "signature": signature.hex()},
                               ensure_ascii=False) + "\n", encoding="utf-8")


def read_envelope(data, binary=BIN):
    envelope = json.loads(data)
    payload = envelope["payload"].encode("utf-8")
    with tempfile.TemporaryDirectory() as tmp:
        signature = Path(tmp) / "signature.bin"
        signature.write_bytes(bytes.fromhex(envelope["signature"]))
        subprocess.run([binary / "lesportal-catalog-signer.exe", "verify", PUBLIC, signature],
                       input=payload, check=True)
    return json.loads(payload)


def write_index(directory, entries, binary=BIN):
    write_envelope(directory / INDEX,
                   {"format": 1, "plugins": sorted(entries, key=lambda e: e["pluginId"])}, binary)


def read_index(data, binary=BIN):
    index = read_envelope(data, binary)
    if index["format"] != 1 or not index["plugins"]:
        raise ValueError("Invalid catalog")
    entries = {}
    for entry in index["plugins"]:
        name = entry["filename"]
        if (not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,175}\.zip", name)
                or not TAG.fullmatch(entry["tag"]) or not VERSION.fullmatch(entry["version"])
                or entry["pluginId"] in entries):
            raise ValueError(f"Invalid official plugin: {name}")
        entries[entry["pluginId"]] = entry
    return entries


def verify_batch(directory, binary=BIN):
    entries = read_index((directory / INDEX).read_bytes(), binary)
    for item in entries.values():
        file = directory / item["filename"]
        if file.stat().st_size != item["size"] or digest(file) != item["sha256"]:
            raise ValueError(f"Corrupt official package: {file.name}")
        if item["pluginId"] == "org.lesportal.translation":
            check_public_translation(file)
    return entries


def sums(directory, paths):
    (directory / "SHA256SUMS.txt").write_text(
        "".join(f"{digest(p)}  {p.name}\n" for p in sorted(paths)), encoding="utf-8")


def discover(only):
    rules = json.loads(RULES.read_text(encoding="utf-8"))
    selected = {}
    for path in sorted((ROOT / "plugins").glob("*/package/manifest.json")):
        plugin = path.parent.parent
        manifest = json.loads(path.read_text(encoding="utf-8-sig"))
        identifier = manifest["pluginId"]
        if identifier in rules["deferred"] or identifier in rules["retiredAfterHost"]:
            continue
        if only and plugin.name not in only:
            continue
        if identifier == "org.lesportal.translation":
            if not {"translation.sources.public.v1", "translation.sources.extra.v1"} <= set(manifest.get("requiredFeatures", [])):
                raise ValueError("Expected the public translation manifest")
        cargo = tomllib.loads((plugin / "Cargo.toml").read_text(encoding="utf-8"))["package"]
        if identifier in selected or manifest["publisher"]["name"] != "LesPortal":
            raise ValueError(f"Unexpected publisher or duplicate ID in {path}")
        if not VERSION.fullmatch(cargo["version"]) or manifest.get("license") in (None, "", "NOASSERTION"):
            raise ValueError(f"Review the release version and license: {path}")
        selected[identifier] = plugin, cargo, manifest
    missing = set(only) - {p.name for p, _, _ in selected.values()}
    if missing or not selected:
        raise ValueError(f"Unknown or deferred plugin: {missing}")
    return selected


def assemble(plugin, cargo, manifest, binary, notices, media, target):
    verify_artifact(binary / manifest["entrypoint"], cargo["name"], checker=binary / "lesportal-sdk.exe", publisher=True)
    with tempfile.TemporaryDirectory(dir=target.parent) as temp:
        work = Path(temp)
        materials = work / "licenses"
        materials.mkdir()
        shutil.copyfile(ROOT / "LICENSE", materials / "LICENSE")
        stage_notices(work / "THIRD-PARTY", notices, cargo["name"])
        with zipfile.ZipFile(materials / "THIRD-PARTY.zip", "x", zipfile.ZIP_DEFLATED,
                             strict_timestamps=False) as z:
            for f in sorted((work / "THIRD-PARTY").rglob("*")):
                if f.is_file():
                    z.write(f, f.relative_to(work / "THIRD-PARTY"))
        if plugin.name == "screenshot":
            if not media:
                raise ValueError("Screenshot requires --media with reviewed OCR and display helpers")
            subprocess.run([sys.executable, "-X", "utf8", plugin / "package.py", "--stage", "4",
                            "--bin", binary, "--media", media, "--licenses", materials,
                            "--output", work / "screenshot"], check=True)
            archive, = (work / "screenshot").glob("*.zip")
            archive.rename(target)
        else:
            files = manifest.setdefault("packageFiles", [])
            for item in list(files):
                path = Path(item["path"])
                if path.anchor or ".." in path.parts or ":" in str(path):
                    raise ValueError(f"Invalid resource: {path}")
                dest = work / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(plugin / "package" / path, dest)
            for file in sorted(materials.iterdir()):
                files.append({"path": file.relative_to(work).as_posix(), "size": file.stat().st_size,
                              "sha256": digest(file)})
            manifest_file = work / "manifest.json"
            manifest_file.write_text(json.dumps(manifest, ensure_ascii=False), encoding="utf-8")
            bundle = work / "package"
            subprocess.run([binary / "lesportal-sdk.exe", "package", manifest_file,
                            binary / manifest["entrypoint"], bundle], cwd=plugin, check=True)
            with zipfile.ZipFile(target, "x", zipfile.ZIP_DEFLATED) as z:
                for f in sorted(bundle.rglob("*")):
                    if f.is_file():
                        z.write(f, f.relative_to(bundle))
        if manifest["pluginId"] == "org.lesportal.translation":
            check_public_translation(target)
        patterns = workstation_paths(RULES, binary)
        with zipfile.ZipFile(target) as z:
            raw = z.read("manifest.json")
            final = json.loads(raw)
            # Same identity as catalog/package_files.rs. The manifest binds all resources.
            identity = hashlib.sha256(len(raw).to_bytes(8, "little") + raw)
            with z.open(final["entrypoint"]) as exe:
                while block := exe.read(1024 * 1024):
                    identity.update(block)
            for name in z.namelist():
                if Path(name).name.lower() == "ffmpeg.exe":
                    raise ValueError("Official packages cannot redistribute FFmpeg")
                # Inspect uncompressed bytes without extracting paths from the archive.
                with (work / "member").open("wb") as out, z.open(name) as src:
                    shutil.copyfileobj(src, out)
                check_member(work / "member", name, patterns)
        if final["version"] != cargo["version"] or final["pluginId"] != manifest["pluginId"]:
            raise ValueError(f"Package identity mismatch: {target.name}")
        return final, identity.hexdigest()


def prepare(args, *, signed_packages=None):
    if not TAG.fullmatch(args.tag):
        raise ValueError("Use a new plugins-<batch> tag")
    selected = discover(args.plugin)
    output = (args.output or ROOT / "target/official-releases" / args.tag).resolve()
    if output.exists():
        raise FileExistsError(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    binary = args.bin.resolve() if args.bin else BIN
    if args.build:
        build_signing_tools()
    # Combine an unpublished, already verified batch with newly built packages.
    # Versions on GitHub are immutable. Use --plugin for later incremental releases.
    rules = json.loads(RULES.read_text(encoding="utf-8"))
    previous = dict(signed_packages or {})
    if args.reuse_unpublished:
        for identifier, item in verify_batch(args.reuse_unpublished, binary).items():
            if identifier in rules["retiredAfterHost"]:
                continue
            previous[identifier] = args.reuse_unpublished / item["filename"], item
    if previous.keys() - selected.keys():
        raise ValueError("Previous batch has entries outside the current selection")
    # Temporary manifests have no link back to the source packages. Require
    # the SDK that will actually read them, including when using --bin.
    if selected.keys() - previous.keys():
        sdk = build_release("lesportal-sdk", CARGO) if args.build else binary / "lesportal-sdk.exe"
        check_sdk_ui(sdk, publisher=True)
    else:
        check_ui(binary)
    notes = rules["notes"]
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        stage = Path(temp) / "official-plugins"
        stage.mkdir()
        entries = []
        for identifier, (plugin, cargo, manifest) in selected.items():
            if identifier in previous:
                source, item = previous[identifier]
                if item["pluginId"] != identifier or item["version"] != cargo["version"]:
                    raise ValueError(f"Cannot reuse a different version of {identifier}")
                shutil.copyfile(source, stage / item["filename"])
                note = notes.get(f"{identifier}@{cargo['version']}", item["notes"]) if signed_packages else item["notes"]
                entries.append(dict(item, tag=args.tag, notes=note))
                continue
            if args.build:
                build_release(cargo["name"], CARGO, public=identifier == "org.lesportal.translation")
            version = cargo["version"]
            file = stage / f"{cargo['name']}-{version}-win-x64.zip"
            print(f"Preparing {identifier} {version}", flush=True)
            m, identity = assemble(plugin, cargo, manifest, cloud_binaries() or binary, args.notices, args.media, file)
            entries.append(dict(pluginId=identifier, name=m["name"], description=m["description"],
                                version=version, notes=notes.get(f"{identifier}@{version}", m["description"]),
                                hostApiMin=m["hostApi"]["minInclusive"], hostApiMax=m["hostApi"]["maxExclusive"],
                                tag=args.tag, filename=file.name, size=file.stat().st_size,
                                sha256=digest(file), contentHash=identity))
        write_index(stage, entries, binary)
        verify_batch(stage, binary)
        sums(stage, stage.iterdir())
        stage.rename(output)
    print(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--build", action="store_true")
    mode.add_argument("--bin", type=Path, help="Release directory with SDK, signer and requested plugins")
    parser.add_argument("--tag", required=True)
    parser.add_argument("--plugin", action="append", default=[], help="Plugin folder, repeatable. Default: all eligible")
    parser.add_argument("--notices", type=Path, required=True)
    parser.add_argument("--media", type=Path, help="Screenshot media directory")
    parser.add_argument("--reuse-unpublished", type=Path, help="Extend a verified unpublished batch without rebuilding its ZIPs")
    parser.add_argument("--output", type=Path)
    prepare(parser.parse_args())
