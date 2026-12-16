"""GitHub announcement checks with no network access or real release changes."""

import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from scripts import store_release as release


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        directory = Path(tmp.name)
        self.files = [directory / f for f in ["candidate.msixbundle", "x64.zip", "arm64.zip", "inspection.json"]]
        for path in self.files:
            path.write_bytes(path.name.encode())
        self.hashes = {p.name: release.digest(p.read_bytes()) for p in self.files}
        self.commit = "a" * 40
        self.version = "2.6.3"
        self.sha = self.hashes["candidate.msixbundle"]
        self.record = dict(version=self.version, application_commit=self.commit,
                           bundle="candidate.msixbundle", sha256=self.sha)
        self.preview = dict(tag_name="v2.6.3", prerelease=True, draft=False, immutable=False,
                            target_commitish=self.commit, assets=[],
                            body=f"Updates\n<!-- wfdiag-source-prerelease {self.commit} {self.sha} -->")
        self.enterContext(patch.dict(os.environ, GITHUB_REPOSITORY="owner/repo"))
        self.source = self.enterContext(patch.object(release, "tag_source", return_value=self.commit))
        self.gh = self.enterContext(patch.object(release, "github"))

    def asset(self, path):
        return dict(name=path.name, state="uploaded", digest="sha256:" + self.hashes[path.name])

    def test_normal_creation_when_no_release_exists(self):
        self.gh.side_effect = ["", "created"]
        release.publish(self.record, self.files)
        self.assertEqual(("release","create","v2.6.3"), self.gh.call_args.args[:3])
        self.assertIn(self.commit, self.gh.call_args.args)

    def test_reuse_only_a_bound_preview_and_compare_every_asset_before_promotion(self):
        self.preview["assets"] = [self.asset(self.files[0])]
        full = self.preview | {"assets":[self.asset(path) for path in self.files]}
        self.gh.side_effect = ["123", json.dumps(self.preview), "uploaded", json.dumps(full), "edited"]
        release.publish(self.record, self.files)
        commands = [c.args for c in self.gh.call_args_list]
        self.assertEqual([("api", "--paginate"), ("api", "repos/owner/repo/releases/123"),
                          ("release", "upload"), ("api", "repos/owner/repo/releases/123"),
                          ("release", "edit")], [a[:2] for a in commands])
        self.assertNotIn("--clobber", commands[2])
        self.assertEqual(tuple(map(str,self.files[1:])), commands[2][3:])
        self.assertIn("--prerelease=false", commands[-1])
        self.assertIn("--latest", commands[-1])

    def test_wrong_tag_or_release_never_gets_an_upload(self):
        self.source.return_value = "b"*40
        with self.assertRaises(ValueError):
            release.publish(self.record, self.files)
        self.gh.assert_not_called()
        self.source.return_value = self.commit
        one = self.asset(self.files[0])
        for changed in [dict(prerelease=False), dict(draft=True), dict(immutable=True), dict(body="Other"),
                        dict(target_commitish="b"*40), dict(tag_name="other"), dict(assets=[one,one]),
                        dict(assets=[one | {"state":"new"}]), dict(assets=[one | {"name":"foreign.bin"}]),
                        dict(assets=[one | {"digest":"sha256:" + "0"*64}])]:
            with self.subTest(changed), self.assertRaises(ValueError):
                self.gh.reset_mock()
                self.gh.side_effect = ["123", json.dumps(self.preview | changed)]
                release.publish(self.record, self.files)
            self.assertTrue(all(c.args[0]=="api" for c in self.gh.call_args_list))

    def test_failed_upload_verification_keeps_prerelease(self):
        self.gh.side_effect = ["123", json.dumps(self.preview), "uploaded", json.dumps(self.preview)]
        with self.assertRaisesRegex(ValueError, "Incomplete"):
            release.publish(self.record, self.files)
        self.assertFalse(any(c.args[:2]==("release","edit") for c in self.gh.call_args_list))

    def test_announcement_remains_after_readiness_and_published_check(self):
        path = Path(__file__).resolve().parents[1] / ".github/workflows/publish-existing-to-store.yml"
        announce = path.read_text().split("\n  announce:\n", 1)[1]
        self.assertIn("inputs.operation == 'release' && needs.store.result == 'success'", announce)
        self.assertIn("needs.protections.outputs.target == 'public-release'", announce)
        for required in ("check-reactor-readiness.py", "--verify-origin", "release_content.py notes"):
            self.assertLess(announce.index(required), announce.index("scripts/store_release.py"))
