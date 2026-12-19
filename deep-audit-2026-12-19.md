# WFDiag performance and bug pass — 2026-12-19

A second pass over the codebase at `main` = `0c6a9a0` (the squash of the 2026-12-18 audit),
asked for as "performance improvement opportunities and bugs". Dates are UTC. The work is
landed in waves, one pull request each:

1. **Wave 1 (this section):** corrections to the 2026-12-18 merge, and new bugs.
2. **Wave 2:** low-risk speed-ups, each with a before and after measurement.
3. **Wave 3:** structural changes, each merged only if it meets its gate.

Six read-only reviewers covered collectors and monitor, issue detection, the facade,
History and export, the AI crates and the shell. Every finding below was re-read against
the source before it was accepted, and several were checked on a Windows 11 x64 PC (16
threads, SSDs, standard user, no NPU). Three helpers wrote part of the Wave 1 fixes; each
of their changes was reviewed, and four independent reviewers then read the change in
turn (see "Independent review").

## What the 2026-12-18 audit got wrong

Eleven of the items below (C1–C11) correct or complete fixes that were merged on
2026-12-18. The largest is C1: the wait for queued History writes (#676) ran only for the
tray's Exit command, and that audit's report and issue comment wrongly said the validation
suites exercised it. Issue #676 was reopened, its comment was corrected, and
`deep-audit-2026-12-18.md` now carries the correction.

## Baseline on the Windows PC

Measured with the real collectors through the scan coordinator. Times are wall-clock.

| Scan | Runs | Result |
| --- | --- | --- |
| Quick, 20 checks, 5 at a time | 3 | 4.55 s, 4.48 s, 4.62 s |
| Full as a standard user, 43 checks, catalog order, 5 at a time | 3 | 5.83 s, 5.86 s, 5.84 s |
| The same with 8 at a time | 3 | 4.98 s, 5.13 s, 4.92 s |
| The same with 12 at a time | 3 | 4.52 s, 4.78 s, 4.94 s |
| Full, heaviest checks first, 5 at a time | 3 | 4.19 s, 4.37 s, 4.34 s |
| Full, heaviest first, 8 at a time | 3 | 4.33 s, 4.41 s, 4.29 s |

Slowest checks run alone (second run): `battery_report` 5.8 s (administrator only),
`disk_usage` 4.2 s, `windows_update` 3.2 s, `drivers_list` 2.4 s, `processor` 1.1 s,
`performance` 1.1 s, `printer` 1.1 s. Everything else is under 0.6 s.

What the baseline settled:

- **Order matters more than concurrency.** Starting the heaviest checks first cuts a Full
  scan from 5.8 s to 4.3 s at the default five at a time. More slots add nothing after that.
- **`disk_usage` always runs to its 4-second budget** (`budget_exhausted: true`), and the
  folders it fails to finish are the reclaimable ones: the user's temporary folder, the
  Windows Update download folder and the OneDrive cache. It sets the time of every Quick scan.
- **`LoadPercentage` costs one second** in both `processor` and `performance`.
- **`battery_report` took 6 to 56 seconds inside a scan** on a desktop with no battery. It
  runs only when elevated, and then it sets the scan's time.
- **Not reproduced:** `system_driver` took 4.7 s in the 2026-12-18 evidence and 5.6 s in the
  first run here, but 0.24–0.29 s in two fresh processes 44 minutes later and 0.19 s
  through PowerShell after idling. Nothing is built on that figure.

Waves 2 and 3 act on these.

## Wave 1 findings

Severity is the effect on a user. "Seen failing" means the test was run against the code
before the fix and failed; the exceptions are listed under "Limits".

### Corrections to the 2026-12-18 merge

| Id | Sev | What was wrong | Status | Issue |
| --- | --- | --- | --- | --- |
| C1 | Med | Closing the window never stopped the engine, so a History write queued just before could be lost. Only tray Exit ran the wait. | Fixed, proven in the real app | #678 |
| C2 | Med | A deleted checklist session could hand its note, attempts and recording to the next scan. | Fixed | #679 |
| C3 | Low | A refused checklist run used up the offer to continue its session. | Fixed | #680 |
| C4 | Low | A report waiting for its scan was dropped after the first streamed result. | Fixed | #681 |
| C5 | Low | Checking a checklist session after a restart did nothing visible when another review was open. | Fixed | #682 |
| C6 | Low | After a Clear History that partly failed, the failure vanished and a surviving open session was treated as unsaved. | Fixed | #683 |
| C7 | Low | A stored scan with no full-charge reading and the label "Poor" still reported a degraded battery. | Fixed | #684 |
| C8 | Med | One slow event-log query failed the whole Event Logs check. | Fixed | #685 |
| C9 | Low | A folder or dead link named like a scan defeated Clear History; staging copies outlived their scan. | Fixed | #686 |
| C10 | Low | A second stop of the History worker reported success while it was still writing. | Fixed | #687 |
| C11 | Med | Windows AI: measuring a prompt and generating still blocked on the model lock and could not be cancelled. | Fixed (the device check stays a protocol row) | #688 |

### New bugs

| Id | Sev | What was wrong | Status | Issue |
| --- | --- | --- | --- | --- |
| B1 | High | Ollama chat failed on every turn: the tool descriptions (8,088 characters) were never counted against its window. | Fixed; Ollama now runs without tools (owner's decision) | #696 |
| B2 | High | The assistant's tool instructions were cut off after 1,200 of 2,260 characters. | Fixed | #697 |
| B3 | High | A chat turn to a local server could hang until its timeout after a status check. | Fixed, reproduced | #689 |
| B4 | High | The firewall check had no data when Windows Firewall was the only firewall. | Fixed, checked on the PC | #698 |
| B5 | Med | "Outdated drivers" was reported for Microsoft's own drivers. | Fixed, checked on the PC | #699 |
| B6 | Low | The driver rules could never read OK. | Fixed, checked on the PC | #700 |
| B7 | Med | Unsigned 32-bit values from Windows arrived negative. | Fixed, checked on the PC | #701 |
| B8 | Med | An unreadable settings file trimmed History to 30 scans and switched opt-outs back on. | Fixed | #690 |
| B9 | Med | The assistant could start checks that run for minutes and could not stop them. | Fixed | #702 |
| B10 | Med | Slow tools could use up the whole turn and leave no time for the answer. | Fixed | #703 |
| B11 | Low | A failed or cancelled report could show its last text after the stream had ended; a fast report could stay blank. | Fixed | #691 |
| B12 | Low | Comparing two scans reported every row after an added device as changed. | Fixed | #705 |
| B13 | Low | A scan or edit could be reported as not saved although it was on disk. | Fixed (the rest is B21) | #706 |
| B14 | Med | Cancelling a ChatGPT turn during token renewal left every AI request waiting. | Fixed, reproduced | #692 |
| B15 | Low | Claude bridge and Foundry discovery steps could outlast the deadline around them. | Fixed | #693 |
| B16 | Low | The update history check reported success with no data when its query failed. | Fixed | #704 |
| B17 | Low | A failed update check counted as the day's check. | Fixed | #694 |
| B18 | Low | Two exports of the same scan could differ; a saved HTML report showed the time it was opened. | Fixed | #707 |
| B19 | Low | Monitor: a failed counter read showed as 0 % CPU; resuming from sleep ran a burst of samples. | Fixed | #695 |
| B20 | Low | Every comparison reported the operating system and processor checks as changed. | Fixed | #708 |
| B21 | Low | A History read that runs for more than two timeouts can still time out the save queued behind it. | Open | #709 |

### Notes worth knowing

- **C1, how it works.** One function, `close_for_real`, performs every real close: it
  hides the window, stops the engine, then closes. The window procedure hands a `WM_CLOSE`
  to the shell only while an engine runs, and lets a second one through while the first is
  pending, so the window can always be closed. `AppService` runs the same teardown when it
  is dropped, and `WM_ENDSESSION` waits for queued History writes through
  `AppService::exit_flush`.
- **C1, relaunching during a close.** A closing copy has no window but still holds the
  single-instance lock until its engine has stopped, which can take seconds when a scan
  is running. It announces that it is closing, and a launch in that time waits for the
  lock and becomes the running copy. Without the announcement that launch asked the
  hidden copy to come forward and exited with no window. A reviewer found this.
- **C1, the evidence.** `scripts/test-reactor-exit.ps1` closes the real app with
  `CloseMainWindow()` and requires the engine's own validation-only exit record. Three
  builds were tested on the PC:

  | Build | Engine stopped by | Exit gate |
  | --- | --- | --- |
  | Before the change (no teardown on drop, no close routing) | nothing | fails |
  | Teardown on drop only | `drop` | fails (requires the orderly path) |
  | The fix | `shutdown`, History joined, clean | passes; exit in 0.14 s and 0.51 s |

  The middle row shows that Reactor does drop the component on a title-bar close, so the
  backstop is real.
- **C8.** A supplementary event page that cannot be read is replaced by one row with
  `"Incomplete": true` and no time. The error rows are kept. A reader that judges how far
  back the log reaches finds that row invalid and claims nothing, which is what stored
  scans need too.
- **B1 and the Ollama decision.** After the fix the ten tool schemas are about 5,100
  characters. With the instructions (2,260) and the reserve for the answer (3,000), Ollama's
  12,000-character window leaves about 1,000 for the question, history and tool results.
  The owner chose, on 2026-12-19, that Ollama answers without tools at this window size
  rather than raise its budget: Ollama's default context would silently cut a longer
  prompt from the top. The rule is general (`tool_turn_fits`,
  `MIN_TOOL_TURN_ROOM_CHARS = 4,000`), so tools return if the window grows.
- **B3, how it was found.** Every AI worker runs its runtime only while it handles a
  command. A kept-alive HTTP connection is driven by the runtime that opened it. A test
  with a local keep-alive server and two runtimes reproduced it: the second request never
  completed. No client keeps idle connections now. The same reasoning found B14 to be
  worse than first described: a renewal left on a cancelled turn's runtime held the
  session lock, so every other worker waited.
- **B4.** The check reads each Windows Firewall profile from the active policy store
  (`MSFT_NetFirewallProfile` with the `PolicyStore=ActiveStore` context value), which is
  the result of every policy that applies. Asked without a store, the class answers from
  the stored local policy, and so does `INetFwPolicy2::get_FirewallEnabled`. The first
  version of this fix used that API on the wrong belief that it was the effective state;
  an independent reviewer caught it and Microsoft's documentation confirms it. On the PC,
  through the app's own WMI path, the store selector is honoured: the active and the
  stored local policy return three profiles each, the Group Policy store returns no rows,
  and a store that does not exist is refused. A Windows test holds that last point. All
  sources agree on this PC because no policy applies there, so a firewall turned off by
  policy is still unobserved.
  One consequence: the rule's fix, `enable_firewall`, is an automatic safe fix. On PCs
  where the rule was always Unknown it can now be Detected, so with the default-off
  setting "fix safe issues after each scan" turned on and the app elevated, a profile the
  user turned off is turned back on. Where a policy turns the firewall off, the fix
  cannot change that and the follow-up check reports the issue as still detected.
- **B9.** The assistant is offered 46 of 53 checks. The seven it cannot start are the
  tools with long command budgets: the two image checks, `chkdsk`, `disk_fragmentation`,
  `dxdiag`, `battery_report` and `windows_update`. Of the offered checks only
  `network_path` checks its permit between operations, so a timed-out call of another
  check still runs to its own end.
- **B13, what remains.** A written record is now a stored save, and a History request
  waiting behind another is timed from the answer to the one ahead. A read that runs for
  more than two timeouts (60 s) can still outlast the save queued behind it, and the save
  is then reported as timed out although it will run. Closing that needs a progress signal
  from the History worker. It is filed as B21 (#709) and stays open.
- **B20.** A restart between two scans no longer shows as a change in `os_info`, because
  the boot time is one of the readings left out.

### Checked on the Windows PC with the real collectors

| Rule or value | Before | After |
| --- | --- | --- |
| Firewall rule | Unknown: 0 rows | OK: three profiles on |
| "Outdated drivers" | Detected: 7 Microsoft rows dated 2006-06-21 | OK |
| "Unsigned drivers" | Unknown: 8 rows without a class or signature state | OK |
| Defender `FullScanAge` (never scanned) | −1 | 4294967295 |
| Graphics adapter `AdapterRAM` | −1048576 | 4293918720 |

### Limits

- **Not seen failing first.** These tests were first run after their fix:
  - *Shown since, by undoing the fix in a scratch copy and running the test, which then
    failed:* B8 (the byte-order mark, in the settings crate and headless; the export into
    the app's own folder), C5 (the review decision), C6 (both failed-Clear tests and the
    teardown test) and C10 (the rewritten stop test).
  - *Not shown failing:* C8 and B15 test helpers the old code does not have, and C9's
    tests cannot compile against it; these were checked by reading the old code. The WMI
    tests (B7, and the policy store in B4), the monitor test (B19), C11's Windows half and
    C6's surviving-session test are Windows-only and ran only after the fix. B16's
    collector is Windows-only and its decision helper is new. B5/B6's unsigned half failed
    only through the shared loop.
  - *No test:* the shell's part of C5, C6 and B11. The decisions are tested in the crates;
    the screen code that applies them is covered only by the app suites.
- **Not run on a device.** Windows AI end to end (C11) needs a Copilot+ PC. The session-end
  flush (C1) was tested through its handle, not by ending a Windows session. A firewall
  turned off by Group Policy, a failing disk and a PC with a battery were not available.
- **Close paths that were not run.** The exit gate closes the window the way the title
  bar does. No suite uses the tray's Exit command, and the hand-off to an elevated copy
  needs an administrator's approval, which this standard-user PC cannot give. Both go
  through the same `close_for_real` function, but neither was exercised, and the choice
  not to announce a close during the elevated hand-off was checked by reading only.
- **A cost of the B3 fix.** With no idle connections kept, every request to a cloud
  provider opens a new connection and pays a new TLS handshake, typically some tens of
  milliseconds beside answers that take seconds. It was not measured here; Wave 2 can.
- **A launch in the instant a close begins or ends.** A closing copy announces itself as
  the first step of its close. A launch that looks in the moment between the click and
  that step still asks the old copy to come forward and exits, and so does one that
  looks in the moment the old process ends. Each is a few instructions wide.
- **Tool budgets.** The chat crate cannot see the real task catalog on Linux, so its
  tests use a catalog with the shipping totals (53 checks, identifiers 636 characters).
- **Reported by reviewers and not acted on**, because none could be confirmed: the
  network rate possibly counting filter-driver interfaces twice, disk operational status
  13 beside a healthy health status, x64 under ARM64 emulation reported as native, the
  48-line guide cap and a shared fix dropped by `safe_fix_plan`, and audit entries written
  on the UI thread.

## Independent review

Two reviewers who took no part in the work each read half of the diff: the shell, the
facade and History; and the AI crates, the rules, the collectors and export. Neither found
a blocker. Everything they raised was acted on or is listed here.

| Finding | Done |
| --- | --- |
| The firewall profile read was the local policy, not the effective state | Fixed: active policy store (see B4) |
| A launch during a close was swallowed, because the closing copy still held the lock | Fixed: closing announcement and take-over (see C1) |
| The kept Clear failure never reached the History screen | Fixed: the screen takes the failure from the engine |
| The recovery after a failed Clear was lost if a Refresh overtook its listing | Fixed: the next applied listing recovers, whoever asked |
| Deleting a scan could report failure after the record was gone | Fixed: staging copies are removed before the record |
| One History timeout ended every History wait in the shell | Fixed: each timed-out request ends its own wait |
| Foundry's 40-second budget did not cover two more steps (48 s) | Fixed: 60 s, with all steps in the compile-time check |
| The ChatGPT renewal runtime started for every service, including placeholders | Fixed: it starts with the first renewal |
| The monitor's fallback could average over hours | Fixed: its baseline is refreshed every tick |
| The exit gate's relaunch check could not fail, required `clean`, and lost its report on an error | Rewritten: launch during a close, History join required, report always written (and rewritten once more below) |
| A History test depended on timing | Rewritten: the worker is held inside its save |
| After an unreadable settings file, saving Settings writes the limit 500 | Kept, by choice: the app has no control for the limit, and 500 never deletes a scan |

A third reviewer then read only what had changed since that review, because those
changes had been read by nobody else. It found a regression and a gate that could pass
without testing what it claimed.

| Finding | Done |
| --- | --- |
| The monitor's fallback read 0 % on every tick where no processor counter could be read: the baseline fix above refreshed it a moment before the fallback used it | Fixed: the baseline moves only on ticks where the counters were read. The new test fails without the fix, shown on Windows |
| The exit gate's second part read the first copy's record as the second's, and never checked the closing copy | Rewritten: one record per copy, both exit codes, crash events, and every copy the script started is stopped |
| That part depended on how long a teardown happened to take | A validation-only hold keeps the closing copy hidden for four seconds. The part passes only if both copies ran at once for at least one second |
| A launch waiting for a closing copy never looked at the announcement again, so a second waiting launch, or a refused close, kept it waiting for 20 seconds | Fixed: it looks at every poll and asks the running copy to come forward |
| An ordinary launch could take the lock from an elevated copy that was waiting for it | Fixed: no announcement when an elevated copy takes over |
| A waiting launch could still end with no window and no message | Fixed: a message when the closing copy outlasts the wait; a claim that fails starts the app, as a normal launch does |
| A recovery listing that failed replaced the reason the Clear had failed | Fixed: the reason is kept as its own text |
| The History screen could show a later failure of another kind as the reason scans remain | Fixed: the reason has its own field in the snapshot |
| Two comments said more than the code does | Corrected |
| The policy-store test assumed the firewall provider answers on every machine | It is skipped where the provider cannot answer at all |
| The exit gate records `clean` (every worker inside its budget) but does not require it | Kept: the owner decided on 2026-12-19 that it is not required |

A fourth reviewer read only the fixes made after the third. It found no defect in the
app and nothing that had to change before the merge. What it raised was about the gate
and three comments, and was applied:

| Finding | Done |
| --- | --- |
| The exit gate's second part would pass if the new launch started beside the closing copy instead of waiting for it | Fixed: the closing copy must have ended before the new launch shows its window. The gate fails on a control build whose launch does not wait |
| The gate's cleanup matched copies by a path form that can differ, and no longer stopped the copies it held | Fixed: it stops the copies it started, then matches by provider path |
| A hold of ten seconds plus a worst-case teardown is longer than the 20 seconds a launch waits | The hold is limited to six seconds; the default is four |
| The gate's report could say "passed" when crash events could not be read | Fixed: that is a failure |
| The relaunched copy was closed the moment its window appeared | It now gets the same three seconds as every other close |
| The test of the waiting launch pinned the decision table, not the counting around it | The counting is part of the tested decision |
| Two comments said slightly more than the code does | Corrected |

Its one remaining note is listed under Limits: a launch in the instant the old process
ends still asks nobody and exits.

## Verification

The wave is two commits. `895246e` holds the fixes, and every local row below is from
its tree unless it says otherwise. `7886b7f` followed the fourth review: it changes the
exit gate script, moves the waiting launch's counting into its tested decision, and
corrects comments. Its own checks are the last local row.

| Where | What | Result |
| --- | --- | --- |
| Linux | `cargo fmt --all --check` | clean |
| Linux | `cargo clippy --locked --workspace --all-targets --exclude wfdiag -- -D warnings` | clean |
| Linux | `cargo test --locked --workspace --exclude wfdiag` | 67 suites, 1,314 tests, 0 failed |
| Linux | `cargo xwin clippy -- -D warnings` for x64 (no features, and `wfdiag/validation`) and ARM64 (`wfdiag/validation`) | clean |
| Linux | version sync, Store identity, variants, Aion bindings and release content checks; 148 script tests | pass |
| Linux | `check-reactor-readiness.py` | unchanged: 19 pass, 9 blocked on hardware evidence, as before |
| Windows 11 x64, native | the five commands of the `rust` CI lane | all exit 0: 69 suites, 1,630 tests, 0 failed |
| Windows, the real app | exit gate, startup, scan review, AI flows with the mock provider, live system, remediation, roadmap | all pass |
| Windows, the real app | exit gate on two control builds: without the closing announcement, and with a launch that does not wait | fails both times, as it must: the second launch exits with no window, or shows one while the first is still running |
| Windows, the real app, earlier tree | the first version of the exit gate on builds without the C1 fix, and with only the teardown on drop | "engine stopped by: none", then "drop" |
| Windows, live | the rules on this PC (table above), and each policy store through the app's WMI path | as stated above |
| Scratch copy | seven fixes undone one at a time, and the monitor fix on Windows | each one's test fails |
| `7886b7f`, Linux and Windows | format, clippy, the facade's tests, cross-clippy of the shell for x64 (both shapes) and ARM64; on Windows the shell's hand-off test and the exit gate on the real app and on both control builds | pass, and the gate fails on both controls |
| GitHub | `ci.yml` and `reactor-validation.yml` on the branch at `895246e`, and again at `7886b7f` | At `895246e`: [CI run 50448336355](https://github.com/faratech/wfdiag/actions/runs/50448336355) and [validation run 50448338244](https://github.com/faratech/wfdiag/actions/runs/50448338244). At `7886b7f`: [CI run 50451506342](https://github.com/faratech/wfdiag/actions/runs/50451506342) and [validation run 50451507981](https://github.com/faratech/wfdiag/actions/runs/50451507981). All four passed: the five CI jobs each time (the Windows x64 lane with 1,630 tests), and validation on x64 and ARM64 with the live-provider suites off and the exit gate run on both. |

The commit that adds this report changes no code, so the GitHub runs at `7886b7f` cover
the code that merges.

The Windows runs on this PC are checks, not gate evidence: nothing was written to
`reactor-baselines/`, and the readiness gates stay as they were.

## Wave 2: speed-ups

Measured on the same Windows 11 PC with the real collectors through the scan
coordinator, release build, standard user, three runs each. "Before" is `main` after
wave 1 (`e657b37`).

| Scan | Before | After |
| --- | --- | --- |
| Quick, 20 checks | 4.12 to 4.18 s, set by the disk breakdown, which ran out of time every run | 2.06 to 2.59 s, and the breakdown is complete every run |
| Full as a standard user, 43 checks | 4.12 to 13.04 s | 3.98 to 4.52 s, one run 8.05 s |

The Full scan now ends with the Windows Update history query (about 4 s here, and up to
12 s in some runs before and after). Its slow runs come from that provider, and in one
run each from `system_driver`, before and after; neither is something this wave changes.

| Id | Change | Measured | Issue |
| --- | --- | --- | --- |
| S2 | The disk breakdown walks each folder tree with up to eight threads, never more than half the logical processors, under the same 4-second limit. It walks the folders the advice for a full disk acts on first: the Windows Update download cache and Windows' temporary folder, then the user's temporary files, which the app can clean. The previous Windows installation, often the largest tree, follows, and the user's own folders come last. The entry cap that only mattered for one thread is raised; the time limit still bounds the walk. | Whole breakdown here (250,000 files and folders): 12.2 s on one thread, 3.7 s on four, 2.3 s on eight. Before, the 4-second limit was spent inside the temporary files, and the cleanable folders after them were never measured. | #711 |
| S1 | `processor` no longer asks for `LoadPercentage`, which samples the processor for a second. The property list is read from the class, so no property is named by hand. The processor load at scan time is still in `performance`, which the high-CPU rule reads. | `processor` 1.09 to 1.16 s before, out of the slowest six after | #712 |
| S3 | A scan starts its slowest collectors first (the disk breakdown, Windows Update history, the driver list and four others). The external tools with long command budgets keep their place, so they never hold every slot. | Before this wave, in runs where no provider stalled: 4.74 s in catalog order (one run), 4.12 and 4.13 s with the slow ones first (two runs). Each order had a run where Windows Update or `system_driver` stalled | #713 |
| S7 | `battery_report` does not run `powercfg /batteryreport` when Windows lists no battery. It returns what the battery rule already reads as "no battery". | `powercfg` took 6 to 56 s inside a scan on a desktop. Only an elevated scan runs this check, so it was not run here | #714 |
| S4 | The hosts rule matches the watched domains without allocating. | 100,000-entry block list: 70 ms per detection pass before, 1.75 ms after | #715 |
| U1 | A scan's progress and per-check results redraw only the scan. Before, each of them redrew every screen's data. | Not measured: the mock scan ends in four host passes, each also carrying a start or end event. On a real scan the passes between two checks carry only progress | #716 |
| U2 | The assistant's typewriter runs only while its page is on screen. Elsewhere, or with the window hidden, the answer goes in at once and no 60 Hz timer redraws the shell. | Not measured: no render counter on this PC. A stream on another page no longer schedules redraws | #717 |
| U6 | A transcript scroll reaches the screen only when it starts or stops auto-scroll. | Not measured, as U2 | #718 |
| H1 | A case is written to History only when it changed since its last write, and again after a write that failed. Each write decrypts and re-encrypts the whole scan record. | Unit test | #719 |
| H2 | The History worker skips a read whose requester stopped waiting: a listing, a scan, a comparison, a task detail, trends, recent cases or a plain read of the reference. A load, comparison, task detail or trend read replaced by a newer one is dropped, so the worker skips it. At shutdown every pending reply is dropped before the worker is joined, so the join does not wait for reads. | Unit tests | #720 |
| H3 | After a save, the known-good scan is read again only if the save can have pushed it out of the scans History keeps. Each read loads and decrypts its whole record. | Unit test | #721 |
| D1 | Every workflow installs the toolchain `rust-toolchain.toml` pins, and `check-version-sync.py` now fails when one does not. The workflows installed 1.99.0 with the requested components and targets, then built with 1.100.1 from the runner image. | No time saved: the old step spent about 12 s installing 1.99.0, the new one about 10 s installing 1.100.1 with its components. What changes is that clippy, rustfmt and the ARM64 target are on the toolchain cargo uses, whatever the image holds | #722 |
| B21 | #709 is fixed here: the History worker reports when it begins each request, and each request is timed from then. Each thread learns its own request's place in the queue, so another thread's request cannot shift it. A queued request fails after four timeouts (2 minutes) in which the worker began nothing, so a stuck worker cannot hold the requests behind it, while a slow queue that keeps moving fails nothing. | Unit tests | #709 |

### Not adopted

- **D2, a build cache for the validation workflow.** The repository's Actions caches
  already hold 10.48 GiB against GitHub's 10 GiB limit. A validation cache would evict
  the caches pull-request CI relies on.
- **`performance` without `LoadPercentage`.** It costs a second, but it is the figure
  the high-CPU rule reads, and replacing it would change that rule's sampling. After S2
  it no longer sets the length of a Quick or Full scan here.
- **A cap on the hosts file's entries.** The collector also keeps the file's full text,
  so a cap would not bound the size, and the rule needs every watched entry.
- **U3 to U5 (History rows, Details parsing, report body).** They change how the shell
  renders and are worth keeping only with a measured gain; this PC has no render-cost
  harness. They move to Wave 3 with U8.

### Independent review

A reviewer who took no part in the work read the whole wave. It found no deadlock and
nothing unsound in the new Windows calls. A second reviewer then read only the fixes.

| Finding | Done |
| --- | --- |
| The exit flush was counted as begun but never as sent, so later History requests were timed from the wrong request (#709 again) | Fixed: every command, the flush and the shutdown included, goes through one counted path |
| A request's place could be shifted by a request another thread sent at the same moment | Fixed: each thread learns its own request's place, and a place is taken and sent under one lock |
| The stuck-worker limit counted from queuing, so a slow queue that kept moving failed a request | Fixed: it counts from the worker's last progress |
| A hung History request could take up to four timeouts to fail, because the host was not woken when the worker began it | Fixed: the worker wakes the host as it begins each request |
| A replaced comparison was never dropped, and reads of the reference were never skipped | Fixed |
| The disk walker marked an empty or unreadable folder as cut off once the budget was spent | Fixed: the old meaning is back |
| A thread Windows would not start aborted the app, and a panic in a walker could leave the others waiting | Fixed: fewer walkers; a guard ends each folder's listing |
| The previous Windows installation, often the largest tree, was walked before the user's temporary files | Moved after them |
| The walk could inflate the CPU reading on a small PC | Walkers capped at half the logical processors; see below |
| A test of skipped reads could pass or fail by timing | Rewritten: the worker is held while the reads are abandoned |

### Costs and open questions

- **Quick checks wait in a Full scan.** With the slowest collectors started first, the
  five slots are all busy at the start of a Full scan, and the quick checks waited
  about 3 s for one in the guided-troubleshooting run. The scan ends sooner; its first
  results come later.
- **The CPU reading during a scan.** A reviewer asked whether eight walking threads
  inflate the load `performance` reports, which the high-CPU rule compares with 90 %.
  On this PC a Quick scan reported 72 to 100 % before this wave and 87 to 99 % after,
  while `performance` run on its own read 23 to 96 %: this PC's background load swings
  too much to tell. The walkers are capped at half the logical processors, so a small
  PC keeps half its processors for everything else. The question behind it is older
  than this wave: the rule samples the processor while the scan itself is running.
  Confirming that needs a quiet PC; it is a protocol row, not a fix here.
- **The guided-troubleshooting suite failed once** with a refused UI-automation click
  while the Linux tests ran on the same processor, and passed when run alone. Every
  check in this wave was run with nothing else running.

### Verification

On the committed tree (`8f21395`): on Linux, format, clippy and 1,330 tests clean, the
shell cross-linted for x64 (with and without `validation`) and ARM64, and the script
checks with 151 tests. On the Windows PC, the five commands of the `rust` CI lane with
1,647 tests and the seven real-app suites, the exit gate among them. On GitHub,
[CI run 50468125496](https://github.com/faratech/wfdiag/actions/runs/50468125496) passed
all five jobs and [validation run 50468127070](https://github.com/faratech/wfdiag/actions/runs/50468127070)
passed on x64 and ARM64. The commit that adds this section changes no code.

### Found along the way

- The test mock's held check blocked the whole scan, so a test that held "the last
  task" depended on catalog order. A held check now waits without blocking the others,
  as a real slow collector does on its own thread.

## Wave 3: structural changes

Each item was to be merged only if it met its gate. None was merged, so this wave
changes no code: S5 met its time gate but does not return the same data, and the others
did not meet theirs or could not be measured here. The measurements are on the same Windows 11 PC unless they say otherwise.

| Id | Proposed | Gate | Measured | Decision |
| --- | --- | --- | --- | --- |
| H4 | Keep the History index in memory in the worker; one write per change | Timing at 30 and 500 scans | Real encryption, 43 checks of about 6 KB each. At 30 scans: listing 1.9 ms, save 20 ms, label 11 ms. At 500: listing 18 ms, save 40 ms, label 14 ms. All on the History worker, not the window | Not merged: no operation is long enough to notice |
| H5 | Cache recent records in the worker; capture trend rows at save | Load counter | Trends (10 records) took 71 ms at 30 scans and 84 ms at 500. Loading one record five times in a row took 1.2 to 1.4 ms at best, so the ten different records of a trend cost more than ten repeated loads would; either way it is under 0.1 s on the worker | Not merged, as H4 |
| H6 | Parse a comparison once and compute what is shown on the worker | 1 MB output | Two 1.2 MB outputs compare in 25 ms, two 120 KB outputs in 2.2 ms (Linux, release). The window does this each time a changed check's details are opened; the History worker does it once per changed check when the comparison is built | Not merged: one frame or two, each time |
| S5 | A faster source for the hotfix list and the driver list | Saves 1 s or more | The servicing store in the registry lists installed packages in 0.9 s against 2.6 s for WMI, but only 3 of 5 updates match WMI's list. No driver-list alternative returns the same rows | Not merged: not the same data |
| S6 | Read each event log channel once per scan | Cost follows queries, not rows | Not measured: inside a scan the event-log checks took 0.2 to 1 s each (under 0.6 s each when run alone). They run in parallel and set no scan's length, so one pass cannot shorten a scan | Not merged |
| I1 | Cache parsed results and projections by result identity | Micro-benchmark | Not measured | Not merged |
| A1 | Show the last provider status and revalidate; one adapter per conversation | Time to first status and first delta | Not measured: needs live local and subscription providers, which this run did not use | Not merged |
| U3-U5, U8 | Memoized History rows and paging, cached Details parsing, a shared report body, list virtualization | Render cost with 500 scans | Not measured: no render-cost harness on this PC | Not merged |

What would change these decisions: a PC where History or comparisons are visibly slow,
a quiet PC with live providers for A1, and a render counter in the validation build for
the shell items.

## Close-out

- No probe was committed. The temporary Windows build copies used for this pass are
  outside the repository and are removed separately.
- The checks that need other hardware or Windows states are rows of the clean-machine
  protocol (`docs/validation/clean-machine-protocol.md`, "Device checks from the
  2026-12-19 audit").
