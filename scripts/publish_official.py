"""Check, publish, or fetch independent batches of official LesPortal releases."""
import argparse
import base64
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time

from host_catalog import HOST_INDEX, read_host_index, version_key
from official_plugins import INDEX, RULES, digest, read_index, sums, verify_batch, write_index
from release_build import BIN, ROOT, check_ui


REPO = "LesilyMaple/LesPortal"
BRANCH = "official-plugins"


def gh(*args, data=None):
    result = subprocess.run(["gh", *args], input=data, check=True, stdout=subprocess.PIPE)
    return result.stdout.decode("utf-8").strip()


def api(path, method="GET", **body):
    command = ["api", f"repos/{REPO}/{path}", "--method", method]
    if body:
        command.extend(("--input", "-"))
    return json.loads(gh(*command, data=json.dumps(body).encode() if body else None))


def tag_target(tag):
    refs = api(f"git/matching-refs/tags/{tag}")
    for ref in refs:
        if ref["ref"] == f"refs/tags/{tag}":
            return ref["object"]["sha"]
    return None


def release_for_tag(tag):
    # A failed lookup must never be interpreted as permission to create a draft.
    matches = []
    page = 1
    while True:
        releases = api(f"releases?per_page=100&page={page}")
        matches.extend(r for r in releases if r["tag_name"] == tag)
        if len(releases) < 100:
            break
        page += 1
    if len(matches) > 1:
        raise ValueError(f"Multiple releases or drafts exist for {tag}")
    return matches[0] if matches else None


def check_assets(release, expected, *, allow_missing=False):
    remote = set()
    for asset in release["assets"]:
        name = asset["name"]
        if (name in remote or asset["state"] != "uploaded"
                or expected.get(name) != (asset["size"], asset.get("digest"))):
            raise ValueError(f"Unexpected or mismatched GitHub attachment: {name}")
        remote.add(name)
    if not allow_missing and remote != expected.keys():
        raise ValueError("Remote release is incomplete. Catalog unchanged.")
    return remote


def stage_release(tag, head, title, notes_file, files):
    """Resume an interrupted upload. Only read requests are retried after creation."""
    expected = {file.name: (file.stat().st_size, "sha256:" + digest(file)) for file in files}
    notes = notes_file.read_text(encoding="utf-8").strip()
    release = release_for_tag(tag)
    target = tag_target(tag)
    if release is None:
        if target:
            raise ValueError("Refusing to reuse an existing tag")
        gh("release", "create", tag, "--repo", REPO, "--target", head, "--draft", "--latest=false",
           "--title", title, "--notes-file", notes_file)
        # GitHub may not list a newly created draft immediately.
        for delay in (0, 1, 2, 4):
            time.sleep(delay)
            try:
                release = release_for_tag(tag)
            except subprocess.CalledProcessError:
                continue
            if release is not None:
                break
        if release is None:
            raise ValueError(f"Draft created but not readable: {tag}. Retry with the same directory.")

    # A retry may follow a successful publish but a failed catalog write. Only
    # accept tags from the independent branch, never from the development tree.
    commit = release["target_commitish"]
    if (not re.fullmatch("[0-9a-f]{40}", commit) or (target and target != commit)
            or (commit != head and api(f"compare/{commit}...{head}")["status"] != "ahead")
            or release["prerelease"]):
        raise ValueError("Release target differs from the distribution history")
    if release["draft"] and (release["body"] or "").replace("\r\n", "\n").strip() != notes:
        raise ValueError("Existing draft has different release notes. Upload cancelled.")
    remote = check_assets(release, expected, allow_missing=release["draft"])
    missing = [file for file in files if file.name not in remote]
    if missing:
        gh("release", "upload", tag, "--repo", REPO, *missing)
    if release["draft"]:
        draft = api(f"releases/{release['id']}")
        check_assets(draft, expected)
        if (not draft["draft"] or draft["target_commitish"] != commit or draft["prerelease"]
                or (draft["body"] or "").replace("\r\n", "\n").strip() != notes
                or draft["tag_name"] != tag or tag_target(tag) not in (None, commit)):
            raise ValueError("Release changed during upload")
    return release, expected


def verify_public_release(release, expected):
    live = api(f"releases/{release['id']}")
    check_assets(live, expected)
    tag = release["tag_name"]
    if (live["draft"] or live["prerelease"] or live["tag_name"] != tag
            or tag_target(tag) != release["target_commitish"]):
        raise ValueError(f"Release {tag} was not confirmed. Catalog unchanged.")
    return live


def current():
    refs = api(f"git/matching-refs/heads/{BRANCH}")
    if not any(item["ref"] == f"refs/heads/{BRANCH}" for item in refs):
        return None, None, {}
    head = api(f"git/ref/heads/{BRANCH}")["object"]["sha"]
    tree = api(f"git/trees/{head}")
    if not any(item["path"] == INDEX for item in tree["tree"]):
        return head, None, {}
    file = api(f"contents/{INDEX}?ref={head}")
    return head, file["sha"], read_index(base64.b64decode(file["content"]))


def initialize_branch():
    # A standalone distribution branch keeps GitHub's automatic source archives
    # separate from both the old public source tree and local development files.
    readme = """# LesPortal 官方插件目录

这里维护 LesPortal 的签名插件目录。请从 [Releases](https://github.com/LesilyMaple/LesPortal/releases) 下载 Windows 发行包、独立插件 ZIP 和开发者 SDK。

程序在用户选择「检查更新」时读取 `catalog-v1.json` 并核验签名。发布标签对应本分支的分发记录。GitHub 自动生成的 Source code 压缩包仅包含该记录，不是软件源码或安装包。

LesPortal 自有代码采用 MIT 许可。每个发行包附有相应的第三方许可材料。
"""
    tree = api("git/trees", "POST", tree=[
        {"path": "README.md", "mode": "100644", "type": "blob", "content": readme},
        {"path": "LICENSE", "mode": "100644", "type": "blob",
         "content": (ROOT / "LICENSE").read_text(encoding="utf-8")},
    ])
    commit = api("git/commits", "POST", tree=tree["sha"], parents=[],
                 message="初始化 LesPortal 官方插件分发记录")
    api("git/refs", "POST", ref=f"refs/heads/{BRANCH}", sha=commit["sha"])
    return commit["sha"]


def retired_plugins(rules, version):
    return {pid for pid, last in rules["retiredAfterHost"].items() if version_key(version) > version_key(last)}


def published_host(head, files):
    if HOST_INDEX not in files:
        return None, None, None
    file = api(f"contents/{HOST_INDEX}?ref={head}")
    data = base64.b64decode(file["content"])
    return file["sha"], data, read_host_index(data)


def update_catalog(message, catalog, previous, expected):
    update = dict(message=message, branch=BRANCH, content=base64.b64encode(catalog).decode("ascii"))
    if previous:
        update["sha"] = previous  # Fail closed if another publisher changed the catalog.
    api(f"contents/{INDEX}", "PUT", **update)
    if current()[2] != expected:
        raise ValueError("Published catalog verification failed")


def retire_from_snapshot(snapshot, retired):
    """A Host-only release can retire plugins without publishing a new ZIP."""
    _, previous, published = current()
    expected = verify_batch(snapshot)
    if expected != {k: v for k, v in published.items() if k not in retired}:
        raise ValueError("Published catalog changed before retirement")
    if expected != published:
        check_ui()
        update_catalog("从官方目录移除已停止独立发行的插件", (snapshot / INDEX).read_bytes(), previous, expected)


def publish(directory):
    check_ui()
    batch = verify_batch(directory)
    tag, = {item["tag"] for item in batch.values()}
    rules = json.loads(RULES.read_text(encoding="utf-8"))
    excluded = set(rules["deferred"])
    head, previous, published = current()
    if published.keys() & rules["retiredAfterHost"].keys():
        # Older Hosts still need this package if a plugin-only batch ships first.
        tree = api(f"git/trees/{head}")
        if tree["truncated"]:
            raise ValueError("Incomplete distribution tree")
        _, _, host = published_host(head, {item["path"] for item in tree["tree"]})
        if not host:
            raise ValueError("Missing stable Host catalog")
        excluded.update(retired_plugins(rules, host["version"]))
    merged = published.copy()
    for identifier, entry in batch.items():
        if identifier in excluded:
            raise ValueError(f"Plugin on hold: {identifier}")
        old = merged.get(identifier)
        if identifier in rules["retiredAfterHost"] and old != entry:
            raise ValueError(f"Cannot publish a new package for retired plugin {identifier}")
        if old and old != entry and tuple(map(int, entry["version"].split("."))) <= tuple(
                map(int, old["version"].split("."))):
            raise ValueError(f"Increment the released version of {identifier}")
        merged[identifier] = entry
    for identifier in excluded:
        merged.pop(identifier, None)
    paths = [directory / e["filename"] for e in batch.values()] + [directory / INDEX]
    hashes = directory / "SHA256SUMS.txt"
    if hashes.read_text(encoding="utf-8") != "".join(f"{digest(p)}  {p.name}\n" for p in sorted(paths)):
        raise ValueError("Invalid batch checksums")
    paths.append(hashes)
    notes = ["# LesPortal 官方插件 · Windows x64", "",
             "请先核对主程序版本。已有插件可在「插件管理」点「检查更新」，新插件可下载对应 ZIP 后选择「导入插件」。",
             "需要核验官方身份时，请按主程序发行说明使用完整包内的 App/Bundled/catalog-v1.json。本页目录仅包含当前批次。",
             "GitHub 自动生成的 Source code 压缩包仅含分发记录。请下载下方带插件名和版本号的附件。",
             "所有插件以当前用户权限运行。程序未做 Windows 代码签名，官方目录使用独立的 Ed25519 签名。", ""]
    notes.extend(f"- **{e['name']} {e['version']}**  `{e['filename']}`  {e['notes']}" for e in batch.values())
    with tempfile.TemporaryDirectory() as work:
        scratch = Path(work)
        catalog = None
        if merged != published:
            write_index(scratch, merged.values())
            catalog = (scratch / INDEX).read_bytes()
            if len(catalog) > 1_000_000:
                raise ValueError("Catalog too large for the GitHub Contents API")
        info = scratch / "release.md"
        info.write_text("\n".join(notes) + "\n", encoding="utf-8")
        if head is None:
            head = initialize_branch()
        release, expected = stage_release(tag, head, f"LesPortal 官方插件 · {tag[8:]}", info, paths)
        if release["draft"]:
            gh("release", "edit", tag, "--repo", REPO, "--latest=false", "--draft=false")
        live = verify_public_release(release, expected)
        if catalog is not None:
            update_catalog(f"发布 {tag} 插件目录", catalog, previous, merged)
        elif current()[2] != merged:
            raise ValueError("Published catalog verification failed")
        print(live["html_url"])


def fetch(output):
    if output.exists():
        raise FileExistsError(output)
    head, _, entries = current()
    if not entries:
        raise ValueError("No published official catalog")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as work:
        stage = Path(work) / "official-plugins"
        stage.mkdir()
        index = api(f"contents/{INDEX}?ref={head}")
        (stage / INDEX).write_bytes(base64.b64decode(index["content"]))
        for entry in entries.values():
            gh("release", "download", entry["tag"], "--repo", REPO,
               "--pattern", entry["filename"], "--dir", stage)
        verify_batch(stage)
        sums(stage, stage.iterdir())
        stage.rename(output)
    print(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--fetch", type=Path, help="Download the current catalog and all signed packages")
    mode.add_argument("--publish", type=Path, help="Publish a locally verified batch to GitHub")
    mode.add_argument("--check", type=Path, help="Verify a local batch only")
    args = parser.parse_args()
    if args.fetch:
        fetch(args.fetch.resolve())
    else:
        directory = (args.publish or args.check).resolve()
        verify_batch(directory)
        subprocess.run([BIN / "lesportal-host.exe", "--verify-official-bundle", directory], check=True)
        if args.publish:
            publish(directory)
        else:
            print("Verified", directory)
