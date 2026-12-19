//! The plain-language side of Diagnostics. The engine supplies the evidence,
//! recommended checks and verdicts. These controls only select and render them.
#![deny(unsafe_code)]

mod checklist;
use super::state::{DiagnosticsMsg as Msg, DiagnosticsScreen, GuideTab as Tab};
use super::view::{meta_text, overview_band, scan_actions};
use crate::app::{
    WfdiagShell, message::Message, screen::ShellEnv, shell_msg::ShellMsg, state::Page,
};
use crate::widgets::{
    buttons::{Tone, Toned},
    chrome::{filter_field, flow_rows, page_header_with, section_label, segment_button, segmented},
    icons::{self, FaIcon},
    palette_colors::Palette,
    typography::{BODY, CAPTION, CARD_RADIUS, DISPLAY, SECTION},
};
use wfdiag_app::domain::recording_link::{Recorder, RecordingLink};
use wfdiag_native_issues::{
    IssueSeverity,
    guidance::{self, Case, ChangeKind, Symptom, SymptomQuery},
};
use windows_reactor::*;

fn text(p: Palette, label: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .text(label)
        .font_size(BODY)
        .foreground(p.secondary)
        .text_wrapping(TextWrapping::Wrap)
}
fn title(p: Palette, label: impl AsRef<str>) -> TextBlock {
    text(p, label)
        .font_size(SECTION)
        .font_weight(FontWeight::SEMI_BOLD)
        .foreground(p.text)
}
fn heading(p: Palette, label: impl AsRef<str>) -> View {
    title(p, label)
        .font_size(DISPLAY)
        .automation_heading_level(AutomationHeadingLevel::Level2)
        .into()
}
fn pair(p: Palette, label: impl AsRef<str>, detail: impl AsRef<str>) -> View {
    StackPanel::new()
        .spacing(3.0)
        .children((title(p, label), text(p, detail)))
        .into()
}
fn panel(p: Palette, views: Vec<View>) -> View {
    Border::new()
        .background(p.card)
        .corner_radius(CARD_RADIUS)
        .border_brush(p.border)
        .border_thickness(1.0)
        .padding(Thickness::uniform(14.0))
        .content(StackPanel::new().spacing(10.0).children(views))
        .into()
}
fn button(p: Palette, label: &str, action: Callback<()>) -> View {
    Button::new()
        .tone(p, Tone::Secondary)
        .automation_name(label)
        .content(label.to_owned())
        .on_click(action)
        .into()
}
fn link(vc: &mut ViewContext<WfdiagShell>, tab: Tab) -> Callback<()> {
    vc.message(Message::Diagnostics(Msg::Section(tab)))
}
fn navigate(vc: &mut ViewContext<WfdiagShell>, page: Page) -> Callback<()> {
    vc.message(Message::Shell(ShellMsg::Navigate(Some(page.tag().into()))))
}
fn width(env: &ShellEnv<'_>) -> f64 {
    (env.window_size.width - if env.pane_expanded { 300.0 } else { 132.0 }).max(280.0)
}
fn grid(cells: Vec<View>, columns: usize) -> View {
    Grid::new()
        .columns(vec![GridLength::Star(1.0); columns])
        .rows(vec![GridLength::Auto; cells.len().div_ceil(columns)])
        .column_spacing(10.0)
        .row_spacing(10.0)
        .children(
            cells
                .into_iter()
                .enumerate()
                .map(|(i, cell)| {
                    Border::new()
                        .grid_row((i / columns) as i32)
                        .grid_column((i % columns) as i32)
                        .content(cell)
                        .into()
                })
                .collect::<Vec<View>>(),
        )
        .into()
}
fn tile(p: Palette, icon: FaIcon, label: &str, detail: &str, click: Callback<()>) -> Button {
    Button::new()
        .tone(p, Tone::SecondaryAccentIcon)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .vertical_alignment(VerticalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::xy(14.0, 12.0))
        .automation_name(label)
        .automation_help_text(detail)
        .on_click(click)
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0)])
                .column_spacing(12.0)
                .children((
                    icons::path(icon)
                        .vertical_alignment(VerticalAlignment::Top)
                        .margin(Thickness::new(0.0, 3.0, 0.0, 0.0)),
                    Border::new().grid_column(1).content(pair(p, label, detail)),
                )),
        )
}
fn icon(symptom: Symptom) -> FaIcon {
    match symptom {
        Symptom::Slow => FaIcon::ChartLine,
        Symptom::Crash => FaIcon::TriangleExclamation,
        Symptom::Internet => FaIcon::Globe,
        Symptom::Update => FaIcon::Windows,
        Symptom::Space => FaIcon::HardDrive,
        Symptom::Battery => FaIcon::Bolt,
        Symptom::Gaming => FaIcon::Desktop,
        Symptom::Audio => FaIcon::Gear,
        Symptom::Printer => FaIcon::List,
        Symptom::Security => FaIcon::ShieldHalved,
        Symptom::Startup | Symptom::Sleep => FaIcon::ClockRotateLeft,
    }
}

fn follow_up_rows(
    p: Palette,
    offer: &wfdiag_app::domain::follow_up::Suggestion,
    vc: &mut ViewContext<WfdiagShell>,
) -> Vec<View> {
    let decide = |choice| Message::Diagnostics(Msg::FollowUp(offer.session_id.clone(), choice));
    vec![
        pair(p, offer.question, &offer.detail),
        button(p, &offer.label, vc.message(decide(offer.choice))),
        button(
            p,
            offer.decline,
            vc.message(decide(wfdiag_app::domain::follow_up::CheckChoice::Decline)),
        ),
    ]
}

fn recommendation_rows(
    p: Palette,
    step: &wfdiag_native_issues::next_steps::NextStep,
    vc: &mut ViewContext<WfdiagShell>,
) -> Vec<View> {
    use crate::screens::issues::state::IssuesMsg;
    let mut rows = vec![];
    if let Some(action) = &step.remediation {
        let request = wfdiag_native_remediation::broker::ActionRequest {
            remediation_id: action.id.clone(),
            issue_id: Some(step.issue_id.clone()),
        };
        rows.push(
            text(p, guidance::risk(&action.id))
                .font_size(CAPTION)
                .into(),
        );
        rows.push(button(
            p,
            &format!("Review · {}", action.label),
            vc.message(Message::Issues(IssuesMsg::RunRemediation(request))),
        ));
    } else if let Some(in_app) = step.in_app {
        rows.push(button(
            p,
            in_app.label(),
            vc.message(Message::Issues(IssuesMsg::ShowProcesses(in_app))),
        ));
    }
    rows
}

impl DiagnosticsScreen {
    pub(crate) fn guide_active(&self, env: &ShellEnv<'_>) -> bool {
        !self.busy()
            && (self.results.is_empty() || (!env.deterministic_visual && self.tab != Tab::Details))
    }

    fn privacy_choice(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let p = env.palette;
        let mut rows: Vec<View> = Vec::new();
        if self.private_scan {
            rows.push(text(p,"This scan and its rechecks stay out of History. Your saved preferences are unchanged.").foreground(p.accent).into());
        }
        if !self.busy()
            && (self.next_scan_private || env.settings.retain_history && env.settings.auto_save)
        {
            let label = "Keep the next scan out of History";
            rows.push(
                CheckBox::new()
                    .content(label)
                    .automation_name(label)
                    .is_checked(self.next_scan_private)
                    .on_click(vc.message(Message::Diagnostics(Msg::KeepNextPrivate(
                        !self.next_scan_private,
                    ))))
                    .into(),
            );
        }
        if self.next_scan_private || self.private_scan {
            rows.push(text(p,"This choice affects History only. Files you export and the action audit log are kept separately.").font_size(CAPTION).into());
        }
        StackPanel::new().spacing(3.0).children(rows).into()
    }

    fn sections(&self, env: &ShellEnv<'_>, tab: Tab, vc: &mut ViewContext<WfdiagShell>) -> View {
        let p = env.palette;
        let mut tabs = vec![(Tab::Start, "Troubleshoot")];
        if !self.results.is_empty() {
            tabs.push((Tab::Health, "PC health"));
        }
        tabs.extend([(Tab::Timeline, "Timeline"), (Tab::Cases, "Sessions")]);
        if !self.results.is_empty() {
            tabs.push((Tab::Details, "Results"));
        }
        let per_row = if width(env) < 490.0 { 3 } else { 5 };
        let groups = tabs
            .chunks(per_row)
            .map(|row| {
                let buttons = row
                    .iter()
                    .map(|&(t, label)| segment_button(p, label, t == tab, link(vc, t)))
                    .collect();
                segmented(p, buttons)
            })
            .collect::<Vec<_>>();
        StackPanel::new()
            .horizontal_alignment(HorizontalAlignment::Left)
            .spacing(6.0)
            .children(groups)
            .into()
    }

    pub(super) fn results_header(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let mut views = vec![];
        if let Some(overview) = env.scan.overview {
            views.push(overview_band(env, overview, vc));
        }
        if !env.deterministic_visual {
            views.push(self.privacy_choice(env, vc));
            views.push(
                Border::new()
                    .margin(Thickness::new(0.0, 0.0, 0.0, 26.0))
                    .content(self.sections(env, Tab::Details, vc))
                    .into(),
            );
        }
        StackPanel::new().children(views).into()
    }

    pub(super) fn guide_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        quick: Callback<()>,
        full: Callback<()>,
    ) -> View {
        let p = env.palette;
        let tab = match self.tab {
            Tab::Health | Tab::Details | Tab::Explanation if self.results.is_empty() => Tab::Start,
            t => t,
        };
        let meta = if self.results.is_empty() {
            "Ready to diagnose".to_string()
        } else {
            format!("{} · {} results", self.scan_label(), self.results.len())
        };
        let header = page_header_with(
            p,
            Page::Diagnostics,
            meta_text(p, meta),
            scan_actions(p, None, quick, full.clone()),
        );
        let mut views = vec![self.sections(env, tab, vc)];
        if !env.deterministic_visual {
            views.push(self.privacy_choice(env, vc));
        }
        if tab != Tab::Explanation
            && let Some(case) = &self.guidance.restart_offer
            && self.guidance.suggestion.is_none()
        {
            views.push(panel(p, vec![
                pair(p, format!("Windows restarted · {}", case.title()),
                    "Recheck the affected items with your current permissions and connectivity settings. No repair will run."),
                button(p, "Recheck after restart", vc.message(Message::Diagnostics(
                    Msg::RestartCheck(Some(case.session_id.clone()))
                ))),
                button(p, "Remind me next launch", vc.message(Message::Diagnostics(Msg::RestartCheck(None)))),
            ]));
        }
        let brief_visible = tab == Tab::Health
            && !env.settings.advanced_diagnostics
            && self.active_case().is_some()
            && env.scan.overview.is_some();
        if let Some(offer) = &self.guidance.suggestion
            && !brief_visible
            && tab != Tab::Explanation
        {
            views.push(panel(p, follow_up_rows(p, offer, vc)));
        }
        if let Some(message) = self.guidance.recovery.message() {
            let mut rows = vec![text(p, message).foreground(p.warn).into()];
            if self.guidance.recovery == wfdiag_app::domain::cases::SessionRecovery::NeedsRetry {
                rows.push(button(
                    p,
                    "Retry session recovery",
                    vc.message(Message::History(
                        crate::screens::history::state::HistoryMsg::Refresh,
                    )),
                ));
            }
            views.push(panel(p, rows));
        }
        if let Some(error) = &self.guidance.error {
            views.push(
                text(p, format!("Session history unavailable · {error}"))
                    .foreground(p.warn)
                    .into(),
            );
        }
        match tab {
            Tab::Start | Tab::Details => {
                views.push(heading(p, "What’s happening with your PC?"));
                let intro = if env.settings.auto_fix_safe_issues {
                    "You have automatic safe fixes on. After a scan, eligible fixes may run and be rechecked."
                } else {
                    "Pick a symptom to run focused checks on this PC. No AI or account is required."
                };
                views.push(text(p, intro).into());
                if let Some(last) = self.guidance.recent.first().filter(|c| !c.symptom_resolved) {
                    views.push(button(
                        p,
                        &format!("Resume · {}", last.title()),
                        vc.message(Message::Diagnostics(Msg::Resume(last.session_id.clone()))),
                    ));
                }
                self.symptom_finder(env, vc, full, &mut views);
                if !env.settings.network_tests_enabled {
                    views.push(
                        text(
                            p,
                            "Live tests are off. Internet or Wi-Fi can offer a single connection test.",
                        )
                        .font_size(CAPTION)
                        .into(),
                    );
                }
            }
            Tab::Health => self.health_view(env, vc, &mut views),
            Tab::Explanation => self.explanation_view(p, vc, &mut views),
            Tab::Timeline => self.timeline_view(env, vc, &mut views),
            Tab::Cases => self.sessions_view(env, vc, &mut views),
            Tab::Checklist => self.checklist_view(env, vc, &mut views),
            Tab::Applications => self.application_view(env, vc, &mut views),
        }
        StackPanel::new()
            .children((header, StackPanel::new().spacing(14.0).children(views)))
            .into()
    }

    fn symptom_finder(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        full: Callback<()>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let guides = self.symptom_query.matches();
        let first = self.first_guide.clone();
        let has_matches = !guides.is_empty();
        let edit = vc.callback(|value: std::rc::Rc<str>| {
            Message::Diagnostics(Msg::FindSymptom(SymptomQuery::new(&value)))
        });
        views.push(Border::new()
            .on_preview_key_down(RoutedCallback::new(move |event: KeyEventInfo| {
                has_matches && event.modifiers == InputModifiers::NONE
                    && matches!(event.key, VirtualKey::DOWN | VirtualKey::ENTER)
                    && first.request_focus()
            }))
            .content(
                filter_field(p,"Find a symptom, such as blue screen or battery dies")
                    .automation_name("Find a symptom")
                    .automation_help_text("Search local guides. Down arrow moves to the first match. Activate a guide to run its checks.")
                    .text(self.symptom_query.text()).on_text_changed(edit)
            ).into());
        let searching = !self.symptom_query.is_empty();
        if searching {
            let label = match guides.as_slice() {
                [] => "No matching guides. Try a shorter phrase or clear the search.".into(),
                [one] => format!(
                    "1 matching guide · {}. Select the guide to run it.",
                    one.label
                ),
                _ => format!(
                    "{} matching guides. Select a guide to run it.",
                    guides.len()
                ),
            };
            views.push(
                text(p, label)
                    .font_size(CAPTION)
                    .automation_live_setting(AutomationLiveSetting::Polite)
                    .into(),
            );
        }
        let mut cells: Vec<View> = guides
            .into_iter()
            .enumerate()
            .map(|(i, g)| {
                let button = tile(
                    p,
                    icon(g.symptom),
                    g.label,
                    g.goal,
                    vc.message(Message::Diagnostics(Msg::CheckSymptom(g.symptom))),
                );
                if i == 0 {
                    button.element_ref(&self.first_guide)
                } else {
                    button
                }
                .into()
            })
            .collect();
        if !searching {
            cells.push(
                tile(
                    p,
                    FaIcon::Processes,
                    "Troubleshoot this app",
                    "Check an app that stopped responding or select a running process.",
                    link(vc, Tab::Applications),
                )
                .into(),
            );
            cells.push(
                tile(
                    p,
                    FaIcon::ListCheck,
                    "WindowsForum checklist",
                    "Choose checks for a helper or review a checklist you received.",
                    link(vc, Tab::Checklist),
                )
                .into(),
            );
            cells.push(
                tile(
                    p,
                    FaIcon::Stethoscope,
                    "Check everything",
                    "Run the full scan with your current permissions and connectivity preferences.",
                    full,
                )
                .into(),
            );
        }
        if !cells.is_empty() {
            let columns = if width(env) >= 840.0 {
                3
            } else if width(env) >= 510.0 {
                2
            } else {
                1
            };
            let count = cells.len();
            views.push(grid(cells, columns.min(count)));
        }
        if searching {
            views.push(button(
                p,
                "Clear symptom search",
                vc.message(Message::Diagnostics(Msg::FindSymptom(
                    SymptomQuery::default(),
                ))),
            ));
        }
    }

    /// A read-only view over the current case. A provider is consulted
    /// only after the user asks to review a separate question.
    fn explanation_view(
        &self,
        p: Palette,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        views.push(heading(p, "Built-in explanation"));
        views.push(text(p, "This explanation uses only the checks on this PC. Your conversation stays as it was.").into());
        if let Some(case) = self.active_case() {
            views.push(panel(
                p,
                vec![
                    text(p, case.local_explanation(true))
                        .foreground(p.text)
                        .is_text_selection_enabled(true)
                        .into(),
                ],
            ));
            views.push(pair(
                p,
                "Want a second opinion?",
                "Review a separate summary before asking AI. Reading this page sends nothing.",
            ));
            views.push(button(
                p,
                "Review AI question",
                vc.message(Message::Ai(crate::screens::ai::state::AiMsg::CaseHelp(
                    true,
                ))),
            ));
        } else {
            views.push(text(p, "Waiting for the current checks.").into());
        }
        views.push(button(p, "Back to PC health", link(vc, Tab::Health)));
    }

    fn application_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        views.push(heading(p, "Troubleshoot this app"));
        views.push(text(p,"Check a running app or review a crash or hang from recent scans. This review works offline.").into());
        if let Some(report) = self.guidance.app_report(self.recent_clip.as_deref()) {
            let mut rows = vec![
                pair(p, report.name, report.context),
                text(p, report.assessment).into(),
            ];
            rows.extend(report.events.into_iter().map(|line| text(p, line).into()));
            rows.push(section_label(p, "Marked slowdowns").into());
            if report.marks.is_empty() {
                rows.push(text(p, "No matching resource leads were recorded near a mark.").into());
            } else {
                rows.push(text(p,"Matched by file name only. This activity may come from another instance and does not establish a cause.").into());
                rows.extend(report.marks.into_iter().map(|line| text(p, line).into()));
            }
            rows.push(pair(p, "What to check next", report.next));
            if let Some(target) = RecordingLink::from_application(&self.guidance) {
                rows.push(button(
                    p,
                    "Record a slowdown",
                    vc.message(Message::Diagnostics(Msg::OpenRecorder(target))),
                ));
            }
            if env.settings.ai_enabled {
                rows.push(button(
                    p,
                    "Review app summary for AI",
                    vc.message(Message::Diagnostics(Msg::ExplainApplication)),
                ));
            }
            views.push(panel(p, rows));
        }
        views.push(button(
            p,
            "Choose a running app in Processes",
            navigate(vc, Page::Processes),
        ));
        views.push(section_label(p, "Recent application failures").into());
        if !self.busy() {
            views.push(button(
                p,
                "Collect Windows application events",
                vc.message(Message::Diagnostics(Msg::ApplicationLogs)),
            ));
        }
        let choices = self.guidance.recent_apps();
        if choices.is_empty() {
            views.push(text(p,"No identified applications in available failure events. Collect events or choose a process.").into());
        }
        for (choice, label) in choices {
            views.push(
                Button::new()
                    .tone(p, Tone::Secondary)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Left)
                    .automation_name(&label)
                    .content(text(p, &label))
                    .on_click(vc.message(Message::Diagnostics(Msg::Application(choice))))
                    .into(),
            );
        }
    }

    fn active_case(&self) -> Option<&Case> {
        self.guidance.current.as_deref().filter(|case| {
            Some(case.session_id.as_str()) == self.visible_session_id() && self.overview.is_some()
        })
    }

    fn brief_view(
        &self,
        p: Palette,
        brief: wfdiag_app::domain::health::HealthBrief<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        use wfdiag_app::domain::health::HealthAction;
        let mut rows = vec![
            section_label(p, "Your assessment").into(),
            title(p, &brief.title)
                .automation_heading_level(AutomationHeadingLevel::Level2)
                .into(),
            text(
                p,
                format!("{} · {}", brief.confidence.label(), brief.evidence),
            )
            .font_size(CAPTION)
            .foreground(p.accent)
            .into(),
            text(p, &brief.reason).into(),
        ];
        let other_warnings = !brief.other_critical.is_empty();
        for issue in brief.other_critical {
            rows.push(
                text(p, format!("Also critical · {issue}"))
                    .foreground(p.err)
                    .into(),
            );
        }
        rows.push(section_label(p, "Next step").into());
        let using_offer = matches!(&brief.next, HealthAction::FollowUp(_));
        let links_to_issues = matches!(&brief.next, HealthAction::ReviewIssues);
        match brief.next {
            HealthAction::Recommendation(step) => rows.extend(recommendation_rows(p, step, vc)),
            HealthAction::FollowUp(offer) => rows.extend(follow_up_rows(p, offer, vc)),
            HealthAction::Advice(advice) => rows.push(text(p, advice).into()),
            HealthAction::ReviewIssues => {
                rows.push(button(p, "Review issues", navigate(vc, Page::Issues)))
            }
        }
        rows.push(text(p, brief.coverage).font_size(CAPTION).into());
        if other_warnings && !links_to_issues {
            rows.push(button(
                p,
                "Review all critical findings",
                navigate(vc, Page::Issues),
            ));
        }
        views.push(panel(p, rows));
        if !using_offer && let Some(offer) = &self.guidance.suggestion {
            views.push(panel(p, follow_up_rows(p, offer, vc)));
        }
    }

    fn health_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let (Some(case), Some(overview)) = (self.active_case(), env.scan.overview) else {
            views.push(text(p,"Waiting for the current assessment. Open Results to inspect individual checks.").into());
            return;
        };
        views.push(heading(p, case.title()));
        if !case.checklist.is_empty() {
            views.push(text(p,"Only the approved checks ran. Automatic fixes were off for this session. To send results, open Review sharing and choose what to include.").into());
            views.push(button(
                p,
                "Review this checklist again",
                vc.message(Message::Diagnostics(Msg::Resume(case.session_id.clone()))),
            ));
        }
        let advanced = env.settings.advanced_diagnostics;
        let modes = [(false, "Simplified"), (true, "Advanced")]
            .into_iter()
            .map(|(v, label)| {
                segment_button(
                    p,
                    label,
                    advanced == v,
                    vc.message(Message::Diagnostics(Msg::Advanced(v))),
                )
            })
            .collect();
        views.push(
            StackPanel::new()
                .horizontal_alignment(HorizontalAlignment::Left)
                .children((
                    segmented(p, modes),
                    text(
                        p,
                        if advanced {
                            "Advanced view · inspect sources and detailed evidence."
                        } else {
                            "Simplified view · essential findings and next steps."
                        },
                    )
                    .font_size(CAPTION),
                ))
                .into(),
        );
        if advanced {
            views.push(
                Border::new()
                    .margin(Thickness::new(0.0, 16.0, 0.0, -16.0))
                    .content(overview_band(env, overview, vc))
                    .into(),
            );
        } else if let Some(brief) = self
            .guidance
            .health_brief(overview, wfdiag_native_issues::Timestamp::now())
        {
            self.brief_view(p, brief, vc, views);
        }
        if !advanced && !overview.collection_details.is_empty() {
            let mut lines: Vec<View> = overview
                .collection_details
                .iter()
                .map(|line| text(p, line).foreground(p.warn).into())
                .collect();
            if let Some(retry) = super::view::retry_incomplete(p, overview, vc) {
                lines.push(retry);
            }
            views.push(panel(p, lines));
        }
        if let Some(advice) = case.device_advice() {
            let mut content = vec![section_label(p, "Affected device").into()];
            let choices = case.devices();
            if !choices.is_empty() {
                let labels = std::iter::once("All listed devices".to_owned())
                    .chain(choices.iter().map(guidance::DeviceKey::label))
                    .collect::<Vec<_>>();
                let selected = case.device.as_ref().map_or(Some(0), |key| {
                    choices.iter().position(|d| d == key).map(|index| index + 1)
                });
                let id = case.session_id.clone();
                content.push(
                    ComboBox::new()
                        .items_source(labels)
                        .selected_index(selected)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .automation_name("Affected device")
                        .on_selection_changed(vc.callback(move |index: Option<usize>| {
                            let device = index
                                .and_then(|n| n.checked_sub(1))
                                .and_then(|n| choices.get(n).cloned());
                            Message::Diagnostics(Msg::ChooseDevice(id.clone(), device))
                        }))
                        .into(),
                );
            }
            content.push(text(p, advice).into());
            views.push(panel(p, content));
        }
        if let Some(step) = case.attempts.last() {
            let status = case.current_outcome(step);
            views.push(panel(
                p,
                vec![
                    pair(
                        p,
                        format!("{} · {}", step.label(), status.label()),
                        status.follow_up(),
                    ),
                    button(p, "Review recovery steps", link(vc, Tab::Cases)),
                ],
            ));
        }
        if advanced && let Some(advice) = case.recurrence_advice() {
            views.push(panel(p, vec![pair(p, "Before trying that again", advice)]));
        }
        if advanced && let Some(step) = &self.guidance.recommendation {
            let mut rows = vec![pair(
                p,
                format!("Suggested next step · {}", step.title),
                guidance::explain(&step.issue_id),
            )];
            rows.extend(recommendation_rows(p, step, vc));
            views.push(panel(p, rows));
        }
        if let Some(symptom) = case.symptom {
            let g = symptom.guide();
            let mut facts = vec![
                section_label(p, "What we checked").into(),
                text(p, g.goal).into(),
            ];
            for item in case
                .insights
                .details
                .iter()
                .filter(|o| o.symptom == symptom)
                .take(if advanced { usize::MAX } else { 2 })
            {
                facts.push(pair(p, &item.title, &item.detail));
            }
            if symptom == Symptom::Sleep
                && let Some(at) = case.insights.last_wake
            {
                facts.push(button(
                    p,
                    "Show wake on timeline",
                    vc.message(Message::Diagnostics(Msg::Incident(
                        guidance::IncidentAction::Around(at),
                    ))),
                ));
            }
            if advanced
                && self.guidance.recommendation.is_none()
                && self.guidance.suggestion.is_none()
                && case.device_advice().is_none()
                && !case.symptom_resolved
            {
                facts.push(pair(p, "What to try next", g.next));
            }
            views.push(panel(p, facts));
        }
        let mut buttons = vec![
            (
                button(p, "Explain simply", link(vc, Tab::Explanation)),
                140.0,
            ),
            (
                button(
                    p,
                    "Investigate",
                    vc.message(Message::Ai(crate::screens::ai::state::AiMsg::CaseHelp(
                        false,
                    ))),
                ),
                120.0,
            ),
            (
                button(p, "Recheck", vc.message(Message::Diagnostics(Msg::Recheck))),
                100.0,
            ),
            (button(p, "Session notes", link(vc, Tab::Cases)), 140.0),
            (
                button(
                    p,
                    "Record a slowdown",
                    vc.message(Message::Diagnostics(Msg::OpenRecorder(
                        RecordingLink::from_case(case, Recorder::Performance),
                    ))),
                ),
                174.0,
            ),
        ];
        buttons.push((
            button(
                p,
                "Review sharing",
                vc.message(Message::Shell(ShellMsg::Navigate(Some("share".into())))),
            ),
            160.0,
        ));
        views.push(flow_rows(
            buttons,
            width(env),
            8.0,
            HorizontalAlignment::Left,
        ));
        if let Some(latest) = case.rechecks.last() {
            views.push(
                section_label(
                    p,
                    format!("Last recheck · {} UTC", latest.at.format("%Y-%m-%d %H:%M")),
                )
                .into(),
            );
            if let Some(coverage) = &latest.coverage {
                views.push(text(p, coverage.summary()).into());
                for row in wfdiag_app::domain::follow_up::recheck_notices(
                    coverage,
                    &self.catalog,
                    env.is_admin,
                    wfdiag_app::domain::scan::retry_network_allowed(
                        self.scan_kind,
                        env.settings.network_tests_enabled,
                    ),
                ) {
                    let mut details = vec![pair(p, row.title, row.detail)];
                    if let Some(label) = row.retry {
                        details.push(button(
                            p,
                            &label,
                            vc.message(Message::Issues(
                                crate::screens::issues::state::IssuesMsg::RunMissingChecks(vec![
                                    row.id,
                                ]),
                            )),
                        ));
                    }
                    views.push(panel(p, details));
                }
                if latest.changes.is_empty() {
                    views.push(text(p, coverage.comparable_message()).into());
                }
            } else if latest.changes.is_empty() {
                views.push(text(p, "No changes were recorded in this earlier recheck.").into());
            }
            for change in latest
                .changes
                .iter()
                .take(if advanced { usize::MAX } else { 3 })
            {
                let label = match change.kind {
                    ChangeKind::New => "New finding",
                    ChangeKind::Resolved => "Verified clear",
                    ChangeKind::Updated => "Changed",
                };
                views.push(text(p, format!("{label} · {}", change.text)).into());
            }
            if let Some(checkpoint) = case.latest_checkpoint() {
                let answers = guidance::SymptomAnswer::ALL
                    .into_iter()
                    .map(|answer| {
                        let size = if answer == guidance::SymptomAnswer::NotTried {
                            166.0
                        } else {
                            116.0
                        };
                        (
                            button(
                                p,
                                answer.label(),
                                vc.message(Message::Diagnostics(Msg::RateRecheck(
                                    checkpoint.clone(),
                                    answer,
                                ))),
                            ),
                            size,
                        )
                    })
                    .collect();
                let answer = case.feedback.last().filter(|f| f.checkpoint == checkpoint);
                let detail = answer.map_or_else(
                    || "Try the original task again. This optional answer is separate from the checks and repair status.".into(),
                    |f| format!("You reported {} · {} UTC. Mark the session resolved separately.", f.answer.label(), f.at.format("%m-%d %H:%M")));
                views.push(panel(
                    p,
                    vec![
                        pair(p, "Did that help?", detail),
                        flow_rows(answers, width(env) - 40.0, 8.0, HorizontalAlignment::Left),
                    ],
                ));
            }
        }
        if let Some(label) = &self.guidance.comparison_label {
            views.push(section_label(p, "Scan comparison").into());
            views.push(text(p, label).into());
            for change in self
                .guidance
                .changes
                .iter()
                .take(if advanced { usize::MAX } else { 3 })
            {
                let label = match change.kind {
                    ChangeKind::New => "New finding",
                    ChangeKind::Resolved => "Verified clear",
                    ChangeKind::Updated => "Changed",
                };
                views.push(text(p, format!("{label} · {}", change.text)).into());
            }
        }
        if case.symptom == Some(Symptom::Internet) {
            views.push(button(
                p,
                "Record an internet dropout",
                vc.message(Message::Diagnostics(Msg::OpenRecorder(
                    RecordingLink::from_case(case, Recorder::Connection),
                ))),
            ));
        }
        if case.symptom == Some(Symptom::Crash) || !case.insights.applications.is_empty() {
            views.push(button(
                p,
                "Troubleshoot this app",
                link(vc, Tab::Applications),
            ));
        }
        if let Some(storage) = &self.guidance.storage {
            let mut rows = vec![pair(p, "Where did my free space go?", &storage.summary)];
            for growth in storage
                .growth
                .iter()
                .take(if advanced { usize::MAX } else { 3 })
            {
                rows.push(text(p, growth).into());
            }
            if storage.partial {
                rows.push(
                    text(
                        p,
                        "Only categories measured completely in both scans can be compared.",
                    )
                    .font_size(CAPTION)
                    .into(),
                );
            }
            rows.push(text(p,"Growth can include files you need. Review the measurements before deciding what to keep.").font_size(CAPTION).into());
            rows.push(button(
                p,
                "Review storage breakdown",
                vc.message(Message::Diagnostics(Msg::Inspect("disk_usage".into()))),
            ));
            views.push(panel(p, rows));
        }
        views.push(section_label(p, "PC health · select an area to check it again").into());
        let cells = self
            .guidance
            .health
            .iter()
            .map(|area| {
                let color = match area.worst {
                    IssueSeverity::Critical => p.err,
                    IssueSeverity::Warning => p.warn,
                    _ if area.checked == area.total && area.found == 0 => p.ok,
                    _ => p.secondary,
                };
                Button::new()
                    .tone(p, Tone::Secondary)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .padding(Thickness::xy(12.0, 10.0))
                    .automation_name(format!("Check {}", area.area.label()))
                    .on_click(
                        vc.message(Message::Issues(crate::screens::issues::state::IssuesMsg::RunMissingChecks(area.area.source_tasks()))),
                    )
                    .content(StackPanel::new().spacing(4.0).children((
                        title(p, area.area.label()),
                        text(p, area.message()).foreground(color),
                    )))
                    .tooltip("Recheck this area with the current permissions. Other results stay in this session.")
            })
            .collect();
        views.push(grid(
            cells,
            if width(env) >= 900.0 {
                4
            } else if width(env) >= 484.0 {
                2
            } else {
                1
            },
        ));
        if !self.guidance.conclusions.is_empty() {
            views.push(section_label(p, "What the evidence shows").into());
            let mut shown = 0;
            for (index, row) in self.guidance.conclusions.iter().enumerate() {
                if !row.visible(index, advanced) {
                    continue;
                }
                shown += 1;
                views.push(pair(
                    p,
                    format!("{} · {}", row.confidence.label(), row.title),
                    &row.reason,
                ));
                if advanced {
                    for &id in row.sources() {
                        if let Some(source) = self.catalog.iter().find(|task| task.id == id) {
                            if self.results.iter().any(|r| r.task_id == id) {
                                views.push(button(
                                    p,
                                    &format!("Inspect · {}", source.name),
                                    vc.message(Message::Diagnostics(Msg::Inspect(id.to_owned()))),
                                ));
                            } else {
                                views.push(
                                    text(p, format!("{} · no result in this scan", source.name))
                                        .font_size(CAPTION)
                                        .into(),
                                );
                            }
                        }
                    }
                }
            }
            let hidden = self.guidance.conclusions.len() - shown;
            if hidden > 0 {
                views.push(button(
                    p,
                    &format!("Show {hidden} more in Advanced"),
                    vc.message(Message::Diagnostics(Msg::Advanced(true))),
                ));
            }
        }
        if case.symptom.is_none() && !case.insights.details.is_empty() {
            views.push(section_label(p, "Evidence from this scan").into());
            for fact in case
                .insights
                .details
                .iter()
                .take(if advanced { usize::MAX } else { 3 })
            {
                views.push(pair(p, &fact.title, &fact.detail));
            }
        }
    }
    fn incident_controls(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        use guidance::IncidentAction as Action;
        let p = env.palette;
        let picker = &self.incidents;
        let msg = |a| Message::Diagnostics(Msg::Incident(a));
        let mut rows = vec![pair(
            p,
            "What happened around then?",
            "Pick a date and time to see the 15 minutes on either side. You can also jump to a recorded slowdown.",
        )];
        let day = CalendarDatePicker::new()
            .date(picker.calendar().map(DateTime::from_unix_secs))
            .placeholder_text("Choose date")
            .width(165.0)
            .automation_name("Incident date")
            .on_date_changed(vc.callback(move |value: Option<DateTime>| {
                msg(Action::Calendar(value.map(|d| d.unix_secs())))
            }));
        let field = |caption: &'static str,
                     count: usize,
                     selected: Option<usize>,
                     action: fn(Option<usize>) -> Action| {
            ComboBox::new()
                .width(98.0)
                .automation_name(caption)
                .placeholder_text(caption)
                .items_source((0..count).map(|i| format!("{i:02}")).collect::<Vec<_>>())
                .selected_index(selected)
                .on_selection_changed(vc.callback(move |idx| msg(action(idx))))
                .into()
        };
        let zone = segmented(
            p,
            vec![
                segment_button(
                    p,
                    "Local",
                    !picker.utc(),
                    vc.message(msg(Action::Utc(false))),
                ),
                segment_button(p, "UTC", picker.utc(), vc.message(msg(Action::Utc(true)))),
            ],
        );
        rows.push(flow_rows(
            vec![
                (day.into(), 165.0),
                (field("Hour", 24, picker.hour(), Action::Hour), 98.0),
                (field("Minute", 60, picker.minute(), Action::Minute), 98.0),
                (zone, 154.0),
                (
                    button(p, "Find events", vc.message(msg(Action::Search))),
                    126.0,
                ),
            ],
            width(env) - 40.0,
            8.0,
            HorizontalAlignment::Left,
        ));
        rows.push(flow_rows(
            vec![
                (
                    button(
                        p,
                        "Last 15 minutes",
                        vc.message(msg(Action::RecentQuarterHour)),
                    ),
                    148.0,
                ),
                (
                    button(p, "Last hour", vc.message(msg(Action::RecentHour))),
                    110.0,
                ),
                (button(p, "All events", vc.message(msg(Action::All))), 115.0),
            ],
            width(env) - 40.0,
            8.0,
            HorizontalAlignment::Left,
        ));
        if let Some(error) = picker.problem() {
            rows.push(text(p, error).foreground(p.warn).into());
        }
        panel(p, rows)
    }

    fn timeline_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        views.push(heading(p, "Reliability timeline"));
        views.push(self.incident_controls(env, vc));
        let report = self.incidents.project(
            &self.guidance.timeline,
            self.guidance.current.as_deref(),
            &self.guidance.recent,
            self.recent_clip.as_deref(),
            self.more_timeline,
        );
        if let Some(selected) = report.selected {
            views.push(pair(p, "Selected time", selected));
        }
        views.push(pair(p, report.summary, report.coverage));
        let (prompt, action) = match report.suggestion {
            guidance::IncidentNext::Guide(check) => (
                format!("Check · {}", check.guide().label),
                vc.message(Message::Diagnostics(Msg::CheckSymptom(check))),
            ),
            guidance::IncidentNext::CollectLogs => (
                "Check Windows error logs".into(),
                vc.message(Message::Issues(
                    crate::screens::issues::state::IssuesMsg::RunMissingChecks(vec![
                        "event_logs".into(),
                    ]),
                )),
            ),
            guidance::IncidentNext::Record => (
                "Record the next slowdown".into(),
                navigate(vc, Page::Monitor),
            ),
        };
        views.push(button(p, &prompt, action));
        for (items, approximate) in [(&report.events, false), (&report.uncertain, true)] {
            if approximate && !items.is_empty() {
                views.push(
                    section_label(p, "No exact time · date, interval or earlier evidence").into(),
                );
            }
            for item in items {
                let mut row = vec![
                    text(p, format!("{} · {}", item.time, item.source))
                        .foreground(p.accent)
                        .font_size(CAPTION)
                        .into(),
                    pair(p, &item.title, &item.detail),
                ];
                if let Some(task) = item.inspect {
                    row.push(button(
                        p,
                        "View source",
                        vc.message(Message::Diagnostics(Msg::Inspect(task.into()))),
                    ));
                }
                views.push(StackPanel::new().spacing(4.0).children(row).into());
            }
        }
        if report.more {
            views.push(button(
                p,
                if self.more_timeline {
                    "Show fewer events"
                } else {
                    "Show up to 120 events"
                },
                vc.message(Message::Diagnostics(Msg::MoreTimeline)),
            ));
        }
        if !self.guidance.trends.is_empty() {
            views.push(section_label(p, "Trends across sessions").into());
            views.push(panel(
                p,
                self.guidance
                    .trends
                    .iter()
                    .map(|trend| {
                        let color = if trend.attention { p.warn } else { p.text };
                        StackPanel::new()
                            .spacing(3.0)
                            .children((
                                title(p, trend.title).foreground(color),
                                text(p, &trend.detail),
                            ))
                            .into()
                    })
                    .collect(),
            ));
        }
    }

    pub(super) fn case_note(&self, id: &str) -> &str {
        if let Some((key, text)) = &self.note
            && key == id
        {
            return text;
        }
        self.guidance
            .current
            .as_ref()
            .filter(|c| c.session_id == id)
            .map_or("", |c| c.note.as_str())
    }

    fn sessions_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        views.push(heading(p, "Troubleshooting sessions"));
        if env.settings.retain_history {
            let mark =
                |id| Message::History(crate::screens::history::state::HistoryMsg::SetKnownGood(id));
            let mut items=vec![pair(p,"Known-good scan",self.guidance.known_good.as_ref().map_or_else(
                ||"Choose a time when this PC worked well. New comparisons will use the original readings while the scan is retained.".to_string(),
                |case| case.caption()))];
            if let Some(error) = &self.guidance.reference_error {
                items.push(text(p, error).foreground(p.warn).into());
            }
            if self.guidance.reference_pending {
                items.push(text(p, "Checking the reference…").into());
            } else {
                if let Some(case) = self.active_case().filter(|_| self.guidance.retained)
                    && self
                        .guidance
                        .known_good
                        .as_ref()
                        .is_none_or(|old| old.session_id != case.session_id)
                {
                    items.push(button(
                        p,
                        "Use original scan as known good",
                        vc.message(mark(Some(case.session_id.clone()))),
                    ));
                }
                if self.guidance.known_good.is_some() || self.guidance.reference_error.is_some() {
                    items.push(button(
                        p,
                        "Clear known-good reference",
                        vc.message(mark(None)),
                    ));
                }
                items.push(button(p, "Choose in History", navigate(vc, Page::History)));
            }
            views.push(panel(p, items));
        }
        if let Some(case) = self.active_case() {
            let id = case.session_id.clone();
            let state = if case.symptom_resolved {
                "Marked resolved"
            } else {
                "In progress"
            };
            let mut rows = vec![pair(
                p,
                format!("{} · {state}", case.title()),
                case.at.format("%Y-%m-%d %H:%M UTC"),
            )];
            let note = self.case_note(&id);
            let update_id = id.clone();
            let change = vc.callback(move |text: String| {
                Message::Diagnostics(Msg::WriteNote(update_id.clone(), text))
            });
            rows.push(
                filter_field(p, "Local session note")
                    .text(note)
                    .on_text_changed(move |s: std::rc::Rc<str>| change.call(s.to_string()))
                    .into(),
            );
            let actions = vec![
                (
                    button(
                        p,
                        "Save note",
                        vc.message(Message::Diagnostics(Msg::SaveNote(
                            id.clone(),
                            case.symptom_resolved,
                        ))),
                    ),
                    110.0,
                ),
                (
                    button(
                        p,
                        if case.symptom_resolved {
                            "Reopen symptom"
                        } else {
                            "Mark symptom resolved"
                        },
                        vc.message(Message::Diagnostics(Msg::SaveNote(
                            id,
                            !case.symptom_resolved,
                        ))),
                    ),
                    208.0,
                ),
                (
                    button(p, "Recheck", vc.message(Message::Diagnostics(Msg::Recheck))),
                    92.0,
                ),
            ];
            rows.push(flow_rows(
                actions,
                width(env) - 40.0,
                8.0,
                HorizontalAlignment::Left,
            ));
            let status = if let Some(message) = self.guidance.recovery.message() {
                message
            } else if self.private_scan {
                "This session is in memory only. You chose to keep this scan out of History."
            } else if !self.guidance.retained
                && env.settings.retain_history
                && env.settings.auto_save
            {
                "This session is in memory only. There is no saved copy in History."
            } else if !self.guidance.retained {
                "This session is in memory only. Turn on history and automatic saving for future scans."
            } else if self.guidance.saving {
                "Saving session with scan history…"
            } else if self.guidance.error.is_some() {
                "The latest changes could not be saved."
            } else if self.note.is_some() {
                "Unsaved note · choose Save note to keep it."
            } else {
                "Saved with encrypted scan history. Notes are excluded from shared summaries."
            };
            rows.push(text(p, status).font_size(CAPTION).into());
            if let Some(recording) = &case.recording {
                rows.push(pair(p, "Performance recording", &recording.summary));
            }
            views.push(panel(p, rows));
            if !case.feedback.is_empty() {
                views.push(section_label(p, "Symptom feedback").into());
                for item in case.feedback.iter().rev() {
                    views.push(pair(
                        p,
                        item.answer.label(),
                        format!(
                            "{} UTC · {}",
                            item.at.format("%Y-%m-%d %H:%M"),
                            item.checkpoint.label()
                        ),
                    ));
                }
            }
            views.push(section_label(p, "Attempts and recovery").into());
            if case.attempts.is_empty() {
                views.push(text(p,"No repair attempted in this session. Use the note to record any steps you took outside the app.").into());
            }
            for step in case.attempts.iter().rev() {
                views.push(pair(
                    p,
                    format!("{} · {}", step.label(), step.outcome.label()),
                    format!(
                        "{} UTC · {} {}",
                        step.at.format("%m-%d %H:%M"),
                        step.outcome.follow_up(),
                        guidance::recovery(&step.action_id)
                    ),
                ));
            }
        }
        views.push(section_label(p, "Previous scans").into());
        if self.guidance.recent.is_empty() {
            views.push(text(p,"No earlier sessions here. Use scan history to retain your notes and results when you close the app.").into());
        } else {
            views.push(text(p,"Resume runs fresh checks and carries forward notes and attempts. Original scan results stay in History.").into());
        }
        for old in &self.guidance.recent {
            let state = if old.symptom_resolved {
                "Resolved"
            } else {
                "Open"
            };
            let label = format!("{} · {} UTC", old.title(), old.at.format("%Y-%m-%d %H:%M"));
            let detail = format!("{state} · {} attempts   {}", old.attempts.len(), old.note);
            views.push(panel(
                p,
                vec![
                    pair(p, &label, detail),
                    button(
                        p,
                        &format!("Resume · {}", old.title()),
                        vc.message(Message::Diagnostics(Msg::Resume(old.session_id.clone()))),
                    ),
                ],
            ));
        }
    }
}
