"""Build WFDiag's self-contained Windows distributions. Never install or publish.

Run on native Windows with WiX 5, NSIS 3 and 7-Zip. Pick an unsigned rehearsal or
a certificate already provisioned for Authenticode signing. Both installers
and the portable ZIP consume the same closed, architecture-checked layout.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

# Reuse the Store probe's target table, pin, version and PE reader.
probe = importlib.import_module(
    (f"{__package__}." if __package__ else "") + "build-reactor-msix-probe"
)
ROOT = probe.PROJECT_ROOT
TEMPLATES = ROOT / "scripts" / "direct"
EXECUTABLE = probe.REACTOR_BINARY


def digest(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def inventory(metadata: dict) -> list[str]:
    """Use the exact runtime inventory that staged these files in build.rs."""
    pin = json.loads((ROOT / "reactor-baselines/manifest.json").read_text(encoding="utf-8"))
    version = pin["reactor_pin"]["expected_crate_version"]
    packages = [
        p for p in metadata["packages"]
        if p["name"] == "windows-reactor-setup" and p["version"] == version
    ]
    if len(packages) != 1:
        raise ValueError(f"Expected windows-reactor-setup {version} in locked Cargo metadata")
    listing = Path(packages[0]["manifest_path"]).parent / "assets" / "runtime.txt"
    names = listing.read_text(encoding="utf-8").lower().split()
    # A change in the setup crate's layout must be reviewed with the pin.
    if (len(set(names)) != len(names)
            or not {"microsoft.ui.xaml.dll", "microsoft.windowsappruntime.dll",
                    "resources.pri", "microsoft.ui.xaml", "en-us"} <= set(names)):
        raise ValueError("Incomplete or duplicated Reactor runtime inventory")
    return names


def payload_files(profile: Path, target, runtime: list[str]) -> list[Path]:
    """Return only application files and the runtime's documented resources."""
    names = {p.name.lower(): p for p in profile.iterdir()}
    for key, path in names.items():
        if key.endswith(".dll") and key not in runtime:
            raise ValueError(f"Unexpected DLL in the direct profile: {path.name}")
    files = [profile / EXECUTABLE]
    for key in runtime:
        if not re.fullmatch(r"[a-z0-9][a-z0-9.-]+", key):
            raise ValueError(f"Invalid runtime entry {key!r}")
        if key not in names:
            raise ValueError(f"Missing runtime entry: {key}")
        entry = names[key]
        if key == "microsoft.ui.xaml":
            files.extend(entry / "Assets" / asset for asset in ("NoiseAsset_256x256_PNG.png", "map.html"))
        elif key.endswith((".dll", ".pri")):
            files.append(entry)
        else:
            files.extend(entry / filename for filename in (
                "Microsoft.UI.Xaml.Phone.dll.mui", "Microsoft.ui.xaml.dll.mui"
            ))
    for path in files:
        if not path.is_file() or not path.stat().st_size or not path.resolve().is_relative_to(profile.resolve()):
            raise ValueError(f"Missing or invalid direct package file: {path}")
        if path.suffix.lower() in (".exe", ".dll"):
            probe.assert_pe_architecture(path, target)
    probe.assert_release_mode(files[0].read_bytes(), self_contained=True)
    return sorted(files)


def build(target, target_dir: Path) -> tuple[Path, list[Path]]:
    probe.assert_reactor_dependency_contract()
    subprocess.run([sys.executable, ROOT / "scripts/check-version-sync.py"], cwd=ROOT, check=True)
    env = dict(os.environ)
    # A global RUSTFLAGS setting takes precedence over the target flags below.
    for variable in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"):
        env.pop(variable, None)
    env["CARGO_TARGET_DIR"] = str(target_dir)
    env[f"CARGO_TARGET_{target.triple.replace('-', '_').upper()}_RUSTFLAGS"] = (
        "-C target-feature=+crt-static"
    )
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target.triple],
        cwd=ROOT, env=env,
    ))
    runtime = inventory(metadata)
    # Build in a target tree separate from Store/validation binaries. Cargo's
    # JSON artifact identifies the feature set of this exact executable.
    result = subprocess.check_output([
        "cargo", "build", "--locked", "--release", "-p", "wfdiag", "--target", target.triple,
        "--no-default-features", "--features", "self-contained",
        "--message-format=json-render-diagnostics",
    ], cwd=ROOT, env=env)
    artifacts = [row for row in map(json.loads, result.splitlines())
                 if row.get("reason") == "compiler-artifact" and row["target"]["name"] == "wfdiag"
                 and row.get("executable")]
    profile = target_dir / target.triple / "release"
    if (len(artifacts) != 1 or set(artifacts[0]["features"]) != {"self-contained"}
            or Path(artifacts[0]["executable"]).resolve() != (profile / EXECUTABLE).resolve()):
        raise ValueError("Cargo did not produce exactly the self-contained release binary")
    return profile, payload_files(profile, target, runtime)


def write_removals(path: Path, relative: list[Path]) -> None:
    """Only delete files installed by this build. Never recursively delete an install root."""
    commands = []
    dirs = set()
    for item in relative:
        if item.is_absolute() or ".." in item.parts or not re.fullmatch(r"[\w./-]+", item.as_posix()):
            raise ValueError(f"Unexpected installer path: {item}")
        name = item.as_posix().replace("/", "\\")
        commands.append(f'Delete "$INSTDIR\\{name}"')
        dirs.update(parent for parent in item.parents if parent != Path("."))
    for folder in sorted(dirs, key=lambda p: (-len(p.parts), str(p))):
        name = folder.as_posix().replace("/", "\\")
        commands.append(f'RMDir "$INSTDIR\\{name}"')
    path.write_text("\n".join(commands) + "\n", encoding="utf-8")


def sign(path: Path, args: argparse.Namespace) -> None:
    if not args.unsigned:
        subprocess.run([args.signtool, "sign", "/sha1", args.thumbprint, "/fd", "SHA256",
                        "/tr", args.timestamp_url, "/td", "SHA256", path], check=True)
        subprocess.run([args.signtool, "verify", "/pa", "/tw", path], check=True)


def compile_installers(args, version: str, payload: Path, msi: Path, setup: Path, removals: Path) -> None:
    publisher = ET.parse(probe.STORE_MANIFEST).findtext(".//{*}PublisherDisplayName")
    if not publisher:
        raise ValueError("Missing publisher display name")
    subprocess.run([
        args.wix, "build", TEMPLATES / "wfdiag.wxs", "-arch", args.target,
        "-d", f"Version={version}", "-d", f"Publisher={publisher}", "-d", f"Payload={payload}",
        "-intermediateFolder", removals.parent / "wix", "-pdbtype", "none", "-out", msi,
    ], check=True)
    definitions = {
        "VERSION": version, "ARCH": args.target, "PAYLOAD": payload,
        "PUBLISHER": publisher, "DESTINATION": setup, "REMOVE_LIST": removals,
    }
    if not args.unsigned:
        definitions.update(SIGNTOOL=args.signtool, THUMBPRINT=args.thumbprint, TIMESTAMP=args.timestamp_url)
    subprocess.run([args.makensis, "/V2", "/WX", *(f"/D{k}={v}" for k, v in definitions.items()),
                    TEMPLATES / "wfdiag.nsi"], check=True)
    sign(msi, args)
    sign(setup, args)


def msi_payload(xml: Path, extracted: Path, version: str) -> dict[str, str]:
    """Recover installed paths from the MSI rather than comparing cabinet IDs."""
    document = ET.parse(xml)
    package = document.find("{*}Package")
    if package is None or package.get("Version") != version:
        raise ValueError("Unexpected MSI product version")
    root = package.find(".//{*}Directory[@Id='INSTALLFOLDER']")
    if root is None:
        raise ValueError("No application directory in the MSI")
    hashes = {}

    def read_folder(node: ET.Element, directory: Path) -> None:
        for entry in node.findall("{*}Component/{*}File"):
            name = (directory / entry.attrib["Name"]).as_posix()
            if name in hashes:
                raise ValueError(f"Duplicate installation path: {name}")
            hashes[name] = digest(extracted / "File" / entry.attrib["Id"])
        for child in node.findall("{*}Directory"):
            read_folder(child, directory / child.attrib["Name"])

    read_folder(root, Path())
    if len(hashes) != len(package.findall(".//{*}File")):
        raise ValueError("Extra files outside the application directory in the MSI")
    return hashes


def verify_installers(args, version: str, msi: Path, setup: Path, expected: dict[str, str]) -> None:
    """Inspect both generated archives without running an installation."""
    with tempfile.TemporaryDirectory(dir=msi.parent) as scratch:
        tmp = Path(scratch)
        extracted, xml, nsis = tmp / "msi", tmp / "metadata.wxs", tmp / "nsis"
        subprocess.run([args.wix, "msi", "decompile", msi, "-x", extracted, "-o", xml], check=True)
        if msi_payload(xml, extracted, version) != expected:
            raise ValueError("MSI contents differ from the staged payload")
        subprocess.run([args.sevenzip, "x", setup, f"-o{nsis}", "-y", "-bso0"], check=True)
        # NSIS generates its own uninstaller and embeds its System plug-in.
        extras = {"Uninstall.exe", "$PLUGINSDIR/System.dll"}
        entries = {p.relative_to(nsis).as_posix(): p for p in nsis.rglob("*") if p.is_file()}
        if set(entries) != expected.keys() | extras or any(
            digest(entries[name]) != sha for name, sha in expected.items()
        ):
            raise ValueError("NSIS contents differ from the staged payload")
        if not args.unsigned:
            subprocess.run([args.signtool, "verify", "/pa", "/tw", entries["Uninstall.exe"]], check=True)


def package(args: argparse.Namespace) -> None:
    version = probe.canonical_version()
    target = probe.TARGETS[args.target]
    revision = args.revision or ""
    if (ROOT / ".git").exists():
        current = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        if revision and revision != current:
            raise ValueError("The supplied revision differs from the current checkout")
        revision = current
    if not re.fullmatch(r"[a-f0-9]{40}", revision):
        raise ValueError("Expected a full source commit hash")
    output = args.output.resolve() / args.target
    if output.exists():
        raise ValueError(f"Use a fresh output directory. Existing artifacts at {output}")
    profile, files = build(target, args.target_dir.resolve())
    relative = [path.relative_to(profile) for path in files]
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent, prefix="stage-") as scratch:
        stage = Path(scratch)
        payload, result = stage / "payload", stage / "result"
        result.mkdir()
        for path in relative:
            (payload / path.parent).mkdir(exist_ok=True, parents=True)
            shutil.copyfile(profile / path, payload / path)
        sign(payload / EXECUTABLE, args)
        name = f"WFDiag-{version}-{args.target}" + ("-unsigned" if args.unsigned else "")
        msi = result / f"{name}.msi"
        setup = result / f"{name}-setup.exe"
        portable = result / f"{name}-portable.zip"
        removals = stage / "remove.nsh"
        write_removals(removals, relative)
        compile_installers(args, version, payload, msi, setup, removals)
        hashes = {p.as_posix(): digest(payload / p) for p in relative}
        verify_installers(args, version, msi, setup, hashes)
        with zipfile.ZipFile(portable, "w", zipfile.ZIP_DEFLATED) as archive:
            for path in relative:
                archive.write(payload / path, path.as_posix())
        with zipfile.ZipFile(portable) as archive:
            if {n: hashlib.sha256(archive.read(n)).hexdigest() for n in archive.namelist()} != hashes:
                raise ValueError("Portable files differ from the staged payload")
        record = {
            "version": version, "revision": revision, "architecture": args.target,
            "features": ["self-contained"],
            "payloadsVerified": ["msi", "nsis", "portable"],
            "signing": "unsigned" if args.unsigned else "Authenticode",
            "sourceExecutableSha256": digest(profile / EXECUTABLE),
            "artifacts": {file.name: digest(file) for file in (msi, setup, portable)},
            "payload": hashes,
        }
        (result / "manifest.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
        result.rename(output)
        print(f"Created {name} with {len(files)} payload files at {output}")


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=probe.TARGETS, required=True)
    parser.add_argument("--target-dir", type=Path, default=ROOT / "target" / "direct")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--revision", help="Source commit for a staged checkout without .git")
    parser.add_argument("--wix", default="wix.exe")
    parser.add_argument("--makensis", default="makensis.exe")
    parser.add_argument("--sevenzip", default="7z.exe")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--unsigned", action="store_true", help="Create an explicitly unsigned rehearsal")
    mode.add_argument("--thumbprint", help="SHA-1 identifier of a provisioned code signing certificate")
    parser.add_argument("--signtool", default="signtool.exe")
    parser.add_argument("--timestamp-url", help="HTTPS RFC 3161 server for Authenticode timestamps")
    args = parser.parse_args(argv)
    if not args.unsigned:
        if not re.fullmatch(r"[a-fA-F0-9]{40}", args.thumbprint):
            parser.error("Use the certificate's 40-digit thumbprint")
        if not re.fullmatch(r"https://[a-zA-Z0-9.-]+(?:/[a-zA-Z0-9./_-]*)?", args.timestamp_url or ""):
            parser.error("Signing requires an HTTPS --timestamp-url")
    return args


if __name__ == "__main__":
    options = parse_args()
    if os.name != "nt":
        sys.exit("Direct packaging requires a native Windows build host.")
    try:
        package(options)
    except (OSError, ValueError, subprocess.CalledProcessError, probe.ProbeBuildError) as error:
        sys.exit(f"Direct package failed: {error}")
