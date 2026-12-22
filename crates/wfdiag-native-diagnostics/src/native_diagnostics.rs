//! Native Windows diagnostic collectors (WMI, Win32, registry, CLI shell-outs).
//!
//! Every collector returns `anyhow::Result` and surfaces the underlying WMI /
//! Win32 / command error verbatim, so per-function `# Errors` sections would
//! only restate that message.
#![allow(clippy::missing_errors_doc)]

use crate::event_record::EventRecord;
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use wfdiag_native_core::wmi::WmiConnection;
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_TIMEOUT};
use windows::Win32::System::EventLog::{
    EVT_HANDLE, EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection,
    EvtRender, EvtRenderEventXml,
};
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows::Win32::System::TaskScheduler::{ITaskFolder, ITaskService};
use windows::core::PCWSTR;
// Performance counter imports removed - not used in current implementation
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS};

pub struct NativeDiagnostics;

struct EventLogHandle(EVT_HANDLE);

impl Drop for EventLogHandle {
    fn drop(&mut self) {
        // Best-effort cleanup; closing an event log handle cannot affect diagnostics.
        let _ = unsafe { EvtClose(self.0) };
    }
}

#[derive(Default)]
struct EventBatch {
    records: Vec<EventRecord>,
    incomplete: bool,
}

impl EventBatch {
    fn complete(self) -> Result<Vec<EventRecord>> {
        if self.incomplete {
            anyhow::bail!("The event log query timed out or returned unreadable records");
        }
        Ok(self.records)
    }

    /// The records that could be read, and whether some are missing. One
    /// damaged record must not cost the rest. Nothing read is a failure.
    fn readable(self) -> Result<(Vec<EventRecord>, bool)> {
        if self.records.is_empty() {
            return self.complete().map(|records| (records, false));
        }
        Ok((self.records, self.incomplete))
    }
}

/// `PendingFileRenameOperations` is a `REG_MULTI_SZ` containing source/
/// destination pairs. An empty destination means delete-on-reboot. Only the
/// operation count leaves the collector: even a basename can contain private
/// user or customer data, and diagnostic output may be exported or sent to an
/// explicitly configured AI provider.
fn count_pending_file_operations(entries: &[String]) -> usize {
    entries
        .chunks(2)
        .filter(|pair| pair.first().is_some_and(|source| !source.trim().is_empty()))
        .count()
}

fn registry_key_exists(hive: &RegKey, path: &str, label: &str) -> Result<bool> {
    match hive.open_subkey(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(anyhow::anyhow!(
            "Could not read the {label} restart marker: {error}"
        )),
    }
}

fn read_pending_file_operations(hive: &RegKey) -> Result<Vec<String>> {
    let key = match hive.open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager") {
        Ok(key) => key,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(anyhow::anyhow!(
                "Could not read deferred file operations: {error}"
            ));
        }
    };
    match key.get_value::<Vec<String>, _>("PendingFileRenameOperations") {
        Ok(entries) => Ok(entries),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(anyhow::anyhow!(
            "Could not read deferred file operations: {error}"
        )),
    }
}

fn pending_reboot_output(
    component_servicing: bool,
    windows_update: bool,
    operation_count: usize,
) -> Value {
    let mut reasons = Vec::new();
    if component_servicing {
        reasons.push("component_based_servicing");
    }
    if windows_update {
        reasons.push("windows_update");
    }
    let restart_required = !reasons.is_empty();
    let summary = if restart_required {
        let labels = reasons
            .iter()
            .map(|reason| match *reason {
                "windows_update" => "Windows Update",
                "component_based_servicing" => "Windows component servicing",
                _ => "Windows",
            })
            .collect::<Vec<_>>()
            .join(" and ");
        format!("A restart is required by {labels}.")
    } else if operation_count > 0 {
        let operation_label = if operation_count == 1 {
            "operation"
        } else {
            "operations"
        };
        format!(
            "Windows Update and component servicing do not require a restart. Windows has {operation_count} deferred file {operation_label} queued for the next restart; this marker alone does not establish that you must restart now."
        )
    } else {
        "Windows Update and component servicing do not require a restart.".to_string()
    };
    json!({
        // `pending` remains for stored-scan compatibility. It now has the
        // same strict meaning as `restart_required`.
        "pending": restart_required,
        "restart_required": restart_required,
        "reasons": reasons,
        "summary": summary,
        "deferred_file_operations": {
            "pending": operation_count > 0,
            "operation_count": operation_count,
        }
    })
}

/// Bound on scheduled tasks visited per scan: every task still gets its
/// Name/Path/State reads so the enabled-only filter sees the whole tree.
const SCHEDULED_TASK_VISIT_CAP: usize = 4000;
/// How many enabled rows get the four extra property reads (the output cap
/// is 200 rows, so later enabled rows ship with identity fields only).
const ENABLED_FULL_ROWS: usize = 200;

impl NativeDiagnostics {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    pub fn run_wmi_query(&self, class_name: &str, namespace: Option<&str>) -> Result<Value> {
        let wmi_con = if let Some(ns) = namespace {
            WmiConnection::with_namespace(ns)?
        } else {
            WmiConnection::new()?
        };
        let results = wmi_con.query_class(class_name)?;

        let json_results: Vec<Value> = results
            .into_iter()
            .map(|r| {
                let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                Value::Object(obj)
            })
            .collect();

        Ok(Value::Array(json_results))
    }

    /// The startup entries Windows lists, each with whether it is turned on.
    /// `Win32_StartupCommand` also returns the ones a person turned off in
    /// Task Manager or Settings.
    pub fn get_startup_commands(&self) -> Result<Value> {
        let mut rows = self.run_wmi_query("Win32_StartupCommand", None)?;
        let place = |row: &Value| {
            let text = |key: &str| row[key].as_str().unwrap_or_default().to_lowercase();
            (text("Name"), text("Location"))
        };
        let places: Vec<_> = rows.as_array().into_iter().flatten().map(place).collect();
        for row in rows.as_array_mut().into_iter().flatten() {
            let own = place(row);
            let shared = places.iter().filter(|other| **other == own).count() > 1;
            if let Some(enabled) = Self::startup_choice(row, shared) {
                row["Enabled"] = Value::Bool(enabled);
            }
        }
        Ok(rows)
    }

    /// Whether a startup entry is turned on, or `None` when that is unknown.
    fn startup_choice(row: &Value, shared: bool) -> Option<bool> {
        const APPROVED: &str =
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
        let name = row["Name"].as_str()?;
        let key =
            crate::readings::approval_key(row["Location"].as_str()?, row["UserSID"].as_str())?;
        let (hive, base) = match &key.account {
            Some(account) => (RegKey::predef(HKEY_USERS), format!(r"{account}\{APPROVED}")),
            None => (RegKey::predef(HKEY_LOCAL_MACHINE), APPROVED.to_owned()),
        };
        let mut lists = Vec::new();
        for list in key.lists {
            let choices = match hive.open_subkey(format!(r"{base}\{list}")) {
                Ok(choices) => choices,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    lists.push((*list, Vec::new()));
                    continue;
                }
                Err(_) => return None,
            };
            let recorded = choices
                .enum_values()
                .filter_map(std::result::Result::ok)
                .map(|(name, value)| (name, value.bytes.to_vec()))
                .collect();
            lists.push((*list, recorded));
        }
        crate::readings::startup_state(name, &lists, shared)
    }

    /// Every property of a class except the ones named, as a JSON array.
    pub fn run_wmi_query_without(&self, class_name: &str, excluded: &[&str]) -> Result<Value> {
        let results = WmiConnection::new()?.query_class_without(class_name, excluded)?;
        Ok(Value::Array(
            results
                .into_iter()
                .map(|row| Value::Object(row.into_iter().collect()))
                .collect(),
        ))
    }

    pub fn run_wmi_custom_query(&self, wql: &str, namespace: Option<&str>) -> Result<Value> {
        let wmi_con = if let Some(ns) = namespace {
            WmiConnection::with_namespace(ns)?
        } else {
            WmiConnection::new()?
        };
        let results = wmi_con.query(wql)?;

        let json_results: Vec<Value> = results
            .into_iter()
            .map(|r| {
                let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                Value::Object(obj)
            })
            .collect();

        Ok(Value::Array(json_results))
    }

    pub fn get_operating_system_info(&self) -> Result<Value> {
        let mut value = self.run_wmi_query("Win32_OperatingSystem", None)?;
        let registry = self.windows_release_registry_info();
        if let Value::Array(rows) = &mut value
            && let Some(Value::Object(first)) = rows.first_mut()
        {
            for (key, value) in registry {
                first.insert(key, value);
            }
        }
        Ok(value)
    }

    // Method form keeps every collector reachable through `NativeDiagnostics`.
    #[allow(clippy::unused_self)]
    fn windows_release_registry_info(&self) -> serde_json::Map<String, Value> {
        let mut out = serde_json::Map::new();
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let Ok(key) = hklm.open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") else {
            return out;
        };

        for name in [
            "ProductName",
            "DisplayVersion",
            "ReleaseId",
            "CurrentBuild",
            "CurrentBuildNumber",
            "EditionID",
            "InstallationType",
        ] {
            if let Ok(value) = key.get_value::<String, _>(name) {
                out.insert(name.to_string(), json!(value));
            }
        }
        let build = out
            .get("CurrentBuild")
            .or_else(|| out.get("CurrentBuildNumber"))
            .and_then(Value::as_str);
        if let Some(name) = out.get("ProductName").and_then(Value::as_str) {
            let name = wfdiag_native_issues::evidence::product_name(name, build);
            out.insert("ProductName".to_string(), json!(name));
        }
        if let Ok(ubr) = key.get_value::<u32, _>("UBR") {
            out.insert("UBR".to_string(), json!(ubr));
            let build = out
                .get("CurrentBuild")
                .or_else(|| out.get("CurrentBuildNumber"))
                .and_then(Value::as_str);
            if let Some(build) = build {
                out.insert("FullBuild".to_string(), json!(format!("{build}.{ubr}")));
            }
        }
        out
    }

    /// High-signal System-log event codes for issue detection, aggregated by
    /// (source, code) over the last 7 days. Deliberately separate from the
    /// `event_logs` task (the newest 50 Critical and Error rows of each log,
    /// then a few capped supplementary rows): every record of these sources
    /// counts here, whatever its level, up to a higher cap. Time filtering
    /// happens in the Event Log query, which avoids the slow unbounded WMI
    /// `Win32_NTLogEvent` sweep.
    pub fn get_critical_event_codes(&self) -> Result<Value> {
        const WINDOW_DAYS: i64 = 7;
        const ROW_CAP: usize = 100;
        let mut events: Vec<Value> = Vec::new();
        let mut incomplete_sources = Vec::new();
        for &(_, source, codes) in wfdiag_native_issues::evidence::CRITICAL_EVENTS {
            // Ask for one more row than is kept: a full page means more rows
            // exist, so the counts are lower bounds and the source is partial.
            let Ok(mut batch) =
                Self::query_event_records("System", source, codes, WINDOW_DAYS, ROW_CAP + 1)
            else {
                incomplete_sources.push(source);
                continue;
            };
            let overflowed = crate::event_record::truncate_to_cap(&mut batch.records, ROW_CAP);
            if batch.incomplete || overflowed {
                incomplete_sources.push(source);
            }
            let records = batch.records;
            let mut groups: HashMap<u64, (u64, i64, String)> = HashMap::new();
            for record in records {
                let entry = groups.entry(record.code).or_insert((0, 0, String::new()));
                entry.0 += 1;
                if record.time_secs >= entry.1 {
                    entry.1 = record.time_secs;
                    entry.2 = record.sample_message;
                }
            }
            // Deterministic order: this JSON feeds issue text, exports and
            // the scan fingerprint, so iteration order must not depend on
            // HashMap hashing (2026-09-03 audit).
            let mut grouped: Vec<(u64, (u64, i64, String))> = groups.into_iter().collect();
            grouped.sort_by_key(|(code, _)| *code);
            for (code, (count, last_seen, sample_message)) in grouped {
                events.push(json!({
                    "source": source,
                    "code": code,
                    "count": count,
                    "last_seen": wfdiag_native_core::timestamp::Timestamp::from_secs(last_seen).to_iso_string(),
                    "sample_message": sample_message,
                }));
            }
        }

        if events.is_empty()
            && incomplete_sources.len() == wfdiag_native_issues::evidence::CRITICAL_EVENTS.len()
        {
            anyhow::bail!("None of the critical System log queries completed");
        }
        let mut report = json!({ "window_days": WINDOW_DAYS, "events": events });
        if !incomplete_sources.is_empty() {
            report["incomplete_sources"] = json!(incomplete_sources);
        }
        Ok(report)
    }

    /// A read-only, bounded query of three System log providers. A gap
    /// prevents reconstruction from individual kernel transitions.
    pub fn get_sleep_history(&self) -> Result<Value> {
        use crate::sleep_history::{GENERAL, POWER, TROUBLESHOOTER, summarize};
        const LIMIT: usize = 128;
        let mut available = false;
        let mut incomplete = false;
        let mut records = Vec::new();
        for (provider, ids) in [
            (TROUBLESHOOTER, &[1u32][..]),
            (POWER, &[41, 42, 107, 506, 507]),
            (GENERAL, &[12, 13]),
        ] {
            if let Ok(batch) = Self::query_event_records("System", provider, ids, 7, LIMIT) {
                available = true;
                incomplete |= batch.incomplete || batch.records.len() == LIMIT;
                records.extend(batch.records);
            } else {
                incomplete = true;
            }
        }
        if !available {
            anyhow::bail!("Windows sleep and wake events could not be read.");
        }
        Ok(summarize(
            records,
            incomplete,
            wfdiag_native_issues::Timestamp::now(),
        ))
    }

    /// The start time recorded by the newest "operating system started"
    /// record. `None` when the System log no longer holds it or cannot be read.
    #[must_use]
    pub fn boot_started() -> Option<wfdiag_native_issues::Timestamp> {
        // Any age: a long-running PC booted well before the usual windows.
        const ANY_AGE_DAYS: i64 = 36_500;
        let batch = Self::query_event_records(
            "System",
            "Microsoft-Windows-Kernel-General",
            &[12],
            ANY_AGE_DAYS,
            1,
        )
        .ok()?;
        crate::event_record::boot_started(batch.records.first()?)
    }

    fn query_event_records(
        channel: &str,
        source: &str,
        codes: &[u32],
        window_days: i64,
        row_cap: usize,
    ) -> Result<EventBatch> {
        let mut predicates = vec![format!(
            "Provider[@Name='{}']",
            source.replace('\'', "&apos;")
        )];
        if !codes.is_empty() {
            let code_predicate = codes
                .iter()
                .map(|code| format!("EventID={code}"))
                .collect::<Vec<_>>()
                .join(" or ");
            predicates.push(format!("({code_predicate})"));
        }
        Self::query_channel_events(channel, &predicates, window_days, row_cap)
    }

    fn query_recent_error_events(
        channel: &str,
        window_days: i64,
        row_cap: usize,
    ) -> Result<EventBatch> {
        Self::query_channel_events(
            channel,
            &["(Level=1 or Level=2)".to_string()],
            window_days,
            row_cap,
        )
    }

    fn query_channel_events(
        channel: &str,
        system_predicates: &[String],
        window_days: i64,
        row_cap: usize,
    ) -> Result<EventBatch> {
        Self::query_channel_events_where(channel, system_predicates, None, window_days, row_cap)
    }

    fn query_channel_events_where(
        channel: &str,
        system_predicates: &[String],
        data_predicate: Option<&str>,
        window_days: i64,
        row_cap: usize,
    ) -> Result<EventBatch> {
        let window_ms = window_days * 24 * 60 * 60 * 1000;
        let xpath = crate::event_record::event_xpath(window_ms, system_predicates, data_predicate);

        let channel_w = wide_null(channel);
        let xpath_w = wide_null(&xpath);
        let query = unsafe {
            EvtQuery(
                None,
                PCWSTR(channel_w.as_ptr()),
                PCWSTR(xpath_w.as_ptr()),
                EvtQueryChannelPath.0 | EvtQueryReverseDirection.0,
            )
        }?;
        let query = EventLogHandle(query);

        let mut handles = [0isize; 16];
        let (records, incomplete) = crate::event_record::read_capped(
            row_cap,
            handles.len(),
            crate::event_record::EVENT_QUERY_PATIENCE,
            std::time::Instant::now,
            |capacity| {
                use crate::event_record::Fetched;
                let mut returned = 0u32;
                if let Err(error) =
                    unsafe { EvtNext(query.0, &mut handles[..capacity], 250, 0, &raw mut returned) }
                {
                    let code = error.code();
                    return if code == ERROR_NO_MORE_ITEMS.to_hresult() {
                        Fetched::End
                    } else if code == ERROR_TIMEOUT.to_hresult() {
                        Fetched::TimedOut
                    } else {
                        Fetched::Failed
                    };
                }
                Fetched::Rows(
                    handles
                        .iter()
                        .take(returned as usize)
                        .map(|raw_handle| {
                            let event = EventLogHandle(EVT_HANDLE(*raw_handle));
                            Self::render_event_xml(event.0)
                                .ok()
                                .and_then(|text| EventRecord::parse(&text))
                        })
                        .collect(),
                )
            },
        );
        Ok(EventBatch {
            records,
            incomplete,
        })
    }

    fn render_event_xml(event_handle: EVT_HANDLE) -> Result<String> {
        let mut buffer_used = 0u32;
        let mut property_count = 0u32;
        let _ = unsafe {
            EvtRender(
                None,
                event_handle,
                EvtRenderEventXml.0,
                0,
                None,
                &raw mut buffer_used,
                &raw mut property_count,
            )
        };
        if buffer_used == 0 {
            return Err(anyhow::anyhow!("Event XML render returned no buffer"));
        }

        let mut buffer = vec![0u16; (buffer_used as usize).div_ceil(2)];
        unsafe {
            EvtRender(
                None,
                event_handle,
                EvtRenderEventXml.0,
                buffer_used,
                Some(buffer.as_mut_ptr().cast()),
                &raw mut buffer_used,
                &raw mut property_count,
            )
        }?;

        let len = buffer
            .iter()
            .position(|ch| *ch == 0)
            .unwrap_or(buffer.len());
        Ok(String::from_utf16_lossy(&buffer[..len]))
    }

    /// Required-restart detection plus non-actionable deferred file cleanup.
    ///
    /// Windows Update/CBS markers are high-confidence requirements. The
    /// `PendingFileRenameOperations` queue is real, but by itself does not say
    /// which component queued the work or establish restart urgency.
    pub fn get_pending_reboot(&self) -> Result<Value> {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let component_servicing = registry_key_exists(
            &hklm,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
            "Windows component servicing",
        )?;
        let windows_update = registry_key_exists(
            &hklm,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
            "Windows Update",
        )?;
        let pending_file_entries = read_pending_file_operations(&hklm)?;
        Ok(pending_reboot_output(
            component_servicing,
            windows_update,
            count_pending_file_operations(&pending_file_entries),
        ))
    }

    /// This optional association query runs once in the requested device
    /// inventory only. It is never part of live sampling.
    pub fn system_devices(&self) -> Result<Value> {
        let wmi = WmiConnection::new()?;
        let mut devices = wmi
            .query_class("Win32_SystemDevices")?
            .into_iter()
            .map(|r| Value::Object(r.into_iter().collect()))
            .collect::<Vec<_>>();
        if !devices.is_empty()
            && let Ok(rows) =
                wmi.query("SELECT Antecedent, Dependent FROM Win32_PnPAllocatedResource")
        {
            let links = rows
                .into_iter()
                .map(|r| Value::Object(r.into_iter().collect()))
                .collect::<Vec<_>>();
            wfdiag_native_issues::guidance::inspect::attach_resources(&mut devices, &links);
        }
        Ok(Value::Array(devices))
    }

    pub fn media_devices(&self) -> Result<Value> {
        let wmi = WmiConnection::new()?;
        let rows=wmi.query("SELECT Name, DeviceID, PNPClass, Status, ConfigManagerErrorCode FROM Win32_PnPEntity WHERE PNPClass='MEDIA' OR PNPClass='AudioEndpoint' OR PNPClass='Bluetooth'")?;
        Ok(Value::Array(
            rows.into_iter()
                .map(|mut row| {
                    if let Some(value) = row.remove("DeviceID")
                        && let Some(id) = value.as_str()
                        && let Some(token) =
                            wfdiag_native_issues::guidance::inspect::opaque_id(&[id])
                    {
                        row.insert("DeviceRef".into(), Value::String(token));
                    }
                    Value::Object(row.into_iter().collect())
                })
                .collect(),
        ))
    }

    /// Devices reporting a Device Manager problem code (yellow-bang devices).
    /// Code 22 = disabled by the user — callers treat it as lower severity.
    pub fn get_device_errors(&self) -> Result<Value> {
        let wmi_con = WmiConnection::new()?;
        let rows = wmi_con.query(
            "SELECT Name, DeviceID, PNPClass, ConfigManagerErrorCode, Status FROM Win32_PnPEntity \
             WHERE ConfigManagerErrorCode <> 0",
        )?;
        let json_results: Vec<Value> = rows
            .into_iter()
            .map(|r| Value::Object(r.into_iter().collect()))
            .collect();
        Ok(Value::Array(json_results))
    }

    /// Antivirus products from Security Center (same productState bitfield
    /// family as the firewall task). The namespace is absent on Server SKUs —
    /// the resulting task failure reads as "unknown", never as "disabled".
    pub fn get_defender_status(&self) -> Result<Value> {
        self.run_wmi_query("AntiVirusProduct", Some(r"root\SecurityCenter2"))
    }

    /// Windows Firewall's own profiles beside the firewalls registered with
    /// Security Center. That list holds third-party products only, so it is
    /// empty on a PC whose only firewall is Windows Firewall. One unreadable
    /// source is recorded in the output; the task fails when both are.
    pub fn get_firewall_status(&self) -> Result<Value> {
        let profiles = Self::firewall_profiles();
        let products = self.run_wmi_query("FirewallProduct", Some(r"root\SecurityCenter2"));
        wfdiag_native_issues::issue_detector::firewall_status_output(profiles, products)
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Whether each Windows Firewall profile is on, as it is in effect.
    ///
    /// Asked for without a store, this class answers from the stored local
    /// policy, and so does `INetFwPolicy2::get_FirewallEnabled` ("enabled
    /// locally; the effective result may differ due to group policy"). The
    /// active store is the result of every policy that applies, Group Policy
    /// and device management included. Needs no elevation.
    fn firewall_profiles() -> Result<Value> {
        let rows = WmiConnection::with_namespace(r"root\StandardCimv2")?.query_with_context(
            "SELECT Name, Enabled FROM MSFT_NetFirewallProfile",
            &[("PolicyStore", "ActiveStore")],
        )?;
        Ok(Value::Array(
            rows.into_iter()
                .map(|row| Value::Object(row.into_iter().collect()))
                .collect(),
        ))
    }

    pub fn get_native_disk_space(&self) -> Result<Value> {
        let wmi_con = WmiConnection::new()?;
        let results = wmi_con.query("SELECT * FROM Win32_LogicalDisk WHERE DriveType=3")?;

        let drives: Vec<Value> = results
            .into_iter()
            .map(|r| {
                let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                Value::Object(obj)
            })
            .collect();

        Ok(Value::Array(drives))
    }

    pub fn get_native_network_adapters(&self) -> Result<Value> {
        Self::network_adapters(crate::network_path::AdapterFields::Inventory)
    }

    pub(crate) fn network_adapters(fields: crate::network_path::AdapterFields) -> Result<Value> {
        let wmi = WmiConnection::new()?;
        fields.collect(|query| wmi.query(query))
    }

    pub fn get_system_info(&self) -> Result<Value> {
        let mut system_info = SYSTEM_INFO::default();
        unsafe {
            GetSystemInfo(&raw mut system_info);
        }

        Ok(json!({
            "processor_architecture": unsafe { system_info.Anonymous.Anonymous.wProcessorArchitecture.0 },
            "number_of_processors": system_info.dwNumberOfProcessors,
            "page_size": system_info.dwPageSize,
            "minimum_application_address": format!("{:p}", system_info.lpMinimumApplicationAddress),
            "maximum_application_address": format!("{:p}", system_info.lpMaximumApplicationAddress),
            "active_processor_mask": system_info.dwActiveProcessorMask,
            "processor_type": system_info.dwProcessorType,
            "allocation_granularity": system_info.dwAllocationGranularity,
            "processor_level": system_info.wProcessorLevel,
            "processor_revision": system_info.wProcessorRevision,
        }))
    }

    pub fn get_native_system_info(&self) -> Result<Value> {
        // Get OS info from WMI
        let wmi_con = WmiConnection::new()?;
        let os_results = wmi_con.query("SELECT * FROM Win32_OperatingSystem")?;
        let comp_results = wmi_con.query("SELECT * FROM Win32_ComputerSystem")?;

        let mut info = json!({});

        // Add OS information
        if let Some(os) = os_results.first() {
            let mut os_info = json!({});
            for (key, value) in os {
                os_info[key] = value.clone();
            }

            // Parse Windows version details
            if let Some(caption) = os.get("Caption").and_then(|v| v.as_str()) {
                let windows_version = if caption.contains("Windows 11") {
                    "Windows 11"
                } else if caption.contains("Windows 10") {
                    "Windows 10"
                } else if caption.contains("Windows 8.1") {
                    "Windows 8.1"
                } else if caption.contains("Windows 8") {
                    "Windows 8"
                } else if caption.contains("Windows 7") {
                    "Windows 7"
                } else if caption.contains("Server 2022") {
                    "Windows Server 2022"
                } else if caption.contains("Server 2019") {
                    "Windows Server 2019"
                } else if caption.contains("Server 2016") {
                    "Windows Server 2016"
                } else {
                    "Windows"
                };
                os_info["windows_version"] = json!(windows_version);
            }

            info["os_version"] = os_info;
        }

        // Add Computer System information
        if let Some(comp) = comp_results.first() {
            let mut comp_info = json!({});
            for (key, value) in comp {
                comp_info[key] = value.clone();
            }
            info["computer_system"] = comp_info;
        }

        // Add native system info
        let mut native_info = SYSTEM_INFO::default();
        unsafe {
            GetSystemInfo(&raw mut native_info);
        }

        info["processor_info"] = json!({
            "architecture": unsafe { native_info.Anonymous.Anonymous.wProcessorArchitecture.0 },
            "processor_count": native_info.dwNumberOfProcessors,
            "processor_type": native_info.dwProcessorType,
            "processor_level": native_info.wProcessorLevel,
            "processor_revision": native_info.wProcessorRevision,
        });

        // Get additional system info
        {
            let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
            if let Ok(cv_key) = hklm.open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
            {
                let mut version_info = json!({});

                // Read various version fields
                for field in &[
                    "ProductName",
                    "DisplayVersion",
                    "CurrentBuild",
                    "EditionID",
                    "CompositionEditionID",
                ] {
                    if let Ok(value) = cv_key.get_value::<String, _>(field) {
                        version_info[field] = json!(value);
                    }
                }
                if let Some(name) = version_info["ProductName"].as_str() {
                    let build = version_info["CurrentBuild"].as_str();
                    version_info["ProductName"] =
                        json!(wfdiag_native_issues::evidence::product_name(name, build));
                }
                if let Ok(ubr) = cv_key.get_value::<u32, _>("UBR") {
                    version_info["UBR"] = json!(ubr.to_string());
                }

                info["windows_version_details"] = version_info;
            }

            // Get hardware info
            if let Ok(hw_key) =
                hklm.open_subkey("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0")
                && let Ok(cpu_name) = hw_key.get_value::<String, _>("ProcessorNameString")
            {
                info["cpu_name"] = json!(cpu_name.trim());
            }
        }

        Ok(info)
    }

    pub fn get_drivers(&self) -> Result<Value> {
        let wmi_con = WmiConnection::new()?;
        let mut drivers = Vec::new();

        // Get PnP signed drivers (main source on modern Windows)
        match wmi_con.query(
            "SELECT Name, DeviceName, DeviceID, DriverVersion, DriverDate, DriverProviderName, DeviceClass, IsSigned, Signer, InfName FROM Win32_PnPSignedDriver"
        ) {
            Ok(pnp_results) => {
                for result in pnp_results {
                    let mut driver_info: serde_json::Map<String, Value> = result.into_iter().collect();
                    // Stable local comparison without copying PnP identifiers
                    // into reports which previously omitted them.
                    if let Some(id) = driver_info.remove("DeviceID")
                        && let Some(id) = id.as_str()
                        && let Some(key) = wfdiag_native_issues::guidance::inspect::opaque_id(&[id]) {
                        driver_info.insert("DeviceRef".into(), Value::String(key));
                    }
                    drivers.push(Value::Object(driver_info));
                }
            }
            Err(e) => {
                eprintln!("Failed to query Win32_PnPSignedDriver: {e}");
            }
        }

        // If no drivers found, return error
        if drivers.is_empty() {
            return Err(anyhow::anyhow!("No drivers found or WMI query failed"));
        }

        Ok(Value::Array(drivers))
    }

    /// Read actual performance events. Missing logs or fields never turn
    /// into guessed startup costs derived from the number of auto-runs.
    pub fn get_boot_performance(&self) -> Result<Value> {
        let (rows, incomplete) = Self::query_event_records(
            "Microsoft-Windows-Diagnostics-Performance/Operational",
            "Microsoft-Windows-Diagnostics-Performance",
            &[100, 101, 103],
            30,
            120,
        )?
        .readable()?;
        let mut boots = Vec::new();
        let mut delays = Vec::new();
        for row in rows {
            let field = |key: &str| {
                row.event_data
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
            };
            let number = |key: &str| field(key).and_then(|s| s.parse::<u64>().ok());
            if row.code == 100 {
                if let Some(ms) = number("BootTime") {
                    boots.push(json!({"time":row.time_iso,"boot_ms":ms, "desktop_ms":number("MainPathBootTime"),
                        "post_boot_ms":number("BootPostBootTime")}));
                }
            } else if let (Some(name), Some(ms)) = (
                field("Name").or_else(|| field("FriendlyName")),
                number("DegradationTime"),
            ) {
                delays.push(json!({"time":row.time_iso,"name":name,"delay_ms":ms,
                    "kind":if row.code==101 {"application"} else {"service"}}));
            }
        }
        Ok(json!({"boots":boots,"delays":delays,"window_days":30,"incomplete":incomplete}))
    }

    pub fn get_event_logs(&self) -> Result<Value> {
        use wfdiag_native_issues::evidence::{ERROR_LOG_DAYS, ERROR_LOG_ROW_LIMIT};
        let mut all_events = Vec::new();
        let mut unread = None;

        for log_file in ["System", "Application"] {
            // One log that cannot be read must not cost the other one.
            let page =
                Self::query_recent_error_events(log_file, ERROR_LOG_DAYS, ERROR_LOG_ROW_LIMIT)
                    .and_then(EventBatch::readable);
            let (records, incomplete) = match page {
                Ok(page) => page,
                Err(error) if unread.is_some() => return Err(error),
                Err(error) => {
                    unread = Some(error);
                    (Vec::new(), true)
                }
            };
            all_events.extend(
                records
                    .into_iter()
                    .map(|record| crate::event_record::error_row(log_file, &record)),
            );
            if incomplete {
                all_events.push(crate::event_record::unread_errors_row(log_file));
            }
        }
        all_events.extend(Self::supplementary_events());

        Ok(Value::Array(all_events))
    }

    /// Display driver recoveries and application crash reports are logged
    /// below Error level, so the query above never returns them. They follow
    /// the error rows, which keeps the error page and its count unchanged.
    fn supplementary_events() -> Vec<Value> {
        use crate::event_record::{event_name_predicate, supplementary_row};
        use wfdiag_native_issues::evidence::{
            APPLICATION_REPORTS, DISPLAY_RECOVERY, ERROR_LOG_DAYS, ERROR_REPORT,
            ERROR_REPORT_FIELDS, SUPPLEMENT_ROW_LIMIT,
        };
        let reports = event_name_predicate(APPLICATION_REPORTS);
        let mut rows = Vec::new();
        for (log_file, (source, code), data, keep) in [
            ("System", DISPLAY_RECOVERY, None, &[][..]),
            (
                "Application",
                ERROR_REPORT,
                Some(reports.as_str()),
                ERROR_REPORT_FIELDS,
            ),
        ] {
            // These pages add to the error rows. One that cannot be read
            // must not cost the scan its error rows, and must not vanish
            // either: its marker row says the page is missing.
            let page = Self::query_channel_events_where(
                log_file,
                &[
                    format!("Provider[@Name='{source}']"),
                    format!("(EventID={code})"),
                ],
                data,
                ERROR_LOG_DAYS,
                SUPPLEMENT_ROW_LIMIT,
            )
            .and_then(EventBatch::complete);
            match page {
                Ok(records) => rows.extend(
                    records
                        .into_iter()
                        .filter_map(|record| supplementary_row(log_file, &record, keep)),
                ),
                Err(_) => rows.push(crate::event_record::unread_supplement_row(
                    log_file, source, code,
                )),
            }
        }
        rows
    }

    pub fn get_installed_programs(&self) -> Result<Value> {
        let mut programs = Vec::new();

        // Check both 32-bit and 64-bit registry locations
        let paths = vec![
            (
                HKEY_LOCAL_MACHINE,
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            ),
            (
                HKEY_LOCAL_MACHINE,
                "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            ),
            (
                HKEY_CURRENT_USER,
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            ),
        ];

        let mut complete = true;
        let scopes = ["Machine", "Machine · 32 bit", "Current user"];
        for ((hkey, path), scope) in paths.into_iter().zip(scopes) {
            let key = match RegKey::predef(hkey).open_subkey(path) {
                Ok(key) => key,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    complete = false;
                    continue;
                }
            };
            for result in key.enum_keys() {
                let Ok(subkey_name) = result else {
                    complete = false;
                    continue;
                };
                let Ok(subkey) = key.open_subkey(&subkey_name) else {
                    complete = false;
                    continue;
                };
                let mut info = serde_json::Map::new();
                for field in [
                    "DisplayName",
                    "DisplayVersion",
                    "Publisher",
                    "InstallDate",
                    "UninstallString",
                    "InstallLocation",
                ] {
                    match subkey.get_value::<String, _>(field) {
                        Ok(value) if !value.is_empty() => {
                            info.insert(field.into(), Value::String(value));
                        }
                        Err(e)
                            if field == "DisplayName"
                                && e.kind() != std::io::ErrorKind::NotFound =>
                        {
                            complete = false;
                        }
                        _ => {}
                    }
                }
                if !info.contains_key("DisplayName") {
                    continue;
                }
                info.insert("Scope".into(), json!(scope));
                let id = wfdiag_native_issues::guidance::inspect::opaque_id(&[scope, &subkey_name]);
                info.insert("InstallationRef".into(), json!(id));
                programs.push(Value::Object(info));
            }
        }
        for row in &mut programs {
            row["InventoryComplete"] = Value::Bool(complete);
        }
        Ok(json!(programs))
    }

    pub fn run_dxdiag(&self) -> Result<Value> {
        eprintln!("[DXDIAG] Starting DirectX diagnostic");

        // Always use WMI as primary method - it's more reliable
        eprintln!("[DXDIAG] Getting DirectX info via WMI");
        self.get_directx_info_via_wmi()
    }

    // Method form keeps every collector reachable through `NativeDiagnostics`.
    #[allow(clippy::unused_self)]
    fn get_directx_info_via_wmi(&self) -> Result<Value> {
        let wmi_con = WmiConnection::new()?;
        let mut info = json!({
            "source": "WMI",
            "description": "DirectX information gathered from Windows Management Instrumentation"
        });

        // Try to determine DirectX version from registry
        {
            let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
            if let Ok(dx_key) = hklm.open_subkey("SOFTWARE\\Microsoft\\DirectX") {
                if let Ok(version) = dx_key.get_value::<String, _>("Version") {
                    info["directx_version"] = json!(version);
                }
                if let Ok(install_version) = dx_key.get_value::<u32, _>("InstalledVersion") {
                    info["directx_installed_version"] = json!(install_version);
                }
            }
        }

        // Get video controller info
        let video = wmi_con.query("SELECT * FROM Win32_VideoController");
        let sound = wmi_con.query("SELECT * FROM Win32_SoundDevice");
        if let (Err(video), Err(sound)) = (&video, &sound) {
            anyhow::bail!("Display and sound devices could not be read: {video}; {sound}");
        }
        for (key, error) in [
            ("video_error", video.as_ref().err()),
            ("sound_error", sound.as_ref().err()),
        ] {
            if let Some(error) = error {
                info[key] = json!(error.to_string());
            }
        }
        if let Ok(video_results) = video {
            let video_info: Vec<Value> = video_results
                .into_iter()
                .map(|r| {
                    let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                    Value::Object(obj)
                })
                .collect();
            info["video_controllers"] = json!(video_info);
        }

        // Get sound device info
        if let Ok(sound_results) = sound {
            let sound_info: Vec<Value> = sound_results
                .into_iter()
                .map(|r| {
                    let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                    Value::Object(obj)
                })
                .collect();
            info["sound_devices"] = json!(sound_info);
        }

        Ok(info)
    }

    /// Get disk health using Windows Storage Management API (`MSFT_PhysicalDisk`)
    /// This is much faster than running chkdsk and provides SMART-like health data
    // One audited MSFT_PhysicalDisk extraction; splitting it would only scatter
    // the WMI field names.
    #[allow(clippy::too_many_lines)]
    pub fn get_disk_health(&self) -> Result<Value> {
        let mut health_info = json!({
            "status": "Healthy",
            "message": "All disks operating normally",
            "errors_found": false,
            "disks": []
        });

        let mut all_healthy = true;
        let mut disks_data = Vec::new();

        // Try Storage Management namespace for detailed health (MSFT_PhysicalDisk)
        if let Ok(wmi_storage) = WmiConnection::with_namespace(r"root\Microsoft\Windows\Storage") {
            if let Ok(physical_disks) = wmi_storage.query("SELECT * FROM MSFT_PhysicalDisk") {
                for disk in physical_disks {
                    let mut disk_info: serde_json::Map<String, Value> = disk.into_iter().collect();

                    // Parse health status (0=Healthy, 1=Warning, 2=Unhealthy)
                    // Default to 255 (Unknown) instead of 0 (Healthy) to avoid hiding issues
                    let health_status = disk_info
                        .get("HealthStatus")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(255);

                    // MSFT_PhysicalDisk.OperationalStatus is a UInt16[] array (CIM),
                    // rendered as a JSON array.
                    let states: Vec<u64> = match disk_info.get("OperationalStatus") {
                        Some(Value::Array(states)) => {
                            states.iter().filter_map(Value::as_u64).collect()
                        }
                        Some(state) => state.as_u64().into_iter().collect(),
                        None => Vec::new(),
                    };
                    let (operational_str, problem) =
                        wfdiag_native_issues::issue_detector::disk_operation(&states);
                    if problem {
                        all_healthy = false;
                    }
                    disk_info.insert("OperationalStatusText".to_string(), json!(operational_str));

                    let health_str = match health_status {
                        0 => "Healthy",
                        1 => {
                            all_healthy = false;
                            "Warning"
                        }
                        2 => {
                            all_healthy = false;
                            "Unhealthy"
                        }
                        _ => "Unknown", // Includes 255 (unavailable) and any unexpected values
                    };

                    disk_info.insert("HealthStatusText".to_string(), json!(health_str));

                    // Media type (0=Unspecified, 3=HDD, 4=SSD, 5=SCM)
                    let media_type = disk_info
                        .get("MediaType")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let media_str = match media_type {
                        3 => "HDD",
                        4 => "SSD",
                        5 => "SCM",
                        _ => "Unknown",
                    };
                    disk_info.insert("MediaTypeText".to_string(), json!(media_str));

                    // Bus type
                    let bus_type = disk_info
                        .get("BusType")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let bus_str = match bus_type {
                        1 => "SCSI",
                        2 => "ATAPI",
                        3 => "ATA",
                        4 => "1394",
                        5 => "SSA",
                        6 => "Fibre",
                        7 => "USB",
                        8 => "RAID",
                        9 => "iSCSI",
                        10 => "SAS",
                        11 => "SATA",
                        12 => "SD",
                        13 => "MMC",
                        15 => "File Backed Virtual",
                        16 => "Storage Spaces",
                        17 => "NVMe",
                        _ => "Unknown",
                    };
                    disk_info.insert("BusTypeText".to_string(), json!(bus_str));

                    disks_data.push(Value::Object(disk_info));
                }
            }

            // Keep mount identity checks inside the existing, read-only
            // device assessment. No topology polling on a monitor tick.
            crate::disk_topology::enrich(&wmi_storage, &mut disks_data);

            // Also get reliability counters if available
            if let Ok(reliability) =
                wmi_storage.query("SELECT * FROM MSFT_StorageReliabilityCounter")
            {
                health_info["reliability_counters"] = json!(
                    reliability
                        .into_iter()
                        .map(|r| {
                            let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                            Value::Object(obj)
                        })
                        .collect::<Vec<_>>()
                );
            }
        }

        // Fallback to Win32_DiskDrive if Storage namespace failed
        if disks_data.is_empty() {
            let wmi_con = WmiConnection::new()?;
            if let Ok(results) = wmi_con.query("SELECT Model, Size, InterfaceType, MediaType, Status, Partitions FROM Win32_DiskDrive") {
                for disk in results {
                    let mut disk_info: serde_json::Map<String, Value> = disk.into_iter().collect();

                    // Check disk status - default to "Unknown" instead of "OK" to avoid hiding issues
                    let status = disk_info
                        .get("Status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown");

                    if status != "OK" && status != "Unknown" {
                        all_healthy = false;
                    }

                    disk_info.insert("HealthStatusText".to_string(), json!(status));
                    disks_data.push(Value::Object(disk_info));
                }
            }
        }

        if disks_data.is_empty() {
            anyhow::bail!("Windows returned no physical disk health information");
        }
        if !disks_data
            .iter()
            .all(wfdiag_native_issues::issue_detector::disk_reports_healthy)
        {
            health_info["status"] = json!("Unknown");
            health_info["message"] =
                json!("Health information is incomplete for one or more disks");
        }
        health_info["disks"] = json!(disks_data);

        if !all_healthy {
            health_info["status"] = json!("Warning");
            health_info["message"] = json!("One or more disks may have issues");
            health_info["errors_found"] = json!(true);
        }

        Ok(health_info)
    }

    pub fn run_dism_health(&self) -> Result<Value> {
        // /English makes the parser deterministic on localized Windows
        // installations. The routine check stays intentionally lightweight;
        // /ScanHealth is a separate, explicit deep diagnostic because it can
        // take several minutes.
        Self::image_result(
            &Self::execute_secure_command(
                "dism",
                &["/online", "/cleanup-image", "/checkhealth", "/english"],
            )?,
            "CheckHealth",
        )
    }

    /// Explicit deep component-store scan. Kept separate from the routine
    /// health check because DISM documents `ScanHealth` as potentially slow.
    pub fn run_dism_scan_health(&self) -> Result<Value> {
        Self::scan_image(&|| true, &mut |_| {})
    }

    pub(crate) fn scan_image(
        permitted: &dyn Fn() -> bool,
        report: &mut dyn FnMut(u16),
    ) -> Result<Value> {
        let output = wfdiag_native_core::security::SecureCommandExecutor::new()
            .scan_image(permitted, report)?;
        Self::image_result(&output, "ScanHealth")
    }

    fn image_result(output: &std::process::Output, label: &str) -> Result<Value> {
        if output.status.success() {
            let output_str = wfdiag_native_core::security::decode_windows_output(&output.stdout);

            let (status, repairable, message) =
                wfdiag_native_issues::windows_image::parse_health_output(&output_str);
            Ok(json!({
                "raw_output": output_str,
                "status": status,
                "repairable": repairable,
                "message": message,
                "check": label
            }))
        } else {
            Err(anyhow::anyhow!(
                "DISM {label} failed: {}",
                wfdiag_native_core::security::failure_text(output)
            ))
        }
    }

    pub fn run_ipconfig(&self) -> Result<Value> {
        // Query Win32_NetworkAdapterConfiguration for IP settings (different from Network Adapters)
        let wmi_con = WmiConnection::new()?;

        let results = wmi_con.query("SELECT Index, SettingID, Description, IPAddress, IPSubnet, DefaultIPGateway, DNSServerSearchOrder, DHCPEnabled, DHCPServer, DHCPLeaseObtained, DHCPLeaseExpires, MACAddress, DNSDomain FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled = TRUE")?;

        let configs: Vec<Value> = results
            .into_iter()
            .map(|config| {
                let mut obj = serde_json::Map::new();

                // Copy relevant fields, filtering out nulls
                for (key, value) in config {
                    if !value.is_null() {
                        obj.insert(key, value);
                    }
                }

                Value::Object(obj)
            })
            .collect();

        Ok(json!(configs))
    }

    pub fn read_hosts_file(&self) -> Result<Value> {
        let (path, content, encoding) = Self::hosts_file_text()?;
        Ok(json!({
            "path": path,
            "encoding": encoding,
            "content": content,
            "entries": Self::parse_hosts_file(&content)
        }))
    }

    /// Where this PC keeps its hosts file, its text and its encoding.
    pub(crate) fn hosts_file_text() -> Result<(PathBuf, String, &'static str)> {
        let path = wfdiag_native_core::security::windows_root().join(r"System32\drivers\etc\hosts");
        let bytes =
            fs::read(&path).map_err(|e| anyhow::anyhow!("Failed to read hosts file: {e}"))?;
        let (text, encoding) = crate::readings::hosts_text(&bytes);
        Ok((path, text, encoding))
    }

    fn parse_hosts_file(content: &str) -> Vec<Value> {
        let mut entries = Vec::new();

        for line in content.lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if !line.is_empty() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 2 {
                    // Every alias is an independent mapping. Keeping only the
                    // first hostname allowed suspicious aliases later on the
                    // same line to evade the detector.
                    for hostname in &parts[1..] {
                        entries.push(json!({
                            "ip": parts[0],
                            "hostname": hostname
                        }));
                    }
                }
            }
        }

        entries
    }

    pub fn run_dsregcmd(&self) -> Result<Value> {
        // Check domain join status via WMI
        let wmi_con = WmiConnection::new()?;

        let cs_results =
            wmi_con.query("SELECT Domain, DomainRole, PartOfDomain FROM Win32_ComputerSystem")?;

        if let Some(result) = cs_results.into_iter().next() {
            let info: serde_json::Map<String, Value> = result.into_iter().collect();
            Ok(Value::Object(info))
        } else {
            Ok(json!({
                "error": "Failed to query domain information"
            }))
        }
    }

    pub fn get_disk_fragmentation(&self, permitted: &dyn Fn() -> bool) -> Result<Value> {
        // The task deadline bounds the whole collector, but an abandoned
        // blocking thread kept spawning one 300 s-capped `defrag /A` per
        // remaining drive after the scan had already moved on (2026-09-03
        // audit). The drives share one budget below the task deadline, and
        // each may use only what is left of it, so a slow drive cannot cost
        // the results already collected.
        let started = std::time::Instant::now();
        let wmi_con = WmiConnection::new()?;
        let disks = wmi_con.query("SELECT Name, SystemName, VolumeSerialNumber, FileSystem, Size FROM Win32_LogicalDisk WHERE DriveType=3")?;
        let mut fragmentation_results = Vec::new();

        for disk in disks {
            if !permitted() {
                return Err(anyhow::anyhow!("Drive analysis cancelled."));
            }
            if let Some(drive_letter) = disk.get("Name").and_then(|v| v.as_str()) {
                let volume_ref = (|| {
                    let serial = disk.get("VolumeSerialNumber")?.as_str()?.trim();
                    if serial.is_empty()
                        || !serial.bytes().all(|b| b.is_ascii_hexdigit())
                        || serial.bytes().all(|b| b == b'0')
                    {
                        return None;
                    }
                    let size = disk.get("Size")?;
                    let bytes = wfdiag_native_issues::guidance::inspect::capacity_bytes(size)?;
                    wfdiag_native_issues::guidance::inspect::opaque_id(&[
                        drive_letter,
                        disk.get("SystemName")?.as_str()?,
                        disk.get("FileSystem")?.as_str()?,
                        serial,
                        &bytes.to_string(),
                    ])
                })();
                let mut result_info = json!({
                    "VolumeRef": volume_ref,
                    "drive": drive_letter,
                    "fragmentation_percent": null,
                    "status": "Not analyzed",
                    "raw_output": ""
                });

                let Some(left) = crate::deadlines::next_drive_limit(started.elapsed()) else {
                    result_info["status"] = json!("Skipped: analysis budget exhausted");
                    fragmentation_results.push(result_info);
                    continue;
                };

                self.analyse_drive(drive_letter, left, permitted, &mut result_info);
                fragmentation_results.push(result_info);
            }
        }

        Ok(json!(fragmentation_results))
    }

    /// Run one `defrag /A` for `drive_letter` and fold its outcome into
    /// `result_info`.
    fn analyse_drive(
        &self,
        drive_letter: &str,
        limit: std::time::Duration,
        permitted: &dyn Fn() -> bool,
        result_info: &mut Value,
    ) {
        match wfdiag_native_core::security::SecureCommandExecutor::new().execute_command_within(
            "defrag",
            &[drive_letter, "/A"],
            limit,
            permitted,
        ) {
            Ok(output) => {
                // Use the OEM-codepage decoder like every other command consumer
                // in this file; defrag emits OEM text, which from_utf8_lossy would
                // corrupt to U+FFFD on non-English systems.
                let output_str =
                    wfdiag_native_core::security::decode_windows_output(&output.stdout);
                result_info["raw_output"] = json!(output_str.clone());

                if output.status.success() {
                    if let Some(percent) = self.parse_defrag_output(&output_str) {
                        result_info["fragmentation_percent"] = json!(percent);
                        result_info["status"] = json!("Analyzed");
                    } else {
                        result_info["status"] = json!("Analysis failed: Could not parse output");
                    }
                } else {
                    let error_str = wfdiag_native_core::security::failure_text(&output);
                    result_info["status"] = json!(format!("Analysis failed: {}", error_str));
                }
            }
            Err(e) => {
                result_info["status"] = json!(format!("Execution failed: {}", e));
            }
        }
    }

    // Method form keeps every collector reachable through `NativeDiagnostics`.
    #[allow(clippy::unused_self)]
    fn parse_defrag_output(&self, output: &str) -> Option<u32> {
        // Look for patterns like:
        // "Total fragmented space = 20%"
        // "Total fragmented space = 20 %"
        // "Current fragmentation = 15%"
        for line in output.lines() {
            let line_lower = line.to_lowercase();
            if line_lower.contains("fragmented space") || line_lower.contains("fragmentation") {
                // Extract number before % sign
                if let Some(percent_pos) = line.find('%') {
                    // Look backwards from % to find the number
                    let before_percent = &line[..percent_pos];
                    // Find the last number in the string
                    let num_str: String = before_percent
                        .chars()
                        .rev()
                        .take_while(|c| c.is_ascii_digit() || c.is_whitespace())
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    if let Ok(num) = num_str.trim().parse::<u32>() {
                        return Some(num);
                    }
                }
            }
        }
        None
    }

    pub fn get_native_services(&self) -> Result<Value> {
        let wmi_con = WmiConnection::new()?;
        let results = wmi_con
            .query("SELECT Name, DisplayName, State, StartMode, PathName FROM Win32_Service")?;

        let services: Vec<Value> = results
            .into_iter()
            .map(|r| {
                let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                Value::Object(obj)
            })
            .collect();

        Ok(Value::Array(services))
    }

    pub fn get_battery_report(&self) -> Result<Value> {
        struct TempFileCleanup(PathBuf);
        impl Drop for TempFileCleanup {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }

        // A PC with no battery has nothing to report, and powercfg took from
        // 6 to 56 seconds to say so. A battery query that fails is not "no
        // battery": the report then runs as before.
        if let Ok(batteries) =
            WmiConnection::new().and_then(|wmi| wmi.query("SELECT DeviceID FROM Win32_Battery"))
            && batteries.is_empty()
        {
            return Ok(wfdiag_native_issues::issue_detector::battery_report_without_a_battery());
        }

        let temp_file = std::env::temp_dir().join(format!(
            "wfdiag_battery_{}.html",
            uuid::Uuid::new_v4().simple()
        ));
        let temp_path = temp_file.to_string_lossy();
        let _cleanup = TempFileCleanup(temp_file.clone());

        let output =
            Self::execute_secure_command("powercfg", &["/batteryreport", "/output", &temp_path])?;

        if output.status.success() && temp_file.exists() {
            let html_content = fs::read_to_string(&temp_file)?;

            // Parse the HTML to extract battery information safely
            let battery_info = crate::battery_report::parse(&html_content);

            Ok(json!({
                "battery_summary": battery_info,
                "html_content": html_content,
                "parsed_data": true
            }))
        } else {
            Err(anyhow::anyhow!("Failed to generate battery report"))
        }
    }

    /// Disk-space breakdown of the system drive: the well-known consumers a
    /// home user can act on, measured by the portable walker inside a fixed
    /// budget. Output never carries absolute profile paths.
    pub fn get_disk_usage(&self) -> Result<Value> {
        use crate::disk_usage::{TargetKind, WalkBudget, measure};
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        use windows::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};

        // Cloud placeholders take no local space; count only what is here.
        const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
        const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
        const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

        let system_root = wfdiag_native_core::security::windows_root();
        let drive_root: PathBuf = system_root
            .ancestors()
            .last()
            .map_or_else(|| PathBuf::from(r"C:\"), Path::to_path_buf);
        let drive = drive_root
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_string();

        let drive_root_w = wide_null(&drive_root.to_string_lossy());
        let mut free_bytes = 0u64;
        let mut total_bytes = 0u64;
        let mut total_free = 0u64;
        // SAFETY: the out-pointers are valid for the call; the path is NUL-terminated.
        unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(drive_root_w.as_ptr()),
                Some(&raw mut free_bytes),
                Some(&raw mut total_bytes),
                Some(&raw mut total_free),
            )
        }
        .map_err(|error| anyhow::anyhow!("GetDiskFreeSpaceExW failed for {drive}: {error}"))?;

        let mut recycle = SHQUERYRBINFO {
            cbSize: u32::try_from(std::mem::size_of::<SHQUERYRBINFO>()).unwrap_or(u32::MAX),
            ..Default::default()
        };
        // SAFETY: `recycle.cbSize` is set and the struct outlives the call.
        let recycle_bin =
            unsafe { SHQueryRecycleBinW(PCWSTR(drive_root_w.as_ptr()), &raw mut recycle) }
                .ok()
                .map(|()| TargetKind::Measured {
                    bytes: u64::try_from(recycle.i64Size).unwrap_or(0),
                    entries: u64::try_from(recycle.i64NumItems).unwrap_or(0),
                });

        let targets = Self::disk_usage_targets(&system_root, &drive_root, recycle_bin);

        let placeholder = |metadata: &fs::Metadata| {
            metadata.file_attributes()
                & (FILE_ATTRIBUTE_OFFLINE
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                != 0
        };
        let report = measure(
            &drive,
            total_bytes,
            free_bytes,
            &targets,
            WalkBudget::default(),
            &std::time::Instant::now,
            &placeholder,
        );
        // Keep the actual completion time in the immutable raw evidence too.
        // Rebuilding a known-good baseline must never use a later case edit.
        let mut value = serde_json::to_value(report)
            .map_err(|error| anyhow::anyhow!("disk usage report did not serialise: {error}"))?;
        value["measured_at"] = wfdiag_native_issues::Timestamp::now()
            .to_iso_string()
            .into();
        Ok(value)
    }

    fn on_report_drive(root: &Path, drive_root: &Path) -> bool {
        root.ancestors().last().is_some_and(|volume| {
            volume
                .as_os_str()
                .eq_ignore_ascii_case(drive_root.as_os_str())
        })
    }

    /// The `OneDrive` folder on this drive. People can move or rename it, and
    /// a work account names it after the organisation. The report has one
    /// `OneDrive` figure, so with several accounts it shows the personal one.
    fn onedrive_folder(drive_root: &Path) -> Option<PathBuf> {
        let accounts =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\OneDrive\Accounts");
        let mut names: Vec<String> = accounts
            .iter()
            .flat_map(RegKey::enum_keys)
            .filter_map(std::result::Result::ok)
            .collect();
        names.sort_by_key(|name| !name.eq_ignore_ascii_case("Personal"));
        names
            .iter()
            .filter_map(|name| {
                let account = accounts.as_ref().ok()?.open_subkey(name).ok()?;
                account.get_value::<String, _>("UserFolder").ok()
            })
            .filter(|folder| !folder.trim().is_empty())
            .map(PathBuf::from)
            .chain(dirs::home_dir().map(|home| home.join("OneDrive")))
            .find(|folder| Self::on_report_drive(folder, drive_root) && folder.is_dir())
    }

    /// The consumers `get_disk_usage` measures, in a fixed order; the walker
    /// sorts the result by size.
    fn disk_usage_targets(
        system_root: &Path,
        drive_root: &Path,
        recycle_bin: Option<crate::disk_usage::TargetKind>,
    ) -> Vec<crate::disk_usage::ConsumerTarget> {
        use crate::disk_usage::{ConsumerId, ConsumerTarget, TargetKind};

        let mut targets: Vec<ConsumerTarget> = Vec::new();
        let mut directory = |id: ConsumerId, root: Option<PathBuf>| {
            // Known folders and TEMP can be redirected to other volumes.
            // Only include directories on the volume named by this report.
            if let Some(root) = root
                && Self::on_report_drive(&root, drive_root)
            {
                targets.push(ConsumerTarget {
                    id,
                    root,
                    kind: TargetKind::Directory,
                });
            }
        };
        directory(ConsumerId::Downloads, dirs::download_dir());
        directory(ConsumerId::Desktop, dirs::desktop_dir());
        directory(ConsumerId::Documents, dirs::document_dir());
        directory(ConsumerId::Videos, dirs::video_dir());
        directory(ConsumerId::Pictures, dirs::picture_dir());
        directory(ConsumerId::UserTemp, Some(std::env::temp_dir()));
        directory(ConsumerId::WindowsTemp, Some(system_root.join("Temp")));
        directory(
            ConsumerId::SoftwareDistribution,
            Some(system_root.join("SoftwareDistribution").join("Download")),
        );
        directory(ConsumerId::WindowsOld, Some(drive_root.join("Windows.old")));
        directory(ConsumerId::OneDriveCache, Self::onedrive_folder(drive_root));
        if let Some(kind) = recycle_bin {
            targets.push(ConsumerTarget {
                id: ConsumerId::RecycleBin,
                root: PathBuf::new(),
                kind,
            });
        }
        for (id, file) in [
            (ConsumerId::HibernationFile, "hiberfil.sys"),
            (ConsumerId::PageFile, "pagefile.sys"),
        ] {
            targets.push(ConsumerTarget {
                id,
                root: drive_root.join(file),
                kind: TargetKind::SingleFile,
            });
        }
        targets
    }

    /// Decode one kernel minidump's header (and, for 64-bit triage dumps,
    /// the faulting module). Never fails the task: a decode problem is
    /// reported as text beside the raw file facts.
    fn decode_minidump(path: &Path) -> (Option<Value>, Option<String>) {
        use crate::bugcheck::{
            decode_bugcheck, faulting_module, format_code, layout, parse_dump_header,
        };
        use std::io::Read;

        // The header decides everything but the faulting module; only a
        // 64-bit triage dump's driver list is worth the larger read.
        const MAX_READ: u64 = 1024 * 1024;
        let mut file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) => return (None, Some(format!("could not read the dump: {error}"))),
        };
        let mut bytes = Vec::with_capacity(layout::HEADER_LEN);
        if let Err(error) = (&mut file)
            .take(layout::HEADER_LEN as u64)
            .read_to_end(&mut bytes)
        {
            return (None, Some(format!("could not read the dump: {error}")));
        }
        let header = match parse_dump_header(&bytes) {
            Ok(header) => header,
            Err(error) => return (None, Some(error.to_string())),
        };
        if header.is_64 && header.dump_type == layout::DUMP_TYPE_TRIAGE {
            // Best effort: a short read leaves `faulting_module` at `None`.
            let _ = file
                .take(MAX_READ - layout::HEADER_LEN as u64)
                .read_to_end(&mut bytes);
        }
        let info = decode_bugcheck(header.bugcheck_code);
        let module = faulting_module(&bytes, &header);
        let crash_time = header
            .crash_time_unix_secs()
            .map(|secs| wfdiag_native_core::timestamp::Timestamp::from_secs(secs).to_iso_string());
        (
            Some(json!({
                "code": format_code(info.code),
                "code_value": info.code,
                "name": info.name,
                "plain": info.plain,
                "cause": info.cause,
                "cause_label": info.cause.label(),
                "next_action": info.next_action,
                "remediation": info.remediation,
                "parameters": header.parameters.iter().map(|p| format!("0x{p:016X}")).collect::<Vec<_>>(),
                "faulting_module": module,
                "crash_time": crash_time,
                "is_64": header.is_64,
                "dump_type": header.dump_type,
            })),
            None,
        )
    }

    pub fn get_minidumps(&self) -> Result<Value> {
        const DUMP_LIMIT: usize = 10;
        let Some(inventory) =
            crate::dump_files::inventory(&wfdiag_native_core::security::windows_root())?
        else {
            return Ok(json!({
                "dumps": [],
                "message": "No minidump directory found",
                "can_copy": false
            }));
        };

        let mut dumps = Vec::new();
        let mut candidates = Vec::new();
        for entry in inventory.files {
            let metadata = entry.metadata().map_err(|error| {
                anyhow::anyhow!(
                    "Failed to read metadata for {}: {error}",
                    entry.path().display()
                )
            })?;
            let modified = metadata.modified().map_err(|error| {
                anyhow::anyhow!(
                    "Failed to read modification time for {}: {error}",
                    entry.path().display()
                )
            })?;
            candidates.push((entry, metadata, modified));
        }
        candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.2));

        // Ten newest dumps, within a small budget: the check must never hold
        // the scan for a slow disk.
        let truncated = candidates.len() > DUMP_LIMIT;
        let decode_budget = std::time::Duration::from_secs(5);
        let started = std::time::Instant::now();
        for (entry, metadata, modified) in candidates.into_iter().take(DUMP_LIMIT) {
            let (bugcheck, decode_error) = if started.elapsed() < decode_budget {
                Self::decode_minidump(&entry.path())
            } else {
                (
                    None,
                    Some(
                        "not decoded: the dump-reading budget was spent on earlier files"
                            .to_string(),
                    ),
                )
            };
            dumps.push(json!({
                "filename": entry.file_name().to_string_lossy(),
                "size": metadata.len(),
                "created": metadata.created().unwrap_or(modified)
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |duration| duration.as_secs()),
                "path": entry.path().to_string_lossy(),
                "bugcheck": bugcheck,
                "decode_error": decode_error,
            }));
        }

        // Check if Desktop\Minidumps exists
        let desktop_minidumps = self.get_desktop_minidumps_path();
        let desktop_minidumps_exists = desktop_minidumps.as_ref().is_some_and(|p| p.exists());

        Ok(json!({
            "dumps": dumps,
            "count": dumps.len(),
            "truncated": truncated,
            "path": inventory.directory.to_string_lossy(),
            "can_copy": !dumps.is_empty(),
            "desktop_path": desktop_minidumps.map(|p| p.to_string_lossy().to_string()),
            "desktop_path_exists": desktop_minidumps_exists
        }))
    }

    /// Get the Desktop\Minidumps path for the current user
    // Method form keeps every collector reachable through `NativeDiagnostics`.
    #[allow(clippy::unused_self)]
    fn get_desktop_minidumps_path(&self) -> Option<PathBuf> {
        dirs::desktop_dir().map(|desktop_path| desktop_path.join("Minidumps"))
    }

    /// Copy minidumps to Desktop\Minidumps for easy sharing on forums
    pub fn copy_minidumps_to_desktop(&self) -> Result<Value> {
        let Some(inventory) =
            crate::dump_files::inventory(&wfdiag_native_core::security::windows_root())?
        else {
            return Ok(json!({
                "success": false,
                "message": "No minidump directory found",
                "copied_files": []
            }));
        };

        // Get Desktop\Minidumps path
        let Some(desktop_minidumps) = self.get_desktop_minidumps_path() else {
            return Ok(json!({
                "success": false,
                "message": "Could not determine Desktop path",
                "copied_files": []
            }));
        };

        // Create Desktop\Minidumps directory if it doesn't exist
        if !desktop_minidumps.exists()
            && let Err(e) = fs::create_dir_all(&desktop_minidumps)
        {
            return Ok(json!({
                "success": false,
                "message": format!("Failed to create Desktop\\Minidumps directory: {}", e),
                "copied_files": []
            }));
        }

        let mut copied_files = Vec::new();
        let mut errors = Vec::new();
        let mut total_copied = 0;

        for entry in inventory.files {
            let source_file = entry.path();
            let filename = entry.file_name();
            let dest_file = desktop_minidumps.join(&filename);

            match fs::copy(&source_file, &dest_file) {
                Ok(bytes_copied) => {
                    total_copied += 1;
                    copied_files.push(json!({
                        "filename": filename.to_string_lossy(),
                        "source": source_file.to_string_lossy(),
                        "destination": dest_file.to_string_lossy(),
                        "size": bytes_copied
                    }));
                }
                Err(e) => {
                    errors.push(format!(
                        "Failed to copy {}: {}",
                        filename.to_string_lossy(),
                        e
                    ));
                }
            }
        }

        Ok(json!({
            "success": total_copied > 0,
            "message": if total_copied > 0 {
                format!("Successfully copied {total_copied} minidump file(s) to Desktop\\Minidumps")
            } else if !errors.is_empty() {
                format!("Failed to copy minidumps: {}", errors.join(", "))
            } else {
                "No minidump files found to copy".to_string()
            },
            "copied_files": copied_files,
            "destination_path": desktop_minidumps.to_string_lossy(),
            "total_copied": total_copied,
            "errors": errors
        }))
    }

    pub fn get_store_apps(&self) -> Result<Value> {
        // Use Windows PackageManager API to enumerate installed packages
        use windows::Management::Deployment::PackageManager;
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

        // Initialize COM and WinRT once per thread (required for Tokio worker threads)
        thread_local! {
            static WINRT_INITIALIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        WINRT_INITIALIZED.with(|init| {
            if !init.get() {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    let _ = RoInitialize(RO_INIT_MULTITHREADED);
                }
                init.set(true);
            }
        });

        let mut apps = Vec::new();
        let mut complete = true;

        // Create PackageManager and enumerate packages
        let package_manager = PackageManager::new().map_err(|e| {
            anyhow::anyhow!(
                "Failed to create PackageManager: {} (0x{:08X})",
                e,
                e.code().0
            )
        })?;

        // Get packages for current user (empty string = current user)
        let packages = package_manager
            .FindPackages()
            .map_err(|e| anyhow::anyhow!("Failed to enumerate packages: {e}"))?;

        for package in packages {
            // Skip framework packages
            match package.IsFramework() {
                Ok(true) => continue,
                Err(_) => complete = false,
                Ok(false) => {}
            }

            let mut app_info = serde_json::Map::new();

            // Get package ID info
            if let Ok(id) = package.Id() {
                if let Ok(name) = id.Name() {
                    let name_str = name.display().to_string();
                    // Skip system framework packages
                    if name_str.contains("Microsoft.NET")
                        || name_str.contains("Microsoft.VCLibs")
                        || name_str.contains("Microsoft.UI.Xaml")
                    {
                        continue;
                    }
                    app_info.insert("Name".to_string(), json!(name_str));
                }
                if let Ok(version) = id.Version() {
                    app_info.insert(
                        "Version".to_string(),
                        json!(format!(
                            "{}.{}.{}.{}",
                            version.Major, version.Minor, version.Build, version.Revision
                        )),
                    );
                }
                if let Ok(publisher) = id.Publisher() {
                    app_info.insert(
                        "Publisher".to_string(),
                        json!(publisher.display().to_string()),
                    );
                }
                if let Ok(full_name) = id.FullName() {
                    app_info.insert(
                        "PackageFullName".to_string(),
                        json!(full_name.display().to_string()),
                    );
                }
                if let (Ok(family), Ok(arch), Ok(resource)) =
                    (id.FamilyName(), id.Architecture(), id.ResourceId())
                {
                    // Exclude only version. A framework/resource variant
                    // or a different processor architecture stays separate.
                    let key = wfdiag_native_issues::guidance::inspect::opaque_id(&[
                        &family.display().to_string(),
                        &arch.0.to_string(),
                        &format!("resource-{}", resource.display()),
                    ]);
                    app_info.insert("InstallationRef".into(), json!(key));
                    app_info.insert("Architecture".into(), json!(arch.0));
                }
            }

            // Get display name if available
            if let Ok(display_name) = package.DisplayName() {
                app_info.insert(
                    "DisplayName".to_string(),
                    json!(display_name.display().to_string()),
                );
            }

            if app_info.contains_key("Name") {
                apps.push(Value::Object(app_info));
            } else {
                complete = false;
            }
        }
        for row in &mut apps {
            row["InventoryComplete"] = Value::Bool(complete);
        }

        if apps.is_empty() {
            return Err(anyhow::anyhow!("No store apps found"));
        }

        Ok(json!(apps))
    }

    // `MEMORYSTATUSEX::dwLength` is an API-defined u32 the struct never outgrows.
    #[allow(clippy::cast_possible_truncation)]
    pub fn get_performance_data(&self) -> Result<Value> {
        use windows::Win32::System::SystemInformation::{
            GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
        };

        let mut perf_data = json!({});

        // Get memory info using GlobalMemoryStatusEx (native Windows API)
        unsafe {
            let mut mem_status = MEMORYSTATUSEX {
                dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };

            if GlobalMemoryStatusEx(&raw mut mem_status).is_ok() {
                let total_mb = mem_status.ullTotalPhys / 1024 / 1024;
                let avail_mb = mem_status.ullAvailPhys / 1024 / 1024;
                let used_percent = mem_status.dwMemoryLoad;

                perf_data["memory_performance"] = json!({
                    "TotalMBytes": total_mb,
                    "AvailableMBytes": avail_mb,
                    "UsedPercent": used_percent,
                    "TotalVirtualMBytes": mem_status.ullTotalVirtual / 1024 / 1024,
                    "AvailableVirtualMBytes": mem_status.ullAvailVirtual / 1024 / 1024,
                    "TotalPageFileMBytes": mem_status.ullTotalPageFile / 1024 / 1024,
                    "AvailablePageFileMBytes": mem_status.ullAvailPageFile / 1024 / 1024,
                });
            }

            // Get system info for CPU
            let mut sys_info = SYSTEM_INFO::default();
            GetSystemInfo(&raw mut sys_info);

            perf_data["cpu_performance"] = json!({
                "NumberOfLogicalProcessors": sys_info.dwNumberOfProcessors,
                "ProcessorArchitecture": match sys_info.Anonymous.Anonymous.wProcessorArchitecture.0 {
                    0 => "x86",
                    5 => "ARM",
                    6 => "IA64",
                    9 => "x64",
                    12 => "ARM64",
                    _ => "Unknown"
                },
                "ProcessorLevel": sys_info.wProcessorLevel,
                "PageSize": sys_info.dwPageSize,
            });
        }

        // Get CPU name and load from WMI (fallback for detailed info)
        if let Ok(wmi_con) = WmiConnection::new() {
            if let Ok(cpu_results) = wmi_con.query(
                "SELECT Name, LoadPercentage, NumberOfCores, MaxClockSpeed FROM Win32_Processor",
            ) && let Some(cpu_info) = crate::readings::merged_processors(
                cpu_results
                    .into_iter()
                    .map(|row| row.into_iter().collect())
                    .collect(),
            ) {
                // Merge with existing cpu_performance
                if let Some(existing) = perf_data.get_mut("cpu_performance")
                    && let Some(obj) = existing.as_object_mut()
                {
                    for (k, v) in cpu_info {
                        obj.insert(k, v);
                    }
                }
            }

            // Get disk info from WMI
            if let Ok(disk_results) = wmi_con
                .query("SELECT DeviceID, Size, FreeSpace FROM Win32_LogicalDisk WHERE DriveType=3")
            {
                let disks: Vec<Value> = disk_results
                    .into_iter()
                    .map(|r| {
                        let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                        Value::Object(obj)
                    })
                    .collect();
                if !disks.is_empty() {
                    perf_data["disk_performance"] = json!(disks);
                }
            }
        }

        Ok(perf_data)
    }

    // The recursive folder walker is kept beside its only call site.
    #[allow(clippy::items_after_statements)]
    pub fn get_scheduled_tasks(&self) -> Result<Value> {
        let tasks = Self::walk_scheduled_task_folders()?;

        // Filter and limit
        let filtered: Vec<Value> = tasks
            .into_iter()
            .filter(|t| {
                // Exclude disabled tasks and some noisy system tasks
                if let Some(state) = t.get("State").and_then(|s| s.as_str()) {
                    state != "Disabled"
                } else {
                    true
                }
            })
            .take(200)
            .collect();

        // Every task disabled (or none at all) is a legitimate machine
        // state, not a failed diagnostic (2026-09-03 audit).
        Ok(json!(filtered))
    }

    /// Enumerate the scheduled-task tree (depth 8, budgeted) over one COM
    /// session.
    fn walk_scheduled_task_folders() -> Result<Vec<Value>> {
        use windows::core::BSTR;

        // Every task gets Name/Path/State (three reads - State drives
        // the enabled-only filter, so the whole tree must be seen:
        // capping before the filter hid enabled tasks behind disabled
        // ones, 2026-09-03 audit). The expensive per-task property
        // reads are spent only on the first ENABLED_FULL_ROWS enabled
        // tasks; later ones run fine with the three identity fields the
        // consumer shows.
        let task_service = Self::connect_task_service()?;
        let root_folder: ITaskFolder = unsafe {
            task_service
                .GetFolder(&BSTR::from("\\"))
                .map_err(|e| anyhow::anyhow!("Failed to get root folder: {e}"))?
        };

        let mut tasks = Vec::new();
        let mut budget = SCHEDULED_TASK_VISIT_CAP;
        let mut enabled_full_used = 0_usize;
        let mut complete = true;

        unsafe {
            Self::enumerate_folder(
                &root_folder,
                &mut tasks,
                0,
                &mut budget,
                &mut enabled_full_used,
                &mut complete,
            );
        }
        // Folders that could not be read are not folders without tasks.
        if tasks.is_empty() && !complete {
            anyhow::bail!("Task Scheduler did not return its task folders");
        }
        if !complete {
            for task in &mut tasks {
                task["InventoryComplete"] = Value::Bool(false);
            }
        }

        Ok(tasks)
    }

    /// One COM session against the local task scheduler.
    fn connect_task_service() -> Result<ITaskService> {
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        };
        use windows::Win32::System::TaskScheduler::TaskScheduler;
        use windows::Win32::System::Variant::VARIANT;

        thread_local! {
            static COM_INITIALIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        COM_INITIALIZED.with(|init| {
            if !init.get() {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                init.set(true);
            }
        });

        unsafe {
            // Create TaskScheduler instance
            let task_service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| anyhow::anyhow!("Failed to create TaskScheduler: {e}"))?;

            // Connect to the task service (local, current user)
            let empty_var = VARIANT::default();
            task_service
                .Connect(&empty_var, &empty_var, &empty_var, &empty_var)
                .map_err(|e| anyhow::anyhow!("Failed to connect to TaskScheduler: {e}"))?;
            Ok(task_service)
        }
    }

    // Recursive task-tree walker. Every task gets Name/Path/State; the
    // four expensive property reads go only to the first ENABLED_FULL_ROWS
    // enabled rows (see walk_scheduled_task_folders).
    #[allow(clippy::too_many_arguments)]
    unsafe fn enumerate_folder(
        folder: &ITaskFolder,
        tasks: &mut Vec<Value>,
        depth: u32,
        budget: &mut usize,
        enabled_full_used: &mut usize,
        complete: &mut bool,
    ) {
        use windows::Win32::System::TaskScheduler::{
            TASK_STATE_DISABLED, TASK_STATE_QUEUED, TASK_STATE_READY, TASK_STATE_RUNNING,
        };
        use windows::Win32::System::Variant::VARIANT;
        // Limit recursion depth and total visited tasks.
        if depth > 8 || *budget == 0 {
            *complete = false;
            return;
        }

        unsafe {
            // Get tasks in this folder
            let listed = folder
                .GetTasks(0)
                .and_then(|tasks| tasks.Count().map(|count| (tasks, count)));
            if listed.is_err() {
                *complete = false;
            }
            if let Ok((task_collection, count)) = listed {
                for i in 1..=count {
                    if *budget == 0 {
                        *complete = false;
                        break;
                    }
                    *budget -= 1;
                    let idx = VARIANT::from(i);
                    if let Ok(task) = task_collection.get_Item(&idx) {
                        let mut task_info = serde_json::Map::new();

                        if let Ok(name) = task.Name() {
                            task_info
                                .insert("TaskName".to_string(), json!(name.display().to_string()));
                        }
                        if let Ok(path) = task.Path() {
                            task_info
                                .insert("TaskPath".to_string(), json!(path.display().to_string()));
                        }
                        let mut state_str = "Unknown";
                        if let Ok(state) = task.State() {
                            state_str = match state {
                                TASK_STATE_DISABLED => "Disabled",
                                TASK_STATE_QUEUED => "Queued",
                                TASK_STATE_READY => "Ready",
                                TASK_STATE_RUNNING => "Running",
                                _ => "Unknown",
                            };
                            task_info.insert("State".to_string(), json!(state_str));
                        }
                        // The expensive optional reads go only to the
                        // first enabled rows the output will keep.
                        let wants_extras =
                            state_str != "Disabled" && *enabled_full_used < ENABLED_FULL_ROWS;
                        if wants_extras {
                            *enabled_full_used += 1;
                            if let Ok(enabled) = task.Enabled() {
                                task_info.insert("Enabled".to_string(), json!(enabled.as_bool()));
                            }
                            for (key, time) in [
                                ("LastRunTime", task.LastRunTime()),
                                ("NextRunTime", task.NextRunTime()),
                            ] {
                                if let Some(time) = time.ok().and_then(crate::readings::ole_date) {
                                    task_info.insert(key.to_string(), json!(time));
                                }
                            }
                            if let Ok(result) = task.LastTaskResult() {
                                task_info.insert(
                                    "LastTaskResult".to_string(),
                                    json!(format!("0x{result:08X}")),
                                );
                            }
                        }

                        if task_info.contains_key("TaskName") {
                            tasks.push(Value::Object(task_info));
                        } else {
                            *complete = false;
                        }
                    } else {
                        *complete = false;
                    }
                }
            }

            // Enumerate subfolders
            let listed = folder
                .GetFolders(0)
                .and_then(|folders| folders.Count().map(|count| (folders, count)));
            if listed.is_err() {
                *complete = false;
            }
            if let Ok((folders, count)) = listed {
                for i in 1..=count {
                    let idx = VARIANT::from(i);
                    if let Ok(subfolder) = folders.get_Item(&idx) {
                        Self::enumerate_folder(
                            &subfolder,
                            tasks,
                            depth + 1,
                            budget,
                            enabled_full_used,
                            complete,
                        );
                    } else {
                        *complete = false;
                    }
                }
            }
        }
    }

    pub fn get_windows_update_history(&self) -> Result<Value> {
        const HOTFIX_QUERY: &str = "SELECT HotFixID, Description, InstalledOn, InstalledBy, \
                                    Caption FROM Win32_QuickFixEngineering";
        let wmi_con = WmiConnection::new()?;
        let mut update_info = json!({});

        // Get installed hotfixes via WMI (native, no PowerShell). A failed
        // query fails the task instead of leaving the installed updates out.
        let hotfixes = wfdiag_native_issues::issue_detector::installed_update_rows(
            wmi_con.query(HOTFIX_QUERY),
        )?;
        update_info["summary"] = Self::windows_update_hotfix_summary(&hotfixes);
        update_info["installed_updates"] = json!(hotfixes);
        // Also provide as hotfix_details for frontend compatibility
        update_info["hotfix_details"] = json!(hotfixes);

        // Try to get update history from Windows Update namespace
        if let Ok(wmi_update) =
            WmiConnection::with_namespace(r"root\CCM\SoftwareUpdates\UpdatesStore")
            && let Ok(updates) = wmi_update.query("SELECT * FROM CCM_UpdateStatus")
        {
            let update_history: Vec<Value> = updates
                .into_iter()
                .map(|r| {
                    let obj: serde_json::Map<String, Value> = r.into_iter().collect();
                    Value::Object(obj)
                })
                .collect();
            if !update_history.is_empty() {
                update_info["update_history"] = json!(update_history);
            }
        }

        Ok(update_info)
    }

    /// The opt-in connectivity test: two ICMP echoes to the IPv4 default
    /// gateway, TCP 443 to two public resolvers, and one DNS lookup of the
    /// host Windows' own connectivity check uses. Every target is a constant
    /// in `crate::network_path`; the verdict is decided there.
    pub fn get_network_path(&self, permitted: crate::network_path::ProbePermit) -> Result<Value> {
        use crate::network_path::{
            DNS_PROBE_HOST, DNS_TIMEOUT, GATEWAY_PING_ATTEMPTS, GATEWAY_PING_TIMEOUT, ProbeOutcome,
            Probes, TCP_CONNECT_TIMEOUT, TCP_PROBE_TARGETS, assess,
        };
        use std::net::{SocketAddr, TcpStream, ToSocketAddrs};

        let wmi_con = WmiConnection::new()?;
        let rows = wmi_con.query(
            "SELECT DefaultIPGateway, SettingID FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled=TRUE",
        )?;
        let (gateway_v4, saw_v6, interface) = crate::network_path::observed_gateway(&rows);
        let gateway_ping = match gateway_v4
            .as_deref()
            .and_then(|gateway| gateway.parse::<std::net::Ipv4Addr>().ok())
        {
            Some(address) => ProbeOutcome::from_result(Self::icmp_echo_any(
                address,
                GATEWAY_PING_ATTEMPTS,
                GATEWAY_PING_TIMEOUT,
                &*permitted,
            )),
            None => ProbeOutcome::Skipped,
        };
        let tcp: Vec<(String, ProbeOutcome)> = TCP_PROBE_TARGETS
            .iter()
            .map(|(host, port)| {
                if !permitted() {
                    return ((*host).to_string(), ProbeOutcome::Skipped);
                }
                let outcome =
                    host.parse::<std::net::IpAddr>()
                        .map_or(ProbeOutcome::Skipped, |ip| {
                            ProbeOutcome::from_result(
                                TcpStream::connect_timeout(
                                    &SocketAddr::new(ip, *port),
                                    TCP_CONNECT_TIMEOUT,
                                )
                                .is_ok(),
                            )
                        });
                ((*host).to_string(), outcome)
            })
            .collect();
        if !permitted() {
            anyhow::bail!("Connection check stopped.");
        }
        let dns = {
            // `getaddrinfo` has no timeout of its own; bound it with a thread.
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                if !permitted() {
                    return;
                }
                let resolved = (DNS_PROBE_HOST, 443).to_socket_addrs().is_ok();
                let _ = sender.send(resolved);
            });
            match receiver.recv_timeout(DNS_TIMEOUT) {
                Ok(resolved) => ProbeOutcome::from_result(resolved),
                Err(_) => ProbeOutcome::Failed,
            }
        };
        let report = assess(Probes {
            ipv6_only: gateway_v4.is_none() && saw_v6,
            gateway: gateway_v4,
            gateway_ping,
            tcp,
            dns,
        });
        let mut result = serde_json::to_value(report)
            .map_err(|error| anyhow::anyhow!("network path report did not serialise: {error}"))?;
        if let Some(key) = interface {
            result["InterfaceRef"] = json!(key);
        }
        Ok(result)
    }

    /// One or more ICMP echoes to an IPv4 address; true when any answers.
    fn icmp_echo_any(
        address: std::net::Ipv4Addr,
        attempts: u32,
        timeout: std::time::Duration,
        permitted: &dyn Fn() -> bool,
    ) -> bool {
        use windows::Win32::NetworkManagement::IpHelper::{
            ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
        };

        const PAYLOAD: &[u8] = b"wfdiag";
        // SAFETY: plain handle creation with no arguments.
        let Ok(handle) = (unsafe { IcmpCreateFile() }) else {
            return false;
        };
        let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(1_000);
        let destination = u32::from_ne_bytes(address.octets());
        let reply_len = std::mem::size_of::<ICMP_ECHO_REPLY>() + PAYLOAD.len() + 8;
        let mut reply = vec![0_u8; reply_len];
        let mut answered = false;
        for _ in 0..attempts.max(1) {
            if !permitted() {
                break;
            }
            // SAFETY: the request buffer outlives the call and the reply buffer
            // is at least `sizeof(ICMP_ECHO_REPLY) + payload + 8`, as documented.
            let replies = unsafe {
                IcmpSendEcho(
                    handle,
                    destination,
                    PAYLOAD.as_ptr().cast(),
                    u16::try_from(PAYLOAD.len()).unwrap_or(u16::MAX),
                    None,
                    reply.as_mut_ptr().cast(),
                    u32::try_from(reply_len).unwrap_or(u32::MAX),
                    timeout_ms,
                )
            };
            if replies > 0 {
                // `ICMP_ECHO_REPLY.Status` is the second u32; 0 = IP_SUCCESS.
                let status = u32::from_ne_bytes([reply[4], reply[5], reply[6], reply[7]]);
                if status == 0 {
                    answered = true;
                    break;
                }
            }
        }
        // SAFETY: closing the handle this function created.
        let _ = unsafe { IcmpCloseHandle(handle) };
        answered
    }

    /// Microsoft Defender's own health row (`MSFT_MpComputerStatus`): running
    /// mode, real-time protection, signature and scan ages. A missing
    /// namespace (Defender removed, Server SKU) is an error, so the rules
    /// read Unknown rather than "off".
    pub fn get_defender_health(&self) -> Result<Value> {
        const NAMESPACE: &str = r"root\Microsoft\Windows\Defender";
        const QUERY: &str = "SELECT AMRunningMode, AMServiceEnabled, AntivirusEnabled, \
                             AntispywareEnabled, RealTimeProtectionEnabled, \
                             AntivirusSignatureAge, AntispywareSignatureAge, \
                             AntivirusSignatureLastUpdated, QuickScanAge, FullScanAge, \
                             IsTamperProtected, NISEnabled, IsVirtualMachine, \
                             AMEngineVersion, AMProductVersion \
                             FROM MSFT_MpComputerStatus";
        let wmi_con = WmiConnection::with_namespace(NAMESPACE)
            .map_err(|error| anyhow::anyhow!("Defender WMI namespace unavailable: {error}"))?;
        let rows = wmi_con.query(QUERY)?;
        let row = rows
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("MSFT_MpComputerStatus returned no rows"))?;
        let defender: serde_json::Map<String, Value> = row.into_iter().collect();
        Ok(json!({
            "defender": defender,
            "data_source": "root\\Microsoft\\Windows\\Defender MSFT_MpComputerStatus",
        }))
    }

    /// Windows records installation outcomes in System and supplementary
    /// diagnostics in Operational. Query both without starting a live search.
    pub fn get_windows_update_events(&self) -> Result<Value> {
        use crate::update_events::{UpdateEvents, WINDOW_DAYS};
        const PROVIDER: &str = "Provider[@Name='Microsoft-Windows-WindowsUpdateClient']";
        let mut events = UpdateEvents::default();
        for channel in [
            "System",
            "Microsoft-Windows-WindowsUpdateClient/Operational",
        ] {
            for (filter, limit) in [
                (
                    "(Level=1 or Level=2 or EventID=20 or EventID=25 or EventID=31 or EventID=34)",
                    100usize,
                ),
                ("(EventID=19)", 512usize),
            ] {
                let batch = Self::query_channel_events(
                    channel,
                    &[PROVIDER.into(), filter.into()],
                    WINDOW_DAYS,
                    limit + 1,
                );
                match batch {
                    Ok(batch) => events.add(channel, batch.records, batch.incomplete, limit),
                    Err(_) => events.missing(channel),
                }
            }
        }
        events.report().ok_or_else(|| {
            anyhow::anyhow!("Windows Update history could not be read from either event log.")
        })
    }

    fn windows_update_hotfix_summary(hotfixes: &[Value]) -> Value {
        let latest = hotfixes
            .iter()
            .filter_map(|hotfix| {
                let key = hotfix
                    .get("InstalledOn")
                    .and_then(Value::as_str)
                    .and_then(Self::parse_hotfix_date_key)?;
                Some((key, hotfix.clone()))
            })
            .max_by_key(|(key, _)| *key)
            .map(|(_, hotfix)| hotfix);

        json!({
            "installed_update_count": hotfixes.len(),
            "data_source": "Win32_QuickFixEngineering installed hotfix records",
            "latest_installed_update": latest,
        })
    }

    fn parse_hotfix_date_key(value: &str) -> Option<u32> {
        let mut parts = value.split('/');
        let month = parts.next()?.parse::<u32>().ok()?;
        let day = parts.next()?.parse::<u32>().ok()?;
        let year = parts.next()?.parse::<u32>().ok()?;
        (parts.next().is_none()
            && (1970..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=31).contains(&day))
        .then_some(year * 10_000 + month * 100 + day)
    }

    pub fn get_driver_verifier(&self) -> Result<Value> {
        // Run verifier command to get current settings
        let output = Self::execute_secure_command("verifier", &["/querysettings"])?;

        if !output.status.success() {
            anyhow::bail!(
                "Driver Verifier settings could not be read. Administrator privileges may be required. {}",
                wfdiag_native_core::security::failure_text(&output)
            );
        }
        crate::readings::driver_verifier(&wfdiag_native_core::security::decode_windows_output(
            &output.stdout,
        ))
        .ok_or_else(|| anyhow::anyhow!("Driver Verifier returned no settings"))
    }

    /// Secure command execution with validation
    fn execute_secure_command(program: &str, args: &[&str]) -> Result<std::process::Output> {
        let executor = wfdiag_native_core::security::SecureCommandExecutor::new();
        executor
            .execute_command(program, args)
            .map_err(|e| anyhow::anyhow!("Security validation failed: {e}"))
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::{NativeDiagnostics, count_pending_file_operations, pending_reboot_output};

    #[test]
    fn redirected_folders_do_not_count_toward_the_system_volume() {
        use std::path::Path;
        let on_system =
            |folder: &str| NativeDiagnostics::on_report_drive(Path::new(folder), Path::new(r"C:\"));
        assert!(on_system(r"c:\Users\Test\Downloads"));
        assert!(!on_system(r"D:\Downloads"));
        assert!(!on_system(r"\\host\share\Downloads"));
    }

    #[test]
    fn hosts_parser_expands_aliases_and_ignores_inline_comments() {
        let entries = NativeDiagnostics::parse_hosts_file(
            "127.0.0.1 localhost microsoft.com # local aliases\n10.0.0.5 nas.local\n",
        );
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0]["hostname"], "localhost");
        assert_eq!(entries[1]["hostname"], "microsoft.com");
        assert_eq!(entries[2]["hostname"], "nas.local");
    }

    #[test]
    fn pending_file_operations_count_nonempty_sources_without_emitting_paths() {
        let entries = vec![
            r"\??\C:\Program Files\Google\Chrome\Application\old_chrome.exe".to_string(),
            String::new(),
            r"\??\C:\Program Files (x86)\Microsoft\Edge\old_msedge.exe".to_string(),
            String::new(),
        ];
        assert_eq!(count_pending_file_operations(&entries), 2);
        assert_eq!(
            count_pending_file_operations(&[String::new(), String::new()]),
            0
        );

        let output = pending_reboot_output(false, false, 2);
        assert_eq!(output["restart_required"], false);
        assert_eq!(output["deferred_file_operations"]["operation_count"], 2);
        let encoded = output.to_string();
        assert!(!encoded.contains("old_chrome"));
        assert!(!encoded.contains("Program Files"));
        assert!(encoded.contains("does not establish that you must restart now"));
    }

    #[test]
    fn restart_output_names_each_authoritative_marker() {
        let output = pending_reboot_output(true, true, 0);
        assert_eq!(output["pending"], true);
        assert_eq!(output["restart_required"], true);
        assert_eq!(
            output["reasons"],
            serde_json::json!(["component_based_servicing", "windows_update"])
        );
        assert!(
            output["summary"]
                .as_str()
                .is_some_and(|summary| summary.contains("Windows Update")
                    && summary.contains("Windows component servicing"))
        );
    }
}
