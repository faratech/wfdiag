# Microsoft Store Release Notes

## Version 2.6.4

- A simpler PC health home. It says in plain words what needs attention, what looks good and what was not checked, and offers the one fix that fits each problem.
- Fixes ask once. The confirmation names what will change, such as “Delete temporary files”, and afterwards shows what happened with a way to check again.
- A sidebar that lists every place, grouped as Check and fix, Watch live and Look back.
- Performance brings the live graphs, apps and processes, and network connections together under tabs, with the apps using the most right now at a glance.
- History shows what changed since an earlier scan or your “normal” one: new, got worse, got better or fixed.
- The assistant opens in a panel beside the page you are on. With Claude Code or Codex it now offers a Full Scan when only a Quick Scan was run, and no longer shows the program’s own settings notices in its answers.
- Settings apply as you change them. API keys keep their own Save button.
- Scan options are one click from PC health after a scan.
- Safer by default: Windows system tools are always found through the operating system, not through environment settings, and Clean temp files only runs in a folder named Temp.

---

## Version 2.6.3

- Find a guide by typing a symptom such as “blue screen” or “battery dies”. PC health explains the most relevant result, when it was measured and what to try next.
- Troubleshoot a running program or recent crash. Check sleep and wake events, compare storage use and look up changes around an incident.
- Mark a slowdown or internet interruption during a short recording. Connection tests need separate approval.
- Keep one scan and its rechecks out of History, delete one session or compare against a known-good scan.
- Review WindowsForum checklists before running them. Preview what you share and include only the steps and results you choose.
- Read a built-in explanation offline, even when an AI account is connected. You can review a separate request and its destination before sending it.
- See elapsed time and which check is taking the longest. Retry incomplete checks without repeating successful ones. Stopping a scan keeps your previous results.
- PC health distinguishes the quick Windows image check from the deep scan and explains when the results disagree.
- History shows how many saved scans could not be opened. Use Verify saved scans to refresh the list after restoring files. Your original scans stay unchanged.
- Rechecks and summaries distinguish a verified result from an earlier success that could not be confirmed again.

---

## Version 2.5.0

### What's New

**An AI Assistant That Actually Runs Diagnostics**
- Ask anything — the assistant now decides which diagnostics to run, runs them itself, and answers from the real data
- Watch it work: live activity chips show every check it runs, with the raw results one click away
- Streaming responses with a Stop button, multi-turn conversations, and safe read-only access

**Bring Your Own AI — Seven Providers**
- New: Anthropic Claude and Google Gemini (native), Ollama (auto-detected), and any OpenAI-compatible endpoint (OpenRouter, Groq, …)
- Joining the existing OpenAI, Foundry Local, and on-device Phi Silica (Store version, Copilot+ PCs)
- Per-provider API keys stored in Windows secure storage; Auto mode always prefers local AI first

**One-Click Scan Report**
- "Explain this scan" turns any completed scan into a health report: verdict, top issues, what changed since your last scan, and what to fix first

**Smarter Analyses**
- Cloud models now see the full diagnostic data instead of a heavily trimmed excerpt

### Requirements
- Windows 11 for full functionality
- Copilot+ PC and the Microsoft Store version required for on-device AI (Phi Silica)
- Free local AI: Foundry Local or Ollama; cloud AI: OpenAI, Anthropic or Gemini API key

---

## Version 2.4.0

### What's New

**Scan History Becomes Drift Analysis**
- Side-by-side before/after view for every changed diagnostic, with field-level change highlights
- Search your scan history by label, date, or machine
- Label scans ("baseline", "after update") right from the History screen
- Flaky-task badges show how often a task failed across recent scans

**System Tray**
- New tray icon with Show/Hide, Quick Scan, and Exit
- Optional "Close to tray" mode keeps diagnostics a click away

**Three AI Providers, Clear Status**
- On-device Phi Silica (Copilot+ PCs, Store version), Foundry Local (free local AI server), or OpenAI cloud
- The AI screen now explains exactly which providers are available and how to enable the rest

**Quality**
- New automated test coverage for AI routing, issue detection, fix safety, and scan comparison
- Updated AI client libraries and dependency cleanup

### Requirements
- Windows 11 for full functionality
- Copilot+ PC and the Microsoft Store version required for on-device AI (Phi Silica)
- Foundry Local (free) or an OpenAI API key for AI features on any PC

---

## Version 2.3.0

### What's New

**A Faster, More Polished App**
- Command palette (Ctrl+K) and keyboard shortcuts for everything
- Modern custom titlebar, taskbar scan progress, and scan-complete notifications
- Refined visuals: loading skeletons, clearer empty states, accessible controls

**Smarter Scanning**
- Stop a scan and immediately start another (previous versions could lock up)
- Per-category progress while scanning

**Local AI Without the Store**
- New Foundry Local support: free, fully local AI analysis on any PC — no API key, no cloud

---

## Version 2.1.5

### What's New

**Smarter On-Device AI (Phi Silica)**
- AI now intelligently selects which system diagnostics to run based on your question
- Ask about your "computer model" and it automatically checks system info
- Ask about "security" and it runs firewall and service checks
- Faster responses with optimized context handling

**Improved Cloud AI**
- Upgraded to latest GPT-5.2 model for better system analysis

**Bug Fixes**
- Fixed AI displaying incorrect diagnostic information
- Improved response accuracy and relevance

### Requirements
- Windows 11 for full functionality
- Copilot+ PC required for on-device AI features (Phi Silica)
- OpenAI API key optional for cloud-based AI analysis

---

## Version 2.1.4

### What's New
- Phi Silica integration for Copilot+ PCs
- On-device AI analysis using NPU
- No internet required for local AI features

---

## Version 2.1.3

### What's New
- ARM64 native support for Windows on ARM devices
- Improved system detection and diagnostics
- Performance optimizations

---

*For detailed technical changelog, visit: https://github.com/faratech/wfdiag/releases*
