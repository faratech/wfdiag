//! Area-specific instrument panels and links to the exact source record.
use super::{
    Case, DiagnosticsScreen, Message, Msg, ShellEnv, WfdiagShell, button, grid, panel,
    section_label, text, title, width,
};
use crate::widgets::{
    buttons::{Tone, Toned},
    cards,
    palette_colors::Palette,
};
use wfdiag_app::domain::dashboard::Topic;
use wfdiag_app::domain::recording_link::{Recorder, RecordingLink};
use wfdiag_native_issues::guidance::{
    Area,
    facts::State,
    inspect::{Form, Panel, Point},
};
use windows_reactor::*;

fn mark(p: Palette, row: &Point) -> Color {
    match row.state {
        State::Attention => p.warn,
        State::Unavailable => p.muted,
        State::Confirmed => p.ok,
        State::Neutral => p.series,
    }
}
fn cell(
    p: Palette,
    item: &Point,
    task: &str,
    column: bool,
    vc: &mut ViewContext<WfdiagShell>,
) -> View {
    let ink = mark(p, item);
    let mut content = Vec::new();
    if !column {
        content.push(cards::caption(p, &item.name).into());
    }
    content.push(
        title(p, &item.value)
            .font_size(13.)
            .foreground(if item.state == State::Neutral {
                p.text
            } else {
                ink
            })
            .into(),
    );
    if let Some(n) = item.fraction {
        if column {
            content.push(
                Grid::new()
                    .height(74.)
                    .rows([GridLength::Star(100. - n), GridLength::Star(n)])
                    .children((Border::new().grid_row(1).background(ink).corner_radius(3.),))
                    .into(),
            );
        } else {
            content.push(cards::bar(p, n, ink));
        }
    }
    if column {
        content.push(cards::caption(p, &item.name).into());
    }
    Button::new()
        .tone(p, Tone::Secondary)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .vertical_alignment(VerticalAlignment::Stretch)
        .padding(Thickness::xy(9., 8.))
        .automation_name(format!("Details · {} · {}", item.name, item.value))
        .automation_help_text("Open the measured source in Results")
        .content(StackPanel::new().spacing(5.).children(content))
        .on_click(vc.message(Message::Diagnostics(Msg::OpenReading(
            task.into(),
            item.choice.clone(),
        ))))
        .into()
}

fn preview(p: Palette, chart: &Panel, w: f64, vc: &mut ViewContext<WfdiagShell>) -> View {
    let count = chart.points.len();
    let columns = chart.form == Form::Columns
        && w >= 115. * count as f64
        && chart
            .points
            .iter()
            .all(|r| r.fraction.is_some() && r.name.chars().count() <= 22);
    let cells = chart
        .points
        .iter()
        .map(|point| cell(p, point, chart.task, columns, vc))
        .collect();
    let n = if columns {
        count
    } else if chart.form == Form::Distribution || w < 440. {
        1
    } else if chart.form == Form::Stages && w > 860. {
        4
    } else if w > 750. && count.is_multiple_of(3) {
        3
    } else {
        2
    };
    let open = vc.message(Message::Diagnostics(Msg::Inspect(chart.task.into())));
    let label = format!(
        "Inspect {} · {} UTC",
        chart.label,
        chart.at.format("%Y-%m-%d %H:%M:%S")
    );
    let mut body = vec![
        title(p, chart.label).into(),
        cards::caption(p, &chart.note).into(),
        grid(cells, n.min(count).max(1)),
    ];
    body.push(
        Button::new()
            .tone(p, Tone::Ghost)
            .content(cards::caption(p, &label).foreground(p.accent))
            .automation_name(&label)
            .on_click(open)
            .into(),
    );
    panel(p, body)
}

pub(super) fn instruments(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    area: Area,
    topic: Topic,
    case: &Case,
    views: &mut Vec<View>,
) {
    let p = env.palette;
    let panels = case.visible_panels(area, |id| topic.shows(area, id));
    let has_columns = panels.iter().any(|s| s.form == Form::Columns);
    if panels.is_empty() {
        return;
    }
    let split = width(env) > 950. && !has_columns;
    let w = if split {
        (width(env) - 12.) / 2.
    } else {
        width(env)
    };
    let bodies = panels
        .iter()
        .map(|chart| preview(p, chart, w - 32., vc))
        .collect::<Vec<_>>();
    if split {
        views.push(grid(bodies, 2));
    } else {
        views.extend(bodies);
    }
}

impl DiagnosticsScreen {
    pub(super) fn explore_area(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        area: Area,
        case: &Case,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let recorder = match area {
            Area::Network => Some((Recorder::Connection, "Open dropout recorder")),
            Area::Performance => Some((Recorder::Performance, "Open slowdown recorder")),
            _ => None,
        };
        if self.topic == Topic::Overview
            && let Some((kind, label)) = recorder
        {
            views.push(button(
                p,
                label,
                vc.message(Message::Diagnostics(Msg::OpenRecorder(
                    RecordingLink::from_case(case, kind),
                ))),
            ));
        }
        if area == Area::Network && self.topic == Topic::Overview {
            let drop = &env.telemetry.dropout;
            if drop.recording || drop.samples > 0 {
                views.push(section_label(p, "Recorded connection intervals").into());
                views.push(env.telemetry.period_chart(env, vc));
            }
        }
        let changes = self
            .guidance
            .source_differences
            .iter()
            .filter(|c| c.source.area == area && self.topic.shows(area, c.source.id))
            .map(|d| crate::widgets::evidence::delta_view(p, d, vc))
            .collect::<Vec<_>>();
        if !changes.is_empty() {
            views.push(section_label(p, "Observed changes").into());
            views.push(grid(changes, if width(env) > 800. { 2 } else { 1 }));
        }
        for trend in &self.guidance.trends {
            let eligible = match trend.source {
                Some("boot_performance") => matches!(area, Area::Stability | Area::Performance),
                Some("battery_report") => area == Area::Hardware,
                None => area == Area::Performance,
                _ => false,
            };
            if !eligible
                || trend.points.is_empty()
                || !trend.source.map_or(self.topic == Topic::Overview, |task| {
                    self.topic.shows(area, task)
                })
            {
                continue;
            }
            let mut rows = vec![
                title(p, trend.title).into(),
                text(p, &trend.detail)
                    .foreground(if trend.attention { p.warn } else { p.secondary })
                    .into(),
            ];
            rows.extend(
                trend
                    .points
                    .iter()
                    .map(|item| crate::widgets::evidence::datum(p, item)),
            );
            views.push(panel(p, rows));
        }
    }
}
