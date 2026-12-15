"""Generate release text from the checked-in product contracts. No network I/O."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import sys
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[1]
ARCHITECTURES = ("x64", "arm64")
DOWNLOADS = "https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/downloads"


def runtime(root: Path) -> tuple[str, str, str]:
    pin = json.loads((root / "reactor-baselines/manifest.json").read_text(encoding="utf-8"))["reactor_pin"]
    family = pin["windows_app_runtime_framework"]
    release = pin["windows_app_runtime_release"]
    floor = pin["windows_app_runtime_min_version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+", release) or floor != release + ".0":
        raise ValueError("Windows App Runtime release and minimum version disagree")
    deps = ET.parse(root / "AppxManifest.xml").findall("./{*}Dependencies/{*}PackageDependency")
    if [(d.get("Name"), d.get("MinVersion")) for d in deps] != [(family, floor)]:
        raise ValueError("Runtime instructions would disagree with the Store manifest")
    return family, release, floor


def installer(release: str, arch: str) -> str:
    if arch not in ARCHITECTURES or not re.fullmatch(r"\d+\.\d+\.\d+", release):
        raise ValueError("Invalid runtime version or architecture")
    series = release.rsplit(".", 1)[0]
    return f"https://aka.ms/windowsappsdk/{series}/{release}/windowsappruntimeinstall-{arch}.exe"


def archive_instructions(root: Path, arch: str) -> str:
    family, release, floor = runtime(root)
    return (
        f"WindowsForum Diagnostics for {arch} (framework-dependent ZIP)\n\n"
        f"1. Install Windows App Runtime {release} or later in the same framework family.\n"
        f"   Install {family}, minimum package version {floor}.\n"
        f"   Microsoft installer for {arch}\n   {installer(release, arch)}\n"
        f"   Microsoft download directory\n   {DOWNLOADS}\n"
        "2. Extract the ZIP and run wfdiag.exe.\n\n"
        "The Microsoft Store installs the dependency for you. Separate self-contained MSI, "
        "NSIS and portable builds include their own runtime.\n"
    )


def catalog_counts(root: Path) -> tuple[int, int, int]:
    """Count actual catalog entries and reject syntax drift or duplicate IDs."""
    def count(path: str, start: str, finish: str, kind: str, key: str) -> int:
        text = (root / path).read_text(encoding="utf-8")
        table = text.split(start, 1)[-1].partition(finish)[0]
        rows = re.findall(rf"(?m)^\s*{kind}\s*\{{", table)
        names = re.findall(rf'(?m)^\s*{kind}\s*\{{\s*{key}:\s*"?([a-zA-Z0-9_]+)', table)
        if start not in text or not names or len(set(names)) != len(rows):
            raise ValueError(f"Check {kind} catalog syntax and identities in {path}")
        return len(names)

    tasks = count("crates/wfdiag-native-diagnostics/src/catalog.rs",
                  "pub fn get_all_tasks()", "\n}", "DiagnosticTask", "id")
    rules = count("crates/wfdiag-native-issues/src/issue_catalog.rs",
                  "pub fn catalog()", "\n}", "IssueSpec", "id")
    guides = count("crates/wfdiag-native-issues/src/guidance/mod.rs",
                   "pub const GUIDES:", "\n];", "Guide", "symptom")
    return tasks, rules, guides


def release_notes(root: Path, version: str) -> str:
    """Use only the reviewed version section, including for lightweight tags."""
    canonical = json.loads((root / "version.json").read_text(encoding="utf-8"))["version"]
    if version != canonical or not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Release notes must match version.json")
    text = (root / "docs/STORE_RELEASE_NOTES.md").read_text(encoding="utf-8")
    sections = re.split(r"(?m)^## Version ([0-9.]+)[ \t]*$", text)
    matches = [body for v, body in zip(sections[1::2], sections[2::2]) if v == version]
    if len(matches) != 1:
        raise ValueError(f"Expected a single reviewed notes section for {version}")
    notes = matches[0].partition("\n---")[0].strip()
    if not notes or len(notes.replace("\n", "\r\n").encode("utf-16-le")) > 3000:
        raise ValueError("Store release notes must fit the 1,500 character limit")
    if re.search(r"(?m)^#|\*\*|`|\]\(", notes):
        raise ValueError("Use plain text for the current Store release notes")
    return notes


def generated_lines(root: Path) -> dict[str, dict[str, str]]:
    _, release, floor = runtime(root)
    tasks, rules, guides = catalog_counts(root)
    return {
        "docs/STORE_LISTING.md": {
            "scope": f"Choose from {guides} symptom guides. WFDiag includes {tasks} diagnostic tasks and {rules} issue rules. Access, hardware and your choices determine which checks can run.",
        },
        "README.md": {
            "tasks": f"- **{tasks} diagnostic tasks** across system, hardware, storage, network, security, software, logs, graphics, drivers, performance and debugging.",
            "guides": f"- **Guided checks** for {guides} common symptoms, plus a complete inventory.",
            "rules": f"- **{rules} deterministic issue rules** with explicit verified, detected and unknown outcomes.",

            "runtime": (
                f"- **[Windows App Runtime {release}]({DOWNLOADS})** or later in the same family "
                f"(minimum framework version {floor}) for the framework-dependent ZIP. "
                "The Store installs the dependency. Self-contained direct builds include it."
            ),
        }
    }


def update_documents(root: Path, write: bool) -> None:
    for filename, lines in generated_lines(root).items():
        path = root / filename
        original = path.read_text(encoding="utf-8")
        text = original
        for key, line in lines.items():
            marker = f"<!-- wfdiag-{key} -->"
            if text.count(marker) != 1:
                raise ValueError(f"{filename} must have exactly one {key} marker")
            text, count = re.subn(rf"^.*{re.escape(marker)}[ \t]*$", lambda _: f"{line} {marker}", text, flags=re.M)
            if count != 1:
                raise ValueError(f"Invalid generated line for {key} in {filename}")
        if text != original:
            if not write:
                raise ValueError(f"{filename} is stale. Run python scripts/release_content.py sync")
            path.write_text(text, encoding="utf-8")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("check")
    commands.add_parser("sync")
    instructions = commands.add_parser("instructions")
    instructions.add_argument("--arch", choices=ARCHITECTURES, required=True)
    instructions.add_argument("--output", type=Path, required=True)
    notes = commands.add_parser("notes")
    notes.add_argument("--version", required=True)
    notes.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.action == "instructions":
        args.output.write_text(archive_instructions(ROOT, args.arch), encoding="utf-8", newline="\r\n")
    elif args.action == "notes":
        args.output.write_text(release_notes(ROOT, args.version) + "\n", encoding="utf-8")
    else:
        release_notes(ROOT, json.loads((ROOT / "version.json").read_text())["version"])
        update_documents(ROOT, args.action == "sync")
        print("Release content matches the product configuration.")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, ET.ParseError) as error:
        sys.exit(str(error))
