//! The Monitor screen's own view state and message alphabet.

#![deny(unsafe_code)]

use crate::fixtures::visual::VisualState;
#[cfg(feature = "validation")]
use crate::fixtures::visual::fixture_trace;
use wfdiag_app::domain::connections::{Filter, List};
use wfdiag_app::domain::recording_link::RecordingLink;
use wfdiag_app::domain::telemetry::{Cursor, History, Metric, Window};
use wfdiag_ui_core::SystemStats;
use windows_reactor::{Button, ElementRef, ScrollView};

/// Everything the Monitor page renders.
#[derive(Default)]
pub(crate) struct MonitorScreen {
    pub(crate) visit: Option<RecordingLink>,
    pub(crate) recorder: Option<wfdiag_app::domain::recording_link::Recorder>,
    pub(crate) recorder_focus: ElementRef<Button>,
    pub(crate) return_focus: ElementRef<Button>,
    pub(crate) page_scroll: ElementRef<ScrollView>,
    pub(crate) interruption: usize,
    pub(crate) dropout_period: Option<usize>,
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
    pub(crate) history: History,
    pub(crate) cursor: Cursor,
    pub(crate) selected_volume: Option<String>,
    pub(crate) exact_volume: Option<bool>,
    pub(crate) motion_pin: bool,
    pub(crate) processor_group: usize,
    pub(crate) selected_processor: Option<usize>,
    pub(crate) accelerator: Option<(u64, Option<usize>)>,
    pub(crate) show_overview: bool,
    pub(crate) compare_graphs: Option<bool>,
    pub(crate) pin_next_sample: bool,
    pub(crate) scan_volumes: Option<bool>,
    pub(crate) compare_locations: bool,
    pub(crate) hardware_details: bool,
    pub(crate) error: Option<String>,
    pub(crate) connections: List,
    pub(crate) connection_status: wfdiag_app::snapshot::ConnectionStatus,
    pub(crate) watching_connections: bool,
    pub(super) connections_scroll: ElementRef<ScrollView>,
}

impl MonitorScreen {
    pub(crate) fn set_motion_preference(&mut self, enabled: bool) {
        self.pin_next_sample = enabled && self.history.samples.is_empty();
        if enabled {
            self.pin_current();
        } else if self.motion_pin {
            self.cursor.release();
            self.motion_pin = false;
        }
    }
    pub(crate) fn pin_current(&mut self) {
        if !self.history.samples.is_empty() && !self.cursor.pinned() {
            self.cursor
                .select(&self.history, f64::from(self.cursor.window.seconds()));
            self.motion_pin = true;
        }
    }
    /// The first frame, including the deterministic screenshot fixtures.
    pub(crate) fn new(visual_state: VisualState, fixture_mode: bool) -> Self {
        let mut screen = Self::initial(visual_state, fixture_mode);
        // The resource tiles are the overview's first view; the single large
        // graph follows the tile that is selected.
        screen.show_overview = true;
        screen
    }

    fn initial(visual_state: VisualState, fixture_mode: bool) -> Self {
        #[cfg(feature = "validation")]
        {
            // Keep the first frame empty until the first real sample would arrive.
            if visual_state == VisualState::MonitorEmpty
                || (!fixture_mode && visual_state != VisualState::SettingsBottom)
            {
                return Self::default();
            }
            let (stats, history) = fixture_trace();
            Self {
                stats: Some(stats),
                history,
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
    RecorderPanel(Option<wfdiag_app::domain::recording_link::Recorder>),
    SelectMetric(Metric),
    SetRange(Window),
    Pin(wfdiag_app::domain::telemetry::Moment),
    NextObservation,
    ProcessorGroup(usize),
    InspectProcessor(Option<usize>),
    InspectEngine(u64, Option<usize>),
    ResourceOverview(bool),
    CompareGraphs(bool),
    OpenFavorite,
    ReleasePin,
    ShowNumbers(bool),
    Favorite(Metric),
    SelectVolume(String),
    ToggleVolumeValues(bool),
    ScanVolumes(bool),
    CompareLocations(bool),
    ToggleHardware,
    ReturnToCase(RecordingLink),
    Dropout(wfdiag_app::domain::dropout::Action),
    Interruption(Option<usize>),
    InspectPeriod(Option<usize>),
    /// Pause or resume live sampling.
    ToggleMonitoring,
    RequestNetworkConnections,
    FilterConnections(Filter),
    SearchConnections(String),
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

#[cfg(test)]
mod motion_tests {
    use super::*;
    #[test]
    fn a_motion_change_can_release_only_a_pin_it_owns() {
        let mut m = MonitorScreen::default();
        m.set_motion_preference(true);
        assert!(m.pin_next_sample && !m.cursor.pinned());
        m.history.push_stats(&SystemStats {
            timestamp: 123,
            capture_id: 3,
            ..Default::default()
        });
        m.set_motion_preference(true);
        assert!(m.motion_pin && m.cursor.pinned());
        m.set_motion_preference(false);
        assert!(!m.motion_pin && !m.cursor.pinned());
        m.cursor.select(&m.history, 60.);
        m.set_motion_preference(true);
        m.set_motion_preference(false);
        assert!(m.cursor.pinned());
        assert_eq!(m.cursor.selected_time(&m.history), Some(123));
    }
}
