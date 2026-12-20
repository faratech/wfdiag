//! Network configuration is local evidence. This module has no probe handle.
//! Each firewall profile, provider, lookup and TCP response stands on its own.
use super::{
    Dataset, Datum, Item, MAX_ITEMS, Mark, State, Value, field, first, json_u64, key_fields,
    opaque_id, rows, version,
};
use crate::issue_detector::{self as detect, DefenderAge};

fn adapter(out: &mut Dataset, v: &Value) {
    let adapters = rows(v);
    if !v.is_array() {
        out.partial = true;
    }
    for row in adapters.iter().take(MAX_ITEMS) {
        let id = first(row, &["NetConnectionID", "Description", "Name"])
            .or_else(|| field(row, "Index").map(|i| format!("Interface {i}")))
            .unwrap_or_else(|| format!("Interface {}", out.items.len() + 1));
        let (status, state) = match json_u64(&row["NetConnectionStatus"]) {
            Some(2) => ("Link connected", State::Confirmed),
            Some(0 | 7) => ("Disconnected", State::Neutral),
            Some(1 | 9) => ("Connecting", State::Neutral),
            Some(_) => ("Link state reported", State::Neutral),
            None if row["IPEnabled"] == true => ("IP configured", State::Neutral),
            None => ("No link state", State::Unavailable),
        };
        let mut item = Item::new(
            id,
            status,
            first(row, &["AdapterType", "ServiceName"]).unwrap_or_else(|| "Interfaces".into()),
        )
        .state(state)
        .fields(
            row,
            &[
                ("Index", "Interface index"),
                ("NetConnectionStatus", "Link code"),
                ("Speed", "Link rate · bit/s"),
                ("DHCPEnabled", "DHCP"),
                ("DHCPLeaseObtained", "Lease obtained"),
                ("DHCPLeaseExpires", "Lease expires"),
            ],
            false,
        )
        .fields(
            row,
            &[
                ("IPAddress", "Addresses"),
                ("IPSubnet", "Subnets"),
                ("DefaultIPGateway", "Gateways"),
                ("DNSServerSearchOrder", "Name servers"),
                ("DHCPServer", "DHCP server"),
                ("DNSDomain", "DNS domain"),
                ("MACAddress", "Physical address"),
                ("SettingID", "Interface ID"),
            ],
            true,
        );
        if let Some(rate) = json_u64(&row["Speed"]).filter(|&n| n > 0) {
            item.mark = Mark::Rank(rate);
        }
        // A configuration change is disclosed as a change only. The two
        // local values stay behind the explicit reveal control.
        let evidence = [
            "NetConnectionStatus",
            "IPAddress",
            "DefaultIPGateway",
            "DNSServerSearchOrder",
            "DHCPLeaseExpires",
        ];
        let key = key_fields(row, &["SettingID"]).or_else(|| key_fields(row, &["GUID"]));
        let value = evidence
            .iter()
            .any(|k| !row[*k].is_null())
            .then(|| {
                let fields = evidence.map(|k| row[k].to_string());
                opaque_id(&fields.each_ref().map(String::as_str))
            })
            .flatten();
        out.push(item.identity(key, value));
    }
}
fn path(out: &mut Dataset, v: &Value) {
    let probes = &v["probes"];
    let mut step = |name: &str, kind: &str, answer: &Value, target: Option<String>| {
        let (status, state) = match answer.as_str() {
            Some("ok") => ("Answered", State::Confirmed),
            Some("failed") => ("No answer", State::Attention),
            Some("skipped") => ("Not tested", State::Unavailable),
            _ => ("Unavailable", State::Unavailable),
        };
        let mut item = Item::new(name, status, kind).state(state);
        // Windows can route TCP or DNS differently. Only the local gateway
        // is tied to the explicitly reported interface.
        if kind == "Local route" && target.is_some() {
            item = item.identity(super::unique_key(v, "InterfaceRef"), None);
        }
        if let Some(target) = target {
            item.add("Target", target, true);
        }
        out.push(item);
    };
    step(
        "Gateway ping",
        "Local route",
        &probes["gateway_ping"],
        field(probes, "gateway"),
    );
    for (i, probe) in rows(&probes["tcp"]).iter().take(32).enumerate() {
        step(
            &format!("TCP 443 · target {}", i + 1),
            "External",
            probe.get(1).unwrap_or(&Value::Null),
            probe.get(0).and_then(|v| super::stringify(v, 200)),
        );
    }
    step(
        "Name lookup",
        "DNS",
        &probes["dns"],
        field(v, "dns_probe_host"),
    );
    out.clipped |= rows(&probes["tcp"]).len() > 32;
}
fn mappings(out: &mut Dataset, v: &Value) {
    let entries = rows(&v["entries"]);
    out.partial |= !v["entries"].is_array();
    out.clipped |= entries.len() > MAX_ITEMS;
    let mut lines = v["content"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .enumerate()
        .flat_map(|(i, line)| {
            let mut parts = line
                .split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace();
            let addr = parts.next().unwrap_or_default();
            parts.map(move |host| (i + 1, addr, host))
        });
    for (i, row) in entries.iter().take(MAX_ITEMS).enumerate() {
        let (Some(host), Some(addr)) = (row["hostname"].as_str(), row["ip"].as_str()) else {
            out.partial = true;
            continue;
        };
        let pos = lines
            .next()
            .filter(|(_, a, h)| host == *h && addr == *a)
            .map(|(n, _, _)| n);
        let Some(label) = super::clean(host, 253) else {
            out.partial = true;
            continue;
        };
        let mut item = Item::new(
            label,
            pos.map_or_else(|| format!("Mapping {}", i + 1), |n| format!("Line {n}")),
            "Local mappings",
        )
        .fields(row, &[("ip", "Address")], true);
        item.match_name = opaque_id(&[host]);
        item.comparison = opaque_id(&[addr]);
        if item.match_name.is_none() || item.comparison.is_none() {
            out.partial = true;
        }
        out.push(item);
    }
}
fn protection(out: &mut Dataset, id: &str, v: &Value, summary: &[Datum]) {
    if id == "defender_status" {
        for r in rows(v).iter().take(MAX_ITEMS) {
            let Some(name) = field(r, "displayName") else {
                out.partial = true;
                continue;
            };
            let code = json_u64(&r["productState"]);
            let (status, state) = match code {
                Some(n) if ((n >> 8) & 16) != 0 => ("Reports enabled", State::Confirmed),
                Some(_) => ("Reports off", State::Attention),
                None => ("Response unavailable", State::Unavailable),
            };
            out.push(
                Item::new(name, status, "Registered providers")
                    .state(state)
                    .identity(
                        key_fields(r, &["instanceGuid"]),
                        code.map(|n| n.to_string()),
                    )
                    .fields(
                        r,
                        &[
                            ("productState", "Product state code"),
                            ("timestamp", "Reported at"),
                        ],
                        false,
                    ),
            );
        }
        return;
    }
    for d in summary {
        let mut item = Item::new(
            &d.label,
            &d.value,
            if id == "firewall_status" {
                "Firewall profiles"
            } else {
                "Microsoft Defender"
            },
        )
        .state(d.state);
        if let Some((part, total)) = d.ratio() {
            item.mark = Mark::Ratio { part, total };
        }
        item = item.identity(
            opaque_id(&[id, &d.label]),
            (d.state != State::Unavailable).then(|| d.value.clone()),
        );
        out.push(item);
    }
    if id != "defender_health" {
        return;
    }
    let d = &v["defender"];
    for (key, label) in [("QuickScanAge", "Quick scan"), ("FullScanAge", "Full scan")] {
        let age = json_u64(&d[key]).filter(|&v| v < 65535);
        let mut entry = Item::new(
            label,
            age.map_or_else(|| "No reliable date".into(), |n| format!("{n} days ago")),
            "Scan history",
        )
        .identity(opaque_id(&[id, key]), age.map(|n| n.to_string()));
        if let Some(value) = age {
            entry.mark = Mark::Rank(value);
        } else {
            entry.state = State::Unavailable;
        }
        out.push(entry);
    }
    if let Some(DefenderAge::Days(age)) = detect::definition_age(d) {
        let mut row = Item::new(
            "Security intelligence",
            format!("{age} days ago"),
            "Scan history",
        )
        .identity(
            opaque_id(&[id, "AntivirusSignatureAge"]),
            Some(age.to_string()),
        )
        .mark(Mark::Rank(age))
        .fields(
            d,
            &[
                ("AntivirusSignatureVersion", "Version"),
                ("AntivirusSignatureLastUpdated", "Reported update"),
            ],
            false,
        );
        if !detect::defender_is_active(d) {
            row.value.push_str(" · inactive provider");
        }
        out.push(row);
    }
}
pub(super) fn collect(out: &mut Dataset, id: &str, v: &Value, summary: &[Datum]) {
    match id {
        "network_adapter" | "ipconfig" => adapter(out, v),
        "network_path" => path(out, v),
        "hosts_file" => mappings(out, v),
        "dsregcmd" => {
            if let Some(joined) = v["PartOfDomain"].as_bool() {
                out.push(
                    Item::new(
                        "Domain membership",
                        if joined { "Joined" } else { "Not joined" },
                        "Registration",
                    )
                    .identity(opaque_id(&["membership"]), version(v, &["PartOfDomain"]))
                    .fields(v, &[("DomainRole", "Domain role code")], false)
                    .fields(
                        v,
                        &[
                            ("Domain", "Domain"),
                            ("TenantId", "Tenant"),
                            ("DeviceId", "Device ID"),
                        ],
                        true,
                    ),
                );
            }
        }
        _ => protection(out, id, v, summary),
    }
}
