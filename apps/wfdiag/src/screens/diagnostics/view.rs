//! The Diagnostics page and its result surfaces.
//!
//! Graphite layout: a toolbar header (title, scan status, one line of
//! counts, the scan actions), then two full-bleed panes split by a hairline —
//! the grouped task list on the left and the selected result on the right.
//! The old stat block (COLLECTED / ERRORS / DURATION), the list's own
//! "17 of 17 diagnostics" line and the status bar all repeated the same
//! numbers; the header line is now the only place they appear.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::consts::BOT_AVATAR;
use crate::app::message::Message;
use crate::app::screen::ShellEnv;
use crate::app::shell_msg::ShellMsg;
use crate::app::state::{DiagnosticAnalysisDisplay, Page};
use crate::screens::ai::state::AiMsg;
use crate::screens::diagnostics::state::{DiagnosticsMsg, DiagnosticsScreen};
use crate::screens::issues::state::IssuesMsg;
use crate::widgets::badges::{dot_status_pill, status_dot, status_pill};
use crate::widgets::buttons::{Tone, Toned, accent_icon_label};
use crate::widgets::chrome::{
    empty_view, fa_icon_label, filter_field, page_header_with, section_label, segment_button,
    segmented,
};
use crate::widgets::icons::FaIcon;
use crate::widgets::markdown_render::{MarkdownStyle, render_markdown_lite};
use crate::widgets::palette_colors::Palette;
use crate::widgets::table::table_header_strip;
use crate::widgets::typography::{
    BODY, CAPTION, CARD_RADIUS, DISPLAY, KPI_VALUE, LABEL, MONOSPACE_FONT, PAGE_GUTTER, ROW_RADIUS,
    SECTION,
};
use std::collections::HashMap;
use wfdiag_native_ai_analysis::{GroundingTrace, GroundingTraceSource};
use wfdiag_native_diagnostics::DiagnosticTask;
use wfdiag_native_issues::CollectionStatus;
use wfdiag_native_issues::overview::ScanOverview;
use wfdiag_native_projection::markdown::safe_markdown_link_target;
use wfdiag_native_projection::task_output::{PropertyRow, property_rows};
use wfdiag_ui_core::{DiagnosticTaskResult, TaskProgressStatus};
use windows_reactor::*;

/// Width of the task list pane at full width.
pub(super) const TASK_PANE_WIDTH: f64 = 280.0;
/// Width of the property-name column in the structured output table.
const PROPERTY_COLUMN_WIDTH: f64 = 230.0;
/// The header's bottom margin, which the full-bleed body cancels.
const HEADER_GAP: f64 = 16.0;
/// The page host's bottom padding, which the full-bleed body cancels.
const PAGE_BOTTOM_PADDING: f64 = 18.0;

pub(crate) fn format_diagnostic_duration(duration_ms: u64) -> String {
    if duration_ms == 0 {
        "—".to_string()
    } else if duration_ms >= 1_000 {
        format!("{:.1} s", duration_ms as f64 / 1_000.0)
    } else {
        format!("{duration_ms} ms")
    }
}

pub(crate) fn diagnostic_matches_filter(
    result: &DiagnosticTaskResult,
    catalog: &[DiagnosticTask],
    filter: &str,
) -> bool {
    let filter = filter.trim().to_ascii_lowercase();
    if filter.is_empty() {
        return true;
    }
    let task = catalog.iter().find(|task| task.id == result.task_id);
    result.task_id.to_ascii_lowercase().contains(&filter)
        || task.is_some_and(|task| {
            task.name.to_ascii_lowercase().contains(&filter)
                || task.category.to_ascii_lowercase().contains(&filter)
                || task.description.to_ascii_lowercase().contains(&filter)
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticCategoryProgress {
    pub(crate) category: String,
    pub(crate) total: usize,
    pub(crate) completed: usize,
    pub(crate) running: usize,
    pub(crate) failed: usize,
    pub(crate) cancelled: usize,
}

impl DiagnosticCategoryProgress {
    pub(crate) fn terminal(&self) -> usize {
        self.completed + self.failed + self.cancelled
    }
}

pub(crate) fn diagnostic_category_progress(
    catalog: &[DiagnosticTask],
    expected_task_ids: &[String],
    task_statuses: &HashMap<String, TaskProgressStatus>,
) -> Vec<DiagnosticCategoryProgress> {
    if expected_task_ids.is_empty() {
        return Vec::new();
    }
    let task_to_category: HashMap<&str, &str> = catalog
        .iter()
        .map(|task| (task.id.as_str(), task.category.as_str()))
        .collect();

    let mut categories: Vec<DiagnosticCategoryProgress> = Vec::with_capacity(8);
    for task_id in expected_task_ids {
        let category = task_to_category
            .get(task_id.as_str())
            .copied()
            .unwrap_or("Other");
        let index = categories
            .iter()
            .position(|progress| progress.category == category)
            .unwrap_or_else(|| {
                categories.push(DiagnosticCategoryProgress {
                    category: category.to_string(),
                    total: 0,
                    completed: 0,
                    running: 0,
                    failed: 0,
                    cancelled: 0,
                });
                categories.len() - 1
            });
        let progress = &mut categories[index];
        progress.total += 1;
        match task_statuses
            .get(task_id)
            .copied()
            .unwrap_or(TaskProgressStatus::Queued)
        {
            TaskProgressStatus::Queued => {}
            TaskProgressStatus::Running => progress.running += 1,
            TaskProgressStatus::Completed => progress.completed += 1,
            TaskProgressStatus::Failed => progress.failed += 1,
            TaskProgressStatus::Cancelled => progress.cancelled += 1,
        }
    }
    categories
}

pub(crate) fn diagnostic_category_progress_chip(
    palette: Palette,
    progress: &DiagnosticCategoryProgress,
) -> View {
    let terminal = progress.terminal();
    let (foreground, background, state) = if progress.failed > 0 {
        (palette.err, palette.err_bg, "failed")
    } else if progress.cancelled > 0 {
        (palette.warn, palette.warn_bg, "cancelled")
    } else if terminal == progress.total {
        (palette.ok, palette.ok_bg, "complete")
    } else if progress.running > 0 {
        (palette.accent, palette.info_bg, "running")
    } else {
        (palette.muted, palette.subtle_hover, "queued")
    };
    let label = format!("{} {terminal}/{}", progress.category, progress.total);

    Border::new()
        .height(24.0)
        .margin(Thickness::new(0.0, 0.0, 6.0, 6.0))
        .padding(Thickness::xy(8.0, 0.0))
        .background(background)
        .corner_radius(crate::widgets::typography::BADGE_RADIUS)
        .content(
            TextBlock::new()
                .text(label.clone())
                .font_size(CAPTION)
                .font_weight(FontWeight::MEDIUM)
                .foreground(foreground)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .automation_name(format!("{label}, {state}")),
        )
        .into()
}

fn scan_line(palette: Palette, text: impl Into<String>, size: f64) -> TextBlock {
    TextBlock::new()
        .text(text.into())
        .max_width(540.0)
        .text_wrapping(TextWrapping::Wrap)
        .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
        .font_size(size)
        .foreground(palette.secondary)
        .horizontal_alignment(HorizontalAlignment::Center)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn diagnostics_scanning_page(
    palette: Palette,
    catalog: &[DiagnosticTask],
    expected_task_ids: &[String],
    task_statuses: &HashMap<String, TaskProgressStatus>,
    completed: usize,
    total: usize,
    activity: Option<&wfdiag_app::domain::scan::ScanActivity>,
    cancel_scan: Callback<()>,
) -> View {
    let progress = if total == 0 {
        0.0
    } else {
        (completed as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
    };
    let cancelling = activity.is_some_and(|a| a.stopping);
    let can_stop = activity.is_some_and(|a| a.can_stop);
    let help = activity.map_or("Preparing your checks…", |a| a.stop_help);
    let running = activity
        .and_then(|a| a.running.as_deref())
        .unwrap_or_default();
    let elapsed = activity
        .map(|a| a.elapsed(std::time::Instant::now()))
        .unwrap_or_default();
    let explanation = activity.map_or("Preparing your checks…", |a| a.explanation);
    let progress_text = if total == 0 {
        "0%".to_string()
    } else {
        format!("{progress:.0}%")
    };
    let category_chips = diagnostic_category_progress(catalog, expected_task_ids, task_statuses)
        .into_iter()
        .map(|progress| {
            let key = progress.category.clone();
            keyed(key, diagnostic_category_progress_chip(palette, &progress))
        })
        .collect::<Vec<_>>();

    let meta = meta_row(
        dot_status_pill(
            if cancelling { "Stopping" } else { "Scanning" },
            palette.accent,
            palette.accent,
            palette.info_bg,
        ),
        meta_text(palette, format!("{completed} of {total} finished")),
    );
    let stop = Button::new()
        .tone(palette, Tone::Secondary)
        .is_enabled(can_stop)
        .automation_help_text(help)
        .on_click(cancel_scan)
        .automation_name("Stop scan")
        .content(fa_icon_label(
            FaIcon::Xmark,
            if cancelling {
                "Stopping…"
            } else if !can_stop {
                "Finishing…"
            } else {
                "Stop scan"
            },
        ));

    let hero = StackPanel::new()
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            StackPanel::new()
                .width(320.0)
                .spacing(10.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .children((
                    TextBlock::new()
                        .text(progress_text)
                        .font_family(MONOSPACE_FONT)
                        .font_size(KPI_VALUE)
                        .font_weight(FontWeight::MEDIUM)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    // A palette-painted line: WinUI's ProgressRing would take
                    // the system accent colour.
                    crate::widgets::feedback::progress_line(palette, progress / 100.0),
                )),
            TextBlock::new()
                .text(if cancelling {
                    "Stopping scan…"
                } else if can_stop {
                    "Scanning this PC…"
                } else {
                    "Finishing scan…"
                })
                .margin(Thickness::new(0.0, 20.0, 0.0, 0.0))
                .font_size(DISPLAY)
                .font_weight(FontWeight::SEMI_BOLD)
                .horizontal_alignment(HorizontalAlignment::Center)
                .automation_heading_level(AutomationHeadingLevel::Level2),
            scan_line(palette, running, BODY),
            // The changing clock is available to UI Automation on demand.
            // Only the stable explanation is a live region.
            scan_line(palette, elapsed, BODY),
            scan_line(palette, explanation, BODY)
                .automation_live_setting(AutomationLiveSetting::Polite),
            scan_line(palette, help, CAPTION),
            VariableSizedWrapGrid::new()
                .margin(Thickness::new(0.0, 18.0, 0.0, 0.0))
                .max_width(640.0)
                .orientation(Orientation::Horizontal)
                // Without an item width every cell takes the FIRST chip's
                // width and longer chips are clipped.
                .item_width(152.0)
                .item_height(30.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .keyed_children(category_chips),
        ));

    Grid::new()
        .rows([GridLength::Auto, GridLength::Star(1.0)])
        .children((
            page_header_with(palette, Page::Diagnostics, meta, stop),
            Border::new()
                .grid_row(1)
                .padding(Thickness::new(0.0, 0.0, 0.0, 18.0))
                .content(hero),
        ))
        .into()
}

pub(crate) const MAX_DIAGNOSTIC_PREVIEW_CHARS: usize = 48_000;

use wfdiag_native_projection::task_output::{
    MAX_STRUCTURED_OUTPUT_BYTES, MAX_STRUCTURED_OUTPUT_ROWS, format_output_key_values,
};

/// The raw document view for one result. The parse/truncation policy lives
/// in `wfdiag-native-projection` (rule 2); this wrapper only maps the
/// shell's task types onto it (2026-09-03 audit).
pub(crate) fn diagnostic_raw_document(
    result: &DiagnosticTaskResult,
    task: Option<&DiagnosticTask>,
) -> String {
    wfdiag_native_projection::task_output::diagnostic_raw_document(
        &wfdiag_native_projection::task_output::RawDocumentInput {
            task_id: &result.task_id,
            task_name: task.map_or(result.task_id.as_str(), |task| task.name.as_str()),
            category: task.map_or("Other", |task| task.category.as_str()),
            success: result.success,
            duration_ms: result.duration_ms,
            admin_required: task.is_some_and(|task| task.admin_required),
            error: result.error.as_deref(),
            output: &result.output,
        },
    )
}

pub(crate) fn diagnostic_output_preview(result: &DiagnosticTaskResult) -> String {
    visible_text_preview(&result.output, "(no output)")
}

pub(crate) fn visible_text_preview(text: &str, empty_label: &str) -> String {
    if text.is_empty() {
        return empty_label.to_string();
    }

    let mut preview: String = text
        .chars()
        .take(MAX_DIAGNOSTIC_PREVIEW_CHARS + 1)
        .collect();
    if preview.chars().count() > MAX_DIAGNOSTIC_PREVIEW_CHARS {
        preview = preview.chars().take(MAX_DIAGNOSTIC_PREVIEW_CHARS).collect();
        preview.push_str("\n\n… Output preview truncated; the complete result remains in memory.");
    }
    preview
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DiagnosticGroundingSourceProjection {
    pub(crate) title: String,
    pub(crate) source: String,
    pub(crate) target: Option<String>,
}

pub(crate) fn safe_diagnostic_grounding_link_target(raw: &str) -> Option<String> {
    let target = safe_markdown_link_target(raw)?;
    let scheme = target.split_once(':')?.0;
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")).then_some(target)
}

pub(crate) fn project_diagnostic_grounding_source(
    source: &GroundingTraceSource,
) -> DiagnosticGroundingSourceProjection {
    DiagnosticGroundingSourceProjection {
        title: source.title.clone(),
        source: source.source.clone(),
        target: source
            .url
            .as_deref()
            .and_then(safe_diagnostic_grounding_link_target),
    }
}

pub(crate) fn diagnostic_grounding_source_row(source: &GroundingTraceSource) -> View {
    let source = project_diagnostic_grounding_source(source);
    let mut inlines = vec![RichTextInline::Run(RichTextRun::plain("• "))];
    if let Some(target) = source.target {
        inlines.push(RichTextInline::Hyperlink(RichTextHyperlink {
            text: source.title,
            uri: target,
        }));
    } else {
        inlines.push(RichTextInline::Run(RichTextRun::plain(source.title)));
    }
    if !source.source.trim().is_empty() {
        inlines.push(RichTextInline::Run(RichTextRun::plain(format!(
            " · {}",
            source.source
        ))));
    }
    RichTextBlock::new()
        .paragraphs(RichText::single_paragraph(inlines))
        .font_size(LABEL)
        .is_text_selection_enabled(true)
        .text_wrapping(TextWrapping::Wrap)
        .into()
}

pub(crate) fn diagnostic_grounding_view(palette: Palette, trace: &GroundingTrace) -> View {
    let summary = if trace.source_count == 0 {
        trace.error.as_deref().map_or_else(
            || "Live grounding found no sources".to_string(),
            |error| format!("Live grounding unavailable · {error}"),
        )
    } else {
        let noun = if trace.source_count == 1 {
            "source"
        } else {
            "sources"
        };
        format!("Live grounding · {} {noun}", trace.source_count)
    };
    let error: View = if trace.source_count > 0 {
        trace
            .error
            .as_deref()
            .map_or_else(crate::widgets::chrome::empty_view, |error| {
                TextBlock::new()
                    .text(error)
                    .font_size(LABEL)
                    .foreground(palette.err)
                    .is_text_selection_enabled(true)
                    .text_wrapping(TextWrapping::Wrap)
                    .into()
            })
    } else {
        crate::widgets::chrome::empty_view()
    };
    let sources = trace
        .sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            KeyedView::new(
                format!("diagnostic-grounding-source-{index}"),
                diagnostic_grounding_source_row(source),
            )
        })
        .collect::<Vec<_>>();
    let sources: View = if sources.is_empty() {
        crate::widgets::chrome::empty_view()
    } else {
        StackPanel::new()
            .spacing(2.0)
            .keyed_children(sources)
            .into()
    };
    StackPanel::new()
        .spacing(3.0)
        .children((
            TextBlock::new()
                .text(summary)
                .font_size(LABEL)
                .foreground(palette.muted)
                .is_text_selection_enabled(true)
                .text_wrapping(TextWrapping::Wrap),
            error,
            sources,
        ))
        .into()
}

/// The AI interpretation of the selected result, shown under its output once
/// one is running, has failed or has arrived. Starting one is the header's
/// "Interpret" button, so this panel never renders an empty call to action.
pub(crate) fn diagnostic_analysis_panel(
    palette: Palette,
    analysis: Option<&DiagnosticAnalysisDisplay>,
    retry: Callback<()>,
    cancel: Callback<()>,
) -> View {
    let Some(analysis) = analysis else {
        return empty_view();
    };
    let provider = analysis.provider_use.as_ref().map_or_else(
        || "AI Analysis".to_string(),
        |provider| {
            let model = provider
                .actual_models
                .first()
                .or(provider.requested_model.as_ref())
                .map(|model| format!(" · {model}"))
                .unwrap_or_default();
            let fallback = provider
                .fallback_from
                .as_deref()
                .map(|source| {
                    format!(
                        " · fallback from {}",
                        crate::app::policy::provider_display_name_from_wire(source)
                    )
                })
                .unwrap_or_default();
            format!(
                "AI Analysis · {}{model}{fallback}",
                crate::app::policy::provider_display_name_from_wire(&provider.provider_id)
            )
        },
    );
    let grounding: View = analysis
        .grounding
        .as_ref()
        .map_or_else(empty_view, |trace| {
            diagnostic_grounding_view(palette, trace)
        });
    let body: View = if analysis.busy {
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(10.0)
            .children((
                crate::widgets::feedback::spinner(palette, 16.0),
                TextBlock::new()
                    .text("Interpreting the current diagnostic evidence…")
                    .font_size(CAPTION)
                    .foreground(palette.muted)
                    .vertical_alignment(VerticalAlignment::Center),
                Button::new()
                    .tone(palette, Tone::Ghost)
                    .on_click(cancel)
                    .automation_name("Cancel diagnostic analysis")
                    .content("Cancel"),
            ))
            .into()
    } else if let Some(error) = analysis.error.as_deref() {
        StackPanel::new()
            .spacing(8.0)
            .children((
                TextBlock::new()
                    .text(error)
                    .font_size(CAPTION)
                    .foreground(palette.err)
                    .text_wrapping(TextWrapping::Wrap),
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .on_click(retry)
                    .automation_name("Retry diagnostic analysis")
                    .content("Retry analysis"),
            ))
            .into()
    } else if let Some(interpretation) = analysis.interpretation.as_deref() {
        StackPanel::new()
            .spacing(10.0)
            .children((
                grounding,
                render_markdown_lite(
                    interpretation,
                    MarkdownStyle::with_palette(palette.text, palette.card_strong, palette.border),
                ),
                Button::new()
                    .tone(palette, Tone::Ghost)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .on_click(retry)
                    .automation_name("Retry diagnostic analysis")
                    .content(if analysis.cached {
                        "Refresh cached analysis"
                    } else {
                        "Retry analysis"
                    }),
            ))
            .into()
    } else {
        return empty_view();
    };

    Border::new()
        .margin(Thickness::new(PAGE_GUTTER, 16.0, PAGE_GUTTER, 16.0))
        .padding(Thickness::uniform(14.0))
        .background(palette.card)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .content(
            StackPanel::new().spacing(10.0).children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        Image::new()
                            .source_data(EncodedImage::from_static(BOT_AVATAR))
                            .width(18.0)
                            .height(18.0)
                            .vertical_alignment(VerticalAlignment::Center),
                        TextBlock::new()
                            .text(provider)
                            .font_size(CAPTION)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .foreground(palette.secondary)
                            .text_trimming(TextTrimming::CharacterEllipsis)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
                body,
            )),
        )
        .into()
}

/// What the result pane shows for the selected task.
enum DetailBody {
    Properties {
        rows: Vec<PropertyRow>,
        truncated: bool,
    },
    Text(String),
    Raw(String),
}

/// The list's projection of one result.
struct TaskRowModel {
    task_id: String,
    name: String,
    category: String,
    success: bool,
    duration_ms: u64,
}

/// The selected result, projected for the detail pane.
struct DetailModel {
    readout: Option<View>,
    status: CollectionStatus,
    name: String,
    category: String,
    duration_ms: u64,
    success: bool,
    error: Option<String>,
    admin_required: bool,
    body: DetailBody,
}

/// The scan's totals for the header line.
#[derive(Clone, Copy)]
struct ScanSummary {
    collected: usize,
    total: usize,
    errors: usize,
    duration_ms: u64,
}

/// The callbacks the results layout wires.
struct ResultCallbacks {
    retry_check: Option<Callback<()>>,
    quick_scan: Callback<()>,
    full_scan: Callback<()>,
    explain_scan: Callback<()>,
    select_result: Callback<String>,
    filter_changed: Callback<String>,
    show_output: Callback<()>,
    show_raw: Callback<()>,
    analyze: Callback<()>,
    retry_analysis: Callback<()>,
    cancel_analysis: Callback<()>,
}

pub(super) fn meta_text(palette: Palette, text: impl AsRef<str>) -> View {
    TextBlock::new()
        .text(text)
        .font_size(CAPTION)
        .foreground(palette.muted)
        .text_wrapping(TextWrapping::NoWrap)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .vertical_alignment(VerticalAlignment::Center)
        .into()
}

/// A status pill beside a counts line. The line sits in a Star column: in a
/// horizontal `StackPanel` it would measure unbounded and clip mid-glyph
/// instead of trimming with an ellipsis.
fn meta_row(pill: View, text: View) -> View {
    Grid::new()
        .columns([GridLength::Auto, GridLength::Star(1.0)])
        .column_spacing(12.0)
        .children((pill, Border::new().grid_column(1).content(text)))
        .into()
}

fn scan_meta(palette: Palette, summary: ScanSummary) -> View {
    let pill = if summary.errors == 0 {
        dot_status_pill("Scan complete", palette.ok, palette.ok, palette.ok_bg)
    } else {
        dot_status_pill(
            "Completed with errors",
            palette.warn,
            palette.warn,
            palette.warn_bg,
        )
    };
    let errors = match summary.errors {
        1 => "1 error".to_string(),
        count => format!("{count} errors"),
    };
    meta_row(
        pill,
        meta_text(
            palette,
            format!(
                "{} of {} collected · {errors} · {}",
                summary.collected,
                summary.total,
                format_diagnostic_duration(summary.duration_ms)
            ),
        ),
    )
}

/// Explain (when AI is on), Full Scan and the page's one primary action.
/// The scan buttons stay in the header after a scan so a rescan never means
/// hunting for the empty state.
pub(super) fn scan_actions(
    palette: Palette,
    explain_scan: Option<Callback<()>>,
    quick_scan: Callback<()>,
    full_scan: Callback<()>,
) -> View {
    let mut actions: Vec<View> = Vec::with_capacity(3);
    if let Some(explain_scan) = explain_scan {
        actions.push(
            Button::new()
                .tone(palette, Tone::SecondaryAccentIcon)
                .on_click(explain_scan)
                .automation_name("Explain this scan with AI")
                .content(accent_icon_label(
                    palette,
                    FaIcon::WandMagicSparkles,
                    "Explain this scan",
                    true,
                ))
                .into(),
        );
    }
    actions.push(
        Button::new()
            .tone(palette, Tone::Secondary)
            .on_click(full_scan)
            .automation_name("Full Scan")
            .content(fa_icon_label(FaIcon::List, "Full Scan"))
            .into(),
    );
    actions.push(
        Button::new()
            .tone(palette, Tone::Primary)
            .on_click(quick_scan)
            .automation_name("Quick Scan")
            .content(fa_icon_label(FaIcon::Bolt, "Quick Scan"))
            .into(),
    );
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children(actions)
        .into()
}

fn task_group_header(palette: Palette, category: &str, count: usize) -> View {
    Border::new()
        .padding(Thickness::new(10.0, 12.0, 10.0, 4.0))
        .content(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .children((
                    section_label(palette, category),
                    TextBlock::new()
                        .text(count.to_string())
                        .grid_column(1)
                        .font_family(MONOSPACE_FONT)
                        .font_size(LABEL)
                        .foreground(palette.muted),
                )),
        )
        .into()
}

fn task_row(
    palette: Palette,
    row: &TaskRowModel,
    selected: bool,
    select_result: &Callback<String>,
) -> View {
    let pointer_task_id = row.task_id.clone();
    let pointer_select = select_result.clone();
    let click_task_id = row.task_id.clone();
    let click_select = select_result.clone();
    // A failed check is the one row that earns a mark; a dot on every row
    // (the old identical blue bullet) said nothing.
    let marker: View = if row.success {
        empty_view()
    } else {
        Border::new()
            .margin(Thickness::new(0.0, 0.0, 8.0, 0.0))
            .content(status_dot(palette.err))
            .into()
    };
    let accessible = if row.success {
        format!("Diagnostic result: {}", row.name)
    } else {
        format!("Diagnostic result: {}, collection error", row.name)
    };
    Border::new()
        // WinUI Button.Click fires on pointer release. Select on pointer
        // press as well so the native row acknowledges the user's action
        // immediately; Click remains for keyboard use.
        .on_pointer_pressed(move |_| {
            pointer_select.call(pointer_task_id.clone());
        })
        .content(
            Button::new()
                .height(28.0)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .padding(Thickness::xy(10.0, 0.0))
                .background(if selected {
                    palette.selected
                } else {
                    Color::transparent()
                })
                .resource_overrides(
                    ResourceOverrides::new()
                        .set(
                            "ButtonBackground",
                            if selected {
                                palette.selected
                            } else {
                                Color::transparent()
                            },
                        )
                        .set(
                            "ButtonBackgroundPointerOver",
                            if selected {
                                palette.selected
                            } else {
                                palette.subtle_hover
                            },
                        )
                        .set("ButtonBackgroundPressed", palette.active)
                        .set(
                            "ButtonForeground",
                            if selected {
                                palette.text
                            } else {
                                palette.secondary
                            },
                        )
                        .set("ButtonForegroundPointerOver", palette.text)
                        .set("ButtonForegroundPressed", palette.text)
                        .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                        .set("ButtonPadding", Thickness::xy(10.0, 0.0))
                        .set("ControlCornerRadius", CornerRadius::uniform(ROW_RADIUS)),
                )
                .on_click(move || {
                    click_select.call(click_task_id.clone());
                })
                .automation_name(accessible)
                .content(
                    Grid::new()
                        .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                        .column_spacing(0.0)
                        .children((
                            marker,
                            TextBlock::new()
                                .text(row.name.clone())
                                .grid_column(1)
                                .font_size(BODY)
                                .font_weight(if selected {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_wrapping(TextWrapping::NoWrap)
                                .text_trimming(TextTrimming::CharacterEllipsis)
                                .vertical_alignment(VerticalAlignment::Center),
                            TextBlock::new()
                                .text(format_diagnostic_duration(row.duration_ms))
                                .grid_column(2)
                                .margin(Thickness::new(8.0, 0.0, 0.0, 0.0))
                                .font_family(MONOSPACE_FONT)
                                .font_size(LABEL)
                                .foreground(palette.muted)
                                .vertical_alignment(VerticalAlignment::Center),
                        )),
                ),
        )
        .into()
}

/// The order that puts every item beside the others of its category, with
/// categories in order of first appearance and items in their original
/// order inside each. The catalog interleaves categories (System, Hardware,
/// Storage, Hardware, …), so emitting a header whenever the category changed
/// repeated "SYSTEM 6" three times.
fn group_by_first_appearance<'a>(categories: impl Iterator<Item = &'a str>) -> Vec<usize> {
    let mut first_seen: Vec<&str> = Vec::new();
    let mut keyed: Vec<(usize, usize)> = categories
        .enumerate()
        .map(|(index, category)| {
            let rank = first_seen
                .iter()
                .position(|seen| *seen == category)
                .unwrap_or_else(|| {
                    first_seen.push(category);
                    first_seen.len() - 1
                });
            (rank, index)
        })
        .collect();
    keyed.sort_by_key(|(rank, _)| *rank);
    keyed.into_iter().map(|(_, index)| index).collect()
}

fn task_pane(
    palette: Palette,
    rows: &[TaskRowModel],
    selected_task_id: Option<&str>,
    filter: &str,
    filter_changed: Callback<String>,
    select_result: &Callback<String>,
) -> View {
    let mut group_counts: HashMap<&str, usize> = HashMap::new();
    for row in rows {
        *group_counts.entry(row.category.as_str()).or_insert(0) += 1;
    }
    let categories = rows.iter().map(|row| row.category.as_str());
    let rows: Vec<&TaskRowModel> = group_by_first_appearance(categories)
        .into_iter()
        .map(|index| &rows[index])
        .collect();
    let task_rows = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let first_in_group = index == 0 || rows[index - 1].category != row.category;
            let header = if first_in_group {
                task_group_header(
                    palette,
                    &row.category,
                    group_counts
                        .get(row.category.as_str())
                        .copied()
                        .unwrap_or(0),
                )
            } else {
                empty_view()
            };
            let selected = selected_task_id == Some(row.task_id.as_str());
            KeyedView::new(
                row.task_id.clone(),
                StackPanel::new()
                    .children((header, task_row(palette, row, selected, select_result))),
            )
        })
        .collect::<Vec<_>>();
    let list: View = if task_rows.is_empty() {
        TextBlock::new()
            .text("No diagnostics match this filter.")
            .margin(Thickness::new(10.0, 14.0, 10.0, 0.0))
            .font_size(CAPTION)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::Wrap)
            .into()
    } else {
        StackPanel::new().keyed_children(task_rows).into()
    };

    Grid::new()
        .rows([GridLength::Auto, GridLength::Star(1.0)])
        .children((
            Border::new()
                .padding(Thickness::new(8.0, 10.0, 8.0, 4.0))
                .content(
                    filter_field(palette, "Filter diagnostics…")
                        .text(filter)
                        .on_text_changed(move |value: std::rc::Rc<str>| {
                            filter_changed.call(value.to_string());
                        }),
                ),
            ScrollViewer::new()
                .grid_row(1)
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(
                    Border::new()
                        .padding(Thickness::new(8.0, 0.0, 8.0, 12.0))
                        .content(list),
                ),
        ))
        .into()
}

fn property_row_view(palette: Palette, row: PropertyRow) -> View {
    match row {
        PropertyRow::Group(label) => Border::new()
            .padding(Thickness::new(PAGE_GUTTER, 14.0, PAGE_GUTTER, 6.0))
            .border_brush(palette.border)
            .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
            .content(section_label(palette, label))
            .into(),
        PropertyRow::Field { key, value } => {
            let is_null = value.is_empty() || value == "null";
            Border::new()
                .min_height(32.0)
                .padding(Thickness::new(PAGE_GUTTER, 7.0, PAGE_GUTTER, 7.0))
                .border_brush(palette.border)
                .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
                .content(
                    Grid::new()
                        .columns([
                            GridLength::Pixel(PROPERTY_COLUMN_WIDTH),
                            GridLength::Star(1.0),
                        ])
                        .column_spacing(16.0)
                        .children((
                            TextBlock::new()
                                .text(key)
                                .font_size(BODY)
                                .foreground(palette.secondary)
                                .text_wrapping(TextWrapping::Wrap)
                                .vertical_alignment(VerticalAlignment::Center),
                            TextBlock::new()
                                .text(if is_null { "null".to_string() } else { value })
                                .grid_column(1)
                                .font_family(MONOSPACE_FONT)
                                .font_size(CAPTION)
                                .foreground(if is_null { palette.muted } else { palette.text })
                                .is_text_selection_enabled(true)
                                .text_wrapping(TextWrapping::Wrap)
                                .vertical_alignment(VerticalAlignment::Center),
                        )),
                )
                .into()
        }
    }
}

fn property_header(palette: Palette) -> View {
    table_header_strip(
        palette,
        Border::new()
            .padding(Thickness::new(PAGE_GUTTER, 7.0, PAGE_GUTTER, 7.0))
            .content(
                Grid::new()
                    .columns([
                        GridLength::Pixel(PROPERTY_COLUMN_WIDTH),
                        GridLength::Star(1.0),
                    ])
                    .column_spacing(16.0)
                    .children((
                        section_label(palette, "Property"),
                        section_label(palette, "Value").grid_column(1),
                    )),
            ),
    )
}

#[allow(clippy::too_many_arguments)]
fn detail_pane(
    palette: Palette,
    detail: DetailModel,
    retry_check: Option<Callback<()>>,
    raw_output: bool,
    show_output: Callback<()>,
    show_raw: Callback<()>,
    analysis: Option<&DiagnosticAnalysisDisplay>,
    analysis_available: bool,
    analyze: Callback<()>,
    retry_analysis: Callback<()>,
    cancel_analysis: Callback<()>,
) -> View {
    // The status pills sit under the title, not beside the controls: at the
    // compact width they left the task name almost no room.
    let mut status_row: Vec<View> = Vec::with_capacity(3);
    status_row.push(if detail.success {
        status_pill("Collected", palette.ok, palette.ok_bg)
    } else {
        status_pill(detail.status.label(), palette.err, palette.err_bg)
    });
    if detail.admin_required {
        status_row.push(status_pill("Admin", palette.warn, palette.warn_bg));
    }
    if detail.success
        && let Some(recheck) = retry_check.clone()
    {
        status_row.push(
            Button::new()
                .tone(palette, Tone::Ghost)
                .automation_name(format!("Recheck {}", detail.name))
                .on_click(recheck)
                .content(fa_icon_label(FaIcon::Refresh, "Recheck"))
                .into(),
        );
    }
    let mut header_actions: Vec<View> = Vec::with_capacity(2);
    header_actions.push(segmented(
        palette,
        vec![
            segment_button(palette, "Output", !raw_output, show_output),
            segment_button(palette, "Raw", raw_output, show_raw),
        ],
    ));
    if analysis_available && analysis.is_none() {
        header_actions.push(
            Button::new()
                .tone(palette, Tone::SecondaryAccentIcon)
                .on_click(analyze)
                .automation_name("Interpret this diagnostic")
                .content(accent_icon_label(
                    palette,
                    FaIcon::WandMagicSparkles,
                    "Interpret",
                    true,
                ))
                .into(),
        );
    }

    let header = Border::new()
        .padding(Thickness::new(PAGE_GUTTER, 12.0, 14.0, 12.0))
        .content(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(12.0)
                .children((
                    StackPanel::new().spacing(5.0).children((
                        TextBlock::new()
                            .text(detail.name.clone())
                            .font_size(SECTION)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .text_trimming(TextTrimming::CharacterEllipsis)
                            .automation_heading_level(AutomationHeadingLevel::Level2),
                        Grid::new()
                            .columns([GridLength::Auto, GridLength::Star(1.0)])
                            .column_spacing(8.0)
                            .children((
                                StackPanel::new()
                                    .orientation(Orientation::Horizontal)
                                    .spacing(6.0)
                                    .children(status_row),
                                TextBlock::new()
                                    .grid_column(1)
                                    .text(format!(
                                        "{} · {} in {}",
                                        detail.category,
                                        detail.status.label(),
                                        format_diagnostic_duration(detail.duration_ms)
                                    ))
                                    .font_size(CAPTION)
                                    .foreground(palette.muted)
                                    .text_wrapping(TextWrapping::NoWrap)
                                    .text_trimming(TextTrimming::CharacterEllipsis)
                                    .vertical_alignment(VerticalAlignment::Center),
                            )),
                    )),
                    StackPanel::new()
                        .grid_column(1)
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children(header_actions),
                )),
        );

    let failure: View = if detail.success {
        empty_view()
    } else {
        Border::new()
            .margin(Thickness::new(PAGE_GUTTER, 0.0, PAGE_GUTTER, 12.0))
            .padding(Thickness::new(12.0, 10.0, 12.0, 10.0))
            .background(palette.err_bg)
            .corner_radius(CARD_RADIUS)
            .content(
                StackPanel::new().spacing(2.0).children((
                    TextBlock::new()
                        .text(
                            detail
                                .error
                                .clone()
                                .filter(|error| !error.trim().is_empty())
                                .unwrap_or_else(|| "Diagnostic collection failed".to_string()),
                        )
                        .font_size(BODY)
                        .font_weight(FontWeight::MEDIUM)
                        .foreground(palette.err)
                        .is_text_selection_enabled(true)
                        .text_wrapping(TextWrapping::Wrap),
                    retry_check.map_or_else(
                        || {
                            TextBlock::new()
                                .text("Check access and connectivity settings before retrying.")
                                .font_size(CAPTION)
                                .foreground(palette.secondary)
                                .text_wrapping(TextWrapping::Wrap)
                                .into()
                        },
                        |retry| -> View {
                            Button::new()
                                .tone(palette, Tone::Secondary)
                                .margin(Thickness::new(0.0, 6.0, 0.0, 0.0))
                                .horizontal_alignment(HorizontalAlignment::Left)
                                .automation_name(format!("Retry diagnostic {}", detail.name))
                                .on_click(retry)
                                .content(fa_icon_label(FaIcon::Refresh, "Retry check"))
                                .into()
                        },
                    ),
                )),
            )
            .into()
    };

    let (table_header, content): (View, View) = match detail.body {
        DetailBody::Properties { rows, truncated } => {
            let mut keyed_rows: Vec<KeyedView> = rows
                .into_iter()
                .enumerate()
                .map(|(index, row)| KeyedView::new(index, property_row_view(palette, row)))
                .collect();
            if truncated {
                keyed_rows.push(KeyedView::new(
                    keyed_rows.len(),
                    Border::new()
                        .padding(Thickness::new(PAGE_GUTTER, 10.0, PAGE_GUTTER, 2.0))
                        .content(
                            TextBlock::new()
                                .text(format!(
                                    "Structured preview limited to {MAX_STRUCTURED_OUTPUT_ROWS} rows or {} KiB. Choose Raw to inspect the source.",
                                    MAX_STRUCTURED_OUTPUT_BYTES / 1024
                                ))
                                .font_size(CAPTION)
                                .foreground(palette.warn)
                                .text_wrapping(TextWrapping::Wrap),
                        ),
                ));
            }
            (
                property_header(palette),
                StackPanel::new().keyed_children(keyed_rows).into(),
            )
        }
        DetailBody::Text(text) => (
            View::from(Border::new().height(1.0).background(palette.border)),
            TextBlock::new()
                .text(text)
                .margin(Thickness::new(PAGE_GUTTER, 14.0, PAGE_GUTTER, 0.0))
                .font_size(BODY)
                .foreground(palette.text)
                .is_text_selection_enabled(true)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        ),
        DetailBody::Raw(text) => (
            View::from(Border::new().height(1.0).background(palette.border)),
            Border::new()
                .margin(Thickness::new(PAGE_GUTTER, 14.0, PAGE_GUTTER, 0.0))
                .padding(Thickness::uniform(12.0))
                .background(palette.card_strong)
                .border_brush(palette.border)
                .border_thickness(1.0)
                .corner_radius(CARD_RADIUS)
                .content(
                    TextBlock::new()
                        .text(text)
                        .font_family(MONOSPACE_FONT)
                        .font_size(CAPTION)
                        .foreground(palette.text)
                        .is_text_selection_enabled(true)
                        .text_wrapping(TextWrapping::Wrap),
                )
                .into(),
        ),
    };

    // The interpretation leads the scrolled area: appended after the output
    // it landed below up to hundreds of rows, so clicking Interpret seemed
    // to do nothing. While it is showing, the table header scrolls with the
    // table under it; otherwise the header stays pinned.
    let (fixed_table_header, scrolled_table_header): (View, View) =
        if analysis.is_some() || detail.readout.is_some() {
            (
                Border::new().height(1.0).background(palette.border).into(),
                table_header,
            )
        } else {
            (table_header, empty_view())
        };

    Grid::new()
        .rows([
            GridLength::Auto,
            GridLength::Auto,
            GridLength::Auto,
            GridLength::Star(1.0),
        ])
        .children((
            header,
            Border::new().grid_row(1).content(failure),
            Border::new().grid_row(2).content(fixed_table_header),
            ScrollViewer::new()
                .grid_row(3)
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(
                    Border::new()
                        .padding(Thickness::new(0.0, 0.0, 0.0, 20.0))
                        .content(StackPanel::new().children((
                            diagnostic_analysis_panel(
                                palette,
                                analysis,
                                retry_analysis,
                                cancel_analysis,
                            ),
                            detail.readout.unwrap_or_else(empty_view),
                            scrolled_table_header,
                            content,
                        ))),
                ),
        ))
        .into()
}

pub(super) fn retry_incomplete(
    palette: Palette,
    overview: &ScanOverview,
    vc: &mut ViewContext<WfdiagShell>,
) -> Option<View> {
    let label = overview.retry_label()?;
    let msg = IssuesMsg::RunMissingChecks(overview.retry_tasks.clone());
    Some(Button::new()
        .tone(palette, Tone::Secondary)
        .horizontal_alignment(HorizontalAlignment::Left)
        .automation_name(label.clone())
        .automation_help_text("Only retry the checks that need evidence and are currently permitted. Keep other results.")
        .on_click(vc.message(Message::Issues(msg)))
        .content(label).into())
}

/// Local findings and coverage sit above the detailed evidence. Stack the
/// actions below the summary on a narrow window.
pub(super) fn overview_band(
    env: &ShellEnv<'_>,
    overview: &ScanOverview,
    vc: &mut ViewContext<WfdiagShell>,
) -> View {
    let palette = env.palette;
    let review = vc.message(Message::Shell(ShellMsg::Navigate(Some(
        Page::Issues.tag().into(),
    ))));
    let export = vc.message(Message::Shell(ShellMsg::Navigate(Some("export".into()))));
    let mut lines: Vec<View> = vec![
        TextBlock::new()
            .text(overview.summary_text())
            .font_size(BODY)
            .font_weight(FontWeight::SEMI_BOLD)
            .foreground(if overview.counts.critical > 0 {
                palette.err
            } else if overview.counts.warnings > 0 {
                palette.warn
            } else {
                palette.text
            })
            .text_wrapping(TextWrapping::Wrap)
            .automation_heading_level(AutomationHeadingLevel::Level2)
            .into(),
    ];
    if let Some(first) = env.scan.first_message {
        let label = if overview.counts.critical + overview.counts.warnings == 0 {
            "For information"
        } else {
            "Start here"
        };
        lines.push(
            TextBlock::new()
                .text(format!("{label} · {first}"))
                .font_size(BODY)
                .foreground(palette.text)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
    }
    lines.push(
        scan_line(palette, overview.task_counts(), CAPTION)
            .horizontal_alignment(HorizontalAlignment::Left)
            .into(),
    );
    if !overview.collection_details.is_empty() {
        lines.push(
            scan_line(palette, overview.collection_details.join(" · "), CAPTION)
                .horizontal_alignment(HorizontalAlignment::Left)
                .foreground(palette.warn)
                .into(),
        );
    }
    if let Some(retry) = retry_incomplete(palette, overview, vc) {
        lines.push(retry);
    }
    let gaps = overview.coverage_text();
    if !gaps.is_empty() {
        lines.push(
            TextBlock::new()
                .text(gaps)
                .font_size(CAPTION)
                .foreground(palette.secondary)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
    }
    let summary = StackPanel::new().spacing(3.0).children(lines);
    let mut buttons: Vec<View> = vec![
        Button::new()
            .tone(palette, Tone::Secondary)
            .automation_name("Review issues")
            .on_click(review)
            .content("Review issues")
            .into(),
    ];
    if !overview.additional_tasks.is_empty() {
        let tasks = overview.additional_tasks.clone();
        let additional = vc.message(Message::Issues(IssuesMsg::RunMissingChecks(tasks)));
        buttons.push(
            Button::new()
                .tone(palette, Tone::Secondary)
                .automation_name("Run additional checks")
                .on_click(additional)
                .content("Run additional checks")
                .into(),
        );
    }
    buttons.push(
        Button::new()
            .tone(palette, Tone::Ghost)
            .automation_name("Export this scan")
            .on_click(export)
            .content(fa_icon_label(FaIcon::FileExport, "Export"))
            .into(),
    );
    let actions = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .children(buttons);
    let layout: View = if env.compact {
        StackPanel::new()
            .spacing(8.0)
            .children((summary, actions))
            .into()
    } else {
        Grid::new()
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(12.0)
            .children((
                summary,
                Border::new()
                    .grid_column(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(actions),
            ))
            .into()
    };
    Border::new()
        .margin(Thickness::new(
            -PAGE_GUTTER,
            -HEADER_GAP,
            -PAGE_GUTTER,
            HEADER_GAP,
        ))
        .padding(Thickness::new(PAGE_GUTTER, 12.0, 14.0, 12.0))
        .background(palette.card)
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .automation_name("Scan findings and coverage")
        .content(layout)
        .into()
}

/// The populated page: header, then the list and result panes bleeding to
/// the panel edges with a hairline between them.
#[allow(clippy::too_many_arguments)]
fn results_layout(
    palette: Palette,
    overview: Option<View>,
    compact: Option<f64>,
    summary: ScanSummary,
    rows: &[TaskRowModel],
    selected_task_id: Option<&str>,
    detail: Option<DetailModel>,
    filter: &str,
    raw_output: bool,
    analysis: Option<&DiagnosticAnalysisDisplay>,
    analysis_available: bool,
    callbacks: ResultCallbacks,
) -> View {
    let ResultCallbacks {
        retry_check,
        quick_scan,
        full_scan,
        explain_scan,
        select_result,
        filter_changed,
        show_output,
        show_raw,
        analyze,
        retry_analysis,
        cancel_analysis,
    } = callbacks;
    let list = task_pane(
        palette,
        rows,
        selected_task_id,
        filter,
        filter_changed,
        &select_result,
    );
    let detail: View = match detail {
        Some(detail) => detail_pane(
            palette,
            detail,
            retry_check,
            raw_output,
            show_output,
            show_raw,
            analysis,
            analysis_available,
            analyze,
            retry_analysis,
            cancel_analysis,
        ),
        None => TextBlock::new()
            .text("No diagnostics match this filter.")
            .font_size(BODY)
            .foreground(palette.muted)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
    };

    let panes: View = if let Some(detail_height) = compact {
        // The compact arm scrolls as a page, so each pane gets a height.
        StackPanel::new()
            .children((
                Border::new().height(detail_height.min(320.0)).content(list),
                Border::new().height(1.0).background(palette.border),
                Border::new().height(detail_height).content(detail),
            ))
            .into()
    } else {
        Grid::new()
            .columns([GridLength::Pixel(TASK_PANE_WIDTH), GridLength::Star(1.0)])
            .children((
                Border::new()
                    .border_brush(palette.border)
                    .border_thickness(Thickness::new(0.0, 0.0, 1.0, 0.0))
                    .content(list),
                Border::new().grid_column(1).content(detail),
            ))
            .into()
    };

    let header = page_header_with(
        palette,
        Page::Diagnostics,
        scan_meta(palette, summary),
        if overview.is_some() {
            crate::widgets::chrome::empty_view()
        } else {
            scan_actions(
                palette,
                analysis_available.then_some(explain_scan),
                quick_scan,
                full_scan,
            )
        },
    );
    let header = if let Some(overview) = overview {
        StackPanel::new().children((header, overview)).into()
    } else {
        header
    };
    Grid::new()
        .rows([GridLength::Auto, GridLength::Star(1.0)])
        .children((
            header,
            Border::new()
                .grid_row(1)
                .margin(Thickness::new(
                    -PAGE_GUTTER,
                    -HEADER_GAP,
                    -PAGE_GUTTER,
                    -PAGE_BOTTOM_PADDING,
                ))
                .content(panes),
        ))
        .into()
}

#[allow(clippy::too_many_arguments)]
fn diagnostics_live_results_page(
    readout: Option<View>,
    raw_page: usize,
    palette: Palette,
    compact: Option<f64>,
    overview: Option<View>,
    results: &[DiagnosticTaskResult],
    catalog: &[DiagnosticTask],
    duration_ms: u64,
    selected_task_id: Option<&str>,
    filter: &str,
    raw_output: bool,
    analysis: Option<&DiagnosticAnalysisDisplay>,
    analysis_available: bool,
    callbacks: ResultCallbacks,
) -> View {
    let collected = results
        .iter()
        .filter(|result| result.status_for(&result.task_id) == CollectionStatus::Succeeded)
        .count();
    let summary = ScanSummary {
        collected,
        total: results.len(),
        errors: results.len().saturating_sub(collected),
        duration_ms,
    };
    let visible_results = results
        .iter()
        .filter(|result| diagnostic_matches_filter(result, catalog, filter))
        .collect::<Vec<_>>();
    let rows = visible_results
        .iter()
        .map(|result| {
            let task = catalog.iter().find(|task| task.id == result.task_id);
            TaskRowModel {
                task_id: result.task_id.clone(),
                name: task.map_or_else(|| result.task_id.clone(), |task| task.name.clone()),
                category: task.map_or_else(|| "Other".to_string(), |task| task.category.clone()),
                success: result.status_for(&result.task_id) == CollectionStatus::Succeeded,
                duration_ms: result.duration_ms,
            }
        })
        .collect::<Vec<_>>();
    let selected = selected_task_id
        .and_then(|id| visible_results.iter().find(|result| result.task_id == id))
        .or_else(|| visible_results.first())
        .copied();

    let detail = selected.map(|selected| {
        let task = catalog.iter().find(|task| task.id == selected.task_id);
        let body = if raw_output
            && selected.output.len() > wfdiag_native_projection::task_output::SourcePage::SIZE
        {
            DetailBody::Raw(
                wfdiag_native_projection::task_output::SourcePage::read(&selected.output, raw_page)
                    .text
                    .into(),
            )
        } else if raw_output {
            DetailBody::Raw(visible_text_preview(
                &diagnostic_raw_document(selected, task),
                "(no raw diagnostic document)",
            ))
        } else if wfdiag_native_issues::guidance::inspect::private_source(&selected.task_id) {
            DetailBody::Text(
                "Private fields are hidden. Choose Raw to view the original output locally."
                    .to_owned(),
            )
        } else if let Some(rows) = format_output_key_values(&selected.task_id, &selected.output) {
            DetailBody::Properties {
                rows: property_rows(rows.rows),
                truncated: rows.truncated,
            }
        } else {
            DetailBody::Text(diagnostic_output_preview(selected))
        };
        let status = selected.status_for(&selected.task_id);
        DetailModel {
            readout,
            status,
            name: task.map_or_else(|| selected.task_id.clone(), |task| task.name.clone()),
            category: task.map_or_else(|| "Other".to_string(), |task| task.category.clone()),
            duration_ms: selected.duration_ms,
            success: status == CollectionStatus::Succeeded,
            error: selected.error.clone().or_else(|| {
                (status == CollectionStatus::Inconclusive).then(|| {
                    "This check returned incomplete evidence. Retry the check to verify it."
                        .to_owned()
                })
            }),
            admin_required: task.is_some_and(|task| task.admin_required),
            body,
        }
    });

    results_layout(
        palette,
        overview,
        compact,
        summary,
        &rows,
        selected.map(|result| result.task_id.as_str()),
        detail,
        filter,
        raw_output,
        analysis,
        analysis_available,
        callbacks,
    )
}

impl DiagnosticsScreen {
    pub(crate) fn view(
        &self,
        env: &ShellEnv<'_>,
        analysis_available: bool,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        if self.busy() {
            return diagnostics_scanning_page(
                env.palette,
                &self.catalog,
                &self.expected_task_ids,
                &self.task_statuses,
                self.completed,
                self.total,
                self.activity.as_ref(),
                vc.message(Message::Diagnostics(DiagnosticsMsg::CancelScan)),
            );
        }
        let quick_scan = vc.message(Message::Diagnostics(DiagnosticsMsg::RequestQuickScan));
        let full_scan = vc.message(Message::Diagnostics(DiagnosticsMsg::RequestFullScan));
        if self.guide_active(env) || self.results.is_empty() {
            return self.guide_view(env, vc, quick_scan);
        }
        let selected = self.effective_selected_task_id();
        let retry_check = selected.and_then(|id| {
            let task = self.catalog.iter().find(|task| task.id == id)?;
            wfdiag_app::domain::scan::task_runnable(
                task,
                env.is_admin,
                wfdiag_app::domain::scan::retry_network_allowed(
                    self.scan_kind,
                    env.settings.network_tests_enabled,
                ),
            )
            .then(|| {
                vc.message(Message::Diagnostics(DiagnosticsMsg::RetryCheck(
                    id.to_string(),
                )))
            })
        });
        let callbacks = ResultCallbacks {
            quick_scan,
            full_scan,
            explain_scan: vc.message(Message::Ai(AiMsg::ExplainLatestScan)),
            retry_check,
            select_result: vc
                .callback(|value| Message::Diagnostics(DiagnosticsMsg::SelectResult(value))),
            filter_changed: vc
                .callback(|value| Message::Diagnostics(DiagnosticsMsg::FilterChanged(value))),
            show_output: vc.message(Message::Diagnostics(DiagnosticsMsg::SetRawOutput(false))),
            show_raw: vc.message(Message::Diagnostics(DiagnosticsMsg::SetRawOutput(true))),
            analyze: vc.message(Message::Diagnostics(DiagnosticsMsg::AnalyzeSelected)),
            retry_analysis: vc.message(Message::Diagnostics(DiagnosticsMsg::RetrySelectedAnalysis)),
            cancel_analysis: vc.message(Message::Diagnostics(DiagnosticsMsg::CancelAnalysis)),
        };
        let compact = env
            .compact
            .then(|| (env.window_size.height - 94.0).clamp(280.0, 560.0));
        if self.visible_session_id() == Some("visual-fixture") {
            return visual_fixture_results_page(
                env.palette,
                compact,
                &self.filter,
                self.raw_output,
                callbacks,
            );
        }
        let readout = selected.and_then(|id| {
            if self.raw_output {
                let row = self.results.iter().find(|r| r.task_id == id)?;
                let page = wfdiag_native_projection::task_output::SourcePage::read(
                    &row.output,
                    self.raw_page,
                );
                if page.count > 1 {
                    Some(self.raw_controls(env, vc, id, &page))
                } else {
                    None
                }
            } else {
                self.inspect_view(env, vc, id)
            }
        });
        diagnostics_live_results_page(
            readout,
            self.raw_page,
            env.palette,
            compact,
            Some(self.results_header(env, vc)),
            &self.results,
            &self.catalog,
            self.duration_ms,
            selected,
            &self.filter,
            self.raw_output,
            selected.and_then(|id| self.analyses.get(id)),
            analysis_available,
            callbacks,
        )
    }
}

/// The deterministic screenshot state (`visual-fixture` session): the same
/// layout as a live scan, fed from a fixed Quick Scan so captures are stable.
fn visual_fixture_results_page(
    palette: Palette,
    compact: Option<f64>,
    filter: &str,
    raw_output: bool,
    callbacks: ResultCallbacks,
) -> View {
    const TASKS: [(&str, &str, u64); 17] = [
        ("System", "Computer System", 29),
        ("System", "Operating System", 262),
        ("System", "Startup Commands", 138),
        ("System", "System Information", 254),
        ("System", "System Services", 478),
        ("System", "Restart Requirements", 41),
        ("Hardware", "Processor", 1_700),
        ("Hardware", "Physical Memory", 15),
        ("Hardware", "Device Errors", 312),
        ("Storage", "Disk Drives", 16),
        ("Storage", "Logical Disks", 18),
        ("Network", "Network Adapters", 247),
        ("Network", "HOSTS File", 8),
        ("Performance", "Performance Data", 92),
        ("Security", "Antivirus Status", 310),
        ("Security", "Firewall Status", 36),
        ("Logs", "Critical Event Codes", 418),
    ];
    const PROPERTIES: [(&str, &str); 16] = [
        ("HypervisorPresent", "true"),
        ("SystemSKUNumber", "Surface_Laptop_7th_Edition_2037"),
        ("SystemStartupDelay", ""),
        ("AdminPasswordStatus", "1"),
        ("AutomaticResetBootOption", "true"),
        ("NetworkServerModeEnabled", "true"),
        ("AutomaticManagedPagefile", "true"),
        ("DaylightInEffect", "true"),
        ("WakeUpType", "2"),
        ("CurrentTimeZone", "-240"),
        ("SystemType", "ARM64-based PC"),
        ("KeyboardPasswordStatus", "2"),
        ("Manufacturer", "Microsoft Corporation"),
        ("PowerManagementSupported", ""),
        ("__SUPERCLASS", "CIM_UnitaryComputerSystem"),
        ("PartOfDomain", "false"),
    ];
    let rows = TASKS
        .iter()
        .map(|(category, name, duration_ms)| TaskRowModel {
            task_id: (*name).to_string(),
            name: (*name).to_string(),
            category: (*category).to_string(),
            success: true,
            duration_ms: *duration_ms,
        })
        .collect::<Vec<_>>();
    let body = if raw_output {
        DetailBody::Raw(
            "Visual fixture; real results arrive through UiEvent::DiagnosticResult".to_string(),
        )
    } else {
        DetailBody::Properties {
            rows: PROPERTIES
                .iter()
                .map(|(key, value)| PropertyRow::Field {
                    key: (*key).to_string(),
                    value: (*value).to_string(),
                })
                .collect(),
            truncated: false,
        }
    };
    results_layout(
        palette,
        None,
        compact,
        ScanSummary {
            collected: 17,
            total: 17,
            errors: 0,
            duration_ms: 2_300,
        },
        &rows,
        Some("Computer System"),
        Some(DetailModel {
            readout: None,
            status: CollectionStatus::Succeeded,
            name: "Computer System".to_string(),
            category: "System".to_string(),
            duration_ms: 29,
            success: true,
            error: None,
            admin_required: false,
            body,
        }),
        filter,
        raw_output,
        None,
        false,
        callbacks,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wfdiag_native_diagnostics::DiagnosticOutput;
    use wfdiag_native_projection::task_output::RAW_OUTPUT_TRUNCATION_NOTICE;

    #[test]
    fn diagnostic_grounding_links_allow_only_safe_http_targets() {
        for rejected in [
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///C:/Windows/System32/calc.exe",
            r"C:\Windows\System32\drivers\etc\hosts",
            "local:diagnostic-output",
            "custom:payload",
            "mailto:support@example.com",
            "/relative/path",
        ] {
            assert_eq!(
                safe_diagnostic_grounding_link_target(rejected),
                None,
                "{rejected}"
            );
        }
        assert_eq!(
            safe_diagnostic_grounding_link_target("http://example.com/kb"),
            Some("http://example.com/kb".to_string())
        );
        assert_eq!(
            safe_diagnostic_grounding_link_target(" HTTPS://example.com/windows?q=1#fix "),
            Some("HTTPS://example.com/windows?q=1#fix".to_string())
        );

        let projected = project_diagnostic_grounding_source(&GroundingTraceSource {
            source: "WindowsForum MCP".to_string(),
            title: "Relevant KB article".to_string(),
            url: Some("javascript:alert(1)".to_string()),
        });
        assert_eq!(projected.title, "Relevant KB article");
        assert_eq!(projected.source, "WindowsForum MCP");
        assert_eq!(projected.target, None);
    }

    fn diagnostic_task(id: &str, category: &str) -> DiagnosticTask {
        DiagnosticTask {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            category: category.to_string(),
            admin_required: false,
        }
    }

    #[test]
    fn scan_category_progress_keeps_selected_task_order_and_counts_states() {
        let catalog = vec![
            diagnostic_task("os", "System"),
            diagnostic_task("disk", "Storage"),
            diagnostic_task("bios", "System"),
        ];
        let expected = ["disk", "os", "bios"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let statuses = HashMap::from([
            ("disk".to_string(), TaskProgressStatus::Completed),
            ("os".to_string(), TaskProgressStatus::Running),
            ("bios".to_string(), TaskProgressStatus::Failed),
        ]);

        let progress = diagnostic_category_progress(&catalog, &expected, &statuses);
        assert_eq!(progress.len(), 2);
        assert_eq!(progress[0].category, "Storage");
        assert_eq!(progress[0].completed, 1);
        assert_eq!(progress[0].terminal(), 1);
        assert_eq!(progress[1].category, "System");
        assert_eq!(progress[1].total, 2);
        assert_eq!(progress[1].running, 1);
        assert_eq!(progress[1].failed, 1);
        assert_eq!(progress[1].terminal(), 1);
    }

    #[test]
    fn scan_category_progress_treats_missing_metadata_and_status_as_queued_other() {
        let expected = vec!["unknown".to_string()];
        let progress = diagnostic_category_progress(&[], &expected, &HashMap::new());

        assert_eq!(
            progress,
            vec![DiagnosticCategoryProgress {
                category: "Other".to_string(),
                total: 1,
                completed: 0,
                running: 0,
                failed: 0,
                cancelled: 0,
            }]
        );
    }

    #[test]
    fn diagnostic_raw_document_preserves_structured_output_and_metadata() {
        let mut task = diagnostic_task("os_info", "System");
        task.name = "Operating System".to_string();
        task.admin_required = true;
        let result = DiagnosticTaskResult::new(
            "session",
            "os_info",
            Arc::new(DiagnosticOutput {
                success: true,
                output: r#"{"build":26100,"secure":true}"#.to_string(),
                error: None,
                duration_ms: 42,
            }),
        );

        let value: serde_json::Value =
            serde_json::from_str(&diagnostic_raw_document(&result, Some(&task))).unwrap();
        assert_eq!(value["task_id"], "os_info");
        assert_eq!(value["name"], "Operating System");
        assert_eq!(value["category"], "System");
        assert_eq!(value["success"], true);
        assert_eq!(value["duration_ms"], 42);
        assert_eq!(value["admin_required"], true);
        assert!(value["error"].is_null());
        assert_eq!(value["output"]["build"], 26100);
        assert_eq!(value["output"]["secure"], true);
        assert!(value.get("output_truncated").is_none());
    }

    #[test]
    fn failed_raw_document_keeps_error_and_partial_plain_text_output() {
        let result = DiagnosticTaskResult::new(
            "session",
            "disk",
            Arc::new(DiagnosticOutput {
                success: false,
                output: "partial disk evidence".to_string(),
                error: Some("access denied".to_string()),
                duration_ms: 7,
            }),
        );

        let value: serde_json::Value =
            serde_json::from_str(&diagnostic_raw_document(&result, None)).unwrap();
        assert_eq!(value["name"], "disk");
        assert_eq!(value["category"], "Other");
        assert_eq!(value["admin_required"], false);
        assert_eq!(value["error"], "access denied");
        assert_eq!(value["output"], "partial disk evidence");
        assert_eq!(diagnostic_output_preview(&result), "partial disk evidence");
    }

    #[test]
    fn oversized_previews_are_bounded_without_mutating_the_shared_result() {
        let output = format!(
            "{}RAW_TAIL_SENTINEL",
            "x".repeat(MAX_DIAGNOSTIC_PREVIEW_CHARS + 100)
        );
        let result = DiagnosticTaskResult::new(
            "session",
            "large",
            Arc::new(DiagnosticOutput {
                success: true,
                output: output.clone(),
                error: None,
                duration_ms: 1,
            }),
        );

        let preview = diagnostic_output_preview(&result);
        assert!(preview.contains("Output preview truncated"));
        let value: serde_json::Value =
            serde_json::from_str(&diagnostic_raw_document(&result, None)).unwrap();
        let raw_output = value["output"].as_str().unwrap();
        assert!(value["output_truncated"].as_bool().unwrap());
        assert!(raw_output.len() < output.len());
        assert!(raw_output.contains(RAW_OUTPUT_TRUNCATION_NOTICE));
        assert!(!raw_output.contains("RAW_TAIL_SENTINEL"));
        assert_eq!(result.output, output);
    }

    #[test]
    fn rows_group_by_category_in_first_appearance_order() {
        let categories = [
            "System", "Hardware", "Storage", "Hardware", "System", "Network",
        ];
        assert_eq!(
            group_by_first_appearance(categories.into_iter()),
            vec![0, 4, 1, 3, 2, 5]
        );
        assert!(group_by_first_appearance(std::iter::empty()).is_empty());
    }
}
