//! The plain result card after a fix: did it work, and what changed.
//!
//! The verdict comes from the targeted recheck (`Outcome`), never from the
//! command's own exit status. A before and after value is shown only when the
//! receipt measured the same volume both times; most fixes have no number, so
//! the card falls back to the verdict alone.

use wfdiag_native_issues::guidance::{
    Outcome,
    readings::bytes_text,
    receipts::{Execution, Receipt},
};

/// What the result card is about to say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixState {
    /// The recheck has not finished yet.
    Checking,
    /// The recheck no longer detects the problem.
    Fixed,
    /// The recheck still detects the problem.
    StillAProblem,
    /// Ran, but the recheck could not confirm the result.
    Unverified,
    /// A Windows tool opened; the person finishes there, then checks again.
    FinishInWindows,
    /// Takes effect after a restart.
    RestartToFinish,
    /// Only part of the fix completed, and no recheck decided the result.
    PartlyFinished,
    /// The fix failed. Whether it changed anything first is not known.
    DidNotFinish,
    /// The person stopped it.
    Stopped,
}

/// The result card after a fix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixOutcome {
    /// The overall result.
    pub state: FixState,
    /// "Fixed — 24.3 GiB more free", "Still a problem".
    pub headline: String,
    /// One sentence under the headline.
    pub detail: &'static str,
    /// "12.1 GiB free" before and after, only for a matched volume.
    pub before: Option<String>,
    /// Free space afterwards, for the same volume.
    pub after: Option<String>,
}

/// Build the result card from the case's verdict and receipt.
#[must_use]
pub fn fix_outcome(verdict: Option<Outcome>, receipt: Option<&Receipt>) -> FixOutcome {
    let matched = receipt.filter(|r| !r.changed_target);
    let free = |o: Option<&wfdiag_native_issues::guidance::receipts::Observation>| {
        o.map(|o| format!("{} free", bytes_text(o.volume.free)))
    };
    let before = matched.and_then(|r| free(r.before.as_ref()));
    let after = matched.and_then(|r| r.after.as_ref().and(free(r.after.as_ref())));
    let delta = matched.and_then(Receipt::delta);
    let partial = receipt.is_some_and(|r| r.execution == Execution::Partial);
    let (state, headline, detail) = match verdict {
        // Sessions saved by earlier versions recorded a partial run as failed.
        Some(Outcome::Unverified | Outcome::Failed) if partial => (
            FixState::PartlyFinished,
            "Partly finished".to_owned(),
            "Some of the fix completed, but the result couldn't be checked. You can run it again.",
        ),
        None | Some(Outcome::AwaitingRecheck) => (
            FixState::Checking,
            "Checking whether that worked…".to_owned(),
            "The same checks run again now.",
        ),
        Some(Outcome::Cleared) => (
            FixState::Fixed,
            delta
                .as_ref()
                .map_or_else(|| "Fixed".to_owned(), |d| format!("Fixed — {d}")),
            "Checked again just now: the problem is gone.",
        ),
        Some(Outcome::StillDetected) => (
            FixState::StillAProblem,
            "Still a problem".to_owned(),
            "Checked again: the problem is still there. Try the next step or ask the assistant.",
        ),
        Some(Outcome::Unverified | Outcome::RestartUnverified) => (
            FixState::Unverified,
            "Done, but the result couldn't be checked".to_owned(),
            "The recheck could not decide. You can run it again.",
        ),
        Some(Outcome::ToolOpened) => (
            FixState::FinishInWindows,
            "Finish in Windows, then check again".to_owned(),
            "Nothing was changed here. Check again when you are done.",
        ),
        Some(Outcome::RestartNeeded) => (
            FixState::RestartToFinish,
            "Restart to finish".to_owned(),
            "It takes effect after Windows restarts. WFDiag checks again afterwards.",
        ),
        Some(Outcome::Failed) => (
            FixState::DidNotFinish,
            "The fix didn't finish".to_owned(),
            "Technical details show what stopped it.",
        ),
        Some(Outcome::Cancelled) => (
            FixState::Stopped,
            "Stopped before it finished".to_owned(),
            "Some steps may have run. Check again to see where things stand.",
        ),
    };
    FixOutcome {
        state,
        headline,
        detail,
        before,
        after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_decides_and_no_number_is_invented() {
        let fixed = fix_outcome(Some(Outcome::Cleared), None);
        assert_eq!(fixed.state, FixState::Fixed);
        assert_eq!(fixed.headline, "Fixed");
        assert!(fixed.before.is_none() && fixed.after.is_none());

        assert_eq!(fix_outcome(None, None).state, FixState::Checking);
        assert_eq!(
            fix_outcome(Some(Outcome::StillDetected), None).headline,
            "Still a problem"
        );
        assert_eq!(
            fix_outcome(Some(Outcome::ToolOpened), None).state,
            FixState::FinishInWindows
        );
        // A failed command may have changed something first.
        let failed = fix_outcome(Some(Outcome::Failed), None);
        assert_eq!(failed.state, FixState::DidNotFinish);
        assert!(!failed.detail.contains("Nothing was changed"));
    }
}
