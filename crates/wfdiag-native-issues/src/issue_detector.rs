//! Pure detection functions for the issue catalog.
//!
//! Each function takes a [`DetectCtx`] and returns `Some(Detection)` when the
//! issue is present. Metadata (ids, titles, recommendations, remediation
//! mapping) lives in [`crate::issue_catalog`] — keep these functions about
//! parsing diagnostic output and thresholds only. Everything here must be
//! deterministic: time comes from `ctx.now`, environment state (temp-file
//! count) is injected by the caller.

use crate::evidence::size::format_bytes;
use crate::issue_catalog::{DetectCtx, Detection, IssueSeverity};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone)]
struct TaskArray(Arc<Value>);

impl std::ops::Deref for TaskArray {
    type Target = [Value];
    fn deref(&self) -> &[Value] {
        self.0.as_array().map_or(&[], Vec::as_slice)
    }
}

impl<'a> IntoIterator for &'a TaskArray {
    type Item = &'a Value;
    type IntoIter = std::slice::Iter<'a, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.as_array().map_or([].iter(), |v| v.as_slice().iter())
    }
}

/// Parse the diagnostic output for `task_id` as a JSON array, if the task
/// succeeded. The common shape for WMI-backed tasks.
fn task_array(ctx: &DetectCtx, task_id: &str) -> Option<TaskArray> {
    let json = ctx.cached_task_json(task_id)?;
    if json.is_array() {
        Some(TaskArray(json))
    } else {
        None
    }
}

/// Parse the diagnostic output for `task_id` as a JSON object.
fn task_object(ctx: &DetectCtx, task_id: &str) -> Option<Arc<Value>> {
    let json = ctx.cached_task_json(task_id)?;
    if json.is_object() { Some(json) } else { None }
}

/// Read a JSON value as u64 whether it arrived as a number OR a numeric
/// string. WMI marshals CIM `uint64` properties (e.g. `Win32_LogicalDisk`'s
/// `Size`/`FreeSpace`) as `VT_BSTR`, so they reach us as JSON strings — a
/// plain `.as_u64()` silently returns `None` on real hardware.
pub(crate) fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Inclusive minimum for fixed volumes. Classification uses bytes before rounding.
pub const MIN_FREE_PERCENT: u8 = 10;

/// Shared by the rule, evidence and capacity meter. Compare the original
/// integers, including when the last few bytes are below f64 precision.
#[derive(Clone, Copy)]
pub(crate) struct DiskSpace<'a> {
    pub name: &'a str,
    pub free: u64,
    pub capacity: u64,
}

impl<'a> DiskSpace<'a> {
    pub fn read(disk: &'a Value) -> Option<Self> {
        let name = disk["Name"].as_str()?.trim();
        let free = json_u64(&disk["FreeSpace"])?;
        let capacity = json_u64(&disk["Size"])?;
        (!name.is_empty() && capacity > 0 && free <= capacity).then_some(Self {
            name,
            free,
            capacity,
        })
    }

    pub fn minimum_free(self) -> u64 {
        let whole = u128::from(self.capacity) * u128::from(MIN_FREE_PERCENT);
        u64::try_from(whole.div_ceil(100)).unwrap_or(self.capacity)
    }

    pub fn cmp_free(&self, other: &Self) -> std::cmp::Ordering {
        let lhs = u128::from(self.free) * u128::from(other.capacity);
        let rhs = u128::from(other.free) * u128::from(self.capacity);
        lhs.cmp(&rhs).then_with(|| self.name.cmp(other.name))
    }

    /// Never print a percentage suggesting the threshold has been met
    /// when the space needed to reach it is less than a rounding unit.
    pub fn percentage(self) -> String {
        let capacity = u128::from(self.capacity);
        let hundredths = (u128::from(self.free) * 10_000 + capacity / 2).checked_div(capacity);
        let Some(n) = hundredths else {
            return "unknown".into();
        };
        if self.free < self.minimum_free() && n >= u128::from(MIN_FREE_PERCENT) * 100 {
            return format!("below {MIN_FREE_PERCENT}%");
        }
        format!("{}.{:02}%", n / 100, n % 100)
    }
}

pub fn detect_low_disk_space(ctx: &DetectCtx) -> Option<Detection> {
    let disks = task_array(ctx, "logical_disk")?;
    let disk = disks
        .iter()
        .filter_map(DiskSpace::read)
        .filter(|d| d.free < d.minimum_free())
        .min_by(DiskSpace::cmp_free)?;
    let drive = disk.name;
    let description = format!(
        "The disk '{drive}' is running low on space ({} free).",
        disk.percentage()
    );
    // A breakdown covers a single volume. With missing or unrelated evidence,
    // leave the default action (Storage settings) in place.
    if let Some(report) = task_object(ctx, "disk_usage")
        && report["drive"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(drive))
        && json_u64(&report["total_bytes"]) == Some(disk.capacity)
        && let Some((items, action)) = space_guidance(&report)
    {
        return Some(
            Detection::new(format!("{description} Largest items: {items}."))
                .with_remediation(action),
        );
    }
    Some(Detection::new(description))
}

/// Apply the same minimum size to local findings and reviewed summaries.
pub(crate) fn large_item_threshold(total: u64) -> u64 {
    const MIN_BYTES: u64 = 1024 * 1024 * 1024;
    MIN_BYTES.min((total / 100).saturating_mul(2).max(1))
}

/// Rank fully measured items at or above 1 GiB or 2% of the volume.
/// The advice and the chosen action always describe the same measurements.
fn space_guidance(usage: &Value) -> Option<(String, &'static str)> {
    if usage["error"]
        .as_str()
        .is_some_and(|error| !error.trim().is_empty())
    {
        return None;
    }
    let total = json_u64(&usage["total_bytes"]).filter(|total| *total > 0)?;
    let threshold = large_item_threshold(total);
    let mut consumers: Vec<_> = usage["consumers"]
        .as_array()?
        .iter()
        .filter_map(|consumer| {
            if ["missing", "access_denied", "truncated"]
                .iter()
                .any(|key| consumer[*key] == true)
            {
                return None;
            }
            let bytes = json_u64(&consumer["bytes"])?;
            let remediation = consumer["remediation"].as_str()?;
            let action = ALTERNATE_SPACE_REMEDIATIONS
                .iter()
                .copied()
                .find(|&known| known == remediation)?;
            let label = consumer["label"]
                .as_str()
                .or_else(|| consumer["id"].as_str())?;
            (bytes >= threshold).then_some((label, bytes, action))
        })
        .collect();
    consumers.sort_by_key(|&(_, bytes, _)| std::cmp::Reverse(bytes));
    let &(_, _, remediation) = consumers.first()?;
    let items = consumers
        .iter()
        .take(3)
        .map(|(label, bytes, _)| format!("{label} {}", format_bytes(*bytes)))
        .collect::<Vec<_>>()
        .join(", ");
    Some((items, remediation))
}

/// Personal folders are candidates for review. Their contents may be needed.
pub fn detect_space_consumers(ctx: &DetectCtx) -> Option<Detection> {
    let report = task_object(ctx, "disk_usage")?;
    let drive = report["drive"].as_str()?.trim();
    if drive.is_empty() {
        return None;
    }
    let (items, action) = space_guidance(&report)?;
    Some(
        Detection::new(format!(
            "Largest measured items on {drive} to review: {items}."
        ))
        .with_remediation(action),
    )
}

/// The remediations `space_consumers` may select; mirrors its spec.
const ALTERNATE_SPACE_REMEDIATIONS: [&str; 7] = [
    "open_storage_settings",
    "open_downloads_folder",
    "clear_temp_files",
    "clear_windows_temp",
    "empty_recycle_bin",
    "windows_update_reset",
    "open_disk_cleanup",
];

pub(crate) fn fragmentation(row: &Value) -> Option<u64> {
    json_u64(&row["fragmentation_percent"]).filter(|percent| *percent <= 100)
}

pub(crate) const MAX_FRAGMENTATION_PERCENT: u64 = 20;

pub fn detect_disk_fragmentation(ctx: &DetectCtx) -> Option<Detection> {
    for disk in &task_array(ctx, "disk_fragmentation")? {
        if let Some(fragmentation) = fragmentation(disk)
            && fragmentation > MAX_FRAGMENTATION_PERCENT
        {
            return Some(Detection::new(format!(
                "The disk '{}' has {}% fragmentation.",
                disk["drive"].as_str().unwrap_or("Unknown"),
                fragmentation
            )));
        }
    }
    None
}

pub fn detect_unsigned_drivers(ctx: &DetectCtx) -> Option<Detection> {
    let drivers = task_array(ctx, "drivers_list")?;
    let unsigned_count = drivers
        .iter()
        .filter(|d| d["IsSigned"].as_bool() == Some(false))
        .count();
    if unsigned_count > 0 {
        return Some(Detection::new(format!(
            "Found {} unsigned driver(s) that could cause instability.",
            unsigned_count
        )));
    }
    None
}

/// A row is settled when it can no longer turn out to be an unsigned driver:
/// Windows reported its signature state, or reported none because the device
/// has no driver installed. Such a row has no version, date or provider, so
/// there is nothing to sign. A missing state on a row that does carry a
/// driver stays open.
fn signature_settled(driver: &Value) -> bool {
    match driver.get("IsSigned") {
        Some(Value::Bool(_)) => true,
        Some(Value::Null) => ["DriverVersion", "DriverDate", "DriverProviderName"]
            .iter()
            .all(|field| match driver.get(*field) {
                Some(Value::Null) => true,
                Some(Value::String(text)) => text.trim().is_empty(),
                _ => false,
            }),
        _ => false,
    }
}

/// A clean signature verdict needs every row settled and at least one
/// measured signature, so a list without driver details never reads clean.
pub(crate) fn driver_signatures_measured(drivers: &[Value]) -> bool {
    drivers.iter().any(|driver| driver["IsSigned"].is_boolean())
        && drivers.iter().all(signature_settled)
}

pub fn detect_event_log_errors(ctx: &DetectCtx) -> Option<Detection> {
    // Rows below Error level follow the error rows as context for the
    // guides. They are never counted as errors.
    let errors = task_array(ctx, "event_logs")?
        .iter()
        .filter(|row| crate::evidence::is_error_log_row(row))
        .count();
    if errors == 0 {
        return None;
    }
    Some(Detection::new(format!(
        "Found {errors} error(s) in system event logs."
    )))
}

pub(crate) const CORE_SERVICES: [&str; 5] = ["wuauserv", "BITS", "Spooler", "Themes", "AudioSrv"];

pub(crate) fn service_row(row: &Value) -> (&str, &str, &str) {
    (
        row["Name"].as_str().unwrap_or_default(),
        row["StartMode"].as_str().unwrap_or_default(),
        row["State"].as_str().unwrap_or_default(),
    )
}

/// Shared by detection and the broker's last, independent read of Windows
/// service state. No machine-provided service name is ever used as an argument.
#[derive(Default)]
pub struct CoreServices {
    eligible: Vec<&'static str>,
    complete: bool,
}

impl CoreServices {
    /// Require a single stable observation per supported service. Missing
    /// or transitional status prevents a clean verdict and an automatic run.
    pub fn inspect<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>) -> Self {
        let mut seen = [false; CORE_SERVICES.len()];
        let mut inventory = Self {
            eligible: Vec::new(),
            complete: true,
        };
        for (name, mode, state) in rows {
            let Some(i) = CORE_SERVICES
                .iter()
                .position(|known| known.eq_ignore_ascii_case(name))
            else {
                continue;
            };
            if std::mem::replace(&mut seen[i], true) {
                inventory.complete = false;
                continue;
            }
            match (mode, state) {
                ("Auto", "Stopped") => inventory.eligible.push(CORE_SERVICES[i]),
                ("Auto", "Running") | ("Manual" | "Disabled", _) => {}
                _ => inventory.complete = false,
            }
        }
        inventory.complete &= seen.into_iter().all(|v| v);
        inventory
    }

    /// Only these literal names may run, and only after a complete check.
    #[must_use]
    pub fn targets(self) -> Option<Vec<&'static str>> {
        self.complete.then_some(self.eligible)
    }
}

pub fn detect_stopped_services(ctx: &DetectCtx) -> Option<Detection> {
    let services = task_array(ctx, "services")?;
    let inventory = CoreServices::inspect(services.iter().map(service_row));
    let complete = inventory.complete;
    let stopped = inventory.eligible;
    if stopped.is_empty() {
        return None;
    }
    let detection = Detection::new(format!(
        "{} stopped automatic core service(s) · {}.{}",
        stopped.len(),
        stopped.join(", "),
        if complete {
            ""
        } else {
            " Other core services could not be confirmed, so nothing is started automatically."
        }
    ));
    // Only a complete, stable inventory may arm the automatic start.
    Some(if complete {
        detection
    } else {
        detection.withhold_remediation()
    })
}

/// A single scan and each live observation use the same CPU and RAM threshold.
pub const HIGH_USAGE_PERCENT: u8 = 90;

pub(crate) fn usage_percent(value: &Value) -> Option<u64> {
    json_u64(value).filter(|v| *v <= 100)
}

pub(crate) fn commit_counters(memory: &Value) -> Option<(u64, u64)> {
    let total = json_u64(&memory["TotalPageFileMBytes"])?;
    let available = json_u64(&memory["AvailablePageFileMBytes"])?;
    (total > 0 && available <= total).then_some((total, available))
}

/// FIXED in the catalog refactor: the performance task emits
/// `cpu_performance.LoadPercentage` (native_diagnostics get_performance_data),
/// not `PercentProcessorTime` — the old detector never fired on real data.
pub fn detect_high_cpu_usage(ctx: &DetectCtx) -> Option<Detection> {
    let performance = task_object(ctx, "performance")?;
    let cpu_usage = usage_percent(&performance["cpu_performance"]["LoadPercentage"])?;
    if cpu_usage >= u64::from(HIGH_USAGE_PERCENT) {
        return Some(Detection::new(format!("CPU usage is at {}%.", cpu_usage)));
    }
    None
}

/// FIXED in the catalog refactor: the performance task emits
/// `memory_performance.UsedPercent` directly (dwMemoryLoad), not
/// `TotalVisibleMemorySize`/`FreePhysicalMemory` — the old detector never
/// fired on real data.
pub fn detect_high_memory_usage(ctx: &DetectCtx) -> Option<Detection> {
    let performance = task_object(ctx, "performance")?;
    let used_percent = usage_percent(&performance["memory_performance"]["UsedPercent"])?;
    if used_percent >= u64::from(HIGH_USAGE_PERCENT) {
        return Some(Detection::new(format!(
            "Memory usage is at {}%.",
            used_percent
        )));
    }
    None
}

/// Installed hotfixes are historical. Only a count or list from a live
/// source can establish how many updates are pending.
pub(crate) fn pending_update_count(report: &Value) -> Option<u64> {
    match (
        report.get("pending_update_count"),
        report.get("pending_updates"),
    ) {
        (Some(count), Some(list)) => {
            let count = json_u64(count)?;
            (count == list.as_array()?.len() as u64).then_some(count)
        }
        (Some(count), None) => json_u64(count),
        (None, Some(list)) => Some(list.as_array()?.len() as u64),
        (None, None) => None,
    }
}

pub fn detect_pending_windows_updates(ctx: &DetectCtx) -> Option<Detection> {
    let update_info = task_object(ctx, "windows_update")?;
    let pending_count = pending_update_count(&update_info)?;
    if pending_count > 0 {
        return Some(Detection::new(format!(
            "Windows reports {} pending update(s).",
            pending_count
        )));
    }
    None
}

/// Only a later success for the same update resolves an identified failure.
/// A failure that names no update (event 25, "failed to check for updates")
/// can never be matched per update, so any later success resolves it.
pub(crate) fn update_recovered(events: &Value, failure: &Value) -> bool {
    let Some(successes) = events.get("successes") else {
        // Earlier collectors reported only this aggregate. Keep their contract
        // when replaying history. Never use the aggregate for per-update data.
        return json_u64(&events["successes_after_last_failure"]).is_some_and(|n| n > 0);
    };
    let Some(failed_at) = json_u64(&failure["time_secs"]) else {
        return false;
    };
    let field = |row: &Value, key: &str| {
        row[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let identified =
        field(failure, "update_guid").is_some() || field(failure, "update_title").is_some();
    successes.as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            if !json_u64(&row["time_secs"]).is_some_and(|s| s > failed_at) {
                return false;
            }
            if !identified {
                return true;
            }
            match (field(failure, "update_guid"), field(row, "update_guid")) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(&b),
                _ => field(failure, "update_title")
                    .is_some_and(|title| field(row, "update_title").as_ref() == Some(&title)),
            }
        })
    })
}

pub fn detect_windows_update_failing(ctx: &DetectCtx) -> Option<Detection> {
    use crate::evidence::windows_update::{
        decode_hresult, format_code, parse_error_code, postponed,
    };

    let events = task_object(ctx, "windows_update_events")?;
    // A package postponed because its app was open is not a failed update.
    let failures: Vec<&Value> = events["failures"]
        .as_array()?
        .iter()
        .filter(|failure| !postponed(failure))
        .collect();
    let newest = failures
        .iter()
        .filter(|failure| !update_recovered(&events, failure))
        .max_by_key(|failure| json_u64(&failure["time_secs"]))?;
    let raw_code = newest["error_code"].as_str().unwrap_or_default();
    let decoded = parse_error_code(raw_code).map(decode_hresult);
    let title = newest["update_title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or("an update");
    let window_days = json_u64(&events["window_days"]).unwrap_or(30);
    let description = match decoded {
        Some(info) => format!(
            "Windows Update failed to install {title} with {} ({}): {} Cause: {}. {} failure(s) in the last {window_days} days. This update has no matching later success.",
            format_code(info.code),
            info.name,
            info.plain,
            info.family.label(),
            failures.len()
        ),
        None => format!(
            "Windows Update failed to install {title} ({}). {} failure(s) in the last {window_days} days. This update has no matching later success.",
            if raw_code.is_empty() {
                "no error code"
            } else {
                raw_code
            },
            failures.len()
        ),
    };
    let detection = Detection::new(description);
    Some(match decoded {
        Some(info) => detection.with_remediation(info.family.remediation()),
        None => detection,
    })
}

pub fn detect_windows_update_service_disabled(ctx: &DetectCtx) -> Option<Detection> {
    let services = task_array(ctx, "services")?;
    let disabled = services.iter().any(|service| {
        service["Name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("wuauserv"))
            && service["StartMode"]
                .as_str()
                .is_some_and(|mode| mode.eq_ignore_ascii_case("Disabled"))
    });
    disabled.then(|| {
        Detection::new(
            "The Windows Update service (wuauserv) is set to Disabled, so Windows cannot download or install updates.",
        )
    })
}

/// What the `firewall_status` evidence establishes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FirewallVerdict {
    /// Something filters traffic: every Windows Firewall profile is on, or a
    /// firewall registered with Security Center is enabled.
    Protected,
    /// Nothing is known to filter traffic. The text names what is off.
    Off(String),
    /// The evidence settles neither.
    Unknown,
}

pub(crate) const FIREWALL_PROFILES: [&str; 3] = ["Domain", "Private", "Public"];

/// The firewalls Security Center lists. Windows Firewall is not one of them.
struct RegisteredFirewalls<'a> {
    enabled: bool,
    disabled: Vec<&'a str>,
    /// Every row carried a state.
    complete: bool,
}

fn registered_firewalls(products: &[Value]) -> RegisteredFirewalls<'_> {
    let mut found = RegisteredFirewalls {
        enabled: false,
        disabled: Vec::new(),
        complete: true,
    };
    for product in products {
        // Windows Security Center productState is a packed bitfield, NOT a
        // single enum value. The enabled/disabled state is the second byte
        // (bits 8-15): the 0x10 bit set => ON; 0x00/0x01 => OFF.
        match json_u64(&product["productState"]).map(|state| ((state >> 8) & 0x10) != 0) {
            Some(true) => found.enabled = true,
            Some(false) => found
                .disabled
                .push(product["displayName"].as_str().unwrap_or("Firewall")),
            None => found.complete = false,
        }
    }
    found
}

/// One Windows Firewall profile: on, off, or `None` when Windows did not
/// say. `Enabled` is 1 or 0; a policy store reports 2 for "not configured",
/// which is no statement about the effective state.
pub(crate) fn firewall_profile(profiles: &Value, profile: &str) -> Option<bool> {
    let mut states = profiles
        .as_array()?
        .iter()
        .filter(|row| {
            row["Name"]
                .as_str()
                .is_some_and(|name| name.trim().eq_ignore_ascii_case(profile))
        })
        .map(|row| match json_u64(&row["Enabled"]) {
            Some(1) => Some(true),
            Some(0) => Some(false),
            _ => None,
        });
    let state = states.next()??;
    states.all(|other| other == Some(state)).then_some(state)
}

fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Decide from both firewall sources. Another enabled firewall legitimately
/// turns Windows Firewall off, so a profile that is off counts only when the
/// product list was read and holds no enabled firewall.
pub(crate) fn firewall_verdict(report: &Value) -> FirewallVerdict {
    let products = match report {
        // Stored scans hold the bare Security Center rows and nothing about
        // the Windows Firewall profiles. Their verdicts stay as they were.
        Value::Array(products) => {
            let found = registered_firewalls(products);
            return if products.is_empty() || !found.complete {
                FirewallVerdict::Unknown
            } else if found.enabled {
                FirewallVerdict::Protected
            } else {
                FirewallVerdict::Off(format!("{} disabled.", found.disabled.join(", ")))
            };
        }
        Value::Object(_) => report["products"]
            .as_array()
            .map(|products| registered_firewalls(products)),
        _ => return FirewallVerdict::Unknown,
    };
    if products.as_ref().is_some_and(|found| found.enabled) {
        return FirewallVerdict::Protected;
    }
    let profiles = FIREWALL_PROFILES.map(|profile| firewall_profile(&report["profiles"], profile));
    if profiles.iter().all(|state| *state == Some(true)) {
        return FirewallVerdict::Protected;
    }
    let off: Vec<&str> = FIREWALL_PROFILES
        .into_iter()
        .zip(profiles)
        .filter_map(|(profile, state)| (state == Some(false)).then_some(profile))
        .collect();
    match products {
        Some(found) if found.complete && !off.is_empty() => {
            let others = if found.disabled.is_empty() {
                String::new()
            } else {
                format!(
                    " {} also report(s) a disabled state.",
                    listed(&found.disabled)
                )
            };
            FirewallVerdict::Off(format!(
                "Windows Firewall is off for the {} network profile{}.{others}",
                listed(&off),
                if off.len() == 1 { "" } else { "s" }
            ))
        }
        _ => FirewallVerdict::Unknown,
    }
}

pub fn detect_firewall_disabled(ctx: &DetectCtx) -> Option<Detection> {
    let report = ctx.cached_task_json("firewall_status")?;
    match firewall_verdict(&report) {
        FirewallVerdict::Off(description) => Some(Detection::new(description)),
        FirewallVerdict::Protected | FirewallVerdict::Unknown => None,
    }
}

pub fn detect_temp_files(ctx: &DetectCtx) -> Option<Detection> {
    let count = ctx.temp_file_count?;
    if count > 100 {
        return Some(Detection::new(format!(
            "Found {} files in temp directory.",
            count
        )));
    }
    None
}

/// WMI can explicitly return null for an unconfigured list. A field that
/// was never collected or an unexpected shape cannot establish an empty list.
pub(crate) fn has_address(adapter: &Value, key: &str) -> Option<bool> {
    match adapter.get(key)? {
        Value::Null => Some(false),
        Value::String(text) => Some(!text.trim().is_empty()),
        Value::Array(entries) => {
            if entries
                .iter()
                .any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
            {
                Some(true)
            } else {
                entries.iter().all(Value::is_string).then_some(false)
            }
        }
        _ => None,
    }
}

pub(crate) fn dns_configured(adapters: &[Value]) -> bool {
    let mut routed = false;
    for row in adapters {
        match has_address(row, "DefaultIPGateway") {
            Some(false) => continue,
            Some(true) if has_address(row, "DNSServerSearchOrder") == Some(true) => routed = true,
            _ => return false,
        }
    }
    routed
}

/// WMI lists only IPv4 DNS servers. An adapter with a routable IPv6 address
/// can have IPv6 ones, so an empty list proves nothing about it.
fn may_use_ipv6_dns(adapter: &Value) -> bool {
    adapter["IPAddress"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|address| address.as_str()?.parse::<std::net::Ipv6Addr>().ok())
        .any(|address| !address.is_unicast_link_local() && !address.is_loopback())
}

/// Flag only an adapter with an active route and a known empty DNS list.
pub fn detect_dns_misconfigured(ctx: &DetectCtx) -> Option<Detection> {
    for adapter in &task_array(ctx, "network_adapter")? {
        if has_address(adapter, "DefaultIPGateway") == Some(true)
            && has_address(adapter, "DNSServerSearchOrder") == Some(false)
            && !may_use_ipv6_dns(adapter)
        {
            return Some(Detection::with_severity(
                format!(
                    "Adapter '{}' has a gateway but no DNS servers configured.",
                    adapter["Description"].as_str().unwrap_or("Unknown")
                ),
                IssueSeverity::Warning,
            ));
        }
    }
    None
}

// ============================================================================
// Disk & system health
// ============================================================================

fn network_verdict(ctx: &DetectCtx) -> Option<(String, Arc<Value>)> {
    let report = task_object(ctx, "network_path")?;
    let verdict = report["verdict"].as_str()?.to_string();
    Some((verdict, report))
}

pub fn detect_no_internet(ctx: &DetectCtx) -> Option<Detection> {
    let (verdict, report) = network_verdict(ctx)?;
    match verdict.as_str() {
        "no_internet" => Some(Detection::new(
            "No network adapter is connected with a default gateway, so this PC has no route to the internet.",
        )),
        "wan_down" => Some(Detection::new(format!(
            "The router ({}) answers, but nothing beyond it does: the internet connection itself is down.",
            report["probes"]["gateway"]
                .as_str()
                .unwrap_or("default gateway")
        ))),
        _ => None,
    }
}

pub fn detect_gateway_unreachable(ctx: &DetectCtx) -> Option<Detection> {
    let (verdict, report) = network_verdict(ctx)?;
    (verdict == "gateway_unreachable").then(|| {
        Detection::new(format!(
            "The router ({}) did not answer and nothing beyond it could be reached.",
            report["probes"]["gateway"]
                .as_str()
                .unwrap_or("default gateway")
        ))
    })
}

pub fn detect_dns_resolution_failing(ctx: &DetectCtx) -> Option<Detection> {
    let (verdict, report) = network_verdict(ctx)?;
    (verdict == "dns_resolution_failing").then(|| {
        Detection::new(format!(
            "The internet is reachable but {} did not resolve: DNS is misconfigured or the resolver is down.",
            report["dns_probe_host"].as_str().unwrap_or("a well-known name")
        ))
    })
}

/// `MSFT_PhysicalDisk.OperationalStatus` codes that report a problem, worst
/// first.
const DISK_STATES: [(u64, &str); 10] = [
    (0xD004, "Failed Media"),
    (7, "Non-Recoverable Error"),
    (6, "Error"),
    (0xD007, "IO Error"),
    (13, "Lost Communication"),
    (12, "No Contact"),
    (5, "Predictive Failure"),
    (4, "Stressed"),
    (3, "Degraded"),
    (16, "Supporting Entity in Error"),
];

fn disk_state(code: u64) -> Option<&'static str> {
    let known = DISK_STATES.iter().find(|(known, _)| *known == code);
    known.map(|(_, name)| *name)
}

/// The state that matters most among a disk's `OperationalStatus` codes, and
/// whether it is a problem. A code that is not known here is never "OK".
#[must_use]
pub fn disk_operation(codes: &[u64]) -> (&'static str, bool) {
    if let Some((_, name)) = DISK_STATES.iter().find(|(code, _)| codes.contains(code)) {
        return (name, true);
    }
    if !codes.is_empty() && codes.iter().all(|code| *code == 2) {
        return ("OK", false);
    }
    ("Unknown", false)
}

pub(crate) fn operational_status_known(disk: &Value) -> bool {
    let known = |v: &Value| {
        json_u64(v).is_some_and(|code| matches!(code, 2..=7) || disk_state(code).is_some())
    };
    match &disk["OperationalStatus"] {
        Value::Array(states) => !states.is_empty() && states.iter().all(known),
        Value::Null => disk["OperationalStatusText"].as_str().is_some_and(|text| {
            matches!(
                text.trim().to_ascii_lowercase().as_str(),
                "ok" | "degraded"
                    | "stressed"
                    | "predictive failure"
                    | "error"
                    | "non-recoverable error"
                    | "failed media"
                    | "io error"
                    | "lost communication"
                    | "no contact"
                    | "supporting entity in error"
            )
        }),
        other => known(other),
    }
}

/// Whether a disk explicitly reported a healthy state in either collector.
pub fn disk_reports_healthy(disk: &Value) -> bool {
    // Win32_DiskDrive fallback provides only text. An unrecognized numeric
    // code must not silently fall through to an optimistic text default.
    if !disk["HealthStatus"].is_null() {
        return json_u64(&disk["HealthStatus"]) == Some(0);
    }
    disk["HealthStatusText"].as_str().is_some_and(|s| {
        s.trim().eq_ignore_ascii_case("healthy") || s.trim().eq_ignore_ascii_case("ok")
    })
}

pub(crate) fn predictive_failure(disk: &Value) -> bool {
    // MSFT_PhysicalDisk.OperationalStatus is a UInt16[] array (CIM), not a
    // scalar — WMI renders it as a JSON array. 5 = Predictive Failure (SMART).
    (match &disk["OperationalStatus"] {
            Value::Array(states) => states.iter().any(|s| json_u64(s) == Some(5)),
            other => json_u64(other) == Some(5),
        }) || disk["OperationalStatusText"]
            .as_str()
            .is_some_and(|status| status.trim().eq_ignore_ascii_case("predictive failure"))
            // The Win32_DiskDrive fallback reports SMART prediction as its
            // `Status` text, carried here as `HealthStatusText`.
            || disk["HealthStatusText"]
                .as_str()
                .is_some_and(|status| status.trim().eq_ignore_ascii_case("pred fail"))
}

pub fn detect_smart_failure_predicted(ctx: &DetectCtx) -> Option<Detection> {
    let health = task_object(ctx, "chkdsk")?;
    for disk in health["disks"].as_array()? {
        if predictive_failure(disk) {
            return Some(Detection::new(format!(
                "Disk '{}' is predicting imminent failure (SMART). Back up your data NOW.",
                disk["Model"].as_str().unwrap_or("Unknown")
            )));
        }
    }
    None
}

pub(crate) fn disk_warning(disk: &Value) -> Option<Detection> {
    let mut warning: Option<Detection> = None;
    let model = disk["Model"].as_str().unwrap_or("Unknown");
    // MSFT_PhysicalDisk HealthStatus: 0 Healthy, 1 Warning, 2 Unhealthy
    match json_u64(&disk["HealthStatus"]) {
        Some(2) => {
            return Some(Detection::with_severity(
                format!("Disk '{model}' reports UNHEALTHY status. Back up your data immediately."),
                IssueSeverity::Critical,
            ));
        }
        Some(1) => {
            warning.get_or_insert_with(|| {
                Detection::new(format!("Disk '{model}' reports degraded health."))
            });
        }
        _ => {}
    }

    let health_text = disk["HealthStatusText"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if health_text == "unhealthy" {
        return Some(Detection::with_severity(
            format!("Disk '{model}' reports UNHEALTHY status. Back up your data immediately."),
            IssueSeverity::Critical,
        ));
    }
    // Win32_DiskDrive fallback vocabulary (CIM_ManagedSystemElement.Status).
    // `Win32_DiskDrive.Status`: the disk failed, or Windows can no longer
    // reach a disk it lists.
    if matches!(
        health_text.as_str(),
        "error" | "nonrecover" | "lost comm" | "no contact"
    ) {
        return Some(Detection::with_severity(
            format!("Disk '{model}' reports an error status. Back up your data immediately."),
            IssueSeverity::Critical,
        ));
    }
    if matches!(health_text.as_str(), "degraded" | "stressed" | "pred fail") {
        warning.get_or_insert_with(|| {
            Detection::new(format!("Disk '{model}' reports degraded health."))
        });
    }
    if health_text == "warning" {
        warning.get_or_insert_with(|| {
            Detection::new(format!("Disk '{model}' reports degraded health."))
        });
    }

    let operational_codes: Vec<u64> = match &disk["OperationalStatus"] {
        Value::Array(states) => states.iter().filter_map(json_u64).collect(),
        other => json_u64(other).into_iter().collect(),
    };
    // Errors, failed media, and a disk Windows can no longer reach.
    if operational_codes
        .iter()
        .any(|code| matches!(*code, 6 | 7 | 12 | 13 | 0xD004 | 0xD007))
    {
        return Some(Detection::with_severity(
            format!("Disk '{model}' reports an operational error. Back up your data immediately."),
            IssueSeverity::Critical,
        ));
    }
    if operational_codes
        .iter()
        .any(|code| matches!(*code, 3 | 4 | 16))
    {
        warning.get_or_insert_with(|| {
            Detection::new(format!(
                "Disk '{model}' reports degraded operational status."
            ))
        });
    }

    let operational_text = disk["OperationalStatusText"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(
        operational_text.as_str(),
        "error"
            | "non-recoverable error"
            | "failed media"
            | "io error"
            | "lost communication"
            | "no contact"
    ) {
        return Some(Detection::with_severity(
            format!("Disk '{model}' reports an operational error. Back up your data immediately."),
            IssueSeverity::Critical,
        ));
    }
    if matches!(
        operational_text.as_str(),
        "degraded" | "stressed" | "supporting entity in error"
    ) {
        warning.get_or_insert_with(|| {
            Detection::new(format!(
                "Disk '{model}' reports degraded operational status."
            ))
        });
    }
    warning
}

pub fn detect_disk_unhealthy(ctx: &DetectCtx) -> Option<Detection> {
    let health = task_object(ctx, "chkdsk")?;
    let mut warning = None;
    for disk in health["disks"].as_array()? {
        if let Some(result) = disk_warning(disk) {
            if result.severity == Some(IssueSeverity::Critical) {
                return Some(result);
            }
            warning.get_or_insert(result);
        }
    }
    if let Some(warning) = warning {
        return Some(warning);
    }
    if health["errors_found"].as_bool() == Some(true) {
        return Some(Detection::new(
            "Disk health check reported errors.".to_string(),
        ));
    }
    None
}

pub fn detect_dism_corruption(ctx: &DetectCtx) -> Option<Detection> {
    crate::windows_image::ImageHealth::read(ctx).detection()
}

/// The remediations `bsod_recent` may select; mirrors its spec.
const BSOD_REMEDIATIONS: [&str; 4] = [
    "open_device_manager",
    "open_memory_diagnostic",
    "schedule_memory_diagnostic",
    "sfc_scannow",
];

/// Prefer the recorded bugcheck instant. Copying a dump to a new directory
/// changes its creation date, not the date of the original incident.
pub(crate) fn dump_time(dump: &Value, now: crate::Timestamp) -> Option<i64> {
    dump["bugcheck"]["crash_time"]
        .as_str()
        .and_then(|s| crate::Timestamp::from_iso_string(s).ok())
        .map(|t| t.secs)
        .or_else(|| json_u64(&dump["created"]).and_then(|created| i64::try_from(created).ok()))
        .filter(|secs| (1..=now.secs.saturating_add(300)).contains(secs))
}

pub fn detect_bsod_recent(ctx: &DetectCtx) -> Option<Detection> {
    let minidump = task_object(ctx, "minidump")?;
    let dumps = minidump["dumps"].as_array()?;
    let thirty_days_ago = ctx.now.secs.saturating_sub(30 * 24 * 3600);
    let recent: Vec<_> = dumps
        .iter()
        .filter_map(|dump| Some((dump_time(dump, ctx.now)?, dump)))
        .filter(|(created, _)| *created >= thirty_days_ago)
        .collect();
    let count = recent.len();
    let (_, newest) = recent.into_iter().max_by_key(|(at, _)| *at)?;
    let bugcheck = &newest["bugcheck"];
    let Some(name) = bugcheck["name"].as_str() else {
        return Some(Detection::new(format!(
            "{count} blue-screen crash dump(s) from the last 30 days."
        )));
    };
    let code = bugcheck["code"].as_str().unwrap_or("?");
    let module = bugcheck["faulting_module"]
        .as_str()
        .map(|module| format!(" in {module}"))
        .unwrap_or_default();
    let cause_label = bugcheck["cause_label"]
        .as_str()
        .unwrap_or("cause not recognised");
    let plain = bugcheck["plain"].as_str().unwrap_or_default();
    let next_action = bugcheck["next_action"].as_str().unwrap_or_default();
    let description = format!(
        "Latest crash: {name} ({code}){module} — {cause_label}. {plain} {next_action} {count} crash dump(s) in the last 30 days."
    );
    let detection = Detection::new(description);
    let remediation = bugcheck["remediation"].as_str().and_then(|chosen| {
        BSOD_REMEDIATIONS
            .iter()
            .copied()
            .find(|known| *known == chosen)
    });
    Some(match remediation {
        Some(remediation) => detection.with_remediation(remediation),
        None => detection,
    })
}

// ============================================================================
// Critical event codes (source task: event_codes_critical)
// ============================================================================

/// Total count + most recent sample for a source (optionally a code subset)
/// from the aggregated event_codes_critical output.
fn event_code_count(ctx: &DetectCtx, rule: &str) -> Option<(u64, String)> {
    let &(_, source, codes) = crate::evidence::CRITICAL_EVENTS
        .iter()
        .find(|(id, _, _)| *id == rule)?;
    let data = task_object(ctx, "event_codes_critical")?;
    let mut total = 0u64;
    let mut sample = String::new();
    for event in data["events"].as_array()? {
        if event["source"].as_str() != Some(source) {
            continue;
        }
        let code = json_u64(&event["code"]).unwrap_or(0);
        if !codes.is_empty() && !codes.iter().any(|&c| u64::from(c) == code) {
            continue;
        }
        total += json_u64(&event["count"]).unwrap_or(0);
        if sample.is_empty()
            && let Some(message) = event["sample_message"].as_str()
        {
            sample = message.to_string();
        }
    }
    if total > 0 {
        Some((total, sample))
    } else {
        None
    }
}

pub fn detect_kernel_power_crashes(ctx: &DetectCtx) -> Option<Detection> {
    let (count, _) = event_code_count(ctx, "kernel_power_crashes")?;
    Some(Detection::new(format!(
        "{} Kernel-Power 41 event(s) in the last 7 days - the system lost power or crashed without a clean shutdown.",
        count
    )))
}

pub fn detect_unexpected_shutdowns(ctx: &DetectCtx) -> Option<Detection> {
    let (count, _) = event_code_count(ctx, "unexpected_shutdowns")?;
    Some(Detection::new(format!(
        "{} unexpected shutdown(s) (event 6008) in the last 7 days.",
        count
    )))
}

pub fn detect_disk_io_errors(ctx: &DetectCtx) -> Option<Detection> {
    let (count, _) = event_code_count(ctx, "disk_io_errors")?;
    let severity = if count >= 5 {
        Some(IssueSeverity::Critical)
    } else {
        None
    };
    Some(Detection {
        severity,
        description: format!(
            "{} disk I/O error event(s) (codes 7/51/153) in the last 7 days. Check cables and back up the affected disk.",
            count
        ),
        remediation_id: None,
        remediation_withheld: false,
    })
}

pub fn detect_whea_errors(ctx: &DetectCtx) -> Option<Detection> {
    let (count, _) = event_code_count(ctx, "whea_errors")?;
    let severity = if count >= 5 {
        Some(IssueSeverity::Critical)
    } else {
        None
    };
    Some(Detection {
        severity,
        description: format!(
            "{} hardware error event(s) (WHEA) in the last 7 days - possible CPU, memory or bus fault.",
            count
        ),
        remediation_id: None,
        remediation_withheld: false,
    })
}

pub fn detect_service_crash_loops(ctx: &DetectCtx) -> Option<Detection> {
    let (count, sample) = event_code_count(ctx, "service_crash_loops")?;
    if count < 3 {
        return None;
    }
    let mut description = format!(
        "{} service crash event(s) (7031/7034) in the last 7 days.",
        count
    );
    if !sample.is_empty() {
        let head: String = sample.chars().take(120).collect();
        description.push_str(&format!(" Latest: {}", head));
    }
    Some(Detection::new(description))
}

// ============================================================================
// Devices, security, system state
// ============================================================================

pub(crate) fn device_code(row: &Value) -> Option<u32> {
    u32::try_from(json_u64(&row["ConfigManagerErrorCode"])?).ok()
}

pub fn detect_device_manager_errors(ctx: &DetectCtx) -> Option<Detection> {
    let devices = task_array(ctx, "device_errors")?;
    let problems = devices
        .iter()
        .filter_map(|row| {
            let code = device_code(row)?;
            (code != 0).then_some((row, code))
        })
        .collect::<Vec<_>>();
    if problems.is_empty() {
        return None;
    }
    let all_disabled = problems.iter().all(|(_, code)| *code == 22);
    let names = problems
        .iter()
        .filter_map(|(device, _)| device["Name"].as_str())
        .take(3)
        .collect::<Vec<_>>();
    let description = format!(
        "{} device(s) report a Device Manager problem code{}{}",
        problems.len(),
        if names.is_empty() { "" } else { ": " },
        names.join(", ")
    );
    if all_disabled {
        Some(Detection::with_severity(
            format!("{} (all are user-disabled devices).", description),
            IssueSeverity::Info,
        ))
    } else {
        Some(Detection::new(format!("{}.", description)))
    }
}

pub fn detect_defender_disabled(ctx: &DetectCtx) -> Option<Detection> {
    let products = task_array(ctx, "defender_status")?;
    if products.is_empty() {
        return None; // unknown, not "disabled"
    }
    // Any single enabled AV protects the machine; flag only when ALL are off.
    let any_enabled = products
        .iter()
        .any(|p| json_u64(&p["productState"]).is_some_and(|state| ((state >> 8) & 0x10) != 0));
    if any_enabled {
        return None;
    }
    let names: Vec<&str> = products
        .iter()
        .filter_map(|p| p["displayName"].as_str())
        .take(3)
        .collect();
    Some(Detection::new(format!(
        "No active antivirus: {} report(s) disabled state.",
        if names.is_empty() {
            "installed product(s)".to_string()
        } else {
            names.join(", ")
        }
    )))
}

/// Defender is the active engine only in "Normal" mode; in Passive or EDR
/// Block mode another product owns real-time protection.
pub(crate) fn defender_is_active(defender: &Value) -> bool {
    defender["AMRunningMode"]
        .as_str()
        .is_some_and(|mode| mode.trim().eq_ignore_ascii_case("Normal"))
        && ["AMServiceEnabled", "AntivirusEnabled"]
            .into_iter()
            .all(|key| defender.get(key).is_none_or(|v| v == true))
}

/// Windows reports sentinel ages when a scan or signature update has no
/// recorded date. Never print them as elapsed days.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DefenderAge {
    Days(u64),
    Unrecorded,
}

pub(crate) fn definition_age(defender: &Value) -> Option<DefenderAge> {
    match json_u64(&defender["AntivirusSignatureAge"])? {
        n @ 0..=65_534 => Some(DefenderAge::Days(n)),
        65_535 => Some(DefenderAge::Unrecorded),
        _ => None,
    }
}

pub(crate) const SCAN_AGE_DAYS: u64 = 30;
pub(crate) const SIGNATURE_AGE_DAYS: u64 = 7;

pub(crate) fn last_defender_scan(defender: &Value) -> Option<DefenderAge> {
    let age = |field: &str| {
        let value = &defender[field];
        // The ages are CIM uint32 values and "never" is their maximum. Scans
        // stored while the collector read them as signed hold -1 instead.
        if value.as_i64() == Some(-1) {
            return Some(DefenderAge::Unrecorded);
        }
        match json_u64(value)? {
            n @ 0..=65_534 => Some(DefenderAge::Days(n)),
            65_535 | 4_294_967_295 => Some(DefenderAge::Unrecorded),
            _ => None,
        }
    };
    let (quick, full) = (age("QuickScanAge"), age("FullScanAge"));
    // One recent scan is sufficient. With only one old reading the other
    // scan could have been recent, so retain an inconclusive verdict.
    match (quick, full) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(DefenderAge::Days(n)), None) | (None, Some(DefenderAge::Days(n)))
            if n <= SCAN_AGE_DAYS =>
        {
            Some(DefenderAge::Days(n))
        }
        _ => None,
    }
}

fn defender_row(ctx: &DetectCtx) -> Option<Value> {
    let health = task_object(ctx, "defender_health")?;
    health.get("defender").cloned()
}

pub fn detect_realtime_protection_off(ctx: &DetectCtx) -> Option<Detection> {
    let defender = defender_row(ctx)?;
    if !defender_is_active(&defender) {
        return None;
    }
    (defender["RealTimeProtectionEnabled"].as_bool() == Some(false)).then(|| {
        Detection::new(
            "Microsoft Defender is the active antivirus but real-time protection is turned off, so new files and downloads are not being checked.",
        )
    })
}

pub fn detect_defender_definitions_stale(ctx: &DetectCtx) -> Option<Detection> {
    let defender = defender_row(ctx)?;
    if !defender_is_active(&defender) {
        return None;
    }
    let DefenderAge::Days(age) = definition_age(&defender)? else {
        return Some(Detection::new(
            "Microsoft Defender reports no previous security intelligence update.",
        ));
    };
    (age > SIGNATURE_AGE_DAYS).then(|| {
        Detection::new(format!(
            "Microsoft Defender's security intelligence is {age} days old. Check Windows Security for updates."
        ))
    })
}

pub fn detect_defender_quick_scan_overdue(ctx: &DetectCtx) -> Option<Detection> {
    let defender = defender_row(ctx)?;
    if !defender_is_active(&defender) {
        return None;
    }
    match last_defender_scan(&defender)? {
        DefenderAge::Days(days) if days > SCAN_AGE_DAYS => Some(Detection::new(format!(
            "The last Microsoft Defender scan was {days} days ago."
        ))),
        DefenderAge::Unrecorded => Some(Detection::new(
            "Microsoft Defender reports no recorded quick or full scan.",
        )),
        DefenderAge::Days(_) => None,
    }
}

pub fn detect_pending_reboot(ctx: &DetectCtx) -> Option<Detection> {
    let reboot = task_object(ctx, "pending_reboot")?;
    let restart_required = reboot
        .get("restart_required")
        .and_then(serde_json::Value::as_bool)
        .or_else(|| reboot.get("pending").and_then(serde_json::Value::as_bool));
    if restart_required != Some(true) {
        return None;
    }
    let reasons: Vec<&str> = reboot["reasons"]
        .as_array()
        .map(|r| r.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let explanations: Vec<&str> = reasons
        .iter()
        .filter_map(|reason| match *reason {
            "windows_update" => {
                Some("Windows Update reports that installed update work still needs a restart")
            }
            "component_based_servicing" => Some(
                "Windows component servicing reports that component changes still need a restart",
            ),
            // Legacy scans may contain this low-confidence signal. Apps use
            // it for deferred cleanup, so it must never create the actionable
            // restart issue by itself.
            "pending_file_rename" | "pending_file_operations" => None,
            _ => None,
        })
        .collect();
    if explanations.is_empty() {
        return None;
    }
    Some(Detection::new(format!("{}.", explanations.join("; "))))
}

pub fn detect_page_file_pressure(ctx: &DetectCtx) -> Option<Detection> {
    let performance = task_object(ctx, "performance")?;
    let (total, available) = commit_counters(&performance["memory_performance"])?;
    let available_percent = (available as f64 / total as f64) * 100.0;
    if available_percent < 10.0 {
        // ullTotalPageFile/ullAvailPageFile report the commit LIMIT and
        // remaining COMMIT CHARGE (RAM + page file combined), not file
        // occupancy - the text must say what is actually measured
        // (2026-09-03 audit).
        return Some(Detection::new(format!(
            "Commit charge is high: only {:.1}% of the {} MB commit limit (RAM + page file) remains available.",
            available_percent, total
        )));
    }
    None
}

pub(crate) fn battery_capacity_percent(summary: &Value) -> Option<f64> {
    summary["battery_health_percentage"]
        .as_f64()
        // Zero means the report had no full-charge reading, not a dead cell.
        .filter(|v| *v > 0.0 && *v <= 150.0)
}

/// What `battery_report` returns on a PC that reports no battery, without
/// running `powercfg /batteryreport`. That report has nothing to say there
/// and took from 6 to 56 seconds on a desktop. The empty summary, with an
/// empty `power_status`, is what reads as "no battery" here.
#[must_use]
pub fn battery_report_without_a_battery() -> Value {
    serde_json::json!({
        "battery_summary": {},
        "parsed_data": false,
        "battery_present": false,
    })
}

pub(crate) fn no_battery(ctx: &DetectCtx, summary: &Value) -> bool {
    summary.get("battery_health_percentage").is_none()
        && summary.get("battery_health_status").is_none()
        && ["batteries", "battery_capacity_history"].iter().all(|key| {
            summary
                .get(*key)
                .is_none_or(|rows| rows.as_array().is_some_and(Vec::is_empty))
        })
        && ctx
            .cached_task_json("power_status")
            .is_some_and(|v| v.as_array().is_some_and(Vec::is_empty))
}

pub fn detect_battery_degraded(ctx: &DetectCtx) -> Option<Detection> {
    let report = task_object(ctx, "battery_report")?;
    let summary = &report["battery_summary"];
    let health = battery_capacity_percent(summary);
    let status = summary["battery_health_status"].as_str();
    // Earlier summaries may have a health label without a percentage. A
    // label next to a percentage was derived from it, so an unusable
    // percentage (0 means no full-charge reading) makes the label unusable too.
    let poor = summary.get("battery_health_percentage").is_none()
        && status.is_some_and(|s| s.eq_ignore_ascii_case("poor"));
    if poor || health.is_some_and(|h| h < 60.0) {
        return Some(Detection::new(format!(
            "Battery holds {}% of its design capacity.",
            health
                .map(|h| format!("{:.0}", h))
                .unwrap_or_else(|| "under 60".to_string())
        )));
    }
    None
}

pub fn detect_startup_bloat(ctx: &DetectCtx) -> Option<Detection> {
    let entries = task_array(ctx, "startup_command")?;
    let active = entries.iter().filter(|row| starts_at_sign_in(row)).count();
    if active > 15 {
        return Some(Detection::new(format!(
            "{active} startup entries are turned on. Check the measured boot delays to identify any impact."
        )));
    }
    None
}

/// Whether a startup entry runs when a person signs in. Not one that was
/// turned off. A scan without the on/off choice counts every entry.
pub(crate) fn starts_at_sign_in(row: &Value) -> bool {
    registered_for_sign_in(row) && row["Enabled"] != false
}

/// Windows' own service accounts never sign in, so entries registered for
/// them never run.
pub(crate) fn registered_for_sign_in(row: &Value) -> bool {
    const SERVICE_ACCOUNTS: [&str; 4] = ["S-1-5-18", "S-1-5-19", "S-1-5-20", ".DEFAULT"];
    let mut place = row["Location"].as_str().unwrap_or_default().split('\\');
    let service = place
        .next()
        .is_some_and(|hive| hive.eq_ignore_ascii_case("HKU"))
        && place.next().is_some_and(|account| {
            SERVICE_ACCOUNTS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(account))
        });
    !service
}

fn driver_age_applies(class: &str) -> bool {
    class.eq_ignore_ascii_case("DISPLAY") || class.eq_ignore_ascii_case("NET")
}

/// Microsoft stamps every inbox driver with 2006-06-21 whatever its real
/// age, so that date is no evidence of an old driver. The stamp is matched
/// in the text Windows returned: parsing it first applies the UTC offset,
/// which can move the date to another day.
fn inbox_driver_stamp(driver: &Value) -> bool {
    driver["DriverProviderName"]
        .as_str()
        .is_some_and(|provider| provider.trim().eq_ignore_ascii_case("Microsoft"))
        && driver["DriverDate"]
            .as_str()
            .is_some_and(|date| date.trim_start().starts_with("20060621"))
}

/// How one `drivers_list` row bears on the driver-age rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DriverAge {
    /// Not a display or network driver, or recent enough.
    Acceptable,
    Outdated,
    /// Could be an outdated display or network driver, but the row lacks the
    /// class or the date that would show it.
    Unmeasured,
}

pub(crate) fn driver_age(driver: &Value, now: crate::timestamp::Timestamp) -> DriverAge {
    if inbox_driver_stamp(driver) {
        return DriverAge::Acceptable;
    }
    let five_years_ago = now.secs.saturating_sub(5 * 365 * 24 * 3600);
    let outdated = |date: &Value| {
        date.as_str()
            .and_then(crate::timestamp::parse_wmi_datetime)
            .map(|ts| ts.secs < five_years_ago)
    };
    match driver.get("DeviceClass") {
        Some(Value::String(class)) if !class.trim().is_empty() => {
            if !driver_age_applies(class) {
                return DriverAge::Acceptable;
            }
            match outdated(&driver["DriverDate"]) {
                Some(true) => DriverAge::Outdated,
                Some(false) => DriverAge::Acceptable,
                None => DriverAge::Unmeasured,
            }
        }
        // A row without a class is not known to be a display or network
        // driver, but it could be one. It stays open when it would be
        // reported if it were: its date is old or unreadable. A recent date
        // is fine for any class, and no date at all leaves nothing to judge.
        Some(Value::Null | Value::String(_)) => match driver.get("DriverDate") {
            Some(Value::Null) => DriverAge::Acceptable,
            Some(date) if outdated(date) == Some(false) => DriverAge::Acceptable,
            _ => DriverAge::Unmeasured,
        },
        _ => DriverAge::Unmeasured,
    }
}

/// A clean age verdict needs every row settled and at least one row with a
/// class, so a list without driver details never reads clean.
pub(crate) fn driver_ages_measured(drivers: &[Value], now: crate::timestamp::Timestamp) -> bool {
    drivers.iter().any(|driver| {
        driver["DeviceClass"]
            .as_str()
            .is_some_and(|class| !class.trim().is_empty())
    }) && drivers
        .iter()
        .all(|driver| driver_age(driver, now) != DriverAge::Unmeasured)
}

pub fn detect_outdated_drivers(ctx: &DetectCtx) -> Option<Detection> {
    let drivers = task_array(ctx, "drivers_list")?;
    let mut outdated: Vec<String> = Vec::new();
    for driver in &drivers {
        if driver_age(driver, ctx.now) == DriverAge::Outdated {
            outdated.push(
                driver["DeviceName"]
                    .as_str()
                    .unwrap_or("Unknown device")
                    .to_string(),
            );
        }
    }
    if outdated.is_empty() {
        return None;
    }
    outdated.truncate(3);
    Some(Detection::new(format!(
        "Display/network drivers older than 5 years: {}.",
        outdated.join(", ")
    )))
}

/// Domains whose hosts-file redirection is a classic malware/hijack sign.
const HIJACK_WATCHED_DOMAINS: &[&str] = &[
    "google.com",
    "bing.com",
    "microsoft.com",
    "windowsupdate.com",
    "live.com",
    "office.com",
    "facebook.com",
    "github.com",
    "mozilla.org",
    "avast.com",
    "bitdefender.com",
    "kaspersky.com",
    "malwarebytes.com",
];

/// Whether `hostname` is a watched domain or a name under one, ignoring
/// ASCII case. It allocates nothing: block lists run to hundreds of thousands
/// of entries, and issue detection runs on every refresh.
fn is_watched_host(hostname: &str) -> bool {
    let host = hostname.as_bytes();
    HIJACK_WATCHED_DOMAINS.iter().any(|domain| {
        let domain = domain.as_bytes();
        match host.len().checked_sub(domain.len()) {
            Some(0) => host.eq_ignore_ascii_case(domain),
            Some(start) => host[start - 1] == b'.' && host[start..].eq_ignore_ascii_case(domain),
            None => false,
        }
    })
}

pub fn detect_hosts_file_hijack(ctx: &DetectCtx) -> Option<Detection> {
    let hosts = task_object(ctx, "hosts_file")?;
    let mut loopback_warning: Option<Detection> = None;
    for entry in hosts["entries"].as_array()? {
        let (Some(ip), Some(hostname)) = (entry["ip"].as_str(), entry["hostname"].as_str()) else {
            continue;
        };
        if is_watched_host(hostname) && hosts["encoding"] == "UTF-16" {
            // Windows is widely reported to ignore such a file, though that is
            // not documented. Name the entry without claiming that it works.
            loopback_warning.get_or_insert_with(|| {
                Detection::with_severity(
                    format!(
                        "hosts file lists '{hostname}' ({ip}), but it is saved as UTF-16, which Windows may ignore. Review the entry and save the file as UTF-8."
                    ),
                    IssueSeverity::Warning,
                )
            });
        } else if is_watched_host(hostname) {
            // Classify by target: loopback entries block a domain (the most
            // common ad/telemetry tweak, and not itself a hijack); an
            // entry pointing at a real remote address is the redirect
            // signature worth a Critical (2026-09-03 audit). Keep scanning so
            // a Critical redirect is never masked by an earlier loopback entry.
            let loopback = ip == "0.0.0.0"
                || ip == "::"
                || ip == "::1"
                || ip == "127.0.0.1"
                || ip.starts_with("127.")
                || ip == "[::1]";
            if loopback {
                loopback_warning.get_or_insert_with(|| {
                    Detection::with_severity(
                        format!(
                            "hosts file blocks '{hostname}' (points to {ip}). Blocking entries are common for ads and telemetry; remove the line if this domain should resolve normally."
                        ),
                        IssueSeverity::Warning,
                    )
                });
            } else {
                return Some(Detection::with_severity(
                    format!(
                        "hosts file redirects '{hostname}' to {ip}. Security-sensitive domains should normally resolve through DNS; review this entry before trusting any login page."
                    ),
                    IssueSeverity::Critical,
                ));
            }
        }
    }
    loopback_warning
}

// The Windows collectors shape the two outputs below through these functions,
// so what a failed reading turns into is decided, and tested, in portable code
// next to the detectors that read it.

/// The `firewall_status` output: the Windows Firewall profiles beside the
/// firewalls registered with Security Center. A source that could not be
/// read is `null` with its message under `<source>_error`, never an empty
/// list: "no rows" and "not read" lead to different verdicts.
///
/// # Errors
/// Returns both messages when neither source could be read.
pub fn firewall_status_output<E: std::fmt::Display>(
    profiles: Result<Value, E>,
    products: Result<Value, E>,
) -> Result<Value, String> {
    if let (Err(profiles), Err(products)) = (&profiles, &products) {
        return Err(format!(
            "Windows Firewall profiles could not be read ({profiles}) and neither could the Security Center firewall list ({products})"
        ));
    }
    let mut report = serde_json::Map::new();
    for (source, reading) in [("profiles", profiles), ("products", products)] {
        match reading {
            Ok(rows) => {
                report.insert(source.to_string(), rows);
            }
            Err(error) => {
                report.insert(source.to_string(), Value::Null);
                report.insert(format!("{source}_error"), Value::String(error.to_string()));
            }
        }
    }
    Ok(Value::Object(report))
}

/// The installed-update rows of the `windows_update` output. A failed reading
/// stays an error, which fails the task: an output without the rows would read
/// as "no updates installed". An empty reading is a real answer.
///
/// # Errors
/// Returns the reading's own error unchanged.
pub fn installed_update_rows<R, E>(reading: Result<Vec<R>, E>) -> Result<Vec<Value>, E>
where
    R: IntoIterator<Item = (String, Value)>,
{
    Ok(reading?
        .into_iter()
        .map(|row| Value::Object(row.into_iter().collect()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::TaskResult;
    use crate::issue_catalog::test_support::ctx;
    use std::collections::HashMap;

    fn ok_result(output: &str) -> TaskResult {
        TaskResult {
            success: true,
            output: output.to_string(),
            error: None,
            duration_ms: 1,
        }
    }

    fn results_with(task_id: &str, output: &str) -> HashMap<String, TaskResult> {
        HashMap::from([(task_id.to_string(), ok_result(output))])
    }

    #[test]
    fn low_disk_space_detected_below_ten_percent() {
        // WMI marshals uint64 Size/FreeSpace as STRINGS — the real shape, and
        // the one the original numeric-literal test failed to exercise.
        let results = results_with(
            "logical_disk",
            r#"[{"Name": "C:", "FreeSpace": "5000000000", "Size": "100000000000"}]"#,
        );
        let detection = detect_low_disk_space(&ctx(&results)).expect("should detect");
        assert!(detection.description.contains("C:"));
    }

    #[test]
    fn the_last_byte_below_the_free_space_limit_never_rounds_into_a_pass() {
        for size in [1_000_000_u64, 10_000_000_000_000_000_000] {
            let at = size / 10;
            for free in [at - 1, at, at + 1] {
                let rows = serde_json::json!([
                    {"Name":"C:","Size":size,"FreeSpace":at},
                    {"Name":"D:","Size":size.to_string(),"FreeSpace":free.to_string()}
                ]);
                let results = results_with("logical_disk", &rows.to_string());
                let detection = detect_low_disk_space(&ctx(&results));
                if free < at {
                    let text = detection.expect("one byte short").description;
                    assert!(
                        text.contains("D:") && text.contains("below 10% free"),
                        "{text}"
                    );
                } else {
                    assert!(detection.is_none());
                }
            }
        }
    }

    #[test]
    fn a_different_capacity_at_the_same_letter_cannot_suggest_cleanup() {
        let mut results = results_with(
            "logical_disk",
            r#"[{"Name":"C:","FreeSpace":5,"Size":100}]"#,
        );
        results.insert(
            "disk_usage".into(),
            ok_result(r#"{"drive":"C:","total_bytes":200,"consumers":[{"label":"Previous temp","bytes":120,"remediation":"clear_temp_files"}]}"#),
        );
        let finding = detect_low_disk_space(&ctx(&results)).unwrap();
        assert!(!finding.description.contains("Previous temp"));
        assert_eq!(finding.remediation_id, None);
    }

    #[test]
    fn windows_update_failing_uses_the_newest_failure_family() {
        let results = results_with(
            "windows_update_events",
            r#"{"window_days": 30, "successes_after_last_failure": 0, "failures": [
                {"event_id": 20, "time_secs": 100, "error_code": "0x80070002", "update_title": "Old"},
                {"event_id": 20, "time_secs": 200, "error_code": "0x80070422", "update_title": "2026-08 Cumulative Update"}
            ]}"#,
        );
        let detection = detect_windows_update_failing(&ctx(&results)).expect("should detect");
        assert!(detection.description.contains("0x80070422"));
        assert!(detection.description.contains("2026-08 Cumulative Update"));
        assert_eq!(
            detection.remediation_id,
            Some("enable_windows_update_service")
        );

        let unknown = results_with(
            "windows_update_events",
            r#"{"window_days": 30, "successes_after_last_failure": 0, "failures": [
                {"event_id": 20, "time_secs": 100, "error_code": "0xDEADBEEF", "update_title": ""}
            ]}"#,
        );
        let detection = detect_windows_update_failing(&ctx(&unknown)).expect("should detect");
        assert!(detection.description.contains("an update"));
        assert_eq!(detection.remediation_id, Some("windows_update_reset"));
    }

    #[test]
    fn windows_update_failing_clears_after_a_later_success() {
        let results = results_with(
            "windows_update_events",
            r#"{"window_days": 30, "successes_after_last_failure": 1, "failures": [
                {"event_id": 20, "time_secs": 100, "error_code": "0x80070002", "update_title": "Old"}
            ]}"#,
        );
        assert!(detect_windows_update_failing(&ctx(&results)).is_none());
        let none = results_with(
            "windows_update_events",
            r#"{"window_days": 30, "successes_after_last_failure": 0, "failures": []}"#,
        );
        assert!(detect_windows_update_failing(&ctx(&none)).is_none());
    }

    #[test]
    fn an_unidentified_update_failure_clears_after_any_later_success() {
        // Event 25 ("failed to check for updates") names no update, so no
        // per-update success can ever match it.
        let later = results_with(
            "windows_update_events",
            r#"{"window_days": 30, "successes": [
                {"time_secs": 300, "update_guid": "{A}", "update_title": "Defender update"}
            ], "failures": [
                {"event_id": 25, "time_secs": 100, "error_code": "0x8024402C", "update_title": "", "update_guid": ""}
            ]}"#,
        );
        assert!(detect_windows_update_failing(&ctx(&later)).is_none());
        let earlier = results_with(
            "windows_update_events",
            r#"{"window_days": 30, "successes": [
                {"time_secs": 50, "update_guid": "{A}", "update_title": "Defender update"}
            ], "failures": [
                {"event_id": 25, "time_secs": 100, "error_code": "0x8024402C", "update_title": "", "update_guid": ""}
            ]}"#,
        );
        assert!(detect_windows_update_failing(&ctx(&earlier)).is_some());
        // An identified failure still needs a success for that same update.
        let other = results_with(
            "windows_update_events",
            r#"{"window_days": 30, "successes": [
                {"time_secs": 300, "update_guid": "{A}", "update_title": "Defender update"}
            ], "failures": [
                {"event_id": 20, "time_secs": 100, "error_code": "0x80070002", "update_title": "2026-12 Cumulative Update", "update_guid": "{B}"}
            ]}"#,
        );
        assert!(detect_windows_update_failing(&ctx(&other)).is_some());
    }

    #[test]
    fn a_store_app_left_open_is_not_a_failing_windows_update() {
        // The Store logs event 20 with ERROR_PACKAGES_IN_USE each time it
        // finds the app running, and may never log a success for that update.
        let open_app = r#"{"event_id": 20, "time_secs": 200, "error_code": "0x80073d02",
            "update_title": "9NBLGGH4NNS1-Microsoft.DesktopAppInstaller", "update_guid": "{B}"}"#;
        let success =
            r#"{"time_secs": 300, "update_guid": "{A}", "update_title": "Defender update"}"#;
        let report = |failures: &str| {
            results_with(
                "windows_update_events",
                &format!(
                    r#"{{"window_days": 30, "successes": [{success}], "failures": [{failures}]}}"#
                ),
            )
        };
        assert!(detect_windows_update_failing(&ctx(&report(open_app))).is_none());
        // A real failure beside it is still reported, and only it is counted.
        let broken = r#"{"event_id": 20, "time_secs": 100, "error_code": "0x800F081F",
            "update_title": "2026-12 Cumulative Update", "update_guid": "{C}"}"#;
        let found = detect_windows_update_failing(&ctx(&report(&format!("{open_app}, {broken}"))))
            .expect("the cumulative update failed");
        assert!(found.description.contains("2026-12 Cumulative Update"));
        assert!(
            found.description.contains("1 failure(s)"),
            "{}",
            found.description
        );
    }

    #[test]
    fn windows_update_service_disabled_reads_the_services_start_mode() {
        let disabled = results_with(
            "services",
            r#"[{"Name": "wuauserv", "StartMode": "Disabled", "State": "Stopped"}]"#,
        );
        assert!(detect_windows_update_service_disabled(&ctx(&disabled)).is_some());
        let manual = results_with(
            "services",
            r#"[{"Name": "wuauserv", "StartMode": "Manual", "State": "Stopped"}]"#,
        );
        assert!(detect_windows_update_service_disabled(&ctx(&manual)).is_none());
    }

    #[test]
    fn space_consumers_rank_actionable_items_and_pick_the_top_remediation() {
        let results = results_with(
            "disk_usage",
            r#"{"drive": "C:", "total_bytes": 500000000000, "free_bytes": 20000000000, "consumers": [
                {"id": "downloads", "label": "Downloads", "bytes": 4400000000, "remediation": "open_downloads_folder"},
                {"id": "recycle_bin", "label": "Recycle Bin", "bytes": 6600000000, "remediation": "empty_recycle_bin"},
                {"id": "user_temp", "label": "Temporary files", "bytes": 1400000000, "remediation": "clear_temp_files"},
                {"id": "page_file", "label": "Page file", "bytes": 9000000000, "remediation": null},
                {"id": "desktop", "label": "Desktop", "bytes": 12000, "remediation": "open_storage_settings"}
            ]}"#,
        );
        let detection = detect_space_consumers(&ctx(&results)).expect("should detect");
        assert_eq!(
            detection.description,
            "Largest measured items on C: to review: Recycle Bin 6.1 GB, Downloads 4.1 GB, Temporary files 1.3 GB."
        );
        assert_eq!(detection.remediation_id, Some("empty_recycle_bin"));

        let quiet = results_with(
            "disk_usage",
            r#"{"drive": "C:", "total_bytes": 500000000000, "free_bytes": 20000000000, "consumers": [
                {"id": "downloads", "label": "Downloads", "bytes": 1000, "remediation": "open_downloads_folder"}
            ]}"#,
        );
        assert!(detect_space_consumers(&ctx(&quiet)).is_none());
    }

    #[test]
    fn low_disk_space_names_the_largest_items_when_the_breakdown_is_present() {
        let mut results = results_with(
            "logical_disk",
            r#"[{"Name": "C:", "FreeSpace": "5000000000", "Size": "100000000000"}]"#,
        );
        results.insert(
            "disk_usage".to_string(),
            ok_result(
                r#"{"drive": "C:", "total_bytes": 100000000000, "free_bytes": 5000000000, "consumers": [
                    {"id": "downloads", "label": "Downloads", "bytes": 30000000000, "remediation": "open_downloads_folder"}
                ]}"#,
            ),
        );
        let detection = detect_low_disk_space(&ctx(&results)).expect("should detect");
        assert!(
            detection
                .description
                .contains("Largest items: Downloads 27.9 GB.")
        );
    }

    #[test]
    fn bsod_recent_describes_the_newest_decoded_dump_and_picks_its_remediation() {
        let now = ctx(&HashMap::new()).now.secs;
        let output = format!(
            r#"{{"dumps": [
                {{"filename": "old.dmp", "created": {old}, "bugcheck": {{"name": "MEMORY_MANAGEMENT", "code": "0x0000001A", "cause_label": "usually faulty RAM", "plain": "x", "next_action": "y", "remediation": "open_memory_diagnostic"}}}},
                {{"filename": "new.dmp", "created": {new}, "bugcheck": {{"name": "DRIVER_IRQL_NOT_LESS_OR_EQUAL", "code": "0x000000D1", "faulting_module": "nvlddmkm.sys", "cause_label": "usually a faulty driver", "plain": "A driver accessed pageable memory at too high a priority level.", "next_action": "Update or roll back the driver.", "remediation": "open_device_manager"}}}}
            ]}}"#,
            old = now - 5 * 24 * 3600,
            new = now - 24 * 3600
        );
        let results = results_with("minidump", &output);
        let detection = detect_bsod_recent(&ctx(&results)).expect("should detect");
        assert!(detection.description.starts_with(
            "Latest crash: DRIVER_IRQL_NOT_LESS_OR_EQUAL (0x000000D1) in nvlddmkm.sys — usually a faulty driver."
        ));
        assert!(
            detection
                .description
                .ends_with("2 crash dump(s) in the last 30 days.")
        );
        assert_eq!(detection.remediation_id, Some("open_device_manager"));

        let undecoded = format!(
            r#"{{"dumps": [{{"filename": "a.dmp", "created": {new}, "bugcheck": null, "decode_error": "too short"}}]}}"#,
            new = now - 3600
        );
        let results = results_with("minidump", &undecoded);
        let detection = detect_bsod_recent(&ctx(&results)).expect("should detect");
        assert_eq!(
            detection.description,
            "1 blue-screen crash dump(s) from the last 30 days."
        );
        assert_eq!(detection.remediation_id, None);

        let stale = format!(
            r#"{{"dumps": [{{"filename": "a.dmp", "created": {old}}}]}}"#,
            old = now - 90 * 24 * 3600
        );
        assert!(detect_bsod_recent(&ctx(&results_with("minidump", &stale))).is_none());
    }

    #[test]
    fn defender_health_rules_fire_only_while_defender_is_the_active_engine() {
        let active = results_with(
            "defender_health",
            r#"{"defender": {"AMRunningMode": "Normal", "RealTimeProtectionEnabled": false, "AntivirusSignatureAge": 12, "QuickScanAge": 45, "FullScanAge": 200}}"#,
        );
        assert!(detect_realtime_protection_off(&ctx(&active)).is_some());
        let stale = detect_defender_definitions_stale(&ctx(&active)).expect("stale");
        assert!(stale.description.contains("12 days old"));
        let overdue = detect_defender_quick_scan_overdue(&ctx(&active)).expect("overdue");
        assert!(overdue.description.contains("45 days ago"));

        let passive = results_with(
            "defender_health",
            r#"{"defender": {"AMRunningMode": "Passive Mode", "RealTimeProtectionEnabled": false, "AntivirusSignatureAge": 40, "QuickScanAge": 90}}"#,
        );
        assert!(detect_realtime_protection_off(&ctx(&passive)).is_none());
        assert!(detect_defender_definitions_stale(&ctx(&passive)).is_none());
        assert!(detect_defender_quick_scan_overdue(&ctx(&passive)).is_none());

        let healthy = results_with(
            "defender_health",
            r#"{"defender": {"AMRunningMode": "Normal", "RealTimeProtectionEnabled": true, "AntivirusSignatureAge": "1", "QuickScanAge": "3", "FullScanAge": "60"}}"#,
        );
        assert!(detect_realtime_protection_off(&ctx(&healthy)).is_none());
        assert!(detect_defender_definitions_stale(&ctx(&healthy)).is_none());
        assert!(detect_defender_quick_scan_overdue(&ctx(&healthy)).is_none());
    }

    #[test]
    fn network_path_verdicts_map_to_one_rule_each() {
        let report = |verdict: &str| {
            results_with(
                "network_path",
                &format!(
                    r#"{{"verdict": "{verdict}", "probes": {{"gateway": "192.168.1.1"}}, "dns_probe_host": "www.msftconnecttest.com"}}"#
                ),
            )
        };
        assert!(detect_no_internet(&ctx(&report("no_internet"))).is_some());
        let wan = detect_no_internet(&ctx(&report("wan_down"))).expect("wan down");
        assert!(wan.description.contains("192.168.1.1"));
        assert!(detect_gateway_unreachable(&ctx(&report("gateway_unreachable"))).is_some());
        let dns =
            detect_dns_resolution_failing(&ctx(&report("dns_resolution_failing"))).expect("dns");
        assert!(dns.description.contains("www.msftconnecttest.com"));
        for verdict in ["clear", "unknown"] {
            assert!(detect_no_internet(&ctx(&report(verdict))).is_none());
            assert!(detect_gateway_unreachable(&ctx(&report(verdict))).is_none());
            assert!(detect_dns_resolution_failing(&ctx(&report(verdict))).is_none());
        }
        assert!(detect_gateway_unreachable(&ctx(&report("wan_down"))).is_none());
    }

    #[test]
    fn low_disk_space_accepts_numeric_json_too() {
        // Defensive: a provider that returns real JSON numbers must still work.
        let results = results_with(
            "logical_disk",
            r#"[{"Name": "C:", "FreeSpace": 5000000000, "Size": 100000000000}]"#,
        );
        assert!(detect_low_disk_space(&ctx(&results)).is_some());
    }

    #[test]
    fn adequate_disk_space_not_flagged() {
        let results = results_with(
            "logical_disk",
            r#"[{"Name": "C:", "FreeSpace": 50000000000, "Size": 100000000000}]"#,
        );
        assert!(detect_low_disk_space(&ctx(&results)).is_none());
    }

    #[test]
    fn malformed_disk_output_does_not_false_positive() {
        let results = results_with("logical_disk", "not json at all");
        assert!(detect_low_disk_space(&ctx(&results)).is_none());
        // Zero-size disk must not divide by zero or flag
        let results = results_with(
            "logical_disk",
            r#"[{"Name": "X:", "FreeSpace": 0, "Size": 0}]"#,
        );
        assert!(detect_low_disk_space(&ctx(&results)).is_none());
    }

    #[test]
    fn stopped_auto_service_detected() {
        let results = results_with(
            "services",
            r#"[{"Name": "wuauserv", "State": "Stopped", "StartMode": "Auto"},
                {"Name": "Spooler", "State": "Running", "StartMode": "Auto"}]"#,
        );
        let detection = detect_stopped_services(&ctx(&results)).expect("should detect");
        assert!(detection.description.contains('1'));
    }

    #[test]
    fn manual_stopped_service_not_flagged() {
        let results = results_with(
            "services",
            r#"[{"Name": "Fax", "State": "Stopped", "StartMode": "Manual"}]"#,
        );
        assert!(detect_stopped_services(&ctx(&results)).is_none());
    }

    #[test]
    fn unsupported_stopped_auto_service_not_mapped_to_core_service_fix() {
        let results = results_with(
            "services",
            r#"[{"Name": "SomeVendorSvc", "State": "Stopped", "StartMode": "Auto"}]"#,
        );
        assert!(detect_stopped_services(&ctx(&results)).is_none());
    }

    #[test]
    fn high_memory_usage_uses_the_real_used_percent_field() {
        // Regression: the old detector read TotalVisibleMemorySize /
        // FreePhysicalMemory, which the performance task never emits — it was
        // dead on real data. The REAL shape carries UsedPercent directly.
        let results = results_with(
            "performance",
            r#"{"memory_performance": {"TotalMBytes": 16384, "AvailableMBytes": 819, "UsedPercent": 95}}"#,
        );
        assert!(detect_high_memory_usage(&ctx(&results)).is_some());
        let results = results_with(
            "performance",
            r#"{"memory_performance": {"TotalMBytes": 16384, "AvailableMBytes": 8192, "UsedPercent": 50}}"#,
        );
        assert!(detect_high_memory_usage(&ctx(&results)).is_none());
        // The OLD (wrong) shape must no longer trigger anything
        let results = results_with(
            "performance",
            r#"{"memory_performance": {"TotalVisibleMemorySize": 100, "FreePhysicalMemory": 5}}"#,
        );
        assert!(detect_high_memory_usage(&ctx(&results)).is_none());
    }

    #[test]
    fn high_cpu_usage_uses_the_real_load_percentage_field() {
        // Regression: old detector read PercentProcessorTime (never emitted);
        // the real performance output carries cpu_performance.LoadPercentage.
        let results = results_with(
            "performance",
            r#"{"cpu_performance": {"LoadPercentage": 97, "NumberOfCores": 8}}"#,
        );
        assert!(detect_high_cpu_usage(&ctx(&results)).is_some());
        let results = results_with(
            "performance",
            r#"{"cpu_performance": {"LoadPercentage": 40, "NumberOfCores": 8}}"#,
        );
        assert!(detect_high_cpu_usage(&ctx(&results)).is_none());
        // Old wrong field name no longer fires
        let results = results_with(
            "performance",
            r#"{"cpu_performance": {"PercentProcessorTime": 97}}"#,
        );
        assert!(detect_high_cpu_usage(&ctx(&results)).is_none());
    }

    #[test]
    fn firewall_product_state_bitfield() {
        // Second byte 0x10 bit set => firewall ON (e.g. 0x1000 = 4096)
        let results = results_with(
            "firewall_status",
            r#"[{"displayName": "Windows Firewall", "productState": 4096}]"#,
        );
        assert!(detect_firewall_disabled(&ctx(&results)).is_none());
        // 0x0100: second byte 0x01 => OFF
        let results = results_with(
            "firewall_status",
            r#"[{"displayName": "Windows Firewall", "productState": 256}]"#,
        );
        assert!(detect_firewall_disabled(&ctx(&results)).is_some());
        // If Security Center lists an old disabled product next to an enabled
        // active firewall, do not false-alarm.
        let results = results_with(
            "firewall_status",
            r#"[
                {"displayName": "Old Firewall", "productState": 256},
                {"displayName": "Windows Firewall", "productState": 4096}
            ]"#,
        );
        assert!(detect_firewall_disabled(&ctx(&results)).is_none());
    }

    #[test]
    fn firewall_output_records_an_unread_source_instead_of_dropping_it() {
        use serde_json::json;
        let on = json!([
            {"Name":"Domain","Enabled":1},
            {"Name":"Private","Enabled":1},
            {"Name":"Public","Enabled":1},
        ]);
        let off = json!([
            {"Name":"Domain","Enabled":0},
            {"Name":"Private","Enabled":0},
            {"Name":"Public","Enabled":0},
        ]);
        let active = json!([{"displayName":"Example Firewall","productState":266_256}]);

        let both = firewall_status_output::<&str>(Ok(on.clone()), Ok(json!([]))).unwrap();
        assert_eq!(both, json!({"profiles":on,"products":[]}));
        assert_eq!(firewall_verdict(&both), FirewallVerdict::Protected);

        // The rule must still see the report, so no top-level "error".
        let unread = "profile query failed";
        let products_only = firewall_status_output(Err(unread), Ok(active.clone())).unwrap();
        assert_eq!(
            products_only,
            json!({"profiles":null,"profiles_error":unread,"products":active})
        );
        assert_eq!(firewall_verdict(&products_only), FirewallVerdict::Protected);
        let nothing_known = firewall_status_output(Err(unread), Ok(json!([]))).unwrap();
        assert_eq!(nothing_known["profiles_error"], unread);
        assert_eq!(firewall_verdict(&nothing_known), FirewallVerdict::Unknown);

        let unread = "namespace not found";
        let profiles_only = firewall_status_output(Ok(off.clone()), Err(unread)).unwrap();
        assert_eq!(
            profiles_only,
            json!({"profiles":off,"products":null,"products_error":unread})
        );
        assert_eq!(firewall_verdict(&profiles_only), FirewallVerdict::Unknown);

        let neither = firewall_status_output(Err("first failure"), Err("second failure"));
        let message = neither.expect_err("nothing was read");
        assert!(message.contains("first failure") && message.contains("second failure"));
    }

    #[test]
    fn a_failed_hotfix_reading_is_an_error_and_an_empty_one_is_data() {
        type Row = HashMap<String, Value>;
        assert_eq!(
            installed_update_rows::<Row, _>(Err("WMI query failed")),
            Err("WMI query failed")
        );
        assert_eq!(
            installed_update_rows::<Row, &str>(Ok(Vec::new())),
            Ok(Vec::new())
        );
        let row = Row::from([("HotFixID".to_string(), serde_json::json!("KB5000001"))]);
        assert_eq!(
            installed_update_rows::<Row, &str>(Ok(vec![row])),
            Ok(vec![serde_json::json!({"HotFixID":"KB5000001"})])
        );
    }

    #[test]
    fn temp_files_uses_injected_count() {
        let results = HashMap::new();
        let mut c = ctx(&results);
        c.temp_file_count = Some(500);
        assert!(detect_temp_files(&c).is_some());
        c.temp_file_count = Some(10);
        assert!(detect_temp_files(&c).is_none());
        c.temp_file_count = None; // unknown => never detected
        assert!(detect_temp_files(&c).is_none());
    }

    #[test]
    fn dns_misconfigured_requires_gateway_without_dns() {
        // Gateway + no DNS => detected
        let results = results_with(
            "network_adapter",
            r#"[{"Description": "Ethernet", "DefaultIPGateway": ["192.168.1.1"], "DNSServerSearchOrder": null}]"#,
        );
        assert!(detect_dns_misconfigured(&ctx(&results)).is_some());
        // A link-local address is on every adapter; a routable IPv6 address
        // can come with IPv6 DNS servers, which this list never shows.
        for (address, flagged) in [("fe80::1", true), ("2001:db8::5", false)] {
            let results = results_with(
                "network_adapter",
                &format!(
                    r#"[{{"DefaultIPGateway":["192.168.1.1"],"DNSServerSearchOrder":null,"IPAddress":["192.168.1.9","{address}"]}}]"#
                ),
            );
            assert_eq!(
                detect_dns_misconfigured(&ctx(&results)).is_some(),
                flagged,
                "{address}"
            );
        }
        // Gateway + DNS => fine
        let results = results_with(
            "network_adapter",
            r#"[{"Description": "Ethernet", "DefaultIPGateway": ["192.168.1.1"], "DNSServerSearchOrder": ["1.1.1.1"]}]"#,
        );
        assert!(detect_dns_misconfigured(&ctx(&results)).is_none());
        // No gateway (inactive adapter) + no DNS => not our problem
        let results = results_with(
            "network_adapter",
            r#"[{"Description": "Bluetooth", "DefaultIPGateway": [], "DNSServerSearchOrder": null}]"#,
        );
        assert!(detect_dns_misconfigured(&ctx(&results)).is_none());
        // The old "output contains 'error'" nonsense must NOT trigger
        let results = results_with(
            "network_adapter",
            r#"[{"Description": "error in name but adapter is fine", "DefaultIPGateway": ["10.0.0.1"], "DNSServerSearchOrder": ["8.8.8.8"]}]"#,
        );
        assert!(detect_dns_misconfigured(&ctx(&results)).is_none());
    }

    #[test]
    fn installed_update_age_is_not_treated_as_pending() {
        let results = results_with(
            "windows_update",
            r#"{"installed_updates": [{"HotFixID": "KB1", "InstalledOn": "1/10/2020"}]}"#,
        );
        assert!(detect_pending_windows_updates(&ctx(&results)).is_none());

        let results = results_with(
            "windows_update",
            r#"{"installed_updates": [], "pending_update_count": 3}"#,
        );
        assert!(detect_pending_windows_updates(&ctx(&results)).is_some());
    }

    // ---------- new detectors (catalog v2) ----------

    #[test]
    fn smart_predictive_failure_and_unhealthy_disks() {
        // MSFT_PhysicalDisk.OperationalStatus is a UInt16[] ARRAY — the real
        // shape. A scalar would never have matched on hardware.
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "SSD A", "OperationalStatus": [5], "HealthStatus": 0}]}"#,
        );
        assert!(detect_smart_failure_predicted(&ctx(&results)).is_some());
        // Multi-element array containing the predictive-failure code still fires
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "SSD A2", "OperationalStatus": [2, 5], "HealthStatus": 0}]}"#,
        );
        assert!(detect_smart_failure_predicted(&ctx(&results)).is_some());
        // HealthStatus 2 => Critical override
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "HDD B", "OperationalStatus": [2], "HealthStatus": 2}]}"#,
        );
        let d = detect_disk_unhealthy(&ctx(&results)).expect("unhealthy");
        assert_eq!(d.severity, Some(IssueSeverity::Critical));
        // HealthStatus 1 => default (Warning)
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "HDD C", "OperationalStatus": [2], "HealthStatus": 1}]}"#,
        );
        assert!(
            detect_disk_unhealthy(&ctx(&results))
                .unwrap()
                .severity
                .is_none()
        );
        // Healthy => nothing
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "NVMe D", "OperationalStatus": [2], "HealthStatus": 0}]}"#,
        );
        assert!(detect_smart_failure_predicted(&ctx(&results)).is_none());
        assert!(detect_disk_unhealthy(&ctx(&results)).is_none());
        // OperationalStatus 3/4/6 are degraded even when HealthStatus remains
        // Healthy on some Storage Management providers.
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "SSD E", "OperationalStatus": [3], "HealthStatus": 0}]}"#,
        );
        assert!(detect_disk_unhealthy(&ctx(&results)).is_some());
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "SSD F", "OperationalStatus": [6], "HealthStatus": 0}]}"#,
        );
        let d = detect_disk_unhealthy(&ctx(&results)).expect("operational error");
        assert_eq!(d.severity, Some(IssueSeverity::Critical));
        // The native producer also emits OperationalStatusText; text-only
        // payloads must not be treated as healthy.
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "SSD G", "OperationalStatusText": "Degraded", "HealthStatus": 0}]}"#,
        );
        assert!(detect_disk_unhealthy(&ctx(&results)).is_some());
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "SSD H", "OperationalStatusText": "Error", "HealthStatus": 0}]}"#,
        );
        let d = detect_disk_unhealthy(&ctx(&results)).expect("text operational error");
        assert_eq!(d.severity, Some(IssueSeverity::Critical));
        let results = results_with(
            "chkdsk",
            r#"{"disks": [{"Model": "SSD I", "OperationalStatusText": "Predictive Failure", "HealthStatus": 0}]}"#,
        );
        assert!(detect_smart_failure_predicted(&ctx(&results)).is_some());
        let results = results_with("chkdsk", r#"{"disks": [], "errors_found": true}"#);
        assert!(detect_disk_unhealthy(&ctx(&results)).is_some());
    }

    #[test]
    fn dism_corruption_levels() {
        let results = results_with(
            "dism_health",
            r#"{"status": "Corrupted", "repairable": false}"#,
        );
        let d = detect_dism_corruption(&ctx(&results)).unwrap();
        assert_eq!(d.severity, Some(IssueSeverity::Critical));
        let results = results_with(
            "dism_health",
            r#"{"status": "Repairable", "repairable": true}"#,
        );
        assert!(
            detect_dism_corruption(&ctx(&results))
                .unwrap()
                .severity
                .is_none()
        );
        let results = results_with(
            "dism_health",
            r#"{"status": "Healthy", "repairable": false}"#,
        );
        assert!(detect_dism_corruption(&ctx(&results)).is_none());
    }

    #[test]
    fn bsod_recent_30_day_boundary() {
        // fixed_now is 2026-06-12T12:00:00Z = 1781265600
        let now = ctx(&HashMap::new()).now.secs;
        let recent = now - 29 * 24 * 3600;
        let old = now - 31 * 24 * 3600;
        let results = results_with(
            "minidump",
            &format!(
                r#"{{"dumps": [{{"filename": "a.dmp", "created": {}}}], "count": 1}}"#,
                recent
            ),
        );
        assert!(detect_bsod_recent(&ctx(&results)).is_some());
        let results = results_with(
            "minidump",
            &format!(
                r#"{{"dumps": [{{"filename": "b.dmp", "created": {}}}], "count": 1}}"#,
                old
            ),
        );
        assert!(detect_bsod_recent(&ctx(&results)).is_none());
    }

    #[test]
    fn event_code_detectors_with_thresholds() {
        let output = r#"{"window_days": 7, "events": [
            {"source": "Microsoft-Windows-Kernel-Power", "code": 41, "count": 2, "sample_message": "rebooted without cleanly shutting down"},
            {"source": "disk", "code": 153, "count": 6, "sample_message": "IO retried"},
            {"source": "Service Control Manager", "code": 7031, "count": 2, "sample_message": "Spooler crashed"},
            {"source": "Service Control Manager", "code": 7034, "count": 2, "sample_message": "Audio crashed"}
        ]}"#;
        let results = results_with("event_codes_critical", output);
        let c = ctx(&results);
        assert!(detect_kernel_power_crashes(&c).is_some());
        assert!(detect_unexpected_shutdowns(&c).is_none()); // no 6008 rows
        // disk count 6 >= 5 => Critical override
        assert_eq!(
            detect_disk_io_errors(&c).unwrap().severity,
            Some(IssueSeverity::Critical)
        );
        assert!(detect_whea_errors(&c).is_none());
        // SCM 2 + 2 = 4 >= 3 => detected with sample
        let scm = detect_service_crash_loops(&c).unwrap();
        assert!(scm.description.contains("4 service crash"));
        // Below the loop threshold: 2 total => not flagged
        let output = r#"{"window_days": 7, "events": [
            {"source": "Service Control Manager", "code": 7031, "count": 2, "sample_message": "x"}
        ]}"#;
        let results = results_with("event_codes_critical", output);
        assert!(detect_service_crash_loops(&ctx(&results)).is_none());
    }

    #[test]
    fn device_errors_code_22_is_informational() {
        let results = results_with(
            "device_errors",
            r#"[{"Name": "Old NIC", "ConfigManagerErrorCode": 22}]"#,
        );
        let d = detect_device_manager_errors(&ctx(&results)).unwrap();
        assert_eq!(d.severity, Some(IssueSeverity::Info));
        // Any non-22 code => default Warning severity
        let results = results_with(
            "device_errors",
            r#"[{"Name": "GPU", "ConfigManagerErrorCode": 43}, {"Name": "Old NIC", "ConfigManagerErrorCode": 22}]"#,
        );
        let d = detect_device_manager_errors(&ctx(&results)).unwrap();
        assert!(d.severity.is_none());
        assert!(d.description.contains("GPU"));
        // Empty array (task ran, no problem devices) => fine
        let results = results_with("device_errors", "[]");
        assert!(detect_device_manager_errors(&ctx(&results)).is_none());
    }

    #[test]
    fn defender_disabled_only_when_all_products_off() {
        // One enabled (0x10 bit in second byte), one disabled => protected
        let results = results_with(
            "defender_status",
            r#"[{"displayName": "Windows Defender", "productState": 397568},
                {"displayName": "ThirdParty AV", "productState": 262144}]"#,
        );
        assert!(detect_defender_disabled(&ctx(&results)).is_none());
        // All disabled => Critical detection
        let results = results_with(
            "defender_status",
            r#"[{"displayName": "Windows Defender", "productState": 262144}]"#,
        );
        assert!(detect_defender_disabled(&ctx(&results)).is_some());
        // Empty / missing namespace => unknown, never "disabled"
        let results = results_with("defender_status", "[]");
        assert!(detect_defender_disabled(&ctx(&results)).is_none());
    }

    #[test]
    fn pending_reboot_requires_a_high_confidence_source_and_explains_it() {
        let results = results_with(
            "pending_reboot",
            r#"{"pending": true, "reasons": ["pending_file_rename"]}"#,
        );
        assert!(detect_pending_reboot(&ctx(&results)).is_none());

        let results = results_with("pending_reboot", r#"{"pending": true, "reasons": []}"#);
        assert!(detect_pending_reboot(&ctx(&results)).is_none());

        let results = results_with(
            "pending_reboot",
            r#"{"pending": true, "reasons": ["windows_update", "pending_file_rename"]}"#,
        );
        let update = detect_pending_reboot(&ctx(&results)).unwrap();
        assert!(update.severity.is_none());
        assert!(update.description.contains("Windows Update"));
        assert!(!update.description.contains("pending_file_rename"));

        let results = results_with(
            "pending_reboot",
            r#"{"pending": true, "reasons": ["component_based_servicing", "windows_update"]}"#,
        );
        let combined = detect_pending_reboot(&ctx(&results)).unwrap();
        assert!(combined.description.contains("Windows component servicing"));
        assert!(combined.description.contains("Windows Update"));
        assert!(!combined.description.contains('_'));

        let results = results_with("pending_reboot", r#"{"pending": false, "reasons": []}"#);
        assert!(detect_pending_reboot(&ctx(&results)).is_none());

        let results = results_with(
            "pending_reboot",
            r#"{"restart_required": false, "pending": true, "reasons": ["windows_update"]}"#,
        );
        assert!(detect_pending_reboot(&ctx(&results)).is_none());
    }

    #[test]
    fn page_file_pressure_guards_zero_total() {
        let results = results_with(
            "performance",
            r#"{"memory_performance": {"TotalPageFileMBytes": 16384, "AvailablePageFileMBytes": 800}}"#,
        );
        assert!(detect_page_file_pressure(&ctx(&results)).is_some());
        let results = results_with(
            "performance",
            r#"{"memory_performance": {"TotalPageFileMBytes": 16384, "AvailablePageFileMBytes": 8000}}"#,
        );
        assert!(detect_page_file_pressure(&ctx(&results)).is_none());
        let results = results_with(
            "performance",
            r#"{"memory_performance": {"TotalPageFileMBytes": 0, "AvailablePageFileMBytes": 0}}"#,
        );
        assert!(detect_page_file_pressure(&ctx(&results)).is_none());
    }

    #[test]
    fn battery_degraded_thresholds_and_desktops() {
        let results = results_with(
            "battery_report",
            r#"{"battery_summary": {"battery_health_percentage": 48.5, "battery_health_status": "Poor"}}"#,
        );
        assert!(detect_battery_degraded(&ctx(&results)).is_some());
        let results = results_with(
            "battery_report",
            r#"{"battery_summary": {"battery_health_percentage": 88.0, "battery_health_status": "Good"}}"#,
        );
        assert!(detect_battery_degraded(&ctx(&results)).is_none());
        // Desktop: no battery fields at all => fine
        let results = results_with("battery_report", r#"{"battery_summary": {}}"#);
        assert!(detect_battery_degraded(&ctx(&results)).is_none());
    }

    #[test]
    fn every_disk_state_the_collector_calls_a_problem_names_the_disk() {
        for (code, name) in DISK_STATES {
            for text_only in [false, true] {
                let codes = if text_only {
                    serde_json::json!(null)
                } else {
                    serde_json::json!([2, code])
                };
                let disk = serde_json::json!({"Model":"M","HealthStatus":0,
                    "OperationalStatus":codes,"OperationalStatusText":name});
                assert!(operational_status_known(&disk), "{name}");
                assert!(
                    predictive_failure(&disk) || disk_warning(&disk).is_some(),
                    "{name}"
                );
            }
        }
        assert_eq!(disk_operation(&[2]), ("OK", false));
        assert_eq!(disk_operation(&[]), ("Unknown", false));
        assert_eq!(disk_operation(&[2, 0xD008]), ("Unknown", false));
        assert_eq!(disk_operation(&[2, 0xD007]), ("IO Error", true));
        assert_eq!(disk_operation(&[0xD004, 3]), ("Failed Media", true));
    }

    #[test]
    fn startup_bloat_threshold() {
        let many: Vec<String> = (0..20)
            .map(|i| format!(r#"{{"Name": "app{}"}}"#, i))
            .collect();
        let results = results_with("startup_command", &format!("[{}]", many.join(",")));
        assert!(detect_startup_bloat(&ctx(&results)).is_some());
        let few: Vec<String> = (0..5)
            .map(|i| format!(r#"{{"Name": "app{}"}}"#, i))
            .collect();
        let results = results_with("startup_command", &format!("[{}]", few.join(",")));
        assert!(detect_startup_bloat(&ctx(&results)).is_none());
        // Entries turned off, and those of service accounts, do not run at
        // sign-in.
        let run = r"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run";
        let mixed: Vec<String> = (0..40)
            .map(|i| match i % 4 {
                0 => format!(r#"{{"Name":"a{i}","Enabled":false,"Location":"HKLM\\{run}"}}"#),
                1 => {
                    format!(r#"{{"Name":"a{i}","Enabled":true,"Location":"HKU\\S-1-5-19\\{run}"}}"#)
                }
                2 => format!(r#"{{"Name":"a{i}","Location":"HKU\\.DEFAULT\\{run}"}}"#),
                _ => format!(
                    r#"{{"Name":"a{i}","Enabled":true,"Location":"HKU\\S-1-5-21-1\\{run}"}}"#
                ),
            })
            .collect();
        let results = results_with("startup_command", &format!("[{}]", mixed.join(",")));
        assert!(detect_startup_bloat(&ctx(&results)).is_none(), "10 of 40");
    }

    #[test]
    fn outdated_drivers_only_display_and_net() {
        // fixed_now 2026: a 2018 display driver is >5y old
        let results = results_with(
            "drivers_list",
            r#"[{"DeviceName": "Old GPU", "DeviceClass": "DISPLAY", "DriverDate": "20180101000000.000000+***"},
                {"DeviceName": "Old Printer", "DeviceClass": "PRINTER", "DriverDate": "20100101000000.000000+***"}]"#,
        );
        let d = detect_outdated_drivers(&ctx(&results)).unwrap();
        assert!(d.description.contains("Old GPU"));
        assert!(!d.description.contains("Printer")); // non-watched class ignored
        // Recent display driver => fine
        let results = results_with(
            "drivers_list",
            r#"[{"DeviceName": "New GPU", "DeviceClass": "DISPLAY", "DriverDate": "20250101000000.000000+***"}]"#,
        );
        assert!(detect_outdated_drivers(&ctx(&results)).is_none());
    }

    #[test]
    fn outdated_drivers_skip_the_microsoft_inbox_date_stamp() {
        let row = |name: &str, provider: &str, date: &str| {
            serde_json::json!({
                "DeviceName":name,
                "DeviceClass":"NET",
                "DriverProviderName":provider,
                "DriverDate":date,
            })
        };
        let outdated = |rows: Value| {
            detect_outdated_drivers(&ctx(&results_with("drivers_list", &rows.to_string())))
                .map(|detection| detection.description)
        };
        let description = outdated(serde_json::json!([
            row("Inbox adapter", "Microsoft", "20060621000000.******+***"),
            row(
                "Vendor adapter",
                "Example Corp",
                "20150310000000.******+***"
            ),
        ]))
        .expect("the vendor driver is outdated");
        assert!(description.contains("Vendor adapter"));
        assert!(!description.contains("Inbox adapter"), "{description}");
        // The stamp is recognised in the text Windows returned: a UTC offset
        // must not move it to another day.
        assert_eq!(
            outdated(serde_json::json!([
                row("Inbox adapter", "Microsoft", "20060621000000.000000+720"),
                row("Inbox adapter", " microsoft ", "20060621000000.000000-720"),
            ])),
            None
        );
        // Only that provider and that date are exempt.
        for (provider, date) in [
            ("Example Corp", "20060621000000.******+***"),
            ("Microsoft", "20060620000000.******+***"),
            ("Microsoft", "20120621000000.******+***"),
        ] {
            assert!(
                outdated(serde_json::json!([row("Old adapter", provider, date)])).is_some(),
                "{provider} {date}"
            );
        }
    }

    #[test]
    fn a_watched_host_is_the_domain_or_a_name_under_it_in_any_case() {
        for host in [
            "google.com",
            "GOOGLE.COM",
            "www.Google.com",
            "a.b.bing.com",
            ".microsoft.com",
            "update.WindowsUpdate.com",
        ] {
            assert!(is_watched_host(host), "{host}");
        }
        for host in [
            "",
            "com",
            "oogle.com",
            "evilgoogle.com",
            "google.com.evil",
            "google.co",
            "xn--ggle-0nda.com",
            "gooğle.com",
            "localhost",
        ] {
            assert!(!is_watched_host(host), "{host}");
        }
    }

    #[test]
    fn a_hosts_file_windows_may_ignore_is_not_called_a_redirect() {
        let found = |encoding: &str| {
            let hosts = serde_json::json!({"encoding":encoding,
                "entries":[{"ip":"203.0.113.9","hostname":"www.google.com"}]});
            let results = results_with("hosts_file", &hosts.to_string());
            detect_hosts_file_hijack(&ctx(&results)).and_then(|found| found.severity)
        };
        assert_eq!(found("UTF-8"), Some(IssueSeverity::Critical));
        assert_eq!(found("UTF-16"), Some(IssueSeverity::Warning));
    }

    #[test]
    fn hosts_hijack_includes_loopback_for_watched_domains() {
        // Unwatched ad-block entries are fine, but loopback redirection of a
        // security-sensitive domain is still important evidence.
        let results = results_with(
            "hosts_file",
            r#"{"entries": [{"ip": "0.0.0.0", "hostname": "ads.example.com"}]}"#,
        );
        assert!(detect_hosts_file_hijack(&ctx(&results)).is_none());
        let results = results_with(
            "hosts_file",
            r#"{"entries": [{"ip": "127.0.0.1", "hostname": "microsoft.com"}]}"#,
        );
        assert!(detect_hosts_file_hijack(&ctx(&results)).is_some());
        // A watched domain pointed at a real IP is the hijack signature
        let results = results_with(
            "hosts_file",
            r#"{"entries": [{"ip": "203.0.113.7", "hostname": "www.google.com"}]}"#,
        );
        let d = detect_hosts_file_hijack(&ctx(&results)).unwrap();
        assert!(d.description.contains("www.google.com"));
        // Unwatched domains to real IPs are normal intranet usage
        let results = results_with(
            "hosts_file",
            r#"{"entries": [{"ip": "10.0.0.5", "hostname": "nas.local"}]}"#,
        );
        assert!(detect_hosts_file_hijack(&ctx(&results)).is_none());
    }
}
