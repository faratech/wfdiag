"""Check one reviewed set of signed Store screenshots. Dry run by default.

The Windows capture helper is responsible for checking the installed package.
This importer verifies its records, stages the original bytes and runs the
existing baseline checks. It never sets a cutover or backend status to passed.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib
import json
import re
import shutil
import sys
import tempfile
import xml.etree.ElementTree as ET
from datetime import datetime, timedelta
from pathlib import Path, PureWindowsPath

readiness = importlib.import_module(
    (f"{__package__}." if __package__ else "") + "check-reactor-readiness"
)
ROOT = Path(__file__).resolve().parent.parent
MANIFEST = Path("reactor-baselines/manifest.json")


def load_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8-sig"))


def validate_capture_set(root: Path, source: Path, stage: Path, manifest: dict) -> Path:
    baseline = manifest["baseline"]
    version = load_json(root / "version.json")["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Invalid project version")
    app = ET.parse(root / "AppxManifest.xml").find(".//{*}Application")
    identity = manifest["store_identity"]
    family = baseline["source_package"]["package_family_name"]
    publisher_id = family.removeprefix(identity["name"] + "_")
    records = baseline["screenshots"]
    if len(records) != 18 or len({item["id"] for item in records}) != 18:
        raise ValueError("Expected the 18 distinct core screenshot states")

    package = None
    folder = None
    for record in records:
        state = record["id"]
        if not re.fullmatch(r"[a-z0-9-]+-dark", state) or record["theme"] != "dark":
            raise ValueError(f"Invalid core state {state!r}")
        png = readiness._safe_repo_path(source, state + ".png").read_bytes()
        sidecar = readiness._safe_repo_path(source, state + ".capture.json").read_bytes()
        meta = json.loads(sidecar.decode("utf-8-sig"))
        if meta.get("package_version") != version + ".0":
            raise ValueError(f"{state} requires the signed Store build {version}.0")
        arch = meta["architecture"]
        if arch not in {"X64", "Arm64"}:
            raise ValueError(f"Unexpected Store architecture for {state}")
        full_name = f"{identity['name']}_{version}.0_{arch.lower()}__{publisher_id}"
        executable = PureWindowsPath(meta["executable"])
        captured = datetime.fromisoformat(meta["captured_at_utc"])
        binary_hash = meta["executable_sha256"].lower()
        if (executable.name != app.attrib["Executable"] or executable.parent.name != full_name
                or not re.fullmatch(r"[a-f0-9]{64}", binary_hash)
                or captured.utcoffset() != timedelta(0)):
            raise ValueError(f"Inconsistent executable or timestamp in {state}")
        image_hash = hashlib.sha256(png).hexdigest()
        expected = {
            "state": state,
            "source_application_version": version,
            "signature_kind": "Store",
            "package_full_name": full_name,
            "package_family_name": family,
            "publisher": identity["publisher"],
            "aumid": f"{family}!{app.attrib['Id']}",
            "png_sha256": image_hash.upper(),
        }
        for field, value in expected.items():
            if meta.get(field) != value:
                raise ValueError(f"Incorrect or missing {field} in {state}")
        observed = {
            "name": identity["name"], "package_full_name": full_name, "package_family_name": family,
            "version": meta["package_version"], "architecture": arch, "signature_kind": meta["signature_kind"],
            "executable_sha256": binary_hash,
        }
        if package is None:
            package = observed
            folder = MANIFEST.parent / "captures" / f"store-{version}-{arch.lower()}"
            (stage / folder).mkdir(parents=True)
        elif package != observed:
            raise ValueError(f"Do not mix architectures or executables in {state}")
        image_path = folder / (state + ".png")
        metadata_path = folder / (state + ".capture.json")
        (stage / image_path).write_bytes(png)
        (stage / metadata_path).write_bytes(sidecar)
        record.update(
            path=image_path.as_posix(), sha256=image_hash, source_application_version=version,
            capture_metadata={"path": metadata_path.as_posix(), "sha256": hashlib.sha256(sidecar).hexdigest()},
        )

    baseline.update(
        application_version=version, source_package=package,
        capture_platform="Microsoft Store-signed WindowsForum Diagnostics",
        capture_status=f"18 dark-theme states from Store {version}. Variant and acceptance reviews are separate.",
    )
    # Run exactly the shipping hash, geometry and metadata checks in isolation.
    for name in ["version.json", *(asset["path"] for asset in baseline["assets"])]:
        destination = readiness._safe_repo_path(stage, name)
        destination.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(readiness._safe_repo_path(root, name), destination)
    report = readiness.ReadinessReport(str(stage), str(stage / MANIFEST))
    readiness._check_baselines(stage, report, manifest)
    if not report.ready:
        failures = [f"{x.code} {x.details}" for x in report.findings if x.severity != "pass"]
        raise ValueError("\n".join(failures))
    return folder


def import_set(root: Path, source: Path, *, apply: bool = False) -> Path:
    current = root / MANIFEST
    original = current.read_bytes()
    manifest = json.loads(original)
    with tempfile.TemporaryDirectory(dir=current.parent if apply else None) as work:
        stage = Path(work)
        relative = validate_capture_set(root, source, stage, manifest)
        if apply:
            destination = readiness._safe_repo_path(root, relative.as_posix())
            if destination.exists():
                raise FileExistsError(f"Refusing to overwrite existing captures at {destination}")
            if current.read_bytes() != original:
                raise ValueError("Readiness manifest changed during import")
            new_manifest = stage / MANIFEST
            new_manifest.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n",
                                    encoding="utf-8", newline="\n")
            destination.parent.mkdir(exist_ok=True, parents=True)
            (stage / relative).rename(destination)
            try:
                new_manifest.replace(current)
            except OSError:
                destination.rename(stage / relative)
                raise
    return relative


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="One Windows capture directory of PNGs and .capture.json files")
    parser.add_argument("--apply", action="store_true", help="Import the visually reviewed set into the checkout")
    args = parser.parse_args()
    try:
        dest = import_set(ROOT, args.source, apply=args.apply)
    except (OSError, KeyError, ValueError, TypeError, AttributeError, ET.ParseError) as error:
        print(f"Capture set rejected — {error}", file=sys.stderr)
        return 1
    print(f"{'Imported' if args.apply else 'Verified'} 18 states for {dest}. No gate status changed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
