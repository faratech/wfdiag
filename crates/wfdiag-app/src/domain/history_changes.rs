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
            Self::Fixed => "Fixed",
        }
    }
}

/// One changed problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeRow {
    /// New, worse or fixed.
    pub kind: ChangeKind,
    /// The problem in plain words.
    pub title: String,
    /// The catalog rule id, for its technical details.
    pub rule: String,
}

/// Everything History says about two scans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryChanges {
    /// New problems first, then worse, then fixed.
    pub rows: Vec<ChangeRow>,
    /// "13 other checks are unchanged", or why nothing can be said.
    pub summary: String,
    /// Whether the two scans could be compared at all.
    pub comparable: bool,
}

/// The saved case for a session, when the app still keeps it.
#[must_use]
pub fn find_case<'a>(snapshot: &'a CaseSnapshot, session_id: &str) -> Option<&'a Case> {
    snapshot
        .current
        .iter()
        .chain(snapshot.known_good.iter())
        .chain(snapshot.recent.iter())
        .map(AsRef::as_ref)
        .find(|case| case.session_id == session_id)
}

/// Compare two saved scans.
#[must_use]
pub fn history_changes(previous: &Case, current: &Case) -> HistoryChanges {
    from_changes(&issue_changes(previous, current))
}

fn from_changes(changes: &IssueChanges) -> HistoryChanges {
    if !changes.comparable {
        return HistoryChanges {
            rows: Vec::new(),
            summary: "These scans don’t share enough checks to compare.".to_owned(),
            comparable: false,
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
            fixed: vec!["pending_reboot".into()],
            unchanged: 13,
            comparable: true,
        };
        let view = from_changes(&changes);
        let kinds: Vec<&str> = view.rows.iter().map(|r| r.kind.label()).collect();
        assert_eq!(kinds, ["New problem", "Got worse", "Fixed"]);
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
}
