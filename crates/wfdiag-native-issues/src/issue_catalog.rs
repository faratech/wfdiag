//! Issue catalog: the single registry of every known issue wfdiag can detect.
//!
//! Architecture: metadata (ids, categories, titles, recommendations, the
//! remediation mapping) lives HERE in a static spec table; detection logic
//! stays as small pure functions in [`crate::issue_detector`] (bitfields and
//! date math don't belong in a data DSL). `detect_all` iterates the catalog,
//! so detectors can never drift from their metadata, and catalog invariants
//! are enforced by tests instead of hand-pinned id lists.

#[cfg(test)]
use crate::diagnostics::TaskResult;
use crate::diagnostics::TaskResultLookup;
use crate::issue_detector as det;
use crate::remediation::RemediationSummary;
use crate::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Issue {
    pub id: String,
    pub category: String,
    pub severity: IssueSeverity,
    pub status: IssueStatus,
    pub title: String,
    pub description: String,
    pub recommendation: String,
    pub detected: bool,
    /// Diagnostic tasks this issue was derived from (frontend "Ask AI" uses
    /// these to attach the relevant raw data to the chat prompt)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_tasks: Option<Vec<String>>,
    /// The vetted remediation for this issue, when one applies
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<RemediationSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IssueSeverity {
    Critical,
    Warning,
    Info,
    Ok,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStatus {
    Detected,
    Ok,
    /// The diagnostic did not provide enough trustworthy evidence to decide.
    Unknown,
    /// Legacy wire value retained for old stored scans. New detections use
    /// `Unknown` instead.
    Skipped,
}

/// Everything a detector may consume. The clock and the temp-file count are
/// injected so every detector is deterministic in tests (no env probing, no
/// wall-clock reads inside detection logic).
pub struct DetectCtx<'a> {
    pub results: &'a dyn TaskResultLookup,
    pub now: Timestamp,
    /// Entry count of the user's temp directory; None = unknown (not detected)
    pub temp_file_count: Option<usize>,
    /// Per-run memo of one task's parsed JSON, shared by every detector:
    /// previously each rule re-parsed the same collector output, up to six
    /// times for one task (2026-09-03 audit).
    pub parsed_cache:
        std::cell::RefCell<HashMap<String, Option<std::sync::Arc<serde_json::Value>>>>,
}

impl DetectCtx<'_> {
    /// Parse one task's successful output as JSON, memoized per run.
    pub(crate) fn cached_task_json(
        &self,
        task_id: &str,
    ) -> Option<std::sync::Arc<serde_json::Value>> {
        let result = self.results.get_task_result(task_id)?;
        if !result.success {
            return None;
        }
        if let Some(hit) = self.parsed_cache.borrow().get(task_id) {
            return hit.clone();
        }
        let parsed = serde_json::from_str::<serde_json::Value>(&result.output)
            .ok()
            .map(std::sync::Arc::new);
        self.parsed_cache
            .borrow_mut()
            .insert(task_id.to_string(), parsed.clone());
        parsed
    }
}

/// A positive detection: dynamic description plus an optional severity
/// override (e.g. a count crossing a higher threshold upgrades to Critical)
/// and an optional evidence-dependent remediation (e.g. the fix for the
/// largest reclaimable disk consumer).
pub struct Detection {
    pub severity: Option<IssueSeverity>,
    pub description: String,
    /// A remediation chosen from the evidence. It is honoured only when the
    /// spec lists it (its default or one of `alternate_remediations`);
    /// anything else silently falls back to the spec's default, so a detector
    /// can never widen the closed remediation set.
    pub remediation_id: Option<&'static str>,
    /// Positive evidence that is not complete enough to act on: the issue is
    /// shown, but carries no remediation, so no automation can select it.
    pub remediation_withheld: bool,
}

/// The result of evaluating one catalog rule. A detector may only report
/// `Clear` after its source task passed schema/evidence validation; missing,
/// malformed, partial, or access-denied evidence is always `Unknown`.
pub enum DetectionOutcome {
    Detected(Detection),
    Clear,
    Unknown(String),
}

impl Detection {
    pub fn new(description: impl Into<String>) -> Self {
        Self {
            severity: None,
            description: description.into(),
            remediation_id: None,
            remediation_withheld: false,
        }
    }

    pub fn with_severity(description: impl Into<String>, severity: IssueSeverity) -> Self {
        Self {
            severity: Some(severity),
            description: description.into(),
            remediation_id: None,
            remediation_withheld: false,
        }
    }

    /// Point the issue at an evidence-dependent remediation.
    #[must_use]
    pub fn with_remediation(mut self, remediation_id: &'static str) -> Self {
        self.remediation_id = Some(remediation_id);
        self
    }

    /// Report the finding without offering any remediation for it.
    #[must_use]
    pub const fn withhold_remediation(mut self) -> Self {
        self.remediation_withheld = true;
        self
    }
}

pub type DetectFn = fn(&DetectCtx) -> Option<Detection>;

pub struct IssueSpec {
    pub id: &'static str,
    pub category: &'static str,
    pub default_severity: IssueSeverity,
    /// Title when detected
    pub title: &'static str,
    /// Title/description when NOT detected
    pub ok_title: &'static str,
    pub ok_description: &'static str,
    pub recommendation: &'static str,
    /// Diagnostic task ids this detector reads (must exist in get_all_tasks)
    pub source_tasks: &'static [&'static str],
    /// Remediation from the remediation catalog, when one applies
    pub remediation_id: Option<&'static str>,
    /// Further catalog remediations a detector may select from the evidence
    /// (see [`Detection::with_remediation`]). Closed and catalog-checked.
    pub alternate_remediations: &'static [&'static str],
    pub detect: DetectFn,
}

/// The full issue catalog. Order is display order (roughly: severity-prone
/// hardware/security first, hygiene last).
pub fn catalog() -> &'static [IssueSpec] {
    &[
        IssueSpec {
            id: "low_disk_space",
            category: "Storage",
            default_severity: IssueSeverity::Critical,
            title: "Low Disk Space",
            ok_title: "Disk Space",
            ok_description: "All measured drives have at least 10% free space.",
            recommendation: "Review the affected drive in Storage settings. Move large files or remove items you no longer need.",
            source_tasks: &["logical_disk"],
            remediation_id: Some("open_storage_settings"),
            alternate_remediations: &[
                "empty_recycle_bin",
                "windows_update_reset",
                "clear_windows_temp",
                "open_downloads_folder",
                "clear_temp_files",
                "open_disk_cleanup",
            ],
            detect: det::detect_low_disk_space,
        },
        IssueSpec {
            id: "space_consumers",
            category: "Storage",
            default_severity: IssueSeverity::Info,
            title: "Large Items to Review",
            ok_title: "Disk Space Breakdown",
            ok_description: "No large cleanup or review items were found on the system drive.",
            recommendation: "Review the largest items first. Keep personal files you need and check what will be removed before cleaning up.",
            source_tasks: &["disk_usage"],
            remediation_id: Some("open_storage_settings"),
            alternate_remediations: &[
                "open_downloads_folder",
                "clear_temp_files",
                "clear_windows_temp",
                "empty_recycle_bin",
                "windows_update_reset",
                "open_disk_cleanup",
            ],
            detect: det::detect_space_consumers,
        },
        IssueSpec {
            id: "disk_fragmentation",
            category: "Storage",
            default_severity: IssueSeverity::Warning,
            title: "High Disk Fragmentation",
            ok_title: "Disk Fragmentation",
            ok_description: "No measured drive exceeds 20% fragmentation.",
            recommendation: "Optimize the drive. Windows normally does this weekly; running it now brings the schedule up to date.",
            source_tasks: &["disk_fragmentation"],
            remediation_id: Some("optimize_drives"),
            alternate_remediations: &["open_defrag"],
            detect: det::detect_disk_fragmentation,
        },
        IssueSpec {
            id: "unsigned_drivers",
            category: "Drivers",
            default_severity: IssueSeverity::Warning,
            title: "Unsigned Drivers Detected",
            ok_title: "Driver Signatures",
            ok_description: "All drivers are properly signed.",
            recommendation: "Update drivers from manufacturer websites.",
            source_tasks: &["drivers_list"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_unsigned_drivers,
        },
        IssueSpec {
            id: "event_log_errors",
            category: "Logs",
            default_severity: IssueSeverity::Warning,
            title: "Event Log Errors",
            ok_title: "Event Logs",
            ok_description: "No critical errors found in event logs.",
            recommendation: "Review event logs for details.",
            source_tasks: &["event_logs"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_event_log_errors,
        },
        IssueSpec {
            id: "stopped_services",
            category: "Services",
            default_severity: IssueSeverity::Warning,
            title: "Stopped Services",
            ok_title: "Core Windows Services",
            ok_description: "Supported core automatic services are running normally.",
            recommendation: "Start stopped core services or investigate why they failed.",
            source_tasks: &["services"],
            remediation_id: Some("start_critical_services"),
            alternate_remediations: &[],
            detect: det::detect_stopped_services,
        },
        IssueSpec {
            id: "high_cpu_usage",
            category: "Performance",
            default_severity: IssueSeverity::Warning,
            title: "High CPU Usage",
            ok_title: "CPU Usage",
            ok_description: "CPU usage is within normal range (<90%).",
            recommendation: "See which programs are using the processor on the Processes page and close the ones you do not need.",
            source_tasks: &["performance"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_high_cpu_usage,
        },
        IssueSpec {
            id: "high_memory_usage",
            category: "Performance",
            default_severity: IssueSeverity::Warning,
            title: "High Memory Usage",
            ok_title: "Memory Usage",
            ok_description: "Memory usage is within normal range (<90%).",
            recommendation: "See which programs are using the most memory on the Processes page and close the ones you do not need.",
            source_tasks: &["performance"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_high_memory_usage,
        },
        IssueSpec {
            id: "pending_windows_updates",
            category: "System",
            default_severity: IssueSeverity::Info,
            title: "Windows Reports Pending Updates",
            ok_title: "Pending Windows Updates",
            ok_description: "Windows reports no pending updates.",
            recommendation: "Open Windows Update to review and install the pending updates.",
            source_tasks: &["windows_update"],
            remediation_id: Some("open_windows_update"),
            alternate_remediations: &[],
            detect: det::detect_pending_windows_updates,
        },
        IssueSpec {
            id: "windows_update_failing",
            category: "System",
            default_severity: IssueSeverity::Warning,
            title: "Windows Update Keeps Failing",
            ok_title: "Windows Update Installs",
            ok_description: "No unresolved Windows Update failure was found in the checked 30-day window.",
            recommendation: "Run the suggested fix, then open Windows Update and check for updates again. If the same code returns, note it when asking for help.",
            source_tasks: &["windows_update_events"],
            remediation_id: Some("windows_update_reset"),
            alternate_remediations: &[
                "dism_restorehealth",
                "enable_windows_update_service",
                "open_disk_cleanup",
                "clear_temp_files",
                "open_network_settings",
                "restart_system",
            ],
            detect: det::detect_windows_update_failing,
        },
        IssueSpec {
            id: "windows_update_service_disabled",
            category: "Services",
            default_severity: IssueSeverity::Warning,
            title: "Windows Update Service Is Disabled",
            ok_title: "Windows Update Service",
            ok_description: "The Windows Update service (wuauserv) is allowed to start.",
            recommendation: "Enable the Windows Update service so security updates can install again; some 'update blocker' tools disable it silently.",
            source_tasks: &["services"],
            remediation_id: Some("enable_windows_update_service"),
            alternate_remediations: &[],
            detect: det::detect_windows_update_service_disabled,
        },
        IssueSpec {
            id: "firewall_disabled",
            category: "Security",
            default_severity: IssueSeverity::Critical,
            title: "Firewall Disabled",
            ok_title: "Firewall Status",
            ok_description: "Firewall is enabled and protecting your system.",
            recommendation: "Turn the firewall on for every network profile.",
            source_tasks: &["firewall_status"],
            remediation_id: Some("enable_firewall"),
            alternate_remediations: &["open_security_center"],
            detect: det::detect_firewall_disabled,
        },
        IssueSpec {
            id: "temp_files",
            category: "Performance",
            default_severity: IssueSeverity::Warning,
            title: "Excessive Temporary Files",
            ok_title: "Temporary Files",
            ok_description: "Temporary files are within normal limits.",
            recommendation: "Clean temporary files to free disk space.",
            source_tasks: &[],
            remediation_id: Some("clear_temp_files"),
            alternate_remediations: &[],
            detect: det::detect_temp_files,
        },
        IssueSpec {
            id: "dns_misconfigured",
            category: "Network",
            default_severity: IssueSeverity::Warning,
            title: "DNS Not Configured",
            ok_title: "DNS Configuration",
            ok_description: "Network adapters have DNS servers configured.",
            recommendation: "Set DNS servers on the adapter (or re-enable DHCP) — without \
                             them name resolution fails even though the network is up.",
            source_tasks: &["network_adapter"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_dns_misconfigured,
        },
        IssueSpec {
            id: "no_internet",
            category: "Network",
            default_severity: IssueSeverity::Warning,
            title: "No Internet Connection",
            ok_title: "Internet Connection",
            ok_description: "The connectivity test reached the internet.",
            recommendation: "Check the cable or Wi-Fi and renew the network address. If the router answers but the internet does not, the problem is on the provider's side.",
            source_tasks: &["network_path"],
            remediation_id: Some("renew_ip_lease"),
            alternate_remediations: &["open_network_settings", "network_reset"],
            detect: det::detect_no_internet,
        },
        IssueSpec {
            id: "gateway_unreachable",
            category: "Network",
            default_severity: IssueSeverity::Warning,
            title: "Router Not Reachable",
            ok_title: "Router Reachability",
            ok_description: "The default gateway answered, or the internet beyond it did.",
            recommendation: "Renew the network address, then reconnect to Wi-Fi or reseat the cable and restart the router. 'Reset network stack' is the next step if the adapter is the problem.",
            source_tasks: &["network_path"],
            remediation_id: Some("renew_ip_lease"),
            alternate_remediations: &["open_network_settings", "network_reset"],
            detect: det::detect_gateway_unreachable,
        },
        IssueSpec {
            id: "dns_resolution_failing",
            category: "Network",
            default_severity: IssueSeverity::Warning,
            title: "Web Addresses Do Not Resolve",
            ok_title: "DNS Resolution",
            ok_description: "The connectivity test resolved a well-known name.",
            recommendation: "Flush the DNS cache first; if names still fail, set the adapter's DNS server to 1.1.1.1 or 8.8.8.8 in Network settings, or run 'Reset network stack' from Maintenance.",
            source_tasks: &["network_path"],
            remediation_id: Some("flush_dns"),
            alternate_remediations: &[],
            detect: det::detect_dns_resolution_failing,
        },
        IssueSpec {
            id: "smart_failure_predicted",
            category: "Storage",
            default_severity: IssueSeverity::Critical,
            title: "Disk Failure Predicted (SMART)",
            ok_title: "Disk SMART Status",
            ok_description: "No disk is predicting failure.",
            recommendation: "Back up your data immediately and replace the disk.",
            source_tasks: &["chkdsk"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_smart_failure_predicted,
        },
        IssueSpec {
            id: "disk_unhealthy",
            category: "Storage",
            default_severity: IssueSeverity::Warning,
            title: "Disk Health Degraded",
            ok_title: "Disk Health",
            ok_description: "All physical disks report healthy status.",
            recommendation: "Back up important data and monitor the disk closely.",
            source_tasks: &["chkdsk"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_disk_unhealthy,
        },
        IssueSpec {
            id: "dism_corruption",
            category: "System",
            default_severity: IssueSeverity::Warning,
            title: "Windows Component Store Corruption",
            ok_title: "Windows Image Health",
            ok_description: "The Windows component store is healthy.",
            recommendation: "Run the DISM repair to restore the component store.",
            source_tasks: &["dism_health"],
            remediation_id: Some("dism_restorehealth"),
            alternate_remediations: &[],
            detect: det::detect_dism_corruption,
        },
        IssueSpec {
            id: "bsod_recent",
            category: "Debug",
            default_severity: IssueSeverity::Critical,
            title: "Recent Blue Screen Crashes",
            ok_title: "Blue Screen Crashes",
            ok_description: "No crash dumps from the last 30 days.",
            recommendation: "Start with the next step for the decoded cause. To get help, copy the minidumps (Diagnostics > Debug) and share them on WindowsForum together with the stop code.",
            source_tasks: &["minidump"],
            remediation_id: None,
            alternate_remediations: &[
                "open_device_manager",
                "open_memory_diagnostic",
                "schedule_memory_diagnostic",
                "sfc_scannow",
            ],
            detect: det::detect_bsod_recent,
        },
        IssueSpec {
            id: "kernel_power_crashes",
            category: "System",
            default_severity: IssueSeverity::Critical,
            title: "Power-Loss Crashes (Kernel-Power 41)",
            ok_title: "Kernel-Power Events",
            ok_description: "No power-loss crash events in the last 7 days.",
            recommendation: "Check PSU/power cabling, overheating and driver crashes; review what happened right before each event.",
            source_tasks: &["event_codes_critical"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_kernel_power_crashes,
        },
        IssueSpec {
            id: "unexpected_shutdowns",
            category: "System",
            default_severity: IssueSeverity::Warning,
            title: "Unexpected Shutdowns",
            ok_title: "Shutdown Events",
            ok_description: "No unexpected shutdowns in the last 7 days.",
            recommendation: "Correlate the times with power events or crashes; check Reliability Monitor.",
            source_tasks: &["event_codes_critical"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_unexpected_shutdowns,
        },
        IssueSpec {
            id: "disk_io_errors",
            category: "Storage",
            default_severity: IssueSeverity::Warning,
            title: "Disk I/O Errors Logged",
            ok_title: "Disk I/O Events",
            ok_description: "No disk I/O error events in the last 7 days.",
            recommendation: "Back up the affected disk, check SATA/NVMe cabling and run the disk health check.",
            source_tasks: &["event_codes_critical"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_disk_io_errors,
        },
        IssueSpec {
            id: "whea_errors",
            category: "Hardware",
            default_severity: IssueSeverity::Warning,
            title: "Hardware Errors (WHEA)",
            ok_title: "Hardware Error Events",
            ok_description: "No WHEA hardware error events in the last 7 days.",
            recommendation: "Check CPU/RAM stability (disable overclocks, run memtest) and update firmware.",
            source_tasks: &["event_codes_critical"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_whea_errors,
        },
        IssueSpec {
            id: "service_crash_loops",
            category: "Services",
            default_severity: IssueSeverity::Warning,
            title: "Services Crashing Repeatedly",
            ok_title: "Service Stability",
            ok_description: "No repeated service crashes in the last 7 days.",
            recommendation: "Identify the crashing service in the event log and reinstall or update its application.",
            source_tasks: &["event_codes_critical"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_service_crash_loops,
        },
        IssueSpec {
            id: "device_manager_errors",
            category: "Hardware",
            default_severity: IssueSeverity::Warning,
            title: "Devices With Problems",
            ok_title: "Device Status",
            ok_description: "No devices report Device Manager problem codes.",
            recommendation: "Open Device Manager and update or reinstall the flagged drivers.",
            source_tasks: &["device_errors"],
            remediation_id: Some("open_device_manager"),
            alternate_remediations: &[],
            detect: det::detect_device_manager_errors,
        },
        IssueSpec {
            id: "defender_disabled",
            category: "Security",
            default_severity: IssueSeverity::Critical,
            title: "Antivirus Disabled",
            ok_title: "Antivirus Status",
            ok_description: "An antivirus product is active.",
            recommendation: "Enable Windows Security (or your AV product) immediately.",
            source_tasks: &["defender_status"],
            remediation_id: Some("open_security_center"),
            alternate_remediations: &[],
            detect: det::detect_defender_disabled,
        },
        IssueSpec {
            id: "realtime_protection_off",
            category: "Security",
            default_severity: IssueSeverity::Critical,
            title: "Real-Time Protection Is Off",
            ok_title: "Real-Time Protection",
            ok_description: "Microsoft Defender reports that real-time protection is on.",
            recommendation: "Turn real-time protection back on in Windows Security; if it keeps turning off, run a full scan — some malware disables it.",
            source_tasks: &["defender_health"],
            remediation_id: Some("open_security_center"),
            alternate_remediations: &[],
            detect: det::detect_realtime_protection_off,
        },
        IssueSpec {
            id: "defender_definitions_stale",
            category: "Security",
            default_severity: IssueSeverity::Warning,
            title: "Antivirus Definitions Are Out of Date",
            ok_title: "Antivirus Definitions",
            ok_description: "Microsoft Defender's security intelligence was updated within the last week.",
            recommendation: "Update Microsoft Defender's protection definitions; if that fails, run the Windows Update fix.",
            source_tasks: &["defender_health"],
            remediation_id: Some("update_defender_signatures"),
            alternate_remediations: &["open_security_center", "windows_update_reset"],
            detect: det::detect_defender_definitions_stale,
        },
        IssueSpec {
            id: "defender_quick_scan_overdue",
            category: "Security",
            default_severity: IssueSeverity::Info,
            title: "No Antivirus Scan This Month",
            ok_title: "Recent Antivirus Scan",
            ok_description: "Microsoft Defender ran a scan within the last 30 days.",
            recommendation: "Run a Microsoft Defender quick scan; it takes a few minutes.",
            source_tasks: &["defender_health"],
            remediation_id: Some("defender_quick_scan"),
            alternate_remediations: &["open_security_center"],
            detect: det::detect_defender_quick_scan_overdue,
        },
        IssueSpec {
            id: "pending_reboot",
            category: "System",
            default_severity: IssueSeverity::Warning,
            title: "Windows Restart Required",
            ok_title: "Restart Requirement",
            ok_description: "Windows Update and component servicing do not report a required restart.",
            recommendation: "Restart Windows to complete the operation identified above. If the same marker remains afterward, re-run this check before restarting again.",
            source_tasks: &["pending_reboot"],
            remediation_id: Some("restart_system"),
            alternate_remediations: &[],
            detect: det::detect_pending_reboot,
        },
        IssueSpec {
            id: "page_file_pressure",
            category: "Performance",
            default_severity: IssueSeverity::Warning,
            title: "Memory Commit Pressure",
            ok_title: "Memory Commit",
            ok_description: "Commit charge (RAM + page file) is within normal limits.",
            recommendation: "Close memory-heavy programs (the Processes page shows them) or add memory.",
            source_tasks: &["performance"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_page_file_pressure,
        },
        IssueSpec {
            id: "battery_degraded",
            category: "Hardware",
            default_severity: IssueSeverity::Warning,
            title: "Battery Significantly Degraded",
            ok_title: "Battery Health",
            ok_description: "Battery health is acceptable (or no battery present).",
            recommendation: "Consider replacing the battery; reduce charge cycles by avoiding deep discharges.",
            source_tasks: &["battery_report"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_battery_degraded,
        },
        IssueSpec {
            id: "startup_bloat",
            category: "Performance",
            default_severity: IssueSeverity::Info,
            title: "Many Startup Programs",
            ok_title: "Startup Programs",
            ok_description: "Startup program count is reasonable.",
            recommendation: "Disable unneeded startup entries in Task Manager's Startup tab.",
            source_tasks: &["startup_command"],
            remediation_id: Some("open_task_manager"),
            alternate_remediations: &[],
            detect: det::detect_startup_bloat,
        },
        IssueSpec {
            id: "outdated_drivers",
            category: "Drivers",
            default_severity: IssueSeverity::Info,
            title: "Older Display/Network Driver Package",
            ok_title: "Driver Package Age",
            ok_description: "No display or network driver package is more than five years old.",
            recommendation: "Driver age alone does not prove a problem. Check the PC or device manufacturer's support page if you are troubleshooting a related symptom.",
            source_tasks: &["drivers_list"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_outdated_drivers,
        },
        IssueSpec {
            id: "hosts_file_hijack",
            category: "Security",
            default_severity: IssueSeverity::Critical,
            title: "Hosts File Hijack Suspected",
            ok_title: "Hosts File",
            ok_description: "No suspicious hosts-file redirections.",
            recommendation: "Review the hosts file and run a full antivirus scan; do not log into redirected sites.",
            source_tasks: &["hosts_file"],
            remediation_id: None,
            alternate_remediations: &[],
            detect: det::detect_hosts_file_hijack,
        },
    ]
}

/// Run every catalog detector against the context. Always returns one Issue
/// per spec. A clear result is emitted only when the source evidence is both
/// successful and complete enough for that particular rule.
#[cfg(test)]
pub(crate) fn detect_all(ctx: &DetectCtx) -> Vec<Issue> {
    detect_all_with(ctx, &crate::remediation::summary)
}

/// Run every catalog detector using an injected read-only remediation-summary
/// resolver. Native shells use this entry point so issue detection stays
/// independent from the action broker and cannot execute a remediation.
pub fn detect_all_with(
    ctx: &DetectCtx,
    remediation_summary: &dyn Fn(&str) -> Option<RemediationSummary>,
) -> Vec<Issue> {
    catalog()
        .iter()
        .map(|spec| {
            // The catalog lists the quick source for ordinary checks.
            // An optional deep scan can independently establish a verdict.
            let image = (spec.id == crate::windows_image::RULE)
                .then(|| crate::windows_image::ImageHealth::read(ctx));
            let outcome = image.map_or_else(
                || evaluate(spec, ctx),
                crate::windows_image::ImageHealth::outcome,
            );
            let mut issue = project_verdict(spec, outcome, remediation_summary);
            if let Some(image) = image {
                image.annotate(&mut issue);
            }
            issue
        })
        .collect()
}

fn project_verdict(
    spec: &IssueSpec,
    outcome: DetectionOutcome,
    remediation_summary: &dyn Fn(&str) -> Option<RemediationSummary>,
) -> Issue {
    match outcome {
        DetectionOutcome::Detected(detection) => Issue {
            id: spec.id.to_string(),
            category: spec.category.to_string(),
            severity: detection.severity.unwrap_or(spec.default_severity),
            status: IssueStatus::Detected,
            title: spec.title.to_string(),
            description: detection.description,
            recommendation: spec.recommendation.to_string(),
            detected: true,
            source_tasks: source_tasks_for_issue(spec),
            remediation: if detection.remediation_withheld {
                None
            } else {
                chosen_remediation(spec, detection.remediation_id).and_then(remediation_summary)
            },
        },
        DetectionOutcome::Clear => Issue {
            id: spec.id.to_string(),
            category: spec.category.to_string(),
            severity: IssueSeverity::Ok,
            status: IssueStatus::Ok,
            title: spec.ok_title.to_string(),
            description: spec.ok_description.to_string(),
            recommendation: "No action needed.".to_string(),
            detected: false,
            source_tasks: source_tasks_for_issue(spec),
            remediation: None,
        },
        DetectionOutcome::Unknown(reason) => Issue {
            id: spec.id.to_string(),
            category: spec.category.to_string(),
            severity: IssueSeverity::Info,
            status: IssueStatus::Unknown,
            title: spec.ok_title.to_string(),
            description: format!("Couldn't verify this check: {}", reason),
            recommendation: if spec.id == "pending_windows_updates" {
                "Open Windows Update in Settings to check what is pending.".into()
            } else if spec.source_tasks == ["defender_health"] {
                "Check the active antivirus and its status in Windows Security.".into()
            } else {
                "Retry the required diagnostic tasks, or restart as administrator for access-restricted checks.".into()
            },
            detected: false,
            source_tasks: source_tasks_for_issue(spec),
            remediation: None,
        },
    }
}

/// The remediation an issue carries: the detector's evidence-based choice when
/// the spec declares it, else the spec's default. Never anything else.
fn chosen_remediation(spec: &IssueSpec, override_id: Option<&'static str>) -> Option<&'static str> {
    override_id
        .filter(|id| spec.remediation_id == Some(id) || spec.alternate_remediations.contains(id))
        .or(spec.remediation_id)
}

fn evaluate(spec: &IssueSpec, ctx: &DetectCtx) -> DetectionOutcome {
    if let Err(reason) = validate_evidence(spec, ctx) {
        return DetectionOutcome::Unknown(reason);
    }
    match (spec.detect)(ctx) {
        Some(detection) => DetectionOutcome::Detected(detection),
        None if !can_clear(spec.id, ctx) => {
            DetectionOutcome::Unknown("the source did not return complete measurements".into())
        }
        None => DetectionOutcome::Clear,
    }
}

/// Use positive evidence even in a partial inventory. A clean verdict, on
/// the other hand, needs measurements for every relevant device or source.
fn can_clear(id: &str, ctx: &DetectCtx) -> bool {
    if let Some(&(_, source, _)) = crate::evidence::CRITICAL_EVENTS
        .iter()
        .find(|(rule, _, _)| *rule == id)
    {
        return ctx
            .cached_task_json("event_codes_critical")
            .is_some_and(|report| {
                report.get("incomplete_sources").is_none_or(|sources| {
                    sources.as_array().is_some_and(|rows| {
                        rows.iter()
                            .all(|row| row.as_str().is_some_and(|name| name != source))
                    })
                })
            });
    }
    match id {
        "dns_misconfigured" => ctx
            .cached_task_json("network_adapter")
            .is_some_and(|report| {
                report
                    .as_array()
                    .is_some_and(|rows| det::dns_configured(rows))
            }),
        "disk_fragmentation" | "device_manager_errors" => {
            let (task, usable): (&str, fn(&serde_json::Value) -> bool) = match id {
                "disk_fragmentation" => ("disk_fragmentation", |row| {
                    det::fragmentation(row).is_some()
                }),
                _ => ("device_errors", |row| det::device_code(row).is_some()),
            };
            ctx.cached_task_json(task)
                .is_some_and(|data| data.as_array().is_some_and(|rows| rows.iter().all(usable)))
        }
        // Only a row that could still turn out to be detected blocks a clean
        // verdict: real inventories always hold devices without a driver.
        "unsigned_drivers" | "outdated_drivers" => {
            ctx.cached_task_json("drivers_list").is_some_and(|drivers| {
                drivers.as_array().is_some_and(|rows| {
                    if id == "unsigned_drivers" {
                        det::driver_signatures_measured(rows)
                    } else {
                        det::driver_ages_measured(rows, ctx.now)
                    }
                })
            })
        }
        "firewall_disabled" => ctx
            .cached_task_json("firewall_status")
            .is_some_and(|report| {
                det::firewall_verdict(&report) == det::FirewallVerdict::Protected
            }),
        "stopped_services" => ctx.cached_task_json("services").is_some_and(|rows| {
            rows.as_array().is_some_and(|rows| {
                det::CoreServices::inspect(rows.iter().map(det::service_row))
                    .targets()
                    .is_some()
            })
        }),
        "battery_degraded" => ctx
            .cached_task_json("battery_report")
            .is_some_and(|report| {
                let summary = &report["battery_summary"];
                det::battery_capacity_percent(summary).is_some() || det::no_battery(ctx, summary)
            }),
        "bsod_recent" => ctx.cached_task_json("minidump").is_some_and(|report| {
            report.get("truncated").is_none_or(|flag| flag == false)
                && report["dumps"].as_array().is_some_and(|dumps| {
                    dumps
                        .iter()
                        .all(|dump| det::dump_time(dump, ctx.now).is_some())
                })
        }),
        "windows_update_failing" => {
            ctx.cached_task_json("windows_update_events")
                .is_some_and(|value| {
                    value["incomplete"] != true
                        && (value.get("successes").is_some()
                            || det::json_u64(&value["successes_after_last_failure"]) == Some(0)
                            || value["failures"].as_array().is_some_and(Vec::is_empty))
                })
        }
        "low_disk_space" => ctx.cached_task_json("logical_disk").is_some_and(|report| {
            report.as_array().is_some_and(|disks| {
                disks
                    .iter()
                    .all(|disk| det::DiskSpace::read(disk).is_some())
            })
        }),
        "space_consumers" => ctx.cached_task_json("disk_usage").is_some_and(|report| {
            report["budget_exhausted"] != true
                && report["consumers"].as_array().is_some_and(|items| {
                    !items.is_empty()
                        && items
                            .iter()
                            .all(|item| item["truncated"] != true && item["access_denied"] != true)
                })
        }),
        // A log with unread events cannot show that there were no errors.
        "event_log_errors" => ctx.cached_task_json("event_logs").is_some_and(|report| {
            let rows = report.as_array();
            rows.is_some_and(|rows| !rows.iter().any(crate::evidence::unread_error_log))
        }),
        "smart_failure_predicted" | "disk_unhealthy" => {
            ctx.cached_task_json("chkdsk").is_some_and(|report| {
                report["disks"].as_array().is_some_and(|disks| {
                    !disks.is_empty()
                        && disks.iter().all(|disk| {
                            if id == "smart_failure_predicted" {
                                det::operational_status_known(disk)
                            } else {
                                det::disk_reports_healthy(disk)
                            }
                        })
                })
            })
        }
        _ => true,
    }
}

/// A single network verdict describes the first problem on the path.
/// Failure to reach the router, for example, cannot establish working DNS.
fn network_conclusive(id: &str, report: &serde_json::Map<String, serde_json::Value>) -> bool {
    let verdict = report.get("verdict").and_then(serde_json::Value::as_str);
    match (id, verdict) {
        ("no_internet", Some("no_internet" | "wan_down" | "dns_resolution_failing" | "clear"))
        | (
            "gateway_unreachable",
            Some("gateway_unreachable" | "wan_down" | "dns_resolution_failing" | "clear"),
        )
        | ("dns_resolution_failing", Some("dns_resolution_failing")) => true,
        ("dns_resolution_failing", Some("clear")) => {
            report.get("probes").is_some_and(|p| p["dns"] == "ok")
        }
        _ => false,
    }
}

fn source_tasks_for_issue(spec: &IssueSpec) -> Option<Vec<String>> {
    if spec.source_tasks.is_empty() {
        None
    } else {
        Some(spec.source_tasks.iter().map(|s| s.to_string()).collect())
    }
}

/// A change of active antivirus product cannot verify a Defender repair.
fn active_defender(health: &serde_json::Value) -> Result<&serde_json::Value, String> {
    let defender = &health["defender"];
    if det::defender_is_active(defender) {
        Ok(defender)
    } else {
        Err("Windows did not confirm Microsoft Defender as the active antivirus".into())
    }
}

fn validate_evidence(spec: &IssueSpec, ctx: &DetectCtx) -> Result<(), String> {
    if spec.id == "temp_files" {
        return ctx
            .temp_file_count
            .map(|_| ())
            .ok_or_else(|| "the temporary-file count was unavailable".to_string());
    }

    let mut parsed: HashMap<&str, std::sync::Arc<serde_json::Value>> = HashMap::new();
    for task_id in spec.source_tasks {
        let result = ctx
            .results
            .get_task_result(task_id)
            .ok_or_else(|| format!("diagnostic '{}' was not run", task_id))?;
        if !result.success {
            return Err(result
                .error
                .as_deref()
                .filter(|message| !message.trim().is_empty())
                .map(|message| format!("diagnostic '{}' failed: {}", task_id, message))
                .unwrap_or_else(|| format!("diagnostic '{}' failed", task_id)));
        }
        if let Some(error) = result
            .error
            .as_deref()
            .filter(|error| !error.trim().is_empty())
        {
            return Err(format!("diagnostic '{}' reported: {}", task_id, error));
        }
        if result.output.trim().is_empty() {
            return Err(format!("diagnostic '{}' returned no data", task_id));
        }
        let value = ctx
            .cached_task_json(task_id)
            .ok_or_else(|| format!("diagnostic '{}' returned malformed data", task_id))?;
        if let Some(error) = value
            .as_object()
            .and_then(|object| object.get("error"))
            .and_then(serde_json::Value::as_str)
            .filter(|error| !error.trim().is_empty())
        {
            return Err(format!("diagnostic '{}' reported: {}", task_id, error));
        }
        parsed.insert(*task_id, value);
    }

    let source = |task_id: &str| {
        parsed
            .get(task_id)
            .map(std::sync::Arc::as_ref)
            .ok_or_else(|| format!("diagnostic '{}' returned no usable data", task_id))
    };
    let array = |task_id: &str| {
        source(task_id)?
            .as_array()
            .ok_or_else(|| format!("diagnostic '{}' returned an unexpected shape", task_id))
    };
    let object = |task_id: &str| {
        source(task_id)?
            .as_object()
            .ok_or_else(|| format!("diagnostic '{}' returned an unexpected shape", task_id))
    };
    let nonempty_array = |task_id: &str| {
        let values = array(task_id)?;
        if values.is_empty() {
            Err(format!("diagnostic '{}' returned no records", task_id))
        } else {
            Ok(values)
        }
    };
    let numeric = |value: &serde_json::Value| {
        value
            .as_u64()
            .or_else(|| {
                value
                    .as_str()
                    .and_then(|text| text.trim().parse::<u64>().ok())
            })
            .is_some()
    };

    let incomplete = || "the diagnostic data was incomplete for this check".to_string();
    let complete = match spec.id {
        "low_disk_space" => {
            nonempty_array("logical_disk")?;
            true
        }
        "space_consumers" => {
            let usage = object("disk_usage")?;
            usage
                .get("drive")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|name| !name.trim().is_empty())
                && usage
                    .get("total_bytes")
                    .and_then(det::json_u64)
                    .is_some_and(|size| size > 0)
                && usage
                    .get("consumers")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|consumers| {
                        consumers.iter().all(|consumer| {
                            consumer
                                .get("id")
                                .and_then(serde_json::Value::as_str)
                                .is_some()
                                && consumer.get("bytes").is_some_and(numeric)
                        })
                    })
        }
        "disk_fragmentation" | "unsigned_drivers" => {
            nonempty_array(spec.source_tasks[0])?;
            true
        }
        "event_log_errors" | "startup_bloat" => array(spec.source_tasks[0])?
            .iter()
            .all(serde_json::Value::is_object),
        // Positive evidence counts even in a partial inventory; a clean
        // verdict and any automatic start need the complete one (`can_clear`
        // and `CoreServices::targets`).
        "stopped_services" => nonempty_array("services")?
            .iter()
            .all(serde_json::Value::is_object),
        "high_cpu_usage" => object("performance")?
            .get("cpu_performance")
            .and_then(serde_json::Value::as_object)
            .and_then(|cpu| cpu.get("LoadPercentage"))
            .and_then(det::usage_percent)
            .is_some(),
        "high_memory_usage" => object("performance")?
            .get("memory_performance")
            .and_then(serde_json::Value::as_object)
            .and_then(|memory| memory.get("UsedPercent"))
            .and_then(det::usage_percent)
            .is_some(),
        "page_file_pressure" => object("performance")?
            .get("memory_performance")
            .and_then(det::commit_counters)
            .is_some(),
        "pending_windows_updates" => {
            let update = source("windows_update")?;
            if det::pending_update_count(update).is_none() {
                return Err("installed update history cannot confirm what is pending. Check Windows Update in Settings".into());
            }
            true
        }
        "windows_update_failing" => {
            let events = object("windows_update_events")?;
            events.get("incomplete").is_none_or(|flag| flag == false)
                && events.get("successes").is_none_or(|successes| {
                    successes.as_array().is_some_and(|rows| {
                        rows.iter()
                            .all(|row| row.get("time_secs").is_some_and(numeric))
                    })
                })
                && events
                    .get("failures")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|failures| {
                        failures.iter().all(|failure| {
                            failure
                                .get("error_code")
                                .and_then(serde_json::Value::as_str)
                                .is_some()
                                && failure.get("time_secs").is_some_and(numeric)
                        })
                    })
                && events
                    .get("successes_after_last_failure")
                    .is_some_and(numeric)
        }
        "windows_update_service_disabled" => {
            let mut selected = nonempty_array("services")?
                .iter()
                .map(det::service_row)
                .filter(|(name, _, _)| name.eq_ignore_ascii_case("wuauserv"));
            selected.next().is_some_and(|(_, mode, _)| {
                matches!(
                    mode.to_ascii_lowercase().as_str(),
                    "auto" | "manual" | "disabled"
                )
            }) && selected.next().is_none()
        }
        "no_internet" | "gateway_unreachable" | "dns_resolution_failing" => {
            network_conclusive(spec.id, object("network_path")?)
        }
        "realtime_protection_off" => {
            active_defender(source("defender_health")?)?["RealTimeProtectionEnabled"].is_boolean()
        }
        "defender_definitions_stale" => {
            det::definition_age(active_defender(source("defender_health")?)?).is_some()
        }
        "defender_quick_scan_overdue" => {
            det::last_defender_scan(active_defender(source("defender_health")?)?).is_some()
        }
        "defender_disabled" => nonempty_array("defender_status")?
            .iter()
            .all(|product| product.get("productState").is_some_and(numeric)),
        "firewall_disabled" => match source("firewall_status")? {
            // Stored scans hold the bare Security Center product rows.
            serde_json::Value::Array(_) => nonempty_array("firewall_status")?
                .iter()
                .all(|product| product.get("productState").is_some_and(numeric)),
            report => {
                if det::firewall_verdict(report) == det::FirewallVerdict::Unknown {
                    let unread = |key: &str| {
                        report[key]
                            .as_str()
                            .filter(|error| !error.trim().is_empty())
                    };
                    return Err(if let Some(error) = unread("profiles_error") {
                        format!("the Windows Firewall profiles could not be read: {error}")
                    } else if let Some(error) = unread("products_error") {
                        format!("the list of other installed firewalls could not be read: {error}")
                    } else {
                        "Windows did not report a firewall state for every network profile"
                            .to_string()
                    });
                }
                true
            }
        },
        "dns_misconfigured" => {
            nonempty_array("network_adapter")?;
            true
        }
        "smart_failure_predicted" | "disk_unhealthy" => {
            // Explicit aggregate errors survive an empty device list.
            // A clean result still requires positive status from every disk.
            object("chkdsk")?
                .get("disks")
                .is_some_and(serde_json::Value::is_array)
        }
        "bsod_recent" => object("minidump")?
            .get("dumps")
            .is_some_and(serde_json::Value::is_array),
        "kernel_power_crashes"
        | "unexpected_shutdowns"
        | "disk_io_errors"
        | "whea_errors"
        | "service_crash_loops" => object("event_codes_critical")?
            .get("events")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|events| {
                events.iter().all(|event| {
                    event
                        .get("source")
                        .and_then(serde_json::Value::as_str)
                        .is_some()
                        && event.get("code").is_some_and(numeric)
                        && event.get("count").is_some_and(numeric)
                })
            }),
        "device_manager_errors" => {
            array("device_errors")?;
            true
        }
        "pending_reboot" => {
            let reboot = object("pending_reboot")?;
            let pending = reboot
                .get("pending")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(incomplete)?;
            let restart_required = match reboot.get("restart_required") {
                Some(value) => Some(value.as_bool().ok_or_else(incomplete)?),
                None => None,
            };
            let reasons = reboot
                .get("reasons")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(incomplete)?;
            let mut high_confidence = false;
            let mut deferred_only = false;
            for reason in reasons {
                match reason.as_str().ok_or_else(incomplete)? {
                    "component_based_servicing" | "windows_update" => high_confidence = true,
                    // Accepted only for compatibility with stored scans from
                    // versions that treated PFRO as a restart reason.
                    "pending_file_rename" | "pending_file_operations" => deferred_only = true,
                    other => {
                        return Err(format!(
                            "the restart diagnostic returned an unrecognized marker: {other}"
                        ));
                    }
                }
            }

            if let Some(required) = restart_required {
                if pending != required || required != high_confidence {
                    return Err(
                        "the restart diagnostic returned contradictory marker state".to_string()
                    );
                }
            } else if high_confidence != pending {
                // The one tolerated legacy exception is PFRO-only data with
                // pending=true. The detector suppresses that old false alarm.
                if !(pending && !high_confidence && deferred_only) {
                    return Err(
                        "the restart diagnostic returned contradictory marker state".to_string()
                    );
                }
            }
            if pending && reasons.is_empty() {
                return Err(
                    "the restart diagnostic did not identify the restart source".to_string()
                );
            }

            if let Some(deferred) = reboot.get("deferred_file_operations") {
                let deferred = deferred.as_object().ok_or_else(incomplete)?;
                let deferred_pending = deferred
                    .get("pending")
                    .and_then(serde_json::Value::as_bool)
                    .ok_or_else(incomplete)?;
                let operation_count = deferred
                    .get("operation_count")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(incomplete)?;
                if deferred_pending != (operation_count > 0) {
                    return Err("the deferred-file-operation count was inconsistent".to_string());
                }
            }
            true
        }
        "battery_degraded" => object("battery_report")?
            .get("battery_summary")
            .and_then(serde_json::Value::as_object)
            .is_some(),
        "outdated_drivers" => {
            nonempty_array("drivers_list")?;
            true
        }
        "hosts_file_hijack" => object("hosts_file")?
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|entries| {
                entries.iter().all(|entry| {
                    entry
                        .get("ip")
                        .and_then(serde_json::Value::as_str)
                        .is_some()
                        && entry
                            .get("hostname")
                            .and_then(serde_json::Value::as_str)
                            .is_some()
                })
            }),
        _ => true,
    };

    complete.then_some(()).ok_or_else(incomplete)
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Fixed clock for deterministic detector tests.
    pub fn fixed_now() -> Timestamp {
        Timestamp::from_iso_string("2026-06-12T12:00:00Z").unwrap()
    }

    pub fn ctx<'a>(results: &'a HashMap<String, TaskResult>) -> DetectCtx<'a> {
        DetectCtx {
            parsed_cache: std::cell::RefCell::new(HashMap::new()),

            results,
            now: fixed_now(),
            temp_file_count: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn catalog_ids_are_unique() {
        let mut ids: Vec<&str> = catalog().iter().map(|s| s.id).collect();
        let before = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), before, "duplicate issue ids in catalog");
    }

    #[test]
    fn source_tasks_reference_real_diagnostic_tasks() {
        let task_ids: Vec<String> = crate::diagnostics::get_all_tasks()
            .into_iter()
            .map(|t| t.id)
            .collect();
        for spec in catalog() {
            for task in spec.source_tasks {
                assert!(
                    task_ids.iter().any(|id| id == task),
                    "issue '{}' references unknown task '{}'",
                    spec.id,
                    task
                );
            }
        }
    }

    #[test]
    fn issue_linked_remediations_resolve_exactly_once_in_the_canonical_catalog() {
        for spec in catalog() {
            for remediation_id in spec
                .remediation_id
                .iter()
                .chain(spec.alternate_remediations.iter())
            {
                let matches = crate::remediation_catalog()
                    .iter()
                    .filter(|metadata| metadata.id == *remediation_id)
                    .count();
                assert_eq!(
                    matches, 1,
                    "issue '{}' must resolve remediation '{}' exactly once",
                    spec.id, remediation_id
                );
            }
            let mut seen = std::collections::HashSet::new();
            for remediation_id in spec.alternate_remediations {
                assert!(
                    seen.insert(*remediation_id) && spec.remediation_id != Some(*remediation_id),
                    "issue '{}' lists remediation '{}' twice",
                    spec.id,
                    remediation_id
                );
            }
        }
    }

    fn spec_with_alternates() -> IssueSpec {
        IssueSpec {
            id: "test_rule",
            category: "Test",
            default_severity: IssueSeverity::Warning,
            title: "Test",
            ok_title: "Test",
            ok_description: "Test",
            recommendation: "Test",
            source_tasks: &[],
            remediation_id: Some("open_disk_cleanup"),
            alternate_remediations: &["empty_recycle_bin"],
            detect: |_| None,
        }
    }

    #[test]
    fn override_in_alternates_is_embedded_in_issue() {
        let spec = spec_with_alternates();
        assert_eq!(
            chosen_remediation(&spec, Some("empty_recycle_bin")),
            Some("empty_recycle_bin")
        );
        assert_eq!(
            chosen_remediation(&spec, Some("open_disk_cleanup")),
            Some("open_disk_cleanup")
        );
        assert_eq!(chosen_remediation(&spec, None), Some("open_disk_cleanup"));
    }

    /// 2.6: a rule opens another program only where the fix genuinely needs
    /// the user's judgement (which device, which update, which files). Every
    /// other rule with a remediation runs a built-in fix, and CPU/memory
    /// rules point at this app's own Processes page.
    #[test]
    fn tool_handoffs_are_defaults_only_where_no_safe_built_in_fix_exists() {
        const HANDOFF_DEFAULTS: [&str; 7] = [
            "low_disk_space",
            "space_consumers",
            "pending_windows_updates",
            "device_manager_errors",
            "defender_disabled",
            "realtime_protection_off",
            "startup_bloat",
        ];
        for spec in catalog() {
            let Some(remediation_id) = spec.remediation_id else {
                continue;
            };
            let tier = wfdiag_remediation_catalog::find(remediation_id)
                .unwrap_or_else(|| panic!("{}: unknown remediation", spec.id))
                .tier;
            assert_eq!(
                tier == wfdiag_remediation_catalog::RemediationTier::OpenTool,
                HANDOFF_DEFAULTS.contains(&spec.id),
                "{}: default '{remediation_id}' has tier {tier:?}",
                spec.id
            );
        }
    }

    #[test]
    fn override_outside_alternates_falls_back_to_spec_default() {
        let spec = spec_with_alternates();
        assert_eq!(
            chosen_remediation(&spec, Some("sfc_scannow")),
            Some("open_disk_cleanup"),
            "a detector cannot widen the closed remediation set"
        );
        let no_default = IssueSpec {
            remediation_id: None,
            alternate_remediations: &[],
            ..spec_with_alternates()
        };
        assert_eq!(chosen_remediation(&no_default, Some("sfc_scannow")), None);
    }

    #[test]
    fn empty_context_yields_full_sweep_with_no_detections() {
        let results: HashMap<String, TaskResult> = HashMap::new();
        let ctx = DetectCtx {
            parsed_cache: std::cell::RefCell::new(HashMap::new()),
            results: &results,
            now: test_support::fixed_now(),
            temp_file_count: None, // injected: no env probing in detectors
        };
        let issues = detect_all(&ctx);
        assert_eq!(issues.len(), catalog().len());
        for issue in &issues {
            assert!(
                !issue.detected,
                "issue '{}' detected on an empty result set",
                issue.id
            );
            assert_eq!(issue.status, IssueStatus::Unknown);
            assert_eq!(issue.severity, IssueSeverity::Info);
        }
    }

    #[test]
    fn successful_source_task_without_detection_is_ok() {
        let mut results = HashMap::new();
        results.insert(
            "logical_disk".to_string(),
            TaskResult {
                success: true,
                output: r#"[{"Name":"C:","FreeSpace":90000000000,"Size":100000000000}]"#.into(),
                error: None,
                duration_ms: 1,
            },
        );
        let ctx = test_support::ctx(&results);
        let issue = detect_all(&ctx)
            .into_iter()
            .find(|issue| issue.id == "low_disk_space")
            .expect("issue exists");

        assert_eq!(issue.status, IssueStatus::Ok);
        assert_eq!(issue.severity, IssueSeverity::Ok);
    }

    #[test]
    fn deferred_file_operations_never_get_actionable_restart_copy() {
        let mut results = HashMap::new();
        results.insert(
            "pending_reboot".to_string(),
            TaskResult {
                success: true,
                // Legacy shape deliberately says pending=true: the detector
                // must still reject PFRO as an actionable restart source.
                output: r#"{"pending":true,"reasons":["pending_file_rename"],"deferred_file_operations":{"pending":true,"operation_count":48}}"#.into(),
                error: None,
                duration_ms: 1,
            },
        );
        let issue = issue_for(&results, "pending_reboot");
        assert_eq!(issue.status, IssueStatus::Ok);
        assert!(!issue.detected);
        assert!(issue.remediation.is_none());
        assert_eq!(issue.recommendation, "No action needed.");
    }

    #[test]
    fn contradictory_or_unrecognized_restart_evidence_is_unknown() {
        for output in [
            r#"{"pending":true,"restart_required":true,"reasons":[]}"#,
            r#"{"pending":false,"restart_required":false,"reasons":["windows_update"]}"#,
            r#"{"pending":false,"restart_required":false,"reasons":["future_marker"]}"#,
            r#"{"pending":false,"restart_required":false,"reasons":[7]}"#,
        ] {
            let mut results = HashMap::new();
            results.insert(
                "pending_reboot".to_string(),
                TaskResult {
                    success: true,
                    output: output.into(),
                    error: None,
                    duration_ms: 1,
                },
            );
            let issue = issue_for(&results, "pending_reboot");
            assert_eq!(issue.status, IssueStatus::Unknown, "output: {output}");
            assert!(!issue.detected);
            assert!(issue.remediation.is_none());
        }
    }

    #[test]
    fn unread_evidence_never_gives_a_clean_verdict() {
        let status = |task: &str, output: serde_json::Value, id: &str| {
            let result = TaskResult {
                success: true,
                output: output.to_string(),
                error: None,
                duration_ms: 1,
            };
            issue_for(&HashMap::from([(task.to_string(), result)]), id).status
        };
        let marker = |source: &str| {
            serde_json::json!([{"LogFile":"System","Type":"Information","SourceName":source,
                "EventCode":0,"Incomplete":true,"Message":"m","EventData":{}}])
        };
        let errors = "event_log_errors";
        let unread = marker(crate::evidence::ERROR_LOG_MARKER);
        assert_eq!(status("event_logs", unread, errors), IssueStatus::Unknown);
        assert_eq!(
            status("event_logs", marker("Display"), errors),
            IssueStatus::Ok
        );
        for (code, expected) in [(2, IssueStatus::Ok), (13, IssueStatus::Unknown)] {
            let disk = serde_json::json!({"disks":[{"Model":"M","HealthStatus":0,
                "OperationalStatus":[code]}]});
            assert_eq!(status("chkdsk", disk, "smart_failure_predicted"), expected);
        }
    }

    fn issue_for(results: &HashMap<String, TaskResult>, id: &str) -> Issue {
        detect_all(&test_support::ctx(results))
            .into_iter()
            .find(|issue| issue.id == id)
            .expect("catalog issue exists")
    }

    fn evidence_row(output: &str) -> TaskResult {
        TaskResult {
            success: true,
            output: output.to_string(),
            error: None,
            duration_ms: 1,
        }
    }

    #[test]
    fn individual_measurements_survive_unavailable_neighbors() {
        use IssueStatus::{Detected, Ok, Unknown};
        use serde_json::json;
        let evaluate = |task: &str, id: &str, data: serde_json::Value| {
            let rows = HashMap::from([(task.to_owned(), evidence_row(&data.to_string()))]);
            issue_for(&rows, id)
        };
        for (id, task, measured, clear, missing) in [
            (
                "unsigned_drivers",
                "drivers_list",
                json!({"IsSigned":false}),
                json!({"IsSigned":true}),
                json!({"IsSigned":null}),
            ),
            (
                "disk_fragmentation",
                "disk_fragmentation",
                json!({"drive":"C:","fragmentation_percent":31}),
                json!({"drive":"C:","fragmentation_percent":20}),
                json!({"drive":"D:","fragmentation_percent":null}),
            ),
            (
                "device_manager_errors",
                "device_errors",
                json!({"Name":"Graphics","ConfigManagerErrorCode":"43"}),
                json!({"Name":"OK","ConfigManagerErrorCode":0}),
                json!({"Name":"Unreadable"}),
            ),
        ] {
            for (evidence, status) in [
                (json!([missing, measured]), Detected),
                (json!([measured, missing]), Detected),
                (json!([clear, missing]), Unknown),
                (json!([missing]), Unknown),
                (json!([clear]), Ok),
            ] {
                let result = evaluate(task, id, evidence.clone());
                assert_eq!(result.status, status, "{id} {evidence}");
                assert!(!result.description.contains("Unreadable"));
            }
        }
        let disabled = evaluate(
            "device_errors",
            "device_manager_errors",
            json!([{"ConfigManagerErrorCode":22},{}]),
        );
        assert_eq!(disabled.severity, IssueSeverity::Info);
        assert!(disabled.description.contains("1 device"));
        let bad = evaluate(
            "disk_fragmentation",
            "disk_fragmentation",
            json!([{"drive":"D:","fragmentation_percent":101}]),
        );
        assert_eq!(bad.status, Unknown);
    }

    #[test]
    fn a_stopped_core_service_is_reported_from_a_partial_inventory_but_never_auto_started() {
        use IssueStatus::{Detected, Unknown};
        let row = |name: &str, state: &str| serde_json::json!({"Name":name,"StartMode":"Auto","State":state});
        let issue = |rows: Vec<serde_json::Value>| {
            let input = HashMap::from([(
                "services".into(),
                evidence_row(&serde_json::to_string(&rows).unwrap()),
            )]);
            issue_for(&input, "stopped_services")
        };
        // BITS is still starting, so the inventory is incomplete.
        let transitional = issue(vec![
            row("wuauserv", "Running"),
            row("BITS", "Start Pending"),
            row("Spooler", "Stopped"),
            row("Themes", "Running"),
            row("AudioSrv", "Running"),
        ]);
        // A Server SKU without Themes and AudioSrv.
        let server = issue(vec![
            row("wuauserv", "Running"),
            row("BITS", "Running"),
            row("Spooler", "Stopped"),
        ]);
        for partial in [&transitional, &server] {
            assert_eq!(partial.status, Detected, "{}", partial.description);
            assert!(partial.description.contains("Spooler"));
            assert!(
                partial.remediation.is_none(),
                "never armed from a partial view"
            );
            let plan = crate::auto_fix::safe_fix_plan(std::slice::from_ref(partial), true, 5);
            assert_eq!(plan.actions().count(), 0, "no automatic start");
        }
        let complete = issue(vec![
            row("wuauserv", "Running"),
            row("BITS", "Running"),
            row("Spooler", "Stopped"),
            row("Themes", "Running"),
            row("AudioSrv", "Running"),
        ]);
        assert_eq!(complete.status, Detected);
        assert_eq!(
            complete.remediation.as_ref().map(|r| r.id.as_str()),
            Some("start_critical_services")
        );
        // Nothing stopped, but the inventory is partial: not a clean verdict.
        let unverified = issue(vec![
            row("wuauserv", "Running"),
            row("BITS", "Running"),
            row("Spooler", "Running"),
        ]);
        assert_eq!(unverified.status, Unknown);
    }

    #[test]
    fn the_win32_disk_fallback_vocabulary_keeps_its_severity() {
        use IssueStatus::Detected;
        let chkdsk = |disk: serde_json::Value| {
            HashMap::from([(
                "chkdsk".into(),
                evidence_row(
                    &serde_json::json!({"disks": [disk], "errors_found": true}).to_string(),
                ),
            )])
        };
        let predicted = chkdsk(serde_json::json!({"Model":"X","HealthStatusText":"Pred Fail"}));
        let smart = issue_for(&predicted, "smart_failure_predicted");
        assert_eq!(smart.status, Detected, "{}", smart.description);
        assert_eq!(smart.severity, IssueSeverity::Critical);
        for status in ["Error", "NonRecover"] {
            let input = chkdsk(serde_json::json!({"Model":"X","HealthStatusText":status}));
            let unhealthy = issue_for(&input, "disk_unhealthy");
            assert_eq!(unhealthy.status, Detected);
            assert_eq!(unhealthy.severity, IssueSeverity::Critical, "{status}");
        }
        let nonrecoverable = chkdsk(serde_json::json!({
            "Model":"X","HealthStatus":1,"OperationalStatus":[7]
        }));
        let unhealthy = issue_for(&nonrecoverable, "disk_unhealthy");
        assert_eq!(unhealthy.severity, IssueSeverity::Critical);
    }

    /// Every value Microsoft documents for `Win32_DiskDrive.Status`, in the
    /// shape the collector's fallback writes: the status as `HealthStatusText`
    /// and `errors_found` for anything but "OK" and "Unknown".
    #[test]
    fn every_documented_win32_disk_status_has_a_deliberate_verdict() {
        use IssueSeverity::{Critical, Warning};
        use IssueStatus::{Detected, Ok, Unknown};
        for (status, unhealthy) in [
            ("OK", (Ok, None)),
            ("Pred Fail", (Detected, Some(Warning))),
            ("Error", (Detected, Some(Critical))),
            ("NonRecover", (Detected, Some(Critical))),
            ("Lost Comm", (Detected, Some(Critical))),
            ("No Contact", (Detected, Some(Critical))),
            ("Degraded", (Detected, Some(Warning))),
            ("Stressed", (Detected, Some(Warning))),
            ("Starting", (Detected, Some(Warning))),
            ("Stopping", (Detected, Some(Warning))),
            ("Service", (Detected, Some(Warning))),
            // No verdict either way: the disk is neither failing nor confirmed.
            ("Unknown", (Unknown, None)),
        ] {
            let errors_found = !matches!(status, "OK" | "Unknown");
            let input = HashMap::from([(
                "chkdsk".into(),
                evidence_row(
                    &serde_json::json!({
                        "disks": [{"Model":"X","Status":status,"HealthStatusText":status}],
                        "errors_found": errors_found,
                    })
                    .to_string(),
                ),
            )]);
            let issue = issue_for(&input, "disk_unhealthy");
            assert_eq!(issue.status, unhealthy.0, "{status}: {}", issue.description);
            if let Some(severity) = unhealthy.1 {
                assert_eq!(issue.severity, severity, "{status}");
            }
            // A predicted failure is reported from this text alone. Clearing
            // the rule still needs the operational status the fallback lacks.
            let smart = issue_for(&input, "smart_failure_predicted");
            if status == "Pred Fail" {
                assert_eq!((smart.status, smart.severity), (Detected, Critical));
            } else {
                assert_eq!(smart.status, Unknown, "{status}: {}", smart.description);
            }
        }
    }

    #[test]
    fn pending_paused_and_unknown_services_cannot_trigger_automatic_start() {
        use IssueStatus::{Detected, Ok, Unknown};
        for (mode, state, expected) in [
            ("Auto", "Running", Ok),
            ("Auto", "Stopped", Detected),
            ("Manual", "Stopped", Ok),
            ("Disabled", "Stopped", Ok),
            ("Auto", "Start Pending", Unknown),
            ("Auto", "Stop Pending", Unknown),
            ("Auto", "Paused", Unknown),
            ("Unknown", "Stopped", Unknown),
            ("Auto", "", Unknown),
        ] {
            let rows = ["wuauserv", "BITS", "Spooler", "Themes", "AudioSrv"].map(|name| {
                if name == "wuauserv" {
                    serde_json::json!({"Name":name,"StartMode":mode,"State":state})
                } else {
                    serde_json::json!({"Name":name,"StartMode":"Auto","State":"Running"})
                }
            });
            let input = HashMap::from([(
                "services".into(),
                evidence_row(&serde_json::to_string(&rows).unwrap()),
            )]);
            let status = issue_for(&input, "stopped_services");
            assert_eq!(status.status, expected, "{mode} and {state}");
            if expected != Detected {
                assert!(status.remediation.is_none());
            }
            if mode == "Unknown" {
                assert_eq!(
                    issue_for(&input, "windows_update_service_disabled").status,
                    Unknown
                );
            }
        }
    }

    #[test]
    fn defender_health_requires_the_active_engine_and_interprets_unrecorded_ages() {
        use IssueStatus::{Detected, Ok, Unknown};
        use serde_json::json;
        let evaluate = |defender: serde_json::Value| {
            let rows = HashMap::from([(
                "defender_health".into(),
                evidence_row(&json!({"defender":defender}).to_string()),
            )]);
            [
                "realtime_protection_off",
                "defender_definitions_stale",
                "defender_quick_scan_overdue",
            ]
            .map(|id| issue_for(&rows, id))
        };
        for mode in [
            "Passive Mode",
            "SxS Passive Mode",
            "EDR Block Mode",
            "",
            "unknown",
        ] {
            let rules = evaluate(
                json!({"AMRunningMode":mode,"RealTimeProtectionEnabled":false,"AntivirusSignatureAge":42,"QuickScanAge":100,"FullScanAge":70}),
            );
            assert_eq!(rules.map(|r| r.status), [Unknown; 3], "{mode}");
        }
        let rows = evaluate(
            json!({"AMRunningMode":"Normal","AMServiceEnabled":false,"RealTimeProtectionEnabled":true,"AntivirusSignatureAge":1,"QuickScanAge":2,"FullScanAge":10}),
        );
        assert_eq!(rows.map(|r| r.status), [Unknown; 3]);
        let rows = evaluate(
            json!({"AMRunningMode":"Normal","RealTimeProtectionEnabled":true,"AntivirusSignatureAge":65535,"QuickScanAge":4294967295_u64,"FullScanAge":65535}),
        );
        assert!(!rows[1].description.contains("65535"));
        assert!(
            !rows[2].description.contains("4294967295") && !rows[2].description.contains("65535")
        );
        assert_eq!(rows.map(|r| r.status), [Ok, Detected, Detected]);
        for (quick, full, status) in [
            (json!(36), json!(null), Unknown),
            (json!(null), json!(1), Ok),
            (json!(65535), json!(10), Ok),
            (json!(45), json!(4294967295_u64), Detected),
            (json!(70000), json!(90), Unknown),
            (json!("30"), json!("missing"), Ok),
        ] {
            let rows = evaluate(
                json!({"AMRunningMode":"Normal","AntivirusSignatureAge":70000,"QuickScanAge":quick,"FullScanAge":full}),
            );
            assert_eq!(rows[1].status, Unknown);
            assert_eq!(rows[2].status, status, "quick={quick} full={full}");
        }
    }

    #[test]
    fn partial_driver_dates_do_not_certify_package_age_or_mask_an_old_driver() {
        use IssueStatus::{Detected, Ok, Unknown};
        use serde_json::json;
        let old = json!({"DeviceName":"Display", "DeviceClass":"DISPLAY","DriverDate":"20190101000000.000000+***"});
        let new = json!({"DeviceName":"LAN", "DeviceClass":"Net","DriverDate":"20250301000000.000000+000"});
        let missing = json!({"DeviceName":"Wi-Fi", "DeviceClass":"NET","DriverDate":"unknown"});
        for (drivers, expected) in [
            (json!([missing]), Unknown),
            (json!([new, missing]), Unknown),
            (json!([old, missing]), Detected),
            (json!([old,{"DeviceClass":"NET"}]), Detected),
            (json!([new,{"DeviceClass":"PRINTER"}]), Ok),
            (
                json!([{"DeviceClass":"NET","DriverDate":"20250231000000.000000+000"}]),
                Unknown,
            ),
        ] {
            let rows = HashMap::from([("drivers_list".into(), evidence_row(&drivers.to_string()))]);
            assert_eq!(
                issue_for(&rows, "outdated_drivers").status,
                expected,
                "{drivers}"
            );
        }
    }

    /// The battery report skips `powercfg` when Windows lists no battery.
    /// What it returns then must still read as "no battery": OK beside an
    /// empty battery list, and unknown when that list was not read.
    #[test]
    fn the_report_skipped_for_a_pc_without_a_battery_reads_as_no_battery() {
        let report = crate::issue_detector::battery_report_without_a_battery().to_string();
        for (power, expected) in [("[]", IssueStatus::Ok), ("null", IssueStatus::Unknown)] {
            let rows = HashMap::from([
                ("battery_report".into(), evidence_row(&report)),
                ("power_status".into(), evidence_row(power)),
            ]);
            assert_eq!(
                issue_for(&rows, "battery_degraded").status,
                expected,
                "power_status {power}"
            );
        }
    }

    #[test]
    fn a_generated_report_or_charge_level_cannot_certify_battery_capacity() {
        use IssueStatus::{Detected, Ok, Unknown};
        for (summary, power, expected) in [
            (
                r#"{"report_generated":true,"batteries":[{"property":"Chemistry","value":"Li-ion"}]}"#,
                r#"[{"EstimatedChargeRemaining":75}]"#,
                Unknown,
            ),
            ("{}", "[]", Ok),
            ("{}", "null", Unknown),
            (r#"{"battery_health_percentage":200}"#, "[]", Unknown),
            // powercfg reports 0 mWh when it has no full-charge reading.
            (r#"{"battery_health_percentage":0}"#, "null", Unknown),
            (r#"{"battery_health_percentage":85.5}"#, "null", Ok),
            (r#"{"battery_health_percentage":42}"#, "null", Detected),
            (r#"{"battery_health_status":"Poor"}"#, "null", Detected),
            // A stored scan from before the collector fix: no full-charge
            // reading was labelled "Poor" at 0 %.
            (
                r#"{"battery_health_percentage":0,"battery_health_status":"Poor"}"#,
                "null",
                Unknown,
            ),
        ] {
            let rows = HashMap::from([
                (
                    "battery_report".into(),
                    evidence_row(&format!(r#"{{"battery_summary":{summary}}}"#)),
                ),
                ("power_status".into(), evidence_row(power)),
            ]);
            assert_eq!(
                issue_for(&rows, "battery_degraded").status,
                expected,
                "{summary}"
            );
            if expected == Unknown {
                let details = crate::guidance::Insights::collect(&test_support::ctx(&rows)).details;
                assert!(
                    details
                        .iter()
                        .any(|d| d.title == "Long-term capacity unavailable")
                );
            }
        }
    }

    #[test]
    fn performance_checks_share_the_live_boundary_and_require_valid_counters() {
        use IssueStatus::{Detected, Ok, Unknown};
        for (cpu, ram, limit, remaining, expected) in [
            (89, 90, 100, 10, [Ok, Detected, Ok]),
            (90, 89, 100, 9, [Detected, Ok, Detected]),
            (100, 100, 100, 0, [Detected, Detected, Detected]),
            (101, 200, 0, 0, [Unknown, Unknown, Unknown]),
            (0, 45, 100, 101, [Ok, Ok, Unknown]),
        ] {
            let payload = serde_json::json!({
                "cpu_performance": {"LoadPercentage":cpu},
                "memory_performance": {"UsedPercent":ram.to_string(), "TotalPageFileMBytes":limit,
                                       "AvailablePageFileMBytes":remaining}
            });
            let results =
                HashMap::from([("performance".into(), evidence_row(&payload.to_string()))]);
            assert_eq!(
                ["high_cpu_usage", "high_memory_usage", "page_file_pressure"]
                    .map(|id| issue_for(&results, id).status),
                expected,
                "{payload}"
            );
        }
    }

    #[test]
    fn a_capped_inventory_can_report_a_crash_but_not_certify_a_clean_month() {
        for (created, status) in [
            (1, IssueStatus::Unknown),
            (test_support::fixed_now().secs, IssueStatus::Detected),
        ] {
            let data = serde_json::json!({"truncated":true,"dumps":[{"created":created}]});
            let rows = HashMap::from([("minidump".into(), evidence_row(&data.to_string()))]);
            assert_eq!(issue_for(&rows, "bsod_recent").status, status);
        }
    }

    #[test]
    fn crash_clearance_requires_a_usable_time_for_every_dump() {
        use IssueStatus::{Detected, Ok, Unknown};
        use serde_json::json;
        let now = test_support::fixed_now();
        for (dumps, expected) in [
            (json!([]), Ok),
            (json!([{"created": 0}]), Unknown),
            (json!([{"created": now.secs+301}]), Unknown),
            (json!([{"created": now.secs - 31*86_400}]), Ok),
            (json!([{"created": now.secs - 30*86_400}]), Detected),
            (json!([{}, {"created": now.secs}]), Detected),
            (
                json!([{"bugcheck":{"crash_time":now.to_iso_string()}}]),
                Detected,
            ),
            (
                json!([{"created": now.secs, "bugcheck":{"crash_time":"2024-10-02T10:15:00Z"}}]),
                Ok,
            ),
        ] {
            let report = json!({"dumps":dumps});
            let rows = HashMap::from([("minidump".into(), evidence_row(&report.to_string()))]);
            assert_eq!(issue_for(&rows, "bsod_recent").status, expected, "{report}");
        }
    }

    #[test]
    fn low_space_only_uses_a_breakdown_for_the_affected_drive() {
        let mut results = HashMap::from([(
            "logical_disk".into(),
            evidence_row(
                r#"[{"Name":"C:","FreeSpace":50000000000,"Size":100000000000},{"Name":"D:","FreeSpace":1000000000,"Size":100000000000}]"#,
            ),
        )]);
        for drive in [None, Some("C:"), Some("d:")] {
            if let Some(name) = drive {
                results.insert("disk_usage".into(), evidence_row(&serde_json::json!({
                    "drive":name, "total_bytes":100_000_000_000_u64,
                    "consumers":[{"id":"user_temp","label":"Temporary files","bytes":3_000_000_000_u64,
                                  "remediation":"clear_temp_files"}]
                }).to_string()));
            }
            let row = issue_for(&results, "low_disk_space");
            assert_eq!(row.status, IssueStatus::Detected);
            assert!(row.description.contains("D:"));
            let matched = drive == Some("d:");
            assert_eq!(row.description.contains("Temporary files"), matched);
            assert_eq!(
                row.remediation.unwrap().id,
                if matched {
                    "clear_temp_files"
                } else {
                    "open_storage_settings"
                }
            );
        }
    }

    #[test]
    fn incomplete_drive_inventories_preserve_known_problems() {
        let rows = HashMap::from([
            (
                "chkdsk".into(),
                evidence_row(r#"{"errors_found":true,"disks":[]}"#),
            ),
            (
                "logical_disk".into(),
                evidence_row(
                    r#"[
                {"Name":"C:","Size":100,"FreeSpace":8},
                {"Name":"D:","Size":100,"FreeSpace":1},
                {"Name":"E:","Size":null,"FreeSpace":null}
            ]"#,
                ),
            ),
        ]);
        assert_eq!(
            issue_for(&rows, "disk_unhealthy").status,
            IssueStatus::Detected
        );
        assert_eq!(
            issue_for(&rows, "smart_failure_predicted").status,
            IssueStatus::Unknown
        );
        let space = issue_for(&rows, "low_disk_space");
        assert_eq!(space.status, IssueStatus::Detected);
        assert!(space.description.contains("D:"));
        let incomplete = HashMap::from([(
            "logical_disk".into(),
            evidence_row(r#"[{"Name":"C:","Size":100,"FreeSpace":99},{"Name":"D:","Size":null}]"#),
        )]);
        assert_eq!(
            issue_for(&incomplete, "low_disk_space").status,
            IssueStatus::Unknown
        );
    }

    #[test]
    fn unfinished_disk_measurements_are_not_clean_results() {
        for flag in ["access_denied", "truncated"] {
            let data = serde_json::json!({"drive":"C:","total_bytes":100_000_000_000_u64,
                "budget_exhausted": flag=="truncated",
                "consumers":[{"id":"downloads","bytes":0,(flag):true}]});
            let rows = HashMap::from([("disk_usage".into(), evidence_row(&data.to_string()))]);
            assert_eq!(
                issue_for(&rows, "space_consumers").status,
                IssueStatus::Unknown
            );
        }
    }

    #[test]
    fn only_measured_gateway_and_dns_lists_can_certify_dns_configuration() {
        use IssueStatus::{Detected, Ok, Unknown};
        use serde_json::json;
        let healthy =
            json!({"DefaultIPGateway":["192.0.2.1"],"DNSServerSearchOrder":["","192.0.2.2"]});
        let missing = json!({"DefaultIPGateway":"192.0.2.1"});
        let empty = json!({"DefaultIPGateway":["192.0.2.1"],"DNSServerSearchOrder":["  "]});
        for (adapters, expected) in [
            (json!([healthy]), Ok),
            (json!([healthy,{"DefaultIPGateway":null}]), Ok),
            (json!([missing]), Unknown),
            (json!([missing, healthy]), Unknown),
            (
                json!([{"DefaultIPGateway":[" "],"DNSServerSearchOrder":null}]),
                Unknown,
            ),
            (
                json!([{"DefaultIPGateway":"192.0.2.1","DNSServerSearchOrder":null}]),
                Detected,
            ),
            (json!([empty, missing]), Detected),
        ] {
            let rows = HashMap::from([(
                "network_adapter".into(),
                evidence_row(&adapters.to_string()),
            )]);
            assert_eq!(
                issue_for(&rows, "dns_misconfigured").status,
                expected,
                "{adapters}"
            );
        }
    }

    #[test]
    fn only_an_explicit_pending_update_measurement_can_verify_update_status() {
        use IssueStatus::{Detected, Ok, Unknown};
        for (value, expected) in [
            (r#"{"installed_updates":[]}"#, Unknown),
            (r#"{"pending_update_count":3}"#, Detected),
            (r#"{"pending_update_count":"0"}"#, Ok),
            (r#"{"pending_updates":[{}]}"#, Detected),
            (r#"{"pending_updates":[]}"#, Ok),
            (
                r#"{"pending_update_count":0,"pending_updates":[{}]}"#,
                Unknown,
            ),
        ] {
            let rows = HashMap::from([("windows_update".into(), evidence_row(value))]);
            assert_eq!(
                issue_for(&rows, "pending_windows_updates").status,
                expected,
                "{value}"
            );
        }
    }

    #[test]
    fn connectivity_passes_require_individual_evidence() {
        use IssueStatus::{Detected, Ok, Unknown};
        for (verdict, dns, expected) in [
            ("unknown", "skipped", [Unknown, Unknown, Unknown]),
            ("other", "ok", [Unknown, Unknown, Unknown]),
            (
                "gateway_unreachable",
                "failed",
                [Unknown, Detected, Unknown],
            ),
            ("no_internet", "failed", [Detected, Unknown, Unknown]),
            ("wan_down", "failed", [Detected, Ok, Unknown]),
            ("dns_resolution_failing", "failed", [Ok, Ok, Detected]),
            ("clear", "skipped", [Ok, Ok, Unknown]),
            ("clear", "ok", [Ok, Ok, Ok]),
        ] {
            let data = serde_json::json!({"verdict":verdict,"probes":{"dns":dns}});
            let rows = HashMap::from([("network_path".into(), evidence_row(&data.to_string()))]);
            let actual = [
                "no_internet",
                "gateway_unreachable",
                "dns_resolution_failing",
            ]
            .map(|id| issue_for(&rows, id).status);
            assert_eq!(actual, expected, "{verdict} with DNS {dns}");
        }
    }

    #[test]
    fn missing_disk_status_never_masks_a_known_failure_or_certifies_health() {
        use IssueStatus::{Detected, Ok, Unknown};
        for (disks, expected) in [
            (r#"[]"#, [Unknown, Unknown]),
            (
                r#"[{"HealthStatusText":"Unknown","OperationalStatusText":"Unknown"}]"#,
                [Unknown, Unknown],
            ),
            (
                r#"[{"HealthStatus":255,"OperationalStatus":[0]}]"#,
                [Unknown, Unknown],
            ),
            (r#"[{"HealthStatus":0,"OperationalStatus":[2]}]"#, [Ok, Ok]),
            (r#"[{"HealthStatusText":"OK"}]"#, [Ok, Unknown]),
            (
                r#"[{},{"HealthStatus":2,"OperationalStatus":[5]}]"#,
                [Detected, Detected],
            ),
        ] {
            let rows = HashMap::from([(
                "chkdsk".into(),
                evidence_row(&format!(r#"{{"disks":{disks}}}"#)),
            )]);
            assert_eq!(
                ["disk_unhealthy", "smart_failure_predicted"].map(|id| issue_for(&rows, id).status),
                expected
            );
        }
    }

    #[test]
    fn interrupted_event_queries_only_invalidate_their_own_clean_verdicts() {
        let results = HashMap::from([(
            "event_codes_critical".into(),
            evidence_row(
                r#"{"events":[{"source":"Microsoft-Windows-Kernel-Power","code":41,"count":1}],
                "incomplete_sources":["disk","Microsoft-Windows-Kernel-Power"]}"#,
            ),
        )]);
        assert_eq!(
            issue_for(&results, "kernel_power_crashes").status,
            IssueStatus::Detected
        );
        assert_eq!(
            issue_for(&results, "disk_io_errors").status,
            IssueStatus::Unknown
        );
        assert_eq!(issue_for(&results, "whea_errors").status, IssueStatus::Ok);
    }

    #[test]
    fn malformed_successful_output_is_unknown_not_ok() {
        let mut results = HashMap::new();
        results.insert(
            "logical_disk".to_string(),
            TaskResult {
                success: true,
                output: "not json".into(),
                error: None,
                duration_ms: 1,
            },
        );
        assert_eq!(
            issue_for(&results, "low_disk_space").status,
            IssueStatus::Unknown
        );
    }

    #[test]
    fn partial_successful_output_is_unknown_not_ok() {
        let mut results = HashMap::new();
        results.insert(
            "logical_disk".to_string(),
            TaskResult {
                success: true,
                output: r#"[{"Name":"C:","Size":100000000000}]"#.into(),
                error: None,
                duration_ms: 1,
            },
        );
        assert_eq!(
            issue_for(&results, "low_disk_space").status,
            IssueStatus::Unknown
        );
    }

    #[test]
    fn embedded_access_error_is_unknown_not_ok() {
        let mut results = HashMap::new();
        results.insert(
            "hosts_file".to_string(),
            TaskResult {
                success: true,
                output: r#"{"error":"Access is denied"}"#.into(),
                error: None,
                duration_ms: 1,
            },
        );
        let issue = issue_for(&results, "hosts_file_hijack");
        assert_eq!(issue.status, IssueStatus::Unknown);
        assert!(issue.description.contains("Access is denied"));
    }

    #[test]
    fn empty_required_records_are_unknown_not_ok() {
        let mut results = HashMap::new();
        results.insert(
            "firewall_status".to_string(),
            TaskResult {
                success: true,
                output: "[]".into(),
                error: None,
                duration_ms: 1,
            },
        );
        assert_eq!(
            issue_for(&results, "firewall_disabled").status,
            IssueStatus::Unknown
        );
    }

    #[test]
    fn a_never_run_defender_scan_reads_the_same_in_either_stored_encoding() {
        use IssueStatus::{Detected, Ok};
        use serde_json::json;
        // The scan ages are CIM uint32 values. Scans stored while the
        // collector read them as signed hold -1 where Windows said "never".
        for never in [json!(-1), json!(4_294_967_295_u64)] {
            for (quick, full, status) in [
                (json!(45), never.clone(), Detected),
                (never.clone(), json!(45), Detected),
                (never.clone(), never.clone(), Detected),
                (json!(3), never.clone(), Ok),
            ] {
                let defender =
                    json!({"AMRunningMode":"Normal","QuickScanAge":quick,"FullScanAge":full});
                let rows = HashMap::from([(
                    "defender_health".into(),
                    evidence_row(&json!({"defender":defender}).to_string()),
                )]);
                let issue = issue_for(&rows, "defender_quick_scan_overdue");
                assert_eq!(issue.status, status, "quick={quick} full={full}");
                assert!(
                    !issue.description.contains("-1") && !issue.description.contains("4294967295"),
                    "{}",
                    issue.description
                );
                if quick == never && full == never {
                    assert!(issue.description.contains("no recorded quick or full scan"));
                }
            }
        }
    }

    #[test]
    fn firewall_verdict_weighs_windows_firewall_profiles_against_other_firewalls() {
        use IssueStatus::{Detected, Ok, Unknown};
        use serde_json::json;
        let profiles = |domain: u64, private: u64, public: u64| {
            json!([
                {"Name":"Domain","Enabled":domain},
                {"Name":"Private","Enabled":private},
                {"Name":"Public","Enabled":public},
            ])
        };
        let active = json!({"displayName":"Example Firewall","productState":266_256});
        let inactive = json!({"displayName":"Example Firewall","productState":262_144});
        let unread = "WMI query failed";
        for (report, status, remediation) in [
            (
                json!({"profiles":profiles(1, 1, 1),"products":[]}),
                Ok,
                None,
            ),
            (
                json!({"profiles":profiles(1, 0, 0),"products":[]}),
                Detected,
                Some("enable_firewall"),
            ),
            // Another firewall legitimately turns Windows Firewall off.
            (
                json!({"profiles":profiles(0, 0, 0),"products":[active]}),
                Ok,
                None,
            ),
            (
                json!({"profiles":profiles(0, 0, 0),"products":[inactive]}),
                Detected,
                Some("enable_firewall"),
            ),
            // Neither source says anything.
            (
                json!({"profiles":null,"profiles_error":unread,"products":[]}),
                Unknown,
                None,
            ),
            (json!({"profiles":[],"products":[]}), Unknown, None),
            // 2 is "not configured": unknown for that profile, never "off".
            (
                json!({"profiles":profiles(1, 1, 2),"products":[]}),
                Unknown,
                None,
            ),
            (
                json!({"profiles":profiles(1, 0, 2),"products":[]}),
                Detected,
                Some("enable_firewall"),
            ),
            // One readable source can still settle the verdict.
            (
                json!({"profiles":null,"profiles_error":unread,"products":[active]}),
                Ok,
                None,
            ),
            (
                json!({"profiles":null,"profiles_error":unread,"products":[inactive]}),
                Unknown,
                None,
            ),
            (
                json!({"profiles":profiles(1, 1, 1),"products":null,"products_error":unread}),
                Ok,
                None,
            ),
            // Without the product list nothing rules out another firewall.
            (
                json!({"profiles":profiles(0, 1, 1),"products":null,"products_error":unread}),
                Unknown,
                None,
            ),
            // A partial profile list cannot certify the missing profile.
            (
                json!({"profiles":[{"Name":"Domain","Enabled":1},{"Name":"Private","Enabled":1}],"products":[]}),
                Unknown,
                None,
            ),
            (
                json!({"profiles":[{"Name":"Public","Enabled":0}],"products":[]}),
                Detected,
                Some("enable_firewall"),
            ),
            (json!({}), Unknown, None),
            // Stored scans hold the bare Security Center product rows.
            (json!([active]), Ok, None),
            (json!([inactive]), Detected, Some("enable_firewall")),
            (json!([inactive, active]), Ok, None),
            (json!([{"displayName":"Example Firewall"}]), Unknown, None),
            (json!([]), Unknown, None),
        ] {
            let rows = HashMap::from([(
                "firewall_status".to_owned(),
                evidence_row(&report.to_string()),
            )]);
            let issue = issue_for(&rows, "firewall_disabled");
            assert_eq!(issue.status, status, "{report}");
            assert_eq!(
                issue.remediation.as_ref().map(|r| r.id.as_str()),
                remediation,
                "{report}"
            );
            // The rule reports exactly what the decision function decides.
            let decided = match det::firewall_verdict(&report) {
                det::FirewallVerdict::Protected => Ok,
                det::FirewallVerdict::Off(_) => Detected,
                det::FirewallVerdict::Unknown => Unknown,
            };
            assert_eq!(decided, status, "{report}");
        }
    }

    #[test]
    fn firewall_detection_names_the_profiles_that_are_off() {
        use serde_json::json;
        let describe = |report: serde_json::Value| {
            let rows = HashMap::from([(
                "firewall_status".to_owned(),
                evidence_row(&report.to_string()),
            )]);
            issue_for(&rows, "firewall_disabled").description
        };
        let description = describe(json!({
            "profiles":[
                {"Name":"Domain","Enabled":1},
                {"Name":"Private","Enabled":0},
                {"Name":"Public","Enabled":0},
            ],
            "products":[],
        }));
        assert!(description.contains("Private") && description.contains("Public"));
        assert!(!description.contains("Domain"), "{description}");
        let description = describe(json!({
            "profiles":[{"Name":"Public","Enabled":0}],
            "products":[{"displayName":"Example Firewall","productState":262_144}],
        }));
        assert!(description.contains("Public") && description.contains("Example Firewall"));
        // An unread source is the stated reason for an open verdict.
        let description = describe(json!({
            "profiles":null,
            "profiles_error":"profile query failed",
            "products":[],
        }));
        assert!(
            description.contains("profile query failed"),
            "{description}"
        );
        let description = describe(json!({
            "profiles":[{"Name":"Public","Enabled":0}],
            "products":null,
            "products_error":"product query failed",
        }));
        assert!(
            description.contains("product query failed"),
            "{description}"
        );
    }

    #[test]
    fn inbox_drivers_and_driverless_rows_do_not_block_a_clean_driver_verdict() {
        use IssueStatus::{Detected, Ok, Unknown};
        use serde_json::json;
        let driver = |class: serde_json::Value, provider: &str, date: &str| {
            json!({
                "DeviceName":"Example device",
                "DeviceClass":class,
                "DriverProviderName":provider,
                "DriverVersion":"1.2.3.4",
                "DriverDate":date,
                "IsSigned":true,
            })
        };
        // Windows stamps every inbox driver with 2006-06-21.
        let inbox_date = "20060621000000.******+***";
        let inbox_display = driver(json!("DISPLAY"), "Microsoft", inbox_date);
        let inbox_net = driver(json!("NET"), "Microsoft", inbox_date);
        let inbox_unclassed = driver(json!(null), "Microsoft", inbox_date);
        let vendor_old = driver(json!("NET"), "Example Corp", "20150310000000.******+***");
        let vendor_new = driver(
            json!("DISPLAY"),
            "Example Corp",
            "20250310000000.******+***",
        );
        let unclassed_old = driver(json!(null), "Example Corp", "20150310000000.******+***");
        let unclassed_new = driver(json!(null), "Example Corp", "20250310000000.******+***");
        // A device without an installed driver has nothing to sign or date.
        let driverless = json!({
            "DeviceName":"Example software device",
            "DeviceClass":null,
            "DriverProviderName":null,
            "DriverVersion":null,
            "DriverDate":null,
            "IsSigned":null,
        });
        let mut unverified_signature = driver(json!("USB"), "Example Corp", inbox_date);
        unverified_signature["IsSigned"] = json!(null);
        for (drivers, outdated, unsigned) in [
            (json!([vendor_new, driverless]), Ok, Ok),
            (
                json!([inbox_display, inbox_net, inbox_unclassed, driverless]),
                Ok,
                Ok,
            ),
            (json!([inbox_display, vendor_new, driverless]), Ok, Ok),
            (json!([inbox_display, vendor_old, driverless]), Detected, Ok),
            // An old driver without a class could be a display or network
            // driver.
            (json!([vendor_new, unclassed_old]), Unknown, Ok),
            (json!([vendor_new, unclassed_new]), Ok, Ok),
            (json!([vendor_new, unverified_signature]), Ok, Unknown),
            // Nothing in the list was measured.
            (json!([driverless]), Unknown, Unknown),
            (json!([{}]), Unknown, Unknown),
            (json!(["Example device"]), Unknown, Unknown),
            (json!([]), Unknown, Unknown),
        ] {
            let rows = HashMap::from([("drivers_list".into(), evidence_row(&drivers.to_string()))]);
            assert_eq!(
                issue_for(&rows, "outdated_drivers").status,
                outdated,
                "outdated {drivers}"
            );
            assert_eq!(
                issue_for(&rows, "unsigned_drivers").status,
                unsigned,
                "unsigned {drivers}"
            );
        }
    }
}
