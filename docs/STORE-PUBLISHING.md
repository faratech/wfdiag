# Microsoft Store Publishing Setup

## What gets published

The candidate workflow builds, validates and attests unsigned Store artifacts. A manual build and a version tag have the same restricted behavior. Neither one creates a GitHub Release, calls Partner Center or starts WinGet publication.

A separate workflow verifies the reviewed candidate and handles one selected operation. Only a restricted flight can request immediate distribution to its testers. General certification sets the Store publish mode to **Manual**. Check the readiness evidence before releasing the held submission in Partner Center. A Store submission ID, a successful workflow dispatch or a certification pass alone cannot establish availability.

## Required GitHub Secrets

### For Microsoft Store Publishing

| Secret | Description |
|--------|-------------|
| `AZURE_TENANT_ID` | Your Azure AD tenant ID |
| `AZURE_CLIENT_ID` | Azure AD application (client) ID |
| `AZURE_CLIENT_SECRET` | Azure AD application client secret |


### Deployment protection

A held submission runs on the exact `main` branch in `store-certification`. The operator chooses the version, the attested candidate and the `certify` operation. The repository does not require a second GitHub review for that operation or for general status checks. Leave the required-reviewer list empty on this environment for unattended submission. Microsoft still performs certification and holds distribution for a separate release decision.

Configure required reviewers on `store-flight` and `public-release` before using them. All environments must permit only `main`. Restrict credentials to the environments that use them. Avoid repository-level fallback copies.

| Environment | Approved use |
| --- | --- |
| `store-flight` | Restricted flight and its status |
| `store-certification` | Held general certification, general status and read-only submission inspection |
| `public-release` | Publication checks, release announcement, listing operations, draft migration and explicit submission cancellation. Only the announcement uses the optional `WINGET_TOKEN`. |

Run `python3 scripts/check_store_environment.py` with the GitHub CLI to inspect all three. The reusable check reads [environment rules](https://docs.github.com/en/rest/deployments/environments#get-an-environment) and [deployment branch policies](https://docs.github.com/en/rest/deployments/branch-policies#list-deployment-branch-policies) before a job requests its environment. Missing environments, invalid branch rules, tag permissions and API failures stop the live job. Missing reviewers also stop operations in the two reviewed environments. The check cannot inspect secrets or choose reviewers.

The build, offline rehearsal and `verify` operation do not require production access. Release and announcement jobs use the same protected environment and may each require approval.

## Setting Up Microsoft Store API Access

### Step 1: Associate Azure AD with Partner Center

1. Go to [Partner Center](https://partner.microsoft.com/dashboard)
2. Navigate to **Settings** (gear icon) → **Account settings** → **User management**
3. Click **Azure AD applications** tab
4. Click **Create new application** or **Add existing Azure AD application**

### Step 2: Create an Azure AD Application

If you don't have an existing Azure AD app:

1. Go to [Azure Portal](https://portal.azure.com)
2. Navigate to **Azure Active Directory** → **App registrations**
3. Click **New registration**
4. Enter a name (e.g., "WindowsForum Diagnostics CI")
5. For **Supported account types**, select "Accounts in this organizational directory only"
6. Click **Register**

### Step 3: Generate Client Secret

1. In your app registration, go to **Certificates & secrets**
2. Click **New client secret**
3. Add a description and set expiration
4. Copy the **Value** immediately (it won't be shown again)
5. Save this as `AZURE_CLIENT_SECRET` in GitHub Secrets

### Step 4: Get Required IDs

From your Azure AD app registration:
- **Application (client) ID** → `AZURE_CLIENT_ID`
- **Directory (tenant) ID** → `AZURE_TENANT_ID`

### Step 5: Assign Role in Partner Center

1. Go to Partner Center → **Settings** → **User management** → **Azure AD applications**
2. Find your application and click on it
3. Assign the **Manager** role

### Step 6: Get Store Product ID

1. In Partner Center, go to your app
2. The Product ID is in the URL: `https://partner.microsoft.com/dashboard/products/{PRODUCT_ID}`
3. Or find it under **App overview** → **Product identity**

## Build-only rehearsal

1. Run `build-and-publish-store.yml` on the reviewed source. Omitting the version uses `version.json`. A supplied version or tag must match. Record the workflow run ID, full commit and bundle SHA-256 from the build summary. Wait for the attestation job to finish.
2. Run `test-store-publish.yml` with `run_id`, `source_commit` and `bundle_sha256` from that build. GitHub supplies the artifact and attestation. The package inspection and ZIP generation need no Store connection. The rehearsal has no submission step.
3. Compare both archives with the reviewed candidate. The scripts check the version, bundle and nested identities, unsigned payloads, executable architectures, runtime dependency and contents. The downloads use the exact executables extracted from the bundle.
4. Follow the [clean-machine protocol](validation/clean-machine-protocol.md). The [direct packaging rehearsal](../scripts/README.md#direct-packages) builds separate self-contained packages.

```bash
gh workflow run build-and-publish-store.yml --ref main
```

For fully offline inspection of an already downloaded candidate, put only the unsigned bundle in `candidate/`. Set `VERSION`, `SOURCE_COMMIT`, `BUILD_RUN` and `BUNDLE_SHA256` to the reviewed values.

```bash
python3 scripts/store_candidate.py candidate --version "$VERSION" --commit "$SOURCE_COMMIT" \
  --run-id "$BUILD_RUN" --sha256 "$BUNDLE_SHA256" --record inspection.json --downloads downloads
```

An offline inspection checks structure and bytes. The hosted workflows also check the build run and [GitHub attestation](https://cli.github.com/manual/gh_attestation_verify) against the selected workflow and source digest.

### Application version and bundle version

The application packages use the version in `version.json` with a fourth component of zero. For example, 2.6.3 ships x64 and ARM64 packages at `2.6.3.0`. The outer Store bundle uses [MakeAppx date-based numbering](https://learn.microsoft.com/en-us/windows/msix/package/create-app-package-with-makeappx-tool). The published 2.6.2 bundle was `2026.1205.313.0`. A lower outer version could disrupt upgrades. Inspection records both versions. The submitter compares the new bundle number with the published packages before requesting a draft, and checks the new draft again before changing it.

When an existing version tag needs a new outer bundle, use the reviewed packages from its preflight record.

```bash
gh workflow run build-and-publish-store.yml --ref main -f version=2.6.3 -f repackage=true
```

This manual build requires the original attestation, unchanged application sources and the matching record under `docs/validation`. Both MSIX files and both executables must retain their SHA-256 hashes. The job writes and attests a new unsigned bundle. Use the new `run_id`, packaging `commit` and bundle `sha256` for rehearsal and certification. The `application_commit` field identifies the original tagged application. The tag stays in place. Keep the earlier preflight record for the original application evidence.

## Reviewed promotion

Run `publish-existing-to-store.yml` from `main`. Supply the version, run ID, source commit and SHA-256 for the same successful build. Use a fresh candidate if the program or package inputs change. Enter the selected operation and version, separated by a space, to approve a write. For example, `flight 2.6.3` is limited to the flight operation. The result and ID are recorded directly in the workflow summary and the `store-receipt` artifact.

| Operation | Additional inputs | Effect |
| --- | --- | --- |
| `verify` (default) | None | Checks origin, hash and contents without Store access. |
| `flight` | Existing restricted flight UUID and approval | Sends only to the chosen [Store package flight](https://learn.microsoft.com/en-us/windows/apps/publish/package-flights). Verify the audience in Partner Center first. |
| `certify` | Approval | Submits the candidate and [reviewed notes](STORE_RELEASE_NOTES.md) for general certification. Holds distribution for manual release. |
| `status` | Submission ID and, for a flight, its UUID | Reads Partner Center status. No new draft is created. |
| `release` | Published general submission ID, successful `certify` workflow run ID in `certification_run` and approval | Verifies the receipt, readiness, exact published product and package. Creates the public GitHub release and optionally updates WinGet. |

Use the [app submission API](https://learn.microsoft.com/en-us/windows/uwp/monetize/manage-app-submissions) and [flight API](https://learn.microsoft.com/en-us/windows/uwp/monetize/manage-flight-submissions) status names when recording evidence. A run can finish after Partner Center accepts the commit while certification is still processing. Check the exact submission again using `status`. If the response is ambiguous or a draft is pending, inspect it in Partner Center before retrying. The promotion workflow never deletes a pending draft.

Before broad distribution, complete all device, accessibility, package and certification evidence, including the separate direct-install checks. Run `python scripts/check-reactor-readiness.py` and resolve every blocker. Manually release the held general submission in Partner Center only after approval. Confirm publication before using `release`. A pre-existing tag must point at the reviewed application commit. A distinct packaging revision is accepted only with unchanged application inputs and the approved package hashes. Avoid a new build between certification and announcement.

A source prerelease may list an existing tag while certification is pending. It includes release notes and links to the reviewed evidence. Stable updates continue to use the previous release. After the normal publication checks, the announcement job can promote the same entry if its tag, target commit and final `<!-- wfdiag-source-prerelease APPLICATION_COMMIT BUNDLE_SHA256 -->` marker match the approved candidate. It verifies each uploaded asset digest before changing the release status. A mismatched or unrelated entry stops the job.

Screenshot changes, release-note maintenance and the exceptional migration procedure have separate live confirmations. Do not run them as release rehearsals.

## Build Artifacts

The workflow produces:

| Artifact | Description |
|----------|-------------|
| `exe-x64` | x64 Windows executable |
| `exe-arm64` | ARM64 Windows executable |
| `msixbundle-unsigned` | Unsigned MSIX bundle |
| `candidate-record` | Commit, workflow run, version, bundle digest and per-architecture package and executable digests |

The unsigned bundle is the expected GitHub artifact and Store upload. The Microsoft-signed package is distributed by the Store and is not downloaded back into the workflow.

## MSIX Package Contents

Each architecture package contains `wfdiag.exe`, the Store logos and the
rendered `AppxManifest.xml`. The manifest declares the shared Windows App Runtime
and the approved capabilities, including `systemAIModels` and `runFullTrust`.
The Store validator rejects app-local DLLs, validation builds and the embedded
self-contained runtime manifest. Microsoft signs the delivered package.

## Attestations

GitHub attests the unsigned MSIX bundle and each executable. With the same source digest and bundle used in the rehearsal, check the origin locally.

```bash
gh attestation verify "WindowsForum_Diagnostics_${VERSION}.msixbundle" \
  --repo faratech/wfdiag --source-digest "$SOURCE_COMMIT" \
  --signer-workflow github.com/faratech/wfdiag/.github/workflows/build-and-publish-store.yml
```

## Troubleshooting

### ARM64 Build Fails
The GitHub-hosted Windows runners include ARM64 build tools. If builds fail:
1. Check that `aarch64-pc-windows-msvc` target is installed
2. Verify Visual Studio ARM64 components are available

### Store Submission Fails
1. Verify all Azure AD secrets are correct
2. Check that the app already exists in Partner Center (the API only updates existing apps)
3. Ensure the Azure AD app has the Manager role in Partner Center

## Local Development

Use a native Windows checkout with the Windows SDK. The shared probe builds,
packages and checks the x64 and ARM64 candidates locally without installation,
registration or submission.

```powershell
python scripts/build-reactor-msix-probe.py --output validation-reports/store-probe
```

## References

- [Microsoft Store Dev CLI with GitHub Actions](https://learn.microsoft.com/en-us/windows/apps/publish/msstore-dev-cli/github-actions)
- [store-submission GitHub Action](https://github.com/microsoft/store-submission)
- [GitHub Artifact Attestations](https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations)
