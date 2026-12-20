# Troubleshooting with WindowsForum Diagnostics 2.6.3

Start in **PC health**. You can check this PC, interpret findings, review repairs and prepare a support summary without an AI provider or an account.

## Find any tool

The sidebar lists every place in three groups. **Check and fix**: **PC health** (problems and how to fix each one), **Troubleshoot** (start from what you notice), **App crashes**, **Maintenance tools**, **PC details** and **Scan results** (every check with its raw output). **Watch live**: **Performance**, **Apps and processes** and **Network**. **Look back**: **History**. **All tools**, the optional **Ask the assistant** panel and **Settings** are at the bottom.

Select **All tools**, use **Search tools** in the title bar or press **Ctrl+K**. Open one of the six groups or search across all of them. Try “disk space”, “my PC is slow”, “battery health”, “end task” or “export report”. Use the arrow keys and Enter to open the highlighted choice. Escape closes the directory. **Show all matches** reveals the rest of a long search.

| Group | What you can find |
| --- | --- |
| **Check my PC** | Scan options, checklists and individual checks |
| **Fix a problem** | Symptom guides, app troubleshooting, findings and maintenance |
| **Explore my PC** | The seven health areas and their detailed views |
| **View activity** | Graphs, recordings, active connections and process controls |
| **Review and share** | Current results, explanations, saved sessions and report destinations |
| **Settings and help** | Display, privacy, automation, provider setup and keyboard shortcuts |

Choosing a tool opens its controls. Searching for a provider such as Ollama or ChatGPT opens its setup page and leaves the active provider unchanged.

**All tools → Check my PC → Individual checks** lets you pick a check, read its description and view an existing result or choose **Run check**. Look under an unavailable choice for its prerequisite. The direct shortcuts **Ctrl+Shift+Q** and **Ctrl+Shift+F** still start a quick or full scan.

## Choose a starting point

| I want to… | Choose |
| --- | --- |
| Check this PC | **Run quick scan** |
| See what a scan includes | **Scan options → View included and skipped checks** |
| Run a full scan | **Scan options → Run full scan** |
| Check specific items | **Scan options → Choose checks** |
| Find a problem by name | **Troubleshoot a problem** |
| Check free space and drive condition | **Explore PC details → Storage** |

The problem finder starts with slowness, crashes, internet and low storage. Select **All problems** to see the full list. Search always includes all 12 guides. Try “blue screen”, “Wi-Fi keeps dropping”, “battery dies” or “wakes at night”. Matching is local. Press Down to focus the first match and Enter on a guide to run its checks. **Ctrl+K** opens All tools from any main screen.

Before scanning, check whether the result will be saved and whether automatic safe fixes are enabled. Connectivity tests are off by default. **Test connection once** in the internet guide applies to that test only. The options screen lists which checks require extra permissions.

After a scan, **PC health** shows the verdict and the recommended next step. **Review findings** puts the highest-priority problem first. **Review skipped checks** explains missing evidence. **View results** opens individual measurements.

**Scan details** on PC health holds the other choices, including **Assessment details**, **All checks**, **Explain findings**, **Choose what to share**, the next scan and the troubleshooting guides. The recommended action stays at the top. Inside **Assessment details**, use **Checks and session tools** for the timeline, local notes, recording, sharing and an optional AI investigation.

**Ctrl+1** opens PC health, **Ctrl+2** Performance, **Ctrl+3** Apps and processes, **Ctrl+4** the assistant panel, **Ctrl+5** PC health's problems and **Ctrl+6** History. Settings apply as soon as you change them; an API key is saved with the **Save** on its own row. **Settings → General** contains Display and graphs, keyboard shortcuts and About. Use **Scans & privacy** for storage, startup, network tests and Quick Scan tasks. **Assistant** contains provider settings and cloud choices. **Automatic fixes** contains the two opt-in safe-fix policies. In **Scans & privacy → Choose Quick Scan tasks**, expand a category to change its selections.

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

### Explore PC health before or after a scan

Open **PC health → Explore PC details**. Each tile opens an inspection view. Live counters can start updating as soon as you open a graph. The assessment still depends on the checks you ran. An area with no scan can show current activity and still be unassessed.

| Area | What to inspect |
| --- | --- |
| **Performance** | **Activity** aligns resource graphs on one clock. Choose a logical processor to see its own trace. **Startup** shows distinct boots and recorded delays. **Apps** compares installed programs and Store packages. |
| **Hardware** | Inspect components, graphics and neural processors, power, problem devices, resource assignments and drivers. Choose a live adapter and engine by its monitored lifetime. A scan inventory and a live adapter can have the same name without being the same device. |
| **Network** | Inspect adapter, gateway, TCP and DNS evidence separately. Compare incoming and outgoing traffic. **Interfaces** includes local addresses, leases, DNS settings, HOSTS mappings and domain registration when reported. |
| **Storage** | Switch volumes to see their capacity and thresholds. Physical warnings and activity across all disks keep their own scope. |
| **System stability** | Select an incident interval to inspect nearby evidence. **Boot and sleep**, **Windows** and **Services** separate power events, image checks, scheduled tasks and startup policy. |
| **Windows Update** | Inspect failures and later installation attempts by package. Pending items and the restart checkpoint are independent. |
| **Security** | Review the three firewall profiles, antivirus providers, definition age and scan history. Some providers manage these settings separately. |

Expand **Checks for this section** to see exactly what is available. Selecting an available check group starts collection. The existing access, network and private-session rules still apply. A checklist keeps its original review path. **Recheck** for an area refreshes its rule sources, which can differ from the extra inventories in a section.

Select a measured item to open **Results**. Choose a group, search the displayed fields or page through a long list. Click a record to see its exact values, collection time and any earlier match. **Reveal local details** shows protected fields for that record. These values are excluded from ordinary search. **Raw** is a local disclosure and can include personal information. Large raw results are split at character boundaries so every source byte remains accessible.

**Same scan · related readings** opens a matching record when Windows supplies an unambiguous device or interface identity. The gateway can link to the interface that supplied it. A TCP connection or DNS request can use a different route. Selecting these links reads the existing scan.

In **Hardware → Battery**, select an installed battery for its full-charge capacity and design rating in mWh when the report includes both. The history below can combine several batteries. The charge percentage describes how full the battery was when checked. A new report resets the pack selection.

The comparison filter can show added, changed and removed items when the two complete inventories have compatible identities. With incomplete coverage, WFDiag can still show a change for an identified pair. It cannot establish removal from an incomplete list. Selecting a previous reference does not rerun anything.

## Troubleshoot one app

In **Processes**, select a running app and choose **Troubleshoot this app**. For an app that already closed, open **PC health → Troubleshoot a problem → All problems → Troubleshoot this app** and select a recent failure. **Collect Windows application events** refreshes the local evidence. The assessment works offline.

Read the times and versions in the event list. Windows can log a separate error report for the same crash. WFDiag counts those reports separately, removes repeated observations from overlapping scans and keeps different executable locations apart. Events without a reliable file location stand alone. A name match with a running process or a resource leader near a slowdown mark is only a clue.

With AI enabled, **Review app summary for AI** shows the question before you approve it. The question uses counts and evidence limits. Names, paths, process IDs, timestamps, raw events and version strings stay out of it. Approval starts a fresh conversation with tools and web searches disabled.

## Manage running apps

Start in **Processes**. Select a resource graph or a column heading to sort the list. The graphs show system activity and the measured process I/O rate. Hover over a reading for details. Process I/O includes file, network and device traffic. A dash can mean that a counter is still waiting for its second sample or that Windows withheld it.

- Open **View** to switch between **List**, **Tree** and **I/O**. Each remembers their column order, widths and sort. Open **View → Columns** to add a counter, move it or restore the defaults. Choose a refresh interval from 500 ms to 5 seconds. The default is one second. **Pause** stops live monitoring. **Refresh** requests a single reading while paused.
- Search by name or PID. Open **Filter** for state, owner, regular expressions and navigation between matches. An incomplete expression falls back to a literal match. Tree search keeps the parent path visible. Clear filters to collapse branches again.
- Select a row to see its parent, children, activity and **Exact values**. **Follow** keeps the app in view as the sort changes. **Pin process reading** holds the graph at a moment in time. **Follow current process** returns the graph to live readings. If Windows reuses a PID, the new process starts with a separate history.
- Use **Ctrl+N** and **Ctrl+P** to move through matches. **Ctrl+Space** tags or untags a selection. The check mark above the list toggles tags on all matching entries in expanded branches, including rows beyond the current scroll position. A row’s **•••** menu can also tag matching names or a branch, including descendants outside the current view.

### Review a change

Choose **Manage** or press **Ctrl+Enter** for one process. For a group, choose **Manage tagged** or **Manage process tree**. Check the names, PIDs, hidden targets and exclusion reasons in the review. Approval applies once to the eligible processes shown. Newly launched children cannot join an approved operation. WFDiag rechecks the identity, access and relevant state immediately before applying each change. **Stop remaining** cancels work that has yet to start.

Try **Close app** first when available. The app can prompt to save changes or stay open. WFDiag never escalates this to **Force end**. Force end requires a separate confirmation and can lose unsaved work. **Performance controls** changes priority, efficiency mode or the allowed logical processors in a supported processor group.

By default you can manage eligible interactive applications in your own Windows session. **Manage → Administrator mode** requires an elevated instance and a separate choice to enable it. It allows eligible apps from other users for this instance. WFDiag excludes itself, critical and protected processes, services and processes it cannot verify. **Realtime** priority is available for one individually selected process in administrator mode and requires another warning. It can make Windows unresponsive.

**Suspend** can leave an app unable to respond until you resume it. On normal exit or an administrator restart, review the apps this copy suspended. Choose **Resume and exit**, **Leave suspended**, or **Cancel**. If WFDiag cannot verify a requested resume it stays open. A crash or forced shutdown can leave applications suspended.

**Action results** lists the outcome for each target. A change is marked verified only after a separate observation. A close request can leave a save dialog open. Compare the time and number of processes still present before interpreting the memory and CPU bars. The first reading shows which processes remain and their memory use. CPU appears once a full interval falls after the action. Refresh once more if monitoring is paused. Working sets can include shared memory. Other activity can affect both readings.

### View sensitive details locally

Only a selected application owned by you in this session can offer **Inspect command line** or **Inspect environment**. These details can contain passwords or tokens. Choose a single environment variable or **Show command line** to display a value. Use **Hide private details** when finished. The view clears after a minute, on selection change, on leaving Processes or when the window becomes inactive. Administrator mode never expands this access. The inspector keeps these values out of Settings, scan history, reports, the assistant and the action log. Avoid sharing screenshots of a revealed value.

## Use a WindowsForum checklist

1. Choose **PC health → Troubleshoot a problem → Use a checklist**. Tick up to eight built-in checks, or paste a single line such as `WFDIAG/1 os_info,performance,logical_disk`.
2. Choose **Review checklist**. Check the names, permission requirements and storage notice. Unavailable checks and those needing additional privileges are skipped. **Copy checklist** copies just the version and check IDs.
3. Choose **Run local checks only** for a new scan without a connection test. If the list includes `network_path`, **Run with one connection test** separately approves the displayed destinations for that run. This choice does not change your saved preference or authorize repeated tests.
4. Review the findings and decide whether to use **Share or save**. No results go back to the helper automatically. A checklist cannot supply commands, links or arguments, elevate the app, request AI, or trigger automatic fixes.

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

The default assessment groups the most relevant result, confidence, evidence age and next step. It separates other critical findings and checks outside the selected scope. A previous reading after a failed recheck is historical. Choose **Show technical details** to see the evidence for each conclusion and direct links to collected task results. Use **Hide technical details** to return to the shorter explanation. WFDiag remembers your choice. Critical warnings, evidence limits and action approval stay visible.

- **Observed** means a check found a specific condition. Whether it caused the symptom still needs testing.
- **Possible contributor** marks a clue such as a short CPU spike or an event near the time of a freeze.
- **Needs evidence** explains why the conclusion is uncertain. A task may be unavailable, blocked by permissions or incomplete.

Select an area to inspect its readings. To collect fresh evidence, choose its **Recheck** button. When collection finishes, **View recheck results** opens the dated summary. Only the selected checks are refreshed. Use the title bar’s **Back** button to return to a previous task, volume or graph. A new scan starts a new navigation history. **Results** opens the individual tasks, including their raw output and errors. Review these locally before deciding what to share.

## See live connections (netstat)

Select **Network** in the sidebar, or the **Network connections** tab in **Performance**. You can also press **Ctrl+K** and search for `netstat` or choose **All tools → View activity → Network connections**.

The list starts automatically. It shows the current IPv4 and IPv6 TCP connections, listeners and bound UDP endpoints with their local and remote addresses, states, app names when available and process IDs. A dash means Windows did not provide a peer or owner. The app reads local Windows tables without sending network probes.

- Search for a name, IP address or port. Use `pid:1234` or `port:443` for an exact match. Combine terms to narrow the results.
- The table refreshes every two seconds while visible. **Pause** freezes it. **Refresh** or **Ctrl+R** requests one fresh table, including while paused.
- Choose **Graphs** to go back. Closing the view clears the table. It stays out of AI requests, saved scans and recordings.

### Read the graphs

**Compare activity** puts related resources on a shared time axis, with a separate labeled scale for each unit. **Single graph** focuses on the selected resource. The processor map uses only measured per-processor data. Choose a cell to inspect that processor. Changing a graph never starts a repair or an active network test.

When the assessment time is visible, **Pin scan time** moves the live cursor to that second. The scan can span multiple seconds. The live counters come from independent observations, and any gap at the selected time remains visible.

WFDiag keeps up to two minutes of in-memory process rankings while you use Processes. A system pin can show the five highest measured values from a separate process capture in the same second. Check the time and how many processes supplied the counter. GPU and NPU data can cover only a subset. Sorting on a device counter requests it across the inventory. If the pin has no matching capture, only the live list has readings. Selecting a past leader requires a current match on both PID and creation time.

Choose **Live Monitor**, or open **Live disk activity** in Storage. Use the resource picker above the graph. **Graph tools** offers a resource overview, peak selection and comparison. The title gives the selected resource, time, and whether the reading is live, paused or pinned. Use **30s**, **60s** or **2m** to change the window. Choose a resource tile to enlarge that trace. A gap means there is no measurement for that interval. A measured zero sits on the baseline.

- Click a point on the graph or move the time slider with the arrow keys. **Pin sample** holds the current observation. **Pin peak** takes you to the largest measured value in the visible window. Other tiles follow the same instant. If several captures occurred in the same second, use **Next** to cycle through them.
- **Return to live** follows incoming readings again. Pinning a graph leaves the sampler running. **Pause** in Live Monitor stops sampling. The app also suspends ordinary live charts when its window is inactive. Explicit recordings and pressure alerts have their own controls.
- **Show values** opens a selectable row for each available counter. With **CPU** selected you can inspect logical processors. With **Network** selected you can compare sent and received traffic on the same scale. A missing sensor or a counter still waiting for its baseline has no numeric value. Network and disk transfer rates use binary units. On a MiB/s scale, 1 MiB/s is 1,048,576 bytes per second.
- **Current processes** opens a separately timestamped list. Choose a process and switch the activity graph between CPU, memory, threads, handles and read or write rates. Use **Pin process reading** to hold that sample and **Follow current process** to resume. A graph starts only after Windows identifies this process lifetime. A reused process ID starts a new history. Process I/O includes more than disk activity.
- In **Settings → General → Display and graphs**, choose a favorite metric, show exact values by default, choose compact spacing or reduce graph motion. Windows motion and text-size preferences also affect the display. These choices do not authorize monitoring in the background, repairs or data sharing.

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

A low-power interval appears when the selected period includes both a confirmed sleep entry and its wake event. Select the interval to inspect the wake time. A boot between the two observations prevents WFDiag from drawing a continuous sleep interval.

**Activity over time** counts dated records. Each bar opens a window around the latest entry in that interval. A record can describe an action, a boot, a report or an observation. Several records can describe the same incident. Entries with only a date or an uncertain interval stay outside the graph.

The selected time stays above the results. A marked slowdown and the nearest observations before and after it get priority even in busy logs. The short view groups similar events. Expand it for individual times. The suggested check comes from visible evidence. If the logs are missing, collect them. If the checked period has no matching event, record the next occurrence.

**View source** opens the corresponding result for an event in the active scan. A date-only app installation or a driver version difference between observations has its own section. Timing alone cannot identify the cause. If the logs do not cover the selected period, a blank list cannot rule out a problem.

### Check an unexpected wake

Choose **Sleep and unexpected wake-ups** and look under **What we checked**. The guide reads recent Windows power events and distinguishes a confirmed return from a restart or an incomplete interval. Times in the interval summary are UTC. Choose **Show wake on timeline** to see nearby events in local time. Where available, Windows may identify a device or timer. An unknown source stays unknown. Note when you request sleep, then recheck after waking to see whether there was a short sleep or no confirmed entry. The guide makes no changes to power settings, device permissions or scheduled tasks.

Windows Update checks the System and Operational logs over a 30-day window. A later success needs to match the failed update. Earlier saved scans with only an aggregate success count have less evidence. Use Windows Update in Settings to check current availability.

## Try a step and verify it

Use the source link in **Findings** to inspect the reading before reviewing a change. Review includes what evidence can confirm the result. After a command, the result separates step statuses, an independent check and your feedback. When a check is repeated, the first verification stays available. A green count alone cannot verify the wrong service, device, network target or update package. Opening a tool and scheduling a test both need follow-up in Windows.

For a repair, **Continue to confirmation** opens a second review. **Cancel** exits without running it. The final confirmation names the repair or restart. Save open work before approving an irreversible change. A review can expire or become invalid if its evidence changes.

The result in **Findings** separates the command outcome from what the subsequent check found. Where comparable readings exist, it shows both values and times. For example, a 512 GiB drive can go from 24 GiB to 36 GiB free and still be below the 10% threshold. A gain of 12 GiB and a continuing low-space warning can both be correct. Other programs may have contributed to the change.

If the after value is unavailable, **Recheck without repair** asks for evidence. It never repeats the action. **Did that help?** records what you experienced. Choosing **Same** can coexist with a cleared rule. Resolve the session separately when you are satisfied.

1. Read the recommendation and its risks. A button labeled **Review** opens a preview. A repair still needs separate approval. When a step opens a Windows tool, you decide what to do there.
2. Save a short local note in **Session notes** about any changes outside the app. If Windows needs a restart, save your work and resume the session afterward.
3. Select **Recheck**. For actions with a source check, WFDiag can verify that the finding cleared, is still present or could not be checked. Opening a tool or completing a command alone does not establish that the issue cleared.
4. If a restart is needed, save your work and restart Windows. On a later boot, **Recheck after restart** offers the relevant checks from a retained session. You can defer the reminder. The app never repeats a repair as part of this follow-up. A passing check on the same boot can show that connectivity returned while a restart is still pending. Missing boot evidence leaves the restart unverified.
5. Try the original task again. Choose **Mark symptom resolved** only when the problem is gone. You can reopen the symptom later. If the problem persists, review the timeline and previous attempts before repeating a change.

**Last recheck** distinguishes collected, failed, timed out, skipped and inconclusive tasks. A failed reading can display its previous value and timestamp. Treat that reading as historical. Use **Retry disk check** or the corresponding retry button for fresh evidence. Only comparable checks can show a recovery.

**Did that help?** records how the original task went after the last recheck. Choose **Fixed**, **Better**, **Same**, **Worse**, **Came back** or **Haven’t tried yet**. View dated answers in **Session notes**. The answer leaves the measured result and any pending restart intact. You can mark the session resolved separately. **Came back** reopens a previously resolved symptom. Review the suggested observation before repeating a change.

With automatic scan saving and history retention enabled, the session is stored with the scan under current-user Windows encryption. Rechecks keep the original scan evidence for comparison. Resuming a regular session creates a fresh scan and carries forward the saved note, previous attempts and linked recording. A saved checklist opens for review instead. The Sessions view lists recent scans. History retains the full set allowed by your retention limit. Clearing History also clears those stored sessions.

### Open an earlier scan

Select a dated row in **History** to see the summary and comparison. Select **Timeline** to read events from that saved scan. Older records may have no timeline. **Session options** contains tags, reference choices, session notes and individual deletion. Opening a saved scan does not rerun it. Sharing from a History selection is available only when the current scan matches that saved entry.

### Keep a scan out of History or delete one saved session

With automatic saving and retention enabled, turn off **Save this scan to History** before starting a new scan. This choice covers the new scan, notes and rechecks. Rechecking the previous scan leaves the choice in place. Once the new scan starts, even if you then cancel it, the following new scan uses your saved preferences.

In **History**, select the session, choose **Delete this session** and confirm its timestamp. **Cancel deletion** keeps it. Deleting a known-good scan removes its reference and prompts you to choose a replacement. Deleting the active session leaves its diagnostic results visible in this window. Other saved sessions, including information already copied into a separate resumed session, remain intact.

These controls affect local History. They leave exported files, clipboard copies, previously sent messages and the action audit log alone.

### When a saved scan is missing

Open **History** and check the available and unreadable counts. **History tools → Verify saved scans** reads the original files again and refreshes the list, even after you restore a file with its original date. It leaves the saved scans, labels, tags and notes unchanged. **Cancel verification** stops after the current file and keeps the previous list.

If a scan still cannot be opened, try the Windows account that saved it. Verification cannot repair corrupted data or decrypt another account's scans. **Clear history** permanently removes both available and unreadable records. Check both counts before confirming. **Cancel** is the default.

If Windows cannot delete every scan, let History refresh before editing the open session. If a file is still in use, close the program using it and select **Retry session recovery** in Diagnostics or **Refresh** in History. WFDiag checks the scan ID and capture time before restoring notes, attempts and any attached recording. You can still stop a live recording. To discard a saved recording, wait for the session to reopen and choose **Discard recording** again.

## Compare with a working PC state

When the PC is working well, save a scan. In **Session notes**, choose **Use original scan as known good**, or select an earlier scan in **History** and mark it there. This references the original measurements, even if the session was later rechecked. **Clear known-good reference** removes that choice without deleting the scan. The reference never extends the retention period.

New assessments use the known-good reference or the most recent comparable scan. Resuming a specific session compares with that session, even when a different scan ran more recently. The comparison identifies both readings and reports missing coverage. A change in free space or a driver version is only an observation.

To inspect a change, select an older scan in **History** and expand the changed check. The comparison shows the first 12 differences and counts any others. Long values have a shortened preview. Use **Back** and **Next** under **Previous** or **Current** to read the original output. Each side has its own page controls.

**Newly collected** means the check returned a usable reading. An inconclusive result remains a gap even when the Windows command completed. For hosts files, WFDiag matches each address and hostname before comparing changes, including names with both IPv4 and IPv6 addresses. A changed address shows the hostname and its position in each scan.

**Timeline** shows typical startup times when there are six distinct measured boots. Battery trends require matching pack identity and design capacity on separate days. Current charge describes how full the battery is now. Full charge capacity describes how much it can hold. Recurring pressure compares separate recordings for each measured resource. A recording carried across resumed sessions counts once. Select the symptom again if there is too little evidence.

### Where did my free space go?

Select a volume to inspect free and used space. The arc fills with **used** space. Its center shows the amount and percentage **free**. The tick marks the free-space threshold. **Exact values** shows the byte counts. **Scan values** and **Live volumes** switch between the diagnostic snapshot and the latest Windows volume sample when both exist. Each source keeps its own timestamp.

**Disk active time**, **Disk latency**, **Disk reads** and **Disk writes** cover all physical disks together. Selecting a drive changes the capacity meter only. Open **Device details** for reported physical status and any available temperature or wear measurements. A verified mount belongs to the time of that disk check. A missing health report is unverified. A failure warning takes priority over cleanup, even if a volume has plenty of room.

A partition strip shows the positions Windows reported up to the last recorded partition. Expand it for offsets and sizes. A gap in the strip means the layout did not identify a partition there. Do not assume those bytes are free to use.

Run **Low disk space** with a previous saved scan or known-good reference. The storage comparison ranks categories by growth on a matching volume, device identity and capacity. A reused letter alone is insufficient. It skips missing, inaccessible and partial measurements. **Review storage breakdown** opens the collected result. Categories can overlap, and measured growth can include files you want to keep. The comparison deletes nothing.

Each comparison shows when the disk readings were taken. An unrelated recheck leaves those times alone. After a partial or failed measurement, a value labeled **Historical** comes from an earlier check. Older records may say **Measurement time unavailable**.

## Record an internet dropout

Choose **Live Monitor → Record → Internet dropout**. Opening the panel does not start recording or grant permission for repeated tests.

The **Network** area reports adapters, gateway ping, external TCP and DNS independently. An adapter can be connected while the external stages remain unverified. The dropout chart groups results into ten-second intervals. Select an interval to inspect the counts, including missing readings. A local recording shows only the adapter row.

From **Internet or Wi-Fi**, choose **Record an internet dropout** to focus the connection controls. **Record a slowdown** opens the performance controls instead. These shortcuts start no recording or connection test. Choose **Back to PC health** or **Back to app assessment** to return to the same case. If a different scan replaces the case, the shortcut expires. Returning does not stop a running recording. Use the recorder’s Finish or Discard button to end it.

In **Live Monitor**, find **Record an internet dropout** and choose **Record locally**. Keep the window visible during a call or game. WFDiag checks Windows adapter status every five seconds for up to two minutes. Select **Mark interruption** when the connection drops, then **Finish dropout recording**. Compare readings before and after each mark. A missing reading leaves that interval uncertain.

For additional evidence, choose **Review repeated tests**. **Allow for this recording** permits up to 12 rounds, no more than once every ten seconds. Each round can ping the IPv4 default gateway twice, connect to 1.1.1.1 and 8.8.8.8 over TCP port 443, and look up www.msftconnecttest.com. Destinations can see your network address. WFDiag sends no report. Neither **Test connection once** nor the general connectivity setting grants this permission.

A change in adapters or gateway availability points to a local change. If internet connections keep answering while DNS stops answering, investigate name resolution. A router can ignore pings during a working connection. Brief interruptions can fall between samples. Pausing, minimizing, hiding or locking stops this recorder. Results stay in memory, separate from scan history and exports. **Cancel dropout recording** and **Discard dropout recording** remove them.

## Record an intermittent slowdown

Choose **Live Monitor → Record → Slowdown**. While a recording is active, its elapsed time and **Stop** action stay above the open page. Open the same recording from **Record** to review the summary.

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

In PC health, open **Scan details → Share or save** and select a destination. In the preview, open **Included** to change the sections. Public and Support leave out raw output, error text, computer and account names, network addresses, private paths, serial numbers, local notes, recordings and AI conversations. Review even the selected categories, since a symptom or attempted repair may itself be sensitive.

Choose **Edit forum post** to enter a short title, optionally select when the problem started and how often it happens, and choose individual steps or verified changes. The draft suggests a question for your symptom. Removing the Symptom section removes the custom title, timing and symptom-specific question. The text you type in the title will be shared, so leave out identifying information. **Update preview** lets you check the final text.

**Reply to a thread.** Choose **Preview forum update**. **Latest results** includes the newest recheck and the steps that led to it, even on the first follow-up. In **Edit forum post**, choose **Since original scan** for this session or select a specific checkpoint for later changes only. **Since linked session** is available while the original linked session remains in History. Select **Update preview** to check the exact draft. Only selected public sections contribute new attempts, verified findings, limits on the evidence and your symptom feedback. Excluding Symptom also excludes the answer. The title, local note, private values and AI conversations stay out. **Copy forum update** puts the reviewed text on the clipboard. Paste it into the existing thread yourself. This action never posts or opens the browser.

The preview shows the content prepared for the destination. For a package or email use **Next document** to inspect each part. Longer files have additional pages. The forum action copies the reviewed post and opens the new-thread page. Email opens a draft and copies the report for pasting. You still decide whether to post or send. Cancelling the review writes nothing.

For an existing report, check the path in the preview before choosing **Replace this file**. A support package creates JSON, TXT and HTML files. The preview lists any existing files and offers **Replace listed files and save**. To keep the originals, cancel and choose a different name. If a file appears or changes during review, check the folder and start the export again.

## Optional assistant

### Run a scan or plan a task

- If **Ask AI** offers a Full Scan, reply **Yes** or choose **Approve Full Scan**. WFDiag runs the scan and brings your original question back with the completed assessment. **No** or **Not now** dismisses the offer. These replies stay on this PC. An offer expires when the underlying scan changes.
- To request a scan directly, type “Run a Full Scan” or “Run a Quick Scan.” WFDiag prepares a local review without sending that request to a provider.
- For a sequence, type a message such as “Check free disk space and memory, then open the performance graphs and save a report.” Send it normally or choose **Plan** beside Send. Plan works with text-only models too. A planning request includes your message and a numbered list of built-in choices. Leave out passwords, tokens and personal details.
- Review the proposed checks and their order before choosing **Start plan**. A plan can contain up to eight steps. Individual checks can update the current scan. A new Quick, Full or guided scan replaces the current results. The review shows the storage choice. Plans and approved Full Scans do not start automatic repairs.
- WFDiag runs consecutive approved checks together and pauses for decisions. A connection test requires a separate choice in a plan. A repair uses the normal repair review. For process changes, private details, saving, sharing or settings, use the controls that open. Choose **Return to plan** and **Continue after review** when finished. A manual step is recorded as unverified.
- Choose **Skip step** where available, or **Stop plan** to prevent additional steps. An already approved action can still finish. Use the scan or action controls to check its status. **View current readings** opens the detailed results. **Back to chat** keeps the plan summary in the current conversation.

If a model cannot identify suitable steps, name the check or screen as it appears in **All tools**. WFDiag accepts only built-in choices. It does not run arbitrary commands supplied in chat.

### Remember a sharing choice

Select **Don’t ask again for this provider and destination**, then **Send and remember**. The saved choice covers future chats, plans, reports, diagnostic analysis and summaries for that destination, including after restarting WFDiag. It can include new diagnostic data. A different provider or endpoint prompts again. Saving a new approval replaces the previous one.

In **Settings → Assistant**, turn **Remember AI sharing approval** off and save to forget the approval. Turning it on preselects the checkbox at the next review. You still choose whether to send that request. **Send once** and **Cancel** do not authorize a new destination. The cloud fallback policy, connectivity permissions, repairs, process controls and exports stay separate.

### Ask about scan results

**Explain locally** and **See readings** return to the current scan without sending a question. A response can display the scan and recheck times that were available when that turn began. Review the provider, destination and scope before sending. The time label identifies available evidence. It cannot tell you which individual readings a model used.

**Explain simply** shows the built-in explanation on this PC, even when an AI account is connected. It does not check providers, send a request or reset your conversation. Choose **Back to PC health** to return.

For a second opinion, open **PC health → Scan details → Explain findings**. Choose **Review AI question** for a short explanation or **Investigate** for a broader assessment. Check the provider, destination, model when available and the proposed question. A local endpoint can use a cloud model. With a remembered approval, **Ask AI about this scan**, **Investigate** and **Ask AI about this app** can start a new summary-only conversation immediately when the destination matches.

The preview puts the most important finding first. It can include relevant readings such as the percentage of free space or CPU use at the time of the scan. **Investigate** shows a wider selection of findings and counts diagnostic tasks separately from the issue rules they help assess. One task can supply evidence for several rules. An unassessed rule means WFDiag lacks the evidence to decide.

Cancel to keep your current conversation. **Send once** starts a new conversation with the reviewed summary and built-in instructions. Previous messages, local notes, device and process names, raw diagnostics and recordings stay out of the summary. Follow-ups use that same summary and your conversation. Tools and web searches stay off. To discuss new readings, review the updated findings again. **New conversation** returns to ordinary chat.

WFDiag waits for the first explanation before displaying it. It checks for common problems in English replies, including a claim that no scan was supplied, an invented drive letter or advice to delete files. If it detects one, it shows a **Built-in WFDiag assessment** based on the same reviewed findings. Only the displayed answer carries forward into follow-ups. These checks can miss mistakes, so verify recommendations against the readings in PC health.

Ordinary chat can use read-only tools to retrieve diagnostic data, including local identifiers. Remote chat, reports, issue ranking, fix plans and individual interpretations show a review of the provider and data categories unless you have remembered that destination. Provider usage can incur charges. Auto retries still follow the separate saved cloud fallback policy. A user-configured server can forward data elsewhere.

While a scan or its assessment is in progress, the assistant can answer general questions without mixing readings from different scans. For a question about this PC, wait for the assessment to finish. The live-stats tool reports when monitoring is paused or its last sample is more than five seconds old. It never resumes monitoring on its own.

### Test the installed Windows AI model

In the signed Store app, open **Settings → Assistant → Set up a provider → Windows AI (on device)**. Prepare the model if Windows asks. **Test Windows AI locally** uses a fixed arithmetic question, even when another provider is preferred. It records the reported model, time to first text and total time including loading. If the model delivers only a final response, the first-text time can equal the total. You can cancel. The test cannot provision components or use another provider. It reads no chat, scan or response cache. A success confirms this request only. If Windows does not identify the model, the app cannot establish that Aion supplied the answer.

### Set up a local model

In an empty **Ask AI** conversation, choose **Set up Ollama**. The app checks local resources, checks for a running local server, and offers an existing supported model or a small download. An NPU is optional. Review the selected model, size, package terms and changes to settings before confirming.

- If needed, setup uses Windows Package Manager to install the exact Ollama package. The default Windows install needs at least 4 GB before model files. See [Ollama on Windows](https://docs.ollama.com/windows).
- The two options are [Qwen 2.5 1.5B](https://ollama.com/library/qwen2.5:1.5b) and [Qwen 2.5 3B](https://ollama.com/library/qwen2.5:3b). Actual memory and disk use vary. If Ollama is already installed but stopped, open it from Start and retry.
- Setup uses the local server at `127.0.0.1:11434`. It checks the model list and requests a load with an empty prompt. Only after verification does it select Ollama, enable AI and turn off web grounding.
- During setup, **Cancel setup** stops the request. Completed installations and partial downloads may remain. **Undo selection** restores the previous assistant choices while the success message is open. You can also switch providers in Settings. Manage the downloaded model in Ollama and the installed program in Windows.
