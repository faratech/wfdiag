//! Optional local model onboarding, including a separate install decision.
#![deny(unsafe_code)]

use super::state::{AiMsg, AiScreen};
use crate::app::{
    WfdiagShell,
    message::Message,
    screen::{ScreenCx, ShellEnv},
    state::AiMode,
};
use crate::widgets::{
    buttons::{Tone, Toned, popup_button},
    chrome::{dialog_host, empty_view},
    typography::{BODY, CAPTION},
};
use wfdiag_app::{AppCommand, snapshot_ai::LocalSetup};
use windows_reactor::*;

impl AiScreen {
    pub(super) fn local_command(cx: &mut ScreenCx<'_>, command: AppCommand) {
        let outcome = cx.dispatch(command);
        cx.report_rejection(&outcome);
    }

    pub(super) fn local_setup_strip(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let p = env.palette;
        if env.deterministic_visual {
            return empty_view();
        }
        if self.summary_only && matches!(self.local_setup, LocalSetup::Idle) {
            return TextBlock::new().font_size(CAPTION).foreground(p.secondary)
                .text("Summary-only chat · No tools or extra system data. Choose New conversation for normal chat.").text_wrapping(TextWrapping::Wrap).into();
        }
        let state = &self.local_setup;
        let (label, buttons) = match state {
            LocalSetup::Idle
                if self.mode == AiMode::Assistant
                    && self.messages.is_empty()
                    && !self.interaction_blocked()
                    && (env.settings.preferred_ai_provider != "ollama"
                        || self.provider_status.as_ref().is_none_or(|s| {
                            s.active_provider == wfdiag_native_ai_provider::AIProvider::None
                        })) =>
            {
                (
                    "Want to try a local model? Check memory, disk space and Ollama first."
                        .to_owned(),
                    vec![("Set up Ollama", AiMsg::PrepareLocal)],
                )
            }
            LocalSetup::Idle | LocalSetup::Review(_) => return empty_view(),
            LocalSetup::Checking => (
                "Checking local resources…".into(),
                vec![("Cancel setup", AiMsg::CancelLocal)],
            ),
            LocalSetup::Running(stage) => {
                (stage.label(), vec![("Cancel setup", AiMsg::CancelLocal)])
            }
            LocalSetup::Cancelling => ("Stopping setup…".into(), vec![]),
            LocalSetup::Saving => ("Saving assistant settings…".into(), vec![]),
            LocalSetup::Ready(model) => (
                format!("Ollama verified · {model} loaded on this PC."),
                vec![
                    ("Undo selection", AiMsg::UndoLocal),
                    ("Done", AiMsg::CancelLocal),
                ],
            ),
            LocalSetup::Notice(text) => (
                text.clone(),
                vec![
                    ("Review setup", AiMsg::PrepareLocal),
                    ("Dismiss", AiMsg::CancelLocal),
                ],
            ),
        };
        let controls = buttons
            .into_iter()
            .map(|(caption, action)| {
                Button::new()
                    .tone(p, Tone::Secondary)
                    .content(caption)
                    .automation_name(caption)
                    .on_click(vc.message(Message::Ai(action)))
                    .into()
            })
            .collect::<Vec<View>>();
        Border::new()
            .margin(Thickness::new(0.0, 0.0, 0.0, 10.0))
            .content(
                Grid::new()
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(10.0)
                    .children((
                        TextBlock::new()
                            .text(label)
                            .text_wrapping(TextWrapping::Wrap)
                            .foreground(p.secondary)
                            .font_size(CAPTION)
                            .vertical_alignment(VerticalAlignment::Center),
                        StackPanel::new()
                            .grid_column(1)
                            .spacing(6.0)
                            .orientation(Orientation::Horizontal)
                            .children(controls),
                    )),
            )
            .into()
    }

    pub(crate) fn local_setup_dialog(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let LocalSetup::Review(plan) = &self.local_setup else {
            return empty_view();
        };
        let p = env.palette;
        let buttons = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .horizontal_alignment(HorizontalAlignment::Right)
            .spacing(8.0)
            .children((
                popup_button(p, false)
                    .automation_name("Decline Ollama setup")
                    .content("Cancel")
                    .on_click(vc.message(Message::Ai(AiMsg::DeclineLocal))),
                popup_button(p, true)
                    .automation_name("Confirm Ollama setup")
                    .content("Set up and use Ollama")
                    .on_click(vc.message(Message::Ai(AiMsg::ConfirmLocal))),
            ));
        dialog_host(
            ContentDialog::new()
                .title("Set up a local model?")
                .is_open(true)
                .on_closed(vc.callback(|_| Message::Ai(AiMsg::DeclineLocal)))
                .content(
                    StackPanel::new().width(436.0).spacing(16.0).children((
                        ScrollViewer::new()
                            .max_height((env.window_size.height - 218.0).clamp(160.0, 500.0))
                            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                            .content(
                                TextBlock::new()
                                    .font_size(BODY)
                                    .text_wrapping(TextWrapping::Wrap)
                                    .text(plan.description()),
                            ),
                        buttons,
                    )),
                ),
        )
    }
}
