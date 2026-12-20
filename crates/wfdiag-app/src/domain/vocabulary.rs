//! The words every surface uses for the same few things.
//!
//! Four nouns name what a person deals with: a **scan** runs **checks**, a
//! check can find a **problem**, and a problem can have a **fix**. A check
//! that could not decide is **not checked**. Severity and safety labels, and
//! the reasons a check did not run, are worded here once so PC health, the
//! fix dialog, History and reports cannot drift apart.

use wfdiag_native_issues::{IssueSeverity, overview::CheckGap};
use wfdiag_native_issues::{RemediationMetadata, RemediationTier};

/// How urgent a problem is, in the words a card shows.
#[must_use]
pub const fn severity_label(severity: IssueSeverity) -> &'static str {
    match severity {
        IssueSeverity::Critical => "Important",
        IssueSeverity::Warning => "Should fix",
        IssueSeverity::Info => "Worth a look",
        IssueSeverity::Ok => "Looks good",
    }
}

/// What a person should know about a fix before choosing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixSafety {
    /// Opens a Windows tool or setting; nothing changes until the person acts there.
    OpensWindows,
    /// Permanently deletes data the person could otherwise still recover.
    CantBeUndone,
    /// Needs administrator rights this copy of the app does not have yet.
    Administrator,
    /// Takes effect only after Windows restarts.
    NeedsRestart,
    /// A low-impact change that is checked again automatically.
    SafeToRun,
    /// Changes Windows, after one confirmation.
    ChangesWindows,
}

impl FixSafety {
    /// The most important thing to say about `fix`. A deletion that can't be
    /// undone outranks missing rights, which outrank a needed restart.
    #[must_use]
    pub const fn for_fix(fix: &RemediationMetadata, elevated: bool) -> Self {
        if matches!(fix.tier, RemediationTier::OpenTool) {
            Self::OpensWindows
        } else if fix.permanent {
            Self::CantBeUndone
        } else if fix.admin_required && !elevated {
            Self::Administrator
        } else if fix.requires_restart {
            Self::NeedsRestart
        } else if matches!(fix.tier, RemediationTier::AutoSafe) {
            Self::SafeToRun
        } else {
            Self::ChangesWindows
        }
    }

    /// The short label beside the fix button.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OpensWindows => "Opens Windows",
            Self::CantBeUndone => "Can't be undone",
            Self::Administrator => "Administrator",
            Self::NeedsRestart => "Needs a restart",
            Self::SafeToRun => "Safe to run",
            Self::ChangesWindows => "Changes Windows",
        }
    }

    /// One plain sentence that explains the label.
    #[must_use]
    pub const fn detail(self) -> &'static str {
        match self {
            Self::OpensWindows => "Nothing changes until you choose what to do there.",
            Self::CantBeUndone => "Deleted items can't be recovered afterwards.",
            Self::Administrator => "WFDiag reopens with administrator rights and comes back here.",
            Self::NeedsRestart => "It takes effect after Windows restarts.",
            Self::SafeToRun => "Checked again automatically when it finishes.",
            Self::ChangesWindows => "You confirm once before it runs.",
        }
    }
}

/// Why some checks did not run, as the end of a sentence that starts with a
/// count: "3 checks" + " need administrator rights".
#[must_use]
pub const fn not_checked_reason(gap: CheckGap, count: usize) -> &'static str {
    let one = count == 1;
    match gap {
        CheckGap::NotRun => {
            if one {
                "is not part of this scan"
            } else {
                "are not part of this scan"
            }
        }
        CheckGap::Administrator => {
            if one {
                "needs administrator rights"
            } else {
                "need administrator rights"
            }
        }
        CheckGap::ConnectivityOff => {
            if one {
                "needs the internet test, which is off in Settings"
            } else {
                "need the internet test, which is off in Settings"
            }
        }
        CheckGap::WindowsUpdate => {
            if one {
                "is answered in Windows Update"
            } else {
                "are answered in Windows Update"
            }
        }
        CheckGap::Inconclusive => "didn't finish",
    }
}

/// "1 check" / "3 checks", "1 problem" / "2 problems" and so on.
#[must_use]
pub fn count(n: usize, singular: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {singular}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wfdiag_native_issues::{find_remediation_metadata as find, remediation_catalog};

    fn safety(id: &str, elevated: bool) -> FixSafety {
        FixSafety::for_fix(find(id).expect("catalog id"), elevated)
    }

    #[test]
    fn every_fix_gets_one_safety_label() {
        for fix in remediation_catalog() {
            let label = FixSafety::for_fix(fix, false).label();
            assert!(!label.is_empty(), "{}", fix.id);
        }
        assert_eq!(
            safety("open_storage_settings", false),
            FixSafety::OpensWindows
        );
        assert_eq!(safety("empty_recycle_bin", false), FixSafety::CantBeUndone);
        // Permanent outranks missing rights.
        assert_eq!(safety("clear_windows_temp", false), FixSafety::CantBeUndone);
        assert_eq!(safety("enable_firewall", false), FixSafety::Administrator);
        assert_eq!(safety("enable_firewall", true), FixSafety::SafeToRun);
        assert_eq!(safety("network_reset", true), FixSafety::NeedsRestart);
        assert_eq!(safety("flush_dns", false), FixSafety::SafeToRun);
        assert_eq!(safety("sfc_scannow", true), FixSafety::ChangesWindows);
    }

    #[test]
    fn severity_and_reasons_read_as_plain_words() {
        assert_eq!(severity_label(IssueSeverity::Critical), "Important");
        assert_eq!(severity_label(IssueSeverity::Info), "Worth a look");
        let sentence = format!(
            "{} {}",
            count(3, "check"),
            not_checked_reason(CheckGap::Administrator, 3)
        );
        assert_eq!(sentence, "3 checks need administrator rights");
        assert_eq!(
            format!(
                "{} {}",
                count(1, "check"),
                not_checked_reason(CheckGap::NotRun, 1)
            ),
            "1 check is not part of this scan"
        );
    }
}
