//! Worker-side extraction of bounded, display-ready evidence. Driver release
//! dates are not installation dates. Only an observed version change between
//! scans belongs on the local change timeline.
use super::Symptom;
use super::TimelineSource;
use crate::evidence::windows_update::{decode_hresult, format_code, parse_error_code};
use crate::issue_detector::{DefenderAge, DiskSpace, definition_age, json_u64};
use crate::{DetectCtx, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceDetail {
    pub symptom: Symptom,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineItem {
    #[serde(default)]
    pub source: TimelineSource,
    pub at: Timestamp,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    #[serde(default)]
    pub source: String,
    pub key: String,
    pub value: String,
}

/// These text fields may contain device, application and driver names.
/// Only the local UI and an explicitly private report may display them.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Insights {
    /// Local display readings. Never export this structure. The reviewed
    /// AI question can present selected numbers without local identifiers.
    #[serde(
        default,
        skip_serializing_if = "super::readings::Measurements::is_empty"
    )]
    pub measurements: super::readings::Measurements,
    /// Bounded flags only, including for a deep check without `CheckHealth`.
    #[serde(default)]
    pub image_health: crate::windows_image::ImageHealth,
    #[serde(default)]
    pub focus: super::FocusEvidence,
    #[serde(default)]
    pub boots: Vec<(Timestamp, u64)>,
    #[serde(default)]
    pub storage: Option<super::StorageReading>,
    #[serde(default)]
    pub battery: Option<super::BatteryReading>,
    pub details: Vec<EvidenceDetail>,
    #[serde(default)]
    pub last_wake: Option<Timestamp>,
    /// Successful, structured System and Application error log collection.
    #[serde(default)]
    pub error_log_checked: bool,
    /// The oldest second with complete coverage when an error page, the
    /// display recoveries or the crash reports reached their newest-first limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_log_floor: Option<Timestamp>,
    /// Local-only structured failures. Older cases have no reliable app identity.
    #[serde(default)]
    pub applications: Vec<super::applications::Failure>,
    pub events: Vec<TimelineItem>,
    pub observations: Vec<Observation>,
    /// Only canonical, numerically parsed codes, never event data or messages.
    pub codes: Vec<String>,
}

fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(96)
        .collect::<String>()
        .trim()
        .to_owned()
}

pub(super) fn string(value: &Value) -> Option<String> {
    value.as_str().map(clean).filter(|s| !s.is_empty())
}

pub(super) fn time(value: &Value) -> Option<Timestamp> {
    let t = if let Some(n) = value.as_i64() {
        Timestamp::from_secs(n)
    } else {
        let date = value.as_str()?.trim();
        if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) {
            Timestamp::from_iso_string(&format!(
                "{}-{}-{}T00:00:00Z",
                &date[..4],
                &date[4..6],
                &date[6..]
            ))
            .ok()?
        } else {
            Timestamp::from_iso_string(date).ok()?
        }
    };
    (t.secs > 0 && t.secs < 253_402_300_800).then_some(t)
}

fn entries(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

impl Insights {
    /// Built on the issue worker alongside the verdicts, sharing the JSON cache.
    #[must_use]
    pub fn collect(ctx: &DetectCtx<'_>) -> Self {
        let mut out = Self {
            measurements: super::readings::Measurements::collect(ctx),
            image_health: crate::windows_image::ImageHealth::read(ctx),
            focus: super::FocusEvidence::collect(ctx),
            ..Self::default()
        };
        if out.image_health.attempted() {
            out.detail(
                Symptom::Update,
                "Windows image health",
                out.image_health.description(),
            );
        }
        if let Some(rows) = ctx.cached_task_json("logical_disk") {
            for disk in entries(&rows).iter().take(16) {
                if let Some(space) = DiskSpace::read(disk) {
                    let available = super::readings::bytes_text(space.free);
                    let drive = space.name;
                    out.observe(
                        "logical_disk",
                        format!("Free space on {}", clean(drive)),
                        available.clone(),
                    );
                    out.detail(
                        Symptom::Space,
                        &format!("{} · {available} free", clean(drive)),
                        format!("Available space is {} of capacity.", space.percentage()),
                    );
                }
            }
        }
        if let Some(perf) = ctx.cached_task_json("performance") {
            for (name, value) in [
                ("CPU", &perf["cpu_performance"]["LoadPercentage"]),
                ("Memory", &perf["memory_performance"]["UsedPercent"]),
            ] {
                if let Some(p) = crate::issue_detector::usage_percent(value) {
                    out.detail(Symptom::Slow,&format!("{name} · {p}% in use"),"One sample cannot establish a persistent slowdown. Use Live Monitor to record the problem.".into());
                }
            }
        }
        out.sleep_history(ctx);
        out.connectivity(ctx);
        out.protection(ctx);
        out.storage_consumers(ctx);
        out.startup(ctx);
        out.battery(ctx);
        out.update(ctx);
        out.devices(ctx);
        out.crashes(ctx);
        out.critical_events(ctx);
        out.software(ctx);
        out.applications
            .retain(|e| e.at.secs <= ctx.now.secs.saturating_add(300));
        // A date-only install is stored as UTC midnight of the local date,
        // which is up to 14 hours ahead of UTC (UTC+14).
        out.events.retain(|e| {
            let skew = if e.source == TimelineSource::InstallDate {
                14 * 3600
            } else {
                300
            };
            e.at.secs <= ctx.now.secs.saturating_add(skew)
        });
        out.events.sort_by(|a, b| {
            b.at.cmp(&a.at)
                .then(a.title.cmp(&b.title))
                .then(a.detail.cmp(&b.detail))
        });
        out.events.dedup();
        // Each source is independently bounded. Keep its events until the
        // incident window is applied, including older rows past the UI cap.
        out.events.truncate(384);
        out.details.truncate(48);
        out.codes.sort();
        out.codes.dedup();
        out.codes.truncate(12);
        out
    }

    fn detail(&mut self, symptom: Symptom, title: &str, detail: String) {
        self.details.push(EvidenceDetail {
            symptom,
            title: title.to_owned(),
            detail,
        });
    }

    pub(super) fn event(
        &mut self,
        source: TimelineSource,
        at: Timestamp,
        title: &str,
        detail: String,
    ) {
        self.events.push(TimelineItem {
            source,
            at,
            title: title.to_owned(),
            detail,
        });
    }

    fn observe(&mut self, source: &str, key: String, value: String) {
        self.observations.push(Observation {
            source: source.into(),
            key,
            value,
        });
    }

    fn connectivity(&mut self, ctx: &DetectCtx<'_>) {
        let adapters = ctx.cached_task_json("network_adapter");
        let rows = adapters.as_deref().and_then(Value::as_array);
        if let Some(rows) = rows {
            let field_count = |key: &str| {
                rows.iter()
                    .filter(|row| crate::issue_detector::has_address(row, key) == Some(true))
                    .count()
            };
            self.detail(
                Symptom::Internet,
                "Adapter configuration",
                format!(
                    "{} IP-enabled adapters · {} with a gateway · {} with DNS servers.",
                    rows.len(),
                    field_count("DefaultIPGateway"),
                    field_count("DNSServerSearchOrder")
                ),
            );
        }
        // A one-time post-restart check may have only the live result.
        if let Some(test) = ctx.cached_task_json("network_path") {
            let outcome = |key: &str| match test["probes"][key].as_str() {
                Some("ok") => "responded",
                Some("failed") => "failed",
                _ => "unverified",
            };
            let verdict =
                string(&test["verdict_label"]).unwrap_or_else(|| "Live connectivity".into());
            let probes = entries(&test["probes"]["tcp"]).iter().filter_map(|pair| {
                match pair.get(1)?.as_str()? {
                    "ok" => Some(true),
                    "failed" => Some(false),
                    _ => None,
                }
            });
            let attempted = probes.clone().count();
            let internet = if attempted == 0 {
                "Internet targets unverified".to_string()
            } else {
                let reached = probes.filter(|ok| *ok).count();
                format!("{reached} of {attempted} internet targets answered")
            };
            self.detail(
                Symptom::Internet,
                &verdict,
                format!(
                    "Router {} · DNS {} · {internet}. Some networks filter these probes.",
                    outcome("gateway_ping"),
                    outcome("dns")
                ),
            );
        } else if rows.is_some() || ctx.results.get_task_result("network_path").is_some() {
            self.detail(Symptom::Internet,"Live connectivity unverified","Adapter settings alone cannot prove internet access. Check the connectivity preference in Settings and any failed results.".into());
        }
    }

    fn protection(&mut self, ctx: &DetectCtx<'_>) {
        if let Some(value) = ctx.cached_task_json("defender_health") {
            let defender = &value["defender"];
            let mode = string(&defender["AMRunningMode"]).unwrap_or_else(|| "Mode unknown".into());
            let realtime = match defender["RealTimeProtectionEnabled"].as_bool() {
                Some(true) => "on",
                Some(false) => "off",
                None => "unknown",
            };
            let age = match definition_age(defender) {
                Some(DefenderAge::Days(1)) => "1 day".into(),
                Some(DefenderAge::Days(n)) => format!("{n} days"),
                Some(DefenderAge::Unrecorded) => "unavailable (no update recorded)".into(),
                None => "unknown".into(),
            };
            self.detail(Symptom::Security,"Microsoft Defender",format!("{mode} · real-time protection {realtime} · definition age {age}. Check for another active antivirus if Defender is passive."));
        }
        if let Some(value) = ctx.cached_task_json("defender_status")
            && let Some(rows) = value.as_array()
        {
            self.detail(Symptom::Security,"Security Center",format!("{} antivirus products registered. Registration alone does not confirm that protection is running.",rows.len()));
        }
    }

    fn storage_consumers(&mut self, ctx: &DetectCtx<'_>) {
        let Some(usage) = ctx.cached_task_json("disk_usage") else {
            return;
        };
        self.storage = super::StorageReading::parse(&usage);
        if let Some(reading) = &mut self.storage {
            reading.identify(&self.measurements);
        }
        let mut complete = entries(&usage["consumers"])
            .iter()
            .filter(|item| {
                !["missing", "truncated", "access_denied"]
                    .iter()
                    .any(|key| item[key] == true)
            })
            .filter_map(|item| Some((json_u64(&item["bytes"])?, string(&item["label"])?)))
            .collect::<Vec<_>>();
        complete.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
        for (bytes, label) in complete.into_iter().filter(|(n, _)| *n > 0).take(3) {
            self.detail(
                Symptom::Space,
                &label,
                format!(
                    "{} measured. Review the contents before deleting anything.",
                    crate::evidence::size::format_bytes(bytes)
                ),
            );
        }
        if usage["budget_exhausted"] == true {
            self.detail(
                Symptom::Space,
                "Partial breakdown",
                "The size check reached its time limit. Some folders were not measured.".into(),
            );
        }
    }

    fn startup(&mut self, ctx: &DetectCtx<'_>) {
        if let Some(rows) = ctx.cached_task_json("startup_command")
            && let Some(list) = rows.as_array()
        {
            let active = || {
                list.iter()
                    .filter(|row| crate::issue_detector::starts_at_sign_in(row))
            };
            let mut names: Vec<_> = active().filter_map(|r| string(&r["Name"])).collect();
            names.sort();
            names.dedup();
            self.observe(
                "startup_command",
                "Startup entries".into(),
                active().count().to_string(),
            );
            self.detail(
                Symptom::Startup,
                &format!("{} startup entries", active().count()),
                if names.is_empty() {
                    "No named startup entries returned.".to_owned()
                } else {
                    format!(
                        "Examples include {}. Use the measured delays below when available.",
                        names.into_iter().take(5).collect::<Vec<_>>().join(", ")
                    )
                },
            );
        }
        let Some(data) = ctx.cached_task_json("boot_performance") else {
            if ctx.cached_task_json("startup_command").is_some() {
                self.detail(Symptom::Startup,"Boot timing unavailable","Startup entries alone cannot measure delay. Run Startup Impact as administrator to read the Windows performance log when available.".into());
            }
            return;
        };
        let mut boots: Vec<_> = entries(&data["boots"])
            .iter()
            .filter_map(|v| {
                Some((
                    time(&v["time"])?,
                    json_u64(&v["boot_ms"]).filter(|n| *n > 0)?,
                ))
            })
            .collect();
        boots.retain(|(time, _)| *time <= ctx.now);
        boots.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        boots.dedup_by_key(|(at, _)| *at);
        self.boots.extend(boots.iter().take(12).copied());
        if let Some((at, ms)) = boots.first() {
            let comparison = boots.get(1).map_or_else(
                || "No earlier boot to compare.".to_string(),
                |(_, old)| format!("Previous boot took {} s.", old / 1000),
            );
            self.detail(
                Symptom::Startup,
                &format!("Last boot · {} s", ms / 1000),
                format!("{} UTC. {comparison}", at.format("%Y-%m-%d %H:%M")),
            );
            self.observe(
                "boot_performance",
                "Last boot duration".into(),
                format!("{} s", ms / 1000),
            );
        } else {
            self.detail(Symptom::Startup,"No measured boot duration","Windows did not report a recent boot duration. Startup entries alone cannot identify a delay.".into());
        }
        if data["incomplete"] == true {
            self.detail(
                Symptom::Startup,
                "Some boot records are missing",
                "Windows could not return every startup record. Other boots or delays may exist."
                    .into(),
            );
        }
        let mut by_name = BTreeMap::<String, (u64, u64)>::new();
        for v in entries(&data["delays"]) {
            if let (Some(name), Some(ms)) = (
                string(&v["name"]),
                json_u64(&v["delay_ms"]).filter(|ms| *ms > 0),
            ) {
                let entry = by_name.entry(name).or_default();
                entry.0 = entry.0.max(ms);
                entry.1 += 1;
            }
        }
        let mut top: Vec<_> = by_name.into_iter().collect();
        top.sort_by_key(|(_, stats)| std::cmp::Reverse(stats.0));
        for (name, (ms, count)) in top.into_iter().take(4) {
            self.detail(Symptom::Startup,&name,format!("Windows reported {count} delayed starts in 30 days. Largest additional delay was {ms} ms."));
        }
    }

    fn sleep_history(&mut self, ctx: &DetectCtx<'_>) {
        let Some(history) = ctx.cached_task_json("sleep_history") else {
            if ctx.results.get_task_result("sleep_history").is_some() {
                self.detail(Symptom::Sleep,"Sleep history unavailable","Windows could not read the power events. Check the collection result and try again.".into());
            }
            return;
        };
        let observed = |field: &Value| time(field).filter(|at| *at <= ctx.now);
        let pair = &history["pair"];
        let latest = observed(&pair["wake_at"]);
        let boundary = observed(&history["last_boundary"]);
        let last_entry = observed(&history["last_entry"]);
        let last_resume = observed(&history["last_resume"]);
        let risk = if history["incomplete"] == false {
            ""
        } else {
            " Some power records were unavailable. The history may be incomplete."
        };
        let boundary_note = if boundary.is_some() && boundary > latest {
            " Windows also recorded a newer startup or shutdown. This is separate from a wake."
        } else if last_entry > latest && last_entry > last_resume {
            " A later sleep entry has no matching return."
        } else if last_resume
            .is_some_and(|r| latest.is_none_or(|t| r.secs > t.secs.saturating_add(300)))
        {
            " A later resume has no confirmed sleep interval."
        } else {
            ""
        };
        let confirmed = observed(&pair["sleep_at"])
            .zip(latest)
            .filter(|(s, w)| w > s && !boundary.is_some_and(|b| b >= *s && b <= *w));
        if let Some((start, end)) = confirmed {
            let elapsed = end.secs - start.secs;
            let state = match pair["kind"].as_str() {
                Some("standby") => "Modern Standby",
                Some("sleep") => "Sleep",
                _ => "Low-power state",
            };
            let duration = format!(
                "{} h {} min {} s",
                elapsed / 3600,
                elapsed / 60 % 60,
                elapsed % 60
            );
            let source = string(&pair["wake_source"]).map_or_else(
                || "Unknown. Windows did not identify a wake source.".to_string(),
                |s| format!("Windows reported {s}."),
            );
            self.detail(
                Symptom::Sleep,
                "Last confirmed interval",
                format!(
                    "{state} · {} to {} UTC · {duration}.{boundary_note}{risk}",
                    start.format("%Y-%m-%d %H:%M:%S"),
                    end.format("%Y-%m-%d %H:%M:%S")
                ),
            );
            self.detail(Symptom::Sleep, "Reported wake source", source.clone());
            self.event(
                TimelineSource::Power,
                start,
                "Entered low power",
                state.into(),
            );
            self.event(
                TimelineSource::Power,
                end,
                "Windows resumed",
                format!("{duration} elapsed. {source}"),
            );
            self.last_wake = Some(end);
        } else {
            self.detail(Symptom::Sleep,"No confirmed sleep and wake pair",format!(
                "There is no complete interval in the checked seven days. The wake source is unknown.{boundary_note}{risk}"));
        }
    }

    fn current_power(&mut self, ctx: &DetectCtx<'_>) {
        if let Some(status) = ctx.cached_task_json("power_status")
            && let Some(rows) = status.as_array()
        {
            if rows.is_empty() {
                self.detail(
                    Symptom::Battery,
                    "No battery reported",
                    "Windows did not return a battery for this PC.".into(),
                );
            }
            for (index, b) in rows.iter().take(4).enumerate() {
                let state = match json_u64(&b["BatteryStatus"]) {
                    Some(1) => "Discharging",
                    Some(2) => "External power",
                    Some(3) => "Fully charged",
                    Some(4) => "Low",
                    Some(5) => "Critical",
                    Some(6..=9) => "Charging",
                    _ => "Power state not reported",
                };
                let level = json_u64(&b["EstimatedChargeRemaining"])
                    .filter(|v| *v <= 100)
                    .map_or_else(|| "charge unknown".into(), |n| format!("{n}% charged"));
                let remaining = json_u64(&b["EstimatedRunTime"])
                    .filter(|v| {
                        (1..71_582_788).contains(v) && json_u64(&b["BatteryStatus"]) == Some(1)
                    })
                    .map_or_else(String::new, |n| format!(" · about {n} min remaining"));
                self.detail(
                    Symptom::Battery,
                    &format!("Battery {} · {level}", index + 1),
                    format!("{state}{remaining}. The estimate changes with workload."),
                );
            }
        }
    }

    fn battery(&mut self, ctx: &DetectCtx<'_>) {
        self.current_power(ctx);
        let Some(value) = ctx.cached_task_json("battery_report") else {
            if ctx
                .cached_task_json("power_status")
                .is_some_and(|v| !entries(&v).is_empty())
            {
                self.detail(Symptom::Battery,"Long-term capacity unavailable","For a capacity comparison, run Battery Report as administrator. Current charge alone cannot measure battery wear.".into());
            }
            return;
        };
        let summary = &value["battery_summary"];
        let Some(health) = crate::issue_detector::battery_capacity_percent(summary) else {
            if !crate::issue_detector::no_battery(ctx, summary) {
                self.detail(
                    Symptom::Battery,
                    "Long-term capacity unavailable",
                    "The report did not provide a usable capacity measurement. Current charge alone cannot measure battery wear.".into(),
                );
            }
            return;
        };
        self.observe(
            "battery_report",
            "Full charge vs design".into(),
            format!("{health:.0}%"),
        );
        let history = entries(&summary["battery_capacity_history"]);
        let design_mwh = super::facts::battery_design(summary);
        if let Ok(percent) = format!("{health:.0}").parse::<u8>() {
            self.battery = Some(super::BatteryReading {
                percent,
                design_mwh,
                identity: super::facts::battery_identity(summary),
            });
        }
        let text = history
            .last()
            .and_then(|row| {
                Some(format!(
                    "A full charge holds {} of the original {}.",
                    string(&row["full_charge_capacity"])?,
                    string(&row["design_capacity"])?
                ))
            })
            .unwrap_or_else(|| {
                "This measures capacity over time, separate from the charge level now.".into()
            });
        self.detail(
            Symptom::Battery,
            &format!("{health:.0}% of original capacity"),
            text,
        );
        if history.len() >= 2 {
            let points = history
                .iter()
                .filter_map(|row| {
                    Some(format!(
                        "{} · {}",
                        string(&row["period"])?,
                        string(&row["full_charge_capacity"])?
                    ))
                })
                .rev()
                .take(4)
                .collect::<Vec<_>>();
            if points.len() > 1 {
                self.detail(
                    Symptom::Battery,
                    "Full charge history · most recent first",
                    points.join("\n"),
                );
            }
        }
        if let Some(cycles) = entries(&summary["batteries"])
            .iter()
            .find(|row| {
                string(&row["property"]).is_some_and(|key| key.to_lowercase().contains("cycle"))
            })
            .and_then(|row| json_u64(&row["value"]))
        {
            self.detail(Symptom::Battery,"Reported cycle count",format!("{cycles} charge cycles. Compare with the battery maker’s guidance for your model."));
        }
    }

    fn update(&mut self, ctx: &DetectCtx<'_>) {
        if let Some(update) = ctx.cached_task_json("windows_update")
            && let Some(count) = update["installed_updates"].as_array().map(Vec::len)
        {
            self.detail(
                Symptom::Update,
                "Update history",
                format!(
                    "{count} installed hotfix records. Check Windows Update for live availability."
                ),
            );
        }
        if let Some(reboot) = crate::issue_detector::detect_pending_reboot(ctx) {
            self.detail(Symptom::Update, "Restart needed", reboot.description);
        }
        if let Some(drives) = ctx.cached_task_json("logical_disk") {
            for disk in entries(&drives).iter().take(3) {
                if let Some(space) = DiskSpace::read(disk) {
                    self.detail(
                        Symptom::Update,
                        &format!("Free space on {}", clean(space.name)),
                        format!(
                            "{} available for staging and other work. Space needs vary by update.",
                            super::readings::bytes_text(space.free)
                        ),
                    );
                }
            }
        }
        let Some(events) = ctx.cached_task_json("windows_update_events") else {
            return;
        };
        if events["incomplete"] == true {
            self.detail(Symptom::Update,"Partial update history","One log was unavailable or reached its limit. Verify the result in Windows Update before considering a repair.".into());
        } else if let (Some(failures), Some(successes)) = (
            events["failures"].as_array(),
            events["successes"].as_array(),
        ) {
            let failed = failures
                .iter()
                .filter(|row| !crate::evidence::windows_update::postponed(row))
                .count();
            self.detail(Symptom::Update,"Installation events",format!("{} successful · {failed} failed in the last 30 days. A later installation of the same update resolves the earlier failure.",successes.len()));
        }
        for row in entries(&events["successes"]).iter().take(24) {
            if let Some(at) = time(&row["time_secs"]) {
                self.event(
                    TimelineSource::Update,
                    at,
                    "Update installed",
                    string(&row["update_title"])
                        .unwrap_or_else(|| "Windows Update reported success".into()),
                );
            }
        }
        self.update_failures(&events);
    }

    /// One timeline row per failure, and one guide line per update that has
    /// no matching later success.
    fn update_failures(&mut self, events: &Value) {
        let mut by_update = BTreeMap::<String, (u32, i64, String, String)>::new();
        for row in entries(&events["failures"]).iter().take(100) {
            let Some(at) = time(&row["time_secs"]) else {
                continue;
            };
            let title =
                string(&row["update_title"]).unwrap_or_else(|| "Unidentified update".into());
            let code = row["error_code"].as_str().and_then(parse_error_code);
            let status = code.map_or_else(|| "Code unavailable".into(), format_code);
            if crate::evidence::windows_update::postponed(row) {
                self.event(
                    TimelineSource::Update,
                    at,
                    "App update postponed",
                    format!("{title} · the app was open, so Windows retries later"),
                );
                continue;
            }
            let installed = crate::issue_detector::update_recovered(events, row);
            // Only a per-update match proves this update installed later. An
            // older scan's aggregate count, or a failure that names no update
            // (a failed check), says only that some later update succeeded.
            let same_update = events.get("successes").is_some()
                && (string(&row["update_guid"]).is_some()
                    || string(&row["update_title"]).is_some());
            self.event(
                TimelineSource::Update,
                at,
                match (installed, same_update) {
                    (true, true) => "Update failed, later installed",
                    (true, false) => "Update failed, a later update succeeded",
                    (false, _) => "Update failed",
                },
                format!("{title} · {status}"),
            );
            if installed {
                continue;
            }
            if code.is_some() {
                self.codes.push(status.clone());
            }
            let key = string(&row["update_guid"])
                .map_or_else(|| title.clone(), |id| id.to_ascii_lowercase());
            let entry = by_update.entry(key).or_default();
            entry.0 += 1;
            if entry.1 <= at.secs {
                let reason = code.map_or("Check the update history for the complete error.", |n| {
                    decode_hresult(n).plain
                });
                entry.1 = at.secs;
                entry.2 = title;
                entry.3 = format!("{status} · {reason}");
            }
        }
        let mut pending: Vec<_> = by_update.into_values().collect();
        pending.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        for (count, _, title, reason) in pending.into_iter().take(5) {
            self.detail(Symptom::Update,&title,format!("{reason} {count} failure events without a matching later success. Recheck after retrying this update."));
        }
    }

    fn devices(&mut self, ctx: &DetectCtx<'_>) {
        if let Some(services) = ctx.cached_task_json("services") {
            for (name, label, symptom) in [
                ("Audiosrv", "Windows Audio", Symptom::Audio),
                ("bthserv", "Bluetooth Support", Symptom::Audio),
                ("Spooler", "Print Spooler", Symptom::Printer),
                ("wuauserv", "Windows Update", Symptom::Update),
            ] {
                if let Some(s) = entries(&services).iter().find(|s| {
                    s["Name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                }) {
                    let state = string(&s["State"]).unwrap_or_else(|| "Unknown".into());
                    let mode = string(&s["StartMode"]).unwrap_or_else(|| "unknown".into());
                    self.detail(symptom,label,format!("Service state is {state}. Startup mode is {mode}. Manual services may stop when idle."));
                }
            }
        }
        if let Some(printers) = ctx.cached_task_json("printer")
            && let Some(rows) = printers.as_array()
        {
            let offline = rows
                .iter()
                .filter(|row| {
                    row["WorkOffline"] == true || json_u64(&row["PrinterStatus"]) == Some(7)
                })
                .count();
            self.detail(Symptom::Printer,"Print queues",format!("{} listed · {offline} marked offline. Check the selected queue and connection.",rows.len()));
        }
        if let Some(devices) = ctx.cached_task_json("media_devices")
            && let Some(rows) = devices.as_array()
        {
            let errors: Vec<_> = rows
                .iter()
                .filter(|row| crate::issue_detector::device_code(row).is_some_and(|n| n != 0))
                .collect();
            self.detail(Symptom::Audio,"Sound and Bluetooth",format!("{} devices listed · {} with a problem code. Confirm the correct device is selected.",rows.len(),errors.len()));
            let mut groups = BTreeMap::new();
            for row in errors {
                let name = string(&row["Name"]).unwrap_or_else(|| "Device".into());
                let code = crate::issue_detector::device_code(row).unwrap_or_default();
                *groups.entry((name, code)).or_insert(0usize) += 1;
            }
            for ((name, code), count) in groups.into_iter().take(3) {
                let instances = if count > 1 {
                    format!(" across {count} devices")
                } else {
                    String::new()
                };
                self.detail(Symptom::Audio,&name,format!("Device Manager code {code}{instances}. A disabled device may be intentional."));
            }
        }
    }

    fn crashes(&mut self, ctx: &DetectCtx<'_>) {
        let mut grouped = BTreeMap::<String, (usize, String)>::new();
        if let Some(dumps) = ctx.cached_task_json("minidump") {
            for row in entries(&dumps["dumps"]).iter().take(10) {
                let Some(at) =
                    crate::issue_detector::dump_time(row, ctx.now).map(Timestamp::from_secs)
                else {
                    continue;
                };
                let decoded = &row["bugcheck"];
                let code = decoded["code"]
                    .as_str()
                    .and_then(parse_error_code)
                    .map(format_code);
                if let Some(code) = &code {
                    self.codes.push(code.clone());
                }
                let name = string(&decoded["name"]).unwrap_or_else(|| "Undecoded crash".into());
                let label = format!(
                    "{name} · {}",
                    code.unwrap_or_else(|| "stop code unavailable".into())
                );
                let module = string(&decoded["faulting_module"]).map_or_else(String::new, |m| {
                    format!(
                        "The dump mentions {m}. Its presence alone cannot establish the cause. "
                    )
                });
                let next = string(&decoded["plain"]).unwrap_or_else(|| {
                    "Check for device errors and Windows events from the same time.".into()
                });
                let action = string(&decoded["next_action"])
                    .map_or_else(String::new, |action| format!(" {action}"));
                self.event(TimelineSource::Dump, at, "Blue screen", label.clone());
                let group = grouped.entry(label).or_default();
                group.0 += 1;
                if group.1.is_empty() {
                    group.1 = module + &next + &action;
                }
            }
        }
        if let Some(logs) = ctx.cached_task_json("event_logs") {
            self.measure_log_coverage(&logs, ctx.now);
            self.application_log(&logs, &mut grouped);
        }
        let mut groups: Vec<_> = grouped.into_iter().collect();
        groups.sort_by_key(|(_, v)| std::cmp::Reverse(v.0));
        for (title, (count, detail)) in groups.into_iter().take(6) {
            self.detail(
                Symptom::Crash,
                &title,
                format!("{count} recorded · {detail}"),
            );
        }
    }

    fn measure_log_coverage(&mut self, logs: &Value, now: Timestamp) {
        use crate::evidence::{ERROR_LOG_ROW_LIMIT, SUPPLEMENT_ROW_LIMIT};
        // The System and Application error pages, then the display-recovery
        // and crash-report pages. Each is newest-first with its own cap.
        const LIMITS: [usize; 4] = [
            ERROR_LOG_ROW_LIMIT,
            ERROR_LOG_ROW_LIMIT,
            SUPPLEMENT_ROW_LIMIT,
            SUPPLEMENT_ROW_LIMIT,
        ];
        let Some(rows) = logs
            .as_array()
            .filter(|rows| rows.len() <= LIMITS.iter().sum())
        else {
            return;
        };
        let mut pages = [(0, i64::MAX); 4];
        for row in rows {
            let channel = match row["LogFile"].as_str() {
                Some("System") => 0,
                Some("Application") => 1,
                _ => return,
            };
            let Some(at) = time(&row["TimeGenerated"]) else {
                return;
            };
            if at > now
                || json_u64(&row["EventCode"]).is_none()
                || string(&row["SourceName"]).is_none()
            {
                return;
            }
            let index = if crate::evidence::is_error_log_row(row) {
                channel
            } else if let Some(page) = crate::evidence::supplement_page(row) {
                2 + page
            } else {
                return;
            };
            let (count, first) = &mut pages[index];
            *count += 1;
            if *count > LIMITS[index] {
                return;
            }
            *first = (*first).min(at.secs);
        }
        // More records may share the oldest retained second. Claim only
        // later seconds and use the shortest window of any full page.
        self.error_log_floor = pages
            .into_iter()
            .zip(LIMITS)
            .filter(|((count, _), limit)| count == limit)
            .map(|((_, oldest), _)| Timestamp::from_secs(oldest.saturating_add(1)))
            .max();
        self.error_log_checked = true;
    }

    /// Check actual channel coverage before drawing a conclusion from an
    /// empty result. The caller supplies the time of the last fresh read.
    #[must_use]
    pub fn covers_error_logs(&self, start: i64, end: i64, collected: i64) -> bool {
        self.error_log_checked
            && start <= end
            && end <= collected
            && start >= collected.saturating_sub(crate::evidence::ERROR_LOG_DAYS * 86_400)
            && self.error_log_floor.is_none_or(|lower| start >= lower.secs)
    }

    /// A quiet recording requires both a complete critical-event lookup
    /// and application/system error rows reaching back to the first mark.
    #[must_use]
    pub fn covers_recording_logs(&self, ctx: &DetectCtx<'_>, start: i64) -> bool {
        if !self.covers_error_logs(start, ctx.now.secs, ctx.now.secs) {
            return false;
        }
        let Some(data) = ctx.cached_task_json("event_codes_critical") else {
            return false;
        };
        data["events"].as_array().is_some_and(|rows| {
            rows.len() <= 30
                && rows.iter().all(|row| {
                    time(&row["last_seen"]).is_some_and(|t| t <= ctx.now)
                        && string(&row["source"]).is_some()
                        && json_u64(&row["code"]).is_some()
                })
        }) && data
            .get("incomplete_sources")
            .is_none_or(|sources| sources.as_array().is_some_and(Vec::is_empty))
    }

    fn application_log(&mut self, logs: &Value, grouped: &mut BTreeMap<String, (usize, String)>) {
        use crate::evidence::{ERROR_LOG_ROW_LIMIT, SUPPLEMENT_ROW_LIMIT};
        let mut recoveries: Vec<Timestamp> = Vec::new();
        for row in entries(logs)
            .iter()
            .take(2 * (ERROR_LOG_ROW_LIMIT + SUPPLEMENT_ROW_LIMIT))
        {
            let Some(at) = time(&row["TimeGenerated"]) else {
                continue;
            };
            let Some(code) = json_u64(&row["EventCode"]) else {
                continue;
            };
            let source = string(&row["SourceName"]).unwrap_or_default();
            if row["LogFile"] == "Application"
                && let Some(entry) = super::applications::ApplicationEvent::parse(
                    &row["EventData"],
                    &source,
                    code,
                    at,
                )
            {
                if let Some(failure) = entry.failure {
                    self.applications.push(failure);
                }
                let event = entry.title;
                let name = entry.display;
                let text = format!("{event} · {name}");
                self.event(TimelineSource::Application, at, event, name);
                let group = grouped.entry(text).or_default();
                group.0 += 1;
                group.1 = if code == 1001 {
                    "Windows Error Reporting event 1001 may describe a crash or hang already shown here. Check the matching application event.".into()
                } else {
                    format!(
                        "Application log event {code}. Check for an app update or repair the affected app before making system-wide changes."
                    )
                };
            } else if source.eq_ignore_ascii_case("Display") && code == 4101 {
                self.event(
                    TimelineSource::Display,
                    at,
                    "Display driver recovery",
                    "Windows reported a graphics timeout.".into(),
                );
                recoveries.push(at);
            }
        }
        // One line for the guide. Every recovery keeps its own timeline row.
        if let Some(latest) = recoveries.iter().max() {
            let when = latest.format("%Y-%m-%d %H:%M");
            let advice = "Compare with game stutters and recent driver changes.";
            self.detail(
                Symptom::Gaming,
                "Display timeout",
                if recoveries.len() == 1 {
                    format!("Driver recovery recorded at {when} UTC. {advice}")
                } else {
                    format!(
                        "{} driver recoveries recorded, the latest at {when} UTC. {advice}",
                        recoveries.len()
                    )
                },
            );
        }
    }

    fn critical_events(&mut self, ctx: &DetectCtx<'_>) {
        if let Some(value) = ctx.cached_task_json("event_codes_critical") {
            for row in entries(&value["events"]).iter().take(30) {
                if let (Some(at), Some(code), Some(source)) = (
                    time(&row["last_seen"]),
                    json_u64(&row["code"]),
                    string(&row["source"]),
                ) {
                    self.event(
                        TimelineSource::Critical,
                        at,
                        &format!("{source} · event {code}"),
                        format!(
                            "Last of {} events in the checked window.",
                            json_u64(&row["count"]).unwrap_or(1)
                        ),
                    );
                }
            }
        }
    }

    fn software(&mut self, ctx: &DetectCtx<'_>) {
        if let Some(apps) = ctx.cached_task_json("installed_programs") {
            let mut changes: Vec<_> = entries(&apps)
                .iter()
                .take(4096)
                .filter_map(|row| {
                    let date = row["InstallDate"].as_str()?;
                    (date.len() == 8 && date.bytes().all(|c| c.is_ascii_digit())).then_some(())?;
                    Some((time(&row["InstallDate"])?, string(&row["DisplayName"])?))
                })
                .collect();
            changes.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
            for (at, name) in changes.into_iter().take(20) {
                self.event(
                    TimelineSource::InstallDate,
                    at,
                    "App install date",
                    format!("{name} · date only"),
                );
            }
        }
        if let Some(drivers) = ctx.cached_task_json("drivers_list") {
            let mut versions = BTreeMap::new();
            for driver in entries(&drivers).iter().take(4096) {
                let Some(kind) = string(&driver["DeviceClass"]) else {
                    continue;
                };
                if !matches!(
                    kind.to_ascii_lowercase().as_str(),
                    "display" | "net" | "bluetooth" | "media" | "printer" | "scsiadapter" | "hdc"
                ) {
                    continue;
                }
                let Some(name) = string(&driver["DeviceName"]).or_else(|| string(&driver["Name"]))
                else {
                    continue;
                };
                if let Some(version) = string(&driver["DriverVersion"]) {
                    if kind.eq_ignore_ascii_case("display") && versions.len() < 50 {
                        self.detail(Symptom::Gaming,&name,format!("Installed graphics driver {version}. Compare changes against the start of the problem."));
                    }
                    versions.insert(name, version);
                }
            }
            for (name, version) in versions.into_iter().take(64) {
                self.observe("drivers_list", format!("Driver · {name}"), version);
            }
        }
    }
}
