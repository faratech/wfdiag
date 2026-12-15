# Troubleshooting with WindowsForum Diagnostics 2.6.3

Start in **Diagnostics**. You can check this PC, interpret findings, review repairs and prepare a support summary without an AI provider or an account.

## Choose a starting point

Pick a symptom to run focused checks. **Quick Scan** is a general first look. **Check everything** and **Full Scan** collect the full set allowed by your permissions and settings. Live connectivity tests are off by default. **Test connection once** in the internet guide runs one test without changing this preference. If you have enabled automatic safe fixes, your saved preference also applies after a new focused scan.

| If you notice… | Start with | What to look for |
| --- | --- | --- |
| General slowness | My PC is slow | CPU and memory pressure, storage warnings, startup entries and recorded delays |
| A freeze, restart or blue screen | Crashes or freezing | Repeated application failures, stop codes, event times and device errors |
| Sites or services failing to connect | Internet or Wi-Fi | Network adapters, gateway and name resolution, with optional live probes |
| A failed installation | Windows Update | Installation errors, a matching later success, available space, service state and pending restarts |
| A nearly full drive | Low disk space | Free space and measured categories, including any limits on the size estimate |
| Short battery life | Battery drains quickly | Current charge, power source, capacity compared with design and available capacity history |
| Stuttering, display problems or game crashes | Games or graphics | Graphics drivers, display resets, application failures and resource readings |
| Missing sound or a disconnected accessory | Audio or Bluetooth | Windows Audio, Bluetooth Support and individual device problem codes |
| Stuck or missing print jobs | Printer problems | Print Spooler, offline queues and device errors |
| A protection warning | Security concerns | Defender mode, signature age, real-time protection and firewall checks |
| A long delay before the desktop is ready | Slow startup | Startup entries, recent boot durations and delays Windows attributed to specific programs or services |

**Administrator access** is needed for some evidence, including boot performance, the battery report and crash-dump decoding. A missing log or an unsupported counter can leave a check unverified even with administrator access. A desktop PC may have no battery. A high startup entry count alone cannot tell you how long a program took.

## Fill in a missing check

Use the question above the results to decide what to check next. **Stay offline** dismisses the optional internet test for this session. Approving **Test connection once** pings the router, attempts connections to 1.1.1.1 and 8.8.8.8 on port 443, and looks up www.msftconnecttest.com. The test sends no diagnostic report. It gives no permission for later scans or assistant tools. To allow the same check in future scans, use **Connectivity tests during scans** in Settings.

A check requiring administrator access can offer to reopen the app. Save any notes first. If the session is in memory only, reopening loses that session. Choose the same symptom again. For a retained session, the missing check may be offered separately after elevation. You decide whether to run it.

For printer, audio or Bluetooth problems, choose the **Affected device** when several are listed. Try the suggested check with that queue or endpoint. An idle Bluetooth service, a deliberately disabled device or a problem in another device class may be unrelated.

## Understand the results

**PC health** separates stability, storage, performance, updates, security, network and hardware. The fraction on each area shows how many issue rules could be verified. One diagnostic task can inform several rules. A successful task means data arrived. A rule with insufficient evidence stays unverified.

**Simplified** shows essential findings and the next step. **Advanced** adds the evidence for each conclusion and direct links to collected task results. WFDiag remembers your view. Both keep critical warnings, evidence limits and action approval visible.

- **Observed** means a check found a specific condition. Whether it caused the symptom still needs testing.
- **Possible contributor** marks a clue such as a short CPU spike or an event near the time of a freeze.
- **Needs evidence** explains why the conclusion is uncertain. A task may be unavailable, blocked by permissions or incomplete.

Select a health area to rerun its source checks. The other results stay in place. **Results** opens the individual tasks, including their raw output and errors. Review these locally before deciding what to share.

**Timeline** combines observations from the current scan and recent saved sessions, including update events, crashes, recorded slowdowns and action results. Times use UTC. An application installation date can have day-level precision. A driver version difference tells you it changed *between observations*. A nearby event or module name cannot prove the cause of a crash.

Windows Update checks the System and Operational logs over a 30-day window. A later success needs to match the failed update. Earlier saved scans with only an aggregate success count have less evidence. Use Windows Update in Settings to check current availability.

## Try a step and verify it

1. Read the recommendation and its risks. A button labeled **Review** opens a preview. A repair still needs separate approval. When a step opens a Windows tool, you decide what to do there.
2. Save a short local note in **Sessions** about any changes outside the app. If Windows needs a restart, save your work and resume the session afterward.
3. Select **Recheck**. For actions with a source check, WFDiag can verify that the finding cleared, is still present or could not be checked. Opening a tool or completing a command alone does not establish that the issue cleared.
4. If a restart is needed, save your work and restart Windows. On a later boot, **Recheck after restart** offers the relevant checks from a retained session. You can defer the reminder. The app never repeats a repair as part of this follow-up. A passing check on the same boot can show that connectivity returned while a restart is still pending. Missing boot evidence leaves the restart unverified.
5. Try the original task again. Choose **Mark symptom resolved** only when the problem is gone. You can reopen the symptom later. If the problem persists, review the timeline and previous attempts before repeating a change.

**Last recheck** distinguishes collected, failed, skipped and inconclusive tasks. A failed reading can display its previous value and timestamp. Treat that reading as historical. Use **Retry disk check** or the corresponding retry button for fresh evidence. Only comparable checks can show a recovery.

With automatic scan saving and history retention enabled, the session is stored with the scan under current-user Windows encryption. Rechecks keep the original scan evidence for comparison. Resuming creates a fresh scan and carries forward the saved note, previous attempts and linked recording. The Sessions view lists recent scans. History retains the full set allowed by your retention limit. Clearing History also clears those stored sessions.

## Compare with a working PC state

When the PC is working well, save a scan. In **Sessions**, choose **Use original scan as known good**, or select an earlier scan in **History** and mark it there. This references the original measurements, even if the session was later rechecked. **Clear known-good reference** removes that choice without deleting the scan. The reference never extends the retention period.

New assessments use the known-good reference or the most recent comparable scan. Resuming a specific session compares with that session, even when a different scan ran more recently. The comparison identifies both readings and reports missing coverage. A change in free space or a driver version is only an observation.

**Timeline** shows typical startup times when there are six distinct measured boots. Battery trends compare daily readings with the same design capacity. Recurring pressure compares separate recordings for each measured resource. A recording carried across resumed sessions counts once. Select the symptom again if there is too little evidence.

## Record an intermittent slowdown

Open **Live Monitor** and choose **Record a slowdown**. Reproduce the problem in the other app while leaving the WFDiag window visible. Return to WFDiag and select **Mark slowdown** when you notice the delay. You can add up to 12 distinct marks. Select **Finish recording** or let it finish after two minutes.

The summary includes peaks, available process readings and any nearby incidents found in the checked Windows logs. Under **Around the slowdown**, select a mark. Compare averages from up to ten seconds before and after it with the rest of the recording. A negative peak offset means the spike happened before your click. Sampling gaps stay visible and interrupt consecutive high readings. Repeat the task to check a possible link. Disk busy time and transfer latency measure activity. The storage percentage in the main graph measures occupied capacity. Pausing monitoring, minimizing or hiding the window stops sampling. The two-minute limit still applies.

Raw samples stay in memory. The summary, including relevant process names and marked times, can be saved with a session. If you started without a scan, run one and choose **Attach to session** in Live Monitor. **Discard recording** removes the current recording and its link to the active session.

**Enable pressure alerts** opts into local in-app warnings while WFDiag is visible, including while you use another page. The detector requires 15 consecutive high readings and waits at least ten minutes between notices. It does not close apps, start repairs or contact a server. Use **Turn off pressure alerts** to stop these background checks.

## Choose what to share

| Profile | Included by default | Where it can go |
| --- | --- | --- |
| Public | Selected symptom, catalog finding titles, coverage, actions and outcomes | Forum, clipboard, email draft, file or support package |
| Support | Public sections plus Windows build, processor count, rounded RAM, numeric diagnostic codes and task status | Same destinations as Public |
| Private file | Original diagnostic output, including collection errors and potentially identifying details | Local file or package only |

Use **Review sharing** or **Share to Forum**. Uncheck sections you want to omit. Public and Support leave out raw output, error text, computer and account names, network addresses, private paths, serial numbers, local notes, recordings and AI conversations. Review even the selected categories, since a symptom or attempted repair may itself be sensitive.

Choose **Edit forum post** to enter a short title, optionally select when the problem started and how often it happens, and choose individual steps or verified changes. The draft suggests a question for your symptom. Removing the Symptom section removes the custom title, timing and symptom-specific question. The text you type in the title will be shared, so leave out identifying information. **Update preview** lets you check the final text.

The preview shows the content prepared for the destination. For a package or email use **Next document** to inspect each part. Longer files have additional pages. The forum action copies the reviewed post and opens the new-thread page. Email opens a draft and copies the report for pasting. You still decide whether to post or send. Cancelling the review writes nothing.

## Optional assistant

Without a provider, both dashboard help buttons give a local explanation based on the completed checks. With AI configured, **Explain simply** asks for a plain-language explanation. **Investigate** asks the assistant to separate observations from possible causes and suggest a way to test them. Review the proposed question before sending. These options start a fresh conversation using only the reviewed summary, built-in instructions and subsequent messages. They leave out previous chat, local notes, process names, raw diagnostics and recording contents. Diagnostic tools and web searches stay off for that conversation. **New conversation** returns to ordinary chat.

Ordinary chat can use read-only tools to retrieve diagnostic data, including local identifiers. Remote chat, reports, issue ranking, fix plans and individual interpretations have a review step that describes the provider and the data categories involved. Provider usage can incur charges. Auto retries still follow the separate saved cloud fallback policy. A user-configured server can forward data elsewhere.

### Set up a local model

In an empty **AI Analysis** conversation, choose **Set up Ollama**. The app checks local resources, checks for a running local server, and offers an existing supported model or a small download. An NPU is optional. Review the selected model, size, package terms and changes to settings before confirming.

- If needed, setup uses Windows Package Manager to install the exact Ollama package. The default Windows install needs at least 4 GB before model files. See [Ollama on Windows](https://docs.ollama.com/windows).
- The two options are [Qwen 2.5 1.5B](https://ollama.com/library/qwen2.5:1.5b) and [Qwen 2.5 3B](https://ollama.com/library/qwen2.5:3b). Actual memory and disk use vary. If Ollama is already installed but stopped, open it from Start and retry.
- Setup uses the local server at `127.0.0.1:11434`. It checks the model list and requests a load with an empty prompt. Only after verification does it select Ollama, enable AI and turn off web grounding.
- During setup, **Cancel setup** stops the request. Completed installations and partial downloads may remain. **Undo selection** restores the previous assistant choices while the success message is open. You can also switch providers in Settings. Manage the downloaded model in Ollama and the installed program in Windows.
