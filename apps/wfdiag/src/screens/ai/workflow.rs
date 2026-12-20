//! A local, reviewable task list. The provider reply is never rendered here.
#![deny(unsafe_code)]

use super::state::AiMsg;
use crate::app::{WfdiagShell, message::Message, screen::ShellEnv, state::Page};
use crate::widgets::{
    buttons::{Tone, Toned},
    cards::{bar, box_view, caption, selection, title},
    chrome::{empty_view, estimated_label_width, flow_rows, page_header_with},
    palette_colors::Palette,
    typography::{BODY, SECTION},
};
use wfdiag_app::domain::workflow::{Decision, Phase, Step, Workflow};
use windows_reactor::*;

pub(crate) fn return_strip(p: Palette, plan: &Workflow, vc: &mut ViewContext<WfdiagShell>) -> View {
    let text = plan.next().map_or_else(
        || plan.status.clone(),
        |step| {
            format!(
                "Plan · {} of {} · {}",
                plan.current + 1,
                plan.steps.len(),
                step.label
            )
        },
    );
    Border::new()
        .background(p.accent_surface)
        .padding(Thickness::xy(14., 5.))
        .content(
            Grid::new()
                .columns([GridLength::Star(1.), GridLength::Auto])
                .column_spacing(8.)
                .children((
                    caption(p, text)
                        .foreground(p.accent_on_surface)
                        .vertical_alignment(VerticalAlignment::Center),
                    Button::new()
                        .grid_column(1)
                        .tone(p, Tone::Secondary)
                        .automation_name("Return to plan")
                        .content("Return to plan")
                        .on_click(vc.message(Message::Ai(AiMsg::ReturnToPlan))),
                )),
        )
        .into()
}

fn step_row(p: Palette, index: usize, step: &Step, current: bool, stopped: bool) -> View {
    let detail = step.outcome.as_deref().unwrap_or({
        if stopped {
            "Not completed"
        } else {
            step.detail.as_str()
        }
    });
    let number = Border::new()
        .width(32.)
        .height(32.)
        .corner_radius(16.)
        .vertical_alignment(VerticalAlignment::Top)
        .background(if current {
            p.accent_surface
        } else {
            p.subtle_hover
        })
        .content(
            TextBlock::new()
                .text((index + 1).to_string())
                .font_size(SECTION)
                .font_weight(FontWeight::SEMI_BOLD)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .foreground(if current {
                    p.accent_on_surface
                } else {
                    p.secondary
                }),
        );
    let line = StackPanel::new().grid_column(1).spacing(3.).children((
        title(p, &step.label),
        caption(p, detail).is_text_selection_enabled(true),
    ));
    selection(
        p,
        current,
        box_view(
            p,
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.)])
                .column_spacing(12.)
                .children((number, line)),
            false,
        ),
    )
}

fn actions(env: &ShellEnv<'_>, plan: &Workflow, vc: &mut ViewContext<WfdiagShell>) -> View {
    let p = env.palette;
    let mut buttons = Vec::new();
    let mut add = |label: &str, tone: Tone, decision: Decision| {
        let width = estimated_label_width(label, BODY, 30.);
        let button = Button::new()
            .tone(p, tone)
            .automation_name(label)
            .content(label)
            .on_click(vc.message(Message::Ai(AiMsg::Workflow(plan.ticket, decision))));
        buttons.push((button.into(), width));
    };
    if plan.phase.finished() {
        add("Back to chat", Tone::Primary, Decision::Close);
    } else {
        if let Some(label) = plan.action_label() {
            add(label, Tone::Primary, Decision::Advance);
        }
        if matches!(
            plan.phase,
            Phase::Ready | Phase::Blocked | Phase::Connectivity | Phase::AtControl
        ) {
            add("Skip step", Tone::Secondary, Decision::Skip);
        }
        add(
            if plan.phase == Phase::Review && plan.current == 0 {
                "Cancel plan"
            } else {
                "Stop plan"
            },
            Tone::Ghost,
            Decision::Stop,
        );
    }
    let width = (env.window_size.width - if env.narrow { 88. } else { 300. }).clamp(260., 800.);
    flow_rows(buttons, width, 8., HorizontalAlignment::Left)
}

pub(super) fn workspace(
    env: &ShellEnv<'_>,
    plan: &Workflow,
    vc: &mut ViewContext<WfdiagShell>,
) -> View {
    let p = env.palette;
    let total = plan.steps.len();
    let header = page_header_with(
        p,
        Page::Ai,
        caption(
            p,
            format!("Plan · {} of {total} steps reviewed", plan.current),
        ),
        empty_view(),
    );
    let mut rows = Vec::<View>::new();
    if env.scan.has_results
        && !env.scan.busy
        && plan.steps.iter().take(plan.current).any(|s| {
            matches!(
                s.operation,
                wfdiag_app::domain::workflow::Operation::Check(_)
                    | wfdiag_app::domain::workflow::Operation::Scan(_)
            )
        })
    {
        rows.push(
            Button::new()
                .tone(p, Tone::Secondary)
                .content("View current readings")
                .automation_name("View current readings")
                .on_click(vc.message(Message::Ai(AiMsg::ViewPlanReadings(plan.ticket))))
                .into(),
        );
    }
    if !plan.phase.finished() {
        rows.push(caption(p, &plan.notice).into());
    }
    for (i, step) in plan.steps.iter().enumerate() {
        let active = i == plan.current && !plan.phase.finished() && plan.phase != Phase::Review;
        rows.push(step_row(p, i, step, active, plan.phase == Phase::Stopped));
    }
    let progress = if plan.phase == Phase::Checking && env.scan.total != 0 {
        let done = env.scan.completed;
        let count = env.scan.total;
        StackPanel::new()
            .spacing(4.)
            .children((
                caption(
                    p,
                    format!(
                        "{done} of {count} checks · {}",
                        env.scan.current_task.unwrap_or("Assessing results")
                    ),
                ),
                bar(p, 100. * done as f64 / count as f64, p.accent),
            ))
            .into()
    } else {
        empty_view()
    };
    let step = plan
        .next()
        .filter(|_| plan.phase != Phase::Review)
        .map_or_else(empty_view, |step| title(p, &step.label).into());
    let footer = StackPanel::new()
        .grid_row(2)
        .margin(Thickness::new(0., 12., 0., 4.))
        .spacing(7.)
        .children((
            step,
            caption(p, &plan.status)
                .foreground(
                    if matches!(plan.phase, Phase::Blocked | Phase::Connectivity) {
                        p.warn
                    } else {
                        p.text
                    },
                )
                .font_size(BODY),
            progress,
            actions(env, plan, vc),
        ));
    Grid::new()
        .rows([GridLength::Auto, GridLength::Star(1.), GridLength::Auto])
        .children((
            header,
            ScrollViewer::new()
                .grid_row(1)
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .content(
                    StackPanel::new()
                        .spacing(8.)
                        .margin(Thickness::new(0., 0., 12., 0.))
                        .children(rows),
                ),
            footer,
        ))
        .into()
}
