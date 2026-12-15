//! Window a retained timeline by observed instants. Calendar dates and intervals
//! never get promoted to a precise crash time. Local clock changes are explicit.
use super::{Case, RecordingNote, Symptom, TimelineItem};
use crate::Timestamp;
use jiff::{
    Timestamp as Instant,
    tz::{AmbiguousOffset, TimeZone},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimelineSource {
    #[default]
    Legacy,
    Update,
    Application,
    Display,
    Critical,
    Dump,
    Power,
    InstallDate,
    Between(Timestamp),
    Recording,
    Mark,
    Scan,
    Action,
    Feedback,
    Recheck,
}

impl TimelineSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Legacy => "Saved evidence",
            Self::Update => "Windows Update history",
            Self::Application => "Application error log",
            Self::Display => "System display log",
            Self::Critical => "System event summary",
            Self::Dump => "Crash dump",
            Self::Power => "Windows power log",
            Self::InstallDate => "Installed programs · day only",
            Self::Between(_) => "Between observations",
            Self::Recording | Self::Mark => "Live Monitor",
            Self::Scan => "Diagnostic session",
            Self::Action => "Action history",
            Self::Feedback => "User observation",
            Self::Recheck => "Recheck",
        }
    }

    const fn task(self) -> Option<&'static str> {
        match self {
            Self::Update => Some("windows_update_events"),
            Self::Application | Self::Display => Some("event_logs"),
            Self::Critical => Some("event_codes_critical"),
            Self::Dump => Some("minidump"),
            Self::Power => Some("sleep_history"),
            Self::InstallDate => Some("installed_programs"),
            _ => None,
        }
    }

    const fn guide(self) -> Option<Symptom> {
        match self {
            Self::Power => Some(Symptom::Sleep),
            Self::Display => Some(Symptom::Gaming),
            Self::Update => Some(Symptom::Update),
            Self::Application | Self::Critical | Self::Dump => Some(Symptom::Crash),
            Self::Mark | Self::Recording => Some(Symptom::Slow),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum IncidentAction {
    Calendar(Option<i64>),
    Hour(Option<usize>),
    Minute(Option<usize>),
    Utc(bool),
    Search,
    RecentQuarterHour,
    RecentHour,
    Around(Timestamp),
    All,
}

#[derive(Clone, Copy, Debug)]
struct Window {
    start: i64,
    end: i64,
}
impl Window {
    fn around(second: i64) -> Self {
        Self {
            start: second.saturating_sub(900),
            end: second.saturating_add(900),
        }
    }
    fn contains(self, at: i64) -> bool {
        (self.start..=self.end).contains(&at)
    }
}

#[derive(Debug, Clone)]
pub struct IncidentBrowser {
    local: Option<TimeZone>,
    utc: bool,
    calendar: Option<i64>,
    hour: Option<usize>,
    minute: Option<usize>,
    windows: Vec<Window>,
    problem: Option<&'static str>,
}

impl Default for IncidentBrowser {
    fn default() -> Self {
        Self::with_zone(TimeZone::try_system_with_tz_env(None).ok())
    }
}

#[derive(Debug)]
pub struct IncidentRow {
    pub time: String,
    pub source: &'static str,
    pub title: String,
    pub detail: String,
    pub inspect: Option<&'static str>,
}

#[derive(Debug)]
pub struct IncidentReport {
    pub summary: String,
    pub coverage: String,
    pub events: Vec<IncidentRow>,
    pub uncertain: Vec<IncidentRow>,
    pub more: bool,
    pub suggestion: Symptom,
}

impl IncidentBrowser {
    fn with_zone(local: Option<TimeZone>) -> Self {
        Self {
            utc: local.is_none(),
            local,
            calendar: None,
            hour: None,
            minute: None,
            windows: vec![],
            problem: None,
        }
    }

    #[must_use]
    pub const fn utc(&self) -> bool {
        self.utc
    }
    #[must_use]
    pub const fn calendar(&self) -> Option<i64> {
        self.calendar
    }
    #[must_use]
    pub const fn hour(&self) -> Option<usize> {
        self.hour
    }
    #[must_use]
    pub const fn minute(&self) -> Option<usize> {
        self.minute
    }
    #[must_use]
    pub const fn problem(&self) -> Option<&'static str> {
        self.problem
    }

    fn zone(&self) -> TimeZone {
        if self.utc {
            TimeZone::UTC
        } else {
            self.local.clone().unwrap_or(TimeZone::UTC)
        }
    }

    fn chosen_windows(&self) -> Result<Vec<Window>, &'static str> {
        let day = self
            .calendar
            .and_then(|s| Instant::from_second(s).ok())
            .ok_or("Choose a calendar date first.")?;
        // CalendarDatePicker carries an instant corresponding to the selected
        // LOCAL day, even when the user enters a UTC wall clock reading.
        let date = self
            .local
            .clone()
            .unwrap_or(TimeZone::UTC)
            .to_datetime(day)
            .date();
        let hour = self
            .hour
            .filter(|h| *h < 24)
            .and_then(|h| i8::try_from(h).ok())
            .ok_or("Choose the hour.")?;
        let minute = self
            .minute
            .filter(|m| *m < 60)
            .and_then(|m| i8::try_from(m).ok())
            .ok_or("Choose the minute.")?;
        let time = date.at(hour, minute, 0, 0);
        let zone = self.zone();
        let instant = |offset: jiff::tz::Offset| {
            offset
                .to_timestamp(time)
                .map(|t| Window::around(t.as_second()))
                .map_err(|_| "Choose another time.")
        };
        match zone.to_ambiguous_timestamp(time).offset() {
            AmbiguousOffset::Gap { .. } => Err(
                "This local time was skipped when clocks changed. Choose another time or use UTC.",
            ),
            AmbiguousOffset::Fold { before, after } => Ok(vec![instant(before)?, instant(after)?]),
            AmbiguousOffset::Unambiguous { offset } => Ok(vec![instant(offset)?]),
        }
    }

    pub fn apply(&mut self, action: IncidentAction, now: Timestamp) {
        self.problem = None;
        match action {
            IncidentAction::Calendar(day) => self.calendar = day,
            IncidentAction::Hour(hour) => self.hour = hour,
            IncidentAction::Minute(minute) => self.minute = minute,
            IncidentAction::Utc(utc) => {
                self.utc = utc || self.local.is_none();
                if !utc && self.local.is_none() {
                    self.problem = Some("The local time zone is unavailable. Showing UTC.");
                }
            }
            IncidentAction::Search => match self.chosen_windows() {
                Ok(windows) => self.windows = windows,
                Err(message) => self.problem = Some(message),
            },
            IncidentAction::Around(at) => self.windows = vec![Window::around(at.secs)],
            IncidentAction::RecentHour | IncidentAction::RecentQuarterHour => {
                let seconds = if matches!(action, IncidentAction::RecentHour) {
                    3600
                } else {
                    900
                };
                self.windows = vec![Window {
                    start: now.secs.saturating_sub(seconds),
                    end: now.secs,
                }];
            }
            IncidentAction::All => self.windows.clear(),
        }
    }

    fn wall(&self, seconds: i64) -> String {
        Instant::from_second(seconds).map_or_else(
            |_| "Time unavailable".into(),
            |value| {
                let zone = self.zone();
                let civil = zone.to_datetime(value);
                if self.utc {
                    format!("{} UTC", civil.strftime("%Y-%m-%d %H:%M:%S"))
                } else {
                    format!(
                        "{} {}",
                        civil.strftime("%Y-%m-%d %H:%M:%S"),
                        zone.to_offset(value)
                    )
                }
            },
        )
    }

    fn heading(&self) -> String {
        let zone = self.zone();
        let name = if self.utc {
            "UTC"
        } else {
            zone.iana_name().unwrap_or("Local time")
        };
        if self.windows.is_empty() {
            return format!("Recent events · {name}");
        }
        let span = self
            .windows
            .iter()
            .map(|w| format!("{} – {}", self.wall(w.start), self.wall(w.end)))
            .collect::<Vec<_>>()
            .join("\n");
        if self.windows.len() > 1 {
            format!("{name} · This time occurred twice. Both windows are shown.\n{span}")
        } else {
            format!("{name} · {span}")
        }
    }

    fn in_scope(&self, item: &TimelineItem) -> bool {
        self.windows.is_empty()
            || self.windows.iter().any(|&window| match item.source {
                TimelineSource::Between(earlier) => {
                    earlier.secs.min(item.at.secs) <= window.end
                        && earlier.secs.max(item.at.secs) >= window.start
                }
                TimelineSource::InstallDate => {
                    Instant::from_second(item.at.secs).is_ok_and(|day| {
                        let target = TimeZone::UTC.to_datetime(day).date();
                        let zone = self.zone();
                        Instant::from_second(window.start)
                            .is_ok_and(|start| zone.to_datetime(start).date() <= target)
                            && Instant::from_second(window.end)
                                .is_ok_and(|end| zone.to_datetime(end).date() >= target)
                    })
                }
                _ => window.contains(item.at.secs),
            })
    }

    fn row(&self, item: &TimelineItem, current: Option<&Case>) -> IncidentRow {
        let time = match item.source {
            TimelineSource::InstallDate => item.at.format("%Y-%m-%d"),
            TimelineSource::Between(a) => format!(
                "{} – {}",
                self.wall(a.secs.min(item.at.secs)),
                self.wall(a.secs.max(item.at.secs))
            ),
            _ => self.wall(item.at.secs),
        };
        let inspect = item
            .source
            .task()
            .filter(|_| current.is_some_and(|c| c.insights.events.contains(item)));
        IncidentRow {
            time,
            source: item.source.label(),
            title: item.title.clone(),
            detail: item.detail.clone(),
            inspect,
        }
    }

    fn next_check(&self, precise: &[&TimelineItem]) -> Symptom {
        precise
            .iter()
            .filter_map(|e| {
                let guide = e.source.guide()?;
                let distance = self
                    .windows
                    .iter()
                    .map(|w| e.at.secs.abs_diff(i64::midpoint(w.start, w.end)))
                    .min()
                    .unwrap_or(0);
                Some(((guide == Symptom::Slow, distance), guide))
            })
            .min_by_key(|(score, _)| *score)
            .map_or(Symptom::Crash, |(_, guide)| guide)
    }

    /// Include nearby Windows events from a still-unattached recording.
    /// Separate imprecise change intervals before imposing the display cap.
    #[must_use]
    pub fn project(
        &self,
        entries: &[TimelineItem],
        current: Option<&Case>,
        recent: &[std::sync::Arc<Case>],
        clip: Option<&RecordingNote>,
        expanded: bool,
    ) -> IncidentReport {
        let mut extra = Vec::new();
        if let Some(clip) = clip {
            extra.extend(clip.nearby.iter().cloned());
            extra.extend(
                clip.marks
                    .iter()
                    .enumerate()
                    .map(|(index, &at)| TimelineItem {
                        source: TimelineSource::Mark,
                        at,
                        title: "Slowdown marked".into(),
                        detail: clip.mark_detail(index).unwrap_or_else(|| {
                            "Marked by the user during a performance recording.".into()
                        }),
                    }),
            );
        }
        let mut matched = entries
            .iter()
            .chain(&extra)
            .filter(|item| self.in_scope(item))
            .collect::<Vec<_>>();
        matched.sort_by(|a, b| {
            b.at.cmp(&a.at)
                .then(a.title.cmp(&b.title))
                .then(a.detail.cmp(&b.detail))
        });
        matched.dedup_by(|a, b| a.at == b.at && a.title == b.title && a.detail == b.detail);
        let (precise, uncertain): (Vec<_>, Vec<_>) = matched.into_iter().partition(|item| {
            !matches!(
                item.source,
                TimelineSource::Between(_) | TimelineSource::InstallDate | TimelineSource::Legacy
            )
        });
        let covered = self.windows.iter().all(|window| {
            current
                .into_iter()
                .chain(recent.iter().map(AsRef::as_ref))
                .any(|c| {
                    if !c.insights.error_log_checked {
                        return false;
                    }
                    let end = c
                        .rechecks
                        .iter()
                        .rev()
                        .find(|r| {
                            r.coverage
                                .as_ref()
                                .is_some_and(|s| s.collected.iter().any(|i| i == "event_logs"))
                        })
                        .map_or(c.at, |r| r.at)
                        .secs;
                    window.start >= end.saturating_sub(7 * 86400) && window.end <= end
                })
        });
        let coverage = if !covered {
            "The checked Windows error logs do not cover the entire selected period. Missing evidence cannot rule out a problem."
        } else if precise.is_empty() {
            if self.windows.is_empty() {
                "Run a scan to collect timeline evidence."
            } else {
                "No matching events in the checked period."
            }
        } else {
            "Nearby events are clues. Timing alone cannot establish the cause."
        };
        let suggestion = self.next_check(&precise);
        let total = precise.len() + uncertain.len();
        let limit = if expanded { 120 } else { 16 };
        let direct = precise.len().min(limit);
        IncidentReport {
            summary: if total > 120 {
                format!(
                    "{}\nShowing up to 120 of {total} results. Choose a narrower period for older events.",
                    self.heading()
                )
            } else {
                self.heading()
            },
            coverage: coverage.into(),
            suggestion,
            events: precise
                .into_iter()
                .take(direct)
                .map(|i| self.row(i, current))
                .collect(),
            uncertain: uncertain
                .into_iter()
                .take(limit - direct)
                .map(|i| self.row(i, current))
                .collect(),
            more: total > 16,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(secs: i64) -> TimelineItem {
        TimelineItem {
            source: TimelineSource::Display,
            at: Timestamp::from_secs(secs),
            title: "Driver recovery".into(),
            detail: "Display".into(),
        }
    }
    fn pick(date: &str, h: usize, m: usize) -> IncidentBrowser {
        let mut browser =
            IncidentBrowser::with_zone(Some(TimeZone::get("America/New_York").unwrap()));
        let day = date.parse::<Instant>().unwrap().as_second();
        for action in [
            IncidentAction::Calendar(Some(day)),
            IncidentAction::Hour(Some(h)),
            IncidentAction::Minute(Some(m)),
            IncidentAction::Search,
        ] {
            browser.apply(action, Timestamp::from_secs(day));
        }
        browser
    }
    #[test]
    fn skipped_and_repeated_hours_are_explicit() {
        let gap = pick("2026-03-08T12:00:00Z", 2, 30);
        assert!(gap.problem().unwrap().contains("skipped"));
        let mut fold = pick("2026-11-01T12:00:00Z", 1, 30);
        assert_eq!(fold.windows.len(), 2);
        let times = ["2026-11-01T05:30:00Z", "2026-11-01T06:30:00Z"]
            .map(|s| event(s.parse::<Instant>().unwrap().as_second()));
        let report = fold.project(&times, None, &[], None, false);
        assert_eq!(report.events.len(), 2);
        assert!(report.summary.contains("twice"));
        assert_ne!(report.events[0].time, report.events[1].time);
        fold.apply(IncidentAction::Utc(true), Timestamp::from_secs(0));
        assert!(
            fold.project(&times, None, &[], None, false).events[0]
                .time
                .contains("UTC")
        );
    }
    #[test]
    fn a_mark_opens_its_recording_with_or_without_a_saved_session() {
        let mut browser = IncidentBrowser::with_zone(Some(TimeZone::UTC));
        let at = Timestamp::from_secs(3_600);
        let mut update = event(4_499);
        update.source = TimelineSource::Update;
        let clip = RecordingNote {
            at,
            summary: String::new(),
            marks: vec![at],
            nearby: vec![event(3_590), update],
            windows: Vec::new(),
            pressure: None,
        };
        browser.apply(IncidentAction::Around(at), at);
        let report = browser.project(&[event(3_590), event(1)], None, &[], Some(&clip), false);
        assert_eq!(report.events.len(), 3);
        assert_eq!(report.suggestion, Symptom::Gaming);
        assert!(
            report
                .events
                .iter()
                .any(|row| row.title == "Slowdown marked")
        );
        browser.apply(IncidentAction::RecentQuarterHour, at);
        assert_eq!(
            browser
                .project(&[], None, &[], Some(&clip), false)
                .events
                .len(),
            2
        );
        browser.apply(IncidentAction::All, at);
        assert_eq!(browser.project(&[], None, &[], None, false).events.len(), 0);
    }

    #[test]
    fn before_display_limit_across_midnight_and_deduplicated() {
        let b = pick("2026-12-15T12:00:00Z", 0, 3);
        let s = "2026-12-15T04:58:00Z"
            .parse::<Instant>()
            .unwrap()
            .as_second();
        let mut rows = (0..150).map(|i| event(s + 10_000 + i)).collect::<Vec<_>>();
        let mut interval = event(s + 2000);
        interval.source = TimelineSource::Between(Timestamp::from_secs(s - 100));
        rows.extend([event(s), event(s), interval]);
        let r = b.project(&rows, None, &[], None, false);
        assert_eq!(r.events.len(), 1);
        assert_eq!(r.uncertain.len(), 1);
        assert_eq!(r.suggestion, Symptom::Gaming);
        assert!(r.coverage.contains("do not cover"));
        let mut c = Case::new(
            "case".into(),
            Timestamp::from_secs(s + 20_000),
            None,
            &[],
            super::super::Insights::default(),
        );
        c.insights.error_log_checked = true;
        assert!(
            b.project(&[], Some(&c), &[], None, false)
                .coverage
                .contains("No matching")
        );
    }
}
