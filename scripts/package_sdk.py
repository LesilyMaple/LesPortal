"""Publish the standalone Windows developer kit or the SDK in a portable release."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile
import zipfile

if __package__:
    from .portable_host import check_member, workstation_paths
    from .release_build import ROOT, TARGET, build_release, check_receipt, check_sdk_ui, receipt_path
else:
    from portable_host import check_member, workstation_paths
    from release_build import ROOT, TARGET, build_release, check_receipt, check_sdk_ui, receipt_path


SKILL = Path("skills/lesportal-plugin-dev")
REFERENCES = ("quickstart", "manifest", "actions", "ui", "lifecycle", "capabilities", "security", "packaging")
ICONS = ROOT / "crates/ui/resources/action-icons.json"
UI_RECORD = "UI-CHECK.json"
TRUST_FILES = ("crates/ui-lint/driver/reviewer.pub", "crates/ui-lint/driver/Trust.ps1", "crates/ui-lint/ui.policy")


def output(*command):
    return subprocess.check_output(command, cwd=ROOT, encoding="utf-8").strip()


def foundation_digest():
    # Match foundation::embedded. It receives paths relative to the project
    # root, sorted as UTF-8 strings with slash separators, and textual inputs.
    root = ROOT / "crates/ui"
    files = [root / "Cargo.toml", root / "build.rs"]
    for folder in ("src", "resources"):
        files.extend(path for path in (root / folder).rglob("*") if path.is_file())
    digest = hashlib.sha256()
    for path in sorted(files, key=lambda p: p.relative_to(ROOT).as_posix()):
        name = path.relative_to(ROOT).as_posix().encode()
        text = path.read_bytes().decode("utf-8").replace("\r\n", "\n").encode()
        for field in (name, text):
            digest.update(len(field).to_bytes(8, "little"))
            digest.update(field)
    return digest.hexdigest()


def ui_record(sdk):
    # SDK revisions share a version number. Bind this executable to the UI
    # rules checked at packaging time, normalizing checkout line endings.
    root = ROOT / "crates/ui-lint"
    # Keep this set in sync with crates/ui-lint/build/files.rs.
    files = [root / "Cargo.toml", root / "build.rs"]
    for folder in ("build", "src", "driver"):
        files.extend(file for file in (root / folder).rglob("*") if file.suffix in (".rs", ".json", ".ps1") or file == root / "driver/reviewer.pub")
    rules = hashlib.sha256()
    for file in sorted(files, key=lambda p: p.relative_to(root).as_posix()):
        rules.update(file.relative_to(root).as_posix().encode() + b"\0")
        rules.update(file.read_bytes().replace(b"\r\n", b"\n") + b"\0")
    return {"rulesSha256": rules.hexdigest(), "foundationSha256": foundation_digest(),
            "sdkSha256": hashlib.file_digest(sdk, "sha256").hexdigest()}


def verify_sdk_archive(path):
    """Check a reused kit before making a new release. Never execute ZIP members."""
    with zipfile.ZipFile(path) as archive:
        names = archive.namelist()
        def require(name):
            if [n for n in names if Path(n).as_posix().casefold() == name.casefold()] != [name]:
                raise ValueError(f"SDK 中的 {name} 缺失或重复，请重新打包 SDK。")

        for name in (UI_RECORD, "lesportal-sdk.exe", "Package-Plugin.ps1"):
            require(name)
        for name in TRUST_FILES:
            require(name)
            if archive.read(name).replace(b"\r\n", b"\n") != (ROOT / name).read_bytes().replace(b"\r\n", b"\n"):
                raise ValueError(f"SDK 审批材料不匹配 · {name}")
        with archive.open("lesportal-sdk.exe") as sdk:
            expected = ui_record(sdk)
            receipt = receipt_path(expected["sdkSha256"]).as_posix()
            require(receipt)
            with archive.open(receipt) as stream:
                check_receipt(stream.read(4097), "lesportal-sdk", expected["sdkSha256"], sdk, publisher=True)
        script = archive.read("Package-Plugin.ps1").decode("utf-8").replace("\r\n", "\n")
        if (json.loads(archive.read(UI_RECORD)) != expected
                or script != (ROOT / "scripts/Package-Plugin.ps1").read_text(encoding="utf-8")):
            raise ValueError("SDK 检查器或 UI 规则不匹配，请重新打包 SDK。")


def add_icons(archive, sdk, packages):
    # The CLI does not link GPUI. Window projects generated from it embed the
    # full asset set, whose Lucide/Feather notice must also be available offline.
    assets, = (p for p in packages if p["name"] == "gpui-kit-assets")
    root = Path(assets["manifest_path"]).parent
    rows = json.loads(ICONS.read_text(encoding="utf-8"))
    ids = {row["id"] for row in rows}
    if len(ids) != len(rows) or ids != {svg.stem for svg in (root / "assets/icons").glob("*.svg")}:
        raise ValueError("Action icon catalog does not match the locked GPUI Kit assets.")
    expected = ["\t".join(row[key] for key in ("id", "name", "category")) for row in rows]
    if output(sdk, "icons").splitlines() != expected:
        raise ValueError("Rebuild the SDK with the current action icon catalog.")
    archive.write(ICONS, "action-icons.json")
    archive.write(root / "LICENSE-LUCIDE", "THIRD-PARTY/LICENSE-LUCIDE")


def add_notices(archive, sdk):
    # Resolve the SDK's graph only. Workspace metadata alone includes Host and business plugins.
    tree = output("cargo", "tree", "--locked", "--offline", "-p", "lesportal-sdk", "--target", TARGET,
                  "--edges", "normal,build", "--prefix", "none", "--format", "{p}")
    crates = {tuple(line.split()[:2]) for line in tree.splitlines()}
    metadata = json.loads(output("cargo", "metadata", "--locked", "--offline", "--format-version=1",
                                 "--filter-platform", TARGET))
    add_icons(archive, sdk, metadata["packages"])
    packages = {(p["name"], "v" + p["version"]): p for p in metadata["packages"]}
    notices = []
    for key in sorted(crates):
        package = packages[key]
        if package["source"] is None:
            continue  # LesPortal sources are covered by the root LICENSE.
        root = Path(package["manifest_path"]).parent
        files = sorted(f for f in root.iterdir() if f.is_file() and
                       f.name.lower().startswith(("license", "licence", "copying", "notice", "unlicense")))
        if not files:
            raise ValueError(f"Missing license files for {root.name}")
        for file in files:
            archive.write(file, f"THIRD-PARTY/licenses/{root.name}/{file.name}")
        record = {field: package[field] for field in ("name", "version", "license", "source", "repository")}
        record["files"] = [f"licenses/{root.name}/{f.name}" for f in files]
        notices.append(record)
    archive.writestr("THIRD-PARTY/cargo-packages.json", json.dumps(notices, indent=2) + "\n")
    rust = Path(output("rustc", "--print", "sysroot")) / "share/doc/rust"
    for path in [rust / "COPYRIGHT-library.html", *sorted((rust / "licenses").rglob("*"))]:
        if not path.is_dir():
            archive.write(path, "THIRD-PARTY/rust-standard-library/" + path.relative_to(rust).as_posix())


def publish(sdk, destination):
    sdk = sdk.resolve(strict=True)
    check_member(sdk, sdk.name, workstation_paths(ROOT / "sdk/README.md", sdk.parent))
    # Exercise the exact executable that will ship, including the --sdk path.
    with sdk.open("rb") as stream:
        record = ui_record(stream)
    check_sdk_ui(sdk, publisher=True)
    version = output(sdk, "--version")
    match = re.fullmatch(r"lesportal-sdk (\S+) \(HOST_API (\S+)\)", version)
    if not match:
        raise ValueError("Rebuild the SDK before packaging.")
    name = f"LesPortal-Plugin-SDK-{match[1]}-win-x64.zip"
    destination = destination or ROOT / "target/sdk-releases" / name
    checksum = destination.with_suffix(".zip.sha256")
    if destination.suffix.lower() != ".zip" or destination.exists() or checksum.exists():
        raise ValueError(f"Choose a new .zip output path: {destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent, prefix=".sdk-release-") as temp:
        stage = Path(temp) / destination.name
        # Some registry crates carry source timestamps earlier than ZIP's 1980 epoch.
        with zipfile.ZipFile(stage, "x", zipfile.ZIP_DEFLATED, strict_timestamps=False) as archive:
            archive.write(sdk, "lesportal-sdk.exe")
            for name in TRUST_FILES:
                archive.write(ROOT / name, name)
            receipt = receipt_path(record["sdkSha256"])
            archive.write(sdk.parent / receipt, receipt.as_posix())
            archive.writestr(UI_RECORD, json.dumps(record, indent=2) + "\n")
            archive.write(ROOT / "scripts/Package-Plugin.ps1", "Package-Plugin.ps1")
            archive.write(ROOT / "LICENSE", "LICENSE")
            archive.writestr("VERSION.txt", version + "\n")
            # Keep local projects, editor files and the repository's auto-publisher out.
            files = [Path("README.md"), SKILL / "SKILL.md", SKILL / "agents/openai.yaml"]
            files.extend(SKILL / "references" / f"{ref}.md" for ref in REFERENCES)
            for relative in files:
                archive.write(ROOT / "sdk" / relative, relative.as_posix())
            add_notices(archive, sdk)
        verify_sdk_archive(stage)
        digest = hashlib.sha256(stage.read_bytes()).hexdigest()
        sidecar = Path(temp) / checksum.name
        sidecar.write_text(f"{digest}  {destination.name}\n", encoding="utf-8")
        stage.rename(destination)
        sidecar.rename(checksum)
    print(f"{destination}\nSHA-256 {digest}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--build", action="store_true", help="Build only the Release SDK using rust-toolchain.toml")
    source.add_argument("--sdk", type=Path, help="Use a Release SDK built from this checkout")
    parser.add_argument("--output", type=Path, help="New ZIP file, defaults to target/sdk-releases/")
    args = parser.parse_args()
    sdk = build_release("lesportal-sdk", ROOT / "target/sdk-build") if args.build else args.sdk.resolve()
    publish(sdk, args.output)
