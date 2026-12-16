# WindowsForum Diagnostics 2.6.3 release notes

## What changed since 2.6.2

You can now type “Wi-Fi keeps dropping”, record the next interruption and check whether a fix helped. You can also investigate a crash after the app has closed or find out what woke your PC last night. The guides, recordings and built-in explanations work without an AI account.

Version 2.6.3 adds **12 symptom guides** and expands the diagnostic catalog from **49 to 53 checks**. WFDiag keeps the same **37 issue rules** and **29 remediation actions**, with more precise results when evidence is missing or a repair needs verification.

## Get the update

- **[Microsoft Store](https://apps.microsoft.com/detail/9nj59rh053pv)** is the recommended way to get Microsoft-signed updates and the required runtime. Store rollout timing can differ from GitHub.
- **[Download x64](https://github.com/faratech/wfdiag/releases/download/v2.6.3/WindowsForum_Diagnostics_2.6.3_x64.zip)** for Intel and AMD PCs or **[download ARM64](https://github.com/faratech/wfdiag/releases/download/v2.6.3/WindowsForum_Diagnostics_2.6.3_arm64.zip)** for Windows on Arm. Extract the ZIP, follow `README.txt` and run `wfdiag.exe`.

The ZIPs support Windows 10 and 11 and require Windows App Runtime 2.6.4 or later in the same 2.x family. The [unsigned MSIX bundle](https://github.com/faratech/wfdiag/releases/download/v2.6.3/WindowsForum_Diagnostics_2.6.3.msixbundle) is the Store submission package. Direct installation requires a signed package.

## Start with the problem you noticed

In **Diagnostics → Find a symptom**, type a few words such as “blue screen”, “battery dies” or “wakes at night”. Matching happens on your PC. You can also press **Ctrl+K** to find a guide. **Quick Scan** and **Check everything** remain available for a broader check.

Choose a guide for a slow PC, crashes or freezes, Wi-Fi and internet trouble, Windows Update, low disk space, battery drain, games or graphics, audio or Bluetooth, printers, security, unexpected wake-ups or slow startup. If several printers or audio devices appear, select the one giving you trouble.

**PC health** groups results by system stability, storage, performance, Windows Update, security, network and hardware. **Simplified** shows the most relevant finding, its age and one next step. **Advanced** links to the underlying results. Both keep critical warnings visible and label the evidence as **Observed**, **Possible contributor** or **Needs evidence**.

### Four new diagnostic checks

| Check | What Windows reports |
| --- | --- |
| Startup Impact | Recent boot times and delays attributed to apps or services. Requires administrator access. |
| Battery and Power | Current charge, battery status and estimated time remaining, when available. |
| Audio and Bluetooth | Status and problem codes for sound devices, audio endpoints and Bluetooth devices. |
| Sleep and wake history | Sleep, wake and restart times, the duration of confirmed sleep intervals and the last known wake source. |

## Catch intermittent problems

**If a call keeps dropping**, open **Internet or Wi-Fi → Record an internet dropout**. Choose **Record locally**, keep WFDiag visible and select **Mark interruption** when the call breaks up. Choose **Finish dropout recording** to compare adapter readings around the mark.

- WFDiag checks network adapters every five seconds for up to two minutes and shows any switches between them. Minimizing the window or locking the PC stops this recorder. The results stay in memory and out of History and exports.
- **Test connection once** authorizes a single check. Repeated router, internet and DNS tests need separate approval for each recording. Review the destinations before allowing up to 12 rounds, at least ten seconds apart. You can stay offline.

**If the PC slows down**, choose **Live Monitor → Record a slowdown**. You can mark up to 12 moments in two minutes. Compare up to ten seconds on either side of a mark with the rest of the recording. Inspect CPU, memory, GPU, disk activity, latency, busy processes and nearby Windows events where available.

- **Record while minimized** lets you mark, stop or discard that slowdown recording from the notification area. Permission expires with the recording. You can attach the summary to a session. Raw samples stay in memory.
- Optional **pressure alerts** warn you after 15 consecutive high readings, with at least ten minutes between notices. Alerts are off by default and never start repairs.

**If you remember when it happened**, open **Timeline** and enter the local time or UTC. WFDiag shows the 15 minutes before and after it, keeps the selected incident visible and links events to their source. During a clock change, a repeated local time shows both possible windows.

**Troubleshoot this app** works from a running process or a recent failure in Diagnostics. Compare versions, crash times and nearby slowdown marks offline. WFDiag counts Windows error reports separately from crashes and distinguishes programs with the same name in different folders.

## Follow a scan and verify a repair

- **See what is taking time.** The scan shows elapsed time, the longest running check and separate progress for the deep Windows image scan (DISM). A deep scan making progress can now run for up to 15 minutes. It times out after five minutes without progress.
- **Retry only what needs attention.** Results distinguish collected, failed, timed out, skipped and inconclusive checks. Use **Retry incomplete check** to repeat an eligible check and keep the other results. **Stop scan** prevents queued work from starting and keeps your previous results, even if the last check finishes as you press Stop.
- **See what a repair accomplished.** Opening a Windows tool, completing a command and verifying that a finding cleared have separate outcomes. **Recheck** collects fresh evidence. If a measurement fails, the last usable reading keeps its original time and appears as historical.
- **Follow up after a restart.** Resume a saved session on a later Windows boot and choose **Recheck after restart**. WFDiag repeats the relevant checks without running the repair again. Repairs still require confirmation. Automatic safe fixes remain off by default.

In **Sessions**, keep a note of what you tried. **Did that help?** records whether the symptom went away, improved, stayed the same, got worse or came back. A check can pass while the problem persists, so WFDiag keeps your answer separate from the measured result.

## Compare with a working system

- Mark a saved scan as **known good** to use it as a reference. Resuming a particular session compares against that session, even if you ran another scan more recently.
- See startup trends across six distinct boots, battery capacity across comparable days and recurring resource pressure across recordings. **Low disk space** ranks which measured categories grew on the same drive and shows the measurement dates.
- **Keep the next scan out of History** covers the scan, its notes and its rechecks. You can also delete a single saved session. Exports, clipboard copies and the action log are unaffected.
- **Verify saved scans** rereads restored files and shows how many records could not be opened. It preserves the original files, labels, tags and notes. Encrypted scans still require the Windows account that saved them.

## Get help on WindowsForum

You can create or paste a **WindowsForum checklist** such as `WFDIAG/1 os_info,performance,logical_disk`. Review up to eight checks from 19 approved choices. You can run local checks only or allow one requested connection test. A checklist cannot supply commands, elevate privileges, start repairs, ask AI or send results back.

**Review sharing** lets you choose sections and inspect the exact draft. **Public** covers the symptom, findings, actions and outcomes. **Support** adds details such as the Windows build, rounded memory size, check status and diagnostic codes. Both omit raw output, private paths, local notes, recordings and AI conversations. **Private file** retains the original diagnostic output for local use. Review any custom title you enter for identifying details.

Edit a new post with timing and attempted steps, or choose **Preview forum update** for an existing thread. Include the first repair and recheck, or show changes since a selected checkpoint. **Copy forum update** puts the reviewed reply on your clipboard. You decide when to post it.

## Optional AI and local models

- **Explain simply** works offline even with a connected AI account. **Review AI question** shows the proposed summary, provider, destination and model when available. Sending starts a fresh conversation with tools and web searches off. Previous chats, raw diagnostics, process names and local notes stay out of that summary.
- Remote chat, reports, analysis, issue ranking and fix plans now show what data the provider may receive. WFDiag checks for changes to the reviewed destination or model before sending. Automatic fallback respects your cloud preference and stops on policy or moderation refusals.
- **Set up Ollama** checks memory and storage, asks before installing Ollama or downloading a Qwen 2.5 model, and verifies that the model loads before switching. Undoing the selection restores your assistant settings. Installed files remain on the PC.
- In the Store app on a compatible Windows 11 device, open **Settings → Providers → Windows AI**. Choose **Prepare on-device AI** if needed, then **Test Windows AI locally**. The test measures time to first text and completion using a fixed question. It never sends a scan or falls back to the cloud.
- WFDiag displays **Phi Silica** or **Aion Instruct** when Windows identifies the model. Otherwise it shows **Windows AI**. Reports and analysis now use the available model capacity to prioritize findings. The separate Aion developer preview is limited to validation builds. If you previously selected that preview, choose another provider in Settings.

## Other fixes since 2.6.2

- **Windows image health.** A quick check that finds no corruption flag can no longer hide damage found by the deep scan. Conflicting results prompt a recheck. A timeout can leave image health unverified.
- **Windows Update.** A later success in the 30-day event history must match the failed update. WFDiag separates installed history from pending updates and flags incomplete event logs.
- **Network checks.** A missing adapter list no longer hides a completed connection test. WFDiag flags missing gateway or DNS evidence and shows gaps in recordings, including at the moment you marked an interruption.
- **Hardware and protection.** Missing disk health data, empty battery reports, unreadable driver dates and incomplete Defender evidence no longer count as proof that everything is healthy. Crash checks use the running Windows installation to find dump files.
- **Processes.** Following a resource warning clears stale filters. File details and process actions stay tied to the selected process even if Windows reuses its ID.
- **Repairs.** WFDiag checks that a proposed fix still applies to the selected issue. Cleanup suggestions match the affected drive. A service must still be stopped and configured to start automatically before WFDiag starts it.
- **History.** Reordering device rows no longer creates misleading differences. Comparisons retain large integer values and explain changes in collection errors.
- **AI settings.** Changes to the provider or model invalidate stale requests. Disabling AI stops automatic provider discovery. Cancelling one pending request leaves unrelated work alone.

## Release details

The [comparison from 2.6.2 to 2.6.3](https://github.com/faratech/wfdiag/compare/v2.6.2...v2.6.3) spans **190 commits and 346 changed files**. The Windows package identity and minimum runtime are unchanged. Compatibility tests cover settings and saved scans from 2.6.2.

Store packaging now rejects validation builds and self-contained binaries. A [separate packaging test](https://github.com/faratech/wfdiag/actions/runs/49688862544) compares the files in the MSI, NSIS and portable builds. The GitHub downloads above use the shared Windows runtime.

[Automated checks](https://github.com/faratech/wfdiag/actions/runs/49689203776) and [hosted Windows desktop tests](https://github.com/faratech/wfdiag/actions/runs/49688728155) cover x64 and ARM64. Signed Store upgrades, physical devices and on-device AI need separate verification.

### SHA-256 checksums

| Download | SHA-256 |
| --- | --- |
| x64 ZIP | `1b41cdc3ec32946e6332de801ac764cf4ccbbecd1ab4998545daf2512a118a8b` |
| ARM64 ZIP | `e0e4699e2bd96fc5474383267d5375c53a499bf46f5e7a0f028d8b6ef554973d` |
| Unsigned MSIX bundle | `36da7c1e752eb31500da33ad239508cbac8974312b7fe4694f324e284a85a4c9` |

[Troubleshooting guide](https://github.com/faratech/wfdiag/blob/v2.6.3/docs/TROUBLESHOOTING.md) · [Build and submission record](https://github.com/faratech/wfdiag/blob/e4c0372ee662a54d0441f5079616d248093f95f0/docs/validation/2.6.3-487b6d2-bundle.json)
