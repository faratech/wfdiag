#!/usr/bin/env python3
"""Fail when release/package/UI version sources disagree."""

from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def read_json(path: str) -> dict:
    return json.loads((ROOT / path).read_text(encoding="utf-8"))


def extract(path: str, pattern: str, label: str) -> str:
    text = (ROOT / path).read_text(encoding="utf-8")
    match = re.search(pattern, text, re.MULTILINE)
    if not match:
        raise ValueError(f"{label}: version marker not found in {path}")
    return match.group(1)


def validate_reactor_version_source() -> None:
    build_source = extract(
        "apps/wfdiag/build.rs",
        r'const\s+APP_VERSION_SOURCE:\s*&str\s*=\s*"([^"]+)"',
        "Reactor build version source",
    )
    display_environment = extract(
        "apps/wfdiag/src/app/consts.rs",
        r'const\s+APP_VERSION:\s*&str\s*=\s*env!\("([^"]+)"\)',
        "Reactor UI version source",
    )
    build_script = (ROOT / "apps/wfdiag/build.rs").read_text(encoding="utf-8")

    if build_source != "../../version.json":
        raise ValueError(
            "Reactor build version source must point to canonical ../../version.json; "
            f"got {build_source!r}"
        )
    if display_environment != "WFDIAG_APP_VERSION":
        raise ValueError(
            "Reactor UI must read WFDIAG_APP_VERSION; "
            f"got {display_environment!r}"
        )
    if "cargo:rustc-env=WFDIAG_APP_VERSION={version}" not in build_script:
        raise ValueError(
            "Reactor build script does not export the canonical version as "
            "WFDIAG_APP_VERSION"
        )


TOOLCHAIN_ACTION = re.compile(r"dtolnay/rust-toolchain@([^\s#]+)")


def toolchain_pin_mismatches(root: Path = ROOT) -> list[str]:
    """Workflow steps that install a toolchain other than `rust-toolchain.toml`'s.

    Cargo builds with the pinned channel whatever a workflow installed, so a
    stale workflow pin costs a wasted download and leaves the components and
    targets it asked for on the wrong toolchain.
    """
    channel = tomllib.loads((root / "rust-toolchain.toml").read_text(encoding="utf-8"))[
        "toolchain"
    ]["channel"]
    mismatches = []
    for workflow in sorted((root / ".github" / "workflows").glob("*.yml")):
        text = workflow.read_text(encoding="utf-8")
        for line_number, line in enumerate(text.splitlines(), start=1):
            for match in TOOLCHAIN_ACTION.finditer(line):
                if match.group(1) != channel:
                    relative = workflow.relative_to(root).as_posix()
                    mismatches.append(
                        f"{relative}:{line_number} installs {match.group(1)}, "
                        f"rust-toolchain.toml pins {channel}"
                    )
    return mismatches


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--expected", help="Expected tag/manual release version")
    args = parser.parse_args()

    canonical = str(read_json("version.json")["version"])
    if not re.fullmatch(r"\d+\.\d+\.\d+", canonical):
        print(f"ERROR: version.json contains invalid SemVer {canonical!r}", file=sys.stderr)
        return 1
    shell_toml = tomllib.loads((ROOT / "apps/wfdiag/Cargo.toml").read_text(encoding="utf-8"))
    cargo_lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    appx = (ROOT / "AppxManifest.xml").read_text(encoding="utf-8")
    appx_match = re.search(r'<Identity\b[^>]*\bVersion="([^"]+)"', appx, re.DOTALL)
    if not appx_match:
        print("ERROR: AppxManifest.xml has no Identity Version", file=sys.stderr)
        return 1

    try:
        validate_reactor_version_source()
    except ValueError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1

    def lock_version(name: str):
        return next(
            (
                package["version"]
                for package in cargo_lock.get("package", [])
                if package.get("name") == name
            ),
            None,
        )

    shell_lock_version = lock_version("wfdiag")
    appx_version = appx_match.group(1)
    expected_windows_version = f"{canonical}.0"
    windows_versions = {
        "AppxManifest.xml": appx_version,
    }
    invalid_windows_versions = {
        name: value
        for name, value in windows_versions.items()
        if value != expected_windows_version
    }
    if invalid_windows_versions:
        print(
            f"ERROR: Windows package versions must equal {expected_windows_version}",
            file=sys.stderr,
        )
        for name, value in invalid_windows_versions.items():
            print(f"  {name}: {value}", file=sys.stderr)
        return 1

    sources = {
        "version.json": canonical,
        "apps/wfdiag/Cargo.toml": shell_toml["package"]["version"],
        "Cargo.lock (wfdiag)": shell_lock_version,
        "README.md (heading)": extract(
            "README.md", r"^#\s+WF Diagnostics v([\d.]+)\b", "README heading"
        ),
        "README.md (badge)": extract(
            "README.md", r"badge/version-([\d.]+)-blue\.svg", "README badge"
        ),
        "README.md (current release)": extract(
            "README.md", r"^###\s+\*\*v([\d.]+) \(Current\)", "README current release"
        ),
    }
    if args.expected:
        if not re.fullmatch(r"\d+\.\d+\.\d+", args.expected):
            print(
                f"ERROR: requested/tag version must be X.Y.Z without a leading v; got {args.expected!r}",
                file=sys.stderr,
            )
            return 1
        sources["requested/tag version"] = args.expected

    mismatches = {name: value for name, value in sources.items() if value != canonical}
    if mismatches:
        print(f"ERROR: expected every version source to equal {canonical}", file=sys.stderr)
        for name, value in mismatches.items():
            print(f"  {name}: {value}", file=sys.stderr)
        return 1

    toolchain_mismatches = toolchain_pin_mismatches()
    if toolchain_mismatches:
        print("ERROR: workflows must install the toolchain rust-toolchain.toml pins", file=sys.stderr)
        for mismatch in toolchain_mismatches:
            print(f"  {mismatch}", file=sys.stderr)
        return 1

    print(f"Version sources are synchronized at {canonical}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
