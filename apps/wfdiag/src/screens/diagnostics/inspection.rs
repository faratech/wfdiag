//! An inspector over one local source. The engine owns all joins, sorting,
//! bounded pagination and numeric geometry. Selecting a row is read only.
#![deny(unsafe_code)]
use super::state::{DiagnosticsMsg as Msg, DiagnosticsScreen};
use crate::{
    app::{WfdiagShell, message::Message, screen::ShellEnv},
    widgets::{
        buttons::{Tone, Toned},
        cards::{self, caption, title},
        chrome::{filter_field, flow_rows, section_label},
        palette_colors::Palette,
        typography::PAGE_GUTTER,
    },
};
use wfdiag_native_issues::{
    Timestamp,
    guidance::{
        IncidentAction,
        facts::State,
        inspect::{Band, Browse, Change, Choice, Dataset, Line, Mark, Mode, Style},
    },
};
use windows_reactor::*;

fn action(vc: &mut ViewContext<WfdiagShell>, id: &str, c: Choice) -> Callback<()> {
    vc.message(Message::Diagnostics(Msg::Browse(id.into(), c)))
}
fn button(p: Palette, label: &str, click: Callback<()>) -> View {
    Button::new()
        .tone(p, Tone::Secondary)
        .automation_name(label)
        .on_click(click)
        .content(caption(p, label).foreground(p.text))
        .into()
}
fn time(at: Timestamp) -> String {
    format!("{} UTC", at.format("%Y-%m-%d %H:%M:%S"))
}
fn color(p: Palette, state: State) -> Color {
    match state {
        State::Attention => p.warn,
        State::Confirmed => p.ok,
        State::Neutral => p.series,
        State::Unavailable => p.muted,
    }
}

pub(super) fn band(p: Palette, b: Band, ink: Color) -> View {
    let marker = if b.span == 0. {
        GridLength::Pixel(3.)
    } else {
        GridLength::Star(b.span)
    };
    let g = Grid::new()
        .columns([
            GridLength::Star(b.start),
            marker,
            GridLength::Star((1. - b.start - b.span).max(0.)),
        ])
        .children((Border::new()
            .grid_column(1)
            .background(ink)
            .height(10.)
            .corner_radius(2.),));
    Border::new()
        .corner_radius(2.)
        .background(p.track)
        .content(g)
        .tooltip(b.label)
}

fn item_card(
    p: Palette,
    data: &Dataset,
    line: &Line<'_>,
    select: Callback<()>,
    hide_group: bool,
) -> View {
    let item = line.item;
    let mut parts = Vec::new();
    let ink = color(p, item.state);
    let mut heading = String::new();
    if let Some(change) = line
        .change
        .filter(|c| !matches!(c, Change::Same | Change::Unmatched))
    {
        heading.push_str(change.label());
        heading.push_str(" · ");
    }
    heading.push_str(&item.label);
    parts.push(title(p, &heading).font_size(13.).into());
    let descriptor = match (item.at, hide_group) {
        (Some(at), _) => time(at),
        (None, false) => item.group.clone(),
        (None, true) => String::new(),
    };
    if !descriptor.is_empty() {
        parts.push(caption(p, &descriptor).into());
    }
    parts.push(
        title(p, &item.value)
            .font_size(14.)
            .foreground(if item.state == State::Neutral {
                p.text
            } else {
                ink
            })
            .into(),
    );
    if let Some(percentage) = item.percent(data.peak) {
        parts.push(cards::bar(p, percentage, ink));
    } else if let Some(interval) = data.band(item) {
        parts.push(band(p, interval, ink));
    } else if item.state != State::Neutral {
        parts.push(crate::widgets::evidence::state_strip(p, &[item.state]));
    }
    let body = Button::new()
        .tone(p, Tone::Secondary)
        .automation_name(format!(
            "Inspect record {} · {heading} · {}",
            item.ordinal + 1,
            item.value
        ))
        .automation_help_text(format!(
            "{} · {descriptor}",
            if line.selected {
                "Selected"
            } else {
                "Select for exact values"
            }
        ))
        .background(if line.selected { p.selected } else { p.card })
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .vertical_alignment(VerticalAlignment::Stretch)
        .padding(Thickness::xy(11., 9.))
        .on_click(select)
        .content(StackPanel::new().spacing(4.).children(parts));
    cards::selection(p, line.selected, body)
}

fn compare_controls(
    p: Palette,
    vc: &mut ViewContext<WfdiagShell>,
    state: &Browse,
    diff: &wfdiag_native_issues::guidance::inspect::ChangeSet,
    width: f64,
) -> View {
    let changes = [
        (Mode::All, "All", None),
        (Mode::Differences, "Changes", Some(diff.count())),
        (Mode::Added, "Added", Some(diff.added)),
        (Mode::Changed, "Changed", Some(diff.changed)),
        (Mode::Removed, "Removed", Some(diff.removed)),
    ];
    let buttons = changes
        .into_iter()
        .filter(|(mode, _, _)| {
            diff.removals_verified || !matches!(mode, Mode::Added | Mode::Removed)
        })
        .map(|(mode, name, n)| {
            let text = n.map_or_else(|| name.to_owned(), |count| format!("{name} · {count}"));
            let active = mode == state.mode;
            let b = Button::new()
                .tone(p, Tone::Secondary)
                .content(text.as_str())
                .automation_name(&text)
                .automation_help_text(if active {
                    "Selected"
                } else {
                    "Filter observed changes"
                })
                .on_click(action(vc, &state.task, Choice::SetMode(mode)));
            (
                cards::selection(p, active, b),
                if n.is_some() { 130. } else { 76. },
            )
        })
        .collect();
    flow_rows(buttons, width, 5., HorizontalAlignment::Left)
}

fn local_detail(
    p: Palette,
    vc: &mut ViewContext<WfdiagShell>,
    id: &str,
    line: &Line<'_>,
    reveal: bool,
    reference: Option<Timestamp>,
    now: Timestamp,
) -> View {
    let item = line.item;
    let removed = line.change == Some(Change::Removed);
    let mut rows = vec![
        section_label(
            p,
            if removed {
                "Earlier record"
            } else {
                "Selected record"
            },
        )
        .into(),
        title(p, &item.label).is_text_selection_enabled(true).into(),
        caption(p, &item.group)
            .is_text_selection_enabled(true)
            .into(),
    ];
    if let Some(old) = line.prior
        && let Some(at) = reference
    {
        rows.push(
            caption(p, format!("Earlier · {} · {}", time(at), old.value))
                .is_text_selection_enabled(true)
                .into(),
        );
    }
    let label = if removed { "Earlier" } else { "Reading" };
    let captured = if removed {
        reference.unwrap_or(now)
    } else {
        now
    };
    rows.push(
        caption(p, format!("{label} · {} · {}", time(captured), item.value))
            .foreground(p.text)
            .is_text_selection_enabled(true)
            .into(),
    );
    if let Some(change) = line.change {
        rows.push(
            caption(
                p,
                match change {
                    Change::Unmatched => "No comparable earlier record.",
                    Change::Same => "Comparable reading unchanged.",
                    Change::Changed => "The comparable reading changed.",
                    Change::Added => "First seen in the later inventory.",
                    Change::Removed => "Absent from the later complete inventory.",
                },
            )
            .into(),
        );
    }
    if let Some(event) = item.at {
        rows.push(
            caption(p, format!("Event · {}", time(event)))
                .is_text_selection_enabled(true)
                .into(),
        );
        rows.push(button(
            p,
            "Inspect ±15 minutes",
            vc.message(Message::Diagnostics(Msg::Incident(IncidentAction::Around(
                event,
            )))),
        ));
    }
    for f in &item.fields {
        if let Some(value) = f.visible(reveal) {
            rows.push(
                caption(p, format!("{} · {value}", f.label))
                    .is_text_selection_enabled(true)
                    .into(),
            );
        }
    }
    if item.has_private() {
        if reveal && let Some(old) = line.prior {
            for f in old.fields.iter().filter(|f| f.local) {
                if let Some(value) = f.visible(true) {
                    rows.push(
                        caption(p, format!("Earlier {} · {value}", f.label))
                            .is_text_selection_enabled(true)
                            .into(),
                    );
                }
            }
        }
        rows.push(button(
            p,
            if reveal {
                "Hide local details"
            } else {
                "Reveal local details"
            },
            action(vc, id, Choice::Reveal(line.key.clone(), !reveal)),
        ));
    }
    StackPanel::new().spacing(6.).children(rows).into()
}

fn filters(
    p: Palette,
    vc: &mut ViewContext<WfdiagShell>,
    state: &Browse,
    data: &Dataset,
    rows: &mut Vec<View>,
) {
    let id = state.task.clone();
    if data.items.len() > 6
        || !state.needle.is_empty()
        || matches!(
            id.as_str(),
            "environment" | "installed_programs" | "store_apps" | "drivers_list" | "hosts_file"
        )
    {
        let callback = vc.callback(move |s: std::rc::Rc<str>| {
            Message::Diagnostics(Msg::Browse(id.clone(), Choice::Find(s.to_string())))
        });
        rows.push(
            filter_field(p, "Find in this reading…")
                .automation_name("Find in this reading")
                .text(&state.needle)
                .on_text_changed(callback)
                .into(),
        );
    }
    if data.groups.len() > 1 {
        let names = data
            .groups
            .iter()
            .map(|(s, _)| s.clone())
            .collect::<Vec<_>>();
        let options = std::iter::once(format!("All groups · {}", data.items.len()))
            .chain(
                data.groups
                    .iter()
                    .map(|(group, count)| format!("{group} · {count}")),
            )
            .collect::<Vec<_>>();
        let index = state
            .group
            .as_ref()
            .and_then(|g| names.iter().position(|i| i == g))
            .map_or(0, |i| i + 1);
        let id = state.task.clone();
        rows.push(
            ComboBox::new()
                .items_source(options)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .automation_name("Filter group")
                .selected_index(Some(index))
                .on_selection_changed(vc.callback(move |selected: Option<usize>| {
                    let item = selected
                        .and_then(|n| n.checked_sub(1))
                        .and_then(|n| names.get(n))
                        .cloned();
                    Message::Diagnostics(Msg::Browse(id.clone(), Choice::Group(item)))
                }))
                .into(),
        );
    }
}

impl DiagnosticsScreen {
    pub(super) fn raw_controls(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        id: &str,
        page: &wfdiag_native_projection::task_output::SourcePage<'_>,
    ) -> View {
        let p = env.palette;
        let mut links = Vec::new();
        for (label, index) in [
            ("First", 0),
            ("Previous", page.index.saturating_sub(1)),
            ("Next", page.index + 1),
            ("Last", page.count - 1),
        ] {
            if index < page.count && index != page.index {
                links.push((
                    button(
                        p,
                        label,
                        vc.message(Message::Diagnostics(Msg::RawPage(id.into(), index))),
                    ),
                    94.,
                ));
            }
        }
        StackPanel::new()
            .spacing(7.)
            .margin(Thickness::xy(PAGE_GUTTER, 6.))
            .children((
                caption(
                    p,
                    format!(
                        "Original output · Page {} of {} · Bytes {}–{}",
                        page.index + 1,
                        page.count,
                        page.start + 1,
                        page.end
                    ),
                ),
                flow_rows(
                    links,
                    (env.readout_width() - if env.compact { 60. } else { 340. }).max(128.),
                    6.,
                    HorizontalAlignment::Left,
                ),
            ))
            .into()
    }

    pub(super) fn inspect_view(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        id: &str,
    ) -> Option<View> {
        let p = env.palette;
        let current = self.active_case()?;
        let fact = current.insights.measurements.facts.get(id)?;
        let data = &fact.dataset;
        let fallback = Browse::new(id);
        let state = if self.inspection.task == id {
            &self.inspection
        } else {
            &fallback
        };
        let reference = self.guidance.inspection_reference(id);
        let page = state.page(data, reference.as_ref().map(|r| r.data))?;
        let width = if env.compact {
            env.readout_width() - 64.
        } else {
            env.readout_width() - super::view::TASK_PANE_WIDTH - 64.
        };
        let origin = if fact.historical {
            "Earlier measurement"
        } else {
            "Scan"
        };
        let mut rows = vec![
            title(p, format!("Measurements · {}", page.spec.title)).into(),
            caption(
                p,
                format!(
                    "{origin} · {} · {} ms · {} B",
                    time(fact.at),
                    fact.duration_ms,
                    fact.output_bytes
                ),
            )
            .into(),
            button(
                p,
                &format!("Open {}", page.spec.area.label()),
                vc.message(Message::Diagnostics(Msg::SourceArea(id.into()))),
            ),
        ];
        if !data.complete() {
            rows.push(
                caption(
                    p,
                    if data.clipped {
                        "Limited view · additional records may be present in the raw result."
                    } else {
                        "Coverage or identity incomplete · missing items cannot establish removals."
                    },
                )
                .foreground(p.warn)
                .into(),
            );
        }
        if let (Some(prior), Some(diff)) = (&reference, &page.changes) {
            rows.push(
                caption(
                    p,
                    format!(
                        "{} · {} · {} changes · {} unmatched",
                        prior.label,
                        time(prior.at),
                        diff.count(),
                        diff.unmatched
                    ),
                )
                .into(),
            );
            rows.push(compare_controls(p, vc, state, diff, width));
        } else if page.spec.change {
            rows.push(caption(p, "No matching reference for this source and access scope.").into());
        }
        if !fact.maps.is_empty() || !fact.updates.is_empty() {
            rows.push(crate::widgets::evidence::specialized(p, fact));
        }
        if let Some(assignment) = &state.assignment {
            rows.push(button(
                p,
                &format!("{assignment} · Show all assignments"),
                action(vc, id, Choice::Reset),
            ));
        }
        filters(p, vc, state, data, &mut rows);
        if data.items.iter().any(|i| matches!(i.mark, Mark::Rank(_))) {
            rows.push(
                caption(
                    p,
                    "Bar length is relative to the largest measured value in this source.",
                )
                .into(),
            );
        }
        if let Some(first) = page
            .lines
            .first()
            .filter(|l| l.item.at.is_some() || matches!(l.item.mark, Mark::Interval { .. }))
            && let Some(b) = data.band(first.item)
        {
            rows.push(caption(p, b.label).into());
        }
        if page.selection_missing {
            rows.push(caption(p,"The selected record is no longer available. Select a current record to inspect it.").foreground(p.warn).into());
        }
        if page.count > 0 {
            let shown = page.lines.len();
            let cells = page
                .lines
                .iter()
                .map(|line| {
                    item_card(
                        p,
                        data,
                        line,
                        action(vc, id, Choice::Select(line.key.clone())),
                        data.groups.len() == 1,
                    )
                })
                .collect();
            let tiles = matches!(
                page.spec.style,
                Style::Profile
                    | Style::Protection
                    | Style::Hardware
                    | Style::Power
                    | Style::Health
                    | Style::Identity
                    | Style::Network
                    | Style::Capacity
            );
            let cols = if tiles && width >= 480. && shown > 1 {
                2
            } else {
                1
            };
            rows.push(cards::grid(cells, cols));
            let mut turns = vec![];
            for (at, label) in [
                (page.previous, "Previous records"),
                (page.next, "Next records"),
            ] {
                if let Some(at) = at {
                    turns.push((button(p, label, action(vc, id, Choice::Offset(at))), 158.));
                }
            }
            if !turns.is_empty() {
                rows.push(
                    caption(
                        p,
                        format!(
                            "{}–{} of {} records",
                            page.offset + 1,
                            page.offset + shown,
                            page.count
                        ),
                    )
                    .into(),
                );
                rows.push(flow_rows(turns, width, 6., HorizontalAlignment::Left));
            }
            if let Some(line) = page.lines.iter().find(|i| i.selected) {
                if let Some(assignment) = line.item.assignment() {
                    if let Some(links) = current.insights.measurements.facts.get("system_devices")
                        && let Some(subject) = fact.assignments(links, line.item)
                    {
                        rows.push(button(
                            p,
                            &format!("Show devices assigned to {subject}"),
                            vc.message(Message::Diagnostics(Msg::OpenReading(
                                "system_devices".into(),
                                Choice::Assignment(subject),
                            ))),
                        ));
                    } else {
                        rows.push(
                            caption(
                                p,
                                format!(
                                    "{assignment} · No matching device assignment in this scan."
                                ),
                            )
                            .into(),
                        );
                    }
                }
                let links = current.insights.measurements.related(id, line.item);
                if !links.is_empty() {
                    rows.push(section_label(p, "Same scan · related readings").into());
                    for link in links {
                        rows.push(button(
                            p,
                            &link.label,
                            vc.message(Message::Diagnostics(Msg::OpenReading(
                                link.task.into(),
                                Choice::Select(link.selection),
                            ))),
                        ));
                    }
                }
                rows.push(local_detail(
                    p,
                    vc,
                    id,
                    line,
                    page.reveal,
                    reference.map(|r| r.at),
                    fact.at,
                ));
            }
        } else {
            let reason = if data.items.is_empty() {
                "No records returned by this source."
            } else {
                "No matching records in this view."
            };
            rows.push(caption(p, reason).into());
            if !data.items.is_empty() {
                rows.push(button(
                    p,
                    "Reset reading filters",
                    action(vc, id, Choice::Reset),
                ));
            }
        }
        Some(
            Border::new()
                .margin(Thickness::new(PAGE_GUTTER, 4., PAGE_GUTTER, 10.))
                .content(cards::box_view(
                    p,
                    StackPanel::new().spacing(9.).children(rows),
                    true,
                ))
                .into(),
        )
    }
}
