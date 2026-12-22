//! Update-check scheduling.
//!
//! The decision of whether a newer release exists lives in
//! `wfdiag_native_update`. This module owns everything around it: the delay
//! after launch before the passive check runs, the once-a-day throttle, and
//! the rule that a user-initiated check ignores both.

use std::time::Duration;
use wfdiag_native_update::{UpdateOutcome, policy};

/// How long after launch the passive check may run.
pub const START_DELAY: Duration = policy::START_DELAY;
/// How long an "update available" notice stays on screen.
pub const NOTICE_DURATION: Duration = policy::NOTICE_DURATION;

/// Why an update check is being requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateCheckReason {
    /// The passive check that runs shortly after launch.
    Startup,
    /// The user asked, from the About surface.
    Manual,
}

/// What the scheduler decided about one requested check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateSchedule {
    /// Run the check now and record the timestamp.
    Check,
    /// A check already ran inside the throttle window.
    Throttled,
    /// A check is already in flight.
    AlreadyRunning,
}

/// The pure scheduling decision.
///
/// A manual check bypasses the throttle but never runs two checks at once.
#[must_use]
pub const fn schedule(
    reason: UpdateCheckReason,
    in_flight: bool,
    throttle_allows: bool,
) -> UpdateSchedule {
    if in_flight {
        return UpdateSchedule::AlreadyRunning;
    }
    match reason {
        UpdateCheckReason::Manual => UpdateSchedule::Check,
        UpdateCheckReason::Startup => {
            if throttle_allows {
                UpdateSchedule::Check
            } else {
                UpdateSchedule::Throttled
            }
        }
    }
}

/// What About says about updates, and whether it offers to check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AboutCheck {
    /// The state of the last check, once there is one to report.
    pub line: Option<&'static str>,
    /// Show "Check for updates". A copy that never checks offers none.
    pub offered: bool,
    /// The button can be pressed now.
    pub ready: bool,
}

impl Default for AboutCheck {
    fn default() -> Self {
        about_check(false, false, None)
    }
}

/// Project the last check for About. An available release has its own line and
/// download button there.
#[must_use]
pub const fn about_check(
    in_flight: bool,
    failed: bool,
    last: Option<&UpdateOutcome>,
) -> AboutCheck {
    const FAILED: Option<&str> =
        Some("Could not check for updates. Check your connection and try again.");
    let line = match last {
        _ if in_flight => Some("Checking for updates…"),
        // An older answer must not pass for this one.
        _ if failed => FAILED,
        Some(UpdateOutcome::UpToDate) => Some("This is the latest version."),
        Some(UpdateOutcome::Failed(_)) => FAILED,
        Some(UpdateOutcome::Silent) => Some("The Microsoft Store keeps its copies up to date."),
        Some(UpdateOutcome::Available(_)) | None => None,
    };
    AboutCheck {
        line,
        offered: !matches!(
            last,
            Some(UpdateOutcome::Silent | UpdateOutcome::Available(_))
        ),
        ready: !in_flight,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn about_offers_a_check_only_where_one_can_answer() {
        use super::about_check;
        use wfdiag_native_update::UpdateOutcome;
        let idle = about_check(false, false, None);
        assert!(idle.offered && idle.ready && idle.line.is_none());
        let busy = about_check(true, false, None);
        assert!(busy.offered && !busy.ready && busy.line.is_some());
        assert!(!about_check(false, false, Some(&UpdateOutcome::Silent)).offered);
        assert_ne!(
            about_check(false, true, Some(&UpdateOutcome::UpToDate)).line,
            about_check(false, false, Some(&UpdateOutcome::UpToDate)).line
        );
        assert!(about_check(false, false, Some(&UpdateOutcome::UpToDate)).offered);
    }

    use super::{START_DELAY, UpdateCheckReason, UpdateSchedule, schedule};
    use std::time::Duration;

    #[test]
    fn the_startup_check_honours_the_throttle_and_a_manual_check_does_not() {
        assert_eq!(
            schedule(UpdateCheckReason::Startup, false, true),
            UpdateSchedule::Check
        );
        assert_eq!(
            schedule(UpdateCheckReason::Startup, false, false),
            UpdateSchedule::Throttled
        );
        assert_eq!(
            schedule(UpdateCheckReason::Manual, false, false),
            UpdateSchedule::Check
        );
    }

    #[test]
    fn no_reason_starts_a_second_concurrent_check() {
        assert_eq!(
            schedule(UpdateCheckReason::Manual, true, true),
            UpdateSchedule::AlreadyRunning
        );
        assert_eq!(
            schedule(UpdateCheckReason::Startup, true, true),
            UpdateSchedule::AlreadyRunning
        );
    }

    #[test]
    fn the_startup_delay_matches_the_shipping_policy() {
        assert_eq!(START_DELAY, Duration::from_secs(5));
    }
}
