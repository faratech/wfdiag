//! The chrome's own message alphabet: navigation, the pane, and
//! the two shell-level commands that are not any one screen's.

#![deny(unsafe_code)]

/// One chrome message.
#[derive(Clone)]
pub(crate) enum ShellMsg {
    /// A nav-rail or command-bar tag. `None` is a deselection the rail emits
    /// while it is being rebuilt and is ignored.
    Navigate(Option<String>),
    /// Close the assistant panel.
    CloseAssistant,
    /// A left-rail entry.
    Rail(wfdiag_app::domain::navigation::RailEntry),
    /// Open one of the Performance page's tabs.
    Performance(wfdiag_app::domain::navigation::PerformanceTab),
    Back,
    ScanDetails,
    Panel(wfdiag_app::domain::navigation::Panel, bool),
    TogglePane,
    /// Refresh whatever the open page shows.
    Refresh,
    RestartAsAdmin,
}
