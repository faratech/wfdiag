//! Small, local series for checks that report more than one observation.
//! These are derived on the issue worker and are never part of a saved case.
use super::{Datum, MAX_ROWS, State, json_u64, list, string, text};
use crate::Timestamp;
use crate::guidance::evidence::time;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The only axis represented here is byte position within one disk. We do
/// not know its full extent from the partition query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskMap {
    pub index: u64,
    pub extents: Vec<Extent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extent {
    /// None means an interval for which no partition was reported.
    pub partition: Option<String>,
    pub start: u64,
    pub len: u64,
}

impl DiskMap {
    #[must_use]
    pub fn end(&self) -> u64 {
        self.extents
            .last()
            .map_or(0, |v| v.start.saturating_add(v.len))
    }
    /// A partial or overlapping layout cannot describe the position of
    /// unreported space. Leave that disk as a plain table in this case.
    fn build(index: u64, mut entries: Vec<Extent>) -> Option<Self> {
        if entries.is_empty() || entries.len() > 24 {
            return None;
        }
        entries.sort_by_key(|e| e.start);
        let mut current = 0;
        let mut extents = Vec::new();
        for e in entries {
            if e.len == 0 || e.start < current {
                return None;
            }
            if e.start > current {
                extents.push(Extent {
                    partition: None,
                    start: current,
                    len: e.start - current,
                });
            }
            current = e.start.checked_add(e.len)?;
            extents.push(e);
        }
        Some(Self { index, extents })
    }
}
pub(super) fn partitions(v: &Value) -> Vec<DiskMap> {
    let mut disks = BTreeMap::<u64, Vec<Extent>>::new();
    let rows = list(v);
    if rows.len() > 512 {
        return vec![];
    }
    for item in rows {
        let (Some(index), Some(start), Some(len)) = (
            json_u64(&item["DiskIndex"]),
            json_u64(&item["StartingOffset"]),
            json_u64(&item["Size"]),
        ) else {
            return vec![];
        };
        disks.entry(index).or_default().push(Extent {
            partition: Some(
                string(&item["Type"])
                    .or_else(|| string(&item["Name"]))
                    .unwrap_or_else(|| "Partition".into()),
            ),
            start,
            len,
        });
    }
    disks
        .into_iter()
        .filter_map(|(n, parts)| DiskMap::build(n, parts))
        .take(8)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateGroup {
    pub title: String,
    pub guid: Option<String>,
    /// Oldest to newest, with a timestamp and an exact code per attempt.
    pub steps: Vec<UpdateStep>,
    /// Count of events omitted from this compact view.
    pub earlier: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UpdateStep {
    pub at: Timestamp,
    pub installed: bool,
    postponed: bool,
    pub error: Option<String>,
    pub event_id: Option<u64>,
}
impl UpdateStep {
    #[must_use]
    pub const fn state(&self) -> State {
        super::update_outcome(self.installed, self.postponed).0
    }
    #[must_use]
    pub fn detail(&self) -> String {
        let result = super::update_outcome(self.installed, self.postponed).1;
        let code = self
            .error
            .as_ref()
            .map_or(String::new(), |s| format!(" · {s}"));
        let id = self
            .event_id
            .map_or(String::new(), |n| format!(" · Event {n}"));
        format!(
            "{} UTC · {result}{code}{id}",
            self.at.format("%Y-%m-%d %H:%M:%S")
        )
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum UpdateKey {
    Id(String),
    Title(String),
    Unknown(usize),
}

/// Group only by an explicit ID or a complete, untruncated title. Never
/// decide that a later installation resolved a different failure.
pub(super) fn updates(v: &Value) -> Vec<UpdateGroup> {
    let mut groups = BTreeMap::<UpdateKey, UpdateGroup>::new();
    for (kind, installed) in [("failures", false), ("successes", true)] {
        for entry in list(&v[kind]).iter().take(512) {
            let Some(at) = time(&entry["time_secs"]).or_else(|| time(&entry["time"])) else {
                continue;
            };
            let guid = entry["update_guid"].as_str().map(str::trim).filter(|s| {
                !s.is_empty()
                    && s.len() <= 96
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-{}".contains(c))
            });
            let name = string(&entry["update_title"]);
            let key = if let Some(guid) = guid {
                UpdateKey::Id(guid.to_ascii_lowercase())
            } else if let Some(raw) = entry["update_title"].as_str().map(str::trim)
                && !raw.is_empty()
                && raw.len() <= 512
                && entry["update_guid"]
                    .as_str()
                    .is_none_or(|g| g.trim().is_empty())
            {
                UpdateKey::Title(raw.to_owned())
            } else {
                UpdateKey::Unknown(groups.len())
            };
            let step = UpdateStep {
                at,
                installed,
                postponed: !installed && crate::evidence::windows_update::postponed(entry),
                error: string(&entry["error_code"]),
                event_id: json_u64(&entry["event_id"]),
            };
            let group = groups.entry(key).or_insert_with(|| UpdateGroup {
                title: name.unwrap_or_else(|| "Windows Update event".into()),
                guid: guid.map(str::to_owned),
                steps: vec![],
                earlier: 0,
            });
            group.steps.push(step);
        }
    }
    let mut out = groups
        .into_values()
        .map(|mut group| {
            group.steps.sort();
            group.steps.dedup();
            group.earlier = group.steps.len().saturating_sub(12);
            group.steps.drain(..group.earlier);
            group
        })
        .collect::<Vec<_>>();
    // Surface groups with failures before unrelated recent installations.
    // Equal timestamps are ambiguous, so the marks never declare recovery.
    out.sort_by_key(|group| {
        let latest = group.steps.last().map(|step| step.at);
        let failed = group
            .steps
            .iter()
            .rev()
            .find(|step| step.state() == State::Attention)
            .map(|s| s.at);
        (failed.is_none(), failed < latest, std::cmp::Reverse(latest))
    });
    out.truncate(12);
    out
}

/// Exact positive mWh, accepting thousands separators used by the report.
#[must_use]
pub fn capacity(value: &Value) -> Option<u64> {
    let s = value.as_str()?.trim().strip_suffix("mWh")?.trim();
    if s.len() > 24 {
        return None;
    }
    let mut groups = s.split([',', '.', '\'', '\u{2019}', ' ', '\u{a0}', '\u{202f}']);
    let first = groups.next()?;
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut digits = first.to_owned();
    for next in groups {
        if first.len() > 3 || next.len() != 3 || !next.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.push_str(next);
    }
    digits.parse::<u64>().ok().filter(|v| *v > 0)
}

pub(super) fn battery(out: &mut Vec<Datum>, history: &[Value]) {
    let Some(last) = history.last() else { return };
    let Some(design) = capacity(&last["design_capacity"]) else {
        return;
    };
    let Some(full) = capacity(&last["full_charge_capacity"]) else {
        return;
    };
    let max = design.max(full);
    out.push(Datum::text("Design rating", format!("{design} mWh")).proportion(design, max));
    out.push(Datum::text("Full charge", format!("{full} mWh")).proportion(full, max));
    let mut seen = BTreeSet::new();
    for row in history.iter().rev().take(24) {
        // Stop at a change to the rating. A date-only record doesn't imply
        // an instantaneous sample, and no degradation rate is extrapolated.
        if capacity(&row["design_capacity"]) != Some(design) || out.len() >= MAX_ROWS {
            break;
        }
        let Some(period) = string(&row["period"]).filter(|p| seen.insert(p.clone())) else {
            continue;
        };
        let Some(n) = capacity(&row["full_charge_capacity"]) else {
            continue;
        };
        out.push(Datum::text(period, format!("{n} mWh")).proportion(n, design));
    }
}

pub(super) fn component_store(id: &str, v: &Value) -> Datum {
    let name = if id == crate::windows_image::DEEP {
        "Component store scan"
    } else {
        "Quick corruption flag"
    };
    let (value, state) = crate::windows_image::reading_label(id, v);
    Datum {
        state: match state {
            Some(true) => State::Confirmed,
            Some(false) => State::Attention,
            None => State::Unavailable,
        },
        ..Datum::text(name, value)
    }
}

pub(super) fn hardware_rows(out: &mut Vec<Datum>, id: &str, rows: &[Value]) {
    for (index, row) in rows.iter().take(MAX_ROWS).enumerate() {
        match id {
            "device_memory" => {
                if let (Some(start), Some(end)) = (
                    json_u64(&row["StartingAddress"]),
                    json_u64(&row["EndingAddress"]),
                ) && let Some(len) = end.checked_sub(start).and_then(|n| n.checked_add(1))
                {
                    out.push(Datum::text(
                        format!("{start:#X} – {end:#X}"),
                        format!("{len} B"),
                    ));
                }
            }
            "dma_channel" | "irq_resource" => {
                let field = if id == "dma_channel" {
                    "DMAChannel"
                } else {
                    "IRQNumber"
                };
                if let Some(n) = json_u64(&row[field]) {
                    out.push(Datum::text(
                        format!("{field} {n}"),
                        string(&row["Status"]).unwrap_or_else(|| "Status unavailable".into()),
                    ));
                }
            }
            "device_errors" | "media_devices" => {
                let Some(name) = string(&row["Name"]).or_else(|| string(&row["Caption"])) else {
                    continue;
                };
                let code = json_u64(&row["ConfigManagerErrorCode"]);
                let class = text(row, "PNPClass").unwrap_or_else(|| "Device".into());
                let detail = code.map_or_else(
                    || text(row, "Status").unwrap_or_else(|| "Status unavailable".into()),
                    |n| format!("Code {n}"),
                );
                let device_detail = text(row, "DeviceID").map(|key| {
                    let status = string(&row["Status"]).unwrap_or_else(|| "Unavailable".into());
                    format!("Device status · {status}\nLocal identifier · {key}")
                });
                let label = if rows.len() > 1 {
                    format!("{} · {name}", index + 1)
                } else {
                    name
                };
                out.push(Datum {
                    state: if code.is_some_and(|n| n != 0) {
                        State::Attention
                    } else {
                        State::Neutral
                    },
                    device_detail,
                    ..Datum::text(label, format!("{class} · {detail}"))
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn partition_geometry_uses_reported_offsets_and_rejects_overlap() {
        let a = json!({"DiskIndex":"0","Size":200,"StartingOffset":"100","Type":"Basic"});
        let b = json!({"DiskIndex":0,"Size":"100","StartingOffset":300,"Type":"Recovery"});
        let map = partitions(&json!([b, a]));
        assert_eq!(map[0].end(), 400);
        assert_eq!(map[0].extents[0].partition, None);
        assert_eq!(map[0].extents[1].partition.as_deref(), Some("Basic"));
        assert_eq!(partitions(&json!([a, a])), Vec::new());
        assert_eq!(
            partitions(&json!([{"DiskIndex":0,"Size":u64::MAX,"StartingOffset":4}])),
            Vec::new()
        );
    }

    #[test]
    fn attempts_keep_guid_boundaries_exact_codes_and_order() {
        let a =
            json!({"update_guid":"A","update_title":"Same","time_secs":20,"error_code":"0x105"});
        let b = json!({"update_guid":"B","update_title":"Same","time_secs":24});
        let c = json!({"update_guid":"a","update_title":"Renamed","time_secs":27});
        let groups = updates(&json!({"failures":[a,a],"successes":[b,c]}));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].steps.len(), 2);
        assert!(groups[0].steps[0].detail().contains("0x105"));
        assert!(groups[0].steps[1].installed);
        assert_eq!(groups[1].steps.len(), 1);
        let unresolved = updates(&json!({"failures":[a],"successes":[b]}));
        assert_eq!(unresolved[0].guid.as_deref(), Some("A"));
        assert!(!unresolved[0].steps[0].installed);
        let x = "x".repeat(100);
        assert_eq!(updates(&json!({"failures":[{"update_title":format!("{x}one"),"time_secs":1},{"update_title":format!("{x}two"),"time_secs":3}]})).len(),2);
    }

    #[test]
    fn capacities_keep_mwh_above_design_and_stop_at_replacement() {
        let mut rows = vec![];
        battery(
            &mut rows,
            &[
                json!({"period":"old","full_charge_capacity":"1 mWh","design_capacity":"2 mWh"}),
                json!({"period":"now","full_charge_capacity":"11,120 mWh","design_capacity":"10,020 mWh"}),
            ],
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].value, "11120 mWh");
        assert!(rows[0].percent().unwrap() < 100.);
        assert!(capacity(&json!("12.5 mWh")).is_none());
        // Separators of other regional formats.
        for text in [
            "51.000 mWh",
            "51\u{2019}000 mWh",
            "51'000 mWh",
            "51\u{a0}000 mWh",
        ] {
            assert_eq!(capacity(&json!(text)), Some(51_000), "{text}");
        }
    }
}
