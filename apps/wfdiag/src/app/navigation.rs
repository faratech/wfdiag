//! A small stack of local display destinations. No command, approval,
//! recorder permission, conversation text or diagnostic body is retained.
//! New committed evidence invalidates the trail in snapshot synchronization.
#![deny(unsafe_code)]

use super::{
    WfdiagShell, message::Message, native_msg::NativeMsg, shell_msg::ShellMsg, state::Page,
};
use crate::screens::diagnostics::state::{DiagnosticsMsg, GuideTab};
use crate::screens::monitor::state::MonitorMsg;
use std::{cell::Cell, rc::Rc};
use wfdiag_app::domain::navigation::BackStack;
use wfdiag_app::domain::navigation::Panel;
use wfdiag_app::domain::telemetry::{Cursor, Metric};
use wfdiag_native_issues::guidance::Area;
use windows_reactor::{Border, Expander, View};
use windows_reactor::{Button, ComponentContext, ElementRef, ScrollView, ViewContext};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Anchor {
    #[default]
    Rail,
    Directory,
    Section(GuideTab),
    Area(Area),
    Volume,
    Metric(Metric),
    Task(String),
    Favorite,
    Connections,
}

#[derive(Default)]
pub(crate) struct Navigator {
    trail: BackStack<Destination>,
    pub(crate) page_scroll: ElementRef<ScrollView>,
    offset: Rc<Cell<f64>>,
    restore_offset: f64,
    revision: u64,
    pub(crate) target: Anchor,
    pub(crate) panel: Option<Panel>,
    pub(crate) panel_focus: ElementRef<Border>,
    pub(crate) arrival: u64,
    pub(crate) focus: ElementRef<Button>,
    pub(crate) rail: ElementRef<Button>,
    /// The person closed "Scan details"; it starts open otherwise, so the
    /// scan's facts are not a drill-down.
    pub(crate) scan_closed: bool,
}

pub(super) struct Destination {
    offset: f64,
    page: Page,
    tab: GuideTab,
    panel: Option<Panel>,
    item: Option<String>,
    full_scope: bool,
    scope_category: Option<String>,
    symptom: Option<(wfdiag_native_issues::guidance::SymptomQuery, bool)>,
    recorder: Option<wfdiag_app::domain::recording_link::Recorder>,
    process_tools: Option<wfdiag_app::domain::processes::core::Tools>,
    topic: wfdiag_app::domain::dashboard::Topic,
    selected: Option<String>,
    filters: Option<(String, wfdiag_native_issues::guidance::inspect::Browse)>,
    raw: bool,
    raw_page: usize,
    nested_reading: bool,
    volume: Option<String>,
    scan_volumes: Option<bool>,
    exact: Option<bool>,
    cursor: Option<Cursor>,
    processor: Option<usize>,
    processor_group: usize,
    accelerator: Option<(u64, Option<usize>)>,
    compared: Option<bool>,
    anchor: Anchor,
}

/// Reactor exposes focus references on Border, not on Expander. Keep
/// native expand/collapse semantics and a focusable destination for tools.
pub(crate) struct Disclosure {
    panel: Expander,
    host: Border,
}
impl Disclosure {
    pub(crate) fn content(self, child: impl Into<View>) -> Border {
        self.host.content(self.panel.content(child))
    }
}

impl Navigator {
    pub(crate) fn button(&self, anchor: Anchor) -> Button {
        if self.target == anchor {
            Button::new().element_ref(&self.focus)
        } else {
            Button::new()
        }
    }
    pub(crate) fn back_to_graph(&self) -> bool {
        self.trail
            .back()
            .is_some_and(|item| item.cursor.as_ref().is_some_and(Cursor::pinned))
    }
    pub(crate) fn returning_to_monitor(&self) -> bool {
        self.trail.back().is_some_and(|item| {
            item.page == Page::Monitor && item.panel != Some(Panel::Connections)
        })
    }
    pub(crate) fn can_return(&self) -> bool {
        !self.trail.is_empty()
    }
    /// One consistent disclosure and focus target on every screen.
    pub(crate) fn disclosure(
        &self,
        panel: Panel,
        label: &'static str,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> Disclosure {
        self.disclosure_opened(panel, label, false, vc)
    }

    /// PC health's "Scan details": open unless the person closed it, so the
    /// scan's facts are not a drill-down.
    pub(crate) fn scan_details(&self, vc: &mut ViewContext<WfdiagShell>) -> Disclosure {
        self.disclosure_opened(Panel::Scan, "Scan details", !self.scan_closed, vc)
    }

    fn disclosure_opened(
        &self,
        panel: Panel,
        label: &'static str,
        by_default: bool,
        vc: &mut ViewContext<WfdiagShell>,
    ) -> Disclosure {
        let active = self.panel == Some(panel);
        let open = active || by_default;
        let mut host = Border::new();
        if active {
            host = host
                .is_tab_stop(true)
                .automation_name(label)
                .element_ref(&self.panel_focus);
        }
        Disclosure {
            panel: Expander::new()
                .header(label)
                .automation_name(label)
                .is_expanded(open)
                .on_is_expanded_changed(
                    vc.callback(move |open| Message::Shell(ShellMsg::Panel(panel, open))),
                )
                .horizontal_alignment(windows_reactor::HorizontalAlignment::Stretch)
                .horizontal_content_alignment(windows_reactor::HorizontalAlignment::Stretch),
            host,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.panel = None;
        self.target = Anchor::Rail;
        self.trail.clear();
    }
    fn push(&mut self, prior: Destination) {
        self.offset.set(0.);
        self.trail.push(prior);
    }

    /// Remember only presentation position. Rebinding on a different
    /// visit cancels the old observation. Scrolling never causes a redraw.
    pub(super) fn observe(
        &self,
        context: &mut ViewContext<WfdiagShell>,
        route: String,
        visible: bool,
    ) {
        let offset = self.offset.clone();
        let page = self.page_scroll.clone();
        context.use_effect("page-position", (route, visible), move || {
            offset.set(0.);
            if !visible {
                return None;
            }
            let observer = page.observe_view(move |metrics| {
                if metrics.viewport_height > 0. && metrics.vertical_offset.is_finite() {
                    offset.set(metrics.vertical_offset.max(0.));
                }
            });
            Some(Box::new(move || drop(observer)))
        });
    }
    /// Focus exactly once, after reconciliation. In particular, new samples
    /// never pull keyboard focus back to a selected graph or drive.
    pub(super) fn restore_focus(
        &self,
        context: &mut ViewContext<WfdiagShell>,
        directory: &ElementRef<Button>,
    ) {
        let revision = self.revision;
        let rail = self.rail.clone();
        let scroll = self.page_scroll.clone();
        let position = self.restore_offset;
        let target = if self.target == Anchor::Directory {
            directory.clone()
        } else {
            self.focus.clone()
        };
        let use_rail = matches!(self.target, Anchor::Rail);
        context.use_effect("destination-return", revision, move || {
            if revision != 0 {
                let _ = scroll.request_scroll_to(0., position, false, |_| {});
                let fallback = rail.clone();
                if use_rail
                    || !target.request_focus_result(move |result| {
                        if !matches!(result, Ok(true)) {
                            let _ = fallback.request_focus();
                        }
                    })
                {
                    let _ = rail.request_focus();
                }
            }
            None
        });
    }
}

impl WfdiagShell {
    pub(super) fn leaving(&self, msg: &Message) -> Option<Destination> {
        // Query edits and highlight changes never leave the underlying
        // page. Do not copy table filters or graph history for every key.
        let directory = matches!(
            msg,
            Message::Palette(crate::dialogs::palette::msg::PaletteMsg::FocusReady { .. })
        ) && self.palette.pending.is_some();
        if self.palette.open
            || (matches!(msg, Message::Palette(_)) && !directory)
            || self.shell.deterministic_visual
            || self.diagnostics.busy()
            || self.monitor.visit.is_some()
            || !matches!(
                msg,
                Message::Shell(
                    ShellMsg::Navigate(_)
                        | ShellMsg::Rail(_)
                        | ShellMsg::ScanDetails
                        | ShellMsg::Performance(_)
                        | ShellMsg::Panel(Panel::Connections, true)
                ) | Message::Native(NativeMsg::GlobalShortcut(_))
                    | Message::Diagnostics(_)
                    | Message::Monitor(MonitorMsg::OpenFavorite)
                    | Message::Ai(
                        crate::screens::ai::state::AiMsg::ExplainLatestScan
                            | crate::screens::ai::state::AiMsg::CaseHelp(_)
                    )
                    | Message::Issues(_)
                    | Message::ActionReview(_)
                    | Message::Palette(_)
                    | Message::History(_)
            )
        {
            return None;
        }
        let page = self.shell.page;
        let tab = self.diagnostics.tab;
        let volume = page == Page::Diagnostics && tab == GuideTab::Area(Area::Storage);
        let graph = page == Page::Monitor
            || page == Page::Diagnostics
                && matches!(
                    tab,
                    GuideTab::Health
                        | GuideTab::Areas
                        | GuideTab::Area(
                            Area::Performance | Area::Storage | Area::Hardware | Area::Network
                        )
                );
        let anchor = match (page, tab, msg) {
            // Back returns to where the person was: the rail. `remember` drops
            // an entry that was already open or is not available.
            (_, _, Message::Shell(ShellMsg::Rail(_))) => Anchor::Rail,
            (
                Page::Diagnostics,
                GuideTab::Start,
                Message::Diagnostics(DiagnosticsMsg::Section(t)),
            ) => Anchor::Section(*t),
            (
                Page::Diagnostics,
                GuideTab::Health | GuideTab::Areas,
                Message::Diagnostics(DiagnosticsMsg::Section(GuideTab::Area(area))),
            ) => Anchor::Area(*area),
            (
                Page::Diagnostics,
                GuideTab::Area(_),
                Message::Diagnostics(
                    DiagnosticsMsg::Inspect(task) | DiagnosticsMsg::OpenReading(task, _),
                ),
            ) => Anchor::Task(task.clone()),
            (
                Page::Diagnostics,
                GuideTab::Health | GuideTab::Areas,
                Message::Monitor(MonitorMsg::OpenFavorite),
            ) => Anchor::Favorite,
            _ if volume => Anchor::Volume,
            (
                Page::Monitor,
                _,
                Message::Shell(
                    ShellMsg::Panel(Panel::Connections, true)
                    | ShellMsg::Performance(wfdiag_app::domain::navigation::PerformanceTab::Network),
                ),
            ) => Anchor::Connections,
            (Page::Monitor, _, _) => Anchor::Metric(
                self.monitor
                    .cursor
                    .metric
                    .unwrap_or(self.shell.settings.display.favorite),
            ),
            _ => Anchor::Rail,
        };
        Some(Destination {
            offset: self.navigator.offset.get(),
            page,
            tab,
            panel: self.navigator.panel,
            item: self.diagnostics.guide_item.clone(),
            full_scope: self.diagnostics.full_scope,
            scope_category: self.diagnostics.scope_category.clone(),
            symptom: (page == Page::Diagnostics && tab == GuideTab::Problems).then(|| {
                (
                    self.diagnostics.symptom_query.clone(),
                    self.diagnostics.all_problems,
                )
            }),
            recorder: self.monitor.recorder,
            process_tools: self.processes.tools,
            topic: self.diagnostics.topic,
            anchor: if directory { Anchor::Directory } else { anchor },
            raw: self.diagnostics.raw_output,
            raw_page: self.diagnostics.raw_page,
            nested_reading: page == Page::Diagnostics
                && tab == GuideTab::Details
                && matches!(msg, Message::Diagnostics(DiagnosticsMsg::OpenReading(..))),
            filters: (page == Page::Diagnostics && tab == GuideTab::Details).then(|| {
                let mut state = self.diagnostics.inspection.clone();
                state.conceal();
                (self.diagnostics.filter.clone(), state)
            }),
            selected: if page == Page::Diagnostics && tab == GuideTab::Details {
                self.diagnostics.selected_task_id.clone()
            } else {
                None
            },
            volume: self.monitor.selected_volume.clone(),
            scan_volumes: self.monitor.scan_volumes,
            exact: self.monitor.exact_volume,
            cursor: graph.then(|| self.monitor.cursor.clone()),
            processor: self.monitor.selected_processor,
            processor_group: self.monitor.processor_group,
            accelerator: self.monitor.accelerator,
            compared: self.monitor.compare_graphs,
        })
    }

    pub(super) fn remember(&mut self, previous: Destination) {
        if self.monitor.visit.is_some() || self.diagnostics.busy() {
            return;
        }
        if previous.page == self.shell.page {
            let from_tools = previous.anchor == Anchor::Directory;
            let new_screen = match previous.page {
                Page::Diagnostics => {
                    previous.tab != self.diagnostics.tab
                        || previous.topic != self.diagnostics.topic
                        || previous.item != self.diagnostics.guide_item
                        || previous.nested_reading
                        || from_tools
                            && (previous.full_scope != self.diagnostics.full_scope
                                || previous.symptom.as_ref().is_some_and(|(query, _)| {
                                    query != &self.diagnostics.symptom_query
                                }))
                }
                // Moving between Overview and Network connections is a new
                // screen; picking the tab already open is not.
                Page::Monitor => {
                    previous.panel != self.navigator.panel
                        && (previous.panel == Some(Panel::Connections)
                            || self.navigator.panel == Some(Panel::Connections))
                        || from_tools
                            && (previous.recorder != self.monitor.recorder
                                || previous
                                    .cursor
                                    .as_ref()
                                    .is_some_and(|c| c.metric != self.monitor.cursor.metric))
                }
                Page::Processes => from_tools && previous.process_tools != self.processes.tools,
                _ => false,
            };
            if !new_screen && (!from_tools || previous.panel == self.navigator.panel) {
                return;
            }
        }
        if previous.page == Page::Diagnostics
            && self.shell.page == Page::Diagnostics
            && (previous.tab != self.diagnostics.tab || previous.topic != self.diagnostics.topic)
        {
            self.monitor.cursor.metric = None;
        }
        self.diagnostics.inspection.conceal();
        self.navigator.push(previous);
    }

    pub(super) fn go_back(&mut self, context: &ComponentContext<Self>) {
        if self.blocking_overlay_open() || self.diagnostics.busy() || self.monitor.visit.is_some() {
            return;
        }
        let Some(destination) = self.navigator.trail.pop_back() else {
            return;
        };
        if destination.page == Page::Diagnostics {
            self.diagnostics.tab = destination.tab;
            self.diagnostics.guide_item = destination.item;
            self.diagnostics.full_scope = destination.full_scope;
            self.diagnostics.scope_category = destination.scope_category;
            if let Some((query, all)) = destination.symptom {
                self.diagnostics.symptom_query = query;
                self.diagnostics.all_problems = all;
            }
            self.diagnostics.topic = destination.topic;
            if destination.tab == GuideTab::Details {
                if let Some((filter, inspection)) = destination.filters {
                    self.diagnostics.filter = filter;
                    self.diagnostics.inspection = inspection;
                }
                self.diagnostics.selected_task_id = destination.selected;
                self.diagnostics.raw_output = destination.raw;
                self.diagnostics.raw_page = destination.raw_page;
            }
            if destination.tab == GuideTab::Area(Area::Storage) {
                self.monitor.selected_volume = destination.volume;
                self.monitor.scan_volumes = destination.scan_volumes;
                self.monitor.exact_volume = destination.exact;
            }
        }
        if matches!(
            destination.page,
            Page::History | Page::Monitor | Page::Processes
        ) {
            self.navigate_to_page(destination.page, context);
        } else {
            self.transition_to_page(destination.page);
        }
        if destination.page == Page::Processes && self.processes.tools != destination.process_tools
        {
            self.route_processes(
                crate::screens::processes::state::ProcessesMsg::Reveal(destination.process_tools),
                context,
            );
        }
        if destination.page == Page::Monitor && self.monitor.visit.is_none() {
            self.monitor.recorder = destination.recorder;
        }
        if let Some(cursor) = destination.cursor {
            self.monitor.cursor = cursor;
            self.monitor.selected_processor = destination.processor;
            self.monitor.processor_group = destination.processor_group;
            self.monitor.accelerator = destination.accelerator;
            self.monitor.compare_graphs = destination.compared;
        }
        self.navigator.panel = destination.panel;
        self.navigator.restore_offset = destination.offset;
        self.navigator.target = destination.anchor;
        self.navigator.revision = self.navigator.revision.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn returning_never_keeps_an_unbounded_number_of_sources() {
        let mut navigator = Navigator::default();
        for n in 0..32 {
            navigator.push(Destination {
                offset: 0.,
                page: Page::Diagnostics,
                tab: GuideTab::Details,
                panel: None,
                item: None,
                full_scope: false,
                scope_category: None,
                symptom: None,
                recorder: None,
                process_tools: None,
                topic: Default::default(),
                selected: Some(n.to_string()),
                raw: false,
                raw_page: 0,
                nested_reading: false,
                filters: None,
                volume: None,
                scan_volumes: None,
                exact: None,
                cursor: None,
                processor: None,
                processor_group: 0,
                accelerator: None,
                compared: None,
                anchor: Anchor::Rail,
            });
        }
        assert_eq!(navigator.trail.len(), 16);
        assert_eq!(
            navigator.trail.pop_back().unwrap().selected.as_deref(),
            Some("31")
        );
        navigator.clear();
        assert!(!navigator.can_return());
    }
}
