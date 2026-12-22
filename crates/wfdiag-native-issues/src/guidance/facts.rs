//! Small, local evidence views, prepared once per accepted measurement.
//! Never copy a report body, environment values, paths or command lines into
//! these labels. Large inventories use the existing parsed cache or a bounded
//! summary of collection cost. Raw output remains available to the owner.
use super::{
    Area,
    evidence::string,
    readings::{bytes_text, percent},
};
use crate::{
    DetectCtx, Timestamp,
    issue_detector::{self as det, json_u64},
};
use serde_json::Value;
use std::collections::BTreeMap;
mod metrics;
pub use metrics::Measure;
mod series;
pub use series::capacity as battery_capacity;
mod stages;
pub use series::{DiskMap, Extent, UpdateGroup, UpdateStep};
pub use stages::Stage;

const MAX_SOURCES: usize = 64;
const MAX_ROWS: usize = 8;
const MAX_EXTRA_PARSE: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Neutral,
    Confirmed,
    Attention,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Datum {
    pub label: String,
    pub value: String,
    pub state: State,
    /// Bounded, local-only device details. Never included in headline,
    /// session, export, or provider text.
    pub device_detail: Option<String>,
    ratio: Option<(u64, u64)>,
}

impl Datum {
    pub(super) const fn ratio(&self) -> Option<(u64, u64)> {
        self.ratio
    }
    #[must_use]
    pub fn percent(&self) -> Option<f64> {
        let (v, n) = self.ratio?;
        percent(v, n)
    }
    pub(super) fn text(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            state: State::Neutral,
            device_detail: None,
            ratio: None,
        }
    }
    pub(super) fn proportion(mut self, v: u64, total: u64) -> Self {
        if total > 0 && v <= total {
            self.ratio = Some((v, total));
        }
        self
    }
    fn flag(label: impl Into<String>, state: Option<bool>, yes: &str, no: &str) -> Self {
        let (s, value) = match state {
            Some(true) => (State::Confirmed, yes),
            Some(false) => (State::Attention, no),
            None => (State::Unavailable, "Unverified"),
        };
        Self {
            state: s,
            ..Self::text(label, value)
        }
    }
}

/// Bounded local summary for a single task. Each group retains its own
/// observation time across targeted refreshes of unrelated sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFacts {
    batch: std::sync::Arc<()>,
    pub(super) signals: std::sync::Arc<[super::outcomes::Signal]>,
    pub dataset: std::sync::Arc<super::inspect::Dataset>,
    pub earlier: Option<(Timestamp, std::sync::Arc<super::inspect::Dataset>)>,
    pub(super) metrics: Vec<(Measure, u64)>,
    pub at: Timestamp,
    pub historical: bool,
    pub maps: Vec<DiskMap>,
    pub stages: Vec<Datum>,
    pub updates: Vec<UpdateGroup>,
    pub rows: Vec<Datum>,
    pub duration_ms: u64,
    pub output_bytes: usize,
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// A capacity rating alone cannot identify a pack. Do not correlate old
/// reports that collapsed several batteries into the first column.
pub(super) fn battery_identity(summary: &Value) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    if json_u64(&summary["serial_columns"]) != Some(1)
        || summary
            .get("installed_packs")
            .is_some_and(|packs| list(packs).len() != 1)
    {
        return None;
    }
    let field = |key: &str| {
        let mut matches = list(&summary["batteries"]).iter().filter(|v| {
            v["property"]
                .as_str()
                .is_some_and(|p| p.trim().to_ascii_lowercase().contains(key))
        });
        let label = matches.next()?["value"].as_str()?.trim();
        if matches.next().is_some() || label.len() > 128 || label.is_empty() {
            return None;
        }
        Some(label.to_ascii_uppercase())
    };
    let serial = field("serial")?;
    if serial.len() < 4
        || matches!(
            serial.as_str(),
            "UNKNOWN" | "NOT AVAILABLE" | "NONE" | "NOT SPECIFIED" | "DEFAULT STRING"
        )
        || !serial
            .bytes()
            .any(|c| c.is_ascii_alphanumeric() && c != b'0')
    {
        return None;
    }
    let mut key = Sha256::new();
    key.update(field("manufacturer")?.as_bytes());
    key.update([0]);
    key.update(serial.as_bytes());
    Some(key.finalize().into())
}

pub(super) fn battery_design(summary: &Value) -> Option<u64> {
    series::capacity(&list(&summary["battery_capacity_history"]).last()?["design_capacity"])
}

fn text(row: &Value, key: &str) -> Option<String> {
    string(&row[key]).or_else(|| row[key].as_number().map(ToString::to_string))
}
fn percentage(v: &Value) -> Option<u64> {
    let n = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())?;
    if !(0.0..=100.).contains(&n) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some((n * 100.).round() as u64)
}
pub(super) fn numeric(label: &str, v: &Value) -> Option<Datum> {
    let n = percentage(v)?;
    let value = string(v).or_else(|| v.as_number().map(ToString::to_string))?;
    Some(Datum::text(label, format!("{value}%")).proportion(n, 10_000))
}
fn fields(out: &mut Vec<Datum>, v: &Value, fields: &[(&str, &str)]) {
    for &(key, label) in fields {
        if let Some(x) = text(v, key) {
            out.push(Datum::text(label, x));
        }
    }
}
fn rank(out: &mut Vec<Datum>, mut values: Vec<(String, u64)>, unit: &str) {
    let compare = |a: &(String, u64), b: &(String, u64)| b.1.cmp(&a.1).then(a.0.cmp(&b.0));
    if values.len() > MAX_ROWS {
        values.select_nth_unstable_by(MAX_ROWS, compare);
        values.truncate(MAX_ROWS);
    }
    values.sort_by(compare);
    let peak = values.first().map_or(0, |(_, v)| *v);
    for (label, n) in values.into_iter().take(MAX_ROWS.saturating_sub(out.len())) {
        let value = if unit == "B" {
            format!("{} · {n} B", bytes_text(n))
        } else if n == 1 && unit == "events" {
            "1 event".to_owned()
        } else {
            format!("{n} {unit}")
        };
        out.push(Datum::text(label, value).proportion(n, peak));
    }
}
fn by_field(rows: &[Value], label: &str, key: &str) -> Vec<(String, u64)> {
    rows.iter()
        .filter_map(|row| Some((string(&row[label])?, json_u64(&row[key])?)))
        .collect()
}
fn grouped(out: &mut Vec<Datum>, rows: &[Value], key: &str) {
    let mut counts = BTreeMap::new();
    for row in rows {
        if let Some(s) = text(row, key)
            && (counts.len() < 32 || counts.contains_key(&s))
        {
            *counts.entry(s).or_insert(0u64) += 1;
        }
    }
    let mut ordered = counts.into_iter().collect::<Vec<_>>();
    ordered.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (label, n) in ordered.into_iter().take(5) {
        out.push(
            Datum::text(label, format!("{n} of {}", rows.len())).proportion(n, rows.len() as u64),
        );
    }
}
fn usage(out: &mut Vec<Datum>, v: &Value) {
    let mem = &v["memory_performance"];
    out.extend(numeric(
        "CPU at scan",
        &v["cpu_performance"]["LoadPercentage"],
    ));
    out.extend(numeric("Memory at scan", &mem["UsedPercent"]));
    for (label, total, available) in [
        ("Physical memory", "TotalMBytes", "AvailableMBytes"),
        ("Commit", "TotalPageFileMBytes", "AvailablePageFileMBytes"),
        (
            "Virtual memory",
            "TotalVirtualMBytes",
            "AvailableVirtualMBytes",
        ),
    ] {
        if let (Some(t), Some(left)) = (json_u64(&mem[total]), json_u64(&mem[available]))
            && t > 0
            && left <= t
        {
            out.push(Datum::text(label, format!("{} / {t} MiB", t - left)).proportion(t - left, t));
        }
    }
}
fn storage(out: &mut Vec<Datum>, id: &str, v: &Value) {
    let rows = list(v);
    match id {
        "logical_disk" => {
            for row in rows.iter().take(MAX_ROWS) {
                if let Some(det::DiskSpace {
                    name,
                    capacity: total,
                    free,
                }) = det::DiskSpace::read(row)
                {
                    out.push(
                        Datum::text(
                            format!("{} used", name.chars().take(16).collect::<String>()),
                            format!(
                                "{} / {} · {free} B free",
                                bytes_text(total - free),
                                bytes_text(total)
                            ),
                        )
                        .proportion(total - free, total),
                    );
                }
            }
        }
        "disk_drive" => rank(out, by_field(rows, "Model", "Size"), "B"),
        "disk_partition" => rank(out, by_field(rows, "Name", "Size"), "B"),
        "disk_fragmentation" => {
            for row in rows.iter().take(MAX_ROWS) {
                if let Some(name) = string(&row["drive"]) {
                    out.extend(numeric(
                        &format!("{name} fragmented"),
                        &row["fragmentation_percent"],
                    ));
                    if row["fragmentation_percent"].is_null() {
                        out.push(Datum::text(name, "No usable analysis"));
                    }
                }
            }
        }
        "disk_usage" => {
            if let Some(row) = super::StorageReading::parse(v) {
                rank(
                    out,
                    row.ordered()
                        .into_iter()
                        .map(|(id, v)| (id.label().into(), v))
                        .collect(),
                    "B",
                );
                if row.partial() {
                    out.insert(
                        0,
                        Datum::text("Coverage", "Partial · complete locations only"),
                    );
                }
            }
        }
        "chkdsk" => {
            for row in list(&v["disks"]).iter().take(MAX_ROWS) {
                let label = string(&row["FriendlyName"])
                    .or_else(|| string(&row["Model"]))
                    .unwrap_or_else(|| "Physical disk".into());
                let mut d = Datum::text(
                    label,
                    string(&row["HealthStatusText"]).unwrap_or_else(|| "Unverified".into()),
                );
                if det::predictive_failure(row) {
                    d.value = "Failure predicted".into();
                    d.state = State::Attention;
                } else if det::disk_warning(row).is_some() {
                    d.value = "Device warning".into();
                    d.state = State::Attention;
                } else if det::disk_reports_healthy(row) {
                    d.state = State::Confirmed;
                    d.value = "Reported healthy".into();
                } else {
                    d.state = State::Unavailable;
                }
                out.push(d);
            }
        }
        _ => {}
    }
}
fn network(out: &mut Vec<Datum>, id: &str, v: &Value) {
    match id {
        "network_path" => {
            let probes = &v["probes"];
            let result = |key: &Value| match key.as_str() {
                Some("ok") => Some(true),
                Some("failed") => Some(false),
                _ => None,
            };
            out.push(Datum::flag(
                "Gateway",
                result(&probes["gateway_ping"]),
                "Responded",
                "Did not respond",
            ));
            for pair in list(&probes["tcp"]).iter().take(3) {
                let label = pair
                    .get(0)
                    .and_then(string)
                    .unwrap_or_else(|| "External".into());
                out.push(Datum::flag(
                    format!("{label} · TCP"),
                    pair.get(1).and_then(result),
                    "Responded",
                    "Failed",
                ));
            }
            out.push(Datum::flag(
                "DNS",
                result(&probes["dns"]),
                "Resolved",
                "Failed",
            ));
        }
        "network_adapter" | "ipconfig" => {
            let rows = list(v);
            for (label, k) in [
                ("Gateway configured", "DefaultIPGateway"),
                ("DNS configured", "DNSServerSearchOrder"),
            ] {
                let yes = rows
                    .iter()
                    .filter(|r| det::has_address(r, k) == Some(true))
                    .count();
                let n = rows
                    .iter()
                    .filter(|r| det::has_address(r, k).is_some())
                    .count();
                if n > 0 {
                    out.push(
                        Datum::text(
                            label,
                            format!(
                                "{yes} / {n} measured {}",
                                if n == 1 { "adapter" } else { "adapters" }
                            ),
                        )
                        .proportion(yes as u64, n as u64),
                    );
                }
            }
        }
        "dsregcmd" => {
            let mut item = Datum::flag(
                "Domain membership",
                v["PartOfDomain"].as_bool(),
                "Joined",
                "Not joined",
            );
            if item.state != State::Unavailable {
                item.state = State::Neutral;
            }
            out.push(item);
            fields(out, v, &[("DomainRole", "Domain role code")]);
        }
        "hosts_file" => {
            if let Some(records) = v["entries"].as_array() {
                out.push(Datum::text("Host mappings", records.len().to_string()));
            }
        }
        _ => {}
    }
}
fn protection(out: &mut Vec<Datum>, id: &str, v: &Value) {
    match id {
        "firewall_status" | "defender_health" => {
            if id == "defender_health" {
                fields(out, &v["defender"], &[("AMRunningMode", "Defender mode")]);
            }
            out.extend(stages::extract(id, v));
        }
        "defender_status" => {
            for r in list(v).iter().take(5) {
                if let Some(name) = string(&r["displayName"]) {
                    let code = json_u64(&r["productState"]);
                    out.push(Datum::flag(
                        name,
                        code.map(|n| ((n >> 8) & 0x10) != 0),
                        "Reports enabled",
                        "Reports off",
                    ));
                }
            }
        }
        _ => {}
    }
}
fn memory(out: &mut Vec<Datum>, rows: &[Value]) {
    use std::fmt::Write as _;
    rank(
        out,
        rows.iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let mut s =
                    string(&row["DeviceLocator"]).unwrap_or_else(|| format!("Module {}", i + 1));
                if let Some(rate) = json_u64(&row["ConfiguredClockSpeed"]).filter(|n| *n > 0) {
                    let _ = write!(s, " · {rate} MHz");
                }
                Some((s, json_u64(&row["Capacity"])?))
            })
            .collect(),
        "B",
    );
}
fn batteries(out: &mut Vec<Datum>, id: &str, v: &Value) {
    let rows = list(v);
    match id {
        "battery_report" => {
            let sum = &v["battery_summary"];
            if det::battery_capacity_percent(sum).is_some() {
                out.extend(numeric(
                    "Full charge vs design",
                    &sum["battery_health_percentage"],
                ));
            }
            let history = list(&sum["battery_capacity_history"]);
            series::battery(out, history);
            if out.len() < 2
                && let Some(d) = history.last()
            {
                fields(
                    out,
                    d,
                    &[
                        ("full_charge_capacity", "Full charge"),
                        ("design_capacity", "Design rating"),
                    ],
                );
            }
        }
        "power_status" => {
            for r in rows.iter().take(4) {
                out.extend(numeric("Current charge", &r["EstimatedChargeRemaining"]));
                let code = json_u64(&r["BatteryStatus"]);
                if let Some(code) = code {
                    let status = match code {
                        1 => "Discharging",
                        2 => "AC power available",
                        3 => "Fully charged",
                        4 => "Low charge",
                        5 => "Critical charge",
                        6..=9 => "Charging",
                        11 => "Partially charged",
                        _ => "Status unavailable",
                    };
                    out.push(Datum::text("Battery status", format!("{status} · {code}")));
                }
                if let Some(mins) = json_u64(&r["EstimatedRunTime"])
                    .filter(|n| *n > 0 && matches!(code, Some(1 | 4 | 5)))
                {
                    out.push(Datum::text("Reported runtime", format!("{mins} min")));
                }
            }
        }
        _ => {}
    }
}

fn devices(out: &mut Vec<Datum>, id: &str, v: &Value) {
    let rows = list(v);
    match id {
        "physical_memory" => memory(out, rows),
        "battery_report" | "power_status" => batteries(out, id, v),
        "dxdiag" => {
            for r in list(&v["video_controllers"]).iter().take(3) {
                fields(
                    out,
                    r,
                    &[
                        ("Name", "Display adapter"),
                        ("DriverVersion", "Driver version"),
                        ("CurrentHorizontalResolution", "Width (px)"),
                        ("CurrentVerticalResolution", "Height (px)"),
                    ],
                );
            }
        }
        "drivers_list" => {
            let signed = rows.iter().filter(|r| r["IsSigned"] == true).count();
            let unsigned = rows.iter().filter(|r| r["IsSigned"] == false).count();
            if signed + unsigned > 0 {
                out.push(
                    Datum::text(
                        "Reported signed",
                        format!("{signed} / {}", signed + unsigned),
                    )
                    .proportion(signed as u64, (signed + unsigned) as u64),
                );
                out.push(Datum::text("Reported unsigned", unsigned.to_string()));
            }
            let unknown = rows.len() - signed - unsigned;
            if unknown > 0 {
                out.push(Datum {
                    state: State::Unavailable,
                    ..Datum::text("Signature unverified", unknown.to_string())
                });
            }
            grouped(out, rows, "DeviceClass");
        }
        "media_devices" | "device_errors" | "device_memory" | "dma_channel" | "irq_resource" => {
            series::hardware_rows(out, id, rows);
            if out.is_empty() {
                grouped(
                    out,
                    rows,
                    if id == "device_errors" {
                        "ConfigManagerErrorCode"
                    } else {
                        "PNPClass"
                    },
                );
            }
        }
        "printer" => grouped(out, rows, "Status"),
        "system_driver" => grouped(out, rows, "State"),
        "processor" => {
            for r in rows.iter().take(2) {
                fields(
                    out,
                    r,
                    &[
                        ("Name", "CPU"),
                        ("NumberOfCores", "Cores"),
                        ("NumberOfLogicalProcessors", "Logical processors"),
                        ("MaxClockSpeed", "Maximum clock (MHz)"),
                    ],
                );
            }
        }
        "baseboard" => {
            if let Some(r) = rows.first() {
                fields(
                    out,
                    r,
                    &[("Manufacturer", "Manufacturer"), ("Product", "Product")],
                );
            }
        }
        "npu_info" => fields(
            out,
            v,
            &[
                ("name", "Neural processor"),
                ("npu_name", "Neural processor"),
                ("driver_version", "Driver version"),
                ("status", "Detection status"),
                ("detection_method", "Source"),
            ],
        ),
        _ => {}
    }
}
pub(super) const fn update_outcome(installed: bool, postponed: bool) -> (State, &'static str) {
    if installed {
        (State::Confirmed, "Installed")
    } else if postponed {
        (State::Neutral, "Postponed")
    } else {
        (State::Attention, "Failed")
    }
}

fn updates(out: &mut Vec<Datum>, id: &str, v: &Value) {
    match id {
        "windows_update_events" => {
            if let Some(rows) = v["failures"].as_array() {
                let deferred = rows
                    .iter()
                    .filter(|r| crate::evidence::windows_update::postponed(r))
                    .count();
                out.push(Datum::text(
                    "Failed attempts",
                    (rows.len() - deferred).to_string(),
                ));
                if deferred > 0 {
                    out.push(Datum::text("Postponed attempts", deferred.to_string()));
                }
            }
            for event in list(&v["failures"]).iter().take(5) {
                if let Some(code) = string(&event["error_code"]) {
                    out.push(Datum::text(
                        super::evidence::time(&event["time_secs"]).map_or_else(
                            || "Time unavailable".into(),
                            |t| format!("{} UTC", t.format("%Y-%m-%d %H:%M")),
                        ),
                        code,
                    ));
                }
            }
        }
        "windows_update" => {
            for (key, name) in [
                ("hotfix_details", "Hotfixes"),
                ("installed_updates", "Installed entries"),
                ("update_history", "History entries"),
            ] {
                if let Some(rows) = v[key].as_array() {
                    out.push(Datum::text(name, rows.len().to_string()));
                }
            }
        }
        _ => {}
    }
}

fn incidents(out: &mut Vec<Datum>, id: &str, v: &Value) {
    match id {
        "boot_performance" => {
            let mut boots = list(&v["boots"])
                .iter()
                .filter_map(|row| {
                    Some((
                        super::evidence::time(&row["time"])?,
                        json_u64(&row["boot_ms"]).filter(|n| *n > 0)?,
                    ))
                })
                .collect::<Vec<_>>();
            boots.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
            boots.dedup_by_key(|(at, _)| *at);
            boots.truncate(6);
            if let Some(max) = boots.iter().map(|(_, t)| *t).max() {
                for (at, n) in boots.into_iter().rev() {
                    out.push(
                        Datum::text(
                            format!("{} UTC", at.format("%m-%d %H:%M")),
                            format!("{n} ms"),
                        )
                        .proportion(n, max),
                    );
                }
            }
        }
        "event_codes_critical" => rank(
            out,
            list(&v["events"])
                .iter()
                .filter_map(|r| {
                    Some((
                        format!("{} · {}", string(&r["source"])?, text(r, "code")?),
                        json_u64(&r["count"])?,
                    ))
                })
                .collect(),
            "events",
        ),
        "windows_update_events" | "windows_update" => updates(out, id, v),
        "sleep_history" => {
            let pair = &v["pair"];
            if let Some((start, end)) = json_u64(&pair["sleep_at"]).zip(json_u64(&pair["wake_at"]))
                && end > start
                && json_u64(&v["last_boundary"])
                    .is_none_or(|boundary| boundary < start || boundary > end)
            {
                out.push(Datum::text(
                    "Last sleep interval",
                    format!("{} s", end - start),
                ));
                fields(out, pair, &[("wake_source", "Reported source")]);
            }
        }
        "event_logs" => {
            grouped(out, list(v), "SourceName");
            if out.is_empty() {
                grouped(out, list(v), "Source");
            }
        }
        "minidump" => {
            fields(out, v, &[("count", "Crash dumps")]);
            for row in list(&v["dumps"]).iter().take(6) {
                if let Some(code) = text(&row["bugcheck"], "code") {
                    out.push(Datum::text(
                        text(row, "created").unwrap_or_else(|| "Dump".into()),
                        code,
                    ));
                }
            }
        }
        "pending_reboot" => {
            if let Some(pending) = v["restart_required"].as_bool() {
                out.push(Datum::text(
                    "Restart requirement",
                    if pending {
                        "Pending"
                    } else {
                        "No requirement detected"
                    },
                ));
            }
            for reason in list(&v["reasons"]) {
                let name = match reason.as_str() {
                    Some("windows_update") => "Windows Update",
                    Some("component_based_servicing") => "Component servicing",
                    _ => continue,
                };
                out.push(Datum::text(name, "Restart requested"));
            }
            fields(
                out,
                &v["deferred_file_operations"],
                &[("operation_count", "Deferred file operations")],
            );
        }
        _ => {}
    }
}

fn system_information(out: &mut Vec<Datum>, id: &str, v: &Value) {
    let entries = list(v);
    match id {
        "bios" => {
            if let Some(b) = entries.first() {
                fields(
                    out,
                    b,
                    &[
                        ("Manufacturer", "Firmware"),
                        ("SMBIOSBIOSVersion", "Revision"),
                        ("ReleaseDate", "Release date"),
                    ],
                );
            }
        }
        "comp_system" => {
            if let Some(b) = entries.first() {
                if let Some(n) = json_u64(&b["TotalPhysicalMemory"]).filter(|v| *v > 0) {
                    out.push(Datum::text(
                        "Physical memory",
                        format!("{} · {n} B", bytes_text(n)),
                    ));
                }
                fields(
                    out,
                    b,
                    &[
                        ("Manufacturer", "Manufacturer"),
                        ("Model", "Model"),
                        ("NumberOfLogicalProcessors", "Logical processors"),
                    ],
                );
            }
        }
        "os_info" => fields(
            out,
            entries.first().unwrap_or(v),
            &[
                ("Caption", "Windows"),
                ("Version", "Version"),
                ("BuildNumber", "Build"),
                ("OSArchitecture", "Architecture"),
            ],
        ),
        "systeminfo" => {
            fields(out, v, &[("cpu_name", "CPU")]);
            let processor = &v["processor_info"];
            // `wProcessorArchitecture`, as Windows numbers it.
            if let Some(name) = match processor["architecture"].as_u64() {
                Some(0) => Some("x86"),
                Some(5) => Some("ARM"),
                Some(9) => Some("x64"),
                Some(12) => Some("ARM64"),
                _ => None,
            } {
                out.push(Datum::text("Architecture", name));
            }
            fields(out, processor, &[("processor_count", "Processors")]);
        }
        _ => {}
    }
}

fn software(out: &mut Vec<Datum>, id: &str, v: &Value) {
    let entries = list(v);
    match id {
        "driver_verifier" => {
            fields(
                out,
                v,
                &[
                    ("status", "Verifier status"),
                    ("verifier_flags", "Flags"),
                    ("boot_mode", "Boot mode"),
                ],
            );
            if let Some(drivers) = v["verified_drivers"].as_array() {
                out.push(Datum::text("Monitored drivers", drivers.len().to_string()));
            }
        }
        "services" | "scheduled_tasks" => grouped(out, entries, "State"),
        "environment" | "startup_command" | "system_devices" => {
            let label = match id {
                "environment" => "Environment variables",
                "startup_command" => "Startup entries",
                _ => "Device associations",
            };
            if let Some(records) = v.as_array() {
                let count = if id == "startup_command" {
                    records.iter().filter(|r| det::starts_at_sign_in(r)).count()
                } else {
                    records.len()
                };
                out.push(Datum::text(label, count.to_string()));
                if id == "environment" {
                    let global = records
                        .iter()
                        .filter(|r| r["SystemVariable"] == true)
                        .count();
                    let known = records
                        .iter()
                        .filter(|r| r["SystemVariable"].is_boolean())
                        .count();
                    if known > 0 {
                        out.push(
                            Datum::text(
                                "System variables",
                                format!("{global} of {known} classified"),
                            )
                            .proportion(global as u64, known as u64),
                        );
                    }
                }
            }
        }
        "processes" => rank(
            out,
            entries
                .iter()
                .filter_map(|r| {
                    Some((
                        format!(
                            "{} · PID {}",
                            string(&r["Name"])?,
                            json_u64(&r["ProcessId"])?
                        ),
                        json_u64(&r["WorkingSetSize"])?,
                    ))
                })
                .collect(),
            "B",
        ),
        "installed_programs" | "store_apps" => grouped(out, entries, "Publisher"),
        _ => {}
    }
}

fn rows(id: &str, v: &Value) -> Vec<Datum> {
    let mut out = Vec::new();
    match id {
        "performance" => usage(&mut out, v),
        "logical_disk" | "disk_drive" | "chkdsk" | "disk_usage" | "disk_partition"
        | "disk_fragmentation" => storage(&mut out, id, v),
        "network_path" | "network_adapter" | "hosts_file" | "ipconfig" | "dsregcmd" => {
            network(&mut out, id, v);
        }
        "firewall_status" | "defender_health" | "defender_status" => protection(&mut out, id, v),
        "boot_performance"
        | "windows_update_events"
        | "windows_update"
        | "sleep_history"
        | "event_logs"
        | "event_codes_critical"
        | "minidump"
        | "pending_reboot" => incidents(&mut out, id, v),
        "dism_health" | "dism_scan_health" => out.push(series::component_store(id, v)),
        "driver_verifier" | "services" | "scheduled_tasks" | "environment" | "startup_command"
        | "system_devices" | "processes" | "installed_programs" | "store_apps" => {
            software(&mut out, id, v);
        }
        "bios" | "comp_system" | "os_info" | "systeminfo" => system_information(&mut out, id, v),
        _ => devices(&mut out, id, v),
    }
    if let Some(a) = v.as_array()
        && out.is_empty()
    {
        let label = if id == "power_status" && a.is_empty() {
            "Battery records"
        } else {
            "Records returned"
        };
        let mut count = Datum::text(label, a.len().to_string());
        if id == "power_status" && a.is_empty() {
            count.state = State::Unavailable;
            count.value = "No battery reported".into();
        }
        out.push(count);
    }
    out.truncate(MAX_ROWS);
    out
}

pub(super) fn extract(ctx: &DetectCtx<'_>) -> BTreeMap<String, TaskFacts> {
    extract_for(ctx, |_| true)
}

pub(super) fn extract_for(
    ctx: &DetectCtx<'_>,
    include: impl Fn(&str) -> bool,
) -> BTreeMap<String, TaskFacts> {
    let batch = std::sync::Arc::new(());
    let mut parse_budget = super::inspect::BODY_LIMIT * 2;
    let mut ids = ctx.results.task_ids();
    ids.sort_unstable();
    ids.truncate(MAX_SOURCES);
    ids.into_iter()
        .filter_map(|id| {
            let result = ctx.results.get_task_result(id)?;
            if id.len() > 64 || !include(id) || !result.collected_for(id) {
                return None;
            }
            let cached = ctx.parsed_cache.borrow().contains_key(id);
            let len = result.output.len();
            let eligible = len <= MAX_EXTRA_PARSE
                || (len <= super::inspect::BODY_LIMIT
                    && len <= parse_budget
                    && super::inspect::spec(id).is_some());
            if !cached && eligible && len > MAX_EXTRA_PARSE {
                parse_budget -= len;
            }
            let value = (cached || eligible)
                .then(|| ctx.cached_task_json(id))
                .flatten();
            let mut rows = value.as_ref().map_or_else(Vec::new, |data| rows(id, data));
            let stages = value
                .as_deref()
                .map_or_else(Vec::new, |v| stages::extract(id, v));
            let metrics = value
                .as_deref()
                .map_or_else(Vec::new, |v| metrics::extract(id, v));
            let mut maps = vec![];
            let mut updates = vec![];
            if let Some(data) = &value {
                match id {
                    "disk_partition" => maps = series::partitions(data),
                    "windows_update_events" => updates = series::updates(data),
                    _ => {}
                }
            }
            if rows.is_empty() {
                rows.push(Datum::text(
                    "Captured output",
                    format!("{} B", result.output.len()),
                ));
            }
            Some((
                id.into(),
                TaskFacts {
                    batch: std::sync::Arc::clone(&batch),
                    signals: value.as_deref().map_or_else(std::sync::Arc::default, |v| {
                        super::outcomes::signals(id, v).into()
                    }),
                    dataset: super::inspect::extract(id, value.as_deref(), &rows),
                    earlier: None,
                    metrics,
                    stages,
                    maps,
                    updates,
                    at: ctx.now,
                    historical: false,
                    rows,
                    duration_ms: result.duration_ms,
                    output_bytes: result.output.len(),
                },
            ))
        })
        .collect()
}

/// A selectable existing record from the same assessment batch.
pub struct Related {
    pub task: &'static str,
    pub label: String,
    pub selection: super::inspect::RowId,
}

impl super::readings::Measurements {
    /// Never move from a removed record, stale result, ambiguous identifier,
    /// or two separate checks that happened to occur within the same second.
    #[must_use]
    pub fn related(&self, id: &str, row: &super::inspect::Item) -> Vec<Related> {
        let Some(own) = self.facts.get(id) else {
            return vec![];
        };
        if own.historical
            || own.dataset.clipped
            || !own
                .dataset
                .by_identity(row)
                .is_some_and(|r| std::ptr::eq(r, row))
        {
            return vec![];
        }
        super::inspect::related_sources(id)
            .iter()
            .copied()
            .filter(|&key| key != id)
            .filter_map(|task| {
                let other = self.facts.get(task)?;
                if other.historical
                    || other.dataset.clipped
                    || !std::sync::Arc::ptr_eq(&own.batch, &other.batch)
                {
                    return None;
                }
                let matched = other.dataset.by_identity(row)?;
                let caption = super::inspect::spec(task)?.title;
                Some(Related {
                    task,
                    label: format!("{caption} · {} · {}", matched.label, matched.value),
                    selection: other.dataset.row_id(matched.ordinal)?,
                })
            })
            .collect()
    }
}

impl TaskFacts {
    /// A resource assignment belongs to the same collected snapshot.
    /// An old device inventory cannot identify a new reading at the same IRQ.
    #[must_use]
    pub fn assignments(&self, inventory: &Self, item: &super::inspect::Item) -> Option<String> {
        if self.historical
            || inventory.historical
            || !std::sync::Arc::ptr_eq(&self.batch, &inventory.batch)
        {
            return None;
        }
        let assignment = item.assignment()?;
        inventory
            .dataset
            .contains_assignment(&assignment)
            .then_some(assignment)
    }
}

impl Area {
    /// Display scope may include helpful non-rule collectors. These rows
    /// never add tasks to a recheck, a checklist or an AI request.
    #[must_use]
    pub fn display_sources(self) -> Vec<String> {
        let mut ids = self.source_tasks();
        for source in super::inspect::SPECS
            .iter()
            .filter(|s| s.area == self)
            .map(|s| s.id)
            .chain(
                match self {
                    Self::Stability => &["boot_performance"][..],
                    Self::Hardware => &["comp_system"],
                    Self::Network => &["dsregcmd"],
                    _ => &[],
                }
                .iter()
                .copied(),
            )
        {
            if !ids.iter().any(|s| s == source) {
                ids.push(source.to_owned());
            }
        }
        ids
    }
}

impl super::Case {
    /// One exact, scoped sample for the overview. This is presentation only.
    /// A rule verdict must always come from the detector catalog.
    #[must_use]
    pub fn area_reading(&self, area: Area) -> Option<(Datum, Option<Timestamp>)> {
        let observations = &self.insights.measurements;
        let ids: &[&str] = match area {
            Area::Storage => {
                let v = observations.volumes.first()?;
                let time = if observations.historical {
                    "Earlier · "
                } else {
                    ""
                };
                return Some((
                    Datum::text(
                        format!("{time}{} · {}", v.name, v.free_label()),
                        format!("{} free of {}", bytes_text(v.free), bytes_text(v.capacity)),
                    )
                    .proportion(v.free, v.capacity),
                    observations.volume_time,
                ));
            }
            Area::Performance => &["performance", "boot_performance", "startup_command"],
            Area::Hardware => &[
                "battery_report",
                "power_status",
                "device_errors",
                "physical_memory",
                "processor",
                "dxdiag",
            ],
            Area::Updates => &["pending_reboot", "windows_update_events", "windows_update"],
            Area::Network => &["network_path", "network_adapter"],
            Area::Security => &["firewall_status", "defender_health", "defender_status"],
            Area::Stability => &[
                "event_codes_critical",
                "event_logs",
                "minidump",
                "sleep_history",
            ],
        };
        let current = |id: &str| observations.facts.get(id).filter(|f| !f.historical);
        let priority = self
            .rules
            .iter()
            .filter(|rule| {
                rule.status == crate::IssueStatus::Detected
                    && Area::for_issue(&rule.id) == Some(area)
            })
            .filter_map(|rule| {
                let spec = crate::catalog().iter().find(|spec| spec.id == rule.id)?;
                Some((
                    crate::next_steps::severity_rank(rule.severity),
                    spec.source_tasks.iter().find_map(|id| current(id))?,
                ))
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, facts)| facts);
        let facts = priority.or_else(|| {
            ids.iter()
                .filter_map(|id| current(id))
                .find(|f| f.rows.iter().any(|r| r.state != State::Unavailable))
        })?;
        let mut row = facts
            .rows
            .iter()
            .find(|row| row.state == State::Attention)
            .or_else(|| facts.rows.first())
            .cloned()?;
        // A relative rank needs its peer group. An isolated event count is
        // best shown with the coverage fraction, never as a full gauge.
        if matches!(area, Area::Stability | Area::Updates) {
            row.ratio = None;
        }
        row.device_detail = None;
        Some((row, Some(facts.at)))
    }
}

fn compare_inventory(spec: &super::inspect::Spec, previous: &str, current: &str) -> Vec<Datum> {
    let task = spec.id;
    if previous.len().max(current.len()) > super::inspect::BODY_LIMIT {
        return vec![];
    }
    let read = |raw: &str| {
        let json = serde_json::from_str::<Value>(raw).ok()?;
        Some(super::inspect::extract(
            task,
            Some(&json),
            &rows(task, &json),
        ))
    };
    let Some((old, new)) = read(previous).zip(read(current)) else {
        return vec![];
    };
    let delta = super::inspect::Difference::between(task, &new, &old);
    if delta.count() == 0 {
        return vec![];
    }
    let mut items = vec![Datum::text(spec.title, delta.summary())];
    for (label, n) in [
        ("Added", delta.added),
        ("Changed", delta.changed),
        ("Removed", delta.removed),
    ] {
        if n > 0 {
            items
                .push(Datum::text(label, n.to_string()).proportion(n as u64, delta.count() as u64));
        }
    }
    items.extend(
        delta
            .examples
            .into_iter()
            .map(|v| Datum::text(spec.title, v)),
    );
    items
}

/// Startup entries of two scans, counted by the same rule. Older scans do not
/// say which entries are turned off, so then neither count leaves them out.
fn startup_counts(old: &[Value], new: &[Value]) -> (usize, usize) {
    let recorded = |rows: &[Value]| rows.iter().any(|row| row["Enabled"].is_boolean());
    let counted = if recorded(old) && recorded(new) {
        det::starts_at_sign_in
    } else {
        det::registered_for_sign_in
    };
    let count = |rows: &[Value]| rows.iter().filter(|row| counted(row)).count();
    (count(old), count(new))
}

/// Compare only the original, usable scan outputs. A later case edit or
/// recheck must never change the value beside a historical scan timestamp.
#[must_use]
pub fn comparison(task: &str, previous: &str, current: &str) -> Vec<Datum> {
    if let Some(spec) = super::inspect::spec(task).filter(|s| s.change && s.id != "startup_command")
    {
        return compare_inventory(spec, previous, current);
    }
    if !matches!(
        task,
        "performance" | "logical_disk" | "battery_report" | "startup_command"
    ) || previous.len().max(current.len()) > MAX_EXTRA_PARSE
    {
        return vec![];
    }
    let Ok(old) = serde_json::from_str::<Value>(previous) else {
        return vec![];
    };
    let Ok(new) = serde_json::from_str::<Value>(current) else {
        return vec![];
    };
    if task == "logical_disk" {
        let get = |data: &Value| {
            list(data)
                .iter()
                .filter_map(super::readings::Volume::read)
                .collect::<Vec<_>>()
        };
        let prior = get(&old);
        let now = get(&new);
        let mut out = Vec::new();
        for v in now.iter().take(32) {
            let mut matches = prior.iter().filter(|earlier| earlier.name == v.name);
            let Some(base) = matches.next() else { continue };
            if matches.next().is_some() || now.iter().filter(|row| row.name == v.name).count() != 1
            {
                continue;
            }
            if let Some(change) = v.difference(base).filter(|_| base.free != v.free) {
                out.push(Datum::text(
                    format!("{} · {change}", v.name),
                    format!("{} → {}", bytes_text(base.free), bytes_text(v.free)),
                ));
                out.push(
                    Datum::text("Earlier free", format!("{} B", base.free))
                        .proportion(base.free, base.capacity),
                );
                out.push(
                    Datum::text("Latest free", format!("{} B", v.free))
                        .proportion(v.free, v.capacity),
                );
            }
            if out.len() >= 9 {
                break;
            }
        }
        return out;
    }
    if task == "startup_command" {
        if let Some((a, b)) = old
            .as_array()
            .zip(new.as_array())
            .map(|(a, b)| startup_counts(a, b))
            && a != b
        {
            let peak = a.max(b) as u64;
            return vec![
                Datum::text("Earlier startup entries", a.to_string()).proportion(a as u64, peak),
                Datum::text("Latest startup entries", b.to_string()).proportion(b as u64, peak),
            ];
        }
        return vec![];
    }
    if task == "battery_report" {
        let pack = |doc: &Value| {
            let summary = &doc["battery_summary"];
            battery_design(summary).zip(battery_identity(summary))
        };
        if pack(&new).is_none() || pack(&new) != pack(&old) {
            return vec![];
        }
    }
    let prior = rows(task, &old);
    let mut result = Vec::new();
    for now in rows(task, &new).into_iter().filter(|x| x.ratio.is_some()) {
        if let Some(earlier) = prior
            .iter()
            .find(|e| e.label == now.label && e.ratio.is_some() && e.value != now.value)
        {
            let mut a = earlier.clone();
            let mut b = now;
            a.label = format!("Earlier · {}", a.label);
            b.label = format!("Latest · {}", b.label);
            result.extend([a, b]);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn turning_a_startup_entry_off_is_a_change() {
        let scan = |second: Value| {
            json!([{"Name":"a","Location":"Startup","Enabled":true}, second,
                {"Name":"s","Location":r"HKU\S-1-5-19\SOFTWARE\Microsoft\Windows\CurrentVersion\Run"}])
            .to_string()
        };
        let on = scan(json!({"Name":"b","Location":"Startup","Enabled":true}));
        let off = scan(json!({"Name":"b","Location":"Startup","Enabled":false}));
        let old = json!([{"Name":"a","Location":"Startup"},{"Name":"b","Location":"Startup"}])
            .to_string();
        let change = comparison("startup_command", &on, &off);
        let values: Vec<&str> = change.iter().map(|row| row.value.as_ref()).collect();
        assert_eq!(values, ["2", "1"]);
        assert!(
            comparison("startup_command", &old, &off).is_empty(),
            "an older scan does not say what was turned off"
        );
        let shown = rows("startup_command", &serde_json::from_str(&off).unwrap());
        assert_eq!(shown[0].value, "1");
    }

    #[test]
    fn an_older_scan_of_windows_11_is_not_a_different_windows() {
        let scan = |name: &str| {
            json!({"windows_version_details":{"ProductName":name,"CurrentBuild":"26100"}})
                .to_string()
        };
        let change = comparison(
            "systeminfo",
            &scan("Windows 10 Pro"),
            &scan("Windows 11 Pro"),
        );
        assert!(change.is_empty(), "{change:?}");
        let other = comparison(
            "systeminfo",
            &scan("Windows 11 Pro"),
            &scan("Windows 11 Home"),
        );
        assert_ne!(other, []);
    }

    #[test]
    fn the_system_summary_reads_the_processor_where_it_is_collected() {
        let mut out = Vec::new();
        system_information(
            &mut out,
            "systeminfo",
            &json!({"cpu_name":"Example","processor_info":{"architecture":12,"processor_count":8}}),
        );
        let rows: Vec<_> = out
            .iter()
            .map(|row| (row.label.as_ref(), row.value.as_ref()))
            .collect();
        assert_eq!(
            rows,
            [
                ("CPU", "Example"),
                ("Architecture", "ARM64"),
                ("Processors", "8")
            ]
        );
    }

    #[test]
    fn two_identically_rated_packs_need_matching_single_device_evidence() {
        let report = |serial: &str, columns: u8, n: u64| {
            json!({"battery_summary":{
            "serial_columns":columns,
            "batteries":[{"property":"Manufacturer","value":"Example"},{"property":"Serial number","value":serial}],
            "battery_health_percentage":n,
            "battery_capacity_history":[{"design_capacity":"10,000 mWh","full_charge_capacity":format!("{} mWh",n*100)}]
        }}).to_string()
        };
        let baseline = report("Pack-A", 1, 75);
        let diff = |now: &str| comparison("battery_report", &baseline, now);
        assert_eq!(diff(&report("Pack-B", 1, 65)), Vec::new());
        assert_eq!(diff(&report("Pack-A", 2, 65)), Vec::new());
        let mut multi: Value = serde_json::from_str(&report("Pack-A", 1, 65)).unwrap();
        multi["battery_summary"]["installed_packs"] = json!([{}, {}]);
        assert_eq!(diff(&multi.to_string()), Vec::new());
        let paired = diff(&report("Pack-A", 1, 65));
        assert!(paired.len() >= 2);
        assert!(!format!("{paired:?}").contains("Pack-A"));
    }
    #[test]
    fn visual_facts_keep_exact_units_and_reject_false_zeroes() {
        let r = rows(
            "performance",
            &json!({"cpu_performance":{"LoadPercentage":0},"memory_performance":{"UsedPercent":"99","TotalMBytes":32000,"AvailableMBytes":640}}),
        );
        assert_eq!(r[0].value, "0%");
        assert_eq!(r[0].percent(), Some(0.));
        assert_eq!(r[2].value, "31360 / 32000 MiB");
        assert_eq!(r[2].percent(), Some(98.));
        assert_eq!(
            rows(
                "performance",
                &json!({"memory_performance":{"UsedPercent":255}})
            ),
            Vec::<Datum>::new()
        );
        let values = rows(
            "physical_memory",
            &json!([{"DeviceLocator":"A","Capacity":"18446744073709551614"}]),
        );
        assert!(values[0].value.ends_with("18446744073709551614 B"));
    }
    #[test]
    fn privacy_and_access_states_are_independent_of_empty_or_missing_fields() {
        let drivers = rows(
            "drivers_list",
            &json!([{"IsSigned":true},{"IsSigned":null},{}]),
        );
        assert!(
            drivers
                .iter()
                .any(|d| d.state == State::Unavailable && d.value == "2")
        );
        let env = rows(
            "environment",
            &json!([{"Name":"SECRET","VariableValue":"never in a chart"}]),
        );
        assert_eq!(env[0].value, "1");
        assert_eq!(env.len(), 1);
        let reading = rows(
            "firewall_status",
            &json!({"profiles":[{"Name":"Domain","Enabled":1},{"Name":"Private","Enabled":0}]}),
        );
        assert_eq!(
            reading.iter().map(|v| v.state).collect::<Vec<_>>(),
            [State::Confirmed, State::Attention, State::Unavailable]
        );
        let net = rows(
            "network_path",
            &json!({"probes":{"gateway_ping":"failed","tcp":[["1.1.1.1","ok"]],"dns":"unknown"}}),
        );
        assert_eq!(net[1].state, State::Confirmed);
        assert_eq!(net[2].state, State::Unavailable);
    }
    #[test]
    fn an_inspection_cannot_expand_the_actual_scan_scope() {
        assert!(
            Area::Hardware
                .display_sources()
                .contains(&"dxdiag".to_owned())
        );
        assert!(!Area::Hardware.source_tasks().contains(&"dxdiag".to_owned()));
        assert!(
            Area::Network
                .display_sources()
                .contains(&"ipconfig".to_owned())
        );
    }
}
