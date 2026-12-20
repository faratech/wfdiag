//! One selected process lifetime sampled from pages already received. No
//! extra process queries, name-based joins or persisted process traces.
use super::telemetry::{Trace, time};
use crate::ports::monitor::{ProcessPage, ProcessRow};
use std::collections::VecDeque;

/// Resource on the process detail graph.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Resource {
    /// Share of system CPU time.
    #[default]
    Cpu,
    /// Working set as a percentage of physical memory.
    Memory,
    /// I/O read rate over the measured interval.
    Read,
    /// I/O write rate over the measured interval.
    Write,
    /// Threads active in this process.
    Threads,
    /// Handles owned by this process.
    Handles,
}
impl Resource {
    /// Display order.
    pub const ALL: [Self; 6] = [
        Self::Cpu,
        Self::Memory,
        Self::Read,
        Self::Write,
        Self::Threads,
        Self::Handles,
    ];
    /// Compact name for native controls.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "RAM",
            Self::Read => "Read",
            Self::Write => "Write",
            Self::Threads => "Threads",
            Self::Handles => "Handles",
        }
    }
    const fn percent(self) -> bool {
        matches!(self, Self::Cpu | Self::Memory)
    }
}
#[derive(Clone, Copy, Debug)]
struct Point {
    at: i64,
    cpu: f32,
    memory: f32,
    read: u64,
    written: u64,
    threads: u32,
    handles: u32,
}
impl Point {
    fn new(at: i64, r: &ProcessRow) -> Self {
        Self {
            at,
            cpu: r.cpu_percent,
            memory: r.memory_percent,
            read: r.io_read_bytes,
            written: r.io_write_bytes,
            threads: r.thread_count,
            handles: r.handle_count,
        }
    }
    #[allow(clippy::cast_precision_loss)] // Rate is a display ratio. Totals stay u64.
    fn value(self, m: Resource, previous: Option<Self>) -> Option<f64> {
        let n = match m {
            Resource::Cpu => f64::from(self.cpu),
            Resource::Memory => f64::from(self.memory),
            Resource::Threads => f64::from(self.threads),
            Resource::Handles => f64::from(self.handles),
            Resource::Read | Resource::Write => {
                let before = previous?;
                let elapsed = self.at.checked_sub(before.at)?;
                if !(1..=4).contains(&elapsed) {
                    return None;
                }
                let bytes = if m == Resource::Read {
                    self.read.checked_sub(before.read)?
                } else {
                    self.written.checked_sub(before.written)?
                };
                bytes as f64 / elapsed as f64 / 1024.
            }
        };
        (n.is_finite() && n >= 0. && (!m.percent() || n <= 100.)).then_some(n)
    }
}
/// Small, volatile series for a single selected PID and exact creation time.
#[derive(Default, Debug)]
pub struct Activity {
    identity: Option<(u32, i64)>,
    samples: VecDeque<Point>,
    held: Option<(VecDeque<Point>, i64)>,
}
impl Activity {
    /// A missing lifetime or missing row invalidates the whole selection.
    pub fn observe(&mut self, selection: Option<(u32, i64)>, page: Option<&ProcessPage>) {
        let Some((identity, page, row)) = selection.zip(page).and_then(|((pid, ticks), page)| {
            let row = page
                .items
                .iter()
                .find(|r| r.pid == pid && ticks > 0 && r.creation_ticks == ticks)?;
            Some(((pid, ticks), page, row))
        }) else {
            *self = Self::default();
            return;
        };
        if self.identity != Some(identity)
            || self.samples.back().is_some_and(|s| s.at > page.captured_at)
        {
            self.samples.clear();
            self.held = None;
            self.identity = Some(identity);
        }
        let at = page.captured_at;
        if at <= 0 {
            return;
        }
        if self.samples.back().is_some_and(|s| s.at == at) {
            self.samples.pop_back();
        }
        self.samples.push_back(Point::new(at, row));
        while self
            .samples
            .front()
            .is_some_and(|s| at.saturating_sub(s.at) > 60)
        {
            self.samples.pop_front();
        }
    }

    /// Hold an observed interval without holding a process object. A late
    /// callback from another process lifetime cannot select a data point.
    pub fn select(&mut self, pid: u32, ticks: i64, at: Option<i64>) {
        if self.identity != Some((pid, ticks)) {
            return;
        }
        if let Some(at) = at {
            let Some(end) = self.end() else { return };
            if !(end.saturating_sub(60)..=end).contains(&at) {
                return;
            }
            if let Some((_, position)) = &mut self.held {
                *position = at;
            } else {
                self.held = Some((self.samples.clone(), at));
            }
        } else {
            self.held = None;
        }
    }
    /// End of the displayed window, using the stored frame when pinned.
    #[must_use]
    pub fn end(&self) -> Option<i64> {
        self.visible().back().map(|p| p.at)
    }
    fn visible(&self) -> &VecDeque<Point> {
        self.held
            .as_ref()
            .map_or(&self.samples, |(frames, _)| frames)
    }
    /// Graph of the current process only, with unavailable rates left blank.
    #[must_use]
    pub fn plot(&self, pid: u32, ticks: i64, m: Resource) -> Option<(Trace, String)> {
        if self.identity != Some((pid, ticks)) {
            return None;
        }
        let end = self.end()?;
        let at = self.held.as_ref().map_or(end, |(_, at)| *at);
        let mut peak = if m.percent() { 100. } else { 1. };
        let mut points = Vec::new();
        let mut previous: Option<Point> = None;
        let mut selected = None;
        for sample in self.visible() {
            let age = u32::try_from(end.saturating_sub(sample.at)).ok()?;
            let x = 1. - f64::from(age) / 60.;
            if previous.is_some_and(|p| sample.at - p.at > 4) {
                points.push((x, None));
            }
            let value = sample.value(m, previous);
            if let Some(n) = value {
                peak = f64::max(peak, n);
            }
            if sample.at == at {
                selected = Some((sample, value));
            }
            points.push((x, value));
            previous = Some(*sample);
        }
        let value = selected.and_then(|(_, v)| v).map_or_else(
            || {
                if self.held.is_some() {
                    "No reading at this time".into()
                } else {
                    "Waiting for another sample".into()
                }
            },
            |n| match m {
                Resource::Cpu | Resource::Memory => format!("{n:.2}%"),
                Resource::Read | Resource::Write => format!("{n:.2} KiB/s"),
                Resource::Threads | Resource::Handles => format!("{n:.0}"),
            },
        );
        let suffix = match (m, selected) {
            (Resource::Read, Some((point, _))) => format!(" · {} B read in total", point.read),
            (Resource::Write, Some((point, _))) => {
                format!(" · {} B written in total", point.written)
            }
            _ => String::new(),
        };
        Some((
            Trace {
                points,
                ceiling: peak,
                cursor: self.held.as_ref().map(|_| {
                    1. - f64::from(u32::try_from(end.saturating_sub(at)).unwrap_or(0)) / 60.
                }),
            },
            format!(
                "{}{} · {value}{suffix} · {} UTC",
                if self.held.is_some() {
                    "Pinned · "
                } else {
                    ""
                },
                m.label(),
                time(at)
            ),
        ))
    }
}
/// Local-only snapshots of the rows already visible in Processes. A system
/// chart never requests a process poll or a second background enumeration.
#[derive(Debug, Default)]
pub struct ViewedPages(VecDeque<Frame>);
#[derive(Debug)]
struct Frame {
    at: i64,
    items: Vec<Observation>,
}
#[derive(Debug)]
struct Observation {
    name: String,
    pid: u32,
    lifetime: Option<i64>,
    cpu: f32,
    memory: f32,
    mib: f64,
    threads: u32,
    gpu: Option<f32>,
    npu: Option<f32>,
}
/// Resource to rank within a captured page, never across unrelated pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rank {
    #[default]
    /// Share of total CPU.
    Cpu,
    /// Working set in MiB.
    Memory,
    /// Active threads.
    Threads,
    /// GPU use when attributed by Windows.
    Gpu,
    /// NPU use when attributed by Windows.
    Npu,
}
impl Rank {
    /// Available dimensions, including optional counters.
    pub const ALL: [Self; 5] = [Self::Cpu, Self::Memory, Self::Threads, Self::Gpu, Self::Npu];
    /// Start on the resource the user was inspecting.
    #[must_use]
    pub const fn for_metric(metric: super::telemetry::Metric) -> Self {
        use super::telemetry::Metric;
        match metric {
            Metric::Memory | Metric::Commit => Self::Memory,
            Metric::Gpu => Self::Gpu,
            Metric::Npu => Self::Npu,
            _ => Self::Cpu,
        }
    }
    /// Heading for the selectable ranking.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Threads => "Threads",
            Self::Gpu => "GPU",
            Self::Npu => "NPU",
        }
    }
    fn reading(self, row: &Observation) -> Option<f64> {
        let v = match self {
            Self::Cpu => row.cpu,
            Self::Gpu => row.gpu?,
            Self::Npu => row.npu?,
            Self::Threads => return Some(f64::from(row.threads)),
            Self::Memory => return (row.mib.is_finite() && row.mib >= 0.).then_some(row.mib),
        };
        (0.0..=100.).contains(&v).then_some(f64::from(v))
    }
}
/// Ranked observations with explicit page scope.
#[derive(Debug)]
pub struct Ranking {
    /// UTC timestamp of the independent process capture.
    pub at: i64,
    /// Number of page rows that were retained for this comparison.
    pub rows: usize,
    /// Up to six observed values in descending order.
    pub bars: Vec<Leader>,
}
/// One observed process. Only a still-identical lifetime can be opened.
#[derive(Debug)]
pub struct Leader {
    /// Process name and PID.
    pub subject: String,
    /// Value with original units.
    pub value: String,
    /// Relative to the largest visible reading, not a utilization verdict.
    pub fraction: f64,
    /// Present only while a matching lifetime is visible on the current page.
    pub current: Option<(u32, i64)>,
}
impl ViewedPages {
    /// Keep at most one 100-row page per observed second in the two-minute window.
    pub fn observe(&mut self, page: &ProcessPage) {
        let at = page.captured_at;
        if at <= 0 {
            return;
        }
        if self.0.back().is_some_and(|f| f.at > at) {
            self.0.clear();
        }
        if self.0.back().is_some_and(|f| f.at == at) {
            self.0.pop_back();
        }
        let mut seen = std::collections::BTreeMap::new();
        for r in &page.items {
            *seen.entry(r.pid).or_insert(0usize) += 1;
        }
        let items = page
            .items
            .iter()
            .take(100)
            .map(|r| Observation {
                name: r.name.chars().take(128).collect(),
                pid: r.pid,
                lifetime: (r.creation_ticks > 0 && seen.get(&r.pid) == Some(&1))
                    .then_some(r.creation_ticks),
                cpu: r.cpu_percent,
                memory: r.memory_percent,
                mib: r.memory_mb,
                threads: r.thread_count,
                gpu: r.gpu_percent,
                npu: r.npu_percent,
            })
            .collect();
        self.0.push_back(Frame { at, items });
        while self
            .0
            .front()
            .is_some_and(|f| at.saturating_sub(f.at) > 120)
        {
            self.0.pop_front();
        }
    }
    /// Only an exact timestamp gets a comparison. A nearby page is not a
    /// measurement of the selected second.
    #[must_use]
    pub fn ranking(&self, at: i64, rank: Rank, current: Option<&ProcessPage>) -> Option<Ranking> {
        let frame = self.0.iter().rev().find(|f| f.at == at)?;
        let mut items = frame
            .items
            .iter()
            .filter_map(|r| Some((r, rank.reading(r)?)))
            .collect::<Vec<_>>();
        items.sort_by(|(a, x), (b, y)| y.total_cmp(x).then_with(|| a.pid.cmp(&b.pid)));
        let max = items.first().map_or(0., |item| item.1);
        let bars = items
            .into_iter()
            .take(6)
            .map(|(r, v)| {
                let lifetime = r
                    .lifetime
                    .filter(|&ticks| current.and_then(|p| p.creation_stamp(r.pid)) == Some(ticks));
                let value = match rank {
                    Rank::Threads => format!("{} threads", r.threads),
                    Rank::Memory if (0.0..=100.).contains(&r.memory) => {
                        format!("{} MiB · {}%", r.mib, r.memory)
                    }
                    Rank::Memory => format!("{} MiB", r.mib),
                    Rank::Cpu | Rank::Gpu | Rank::Npu => {
                        #[allow(clippy::cast_possible_truncation)]
                        let n = v as f32;
                        format!("{n}%")
                    }
                };
                Leader {
                    subject: format!("{} · PID {}", r.name, r.pid),
                    value,
                    fraction: if max > 0. { v / max } else { 0. },
                    current: lifetime.map(|t| (r.pid, t)),
                }
            })
            .collect();
        Some(Ranking {
            at,
            rows: frame.items.len(),
            bars,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page(at: i64, ticks: i64, bytes: u64) -> ProcessPage {
        ProcessPage {
            captured_at: at,
            items: vec![ProcessRow {
                pid: 10,
                parent_pid: 0,
                name: "test".into(),
                cpu_percent: 25.,
                memory_percent: 14.,
                memory_mb: 20.,
                virtual_memory_mb: 123.,
                gpu_percent: None,
                gpu_memory_mb: None,
                npu_percent: None,
                npu_memory_mb: None,
                cpu_time_secs: 1,
                start_time: 1,
                creation_ticks: ticks,
                status: "Running".into(),
                thread_count: 4,
                handle_count: 13,
                priority: 8,
                io_read_bytes: bytes,
                io_write_bytes: 20,
            }],
            ..ProcessPage::default()
        }
    }
    #[test]
    fn process_rankings_use_only_the_selected_second_and_a_matching_lifetime() {
        let mut h = ViewedPages::default();
        let mut p = page(120, 1, 512);
        h.observe(&p);
        assert!(h.ranking(121, Rank::Cpu, Some(&p)).is_none());
        assert_eq!(
            h.ranking(120, Rank::Cpu, Some(&p)).unwrap().bars[0].current,
            Some((10, 1))
        );
        assert_eq!(h.ranking(120, Rank::Gpu, None).unwrap().bars.len(), 0);
        p.items[0].creation_ticks = 2;
        p.items[0].memory_mb = 80.;
        p.captured_at = 122;
        h.observe(&p);
        let old = h.ranking(120, Rank::Memory, Some(&p)).unwrap();
        assert!(old.bars[0].value.starts_with("20 MiB"));
        assert_eq!(old.bars[0].current, None);
        h.observe(&page(241, 3, 0));
        assert!(h.ranking(120, Rank::Threads, None).is_none());
        h.observe(&page(240, 3, 0));
        assert!(h.ranking(241, Rank::Cpu, None).is_none());
    }
    #[test]
    fn a_held_process_reading_survives_ticks_but_never_pid_reuse() {
        let mut h = Activity::default();
        for i in (20..=30).step_by(2) {
            h.observe(
                Some((10, 1)),
                Some(&page(i, 1, u64::try_from(i).unwrap() * 1024)),
            );
        }
        h.select(10, 1, Some(21));
        let (_, gap) = h.plot(10, 1, Resource::Read).unwrap();
        assert!(gap.contains("No reading") && !gap.contains("B read"));
        h.select(10, 1, Some(22));
        h.observe(Some((10, 1)), Some(&page(110, 1, 200)));
        let (_, held) = h.plot(10, 1, Resource::Read).unwrap();
        assert!(held.contains("1.00 KiB/s") && held.contains("22528 B"));
        h.observe(Some((10, 2)), Some(&page(112, 2, 401)));
        h.select(10, 1, Some(22));
        assert!(h.plot(10, 1, Resource::Read).is_none());
        let (trace, new) = h.plot(10, 2, Resource::Read).unwrap();
        assert!(trace.cursor.is_none() && !new.contains("22528 B"));
    }
    #[test]
    fn rates_and_selection_are_scoped_to_exact_lifetimes() {
        let mut h = Activity::default();
        h.observe(Some((10, 1)), Some(&page(10, 1, 0)));
        assert_eq!(h.plot(10, 1, Resource::Read).unwrap().0.points[0].1, None);
        h.observe(Some((10, 1)), Some(&page(12, 1, 4096)));
        assert_eq!(
            h.plot(10, 1, Resource::Read).unwrap().0.points[1].1,
            Some(2.)
        );
        h.observe(Some((10, 1)), Some(&page(13, 1, 20)));
        assert_eq!(h.plot(10, 1, Resource::Read).unwrap().0.points[2].1, None);
        h.observe(Some((10, 1)), Some(&page(14, 2, 50)));
        assert!(h.plot(10, 1, Resource::Cpu).is_none());
        h.observe(Some((10, 0)), Some(&page(15, 0, 50)));
        assert!(h.plot(10, 0, Resource::Cpu).is_none());
    }
}
