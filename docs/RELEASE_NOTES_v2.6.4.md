# WindowsForum Diagnostics 2.6.4 release notes

## What changed since 2.6.3

The app is easier to use. PC health tells you in plain words what needs attention, what looks good and what was not checked, and every place in the app is one click away in the sidebar. Detailed readings are still there when you want them.

WFDiag keeps the same **53 diagnostic checks**, **37 issue rules** and **29 remediation actions**. What changed is how you find a problem, fix it and see what changed.

## Get the update

- **[Microsoft Store](https://apps.microsoft.com/detail/9nj59rh053pv)** is the recommended way to get Microsoft-signed updates and the required runtime. Store rollout timing can differ from GitHub.
- **[Download x64](https://github.com/faratech/wfdiag/releases/download/v2.6.4/WindowsForum_Diagnostics_2.6.4_x64.zip)** for Intel and AMD PCs or **[download ARM64](https://github.com/faratech/wfdiag/releases/download/v2.6.4/WindowsForum_Diagnostics_2.6.4_arm64.zip)** for Windows on Arm. Extract the ZIP, follow `README.txt` and run `wfdiag.exe`.

The ZIPs support Windows 10 and 11 and require Windows App Runtime 2.6.4 or later in the same 2.x family. The [unsigned MSIX bundle](https://github.com/faratech/wfdiag/releases/download/v2.6.4/WindowsForum_Diagnostics_2.6.4.msixbundle) is the Store submission package. Direct installation requires a signed package.

## Find a problem and fix it

- **PC health** leads with a headline such as “1 thing needs your attention”, then lists each problem with what it means for you and the one fix that fits. Areas that passed are shown under **Looks good**. Checks that did not run are said once, with the reason. A scan with only informational findings no longer says the PC looks healthy.
- **Fixes ask once.** The confirmation names the consequence in its button, for example “Delete temporary files”. Afterwards the result shows what changed and offers **Check again**. Force end and Realtime priority for a process still ask a second time.
- **Scan options** sit beside **Scan again** after a scan, so a Full Scan or a chosen set of checks is one click away.
- **Technical details** stay one click away on each problem, and **All checks** and **Skipped checks** show the full results.

## Find your way around

The sidebar lists every place at once, in three groups: **Check and fix** (PC health, Troubleshoot, App crashes, Maintenance tools, PC details, Scan results), **Watch live** (Performance, Apps and processes, Network) and **Look back** (History). **All tools**, **Ask the assistant** and **Settings** are at the bottom, and Ctrl+1 to Ctrl+6 still work.

**Performance** brings the live graphs, **All apps and processes** and **Network connections** together under tabs. The overview lists the apps using the most right now. Network connections show what a program is connected to, in plain words, before the technical columns.

## See what changed

**History** compares a saved scan with an earlier one, or with the scan you marked as your normal, and lists what is new, what got worse, what got better and what was fixed.

## The assistant and settings

- **The assistant** opens in a panel beside the page you are on, so you can ask about what you are looking at. On a narrow window it takes the whole content area.
- With **Claude Code** or **Codex**, which cannot run WFDiag’s tools themselves, an answer based only on a Quick Scan now ends with an offer to run a Full Scan. WFDiag asks you first and runs it. A notice the program prints about its own settings no longer appears at the top of the answer.
- **Settings** apply as you change them, with no Save step. Each API key keeps its own **Save** button and is stored with Windows DPAPI.

## Safer by default

- WFDiag finds Windows system tools through the operating system. An environment setting can no longer point it at a different program, including when the app runs as administrator.
- **Clean temp files** only empties a folder named Temp, and says so when your temp setting points somewhere else.
- A free-text field from the list of installed updates no longer goes into a WindowsForum search.
- Smaller fixes: a failed attempt to repair an unreadable settings file is retried instead of being treated as done, Windows Update reset leaves its cache alone when the service will not stop, sizes just under 1 GB read correctly, and several buttons that assistive technology could not tell apart now have distinct names.
