//! The outcome notice: a palette-painted toast above the status bar.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::message::Message;
use crate::dialogs::notice::state::{NoticeDialog, NoticeKind, NoticeMsg};
use crate::widgets::feedback::{Severity, toast};
use windows_reactor::*;

/// Bottom margin when the notice has the bottom edge to itself.
const NOTICE_BOTTOM_MARGIN: f64 = 28.0;

/// Extra clearance when the update-available bar is also showing, so the
/// two never overlap.
const UPDATE_NOTICE_CLEARANCE: f64 = 84.0;

impl NoticeDialog {
    /// The transient info bar, or nothing when it is not showing.
    pub(crate) fn view(
        &self,
        palette: crate::widgets::palette_colors::Palette,
        update_notice_visible: bool,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        if !self.visible {
            return crate::widgets::chrome::empty_view();
        }
        let epoch = self.epoch;
        let severity = match self.kind {
            NoticeKind::Success => Severity::Success,
            NoticeKind::Info => Severity::Info,
            NoticeKind::Warning => Severity::Warning,
            NoticeKind::Error => Severity::Error,
        };
        let bottom = if update_notice_visible {
            NOTICE_BOTTOM_MARGIN + UPDATE_NOTICE_CLEARANCE
        } else {
            NOTICE_BOTTOM_MARGIN
        };
        Border::new()
            .grid_row_span(2)
            .width(430.0)
            .margin(Thickness::new(0.0, 0.0, 0.0, bottom))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Bottom)
            .automation_name(self.title.clone())
            .content(toast(
                palette,
                severity,
                &self.title,
                &self.message,
                vc.message(Message::Notice(NoticeMsg::Closed { epoch })),
            ))
            .into()
    }
}
