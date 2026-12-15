//! How the Monitor screen answers its own messages and the engine's events.

#![deny(unsafe_code)]

use crate::app::screen::ScreenCx;
use crate::screens::monitor::state::{MonitorMsg, MonitorScreen};
use wfdiag_app::{AppCommand, AppEvent, DispatchOutcome, MonitorEvent};

impl MonitorScreen {
    pub(crate) fn update(&mut self, message: MonitorMsg, cx: &mut ScreenCx<'_>) {
        match message {
            MonitorMsg::ReturnToCase(link) => {
                cx.effect(crate::app::screen::Effect::ReturnFromRecorder(link));
            }
            MonitorMsg::Interruption(Some(index)) if index < self.dropout.comparisons.len() => {
                self.interruption = index
            }
            MonitorMsg::Interruption(_) => {}
            MonitorMsg::Dropout(action) => {
                use wfdiag_app::domain::dropout::Action;
                if cx.shell.deterministic_visual {
                    return;
                }
                let status = match &action {
                    Action::Local => "Recording local adapter changes",
                    Action::Review => "Review repeated connection tests",
                    Action::Approve(_) => "Recording with approved connection tests",
                    Action::Dismiss => "Repeated tests dismissed",
                    Action::Mark => "Interruption marked",
                    Action::Stop => "Dropout recording stopped",
                    Action::Discard => "Dropout recording discarded",
                };
                if matches!(action, Action::Local | Action::Approve(_) | Action::Discard) {
                    self.interruption = 0;
                }
                Self::request(cx, AppCommand::Dropout(action), status);
            }
            MonitorMsg::ToggleMonitoring => self.toggle(cx),
            MonitorMsg::SelectMark(index) => {
                if let Some(index) = index.filter(|i| *i < self.performance.marks) {
                    self.mark_index = index;
                }
            }
            MonitorMsg::RecordMinimized => {
                self.mark_index = 0;
                Self::request(
                    cx,
                    AppCommand::StartMinimizedRecording,
                    "Recording for two minutes, including while minimized. Right-click the tray icon for controls.",
                );
            }
            MonitorMsg::Record => {
                self.mark_index = 0;
                Self::request(
                    cx,
                    AppCommand::StartRecording,
                    "Recording for up to two minutes…",
                );
            }
            MonitorMsg::Mark => Self::request(cx, AppCommand::MarkSlowdown, "Slowdown marked"),
            MonitorMsg::Stop => {
                Self::request(cx, AppCommand::StopRecording, "Reviewing the recording…")
            }
            MonitorMsg::Attach => Self::request(
                cx,
                AppCommand::AttachRecording,
                "Attached to the current session",
            ),
            MonitorMsg::Discard => {
                Self::request(cx, AppCommand::DiscardRecording, "Recording discarded")
            }
            MonitorMsg::PressureAlerts(active) => Self::request(
                cx,
                AppCommand::UpdateSetting(
                    wfdiag_native_settings::SettingsUpdate::ProactiveMonitoring(active),
                ),
                "Updating pressure alerts…",
            ),
            MonitorMsg::RequestNetworkConnections => {
                if cx.shell.deterministic_visual || self.network_loading {
                    return;
                }
                // #198: the request goes through the engine, which drops a
                // reply that a newer request has already superseded.
                match cx.dispatch(AppCommand::RequestNetworkConnections) {
                    DispatchOutcome::Accepted { .. } => self.network_loading = true,
                    outcome => cx.report_rejection(&outcome),
                }
            }
        }
    }

    fn request(cx: &mut ScreenCx<'_>, command: AppCommand, accepted: &str) {
        match cx.dispatch(command) {
            DispatchOutcome::Accepted { .. } => cx.status(accepted),
            DispatchOutcome::Ignored { detail } => cx.status(detail),
            outcome => cx.report_rejection(&outcome),
        }
    }

    /// Pause or resume live sampling from the page's own button.
    pub(crate) fn toggle(&mut self, cx: &mut ScreenCx<'_>) {
        let pause = !self.user_paused;
        if cx
            .dispatch(AppCommand::SetMonitorPaused { paused: pause })
            .is_accepted()
        {
            self.user_paused = pause;
            if !pause && cx.shell.window_usable {
                let _ = cx.dispatch(AppCommand::MonitorRefresh);
            }
            cx.status(if pause {
                "Live monitoring paused"
            } else {
                "Live monitoring resumed"
            });
        } else {
            cx.status("Native monitoring control is unavailable");
        }
    }

    pub(crate) fn on_app_event(&mut self, event: &AppEvent, cx: &mut ScreenCx<'_>) {
        let AppEvent::Monitor(event) = event else {
            return;
        };
        match event {
            MonitorEvent::Stats(stats) => {
                self.error = None;
                if !self.paused && cx.shell.page.consumes_live_telemetry() {
                    cx.status(format!(
                        "Live sample · CPU {:.0}% · memory {:.0}%",
                        stats.cpu_utilization, stats.memory_utilization
                    ));
                }
                self.history.push_stats(stats);
                self.stats = Some(stats.as_ref().clone());
            }
            MonitorEvent::Pressure(message) => cx.notice(
                crate::dialogs::notice::state::NoticeKind::Warning,
                "Sustained resource use",
                message,
            ),
            MonitorEvent::RecordingFinished => cx.notice(
                crate::dialogs::notice::state::NoticeKind::Info,
                "Recording complete",
                "Review the local summary in Live Monitor.",
            ),
            MonitorEvent::NetworkConnections(_) => self.network_loading = false,
            MonitorEvent::Unavailable { reason } => {
                self.network_loading = false;
                self.error = Some(reason.clone());
                cx.status(reason.clone());
            }
            _ => {}
        }
    }
}
