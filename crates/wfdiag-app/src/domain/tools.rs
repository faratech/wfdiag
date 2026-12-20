//! All tools is a local directory of places in `WFDiag`. It has no access to
//! execution ports or grants. Opening a destination never means "run".
use super::{
    dashboard::Topic,
    navigation::{Page, SettingsSection},
    recording_link::Recorder,
    telemetry::Metric,
};
use wfdiag_native_issues::guidance::{Area, Symptom};

mod catalog;
mod search;
pub use catalog::Directory;
pub(crate) use search::normalize;
pub use search::{Browser, Choice, Row};

/// The six questions someone can start with, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// Scan scope and individual checks.
    Check,
    /// Troubleshooting guides and reviewed maintenance.
    Fix,
    /// Inventory and observations.
    Explore,
    /// Live measurements and running apps.
    Activity,
    /// Saved results, explanations and exports.
    Review,
    /// Preferences, provider setup and help.
    Settings,
}
impl Group {
    /// Stable order even when a scan or recording is running.
    pub const ALL: [Self; 6] = [
        Self::Check,
        Self::Fix,
        Self::Explore,
        Self::Activity,
        Self::Review,
        Self::Settings,
    ];
    /// Plain-language section heading.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Check => "Check my PC",
            Self::Fix => "Fix a problem",
            Self::Explore => "Explore my PC",
            Self::Activity => "View activity",
            Self::Review => "Review and share",
            Self::Settings => "Settings and help",
        }
    }
    /// Visible examples for the collapsed group.
    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Check => "Quick, full and individual checks",
            Self::Fix => "Symptoms, findings and maintenance",
            Self::Explore => "Storage, hardware, updates and security",
            Self::Activity => "Live graphs, recordings and processes",
            Self::Review => "Results, history, reports and AI",
            Self::Settings => "Appearance, privacy, setup and shortcuts",
        }
    }
}

/// A requested view or control. No command, user content or approval can
/// be stored here. Dynamic IDs are resolved against the current catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A main page or one of the existing secondary pages.
    Page(Page),
    /// Scan options with Quick selected.
    Quick,
    /// Scan options with Full selected.
    Full,
    /// Active progress and Stop control.
    Progress,
    /// A single diagnostic's description and separate View and Run buttons.
    Check(String),
    /// The reviewed checklist builder.
    Checklist,
    /// The problem finder.
    Problems,
    /// A specific symptom before running its checks.
    Guide(Symptom),
    /// Recently failed apps and application checks.
    Applications,
    /// The list of optional Windows maintenance tools.
    Maintenance,
    /// One maintenance tool before review.
    Utility(String),
    /// All health areas.
    Areas,
    /// An area with a specific display topic selected.
    Area(Area, Topic),
    /// A resource's graph.
    Graph(Metric),
    /// The graph settings panel.
    Graphs,
    /// A recorder's controls. Starting is separate.
    Recorder(Recorder),
    /// The live connection panel.
    Connections,
    /// System summary on the live screen.
    System,
    /// Process filter controls.
    ProcessFilters,
    /// View, columns, status sorting and refresh interval.
    ProcessView,
    /// Target selection and process management.
    ProcessActions,
    /// The expandable detail section of PC health.
    ScanDetails,
    /// Evidence supporting the verdict.
    Assessment,
    /// The checks collected in this scan.
    Results,
    /// Missing or incomplete measurements.
    Coverage,
    /// Local explanation with optional reviewed AI paths.
    Explanation,
    /// Report destinations for the current scan.
    Share,
    /// The report tab, with generation and copying still separate.
    AiReport,
    /// Session notes, recovery and rechecks.
    Sessions,
    /// Reliability timeline.
    Timeline,
    /// Trends, verification and history management.
    HistoryTools,
    /// Comparison, tagging and reference controls.
    SessionOptions,
    /// Settings group or nested setup page.
    Settings(SettingsSection),
    /// Show this provider's configuration without activating it.
    Provider(wfdiag_native_ai_provider::AIProvider),
    /// The title bar control for sidebar labels.
    Sidebar,
    /// Keyboard shortcut reference.
    Shortcuts,
    /// Version and update information.
    About,
}

/// Only display facts needed to describe availability. Re-evaluate at
/// selection time because the directory can stay open during a scan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Availability {
    /// The diagnostics engine is collecting or cancelling.
    pub scanning: bool,
    /// Latest measurements can be inspected.
    pub results: bool,
    /// The assessment belongs to the current scan.
    pub assessed: bool,
    /// The current scan has a case.
    pub has_case: bool,
    /// The existing export policy allows review.
    pub share: bool,
    /// The user has enabled the assistant.
    pub assistant: bool,
    /// Live checks cannot be used in a deterministic preview.
    pub preview: bool,
    /// A narrow window hides the sidebar toggle.
    pub compact_sidebar: bool,
    /// A recording is tied to a particular visit.
    pub recording: Option<Recorder>,
}

impl Target {
    /// Tell people what is missing, even when the tool cannot open yet.
    #[must_use]
    pub fn unavailable(&self, state: Availability) -> Option<&'static str> {
        use Target::{Area, Areas, Page as Screen};
        let busy = state.scanning;
        match self {
            Self::Sidebar if state.compact_sidebar => {
                Some("Widen the window to show sidebar labels.")
            }
            Self::Progress if !busy => Some("No scan is running."),
            Screen(Page::Ai) | Self::AiReport if !state.assistant => {
                Some("Turn on the assistant in Settings.")
            }
            Self::Recorder(which) if state.recording.is_some_and(|active| active != *which) => {
                Some("Finish the active recording first.")
            }
            Self::Progress
            | Self::AiReport
            | Screen(_)
            | Self::Graph(_)
            | Self::Graphs
            | Self::System
            | Self::Connections
            | Self::Recorder(_)
            | Self::ProcessFilters
            | Self::ProcessView
            | Self::ProcessActions
            | Self::HistoryTools
            | Self::SessionOptions
            | Self::Provider(_)
            | Self::Settings(_)
            | Self::Sidebar
            | Self::Shortcuts
            | Self::About => None,
            _ if busy => Some("Wait for the current scan to finish."),
            Self::Guide(_) | Self::Quick | Self::Full | Self::Check(_) if state.preview => {
                Some("Live checks are unavailable in this preview.")
            }
            Self::Assessment
            | Self::Coverage
            | Self::Results
            | Self::Explanation
            | Self::ScanDetails
            | Self::Share
                if !state.results =>
            {
                Some("Run a scan in PC health first.")
            }
            Self::Assessment | Self::Explanation if !state.has_case => {
                Some("Wait for the scan assessment.")
            }
            Self::Coverage | Self::Assessment | Self::Explanation if !state.assessed => {
                Some("Wait for the scan assessment.")
            }
            Self::Share if !state.share => Some("Wait for a completed scan and assessment."),
            Area(..)
            | Areas
            | Self::Assessment
            | Self::Coverage
            | Self::Results
            | Self::Explanation
            | Self::ScanDetails
            | Self::Share
            | Self::Guide(_)
            | Self::Quick
            | Self::Full
            | Self::Check(_)
            | Self::Sessions
            | Self::Timeline
            | Self::Checklist
            | Self::Problems
            | Self::Applications
            | Self::Maintenance
            | Self::Utility(_) => None,
        }
    }
}

#[cfg(test)]
mod tests;

/// Geometry in logical pixels for the native tool list. A common row
/// pitch lets arrows keep the query caret while tracking off-screen rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ListLayout {
    /// Leave room for the native dialog padding.
    pub width: f64,
    /// Height available for scrolling, after reserving the search and hints.
    pub viewport: f64,
    /// Row height including the two-pixel gap.
    pub pitch: f64,
    /// Extra wrapping for narrow windows or larger system text.
    pub lines: i32,
}
impl ListLayout {
    /// Fit under the native dialog's 548-pixel maximum.
    #[must_use]
    pub fn fit(width: f64, height: f64, text_scale: f64) -> Self {
        let scale = text_scale.clamp(1., 2.25);
        let width = (width - 48.).clamp(220., 500.);
        let lines = if width / scale >= 415. { 1 } else { 2 };
        let pitch = (17. + 38. * scale * f64::from(lines)).ceil();
        let viewport = (height * 0.65 - 74. * scale).clamp(pitch, 430.);
        Self {
            width,
            viewport,
            pitch,
            lines,
        }
    }

    /// Keep a complete active row in view. Include the first child of an
    /// expanded group so its purpose is visible immediately.
    #[must_use]
    pub fn offset(self, index: usize, expanded: bool) -> f64 {
        let n = f64::from(u32::try_from(index).unwrap_or(u32::MAX));
        let margin = if expanded {
            (self.pitch * 0.5).min(self.viewport - self.pitch)
        } else {
            (self.viewport - self.pitch) * 0.5
        };
        (n * self.pitch - margin).max(0.)
    }
}
