//! The Processes page.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::consts::PROCESS_PAGE_SIZE;
use crate::app::message::Message;
use crate::app::policy::process_layout_metrics;
use crate::app::screen::ShellEnv;
use crate::app::shell_msg::ShellMsg;
use crate::app::state::Page;
#[cfg(feature = "validation")]
use crate::fixtures::visual::PROCESS_ROWS_258;
use crate::fixtures::visual::VisualState;
use crate::screens::monitor::state::MonitorMsg;
use crate::screens::processes::state::{ProcessesMsg, ProcessesScreen};
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::chrome::{
    fa_icon_label, filter_field, page_header_with, placed, section_label,
};
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::palette_colors::Palette;
use crate::widgets::table::table_header_strip;
use crate::widgets::typography::{BODY, CAPTION, LABEL, MONOSPACE_FONT, PAGE_GUTTER, SECTION};
use std::sync::Arc;
use wfdiag_app::ports::monitor::{
    ProcessDetail, ProcessPage, ProcessRow, ProcessSortDirection, ProcessSortKey,
};
use wfdiag_native_projection::process_identity::ProcessIdentity;
use wfdiag_native_projection::process_identity::reveal_target_is_safe;
use windows_reactor::*;

#[derive(Clone, PartialEq)]
pub(crate) struct ProcessViewRow {
    pub(crate) row_key: String,
    pub(crate) name: String,
    pub(crate) pid: u32,
    pub(crate) start_time: i64,
    pub(crate) cpu: f64,
    pub(crate) memory: String,
    pub(crate) memory_percent: f64,
    pub(crate) virtual_memory: String,
    pub(crate) status: String,
    pub(crate) threads: u32,
    pub(crate) handles: u32,
    pub(crate) cpu_time_secs: u64,
    pub(crate) read: String,
    pub(crate) written: String,
}

impl ProcessViewRow {
    pub(crate) fn identity(&self) -> ProcessIdentity {
        ProcessIdentity::new(self.pid, self.start_time)
    }

    /// The reconciliation key for one row.
    ///
    /// #194: rows used to be keyed by their **slot index**, so a CPU-sorted
    /// page that reorders every two seconds moved every row's contents to a
    /// different key and forced a full re-render. Keying by the process
    /// identity (PID plus start time) lets Reactor move the realized row
    /// instead, and lets an unchanged row be skipped entirely.
    pub(crate) fn row_key(&self) -> &str {
        &self.row_key
    }
}

impl From<&ProcessRow> for ProcessViewRow {
    fn from(process: &ProcessRow) -> Self {
        Self {
            row_key: format!("process:{}:{}", process.pid, process.creation_ticks),
            name: process.name.clone(),
            pid: process.pid,
            start_time: process.creation_ticks,
            cpu: f64::from(process.cpu_percent),
            memory: format_megabytes(process.memory_mb),
            memory_percent: f64::from(process.memory_percent),
            virtual_memory: format_megabytes(process.virtual_memory_mb),
            status: process.status.clone(),
            threads: process.thread_count,
            handles: process.handle_count,
            cpu_time_secs: process.cpu_time_secs,
            read: format_bytes(process.io_read_bytes),
            written: format_bytes(process.io_write_bytes),
        }
    }
}

pub(crate) fn format_megabytes(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "—".to_string();
    }
    if value >= 1024.0 {
        format!("{:.2} GB", value / 1024.0)
    } else {
        format!("{value:.1} MB")
    }
}

pub(crate) fn format_bytes(value: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * KIB;
    const GIB: f64 = 1024.0 * MIB;
    let value = value as f64;
    if value >= GIB {
        format!("{:.2} GB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KB", value / KIB)
    } else {
        format!("{} B", value as u64)
    }
}

#[derive(Clone)]
pub(crate) struct ProcessRowInput {
    pub(crate) palette: Palette,
    pub(crate) narrow: bool,
    pub(crate) process: Arc<ProcessViewRow>,
    pub(crate) selected: bool,
    pub(crate) select_process: Callback<Option<ProcessIdentity>>,
}

/// The live tick re-queries the same page every two seconds, so most rows
/// arrive byte-identical. The screen keeps the previous `Arc` for those, which
/// makes the row comparison a pointer test instead of thirteen field tests —
/// and, more importantly, makes Reactor skip the realized row altogether.
impl PartialEq for ProcessRowInput {
    fn eq(&self, other: &Self) -> bool {
        let same_row = Arc::ptr_eq(&self.process, &other.process) || self.process == other.process;
        same_row
            && self.palette == other.palette
            && self.narrow == other.narrow
            && self.selected == other.selected
            && self.select_process == other.select_process
    }
}

pub(crate) struct ProcessRowComponent;

impl Component for ProcessRowComponent {
    type Input = ProcessRowInput;
    type Message = ();

    fn create(_input: &Self::Input, _context: &ComponentContext<Self>) -> Self {
        Self
    }

    fn view(&self, input: &Self::Input, _context: &mut ViewContext<Self>) -> View {
        process_row(
            input.palette,
            input.narrow,
            input.process.as_ref(),
            input.selected,
            input.select_process.clone(),
        )
    }
}

impl ProcessesScreen {
    /// Paint the page from the screen's own state plus the chrome's env.
    pub(crate) fn view(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let waiting = env.visual_state == VisualState::ProcessesEmpty;
        processes_page(
            env.palette,
            env.window_size.width,
            env.pane_expanded,
            &self.filter,
            self.page.as_ref(),
            &self.rows,
            self.loading || waiting,
            self.error.as_deref(),
            self.sort_key,
            self.sort_direction,
            env.deterministic_visual && !waiting,
            self.selected,
            self.detail.as_ref(),
            env.monitoring_paused,
            vc.callback(|value| Message::Processes(ProcessesMsg::FilterChanged(value))),
            vc.callback(|value| Message::Processes(ProcessesMsg::Sort(value))),
            vc.message(Message::Processes(ProcessesMsg::Previous)),
            vc.message(Message::Processes(ProcessesMsg::Next)),
            vc.callback(|value| Message::Processes(ProcessesMsg::Select(value))),
            vc.callback(|id: ProcessIdentity| {
                Message::Diagnostics(
                    crate::screens::diagnostics::state::DiagnosticsMsg::Application(
                        wfdiag_app::domain::applications::Selection::Running {
                            pid: id.pid,
                            start_time: id.start_time,
                        },
                    ),
                )
            }),
            vc.callback(|id| Message::Processes(ProcessesMsg::RevealSelected(id))),
            vc.message(Message::Monitor(MonitorMsg::ToggleMonitoring)),
            vc.message(Message::Shell(ShellMsg::Refresh)),
        )
    }
}

/// Width of the details side pane.
const DETAILS_PANE_WIDTH: f64 = crate::app::consts::PROCESS_DETAILS_COLUMN_WIDTH;

#[allow(clippy::too_many_arguments)]
pub(crate) fn processes_page(
    palette: Palette,
    window_width: f64,
    pane_expanded: bool,
    filter: &str,
    process_page: Option<&ProcessPage>,
    live_rows: &[Arc<ProcessViewRow>],
    loading: bool,
    error: Option<&str>,
    sort_key: ProcessSortKey,
    sort_direction: ProcessSortDirection,
    use_fixture_rows: bool,
    selected_identity: Option<ProcessIdentity>,
    selected_detail: Option<&ProcessDetail>,
    paused: bool,
    filter_changed: Callback<String>,
    sort_processes: Callback<ProcessSortKey>,
    previous: Callback<()>,
    next: Callback<()>,
    select_process: Callback<Option<ProcessIdentity>>,
    troubleshoot: Callback<ProcessIdentity>,
    reveal_selected: Callback<ProcessIdentity>,
    toggle: Callback<()>,
    refresh: Callback<()>,
) -> View {
    let needle = filter.trim().to_ascii_lowercase();
    let (display_rows, total, offset, limit) = if use_fixture_rows {
        #[cfg(feature = "validation")]
        {
            let rows = PROCESS_ROWS_258
                .into_iter()
                .filter(|process| {
                    needle.is_empty()
                        || process.name.to_ascii_lowercase().contains(&needle)
                        || process.pid.to_string().contains(&needle)
                        || process.status.to_ascii_lowercase().contains(&needle)
                })
                .map(|process| Arc::new(ProcessViewRow::from(process)))
                .collect::<Vec<_>>();
            let total = if needle.is_empty() { 450 } else { rows.len() };
            (rows, total, 0, PROCESS_PAGE_SIZE)
        }
        // A shipping build's knobs are compile-time `Live`/`None`/`false`, so
        // the fixture rows could never be reached.
        #[cfg(not(feature = "validation"))]
        (Vec::new(), 0, 0, PROCESS_PAGE_SIZE)
    } else if let Some(page) = process_page {
        (live_rows.to_vec(), page.total, page.offset, page.limit)
    } else {
        (Vec::new(), 0, 0, PROCESS_PAGE_SIZE)
    };
    let visible = display_rows.len().min(PROCESS_PAGE_SIZE);
    let selected = selected_identity.and_then(|identity| {
        display_rows
            .iter()
            .take(visible)
            .find(|process| identity.matches_observation(process.identity()))
            .map(Arc::clone)
    });
    // `narrow` drops the meters and moves the details pane under the table
    // before it would squeeze the process-name column away.
    let (narrow, _) = process_layout_metrics(window_width, pane_expanded, selected.is_some());
    // #194: rows are keyed by process identity, not by slot index. A
    // CPU-sorted page reorders on every live tick; with positional keys that
    // moved every row's contents into a different slot and re-rendered the
    // whole table every two seconds. With a keyed panel Reactor moves the
    // existing row, and an unchanged row compares equal and is skipped.
    let rows = display_rows
        .iter()
        .take(visible)
        .map(|process| {
            KeyedView::new(
                process.row_key(),
                View::component::<ProcessRowComponent>(ProcessRowInput {
                    palette,
                    narrow,
                    process: Arc::clone(process),
                    selected: selected_identity
                        .is_some_and(|identity| identity.matches_observation(process.identity())),
                    select_process: select_process.clone(),
                }),
            )
        })
        .collect::<Vec<_>>();

    let start = if total == 0 { 0 } else { offset + 1 };
    // The fixture arm is unreachable in a shipping build (its knobs are
    // compile-time defaults), so it needs no cfg of its own.
    let end = if use_fixture_rows && needle.is_empty() {
        (offset + limit).min(total)
    } else {
        offset.saturating_add(visible).min(total)
    };
    let mut summary = format!("Showing {start}–{end} of {total} processes");
    if loading && process_page.is_some() && !use_fixture_rows {
        summary.push_str(" · Refreshing…");
    }
    let meta = {
        let count = if needle.is_empty() {
            format!("{total} running")
        } else {
            format!("{total} matching")
        };
        let cadence = if paused {
            "paused"
        } else {
            "refreshes every 2 s"
        };
        // The Status column is gone, so a status sort (from the command
        // palette) names itself here.
        // It comes before the cadence so trimming never hides it, and it
        // says which way the order runs.
        let sorted = if sort_key == ProcessSortKey::Status {
            match sort_direction {
                ProcessSortDirection::Asc => " · sorted by status, ascending",
                ProcessSortDirection::Desc => " · sorted by status, descending",
            }
        } else {
            ""
        };
        TextBlock::new()
            .text(format!("{count}{sorted} · {cadence}"))
            .font_size(CAPTION)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::NoWrap)
            .text_trimming(TextTrimming::CharacterEllipsis)
    };

    let actions = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children((
            filter_field(palette, "Filter processes…")
                .width(if narrow { 180.0 } else { 240.0 })
                .text(filter)
                .on_text_changed(move |value: std::rc::Rc<str>| {
                    filter_changed.call(value.to_string());
                }),
            Button::new()
                .tone(palette, Tone::Secondary)
                .on_click(toggle)
                .automation_name(if paused { "Resume" } else { "Pause" })
                .content(fa_icon_label(
                    if paused { FaIcon::Play } else { FaIcon::Pause },
                    if paused { "Resume" } else { "Pause" },
                )),
            Button::new()
                .tone(palette, Tone::Secondary)
                .on_click(refresh.clone())
                .automation_name("Refresh processes")
                .content(fa_icon_label(FaIcon::Refresh, "Refresh")),
        ));

    let empty_message: View = if visible == 0 {
        let message = if let Some(error) = error {
            format!("Could not load processes: {error}")
        } else if loading && !use_fixture_rows {
            "Loading processes…".to_string()
        } else if !filter.trim().is_empty() {
            format!("No processes match “{}”.", filter.trim())
        } else {
            "No running processes were returned.".to_string()
        };
        Border::new()
            .height(180.0)
            .content(
                TextBlock::new()
                    .text(message)
                    .font_size(CAPTION)
                    .foreground(palette.muted)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center),
            )
            .into()
    } else {
        crate::widgets::chrome::empty_view()
    };
    let rows_view = Grid::new().children((
        // Pages are bounded to 100 rows. A keyed panel uses native MoveChild
        // reconciliation, keeping row controls, focus, and the enclosing
        // scroll viewer alive while CPU sorting reorders rows every tick.
        StackPanel::new()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .keyed_children(rows),
        empty_message,
    ));

    let table: View = StackPanel::new()
        .children((
            process_header(palette, narrow, sort_key, sort_direction, sort_processes),
            rows_view,
            process_pagination(
                palette,
                summary,
                offset > 0 && !loading,
                end < total && !loading,
                previous,
                next,
            ),
        ))
        .into();
    let detail = selected.as_ref().map(|process| {
        process_details(
            palette,
            narrow,
            process.as_ref(),
            selected_detail,
            troubleshoot,
            reveal_selected,
            select_process,
        )
    });
    // The table bleeds to the panel edges under the header's hairline; the
    // details open in a side pane separated by a hairline.
    //
    // The container keeps ONE shape per width whether or not a row is
    // selected: a different element type in the slot would make Reactor
    // remount the table and rebuild all 100 row components on every click
    // (and drop keyboard focus from the clicked row).
    let has_detail = detail.is_some();
    // `placed` wraps either one in a Border, so the slot's type is stable.
    let detail_content = detail.unwrap_or_else(crate::widgets::chrome::empty_view);
    let layout: View = if narrow {
        StackPanel::new()
            .children((table, placed(detail_content, 0, 0)))
            .into()
    } else {
        Grid::new()
            .columns([
                GridLength::Star(1.0),
                GridLength::Pixel(if has_detail { DETAILS_PANE_WIDTH } else { 0.0 }),
            ])
            .children((table, placed(detail_content, 1, 0)))
            .into()
    };
    // The banner slot is always present (and always a Border) for the same
    // reason; its bottom margin replaces the header's 16 px gap, which the
    // table otherwise cancels with a negative top margin.
    let stale_error: Option<View> = if visible > 0 {
        error.map(|error| {
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    crate::widgets::feedback::callout(
                        palette,
                        crate::widgets::feedback::Severity::Warning,
                        "Process refresh failed",
                        format!("{error} · showing the last successful page"),
                    ),
                    Button::new()
                        .grid_column(1)
                        .tone(palette, Tone::Secondary)
                        .is_enabled(!loading)
                        .on_click(refresh)
                        .content("Retry"),
                ))
                .into()
        })
    } else {
        None
    };
    let has_banner = stale_error.is_some();
    let banner_slot = Border::new()
        .margin(Thickness::new(
            0.0,
            0.0,
            0.0,
            if has_banner { 16.0 } else { 0.0 },
        ))
        .content(stale_error.unwrap_or_else(crate::widgets::chrome::empty_view));

    StackPanel::new()
        .children((
            page_header_with(palette, Page::Processes, meta, actions),
            banner_slot,
            Border::new()
                .margin(Thickness::new(
                    -PAGE_GUTTER,
                    if has_banner { 0.0 } else { -16.0 },
                    -PAGE_GUTTER,
                    -18.0,
                ))
                .content(layout),
        ))
        .into()
}

/// Column widths: name | PID | CPU | Memory | Threads. Figures get fixed,
/// generous widths so `127.9 MB` or `14.81 GB` never wraps.
pub(crate) fn process_columns(narrow: bool) -> [GridLength; 5] {
    if narrow {
        [
            GridLength::Star(1.0),
            GridLength::Pixel(64.0),
            GridLength::Pixel(68.0),
            GridLength::Pixel(96.0),
            GridLength::Pixel(92.0),
        ]
    } else {
        [
            GridLength::Star(1.0),
            GridLength::Pixel(76.0),
            GridLength::Pixel(150.0),
            GridLength::Pixel(220.0),
            GridLength::Pixel(96.0),
        ]
    }
}

const ROW_HEIGHT: f64 = 30.0;
const CELL_GAP: f64 = 10.0;

pub(crate) fn process_header(
    palette: Palette,
    narrow: bool,
    sort_key: ProcessSortKey,
    sort_direction: ProcessSortDirection,
    sort_processes: Callback<ProcessSortKey>,
) -> View {
    let cell = |label: &'static str, column: i32, key: ProcessSortKey, numeric: bool| {
        process_header_cell(
            palette,
            label,
            column,
            key,
            numeric,
            sort_key,
            sort_direction,
            sort_processes.clone(),
        )
    };
    table_header_strip(
        palette,
        Grid::new()
            .height(32.0)
            .margin(Thickness::xy(PAGE_GUTTER - CELL_GAP, 0.0))
            .columns(process_columns(narrow))
            .children((
                cell("Process", 0, ProcessSortKey::Name, false),
                cell("PID", 1, ProcessSortKey::Pid, true),
                // Narrow rows right-align these figures (no meters), so the
                // headers follow them.
                cell("CPU", 2, ProcessSortKey::CpuPercent, narrow),
                cell("Memory", 3, ProcessSortKey::MemoryMb, narrow),
                cell("Threads", 4, ProcessSortKey::ThreadCount, true),
            )),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn process_header_cell(
    palette: Palette,
    label: &'static str,
    column: i32,
    column_key: ProcessSortKey,
    numeric: bool,
    active_key: ProcessSortKey,
    direction: ProcessSortDirection,
    sort_processes: Callback<ProcessSortKey>,
) -> View {
    let active = column_key == active_key;
    let mut header_children: Vec<View> = vec![
        TextBlock::new()
            .text(label.to_uppercase())
            .font_size(LABEL)
            .font_weight(FontWeight::SEMI_BOLD)
            .character_spacing(60)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
    ];
    if active {
        header_children.push(
            FontIcon::new()
                .glyph(match direction {
                    ProcessSortDirection::Asc => "\u{E70E}",
                    ProcessSortDirection::Desc => "\u{E70D}",
                })
                .font_size(9.0)
                .vertical_alignment(VerticalAlignment::Center)
                .into(),
        );
    }
    let foreground = if active { palette.text } else { palette.muted };
    Button::new()
        .grid_column(column)
        .height(32.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(if numeric {
            HorizontalAlignment::Right
        } else {
            HorizontalAlignment::Left
        })
        .padding(Thickness::xy(CELL_GAP, 0.0))
        .resource_overrides(
            ResourceOverrides::new()
                .set("ButtonBackground", Color::transparent())
                .set("ButtonBackgroundPointerOver", palette.subtle_hover)
                .set("ButtonBackgroundPressed", palette.active)
                .set("ButtonForeground", foreground)
                .set("ButtonForegroundPointerOver", palette.text)
                .set("ButtonForegroundPressed", palette.text)
                .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                .set("ButtonPadding", Thickness::xy(CELL_GAP, 0.0))
                .set("ControlCornerRadius", CornerRadius::uniform(0.0)),
        )
        .automation_name(format!("Sort processes by {}", label.to_uppercase()))
        .on_click(move || {
            sort_processes.call(column_key);
        })
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(4.0)
                .vertical_alignment(VerticalAlignment::Center)
                .children(header_children),
        )
        .into()
}

/// A right-aligned, monospace, never-wrapping figure.
fn figure(palette: Palette, text: impl AsRef<str>, muted: bool) -> TextBlock {
    TextBlock::new()
        .text(text)
        .font_family(MONOSPACE_FONT)
        .font_size(CAPTION)
        .foreground(if muted { palette.muted } else { palette.text })
        .text_wrapping(TextWrapping::NoWrap)
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Center)
}

/// A 4 px meter in the series colour on the track colour.
fn meter(palette: Palette, percent: f64) -> View {
    let filled = percent.clamp(0.0, 100.0).max(0.5);
    Border::new()
        .height(4.0)
        .background(palette.track)
        .corner_radius(2.0)
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            Grid::new()
                .columns([
                    GridLength::Star(filled),
                    GridLength::Star((100.0 - filled).max(0.0)),
                ])
                .children((Border::new()
                    .height(4.0)
                    .background(palette.series)
                    .corner_radius(2.0),)),
        )
        .into()
}

pub(crate) fn process_row(
    palette: Palette,
    narrow: bool,
    process: &ProcessViewRow,
    selected: bool,
    select_process: Callback<Option<ProcessIdentity>>,
) -> View {
    let identity = process.identity();
    // Every row used to say "Running" in its own column. A process in any
    // other state keeps that state visible as a muted suffix on its name.
    let unusual_status = !process.status.is_empty()
        && !process.status.eq_ignore_ascii_case("running")
        && !process.status.eq_ignore_ascii_case("run");
    // A Grid, not a horizontal StackPanel: the panel would measure the name
    // with infinite width, so it could never ellipsise and a long name would
    // push the status suffix out of the cell.
    let name: View = Grid::new()
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(6.0)
        .margin(Thickness::xy(CELL_GAP, 0.0))
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            TextBlock::new()
                .text(process.name.clone())
                .font_size(BODY)
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .foreground(palette.text)
                .text_wrapping(TextWrapping::NoWrap)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .grid_column(1)
                .text(if unusual_status {
                    process.status.clone()
                } else {
                    String::new()
                })
                .font_size(CAPTION)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::NoWrap)
                .vertical_alignment(VerticalAlignment::Center),
        ))
        .into();
    let cpu: View = if narrow {
        figure(palette, format!("{:.1}%", process.cpu), false)
            .grid_column(2)
            .margin(Thickness::xy(CELL_GAP, 0.0))
            .into()
    } else {
        Grid::new()
            .grid_column(2)
            .margin(Thickness::xy(CELL_GAP, 0.0))
            .columns([GridLength::Pixel(44.0), GridLength::Star(1.0)])
            .column_spacing(10.0)
            .children((
                figure(palette, format!("{:.1}%", process.cpu), false),
                Border::new()
                    .grid_column(1)
                    .content(meter(palette, process.cpu)),
            ))
            .into()
    };
    let memory: View = if narrow {
        figure(palette, process.memory.clone(), false)
            .grid_column(3)
            .margin(Thickness::xy(CELL_GAP, 0.0))
            .into()
    } else {
        Grid::new()
            .grid_column(3)
            .margin(Thickness::xy(CELL_GAP, 0.0))
            .columns([
                GridLength::Pixel(72.0),
                GridLength::Star(1.0),
                GridLength::Pixel(42.0),
            ])
            .column_spacing(10.0)
            .children((
                figure(palette, process.memory.clone(), false),
                Border::new()
                    .grid_column(1)
                    .content(meter(palette, process.memory_percent)),
                figure(palette, format!("{:.1}%", process.memory_percent), true).grid_column(2),
            ))
            .into()
    };
    let row = Grid::new()
        .height(ROW_HEIGHT)
        .margin(Thickness::xy(PAGE_GUTTER - CELL_GAP, 0.0))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .columns(process_columns(narrow))
        .children((
            name,
            figure(palette, process.pid.to_string(), true)
                .grid_column(1)
                .margin(Thickness::xy(CELL_GAP, 0.0)),
            cpu,
            memory,
            figure(palette, process.threads.to_string(), true)
                .grid_column(4)
                .margin(Thickness::xy(CELL_GAP, 0.0)),
        ));

    Border::new()
        .height(ROW_HEIGHT)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .background(if selected {
            palette.selected
        } else {
            Color::transparent()
        })
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(
            Button::new()
                .height(ROW_HEIGHT)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .padding(Thickness::uniform(0.0))
                .resource_overrides(
                    ResourceOverrides::new()
                        .set("ButtonBackground", Color::transparent())
                        .set("ButtonBackgroundPointerOver", palette.subtle_hover)
                        .set("ButtonBackgroundPressed", palette.active)
                        .set("ButtonForeground", palette.text)
                        .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                        .set("ButtonPadding", Thickness::uniform(0.0))
                        .set("ControlCornerRadius", CornerRadius::uniform(0.0)),
                )
                .automation_name(format!("{} PID {}", process.name, process.pid))
                .on_click(move || {
                    select_process.call(Some(identity));
                })
                .content(row),
        )
        .into()
}

pub(crate) fn process_pagination(
    palette: Palette,
    summary: String,
    can_previous: bool,
    can_next: bool,
    previous: Callback<()>,
    next: Callback<()>,
) -> View {
    Border::new()
        .padding(Thickness::new(PAGE_GUTTER, 8.0, 14.0, 8.0))
        .content(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
                .column_spacing(6.0)
                .children((
                    TextBlock::new()
                        .text(summary)
                        .font_size(CAPTION)
                        .foreground(palette.muted)
                        .text_trimming(TextTrimming::CharacterEllipsis)
                        .vertical_alignment(VerticalAlignment::Center),
                    Button::new()
                        .grid_column(1)
                        .tone(palette, Tone::Secondary)
                        .min_height(26.0)
                        .height(26.0)
                        .is_enabled(can_previous)
                        .on_click(previous)
                        .content("Previous"),
                    Button::new()
                        .grid_column(2)
                        .tone(palette, Tone::Secondary)
                        .min_height(26.0)
                        .height(26.0)
                        .is_enabled(can_next)
                        .on_click(next)
                        .content("Next"),
                )),
        )
        .into()
}

fn detail_fact(
    palette: Palette,
    label: &'static str,
    value: String,
    column: i32,
    row: i32,
) -> View {
    StackPanel::new()
        .grid_column(column)
        .grid_row(row)
        .spacing(2.0)
        .children((
            TextBlock::new()
                .text(label)
                .font_size(LABEL)
                .foreground(palette.muted),
            TextBlock::new()
                .text(value)
                .font_size(BODY)
                .text_wrapping(TextWrapping::NoWrap)
                .text_trimming(TextTrimming::CharacterEllipsis),
        ))
        .into()
}

fn format_cpu_time(secs: u64) -> String {
    format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
}

pub(crate) fn process_details(
    palette: Palette,
    stacked: bool,
    process: &ProcessViewRow,
    detail: Option<&ProcessDetail>,
    troubleshoot: Callback<ProcessIdentity>,
    reveal: Callback<ProcessIdentity>,
    select_process: Callback<Option<ProcessIdentity>>,
) -> View {
    let selected_process = process.identity();
    let detail = detail.filter(|d| {
        d.image_path.is_none() || d.matches(selected_process.pid, selected_process.start_time)
    });
    let image_path = detail
        .and_then(|detail| detail.image_path.as_deref())
        .filter(|path| reveal_target_is_safe(path));
    let path_section: View = match detail.and_then(|detail| detail.image_path.as_deref()) {
        Some(path) => {
            let mut children: Vec<View> = vec![
                section_label(palette, "Path").into(),
                TextBlock::new()
                    .text(path)
                    .font_family(MONOSPACE_FONT)
                    .font_size(CAPTION)
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(true)
                    .into(),
            ];
            if image_path.is_some() {
                children.push(
                    Button::new()
                        .tone(palette, Tone::Secondary)
                        .horizontal_alignment(HorizontalAlignment::Left)
                        .margin(Thickness::new(0.0, 4.0, 0.0, 0.0))
                        .on_click(move || {
                            reveal.call(selected_process);
                        })
                        .automation_name("Open file location")
                        .content(fa_icon_label(
                            FaIcon::ArrowUpRightFromSquare,
                            "Open file location",
                        ))
                        .into(),
                );
            }
            Border::new()
                .padding(Thickness::xy(0.0, 12.0))
                .border_brush(palette.border)
                .border_thickness(Thickness::new(0.0, 1.0, 0.0, 1.0))
                .content(StackPanel::new().spacing(6.0).children(children))
                .into()
        }
        None => crate::widgets::chrome::empty_view(),
    };
    let footnote = match detail {
        Some(detail) if detail.access_denied => {
            "Windows refused to open this process: it is a system or elevated process, so its path, owner and elevation are not shown."
        }
        Some(detail) if detail.image_path.is_none() => {
            "Program location unavailable. The process may have exited or changed. Select a current row to try again."
        }
        Some(_) => {
            "Owner, architecture and elevation are omitted when Windows does not expose them without an additional privileged query."
        }
        None => "Looking up the program file…",
    };
    let facts = Grid::new()
        .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
        .rows([GridLength::Auto; 4])
        .column_spacing(16.0)
        .row_spacing(14.0)
        .children((
            detail_fact(palette, "CPU", format!("{:.1}%", process.cpu), 0, 0),
            detail_fact(
                palette,
                "CPU time",
                format_cpu_time(process.cpu_time_secs),
                1,
                0,
            ),
            detail_fact(
                palette,
                "Memory",
                format!("{} ({:.1}%)", process.memory, process.memory_percent),
                0,
                1,
            ),
            detail_fact(
                palette,
                "Virtual memory",
                process.virtual_memory.clone(),
                1,
                1,
            ),
            detail_fact(palette, "Threads", process.threads.to_string(), 0, 2),
            detail_fact(palette, "Handles", process.handles.to_string(), 1, 2),
            detail_fact(palette, "Read", process.read.clone(), 0, 3),
            detail_fact(palette, "Written", process.written.clone(), 1, 3),
        ));
    Border::new()
        .padding(Thickness::new(PAGE_GUTTER, 16.0, 16.0, 16.0))
        .border_brush(palette.border)
        .border_thickness(if stacked {
            Thickness::new(0.0, 1.0, 0.0, 0.0)
        } else {
            Thickness::new(1.0, 0.0, 0.0, 0.0)
        })
        .automation_name(format!("Details for {}", process.name))
        .content(
            StackPanel::new().spacing(16.0).children((
                Grid::new()
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(8.0)
                    .children((
                        StackPanel::new().spacing(2.0).children((
                            TextBlock::new()
                                .text(process.name.clone())
                                .font_size(SECTION)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .text_trimming(TextTrimming::CharacterEllipsis)
                                .automation_heading_level(AutomationHeadingLevel::Level2),
                            TextBlock::new()
                                .text(format!("PID {}", process.pid))
                                .font_family(MONOSPACE_FONT)
                                .font_size(CAPTION)
                                .foreground(palette.muted),
                        )),
                        Button::new()
                            .grid_column(1)
                            .width(28.0)
                            .tone_sized(palette, Tone::Icon, 28.0)
                            .vertical_alignment(VerticalAlignment::Top)
                            .automation_name("Close process details")
                            .on_click(move || {
                                select_process.call(None);
                            })
                            .content(icons::path(FaIcon::Xmark)),
                    )),
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .automation_name("Troubleshoot this app")
                    .content("Troubleshoot this app")
                    .on_click(move || troubleshoot.call(selected_process)),
                path_section,
                facts,
                TextBlock::new()
                    .text(footnote)
                    .font_size(LABEL)
                    .foreground(palette.muted)
                    .text_wrapping(TextWrapping::Wrap),
            )),
        )
        .into()
}
