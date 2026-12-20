//! Local, bounded comparisons of actual observations. Reopening a session or
//! reading the same Windows boot log twice must not double-count evidence.
use super::{Case, PressureRecord};
use crate::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryReading {
    pub percent: u8,
    /// Never compare a revised design rating.
    pub design_mwh: Option<u64>,
    /// A local identity for a single reported battery. Missing on earlier
    /// records and unavailable for multiple or unidentified packs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) identity: Option<[u8; 32]>,
}

impl BatteryReading {
    pub(super) fn same_pack(&self, previous: &Self) -> bool {
        self.identity.is_some()
            && self.identity == previous.identity
            && self.design_mwh.is_some()
            && self.design_mwh == previous.design_mwh
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trend {
    /// Diagnostic source for the drill-down, when one check supplies the series.
    pub source: Option<&'static str>,
    pub points: Vec<super::facts::Datum>,
    pub title: &'static str,
    pub detail: String,
    pub attention: bool,
}

fn boot_trend(boots: &BTreeMap<Timestamp, u64>) -> Trend {
    let latest = boots.values().rev().take(6).copied().collect::<Vec<_>>();
    let title = "Boot duration";
    let median = |a: u64, b: u64, c: u64| {
        let mut x = [a, b, c];
        x.sort_unstable();
        x[1]
    };
    let seconds = |ms| std::time::Duration::from_millis(ms).as_secs_f64();
    let (detail, attention) = match *latest.as_slice() {
        [recent, second, third, fourth, fifth, sixth] => {
            let new = median(recent, second, third);
            let old = median(fourth, fifth, sixth);
            let slower = new.saturating_sub(old) >= 3000.max(old / 5);
            let advice = if slower {
                " Recent boots were slower. Review Startup Impact."
            } else {
                ""
            };
            (
                format!(
                    "Median of three earlier boots {:.1} s → latest three {:.1} s.{advice}",
                    seconds(old),
                    seconds(new)
                ),
                slower,
            )
        }
        [new, old, ..] => (
            format!(
                "Previous {:.1} s → latest {:.1} s. Six distinct boots are needed to compare typical times.",
                seconds(old),
                seconds(new)
            ),
            false,
        ),
        _ => (
            "Run Slow startup as administrator after separate boots to compare timings.".into(),
            false,
        ),
    };
    let peak = latest.iter().copied().max().unwrap_or_default();
    let points = boots
        .iter()
        .rev()
        .take(6)
        .map(|(at, &ms)| {
            super::facts::Datum::text(
                format!("{} UTC", at.format("%Y-%m-%d %H:%M")),
                format!("{ms} ms"),
            )
            .proportion(ms, peak)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Trend {
        source: Some("boot_performance"),
        points,
        title,
        detail,
        attention,
    }
}

fn battery_trend(days: &BTreeMap<i64, (Timestamp, &BatteryReading)>) -> Trend {
    let title = "Full charge capacity";
    let insufficient = || {
        Trend {
        source: Some("battery_report"),
        points: Vec::new(),
        title,
        detail: "Compare Battery Report readings on separate days from the same battery with the same design capacity."
            .into(),
        attention: false,
    }
    };
    let Some((last_at, last)) = days.values().next_back() else {
        return insufficient();
    };
    let Some(design) = last.design_mwh else {
        return insufficient();
    };
    let readings = days
        .values()
        .rev()
        .take_while(|(_, r)| last.same_pack(r))
        .collect::<Vec<_>>();
    if readings.len() < 2 {
        return insufficient();
    }
    let (first_at, first) = readings[readings.len() - 1];
    let attention = readings.len() >= 3
        && first.percent.saturating_sub(last.percent) >= 3
        && readings[1].1.percent < first.percent;
    let advice = if attention {
        " Capacity is down. Check the longer battery report before drawing conclusions."
    } else {
        ""
    };
    Trend {
        source: Some("battery_report"),
        points: readings
            .iter()
            .take(8)
            .map(|(at, x)| {
                super::facts::Datum::text(
                    at.format("%Y-%m-%d"),
                    format!("{}% of {design} mWh", x.percent),
                )
                .proportion(u64::from(x.percent), 100)
            })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect(),
        title,
        attention,
        detail: format!(
            "{}% on {} → {}% on {} · {} daily readings relative to design capacity.{advice}",
            first.percent,
            first_at.format("%Y-%m-%d"),
            last.percent,
            last_at.format("%Y-%m-%d"),
            readings.len()
        ),
    }
}

fn pressure_trend(records: &BTreeMap<Timestamp, &PressureRecord>) -> Trend {
    let mut lines = Vec::new();
    let mut points = Vec::new();
    let mut attention = false;
    for (i, name) in ["CPU", "Memory", "Storage", "GPU"].into_iter().enumerate() {
        let eligible = records.values().filter(|r| r.observed[i] >= 5);
        let count = eligible.clone().count();
        let high = eligible.filter(|r| r.longest[i] >= 5).count();
        if count >= 2 {
            if high >= 2 {
                attention = true;
            }
            lines.push(format!("{name} · {high} of {count}"));
            points.push(
                super::facts::Datum::text(name, format!("{high} of {count} recordings"))
                    .proportion(high as u64, count as u64),
            );
        }
    }
    let detail = if lines.is_empty() {
        "Link at least two different recordings with five or more readings in each to compare recurring pressure.".into()
    } else {
        format!(
            "Recordings with five consecutive high readings · {}. Only measured resources are compared.",
            lines.join("  /  ")
        )
    };
    Trend {
        source: None,
        title: "Recurring pressure",
        points,
        detail,
        attention,
    }
}

#[must_use]
pub fn trends(cases: &[&Case]) -> Vec<Trend> {
    if cases.is_empty() {
        return Vec::new();
    }
    let mut boots = BTreeMap::new();
    let mut days = BTreeMap::new();
    let mut records = BTreeMap::new();
    for case in cases {
        for &(at, ms) in &case.insights.boots {
            boots.entry(at).or_insert(ms);
        }
        if let Some(reading) = &case.insights.battery {
            let at = case
                .last_readings
                .iter()
                .rev()
                .find(|r| r.source == "battery_report")
                .map_or(case.at, |r| r.at);
            let row = days
                .entry(at.secs.div_euclid(86_400))
                .or_insert((at, reading));
            if at > row.0 {
                *row = (at, reading);
            }
        }
        if let Some(clip) = &case.recording
            && let Some(record) = &clip.pressure
        {
            records.entry(clip.at).or_insert(record);
        }
    }
    vec![
        boot_trend(&boots),
        battery_trend(&days),
        pressure_trend(&records),
    ]
}
