//! Only Power-Troubleshooter provides a self-contained sleep/wake pair
//! and a reported wake source. Kernel pairs are a conservative fallback.
use crate::event_record::EventRecord;
use serde_json::{Value, json};
use wfdiag_native_issues::Timestamp;

pub(super) const TROUBLESHOOTER: &str = "Microsoft-Windows-Power-Troubleshooter";
pub(super) const POWER: &str = "Microsoft-Windows-Kernel-Power";
pub(super) const GENERAL: &str = "Microsoft-Windows-Kernel-General";

#[derive(Debug)]
struct Pair {
    sleep: i64,
    wake: i64,
    kind: &'static str,
    source: Option<String>,
}

fn field_time(row: &EventRecord, name: &str) -> Option<i64> {
    let value = row.event_data.get(name)?.as_str()?;
    Timestamp::from_iso_string(value)
        .ok()
        .map(|t| t.secs)
        .filter(|s| *s > 0)
}

fn source(row: &EventRecord) -> Option<String> {
    let text = |name: &str| {
        let raw = row.event_data.get(name)?.as_str()?.trim();
        if raw.is_empty()
            || ["unknown", "none", "n/a", "0"]
                .iter()
                .any(|s| raw.eq_ignore_ascii_case(s))
        {
            return None;
        }
        let value = raw
            .chars()
            .filter(|c| {
                !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
            .take(160)
            .collect::<String>();
        (!value.trim().is_empty()).then_some(value)
    };
    text("WakeSourceText").or_else(|| {
        let timer = text("WakeTimerOwner")?;
        let owner = timer.rsplit(['\\', '/']).next()?.trim();
        (!owner.is_empty()).then(|| format!("Wake timer · {owner}"))
    })
}

fn reported_pair(row: &EventRecord, boundaries: &[i64], now: i64) -> Option<Pair> {
    let sleep = field_time(row, "SleepTime")?;
    let wake = field_time(row, "WakeTime")?;
    if wake <= sleep
        || wake > now
        || wake > row.time_secs.saturating_add(300)
        || boundaries.iter().any(|&b| (sleep..=wake).contains(&b))
    {
        return None;
    }
    Some(Pair {
        sleep,
        wake,
        kind: "windows",
        source: source(row),
    })
}

fn boundary(row: &EventRecord) -> bool {
    matches!(
        (row.source.as_str(), row.code),
        (GENERAL, 12 | 13) | (POWER, 41)
    )
}

/// Ignore unrelated providers even if they reuse the same numeric event ID.
/// A missing transition, cross-mode resume or reboot breaks a kernel pair.
fn kernel_pairs(records: &[EventRecord]) -> Vec<Pair> {
    let mut entry = None;
    let mut pairs = Vec::new();
    for row in records {
        if boundary(row) {
            entry = None;
            continue;
        }
        if row.source != POWER {
            continue;
        }
        match row.code {
            42 | 506 => entry = Some((row.code, row.time_secs)),
            107 | 507 => {
                if let Some((code, sleep)) = entry.take()
                    && sleep < row.time_secs
                    && matches!((code, row.code), (42, 107) | (506, 507))
                {
                    pairs.push(Pair {
                        sleep,
                        wake: row.time_secs,
                        kind: if code == 42 { "sleep" } else { "standby" },
                        source: None,
                    });
                }
            }
            _ => {}
        }
    }
    pairs
}

pub(super) fn summarize(
    mut records: Vec<EventRecord>,
    mut incomplete: bool,
    now: Timestamp,
) -> Value {
    records.retain(|row| {
        let valid = (1..=now.secs).contains(&row.time_secs);
        incomplete |= !valid;
        valid
    });
    records.sort_by_key(|e| e.time_secs);
    let boundaries: Vec<_> = records
        .iter()
        .filter(|row| boundary(row))
        .map(|row| row.time_secs)
        .collect();
    let mut reported = Vec::new();
    for row in records
        .iter()
        .filter(|r| r.source == TROUBLESHOOTER && r.code == 1)
    {
        if let Some(pair) = reported_pair(row, &boundaries, now.secs) {
            reported.push(pair);
        } else {
            incomplete = true;
        }
    }
    let last_kernel = if incomplete {
        None
    } else {
        kernel_pairs(&records).pop()
    };
    let last_reported = reported.into_iter().max_by_key(|p| p.wake);
    // Kernel transition and the event carrying its source can differ by a
    // few seconds. Never transfer a name from a different sleep cycle.
    let pair = match (last_kernel, last_reported) {
        (Some(k), Some(r)) if k.wake > r.wake && k.sleep >= r.wake => Some(k),
        (_, Some(r)) => Some(r),
        (k, None) => k,
    };
    let last_entry = records
        .iter()
        .rev()
        .find(|e| e.source == POWER && matches!(e.code, 42 | 506))
        .map(|e| e.time_secs);
    let resume = records
        .iter()
        .rev()
        .find(|e| e.source == POWER && matches!(e.code, 107 | 507))
        .map(|e| e.time_secs);
    json!({
        "window_days":7,
        "incomplete":incomplete,
        "last_boundary":boundaries.last(),
        "last_entry":last_entry,
        "last_resume":resume,
        "pair":pair.map(|p|json!({"sleep_at":p.sleep,"wake_at":p.wake,"kind":p.kind,"wake_source":p.source}))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(provider: &str, id: u64, at: i64) -> EventRecord {
        let iso = Timestamp::from_secs(at).to_iso_string();
        EventRecord::parse(&format!("<Event><System><Provider Name='{provider}'/><EventID>{id}</EventID><TimeCreated SystemTime='{iso}'/></System></Event>")).unwrap()
    }
    fn pair(s: i64, w: i64) -> EventRecord {
        let mut e = event(TROUBLESHOOTER, 1, w + 1);
        for (field, sec) in [("SleepTime", s), ("WakeTime", w)] {
            e.event_data.insert(
                field.into(),
                Timestamp::from_secs(sec).to_iso_string().into(),
            );
        }
        e
    }
    fn report(events: Vec<EventRecord>, limited: bool) -> Value {
        summarize(events, limited, Timestamp::from_secs(1000))
    }

    #[test]
    fn latest_pair_wins_and_only_explicit_sources_are_shown() {
        let mut earlier = pair(10, 30);
        earlier
            .event_data
            .insert("WakeSourceText".into(), "earlier device".into());
        let no_source = report(vec![pair(60, 80), earlier], false);
        assert_eq!(no_source["pair"]["sleep_at"], 60);
        assert!(no_source["pair"]["wake_source"].is_null());
        let mut e = pair(350, 400);
        e.event_data
            .insert("WakeSourceText".into(), "USB keyboard".into());
        e.event_data
            .insert("WakeTimerContext".into(), "PRIVATE".into());
        let r = report(
            vec![e, event(POWER, 42, 351), event(POWER, 107, 401)],
            false,
        );
        assert_eq!(r["pair"]["wake_source"], "USB keyboard");
        assert!(!r.to_string().contains("PRIVATE"));
        let mut timer = pair(30, 50);
        timer
            .event_data
            .insert("WakeTimerOwner".into(), r"C:\Private\Task.exe".into());
        assert_eq!(
            report(vec![timer], true)["pair"]["wake_source"],
            "Wake timer · Task.exe"
        );
    }

    #[test]
    fn no_pair_across_boot_gap_incomplete_log_or_incompatible_sleep_modes() {
        for events in [
            vec![
                event(POWER, 42, 10),
                event(GENERAL, 12, 20),
                event(POWER, 107, 30),
            ],
            vec![pair(10, 30), event(POWER, 41, 12)],
            vec![event(POWER, 42, 10), event(POWER, 507, 30)],
            vec![event(POWER, 107, 30)],
            vec![pair(300, 5)],
            vec![pair(60, 1500)],
            vec![],
        ] {
            assert!(report(events, false)["pair"].is_null());
        }
        for (start, end) in [(42, 107), (506, 507)] {
            let events = || vec![event(POWER, end, 30), event(POWER, start, 10)];
            assert!(report(events(), true)["pair"].is_null());
            assert_eq!(report(events(), false)["pair"]["wake_at"], 30);
        }
    }
}
