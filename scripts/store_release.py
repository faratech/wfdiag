"""Publish the conventional three assets or verify an existing regular release."""

import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import zipfile

if __package__:
    from .store_candidate import PRODUCT, digest, require, tag_source
else:
    from store_candidate import PRODUCT, digest, require, tag_source


def github(*args: str) -> str:
    return subprocess.check_output(["gh", *args], text=True).strip()


def same_zip(path: Path, repo: str, asset: dict) -> bool:
    """ZIP timestamps can differ across builds. Match the exact two file contents."""
    if type(asset.get("id")) is not int or asset["id"] <= 0:
        return False
    raw = subprocess.check_output(["gh", "api", "-H", "Accept: application/octet-stream",
                                   f"repos/{repo}/releases/assets/{asset['id']}"])
    if "sha256:" + digest(raw) != asset.get("digest"):
        return False
    with zipfile.ZipFile(path) as local, zipfile.ZipFile(io.BytesIO(raw)) as remote:
        members = ["README.txt", "wfdiag.exe"]
        return (sorted(local.namelist()) == sorted(remote.namelist()) == members
                and all(local.getinfo(name).file_size == remote.getinfo(name).file_size
                        and local.read(name) == remote.read(name) for name in members))


def verify_assets(repo: str, release: dict, record: dict, files: dict[str, Path]) -> None:
    tag = "v" + record["version"]
    require(release.get("tag_name") == tag and release.get("prerelease") is False
            and release.get("draft") is False, "Expected a regular release for this tag")
    require(github("api", f"repos/{repo}/commits/refs/tags/{tag}", "--jq", ".sha")
            == record["application_commit"], "The remote tag changed")
    assets = release["assets"]
    require(len(assets) == len(files) and {a["name"] for a in assets} == set(files),
            "Release asset inventory does not match. No existing assets were changed.")
    for asset in assets:
        path = files[asset["name"]]
        require(asset["state"] == "uploaded" and (
            asset.get("digest") == "sha256:" + digest(path.read_bytes())
            or (path.suffix == ".zip" and same_zip(path, repo, asset))
        ), f"Unexpected release asset content for {path.name}")


def publish(record: dict, directory: Path) -> None:
    version = record["version"]
    require(re.fullmatch(r"\d+\.\d+\.\d+", version), "Invalid version")
    target = record["application_commit"]
    tag = f"v{version}"
    repo = os.environ["GITHUB_REPOSITORY"]
    current = tag_source(version)
    require(current in (None, target), "The existing tag points to different source")
    stem = f"{PRODUCT}_{version}"
    bundle = directory / "candidate" / f"{stem}.msixbundle"
    require(record["bundle"] == bundle.name and digest(bundle.read_bytes()) == record["sha256"],
            "Expected the reviewed bundle")
    paths = [bundle, *(directory / "downloads" / f"{stem}_{arch}.zip" for arch in ("x64","arm64"))]
    files = {p.name: p for p in paths}
    endpoint = f"repos/{repo}/releases"
    ids = github("api", "--paginate", endpoint + "?per_page=100", "--jq",
                 f'.[] | select(.tag_name == "{tag}") | .id').split()
    if not ids:
        github("release", "create", tag, "--target", target, "--title", f"WindowsForum Diagnostics {tag}",
               "--latest", "--notes-file", "release-notes.md", *map(str, files.values()))
    else:
        require(current == target and len(ids) == 1 and ids[0].isdigit(),
                "Release must have one matching tag")
    # Replaying the announcement never edits an existing release or replaces assets.
    release = json.loads(github("api", f"{endpoint}/tags/{tag}"))
    verify_assets(repo, release, record, files)
    print(f"Verified {tag} with one Store bundle and both architecture ZIPs.")


if __name__ == "__main__":
    try:
        require(os.environ.get("GITHUB_REF") == "refs/heads/main"
                and os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch"
                and os.environ.get("OPERATION") == "release", "Use the protected announcement job")
        publish(json.loads(Path("inspection.json").read_text(encoding="utf-8")), Path("."))
    except (ValueError, OSError, KeyError, zipfile.BadZipFile, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
