"""GitHub announcement checks with no network access or real release changes."""

import io
import zipfile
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
        self.directory = directory
        stem = f"{release.PRODUCT}_2.6.3"
        pkg = directory / "candidate" / (stem + ".msixbundle")
        pkg.parent.mkdir()
        pkg.write_bytes(b"sample")
        downloads = directory / "downloads"
        downloads.mkdir()
        self.files = [pkg]
        for arch in ["x64", "arm64"]:
            out = downloads / f"{stem}_{arch}.zip"
            out.write_bytes(self.archive(arch))
            self.files.append(out)
        self.commit = "a" * 40
        self.record = dict(version="2.6.3", application_commit=self.commit,
                           bundle=pkg.name, sha256=release.digest(pkg.read_bytes()))
        self.assets = [dict(name=p.name, state="uploaded", id=i,
                            digest="sha256:"+release.digest(p.read_bytes()))
                       for i,p in enumerate(self.files,1)]
        self.existing = dict(tag_name="v2.6.3", prerelease=False, draft=False, assets=self.assets)
        self.enterContext(patch.dict(os.environ, GITHUB_REPOSITORY="owner/repo"))
        self.source = self.enterContext(patch.object(release, "tag_source", return_value=self.commit))
        self.gh = self.enterContext(patch.object(release, "github"))
        self.remote = self.enterContext(patch.object(release.subprocess, "check_output",
                                                     side_effect=AssertionError("unexpected network access")))

    @staticmethod
    def archive(arch, year=2026):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as z:
            for name, content in [("README.txt","instructions"), ("wfdiag.exe",arch)]:
                z.writestr(zipfile.ZipInfo(name, date_time=(year,1,1,1,1,0)),content)
        return buf.getvalue()

    def test_normal_creation_conventional_three_assets(self):
        self.source.return_value = None
        self.gh.side_effect = ["", "created", json.dumps(self.existing), self.commit]
        release.publish(self.record, self.directory)
        args = self.gh.call_args_list[1].args
        self.assertEqual(("release","create","v2.6.3"), args[:3])
        self.assertEqual(tuple(map(str, self.files)), args[-3:])
        self.assertIn("--latest", args)
        self.assertNotIn("--prerelease", args)
        self.assertNotIn("inspection.json", args)

    def test_exact_release_is_verified_without_writes(self):
        self.gh.side_effect = ["123",json.dumps(self.existing),self.commit]
        release.publish(self.record, self.directory)
        self.assertTrue(all(c.args[0]=="api" for c in self.gh.call_args_list))

    def test_conflicting_assets_and_tags_never_replaced(self):
        self.source.return_value = "b"*40
        with self.assertRaises(ValueError):
            release.publish(self.record, self.directory)
        self.gh.assert_not_called()
        self.source.return_value = self.commit
        for changed in [dict(prerelease=True), dict(draft=True), dict(tag_name="other"),
                        dict(assets=self.assets[:2]), dict(assets=self.assets+[self.assets[0]]),
                        dict(assets=[self.assets[0] | {"digest":"sha256:"+"0"*64}, *self.assets[1:]])]:
            with self.subTest(changed), self.assertRaises(ValueError):
                self.gh.reset_mock()
                self.gh.side_effect = ["123",json.dumps(self.existing | changed),self.commit]
                release.publish(self.record, self.directory)
            self.assertTrue(all(c.args[0]=="api" for c in self.gh.call_args_list))
        self.gh.side_effect = ["123",json.dumps(self.existing),"b"*40]
        with self.assertRaisesRegex(ValueError,"remote tag changed"):
            release.publish(self.record, self.directory)

    def test_replay_tolerates_zip_timestamps_but_never_different_bytes(self):
        self.remote.side_effect = None
        for content, matches in [("x64", True),("another app",False)]:
            data = self.archive(content,2025)
            self.remote.return_value = data
            self.assets[1]["digest"] = "sha256:"+release.digest(data)
            self.gh.reset_mock()
            self.gh.side_effect = ["123",json.dumps(self.existing),self.commit]
            if matches:
                release.publish(self.record,self.directory)
            else:
                with self.assertRaisesRegex(ValueError,"Unexpected release asset"):
                    release.publish(self.record,self.directory)
            self.assertTrue(all(c.args[0]=="api" for c in self.gh.call_args_list))

    def test_metadata_uses_actual_released_bundle_version(self):
        from scripts.test_store_candidate import bundle
        from scripts import store_metadata
        path = bundle(self.directory)
        version = store_metadata.probe.canonical_version()
        self.assertEqual(store_metadata.release_bundle_version(path.parent,version), "2026.1216.147.0")
        for change in [dict(arches=("arm64",)),dict(version=version+".0")]:
            bundle(self.directory,**change)
            with self.assertRaises(ValueError):
                store_metadata.release_bundle_version(path.parent,version)

    def test_announcement_remains_after_readiness_and_published_check(self):
        path = Path(__file__).resolve().parents[1] / ".github/workflows/publish-existing-to-store.yml"
        announce = path.read_text().split("\n  announce:\n", 1)[1]
        self.assertIn("inputs.operation == 'release' && needs.store.result == 'success'", announce)
        self.assertIn("needs.protections.outputs.target == 'public-release'", announce)
        for required in ("check-reactor-readiness.py", "--verify-origin", "release_content.py notes"):
            self.assertLess(announce.index(required), announce.index("scripts/store_release.py"))
