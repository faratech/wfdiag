//! Network path test: is the router reachable, does the internet answer,
//! does DNS resolve? The Windows collector runs three small probes; the
//! verdict is decided here, portably, from their outcomes.
//!
//! Opt-in only (one test or `AppSettings::network_tests_enabled`): this is the one task
//! that sends anything off the machine, and every target is a compile-time
//! constant listed in the Settings toggle's description.

use serde::Serialize;
use std::time::Duration;

/// The name Windows' own connectivity check (NCSI) resolves, so this adds no
/// new third-party endpoint.
pub const DNS_PROBE_HOST: &str = "www.msftconnecttest.com";
/// Public resolvers that answer TCP 443 from anywhere; two, so one being
/// filtered is not read as "no internet".
pub const TCP_PROBE_TARGETS: [(&str, u16); 2] = [("1.1.1.1", 443), ("8.8.8.8", 443)];
/// Two ICMP echoes to the default gateway, 1 s each.
pub const GATEWAY_PING_ATTEMPTS: u32 = 2;
pub const GATEWAY_PING_TIMEOUT: Duration = Duration::from_secs(1);
pub const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
pub const DNS_TIMEOUT: Duration = Duration::from_secs(3);
/// The whole task must finish inside this.
pub const TASK_BUDGET: Duration = Duration::from_secs(6);

/// Checked immediately before each individual outbound operation in a
/// scoped recording. Cancelling a future cannot interrupt a blocking WMI call.
pub type ProbePermit = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

#[cfg(any(windows, test))]
pub(crate) enum AdapterFields {
    Inventory,
    Recording,
}

#[cfg(any(windows, test))]
impl AdapterFields {
    pub(crate) fn collect<E>(
        self,
        mut query: impl FnMut(
            &str,
        )
            -> Result<Vec<std::collections::HashMap<String, serde_json::Value>>, E>,
    ) -> Result<serde_json::Value, E> {
        use serde_json::Value;
        let (config, adapter) = match self {
            Self::Inventory => (
                "SELECT * FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled=TRUE",
                "SELECT * FROM Win32_NetworkAdapter",
            ),
            Self::Recording => (
                "SELECT Index, IPEnabled, DefaultIPGateway FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled=TRUE",
                "SELECT Index, NetConnectionStatus FROM Win32_NetworkAdapter",
            ),
        };
        let configurations = query(config)?;
        // Index is shared by both WMI classes. Keep the configuration but
        // leave its hardware fields unknown when either side is ambiguous.
        let mut counts = std::collections::HashMap::new();
        for row in &configurations {
            if let Some(index) = row.get("Index").and_then(Value::as_u64) {
                *counts.entry(index).or_insert(0_usize) += 1;
            }
        }
        let mut links = std::collections::HashMap::new();
        for row in query(adapter)? {
            if let Some(index) = row.get("Index").and_then(Value::as_u64)
                && counts.get(&index) == Some(&1)
            {
                links
                    .entry(index)
                    .and_modify(|item| *item = None)
                    .or_insert(Some(row));
            }
        }
        let rows = configurations
            .into_iter()
            .map(|mut row| {
                if let Some(link) = row
                    .get("Index")
                    .and_then(Value::as_u64)
                    .and_then(|i| links.remove(&i).flatten())
                    && row
                        .get("SettingID")
                        .and_then(Value::as_str)
                        .zip(link.get("GUID").and_then(Value::as_str))
                        .is_none_or(|(id, guid)| id.eq_ignore_ascii_case(guid))
                {
                    for (key, value) in link {
                        row.entry(key).or_insert(value);
                    }
                }
                if matches!(self, Self::Recording) {
                    row.retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "Index" | "IPEnabled" | "DefaultIPGateway" | "NetConnectionStatus"
                        )
                    });
                }
                Value::Object(row.into_iter().collect())
            })
            .collect();
        Ok(Value::Array(rows))
    }
}

/// The exact operations for a single run, including every possible destination.
#[must_use]
pub fn destinations() -> String {
    let targets = TCP_PROBE_TARGETS
        .map(|(ip, port)| format!("{ip}:{port}"))
        .join(" and ");
    format!(
        "Up to {GATEWAY_PING_ATTEMPTS} pings to the IPv4 default gateway, TCP connections to {targets}, and a DNS lookup for {DNS_PROBE_HOST}."
    )
}

/// The outcome of one probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeOutcome {
    Ok,
    Failed,
    /// Could not even be attempted (no gateway, no adapter, timeout setup).
    Skipped,
}

impl ProbeOutcome {
    #[must_use]
    pub const fn from_result(ok: bool) -> Self {
        if ok { Self::Ok } else { Self::Failed }
    }
}

/// What the Windows collector observed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Probes {
    /// The IPv4 default gateway of an adapter that is up, when one exists.
    pub gateway: Option<String>,
    pub gateway_ping: ProbeOutcome,
    /// TCP 443 to each of `TCP_PROBE_TARGETS`, in order.
    pub tcp: Vec<(String, ProbeOutcome)>,
    /// Resolving `DNS_PROBE_HOST`.
    pub dns: ProbeOutcome,
    /// True when only IPv6 gateways were found; the verdict stays unknown.
    pub ipv6_only: bool,
}

/// The decision, in the words the issue rules use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Everything answered (or only ICMP was dropped, which routers do).
    Clear,
    /// No adapter is up with an IPv4 gateway.
    NoInternet,
    /// The router did not answer and nothing beyond it did either.
    GatewayUnreachable,
    /// The router answers but nothing beyond it does (WAN down).
    WanDown,
    /// The internet answers but names do not resolve.
    DnsResolutionFailing,
    /// IPv6-only or every probe skipped: not enough evidence to decide.
    Unknown,
}

impl Verdict {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Clear => "Connected",
            Self::NoInternet => "No network connection",
            Self::GatewayUnreachable => "Router not reachable",
            Self::WanDown => "Router reachable, internet not",
            Self::DnsResolutionFailing => "Internet reachable, DNS failing",
            Self::Unknown => "Could not decide",
        }
    }
}

/// The task's output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkPathReport {
    pub verdict: Verdict,
    pub verdict_label: &'static str,
    pub probes: Probes,
    pub dns_probe_host: &'static str,
    pub tcp_probe_targets: Vec<String>,
}

/// Decide from the probe outcomes.
///
/// | gateway | any TCP 443 | DNS | verdict |
/// | --- | --- | --- | --- |
/// | none (IPv4) | — | — | `NoInternet` (or `Unknown` when IPv6-only) |
/// | failed | failed | — | `GatewayUnreachable` |
/// | ok | failed | — | `WanDown` |
/// | any | ok | failed | `DnsResolutionFailing` |
/// | failed | ok | ok | `Clear` (routers that drop ICMP are not a fault) |
#[must_use]
pub fn assess(probes: Probes) -> NetworkPathReport {
    let internet = probes
        .tcp
        .iter()
        .any(|(_, outcome)| *outcome == ProbeOutcome::Ok);
    let tcp_attempted = probes
        .tcp
        .iter()
        .any(|(_, outcome)| *outcome != ProbeOutcome::Skipped);
    let verdict = if probes.gateway.is_none() {
        if probes.ipv6_only || internet {
            Verdict::Unknown
        } else {
            Verdict::NoInternet
        }
    } else if internet {
        match probes.dns {
            ProbeOutcome::Failed => Verdict::DnsResolutionFailing,
            ProbeOutcome::Ok | ProbeOutcome::Skipped => Verdict::Clear,
        }
    } else if !tcp_attempted {
        Verdict::Unknown
    } else if probes.gateway_ping == ProbeOutcome::Ok {
        Verdict::WanDown
    } else {
        Verdict::GatewayUnreachable
    };
    NetworkPathReport {
        verdict,
        verdict_label: verdict.label(),
        probes,
        dns_probe_host: DNS_PROBE_HOST,
        tcp_probe_targets: TCP_PROBE_TARGETS
            .iter()
            .map(|(host, port)| format!("{host}:{port}"))
            .collect(),
    }
}

/// The first IPv4 gateway remains the existing ping target. Name a route
/// only when a single adapter supplies that evidence. A gateway IP reused
/// by two different interfaces cannot prove a network repair.
#[cfg(any(windows, test))]
pub(crate) fn observed_gateway(
    rows: &[std::collections::HashMap<String, serde_json::Value>],
) -> (Option<String>, bool, Option<String>) {
    use serde_json::Value;
    let mut first = None;
    let mut interfaces = Vec::new();
    let mut saw_v6 = false;
    for row in rows {
        let Some(gateways) = row.get("DefaultIPGateway") else {
            continue;
        };
        let records = gateways
            .as_array()
            .map_or_else(|| std::slice::from_ref(gateways), Vec::as_slice);
        let mut v4 = false;
        for addr in records.iter().filter_map(Value::as_str).map(str::trim) {
            if addr.parse::<std::net::Ipv4Addr>().is_ok() {
                first.get_or_insert_with(|| addr.to_string());
                v4 = true;
            } else if addr.contains(':') {
                saw_v6 = true;
            }
        }
        if v4 {
            interfaces.push(row.get("SettingID").and_then(Value::as_str));
        }
    }
    let subject = match interfaces.as_slice() {
        [Some(v)] => wfdiag_native_issues::guidance::inspect::opaque_id(&[v]),
        _ => None,
    };
    (first, saw_v6, subject)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duplicate_or_reassigned_index_cannot_supply_another_link_status() {
        let rows = AdapterFields::Inventory.collect(|query| {
            let records = if query.contains("AdapterConfiguration") {
                r#"[{"Index":1},{"Index":2},{"Index":2},{"Index":3,"SettingID":"old"},{"Index":4,"SettingID":"match"}]"#
            } else {
                r#"[{"Index":4,"GUID":"MATCH","NetConnectionStatus":2},{"Index":1,"NetConnectionStatus":2},{"Index":1,"NetConnectionStatus":0},{"Index":2,"NetConnectionStatus":7},{"Index":3,"GUID":"new","NetConnectionStatus":2}]"#
            };
            serde_json::from_str(records)
        }).unwrap();
        for row in &rows.as_array().unwrap()[..4] {
            assert!(row.get("NetConnectionStatus").is_none());
        }
        assert_eq!(rows[4]["NetConnectionStatus"], 2);
    }

    #[test]
    fn a_local_recording_queries_only_link_fields_and_joins_by_index() {
        use serde_json::json;
        for fields in [AdapterFields::Recording, AdapterFields::Inventory] {
            let recording = matches!(fields, AdapterFields::Recording);
            let rows = fields.collect(|query| {
                assert_eq!(query.contains('*'), !recording);
                let input = if query.contains("AdapterConfiguration") {
                    assert!(query.ends_with("WHERE IPEnabled=TRUE"));
                    json!([{"Index":2,"IPEnabled":true,"DefaultIPGateway":null,"Name":"omit"},{"Index":3,"IPEnabled":true}])
                } else {
                    json!([{"Index":1,"NetConnectionStatus":0},{"Index":2,"NetConnectionStatus":2,"MACAddress":"omit"}])
                };
                serde_json::from_value(input)
            }).unwrap();
            assert_eq!(rows[0]["NetConnectionStatus"], 2);
            assert_eq!(rows[0].get("Name").is_none(), recording);
            assert_eq!(rows[0].get("MACAddress").is_none(), recording);
            assert!(rows[1].get("NetConnectionStatus").is_none());
        }
    }

    fn probes(
        gateway: Option<&str>,
        gateway_ping: ProbeOutcome,
        tcp: [ProbeOutcome; 2],
        dns: ProbeOutcome,
    ) -> Probes {
        Probes {
            gateway: gateway.map(str::to_string),
            gateway_ping,
            tcp: TCP_PROBE_TARGETS
                .iter()
                .zip(tcp)
                .map(|((host, _), outcome)| (host.to_string(), outcome))
                .collect(),
            dns,
            ipv6_only: false,
        }
    }

    use ProbeOutcome::{Failed, Ok, Skipped};

    #[test]
    fn decision_table() {
        let gateway = Some("192.168.1.1");
        assert_eq!(
            assess(probes(None, Skipped, [Skipped, Skipped], Skipped)).verdict,
            Verdict::NoInternet
        );
        assert_eq!(
            assess(probes(gateway, Failed, [Failed, Failed], Failed)).verdict,
            Verdict::GatewayUnreachable
        );
        assert_eq!(
            assess(probes(gateway, Ok, [Failed, Failed], Failed)).verdict,
            Verdict::WanDown
        );
        assert_eq!(
            assess(probes(gateway, Ok, [Ok, Failed], Failed)).verdict,
            Verdict::DnsResolutionFailing
        );
        assert_eq!(
            assess(probes(gateway, Failed, [Failed, Ok], Ok)).verdict,
            Verdict::Clear,
            "an ICMP-dropping router is not a fault"
        );
        assert_eq!(
            assess(probes(gateway, Ok, [Ok, Ok], Ok)).verdict,
            Verdict::Clear
        );
    }

    #[test]
    fn insufficient_evidence_stays_unknown() {
        let mut ipv6 = probes(None, Skipped, [Skipped, Skipped], Skipped);
        ipv6.ipv6_only = true;
        assert_eq!(assess(ipv6).verdict, Verdict::Unknown);
        assert_eq!(
            assess(probes(
                Some("10.0.0.1"),
                Skipped,
                [Skipped, Skipped],
                Skipped
            ))
            .verdict,
            Verdict::Unknown
        );
        // Internet without a detected gateway (VPN adapters): never "no internet".
        assert_eq!(
            assess(probes(None, Skipped, [Ok, Ok], Ok)).verdict,
            Verdict::Unknown
        );
    }

    #[test]
    fn report_names_every_target_it_contacted() {
        let report = assess(probes(Some("192.168.1.1"), Ok, [Ok, Ok], Ok));
        assert_eq!(report.dns_probe_host, "www.msftconnecttest.com");
        assert_eq!(report.tcp_probe_targets, ["1.1.1.1:443", "8.8.8.8:443"]);
        assert_eq!(report.verdict_label, "Connected");
        assert!(TASK_BUDGET >= GATEWAY_PING_TIMEOUT * GATEWAY_PING_ATTEMPTS + TCP_CONNECT_TIMEOUT);
    }
}

#[test]
fn a_shared_gateway_is_never_a_device_identity() {
    let adapter = |token: &str, ip: &str| {
        std::collections::HashMap::from([
            ("SettingID".into(), serde_json::json!(token)),
            ("DefaultIPGateway".into(), serde_json::json!([ip])),
        ])
    };
    let a = adapter("interface-a", "192.0.2.1");
    let b = adapter("interface-b", "192.0.2.1");
    let first = observed_gateway(std::slice::from_ref(&a));
    let next = observed_gateway(std::slice::from_ref(&b));
    assert_eq!(first.0, next.0);
    assert!(first.2.is_some() && first.2 != next.2);
    assert!(observed_gateway(&[a, b]).2.is_none());
    assert_eq!(
        observed_gateway(&[adapter("ignored", "2001:db8::1")]),
        (None, true, None)
    );
}
