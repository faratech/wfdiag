"""Check existing release environment rules without creating a deployment."""

import argparse
import json
import os
import re
import subprocess
import sys

ENVIRONMENTS = ("store-flight", "store-certification", "public-release")


def github_get(path):
    """Use only the workflow's Actions read permission. Never read secrets."""
    try:
        result = subprocess.run(
            ["gh", "api", "--method", "GET", path],
            check=True, capture_output=True, text=True, timeout=30,
        )
        payload = json.loads(result.stdout)
    except (OSError, subprocess.SubprocessError, ValueError) as exc:
        raise ValueError("Environment missing or inaccessible. Check its name and Actions read access.") from exc
    if not isinstance(payload, dict):
        raise ValueError("Unexpected GitHub response.")
    return payload


def reviewer_present(rule):
    if not isinstance(rule, dict) or rule.get("type") != "required_reviewers":
        return False
    entries = rule.get("reviewers")
    if not isinstance(entries, list):
        return False
    for row in entries:
        if not isinstance(row, dict) or row.get("type") not in ("User", "Team"):
            continue
        person = row.get("reviewer")
        if isinstance(person, dict) and type(person.get("id")) is int and person["id"] > 0:
            return True
    return False


def check(repository, name, read=github_get):
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*/[A-Za-z0-9][A-Za-z0-9._-]*", repository):
        raise ValueError("Expected a GitHub repository owner and name.")
    if name not in ENVIRONMENTS:
        raise ValueError("Unknown Store environment.")
    path = f"repos/{repository}/environments/{name}"
    metadata = read(path)
    if metadata.get("name") != name:
        raise ValueError("GitHub returned the wrong environment.")
    rules = metadata.get("protection_rules")
    if not isinstance(rules, list):
        raise ValueError("GitHub did not report environment protection rules.")
    has_review = any(map(reviewer_present, rules))
    # Certification uses a deliberate dispatch and Partner Center's manual
    # publication hold. Only distribution and destructive operations require
    # a second GitHub reviewer. All jobs still need the exact main policy.
    if name != "store-certification" and not has_review:
        raise ValueError("Configure a required reviewer or team.")
    policy = metadata.get("deployment_branch_policy")
    if (not isinstance(policy, dict)
            or policy.get("custom_branch_policies") is not True
            or policy.get("protected_branches") is not False):
        raise ValueError("Select the main branch explicitly in deployment rules.")
    policies = read(path + "/deployment-branch-policies?per_page=100")
    patterns = policies.get("branch_policies")
    if (type(policies.get("total_count")) is not int or policies["total_count"] != 1
            or not isinstance(patterns, list) or len(patterns) != 1
            or not isinstance(patterns[0], dict)
            or patterns[0].get("type") != "branch" or patterns[0].get("name") != "main"):
        raise ValueError("The only deployment policy must be the exact main branch, without tag rules.")
    return has_review


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repository", default=os.environ.get("GITHUB_REPOSITORY", "faratech/wfdiag"))
    parser.add_argument("--environment", choices=ENVIRONMENTS, help="Check one environment. Defaults to all three.")
    options = parser.parse_args()
    failed = False
    for name in (options.environment,) if options.environment else ENVIRONMENTS:
        try:
            has_review = check(options.repository, name)
        except ValueError as exc:
            print(f"{name} blocked. {exc}", file=sys.stderr)
            failed = True
        else:
            review = "required reviewers" if has_review else "no additional GitHub review"
            print(f"{name} permits only the main branch with {review}.")
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
