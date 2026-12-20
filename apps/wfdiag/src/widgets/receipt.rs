//! One measured result surface for the active case, saved cases and Issues.
#![deny(unsafe_code)]

use super::{
    cards::{bar, box_view, caption, grid, title},
    palette_colors::Palette,
};
use crate::app::screen::ShellEnv;
use wfdiag_native_issues::{
    Timestamp,
    guidance::{
        Case, Outcome,
        readings::{bytes_text, percent},
        receipts::{Execution, LocationPair, Observation},
    },
    issue_detector::MIN_FREE_PERCENT,
};
use wfdiag_ui_core::ActionPreview;
use windows_reactor::*;

fn at(time: Timestamp) -> String {
    format!("{} UTC", time.format("%Y-%m-%d %H:%M:%S"))
}

fn reading(p: Palette, heading: &str, sample: &Observation) -> View {
    let v = &sample.volume;
    StackPanel::new()
        .spacing(4.)
        .children((
            caption(p, format!("{heading} · {}", at(sample.at))),
            title(
                p,
                format!(
                    "{}   {} free · {}",
                    v.name,
                    bytes_text(v.free),
                    v.free_label()
                ),
            ),
            bar(
                p,
                v.free_percent().unwrap_or_default(),
                if v.low() { p.err } else { p.ok },
            ),
            caption(p, format!("{} / {} B", v.free, v.capacity)).is_text_selection_enabled(true),
        ))
        .into()
}

fn pair(p: Palette, name: &str, before: u64, after: Option<u64>, bytes: bool) -> View {
    let max = before.max(after.unwrap_or(0));
    let mut rows = vec![title(p, name).into()];
    for (label, value) in [("Before", Some(before)), ("After", after)] {
        let Some(v) = value else {
            rows.push(caption(p, "After · No comparable value").into());
            continue;
        };
        let s = if bytes {
            format!("{} · {v} B", bytes_text(v))
        } else {
            format!("{v} entries")
        };
        rows.push(
            caption(p, format!("{label} · {s}"))
                .is_text_selection_enabled(true)
                .into(),
        );
        if let Some(amount) = percent(v, max) {
            rows.push(bar(p, amount, p.series));
        }
    }
    StackPanel::new().spacing(4.).children(rows).into()
}

fn verification_panel(
    p: Palette,
    evidence: &wfdiag_native_issues::guidance::outcomes::Evidence,
    compact: bool,
) -> View {
    let mut body = vec![
        title(p, "Check the original subjects").into(),
        caption(
            p,
            format!(
                "Before · {}  /  After · {}",
                at(evidence.at),
                evidence
                    .checked
                    .map_or_else(|| "Awaiting check".to_owned(), at)
            ),
        )
        .into(),
    ];
    let mut rows = Vec::new();
    if let Some(first) = &evidence.first {
        let mut results = Vec::new();
        for (row, value) in evidence.rows.iter().zip(&first.observed) {
            let value = value.as_ref().map_or("Unavailable", |v| v.value.as_str());
            results.push(
                caption(p, format!("{} · {value}", row.before.name))
                    .is_text_selection_enabled(true)
                    .into(),
            );
        }
        let heading = format!("First check · {}", at(first.at));
        body.push(
            Expander::new()
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .automation_name(&heading)
                .header(caption(p, heading))
                .content(StackPanel::new().spacing(5.).children(results))
                .into(),
        );
    }
    for pair in &evidence.rows {
        let before = &pair.before;
        let item = |label: &str, value: &wfdiag_native_issues::guidance::outcomes::Signal| {
            let date = value
                .when
                .map_or_else(String::new, |t| format!(" · {}", at(t)));
            caption(p, format!("{label} · {}{date}", value.value))
                .is_text_selection_enabled(true)
                .foreground(p.text)
        };
        let result = if let Some(next) = pair.after.as_ref() {
            item("After", next)
        } else if evidence.checked.is_some() {
            caption(p, "After · No matching result").foreground(p.warn)
        } else {
            caption(p, "After · Awaiting check")
        };
        let tile = StackPanel::new().spacing(4.).children((
            title(p, &before.name).font_size(13.),
            item("Before", before),
            result,
        ));
        rows.push(
            Border::new()
                .background(p.card_strong)
                .padding(Thickness::xy(10., 8.))
                .corner_radius(6.)
                .content(tile)
                .into(),
        );
    }
    if !rows.is_empty() {
        let count = if compact || rows.len() == 1 { 1 } else { 2 };
        body.push(grid(rows, count));
    }
    if !evidence.can_verify() {
        body.push(
            caption(
                p,
                "The available checks cannot establish the outcome of this action.",
            )
            .into(),
        );
    } else if evidence.checked.is_some() && !evidence.verified() {
        body.push(
            caption(
                p,
                "The new reading did not confirm recovery for every required subject.",
            )
            .into(),
        );
    }
    StackPanel::new().spacing(8.).children(body).into()
}

fn step_summary(
    p: Palette,
    states: &[wfdiag_native_issues::guidance::outcomes::StepState],
) -> View {
    use wfdiag_native_issues::guidance::{facts::State, outcomes::StepState};
    let marks = states
        .iter()
        .map(|s| match s {
            StepState::Done | StepState::Already => State::Confirmed,
            StepState::Failed => State::Attention,
            StepState::Cancelled => State::Unavailable,
        })
        .collect::<Vec<_>>();
    let text = states
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{} · {}", i + 1, s.label()))
        .collect::<Vec<_>>()
        .join("   ");
    let strips = marks
        .chunks(16)
        .map(|part| super::evidence::state_strip(p, part))
        .collect::<Vec<_>>();
    StackPanel::new()
        .spacing(5.)
        .children((
            title(p, "Command steps").font_size(13.),
            StackPanel::new().spacing(4.).children(strips),
            caption(p, text).is_text_selection_enabled(true),
        ))
        .into()
}

pub(crate) fn result(p: Palette, case: &Case, index: usize, compact: bool) -> Option<View> {
    let step = case.attempts.get(index)?;
    let receipt = case.receipt(index);
    let status = case.measured_outcome(index)?;
    let command = receipt.map_or("Earlier action", |r| r.execution.label());
    let color = match status {
        Outcome::Failed => p.err,
        Outcome::Cleared => p.ok,
        Outcome::StillDetected | Outcome::Unverified | Outcome::RestartUnverified => p.warn,
        _ => p.accent,
    };
    let mut rows = vec![
        title(p, format!("{} · {}", step.label(), at(step.at))).into(),
        caption(p, format!("{command} · {}", status.label()))
            .font_size(15.)
            .foreground(color)
            .font_weight(FontWeight::SEMI_BOLD)
            .into(),
    ];
    if let Some(receipt) = receipt {
        if let Some(original) = receipt.initial_verdict.filter(|verdict| *verdict != status) {
            rows.push(caption(p,format!(
                "First verification · {}. The current assessment has changed since that check.", original.label()
            )).into());
        }
        if !receipt.steps.is_empty() {
            rows.push(step_summary(p, &receipt.steps));
        }
        if let Some(checks) = &receipt.evidence {
            rows.push(verification_panel(p, checks, compact));
        }
        if let Some(metric) = &receipt.metric {
            rows.push(title(p, metric.kind.label()).into());
            let scale = metric.kind.scale(metric.before, metric.after);
            for (label, n, when) in [
                ("Before", Some(metric.before), Some(metric.at)),
                ("After", metric.after, receipt.checked_at),
            ] {
                if let Some(n) = n {
                    let timestamp =
                        when.map_or_else(String::new, |time| format!(" · {}", at(time)));
                    rows.push(
                        caption(
                            p,
                            format!("{label} · {}{timestamp}", metric.kind.display(n)),
                        )
                        .is_text_selection_enabled(true)
                        .into(),
                    );
                    if let Some(amount) = percent(n, scale) {
                        rows.push(bar(p, amount, p.series));
                    }
                } else {
                    rows.push(caption(p, "After · No matching observation").into());
                }
            }
        }
        if let Some(before) = &receipt.before {
            let mut pair = vec![reading(p, "Before", before)];
            if let Some(after) = &receipt.after {
                pair.push(reading(p, "After", after));
            } else {
                pair.push(
                    StackPanel::new()
                        .spacing(4.)
                        .children((
                            title(p, "After · unavailable"),
                            caption(p, "No matching measurement was available."),
                        ))
                        .into(),
                );
            }
            rows.push(grid(pair, if compact { 1 } else { 2 }));
            rows.push(title(p, receipt.detail()).into());
        }
        if let Some(q) = &receipt.location {
            rows.push(pair(
                p,
                &format!("{} · {}", q.drive, q.id.label()),
                q.before,
                q.after,
                true,
            ));
        }
        if let Some((n, next)) = receipt.counts {
            rows.push(pair(
                p,
                "Temporary folder",
                n as u64,
                next.map(|v| v as u64),
                false,
            ));
        }
        if receipt.execution == Execution::Partial {
            rows.push(caption(p,"Only some steps completed. Review the individual steps before trying anything else.").foreground(p.warn).into());
        }
        if let Some(t) = receipt.checked_at {
            rows.push(caption(p, format!("Check attempted · {}", at(t))).into());
        }
    }
    if let Some(plan) = wfdiag_native_issues::guidance::outcomes::plan(&step.action_id) {
        rows.push(title(p, plan.section).font_size(13.).into());
        rows.push(caption(p, plan.next).into());
    }
    rows.push(caption(p, status.follow_up()).into());
    if let Some(answer) = case.feedback_for_attempt(index) {
        rows.push(
            caption(
                p,
                format!("You reported {} · {}", answer.answer.label(), at(answer.at)),
            )
            .into(),
        );
    }
    Some(box_view(
        p,
        StackPanel::new().spacing(8.).children(rows),
        compact,
    ))
}

/// Additional local context only. This is never passed back as an approval.
pub(crate) fn preview(env: &ShellEnv<'_>, action: &ActionPreview) -> Vec<View> {
    let p = env.palette;
    let mut controls = Vec::new();
    if let Some(case) = env.guidance.current.as_ref().filter(|case| {
        Some(case.session_id.as_str()) == env.scan.session_id && env.scan.overview.is_some()
    }) {
        if let Some(baseline) = case.review_volume(action.issue_id.as_deref()) {
            controls.push(reading(p, "Current scan", &baseline));
            controls.push(caption(p,format!("Recheck all measured volumes. Each needs at least {MIN_FREE_PERCENT}% free. A folder size cannot predict how much space will be recovered.")).into());
        }
        if let Some(folder) =
            LocationPair::capture(case, action.issue_id.as_deref(), &action.remediation.id)
        {
            let stamp = folder
                .at
                .map_or_else(String::new, |t| format!(" · {}", at(t)));
            controls.push(
                caption(
                    p,
                    format!(
                        "{} · {} · {} ({} B){stamp}",
                        folder.drive,
                        folder.id.label(),
                        bytes_text(folder.before),
                        folder.before
                    ),
                )
                .is_text_selection_enabled(true)
                .into(),
            );
            controls.push(caption(p,"The amount recovered can differ from the folder size. Compare only a fresh breakdown on the same volume.").into());
        }
        if let Some(metric) = case.review_metric(action.issue_id.as_deref()) {
            controls.push(
                caption(
                    p,
                    format!(
                        "{} · {} · {}",
                        metric.kind.label(),
                        metric.kind.display(metric.before),
                        at(metric.at)
                    ),
                )
                .into(),
            );
        }
    }
    if action.remediation.id == "clear_temp_files" {
        controls.push(caption(p,"Only the current user’s configured temp folder is targeted. This skips locked items and leaves other folders and the Recycle Bin alone. There is no undo.").foreground(p.warn).into());
    }
    if let Some(plan) = wfdiag_native_issues::guidance::outcomes::plan(&action.remediation.id) {
        controls.push(caption(p, format!("{} · {}", plan.section, plan.next)).into());
    }
    let access = if action.remediation.admin_required {
        "Administrator"
    } else {
        "Standard access"
    };
    let stop = if action.remediation.cancellable {
        "Can request Stop"
    } else {
        "Cannot interrupt this step"
    };
    let restart = if action.remediation.requires_restart {
        "Restart required"
    } else {
        "No restart expected"
    };
    controls.push(caption(p, format!("{access} · {stop} · {restart}")).into());
    controls
}
