//! Accessible native chart surfaces shared by Storage and Live Monitor.
//! The plotted point, the slider and every label use the same cursor.
#![deny(unsafe_code)]

use crate::app::{WfdiagShell, message::Message, screen::ShellEnv};
use crate::screens::monitor::{
    state::MonitorMsg,
    view::{monitor_axis, monitor_chart},
};
use crate::widgets::{
    buttons::{Tone, Toned},
    chrome::{flow_rows, segment_button, segmented},
    palette_colors::Palette,
    typography::{CAPTION, CARD_RADIUS, KPI_VALUE, SECTION},
};
use wfdiag_app::domain::telemetry::{self, Metric, Moment, Trace, Window};
use wfdiag_native_projection::{
    plots,
    render::{MONITOR_GRAPH_HEIGHT as H, MONITOR_GRAPH_WIDTH as W},
};
use windows_reactor::*;

pub(crate) fn caption(p: Palette, s: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .font_size(CAPTION)
        .foreground(p.secondary)
        .text_wrapping(TextWrapping::Wrap)
        .text(s)
}

pub(crate) fn title(p: Palette, s: impl AsRef<str>) -> TextBlock {
    caption(p, s)
        .font_size(SECTION)
        .font_weight(FontWeight::SEMI_BOLD)
        .foreground(p.text)
}

pub(crate) fn box_view(p: Palette, body: impl Into<View>, compact: bool) -> View {
    Border::new()
        .background(p.card)
        .border_brush(p.border)
        .border_thickness(1.)
        .corner_radius(CARD_RADIUS)
        .padding(Thickness::uniform(if compact { 10. } else { 14. }))
        .content(body)
        .into()
}

/// Prefer an empty track to the minimum nonzero mark some progress controls use.
pub(crate) fn bar(p: Palette, value: f64, ink: Color) -> View {
    let n = if value.is_finite() {
        value.clamp(0., 100.)
    } else {
        0.
    };
    let bg = Border::new()
        .height(6.)
        .corner_radius(3.)
        .background(p.track);
    if n <= 0. {
        return bg.into();
    }
    if n >= 100. {
        return bg.background(ink).into();
    }
    bg.content(
        Grid::new()
            .columns([GridLength::Star(n), GridLength::Star(100. - n)])
            .children((Border::new().height(6.).corner_radius(3.).background(ink),)),
    )
    .into()
}

/// WinUI resolves a PathIcon's inherited brush when applying its template.
/// Replace a layer when its ink changes, while updating geometry in place
/// for every sample. The slot disambiguates identical high-contrast colors.
fn layer_key(slot: u8, ink: Color) -> u64 {
    u64::from_be_bytes([0, 0, 0, slot, ink.a, ink.r, ink.g, ink.b])
}

#[test]
fn fill_changes_refresh_the_layer_and_contrast_overlays_stay_distinct() {
    for theme in [WindowTheme::Dark, WindowTheme::Light] {
        let p = Palette::for_theme(theme);
        assert_ne!(layer_key(1, p.err), layer_key(1, p.series));
        assert_ne!(
            layer_key(1, p.series),
            layer_key(1, p.resource(Metric::Latency).series)
        );
        assert_ne!(layer_key(0, p.text), layer_key(1, p.text));
        assert_ne!(layer_key(1, p.text), layer_key(2, p.text));
    }
}

fn path(
    slot: u8,
    geometry: String,
    ink: Color,
    width: f64,
    height: f64,
    opacity: f64,
) -> KeyedView {
    let layer = Button::new()
        .width(width)
        .height(height)
        .is_enabled(false)
        .is_hit_test_visible(false)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .vertical_content_alignment(VerticalAlignment::Stretch)
        .padding(Thickness::uniform(0.))
        .resource_overrides(
            ResourceOverrides::new()
                .set("ButtonBackground", Color::transparent())
                .set("ButtonBackgroundDisabled", Color::transparent())
                .set("ButtonForeground", ink)
                .set("ButtonForegroundDisabled", ink)
                .set("ButtonBorderThemeThickness", Thickness::uniform(0.))
                .set("ButtonPadding", Thickness::uniform(0.))
                .set("ControlCornerRadius", CornerRadius::uniform(0.)),
        )
        .content(
            PathIcon::new()
                .data(geometry)
                .width(width)
                .height(height)
                .opacity(opacity),
        );
    keyed(layer_key(slot, ink), layer)
}

pub(crate) fn capacity_ring(
    p: Palette,
    used: f64,
    mark: Option<f64>,
    ink: Color,
    value: &str,
    detail: &str,
) -> View {
    let s = plots::RING_SIZE;
    let mut layers = vec![
        path(0, plots::capacity_arc(1.), p.track, s, s, 1.),
        path(1, plots::capacity_arc(used), ink, s, s, 1.),
    ];
    if let Some(at) = mark {
        layers.push(path(2, plots::capacity_tick(at), p.text, s, s, 1.));
    }
    Grid::new()
        .width(s)
        .height(s)
        .horizontal_alignment(HorizontalAlignment::Center)
        .children((
            Grid::new().width(s).height(s).keyed_children(layers),
            StackPanel::new()
                .spacing(3.)
                .vertical_alignment(VerticalAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Center)
                .children((
                    title(p, value)
                        .font_size(20.)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    caption(p, detail).horizontal_alignment(HorizontalAlignment::Center),
                )),
        ))
        .into()
}

pub(crate) fn mark_flags(p: Palette, marks: &[f64]) -> View {
    if marks.is_empty() {
        return crate::widgets::chrome::empty_view();
    }
    Viewbox::new()
        .stretch(Stretch::Fill)
        .is_hit_test_visible(false)
        .content(Grid::new().width(W).height(H).keyed_children([path(
            0,
            plots::marks(marks),
            p.text,
            W,
            H,
            0.9,
        )]))
        .into()
}

pub(crate) fn trace(
    p: Palette,
    series: &Trace,
    guide: Option<f64>,
    pin: Option<(Callback<f64>, f64)>,
    small: bool,
) -> View {
    let paths = if small {
        plots::sparkline(&series.points, series.ceiling)
    } else {
        plots::trace(&series.points, series.ceiling)
    };
    let chart = Grid::new().width(W).height(H).keyed_children([
        path(0, paths.area, p.series, W, H, 0.15),
        path(1, paths.ribbon, p.series, W, H, 1.),
        path(
            2,
            plots::guides(series.cursor, guide.map(|m| m / series.ceiling)),
            p.secondary,
            W,
            H,
            0.87,
        ),
    ]);
    let mut hit = Border::new()
        .width(W)
        .height(H)
        .background(Color::transparent())
        .content(chart);
    if let Some((cb, seconds)) = pin {
        hit = hit.on_pointer_pressed(move |ev: PointerEventInfo| {
            if !ev.is_right_button_pressed {
                cb.call(ev.x.clamp(0., W) / W * seconds);
            }
        });
    } else {
        hit = hit.is_hit_test_visible(false);
    }
    let plot = Viewbox::new().stretch(Stretch::Fill).content(hit);
    if small {
        plot.height(32.).into()
    } else {
        plot.into()
    }
}

pub(crate) fn grid(items: Vec<View>, columns: usize) -> View {
    let n = columns.max(1);
    Grid::new()
        .columns(vec![GridLength::Star(1.); n])
        .column_spacing(9.)
        .rows(vec![GridLength::Auto; items.len().div_ceil(n).max(1)])
        .row_spacing(9.)
        .children(
            items
                .into_iter()
                .enumerate()
                .map(|(i, child)| {
                    Border::new()
                        .grid_column((i % n) as i32)
                        .grid_row((i / n) as i32)
                        .content(child)
                        .into()
                })
                .collect::<Vec<View>>(),
        )
        .into()
}

/// Keep the accent on the selected item even if WinUI has already
/// resolved its button resources for a previous selection.
pub(crate) fn selection(p: Palette, selected: bool, content: impl Into<View>) -> View {
    Border::new()
        .border_thickness(1.)
        .corner_radius(CARD_RADIUS)
        .border_brush(if selected {
            p.accent
        } else {
            Color::transparent()
        })
        .content(content)
        .into()
}

fn graph_button(p: Palette, txt: &str, cb: Callback<()>) -> View {
    Button::new()
        .tone(p, Tone::Secondary)
        .automation_name(txt)
        .content(txt.to_owned())
        .on_click(cb)
        .into()
}

fn pool_view(p: Palette, sample: &telemetry::Sample, metric: Metric, exact: bool) -> Option<View> {
    use wfdiag_native_issues::guidance::readings::{bytes_text, percent};
    let pool = sample.memory_pool(metric)?;
    let name = match metric {
        Metric::Memory => "Physical memory",
        Metric::Commit => "Page file estimate",
        Metric::Gpu => "GPU memory",
        Metric::Npu => "NPU memory",
        _ => return None,
    };
    let mut rows = vec![
        title(p, name).font_size(13.).into(),
        bar(p, percent(pool.used, pool.total)?, p.series),
        caption(
            p,
            format!(
                "{} used · {} available · {} total",
                bytes_text(pool.used),
                bytes_text(pool.available),
                bytes_text(pool.total)
            ),
        )
        .into(),
    ];
    if exact {
        rows.push(
            caption(
                p,
                format!(
                    "{} B used · {} B available · {} B total",
                    pool.used, pool.available, pool.total
                ),
            )
            .is_text_selection_enabled(true)
            .into(),
        );
    }
    Some(StackPanel::new().spacing(5.).children(rows).into())
}

fn breakdown(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    sample: &telemetry::Sample,
    current: Metric,
    rows: &mut Vec<View>,
) {
    let p = env.palette.resource(current);
    let t = env.telemetry;
    match current {
        Metric::Cpu => {
            const GROUP: usize = 32;
            let Some(values) = sample.processors() else {
                rows.push(caption(p, "Individual processor counters unavailable.").into());
                return;
            };
            let last = values.len().saturating_sub(1) / GROUP;
            let index = t.processor_group.min(last);
            let start = index * GROUP;
            let end = values.len().min(start + GROUP);
            rows.push(
                title(
                    p,
                    format!(
                        "Logical processors · CPU {} to CPU {} · {} total",
                        start,
                        end.saturating_sub(1),
                        values.len()
                    ),
                )
                .into(),
            );
            let cells = values[start..end]
                .iter()
                .enumerate()
                .map(|(i, &value)| {
                    let id = start + i;
                    let exact = format!("CPU {id} · {value}%");
                    let active = t.selected_processor == Some(id);
                    let body = StackPanel::new().spacing(4.).children((
                        caption(p, format!("CPU {id}")),
                        title(p, format!("{value:.1}%")).font_size(13.),
                        bar(p, f64::from(value), p.series),
                    ));
                    let hint = if active {
                        "Hide processor trace"
                    } else {
                        "Inspect processor trace"
                    };
                    let fill = if p.series == p.text {
                        p.card
                    } else {
                        let color = p.series;
                        Color::argb((12.0 + value * 0.75) as u8, color.r, color.g, color.b)
                    };
                    let select = Button::new()
                        .tone(p, Tone::Secondary)
                        .automation_name(&exact)
                        .automation_help_text(hint)
                        .horizontal_content_alignment(HorizontalAlignment::Stretch)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .padding(Thickness::xy(8., 6.))
                        .background(fill)
                        .content(body)
                        .on_click(vc.message(Message::Monitor(MonitorMsg::InspectProcessor(
                            (!active).then_some(id),
                        ))))
                        .tooltip(format!("{exact} · {hint}"));
                    selection(p, active, select)
                })
                .collect();
            rows.push(grid(
                cells,
                if env.readout_width() > 800. {
                    8
                } else if env.readout_width() > 430. {
                    4
                } else {
                    2
                },
            ));
            let mut nav = vec![];
            if index > 0 {
                nav.push((
                    graph_button(
                        p,
                        "Previous processors",
                        vc.message(Message::Monitor(MonitorMsg::ProcessorGroup(index - 1))),
                    ),
                    172.,
                ));
            }
            if index < last {
                nav.push((
                    graph_button(
                        p,
                        "Next processors",
                        vc.message(Message::Monitor(MonitorMsg::ProcessorGroup(index + 1))),
                    ),
                    158.,
                ));
            }
            if !nav.is_empty() {
                rows.push(flow_rows(
                    nav,
                    env.readout_width() - 28.,
                    8.,
                    HorizontalAlignment::Left,
                ));
            }
        }
        Metric::Network => {
            if let Some((sent, received)) = sample.network() {
                let [upload, download] = t.cursor.network_traces(&t.history);
                let scale = upload.ceiling;
                rows.push(caption(p, format!("Shared scale · 0 to {scale} KiB/s")).into());
                let panels = [("Sent", sent, upload), ("Received", received, download)]
                    .into_iter()
                    .map(|(name, n, track)| {
                        StackPanel::new()
                            .spacing(6.)
                            .children((
                                title(p, format!("{name} · {n:.2} KiB/s")),
                                trace(p, &track, None, None, true),
                            ))
                            .into()
                    })
                    .collect();
                rows.push(grid(
                    panels,
                    if env.readout_width() >= 470. { 2 } else { 1 },
                ));
            }
        }
        _ => {}
    }
}

pub(crate) fn telemetry(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    preferred: Option<Metric>,
) -> View {
    let p = env.palette;
    let t = env.telemetry;
    let h = &t.history;
    let cursor = &t.cursor;
    let display = env.settings.display;
    let current = cursor.metric.or(preferred).unwrap_or(display.favorite);
    let sample = cursor.selected(h);
    let val = |m| sample.and_then(|s| s.value(m));
    let detail =
        |m| sample.map_or_else(|| "No observation at this time".to_owned(), |s| s.detail(m));
    let width = env.readout_width();
    let span = cursor.window.seconds();
    let pin = cursor.pinned();
    let numbers = cursor.detailed.unwrap_or(display.exact_values);
    let cpu_map = current == Metric::Cpu && (numbers || preferred == Some(Metric::Cpu));
    let comparing = t
        .compare_graphs
        .unwrap_or(matches!(preferred, Some(Metric::Cpu | Metric::Network)));
    if h.samples.is_empty() {
        let status = if t.error.is_some() {
            "Live counters are unavailable. Check the monitoring status in Live Monitor."
        } else if t.user_paused {
            "Sampling paused. Resume to collect a new reading."
        } else if t.paused {
            "Sampling pauses while the window is inactive. Select this window to continue."
        } else {
            "Waiting for the first system sample. The graph will appear when a reading arrives."
        };
        let mut empty = vec![
            title(p, telemetry::name(current)).into(),
            caption(p, status).into(),
        ];
        if t.user_paused && preferred.is_some() {
            empty.push(graph_button(
                p,
                "Resume sampling",
                vc.message(Message::Monitor(MonitorMsg::ToggleMonitoring)),
            ));
        }
        return box_view(
            p,
            StackPanel::new().spacing(6.).children(empty),
            display.compact,
        );
    }
    let stale = !env.example_samples()
        && sample.is_some_and(|s| {
            telemetry::live_age(s.timestamp, wfdiag_native_issues::Timestamp::now().secs).is_none()
        });
    let mode = if env.example_samples() {
        if pin { "Pinned example" } else { "Example" }
    } else if pin {
        "Pinned"
    } else if t.error.is_some() {
        "Stopped"
    } else if t.paused {
        "Paused"
    } else if stale {
        "Last reading"
    } else if sample.is_none() {
        "Waiting"
    } else {
        "Live"
    };
    let stamp = cursor
        .selected_time(h)
        .map_or_else(String::new, |ts| format!(" · {} UTC", telemetry::time(ts)));
    let heading = format!("{} · {}{}", telemetry::name(current), mode, stamp);
    let selected = telemetry::label(current, val(current));
    let window_stats = cursor.statistics(h, current);
    let end = cursor.end(h).unwrap_or_default();
    let latest = cursor.selected_moment(h).unwrap_or_else(|| Moment::at(end));
    let mut views = vec![
        Grid::new()
            .columns([GridLength::Star(1.), GridLength::Auto])
            .column_spacing(10.)
            .children((
                StackPanel::new()
                    .spacing(2.)
                    .children((title(p, &heading), caption(p, detail(current)))),
                title(p, selected)
                    .grid_column(1)
                    .font_size(KPI_VALUE)
                    .foreground(if cursor.sustained(h, current) {
                        p.warn
                    } else {
                        p.text
                    }),
            ))
            .into(),
    ];
    let range = segmented(
        p,
        Window::ALL
            .into_iter()
            .map(|w| {
                segment_button(
                    p,
                    w.label(),
                    w == cursor.window,
                    vc.message(Message::Monitor(MonitorMsg::SetRange(w))),
                )
            })
            .collect(),
    );
    let available = telemetry::METRICS
        .into_iter()
        .filter(|&m| {
            m == current
                || !matches!(
                    m,
                    Metric::Npu
                        | Metric::Gpu
                        | Metric::Commit
                        | Metric::DiskRead
                        | Metric::DiskWrite
                )
                || val(m).is_some()
                || cursor.contains(h, m)
        })
        .collect::<Vec<_>>();
    let selected_index = available.iter().position(|&m| m == current);
    let names = available
        .iter()
        .copied()
        .map(|m| telemetry::name(m).to_owned())
        .collect::<Vec<_>>();
    let sender = vc.sender();
    let pick = ComboBox::new()
        .automation_name("Graph resource")
        .width(178.)
        .items_source(names)
        .selected_index(selected_index)
        .on_selection_changed(move |choice: Option<usize>| {
            if let Some(picked) = choice
                .and_then(|i| available.get(i))
                .copied()
                .filter(|&m| m != current)
            {
                let _ = sender.send(Message::Monitor(MonitorMsg::SelectMetric(picked)));
            }
        });
    let mut controls = vec![(pick.into(), 178.), (range, 165.)];
    let mut extra = vec![];
    let (txt, msg) = if pin {
        ("Return to live", MonitorMsg::ReleasePin)
    } else {
        ("Pin sample", MonitorMsg::Pin(latest))
    };
    controls.push((
        graph_button(p, txt, vc.message(Message::Monitor(msg))),
        130.,
    ));
    if let Some(stats) = window_stats.filter(|s| s.count > 1) {
        let label = format!(
            "Peak {} at {} UTC",
            telemetry::label(current, Some(stats.peak)),
            telemetry::time(stats.moment.at)
        );
        extra.push((
            Button::new()
                .tone(p, Tone::Secondary)
                .automation_name("Pin peak")
                .automation_help_text(&label)
                .content("Pin peak")
                .on_click(vc.message(Message::Monitor(MonitorMsg::Pin(stats.moment))))
                .tooltip(label),
            102.,
        ));
    }
    if let Some((i, count)) = cursor.position(h).filter(|(_, count)| *count > 1) {
        controls.push((
            graph_button(
                p,
                &format!("Sample {} of {count} · Next", i + 1),
                vc.message(Message::Monitor(MonitorMsg::NextObservation)),
            ),
            188.,
        ));
    }
    controls.push((
        graph_button(
            p,
            if numbers {
                "Hide values"
            } else {
                "Show values"
            },
            vc.message(Message::Monitor(MonitorMsg::ShowNumbers(!numbers))),
        ),
        121.,
    ));
    extra.push((
        graph_button(
            p,
            if comparing {
                "Single graph"
            } else {
                "Compare activity"
            },
            vc.message(Message::Monitor(MonitorMsg::CompareGraphs(!comparing))),
        ),
        154.,
    ));
    if !env.example_samples() && (pin || preferred.is_none() || preferred == Some(Metric::Cpu)) {
        let active = if pin { &mut controls } else { &mut extra };
        active.push((
            graph_button(
                p,
                "Current processes",
                vc.message(Message::Shell(crate::app::shell_msg::ShellMsg::Navigate(
                    Some(crate::app::state::Page::Processes.tag().into()),
                ))),
            ),
            175.,
        ));
    }
    if current != display.favorite && !env.example_samples() {
        extra.push((
            graph_button(
                p,
                "Set as favorite",
                vc.message(Message::Monitor(MonitorMsg::Favorite(current))),
            ),
            156.,
        ));
    }
    if preferred.is_some() && !env.example_samples() {
        controls.push((
            graph_button(
                p,
                if t.user_paused {
                    "Resume sampling"
                } else {
                    "Pause sampling"
                },
                vc.message(Message::Monitor(MonitorMsg::ToggleMonitoring)),
            ),
            152.,
        ));
    }
    views.push(flow_rows(
        controls,
        width - 28.,
        6.,
        HorizontalAlignment::Left,
    ));
    {
        let track = cursor.trace(h, current);
        let marks = cursor.marks(h, &t.performance.mark_times);
        let scan =
            wfdiag_app::domain::dashboard::scan_marker(env.guidance.current.as_deref(), cursor, h)
                .filter(|_| !env.example_samples());
        let instants = marks
            .iter()
            .chain(scan.iter().filter(|m| !marks.contains(m)))
            .map(|(offset, _)| f64::from(*offset) / f64::from(span))
            .collect::<Vec<_>>();
        let pin_at = vc.callback(move |s: f64| {
            Message::Monitor(MonitorMsg::Pin(Moment::on_axis(end, span, s)))
        });
        let height = if comparing {
            88.
        } else if display.compact {
            96.
        } else if preferred.is_some() {
            132.
        } else {
            168.
        };
        views.push(
            Border::new()
                .height(height)
                .content(monitor_chart(
                    p.resource(current),
                    &track,
                    telemetry::guide(current),
                    pin_at.clone(),
                    f64::from(span),
                    &track.scale(),
                    &instants,
                ))
                .into(),
        );
        let mut lanes = if comparing {
            cursor.companions(h, current)
        } else {
            Vec::new()
        };
        if cpu_map
            && let Some(extra) = t
                .selected_processor
                .and_then(|id| cursor.processor_trace(h, id))
        {
            lanes.insert(0, extra);
        }
        for lane in lanes {
            let mut ink = p.resource(lane.metric);
            if current == Metric::Network
                && ink.series != ink.text
                && lane.label.starts_with("Sent")
            {
                ink.series = p.series;
            }
            let heading = caption(p, format!("{}    {}", lane.label, lane.value))
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(ink.series)
                .is_text_selection_enabled(true);
            views.push(
                StackPanel::new()
                    .spacing(2.)
                    .children((
                        heading,
                        Border::new().height(66.).content(monitor_chart(
                            ink,
                            &lane.trace,
                            telemetry::guide(lane.metric),
                            pin_at.clone(),
                            f64::from(span),
                            &lane.trace.scale(),
                            &instants,
                        )),
                    ))
                    .into(),
            );
        }
        if let Some(end) = cursor.end(h) {
            let labels = [4, 3, 2, 1, 0]
                .map(|i| telemetry::time(end.saturating_sub((i64::from(span) * i) / 4)));
            views.push(monitor_axis(p, &labels));
        }
        views.push(
            Slider::new()
                .minimum(0.)
                .maximum(f64::from(span))
                .step_frequency(1.)
                .value(f64::from(cursor.offset(h)))
                .automation_name("Inspect sample time in seconds")
                .margin(Thickness::new(0., -4., 38., 0.))
                .on_value_changed(pin_at)
                .into(),
        );
        let note = if t.paused && !t.user_paused && !env.example_samples() {
            "Sampling pauses while the window is inactive."
        } else if stale && !pin {
            "The last observation is out of date. Waiting for a fresh sample."
        } else if pin && sample.is_none() {
            "No observation at the pinned second. Move the time cursor."
        } else if pin && t.motion_pin {
            "Reduce graph motion is on. Choose Return to live to follow new readings."
        } else if pin {
            "All metrics use the pinned time. Sampling can continue independently."
        } else if cursor.sustained(h, current) {
            "Sustained pressure in this interval. Inspect the activity at the same time."
        } else {
            "Select a graph or move the time cursor. Gaps mean no reading."
        };
        let extra = if matches!(
            current,
            Metric::Network | Metric::DiskRead | Metric::DiskWrite
        ) {
            " · Scale in MiB/s".into()
        } else {
            telemetry::guide(current).map_or_else(String::new, |g| {
                format!(
                    " · Pressure guide {g}{}{}",
                    telemetry::unit(current),
                    if g > track.ceiling {
                        " (above scale)"
                    } else {
                        ""
                    }
                )
            })
        };
        let count = cursor.high_samples(h, current);
        let consecutive = if count > 1 {
            format!(" · {count} consecutive high readings")
        } else {
            String::new()
        };
        views.push(caption(p, format!("{note}{extra}{consecutive}")).into());
        if let Some(summary) = window_stats.filter(|s| s.count > 1) {
            let mean = telemetry::label(current, Some(summary.mean));
            let peak = telemetry::label(current, Some(summary.peak));
            let at = telemetry::time(summary.moment.at);
            views.push(
                caption(
                    p,
                    format!(
                        "{} readings · Average {mean} · Peak {peak} at {at} UTC",
                        summary.count
                    ),
                )
                .foreground(p.text)
                .is_text_selection_enabled(true)
                .into(),
            );
        }
        if !marks.is_empty() {
            let buttons = marks
                .into_iter()
                .map(|(_, at)| {
                    (
                        graph_button(
                            p,
                            &format!("Mark · {} UTC", telemetry::time(at)),
                            vc.message(Message::Monitor(MonitorMsg::Pin(Moment::at(at)))),
                        ),
                        180.,
                    )
                })
                .collect();
            views.push(flow_rows(
                buttons,
                width - 28.,
                6.,
                HorizontalAlignment::Left,
            ));
        }
        if let Some((_, at)) = scan {
            views.push(
                StackPanel::new().spacing(4.).children((
                    graph_button(
                        p,
                        &format!("Pin scan time · {} UTC", telemetry::time(at)),
                        vc.message(Message::Monitor(MonitorMsg::Pin(Moment::at(at)))),
                    ),
                    caption(p, "Performance assessment recorded at this time. The graph uses independently sampled counters."),
                )).into()
            );
        }
    }
    if let Some(s) = sample {
        if cpu_map {
            breakdown(env, vc, s, Metric::Cpu, &mut views);
        }
        let pools: &[Metric] = match current {
            Metric::Memory | Metric::Commit => &[Metric::Memory, Metric::Commit],
            Metric::Gpu | Metric::Npu => std::slice::from_ref(&current),
            _ => &[],
        };
        let panels: Vec<View> = pools
            .iter()
            .filter_map(|&m| pool_view(p.resource(m), s, m, numbers))
            .collect();
        if !panels.is_empty() {
            let columns = if panels.len() > 1 && width > 560. {
                2
            } else {
                1
            };
            views.push(grid(panels, columns));
        }
    }
    if matches!(current, Metric::Gpu | Metric::Npu)
        && preferred != Some(Metric::Gpu)
        && let Some(devices) = super::accelerators::view(env, vc)
    {
        views.push(devices);
    }
    extra.push((
        graph_button(
            p,
            if t.show_overview {
                "Hide resource overview"
            } else {
                "Show resource overview"
            },
            vc.message(Message::Monitor(MonitorMsg::ResourceOverview(
                !t.show_overview,
            ))),
        ),
        219.,
    ));
    if preferred.is_none() {
        extra.push((
            graph_button(
                p,
                "Refresh",
                vc.message(Message::Shell(crate::app::shell_msg::ShellMsg::Refresh)),
            ),
            100.,
        ));
    }
    views.push(
        env.navigator
            .disclosure(
                wfdiag_app::domain::navigation::Panel::Graphs,
                "More graph options",
                vc,
            )
            .content(flow_rows(extra, width - 72., 7., HorizontalAlignment::Left))
            .into(),
    );
    if t.show_overview {
        let mut tiles = Vec::new();
        for metric in telemetry::METRICS {
            if metric != current
                && matches!(
                    metric,
                    Metric::Npu
                        | Metric::Gpu
                        | Metric::Commit
                        | Metric::DiskRead
                        | Metric::DiskWrite
                )
                && val(metric).is_none()
                && !cursor.contains(h, metric)
            {
                continue;
            }
            let value = telemetry::label(metric, val(metric));
            let label = telemetry::name(metric);
            let mut content = vec![
                caption(p, label)
                    .foreground(if current == metric {
                        p.accent
                    } else {
                        p.secondary
                    })
                    .into(),
                title(p, &value).font_size(16.).into(),
            ];
            if !comparing {
                let series = cursor.trace(h, metric);
                if series.points.iter().any(|(_, v)| v.is_some()) {
                    content.push(trace(p.resource(metric), &series, None, None, true));
                }
            }
            let tile = env
                .navigator
                .button(crate::app::navigation::Anchor::Metric(metric))
                .tone(p, Tone::Secondary)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .vertical_alignment(VerticalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .padding(Thickness::xy(10., 8.))
                .automation_name(format!("Inspect {label}"))
                .automation_help_text(format!(
                    "{value}{stamp} · {}{}",
                    detail(metric),
                    if metric == current {
                        " · selected"
                    } else {
                        ""
                    }
                ))
                .on_click(vc.message(Message::Monitor(MonitorMsg::SelectMetric(metric))))
                .content(StackPanel::new().spacing(4.).children(content));
            tiles.push(selection(
                p,
                metric == current,
                tile.background(if current == metric {
                    p.selected
                } else {
                    p.card
                })
                .tooltip(format!("{label} · {value} · {}", detail(metric))),
            ));
        }
        let cols = if width < 660. {
            if width < 410. { 1 } else { 2 }
        } else if tiles.len() == 6 && width > 1000. {
            6
        } else if tiles.len() == 10 && width > 920. {
            5
        } else if tiles.len() == 6 || tiles.len() == 9 {
            3
        } else {
            4
        };
        views.push(grid(tiles, cols));
    }
    if numbers && let Some(s) = sample {
        if !cpu_map {
            breakdown(env, vc, s, current, &mut views);
        }
        let values = telemetry::METRICS
            .into_iter()
            .filter_map(|m| {
                s.exact(m)
                    .map(|value| format!("{}   {value}", telemetry::name(m)))
            })
            .collect::<Vec<_>>()
            .join("\n");
        views.push(
            caption(
                p,
                format!(
                    "Sample {} · {} UTC\n{values}",
                    s.capture_id,
                    wfdiag_native_issues::Timestamp::from_secs(s.timestamp)
                        .format("%Y-%m-%d %H:%M:%S")
                ),
            )
            .is_text_selection_enabled(true)
            .into(),
        );
    }
    box_view(
        p,
        StackPanel::new()
            .spacing(if display.compact { 6. } else { 10. })
            .children(views),
        display.compact,
    )
}
