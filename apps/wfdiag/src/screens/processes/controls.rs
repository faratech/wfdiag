//! Reviewed process changes. The complete frozen target list is visible
//! before approval, with separate handling for the second confirmation.
#![deny(unsafe_code)]
use super::state::{Desk, Exit, Panel, Ui, button, click, msg};
use crate::app::{WfdiagShell, screen::ShellEnv};
use crate::widgets::{
    buttons::{Tone, Toned},
    cards::{self, caption, title},
    chrome::{dialog_host, empty_view, section_label},
    palette_colors::Palette,
};
use wfdiag_app::domain::processes::{
    Review, Stage,
    core::{self, Column, Edit, Operation, Priority, Scope},
};
use windows_reactor::*;

fn primary(
    p: Palette,
    vc: &mut ViewContext<WfdiagShell>,
    label: &str,
    action: Ui,
    enabled: bool,
) -> View {
    Button::new()
        .tone(p, Tone::Primary)
        .is_enabled(enabled)
        .automation_name(label)
        .content(label.to_string())
        .on_click(click(vc, action))
        .into()
}
impl Desk {
    fn columns(&self, p: Palette, vc: &mut ViewContext<WfdiagShell>) -> Vec<View> {
        let layout = self.settings.current();
        let mut rows=vec![
            caption(p,"Choose visible columns for this view. Move them left or right and adjust their width. Process stays first.").into(),
            button(p,vc,"Restore default columns",Ui::ResetColumns)
        ];
        let all = layout.columns.iter().map(|s| s.column).chain(
            Column::ALL
                .iter()
                .copied()
                .filter(|c| layout.position(*c).is_none()),
        );
        for c in all {
            let index = layout.position(c);
            let active = index.is_some();
            let mut items = vec![
                CheckBox::new()
                    .content(c.label())
                    .automation_name(format!("Show {}", c.label()))
                    .is_checked(active)
                    .is_enabled(c != Column::Name)
                    .on_click(click(vc, Ui::Column(c, Edit::Show(!active))))
                    .into(),
            ];
            if let Some(i) = index {
                let width = layout.columns[i].width;
                for (j, (label, name, op, enabled)) in [
                    ("←", "Move left", Edit::Earlier, i > 1),
                    (
                        "→",
                        "Move right",
                        Edit::Later,
                        i > 0 && i + 1 < layout.columns.len(),
                    ),
                    (
                        "−",
                        "Narrow",
                        Edit::Resize(width.saturating_sub(20)),
                        width > c.min(),
                    ),
                    (
                        "+",
                        "Widen",
                        Edit::Resize(width.saturating_add(20)),
                        width < 640,
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    items.push(
                        Button::new()
                            .tone(p, Tone::Secondary)
                            .grid_column(j as i32 + 1)
                            .width(32.)
                            .padding(Thickness::uniform(1.))
                            .is_enabled(enabled)
                            .content(label)
                            .automation_name(format!("{name} {}", c.label()))
                            .on_click(click(vc, Ui::Column(c, op)))
                            .into(),
                    );
                }
                items.push(
                    caption(p, width.to_string())
                        .grid_column(5)
                        .vertical_alignment(VerticalAlignment::Center)
                        .into(),
                );
            }
            rows.push(
                Grid::new()
                    .column_spacing(5.)
                    .columns([
                        GridLength::Star(1.),
                        GridLength::Pixel(32.),
                        GridLength::Pixel(32.),
                        GridLength::Pixel(32.),
                        GridLength::Pixel(32.),
                        GridLength::Pixel(35.),
                    ])
                    .children(items)
                    .into(),
            );
        }
        rows
    }
    fn prepare(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        scope: Scope,
    ) -> Vec<View> {
        let p = env.palette;
        let current = self.selection.selected;
        let mut rows = vec![];
        if let Some(label) = self.workspace.busy {
            rows.push(caption(p, label).into());
            if let Some((done, total)) = self.workspace.progress {
                rows.push(caption(p, format!("{done} of {total} processed")).into());
                if total > 0 {
                    rows.push(cards::bar(p, done as f64 * 100. / total as f64, p.series));
                }
            }
            rows.push(button(p, vc, "Stop remaining", Ui::Cancel));
            return rows;
        }
        if let Some(review) = &self.workspace.review {
            return self.review(p, vc, review);
        }
        if let Some(key) = current
            && scope != Scope::Tagged
            && let Some(r) = self.workspace.frame.data.get(key)
        {
            rows.push(title(p, format!("{} · PID {}", r.sample.name.text, key.pid)).into());
        }
        rows.push(caption(p,match scope{
            Scope::Single=>"Applies to this process lifetime only.",
            Scope::Tagged=>"Includes all tagged processes, even those outside the current filter.",
            Scope::Tree=>"Includes the selected process and its verified descendants, including filtered and collapsed branches. A review freezes the list.",
        }).into());
        let single = self
            .workspace
            .frame
            .inspection
            .as_ref()
            .filter(|i| scope == Scope::Single && Some(i.key) == current);
        let admin_label = if self.workspace.admin {
            "Leave administrator mode"
        } else {
            "Administrator mode…"
        };
        if let Some(reason) = single.and_then(|i| i.access.exclusion(self.workspace.admin)) {
            rows.push(caption(p, reason).foreground(p.warn).into());
            if single.is_some_and(|i| i.access == core::Access::OtherUser) {
                rows.push(button(p, vc, admin_label, Ui::Admin));
            }
            return rows;
        }
        if scope == Scope::Single && current.is_none() {
            rows.push(
                caption(p, "The selected process ended.")
                    .foreground(p.warn)
                    .into(),
            );
            return rows;
        }
        rows.push(section_label(p, "Application").into());
        if single.is_some_and(|i| !i.can_close) {
            rows.push(caption(p,"No app window is available for a normal close. Force end can lose unsaved work.").into());
        } else {
            rows.push(
                caption(
                    p,
                    "Try Close app first to give each app a chance to save work.",
                )
                .into(),
            );
        }
        let mut choice = |op: Operation| {
            let danger = op == Operation::ForceEnd;
            let picked = self.configured == Some(op);
            Button::new()
                .tone(
                    p,
                    if danger {
                        Tone::Danger
                    } else {
                        Tone::Secondary
                    },
                )
                .is_enabled(op != Operation::Close || single.is_none_or(|i| i.can_close))
                .automation_name(op.label())
                .background(if picked { p.selected } else { p.card })
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .content(caption(p, op.label()).foreground(if danger { p.err } else { p.text }))
                .on_click(click(vc, Ui::Configure(op)))
                .into()
        };
        rows.push(choice(Operation::Close));
        rows.push(cards::grid(
            vec![choice(Operation::Suspend), choice(Operation::Resume)],
            2,
        ));
        let mut performance = vec![cards::grid(
            vec![
                choice(Operation::Efficiency(true)),
                choice(Operation::Efficiency(false)),
            ],
            2,
        )];
        let force: View = choice(Operation::ForceEnd);
        performance.push(section_label(p, "Priority").into());
        let classes = Priority::ALL
            .into_iter()
            .filter(|v| {
                *v != Priority::Realtime || (self.workspace.admin && scope == Scope::Single)
            })
            .collect::<Vec<_>>();
        let index = classes
            .iter()
            .position(|&v| self.configured == Some(Operation::Priority(v)))
            .map_or(0, |i| i + 1);
        let labels = std::iter::once("Choose priority…".to_string())
            .chain(classes.iter().map(|v| v.label().to_string()))
            .collect::<Vec<_>>();
        performance.push(
            ComboBox::new()
                .items_source(labels)
                .selected_index(Some(index))
                .automation_name("Set process priority")
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .on_selection_changed(vc.callback(move |s: Option<usize>| {
                    msg(s
                        .filter(|&i| i != index)
                        .and_then(|i| i.checked_sub(1))
                        .and_then(|i| classes.get(i))
                        .map_or(Ui::Noop, |&v| Ui::Configure(Operation::Priority(v))))
                }))
                .into(),
        );
        if let Some((group, mask, available)) = self
            .workspace
            .frame
            .inspection
            .as_ref()
            .filter(|i| Some(i.key) == current)
            .and_then(|i| i.affinity)
            .or_else(|| {
                if scope == Scope::Tagged
                    && (1..=64).contains(&self.workspace.frame.data.processors)
                {
                    let all = u64::MAX >> (64 - self.workspace.frame.data.processors);
                    Some((0, all, all))
                } else {
                    None
                }
            })
        {
            let selected = if let Some(Operation::Affinity { group: g, mask: m }) = self.configured
                && g == group
            {
                m
            } else {
                mask
            };
            let mut controls = vec![button(
                p,
                vc,
                "Use all available processors",
                Ui::Configure(Operation::Affinity {
                    group,
                    mask: available,
                }),
            )];
            let mut boxes = vec![];
            for n in 0..64 {
                let bit = 1u64 << n;
                if available & bit != 0 {
                    boxes.push(
                        CheckBox::new()
                            .is_checked(selected & bit != 0)
                            .content(format!("CPU {n}"))
                            .automation_name(format!("Use logical processor {n}"))
                            .on_click(click(
                                vc,
                                Ui::Configure(Operation::Affinity {
                                    group,
                                    mask: selected ^ bit,
                                }),
                            ))
                            .into(),
                    );
                }
            }
            controls.push(cards::grid(boxes, 3));
            performance.push(
                Expander::new()
                    .header(caption(p, format!("CPU affinity · group {group}")))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .content(StackPanel::new().spacing(5.).children(controls))
                    .into(),
            );
        } else {
            performance.push(
                caption(
                    p,
                    "CPU affinity unavailable for this target or processor group.",
                )
                .into(),
            );
        }
        rows.push(
            Expander::new()
                .header("Performance controls")
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .content(StackPanel::new().spacing(7.).children(performance))
                .into(),
        );
        rows.push(button(p, vc, admin_label, Ui::Admin));
        rows.push(
            Expander::new()
                .header(caption(p, "Force end").foreground(p.err))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .content(StackPanel::new().spacing(6.).children((
                    caption(p, "Ending an app immediately can discard unsaved work."),
                    force,
                )))
                .into(),
        );
        if let Some(op) = self.configured {
            rows.push(title(p, op.description()).into());
            rows.push(caption(p, op.warning()).foreground(p.warn).into());
        }
        rows.push(primary(
            p,
            vc,
            "Review change",
            Ui::Submit,
            self.configured.is_some()
                && !matches!(self.configured, Some(Operation::Affinity { mask: 0, .. })),
        ));
        rows
    }
    fn review(&self, p: Palette, vc: &mut ViewContext<WfdiagShell>, review: &Review) -> Vec<View> {
        let mut views=vec![title(p,review.label()).into(),caption(p,review.operation.warning()).foreground(p.warn).into(),
            caption(p,"Valid once for 60 seconds. Excluded, changed and exited processes are skipped. New descendants will not be added.").into()];
        let rows = review.rows.clone();
        let targets = VirtualSource::new(self.modal, rows.len(), Key::from, move |i| {
            let decision = &rows[i];
            let r = &decision.target;
            let hidden = if r.hidden {
                " · outside current view"
            } else {
                ""
            };
            let state = match &decision.before {
                Ok(o) => format!(
                    "Eligible · {} · {}",
                    if o.access == core::Access::OtherUser {
                        "Another user"
                    } else {
                        "Your app"
                    },
                    o.state.label()
                ),
                Err(reason) => format!("Excluded · {}", reason.label()),
            };
            Border::new().padding(Thickness::xy(4., 6.)).content(
                StackPanel::new().spacing(2.).children((
                    caption(p, format!("{} · PID {}{hidden}", r.name, r.key.pid))
                        .foreground(p.text),
                    caption(p, state).foreground(if decision.before.is_ok() {
                        p.secondary
                    } else {
                        p.warn
                    }),
                )),
            )
        });
        views.push(
            ScrollView::new()
                .height((review.rows.len() as f64 * 70.).clamp(76., 215.))
                .content_orientation(ScrollingContentOrientation::Vertical)
                .content(ItemsRepeater::new().virtual_source(targets))
                .into(),
        );
        let label = match (review.stage, review.operation) {
            (Stage::Review, op) if op.extra_confirmation() => "Continue to confirmation",
            (Stage::Confirm, Operation::ForceEnd) => "Force end permanently",
            (Stage::Confirm, _) => "Set Realtime priority",
            _ => "Apply reviewed change",
        };
        views.push(primary(
            p,
            vc,
            label,
            Ui::Approve(review.id.clone(), review.stage),
            review.eligible > 0 && self.workspace.busy.is_none(),
        ));
        views
    }
    fn receipt(&self, p: Palette, vc: &mut ViewContext<WfdiagShell>) -> Vec<View> {
        let Some(run) = &self.workspace.result else {
            return vec![];
        };
        let mut rows = vec![
            title(p, run.review.operation.description()).into(),
            caption(
                p,
                format!(
                    "{} of {} targets verified",
                    run.verified(),
                    run.review.rows.len()
                ),
            )
            .into(),
        ];
        if let Some(before) = &self.workspace.before {
            rows.push(section_label(p, "Observed resources · same lifetimes").into());
            let peak = before
                .bytes
                .max(self.workspace.after.as_ref().map_or(0, |r| r.bytes));
            for (label, value) in [
                ("Before", Some(before)),
                ("After", self.workspace.after.as_ref()),
            ] {
                if let Some(sample) = value {
                    let when = wfdiag_app::domain::telemetry::time(sample.at_ms / 1000);
                    rows.push(
                        caption(
                            p,
                            format!(
                                "{label} · {when}.{:03} UTC · {} present",
                                sample.at_ms.rem_euclid(1000),
                                sample.present
                            ),
                        )
                        .foreground(p.text)
                        .into(),
                    );
                    if sample.present > 0 {
                        rows.push(
                            caption(
                                p,
                                format!(
                                    "Working sets · {} · {} B",
                                    core::bytes(sample.bytes),
                                    sample.bytes
                                ),
                            )
                            .is_text_selection_enabled(true)
                            .into(),
                        );
                        if let Some(share) = core::share(sample.bytes, peak) {
                            rows.push(cards::bar(p, share, p.series));
                        }
                    }
                    if sample.awaiting_cpu {
                        rows.push(caption(p,"CPU needs one full interval after the change. If paused, refresh once more.").into());
                    }
                    if let Some(cpu) = sample.cpu {
                        rows.push(caption(p, format!("CPU · {cpu:.2}%")).into());
                        rows.push(cards::bar(p, cpu, p.accent));
                    }
                } else {
                    rows.push(caption(p, "Waiting for a fresh process capture.").into());
                }
            }
            rows.push(caption(p,"Other activity may affect these readings. Ended processes do not supply a zero sample.").into());
        }
        let run = run.clone();
        let count = run.outcomes.len();
        let items = VirtualSource::new(self.modal, count, Key::from, move |i| {
            let row = &run.review.rows[i];
            let outcome = &run.outcomes[i];
            let name = format!("{} · PID {}", row.target.name, row.target.key.pid);
            let before = row
                .before
                .as_ref()
                .map_or_else(|_| String::new(), |s| format!("{} → ", s.state.label()));
            StackPanel::new()
                .spacing(3.)
                .margin(Thickness::xy(0., 5.))
                .children((
                    caption(p, name).foreground(p.text),
                    caption(p, format!("{before}{}", outcome.detail())).foreground(
                        if matches!(outcome, wfdiag_app::domain::processes::Outcome::Verified(_)) {
                            p.ok
                        } else {
                            p.warn
                        },
                    ),
                ))
        });
        rows.push(
            ScrollView::new()
                .height((count as f64 * 68.).clamp(78., 210.))
                .content(ItemsRepeater::new().virtual_source(items))
                .into(),
        );
        rows.push(button(p, vc, "Dismiss result", Ui::ClearReceipt));
        rows
    }
    pub(crate) fn dialog(
        &self,
        env: &ShellEnv<'_>,
        vc: &mut ViewContext<WfdiagShell>,
        available: bool,
    ) -> View {
        let p = env.palette;
        let (heading, mut body) = match self.menu {
            None => ("", vec![]),
            Some(Panel::Columns) => ("Process columns", self.columns(p, vc)),
            Some(Panel::Manage(scope)) => {
                let text = if self
                    .workspace
                    .review
                    .as_ref()
                    .is_some_and(|r| r.stage == Stage::Confirm)
                {
                    "Confirm high-risk change"
                } else {
                    "Manage processes"
                };
                (text, self.prepare(env, vc, scope))
            }
            Some(Panel::Receipt) => ("Action results", self.receipt(p, vc)),
            Some(Panel::Admin) => {
                let (description, action) = if self.workspace.admin {
                    (
                        "Return to managing only your own interactive apps.",
                        "Leave administrator mode",
                    )
                } else if env.is_admin {
                    (
                        "Allow reviewed changes to eligible apps owned by other users for this instance. Critical processes and services remain protected. Private details remain limited to your own session.",
                        "Enable administrator mode",
                    )
                } else {
                    (
                        "Reopen WFDiag as administrator, then enable administrator mode in Processes. Unsaved results will be lost. No action or selection will be transferred.",
                        "Reopen as administrator",
                    )
                };
                (
                    "Process permissions",
                    vec![
                        caption(p, description).into(),
                        primary(p, vc, action, Ui::AdminChoice, true),
                    ],
                )
            }
            Some(Panel::Exit(route)) => {
                let busy = self.workspace.busy.is_some();
                let parked = self.workspace.suspended.clone();
                let keys: Vec<_> = parked.iter().map(|r| r.key).collect();
                let mut entries = Vec::new();
                if !keys.is_empty() {
                    entries.push(caption(p,"WFDiag suspended these apps. Leaving them suspended can keep them from responding after WFDiag exits.").into());
                    let source =
                        VirtualSource::new(self.revision, parked.len(), Key::from, move |index| {
                            let r = &parked[index];
                            caption(p, format!("{} · PID {}", r.name, r.key.pid)).foreground(p.text)
                        });
                    entries.push(
                        ScrollView::new()
                            .max_height(165.)
                            .content(ItemsRepeater::new().virtual_source(source))
                            .into(),
                    );
                } else if !busy {
                    entries
                        .push(caption(p, "There are no remaining suspended applications.").into());
                }
                if busy {
                    entries.push(
                        caption(
                            p,
                            "Wait for the current operation or stop remaining changes.",
                        )
                        .into(),
                    );
                    entries.push(button(p, vc, "Stop remaining", Ui::Cancel));
                }
                let label = if route == Exit::Elevate {
                    "Resume and restart"
                } else {
                    "Resume and exit"
                };
                if !self.workspace.suspended.is_empty() {
                    entries.push(primary(p, vc, label, Ui::ResumeExit(keys.clone()), !busy));
                }
                entries.push(primary(
                    p,
                    vc,
                    if self.workspace.suspended.is_empty() {
                        "Continue"
                    } else {
                        "Leave suspended"
                    },
                    Ui::LeaveSuspended(keys),
                    !busy,
                ));
                ("Review before leaving", entries)
            }
        };
        if let Some(error) = self.error.as_ref().or(self.workspace.error.as_ref()) {
            body.push(caption(p, error).foreground(p.warn).into());
        }
        let content: View = if self.menu.is_some() {
            ScrollViewer::new()
                .max_height((env.window_size.height - 225.).clamp(195., 570.))
                .content(StackPanel::new().max_width(510.).spacing(9.).children(body))
                .into()
        } else {
            empty_view()
        };
        let epoch = self.modal;
        dialog_host(
            ContentDialog::new()
                .title(heading)
                .is_open(self.modal_open() && available)
                .close_button_text(
                    if matches!(self.menu, Some(Panel::Columns | Panel::Receipt)) {
                        "Close"
                    } else if self.workspace.progress.is_some()
                        && matches!(self.menu, Some(Panel::Manage(_)))
                    {
                        "Hide progress"
                    } else {
                        "Cancel"
                    },
                )
                .on_closed(vc.callback(move |_| msg(Ui::Hide(epoch))))
                .content(content),
        )
    }
}
