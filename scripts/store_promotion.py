"""Approve one reviewed bundle for a flight, held certification or release.

The unsigned build and rehearsal never import this module. Production credentials
are scoped to the separately approved Store step in the promotion workflow.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

if __package__:
    from . import migrate_store_draft as store, release_content, store_candidate as candidate
else:
    import migrate_store_draft as store
    import release_content
    import store_candidate as candidate

require = candidate.require
RECEIPT_FIELDS = ("version", "bundle_version", "application_commit", "commit", "run_id", "bundle", "sha256")
OPERATIONS = ("verify", "flight", "certify", "status", "release")
PROMOTION = ".github/workflows/publish-existing-to-store.yml"


def approval(operation: str, version: str, flight: str, submission: str, confirmation: str) -> None:
    require(operation in OPERATIONS, "Unknown operation")
    require(version == candidate.probe.canonical_version(), "Version must match this checkout")
    if flight:
        require(re.fullmatch(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}", flight),
                "Supply the UUID of the restricted Partner Center flight")
    if operation == "flight":
        require(flight, "A restricted flight ID is required")
    elif operation != "status":
        require(not flight, "Only flight submission and flight status accept a flight ID")
    if operation in ("status", "release"):
        require(re.fullmatch("[0-9]+", submission), "An existing submission ID is required")
    else:
        require(not submission, "An existing submission cannot be reused for this operation")
    if operation in ("flight", "certify", "release"):
        require(confirmation == f"{operation} {version}", "Approval must match the operation and version")


def pointer(parent: dict, key: str) -> str:
    row = parent.get(key)
    if row is None:
        return ""
    require(isinstance(row, dict) and row.get("id"), f"Invalid {key} pointer")
    return str(row["id"])


def update_body(draft: dict, flight: str, record: dict, notes: str) -> dict:
    if flight:
        require(draft.get("flightId", "").lower() == flight.lower(), "Flight ID mismatch")
        packages = draft.get("flightPackages")
        require(isinstance(packages, list), "Missing flight package list")
        if packages:
            entries = store.replace_packages(packages, record["bundle"])
        else:
            entries = [{"fileName": record["bundle"], "fileStatus": "PendingUpload",
                        "minimumDirectXVersion": "None", "minimumSystemRam": "None"}]
        return {"flightPackages": entries, "targetPublishMode": "Immediate",
                "notesForCertification": draft.get("notesForCertification", ""),
                "packageDeliveryOptions": draft.get("packageDeliveryOptions", {})}
    require(not draft.get("flightId") and draft.get("listings"), "Expected an application draft")
    require(draft.get("pricing", {}).get("priceId") not in {None, "", "Base"},
            "Review the existing Store pricing before creating this draft")
    body = store.build_update_payload(
        new_submission=draft, snapshot={"metadata": store.snapshot_metadata(draft)},
        package_file_name=record["bundle"], release_notes=notes,
    )
    # Certification can be requested before the signed-device evidence is
    # complete. Partner Center must hold general distribution for a human.
    body["targetPublishMode"] = "Manual"
    body.pop("targetPublishDate", None)
    return body


def matches_package(row: dict, flight: str, record: dict, status: str) -> bool:
    key = "flightPackages" if flight else "applicationPackages"
    packages = [p for p in row.get(key, []) if p.get("fileStatus") != "PendingDelete"]
    return (len(packages) == 1 and packages[0].get("fileName") == record["bundle"]
            and packages[0].get("fileStatus") == status
            and (status != "Uploaded" or packages[0].get("version") == record["bundle_version"]))


def report(record: dict, operation: str, flight: str, submission: str, status: str) -> dict:
    # Only allowlisted fields from Partner Center enter reports or logs.
    known = store.COMMIT_SUCCESS_STATES | store.COMMIT_FAILURE_STATES | store.COMMIT_WAIT_STATES
    state = status if status in known and status else "Unknown"
    info = {k: record[k] for k in RECEIPT_FIELDS}
    info.update(operation=operation, submission_id=submission, flight_id=flight, status=state,
                workflow_run=os.environ.get("GITHUB_RUN_ID"))
    print(f"Submission {submission} in {flight or 'general'} channel is {state}.", flush=True)
    Path("store-receipt.json").write_text(json.dumps(info, indent=2) + "\n", encoding="utf-8")
    return info


def validate_receipt(record: dict, receipt: dict, submission: str, run: str) -> None:
    require(re.fullmatch("[1-9][0-9]*", run) and receipt.get("workflow_run") == run
            and receipt.get("submission_id") == submission and receipt.get("operation") == "certify"
            and not receipt.get("flight_id") and receipt.get("status") in store.COMMIT_SUCCESS_STATES
            and all(receipt.get(k) == record[k] for k in RECEIPT_FIELDS),
            "The certification receipt does not match the reviewed artifact and submission")
    repo = os.environ["GITHUB_REPOSITORY"]
    origin = json.loads(subprocess.check_output(
        ["gh", "api", f"repos/{repo}/actions/runs/{run}"], text=True
    ))
    require(origin.get("path") == PROMOTION and origin.get("event") == "workflow_dispatch"
            and origin.get("head_branch") == "main" and origin.get("conclusion") == "success"
            and origin.get("head_repository", {}).get("full_name") == repo,
            "Certification must come from the approved promotion workflow")


def check_state(api, record: dict, operation: str, flight: str, submission: str, *, polls=1) -> dict:
    path = f"/flights/{flight}" if flight else ""
    endpoint = f"{path}/submissions/{submission}"
    for index in range(polls):
        if index:
            time.sleep(20)
        status = api.request("GET", endpoint + "/status").get("status", "")
        if status == "Published":
            parent = api.request("GET", path)
            published = "lastPublishedFlightSubmission" if flight else "lastPublishedApplicationSubmission"
            row = api.request("GET", endpoint)
            require(pointer(parent, published) == submission and str(row.get("id")) == submission
                    and matches_package(row, flight, record, "Uploaded"),
                    "The published Store package does not match the requested submission")
        result = report(record, operation, flight, submission, status)
        if status in store.COMMIT_WAIT_STATES and index + 1 < polls:
            continue
        require(status in store.COMMIT_SUCCESS_STATES, "Submission failed, is pending commit or has unknown status")
        if operation == "release":
            require(status == "Published" and not flight, "General distribution has not been confirmed")
        return result
    raise ValueError("No Store result available")


def check_advance(row: dict, record: dict, flight: str) -> None:
    """Compare the actual Store bundle versions, including retained packages."""
    key = "flightPackages" if flight else "applicationPackages"
    candidate.bundle_time(record["bundle_version"])
    target = candidate.version_parts(record["bundle_version"])
    for pkg in row.get(key, []) or []:
        if pkg.get("fileStatus") == "PendingDelete":
            continue
        require(pkg.get("fileStatus") == "Uploaded" and pkg.get("version"),
                "Review the existing package status and version in Partner Center")
        require(target > candidate.version_parts(pkg["version"]),
                "The candidate bundle must be newer than every existing Store package")


def submit(api, record: dict, package: Path, operation: str, flight: str, notes: str) -> dict:
    require((operation == "flight" and flight) or (operation == "certify" and not flight),
            "Only an approved flight or held certification can create a submission")
    path = f"/flights/{flight}" if flight else ""
    pending = "pendingFlightSubmission" if flight else "pendingApplicationSubmission"
    parent = api.request("GET", path)
    require(str(parent.get("flightId") or parent.get("id")) == (flight or store.DEFAULT_PORTAL_PRODUCT),
            "Unexpected product or flight")
    require(not pointer(parent, pending), "An existing draft or submission needs review. Nothing was replaced.")
    published = "lastPublishedFlightSubmission" if flight else "lastPublishedApplicationSubmission"
    live = pointer(parent, published)
    if live:
        sid = store.validate_submission_id(live)
        previous = api.request("GET", f"{path}/submissions/{sid}")
        require(str(previous.get("id")) == sid and previous.get("status") == "Published",
                "Unexpected published submission")
        check_advance(previous, record, flight)
    with tempfile.TemporaryDirectory() as tmp:
        upload = Path(tmp) / "upload.zip"
        store.create_upload_zip(package, upload, expected_package_sha256=record["sha256"])
        # A timeout may mean the server accepted a POST. Never retry or
        # take ownership of another pending submission after such a timeout.
        draft = api.request("POST", path + "/submissions", retry_transient=False)
        submission = store.validate_submission_id(str(draft.get("id", "")))
        report(record, operation, flight, submission, draft.get("status", ""))
        require(draft.get("status") == "PendingCommit", "Expected a new pending draft")
        check_advance(draft, record, flight)
        body = update_body(draft, flight, record, notes)
        require(matches_package(body, flight, record, "PendingUpload"), "Review other package formats before submitting")
        endpoint = f"{path}/submissions/{submission}"
        changed = api.request("PUT", endpoint, body)
        require(str(changed.get("id")) == submission and changed.get("targetPublishMode") == body["targetPublishMode"]
                and matches_package(changed, flight, record, "PendingUpload"),
                "The returned submission does not match the expected package or publishing mode")
        if not flight:
            require(set(changed.get("listings", {})) == set(body["listings"]) and all(
                v["baseListing"]["releaseNotes"] == notes for v in changed["listings"].values()
            ), "Store notes were not saved for every listing")
        store.upload_blob(changed.get("fileUploadUrl") or draft.get("fileUploadUrl", ""), upload)
        require(pointer(api.request("GET", path), pending) == submission, "Pending submission changed")
        api.request("POST", endpoint + "/commit", retry_transient=False)
    return check_state(api, record, operation, flight, submission, polls=30)


def promote(operation: str, record: dict, directory: Path, flight: str, submission: str,
            confirmation: str, certification_run: str = "") -> None:
    approval(operation, record["version"], flight, submission, confirmation)
    if operation == "verify":
        return
    require(os.environ.get("GITHUB_REF") == "refs/heads/main", "Only main can perform Store operations")
    if operation == "release":
        subprocess.run([sys.executable, "scripts/check-reactor-readiness.py"], check=True)
        receipt = json.loads(Path("certification/store-receipt.json").read_text(encoding="utf-8"))
        validate_receipt(record, receipt, submission, certification_run)
    tenant, client, secret = store.require_credentials()
    api = store.StoreApi(tenant_id=tenant, client_id=client, client_secret=secret,
                         app_id=store.DEFAULT_PORTAL_PRODUCT)
    if operation in ("status", "release"):
        check_state(api, record, operation, flight, submission)
    else:
        notes = release_content.release_notes(release_content.ROOT, record["version"])
        submit(api, record, directory / record["bundle"], operation, flight, notes)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--operation", choices=OPERATIONS, default="verify")
    args = parser.parse_args()
    record = json.loads(Path("inspection.json").read_text(encoding="utf-8"))
    try:
        promote(args.operation, record, Path("candidate"), os.getenv("FLIGHT_ID", ""),
                os.getenv("SUBMISSION_ID", ""), os.getenv("APPROVAL", ""), os.getenv("CERTIFICATION_RUN", ""))
    finally:
        receipt = Path("store-receipt.json")
        if receipt.is_file() and (summary := os.getenv("GITHUB_STEP_SUMMARY")):
            row = json.loads(receipt.read_text(encoding="utf-8"))
            with open(summary, "a", encoding="utf-8") as handle:
                handle.write(f"### {args.operation} result\n\nStore submission `{row['submission_id']}` "
                             f"reported **{row['status']}**. Only Published confirms distribution "
                             "in the selected channel.\n")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, store.MigrationError) as error:
        sys.exit(str(error))
