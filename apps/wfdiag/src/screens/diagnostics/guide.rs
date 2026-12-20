//! The plain-language side of Diagnostics. The engine supplies the evidence,
//! recommended checks and verdicts. These controls only select and render them.
#![deny(unsafe_code)]

mod area;
mod checklist;
mod health_home;
mod home;
mod landing;
mod panels;
use super::state::{DiagnosticsMsg as Msg, DiagnosticsScreen, GuideTab as Tab};
use super::view::overview_band;
use crate::app::{
    WfdiagShell, message::Message, screen::ShellEnv, shell_msg::ShellMsg, state::Page,
};
use crate::widgets::{
    buttons::{Tone, Toned},
    chrome::{filter_field, flow_rows, section_label, segment_button, segmented},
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

fn incident_plot(
    p: Palette,
    plot: &guidance::IncidentPlot,
    vc: &mut ViewContext<WfdiagShell>,
) -> View {
    let peak = plot
        .bars
        .iter()
        .map(|bar| bar.records)
        .max()
        .unwrap_or(1)
        .max(1);
    let bars = plot
        .bars
        .iter()
        .enumerate()
        .map(|(column, bar)| {
            let Some(at) = bar.anchor else {
                return Border::new()
                    .grid_column(column as i32)
                    .height(1.)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .background(p.track)
                    .into();
            };
            let label = format!("{} records · Inspect around {}", bar.records, bar.label);
            Button::new()
                .grid_column(column as i32)
                .tone(p, Tone::Ghost)
                .vertical_alignment(VerticalAlignment::Stretch)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .vertical_content_alignment(VerticalAlignment::Bottom)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .padding(Thickness::xy(2., 4.))
                .automation_name(&label)
                .on_click(vc.message(Message::Diagnostics(Msg::Incident(
                    guidance::IncidentAction::Around(at),
                ))))
                .content(
                    StackPanel::new().spacing(5.).children((
                        title(p, bar.records.to_string())
                            .font_size(CAPTION)
                            .text_alignment(TextAlignment::Center),
                        Border::new()
                            .height(56. * bar.records as f64 / peak as f64)
                            .background(p.series)
                            .corner_radius(2.),
                    )),
                )
                .tooltip(label)
        })
        .collect::<Vec<View>>();
    let hint = if plot.bars.len() == 1 {
        format!(
            "One recorded time · {}. Select to inspect 15 minutes on either side.",
            plot.start
        )
    } else {
        "Choose an interval to inspect 15 minutes before and after its latest entry. Counts include only timestamped records.".into()
    };
    let mut rows = vec![
        title(p, "Activity over time").into(),
        text(p, hint).font_size(CAPTION).into(),
        Grid::new()
            .columns(vec![GridLength::Star(1.); bars.len()])
            .column_spacing(3.)
            .children(bars)
            .into(),
    ];
    if plot.bars.len() > 1 {
        rows.push(
            Grid::new()
                .columns([GridLength::Star(1.), GridLength::Star(1.)])
                .column_spacing(12.)
                .children((
                    text(p, &plot.start).font_size(CAPTION),
                    text(p, &plot.end)
                        .grid_column(1)
                        .font_size(CAPTION)
                        .text_alignment(TextAlignment::Right),
                ))
                .into(),
        );
    }
    if let Some((sleep, wake)) = &plot.sleep {
        rows.push(
            Button::new()
                .tone(p, Tone::Secondary)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .padding(Thickness::xy(2., 7.))
                .automation_name(format!("{} · Inspect wake time", sleep.label))
                .on_click(vc.message(Message::Diagnostics(Msg::Incident(
                    guidance::IncidentAction::Around(*wake),
                ))))
                .content(
                    StackPanel::new().spacing(5.).children((
                        text(p, &sleep.label).font_size(CAPTION),
                        super::inspection::band(p, sleep.clone(), p.series),
                        text(
                            p,
                            "Inspect wake time · Power state outside this interval is unknown.",
                        )
                        .font_size(CAPTION),
                    )),
                )
                .into(),
        );
    }
    if plot.lanes.len() > 1 {
        rows.push(section_label(p, "Records by source · same time scale").into());
        for (label, lane) in &plot.lanes {
            let marks = lane
                .iter()
                .enumerate()
                .map(|(index, interval)| {
                    let Some(at) = interval.anchor else {
                        return Border::new()
                            .height(3.)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(index as i32)
                            .background(p.track)
                            .into();
                    };
                    let hint = format!(
                        "{label} · {} records · {}",
                        interval.records, interval.label
                    );
                    Button::new()
                        .tone(p, Tone::Secondary)
                        .grid_column(index as i32)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .padding(Thickness::xy(1., 4.))
                        .automation_name(&hint)
                        .content(
                            title(p, interval.records.to_string())
                                .font_size(CAPTION)
                                .foreground(p.accent),
                        )
                        .on_click(vc.message(Message::Diagnostics(Msg::Incident(
                            guidance::IncidentAction::Around(at),
                        ))))
                        .tooltip(hint)
                })
                .collect::<Vec<View>>();
            rows.push(
                StackPanel::new()
                    .spacing(3.)
                    .children((
                        text(p, label).font_size(CAPTION),
                        Grid::new()
                            .columns(vec![GridLength::Star(1.); marks.len()])
                            .column_spacing(3.)
                            .children(marks),
                    ))
                    .into(),
            );
        }
    }
    panel(p, rows)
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
    env.readout_width()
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
fn tile(
    p: Palette,
    icon: FaIcon,
    label: &str,
    detail: &str,
    scope: Option<String>,
    click: Callback<()>,
) -> Button {
    let mut copy = vec![pair(p, label, detail)];
    let mut help = detail.to_owned();
    if let Some(access) = scope {
        help.push(' ');
        help.push_str(&access);
        copy.push(
            text(p, access)
                .font_size(CAPTION)
                .foreground(p.accent)
                .into(),
        );
    }
    Button::new()
        .tone(p, Tone::SecondaryAccentIcon)
        .background(p.card)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .vertical_alignment(VerticalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::xy(14.0, 12.0))
        .automation_name(label)
        .automation_help_text(help)
        .on_click(click)
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0)])
                .column_spacing(12.0)
                .children((
                    icons::path(icon)
                        .vertical_alignment(VerticalAlignment::Top)
                        .margin(Thickness::new(0.0, 3.0, 0.0, 0.0)),
                    StackPanel::new().grid_column(1).spacing(6.).children(copy),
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
        // A fixture without an assessment keeps the raw results page (the
        // "All checks" view); with one, fixtures show the same home as a live scan.
        !self.busy()
            && (self.results.is_empty()
                || self.tab == Tab::Share
                || (self.tab != Tab::Details
                    && (!env.deterministic_visual || env.scan.overview.is_some())))
    }

    pub(super) fn results_header(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> View {
        let mut views = Vec::new();
        if env.deterministic_visual
            && let Some(overview) = env.scan.overview
        {
            views.push(overview_band(env, overview, vc));
        }
        if !env.deterministic_visual {
            views.push(self.result_links(env, vc, false));
        }
        StackPanel::new().spacing(8.).children(views).into()
    }

    pub(super) fn guide_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        quick: Callback<()>,
    ) -> View {
        let p = env.palette;
        let tab = match self.tab {
            Tab::Details | Tab::Explanation | Tab::Coverage | Tab::Health | Tab::Share
                if self.results.is_empty() =>
            {
                Tab::Start
            }
            t => t,
        };
        let mut views = Vec::new();
        // The problem page has its own way back to PC health.
        if tab != Tab::Start && !matches!(tab, Tab::Problem(_)) {
            views.push(self.section_header(env, tab, vc));
        }
        if tab != Tab::Start
            && let Some(panel) = health_home::run_panel(env, vc, false)
        {
            views.push(panel);
        }
        if matches!(tab, Tab::Area(_) | Tab::Problem(_) | Tab::Maintenance)
            && let Some(result) = self.recent_fix(env, vc, tab)
        {
            views.push(result);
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
        if tab != Tab::Start && tab != Tab::Scope && tab != Tab::Problems && self.private_scan {
            views.push(
                text(p, "This scan and its rechecks stay out of History.")
                    .foreground(p.accent)
                    .into(),
            );
        }
        match tab {
            Tab::Start => {
                // After a scan the plain results home replaces the summary
                // and its "Scan details" panel; before one, the landing stays.
                let results = !self.results.is_empty() && !self.busy();
                if !(results && self.health_home(env, vc, quick.clone(), &mut views)) {
                    if let Some(panel) = health_home::run_panel(env, vc, false) {
                        views.push(panel);
                    }
                    self.landing(env, vc, quick, &mut views);
                }
            }
            Tab::Problems => {
                views.push(heading(p, "What’s happening with your PC?"));
                views.push(
                    text(
                        p,
                        "Choose a problem to run focused checks. No account is needed.",
                    )
                    .into(),
                );
                self.next_scan_choice(env, vc, &mut views);
                self.symptom_finder(env, vc, &mut views);
                if !env.settings.network_tests_enabled {
                    views.push(text(p,"Live network tests are off. You can approve one connection test separately.").font_size(CAPTION).into());
                }
            }
            Tab::Areas => {
                self.health_areas(env, vc, &mut views, self.active_case());
                views.push(button(p, "Maintenance", link(vc, Tab::Maintenance)));
            }
            Tab::Check => self.check_view(env, vc, &mut views),
            Tab::Share => self.share_view(p, vc, &mut views),
            Tab::Maintenance => views.push(env.issues.maintenance_view(
                env,
                vc,
                self.guide_item.as_deref(),
            )),
            Tab::Coverage => self.coverage_view(env, vc, &mut views),
            Tab::Scope => self.scope_view(env, vc, &mut views),
            Tab::Area(area) => self.area_view(area, env, vc, &mut views),
            Tab::Health => self.health_view(env, vc, &mut views),
            Tab::Explanation => self.explanation_view(env, vc, &mut views),
            Tab::Timeline => self.timeline_view(env, vc, &mut views),
            Tab::Cases => self.sessions_view(env, vc, &mut views),
            Tab::Checklist => self.checklist_view(env, vc, &mut views),
            Tab::Applications => self.application_view(env, vc, &mut views),
            Tab::Problem(id) => self.problem_page(env, vc, id, &mut views),
            Tab::Details => unreachable!("the results pane owns this tab"),
        }
        StackPanel::new()
            .margin(Thickness::new(
                0.,
                if env.narrow { 12. } else { 22. },
                0.,
                14.,
            ))
            .spacing(12.)
            .children(views)
            .into()
    }

    fn symptom_finder(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let guides =
            wfdiag_app::domain::navigation::problems(&self.symptom_query, self.all_problems);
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
                    (!self.catalog.is_empty()).then(|| {
                        wfdiag_app::domain::scan::guide_access(
                            &self.catalog,
                            g.symptom,
                            env.is_admin,
                            env.settings.network_tests_enabled,
                        )
                    }),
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
        if !searching && self.all_problems {
            cells.push(
                tile(
                    p,
                    FaIcon::Processes,
                    "Troubleshoot this app",
                    "Check a running app or look up a recent failure.",
                    None,
                    link(vc, Tab::Applications),
                )
                .into(),
            );
        }
        if !cells.is_empty() {
            let columns = if !searching && !self.all_problems && width(env) >= 510. {
                2
            } else if width(env) >= 840.0 {
                3
            } else if width(env) >= 510.0 {
                2
            } else {
                1
            };
            let count = cells.len();
            views.push(grid(cells, columns.min(count)));
        }
        if !searching {
            views.push(flow_rows(
                vec![
                    (
                        button(
                            p,
                            if self.all_problems {
                                "Common problems"
                            } else {
                                "All problems"
                            },
                            vc.message(Message::Diagnostics(Msg::AllProblems(!self.all_problems))),
                        ),
                        181.,
                    ),
                    (button(p, "Use a checklist", link(vc, Tab::Checklist)), 150.),
                ],
                width(env),
                8.,
                HorizontalAlignment::Left,
            ));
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
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        use crate::screens::ai::state::AiMsg;
        let p = env.palette;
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
            let remembered = env.settings.ai_enabled
                && matches!(
                    env.settings.ai_sharing,
                    wfdiag_native_settings::AiSharing::Remembered { .. }
                );
            let hint = if remembered {
                "A matching saved provider will receive the summary and start a new conversation immediately. Other destinations ask first."
            } else if env.settings.ai_enabled {
                "Review the proposed question and its destination before sending anything."
            } else {
                "The assistant is off. Review the built-in answer or open setup without sending anything."
            };
            views.push(pair(p, "Want a second opinion?", hint));
            let mut choices = vec![
                (
                    button(
                        p,
                        if remembered {
                            "Ask AI about this scan"
                        } else {
                            "Review AI question"
                        },
                        vc.message(Message::Ai(AiMsg::CaseHelp(true))),
                    ),
                    188.,
                ),
                (
                    button(
                        p,
                        "Ask the assistant about this",
                        vc.message(Message::Ai(AiMsg::CaseHelp(false))),
                    ),
                    236.,
                ),
            ];
            if env.settings.ai_enabled {
                choices.push((
                    button(
                        p,
                        "Create report",
                        vc.message(Message::Ai(AiMsg::ExplainLatestScan)),
                    ),
                    154.,
                ));
            }
            views.push(flow_rows(
                choices,
                width(env),
                8.,
                HorizontalAlignment::Left,
            ));
        } else {
            views.push(text(p, "Waiting for the current checks.").into());
        }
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
                let remembered = matches!(
                    env.settings.ai_sharing,
                    wfdiag_native_settings::AiSharing::Remembered { .. }
                );
                if remembered {
                    rows.push(text(p,"A matching saved provider receives only the app counts and starts a new conversation.").into());
                }
                rows.push(button(
                    p,
                    if remembered {
                        "Ask AI about this app"
                    } else {
                        "Review app summary for AI"
                    },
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

    pub(crate) fn active_case(&self) -> Option<&Case> {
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
            views.push(heading(p, "PC health"));
            if self.results.is_empty() {
                views.push(text(p, "Explore live activity or choose an area to see which checks are available. Opening an area runs no checks.").into());
            } else {
                views.push(text(p, "Waiting for the current assessment. Open Results to inspect individual checks.").into());
            }
            self.health_areas(env, vc, views, None);
            if let Some(last) = self.guidance.recent.first() {
                self.returning_view(env, vc, last, views);
            }
            return;
        };
        views.push(heading(p, case.title()));
        if !case.checklist.is_empty() {
            views.push(text(p,"Only the approved checks ran. Automatic fixes were off for this session. To send results, choose Share report and review what to include.").into());
            views.push(button(
                p,
                "Review this checklist again",
                vc.message(Message::Diagnostics(Msg::Resume(case.session_id.clone()))),
            ));
        }
        let advanced = env.settings.advanced_diagnostics;
        views.push(
            Button::new()
                .tone(p, Tone::Ghost)
                .automation_name(if advanced {
                    "Hide technical details"
                } else {
                    "Show technical details"
                })
                .automation_help_text("Show sources and extended evidence for this assessment")
                .content(if advanced {
                    "Hide technical details"
                } else {
                    "Show technical details"
                })
                .on_click(vc.message(Message::Diagnostics(Msg::Advanced(!advanced))))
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
        self.health_areas(env, vc, views, Some(case));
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
        if let Some(index) = case.attempts.len().checked_sub(1)
            && let Some(result) = crate::widgets::receipt::result(
                p,
                case,
                index,
                env.narrow || env.settings.display.compact,
            )
        {
            views.push(result);
            views.push(button(p, "Review recovery steps", link(vc, Tab::Cases)));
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
        views.push(flow_rows(
            vec![
                (
                    button(p, "Explain simply", link(vc, Tab::Explanation)),
                    147.,
                ),
                (
                    button(p, "Recheck", vc.message(Message::Diagnostics(Msg::Recheck))),
                    110.,
                ),
            ],
            width(env),
            8.,
            HorizontalAlignment::Left,
        ));
        let extra = vec![
            (button(p, "All checks", link(vc, Tab::Details)), 114.),
            (button(p, "Timeline", link(vc, Tab::Timeline)), 112.),
            (button(p, "Session notes", link(vc, Tab::Cases)), 145.),
            (
                button(
                    p,
                    "Record a slowdown",
                    vc.message(Message::Diagnostics(Msg::OpenRecorder(
                        RecordingLink::from_case(case, Recorder::Performance),
                    ))),
                ),
                180.,
            ),
            (crate::dialogs::export::review::share_button(p, vc), 168.),
            (
                button(
                    p,
                    "Ask the assistant about this",
                    vc.message(Message::Ai(crate::screens::ai::state::AiMsg::CaseHelp(
                        false,
                    ))),
                ),
                236.,
            ),
        ];
        views.push(
            env.navigator
                .disclosure(
                    wfdiag_app::domain::navigation::Panel::Assessment,
                    "Checks and session tools",
                    vc,
                )
                .content(flow_rows(
                    extra,
                    width(env) - 44.,
                    8.,
                    HorizontalAlignment::Left,
                ))
                .into(),
        );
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
        if let Some(plot) = &report.plot {
            views.push(incident_plot(p, plot, vc));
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
                if let Some(at) = item.at {
                    row.push(button(
                        p,
                        "Inspect 15 minutes either side",
                        vc.message(Message::Diagnostics(Msg::Incident(
                            guidance::IncidentAction::Around(at),
                        ))),
                    ));
                }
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
                            .children({
                                let mut series: Vec<View> = vec![
                                    title(p, trend.title).foreground(color).into(),
                                    text(p, &trend.detail).into(),
                                ];
                                series.extend(
                                    trend
                                        .points
                                        .iter()
                                        .map(|d| crate::widgets::evidence::datum(p, d)),
                                );
                                series
                            })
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
            let mut items=vec![pair(p,"My normal",self.guidance.known_good.as_ref().map_or_else(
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
                        "Use as my normal",
                        vc.message(mark(Some(case.session_id.clone()))),
                    ));
                }
                if self.guidance.known_good.is_some() || self.guidance.reference_error.is_some() {
                    items.push(button(p, "Stop using as my normal", vc.message(mark(None))));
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
            for (index, step) in case.attempts.iter().enumerate().rev() {
                if let Some(measured) = crate::widgets::receipt::result(
                    p,
                    case,
                    index,
                    env.narrow || env.settings.display.compact,
                ) {
                    views.push(measured);
                    views.push(text(p, guidance::recovery(&step.action_id)).into());
                    continue;
                }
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
