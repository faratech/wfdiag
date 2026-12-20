//! The chrome's own view state: everything that is not a screen or a dialog.
//!
//! [`ShellState`] is what is left of the root component once each screen and
//! each dialog owns its own struct: which page is open, how the window is
//! painted and sized, who the host is, and the one status line. Screens read
//! it through [`crate::app::screen::ScreenCx`] and never write it — a screen
//! that needs the status line or a page change emits an
//! [`crate::app::screen::Effect`] instead.

#![deny(unsafe_code)]

use crate::app::state::Page;
use crate::fixtures::visual::{LiveTestFixture, VisualState};
use wfdiag_native_settings::AppSettings;
use wfdiag_native_system::{ArchitectureSnapshot, SystemInfo};
use windows_reactor::*;

/// The shell chrome's view state.
// Independent presentational facts, each read by a different surface.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct ShellState {
    pub(crate) accessibility: crate::platform::accessibility::Preferences,
    // ---- chrome and layout --------------------------------------------
    pub(crate) page: Page,
    /// The assistant panel beside the page. `Page::Ai` opens it.
    pub(crate) assistant_open: bool,
    pub(crate) live_test_fixture: Option<LiveTestFixture>,
    pub(crate) theme: WindowTheme,
    pub(crate) effective_color_scheme: ColorScheme,
    pub(crate) window_size: WindowSize,
    pub(crate) requested_client_width: f64,
    pub(crate) requested_client_height: f64,
    pub(crate) pane_open: bool,
    pub(crate) deterministic_visual: bool,
    pub(crate) visual_state: VisualState,
    pub(crate) status: String,
    /// One-shot latch for #206 (toast failure) and #207 (degraded instance
    /// watch): both are session-level facts, so the status line states each
    /// at most once instead of re-announcing it on every scan or wake.
    pub(crate) notification_failure_reported: bool,
    pub(crate) degraded_instance_watch_reported: bool,

    /// The persisted settings document, as the engine last published it.
    /// Every surface reads it; only the Settings dialog edits a draft of it.
    pub(crate) settings: AppSettings,

    // ---- host identity -------------------------------------------------
    pub(crate) system_info: SystemInfo,
    pub(crate) architecture: Option<ArchitectureSnapshot>,
    pub(crate) system_error: Option<String>,
    pub(crate) is_admin: bool,

    // ---- window integration ---------------------------------------------
    pub(crate) window_hook_installed: bool,
    pub(crate) window_hook_retry_failures: u8,
    pub(crate) window_hook_retry_task: Option<ComponentTask>,
    pub(crate) window_lifecycle_revision: u64,
    pub(crate) window_usable: bool,
    pub(crate) telemetry_requested: bool,
    pub(crate) instance_wait: Option<ComponentTask>,
}

impl ShellState {
    pub(crate) fn reduce_motion(&self) -> bool {
        self.accessibility.reduce_motion || self.settings.display.reduce_motion
    }

    /// The width the open assistant panel takes beside the page, or 0 when it
    /// is closed or, below 900 px, fills the content area instead.
    pub(crate) fn docked_assistant_width(&self) -> f64 {
        if self.assistant_open && self.window_size.width >= 900. {
            crate::app::consts::ASSISTANT_PANEL_WIDTH.min((self.window_size.width / 2.).max(320.))
        } else {
            0.
        }
    }

    /// The width the page itself gets, in logical (text-scale 1) pixels: the
    /// window less the docked panel. Layout breakpoints and the availability
    /// of the sidebar command both follow it.
    pub(crate) fn page_width(&self, text_scale: f64) -> f64 {
        let docked = self.docked_assistant_width();
        (self.window_size.width - if docked > 0. { docked + 8. } else { 0. }) / text_scale
    }
}
