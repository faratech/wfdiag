//! Routing the chrome's own messages.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::shell_msg::ShellMsg;
use crate::app::state::Page;
use wfdiag_native_diagnostics::ScanKind;
use windows_reactor::*;

impl WfdiagShell {
    /// One chrome message: navigation, the pane, the theme, refresh.
    pub(crate) fn route_shell(&mut self, message: ShellMsg, context: &ComponentContext<Self>) {
        match message {
            ShellMsg::Back => self.go_back(context),
            ShellMsg::ScanDetails => {
                if !self.diagnostics.busy() && !self.diagnostics.results.is_empty() {
                    self.navigate_to_page(Page::Diagnostics, context);
                    self.navigator.panel = Some(wfdiag_app::domain::navigation::Panel::Scan);
                    self.navigator.arrival = self.navigator.arrival.wrapping_add(1);
                }
            }
            ShellMsg::Panel(wfdiag_app::domain::navigation::Panel::Connections, false)
                if self.shell.page == Page::Monitor
                    && self.navigator.returning_to_monitor()
                    && !self.diagnostics.busy()
                    && self.monitor.visit.is_none() =>
            {
                self.go_back(context);
            }
            ShellMsg::Panel(panel, open) => {
                if panel == wfdiag_app::domain::navigation::Panel::Scan {
                    self.navigator.scan_closed = !open;
                }
                self.navigator.panel = panel.change(self.navigator.panel, open);
                if open && panel == wfdiag_app::domain::navigation::Panel::Connections {
                    self.navigator.arrival = self.navigator.arrival.wrapping_add(1);
                }
            }
            ShellMsg::Navigate(Some(tag)) => {
                if let Some(page) = Page::from_tag(&tag) {
                    self.navigate_to_page(page, context);
                } else if tag == "quick-scan" {
                    self.transition_to_page(Page::Diagnostics);
                    self.begin_diagnostic_scan(ScanKind::Quick);
                } else {
                    match tag.as_str() {
                        "export" => self.request_export_to_file(),
                        "share" => self.request_share_to_windowsforum(),
                        "email" => self.request_email_report(),
                        "support-package" => self.request_support_package(),
                        "copy-diagnostic-report" => self.request_copy_diagnostic_report(),
                        _ => (),
                    }
                }
            }
            ShellMsg::Navigate(None) => {}
            ShellMsg::CloseAssistant => self.shell.assistant_open = false,
            ShellMsg::Rail(entry) => {
                if let Some(tab) = entry.performance() {
                    return self.route_shell(ShellMsg::Performance(tab), context);
                }
                if let Some(target) = entry.tool() {
                    // Not available now: say why and keep focus on the rail.
                    if let Some(reason) = target.unavailable(self.tool_availability()) {
                        self.shell.status = reason.to_owned();
                        return;
                    }
                    self.open_tool(target, context);
                }
            }
            ShellMsg::Performance(tab) => {
                use wfdiag_app::domain::navigation::{Panel, PerformanceTab};
                match tab {
                    PerformanceTab::Overview => {
                        self.navigate_to_page(Page::Monitor, context);
                        self.navigator.panel = None;
                    }
                    PerformanceTab::Apps => self.navigate_to_page(Page::Processes, context),
                    PerformanceTab::Network => {
                        self.navigate_to_page(Page::Monitor, context);
                        self.navigator.panel = Some(Panel::Connections);
                        self.navigator.arrival = self.navigator.arrival.wrapping_add(1);
                    }
                }
            }
            ShellMsg::TogglePane => self.toggle_navigation_rail(),
            ShellMsg::Refresh => self.refresh_current_page(context),
            ShellMsg::RestartAsAdmin => self.request_admin_relaunch(),
        }
    }
}
