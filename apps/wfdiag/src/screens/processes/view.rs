//! The process table owns its bounded two-axis viewport. Reactor realizes
//! keyed rows lazily. No label or control is constructed for an unseen row.
#![deny(unsafe_code)]
use super::state::{Desk, Subject, Ui, button, click, msg};
use crate::{
    app::{WfdiagShell, message::Message, screen::ShellEnv, shell_msg::ShellMsg, state::Page},
    screens::monitor::state::MonitorMsg,
    widgets::{
        buttons::{Tone, Toned},
        cards::{self, caption, title},
        chrome::{filter_field, flow_rows, section_label, segment_button, segmented},
        palette_colors::Palette,
    },
};
use std::{collections::HashSet, rc::Rc, sync::Arc};
use wfdiag_app::domain::{
    process_timeline::Rankings,
    processes::core::{
        self, Column, Frame, Mode, Scale, Scope, Slot, Speed, State, Toolbar, Tools, Viewport,
    },
    telemetry::{self, Metric},
};
use windows_reactor::*;

fn tint(p: Palette, c: Column) -> Palette {
    p.resource(match c {
        Column::Cpu | Column::Time | Column::Threads | Column::Handles => Metric::Cpu,
        Column::Gpu | Column::GpuMemory => Metric::Gpu,
        Column::Npu | Column::NpuMemory => Metric::Npu,
        Column::ReadRate | Column::IoRate | Column::Read => Metric::DiskRead,
        Column::WriteRate | Column::Written => Metric::DiskWrite,
        _ => Metric::Memory,
    })
}
fn fixed(p: Palette, text: &str) -> TextBlock {
    caption(p, text)
        .foreground(p.text)
        .text_wrapping(TextWrapping::NoWrap)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .vertical_alignment(VerticalAlignment::Center)
}
pub(super) fn value(r: &core::Row, column: Column, exact: bool) -> String {
    if column == Column::Started
        && let Some(sec) = r.sample.key.start_seconds()
    {
        format!(
            "{} UTC",
            wfdiag_native_issues::Timestamp::from_secs(sec).format("%Y-%m-%d %H:%M:%S")
        )
    } else {
        r.cell(column, exact).into_owned()
    }
}
fn cell(p: Palette, r: &core::Row, c: Column, scale: &Scale) -> View {
    let label = value(r, c, false);
    let mut content = fixed(p, &label);
    if !c.text() {
        content = content.text_alignment(TextAlignment::Right);
    }
    if c == Column::Status {
        content = content.foreground(match r.sample.state {
            State::Suspended | State::IoWait => p.warn,
            State::Running => p.ok,
            _ => p.secondary,
        });
    }
    let fraction = r.fraction(c, scale);
    let inner: View = if let Some(percent) = fraction {
        Grid::new()
            .columns([GridLength::Star(1.), GridLength::Auto])
            .column_spacing(6.)
            .children((
                Border::new()
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(cards::bar(p, percent, tint(p, c).series)),
                content.grid_column(1),
            ))
            .into()
    } else {
        content.into()
    };
    let mut details = format!("{} · {}", c.label(), value(r, c, true));
    let scale_hint = Scale::description(c);
    if !scale_hint.is_empty() && fraction.is_some() {
        details.push_str(" · ");
        details.push_str(scale_hint);
    }
    Border::new()
        .padding(Thickness::xy(7., 0.))
        .content(inner)
        .tooltip(details)
}

struct Table {
    p: Palette,
    frame: Frame,
    scale: Scale,
    layout: Vec<Slot>,
    widths: Vec<GridLength>,
    selected: Option<Subject>,
    tagged: Arc<HashSet<Subject>>,
    line: f64,
    filtered: bool,
    origin: Option<Subject>,
    origin_ref: ElementRef<Button>,
    send: Callback<Ui>,
}
impl Table {
    fn key(&self, i: usize) -> Key {
        let r = &self.frame.data.rows[self.frame.list.entries[i].index];
        Key::from(r.token)
    }
    fn callback(&self, action: Ui) -> impl Fn() + 'static {
        let send = self.send.clone();
        move || send.call(action.clone())
    }
    fn menu(&self, key: Subject) -> Menu {
        let send = self.send.clone();
        Menu::new(
            [
                MenuItem::item("select", "Inspect process"),
                MenuItem::item("follow", "Follow process"),
                MenuItem::separator("sep1"),
                MenuItem::item(
                    "tag",
                    if self.tagged.contains(&key) {
                        "Untag"
                    } else {
                        "Tag"
                    },
                ),
                MenuItem::item("same", "Toggle matching names"),
                MenuItem::item("kids", "Tag process and descendants"),
                MenuItem::separator("sep2"),
                MenuItem::item("single", "Manage process…"),
                MenuItem::item("tree", "Manage process tree…"),
            ],
            move |command: Key| send.call(Ui::RowMenu(key, command.as_str().unwrap_or("").into())),
        )
    }
    fn row(&self, i: usize) -> View {
        let p = self.p;
        let e = self.frame.list.entries[i];
        let r = &self.frame.data.rows[e.index];
        let k = r.sample.key;
        let tagged = self.tagged.contains(&k);
        let selected = self.selected == Some(k);
        let mut cells: Vec<View> = vec![
            CheckBox::new()
                .grid_column(0)
                .is_enabled(k.known() && !e.context)
                .is_checked(tagged)
                .automation_name(format!("Tag {} · PID {}", r.sample.name.text, k.pid))
                .vertical_alignment(VerticalAlignment::Center)
                .on_click(self.callback(Ui::Toggle(k)))
                .into(),
        ];
        let label = &r.sample.name.text;
        let indent =
            ((e.depth.min(12) * 13) as f64).min((f64::from(self.layout[0].width) - 100.).max(0.));
        let disclosure_width = if e.has_children { 24. } else { 0. };
        let mut metrics = Vec::with_capacity(self.layout.len());
        for (at, s) in self.layout.iter().enumerate() {
            let view = if s.column == Column::Name {
                fixed(p, label)
                    .margin(Thickness::new(indent + disclosure_width + 5., 0., 4., 0.))
                    .foreground(if e.context { p.secondary } else { p.text })
                    .tooltip(label.as_ref())
            } else {
                cell(p, r, s.column, &self.scale)
            };
            metrics.push(Border::new().grid_column(at as i32).content(view).into());
        }
        let info = format!(
            "{} · PID {} · {} · CPU {} · RAM {} · tree depth {}",
            label,
            k.pid,
            r.sample.state.label(),
            r.cell(Column::Cpu, false),
            r.cell(Column::Memory, false),
            e.depth
        );
        let data = Button::new()
            .grid_column(1)
            .grid_column_span(self.layout.len() as i32)
            .tone(p, Tone::Ghost)
            .padding(Thickness::uniform(0.))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .vertical_alignment(VerticalAlignment::Stretch)
            .automation_name(format!("{} PID {}",label,k.pid))
            .automation_help_text(if k.known() {
                format!("{info}. Inspect this process. Ctrl+Space toggles a tag. Ctrl+Enter opens management.")
            } else {
                "Process lifetime unavailable".into()
            })
            .is_enabled(k.known())
            .on_click(self.callback(Ui::Select(Some(k))))
            .content(
                Grid::new()
                    .columns(self.widths[1..=self.layout.len()].to_vec())
                    .children(metrics),
            );
        let data = if self.origin == Some(k) {
            data.element_ref(&self.origin_ref)
        } else {
            data
        };
        cells.push(data.into());
        if e.has_children {
            cells.push(
                Button::new()
                    .grid_column(1)
                    .tone(p, Tone::Ghost)
                    .width(24.)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .margin(Thickness::new(indent, 0., 0., 0.))
                    .padding(Thickness::uniform(0.))
                    .automation_name(format!(
                        "{} {}",
                        if e.collapsed { "Expand" } else { "Collapse" },
                        label
                    ))
                    .is_enabled(!self.filtered)
                    .on_click(self.callback(Ui::Branch(k, !e.collapsed)))
                    .content(if e.collapsed { "▸" } else { "▾" })
                    .tooltip(if self.filtered {
                        "Clear filters to collapse branches"
                    } else {
                        "Expand or collapse branch"
                    }),
            );
        }
        cells.push(
            Button::new()
                .tone(p, Tone::Ghost)
                .grid_column(self.layout.len() as i32 + 1)
                .padding(Thickness::uniform(0.))
                .width(34.)
                .automation_name(format!(
                    "Actions for PID {} · {}",
                    k.pid, r.sample.name.text
                ))
                .is_enabled(k.known())
                .content("•••")
                .menu(self.menu(k)),
        );
        Border::new()
            .height(self.line)
            .background(if selected {
                p.selected
            } else if tagged {
                p.accent_surface
            } else {
                p.panel
            })
            .border_brush(if selected { p.accent } else { p.border })
            .border_thickness(Thickness::new(0., 0., 0., 1.))
            .content(Grid::new().columns(self.widths.clone()).children(cells))
            .into()
    }
}
impl Desk {
    pub(super) fn table(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        width: f64,
    ) -> View {
        let p = env.palette;
        let layout = self.settings.current().fitted(width / env.text_scale);
        let line = if env.settings.display.compact {
            32.
        } else {
            38.
        } * env.text_scale.max(1.);
        self.row_height.set(line);
        let action_space = 44.;
        let base = layout
            .iter()
            .map(|s| f64::from(s.width) * env.text_scale)
            .sum::<f64>()
            + 36.
            + action_space;
        let grid_width = base.max(width - 6.);
        let widths = std::iter::once(GridLength::Pixel(36.))
            .chain(layout.iter().map(|s| {
                GridLength::Pixel(
                    f64::from(s.width) * env.text_scale
                        + if s.column == Column::Name {
                            grid_width - base
                        } else {
                            0.
                        },
                )
            }))
            .chain(std::iter::once(GridLength::Pixel(action_space)))
            .collect::<Vec<_>>();
        let mut headings = vec![
            Button::new()
                .tone(p, Tone::Ghost)
                .content("✓")
                .automation_name("Toggle tags for all matching rows")
                .padding(Thickness::uniform(0.))
                .on_click(click(vc, Ui::Tags(false)))
                .into(),
        ];
        for (i, s) in layout.iter().enumerate() {
            let c = s.column;
            let active = self.query.sort == c;
            let label = if active {
                format!(
                    "{} {}",
                    c.label(),
                    if self.query.descending { "↓" } else { "↑" }
                )
            } else {
                c.label().to_string()
            };
            headings.push(
                Button::new()
                    .grid_column(i as i32 + 1)
                    .tone(p, Tone::Ghost)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(if c.text() {
                        HorizontalAlignment::Left
                    } else {
                        HorizontalAlignment::Right
                    })
                    .padding(Thickness::xy(6., 0.))
                    .automation_name(format!("Sort by {}", c.label()))
                    .automation_help_text(if !active {
                        "Sort"
                    } else if self.query.descending {
                        "Sorted descending"
                    } else {
                        "Sorted ascending"
                    })
                    .content(
                        fixed(p, &label)
                            .foreground(if active { p.accent } else { p.secondary })
                            .font_weight(FontWeight::SEMI_BOLD),
                    )
                    .on_click(click(vc, Ui::Sort(c)))
                    .into(),
            );
        }
        let columns = ScrollView::new()
            .element_ref(&self.header)
            .content_orientation(ScrollingContentOrientation::Horizontal)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .content(
                Grid::new()
                    .width(grid_width)
                    .background(p.card_strong)
                    .columns(widths.clone())
                    .children(headings),
            );
        let frame = &self.workspace.frame;
        let t = Rc::new(Table {
            p,
            frame: frame.clone(),
            scale: self.scale,
            layout,
            widths,
            selected: self.selection.selected,
            tagged: self.selection.tagged.clone(),
            line,
            filtered: self.query.filtered(),
            origin: self.focus.origin,
            origin_ref: self.focus.row.clone(),
            send: vc.callback(msg),
        });
        let keys = t.clone();
        let source = VirtualSource::new(
            self.revision,
            frame.list.entries.len(),
            move |i| keys.key(i),
            move |i| t.row(i),
        );
        let body = ScrollView::new()
            .grid_row(1)
            .element_ref(&self.scroll)
            .content_orientation(ScrollingContentOrientation::Both)
            .vertical_anchor_ratio(f64::NAN)
            .content(
                ItemsRepeater::new()
                    .width(grid_width)
                    .virtual_source(source),
            );
        let mut elements = vec![columns.into(), body.into()];
        if frame.list.entries.is_empty() {
            let message = if frame.data.serial == 0 {
                if env.telemetry.user_paused {
                    "Paused · Refresh once or resume live monitoring"
                } else if frame.stale.is_some() {
                    "Process list unavailable"
                } else {
                    "Reading running processes…"
                }
            } else {
                "No processes match these filters."
            };
            elements.push(
                title(p, message)
                    .grid_row(1)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center)
                    .into(),
            );
        }
        Grid::new()
            .rows([GridLength::Pixel(line), GridLength::Star(1.)])
            .children(elements)
            .into()
    }
    fn observe_view(&self, vc: &mut ViewContext<WfdiagShell>, visible: bool, split: bool) {
        let viewport = self.viewport.clone();
        let left = self.offset.clone();
        let header = self.header.clone();
        let table = self.scroll.clone();
        let height = self.row_height.clone();
        let send = vc.sender();
        vc.use_effect("process-viewport", (visible, split), move || {
            if !visible {
                return None;
            }
            let observer = table.observe_view(move |m| {
                if m.viewport_height <= 0. {
                    return;
                }
                if (left.replace(m.horizontal_offset) - m.horizontal_offset).abs() > 0.25 {
                    let _ = header.request_scroll_to(m.horizontal_offset, 0., false, |_| {});
                }
                let v = Viewport::at(m.vertical_offset, m.viewport_height, height.get());
                if viewport.replace(v) != v {
                    let _ = send.send(msg(Ui::Viewport(v)));
                }
            });
            Some(Box::new(move || drop(observer)))
        });
    }
    fn overview(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let t = env.telemetry;
        let mut items = Vec::new();
        let compact = env.readout_width() < 890.;
        let mode = wfdiag_app::domain::dashboard::live_mode(
            &t.cursor,
            &t.history,
            wfdiag_native_issues::Timestamp::now().secs,
            t.paused,
            t.error.is_some(),
        );
        for (m, c) in [
            (Metric::Cpu, Column::Cpu),
            (Metric::Memory, Column::Memory),
            (Metric::DiskRead, Column::IoRate),
            (Metric::Gpu, Column::Gpu),
            (Metric::Npu, Column::Npu),
        ] {
            if matches!(m, Metric::Gpu | Metric::Npu)
                && ((!self
                    .settings
                    .current()
                    .columns
                    .iter()
                    .any(|slot| slot.column == c)
                    && self.tools != Some(Tools::View))
                    || !t.cursor.contains(&t.history, m))
            {
                continue;
            }
            let p = env.palette.resource(m);
            let (chart, label, detail) = if c == Column::IoRate {
                let pinned = if t.cursor.pinned() {
                    t.cursor.selected_time(&t.history)
                } else {
                    None
                };
                self.ranks.io(pinned).unwrap_or_else(|| {
                    (
                        telemetry::Trace {
                            points: vec![],
                            ceiling: 1.,
                            cursor: None,
                        },
                        "I/O · —".to_string(),
                        "No matching process capture".to_string(),
                    )
                })
            } else {
                let tile = wfdiag_app::domain::dashboard::resource(m, &t.cursor, &t.history, mode);
                (t.cursor.trace(&t.history, m), tile.value, tile.detail)
            };
            let body = StackPanel::new().spacing(4.).children((
                fixed(p, &label).font_weight(FontWeight::SEMI_BOLD),
                Border::new()
                    .height(if compact { 21. } else { 32. })
                    .content(cards::trace(p, &chart, None, None, true)),
            ));
            let usage = if m == Metric::DiskRead {
                "Sort by process read and write rates."
            } else {
                "Sort processes by this metric"
            };
            items.push(
                Button::new()
                    .tone(p, Tone::Secondary)
                    .padding(Thickness::xy(10., 6.))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .background(if self.query.sort == c {
                        p.selected
                    } else {
                        p.card
                    })
                    .automation_name(&label)
                    .automation_help_text(format!("{} · {usage}", detail))
                    .on_click(click(vc, Ui::Sort(c)))
                    .content(body)
                    .tooltip(format!("{} · {usage}", detail)),
            );
        }
        let n = items.len();
        cards::grid(
            items,
            n.min((env.readout_width() / 154.).floor().max(1.) as usize),
        )
    }
    fn filters(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let p = env.palette;
        let frame = &self.workspace.frame;
        let statuses = std::iter::once(format!("All states · {}", frame.data.rows.len()))
            .chain(
                State::ALL
                    .iter()
                    .enumerate()
                    .map(|(i, s)| format!("{} · {}", s.label(), frame.list.counts[i])),
            )
            .collect::<Vec<_>>();
        let current = self.query.state;
        let state = ComboBox::new()
            .items_source(statuses)
            .width(168.)
            .automation_name("Filter by process state")
            .selected_index(Some(
                current
                    .and_then(|s| State::ALL.iter().position(|v| *v == s))
                    .map_or(0, |i| i + 1),
            ))
            .on_selection_changed(vc.callback(move |v: Option<usize>| {
                if v.is_none() {
                    return msg(Ui::Noop);
                }
                let state = v
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| State::ALL.get(i))
                    .copied();
                msg(if state == current {
                    Ui::Noop
                } else {
                    Ui::State(state)
                })
            }));
        let mut options = vec![
            (state.into(), 168.),
            (
                CheckBox::new()
                    .content("Regular expression")
                    .automation_name("Use regular expressions")
                    .is_checked(self.query.regex)
                    .on_click(click(vc, Ui::Regex))
                    .into(),
                184.,
            ),
        ];
        if self.query.owners {
            let mut names = frame
                .data
                .rows
                .iter()
                .filter_map(|r| r.facts.owner.as_ref().map(|v| v.text.clone()))
                .collect::<Vec<_>>();
            names.sort_unstable();
            names.dedup();
            if let Some(owner) = &self.query.owner
                && !names.iter().any(|n| n.as_ref() == owner)
            {
                names.push(Arc::from(owner.as_str()));
            }
            let current = self
                .query
                .owner
                .as_ref()
                .and_then(|owner| names.iter().position(|n| n.as_ref() == owner))
                .map_or(0, |v| v + 1);
            let list = std::iter::once("All owners".to_string())
                .chain(names.iter().map(ToString::to_string))
                .collect::<Vec<_>>();
            options.push((
                ComboBox::new()
                    .items_source(list)
                    .selected_index(Some(current))
                    .width(201.)
                    .automation_name("Filter by process owner")
                    .on_selection_changed(vc.callback(move |selection: Option<usize>| {
                        let Some(i) = selection.filter(|i| *i != current) else {
                            return msg(Ui::Noop);
                        };
                        msg(Ui::Owner(
                            i.checked_sub(1)
                                .and_then(|j| names.get(j))
                                .map(ToString::to_string),
                        ))
                    }))
                    .into(),
                201.,
            ));
        }
        if self.query.filtered() {
            options.push((button(p, vc, "Previous match", Ui::Step(false)), 153.));
            options.push((button(p, vc, "Next match", Ui::Step(true)), 124.));
        }
        flow_rows(
            options,
            env.readout_width() - 26.,
            6.,
            HorizontalAlignment::Left,
        )
    }
    pub(super) fn pinned(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> Option<View> {
        let monitor = env.telemetry;
        if !monitor.cursor.pinned() {
            return None;
        }
        let at = monitor.cursor.selected_time(&monitor.history)?;
        let p = env.palette;
        let mut rows =
            vec![section_label(p, format!("Monitor pin · {} UTC", telemetry::time(at))).into()];
        let back = if env.navigator.back_to_graph() {
            ShellMsg::Back
        } else {
            ShellMsg::Navigate(Some(Page::Monitor.tag().into()))
        };
        rows.push(
            Button::new()
                .tone(p, Tone::Ghost)
                .automation_name("Back to pinned graph")
                .content("Back to pinned graph")
                .on_click(vc.message(Message::Shell(back)))
                .into(),
        );
        if let Some((ms, leaders, measured, total)) = self.ranks.at(at, self.leader) {
            rows.push(
                caption(
                    p,
                    format!(
                        "Independent process capture · {}.{:03} UTC · {measured} of {total} processes measured",
                        telemetry::time(at),
                        ms.rem_euclid(1000)
                    ),
                )
                .into(),
            );
            rows.push(segmented(
                p,
                Rankings::METRICS
                    .into_iter()
                    .map(|c| {
                        segment_button(p, c.label(), self.leader == c, click(vc, Ui::Leaders(c)))
                    })
                    .collect(),
            ));
            if leaders.is_empty() {
                rows.push(caption(p, "This counter was unavailable.").into());
            }
            for leader in leaders {
                let label = format!(
                    "{} · PID {}    {}",
                    leader.name, leader.key.pid, leader.label
                );
                rows.push(
                    Button::new()
                        .tone(p, Tone::Ghost)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .horizontal_content_alignment(HorizontalAlignment::Stretch)
                        .automation_name(&label)
                        .is_enabled(self.workspace.frame.data.index(leader.key).is_some())
                        .content(
                            StackPanel::new().spacing(3.).children((
                                caption(p, label),
                                cards::bar(p, leader.percent, p.series),
                            )),
                        )
                        .on_click(click(vc, Ui::Select(Some(leader.key))))
                        .into(),
                );
            }
        } else {
            rows.push(
                caption(
                    p,
                    "No process capture at that second. The current list has its own timestamp.",
                )
                .into(),
            );
        }
        Some(
            Expander::new()
                .header(caption(
                    p,
                    "Pinned system reading · compare with captured processes",
                ))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .content(
                    ScrollViewer::new()
                        .max_height(240.)
                        .content(StackPanel::new().spacing(5.).children(rows)),
                )
                .into(),
        )
    }

    fn view_choices(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let p = env.palette;
        let tabs = segmented(
            p,
            Mode::ALL
                .into_iter()
                .map(|m| {
                    segment_button(
                        p,
                        if m == Mode::List { "List" } else { m.label() },
                        self.settings.mode == m,
                        click(vc, Ui::Switch(m)),
                    )
                })
                .collect(),
        );
        let speed = Speed::ALL.iter().position(|s| *s == self.settings.speed);
        let options = Speed::ALL
            .into_iter()
            .map(|s| s.label().to_string())
            .collect::<Vec<_>>();
        let rate = ComboBox::new()
            .items_source(options)
            .selected_index(speed)
            .width(126.)
            .automation_name("Process refresh interval")
            .on_selection_changed(vc.callback(move |i: Option<usize>| {
                msg(i
                    .filter(|&v| Some(v) != speed)
                    .and_then(|n| Speed::ALL.get(n))
                    .copied()
                    .map_or(Ui::Noop, Ui::Speed))
            }));
        let mut options = vec![
            (tabs, 170.),
            (button(p, vc, "Columns", Ui::ShowColumns), 108.),
            (
                button(p, vc, "Sort by status", Ui::Sort(Column::Status)),
                144.,
            ),
            (rate.into(), 126.),
            (
                button(
                    p,
                    vc,
                    if self.overview {
                        "Hide graphs"
                    } else {
                        "Show graphs"
                    },
                    Ui::ToggleOverview,
                ),
                132.,
            ),
        ];
        if !env.telemetry.user_paused {
            options.push((self.refresh_button(p, vc), 104.));
        }
        if self.settings.mode == Mode::Tree && !self.query.filtered() {
            options.push((button(p, vc, "Expand all", Ui::AllBranches(false)), 113.));
            options.push((button(p, vc, "Collapse all", Ui::AllBranches(true)), 120.));
        }
        flow_rows(
            options,
            env.readout_width() - 22.,
            6.,
            HorizontalAlignment::Left,
        )
    }
    fn refresh_button(&self, p: Palette, vc: &mut ViewContext<WfdiagShell>) -> View {
        Button::new()
            .tone(p, Tone::Secondary)
            .automation_name("Refresh processes")
            .content("Refresh")
            .on_click(click(vc, Ui::Refresh))
            .into()
    }
    fn toolbar(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>, small: bool) -> View {
        let p = env.palette;
        let room = env.readout_width() - if small { 18. } else { 208. };
        let fit = Toolbar::fit(room);
        let search = filter_field(p, "Search name or PID")
            .width(fit.search)
            .text(&self.query.text)
            .automation_name("Filter processes")
            .automation_help_text(
                "Search by name, PID or state. Use Ctrl+N or Ctrl+P to move between matches.",
            )
            .on_text_changed(vc.callback(|s: Rc<str>| msg(Ui::Filter(s.to_string()))));
        let mut tab = |name: &str, kind| {
            Button::new()
                .tone(p, Tone::Secondary)
                .background(if self.tools == Some(kind) {
                    p.selected
                } else {
                    p.card
                })
                .content(name.to_string())
                .automation_name(name)
                .on_click(click(vc, Ui::Tools(kind)))
                .into()
        };
        let pause = if env.telemetry.user_paused {
            "Resume"
        } else {
            "Pause"
        };
        let controls = cards::grid(
            vec![
                tab("Filter", Tools::Filters),
                tab("Options", Tools::View),
                Button::new()
                    .tone(p, Tone::Secondary)
                    .automation_name(pause)
                    .content(pause)
                    .on_click(vc.message(Message::Monitor(MonitorMsg::ToggleMonitoring)))
                    .into(),
            ],
            fit.columns,
        );
        if fit.stacked {
            StackPanel::new()
                .spacing(6.)
                .children((search, controls))
                .into()
        } else {
            Grid::new()
                .columns([GridLength::Pixel(fit.search), GridLength::Pixel(291.)])
                .column_spacing(8.)
                .horizontal_alignment(HorizontalAlignment::Left)
                .children((search, Border::new().grid_column(1).content(controls)))
                .into()
        }
    }
    fn summary(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let p = env.palette;
        let f = &self.workspace.frame;
        let scope = if f.data.at_ms > 0 {
            let mode = if f.stale.is_some() {
                "Last reading"
            } else if env.monitoring_paused {
                "Paused"
            } else {
                "Sample"
            };
            format!(
                "{mode} · {}.{:03} UTC",
                telemetry::time(f.data.at_ms / 1000),
                f.data.at_ms.rem_euclid(1000)
            )
        } else {
            "Waiting for process data".into()
        };
        let hidden = self
            .selection
            .tagged
            .iter()
            .filter(|&&k| !f.list.matches_key(&f.data, k))
            .count();
        let mut status = format!(
            "{} of {} processes  ·  {scope}",
            f.list.matches,
            f.data.rows.len()
        );
        if f.list.regex_fallback {
            status.push_str("  ·  Incomplete expression, matching literally");
        }
        if f.list.unknown_owners > 0 {
            status.push_str(&format!(
                "  ·  {} owners unavailable",
                f.list.unknown_owners
            ));
        }
        if self.settings.mode == Mode::Io {
            status.push_str("  ·  I/O includes more than physical disks");
        }
        if self.settings.mode == Mode::Tree {
            status.push_str("  ·  Tree");
        }
        let mut actions = Vec::new();
        if self.query.filtered() || self.query.regex {
            if let Some(owner) = self.query.owner.as_deref() {
                status.push_str(&format!("  ·  Owner {owner}"));
            }
            if let Some(state) = self.query.state {
                status.push_str(&format!("  ·  {}", state.label()));
            }
            if self.query.regex {
                status.push_str("  ·  Regex");
            }
            actions.push((button(p, vc, "Clear filters", Ui::ClearFilters), 125.));
        }
        if env.telemetry.user_paused || f.stale.is_some() {
            actions.push((self.refresh_button(p, vc), 105.));
        }
        if self.workspace.admin {
            status.push_str("  ·  Administrator mode active");
            actions.push((button(p, vc, "Leave admin mode", Ui::Admin), 174.));
        }
        if !self.selection.tagged.is_empty() {
            actions.push((
                button(
                    p,
                    vc,
                    &format!(
                        "Manage {} tagged · {hidden} hidden",
                        self.selection.tagged.len()
                    ),
                    Ui::ShowManage(Scope::Tagged),
                ),
                247.,
            ));
            actions.push((button(p, vc, "Clear tags", Ui::ClearTags), 110.));
        }
        if self.workspace.result.is_some() {
            actions.push((button(p, vc, "Action results", Ui::Receipt), 137.));
        }
        let mut body = vec![caption(p, status).is_text_selection_enabled(true).into()];
        if !actions.is_empty() {
            body.push(flow_rows(
                actions,
                env.readout_width() - 28.,
                6.,
                HorizontalAlignment::Left,
            ));
        }
        if let Some(text) = self
            .error
            .as_ref()
            .or(self.workspace.error.as_ref())
            .or(f.stale.as_ref())
        {
            body.push(caption(p, text).foreground(p.warn).into());
        }
        if let Some(label) = self.workspace.busy {
            let detail = self
                .workspace
                .progress
                .map_or_else(|| label.to_string(), |(i, n)| format!("{label} {i} of {n}"));
            body.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.)
                    .children((
                        caption(p, detail),
                        button(p, vc, "Stop remaining", Ui::Cancel),
                    ))
                    .into(),
            );
        }
        StackPanel::new().spacing(4.).children(body).into()
    }
    pub(crate) fn view(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        let p = env.palette;
        let show_detail = self
            .selection
            .selected
            .and_then(|key| self.workspace.frame.data.get(key).map(|r| (key, r)));
        let (compact, content_width) =
            crate::app::policy::process_layout_metrics(env.page_width, env.pane_expanded, false);
        let small = compact
            || env.readout_width() < 960.
            || env.window_size.height < 655.
            || env.text_scale > 1.3;
        self.observe_view(
            vc,
            !small || show_detail.is_none(),
            !small && show_detail.is_some(),
        );
        let focus = self.focus.revision;
        let selected = show_detail.is_some();
        let target = if selected {
            self.focus.close.clone()
        } else {
            self.focus.row.clone()
        };
        let origin = self.focus.origin.and_then(|k| {
            self.workspace
                .frame
                .list
                .position(&self.workspace.frame.data, k)
        });
        let scroll = self.scroll.clone();
        let line = self.row_height.clone();
        let viewport = self.viewport.clone();
        let offset = self.offset.clone();
        vc.use_effect("process-selection-focus", (focus, selected), move || {
            if focus != 0 {
                if !selected
                    && let Some(index) = origin
                    && (small || viewport.get().ensure(index) != viewport.get().first)
                {
                    let first = if small {
                        index.saturating_sub(viewport.get().count / 2)
                    } else {
                        viewport.get().ensure(index)
                    };
                    let row = target.clone();
                    let _ = scroll.request_scroll_to(
                        offset.get(),
                        first as f64 * line.get(),
                        false,
                        move |_| {
                            let _ = row.request_focus();
                        },
                    );
                }
                let _ = target.request_focus();
            }
            None
        });
        let mut header = Vec::new();
        let bar = self.toolbar(env, vc, small);
        if small {
            header.push(title(p, "Performance").font_size(18.).into());
            header.push(crate::screens::monitor::performance_tabs(
                env,
                vc,
                wfdiag_app::domain::navigation::PerformanceTab::Apps,
            ));
            header.push(bar);
        } else {
            header.push(
                Grid::new()
                    .columns([GridLength::Star(1.), GridLength::Auto])
                    .children((
                        title(p, "Performance")
                            .font_size(crate::widgets::typography::TITLE)
                            .vertical_alignment(VerticalAlignment::Center),
                        Border::new().grid_column(1).content(bar),
                    ))
                    .into(),
            );
            header.push(crate::screens::monitor::performance_tabs(
                env,
                vc,
                wfdiag_app::domain::navigation::PerformanceTab::Apps,
            ));
            if let Some(top) = self.top_apps(env) {
                header.push(top);
            }
        }
        if env.navigator.panel == Some(wfdiag_app::domain::navigation::Panel::ProcessActions) {
            let mut actions = vec![
                caption(
                    p,
                    "Choose a process in the table to inspect it or review changes.",
                )
                .into(),
            ];
            if self.selection.selected.is_some() {
                actions.push(button(
                    p,
                    vc,
                    "Manage",
                    Ui::ShowManage(wfdiag_app::domain::processes::core::Scope::Single),
                ));
            }
            header.push(
                env.navigator
                    .disclosure(
                        wfdiag_app::domain::navigation::Panel::ProcessActions,
                        "Manage a process",
                        vc,
                    )
                    .content(StackPanel::new().spacing(6.).children(actions))
                    .into(),
            );
        }
        // Contextual controls belong directly below their trigger,
        // even when the compact inspector occupies the table's space.
        match self.tools {
            Some(Tools::Filters) => header.push(self.filters(env, vc)),
            Some(Tools::View) => header.push(self.view_choices(env, vc)),
            None => {}
        }
        if show_detail.is_none() || !small {
            if self.overview {
                header.push(self.overview(env, vc));
            }
            if let Some(pin) = self.pinned(env, vc) {
                header.push(pin);
            }
        }
        header.push(self.summary(env, vc));
        let panel = StackPanel::new()
            .spacing(7.)
            .margin(Thickness::new(4., 10., 4., 7.))
            .children(header);
        let head: View = ScrollViewer::new()
            .max_height((env.window_size.height * 0.48).max(170.))
            .content(panel)
            .into();
        let full = content_width;
        let body: View = if let Some((k, row)) = show_detail {
            let inspector = self.inspect(env, vc, k, row);
            if small {
                inspector
            } else {
                let details =
                    (395. * env.text_scale).max(crate::app::consts::PROCESS_DETAILS_COLUMN_WIDTH);
                Grid::new()
                    .columns([GridLength::Star(1.), GridLength::Pixel(details)])
                    .column_spacing(10.)
                    .children((
                        self.table(env, vc, (full - details - 20.).max(360.)),
                        Border::new().grid_column(1).content(inspector),
                    ))
                    .into()
            }
        } else {
            self.table(env, vc, full)
        };
        let mut keys = vec![
            KeyAccelerator::new(
                AcceleratorKey::N,
                AcceleratorModifiers::Control,
                click(vc, Ui::Step(true)),
            ),
            KeyAccelerator::new(
                AcceleratorKey::P,
                AcceleratorModifiers::Control,
                click(vc, Ui::Step(false)),
            ),
        ];
        if let Some(k) = self.selection.selected {
            keys.extend([
                KeyAccelerator::new(
                    AcceleratorKey::Space,
                    AcceleratorModifiers::Control,
                    click(vc, Ui::Toggle(k)),
                ),
                KeyAccelerator::new(
                    AcceleratorKey::Enter,
                    AcceleratorModifiers::Control,
                    click(vc, Ui::ShowManage(Scope::Single)),
                ),
            ]);
        }
        Grid::new()
            .key_accelerators(KeyAccelerators::new(keys))
            .rows([GridLength::Auto, GridLength::Star(1.)])
            .children((head, Border::new().grid_row(1).content(body)))
            .into()
    }
}

impl Desk {
    /// "Using the most right now": the five busiest apps, with processes
    /// grouped the way a person recognises them. Rows below stay per process.
    fn top_apps(&self, env: &ShellEnv<'_>) -> Option<View> {
        use wfdiag_app::domain::app_groups::group_by_app;
        use wfdiag_native_issues::guidance::readings::bytes_text;
        let p = env.palette;
        let groups = group_by_app(self.workspace.frame.data.rows.iter());
        if groups.is_empty() {
            return None;
        }
        let rows: Vec<View> = groups
            .iter()
            .take(5)
            .map(|group| {
                let count = if group.keys.len() > 1 {
                    format!(" · {} processes", group.keys.len())
                } else {
                    String::new()
                };
                Grid::new()
                    .columns([
                        GridLength::Star(1.),
                        GridLength::Pixel(90.),
                        GridLength::Pixel(110.),
                    ])
                    .margin(Thickness::xy(0., 4.))
                    .children((
                        TextBlock::new()
                            .text(format!("{}{count}", group.name))
                            .font_size(crate::widgets::typography::BODY)
                            .foreground(p.text)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                        TextBlock::new()
                            .grid_column(1)
                            .text(
                                group
                                    .cpu
                                    .map_or_else(|| "—".to_owned(), |c| format!("{c:.1}%")),
                            )
                            .font_family(crate::widgets::typography::MONOSPACE_FONT)
                            .foreground(p.secondary)
                            .horizontal_alignment(HorizontalAlignment::Right),
                        TextBlock::new()
                            .grid_column(2)
                            .text(bytes_text(group.memory))
                            .font_family(crate::widgets::typography::MONOSPACE_FONT)
                            .foreground(p.secondary)
                            .horizontal_alignment(HorizontalAlignment::Right),
                    ))
                    .into()
            })
            .collect();
        Some(
            Border::new()
                .background(p.card)
                .border_brush(p.border)
                .border_thickness(1.)
                .corner_radius(crate::widgets::typography::CARD_RADIUS)
                .padding(Thickness::new(16., 12., 16., 12.))
                .margin(Thickness::new(0., 0., 0., 8.))
                .content(
                    StackPanel::new().spacing(2.).children((
                        TextBlock::new()
                            .text("Using the most right now")
                            .font_size(crate::widgets::typography::SECTION)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .foreground(p.text)
                            .automation_heading_level(AutomationHeadingLevel::Level2),
                        StackPanel::new().children(rows),
                    )),
                )
                .into(),
        )
    }
}
