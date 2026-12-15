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
           f'Version="{version or v + ".0"}"/><Packages>{"".join(packages)}</Packages></Bundle>')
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
        with mock.patch.dict(candidate.os.environ, GITHUB_REPOSITORY="owner/repo"), \
                mock.patch.object(subprocess, "run") as verify, mock.patch.object(subprocess, "check_output") as api:
            for override in [dict(status="queued"), dict(path="another"), dict(head_sha="f" * 40),
                             dict(conclusion="failure"), dict(event="pull_request")]:
                api.return_value = json.dumps(run | override)
                with self.assertRaises(ValueError):
                    candidate.verify_origin(record, self.path)
            verify.assert_not_called()
            api.return_value = json.dumps(run)
            candidate.verify_origin(record, self.path)
            argv = verify.call_args.args[0]
            self.assertEqual(argv[argv.index("--source-digest") + 1], self.commit)
            self.assertTrue(argv[argv.index("--signer-workflow") + 1].endswith(candidate.WORKFLOW))
            self.assertTrue(verify.call_args.kwargs["check"])

    def test_build_and_rehearsal_workflows_cannot_submit(self):
        workflows = candidate.release_content.ROOT / ".github/workflows"
        for name in [Path(candidate.WORKFLOW).name, "test-store-publish.yml"]:
            text = (workflows / name).read_text()
            for forbidden in ("msstore", "store_promotion", "secrets.", "gh workflow run", "gh release create",
                              "action-gh-release", "contents: write", "winget-releaser", "manage.devcenter"):
                self.assertNotIn(forbidden, text, name)
            self.assertIn("scripts/store_candidate.py", text)
