"""Verify a local Windows distribution or explicitly publish a stable release."""
import argparse
import base64
from pathlib import Path

from host_catalog import HOST_INDEX, verify_release, version_key
from official_plugins import INDEX as PLUGIN_INDEX
from publish_official import BRANCH, REPO, api, gh, published_host, stage_release, verify_public_release
from release_build import check_ui


def distribution_head():
    head = api(f"git/ref/heads/{BRANCH}")["object"]["sha"]
    tree = api(f"git/trees/{head}")
    files = {entry["path"] for entry in tree["tree"]}
    required = {"LICENSE", "README.md", PLUGIN_INDEX}
    # Historical files can stay on the distribution branch. Do not read or replace them.
    if (tree["truncated"] or not required <= files <= required | {HOST_INDEX, "host-v1.json"}
            or any(e["mode"] != "100644" for e in tree["tree"])):
        raise ValueError("Expected the independent distribution branch, not a source checkout")
    return head, *published_host(head, files)


def check_version(doc, catalog, previous, previous_doc):
    key = version_key(doc["version"])
    if previous is not None and previous != catalog:
        if key <= version_key(previous_doc["version"]):
            raise ValueError("Refusing to replace an existing or newer Host catalog")
    latest = api("releases/latest")["tag_name"]
    if latest.startswith("windows-") and version_key(latest.removeprefix("windows-")) > key:
        raise ValueError(f"A newer Windows release is already public: {latest}")


def publish(directory, doc, catalog, files):
    check_ui()
    tag = doc["tag"]
    head, previous_sha, previous, previous_doc = distribution_head()
    check_version(doc, catalog, previous, previous_doc)
    release, expected = stage_release(tag, head, f"LesPortal {doc['version']} · Windows x64",
                                      directory / "RELEASE.md", files)
    if release["draft"]:
        check_version(doc, catalog, *distribution_head()[2:])
        gh("release", "edit", tag, "--repo", REPO, "--draft=false", "--latest=true")

    live = verify_public_release(release, expected)
    if api("releases/latest")["id"] != live["id"]:
        raise ValueError("Release was not confirmed as stable Latest. Host catalog unchanged.")
    if previous != catalog:
        update = dict(message=f"发布 {tag} 主程序更新目录", branch=BRANCH,
                      content=base64.b64encode(catalog).decode("ascii"))
        if previous_sha:
            update["sha"] = previous_sha
        api(f"contents/{HOST_INDEX}", "PUT", **update)
    if distribution_head()[2] != catalog:
        raise ValueError("Published Host catalog verification failed")
    print(live["html_url"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", type=Path, help="Verify signed updates and release checksums offline")
    mode.add_argument("--publish", type=Path, help=f"Publish as GitHub Latest, then update {HOST_INDEX}")
    args = parser.parse_args()
    directory = (args.publish or args.check).resolve(strict=True)
    doc, catalog, files = verify_release(directory)
    if args.publish:
        publish(directory, doc, catalog, files)
    else:
        print(f"Verified {doc['tag']} ({len(files)} attachments)")
