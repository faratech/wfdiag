//! Small independent status readings for the protection and connectivity
//! views. None of these is a verdict about the entire PC.
use super::{Area, Datum, State, Timestamp, Value, det, json_u64, list};
use crate::guidance::Case;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    pub source: &'static str,
    pub at: Option<Timestamp>,
    pub item: Datum,
}

fn defender(data: &Value) -> Vec<Datum> {
    let d = &data["defender"];
    let active = det::defender_is_active(d);
    let mut real_time = Datum::flag(
        "Real-time protection",
        d["RealTimeProtectionEnabled"].as_bool(),
        "Enabled",
        "Off",
    );
    if !active && real_time.state != State::Unavailable {
        real_time.state = State::Neutral;
    }
    let mut out = vec![real_time];
    for (label, age, limit) in [
        (
            "Signature age",
            det::definition_age(d),
            det::SIGNATURE_AGE_DAYS,
        ),
        ("Last scan", det::last_defender_scan(d), det::SCAN_AGE_DAYS),
    ] {
        let mut row = match age {
            Some(det::DefenderAge::Days(n)) => {
                let unit = if n == 1 { "day" } else { "days" };
                let mut item = Datum::text(label, format!("{n} {unit}"));
                if active {
                    item.value = format!("{n} {unit} · guide {limit} days");
                    if n > limit {
                        item.state = State::Attention;
                    }
                    item = item.proportion(n.min(limit), limit);
                }
                item
            }
            Some(det::DefenderAge::Unrecorded) => Datum::text(label, "No date recorded"),
            None => Datum::text(label, "Unverified"),
        };
        if !matches!(age, Some(det::DefenderAge::Days(_))) {
            row.state = State::Unavailable;
        }
        out.push(row);
    }
    out
}

pub(super) fn extract(id: &str, data: &Value) -> Vec<Datum> {
    match id {
        "network_adapter" => {
            let rows = list(data);
            let connections = rows
                .iter()
                .filter_map(|v| json_u64(&v["NetConnectionStatus"]).filter(|n| *n <= 12));
            let known = connections.clone().count();
            let connected = connections.filter(|n| *n == 2).count();
            let seen = (known == rows.len() || connected > 0).then_some(connected > 0);
            let mut item = Datum::flag("Adapters", seen, "Connected", "None connected");
            if known > 0 {
                item.value = format!("{connected} connected · {known} measured");
                item = item.proportion(connected as u64, known as u64);
            } else if rows.is_empty() {
                item.value = "No IP-enabled adapters".into();
            }
            vec![item]
        }
        "network_path" => {
            let p = &data["probes"];
            let answered = |v: &Value| match v.as_str() {
                Some("ok") => Some(true),
                Some("failed") => Some(false),
                _ => None,
            };
            let tcp = list(&p["tcp"]);
            let yes = tcp.iter().filter(|v| answered(&v[1]) == Some(true)).count();
            let no = tcp
                .iter()
                .filter(|v| answered(&v[1]) == Some(false))
                .count();
            let external = if yes > 0 {
                Some(true)
            } else if no != 0 && no == tcp.len() {
                Some(false)
            } else {
                None
            };
            let mut web = Datum::flag("External TCP", external, "Answered", "No answer");
            if yes + no > 0 {
                web.value = format!("{yes} of {} answered", yes + no);
                web = web.proportion(yes as u64, (yes + no) as u64);
            }
            let gateway = answered(&p["gateway_ping"]).filter(|_| {
                p["ipv6_only"] != true && p["gateway"].as_str().is_some_and(|g| !g.is_empty())
            });
            vec![
                Datum::flag("Gateway ping", gateway, "Answered", "No answer"),
                web,
                Datum::flag("DNS lookup", answered(&p["dns"]), "Resolved", "Failed"),
            ]
        }
        "firewall_status" => det::FIREWALL_PROFILES
            .into_iter()
            .map(|name| {
                Datum::flag(
                    name,
                    det::firewall_profile(&data["profiles"], name),
                    "Enabled",
                    "Disabled",
                )
            })
            .collect(),
        "defender_health" => defender(data),
        _ => vec![],
    }
}

impl Case {
    /// Ordered independent observations, available even if only local
    /// adapter evidence was authorized. Never infer a missing stage.
    #[must_use]
    pub fn stages(&self, area: Area) -> Vec<Stage> {
        let sources: &[(&'static str, &[&str])] = match area {
            Area::Network => &[
                ("network_adapter", &["Adapters"]),
                (
                    "network_path",
                    &["Gateway ping", "External TCP", "DNS lookup"],
                ),
            ],
            Area::Security => &[
                ("firewall_status", &det::FIREWALL_PROFILES),
                (
                    "defender_health",
                    &["Real-time protection", "Signature age", "Last scan"],
                ),
            ],
            _ => return Vec::new(),
        };
        let mut result = Vec::new();
        for &(source, labels) in sources {
            let facts = self
                .insights
                .measurements
                .facts
                .get(source)
                .filter(|f| !f.historical);
            for (i, &label) in labels.iter().enumerate() {
                let reading = facts.and_then(|f| f.stages.get(i));
                result.push(Stage {
                    source,
                    at: reading.and_then(|_| facts.map(|f| f.at)),
                    item: reading
                        .cloned()
                        .unwrap_or_else(|| Datum::flag(label, None, "", "")),
                });
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn observed_local_connectivity_cannot_verify_an_unmeasured_internet_path() {
        let local = extract("network_adapter", &json!([{"NetConnectionStatus":2}]));
        assert_eq!(local[0].state, State::Confirmed);
        let probes = extract(
            "network_path",
            &json!({"probes":{"gateway_ping":"ok","tcp":[],"dns":"skipped"}}),
        );
        assert!(probes.iter().all(|r| r.state == State::Unavailable));
        let ipv6 = extract(
            "network_path",
            &json!({"probes":{"gateway_ping":"ok","ipv6_only":true,"tcp":[["target","ok"],["other","skipped"]],"dns":"failed"}}),
        );
        assert_eq!(
            ipv6.iter().map(|v| v.state).collect::<Vec<_>>(),
            [State::Unavailable, State::Confirmed, State::Attention]
        );
    }

    #[test]
    fn passive_and_unrecorded_defender_ages_never_claim_a_missing_protection() {
        let mut d = json!({"defender":{"AMRunningMode":"Passive","AntivirusSignatureAge":23,"QuickScanAge":65535,"FullScanAge":65535}});
        let passive = extract("defender_health", &d);
        assert_eq!(passive[1].state, State::Neutral);
        assert_eq!(passive[1].percent(), None);
        assert_eq!(passive[2].state, State::Unavailable);
        d["defender"]["AMRunningMode"] = json!("Normal");
        assert_eq!(extract("defender_health", &d)[1].state, State::Attention);
        d["defender"]["AntivirusSignatureAge"] = json!(det::SIGNATURE_AGE_DAYS);
        assert_eq!(extract("defender_health", &d)[1].state, State::Neutral);
    }
}
