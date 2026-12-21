//! What can be observed after an action. These descriptions confer no
//! execution authority. The active issue determines which measurements
//! may actually be collected by the existing broker and verification path.
use super::{Case, Coverage};
use crate::{Timestamp, issue_detector as det};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub section: &'static str,
    pub next: &'static str,
}
fn handoff(id: &str) -> Option<Plan> {
    let (section, next) = match id {
        "open_task_manager" => (
            "Startup and activity",
            "Inspect changed startup items and a later boot. A single process sample cannot establish a lasting improvement.",
        ),
        "open_windows_update" => (
            "Windows Update",
            "Check the same update for a later installation. Check for a restart separately.",
        ),
        "open_security_center" => (
            "Protection",
            "Check the affected profile, provider or protection reading again. Missing access leaves the result unverified.",
        ),
        "open_device_manager" => (
            "Device state",
            "Verify the same device and its problem code. A device missing from a later problem list may have been disconnected.",
        ),
        "open_system_protection" => (
            "System Protection",
            "Finish in Windows. No restore point or recovery can be confirmed just by opening the tool.",
        ),
        "open_network_settings" => (
            "Network settings",
            "Inspect the selected interface, gateway and resolver. Only fresh permitted tests can verify connectivity.",
        ),
        _ => return None,
    };
    Some(Plan { section, next })
}
#[must_use]
pub fn plan(id: &str) -> Option<Plan> {
    let (section, next) = match id {
        "open_defrag" | "optimize_drives" => (
            "Drive analysis",
            "Compare a later analysis of the same volume. Optimization alone cannot establish a speed gain.",
        ),
        "open_disk_cleanup" | "open_storage_settings" => (
            "Free capacity",
            "Recheck the original volume. Cleanup and other writes may both affect free space.",
        ),
        "open_downloads_folder" => (
            "Downloads",
            "Compare two complete observations on the same volume. Opening a folder frees no space.",
        ),
        "flush_dns" => (
            "DNS lookup",
            "Only a fresh, permitted name lookup can confirm name resolution. Clearing the cache alone cannot.",
        ),
        "clear_icon_cache" => (
            "Icon appearance",
            "Check the affected icons in Explorer. Report whether they now look correct.",
        ),
        "empty_recycle_bin" => (
            "Recycle Bin",
            "Check the bin and free space separately. A measured difference is not a count of deleted bytes.",
        ),
        "clear_temp_files" => (
            "Temporary files",
            "Recheck the same folder, item count or volume named in the finding. Locked items can remain.",
        ),
        "clear_windows_temp" => (
            "Windows temporary files",
            "Compare the Windows folder only. A user folder or an inaccessible path cannot confirm this result.",
        ),
        "start_critical_services" => (
            "Core services",
            "Check each affected service by name. A higher total of running services alone cannot verify the repair.",
        ),
        "enable_windows_update_service" => (
            "Windows Update service",
            "Verify the start mode of wuauserv. Installation of an update requires separate evidence.",
        ),
        "windows_update_reset" => (
            "Update recovery",
            "Review each step. For an installation failure, check for a later success with the same package identity.",
        ),
        "dism_restorehealth" => (
            "Windows image",
            "Verify component health with a conclusive deep check. A successful command or quick flag alone cannot establish recovery.",
        ),
        "sfc_scannow" => (
            "System files",
            "Review the file check result. A successful command cannot establish that a crash will never recur.",
        ),
        "network_reset" => (
            "Connection after restart",
            "Finish the restart when required, then check the same connection. Active probes still need permission.",
        ),
        "renew_ip_lease" => (
            "Address renewal",
            "Check the same interface and permitted connection stages. A changed address alone cannot establish internet access.",
        ),
        "restart_system" => (
            "Restart checkpoint",
            "Wait for a different boot and recheck the affected sources. A scheduled restart alone is insufficient.",
        ),
        "open_memory_diagnostic" | "schedule_memory_diagnostic" => (
            "Memory test",
            "Read the completed Windows memory test result after restart. Scheduling the test does not establish a pass.",
        ),
        "update_defender_signatures" => (
            "Definition freshness",
            "Recheck the definition age for the active provider. Scan dates and firewall states are independent.",
        ),
        "defender_quick_scan" => (
            "Scan history",
            "Check the latest scan observation. A quick scan and a full scan have separate dates.",
        ),
        "enable_firewall" => (
            "Firewall profiles",
            "Verify Domain, Private and Public independently. An unreadable profile cannot be counted as enabled.",
        ),
        _ => return handoff(id),
    };
    Some(Plan { section, next })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepState {
    Done,
    Already,
    Failed,
    Cancelled,
}
impl StepState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Done => "Completed",
            Self::Already => "Already satisfied",
            Self::Failed => "Failed",
            Self::Cancelled => "Stopped",
        }
    }
}

/// Only fixed captions, codes, reported quantities and opaque local subject
/// keys can be retained. Never include probe destinations, paths or commands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signal {
    pub name: String,
    pub value: String,
    pub when: Option<Timestamp>,
    key: Option<String>,
    /// The update's title as an opaque key, for a row that has no update ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    status: Status,
}
/// The key of a failed update that names neither an update ID nor a title.
const ANY_UPDATE: &str = "*";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Status {
    Positive,
    Negative,
    Unknown,
    Manual,
    Disabled,
    Inactive,
}
impl Signal {
    fn new(name: &str, value: impl Into<String>, status: Status) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            when: None,
            key: Some(name.into()),
            title: None,
            status,
        }
    }
    fn subject(mut self, key: Option<String>) -> Self {
        self.key = key;
        self
    }
    /// Whether `later` can settle this row. A failed update follows the rule
    /// that clears the finding (`update_recovered`): the same update ID, else
    /// the same title, else any install when the failure names neither.
    fn settled_by(&self, later: &Self) -> bool {
        match (&self.key, &later.key) {
            (Some(key), _) if key == ANY_UPDATE => {
                later.status == Status::Positive || later.key == self.key
            }
            (Some(key), Some(other)) => key == other,
            _ => self.title.is_some() && self.title == later.title,
        }
    }
    fn flag(name: &str, known: Option<bool>, yes: &str, no: &str) -> Self {
        match known {
            Some(true) => Self::new(name, yes, Status::Positive),
            Some(false) => Self::new(name, no, Status::Negative),
            None => Self::new(name, "Unknown", Status::Unknown),
        }
    }
}
fn service_signals(v: &Value) -> Vec<Signal> {
    let mut out = Vec::new();
    for &name in &det::CORE_SERVICES {
        let mut rows = v
            .as_array()
            .into_iter()
            .flatten()
            .map(det::service_row)
            .filter(|(id, _, _)| name.eq_ignore_ascii_case(id));
        let Some((_, mode, state)) = rows.next() else {
            continue;
        };
        if rows.next().is_some() {
            continue;
        }
        let mode = match mode {
            "Auto" => "Automatic",
            "Manual" => "Manual",
            "Disabled" => "Disabled",
            _ => "Unknown mode",
        };
        let observed = match state {
            "Running" => "Running",
            "Stopped" => "Stopped",
            "Paused" => "Paused",
            _ => "Unknown state",
        };
        let status = match (mode, state) {
            ("Disabled", _) => Status::Disabled,
            ("Automatic", "Running") => Status::Positive,
            ("Manual", "Running") => Status::Manual,
            ("Automatic", "Stopped") => Status::Negative,
            ("Manual", _) => Status::Inactive,
            _ => Status::Unknown,
        };
        out.push(Signal::new(name, format!("{mode} · {observed}"), status));
    }
    out
}
fn update_signals(v: &Value) -> Vec<Signal> {
    use crate::evidence::windows_update::{format_code, parse_error_code, postponed};
    let mut observations = Vec::new();
    for (list, installed) in [("failures", false), ("successes", true)] {
        for row in v[list].as_array().into_iter().flatten().take(512) {
            if !installed && (postponed(row) || det::update_recovered(v, row)) {
                continue;
            }
            let text = |key: &str| row[key].as_str().map(str::trim).filter(|s| !s.is_empty());
            let opaque = |key| text(key).and_then(|value| super::inspect::opaque_id(&[value]));
            let nameless = text("update_guid").is_none() && text("update_title").is_none();
            let key = if nameless && !installed {
                Some(ANY_UPDATE.to_owned())
            } else {
                opaque("update_guid")
            };
            let status = if installed {
                Status::Positive
            } else {
                Status::Negative
            };
            let code = row["error_code"]
                .as_str()
                .and_then(parse_error_code)
                .map(format_code);
            let result = if installed {
                "Installed".into()
            } else {
                code.map_or_else(|| "Failed".to_owned(), |c| format!("Failed · {c}"))
            };
            let mut signal = Signal::new("Update attempt", result, status).subject(key);
            signal.title = opaque("update_title");
            signal.when = super::evidence::time(&row["time_secs"])
                .or_else(|| super::evidence::time(&row["time"]));
            observations.push(signal);
        }
    }
    observations.sort_by_key(|r| std::cmp::Reverse(r.when));
    observations
}

fn protection(v: &Value) -> Vec<Signal> {
    let d = &v["defender"];
    if !det::defender_is_active(d) {
        return vec![Signal::new(
            "Provider",
            "Inactive or unverified",
            Status::Unknown,
        )];
    }
    let mut out = vec![Signal::flag(
        "Real-time protection",
        d["RealTimeProtectionEnabled"].as_bool(),
        "On",
        "Off",
    )];
    for (name, key) in [
        ("Definition age", "AntivirusSignatureAge"),
        ("Quick scan", "QuickScanAge"),
        ("Full scan", "FullScanAge"),
    ] {
        let reading = match det::json_u64(&d[key]) {
            Some(age @ 0..=65_534) => Signal::new(name, format!("{age} d"), Status::Positive),
            Some(65_535 | 4_294_967_295) => Signal::new(name, "No date recorded", Status::Negative),
            _ => Signal::new(name, "Unknown", Status::Unknown),
        };
        out.push(reading);
    }
    out
}
fn connection(v: &Value) -> Vec<Signal> {
    let p = &v["probes"];
    let stage = |name: &str, n: &Value| {
        Signal::flag(
            name,
            match n.as_str() {
                Some("ok") => Some(true),
                Some("failed") => Some(false),
                _ => None,
            },
            "Answered",
            "No answer",
        )
    };
    let mut data = vec![
        stage("DNS lookup", &p["dns"]),
        stage("Gateway ping", &p["gateway_ping"]),
    ];
    let route = v["InterfaceRef"]
        .as_str()
        .and_then(|s| super::inspect::opaque_id(&[s]));
    data.push(
        Signal::flag(
            "Interface",
            route.as_ref().map(|_| true),
            "Identified",
            "Unknown",
        )
        .subject(route),
    );
    for (i, record) in p["tcp"]
        .as_array()
        .into_iter()
        .flatten()
        .take(8)
        .enumerate()
    {
        let key = record
            .get(0)
            .and_then(Value::as_str)
            .and_then(|target| super::inspect::opaque_id(&["tcp", target]));
        data.push(
            stage(
                &format!("TCP target {}", i + 1),
                record.get(1).unwrap_or(&Value::Null),
            )
            .subject(key),
        );
    }
    data
}
fn drive_signals(v: &Value) -> Vec<Signal> {
    v.as_array()
        .into_iter()
        .flatten()
        .take(32)
        .filter_map(|row| {
            let name = row["drive"]
                .as_str()?
                .trim_end_matches(['\\', '/'])
                .to_ascii_uppercase();
            if !matches!(name.as_bytes(), [b'A'..=b'Z', b':']) {
                return None;
            }
            let n = det::fragmentation(row)?;
            let key = super::inspect::analysis_key(row);
            Some(
                Signal::new(
                    &name,
                    format!("{n}% fragmented"),
                    if n > det::MAX_FRAGMENTATION_PERCENT {
                        Status::Negative
                    } else {
                        Status::Positive
                    },
                )
                .subject(key),
            )
        })
        .collect()
}

pub(super) fn signals(id: &str, v: &Value) -> Vec<Signal> {
    match id {
        "firewall_status" => det::FIREWALL_PROFILES
            .iter()
            .map(|name| {
                Signal::flag(
                    name,
                    det::firewall_profile(&v["profiles"], name),
                    "Enabled",
                    "Disabled",
                )
            })
            .collect(),
        "services" => service_signals(v),
        "windows_update_events" => update_signals(v),
        "defender_health" => protection(v),
        "network_path" => connection(v),
        "defender_status" => v
            .as_array()
            .into_iter()
            .flatten()
            .take(16)
            .enumerate()
            .map(|(i, row)| {
                let known = det::json_u64(&row["productState"]).map(|n| ((n >> 8) & 16) != 0);
                let key = row["instanceGuid"]
                    .as_str()
                    .and_then(|v| super::inspect::opaque_id(&[v]));
                Signal::flag(&format!("Antivirus provider {}", i + 1), known, "On", "Off")
                    .subject(key)
            })
            .collect(),
        "device_errors" => v
            .as_array()
            .into_iter()
            .flatten()
            .take(256)
            .enumerate()
            .map(|(i, row)| {
                let code = det::json_u64(&row["ConfigManagerErrorCode"]);
                let state = match code {
                    Some(0) => Status::Positive,
                    Some(22) => Status::Inactive,
                    Some(_) => Status::Negative,
                    None => Status::Unknown,
                };
                Signal::new(
                    &format!("Device {}", i + 1),
                    code.map_or_else(|| "Unknown".into(), |n| format!("Code {n}")),
                    state,
                )
                .subject(
                    row["DeviceID"]
                        .as_str()
                        .and_then(|s| super::inspect::opaque_id(&[s])),
                )
            })
            .collect(),
        "disk_fragmentation" => drive_signals(v),
        "pending_reboot" => vec![Signal::flag(
            "Restart markers",
            v["restart_required"].as_bool().map(|b| !b),
            "Clear",
            "Pending",
        )],
        "windows_update" => det::pending_update_count(v)
            .map(|n| {
                Signal::new(
                    "Pending updates",
                    n.to_string(),
                    if n == 0 {
                        Status::Positive
                    } else {
                        Status::Negative
                    },
                )
            })
            .into_iter()
            .collect(),
        _ => vec![],
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pair {
    pub before: Signal,
    pub after: Option<Signal>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Verification {
    Profiles,
    Core,
    UpdateService,
    Installation,
    Devices,
    Address,
    Lookup,
    Definitions,
    Scan,
    RealTime,
    Provider,
    Reported,
    Drives,
    Manual,
}

/// Retain the very first attempt separately once there is a later check.
/// Capped by the original set of at most sixteen observations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirstCheck {
    pub at: Timestamp,
    pub observed: Vec<Option<Signal>>,
}

/// Both observations use the same closed identity. A missing target
/// withholds a clearance, even when a global count now looks reassuring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub source: String,
    pub at: Timestamp,
    pub checked: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<FirstCheck>,
    pub rows: Vec<Pair>,
    policy: Verification,
    complete: bool,
    verified: bool,
}
impl Evidence {
    #[must_use]
    pub fn before(case: &Case, issue: &str, action: &str) -> Option<Self> {
        let (source, policy) = match issue {
            "firewall_disabled" => ("firewall_status", Verification::Profiles),
            "stopped_services" => ("services", Verification::Core),
            "windows_update_service_disabled" => ("services", Verification::UpdateService),
            "windows_update_failing" => ("windows_update_events", Verification::Installation),
            "device_manager_errors" => ("device_errors", Verification::Devices),
            "gateway_unreachable" | "no_internet" => ("network_path", Verification::Address),
            "dns_resolution_failing" => ("network_path", Verification::Lookup),
            "defender_definitions_stale" => ("defender_health", Verification::Definitions),
            "defender_quick_scan_overdue" => ("defender_health", Verification::Scan),
            "realtime_protection_off" => ("defender_health", Verification::RealTime),
            "defender_disabled" => ("defender_status", Verification::Provider),
            "pending_reboot" => ("pending_reboot", Verification::Reported),
            "pending_windows_updates" => ("windows_update", Verification::Reported),
            "disk_fragmentation" => ("disk_fragmentation", Verification::Drives),
            "bsod_recent"
                if matches!(
                    action,
                    "open_memory_diagnostic"
                        | "schedule_memory_diagnostic"
                        | "sfc_scannow"
                        | "open_device_manager"
                ) =>
            {
                ("minidump", Verification::Manual)
            }
            _ => return None,
        };
        let fact = case
            .insights
            .measurements
            .facts
            .get(source)
            .filter(|t| !t.historical);
        let candidates = fact
            .into_iter()
            .flat_map(|x| x.signals.iter())
            .filter(|signal| match policy {
                Verification::Core
                | Verification::Installation
                | Verification::Devices
                | Verification::Provider
                | Verification::Drives => signal.status == Status::Negative,
                Verification::UpdateService => signal.name == "wuauserv",
                Verification::Manual => false,
                _ => true,
            })
            .take(17)
            .collect::<Vec<_>>();
        let complete = candidates.len() <= 16
            && fact.is_some_and(|f| !f.dataset.partial && !f.dataset.clipped);
        let rows = candidates
            .into_iter()
            .take(16)
            .map(|v| Pair {
                before: v.clone(),
                after: None,
            })
            .collect();
        Some(Self {
            source: source.into(),
            policy,
            complete,
            at: fact.map_or(case.at, |f| f.at),
            checked: None,
            first: None,
            rows,
            verified: false,
        })
    }

    #[must_use]
    pub fn verified(&self) -> bool {
        self.verified
    }
    #[must_use]
    pub const fn can_verify(&self) -> bool {
        !matches!(self.policy, Verification::Manual)
    }

    pub(super) fn check(
        &mut self,
        now: &super::readings::Measurements,
        scope: &Coverage,
        at: Timestamp,
    ) {
        let collected = scope.collected.contains(&self.source);
        if !collected
            && !scope
                .retryable()
                .chain(&scope.skipped)
                .any(|k| k == &self.source)
        {
            return;
        }
        if self.first.is_none()
            && let Some(first) = self.checked
        {
            self.first = Some(FirstCheck {
                at: first,
                observed: self.rows.iter().map(|p| p.after.clone()).collect(),
            });
        }
        let fresh = now
            .facts
            .get(&self.source)
            .filter(|f| collected && !f.historical && f.at == at);
        let signals = fresh.map_or(&[][..], |t| t.signals.as_ref());
        for row in &mut self.rows {
            let mut candidates = signals.iter().filter(|later| row.before.settled_by(later));
            let candidate = candidates.next();
            row.after = if self.policy == Verification::Installation {
                // The source is ordered by actual event time. A same-second
                // success and failure cannot prove which one came last.
                candidate.cloned()
            } else if candidates.next().is_none() {
                candidate.cloned()
            } else {
                None
            };
        }
        self.checked = Some(at);
        self.verified = self.complete
            && fresh.is_some_and(|t| !t.dataset.partial && !t.dataset.clipped)
            && self.matching();
    }

    fn matching(&self) -> bool {
        use Status::{Inactive, Manual, Positive};
        if self.rows.is_empty() {
            return false;
        }
        let after = |name: &str| {
            self.rows
                .iter()
                .find(|p| p.before.name == name)
                .and_then(|p| p.after.as_ref())
                .map(|s| s.status)
        };
        match self.policy {
            Verification::Manual => false,
            Verification::Address => {
                after("Interface") == Some(Positive)
                    && self
                        .rows
                        .iter()
                        .filter(|p| p.before.name.starts_with("TCP target"))
                        .any(|p| p.after.as_ref().is_some_and(|s| s.status == Positive))
            }
            Verification::Lookup => after("DNS lookup") == Some(Positive),
            Verification::Definitions => after("Definition age") == Some(Positive),
            Verification::Scan => {
                after("Quick scan") == Some(Positive) || after("Full scan") == Some(Positive)
            }
            Verification::RealTime => after("Real-time protection") == Some(Positive),
            Verification::Provider => self
                .rows
                .iter()
                .all(|p| p.after.as_ref().is_some_and(|s| s.status == Positive)),
            Verification::UpdateService => {
                matches!(after("wuauserv"), Some(Positive | Manual | Inactive))
            }
            Verification::Core => self.rows.iter().all(|p| {
                p.after
                    .as_ref()
                    .is_some_and(|s| matches!(s.status, Positive | Manual))
            }),
            Verification::Installation => self.rows.iter().all(|p| {
                p.after.as_ref().is_some_and(|a| {
                    a.status == Positive && p.before.when.zip(a.when).is_some_and(|(t, u)| u > t)
                })
            }),
            Verification::Devices
            | Verification::Reported
            | Verification::Profiles
            | Verification::Drives => self
                .rows
                .iter()
                .all(|p| p.after.as_ref().is_some_and(|a| a.status == Positive)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        TaskResult,
        guidance::{Attempt, Insights, Outcome, receipts::Execution},
        issue_catalog::test_support::ctx,
    };
    use serde_json::json;
    use std::collections::HashMap;

    fn data(id: &str, v: &Value, at: i64) -> Case {
        let map = HashMap::from([(
            id.to_owned(),
            TaskResult {
                success: true,
                output: v.to_string(),
                error: None,
                duration_ms: 10,
            },
        )]);
        let context = ctx(&map);
        let issues = crate::detect_all_with(&context, &|_| None);
        Case::new(
            "local-only".into(),
            Timestamp::from_secs(at),
            None,
            &issues,
            Insights::collect(&context),
        )
    }
    fn inspect(id: &str, source: &str, before: &Value, after: &Value) -> Evidence {
        let old = data(source, before, 51);
        let new = data(source, after, 52);
        let mut status = Evidence::before(&old, id, "").unwrap();
        status.check(
            &new.insights.measurements,
            &Coverage {
                collected: vec![source.into()],
                ..Coverage::default()
            },
            new.at,
        );
        status
    }
    #[test]
    fn all_catalog_actions_have_a_specific_follow_up_without_an_implicit_approval() {
        let catalog = crate::remediation_catalog();
        assert_eq!(catalog.len(), 29);
        for action in catalog {
            let report = plan(action.id).expect(action.id);
            assert!(!report.section.is_empty() && report.next.len() > 35);
        }
        assert!(plan("untrusted_unknown_action").is_none());
    }
    #[test]
    fn a_new_success_must_match_the_original_package_and_be_later() {
        let prior = json!({"incomplete":false,"failures":[{"update_guid":"AAA","error_code":"0x80070422","time_secs":25}],"successes":[]});
        for (key, at, expected) in [
            ("BBB", 36, false),
            ("AAA", 25, false),
            ("AAA", 23, false),
            ("aaa", 39, true),
        ] {
            let later = json!({"incomplete":false,"failures":[],"successes":[{"update_guid":key,"time_secs":at}]});
            let proof = inspect(
                "windows_update_failing",
                "windows_update_events",
                &prior,
                &later,
            );
            assert_eq!(proof.verified(), expected);
            assert_eq!(proof.rows[0].before.value, "Failed · 0x80070422");
        }
    }
    #[test]
    fn a_failure_that_names_no_package_is_settled_like_the_finding() {
        let check = |failure: Value, success: Value| {
            inspect(
                "windows_update_failing",
                "windows_update_events",
                &json!({"incomplete":false,"failures":[failure],"successes":[]}),
                &json!({"incomplete":false,"failures":[],"successes":[success]}),
            )
            .verified()
        };
        // Event 25, "failed to check for updates": any later install.
        let nameless =
            json!({"update_guid":"","update_title":"","error_code":"0x80072ee2","time_secs":25});
        let other = json!({"update_guid":"B","update_title":"KB2","time_secs":36});
        assert!(check(nameless.clone(), other.clone()));
        assert!(!check(
            nameless,
            json!({"update_guid":"B","update_title":"KB2","time_secs":24})
        ));
        // Only a title: that title, not just any install.
        let titled = json!({"update_title":"KB1","error_code":"0x80070422","time_secs":25});
        assert!(!check(titled.clone(), other));
        assert!(check(
            titled,
            json!({"update_guid":"A","update_title":"KB1","time_secs":36})
        ));
    }
    #[test]
    fn a_changed_interface_breaks_the_path_but_a_separate_dns_lookup_stands_alone() {
        let previous = json!({"InterfaceRef":"previous","probes":{"gateway":"192.0.2.2","gateway_ping":"failed","dns":"failed","tcp":[["192.0.2.3","failed"]]}});
        let mut new = json!({"InterfaceRef":"current","probes":{"gateway":"192.0.2.2","gateway_ping":"ok","dns":"ok","tcp":[["192.0.2.3","ok"]]}});
        let gate = inspect("no_internet", "network_path", &previous, &new);
        assert!(!gate.verified());
        assert!(!serde_json::to_string(&gate).unwrap().contains("192.0.2"));
        assert!(inspect("dns_resolution_failing", "network_path", &previous, &new).verified());
        new["InterfaceRef"] = json!("previous");
        assert!(inspect("no_internet", "network_path", &previous, &new).verified());
        new["probes"]["dns"] = json!("skipped");
        assert!(!inspect("dns_resolution_failing", "network_path", &previous, &new).verified());
    }
    #[test]
    fn require_the_same_device_and_volume_and_do_not_persist_private_identifiers() {
        let observed =
            json!([{"DeviceID":"PRIVATE-SOURCE","Name":"Repeated","ConfigManagerErrorCode":31}]);
        for newer in [
            json!([]),
            json!([{"DeviceID":"unrelated","Name":"Repeated","ConfigManagerErrorCode":0}]),
        ] {
            let evidence = inspect("device_manager_errors", "device_errors", &observed, &newer);
            assert!(!evidence.verified());
            assert!(
                !serde_json::to_string(&evidence)
                    .unwrap()
                    .contains("PRIVATE-SOURCE")
            );
        }
        let identity = super::super::inspect::opaque_id(&["same"]).unwrap();
        for (key, ok) in [
            ("malformed".into(), false),
            (super::super::inspect::opaque_id(&["other"]).unwrap(), false),
            (identity.clone(), true),
        ] {
            let proof = inspect(
                "disk_fragmentation",
                "disk_fragmentation",
                &json!([{"drive":"C:","VolumeRef":identity,"fragmentation_percent":31}]),
                &json!([{"drive":"C:","VolumeRef":key,"fragmentation_percent":3}]),
            );
            assert_eq!(proof.verified(), ok);
        }
    }
    #[test]
    fn firewall_count_alone_cannot_clear_the_wrong_profile() {
        let before = json!({"profiles":[{"Name":"Domain","Enabled":1},{"Name":"Public","Enabled":0},{"Name":"Private","Enabled":1}]});
        let partial =
            json!({"profiles":[{"Name":"Domain","Enabled":1},{"Name":"Private","Enabled":1}]});
        assert!(!inspect("firewall_disabled", "firewall_status", &before, &partial).verified());
        let mut complete = before.clone();
        complete["profiles"][1]["Enabled"] = json!(1);
        assert!(inspect("firewall_disabled", "firewall_status", &before, &complete).verified());
    }
    #[test]
    fn the_receipt_and_the_verification_event_require_the_original_service_to_run() {
        let services = |mode: &str, state: &str| {
            json!(
                det::CORE_SERVICES
                    .iter()
                    .map(|name| {
                        let (m, s) = if *name == "BITS" {
                            (mode, state)
                        } else {
                            ("Auto", "Running")
                        };
                        json!({"Name":name,"StartMode":m,"State":s})
                    })
                    .collect::<Vec<_>>()
            )
        };
        let old = data("services", &services("Auto", "Stopped"), 100);
        let mut case = old.clone();
        case.record_execution(
            Attempt {
                at: old.at,
                issue_id: Some("stopped_services".into()),
                action_id: "start_critical_services".into(),
                outcome: Outcome::AwaitingRecheck,
                boot: None,
                boot_started: None,
            },
            "run",
            Execution::Completed,
            &old,
        );
        for (at, state, ok) in [(122, "Stopped", false), (123, "Running", true)] {
            let records = HashMap::from([(
                "services".to_owned(),
                TaskResult {
                    success: true,
                    output: services("Manual", state).to_string(),
                    duration_ms: 10,
                    error: None,
                },
            )]);
            let context = ctx(&records);
            case.recheck(
                Timestamp::from_secs(at),
                &crate::detect_all_with(&context, &|_| None),
                Insights::collect(&context),
                Coverage {
                    collected: vec!["services".into()],
                    ..Coverage::default()
                },
            );
            case.reconcile(&["services".into()]);
            assert_eq!(case.unverified_target("run", "stopped_services"), !ok);
            assert_eq!(case.measured_outcome(0) == Some(Outcome::Cleared), ok);
        }
        let saved: Case = serde_json::from_slice(&serde_json::to_vec(&case).unwrap()).unwrap();
        let original = saved
            .receipt(0)
            .unwrap()
            .evidence
            .as_ref()
            .unwrap()
            .first
            .as_ref()
            .unwrap();
        assert_eq!(original.at, Timestamp::from_secs(122));
        assert_eq!(
            original.observed[0].as_ref().unwrap().value,
            "Manual · Stopped"
        );
        let row = &saved.receipt(0).unwrap().evidence.as_ref().unwrap().rows[0];
        assert_eq!(row.before.name, "BITS");
        assert_eq!(row.after.as_ref().unwrap().value, "Manual · Running");
    }
}
