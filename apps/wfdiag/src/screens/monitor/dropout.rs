//! Controls for the separate, foreground-only connection recorder.
#![deny(unsafe_code)]
use super::state::{MonitorMsg, MonitorScreen};
use crate::app::{WfdiagShell, message::Message, screen::ShellEnv};
use crate::widgets::{
    buttons::{Tone, Toned},
    chrome::{flow_rows, section_label},
    typography::{BODY, CARD_RADIUS},
};
use wfdiag_app::domain::dropout::{Action, MAX_MARKS};
use windows_reactor::*;

impl MonitorScreen {
    pub(super) fn dropout_panel(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let p = env.palette;
        let state = &self.dropout;
        let row = |s: &str| {
            TextBlock::new()
                .text(s)
                .font_size(BODY)
                .text_wrapping(TextWrapping::Wrap)
                .foreground(p.secondary)
        };
        let mut lines: Vec<View> = vec![section_label(p, "Record an internet dropout").into()];
        let mut buttons = vec![];
        let select = vc.callback(|index| Message::Monitor(MonitorMsg::Interruption(index)));
        let mut action = |label: &'static str, a: Action, enabled: bool| {
            let target = enabled
                && matches!(a, Action::Local | Action::Mark | Action::Dismiss)
                && self.visit.as_ref().is_some_and(|link| {
                    link.recorder() == wfdiag_app::domain::recording_link::Recorder::Connection
                });
            let button = Button::new()
                .tone(p, Tone::Secondary)
                .automation_name(label)
                .content(label)
                .is_enabled(enabled && !env.deterministic_visual)
                .on_click(vc.message(Message::Monitor(MonitorMsg::Dropout(a))));
            let button = if target {
                button.element_ref(&self.recorder_focus)
            } else {
                button
            };
            buttons.push((button.into(), label.len() as f64 * 8.0 + 42.0));
        };
        if let Some(review) = &state.review {
            lines.push(row(&review.description()).into());
            action(
                "Allow for this recording",
                Action::Approve(review.clone()),
                true,
            );
            action("Cancel review", Action::Dismiss, true);
        } else if state.recording {
            let mode = if state.probes {
                "With approved connection checks"
            } else {
                "Local adapters only"
            };
            lines.push(row(&format!("{mode} · {} adapter readings · {} probe rounds · {} marks. Mark a dropout when you notice it.",state.samples,state.rounds,state.marks)).foreground(p.accent).into());
            lines.push(row("Recording stops after two minutes, on pause, or when the window is minimized, locked or hidden.").into());
            if let Some(status) = &state.latest {
                lines.push(row(status).into());
            }
            action("Mark interruption", Action::Mark, state.marks < MAX_MARKS);
            action("Finish dropout recording", Action::Stop, true);
            action("Cancel dropout recording", Action::Discard, true);
        } else if let Some(report) = &state.report {
            if let Some(comparison) = state.comparisons.get(self.interruption) {
                let names = (1..=state.comparisons.len())
                    .map(|i| format!("Interruption {i}"))
                    .collect::<Vec<_>>();
                lines.push(
                    ComboBox::new()
                        .items_source(names)
                        .selected_index(Some(self.interruption))
                        .automation_name("Review interruption")
                        .on_selection_changed(select)
                        .into(),
                );
                lines.push(row(comparison).is_text_selection_enabled(true).into());
            }
            lines.push(row(report).is_text_selection_enabled(true).into());
            action("Discard dropout recording", Action::Discard, true);
        } else {
            lines.push(row("Record local adapter changes every five seconds for two minutes. Keep this window visible and mark each interruption. Results stay in memory and are excluded from History and exports.").into());
            if self.user_paused {
                lines.push(row("Resume monitoring to start.").into());
            }
            action("Record locally", Action::Local, !self.user_paused);
            action("Review repeated tests", Action::Review, !self.user_paused);
        }
        let width = env.window_size.width - if env.pane_expanded { 320.0 } else { 160.0 };
        lines.push(flow_rows(
            buttons,
            width.max(250.0),
            8.0,
            HorizontalAlignment::Left,
        ));
        Border::new()
            .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
            .padding(Thickness::uniform(12.0))
            .corner_radius(CARD_RADIUS)
            .background(p.card)
            .border_brush(p.border)
            .border_thickness(1.0)
            .content(StackPanel::new().spacing(8.0).children(lines))
            .into()
    }
}
