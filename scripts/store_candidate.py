"""Inspect a single unsigned Store candidate without contacting Partner Center."""

from __future__ import annotations

import argparse
import hashlib
import importlib
import json
import os
from datetime import datetime
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile

if __package__:
    from . import release_content
else:
    import release_content

probe = importlib.import_module(f"{__package__ + '.' if __package__ else ''}build-reactor-msix-probe")
WORKFLOW = ".github/workflows/build-and-publish-store.yml"
PRODUCT = "WindowsForum_Diagnostics"
BUNDLE_MANIFEST = "AppxMetadata/AppxBundleManifest.xml"
PACKAGE_METADATA = {"AppxManifest.xml", "AppxBlockMap.xml", "[Content_Types].xml"}


# Immutable release history, not a source for the application version.
# The last published MakeAppx bundle before the 2.6.3 packaging change.
LAST_LEGACY_BUNDLE = (2026, 1205, 313, 0)
APPLICATION_INPUTS = ("apps", "crates", "Cargo.lock", "Cargo.toml", ".cargo",
                      "rust-toolchain.toml", "AppxManifest.xml", "version.json")


def version_parts(value: str) -> tuple[int, ...]:
    """Parse canonical numeric Store versions without lexical comparisons."""
    require(isinstance(value, str) and re.fullmatch(r"(?:0|[1-9][0-9]{0,4})(?:\.(?:0|[1-9][0-9]{0,4})){3}", value),
            "Invalid Store version")
    parts = tuple(int(x) for x in value.split("."))
    require(parts[0] > 0 and max(parts) <= 65535, "Store version is out of range")
    return parts


def bundle_time(value: str) -> datetime:
    """MakeAppx encodes UTC as year.monthday.hourminute.0, dropping leading zeros."""
    parts = version_parts(value)
    year, day, time, revision = parts
    require(parts > LAST_LEGACY_BUNDLE and revision == 0, "Store bundle version must advance past 2.6.2")
    try:
        return datetime(year, day // 100, day % 100, time // 100, time % 100)
    except ValueError as exc:
        raise ValueError("Invalid MakeAppx bundle date or time") from exc


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def require(condition: object, message: str) -> None:
    if not condition:
        raise ValueError(message)


def one_bundle(directory: Path, version: str) -> Path:
    require(version == probe.canonical_version(), "Version does not match this checkout")
    path = directory / f"{PRODUCT}_{version}.msixbundle"
    bundles = [p for p in directory.rglob("*") if p.suffix.lower() == ".msixbundle"]
    require(bundles == [path] and path.is_file() and not path.is_symlink(),
            f"Expected exactly one bundle named {path.name} in {directory}")
    return path


def unique_names(archive: zipfile.ZipFile) -> set[str]:
    names = archive.namelist()
    require(len({name.casefold() for name in names}) == len(names), "Duplicate archive members")
    return set(names)


def inspect(directory: Path, version: str, commit: str, run_id: str,
            expected: str | None = None, downloads: Path | None = None) -> dict:
    require(re.fullmatch(r"[a-f0-9]{40}", commit), "A full candidate commit is required")
    require(re.fullmatch(r"[1-9][0-9]*", run_id), "A candidate run ID is required")
    path = one_bundle(directory, version)
    sha = digest(path.read_bytes())
    require(expected is None or sha == expected, "The bundle SHA-256 does not match the reviewed file")
    payloads = {}
    executables = {}
    with zipfile.ZipFile(path) as bundle, tempfile.TemporaryDirectory() as tmp:
        names = unique_names(bundle)
        package_names = {f"{path.stem}_{arch}.msix" for arch in probe.TARGETS}
        require(names == package_names | {BUNDLE_MANIFEST, "AppxBlockMap.xml", "[Content_Types].xml"},
                "Unexpected bundle contents or missing architecture")
        root = ET.fromstring(bundle.read(BUNDLE_MANIFEST))
        identity = root.find("./{*}Identity")
        require(identity is not None and identity.get("Name") == probe.STORE_IDENTITY_NAME
                and identity.get("Publisher") == probe.STORE_PUBLISHER, "Wrong bundle identity")
        bundle_version = identity.get("Version", "")
        bundle_time(bundle_version)
        rows = root.findall("./{*}Packages/{*}Package")
        require(len(rows) == len(probe.TARGETS), "Expected two application packages")
        application = ET.parse(probe.STORE_MANIFEST).getroot()
        assets = probe.manifest_asset_paths(application)
        for arch, target in probe.TARGETS.items():
            name = f"{path.stem}_{arch}.msix"
            require(any(row.get("FileName") == name and row.get("Type") == "application"
                        and row.get("Version") == version + ".0" and row.get("Architecture") == arch
                        for row in rows), f"Wrong {arch} package in bundle manifest")
            package = Path(tmp) / name
            raw = bundle.read(name)
            package.write_bytes(raw)
            probe.assert_msix_contract(package, target)
            with zipfile.ZipFile(package) as msix:
                require(unique_names(msix) == assets | PACKAGE_METADATA | {probe.STORE_EXECUTABLE},
                        f"Unexpected {arch} package contents")
                require(msix.testzip() is None, f"Corrupt {arch} package")
                exe = msix.read(probe.STORE_EXECUTABLE)
            payloads[arch] = {"msix_sha256": digest(raw), "exe_sha256": digest(exe)}
            executables[arch] = exe
    record = {
        "version": version, "bundle_version": bundle_version, "commit": commit,
        "application_commit": commit, "run_id": run_id, "bundle": path.name,
        "sha256": sha, "payloads": payloads, "profile": "release", "signed": False,
        "deployment": "framework-dependent", "features": [],
    }
    if downloads:
        # Always package the exact bytes extracted from the inspected bundle.
        downloads.mkdir(parents=True, exist_ok=True)
        for arch, exe in executables.items():
            with zipfile.ZipFile(downloads / f"{path.stem}_{arch}.zip", "w", zipfile.ZIP_DEFLATED) as out:
                out.writestr(probe.STORE_EXECUTABLE, exe)
                readme = release_content.archive_instructions(release_content.ROOT, arch)
                out.writestr("README.txt", readme.replace("\n", "\r\n"))
    return record


def verify_build(record: dict, bundle: Path) -> None:
    """Validate the completed build and its attested bundle, including prior inputs."""
    require(re.fullmatch(r"[1-9][0-9]*", record["run_id"])
            and re.fullmatch(r"[0-9a-f]{40}", record["commit"])
            and digest(bundle.read_bytes()) == record["sha256"], "Invalid build reference or digest")
    repo = os.environ["GITHUB_REPOSITORY"]
    run = json.loads(subprocess.check_output(
        ["gh", "api", f"repos/{repo}/actions/runs/{record['run_id']}"], text=True
    ))
    require(run.get("status") == "completed" and run.get("conclusion") == "success"
            and run.get("head_sha") == record["commit"] and run.get("path") == WORKFLOW
            and run.get("head_repository", {}).get("full_name") == repo
            and run.get("event") in {"push", "workflow_dispatch"},
            "Run is incomplete or does not match the approved workflow and source")
    subprocess.run(["gh", "attestation", "verify", str(bundle), "--repo", repo,
                    "--signer-workflow", f"github.com/{repo}/{WORKFLOW}",
                    "--source-digest", record["commit"]], check=True)


def tag_source(version: str) -> str | None:
    """Resolve an existing tag as a commit without ever changing it."""
    require(version == probe.canonical_version(), "Tag version does not match this checkout")
    ref = f"refs/tags/v{version}"
    exists = subprocess.run(["git", "show-ref", "--verify", "--quiet", ref], check=False)
    if exists.returncode == 1:
        return None
    exists.check_returncode()
    return subprocess.check_output(["git", "rev-parse", "--verify", ref + "^{commit}"], text=True).strip()


def reviewed_application(version: str, revision: str) -> dict:
    """Only accept the exact two approved packages from the tagged application."""
    require(re.fullmatch("[0-9a-f]{40}", revision) and version == probe.canonical_version(),
            "Invalid tagged application reference")
    subprocess.run(["git", "merge-base", "--is-ancestor", revision, "HEAD"], check=True)
    subprocess.run(["git", "diff", "--quiet", revision, "HEAD", "--", *APPLICATION_INPUTS], check=True)
    path = release_content.ROOT / "docs/validation" / f"{version}-{revision[:7]}-preflight.json"
    reviewed = json.loads(path.read_text(encoding="utf-8"))
    previous = reviewed["candidate"]
    require(reviewed["applicationCommit"] == previous["commit"] == revision
            and reviewed["applicationVersion"] == previous["version"] == version
            and previous["bundle"] == f"{PRODUCT}_{version}.msixbundle"
            and previous["profile"] == "release" and previous["signed"] is False
            and previous["features"] == [] and previous["deployment"] == "framework-dependent"
            and set(previous["payloads"]) == set(probe.TARGETS)
            and re.fullmatch(r"[1-9][0-9]*", previous["run_id"])
            and re.fullmatch(r"[a-f0-9]{64}", previous["sha256"]),
            "The preflight record does not identify this tagged Store release")
    return previous


def bind_tag(record: dict) -> None:
    """A packaging-only build must preserve all original signed-off input bytes."""
    source = tag_source(record["version"])
    if source and source != record["commit"]:
        original = reviewed_application(record["version"], source)
        require(record["payloads"] == original["payloads"],
                "Existing release tag requires the exact reviewed MSIX and executable hashes")
        record["application_commit"] = source
        record["repackaged_from"] = original["run_id"]


def verify_origin(record: dict, bundle: Path) -> None:
    """Require provenance for the packaging revision and bind any existing tag."""
    verify_build(record, bundle)
    subprocess.run(["git", "merge-base", "--is-ancestor", record["commit"], "HEAD"], check=True)
    subprocess.run(["git", "diff", "--quiet", record["commit"], "HEAD", "--", *APPLICATION_INPUTS,
                    WORKFLOW, "scripts/build-reactor-msix-probe.py", "scripts/rebundle_store.py",
                    "scripts/store_candidate.py"], check=True)
    bind_tag(record)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--sha256")
    parser.add_argument("--verify-origin", action="store_true")
    parser.add_argument("--downloads", type=Path)
    parser.add_argument("--record", type=Path, required=True)
    args = parser.parse_args()
    if args.verify_origin and not args.sha256:
        parser.error("Promotion requires the reviewed SHA-256")
    record = inspect(args.directory, args.version, args.commit, args.run_id, args.sha256, args.downloads)
    if args.verify_origin:
        verify_origin(record, args.directory / record["bundle"])
    write_record(record, args.record)


def write_record(record: dict, path: Path) -> None:
    path.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    summary = (f"### Inspected WFDiag {record['version']} candidate\n\n"
               f"- Build run `{record['run_id']}`\n- Source `{record['commit']}`\n"
               f"- Application source `{record['application_commit']}`\n"
               f"- Store bundle version `{record['bundle_version']}`\n"
               f"- Unsigned bundle `{record['bundle']}`\n- SHA-256 `{record['sha256']}`\n")
    print(summary)
    if file := os.getenv("GITHUB_STEP_SUMMARY"):
        with open(file, "a", encoding="utf-8") as handle:
            handle.write(summary)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, zipfile.BadZipFile, ET.ParseError,
            subprocess.CalledProcessError, probe.ProbeBuildError) as error:
        sys.exit(str(error))
