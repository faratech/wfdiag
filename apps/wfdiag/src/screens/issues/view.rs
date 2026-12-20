//! The Issues page: detected issues, remediation, and maintenance.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::consts::{ISSUE_SHIELD_DARK, ISSUE_SHIELD_LIGHT};
use crate::app::message::Message;
use crate::app::policy::action_run_status_text;
use crate::app::screen::ShellEnv;
use crate::app::shell_msg::ShellMsg;
use crate::app::state::{FixPlanActionSelection, IssuePrioritizationDisplay, Page};
use crate::screens::ai::view::report_provider_attribution;
use crate::screens::diagnostics::state::DiagnosticsMsg;
use crate::screens::issues::state::{IssuesMsg, IssuesScreen};
use crate::widgets::badges::{status_dot, status_pill, tag};
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::chrome::{
    estimated_label_width, fa_icon_label, flow_rows, page_header, page_header_with, section_label,
};
use crate::widgets::icons::{self, FaIcon};
use crate::widgets::markdown_render::{MarkdownStyle, render_markdown_lite};
use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{
    BODY, CAPTION, CARD_RADIUS, DISPLAY, LABEL, MONOSPACE_FONT, ROW_RADIUS, SECTION,
};
use std::collections::{HashMap, HashSet};
use wfdiag_native_ai_analysis::ValidatedFixPlan;
use wfdiag_native_issues::auto_fix::safe_fix_plan;
use wfdiag_native_issues::correlation::{cause_hint, likely_cause};
use wfdiag_native_issues::next_steps::{
    DO_THIS_FIRST_LIMIT, InAppAction, in_app_action, ranked_issues,
};
use wfdiag_native_issues::overview::{CheckGap, ScanOverview};
use wfdiag_native_issues::projection::{IssueCounts, project_issues, unknown_check_hint};
use wfdiag_native_issues::{Issue, IssueSeverity, RemediationSummary, RemediationTier};
use wfdiag_native_remediation::broker::{ActionRequest, MAX_BATCH_ACTIONS};
use wfdiag_native_remediation::remediation;
use wfdiag_native_remediation::runtime::{
    ActionItemRun, ActionItemStatus, ActionRunStatus, ActionRunSummary,
};
use windows_reactor::*;

impl IssuesScreen {
    pub(crate) fn maintenance_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        selected: Option<&str>,
    ) -> View {
        let p = env.palette;
        let mut items=vec![
            crate::widgets::cards::title(p,"Maintenance tools").into(),
            crate::widgets::cards::caption(p,"Optional Windows tools and repairs. Choose one to review its scope and permissions.").into(),
        ];
        if self.active_run.is_some() || !self.run_history.is_empty() {
            items.push(action_run_panel(
                p,
                self.active_run.as_ref(),
                &self.run_history,
                &self.expanded_runs,
                &self.verifications,
                vc.message(Message::Issues(IssuesMsg::CancelActionRun)),
                vc.callback(|(id, expanded)| {
                    Message::Issues(IssuesMsg::RunExpandedChanged {
                        run_id: id,
                        expanded,
                    })
                }),
            ));
        }
        let selected = selected.and_then(|id| self.maintenance.iter().find(|r| r.id == id));
        let rows = selected.map_or(self.maintenance.as_slice(), std::slice::from_ref);
        items.push(maintenance_card(
            p,
            rows,
            vc.callback(|r| Message::Issues(IssuesMsg::RunRemediation(r))),
        ));
        if selected.is_some() {
            items.push(
                Button::new()
                    .tone(p, Tone::Ghost)
                    .content("All maintenance tools")
                    .automation_name("All maintenance tools")
                    .on_click(vc.message(Message::Diagnostics(
                        crate::screens::diagnostics::state::DiagnosticsMsg::Section(
                            crate::screens::diagnostics::state::GuideTab::Maintenance,
                        ),
                    )))
                    .into(),
            );
        }
        StackPanel::new().spacing(12.).children(items).into()
    }

    /// Paint the page from the screen's own state plus the chrome's env.
    ///
    /// `competing_action_busy` folds in the review dialogs, which are the
    /// shell's, so the page cannot start a second remediation behind one.
    pub(crate) fn view(
        &self,
        env: &ShellEnv<'_>,
        competing_action_busy: bool,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let result = env
            .guidance
            .current
            .as_ref()
            .filter(|case| {
                Some(case.session_id.as_str()) == env.scan.session_id
                    && env.scan.overview.is_some()
                    && self.active_run.is_none()
            })
            .and_then(|case| latest_result(env, vc, case));
        issues_page(
            env.palette,
            result,
            env.guidance.current.as_deref().filter(|c| {
                Some(c.session_id.as_str()) == env.scan.session_id
                    && !env.scan.busy
                    && env.scan.overview.is_some()
            }),
            vc.callback(|id| Message::Diagnostics(DiagnosticsMsg::Inspect(id))),
            env.theme,
            &self.issues,
            &self.maintenance,
            self.fix_plan.as_ref(),
            self.fix_plan_busy,
            self.fix_plan_error.as_deref(),
            &self.prioritization,
            self.active_run.as_ref(),
            &self.run_history,
            &self.expanded_runs,
            &self.verifications,
            competing_action_busy,
            env.settings.ai_enabled,
            env.is_admin,
            self.refreshing,
            self.error.as_deref(),
            env.scan.has_results,
            self.projection_current(env.scan.session_id)
                && (env.deterministic_visual || env.scan.overview.is_some()),
            env.scan.overview,
            env.settings.network_tests_enabled,
            vc.message(Message::Diagnostics(DiagnosticsMsg::RequestQuickScan)),
            vc.callback(|value| Message::Issues(IssuesMsg::RunRemediation(value))),
            vc.callback(|value| Message::Issues(IssuesMsg::ShowProcesses(value))),
            vc.message(Message::Issues(IssuesMsg::RunSafeFixes)),
            vc.callback(|tasks| Message::Issues(IssuesMsg::RunMissingChecks(tasks))),
            vc.callback(|value| Message::Issues(IssuesMsg::AskAiAboutIssue(value))),
            vc.message(Message::Issues(IssuesMsg::Prioritize)),
            vc.message(Message::Issues(IssuesMsg::CancelPrioritization)),
            vc.message(Message::Issues(IssuesMsg::ProposeFixPlan)),
            vc.message(Message::Issues(IssuesMsg::CancelFixPlan)),
            vc.callback(|value| Message::Issues(IssuesMsg::ReviewFixPlanActions(value))),
            vc.message(Message::Issues(IssuesMsg::CancelActionRun)),
            vc.callback(|(run_id, expanded)| {
                Message::Issues(IssuesMsg::RunExpandedChanged { run_id, expanded })
            }),
            vc.message(Message::Shell(ShellMsg::RestartAsAdmin)),
        )
    }
}

fn latest_result(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    case: &wfdiag_native_issues::guidance::Case,
) -> Option<View> {
    use crate::screens::diagnostics::state::GuideTab;
    use crate::widgets::cards;
    use wfdiag_native_issues::guidance::{Outcome, SymptomAnswer};

    let p = env.palette;
    let index = case.attempts.len().checked_sub(1)?;
    let result = crate::widgets::receipt::result(
        p,
        case,
        index,
        env.narrow || env.settings.display.compact,
    )?;
    let mut body = vec![result];
    let button = |caption: &str, action| {
        Button::new()
            .tone(p, Tone::Secondary)
            .automation_name(caption)
            .content(caption.to_owned())
            .on_click(vc.message(Message::Diagnostics(action)))
            .into()
    };
    let width = env.window_size.width - if env.pane_expanded { 300. } else { 136. };
    if !env.scan.busy
        && let Some(checkpoint) = case.action_checkpoint(index)
    {
        body.push(cards::caption(p, checkpoint.label()).into());
        let answers = SymptomAnswer::ALL
            .into_iter()
            .map(|answer| {
                (
                    button(
                        answer.label(),
                        DiagnosticsMsg::RateRecheck(checkpoint.clone(), answer),
                    ),
                    if answer == SymptomAnswer::NotTried {
                        168.
                    } else {
                        110.
                    },
                )
            })
            .collect();
        body.push(cards::caption(p, "Did that help? Your answer records how the PC feels. The measured result stays separate.").into());
        body.push(flow_rows(answers, width, 6., HorizontalAlignment::Left));
    }
    let mut links = vec![];
    if !env.scan.busy
        && case.checklist.is_empty()
        && matches!(
            case.measured_outcome(index),
            Some(
                Outcome::Unverified
                    | Outcome::StillDetected
                    | Outcome::ToolOpened
                    | Outcome::AwaitingRecheck
            )
        )
    {
        links.push((
            button("Recheck without repair", DiagnosticsMsg::Recheck),
            210.,
        ));
    }
    if let Some(receipt) = case.receipt(index)
        && let Some(evidence) = &receipt.evidence
        && case
            .insights
            .measurements
            .facts
            .contains_key(&evidence.source)
        && !env.scan.busy
    {
        links.push((
            button(
                "Inspect verification evidence",
                DiagnosticsMsg::Inspect(evidence.source.clone()),
            ),
            236.,
        ));
    }
    links.push((
        button(
            "Open session timeline",
            DiagnosticsMsg::Section(GuideTab::Timeline),
        ),
        198.,
    ));
    body.push(flow_rows(links, width, 6., HorizontalAlignment::Left));
    Some(StackPanel::new().spacing(8.).children(body).into())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn issues_page(
    palette: Palette,
    latest_result: Option<View>,
    evidence: Option<&wfdiag_native_issues::guidance::Case>,
    view_evidence: Callback<String>,
    theme: WindowTheme,
    issues: &[Issue],
    maintenance: &[RemediationSummary],
    fix_plan: Option<&ValidatedFixPlan>,
    fix_plan_pending: bool,
    fix_plan_error: Option<&str>,
    issue_prioritization: &IssuePrioritizationDisplay,
    active_action_run: Option<&ActionRunSummary>,
    action_run_history: &[ActionRunSummary],
    action_expanded_runs: &HashSet<String>,
    verifications: &HashMap<String, String>,
    action_busy: bool,
    ai_enabled: bool,
    is_admin: bool,
    detection_pending: bool,
    detection_error: Option<&str>,
    has_committed_evidence: bool,
    projection_current: bool,
    overview: Option<&ScanOverview>,
    network_tests_enabled: bool,
    quick_scan: Callback<()>,
    run_remediation: Callback<ActionRequest>,
    show_processes: Callback<InAppAction>,
    run_safe_fixes: Callback<()>,
    run_missing_checks: Callback<Vec<String>>,
    ask_ai: Callback<String>,
    prioritize_issues: Callback<()>,
    cancel_issue_prioritization: Callback<()>,
    propose_fix_plan: Callback<()>,
    cancel_fix_plan: Callback<()>,
    review_fix_plan_actions: Callback<FixPlanActionSelection>,
    cancel_action_run: Callback<()>,
    set_action_run_expanded: Callback<(String, bool)>,
    restart_admin: Callback<()>,
) -> View {
    if !has_committed_evidence || issues.is_empty() {
        return issues_empty_page(
            palette,
            theme,
            has_committed_evidence,
            detection_pending,
            detection_error,
            quick_scan,
            active_action_run,
            action_run_history,
            action_expanded_runs,
            verifications,
            cancel_action_run,
            set_action_run_expanded,
        );
    }

    let projection = project_issues(issues);
    let action_busy = action_busy || !projection_current;
    let ai_enabled = ai_enabled && projection_current;
    let safe_fix_count = if action_busy {
        0
    } else {
        safe_fix_plan(issues, is_admin, MAX_BATCH_ACTIONS).action_count()
    };
    let has_detected = !projection.detected.is_empty();

    let header = page_header_with(
        palette,
        Page::Issues,
        TextBlock::new()
            .text(issues_meta_text(&projection.counts, projection_current))
            .font_size(CAPTION)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::Wrap)
            .vertical_alignment(VerticalAlignment::Center),
        issues_header_actions(
            palette,
            has_detected,
            issue_prioritization.busy,
            fix_plan_pending,
            ai_enabled,
            safe_fix_count,
            prioritize_issues,
            cancel_issue_prioritization,
            propose_fix_plan,
            cancel_fix_plan,
            run_safe_fixes,
        ),
    );
    // The header carries its own 16 px bottom margin; cancel it here so the
    // page's 16 px child spacing is not doubled under the header.
    let header = Border::new()
        .margin(Thickness::new(0.0, 0.0, 0.0, -16.0))
        .content(header);
    let mut children = vec![KeyedView::new("header", header)];

    if detection_pending {
        children.push(KeyedView::new(
            "detection-status",
            issue_detection_notice(
                palette,
                if projection_current {
                    "Rechecking issue results for the latest completed scan"
                } else {
                    "Checking the latest completed scan · showing previous scan issue results until detection finishes"
                },
                false,
            ),
        ));
    } else if let Some(error) = detection_error {
        children.push(KeyedView::new(
            "detection-status",
            issue_detection_notice(
                palette,
                &if projection_current {
                    format!("Issue refresh failed · {error} · showing the last successful results for this scan")
                } else {
                    format!("Latest issue detection failed · {error} · showing previous scan issue results")
                },
                true,
            ),
        ));
    }

    if let Some(result) = latest_result {
        children.push(KeyedView::new("verified-outcome", result));
    }
    if !is_admin {
        children.push(KeyedView::new(
            "admin-notice",
            admin_banner(palette, restart_admin),
        ));
    }

    if active_action_run.is_some() || !action_run_history.is_empty() {
        children.push(KeyedView::new(
            "action-run",
            action_run_panel(
                palette,
                active_action_run,
                action_run_history,
                action_expanded_runs,
                verifications,
                cancel_action_run,
                set_action_run_expanded.clone(),
            ),
        ));
    }

    if has_detected {
        if issue_prioritization.busy
            || issue_prioritization.text.is_some()
            || issue_prioritization.error.is_some()
        {
            children.push(KeyedView::new(
                "ai-prioritization",
                issue_prioritization_panel(palette, issue_prioritization),
            ));
        }
        if fix_plan_pending || fix_plan.is_some() || fix_plan_error.is_some() {
            children.push(KeyedView::new(
                "ai-fix-plan",
                fix_plan_panel(
                    palette,
                    issues,
                    maintenance,
                    fix_plan,
                    fix_plan_pending,
                    fix_plan_error,
                    action_busy,
                    review_fix_plan_actions,
                ),
            ));
        }
    }

    if has_detected {
        // Keep the highest priority action in its actual row. A second
        // action card used to duplicate the first three repair controls.
        let detected = ranked_issues(&projection);
        let highlight = !action_busy && detected.len() > DO_THIS_FIRST_LIMIT;
        let last = detected.len().saturating_sub(1);
        let rows = detected
            .iter()
            .enumerate()
            .map(|(index, issue)| {
                // One action: the catalog remediation, else the in-app
                // destination (the rules guarantee at most one exists).
                let action: Option<IssueAction> =
                    match (issue.remediation.as_ref(), in_app_action(&issue.id)) {
                        (Some(remediation), _) if !action_busy => {
                            let run = run_remediation.clone();
                            let request = ActionRequest {
                                issue_id: Some(issue.id.clone()),
                                remediation_id: remediation.id.clone(),
                            };
                            Some(IssueAction {
                                label: remediation.label.clone(),
                                icon: remediation_icon(remediation),
                                external: remediation.tier == RemediationTier::OpenTool,
                                on_click: Box::new(move || {
                                    run.call(request.clone());
                                }),
                            })
                        }
                        (None, Some(target)) => {
                            let show = show_processes.clone();
                            Some(IssueAction {
                                label: target.label().to_string(),
                                icon: FaIcon::Processes,
                                external: false,
                                on_click: Box::new(move || {
                                    show.call(target);
                                }),
                            })
                        }
                        _ => None,
                    };
                let ask_ai_callback = {
                    let ask_ai = ask_ai.clone();
                    let issue_id = issue.id.clone();
                    move || {
                        ask_ai.call(issue_id.clone());
                    }
                };
                // A symptom names its likely cause ahead of its own
                // recommendation.
                let recommendation_text = match likely_cause(&issue.id, &projection.detected) {
                    Some((cause, note)) if issue.recommendation.is_empty() => {
                        cause_hint(cause, note)
                    }
                    Some((cause, note)) => {
                        format!("{} {}", cause_hint(cause, note), issue.recommendation)
                    }
                    None => issue.recommendation.clone(),
                };
                let mut tags = vec![
                    issue.category.clone(),
                    wfdiag_native_issues::guidance::confidence(&issue.id, issue.status)
                        .label()
                        .to_owned(),
                ];
                if let Some(remediation) = issue.remediation.as_ref() {
                    tags.push(tier_tag(remediation.tier).to_string());
                    if remediation.admin_required {
                        tags.push("Admin".to_string());
                    }
                }
                KeyedView::new(
                    format!("issue:{}", issue.id),
                    issue_row(
                        palette,
                        issue.severity,
                        &issue.title,
                        &issue.description,
                        highlight && index == 0,
                        !is_admin && issue.remediation.as_ref().is_some_and(|r| r.admin_required),
                        evidence.filter(|_| projection_current).and_then(|case| {
                            evidence_link(palette, case, &issue.id, &view_evidence)
                        }),
                        (!recommendation_text.is_empty()).then_some(recommendation_text.as_str()),
                        &tags,
                        action,
                        ai_enabled,
                        ask_ai_callback,
                        index == last,
                    ),
                )
            })
            .collect::<Vec<_>>();
        children.push(KeyedView::new(
            "issues",
            Border::new()
                .border_brush(palette.border)
                .border_thickness(1.0)
                .corner_radius(CARD_RADIUS)
                .automation_name("Detected issues")
                .content(StackPanel::new().keyed_children(rows)),
        ));
    }

    if projection.counts.passed > 0 {
        children.push(KeyedView::new(
            "passed",
            issue_check_group(
                palette,
                &format!("{} checks passed", projection.counts.passed),
                &projection.passed,
                true,
                network_tests_enabled,
                None,
            ),
        ));
    }
    if let Some(overview) = overview {
        for gap in CheckGap::ALL {
            let rows: Vec<_> = projection
                .unknown
                .iter()
                .copied()
                .filter(|issue| overview.gap_for(&issue.id) == Some(gap))
                .collect();
            if rows.is_empty() {
                continue;
            }
            let task_group = match gap {
                CheckGap::NotRun => Some(("Run additional checks", &overview.additional_tasks)),
                CheckGap::Inconclusive => Some(("Retry checks", &overview.retry_tasks)),
                CheckGap::Administrator | CheckGap::ConnectivityOff | CheckGap::WindowsUpdate => {
                    None
                }
            };
            let action = task_group
                .filter(|(_, tasks)| !tasks.is_empty() && !action_busy)
                .map(|(label, tasks)| {
                    let run = run_missing_checks.clone();
                    let tasks = tasks.clone();
                    (
                        label.to_string(),
                        Callback::new(move |()| run.call(tasks.clone())),
                    )
                });
            children.push(KeyedView::new(
                format!("unverified-{gap:?}"),
                issue_check_group(
                    palette,
                    &format!("{} ({})", gap.label(), rows.len()),
                    &rows,
                    false,
                    network_tests_enabled,
                    action,
                ),
            ));
        }
    } else if projection.counts.unknown > 0 {
        children.push(KeyedView::new(
            "unknown",
            issue_check_group(
                palette,
                &format!("Couldn’t verify ({})", projection.counts.unknown),
                &projection.unknown,
                false,
                network_tests_enabled,
                None,
            ),
        ));
    }
    // The shell's bounded page host handles the entire findings list.
    StackPanel::new()
        .spacing(16.0)
        .keyed_children(children)
        .into()
}

/// "2 need attention · 2 warnings · 1 info · from the latest scan".
fn issues_meta_text(counts: &IssueCounts, projection_current: bool) -> String {
    let info = counts
        .detected
        .saturating_sub(counts.critical + counts.warnings);
    let mut parts = Vec::with_capacity(5);
    if counts.detected == 0 {
        parts.push(if counts.passed == 0 {
            "No checks verified".to_string()
        } else {
            "No issues detected in completed checks".to_string()
        });
    } else if let Some(attention) = counts.attention() {
        parts.push(format!(
            "{} need{} attention",
            attention,
            if attention == 1 { "s" } else { "" }
        ));
    } else {
        parts.push("No warnings in completed checks".to_string());
    }
    if counts.critical > 0 {
        parts.push(format!("{} critical", counts.critical));
    }
    if counts.warnings > 0 {
        parts.push(format!(
            "{} warning{}",
            counts.warnings,
            if counts.warnings == 1 { "" } else { "s" }
        ));
    }
    if info > 0 {
        parts.push(format!("{info} info"));
    }
    if counts.unknown > 0 {
        parts.push(format!("{} unverified", counts.unknown));
    }
    parts.push(
        if projection_current {
            "from the latest scan"
        } else {
            "previous scan results"
        }
        .to_string(),
    );
    parts.join(" · ")
}

const fn tier_tag(tier: RemediationTier) -> &'static str {
    match tier {
        RemediationTier::OpenTool => "Opens a tool",
        RemediationTier::AutoSafe => "Auto-safe",
        RemediationTier::Repair => "Repair",
    }
}

/// The page actions: AI triage and fix plan as secondary buttons, and the
/// screen's one primary — "Fix N safe issues now" — when there is one.
#[allow(clippy::too_many_arguments)]
fn issues_header_actions(
    palette: Palette,
    has_detected: bool,
    prioritization_busy: bool,
    fix_plan_busy: bool,
    ai_enabled: bool,
    safe_fix_count: usize,
    prioritize: Callback<()>,
    cancel_prioritization: Callback<()>,
    propose_fix_plan: Callback<()>,
    cancel_fix_plan: Callback<()>,
    run_safe_fixes: Callback<()>,
) -> View {
    let mut actions: Vec<View> = Vec::with_capacity(3);
    if prioritization_busy || fix_plan_busy {
        if prioritization_busy {
            actions.push(
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .on_click(cancel_prioritization)
                    .automation_name("Cancel issue prioritization")
                    .content("Cancel prioritization")
                    .into(),
            );
        }
        if fix_plan_busy {
            actions.push(
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .on_click(cancel_fix_plan)
                    .automation_name("Cancel fix plan")
                    .content("Cancel fix plan")
                    .into(),
            );
        }
    } else if has_detected && issue_ai_action_enabled(ai_enabled, false) {
        actions.push(
            Button::new()
                .tone(palette, Tone::Secondary)
                .automation_name("Ask AI about findings")
                .content(fa_icon_label(FaIcon::RankingStar, "Ask AI  ▾"))
                .menu(Menu::new(
                    [
                        MenuItem::item("rank", "Prioritize findings"),
                        MenuItem::item("plan", "Propose fix plan"),
                    ],
                    move |key: Key| match key.as_str() {
                        Some("rank") => prioritize.call(()),
                        Some("plan") => propose_fix_plan.call(()),
                        _ => {}
                    },
                )),
        );
    }
    if safe_fix_count > 0 {
        actions.push(
            Button::new()
                .tone(palette, Tone::Primary)
                .on_click(run_safe_fixes)
                .automation_name("Fix safe issues now")
                .content(fa_icon_label(
                    FaIcon::WandMagicSparkles,
                    format!(
                        "Fix {safe_fix_count} safe issue{} now",
                        if safe_fix_count == 1 { "" } else { "s" }
                    ),
                ))
                .into(),
        );
    }
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children(actions)
        .into()
}

/// The elevation notice: a slim banner, deliberately unlike an issue row.
fn admin_banner(palette: Palette, restart_admin: Callback<()>) -> View {
    Border::new()
        .padding(Thickness::new(14.0, 10.0, 12.0, 10.0))
        .background(palette.card)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(12.0)
                .children((
                    Border::new()
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(icons::path(FaIcon::UserShield)),
                    StackPanel::new()
                        .grid_column(1)
                        .spacing(1.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children((
                            TextBlock::new()
                                .text("Some checks need administrator access")
                                .font_size(BODY)
                                .font_weight(FontWeight::MEDIUM)
                                .text_wrapping(TextWrapping::Wrap),
                            TextBlock::new()
                                .text("Crash dumps, SMART and disk health, system-file (DISM) and battery checks were skipped.")
                                .font_size(CAPTION)
                                .foreground(palette.muted)
                                .text_wrapping(TextWrapping::Wrap),
                        )),
                    Button::new()
                        .grid_column(2)
                        .tone(palette, Tone::Secondary)
                        .on_click(restart_admin)
                        .automation_name("Run Restart as administrator")
                        .content(fa_icon_label(FaIcon::UserShield, "Restart as administrator")),
                )),
        )
        .into()
}

pub(crate) const fn action_item_status_label(status: ActionItemStatus) -> &'static str {
    match status {
        ActionItemStatus::Pending => "Pending",
        ActionItemStatus::Running => "Running",
        ActionItemStatus::Succeeded => "Succeeded",
        ActionItemStatus::Partial => "Partial",
        ActionItemStatus::Failed => "Failed",
        ActionItemStatus::Cancelled => "Cancelled",
        ActionItemStatus::Skipped => "Skipped",
    }
}

pub(crate) fn action_item_status_color(palette: Palette, status: ActionItemStatus) -> Color {
    match status {
        ActionItemStatus::Succeeded => palette.ok,
        ActionItemStatus::Partial | ActionItemStatus::Cancelled | ActionItemStatus::Skipped => {
            palette.warn
        }
        ActionItemStatus::Failed => palette.err,
        ActionItemStatus::Pending | ActionItemStatus::Running => palette.accent,
    }
}

pub(crate) fn remediation_step_label(status: remediation::RemediationStepStatus) -> &'static str {
    match status {
        remediation::RemediationStepStatus::Succeeded => "Succeeded",
        remediation::RemediationStepStatus::AlreadySatisfied => "Already satisfied",
        remediation::RemediationStepStatus::Failed => "Failed",
        remediation::RemediationStepStatus::Cancelled => "Cancelled",
    }
}

pub(crate) fn action_item_run_view(palette: Palette, action: &ActionItemRun) -> View {
    let mut details = Vec::new();
    if let Some(plan) = wfdiag_native_issues::guidance::outcomes::plan(&action.remediation_id) {
        details.push(KeyedView::new(
            "verification-plan",
            crate::widgets::cards::caption(palette, format!("{} · {}", plan.section, plan.next)),
        ));
    }
    if let Some(result) = action.result.as_ref() {
        details.push(KeyedView::new(
            "message",
            TextBlock::new()
                .text(result.message.clone())
                .font_size(CAPTION)
                .foreground(if result.success {
                    palette.text
                } else {
                    palette.muted
                })
                .is_text_selection_enabled(true)
                .text_wrapping(TextWrapping::Wrap),
        ));
        for (index, step) in result.steps.iter().enumerate() {
            let detail = step
                .detail
                .as_deref()
                .filter(|detail| !detail.trim().is_empty())
                .map(|detail| format!(" · {detail}"))
                .unwrap_or_default();
            details.push(KeyedView::new(
                format!("step:{index}"),
                TextBlock::new()
                    .text(format!(
                        "{} — {}{}",
                        step.action,
                        remediation_step_label(step.status),
                        detail
                    ))
                    .font_size(LABEL)
                    .font_family(MONOSPACE_FONT)
                    .foreground(match step.status {
                        remediation::RemediationStepStatus::Succeeded
                        | remediation::RemediationStepStatus::AlreadySatisfied => palette.ok,
                        remediation::RemediationStepStatus::Failed => palette.err,
                        remediation::RemediationStepStatus::Cancelled => palette.warn,
                    })
                    .is_text_selection_enabled(true)
                    .text_wrapping(TextWrapping::Wrap),
            ));
        }
        if result.requires_restart {
            details.push(KeyedView::new(
                "restart",
                TextBlock::new()
                    .text("A Windows restart is required for this action to take effect.")
                    .font_size(CAPTION)
                    .font_weight(FontWeight::MEDIUM)
                    .foreground(palette.warn)
                    .text_wrapping(TextWrapping::Wrap),
            ));
        }
    } else if let Some(error) = action.error.as_deref() {
        details.push(KeyedView::new(
            "error",
            TextBlock::new()
                .text(error)
                .font_size(CAPTION)
                .foreground(palette.err)
                .is_text_selection_enabled(true)
                .text_wrapping(TextWrapping::Wrap),
        ));
    } else {
        details.push(KeyedView::new(
            "pending",
            TextBlock::new()
                .text(match action.status {
                    ActionItemStatus::Running => "The vetted action is running…",
                    ActionItemStatus::Cancelled => "The action was cancelled before it started.",
                    ActionItemStatus::Skipped => "The action was skipped.",
                    _ => "Waiting for this vetted action to start…",
                })
                .font_size(CAPTION)
                .foreground(palette.muted),
        ));
    }

    // These per-action details are intentionally static. A status-derived
    // controlled Expander accepted pointer toggles and then snapped back on
    // the next unrelated render. The run-level Expander remains interactive;
    // once open, exact action results are always readable and stable.
    Border::new()
        .padding(Thickness::new(12.0, 10.0, 12.0, 10.0))
        .background(palette.card_strong)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(ROW_RADIUS)
        .content(
            StackPanel::new().spacing(6.0).children((
                Grid::new()
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(10.0)
                    .children((
                        TextBlock::new()
                            .text(action.label.clone())
                            .font_size(BODY)
                            .font_weight(FontWeight::MEDIUM)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                        TextBlock::new()
                            .grid_column(1)
                            .text(action_item_status_label(action.status))
                            .font_size(CAPTION)
                            .font_weight(FontWeight::MEDIUM)
                            .foreground(action_item_status_color(palette, action.status)),
                    )),
                StackPanel::new().spacing(4.0).keyed_children(details),
            )),
        )
        .into()
}

pub(crate) fn action_run_summary_view(
    palette: Palette,
    run: &ActionRunSummary,
    live: bool,
    verification: Option<&str>,
    expanded: bool,
    expanded_changed: Callback<bool>,
    cancel: Callback<()>,
) -> View {
    let can_cancel = run.status == ActionRunStatus::Running
        && run.actions.iter().any(|action| {
            action.cancellable
                && matches!(
                    action.status,
                    ActionItemStatus::Pending | ActionItemStatus::Running
                )
        });
    let cancel_action: View = if live && !run.status.terminal() {
        Button::new()
            .grid_column(1)
            .tone(palette, Tone::Secondary)
            .is_enabled(can_cancel)
            .on_click(cancel)
            .automation_name("Cancel remediation run")
            .content(if run.status == ActionRunStatus::CancelRequested {
                "Stopping…"
            } else if can_cancel {
                "Cancel"
            } else {
                "Cannot cancel"
            })
            .into()
    } else {
        crate::widgets::chrome::empty_view()
    };
    let actions = run
        .actions
        .iter()
        .map(|action| {
            KeyedView::new(
                action.remediation_id.clone(),
                action_item_run_view(palette, action),
            )
        })
        .collect::<Vec<_>>();

    Expander::new()
        .is_expanded(expanded)
        .on_is_expanded_changed(expanded_changed)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .header(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    StackPanel::new().spacing(1.0).children((
                        TextBlock::new()
                            .text(if live {
                                "Active remediation"
                            } else {
                                "Recent remediation"
                            })
                            .font_size(BODY)
                            .font_weight(FontWeight::MEDIUM),
                        TextBlock::new()
                            .text(verification.map_or_else(
                                || action_run_status_text(run),
                                |result| format!("{}\n{result}", action_run_status_text(run)),
                            ))
                            .font_size(CAPTION)
                            .foreground(palette.muted)
                            .text_wrapping(TextWrapping::Wrap),
                    )),
                    cancel_action,
                )),
        )
        .content(StackPanel::new().spacing(6.0).keyed_children(actions))
        .into()
}

pub(crate) fn action_run_panel(
    palette: Palette,
    active: Option<&ActionRunSummary>,
    history: &[ActionRunSummary],
    expanded_runs: &HashSet<String>,
    verifications: &HashMap<String, String>,
    cancel: Callback<()>,
    set_expanded: Callback<(String, bool)>,
) -> View {
    let mut runs = Vec::new();
    if let Some(active) = active {
        let run_id = active.run_id.clone();
        let forward = set_expanded.clone();
        runs.push(KeyedView::new(
            format!("run:{}", active.run_id),
            action_run_summary_view(
                palette,
                active,
                true,
                None,
                expanded_runs.contains(&active.run_id),
                Callback::new(move |expanded| {
                    forward.call((run_id.clone(), expanded));
                }),
                cancel.clone(),
            ),
        ));
    }
    for run in history
        .iter()
        .filter(|run| active.is_none_or(|active| active.run_id != run.run_id))
        .take(3)
    {
        let run_id = run.run_id.clone();
        let forward = set_expanded.clone();
        runs.push(KeyedView::new(
            format!("run:{}", run.run_id),
            action_run_summary_view(
                palette,
                run,
                false,
                verifications.get(&run.run_id).map(String::as_str),
                expanded_runs.contains(&run.run_id),
                Callback::new(move |expanded| {
                    forward.call((run_id.clone(), expanded));
                }),
                cancel.clone(),
            ),
        ));
    }

    panel(
        palette,
        StackPanel::new().spacing(10.0).children((
            panel_heading(
                palette,
                "Remediation activity",
                "Live status and exact per-step results from vetted catalog actions",
            ),
            StackPanel::new().spacing(6.0).keyed_children(runs),
        )),
    )
}

/// A bordered card on the panel: the one surface every Issues section uses.
fn panel(palette: Palette, content: impl Into<View>) -> View {
    Border::new()
        .padding(Thickness::new(16.0, 14.0, 16.0, 14.0))
        .background(palette.card)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .content(content)
        .into()
}

/// A card heading: 14 px title over a muted caption.
fn panel_heading(palette: Palette, title: &str, caption: &str) -> View {
    StackPanel::new()
        .spacing(2.0)
        .children((
            TextBlock::new()
                .text(title)
                .font_size(SECTION)
                .font_weight(FontWeight::SEMI_BOLD),
            TextBlock::new()
                .text(caption)
                .font_size(CAPTION)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::Wrap),
        ))
        .into()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn issues_empty_page(
    palette: Palette,
    theme: WindowTheme,
    has_committed_evidence: bool,
    detection_pending: bool,
    detection_error: Option<&str>,
    quick_scan: Callback<()>,
    active_action_run: Option<&ActionRunSummary>,
    action_run_history: &[ActionRunSummary],
    action_expanded_runs: &HashSet<String>,
    verifications: &HashMap<String, String>,
    cancel_action_run: Callback<()>,
    set_action_run_expanded: Callback<(String, bool)>,
) -> View {
    let (title, description) = if detection_pending {
        (
            "Checking the latest scan…",
            "Native issue detection is preparing the completed diagnostic evidence.".to_string(),
        )
    } else if let Some(error) = detection_error {
        ("Issue detection unavailable", error.to_string())
    } else if has_committed_evidence {
        (
            "No issue results available",
            "The completed scan is retained. Press Ctrl+R to try native issue detection again."
                .to_string(),
        )
    } else {
        (
            "No scan data yet",
            "Run a Quick Scan and any detected problems will appear here with recommended next steps."
                .to_string(),
        )
    };
    let quick_scan_action: View = if has_committed_evidence {
        crate::widgets::chrome::empty_view()
    } else {
        Button::new()
            .margin(Thickness::new(0.0, 18.0, 0.0, 0.0))
            .horizontal_alignment(HorizontalAlignment::Center)
            .tone_sized(palette, Tone::Primary, 34.0)
            .on_click(quick_scan)
            .content(fa_icon_label(FaIcon::Bolt, "Quick Scan"))
            .into()
    };

    let hero = Border::new().min_height(320.0).content(
        StackPanel::new()
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .max_width(460.0)
            .spacing(0.0)
            .children((
                Image::new()
                    .source_data(EncodedImage::from_static(if theme == WindowTheme::Light {
                        ISSUE_SHIELD_LIGHT
                    } else {
                        ISSUE_SHIELD_DARK
                    }))
                    .width(28.0)
                    .height(28.0)
                    .margin(Thickness::new(0.0, 0.0, 0.0, 14.0)),
                TextBlock::new()
                    .text(title)
                    .font_size(DISPLAY)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .horizontal_alignment(HorizontalAlignment::Center),
                TextBlock::new()
                    .margin(Thickness::new(0.0, 10.0, 0.0, 0.0))
                    .text(description)
                    .font_size(SECTION)
                    .foreground(palette.secondary)
                    .text_alignment(TextAlignment::Center)
                    .text_wrapping(TextWrapping::Wrap)
                    .horizontal_alignment(HorizontalAlignment::Center),
                quick_scan_action,
            )),
    );

    let action_panel: View = if active_action_run.is_some() || !action_run_history.is_empty() {
        Border::new()
            .margin(Thickness::new(0.0, 0.0, 0.0, 16.0))
            .content(action_run_panel(
                palette,
                active_action_run,
                action_run_history,
                action_expanded_runs,
                verifications,
                cancel_action_run,
                set_action_run_expanded,
            ))
            .into()
    } else {
        crate::widgets::chrome::empty_view()
    };

    StackPanel::new()
        .spacing(0.0)
        .children((
            page_header(palette, Page::Issues, crate::widgets::chrome::empty_view()),
            action_panel,
            hero,
        ))
        .into()
}

pub(crate) const fn issue_ai_action_enabled(ai_enabled: bool, competing_action_busy: bool) -> bool {
    ai_enabled && !competing_action_busy
}

pub(crate) fn issue_prioritization_panel(
    palette: Palette,
    prioritization: &IssuePrioritizationDisplay,
) -> View {
    let mut panel_children: Vec<View> = Vec::with_capacity(3);
    panel_children.push(
        TextBlock::new()
            .text("AI prioritization")
            .font_size(SECTION)
            .font_weight(FontWeight::SEMI_BOLD)
            .into(),
    );
    if prioritization.busy && prioritization.text.is_none() {
        panel_children.push(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(10.0)
                .children((
                    crate::widgets::feedback::spinner(palette, 16.0),
                    TextBlock::new()
                        .text("Prioritizing issues…")
                        .font_size(BODY)
                        .foreground(palette.muted)
                        .vertical_alignment(VerticalAlignment::Center),
                ))
                .into(),
        );
    } else if let Some(error) = prioritization.error.as_deref() {
        panel_children.push(
            TextBlock::new()
                .text(format!("AI triage failed · {error}"))
                .font_size(BODY)
                .foreground(palette.err)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
    } else if let Some(text) = prioritization.text.as_deref() {
        panel_children.push(render_markdown_lite(
            text,
            MarkdownStyle::with_palette(palette.text, palette.card_strong, palette.border),
        ));
    }
    let attribution =
        prioritization
            .provider_use
            .as_ref()
            .map_or_else(String::new, |provider_use| {
                let mut text = report_provider_attribution(
                    Some(&provider_use.provider_id),
                    Some(provider_use),
                );
                if prioritization.cached {
                    text.push_str(" · cached");
                }
                text
            });
    if !attribution.is_empty() {
        panel_children.push(
            TextBlock::new()
                .text(attribution)
                .font_size(CAPTION)
                .foreground(palette.muted)
                .into(),
        );
    }

    panel(
        palette,
        StackPanel::new().spacing(8.0).children(panel_children),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fix_plan_panel(
    palette: Palette,
    issues: &[Issue],
    maintenance: &[RemediationSummary],
    plan: Option<&ValidatedFixPlan>,
    pending: bool,
    error: Option<&str>,
    action_busy: bool,
    review_actions: Callback<FixPlanActionSelection>,
) -> View {
    if pending {
        return panel(
            palette,
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(10.0)
                .children((
                    crate::widgets::feedback::spinner(palette, 16.0),
                    TextBlock::new()
                        .text("Generating and validating an ordered fix plan…")
                        .font_size(BODY)
                        .foreground(palette.muted)
                        .vertical_alignment(VerticalAlignment::Center),
                )),
        );
    }

    if let Some(error) = error {
        return issue_detection_notice(palette, error, true);
    }

    let Some(plan) = plan else {
        return crate::widgets::chrome::empty_view();
    };
    let find_remediation = |remediation_id: &str| {
        issues
            .iter()
            .filter_map(|issue| issue.remediation.as_ref())
            .chain(maintenance.iter())
            .find(|remediation| remediation.id == remediation_id)
    };

    let mut batch_seen = HashSet::new();
    let batch_actions = plan
        .entries
        .iter()
        .filter(|entry| {
            issues
                .iter()
                .any(|issue| issue.detected && issue.id == entry.issue_id)
        })
        .filter_map(|entry| {
            let remediation = find_remediation(&entry.remediation_id)?;
            (remediation.batch_eligible && batch_seen.insert(remediation.id.clone())).then(|| {
                ActionRequest {
                    remediation_id: remediation.id.clone(),
                    issue_id: Some(entry.issue_id.clone()),
                }
            })
        })
        .take(MAX_BATCH_ACTIONS)
        .collect::<Vec<_>>();
    let batch_button: View = if batch_actions.len() > 1 {
        let review = review_actions.clone();
        let selection = FixPlanActionSelection {
            actions: batch_actions.clone(),
            expected_scan_fingerprint: plan.scan_fingerprint.clone(),
            expected_catalog_fingerprint: plan.catalog_fingerprint.clone(),
        };
        Button::new()
            .tone(palette, Tone::Secondary)
            .horizontal_alignment(HorizontalAlignment::Left)
            .is_enabled(!action_busy)
            .automation_name(format!(
                "Review {} low-impact fix-plan actions together",
                batch_actions.len()
            ))
            .on_click(move || {
                review.call(selection.clone());
            })
            .content(fa_icon_label(
                FaIcon::ListCheck,
                format!("Review {} low-impact actions together", batch_actions.len()),
            ))
            .into()
    } else {
        crate::widgets::chrome::empty_view()
    };

    let mut rows = Vec::new();
    for entry in &plan.entries {
        let Some(issue) = issues
            .iter()
            .find(|issue| issue.detected && issue.id == entry.issue_id)
        else {
            continue;
        };
        let Some(remediation) = find_remediation(&entry.remediation_id) else {
            continue;
        };
        let review = review_actions.clone();
        let selection = FixPlanActionSelection {
            actions: vec![ActionRequest {
                remediation_id: remediation.id.clone(),
                issue_id: Some(entry.issue_id.clone()),
            }],
            expected_scan_fingerprint: plan.scan_fingerprint.clone(),
            expected_catalog_fingerprint: plan.catalog_fingerprint.clone(),
        };
        let remediation_label = remediation.label.clone();
        let automation_name = format!("Review fix-plan action {remediation_label}");
        rows.push(KeyedView::new(
            format!("{}:{}", entry.issue_id, entry.remediation_id),
            Border::new()
                .padding(Thickness::new(0.0, 12.0, 0.0, 12.0))
                .border_brush(palette.border)
                .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                .content(
                    Grid::new()
                        .columns([
                            GridLength::Pixel(SEVERITY_COLUMN),
                            GridLength::Star(1.0),
                            GridLength::Auto,
                        ])
                        .column_spacing(16.0)
                        .children((
                            Border::new()
                                .vertical_alignment(VerticalAlignment::Top)
                                .content(severity_pill(palette, issue.severity)),
                            StackPanel::new().grid_column(1).spacing(6.0).children((
                                TextBlock::new()
                                    .text(issue.title.clone())
                                    .font_size(SECTION)
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .text_wrapping(TextWrapping::Wrap),
                                render_markdown_lite(
                                    &entry.rationale,
                                    MarkdownStyle::with_palette(
                                        palette.text,
                                        palette.card_strong,
                                        palette.border,
                                    ),
                                ),
                                StackPanel::new()
                                    .orientation(Orientation::Horizontal)
                                    .children((tag(palette, tier_tag(entry.tier)),)),
                            )),
                            Button::new()
                                .grid_column(2)
                                .tone(palette, Tone::Secondary)
                                .vertical_alignment(VerticalAlignment::Top)
                                .is_enabled(!action_busy)
                                .automation_name(automation_name)
                                .on_click(move || {
                                    review.call(selection.clone());
                                })
                                .content(remediation_button_label(remediation, &remediation_label)),
                        )),
                ),
        ));
    }

    let entries: View = if rows.is_empty() {
        render_markdown_lite(
            if plan.entries.is_empty() {
                &plan.notes
            } else {
                "This plan no longer matches the current detected issues."
            },
            MarkdownStyle::with_palette(palette.text, palette.card_strong, palette.border),
        )
    } else {
        StackPanel::new().keyed_children(rows).into()
    };
    let notes: Option<View> =
        (!plan.notes.trim().is_empty() && !plan.entries.is_empty()).then(|| {
            render_markdown_lite(
                &plan.notes,
                MarkdownStyle::with_palette(palette.text, palette.card_strong, palette.border),
            )
        });
    let provider = report_provider_attribution(
        Some(plan.provider_use.provider_id.as_str()),
        Some(&plan.provider_use),
    );
    let mut plan_children: Vec<View> = vec![
        Grid::new()
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(12.0)
            .children((
                TextBlock::new()
                    .text("Vetted fix plan")
                    .font_size(SECTION)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .vertical_alignment(VerticalAlignment::Center),
                TextBlock::new()
                    .grid_column(1)
                    .text(provider)
                    .font_size(CAPTION)
                    .foreground(palette.muted)
                    .vertical_alignment(VerticalAlignment::Center),
            ))
            .into(),
        batch_button,
        entries,
    ];
    if let Some(notes) = notes {
        plan_children.push(notes);
    }

    panel(
        palette,
        StackPanel::new().spacing(10.0).children(plan_children),
    )
}

pub(crate) fn issue_detection_notice(palette: Palette, text: &str, is_error: bool) -> View {
    Border::new()
        .padding(Thickness::new(14.0, 9.0, 14.0, 9.0))
        .background(if is_error {
            palette.err_bg
        } else {
            palette.card
        })
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0)])
                .column_spacing(10.0)
                .children((
                    status_dot(if is_error { palette.err } else { palette.muted }),
                    TextBlock::new()
                        .grid_column(1)
                        .text(text)
                        .font_size(CAPTION)
                        .foreground(if is_error {
                            palette.err
                        } else {
                            palette.secondary
                        })
                        .text_wrapping(TextWrapping::Wrap),
                )),
        )
        .into()
}

pub(crate) fn maintenance_card(
    palette: Palette,
    maintenance: &[RemediationSummary],
    run_remediation: Callback<ActionRequest>,
) -> View {
    let last = maintenance.len().saturating_sub(1);
    let rows = maintenance
        .iter()
        .enumerate()
        .map(|(index, remediation)| {
            let run = run_remediation.clone();
            let remediation_id = remediation.id.clone();
            KeyedView::new(
                remediation.id.clone(),
                maintenance_row(palette, remediation, index == last, move || {
                    run.call(ActionRequest {
                        remediation_id: remediation_id.clone(),
                        issue_id: None,
                    });
                }),
            )
        })
        .collect::<Vec<_>>();

    StackPanel::new()
        .spacing(8.0)
        .children((
            section_label(palette, "Maintenance"),
            Border::new()
                .border_brush(palette.border)
                .border_thickness(1.0)
                .corner_radius(CARD_RADIUS)
                .content(StackPanel::new().keyed_children(rows)),
        ))
        .into()
}

pub(crate) fn maintenance_row(
    palette: Palette,
    remediation: &RemediationSummary,
    last: bool,
    run: impl Fn() + 'static,
) -> View {
    let mut title_badges: Vec<View> = Vec::with_capacity(2);
    if remediation.tier == RemediationTier::Repair {
        title_badges.push(status_pill("Repair", palette.warn, palette.warn_bg));
    }
    if remediation.admin_required {
        title_badges.push(tag(palette, "Admin"));
    }
    // The label trims inside its own (Auto, but width-bounded) grid column;
    // in a horizontal StackPanel it measured unbounded, clipped mid-glyph and
    // pushed the badges out of view.
    let title = Grid::new()
        .columns([GridLength::Auto, GridLength::Star(1.0)])
        .column_spacing(8.0)
        .children((
            TextBlock::new()
                .text(&remediation.label)
                .font_size(BODY)
                .font_weight(FontWeight::MEDIUM)
                .text_wrapping(TextWrapping::NoWrap)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .vertical_alignment(VerticalAlignment::Center),
            StackPanel::new()
                .grid_column(1)
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .children(title_badges),
        ));
    let run_automation = format!("Run {}", remediation.label);

    Border::new()
        .min_height(52.0)
        .padding(Thickness::new(16.0, 8.0, 12.0, 8.0))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, if last { 0.0 } else { 1.0 }))
        .content(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(16.0)
                .children((
                    StackPanel::new()
                        .vertical_alignment(VerticalAlignment::Center)
                        .spacing(2.0)
                        .children((
                            title,
                            TextBlock::new()
                                .text(&remediation.description)
                                .font_size(CAPTION)
                                .foreground(palette.muted)
                                .text_wrapping(TextWrapping::NoWrap)
                                .text_trimming(TextTrimming::CharacterEllipsis),
                        )),
                    Button::new()
                        .grid_column(1)
                        .min_width(64.0)
                        .tone(palette, Tone::Secondary)
                        .on_click(run)
                        .automation_name(run_automation)
                        .content("Run"),
                )),
        )
        .into()
}

/// Width of the leading severity column, shared by issue and fix-plan rows.
const SEVERITY_COLUMN: f64 = 76.0;

/// An issue row's one remediation action.
struct IssueAction {
    label: String,
    icon: FaIcon,
    /// Opens an external Windows tool: the label is followed by an
    /// "opens elsewhere" glyph instead of being led by the action icon.
    external: bool,
    on_click: Box<dyn Fn()>,
}

/// Label for a remediation button: external tools trail an "opens
/// elsewhere" glyph; in-app actions lead with their icon.
fn remediation_button_label(remediation: &RemediationSummary, label: &str) -> View {
    if remediation.tier == RemediationTier::OpenTool {
        external_label(label)
    } else {
        fa_icon_label(remediation_icon(remediation), label)
    }
}

fn external_label(label: &str) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(7.0)
        .children((
            TextBlock::new()
                .text(label)
                .font_size(BODY)
                .font_weight(FontWeight::MEDIUM)
                .vertical_alignment(VerticalAlignment::Center),
            icons::path(FaIcon::ArrowUpRightFromSquare)
                .width(12.0)
                .height(12.0)
                .vertical_alignment(VerticalAlignment::Center),
        ))
        .into()
}

/// One detected issue: severity first, then what is wrong, what to do, and
/// the two actions. Rows share one bordered container separated by hairlines.
/// Source links depend on the current assessment. Clicking them never
/// performs a diagnostic or takes a proposed action.
fn evidence_link(
    p: Palette,
    case: &wfdiag_native_issues::guidance::Case,
    issue: &str,
    open: &Callback<String>,
) -> Option<View> {
    use crate::widgets::cards;
    let (source, fact) = case
        .evidence_sources(issue)
        .iter()
        .find_map(|id| Some((*id, case.insights.measurements.facts.get(*id)?)))?;
    let spec = wfdiag_native_issues::guidance::inspect::spec(source)?;
    let heading = format!(
        "Inspect {} · {} UTC",
        spec.title,
        fact.at.format("%Y-%m-%d %H:%M:%S")
    );
    let mut parts = vec![cards::caption(p, &heading).foreground(p.accent).into()];
    if fact.historical {
        parts.push(cards::caption(p, "Historical evidence").into());
    } else if let Some(row) = fact
        .rows
        .iter()
        .find(|v| v.state == wfdiag_native_issues::guidance::facts::State::Attention)
    {
        parts.push(cards::caption(p, format!("{} · {}", row.label, row.value)).into());
        if let Some(n) = row.percent() {
            parts.push(cards::bar(p, n, p.warn));
        }
    }
    let callback = open.clone();
    let id = source.to_owned();
    Some(
        Button::new()
            .tone(p, Tone::Secondary)
            .automation_name(&heading)
            .automation_help_text("Inspect the source without collecting new data.")
            .on_click(move || callback.call(id.clone()))
            .horizontal_alignment(HorizontalAlignment::Left)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .padding(Thickness::xy(10., 5.))
            .content(StackPanel::new().spacing(4.).children(parts))
            .into(),
    )
}

#[allow(clippy::too_many_arguments)]
fn issue_row(
    palette: Palette,
    severity: IssueSeverity,
    title: &str,
    description: &str,
    first: bool,
    admin_needed: bool,
    source: Option<View>,
    recommendation: Option<&str>,
    tags: &[String],
    action: Option<IssueAction>,
    ai_enabled: bool,
    ask_ai: impl Fn() + 'static,
    last: bool,
) -> View {
    let mut middle: Vec<View> = vec![
        TextBlock::new()
            .text(title)
            .font_size(SECTION)
            .font_weight(FontWeight::SEMI_BOLD)
            .text_wrapping(TextWrapping::Wrap)
            .into(),
        TextBlock::new()
            .text(description)
            .font_size(BODY)
            .foreground(palette.secondary)
            .text_wrapping(TextWrapping::Wrap)
            .max_width(640.0)
            .horizontal_alignment(HorizontalAlignment::Left)
            .into(),
    ];
    if admin_needed {
        middle.push(
            crate::widgets::cards::caption(
                palette,
                "Administrator access is needed to run this action.",
            )
            .foreground(palette.warn)
            .into(),
        );
    }
    let mut details = Vec::new();
    if let Some(link) = source {
        details.push(link);
    }
    if let Some(text) = recommendation {
        middle.push(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0)])
                .column_spacing(6.0)
                .max_width(640.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .children((
                    TextBlock::new()
                        .text("Recommended")
                        .font_size(BODY)
                        .foreground(palette.muted),
                    TextBlock::new()
                        .grid_column(1)
                        .text(text)
                        .font_size(BODY)
                        .text_wrapping(TextWrapping::Wrap),
                ))
                .into(),
        );
    }
    if !tags.is_empty() {
        details.push(
            Border::new()
                .margin(Thickness::new(0.0, 2.0, 0.0, 0.0))
                .content(flow_rows(
                    tags.iter()
                        .map(|label| {
                            (
                                tag(palette, label),
                                estimated_label_width(label, LABEL, 16.0),
                            )
                        })
                        .collect(),
                    360.0,
                    6.0,
                    HorizontalAlignment::Left,
                ))
                .into(),
        );
    }

    if ai_enabled {
        details.push(
            Button::new()
                .tone(palette, Tone::Ghost)
                .on_click(ask_ai)
                .automation_name(format!("Ask AI about {title}"))
                .content(fa_icon_label(FaIcon::CommentDots, "Ask AI"))
                .into(),
        );
    }
    if !details.is_empty() {
        middle.push(
            Expander::new()
                .header("Details")
                .automation_name(format!("Details for {title}"))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .content(StackPanel::new().spacing(6.).children(details))
                .into(),
        );
    }
    let mut actions: Vec<View> = Vec::new();
    if let Some(IssueAction {
        label,
        icon,
        external,
        on_click,
    }) = action
    {
        let automation = format!("Run {label}");
        actions.push(
            Button::new()
                .tone(palette, Tone::Secondary)
                .on_click(on_click)
                .automation_name(automation)
                .content(if external {
                    external_label(&label)
                } else {
                    fa_icon_label(icon, label)
                })
                .into(),
        );
    }

    let mut content = Vec::new();
    if first {
        content.push(section_label(palette, "Start here").into());
    }
    content.push(severity_pill(palette, severity));
    content.extend(middle);
    content.extend(actions);
    Border::new()
        .padding(Thickness::uniform(16.))
        .border_brush(palette.border)
        .border_thickness(Thickness::new(0., 0., 0., if last { 0. } else { 1. }))
        .content(StackPanel::new().spacing(7.).children(content))
        .into()
}

pub(crate) fn issue_check_group(
    palette: Palette,
    label: &str,
    issues: &[&Issue],
    passed: bool,
    network_tests_enabled: bool,
    action: Option<(String, Callback<()>)>,
) -> View {
    let header: View = match action {
        Some((text, callback)) => Grid::new()
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(10.0)
            .children((
                TextBlock::new()
                    .text(label)
                    .font_size(BODY)
                    .font_weight(FontWeight::MEDIUM)
                    .vertical_alignment(VerticalAlignment::Center),
                Button::new()
                    .grid_column(1)
                    .tone(palette, Tone::Secondary)
                    .on_click(callback)
                    .automation_name(text.clone())
                    .content(fa_icon_label(FaIcon::Refresh, &text)),
            ))
            .into(),
        None => TextBlock::new()
            .text(label)
            .font_size(BODY)
            .font_weight(FontWeight::MEDIUM)
            .into(),
    };
    let rows = issues
        .iter()
        .map(|issue| {
            KeyedView::new(
                issue.id.clone(),
                Border::new()
                    .min_height(32.0)
                    .padding(Thickness::new(0.0, 6.0, 0.0, 6.0))
                    .border_brush(palette.border)
                    .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                    .content(
                        Grid::new()
                            .columns([
                                GridLength::Pixel(12.0),
                                GridLength::Auto,
                                GridLength::Star(1.0),
                            ])
                            .column_spacing(8.0)
                            .children((
                                status_dot(if passed { palette.ok } else { palette.muted }),
                                TextBlock::new()
                                    .grid_column(1)
                                    .text(issue.title.clone())
                                    .font_size(CAPTION)
                                    .font_weight(FontWeight::MEDIUM)
                                    .vertical_alignment(VerticalAlignment::Top),
                                TextBlock::new()
                                    .grid_column(2)
                                    .text(
                                        unknown_check_hint(issue, network_tests_enabled)
                                            .map_or_else(
                                                || issue.description.clone(),
                                                str::to_string,
                                            ),
                                    )
                                    .font_size(CAPTION)
                                    .foreground(palette.muted)
                                    .text_wrapping(TextWrapping::Wrap),
                            )),
                    ),
            )
        })
        .collect::<Vec<_>>();

    Border::new()
        .background(palette.card)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .content(
            // Uncontrolled on purpose: declaring `is_expanded(false)` with no
            // change handler made Reactor write `false` back on the next
            // render, so the group snapped shut right after it was opened.
            Expander::new()
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .header(header)
                .content(StackPanel::new().keyed_children(rows)),
        )
        .into()
}

/// The leading severity pill: Critical / Warning in their status colours,
/// Info in the accent, never a filled icon tile.
pub(crate) fn severity_pill(palette: Palette, severity: IssueSeverity) -> View {
    let (label, foreground, background) = match severity {
        IssueSeverity::Critical => ("Critical", palette.err, palette.err_bg),
        IssueSeverity::Warning => ("Warning", palette.warn, palette.warn_bg),
        IssueSeverity::Info => ("Info", palette.accent, palette.info_bg),
        IssueSeverity::Ok => ("OK", palette.ok, palette.ok_bg),
    };
    Border::new()
        .horizontal_alignment(HorizontalAlignment::Left)
        .content(status_pill(label, foreground, background))
        .into()
}

pub(crate) fn remediation_icon(remediation: &RemediationSummary) -> FaIcon {
    if remediation.id.contains("temp") || remediation.id.contains("recycle") {
        return FaIcon::Broom;
    }
    match remediation.tier {
        RemediationTier::OpenTool => FaIcon::ArrowUpRightFromSquare,
        RemediationTier::AutoSafe | RemediationTier::Repair => FaIcon::WandMagicSparkles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_ai_controls_follow_the_committed_enablement_and_mutual_busy_gate() {
        assert!(issue_ai_action_enabled(true, false));
        assert!(!issue_ai_action_enabled(false, false));
        assert!(!issue_ai_action_enabled(true, true));
        assert!(!issue_ai_action_enabled(false, true));
    }

    #[test]
    fn the_issues_page_never_nests_a_scroll_viewer() {
        // #193. Both branches of this page used to wrap themselves in a
        // scroll viewer nested inside the shell's page host. The inner one was
        // measured with unbounded height by the outer one, so it never
        // scrolled, and the outer one's scrollbar was hidden — which is why a
        // standard user could only reach three of the eight maintenance rows.
        // The host owns the one viewer now. Asserting on the source is what
        // makes a re-introduction impossible to miss: `View` exposes no public
        // way to inspect its root control. The needle is split so this test's
        // own text is not a match.
        let needle = concat!("Scroll", "Viewer::new()");
        let occurrences = include_str!("view.rs").matches(needle).count();
        assert_eq!(
            occurrences, 0,
            "pages never nest scroll viewers: the shell page host owns the only one (#193)"
        );
    }
}
