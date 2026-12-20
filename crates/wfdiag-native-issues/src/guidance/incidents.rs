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
    Boot,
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
            Self::Boot => "Boot performance",
            Self::InstallDate => "Installed programs · day only",
            Self::Between(_) => "Between observations",
            Self::Recording | Self::Mark => "Live Monitor",
            Self::Scan => "Diagnostic session",
            Self::Action => "Action history",
            Self::Feedback => "User observation",
            Self::Recheck => "Recheck",
        }
    }

    const fn lane(self) -> &'static str {
        match self {
            Self::Dump => "Crash dumps",
            Self::Critical => "Critical events",
            Self::Application | Self::Display => "Applications and graphics",
            Self::Power | Self::Boot => "Power and startup",
            Self::Update => "Windows Update",
            Self::Recording | Self::Mark => "Recordings",
            Self::Action | Self::Recheck | Self::Feedback => "Repairs and follow-up",
            Self::Legacy | Self::InstallDate | Self::Between(_) | Self::Scan => "Sessions",
        }
    }
    const fn task(self) -> Option<&'static str> {
        match self {
            Self::Update => Some("windows_update_events"),
            Self::Application | Self::Display => Some("event_logs"),
            Self::Critical => Some("event_codes_critical"),
            Self::Dump => Some("minidump"),
            Self::Power => Some("sleep_history"),
            Self::Boot => Some("boot_performance"),
            Self::InstallDate => Some("installed_programs"),
            _ => None,
        }
    }

    const fn guide(self) -> Option<Symptom> {
        match self {
            Self::Power => Some(Symptom::Sleep),
            Self::Boot => Some(Symptom::Startup),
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
    focus: Option<i64>,
    start: i64,
    end: i64,
}
impl Window {
    fn around(second: i64) -> Self {
        Self {
            focus: Some(second),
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
    pub at: Option<Timestamp>,
    pub time: String,
    pub source: &'static str,
    pub title: String,
    pub detail: String,
    pub inspect: Option<&'static str>,
}

/// A mark for one time interval. The jump always uses a real observation,
/// never the midpoint of an empty interval.
#[derive(Debug, Default)]
pub struct IncidentBar {
    pub records: usize,
    pub anchor: Option<Timestamp>,
    pub label: String,
}

#[derive(Debug)]
pub struct IncidentPlot {
    pub lanes: std::collections::BTreeMap<&'static str, Vec<IncidentBar>>,
    /// An observed sleep interval in this window and its wake anchor.
    pub sleep: Option<(super::inspect::Band, Timestamp)>,
    pub start: String,
    pub end: String,
    pub bars: Vec<IncidentBar>,
}
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum IncidentNext {
    Guide(Symptom),
    CollectLogs,
    Record,
}

#[derive(Debug)]
pub struct IncidentReport {
    pub plot: Option<IncidentPlot>,
    pub summary: String,
    pub coverage: String,
    pub events: Vec<IncidentRow>,
    pub uncertain: Vec<IncidentRow>,
    pub more: bool,
    pub suggestion: IncidentNext,
    pub selected: Option<String>,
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
                    focus: None,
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
        let inspect = item.source.task().filter(|_| {
            current.is_some_and(|c| {
                c.insights.events.contains(item)
                    || item.source == TimelineSource::Boot
                        && c.insights.boots.iter().any(|(at, _)| *at == item.at)
            })
        });
        IncidentRow {
            at: (!matches!(
                item.source,
                TimelineSource::Between(_) | TimelineSource::InstallDate | TimelineSource::Legacy
            ))
            .then_some(item.at),
            time,
            source: item.source.label(),
            title: item.title.clone(),
            detail: item.detail.clone(),
            inspect,
        }
    }

    /// Rows arrive deduplicated, ordered newest first, with date-only and
    /// interval entries already separated. Start a new bucket for each
    /// equal fraction of the actual time axis, including empty spans.
    fn plot(&self, precise: &[&TimelineItem], current: Option<&Case>) -> Option<IncidentPlot> {
        let start = precise.last()?.at;
        let end = precise.first()?.at;
        let span = end.secs.abs_diff(start.secs);
        let len = usize::try_from(span.min(11)).ok()? + 1;
        let empty = || (0..len).map(|_| IncidentBar::default()).collect::<Vec<_>>();
        let mut bars = empty();
        let mut lanes = std::collections::BTreeMap::new();
        for item in precise {
            let position = u128::from(item.at.secs.abs_diff(start.secs))
                * u128::try_from(len).ok()?
                / (u128::from(span) + 1);
            let i = usize::try_from(position).ok()?;
            let track = lanes.entry(item.source.lane()).or_insert_with(empty);
            for bar in [bars.get_mut(i)?, track.get_mut(i)?] {
                bar.records += 1;
                if bar.anchor.is_none() {
                    bar.anchor = Some(item.at);
                    bar.label = format!("{} · {}", self.wall(item.at.secs), item.source.label());
                }
            }
        }
        let sleep = current.and_then(|case| {
            let wake = case.insights.last_wake?;
            let fact = case.insights.measurements.facts.get("sleep_history")?;
            let item = fact.dataset.items.iter().find(|i| i.until == Some(wake))?;
            let entered = item.at?;
            if fact.historical
                || !precise
                    .iter()
                    .any(|v| v.source == TimelineSource::Power && v.at == entered)
                || !precise
                    .iter()
                    .any(|v| v.source == TimelineSource::Power && v.at == wake)
                || precise
                    .iter()
                    .any(|v| v.source == TimelineSource::Boot && (entered..=wake).contains(&v.at))
            {
                return None;
            }
            let mut band = super::inspect::Band::timed(item, start, end)?;
            band.label = format!(
                "Low power · {} to {} · {} seconds",
                self.wall(entered.secs),
                self.wall(wake.secs),
                wake.secs.checked_sub(entered.secs)?
            );
            Some((band, wake))
        });
        Some(IncidentPlot {
            sleep,
            lanes,
            start: self.wall(start.secs),
            end: self.wall(end.secs),
            bars,
        })
    }

    fn next_check(&self, visible: &[&TimelineItem], covered: bool) -> IncidentNext {
        let choice = visible
            .iter()
            .filter_map(|event| {
                let guide = event.source.guide()?;
                let distance = self
                    .windows
                    .iter()
                    .filter_map(|w| w.focus)
                    .map(|t| event.at.secs.abs_diff(t))
                    .min()
                    .unwrap_or(0);
                Some(((guide == Symptom::Slow, distance), guide))
            })
            .min_by_key(|(score, _)| *score);
        match choice {
            Some((_, guide)) => IncidentNext::Guide(guide),
            None if covered => IncidentNext::Record,
            None => IncidentNext::CollectLogs,
        }
    }

    /// Keep exact marks first and reserve the closest observation on either
    /// side of every selected time, including both occurrences of a DST fold.
    /// Recent-period queries retain their usual newest-first order.
    fn order_around_selection(&self, precise: &mut [&TimelineItem]) -> Option<String> {
        let centers: Vec<_> = self.windows.iter().filter_map(|w| w.focus).collect();
        if centers.is_empty() {
            return None;
        }
        let mut nearest = Vec::new();
        for &t in &centers {
            let mut before = None;
            let mut after = None;
            for item in precise.iter() {
                let at = item.at.secs;
                if at < t && at.abs_diff(t) <= 900 {
                    before = Some(at.max(before.unwrap_or(at)));
                }
                if at > t && at.abs_diff(t) <= 900 {
                    after = Some(at.min(after.unwrap_or(at)));
                }
            }
            nearest.extend(before);
            nearest.extend(after);
        }
        let mut pinned = std::collections::BTreeSet::new();
        precise.sort_by_key(|e| {
            let distance = centers
                .iter()
                .map(|t| t.abs_diff(e.at.secs))
                .min()
                .unwrap_or(0);
            let tier = if distance == 0 && e.source == TimelineSource::Mark {
                0
            } else if distance == 0 {
                1
            } else if nearest.contains(&e.at.secs) {
                2
            } else {
                3
            };
            (tier, distance)
        });
        // Reserve one row at each boundary even under a burst of events
        // stamped in the same second.
        let mut preferred = Vec::new();
        for (index, item) in precise.iter().enumerate() {
            if (centers.contains(&item.at.secs) || nearest.contains(&item.at.secs))
                && pinned.insert(item.at.secs)
            {
                preferred.push(index);
            }
        }
        for (to, from) in preferred.into_iter().enumerate() {
            precise[to..=from].rotate_right(1);
        }
        Some(
            centers
                .into_iter()
                .map(|t| self.wall(t))
                .collect::<Vec<_>>()
                .join(" or "),
        )
    }

    /// Group identical consecutive events on the same side of the selected
    /// instant in the short view. Expanded results keep individual timestamps.
    fn visible_events(
        &self,
        items: &[&TimelineItem],
        current: Option<&Case>,
        limit: usize,
        expanded: bool,
    ) -> Vec<IncidentRow> {
        let mut rows: Vec<IncidentRow> = Vec::new();
        let mut previous: Option<&TimelineItem> = None;
        let mut repeated = 1;
        for &item in items {
            if !expanded
                && let Some(old) = previous
                && {
                    old.source == item.source
                        && old.title == item.title
                        && old.detail == item.detail
                        && old.at.secs.abs_diff(item.at.secs) <= 60
                        && matches!(
                            item.source,
                            TimelineSource::Application
                                | TimelineSource::Display
                                | TimelineSource::Update
                                | TimelineSource::Critical
                        )
                        && self
                            .windows
                            .iter()
                            .filter_map(|w| w.focus)
                            .all(|at| old.at.secs.cmp(&at) == item.at.secs.cmp(&at))
                }
                && let Some(last) = rows.last_mut()
            {
                repeated += 1;
                last.title = format!("{} · {repeated} occurrences", item.title);
                last.time = format!(
                    "{} – {}",
                    self.wall(old.at.secs.min(item.at.secs)),
                    self.wall(old.at.secs.max(item.at.secs))
                );
                continue;
            }
            if rows.len() >= limit {
                break;
            }
            repeated = 1;
            rows.push(self.row(item, current));
            previous = Some(item);
        }
        rows
    }

    fn log_coverage(&self, current: Option<&Case>, recent: &[std::sync::Arc<Case>]) -> bool {
        if self.windows.is_empty() {
            current
                .into_iter()
                .chain(recent.iter().map(AsRef::as_ref))
                .any(|c| c.insights.error_log_checked && c.insights.error_log_floor.is_none())
        } else {
            self.windows.iter().all(|window| {
                current
                    .into_iter()
                    .chain(recent.iter().map(AsRef::as_ref))
                    .any(|c| {
                        let collected = c
                            .last_readings
                            .iter()
                            .rev()
                            .find(|r| r.source == "event_logs")
                            .map(|r| r.at)
                            .or_else(|| {
                                c.rechecks
                                    .iter()
                                    .rev()
                                    .find(|r| {
                                        r.coverage.as_ref().is_some_and(|s| {
                                            s.collected.iter().any(|id| id == "event_logs")
                                        })
                                    })
                                    .map(|r| r.at)
                            })
                            .unwrap_or(c.at);
                        c.insights
                            .covers_error_logs(window.start, window.end, collected.secs)
                    })
            })
        }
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
        if let Some(case) = current {
            extra.extend(
                case.insights
                    .boots
                    .iter()
                    .take(12)
                    .map(|&(at, ms)| TimelineItem {
                        source: TimelineSource::Boot,
                        at,
                        title: "Windows boot".to_owned(),
                        detail: format!("Measured startup duration · {ms} ms"),
                    }),
            );
        }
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
        let (mut precise, uncertain): (Vec<_>, Vec<_>) = matched.into_iter().partition(|item| {
            !matches!(
                item.source,
                TimelineSource::Between(_) | TimelineSource::InstallDate | TimelineSource::Legacy
            )
        });
        let covered = self.log_coverage(current, recent);
        let coverage = if !covered {
            "The checked Windows error logs do not cover the entire selected period. Missing evidence cannot rule out a problem."
        } else if precise.is_empty() {
            "No matching events in the checked period."
        } else {
            "Nearby events are clues. Timing alone cannot establish the cause."
        };
        let plot = self.plot(&precise, current);
        let selected = self.order_around_selection(&mut precise);
        let total = precise.len() + uncertain.len();
        let limit = if expanded { 120 } else { 16 };
        let direct = precise.len().min(limit);
        let suggestion = self.next_check(&precise[..direct], covered);
        let events = self.visible_events(&precise[..direct], current, limit, expanded);
        let more = total > 16
            || events.len() < direct
            || (expanded
                && self
                    .visible_events(&precise[..direct], current, limit, false)
                    .len()
                    < direct);
        IncidentReport {
            plot,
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
            events,
            selected,
            uncertain: uncertain
                .into_iter()
                .take(limit - direct)
                .map(|i| self.row(i, current))
                .collect(),
            more,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn marks_use_distinct_reports_and_exact_times_only() {
        let browser = IncidentBrowser::with_zone(None);
        let vague = TimelineItem {
            source: TimelineSource::InstallDate,
            ..event(123)
        };
        let entries = [event(100), event(100), event(140), vague];
        let view = browser.project(&entries, None, &[], None, false);
        let plot = view.plot.unwrap();
        assert_eq!(plot.bars.len(), 12);
        assert_eq!(plot.bars.iter().map(|b| b.records).sum::<usize>(), 2);
        assert_eq!(plot.bars[0].anchor, Some(Timestamp::from_secs(100)));
        assert_eq!(plot.bars[1].anchor, None);
        assert_eq!(plot.bars[11].anchor, Some(Timestamp::from_secs(140)));
        assert!(view.uncertain[0].at.is_none());
        let single = browser
            .project(&entries[..2], None, &[], None, false)
            .plot
            .unwrap();
        assert_eq!(single.bars.len(), 1);
        assert_eq!(single.bars[0].records, 1);
    }
    #[test]
    fn aligned_tracks_keep_real_sources_and_exact_anchors() {
        let mut crash = event(100);
        crash.source = TimelineSource::Dump;
        let mut boot = event(110);
        boot.source = TimelineSource::Boot;
        let mut later = event(130);
        later.source = TimelineSource::Action;
        let records = [&later, &boot, &crash];
        let graph = IncidentBrowser::default().plot(&records, None).unwrap();
        assert_eq!(graph.lanes.len(), 3);
        for (i, bar) in graph.bars.iter().enumerate() {
            assert_eq!(
                graph
                    .lanes
                    .values()
                    .map(|lane| lane[i].records)
                    .sum::<usize>(),
                bar.records
            );
        }
        assert_eq!(graph.lanes["Crash dumps"][0].anchor, Some(crash.at));
        assert_eq!(
            graph.lanes["Repairs and follow-up"].last().unwrap().anchor,
            Some(later.at)
        );
    }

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
            app_leads: vec![],
            windows: Vec::new(),
            pressure: None,
        };
        browser.apply(IncidentAction::Around(at), at);
        let report = browser.project(&[event(3_590), event(1)], None, &[], Some(&clip), false);
        assert_eq!(report.events.len(), 3);
        assert_eq!(report.suggestion, IncidentNext::Guide(Symptom::Gaming));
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
    fn selected_mark_and_both_neighbors_survive_both_caps_and_bursts() {
        let t = Timestamp::from_secs(5000);
        let mut browser = IncidentBrowser::with_zone(Some(TimeZone::UTC));
        browser.apply(IncidentAction::Around(t), t);
        let mut mark = event(t.secs);
        mark.source = TimelineSource::Mark;
        mark.title = "Selected".into();
        let mut items = vec![event(4999), event(4700), mark];
        items.extend((5001..=5200).map(event));
        for i in 0..150 {
            let mut same = event(5001);
            same.detail = i.to_string();
            items.push(same);
        }
        for expanded in [false, true] {
            let report = browser.project(&items, None, &[], None, expanded);
            assert_eq!(report.events[0].title, "Selected");
            assert!(report.selected.is_some());
            assert!(
                report.events[..3]
                    .iter()
                    .any(|e| e.time.contains("01:23:19"))
            );
            assert!(
                report.events[..3]
                    .iter()
                    .any(|e| e.time.contains("01:23:21"))
            );
            assert!(report.events.len() <= if expanded { 120 } else { 16 });
        }
        let short = browser.project(
            &[event(5001), event(5002), event(5003)],
            None,
            &[],
            None,
            false,
        );
        assert!(short.events[0].title.contains("3 occurrences"));
        assert!(short.more);
    }
    #[test]
    fn no_crash_advice_when_the_window_has_no_incident() {
        let mut browser = IncidentBrowser::with_zone(Some(TimeZone::UTC));
        let t = Timestamp::from_secs(4000);
        browser.apply(IncidentAction::Around(t), t);
        assert_eq!(
            browser.project(&[], None, &[], None, false).suggestion,
            IncidentNext::CollectLogs
        );
        let mut case = Case::new(
            "case".into(),
            Timestamp::from_secs(5000),
            None,
            &[],
            super::super::Insights::default(),
        );
        case.insights.error_log_checked = true;
        assert_eq!(
            browser
                .project(&[], Some(&case), &[], None, false)
                .suggestion,
            IncidentNext::Record
        );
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
        assert_eq!(r.suggestion, IncidentNext::Guide(Symptom::Gaming));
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
