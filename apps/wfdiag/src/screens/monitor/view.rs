//! The Monitor page.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::message::Message;
use crate::app::screen::ShellEnv;
use crate::app::shell_msg::ShellMsg;
use crate::app::state::{MonitorHistory, MonitorMetric, Page};
use crate::screens::monitor::state::{MonitorMsg, MonitorScreen};
use crate::widgets::badges::dot_status_pill;
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::cards::{MetricChart, metric_card};
use crate::widgets::chrome::{fa_icon_label, page_header_with, section_label};
use crate::widgets::icons::FaIcon;
use crate::widgets::palette_colors::Palette;
use crate::widgets::table::{table_cell, table_header, table_header_strip};
use crate::widgets::typography::{CAPTION, CARD_RADIUS, MONOSPACE_FONT, PAGE_GUTTER};
use wfdiag_app::ports::monitor::NetworkConnection;
use wfdiag_native_projection::render::short_accelerator_name;
use wfdiag_native_projection::render::{
    MONITOR_GRAPH_HEIGHT, MONITOR_GRAPH_PATH_COUNT, MONITOR_GRAPH_WIDTH, monitor_graph_geometry,
};
use wfdiag_ui_core::SystemStats;
use windows_reactor::*;

/// Where the projection draws a zero value inside its 72-unit-high box, and
/// how much of the box a full-scale value spans (`monitor_graph_points`).
const GRAPH_BASELINE: f64 = 68.0;
const GRAPH_SPAN: f64 = MONITOR_GRAPH_HEIGHT - 12.0;

/// The chart: the projection's area + line paths stretched to the space the
/// card gives them, gridlines at 25/50/75 % of the scale drawn *outside* the
/// stretched box (so they stay one pixel thick), and a small value scale on
/// the right.
pub(crate) fn monitor_chart(
    palette: Palette,
    series: &[f64],
    max: f64,
    scale: &[String; 3],
) -> View {
    let geometry = monitor_graph_geometry(series, max);
    let graph_paths: [PathIcon; MONITOR_GRAPH_PATH_COUNT] = [
        PathIcon::new()
            .data(geometry.area)
            .width(MONITOR_GRAPH_WIDTH)
            .height(MONITOR_GRAPH_HEIGHT)
            .opacity(0.14),
        PathIcon::new()
            .data(geometry.ribbon)
            .width(MONITOR_GRAPH_WIDTH)
            .height(MONITOR_GRAPH_HEIGHT),
    ];
    let plot = Viewbox::new().stretch(Stretch::Fill).content(
        // A disabled, transparent Button is the one host whose foreground
        // the PathIcons inherit, which is how the series colour reaches them.
        Button::new()
            .width(MONITOR_GRAPH_WIDTH)
            .height(MONITOR_GRAPH_HEIGHT)
            .is_enabled(false)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .vertical_content_alignment(VerticalAlignment::Stretch)
            .padding(Thickness::uniform(0.0))
            .resource_overrides(
                ResourceOverrides::new()
                    .set("ButtonBackground", Color::transparent())
                    .set("ButtonBackgroundDisabled", Color::transparent())
                    .set("ButtonForeground", palette.series)
                    .set("ButtonForegroundDisabled", palette.series)
                    .set("ButtonBorderThemeThickness", Thickness::uniform(0.0))
                    .set("ButtonPadding", Thickness::uniform(0.0))
                    .set("ControlCornerRadius", CornerRadius::uniform(0.0)),
            )
            .content(
                Canvas::new()
                    .width(MONITOR_GRAPH_WIDTH)
                    .height(MONITOR_GRAPH_HEIGHT)
                    .children(graph_paths.map(View::from)),
            ),
    );
    // Rows share the graph's vertical proportions: headroom above full
    // scale, four quarter bands, and the strip below zero.
    let quarter = GRAPH_SPAN / 4.0;
    let rows = [
        GridLength::Star(GRAPH_BASELINE - GRAPH_SPAN),
        GridLength::Star(quarter),
        GridLength::Star(quarter),
        GridLength::Star(quarter),
        GridLength::Star(quarter),
        GridLength::Star(MONITOR_GRAPH_HEIGHT - GRAPH_BASELINE),
    ];
    let gridlines = Grid::new().rows(rows).children(
        [2, 3, 4]
            .into_iter()
            .map(|row| {
                Border::new()
                    .grid_row(row)
                    .border_brush(palette.grid_line)
                    .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                    .into()
            })
            .collect::<Vec<View>>(),
    );
    let scale_label = |text: &str, row: i32, alignment: VerticalAlignment, margin: Thickness| {
        TextBlock::new()
            .grid_row(row)
            .text(text)
            .font_family(MONOSPACE_FONT)
            .font_size(10.0)
            .foreground(palette.muted)
            .margin(margin)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(alignment)
    };
    let scale_view = Grid::new().grid_column(1).rows(rows).children((
        scale_label(
            &scale[0],
            1,
            VerticalAlignment::Top,
            Thickness::new(0.0, -7.0, 0.0, 0.0),
        ),
        scale_label(
            &scale[1],
            3,
            VerticalAlignment::Top,
            Thickness::new(0.0, -7.0, 0.0, 0.0),
        ),
        scale_label(
            &scale[2],
            4,
            VerticalAlignment::Bottom,
            Thickness::new(0.0, 0.0, 0.0, -7.0),
        ),
    ));
    Grid::new()
        .min_height(64.0)
        .columns([GridLength::Star(1.0), GridLength::Pixel(30.0)])
        .column_spacing(8.0)
        .children((Grid::new().children((gridlines, plot)), scale_view))
        .into()
}

pub(crate) fn monitor_axis_label(
    palette: Palette,
    label: &str,
    column: i32,
    alignment: HorizontalAlignment,
) -> View {
    TextBlock::new()
        .text(label)
        .grid_column(column)
        .font_family(MONOSPACE_FONT)
        .font_size(10.0)
        .foreground(palette.muted)
        .horizontal_alignment(alignment)
        .into()
}

/// The `-60s … now` time axis under a chart, inset to clear the value scale.
pub(crate) fn monitor_axis(palette: Palette, labels: &[String; 5]) -> View {
    Grid::new()
        .margin(Thickness::new(0.0, 0.0, 38.0, 0.0))
        .columns([
            GridLength::Auto,
            GridLength::Star(1.0),
            GridLength::Auto,
            GridLength::Star(1.0),
            GridLength::Auto,
            GridLength::Star(1.0),
            GridLength::Auto,
            GridLength::Star(1.0),
            GridLength::Auto,
        ])
        .children((
            monitor_axis_label(palette, &labels[0], 0, HorizontalAlignment::Left),
            monitor_axis_label(palette, &labels[1], 2, HorizontalAlignment::Center),
            monitor_axis_label(palette, &labels[2], 4, HorizontalAlignment::Center),
            monitor_axis_label(palette, &labels[3], 6, HorizontalAlignment::Center),
            monitor_axis_label(palette, &labels[4], 8, HorizontalAlignment::Right),
        ))
        .into()
}

pub(crate) fn monitor_action_button(
    palette: Palette,
    icon: FaIcon,
    label: &'static str,
    action: Callback<()>,
) -> View {
    Button::new()
        .tone(palette, Tone::Secondary)
        .on_click(action)
        .automation_name(label)
        .content(fa_icon_label(icon, label))
        .into()
}

/// The header's live-state pill.
///
/// `failed` wins over everything: a green "Live" pill beside a "telemetry
/// stopped" callout would contradict it. `had_sample` tells a feed that
/// stopped mid-session from one that never produced a sample.
pub(crate) fn monitor_status_pill(
    palette: Palette,
    paused: bool,
    failed: bool,
    had_sample: bool,
) -> View {
    if failed {
        dot_status_pill(
            if had_sample { "Stopped" } else { "Unavailable" },
            palette.err,
            palette.err,
            palette.err_bg,
        )
    } else if paused {
        dot_status_pill("Paused", palette.warn, palette.warn, palette.warn_bg)
    } else {
        dot_status_pill("Live · sampling", palette.ok, palette.ok, palette.ok_bg)
    }
}

/// One `Label value` fact in the strip under the header.
fn fact(
    palette: Palette,
    label: &'static str,
    value: String,
    column: i32,
    row: i32,
    mono: bool,
) -> View {
    let value_block = TextBlock::new()
        .text(value.clone())
        .font_size(CAPTION)
        .text_wrapping(TextWrapping::NoWrap)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .vertical_alignment(VerticalAlignment::Center);
    let value_block = if mono {
        value_block.font_family(MONOSPACE_FONT)
    } else {
        value_block
    };
    View::from(
        StackPanel::new()
            .grid_column(column)
            .grid_row(row)
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                TextBlock::new()
                    .text(label)
                    .font_size(CAPTION)
                    .foreground(palette.muted)
                    .vertical_alignment(VerticalAlignment::Center),
                value_block,
            )),
    )
    .tooltip(format!("{label}: {value}"))
}

/// The hardware facts strip that replaced the run-on summary sentence.
fn facts_strip(palette: Palette, narrow: bool, stats: Option<&SystemStats>) -> View {
    let content: View = match stats {
        None => TextBlock::new()
            .text("Waiting for the first native telemetry sample…")
            .font_size(CAPTION)
            .foreground(palette.muted)
            .into(),
        Some(stats) => {
            let mut facts: Vec<(&'static str, String, bool)> = vec![
                ("Threads", stats.per_cpu_utilization.len().to_string(), true),
                ("Memory", format!("{:.1} GB", stats.memory_total_gb), true),
            ];
            if stats.gpu_available {
                facts.push((
                    "GPU",
                    stats
                        .gpu_name
                        .as_deref()
                        .map_or_else(|| "Present".to_string(), short_accelerator_name),
                    false,
                ));
            }
            if stats.npu_available {
                facts.push((
                    "NPU",
                    stats
                        .npu_name
                        .as_deref()
                        .map_or_else(|| "Present".to_string(), short_accelerator_name),
                    false,
                ));
            }
            let per_row = if narrow { 2 } else { facts.len().max(1) };
            let row_count = facts.len().div_ceil(per_row).max(1);
            Grid::new()
                .columns(vec![GridLength::Auto; per_row])
                .rows(vec![GridLength::Auto; row_count])
                .column_spacing(28.0)
                .row_spacing(6.0)
                .children(
                    facts
                        .into_iter()
                        .enumerate()
                        .map(|(index, (label, value, mono))| {
                            fact(
                                palette,
                                label,
                                value,
                                (index % per_row) as i32,
                                (index / per_row) as i32,
                                mono,
                            )
                        })
                        .collect::<Vec<View>>(),
                )
                .into()
        }
    };
    Border::new()
        .margin(Thickness::new(-PAGE_GUTTER, -16.0, -PAGE_GUTTER, 16.0))
        .padding(Thickness::xy(PAGE_GUTTER, 9.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(content)
        .into()
}

/// How many card columns fit the content area, and how tall each card is so
/// the grid fills the window's height (never below a readable minimum).
fn metric_grid_metrics(
    window: WindowSize,
    pane_expanded: bool,
    narrow: bool,
    card_count: usize,
) -> (usize, f64) {
    let rail = if pane_expanded { 216.0 } else { 52.0 };
    let content_width = window.width - rail - 8.0 - 2.0 * PAGE_GUTTER - 2.0;
    let columns = if content_width >= 900.0 {
        3
    } else if content_width >= 560.0 {
        2
    } else {
        1
    };
    let rows = card_count.div_ceil(columns).max(1);
    // Title bar 40, status bar 28, panel border 2, header 53 + 16, facts
    // strip (one line wide, two narrow) + 16, recorder controls,
    // connections header and room for the first two rows after Load.
    // Shorter windows scroll instead of shrinking a chart below 200px.
    let chrome = if narrow { 584.0 } else { 540.0 };
    let available = (window.height - chrome - 12.0 * (rows as f64 - 1.0)).max(0.0);
    let height = (available / rows as f64).clamp(200.0, 420.0);
    (columns, height)
}

impl MonitorScreen {
    /// Paint the page from the screen's own state plus the chrome's env.
    pub(crate) fn view(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let mut panels: Vec<View> = vec![];
        if let Some(link) = &self.visit {
            panels.push(
                Button::new()
                    .tone(env.palette, Tone::Secondary)
                    .automation_name(link.return_label())
                    .content(link.return_label())
                    .element_ref(&self.return_focus)
                    .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
                    .is_enabled(!env.scan.busy)
                    .on_click(vc.message(Message::Monitor(MonitorMsg::ReturnToCase(link.clone()))))
                    .into(),
            );
        }
        let performance = self.recording_panel(env, vc);
        let connection = self.dropout_panel(env, vc);
        if self.visit.as_ref().is_some_and(|link| {
            link.recorder() == wfdiag_app::domain::recording_link::Recorder::Connection
        }) {
            panels.extend([connection, performance]);
        } else {
            panels.extend([performance, connection]);
        }
        monitor_page(
            env.palette,
            env.narrow,
            env.window_size,
            env.pane_expanded,
            self.paused,
            self.error.as_deref(),
            self.stats.as_ref(),
            &self.history,
            vc.message(Message::Monitor(MonitorMsg::ToggleMonitoring)),
            vc.message(Message::Shell(ShellMsg::Refresh)),
            self.network_connections.as_deref(),
            self.network_loading,
            vc.message(Message::Monitor(MonitorMsg::RequestNetworkConnections)),
            StackPanel::new().children(panels).into(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn monitor_page(
    palette: Palette,
    narrow: bool,
    window: WindowSize,
    pane_expanded: bool,
    paused: bool,
    error: Option<&str>,
    stats: Option<&SystemStats>,
    history: &MonitorHistory,
    toggle: Callback<()>,
    refresh: Callback<()>,
    connections: Option<&[NetworkConnection]>,
    connections_loading: bool,
    load_connections: Callback<()>,
    recording_panel: View,
) -> View {
    let actions = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children((
            monitor_action_button(
                palette,
                if paused { FaIcon::Play } else { FaIcon::Pause },
                if paused { "Resume" } else { "Pause" },
                toggle,
            ),
            monitor_action_button(palette, FaIcon::Refresh, "Refresh", refresh.clone()),
        ));
    // (label, hint, hint tooltip, value, unit, series, max, shown)
    let unavailable = || "—".to_string();
    let waiting = || "Waiting for sample".to_string();
    let (
        cpu_hint,
        cpu_value,
        memory_hint,
        memory_value,
        storage_value,
        network_hint,
        network_value,
    ) = match stats {
        Some(stats) => (
            format!("{:.2} GHz", stats.cpu_frequency as f64 / 1000.0),
            format!("{:.1}", stats.cpu_utilization),
            format!(
                "{:.1} / {:.1} GB used",
                stats.memory_used_gb, stats.memory_total_gb
            ),
            format!("{:.1}", stats.memory_utilization),
            format!("{:.1}", stats.storage_used_percent),
            format!(
                "↑ {:.2} · ↓ {:.2} MB/s",
                stats.network_upload_kb / 1024.0,
                stats.network_download_kb / 1024.0
            ),
            format!(
                "{:.2}",
                (stats.network_upload_kb + stats.network_download_kb) / 1024.0
            ),
        ),
        None => (
            waiting(),
            unavailable(),
            waiting(),
            unavailable(),
            unavailable(),
            "Up + down throughput".to_string(),
            unavailable(),
        ),
    };
    let accelerator = |available: bool,
                       name: Option<&String>,
                       used_mb: f64,
                       total_mb: f64,
                       utilization: Option<f32>,
                       fallback: &str|
     -> (String, Option<String>, String) {
        if !available {
            return (waiting(), None, unavailable());
        }
        let full = name.cloned().unwrap_or_else(|| fallback.to_string());
        let hint = if total_mb > 0.0 {
            format!("{:.2} / {:.2} GB", used_mb / 1024.0, total_mb / 1024.0)
        } else {
            short_accelerator_name(&full)
        };
        (
            hint,
            Some(full),
            format!("{:.1}", f64::from(utilization.unwrap_or_default())),
        )
    };
    let (gpu_hint, gpu_full, gpu_value, show_gpu) = match stats {
        Some(stats) => {
            let (hint, full, value) = accelerator(
                stats.gpu_available,
                stats.gpu_name.as_ref(),
                stats.gpu_memory_used_mb,
                stats.gpu_memory_total_mb,
                stats.gpu_utilization,
                "Graphics adapter",
            );
            (hint, full, value, stats.gpu_available)
        }
        None => (waiting(), None, unavailable(), true),
    };
    let (npu_hint, npu_full, npu_value, show_npu) = match stats {
        Some(stats) => {
            let (hint, full, value) = accelerator(
                stats.npu_available,
                stats.npu_name.as_ref(),
                stats.npu_memory_used_mb,
                stats.npu_memory_total_mb,
                stats.npu_utilization,
                "Neural processing unit",
            );
            (hint, full, value, stats.npu_available)
        }
        None => (waiting(), None, unavailable(), true),
    };

    let cpu_series = history.series(MonitorMetric::Cpu);
    let time_labels = history.time_labels();
    let memory_series = history.series(MonitorMetric::Memory);
    let storage_series = history.series(MonitorMetric::Storage);
    let network_series = history.series(MonitorMetric::Network);
    let gpu_series = history.series(MonitorMetric::Gpu);
    let npu_series = history.series(MonitorMetric::Npu);
    let network_max = network_series
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .fold(2.0_f64, f64::max)
        * 1.2;
    let percent_scale = || ["100".to_string(), "50".to_string(), "0".to_string()];
    let network_scale = [
        format!("{network_max:.1}"),
        format!("{:.1}", network_max / 2.0),
        "0".to_string(),
    ];

    let card_count = 4 + usize::from(show_gpu) + usize::from(show_npu);
    let (column_count, card_height) =
        metric_grid_metrics(window, pane_expanded, narrow, card_count);

    let mut cards = vec![
        (
            "cpu",
            metric_card(
                palette,
                "CPU",
                &cpu_hint,
                None,
                &cpu_value,
                "%",
                MetricChart {
                    series: &cpu_series,
                    max: 100.0,
                    time_labels: &time_labels,
                    scale: percent_scale(),
                },
                card_height,
            ),
        ),
        (
            "memory",
            metric_card(
                palette,
                "Memory",
                &memory_hint,
                None,
                &memory_value,
                "%",
                MetricChart {
                    series: &memory_series,
                    max: 100.0,
                    time_labels: &time_labels,
                    scale: percent_scale(),
                },
                card_height,
            ),
        ),
        (
            "storage",
            metric_card(
                palette,
                "Storage",
                "Provisioned storage capacity used",
                None,
                &storage_value,
                "%",
                MetricChart {
                    series: &storage_series,
                    max: 100.0,
                    time_labels: &time_labels,
                    scale: percent_scale(),
                },
                card_height,
            ),
        ),
        (
            "network",
            metric_card(
                palette,
                "Network",
                &network_hint,
                None,
                &network_value,
                "MB/s",
                MetricChart {
                    series: &network_series,
                    max: network_max,
                    time_labels: &time_labels,
                    scale: network_scale,
                },
                card_height,
            ),
        ),
    ];
    if show_gpu {
        cards.push((
            "gpu",
            metric_card(
                palette,
                "GPU",
                &gpu_hint,
                gpu_full.as_deref(),
                &gpu_value,
                "%",
                MetricChart {
                    series: &gpu_series,
                    max: 100.0,
                    time_labels: &time_labels,
                    scale: percent_scale(),
                },
                card_height,
            ),
        ));
    }
    if show_npu {
        cards.push((
            "npu",
            metric_card(
                palette,
                "NPU",
                &npu_hint,
                npu_full.as_deref(),
                &npu_value,
                "%",
                MetricChart {
                    series: &npu_series,
                    max: 100.0,
                    time_labels: &time_labels,
                    scale: percent_scale(),
                },
                card_height,
            ),
        ));
    }
    let metrics: View = {
        let row_count = cards.len().div_ceil(column_count).max(1);
        Grid::new()
            .columns(vec![GridLength::Star(1.0); column_count])
            .rows(vec![GridLength::Auto; row_count])
            .column_spacing(12.0)
            .row_spacing(12.0)
            .keyed_children(cards.into_iter().enumerate().map(|(index, (key, card))| {
                KeyedView::new(
                    key,
                    Border::new()
                        .grid_column((index % column_count) as i32)
                        .grid_row((index / column_count) as i32)
                        .content(card),
                )
            }))
            .into()
    };

    let connections_card: View = {
        let header = Grid::new()
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(12.0)
            .children((
                StackPanel::new().spacing(3.0).children((
                    section_label(palette, "Network connections").foreground(palette.secondary),
                    TextBlock::new()
                        .text(match connections {
                            None => "Press Load to capture the current TCP connection table."
                                .to_string(),
                            Some([]) => "No TCP connections found.".to_string(),
                            Some(list) if list.len() > 10 => {
                                format!("Showing 10 of {} TCP connections", list.len())
                            }
                            Some(list) => format!("{} TCP connections", list.len()),
                        })
                        .font_size(CAPTION)
                        .foreground(palette.muted)
                        .text_trimming(TextTrimming::CharacterEllipsis),
                )),
                Button::new()
                    .grid_column(1)
                    .tone(palette, Tone::Secondary)
                    .is_enabled(!connections_loading)
                    .on_click(load_connections)
                    // The UIA suite invokes this button by the name "Load".
                    .automation_name(if connections_loading {
                        "Loading"
                    } else if connections.is_some() {
                        "Reload"
                    } else {
                        "Load"
                    })
                    .content(if connections_loading {
                        fa_icon_label(FaIcon::Refresh, "Loading…")
                    } else if connections.is_some() {
                        fa_icon_label(FaIcon::Refresh, "Reload")
                    } else {
                        fa_icon_label(FaIcon::Refresh, "Load")
                    }),
            ));
        let mut children: Vec<View> = vec![
            Border::new()
                .padding(Thickness::new(16.0, 12.0, 12.0, 12.0))
                .content(header)
                .into(),
        ];
        if let Some(list) = connections.filter(|list| !list.is_empty()) {
            children.push(table_header_strip(
                palette,
                Grid::new()
                    .min_height(30.0)
                    .margin(Thickness::xy(6.0, 0.0))
                    .columns(network_connection_columns(narrow))
                    .children((
                        table_header("Protocol", 0).foreground(palette.muted),
                        table_header("Local address", 1).foreground(palette.muted),
                        table_header("Remote address", 2).foreground(palette.muted),
                        table_header("State", 3).foreground(palette.muted),
                    )),
            ));
            let rows: Vec<KeyedView> = list
                .iter()
                .take(10)
                .enumerate()
                .map(|(index, connection)| {
                    KeyedView::new(
                        format!(
                            "{index}:{}:{}:{}:{}",
                            connection.protocol,
                            connection.local_addr,
                            connection.remote_addr,
                            connection.status
                        ),
                        Border::new()
                            .height(30.0)
                            .padding(Thickness::xy(6.0, 0.0))
                            .border_brush(palette.border)
                            .border_thickness(Thickness::new(
                                0.0,
                                0.0,
                                0.0,
                                if index + 1 == list.len().min(10) {
                                    0.0
                                } else {
                                    1.0
                                },
                            ))
                            .content(
                                Grid::new()
                                    .columns(network_connection_columns(narrow))
                                    .children((
                                        table_cell(connection.protocol.clone(), 0),
                                        table_cell(connection.local_addr.clone(), 1)
                                            .font_family(MONOSPACE_FONT),
                                        table_cell(connection.remote_addr.clone(), 2)
                                            .font_family(MONOSPACE_FONT),
                                        table_cell(connection.status.clone(), 3)
                                            .foreground(palette.muted),
                                    )),
                            ),
                    )
                })
                .collect();
            children.push(StackPanel::new().keyed_children(rows).into());
        }
        Border::new()
            .background(palette.card)
            .border_brush(palette.border)
            .border_thickness(1.0)
            .corner_radius(CARD_RADIUS)
            .content(StackPanel::new().children(children))
            .into()
    };
    let error_notice: Option<View> = error.map(|error| {
        Grid::new()
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(10.0)
            .children((
                crate::widgets::feedback::callout(
                    palette,
                    crate::widgets::feedback::Severity::Error,
                    if stats.is_some() {
                        "Live telemetry stopped"
                    } else {
                        "Live telemetry unavailable"
                    },
                    if stats.is_some() {
                        format!("{error} · showing the last successful sample")
                    } else {
                        error.to_string()
                    },
                ),
                Button::new()
                    .grid_column(1)
                    .tone(palette, Tone::Secondary)
                    .on_click(refresh)
                    .automation_name("Retry live monitoring")
                    .content("Retry"),
            ))
            .into()
    });
    let mut page_children: Vec<View> = vec![
        page_header_with(
            palette,
            Page::Monitor,
            monitor_status_pill(palette, paused, error.is_some(), stats.is_some()),
            actions,
        ),
        facts_strip(palette, narrow, stats),
        recording_panel,
    ];
    if let Some(notice) = error_notice {
        page_children.push(
            Border::new()
                .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
                .content(notice)
                .into(),
        );
    }
    page_children.push(metrics);
    page_children.push(
        Border::new()
            .margin(Thickness::new(0.0, 12.0, 0.0, 0.0))
            .content(connections_card)
            .into(),
    );
    StackPanel::new().children(page_children).into()
}

pub(crate) fn network_connection_columns(narrow: bool) -> [GridLength; 4] {
    if narrow {
        [
            // Wide enough for the "PROTOCOL" header label and its margins.
            GridLength::Pixel(92.0),
            GridLength::Star(1.0),
            GridLength::Star(1.0),
            GridLength::Pixel(96.0),
        ]
    } else {
        [
            GridLength::Pixel(92.0),
            GridLength::Star(1.0),
            GridLength::Star(1.0),
            GridLength::Pixel(120.0),
        ]
    }
}
