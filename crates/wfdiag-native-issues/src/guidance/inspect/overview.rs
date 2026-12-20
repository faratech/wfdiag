//! Compact projections for the health areas. The exact record remains
//! selectable. A chart's denominator is always written alongside its marks.
use super::{Choice, Dataset, Item, Mark, RowId, State, Timestamp};
use crate::guidance::{Area, Case, readings::percent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Columns,
    Cells,
    Distribution,
    Stages,
}
#[derive(Clone, Debug)]
pub struct Point {
    pub name: String,
    pub value: String,
    pub fraction: Option<f64>,
    pub state: State,
    pub choice: Choice,
}
#[derive(Clone, Debug)]
pub struct Panel {
    pub task: &'static str,
    pub label: &'static str,
    pub note: String,
    pub at: Timestamp,
    pub form: Form,
    pub points: Vec<Point>,
}
struct Series {
    id: &'static str,
    title: &'static str,
    note: &'static str,
    form: Form,
    group: Option<&'static str>,
}
impl Series {
    const fn group(mut self, group: &'static str) -> Self {
        self.group = Some(group);
        self
    }
}

const fn series(id: &'static str, title: &'static str, note: &'static str, form: Form) -> Series {
    Series {
        id,
        title,
        note,
        form,
        group: None,
    }
}

use Form::{Cells, Columns, Distribution, Stages};
const WORKLOAD: &[Series] = &[
    series(
        "performance",
        "At the last scan",
        "The snapshot is independent of the live time cursor.",
        Cells,
    ),
    series(
        "processes",
        "Largest working sets",
        "At scan time · relative to the largest measured process",
        Columns,
    ),
    series(
        "boot_performance",
        "Startup duration",
        "Distinct Windows boots · oldest to newest",
        Columns,
    ),
    series(
        "startup_command",
        "Startup items",
        "Inventory only. A delay requires recorded timing evidence.",
        Cells,
    ),
];
const HARDWARE: &[Series] = &[
    series(
        "power_status",
        "Current charge",
        "Power status at scan time",
        Cells,
    ),
    series(
        "battery_report",
        "Installed batteries",
        "Each battery shows its own full charge and design rating at the time of this report.",
        Cells,
    )
    .group("Installed batteries"),
    series(
        "battery_report",
        "Reported capacity history",
        "Full charge and design rating by period. The report can combine multiple batteries.",
        Columns,
    )
    .group("Full charge vs design"),
    series(
        "system_devices",
        "Device associations",
        "Choose a device group. Repeated references are grouped together.",
        Distribution,
    ),
    series(
        "device_errors",
        "Problem devices by class",
        "Select a class to see individual problem codes.",
        Distribution,
    ),
    series(
        "physical_memory",
        "Installed memory",
        "Reported modules by capacity. Unreported slots stay unknown.",
        Columns,
    ),
    series(
        "processor",
        "Processor topology",
        "Physical cores and logical processors · rated clock in details",
        Cells,
    ),
    series(
        "dxdiag",
        "Display adapters",
        "Inventory at scan time. Live adapters use separate device counters.",
        Cells,
    ),
    series(
        "drivers_list",
        "Driver classes",
        "Select a class to inspect versions and signatures.",
        Distribution,
    ),
];
const NETWORK: &[Series] = &[
    series(
        "network_adapter",
        "Interfaces",
        "Link state and rate are separate from internet access.",
        Cells,
    ),
    series(
        "network_path",
        "Connection checks",
        "Per-target results from the authorized check",
        Stages,
    ),
];
const SECURITY: &[Series] = &[
    series(
        "defender_health",
        "Protection history",
        "Age in days · same scale for the three dated readings",
        Columns,
    ),
    series(
        "defender_status",
        "Antivirus providers",
        "State as reported by each registered product",
        Cells,
    ),
];
const UPDATE: &[Series] = &[
    series(
        "windows_update_events",
        "Installation attempts",
        "Each marker opens a dated result. Compare only the same update.",
        Stages,
    ),
    series(
        "pending_reboot",
        "Restart checkpoint",
        "A restart must be observed before its recheck.",
        Cells,
    ),
    series(
        "windows_update",
        "Installed updates",
        "Installation records are independent of pending checks.",
        Cells,
    ),
];
const STABILITY: &[Series] = &[
    series(
        "boot_performance",
        "Boot history",
        "Distinct boots · durations in milliseconds",
        Columns,
    ),
    series(
        "sleep_history",
        "Power transitions",
        "Source intervals only",
        Stages,
    ),
    series(
        "event_codes_critical",
        "Critical event groups",
        "Total recorded occurrences per source and code",
        Columns,
    ),
    series(
        "minidump",
        "Crash reports",
        "Multiple reports may relate to one incident.",
        Cells,
    ),
    series(
        "dism_health",
        "Component store · quick flag",
        "A quick flag cannot settle a previous deep scan.",
        Cells,
    ),
    series(
        "dism_scan_health",
        "Component store · deep scan",
        "Interpretation and command completion are independent.",
        Cells,
    ),
    series(
        "services",
        "Services by startup mode",
        "Off or stopped can be normal for on-demand services.",
        Distribution,
    ),
];
fn series_for(area: Area) -> &'static [Series] {
    match area {
        Area::Performance => WORKLOAD,
        Area::Hardware => HARDWARE,
        Area::Network => NETWORK,
        Area::Updates => UPDATE,
        Area::Security => SECURITY,
        Area::Stability => STABILITY,
        Area::Storage => &[],
    }
}

fn values<'a>(source: &Series, data: &'a Dataset) -> Vec<&'a Item> {
    let limit = if source.form == Form::Columns { 6 } else { 4 };
    let ranked = matches!(source.id, "event_codes_critical" | "physical_memory");
    let mut rows = data
        .items
        .iter()
        .filter(|row| source.group.is_none_or(|g| row.group == g))
        .filter(|item| match source.id {
            "boot_performance" => item.group == "Boot duration",
            "defender_health" => item.group == "Scan history",
            _ => true,
        })
        .take(if ranked { data.items.len() } else { limit })
        .collect::<Vec<_>>();
    if ranked {
        rows.sort_by_key(|row| std::cmp::Reverse(if let Mark::Rank(n) = row.mark { n } else { 0 }));
    }
    rows.truncate(limit);
    if source.group == Some("Full charge vs design") || source.id == "boot_performance" {
        rows.reverse();
    }
    rows
}
fn make_point(source: &Series, row: &Item, key: RowId, peak: u64) -> Point {
    let name = if source.id == "boot_performance" {
        row.at
            .map_or_else(|| row.label.clone(), |t| t.format("%m-%d %H:%M"))
    } else {
        row.label.clone()
    };
    let value = if source.id == "network_adapter"
        && let Mark::Rank(n) = row.mark
    {
        format!("{} · {n} bit/s", row.value)
    } else {
        row.value.clone()
    };
    Point {
        name,
        value,
        fraction: row.percent(peak),
        state: row.state,
        choice: Choice::Select(key),
    }
}

impl Case {
    /// Keep old or failed readings in the dated evidence area only.
    #[must_use]
    pub fn panel_previews(&self, area: Area) -> Vec<Panel> {
        self.visible_panels(area, |_| true)
    }
    /// Skip projection of hidden sections, including during live graph updates.
    #[must_use]
    pub fn visible_panels(&self, area: Area, visible: impl Fn(&str) -> bool) -> Vec<Panel> {
        let measured = &self.insights.measurements;
        series_for(area)
            .iter()
            .filter(|s| visible(s.id))
            .filter_map(|source| {
                let fact = measured.facts.get(source.id).filter(|f| !f.historical)?;
                let data = &fact.dataset;
                if data.items.is_empty() {
                    return None;
                }
                let total = data.items.len();
                let mut note = source.note.to_owned();
                let points = if source.form == Form::Distribution {
                    data.groups
                        .iter()
                        .take(6)
                        .map(|(group, n)| Point {
                            name: group.clone(),
                            value: format!("{n} of {total}"),
                            fraction: percent(*n as u64, total as u64),
                            state: State::Neutral,
                            choice: Choice::Group(Some(group.clone())),
                        })
                        .collect::<Vec<_>>()
                } else {
                    let subset = values(source, data);
                    let peak = subset
                        .iter()
                        .filter_map(|i| {
                            if let Mark::Rank(n) = i.mark {
                                Some(n)
                            } else {
                                None
                            }
                        })
                        .max()
                        .unwrap_or(0);
                    subset
                        .into_iter()
                        .filter_map(|row| {
                            Some(make_point(source, row, data.row_id(row.ordinal)?, peak))
                        })
                        .collect()
                };
                if points.is_empty() {
                    return None;
                }
                if data.partial || data.clipped {
                    note.push_str(" Partial coverage.");
                }
                Some(Panel {
                    task: source.id,
                    label: source.title,
                    note,
                    at: fact.at,
                    form: source.form,
                    points,
                })
            })
            .collect()
    }
}
