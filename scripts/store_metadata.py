"""Separate, explicitly approved Store metadata maintenance from app delivery."""

from __future__ import annotations

import argparse
import copy
import json
import os
from pathlib import Path
import re
import sys

if __package__:
    from . import migrate_store_draft as store
    from .store_candidate import PRODUCT, bundle_time, require
    from .store_promotion import matches_package, pointer
else:
    import migrate_store_draft as store
    from store_candidate import PRODUCT, bundle_time, require
    from store_promotion import matches_package, pointer


def published(api, version: str, bundle_version: str) -> bool:
    bundle_time(bundle_version)
    require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version), "Invalid release version")
    app = api.get_app()
    require(app.get("id") == store.DEFAULT_PORTAL_PRODUCT, "Unexpected Store app")
    sid = pointer(app, "lastPublishedApplicationSubmission")
    if not sid:
        return False
    row = api.get_submission(store.validate_submission_id(sid))
    target = {"version": version, "bundle_version": bundle_version, "bundle": f"{PRODUCT}_{version}.msixbundle"}
    return (row.get("status") == "Published" and str(row.get("id")) == sid
            and matches_package(row, "", target, "Uploaded"))


def update_notes(api, notes: str) -> None:
    require(notes.strip() and len(notes.encode("utf-16-le")) <= 3000, "Check release note length")
    app = api.get_app()
    key = "pendingApplicationSubmission"
    require(app.get("id") == store.DEFAULT_PORTAL_PRODUCT and not pointer(app, key),
            "Unexpected Store app or existing pending submission")
    draft = api.request("POST", "/submissions", retry_transient=False)
    sid = store.validate_submission_id(str(draft.get("id", "")))
    require(draft.get("status") == "PendingCommit" and draft.get("listings"),
            "Expected a fresh draft with listings")
    packages = store.package_summary(draft)
    require(packages and all(row.get("fileStatus") == "Uploaded" for row in packages),
            "A metadata update cannot add or delete packages")
    payload = {k: copy.deepcopy(v) for k, v in draft.items() if k not in store.SERVER_OWNED_TOP_LEVEL_FIELDS}
    for listing in payload["listings"].values():
        listing["baseListing"]["releaseNotes"] = notes
    updated = api.update_submission(sid, payload)
    require(str(updated.get("id")) == sid and store.package_summary(updated) == packages
            and set(updated.get("listings", {})) == set(payload["listings"])
            and all(row["baseListing"]["releaseNotes"] == notes for row in updated["listings"].values())
            and pointer(api.get_app(), key) == sid, "Store metadata changed. Review the draft.")
    api.commit_submission(sid)
    result = store.poll_commit(api, sid, poll_minutes=10, poll_seconds=20)
    print(f"Store submission {sid} reported {result}.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-version")
    args = parser.parse_args()
    tenant, client, secret = store.require_credentials()
    api = store.StoreApi(tenant_id=tenant, client_id=client, client_secret=secret,
                         app_id=store.DEFAULT_PORTAL_PRODUCT)
    if args.check_version:
        inspected = json.loads(Path("inspection.json").read_text(encoding="utf-8"))
        require(inspected["version"] == args.check_version
                and inspected["bundle"] == f"{PRODUCT}_{args.check_version}.msixbundle",
                "Release inspection does not match the requested application")
        verified = published(api, args.check_version, inspected["bundle_version"])
        with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as out:
            out.write(f"published={str(verified).lower()}\n")
            if verified:
                out.write(f"store_version={inspected['bundle_version']}\n")
        if not verified:
            print("The current publication does not match the release. No change made.")
    else:
        update_notes(api, os.environ["NOTES_INPUT"].strip())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, store.MigrationError, KeyError) as error:
        sys.exit(str(error))
