"""Finalize GitHub assets only in the approved post-publication job."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys

if __package__:
    from .store_candidate import digest, require, tag_source
else:
    from store_candidate import digest, require, tag_source


def preview_assets(record: dict, release: dict, expected: dict[str, str]) -> set[str]:
    """Permit retries after a partial upload, never replace or delete an asset."""
    marker = f"<!-- wfdiag-source-prerelease {record['application_commit']} {record['sha256']} -->"
    require(release.get("tag_name") == "v" + record["version"]
            and release.get("target_commitish") == record["application_commit"]
            and release.get("prerelease") is True and release.get("draft") is False
            and release.get("immutable") is False
            and (release.get("body") or "").rstrip().endswith(marker),
            "The existing release is not the expected WFDiag source prerelease")
    present = set()
    for item in release["assets"]:
        name = item["name"]
        require(name in expected and name not in present and item.get("state") == "uploaded"
                and item.get("digest") == "sha256:" + expected[name],
                "Unexpected or changed prerelease asset. Nothing was overwritten.")
        present.add(name)
    return present


def github(*args: str) -> str:
    return subprocess.check_output(["gh", *args], text=True).strip()


def publish(record: dict, files: list[Path]) -> None:
    version = record["version"]
    require(re.fullmatch(r"\d+\.\d+\.\d+", version), "Invalid version")
    target = record["application_commit"]
    tag = f"v{version}"
    title = f"WindowsForum Diagnostics {tag}"
    repo = os.environ["GITHUB_REPOSITORY"]
    current = tag_source(version)
    require(current in (None, target), "The existing tag points to different source")
    endpoint = f"repos/{repo}/releases"
    ids = github("api", "--paginate", endpoint + "?per_page=100", "--jq",
                 f'.[] | select(.tag_name == "{tag}") | .id').split()
    if not ids:
        github("release", "create", tag, "--target", target, "--title", title,
               "--notes-file", "release-notes.md", *map(str, files))
        return
    require(current == target and len(ids) == 1 and ids[0].isdigit(),
            "Release must have one matching tag")
    url = f"{endpoint}/{ids[0]}"
    expected = {path.name: digest(path.read_bytes()) for path in files}
    require(len(expected) == len(files) and expected.get(record["bundle"]) == record["sha256"],
            "Missing or changed Store release payload")

    def check():
        release = json.loads(github("api", url))
        return preview_assets(record, release, expected)

    present = check()
    missing = [str(path) for path in files if path.name not in present]
    if missing:
        github("release", "upload", tag, *missing)
    require(check() == set(expected), "Incomplete GitHub release upload")
    require(tag_source(version) == target, "Release tag changed")
    github("release", "edit", tag, "--verify-tag", "--title", title,
           "--notes-file", "release-notes.md", "--prerelease=false", "--latest")


if __name__ == "__main__":
    try:
        require(os.environ.get("GITHUB_REF") == "refs/heads/main"
                and os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch"
                and os.environ.get("OPERATION") == "release", "Use the protected announcement job")
        inspection = Path("inspection.json")
        data = json.loads(inspection.read_text(encoding="utf-8"))
        downloads = [Path("downloads") / f"{Path(data['bundle']).stem}_{arch}.zip"
                     for arch in ("x64", "arm64")]
        publish(data, [Path("candidate") / data["bundle"], *downloads, inspection])
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
