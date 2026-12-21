# WF Diagnostics v2.6.4 - WindowsForum Diagnostic Tool

[![License: CC BY-NC-ND 4.0](https://img.shields.io/badge/License-CC_BY--NC--ND_4.0-lightgrey.svg)](https://creativecommons.org/licenses/by-nc-nd/4.0/)
[![Version](https://img.shields.io/badge/version-2.6.4-blue.svg)](https://github.com/faratech/wfdiag/releases)
[![Platform](https://img.shields.io/badge/platform-Windows-lightblue.svg)](https://github.com/faratech/wfdiag)
[![Security](https://img.shields.io/badge/security-hardened-green.svg)](https://github.com/faratech/wfdiag)
[![AI](https://img.shields.io/badge/AI-Hybrid-purple.svg)](https://github.com/faratech/wfdiag)

A Windows diagnostics application written in Rust. It combines native system checks, live monitoring, issue detection and guided remediation, encrypted scan history, process inspection, and an optional multi-provider AI assistant.

The UI is a **native WinUI 3 shell** (`apps/wfdiag`, binary `wfdiag.exe`, built on `windows-reactor`). It is a thin host over the framework-neutral engine crates in `crates/`. The original Tauri v2 + React shell was deleted on 2026-09-23 after the 2026-09-01 cutover; see `docs/REACTOR_MIGRATION.md` for the migration record.

## 🚀 Key Features

### **Core Capabilities**
- **53 diagnostic tasks** across system, hardware, storage, network, security, software, logs, graphics, drivers, performance and debugging. <!-- wfdiag-tasks -->
- **Guided checks** for 12 common symptoms, plus a complete inventory. <!-- wfdiag-guides -->
- **PC health** with seven areas, a suggested next check and technical details on demand
- **Live Monitor** with two-minute recordings, optional capture while minimized, comparisons around each slowdown mark and optional pressure alerts
- **Encrypted Scan History** protected for the current Windows user with DPAPI
- **37 deterministic issue rules** with explicit verified, detected and unknown outcomes. <!-- wfdiag-rules -->
- **Tiered Remediation** with backend-enforced confirmation for repair operations
- **Safe-fix automation** (opt-in, off by default): one-click safe fixes run after each scan or on demand ("Fix safe issues now"); repairs always wait for your confirmation
- **Optional assistant actions** can run eligible safe fixes with your permission. Each issue recheck reports whether the issue cleared, is still detected, or could not be verified.
- **Root cause first**: symptoms rank below the issue they follow from and say so; unverified checks can be re-collected with one click; every action and automation decision lands in an audit trail (`%LOCALAPPDATA%\WFDiag\logs\actions.jsonl`)
- **Scan History & Comparison** with a known-good reference and boot, battery and recurring pressure trends
- **[Processes](docs/TROUBLESHOOTING.md#manage-running-apps)** with live graphs, a continuously scrolling table, Tree and I/O views, and reviewed changes for individual apps, tagged sets or a process tree
- **Multiple Export Formats** (JSON, text, HTML, and forum-friendly text)

### Troubleshoot your PC without setting up AI

Select **All tools** below History or press **Ctrl+K** to [find a tool](docs/TROUBLESHOOTING.md#find-any-tool). Browse by task or type a phrase such as “my PC is slow”. Selecting a search result opens the controls for that task.

1. In **PC health**, select **Run quick scan**. Use **Scan options** for a full scan or to choose individual checks. Turn off **Save this scan to History** to keep one scan and its rechecks out of History.
2. For a specific problem, select **Troubleshoot a problem**. Search for a symptom, browse **All problems**, or review a helper’s WindowsForum checklist. Opening a checklist never runs it.
3. Choose **Explore PC details** to inspect performance, hardware, network, storage, stability, updates or security. Select **Storage** to inspect drive conditions without starting a scan.
4. After a scan, follow the recommended step. Expand **Scan details** for the other tools. **Assessment details** shows the evidence, and **Share or save** lets you review a report before sharing it.
5. Use **Live Monitor → Connections** for a live, searchable netstat table with owning apps and process IDs. Use **Live Monitor → Record** for intermittent slowdowns or internet dropouts. **Processes** shows which apps are active. **History** lets you open and compare saved sessions.

For one program, choose **Troubleshoot this app** from its process details. For a connection issue, **Record locally** reads local network state. Repeated tests require separate approval.

If a scan seems stuck, check the elapsed time and longest running check. After it finishes, retry incomplete checks without repeating successful ones. Find **Verify saved scans** in **History → History tools**.

See the [troubleshooting guide](docs/TROUBLESHOOTING.md) for examples, privacy details and limitations.

### **Optional AI Assistant** 🧠
- **Local and self-hosted options** include Windows AI in the Store build, Foundry Local, Ollama and custom OpenAI-compatible servers.
- **ChatGPT plan:** Native browser sign-in, account-specific models, protected renewable sessions and streaming AI workflows. See [ChatGPT plan setup](docs/CHATGPT_PLAN.md).
- **Subscription bridges:** Codex CLI and Claude Code CLI use their own installed sign-in; the CLI bridges do not extract or store the CLIs’ subscription tokens
- **Cloud APIs:** OpenAI, Anthropic, Gemini, and DeepSeek with per-provider keys stored outside `settings.json`
- **Privacy controls:** WindowsForum network grounding is opt-in, and local-to-cloud fallback follows the saved Ask/Allow/Never policy
- **Explain simply** shows the built-in answer offline. **Review AI question** and **Investigate** let you review a separate summary before sending it. Only sending starts a new conversation, with no diagnostic tools, raw evidence or previous messages.
- **Set up Ollama** checks resources, asks before installation or download and tests a small local model before selecting it. Switching back leaves installed files intact.
- **Ask AI** accepts direct requests such as “Run a Full Scan.” Reply **Yes** to a Full Scan offer to continue your original question with the new evidence.
- **Plan** turns a task into up to eight steps to review. Consecutive approved checks run together. WFDiag pauses for permissions, repairs and hands-on controls, then shows the outcome of each step.
- **Review before sending** shows the provider and data categories. Choose **Don’t ask again for this provider and destination** to remember one approval. Turn off **Settings → Assistant → Remember AI sharing approval** to forget it. Cloud fallback and actions have separate controls. See [Ask AI and plans](docs/TROUBLESHOOTING.md#optional-assistant).

### **Security Architecture** 🔒
- Diagnostic subprocesses use a closed command allowlist, validated arguments, hidden windows, and timeouts
- AI chat tools are read-only; repairs always execute through the separate remediation catalog
- Scan history uses current-user DPAPI protection and atomic file replacement
- API keys use one DPAPI entry per provider, are stripped from `settings.json`, and are never returned to the UI
- Export destinations go through a shared path policy; external links resolve from a closed enum, never a URL string crossing the UI boundary
- Repairs execute only through `wfdiag-native-remediation`'s action broker, which enforces the Repair-tier confirmation itself

## 📋 Diagnostic Categories

The [diagnostic task catalog](crates/wfdiag-native-diagnostics/src/catalog.rs) lists the available checks. One task can supply evidence for several [issue rules](crates/wfdiag-native-issues/src/issue_catalog.rs).

## 🛠️ Architecture

One Cargo workspace: framework-neutral engine crates plus one shell that only drives them.

```
apps/wfdiag  (SHIPPING)
native WinUI 3 / windows-reactor
        │
        └──────────────┬──────────────
                       │
              crates/wfdiag-app
   AppService { start, snapshot, dispatch, drain, shutdown }
        ports + domain state machines + headless tests
                       │
 ┌─────────────────────┴──────────────────────────────────────┐
 │ crates/wfdiag-native-*                                     │
 │  core        error, timestamps, atomic writes, WMI         │
 │  diagnostics task catalog + Windows collectors             │
 │  monitor     live CPU/mem/disk/net/GPU/NPU (cfg(windows))  │
 │  issues      catalog, detectors, projection, fix plans     │
 │  remediation action broker = the only execution path       │
 │  history     DPAPI-encrypted scan store + comparison       │
 │  export      renderers + path policy + URL policy          │
 │  settings    settings doc + per-provider credential store  │
 │  system / update / projection / ui-core                    │
 │  ai-provider / ai-chat / ai-report / ai-analysis / phi     │
 └────────────────────────────────────────────────────────────┘
```

Engine crates build and test on Linux with no Windows and no GUI (CI job `rust-portable`);
`wfdiag-native-monitor` is the one `#![cfg(windows)]` crate. See `CLAUDE.md` for the full map.

## 📦 Installation & Usage

### **Prerequisites**
- **Windows 10/11** on x64 or ARM64
- **Rust MSVC toolchain** (pinned in `rust-toolchain.toml`) and Visual Studio C++ build tools
- **[Windows App Runtime 2.6.4](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/downloads)** or later in the same family (minimum framework version 2.6.4.0) for the framework-dependent ZIP. The Store installs the dependency. Self-contained direct builds include it. <!-- wfdiag-runtime -->
- **Optional Windows AI** requires the registered Microsoft Store build and a compatible Windows 11 device. Windows checks hardware, policy and AI component availability.

### **Development Setup**
```bash
git clone https://github.com/faratech/wfdiag.git
cd wfdiag

# Native shell (the product) — Windows, x64 or ARM64
cargo run   -p wfdiag --target x86_64-pc-windows-msvc
cargo build -p wfdiag --release --target aarch64-pc-windows-msvc

# Engine crates: build and test anywhere, no Windows required
cargo test --workspace --exclude wfdiag
```

The [Store workflow](.github/workflows/build-and-publish-store.yml) packages
`wfdiag.exe` for x64 and ARM64. Microsoft signs the Store-delivered package.
The [readiness manifest](reactor-baselines/manifest.json) pins the shared Windows
App Runtime dependency. For direct installer builds and the checks required
before distribution, see [packaging](scripts/README.md#direct-packages)
and [clean-machine validation](docs/validation/clean-machine-protocol.md).

## 🎯 Application API

The native shell drives the engine through one facade — `AppService::dispatch(AppCommand)` in
`crates/wfdiag-app` — and reads `AppEvent`s back from `drain()`. The command surface is
listed below for reference.

### **Core Diagnostics**
- `start_diagnostics(task_ids)` - Begin diagnostic session
- `run_diagnostics_parallel(task_ids)` - Batch execution (5 concurrent)
- `detect_issues()` - Return detected and unverified checks
- `action_prepare(...)` / `action_approve(...)` - Stage a remediation proposal, then execute it
  through the action broker (Repair tier requires explicit confirmation, enforced in the broker)

### **AI & Analysis**
- `ai_get_status()` - Probe configured/local AI providers
- `ai_chat_send(...)` / `ai_chat_cancel(...)` - Start or cancel a streamed assistant turn
- `ai_chat_get_history(...)` - Rehydrate a conversation after navigation
- `ai_generate_report(...)` - Generate the dedicated scan report

### **Data Management**
- `save_current_scan(results)` - Store encrypted scan results
- `compare_scans_summary(...)` / `get_scan_task_diff(...)` - Lazy scan comparison
- `AppCommand::Processes` - Live process views, private local inspection and reviewed actions through the native service
- `export_results(format)` - Export as JSON/Text/HTML

## 🧠 AI Capabilities

For on-device inference, open **Settings → Assistant → Set up a provider → Windows AI (on device)**.
If components are missing, select **Prepare on-device AI** and review the possible download.
You can cancel and retry. Preparation leaves your preferred provider unchanged.
When Windows reports readiness, choose **Use as active provider** and save.
A runtime that reports its model can identify Phi Silica or Aion Instruct.
Otherwise the app displays Windows AI. Choose **Test Windows AI locally** to check
the prepared model with a fixed question. The test shows first-text and
completion times without sending a scan or using cloud fallback.

**Auto** tries Windows AI, Foundry Local, Ollama, ChatGPT plan, the custom endpoint,
Codex CLI, Claude Code, OpenAI, Anthropic, Gemini and DeepSeek in that order.
For reports, analysis, ranking and issue fix plans, Auto can choose a different provider if
the Windows model has a small or unmeasured context. Select Windows AI explicitly
to keep inference on this provider. Disable web grounding for offline use. A
policy or moderation refusal ends the request.

The standalone Aion developer preview is excluded from customer builds. An old
profile selecting that preview needs a new choice in Settings. Track signed-device
testing in [#520](https://github.com/faratech/wfdiag/issues/520).

## 🔄 Version History

### **v2.6.4 (Current) - A simpler way to find, fix and follow up**

- PC health says in plain words what needs attention, what looks good and what was not checked, with one fix per problem and one confirmation that names what will change.
- A sidebar lists every place, grouped as Check and fix, Watch live and Look back. Performance brings graphs, apps and processes, and network connections together under tabs.
- History shows what is new, worse, better or fixed since an earlier scan or your normal one.
- The assistant opens beside the page you are on, and offers a Full Scan from Claude Code or Codex when only a Quick Scan was run. Settings apply as you change them.
- System tools are found through Windows, not environment settings, and temp cleanup only runs in a folder named Temp.

[Full 2.6.4 release notes](docs/RELEASE_NOTES_v2.6.4.md) · [Downloads and checksums](https://github.com/faratech/wfdiag/releases/tag/v2.6.4) · [Troubleshooting guide](docs/TROUBLESHOOTING.md)

### **v2.6.3 - Guided troubleshooting and repair verification**

- Type a symptom to find one of 12 guides. PC health shows the most relevant finding, its age and a next step.
- See startup delays, battery status, audio and Bluetooth errors, and sleep and wake history. The diagnostic catalog now has 53 checks.
- Record a slowdown or connection drop, mark the moment it happens and investigate events around that time. You can also troubleshoot one app.
- Retry incomplete checks, compare with a known-good scan and verify a repair after restart. Record whether the original symptom improved.
- Keep one session out of History, review a WindowsForum checklist and preview a post or follow-up before sharing it.
- Read an explanation offline, review an optional AI question before sending it, or test Windows AI and set up Ollama on supported PCs.

[Full 2.6.3 release notes](docs/RELEASE_NOTES_v2.6.3.md) · [Downloads and checksums](https://github.com/faratech/wfdiag/releases/tag/v2.6.3) · [Troubleshooting guide](docs/TROUBLESHOOTING.md)

### **v2.6.2 - Starts on Clean Windows Installs**
- ✅ **No VC++ Redistributable needed**: `wfdiag.exe` now links the C runtime statically, so it no longer fails with "VCRUNTIME140.dll was not found" on machines without the Visual C++ Redistributable (#433).

### **v2.5.9 - Automation, Built-in Fixes, and an Assistant That Acts**
- ✅ **Built-in fixes**: seven new one-click or confirm-once remediations (drive optimization, Windows temp cleanup, Defender definition update and quick scan, firewall on, network address renewal, memory test at next restart) replace opening Windows tools for most rules; CPU and memory rules point at the Processes page.
- ✅ **Safe-fix automation** (opt-in): run every one-click safe fix after each scan or with "Fix safe issues now"; repairs always wait for your confirmation, and every fix is verified by re-collecting its evidence.
- ✅ **Assistant that acts** (opt-in): the AI can run the safe fixes it stages or plans, sees each issue's fix, tier and likely root cause, and reports what changed.
- ✅ **Root cause first**: symptoms rank below the issue they follow from and say so; "Run the missing checks" re-collects unverified rules in one click.
- ✅ **Evidence-driven diagnosis**: disk-space breakdown, blue-screen decoding, Windows Update failure diagnosis, Defender health, an opt-in network connectivity test, and a "turned Critical since the last scan" notice.
- ✅ **Audit trail**: every action and automation decision is appended to `%LOCALAPPDATA%\WFDiag\logs\actions.jsonl`.
- ✅ **Processes**: the program path with "Open file location"; exports offer printable HTML instead of a silent PDF downgrade.

### **v2.5.9 - Live AI Model Discovery**
- ✅ **Always-current model catalogs**: Loads available models directly from provider APIs and the Codex/Claude CLI metadata instead of shipping static lists.
- ✅ **Claude model clarity**: Shows Opus, Sonnet, Haiku, and Fable versions, exact IDs, and provider descriptions in an accessible searchable picker.
- ✅ **Gemini freshness**: Ranks live compatible models semantically and dynamically selects the newest stable general-purpose model when no override is saved.
- ✅ **GPT-5.6 compatibility**: Supports Sol, Terra, Luna, and future provider-reported OpenAI models, including the required tool-calling reasoning configuration.
- ✅ **Provider attribution**: Displays the requested and provider-reported model for AI responses when available.
- ✅ **Simpler settings**: Consolidates redundant provider controls while preserving Auto multi-provider setup.

### **v2.5.5 - Performance & Accuracy Improvements**
- ✅ **Non-blocking System Monitor**: Decoupled slow polling operations (Disk, NPU) for instant UI responsiveness.
- ✅ **Network Rate Fix**: Corrected transfer rate calculation to eliminate spikes during startup.
- ✅ ✅ **Accurate Swap Metrics**: Switched to native PDH counters for true paging file utilization.
- ✅ **Settings Persistence**: Resolved issue with AI provider preference resetting to "Auto".
- ✅ **UI Polishing**: Enhanced network charts with simultaneous Upload/Download tooltips.

### **v2.1.7 - Hybrid AI & Remediation**
- ✅ **Hybrid AI Engine**: Integration of local Phi Silica models alongside OpenAI.
- ✅ **Issue Detector**: Automated identification of common system problems.
- ✅ **Auto-Fixer**: One-click remediation for supported issues.
- ✅ **Health Model**: Visual health scoring system.
- ✅ **UI Updates**: New Issues tab and improved navigation rail.

### **Previous Versions**
- **v2.1.0** - Security Hardening & Encryption
- **v2.0.0** - Rewrite in Tauri v2 + React

## 📄 License

This project is licensed under the **Creative Commons Attribution-NonCommercial-NoDerivatives 4.0 International License**.

- ✅ **Free for personal, educational, and research use**
- ❌ **No commercial use** without permission
- ❌ **No derivative works**

### **Commercial Licensing**
Contact: * [contact](https://windowsforum.com/misc/contact)

---
**Copyright © 2025 Fara Technologies LLC. All rights reserved.**
**Developed for WindowsForum.com**
