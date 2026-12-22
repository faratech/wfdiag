//! The closed, numeric observations that can accompany a repair receipt.
//! No row name, query, URL or executable path is persisted with these pairs.
use super::{Value, det, json_u64};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Measure {
    FirewallProfiles,
    DefinitionDays,
    ScanDays,
    UpdateFailures { days: u64 },
    StartupEntries,
    ProblemDevices,
    RunningServices,
    TcpResponses { tested: u64 },
}

impl Measure {
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::FirewallProfiles => "Enabled Windows Firewall profiles".into(),
            Self::DefinitionDays => "Defender signature age".into(),
            Self::ScanDays => "Time since the last Defender scan".into(),
            Self::UpdateFailures { days } => {
                format!("Failed update attempts in the reported {days}-day window")
            }
            Self::StartupEntries => "Startup entries".into(),
            Self::ProblemDevices => "Reported problem devices".into(),
            Self::RunningServices => "Running services".into(),
            Self::TcpResponses { tested } => {
                format!("External TCP replies from {tested} tested targets")
            }
        }
    }
    #[must_use]
    pub fn display(self, n: u64) -> String {
        match self {
            Self::DefinitionDays | Self::ScanDays => {
                format!("{n} {}", if n == 1 { "day" } else { "days" })
            }
            Self::FirewallProfiles => format!("{n} / {}", det::FIREWALL_PROFILES.len()),
            Self::TcpResponses { tested } => format!("{n} / {tested}"),
            _ => n.to_string(),
        }
    }
    #[must_use]
    pub fn scale(self, before: u64, after: Option<u64>) -> u64 {
        match self {
            Self::FirewallProfiles => det::FIREWALL_PROFILES.len() as u64,
            Self::TcpResponses { tested } => tested,
            _ => before.max(after.unwrap_or(0)),
        }
    }
    pub(in crate::guidance) const fn source(self) -> &'static str {
        match self {
            Self::FirewallProfiles => "firewall_status",
            Self::DefinitionDays | Self::ScanDays => "defender_health",
            Self::UpdateFailures { .. } => "windows_update_events",
            Self::StartupEntries => "startup_command",
            Self::ProblemDevices => "device_errors",
            Self::RunningServices => "services",
            Self::TcpResponses { .. } => "network_path",
        }
    }
    pub(in crate::guidance) fn describes(self, issue: &str) -> bool {
        matches!(
            (self, issue),
            (Self::FirewallProfiles, "firewall_disabled")
                | (Self::DefinitionDays, "defender_definitions_stale")
                | (Self::ScanDays, "defender_quick_scan_overdue")
                | (Self::StartupEntries, "startup_bloat")
                | (Self::ProblemDevices, "device_manager_errors")
                | (Self::UpdateFailures { .. }, "windows_update_failing")
                | (Self::RunningServices, "stopped_services")
                | (
                    Self::TcpResponses { .. },
                    "no_internet" | "gateway_unreachable"
                )
        )
    }
}
pub(super) fn extract(id: &str, data: &Value) -> Vec<(Measure, u64)> {
    let mut metrics = Vec::new();
    match id {
        "firewall_status" => {
            if let Some(count) =
                det::FIREWALL_PROFILES
                    .into_iter()
                    .try_fold(0_u64, |count, name| {
                        Some(count + u64::from(det::firewall_profile(&data["profiles"], name)?))
                    })
            {
                metrics.push((Measure::FirewallProfiles, count));
            }
        }
        "defender_health" => {
            let d = &data["defender"];
            if det::defender_is_active(d) {
                for (kind, age) in [
                    (Measure::DefinitionDays, det::definition_age(d)),
                    (Measure::ScanDays, det::last_defender_scan(d)),
                ] {
                    if let Some(det::DefenderAge::Days(n)) = age {
                        metrics.push((kind, n));
                    }
                }
            }
        }
        "windows_update_events" if data["incomplete"] == false => {
            if let (Some(days), Some(count)) = (
                json_u64(&data["window_days"]).filter(|n| *n > 0),
                json_u64(&data["failure_count"]),
            ) {
                // A package postponed because its app was open did not fail.
                let postponed = data["failures"].as_array().map_or(0, |rows| {
                    rows.iter()
                        .filter(|row| crate::evidence::windows_update::postponed(row))
                        .count() as u64
                });
                let count = count.saturating_sub(postponed);
                metrics.push((Measure::UpdateFailures { days }, count));
            }
        }
        "services" => {
            if let Some(items) = data.as_array().filter(|items| !items.is_empty())
                && let Some(running) = items.iter().try_fold(0_u64, |total, v| {
                    Some(total + u64::from(v["State"].as_str()?.eq_ignore_ascii_case("running")))
                })
            {
                metrics.push((Measure::RunningServices, running));
            }
        }
        "device_errors" | "startup_command" => {
            if let Some(rows) = data.as_array().filter(|a| a.iter().all(Value::is_object)) {
                let reading = if id == "startup_command" {
                    let active = rows.iter().filter(|row| det::starts_at_sign_in(row));
                    (Measure::StartupEntries, active.count() as u64)
                } else {
                    (Measure::ProblemDevices, rows.len() as u64)
                };
                metrics.push(reading);
            }
        }
        "network_path" => {
            if let Some(items) = data["probes"]["tcp"].as_array().filter(|a| !a.is_empty())
                && let Some(replies) =
                    items
                        .iter()
                        .try_fold(0_u64, |n, item| match item[1].as_str()? {
                            "ok" => Some(n + 1),
                            "failed" => Some(n),
                            _ => None,
                        })
            {
                metrics.push((
                    Measure::TcpResponses {
                        tested: items.len() as u64,
                    },
                    replies,
                ));
            }
        }
        _ => {}
    }
    metrics
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_postponed_store_app_is_not_a_failed_update() {
        let value = json!({"window_days":30,"incomplete":false,"failure_count":2,"failures":[
            {"error_code":"0x80073d02","update_title":"9NBLGGH4NNS1-Microsoft.DesktopAppInstaller"},
            {"error_code":"0x80070002","update_title":"KB1"}
        ]});
        assert_eq!(
            extract("windows_update_events", &value),
            vec![(Measure::UpdateFailures { days: 30 }, 1)]
        );
    }
    #[test]
    fn unknown_inputs_and_partial_samples_cannot_become_reassuring_counts() {
        assert_eq!(
            extract(
                "network_path",
                &json!({"probes":{"tcp":[["target","skipped"]]}})
            ),
            vec![]
        );
        assert_eq!(
            extract(
                "defender_health",
                &json!({"defender":{"AMRunningMode":"Passive","AntivirusSignatureAge":8}})
            ),
            vec![]
        );
        assert_eq!(
            extract(
                "windows_update_events",
                &json!({"window_days":7,"failure_count":0,"incomplete":true})
            ),
            vec![]
        );
        assert_eq!(
            extract("services", &json!([{"State":"Running"},{}])),
            vec![]
        );
        assert_eq!(
            extract("startup_command", &json!([])),
            [(Measure::StartupEntries, 0)]
        );
        assert_eq!(
            extract("device_errors", &json!([{}])),
            [(Measure::ProblemDevices, 1)]
        );
        assert_eq!(
            extract(
                "defender_health",
                &json!({"defender":{"AMRunningMode":"Normal","AntivirusSignatureAge":0}})
            ),
            [(Measure::DefinitionDays, 0)]
        );
    }
}
