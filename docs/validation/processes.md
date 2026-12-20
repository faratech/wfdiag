# Processes verification

The [user guide](../TROUBLESHOOTING.md#manage-running-apps) describes the controls. The portable tests below exercise them with synthetic lifetimes and mock action ports. They never inspect, suspend, change or close a real application.

## Reproduce headless checks

Run from the workspace root.

```sh
cargo test --locked -p wfdiag-process-core
cargo test --locked -p wfdiag-native-remediation broker::process
cargo test --locked -p wfdiag-native-settings process_views
cargo test --locked -p wfdiag-app --test headless_processes
cargo test --locked -p wfdiag-app --lib process_timeline
cargo run --locked --release -p wfdiag-process-core --example process_load
```

The [load example](../../crates/wfdiag-process-core/examples/process_load.rs) replays 100, 500, 2,000, 5,000 and 10,000 rows. It warms each path for 12 iterations and prints median, 95th and 99th percentile times in nanoseconds over 200 measured iterations. Run several times under comparable load. The first three paths isolate capture and CPU ordering, a cached name filter and sort, and a cached tree. The final path includes synthetic capture, worker wake and delivery, ordering checks, scale calculation, and compact and exact formatting for 24 visible rows with eight on either side. Refresh is requested directly to avoid measuring time spent waiting for a scheduled tick.

These timings cover portable Rust. Native system calls, driver counters, Windows identity lookup, WinUI layout, GPU presentation and accessibility behavior require separate Windows evidence. Cross-compilation cannot establish device performance or operating-system permission behavior.

## What the checks cover

| Area | Expected result |
| --- | --- |
| [Native record layout](../../crates/wfdiag-process-core/src/windows_records.rs) | Reject partial data, malformed offsets and duplicate lifetimes. Thread observations distinguish running, waiting, I/O wait, suspension and unknown state. |
| [Inventory and table](../../crates/wfdiag-process-core/tests/inventory.rs) | Stable row keys, exact creation stamps, validated ancestry, deep and cyclic trees, independent layouts, bounded viewports, hidden context, keyboard match navigation, real zeroes and unavailable rates. |
| [Worker](../../crates/wfdiag-process-core/tests/watch.rs) | Coalesce requests, retire late replies, reuse a paused capture, preserve a stale observation after failure and fetch optional facts only for visible rows, the selected subject or a global sort or filter. |
| [Activity](../../crates/wfdiag-app/src/domain/process_timeline.rs) | Hold a subsecond reading, preserve gaps, label units and distinguish the scope of a process ranking from a pinned system reading. |
| [Broker](../../crates/wfdiag-native-remediation/src/broker/process/tests.rs) | Enforce owner restrictions and protected targets, expire grants, reject duplicates and incompatible processor groups, skip changed targets and cancel remaining work. |
| [Facade](../../crates/wfdiag-app/tests/headless_processes.rs) | Exercise real service scheduling with fake ports. Cover both warnings, hidden and new descendants, ownership changes, PID reuse, private field retirement, outcome measurements, relaunch and failed resume. |
| [Settings](../../crates/wfdiag-native-settings/src/lib.rs) | Restore older documents and persist only display mode, refresh speed and normalized layouts. Never persist command text, environment values, account filters or authority. |

## Windows boundary

The native collector and the action executor use different handles. Every action opens and verifies its own handle. A batch preview can share a single window or thread inventory. That cache expires with preparation. The executor compares fresh observations with the frozen decision and verifies the postcondition before claiming success.

The foreground view requests optional metadata for the current viewport and a small buffer. Global sort and owner filtering request their own counters across the inventory. The selected inspector requests its own device counters. The two-minute process ranking states how many measurements were available. The inspector can plot 17 counters over one minute. A post-action CPU interval must begin after the operation has settled. Exiting the screen drops its reader. Performance recordings and the assistant do not take ownership of it.

The visual fixture uses the same virtual table as the live screen. It supplies the 19 Store reference observations from [the validation module](../../apps/wfdiag/src/fixtures/visual.rs), with no actionable creation stamps or native backend. The [existing release and device gates](../REACTOR_MIGRATION.md) still apply.

## Provenance

The [process core](../../crates/wfdiag-process-core/) and the Windows adapters adapt filtering, native inventory and counter handling, tree construction, image checks and control patterns from htop-win 0.3.0, revision `e145cb796434cca1af0bb90b54fa3c2f459bb468`. The [MIT notice](../../crates/wfdiag-process-core/LICENSE-htop-win) is also available from About. WFDiag has no runtime dependency on a separate htop installation.
