//! All tools uses the same projection for clicks, keyboard and rendering.
//! Defer navigation until the native popup releases its owner: another
//! ContentDialog (notably Settings) cannot open while it is closing.
#![deny(unsafe_code)]
use super::msg::{PaletteFocusAction, PaletteMsg};
use crate::app::{WfdiagShell, state::Page};
use crate::platform::{focus, instance};
use crate::screens::{
    diagnostics::state::{DiagnosticsMsg, GuideTab as Tab},
    monitor::state::MonitorMsg,
    processes::state::ProcessesMsg,
};
use wfdiag_app::domain::{
    navigation::Panel,
    processes::core::Tools,
    recording_link::Recorder,
    telemetry::Metric,
    tools::{Availability, Choice, Row, Target},
};
use windows_reactor::*;

impl WfdiagShell {
    pub(crate) fn tool_availability(&self) -> Availability {
        let recording = if self.monitor.performance.recording {
            Some(Recorder::Performance)
        } else if self.monitor.dropout.recording || self.monitor.dropout.review.is_some() {
            Some(Recorder::Connection)
        } else {
            self.monitor
                .visit
                .as_ref()
                .map(wfdiag_app::domain::recording_link::RecordingLink::recorder)
        };
        Availability {
            scanning: self.diagnostics.busy(),
            results: !self.diagnostics.results.is_empty(),
            assessed: self.diagnostics.overview.is_some(),
            has_case: self.diagnostics.active_case().is_some(),
            share: self.export_ready(),
            assistant: self.shell.settings.ai_enabled,
            preview: self.shell.deterministic_visual,
            // The rail collapses by the width the page gets beside a docked
            // assistant panel, the same width the view uses.
            compact_sidebar: crate::app::policy::navigation_rail_forced_collapsed(
                self.shell.page_width(self.shell.accessibility.text_scale),
            ),
            recording,
        }
    }

    pub(crate) fn palette_rows(&self) -> Vec<Row> {
        self.palette.directory.as_ref().map_or_else(Vec::new, |d| {
            self.palette.browser.rows(d, self.tool_availability())
        })
    }

    pub(crate) fn select_tool(&mut self, choice: &Choice, context: &ComponentContext<Self>) {
        if !self.palette.open {
            return;
        }
        let rows = self.palette_rows();
        if let Some(target) = self.palette.browser.select(choice, &rows) {
            self.set_palette_visibility(false, context);
            self.palette.pending = Some(target);
        } else if !matches!(choice, Choice::Open(_)) {
            self.palette.focus_active();
        }
    }

    pub(crate) fn route_palette(&mut self, message: PaletteMsg, context: &ComponentContext<Self>) {
        match message {
            PaletteMsg::Toggle => self.set_palette_visibility(!self.palette.open, context),
            PaletteMsg::Close => self.set_palette_visibility(false, context),
            PaletteMsg::FocusReady { epoch, action } if self.palette.epoch == epoch => {
                self.palette.focus_task = None;
                match action {
                    PaletteFocusAction::FocusQuery if self.palette.open => {
                        let _ = self.palette.query_reference.request_focus();
                    }
                    PaletteFocusAction::RestorePrevious if !self.palette.open => {
                        instance::activate_main_window();
                        if let Some(target) = self.palette.pending.take() {
                            focus::clear_pre_palette_focus();
                            // The update toast and an assistant question sit
                            // beside the page: they do not hold back a tool.
                            if !self.modal_dialog_open() {
                                self.open_tool(target, context);
                            }
                        } else if !focus::restore_pre_palette_focus() {
                            let _ = self.palette.button_reference.request_focus();
                        }
                    }
                    _ => {}
                }
            }
            PaletteMsg::FocusCancelled { epoch } if self.palette.epoch == epoch => {
                self.palette.focus_task = None;
                self.palette.pending = None;
            }
            PaletteMsg::QueryChanged(value) if self.palette.open => {
                self.palette.browser.search(&value);
                self.palette.focus_active();
            }
            PaletteMsg::ActiveChanged(index) if self.palette.open => {
                let rows = self.palette_rows();
                self.palette.browser.point(index, &rows);
            }
            PaletteMsg::CloseFocused(yes) => self.palette.close_focused = yes,
            PaletteMsg::Select(choice) => self.select_tool(&choice, context),
            _ => {}
        }
    }

    fn health_section(&mut self, tab: Tab, context: &ComponentContext<Self>) {
        self.route_diagnostics(DiagnosticsMsg::Section(tab), context);
    }

    /// No dispatch of scans, settings writes, reports or user approvals.
    /// Normal page entry still observes live demand and retires old queries.
    pub(crate) fn open_tool(&mut self, target: Target, context: &ComponentContext<Self>) {
        use Target as T;
        if let Some(reason) = target.unavailable(self.tool_availability()) {
            self.shell.status = reason.to_owned();
            let _ = self.palette.button_reference.request_focus();
            return;
        }
        match target {
            T::Sidebar => {
                let _ = self.palette.sidebar.request_focus();
                return;
            }
            T::Provider(provider) => {
                if let Some(index) = crate::app::policy::provider_setup_index_for_provider(provider)
                {
                    self.open_settings_at(
                        wfdiag_app::domain::navigation::SettingsSection::Providers,
                        Some(index),
                    );
                }
                return;
            }
            T::Settings(section) => return self.open_settings_at(section, None),
            T::About => return self.open_about(),
            T::Shortcuts => {
                self.shortcuts.open = true;
                return;
            }
            _ => {}
        }
        self.navigator.panel = None;
        match target {
            T::Page(page) => self.navigate_to_page(page, context),
            T::AiReport => {
                self.navigate_to_page(Page::Ai, context);
                self.ai.mode = crate::app::state::AiMode::ScanReport;
            }
            T::Progress => self.navigate_to_page(Page::Diagnostics, context),
            T::Quick | T::Full => {
                self.health_section(Tab::Scope, context);
                self.diagnostics.full_scope = target == T::Full;
            }
            T::Check(id) if self.diagnostics.catalog.iter().any(|task| task.id == id) => {
                self.health_section(Tab::Check, context);
                self.diagnostics.guide_item = Some(id);
            }
            T::Utility(id) if self.issues.maintenance.iter().any(|r| r.id == id) => {
                self.health_section(Tab::Maintenance, context);
                self.diagnostics.guide_item = Some(id);
            }
            T::Check(_) | T::Utility(_) => {
                self.shell.status = "This tool is no longer available.".to_owned();
                return;
            }
            T::Guide(symptom) => {
                self.health_section(Tab::Problems, context);
                self.diagnostics.symptom_query =
                    wfdiag_native_issues::guidance::SymptomQuery::new(symptom.guide().label);
            }
            T::Checklist => self.health_section(Tab::Checklist, context),
            T::Problems => self.health_section(Tab::Problems, context),
            T::Applications => self.health_section(Tab::Applications, context),
            T::Maintenance => self.health_section(Tab::Maintenance, context),
            T::Areas => self.health_section(Tab::Areas, context),
            T::Area(area, topic) => {
                self.health_section(Tab::Area(area), context);
                self.diagnostics.topic = topic;
            }
            T::ScanDetails => {
                self.health_section(Tab::Start, context);
                self.navigator.panel = Some(Panel::Scan);
            }
            T::Results => self.health_section(Tab::Details, context),
            T::Coverage => self.health_section(Tab::Coverage, context),
            T::Assessment => self.health_section(Tab::Health, context),
            T::Explanation => self.health_section(Tab::Explanation, context),
            T::Sessions => self.health_section(Tab::Cases, context),
            T::Timeline => self.health_section(Tab::Timeline, context),
            T::Share => self.health_section(Tab::Share, context),
            T::Graph(_) | T::Graphs | T::Recorder(_) | T::Connections | T::System => {
                self.navigate_to_page(Page::Monitor, context);
                match target {
                    T::Recorder(which) => {
                        self.route_monitor(MonitorMsg::RecorderPanel(Some(which)), context)
                    }
                    T::Graph(metric) => {
                        self.route_monitor(MonitorMsg::SelectMetric(metric), context)
                    }
                    T::Graphs => self.navigator.panel = Some(Panel::Graphs),
                    T::Connections => {
                        self.route_monitor(MonitorMsg::SelectMetric(Metric::Network), context);
                        self.navigator.panel = Some(Panel::Connections);
                    }
                    _ => self.navigator.panel = Some(Panel::System),
                }
            }
            T::ProcessFilters | T::ProcessView | T::ProcessActions => {
                self.navigate_to_page(Page::Processes, context);
                let tools = match target {
                    T::ProcessFilters => Some(Tools::Filters),
                    T::ProcessView => Some(Tools::View),
                    _ => {
                        self.navigator.panel = Some(Panel::ProcessActions);
                        None
                    }
                };
                self.route_processes(ProcessesMsg::Reveal(tools), context);
            }
            T::HistoryTools | T::SessionOptions => {
                self.navigate_to_page(Page::History, context);
                self.navigator.panel = Some(if target == T::HistoryTools {
                    Panel::History
                } else {
                    Panel::Session
                });
            }
            T::Settings(_) | T::Provider(_) | T::Sidebar | T::About | T::Shortcuts => return,
        }
        self.navigator.arrival = self.navigator.arrival.wrapping_add(1);
    }
}
