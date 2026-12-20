//! One lifetime, including its own time cursor and local disclosure controls.
#![deny(unsafe_code)]
use super::state::{Desk, Subject, Ui, button, click, msg};
use crate::{
    app::{WfdiagShell, message::Message, screen::ShellEnv},
    screens::diagnostics::state::DiagnosticsMsg,
    widgets::{
        buttons::{Tone, Toned},
        cards::{self, caption, title},
        chrome::{flow_rows, section_label},
        palette_colors::Palette,
    },
};
use wfdiag_app::domain::{
    applications::Selection,
    process_timeline::SIGNALS,
    processes::core::{Column, PrivateField, Row, Scope},
    telemetry::Metric,
};
use windows_reactor::*;

impl Desk {
    fn trace_view(&self, p: Palette, k: Subject, vc: &mut ViewContext<WfdiagShell>) -> View {
        let mut body = vec![section_label(p, "Activity · last 60 seconds").into()];
        let selected = SIGNALS.iter().position(|c| *c == self.signal);
        body.push(
            ComboBox::new()
                .items_source(
                    SIGNALS
                        .iter()
                        .map(|c| c.label().to_string())
                        .collect::<Vec<_>>(),
                )
                .selected_index(selected)
                .automation_name("Process activity metric")
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .on_selection_changed(vc.callback(move |index: Option<usize>| {
                    msg(index
                        .filter(|i| Some(*i) != selected)
                        .and_then(|i| SIGNALS.get(i))
                        .copied()
                        .map_or(Ui::Noop, Ui::PickSignal))
                }))
                .into(),
        );
        if let Some((series, end, label)) = self.trace.plot(self.signal) {
            let label = if series.cursor.is_some() {
                format!("Pinned · {label}")
            } else {
                label
            };
            body.push(
                caption(p, label)
                    .foreground(p.text)
                    .is_text_selection_enabled(true)
                    .into(),
            );
            let ink = p.resource(match self.signal {
                Column::Memory | Column::Private | Column::Shared | Column::Virtual => {
                    Metric::Memory
                }
                Column::Gpu | Column::GpuMemory => Metric::Gpu,
                Column::Npu | Column::NpuMemory => Metric::Npu,
                Column::Written | Column::WriteRate => Metric::DiskWrite,
                Column::IoRate | Column::ReadRate | Column::Read => Metric::DiskRead,
                _ => Metric::Cpu,
            });
            if series.points.iter().any(|(_, n)| n.is_some()) {
                let pick = vc.callback(move |sec: f64| {
                    let at =
                        end.saturating_sub(((60. - sec.clamp(0., 60.)) * 1000.).round() as i64);
                    msg(Ui::Pin(k, end, Some(at)))
                });
                body.push(
                    Border::new()
                        .height(87.)
                        .content(cards::trace(
                            ink,
                            &series,
                            None,
                            Some((pick.clone(), 60.)),
                            false,
                        ))
                        .into(),
                );
                body.push(
                    Slider::new()
                        .minimum(0.)
                        .maximum(60.)
                        .step_frequency(0.5)
                        .value(series.cursor.unwrap_or(1.) * 60.)
                        .automation_name("Inspect process sample time in seconds")
                        .on_value_changed({
                            let shown = series.cursor.unwrap_or(1.) * 60.;
                            move |next: f64| {
                                if (next - shown).abs() > 0.01 {
                                    pick.call(next)
                                }
                            }
                        })
                        .into(),
                );
                let pinned = series.cursor.is_some();
                body.push(button(
                    p,
                    vc,
                    if pinned {
                        "Follow current process"
                    } else {
                        "Pin process reading"
                    },
                    Ui::Pin(k, end, (!pinned).then_some(end)),
                ));
            } else {
                body.push(caption(p, "No measurement yet for this counter.").into());
            }
        }
        StackPanel::new().spacing(6.).children(body).into()
    }
    fn disclosure(&self, p: Palette, vc: &mut ViewContext<WfdiagShell>, k: Subject) -> View {
        let mut rows=vec![section_label(p,"Private details").into(),
            caption(p,"May contain passwords or tokens. Shown locally for up to one minute. Excluded from reports, history and AI.").into()];
        if let Some(d) = self.local.as_ref().filter(|r| r.key == k) {
            let subject = std::sync::Arc::downgrade(d);
            if d.field == PrivateField::Environment {
                let list = std::iter::once("Select a variable…".to_owned())
                    .chain(d.fields.iter().map(|(key, _)| key.to_string()))
                    .collect::<Vec<_>>();
                let current = self.field.map_or(0, |i| i + 1);
                rows.push(
                    ComboBox::new()
                        .automation_name("Environment variable")
                        .items_source(list)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .selected_index(Some(current))
                        .on_selection_changed(vc.callback(move |index: Option<usize>| {
                            msg(if index == Some(current) {
                                Ui::Noop
                            } else {
                                Ui::ShowField(subject.clone(), index.and_then(|i| i.checked_sub(1)))
                            })
                        }))
                        .into(),
                );
            } else if self.field.is_none() {
                rows.push(button(
                    p,
                    vc,
                    "Show command line",
                    Ui::ShowField(subject, Some(0)),
                ));
            }
            if let Some((label, value)) = self.field.and_then(|i| d.fields.get(i)) {
                rows.push(caption(p, label.as_str()).foreground(p.warn).into());
                rows.push(
                    caption(
                        p,
                        if value.is_empty() {
                            "(empty)"
                        } else {
                            value.as_str()
                        },
                    )
                    .foreground(p.text)
                    .is_text_selection_enabled(true)
                    .into(),
                );
            }
            rows.push(button(p, vc, "Hide private details", Ui::Conceal));
        } else {
            rows.push(button(
                p,
                vc,
                "Inspect command line",
                Ui::Private(k, PrivateField::CommandLine),
            ));
            rows.push(button(
                p,
                vc,
                "Inspect environment",
                Ui::Private(k, PrivateField::Environment),
            ));
        }
        StackPanel::new().spacing(6.).children(rows).into()
    }
    pub(super) fn inspect(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        key: Subject,
        row: &Row,
    ) -> View {
        let p = env.palette;
        let f = &self.workspace.frame;
        let mut body = vec![
            Grid::new()
                .columns([GridLength::Star(1.), GridLength::Auto])
                .children((
                    title(p, &*row.sample.name.text).is_text_selection_enabled(true),
                    Button::new()
                        .tone(p, Tone::Ghost)
                        .grid_column(1)
                        .element_ref(&self.focus.close)
                        .automation_name("Close process details")
                        .content("Close")
                        .on_click(click(vc, Ui::Select(None))),
                ))
                .into(),
            caption(
                p,
                format!(
                    "PID {} · {} · {} threads",
                    key.pid,
                    row.sample.state.label(),
                    row.sample.threads
                ),
            )
            .into(),
        ];
        if f.list.position(&f.data, key).is_none() {
            body.push(
                caption(p, "Selected process is outside this filter or branch.")
                    .foreground(p.warn)
                    .into(),
            );
        }
        body.push(flow_rows(
            vec![
                (
                    button(
                        p,
                        vc,
                        if self.selection.follow {
                            "Stop following"
                        } else {
                            "Follow"
                        },
                        Ui::Follow,
                    ),
                    133.,
                ),
                (
                    button(
                        p,
                        vc,
                        if self.selection.tagged.contains(&key) {
                            "Untag"
                        } else {
                            "Tag"
                        },
                        Ui::Toggle(key),
                    ),
                    77.,
                ),
                (
                    button(p, vc, "Manage…", Ui::ShowManage(Scope::Single)),
                    107.,
                ),
            ],
            329.,
            5.,
            HorizontalAlignment::Left,
        ));
        body.push(self.trace_view(p, key, vc));
        if let Some(i) = f.data.index(key) {
            if let Some(parent) = f.data.parent(i) {
                let r = &f.data.rows[parent].sample;
                body.push(button(
                    p,
                    vc,
                    &format!("Parent · {} ({})", r.name.text, r.key.pid),
                    Ui::Select(Some(r.key)),
                ));
            } else if row.sample.parent != 0 {
                body.push(
                    caption(
                        p,
                        format!("Parent PID {} · relationship unverified", row.sample.parent),
                    )
                    .into(),
                );
            }
            let children = f
                .data
                .rows
                .iter()
                .enumerate()
                .filter_map(|(n, r)| (f.data.parent(n) == Some(i)).then_some((n, r.token)))
                .collect::<Vec<_>>();
            if !children.is_empty() {
                let count = children.len();
                let data = f.data.clone();
                let children = std::rc::Rc::new(children);
                let keys = children.clone();
                let select = vc.callback(msg);
                let source = VirtualSource::new(
                    self.revision,
                    count,
                    move |i| Key::from(keys[i].1),
                    move |index| {
                        let r = &data.rows[children[index].0].sample;
                        let key = r.key;
                        let send = select.clone();
                        Button::new()
                            .tone(p, Tone::Ghost)
                            .automation_name(format!(
                                "Inspect child PID {} · {}",
                                key.pid, r.name.text
                            ))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .content(caption(p, format!("{} · PID {}", r.name.text, key.pid)))
                            .on_click(move || send.call(Ui::Select(Some(key))))
                    },
                );
                body.push(
                    Expander::new()
                        .header(caption(p, format!("Child processes · {count}")))
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .horizontal_content_alignment(HorizontalAlignment::Stretch)
                        .content(
                            ScrollView::new()
                                .max_height(184.)
                                .content(ItemsRepeater::new().virtual_source(source)),
                        )
                        .into(),
                );
                body.push(button(
                    p,
                    vc,
                    "Manage process tree…",
                    Ui::ShowManage(Scope::Tree),
                ));
            }
        }
        if let Some(owner) = &row.facts.owner {
            body.push(button(
                p,
                vc,
                &format!("Filter owner · {}", owner.text),
                Ui::Owner(Some(owner.text.to_string())),
            ));
        }
        body.push(
            Button::new()
                .tone(p, Tone::Secondary)
                .automation_name("Troubleshoot this app")
                .content("Troubleshoot this app")
                .is_enabled(f.current())
                .on_click(vc.message(Message::Diagnostics(DiagnosticsMsg::Application(
                    Selection::Running {
                        pid: key.pid,
                        start_time: key.created,
                    },
                ))))
                .into(),
        );
        if let Some(info) = f.inspection.as_ref().filter(|i| i.key == key) {
            if let Some(reason) = info.access.exclusion(self.workspace.admin) {
                body.push(caption(p, reason).foreground(p.warn).into());
            } else if !info.is_owned() {
                body.push(caption(p, "Another user’s application · administrator mode").into());
            }
            if let Some((group, active, available)) = info.affinity {
                body.push(
                    caption(
                        p,
                        format!(
                            "CPU affinity · {} of {} in group {group} · {active:#X}",
                            active.count_ones(),
                            available.count_ones()
                        ),
                    )
                    .is_text_selection_enabled(true)
                    .into(),
                );
            }
            if let Some(path) = &info.path {
                body.push(
                    caption(p, path.as_ref())
                        .is_text_selection_enabled(true)
                        .into(),
                );
                if wfdiag_native_projection::process_identity::reveal_target_is_safe(path) {
                    body.push(button(p, vc, "Show in Explorer", Ui::ShowLocation(key)));
                }
            } else if info.denied {
                body.push(caption(p, "Access to process details was denied.").into());
            }
            if info.is_owned() && f.current() {
                body.push(self.disclosure(p, vc, key));
            }
        }
        let mut facts = Vec::new();
        for &column in Column::ALL {
            if column == Column::Name {
                continue;
            }
            let value = super::view::value(row, column, true);
            facts.push(
                Grid::new()
                    .columns([GridLength::Star(1.), GridLength::Star(1.5)])
                    .column_spacing(6.)
                    .children((
                        caption(p, column.label()),
                        caption(p, value)
                            .grid_column(1)
                            .foreground(p.text)
                            .is_text_selection_enabled(true),
                    ))
                    .into(),
            );
        }
        facts.push(
            caption(p, format!("Creation time · {} × 100 ns", key.created))
                .is_text_selection_enabled(true)
                .into(),
        );
        body.push(
            Expander::new()
                .header(caption(p, "Exact values · all counters"))
                .is_expanded(env.settings.display.exact_values)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .content(StackPanel::new().spacing(6.).children(facts))
                .into(),
        );
        body.push(caption(p,"I/O includes file, network and device transfers. A dash means the counter was unavailable.").into());
        Border::new()
            .automation_name(format!("Details for {}", row.sample.name.text))
            .background(p.card)
            .corner_radius(10.)
            .padding(Thickness::uniform(13.))
            .content(ScrollViewer::new().content(StackPanel::new().spacing(9.).children(body)))
            .into()
    }
}
