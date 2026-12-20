//! First-use scope, return visits and links into the seven health areas.
use super::{
    Case, DiagnosticsScreen, IssueSeverity, Message, Msg, ShellEnv, Tab, WfdiagShell, button,
    flow_rows, grid, heading, link, panel, section_label, segment_button, segmented, text, title,
    width,
};
use crate::widgets::{
    buttons::{Tone, Toned},
    cards,
    icons::{self, FaIcon},
    palette_colors::Palette,
};
use wfdiag_app::domain::{
    dashboard::{self, Visual},
    scan::Scope,
};
use wfdiag_native_issues::guidance::{Area, Outcome, readings::bytes_text};
use windows_reactor::*;

fn area_icon(area: Area) -> FaIcon {
    match area {
        Area::Stability => FaIcon::Stethoscope,
        Area::Storage => FaIcon::HardDrive,
        Area::Performance => FaIcon::ChartLine,
        Area::Updates => FaIcon::Windows,
        Area::Network => FaIcon::Globe,
        Area::Security => FaIcon::ShieldHalved,
        Area::Hardware => FaIcon::Microchip,
    }
}

fn coverage(p: Palette, checked: usize, total: usize) -> View {
    let n = total.clamp(1, 64);
    let cells = (0..n)
        .map(|index| {
            Border::new()
                .grid_column(index as i32)
                .height(5.)
                .corner_radius(2.)
                .background(if index < checked { p.series } else { p.track })
                .into()
        })
        .collect::<Vec<View>>();
    Grid::new()
        .columns(vec![GridLength::Star(1.); n])
        .column_spacing(4.)
        .children(cells)
        .tooltip(format!("{checked} of {total} checks verified"))
}

impl DiagnosticsScreen {
    pub(super) fn scope_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let scope = Scope::preview(
            &self.catalog,
            self.full_scope,
            env.is_admin,
            env.settings.quick_scan_tasks.as_deref(),
            env.settings.network_tests_enabled,
        );
        views.push(heading(p, "Scan options"));
        self.next_scan_choice(env, vc, views);
        let modes = [(true, "Full scan"), (false, "Quick scan")]
            .into_iter()
            .map(|(flag, label)| {
                segment_button(
                    p,
                    label,
                    self.full_scope == flag,
                    vc.message(Message::Diagnostics(Msg::FullScope(flag))),
                )
            })
            .collect();
        views.push(
            StackPanel::new()
                .horizontal_alignment(HorizontalAlignment::Left)
                .children((segmented(p, modes),))
                .into(),
        );
        if scope.rows.is_empty() {
            views.push(text(p, "Waiting for the diagnostic catalog.").into());
            return;
        }
        let available = scope.available();
        let total = scope.rows.len();
        let mut head = vec![
            title(p, format!("{available} of {total} checks available")).into(),
            cards::bar(p, available as f64 * 100. / total as f64, p.series),
        ];
        for reason in scope
            .rows
            .iter()
            .filter_map(|(_, r)| *r)
            .collect::<std::collections::BTreeSet<_>>()
        {
            let count = scope
                .rows
                .iter()
                .filter(|(_, r)| *r == Some(reason))
                .count();
            head.push(
                cards::caption(p, format!("{count} skipped · {reason}"))
                    .foreground(p.warn)
                    .into(),
            );
        }
        if scope
            .rows
            .iter()
            .any(|(task, reason)| task.id == "network_path" && reason.is_none())
        {
            head.push(text(p,"Connectivity tests are enabled. This scope includes the configured network probes.").into());
        }
        head.push(super::landing::main_action(
            p,
            if self.full_scope {
                "Run full scan"
            } else {
                "Run quick scan"
            },
            vc.message(Message::Diagnostics(if self.full_scope {
                Msg::RequestFullScan
            } else {
                Msg::RequestQuickScan
            })),
        ));
        head.push(button(p, "Choose checks", link(vc, Tab::Checklist)));
        views.push(panel(p, head));
        let mut details = vec![];
        let category = scope
            .categories
            .iter()
            .copied()
            .find(|c| Some(*c) == self.scope_category.as_deref())
            .unwrap_or(scope.categories[0]);
        let chips = scope
            .categories
            .iter()
            .map(|&group| {
                let count = scope
                    .rows
                    .iter()
                    .filter(|(t, _)| t.category == group)
                    .count();
                let label = format!("{group} · {count}");
                Button::new()
                    .tone(p, Tone::Secondary)
                    .content(label.clone())
                    .automation_name(format!("Show {group} checks"))
                    .background(if group == category {
                        p.selected
                    } else {
                        p.card
                    })
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .on_click(vc.message(Message::Diagnostics(Msg::ScopeCategory(group.into()))))
                    .into()
            })
            .collect();
        details.push(grid(
            chips,
            if width(env) >= 850. {
                5
            } else if width(env) >= 520. {
                3
            } else {
                2
            },
        ));
        let mut rows = vec![title(p, category).into()];
        for (task, reason) in scope.rows.iter().filter(|(t, _)| t.category == category) {
            let state = reason.unwrap_or("Available");
            rows.push(
                title(p, format!("{} · {state}", task.name))
                    .foreground(if reason.is_some() { p.warn } else { p.text })
                    .into(),
            );
            rows.push(cards::caption(p, &task.description).into());
        }
        details.push(panel(p, rows));
        views.push(
            Expander::new()
                .header("View included and skipped checks")
                .automation_name("View included and skipped checks")
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .content(StackPanel::new().spacing(10.).children(details))
                .into(),
        );
    }

    pub(super) fn returning_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        last: &Case,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let mut rows = vec![
            section_label(p, "Last saved session").into(),
            title(p, last.caption()).into(),
        ];
        if let Some(step) = last.attempts.last() {
            let status = last
                .measured_outcome(last.attempts.len() - 1)
                .unwrap_or(Outcome::Unverified);
            rows.push(text(p, format!("{} · {}", step.label(), status.label())).into());
            rows.push(cards::caption(p, status.follow_up()).into());
        } else if let Some(v) = last.insights.measurements.volumes.first() {
            rows.push(
                text(
                    p,
                    format!(
                        "Last observed · {}  {} free of {}",
                        v.name,
                        bytes_text(v.free),
                        bytes_text(v.capacity)
                    ),
                )
                .into(),
            );
            rows.push(cards::bar(
                p,
                100. - v.free_percent().unwrap_or_default(),
                p.series,
            ));
        }
        if let Some(answer) = last.feedback.last() {
            rows.push(cards::caption(p, format!("You reported {}", answer.answer.label())).into());
        }
        let mut controls = vec![(button(p, "Open saved sessions", link(vc, Tab::Cases)), 187.)];
        if !last.symptom_resolved {
            controls.insert(
                0,
                (
                    button(
                        p,
                        &format!("Resume · {}", last.title()),
                        vc.message(Message::Diagnostics(Msg::Resume(last.session_id.clone()))),
                    ),
                    265.,
                ),
            );
        }
        rows.push(flow_rows(
            controls,
            width(env) - 30.,
            7.,
            HorizontalAlignment::Left,
        ));
        views.push(panel(p, rows));
    }

    pub(super) fn volume_change(&self, env: &ShellEnv<'_>, views: &mut Vec<View>, case: &Case) {
        let p = env.palette;
        if let Some(v) = case.insights.measurements.volumes.iter().find(|v| {
            env.telemetry
                .selected_volume
                .as_deref()
                .is_none_or(|s| v.name == s)
        }) && let Some((source, old, at)) = self.guidance.volume_reference(v)
            && let Some(change) = v.difference(old)
        {
            let rows = vec![
                title(p, format!("{} · {change}", v.name)).into(),
                cards::caption(
                    p,
                    format!(
                        "{source} · {} UTC · {} free",
                        at.format("%Y-%m-%d %H:%M:%S"),
                        bytes_text(old.free)
                    ),
                )
                .into(),
                cards::bar(p, old.free_percent().unwrap_or_default(), p.secondary),
                cards::caption(
                    p,
                    format!(
                        "Latest measurement · {} free · {}",
                        bytes_text(v.free),
                        v.free_label()
                    ),
                )
                .into(),
                cards::bar(
                    p,
                    v.free_percent().unwrap_or_default(),
                    if v.low() { p.err } else { p.series },
                ),
            ];

            views.push(panel(p, rows));
        }
    }

    pub(super) fn health_areas(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
        case: Option<&Case>,
    ) {
        use crate::app::navigation::Anchor;
        let p = env.palette;
        let t = env.telemetry;
        let cursor = &t.cursor;
        let h = &t.history;
        let mode = if env.example_samples() {
            if cursor.pinned() {
                "Pinned example"
            } else {
                "Example"
            }
        } else {
            dashboard::live_mode(
                cursor,
                h,
                wfdiag_native_issues::Timestamp::now().secs,
                t.paused,
                t.error.is_some(),
            )
        };
        views.push(section_label(p, "PC health · select an area to inspect").into());
        let mut cells = Vec::new();
        for area in dashboard::AREAS {
            let assessment =
                case.and_then(|_| self.guidance.health.iter().find(|v| v.area == area));
            let tone = match assessment.map(|a| a.worst) {
                Some(IssueSeverity::Critical) => p.err,
                Some(IssueSeverity::Warning) => p.warn,
                _ if assessment
                    .is_some_and(|a| a.total != 0 && a.checked == a.total && a.found == 0) =>
                {
                    p.ok
                }
                _ => p.secondary,
            };
            let item = dashboard::glance(area, case, cursor, h, mode);
            let mut rows = vec![
                Grid::new()
                    .columns([GridLength::Auto, GridLength::Star(1.)])
                    .column_spacing(9.)
                    .children((
                        icons::path(area_icon(area)),
                        title(p, area.label()).grid_column(1),
                    ))
                    .into(),
                title(p, &item.value).font_size(14.).into(),
                cards::caption(p, &item.detail).into(),
            ];
            match item.visual {
                Visual::Trace(metric) => rows.push(cards::trace(
                    p.resource(metric),
                    &cursor.trace(h, metric),
                    None,
                    None,
                    true,
                )),
                Visual::Proportion(value) => rows.push(cards::bar(p, value, p.series)),
                Visual::States(states) => {
                    rows.push(crate::widgets::evidence::state_strip(p, &states))
                }
                Visual::Text => {
                    if let Some(a) = assessment.filter(|a| a.total > 0) {
                        rows.push(coverage(p, a.checked, a.total));
                    }
                }
            }
            let status = assessment.map(|a| a.message()).unwrap_or_default();
            if assessment.is_some() {
                rows.push(cards::caption(p, &status).foreground(tone).into());
            }
            cells.push(
                env.navigator
                    .button(Anchor::Area(area))
                    .tone(p, Tone::SecondaryAccentIcon)
                    .background(p.card)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .vertical_alignment(VerticalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .padding(Thickness::xy(
                        14.,
                        if env.settings.display.compact {
                            9.
                        } else {
                            13.
                        },
                    ))
                    .automation_name(format!("Inspect {} area", area.label()))
                    .automation_help_text(format!("{} · {} · {status}", item.value, item.detail))
                    .on_click(link(vc, Tab::Area(area)))
                    .content(StackPanel::new().spacing(6.).children(rows))
                    .tooltip("Inspect readings without starting a scan."),
            );
        }
        let metric = env.settings.display.favorite;
        let favorite = dashboard::resource(metric, cursor, h, mode);
        let mut rows = vec![
            title(p, "Favorite graph").into(),
            title(p, &favorite.value).font_size(14.).into(),
            cards::caption(p, &favorite.detail).into(),
        ];
        if matches!(favorite.visual, Visual::Trace(_)) {
            rows.push(cards::trace(
                p.resource(metric),
                &cursor.trace(h, metric),
                None,
                None,
                true,
            ));
        }
        cells.push(
            env.navigator
                .button(Anchor::Favorite)
                .tone(p, Tone::Secondary)
                .padding(Thickness::xy(14., 12.))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .vertical_alignment(VerticalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .automation_name("Open favorite graph")
                .automation_help_text(format!("{} · {}", favorite.value, favorite.detail))
                .on_click(vc.message(Message::Monitor(
                    crate::screens::monitor::state::MonitorMsg::OpenFavorite,
                )))
                .content(StackPanel::new().spacing(6.).children(rows))
                .into(),
        );
        views.push(grid(
            cells,
            if width(env) >= 960. {
                4
            } else if width(env) >= 442. {
                2
            } else {
                1
            },
        ));
        if case.is_some() && !self.guidance.source_differences.is_empty() {
            views.push(section_label(p, "Changes in this session · inspect a source").into());
            let changes = self
                .guidance
                .source_differences
                .iter()
                .map(|change| crate::widgets::evidence::delta_view(p, change, vc))
                .collect::<Vec<_>>();
            views.push(grid(changes, if width(env) > 800. { 2 } else { 1 }));
        }
    }
}
