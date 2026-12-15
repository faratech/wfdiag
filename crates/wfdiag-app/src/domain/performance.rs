//! Bounded local performance recordings and opt-in, sustained pressure alerts.
//! A marker provides a time to investigate. It is never proof of a cause.
use std::sync::Arc;
use wfdiag_native_issues::{
    Timestamp,
    guidance::{RecordingNote, TimelineItem},
};
use wfdiag_ui_core::SystemStats;

/// The maximum length of one recording, including time spent paused.
pub const RECORD_SECONDS: usize = 120;
/// The maximum number of distinct markers in a recording.
pub const MAX_MARKS: usize = 12;
const ALERT_SECONDS: u8 = 15;
const ALERT_COOLDOWN: i64 = 600;

/// The small projection the UI observes. Per-second rows are not cloned or
/// retained in scan history.
#[derive(Debug, Default, Clone)]
pub struct PerformanceView {
    /// A bounded recording is in progress.
    pub recording: bool,
    /// Number of usable one-second samples.
    pub samples: usize,
    /// Number of user marks.
    pub marks: usize,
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
            Self::Cpu => s.cpu_utilization >= 90.0,
            Self::Ram => s.memory_utilization >= 90.0,
            Self::Gpu => s.gpu_utilization.is_some_and(|v| v >= 95.0),
            Self::Disk => {
                s.disk_busy_percent.is_some_and(|v| v >= 90.0)
                    || s.disk_latency_ms.is_some_and(|v| v >= 50.0)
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
        if self
            .last
            .is_some_and(|last| !(1..=2).contains(&s.timestamp.saturating_sub(last)))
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
struct Sample {
    at: i64,
    cpu: f32,
    memory: f32,
    gpu: Option<f32>,
    busy: Option<f32>,
    latency: Option<f32>,
    network: f64,
    pressure: [bool; 4],
    top_cpu: Option<String>,
    top_ram: Option<String>,
    top_gpu: Option<String>,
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
                .map(|p| format!("{} ({:.1}{unit})", clean_name(&p.name), metric(p)))
        };
        Self {
            at: s.timestamp,
            cpu: s.cpu_utilization,
            memory: s.memory_utilization,
            gpu: s.gpu_utilization,
            busy: s.disk_busy_percent,
            latency: s.disk_latency_ms,
            network: (s.network_upload_kb + s.network_download_kb).max(0.0),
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
            "CPU {:.0}% · memory {:.0}% · {} · {} · {latency} · network {:.0} KB/s",
            self.cpu,
            self.memory,
            pct("GPU", self.gpu),
            pct("disk busy", self.busy),
            self.network
        );
        for process in [&self.top_cpu, &self.top_ram, &self.top_gpu]
            .into_iter()
            .flatten()
        {
            text.push_str(" · ");
            text.push_str(process);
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
            || s.memory_total_gb <= 0.0
            || !s.cpu_utilization.is_finite()
            || !s.memory_utilization.is_finite()
        {
            return;
        }
        self.samples.push(Sample::new(s));
    }

    fn longest_pressure(&self) -> Option<(Resource, usize)> {
        let mut peak = None;
        for (i, resource) in Resource::ALL.into_iter().enumerate() {
            let mut run = 0;
            let mut previous = None;
            for row in &self.samples {
                if previous.is_some_and(|t| row.at.saturating_sub(t) > 2) {
                    run = 0;
                }
                previous = Some(row.at);
                run = if row.pressure[i] { run + 1 } else { 0 };
                if run >= 5 && peak.is_none_or(|(_, length)| run > length) {
                    peak = Some((resource, run));
                }
            }
        }
        peak
    }

    pub fn finish(self, now: Timestamp) -> RecordingNote {
        let mut lines = vec![];
        if self.samples.is_empty() {
            lines.push(
                "No usable samples were captured. Resume live monitoring and record again."
                    .to_string(),
            );
        } else {
            let summary=self.longest_pressure().map_or_else(||"No sustained resource pressure in this sample. Short spikes and unsampled delays are still possible.".into(),|(resource,n)|format!("{} pressure lasted {n} consecutive samples. {}",resource.label(),resource.advice()));
            lines.push(format!("{} samples · {summary}", self.samples.len()));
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
                        process.map_or_else(String::new, |p| format!(" · {p}"))
                    ));
                } else {
                    lines.push(format!("{label} unavailable"));
                }
            }
            let network_peak = self
                .samples
                .iter()
                .map(|row| row.network)
                .fold(0.0_f64, f64::max);
            lines.push(format!("Network peak {network_peak:.0} KB/s (sent and received). Process readings alone cannot establish the cause."));
            for mark in &self.marks {
                let row = self
                    .samples
                    .iter()
                    .min_by_key(|row| row.at.abs_diff(mark.secs))
                    .filter(|row| row.at.abs_diff(mark.secs) <= 3);
                lines.push(format!(
                    "Marked {} UTC · {}",
                    mark.format("%H:%M:%S"),
                    row.map_or_else(
                        || "No sample within three seconds.".into(),
                        Sample::describe
                    )
                ));
            }
        }
        RecordingNote {
            at: now,
            summary: lines.join("\n"),
            marks: self.marks,
            nearby: vec![],
        }
    }
}

/// Retain only events within a short window of this recording or its marks.
pub(crate) fn nearby_events(
    start: Timestamp,
    end: Timestamp,
    marks: &[Timestamp],
    events: Vec<TimelineItem>,
) -> Vec<TimelineItem> {
    events
        .into_iter()
        .filter(|event| {
            if marks.is_empty() {
                event.at.secs >= start.secs.saturating_sub(30)
                    && event.at.secs <= end.secs.saturating_add(30)
            } else {
                marks
                    .iter()
                    .any(|mark| mark.secs.abs_diff(event.at.secs) <= 30)
            }
        })
        .take(8)
        .collect()
}
