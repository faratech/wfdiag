//! How the Monitor screen answers its own messages and the engine's events.

#![deny(unsafe_code)]

use crate::app::screen::ScreenCx;
use crate::screens::monitor::state::{MonitorMsg, MonitorScreen};
use wfdiag_app::{AppCommand, AppEvent, DispatchOutcome, MonitorEvent};

impl MonitorScreen {
    pub(crate) fn update(&mut self, message: MonitorMsg, cx: &mut ScreenCx<'_>) {
        match message {
            MonitorMsg::RecorderPanel(selection) => {
                if self.visit.is_none() && self.dropout.review.is_none() {
                    self.recorder = selection;
                }
            }
            MonitorMsg::ProcessorGroup(n) => {
                self.processor_group = n;
                self.selected_processor = None;
            }
            MonitorMsg::InspectEngine(token, node) => {
                if self
                    .cursor
                    .accelerator_trace(&self.history, token, node)
                    .is_some()
                {
                    self.accelerator = Some((token, node));
                }
            }
            MonitorMsg::InspectProcessor(index) => self.selected_processor = index,
            MonitorMsg::ResourceOverview(enabled) => self.show_overview = enabled,
            MonitorMsg::CompareGraphs(enabled) => self.compare_graphs = Some(enabled),
            MonitorMsg::SelectMetric(metric) => self.cursor.metric = Some(metric),
            MonitorMsg::NextObservation => {
                self.motion_pin = false;
                self.cursor.next_observation(&self.history);
            }
            MonitorMsg::OpenFavorite => {
                self.cursor.metric = None;
                cx.effect(crate::app::screen::Effect::Transition(
                    crate::app::state::Page::Monitor,
                ));
            }
            MonitorMsg::SetRange(range) => self.cursor.select_range(range),
            MonitorMsg::Pin(moment) => {
                self.motion_pin = false;
                self.cursor.pin_moment(&self.history, moment);
            }
            MonitorMsg::ReleasePin => {
                self.motion_pin = false;
                self.pin_next_sample = false;
                self.cursor.release();
            }
            MonitorMsg::ShowNumbers(active) => self.cursor.detailed = Some(active),
            MonitorMsg::Favorite(metric) => {
                // Only the favorite changes: a field-wise edit never writes
                // back another display option from an older copy.
                let before = cx.shell.settings.clone();
                let mut after = before.clone();
                after.display.favorite = metric;
                Self::request(
                    cx,
                    AppCommand::UpdateSetting(wfdiag_native_settings::SettingsUpdate::Edit {
                        before: Box::new(before),
                        after: Box::new(after),
                    }),
                    "Updating favorite graph",
                );
            }
            MonitorMsg::SelectVolume(name) => {
                self.selected_volume = Some(name);
                self.exact_volume = None;
            }
            MonitorMsg::ScanVolumes(enabled) => self.scan_volumes = Some(enabled),
            MonitorMsg::CompareLocations(enabled) => self.compare_locations = enabled,
            MonitorMsg::ToggleVolumeValues(enabled) => self.exact_volume = Some(enabled),
            MonitorMsg::ToggleHardware => self.hardware_details = !self.hardware_details,
            MonitorMsg::ReturnToCase(link) => {
                cx.effect(crate::app::screen::Effect::ReturnFromRecorder(link));
            }
            MonitorMsg::Interruption(Some(index)) if index < self.dropout.comparisons.len() => {
                self.interruption = index
            }
            MonitorMsg::Interruption(_) => {}
            MonitorMsg::InspectPeriod(period) => {
                self.dropout_period = period
                    .filter(|&index| self.dropout.periods.get(index).is_some_and(|p| p.present()));
            }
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
                    self.dropout_period = None;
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
            MonitorMsg::FilterConnections(filter) => {
                if self.watching_connections && self.connections.filter() != filter {
                    let query = self.connections.query().to_owned();
                    self.connections.select(filter, &query);
                    let _ = self
                        .connections_scroll
                        .request_scroll_to(0., 0., false, |_| {});
                }
            }
            MonitorMsg::SearchConnections(query) => {
                if self.watching_connections && self.connections.query() != query {
                    self.connections.select(self.connections.filter(), &query);
                    let _ = self
                        .connections_scroll
                        .request_scroll_to(0., 0., false, |_| {});
                }
            }
            MonitorMsg::RequestNetworkConnections => {
                if !self.watching_connections || self.connection_status.loading {
                    return;
                }
                // #198: the request goes through the engine, which drops a
                // reply that a newer request has already superseded.
                match cx.dispatch(AppCommand::RequestNetworkConnections) {
                    DispatchOutcome::Accepted { .. } => self.connection_status.loading = true,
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
                let first = self.history.samples.is_empty();
                self.history.push_stats(stats);
                // Windows controls honor the system animation preference.
                // Only an explicit graph preference holds the time cursor.
                if (first || self.pin_next_sample) && cx.shell.settings.display.reduce_motion {
                    self.pin_next_sample = false;
                    self.pin_current();
                }
                if first && !self.paused && cx.shell.page.consumes_live_telemetry() {
                    // The visible graph owns the changing numbers. Keep the
                    // global status stable while a user inspects or copies.
                    cx.status("Live counters connected");
                }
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
            MonitorEvent::Unavailable { reason } => {
                self.error = Some(reason.clone());
                cx.status(reason.clone());
            }
            _ => {}
        }
    }
}
