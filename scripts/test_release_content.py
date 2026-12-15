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

    def test_scopes_follow_the_live_sources_and_a_stale_draft_fails(self):
        root = content.ROOT
        tasks, rules, guides = content.catalog_counts(root)
        for count in (tasks, rules, guides):
            self.assertGreater(count, 0)
        scope = content.generated_lines(root)["docs/STORE_LISTING.md"]["scope"]
        self.assertIn(f"{tasks} diagnostic tasks", scope)
        self.assertIn(f"{rules} issue rules", scope)
        self.assertIn(f"{guides} symptom guides", scope)
        with tempfile.TemporaryDirectory() as directory:
            copy = Path(directory)
            for name in [
                "reactor-baselines/manifest.json", "AppxManifest.xml", "README.md",
                "docs/STORE_LISTING.md", "crates/wfdiag-native-diagnostics/src/catalog.rs",
                "crates/wfdiag-native-issues/src/issue_catalog.rs",
                "crates/wfdiag-native-issues/src/guidance/mod.rs",
            ]:
                (copy / name).parent.mkdir(exist_ok=True, parents=True)
                shutil.copyfile(root / name, copy / name)
            source = copy / "crates/wfdiag-native-issues/src/guidance/mod.rs"
            source.write_text(source.read_text(encoding="utf-8").replace(
                "    Guide {", "    Guide { symptom: Extra, },\n    Guide {", 1
            ), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "stale"):
                content.update_documents(copy, False)
            content.update_documents(copy, True)
            content.update_documents(copy, False)
            self.assertIn(f"{guides + 1} symptom", (copy / "docs/STORE_LISTING.md").read_text(encoding="utf-8"))

    def test_reviewed_store_notes_work_without_a_git_tag(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "version.json").write_text('{"version":"1.2.3"}')
            (root / "docs").mkdir()
            path = root / "docs/STORE_RELEASE_NOTES.md"
            section = "## Version 1.2.3\n\n- Safe note.\n\n---\n"
            path.write_text(section + "\n## Version 1.2.2\n\nOlder release.")
            self.assertEqual(content.release_notes(root, "1.2.3"), "- Safe note.")
            with self.assertRaisesRegex(ValueError, "version.json"):
                content.release_notes(root, "1.2.2")
            for bad in ("", section + section, section.replace("- Safe note.", ""),
                        section.replace("- Safe note.", "🙂" * 751), section.replace("- Safe note.", "**Markdown**")):
                path.write_text(bad, encoding="utf-8")
                with self.assertRaises(ValueError):
                    content.release_notes(root, "1.2.3")
