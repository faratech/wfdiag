//! Local inspection of a single collected reading. Extraction runs on a
//! worker sharing the issue detector's parse cache. All data in this module
//! is transient. It is not an export, provider payload or persistent model.
use super::{
    Area,
    facts::{Datum, State},
};
use crate::{Timestamp, issue_detector::json_u64};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod browse;
mod catalog;
mod connection;
mod devices;
mod events;
mod geometry;
mod links;
pub use links::attach as attach_resources;
pub(super) use links::related_sources;
mod overview;
pub use geometry::Band;
pub use overview::{Form, Panel, Point};
mod system;
pub use browse::{Browse, Change, ChangeSet, Choice, Difference, Line, Mode, Page, RowId};
pub use catalog::{SPECS, Spec, Style, private_source, spec};
const MAX_ITEMS: usize = 4096;
const MAX_FIELDS: usize = 16;
const MAX_TEXT: usize = 320;
/// Extra uncached parsed input is strictly bounded. Collector output is
/// still available through the existing raw results when the limit is hit.
pub(super) const BODY_LIMIT: usize = 8 * 1024 * 1024;

/// Original volume byte capacity. WMI can return it as a decimal string.
#[must_use]
pub fn capacity_bytes(size: &Value) -> Option<u64> {
    json_u64(size).filter(|&n| n > 0)
}

/// A one-way key used for local comparisons. Length-prefix every component.
#[must_use]
pub fn opaque_id(parts: &[&str]) -> Option<String> {
    if parts.is_empty() {
        return None;
    }
    let mut digest = Sha256::new();
    for part in parts {
        let name = part.trim();
        if name.is_empty()
            || name.len() > 4096
            || matches!(
                name.to_ascii_lowercase().as_str(),
                "unknown" | "n/a" | "none" | "unavailable"
            )
        {
            return None;
        }
        let folded = name.to_ascii_uppercase();
        digest.update(u64::try_from(folded.len()).ok()?.to_le_bytes());
        digest.update(folded.as_bytes());
    }
    let mut hex = String::with_capacity(64);
    for b in digest.finalize() {
        write!(hex, "{b:02x}").ok()?;
    }
    Some(hex)
}

/// A matching machine and access scope is a prerequisite for comparing
/// separate collections. No computer name is added to an inspection row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    key: String,
    admin: bool,
}
impl Scope {
    #[must_use]
    pub fn new(name: &str, admin: bool) -> Option<Self> {
        Some(Self {
            key: opaque_id(&[name])?,
            admin,
        })
    }
}

/// Keyboard-readable detail. Secrets and paths are never searched or
/// included in a headline. Explicitly revealed local fields are redacted
/// even from Debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct Private(String);
impl std::fmt::Debug for Private {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[private]")
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub label: String,
    pub local: bool,
    value: Private,
}
impl Field {
    #[must_use]
    pub fn visible(&self, reveal: bool) -> Option<&str> {
        (!self.local || reveal).then_some(self.value.0.as_str())
    }
}

/// A quantitative mark always carries its original integer scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    Ratio { part: u64, total: u64 },
    Rank(u64),
    Interval { start: u64, end: u64 },
}

/// All labels belong to a single source record. Only an unambiguous key
/// can link records between different observations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub group: String,
    pub value: String,
    pub state: State,
    pub mark: Mark,
    pub at: Option<Timestamp>,
    /// Only an explicitly paired low-power interval supplies an end time.
    pub until: Option<Timestamp>,
    pub fields: Vec<Field>,
    assignments: Vec<String>,
    pub ordinal: usize,
    match_name: Option<String>,
    key: Option<String>,
    comparison: Option<String>,
}
impl Item {
    fn new(label: impl Into<String>, value: impl Into<String>, group: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            group: group.into(),
            state: State::Neutral,
            mark: Mark::None,
            at: None,
            until: None,
            fields: Vec::new(),
            assignments: Vec::new(),
            match_name: None,
            ordinal: 0,
            key: None,
            comparison: None,
        }
    }
    fn state(mut self, state: State) -> Self {
        self.state = state;
        self
    }
    fn mark(mut self, mark: Mark) -> Self {
        self.mark = mark;
        self
    }
    fn when(mut self, at: Option<Timestamp>) -> Self {
        self.at = at;
        self
    }
    fn during(mut self, start: Timestamp, end: Timestamp) -> Self {
        self.at = Some(start);
        self.until = Some(end);
        self
    }
    fn identity(mut self, key: Option<String>, comparison: Option<String>) -> Self {
        self.key = key;
        self.comparison = comparison;
        self
    }
    fn add(&mut self, label: &str, value: String, local: bool) {
        if !value.trim().is_empty() && self.fields.len() < MAX_FIELDS {
            self.fields.push(Field {
                label: label.to_owned(),
                local,
                value: Private(value),
            });
        }
    }
    fn fields(mut self, row: &Value, keys: &[(&str, &str)], private: bool) -> Self {
        for &(key, label) in keys {
            if let Some(value) = stringify(&row[key], if private { 2048 } else { MAX_TEXT }) {
                self.add(label, value, private);
            }
        }
        self
    }
    #[must_use]
    pub fn has_private(&self) -> bool {
        self.fields.iter().any(|f| f.local)
    }
    #[must_use]
    pub fn percent(&self, peak: u64) -> Option<f64> {
        match self.mark {
            Mark::Ratio { part, total } => super::readings::percent(part, total),
            Mark::Rank(n) => super::readings::percent(n, peak),
            Mark::Interval { .. } | Mark::None => None,
        }
    }
    #[must_use]
    pub fn same_subject(&self, other: &Self) -> bool {
        self.key.is_some() && self.key == other.key
    }
}
fn clean(value: &str, limit: usize) -> Option<String> {
    let s = value.trim();
    if s.is_empty() {
        return None;
    }
    let mut chars = s.chars();
    let mut bounded: String = chars
        .by_ref()
        .take(limit)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        bounded.push('…');
    }
    Some(bounded)
}
fn stringify(value: &Value, limit: usize) -> Option<String> {
    match value {
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(if *b { "Yes" } else { "No" }.into()),
        Value::String(t) => clean(t, limit),
        Value::Array(rows) => {
            let list = rows
                .iter()
                .take(32)
                .filter_map(|v| match v {
                    Value::String(s) => clean(s, limit),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", ");
            clean(&list, limit)
        }
        _ => None,
    }
}
fn field(row: &Value, key: &str) -> Option<String> {
    stringify(&row[key], MAX_TEXT)
}
fn first(row: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| field(row, key))
}
fn rows(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn key_fields(row: &Value, keys: &[&str]) -> Option<String> {
    let parts = keys
        .iter()
        .map(|k| row[*k].as_str())
        .collect::<Option<Vec<_>>>()?;
    opaque_id(&parts)
}
fn unique_key(row: &Value, key: &str) -> Option<String> {
    let v = row[key].as_str()?;
    (v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())).then(|| v.to_ascii_lowercase())
}
/// A drive letter can be reused by a different volume. The analysis worker
/// supplies the same identity for display and for post-action verification.
pub(super) fn analysis_key(row: &Value) -> Option<String> {
    let name = row["drive"]
        .as_str()?
        .trim_end_matches(['\\', '/'])
        .to_ascii_uppercase();
    if !matches!(name.as_bytes(), [b'A'..=b'Z', b':']) {
        return None;
    }
    opaque_id(&[&name, &unique_key(row, "VolumeRef")?])
}
fn version(row: &Value, keys: &[&str]) -> Option<String> {
    let values = keys
        .iter()
        .map(|k| {
            let v = &row[*k];
            if let Some(s) = v.as_str()
                && (s.len() > MAX_TEXT || s.trim().is_empty())
            {
                return None;
            }
            field(row, k)
        })
        .collect::<Option<Vec<_>>>()?;
    Some(values.join(" · "))
}

/// An immutable, bounded series shared by the area and Results. The public
/// row count always describes this view, not the entire computer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Dataset {
    pub items: Vec<Item>,
    pub clipped: bool,
    pub partial: bool,
    pub peak: u64,
    pub groups: Vec<(String, usize)>,
    keyed: BTreeMap<String, usize>,
    pub duplicates: usize,
}
impl Dataset {
    /// Opaque control target for a row in this observation.
    #[must_use]
    pub fn row_id(self: &Arc<Self>, index: usize) -> Option<RowId> {
        self.items
            .get(index)
            .map(|r| RowId::for_item(self, r, false))
    }
    fn push(&mut self, mut item: Item) {
        if self.items.len() >= MAX_ITEMS {
            self.clipped = true;
            return;
        }
        item.ordinal = self.items.len();
        if let Mark::Rank(n) = item.mark {
            self.peak = self.peak.max(n);
        }
        self.items.push(item);
    }
    fn finish(&mut self) {
        for (i, row) in self.items.iter_mut().enumerate() {
            row.ordinal = i;
        }
        let mut grouped = BTreeMap::new();
        let mut duplicate = BTreeSet::new();
        for item in &self.items {
            *grouped.entry(item.group.clone()).or_insert(0usize) += 1;
            if let Some(key) = &item.key
                && self.keyed.insert(key.clone(), item.ordinal).is_some()
            {
                duplicate.insert(key.clone());
            }
        }
        for key in &duplicate {
            self.keyed.remove(key);
        }
        if !duplicate.is_empty() {
            for item in &mut self.items {
                if item.key.as_ref().is_some_and(|key| duplicate.contains(key)) {
                    item.key = None;
                    self.duplicates += 1;
                }
            }
        }
        self.groups = grouped.into_iter().collect();
        self.groups.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    }
    fn fallback(&mut self, summary: &[Datum]) {
        for datum in summary {
            let mut item = Item::new(&datum.label, &datum.value, "Measurements").state(datum.state);
            if let Some((part, total)) = datum.ratio() {
                item.mark = Mark::Ratio { part, total };
            }
            if let Some(local) = &datum.device_detail {
                item.add("Device", local.clone(), true);
            }
            self.push(item);
        }
    }
    #[must_use]
    pub fn complete(&self) -> bool {
        !self.clipped && !self.partial && self.duplicates == 0
    }
    #[must_use]
    pub fn by_key(&self, key: &str) -> Option<&Item> {
        self.items.get(*self.keyed.get(key)?)
    }
    #[must_use]
    pub fn by_identity(&self, row: &Item) -> Option<&Item> {
        self.by_key(row.key.as_deref()?)
    }
}
/// Build a local view from an already parsed source on the issue worker.
pub(super) fn extract(id: &str, data: Option<&Value>, summary: &[Datum]) -> Arc<Dataset> {
    let mut out = Dataset::default();
    if let Some(v) = data {
        if rows(v).len() > MAX_ITEMS {
            out.clipped = true;
        }
        out.partial = v.get("incomplete") == Some(&Value::Bool(true))
            || v.get("budget_exhausted") == Some(&Value::Bool(true));
        match id {
            "network_adapter" | "ipconfig" | "network_path" | "hosts_file" | "dsregcmd"
            | "defender_health" | "defender_status" | "firewall_status" => {
                connection::collect(&mut out, id, v, summary);
            }
            "disk_drive" | "disk_usage" | "chkdsk" | "logical_disk" | "disk_fragmentation"
            | "disk_partition" | "physical_memory" | "processor" | "baseboard" | "power_status"
            | "battery_report" | "device_errors" | "media_devices" | "system_devices"
            | "device_memory" | "irq_resource" | "dma_channel" | "printer" | "dxdiag"
            | "npu_info" => devices::collect(&mut out, id, v),
            "boot_performance"
            | "event_logs"
            | "event_codes_critical"
            | "windows_update"
            | "windows_update_events"
            | "sleep_history"
            | "pending_reboot"
            | "minidump"
            | "dism_health"
            | "dism_scan_health" => events::collect(&mut out, id, v, summary),
            _ => system::collect(&mut out, id, v),
        }
    } else {
        out.partial = true;
    }
    if out.items.is_empty() && !data.is_some_and(|d| d.as_array().is_some_and(Vec::is_empty)) {
        out.fallback(summary);
    }
    out.finish();
    Arc::new(out)
}

#[cfg(test)]
mod tests;
