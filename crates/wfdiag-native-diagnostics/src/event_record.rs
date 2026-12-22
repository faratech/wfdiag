//! Decode the XML returned by `EvtRender`. A missing required field invalidates
//! that record so the collector can mark the corresponding query incomplete.

use serde::Deserialize;
use serde_json::{Map, Value};
use wfdiag_native_issues::Timestamp;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EventRecord {
    pub source: String,
    pub code: u64,
    pub time_iso: String,
    pub time_secs: i64,
    pub level: Option<u64>,
    pub sample_message: String,
    pub event_data: Map<String, Value>,
}

/// Keep at most `cap` rows of a query that asked for `cap + 1`. Returns
/// whether more rows existed, so a capped source is reported as incomplete
/// instead of exact. Rows are newest first, so the oldest are dropped.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn truncate_to_cap<T>(rows: &mut Vec<T>, cap: usize) -> bool {
    let overflowed = rows.len() > cap;
    rows.truncate(cap);
    overflowed
}

/// The start time Windows writes into its "operating system started" record
/// (Kernel-General event 12) while booting. The record's own timestamp and
/// the boot time WMI reports are both in a clock that can change later.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn boot_started(record: &EventRecord) -> Option<Timestamp> {
    (record.source == "Microsoft-Windows-Kernel-General" && record.code == 12)
        .then(|| record.event_data.get("StartTime")?.as_str())
        .flatten()
        .and_then(|text| Timestamp::from_iso_string(text).ok())
        .filter(|start| start.secs > 0)
}

/// The Event Log query for one channel. `data` filters on `EventData`, which
/// sits beside `System` in a record and not inside it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn event_xpath(window_ms: i64, system: &[String], data: Option<&str>) -> String {
    let mut predicates = Vec::with_capacity(system.len() + 1);
    predicates.push(format!("TimeCreated[timediff(@SystemTime) <= {window_ms}]"));
    predicates.extend(system.iter().cloned());
    let system = predicates.join(" and ");
    match data {
        Some(data) => format!("*[System[{system}] and EventData[{data}]]"),
        None => format!("*[System[{system}]]"),
    }
}

/// Match a record with any field equal to one of these report types. Recent
/// Windows builds name the field `EventName`; older ones write an unnamed
/// list, so the query cannot ask for the name. The values are compile-time
/// constants.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn event_name_predicate(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("Data='{name}'"))
        .collect::<Vec<_>>()
        .join(" or ")
}

/// What the event log answered when asked for the next batch.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum Fetched {
    /// Records in the order returned. `None` marks one that could not be
    /// rendered or parsed.
    Rows(Vec<Option<EventRecord>>),
    /// The query has no more records.
    End,
    /// Nothing arrived inside one wait. The service may only be slow.
    TimedOut,
    /// The query failed.
    Failed,
}

/// How long a query keeps asking after a wait that returned nothing. A busy
/// disk can stall the event log for seconds, and every check that reads it
/// has a deadline many times this.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const EVENT_QUERY_PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);

/// Read up to `row_cap` records, `batch` at a time. Returns them with
/// whether the result is incomplete: a failure, an unreadable record, or a
/// silence longer than `patience` since the last record arrived.
///
/// The cap bounds the work including unreadable records: reading past it
/// could flag a bad row outside the requested window.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn read_capped(
    row_cap: usize,
    batch: usize,
    patience: std::time::Duration,
    clock: impl Fn() -> std::time::Instant,
    mut next: impl FnMut(usize) -> Fetched,
) -> (Vec<EventRecord>, bool) {
    let mut records = Vec::new();
    let mut incomplete = false;
    let mut remaining = row_cap;
    let mut silent_since = None;
    while remaining > 0 {
        match next(remaining.min(batch.max(1))) {
            Fetched::End => break,
            Fetched::TimedOut => {
                let since = *silent_since.get_or_insert_with(&clock);
                if clock().saturating_duration_since(since) >= patience {
                    incomplete = true;
                    break;
                }
            }
            Fetched::Rows(rows) if !rows.is_empty() => {
                silent_since = None;
                remaining = remaining.saturating_sub(rows.len());
                for row in rows {
                    match row {
                        Some(record) => records.push(record),
                        None => incomplete = true,
                    }
                }
            }
            // A failure, or a success that returned nothing.
            Fetched::Failed | Fetched::Rows(_) => {
                incomplete = true;
                break;
            }
        }
    }
    (records, incomplete)
}

/// The row that stands in for a supplementary page that could not be read.
/// It has no time on purpose: a reader checking how far back the log
/// reaches finds it invalid and claims nothing about that page, and a
/// person reading the list sees why it is short.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn unread_supplement_row(log_file: &str, source: &str, code: u64) -> Value {
    serde_json::json!({
        "LogFile": log_file,
        "Type": "Information",
        "SourceName": source,
        "EventCode": code,
        "Incomplete": true,
        "Message": "These events could not be read in time. This part of the log is missing from the scan.",
        "EventData": {},
    })
}

/// The row that says a log's error rows are not all here. Like the row above
/// it has no time, so nothing is claimed about how far back the log reaches.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn unread_errors_row(log_file: &str) -> Value {
    serde_json::json!({
        "LogFile": log_file,
        "Type": "Information",
        "SourceName": wfdiag_native_issues::evidence::ERROR_LOG_MARKER,
        "EventCode": 0,
        "Incomplete": true,
        "Message": "Some events in this log could not be read. The list may be missing events.",
        "EventData": {},
    })
}

/// One `event_logs` row from the recent-error query.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn error_row(log_file: &str, record: &EventRecord) -> Value {
    serde_json::json!({
        "LogFile": log_file,
        "TimeGenerated": record.time_iso,
        "Type": match record.level {
            Some(1) => "Critical",
            Some(2) => "Error",
            _ => "Unknown",
        },
        "SourceName": record.source,
        "EventCode": record.code,
        "Message": record.sample_message,
        "EventData": record.event_data,
    })
}

/// One `event_logs` row for a record logged below Error level. Only the
/// listed fields are kept, under their names, and the message is rebuilt from
/// them. Each field is read by name, or else by its place in an unnamed list.
/// A Critical or Error record belongs to the recent-error page and is not
/// repeated here.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn supplementary_row(
    log_file: &str,
    record: &EventRecord,
    keep: &[(&str, usize)],
) -> Option<Value> {
    if matches!(record.level, Some(1 | 2)) {
        return None;
    }
    let data: Map<String, Value> = keep
        .iter()
        .filter_map(|&(name, position)| {
            let value = record
                .event_data
                .get(name)
                .or_else(|| record.event_data.get(&format!("Data{position}")))?;
            Some((name.to_owned(), value.clone()))
        })
        .collect();
    let summary = keep
        .iter()
        .filter_map(|&(name, _)| {
            let text = data.get(name)?.as_str()?;
            (!text.is_empty()).then(|| format!("{name}={text}"))
        })
        .collect::<Vec<_>>()
        .join("; ");
    let message: String = if summary.is_empty() {
        format!("{} event {}", record.source, record.code)
    } else {
        summary.chars().take(300).collect()
    };
    Some(serde_json::json!({
        "LogFile": log_file,
        "TimeGenerated": record.time_iso,
        "Type": if record.level == Some(3) { "Warning" } else { "Information" },
        "SourceName": record.source,
        "EventCode": record.code,
        "Message": message,
        "EventData": data,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Event {
    system: System,
    #[serde(default)]
    event_data: EventData,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct System {
    provider: Provider,
    #[serde(rename = "EventID")]
    code: u64,
    time_created: Created,
    level: Option<u64>,
}

#[derive(Deserialize)]
struct Provider {
    #[serde(rename = "@Name")]
    name: String,
}

#[derive(Deserialize)]
struct Created {
    #[serde(rename = "@SystemTime")]
    time: String,
}

#[derive(Default, Deserialize)]
struct EventData {
    #[serde(default, rename = "Data")]
    fields: Vec<Field>,
}

#[derive(Deserialize)]
struct Field {
    #[serde(rename = "@Name")]
    name: Option<String>,
    #[serde(default, rename = "$text")]
    value: String,
}

impl EventRecord {
    pub(crate) fn parse(xml: &str) -> Option<Self> {
        let event: Event = quick_xml::de::from_str(xml).ok()?;
        let source = event.system.provider.name;
        if source.trim().is_empty() {
            return None;
        }
        let code = event.system.code;
        let time_iso = event.system.time_created.time;
        let time_secs = Timestamp::from_iso_string(&time_iso).ok()?.secs;
        let mut event_data = Map::new();
        let mut unnamed = 0;
        for field in event.event_data.fields {
            let name = field.name.unwrap_or_else(|| {
                unnamed += 1;
                format!("Data{unnamed}")
            });
            event_data.insert(name, Value::String(field.value.trim().to_owned()));
        }
        let summary = event_data
            .iter()
            .filter_map(|(key, value)| {
                let text = value.as_str()?;
                (!text.is_empty()).then(|| format!("{key}={text}"))
            })
            .take(6)
            .collect::<Vec<_>>()
            .join("; ");
        let sample_message = if summary.is_empty() {
            format!("{source} event {code}")
        } else {
            summary.chars().take(300).collect()
        };
        Some(Self {
            source,
            code,
            time_iso,
            time_secs,
            level: event.system.level,
            sample_message,
            event_data,
        })
    }
}

#[cfg(test)]
mod cap_tests {
    use super::truncate_to_cap;

    #[test]
    fn a_full_page_is_exact_and_one_more_row_marks_overflow() {
        let mut exact = vec![1, 2, 3];
        assert!(!truncate_to_cap(&mut exact, 3));
        assert_eq!(exact, [1, 2, 3]);
        let mut more = vec![1, 2, 3, 4];
        assert!(truncate_to_cap(&mut more, 3));
        assert_eq!(more, [1, 2, 3], "the newest rows are kept");
    }
}

#[cfg(test)]
mod tests {

    fn record(code: u64) -> EventRecord {
        EventRecord {
            source: "Test".into(),
            code,
            time_iso: "2026-06-12T10:00:00Z".into(),
            time_secs: 1_781_258_400,
            level: Some(2),
            sample_message: String::new(),
            event_data: Map::new(),
        }
    }

    /// A clock the test moves, and a log that answers from a script.
    fn read_scripted(
        row_cap: usize,
        script: Vec<Fetched>,
        seconds_per_wait: u64,
    ) -> (Vec<u64>, bool, usize) {
        use std::cell::Cell;
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        let asked = Cell::new(0);
        let mut script = script.into_iter();
        let (records, incomplete) = read_capped(
            row_cap,
            16,
            EVENT_QUERY_PATIENCE,
            || start + elapsed.get(),
            |_| {
                asked.set(asked.get() + 1);
                let answer = script.next().unwrap_or(Fetched::TimedOut);
                if matches!(answer, Fetched::TimedOut) {
                    elapsed.set(elapsed.get() + Duration::from_secs(seconds_per_wait));
                }
                answer
            },
        );
        (
            records.into_iter().map(|r| r.code).collect(),
            incomplete,
            asked.get(),
        )
    }

    #[test]
    fn a_slow_event_log_is_asked_again_until_its_patience_runs_out() {
        // Three silent waits used to end the query. A log that answers after
        // a few seconds is complete.
        let slow = vec![
            Fetched::TimedOut,
            Fetched::TimedOut,
            Fetched::TimedOut,
            Fetched::TimedOut,
            Fetched::Rows(vec![Some(record(1)), Some(record(2))]),
            Fetched::End,
        ];
        assert_eq!(read_scripted(50, slow, 1), (vec![1, 2], false, 6));
        // A log that never answers is given up on after the patience, not
        // asked forever, and the page is reported incomplete.
        let (rows, incomplete, asked) = read_scripted(50, Vec::new(), 1);
        assert!(rows.is_empty() && incomplete);
        assert_eq!(asked, 6, "five seconds of patience, one-second waits");
        // The patience restarts after each record that arrives.
        let stop_start = vec![
            Fetched::TimedOut,
            Fetched::TimedOut,
            Fetched::TimedOut,
            Fetched::Rows(vec![Some(record(1))]),
            Fetched::TimedOut,
            Fetched::TimedOut,
            Fetched::TimedOut,
            Fetched::Rows(vec![Some(record(2))]),
            Fetched::End,
        ];
        assert_eq!(read_scripted(50, stop_start, 1), (vec![1, 2], false, 9));
    }

    #[test]
    fn a_page_stops_at_its_cap_and_reports_what_it_could_not_read() {
        let full = vec![
            Fetched::Rows(vec![Some(record(1)), Some(record(2))]),
            Fetched::Rows(vec![Some(record(3))]),
            Fetched::Rows(vec![Some(record(4))]),
        ];
        assert_eq!(read_scripted(3, full, 1), (vec![1, 2, 3], false, 2));
        let unreadable = vec![
            Fetched::Rows(vec![Some(record(1)), None, Some(record(3))]),
            Fetched::End,
        ];
        assert_eq!(read_scripted(50, unreadable, 1), (vec![1, 3], true, 2));
        for broken in [Fetched::Failed, Fetched::Rows(Vec::new())] {
            let script = vec![Fetched::Rows(vec![Some(record(1))]), broken];
            assert_eq!(read_scripted(50, script, 1), (vec![1], true, 2));
        }
    }

    #[test]
    fn an_unread_supplement_is_a_row_without_a_time() {
        let row = unread_supplement_row("System", "Display", 4101);
        assert_eq!(row["LogFile"], "System");
        assert_eq!(row["SourceName"], "Display");
        assert_eq!(row["EventCode"], 4101);
        assert_eq!(row["Incomplete"], true);
        assert!(row.get("TimeGenerated").is_none());
        // Not an error row, so error counts ignore it, and it belongs to the
        // page it stands in for.
        assert!(!wfdiag_native_issues::evidence::is_error_log_row(&row));
        assert_eq!(
            wfdiag_native_issues::evidence::supplement_page(&row),
            Some(0)
        );
    }
    use super::*;

    const EVENT: &str = r"<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'>
        <System><Provider Name='Microsoft-Windows-Kernel-Power' Guid='{abc}'/>
        <EventID Qualifiers='0'>41</EventID><Level>1</Level>
        <TimeCreated SystemTime='2026-12-13T07:01:02.1234567Z'/></System>
        <EventData><Data Name='BugcheckCode'>55</Data><Data> a &amp; b </Data>
        <Data Name='empty'/></EventData></Event>";

    #[test]
    fn both_attribute_delimiters_decode_the_same_crash() {
        let event = EventRecord::parse(EVENT).expect("single quotes");
        assert_eq!(
            Some(&event),
            EventRecord::parse(&EVENT.replace('\'', "\"")).as_ref()
        );
        assert_eq!(event.source, "Microsoft-Windows-Kernel-Power");
        assert_eq!(event.code, 41);
        assert_eq!(event.level, Some(1));
        assert_eq!(event.event_data["BugcheckCode"], "55");
        assert_eq!(event.event_data["Data1"], "a & b");
        assert_eq!(event.event_data["empty"], "");
    }

    #[test]
    fn missing_or_malformed_required_fields_are_not_empty_search_results() {
        assert!(EventRecord::parse(&EVENT.replace("SystemTime=", "Other=")).is_none());
        assert!(EventRecord::parse(&EVENT.replace(">41<", ">bad<")).is_none());
        assert!(EventRecord::parse(&EVENT.replace("Name=", "OtherName=")).is_none());
        assert!(EventRecord::parse("<Event><System>").is_none());
    }
}

#[cfg(test)]
mod supplement_tests {
    //! Real records; see `fixtures/README.md` for how they were captured and
    //! scrubbed. The display recovery is synthetic.
    use super::*;
    use serde_json::json;
    use wfdiag_native_issues::evidence::{APPLICATION_REPORTS, ERROR_REPORT_FIELDS};

    const APP_ERROR: &str = include_str!("fixtures/app_error_1000.xml");
    const APP_HANG: &str = include_str!("fixtures/app_hang_1002.xml");
    const CRASH_REPORT: &str = include_str!("fixtures/wer_appcrash_1001.xml");
    const HANG_REPORT: &str = include_str!("fixtures/wer_apphang_1001.xml");
    const PACKAGED_REPORT: &str = include_str!("fixtures/wer_packaged_hang_1001.xml");
    const DISPLAY: &str = include_str!("fixtures/display_recovery_4101.xml");

    fn record(xml: &str) -> EventRecord {
        EventRecord::parse(xml).expect("fixture")
    }

    #[test]
    fn the_boot_record_carries_its_own_start_time() {
        let boot = record(include_str!("fixtures/boot_started_12.xml"));
        // Logged half a second later, and reported 12 seconds earlier by WMI
        // on the capture machine after its clock had been corrected.
        assert_eq!(boot.time_iso, "2026-12-14T01:25:50.9808189Z");
        assert_eq!(
            boot_started(&boot)
                .map(|start| start.to_iso_string())
                .as_deref(),
            Some("2026-12-14T01:25:50Z")
        );
        assert_eq!(boot_started(&record(APP_ERROR)), None);
    }

    #[test]
    fn a_report_filter_sits_beside_the_system_predicates() {
        let system = [
            "Provider[@Name='Windows Error Reporting']".to_owned(),
            "(EventID=1001)".to_owned(),
        ];
        assert_eq!(
            event_xpath(604_800_000, &system, None),
            "*[System[TimeCreated[timediff(@SystemTime) <= 604800000] and \
             Provider[@Name='Windows Error Reporting'] and (EventID=1001)]]"
        );
        assert_eq!(
            event_xpath(
                604_800_000,
                &system,
                Some(&event_name_predicate(&["APPCRASH", "BEX64"]))
            ),
            "*[System[TimeCreated[timediff(@SystemTime) <= 604800000] and \
             Provider[@Name='Windows Error Reporting'] and (EventID=1001)] and \
             EventData[Data='APPCRASH' or Data='BEX64']]"
        );
        // The names go into the query unescaped.
        assert!(
            APPLICATION_REPORTS
                .iter()
                .all(|name| name.bytes().all(|b| b.is_ascii_alphanumeric()))
        );
    }

    #[test]
    fn a_real_crash_report_keeps_only_its_type_program_and_version() {
        let report = record(CRASH_REPORT);
        assert_eq!((report.code, report.level), (1001, Some(4)));
        assert!(
            report.event_data["AttachedFiles"]
                .as_str()
                .is_some_and(|files| files.contains(r"C:\Users\fixture\"))
        );
        let row = supplementary_row("Application", &report, ERROR_REPORT_FIELDS).unwrap();
        assert_eq!(
            row,
            json!({
                "LogFile": "Application",
                "TimeGenerated": "2026-12-15T11:10:07.0232082Z",
                "Type": "Information",
                "SourceName": "Windows Error Reporting",
                "EventCode": 1001,
                "Message": "EventName=APPCRASH; P1=ExampleApp.exe; P2=3.4.0.0",
                "EventData": {"EventName": "APPCRASH", "P1": "ExampleApp.exe", "P2": "3.4.0.0"},
            })
        );
        let text = row.to_string();
        assert!(!text.contains("fixture") && !text.contains("ReportArchive"));
    }

    /// Older builds write the same report as an unnamed list. A user posted
    /// this Windows 8 record publicly (see `fixtures/README.md`).
    #[test]
    fn an_older_unnamed_crash_report_yields_the_same_three_fields() {
        let report = record(include_str!("fixtures/wer_appcrash_1001_classic.xml"));
        assert_eq!((report.code, report.level), (1001, Some(4)));
        assert_eq!(report.event_data["Data3"], "APPCRASH");
        assert!(!report.event_data.contains_key("EventName"));
        let row = supplementary_row("Application", &report, ERROR_REPORT_FIELDS).unwrap();
        assert_eq!(
            row["EventData"],
            json!({"EventName": "APPCRASH", "P1": "explorer.exe", "P2": "6.2.9200.16433"})
        );
        assert_eq!(
            row["Message"],
            "EventName=APPCRASH; P1=explorer.exe; P2=6.2.9200.16433"
        );
        let text = row.to_string();
        assert!(!text.contains("fixture") && !text.contains("ReportArchive"));
    }

    #[test]
    fn an_error_record_stays_on_the_error_page_and_a_recovery_keeps_no_data() {
        assert!(
            supplementary_row("Application", &record(APP_ERROR), ERROR_REPORT_FIELDS).is_none()
        );
        let recovery = record(DISPLAY);
        assert_eq!(recovery.event_data["Data1"], "nvlddmkm");
        assert_eq!(
            supplementary_row("System", &recovery, &[]).unwrap(),
            json!({
                "LogFile": "System",
                "TimeGenerated": "2026-12-16T20:14:03.0000000Z",
                "Type": "Warning",
                "SourceName": "Display",
                "EventCode": 4101,
                "Message": "Display event 4101",
                "EventData": {},
            })
        );
    }

    /// What the detector and the guides make of one `event_logs` result.
    fn guide_view(
        rows: Vec<Value>,
        now: &str,
    ) -> (Option<String>, wfdiag_native_issues::guidance::Insights) {
        use wfdiag_native_issues::{
            TaskResult, Timestamp, guidance::Insights, issue_catalog::DetectCtx,
            issue_detector::detect_event_log_errors,
        };
        let results = std::collections::HashMap::from([(
            "event_logs".to_owned(),
            TaskResult {
                success: true,
                output: Value::Array(rows).to_string(),
                error: None,
                duration_ms: 1,
            },
        )]);
        let ctx = DetectCtx {
            results: &results,
            now: Timestamp::from_iso_string(now).unwrap(),
            temp_file_count: None,
            parsed_cache: std::cell::RefCell::default(),
        };
        (
            detect_event_log_errors(&ctx).map(|found| found.description),
            Insights::collect(&ctx),
        )
    }

    fn programs(insights: &wfdiag_native_issues::guidance::Insights) -> Vec<(String, u64)> {
        let mut seen: Vec<_> = insights
            .applications
            .iter()
            .map(|failure| (failure.id.name().to_owned(), failure.code))
            .collect();
        seen.sort();
        seen
    }

    /// The whole path the guides see: collector rows, the error count, log
    /// coverage, the application list and the display timeline.
    #[test]
    fn collected_rows_reach_the_guides_without_inflating_the_error_count() {
        use wfdiag_native_issues::guidance::TimelineSource;
        let mut rows = vec![
            error_row("Application", &record(APP_ERROR)),
            error_row("Application", &record(APP_HANG)),
        ];
        rows.extend(supplementary_row("System", &record(DISPLAY), &[]));
        for report in [CRASH_REPORT, HANG_REPORT, PACKAGED_REPORT] {
            rows.extend(supplementary_row(
                "Application",
                &record(report),
                ERROR_REPORT_FIELDS,
            ));
        }
        assert_eq!(rows.len(), 6);
        let (errors, insights) = guide_view(rows, "2026-12-18T12:00:00Z");
        assert_eq!(
            errors.as_deref(),
            Some("Found 2 error(s) in system event logs.")
        );
        assert!(insights.error_log_checked && insights.error_log_floor.is_none());
        // A packaged-app report names a package, never an executable.
        assert_eq!(
            programs(&insights),
            [
                ("exampleapp.exe".to_owned(), 1000),
                ("exampleapp.exe".to_owned(), 1001),
                ("explorer.exe".to_owned(), 1001),
                ("explorer.exe".to_owned(), 1002),
            ]
        );
        assert_eq!(
            insights
                .events
                .iter()
                .filter(|event| event.source == TimelineSource::Display)
                .count(),
            1
        );
        assert!(insights.details.iter().any(|detail| {
            detail.title == "Display timeout"
                && detail
                    .detail
                    .starts_with("Driver recovery recorded at 2026-12-16 20:14 UTC.")
        }));
    }

    #[test]
    fn an_older_builds_unnamed_records_lead_to_the_same_program() {
        let error = include_str!("fixtures/app_error_1000_classic.xml");
        let report = include_str!("fixtures/wer_appcrash_1001_classic.xml");
        let rows = vec![
            error_row("Application", &record(error)),
            supplementary_row("Application", &record(report), ERROR_REPORT_FIELDS).unwrap(),
        ];
        let (errors, insights) = guide_view(rows, "2013-01-27T12:00:00Z");
        assert_eq!(
            errors.as_deref(),
            Some("Found 1 error(s) in system event logs.")
        );
        assert_eq!(
            programs(&insights),
            [
                ("explorer.exe".to_owned(), 1000),
                ("explorer.exe".to_owned(), 1001)
            ]
        );
    }
}
