# WFDiag deep audit — 2026-12-18

Audit of the unreviewed 2.6.3 delta `757302c..69e2f97` (200 commits, 2026-12-13 → 12-15,
289 files, +46k/−8k under `crates/ apps/ scripts/ .github/`) plus the standing CLAUDE.md
security invariants across the tree. Six read-only reviewer slices (remediation/automation,
consent/privacy, History/collectors, export/shell, detectors/guidance, facade/AI); every
candidate was re-read against source before acceptance. Every fix has a regression test.
Most were run red against the unfixed code first. The exceptions: D8, H4 and X2 were checked
against the old code by reading; D4's tests cannot compile against the old code; and H6 was
shown on hardware instead, where the real detector reported the issue before the fix and
nothing after it.

A second pass on 2026-12-18 used a Windows 11 x64 PC (see "Hardware verification") to
confirm the Windows premises, run the whole workspace natively, fix D4, and reproduce and
fix the three candidates P1–P3. It also found one new false positive, H6.

The work was done on branch `audit-2026-12-18` and reaches `main` as one squashed commit.
The commit hashes in this report are that branch's: `10452b1` holds the first 29 fixes and
`aba97ec` holds H7, which was found while tracing a test failure on GitHub's Windows lane
(see "GitHub runs").

## Baseline battery at `69e2f97`

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | ✅ |
| `cargo clippy --locked --workspace --all-targets --exclude wfdiag -- -D warnings` | ✅ |
| `cargo test --locked --workspace --exclude wfdiag` | ✅ |
| `check-version-sync.py` / `check-store-identity.py` / script unit tests (148) | ✅ |
| `check-reactor-readiness.py` | NOT READY by design (9 hardware-evidence blockers) |
| `cargo xwin clippy` | not run at baseline (`cargo-xwin` was not installed) |

Mechanical sweeps found no violations: `execute_authorized` has no callers outside the
remediation crate; the facade builds `RepairConfirmed` only from the user's
`ApproveAction { confirm_repair }`; shell `unsafe` stays under `platform/`; environment
reads outside `knobs.rs` are path lookups plus `WFDIAG_AI_LOG`; no `#[ignore]` was added.

## Findings and status

| Id | Sev | Finding | Status | Regression test | Issue |
| --- | --- | --- | --- | --- | --- |
| R1 | High | Stop on a safe-fix run auto-approved the next group | Fixed | `headless_automation::stopping_a_safe_fix_ends_the_session_before_the_next_group`, `…::a_stop_after_the_run_finished_still_ends_the_session` | #647 |
| R2 | Med | Switching the consent setting off didn't end the running session | Fixed | `headless_automation::switching_after_scan_fixes_off_ends_the_running_session` | #648 |
| R3 | Med | Post-restart / follow-up rechecks of a checklist case ran as Quick scans | Fixed | `headless_guidance::a_checklist_case_after_restart_returns_to_its_own_review` | #649 |
| C1 | Med | A recording discarded during a private scan stayed in History | Fixed | `headless_performance::discarding_during_a_private_scan_still_removes_the_saved_recording` | #650 |
| H1 | Med | An identity-less update failure (event 25) stayed detected for 30 days | Fixed (HW¹) | `issue_detector::an_unidentified_update_failure_clears_after_any_later_success`, `update_events::a_real_failed_check_names_no_update_and_any_later_install_clears_it` | #651 |
| D1 | Med | Disk fallback "Pred Fail"/"Error" downgraded Critical → Warning | Fixed (HW⁸) | `issue_catalog::the_win32_disk_fallback_vocabulary_keeps_its_severity`, `issue_catalog::every_documented_win32_disk_status_has_a_deliberate_verdict` | #653 |
| D2 | Med | Printer/Audio cases: clean read as "more evidence needed"; gaps hidden | Fixed | `headless_guidance::a_clean_printer_case_is_observed_and_a_failed_service_check_stays_visible` | #654 |
| D3 | Med | A stopped Spooler was Unknown when another core service was missing | Fixed | `issue_catalog::a_stopped_core_service_is_reported_from_a_partial_inventory_but_never_auto_started` | #655 |
| A1 | Med | Concurrent Windows AI request failed "busy" → Auto left the device | Fixed (HW²) | `runtime::acquire_tests::*`, `runtime::model_guard_tests::a_second_request_waits_for_the_model_while_setup_and_probes_do_not` (Windows) | #656 |
| A2 | Med | An interpretation of a stopped scan's streamed row survived the stop | Fixed | `headless_analysis::a_streaming_result_cannot_be_interpreted_and_outlive_a_stopped_scan` | #657 |
| H2 | Med | A partly failed Clear deleted almost everything but kept the views | Fixed | `storage::clear_removes_stray_encrypted_names_it_cannot_load`, `headless_history::a_partly_failed_clear_shows_what_actually_remains`, `headless_history::a_scan_open_in_another_program_survives_a_failed_clear_and_stays_visible` and `storage::a_scan_open_elsewhere_survives_clear_and_can_still_be_loaded` (Windows) | #658 |
| X1 | Low-Med | Shared Findings said "No findings" when nothing was verified | Fixed | `sharing::findings_never_call_an_unverified_scan_clean` | #660 |
| D4 | Low-Med | Display 4101 / WER 1001 never collected (Level 1/2 query only) | Fixed (HW³) | `event_record::supplement_tests::*`, `guidance::tests::rows_below_error_level_change_neither_the_error_count_nor_log_coverage` | #661 |
| R4 | Low | Automation stayed busy forever if the issue worker died mid-refresh | Fixed | `pending_death_tests::losing_the_issue_worker_ends_automation_waiting_on_a_plain_refresh` | #662 |
| A3 | Low | Cancelling an already-finished analysis emitted no terminal event | Fixed | `pending_death_tests::cancelling_an_analysis_that_already_finished_still_ends_it_for_the_host` | #663 |
| A4 | Low | A failed status refresh killed a request only waiting for its scan | Fixed | `pending_death_tests::a_failed_status_refresh_keeps_a_request_that_only_waits_for_its_scan`, `…::a_message_parked_on_a_failed_status_check_fails_instead_of_using_the_old_status` | #664 |
| A5 | Low | A second parked chat message silently replaced the first | Fixed | `headless_chat::a_second_message_cannot_silently_replace_one_still_waiting` | #665 |
| H3 | Low | Critical-event sources hitting the 100-row cap reported as complete | Fixed (HW⁴) | `event_record::cap_tests::*` | #666 |
| H4 | Low | Known-good / Sessions used the raw `history_limit` (trim clamps 1–500) | Fixed | `storage::known_good_uses_the_same_retention_limit_as_trimming` | #667 |
| H5 | Low | Crash-orphaned staging copies survived Clear History | Fixed | `storage::clear_removes_staging_copies_left_by_an_interrupted_write` | #668 |
| D5 | Low | Apps installed "today" dropped from the timeline east of UTC | Fixed | `guidance::tests::an_install_dated_today_east_of_utc_stays_on_the_timeline` | #669 |
| D6 | Low | A 0 % battery capacity was accepted as a measurement | Fixed | row in `a_generated_report_or_charge_level_cannot_certify_battery_capacity` | #670 |
| D7 | Low | Events logged after Stop made recording correlation "incomplete" | Fixed | `headless_performance::an_event_logged_after_stop_does_not_make_the_lookup_incomplete` | #671 |
| D8 | Low | Legacy / unidentified failures were labelled "later installed" | Fixed | `guidance::tests::only_a_matching_success_is_called_a_later_install_of_that_update` | #672 |
| X2 | Low | Legacy forum/email payloads contained literal `\n` | Fixed | `renderer` tests (assertion that pinned the bug corrected) | #673 |
| H6 | Med | **New.** A Store app left open made "Windows Update Keeps Failing" appear on a healthy PC | Fixed (HW⁵) | `issue_detector::a_store_app_left_open_is_not_a_failing_windows_update`, `update_events::a_real_store_package_left_open_is_postponed_and_a_real_failure_is_not`, `guidance::tests::a_postponed_store_package_is_shown_as_postponed_and_never_as_a_failure` | #652 |
| P1 | Med | A clock set forward while the app was closed was offered as a restart | Fixed (HW⁶) | `headless_guidance::a_clock_change_while_the_app_is_closed_is_not_offered_as_a_restart`, `guidance::tests::a_clock_set_forward_is_not_a_restart_while_the_boot_record_is_unchanged`, `event_record::supplement_tests::the_boot_record_carries_its_own_start_time`, `ports::boot_observation_tests::the_running_boot_is_never_a_restart_even_after_a_clock_step` (Windows) | #659 |
| P2 | Low | A scan saved just after Clear History was treated as unsaved | Fixed | `pending_death_tests::a_clear_answered_after_commit_keeps_the_scan_saved_behind_it` | #674 |
| P3 | Low | A saved scan whose file was busy once stayed hidden until the next Verify | Fixed (HW⁷) | `storage::a_scan_whose_file_was_busy_during_a_check_returns_without_another_check` | #675 |
| H7 | Low | **New.** A History change made just before exit could be lost | Partly fixed (see the correction under H7 below) | `headless_performance::a_discard_made_just_before_exit_is_saved_before_shutdown_returns`, `runtime::tests::stopping_waits_for_the_writes_already_queued` | #676 |
| Doc | — | CLAUDE.md listed a deleted `frontend` CI job; key-field serde wording | Fixed | — | — |

¹ Premise confirmed on hardware. A real event 25 (Operational channel, Level 2) carries only
`errorCode` and `serviceGuid`; the scrubbed record is now a fixture. For such rows any later
success clears the rule, including an install failure that happens to name no update. That
is the pre-`c979dbe` aggregate behaviour for those rows.
² The Windows-only test holds the real model guard and calls the real preparation entry
point: setup and status probes answer "busy" at once, a report or chat request waits, a
cancelled request stops waiting, and a waiting request gets the model on release. It ran on
x64 Windows 11. It stops before the Windows AI runtime, so **the end-to-end case is still
unproven**: on a Copilot+ PC, start a Windows AI report, send a chat, and confirm the chat
waits instead of moving to another provider.
³ WER 1001 half confirmed on hardware: the records are Level 4, and the real collector
returned this PC's eight application reports. That PC runs build 26300, which names the
report fields. A record a user posted publicly from Windows 8 shows them as an unnamed
list instead. Which later builds still write that layout is not known (the manifest allows
10.0.17763). The unnamed layout is tested from that record, and the query path was run on
this PC against a real source that writes unnamed fields: matching by value returned its 19
records, an impossible value returned none, and the field was read by position. Microsoft's
own event-forwarding guidance selects crash reports the same way, with
`EventData[Data='APPCRASH']`. **No PC that writes unnamed reports ran the collector.** **No Display 4101 record was observed**:
this PC had none, so
`display_recovery_4101.xml` is synthetic. Two public Event Viewer quotes confirm its level
is Warning, and the query matches by provider and event ID whatever the level.
⁴ Run against a real source: `Service Control Manager` had 268 records in seven days. Asking
for exactly the cap returned a full page that looked complete; asking for one more flagged
the overflow.
⁵ Found by running the real collector and detector on a healthy PC. All 20 "failures" in its
30-day window were Microsoft Store packages with `0x80073D02` (`ERROR_PACKAGES_IN_USE`).
⁶ Mechanism confirmed without changing the clock: the boot's own start record said
01:25:50 UTC, WMI reported 01:25:38, and the clock corrections logged since boot summed to
−12.041 s. A real clock step of hours was not performed. A Windows test reads both values
through the real port on every Windows CI run and checks the rule against them.
⁷ The held-file half of the test needs a way to block reads without touching the file. It
runs on Windows (exclusive handle) and as a non-root Unix user (mode 000), and is skipped
for a Unix superuser, where only the directory-in-place half runs.
⁸ All twelve `Win32_DiskDrive.Status` values Microsoft documents are pinned by a test,
including "Lost Comm" and "No Contact" as Critical. On this PC the fallback query returned
"OK" for three disks and the detectors stayed quiet; the same real rows with "Pred Fail" and
"Error" substituted gave the SMART warning and a Critical finding. No failing disk was
available. A healthy fallback row still leaves the SMART rule unverified, as before: that
rule clears only on the operational status the fallback does not have.

### Fix notes worth knowing

- **R1/R2** — `cancel_action` records `Automation::stop_requested`, whatever the runtime
  returns: a run that had already finished, or a step that cannot be interrupted, still
  stops the session. A cancelled run or item does the same. `continue_automation` and
  `approve_automation_proposal` check the stop and the originating setting
  (`automation_permitted`) before staging or approving another group. A stop during a run
  that changed something takes effect after its verification, so that verification keeps
  the session's origin.
- **R3** — `check_after_restart`, the ConnectivityOnce restart arm and the Measure arm of
  `answer_follow_up` send checklist cases to their own review. The case is kept as a
  continuation keyed by that review's code, and running exactly that review continues it,
  so the restart verdict is recorded and the offer clears. Editing, going Back, clearing or
  starting any other scan drops the continuation. When a review opens, the shell switches to
  the Checklist tab (`ScreenCx::checklist_review_open`).
- **C1** — `persist_case` gates on the new `ScanState::committed_private()`, the privacy of
  the committed evidence rather than of a replacement scan still collecting.
- **D3** — new `Detection::withhold_remediation()`: a stopped service seen in a partial
  inventory is reported without a remediation, so neither the user nor the safe-fix planner
  can start services from it; clearing still needs the complete inventory (`can_clear`).
- **D2** — new `Case::in_scope` (scope only) for clean observations and gap rows;
  `Case::relevant` keeps its positive-evidence meaning for headlines and next steps.
- **A2** — `AnalyzeDiagnostic` is refused while a scan runs, like prioritization and reports.
- **A4** — a failed *status read* still ends parked work, unless that work is only waiting
  for scan evidence from a running scan and a usable status is already known
  (`pending_intent_waits_for_scan`). A chat parked on the failed check itself still fails;
  it does not run on the old status. A failed explicit preference change always ends parked
  work, so a prompt is never sent to the provider the user was leaving.
- **H2** — after a failed Clear the facade retires the History views, relists, and re-reads
  surviving sessions and the known-good reference (`restore_cases`). On Windows two tests
  now cover a real survivor: another program holds one scan open for reading, Windows
  refuses to delete it, and it stays listed, loadable and in Sessions.
- **H4** — `wfdiag_native_history::effective_history_limit` is the single clamp.
- **D4** — `event_logs` stays one task and one array (a 54th task would change the closed
  checklist list and the published task count). `get_event_logs` appends, after the error
  rows, at most 20 display recoveries (`Type: "Warning"`) and at most 20 application crash
  reports (`Type: "Information"`), filtered in the query to the report types that name an
  executable. The filter matches the type by value and each kept field is read by name or
  by position, because older builds write an unnamed list. A report keeps only
  `EventName`, `P1` and `P2`; its attached-file and archive paths never leave the collector. `evidence::is_error_log_row` is the one definition of an
  error row: `detect_event_log_errors` counts only those, and `measure_log_coverage` keeps a
  separate capped page for each of the two new kinds. A full supplementary page raises the
  coverage floor like a full error page. `MoAppCrash`/`MoAppHang` are no longer parsed: their
  first parameter is a package name, never an executable. The Gaming guide gets one "Display
  timeout" line however many recoveries exist; each keeps its own timeline row. **Trade-off:**
  the two new reads are as strict as the existing ones, so a timed-out or unreadable
  supplementary read now fails the whole `event_logs` task instead of returning the error
  rows alone. That keeps "logs checked" true, at the cost of the task on such a PC.
- **H6** — `0x80073D02` means the Store found the app running and will retry by itself.
  `evidence::windows_update::postponed` excludes those rows from `windows_update_failing`,
  from its failure count and from the guide's failure lines, and the timeline shows them as
  "App update postponed". Other Store failures are unchanged. **Not changed:** a failed
  update that later installs under a new update ID and the same title still counts as
  unresolved. `update_matching_requires_same_identity_and_later_time` pins that on purpose,
  and one of the 20 real rows showed it happening, so the owner may want to revisit it.
- **P1** — Windows moves `LastBootUpTime` by every clock change. `EnvironmentPort::
  boot_started` reads the start time the newest Kernel-General event 12 recorded at boot,
  which does not move, and `Attempt::boot_started` stores it with a restart-needed attempt.
  `Attempt::restarted` keeps its existing rule and adds one veto: the same start record
  means the same boot. A missing record on either side changes nothing, so the safeguard
  can only remove a false restart. `guidance::Boot` carries both observations.
- **P2** — `forget_cleared_cases` keeps a save that is still pending when the Clear reply
  arrives. The one History worker answers in request order, so that save was queued behind
  the clear and its record survives it.
- **P3** — a file that could not be opened or read (`ReadInterrupted`) is recorded without a
  stamp, so the next listing tries it again. Damaged or foreign contents keep their stamp
  and stay cached until the file changes or Verify runs. A file that stays unreadable costs
  one read per listing and no index rewrite.
- **H7** — shutdown only asked the History worker to stop, while the Settings, Export,
  Issues and System workers were joined within the budget. The process can end as soon as
  shutdown returns, so a scan save, session update, recording discard or deletion still
  queued behind other History work was lost. `NativeHistoryRuntime::stop_and_join` now waits
  up to the same budget: the worker is first in, first out, so everything already requested
  finishes first. Exit can take up to that budget (two seconds in the shell) longer when
  History is busy. Past the budget the worker is reaped on a detached thread as before.

  **Correction, 2026-12-19.** This fix was incomplete. The shell called that shutdown only
  for the tray's Exit command. Closing the window with the title-bar button, which is the
  default because close-to-tray is off by default, never shut the engine down, and neither
  did the hand-off to an elevated copy or the end of a Windows session. Issue #676 was
  reopened. The 2026-12-19 pass (`deep-audit-2026-12-19.md`, item C1) routes every real
  close through one path that stops the engine first, adds the same wait when the engine
  is dropped, and flushes History when the session ends.

## Hardware verification (2026-12-18)

Run from a one-way copy of the working tree on a Windows 11 Pro x64 desktop PC (build 26300,
Windows App Runtime 2.6.4+ installed), as a standard user, with native Rust 1.100.1 and the
MSVC build tools. The PC has no NPU and no installed WFDiag package.

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | ✅ |
| `cargo clippy --locked --workspace --all-targets --features wfdiag/validation -- -D warnings` | ✅ |
| `cargo test --locked --workspace --features wfdiag/validation --no-fail-fast` | ✅ 1416 passed, 0 failed, 0 ignored |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` (release shape) | ✅ |
| `cargo test --locked -p wfdiag` (release shape) | ✅ 130 passed, 0 failed |
| `scripts\test-reactor-evidence.ps1` | ✅ |

The app itself, from a native `--features self-contained,validation` build (dev profile, not
the release profile the workflow uses), through the `reactor-validation.yml` suites:

| Suite | Result |
| --- | --- |
| Version probe | ✅ 2.6.3, validation features present |
| `test-reactor-scan-review.ps1` | ✅ 1280 × 850 light and 780 × 780 dark |
| `test-reactor-ai-flows.ps1` (loopback mock provider) | ✅ |
| `test-reactor-live-system.ps1` | ✅ no crash events, graceful close |
| `test-reactor-remediation.ps1` | ✅ live Quick Scan (20 collected, 0 errors), review cancelled, nothing approved |
| `validate-reactor.ps1 -Suite roadmap` | ✅ 1360 × 950 light and 780 × 720 dark |

The chat and report suites were not run: they need a live AI provider. The `about`,
`visual` and `x64` suites were not run either.

Real collectors on this PC, through a scratch test kept out of the repository:

- **`event_logs` (D4)** — 67 rows in under 0.6 s: 59 error rows first, then 8 application
  reports with only `EventName`, `P1` and `P2`. `event_log_errors` reported 59, and every
  report matched an Application Error row for the same program. No display recovery existed.
- **`windows_update_events` (H1, H6)** — both channels read, 20 failures and 163 successes.
  Before H6 the detector reported "Windows Update Keeps Failing"; after it, nothing.
- **`event_codes_critical` (H3)** — complete, no capped source on this PC; the overflow path
  was shown separately on a 268-record source.
- **Disk health (D1)** — three healthy disks through the Storage namespace, no finding. The
  `Win32_DiskDrive` fallback query was run separately on the same disks (footnote 8).
- **Boot observation (P1)** — start record 01:25:50 UTC, WMI 01:25:38 UTC, read in 19 ms.

Event fixtures captured here are under `crates/wfdiag-native-diagnostics/src/fixtures/`,
scrubbed of the computer name, account, application names and paths (see its README).

Not provable on this PC. Each is now a row under "Device checks from the 2026-12-18 audit"
in `docs/validation/clean-machine-protocol.md`, next to the other release sign-off checks:

- **A1 end to end** — needs a Copilot+ PC with the Windows AI model installed.
- **A real Display 4101 record**, and **D4 on a PC that writes unnamed crash reports** —
  this PC had no such record and names its report fields. The older layout's query path ran
  here against unnamed fields (footnote 3).
- **D1 on a real failing disk** — none available.
- **P1 with a clock set hours ahead**, which needs elevation.

## Fast Startup (P4): derived from documentation, not observed

A Fast Startup shutdown is not the restart a repair asks for: Microsoft documents that it
hibernates the kernel session and that pending work completes only on Restart. The app
offers a restart check only when Windows reports a boot time later than the repair, so the
question is whether such a power-on moves the reported boot time.

Microsoft's documentation says it does not. Uptime is the current time minus the reported
boot time, and the tick count and the System Up Time counter account for time spent in
sleep or hibernation: Windows adds that time back when it wakes. Across a hibernation the
current time and the uptime then advance together, and the reported boot time stays where
it was. After a Fast Startup power-on it still precedes the repair and no offer appears,
whether or not Windows writes a new start record
(`a_clock_set_forward_is_not_a_restart_while_the_boot_record_is_unchanged` covers a new
record with an unchanged boot time).

No measurement here confirms this. On this PC the System Up Time counter equals the current
time minus the reported boot time to within 10 ms, but the PC has not slept or hibernated
since it booted, so the numbers would look the same either way. The protocol row for #659
carries the device check, and no code was changed for it.

## Final battery (Linux, working tree, all fixes applied)

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | ✅ |
| `cargo clippy --locked --workspace --all-targets --exclude wfdiag -- -D warnings` | ✅ |
| `cargo test --locked --workspace --exclude wfdiag --no-fail-fast` | ✅ 1247 passed, 0 failed, 0 ignored |
| `cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -D warnings` | ✅ |
| same, `--features wfdiag/validation`, x86_64 and aarch64 | ✅ / ✅ |
| `check-version-sync.py` / `check-store-identity.py` / `release_content.py check` / `check-variants.py` / `check-aion-bindings.py` / script unit tests (148) | ✅ |
| `check-reactor-readiness.py` | unchanged: the same 9 hardware-evidence blockers |

Nothing from these runs was written to `reactor-baselines/` or used as gate evidence: they
were local runs on one PC, not the x64 and ARM64 device evidence the gates ask for.

## GitHub runs

Dispatched on branch `audit-2026-12-18`.

| Commit | Workflow | Result |
| --- | --- | --- |
| `df05abe` | `ci.yml` | ❌ `rust` (Windows): one new test failed; the other four jobs passed |
| `df05abe` | `reactor-validation.yml` | ❌ on both architectures: chat and report only (see below) |
| `10452b1` | `ci.yml` | ✅ `store-identity`, `rust-portable`, `rust` (Windows x64), `rust-arm64`, `cargo-audit` |
| `10452b1` | `reactor-validation.yml`, live providers off | ✅ `validate-x64` and `validate-arm64`, every requested suite |
| `aba97ec` | `ci.yml` | ✅ all five jobs |
| `aba97ec` | `reactor-validation.yml`, live providers off | ✅ `validate-x64` and `validate-arm64`, every requested suite |
| `8b76d95` | `ci.yml` | ✅ all five jobs |
| `9cbb3d5` | `ci.yml` | ✅ all five jobs, including the new Windows boot test |
| `183f7c3` | `ci.yml` | ✅ all five jobs |

- **The failed test** was `discarding_during_a_private_scan_still_removes_the_saved_recording`.
  It read History before the discard had been written: the private scan's commit clears the
  "saving" flag the test waited on, and shutdown did not wait for the History worker. The
  slower runner exposed it. The test now waits for that write, and the underlying gap is H7.
  Slowing the write by 300 ms reproduces the failure locally; with that delay in place the
  whole `wfdiag-app` suite passed after the correction.
- **`df05abe` was replaced by `10452b1`** with a force-push to keep the fixes in one commit.
  The two differ only in that test.
- **Chat and report** need a configured AI provider. The workflow gives those steps none,
  and the chat suite records a run without one as a failure by design. None of the last 60
  runs on `main` ran them. The first dispatch here left them on by default. The audit did
  not touch the AI screen or those two scripts, and the mock-provider suite, which drives
  the same chat, cancel, tool and report paths, passed on both architectures. No run with
  a real provider was made, before or after the changes.
- **ARM64** — `validate-arm64` runs the real app on a Windows 11 ARM64 runner: the scan
  review, the mock-provider AI flows, live system details, the remediation review with a
  live Quick Scan, and guided troubleshooting in both layouts.
- **`aba97ec`** adds H7 and the protocol rows. ~~The validation suites close the real app
  after each scenario, so they exercise the new wait at exit on both architectures.~~
  **Correction, 2026-12-19:** that sentence was wrong. The suites close the app with
  `CloseMainWindow()`, and at that commit only the tray's Exit command ran the wait, so no
  validation run exercised it. The headless tests listed for H7 did.
- **`8b76d95`** changes documents and rewords one test comment. **Later commits** add a
  Windows test and corrections to fixtures and to this report. They change no product
  code, and `ci.yml` is run for each.
