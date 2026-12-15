//! An immutable preview between worker completion and *every* delivery path.
//! A cancelled preview cannot reopen itself when a late render completes.
#![deny(unsafe_code)]

use super::{msg::ExportMsg, state::ExportState};
use crate::app::{WfdiagShell, message::Message, screen::ShellEnv, state::PendingExportAction};
use crate::widgets::{
    buttons::popup_button,
    chrome::{dialog_host, empty_view, flow_rows, segment_button, segmented},
    typography::{BODY, CAPTION, MONOSPACE_FONT},
};
use wfdiag_native_export::{
    ExportPayload, ExportRequestKind,
    sharing::{Destination, PreviewPosition, Privacy, Section, Selection, ShareRequest},
};
use windows_reactor::*;

pub(crate) struct Review {
    action: PendingExportAction,
    selection: Selection,
    payload: Option<ExportPayload>,
    pub(super) position: PreviewPosition,
}
impl Review {
    fn target(&self) -> Destination {
        match &self.action {
            PendingExportAction::ShareToWindowsForum => Destination::Forum,
            PendingExportAction::CopyDiagnosticReport => Destination::Clipboard,
            PendingExportAction::EmailReport => Destination::Email,
            PendingExportAction::SaveToFile { path } => Destination::File(path.format()),
            PendingExportAction::SupportPackage { .. } => Destination::Package,
        }
    }
}

impl WfdiagShell {
    pub(super) fn review_export(&mut self, action: PendingExportAction) {
        self.export.review = Some(Review {
            action,
            selection: Selection::default(),
            payload: None,
            position: PreviewPosition::default(),
        });
        self.refresh_preview();
    }

    pub(super) fn set_profile(&mut self, profile: Privacy) {
        if self.export.pending.is_some() {
            return;
        }
        let Some(review) = self.export.review.as_mut() else {
            return;
        };
        if profile == review.selection.privacy
            || (profile == Privacy::Private && !review.target().allows_private())
        {
            return;
        }
        review.selection.privacy = profile;
        self.refresh_preview();
    }

    pub(super) fn toggle_section(&mut self, section: Section) {
        if self.export.pending.is_some() {
            return;
        }
        let Some(review) = self.export.review.as_mut() else {
            return;
        };
        review.selection.toggle(section);
        self.refresh_preview();
    }

    fn refresh_preview(&mut self) {
        let Some(review) = self.export.review.as_mut() else {
            return;
        };
        // Withhold the previous bytes and disable acceptance even if a
        // replacement fails to start.
        review.payload = None;
        review.position = PreviewPosition::default();
        let action = review.action.clone();
        let selection = review.selection.clone();
        let target = review.target();
        let Some(metadata) = self.export_metadata() else {
            return;
        };
        let request = ShareRequest::new(target, selection, metadata);
        if self.begin_export(action, ExportRequestKind::Review(Box::new(request))) {
            self.shell.status = "Preparing preview…".to_string();
        }
    }

    pub(crate) fn receive_preview(&mut self, payload: ExportPayload) {
        let Some(action) = self.export.pending.take() else {
            return;
        };
        if let Some(review) = self.export.review.as_mut().filter(|r| r.action == action) {
            review.payload = Some(payload);
            self.shell.status = "Review the report before continuing".into();
        }
    }

    pub(crate) fn dismiss_preview(&mut self) {
        // The outstanding worker response will still release pending. A new
        // export cannot start until it arrives.
        if self.export.review.take().is_some() {
            self.shell.status = "Report review cancelled".into();
        }
    }

    pub(super) fn confirm_preview(&mut self, context: &ComponentContext<Self>) {
        if self.export.pending.is_some() {
            return;
        }
        let Some(review) = self.export.review.take() else {
            return;
        };
        if !self.check_export_readiness() {
            return;
        }
        if let Some(payload) = review.payload {
            self.deliver_export_payload(review.action, payload, context);
        }
    }
}

impl ExportState {
    pub(crate) fn preview(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let Some(review) = self.review.as_ref() else {
            return empty_view();
        };
        let p = env.palette;
        let target = review.target();
        let selection = &review.selection;
        let message = |m| Message::Export(m);
        let mut rows = vec![];
        let profiles = [Privacy::Public, Privacy::Support, Privacy::Private]
            .into_iter()
            .filter(|profile| *profile != Privacy::Private || target.allows_private())
            .map(|profile| {
                segment_button(
                    p,
                    profile.label(),
                    profile == selection.privacy,
                    vc.message(message(ExportMsg::Profile(profile))),
                )
            })
            .collect();
        rows.push(segmented(p, profiles));
        rows.push(
            TextBlock::new()
                .text(selection.privacy.disclosure())
                .font_size(BODY)
                .foreground(if selection.privacy == Privacy::Private {
                    p.warn
                } else {
                    p.secondary
                })
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
        if selection.privacy != Privacy::Private {
            let sections = selection.privacy.sections();
            let checks = sections
                .iter()
                .map(|&s| {
                    let checked = selection.includes(s);
                    let enabled = self.pending.is_none()
                        && (!checked
                            || sections
                                .iter()
                                .any(|&other| other != s && selection.includes(other)));
                    let view = CheckBox::new()
                        .automation_name(format!("Include {}", s.label()))
                        .content(s.label())
                        .is_enabled(enabled)
                        .is_checked(checked)
                        .on_click(vc.message(message(ExportMsg::Toggle(s))));
                    (
                        view.into(),
                        if s == Section::Attempts || s == Section::Codes {
                            168.0
                        } else {
                            122.0
                        },
                    )
                })
                .collect();
            rows.push(flow_rows(checks, 438.0, 6.0, HorizontalAlignment::Left));
        }
        if let Some(payload) = &review.payload {
            let position = review.position;
            let page = position.show(payload);
            let mut nav = vec![
                TextBlock::new()
                    .font_size(CAPTION)
                    .text(format!(
                        "{} · {}/{}",
                        page.label,
                        position.page + 1,
                        page.pages
                    ))
                    .vertical_alignment(VerticalAlignment::Center)
                    .into(),
            ];
            let mut show = |label: &'static str, next: PreviewPosition| {
                nav.push(
                    popup_button(p, false)
                        .on_click(vc.message(message(ExportMsg::Preview(next))))
                        .automation_name(label)
                        .content(label)
                        .into(),
                )
            };
            if page.documents > 1 {
                show(
                    "Next document",
                    PreviewPosition {
                        document: (position.document + 1) % page.documents,
                        page: 0,
                    },
                );
            }
            if position.page > 0 {
                show(
                    "Previous",
                    PreviewPosition {
                        page: position.page - 1,
                        ..position
                    },
                );
            }
            if position.page + 1 < page.pages {
                show(
                    "Next",
                    PreviewPosition {
                        page: position.page + 1,
                        ..position
                    },
                );
            }
            rows.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children(nav)
                    .into(),
            );
            rows.push(
                Border::new()
                    .background(p.card_strong)
                    .padding(Thickness::uniform(10.0))
                    .content(
                        TextBlock::new()
                            .font_family(MONOSPACE_FONT)
                            .text(page.text)
                            .is_text_selection_enabled(true)
                            .text_wrapping(TextWrapping::Wrap)
                            .font_size(CAPTION),
                    )
                    .into(),
            );
        } else {
            rows.push(
                TextBlock::new()
                    .text(self.error.as_deref().unwrap_or("Preparing preview…"))
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
        }
        let buttons = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .horizontal_alignment(HorizontalAlignment::Right)
            .spacing(8.0)
            .children((
                popup_button(p, false)
                    .automation_name("Cancel report")
                    .content("Cancel")
                    .on_click(vc.message(message(ExportMsg::Dismiss))),
                popup_button(p, true)
                    .is_enabled(review.payload.is_some() && self.pending.is_none())
                    .automation_name(target.confirm_label())
                    .content(target.confirm_label())
                    .on_click(vc.message(message(ExportMsg::Confirm))),
            ));
        let content = StackPanel::new().width(446.0).spacing(10.0).children((
            ScrollViewer::new()
                .max_height((env.window_size.height - 220.0).clamp(160.0, 560.0))
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(StackPanel::new().spacing(10.0).children(rows)),
            buttons,
        ));
        dialog_host(
            ContentDialog::new()
                .title("Review report")
                .is_open(true)
                .on_closed(vc.callback(|_| Message::Export(ExportMsg::Dismiss)))
                .content(content),
        )
    }
}
