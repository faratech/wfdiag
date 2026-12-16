"""Release rehearsals use only synthetic archives and mocked provenance."""

import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock
import zipfile

from scripts import store_candidate as candidate
from scripts.test_build_reactor_msix_probe import pe_image


def archive(entries):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as package:
        for filename, content in entries.items():
            package.writestr(filename, content)
    return buf.getvalue()


def bundle(directory, arches=("x64", "arm64"), version=None, extra=False):
    probe = candidate.probe
    v = probe.canonical_version()
    path = directory / f"{candidate.PRODUCT}_{v}.msixbundle"
    entries = {"[Content_Types].xml": b"meta", "AppxBlockMap.xml": b"block map"}
    outer = entries.copy()
    packages = []
    for arch in arches:
        target = probe.TARGETS[arch]
        manifest = probe.render_probe_manifest(target)
        assets = probe.manifest_asset_paths(candidate.ET.fromstring(manifest))
        files = dict(entries)
        files.update({name: b"image" for name in assets})
        files["AppxManifest.xml"] = manifest
        files["wfdiag.exe"] = pe_image(target.pe_machine)
        if extra:
            files["scratch.txt"] = b"not part of the release"
        name = f"{path.stem}_{arch}.msix"
        outer[name] = archive(files)
        packages.append(f'<Package Type="application" Architecture="{arch}" Version="{v}.0" FileName="{name}"/>')
    xml = (f'<Bundle><Identity Name="{probe.STORE_IDENTITY_NAME}" Publisher="{probe.STORE_PUBLISHER}" '
           f'Version="{version or "2026.1216.147.0"}"/><Packages>{"".join(packages)}</Packages></Bundle>')
    outer[candidate.BUNDLE_MANIFEST] = xml
    path.write_bytes(archive(outer))
    return path


class CandidateTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.version = candidate.probe.canonical_version()
        self.commit = "a" * 40
        self.path = bundle(self.root)
        self.sha = candidate.digest(self.path.read_bytes())

    def inspect(self, **kwargs):
        return candidate.inspect(self.root, self.version, self.commit, "456", **kwargs)

    def test_rehearsal_creates_exact_downloads_without_a_store_client(self):
        out = self.root / "downloads"
        with mock.patch.object(subprocess, "run", side_effect=AssertionError("unexpected command")):
            result = self.inspect(expected=self.sha, downloads=out)
        for arch in ("x64", "arm64"):
            with zipfile.ZipFile(out / f"{self.path.stem}_{arch}.zip") as zip_file:
                self.assertEqual(set(zip_file.namelist()), {"README.txt", "wfdiag.exe"})
                self.assertEqual(candidate.digest(zip_file.read("wfdiag.exe")), result["payloads"][arch]["exe_sha256"])
                self.assertIn(f"install-{arch}.exe", zip_file.read("README.txt").decode())

    def test_incomplete_unreviewed_or_ambiguous_files_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            self.inspect(expected="1" * 64)
        with self.assertRaisesRegex(ValueError, "Version"):
            candidate.one_bundle(self.root, "0.0.0")
        second = self.root / "second.MSIXBUNDLE"
        second.write_bytes(self.path.read_bytes())
        with self.assertRaisesRegex(ValueError, "exactly one"):
            self.inspect()
        second.unlink()
        for modification in [dict(arches=("x64",)), dict(version="0.0.0.0"), dict(extra=True)]:
            bundle(self.root, **modification)
            with self.assertRaises(ValueError):
                self.inspect()

    def test_attestation_must_match_the_build_workflow_and_source_digest(self):
        record = self.inspect()
        run = dict(status="completed", conclusion="success", head_sha=self.commit,
                   path=candidate.WORKFLOW, event="workflow_dispatch", head_repository={"full_name": "owner/repo"})
        with mock.patch.object(candidate, "tag_source", return_value=None), \
                mock.patch.dict(candidate.os.environ, GITHUB_REPOSITORY="owner/repo"), \
                mock.patch.object(subprocess, "run") as verify, mock.patch.object(subprocess, "check_output") as api:
            for override in [dict(status="queued"), dict(path="another"), dict(head_sha="f" * 40),
                             dict(conclusion="failure"), dict(event="pull_request")]:
                api.return_value = json.dumps(run | override)
                with self.assertRaises(ValueError):
                    candidate.verify_origin(record, self.path)
            verify.assert_not_called()
            api.return_value = json.dumps(run)
            candidate.verify_origin(record, self.path)
            argv = next(call.args[0] for call in verify.call_args_list
                        if call.args[0][:3] == ["gh", "attestation", "verify"])
            self.assertEqual(argv[argv.index("--source-digest") + 1], self.commit)
            self.assertTrue(argv[argv.index("--signer-workflow") + 1].endswith(candidate.WORKFLOW))
            self.assertTrue(verify.call_args.kwargs["check"])

    def test_distinct_clock_and_application_versions(self):
        record = self.inspect()
        self.assertEqual("2026.1216.147.0", record["bundle_version"])
        self.assertEqual(self.version, record["version"])
        self.assertEqual(self.commit, record["application_commit"])
        for version in ["2026.1205.313.0", "2026.908.344.0", "2026.1232.100.0",
                        "2026.1231.2360.0", "2026.1231.959.1", "2027.229.900.0",
                        "2027.0102.001.0", self.version + ".0", "2028.230.1200.0"]:
            with self.subTest(version), self.assertRaises(ValueError):
                bundle(self.root, version=version)
                self.inspect()
        for version in ["2026.1205.314.0", "2027.101.0.0", "2028.229.2359.0"]:
            bundle(self.root, version=version)
            self.assertEqual(version, self.inspect()["bundle_version"])

    def test_only_reviewed_packages_can_be_rebundled_for_a_preexisting_tag(self):
        from scripts import rebundle_store
        record = self.inspect()
        prior = self.inspect() | {"run_id": "123", "commit": "b" * 40}
        with mock.patch.object(candidate, "tag_source", return_value=prior["commit"]), \
                mock.patch.object(candidate, "reviewed_application", return_value=prior):
            candidate.bind_tag(record)
            self.assertEqual(record["application_commit"], prior["commit"])
            self.assertEqual(record["commit"], self.commit)
            self.assertEqual(record["repackaged_from"], prior["run_id"])
            for arch in prior["payloads"]:
                for key in ("msix_sha256", "exe_sha256"):
                    other = self.inspect()
                    other["payloads"][arch][key] = "e" * 64
                    with self.assertRaisesRegex(ValueError, "exact reviewed"):
                        candidate.bind_tag(other)
        out = self.root / "inner"
        out.mkdir()
        rebundle_store.extract(self.path, prior, out)
        self.assertEqual(2, len(list(out.glob("*.msix"))))
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            rebundle_store.extract(self.path, prior | {"sha256": "0"*64}, out)
        prior["payloads"]["x64"]["msix_sha256"] = "0"*64
        with self.assertRaisesRegex(ValueError, "hash changed"):
            rebundle_store.extract(self.path, prior, out)

    def test_repackaging_needs_the_tagged_application_inputs_and_record(self):
        import json
        record = self.inspect()
        doc = {"candidate": record, "applicationCommit": self.commit, "applicationVersion": self.version}
        folder = self.root / "docs/validation"
        folder.mkdir(parents=True)
        path = folder / f"{self.version}-{self.commit[:7]}-preflight.json"
        with mock.patch.object(candidate.release_content, "ROOT", self.root), \
                mock.patch.object(subprocess, "run") as run:
            path.write_text(json.dumps(doc))
            self.assertEqual(candidate.reviewed_application(self.version, self.commit), record)
            self.assertIn("apps", run.call_args.args[0])
            self.assertTrue(run.call_args.kwargs["check"])
            for field, bad in [("signed", True), ("features", ["validation"]), ("commit", "b"*40),
                               ("payloads", {}), ("bundle", "other.msixbundle")]:
                with self.subTest(field):
                    path.write_text(json.dumps(doc | {"candidate":record | {field:bad}}))
                    with self.assertRaises(ValueError):
                        candidate.reviewed_application(self.version, self.commit)
            run.side_effect = [None, subprocess.CalledProcessError(1, "git diff")]
            with self.assertRaises(subprocess.CalledProcessError):
                candidate.reviewed_application(self.version, self.commit)

    def test_an_older_bundle_format_cannot_be_promoted_as_a_fresh_build(self):
        from scripts import rebundle_store
        old = self.inspect()
        bundle(self.root, version=self.version + ".0")
        old["sha256"] = candidate.digest(self.path.read_bytes())
        with self.assertRaisesRegex(ValueError, "must advance"):
            self.inspect(expected=old["sha256"])
        inner = self.root / "preserved"
        inner.mkdir()
        rebundle_store.extract(self.path, old, inner)
        for arch in candidate.probe.TARGETS:
            msix = inner / f"{self.path.stem}_{arch}.msix"
            self.assertEqual(old["payloads"][arch]["msix_sha256"], candidate.digest(msix.read_bytes()))

    def test_build_only_repackaging_is_scoped_to_main_and_checks_the_original(self):
        from scripts import rebundle_store
        with mock.patch.object(rebundle_store, "candidate", wraps=candidate) as c, \
                mock.patch.dict(candidate.os.environ, GITHUB_REF="refs/tags/v2.6.3",
                                GITHUB_EVENT_NAME="workflow_dispatch"):
            with self.assertRaisesRegex(ValueError, "manual build on main"):
                rebundle_store.main()
            c.verify_build.assert_not_called()

    def test_makeappx_assigns_the_outer_version_and_keeps_inner_checks(self):
        import subprocess
        probe = candidate.probe
        with mock.patch.object(probe, "windows_path", side_effect=str), \
                mock.patch.object(probe, "run_command", side_effect=subprocess.CalledProcessError(1,"stop")) as run:
            with self.assertRaises(subprocess.CalledProcessError):
                probe.pack_bundle(Path("MakeAppx.exe"), self.root, self.root / "mock.msixbundle")
            self.assertEqual(run.call_args.args[0][1], "bundle")
            self.assertNotIn("/bv", run.call_args.args[0])

    def test_build_and_rehearsal_workflows_cannot_submit(self):
        workflows = candidate.release_content.ROOT / ".github/workflows"
        for name in [Path(candidate.WORKFLOW).name, "test-store-publish.yml"]:
            text = (workflows / name).read_text()
            for forbidden in ("msstore", "store_promotion", "secrets.", "gh workflow run", "gh release create",
                              "action-gh-release", "contents: write", "winget-releaser", "manage.devcenter"):
                self.assertNotIn(forbidden, text, name)
            self.assertIn("scripts/store_candidate.py", text)
