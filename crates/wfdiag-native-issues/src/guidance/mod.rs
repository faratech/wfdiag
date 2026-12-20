//! Deterministic, local troubleshooting. A symptom chooses evidence, never an
//! action. Store only small projections alongside a scan, never a second copy
//! of the complete outputs.
use crate::{Issue, IssueSeverity, IssueStatus, RemediationTier, catalog};
use serde::{Deserialize, Serialize};

pub mod applications;
mod confidence;
pub use confidence::{Conclusion, Confidence, confidence};
mod evidence;
pub mod facts;
mod feedback;
pub use feedback::{Checkpoint, SymptomAnswer, SymptomFeedback};
mod focus;
pub use focus::{DeviceKey, DeviceKind, FocusEvidence};
mod incidents;
pub mod inspect;
pub mod outcomes;
pub use incidents::{
    IncidentAction, IncidentBar, IncidentBrowser, IncidentNext, IncidentPlot, IncidentReport,
    IncidentRow, TimelineSource,
};
pub mod readings;
pub mod receipts;
mod rechecks;
mod search;
pub use search::{SymptomQuery, guide_from_tag};
mod sessions;
mod storage;
mod summary;
pub use storage::{ConsumerId, LocationChange, StorageComparison, StorageReading};
mod trends;
pub use rechecks::{CheckNotice, Coverage, Reading};
pub use trends::{BatteryReading, Trend, trends};

pub use evidence::{EvidenceDetail, Insights, Observation, TimelineItem};
pub use sessions::{
    Attempt, Boot, Case, Change, ChangeKind, IssueChanges, Outcome, PressureRecord, Recheck,
    RecordingNote, comparison, issue_changes, timeline, timeline_entries,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Symptom {
    Slow,
    Crash,
    Internet,
    Update,
    Space,
    Battery,
    Gaming,
    Audio,
    Printer,
    Security,
    Startup,
    Sleep,
}

pub struct Guide {
    pub symptom: Symptom,
    aliases: &'static [&'static str],
    pub label: &'static str,
    pub checks: &'static [&'static str],
    pub goal: &'static str,
    pub next: &'static str,
}

use Symptom::{
    Audio, Battery, Crash, Gaming, Internet, Printer, Security, Sleep, Slow, Space, Startup, Update,
};

pub const GUIDES: &[Guide] = &[
    Guide {
        symptom: Slow,
        aliases: &[
            "slow",
            "computer slow",
            "sluggish",
            "high cpu",
            "memory usage",
            "ram",
            "running slowly",
            "lag",
            "slow performance",
        ],
        label: "My PC is slow",
        checks: &[
            "performance",
            "processes",
            "startup_command",
            "logical_disk",
            "event_codes_critical",
            "boot_performance",
        ],
        goal: "Look for memory pressure, high CPU use, storage bottlenecks and slow startup.",
        next: "Record a slowdown in Live Monitor and mark the moment the PC feels slow.",
    },
    Guide {
        symptom: Crash,
        aliases: &[
            "bluescreen",
            "bsod",
            "stop code",
            "frozen",
            "freezes",
            "crash",
            "random restart",
            "restarts",
            "hangs",
            "not responding",
        ],
        label: "Crashes or freezing",
        checks: &[
            "event_logs",
            "event_codes_critical",
            "device_errors",
            "minidump",
            "drivers_list",
            "windows_update_events",
            "installed_programs",
            "chkdsk",
        ],
        goal: "Group app failures, blue screens, device errors and unexpected restarts.",
        next: "Check the timeline around the freeze. Note the stop code if it happens again.",
    },
    Guide {
        symptom: Internet,
        aliases: &[
            "wifi",
            "wifi drops",
            "wifi dropping",
            "wifi disconnects",
            "wifi disconnecting",
            "connection lost",
            "cannot connect",
            "keeps disconnecting",
            "no internet",
            "offline",
            "network",
            "dns",
            "ethernet",
            "websites",
        ],
        label: "Internet or Wi-Fi",
        checks: &[
            "network_adapter",
            "ipconfig",
            "network_path",
            "device_errors",
            "hosts_file",
            "services",
        ],
        goal: "Check adapters, address settings and DNS. Live connectivity tests are optional.",
        next: "Check whether another device on the same network can connect. If it works, compare this PC on a different network.",
    },
    Guide {
        symptom: Update,
        aliases: &[
            "update failed",
            "updates failing",
            "updates stuck",
            "patch",
            "upgrade error",
            "update error",
            "windows wont update",
        ],
        label: "Windows Update",
        checks: &[
            "windows_update",
            "windows_update_events",
            "pending_reboot",
            "services",
            "logical_disk",
            "dism_health",
            "network_path",
        ],
        goal: "Match installation failures with error codes, update services, pending restarts and available space.",
        next: "Check for updates in Windows Settings. Recheck after installation to see whether that update succeeded.",
    },
    Guide {
        symptom: Space,
        aliases: &[
            "disk full",
            "drive full",
            "low storage",
            "out of space",
            "free space",
            "disk cleanup",
            "ssd",
        ],
        label: "Low disk space",
        checks: &[
            "logical_disk",
            "disk_usage",
            "disk_drive",
            "chkdsk",
            "event_codes_critical",
        ],
        goal: "Find space consumers and check for storage warnings before cleanup.",
        next: "Review the largest categories in Windows Storage settings. Keep files you still need.",
    },
    Guide {
        symptom: Battery,
        aliases: &[
            "battery dies",
            "battery drain",
            "battery life",
            "loses charge",
            "charging",
            "battery runs out",
        ],
        label: "Battery drains quickly",
        checks: &[
            "power_status",
            "battery_report",
            "performance",
            "startup_command",
            "processes",
        ],
        goal: "Compare current charge with long-term battery capacity and check for resource pressure.",
        next: "Compare battery use by app in Power & battery. Capture a busy period while unplugged.",
    },
    Guide {
        symptom: Gaming,
        aliases: &[
            "game",
            "gaming",
            "stuttering",
            "game lag",
            "low fps",
            "gpu",
            "display",
            "flicker",
            "black screen",
        ],
        label: "Games or graphics",
        checks: &[
            "dxdiag",
            "drivers_list",
            "device_errors",
            "performance",
            "event_logs",
            "event_codes_critical",
            "logical_disk",
        ],
        goal: "Look for display errors, driver changes, app failures and resource pressure.",
        next: "Record the game in Live Monitor. Mark stutters and compare the CPU, GPU and storage samples.",
    },
    Guide {
        symptom: Audio,
        aliases: &[
            "no sound",
            "microphone",
            "speaker",
            "headphones",
            "headset",
            "bluetooth pairing",
            "audio crackles",
        ],
        label: "Audio or Bluetooth",
        checks: &[
            "media_devices",
            "device_errors",
            "services",
            "drivers_list",
            "event_logs",
        ],
        goal: "Check Windows audio services, Bluetooth devices and driver errors.",
        next: "Check the selected sound output or Bluetooth pairing in Settings and retest the device.",
    },
    Guide {
        symptom: Printer,
        aliases: &[
            "print",
            "printing",
            "cannot print",
            "print queue",
            "spooler",
            "printer offline",
        ],
        label: "Printer problems",
        checks: &[
            "printer",
            "services",
            "device_errors",
            "network_adapter",
            "event_logs",
        ],
        goal: "Check the print spooler and look for offline printers and device errors.",
        next: "Open the printer queue and check the selected printer. Try a test page before changing drivers.",
    },
    Guide {
        symptom: Security,
        aliases: &[
            "defender",
            "antivirus",
            "firewall",
            "malware",
            "virus",
            "protection",
        ],
        label: "Security concerns",
        checks: &[
            "defender_health",
            "defender_status",
            "firewall_status",
            "windows_update",
            "hosts_file",
            "pending_reboot",
        ],
        goal: "Review protection status, firewall settings, updates and restart requirements.",
        next: "Review any alerts in Windows Security. A clear result here cannot rule out every threat.",
    },
    Guide {
        symptom: Sleep,
        aliases: &[
            "sleep",
            "wake",
            "wakes at night",
            "waking up",
            "turns on by itself",
            "standby",
            "hibernate",
            "resume from sleep",
        ],
        label: "Sleep and unexpected wake-ups",
        checks: &["sleep_history", "event_codes_critical", "event_logs"],
        goal: "Find the most recent confirmed sleep and wake, including the source Windows recorded. This reads logs without changing settings.",
        next: "Note when you ask Windows to sleep, then recheck after waking. A sleep entry and a quick return indicate a short sleep. Without an entry, verify whether the PC went to sleep.",
    },
    Guide {
        symptom: Startup,
        aliases: &[
            "slow boot",
            "boot time",
            "takes forever to start",
            "slow to start",
            "slow login",
            "slow sign in",
            "slow starting",
        ],
        label: "Slow startup",
        checks: &[
            "startup_command",
            "boot_performance",
            "performance",
            "services",
            "event_logs",
            "installed_programs",
            "logical_disk",
        ],
        goal: "Compare boot times and identify programs Windows reports as slowing startup.",
        next: "Review Startup apps in Task Manager. Change one optional entry at a time and compare the next boot.",
    },
];

impl Symptom {
    /// Lookup a built-in symptom profile.
    /// # Panics
    /// Only if a new enum variant is added without its catalog entry.
    #[must_use]
    pub fn guide(self) -> &'static Guide {
        GUIDES
            .iter()
            .find(|g| g.symptom == self)
            .expect("all symptoms have a guide")
    }

    #[must_use]
    pub fn tasks(self) -> Vec<String> {
        ["comp_system", "os_info"]
            .into_iter()
            .chain(self.guide().checks.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    #[must_use]
    pub fn includes_rule(self, id: &str) -> bool {
        // A shared diagnostic such as Services can support unrelated rules.
        if matches!(self, Audio | Printer) {
            return matches!(id, "device_manager_errors" | "stopped_services");
        }
        if id == "windows_update_service_disabled" {
            return self == Update;
        }
        catalog().iter().find(|r| r.id == id).is_some_and(|r| {
            r.source_tasks
                .iter()
                .any(|source| self.guide().checks.contains(source))
                || (id == "temp_files" && matches!(self, Space | Slow))
        })
    }
}

/// Routes are display groups. The detector catalog remains authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Area {
    Stability,
    Storage,
    Performance,
    Updates,
    Security,
    Network,
    Hardware,
}

impl Area {
    pub const ALL: [Self; 7] = [
        Self::Stability,
        Self::Storage,
        Self::Performance,
        Self::Updates,
        Self::Security,
        Self::Network,
        Self::Hardware,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stability => "System stability",
            Self::Storage => "Storage",
            Self::Performance => "Performance",
            Self::Updates => "Windows Update",
            Self::Security => "Security",
            Self::Network => "Network",
            Self::Hardware => "Hardware",
        }
    }

    #[must_use]
    pub fn source_tasks(self) -> Vec<String> {
        let mut tasks = Vec::new();
        for rule in catalog()
            .iter()
            .filter(|rule| Self::for_issue(rule.id) == Some(self))
        {
            for &source in rule.source_tasks {
                if !tasks.iter().any(|s| s == source) {
                    tasks.push(source.to_string());
                }
            }
        }
        tasks
    }

    #[must_use]
    pub fn for_issue(id: &str) -> Option<Self> {
        let spec = catalog().iter().find(|s| s.id == id)?;
        Some(match id {
            "pending_windows_updates"
            | "windows_update_failing"
            | "windows_update_service_disabled"
            | "pending_reboot" => Self::Updates,
            "whea_errors" | "device_manager_errors" | "battery_degraded" => Self::Hardware,
            _ => match spec.category {
                "Security" => Self::Security,
                "Storage" => Self::Storage,
                "Performance" => Self::Performance,
                "Network" => Self::Network,
                "Drivers" | "Hardware" => Self::Hardware,
                _ => Self::Stability,
            },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaStatus {
    pub area: Area,
    pub checked: usize,
    pub total: usize,
    pub found: usize,
    pub worst: IssueSeverity,
}

impl AreaStatus {
    #[must_use]
    pub fn message(&self) -> String {
        let detail = if self.found > 0 {
            format!("{} to review", self.found)
        } else if self.checked == 0 {
            return "Not assessed".into();
        } else if self.checked < self.total {
            "No findings so far".into()
        } else {
            "No issues detected".into()
        };
        format!("{detail} · {}/{} verified", self.checked, self.total)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleState {
    pub id: String,
    pub status: IssueStatus,
    pub severity: IssueSeverity,
}

impl RuleState {
    #[must_use]
    pub fn title(&self) -> &'static str {
        catalog()
            .iter()
            .find(|r| r.id == self.id)
            .map_or("Unknown check", |r| r.title)
    }
}

#[must_use]
pub fn health(rules: &[RuleState]) -> Vec<AreaStatus> {
    Area::ALL
        .into_iter()
        .map(|area| {
            let mut result = AreaStatus {
                area,
                checked: 0,
                total: 0,
                found: 0,
                worst: IssueSeverity::Ok,
            };
            for rule in rules
                .iter()
                .filter(|r| Area::for_issue(&r.id) == Some(area))
            {
                result.total += 1;
                if matches!(rule.status, IssueStatus::Detected | IssueStatus::Ok) {
                    result.checked += 1;
                }
                if rule.status == IssueStatus::Detected {
                    result.found += 1;
                    if crate::next_steps::severity_rank(rule.severity)
                        < crate::next_steps::severity_rank(result.worst)
                    {
                        result.worst = rule.severity;
                    }
                }
            }
            result
        })
        .collect()
}

/// Plain-language local help, available even if no model is configured.
#[must_use]
pub fn explain(id: &str) -> &'static str {
    match id {
        "low_disk_space" | "space_consumers" | "temp_files" => {
            "Windows needs working space for updates, temporary files and everyday use. Review what is taking space before removing anything."
        }
        "pending_reboot" => "Windows has work to finish during a restart. Save open files first.",
        "high_cpu_usage" => {
            "One or more programs are keeping the processor busy. A short burst may be normal. Look for work that stays high."
        }
        "high_memory_usage" | "page_file_pressure" => {
            "Windows may be moving data between memory and storage. Compare the busiest programs before closing anything."
        }
        "startup_bloat" => {
            "Several apps start when you sign in. Count alone does not measure delay. Check the boot evidence before changing one."
        }
        "no_internet" | "gateway_unreachable" | "dns_misconfigured" | "dns_resolution_failing" => {
            "Connecting to your router, reaching the internet and looking up site names are separate checks. A skipped test leaves that part unknown."
        }
        "windows_update_service_disabled"
        | "windows_update_failing"
        | "pending_windows_updates" => {
            "Windows must be able to download, stage and finish updates. Check the latest failure code and any pending restart first."
        }
        "bsod_recent" | "kernel_power_crashes" | "unexpected_shutdowns" | "whea_errors" => {
            "Windows recorded a crash or an unclean shutdown. Events close together are clues. They do not prove a particular component caused it."
        }
        "disk_io_errors" | "disk_unhealthy" | "smart_failure_predicted" => {
            "Windows or the drive reported a storage problem. Preserve important files before trying a repair."
        }
        "battery_degraded" => {
            "The battery stores less energy than when new. This is separate from how full it is right now."
        }
        "device_manager_errors" | "outdated_drivers" | "unsigned_drivers" => {
            "Windows uses driver software to talk to devices. Check which device is affected. Age alone cannot identify the cause."
        }
        "stopped_services" | "service_crash_loops" => {
            "A background Windows component stopped or keeps restarting. Check its name and when it failed."
        }
        "dism_corruption" => {
            "Windows found damage in files it uses to install and repair components. Work through the reviewed steps one at a time."
        }
        "event_log_errors" => {
            "Windows logged errors. Recurring entries near the time of a problem are more useful than a single old entry."
        }
        _ => catalog().iter().find(|r| r.id == id).map_or(
            "Review the evidence and retest before making further changes.",
            |r| r.recommendation,
        ),
    }
}

#[must_use]
pub fn risk(id: &str) -> &'static str {
    let Some(item) = crate::find_remediation_metadata(id) else {
        return "No automatic action is available.";
    };
    match id {
        "clear_temp_files" | "clear_windows_temp" => {
            "This permanently deletes eligible temporary files. Finish installs and save open work first. WFDiag cannot recover deleted files."
        }
        "empty_recycle_bin" => {
            "Emptying the Recycle Bin permanently removes its contents. Review it and restore anything you still need first."
        }
        "restart_system" => {
            "Windows will restart after 60 seconds. Save open files first. You can cancel the countdown with shutdown /a."
        }
        "network_reset" => {
            "Resetting network settings may interrupt access until you restart. Record custom IP, DNS, proxy and VPN settings before you continue."
        }
        "renew_ip_lease" => {
            "Network access may drop briefly. Finish calls and remote sessions before renewing the address."
        }
        "windows_update_reset" => {
            "Stops update services and clears downloaded updates. Finish any install first. Windows may need to download files again."
        }
        "enable_windows_update_service" | "start_critical_services" => {
            "Starts Windows services. If your organization controls the PC, check its policy before making a change."
        }
        "sfc_scannow" | "dism_restorehealth" => {
            "Windows may replace damaged system files. Back up important data and keep the PC powered until the repair finishes."
        }
        "optimize_drives" => {
            "Storage may be busy during optimization. Back up important data and address drive health warnings first."
        }
        "schedule_memory_diagnostic" => {
            "The next restart will run a memory test and delay sign-in. Save open files before restarting."
        }
        "enable_firewall" => {
            "Turning on the firewall may change which apps can accept network connections. Check any required app permissions afterward."
        }
        _ if item.requires_restart => {
            "This can interrupt your work. Save open files and plan for a restart before continuing."
        }
        _ => match item.tier {
            RemediationTier::OpenTool => {
                "Opens a Windows tool. You decide what to change there. Return here to recheck."
            }
            RemediationTier::AutoSafe => {
                "Runs the listed maintenance steps. Review the scope and recheck the result afterward."
            }
            RemediationTier::Repair => {
                "Changes system state and may interrupt a service. Review the exact commands first. Separate repair confirmation is required."
            }
        },
    }
}

/// Recovery is specific to the approved action. A tool handoff is never
/// reported as a change, and deleted files never get an invented undo.
#[must_use]
pub fn recovery(id: &str) -> &'static str {
    match id {
        "network_reset" | "renew_ip_lease" | "flush_dns" | "open_network_settings" => {
            "Reconnect to the network. Check your saved adapter, proxy and VPN settings, then rerun Internet or Wi-Fi."
        }
        "restart_system" => {
            "If the countdown is still active, shutdown /a cancels it. After the restart, resume the session and recheck."
        }
        "clear_temp_files" | "clear_windows_temp" | "empty_recycle_bin" => {
            "If a needed file was removed, look for an independent backup. These deletions have no in-app undo."
        }
        "windows_update_reset" | "enable_windows_update_service" | "open_windows_update" => {
            "Check Windows Update for the same update again. If it fails, keep the exact error code for support."
        }
        "open_device_manager" => {
            "If you changed a driver and the device got worse, check the Driver tab for Roll Back Driver. Only roll back the affected device."
        }
        "open_task_manager" => {
            "If you disabled a startup entry, re-enable that same entry if an app stops working. Compare the next startup."
        }
        "sfc_scannow" | "dism_restorehealth" => {
            "Keep the Windows repair result. If errors persist after a restart, review available backups and recovery options with support."
        }
        "enable_firewall" | "open_security_center" => {
            "Review protection status and any blocked apps in Windows Security. Keep protection enabled."
        }
        "open_memory_diagnostic" | "schedule_memory_diagnostic" => {
            "After the test and restart, check Windows Memory Diagnostic results in Event Viewer and record the outcome in your notes."
        }
        _ => {
            "Check the action history for completed steps. If the symptom persists, save a support summary before trying another change."
        }
    }
}

#[must_use]
pub fn issue_states(issues: &[Issue]) -> Vec<RuleState> {
    issues
        .iter()
        .map(|r| RuleState {
            id: r.id.clone(),
            status: r.status,
            severity: r.severity,
        })
        .collect()
}

#[cfg(test)]
mod tests;
