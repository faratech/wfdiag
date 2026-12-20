//! A one-visit return address for the recorder. It carries no authorization
//! to collect data, no raw task output and no copy of a session.
use super::{applications::Selection, cases::CaseSnapshot};
use crate::AppSnapshot;
use wfdiag_native_issues::guidance::Case;

/// Which group of local controls to bring into view.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Recorder {
    /// Resource pressure and slowdown marks.
    Performance,
    /// Adapter changes and optional, separately approved connection checks.
    Connection,
}

/// A return target validated against the currently displayed assessment.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ReturnTo {
    /// The original PC health assessment.
    Health,
    /// The original app or process selection.
    Application,
}

/// Only the currently open case or app can create this navigation context.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct RecordingLink {
    recorder: Recorder,
    session_id: Option<String>,
    application: Option<Box<Selection>>,
}

impl RecordingLink {
    /// Create a link while rendering an assessment. Opening it revalidates
    /// the current session, even if the user switched cases before clicking.
    #[must_use]
    pub fn from_case(case: &Case, recorder: Recorder) -> Self {
        Self {
            recorder,
            session_id: Some(case.session_id.clone()),
            application: None,
        }
    }

    /// A running process can be inspected without first running a scan.
    #[must_use]
    pub fn from_application(view: &CaseSnapshot) -> Option<Self> {
        Some(Self {
            recorder: Recorder::Performance,
            session_id: view.current.as_ref().map(|c| c.session_id.clone()),
            application: Some(Box::new(view.selected_application()?.clone())),
        })
    }

    /// This selection controls presentation only.
    #[must_use]
    pub const fn recorder(&self) -> Recorder {
        self.recorder
    }

    /// Accessible label for the reversible navigation action.
    #[must_use]
    pub const fn return_label(&self) -> &'static str {
        if self.application.is_some() {
            "Back to app assessment"
        } else {
            "Back to PC health"
        }
    }

    /// A new, deleted or replaced selection must never silently redirect.
    #[must_use]
    pub fn return_to(&self, snapshot: &AppSnapshot) -> Option<ReturnTo> {
        let view = &snapshot.guidance;
        if snapshot.scan_busy()
            || snapshot.scan.session_id != self.session_id
            || view.current.as_ref().map(|c| c.session_id.as_str()) != self.session_id.as_deref()
        {
            return None;
        }
        if let Some(selection) = &self.application {
            (view.selected_application() == Some(selection.as_ref()))
                .then_some(ReturnTo::Application)
        } else {
            snapshot.scan_overview.as_ref().map(|_| ReturnTo::Health)
        }
    }
}

/// The selected panel is display state only. A live recording remains
/// stoppable across workspace changes even when its panel is not shown.
#[must_use]
pub fn panel(
    visit: Option<&RecordingLink>,
    selected: Option<Recorder>,
    performance: bool,
    connection: bool,
    awaiting_consent: bool,
) -> Option<Recorder> {
    if awaiting_consent {
        return Some(Recorder::Connection);
    }
    visit.map(RecordingLink::recorder).or(selected).or({
        if performance {
            Some(Recorder::Performance)
        } else if connection {
            Some(Recorder::Connection)
        } else {
            None
        }
    })
}

/// Stable timer value with the recorder's own two-minute limit.
#[must_use]
pub fn elapsed_label(seconds: u64) -> String {
    let t = seconds.min(120);
    format!("{}:{:02}", t / 60, t % 60)
}

#[cfg(test)]
mod screen_tests {
    use super::*;
    #[test]
    fn the_idle_monitor_never_opens_both_recorders_or_hides_consent() {
        use Recorder::{Connection, Performance};
        assert_eq!(panel(None, None, false, false, false), None);
        for choice in [Some(Connection), Some(Performance)] {
            assert_eq!(panel(None, choice, false, false, false), choice);
            assert_eq!(panel(None, choice, false, false, true), Some(Connection));
        }
        assert_eq!(panel(None, None, true, false, false), Some(Performance));
        assert_eq!(panel(None, None, false, true, false), Some(Connection));
    }
    #[test]
    fn timer_does_not_use_the_number_of_successful_samples() {
        assert_eq!(elapsed_label(0), "0:00");
        assert_eq!(elapsed_label(79), "1:19");
        assert_eq!(elapsed_label(u64::MAX), "2:00");
    }
}
