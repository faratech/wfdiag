//! One bounded numeric time window for every resource view. No process
//! inventory or device identifier is retained by the cursor or the history.
use super::performance::{ALERT_SECONDS, BUSY_PERCENT, GPU_PERCENT, LATENCY_MS, RECORD_SECONDS};
use std::collections::VecDeque;
use wfdiag_native_issues::Timestamp;
use wfdiag_native_issues::issue_detector::HIGH_USAGE_PERCENT;
pub use wfdiag_native_settings::Metric;
mod tracks;
pub use tracks::{Memory, Track};
use wfdiag_ui_core::SystemStats;

/// At one update per second, a reading older than this belongs to the
/// previous observation. The assistant and the visible graphs agree.
#[must_use]
pub fn live_age(at: i64, now: i64) -> Option<i64> {
    now.checked_sub(at).filter(|age| (0..=5).contains(age))
}

/// The volume cache updates every five seconds. Never treat a stalled
/// collector as a new volume measurement on every CPU tick.
#[must_use]
pub fn current_capacity(at: i64, now: i64) -> bool {
    at > 0
        && now
            .checked_sub(at)
            .is_some_and(|age| (0..=10).contains(&age))
}

/// Resources in their default presentation order.
pub const METRICS: [Metric; 11] = [
    Metric::Cpu,
    Metric::Memory,
    Metric::DiskBusy,
    Metric::Latency,
    Metric::DiskRead,
    Metric::DiskWrite,
    Metric::Network,
    Metric::Gpu,
    Metric::Npu,
    Metric::Storage,
    Metric::Commit,
];

#[must_use]
/// Short title shared by the chart, selector and table.
pub const fn name(m: Metric) -> &'static str {
    match m {
        Metric::Cpu => "CPU",
        Metric::Memory => "Memory",
        Metric::Storage => "Storage used",
        Metric::Network => "Network",
        Metric::Gpu => "GPU",
        Metric::Npu => "NPU",
        Metric::DiskBusy => "Disk active time",
        Metric::Latency => "Disk latency",
        Metric::DiskRead => "Disk reads",
        Metric::DiskWrite => "Disk writes",
        Metric::Commit => "Page file",
    }
}
#[must_use]
/// Display unit including spacing where needed.
pub const fn unit(m: Metric) -> &'static str {
    match m {
        Metric::Network | Metric::DiskRead | Metric::DiskWrite => " MiB/s",
        Metric::Latency => " ms",
        _ => "%",
    }
}
#[must_use]
/// Pressure guide for this axis, if the watcher defines one.
pub fn guide(m: Metric) -> Option<f64> {
    match m {
        Metric::Cpu | Metric::Memory => Some(f64::from(HIGH_USAGE_PERCENT)),
        Metric::Gpu => Some(f64::from(GPU_PERCENT)),
        Metric::DiskBusy => Some(f64::from(BUSY_PERCENT)),
        Metric::Latency => Some(f64::from(LATENCY_MS)),
        _ => None,
    }
}
#[must_use]
/// Display a measured value or explicitly state its absence.
pub fn label(m: Metric, value: Option<f64>) -> String {
    let Some(n) = value.filter(|n| valid(*n)) else {
        return "Unavailable".into();
    };
    match m {
        Metric::Network | Metric::DiskRead | Metric::DiskWrite if n > 0. && n < 0.1 => {
            format!("{:.2} KiB/s", n * 1024.)
        }
        Metric::Latency if n > 0. && n < 1. => format!("{n:.3} ms"),
        _ => format!("{n:.1}{}", unit(m)),
    }
}
#[must_use]
/// UTC time of day for the selected capture.
pub fn time(at: i64) -> String {
    Timestamp::from_secs(at).format("%H:%M:%S")
}

#[derive(Default, Clone, Debug, PartialEq)]
/// One compact numeric observation, excluding application identities.
pub struct Sample {
    /// Process-local monotone identity of the fast counters.
    pub capture_id: u64,
    /// Observation time in Unix seconds.
    pub timestamp: i64,
    accelerators: std::sync::Arc<[wfdiag_ui_core::AcceleratorSample]>,
    cpu: Option<f64>,
    logical: Option<std::sync::Arc<[f32]>>,
    memory: Option<f64>,
    storage: Option<f64>,
    capacity_time: Option<i64>,
    used_bytes: Option<(u64, u64)>,
    commit: Option<f64>,
    busy: Option<f64>,
    reads: Option<f64>,
    writes: Option<f64>,
    latency: Option<f64>,
    gpu: Option<f64>,
    npu: Option<f64>,
    send: Option<f64>,
    receive: Option<f64>,
    memory_used: f64,
    memory_available: f64,
    memory_total: f64,
    swap_used: f64,
    swap_total: f64,
    gpu_memory: (f64, f64),
    npu_memory: (f64, f64),
    cpu_frequency: u64,
    break_before: bool,
}
fn usage(v: f32) -> Option<f64> {
    (0.0..=100.0).contains(&v).then(|| f64::from(v))
}
fn valid(n: f64) -> bool {
    n.is_finite() && n >= 0.
}
impl From<&SystemStats> for Sample {
    fn from(s: &SystemStats) -> Self {
        let totals = s
            .disks
            .iter()
            .try_fold((0_u64, 0_u64), |(used, total), d| {
                if d.capacity_bytes == 0 {
                    return None;
                }
                Some((
                    used.checked_add(d.capacity_bytes.checked_sub(d.free_bytes)?)?,
                    total.checked_add(d.capacity_bytes)?,
                ))
            })
            .filter(|(_, total)| *total > 0);
        Self {
            capture_id: s.capture_id,
            timestamp: s.timestamp,
            break_before: false,
            accelerators: std::sync::Arc::clone(&s.accelerators),
            cpu: usage(s.cpu_utilization).filter(|_| !s.cpu_unavailable),
            logical: (s.per_cpu_available
                && !s.cpu_unavailable
                && (1..=1024).contains(&s.per_cpu_utilization.len())
                && s.per_cpu_utilization
                    .iter()
                    .all(|n| (0.0..=100.).contains(n)))
            .then(|| std::sync::Arc::from(s.per_cpu_utilization.as_slice())),
            cpu_frequency: s.cpu_frequency,
            memory: usage(s.memory_utilization)
                .filter(|_| s.memory_total_gb > 0. && s.memory_total_gb.is_finite()),
            memory_used: s.memory_used_gb,
            memory_available: s.memory_available_gb,
            memory_total: s.memory_total_gb,
            swap_used: s.swap_used_gb,
            swap_total: s.swap_total_gb,
            commit: usage(s.swap_utilization)
                .filter(|_| s.swap_total_gb > 0. && s.swap_total_gb.is_finite()),
            busy: s.disk_busy_percent.and_then(usage),
            reads: s.disk_read_bps.filter(|n| valid(*n)),
            writes: s.disk_write_bps.filter(|n| valid(*n)),
            latency: s
                .disk_latency_ms
                .filter(|x| x.is_finite() && *x >= 0.)
                .map(f64::from),
            storage: usage(s.storage_used_percent).filter(|p| {
                (totals.is_some() || *p > 0.)
                    && s.disks
                        .iter()
                        .all(|d| current_capacity(d.observed_at, s.timestamp))
            }),
            capacity_time: s
                .disks
                .iter()
                .map(|d| d.observed_at)
                .min()
                .filter(|at| *at > 0),
            used_bytes: totals,
            send: (!s.network_unavailable && valid(s.network_upload_kb))
                .then_some(s.network_upload_kb),
            receive: (!s.network_unavailable && valid(s.network_download_kb))
                .then_some(s.network_download_kb),
            gpu: s
                .gpu_utilization
                .filter(|_| s.gpu_available)
                .and_then(usage),
            npu: s
                .npu_utilization
                .filter(|_| s.npu_available)
                .and_then(usage),
            gpu_memory: (s.gpu_memory_used_mb, s.gpu_memory_total_mb),
            npu_memory: (s.npu_memory_used_mb, s.npu_memory_total_mb),
        }
    }
}
impl Sample {
    /// Independent processor observations. An averaged fallback is never
    /// broken down into invented processor measurements.
    #[must_use]
    pub fn processors(&self) -> Option<&[f32]> {
        self.logical.as_deref()
    }
    /// Used / available accelerator memory, when the driver reports both.
    #[must_use]
    pub fn accelerator_memory(&self, m: Metric) -> Option<(f64, f64)> {
        self.value(m)?;
        let (used, total) = match m {
            Metric::Gpu => self.gpu_memory,
            Metric::Npu => self.npu_memory,
            _ => return None,
        };
        (valid(used) && valid(total) && total > 0. && used <= total).then_some((used, total))
    }
    /// Upload and download in the collector's native KiB/s.
    #[must_use]
    pub fn network(&self) -> Option<(f64, f64)> {
        Some((self.send?, self.receive?))
    }
    #[must_use]
    /// Value in the plotted unit. Missing counters have no value.
    pub fn value(&self, m: Metric) -> Option<f64> {
        match m {
            Metric::Cpu => self.cpu,
            Metric::Memory => self.memory,
            Metric::Storage => self.storage,
            Metric::Commit => self.commit,
            Metric::Network => Some((self.send? + self.receive?) / 1024.).filter(|x| x.is_finite()),
            Metric::Gpu => self.gpu,
            Metric::Npu => self.npu,
            Metric::DiskBusy => self.busy,
            Metric::DiskRead => self.reads.map(|n| n / 1_048_576.),
            Metric::DiskWrite => self.writes.map(|n| n / 1_048_576.),
            Metric::Latency => self.latency,
        }
    }
    #[must_use]
    /// Additional measured values and scope for an exact-value row.
    pub fn detail(&self, m: Metric) -> String {
        let Some(n) = self.value(m) else {
            return "No usable sample".into();
        };
        match m {
            Metric::Cpu if self.cpu_frequency > 0 => {
                format!("{} MHz · {n:.2}%", self.cpu_frequency)
            }
            Metric::Memory => format!("{:.3} / {:.3} GiB", self.memory_used, self.memory_total),
            Metric::Commit => format!("{:.3} / {:.3} GiB", self.swap_used, self.swap_total),
            Metric::Storage => {
                let when = self.capacity_time.map_or_else(String::new, |at| {
                    format!(" · volume sample {} UTC", time(at))
                });
                self.used_bytes.map_or_else(
                    || format!("Combined volume capacity{when}"),
                    |(used, total)| format!("{used} / {total} B{when}"),
                )
            }
            Metric::DiskBusy => format!("{n:.2}% · all physical disks"),
            Metric::Latency => format!("{n:.3} ms per transfer · all disks"),
            Metric::DiskRead | Metric::DiskWrite => {
                format!("{:.2} B/s · all physical disks", n * 1_048_576.)
            }
            Metric::Network => format!(
                "↑ {:.2} · ↓ {:.2} KiB/s",
                self.send.unwrap_or_default(),
                self.receive.unwrap_or_default()
            ),
            Metric::Gpu | Metric::Npu => {
                let (used, total) = if m == Metric::Gpu {
                    self.gpu_memory
                } else {
                    self.npu_memory
                };
                if valid(used) && valid(total) && total > 0. {
                    format!("{used:.1} / {total:.1} MiB")
                } else {
                    format!("{n:.2}% utilization")
                }
            }
            Metric::Cpu => format!("{n:.2}{}", unit(m)),
        }
    }

    /// The selectable numeric view preserves the source precision even when
    /// the chart uses a shorter, rounded label.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)] // Restore the counter's original f32 precision.
    pub fn exact(&self, metric: Metric) -> Option<String> {
        let value = self.value(metric)?;
        let gib = 1_073_741_824.;
        let raw = match metric {
            Metric::DiskRead => format!("{} B/s", self.reads?),
            Metric::DiskWrite => format!("{} B/s", self.writes?),
            Metric::Network => format!(
                "Sent {} KiB/s · Received {} KiB/s",
                self.send?, self.receive?
            ),
            Metric::Memory | Metric::Commit => {
                let (used, total) = if metric == Metric::Memory {
                    (self.memory_used, self.memory_total)
                } else {
                    (self.swap_used, self.swap_total)
                };
                format!(
                    "{:.0} / {:.0} B · {}%",
                    used * gib,
                    total * gib,
                    value as f32
                )
            }
            Metric::Storage => format!("{} · {}%", self.detail(metric), value as f32),
            _ => format!("{}{}", value as f32, unit(metric)),
        };
        Some(raw)
    }
}

#[derive(Debug, Default)]
/// Bounded, in-memory activity series.
pub struct History {
    /// Ordered from oldest to newest.
    pub samples: VecDeque<Sample>,
    interrupted: bool,
}

impl History {
    /// Break the trace even if a pause lasted less than a second.
    pub fn interrupt(&mut self) {
        self.interrupted = true;
    }
    /// Accept a fresh sample or refresh the slow fields of a cached sample.
    pub fn push_stats(&mut self, stats: &SystemStats) {
        let mut sample = Sample::from(stats);
        if let Some(last) = self.samples.back() {
            if sample.capture_id != 0 && sample.capture_id <= last.capture_id {
                // A slow field can arrive after a later CPU frame. Replace
                // only a point from that capture, within the retained span.
                if let Some(same) = self.samples.iter_mut().rev().find(|old| {
                    old.capture_id == sample.capture_id && old.timestamp == sample.timestamp
                }) {
                    sample.break_before = same.break_before;
                    *same = sample;
                }
                return;
            }
            if sample.timestamp < last.timestamp {
                self.samples.clear();
            }
        }
        sample.break_before = std::mem::take(&mut self.interrupted);
        let at = sample.timestamp;
        self.samples.push_back(sample);
        // Allow a short burst of distinct same-second samples while keeping
        // both a time limit and a hard count bound for a stopped clock.
        while self.samples.len() > 2 * RECORD_SECONDS + 1
            || self
                .samples
                .front()
                .is_some_and(|s| at.saturating_sub(s.timestamp) > 120)
        {
            self.samples.pop_front();
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
/// Length of the visible time axis.
pub enum Window {
    /// Last thirty seconds.
    Short,
    #[default]
    /// Last minute.
    Minute,
    /// Full two-minute buffer.
    TwoMinutes,
}
impl Window {
    /// Available time ranges.
    pub const ALL: [Self; 3] = [Self::Short, Self::Minute, Self::TwoMinutes];
    #[must_use]
    /// Length in seconds.
    pub const fn seconds(self) -> u32 {
        match self {
            Self::Short => 30,
            Self::Minute => 60,
            Self::TwoMinutes => 120,
        }
    }
    #[must_use]
    /// Short, stable label for the range selector.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Short => "30s",
            Self::Minute => "60s",
            Self::TwoMinutes => "2m",
        }
    }
}

/// Captured hit target. An incoming tick between rendering and dispatch
/// cannot shift the selected time or choose a different capture.
#[derive(Clone, Copy, Debug)]
pub struct Moment {
    /// UTC second represented by the source.
    pub at: i64,
    occurrence: Option<usize>,
}
impl Moment {
    /// A marked instant can lie in a gap.
    #[must_use]
    pub fn at(at: i64) -> Self {
        Self {
            at,
            occurrence: None,
        }
    }
    /// Map the pointer or keyboard offset on the displayed axis.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn on_axis(end: i64, span: u32, seconds: f64) -> Self {
        let age = f64::from(span) - seconds.round().clamp(0., f64::from(span));
        Self::at(end.saturating_sub(age as i64))
    }
}

/// Descriptive statistics for measured observations within one visible window.
#[derive(Clone, Copy, Debug)]
pub struct Statistics {
    /// Number of usable observations. Missing counters never enter the mean.
    pub count: u32,
    /// Arithmetic mean in the axis unit.
    pub mean: f64,
    /// Largest actual observation and its time.
    pub peak: f64,
    /// Jump target for the peak, including same-second captures.
    pub moment: Moment,
}

#[derive(Debug, Default, Clone)]
/// Shared cursor for a set of time-aligned graphs.
pub struct Cursor {
    /// Explicit metric override until the user switches surfaces.
    pub metric: Option<Metric>,
    /// Selected display range.
    pub window: Window,
    /// Local override of the initial numbers preference.
    pub detailed: Option<bool>,
    pin: Option<(std::sync::Arc<History>, i64)>,
    occurrence: Option<usize>,
}
impl Cursor {
    #[must_use]
    /// Whether the selected instant is independent of new arrivals.
    pub const fn pinned(&self) -> bool {
        self.pin.is_some()
    }
    /// Return to the most recent observation.
    pub fn release(&mut self) {
        self.pin = None;
        self.occurrence = None;
    }
    /// Change the visible extent while preserving a pin.
    pub fn select_range(&mut self, window: Window) {
        self.window = window;
    }
    /// The slider measures real seconds including gaps. It cannot silently
    /// select a different observation when the chosen second is missing.
    pub fn select(&mut self, history: &History, offset: f64) {
        if !offset.is_finite() {
            return;
        }
        let Some(end) = self.end(history) else {
            return;
        };
        self.pin_moment(history, Moment::on_axis(end, self.window.seconds(), offset));
    }
    /// Hold the current window and inspect a specific observed instant.
    pub fn pin_moment(&mut self, history: &History, moment: Moment) {
        if self.visible(history).samples.is_empty() {
            return;
        }
        self.occurrence = moment.occurrence;
        let t = moment.at;
        if let Some((_, at)) = &mut self.pin {
            *at = t;
        } else {
            self.pin = Some((
                std::sync::Arc::new(History {
                    samples: history.samples.clone(),
                    interrupted: false,
                }),
                t,
            ));
        }
    }
    fn visible<'a>(&'a self, h: &'a History) -> &'a History {
        self.pin.as_ref().map_or(h, |(f, _)| f.as_ref())
    }
    #[must_use]
    /// Selected instant, even if it lies inside a missing interval.
    pub fn selected_time(&self, h: &History) -> Option<i64> {
        self.pin
            .as_ref()
            .map(|(_, t)| *t)
            .or_else(|| h.samples.back().map(|p| p.timestamp))
    }
    /// Preserve the specific capture currently represented by the readout.
    #[must_use]
    pub fn selected_moment(&self, h: &History) -> Option<Moment> {
        Some(Moment {
            at: self.selected_time(h)?,
            occurrence: self.position(h).map(|(i, _)| i),
        })
    }
    #[must_use]
    /// Rightmost visible second, keeping a pin in range.
    pub fn end(&self, h: &History) -> Option<i64> {
        let last = self.visible(h).samples.back()?.timestamp;
        let t = self.selected_time(h)?;
        Some(last.min(t.saturating_add(i64::from(self.window.seconds()))))
    }
    #[must_use]
    /// Position in seconds from the left edge of the plot.
    pub fn offset(&self, h: &History) -> u32 {
        let age = self
            .end(h)
            .unwrap_or_default()
            .saturating_sub(self.selected_time(h).unwrap_or_default());
        self.window
            .seconds()
            .saturating_sub(u32::try_from(age).unwrap_or_default())
    }
    #[must_use]
    /// Exact observation, if any, at the cursor.
    pub fn selected<'a>(&'a self, h: &'a History) -> Option<&'a Sample> {
        let at = self.selected_time(h)?;
        let mut rows = self.visible(h).samples.iter().filter(|s| s.timestamp == at);
        match self.occurrence {
            Some(i) => rows.nth(i),
            None => rows.next_back(),
        }
    }
    /// Index and count of observations at the selected second, in capture order.
    #[must_use]
    pub fn position(&self, h: &History) -> Option<(usize, usize)> {
        let at = self.selected_time(h)?;
        let count = self
            .visible(h)
            .samples
            .iter()
            .filter(|s| s.timestamp == at)
            .count();
        Some((self.occurrence.unwrap_or(count.checked_sub(1)?), count))
    }
    /// Cycle through true same-second observations while keeping the axis fixed.
    pub fn next_observation(&mut self, h: &History) {
        if let Some((i, count)) = self.position(h).filter(|(_, count)| *count > 1) {
            if !self.pinned() {
                self.select(h, f64::from(self.window.seconds()));
            }
            self.occurrence = Some((i + 1) % count);
        }
    }
    /// Signals with any reading on the visible time axis, including a held
    /// snapshot. A new GPU sample must not change the contents of a pin.
    #[must_use]
    pub fn contains(&self, h: &History, metric: Metric) -> bool {
        self.visible(h)
            .samples
            .iter()
            .any(|s| s.value(metric).is_some())
    }
    /// Peak and mean use this graph's exact range and held history. Prefer
    /// the most recent peak when a resource remains at the same level.
    #[must_use]
    pub fn statistics(&self, h: &History, metric: Metric) -> Option<Statistics> {
        let end = self.end(h)?;
        let first = end.saturating_sub(i64::from(self.window.seconds()));
        let mut out = None;
        let mut last = None;
        let mut occurrence = 0;
        for sample in self
            .visible(h)
            .samples
            .iter()
            .filter(|s| (first..=end).contains(&s.timestamp))
        {
            if last == Some(sample.timestamp) {
                occurrence += 1;
            } else {
                occurrence = 0;
            }
            last = Some(sample.timestamp);
            let Some(n) = sample.value(metric) else {
                continue;
            };
            let moment = Moment {
                at: sample.timestamp,
                occurrence: Some(occurrence),
            };
            let stats = out.get_or_insert(Statistics {
                count: 0,
                peak: n,
                mean: n,
                moment,
            });
            stats.count += 1;
            stats.mean += (n - stats.mean) / f64::from(stats.count);
            if n >= stats.peak {
                stats.peak = n;
                stats.moment = moment;
            }
        }
        out
    }
    #[must_use]
    /// Whether this resource crossed the watcher's consecutive-sample threshold.
    pub fn sustained(&self, h: &History, m: Metric) -> bool {
        self.high_samples(h, m) >= usize::from(ALERT_SECONDS)
    }
    /// Distinct consecutive high samples through the chosen instant.
    /// Repeated captures in one second do not lengthen a streak.
    #[must_use]
    pub fn high_samples(&self, h: &History, m: Metric) -> usize {
        let Some(mut t) = self.selected_time(h) else {
            return 0;
        };
        let mut count = 0;
        let selected = self.selected(h);
        for sample in self
            .visible(h)
            .samples
            .iter()
            .rev()
            .skip_while(|s| !selected.is_some_and(|p| std::ptr::eq(p, *s)))
        {
            if sample.timestamp > t {
                if sample.break_before {
                    break;
                }
                continue;
            }
            if sample.timestamp != t
                || !guide(m)
                    .zip(sample.value(m))
                    .is_some_and(|(limit, n)| n >= limit)
            {
                break;
            }
            count += 1;
            if sample.break_before {
                break;
            }
            t = t.saturating_sub(1);
        }
        count
    }
    /// Project user marks onto the same absolute time base as samples,
    /// never clamping older marks into the new window.
    #[must_use]
    pub fn marks(&self, h: &History, times: &[Timestamp]) -> Vec<(u32, i64)> {
        let Some(end) = self.end(h) else {
            return vec![];
        };
        let span = self.window.seconds();
        times
            .iter()
            .filter_map(|at| {
                let age = u32::try_from(end.checked_sub(at.secs)?).ok()?;
                Some((span.checked_sub(age)?, at.secs))
            })
            .collect()
    }
    #[must_use]
    /// Evaluate geometry inputs for the selected range and time.
    pub fn trace(&self, h: &History, metric: Metric) -> Trace {
        self.series(h, metric, |s| s.value(metric))
    }
    /// Network directions share both the time axis and a common rate ceiling.
    #[must_use]
    pub fn network_traces(&self, h: &History) -> [Trace; 2] {
        let mut tx = self.series(h, Metric::Network, |s| s.send);
        let mut rx = self.series(h, Metric::Network, |s| s.receive);
        tx.ceiling = tx.ceiling.max(rx.ceiling);
        rx.ceiling = tx.ceiling;
        [tx, rx]
    }
    fn series(
        &self,
        h: &History,
        metric: Metric,
        measure: impl Fn(&Sample) -> Option<f64>,
    ) -> Trace {
        let mut out = Trace {
            points: Vec::new(),
            ceiling: 100.,
            cursor: None,
        };
        let Some(end) = self.end(h) else { return out };
        let span = self.window.seconds();
        let range = f64::from(span);
        let mut last = None;
        let mut peak = 0.0_f64;
        for s in
            self.visible(h).samples.iter().filter(|s| {
                s.timestamp <= end && s.timestamp >= end.saturating_sub(i64::from(span))
            })
        {
            let age = u32::try_from(end - s.timestamp).unwrap_or(0);
            let x = 1. - f64::from(age) / range;
            if s.break_before || last.is_some_and(|t| s.timestamp.saturating_sub(t) > 1) {
                out.points.push((x, None));
            }
            let value = measure(s);
            peak = peak.max(value.unwrap_or_default());
            out.points.push((x, value));
            last = Some(s.timestamp);
        }
        if self.pinned() {
            out.cursor = Some(f64::from(self.offset(h)) / range);
        }
        out.ceiling = match metric {
            Metric::Network | Metric::Latency | Metric::DiskRead | Metric::DiskWrite => {
                nice_scale(peak.max(0.1))
            }
            _ => 100.,
        };
        out
    }
}

/// Use a stable 1/2/5 scale. Flat or idle periods retain a visible axis.
fn nice_scale(n: f64) -> f64 {
    let decade = 10f64.powf(n.log10().floor());
    [1., 2., 5., 10.]
        .into_iter()
        .map(|s| s * decade)
        .find(|v| v.is_finite() && *v >= n)
        .unwrap_or(n)
}
/// Aligned data in display units with explicit breaks.
#[derive(Debug)]
pub struct Trace {
    /// Relative horizontal position and optional measurement.
    pub points: Vec<(f64, Option<f64>)>,
    /// Upper bound of the vertical axis.
    pub ceiling: f64,
    /// Relative position of the pinned time.
    pub cursor: Option<f64>,
}
impl Trace {
    #[must_use]
    /// Upper, middle and lower labels for this axis.
    pub fn scale(&self) -> [String; 3] {
        [self.ceiling, self.ceiling / 2., 0.].map(|n| {
            if n.fract() == 0. {
                format!("{n:.0}")
            } else {
                format!("{n:.2}")
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stats(id: u64, at: i64) -> SystemStats {
        SystemStats {
            capture_id: id,
            timestamp: at,
            cpu_utilization: 35.5,
            memory_total_gb: 8.,
            disk_busy_percent: Some(95.),
            ..SystemStats::default()
        }
    }
    #[test]
    fn jumping_to_the_peak_uses_the_exact_capture_even_if_a_new_tick_arrives() {
        let mut h = History::default();
        let mut c = Cursor::default();
        for (id, at, n) in [
            (1, 1, Some(99.)),
            (2, 70, Some(90.)),
            (3, 70, None),
            (4, 70, Some(30.)),
            (5, 71, Some(0.)),
        ] {
            let mut sample = stats(id, at);
            sample.disk_latency_ms = n;
            h.push_stats(&sample);
        }
        let stat = c.statistics(&h, Metric::Latency).unwrap();
        assert_eq!(stat.count, 3);
        assert_eq!(stat.mean.to_bits(), 40_f64.to_bits());
        assert_eq!(stat.peak.to_bits(), 90_f64.to_bits());
        h.push_stats(&stats(6, 72));
        c.pin_moment(&h, stat.moment);
        assert_eq!(c.selected(&h).unwrap().capture_id, 2);
        c.release();
        c.pin_moment(&h, Moment::on_axis(71, 60, 60.));
        assert_eq!(c.selected(&h).unwrap().capture_id, 5);
        assert_eq!(
            c.selected(&h).unwrap().exact(Metric::Latency).as_deref(),
            Some("0 ms")
        );
        assert!(c.statistics(&h, Metric::Npu).is_none());
    }
    #[test]
    fn individual_and_directional_readings_are_real_and_share_the_held_time() {
        let mut h = History::default();
        let mut c = Cursor::default();
        let mut frame = stats(1, 50);
        frame.per_cpu_utilization = vec![35.5, 35.5];
        assert!(Sample::from(&frame).processors().is_none());
        frame.per_cpu_available = true;
        frame.per_cpu_utilization = vec![10., 61.];
        frame.network_upload_kb = 7.;
        frame.network_download_kb = 89.;
        h.push_stats(&frame);
        c.select(&h, 60.);
        frame.capture_id = 2;
        frame.timestamp = 51;
        frame.per_cpu_utilization[0] = f32::NAN;
        frame.network_download_kb = 900.;
        h.push_stats(&frame);
        assert_eq!(
            c.selected(&h).unwrap().processors(),
            Some([10., 61.].as_slice())
        );
        let [up, down] = c.network_traces(&h);
        assert_eq!(up.ceiling.to_bits(), down.ceiling.to_bits());
        assert_eq!(up.points, [(1., Some(7.))]);
        assert_eq!(down.points, [(1., Some(89.))]);
        c.release();
        assert!(c.selected(&h).unwrap().processors().is_none());
    }
    #[test]
    fn physical_io_rates_are_distinct_from_capacity_and_process_totals() {
        let mut s = stats(1, 1);
        s.disk_read_bytes = 888_888;
        s.disk_write_bytes = 777_777;
        s.storage_used_percent = 90.;
        let a = Sample::from(&s);
        assert_eq!(a.value(Metric::DiskRead), None);
        assert_eq!(a.value(Metric::DiskWrite), None);
        assert_eq!(a.value(Metric::Storage), Some(90.));
        s.disk_read_bps = Some(1_572_864.);
        s.disk_write_bps = Some(0.);
        let b = Sample::from(&s);
        assert_eq!(b.value(Metric::DiskRead), Some(1.5));
        assert_eq!(b.value(Metric::DiskWrite), Some(0.));
        assert_eq!(
            b.detail(Metric::DiskRead),
            "1572864.00 B/s · all physical disks"
        );
        s.disk_read_bps = Some(f64::NAN);
        assert!(Sample::from(&s).value(Metric::DiskRead).is_none());
    }
    #[test]
    fn stale_and_future_observations_are_never_declared_live() {
        assert_eq!(live_age(10, 15), Some(5));
        assert_eq!(live_age(10, 16), None);
        assert_eq!(live_age(11, 10), None);
        assert_eq!(live_age(i64::MIN, i64::MAX), None);
        assert!(current_capacity(10, 20));
        assert!(!current_capacity(10, 21));
        assert!(!current_capacity(0, 1));
    }
    #[test]
    fn late_data_replaces_one_point_and_a_pin_survives_eviction() {
        let mut h = History::default();
        let mut c = Cursor::default();
        let mut s = stats(1, 1000);
        h.push_stats(&s);
        s.disk_latency_ms = Some(42.);
        h.push_stats(&s);
        assert_eq!(h.samples.len(), 1);
        h.push_stats(&stats(2, 1000));
        assert_eq!(h.samples.len(), 2);
        c.select(&h, 60.);
        for i in 1..=250 {
            h.push_stats(&stats(i + 2, 1000 + i64::try_from(i).unwrap()));
        }
        assert_eq!(c.selected_time(&h), Some(1000));
        assert_eq!(h.samples.len(), 121);
        c.release();
        assert_eq!(c.selected_time(&h), Some(1250));
    }
    #[test]
    fn slow_fields_update_their_capture_even_after_a_later_tick() {
        let mut h = History::default();
        let mut a = stats(1, 101);
        h.push_stats(&a);
        h.push_stats(&stats(2, 101));
        h.push_stats(&stats(3, 102));
        a.disk_latency_ms = Some(0.31);
        h.push_stats(&a);
        let mut c = Cursor::default();
        assert_eq!(
            c.trace(&h, Metric::Latency).ceiling.to_bits(),
            0.5_f64.to_bits()
        );
        c.select(&h, 59.);
        assert_eq!(c.position(&h), Some((1, 2)));
        assert_eq!(c.selected(&h).unwrap().capture_id, 2);
        c.next_observation(&h);
        assert_eq!(c.selected(&h).unwrap().capture_id, 1);
        assert_eq!(
            c.selected(&h).unwrap().value(Metric::Latency),
            Some(f64::from(0.31_f32))
        );
        assert_eq!(label(Metric::Latency, Some(0.032)), "0.032 ms");
        c.release();
        assert_eq!(c.selected(&h).unwrap().capture_id, 3);
        assert_eq!(h.samples.len(), 3);
        a.timestamp = 105;
        h.push_stats(&a);
        assert_eq!(h.samples[0].timestamp, 101);
    }
    #[test]
    fn frozen_readings_keep_their_own_resources_and_unit_scale() {
        let mut h = History::default();
        let mut c = Cursor::default();
        let mut s = stats(1, 1);
        s.network_upload_kb = 12.5;
        h.push_stats(&s);
        c.select(&h, 60.);
        let mut second = stats(2, 2);
        second.gpu_available = true;
        second.gpu_utilization = Some(50.);
        h.push_stats(&second);
        assert!(!c.contains(&h, Metric::Gpu));
        assert_eq!(
            label(
                Metric::Network,
                c.selected(&h).unwrap().value(Metric::Network)
            ),
            "12.50 KiB/s"
        );
        c.release();
        assert!(c.contains(&h, Metric::Gpu));
    }
    #[test]
    fn missing_points_and_pause_leave_gaps() {
        let mut h = History::default();
        let mut c = Cursor::default();
        h.push_stats(&stats(1, 130));
        h.push_stats(&stats(2, 133));
        h.interrupt();
        h.push_stats(&stats(3, 134));
        assert_eq!(
            c.trace(&h, Metric::Cpu)
                .points
                .iter()
                .filter(|(_, n)| n.is_none())
                .count(),
            2
        );
        c.select(&h, 58.);
        assert!(c.selected(&h).is_none());
        c.select_range(Window::Short);
        assert_eq!(c.selected_time(&h), Some(132));
        assert!(c.selected(&h).is_none());
    }
    #[test]
    fn unknown_telemetry_is_distinct_from_a_measured_zero() {
        let mut s = stats(1, 100);
        s.network_unavailable = true;
        s.cpu_unavailable = true;
        let sample = Sample::from(&s);
        for m in [
            Metric::Network,
            Metric::Gpu,
            Metric::Npu,
            Metric::Cpu,
            Metric::Storage,
            Metric::Latency,
            Metric::Commit,
        ] {
            assert!(sample.value(m).is_none());
        }
        s.network_unavailable = false;
        s.disk_latency_ms = Some(0.);
        assert_eq!(Sample::from(&s).value(Metric::Latency), Some(0.));
        assert_eq!(Sample::from(&s).value(Metric::Network), Some(0.));
        s.disk_busy_percent = Some(f32::NAN);
        assert_eq!(Sample::from(&s).value(Metric::DiskBusy), None);
    }
    #[test]
    fn sustained_needs_fifteen_distinct_consecutive_observations() {
        let mut h = History::default();
        let c = Cursor::default();
        for t in 1..=14 {
            h.push_stats(&stats(t, i64::try_from(t).unwrap()));
        }
        assert!(!c.sustained(&h, Metric::DiskBusy));
        h.push_stats(&stats(15, 15));
        assert!(c.sustained(&h, Metric::DiskBusy));
        assert_eq!(c.high_samples(&h, Metric::DiskBusy), 15);
        h.push_stats(&stats(16, 17));
        assert!(!c.sustained(&h, Metric::DiskBusy));
        assert_eq!(c.high_samples(&h, Metric::DiskBusy), 1);
    }
    #[test]
    fn marks_use_exact_times_behind_a_pin_even_when_the_sample_is_missing() {
        let mut h = History::default();
        let mut c = Cursor::default();
        h.push_stats(&stats(1, 100));
        h.push_stats(&stats(2, 105));
        let times = [44, 45, 102, 105, 106].map(Timestamp::from_secs);
        assert_eq!(c.marks(&h, &times), [(0, 45), (57, 102), (60, 105)]);
        c.select(&h, 57.);
        h.push_stats(&stats(3, 150));
        assert!(c.selected(&h).is_none());
        assert_eq!(c.marks(&h, &times), [(0, 45), (57, 102), (60, 105)]);
        c.release();
        assert_eq!(c.marks(&h, &times), [(12, 102), (15, 105), (16, 106)]);
    }
}
