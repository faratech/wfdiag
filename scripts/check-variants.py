"""Validate reactor-baselines/variants.json and the captures it references.

The variants document tracks rendering-parity captures outside the main
readiness manifest: theme and motion variants over deterministic fixture
states, plus the open rendering-defect list (seeded with the owner-reported
process-list refresh divergence).

Read-only: exits 0 when every record is structurally valid, references an
existing PNG whose SHA-256 matches, and covers the required default set.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import struct
import sys
from pathlib import Path

REQUIRED_DEFAULT_STATES = (
    "diagnostics-populated-dark-normal",
    "diagnostics-populated-light-normal",
    "monitor-empty-dark-normal",
    "monitor-empty-light-normal",
    "processes-empty-dark-normal",
    "processes-empty-light-normal",
    "settings-bottom-dark-normal",
    "settings-bottom-light-normal",
)

REQUIRED_DEFECT_IDS = ("processes-refresh-rendering",)


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest().upper()


def matches_viewport(record: dict, path: Path) -> bool:
    """Compare the raw, window-only PNG to the actual per-monitor DPI."""
    dpi, width, height = (record.get(k) for k in ("dpi", "logicalWidth", "logicalHeight"))
    if not all(type(value) is int and value > 0 for value in (dpi, width, height)):
        return False
    if record.get("scale") != dpi / 96:
        return False
    with path.open("rb") as stream:
        header = stream.read(24)
    return (
        len(header) == 24
        and header[:16] == b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"
        and struct.unpack(">II", header[16:]) == (round(width * dpi / 96), round(height * dpi / 96))
    )


def evaluate(document: dict, root: Path, *, reviewed: bool = False) -> list[dict]:
    findings: list[dict] = []

    def finding(severity: str, code: str, message: str) -> None:
        findings.append(
            {"severity": severity, "code": code, "message": message})

    if document.get("schema") != 1:
        finding("error", "variants.schema",
                f"variants schema must be 1, found {document.get('schema')!r}")

    defects = document.get("defects") or []
    defect_ids = {entry.get("id") for entry in defects}
    for required in REQUIRED_DEFECT_IDS:
        if required not in defect_ids:
            finding("error", "variants.defects",
                    f"variants document is missing the required defect '{required}'")

    variants = document.get("variants") or []
    if reviewed and not re.fullmatch(
        r"[0-9a-f]{40}", str((document.get("capture") or {}).get("sourceRevision", ""))
    ):
        finding("error", "variants.provenance", "missing capture source revision")
    seen: dict[str, dict] = {}
    for record in variants:
        identifier = record.get("id")
        if not identifier:
            finding("error", "variants.record", "a variant record has no id")
            continue
        if identifier in seen:
            finding("error", "variants.record",
                    f"duplicate variant id '{identifier}'")
            continue
        seen[identifier] = record

        png = record.get("png")
        expected_hash = record.get("sha256")
        if not png or not expected_hash:
            finding("error", "variants.capture",
                    f"variant '{identifier}' is missing its png path or sha256")
            continue
        png_path = root / png
        if reviewed:
            # A report may live anywhere. The repository's reviewed references
            # must resolve from a clean checkout on both Linux and Windows.
            captures = (root / "reactor-baselines" / "captures").resolve()
            if (Path(png).is_absolute() or ".." in Path(png).parts
                    or not png_path.resolve().is_relative_to(captures)
                    or png_path.name != f"{identifier}.png"):
                finding("error", "variants.path",
                        f"variant '{identifier}' needs a repository-relative capture path")
                continue
            motion = "reduced" if record.get("reducedMotion") else "normal"
            contrast = "-high-contrast" if record.get("highContrast") else ""
            if (not isinstance(record.get("reducedMotion"), bool)
                    or not isinstance(record.get("highContrast"), bool)
                    or record.get("theme") not in ("dark", "light", "system")
                    or identifier != f"{record.get('state')}-{record.get('theme')}-{motion}{contrast}"):
                finding("error", "variants.identity", f"metadata does not match '{identifier}'")
            if (record.get("applicationVersion") != document.get("applicationVersion")
                    or record.get("architecture") not in ("x64", "arm64")
                    or not record.get("observedText")
                    or not record.get("capturedAtUtc")
                    or not re.fullmatch(r"[0-9a-fA-F]{64}", str(record.get("executableSha256", "")))):
                finding("error", "variants.provenance",
                        f"variant '{identifier}' is missing consistent build or state evidence")
        if not png_path.is_file():
            finding("error", "variants.capture",
                    f"variant '{identifier}' references a missing file: {png}")
            continue
        if (reviewed or "dpi" in record) and not matches_viewport(record, png_path):
            finding("error", "variants.viewport",
                    f"variant '{identifier}' is missing or disagrees with PNG geometry or DPI")
        actual = sha256_of(png_path)
        if actual != expected_hash:
            finding("error", "variants.capture",
                    f"variant '{identifier}' sha256 mismatch ({expected_hash} != {actual})")

        for field in ("theme", "state", "applicationVersion"):
            if not record.get(field):
                finding("error", "variants.record",
                        f"variant '{identifier}' is missing '{field}'")

    for required in REQUIRED_DEFAULT_STATES:
        if required not in seen:
            finding("blocker", "variants.coverage",
                    f"the required default variant '{required}' has not been captured")

    return findings


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", default="reactor-baselines/variants.json")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    manifest_path = Path(args.manifest)
    root = manifest_path.parent.parent
    if not manifest_path.is_file():
        print(json.dumps({
            "ready": False,
            "findings": [{"severity": "error", "code": "variants.manifest",
                          "message": f"variants manifest not found: {manifest_path}"}],
        }, indent=2))
        return 1

    # PowerShell Set-Content writes a UTF-8 BOM; tolerate it.
    document = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
    tracked = Path(__file__).resolve().parents[1] / "reactor-baselines" / "variants.json"
    findings = evaluate(document, root, reviewed=manifest_path.resolve() == tracked)
    blockers = sum(1 for item in findings if item["severity"] == "blocker")
    errors = sum(1 for item in findings if item["severity"] == "error")
    report = {
        "ready": blockers == 0 and errors == 0,
        "counts": {
            "blocker": blockers,
            "error": errors,
            "variant": len(document.get("variants") or []),
            "defect": len(document.get("defects") or []),
        },
        "findings": findings,
    }
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        for item in findings:
            print(f"{item['severity']}: {item['code']}: {item['message']}")
        state = "READY" if report["ready"] else "NOT READY"
        print(f"variants: {state} "
              f"({report['counts']['variant']} variants, "
              f"{blockers} blockers, {errors} errors)")
    return 0 if report["ready"] else 1


if __name__ == "__main__":
    sys.exit(main())
