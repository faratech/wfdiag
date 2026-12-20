//! Process workspace navigation. Enumeration, authorization and verification
//! are owned by the app service, including during a relaunch or shutdown.
#![deny(unsafe_code)]
use super::state::{Desk, Exit, Panel, Ui};
use crate::app::{screen::ScreenCx, state::Page};
use std::sync::Arc;
use wfdiag_app::{
    AppCommand,
    domain::{
        process_timeline::{History, Rankings},
        processes::{
            Command, Notice, Workspace,
            core::{
                self, Column, Demand, Intent, Key, Mode, Need, Operation, Query, Scale, Scope,
                Selection,
            },
        },
    },
};
impl Desk {
    pub(crate) fn open(&mut self, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual || cx.shell.page != Page::Processes {
            return;
        }
        if !self.initialized {
            self.settings = cx.shell.settings.processes.clone();
            self.settings.normalize();
            self.initialized = true;
        }
        self.apply_shortcut();
        self.send_view(cx);
    }
    pub(super) fn apply_shortcut(&mut self) {
        if let Some(col) = self.issue_sort.take() {
            self.query = Query::default();
            self.tools = None;
            self.settings.mode = Mode::List;
            self.settings.list.sort = col;
            self.settings.list.descending = !col.text();
            self.settings.list.normalize();
            self.selection = Selection::default();
            self.top();
        }
    }
    pub(crate) fn focus(&mut self, key: wfdiag_app::ports::monitor::ProcessSortKey) {
        use wfdiag_app::ports::monitor::ProcessSortKey;
        self.issue_sort = Some(match key {
            ProcessSortKey::MemoryMb | ProcessSortKey::MemoryPercent => Column::Memory,
            _ => Column::Cpu,
        });
    }
    pub(crate) fn leave(&mut self) {
        self.local = None;
        self.field = None;
        self.trace = History::default();
        self.pending_exit = None;
        self.menu = None;
        self.configured = None;
        self.error = None;
    }
    pub(crate) fn clear_pins(&mut self) {
        self.ranks = Rankings::default();
    }
    pub(crate) fn sync(&mut self, workspace: &Workspace) {
        let frame = &workspace.frame;
        let old = &self.workspace.frame;
        if !Arc::ptr_eq(&old.list, &frame.list) || !Arc::ptr_eq(&old.data, &frame.data) {
            if !frame.same_order(old) {
                self.revision = self.revision.wrapping_add(1);
            }
            if frame.current() {
                self.selection.reconcile(&frame.data);
                self.query.collapsed = self.selection.collapsed.clone();
                if !Arc::ptr_eq(&old.data, &frame.data) || old.pending {
                    self.ranks.record(frame);
                    self.scale = Scale::from_inventory(&frame.data);
                }
                self.trace.observe(frame, self.selection.selected);
                if let Some(k) = self
                    .jump
                    .take()
                    .or(self.selection.selected.filter(|_| self.selection.follow))
                    && let Some(i) = frame.list.position(&frame.data, k)
                {
                    self.ensure(i);
                }
            }
        }
        if !frame.current()
            || self.local.as_ref().is_some_and(|r| {
                Some(r.key) != self.selection.selected || workspace.local_subject != Some(r.key)
            })
        {
            self.local = None;
            self.field = None;
        }
        if matches!(self.menu, Some(Panel::Manage(_))) && workspace.busy.is_none() {
            if workspace.result.as_ref().is_some_and(|run| {
                self.workspace
                    .result
                    .as_ref()
                    .is_none_or(|prev| !Arc::ptr_eq(run, prev))
            }) {
                self.panel(Panel::Receipt);
            } else if self.workspace.review.is_some() && workspace.review.is_none() {
                self.menu = None;
            }
        }
        self.workspace.clone_from(workspace);
    }
    pub(crate) fn notice(&mut self, n: &Notice) {
        match n {
            Notice::Local(local)
                if self.selection.selected == Some(local.key)
                    && self.workspace.local_subject == Some(local.key)
                    && self.workspace.frame.current() =>
            {
                self.local = Some(local.clone());
                self.field = None;
            }
            Notice::Concealed | Notice::Expired => {
                self.local = None;
                self.field = None;
            }
            Notice::ExitReady(false) => {
                self.pending_exit = None;
            }
            _ => {}
        }
    }
    fn send(&mut self, cx: &mut ScreenCx<'_>, op: Command) -> bool {
        if cx.shell.deterministic_visual {
            return false;
        }
        let result = cx.dispatch(AppCommand::Processes(op));
        if let Some(r) = result.rejection() {
            self.error = Some(crate::app::policy::rejection_text(r));
            cx.report_rejection(&result);
        }
        result.is_accepted()
    }
    fn send_view(&mut self, cx: &mut ScreenCx<'_>) {
        if cx.shell.page != Page::Processes || cx.shell.deterministic_visual {
            return;
        }
        let layout = self.settings.current();
        self.query.mode = self.settings.mode;
        self.query.sort = layout.sort;
        self.query.descending = layout.descending;
        self.query.collapsed = self.selection.collapsed.clone();
        let mut columns = layout
            .columns
            .iter()
            .fold(Need::NONE, |n, s| n | s.column.needs());
        if self.leader.needs().has(Need::ADAPTERS) {
            columns = columns | self.leader.needs();
        }
        let d = Demand {
            query: self.query.clone(),
            speed: self.settings.speed,
            visible: self.viewport.get().buffered(),
            columns,
            selected: self.selection.selected,
            paused: cx.user_paused(),
        };
        self.send(cx, Command::View(Box::new(d)));
    }
    fn persist(&mut self, cx: &mut ScreenCx<'_>) {
        // A field-wise edit of the process preferences only: the table's copy
        // of the settings must not write back another group from an older state.
        let before = cx.shell.settings.clone();
        let mut after = before.clone();
        let mut preferences = self.settings.clone();
        preferences.normalize();
        after.processes = preferences;
        let outcome = cx.dispatch(AppCommand::UpdateSetting(
            wfdiag_native_settings::SettingsUpdate::Edit {
                before: Box::new(before),
                after: Box::new(after),
            },
        ));
        cx.report_rejection(&outcome);
        self.send_view(cx);
    }
    fn top(&self) {
        let _ = self.scroll.request_scroll_to(0., 0., false, |_| {});
    }
    fn ensure(&self, i: usize) {
        let v = self.viewport.get();
        let first = v.ensure(i);
        if first != v.first {
            let _ = self.scroll.request_scroll_to(
                self.offset.get(),
                first as f64 * self.row_height.get(),
                false,
                |_| {},
            );
        }
    }
    fn conceal(&mut self, cx: &mut ScreenCx<'_>) {
        self.local = None;
        self.field = None;
        self.send(cx, Command::Conceal);
    }
    fn select(&mut self, key: Option<Key>, cx: &mut ScreenCx<'_>) {
        if key.is_some_and(|k| self.workspace.frame.data.index(k).is_none()) {
            return;
        }
        self.conceal(cx);
        if key != self.selection.selected {
            self.focus.origin = key.or(self.selection.selected);
            self.focus.revision = self.focus.revision.wrapping_add(1);
        }
        self.selection.selected = key;
        if key.is_none() {
            self.selection.follow = false;
        }
        self.trace.observe(&self.workspace.frame, key);
        if let Some(key) = key {
            let f = &self.workspace.frame;
            if let Some(i) = f.list.position(&f.data, key) {
                self.ensure(i);
            } else {
                self.query.text.clear();
                self.query.state = None;
                self.query.owner = None;
                let mut p = f.data.index(key).and_then(|i| f.data.parent(i));
                while let Some(i) = p {
                    self.selection.branch(f.data.rows[i].sample.key, false);
                    p = f.data.parent(i);
                }
                self.jump = Some(key);
            }
        }
        self.send_view(cx);
    }
    fn step(&mut self, forward: bool, cx: &mut ScreenCx<'_>) {
        let f = &self.workspace.frame;
        if let Some(key) = f.list.step(&f.data, self.selection.selected, forward) {
            self.select(Some(key), cx);
        }
    }
    pub(super) fn panel(&mut self, p: Panel) {
        self.modal = self.modal.wrapping_add(1);
        self.menu = Some(p);
        self.configured = None;
        self.error = None;
    }
    fn hide(&mut self, cx: &mut ScreenCx<'_>) {
        if self.pending_exit.take().is_some() && self.workspace.busy.is_some() {
            self.send(cx, Command::Cancel);
        }
        if let Some(review) = &self.workspace.review {
            self.send(cx, Command::Discard(review.id.clone()));
        } else if matches!(self.menu, Some(Panel::Manage(_)))
            && self.workspace.busy.is_some()
            && self.workspace.progress.is_none()
        {
            self.send(cx, Command::Cancel);
        }
        self.menu = None;
        self.configured = None;
    }
    fn intent(&self, operation: Operation) -> Option<Intent> {
        let Some(Panel::Manage(scope)) = self.menu else {
            return None;
        };
        let keys = if scope == Scope::Tagged {
            let mut keys = self.selection.tagged.iter().copied().collect::<Vec<_>>();
            keys.sort_unstable();
            keys
        } else {
            vec![self.selection.selected?]
        };
        Some(Intent {
            scope,
            keys,
            operation,
        })
    }
    fn row_menu(&mut self, k: Key, choice: &str, cx: &mut ScreenCx<'_>) {
        if self.workspace.frame.data.get(k).is_none() {
            return;
        }
        match choice {
            "tag" => self.selection.toggle(k),
            "kids" => {
                Arc::make_mut(&mut self.selection.tagged)
                    .extend(self.workspace.frame.data.descendants(&[k]));
            }
            "same" => self.selection.tag_rows(
                &self.workspace.frame.list,
                &self.workspace.frame.data,
                Some(k),
            ),
            "single" | "tree" => {
                self.select(Some(k), cx);
                self.panel(Panel::Manage(if choice == "tree" {
                    Scope::Tree
                } else {
                    Scope::Single
                }));
            }
            "follow" => {
                self.selection.follow = true;
                self.select(Some(k), cx);
            }
            _ => self.select(Some(k), cx),
        }
    }
    pub(crate) fn update(&mut self, action: Ui, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            return;
        }
        let mut save = false;
        self.error = None;
        match action {
            Ui::Noop | Ui::LeaveSuspended(_) => return,
            Ui::Refresh => {
                self.send(cx, Command::Refresh);
                return;
            }
            Ui::Switch(mode) => {
                self.settings.mode = mode;
                self.top();
                save = true;
            }
            Ui::Speed(speed) => {
                self.settings.speed = speed;
                save = true;
            }
            Ui::Sort(c) => {
                self.settings.current_mut().sort_by(c);
                self.top();
                save = true;
            }
            Ui::Column(c, edit) => {
                self.settings.current_mut().edit(c, edit);
                save = true;
            }
            Ui::ResetColumns => {
                *self.settings.current_mut() = core::Layout::for_mode(self.settings.mode);
                save = true;
            }
            Ui::Filter(text) => {
                if self.query.text == text {
                    return;
                }
                self.query.text = text.chars().take(256).collect();
                self.top();
            }
            Ui::Regex => {
                self.query.regex = !self.query.regex;
                self.top();
            }
            Ui::State(state) => {
                self.query.state = state;
                self.top();
            }
            Ui::Tools(panel) => panel.toggle(&mut self.tools, &mut self.query),
            Ui::Reveal(panel) => {
                self.tools = panel;
                self.query.owners = panel == Some(core::Tools::Filters);
            }
            Ui::ClearFilters => {
                self.query.regex = false;
                self.query.text.clear();
                self.query.owner = None;
                self.query.state = None;
                self.top();
            }
            Ui::Owner(owner) => {
                if self.query.owner == owner {
                    return;
                }
                self.query.owner = owner;
                self.top();
            }
            Ui::Select(k) => {
                self.select(k, cx);
                return;
            }
            Ui::Follow => {
                self.selection.follow = !self.selection.follow;
                if self.selection.follow
                    && let Some(key) = self.selection.selected
                {
                    self.select(Some(key), cx);
                    return;
                }
            }
            Ui::Toggle(k) => {
                if self.workspace.frame.data.get(k).is_some() {
                    self.selection.toggle(k);
                }
                return;
            }
            Ui::Step(next) => {
                self.step(next, cx);
                return;
            }
            Ui::Branch(k, collapse) => self.selection.branch(k, collapse),
            Ui::AllBranches(collapse) => {
                self.selection.collapsed = if collapse {
                    Arc::new(
                        self.workspace
                            .frame
                            .data
                            .rows
                            .iter()
                            .filter_map(|r| r.sample.key.known().then_some(r.sample.key))
                            .collect(),
                    )
                } else {
                    Arc::default()
                };
            }
            Ui::Tags(same) => {
                self.selection.tag_rows(
                    &self.workspace.frame.list,
                    &self.workspace.frame.data,
                    if same { self.selection.selected } else { None },
                );
                return;
            }
            Ui::ClearTags => {
                self.selection.tagged = Arc::default();
                return;
            }
            Ui::Viewport(v) => {
                self.viewport.set(v);
                if self.query.required().empty()
                    && self
                        .settings
                        .current()
                        .columns
                        .iter()
                        .all(|s| s.column.needs().empty())
                    && self.leader.needs().empty()
                {
                    return;
                }
            }
            Ui::ShowColumns => {
                self.panel(Panel::Columns);
                return;
            }
            Ui::PickSignal(c) => {
                self.signal = c;
                return;
            }
            Ui::Pin(k, end, at) => {
                self.trace.pin(k, end, at);
                return;
            }
            Ui::ShowManage(scope) => {
                self.conceal(cx);
                self.panel(Panel::Manage(scope));
                return;
            }
            Ui::RowMenu(k, choice) => {
                self.row_menu(k, &choice, cx);
                return;
            }
            Ui::Configure(operation) => {
                self.configured = Some(operation);
                return;
            }
            Ui::Submit => {
                if let Some(intent) = self.configured.and_then(|op| self.intent(op)) {
                    self.send(cx, Command::Prepare(intent));
                } else {
                    self.error = Some("Choose an action and a current selection.".into());
                }
                return;
            }
            Ui::Approve(id, stage) => {
                self.send(cx, Command::Approve(id, stage));
                return;
            }
            Ui::Cancel => {
                self.send(cx, Command::Cancel);
                return;
            }
            Ui::Hide(epoch) => {
                if self.modal == epoch {
                    self.hide(cx);
                }
                return;
            }
            Ui::Receipt => {
                self.panel(Panel::Receipt);
                return;
            }
            Ui::ClearReceipt => {
                self.menu = None;
                self.send(cx, Command::ClearResult);
                return;
            }
            Ui::Admin => {
                self.conceal(cx);
                self.panel(Panel::Admin);
                return;
            }
            Ui::AdminChoice => {
                self.menu = None;
                if cx.shell.is_admin {
                    self.send(cx, Command::Admin(!self.workspace.admin));
                } else {
                    cx.effect(crate::app::screen::Effect::RestartAsAdmin);
                }
                return;
            }
            Ui::ResumeExit(keys) => {
                if let Some(Panel::Exit(which)) = self.menu
                    && self.send(cx, Command::ResumeAndExit(keys))
                {
                    self.pending_exit = Some(which);
                }
                return;
            }
            Ui::Private(key, field) => {
                self.conceal(cx);
                self.send(cx, Command::Reveal(key, field));
                return;
            }
            Ui::ShowField(subject, i) => {
                if self
                    .local
                    .as_ref()
                    .is_some_and(|open| subject.ptr_eq(&Arc::downgrade(open)))
                {
                    self.field = i;
                }
                return;
            }
            Ui::Conceal => {
                self.conceal(cx);
                return;
            }
            Ui::ShowLocation(key) => {
                if self.selection.selected == Some(key)
                    && self.workspace.frame.current()
                    && let Some(path) = self
                        .workspace
                        .frame
                        .inspection
                        .as_ref()
                        .filter(|i| i.key == key)
                        .and_then(|i| i.path.as_deref())
                        .filter(|path| {
                            wfdiag_native_projection::process_identity::reveal_target_is_safe(path)
                        })
                {
                    cx.reveal_in_explorer(path.to_owned());
                }
                return;
            }
            Ui::ToggleOverview => {
                self.overview = !self.overview;
                return;
            }
            Ui::Leaders(col) => {
                self.leader = col;
            }
        }
        if save {
            self.persist(cx);
        } else {
            self.send_view(cx);
        }
    }
    pub(crate) fn modal_open(&self) -> bool {
        self.menu.is_some()
    }
    pub(crate) fn exit_review(&mut self, target: Exit) -> bool {
        if self.exit_accepted {
            self.exit_accepted = false;
            return false;
        }
        if !self.workspace.needs_exit_review() {
            return false;
        }
        if !matches!(self.menu, Some(Panel::Exit(_))) {
            self.panel(Panel::Exit(target));
        }
        true
    }
    pub(crate) fn finish_exit(&mut self, leaving: Option<&[Key]>) -> Option<Exit> {
        let Some(Panel::Exit(target)) = self.menu else {
            return None;
        };
        if self.workspace.busy.is_some() {
            return None;
        }
        if let Some(keys) = leaving {
            if !self.workspace.same_suspended(keys) {
                self.error =
                    Some("The suspended application list changed. Review it again.".into());
                return None;
            }
        } else if self.pending_exit != Some(target) || !self.workspace.suspended.is_empty() {
            return None;
        }
        self.pending_exit = None;
        self.exit_accepted = true;
        self.menu = None;
        Some(target)
    }
}
