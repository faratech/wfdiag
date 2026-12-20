//! Live device selection is independent from the scan-time graphics
//! inventory. A shared model name cannot establish a device relationship.
#![deny(unsafe_code)]
use crate::app::{WfdiagShell, message::Message, screen::ShellEnv};
use crate::screens::monitor::{state::MonitorMsg, view::monitor_chart};
use crate::widgets::{
    buttons::{Tone, Toned},
    cards::{self, caption, title},
    chrome::section_label,
};
use wfdiag_app::domain::telemetry::{self, Metric, Moment};
use wfdiag_native_issues::guidance::readings::{bytes_text, percent};
use windows_reactor::*;

pub(crate) fn view(env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> Option<View> {
    let p = env.palette;
    let monitor = env.telemetry;
    let cursor = &monitor.cursor;
    let history = &monitor.history;
    let sample = cursor.selected(history)?;
    let available = sample.accelerators();
    let first = available.first()?;
    let (token, node) = monitor.accelerator.unwrap_or((first.token, None));
    let scope = if cursor.pinned() {
        "Pinned"
    } else if monitor.paused {
        "Paused"
    } else {
        "Sample"
    };
    let mut rows = vec![
        section_label(p, "GPU and NPU · adapters").into(),
        caption(
            p,
            format!(
                "{scope} · {} UTC · Per-adapter counters, separate from the scan inventory",
                telemetry::time(sample.timestamp)
            ),
        )
        .into(),
    ];
    let choices = available
        .iter()
        .enumerate()
        .map(|(i, device)| {
            let selected = token == device.token;
            let metric = if device.neural {
                Metric::Npu
            } else {
                Metric::Gpu
            };
            let name = format!("{} · {}", i + 1, device.name);
            let reading = telemetry::label(metric, device.utilization.map(f64::from));
            let mut parts = vec![
                caption(p, &name).foreground(p.text).into(),
                title(p, &reading).into(),
            ];
            if let Some(load) = device.utilization {
                parts.push(cards::bar(p, f64::from(load), p.resource(metric).series));
            }
            let choice = Button::new()
                .tone(p, Tone::Secondary)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .vertical_alignment(VerticalAlignment::Stretch)
                .padding(Thickness::xy(10., 9.))
                .automation_name(format!("Inspect {name} · {reading}"))
                .automation_help_text(if selected {
                    "Selected adapter"
                } else {
                    "Show engine activity"
                })
                .content(StackPanel::new().spacing(4.).children(parts))
                .on_click(vc.message(Message::Monitor(MonitorMsg::InspectEngine(
                    device.token,
                    None,
                ))));
            cards::selection(p, selected, choice)
        })
        .collect();
    rows.push(cards::grid(
        choices,
        if env.readout_width() > 500. && available.len() > 1 {
            2
        } else {
            1
        },
    ));
    if let Some(device) = sample.accelerator(token)
        && let Some(series) = cursor.accelerator_trace(history, token, node)
    {
        let mut labels = vec!["Busiest engine".to_owned()];
        labels.extend((0..device.node_count.min(64)).map(|n| format!("Engine {n}")));
        rows.push(
            ComboBox::new()
                .items_source(labels)
                .selected_index(Some(node.map_or(0, |i| i + 1)))
                .automation_name("Graphics or neural engine")
                .on_selection_changed(vc.callback(move |i: Option<usize>| {
                    Message::Monitor(MonitorMsg::InspectEngine(
                        token,
                        i.and_then(|n| n.checked_sub(1)),
                    ))
                }))
                .into(),
        );
        rows.push(
            title(p, format!("{} · {}", series.label, series.value))
                .is_text_selection_enabled(true)
                .into(),
        );
        let end = cursor.end(history)?;
        let span = cursor.window.seconds();
        let pick = vc.callback(move |v: f64| {
            Message::Monitor(MonitorMsg::Pin(Moment::on_axis(end, span, v)))
        });
        let shade = p.resource(series.metric);
        rows.push(
            Border::new()
                .height(92.)
                .content(monitor_chart(
                    shade,
                    &series.trace,
                    None,
                    pick,
                    f64::from(span),
                    &series.trace.scale(),
                    &[],
                ))
                .into(),
        );
        rows.push(
            caption(
                p,
                format!(
                    "{} · shared time cursor · {} engines reported",
                    cursor.window.label(),
                    device.node_count
                ),
            )
            .into(),
        );
        if let Some(value) = percent(device.pool_used, device.pool_total) {
            rows.push(
                title(
                    p,
                    format!(
                        "{} of {} · measured memory pool",
                        bytes_text(device.pool_used),
                        bytes_text(device.pool_total)
                    ),
                )
                .font_size(13.)
                .into(),
            );
            rows.push(cards::bar(p, value, shade.series));
            rows.push(
                caption(
                    p,
                    format!(
                        "Pool {} / {} B · Dedicated {} / {} B · Shared {} B",
                        device.pool_used,
                        device.pool_total,
                        device.dedicated_used,
                        device.dedicated_total,
                        device.shared_used
                    ),
                )
                .is_text_selection_enabled(true)
                .into(),
            );
        } else {
            rows.push(caption(p, "Memory capacity unavailable for this adapter.").into());
        }
    } else {
        rows.push(caption(p,"The selected adapter is unavailable at this time. Choose an observed adapter to inspect it.").into());
    }
    Some(cards::box_view(
        p,
        StackPanel::new().spacing(9.).children(rows),
        env.settings.display.compact,
    ))
}
