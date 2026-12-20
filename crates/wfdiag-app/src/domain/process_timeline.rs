//! Bounded observations from the task manager only. Preserve independently
//! captured counters, exact milliseconds and the selected process lifetime.
use super::telemetry::{Trace, time};
use std::{collections::VecDeque, sync::Arc};
use wfdiag_process_core::{Column, Frame, Key, Row, bytes};

/// Metrics available for process activity.
pub const SIGNALS: [Column; 17] = [
    Column::Cpu,
    Column::Memory,
    Column::Gpu,
    Column::Npu,
    Column::IoRate,
    Column::ReadRate,
    Column::WriteRate,
    Column::Threads,
    Column::Handles,
    Column::Private,
    Column::Shared,
    Column::Virtual,
    Column::GpuMemory,
    Column::NpuMemory,
    Column::Read,
    Column::Written,
    Column::Time,
];

#[derive(Default, Debug, Clone)]
struct Sample {
    at: i64,
    serial: u64,
    readings: [Option<f64>; SIGNALS.len()],
    totals: [Option<u64>; SIGNALS.len()],
}
impl Sample {
    #[allow(clippy::cast_precision_loss)]
    fn new(row: &Row, frame: &Frame) -> Self {
        let p = &row.sample;
        let totals = SIGNALS.map(|metric| match metric {
            Column::Memory => Some(p.working_set),
            Column::Private => p.private_set,
            Column::Shared => p
                .private_set
                .and_then(|private| p.working_set.checked_sub(private)),
            Column::Virtual => Some(p.virtual_bytes),
            Column::GpuMemory => row.facts.adapters.gpu_bytes,
            Column::NpuMemory => row.facts.adapters.npu_bytes,
            Column::IoRate => row.io_rate(),
            Column::ReadRate => row.read_rate,
            Column::WriteRate => row.write_rate,
            Column::Read => Some(p.read),
            Column::Written => Some(p.written),
            Column::Threads => Some(u64::from(p.threads)),
            Column::Handles => Some(u64::from(p.handles)),
            Column::Time => Some(p.cpu_ticks),
            _ => None,
        });
        let readings = std::array::from_fn(|i| match SIGNALS[i] {
            Column::Cpu => row.cpu.map(f64::from),
            Column::Gpu => row.facts.adapters.gpu.map(f64::from),
            Column::Npu => row.facts.adapters.npu.map(f64::from),
            _ => totals[i].map(|v| v as f64),
        });
        Self {
            at: frame.data.at_ms,
            serial: frame.data.serial,
            readings,
            totals,
        }
    }
    fn label(&self, i: usize) -> String {
        match (SIGNALS[i], self.readings[i], self.totals[i]) {
            (Column::Cpu | Column::Gpu | Column::Npu, Some(n), _) => format!("{n:.2}%"),
            (Column::IoRate | Column::ReadRate | Column::WriteRate, _, Some(n)) => {
                format!("{}/s · {n} B/s", bytes(n))
            }
            (Column::Threads | Column::Handles, _, Some(n)) => n.to_string(),
            (Column::Time, _, Some(n)) => format!("{}.{:07} s", n / 10_000_000, n % 10_000_000),
            (_, _, Some(n)) => format!("{} · {n} B", bytes(n)),
            _ => "Unavailable".into(),
        }
    }
}
/// A one-minute inspector with an optional frozen display.
#[derive(Default, Debug)]
pub struct History {
    key: Option<Key>,
    points: VecDeque<Sample>,
    held: Option<(VecDeque<Sample>, i64)>,
}
impl History {
    /// Feed every capture, including subsecond frames.
    pub fn observe(&mut self, frame: &Frame, selected: Option<Key>) {
        let Some((key, row)) = selected.and_then(|key| frame.data.get(key).map(|r| (key, r)))
        else {
            *self = Self::default();
            return;
        };
        if !frame.current() {
            return;
        }
        let s = Sample::new(row, frame);
        if self.key != Some(key)
            || self
                .points
                .back()
                .is_some_and(|p| s.at < p.at || s.serial < p.serial)
        {
            self.points.clear();
            self.held = None;
            self.key = Some(key);
        }
        if self.points.back().is_some_and(|p| p.serial == s.serial) {
            self.points.pop_back();
        }
        while self.points.len() >= 128
            || self
                .points
                .front()
                .is_some_and(|p| s.at.saturating_sub(p.at) > 60_000)
        {
            self.points.pop_front();
        }
        self.points.push_back(s);
    }
    /// Capture the exact displayed sample. Stale callbacks cannot select a different lifetime.
    pub fn pin(&mut self, key: Key, end: i64, at: Option<i64>) {
        if self.key != Some(key) {
            return;
        }
        let Some(t) = at else {
            self.held = None;
            return;
        };
        let values = self.held.as_ref().map_or(&self.points, |x| &x.0);
        let Some(last) = values.iter().rposition(|p| p.at == end) else {
            return;
        };
        let Some(index) = values
            .iter()
            .take(last + 1)
            .enumerate()
            .min_by_key(|(_, p)| p.at.abs_diff(t))
            .map(|(i, _)| i)
        else {
            return;
        };
        let at = if values[index].at.abs_diff(t) <= 550 {
            values[index].at
        } else {
            t.clamp(end.saturating_sub(60_000), end)
        };
        self.held = Some((values.iter().take(last + 1).cloned().collect(), at));
    }
    /// Trace and the timestamp and label of the selected observation.
    #[must_use]
    pub fn plot(&self, column: Column) -> Option<(Trace, i64, String)> {
        let id = SIGNALS.iter().position(|c| *c == column)?;
        let (list, at) = self
            .held
            .as_ref()
            .map_or((&self.points, self.points.back()?.at), |(v, time)| {
                (v, *time)
            });
        let chosen = list.iter().rev().find(|s| s.at == at);
        let end = list.back()?.at;
        let position = |ms: i64| {
            1. - f64::from(u32::try_from(end.saturating_sub(ms)).unwrap_or(60_000)) / 60000.
        };
        let mut previous = None;
        let mut ceiling = if matches!(column, Column::Cpu | Column::Gpu | Column::Npu) {
            100_f64
        } else {
            1.
        };
        let mut points = Vec::with_capacity(list.len() + 1);
        for row in list {
            let x = position(row.at);
            if previous.is_some_and(|at| row.at.saturating_sub(at) > 7500) {
                points.push((x, None));
            }
            if let Some(v) = row.readings[id] {
                ceiling = ceiling.max(v);
            }
            points.push((x, row.readings[id]));
            previous = Some(row.at);
        }
        let label = format!(
            "{} · {} · {}.{:03} UTC",
            column.label(),
            chosen.map_or_else(|| "No observation".into(), |s| s.label(id)),
            time(at.div_euclid(1000)),
            at.rem_euclid(1000)
        );
        Some((
            Trace {
                points,
                ceiling,
                cursor: self.held.as_ref().map(|_| position(at)),
            },
            end,
            label,
        ))
    }
}

/// A compact leaderboard entry, without local path or owner.
#[derive(Clone, Debug)]
pub struct Leader {
    /// Lifetime, checked again on every selection.
    pub key: Key,
    /// Display label.
    pub name: Arc<str>,
    /// Exact units remain alongside the bar.
    pub label: String,
    /// Share of the largest observed reading.
    pub percent: f64,
}
#[derive(Debug, Default)]
struct Board {
    at: i64,
    values: [Vec<Leader>; 5],
    coverage: [usize; 5],
    total: usize,
    io: Option<u64>,
}
/// Two minutes of in-memory, whole-inventory rankings for system pins.
#[derive(Debug, Default)]
pub struct Rankings(VecDeque<Board>);
impl Rankings {
    /// Columns ranked while their measurements are present.
    pub const METRICS: [Column; 5] = [
        Column::Cpu,
        Column::Memory,
        Column::Gpu,
        Column::Npu,
        Column::IoRate,
    ];
    /// Never request additional samples on behalf of another screen.
    #[allow(clippy::cast_precision_loss)]
    pub fn record(&mut self, frame: &Frame) {
        if !frame.current() || frame.pending {
            return;
        }
        let data = &frame.data;
        let at = data.at_ms;
        if self.0.back().is_some_and(|b| b.at > at) {
            self.0.clear();
        }
        if self.0.back().is_some_and(|b| b.at == at) {
            self.0.pop_back();
        }
        while self.0.len() >= 250
            || self
                .0
                .front()
                .is_some_and(|b| at.saturating_sub(b.at) > 120_000)
        {
            self.0.pop_front();
        }
        let mut board = Board {
            at,
            total: data.rows.len(),
            io: data
                .rows
                .iter()
                .filter_map(Row::io_rate)
                .try_fold(0u64, u64::checked_add),
            ..Board::default()
        };
        for (id, column) in Self::METRICS.into_iter().enumerate() {
            let mut top = Vec::with_capacity(6);
            for r in &data.rows {
                let n = match column {
                    Column::Cpu => r.cpu.map(f64::from),
                    Column::Memory => Some(r.sample.working_set as f64),
                    Column::IoRate => r.io_rate().map(|n| n as f64),
                    Column::Gpu => r.facts.adapters.gpu.map(f64::from),
                    Column::Npu => r.facts.adapters.npu.map(f64::from),
                    _ => None,
                };
                if let Some(value) = n {
                    board.coverage[id] += 1;
                    let place = top.partition_point(|(v, _): &(f64, &Row)| *v >= value);
                    if place < 5 {
                        top.insert(place, (value, r));
                        top.truncate(5);
                    }
                }
            }
            let max = top.first().map_or(1., |(n, _)| *n);
            board.values[id] = top
                .into_iter()
                .map(|(n, r)| Leader {
                    key: r.sample.key,
                    name: r.sample.name.text.clone(),
                    label: r.cell(column, true).into_owned(),
                    percent: if max > 0. { 100. * n / max } else { 0. },
                })
                .collect();
        }
        if board.coverage[4] == 0 {
            board.io = None;
        }
        self.0.push_back(board);
    }
    /// Most recent reading in this exact second, with its own millisecond time.
    #[must_use]
    pub fn at(&self, second: i64, column: Column) -> Option<(i64, &[Leader], usize, usize)> {
        let i = Self::METRICS.iter().position(|c| *c == column)?;
        let b = self
            .0
            .iter()
            .rev()
            .find(|b| b.at.div_euclid(1000) == second)?;
        Some((b.at, &b.values[i], b.coverage[i], b.total))
    }
    /// Sum measured process reads and writes. The system's physical disk
    /// trace is independent. A missing observation never implies idle I/O.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn io(&self, pinned: Option<i64>) -> Option<(Trace, String, String)> {
        let current = self
            .0
            .iter()
            .rev()
            .find(|b| pinned.is_none_or(|s| b.at.div_euclid(1000) == s))?;
        let end = current.at;
        let mut ceiling = 1f64;
        let mut previous = None;
        let mut points = Vec::new();
        for b in self
            .0
            .iter()
            .filter(|b| (end.saturating_sub(60_000)..=end).contains(&b.at))
        {
            let x = 1.0 - (end - b.at) as f64 / 60_000.;
            if previous.is_some_and(|p| b.at.saturating_sub(p) > 7500) {
                points.push((x, None));
            }
            let value = b.io.map(|n| n as f64);
            if let Some(v) = value {
                ceiling = ceiling.max(v);
            }
            points.push((x, value));
            previous = Some(b.at);
        }
        let value = current.io.map_or_else(
            || "I/O · —".to_string(),
            |n| format!("I/O · {}/s", bytes(n)),
        );
        let unit = current
            .io
            .map_or_else(|| "No measured rates".to_string(), |n| format!("{n} B/s"));
        let label = format!(
            "{}.{:03} UTC · {unit} · {} of {} processes measured · includes non-disk I/O",
            time(end.div_euclid(1000)),
            end.rem_euclid(1000),
            current.coverage[4],
            current.total
        );
        Some((
            Trace {
                points,
                ceiling,
                cursor: pinned.map(|_| 1.),
            },
            value,
            label,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wfdiag_process_core::{Capture, Inventory, Name, Sample as Process};
    const SUBJECT: Key = Key {
        pid: 30,
        created: 88,
    };
    fn observation(serial: u64, at: i64, bytes: u64) -> Frame {
        let mut batch = Capture {
            at_ms: at,
            memory: 4096,
            ..Capture::default()
        };
        for pid in 30..33 {
            batch.samples.push(Process {
                key: Key { pid, ..SUBJECT },
                name: Name::new("mock"),
                working_set: bytes,
                ..Process::default()
            });
        }
        let mut data = Inventory::default();
        data.rebuild(&mut batch, &Inventory::default(), false)
            .unwrap();
        data.serial = serial;
        let primary = &mut data.rows[0];
        primary.facts.adapters.gpu = Some(0.);
        primary.read_rate = Some(bytes);
        primary.write_rate = Some(25);
        Frame {
            data: Arc::new(data),
            ..Frame::default()
        }
    }
    #[test]
    fn every_counter_uses_its_own_unit_and_unavailable_memory_never_reports_zero() {
        let mut h = History::default();
        let mut frame = observation(1, 100, 250);
        let r = &mut Arc::make_mut(&mut frame.data).rows[0];
        r.sample.cpu_ticks = 12_345_678;
        r.sample.private_set = Some(12);
        r.sample.virtual_bytes = 1_000_000;
        r.facts.adapters.gpu_bytes = Some(300);
        h.observe(&frame, Some(SUBJECT));
        for (column, expected) in [
            (Column::Time, "1.2345678 s"),
            (Column::GpuMemory, "300 B"),
            (Column::Private, "12 B"),
            (Column::Shared, "238 B"),
            (Column::Virtual, "1000000 B"),
            (Column::NpuMemory, "Unavailable"),
        ] {
            let (_, _, label) = h.plot(column).unwrap();
            assert!(label.contains(expected), "{label}");
        }
        assert_eq!(h.plot(Column::NpuMemory).unwrap().0.points[0].1, None);
        assert_eq!(h.plot(Column::Gpu).unwrap().0.points[0].1, Some(0.));
    }
    #[test]
    fn subsecond_observations_pin_by_lifetime_without_carrying_a_reading_across_a_gap() {
        let mut history = History::default();
        for (serial, ms, ram) in [(1, 10100, 200), (2, 10600, 300)] {
            history.observe(&observation(serial, ms, ram), Some(SUBJECT));
        }
        history.pin(SUBJECT, 10600, Some(10100));
        history.observe(&observation(3, 20100, 400), Some(SUBJECT));
        let (trace, time, label) = history.plot(Column::Memory).unwrap();
        assert_eq!((time, trace.points.len()), (10600, 2));
        assert!(label.contains("200 B") && label.contains(".100 UTC"));
        history.pin(
            Key {
                created: 99,
                ..SUBJECT
            },
            10600,
            None,
        );
        assert!(history.plot(Column::Gpu).unwrap().0.cursor.is_some());
        history.pin(SUBJECT, 10600, None);
        history.pin(SUBJECT, 20100, Some(15000));
        let (trace, _, label) = history.plot(Column::Memory).unwrap();
        assert!(label.contains("No observation"));
        assert!(trace.points.iter().any(|(_, v)| v.is_none()));
        history.observe(&observation(4, 20500, 500), None);
        assert!(history.plot(Column::Memory).is_none());
    }
    #[test]
    fn process_io_and_measured_coverage_follow_the_pin_and_distinguish_missing_from_idle() {
        let mut ranks = Rankings::default();
        ranks.record(&observation(1, 10010, 10));
        ranks.record(&observation(2, 10510, 20));
        let (stamp, leaders, measured, total) = ranks.at(10, Column::Gpu).unwrap();
        assert_eq!((stamp, measured, total), (10510, 1, 3));
        assert_eq!(leaders[0].label, "0%");
        assert!(ranks.at(10, Column::Npu).unwrap().1.is_empty());
        let mut incomplete = observation(3, 19500, 30);
        Arc::make_mut(&mut incomplete.data).rows[0].read_rate = None;
        ranks.record(&incomplete);
        let (trace, _, detail) = ranks.io(Some(10)).unwrap();
        assert!(detail.contains("45 B/s") && detail.contains("1 of 3"));
        assert_eq!(trace.points.len(), 2);
        assert!(ranks.io(Some(11)).is_none());
        let (live, label, _) = ranks.io(None).unwrap();
        assert_eq!(label, "I/O · —");
        assert_eq!(live.points.last().unwrap().1, None);
        ranks.record(&observation(4, 139_600, 10));
        assert!(ranks.at(19, Column::Memory).is_none());
    }
}
