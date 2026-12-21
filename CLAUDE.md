# CLAUDE.md

Guidance for Claude Code (claude.ai/code) and other agents working in this repository.
`AGENTS.md` and `GEMINI.md` are symlinks to this file — edit this one.

## What this is

**WindowsForum Diagnostics** (WFDiag) — a Windows diagnostics desktop app: native system
checks, live monitoring, process inspection, deterministic issue detection with tiered
remediation, encrypted scan history, exports, and an optional multi-provider AI assistant.
Ships through the Microsoft Store (package `32827MikeFara.WindowsForumDiagnostics`).

### One shell, one engine

The product is a Rust **workspace**: framework-neutral engine crates under `crates/`, and
one shell that drives them.

`apps/wfdiag` is **the product**: native WinUI 3 via `windows-reactor`, shipped as
`wfdiag.exe` in package `32827MikeFara.WindowsForumDiagnostics`. The Tauri rollback shell
(`src-tauri`) and its React frontend were deleted on 2026-09-23, after the owner signed off
on the cutover recorded in
[`docs/REACTOR_MIGRATION.md#cutover-decision-2026-09-01`](docs/REACTOR_MIGRATION.md).
The shell contains no engine logic: it calls the same crates any host would.

## Workspace map

Root `Cargo.toml`: `members = ["crates/*", "apps/wfdiag"]`,
`default-members` = the same (on Linux, exclude the native shell — see Commands).
Centralized `[workspace.dependencies]` (one version per dep), `[workspace.lints]`
(`unsafe_code = "deny"`, clippy `all` + `pedantic` = warn) which each engine crate opts into
with `[lints] workspace = true`, release/dev profiles at the root, one `Cargo.lock`, one
`target/`.

"Portable" = builds and tests on Linux with no Windows and no GUI (CI job `rust-portable`).

| Crate | Responsibility | Portable |
| --- | --- | --- |
| `wfdiag-native-core` | error type, timestamps, atomic file writes, trusted-program command executor (`src/security.rs`), native WMI wrapper | yes |
| `wfdiag-remediation-catalog` | read-only remediation metadata (`REMEDIATION_COUNT = 29`, tiers `OpenTool`/`AutoSafe`/`Repair`, 11 `maintenance` entries) | yes |
| `wfdiag-native-issues` | issue catalog (37 `IssueSpec`s), pure detectors, UI projection, `next_steps` ranking, `auto_fix` safe-fix planner, `correlation` (root cause before symptom), fix-plan validation, worker runtime | yes |
| `wfdiag-native-remediation` | remediation engine + `broker::ActionBroker` — the **only** execution path | yes |
| `wfdiag-native-diagnostics` | task catalog (53 tasks), Windows collectors, scan orchestration runtime | yes |
| `wfdiag-process-core` | process lifetimes, bounded native record decoding, CPU and I/O deltas, filter, tree, viewport, foreground worker and interactive control vocabulary | yes |
| `wfdiag-native-monitor` | live CPU/memory/disk/network/GPU/NPU telemetry, verified process observations and local inspection. `#![cfg(windows)]` — empty library elsewhere | Windows only |
| `wfdiag-native-history` | encrypted scan history (DPAPI envelope `VERSION = 2`), comparison, tags, trends | yes |
| `wfdiag-native-export` | report renderers, `src/path_policy.rs` (save-destination policy), `src/external.rs` (closed URL set) | yes |
| `wfdiag-native-settings` | settings document + per-provider credential store (DPAPI) | yes |
| `wfdiag-native-system` | host identity, Windows version, elevation, CPU architecture/emulation | yes |
| `wfdiag-native-update` | GitHub-release update policy + `UpdateOutcome` | yes |
| `wfdiag-native-ai-provider` | provider enum/wire names, `capabilities()`, `route_provider()`, model catalogs, local probes, `SettingsProviderKeySource` | yes |
| `wfdiag-native-chatgpt` | native browser OAuth/PKCE, protected account registrations, serialized rotating renewal, account-specific model catalogs | yes |
| `wfdiag-native-ai-chat` | chat state, bounded tool loop, `providers/` transports, `src/grounding.rs` (the single sanitizer), `runtime`, `tools`, `workers/` | yes |
| `wfdiag-native-ai-report` | one-click scan report: `src/evidence.rs` assembly + `src/runtime.rs` | yes |
| `wfdiag-native-ai-analysis` | per-task analysis, issue prioritization, fix-plan workers, prompts/budgets | yes |
| `wfdiag-native-phi` | retail Windows AI runtime and validation-only Aion preview bindings | yes (Windows paths cfg'd) |
| `wfdiag-native-projection` | pure projections: JSON diff, markdown-lite parser + link policy, process identity, monitor graph geometry | yes |
| `wfdiag-ui-core` | `UiEvent` contract + delivery bus (no Tauri/Reactor/Tokio) | yes |
| `wfdiag-app` | **the application service facade** (below) | yes |

## The facade: `wfdiag-app`

`AppService` owns every engine runtime and exposes one command-in / event-out API, so any
GUI — or a headless test — drives the same engine.

```rust
AppService::start(config: AppConfig, ports: AppPorts) -> Result<(Self, AppEventReceiver), AppStartError>
        .snapshot() -> &AppSnapshot          // the read model
        .dispatch(AppCommand) -> DispatchOutcome   // never blocks
        .take_snapshot_changes() -> SnapshotChanges // rendering domains to redraw; the rendering host acks here
        .drain() -> Vec<AppEvent>            // only reader of workers, only writer of the snapshot
        .exit_flush() -> ExitFlush           // Send + Sync: waits for queued History writes
        .shutdown(budget: Duration) -> ShutdownReport
```

* **Teardown always runs.** `shutdown` joins the History worker, so every save, session
  update and deletion already requested is on disk when it returns. Dropping the service
  without calling it runs the same teardown with `AppConfig::shutdown_budget`. The shell
  closes for real through one function, `close_for_real` (title-bar close, tray Exit, the
  hand-off to an elevated copy): it hides the window, stops the engine, then closes. A
  `WM_CLOSE` is handed to the shell only while an engine runs, and a second one while the
  first is pending goes through, so the window can always be closed. `WM_ENDSESSION` runs
  `ExitFlush`. A closing copy still holds the single-instance lock while its engine stops,
  so it announces that (`instance::announce_closing`) and a launch in that time waits for
  the lock and takes over instead of exiting with no window.
  `scripts/test-reactor-exit.ps1` asserts both in the real app.
* **Single-threaded and host-owned**: `dispatch`/`drain` take `&mut self`. Workers wake the
  host through the callback installed with `AppEventReceiver::set_wake_handler`.
* **All staleness lives in `drain`**, compared against the newtypes in `ids` (`Epoch`,
  `Generation`, `RequestId`). A host never holds or compares a request id.
* `DispatchOutcome` = `Accepted` | `Ignored` | `Rejected(RejectReason)`; reject reasons are
  `Terminating`, `WorkerUnavailable`, `Busy`, `Invalid`, `NotReady`, `IdentityExhausted`.

`AppCommand` variants (`crates/wfdiag-app/src/command.rs`) — *lifecycle*: `Start`,
`WindowVisibility`, `Shutdown`; *scan/issues*: `StartScan`, `StartTargetedScan`, `CancelScan`,
`RefreshIssues`, `AnswerFollowUp`, `ChooseCaseDevice`, `CheckAfterRestart`,
`DismissRestartCheck`, `ResumeCase`, `RecheckCase`, `UpdateCase`, `InspectApplication`,
`PrepareApplicationHelp`, `Checklist`, `KeepNextScanPrivate`; *history*: `SetKnownGood`, `ListHistory`, `LoadHistoryScan`, `CompareHistory`,
`CompareCurrentToLatest`, `HistoryTaskDiff`, `SaveHistoryLabel`, `SaveHistoryTags`,
`HistoryTrends`, `ReviewHistoryDeletion`, `DeleteHistoryScan`, `ClearHistory`; *monitor*: `Dropout`, `MonitorRefresh`, `SetMonitorPaused`,
`SetMonitorDemand`, `Processes`, `RequestProcessPage`, `RequestNetworkConnections`, `RequestProcessDetail`; *provider*: `RequestProviderStatus`,
`SetProviderPreference`, `ClearAiCache`, `ListOllamaModels`, `RefreshModelCatalog`,
`CancelModelCatalog`; *settings*: `LoadSettings`, `SaveSettings`, `UpdateSetting`,
`ProviderCredential`; *host*: `ExportResults`, `CheckForUpdates`, `RequestSystemInfo`,
`RequestArchitecture`, `RestartAsAdmin`; *AI*: `ChatSend`, `ChatCancel`, `ChatReset`,
`CloudFallbackDecision`, `GenerateReport`, `CancelReport`, `AnalyzeDiagnostic`,
`CancelAnalysis`, `PrioritizeIssues`, `GenerateFixPlan`, `CancelFixPlan`; *remediation*:
`PrepareRemediation`, `ApproveAction`, `DiscardProposal`, `CancelAction`; *subscriptions*:
`SubscriptionAuth`, `CancelSubscriptionAuth`, `InstallSubscriptionCli`,
`ConfirmSubscriptionInstall`, `CancelSubscriptionInstall`.

`AppEvent` (`event.rs`) is `Started` + one variant per domain — `Scan`, `Issues`, `History`,
`Monitor`, `Processes`, `Provider`, `Settings`, `Export`, `Update`, `System`, `Chat`, `Report`, `Analysis`,
`FixPlan`, `Prioritization`, `Action` — plus `WorkerStopped`, `ReplyTimedOut`, `Terminated`.
Each carries its own sub-enum (`ScanEvent::Progress`, `ActionEvent::RepairConfirmationRequired`).

Everything environmental is a port (`AppPorts`: diagnostics, system, settings storage,
credentials, settings validator, release HTTP, signature, current version, provider backend,
monitor, elevation, environment, update throttle, and the `ai::AiPorts` bundle).
`AppPorts::mock()` builds a complete in-memory bundle, so the `headless_*` suites in
`crates/wfdiag-app/tests/` drive the *real* service — real workers, real threads, real
guards — on Linux with no Windows and no GUI.

## Native shell layout (`apps/wfdiag/src`)

`main.rs` is a thin entry point only: install the panic hook, answer the version probe
(compile-time `false` without the `validation` feature), take the single-instance decision,
then `App::run_component::<WfdiagShell>`. Everything else lives in the modules below.

* `app/` — the root Reactor `Component`: `mod.rs` (state fields + `Component` impl),
  `state.rs`, `message.rs` (+ `shell_msg.rs` / `native_msg.rs` sub-messages), `consts.rs`,
  `policy.rs` (pure decisions), `tasks.rs` (background helpers), `chrome.rs`, `screen.rs`,
  `bootstrap.rs`, `shell_route.rs` / `native_route.rs` (message routing), and
  `orchestration/` (`commands`, `events` — snapshot sync + event fan-out, `lifecycle`,
  `route`).
* `screens/{diagnostics,monitor,processes,ai,issues,history}/view.rs` — one module per destination. The rail lists every destination, flat and always visible, from `wfdiag_app::domain::navigation::RailEntry` (owner, 2026-12-20: a sparse rail and drill-downs lose people). Preserve the six original keyboard targets in `Page::ALL`. Findings belongs to PC health (`Page::Issues` opens it). Monitor and Processes are one Performance place with tabs (`PerformanceTab`). The assistant is a panel beside the page (`ShellState::assistant_open`; `Page::Ai` opens it). The PC health home is `screens/diagnostics/guide/health_home.rs`; the first-run and older guide views stay in `landing.rs`. Settings apply as they change through `SaveSettings`; keys commit from their own row. Keep primary-action, visibility and incomplete-evidence rules in the portable domain.
* `dialogs/` — `about`, `action_review`, `export`, `notice`, `palette`, `settings`,
  `shortcuts_help`, `update_notice`.
* `widgets/` — `badges`, `buttons` (button tones; one Primary per screen), `cards`, `chrome`,
  `feedback` (palette callouts, toasts, spinner, progress line — WinUI's own follow the system
  accent), `icons`, `markdown_render`, `palette_colors` (the Graphite palette), `table`,
  `typography` (type ramp, radii, gutters).
* `platform/` — every Win32/WinRT/WinUI edge: `window` (subclass, lifecycle snapshots,
  keyboard hook), `instance`, `notifications`, `save_picker`, `external`, `focus`,
  `winui_focus_bindings`, `ui_wake`, `crash`.
* The chat tool backend lives in the facade (`crates/wfdiag-app/src/ports/chat_tools.rs`),
  not in the shell.
* `fixtures/` — `knobs` (env-var knobs), `visual`, `issues`. Nothing here runs in production.

Cargo features (release artifacts enable **none** of them):

| Feature | Effect |
| --- | --- |
| *(default)* | framework-dependent — Reactor resolves the shared runtime through OS package-dependency APIs; no app-local bootstrap DLL |
| `self-contained` | stages the full Windows App Runtime beside the exe for direct-installer validation; **must** be built with native Windows Cargo |
| `settings-test-path` | the exact-path settings store and a sibling .history directory used by integration validation |
| `validation` | adds the standalone developer preview and is a superset of `settings-test-path`: also compiles in `fixtures/knobs.rs` — every env knob (`WFDIAG_REACTOR_*`, `WFDIAG_NO_*`) and the `--wfdiag-version-probe` entry point. Without it the shell performs **no** environment reads at all and every knob is a compile-time production default (#186, #212) |

## Commands

From the repository root unless stated.

```bash
# Native (Linux) — engine crates only; the shell is Windows-only
cargo check  --workspace --all-targets --exclude wfdiag
cargo clippy --workspace --all-targets --exclude wfdiag -- -D warnings
cargo test   --workspace --exclude wfdiag
cargo test -p wfdiag-app                 # the headless integration suites
cargo test --locked -p wfdiag-app --test headless_processes
cargo run --locked --release -p wfdiag-process-core --example process_load # synthetic only
cargo fmt --all

# Cross-check the Windows shell from this Linux/WSL box (the /usr/bin/clang*
# symlinks are broken llvm-21 — the PATH prefix is required)
PATH=/usr/lib/llvm-20/bin:$PATH cargo xwin check  --workspace --target x86_64-pc-windows-msvc
PATH=/usr/lib/llvm-20/bin:$PATH cargo xwin clippy --workspace --target aarch64-pc-windows-msvc

# Script checks
python3 scripts/check-version-sync.py
python3 scripts/check-store-identity.py
python3 scripts/check-reactor-readiness.py [--json]   # exit 1 while a gate is blocked
python3 scripts/check-external-gates.py               # exit 1 when an external change is actionable
python3 -m unittest scripts/test_check_reactor_readiness.py

# Version bump — 5 files (see scripts/README.md)
python3 scripts/bump-version.py 2.5.9 [--dry-run]
```

Windows-only (PowerShell, real hardware):
`scripts/validate-reactor.ps1 -Suite startup|live-system|about|flows|roadmap|visual|x64|readiness|gates|all`
(reports land in `validation-reports/`), `capture-reactor-baselines.ps1`,
`capture-reactor-variants.ps1`, and the focused `test-reactor-*.ps1` suites. `startup` also
runs the exit gate (`test-reactor-exit.ps1`: closing the window must stop the engine).

## CI

`.github/workflows/ci.yml` — PRs unfiltered (stacked PRs included) and pushes to `main`.
The cheap ubuntu lanes run on every PR, push, and dispatch; the expensive Windows lanes
are event-limited (a direct push to `main` skips the Windows x64 double-pass — cross-check
with `cargo xwin clippy` locally before pushing Windows-only changes):

| Job | Runner | Runs on | What |
| --- | --- | --- | --- |
| `store-identity` | ubuntu | PR, push, dispatch | `check-version-sync.py`, `check-store-identity.py`, `release_content.py check`, `check-variants.py`, `check-aion-bindings.py`, Python tests |
| `rust-portable` | ubuntu | PR, push, dispatch | check / clippy `-D warnings` / **test** the workspace minus the native shell — the headless guarantee |
| `rust` | windows | PR, dispatch | `cargo fmt --check`, then clippy + `cargo test` over the **whole** workspace with `--features wfdiag/validation`, then clippy again with no features and `cargo test -p wfdiag` with none — the release shape, and the only configuration in which the shell's `production_defaults` knob test compiles (#186, #212) |
| `rust-arm64` | windows | weekly schedule, dispatch | check + clippy `-D warnings` for `aarch64-pc-windows-msvc`, `--features wfdiag/validation` |
| `cargo-audit` | ubuntu | weekly schedule, dispatch | advisory (`continue-on-error`) |

Every cargo invocation in CI uses `--locked`. PR runs cancel the previous run for the same
ref; push/schedule/dispatch runs are never cancelled mid-flight.
`.github/workflows/reactor-validation.yml` runs on x64 (`windows-latest`) and
ARM64 (`windows-11-arm`). The final summary checks every requested outcome,
including the mock-provider and live-system suites. The manual
`direct-packages.yml` workflow builds unsigned MSI, NSIS and portable archives
and compares all three payloads. Device sign-off stays separate.

## Release

Version tags and manual runs of `.github/workflows/build-and-publish-store.yml`
only create an unsigned candidate. See [Store publishing](docs/STORE-PUBLISHING.md)
for safe rehearsal and the separate, manually approved promotion process.

1. Per-arch build: `cargo build --locked --release -p wfdiag --target {x86_64,aarch64}-pc-windows-msvc`.
2. Package through the probe script, which is the single manifest renderer for both the
   shipped package and the alignment probe:
   `python scripts/build-reactor-msix-probe.py stage|pack|bundle|validate-msix`
   (plus `validate-layout`; bare invocation builds a standalone probe).
3. Upload the unsigned bundle and candidate record, then attest the executable and bundle
   digests. Microsoft signs the Store-delivered package. Public distribution requires
   independent readiness evidence and approval.

`AppxManifest.xml` launches `wfdiag.exe` and depends on `Microsoft.WindowsAppRuntime.2`
(MinVersion `2.6.4.0`) with `runFullTrust` + `systemAIModels`. That framework name and floor
are **single-sourced** from `reactor-baselines/manifest.json` → `reactor_pin` and read by
`scripts/bump-version.py`, `check-reactor-readiness.py`, and `check-external-gates.py`.

### Reactor pin policy

`windows`, `windows-core`, `windows-collections`, `windows-future`, `windows-link`,
`windows-reactor`, and `windows-reactor-setup` are consumed from the **official crates.io
0.101.0 release** (provenance commit `ac9f713f12ba61f08ad93636c7b5d602988b8320`, Windows
App Runtime `2.6.4`, adopted 2026-12-03, superseding the 0.100.0 / 0.62 split). On
2026-12-20 every crate in that list was at its newest crates.io release, 0.101.0; update
them only when `check-external-gates.py` reports something newer. Older `windows-sys` and
`windows-link` copies stay in `Cargo.lock` through third-party crates (for example `socket2`
and `chrono`); they are not ours to pin. A branch, tag, floating git dependency, or any other
version is prohibited. Moving the pin means updating, in one reviewed change: the workspace/shell Cargo dependencies,
`AppxManifest.xml` (if the Windows App Runtime floor moves), and
`reactor-baselines/manifest.json` (`reactor_pin`) — the single source;
`scripts/build-reactor-msix-probe.py` and `scripts/check-external-gates.py` read the pin
from the manifest and need no edit — plus the `EXPECTED_REACTOR_*` constants in
`scripts/check-reactor-readiness.py`, whose readiness cross-check fails loudly on drift.
`check-external-gates.py` watches crates.io for anything newer than the adopted release.

**Type-system boundary (#213).** All first-party workspace crates are now consolidated onto
the single `0.101.0` windows-rs type system (`windows`, `windows-core`, `windows-reactor`,
and companion crates). `Cargo.lock` still carries `windows-core` 0.62 transitively via
a third-party dependency (`iana-time-zone`, through `chrono`; `process-wrap` 11.1 dropped it),
so `check-reactor-readiness.py` allowlists `{0.62, 0.101}` and fails on any other
`windows-core` family in the lock. To keep
platform FFI isolated in `apps/wfdiag/src`, `windows_core` may appear only in
`platform/focus.rs` and the generated `platform/winui_focus_bindings.rs`, and
`windows::Win32` only under `platform/`. `check-reactor-readiness.py` (`types.boundary`)
enforces both halves and surveys `Cargo.lock`.

## Readiness and validation gates

`python3 scripts/check-reactor-readiness.py` reports **NOT READY** (exit 1) on purpose. The
cutover is *decided*; what remains is hardware evidence:

* Closed by the 2026-09-01 decision: `cutover.official_reactor_release`,
  `upstream.window_lifecycle`, `upstream.global_accelerators`.
* Still blocked, each needing real x64/ARM64 evidence: `current_baseline_capture`
  (light/high-contrast/DPI/reduced-motion variants + parity review),
  `native_control_parity`, `aion_store_validation` (Copilot+ devices),
  `store_packaging_validation`, `direct_distribution_validation`.
* All 19 `backend_parity` surfaces are `partial` (`on_device_ai_and_package_identity` is
  `blocked`) until each has live integration evidence.

Evidence comes from `scripts/validate-reactor.ps1 -Suite all` and the manual
`docs/validation/clean-machine-protocol.md`. **Never weaken or bypass a gate to go green.**

## Security model

* **Remediation has exactly one execution path.** `remediation::execute_authorized` is
  `pub(crate)`. Every caller outside `wfdiag-native-remediation` goes through
  `broker::RealCatalogExecutor`, which only accepts an `AuthorizedAction` borrowed from an
  `ActionGrant`, and `broker::ActionBroker::authorize` refuses to mint a grant over a
  `RemediationTier::Repair` preview without `ActionApproval::RepairConfirmed`. The gate is in
  the broker, **not in the UI**. The person confirms once: the single review dialog names the
  consequence ("Delete temporary files") and its click sends `RepairConfirmed` exactly when the
  proposal contains a Repair-tier action (`domain::confirmation::ConfirmationPlan`; owner
  decision 2026-12-20). Grants are opaque, expiring, one-use, and revalidated
  against current issue/catalog fingerprints. Every command is a compile-time constant run
  through an injectable `CommandRunner`.
* **Automation never widens the gate.** The facade's safe-fix automation
  (`crates/wfdiag-app/src/domain/automation.rs`; `AppCommand::RunSafeFixes`,
  `RunAssistantRemediation`, the after-scan hook and the fix-plan hook) is the only path that
  approves a proposal without a click, and it approves with `ActionApproval::Reviewed` only —
  so the broker still refuses every Repair, and the planner
  (`wfdiag_native_issues::auto_fix`) selects `AutoSafe`, no-restart actions only. It acts only
  under two persisted, default-off settings: `auto_fix_safe_issues` (after each new scan) and
  `assistant_may_run_safe_fixes` (an action the assistant staged, or the safe part of a fix
  plan). After any successful run the fixed issues' source tasks are re-collected with a
  targeted rerun and `ActionEvent::Verified` reports what cleared and what is still detected.
  Every terminal run, automation decision and verification is appended to the audit trail
  (`ports/audit.rs`; shipping sink `%LOCALAPPDATA%\WFDiag\logs\actions.jsonl`, one JSON line
  each, rotated at 4 MiB; a plain path lookup, not a knob).
* **AI chat tools are strictly read-only.** Exactly ten: `run_diagnostic`,
  `search_windows_knowledge`, `get_scan_summary`, `request_full_scan`, `get_detected_issues`,
  `compare_with_previous_scan`, `get_live_stats`, `list_remediations`, `list_scan_history`,
  `stage_remediation`. `request_full_scan` and `stage_remediation` only emit typed UI
  requests — they never execute (with `assistant_may_run_safe_fixes` on, the facade runs a
  staged `AutoSafe` action through the automation path above; the tool itself still only asks). The loop is bounded: `MAX_TOOL_ITERATIONS = 4`,
  `MAX_TOOL_CALLS_PER_TURN = 8`, `TOOL_TIMEOUT_SECS = 45`, `TOOL_CONCURRENCY = 3`,
  `TURN_TIMEOUT_SECS = 180`, then a forced final answer. No tool runs in the last
  `FINAL_ANSWER_RESERVE_SECS = 45` of a turn, and each tool gets the lesser of its timeout
  and the tool time left. A tool call that times out or is cancelled revokes its check's
  permit. `run_diagnostic` offers only checks that normally answer in seconds
  (`deadlines::is_interactive`), never the long-running tools. A turn's context is planned
  from the real system text and tool schema (`plan_tool_context`): neither is ever cut,
  and a window that cannot hold them is refused. Chat-triggered scans are never
  written into the scan session.
* **AI plans and disclosure.** The facade maps a completed planning response to at most
  eight numbered entries in the local tools and action catalogs. Planning has no chat
  history, scan evidence or executable tools. A local, one-use decision starts reviewed
  checks. Keep connection approvals separate. Use the action broker for repairs and
  navigation-only handoffs for private data, processes, sharing and settings. The app
  only resumes an offered Full Scan question after a fresh matching assessment.
  A remembered disclosure binds one provider, configured and resolved destination,
  trust classification and, for native ChatGPT, the active account. It never authorizes
  scans, changes, sharing exports or a local-to-cloud retry.
* **One grounding sanitizer.** `crates/wfdiag-native-ai-chat/src/grounding.rs` is the single
  untrusted-input → search-query boundary: every *machine-derived* query is reduced through
  `SAFE_QUERY_FIELDS` and `safe_value_term` before it reaches the WindowsForum MCP endpoint.
  The one deliberate exception is the interactive `search_windows_knowledge` tool, whose
  query is model-authored user intent (bounded by `MAX_QUERY_CHARS` and `compact_text`).
  No shell keeps a private copy.
* **Export destinations are closed.** `crates/wfdiag-native-export/src/path_policy.rs` decides the suggested filename,
  which directories may be saved into, and whether a filename belongs to this app (with
  canonicalization against junction/symlink replacement). `crates/wfdiag-native-export/src/external.rs` resolves a
  typed `ExportExternalAction` to one trusted HTTPS URL — a URL string never crosses the UI
  boundary.
* **An unreadable `settings.json` assumes nothing.** A byte-order mark is accepted. If the
  document still cannot be parsed, `settings_when_unreadable` applies until the user saves
  Settings: nothing is added to History, the assistant is off, and the limit is the
  largest one, so History is never trimmed on a guess. A report can be exported into the
  app's own data folder only under a report filename, so it cannot replace that file.
* **API keys never land in `settings.json`.** Every key field in `AppSettings` is
  `#[serde(skip)]` (never read from or written to the file); the `*_api_key_set` booleans
  are `skip_deserializing`, so a hand-edited file cannot claim a key exists. Storage is
  one current-user DPAPI entry per provider via the closed `ProviderKeyId` set
  (`crates/wfdiag-native-settings/src/persistence.rs`).
* **Follow-up checks** are scoped to the current offer. A one-time connectivity approval applies to `network_path` only and never reaches AI tool permissions or settings. Restart verdicts need a new boot observation and fresh sources. Windows moves its reported boot time with the clock, so an unchanged boot start record (`EnvironmentPort::boot_started`) always means the same boot. Resuming a case never replays an action.
* **Checklist scans** enter through `service/checklist.rs`. The closed `WFDIAG/1` grammar in `domain/checklist.rs` accepts up to eight IDs. Revalidate the review, access and storage choice before dispatch. No general probe setting, elevation or after-scan automation can expand a checklist.
* **Dropout recording** is an independent in-memory foreground operation. Only approval of the current disclosure enables repeated probes. The blocking collector checks its revocable permission at every network operation. No raw records enter the snapshot.
* **Processes** uses `AppCommand::Processes`. The foreground `Watch` has one replaceable request and result. The native table uses the same immutable inventory as its inspector. PID and the full creation timestamp identify a lifetime. A virtual row token is display-only. The older process-page API remains available for compatibility.
* **Process controls** use the interactive branch of `ActionBroker` in `wfdiag-native-remediation/src/broker/process.rs`. Only an expiring, reviewed grant can issue a single-target permit. Recheck access, state and lifetime on the same handle before applying a change. Force end and Realtime need a second confirmation. No catalog entry, assistant, automation or persisted setting can manage processes. Check suspended lifetimes on all normal exit and administrator relaunch paths.
* **Private process fields** go only to the local inspector via a short-lived `Notice::Local`. Never persist command line or environment data, attach them to the snapshot, or send them to a provider. Elevation does not expand disclosure permissions. See [process validation](docs/validation/processes.md).
* **Application troubleshooting** uses a process lifetime or a retained failure identity. Never combine unknown locations by name. Optional AI review sends a fresh counts-only question.
* **Private scans** consume the one-shot choice on a new session start. Overlays keep the original privacy state. A selective deletion must match a confirmed ID and timestamp. Retire pending reads and the selected reference without recreating a missing record.
* **Scan history** uses a versioned envelope: `VERSION_DPAPI = 2` (current-user DPAPI
  ciphertext) on Windows, with a *distinctly versioned* plaintext envelope on non-Windows dev
  hosts so the two can never be confused. Writes are atomic (`crates/wfdiag-native-core/src/fs_atomic.rs`).
* **Subprocesses** run through the trusted-program executor in `crates/wfdiag-native-core/src/security.rs`
  (closed allowlist, validated arguments, hidden window, timeouts).
* **No env-var behaviour in production.** Every knob (`WFDIAG_REACTOR_*`, `WFDIAG_NO_*`, the
  version probe) belongs in `apps/wfdiag/src/fixtures/knobs.rs` behind the `validation`
  feature, which release artifacts never enable.
* **`unsafe` is confined.** `[workspace.lints]` sets `unsafe_code = "deny"`, and every engine
  crate opts in with `[lints] workspace = true` (the exception is `wfdiag-native-monitor`,
  which is pure Windows API code); crates that need FFI carry a narrow
  `#![allow(unsafe_code)]` at the module that needs it. The shells do **not** inherit the
  workspace lints — the native shell instead applies `#![deny(unsafe_code)]` per module, so
  `unsafe` exists only in `apps/wfdiag/src/platform/` (and the generated
  `winui_focus_bindings.rs`). Keep it that way: a new `unsafe` block anywhere else is a
  review failure.
* Logs: opt-in Windows AI debug log at `%LOCALAPPDATA%\WFDiag\logs\phi-silica.log` (set
  `WFDIAG_AI_LOG=1`); crash records at `%LOCALAPPDATA%\WFDiag\logs\crash-*.log`
  (`create_new`, so never written through a planted link).

## AI providers

`wfdiag_native_ai_provider::capabilities()` is the single source of truth for this table;
transports live in `crates/wfdiag-native-ai-chat/src/providers/` (plus the shared
`openai_compat` client, `cli_bridge.rs`, and `compat_provider.rs` in that crate's root).

| Provider (wire id) | Runs | Auth | Tools | Streaming | Budget (chars) |
| --- | --- | --- | --- | --- | --- |
| `aion_instruct` | standalone developer preview in validation builds only | package identity | no | yes | 12,000 |
| `phi_silica` | Windows AI (Store build, model reported by Windows) | package identity | no | yes | 2,500 or 12,000 measured |
| `foundry_local` | local server | none | no | yes | 12,000 |
| `ollama` | local server | none | yes, but not used at this budget (see below) | yes | 12,000 |
| `custom_openai` | any `/v1/chat/completions` server | optional key | yes | yes | 24,000 |
| `chatgpt` | cloud via public Responses API | native browser sign-in; current-user DPAPI | yes | yes | 48,000 |
| `codex_cli` | cloud via installed Codex CLI | CLI-owned sign-in | no | no | 24,000 |
| `claude_code` | cloud via installed Claude Code CLI | CLI-owned sign-in | no | yes | 24,000 |
| `openai` | cloud | API key | yes | yes | 48,000 |
| `anthropic` | cloud (native Messages API) | API key | yes | yes | 48,000 |
| `gemini` | cloud (native generateContent) | API key | yes | yes | 48,000 |
| `deepseek` | cloud (OpenAI-compatible) | API key | yes | yes | 48,000 |

Tools are offered only when the window leaves room to use them. After the instructions, the
ten tool schemas and the reserve for the answer, a turn needs `MIN_TOOL_TURN_ROOM_CHARS =
4,000` for the question, history and results (`engine::tool_turn_fits`, applied per turn in
`runtime::turn_caps`). Ollama's 12,000 leaves about 1,000, so an Ollama turn runs without
tools and answers from the scan evidence in its prompt, like Foundry Local. The owner chose
this on 2026-12-19 over a larger Ollama budget: Ollama's default context would silently cut
a longer prompt from the top. The rule follows the window, not the provider name.

A provider without tools (Codex CLI, Claude Code, Foundry Local, Ollama at its budget) cannot call
`request_full_scan`. After a Quick or Targeted scan the engine opens the same Full Scan decision
from its reply: the exact two-paragraph offer, now allowed at the end of an answer, or, when the
reply only brings up a Full Scan, an offer in the app's own words (`engine::latest_scan_offer`).
The person still decides; the provider never starts anything. A leading notice the CLI prints
about its own settings ("**Warning:** Advisor is deprecated…") is removed from the answer
(`providers/notice_filter.rs`).

Auto routing is local-first — `AUTO_FALLBACK_ORDER` in `crates/wfdiag-native-ai-provider/src/fallback.rs`:
Windows AI → Foundry → Ollama → ChatGPT → custom → Codex CLI → Claude Code → OpenAI → Anthropic → Gemini →
DeepSeek. The pure decision is `route_provider(preference, ProviderAvailability)`; probing
stays lazy. **An explicit (non-Auto) preference never falls back.** Auto clean-failure
retries honour the persisted Ask/Allow/Never cloud-consent policy and disclose the
local-to-cloud transition via `ProviderUse` attribution. Wire strings are pinned per variant
with explicit `#[serde(rename)]` (plus `alias = "open_a_i"` for old settings files) —
`rename_all = "snake_case"` would emit `"open_a_i"` for OpenAI, a real bug fixed in 2.5.0.

Gotchas encoded in the clients — do not relearn these:

* **No HTTP client keeps idle connections.** Every AI worker runs its runtime only while it
  handles one command, and a kept-alive connection is driven by the runtime that opened
  it. A request from another worker that was handed such a connection hung until its
  timeout. Build long-lived clients from `wfdiag_native_ai_provider::http_client_builder()`.
  For the same reason, work that must finish whatever happens to its request (ChatGPT
  token renewal) runs on its own always-running runtime, never `tokio::spawn` on a worker.

* **Anthropic**: `max_tokens` is REQUIRED; never send `temperature`; branch on
  `stop_reason == "refusal"` *before* reading content. Default model constant
  `ANTHROPIC_DEFAULT_MODEL = "claude-sonnet-5"` (defined in
  `crates/wfdiag-native-ai-provider/src/catalog_service.rs`, re-exported by
  `providers/anthropic.rs`).
* **Gemini**: auth via the `x-goog-api-key` **header**, never `?key=` (keys must not appear
  in URLs); assistant role is `"model"`; `functionResponse.response` must be a JSON object;
  no tool-call ids (synthesized as `name#index`).
* **Generic/custom + Ollama** use `/v1/chat/completions` (they do not serve `/v1/responses`).
  No token cap goes on the wire: current OpenAI models reject `max_tokens` and compat servers
  do not all know `max_completion_tokens`.
* **Foundry Local**'s port is dynamic by design — discovered via `foundry status --output json`
  (legacy `service status` spelling kept as a fallback) or the `localAiEndpoint` setting.
  Never hardcode it.
* **Ollama** has no default model: the `ollamaModel` setting, else the first entry from
  `/api/tags`, else an error telling the user to pull one.
* **Native ChatGPT** (`wfdiag-native-chatgpt`, `providers/chatgpt.rs`): a distinct OAuth provider, never a reader of vendor CLI caches. A shared session reaches all AI workflows. Only completed streamed Responses may cache or execute tools; original continuation items are private. Account/model changes invalidate conversation, derived projections and caches. Connected ChatGPT failures stop Auto at that cloud billing boundary across turns/restarts. See [`docs/CHATGPT_PLAN.md`](docs/CHATGPT_PLAN.md).
* **Subscription CLI bridges** (`crates/wfdiag-native-ai-chat/src/cli_bridge.rs`,
  `providers/{codex,claude_cli,acp_bridge}.rs`): we implement NO OAuth and store NO tokens —
  the installed CLI owns sign-in and usage bills to the user's plan. Never extract
  subscription OAuth tokens for direct API use.
  * The CLI description (binary, vendor status / sign-in / sign-out verbs, signed-out phrases,
    winget package, vendor bootstrap, credential-store location) is single-sourced in
    `wfdiag-native-ai-provider::subscription_spec`; nothing else carries a copy.
  * The status probe (`local_probes.rs`) answers "installed but no stored login" without
    spawning the CLI: `credential_store.rs` checks the vendor's cache
    (`%USERPROFILE%\.codex\auth.json`, `%USERPROFILE%\.claude\.credentials.json`) by
    `symlink_metadata` existence and size only — the file is never opened. A present or unknown
    cache runs the vendor status command; `CODEX_HOME`, `CLAUDE_CONFIG_DIR`,
    `CLAUDE_CODE_USE_*` (presence only), Codex's keyring store, Claude's `apiKeyHelper` and the
    macOS Keychain all make the answer unknown, so the shortcut can only save a spawn, never
    invent a state. An npm `.cmd`/`.bat` shim resolves but is `BatchShimOnly` — unusable; the
    native install is the fix. `CliObstacle` travels on the provider rows and account statuses.
  * Sign-in is the one deliberately visible child: `codex login` / `claude auth login` run in
    their own console window (`CREATE_NEW_CONSOLE`, inherited standard handles) inside a Job
    Object with `KillOnDrop`, capped at 10 minutes; WFDiag only learns whether the child ended
    well and then re-probes. Sign-out stays hidden and output-capturing.
  * The facade projects both accounts from every provider status refresh, runs a CLI-only
    check at startup (`RequestSubscriptionAccounts`; Phi probing stays lazy), and raises
    `SubscriptionEvent::SignInRequired` / `SignInOffered` instead of a bare "set up a provider";
    installation still never signs in.
  * Claude speaks ACP over stdio to `npx -y @agentclientprotocol/claude-agent-acp` (pinned
    adapter version; the `agent-client-protocol` crate is a 5.x release whose version lives
    only in the workspace `Cargo.toml` — a major bump changes the transport/handler layer and
    needs a deliberate migration checked against the live adapter). Permission requests are rejected (Q&A only) and `CLAUDECODE` is
    scrubbed or the adapter refuses to start. `claude -p --output-format json --max-turns 2`
    is the fallback both when npx is missing and when ACP fails before any text streamed.
  * `bridge_workdir()` is async and *validated* by actually spawning `cmd.exe /d /c cd` in
    each candidate: MSIX AppData virtualization can hide a fresh path from the host of every
    npm `.cmd` shim.
  * Timeout budgets are strictly nested and must stay that way — `BRIDGE_CATALOG_TIMEOUT =
    120s` for bridge providers vs 15 s for HTTP ones. An outer timeout smaller than the inner
    ones silently breaks first-run model discovery.
  * Prompts go via stdin (never argv); exes resolve through `where.exe` (bare
    `Command::new` cannot spawn npm shims); codex runs use
    `codex exec --json --ephemeral --sandbox read-only`; probes are TTL-cached; and every
    bridge child gets `ANTHROPIC_API_KEY` / `ANTHROPIC_AUTH_TOKEN` / `OPENAI_API_KEY` scrubbed.

## Windows AI and the Aion developer preview

Read [the Windows AI engineering record](docs/PHI_SILICA.md) before changing
on-device code. `phi_silica` is the stable retail wire ID. Do not infer a
model from the OS, NPU, capacity or provider ID. The app uses the registered
Store identity, `systemAIModels` and token-free Runtime 2.6.4 or later.
Only confirmed setup can provision missing components. The standalone
`aion_instruct` adapter is explicit and validation-only, never part of Auto.
Production builds reject old explicit preview choices until the user chooses
a provider.

Both WinRT projections under `crates/wfdiag-native-phi` are generated by
`windows-bindgen`. **Never hand-edit them.** Follow [the regeneration
procedure](crates/wfdiag-native-phi/metadata/README.md). Keep developer
artifacts and signed retail evidence separate. Hardware and certification
gates require the [clean-machine protocol](docs/validation/clean-machine-protocol.md).

## Rules for contributors

1. **No `#[path]` includes.** Engine code compiles once, in its crate; shells keep only
   one-line re-exports over the crates. (The vendored `src-tauri/src/ai_providers/` bridge
   that rule used to carve out was deleted with the rollback shell on 2026-09-23.)
2. **No engine logic in `apps/`.** If a rule, parse, policy, or projection can be tested
   without a window, it belongs in a crate. `apps/wfdiag` may depend on the crates, `windows`,
   and `windows-reactor`; nothing else.
3. **No `windows-reactor` outside `apps/wfdiag`.** No crate under `crates/` may depend on it
   (nor on Tauri, Wry, or any WebView host); mentioning it in a doc comment is fine.
   `check-reactor-readiness.py` enforces the WebView ban over `apps/wfdiag/src` — a browser
   dependency is a blocker, not an alternate route to parity.
4. **No environment knobs outside `apps/wfdiag/src/fixtures/knobs.rs`**, and everything there
   is behind the `validation` feature, so a release build performs no environment reads for
   behaviour. The documented exceptions: a plain OS path lookup (`%LOCALAPPDATA%` in
   `platform/crash.rs`), the `--wfdiag-elevated-relaunch` argument check in `main.rs`, and
   the opt-in Windows AI log (`WFDIAG_AI_LOG` in `wfdiag-native-phi`).
   Anything that *changes behaviour* outside those is a knob and belongs behind the feature.
5. **Lints are the contract**: a new crate gets `[lints] workspace = true`; CI runs clippy
   `-D warnings` on Linux with every PR and push, on Windows x64 with PRs/dispatch, and on
   Windows ARM64 on the weekly schedule/dispatch, plus `cargo fmt --all --check`. Cross-check
   both Windows targets locally (`cargo xwin clippy`) before pushing Windows-only changes.
6. **Commit per step, with pathspecs.** One reviewable change per commit
   (`git commit -- <paths>`), never `git add -A`. Do not commit or push unless asked.
7. **Bug convention**: title `Reactor audit <date> <id>: …`, labels `bug` plus one of
   `priority: high` / `medium` / `low`, closed with the fixing commit hash. See `docs/BUGS.md`.
8. **Testing reality**: `cargo test` for the shells only runs on Windows CI. On this Linux box
   verify with `cargo xwin check|clippy`, and put anything you want covered into a crate so
   `rust-portable` and `cargo test -p wfdiag-app` can reach it.
9. **Never hand-edit a single-sourced value**: the Reactor pin, the Windows App Runtime
   framework/floor, and the version live in one place each (`reactor-baselines/manifest.json`,
   `version.json`) and are propagated by scripts.

## Docs map

| File | Contents |
| --- | --- |
| `docs/REACTOR_MIGRATION.md` | migration runbook, architecture rationale, gate definitions, the cutover decision record |
| `docs/PHI_SILICA.md` | the complete Phi Silica / LAF / Aion engineering record |
| `docs/REACTOR_STORE_PROBE.md` | the non-publishing Store/MSIX alignment probe |
| `docs/validation/clean-machine-protocol.md` | manual clean-machine + Store certification protocol with sign-off table |
| `docs/BUGS.md` | pointer to the GitHub audit tracking issue and the bug convention |
| `docs/STORE-PUBLISHING.md` | release plumbing (Store delivery; Microsoft signs the shipped package) |
| `scripts/README.md` | version-bump file list, MSIX/probe subcommands, capture and validation lanes |
| `reactor-baselines/README.md` | the visual-oracle + pin contract, and what may not be weakened |
| `apps/wfdiag/README.md` | the native shell: layout, build/run, evidence, open gates |
