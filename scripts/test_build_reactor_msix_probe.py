import importlib.util
import json
import struct
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

SCRIPT_PATH = Path(__file__).with_name("build-reactor-msix-probe.py")
SPEC = importlib.util.spec_from_file_location("build_reactor_msix_probe", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
probe = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = probe
SPEC.loader.exec_module(probe)


# The Windows App Runtime floor is single-sourced in the baseline manifest
# (reactor_pin); the packaged manifest must follow it, not a copy of it here.
REACTOR_PIN = json.loads(
    (Path(__file__).resolve().parent.parent / "reactor-baselines" / "manifest.json").read_text(
        encoding="utf-8"
    )
)["reactor_pin"]


def pe_image(machine: int) -> bytes:
    result = bytearray(256)
    result[0:2] = b"MZ"
    struct.pack_into("<I", result, 0x3C, 0x80)
    result[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<H", result, 0x84, machine)
    return bytes(result)


class ReactorMsixProbeTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.exe_bytes = pe_image(0x8664) + b"reactor-executable"
        self.target = probe.Target(
            "x64",
            "x86_64-pc-windows-msvc",
            "x64",
            0x8664,
        )

    def tearDown(self):
        self.temporary.cleanup()

    def _payload_files(self):
        executable = self.root / "source" / probe.REACTOR_BINARY
        executable.parent.mkdir(parents=True)
        executable.write_bytes(self.exe_bytes)
        return executable

    def test_manifest_preserves_store_contract_and_aligns_runtime_2_4(self):
        probe.assert_reactor_dependency_contract()
        source_root = ET.parse(probe.STORE_MANIFEST).getroot()
        generated = probe.render_probe_manifest(probe.TARGETS["x64"])
        generated_root = ET.fromstring(generated)

        self.assertEqual(
            probe._capabilities(generated_root), probe._capabilities(source_root)
        )
        self.assertTrue(
            probe.REQUIRED_CAPABILITIES.issubset(probe._capabilities(generated_root))
        )
        self.assertEqual(
            probe._device_families(generated_root), probe._device_families(source_root)
        )
        self.assertEqual(
            probe.manifest_asset_paths(generated_root),
            probe.manifest_asset_paths(source_root),
        )
        self.assertEqual(
            probe.manifest_asset_paths(generated_root),
            {
                "Logo.png",
                "Square150x150Logo.png",
                "Square44x44Logo.png",
                "Wide310x150Logo.png",
            },
        )

        dependencies = generated_root.find(
            probe._qname(probe.NS_FOUNDATION, "Dependencies")
        )
        self.assertIsNotNone(dependencies)
        runtimes = [
            child
            for child in dependencies
            if child.tag == probe._qname(probe.NS_FOUNDATION, "PackageDependency")
            and child.attrib.get("Name", "").startswith("Microsoft.WindowsAppRuntime.")
        ]
        self.assertEqual(len(runtimes), 1)
        self.assertEqual(
            runtimes[0].attrib["Name"], REACTOR_PIN["windows_app_runtime_framework"]
        )
        self.assertEqual(
            runtimes[0].attrib["MinVersion"], REACTOR_PIN["windows_app_runtime_min_version"]
        )

    def test_layout_contains_only_reactor_exe_manifest_and_assets(self):
        executable = self._payload_files()
        output = self.root / "output"
        output.mkdir()

        layout = probe.stage_layout(
            output, self.target, executable
        )

        probe.assert_layout_contract(layout, self.target)
        dlls = [
            path.name
            for path in layout.rglob("*")
            if path.is_file() and path.suffix.casefold() == ".dll"
        ]
        self.assertEqual(dlls, [])
        self.assertFalse((layout / "Microsoft.WindowsAppRuntime.dll").exists())
        self.assertFalse((layout / "Microsoft.Windows.AI.Text.dll").exists())

    def test_layout_rejects_dual_runtime_and_app_local_ai_dlls(self):
        executable = self._payload_files()
        output = self.root / "output"
        output.mkdir()
        layout = probe.stage_layout(output, self.target, executable)

        for forbidden in (
            "Microsoft.WindowsAppRuntime.Bootstrap.dll",
            "Microsoft.WindowsAppRuntime.dll",
            "Microsoft.UI.Xaml.dll",
            "Microsoft.Windows.AI.Text.dll",
        ):
            with self.subTest(forbidden=forbidden):
                path = layout / forbidden
                path.write_bytes(b"forbidden")
                with self.assertRaises(probe.ProbeBuildError):
                    probe.assert_layout_contract(layout, self.target)
                path.unlink()

    def test_msix_archive_contract_rejects_app_local_ai_payload_drift(self):
        executable = self._payload_files()
        output = self.root / "output"
        output.mkdir()
        layout = probe.stage_layout(output, self.target, executable)
        package = self.root / "probe.msix"

        with zipfile.ZipFile(package, "w") as archive:
            for path in layout.rglob("*"):
                if path.is_file():
                    archive.write(path, path.relative_to(layout).as_posix())
        probe.assert_msix_contract(package, self.target)

        with zipfile.ZipFile(package, "a") as archive:
            archive.writestr("Microsoft.Windows.AI.Text.dll", b"stale")
        with self.assertRaisesRegex(probe.ProbeBuildError, "app-local DLL"):
            probe.assert_msix_contract(package, self.target)

    def test_store_rejects_standalone_preview_dependencies_and_model_or_sdk_files(self):
        layout = probe.stage_layout(self.root / "output", self.target, self._payload_files())
        manifest = ET.fromstring((layout / "AppxManifest.xml").read_bytes())
        dependencies = manifest.find(probe._qname(probe.NS_FOUNDATION, "Dependencies"))
        ET.SubElement(dependencies, probe._qname(probe.NS_FOUNDATION, "PackageDependency"), {
            "Name": "Microsoft.AionInstructPreview.Framework.1.0",
            "MinVersion": "1.1.0.2",
        })
        with self.assertRaisesRegex(probe.ProbeBuildError, "preview dependencies"):
            probe.assert_manifest_contract(ET.tostring(manifest), self.target)
        package = self.root / "extra-ai.msix"
        for extra in ("assets/AionInstructPreview.Text.winmd", "model.ONNX", "Preview.nupkg",
                      "metadata/unused.WINMD", "models/sample.gguf", "weights.safetensors"):
            with self.subTest(extra=extra):
                with zipfile.ZipFile(package, "w") as archive:
                    for path in layout.rglob("*"):
                        if path.is_file():
                            archive.write(path, path.relative_to(layout).as_posix())
                    archive.writestr(extra, b"unexpected")
                with self.assertRaisesRegex(probe.ProbeBuildError, "AI or SDK payload"):
                    probe.assert_msix_contract(package, self.target)

    def test_direct_and_store_release_checks_allow_profile_migration_but_no_preview_activation(self):
        for self_contained in (False, True):
            image = self.exe_bytes + b"phi_silica aion_instruct Microsoft.Windows.AI.Text.LanguageModel"
            if self_contained:
                image += b"<description>windows-reactor-self-contained</description>"
            probe.assert_release_mode(image, self_contained=self_contained)
            for marker in ("AionInstructPreview.Text.LanguageModel",
                           "Microsoft.AionInstructPreview.Framework.1.0", "WFDIAG_LAF_TOKEN"):
                for encoding in ("ascii", "utf-16-le"):
                    with self.subTest(marker=marker, encoding=encoding, direct=self_contained):
                        with self.assertRaisesRegex(probe.ProbeBuildError, "Windows AI code"):
                            probe.assert_release_mode(image + marker.encode(encoding), self_contained=self_contained)

    def test_msix_archive_contract_rejects_a_signature(self):
        executable = self._payload_files()
        output = self.root / "output"
        output.mkdir()
        layout = probe.stage_layout(output, self.target, executable)
        package = self.root / "signed-probe.msix"

        with zipfile.ZipFile(package, "w") as archive:
            for path in layout.rglob("*"):
                if path.is_file():
                    archive.write(path, path.relative_to(layout).as_posix())
            archive.writestr("AppxSignature.p7x", b"unexpected-signature")

        with self.assertRaisesRegex(probe.ProbeBuildError, "unexpectedly signed"):
            probe.assert_msix_contract(package, self.target)

    def test_msix_rejects_obsolete_bootstrap_even_with_matching_architecture(self):
        executable = self._payload_files()
        layout = probe.stage_layout(self.root / "output", self.target, executable)
        package = self.root / "obsolete-bootstrap.msix"
        with zipfile.ZipFile(package, "w") as archive:
            for path in layout.rglob("*"):
                if path.is_file():
                    archive.write(path, path.relative_to(layout).as_posix())
            archive.writestr("Microsoft.WindowsAppRuntime.Bootstrap.dll", pe_image(0x8664))
        with self.assertRaises(probe.ProbeBuildError):
            probe.assert_msix_contract(package, self.target)

    def test_layout_rejects_wrong_executable_architecture_without_dlls(self):
        executable = self._payload_files()
        executable.write_bytes(pe_image(0xAA64))
        with self.assertRaisesRegex(probe.ProbeBuildError, "PE machine"):
            probe.stage_layout(self.root / "output", self.target, executable)

    def test_store_layout_and_archive_reject_non_shipping_executables(self):
        executable = self._payload_files()
        # Reactor itself includes the lookup string in either deployment mode.
        executable.write_bytes(self.exe_bytes + b"windows-reactor-self-contained")
        layout = probe.stage_layout(self.root / "output", self.target, executable)
        for marker, error in (
            (b"--wfdiag-version-probe", "Validation"),
            (b"WFDIAG_REACTOR_SETTINGS_TEST_PATH", "Validation"),
            (b"<description>windows-reactor-self-contained</description>", "framework-dependent"),
        ):
            with self.subTest(marker=marker):
                (layout / probe.STORE_EXECUTABLE).write_bytes(self.exe_bytes + marker)
                with self.assertRaisesRegex(probe.ProbeBuildError, error):
                    probe.assert_layout_contract(layout, self.target)
                package = self.root / "wrong-build.msix"
                with zipfile.ZipFile(package, "w") as archive:
                    for file in layout.rglob("*"):
                        if file.is_file():
                            archive.write(file, file.relative_to(layout).as_posix())
                with self.assertRaisesRegex(probe.ProbeBuildError, error):
                    probe.assert_msix_contract(package, self.target)

    def test_framework_build_command_never_enables_validation_or_self_contained_features(self):
        command = probe._cargo_command(probe.TARGETS["arm64"], True)

        self.assertIn("--locked", command)
        self.assertIn("aarch64-pc-windows-msvc", command)
        self.assertIn("--release", command)
        self.assertNotIn("--features", command)
        self.assertNotIn("self-contained", command)
        self.assertNotIn("settings-test-path", command)
        # `validation` is a superset of `settings-test-path` (#186, #212) and
        # must never reach a shipping package either.
        self.assertNotIn("validation", command)

    def test_only_reactor_build_script_outputs_are_removed_before_restaging(self):
        profile = self.root / "target" / "release"
        reactor_output = profile / "build" / "wfdiag-deadbeefdeadbeef"
        dependency_output = profile / "build" / "serde-deadbeefdeadbeef"
        # Same workspace target dir, same `wfdiag-` prefix: must survive.
        tauri_output = profile / "build" / "wfdiag-tauri-deadbeefdeadbeef"
        engine_output = profile / "build" / "wfdiag-native-phi-deadbeefdeadbeef"
        reactor_output.mkdir(parents=True)
        for sibling in (dependency_output, tauri_output, engine_output):
            sibling.mkdir()

        probe._remove_reactor_build_script_outputs(profile)

        self.assertFalse(reactor_output.exists())
        self.assertTrue(dependency_output.is_dir())
        self.assertTrue(tauri_output.is_dir())
        self.assertTrue(engine_output.is_dir())

    def test_owned_directory_guard_rejects_output_root(self):
        with self.assertRaisesRegex(probe.ProbeBuildError, "non-child path"):
            probe._reset_owned_directory(self.root, self.root)


class SubcommandTests(unittest.TestCase):
    def test_default_invocation_has_no_handler(self):
        args = probe.parse_args([])
        self.assertIsNone(getattr(args, "handler", None))
        self.assertIsNone(args.command)

    def test_stage_pack_bundle_and_validate_route_to_handlers(self):
        stage = probe.parse_args(
            ["stage", "--target", "x64", "--executable", "a.exe", "--output", "out"]
        )
        self.assertIs(stage.handler, probe.stage_prebuilt)
        self.assertEqual(stage.target, "x64")
        pack = probe.parse_args(["pack", "--target", "arm64", "--layout", "l", "--package", "p.msix"])
        self.assertIs(pack.handler, probe.pack_prebuilt)
        bundle = probe.parse_args(["bundle", "--packages-dir", "d", "--bundle", "b.msixbundle"])
        self.assertIs(bundle.handler, probe.bundle_prebuilt)
        layout = probe.parse_args(["validate-layout", "--target", "x64", "dir"])
        self.assertIs(layout.handler, probe.validate_layout)
        msix = probe.parse_args(["validate-msix", "--target", "x64", "pkg.msix"])
        self.assertIs(msix.handler, probe.validate_msix)

    def test_unknown_target_is_rejected(self):
        with self.assertRaises(SystemExit):
            probe.parse_args(["stage", "--target", "ia64", "--executable", "a", "--output", "o"])

    def test_module_defines_every_name_it_loads(self):
        """No loaded name is unbound anywhere in the module.

        92959d4 deleted BOOTSTRAP_DLL but left its use site in the standalone
        report builder, so a bare probe run crashed with a NameError only
        after both cargo builds and the bundle had completed (#321). The
        subcommand tests never execute that path, so this lints the whole
        module's bindings instead. Deliberately over-permissive about scope
        (a binding from any function counts everywhere): that only errs
        toward passing, and the leftover it hunts is a name bound nowhere.
        """
        import ast
        import builtins

        tree = ast.parse(SCRIPT_PATH.read_text(encoding="utf-8"))
        bound = set(dir(builtins)) | {
            # Module dunders the interpreter provides at exec time.
            "__file__", "__name__", "__doc__", "__package__", "__spec__",
            "__loader__", "__builtins__", "__cached__", "__path__",
        }
        for node in ast.walk(tree):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                bound.add(node.name)
            elif isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store):
                bound.add(node.id)
            elif isinstance(node, ast.arg):
                bound.add(node.arg)
            elif isinstance(node, ast.alias):
                bound.add(node.asname or node.name.split(".")[0])
            elif isinstance(node, ast.ExceptHandler) and node.name:
                bound.add(node.name)
        loaded = {
            node.id
            for node in ast.walk(tree)
            if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load)
        }
        self.assertEqual([], sorted(loaded - bound))


if __name__ == "__main__":
    unittest.main()
