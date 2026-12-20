//! The command palette's own state.

#![deny(unsafe_code)]

use wfdiag_app::domain::tools::{Browser, Directory, Target};
use windows_reactor::*;

/// Everything the command palette renders.
pub(crate) struct PaletteDialog {
    pub(crate) open: bool,
    pub(crate) browser: Browser,
    pub(crate) directory: Option<Directory>,
    pub(crate) scroll: ElementRef<ScrollView>,
    pub(crate) close_focused: bool,
    pub(crate) focus_revision: u64,
    /// Open only after the native popup releases focus.
    pub(crate) pending: Option<Target>,
    pub(crate) query_reference: ElementRef<TextBox>,
    pub(crate) button_reference: ElementRef<Button>,
    pub(crate) sidebar: ElementRef<Button>,
    pub(crate) epoch: u64,
    /// The delayed focus handoff a `ContentDialog` needs on open and close.
    pub(crate) focus_task: Option<ComponentTask>,
}

impl Default for PaletteDialog {
    fn default() -> Self {
        Self {
            open: false,
            browser: Browser::default(),
            directory: None,
            scroll: ElementRef::new(),
            close_focused: false,
            focus_revision: 0,
            pending: None,
            query_reference: ElementRef::new(),
            button_reference: ElementRef::new(),
            sidebar: ElementRef::new(),
            epoch: 0,
            focus_task: None,
        }
    }
}

impl PaletteDialog {
    pub(crate) fn focus_active(&mut self) {
        self.focus_revision = self.focus_revision.wrapping_add(1);
    }
}
