//! Time-limited, memory-only evidence for intermittent connectivity problems.
//! No address, adapter name or raw response reaches the snapshot or history.
use serde_json::Value;
use std::{fmt::Write as _, sync::Arc};
use wfdiag_native_diagnostics::network_path::{self, ProbeOutcome, Probes, TCP_PROBE_TARGETS};

pub(crate) const DURATION: u64 = 120;
pub(crate) const LOCAL_INTERVAL: u64 = 5;
pub(crate) const PATH_INTERVAL: u64 = 10;
/// Maximum distinct seconds a user can mark.
pub const MAX_MARKS: usize = 12;
/// Ten-second windows over the existing two-minute capture.
pub const PERIODS: usize = (DURATION / PATH_INTERVAL) as usize;

/// Aggregated response counts, never a gateway, adapter ID, or raw response.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Tally {
    /// Responses or connected observations.
    pub yes: usize,
    /// No response or no connected adapter.
    pub no: usize,
    /// Inconclusive or unavailable.
    pub missing: usize,
}

impl Tally {
    fn add(&mut self, outcome: ProbeOutcome) {
        match outcome {
            ProbeOutcome::Ok => self.yes += 1,
            ProbeOutcome::Failed => self.no += 1,
            ProbeOutcome::Skipped => self.missing += 1,
        }
    }
    /// Counts are always shown alongside their stage and time.
    #[must_use]
    pub fn label(&self, local: bool) -> String {
        if *self == Self::default() {
            return "No sample".into();
        }
        let (yes, no) = if local {
            ("connected", "disconnected")
        } else {
            ("answered", "no answer")
        };
        format!(
            "{} {yes}, {} {no}, {} unavailable",
            self.yes, self.no, self.missing
        )
    }
}

/// One anonymous display column. Sampling remains in the original collector.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Period {
    /// Adapter, gateway, external TCP and name resolution in that order.
    pub stages: [Tally; 4],
    /// Number of user-placed marks in the interval.
    pub marks: usize,
}

impl Period {
    /// Labels corresponding to the independently observed stages.
    pub const LABELS: [&'static str; 4] = ["Adapter", "Gateway", "External TCP", "DNS"];
    /// Is this period selectable?
    #[must_use]
    pub fn present(self) -> bool {
        self != Self::default()
    }
    /// Elapsed seconds since recording began.
    #[must_use]
    pub fn times(index: usize) -> String {
        let start = u64::try_from(index.min(PERIODS - 1)).unwrap_or_default() * PATH_INTERVAL;
        format!("+{start}–{} s", (start + PATH_INTERVAL).min(DURATION))
    }
    /// The exact-value alternative for a complete display column.
    #[must_use]
    pub fn detail(self, index: usize, probes: bool) -> String {
        let mut text = format!("{} · {} marks", Self::times(index), self.marks);
        for (i, name) in Self::LABELS
            .iter()
            .enumerate()
            .take(if probes { 4 } else { 1 })
        {
            let _ = write!(text, "\n{name} · {}", self.stages[i].label(i == 0));
        }
        text
    }
}

/// An opaque response to one specific disclosure. Clearing the disclosure
/// drops the only reference the service will accept.
#[derive(Debug, Clone)]
pub struct Review(pub(crate) Arc<()>);

impl Review {
    /// Fixed destinations are shared with the collector.
    #[must_use]
    pub fn description(&self) -> String {
        format!(
            "For this recording only, repeat the following checks no more than once every {PATH_INTERVAL} seconds for two minutes (up to {} rounds). {} Destinations can see your network address. No scan or report is sent. This does not change Settings.",
            DURATION / PATH_INTERVAL,
            network_path::destinations()
        )
    }
}

/// Recording actions never grant general network access.
#[derive(Debug, Clone)]
pub enum Action {
    /// Start local Windows adapter sampling with no traffic.
    Local,
    /// Show the fixed destinations without starting collection.
    Review,
    /// Approve one disclosed recording.
    Approve(Review),
    /// Return without approving.
    Dismiss,
    /// Add an interruption mark.
    Mark,
    /// Stop and compare.
    Stop,
    /// Cancel and erase all in-memory readings.
    Discard,
}

/// Small display projection. No raw evidence can be exported or attached.
#[derive(Clone, Debug, Default)]
pub struct DropoutView {
    /// Bounded chart of aggregate observations and their missing intervals.
    pub periods: [Period; PERIODS],
    /// Disclosure awaiting a separate explicit click.
    pub review: Option<Review>,
    /// A bounded capture is in progress.
    pub recording: bool,
    /// Time observed from the current recording window.
    pub elapsed_seconds: u64,
    /// True only for a capture approved at its own review.
    pub probes: bool,
    /// Count of attempted local readings, including missing data.
    pub samples: usize,
    /// Completed or unavailable probe rounds.
    pub rounds: usize,
    /// User interruption marks.
    pub marks: usize,
    /// Last observed status, for immediate feedback.
    pub latest: Option<String>,
    /// Summary and complete, bounded time series.
    pub report: Option<String>,
    /// Each time comparison can be reviewed separately.
    pub comparisons: Vec<String>,
}

impl DropoutView {
    fn period(&mut self, at: u64) -> &mut Period {
        let index = usize::try_from(at / PATH_INTERVAL)
            .unwrap_or(PERIODS)
            .min(PERIODS - 1);
        &mut self.periods[index]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Local {
    adapters: usize,
    connected: Option<usize>,
    gateways: Option<usize>,
    // Keep only status bits and the transient index during capture. Two
    // adapters can trade roles while all three displayed totals stay equal.
    links: Option<Vec<Link>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Link {
    index: u32,
    connected: Option<bool>,
    gateway: Option<bool>,
}

fn connected(row: &Value) -> Option<bool> {
    number(&row["NetConnectionStatus"])
        .filter(|n| *n <= 12)
        .map(|n| n == 2)
}

fn differs<T: Eq>(a: Option<T>, b: Option<T>) -> bool {
    a.zip(b).is_some_and(|(a, b)| a != b)
}

impl Link {
    fn changed(self, old: Self) -> bool {
        self.index != old.index
            || differs(self.connected, old.connected)
            || differs(self.gateway, old.gateway)
    }
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| v.as_str()?.parse().ok())
}

fn gateway(row: &Value) -> Option<bool> {
    let valid = |s: &str| {
        s.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| !ip.is_unspecified())
    };
    match row.get("DefaultIPGateway")? {
        Value::Null => Some(false),
        Value::String(s) if valid(s) => Some(true),
        Value::Array(rows) if rows.is_empty() => Some(false),
        Value::Array(rows) if rows.iter().any(|v| v.as_str().is_some_and(valid)) => Some(true),
        _ => None,
    }
}

impl Local {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(raw).ok()?;
        let rows = value.as_array()?;
        if rows.len() > 256
            || rows.iter().any(|row| {
                !row.is_object()
                    || (row["IPEnabled"] != true && number(&row["NetConnectionStatus"]).is_none())
            })
        {
            return None;
        }
        let count = |found: fn(&Value) -> Option<bool>| {
            rows.iter()
                .try_fold(0, |total, row| Some(total + usize::from(found(row)?)))
        };
        let links = rows
            .iter()
            .map(|row| {
                Some(Link {
                    index: number(&row["Index"])?,
                    connected: connected(row),
                    gateway: gateway(row),
                })
            })
            .collect::<Option<Vec<_>>>()
            .and_then(|mut values| {
                values.sort_unstable_by_key(|link| link.index);
                // Ambiguous indices cannot identify a switch. Totals are still usable.
                values
                    .windows(2)
                    .all(|pair| pair[0].index != pair[1].index)
                    .then_some(values)
            });
        Some(Self {
            adapters: rows.len(),
            connected: count(connected),
            gateways: count(gateway),
            links,
        })
    }
    fn label(&self) -> String {
        let count = |n: Option<usize>| n.map_or_else(|| "unknown".to_owned(), |n| n.to_string());
        format!(
            "{} IP-enabled · {} connected · {} with a gateway",
            self.adapters,
            count(self.connected),
            count(self.gateways)
        )
    }
    fn changed(&self, old: &Self) -> bool {
        self.adapters != old.adapters
            || differs(self.connected, old.connected)
            || differs(self.gateways, old.gateways)
            || self
                .links
                .as_ref()
                .zip(old.links.as_ref())
                .is_some_and(|(a, b)| a.iter().zip(b).any(|(now, then)| now.changed(*then)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Path([ProbeOutcome; 3]);
impl Path {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        use ProbeOutcome::{Failed, Ok as Answer, Skipped};
        let value: Value = serde_json::from_str(raw).ok()?;
        let probes: Probes = serde_json::from_value(value.get("probes")?.clone()).ok()?;
        if probes.tcp.len() != TCP_PROBE_TARGETS.len()
            || probes
                .tcp
                .iter()
                .zip(TCP_PROBE_TARGETS)
                .any(|((got, _), (expected, _))| got != expected)
        {
            return None;
        }
        let internet = if probes.tcp.iter().any(|(_, outcome)| *outcome == Answer) {
            Answer
        } else if probes.tcp.iter().all(|(_, outcome)| *outcome == Failed) {
            Failed
        } else {
            Skipped
        };
        let gateway = if probes.gateway.is_some() && !probes.ipv6_only {
            probes.gateway_ping
        } else {
            Skipped
        };
        Some(Self([gateway, internet, probes.dns]))
    }
    fn label(self) -> String {
        let [gateway, tcp, dns] = self.0.map(|o| match o {
            ProbeOutcome::Ok => "answered",
            ProbeOutcome::Failed => "no answer",
            ProbeOutcome::Skipped => "unknown",
        });
        format!("Router {gateway} · Internet TCP {tcp} · DNS {dns}")
    }
}

pub(crate) enum Reading {
    Adapter(Option<Local>),
    Network(Option<Path>),
}

#[derive(Default)]
pub(crate) struct Capture {
    adapter: Vec<(u64, Option<Local>)>,
    network: Vec<(u64, Option<Path>)>,
    marks: Vec<u64>,
}

fn nearby<T>(
    rows: &[(u64, Option<T>)],
    mark: u64,
    interval: u64,
    label: impl Fn(&T) -> String,
) -> String {
    let before = rows.iter().rev().find(|(t, _)| *t < mark);
    let after = rows.iter().find(|(t, _)| *t > mark);
    let exact = rows.iter().find(|(t, _)| *t == mark);
    let describe = |row: Option<&(u64, Option<T>)>| {
        row.filter(|(t, _)| mark.abs_diff(*t) <= interval + 2)
            .map_or_else(
                || "missing".to_owned(),
                |(at, v)| {
                    format!(
                        "+{at}s · {}",
                        v.as_ref().map_or_else(|| "missing".into(), &label)
                    )
                },
            )
    };
    let mut text = format!("Before · {}", describe(before));
    if exact.is_some() {
        let _ = write!(text, "\nAt mark · {}", describe(exact));
    }
    let _ = write!(text, "\nAfter · {}", describe(after));
    text
}

fn sides<T>(rows: &[(u64, Option<T>)], mark: u64, interval: u64) -> Option<(&T, &T)> {
    let (before, a) = rows.iter().rev().find(|(t, _)| *t < mark)?;
    let (after, b) = rows.iter().find(|(t, _)| *t > mark)?;
    if mark.abs_diff(*before) > interval + 2 || mark.abs_diff(*after) > interval + 2 {
        return None;
    }
    Some((a.as_ref()?, b.as_ref()?))
}

/// An exact sample is separate from a mark placed between scheduled polls.
/// Only an explicitly skipped or missing observation makes the mark unknown.
fn probe_change(
    before: ProbeOutcome,
    exact: Option<ProbeOutcome>,
    after: ProbeOutcome,
) -> &'static str {
    use ProbeOutcome::{Failed, Ok as Answer, Skipped};
    match (before, exact, after) {
        (_, Some(Skipped), _) => "missing reading at the mark",
        (Skipped, _, _) | (_, _, Skipped) => "missing reading",
        (Answer, Some(Failed), Answer) => "stopped answering at the mark and answered again",
        (Failed, Some(Answer), Failed) => "answered at the mark only",
        (Answer, _, Failed) => "stopped answering",
        (Failed, _, Answer) => "answered again",
        _ => "no change observed",
    }
}

fn local_change(rows: &[(u64, Option<Local>)], mark: u64) -> &'static str {
    let exact = rows.iter().find(|(t, _)| *t == mark);
    if matches!(exact, Some((_, None))) {
        return "\nLocal reading missing at the mark.";
    }
    let at = exact.and_then(|(_, v)| v.as_ref());
    match sides(rows, mark, LOCAL_INTERVAL) {
        Some((old, new))
            if new.changed(old) || at.is_some_and(|v| v.changed(old) || v.changed(new)) =>
        {
            "\nLocal adapter readings changed."
        }
        Some((old, new))
            if old.connected.is_some()
                && new.connected.is_some()
                && at.is_none_or(|local| local.connected.is_some()) =>
        {
            "\nNo change observed in comparable local readings."
        }
        _ => "\nInsufficient local readings for a comparison.",
    }
}

impl Capture {
    pub(crate) fn mark(&mut self, at: u64, view: &mut DropoutView) -> bool {
        if self.marks.len() >= MAX_MARKS || self.marks.last() == Some(&at) {
            return false;
        }
        self.marks.push(at);
        view.marks = self.marks.len();
        view.period(at).marks += 1;
        true
    }
    pub(crate) fn record(&mut self, t: u64, row: Reading, view: &mut DropoutView) {
        let text = match row {
            Reading::Adapter(value) => {
                let connected = value.as_ref().and_then(|row| row.connected);
                view.period(t).stages[0].add(
                    connected.map_or(ProbeOutcome::Skipped, |n| ProbeOutcome::from_result(n > 0)),
                );
                let text = value
                    .as_ref()
                    .map_or_else(|| "Adapter reading missing".to_owned(), Local::label);
                self.adapter.push((t, value));
                view.samples = self.adapter.len();
                text
            }
            Reading::Network(value) => {
                if view.probes {
                    for (i, result) in value
                        .map_or([ProbeOutcome::Skipped; 3], |p| p.0)
                        .into_iter()
                        .enumerate()
                    {
                        view.period(t).stages[i + 1].add(result);
                    }
                }
                let text = value.map_or_else(|| "Probe results missing".to_owned(), Path::label);
                self.network.push((t, value));
                view.rounds = self.network.len();
                text
            }
        };
        view.latest = Some(format!("+{t}s · {text}"));
    }
    fn comparison(&self, mark: u64, probes: bool) -> String {
        let mut note = format!(
            "Interruption at +{mark}s\nLocal adapters\n{}",
            nearby(&self.adapter, mark, LOCAL_INTERVAL, Local::label)
        );
        note.push_str(local_change(&self.adapter, mark));
        if probes {
            let _ = write!(
                note,
                "\nConnection checks\n{}",
                nearby(&self.network, mark, PATH_INTERVAL, |p| p.label())
            );
            if let Some((old, new)) = sides(&self.network, mark, PATH_INTERVAL) {
                let exact = self
                    .network
                    .iter()
                    .find(|(t, _)| *t == mark)
                    .map(|(_, value)| value.unwrap_or(Path([ProbeOutcome::Skipped; 3])));
                for (i, label) in ["Router", "Internet TCP", "DNS"].into_iter().enumerate() {
                    let outcome = probe_change(old.0[i], exact.map(|v| v.0[i]), new.0[i]);
                    let _ = write!(note, "\n{label} · {outcome}");
                }
            } else {
                note.push_str("\nInsufficient probe readings for a comparison.");
            }
        } else {
            note.push_str("\nInternet and DNS were not tested.");
        }
        note
    }
    pub(crate) fn finish(&self, duration: u64, reason: &str, view: &mut DropoutView) {
        view.recording = false;
        view.latest = None;
        view.comparisons = self
            .marks
            .iter()
            .map(|&t| self.comparison(t, view.probes))
            .collect();
        let mut rows = Vec::new();
        let mut changes = 0;
        let mut last = None;
        for (t, value) in &self.adapter {
            let mut status = value
                .as_ref()
                .map_or_else(|| "Adapter reading missing".into(), Local::label);
            if let Some(local) = value {
                if last.is_some_and(|old| local.changed(old)) {
                    changes += 1;
                    status.push_str(" · Adapter change");
                }
                last = Some(local);
            }
            rows.push((*t, status));
        }
        for &(t, value) in &self.network {
            rows.push((
                t,
                value.map_or_else(|| "Probe results missing".into(), Path::label),
            ));
        }
        let mut text = format!("{reason} · {duration}s · Adapter changes observed · {changes}\n");
        if view.probes {
            text.push_str(
                "A router can ignore pings. A single unanswered check cannot establish an outage.",
            );
        } else {
            text.push_str("Local recording only. Adapter readings cannot establish internet or DNS reachability.");
        }
        let mut gaps = missing(&self.adapter, duration, LOCAL_INTERVAL);
        if view.probes {
            gaps += missing(&self.network, duration, PATH_INTERVAL);
        }
        let _ = write!(
            text,
            "\nMissing readings or intervals · {gaps}. Unknown results and gaps cannot rule out a dropout."
        );
        rows.sort_by_key(|(at, _)| *at);
        for (t, status) in rows {
            let _ = write!(text, "\n+{t}s · {status}");
        }
        view.report = Some(text);
    }
}

fn missing<T>(rows: &[(u64, Option<T>)], elapsed: u64, interval: u64) -> u64 {
    let expected = elapsed.div_ceil(interval).max(1).max(rows.len() as u64);
    expected.saturating_sub(rows.iter().filter(|(_, v)| v.is_some()).count() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn periods_keep_only_counts_with_independent_denominators_and_gaps() {
        let mut view = DropoutView::default();
        let mut capture = Capture::default();
        capture.record(
            0,
            Reading::Adapter(Local::parse(
                r#"[{"Name":"PRIVATE","Index":3,"NetConnectionStatus":2}]"#,
            )),
            &mut view,
        );
        capture.record(5, Reading::Adapter(None), &mut view);
        assert_eq!(view.periods[0].stages[0].yes, 1);
        assert_eq!(view.periods[0].stages[0].missing, 1);
        assert!(!view.periods[1].present());
        assert!(!view.periods[0].detail(0, false).contains("PRIVATE"));
        assert!(!view.periods[0].detail(0, false).contains("DNS"));
        view.probes = true;
        capture.record(
            25,
            Reading::Network(Some(Path([
                ProbeOutcome::Skipped,
                ProbeOutcome::Ok,
                ProbeOutcome::Failed,
            ]))),
            &mut view,
        );
        assert!(capture.mark(28, &mut view));
        assert!(!capture.mark(28, &mut view));
        assert_eq!(view.periods[2].marks, 1);
        assert_eq!(view.periods[2].stages[1].missing, 1);
        assert_eq!(view.periods[2].stages[2].yes, 1);
        assert_eq!(view.periods[2].stages[3].no, 1);
        assert_eq!(view.periods[2].stages[0].label(true), "No sample");
        assert!(capture.mark(DURATION, &mut view));
        assert_eq!(view.periods[PERIODS - 1].marks, 1);
    }
    #[test]
    fn mark_compares_sources_independently_and_never_displays_an_address() {
        use ProbeOutcome::{Failed, Ok as Answer, Skipped};
        let mut capture = Capture::default();
        let mut view = DropoutView {
            probes: true,
            ..DropoutView::default()
        };
        let local = Local::parse(
            r#"[{"Index":7,"Name":"PRIVATE","NetConnectionStatus":"2","DefaultIPGateway":["192.0.2.1"]}]"#,
        );
        let toggled = Local::parse(
            r#"[{"Index":8,"NetConnectionStatus":2,"DefaultIPGateway":["192.0.2.1"]}]"#,
        );
        capture.record(0, Reading::Adapter(local), &mut view);
        capture.record(
            1,
            Reading::Network(Some(Path([Answer, Answer, Skipped]))),
            &mut view,
        );
        assert!(capture.mark(3, &mut view));
        capture.record(5, Reading::Adapter(toggled), &mut view);
        capture.record(
            11,
            Reading::Network(Some(Path([Answer, Failed, Answer]))),
            &mut view,
        );
        assert!(capture.mark(20, &mut view));
        capture.record(25, Reading::Adapter(None), &mut view);
        capture.finish(30, "Stopped", &mut view);
        assert!(view.comparisons[0].contains("Local adapter readings changed"));
        assert!(view.comparisons[0].contains("Internet TCP · stopped answering"));
        assert!(view.comparisons[0].contains("DNS · missing reading"));
        assert!(view.comparisons[1].contains("Before · missing"));
        assert!(view.comparisons[1].contains("Insufficient probe readings"));
        let summary = view.report.as_ref().unwrap();
        assert!(
            summary.contains("Adapter changes observed · 1") && summary.contains("intervals · 5")
        );
        assert!(!summary.contains("PRIVATE") && !summary.contains("192.0.2"));
    }
    #[test]
    fn interruption_in_the_marked_second_is_not_reported_as_unchanged() {
        use ProbeOutcome::{Failed, Ok as Answer, Skipped};
        let mut capture = Capture::default();
        let mut view = DropoutView {
            probes: true,
            ..DropoutView::default()
        };
        let up = Local::parse(
            r#"[{"Index":9,"NetConnectionStatus":2,"DefaultIPGateway":["192.0.2.1"]}]"#,
        );
        let down = Local::parse("[]");
        for (t, r) in [(5, up.clone()), (10, down), (15, up)] {
            capture.record(t, Reading::Adapter(r), &mut view);
        }
        for (t, r) in [
            (0, [Answer; 3]),
            (10, [Skipped, Failed, Failed]),
            (20, [Answer; 3]),
        ] {
            capture.record(t, Reading::Network(Some(Path(r))), &mut view);
        }
        assert!(capture.mark(10, &mut view));
        capture.finish(20, "Stopped", &mut view);
        let note = &view.comparisons[0];
        assert!(!note.to_lowercase().contains("no change"), "{note}");
        assert!(note.contains("Local adapter readings changed"));
        assert!(note.contains("Internet TCP · stopped answering at the mark and answered again"));
        assert!(note.contains("DNS · stopped answering at the mark and answered again"));
        assert!(note.contains("Router · missing reading at the mark"));
    }

    #[test]
    fn absent_measurement_at_a_mark_is_distinguished_from_equal_neighbors() {
        let mut capture = Capture::default();
        let mut view = DropoutView {
            probes: true,
            ..DropoutView::default()
        };
        for t in [0, 10, 20] {
            let path = (t != 10).then_some(Path([ProbeOutcome::Ok; 3]));
            capture.record(t, Reading::Network(path), &mut view);
        }
        assert!(capture.mark(10, &mut view));
        capture.finish(20, "Stopped", &mut view);
        let note = &view.comparisons[0];
        assert!(note.contains("missing reading at the mark"), "{note}");
        assert!(!note.contains("no change observed"));
    }

    #[test]
    fn adapter_handoff_is_visible_even_when_the_counts_are_identical() {
        let wifi = serde_json::json!({"Index":22,"IPEnabled":true,"Name":"PRIVATE","NetConnectionStatus":2,"DefaultIPGateway":["192.0.2.1"]});
        let wired = serde_json::json!({"Index":23,"IPEnabled":true,"NetConnectionStatus":7,"DefaultIPGateway":null});
        let first = Local::parse(&serde_json::json!([wifi, wired]).to_string()).unwrap();
        let flipped = Local::parse(&serde_json::json!([wired, wifi]).to_string()).unwrap();
        assert!(!first.changed(&flipped));
        let mut a = wifi.clone();
        let mut b = wired.clone();
        a["NetConnectionStatus"] = Value::from(7);
        b["NetConnectionStatus"] = Value::from(2);
        let switched = Local::parse(&serde_json::json!([a, b]).to_string()).unwrap();
        assert_eq!(first.label(), switched.label());
        assert!(first.changed(&switched));
        a["NetConnectionStatus"] = Value::from(2);
        b["NetConnectionStatus"] = Value::from(7);
        a["DefaultIPGateway"] = Value::Null;
        b["DefaultIPGateway"] = serde_json::json!(["192.0.2.9"]);
        let moved = Local::parse(&serde_json::json!([b, a]).to_string()).unwrap();
        assert!(first.changed(&moved));
        let mut capture = Capture::default();
        let mut view = DropoutView::default();
        for (time, row) in [(0, first), (5, moved), (10, flipped)] {
            capture.record(time, Reading::Adapter(Some(row)), &mut view);
        }
        assert!(capture.mark(5, &mut view));
        capture.finish(11, "Stopped", &mut view);
        let summary = view.report.as_ref().unwrap();
        assert!(view.comparisons[0].contains("Local adapter readings changed"));
        assert!(summary.contains("Adapter changes observed · 2"));
        assert!(!summary.contains("192.0.2.") && !summary.contains("PRIVATE"));
    }

    #[test]
    fn an_unmeasured_gateway_or_duplicate_index_cannot_establish_a_handoff() {
        let first =
            Local::parse(r#"[{"Index":1,"IPEnabled":true,"DefaultIPGateway":null}]"#).unwrap();
        let partial = Local::parse(r#"[{"Index":1,"IPEnabled":true}]"#).unwrap();
        assert!(!first.changed(&partial));
        let a = serde_json::json!({"Index":8,"NetConnectionStatus":2,"DefaultIPGateway":null});
        let b =
            serde_json::json!({"Index":8,"NetConnectionStatus":7,"DefaultIPGateway":["192.0.2.1"]});
        let x = Local::parse(&serde_json::json!([a, b]).to_string()).unwrap();
        let y = Local::parse(&serde_json::json!([b, a]).to_string()).unwrap();
        assert!(!x.changed(&y));
    }

    #[test]
    fn empty_station_list_and_partial_results_are_different() {
        assert!(Local::parse("[]").unwrap().label().contains("0 IP-enabled"));
        assert!(Local::parse("[{}]").is_none());
        assert!(
            Local::parse(r#"[{"IPEnabled":true}]"#)
                .unwrap()
                .label()
                .contains("unknown connected")
        );
        assert!(Path::parse("{}").is_none());
        let raw = serde_json::json!({"probes":{"gateway":null,"gateway_ping":"skipped","tcp":[["1.1.1.1","failed"],["8.8.8.8","skipped"]],"dns":"skipped","ipv6_only":true}});
        assert_eq!(
            Path::parse(&raw.to_string()).unwrap().0,
            [ProbeOutcome::Skipped; 3]
        );
    }
}
