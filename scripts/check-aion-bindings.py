#!/usr/bin/env python3
"""Verify the reviewed on-device projections without downloading any packages."""
import argparse
import hashlib
from pathlib import Path
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PHI = ROOT / "crates/wfdiag-native-phi"
PREVIEW = "AionInstructPreview.Text.Framework.1.1.1.nupkg"
PREVIEW_SHA = "057a96339b76742b050e20f0a1fb796fb4323942d81613b4d580756e5baafcde"
PREVIEW_WINMD = "389e60e1f3e2661b7defe1cfdfad767cba6e78fe3035b43bc01de85caef5f8bd"
# Signed Windows App Runtime 2.7.2 metadata. This is a generation input,
# independent of the minimum Windows App Runtime in the product manifest.
WINDOWS = {
    "Microsoft.Windows.AI.Text.winmd": "b4b92ba5c96bf5f29f3a2d29f67e57e65997549b1b28114e50d4c2bc63ba2b13",
    "Microsoft.Windows.AI.winmd": "7cda365b2e289bb1faf7c9744ba70fb2fdbf78f8c1bb5e08f92e2eb6a3785584",
    "Microsoft.Windows.AI.ContentSafety.winmd": "71e97a28870117dc5bd8a4a82ec775e16c44f6ccf5b385a7fbdb27a499fdf07d",
    "Microsoft.Windows.AI.Foundation.winmd": "cdecf51a7e43fc5e293a29ee87aa58526901373b4da629a645fa001f5127d0f4",
}
BINDINGS = {
    "retail": ("windows_ai_bindings.rs", "20f65400ecac0ae080f3ebf7ce61fda723806538023e994800bea4c34dd3b42d"),
    "preview": ("aion_bindings.rs", "3bf47944c7efb2f16210ac145fb44d7ab19ff8b84edadbf2e35849fcdacf47ed"),
}
CONTRACT = {
    "retail": (
        "0x8f18f9af_6095_553b_8d9d_6bcc98026546",
        "0xd58f4b08_f3fb_5f50_905b_d23f7866d933",
        "pub fn GetReadyState", "pub fn EnsureReadyAsync", "pub fn GetUsablePromptLength",
        "pub fn ModelName", "pub fn ModelVersion",
        "pub const CapabilityMissing: Self = Self(4)",
        "pub const NotCompatibleWithSystemHardware: Self = Self(5)",
        "pub const OSUpdateNeeded: Self = Self(6)",
        "pub const UnsupportedLanguage: Self = Self(8)",
        "pub const LanguageMismatch: Self = Self(9)",
        "pub const InsufficientVideoRam: Self = Self(10)",
        "pub const BlockedByGameMode: Self = Self(11)",
    ),
    "preview": (
        "0xf37c8314_9118_5036_8f18_4a071bf9103d",
        "0x7d0da183_e790_5291_b280_94ef38b22e42",
        "AionInstructPreview.Text.LanguageModel",
        "pub fn GenerateResponseAsync3",
        "pub fn CreateContext3",
    ),
}
COMMON = (
    "pub const BlockedByPolicy: Self = Self(2)",
    "pub const PromptLargerThanContext: Self = Self(3)",
    "pub const PromptBlockedByContentModeration: Self = Self(4)",
    "pub const ResponseBlockedByContentModeration: Self = Self(5)",
    "pub const Error: Self = Self(6)",
)


def verify(data, expected, name):
    if hashlib.sha256(data).hexdigest() != expected:
        raise SystemExit(f"Unexpected SHA-256 for {name}")


def check_source(kind, text):
    verify(text.encode(), BINDINGS[kind][1], BINDINGS[kind][0])
    for member in COMMON + CONTRACT[kind]:
        if member not in text:
            raise SystemExit(f"Missing {kind} contract member {member}")
    forbidden = ("GetReadyState", "EnsureReadyAsync", "GetUsablePromptLength") if kind == "preview" else ("AionInstructPreview.",)
    if any(member in text for member in forbidden):
        raise SystemExit(f"Wrong contract in {kind} projection")


def generate(kind, options, temp):
    inputs = []
    if kind == "preview":
        verify(options.preview.read_bytes(), PREVIEW_SHA, PREVIEW)
        with zipfile.ZipFile(options.preview) as archive:
            data = archive.read("lib/uap10.0/AionInstructPreview.Text.winmd")
        verify(data, PREVIEW_WINMD, "preview Text WinMD")
        metadata = temp / "preview.winmd"
        metadata.write_bytes(data)
        inputs.append(metadata)
    for name, digest in WINDOWS.items():
        if kind == "preview" and name in ("Microsoft.Windows.AI.winmd", "Microsoft.Windows.AI.Text.winmd"):
            continue
        path = options.runtime / name
        verify(path.read_bytes(), digest, name)
        inputs.append(path.resolve())
    output = temp / f"{kind}.rs"
    subprocess.run(
        ["cargo", "run", "--locked", "--manifest-path", ROOT / "scripts/aion-bindings/Cargo.toml",
         "--", kind, output, *inputs], cwd=ROOT, check=True,
    )
    return output.read_text(encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", type=Path, help="directory with reviewed Microsoft Windows AI WinMDs")
    parser.add_argument("--preview", type=Path, help=PREVIEW)
    parser.add_argument("--write", action="store_true", help="replace checked-in projections after validation")
    args = parser.parse_args()
    if (args.preview or args.write) and not args.runtime:
        parser.error("--runtime is required to regenerate bindings")
    with tempfile.TemporaryDirectory() as folder:
        for kind, (filename, _) in BINDINGS.items():
            target = PHI / "src" / filename
            if args.runtime and (kind == "retail" or args.preview):
                generated = generate(kind, args, Path(folder))
                check_source(kind, generated)
                if args.write:
                    target.write_text(generated, encoding="utf-8", newline="\n")
                elif generated != target.read_text(encoding="utf-8"):
                    raise SystemExit(f"{target} did not reproduce")
            check_source(kind, target.read_text(encoding="utf-8"))
            print(f"{kind} binding hash and ABI checks passed")


if __name__ == "__main__":
    main()
