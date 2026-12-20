//! The Monitor page.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::message::Message;
use crate::app::screen::ShellEnv;
use crate::app::shell_msg::ShellMsg;
use crate::app::state::Page;
use crate::screens::monitor::state::{MonitorMsg, MonitorScreen};
use crate::widgets::badges::dot_status_pill;
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::cards;
use crate::widgets::chrome::{fa_icon_label, page_header_with};
use crate::widgets::icons::FaIcon;
use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{CAPTION, MONOSPACE_FONT, PAGE_GUTTER};
use wfdiag_native_projection::render::MONITOR_GRAPH_HEIGHT;
use wfdiag_native_projection::render::short_accelerator_name;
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
    series: &wfdiag_app::domain::telemetry::Trace,
    guide: Option<f64>,
    pin: Callback<f64>,
    seconds: f64,
    scale: &[String; 3],
    marks: &[f64],
) -> View {
    let plot = cards::trace(palette, series, guide, Some((pin, seconds)), false);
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
        .children((
            Grid::new().children((gridlines, plot, cards::mark_flags(palette, marks))),
            scale_view,
        ))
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
                ("Memory", format!("{:.1} GiB", stats.memory_total_gb), true),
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

impl MonitorScreen {
    /// Paint the page from the screen's own state plus the chrome's env.
    /// Kept outside the page scroller so every active recorder can be
    /// stopped even while the user is reviewing another screen.
    pub(crate) fn recording_strip(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let mut strips: Vec<View> = Vec::new();
        let p = env.palette;
        let mut strip = |label: &str, seconds: u64, stop: &str, msg: MonitorMsg| {
            let time = wfdiag_app::domain::recording_link::elapsed_label(seconds);
            strips.push(
                Border::new()
                    .background(p.accent_surface)
                    .padding(Thickness::xy(14., 5.))
                    .content(
                        Grid::new()
                            .columns([GridLength::Star(1.), GridLength::Auto])
                            .column_spacing(6.)
                            .children((
                                cards::caption(p, format!("{label}  ·  {time} / 2:00"))
                                    .foreground(p.text)
                                    .vertical_alignment(VerticalAlignment::Center),
                                Button::new()
                                    .grid_column(1)
                                    .tone(p, Tone::Secondary)
                                    .content("Stop")
                                    .automation_name(stop)
                                    .on_click(vc.message(Message::Monitor(msg))),
                            )),
                    )
                    .into(),
            );
        };
        if self.performance.recording {
            strip(
                if self.paused {
                    "Slowdown recording · sampling paused"
                } else {
                    "Recording slowdown"
                },
                self.performance.elapsed_seconds,
                "Stop slowdown recording",
                MonitorMsg::Stop,
            );
        }
        if self.dropout.recording {
            strip(
                if self.dropout.probes {
                    "Recording with approved network tests"
                } else {
                    "Recording local network activity"
                },
                self.dropout.elapsed_seconds,
                "Stop internet dropout recording",
                MonitorMsg::Dropout(wfdiag_app::domain::dropout::Action::Stop),
            );
        }
        StackPanel::new().children(strips).into()
    }

    pub(crate) fn view(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        if env.navigator.panel == Some(wfdiag_app::domain::navigation::Panel::Connections) {
            return self.connection_view(env, vc);
        }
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
        use wfdiag_app::domain::recording_link::{self, Recorder};
        let choice = recording_link::panel(
            self.visit.as_ref(),
            self.recorder,
            self.performance.recording,
            self.dropout.recording,
            self.dropout.review.is_some(),
        );
        if let Some(panel) = choice {
            panels.push(match panel {
                Recorder::Performance => self.recording_panel(env, vc),
                Recorder::Connection => self.dropout_panel(env, vc),
            });
            if self.visit.is_none()
                && self.dropout.review.is_none()
                && !self.performance.recording
                && !self.dropout.recording
            {
                panels.push(
                    Button::new()
                        .tone(env.palette, Tone::Ghost)
                        .content("Back to graph")
                        .on_click(vc.message(Message::Monitor(MonitorMsg::RecorderPanel(None))))
                        .into(),
                );
            }
        }
        let sender = vc.sender();
        let show_record = self.visit.is_none() && self.dropout.review.is_none();
        let record: View = if show_record {
            Button::new()
                .tone(env.palette, Tone::Secondary)
                .automation_name("Record")
                .content("Record  ▾")
                .menu(Menu::new(
                    [
                        MenuItem::item(
                            "performance",
                            if self.performance.report.is_some() {
                                "Review slowdown"
                            } else {
                                "Slowdown"
                            },
                        ),
                        MenuItem::item(
                            "connection",
                            if self.dropout.report.is_some() {
                                "Review internet dropout"
                            } else {
                                "Internet dropout"
                            },
                        ),
                    ],
                    move |tag: Key| {
                        let target = match tag.as_str() {
                            Some("performance") => Recorder::Performance,
                            Some("connection") => Recorder::Connection,
                            _ => return,
                        };
                        let _ =
                            sender.send(Message::Monitor(MonitorMsg::RecorderPanel(Some(target))));
                    },
                ))
        } else {
            crate::widgets::chrome::empty_view()
        };
        monitor_page(
            env.navigator
                .button(crate::app::navigation::Anchor::Connections)
                .on_click(vc.message(Message::Shell(ShellMsg::Panel(
                    wfdiag_app::domain::navigation::Panel::Connections,
                    true,
                )))),
            env.navigator.disclosure(
                wfdiag_app::domain::navigation::Panel::System,
                "System details",
                vc,
            ),
            env.palette,
            env.narrow,
            env.example_samples(),
            cards::telemetry(env, vc, None),
            choice.is_some(),
            record,
            self.paused,
            self.error.as_deref(),
            self.stats.as_ref(),
            vc.message(Message::Monitor(MonitorMsg::ToggleMonitoring)),
            vc.message(Message::Shell(ShellMsg::Refresh)),
            StackPanel::new().children(panels).into(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn monitor_page(
    open_connections: Button,
    system: crate::app::navigation::Disclosure,
    palette: Palette,
    narrow: bool,
    simulated: bool,
    metrics: View,
    recording_first: bool,
    record: View,
    paused: bool,
    error: Option<&str>,
    stats: Option<&SystemStats>,
    toggle: Callback<()>,
    refresh: Callback<()>,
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
            record,
            open_connections
                .tone(palette, Tone::Secondary)
                .content(fa_icon_label(FaIcon::Globe, "Connections"))
                .automation_name("Network connections")
                .automation_help_text("Live netstat · TCP and UDP, ports and owning apps"),
        ));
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
    let mut page_children: Vec<View> = vec![page_header_with(
        palette,
        Page::Monitor,
        if simulated {
            dot_status_pill(
                "Example readings",
                palette.accent,
                palette.accent,
                palette.info_bg,
            )
        } else {
            monitor_status_pill(palette, paused, error.is_some(), stats.is_some())
        },
        actions,
    )];
    if let Some(notice) = error_notice {
        page_children.push(
            Border::new()
                .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
                .content(notice)
                .into(),
        );
    }
    if recording_first {
        page_children.push(recording_panel);
    }
    page_children.push(metrics);
    page_children.push(system.content(facts_strip(palette, narrow, stats)).into());
    StackPanel::new()
        .spacing(10.)
        .children(page_children)
        .into()
}
