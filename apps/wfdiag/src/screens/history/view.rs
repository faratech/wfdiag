//! The History page: scan list, comparison, and per-task diffs.
//!
//! Graphite layout: a compact toolbar header, then a full-bleed split — the
//! session table on the left and the comparison pane on the right behind a
//! hairline (stacked at narrow widths). Colour marks only what changed: rows
//! carry no status dots, collected counts are plain figures, and an error
//! count turns red only when it is non-zero.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::message::{HistoryChangeKind, Message};
use crate::app::policy::{
    history_change_rows, history_display_label, history_scan_matches_filter, history_trend_badge,
};
use crate::app::screen::ShellEnv;
use crate::app::state::{HistoryTaskDiffProjection, HistoryTrendBadge, Page};
use crate::fixtures::visual::VisualState;
use crate::screens::diagnostics::view::format_diagnostic_duration;
use crate::screens::history::state::{HistoryMsg, HistoryScreen};
use crate::widgets::badges::tag;
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::chrome::{
    empty_view, fa_icon_label, filter_field, page_header_with, section_label,
};
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::palette_colors::Palette;
use crate::widgets::table::{number_cell, table_cell, table_header, table_header_strip};
use crate::widgets::typography::{
    BADGE_RADIUS, BODY, CAPTION, CARD_RADIUS, DISPLAY, LABEL, MONOSPACE_FONT, PAGE_GUTTER,
    ROW_RADIUS, SECTION,
};
use wfdiag_native_history::OutputSide;
use wfdiag_native_history::{ComparisonSummary, ScanSummary, TaskChangeSummary, TaskTrend};
use wfdiag_native_projection::json_diff::HistoryDifference;
use windows_reactor::*;

/// Width of the comparison pane beside the session table.
const COMPARISON_PANE_WIDTH: f64 = 420.0;
/// The session table's fixed columns (when, checks, not checked, time)
/// plus its two 10 px side margins, as `history_columns(false)` lays them out.
const HISTORY_FIXED_COLUMNS_WIDTH: f64 = 200.0 + 80.0 + 110.0 + 64.0 + 20.0;
/// The least the label column may keep beside the comparison pane.
const MIN_LABEL_COLUMN_WIDTH: f64 = 120.0;
/// Session-table row height.
const ROW_HEIGHT: f64 = 34.0;
/// Stat-box figure size.
const STAT_VALUE: f64 = 18.0;
/// Padding the page host puts under the page; the split bleeds through it.
const PAGE_BOTTOM_PADDING: f64 = 18.0;
/// Space the page header leaves under its hairline; the split sits flush.
const HEADER_GAP: f64 = 16.0;

impl HistoryScreen {
    fn delete_controls(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> Option<View> {
        let id = self.selected_id.as_ref()?;
        let scan = self.summaries.iter().find(|r| &r.id == id)?;
        let p = env.palette;
        let button = |label: &'static str, tone, msg| {
            Button::new()
                .tone(p, tone)
                .automation_name(label)
                .is_enabled(!env.deterministic_visual && !self.deleting && !self.ack_busy)
                .content(label)
                .on_click(vc.message(Message::History(msg)))
        };
        if let Some(review) = self.delete_review.as_ref().filter(|r| r.id() == id) {
            let baseline = if self
                .known_good
                .as_ref()
                .is_some_and(|(selected, _)| selected == id)
            {
                " It also stops being your normal for comparisons."
            } else {
                ""
            };
            let prompt = format!(
                "Delete the saved session from {} ({} checks)?{baseline} Other sessions, exported files and the action audit log are kept. Current diagnostic results stay visible in this window.",
                review.caption(),
                scan.task_count
            );
            Some(
                StackPanel::new()
                    .spacing(6.0)
                    .children((
                        TextBlock::new()
                            .text(&prompt)
                            .text_wrapping(TextWrapping::Wrap)
                            .foreground(p.warn),
                        button(
                            "Cancel deletion",
                            Tone::Secondary,
                            HistoryMsg::ReviewDelete(None),
                        ),
                        button(
                            "Confirm deleting this session",
                            Tone::Danger,
                            HistoryMsg::ConfirmDelete(review.clone()),
                        ),
                    ))
                    .into(),
            )
        } else {
            Some(
                button(
                    "Delete this session",
                    Tone::Danger,
                    HistoryMsg::ReviewDelete(Some(id.clone())),
                )
                .into(),
            )
        }
    }

    /// "What changed since the previous scan" (or "my normal"): new
    /// problems, problems that got worse and fixed ones, in plain words.
    fn what_changed(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        selected: &str,
    ) -> Option<View> {
        use wfdiag_app::domain::history_changes::{ChangeKind, find_case, history_changes};
        let p = env.palette;
        let saved_at = self.summaries.iter().find(|s| s.id == selected)?.timestamp;
        let current = find_case(env.guidance, selected, saved_at)?;
        // "Since my normal" only reads forwards: my normal must be older.
        let normal = env
            .guidance
            .known_good
            .as_deref()
            .filter(|case| case.session_id != selected && case.at < current.at);
        // The scan saved just before this one that the app still keeps.
        let older = self
            .summaries
            .iter()
            .skip_while(|s| s.id != selected)
            .skip(1)
            .find_map(|s| find_case(env.guidance, &s.id, s.timestamp));
        let (against, label) = match (self.compare_with_normal, normal, older) {
            (true, Some(case), _) | (false, Some(case), None) => (case, "my normal"),
            (_, _, Some(case)) => (case, "the scan"),
            _ => return None,
        };
        // Name the scan compared with: the nearest one the app still keeps
        // can be several saved scans back.
        let label = format!("{label} of {}", against.at.format("%Y-%m-%d %H:%M"));
        let changes = history_changes(against, current);
        let mut rows: Vec<View> = vec![
            TextBlock::new()
                .text(format!("What changed since {label}"))
                .font_size(crate::widgets::typography::SECTION)
                .font_weight(FontWeight::SEMI_BOLD)
                .automation_heading_level(AutomationHeadingLevel::Level2)
                .into(),
        ];
        if normal.is_some() && older.is_some() {
            rows.push(crate::widgets::chrome::segmented(
                p,
                vec![
                    crate::widgets::chrome::segment_button(
                        p,
                        "Previous scan",
                        !self.compare_with_normal,
                        vc.message(Message::History(HistoryMsg::CompareWithNormal(false))),
                    ),
                    crate::widgets::chrome::segment_button(
                        p,
                        "My normal",
                        self.compare_with_normal,
                        vc.message(Message::History(HistoryMsg::CompareWithNormal(true))),
                    ),
                ],
            ));
        }
        for row in &changes.rows {
            let (ink, wash) = match row.kind {
                ChangeKind::New => (p.err, p.err_bg),
                ChangeKind::Worse => (p.warn, p.warn_bg),
                ChangeKind::Better => (p.accent, p.info_bg),
                ChangeKind::Fixed => (p.ok, p.ok_bg),
            };
            rows.push(
                Border::new()
                    .background(wash)
                    .corner_radius(crate::widgets::typography::CARD_RADIUS)
                    .padding(Thickness::new(12., 10., 12., 10.))
                    .content(
                        Grid::new()
                            .columns([GridLength::Pixel(96.), GridLength::Star(1.)])
                            .children((
                                TextBlock::new()
                                    .text(row.kind.label())
                                    .font_size(crate::widgets::typography::CAPTION)
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .foreground(ink),
                                TextBlock::new()
                                    .grid_column(1)
                                    .text(row.title.clone())
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .text_wrapping(TextWrapping::Wrap),
                            )),
                    )
                    .into(),
            );
        }
        if !changes.summary.is_empty() {
            rows.push(crate::widgets::cards::caption(p, &changes.summary).into());
        }
        if let Some(note) = changes.rechecked {
            rows.push(crate::widgets::cards::caption(p, note).into());
        }
        Some(
            StackPanel::new()
                .spacing(8.)
                .margin(Thickness::new(0., 8., 0., 4.))
                .children(rows)
                .into(),
        )
    }

    fn saved_details(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> Option<View> {
        let id = self.selected_id.as_ref()?;
        let scan = self.summaries.iter().find(|s| s.id == *id)?;
        let p = env.palette;
        let timeline = self
            .saved_timeline
            .as_ref()
            .filter(|value| value.matches(&scan.id, scan.timestamp));
        let mut details = vec![
            crate::widgets::cards::title(p, history_display_label(scan)).into(),
            crate::widgets::cards::caption(
                p,
                format!("Saved {} · {}", history_timestamp(scan), scan.computer_name),
            )
            .into(),
            crate::widgets::cards::caption(
                p,
                format!(
                    "{} checks collected · {} gaps · {}",
                    scan.success_count,
                    scan.failure_count,
                    format_diagnostic_duration(scan.duration_ms)
                ),
            )
            .into(),
        ];
        if scan.task_count > 0 {
            details.push(crate::widgets::cards::bar(
                p,
                100. * scan.success_count as f64 / scan.task_count as f64,
                p.series,
            ));
        }
        if let Some(changes) = self.what_changed(env, vc, &scan.id) {
            details.push(changes);
        }
        details.push(
            Button::new()
                .tone(p, Tone::Secondary)
                .content(if timeline.is_some() {
                    "Close timeline"
                } else {
                    "Timeline"
                })
                .automation_name(if timeline.is_some() {
                    "Close timeline"
                } else {
                    "Open saved timeline"
                })
                .on_click(vc.message(Message::History(HistoryMsg::Timeline(timeline.is_none()))))
                .into(),
        );
        if let Some(value) = timeline {
            if value.unavailable {
                details.push(crate::widgets::cards::caption(p,"The selected scan could not be verified. Refresh History and select it again.").foreground(p.warn).into());
            } else if let Some(rows) = &value.rows {
                if rows.is_empty() {
                    details.push(
                        crate::widgets::cards::caption(
                            p,
                            "This scan has no saved timeline events.",
                        )
                        .into(),
                    );
                }
                for item in rows {
                    details.push(
                        Expander::new()
                            .header(crate::widgets::cards::caption(
                                p,
                                format!(
                                    "{} · {} · {}",
                                    if item.at.secs > 0 {
                                        item.at.format("%Y-%m-%d %H:%M UTC")
                                    } else {
                                        "Time unavailable".into()
                                    },
                                    item.source.label(),
                                    item.title
                                ),
                            ))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .horizontal_content_alignment(HorizontalAlignment::Stretch)
                            .content(
                                crate::widgets::cards::caption(p, &item.detail)
                                    .is_text_selection_enabled(true),
                            )
                            .into(),
                    );
                }
            } else {
                details
                    .push(crate::widgets::cards::caption(p, "Reading this saved timeline…").into());
            }
        }
        // Only a current, matching result can use the current-result export
        // routes. A historical selection must never export a different scan.
        if env.guidance.retained
            && env.scan.overview.is_some()
            && env
                .guidance
                .current
                .as_ref()
                .is_some_and(|case| case.session_id == scan.id && case.at == scan.timestamp)
            && env.scan.session_id == Some(scan.id.as_str())
        {
            details.push(crate::dialogs::export::review::share_button(p, vc));
        }
        let mut options = Vec::new();
        if let Some(controls) = self.reference_controls(env, vc) {
            if self.delete_review.is_some() || self.reference_error.is_some() || self.deleting {
                details.push(controls);
            } else {
                options.push(controls);
            }
        }
        options.push(history_tags_section(
            p,
            &self.tag_draft,
            self.ack_busy,
            vc.callback(|value| Message::History(HistoryMsg::TagDraftChanged(value))),
            vc.message(Message::History(HistoryMsg::SaveTags)),
        ));
        details.push(
            env.navigator
                .disclosure(
                    wfdiag_app::domain::navigation::Panel::Session,
                    "Session options",
                    vc,
                )
                .content(StackPanel::new().spacing(8.).children(options))
                .into(),
        );
        Some(StackPanel::new().spacing(7.).children(details).into())
    }

    fn reference_controls(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> Option<View> {
        if !env.settings.retain_history {
            return self.delete_controls(env, vc);
        }
        let p = env.palette;
        let mut items: Vec<View> = vec![];
        if env.guidance.retained
            && !env.scan.busy
            && self.selected_id.as_deref() == env.scan.session_id
            && env
                .guidance
                .current
                .as_ref()
                .is_some_and(|case| Some(case.session_id.as_str()) == env.scan.session_id)
            && !env.guidance.source_differences.is_empty()
        {
            let changes = env
                .guidance
                .source_differences
                .iter()
                .map(|row| crate::widgets::evidence::delta_view(p, row, vc))
                .collect::<Vec<_>>();
            items.push(
                Expander::new()
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .automation_name("Changes in the active session")
                    .header(crate::widgets::cards::title(
                        p,
                        format!("Active session · {} changed sources", changes.len()),
                    ))
                    .content(StackPanel::new().spacing(8.).children(changes))
                    .into(),
            );
        }
        if let Some(saved) = self
            .selected_id
            .as_ref()
            .and_then(|id| self.summaries.iter().find(|s| s.id == *id))
            && let Some(case) = env
                .guidance
                .current
                .iter()
                .filter(|_| env.guidance.retained)
                .chain(&env.guidance.recent)
                .find(|c| c.session_id == saved.id && c.at == saved.timestamp)
        {
            if let Some(i) = case.attempts.len().checked_sub(1)
                && let Some(summary) = crate::widgets::receipt::result(p, case, i, true)
            {
                items.push(crate::widgets::cards::title(p, "Last saved action").into());
                items.push(summary);
            }
            items.push(
                Button::new()
                    .tone(p, Tone::Secondary)
                    .automation_name("Resume selected session")
                    .content(if case.checklist.is_empty() {
                        "Resume and recheck"
                    } else {
                        "Review saved checklist"
                    })
                    .on_click(vc.message(Message::Diagnostics(
                        crate::screens::diagnostics::state::DiagnosticsMsg::Resume(
                            case.session_id.clone(),
                        ),
                    )))
                    .into(),
            );
        }
        if let Some(error) = &self.reference_error {
            items.push(
                TextBlock::new()
                    .text(error)
                    .text_wrapping(TextWrapping::Wrap)
                    .foreground(p.warn)
                    .into(),
            );
        }
        if let Some((_, caption)) = &self.known_good {
            items.push(
                TextBlock::new()
                    .text(format!("My normal · {caption}"))
                    .text_wrapping(TextWrapping::Wrap)
                    .foreground(p.secondary)
                    .into(),
            );
        }
        items.push(
            Button::new()
                .tone(p, Tone::Secondary)
                .content("All saved sessions and notes")
                .on_click(vc.message(Message::Diagnostics(
                    crate::screens::diagnostics::state::DiagnosticsMsg::Section(
                        crate::screens::diagnostics::state::GuideTab::Cases,
                    ),
                )))
                .into(),
        );
        let mut action = |label: &str, id| {
            items.push(
                Button::new()
                    .tone(p, Tone::Secondary)
                    .automation_name(label)
                    .is_enabled(!self.reference_pending)
                    .content(label.to_owned())
                    .on_click(vc.message(Message::History(HistoryMsg::SetKnownGood(id))))
                    .into(),
            );
        };
        if let Some(id) = &self.selected_id
            && self
                .known_good
                .as_ref()
                .is_none_or(|(marked, _)| marked != id)
        {
            action("Use as my normal", Some(id.clone()));
        }
        if self.known_good.is_some() || self.reference_error.is_some() {
            action("Stop using as my normal", None);
        }
        if items.is_empty() {
            return self.delete_controls(env, vc);
        }
        items.push(TextBlock::new().text("New PC health comparisons use the original readings while this scan is retained. Resuming a session uses that session instead.")
            .font_size(CAPTION).text_wrapping(TextWrapping::Wrap).foreground(p.secondary).into());
        if let Some(controls) = self.delete_controls(env, vc) {
            items.push(controls);
        }
        Some(StackPanel::new().spacing(8.0).children(items).into())
    }

    fn verification_controls(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> Option<View> {
        use wfdiag_app::domain::history::VerificationState;
        if env.deterministic_visual {
            return None;
        }
        let state = self.verification;
        let (label, action, enabled) = if state.active() {
            (
                "Cancel verification",
                HistoryMsg::CancelVerification,
                state == VerificationState::Reading,
            )
        } else {
            (
                "Verify saved scans",
                HistoryMsg::Verify,
                !self.loading && !self.ack_busy && !self.deleting && !self.label_editing,
            )
        };
        let status = TextBlock::new()
            .grid_column(0)
            .text(state.message())
            .font_size(CAPTION)
            .foreground(env.palette.secondary)
            .text_wrapping(TextWrapping::Wrap)
            .automation_live_setting(AutomationLiveSetting::Polite);
        let act = Button::new()
            .grid_column(1)
            .tone(env.palette, Tone::Secondary)
            .content(label)
            .automation_name(label)
            .automation_help_text(if state.active() {
                "Stop after the current file. Keep the previous list."
            } else {
                "Reread saved files using your Windows account. Scan files and notes stay unchanged."
            })
            .is_enabled(enabled)
            .on_click(vc.message(Message::History(action)));
        let verify: View = Grid::new()
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(12.0)
            .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
            .children((status, act))
            .into();
        if state.active() || self.unreadable > 0 {
            return Some(verify);
        }
        use crate::screens::diagnostics::state::{DiagnosticsMsg, GuideTab};
        let link = |tab| Message::Diagnostics(DiagnosticsMsg::Section(tab));
        Some(
            StackPanel::new()
                .spacing(8.)
                .children((
                    Button::new()
                        .tone(env.palette, Tone::Secondary)
                        .content("Reliability timeline")
                        .on_click(vc.message(link(GuideTab::Timeline))),
                    Button::new()
                        .tone(env.palette, Tone::Secondary)
                        .content("Sessions and notes")
                        .on_click(vc.message(link(GuideTab::Cases))),
                    verify,
                ))
                .into(),
        )
    }

    /// Paint the page from the screen's own state plus the chrome's env.
    pub(crate) fn view(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        history_page(
            env.palette,
            // The split fills the panel below the page header so the divider
            // between table and comparison runs to the bottom edge: window
            // height minus title bar (40), status bar (28), panel border (2)
            // and page header (53).
            (env.window_size.height - 123.0).max(0.0),
            // Stack the comparison under the table until the label column
            // would keep real room beside it.
            crate::app::policy::history_stacks_comparison(
                env.page_width,
                env.pane_expanded,
                COMPARISON_PANE_WIDTH,
                HISTORY_FIXED_COLUMNS_WIDTH,
                MIN_LABEL_COLUMN_WIDTH,
            ),
            env.deterministic_visual,
            env.visual_state == VisualState::HistoryEmpty,
            &self.summaries,
            self.unreadable,
            self.verification_controls(env, vc)
                .map(|view| (view, self.verification.active())),
            &self.filter,
            self.selected_id.as_deref(),
            self.label_draft.as_str(),
            self.label_editing,
            self.comparison.as_ref(),
            self.comparing,
            self.comparison_error.as_deref(),
            self.expanded_task_id.as_deref(),
            self.task_diff.as_ref(),
            self.task_diff_loading,
            self.task_diff_error.as_deref(),
            self.loading,
            self.error.as_deref(),
            [self.save_error.as_deref(), self.problem.as_deref()],
            self.ack_busy,
            vc.message(Message::History(HistoryMsg::Refresh)),
            vc.callback(|value| Message::History(HistoryMsg::FilterChanged(value))),
            vc.callback(|value| Message::History(HistoryMsg::Select(value))),
            vc.message(Message::History(HistoryMsg::BeginLabelEdit)),
            vc.message(Message::History(HistoryMsg::CancelLabelEdit)),
            vc.callback(|value| Message::History(HistoryMsg::LabelDraftChanged(value))),
            vc.message(Message::History(HistoryMsg::SaveLabel)),
            vc.callback(Message::History),
            vc.message(Message::History(HistoryMsg::ToggleClearConfirm(true))),
            vc.message(Message::History(HistoryMsg::ClearConfirmed)),
            vc.message(Message::History(HistoryMsg::ToggleClearConfirm(false))),
            self.clear_confirm,
            self.trends.as_deref(),
            self.trends_loading,
            self.trends_error.as_deref(),
            vc.message(Message::History(HistoryMsg::RequestTrends)),
            self.saved_details(env, vc),
            env.navigator.disclosure(
                wfdiag_app::domain::navigation::Panel::History,
                "History tools",
                vc,
            ),
            env.navigator.panel == Some(wfdiag_app::domain::navigation::Panel::Session),
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn history_page(
    palette: Palette,
    fill_height: f64,
    narrow: bool,
    deterministic_visual: bool,
    fixture_empty: bool,
    summaries: &[ScanSummary],
    unreadable: usize,
    verification: Option<(View, bool)>,
    filter: &str,
    selected_id: Option<&str>,
    selected_label: &str,
    label_editing: bool,
    comparison: Option<&ComparisonSummary>,
    comparison_loading: bool,
    comparison_error: Option<&str>,
    expanded_task_id: Option<&str>,
    task_diff: Option<&HistoryTaskDiffProjection>,
    task_diff_loading: bool,
    task_diff_error: Option<&str>,
    loading: bool,
    error: Option<&str>,
    problems: [Option<&str>; 2],
    ack_busy: bool,
    refresh: Callback<()>,
    filter_changed: Callback<String>,
    select_history: Callback<String>,
    begin_label_edit: Callback<()>,
    cancel_label_edit: Callback<()>,
    label_changed: Callback<String>,
    save_label: Callback<()>,
    detail_event: Callback<HistoryMsg>,
    clear_request: Callback<()>,
    clear_confirmed: Callback<()>,
    clear_cancelled: Callback<()>,
    clear_confirm_open: bool,
    trends: Option<&[TaskTrend]>,
    trends_loading: bool,
    trends_error: Option<&str>,
    load_trends: Callback<()>,
    reference_controls: Option<View>,
    tools: crate::app::navigation::Disclosure,
    open_session: bool,
) -> View {
    #[cfg(feature = "validation")]
    if deterministic_visual {
        return history_fixture_page(palette, fill_height, narrow, fixture_empty);
    }
    // A shipping build's knobs are compile-time `Live`/`None`/`false`, so the
    // fixture page could never be reached.
    #[cfg(not(feature = "validation"))]
    let _ = (deterministic_visual, fixture_empty, palette, narrow);
    history_live_page(
        palette,
        fill_height,
        narrow,
        summaries,
        unreadable,
        verification,
        filter,
        selected_id,
        selected_label,
        label_editing,
        comparison,
        comparison_loading,
        comparison_error,
        expanded_task_id,
        task_diff,
        task_diff_loading,
        task_diff_error,
        loading,
        error,
        problems,
        ack_busy,
        refresh,
        filter_changed,
        select_history,
        begin_label_edit,
        cancel_label_edit,
        label_changed,
        save_label,
        detail_event,
        clear_request,
        clear_confirmed,
        clear_cancelled,
        clear_confirm_open,
        trends,
        trends_loading,
        trends_error,
        load_trends,
        reference_controls,
        tools,
        open_session,
    )
}

/// The page toolbar's actions: the filter (wide only — narrow gives it its
/// own row), Refresh, and Clear history as a quiet destructive text button.
fn history_actions(
    palette: Palette,
    narrow: bool,
    filter: Option<TextBox>,
    refresh: Option<Callback<()>>,
    refresh_enabled: bool,
    clear_request: Option<Callback<()>>,
    clear_enabled: bool,
) -> View {
    let mut children: Vec<View> = Vec::new();
    if !narrow && let Some(filter) = filter {
        children.push(filter.width(260.0).into());
    }
    let mut refresh_button = Button::new()
        .tone(palette, Tone::Secondary)
        .is_enabled(refresh_enabled)
        .automation_name("Refresh")
        .content(fa_icon_label(FaIcon::Refresh, "Refresh"));
    if let Some(refresh) = refresh {
        refresh_button = refresh_button.on_click(refresh);
    }
    children.push(refresh_button.into());
    let show_clear = clear_request.is_some();
    let mut clear_button = Button::new()
        .tone(palette, Tone::Danger)
        .is_enabled(clear_enabled)
        .automation_name("Clear history")
        .content(
            TextBlock::new()
                .text("Clear history")
                .font_size(BODY)
                .font_weight(FontWeight::MEDIUM),
        );
    if let Some(clear_request) = clear_request {
        clear_button = clear_button.on_click(clear_request);
    }
    if show_clear {
        children.push(clear_button.into());
    }
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children(children)
        .into()
}

fn history_meta(palette: Palette, text: impl AsRef<str>) -> View {
    TextBlock::new()
        .text(text)
        .font_size(CAPTION)
        .foreground(palette.muted)
        .text_wrapping(TextWrapping::NoWrap)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .vertical_alignment(VerticalAlignment::Center)
        .into()
}

/// The full-bleed split under the header: sessions left, comparison right
/// behind a hairline; stacked (comparison below) at narrow widths.
fn history_split(
    palette: Palette,
    fill_height: f64,
    narrow: bool,
    flush_top: bool,
    sessions: View,
    pane: View,
) -> View {
    let margin = Thickness::new(
        -PAGE_GUTTER,
        if flush_top { -HEADER_GAP } else { 0.0 },
        -PAGE_GUTTER,
        -PAGE_BOTTOM_PADDING,
    );
    let top_rule = if flush_top { 0.0 } else { 1.0 };
    if narrow {
        StackPanel::new()
            .margin(margin)
            .children((
                Border::new()
                    .border_brush(palette.border)
                    .border_thickness(Thickness::new(0.0, top_rule, 0.0, 0.0))
                    .content(sessions),
                Border::new()
                    .border_brush(palette.border)
                    .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                    .content(pane),
            ))
            .into()
    } else {
        Border::new()
            .margin(margin)
            .border_brush(palette.border)
            .border_thickness(Thickness::new(0.0, top_rule, 0.0, 0.0))
            .content(
                Grid::new()
                    .min_height(fill_height)
                    .columns([
                        GridLength::Star(1.0),
                        GridLength::Pixel(COMPARISON_PANE_WIDTH),
                    ])
                    .children((
                        Border::new().content(sessions),
                        Border::new()
                            .grid_column(1)
                            .border_brush(palette.border)
                            .border_thickness(Thickness::new(1.0, 0.0, 0.0, 0.0))
                            .content(pane),
                    )),
            )
            .into()
    }
}

/// Wraps the comparison pane's sections with the pane padding.
fn history_pane(sections: Vec<View>) -> View {
    Border::new()
        .padding(Thickness::new(PAGE_GUTTER, 16.0, 16.0, 20.0))
        .content(StackPanel::new().spacing(16.0).children(sections))
        .into()
}

fn history_notice(palette: Palette, message: String) -> View {
    Border::new()
        .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
        .padding(Thickness::new(12.0, 9.0, 12.0, 9.0))
        .background(palette.err_bg)
        .corner_radius(CARD_RADIUS)
        .content(
            TextBlock::new()
                .text(message)
                .font_size(CAPTION)
                .foreground(palette.err)
                .text_wrapping(TextWrapping::Wrap),
        )
        .into()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn history_live_page(
    palette: Palette,
    fill_height: f64,
    narrow: bool,
    summaries: &[ScanSummary],
    unreadable: usize,
    verification: Option<(View, bool)>,
    filter: &str,
    selected_id: Option<&str>,
    selected_label: &str,
    label_editing: bool,
    comparison: Option<&ComparisonSummary>,
    comparison_loading: bool,
    comparison_error: Option<&str>,
    expanded_task_id: Option<&str>,
    task_diff: Option<&HistoryTaskDiffProjection>,
    task_diff_loading: bool,
    task_diff_error: Option<&str>,
    loading: bool,
    error: Option<&str>,
    problems: [Option<&str>; 2],
    ack_busy: bool,
    refresh: Callback<()>,
    filter_changed: Callback<String>,
    select_history: Callback<String>,
    begin_label_edit: Callback<()>,
    cancel_label_edit: Callback<()>,
    label_changed: Callback<String>,
    save_label: Callback<()>,
    detail_event: Callback<HistoryMsg>,
    clear_request: Callback<()>,
    clear_confirmed: Callback<()>,
    clear_cancelled: Callback<()>,
    clear_confirm_open: bool,
    trends: Option<&[TaskTrend]>,
    trends_loading: bool,
    trends_error: Option<&str>,
    load_trends: Callback<()>,
    reference_controls: Option<View>,
    tools: crate::app::navigation::Disclosure,
    open_session: bool,
) -> View {
    let needle = filter.trim().to_ascii_lowercase();
    let filtered = summaries
        .iter()
        .filter(|scan| history_scan_matches_filter(scan, &needle))
        .collect::<Vec<_>>();
    let latest_id = summaries.first().map(|scan| scan.id.as_str());

    let session_rows = filtered
        .iter()
        .map(|scan| {
            let scan_id = scan.id.clone();
            let select = select_history.clone();
            let selected = selected_id == Some(scan.id.as_str());
            KeyedView::new(
                scan.id.clone(),
                history_row_button(
                    palette,
                    selected,
                    format!(
                        "Compare scan {} from {}",
                        history_display_label(scan),
                        scan.timestamp.to_iso_string()
                    ),
                    Some(Callback::new(move |()| select.call(scan_id.clone()))),
                    history_row(
                        palette,
                        &history_timestamp(scan),
                        history_display_label(scan),
                        &scan.success_count.to_string(),
                        scan.failure_count,
                        &format_diagnostic_duration(scan.duration_ms),
                        selected,
                        latest_id == Some(scan.id.as_str()),
                        narrow,
                    ),
                ),
            )
        })
        .collect::<Vec<_>>();

    let counts = wfdiag_app::domain::history::HistoryCounts {
        available: summaries.len(),
        unreadable,
    };
    let list_body: View = if loading && summaries.is_empty() {
        history_list_message(palette, "Loading saved scans…")
    } else if let Some(error) = error
        && summaries.is_empty()
    {
        history_list_message(palette, &format!("Could not load saved scans: {error}"))
    } else if summaries.is_empty() && unreadable > 0 {
        history_list_message(palette, "Saved scans unavailable")
    } else if summaries.is_empty() {
        history_empty_state(palette)
    } else if session_rows.is_empty() {
        history_list_message(
            palette,
            &format!("No saved scans match “{}”.", filter.trim()),
        )
    } else {
        StackPanel::new().keyed_children(session_rows).into()
    };
    let sessions: View = StackPanel::new()
        .children((history_header(palette, narrow), list_body))
        .into();

    let selected_scan = selected_id.and_then(|id| summaries.iter().find(|scan| scan.id == id));
    let mut pane_sections = Vec::new();
    if let Some(controls) = reference_controls {
        pane_sections.push(controls);
    }
    let comparison_view = history_live_comparison(
        palette,
        selected_id,
        latest_id,
        selected_scan,
        selected_label,
        label_editing,
        ack_busy,
        comparison,
        comparison_loading,
        comparison_error,
        expanded_task_id,
        task_diff,
        task_diff_loading,
        task_diff_error,
        trends,
        begin_label_edit,
        cancel_label_edit,
        label_changed,
        save_label,
        detail_event,
    );
    if selected_scan.is_some() {
        pane_sections.push(comparison_view);
    }
    let trends_view = history_trends_section(
        palette,
        trends,
        trends_loading,
        trends_error,
        Some(load_trends),
    );
    let pane = history_pane(pane_sections);

    let count = if unreadable > 0 && needle.is_empty() {
        format!("{} available · {unreadable} unreadable", summaries.len())
    } else if needle.is_empty() {
        format!(
            "{} scan{} · select a saved session",
            summaries.len(),
            if summaries.len() == 1 { "" } else { "s" }
        )
    } else {
        format!("{} of {} scans", filtered.len(), summaries.len())
    };
    let count_label = if loading && !summaries.is_empty() {
        format!("{count} · refreshing…")
    } else {
        count
    };

    let filter_box = {
        let filter_changed = filter_changed.clone();
        filter_field(palette, "Filter by label, date, machine…")
            .text(filter)
            .on_text_changed(move |value: std::rc::Rc<str>| {
                filter_changed.call(value.to_string());
            })
    };
    let mut page_children: Vec<View> = vec![page_header_with(
        palette,
        Page::History,
        history_meta(palette, count_label),
        history_actions(
            palette,
            narrow,
            (!narrow).then(|| filter_box.clone()),
            Some(refresh),
            !loading,
            None,
            false,
        ),
    )];
    if let Some(warning) = counts.warning() {
        page_children.push(history_notice(palette, warning));
    }
    for problem in problems.into_iter().flatten() {
        page_children.push(history_notice(palette, problem.to_string()));
    }
    if open_session && selected_scan.is_none() {
        page_children.push(
            crate::widgets::cards::caption(
                palette,
                if summaries.is_empty() {
                    "Session options are available after a scan is saved."
                } else {
                    "Select a saved scan to see its session options."
                },
            )
            .into(),
        );
    }
    let mut flush_top = unreadable == 0;
    if let Some((verification, verifying)) = verification {
        let mut options = vec![trends_view];
        if verifying || unreadable > 0 || loading {
            page_children.push(verification);
        } else {
            options.insert(0, verification);
        }
        if counts.any() {
            options.push(
                Button::new()
                    .tone(palette, Tone::Danger)
                    .is_enabled(!loading && !ack_busy && !verifying)
                    .content("Clear all history…")
                    .automation_name("Clear history")
                    .on_click(clear_request)
                    .into(),
            );
        }
        page_children.push(
            Border::new()
                .margin(Thickness::new(0., 0., 0., 12.))
                .content(tools.content(StackPanel::new().spacing(8.).children(options)))
                .into(),
        );
        flush_top = false;
    }
    if narrow {
        // Narrow: the filter takes the full row (as the Store shell's
        // `flex-basis: 100%` toolbar does).
        page_children.push(
            Border::new()
                .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
                .content(filter_box)
                .into(),
        );
        flush_top = false;
    }
    if let Some(error) = error
        && !summaries.is_empty()
    {
        page_children.push(history_notice(
            palette,
            format!("History refresh failed · {error} · showing the last successful list"),
        ));
        flush_top = false;
    }
    if selected_scan.is_some() {
        if narrow {
            page_children.extend([pane, sessions]);
        } else {
            page_children.push(history_split(
                palette,
                fill_height,
                false,
                flush_top,
                sessions,
                pane,
            ));
        }
    } else {
        page_children.push(sessions);
    }

    let page = StackPanel::new().children(page_children);
    if clear_confirm_open {
        let confirm = clear_confirmed.clone();
        let cancel = clear_cancelled.clone();
        page.content_dialog(
            ContentDialog::new()
                .title("Clear scan history?")
                .is_open(true)
                .primary_button_text("Clear everything")
                .secondary_button_text("Cancel")
                // Enter and initial focus must not land on the destructive
                // action.
                .default_button(ContentDialogButton::Secondary)
                .on_closed(move |result| {
                    if result == ContentDialogResult::Primary {
                        confirm.call(());
                    } else {
                        cancel.call(());
                    }
                })
                .content(
                    Border::new().width(412.0).content(
                        TextBlock::new()
                            .text(counts.clear_warning())
                            .font_size(BODY)
                            .foreground(palette.secondary)
                            .text_wrapping(TextWrapping::Wrap),
                    ),
                ),
        )
    } else {
        page.into()
    }
}

/// One line, sortable, monospace-friendly: `2026-07-12 20:25:35 UTC`. (The
/// old two-line `MM/DD/YYYY` + time stamp wrapped every row.)
pub(crate) fn history_timestamp(scan: &ScanSummary) -> String {
    scan.timestamp.format("%Y-%m-%d %H:%M:%S UTC")
}

pub(crate) fn history_list_message(palette: Palette, message: &str) -> View {
    Border::new()
        .min_height(200.0)
        .padding(Thickness::xy(PAGE_GUTTER, 24.0))
        .content(
            TextBlock::new()
                .text(message)
                .font_size(BODY)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::Wrap)
                .text_alignment(TextAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        )
        .into()
}

/// No saved scans at all: a quiet centred empty state under the table header.
fn history_empty_state(palette: Palette) -> View {
    Border::new()
        .min_height(260.0)
        .padding(Thickness::xy(PAGE_GUTTER, 32.0))
        .content(
            StackPanel::new()
                .spacing(10.0)
                .max_width(380.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    Border::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .content(icons::path(FaIcon::History).width(24.0).height(24.0)),
                    TextBlock::new()
                        .text("No saved scans yet")
                        .font_size(DISPLAY)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    TextBlock::new()
                        .text("Run and save a scan to start tracking drift between sessions.")
                        .font_size(BODY)
                        .foreground(palette.muted)
                        .text_wrapping(TextWrapping::Wrap)
                        .text_alignment(TextAlignment::Center)
                        .horizontal_alignment(HorizontalAlignment::Center),
                )),
        )
        .into()
}

/// A full-width, flat, hairline-separated row button for the session table.
fn history_row_button(
    palette: Palette,
    selected: bool,
    automation_name: String,
    action: Option<Callback<()>>,
    content: View,
) -> View {
    let background = if selected {
        palette.selected
    } else {
        Color::transparent()
    };
    let mut button = Button::new()
        .height(ROW_HEIGHT)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .vertical_content_alignment(VerticalAlignment::Stretch)
        .padding(Thickness::uniform(0.0))
        .resource_overrides(
            ResourceOverrides::new()
                .set("ButtonBackground", background)
                .set(
                    "ButtonBackgroundPointerOver",
                    if selected {
                        palette.selected
                    } else {
                        palette.subtle_hover
                    },
                )
                .set("ButtonBackgroundPressed", palette.active)
                .set("ButtonForeground", palette.text)
                .set("ButtonForegroundPointerOver", palette.text)
                .set("ButtonForegroundPressed", palette.text)
                .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                .set("ButtonPadding", Thickness::uniform(0.0))
                .set("ControlCornerRadius", CornerRadius::uniform(0.0)),
        )
        .automation_name(automation_name)
        .content(content);
    if let Some(action) = action {
        button = button.on_click(action);
    }
    button.into()
}

/// Session-table columns: timestamp, label, collected, errors and — only in
/// the wide arrangement — duration. The narrow set mirrors the Store shell's
/// `@container block (max-width: 560px)` rule, which drops duration so the
/// label column keeps its room. The timestamp column is fixed wide enough
/// for the one-line monospace stamp so it never wraps.
pub(crate) fn history_columns(narrow: bool) -> Vec<GridLength> {
    if narrow {
        vec![
            GridLength::Pixel(200.0),
            GridLength::Star(1.0),
            GridLength::Pixel(80.0),
            GridLength::Pixel(110.0),
        ]
    } else {
        vec![
            GridLength::Pixel(200.0),
            GridLength::Star(1.0),
            // Wide enough for the "CHECKS" and "NOT CHECKED" header labels.
            GridLength::Pixel(80.0),
            GridLength::Pixel(110.0),
            GridLength::Pixel(64.0),
        ]
    }
}

pub(crate) fn history_header(palette: Palette, narrow: bool) -> View {
    let right = |label: &str, column: i32| {
        View::from(table_header(label, column).horizontal_alignment(HorizontalAlignment::Right))
    };
    table_header_strip(
        palette,
        Grid::new()
            .height(32.0)
            .margin(Thickness::xy(10.0, 0.0))
            .columns(history_columns(narrow))
            .children((
                table_header("When", 0).foreground(palette.muted),
                table_header("Name", 1).foreground(palette.muted),
                right("Checks", 2),
                right("Not checked", 3),
                if narrow {
                    empty_view()
                } else {
                    right("Time", 4)
                },
            )),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn history_row(
    palette: Palette,
    timestamp: &str,
    label: &str,
    collected: &str,
    failures: usize,
    time: &str,
    selected: bool,
    latest: bool,
    narrow: bool,
) -> View {
    let label_text = TextBlock::new()
        .text(label)
        .font_size(BODY)
        .text_wrapping(TextWrapping::NoWrap)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .vertical_alignment(VerticalAlignment::Center);
    let label_content: View = if latest {
        // A Grid so the label ellipsises and the tag keeps its place; a
        // horizontal StackPanel would let a long label push the tag out.
        Grid::new()
            .columns([GridLength::Auto, GridLength::Star(1.0)])
            .column_spacing(8.0)
            .vertical_alignment(VerticalAlignment::Center)
            .children((
                label_text,
                Border::new()
                    .grid_column(1)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .content(tag(palette, "Latest")),
            ))
            .into()
    } else {
        label_text.into()
    };

    Border::new()
        .height(ROW_HEIGHT)
        .padding(Thickness::xy(10.0, 0.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(
            Grid::new().columns(history_columns(narrow)).children((
                table_cell(timestamp, 0)
                    .font_family(MONOSPACE_FONT)
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .foreground(palette.text),
                Border::new()
                    .grid_column(1)
                    .margin(Thickness::xy(10.0, 0.0))
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(label_content),
                number_cell(collected, 2).foreground(palette.text),
                number_cell(failures.to_string(), 3).foreground(if failures == 0 {
                    palette.muted
                } else {
                    palette.err
                }),
                if narrow {
                    empty_view()
                } else {
                    number_cell(time, 4).foreground(palette.text).into()
                },
            )),
        )
        .into()
}

/// The comparison heading: title over the selected scan's stamp.
fn history_compare_heading(palette: Palette, stamp: Option<&str>) -> View {
    let caption: View = match stamp {
        Some(stamp) => StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(5.0)
            .children((
                TextBlock::new()
                    .text(stamp)
                    .font_family(MONOSPACE_FONT)
                    .font_size(CAPTION)
                    .foreground(palette.secondary),
                TextBlock::new()
                    .text("against the latest scan")
                    .font_size(CAPTION)
                    .foreground(palette.muted)
                    .text_trimming(TextTrimming::CharacterEllipsis),
            ))
            .into(),
        None => empty_view(),
    };
    StackPanel::new()
        .spacing(3.0)
        .children((
            TextBlock::new()
                .text("Compare with latest")
                .font_size(SECTION)
                .font_weight(FontWeight::SEMI_BOLD)
                .automation_heading_level(AutomationHeadingLevel::Level2),
            caption,
        ))
        .into()
}

/// One of the three comparison figures. Zero reads muted; only a non-zero
/// figure takes its colour.
fn history_stat(palette: Palette, label: &str, value: usize, column: i32, hot: Color) -> View {
    Border::new()
        .grid_column(column)
        .padding(Thickness::new(12.0, 9.0, 12.0, 10.0))
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .automation_name(format!("{label}: {value}"))
        .content(
            StackPanel::new().spacing(3.0).children((
                TextBlock::new()
                    .text(label)
                    .font_size(LABEL)
                    .foreground(palette.muted)
                    .text_wrapping(TextWrapping::NoWrap)
                    .text_trimming(TextTrimming::CharacterEllipsis),
                TextBlock::new()
                    .text(value.to_string())
                    .font_family(MONOSPACE_FONT)
                    .font_size(STAT_VALUE)
                    .font_weight(FontWeight::MEDIUM)
                    .foreground(if value == 0 { palette.muted } else { hot }),
            )),
        )
        .into()
}

fn history_stats(palette: Palette, output_changed: usize, new_errors: usize, newly: usize) -> View {
    Grid::new()
        .columns([
            GridLength::Star(1.0),
            GridLength::Star(1.0),
            GridLength::Star(1.0),
        ])
        .column_spacing(8.0)
        .children((
            history_stat(palette, "Output changed", output_changed, 0, palette.text),
            history_stat(palette, "New gaps", new_errors, 1, palette.err),
            history_stat(palette, "Newly collected", newly, 2, palette.ok),
        ))
        .into()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn history_live_comparison(
    palette: Palette,
    selected_id: Option<&str>,
    latest_id: Option<&str>,
    selected_scan: Option<&ScanSummary>,
    selected_label: &str,
    label_editing: bool,
    ack_busy: bool,
    comparison: Option<&ComparisonSummary>,
    comparison_loading: bool,
    error: Option<&str>,
    expanded_task_id: Option<&str>,
    task_diff: Option<&HistoryTaskDiffProjection>,
    task_diff_loading: bool,
    task_diff_error: Option<&str>,
    trends: Option<&[TaskTrend]>,
    begin_label_edit: Callback<()>,
    cancel_label_edit: Callback<()>,
    label_changed: Callback<String>,
    save_label: Callback<()>,
    detail_event: Callback<HistoryMsg>,
) -> View {
    let stamp = selected_scan.map(history_timestamp);
    let label_editor = history_label_editor(
        palette,
        selected_scan,
        selected_label,
        label_editing,
        ack_busy,
        begin_label_edit,
        cancel_label_edit,
        label_changed,
        save_label,
    );
    let body: View = if let Some(comparison) = comparison {
        let output_changed = comparison
            .status_unchanged
            .iter()
            .filter(|change| change.output_changed)
            .count();
        let rows = history_change_rows(comparison)
            .into_iter()
            .map(|(kind, change)| {
                let is_expanded = expanded_task_id == Some(change.task_id.as_str());
                KeyedView::new(
                    format!("{}-{}", kind.label(), change.task_id),
                    history_change_toggle(
                        palette,
                        kind,
                        change,
                        trends,
                        is_expanded,
                        is_expanded.then_some(task_diff).flatten(),
                        is_expanded && task_diff_loading,
                        is_expanded.then_some(task_diff_error).flatten(),
                        detail_event.clone(),
                    ),
                )
            })
            .collect::<Vec<_>>();
        let changes: View = if comparison.shared_count() == 0 {
            TextBlock::new()
                .text("Select a scan that includes some of the same checks to compare results.")
                .font_size(CAPTION)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::Wrap)
                .into()
        } else if comparison.total_changes == 0 {
            TextBlock::new()
                .text("No changes detected in the checks both scans ran.")
                .font_size(CAPTION)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::Wrap)
                .into()
        } else {
            StackPanel::new().spacing(2.0).keyed_children(rows).into()
        };
        StackPanel::new()
            .spacing(14.0)
            .children((
                TextBlock::new()
                    .text(comparison.coverage_text())
                    .font_size(CAPTION)
                    .foreground(palette.secondary)
                    .text_wrapping(TextWrapping::Wrap),
                history_stats(
                    palette,
                    output_changed,
                    comparison.new_failures.len(),
                    comparison.new_successes.len(),
                ),
                StackPanel::new().spacing(9.).children(
                    comparison
                        .readings
                        .iter()
                        .map(|d| crate::widgets::evidence::datum(palette, d))
                        .collect::<Vec<View>>(),
                ),
                changes,
            ))
            .automation_name(format!(
                "Comparing {} against the latest scan — {} changes.",
                comparison.previous_scan.timestamp.to_iso_string(),
                comparison.total_changes
            ))
            .into()
    } else {
        TextBlock::new()
            .text(history_comparison_placeholder(
                selected_id,
                latest_id,
                comparison_loading,
                error,
            ))
            .font_size(CAPTION)
            .foreground(
                if error.is_some() && comparison.is_none() && !comparison_loading {
                    palette.err
                } else {
                    palette.muted
                },
            )
            .text_wrapping(TextWrapping::Wrap)
            .into()
    };

    StackPanel::new()
        .spacing(14.0)
        .children((
            history_compare_heading(palette, stamp.as_deref()),
            label_editor,
            body,
        ))
        .into()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn history_label_editor(
    palette: Palette,
    selected_scan: Option<&ScanSummary>,
    label_draft: &str,
    editing: bool,
    busy: bool,
    begin_edit: Callback<()>,
    cancel_edit: Callback<()>,
    label_changed: Callback<String>,
    save_label: Callback<()>,
) -> View {
    let Some(scan) = selected_scan else {
        return empty_view();
    };
    let caption = || {
        TextBlock::new()
            .text("Label")
            .font_size(CAPTION)
            .foreground(palette.muted)
            .vertical_alignment(VerticalAlignment::Center)
    };
    if editing {
        Grid::new()
            .columns([
                GridLength::Auto,
                GridLength::Star(1.0),
                GridLength::Auto,
                GridLength::Auto,
            ])
            .column_spacing(8.0)
            .children((
                caption(),
                filter_field(palette, "Scan label")
                    .grid_column(1)
                    .text(label_draft)
                    .is_enabled(!busy)
                    .automation_name("Scan label")
                    .on_text_changed(move |value: std::rc::Rc<str>| {
                        label_changed.call(value.to_string());
                    }),
                Button::new()
                    .grid_column(2)
                    .tone(palette, Tone::Secondary)
                    .is_enabled(!busy)
                    .automation_name("Save scan label")
                    .on_click(save_label)
                    .content("Save"),
                Button::new()
                    .grid_column(3)
                    .tone(palette, Tone::Ghost)
                    .is_enabled(!busy)
                    .automation_name("Cancel scan label edit")
                    .on_click(cancel_edit)
                    .content("Cancel"),
            ))
            .into()
    } else {
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                caption(),
                TextBlock::new()
                    .text(history_display_label(scan))
                    .font_size(CAPTION)
                    .font_weight(FontWeight::MEDIUM)
                    .vertical_alignment(VerticalAlignment::Center),
                View::from(
                    Button::new()
                        .width(24.0)
                        .height(24.0)
                        .tone(palette, Tone::Icon)
                        .min_height(24.0)
                        .is_enabled(!busy)
                        .automation_name("Edit scan label")
                        .on_click(begin_edit)
                        .content(icons::path(FaIcon::Pen).width(12.0).height(12.0)),
                )
                .tooltip("Edit scan label"),
            ))
            .into()
    }
}

/// The trailing figure of a change row: a regression or recovery names
/// itself in its colour; a plain output change shows how many fields moved —
/// from the comparison summary, or from the loaded diff — and otherwise stays
/// a muted word. Six identical blue "changed" chips said nothing.
fn history_change_trailing(
    palette: Palette,
    kind: HistoryChangeKind,
    change: &TaskChangeSummary,
    detail: Option<&HistoryTaskDiffProjection>,
) -> (String, Color) {
    match kind {
        HistoryChangeKind::Regressed => ("not collected".to_string(), palette.err),
        HistoryChangeKind::Recovered => ("now collected".to_string(), palette.ok),
        HistoryChangeKind::Changed if !change.current_success => {
            ("still unverified".into(), palette.warn)
        }
        HistoryChangeKind::Changed => {
            let loaded = detail.and_then(|projection| projection.data.count);
            match loaded.or(change.changed_fields) {
                Some(count) if count > 0 => (
                    format!("{count} field{}", if count == 1 { "" } else { "s" }),
                    palette.muted,
                ),
                _ => ("changed".to_string(), palette.muted),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn history_change_toggle(
    palette: Palette,
    kind: HistoryChangeKind,
    change: &TaskChangeSummary,
    trends: Option<&[TaskTrend]>,
    expanded: bool,
    detail: Option<&HistoryTaskDiffProjection>,
    detail_loading: bool,
    detail_error: Option<&str>,
    detail_event: Callback<HistoryMsg>,
) -> View {
    let toggle = detail_event.clone();
    let trend_badge = history_trend_badge(trends, &change.task_id);
    let trend_announcement = trend_badge
        .as_ref()
        .map(|badge| format!(", {}", badge.description))
        .unwrap_or_default();
    let (trailing, trailing_color) = history_change_trailing(palette, kind, change, detail);
    let task_id = change.task_id.clone();
    let button = Button::new()
        .height(ROW_HEIGHT)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::xy(8.0, 0.0))
        .background(if expanded {
            palette.subtle_hover
        } else {
            Color::transparent()
        })
        .resource_overrides(
            ResourceOverrides::new()
                .set(
                    "ButtonBackground",
                    if expanded {
                        palette.subtle_hover
                    } else {
                        Color::transparent()
                    },
                )
                .set("ButtonBackgroundPointerOver", palette.subtle_hover)
                .set("ButtonBackgroundPressed", palette.active)
                .set("ButtonForeground", palette.text)
                .set("ButtonForegroundPointerOver", palette.text)
                .set("ButtonForegroundPressed", palette.text)
                .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                .set("ButtonPadding", Thickness::xy(8.0, 0.0))
                .set("ControlCornerRadius", CornerRadius::uniform(ROW_RADIUS)),
        )
        .automation_name(format!(
            "{} {} {} details{}",
            if expanded { "Collapse" } else { "Expand" },
            kind.label(),
            change.task_name,
            trend_announcement
        ))
        .on_click(move || {
            toggle.call(HistoryMsg::ToggleTaskDetail(task_id.clone()));
        })
        .content(history_change(
            palette,
            change.task_name.clone(),
            trend_badge.as_ref(),
            &trailing,
            trailing_color,
            expanded,
        ));
    let detail: View = if expanded {
        history_task_diff_panel(palette, detail, detail_loading, detail_error, &detail_event)
    } else {
        empty_view()
    };
    StackPanel::new().children((button, detail)).into()
}

/// A change row's content: chevron, task name, optional recurring-failure
/// tag, and the trailing figure.
pub(crate) fn history_change(
    palette: Palette,
    label: impl Into<String>,
    trend_badge: Option<&HistoryTrendBadge>,
    trailing: &str,
    trailing_color: Color,
    expanded: bool,
) -> View {
    let trend_badge = trend_badge.map_or_else(empty_view, |badge| {
        View::from(
            Border::new()
                .height(20.0)
                .padding(Thickness::xy(7.0, 0.0))
                .background(palette.warn_bg)
                .corner_radius(BADGE_RADIUS)
                .vertical_alignment(VerticalAlignment::Center)
                .automation_name(badge.description.clone())
                .content(
                    TextBlock::new()
                        .text(badge.label.clone())
                        .font_size(LABEL)
                        .font_weight(FontWeight::MEDIUM)
                        .foreground(palette.warn)
                        .vertical_alignment(VerticalAlignment::Center),
                ),
        )
        .tooltip(badge.description.clone())
    });
    Grid::new()
        .columns([
            GridLength::Pixel(13.0),
            GridLength::Star(1.0),
            GridLength::Auto,
            GridLength::Auto,
        ])
        .column_spacing(8.0)
        .children((
            icons::path(if expanded {
                FaIcon::ChevronDown
            } else {
                FaIcon::ChevronRight
            })
            .width(11.0)
            .height(11.0)
            .vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text(label.into())
                .grid_column(1)
                .font_size(BODY)
                .font_weight(if expanded {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_wrapping(TextWrapping::NoWrap)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .vertical_alignment(VerticalAlignment::Center),
            Border::new().grid_column(2).content(trend_badge),
            TextBlock::new()
                .text(trailing)
                .grid_column(3)
                .font_family(MONOSPACE_FONT)
                .font_size(LABEL)
                .foreground(trailing_color)
                .vertical_alignment(VerticalAlignment::Center),
        ))
        .into()
}

pub(crate) fn history_task_diff_panel(
    palette: Palette,
    detail: Option<&HistoryTaskDiffProjection>,
    loading: bool,
    error: Option<&str>,
    detail_event: &Callback<HistoryMsg>,
) -> View {
    let message = |text: String, color: Color| -> View {
        Border::new()
            .margin(Thickness::new(0.0, 4.0, 0.0, 8.0))
            .padding(Thickness::new(10.0, 8.0, 10.0, 8.0))
            .background(palette.card_strong)
            .border_brush(palette.border)
            .border_thickness(1.0)
            .corner_radius(CARD_RADIUS - 1.0)
            .content(
                TextBlock::new()
                    .text(text)
                    .font_size(CAPTION)
                    .foreground(color)
                    .text_wrapping(TextWrapping::Wrap),
            )
            .into()
    };
    if loading {
        return message("Loading task details…".to_string(), palette.muted);
    }
    if let Some(error) = error {
        return message(format!("Could not load task details: {error}"), palette.err);
    }
    let Some(projection) = detail else {
        return message(
            "Task details are unavailable. Collapse and expand the row to retry.".to_string(),
            palette.muted,
        );
    };
    let raw_outputs: View = StackPanel::new()
        .spacing(8.0)
        .children((
            history_task_output(palette, projection, OutputSide::Previous, detail_event),
            history_task_output(palette, projection, OutputSide::Current, detail_event),
        ))
        .into();
    let differences = &projection.data.rows;
    let body: View = if differences.is_empty() {
        raw_outputs
    } else {
        let hidden_count = projection
            .data
            .count
            .unwrap_or_default()
            .saturating_sub(differences.len());
        StackPanel::new()
            .spacing(10.0)
            .children((
                history_json_difference_rows(palette, differences, hidden_count),
                raw_outputs,
            ))
            .into()
    };
    Border::new()
        .margin(Thickness::new(0.0, 4.0, 0.0, 8.0))
        .content(body)
        .into()
}

/// One tinted `−` / `+` line of the diff block.
fn diff_line(palette: Palette, sign: &str, text: String, added: bool) -> View {
    let (foreground, background) = if added {
        (palette.ok, palette.ok_bg)
    } else {
        (palette.err, palette.err_bg)
    };
    Border::new()
        .padding(Thickness::xy(10.0, 2.0))
        .background(background)
        .content(
            Grid::new()
                .columns([GridLength::Pixel(12.0), GridLength::Star(1.0)])
                .column_spacing(6.0)
                .children((
                    TextBlock::new()
                        .text(sign)
                        .font_family(MONOSPACE_FONT)
                        .font_size(CAPTION)
                        .foreground(foreground),
                    TextBlock::new()
                        .text(text)
                        .grid_column(1)
                        .font_family(MONOSPACE_FONT)
                        .font_size(CAPTION)
                        .foreground(foreground)
                        .is_text_selection_enabled(true)
                        .text_wrapping(TextWrapping::Wrap),
                )),
        )
        .into()
}

pub(crate) fn history_json_difference_rows(
    palette: Palette,
    differences: &[HistoryDifference],
    hidden_count: usize,
) -> View {
    let rows = differences
        .iter()
        .enumerate()
        .map(|(index, difference)| {
            let formatted = &difference.label;
            let mut lines = Vec::new();
            if let Some(old) = &difference.previous {
                lines.push(diff_line(palette, "−", old.clone(), false));
            }
            if let Some(new) = &difference.current {
                lines.push(diff_line(palette, "+", new.clone(), true));
            }
            KeyedView::new(
                format!("json-difference-{index}"),
                StackPanel::new()
                    .children(lines)
                    .automation_name(format!("History JSON difference: {formatted}")),
            )
        })
        .collect::<Vec<_>>();
    let overflow: View = if hidden_count == 0 {
        empty_view()
    } else {
        let label = format!("…and {hidden_count} more changes");
        TextBlock::new()
            .text(label.clone())
            .margin(Thickness::new(10.0, 4.0, 10.0, 0.0))
            .font_family(MONOSPACE_FONT)
            .font_size(LABEL)
            .foreground(palette.muted)
            .automation_name(format!("History JSON differences: {label}"))
            .into()
    };
    Border::new()
        .padding(Thickness::xy(0.0, 6.0))
        .background(palette.card_strong)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS - 1.0)
        .content(StackPanel::new().children((
            StackPanel::new().spacing(1.0).keyed_children(rows),
            overflow,
        )))
        .into()
}

fn history_task_output(
    palette: Palette,
    projection: &HistoryTaskDiffProjection,
    side: OutputSide,
    detail_event: &Callback<HistoryMsg>,
) -> View {
    let (title, index) = match side {
        OutputSide::Previous => ("Previous", projection.previous_page),
        OutputSide::Current => ("Current", projection.current_page),
    };
    let page = projection.data.page(side, index);
    let output = if page.text.is_empty() {
        "(empty)"
    } else {
        page.text
    };
    let heading: View = if page.pages == 1 {
        section_label(palette, title).into()
    } else {
        let navigation = |name: &'static str, next: usize, enabled: bool| {
            let event = detail_event.clone();
            let task_id = projection.data.task_id.clone();
            Button::new()
                .content(name)
                .is_enabled(enabled)
                .automation_name(format!("{title} output · {name} page"))
                .on_click(move || {
                    event.call(HistoryMsg::OutputPage {
                        task_id: task_id.clone(),
                        side,
                        page: next,
                    })
                })
        };
        StackPanel::new()
            .spacing(4.0)
            .children((
                section_label(
                    palette,
                    format!("{title} · {} / {}", page.index + 1, page.pages),
                ),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(6.0)
                    .children((
                        navigation("Back", page.index.saturating_sub(1), page.index > 0),
                        navigation("Next", page.index + 1, page.index + 1 < page.pages),
                    )),
            ))
            .into()
    };
    StackPanel::new()
        .spacing(4.0)
        .children((
            heading,
            Border::new()
                .padding(Thickness::uniform(10.0))
                .background(palette.card_strong)
                .border_brush(palette.border)
                .border_thickness(1.0)
                .corner_radius(CARD_RADIUS - 1.0)
                .content(
                    ScrollViewer::new()
                        .max_height(160.0)
                        .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                        .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
                        .content(
                            TextBlock::new()
                                .text(output)
                                .font_family(MONOSPACE_FONT)
                                .font_size(CAPTION)
                                .is_text_selection_enabled(true)
                                .text_wrapping(TextWrapping::Wrap),
                        ),
                ),
        ))
        .into()
}

/// The selected scan's tags, under a hairline in the comparison pane.
fn history_tags_section(
    palette: Palette,
    selected_tags: &str,
    busy: bool,
    tag_changed: Callback<String>,
    save_tags: Callback<()>,
) -> View {
    Border::new()
        .padding(Thickness::new(0.0, 14.0, 0.0, 0.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
        .content(
            StackPanel::new().spacing(8.0).children((
                section_label(palette, "Tags"),
                Grid::new()
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(8.0)
                    .children((
                        filter_field(palette, "comma-separated tags")
                            .text(selected_tags)
                            .is_enabled(!busy)
                            .automation_name("Scan tags")
                            .on_text_changed(move |value: std::rc::Rc<str>| {
                                tag_changed.call(value.to_string());
                            }),
                        Button::new()
                            .grid_column(1)
                            .tone(palette, Tone::Secondary)
                            .is_enabled(!busy)
                            .automation_name("Save tags")
                            .on_click(save_tags)
                            .content("Save tags"),
                    )),
            )),
        )
        .into()
}

/// Recurring failures across recent scans, under a hairline.
fn history_trends_section(
    palette: Palette,
    trends: Option<&[TaskTrend]>,
    trends_loading: bool,
    trends_error: Option<&str>,
    load_trends: Option<Callback<()>>,
) -> View {
    let muted = |text: String| -> View {
        TextBlock::new()
            .text(text)
            .font_size(CAPTION)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::Wrap)
            .into()
    };
    let body: View = if let Some(error) = trends_error {
        muted(format!("Failure trends unavailable · {error}"))
    } else {
        match trends {
            None => muted(if trends_loading {
                "Loading failure trends across recent scans…".to_string()
            } else {
                "Load failure trends across recent scans.".to_string()
            }),
            Some(items) => {
                let mut sorted: Vec<&TaskTrend> = items.iter().collect();
                sorted.sort_by(|a, b| b.failed.cmp(&a.failed).then(a.task_id.cmp(&b.task_id)));
                let catalog = wfdiag_native_diagnostics::catalog::get_all_tasks();
                let rows: Vec<KeyedView> = sorted
                    .iter()
                    .take(8)
                    .filter(|trend| trend.failed > 0)
                    .enumerate()
                    .map(|(index, trend)| {
                        let task_label = catalog
                            .iter()
                            .find(|task| task.id == trend.task_id)
                            .map_or_else(|| trend.task_id.clone(), |task| task.name.clone());
                        KeyedView::new(
                            index,
                            StackPanel::new().spacing(3.).children((
                                Grid::new()
                                    .height(26.0)
                                    .columns([GridLength::Star(1.0), GridLength::Auto])
                                    .children((
                                        TextBlock::new()
                                            .text(task_label)
                                            .font_size(CAPTION)
                                            .text_trimming(TextTrimming::CharacterEllipsis)
                                            .vertical_alignment(VerticalAlignment::Center),
                                        TextBlock::new()
                                            .text(format!(
                                                "{} of {} scans",
                                                trend.failed, trend.scans_considered
                                            ))
                                            .grid_column(1)
                                            .font_family(MONOSPACE_FONT)
                                            .font_size(LABEL)
                                            .foreground(palette.err)
                                            .vertical_alignment(VerticalAlignment::Center),
                                    )),
                                crate::widgets::cards::bar(
                                    palette,
                                    trend.failed as f64 * 100.
                                        / (trend.scans_considered.max(1) as f64),
                                    palette.err,
                                ),
                            )),
                        )
                    })
                    .collect();
                if rows.is_empty() {
                    muted("No recurring failures in recent scans.".to_string())
                } else {
                    StackPanel::new().keyed_children(rows).into()
                }
            }
        }
    };
    let mut load_button = Button::new()
        .tone(palette, Tone::Ghost)
        .min_height(26.0)
        .height(26.0)
        .is_enabled(!trends_loading)
        .automation_name("Failure trends")
        .content(
            TextBlock::new()
                .text(if trends_loading {
                    "Loading…"
                } else if trends.is_some() {
                    "Refresh"
                } else {
                    "Load"
                })
                .font_size(CAPTION)
                .font_weight(FontWeight::MEDIUM),
        );
    if let Some(load_trends) = load_trends {
        load_button = load_button.on_click(load_trends);
    }
    Border::new()
        .padding(Thickness::new(0.0, 14.0, 0.0, 0.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
        .content(
            StackPanel::new().spacing(6.0).children((
                Grid::new()
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .children((
                        section_label(palette, "Failure trends")
                            .vertical_alignment(VerticalAlignment::Center),
                        Border::new().grid_column(1).content(load_button),
                    )),
                body,
            )),
        )
        .into()
}

pub(crate) fn history_comparison_placeholder(
    selected_id: Option<&str>,
    latest_id: Option<&str>,
    comparison_loading: bool,
    error: Option<&str>,
) -> String {
    let Some(selected_id) = selected_id else {
        return "Select a scan to compare it against the latest.".to_string();
    };
    if Some(selected_id) == latest_id {
        return "The latest scan is the comparison baseline. Select an earlier scan to compare."
            .to_string();
    }
    if comparison_loading {
        return "Loading comparison…".to_string();
    }
    if let Some(error) = error {
        return format!("Could not compare the selected scan: {error}");
    }
    "Comparison is unavailable. Select the scan again to retry.".to_string()
}

/// The deterministic capture page: the live layout fed with fixed data.
#[cfg(feature = "validation")]
pub(crate) fn history_fixture_page(
    palette: Palette,
    fill_height: f64,
    narrow: bool,
    empty: bool,
) -> View {
    let header = |meta: &str, has_scans: bool| {
        page_header_with(
            palette,
            Page::History,
            history_meta(palette, meta),
            history_actions(
                palette,
                narrow,
                Some(filter_field(palette, "Filter by label, date, machine…")),
                None,
                true,
                None,
                has_scans,
            ),
        )
    };
    let filter_row = || -> View {
        Border::new()
            .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
            .content(filter_field(palette, "Filter by label, date, machine…"))
            .into()
    };
    let trends = history_trends_section(palette, None, false, None, None);

    if empty {
        let sessions: View = StackPanel::new()
            .children((
                history_header(palette, narrow),
                history_empty_state(palette),
            ))
            .into();
        let pane = history_pane(vec![
            history_compare_heading(palette, None),
            TextBlock::new()
                .text("Select a scan to compare it against the latest.")
                .font_size(CAPTION)
                .foreground(palette.muted)
                .into(),
            trends,
        ]);
        let mut children = vec![header("0 scans", false)];
        if narrow {
            children.push(filter_row());
        }
        children.push(history_split(
            palette,
            fill_height,
            narrow,
            !narrow,
            sessions,
            pane,
        ));
        return StackPanel::new().children(children).into();
    }

    let session_rows = [
        ("2026-07-12 20:25:35 UTC", "1.9 s", false, true),
        ("2026-07-12 17:18:09 UTC", "2.0 s", true, false),
        ("2026-07-12 17:15:57 UTC", "1.9 s", false, false),
        ("2026-07-12 17:15:47 UTC", "2.0 s", false, false),
        ("2026-07-11 19:20:04 UTC", "1.8 s", false, false),
        ("2026-07-11 19:19:28 UTC", "1.8 s", false, false),
        ("2026-07-11 10:15:58 UTC", "1.8 s", false, false),
        ("2026-07-10 22:35:45 UTC", "1.8 s", false, false),
        ("2026-07-10 22:35:08 UTC", "1.8 s", false, false),
        ("2026-07-10 17:47:09 UTC", "1.7 s", false, false),
        ("2026-07-10 17:45:55 UTC", "1.9 s", false, false),
        ("2026-07-10 15:38:30 UTC", "1.9 s", false, false),
        ("2026-07-10 15:17:32 UTC", "1.8 s", false, false),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (timestamp, time, selected, latest))| {
        KeyedView::new(
            index.to_string(),
            history_row_button(
                palette,
                selected,
                format!("Compare scan Quick Scan from {timestamp}"),
                None,
                history_row(
                    palette,
                    timestamp,
                    "Quick Scan",
                    "17",
                    0,
                    time,
                    selected,
                    latest,
                    narrow,
                ),
            ),
        )
    })
    .collect::<Vec<_>>();
    let sessions: View = StackPanel::new()
        .children((
            history_header(palette, narrow),
            StackPanel::new().keyed_children(session_rows),
        ))
        .into();

    let changes = [
        "System Services",
        "Logical Disks",
        "Operating System",
        "Processor",
        "System Information",
        "Startup Commands",
    ]
    .into_iter()
    .map(|name| {
        Border::new()
            .height(ROW_HEIGHT)
            .padding(Thickness::xy(8.0, 0.0))
            .content(history_change(
                palette,
                name,
                None,
                "changed",
                palette.muted,
                false,
            ))
            .into()
    })
    .collect::<Vec<View>>();
    let pane = history_pane(vec![
        StackPanel::new()
            .spacing(14.0)
            .children((
                history_compare_heading(palette, Some("2026-07-12 17:18:09 UTC")),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        TextBlock::new()
                            .text("Label")
                            .font_size(CAPTION)
                            .foreground(palette.muted),
                        TextBlock::new()
                            .text("Quick Scan")
                            .font_size(CAPTION)
                            .font_weight(FontWeight::MEDIUM),
                        icons::path(FaIcon::Pen).width(12.0).height(12.0),
                    )),
                history_stats(palette, 6, 0, 0),
                StackPanel::new().spacing(2.0).children(changes),
            ))
            .into(),
        trends,
    ]);
    let mut children = vec![header(
        "27 scans · select one to compare with the latest",
        true,
    )];
    if narrow {
        children.push(filter_row());
    }
    children.push(history_split(
        palette,
        fill_height,
        narrow,
        !narrow,
        sessions,
        pane,
    ));
    StackPanel::new().children(children).into()
}

#[cfg(test)]
mod tests {
    use wfdiag_native_history::TaskDiffDetail;

    #[test]
    fn history_json_projection_uses_raw_fallback_and_caps_structured_rows() {
        let malformed = wfdiag_native_history::TaskDiffProjection::from(TaskDiffDetail {
            current_error: None,
            previous_error: None,
            task_id: "malformed".to_string(),
            previous_output: "not json".to_string(),
            current_output: "still not json".to_string(),
        });
        assert!(malformed.count.is_none());
        assert_eq!(malformed.rows.len(), 0);

        let identical = wfdiag_native_history::TaskDiffProjection::from(TaskDiffDetail {
            current_error: None,
            previous_error: None,
            task_id: "identical".to_string(),
            previous_output: r#"{"value":1}"#.to_string(),
            current_output: r#"{"value":1}"#.to_string(),
        });
        assert_eq!(identical.count, Some(0));
        assert_eq!(identical.rows.len(), 0);

        let previous = format!(
            "[{}]",
            std::iter::repeat_n("0", 13).collect::<Vec<_>>().join(",")
        );
        let current = format!(
            "[{}]",
            std::iter::repeat_n("1", 13).collect::<Vec<_>>().join(",")
        );
        let changed = wfdiag_native_history::TaskDiffProjection::from(TaskDiffDetail {
            current_error: None,
            previous_error: None,
            task_id: "changed".to_string(),
            previous_output: previous,
            current_output: current.clone(),
        });
        assert_eq!(changed.rows.len(), 12);
        assert_eq!(changed.count, Some(13));
        assert_eq!(changed.detail.current_output, current);
    }
}
