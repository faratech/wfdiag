//! An immutable preview between worker completion and *every* delivery path.
//! A cancelled preview cannot reopen itself when a late render completes.
#![deny(unsafe_code)]

use super::{msg::ExportMsg, state::ExportState};
use crate::app::{WfdiagShell, message::Message, screen::ShellEnv, state::PendingExportAction};
use crate::widgets::{
    buttons::popup_button,
    chrome::{dialog_host, empty_view, filter_field, flow_rows, segment_button, segmented},
    typography::{BODY, CAPTION, MONOSPACE_FONT},
};
use wfdiag_native_export::sharing::forum::{FREQUENCY, ForumDraft, ForumEdit, ONSET};
use wfdiag_native_export::{
    ExportPayload, ExportRequestKind,
    sharing::{Destination, PreviewPosition, Privacy, Section, Selection, ShareRequest},
};
use windows_reactor::*;

pub(crate) struct Review {
    action: PendingExportAction,
    forum: Option<ForumDraft>,
    editing: bool,
    selection: Selection,
    payload: Option<ExportPayload>,
    pub(super) position: PreviewPosition,
}
impl Review {
    fn reply(&self) -> bool {
        self.forum.as_ref().is_some_and(ForumDraft::is_reply)
    }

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
        let forum = matches!(&action, PendingExportAction::ShareToWindowsForum).then(|| {
            ForumDraft::with_link(
                self.diagnostics.guidance.current.as_deref(),
                self.diagnostics.guidance.linked_case(),
            )
        });
        self.export.review = Some(Review {
            action,
            forum,
            editing: false,
            selection: Selection::default(),
            payload: None,
            position: PreviewPosition::default(),
        });
        self.refresh_preview();
    }

    /// A shortcut to the latest results. The editor still exposes
    /// every retained recheck, and a fresh preview always precedes copying.
    pub(super) fn preview_latest_update(&mut self) {
        if self.export.pending.is_some() {
            return;
        }
        let Some(draft) = self
            .export
            .review
            .as_mut()
            .filter(|r| !r.editing && r.payload.is_some())
            .and_then(|r| r.forum.as_mut())
        else {
            return;
        };
        if draft.is_reply() || !draft.has_checkpoints() {
            return;
        }
        draft.edit(ForumEdit::ReplySince(1));
        self.refresh_preview();
    }

    pub(super) fn edit_forum(&mut self) {
        if self.export.pending.is_none()
            && let Some(review) = self.export.review.as_mut().filter(|r| r.forum.is_some())
        {
            review.editing = true;
            review.payload = None;
        }
    }

    pub(super) fn update_forum(&mut self, change: ForumEdit) {
        if let Some(draft) = self
            .export
            .review
            .as_mut()
            .filter(|r| r.editing)
            .and_then(|r| r.forum.as_mut())
        {
            draft.edit(change);
        }
    }

    pub(super) fn preview_forum(&mut self) {
        if self.export.pending.is_none()
            && let Some(review) = self.export.review.as_mut().filter(|r| r.editing)
        {
            review.editing = false;
            self.refresh_preview();
        }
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
        let draft = review.forum.clone();
        let Some(metadata) = self.export_metadata() else {
            return;
        };
        let mut request = ShareRequest::new(target, selection, metadata);
        if let Some(forum) = draft {
            request.set_forum_draft(forum);
        }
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

    pub(super) fn confirm_preview(
        &mut self,
        replacements: Option<wfdiag_native_export::path_policy::ExportReplacements>,
        context: &ComponentContext<Self>,
    ) {
        if self.export.pending.is_some() {
            return;
        }
        if self
            .export
            .review
            .as_ref()
            .is_some_and(|r| r.editing || r.payload.is_none())
        {
            return;
        }
        let Some(review) = self.export.review.take() else {
            return;
        };
        if !self.check_export_readiness() {
            return;
        }
        let action = if review.reply() {
            PendingExportAction::CopyDiagnosticReport
        } else {
            review.action
        };
        if let Some(payload) = review.payload {
            self.deliver_export_payload(action, payload, replacements, context);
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
        let replacements = match &review.action {
            PendingExportAction::SaveToFile { path } => path.replacements(),
            PendingExportAction::SupportPackage { paths } => paths.replacements(),
            _ => None,
        };
        let confirm = if replacements.is_some() && matches!(target, Destination::File(_)) {
            "Replace this file"
        } else if replacements.is_some() {
            "Replace listed files and save"
        } else if review.reply() {
            "Copy forum update"
        } else {
            target.confirm_label()
        };
        let message = |m| Message::Export(m);
        let mut rows = vec![];
        if let Some(existing) = replacements {
            let paths = existing
                .paths()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            let warning = if matches!(target, Destination::File(_)) {
                "Saving will replace this file."
            } else {
                "Saving will replace the listed files."
            };
            rows.push(
                TextBlock::new()
                    .text(format!(
                        "{warning} Cancel to choose a different name.\n{paths}"
                    ))
                    .foreground(p.warn)
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
        }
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
            let sections = if review.reply() {
                Privacy::Public.sections()
            } else {
                selection.privacy.sections()
            };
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
            let selected = sections
                .iter()
                .filter(|&&s| selection.includes(s))
                .map(|s| s.label())
                .collect::<Vec<_>>()
                .join(", ");
            rows.push(
                Expander::new()
                    .automation_name("Included sections")
                    .header(crate::widgets::cards::caption(
                        p,
                        format!("Included · {selected}"),
                    ))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .content(flow_rows(
                        checks,
                        (env.readout_width() - 58.).clamp(170., 386.),
                        6.0,
                        HorizontalAlignment::Left,
                    ))
                    .into(),
            );
        }
        if review.editing
            && let Some(draft) = &review.forum
        {
            rows = editor(env, vc, draft, selection);
        } else if let Some(payload) = &review.payload {
            if let Some(draft) = &review.forum {
                if draft.has_checkpoints() && !review.reply() {
                    rows.push(
                        popup_button(p, false)
                            .automation_name("Preview forum update")
                            .content("Preview forum update")
                            .on_click(vc.message(message(ExportMsg::PreviewLatestUpdate)))
                            .into(),
                    );
                }
                if draft.has_checkpoints() {
                    rows.push(TextBlock::new().font_size(CAPTION)
                        .text(if review.reply() { "Reply preview · copy and paste into your thread. Only the selected public sections are included." } else { "Preview your latest results, including the step you tried. Use Edit forum post to choose a different starting point." })
                        .text_wrapping(TextWrapping::Wrap).into());
                }
                rows.push(
                    popup_button(p, false)
                        .automation_name("Edit forum post")
                        .content("Edit forum post")
                        .on_click(vc.message(message(ExportMsg::EditForum)))
                        .into(),
                );
            }
            let position = review.position;
            let page = position.show(payload);
            rows.push(
                crate::widgets::cards::caption(
                    p,
                    format!(
                        "{} · Document {} of {} · {} B of UTF-8 text",
                        selection.privacy.label(),
                        position.document + 1,
                        page.documents,
                        page.bytes
                    ),
                )
                .is_text_selection_enabled(true)
                .into(),
            );
            rows.push(crate::widgets::cards::bar(
                p,
                100. * (position.page + 1) as f64 / page.pages as f64,
                p.series,
            ));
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
                if review.editing {
                    popup_button(p, true)
                        .automation_name("Update preview")
                        .content("Update preview")
                        .on_click(vc.message(message(ExportMsg::PreviewForum)))
                } else {
                    popup_button(p, true)
                        .is_enabled(review.payload.is_some() && self.pending.is_none())
                        .automation_name(confirm)
                        .content(confirm)
                        .on_click(vc.message(message(ExportMsg::Confirm(replacements.cloned()))))
                },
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
                .title(if review.editing {
                    "Edit forum post"
                } else {
                    "Review report"
                })
                .is_open(true)
                .on_closed(vc.callback(|_| Message::Export(ExportMsg::Dismiss)))
                .content(content),
        )
    }
}

fn editor(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    draft: &ForumDraft,
    selection: &Selection,
) -> Vec<View> {
    let p = env.palette;
    let change = |edit| Message::Export(ExportMsg::ForumField(edit));
    let label = |s: &str| {
        TextBlock::new()
            .text(s)
            .font_size(BODY)
            .foreground(p.secondary)
            .text_wrapping(TextWrapping::Wrap)
    };
    let mut rows: Vec<View> = Vec::new();
    let choices = draft.reply_choices();
    if choices.len() > 1 {
        rows.push(label("Post or reply to an existing thread").into());
        rows.push(
            ComboBox::new()
                .items_source(choices)
                .selected_index(Some(draft.reply_selection()))
                .automation_name("Post or reply to an existing thread")
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .on_selection_changed(vc.callback(move |i: Option<usize>| {
                    change(ForumEdit::ReplySince(i.unwrap_or(usize::MAX)))
                }))
                .into(),
        );
    }
    if draft.is_reply() {
        rows.push(label("Only selected steps, results, coverage limits and feedback in this range will be copied. Review before pasting into your thread.").into());
    } else if selection.includes(Section::Symptom) {
        rows.push(label("Forum title · up to 120 characters").into());
        let title = vc.callback(move |s: String| change(ForumEdit::Title(s)));
        rows.push(
            filter_field(p, "Forum title")
                .text(draft.title.clone())
                .on_text_changed(move |s: std::rc::Rc<str>| title.call(s.to_string()))
                .into(),
        );
        rows.push(label("Your title will be shared. Leave out names, addresses, keys and paths. Review the exact text before copying.").into());
        for (name, choices, index, edit) in [
            (
                "When did this start?",
                ONSET.as_slice(),
                draft.onset,
                ForumEdit::Onset as fn(usize) -> ForumEdit,
            ),
            (
                "How often does it happen?",
                FREQUENCY.as_slice(),
                draft.frequency,
                ForumEdit::Frequency,
            ),
        ] {
            rows.push(label(name).into());
            rows.push(
                ComboBox::new()
                    .items_source(choices.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                    .selected_index(Some(index))
                    .automation_name(name)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .on_selection_changed(
                        vc.callback(move |i: Option<usize>| change(edit(i.unwrap_or(index)))),
                    )
                    .into(),
            );
        }
    } else {
        rows.push(label("Include Symptom in the report to add a title and timing.").into());
    }
    if selection.includes(Section::Attempts) && draft.steps.len() > draft.first_step() {
        rows.push(label("Steps to include").into());
        for (i, step) in draft.steps.iter().enumerate().skip(draft.first_step()) {
            rows.push(
                CheckBox::new()
                    .content(label(&step.label))
                    .automation_name(format!("Include step {} · {}", i + 1, step.label))
                    .is_checked(step.selected)
                    .on_click(vc.message(change(ForumEdit::ToggleAttempt(i))))
                    .into(),
            );
        }
    }
    if selection.includes(Section::Findings) {
        rows.push(
            CheckBox::new()
                .content("Include verified changes")
                .automation_name("Include verified changes")
                .is_checked(draft.include_changes)
                .on_click(vc.message(change(ForumEdit::ToggleChanges)))
                .into(),
        );
    }
    rows
}

/// The same choices in the compact menu and the dedicated destination.
pub(crate) const REPORT_OPTIONS: [(&str, &str, &str); 5] = [
    (
        "export",
        "Save report…",
        "Choose a file format and location",
    ),
    (
        "copy-diagnostic-report",
        "Copy report…",
        "Prepare a summary for the clipboard",
    ),
    (
        "share",
        "Share to WindowsForum…",
        "Review the text for a forum post",
    ),
    (
        "email",
        "Email report…",
        "Prepare a draft in your email app",
    ),
    (
        "support-package",
        "Save support package…",
        "Review files for technical support",
    ),
];

/// The destination supplies the appropriate review. No delivery happens
/// when the user opens this menu or selects an output.
pub(crate) fn share_button(
    p: crate::widgets::palette_colors::Palette,
    vc: &mut ViewContext<WfdiagShell>,
) -> View {
    use crate::widgets::buttons::{Tone, Toned};
    let sender = vc.sender();
    Button::new()
        .tone(p, Tone::Secondary)
        .automation_name("Share or save")
        .content("Share or save  ▾")
        .menu(Menu::new(
            REPORT_OPTIONS.map(|(tag, label, _)| MenuItem::item(tag, label)),
            move |key: Key| {
                if let Some(tag) = key.as_str() {
                    let _ = sender.send(Message::Shell(crate::app::shell_msg::ShellMsg::Navigate(
                        Some(tag.to_string()),
                    )));
                }
            },
        ))
}
