"""No test talks to the Store, changes a draft or starts a release."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

from scripts import store_promotion as promotion
from scripts.test_migrate_store_draft import submission as base_submission
from scripts.test_store_candidate import bundle


FLIGHT = "01324567-89ab-cdef-0123-456789abcdef"


class PromotionTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.package = bundle(self.folder)
        self.version = promotion.candidate.probe.canonical_version()
        self.record = promotion.candidate.inspect(self.folder, self.version, "a"*40, "11")
        self.notes = promotion.release_content.release_notes(promotion.release_content.ROOT, self.version)
        self.client = Mock()
        self.messages = []
        self.parent = {"id": promotion.store.DEFAULT_PORTAL_PRODUCT}
        self.draft = base_submission("33")
        self.draft["applicationPackages"][0]["version"] = "2026.1205.313.0"
        self.draft["status"] = "PendingCommit"
        self.report = self.enterContext(patch.object(promotion, "report", return_value={"status": "Certification"}))
        self.upload = self.enterContext(patch.object(promotion.store, "upload_blob"))
        self.client.request.side_effect = self.request
        self.status = "Certification"

    def request(self, method, suffix, body=None, **kwargs):
        self.messages.append((method, suffix))
        if method == "POST":
            self.assertFalse(kwargs["retry_transient"])
        if suffix.endswith("/submissions"):
            self.parent["pendingFlightSubmission" if "flights" in suffix else "pendingApplicationSubmission"] = {"id": "33"}
            return self.draft
        if suffix.endswith("/commit"):
            return {}
        if suffix.endswith("/status"):
            return {"status": self.status}
        if method == "PUT":
            self.draft.update(body)
            return self.draft
        if suffix.endswith("/33"):
            return self.draft
        return self.parent

    def test_verify_never_reads_credentials_or_calls_submission(self):
        with patch.object(promotion.store, "require_credentials", side_effect=AssertionError("credentials")), \
                patch.object(promotion, "submit", side_effect=AssertionError("submission")), \
                patch.object(subprocess, "run", side_effect=AssertionError("external operation")):
            promotion.promote("verify", self.record, self.folder, "", "", "")
        self.upload.assert_not_called()
        self.assertEqual([], self.messages)

    def test_explicit_approval_is_scoped_to_version_and_channel(self):
        for operation, flight, submission, answer in [
            ("flight", "", "", f"flight {self.version}"),
            ("flight", "invalid", "", f"flight {self.version}"),
            ("certify", FLIGHT, "", f"certify {self.version}"),
            ("certify", "", "", "certify 0.0.0"),
            ("certify", "", "", f"flight {self.version}"),
            ("release", "", "33", ""),
            ("release", FLIGHT, "33", f"release {self.version}"),
            ("status", "", "not an id", ""),
        ]:
            with self.subTest(operation, flight=flight, answer=answer), self.assertRaises(ValueError):
                promotion.approval(operation, self.version, flight, submission, answer)
        promotion.approval("certify", self.version, "", "", f"certify {self.version}")
        promotion.approval("flight", self.version, FLIGHT, "", f"flight {self.version}")

    def test_held_submission_records_id_and_updates_every_listing(self):
        promotion.submit(self.client, self.record, self.package, "certify", "", self.notes)
        self.assertEqual("Manual", self.draft["targetPublishMode"])
        self.assertEqual("Free", self.draft["pricing"]["priceId"])
        self.assertEqual(self.notes, self.draft["listings"]["en-us"]["baseListing"]["releaseNotes"])
        self.assertEqual(("GET", "/submissions/33/status"), self.messages[-1])
        self.assertIn(("POST", "/submissions/33/commit"), self.messages)
        self.report.assert_called_with(self.record, "certify", "", "33", "Certification")
        self.upload.assert_called_once()

    def test_flight_never_writes_to_the_general_channel(self):
        self.parent = {"flightId": FLIGHT}
        self.draft = {"flightId": FLIGHT, "id": "33", "flightPackages": [],
                      "fileUploadUrl": "https://example.invalid", "status": "PendingCommit"}
        promotion.submit(self.client, self.record, self.package, "flight", FLIGHT, self.notes)
        self.assertTrue(all(path.startswith(f"/flights/{FLIGHT}") for _, path in self.messages))
        self.assertEqual(self.package.name, self.draft["flightPackages"][0]["fileName"])
        self.assertNotIn("listings", self.draft)

    def test_changed_hash_existing_drafts_and_ambiguous_requests_cannot_be_committed(self):
        self.parent["pendingApplicationSubmission"] = {"id": "42"}
        with self.assertRaisesRegex(ValueError, "existing draft"):
            promotion.submit(self.client, self.record, self.package, "certify", "", self.notes)
        del self.parent["pendingApplicationSubmission"]
        with self.assertRaises(promotion.store.MigrationError):
            promotion.submit(self.client, self.record | {"sha256": "0"*64}, self.package, "certify", "", self.notes)
        self.assertEqual([("GET", ""), ("GET", "")], self.messages)
        self.client.request.side_effect = [self.parent, promotion.store.AmbiguousStoreOperation("timeout")]
        with self.assertRaises(promotion.store.AmbiguousStoreOperation):
            promotion.submit(self.client, self.record, self.package, "certify", "", self.notes)
        self.assertEqual(4, self.client.request.call_count)
        self.upload.assert_not_called()

    def test_held_submission_with_historical_version_sequence(self):
        previous = {"id": "84", "status": "Published", "applicationPackages": [
            {"fileName":f"WindowsForum_Diagnostics_{v}.msixbundle","fileStatus":"Uploaded","version":version}
            for v, version in [("2.5.9","2026.908.344.0"),("2.6.1","2026.1204.730.0"),("2.6.2","2026.1205.313.0")]]}
        self.parent["lastPublishedApplicationSubmission"] = {"id":"84"}
        self.draft["applicationPackages"] = previous["applicationPackages"]
        def lookup(method, suffix, *args, **kwargs):
            if method == "GET" and suffix == "/submissions/84":
                return previous
            return self.request(method, suffix, *args, **kwargs)
        self.client.request.side_effect = lookup
        promotion.submit(self.client, self.record, self.package, "certify", "", self.notes)
        self.assertEqual("Manual",self.draft["targetPublishMode"])
        self.assertEqual(self.draft["applicationPackages"][-1]["fileName"], self.record["bundle"])
        self.assertEqual(self.messages.count(("POST","/submissions/33/commit")),1)

    def test_old_or_equal_bundle_is_rejected_before_creating_a_draft(self):
        self.parent["lastPublishedApplicationSubmission"] = {"id": "84"}
        for version in [self.record["bundle_version"], "2027.101.0.0", None, "nonsense"]:
            previous = {"id":"84", "status":"Published", "applicationPackages":[
                {"fileStatus":"Uploaded", "version":"2026.1205.313.0"},
                {"fileStatus":"Uploaded", "version":version}]}
            self.client.request.reset_mock()
            self.client.request.side_effect = [self.parent, previous]
            with self.subTest(version), self.assertRaises(ValueError):
                promotion.submit(self.client, self.record, self.package, "certify", "", self.notes)
            self.assertEqual([call.args[0] for call in self.client.request.call_args_list], ["GET","GET"])
            self.upload.assert_not_called()

    def test_cloned_packages_are_rechecked_before_changes(self):
        self.draft["applicationPackages"][0]["version"] = self.record["bundle_version"]
        with self.assertRaisesRegex(ValueError, "must be newer"):
            promotion.submit(self.client, self.record, self.package, "certify", "", self.notes)
        self.assertEqual(self.messages, [("GET", ""), ("POST", "/submissions")])
        self.upload.assert_not_called()

    def test_store_cannot_silently_change_the_publish_mode(self):
        def override(method, path, *args, **kwargs):
            result = self.request(method, path, *args, **kwargs)
            return dict(result, targetPublishMode="Immediate") if method == "PUT" else result
        self.client.request.side_effect = override
        with self.assertRaisesRegex(ValueError, "publishing mode"):
            promotion.submit(self.client, self.record, self.package, "certify", "", self.notes)
        self.assertFalse(any(path.endswith("/commit") for _, path in self.messages))
        self.upload.assert_not_called()

    def test_failure_cancel_pending_and_a_different_publication_are_never_published(self):
        self.parent["lastPublishedApplicationSubmission"] = {"id":"33"}
        self.draft["applicationPackages"] = [{"fileName":self.package.name, "fileStatus":"Uploaded",
                                             "version":self.record["bundle_version"]}]
        for state in ["CommitStarted", "Cancelled", "CertificationFailed", "ReleaseReady",
                      "PendingPublication", "Publishing", "Certification", "NotRecognized"]:
            self.status = state
            with self.assertRaises(ValueError):
                promotion.check_state(self.client, self.record, "release", "", "33")
        self.status = "Published"
        promotion.check_state(self.client, self.record, "release", "", "33")
        self.parent["lastPublishedApplicationSubmission"] = {"id": "44"}
        with self.assertRaisesRegex(ValueError, "published Store package"):
            promotion.check_state(self.client, self.record, "release", "", "33")
        self.parent["lastPublishedApplicationSubmission"] = {"id": "33"}
        self.draft["applicationPackages"][0]["version"] = "0.0.0.0"
        with self.assertRaises(ValueError):
            promotion.check_state(self.client, self.record, "release", "", "33")
        self.assertTrue(all(method=="GET" for method,_ in self.messages))

    def test_announcement_requires_the_approved_receipt_and_real_readiness(self):
        receipt = {**self.record, "workflow_run":"222", "submission_id":"33", "flight_id":"",
                   "operation":"certify", "status":"Certification"}
        origin = dict(path=promotion.PROMOTION, event="workflow_dispatch", head_branch="main",
                      head_repository={"full_name":"owner/repo"},conclusion="success")
        with patch.dict(os.environ, GITHUB_REPOSITORY="owner/repo", GITHUB_REF="refs/heads/main"), \
                patch.object(subprocess, "check_output", return_value=json.dumps(origin)):
            promotion.validate_receipt(self.record, receipt, "33", "222")
            for field in ["workflow_run","flight_id","status","operation","submission_id",*promotion.RECEIPT_FIELDS]:
                with self.assertRaises(ValueError, msg=field):
                    promotion.validate_receipt(self.record, receipt | {field: "other"}, "33", "222")
            with patch.object(subprocess, "run", side_effect=subprocess.CalledProcessError(1,"readiness")) as run, \
                    patch.object(promotion.store, "require_credentials", side_effect=AssertionError("credentials")):
                with self.assertRaises(subprocess.CalledProcessError):
                    promotion.promote("release", self.record, self.folder, "", "33", f"release {self.version}", "222")
                self.assertTrue(run.call_args.kwargs["check"])
                self.assertIn("scripts/check-reactor-readiness.py",run.call_args.args[0])

    def test_metadata_only_updates_never_take_over_an_existing_submission(self):
        from scripts import store_metadata
        api = Mock()
        api.get_app.return_value = {**self.parent, "pendingApplicationSubmission":{"id":"22"}}
        with self.assertRaises(ValueError):
            store_metadata.update_notes(api, self.notes)
        api.request.assert_not_called()
        api.get_app.side_effect = [self.parent, {**self.parent, "pendingApplicationSubmission":{"id":"33"}}]
        api.request.return_value = self.draft
        api.update_submission.side_effect = lambda sid, data: {"id":sid, **data}
        api.get_submission_status.return_value = {"status":"Certification"}
        store_metadata.update_notes(api, self.notes)
        api.commit_submission.assert_called_once_with("33")
        self.assertEqual(api.update_submission.call_args.args[1]["applicationPackages"], self.draft["applicationPackages"])

    def test_metadata_announcement_requires_current_product_bundle_and_published_status(self):
        from scripts import store_metadata
        api = Mock()
        api.get_app.return_value = {**self.parent, "lastPublishedApplicationSubmission":{"id":"33"}}
        package = {"fileName":self.package.name, "fileStatus":"Uploaded", "version":self.record["bundle_version"]}
        api.get_submission.return_value = {"id":"33", "status":"Published", "applicationPackages":[package]}
        self.assertTrue(store_metadata.published(api, self.version, self.record["bundle_version"]))
        for override in [{"status":"Certification"}, {"id":"42"}, {"applicationPackages":[package,package]},
                         {"applicationPackages":[package | {"version": self.version + ".0"}]}]:
            api.get_submission.return_value = {"id":"33","status":"Published","applicationPackages":[package],**override}
            self.assertFalse(store_metadata.published(api, self.version, self.record["bundle_version"]))

    def test_default_dispatch_is_read_only_and_live_auxiliary_jobs_require_approval(self):
        workflows = promotion.release_content.ROOT / ".github/workflows"
        source = (workflows / "publish-existing-to-store.yml").read_text()
        self.assertIn("default: verify", source)
        self.assertIn("inputs.operation != 'verify' && github.ref == 'refs/heads/main'",source)
        self.assertIn("inputs.operation == 'release' && needs.store.result == 'success'",source)
        self.assertNotIn("secrets.", source.split("  store:\n",1)[0])
        for file in ["update-store-images.yml","update-store-release-notes.yml","migrate-store-draft.yml"]:
            workflow=(workflows / file).read_text()
            self.assertIn("default: false",workflow)
            self.assertIn("if: inputs.confirm_submission && github.ref == 'refs/heads/main'",workflow)
