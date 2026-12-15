import json
from pathlib import Path
import shutil
import tempfile
import unittest

from scripts import release_content as content


class ReleaseContentTests(unittest.TestCase):
    def test_downloads_follow_the_pin_and_match_the_archive_architecture(self):
        pin = json.loads((content.ROOT / "reactor-baselines/manifest.json").read_text())["reactor_pin"]
        release = pin["windows_app_runtime_release"]
        for arch, other in [("x64", "arm64"), ("arm64", "x64")]:
            readme = content.archive_instructions(content.ROOT, arch)
            self.assertIn(pin["windows_app_runtime_min_version"], readme)
            self.assertIn(pin["windows_app_runtime_framework"], readme)
            self.assertIn(f"/{release.rsplit('.', 1)[0]}/{release}/windowsappruntimeinstall-{arch}.exe", readme)
            self.assertNotIn(f"install-{other}.exe", readme)
            self.assertIn("self-contained", readme)
        self.assertIn("/2.12/2.12.13/", content.installer("2.12.13", "arm64"))
        with self.assertRaises(ValueError):
            content.installer(release, "x86")

    def test_drift_is_caught_before_building_or_publishing(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "reactor-baselines").mkdir()
            for name in ["reactor-baselines/manifest.json", "AppxManifest.xml"]:
                shutil.copyfile(content.ROOT / name, root / name)
            manifest = root / "AppxManifest.xml"
            floor = content.runtime(root)[2]
            manifest.write_text(manifest.read_text().replace(floor, "0.0.1.0"))
            with self.assertRaisesRegex(ValueError, "Store manifest"):
                content.archive_instructions(root, "x64")

    def test_checked_in_instructions_are_current(self):
        content.update_documents(content.ROOT, False)
