"""Direct packaging checks that run without a Windows build or signing key."""

import argparse
import io
import struct
import tempfile
import unittest
import zipfile
from contextlib import redirect_stderr
from pathlib import Path
from unittest.mock import patch

if __package__:
    from . import build_direct as direct
else:
    import build_direct as direct


def pe(machine: int) -> bytes:
    data = bytearray(70)
    data[0:2] = b"MZ"
    struct.pack_into("<I", data, 60, 64)
    struct.pack_into("<IH", data, 64, 0x4550, machine)
    return bytes(data)


class DirectPackagingTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        staged_checkout = patch.object(direct, "ROOT", self.root)
        staged_checkout.start()
        self.addCleanup(staged_checkout.stop)
        self.profile = self.root / "release"
        self.profile.mkdir()
        self.target = direct.probe.TARGETS["x64"]
        self.exe = self.profile / "wfdiag.exe"
        self.dll = self.profile / "Runtime.dll"
        self.exe.write_bytes(pe(self.target.pe_machine) + b"<description>windows-reactor-self-contained</description>")
        self.dll.write_bytes(pe(self.target.pe_machine))
        (self.profile / "runtime.pri").write_bytes(b"index")
        (self.profile / "unused.pdb").write_bytes(b"debug")
        self.runtime = ["runtime.dll", "runtime.pri"]

    def files(self):
        return direct.payload_files(self.profile, self.target, self.runtime)

    def args(self):
        return direct.parse_args(["--target", "x64", "--output", str(self.root / "out"),
                                  "--revision", "a" * 40, "--unsigned"])

    def test_only_staged_application_files(self):
        self.assertEqual({p.name for p in self.files()}, {"wfdiag.exe", "Runtime.dll", "runtime.pri"})
        (self.profile / "unrelated.dll").write_bytes(b"old")
        with self.assertRaisesRegex(ValueError, "Unexpected DLL"):
            self.files()

    def test_absent_runtime_fails(self):
        self.dll.unlink()
        with self.assertRaisesRegex(ValueError, "Missing runtime"):
            self.files()

    def test_mixed_architecture_dll_fails(self):
        self.dll.write_bytes(pe(direct.probe.TARGETS["arm64"].pe_machine))
        with self.assertRaises(direct.probe.ProbeBuildError):
            self.files()

    def test_store_and_validation_images_are_rejected(self):
        candidate = self.exe.read_bytes()
        for content, error in (
            (pe(self.target.pe_machine), "self-contained"),
            (pe(self.target.pe_machine) + b"windows-reactor-self-contained", "self-contained"),
            (candidate + b"--wfdiag-version-probe", "Validation"),
            (candidate + b"WFDIAG_REACTOR_SETTINGS_TEST_PATH", "Validation"),
        ):
            with self.subTest(error=error):
                self.exe.write_bytes(content)
                with self.assertRaisesRegex(direct.probe.ProbeBuildError, error):
                    self.files()

    def test_uninstaller_removes_only_the_known_files_and_empty_directories(self):
        path = self.root / "remove.nsh"
        direct.write_removals(path, [Path("wfdiag.exe"), Path("a/b/resource.pri")])
        self.assertEqual(path.read_text().splitlines(), [
            r'Delete "$INSTDIR\wfdiag.exe"', r'Delete "$INSTDIR\a\b\resource.pri"',
            r'RMDir "$INSTDIR\a\b"', r'RMDir "$INSTDIR\a"',
        ])
        with self.assertRaises(ValueError):
            direct.write_removals(path, [Path("../other")])

    def test_explicit_signing_mode_is_required(self):
        args = ["--target", "x64", "--output", "out"]
        for extra in ([], ["--thumbprint", "a" * 40],
                      ["--thumbprint", "invalid", "--timestamp-url", "https://example.test"]):
            with self.subTest(extra=extra), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                direct.parse_args(args + extra)

    def test_sign_and_verify_each_release_artifact(self):
        opts = argparse.Namespace(unsigned=False, thumbprint="b" * 40, signtool="signtool",
                                  timestamp_url="https://example.test")
        with patch.object(direct.subprocess, "run") as run:
            direct.sign(self.exe, opts)
            self.assertEqual(run.call_count, 2)
            sign, verify = (call.args[0] for call in run.call_args_list)
            self.assertIn(opts.thumbprint, sign)
            self.assertIn(opts.timestamp_url, sign)
            self.assertEqual(verify, ["signtool", "verify", "/pa", "/tw", self.exe])
            self.assertTrue(all(call.kwargs["check"] for call in run.call_args_list))

    def test_msi_inventory_preserves_folders_and_rejects_unexpected_files(self):
        xml = self.root / "metadata.wxs"
        files = self.root / "File"
        files.mkdir()
        contents = files / "filA"
        contents.write_bytes(b"localized resource")
        metadata = """<Wix xmlns="http://wixtoolset.org/schemas/v4/wxs">
          <Package Version="1.2.3"><Directory Id="INSTALLFOLDER">
            <Directory Name="en-us"><Component>
              <File Id="filA" Name="localized.mui"/>
            </Component></Directory>
          </Directory></Package></Wix>"""
        xml.write_text(metadata)
        self.assertEqual(direct.msi_payload(xml, self.root, "1.2.3"),
                         {"en-us/localized.mui": direct.digest(contents)})
        with self.assertRaisesRegex(ValueError, "product version"):
            direct.msi_payload(xml, self.root, "2.0.0")
        xml.write_text(metadata.replace("</Package>", "<File /></Package>"))
        with self.assertRaisesRegex(ValueError, "Extra files"):
            direct.msi_payload(xml, self.root, "1.2.3")

    def test_rehearsal_uses_one_inventory_and_never_overwrites(self):
        args = self.args()
        def compile_installers(_args, _version, payload, msi, setup, removals):
            self.assertTrue(removals.is_file())
            self.assertEqual((payload / "wfdiag.exe").read_bytes(), self.exe.read_bytes())
            msi.write_bytes(b"msi")
            setup.write_bytes(b"nsis")

        with patch.object(direct, "build", return_value=(self.profile, self.files())), \
             patch.object(direct, "verify_installers") as verify, \
             patch.object(direct, "compile_installers", side_effect=compile_installers):
            direct.package(args)
            verify.assert_called_once()
            with self.assertRaisesRegex(ValueError, "Existing artifacts"):
                direct.package(args)
        result = args.output / "x64"
        record = direct.json.loads((result / "manifest.json").read_text())
        self.assertEqual(record["signing"], "unsigned")
        self.assertEqual(len(record["artifacts"]), 3)
        for filename, expected in record["artifacts"].items():
            self.assertIn("unsigned", filename)
            self.assertEqual(direct.digest(result / filename), expected)
        with zipfile.ZipFile(next(result.glob("*.zip"))) as archive:
            self.assertEqual(set(archive.namelist()), set(record["payload"]))

    def test_interrupted_build_does_not_publish_a_partial_directory(self):
        args = self.args()
        with patch.object(direct, "build", return_value=(self.profile, self.files())), \
             patch.object(direct, "compile_installers", side_effect=OSError("failed")), \
             self.assertRaises(OSError):
            direct.package(args)
        self.assertFalse((args.output / "x64").exists())


if __name__ == "__main__":
    unittest.main()
