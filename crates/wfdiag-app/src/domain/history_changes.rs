//! What changed between two saved scans, in the words History shows.
//!
//! Built on `guidance::issue_changes`, so only checks both scans could
//! judge on the same hardware count, and a missing source on either side is
//! never an improvement. Saved scans are compared from the cases the app
//! keeps (the current scan, "my normal" and recent scans); an older scan
//! falls back to History's per-check difference.

use super::cases::CaseSnapshot;
use wfdiag_native_issues::{
    guidance::{Case, IssueChanges, issue_changes},
    issue_catalog::catalog,
    plain::plain,
};

/// The kind of one change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    /// Fine before, detected now.
    New,
    /// Detected both times, more serious now.
    Worse,
    /// Detected both times, less serious now.
    Better,
    /// Detected before, fine now.
    Fixed,
}

impl ChangeKind {
    /// The label beside the change.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::New => "New problem",
            Self::Worse => "Got worse",
            Self::Better => "Got better",
            Self::Fixed => "Fixed",
        }
    }
}

/// One changed problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeRow {
    /// New, worse, better or fixed.
    pub kind: ChangeKind,
    /// The problem in plain words.
    pub title: String,
    /// The catalog rule id, for its technical details.
    pub rule: String,
}

/// Everything History says about two scans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryChanges {
    /// New problems first, then worse, better and fixed.
    pub rows: Vec<ChangeRow>,
    /// "13 other checks are unchanged", or why nothing can be said.
    pub summary: String,
    /// Whether the two scans could be compared at all.
    pub comparable: bool,
    /// Set when either scan was rechecked after it was saved: the app keeps
    /// only the latest state of a rechecked scan, so say so.
    pub rechecked: Option<&'static str>,
}

/// The kept case for exactly this saved scan: the same session and the same
/// save time, so a scan replaced under its id never borrows an older case.
#[must_use]
pub fn find_case<'a>(
    snapshot: &'a CaseSnapshot,
    session_id: &str,
    saved_at: wfdiag_native_issues::Timestamp,
) -> Option<&'a Case> {
    // The current case counts only while its saved record is kept.
    snapshot
        .current
        .iter()
        .filter(|_| snapshot.retained)
        .chain(snapshot.known_good.iter())
        .chain(snapshot.recent.iter())
        .map(AsRef::as_ref)
        .find(|case| case.session_id == session_id && case.at == saved_at)
}

/// Compare two saved scans.
#[must_use]
pub fn history_changes(previous: &Case, current: &Case) -> HistoryChanges {
    let mut changes = from_changes(&issue_changes(previous, current));
    if !previous.rechecks.is_empty() || !current.rechecks.is_empty() {
        changes.rechecked = Some("Includes checks made again after a scan was saved.");
    }
    changes
}

fn from_changes(changes: &IssueChanges) -> HistoryChanges {
    if !changes.comparable {
        return HistoryChanges {
            rows: Vec::new(),
            summary: "These scans don’t share enough checks to compare.".to_owned(),
            comparable: false,
            rechecked: None,
        };
    }
    let title = |rule: &str| {
        plain(rule).map_or_else(
            || {
                catalog()
                    .iter()
                    .find(|spec| spec.id == rule)
                    .map_or_else(|| rule.to_owned(), |spec| spec.title.to_owned())
            },
            |words| words.title.to_owned(),
        )
    };
    let rows: Vec<ChangeRow> = [
        (ChangeKind::New, &changes.new),
        (ChangeKind::Worse, &changes.worse),
        (ChangeKind::Better, &changes.better),
        (ChangeKind::Fixed, &changes.fixed),
    ]
    .into_iter()
    .flat_map(|(kind, rules)| {
        rules.iter().map(move |rule| ChangeRow {
            kind,
            title: title(rule),
            rule: rule.clone(),
        })
    })
    .collect();
    let summary = match (rows.is_empty(), changes.unchanged) {
        (true, 0) => "Nothing to compare in the checks both scans ran.".to_owned(),
        (true, _) => "Nothing changed in the checks both scans ran.".to_owned(),
        (false, 0) => String::new(),
        (false, 1) => "1 other check is unchanged.".to_owned(),
        (false, n) => format!("{n} other checks are unchanged."),
    };
    HistoryChanges {
        rows,
        summary,
        comparable: true,
        rechecked: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_named_in_plain_words_new_first() {
        let changes = IssueChanges {
            new: vec!["low_disk_space".into()],
            worse: vec!["defender_definitions_stale".into()],
            better: vec!["high_memory_usage".into()],
            fixed: vec!["pending_reboot".into()],
            unchanged: 13,
            comparable: true,
        };
        let view = from_changes(&changes);
        let kinds: Vec<&str> = view.rows.iter().map(|r| r.kind.label()).collect();
        assert_eq!(kinds, ["New problem", "Got worse", "Got better", "Fixed"]);
        assert_eq!(view.rows[0].title, "A drive is almost full");
        assert_eq!(view.summary, "13 other checks are unchanged.");
    }

    #[test]
    fn scans_that_cannot_be_compared_say_so() {
        let view = from_changes(&IssueChanges::default());
        assert!(!view.comparable);
        assert!(view.summary.contains("don’t share enough"));
        let same = from_changes(&IssueChanges {
            unchanged: 4,
            comparable: true,
            ..IssueChanges::default()
        });
        assert_eq!(
            same.summary,
            "Nothing changed in the checks both scans ran."
        );
    }

    #[test]
    fn a_scan_replaced_under_its_id_never_borrows_the_older_case() {
        use std::sync::Arc;
        use wfdiag_native_issues::Timestamp;
        let kept = |at| {
            Arc::new(Case::new(
                "s1".into(),
                Timestamp::from_secs(at),
                None,
                &[],
                wfdiag_native_issues::guidance::Insights::default(),
            ))
        };
        let snapshot = CaseSnapshot {
            recent: vec![kept(100)],
            ..CaseSnapshot::default()
        };
        // A current case whose saved record is gone is not a saved scan.
        let deleted = CaseSnapshot {
            current: Some(kept(100)),
            retained: false,
            ..CaseSnapshot::default()
        };
        assert!(find_case(&deleted, "s1", Timestamp::from_secs(100)).is_none());
        assert!(find_case(&snapshot, "s1", Timestamp::from_secs(100)).is_some());
        assert!(find_case(&snapshot, "s1", Timestamp::from_secs(101)).is_none());
    }

    #[test]
    fn a_rechecked_scan_is_called_out() {
        use wfdiag_native_issues::Timestamp;
        let case = |rechecked: bool| {
            let mut case = Case::new(
                "s".into(),
                Timestamp::from_secs(1),
                None,
                &[],
                wfdiag_native_issues::guidance::Insights::default(),
            );
            if rechecked {
                case.rechecks.push(wfdiag_native_issues::guidance::Recheck {
                    observation_starts: Vec::new(),
                    attempt_offset: None,
                    coverage: None,
                    at: Timestamp::from_secs(2),
                    changes: Vec::new(),
                });
            }
            case
        };
        assert!(
            history_changes(&case(false), &case(false))
                .rechecked
                .is_none()
        );
        assert!(
            history_changes(&case(false), &case(true))
                .rechecked
                .is_some()
        );
    }
}
