# Native readout validation

Use the [troubleshooting guide](../TROUBLESHOOTING.md) for the user-facing workflow. Follow the [readout test instructions](../../scripts/README.md#graphs-storage-and-repair-readouts) for the automated checks. Never exercise a destructive confirmation against real remediation ports during UI validation.

## Headless regression path

Use Linux for the portable worker and display-model tests. These commands do not open WFDiag, collect the host's inventory or approve a live repair.

~~~sh
cargo test --locked --workspace --exclude wfdiag
cargo test --locked --workspace --exclude wfdiag --features wfdiag-app/validation
cargo clippy --locked --workspace --all-targets --exclude wfdiag -- -D warnings
cargo xwin clippy --locked --workspace --all-targets --features wfdiag/validation --target x86_64-pc-windows-msvc -- -D warnings
cargo xwin clippy --locked --workspace --all-targets --features wfdiag/validation --target aarch64-pc-windows-msvc -- -D warnings
~~~

- The [53-check contract](../../crates/wfdiag-native-diagnostics/tests/readouts.rs) exercises each inspector with an example in a supported schema. It also tests missing readings. Windows catalog equality is guarded by a target-specific test.
- The [service-level cases](../../crates/wfdiag-app/tests/headless_readouts.rs) test opening areas, a scan marker inside a gap, known-good scope, a failed retry, a partial inventory and verification of the original service with a recording executor.
- The [inspection tests](../../crates/wfdiag-native-issues/src/guidance/inspect/tests.rs) cover selection across refreshes, local reveal, duplicate identities, address ranges, missing permissions and paging. The [receipt tests](../../crates/wfdiag-native-issues/src/guidance/outcomes.rs) cover the catalog and subject-specific verification.
- The [telemetry tests](../../crates/wfdiag-app/src/domain/telemetry/tracks.rs) exercise a common cursor, true zero, missing intervals, processor topology changes, separate memory pools and two identical adapter names. Local accelerator tokens and node series stay out of the serialized event.
- The [battery tests](../../crates/wfdiag-native-diagnostics/src/battery_report.rs) separate installed battery columns from dated history and check missing capacities. The [network tests](../../crates/wfdiag-native-diagnostics/src/network_path.rs) reject duplicate and reassigned adapter indices. The [timeline tests](../../crates/wfdiag-native-issues/src/guidance/tests.rs) require both sleep and wake observations and reject intervening boots.
- The [task output tests](../../crates/wfdiag-native-projection/src/task_output.rs) verify that arbitrary UTF-8 boundaries preserve the complete raw reading.

Cross-compilation checks native types and APIs. It cannot validate actual monitor availability, desktop focus, assistive technology, native layout or composition timing. The separate device procedures below require a dedicated desktop validation session.

## Record identity

[Windows driver records](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/whqlprov/win32-pnpsigneddriver) include a device ID, driver attributes and signing information. The collector uses an opaque device key for matching. [Package family, architecture and resource ID](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/package-identity-overview) distinguish package variants across versions. Desktop program changes require a matching uninstall registration and scope. Unknown or duplicate identity blocks a membership conclusion.

The local network inventory reads interface and lease fields from [adapter configuration](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-networkadapterconfiguration). It does not use the ordering of two independently returned lists to infer ownership. [System device references](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-systemdevices) are paired with [allocated resource references](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-pnpallocatedresource) only for unambiguous matches. The system-device collector performs this optional local lookup once. Never use a cached neighboring scan to attach an IRQ or DMA assignment to a new inventory.

## Data sources and boundaries

| Display | Measurement and identity | How to validate |
| --- | --- | --- |
| Volume meter | Free, used and total bytes, with a separate measurement time for live capacity. A comparison requires an identified volume, drive letter, filesystem and capacity. | Verify exact bytes and readings immediately on either side of the rule threshold. A new serial number or mismatched capacity must suppress the delta. Use `-Scenario clear -CheckMeterColors` to verify the native gauge changes from warning to normal and back. |
| Physical devices | Disk Check reads device status. For a direct GPT mapping the worker matches device identity, format, bus, size, disk number, path and partition access paths during that operation. | Inspect an ambiguous layout and confirm no association is published. A warning on another disk remains visible even when a selected volume has plenty of space. |
| Device temperature and wear | Only one matching reliability counter on a directly identified disk can supply these values. | Missing or duplicated counters remain unavailable. A reported wear percentage is a device observation. It cannot predict remaining life. |
| Disk activity | PhysicalDisk aggregate active time, seconds per transfer converted to milliseconds, read bytes per second and write bytes per second. | Switching between drives leaves the counter scope unchanged. A first sample or missing counter has no inferred zero. |
| Processes | Creation timestamp and PID. The selected trace uses the same immutable inventory and millisecond capture clock as the virtual table. See [process checks](processes.md). | Refresh a selection, remove it and reuse the PID with another timestamp. Check that the old trace and its pin disappear. Verify rates break across missing data, rollbacks and large gaps. |
| Protection and connection stages | Each named stage reflects its own reading. Network recordings aggregate response counts into ten-second intervals. | Test a local-only recording, a denied probe, partial credential-free evidence and a failed name lookup. Inspect counts without exposing adapter addresses or issuing another probe. |
| History | Session rechecks keep their source times. Raw comparisons use only the original saved results. A saved reference can predate the identity fields. A shared drive label alone cannot qualify it for a measured change. | Replace the selected reference, remove a saved scan and try two equally rated batteries with different identities. A missing identity cannot establish a battery trend or a verified change in the session timeline. |
| Actions | The command, current assessment, first verification, measured difference and user feedback have different meanings. | Confirm the original result remains dated after a new check. Repeat the check without executing a command. Answer Same after a verified change. Reopen the case and inspect the pair. |

Windows disk numbers are scoped to an observation. The code uses the [disk](https://learn.microsoft.com/en-us/windows-hardware/drivers/storage/msft-disk), [physical disk](https://learn.microsoft.com/en-us/windows-hardware/drivers/storage/msft-physicaldisk) and [partition](https://learn.microsoft.com/en-us/windows-hardware/drivers/storage/msft-partition) records together. Indirect buses, USB, RAID, virtual disks, Storage Spaces, ambiguous IDs and incomplete layouts remain separate. The additional topology queries run during Disk Check only. The [reliability counter contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/storage/msft-storagereliabilitycounter) allows identifiers from two numbering systems. Require them to agree before assigning device measurements. Per-device I/O traces are withheld without reliable attribution. The [battery status fields](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-battery) describe current charge and power status separately from the battery report.

## Performance and reliability

Run these from the repository root. The first command needs Windows. It observes up to twelve distinct system-only captures and reports availability counts without drive names, process names, hardware IDs or raw measurements.

~~~powershell
cargo run --locked -p wfdiag-native-monitor --example observe_readouts
cargo run --locked --release -p wfdiag-app --example readout_load
cargo run --locked --release -p wfdiag-app --example readout_load -- --realtime
~~~

The load example replays 1,800 ticks for each of three sizes. The fixtures combine 1, 8 and 32 volume rows with 100, 500 and 2,000 process rows respectively. It changes the display interval, pins and releases a cursor, interrupts the trace and replays a duplicate frame. The selected process is at the end of the input. The shipping Processes screen uses a virtualized foreground stream. The [process load example](processes.md) exercises this path separately. The real-time mode takes 30 minutes.

Record the machine, build profile and workload. Compare the data projection and path-generation percentiles separately. Observe private bytes, allocations and thread count after warmup. The replay excludes native layout, input dispatch, composition, real collection and the time a frame takes to reach the screen.

With the Windows validation build, the optional `-Scenario replay -MeasureCursor` run writes `cursor-timing.json`. Inspect `setValueMs` for the duration of the Windows UI Automation call and `readbackMs` for the time from its return to the matching accessible label. Both can include application work. The total describes the automation round trip, including delays when the desktop is inactive. Use a foreground trace to evaluate visible response time.

For device measurements, compare the base and candidate builds on the same desktop using the [native performance script](../../scripts/test-reactor-performance.ps1). Discard any run that loses foreground ownership. Collect Windows performance traces with the same workload, power plan, window size and scaling. Check input-to-visible-feedback and presented frames separately. The design targets are below 100 ms at the 95th percentile for interaction and below 16 ms at the 95th percentile for chart painting. Repeat while switching tabs, pausing, pinning, scrolling a large list and minimizing. Confirm no continuing process inventory while only a storage chart is visible. Keep explicit recording and pressure-alert permissions unchanged.

## Keyboard and visual review

Use the existing [device protocol](clean-machine-protocol.md) for native x64 and ARM64 evidence. Test light, dark, Windows contrast themes, reduced animation, high DPI, enlarged text up to 200%, long names, unknown sensors and narrow windows. Review the native screenshots at their display scale.

1. Use only the keyboard to find a symptom, inspect access, open Storage and select another volume. Read the byte values with Narrator. Check that the primary action remains reachable.
2. Move the chart slider one step at a time. Choose another resource and interval, inspect a gap, then choose Pin peak and Return to live. Check that focus stays put when samples arrive. Verify the source time and units without using color.
3. From a pinned graph, open the current process list. Confirm both times are described separately. Select a process, inspect the available activity metrics and return to its row. Test Back across a volume and its underlying reading.
4. Use the isolated repair fixture. Cancel the preview and the confirmation with Escape. Verify focus returns to the source and the recorder receives no action. Repeat with the simulated confirmation and check the progress and feedback states.
5. Open Settings → General → Display and graphs and change only display preferences. Confirm they survive restart. Check that privacy, automatic fixes, assistant and network permissions are unchanged. Inspect the public preview and its byte count, then cancel.

## First visit and return study

Recruit consenting beginners, regular Windows users, support volunteers and people who use a keyboard or assistive technology. Use isolated data, keep the executor in recording-only mode and avoid collecting machine names, notes or raw reports.

| Task | Observe |
| --- | --- |
| Find the drive that needs space and read its exact free bytes | Time to first correct interpretation, threshold and units, whether system-wide activity is mistaken for that drive |
| Inspect a device warning alongside a healthy volume | Whether the user recognizes that a cleanup cannot clear a hardware warning |
| Review a proposed cleanup, then cancel | Recognition of scope, permanent effects and the separate final decision |
| Inspect a small improvement, a cleared result and a timeout | Whether the user distinguishes execution from verification, finds retry without repair, and can report a continuing symptom |
| Return to a saved session after a later scan | Reference recognition, task completion, navigation errors and any inference that a repair will repeat automatically |

Record time, wrong turns, incorrect conclusions, recovery assistance, and any unintended approval for each task. Compare the same tasks on a second visit, revise the confusing controls and repeat with new participants. Human observations and hardware sign-off must come from actual sessions. Automated fixtures alone provide no usability or release certification.
