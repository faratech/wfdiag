"""Exercise the read-only release preflight without contacting any service."""

from pathlib import Path
import re
import subprocess
import unittest
from unittest.mock import Mock, patch

from scripts import check_store_environment as gate


class EnvironmentTests(unittest.TestCase):
    def setUp(self):
        self.name = "store-flight"
        self.rules = {
            "name": self.name,
            "deployment_branch_policy": {"custom_branch_policies": True, "protected_branches": False},
            "protection_rules": [{"type": "required_reviewers",
                                  "reviewers": [{"type": "Team", "reviewer": {"id": 42}}]}],
        }
        self.patterns = {"total_count": 1, "branch_policies": [{"name": "main", "type": "branch"}]}

    def verify(self, rules=None, patterns=None):
        read = Mock(side_effect=[self.rules if rules is None else rules,
                                 self.patterns if patterns is None else patterns])
        gate.check("owner/repository", self.name, read)
        self.assertEqual(read.call_count, 2)
        self.assertEqual(read.call_args_list[0].args[0], f"repos/owner/repository/environments/{self.name}")

    def test_a_required_reviewer_and_only_the_main_branch(self):
        for name in gate.ENVIRONMENTS:
            self.name = self.rules["name"] = name
            self.verify()
        self.rules["protection_rules"][0]["reviewers"][0]["type"] = "User"
        self.verify()

    def test_held_certification_accepts_main_without_a_reviewer(self):
        self.name = self.rules["name"] = "store-certification"
        self.rules["protection_rules"] = [{"type": "branch_policy"}]
        self.verify()
        for policy in (None, {"protected_branches": True, "custom_branch_policies": False}):
            with self.subTest(policy), self.assertRaises(ValueError):
                self.verify({**self.rules, "deployment_branch_policy":policy})
        for pattern in ({"type": "tag", "name": "main"}, {"type": "branch", "name": "*"},
                        {"type": "branch", "name": "release"}, {"name": "main"}):
            with self.subTest(pattern), self.assertRaises(ValueError):
                self.verify(patterns={"total_count": 1, "branch_policies": [pattern]})
        with self.assertRaises(ValueError):
            self.verify(patterns={**self.patterns, "total_count": 2})
        with self.assertRaises(ValueError):
            self.verify({**self.rules, "protection_rules": None})

    def test_distribution_and_cancellation_still_require_reviewers(self):
        for name in ["store-flight", "public-release"]:
            self.name = self.rules["name"] = name
            with self.subTest(name), self.assertRaisesRegex(ValueError, "reviewer"):
                self.verify({**self.rules, "protection_rules": [{"type": "branch_policy"}]})
        workflows = Path(__file__).resolve().parents[1] / ".github/workflows"
        source = (workflows / "check-store-submission.yml").read_text()
        self.assertIn("inputs.cancel_submission && 'public-release' || 'store-certification'", source)
        self.assertIn("environment: ${{ needs.protections.outputs.target }}", source)

    def test_unprotected_or_unverifiable_environments_block(self):
        for patch_data in [
            {"name": "another"}, {"protection_rules": None}, {"protection_rules": []},
            {"protection_rules": [{"type": "wait_timer"}]},
            {"protection_rules": [{"type": "required_reviewers", "reviewers": []}]},
            {"protection_rules": [{"type": "required_reviewers", "reviewers": [{"type": "User"}]}]},
            {"deployment_branch_policy": None},
            {"deployment_branch_policy": {"protected_branches": True, "custom_branch_policies": False}},
        ]:
            with self.subTest(patch_data), self.assertRaises(ValueError):
                self.verify({**self.rules, **patch_data})
        for row in [{"name": "main", "type": "tag"}, {"name": "main"},
                    {"name": "main*", "type": "branch"}, {"type": "branch", "name": "other"}]:
            with self.subTest(row), self.assertRaises(ValueError):
                self.verify(patterns={"total_count": 1, "branch_policies": [row]})
        with self.assertRaises(ValueError):
            self.verify(patterns={**self.patterns, "total_count": 101})

    def test_queries_are_read_only_and_do_not_disclose_error_payloads(self):
        with patch.object(gate.subprocess, "run") as run:
            run.side_effect = subprocess.CalledProcessError(1, "gh", stderr="PRIVATE")
            with self.assertRaises(ValueError) as context:
                gate.check("owner/repository", self.name)
            self.assertNotIn("PRIVATE", str(context.exception))
            self.assertEqual(run.call_args.args[0][:4], ["gh", "api", "--method", "GET"])
            run.reset_mock()
            for target in ["", "../secrets", "store-flight?type=tag"]:
                with self.assertRaises(ValueError):
                    gate.check("owner/repository", target)
            run.assert_not_called()

    def test_each_credential_job_depends_on_the_preflight(self):
        workflows = Path(__file__).resolve().parents[1] / ".github/workflows"
        check = (workflows / "store-environment.yml").read_text()
        self.assertIn("actions: read", check)
        self.assertIn("scripts/check_store_environment.py", check)
        for marker in ("secrets.", "environment:", "contents: write"):
            self.assertNotIn(marker, check)
        count = 0
        for file in workflows.glob("*.yml"):
            text = file.read_text()
            if not any(key in text for key in ("secrets.AZURE_", "secrets.WINGET_TOKEN")):
                continue
            count += 1
            with self.subTest(file.name):
                self.assertIn("uses: ./.github/workflows/store-environment.yml", text)
                self.assertIn("github.ref == 'refs/heads/main'", text)
                for block in text.split("\n\n"):
                    if block.lstrip().startswith("protections:"):
                        self.assertNotIn("secrets.", block)
                for job in re.split(r"(?m)^  [a-z-]+:\s*$", text.split("\njobs:\n", 1)[1]):
                    if "secrets.AZURE_" in job or "secrets.WINGET_TOKEN" in job:
                        self.assertRegex(job, r"needs: [^\n]*protections")
                        self.assertIn("environment:", job)
        self.assertGreaterEqual(count, 6)
