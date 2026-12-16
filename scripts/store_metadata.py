"""Separate, explicitly approved Store metadata maintenance from app delivery."""

from __future__ import annotations

import argparse
import copy
import os
from pathlib import Path
import re
import sys
import xml.etree.ElementTree as ET
import zipfile

if __package__:
    from . import migrate_store_draft as store
    from .store_candidate import BUNDLE_MANIFEST, PRODUCT, bundle_time, probe, require
    from .store_promotion import matches_package, pointer
else:
    import migrate_store_draft as store
    from store_candidate import BUNDLE_MANIFEST, PRODUCT, bundle_time, probe, require
    from store_promotion import matches_package, pointer


def release_bundle_version(directory: Path, version: str) -> str:
    """Read the actual public bundle. Inspection records stay out of release downloads."""
    require(re.fullmatch(r"\d+\.\d+\.\d+", version), "Invalid release version")
    with zipfile.ZipFile(directory / f"{PRODUCT}_{version}.msixbundle") as archive:
        require(archive.namelist().count(BUNDLE_MANIFEST) == 1, "Missing or ambiguous bundle manifest")
        root = ET.fromstring(archive.read(BUNDLE_MANIFEST))
        identity = root.find("./{*}Identity")
        require(identity is not None and identity.get("Name") == probe.STORE_IDENTITY_NAME
                and identity.get("Publisher") == probe.STORE_PUBLISHER, "Unexpected release identity")
        rows = root.findall("./{*}Packages/{*}Package")
        require(len(rows) == len(probe.TARGETS)
                and {row.get("Architecture") for row in rows} == set(probe.TARGETS)
                and all(row.get("Type") == "application" and row.get("Version") == version + ".0"
                        and row.get("FileName") == f"{PRODUCT}_{version}_{row.get('Architecture')}.msix"
                        and archive.namelist().count(row.get("FileName")) == 1 for row in rows),
                "Unexpected packaged application versions or architectures")
        outer = identity.get("Version", "")
        bundle_time(outer)
        return outer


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
        outer = release_bundle_version(Path("candidate"), args.check_version)
        verified = published(api, args.check_version, outer)
        with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as out:
            out.write(f"published={str(verified).lower()}\n")
            if verified:
                out.write(f"store_version={outer}\n")
        if not verified:
            print("The current publication does not match the release. No change made.")
    else:
        update_notes(api, os.environ["NOTES_INPUT"].strip())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, store.MigrationError, KeyError, zipfile.BadZipFile, ET.ParseError) as error:
        sys.exit(str(error))
