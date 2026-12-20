//! Everything PC health shows after a scan, decided in one place: the
//! headline, the chips under it, the problem cards in order, what looks good,
//! and one sentence about checks that did not run.
//!
//! The caution of `navigation::assessment_headline` is kept: missing evidence
//! never reads as healthy. "Your PC looks healthy" needs a complete scan with
//! no detected problem; otherwise the headline says what did not run.

use super::navigation::has_limits;
use super::problem_card::{ProblemCard, problem_card};
use super::vocabulary::{count, not_checked_reason};
use wfdiag_native_issues::{
    Issue, IssueSeverity, IssueStatus,
    guidance::{self, Area, RuleState},
    overview::{CheckGap, ScanOverview},
    plain::plain,
};

/// The overall state behind the headline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// At least one important or should-fix problem.
    Attention,
    /// A complete scan found nothing that needs attention.
    Healthy,
    /// Nothing needs attention, but some checks did not run.
    Limited,
    /// Nothing needs attention, but there are informational findings.
    Notes,
    /// No check produced a verdict.
    NothingVerified,
}

/// One chip under the headline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipKind {
    /// "2 need attention".
    Attention,
    /// "1 worth a look".
    WorthALook,
    /// "12 look good".
    Good,
    /// "3 not checked".
    NotChecked,
}

/// One chip: its kind and text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    /// Which chip this is.
    pub kind: ChipKind,
    /// What it says.
    pub text: String,
}

/// An area where every finished check passed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoodArea {
    /// The area.
    pub area: Area,
    /// Its name, such as "Security".
    pub title: &'static str,
    /// "Every drive has room to spare", or "Partly checked · 3 of 5".
    pub line: String,
    /// Every rule in the area was decided.
    pub complete: bool,
}

/// The checks that did not run, said once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotChecked {
    /// "3 checks were not run this time".
    pub title: String,
    /// "2 need administrator rights and 1 didn't finish."
    pub detail: String,
    /// Some checks need administrator rights.
    pub needs_admin: bool,
    /// Some checks need the internet test, which is off.
    pub needs_connectivity: bool,
    /// Some checks failed and can be tried again.
    pub can_retry: bool,
}

/// PC health after a scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthView {
    /// The overall state behind the headline.
    pub tone: Tone,
    /// "2 things need your attention", "Your PC looks healthy".
    pub headline: String,
    /// The chips under the headline.
    pub chips: Vec<Chip>,
    /// Important and should-fix problems, most important first.
    pub attention: Vec<ProblemCard>,
    /// Informational findings, shown more quietly.
    pub worth_a_look: Vec<ProblemCard>,
    /// Areas where every finished check passed.
    pub looks_good: Vec<GoodArea>,
    /// Checks that did not run, if any.
    pub not_checked: Option<NotChecked>,
    /// Rules outside the selected scan; a full scan would decide them.
    pub outside_scan: usize,
}

/// Project PC health from the committed overview and its issue list.
#[must_use]
pub fn health_view(overview: &ScanOverview, issues: &[Issue], elevated: bool) -> HealthView {
    let detected: Vec<&Issue> = ranked(overview, issues);
    let (attention, worth_a_look): (Vec<&Issue>, Vec<&Issue>) =
        detected.iter().partition(|issue| {
            matches!(
                issue.severity,
                IssueSeverity::Critical | IssueSeverity::Warning
            )
        });
    // A focused case counts its own problems first, but a problem outside
    // the focus still keeps the healthy headline away.
    let headline_count = overview
        .focused_findings
        .as_ref()
        .map(|ids| attention.iter().filter(|i| ids.contains(&i.id)).count())
        .filter(|focused| *focused > 0)
        .unwrap_or(attention.len());
    let not_checked = not_checked(overview);
    let skipped = gap_count(overview);
    let (tone, headline) = if overview.collected == 0
        || overview.counts.detected == 0 && overview.counts.passed == 0
    {
        (
            Tone::NothingVerified,
            "No checks could be verified".to_owned(),
        )
    } else if headline_count > 0 {
        let things = if headline_count == 1 {
            "1 thing needs your attention".to_owned()
        } else {
            format!("{headline_count} things need your attention")
        };
        (Tone::Attention, things)
    } else if has_limits(overview) {
        // Checks that did not run come first: that caveat changes what "no
        // problems" means, and the informational cards are still listed below.
        let text = if skipped > 0 {
            format!(
                "No problems found, but {} didn't run",
                count(skipped, "check")
            )
        } else {
            "No problems found, but some checks didn't finish".to_owned()
        };
        (Tone::Limited, text)
    } else if !worth_a_look.is_empty() {
        // Informational findings are not problems, but "healthy" would say
        // there is nothing to look at while a card below says otherwise.
        let things = if worth_a_look.len() == 1 {
            "1 thing is worth a look".to_owned()
        } else {
            format!("{} things are worth a look", worth_a_look.len())
        };
        (Tone::Notes, format!("No problems found, but {things}"))
    } else {
        (Tone::Healthy, "Your PC looks healthy".to_owned())
    };

    let mut chips = Vec::new();
    if !attention.is_empty() {
        let verb = if attention.len() == 1 {
            "needs"
        } else {
            "need"
        };
        chips.push(Chip {
            kind: ChipKind::Attention,
            text: format!("{} {verb} attention", attention.len()),
        });
    }
    if !worth_a_look.is_empty() {
        chips.push(Chip {
            kind: ChipKind::WorthALook,
            text: format!("{} worth a look", worth_a_look.len()),
        });
    }
    let passed = overview.counts.passed;
    if passed > 0 {
        let verb = if passed == 1 { "looks" } else { "look" };
        chips.push(Chip {
            kind: ChipKind::Good,
            text: format!("{passed} {verb} good"),
        });
    }
    if skipped > 0 {
        chips.push(Chip {
            kind: ChipKind::NotChecked,
            text: format!("{skipped} not checked"),
        });
    }

    HealthView {
        tone,
        headline,
        chips,
        attention: attention
            .iter()
            .map(|i| problem_card(i, elevated))
            .collect(),
        worth_a_look: worth_a_look
            .iter()
            .map(|i| problem_card(i, elevated))
            .collect(),
        looks_good: looks_good(issues),
        not_checked,
        outside_scan: scoped_gaps(overview)
            .filter(|(_, gap)| *gap == CheckGap::NotRun)
            .count(),
    }
}

/// Detected issues in the overview's ranked order, then any it did not rank.
fn ranked<'a>(overview: &ScanOverview, issues: &'a [Issue]) -> Vec<&'a Issue> {
    let detected: Vec<&Issue> = issues
        .iter()
        .filter(|issue| issue.status == IssueStatus::Detected)
        .collect();
    let mut out: Vec<&Issue> = overview
        .findings
        .iter()
        .filter_map(|f| detected.iter().copied().find(|i| i.id == f.issue_id))
        .collect();
    for issue in detected {
        if !out.iter().any(|i| i.id == issue.id) {
            out.push(issue);
        }
    }
    out
}

/// Gaps that belong to this scan's question: every gap for a full scan,
/// only rules inside the focus for a focused one (as `has_limits` counts).
fn scoped_gaps(overview: &ScanOverview) -> impl Iterator<Item = &(String, CheckGap)> {
    overview
        .gaps
        .iter()
        .filter(|(id, _)| overview.focus.is_none_or(|s| s.includes_rule(id)))
}

/// Rules that could not be decided for a reason a person can act on.
fn gap_count(overview: &ScanOverview) -> usize {
    scoped_gaps(overview)
        .filter(|(_, gap)| *gap != CheckGap::NotRun)
        .count()
}

fn not_checked(overview: &ScanOverview) -> Option<NotChecked> {
    let mut parts = Vec::new();
    let mut total = 0;
    for gap in CheckGap::ALL {
        if gap == CheckGap::NotRun {
            continue;
        }
        let n = scoped_gaps(overview).filter(|(_, g)| *g == gap).count();
        if n > 0 {
            total += n;
            parts.push(format!("{n} {}", not_checked_reason(gap, n)));
        }
    }
    let has = |gap: CheckGap| scoped_gaps(overview).any(|(_, g)| *g == gap);
    if total > 0 {
        let were = if total == 1 { "was" } else { "were" };
        return Some(NotChecked {
            title: format!("{} {were} not run this time", count(total, "check")),
            detail: sentence(&parts),
            needs_admin: has(CheckGap::Administrator),
            needs_connectivity: has(CheckGap::ConnectivityOff),
            can_retry: has(CheckGap::Inconclusive),
        });
    }
    let unfinished =
        overview.failed + overview.timed_out + overview.inconclusive + overview.skipped;
    (unfinished > 0).then(|| NotChecked {
        title: "Some checks didn't finish".to_owned(),
        detail: format!(
            "{} stopped before finishing. You can try them again.",
            count(unfinished, "check")
        ),
        needs_admin: false,
        needs_connectivity: false,
        can_retry: true,
    })
}

/// "a", "a and b", "a, b and c", capitalized, with a full stop.
fn sentence(parts: &[String]) -> String {
    let joined = match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    let mut chars = joined.chars();
    let capital: String = chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    format!("{capital}{}.", chars.as_str())
}

fn looks_good(issues: &[Issue]) -> Vec<GoodArea> {
    let rules: Vec<RuleState> = issues
        .iter()
        .map(|i| RuleState {
            id: i.id.clone(),
            status: i.status,
            severity: i.severity,
        })
        .collect();
    guidance::health(&rules)
        .into_iter()
        .filter(|status| status.found == 0 && status.checked > 0)
        .map(|status| {
            let complete = status.checked == status.total;
            let line = if complete {
                issues
                    .iter()
                    .filter(|i| {
                        i.status == IssueStatus::Ok && Area::for_issue(&i.id) == Some(status.area)
                    })
                    .find_map(|i| plain(&i.id).map(|w| w.ok.to_owned()))
                    .unwrap_or_else(|| "No problems found".to_owned())
            } else {
                format!("Partly checked · {} of {}", status.checked, status.total)
            };
            GoodArea {
                area: status.area,
                title: status.area.label(),
                line,
                complete,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wfdiag_native_issues::{find_remediation_metadata, overview::Finding};

    fn issue(id: &str, severity: IssueSeverity, status: IssueStatus) -> Issue {
        Issue {
            id: id.into(),
            category: "Test".into(),
            severity,
            status,
            title: id.into(),
            description: String::new(),
            recommendation: String::new(),
            detected: status == IssueStatus::Detected,
            source_tasks: None,
            remediation: None,
        }
    }

    fn overview(detected: usize, passed: usize, gaps: Vec<(&str, CheckGap)>) -> ScanOverview {
        let mut o = ScanOverview {
            collected: 17,
            ..ScanOverview::default()
        };
        o.counts.detected = detected;
        o.counts.passed = passed;
        o.gaps = gaps.into_iter().map(|(id, g)| (id.to_owned(), g)).collect();
        o
    }

    #[test]
    fn problems_lead_with_a_count_and_keep_their_rank() {
        let mut issues = vec![
            issue(
                "defender_definitions_stale",
                IssueSeverity::Warning,
                IssueStatus::Detected,
            ),
            issue(
                "low_disk_space",
                IssueSeverity::Critical,
                IssueStatus::Detected,
            ),
            issue("startup_bloat", IssueSeverity::Info, IssueStatus::Detected),
            issue(
                "firewall_disabled",
                IssueSeverity::Critical,
                IssueStatus::Ok,
            ),
        ];
        issues[1].remediation = Some(
            find_remediation_metadata("open_storage_settings")
                .unwrap()
                .summary(),
        );
        let mut o = overview(3, 1, vec![]);
        o.findings = vec![
            Finding {
                issue_id: "low_disk_space".into(),
                title: String::new(),
                severity: IssueSeverity::Critical,
            },
            Finding {
                issue_id: "defender_definitions_stale".into(),
                title: String::new(),
                severity: IssueSeverity::Warning,
            },
        ];
        let view = health_view(&o, &issues, false);
        assert_eq!(view.tone, Tone::Attention);
        assert_eq!(view.headline, "2 things need your attention");
        assert_eq!(view.attention[0].issue_id, "low_disk_space");
        assert_eq!(view.worth_a_look[0].issue_id, "startup_bloat");
        let chips: Vec<&str> = view.chips.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            chips,
            ["2 need attention", "1 worth a look", "1 looks good"]
        );
    }

    #[test]
    fn informational_findings_are_not_called_healthy() {
        let issues = vec![issue(
            "startup_bloat",
            IssueSeverity::Info,
            IssueStatus::Detected,
        )];
        let view = health_view(&overview(1, 0, vec![]), &issues, false);
        assert_eq!(view.attention.len(), 0);
        assert_eq!(view.worth_a_look.len(), 1);
        assert_eq!(
            view.headline,
            "No problems found, but 1 thing is worth a look"
        );
        assert_eq!(view.tone, Tone::Notes);
        let two = vec![
            issue("startup_bloat", IssueSeverity::Info, IssueStatus::Detected),
            issue(
                "hosts_file_modified",
                IssueSeverity::Info,
                IssueStatus::Detected,
            ),
        ];
        assert_eq!(
            health_view(&overview(2, 0, vec![]), &two, false).headline,
            "No problems found, but 2 things are worth a look"
        );
    }

    #[test]
    fn healthy_only_when_nothing_is_missing() {
        let issues = vec![issue(
            "firewall_disabled",
            IssueSeverity::Critical,
            IssueStatus::Ok,
        )];
        assert_eq!(
            health_view(&overview(0, 1, vec![]), &issues, false).headline,
            "Your PC looks healthy"
        );

        let limited = health_view(
            &overview(
                0,
                1,
                vec![
                    ("smart_failure_predicted", CheckGap::Administrator),
                    ("no_internet", CheckGap::ConnectivityOff),
                ],
            ),
            &issues,
            false,
        );
        assert_eq!(limited.tone, Tone::Limited);
        assert_eq!(
            limited.headline,
            "No problems found, but 2 checks didn't run"
        );
        let note = limited.not_checked.unwrap();
        assert_eq!(note.title, "2 checks were not run this time");
        assert_eq!(
            note.detail,
            "1 needs administrator rights and 1 needs the internet test, which is off in Settings."
        );
        assert!(note.needs_admin && note.needs_connectivity && !note.can_retry);

        let empty = ScanOverview::default();
        assert_eq!(health_view(&empty, &[], false).tone, Tone::NothingVerified);
    }

    #[test]
    fn a_focused_case_never_reads_healthy_above_a_problem() {
        let issues = vec![issue(
            "low_disk_space",
            IssueSeverity::Critical,
            IssueStatus::Detected,
        )];
        let mut o = overview(1, 1, vec![]);
        o.focused_findings = Some(vec!["no_internet".into()]);
        let view = health_view(&o, &issues, false);
        assert_eq!(view.tone, Tone::Attention);
        assert_eq!(view.headline, "1 thing needs your attention");
    }

    #[test]
    fn a_focused_scan_only_counts_gaps_inside_its_focus() {
        use wfdiag_native_issues::guidance::Symptom;
        let issues = vec![issue(
            "no_internet",
            IssueSeverity::Warning,
            IssueStatus::Ok,
        )];
        let mut o = overview(
            0,
            1,
            vec![("smart_failure_predicted", CheckGap::Administrator)],
        );
        o.focus = [Symptom::Internet, Symptom::Battery, Symptom::Update]
            .into_iter()
            .find(|s| !s.includes_rule("smart_failure_predicted"));
        assert!(o.focus.is_some());
        let view = health_view(&o, &issues, false);
        assert!(view.not_checked.is_none());
        assert!(view.chips.iter().all(|c| c.kind != ChipKind::NotChecked));
    }

    #[test]
    fn outside_the_scan_is_counted_but_not_called_missing() {
        let issues = vec![issue(
            "firewall_disabled",
            IssueSeverity::Critical,
            IssueStatus::Ok,
        )];
        let view = health_view(
            &overview(0, 1, vec![("bsod_recent", CheckGap::NotRun)]),
            &issues,
            false,
        );
        assert_eq!(view.outside_scan, 1);
        assert!(view.not_checked.is_none());
        assert!(view.chips.iter().all(|c| c.kind != ChipKind::NotChecked));
    }

    #[test]
    fn looks_good_names_areas_and_admits_partial_checks() {
        let issues = vec![
            issue(
                "firewall_disabled",
                IssueSeverity::Critical,
                IssueStatus::Ok,
            ),
            issue(
                "defender_disabled",
                IssueSeverity::Critical,
                IssueStatus::Ok,
            ),
            issue("low_disk_space", IssueSeverity::Critical, IssueStatus::Ok),
            issue(
                "smart_failure_predicted",
                IssueSeverity::Critical,
                IssueStatus::Unknown,
            ),
        ];
        let good = looks_good(&issues);
        let security = good.iter().find(|g| g.area == Area::Security).unwrap();
        assert_eq!(security.title, "Security");
        let storage = good.iter().find(|g| g.area == Area::Storage).unwrap();
        assert!(!storage.complete);
        assert!(storage.line.starts_with("Partly checked"));
    }
}
