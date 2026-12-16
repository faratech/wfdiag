"""Rewrap a reviewed tag's two MSIX files with a fresh MakeAppx bundle clock.

Only an explicitly requested build on main may use a prior artifact. Verify
the original signed provenance before extracting the two known members.
Never install, sign, submit or edit any application package.
"""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile
import xml.etree.ElementTree as ET

if __package__:
    from . import store_candidate as candidate
else:
    import store_candidate as candidate

probe = candidate.probe
require = candidate.require


def extract(original: Path, approved: dict, packages: Path) -> None:
    require(candidate.digest(original.read_bytes()) == approved["sha256"],
            "Original bundle does not match the recorded SHA-256")
    with zipfile.ZipFile(original) as archive:
        names = candidate.unique_names(archive)
        members = {arch: f"{original.stem}_{arch}.msix" for arch in probe.TARGETS}
        require(names == set(members.values()) | {candidate.BUNDLE_MANIFEST, "AppxBlockMap.xml",
                                                   "[Content_Types].xml"}, "Unexpected source bundle members")
        for arch, name in members.items():
            raw = archive.read(name)
            require(candidate.digest(raw) == approved["payloads"][arch]["msix_sha256"],
                    f"{arch} source package hash changed")
            dest = packages / name
            dest.write_bytes(raw)
            probe.assert_msix_contract(dest, probe.TARGETS[arch])


def main() -> None:
    require(os.environ.get("GITHUB_REF") == "refs/heads/main"
            and os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch",
            "Repackaging requires a manual build on main")
    version = probe.canonical_version()
    wanted = os.environ.get("REQUESTED_VERSION")
    require(not wanted or wanted == version, "Version must match version.json")
    revision = candidate.tag_source(version)
    require(revision, "Repackaging requires an existing version tag")
    prior = candidate.reviewed_application(version, revision)
    repo = os.environ["GITHUB_REPOSITORY"]
    output = Path("msix-build")
    output.mkdir()
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / "source"
        packages = Path(tmp) / "packages"
        packages.mkdir()
        subprocess.run(["gh", "run", "download", prior["run_id"], "--repo", repo,
                        "--name", "msixbundle-unsigned", "--dir", str(source)], check=True)
        original = candidate.one_bundle(source, version)
        candidate.verify_build(prior, original)
        extract(original, prior, packages)
        bundle = output / prior["bundle"]
        probe.pack_bundle(probe.find_makeappx(), packages, bundle)
        record = candidate.inspect(output, version, os.environ["GITHUB_SHA"], os.environ["GITHUB_RUN_ID"])
        candidate.bind_tag(record)
        require(record["application_commit"] == revision and record["payloads"] == prior["payloads"],
                "Repackaging must preserve both MSIX files and their executables")
        for arch in probe.TARGETS:
            dest = Path("artifacts") / arch
            dest.mkdir(parents=True)
            with zipfile.ZipFile(packages / f"{bundle.stem}_{arch}.msix") as package:
                (dest / probe.STORE_EXECUTABLE).write_bytes(package.read(probe.STORE_EXECUTABLE))
    candidate.write_record(record, Path("candidate.json"))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, zipfile.BadZipFile, ET.ParseError,
            subprocess.CalledProcessError, probe.ProbeBuildError) as error:
        sys.exit(str(error))
