//! Shared card and statistic surfaces.

#![deny(unsafe_code)]

use crate::screens::monitor::view::{monitor_axis, monitor_chart};
use crate::widgets::chrome::section_label;
use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{CAPTION, CARD_RADIUS, KPI_VALUE};
use windows_reactor::*;

pub(crate) struct MetricChart<'a> {
    pub(crate) series: &'a [f64],
    pub(crate) max: f64,
    pub(crate) time_labels: &'a [String; 5],
    /// The right-hand value scale: top, middle and zero.
    pub(crate) scale: [String; 3],
}

/// One telemetry card: an uppercase label and muted hint on the left, the
/// current value on the right, and a chart that stretches to whatever height
/// the grid gives the card.
///
/// `hint_tooltip` carries the full text when the hint is a shortened form
/// (the NPU's run-on product name).
#[allow(clippy::too_many_arguments)]
pub(crate) fn metric_card(
    palette: Palette,
    name: &str,
    hint: &str,
    hint_tooltip: Option<&str>,
    value: &str,
    unit: &'static str,
    chart: MetricChart<'_>,
    height: f64,
) -> View {
    let MetricChart {
        series,
        max,
        time_labels,
        scale,
    } = chart;
    let hint_view: View = {
        let text = TextBlock::new()
            .text(hint)
            .font_size(CAPTION)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::NoWrap)
            .text_trimming(TextTrimming::CharacterEllipsis);
        match hint_tooltip {
            Some(full) if full != hint => View::from(text).tooltip(full),
            _ => text.into(),
        }
    };
    Border::new()
        .height(height)
        .background(palette.card)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .padding(Thickness::new(16.0, 14.0, 16.0, 12.0))
        .automation_name(format!("{name} {value} {unit}"))
        .content(
            Grid::new()
                .rows([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                .row_spacing(10.0)
                .children((
                    Grid::new()
                        .columns([GridLength::Star(1.0), GridLength::Auto])
                        .column_spacing(12.0)
                        .children((
                            StackPanel::new().spacing(3.0).children((
                                section_label(palette, name).foreground(palette.secondary),
                                hint_view,
                            )),
                            StackPanel::new()
                                .grid_column(1)
                                .orientation(Orientation::Horizontal)
                                .spacing(4.0)
                                .vertical_alignment(VerticalAlignment::Top)
                                .children((
                                    TextBlock::new()
                                        .text(value)
                                        .font_size(KPI_VALUE)
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .vertical_alignment(VerticalAlignment::Bottom),
                                    TextBlock::new()
                                        .text(unit)
                                        .margin(Thickness::new(0.0, 0.0, 0.0, 4.0))
                                        .font_size(CAPTION)
                                        .foreground(palette.muted)
                                        .vertical_alignment(VerticalAlignment::Bottom),
                                )),
                        )),
                    Border::new()
                        .grid_row(1)
                        .content(monitor_chart(palette, series, max, &scale)),
                    Border::new()
                        .grid_row(2)
                        .content(monitor_axis(palette, time_labels)),
                )),
        )
        .into()
}
