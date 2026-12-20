import subprocess
import sys
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("bump-version.py")


class VersionFormatTests(unittest.TestCase):
    def run_bump(self, version):
        return subprocess.run(
            [sys.executable, str(SCRIPT), version, "--dry-run"],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_versions_an_msix_identity_cannot_hold_are_refused_up_front(self):
        for bad in ("2.6.70000", "70000.1.1", "02.6.3", "2.06.3", "2.6", "2.6.3.1", "v2.6.3", "2.\uff16.3", "2.6." + "9" * 5000):
            with self.subTest(version=bad):
                result = self.run_bump(bad)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("Invalid version", result.stdout)

    def test_the_largest_valid_version_passes_the_format_check(self):
        result = self.run_bump("65535.65535.65535")
        self.assertNotIn("Invalid version", result.stdout)


if __name__ == "__main__":
    unittest.main()
