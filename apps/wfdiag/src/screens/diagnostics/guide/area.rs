//! Native, read-only inspection. The user chooses separately whether to
//! start a diagnostic, review a catalog action or sample a live graph.
use super::{
    DiagnosticsScreen, Message, Msg, Page, ShellEnv, Tab, WfdiagShell, button, heading, link,
    navigate, panel, text, title, width,
};
use crate::screens::{issues::state::IssuesMsg, monitor::state::MonitorMsg};
use crate::widgets::{
    buttons::{Tone, Toned},
    cards,
    chrome::{flow_rows, section_label, segment_button, segmented},
    palette_colors::Palette,
    typography::{CAPTION, SECTION},
};
use wfdiag_app::domain::{dashboard::Topic, storage::Storage, telemetry::Metric};
use wfdiag_native_issues::{
    IssueSeverity, IssueStatus, Timestamp,
    guidance::{
        Area, Case,
        readings::{DeviceHealth, Volume, bytes_text},
    },
    issue_detector::MIN_FREE_PERCENT,
};
use windows_reactor::*;

/// A common position for each check, even if one or more were not granted.
/// Only a collected item offers navigation to a matching source.
fn status_matrix(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    case: &Case,
    area: Area,
) -> View {
    use wfdiag_native_issues::guidance::facts::State;
    let p = env.palette;
    let stages = case.stages(area);
    let mut rows = Vec::new();
    let groups: Vec<(&str, _)> = if area == Area::Security {
        vec![
            ("Windows Firewall profiles", &stages[..3]),
            ("Microsoft Defender", &stages[3..]),
        ]
    } else {
        vec![("Connection path", stages.as_slice())]
    };
    for (heading, group) in groups {
        rows.push(section_label(p, heading).into());
        let tiles = group
            .iter()
            .map(|stage| {
                let item = &stage.item;
                let (ink, mark) = match item.state {
                    State::Neutral => (p.series, ""),
                    State::Unavailable => (p.secondary, "?"),
                    State::Confirmed => (p.ok, "✓"),
                    State::Attention => (p.warn, "!"),
                };
                let time = stage.at.map_or_else(
                    || "No current reading".into(),
                    |at| format!("{} UTC", at.format("%H:%M:%S")),
                );
                let mut body = vec![
                    cards::caption(p, &item.label).into(),
                    title(p, format!("{mark}  {}", item.value).trim())
                        .font_size(14.)
                        .foreground(ink)
                        .into(),
                    cards::caption(p, &time).into(),
                ];
                if let Some(n) = item.percent() {
                    body.push(cards::bar(p, n, ink));
                }
                let content = StackPanel::new().spacing(4.).children(body);
                if stage.at.is_some() {
                    Button::new()
                        .tone(p, Tone::Secondary)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .horizontal_content_alignment(HorizontalAlignment::Stretch)
                        .vertical_alignment(VerticalAlignment::Stretch)
                        .automation_name(format!("Inspect {} · {}", item.label, item.value))
                        .automation_help_text(format!("{time} · Open this reading in Results"))
                        .padding(Thickness::xy(11., 9.))
                        .content(content)
                        .on_click(
                            vc.message(Message::Diagnostics(Msg::Inspect(stage.source.into()))),
                        )
                        .into()
                } else {
                    cards::box_view(p, content, true)
                }
            })
            .collect();
        let columns = if width(env) < 480. {
            1
        } else if group.len() == 4 && width(env) < 860. {
            2
        } else {
            group.len()
        };
        rows.push(cards::grid(tiles, columns));
    }
    let detail = if area == Area::Network {
        "Each stage has its own result. A gateway can ignore pings. Checking adapter settings sends no probes."
    } else {
        "These are individual Windows settings. Another security provider may manage protection. Inspect a reading to see its source."
    };
    rows.push(cards::caption(p, detail).into());
    StackPanel::new().spacing(9.).children(rows).into()
}

fn stamp(at: Option<Timestamp>) -> String {
    at.map_or_else(
        || "Time unavailable".to_owned(),
        |t| format!("{} UTC", t.format("%Y-%m-%d %H:%M:%S")),
    )
}

fn capacity_tone(p: Palette, v: &Volume, historical: bool) -> Color {
    if historical {
        p.muted
    } else if v.low() {
        p.err
    } else {
        p.series
    }
}

fn volume_choice(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    row: &wfdiag_app::domain::storage::Reading,
    selected: bool,
) -> View {
    let p = env.palette;
    let v = &row.volume;
    let used = 100. - v.free_percent().unwrap_or_default();
    let label = format!(
        "{}    {} free of {}",
        v.name,
        bytes_text(v.free),
        bytes_text(v.capacity)
    );
    let select = if selected {
        env.navigator.button(crate::app::navigation::Anchor::Volume)
    } else {
        Button::new()
    };
    let choice = select
        .tone(p, Tone::Secondary)
        .automation_name(format!("Select volume {}", v.name))
        .automation_help_text(format!(
            "{label} · {} · {}{}",
            v.free_label(),
            stamp(row.at),
            if selected { " · selected" } else { "" }
        ))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::xy(12., 9.))
        .background(if selected { p.selected } else { p.card_strong })
        .on_click(vc.message(Message::Monitor(MonitorMsg::SelectVolume(v.name.clone()))))
        .content(StackPanel::new().spacing(5.).children((
            title(p, label).font_size(13.),
            cards::bar(p, used, capacity_tone(p, v, row.historical)),
            cards::caption(
                p,
                format!(
                    "{used:.1}% used · {}",
                    v.file_system.as_deref().unwrap_or("Filesystem unknown")
                ),
            ),
        )));
    cards::selection(p, selected, choice)
}

fn selected_volume(
    env: &ShellEnv<'_>,
    vc: &mut ViewContext<WfdiagShell>,
    storage: &Storage<'_>,
) -> View {
    let p = env.palette;
    let Some(row) = storage.focused() else {
        return panel(p,vec![
            title(p,"Volume capacity unavailable").into(),
            text(p,"No usable capacity reading yet. Connect the drive or run the storage checks. Missing values are never counted as free space.").into(),
        ]);
    };
    let v = &row.volume;
    let used = 100. - v.free_percent().unwrap_or_default();
    let mut detail = vec![
        title(
            p,
            format!("{}  {}", v.name, v.label.as_deref().unwrap_or("Volume")),
        )
        .font_size(19.)
        .into(),
        text(
            p,
            format!(
                "{} used of {} · {used:.1}%",
                bytes_text(v.used()),
                bytes_text(v.capacity)
            ),
        )
        .into(),
        cards::caption(
            p,
            format!(
                "{} · {}",
                if row.historical {
                    "Historical"
                } else if storage.scan {
                    "Scan"
                } else {
                    "Volume sample"
                },
                stamp(row.at)
            ),
        )
        .into(),
    ];
    if v.low() && !row.historical {
        detail.push(
            text(
                p,
                format!(
                    "Low space · {} more free would reach {MIN_FREE_PERCENT}%.",
                    bytes_text(v.minimum_free() - v.free)
                ),
            )
            .foreground(p.err)
            .into(),
        );
    }
    if let Some(review) = &storage.review {
        let label = format!("Review · {}", review.action.label);
        detail.push(
            Button::new()
                .tone(p, Tone::Secondary)
                .automation_name(&label)
                .content(text(p, &label).foreground(p.accent))
                .on_click(vc.message(Message::Issues(IssuesMsg::RunRemediation(
                    wfdiag_native_remediation::broker::ActionRequest {
                        remediation_id: review.action.id.clone(),
                        issue_id: Some(review.issue_id.into()),
                    },
                ))))
                .into(),
        );
    }
    let exact = env
        .telemetry
        .exact_volume
        .unwrap_or(env.settings.display.exact_values);
    detail.push(button(
        p,
        if exact {
            "Hide exact values"
        } else {
            "Exact values"
        },
        vc.message(Message::Monitor(MonitorMsg::ToggleVolumeValues(!exact))),
    ));
    let parts = StackPanel::new()
        .vertical_alignment(VerticalAlignment::Center)
        .spacing(6.)
        .children(detail);
    let ring = cards::capacity_ring(
        p,
        used / 100.,
        Some(1. - f64::from(MIN_FREE_PERCENT) / 100.),
        capacity_tone(p, v, row.historical),
        &bytes_text(v.free),
        &v.free_label(),
    );
    let head: View = if env.text_scale > 1.25 {
        StackPanel::new()
            .spacing(9.)
            .children((
                title(
                    p,
                    format!("{} free · {}", bytes_text(v.free), v.free_label()),
                ),
                cards::bar(p, used, capacity_tone(p, v, row.historical)),
                parts,
            ))
            .into()
    } else if width(env) >= 495. {
        Grid::new()
            .columns([GridLength::Pixel(160.), GridLength::Star(1.)])
            .column_spacing(15.)
            .children((ring, parts.grid_column(1)))
            .into()
    } else {
        StackPanel::new().spacing(7.).children((ring, parts)).into()
    };
    let mut body = vec![head];
    if exact {
        let source = if storage.scan {
            "logical_disk"
        } else {
            "Windows volume statistics"
        };
        body.push(
            text(p, format!(
                "Free  {} B · {}\nUsed  {} B\nCapacity  {} B\nMinimum free  {} B · {MIN_FREE_PERCENT}%\nSource · {source}",
                v.free, v.free_percentage(), v.used(), v.capacity, v.minimum_free(),
            ))
            .is_text_selection_enabled(true)
            .into(),
        );
    }
    panel(p, body)
}

fn devices(env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>, case: Option<&Case>) -> View {
    let p = env.palette;
    let rows = case.map(|c| &c.insights.measurements);
    let mut body = vec![title(p, "Physical device health").into()];
    let Some(m) = rows.filter(|s| !s.devices.is_empty()) else {
        let message = if env.is_admin {
            "Health unverified · Run storage checks to collect device status."
        } else {
            "Health unverified · Disk Check needs administrator access. Capacity can still be measured."
        };
        body.push(text(p, message).into());
        return panel(p, body);
    };
    let expanded = env.telemetry.hardware_details;
    body.push(
        cards::caption(
            p,
            format!(
                "{} · {} · Mounts refer to this check only.",
                if m.device_history {
                    "Historical"
                } else {
                    "Disk Check"
                },
                stamp(m.device_time)
            ),
        )
        .into(),
    );
    for device in m.devices.iter().take(if expanded { 64 } else { 3 }) {
        let color = match device.health {
            DeviceHealth::PredictedFailure | DeviceHealth::Critical => p.err,
            DeviceHealth::Warning => p.warn,
            DeviceHealth::Healthy if !m.device_history => p.ok,
            _ => p.secondary,
        };
        let mount = if device.mounts.is_empty() {
            String::new()
        } else {
            format!(" · Mounted at {}", device.mounts.join(", "))
        };
        body.push(
            text(
                p,
                format!("{} · {}{mount}", device.name, device.health.label()),
            )
            .foreground(color)
            .font_weight(FontWeight::SEMI_BOLD)
            .into(),
        );
        if expanded {
            let mut fields = vec![device.detail.clone()];
            if let Some(n) = device.capacity {
                fields.push(format!("{} ({n} B)", bytes_text(n)));
            }
            fields.push(
                device
                    .temperature_c
                    .map_or_else(|| "Temperature unavailable".into(), |n| format!("{n} °C")),
            );
            fields.push(device.wear_percent.map_or_else(
                || "Wear unavailable".into(),
                |n| format!("Reported wear {n}%"),
            ));
            if device.mounts.is_empty() {
                fields.push("Volume mapping unverified".into());
            }
            body.push(
                cards::caption(p, fields.join(" · "))
                    .is_text_selection_enabled(true)
                    .into(),
            );
            if let Some(n) = device.wear_percent.and_then(|n| u8::try_from(n).ok()) {
                let ink = if m.device_history { p.muted } else { p.series };
                body.push(cards::bar(p, f64::from(n), ink));
            }
        }
    }
    body.push(button(
        p,
        if expanded {
            "Hide device details"
        } else {
            "Device details"
        },
        vc.message(Message::Monitor(MonitorMsg::ToggleHardware)),
    ));
    panel(p, body)
}

impl DiagnosticsScreen {
    fn section_checks(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        area: Area,
        views: &mut Vec<View>,
    ) {
        if self.scan_kind == Some(wfdiag_native_diagnostics::ScanKind::Checklist)
            || self.active_case().is_some_and(|c| !c.checklist.is_empty())
        {
            return;
        }
        let scope = wfdiag_app::domain::scan::Scope::section(
            &self.catalog,
            area,
            self.topic,
            env.is_admin,
            env.settings.network_tests_enabled,
            false,
        );
        if scope.rows.is_empty() {
            return;
        }
        let p = env.palette;
        let allowed = scope.permitted();
        let mut entries = Vec::new();
        for (task, blocked) in &scope.rows {
            let status = blocked.map_or_else(|| "Available".to_owned(), str::to_string);
            entries.push(
                cards::caption(p, format!("{} · {status}", task.name))
                    .foreground(if blocked.is_some() { p.warn } else { p.text })
                    .into(),
            );
        }
        let storage = if self.results.is_empty() {
            if self.next_scan_private || !env.settings.auto_save || !env.settings.retain_history {
                "This scan will stay in memory."
            } else {
                "This scan will be saved to encrypted History."
            }
        } else if self.private_scan {
            "This refresh stays in the private session."
        } else {
            "This refresh updates the current session."
        };
        entries.push(cards::caption(p, storage).into());
        if self.results.is_empty() && env.settings.auto_fix_safe_issues {
            entries.push(
                cards::caption(p, "Automatic safe fixes are enabled after a new scan.")
                    .foreground(p.warn)
                    .into(),
            );
        }
        if !allowed.is_empty() {
            let label = format!(
                "Run {} available {}",
                allowed.len(),
                if allowed.len() == 1 {
                    "check"
                } else {
                    "checks"
                }
            );
            entries.push(button(
                p,
                &label,
                vc.message(Message::Diagnostics(Msg::SectionChecks(
                    area, self.topic, allowed,
                ))),
            ));
        }
        let label = format!(
            "Checks for this section · {} of {} available",
            scope.available(),
            scope.rows.len()
        );
        views.push(
            Expander::new()
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .header(cards::title(p, &label).font_size(13.))
                .automation_name(label)
                .content(StackPanel::new().spacing(6.).children(entries))
                .into(),
        );
    }

    pub(super) fn area_view(
        &self,
        area: Area,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
    ) {
        let p = env.palette;
        let case = self.active_case();
        let mut actions = vec![];
        if let Some(current) = case {
            if current.checklist.is_empty() && self.topic == Topic::Overview {
                actions.push((
                    button(
                        p,
                        &format!("Recheck {}", area.label()),
                        vc.message(Message::Issues(IssuesMsg::RunMissingChecks(
                            area.source_tasks(),
                        ))),
                    ),
                    215.,
                ));
            } else if !current.checklist.is_empty() {
                actions.push((
                    button(
                        p,
                        "Review checklist again",
                        vc.message(Message::Diagnostics(Msg::Resume(
                            current.session_id.clone(),
                        ))),
                    ),
                    188.,
                ));
            }
        } else if self.results.is_empty() && self.topic == Topic::Overview {
            for &(symptom, label) in wfdiag_app::domain::dashboard::guides(area) {
                actions.push((
                    button(
                        p,
                        label,
                        vc.message(Message::Diagnostics(Msg::CheckSymptom(symptom))),
                    ),
                    214.,
                ));
            }
        }
        actions.push((
            button(p, "Performance graphs", navigate(vc, Page::Monitor)),
            173.,
        ));
        views.push(heading(p, area.label()));
        if area == Area::Storage {
            self.storage_view(env, vc, views, case, std::mem::take(&mut actions));
        }
        let topics = Topic::options(area);
        if !topics.is_empty() {
            let cols = if width(env) > 700. {
                5
            } else if width(env) > 480. {
                3
            } else {
                2
            };
            for line in topics.chunks(cols) {
                let choices = line
                    .iter()
                    .map(|&(topic, name)| {
                        segment_button(
                            p,
                            name,
                            topic == self.topic,
                            vc.message(Message::Diagnostics(Msg::Topic(topic))),
                        )
                    })
                    .collect();
                views.push(segmented(p, choices));
            }
        }
        if area != Area::Storage {
            views.push(flow_rows(
                actions,
                width(env),
                7.,
                HorizontalAlignment::Left,
            ));
            self.section_checks(env, vc, area, views);
        }
        if case.is_none() {
            let scope = if env.settings.auto_fix_safe_issues {
                "Automatic safe fixes are enabled after a new scan."
            } else {
                "Choose a check to collect scan evidence."
            };
            views.push(
                cards::caption(
                    p,
                    format!("{} · {scope}", wfdiag_app::domain::dashboard::purpose(area)),
                )
                .into(),
            );
        }
        if let Some(check) = case.and_then(|case| case.rechecks.last())
            && let Some(scope) = &check.coverage
        {
            let sources = area.source_tasks();
            if scope
                .collected
                .iter()
                .chain(scope.retryable())
                .chain(&scope.skipped)
                .any(|id| sources.contains(id))
            {
                views.push(
                    StackPanel::new()
                        .spacing(5.)
                        .children((
                            section_label(p, format!("Last recheck · {}", stamp(Some(check.at)))),
                            cards::caption(p, scope.summary()),
                            button(p, "View recheck results", link(vc, Tab::Health)),
                        ))
                        .into(),
                );
            }
        }
        if self.topic == Topic::Overview
            && matches!(area, Area::Network | Area::Security)
            && let Some(case) = case
        {
            views.push(status_matrix(env, vc, case, area));
        }
        if let Some(active) = case
            && area != Area::Performance
        {
            super::panels::instruments(env, vc, area, self.topic, active, views);
        }
        if area == Area::Stability && self.topic == Topic::Overview {
            let report = self.incidents.project(
                &self.guidance.timeline,
                case,
                &self.guidance.recent,
                self.recent_clip.as_deref(),
                false,
            );
            if let Some(plot) = report.plot {
                views.push(super::incident_plot(p, &plot, vc));
            }
            views.push(cards::caption(p, report.coverage).into());
            views.push(button(
                p,
                "Browse reliability timeline",
                link(vc, Tab::Timeline),
            ));
        } else if area != Area::Storage
            && let Some(preferred) = self.topic.metric(area)
        {
            if self.topic == Topic::Graphics {
                if let Some(view) = crate::widgets::accelerators::view(env, vc) {
                    views.push(view);
                } else {
                    views.push(cards::caption(p, "No individual adapter counters at this time. The system graph cannot be assigned to an inventory row.").into());
                }
            }
            views.push(cards::telemetry(env, vc, Some(preferred)));
        }
        if let Some(case) = case {
            if area == Area::Performance {
                super::panels::instruments(env, vc, area, self.topic, case, views);
            }
            self.explore_area(env, vc, area, case, views);
            self.area_evidence(area, env, vc, views, case);
        }
    }

    fn storage_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
        case: Option<&Case>,
        actions: Vec<(View, f64)>,
    ) {
        let p = env.palette;
        let t = env.telemetry;
        let data = Storage::project(
            case,
            env.findings,
            t.stats.as_ref(),
            t.selected_volume.as_deref(),
            t.scan_volumes,
            t.paused
                || t.error.is_some()
                || t.stats.as_ref().is_some_and(|sample| {
                    let now = Timestamp::now().secs;
                    sample.disks.iter().any(|disk| {
                        !wfdiag_app::domain::telemetry::current_capacity(disk.observed_at, now)
                    })
                }),
        );
        if data.risk {
            views.push(panel(p,vec![
                title(p,"Protect important files first").foreground(p.err).into(),
                text(p,"Windows reported a device warning or disk errors. Back up important files and inspect the physical device before maintenance. Freeing space cannot correct a hardware failure.").into(),
                button(p,"Review storage findings",navigate(vc,Page::Issues)),
            ]));
        }
        if data.switchable {
            let segments = [(true, "Scan values"), (false, "Live volumes")]
                .into_iter()
                .map(|(scan, label)| {
                    segment_button(
                        p,
                        label,
                        data.scan == scan,
                        vc.message(Message::Monitor(MonitorMsg::ScanVolumes(scan))),
                    )
                })
                .collect();
            views.push(segmented(p, segments));
        }
        let selected = selected_volume(env, vc, &data);
        let mut right = vec![title(p, format!("Volumes · {}", data.volumes.len())).into()];
        right.extend(
            data.volumes
                .iter()
                .enumerate()
                .map(|(i, row)| volume_choice(env, vc, row, data.selected == Some(i))),
        );
        if data.scan && case.is_some_and(|c| c.insights.measurements.incomplete) {
            right.push(
                cards::caption(
                    p,
                    "Incomplete inventory · open Results for all source rows.",
                )
                .into(),
            );
        }
        let right = panel(p, right);
        if width(env) >= 635. {
            views.push(
                Grid::new()
                    .columns([GridLength::Star(1.53), GridLength::Star(1.)])
                    .column_spacing(12.)
                    .children((selected, Border::new().grid_column(1).content(right)))
                    .into(),
            );
        } else {
            views.extend([selected, right]);
        }

        // The common non-elevated scan may know capacity without physical
        // health. Keep that distinction visible beside the selected volume.
        let show_health_first = data.risk
            || case.is_some_and(|c| {
                let measurements = &c.insights.measurements;
                measurements.device_history
                    || measurements.devices.is_empty()
                    || measurements
                        .devices
                        .iter()
                        .any(|d| d.health == DeviceHealth::Unknown)
            });
        if show_health_first {
            views.push(devices(env, vc, case));
        } else {
            views.push(
                Expander::new()
                    .header("Physical device health")
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .content(devices(env, vc, case))
                    .into(),
            );
        }
        if data.scan
            && let Some(current) = case
        {
            self.volume_change(env, views, current);
        }
        views.push(flow_rows(
            actions,
            width(env),
            7.,
            HorizontalAlignment::Left,
        ));
        self.section_checks(env, vc, Area::Storage, views);
        // Shown open: the live graph is part of the answer, not a drill-down.
        views.push(
            StackPanel::new()
                .spacing(8.)
                .children((
                    title(p, "Live disk activity")
                        .automation_heading_level(AutomationHeadingLevel::Level2),
                    cards::telemetry(env, vc, Some(Metric::DiskBusy)),
                ))
                .into(),
        );
        if let Some(locations) = data.locations {
            let sorted = locations.ordered();
            let mut body=vec![title(p,format!("Measured locations · {}",stamp(locations.measured_at()))).into(),
                cards::caption(p,"Sizes describe individual locations. They can overlap and do not predict how much space a cleanup will recover.").into()];
            if locations.historical() {
                body.push(
                    text(
                        p,
                        "Historical · the latest check could not refresh this breakdown.",
                    )
                    .foreground(p.warn)
                    .into(),
                );
            }
            if locations.partial() {
                body.push(text(p,"Partial coverage · incomplete or inaccessible locations are excluded from the ranking.").foreground(p.warn).into());
            }
            let changes = self
                .guidance
                .storage
                .as_ref()
                .map(|x| x.changes.as_slice())
                .unwrap_or_default();
            let comparing = !changes.is_empty() && t.compare_locations;
            if !changes.is_empty() {
                let modes = [(false, "Current size"), (true, "Change since reference")]
                    .into_iter()
                    .map(|(on, label)| {
                        segment_button(
                            p,
                            label,
                            on == comparing,
                            vc.message(Message::Monitor(MonitorMsg::CompareLocations(on))),
                        )
                    })
                    .collect();
                body.push(segmented(p, modes));
            }
            if comparing {
                let max = changes
                    .iter()
                    .map(|v| v.before.max(v.after))
                    .max()
                    .unwrap_or_default();
                if let Some(reference) = &self.guidance.storage {
                    body.push(cards::caption(p, &reference.summary).into());
                }
                for row in changes {
                    let mut lines = vec![title(p, row.label()).into()];
                    for (name, n, ink) in [
                        ("Earlier", row.before, p.secondary),
                        ("Now", row.after, p.series),
                    ] {
                        lines.push(
                            cards::caption(p, format!("{name} · {} ({n} B)", bytes_text(n)))
                                .is_text_selection_enabled(true)
                                .into(),
                        );
                        if let Some(pct) = wfdiag_native_issues::guidance::readings::percent(n, max)
                        {
                            lines.push(cards::bar(p, pct, ink));
                        }
                    }
                    body.push(StackPanel::new().spacing(5.).children(lines).into());
                }
            } else {
                for (key, n) in &sorted {
                    body.push(
                        text(p, format!("{} · {}   ({n} B)", key.label(), bytes_text(*n)))
                            .is_text_selection_enabled(true)
                            .into(),
                    );
                    if let Some(fill) = sorted.first().and_then(|(_, max)| {
                        wfdiag_native_issues::guidance::readings::percent(*n, *max)
                    }) {
                        body.push(cards::bar(
                            p,
                            fill,
                            if locations.historical() {
                                p.muted
                            } else {
                                p.series
                            },
                        ));
                    }
                }
                if let Some(comparison) = &self.guidance.storage {
                    body.push(text(p, &comparison.summary).into());
                    for growth in comparison.growth.iter().take(3) {
                        body.push(text(p, growth).into());
                    }
                }
            }
            body.push(button(
                p,
                "Inspect location details",
                vc.message(Message::Diagnostics(Msg::Inspect("disk_usage".into()))),
            ));
            views.push(panel(p, body));
        } else if data.scan {
            let other = case
                .and_then(|c| c.insights.storage.as_ref())
                .and_then(|measured| {
                    data.volumes
                        .iter()
                        .find(|row| measured.belongs_to(&row.volume))
                });
            if let Some(row) = other {
                let name = &row.volume.name;
                views.push(button(
                    p,
                    &format!("Show measured locations on {name}"),
                    vc.message(Message::Monitor(MonitorMsg::SelectVolume(name.clone()))),
                ));
            } else {
                views.push(cards::caption(p,"No matching breakdown. Storage locations are measured only for the Windows volume.").into());
            }
        }
    }

    fn area_evidence(
        &self,
        area: Area,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        views: &mut Vec<View>,
        case: &Case,
    ) {
        let p = env.palette;
        let mut facts = Vec::new();
        for id in area.display_sources() {
            if !self.topic.shows(area, &id) {
                continue;
            }
            // The measured-location panel above is bound to one volume.
            // A generic breakdown here would leak across volume switches.
            if area == Area::Storage && id == "disk_usage" {
                continue;
            }
            if let Some(fact) = case.insights.measurements.facts.get(&id) {
                let name = self
                    .catalog
                    .iter()
                    .find(|task| task.id == id)
                    .map_or(id.as_str(), |t| t.name.as_str());
                let click = vc.message(Message::Diagnostics(Msg::Inspect(id.clone())));
                let group = crate::widgets::evidence::facts(
                    p,
                    name,
                    fact,
                    if env.settings.advanced_diagnostics {
                        8
                    } else {
                        4
                    },
                    env.settings.display.compact,
                );
                let label = format!("Open {name} reading");
                let inspect = env
                    .navigator
                    .button(crate::app::navigation::Anchor::Task(id))
                    .tone(p, Tone::Secondary)
                    .automation_name(&label)
                    .content(text(p, &label).foreground(p.text))
                    .on_click(click);
                facts.push(
                    StackPanel::new()
                        .spacing(4.)
                        .children((group, inspect))
                        .into(),
                );
            }
        }
        if !facts.is_empty() {
            views.push(section_label(p, "Measured evidence").into());
            views.push(cards::grid(facts, if width(env) >= 760. { 2 } else { 1 }));
        }
        if !area.display_sources().iter().any(|id| {
            self.topic.shows(area, id) && case.insights.measurements.facts.contains_key(id)
        }) {
            views.push(panel(p,vec![
                title(p,"No scan readings in this section").into(),
                text(p,"Check the scope to see which sources are available and which need more access.").into(),
                button(p,"Review scan scope",link(vc,Tab::Scope)),
            ]));
        }
        let mut rows = vec![section_label(p, "Area check coverage").into()];
        if let Some(coverage) = self.guidance.health.iter().find(|s| s.area == area) {
            rows.push(title(p, coverage.message()).into());
        }
        for issue in env
            .findings
            .iter()
            .filter(|i| Area::for_issue(&i.id) == Some(area))
        {
            let (status, ink) = match issue.status {
                IssueStatus::Detected => (
                    "Detected",
                    if issue.severity == IssueSeverity::Critical {
                        p.err
                    } else {
                        p.warn
                    },
                ),
                IssueStatus::Ok => ("Clear", p.ok),
                _ => ("Unverified", p.secondary),
            };
            rows.push(
                text(p, format!("{status} · {}", issue.title))
                    .foreground(ink)
                    .font_size(SECTION)
                    .into(),
            );
            if issue.status != IssueStatus::Ok || env.settings.advanced_diagnostics {
                rows.push(text(p, &issue.description).font_size(CAPTION).into());
            }
        }
        let mut sources = vec![];
        for id in area.source_tasks() {
            if self.results.iter().any(|r| r.task_id == id) {
                let label = self
                    .catalog
                    .iter()
                    .find(|t| t.id == id)
                    .map_or_else(|| id.clone(), |t| t.name.clone());
                let caption = format!("Inspect · {label}");
                sources.push((
                    button(
                        p,
                        &caption,
                        vc.message(Message::Diagnostics(Msg::Inspect(id))),
                    ),
                    260.,
                ));
            }
        }
        if !sources.is_empty() {
            rows.push(flow_rows(
                sources,
                width(env) - 30.,
                8.,
                HorizontalAlignment::Left,
            ));
        }
        rows.push(cards::caption(p, format!("Session started · {}", stamp(Some(case.at)))).into());
        views.push(panel(p, rows));
    }
}
