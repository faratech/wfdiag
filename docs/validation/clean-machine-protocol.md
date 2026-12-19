# Windows release acceptance

Use fresh Windows 11 snapshots on **native x64 and ARM64**. Keep the Store,
MSI, NSIS and portable runs separate. A developer build, a compiler check or
an unsigned ZIP cannot establish installation, hardware or certification results.

## Reviewed 2.6.3 candidate

For Store certification use the [date-versioned bundle record](2.6.3-487b6d2-bundle.json) from [build 49697704980](https://github.com/faratech/wfdiag/actions/runs/49697704980). It supersedes the original outer bundle for Store delivery and retains both original MSIX files byte for byte. Use the packaging commit in this record for workflow verification. The application tag and its desktop evidence remain unchanged. [Partner Center submission](https://github.com/faratech/wfdiag/actions/runs/49699272415) succeeded without a separate GitHub review. The first [status check](https://github.com/faratech/wfdiag/actions/runs/49700225434) reported `PreProcessing`. Check this existing submission before requesting another build or upload.

Use the [candidate record](2.6.3-6ab5640-preflight.json) for [6ab5640](https://github.com/faratech/wfdiag/commit/6ab5640df2838abd4bf770270662a5edcc56ff06). The [unsigned Store build](https://github.com/faratech/wfdiag/actions/runs/49688855986), [non-publishing rehearsal](https://github.com/faratech/wfdiag/actions/runs/49689708548), [direct packages](https://github.com/faratech/wfdiag/actions/runs/49688862544) and [hosted desktop checks](https://github.com/faratech/wfdiag/actions/runs/49688728155) refer to this application revision. The signed installation hashes remain unrecorded until physical testing. Capture them separately.

**Signed Store validation remains open.** The [GitHub release](https://github.com/faratech/wfdiag/releases/tag/v2.6.3) contains two framework-dependent ZIP files and the unsigned Store submission bundle. The hosted tests used simulated AI providers and skipped both live-account checks. Complete the physical and Store checks below, including signed upgrade and removal, before recording device acceptance. Track the original image-health, timing and History fixes in [#640](https://github.com/faratech/wfdiag/issues/640), [#641](https://github.com/faratech/wfdiag/issues/641) and [#642](https://github.com/faratech/wfdiag/issues/642).

### Earlier evidence

Use the candidate run's `candidate-record` and the workflow results for the exact
commit under review. Preserve the version, build mode, per-architecture executable
and package hashes, bundle digest, run links and any skipped checks. Keep
the signed installation results separate. The following earlier runs are historical.

The [earlier 2.6.3 preflight record](2.6.3-preflight.json) identifies the local and
hosted binaries, development results and unsigned package hashes.
[Hosted validation](https://github.com/faratech/wfdiag/actions/runs/49217867488)
passed the seven requested checks on each architecture. It used a loopback
AI provider and explicitly skipped chat and report with a configured live account.
[Visual fixture capture](https://github.com/faratech/wfdiag/actions/runs/49217746116)
and [direct packaging](https://github.com/faratech/wfdiag/actions/runs/49214137849)
used separate builds. Capture fresh hashes for every signed artifact.

## Before collecting evidence

1. Record the application commit, version, package and binary SHA-256, signing
   status, Windows build, machine alias, architecture and date. Use a dedicated
   account and synthetic or non-sensitive scan and chat data. Review evidence
   before sharing. Never include credentials, private scan records or account details.
2. Run `python scripts/check-external-gates.py --skip-network`. A ready
   preflight confirms that the inputs exist. Continue with the actual tests below.
3. Confirm `Get-AppxPackage *WindowsForumDiagnostics*` returns no package on the
   clean snapshot. Start a separate upgrade snapshot with the previous release.
4. Use [build-only packaging](../STORE-PUBLISHING.md#build-only-rehearsal) to
   prepare a candidate. An authorized [limited Store flight](https://learn.microsoft.com/en-us/windows/apps/publish/package-flights)
   can supply the signed candidate for testers. Keep flight and general certification
   records separate. Resolve all certification notes before a general release.

## 1. Store installation and certification

Track [#519](https://github.com/faratech/wfdiag/issues/519) and
`cutover.store_packaging_validation`.

| Test | Acceptance |
| --- | --- |
| Clean install | The signed package installs with its framework dependency and no unexpected prompts. |
| Identity | Name, publisher, family, version, architecture, registered application ID, executable and Store signature agree with the candidate. |
| Capabilities | The installed manifest matches the canonical capability set, including `runFullTrust` and `systemAIModels`. |
| Runtime | Loaded XAML belongs to a registered Windows App Runtime satisfying the pinned dependency. Check Application Error and Windows Error Reporting for crashes. |
| Live flows | Live system details, chat, report generation, regeneration and repair review pass on the same binary. |
| Upgrade | Upgrade from 2.6.2 with synthetic encrypted scans, labels, tags and disabled connection tests, web searches and automatic fixes. In 2.6.3 choose an upgraded scan as known good, add a local note to a new case and relaunch. Confirm that data remains accessible, permissions stay off and an unreadable test record leaves the others usable. Check that no new scan, repair or probe starts without authorization. Compare startup and scan durations on the same machine before and after upgrade. |
| Removal | Removal succeeds and credential retention follows the documented policy. |
| Certification | Record the submission, package hashes, result, date and any outstanding notes. |

Use Windows PowerShell in the test profile. Configure a tool-capable provider
approved for the test data. Turn off startup scanning, automatic fixes and
close-to-tray. Exit any existing WFDiag instance first. These suites start
real scans and submit prompts to the configured provider. The repair test
only opens the System File Checker review and cancels it.

```powershell
Get-AppxPackage 32827MikeFara.WindowsForumDiagnostics |
    Select-Object Name, Publisher, PackageFamilyName, PackageFullName, Version, Architecture, SignatureKind
Get-AppxPackage Microsoft.WindowsAppRuntime* | Select-Object PackageFullName, Version
.\scripts\validate-reactor.ps1 -Store
```

Archive `validation-reports/<stamp>/summary.json` and the suite reports.
For a focused retest pass `-Store` to `test-reactor-live-system.ps1`,
`test-reactor-chat.ps1`, `test-reactor-report.ps1` or
`test-reactor-remediation.ps1`. The registered app must match the version in
`version.json` with a fourth component of zero. Record and investigate any
difference in the delivered version. Never relabel a package or use a validation
binary to work around the check.

## 2. Direct distribution

Track [#521](https://github.com/faratech/wfdiag/issues/521) and
`cutover.direct_distribution_validation`. Use the signed outputs from
[direct packaging](../../scripts/README.md#direct-packages). Match each file
to its manifest, verify the signatures, and start each case on a fresh snapshot.

| Test | Acceptance |
| --- | --- |
| MSI | Install, launch, repair with `msiexec /fv` and uninstall. Check the Start menu entry and removal. |
| NSIS | Install as a standard user, launch, check registration and uninstall. Unrelated user files survive. |
| Portable | Extract to writable directories including one with spaces. Launch without a shared runtime dependency. Trace application writes and confirm none outside the approved roots. |
| Runtime | Confirm the direct package uses its own runtime. Compare loaded modules against the shipped files and reject mixed deployment modes. |
| Updates | Direct releases offer the GitHub update when eligible. Store installs suppress in-app updates. |

The portable archive currently uses the application's normal per-user data
locations. Record the actual settings, scan history and log destinations.
Keep the gate open if the observed writes exceed the portable policy.

## 3. On-device AI

Track [#520](https://github.com/faratech/wfdiag/issues/520),
`cutover.aion_store_validation` and `on_device_ai_and_package_identity`.

Run each step separately on a native **x64** and a native **ARM64** Copilot+ PC.
Keep a redacted record per device. Developer preview, GPU-only, hosted and
simulated runs belong in separate records.

1. Open the signed Store candidate. From this checkout in Windows PowerShell
   run `.\scripts\check-windows-ai-device.ps1`. Keep its JSON with the candidate
   commit and test date. The script checks the registered package, Store signature,
   architecture, executable SHA-256, installed capabilities and loaded XAML runtime.
   Verify the accelerator model and driver against the device. An inventory alone
   cannot prove that inference ran on the NPU.
2. Open **Settings → Providers → Windows AI (on device)**. Check that opening
   the page causes no provisioning. Review **Prepare on-device AI**, decline it,
   then repeat with an approved download. Test cancellation during loading and
   retry. Confirm the previous provider choice survived. If Windows manages
   components in the background, record that separately.
3. Explicitly select Windows AI and save. Turn off web grounding, cloud
   fallback, automatic safe fixes and assistant-run safe fixes. After provisioning,
   disconnect networking. Use fresh synthetic data. Never include prompts,
   raw outputs, credentials or personal identifiers in the evidence file.
4. Test chat, scan report, per-task analysis, issue prioritization and fix
   plan independently. Force fresh output and use a new test session. Record
   the visible model label, provider, any change of provider and whether the
   result was cached. Require streamed and final text for chat and report,
   nonempty final output for all five and no executed actions. Verify cold
   launch, warm reuse, cancellation during generation, reset and long input.
   Check that the question and highest-priority findings survive trimming.
5. On disposable test configurations, verify missing identity, missing
   components, unsupported hardware, disabled Windows AI, a policy block and
   a moderation refusal. Record recovery guidance and provider selection.
   A refusal must stop the request without forwarding it. Check network
   activity independently. Test Auto separately and record the actual provider.
6. After a Windows model update, repeat the checks. Confirm changed identity
   and fresh reports and interpretations. An on-device answer with no
   reported model supports only a generic Windows AI observation.

### Recording the signed-device run

Use the following commands with the app still running. Write the template
once per test in a new evidence directory and fill it from the observations.
Use `phi_silica` for the Windows AI provider and preference, `unidentified`
when Windows supplies no model name, and JSON booleans for test outcomes.
The model field is the reported name and revision as displayed. Preserve
the original evidence for independent review.

```powershell
.\scripts\check-windows-ai-device.ps1 -Template | Set-Content -Encoding UTF8 .\observations.json
# After recording the actual observations
.\scripts\check-windows-ai-device.ps1 -ObservationPath .\observations.json
# Only when claiming Aion
.\scripts\check-windows-ai-device.ps1 -ObservationPath .\observations.json -RequireAion
```

This read-only check tests consistency with the installed binary. It cannot
authenticate manually entered answers, verify network isolation, or establish
a hardware pass on its own. Attach the reviewed results and remaining
negative-case evidence to [#520](https://github.com/faratech/wfdiag/issues/520).
Keep the [standalone preview tests](../AION_PREVIEW_SETUP.md) separate, with
Microsoft's sample as a control on supported Snapdragon, Intel or AMD systems.

## 2.6.3 troubleshooting additions

Retain device sign-off separately for the following features. Keep other release criteria in place. Use a dedicated test account. Do not publish raw logs, process names, timer paths or hardware identifiers.

| Issue | Test on native x64 and ARM64 | Required evidence |
| --- | --- | --- |
| [#578](https://github.com/faratech/wfdiag/issues/578) | Start both recorder modes, minimize and restore. Use the tray to mark, stop and discard. Try pause, close-to-tray, lock, disconnect, sleep beyond expiry, Explorer restart and exit. | The exception is opt-in for one recording. Tray state matches sampling. Pauses produce gaps. Expiry, lost controls and exit do not leave background capture running. |
| [#582](https://github.com/faratech/wfdiag/issues/582) | With the signed, prepared app offline on eligible Copilot+ devices, run **Test Windows AI locally** twice and cancel another attempt. Check a missing model and the identity-free build. | Fresh response, reported model or explicit unknown, first-text and total time, no change of provider, no provisioning and no network fallback. Continue the full [#520](https://github.com/faratech/wfdiag/issues/520) procedure separately. |
| [#583](https://github.com/faratech/wfdiag/issues/583) | Compare a normal sleep, an unexpected wake, a reboot and unreadable or partial logs with Windows Event Viewer. Check Modern Standby when supported. | No interval across a restart, no invented wake source, correct elapsed time and timeline link. No settings or scheduled tasks changed. |
| [#588](https://github.com/faratech/wfdiag/issues/588) | Use a controlled network on native x64 and ARM64. Start local capture with general connectivity both on and off. Mark adapter disconnects, roaming, router loss, upstream interruption and DNS failure. Separately approve repeated probes. Test pause, minimize, lock, sleep, cancellation, a second capture and exit. | Record relative times and counts only. Confirm no outbound probes in local mode, a new approval for each active run, only the disclosed gateway, two TCP destinations and DNS lookup, at most 12 rounds in 120 seconds, no new requests after stop, explicit gaps and no false diagnosis when a router ignores pings. Confirm no capture data in History or exports. |

For offline UI checks, try a remembered time on both sides of midnight and a clock change. Compare saved storage categories, including an incomplete reading. Mark an unchanged symptom after recheck, then preview a reply and compare its contents with the expected public changes. Check keyboard access, screen-reader labels and compact layout. The automated desktop suite never copies the post or runs a repair. It selects the candidate's own process, reviews an inert checklist, runs its local checks only, verifies one-scan privacy, and cancels then confirms deletion of its own temporary session. The session test requires an isolated validation History directory and never operates on the shipping store. It exercises the dropout controls with external tests declined. That result cannot replace the controlled-network checks in #588.

### Scan and History checks before 2.6.3 sign-off

Use the same clean test PC and the same permissions for each 2.6.2 comparison. Use separate evidence rows for each architecture and privilege level. Report elapsed times and outcome counts without command output, paths, account names or identifiers.

| Open evidence | Required exercise | Acceptance |
| --- | --- | --- |
| [#641](https://github.com/faratech/wfdiag/issues/641) | Run Quick and Full as a standard user and administrator on x64 and ARM64 before and after upgrade. Keep connection tests off. Measure queue wait separately from run time in a paired validation build. | Account for every requested check exactly once. Confirm the skipped administrator and network checks. An advancing DISM meter may continue past five minutes. A stall or timeout never counts as healthy. Check Stop near completion, then retry only the missing measurements. Retain the initial results and the final outcome. |
| [#646](https://github.com/faratech/wfdiag/issues/646) | At 780 × 720 and 1360 × 950, use keyboard only and Narrator. Repeat with large text, high contrast, reduced motion, 150% and 200% display scaling. Exercise the Wi-Fi refusal, long check, timeout, retry, offline explanation, AI destination, sharing preview and History warning. | The focused control stays visible and usable when the clock updates. Narrator can read elapsed time on demand without announcing each tick. Cancel wins on Escape and on the default History confirmation. Check for clipped controls, lost focus, missing names and unexpected network activity. Record each result separately. |
| [#519](https://github.com/faratech/wfdiag/issues/519) | Use disposable scans in two Windows profiles. In the second profile place a copy of a scan encrypted under the first beside its own working record. Check an unreadable-only store too. Restore a saved file under its original profile and verify again. | The second account cannot see the first account's details. Counts match, usable rows survive, the known-good reference remains recoverable and labels, notes, tags and file hashes are unchanged. Check that cancelling verification preserves the previous list. Confirm Clear history discloses both counts and defaults to Cancel. |

Keep the signed installation and the paired validation build distinct. The latter has test-only timing and simulation support. Record each executable hash and the signed package identity separately.

### Device checks from the 2026-12-18 audit

The fixes are covered by automated tests and by the x64 and ARM64 validation workflow. Each row below needs hardware or a Windows state that those runs do not have. Report outcomes and counts only, without program names, paths or identifiers.

| Open evidence | Required exercise | Acceptance |
| --- | --- | --- |
| [#656](https://github.com/faratech/wfdiag/issues/656) | On an eligible Copilot+ device with the signed, prepared app and the provider set to Auto, start a Windows AI report and send a chat message while it is generating. Repeat during issue prioritization. Cancel one waiting message. Open Settings during a generation. | The message waits and Windows AI then answers it. No busy error, no change of provider and no cloud consent prompt. The cancelled message ends at once. In Settings the Windows AI status reads busy without delay. |
| [#661](https://github.com/faratech/wfdiag/issues/661) | Use a PC whose System log holds a Display event 4101 from the last seven days, and a PC with an application crash in the same period whose Windows Error Reporting event 1001 shows unnamed `Data` fields in Event Viewer's XML view. Run **Games or graphics** and **Crashes or freezing**, then compare with Event Viewer. | Each display recovery has its own timeline entry and the guide shows one Display timeout line. Each crash report names the same program as its Application Error record. The error count covers Critical and Error records only. No report file path appears in the scan, History or an export. |
| [#653](https://github.com/faratech/wfdiag/issues/653) | Use a PC with a disk that Windows reports as failing or predicting failure. Run the disk health check. Repeat where the Storage management namespace is unavailable, if such a PC exists. | A predicted failure is Critical and says to back up. An error, lost or unreachable disk is Critical. A healthy disk produces no finding. |
| [#659](https://github.com/faratech/wfdiag/issues/659) | Run a repair that needs a restart and close the app. As an administrator, set the clock several hours ahead and reopen the app. Restore the clock, then restart Windows. Separately, repeat the repair, shut down with Fast Startup on and power on again. | No restart offer after the clock change, and a restart check cannot be forced. The offer appears after the real restart and its recheck records a result. After the Fast Startup shutdown no restart offer appears. Record the boot type Event Viewer shows for that start. |

### Device checks from the 2026-12-19 audit

The fixes and speed-ups are covered by automated tests, by the x64 and ARM64 validation workflow and by runs on one standard-user Windows 11 PC with an SSD. Each row below needs hardware, an account or a Windows state that those runs do not have. Report outcomes, counts and times only, without program names, paths or identifiers.

| Open evidence | Required exercise | Acceptance |
| --- | --- | --- |
| [#698](https://github.com/faratech/wfdiag/issues/698) | On a PC where Group Policy turns one Windows Firewall profile off and no other firewall is registered, run a Quick scan. Then, with the app running as administrator, apply the issue's fix **Turn on Windows Firewall**. Repeat the scan with a third-party firewall enabled. | With policy alone, the firewall issue is detected and names that profile, and the safe fix's follow-up check reports it as still detected. With a third-party firewall enabled, no finding. |
| [#678](https://github.com/faratech/wfdiag/issues/678) | Save a History label, then at once (a) sign out of Windows, (b) choose **Exit** in the notification area, (c) choose **Restart as administrator** and enter an administrator's credentials. Reopen the app after each. Repeat (c) from an administrator account. | The label is present every time. History belongs to each Windows account, so for (c) from a standard account, close the elevated copy and reopen the app normally to check it; from an administrator account the elevated copy shows it. After (c) one elevated copy is running, no copy is left without a window, and no duplicate window appears. |
| [#714](https://github.com/faratech/wfdiag/issues/714) | As an administrator, run a Full scan on a laptop with a battery and on a desktop without one and with no UPS attached. | On the laptop the battery report runs and its capacity is shown. On the desktop the battery check returns at once and the battery rule reads OK. |
| [#711](https://github.com/faratech/wfdiag/issues/711) | Run a Quick scan three times on a PC whose system drive is a hard disk, and on one with a previous Windows installation (`Windows.old`) present. | Quick scans take no longer than before the change. The Windows Update cache and the user's temporary files are measured before `Windows.old` and the user's own folders, so a folder cut off by the 4 s limit is never one of those two while a later folder is complete. A folder is marked incomplete only when the time limit stopped its walk or it is deeper than 12 levels. |
| [#711](https://github.com/faratech/wfdiag/issues/711) | On an idle PC with four logical processors, run the **Performance Data** check on its own three times, then a Quick scan three times. | Record the processor load each reports. The High CPU usage issue does not appear on an idle PC during a Quick scan. If it does, file it: the rule samples the processor while the scan runs. |

## 4. Visual and service evidence

### Signed reference capture

Track [#516](https://github.com/faratech/wfdiag/issues/516). Use dark theme and
a fresh profile. Capture empty History before preparing saved scans. Inspect
Monitor and Processes because the first sample can arrive before the screenshot.
Keep the two architectures in separate directories.

```powershell
.\scripts\capture-store-baselines.ps1 -ListStates
$dir = 'C:\Evidence\current-store'
.\scripts\capture-store-baselines.ps1 -State history-empty-desktop-dark -TrustPreparedState -OutputDirectory $dir
.\scripts\capture-store-baselines.ps1 -CaptureAllFeasible -RestartApplication -OutputDirectory $dir
```

The script attempts ten states automatically. For each of the eight prepared
states, including empty History, first reproduce the condition shown by
`-ListStates`. For example, after a completed scan with issues run the following
in the same session.

```powershell
.\scripts\capture-store-baselines.ps1 -State diagnostics-populated-desktop-dark,issues-populated-desktop-dark `
    -TrustPreparedState -KeepApplicationOpen -OutputDirectory $dir
```

Also prepare the issue handoff, a two-scan history comparison and a test conversation
at desktop and both compact scroll positions. Verify each image against its state.
Keep the original PNGs and sidecars. If a screen exposes private information, prepare
a clean test profile and recapture it.

```powershell
python scripts/import_store_baselines.py $dir
# Only after checking state, privacy, provenance and the full set on the test host
python scripts/import_store_baselines.py $dir --apply
python scripts/check-reactor-readiness.py --json
```

Use one coherent installation for the 18 manifest references. Preserve the second
architecture's evidence separately. The importer checks metadata and geometry,
but cannot verify an offline machine's signature or approve the visual content.
Record the actual Store checks alongside it. A complete current set addresses
`baseline.version`, `baseline.source_package` and `baseline.screenshot_versions`.

### Human comparison and native controls

Compare the same states using the matching validation build on each architecture.
Run [the capture and About checks](../../scripts/README.md#native-reactor-visual-capture).
Record light, system, high contrast, reduced motion, keyboard focus and
100%, 150% and 200% DPI comparisons for `current_baseline_capture`.

For [#517](https://github.com/faratech/wfdiag/issues/517) review all eight
`visual_acceptance_categories` on Diagnostics, Monitor, Processes, AI, Issues,
History, Settings and dialogs. Include compact widths, keyboard traversal, focus
restoration, UI Automation names and roles, Narrator output, text scaling and
non-color status cues. Check loading, progress, errors, cancellation and destructive
confirmations. Verify process refresh and standard-user maintenance row access.

### Live service coverage

For [#518](https://github.com/faratech/wfdiag/issues/518) attach per-service
success and applicable error, cancellation, standard-user and elevated results
for all 19 `backend_parity` entries. Include proposal expiry and the separate
elevated second repair confirmation. Cancel before execution when testing the
confirmation boundary. Flag any skipped cases and retain failed reports until retested.

## 5. Sign-off

Keep one row per channel and architecture. Include reviewer, date, machine,
binary and package hashes, result and durable evidence locations. Update each
matching manifest entry only after reviewing the evidence. Keep unresolved
entries open. The current runtime alignment is checked from the canonical
manifest and `reactor_pin`. Record any runtime change in the same reviewed change
as the new device evidence.

| Gate | Machine and architecture | Reviewer and date | Result | Evidence |
| --- | --- | --- | --- | --- |
| Signed images and visual comparison | | | | |
| Native controls | | | | |
| Live services | | | | |
| Store install and certification | | | | |
| Direct install, repair, removal and portable | | | | |
| On-device Windows AI | | | | |
| Runtime alignment | | | | |
