//! Aggregate short, contiguous windows. Never interpolate a missed sample.
use super::{PressureRecord, Resource, Sample, Timestamp, consecutive};

const WINDOW: i64 = 10;

pub(super) fn pressure_record(rows: &[Sample]) -> PressureRecord {
    let mut stats = PressureRecord::default();
    let mut run = [0_u16; 4];
    let mut previous = None;
    for row in rows {
        if previous.is_some_and(|at| !consecutive(at, row.at)) {
            run.fill(0);
        }
        previous = Some(row.at);
        let observed = [
            true,
            true,
            row.busy.is_some() || row.latency.is_some(),
            row.gpu.is_some(),
        ];
        for (i, seen) in observed.into_iter().enumerate() {
            stats.observed[i] += u16::from(seen);
            run[i] = if seen && row.pressure[i] {
                run[i] + 1
            } else {
                0
            };
            stats.longest[i] = stats.longest[i].max(run[i]);
        }
    }
    stats
}

pub(super) fn missing_samples(rows: &[Sample], start: i64, end: i64) -> i64 {
    // Both endpoints can fall between samples. Allow one second of slack
    // at the edges but expose every hole between two actual readings.
    let mut previous = start;
    let mut missing = 0_i64;
    for row in rows.iter().filter(|r| r.at >= start && r.at <= end) {
        missing = missing.saturating_add(row.at.saturating_sub(previous).saturating_sub(1).max(0));
        previous = row.at;
    }
    missing.saturating_add(end.saturating_sub(previous).saturating_sub(1).max(0))
}

type Metric = fn(&Sample) -> Option<f32>;
const METRICS: [(&str, &str, Metric); 5] = [
    ("CPU", "%", |s| Some(s.cpu)),
    ("Memory", "%", |s| Some(s.memory)),
    ("Disk busy", "%", |s| s.busy),
    ("Disk latency", " ms", |s| s.latency),
    ("GPU", "%", |s| s.gpu),
];

#[derive(Default)]
struct Aggregate {
    sum: f64,
    count: u32,
    peak: Option<(f32, i64)>,
}
impl Aggregate {
    fn add(&mut self, value: f32, at: i64) {
        self.sum += f64::from(value);
        self.count += 1;
        if self.peak.is_none_or(|(n, _)| value > n) {
            self.peak = Some((value, at));
        }
    }
    fn mean(&self, unit: &str) -> String {
        if self.count == 0 {
            return "unavailable".into();
        }
        format!("{:.1}{unit}", self.sum / f64::from(self.count))
    }
}

/// A click often follows the symptom. Include the peak and its offset,
/// even if it was several seconds before an otherwise ordinary reading.
pub(super) fn mark_window(
    rows: &[Sample],
    at: Timestamp,
    start: Timestamp,
    end: Timestamp,
) -> String {
    let low = at.secs.saturating_sub(WINDOW).max(start.secs);
    let high = at.secs.saturating_add(WINDOW).min(end.secs);
    let mut lines = vec![];
    let mut metrics = METRICS.map(|_| {
        [
            Aggregate::default(),
            Aggregate::default(),
            Aggregate::default(),
        ]
    });
    let mut counts = [0; 3];
    for row in rows {
        let bucket = if row.at < low || row.at > high {
            2
        } else {
            usize::from(row.at > at.secs)
        };
        counts[bucket] += 1;
        for ((_, _, value), group) in METRICS.iter().zip(&mut metrics) {
            if let Some(v) = value(row) {
                group[bucket].add(v, row.at);
            }
        }
    }
    lines.push(format!(
        "Average · before and at mark ({} samples) → after ({}) · rest of recording ({})",
        counts[0], counts[1], counts[2]
    ));
    let gap = missing_samples(rows, low, high);
    if gap > 0 {
        lines.push(format!(
            "Sampling gap · about {gap} s missing around this mark."
        ));
    }
    if let Some(row) = rows
        .iter()
        .min_by_key(|r| r.at.abs_diff(at.secs))
        .filter(|r| r.at.abs_diff(at.secs) <= 3)
    {
        lines.push(format!("Nearest observation · {}", row.describe()));
    } else {
        lines.push("No sample within three seconds of the mark.".into());
    }
    for ((label, unit, _), [before, after, rest]) in METRICS.into_iter().zip(metrics) {
        let peak = before
            .peak
            .into_iter()
            .chain(after.peak)
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let Some((peak, second)) = peak else {
            lines.push(format!("{label} unavailable around the mark."));
            continue;
        };
        lines.push(format!(
            "{label} · {} → {} · rest {} · peak {peak:.1}{unit} ({:+} s)",
            before.mean(unit),
            after.mean(unit),
            rest.mean(unit),
            second.saturating_sub(at.secs)
        ));
    }
    let range = rows.partition_point(|s| s.at < low)..rows.partition_point(|s| s.at <= high);
    let pressure = pressure_record(rows.get(range).unwrap_or_default());
    for (resource, n) in Resource::ALL
        .into_iter()
        .zip(pressure.longest)
        .filter(|(_, n)| *n >= 5)
    {
        lines.push(format!(
            "{} pressure across {n} consecutive readings. {}",
            resource.label(),
            resource.advice()
        ));
    }
    lines.push(
        "Nearby activity is an observation. Repeat the task to see whether it coincides again."
            .into(),
    );
    lines.join("\n")
}
