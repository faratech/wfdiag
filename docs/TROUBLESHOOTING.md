# Troubleshooting with WindowsForum Diagnostics 2.6.3

Start in **Diagnostics**. You can check this PC, interpret findings, review repairs and prepare a support summary without an AI provider or an account.

## Choose a starting point

In **Find a symptom**, type a few words such as “blue screen”, “Wi-Fi keeps dropping”, “battery dies” or “wakes at night”. Matching is local. Press Down to focus the first match or use Tab to reach a guide. Select it with Enter to run its checks. **Clear symptom search** restores all choices. You can also press Ctrl+K, type the same words and choose **Open guide** to review the match before running it.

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
| An unexpected wake or apparent failure to sleep | Sleep and unexpected wake-ups | Last confirmed sleep and return, duration, Windows-reported source and any restart or gap in the log |
| A long delay before the desktop is ready | Slow startup | Startup entries, recent boot durations and delays Windows attributed to specific programs or services |

**Administrator access** is needed for some evidence, including boot performance, the battery report and crash-dump decoding. A missing log or an unsupported counter can leave a check unverified even with administrator access. A desktop PC may have no battery. A high startup entry count alone cannot tell you how long a program took.

## Troubleshoot one app

In **Processes**, select a running app and choose **Troubleshoot this app**. For an app that already closed, open **Diagnostics → Troubleshoot this app** and select a recent failure. **Collect Windows application events** refreshes the local evidence. The assessment works offline.

Read the times and versions in the event list. Windows can log a separate error report for the same crash. WFDiag counts those reports separately, removes repeated observations from overlapping scans and keeps different executable locations apart. Events without a reliable file location stand alone. A name match with a running process or a resource leader near a slowdown mark is only a clue.

With AI enabled, **Review app summary for AI** shows the question before you approve it. The question uses counts and evidence limits. Names, paths, process IDs, timestamps, raw events and version strings stay out of it. Approval starts a fresh conversation with tools and web searches disabled.

## Use a WindowsForum checklist

1. Choose **Diagnostics → WindowsForum checklist**. Tick up to eight built-in checks, or paste a single line such as `WFDIAG/1 os_info,performance,logical_disk`.
2. Choose **Review checklist**. Check the names, permission requirements and storage notice. Unavailable checks and those needing additional privileges are skipped. **Copy checklist** copies just the version and check IDs.
3. Choose **Run local checks only** for a new scan without a connection test. If the list includes `network_path`, **Run with one connection test** separately approves the displayed destinations for that run. This choice does not change your saved preference or authorize repeated tests.
4. Review the findings and decide whether to use **Review sharing**. No results go back to the helper automatically. A checklist cannot supply commands, links or arguments, elevate the app, request AI, or trigger automatic fixes.

A saved checklist reopens for review. Its list reflects the checks that ran. Use **Review this checklist again** to approve a fresh connection test. For version 1, separate IDs with commas and use no spaces after the commas. Remove duplicate or unrecognized IDs before trying again.

## When a scan takes several minutes

The percentage counts finished checks. **Elapsed** shows how long the entire scan has run. **Longest running check** names the oldest check still in progress and shows how long it has been active. A separate percentage beside DISM is Windows' progress through the image scan. It can pause while Windows examines a large set of files.

**Stop scan** prevents queued checks from starting. WFDiag asks the deep image check to stop and waits for active work to finish. The previous results remain available. To keep the new results, let the scan finish and retry just the checks that need attention.

## Fill in a missing check

Use the question above the results to decide what to check next. **Stay offline** dismisses the optional internet test for this session. Approving **Test connection once** pings the router, attempts connections to 1.1.1.1 and 8.8.8.8 on port 443, and looks up www.msftconnecttest.com. The test sends no diagnostic report. It gives no permission for later scans or assistant tools. To allow the same check in future scans, use **Connectivity tests during scans** in Settings.

A check requiring administrator access can offer to reopen the app. Save any notes first. If the session is in memory only, reopening loses that session. Choose the same symptom again. For a retained session, the missing check may be offered separately after elevation. You decide whether to run it.

For printer, audio or Bluetooth problems, choose the **Affected device** when several are listed. Try the suggested check with that queue or endpoint. An idle Bluetooth service, a deliberately disabled device or a problem in another device class may be unrelated.

## Understand the results

**PC health** separates stability, storage, performance, updates, security, network and hardware. The fraction on each area shows how many issue rules could be verified. One diagnostic task can inform several rules. A successful task means data arrived. A rule with insufficient evidence stays unverified.

**Simplified** groups the most relevant result, confidence, evidence age and next step. It separates other critical findings and checks outside the selected scope. A previous reading after a failed recheck is historical. **Advanced** adds the evidence for each conclusion and direct links to collected task results. WFDiag remembers your view. Both keep critical warnings, evidence limits and action approval visible.

- **Observed** means a check found a specific condition. Whether it caused the symptom still needs testing.
- **Possible contributor** marks a clue such as a short CPU spike or an event near the time of a freeze.
- **Needs evidence** explains why the conclusion is uncertain. A task may be unavailable, blocked by permissions or incomplete.

Select a health area to rerun its source checks. The other results stay in place. **Results** opens the individual tasks, including their raw output and errors. Review these locally before deciding what to share.

### What the counts mean

Each requested task appears once in the counts. A guide leaves out unrelated tasks.

| Result | What to do |
| --- | --- |
| Collected | Open **Results** to see the measurement. The PC may still have a finding. |
| Failed | Review the task error. Choose **Retry incomplete check** to repeat a failed measurement. |
| Timed out | Windows took too long to answer. Retry the individual check when the PC is less busy. |
| Skipped | Check availability and permissions. You can leave optional network tests off. |
| Inconclusive | The check returned incomplete data. Look for a suggested follow-up before drawing a conclusion. |

When several checks need another attempt, the retry button shows how many can run with current permissions. A one-time connection approval expires after that test. Other results remain in place.

### Windows image health

The quick image check looks for an existing corruption flag. The deep check examines the Windows component store and can take several minutes. Neither check repairs Windows. If a deep result reports damage, a quick check with no flag cannot clear it. If the quick check reports damage and a deep scan finds none, recheck both before deciding on a repair. If the deep scan times out, image health can remain unverified even when there is no quick flag. **Advanced** links each finding to its evidence.

### Find a problem by time

Open **Timeline**. Choose the day, hour and minute of the incident in **Local** or **UTC**, then select **Find events**. The view includes the 15 minutes on either side. **Last 15 minutes** and **Last hour** look back from the moment you click. **All events** clears the filter. Switch to UTC to share an unambiguous time with support. On clock changes, a repeated local time shows both windows and a skipped time asks you to pick another value.

The selected time stays above the results. A marked slowdown and the nearest observations before and after it get priority even in busy logs. The short view groups similar events. Expand it for individual times. The suggested check comes from visible evidence. If the logs are missing, collect them. If the checked period has no matching event, record the next occurrence.

**View source** opens the corresponding result for an event in the active scan. A date-only app installation or a driver version difference between observations has its own section. Timing alone cannot identify the cause. If the logs do not cover the selected period, a blank list cannot rule out a problem.

### Check an unexpected wake

Choose **Sleep and unexpected wake-ups** and look under **What we checked**. The guide reads recent Windows power events and distinguishes a confirmed return from a restart or an incomplete interval. Times in the interval summary are UTC. Choose **Show wake on timeline** to see nearby events in local time. Where available, Windows may identify a device or timer. An unknown source stays unknown. Note when you request sleep, then recheck after waking to see whether there was a short sleep or no confirmed entry. The guide makes no changes to power settings, device permissions or scheduled tasks.

Windows Update checks the System and Operational logs over a 30-day window. A later success needs to match the failed update. Earlier saved scans with only an aggregate success count have less evidence. Use Windows Update in Settings to check current availability.

## Try a step and verify it

1. Read the recommendation and its risks. A button labeled **Review** opens a preview. A repair still needs separate approval. When a step opens a Windows tool, you decide what to do there.
2. Save a short local note in **Sessions** about any changes outside the app. If Windows needs a restart, save your work and resume the session afterward.
3. Select **Recheck**. For actions with a source check, WFDiag can verify that the finding cleared, is still present or could not be checked. Opening a tool or completing a command alone does not establish that the issue cleared.
4. If a restart is needed, save your work and restart Windows. On a later boot, **Recheck after restart** offers the relevant checks from a retained session. You can defer the reminder. The app never repeats a repair as part of this follow-up. A passing check on the same boot can show that connectivity returned while a restart is still pending. Missing boot evidence leaves the restart unverified.
5. Try the original task again. Choose **Mark symptom resolved** only when the problem is gone. You can reopen the symptom later. If the problem persists, review the timeline and previous attempts before repeating a change.

**Last recheck** distinguishes collected, failed, timed out, skipped and inconclusive tasks. A failed reading can display its previous value and timestamp. Treat that reading as historical. Use **Retry disk check** or the corresponding retry button for fresh evidence. Only comparable checks can show a recovery.

**Did that help?** records how the original task went after the last recheck. Choose **Fixed**, **Better**, **Same**, **Worse**, **Came back** or **Haven’t tried yet**. View dated answers in **Sessions**. The answer leaves the measured result and any pending restart intact. You can mark the session resolved separately. **Came back** reopens a previously resolved symptom. Review the suggested observation before repeating a change.

With automatic scan saving and history retention enabled, the session is stored with the scan under current-user Windows encryption. Rechecks keep the original scan evidence for comparison. Resuming a regular session creates a fresh scan and carries forward the saved note, previous attempts and linked recording. A saved checklist opens for review instead. The Sessions view lists recent scans. History retains the full set allowed by your retention limit. Clearing History also clears those stored sessions.

### Keep a scan out of History or delete one saved session

With automatic saving and retention enabled, select **Keep the next scan out of History** before starting a new scan. This choice covers the new scan, notes and rechecks. Rechecking the previous scan leaves the choice in place. Once the new scan starts, even if you then cancel it, the following new scan uses your saved preferences.

In **History**, select the session, choose **Delete this session** and confirm its timestamp. **Cancel deletion** keeps it. Deleting a known-good scan removes its reference and prompts you to choose a replacement. Deleting the active session leaves its diagnostic results visible in this window. Other saved sessions, including information already copied into a separate resumed session, remain intact.

These controls affect local History. They leave exported files, clipboard copies, previously sent messages and the action audit log alone.

### When a saved scan is missing

Open **History** and check the available and unreadable counts. **Verify saved scans** reads the original files again and refreshes the list, even after you restore a file with its original date. It leaves the saved scans, labels, tags and notes unchanged. **Cancel verification** stops after the current file and keeps the previous list.

If a scan still cannot be opened, try the Windows account that saved it. Verification cannot repair corrupted data or decrypt another account's scans. **Clear history** permanently removes both available and unreadable records. Check both counts before confirming. **Cancel** is the default.

If Windows cannot delete every scan, let History refresh before editing the open session. If a file is still in use, close the program using it and select **Retry session recovery** in Diagnostics or **Refresh** in History. WFDiag checks the scan ID and capture time before restoring notes, attempts and any attached recording. You can still stop a live recording. To discard a saved recording, wait for the session to reopen and choose **Discard recording** again.

## Compare with a working PC state

When the PC is working well, save a scan. In **Sessions**, choose **Use original scan as known good**, or select an earlier scan in **History** and mark it there. This references the original measurements, even if the session was later rechecked. **Clear known-good reference** removes that choice without deleting the scan. The reference never extends the retention period.

New assessments use the known-good reference or the most recent comparable scan. Resuming a specific session compares with that session, even when a different scan ran more recently. The comparison identifies both readings and reports missing coverage. A change in free space or a driver version is only an observation.

To inspect a change, select an older scan in **History** and expand the changed check. The comparison shows the first 12 differences and counts any others. Long values have a shortened preview. Use **Back** and **Next** under **Previous** or **Current** to read the original output. Each side has its own page controls.

**Newly collected** means the check returned a usable reading. An inconclusive result remains a gap even when the Windows command completed. For hosts files, WFDiag matches each address and hostname before comparing changes, including names with both IPv4 and IPv6 addresses. A changed address shows the hostname and its position in each scan.

**Timeline** shows typical startup times when there are six distinct measured boots. Battery trends compare daily readings with the same design capacity. Recurring pressure compares separate recordings for each measured resource. A recording carried across resumed sessions counts once. Select the symptom again if there is too little evidence.

### Where did my free space go?

Run **Low disk space** with a previous saved scan or known-good reference. The storage comparison ranks categories by growth on a matching drive and capacity. It skips missing, inaccessible and partial measurements. **Review storage breakdown** opens the collected result. Categories can overlap, and measured growth can include files you want to keep. The comparison deletes nothing.

Each comparison shows when the disk readings were taken. An unrelated recheck leaves those times alone. After a partial or failed measurement, a value labeled **Historical** comes from an earlier check. Older records may say **Measurement time unavailable**.

## Record an internet dropout

From **Internet or Wi-Fi**, choose **Record an internet dropout** to focus the connection controls. **Record a slowdown** opens the performance controls instead. These shortcuts start no recording or connection test. Choose **Back to PC health** or **Back to app assessment** to return to the same case. If a different scan replaces the case, the shortcut expires. Returning does not stop a running recording. Use the recorder’s Finish or Discard button to end it.

In **Live Monitor**, find **Record an internet dropout** and choose **Record locally**. Keep the window visible during a call or game. WFDiag checks Windows adapter status every five seconds for up to two minutes. Select **Mark interruption** when the connection drops, then **Finish dropout recording**. Compare readings before and after each mark. A missing reading leaves that interval uncertain.

For additional evidence, choose **Review repeated tests**. **Allow for this recording** permits up to 12 rounds, no more than once every ten seconds. Each round can ping the IPv4 default gateway twice, connect to 1.1.1.1 and 8.8.8.8 over TCP port 443, and look up www.msftconnecttest.com. Destinations can see your network address. WFDiag sends no report. Neither **Test connection once** nor the general connectivity setting grants this permission.

A change in adapters or gateway availability points to a local change. If internet connections keep answering while DNS stops answering, investigate name resolution. A router can ignore pings during a working connection. Brief interruptions can fall between samples. Pausing, minimizing, hiding or locking stops this recorder. Results stay in memory, separate from scan history and exports. **Cancel dropout recording** and **Discard dropout recording** remove them.

## Record an intermittent slowdown

Open **Live Monitor** and choose **Record a slowdown**. Reproduce the problem in the other app while leaving the WFDiag window visible. Return to WFDiag and select **Mark slowdown** when you notice the delay. You can add up to 12 distinct marks. Select **Finish recording** or let it finish after two minutes.

If available, **Record while minimized** grants permission for just this two-minute recording. Minimize the window to the taskbar and reproduce the delay. Right-click the WFDiag notification-area icon to mark, stop or discard. A red dot means recording and amber bars indicate a pause. Hiding the window to the tray, locking the PC, disconnecting the session or suspending Windows pauses sampling. Losing tray controls ends the minimized permission. The time limit continues across gaps. If tray controls or session notifications are unavailable, keep the window visible instead.

The summary includes peaks, available process readings and any nearby incidents found in the checked Windows logs. Under **Around the slowdown**, select a mark. Compare averages from up to ten seconds before and after it with the rest of the recording. A negative peak offset means the spike happened before your click. Sampling gaps stay visible and interrupt consecutive high readings. Repeat the task to check a possible link. Disk busy time and transfer latency measure activity. The storage percentage in the main graph measures occupied capacity. Choose **Show this mark on the timeline** to inspect nearby events. The regular recording pauses on minimize. Both recording modes respect an explicit monitoring pause.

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

**Reply to a thread.** Choose **Preview forum update**. **Latest results** includes the newest recheck and the steps that led to it, even on the first follow-up. In **Edit forum post**, choose **Since original scan** for this session or select a specific checkpoint for later changes only. **Since linked session** is available while the original linked session remains in History. Select **Update preview** to check the exact draft. Only selected public sections contribute new attempts, verified findings, limits on the evidence and your symptom feedback. Excluding Symptom also excludes the answer. The title, local note, private values and AI conversations stay out. **Copy forum update** puts the reviewed text on the clipboard. Paste it into the existing thread yourself. This action never posts or opens the browser.

The preview shows the content prepared for the destination. For a package or email use **Next document** to inspect each part. Longer files have additional pages. The forum action copies the reviewed post and opens the new-thread page. Email opens a draft and copies the report for pasting. You still decide whether to post or send. Cancelling the review writes nothing.

For an existing report, check the path in the preview before choosing **Replace this file**. A support package creates JSON, TXT and HTML files. The preview lists any existing files and offers **Replace listed files and save**. To keep the originals, cancel and choose a different name. If a file appears or changes during review, check the folder and start the export again.

## Optional assistant

**Explain simply** shows the built-in explanation on this PC, even when an AI account is connected. It does not check providers, send a request or reset your conversation. Choose **Back to PC health** to return.

For a second opinion, choose **Review AI question** from the explanation or **Investigate** from PC health. The review shows the destination, provider, model when available and the proposed question. A local endpoint can use a cloud model. Cancel to keep your current conversation. **Send once** starts a new conversation with the reviewed summary and built-in instructions. Previous messages, local notes, process names, raw diagnostics and recordings stay out of the summary. Tools and web searches stay off for follow-ups. **New conversation** returns to ordinary chat.

Ordinary chat can use read-only tools to retrieve diagnostic data, including local identifiers. Remote chat, reports, issue ranking, fix plans and individual interpretations have a review step that describes the provider and the data categories involved. Provider usage can incur charges. Auto retries still follow the separate saved cloud fallback policy. A user-configured server can forward data elsewhere.

While a scan or its assessment is in progress, the assistant can answer general questions without mixing readings from different scans. For a question about this PC, wait for the assessment to finish. The live-stats tool reports when monitoring is paused or its last sample is more than five seconds old. It never resumes monitoring on its own.

### Test the installed Windows AI model

In the signed Store app, open **Settings → Providers → Windows AI (on device)**. Prepare the model if Windows asks. **Test Windows AI locally** uses a fixed arithmetic question, even when another provider is preferred. It records the reported model, time to first text and total time including loading. If the model delivers only a final response, the first-text time can equal the total. You can cancel. The test cannot provision components or use another provider. It reads no chat, scan or response cache. A success confirms this request only. If Windows does not identify the model, the app cannot establish that Aion supplied the answer.

### Set up a local model

In an empty **AI Analysis** conversation, choose **Set up Ollama**. The app checks local resources, checks for a running local server, and offers an existing supported model or a small download. An NPU is optional. Review the selected model, size, package terms and changes to settings before confirming.

- If needed, setup uses Windows Package Manager to install the exact Ollama package. The default Windows install needs at least 4 GB before model files. See [Ollama on Windows](https://docs.ollama.com/windows).
- The two options are [Qwen 2.5 1.5B](https://ollama.com/library/qwen2.5:1.5b) and [Qwen 2.5 3B](https://ollama.com/library/qwen2.5:3b). Actual memory and disk use vary. If Ollama is already installed but stopped, open it from Start and retry.
- Setup uses the local server at `127.0.0.1:11434`. It checks the model list and requests a load with an empty prompt. Only after verification does it select Ollama, enable AI and turn off web grounding.
- During setup, **Cancel setup** stops the request. Completed installations and partial downloads may remain. **Undo selection** restores the previous assistant choices while the success message is open. You can also switch providers in Settings. Manage the downloaded model in Ollama and the installed program in Windows.
