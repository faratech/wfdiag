//! Merge the Windows Update client's two event streams without inferring
//! success from unrelated installations or counting mirrored records twice.
use crate::event_record::EventRecord;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use wfdiag_native_issues::{
    Timestamp,
    evidence::windows_update::{decode_hresult, format_code, parse_error_code},
};

pub(super) const WINDOW_DAYS: i64 = 30;

#[derive(Default)]
pub(super) struct UpdateEvents {
    sources: BTreeSet<&'static str>,
    incomplete: BTreeSet<&'static str>,
    rows: Vec<EventRecord>,
}
impl UpdateEvents {
    pub fn missing(&mut self, channel: &'static str) {
        self.incomplete.insert(channel);
    }
    pub fn add(
        &mut self,
        channel: &'static str,
        records: Vec<EventRecord>,
        partial: bool,
        limit: usize,
    ) {
        self.sources.insert(channel);
        if partial || records.len() > limit {
            self.missing(channel);
        }
        self.rows.extend(records.into_iter().take(limit));
    }

    pub fn report(mut self) -> Option<Value> {
        if self.sources.is_empty() {
            return None;
        }
        self.rows
            .sort_by_key(|row| std::cmp::Reverse(row.time_secs));
        let mut seen = HashSet::new();
        let mut failures = Vec::new();
        let mut successes = Vec::new();
        let mut titles = HashSet::new();
        let mut latest = None;
        for row in &self.rows {
            let field = |name: &str| {
                row.event_data
                    .get(name)
                    .and_then(Value::as_str)
                    .map_or("", str::trim)
            };
            let guid = field("updateGuid");
            let title = field("updateTitle");
            let code = field("errorCode");
            let identity = if guid.is_empty() {
                title.to_owned()
            } else {
                guid.to_ascii_lowercase()
            };
            if !seen.insert((row.time_secs, row.code, identity, code)) {
                continue;
            }
            if row.code == 19 {
                successes.push(json!({"time":row.time_iso,"time_secs":row.time_secs,"update_guid":guid,"update_title":title}));
                continue;
            }
            if code.is_empty() && !row.level.is_some_and(|level| matches!(level, 1 | 2)) {
                continue;
            }
            if !title.is_empty() {
                titles.insert(title);
            }
            latest.get_or_insert(row.time_secs);
            let decoded=parse_error_code(code).map(decode_hresult).map(|info|json!({
                "code":format_code(info.code),"name":info.name,"plain":info.plain,"family":info.family,"remediation":info.family.remediation()
            }));
            failures.push(
                json!({"event_id":row.code,"time":row.time_iso,"time_secs":row.time_secs,
                "update_title":title,"update_guid":guid,"error_code":code,"decoded":decoded}),
            );
        }
        let later = latest.map_or(0, |at| {
            successes
                .iter()
                .filter(|row| row["time_secs"].as_i64().is_some_and(|t| t > at))
                .count()
        });
        Some(json!({
            "window_days":WINDOW_DAYS,"channels":self.sources,"failure_count":failures.len(),
            "incomplete":!self.incomplete.is_empty(),"incomplete_channels":self.incomplete,
            "distinct_updates":titles.len(),"latest_failure_time":latest.map(|at|Timestamp::from_secs(at).to_iso_string()),
            "successes_after_last_failure":later,"success_count":successes.len(),
            "successes":successes,"failures":failures,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(id: u64, time: i64) -> EventRecord {
        EventRecord {
            source: "Microsoft-Windows-WindowsUpdateClient".into(),
            code: id,
            time_iso: Timestamp::from_secs(time).to_iso_string(),
            time_secs: time,
            level: Some(if id == 19 { 4 } else { 2 }),
            sample_message: String::new(),
            event_data: serde_json::from_value(
                json!({"updateGuid":"guid","updateTitle":"KB123","errorCode":"0x80070422"}),
            )
            .unwrap(),
        }
    }

    #[test]
    fn system_only_installations_and_mirrored_failures_are_counted_once() {
        let mut input = UpdateEvents::default();
        input.add("System", vec![event(19, 300), event(20, 200)], false, 100);
        input.add("Operational", vec![event(20, 200)], false, 100);
        let report = input.report().unwrap();
        assert_eq!(report["failure_count"], 1);
        assert_eq!(report["successes_after_last_failure"], 1);
        assert_eq!(report["successes"][0]["update_guid"], "guid");
        assert_eq!(report["incomplete"], false);
    }
    #[test]
    fn unreadable_and_truncated_logs_are_distinguishable_from_an_empty_window() {
        let mut input = UpdateEvents::default();
        input.missing("System");
        assert!(input.report().is_none());
        let mut input = UpdateEvents::default();
        input.missing("Operational");
        input.add("System", vec![event(20, 21), event(20, 7)], false, 1);
        let report = input.report().unwrap();
        assert_eq!(report["incomplete"], true);
        assert_eq!(
            report["incomplete_channels"],
            json!(["Operational", "System"])
        );
        assert_eq!(report["failure_count"], 1);
    }
}
