//! The four first-use tasks and the next decision after a scan.
#![deny(unsafe_code)]
use super::{
    DISPLAY, DiagnosticsScreen, Message, Msg, Page, Palette, ShellEnv, Tab, Tone, Toned,
    WfdiagShell, button, flow_rows, heading, link, navigate, panel, section_label, text, title,
    width,
};
use crate::widgets::{
    cards,
    icons::{self, FaIcon},
};
use wfdiag_app::domain::navigation::{
    self, FIRST_VISIT, HealthNext, HealthView, Panel, ResultLink, StorageChoice, has_limits,
};
use wfdiag_native_issues::{Timestamp, guidance::Outcome};
use windows_reactor::*;

pub(super) fn main_action(p: Palette, label: &str, action: Callback<()>) -> View {
    Button::new()
        .tone(p, Tone::Primary)
        .min_height(40.)
        .padding(Thickness::xy(20., 8.))
        .automation_name(label)
        .on_click(action)
        .content(label.to_owned())
        .into()
}
fn quiet(p: Palette, label: &str, action: Callback<()>) -> View {
    Button::new()
        .tone(p, Tone::Ghost)
        .automation_name(label)
        .on_click(action)
        .content(text(p, label).foreground(p.accent))
        .into()
}
fn section_link(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    icon: FaIcon,
    label: &str,
    tab: Tab,
) -> View {
    use crate::app::navigation::Anchor;
    let p = env.palette;
    env.navigator
        .button(Anchor::Section(tab))
        .tone(p, Tone::Secondary)
        .automation_name(label)
        .on_click(link(vc, tab))
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.)
                .children((icons::path(icon), text(p, label).foreground(p.text))),
        )
        .into()
}

impl DiagnosticsScreen {
    pub(super) fn section_header(
        &self,
        env: &ShellEnv<'_>,
        tab: Tab,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let p = env.palette;
        if tab == Tab::Explanation {
            return quiet(p, "Back to PC health", link(vc, Tab::Health));
        }
        let mut links = vec![(quiet(p, "Home", link(vc, Tab::Start)), 103.)];
        match tab {
            Tab::Area(_) | Tab::Maintenance => {
                links.push((quiet(p, "Explore PC details", link(vc, Tab::Areas)), 185.))
            }
            Tab::Applications | Tab::Checklist => links.push((
                quiet(p, "Troubleshoot a problem", link(vc, Tab::Problems)),
                215.,
            )),
            Tab::Cases => links.push((quiet(p, "Timeline", link(vc, Tab::Timeline)), 120.)),
            Tab::Timeline if !self.results.is_empty() => {
                links.push((quiet(p, "All checks", link(vc, Tab::Details)), 114.))
            }
            _ => {}
        }
        if !self.results.is_empty() {
            if self.active_case().is_some()
                && matches!(
                    tab,
                    Tab::Details
                        | Tab::Timeline
                        | Tab::Cases
                        | Tab::Areas
                        | Tab::Area(_)
                        | Tab::Share
                        | Tab::Coverage
                )
            {
                links.push((quiet(p, "Assessment details", link(vc, Tab::Health)), 177.));
            } else if tab == Tab::Health || links.len() == 1 {
                links.push((
                    quiet(
                        p,
                        "Scan details",
                        vc.message(Message::Shell(super::ShellMsg::ScanDetails)),
                    ),
                    146.,
                ));
            }
        }
        flow_rows(links, width(env), 6., HorizontalAlignment::Left)
    }

    pub(super) fn next_scan_choice(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let choice = StorageChoice::for_next(
            env.settings.retain_history,
            env.settings.auto_save,
            self.next_scan_private,
        );
        match choice {
            StorageChoice::Off => views.push(
                cards::caption(p, "History saving is off. The next scan stays in memory.").into(),
            ),
            StorageChoice::Save | StorageChoice::Private => {
                let save = choice == StorageChoice::Save;
                let label = "Save this scan to History";
                views.push(CheckBox::new().content(label).automation_name(label)
                    .automation_help_text("Only for the next scan. This does not change your History preferences.")
                    .is_checked(save).on_click(vc.message(Message::Diagnostics(Msg::KeepNextPrivate(save)))).into());
                if !save {
                    views.push(text(p,"The next scan and its rechecks stay out of History. Exports and the action log are separate.").foreground(p.accent).into());
                }
            }
        }
        if env.settings.auto_fix_safe_issues {
            views.push(text(p,"Automatic safe fixes are on. Eligible changes may run and be rechecked after this scan.").foreground(p.warn).into());
        }
        if env.settings.network_tests_enabled {
            views.push(
                cards::caption(p, "Network tests are enabled for checks that use them.").into(),
            );
        }
    }
    fn next_action(&self, env: &ShellEnv<'_>) -> HealthNext {
        let last = self
            .active_case()
            .and_then(|c| c.measured_outcome(c.attempts.len().checked_sub(1)?));
        HealthNext::choose(
            !self.results.is_empty(),
            env.scan.overview,
            last,
            self.guidance.restart_offer.is_some() && self.guidance.suggestion.is_none(),
        )
    }
    pub(super) fn landing(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        quick: Callback<()>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let next = self.next_action(env);
        let mode = HealthView::choose(self.busy(), !self.results.is_empty(), env.navigator.panel);
        let first = mode == HealthView::Start;
        if first && next != HealthNext::RestartCheck {
            self.first_run(env, vc, quick, views);
            return;
        }
        let mut rows = vec![];
        let icon = if env.scan.overview.is_some_and(|r| r.counts.critical > 0) {
            FaIcon::Issues
        } else {
            FaIcon::Diagnostics
        };
        rows.push(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(10.)
                .children((
                    icons::path(icon)
                        .width(24.)
                        .height(24.)
                        .vertical_alignment(VerticalAlignment::Center),
                    title(p, "PC health")
                        .font_size(DISPLAY)
                        .automation_heading_level(AutomationHeadingLevel::Level1),
                ))
                .into(),
        );
        if first {
            rows.push(text(p, "Check this PC for common problems.").into());
        } else {
            self.result_summary(env, &mut rows);
        }
        if next == HealthNext::RestartCheck
            && let Some(case) = &self.guidance.restart_offer
        {
            rows.push(text(p,format!("Windows restarted · {}. Check the affected items again with current permissions.",case.title())).into());
            rows.push(flow_rows(
                vec![
                    (
                        main_action(
                            p,
                            next.label(),
                            vc.message(Message::Diagnostics(Msg::RestartCheck(Some(
                                case.session_id.clone(),
                            )))),
                        ),
                        211.,
                    ),
                    (
                        quiet(
                            p,
                            "Remind me later",
                            vc.message(Message::Diagnostics(Msg::RestartCheck(None))),
                        ),
                        161.,
                    ),
                ],
                width(env) - 45.,
                8.,
                HorizontalAlignment::Left,
            ));
        } else if !first {
            let action = match next {
                HealthNext::Findings => navigate(vc, Page::Issues),
                HealthNext::Recheck => vc.message(Message::Diagnostics(Msg::Recheck)),
                HealthNext::Coverage => link(vc, Tab::Coverage),
                _ => link(vc, Tab::Details),
            };
            rows.push(main_action(p, next.label(), action));
        }
        let mut home = Vec::new();
        if !first {
            if self.guidance.suggestion.is_some() {
                rows.push(
                    cards::caption(p, "A follow-up check is available in Scan details.").into(),
                );
            }
            home.push(panel(p, rows));
            rows = Vec::new();
            if mode == HealthView::Details {
                if let Some(case) = self.active_case()
                    && let Some(i) = case.attempts.len().checked_sub(1)
                    && let Some(receipt) = crate::widgets::receipt::result(
                        p,
                        case,
                        i,
                        env.narrow || env.settings.display.compact,
                    )
                {
                    rows.push(receipt);
                }
                if let Some(offer) = &self.guidance.suggestion {
                    rows.push(panel(p, super::follow_up_rows(p, offer, vc)));
                }
                rows.push(self.result_links(env, vc, true));
                rows.push(section_label(p, "Next scan").into());
            }
        }
        if first || mode == HealthView::Details {
            let mut scan_actions = Vec::new();
            if next == HealthNext::QuickScan {
                scan_actions.push((main_action(p, next.label(), quick), 180.));
            } else {
                scan_actions.push((button(p, "Run quick scan", quick), 152.));
            }
            scan_actions.push((quiet(p, FIRST_VISIT[1], link(vc, Tab::Scope)), 142.));
            rows.push(flow_rows(
                scan_actions,
                width(env) - 44.,
                8.,
                HorizontalAlignment::Left,
            ));
            self.next_scan_choice(env, vc, &mut rows);
            let tools = flow_rows(
                vec![
                    (
                        section_link(env, vc, FaIcon::Stethoscope, FIRST_VISIT[2], Tab::Problems),
                        224.,
                    ),
                    (
                        section_link(env, vc, FaIcon::ListCheck, FIRST_VISIT[3], Tab::Areas),
                        197.,
                    ),
                ],
                width(env) - 12.,
                10.,
                HorizontalAlignment::Left,
            );
            if first {
                home.extend([panel(p, rows), tools]);
                rows = Vec::new();
            } else {
                rows.push(tools);
            }
        }
        if !first {
            home.push(
                env.navigator
                    .disclosure(Panel::Scan, "Scan details", vc)
                    .content(StackPanel::new().spacing(12.).children(rows))
                    .into(),
            );
        }
        if first && let Some(last) = self.guidance.recent.first() {
            home.push(panel(
                p,
                vec![
                    section_label(p, "Last saved scan").into(),
                    title(p, last.caption()).into(),
                    button(
                        p,
                        "Open in History",
                        vc.message(Message::History(
                            crate::screens::history::state::HistoryMsg::OpenSaved(
                                last.session_id.clone(),
                                last.at,
                            ),
                        )),
                    ),
                ],
            ));
        }
        views.push(
            StackPanel::new()
                .max_width(848.)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .spacing(16.)
                .children(home)
                .into(),
        );
    }
    fn result_summary(&self, env: &ShellEnv<'_>, rows: &mut Vec<View>) {
        let p = env.palette;
        if self.private_scan {
            rows.push(
                text(p, "This scan and its rechecks stay out of History.")
                    .foreground(p.accent)
                    .into(),
            );
        }
        let Some(report) = env.scan.overview else {
            rows.push(
                text(
                    p,
                    "The checks have finished. A current assessment is not available yet.",
                )
                .into(),
            );
            return;
        };
        let count = report.counts.detected;
        let tone = if report.counts.critical > 0 {
            p.err
        } else if report.counts.warnings > 0 || has_limits(report) {
            p.warn
        } else {
            p.text
        };
        let summary = navigation::assessment_headline(report);
        rows.push(
            title(p, summary)
                .foreground(tone)
                .automation_live_setting(AutomationLiveSetting::Polite)
                .into(),
        );
        let timestamp = self.active_case().filter(|c| c.at.secs > 0).map_or_else(
            || "Time unavailable".into(),
            |c| c.at.format("%Y-%m-%d %H:%M UTC"),
        );
        let total = report.collected
            + report.failed
            + report.inconclusive
            + report.skipped
            + report.timed_out;
        rows.push(
            cards::caption(
                p,
                format!(
                    "{} · {timestamp} · {} of {total} checks collected",
                    self.scan_label(),
                    report.collected
                ),
            )
            .into(),
        );
        if total > 0 {
            rows.push(cards::bar(
                p,
                report.collected as f64 * 100. / total as f64,
                p.series,
            ));
        }
        if let Some(f) = report.findings.first() {
            rows.push(title(p, &f.title).into());
        }
        if let Some(case) = self.active_case() {
            if let Some(brief) = self.guidance.health_brief(report, Timestamp::now()) {
                if count == 0
                    || report
                        .findings
                        .first()
                        .is_some_and(|f| brief.title.contains(&f.title))
                {
                    rows.push(text(p, brief.reason).into());
                }
                for issue in brief.other_critical {
                    if !report.findings.first().is_some_and(|f| f.title == issue) {
                        rows.push(
                            text(p, format!("Critical · {issue}"))
                                .foreground(p.err)
                                .into(),
                        );
                    }
                }
            }
            if !case.checklist.is_empty() {
                rows.push(cards::caption(p,"Only the approved checks ran. Automatic fixes were off for this checklist.").into());
            }
            if let Some(i) = case.attempts.len().checked_sub(1) {
                let outcome = case.measured_outcome(i).unwrap_or(Outcome::Unverified);
                rows.push(
                    text(
                        p,
                        format!("{} · {}", case.attempts[i].label(), outcome.label()),
                    )
                    .foreground(if outcome == Outcome::Cleared {
                        p.ok
                    } else {
                        p.warn
                    })
                    .into(),
                );
                rows.push(cards::caption(p, outcome.follow_up()).into());
            }
        }
        if has_limits(report) && count > 0 {
            rows.push(
                cards::caption(
                    p,
                    "Some checks were unavailable. See Scan details for the reasons.",
                )
                .foreground(p.warn)
                .into(),
            );
        }
    }
    pub(super) fn result_links(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        summary: bool,
    ) -> View {
        let p = env.palette;
        if !summary {
            return self.section_header(env, Tab::Details, vc);
        }
        let links = navigation::result_links(
            Some(self.next_action(env)),
            self.active_case().is_some(),
            env.scan.overview,
            env.settings.ai_enabled,
        )
        .into_iter()
        .map(|item| {
            let (label, hint, action) = match item {
                ResultLink::Assessment => (
                    "Assessment details",
                    "Evidence and next steps",
                    link(vc, Tab::Health),
                ),
                ResultLink::Checks => (
                    "All checks",
                    "Measurements and exact values",
                    link(vc, Tab::Details),
                ),
                ResultLink::Findings if env.scan.overview.is_none() => (
                    "Review assessment status",
                    "Check progress or retry",
                    navigate(vc, Page::Issues),
                ),
                ResultLink::Findings => (
                    "Findings",
                    "Problems and available fixes",
                    navigate(vc, Page::Issues),
                ),
                ResultLink::Share => (
                    "Choose what to share",
                    "Review a report before sending",
                    link(vc, Tab::Share),
                ),
                ResultLink::Coverage => (
                    "Skipped checks",
                    "See what was unavailable",
                    link(vc, Tab::Coverage),
                ),
                ResultLink::Explain => (
                    "Explain findings",
                    "Read an explanation on this PC",
                    link(vc, Tab::Explanation),
                ),
                ResultLink::Home => ("PC health", "Back to the summary", link(vc, Tab::Start)),
            };
            Button::new()
                .tone(p, Tone::Secondary)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Left)
                .automation_name(label)
                .automation_help_text(hint)
                .content(
                    StackPanel::new()
                        .spacing(2.)
                        .children((title(p, label), cards::caption(p, hint))),
                )
                .on_click(action)
                .into()
        })
        .collect();
        super::grid(links, if width(env) > 640. { 2 } else { 1 })
    }

    pub(super) fn check_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let Some(task) = self
            .catalog
            .iter()
            .find(|t| self.guide_item.as_deref() == Some(t.id.as_str()))
        else {
            views.push(
                text(
                    p,
                    "This check is no longer available. Open All tools to choose another.",
                )
                .into(),
            );
            return;
        };
        views.push(heading(p, &task.name));
        let mut rows = vec![
            section_label(p, &task.category).into(),
            text(p, &task.description).into(),
        ];
        let result = self.results.iter().any(|r| r.task_id == task.id);
        if result {
            rows.push(main_action(
                p,
                "View result",
                vc.message(Message::Diagnostics(Msg::Inspect(task.id.clone()))),
            ));
        }
        if let Some(reason) =
            self.check_blocked(task, env.is_admin, env.settings.network_tests_enabled)
        {
            rows.push(text(p, reason).foreground(p.warn).into());
            if task.admin_required && !env.is_admin {
                rows.push(button(
                    p,
                    "Restart as administrator",
                    vc.message(Message::Shell(super::ShellMsg::RestartAsAdmin)),
                ));
            } else if task.id == "network_path" {
                rows.push(button(
                    p,
                    "Review network options",
                    vc.message(Message::Settings(
                        crate::dialogs::settings::msg::SettingsMsg::OpenSection(
                            wfdiag_app::domain::navigation::SettingsSection::Scans,
                        ),
                    )),
                ));
            } else {
                rows.push(button(p, "Scan options", link(vc, Tab::Scope)));
            }
        } else {
            if self.results.is_empty() {
                self.next_scan_choice(env, vc, &mut rows);
            } else {
                rows.push(
                    cards::caption(
                        p,
                        "This check updates the current scan and keeps its history choice.",
                    )
                    .into(),
                );
            }
            let run = vc.message(Message::Diagnostics(Msg::RunCheck(task.id.clone())));
            rows.push(if result {
                button(p, "Run check again", run)
            } else {
                main_action(p, "Run check", run)
            });
        }
        views.push(panel(p, rows));
    }
    pub(crate) fn check_blocked(
        &self,
        task: &wfdiag_native_diagnostics::DiagnosticTask,
        admin: bool,
        network: bool,
    ) -> Option<&'static str> {
        navigation::individual_check_limit(task, admin, network, self.scan_kind)
    }
    pub(super) fn share_view(
        &self,
        p: Palette,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        views.push(heading(p, "Share report"));
        views.push(text(p,"Choose a destination for the current scan. You can review the contents before sharing.").into());
        let rows = crate::dialogs::export::review::REPORT_OPTIONS
            .into_iter()
            .map(|(tag, label, description)| {
                let icon = match tag {
                    "export" => FaIcon::FileExport,
                    "copy-diagnostic-report" => FaIcon::Copy,
                    "email" => FaIcon::PaperPlane,
                    "support-package" => FaIcon::Download,
                    _ => FaIcon::ShareNodes,
                };
                Button::new()
                    .tone(p, Tone::Secondary)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Left)
                    .automation_name(label)
                    .automation_help_text(description)
                    .content(
                        Grid::new()
                            .column_spacing(12.)
                            .columns([GridLength::Auto, GridLength::Star(1.)])
                            .children((
                                icons::path(icon).vertical_alignment(VerticalAlignment::Center),
                                StackPanel::new()
                                    .grid_column(1)
                                    .spacing(2.)
                                    .children((title(p, label), cards::caption(p, description))),
                            )),
                    )
                    .on_click(vc.message(Message::Shell(super::ShellMsg::Navigate(Some(
                        tag.to_string(),
                    )))))
                    .into()
            })
            .collect();
        views.push(super::grid(rows, 1));
    }
    pub(super) fn coverage_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        views.push(heading(p, "Checks that need attention"));
        let Some(overview) = env.scan.overview else {
            views.push(text(p, "Wait for the current assessment to finish.").into());
            return;
        };
        views.push(text(p, overview.task_counts()).into());
        for detail in &overview.collection_details {
            views.push(text(p, detail).into());
        }
        views.push(text(p, overview.coverage_text()).into());
        if let Some(retry) = super::super::view::retry_incomplete(p, overview, vc) {
            views.push(retry);
        }
        views.push(button(
            p,
            "Review affected findings",
            navigate(vc, Page::Issues),
        ));
        views.push(button(p, "All checks", link(vc, Tab::Details)));
    }
}
