//! PC health after a scan: one status, each problem with its single fix,
//! what looks good, and one sentence about checks that did not run.
//!
//! Every word and decision comes from `wfdiag_app::domain::health_view` and
//! its companions; this file only lays them out.
#![deny(unsafe_code)]
use super::{
    DISPLAY, DiagnosticsScreen, Message, Msg, Palette, SECTION, ShellEnv, Tab, Tone, Toned,
    WfdiagShell, flow_rows, grid, link, text, title, width,
};
use crate::app::shell_msg::ShellMsg;
use crate::screens::issues::state::IssuesMsg;
use crate::widgets::{badges::status_pill, cards, feedback::Severity, typography::CAPTION};
use wfdiag_app::domain::fix_outcome::fix_outcome;
use wfdiag_app::domain::health_view::{
    ChipKind, GoodArea, HealthView as Health, NotChecked, Tone as HealthTone, health_view,
};
use wfdiag_app::domain::problem_card::{ProblemCard, fix_label};
use wfdiag_app::domain::vocabulary::FixSafety;
use wfdiag_native_issues::IssueSeverity;
use wfdiag_native_remediation::broker::ActionRequest;
use windows_reactor::*;

/// A round icon badge: glyph on a tinted circle.
fn badge(glyph: &str, ink: Color, wash: Color, size: f64) -> View {
    Border::new()
        .width(size)
        .height(size)
        .corner_radius(size / 2.)
        .background(wash)
        .content(
            FontIcon::new()
                .glyph(glyph)
                .font_size(size * 0.45)
                .foreground(ink)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        )
        .vertical_alignment(VerticalAlignment::Top)
        .into()
}

/// The way to the area drill-downs and Windows tools, for people who want them.
fn explore_link(p: Palette, vc: &mut ViewContext<WfdiagShell>) -> View {
    Button::new()
        .tone(p, Tone::Ghost)
        .padding(Thickness::xy(0., 4.))
        .automation_name("Explore PC details")
        .on_click(link(vc, Tab::Areas))
        .content("Explore PC details")
        .into()
}

/// A running fix's steps and Stop, on every PC health view; the home also
/// keeps the recent runs' step results.
pub(super) fn run_panel(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    history: bool,
) -> Option<View> {
    let issues = env.issues;
    let recent = if history {
        issues.run_history.as_slice()
    } else {
        &[]
    };
    if issues.active_run.is_none() && recent.is_empty() {
        return None;
    }
    Some(crate::screens::issues::view::action_run_panel(
        env.palette,
        issues.active_run.as_ref(),
        recent,
        &issues.expanded_runs,
        &issues.verifications,
        vc.message(Message::Issues(IssuesMsg::CancelActionRun)),
        vc.callback(|(id, expanded)| {
            Message::Issues(IssuesMsg::RunExpandedChanged {
                run_id: id,
                expanded,
            })
        }),
    ))
}

/// Help with several problems at once: the safe fixes, and the assistant's
/// ranking and fix plan when it is on.
fn more_help(env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> Option<View> {
    use wfdiag_native_issues::auto_fix::safe_fix_plan;
    use wfdiag_native_remediation::broker::MAX_BATCH_ACTIONS;
    let p = env.palette;
    let issues = env.issues;
    let mut buttons: Vec<(View, f64)> = Vec::new();
    let mut add = |label: &'static str, message: Message| {
        buttons.push((
            Button::new()
                .tone(p, Tone::Secondary)
                .automation_name(label)
                .on_click(vc.message(message))
                .content(label)
                .into(),
            crate::widgets::chrome::estimated_label_width(label, 14., 40.),
        ));
    };
    let idle = !fixes_blocked(env);
    if idle && safe_fix_plan(&issues.issues, env.is_admin, MAX_BATCH_ACTIONS).action_count() > 0 {
        add(
            "Fix the safe ones for me",
            Message::Issues(IssuesMsg::RunSafeFixes),
        );
    }
    if env.settings.ai_enabled {
        if issues.prioritization.busy {
            add(
                "Stop ranking",
                Message::Issues(IssuesMsg::CancelPrioritization),
            );
        } else {
            add(
                "Which should I fix first?",
                Message::Issues(IssuesMsg::Prioritize),
            );
        }
        if issues.fix_plan_busy {
            add("Stop planning", Message::Issues(IssuesMsg::CancelFixPlan));
        } else {
            add(
                "Plan the fixes with the assistant",
                Message::Issues(IssuesMsg::ProposeFixPlan),
            );
        }
    }
    (!buttons.is_empty()).then(|| flow_rows(buttons, width(env), 8., HorizontalAlignment::Left))
}

fn card(p: Palette, body: impl Into<View>) -> View {
    Border::new()
        .background(p.card)
        .border_brush(p.border)
        .border_thickness(1.)
        .corner_radius(12.)
        .padding(Thickness::new(22., 20., 22., 20.))
        .content(body)
        .into()
}

fn section_header(p: Palette, heading: &str, note: &str) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(10.)
        .children((
            title(p, heading)
                .font_size(SECTION + 1.)
                .automation_heading_level(AutomationHeadingLevel::Level2),
            cards::caption(p, note).vertical_alignment(VerticalAlignment::Bottom),
        ))
        .into()
}

fn severity_colors(p: Palette, severity: IssueSeverity) -> (Color, Color) {
    match severity {
        IssueSeverity::Critical => (p.err, p.err_bg),
        IssueSeverity::Warning => (p.warn, p.warn_bg),
        IssueSeverity::Info | IssueSeverity::Ok => (p.accent, p.info_bg),
    }
}

fn safety_colors(p: Palette, safety: FixSafety) -> (Color, Color) {
    match safety {
        FixSafety::SafeToRun => (p.ok, p.ok_bg),
        FixSafety::CantBeUndone => (p.warn, p.warn_bg),
        _ => (p.secondary, p.selected),
    }
}

fn severity_glyph(severity: IssueSeverity) -> &'static str {
    match severity {
        IssueSeverity::Critical => Severity::Error.glyph(),
        IssueSeverity::Warning => Severity::Warning.glyph(),
        IssueSeverity::Info | IssueSeverity::Ok => Severity::Info.glyph(),
    }
}

impl DiagnosticsScreen {
    /// The results home. Falls back to nothing when no assessment exists yet;
    /// the caller then shows the first-run landing.
    pub(super) fn health_home(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        quick: Callback<()>,
        views: &mut Vec<View>,
    ) -> bool {
        let Some(overview) = env.scan.overview else {
            return false;
        };
        let p = env.palette;
        let health = health_view(overview, env.findings, env.is_admin);
        let mut home: Vec<View> = vec![self.status_card(env, vc, &health, quick)];
        if let Some(panel) = run_panel(env, vc, true) {
            home.push(panel);
        }
        if let Some(case) = &self.guidance.restart_offer {
            home.push(card(
                p,
                Grid::new()
                    .columns([GridLength::Auto, GridLength::Star(1.), GridLength::Auto])
                    .column_spacing(16.)
                    .children((
                        badge("\u{E72C}", p.accent, p.info_bg, 44.),
                        StackPanel::new().grid_column(1).spacing(2.).children((
                            title(p, "Your PC restarted").font_size(SECTION + 2.),
                            text(p, format!("See whether “{}” is fixed now.", case.title()))
                                .foreground(p.secondary),
                        )),
                        Button::new()
                            .grid_column(2)
                            .tone(p, Tone::Secondary)
                            .automation_name("Check now")
                            .on_click(vc.message(Message::Diagnostics(Msg::RestartCheck(Some(
                                case.session_id.clone(),
                            )))))
                            .content("Check now")
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
            ));
        }
        if let Some(result) = self.last_fix(env, vc) {
            home.push(result);
        }
        if !health.attention.is_empty() {
            home.push(section_header(p, "Needs attention", "Most important first"));
            for (i, problem) in health.attention.iter().enumerate() {
                let shared = shares_fix_label(&health, problem);
                home.push(problem_view(env, vc, problem, i == 0, shared));
            }
        }
        if !health.worth_a_look.is_empty() {
            home.push(section_header(p, "Worth a look", "Not urgent"));
            for problem in &health.worth_a_look {
                let shared = shares_fix_label(&health, problem);
                home.push(problem_view(env, vc, problem, false, shared));
            }
        }
        if !health.attention.is_empty() || !health.worth_a_look.is_empty() {
            if let Some(help) = more_help(env, vc) {
                home.push(help);
            }
            let issues = env.issues;
            if issues.prioritization.busy
                || issues.prioritization.text.is_some()
                || issues.prioritization.error.is_some()
            {
                home.push(crate::screens::issues::view::issue_prioritization_panel(
                    p,
                    &issues.prioritization,
                ));
            }
            if issues.fix_plan_busy || issues.fix_plan.is_some() || issues.fix_plan_error.is_some()
            {
                home.push(crate::screens::issues::view::fix_plan_panel(
                    p,
                    &issues.issues,
                    &issues.maintenance,
                    issues.fix_plan.as_ref(),
                    issues.fix_plan_busy,
                    issues.fix_plan_error.as_deref(),
                    issues.active_run.is_some(),
                    vc.callback(|value| Message::Issues(IssuesMsg::ReviewFixPlanActions(value))),
                ));
            }
        }
        if !health.looks_good.is_empty() {
            home.push(
                Grid::new()
                    .columns([GridLength::Star(1.), GridLength::Auto])
                    .children((
                        section_header(
                            p,
                            "Looks good",
                            &format!(
                                "{} passed",
                                wfdiag_app::domain::vocabulary::count(
                                    overview.counts.passed,
                                    "check"
                                )
                            ),
                        ),
                        Button::new()
                            .tone(p, Tone::Ghost)
                            .grid_column(1)
                            .automation_name("See all checks and raw results")
                            .on_click(link(vc, Tab::Details))
                            .content("See all checks and raw results"),
                    ))
                    .into(),
            );
            home.push(good_grid(env, &health.looks_good));
        }
        if let Some(note) = &health.not_checked {
            home.push(not_checked_view(env, vc, note, &overview.retry_tasks));
        } else if health.outside_scan > 0 && health.tone != HealthTone::Attention {
            home.push(
                Button::new()
                    .tone(p, Tone::Ghost)
                    .automation_name("Run a full check")
                    .on_click(vc.message(Message::Diagnostics(Msg::RequestFullScan)))
                    .content(format!(
                        "{} more checks are part of a full check",
                        health.outside_scan
                    ))
                    .into(),
            );
        }
        if let Some(offer) = &self.guidance.suggestion {
            home.push(card(
                p,
                StackPanel::new()
                    .spacing(8.)
                    .children(super::follow_up_rows(p, offer, vc)),
            ));
        }
        // Everything else the old summary offered, for people who want it:
        // assessment details, all checks, skipped checks, the next scan's
        // History choice and sharing.
        let mut details = vec![self.result_links(env, vc, true)];
        self.next_scan_choice(env, vc, &mut details);
        home.push(
            env.navigator
                .scan_details(vc)
                .content(StackPanel::new().spacing(12.).children(details))
                .into(),
        );
        home.push(explore_link(p, vc));
        views.push(
            StackPanel::new()
                .max_width(980.)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .spacing(14.)
                .children(home)
                .into(),
        );
        true
    }

    /// Before any scan: one invitation, the scan options, and the common
    /// problems to start from instead.
    pub(super) fn first_run(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        quick: Callback<()>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let mut hero_rows: Vec<View> = vec![
            Border::new()
                .horizontal_alignment(HorizontalAlignment::Center)
                .content(badge(Severity::Success.glyph(), p.accent, p.info_bg, 60.))
                .into(),
            title(p, "Let’s check how this PC is doing")
                .font_size(DISPLAY)
                .text_alignment(TextAlignment::Center)
                .automation_heading_level(AutomationHeadingLevel::Level1)
                .into(),
            text(
                p,
                "We look at storage, security, updates, drivers, network and recent crashes, then tell you in plain words what needs attention.",
            )
            .foreground(p.secondary)
            .text_alignment(TextAlignment::Center)
            .max_width(540.)
            .into(),
            Button::new()
                .tone(p, Tone::Primary)
                .min_height(44.)
                .padding(Thickness::xy(28., 8.))
                .horizontal_alignment(HorizontalAlignment::Center)
                .automation_name("Check my PC")
                .on_click(quick)
                .content("Check my PC")
                .into(),
            cards::caption(p, "About 30 seconds")
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
        ];
        // Whether the scan is saved, and what will run after it, are said
        // before the scan starts.
        let mut choice = Vec::new();
        self.next_scan_choice(env, vc, &mut choice);
        hero_rows.push(
            StackPanel::new()
                .horizontal_alignment(HorizontalAlignment::Center)
                .spacing(6.)
                .children(choice)
                .into(),
        );
        hero_rows.push(
            Button::new()
                .tone(p, Tone::Ghost)
                .horizontal_alignment(HorizontalAlignment::Center)
                .automation_name("Scan options")
                .on_click(link(vc, Tab::Scope))
                .content("Scan options")
                .into(),
        );
        let hero = card(
            p,
            StackPanel::new()
                .spacing(12.)
                .horizontal_alignment(HorizontalAlignment::Center)
                .children(hero_rows),
        );
        let mut symptoms: Vec<View> = vec![
            StackPanel::new()
                .spacing(2.)
                .children((
                    title(p, "Or start from what you’re noticing")
                        .font_size(SECTION + 1.)
                        .automation_heading_level(AutomationHeadingLevel::Level2),
                    cards::caption(p, "Each runs only the checks for that problem."),
                ))
                .into(),
        ];
        self.symptom_finder(env, vc, &mut symptoms);
        let mut home = vec![
            hero,
            StackPanel::new().spacing(12.).children(symptoms).into(),
        ];
        if let Some(last) = self.guidance.recent.first() {
            home.push(card(
                p,
                Grid::new()
                    .columns([GridLength::Star(1.), GridLength::Auto])
                    .children((
                        StackPanel::new().spacing(2.).children((
                            cards::caption(p, "Last saved scan"),
                            title(p, last.caption()),
                        )),
                        Button::new()
                            .grid_column(1)
                            .tone(p, Tone::Secondary)
                            .automation_name("Open in History")
                            .on_click(vc.message(Message::History(
                                crate::screens::history::state::HistoryMsg::OpenSaved(
                                    last.session_id.clone(),
                                    last.at,
                                ),
                            )))
                            .content("Open in History")
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
            ));
        }
        home.push(explore_link(p, vc));
        views.push(
            StackPanel::new()
                .max_width(880.)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .spacing(28.)
                .children(home)
                .into(),
        );
    }

    fn status_card(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        health: &Health,
        quick: Callback<()>,
    ) -> View {
        let p = env.palette;
        let (glyph, ink, wash) = match health.tone {
            HealthTone::Attention => (Severity::Warning.glyph(), p.warn, p.warn_bg),
            HealthTone::Healthy => (Severity::Success.glyph(), p.ok, p.ok_bg),
            HealthTone::Limited | HealthTone::Notes | HealthTone::NothingVerified => {
                (Severity::Info.glyph(), p.accent, p.info_bg)
            }
        };
        let when = self.active_case().filter(|c| c.at.secs > 0).map_or_else(
            || "Checked just now".to_owned(),
            |c| format!("Checked {}", c.at.format("%Y-%m-%d %H:%M UTC")),
        );
        let mut heading = vec![
            title(p, &health.headline)
                .font_size(DISPLAY)
                .automation_heading_level(AutomationHeadingLevel::Level1)
                .automation_live_setting(AutomationLiveSetting::Polite)
                .into(),
            cards::caption(p, when).into(),
        ];
        if self.private_scan {
            heading.push(
                text(
                    p,
                    "Not saved to History. This scan and its rechecks disappear when you close WFDiag.",
                )
                .font_size(CAPTION)
                .foreground(p.secondary)
                .into(),
            );
        }
        if self.active_case().is_some_and(|c| !c.checklist.is_empty()) {
            heading.push(
                text(
                    p,
                    "Only the approved checks ran. Automatic fixes were off for this checklist.",
                )
                .font_size(CAPTION)
                .foreground(p.secondary)
                .into(),
            );
        }
        let actions = flow_rows(
            vec![
                (
                    Button::new()
                        .tone(p, Tone::Ghost)
                        .automation_name("Share report")
                        .on_click(
                            vc.message(Message::Shell(ShellMsg::Navigate(Some("export".into())))),
                        )
                        .content("Share report")
                        .into(),
                    120.,
                ),
                (
                    // Quick, full or chosen checks: one click from here.
                    Button::new()
                        .tone(p, Tone::Ghost)
                        .automation_name("Scan options")
                        .on_click(link(vc, Tab::Scope))
                        .content("Scan options")
                        .into(),
                    120.,
                ),
                (
                    Button::new()
                        .tone(p, Tone::Secondary)
                        .automation_name("Scan again")
                        .on_click(quick)
                        .content("Scan again")
                        .into(),
                    110.,
                ),
            ],
            // On one line when there is room; stacked on narrow windows so
            // the headline keeps its width.
            (width(env) - 56. - 36. - 300.).clamp(120., 390.),
            8.,
            HorizontalAlignment::Right,
        );
        let chips: Vec<(View, f64)> = health
            .chips
            .iter()
            .map(|chip| {
                let (fg, bg) = match chip.kind {
                    ChipKind::Attention => (p.warn, p.warn_bg),
                    ChipKind::WorthALook => (p.accent, p.info_bg),
                    ChipKind::Good => (p.ok, p.ok_bg),
                    ChipKind::NotChecked => (p.secondary, p.selected),
                };
                (
                    status_pill(&chip.text, fg, bg),
                    crate::widgets::chrome::estimated_label_width(&chip.text, CAPTION, 28.),
                )
            })
            .collect();
        card(
            p,
            StackPanel::new().spacing(16.).children((
                Grid::new()
                    .columns([GridLength::Auto, GridLength::Star(1.), GridLength::Auto])
                    .column_spacing(18.)
                    .children((
                        badge(glyph, ink, wash, 56.),
                        StackPanel::new()
                            .grid_column(1)
                            .spacing(4.)
                            .children(heading),
                        Border::new().grid_column(2).content(actions),
                    )),
                flow_rows(chips, width(env) - 80., 8., HorizontalAlignment::Left),
            )),
        )
    }

    /// The result of the last fix, when it belongs to the visible scan.
    /// The latest fix of this scan, where a fix can start (an area, a
    /// problem, Maintenance tools), so its result shows where the person is.
    pub(super) fn recent_fix(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        tab: crate::screens::diagnostics::state::GuideTab,
    ) -> Option<View> {
        use crate::screens::diagnostics::state::GuideTab as Tab;
        // Only a fix made in this scan, not one carried over from a
        // linked session, and only on the page it belongs to.
        let case = self.active_case()?;
        if case.attempts.len() <= case.inherited_attempts {
            return None;
        }
        let issue = case.attempts.last()?.issue_id.as_deref();
        let belongs = match tab {
            Tab::Problem(rule) => issue == Some(rule),
            Tab::Area(area) => {
                issue.and_then(wfdiag_native_issues::guidance::Area::for_issue) == Some(area)
            }
            Tab::Maintenance => issue.is_none(),
            _ => false,
        };
        belongs.then(|| self.last_fix(env, vc)).flatten()
    }

    fn last_fix(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> Option<View> {
        let p = env.palette;
        let case = self.active_case()?;
        let index = case.attempts.len().checked_sub(1)?;
        let attempt = case.attempts.get(index)?;
        let verdict = case.measured_outcome(index);
        let outcome = fix_outcome(verdict, case.receipt(index));
        let catalog_label = wfdiag_native_issues::find_remediation_metadata(&attempt.action_id)
            .map_or(attempt.action_id.as_str(), |m| m.label);
        let mut rows: Vec<View> = vec![
            cards::caption(
                p,
                format!("Last fix: {}", fix_label(&attempt.action_id, catalog_label)),
            )
            .into(),
            title(p, &outcome.headline).font_size(SECTION + 2.).into(),
            text(p, outcome.detail).foreground(p.secondary).into(),
        ];
        // The measured receipt: what ran, how it was verified, before and
        // after. Shown in place, not behind a link.
        if let Some(receipt) = crate::widgets::receipt::result(p, case, index, true) {
            rows.push(receipt);
        } else if let (Some(before), Some(after)) = (&outcome.before, &outcome.after) {
            rows.push(
                text(p, format!("Before: {before} · Now: {after}"))
                    .font_size(CAPTION)
                    .foreground(p.muted)
                    .into(),
            );
        }
        if matches!(
            verdict,
            Some(
                wfdiag_native_issues::guidance::Outcome::ToolOpened
                    | wfdiag_native_issues::guidance::Outcome::AwaitingRecheck
                    | wfdiag_native_issues::guidance::Outcome::Unverified
                    | wfdiag_native_issues::guidance::Outcome::RestartUnverified
            )
        ) && !env.scan.busy
        {
            rows.push(
                Button::new()
                    .tone(p, Tone::Secondary)
                    .automation_name("Check again")
                    .on_click(vc.message(Message::Diagnostics(Msg::Recheck)))
                    .content("Check again")
                    .into(),
            );
        }
        if let Some(feedback) = case.feedback_for_attempt(index) {
            rows.push(
                cards::caption(p, format!("You reported {}", feedback.answer.label())).into(),
            );
        }
        if !env.scan.busy
            && let Some(checkpoint) = case.action_checkpoint(index)
            && case.feedback_for_attempt(index).is_none()
        {
            // Which check the answer is about: the fix, or a later recheck.
            rows.push(cards::caption(p, checkpoint.label()).into());
            // How the PC feels is recorded next to the measured verdict.
            let answer = |label: &str, value: wfdiag_native_issues::guidance::SymptomAnswer| {
                (
                    Button::new()
                        .tone(p, Tone::Secondary)
                        .automation_name(label)
                        .on_click(vc.message(Message::Diagnostics(Msg::RateRecheck(
                            checkpoint.clone(),
                            value,
                        ))))
                        .content(label.to_owned())
                        .into(),
                    90.,
                )
            };
            rows.push(
                Grid::new()
                    .columns([GridLength::Star(1.), GridLength::Auto])
                    .margin(Thickness::new(0., 6., 0., 0.))
                    .children((
                        text(p, "Does the PC feel better?")
                            .foreground(p.secondary)
                            .vertical_alignment(VerticalAlignment::Center),
                        Border::new().grid_column(1).content(flow_rows(
                            vec![
                                answer("Yes", wfdiag_native_issues::guidance::SymptomAnswer::Fixed),
                                answer(
                                    "Not yet",
                                    wfdiag_native_issues::guidance::SymptomAnswer::Same,
                                ),
                            ],
                            200.,
                            8.,
                            HorizontalAlignment::Right,
                        )),
                    ))
                    .into(),
            );
        }
        Some(card(p, StackPanel::new().spacing(6.).children(rows)))
    }
}

/// Fixes cannot start on a list that is not the visible scan's, or while a
/// scan or another fix is running (the Issues page applies the same rule).
fn fixes_blocked(env: &ShellEnv<'_>) -> bool {
    !env.issues.projection_current(env.scan.session_id)
        || env.issues.active_run.is_some()
        || env.issues.busy
        || env.scan.busy
}

/// Another visible problem offers the same fix label, so a button named only
/// by it would be ambiguous to assistive technology and UI Automation.
fn shares_fix_label(health: &Health, problem: &ProblemCard) -> bool {
    let Some(fix) = &problem.fix else {
        return false;
    };
    health
        .attention
        .iter()
        .chain(&health.worth_a_look)
        .filter(|other| other.fix.as_ref().is_some_and(|f| f.label == fix.label))
        .count()
        > 1
}

fn problem_view(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    problem: &ProblemCard,
    primary: bool,
    shared_label: bool,
) -> View {
    let p = env.palette;
    let (ink, wash) = severity_colors(p, problem.severity);
    let mut body: Vec<View> = vec![
        flow_rows(
            vec![
                (
                    title(p, &problem.title)
                        .font_size(SECTION + 1.)
                        .automation_heading_level(AutomationHeadingLevel::Level3)
                        .into(),
                    crate::widgets::chrome::estimated_label_width(&problem.title, SECTION + 1., 8.),
                ),
                (status_pill(problem.severity_label, ink, wash), 96.),
            ],
            width(env) - 120.,
            10.,
            HorizontalAlignment::Left,
        ),
        text(p, &problem.why).foreground(p.secondary).into(),
    ];
    if !problem.detail.is_empty() {
        body.push(
            text(p, &problem.detail)
                .font_size(CAPTION)
                .foreground(p.muted)
                .into(),
        );
    }
    if let Some(fix) = &problem.fix {
        let (fg, bg) = safety_colors(p, fix.safety);
        let request = ActionRequest {
            issue_id: Some(problem.issue_id.clone()),
            remediation_id: fix.remediation_id.clone(),
        };
        let button = Button::new()
            .tone(
                p,
                if primary {
                    Tone::Primary
                } else {
                    Tone::Secondary
                },
            )
            .automation_name(if shared_label {
                format!("{} · {}", fix.label, problem.title)
            } else {
                fix.label.clone()
            })
            .is_enabled(!fixes_blocked(env))
            .on_click(vc.message(Message::Issues(IssuesMsg::RunRemediation(request))))
            .content(fix.label.clone())
            .tooltip(if fixes_blocked(env) {
                "Available when the current scan or fix has finished"
            } else {
                ""
            });
        body.push(flow_rows(
            vec![
                (
                    button,
                    crate::widgets::chrome::estimated_label_width(&fix.label, 14., 40.),
                ),
                (status_pill(fix.safety.label(), fg, bg), 120.),
                (
                    cards::caption(p, fix.safety.detail()).into(),
                    crate::widgets::chrome::estimated_label_width(fix.safety.detail(), CAPTION, 4.),
                ),
            ],
            width(env) - 120.,
            10.,
            HorizontalAlignment::Left,
        ));
    }
    if let Some(rule) = wfdiag_native_issues::issue_catalog::catalog()
        .iter()
        .find(|spec| spec.id == problem.issue_id)
    {
        body.push(
            Button::new()
                .tone(p, Tone::Ghost)
                .padding(Thickness::xy(0., 4.))
                .automation_name(format!("Details for {}", problem.title))
                .on_click(link(vc, Tab::Problem(rule.id)))
                .content(if problem.fix.is_some() {
                    "Details and other fixes"
                } else {
                    "Details"
                })
                .into(),
        );
    }
    card(
        p,
        Grid::new()
            .columns([GridLength::Auto, GridLength::Star(1.)])
            .column_spacing(16.)
            .children((
                badge(severity_glyph(problem.severity), ink, wash, 36.),
                StackPanel::new().grid_column(1).spacing(8.).children(body),
            )),
    )
}

impl DiagnosticsScreen {
    /// One problem: plain words, every way to fix it, then the technical
    /// details and the assistant.
    pub(super) fn problem_page(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        id: &'static str,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let mut page: Vec<View> = vec![
            Button::new()
                .tone(p, Tone::Ghost)
                .padding(Thickness::xy(0., 4.))
                .automation_name("Back to PC health")
                .on_click(link(vc, Tab::Start))
                .content("← PC health")
                .into(),
        ];
        let Some(issue) = env.findings.iter().find(|i| i.id == id && i.detected) else {
            page.push(title(p, "This problem is no longer detected").into());
            page.push(
                text(p, "Scan again to see the current state.")
                    .foreground(p.secondary)
                    .into(),
            );
            views.push(
                StackPanel::new()
                    .max_width(920.)
                    .spacing(14.)
                    .children(page)
                    .into(),
            );
            return;
        };
        let problem = wfdiag_app::domain::problem_card::problem_card(issue, env.is_admin);
        let (ink, wash) = severity_colors(p, problem.severity);
        page.push(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.)])
                .column_spacing(18.)
                .children((
                    badge(severity_glyph(problem.severity), ink, wash, 48.),
                    StackPanel::new().grid_column(1).spacing(6.).children((
                        flow_rows(
                            vec![
                                (
                                    title(p, &problem.title)
                                        .font_size(DISPLAY - 2.)
                                        .automation_heading_level(AutomationHeadingLevel::Level1)
                                        .into(),
                                    crate::widgets::chrome::estimated_label_width(
                                        &problem.title,
                                        DISPLAY - 2.,
                                        8.,
                                    ),
                                ),
                                (status_pill(problem.severity_label, ink, wash), 96.),
                            ],
                            width(env) - 90.,
                            10.,
                            HorizontalAlignment::Left,
                        ),
                        text(p, &problem.why).foreground(p.secondary),
                        cards::caption(p, &problem.detail),
                    )),
                ))
                .into(),
        );
        let options = wfdiag_app::domain::problem_card::fix_options(issue, env.is_admin);
        if !options.is_empty() {
            page.push(section_header(
                p,
                "How to fix it",
                "Choose one. You confirm once before anything changes.",
            ));
            for (i, option) in options.iter().enumerate() {
                let (fg, bg) = safety_colors(p, option.choice.safety);
                let request = ActionRequest {
                    issue_id: option.issue_id.clone(),
                    remediation_id: option.choice.remediation_id.clone(),
                };
                page.push(card(
                    p,
                    Grid::new()
                        .columns([GridLength::Star(1.), GridLength::Auto])
                        .column_spacing(16.)
                        .children((
                            StackPanel::new().spacing(4.).children((
                                flow_rows(
                                    vec![
                                        (
                                            title(p, &option.choice.label).into(),
                                            crate::widgets::chrome::estimated_label_width(
                                                &option.choice.label,
                                                SECTION,
                                                8.,
                                            ),
                                        ),
                                        (status_pill(option.choice.safety.label(), fg, bg), 120.),
                                    ],
                                    width(env) - 260.,
                                    10.,
                                    HorizontalAlignment::Left,
                                ),
                                cards::caption(p, option.choice.safety.detail()),
                                text(p, &option.description)
                                    .font_size(CAPTION)
                                    .foreground(p.muted),
                            )),
                            Button::new()
                                .grid_column(1)
                                .tone(
                                    p,
                                    if i == 0 {
                                        Tone::Primary
                                    } else {
                                        Tone::Secondary
                                    },
                                )
                                .automation_name(option.choice.label.clone())
                                .is_enabled(!fixes_blocked(env))
                                .on_click(
                                    vc.message(Message::Issues(IssuesMsg::RunRemediation(request))),
                                )
                                .content(if option.choice.safety == FixSafety::OpensWindows {
                                    "Open"
                                } else {
                                    "Choose"
                                })
                                .vertical_alignment(VerticalAlignment::Center),
                        )),
                ));
            }
        }
        let mut technical: Vec<View> = vec![
            cards::caption(
                p,
                format!("{} · rule {}", problem.technical_title, problem.issue_id),
            )
            .into(),
            text(p, &issue.recommendation)
                .font_size(CAPTION)
                .foreground(p.muted)
                .into(),
        ];
        if let Some(tasks) = &issue.source_tasks {
            technical.push(cards::caption(p, format!("Checks: {}", tasks.join(", "))).into());
        }
        technical.push(
            Button::new()
                .tone(p, Tone::Ghost)
                .padding(Thickness::xy(0., 4.))
                .automation_name("See these checks in All checks")
                .on_click(link(vc, Tab::Details))
                .content("See these checks in All checks")
                .into(),
        );
        if env.settings.ai_enabled {
            technical.push(
                Button::new()
                    .tone(p, Tone::Ghost)
                    .padding(Thickness::xy(0., 4.))
                    .automation_name("Ask the assistant about this")
                    .on_click(vc.message(Message::Issues(IssuesMsg::AskAiAboutIssue(
                        problem.issue_id.clone(),
                    ))))
                    .content("Ask the assistant about this")
                    .into(),
            );
        }
        page.push(
            Expander::new()
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .automation_name("Technical details")
                .header("Technical details")
                .content(StackPanel::new().spacing(4.).children(technical))
                .into(),
        );
        views.push(
            StackPanel::new()
                .max_width(920.)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .spacing(14.)
                .children(page)
                .into(),
        );
    }
}

fn good_grid(env: &ShellEnv<'_>, areas: &[GoodArea]) -> View {
    let p = env.palette;
    let available = width(env);
    let columns = if available >= 880. {
        3
    } else if available >= 560. {
        2
    } else {
        1
    };
    let cells = areas
        .iter()
        .map(|area| {
            let (glyph, ink) = if area.complete {
                (Severity::Success.glyph(), p.ok)
            } else {
                (Severity::Info.glyph(), p.muted)
            };
            Border::new()
                .background(p.card)
                .border_brush(p.border)
                .border_thickness(1.)
                .corner_radius(10.)
                .padding(Thickness::new(14., 12., 14., 12.))
                .content(
                    Grid::new()
                        .columns([GridLength::Auto, GridLength::Star(1.)])
                        .column_spacing(12.)
                        .children((
                            FontIcon::new()
                                .glyph(glyph)
                                .font_size(16.)
                                .foreground(ink)
                                .vertical_alignment(VerticalAlignment::Top)
                                .margin(Thickness::new(0., 2., 0., 0.)),
                            StackPanel::new()
                                .grid_column(1)
                                .spacing(2.)
                                .children((title(p, area.title), cards::caption(p, &area.line))),
                        )),
                )
                .into()
        })
        .collect();
    grid(cells, columns)
}

fn not_checked_view(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    note: &NotChecked,
    retry_tasks: &[String],
) -> View {
    let p = env.palette;
    let action: Option<(&str, Callback<()>)> = if note.needs_admin && !env.is_admin {
        Some((
            "Restart as administrator",
            vc.message(Message::Shell(ShellMsg::RestartAsAdmin)),
        ))
    } else if note.can_retry && !retry_tasks.is_empty() {
        Some((
            "Try them again",
            vc.message(Message::Issues(IssuesMsg::RunMissingChecks(
                retry_tasks.to_vec(),
            ))),
        ))
    } else if note.needs_connectivity {
        Some((
            "Open Settings",
            vc.message(Message::Settings(
                crate::dialogs::settings::msg::SettingsMsg::Open,
            )),
        ))
    } else {
        None
    };
    let mut columns = vec![GridLength::Auto, GridLength::Star(1.)];
    let mut children: Vec<View> = vec![
        FontIcon::new()
            .glyph(Severity::Info.glyph())
            .font_size(18.)
            .foreground(p.muted)
            .vertical_alignment(VerticalAlignment::Top)
            .into(),
        StackPanel::new()
            .grid_column(1)
            .spacing(4.)
            .children((
                title(p, &note.title).automation_heading_level(AutomationHeadingLevel::Level2),
                cards::caption(p, &note.detail),
            ))
            .into(),
    ];
    if let Some((label, on_click)) = action {
        columns.push(GridLength::Auto);
        children.push(
            Button::new()
                .grid_column(2)
                .tone(p, Tone::Secondary)
                .automation_name(label)
                .on_click(on_click)
                .content(label)
                .vertical_alignment(VerticalAlignment::Center)
                .into(),
        );
    }
    Border::new()
        .border_brush(p.border_strong)
        .border_thickness(1.)
        .corner_radius(12.)
        .padding(Thickness::new(22., 18., 22., 18.))
        .content(
            Grid::new()
                .columns(columns)
                .column_spacing(14.)
                .children(children),
        )
        .into()
}
