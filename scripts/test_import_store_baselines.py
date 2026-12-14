"""Importer fixtures are scratch files only. They never enter the release tree."""

import hashlib
import json
import shutil
import struct
import tempfile
import unittest
from pathlib import Path

if __package__:
    from . import import_store_baselines as importer
else:
    import import_store_baselines as importer


class StoreCaptureImportTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.source = self.root / "incoming"
        self.source.mkdir()
        self.path = self.root / importer.MANIFEST
        self.path.parent.mkdir()
        self.version = "0.7.1"
        (self.root / "version.json").write_text(json.dumps({"version": self.version}))
        shutil.copyfile(importer.ROOT / "AppxManifest.xml", self.root / "AppxManifest.xml")
        self.document = importer.load_json(importer.ROOT / importer.MANIFEST)
        self.path.write_text(json.dumps(self.document))
        self.original = self.path.read_bytes()
        baseline = self.document["baseline"]
        for asset in baseline["assets"]:
            file = self.root / asset["path"]
            file.parent.mkdir(exist_ok=True, parents=True)
            shutil.copyfile(importer.ROOT / asset["path"], file)
        for item in baseline["screenshots"]:
            self.make_pair(item, "X64")
        self.record = baseline["screenshots"][-1]
        self.sidecar = self.source / (self.record["id"] + ".capture.json")

    def make_pair(self, item, arch):
        name = item["id"]
        width, height = item["viewport"]["width"], item["viewport"]["height"]
        # The same IHDR-only unit fixture as the readiness checker.
        data = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" + struct.pack(">II", width, height)
        (self.source / f"{name}.png").write_bytes(data)
        family = self.document["baseline"]["source_package"]["package_family_name"]
        app, publisher_id = family.rsplit("_", 1)
        package = f"{app}_{self.version}.0_{arch.lower()}__{publisher_id}"
        meta = {
            "state": name, "captured_at_utc": "2026-10-10T00:00:00Z",
            "package_version": self.version + ".0", "package_full_name": package,
            "package_family_name": family, "architecture": arch, "signature_kind": "Store",
            "aumid": family + "!App", "publisher": self.document["store_identity"]["publisher"],
            "executable": f"C:\\test\\{package}\\wfdiag.exe",
            "source_application_version": self.version, "executable_sha256": "a" * 64,
            "png_sha256": hashlib.sha256(data).hexdigest().upper(),
            "logical_width": width, "logical_height": height, "dpi": 144, "scale": 1.5,
            "physical_visible_width": int(1.5 * width), "physical_visible_height": int(1.5 * height),
        }
        (self.source / f"{name}.capture.json").write_text(json.dumps(meta), encoding="utf-8-sig")

    def test_dry_run_then_apply_keeps_original_bytes_and_decisions(self):
        folder = importer.import_set(self.root, self.source)
        self.assertFalse((self.root / folder).exists())
        self.assertEqual(self.path.read_bytes(), self.original)
        importer.import_set(self.root, self.source, apply=True)
        imported = importer.load_json(self.path)
        for field in ("cutover_gates", "backend_parity", "upstream_api_gates", "reactor_pin"):
            self.assertEqual(imported[field], self.document[field])
        self.assertEqual(imported["baseline"]["application_version"], self.version)
        self.assertEqual(len(list((self.root / folder).iterdir())), 36)
        for file in self.source.iterdir():
            self.assertEqual((self.root / folder / file.name).read_bytes(), file.read_bytes())
        with self.assertRaises(FileExistsError):
            importer.import_set(self.root, self.source, apply=True)

    def test_stale_mixed_or_wrong_evidence_is_rejected_before_any_change(self):
        original = importer.load_json(self.sidecar)
        for key, value in (
            ("signature_kind", "Developer"), ("publisher", "other"), ("package_version", "0.1.1.0"),
            ("source_application_version", "0.1.1"), ("state", "wrong"), ("executable_sha256", "b" * 64),
            ("png_sha256", "0" * 64), ("dpi", 96), ("logical_width", 1), ("physical_visible_height", 1),
        ):
            with self.subTest(field=key):
                self.sidecar.write_text(json.dumps({**original, key: value}))
                with self.assertRaises(ValueError):
                    importer.import_set(self.root, self.source, apply=True)
                self.assertEqual(self.original, self.path.read_bytes())
                self.assertFalse((self.path.parent / "captures").exists())

    def test_cannot_mix_architectures_or_omit_a_state(self):
        self.make_pair(self.record, "Arm64")
        with self.assertRaisesRegex(ValueError, "mix architectures"):
            importer.import_set(self.root, self.source)
        self.sidecar.unlink()
        with self.assertRaises(FileNotFoundError):
            importer.import_set(self.root, self.source)
        self.assertEqual(self.original, self.path.read_bytes())


if __name__ == "__main__":
    unittest.main()
