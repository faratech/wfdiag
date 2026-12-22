//! How long a scan waits for one collector before moving on.
//!
//! A scan used to wait forever on a single task: a slow `defrag /A`, a hung
//! WMI provider or a stalled file read parked the whole run at N-1 of N with
//! no way out but cancelling. Every task now has a deadline; when it passes,
//! the task is reported as a collection error naming the deadline and the
//! scan completes. The collector thread itself cannot be interrupted and
//! finishes (or hits its own command timeout) in the background; its late
//! result is discarded.

use std::time::Duration;

/// The deadline for any task not listed below.
pub const DEFAULT_TASK_DEADLINE: Duration = Duration::from_secs(60);

/// Tasks that legitimately take longer: external tools with their own
/// command budgets, and collectors that walk large stores.
const DEADLINES: &[(&str, u64)] = &[
    // Only a progressing read-only image scan gets extra time. Leave 30 s
    // for the executor to stop, collect its output and release handles.
    (
        "dism_scan_health",
        wfdiag_native_core::security::IMAGE_SCAN_LIMIT.as_secs() + 30,
    ),
    ("dism_health", 200),
    ("chkdsk", 200),
    ("disk_fragmentation", 240),
    ("dxdiag", 150),
    ("battery_report", 120),
    // Windows Update Agent COM history can be slow on old installations.
    ("windows_update", 120),
    // Event-log channels and large WMI classes.
    ("event_logs", 90),
    ("windows_update_events", 90),
    ("sleep_history", 90),
    ("event_codes_critical", 90),
    ("installed_programs", 90),
    ("store_apps", 90),
    ("scheduled_tasks", 90),
    ("services", 90),
    ("drivers_list", 90),
    ("system_driver", 90),
    ("system_devices", 90),
    ("processes", 90),
    // Collectors with their own inner budgets.
    ("disk_usage", 30),
    ("minidump", 30),
    ("network_path", 15),
];

/// The longest deadline of a check that normally answers within seconds. The
/// checks above it are external tools with their own command budgets (image
/// and disk checks, the DirectX and battery reports) or stores that can take
/// minutes to read. A caller that waits a short, fixed time for one check,
/// as the assistant's tool call does, should not start those.
pub const INTERACTIVE_TASK_DEADLINE: Duration = Duration::from_secs(90);

/// Whether `task_id` is a check that normally answers within seconds.
#[must_use]
pub fn is_interactive(task_id: &str) -> bool {
    task_deadline(task_id) <= INTERACTIVE_TASK_DEADLINE
}

/// The deadline for `task_id`.
#[must_use]
pub fn task_deadline(task_id: &str) -> Duration {
    DEADLINES
        .iter()
        .find(|(id, _)| *id == task_id)
        .map_or(DEFAULT_TASK_DEADLINE, |(_, secs)| {
            Duration::from_secs(*secs)
        })
}

/// Collectors that take a second or more on an ordinary PC, slowest first,
/// as measured on a Windows 11 PC on 2026-12-19. A scan starts these before
/// the others, so the quick checks fill the remaining slots while they run
/// instead of the slowest one starting last and setting the scan's length.
///
/// The external tools with long command budgets (image and disk checks, the
/// DirectX and battery reports) are left where they are: they can run for
/// minutes whatever their place, and putting several of them first would
/// hold every slot while the quick checks wait.
const SLOWEST_FIRST: &[&str] = &[
    "disk_usage",
    "windows_update",
    "drivers_list",
    "system_driver",
    "printer",
    "performance",
    "event_codes_critical",
];

/// The order a scan starts its tasks in: the slow collectors first, slowest
/// first, then the rest in the order given.
#[must_use]
pub fn start_order(mut task_ids: Vec<String>) -> Vec<String> {
    task_ids.sort_by_key(|id| {
        SLOWEST_FIRST
            .iter()
            .position(|slow| *slow == id.as_str())
            .unwrap_or(SLOWEST_FIRST.len())
    });
    task_ids
}

/// How much time the drives of one `disk_fragmentation` check share.
const DRIVES_BUDGET: Duration = Duration::from_secs(200);

/// How long the next drive may take, or `None` when too little is left to
/// start it.
#[must_use]
pub fn next_drive_limit(elapsed: Duration) -> Option<Duration> {
    DRIVES_BUDGET
        .checked_sub(elapsed)
        .filter(|left| *left >= Duration::from_secs(5))
}

/// The collection error a timed-out task reports.
#[must_use]
pub fn deadline_error(task_name: &str, deadline: Duration) -> String {
    format!(
        "{task_name} did not finish within {} s. The scan continued without it; run this \
         check on its own from Diagnostics to retry, and if it keeps timing out the \
         underlying Windows component (WMI, the event log, or the tool it runs) is stalling.",
        deadline.as_secs()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_ends_before_the_check_that_runs_it() {
        for (task, tool) in [
            ("dism_health", "dism"),
            ("chkdsk", "chkdsk"),
            ("dxdiag", "dxdiag"),
            ("battery_report", "powercfg"),
            ("driver_verifier", "verifier"),
        ] {
            let limit = wfdiag_native_core::security::command_timeout(tool);
            assert!(limit < task_deadline(task), "{task}");
        }
        for elapsed in [0, 100, 194] {
            let elapsed = Duration::from_secs(elapsed);
            let limit = next_drive_limit(elapsed).unwrap();
            assert!(elapsed + limit < task_deadline("disk_fragmentation"));
        }
        assert_eq!(next_drive_limit(Duration::from_secs(199)), None);
        assert_eq!(next_drive_limit(Duration::from_secs(400)), None);
    }

    #[test]
    fn a_scan_starts_its_slow_collectors_first_and_keeps_the_rest_in_order() {
        let given: Vec<String> = [
            "os_info",
            "performance",
            "chkdsk",
            "services",
            "disk_usage",
            "hosts_file",
            "windows_update",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            start_order(given),
            [
                "disk_usage",
                "windows_update",
                "performance",
                "os_info",
                "chkdsk",
                "services",
                "hosts_file",
            ]
        );
        assert_eq!(start_order(Vec::new()), Vec::<String>::new());
        let mut listed = SLOWEST_FIRST.to_vec();
        listed.sort_unstable();
        listed.dedup();
        assert_eq!(listed.len(), SLOWEST_FIRST.len(), "duplicate task id");
        for tool in [
            "dism_scan_health",
            "dism_health",
            "chkdsk",
            "disk_fragmentation",
            "dxdiag",
            "battery_report",
        ] {
            assert!(
                !SLOWEST_FIRST.contains(&tool),
                "{tool} is a long-running tool"
            );
        }
    }

    #[test]
    fn every_deadline_is_bounded_and_the_default_is_a_minute() {
        assert_eq!(DEFAULT_TASK_DEADLINE, Duration::from_secs(60));
        for (id, secs) in DEADLINES {
            if *id == "dism_scan_health" {
                assert_eq!(*secs, 930);
            } else {
                assert!((15..=330).contains(secs), "{id}: {secs}");
            }
        }
        let mut ids: Vec<&str> = DEADLINES.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), DEADLINES.len(), "duplicate task id");
        assert_eq!(task_deadline("minidump"), Duration::from_secs(30));
        assert_eq!(task_deadline("os_info"), DEFAULT_TASK_DEADLINE);
        // The ordinary checks and the large readers are interactive. Only
        // the tools with their own long command budgets are not.
        for quick in ["os_info", "event_logs", "drivers_list", "disk_usage"] {
            assert!(is_interactive(quick), "{quick}");
        }
        let slow: Vec<_> = DEADLINES
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !is_interactive(id))
            .collect();
        assert_eq!(
            slow,
            [
                "dism_scan_health",
                "dism_health",
                "chkdsk",
                "disk_fragmentation",
                "dxdiag",
                "battery_report",
                "windows_update",
            ]
        );
        assert!(
            deadline_error("BSOD Minidumps", task_deadline("minidump")).contains("within 30 s")
        );
    }
}
