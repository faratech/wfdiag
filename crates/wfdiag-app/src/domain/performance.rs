//! Bounded local performance recordings and opt-in, sustained pressure alerts.
//! A marker provides a time to investigate. It is never proof of a cause.
use std::sync::Arc;
use wfdiag_native_issues::guidance::applications::{MarkLead, image_name};
use wfdiag_native_issues::{
    Timestamp,
    guidance::{PressureRecord, RecordingNote},
    issue_detector::HIGH_USAGE_PERCENT,
};
use wfdiag_ui_core::SystemStats;

/// The maximum length of one recording, including time spent paused.
pub const RECORD_SECONDS: usize = 120;
/// The maximum number of distinct markers in a recording.
pub const MAX_MARKS: usize = RecordingNote::MAX_MARKS;
pub(crate) const ALERT_SECONDS: u8 = 15;
pub(crate) const BUSY_PERCENT: f32 = 90.;
pub(crate) const LATENCY_MS: f32 = 50.;
pub(crate) const GPU_PERCENT: f32 = 95.;
const ALERT_COOLDOWN: i64 = 600;

fn consecutive(previous: i64, current: i64) -> bool {
    current.checked_sub(previous) == Some(1)
}

fn usable(s: &SystemStats) -> bool {
    !s.cpu_unavailable
        && s.memory_total_gb.is_finite()
        && s.memory_total_gb > 0.0
        && (0.0..=100.0).contains(&s.cpu_utilization)
        && (0.0..=100.0).contains(&s.memory_utilization)
}

/// A minimized window can retain the user's recording permission. Hidden
/// windows, locked sessions and power interruptions never sample.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MonitorWindow {
    /// Visible on the user's desktop.
    #[default]
    Visible,
    /// Minimized but still present on the taskbar.
    Minimized,
    /// Hidden, closed to tray, locked, disconnected or suspended.
    Inactive,
}

impl MonitorWindow {
    /// Project platform lifecycle facts before applying any capture policy.
    #[must_use]
    pub const fn from_visibility(shown: bool, minimized: bool, interrupted: bool) -> Self {
        if !shown || interrupted {
            Self::Inactive
        } else if minimized {
            Self::Minimized
        } else {
            Self::Visible
        }
    }
}

/// Per-recording permission. Never persisted or implied by alert settings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MinimizedRecording {
    /// No reliable way to show and control the tray recording.
    #[default]
    Unavailable,
    /// The user may explicitly choose it for the next recording.
    Available,
    /// Permitted for this recording only.
    Allowed,
}

/// Commands from the live recording menu. A stale discard cannot delete
/// a completed or linked report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayRecordingAction {
    /// Insert a slowdown mark.
    Mark,
    /// Finish the live recording.
    Stop,
    /// Cancel the current recording only.
    Discard,
}

/// The small projection the UI observes. Per-second rows are not cloned or
/// retained in scan history.
#[derive(Debug, Default, Clone)]
pub struct PerformanceView {
    /// Availability or consent for the current minimized capture.
    pub minimized: MinimizedRecording,
    /// A bounded recording is in progress.
    pub recording: bool,
    /// Time observed from the current recording window.
    pub elapsed_seconds: u64,
    /// Number of usable one-second samples.
    pub samples: usize,
    /// Number of user marks.
    pub marks: usize,
    /// User-selected instants on the active or just-completed recording.
    /// A mark isn't a resource sample and may sit over a gap.
    pub mark_times: Vec<Timestamp>,
    /// Looking for matching local events.
    pub checking_events: bool,
    /// The last completed report.
    pub report: Option<Arc<RecordingNote>>,
    /// Latest high-pressure alert, only while the condition persists.
    pub pressure: Option<String>,
    /// Whether the last report is linked to the current troubleshooting session.
    pub attached: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resource {
    Cpu,
    Ram,
    Disk,
    Gpu,
}
impl Resource {
    const ALL: [Self; 4] = [Self::Cpu, Self::Ram, Self::Disk, Self::Gpu];
    const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Ram => "Memory",
            Self::Disk => "Storage",
            Self::Gpu => "GPU",
        }
    }
    const fn advice(self) -> &'static str {
        match self {
            Self::Cpu => {
                "Sort Processes by CPU and check what was running before closing anything."
            }
            Self::Ram => {
                "Compare memory use in Processes and try the same task with fewer apps open."
            }
            Self::Gpu => {
                "Compare GPU use in Processes. Try a lower graphics setting and record the same task again."
            }
            Self::Disk => {
                "Check disk activity and available space. Compare with any backups or updates running at that time."
            }
        }
    }
    fn under_pressure(self, s: &SystemStats) -> bool {
        match self {
            Self::Cpu => s.cpu_utilization >= f32::from(HIGH_USAGE_PERCENT),
            Self::Ram => s.memory_utilization >= f32::from(HIGH_USAGE_PERCENT),
            Self::Gpu => s
                .gpu_utilization
                .is_some_and(|v| v.is_finite() && v >= GPU_PERCENT),
            Self::Disk => {
                s.disk_busy_percent
                    .is_some_and(|v| v.is_finite() && v >= BUSY_PERCENT)
                    || s.disk_latency_ms
                        .is_some_and(|v| v.is_finite() && v >= LATENCY_MS)
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Watcher {
    last: Option<i64>,
    streaks: [u8; 4],
    last_alert: Option<i64>,
    active: Option<Resource>,
}
impl Watcher {
    pub fn reset_samples(&mut self) {
        self.streaks = [0; 4];
        self.active = None;
        self.last = None;
    }
    /// One alert after fifteen consecutive observations, then silence while
    /// pressure persists. A later episode has a ten-minute cooldown.
    pub fn observe(&mut self, s: &SystemStats, view: &mut PerformanceView) -> Option<String> {
        if self.last == Some(s.timestamp) {
            return None;
        }
        if !usable(s) {
            self.reset_samples();
            view.pressure = None;
            return None;
        }
        if self
            .last
            .is_some_and(|last| !consecutive(last, s.timestamp))
        {
            self.reset_samples();
        }
        self.last = Some(s.timestamp);
        for (streak, resource) in self.streaks.iter_mut().zip(Resource::ALL) {
            *streak = if resource.under_pressure(s) {
                streak.saturating_add(1)
            } else {
                0
            };
        }
        if self.active.is_some_and(|r| r.under_pressure(s)) {
            return None;
        }
        view.pressure = None;
        self.active = None;
        let (_, resource) = self
            .streaks
            .iter()
            .zip(Resource::ALL)
            .find(|(streak, _)| **streak >= ALERT_SECONDS)?;
        self.active = Some(resource);
        let text = format!(
            "{} pressure persisted for at least {ALERT_SECONDS} samples. {}",
            resource.label(),
            resource.advice()
        );
        view.pressure = Some(text.clone());
        if self
            .last_alert
            .is_some_and(|last| s.timestamp.saturating_sub(last) < ALERT_COOLDOWN)
        {
            return None;
        }
        self.last_alert = Some(s.timestamp);
        Some(text)
    }
}

#[derive(Debug)]
struct Leader {
    label: String,
    image: Option<String>,
}

#[derive(Debug)]
struct Sample {
    at: i64,
    cpu: f32,
    memory: f32,
    gpu: Option<f32>,
    busy: Option<f32>,
    latency: Option<f32>,
    network: Option<f64>,
    pressure: [bool; 4],
    top_cpu: Option<Leader>,
    top_ram: Option<Leader>,
    top_gpu: Option<Leader>,
}

fn clean_name(name: &str) -> String {
    name.rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(72)
        .collect()
}

impl Sample {
    fn new(s: &SystemStats) -> Self {
        let top = |metric: fn(&wfdiag_ui_core::ProcessStats) -> f32, unit: &str| {
            s.top_processes
                .iter()
                .filter(|p| p.pid != 0 && metric(p).is_finite() && metric(p) > 0.0)
                .max_by(|a, b| metric(a).total_cmp(&metric(b)))
                .map(|p| Leader {
                    label: format!("{} ({:.1}{unit})", clean_name(&p.name), metric(p)),
                    image: p.name.rsplit(['\\', '/']).next().and_then(image_name),
                })
        };
        Self {
            at: s.timestamp,
            cpu: s.cpu_utilization,
            memory: s.memory_utilization,
            gpu: s.gpu_utilization.filter(|n| n.is_finite() && *n >= 0.),
            busy: s.disk_busy_percent.filter(|n| n.is_finite() && *n >= 0.),
            latency: s.disk_latency_ms.filter(|n| n.is_finite() && *n >= 0.),
            network: (!s.network_unavailable
                && s.network_upload_kb >= 0.
                && s.network_download_kb >= 0.)
                .then_some(s.network_upload_kb + s.network_download_kb)
                .filter(|n| n.is_finite()),
            pressure: Resource::ALL.map(|r| r.under_pressure(s)),
            top_cpu: top(|p| p.cpu_percent, "% CPU"),
            top_ram: top(|p| p.memory_percent, "% memory"),
            top_gpu: top(|p| p.gpu_percent, "% GPU"),
        }
    }
    fn describe(&self) -> String {
        let pct = |label: &str, value: Option<f32>| {
            value.map_or_else(
                || format!("{label} unavailable"),
                |v| format!("{label} {v:.0}%"),
            )
        };
        let latency = self.latency.map_or_else(
            || "latency unavailable".into(),
            |v| format!("{v:.1} ms/transfer"),
        );
        let mut text = format!(
            "CPU {:.0}% · memory {:.0}% · {} · {} · {latency} · network {}",
            self.cpu,
            self.memory,
            pct("GPU", self.gpu),
            pct("disk busy", self.busy),
            self.network
                .map_or_else(|| "unavailable".into(), |rate| format!("{rate:.0} KiB/s"))
        );
        for process in [&self.top_cpu, &self.top_ram, &self.top_gpu]
            .into_iter()
            .flatten()
        {
            text.push_str(" · ");
            text.push_str(&process.label);
        }
        text
    }
}

#[derive(Default)]
pub(crate) struct Recorder {
    samples: Vec<Sample>,
    marks: Vec<Timestamp>,
}
impl Recorder {
    pub fn mark(&mut self, at: Timestamp) -> bool {
        if self.marks.len() >= MAX_MARKS || self.marks.last() == Some(&at) {
            return false;
        }
        self.marks.push(at);
        true
    }
    pub fn count(&self) -> usize {
        self.samples.len()
    }
    pub fn ingest(&mut self, s: &SystemStats) {
        if self.samples.len() >= RECORD_SECONDS
            || self
                .samples
                .last()
                .is_some_and(|last| last.at >= s.timestamp)
            || !usable(s)
        {
            return;
        }
        self.samples.push(Sample::new(s));
    }

    fn app_leads(&self) -> Vec<MarkLead> {
        let mut leads = Vec::new();
        for &at in &self.marks {
            // Retain only the most frequent image per resource near this mark.
            let mut by_name = std::collections::BTreeMap::new();
            for sample in self
                .samples
                .iter()
                .filter(|row| row.at.abs_diff(at.secs) <= 10)
            {
                for (metric, leader) in [&sample.top_cpu, &sample.top_ram, &sample.top_gpu]
                    .into_iter()
                    .enumerate()
                {
                    if let Some(name) = leader.as_ref().and_then(|p| p.image.as_ref()) {
                        by_name.entry(name).or_insert([0_u16; 3])[metric] += 1;
                    }
                }
            }
            let peak = [0, 1, 2].map(|i| {
                by_name
                    .iter()
                    .filter(|(_, v)| v[i] > 0)
                    .max_by_key(|(_, v)| v[i])
                    .map(|(name, _)| *name)
            });
            for image in by_name
                .keys()
                .copied()
                .filter(|name| peak.contains(&Some(*name)))
            {
                let [cpu, memory, gpu] = peak.map(|name| name == Some(image));
                leads.push(MarkLead {
                    at,
                    image: image.clone(),
                    cpu,
                    memory,
                    gpu,
                });
            }
        }
        leads
    }

    pub fn finish(self, start: Timestamp, now: Timestamp) -> RecordingNote {
        let pressure = pressure_record(&self.samples);
        let windows = self
            .marks
            .iter()
            .map(|at| mark_window(&self.samples, *at, start, now))
            .collect();
        let gaps = missing_samples(&self.samples, start.secs, now.secs);
        let mut lines = vec![];
        if self.samples.is_empty() {
            lines.push(
                "No usable samples were captured. Resume live monitoring and record again."
                    .to_string(),
            );
        } else {
            let strongest = Resource::ALL
                .into_iter()
                .zip(pressure.longest)
                .filter(|(_, n)| *n >= 5)
                .max_by_key(|(_, n)| *n);
            let summary=strongest.map_or_else(
                ||"No sustained resource pressure in this sample. Short spikes and unsampled delays are still possible.".into(),
                |(resource,n)|format!("{} pressure lasted {n} consecutive samples. {}",resource.label(),resource.advice())
            );
            lines.push(format!("{} samples · {summary}", self.samples.len()));
            if gaps > 0 {
                lines.push(format!(
                    "Sampling gap · about {gaps} s without telemetry. No readings were inferred."
                ));
            }
            let peak = |metric: fn(&Sample) -> Option<f32>| {
                self.samples
                    .iter()
                    .filter_map(|row| metric(row).filter(|n| n.is_finite()).map(|v| (v, row)))
                    .max_by(|(a, _), (b, _)| a.total_cmp(b))
            };
            for (label, result, unit) in [
                ("CPU", peak(|s| Some(s.cpu)), "%"),
                ("Memory", peak(|s| Some(s.memory)), "%"),
                ("GPU", peak(|s| s.gpu), "%"),
                ("Disk busy", peak(|s| s.busy), "%"),
                ("Disk latency", peak(|s| s.latency), " ms/transfer"),
            ] {
                if let Some((n, s)) = result {
                    let process = match label {
                        "CPU" => s.top_cpu.as_ref(),
                        "Memory" => s.top_ram.as_ref(),
                        "GPU" => s.top_gpu.as_ref(),
                        _ => None,
                    };
                    lines.push(format!(
                        "{label} peak {n:.1}{unit} at {} UTC{}",
                        Timestamp::from_secs(s.at).format("%H:%M:%S"),
                        process.map_or_else(String::new, |p| format!(" · {}", p.label))
                    ));
                } else {
                    lines.push(format!("{label} unavailable"));
                }
            }
            let network_peak = self
                .samples
                .iter()
                .filter_map(|row| row.network)
                .reduce(f64::max);
            let rate = network_peak.map_or_else(
                || "Network unavailable".into(),
                |n| format!("Network peak {n:.0} KiB/s (sent and received)"),
            );
            lines.push(format!(
                "{rate}. Process readings alone cannot establish the cause."
            ));
            if !self.marks.is_empty() {
                lines.push(format!(
                    "Marked slowdowns · {}. Select a mark to compare the ten seconds on each side.",
                    self.marks.len()
                ));
            }
        }
        RecordingNote {
            at: now,
            summary: lines.join("\n"),
            app_leads: self.app_leads(),
            marks: self.marks,
            nearby: vec![],
            windows,
            pressure: Some(pressure),
        }
    }
}

mod windows;
use windows::{mark_window, missing_samples, pressure_record};
