//! Data marks and their readable, selectable equivalents share a projection.
#![deny(unsafe_code)]
use super::{
    cards::{bar, box_view, caption, title},
    palette_colors::Palette,
};
use wfdiag_native_issues::guidance::facts::{Datum, State, TaskFacts};
use windows_reactor::*;

pub(crate) fn datum(p: Palette, item: &Datum) -> View {
    let ink = match item.state {
        State::Neutral => p.text,
        State::Confirmed => p.ok,
        State::Attention => p.warn,
        State::Unavailable => p.secondary,
    };
    let mut content = vec![
        Grid::new()
            .columns([GridLength::Star(1.), GridLength::Star(1.3)])
            .column_spacing(10.)
            .children((
                caption(p, &item.label).is_text_selection_enabled(true),
                title(p, &item.value)
                    .font_size(13.)
                    .grid_column(1)
                    .foreground(ink)
                    .text_alignment(TextAlignment::Right)
                    .is_text_selection_enabled(true),
            ))
            .into(),
    ];
    if let Some(amount) = item.percent() {
        content.push(bar(p, amount, p.series));
    }
    let measured = StackPanel::new().spacing(4.).children(content);
    if let Some(local) = item.device_detail.as_ref() {
        Expander::new()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .automation_name(format!("Device details for {}", item.label))
            .header(measured)
            .content(caption(p, local).is_text_selection_enabled(true))
            .into()
    } else {
        measured.into()
    }
}

pub(crate) fn facts(p: Palette, name: &str, f: &TaskFacts, limit: usize, compact: bool) -> View {
    let mut rows = vec![
        title(p, name).into(),
        caption(
            p,
            format!(
                "{} · {} UTC · {} ms · {} B",
                if f.historical {
                    "Historical"
                } else {
                    "Measured"
                },
                f.at.format("%Y-%m-%d %H:%M:%S"),
                f.duration_ms,
                f.output_bytes
            ),
        )
        .into(),
    ];
    let visible = if limit < 8 { 2 } else { 12 };
    rows.extend(f.maps.iter().take(visible).map(|map| partition_map(p, map)));
    if !f.updates.is_empty() {
        rows.push(
            caption(
                p,
                "Attempts · oldest to newest. Expand an update for each result.",
            )
            .into(),
        );
        rows.extend(
            f.updates
                .iter()
                .take(visible)
                .map(|group| update_history(p, group)),
        );
    }
    rows.extend(f.rows.iter().take(limit).map(|row| datum(p, row)));
    if f.rows.len() > limit || f.updates.len() > visible || f.maps.len() > visible {
        rows.push(caption(p, "Open the task for more details.").into());
    }
    box_view(p, StackPanel::new().spacing(8.).children(rows), compact)
}

/// A byte-position axis ends at the last reported partition. Unreported
/// space has its own track and is never presented as reusable free space.
fn partition_map(p: Palette, map: &wfdiag_native_issues::guidance::facts::DiskMap) -> View {
    let mut columns = Vec::new();
    let mut segments = Vec::new();
    let mut lines = Vec::new();
    let mut index = 0;
    for (slot, extent) in map.extents.iter().enumerate() {
        let (name, ink) = match &extent.partition {
            Some(kind) => {
                index += 1;
                let color = if index % 2 == 1 {
                    p.series
                } else {
                    p.secondary
                };
                (format!("{index} · {kind}"), color)
            }
            None => ("Unreported interval".into(), p.track),
        };
        let interval = format!("{} · {} B at byte {}", name, extent.len, extent.start);
        columns.push(GridLength::Star(extent.len as f64 / map.end() as f64));
        segments.push(
            Border::new()
                .grid_column(slot as i32)
                .background(ink)
                .height(16.)
                .tooltip(&interval),
        );
        lines.push(caption(p, interval).is_text_selection_enabled(true).into());
    }
    let label = format!("Disk {} · {index} reported partitions", map.index);
    Expander::new()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .automation_name(format!("Show byte offsets for disk {}", map.index))
        .header(StackPanel::new().spacing(6.).children((
            title(p, label).font_size(13.),
            Grid::new().columns(columns).children(segments),
            caption(
                p,
                format!(
                    "Byte 0 to {} · End of reported layout",
                    map.end().saturating_sub(1)
                ),
            ),
        )))
        .content(StackPanel::new().spacing(6.).children(lines))
        .into()
}

/// Ordered attempts use equal-width marks. Each one has an exact timestamp
/// and result. No gap between attempts implies elapsed time or progress.
fn update_history(p: Palette, group: &wfdiag_native_issues::guidance::facts::UpdateGroup) -> View {
    let mut detail: Vec<View> = vec![];
    if let Some(guid) = &group.guid {
        detail.push(
            caption(p, format!("Update ID · {guid}"))
                .is_text_selection_enabled(true)
                .into(),
        );
    }
    if group.earlier != 0 {
        detail.push(caption(p, format!("{} earlier entries in Results", group.earlier)).into());
    }
    let mut blocks = Vec::new();
    for (i, step) in group.steps.iter().enumerate() {
        let (ink, height) = match step.state() {
            State::Confirmed => (p.ok, 9.),
            State::Attention => (p.warn, 5.),
            State::Neutral | State::Unavailable => (p.secondary, 3.),
        };
        let text = step.detail();
        detail.push(
            caption(p, &text)
                .is_text_selection_enabled(true)
                .foreground(ink)
                .into(),
        );
        blocks.push(
            Border::new()
                .grid_column(i as i32)
                .height(height)
                .background(ink)
                .vertical_alignment(VerticalAlignment::Bottom)
                .corner_radius(2.)
                .tooltip(text),
        );
    }
    let last = group.steps.last().map_or_else(String::new, |s| s.detail());
    Expander::new()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .automation_name(format!("Show attempts · {}", group.title))
        .header(
            StackPanel::new().spacing(5.).children((
                title(p, &group.title).font_size(13.),
                Grid::new()
                    .columns(vec![GridLength::Star(1.); group.steps.len()])
                    .column_spacing(3.)
                    .children(blocks),
                caption(p, last),
            )),
        )
        .content(StackPanel::new().spacing(5.).children(detail))
        .into()
}

/// Shape as well as color indicates a missing observation. Full per-stage
/// names and results are available in the area opened by the parent tile.
pub(crate) fn state_strip(p: Palette, states: &[State]) -> View {
    let n = states.len().clamp(1, 16);
    let cells = states
        .iter()
        .take(n)
        .enumerate()
        .map(|(i, state)| {
            let (color, height) = match state {
                State::Unavailable => (p.track, 3.),
                State::Neutral => (p.secondary, 6.),
                State::Confirmed => (p.ok, 10.),
                State::Attention => (p.warn, 15.),
            };
            Border::new()
                .grid_column(i as i32)
                .vertical_alignment(VerticalAlignment::Bottom)
                .height(height)
                .background(color)
                .corner_radius(2.)
                .into()
        })
        .collect::<Vec<View>>();
    Grid::new()
        .columns(vec![GridLength::Star(1.); n])
        .column_spacing(4.)
        .children(cells)
        .into()
}

/// Larger source view, preserving the same map positions and attempt groups.
pub(crate) fn specialized(p: Palette, f: &TaskFacts) -> View {
    let mut parts = f
        .maps
        .iter()
        .map(|map| partition_map(p, map))
        .collect::<Vec<_>>();
    parts.extend(f.updates.iter().map(|group| update_history(p, group)));
    StackPanel::new().spacing(6.).children(parts).into()
}

/// Jump into an already-collected source. No command or approval is created.
pub(crate) fn delta_view(
    p: Palette,
    change: &wfdiag_app::domain::cases::SourceDifference,
    vc: &mut ViewContext<crate::app::WfdiagShell>,
) -> View {
    use crate::widgets::buttons::{Tone, Toned};
    use crate::{app::message::Message, screens::diagnostics::state::DiagnosticsMsg};
    use wfdiag_native_issues::guidance::inspect::{Choice, Mode};
    let delta = &change.delta;
    let label = format!("{} · {}", change.source.title, delta.summary());
    let mut info = vec![
        title(p, &label).font_size(13.).into(),
        caption(
            p,
            format!(
                "{} · {} → {} UTC",
                change.reference,
                change.earlier.format("%Y-%m-%d %H:%M:%S"),
                change.latest.format("%Y-%m-%d %H:%M:%S")
            ),
        )
        .into(),
    ];
    let mut parts = Vec::new();
    let mut widths = Vec::new();
    for (count, ink) in [
        (delta.added, p.series),
        (delta.changed, p.warn),
        (delta.removed, p.secondary),
    ] {
        if count != 0 {
            parts.push(
                Border::new()
                    .grid_column(widths.len() as i32)
                    .background(ink)
                    .height(8.)
                    .corner_radius(2.)
                    .into(),
            );
            widths.push(GridLength::Star(count as f64));
        }
    }
    if !parts.is_empty() {
        info.push(
            Grid::new()
                .columns(widths)
                .column_spacing(3.)
                .children(parts)
                .into(),
        );
    }
    for example in delta.examples.iter().take(2) {
        info.push(caption(p, example).foreground(p.text).into());
    }
    Button::new()
        .tone(p, Tone::Secondary)
        .automation_name(format!("Inspect changes · {label}"))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::xy(12., 10.))
        .content(StackPanel::new().spacing(6.).children(info))
        .on_click(vc.message(Message::Diagnostics(DiagnosticsMsg::OpenReading(
            change.source.id.into(),
            Choice::SetMode(Mode::Differences),
        ))))
        .into()
}
