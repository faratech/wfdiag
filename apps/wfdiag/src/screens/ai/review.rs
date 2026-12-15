//! Review before provider submission. Escape and implicit close always decline.
#![deny(unsafe_code)]

use super::state::{AiMsg, AiScreen};
use crate::app::{WfdiagShell, message::Message, policy::provider_display_name, screen::ShellEnv};
use crate::widgets::{
    buttons::popup_button,
    chrome::{dialog_host, empty_view},
    typography::{BODY, SECTION},
};
use wfdiag_native_ai_provider::AIProvider;
use windows_reactor::*;

impl AiScreen {
    pub(crate) fn request_review_dialog(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let Some(review) = self.review.as_ref() else {
            return empty_view();
        };
        let p = env.palette;
        let ready = review.provider != AIProvider::None;
        let provider = if ready {
            let name = provider_display_name(review.provider);
            review.model.as_ref().map_or_else(
                || format!("{name} · model name unavailable"),
                |model| format!("{name} · {model}"),
            )
        } else {
            "Local preview only".to_owned()
        };
        let mut rows: Vec<View> = vec![
            TextBlock::new()
                .text(provider)
                .font_size(SECTION)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(p.accent)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
            TextBlock::new()
                .text(review.destination)
                .text_wrapping(TextWrapping::Wrap)
                .font_size(BODY)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(p.text)
                .into(),
            TextBlock::new()
                .text(&review.disclosure)
                .text_wrapping(TextWrapping::Wrap)
                .font_size(BODY)
                .foreground(p.secondary)
                .into(),
        ];
        if let Some(prompt) = &review.prompt {
            rows.push(
                Border::new()
                    .padding(Thickness::uniform(10.0))
                    .background(p.card_strong)
                    .content(
                        TextBlock::new()
                            .text(prompt)
                            .text_wrapping(TextWrapping::Wrap)
                            .font_size(BODY)
                            .is_text_selection_enabled(true),
                    )
                    .into(),
            );
        }
        let cancel = vc.message(Message::Ai(AiMsg::ReviewRequest(false)));
        let confirm = if ready {
            AiMsg::ReviewRequest(true)
        } else {
            AiMsg::OpenAssistantSetup
        };
        let buttons = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .horizontal_alignment(HorizontalAlignment::Right)
            .spacing(8.0)
            .children((
                popup_button(p, false)
                    .automation_name("Cancel AI request")
                    .content("Cancel")
                    .on_click(cancel),
                popup_button(p, true)
                    .automation_name(if ready {
                        "Send reviewed request"
                    } else {
                        "Open AI setup"
                    })
                    .content(if ready { "Send once" } else { "Set up AI" })
                    .on_click(vc.message(Message::Ai(confirm))),
            ));
        dialog_host(
            ContentDialog::new()
                .title(review.purpose)
                .is_open(true)
                .on_closed(vc.callback(|_| Message::Ai(AiMsg::ReviewRequest(false))))
                .content(
                    StackPanel::new().width(438.0).spacing(16.0).children((
                        ScrollViewer::new()
                            .max_height((env.window_size.height - 220.0).clamp(152.0, 540.0))
                            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                            .content(StackPanel::new().spacing(10.0).children(rows)),
                        buttons,
                    )),
                ),
        )
    }
}
