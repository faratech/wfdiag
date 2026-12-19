import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest


SCRIPT_PATH = Path(__file__).with_name("check-version-sync.py")
SPEC = importlib.util.spec_from_file_location("check_version_sync", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
version_sync = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = version_sync
SPEC.loader.exec_module(version_sync)


class ToolchainPinTests(unittest.TestCase):
    def tree(self, channel: str, workflows: dict[str, str]) -> Path:
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (root / "rust-toolchain.toml").write_text(
            f'[toolchain]\nchannel = "{channel}"\n', encoding="utf-8"
        )
        directory = root / ".github" / "workflows"
        directory.mkdir(parents=True)
        for name, text in workflows.items():
            (directory / name).write_text(text, encoding="utf-8")
        return root

    def test_a_workflow_that_installs_another_toolchain_is_named_with_its_line(self):
        root = self.tree(
            "1.100.1",
            {
                "a.yml": "steps:\n  - uses: dtolnay/rust-toolchain@1.100.1\n",
                "b.yml": "steps:\n  - uses: actions/checkout@v4\n  - uses: dtolnay/rust-toolchain@1.99.0  # old\n",
            },
        )
        self.assertEqual(
            version_sync.toolchain_pin_mismatches(root),
            [".github/workflows/b.yml:3 installs 1.99.0, rust-toolchain.toml pins 1.100.1"],
        )

    def test_workflows_that_match_or_install_no_toolchain_pass(self):
        root = self.tree(
            "1.100.1",
            {
                "a.yml": "steps:\n  - uses: dtolnay/rust-toolchain@1.100.1\n",
                "b.yml": "steps:\n  - run: echo no toolchain here\n",
            },
        )
        self.assertEqual(version_sync.toolchain_pin_mismatches(root), [])

    def test_the_repository_is_in_sync(self):
        self.assertEqual(version_sync.toolchain_pin_mismatches(), [])


if __name__ == "__main__":
    unittest.main()
