//! The Monitor screen's own view state and message alphabet.

#![deny(unsafe_code)]

use crate::app::state::MonitorHistory;
use crate::fixtures::visual::VisualState;
#[cfg(feature = "validation")]
use crate::fixtures::visual::fixture_system_stats;
use wfdiag_app::domain::recording_link::RecordingLink;
use wfdiag_app::ports::monitor::NetworkConnection;
use wfdiag_ui_core::SystemStats;
use windows_reactor::{Button, ElementRef, ScrollView};

/// Everything the Monitor page renders.
#[derive(Default)]
pub(crate) struct MonitorScreen {
    pub(crate) visit: Option<RecordingLink>,
    pub(crate) recorder_focus: ElementRef<Button>,
    pub(crate) return_focus: ElementRef<Button>,
    pub(crate) page_scroll: ElementRef<ScrollView>,
    pub(crate) interruption: usize,
    pub(crate) dropout: wfdiag_app::domain::dropout::DropoutView,
    pub(crate) mark_index: usize,
    pub(crate) performance: wfdiag_app::domain::performance::PerformanceView,
    /// Whether periodic sampling is stopped. Owned here because the Pause /
    /// Resume button is the Monitor page's, but read by the window lifecycle
    /// and by the Processes page, which rides the same tick.
    pub(crate) paused: bool,
    /// Explicit user intent; navigation and visibility never clear it.
    pub(crate) user_paused: bool,
    pub(crate) stats: Option<SystemStats>,
    pub(crate) history: MonitorHistory,
    pub(crate) error: Option<String>,
    pub(crate) network_connections: Option<Vec<NetworkConnection>>,
    pub(crate) network_loading: bool,
}

impl MonitorScreen {
    /// The first frame, including the deterministic screenshot fixtures.
    pub(crate) fn new(visual_state: VisualState, fixture_mode: bool) -> Self {
        #[cfg(feature = "validation")]
        {
            // Keep the first frame empty until the first real sample would arrive.
            if visual_state == VisualState::MonitorEmpty
                || (!fixture_mode && visual_state != VisualState::SettingsBottom)
            {
                return Self::default();
            }
            Self {
                stats: Some(fixture_system_stats()),
                history: MonitorHistory::fixture_258(),
                ..Self::default()
            }
        }
        // A shipping build's knobs are compile-time `Live`/`None`/`false`, so
        // no fixture arm could ever fire.
        #[cfg(not(feature = "validation"))]
        {
            let _ = (visual_state, fixture_mode);
            Self::default()
        }
    }
}

/// Everything the Monitor page can ask for.
#[derive(Clone)]
pub(crate) enum MonitorMsg {
    ReturnToCase(RecordingLink),
    Dropout(wfdiag_app::domain::dropout::Action),
    Interruption(Option<usize>),
    /// Pause or resume live sampling.
    ToggleMonitoring,
    RequestNetworkConnections,
    RecordMinimized,
    Record,
    Mark,
    SelectMark(Option<usize>),
    Stop,
    Attach,
    Discard,
    PressureAlerts(bool),
}

#[cfg(all(test, feature = "validation"))]
mod tests {
    use super::*;

    #[test]
    fn empty_capture_has_no_telemetry_even_with_the_populated_switch() {
        for fixture in [false, true] {
            let monitor = MonitorScreen::new(VisualState::MonitorEmpty, fixture);
            assert!(monitor.stats.is_none());
            assert!(monitor.history.samples.is_empty());
        }
        assert!(
            MonitorScreen::new(VisualState::SettingsBottom, false)
                .stats
                .is_some()
        );
    }
}
