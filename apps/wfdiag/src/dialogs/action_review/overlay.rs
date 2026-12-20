//! The remediation review and repair-confirmation overlays.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::message::Message;
use crate::app::screen::ShellEnv;
use crate::dialogs::action_review::state::{ActionReviewDialog, ActionReviewMsg};
use crate::dialogs::action_review::view::action_review_presentation;
use crate::widgets::buttons::popup_button;
use windows_reactor::*;

impl ActionReviewDialog {
    /// Returns `(review, repair_confirmation)` for the overlay host.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn overlay(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> (View, View) {
        let action_review_dialog = if let Some(proposal) = self.review.as_ref() {
            let presentation = action_review_presentation(proposal, env.is_admin);
            let mut review_children: Vec<View> = vec![
                TextBlock::new()
                    .text("This is the only confirmation. Nothing has changed yet.")
                    .font_size(crate::widgets::typography::BODY)
                    .foreground(env.palette.secondary)
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            ];
            for (action, line) in proposal.actions.iter().zip(&presentation.plan.lines) {
                let mut action_rows: Vec<View> = vec![
                    TextBlock::new()
                        .text(line.label.clone())
                        .font_size(crate::widgets::typography::SECTION)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_wrapping(TextWrapping::Wrap)
                        .into(),
                ];
                if let Some(warning) = line.warning {
                    action_rows.push(
                        TextBlock::new()
                            .text(warning)
                            .font_size(crate::widgets::typography::CAPTION)
                            .foreground(env.palette.warn)
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                    );
                }
                if action.remediation.tier == wfdiag_native_remediation::RemediationTier::Repair {
                    // What to do before a repair is never folded away.
                    action_rows.push(
                        TextBlock::new()
                            .text(wfdiag_native_issues::guidance::risk(&action.remediation.id))
                            .font_size(crate::widgets::typography::CAPTION)
                            .foreground(env.palette.secondary)
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                    );
                }
                action_rows.extend(crate::widgets::receipt::preview(env, action));
                // The exact command steps stay one click away.
                let mut exact: Vec<View> = vec![
                    TextBlock::new()
                        .text(action.remediation.description.clone())
                        .font_size(crate::widgets::typography::CAPTION)
                        .foreground(env.palette.secondary)
                        .text_wrapping(TextWrapping::Wrap)
                        .is_text_selection_enabled(true)
                        .into(),
                    TextBlock::new()
                        .text(wfdiag_native_issues::guidance::risk(&action.remediation.id))
                        .font_size(crate::widgets::typography::CAPTION)
                        .foreground(env.palette.muted)
                        .text_wrapping(TextWrapping::Wrap)
                        .into(),
                ];
                if !action.steps.is_empty()
                    && action.steps.as_slice()
                        != std::slice::from_ref(&action.remediation.description)
                {
                    let steps_text = action
                        .steps
                        .iter()
                        .map(|step| format!("• {step}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    exact.push(
                        TextBlock::new()
                            .text(steps_text)
                            .font_family(crate::widgets::typography::MONOSPACE_FONT)
                            .font_size(crate::widgets::typography::CAPTION)
                            .is_text_selection_enabled(true)
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                    );
                }
                action_rows.push(
                    Expander::new()
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .horizontal_content_alignment(HorizontalAlignment::Stretch)
                        .automation_name(format!("Exact steps for {}", line.label))
                        .header("Exact steps")
                        .content(StackPanel::new().spacing(4.0).children(exact))
                        .into(),
                );
                review_children.push(
                    Border::new()
                        .background(env.palette.card_strong)
                        .border_brush(env.palette.border)
                        .border_thickness(1.0)
                        .corner_radius(crate::widgets::typography::CARD_RADIUS)
                        .padding(Thickness::new(14.0, 12.0, 14.0, 12.0))
                        .content(StackPanel::new().spacing(4.0).children(action_rows))
                        .into(),
                );
            }
            if presentation.admin_blocked {
                review_children.push(crate::widgets::feedback::callout(
                    env.palette,
                    crate::widgets::feedback::Severity::Warning,
                    "Administrator rights required",
                    "WFDiag reopens with administrator rights, then you can run this fix.",
                ));
            }
            if presentation.schedules_restart {
                review_children.push(crate::widgets::feedback::callout(
                    env.palette,
                    crate::widgets::feedback::Severity::Warning,
                    "Windows restarts in 60 seconds",
                    "Save your work first.",
                ));
            }
            review_children.push(
                TextBlock::new()
                    .text(presentation.plan.facts.join(" · "))
                    .font_size(crate::widgets::typography::CAPTION)
                    .foreground(env.palette.muted)
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
            // Validation builds record a simulated repair instead of running it.
            #[cfg(feature = "validation")]
            let primary_label = if env.simulated_storage
                && presentation.plan.confirm_repair
                && !presentation.admin_blocked
            {
                "Record simulated action".to_string()
            } else {
                presentation.primary_label.clone()
            };
            #[cfg(not(feature = "validation"))]
            let primary_label = presentation.primary_label.clone();
            let proposal_id = proposal.proposal_id.clone();
            let on_closed = vc.callback(move |result| {
                Message::ActionReview(ActionReviewMsg::ReviewClosed {
                    proposal_id: proposal_id.clone(),
                    result,
                })
            });
            // The answer buttons live in the content, not in the dialog's
            // own button row: ContentDialog paints its default button with
            // the *system* accent colour. Esc still closes the dialog, which
            // the close handler treats as Cancel.
            let confirm = vc.message(Message::ActionReview(ActionReviewMsg::ReviewClosed {
                proposal_id: proposal.proposal_id.clone(),
                result: ContentDialogResult::Primary,
            }));
            let cancel = vc.message(Message::ActionReview(ActionReviewMsg::ReviewClosed {
                proposal_id: proposal.proposal_id.clone(),
                result: ContentDialogResult::Secondary,
            }));
            review_children.push(
                Grid::new()
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
                    .children((StackPanel::new()
                        .grid_column(1)
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .children((
                            popup_button(env.palette, false)
                                .on_click(cancel)
                                .automation_name("Cancel")
                                .content("Cancel"),
                            popup_button(env.palette, true)
                                .on_click(confirm)
                                .automation_name(primary_label.clone())
                                .content(primary_label),
                        )),))
                    .into(),
            );
            crate::widgets::chrome::dialog_host(
                ContentDialog::new()
                    .title(presentation.title)
                    .is_open(true)
                    .on_closed(on_closed)
                    .content(
                        Border::new()
                            .width(438.0)
                            .content(action_dialog_body(env.window_size.height, review_children)),
                    ),
            )
        } else {
            crate::widgets::chrome::empty_view()
        };

        let repair_dialog = if let Some(proposal) = self.repair_confirm.as_ref() {
            // This second, explicit gate is reached only after the broker has
            // revalidated the immutable preview and identified a Repair tier.
            let presentation = action_review_presentation(proposal, env.is_admin);
            let mut repair_children: Vec<View> = vec![
                TextBlock::new()
                    .text("Confirm these repair steps")
                    .font_size(crate::widgets::typography::BODY)
                    .font_weight(FontWeight::MEDIUM)
                    .into(),
            ];
            let mut steps_text = String::new();
            for action in &proposal.actions {
                repair_children.extend(crate::widgets::receipt::preview(env, action));
                for step in &action.steps {
                    if !steps_text.is_empty() {
                        steps_text.push('\n');
                    }
                    steps_text.push_str("• ");
                    steps_text.push_str(step);
                }
            }
            if !steps_text.is_empty() {
                repair_children.push(
                    Border::new()
                        .background(env.palette.card_strong)
                        .border_brush(env.palette.border)
                        .border_thickness(1.0)
                        .corner_radius(crate::widgets::typography::CARD_RADIUS)
                        .padding(Thickness::new(14.0, 12.0, 14.0, 12.0))
                        .content(
                            TextBlock::new()
                                .text(steps_text)
                                .font_family(crate::widgets::typography::MONOSPACE_FONT)
                                .font_size(crate::widgets::typography::CAPTION)
                                .is_text_selection_enabled(true)
                                .text_wrapping(TextWrapping::Wrap),
                        )
                        .into(),
                );
            }
            if presentation.schedules_restart {
                repair_children.push(
                    crate::widgets::feedback::callout(env.palette, crate::widgets::feedback::Severity::Warning, "Restart scheduled", "Save your work first. Windows will restart 60 seconds after approval; run shutdown /a to cancel."),
                );
            } else if presentation.requires_restart {
                repair_children.push(crate::widgets::feedback::callout(
                    env.palette,
                    crate::widgets::feedback::Severity::Info,
                    "Restart required",
                    "A restart is required for this change to take effect.",
                ));
            }
            let proposal_id = proposal.proposal_id.clone();
            let on_closed = vc.callback(move |result| {
                Message::ActionReview(ActionReviewMsg::RepairClosed {
                    proposal_id: proposal_id.clone(),
                    result,
                })
            });
            let confirm_label = if presentation.schedules_restart {
                "Schedule restart"
            } else {
                "Run repair once"
            };
            #[cfg(feature = "validation")]
            let confirm_label = if env.simulated_storage {
                "Record simulated action"
            } else {
                confirm_label
            };
            let confirm = vc.message(Message::ActionReview(ActionReviewMsg::RepairClosed {
                proposal_id: proposal.proposal_id.clone(),
                result: ContentDialogResult::Primary,
            }));
            let cancel = vc.message(Message::ActionReview(ActionReviewMsg::RepairClosed {
                proposal_id: proposal.proposal_id.clone(),
                result: ContentDialogResult::Secondary,
            }));
            repair_children.push(
                Grid::new()
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
                    .children((StackPanel::new()
                        .grid_column(1)
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .children((
                            popup_button(env.palette, false)
                                .on_click(cancel)
                                .automation_name("Cancel")
                                .content("Cancel"),
                            popup_button(env.palette, true)
                                .on_click(confirm)
                                .automation_name(confirm_label)
                                .content(confirm_label),
                        )),))
                    .into(),
            );
            crate::widgets::chrome::dialog_host(
                ContentDialog::new()
                    .title(presentation.title)
                    .is_open(true)
                    .on_closed(on_closed)
                    .content(
                        Border::new()
                            .width(420.0)
                            .content(action_dialog_body(env.window_size.height, repair_children)),
                    ),
            )
        } else {
            crate::widgets::chrome::empty_view()
        };

        (action_review_dialog, repair_dialog)
    }
}

/// The dialog body: the cards and callouts scroll in their own viewer while
/// the answer buttons (the last child) stay pinned under it. ContentDialog
/// scrolls its whole content, so without this a batch review at a small
/// window height pushed Run / Cancel below the fold.
fn action_dialog_body(client_height: f64, mut children: Vec<View>) -> View {
    let buttons = children
        .pop()
        .unwrap_or_else(crate::widgets::chrome::empty_view);
    // Title, dialog padding and the button row take about 220 px.
    let list_height = (client_height - 220.0).clamp(160.0, 560.0);
    StackPanel::new()
        .spacing(10.0)
        .children((
            ScrollViewer::new()
                .max_height(list_height)
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(StackPanel::new().spacing(10.0).children(children)),
            buttons,
        ))
        .into()
}
