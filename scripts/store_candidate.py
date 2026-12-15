"""Inspect a single unsigned Store candidate without contacting Partner Center."""

from __future__ import annotations

import argparse
import hashlib
import importlib
import json
import os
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
                and identity.get("Publisher") == probe.STORE_PUBLISHER
                and identity.get("Version") == version + ".0", "Wrong bundle identity or version")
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
        "version": version, "commit": commit, "run_id": run_id, "bundle": path.name,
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


def verify_origin(record: dict, bundle: Path) -> None:
    """Verify the Actions run and the signed subject against the reviewed source."""
    repo = os.environ["GITHUB_REPOSITORY"]
    run = json.loads(subprocess.check_output(
        ["gh", "api", f"repos/{repo}/actions/runs/{record['run_id']}"], text=True
    ))
    require(run.get("status") == "completed" and run.get("conclusion") == "success"
            and run.get("head_sha") == record["commit"] and run.get("path") == WORKFLOW
            and run.get("head_repository", {}).get("full_name") == repo
            and run.get("event") in {"push", "workflow_dispatch"},
            "Run is incomplete or does not match the approved workflow and source")
    subprocess.run(["git", "merge-base", "--is-ancestor", record["commit"], "HEAD"], check=True)
    # Review evidence may be committed later. Source, manifest and build inputs
    # must continue to match the selected candidate.
    subprocess.run(["git", "diff", "--quiet", record["commit"], "HEAD", "--",
                    "apps", "crates", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml",
                    "AppxManifest.xml", "version.json", WORKFLOW, "scripts/build-reactor-msix-probe.py"],
                   check=True)
    subprocess.run(["gh", "attestation", "verify", str(bundle), "--repo", repo,
                    "--signer-workflow", f"github.com/{repo}/{WORKFLOW}",
                    "--source-digest", record["commit"]], check=True)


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
    args.record.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    summary = (f"### Inspected WFDiag {args.version} candidate\n\n"
               f"- Build run `{record['run_id']}`\n- Source `{record['commit']}`\n"
               f"- Unsigned bundle `{record['bundle']}`\n- SHA-256 `{record['sha256']}`\n")
    print(summary)
    if file := os.getenv("GITHUB_STEP_SUMMARY"):
        with open(file, "a", encoding="utf-8") as handle:
            handle.write(summary)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, zipfile.BadZipFile, ET.ParseError,
            subprocess.CalledProcessError, probe.ProbeBuildError) as error:
        sys.exit(str(error))
