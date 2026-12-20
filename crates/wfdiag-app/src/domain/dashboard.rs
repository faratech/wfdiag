//! The seven independent ways of inspecting this PC. Finding counts are
//! always about the assessment. Live readings have a clock of their own.
use super::telemetry::{self, Cursor, History, Metric};
use wfdiag_native_issues::{
    Timestamp,
    guidance::{Area, Case, Symptom, facts::State},
};

/// Stable overview order, independent of which readings are available.
pub const AREAS: [Area; 7] = [
    Area::Performance,
    Area::Hardware,
    Area::Network,
    Area::Storage,
    Area::Stability,
    Area::Updates,
    Area::Security,
];

/// Description shown while the area has no usable readings.
#[must_use]
pub const fn purpose(area: Area) -> &'static str {
    match area {
        Area::Performance => "CPU, memory and graphics activity",
        Area::Hardware => "Components, power and device problems",
        Area::Network => "Traffic, adapters and connection checks",
        Area::Storage => "Volume capacity and physical health",
        Area::Stability => "Boots, failures and sleep history",
        Area::Updates => "Install attempts and restarts",
        Area::Security => "Firewall, antivirus and scan freshness",
    }
}

/// Existing guide scopes only. Opening an area does not run any of them.
#[must_use]
pub const fn guides(area: Area) -> &'static [(Symptom, &'static str)] {
    use Symptom::{
        Battery, Crash, Gaming, Internet, Security, Sleep, Slow, Space, Startup, Update,
    };
    match area {
        Area::Performance => &[(Slow, "Run performance checks"), (Startup, "Check startup")],
        Area::Hardware => &[
            (Gaming, "Check graphics and devices"),
            (Battery, "Check battery"),
        ],
        Area::Network => &[(Internet, "Run network checks")],
        Area::Storage => &[(Space, "Run storage checks")],
        Area::Stability => &[(Crash, "Check stability"), (Sleep, "Check sleep and wake")],
        Area::Updates => &[(Update, "Check Windows Update")],
        Area::Security => &[(Security, "Run security checks")],
    }
}

/// A dated overview, without raw report bodies or private identifiers.
#[derive(Debug, Clone, PartialEq)]
pub struct Glance {
    /// Short observation or missing-evidence explanation.
    pub value: String,
    /// Units, source time and measurement scope.
    pub detail: String,
    /// Exactly one quantitative mark or an ordered set of observed states.
    pub visual: Visual,
}

/// The native shell supplies only geometry and colors.
#[derive(Debug, Clone, PartialEq)]
pub enum Visual {
    /// One continuous metric shown on the shared inspection window.
    Trace(Metric),
    /// Fraction with a real denominator, from zero to 100.
    Proportion(f64),
    /// Individual checks, in the order in which the inspector shows them.
    States(Vec<State>),
    /// A value without a meaningful numeric range.
    Text,
}

/// Relative to the cursor, never to a newer sample in the live queue.
#[must_use]
pub fn live_mode(
    cursor: &Cursor,
    history: &History,
    now: i64,
    paused: bool,
    stopped: bool,
) -> &'static str {
    if cursor.pinned() {
        "Pinned"
    } else if stopped {
        "Stopped"
    } else if paused {
        "Paused"
    } else if let Some(sample) = cursor.selected(history) {
        if telemetry::live_age(sample.timestamp, now).is_some() {
            "Live"
        } else {
            "Last reading"
        }
    } else {
        "Waiting"
    }
}

/// Read a specific metric without silently substituting a different time.
#[must_use]
pub fn resource(metric: Metric, cursor: &Cursor, history: &History, mode: &str) -> Glance {
    let at = cursor.selected_time(history);
    let value = cursor.selected(history).and_then(|s| s.value(metric));
    let stamp = at.map_or_else(String::new, |time| {
        format!(" · {} UTC", telemetry::time(time))
    });
    let name = telemetry::name(metric);
    Glance {
        value: format!("{name} · {}", telemetry::label(metric, value)),
        detail: format!("{mode}{stamp}"),
        visual: if cursor.contains(history, metric) {
            Visual::Trace(metric)
        } else {
            Visual::Text
        },
    }
}

/// Mark when the performance assessment was recorded. It is an annotation
/// on the live time axis, never a replacement for a missing counter sample.
#[must_use]
pub fn scan_marker(case: Option<&Case>, cursor: &Cursor, history: &History) -> Option<(u32, i64)> {
    let reading = case?.insights.measurements.facts.get("performance")?;
    if reading.historical {
        return None;
    }
    cursor.marks(history, &[reading.at]).into_iter().next()
}

/// Pick the area's primary observation. A missing scan and an uncollected
/// source must remain distinguishable from a successful check.
#[must_use]
pub fn glance(
    area: Area,
    case: Option<&Case>,
    cursor: &Cursor,
    history: &History,
    mode: &str,
) -> Glance {
    let measured = case.and_then(|c| c.area_reading(area));
    let live_metric = match area {
        Area::Performance => Some(Metric::Cpu),
        Area::Network => Some(Metric::Network),
        Area::Hardware if measured.is_none() => Some(Metric::Memory),
        Area::Storage if measured.is_none() => Some(Metric::Storage),
        _ => None,
    };
    if let Some(metric) = live_metric
        && (cursor.contains(history, metric) || cursor.pinned())
    {
        let mut result = resource(metric, cursor, history, mode);
        if metric == Metric::Storage {
            result.detail = format!("All volumes · {}", result.detail);
        }
        return result;
    }
    if let (Some(case), Some((row, at))) = (case, measured) {
        let measurements = &case.insights.measurements;
        let states: Vec<_> = match area {
            Area::Security | Area::Network => case
                .stages(area)
                .into_iter()
                .map(|s| s.item.state)
                .collect(),
            Area::Updates => measurements
                .facts
                .get("windows_update_events")
                .filter(|facts| !facts.historical)
                .and_then(|facts| facts.updates.first())
                .map_or_else(Vec::new, |g| {
                    g.steps
                        .iter()
                        .map(wfdiag_native_issues::guidance::facts::UpdateStep::state)
                        .collect()
                }),
            _ => Vec::new(),
        };
        let stamp = at.map_or_else(String::new, |t: Timestamp| {
            format!(" · {} UTC", t.format("%H:%M:%S"))
        });
        let visual = if states.is_empty() {
            row.percent().map_or(Visual::Text, Visual::Proportion)
        } else {
            Visual::States(states)
        };
        return Glance {
            value: row.value,
            detail: format!("{}{stamp}", row.label),
            visual,
        };
    }
    Glance {
        value: purpose(area).into(),
        detail: if case.is_some() {
            "No current reading"
        } else {
            "No scan yet"
        }
        .into(),
        visual: Visual::Text,
    }
}

/// In-page views keep the main navigation short. None of these choices
/// change the catalog, the active permissions or the scope of a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Topic {
    /// The primary view for this area.
    #[default]
    Overview,
    /// Startup commands, boots and delays.
    Startup,
    /// Desktop and Store installations.
    Apps,
    /// Battery and power readings.
    Power,
    /// Display and neural adapters.
    Graphics,
    /// Per-device inventory and assignments.
    Devices,
    /// Driver versions, signing and verifier status.
    Drivers,
    /// Machine, Windows and component store.
    System,
    /// Service and task states.
    Services,
    /// Local IP, DNS and network identity.
    Interfaces,
}
impl Topic {
    /// The first choice is always available, even before the first scan.
    #[must_use]
    pub const fn options(area: Area) -> &'static [(Self, &'static str)] {
        use Topic::{
            Apps, Devices, Drivers, Graphics, Interfaces, Overview, Power, Services, Startup,
            System,
        };
        match area {
            Area::Performance => &[(Overview, "Activity"), (Startup, "Startup"), (Apps, "Apps")],
            Area::Hardware => &[
                (Overview, "Components"),
                (Graphics, "Graphics and NPU"),
                (Power, "Battery"),
                (Devices, "Devices"),
                (Drivers, "Drivers"),
            ],
            Area::Stability => &[
                (Overview, "Incidents"),
                (Startup, "Boot and sleep"),
                (System, "Windows"),
                (Services, "Services"),
            ],
            Area::Network => &[(Overview, "Connection"), (Interfaces, "Interfaces")],
            _ => &[],
        }
    }
    /// Each task has one primary position in each of its display areas.
    #[must_use]
    pub fn for_task(area: Area, task: &str) -> Self {
        match (area, task) {
            (Area::Performance, "boot_performance" | "startup_command")
            | (Area::Stability, "boot_performance" | "sleep_history") => Self::Startup,
            (Area::Performance, "installed_programs" | "store_apps") => Self::Apps,
            (Area::Hardware, "power_status" | "battery_report") => Self::Power,
            (Area::Hardware, "dxdiag" | "npu_info") => Self::Graphics,
            (Area::Hardware, "drivers_list" | "driver_verifier" | "system_driver") => Self::Drivers,
            (
                Area::Hardware,
                "printer" | "device_errors" | "media_devices" | "system_devices" | "device_memory"
                | "dma_channel" | "irq_resource",
            ) => Self::Devices,
            (Area::Stability, "services" | "scheduled_tasks") => Self::Services,
            (
                Area::Stability,
                "comp_system" | "os_info" | "systeminfo" | "environment" | "dism_health"
                | "dism_scan_health",
            ) => Self::System,
            (Area::Network, "ipconfig" | "hosts_file" | "dsregcmd") => Self::Interfaces,
            _ => Self::Overview,
        }
    }
    /// A topic can use a secondary reading without modifying its recheck.
    #[must_use]
    pub fn shows(self, area: Area, id: &str) -> bool {
        Self::for_task(area, id) == self
            || matches!(
                (area, self, id),
                (Area::Network, Self::Interfaces, "network_adapter")
                    | (Area::Hardware, Self::Overview, "device_errors")
            )
    }
    /// Display demand only. Network traffic does not require any probes.
    #[must_use]
    pub const fn metric(self, area: Area) -> Option<Metric> {
        match (area, self) {
            (Area::Performance, Self::Overview) => Some(Metric::Cpu),
            (Area::Hardware, Self::Overview) => Some(Metric::Memory),
            (Area::Hardware, Self::Graphics) => Some(Metric::Gpu),
            (Area::Network, Self::Overview) => Some(Metric::Network),
            (Area::Storage, Self::Overview) => Some(Metric::DiskBusy),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wfdiag_ui_core::SystemStats;

    #[test]
    fn every_check_has_an_area_route_and_only_active_charts_request_live_data() {
        for spec in wfdiag_native_issues::guidance::inspect::SPECS {
            let topic = Topic::for_task(spec.area, spec.id);
            assert!(
                topic == Topic::Overview
                    || Topic::options(spec.area).iter().any(|(t, _)| *t == topic)
            );
            assert!(topic.shows(spec.area, spec.id));
        }
        assert_eq!(Topic::Apps.metric(Area::Performance), None);
        assert_eq!(Topic::Graphics.metric(Area::Hardware), Some(Metric::Gpu));
        assert_eq!(Topic::Power.metric(Area::Hardware), None);
        assert_eq!(Topic::Overview.metric(Area::Performance), Some(Metric::Cpu));
    }

    #[test]
    fn every_area_is_reachable_and_neutral_without_a_scan() {
        for area in Area::ALL {
            assert_eq!(AREAS.iter().filter(|item| **item == area).count(), 1);
            let item = glance(
                area,
                None,
                &Cursor::default(),
                &History::default(),
                "Waiting",
            );
            assert_eq!(item.visual, Visual::Text);
            assert_eq!(item.detail, "No scan yet");
            assert_ne!(guides(area), []);
            for (symptom, _) in guides(area) {
                assert!(
                    symptom
                        .guide()
                        .checks
                        .first()
                        .is_some_and(|id| !id.is_empty())
                );
            }
        }
    }

    #[test]
    fn summary_tiles_respect_pin_gap_pause_and_age() {
        let mut h = History::default();
        let mut c = Cursor::default();
        for id in [1, 4] {
            h.push_stats(&SystemStats {
                capture_id: id,
                timestamp: 100 + i64::try_from(id).unwrap(),
                cpu_utilization: if id == 1 { 91. } else { 0. },
                ..SystemStats::default()
            });
        }
        assert_eq!(live_mode(&c, &h, 104, true, false), "Paused");
        assert_eq!(live_mode(&c, &h, 111, false, false), "Last reading");
        assert_eq!(live_mode(&c, &h, 104, false, false), "Live");
        c.pin_moment(&h, telemetry::Moment::at(101));
        let tile = glance(
            Area::Performance,
            None,
            &c,
            &h,
            live_mode(&c, &h, 112, false, false),
        );
        assert!(tile.value.contains("91.0%") && tile.detail.starts_with("Pinned"));
        c.pin_moment(&h, telemetry::Moment::at(103));
        assert!(
            resource(Metric::Cpu, &c, &h, "Pinned")
                .value
                .ends_with("Unavailable")
        );
        c.release();
        assert!(
            resource(Metric::Cpu, &c, &h, "Live")
                .value
                .ends_with("0.0%")
        );
    }
}
