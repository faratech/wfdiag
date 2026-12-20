//! Time-limited recording lifecycle. Top processes are requested only while
//! recording. A one-shot event look-up never modifies the active scan.
use super::{
    AppEvent, AppService, DispatchOutcome, Internal, MonitorEvent, RejectReason, RequestId,
};
use crate::{
    SnapshotChanges,
    domain::performance::{
        MAX_MARKS, MinimizedRecording, MonitorWindow, RECORD_SECONDS, Recorder,
        TrayRecordingAction, Watcher,
    },
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use wfdiag_native_issues::{
    DetectCtx, Timestamp,
    guidance::{Insights, RecordingNote, TimelineItem},
};
use wfdiag_ui_core::SystemStats;

pub(super) struct Correlation {
    events: Vec<TimelineItem>,
    complete: bool,
}

struct Active {
    request: RequestId,
    recorder: Recorder,
    started: Timestamp,
    timer: tokio::task::JoinHandle<()>,
}
impl Drop for Active {
    fn drop(&mut self) {
        self.timer.abort();
    }
}
#[derive(Default)]
pub(super) struct PerformanceState {
    window: MonitorWindow,
    active: Option<Active>,
    context: Option<RequestId>,
    session_id: Option<String>,
    watcher: Watcher,
}

impl AppService {
    pub(super) fn sampling_permitted(&self) -> bool {
        let view = &self.snapshot.monitor.performance;
        self.snapshot.window_visible
            || (self.performance.window == MonitorWindow::Minimized
                && view.recording
                && view.minimized == MinimizedRecording::Allowed)
    }

    pub(super) fn monitor_presentation(
        &mut self,
        window: MonitorWindow,
        tray_controls: bool,
    ) -> DispatchOutcome {
        self.performance.window = window;
        self.snapshot.window_visible = window == MonitorWindow::Visible;
        self.process_visibility();
        let view = &mut self.snapshot.monitor.performance;
        view.minimized = match (tray_controls, view.minimized) {
            (false, _) => MinimizedRecording::Unavailable,
            (true, MinimizedRecording::Allowed) if view.recording => MinimizedRecording::Allowed,
            _ => MinimizedRecording::Available,
        };
        // Passive pressure warnings never use the minimized-recording opt-in.
        if !self.snapshot.window_visible {
            self.interrupt_dropout("Stopped when the window was hidden, minimized or locked");
            self.reset_pressure();
        }
        self.expire_if_due(self.ports.environment.now().secs);
        let _ = self.apply_monitor_activity();
        DispatchOutcome::accepted()
    }

    fn expire_if_due(&mut self, now: i64) -> bool {
        // Windows can defer timers across sleep. Check the wall-clock limit
        // before accepting any resumed sample or mark.
        let expired = self.performance.active.as_ref().is_some_and(|active| {
            now.saturating_sub(active.started.secs)
                >= i64::try_from(RECORD_SECONDS).unwrap_or(i64::MAX)
        });
        if expired {
            self.finish_recording();
        }
        expired
    }

    pub(super) fn cancel_live_recording(&mut self) {
        if self.performance.active.is_some() {
            self.discard_recording();
        }
    }

    pub(super) fn tray_recording(&mut self, action: TrayRecordingAction) -> DispatchOutcome {
        if self.performance.active.is_none()
            || self.expire_if_due(self.ports.environment.now().secs)
        {
            return DispatchOutcome::Ignored {
                detail: "The recording has already ended.",
            };
        }
        match action {
            TrayRecordingAction::Mark => self.mark_slowdown(),
            TrayRecordingAction::Stop => self.finish_recording(),
            TrayRecordingAction::Discard => self.discard_recording(),
        }
    }

    pub(super) fn start_recording(&mut self, minimized: bool) -> DispatchOutcome {
        if minimized
            && self.snapshot.monitor.performance.minimized == MinimizedRecording::Unavailable
        {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail:
                    "Tray controls and session notifications are required for minimized recording."
                        .into(),
            });
        }

        if self.performance.active.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "A recording is already running.".into(),
            });
        }
        if self.snapshot.monitor.user_paused || !self.snapshot.window_visible {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Resume Live Monitor to record a slowdown.".into(),
            });
        }
        let Some(handle) = self.workers.monitor.as_ref() else {
            return DispatchOutcome::Rejected(self.monitor_unavailable());
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let Some(executor) = self.executor.as_ref() else {
            return DispatchOutcome::Rejected(RejectReason::Terminating);
        };
        if !handle.set_recording(true) {
            return DispatchOutcome::Rejected(self.monitor_unavailable());
        }
        let tx = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        let timer = executor.spawn(async move {
            tokio::time::sleep(Duration::from_secs(RECORD_SECONDS as u64)).await;
            let _ = tx.send(Internal::RecordingExpired(request));
            queue.wake();
        });
        self.performance.context = None;
        // A recording begun while the saved session is detached stays
        // independent. The user can attach it after recovery.
        self.performance.session_id = self
            .snapshot
            .guidance
            .current
            .as_ref()
            .filter(|_| self.case_edit_blocker().is_none())
            .map(|case| case.session_id.clone());
        self.performance.active = Some(Active {
            request,
            recorder: Recorder::default(),
            started: self.ports.environment.now(),
            timer,
        });
        let view = &mut self.snapshot.monitor.performance;
        view.elapsed_seconds = 0;
        view.samples = 0;
        view.marks = 0;
        view.mark_times.clear();
        view.report = None;
        view.attached = false;
        view.checking_events = false;
        view.recording = true;
        if minimized {
            view.minimized = MinimizedRecording::Allowed;
        }
        if let failed @ DispatchOutcome::Rejected(_) = self.apply_monitor_activity() {
            self.discard_recording();
            return failed;
        }
        DispatchOutcome::accepted()
    }

    pub(super) fn reset_pressure(&mut self) {
        self.performance.watcher.reset_samples();
        self.snapshot.monitor.performance.pressure = None;
        self.queue.mark_changes(SnapshotChanges::MONITOR);
    }

    pub(super) fn accept_performance_sample(&mut self, stats: &SystemStats) {
        if self.snapshot.monitor.paused
            || !self.sampling_permitted()
            // A sample is stamped at the end of its interval. The reading
            // for second 120 is eligible until the precise timer fires.
            || self.expire_if_due(stats.timestamp.saturating_sub(1))
        {
            return;
        }
        let view = &mut self.snapshot.monitor.performance;
        if self.snapshot.window_visible
            && self.snapshot.settings.proactive_monitoring
            && let Some(message) = self.performance.watcher.observe(stats, view)
        {
            self.queue
                .push(AppEvent::Monitor(MonitorEvent::Pressure(message)));
        }
        if let Some(active) = &mut self.performance.active
            && stats.timestamp >= active.started.secs
        {
            active.recorder.ingest(stats);
            view.elapsed_seconds =
                u64::try_from(stats.timestamp.saturating_sub(active.started.secs))
                    .unwrap_or_default()
                    .min(RECORD_SECONDS as u64)
                    .max(view.elapsed_seconds);
            view.samples = active.recorder.count();
            if view.samples >= RECORD_SECONDS {
                self.finish_recording();
            }
        }
    }

    pub(super) fn mark_slowdown(&mut self) -> DispatchOutcome {
        self.expire_if_due(self.ports.environment.now().secs);
        let Some(active) = self.performance.active.as_mut() else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Start a performance recording first.".into(),
            });
        };
        if self.snapshot.monitor.paused {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Resume sampling before adding a mark.".into(),
            });
        }
        let at = self.ports.environment.now();
        if !active.recorder.mark(at) {
            return DispatchOutcome::Ignored {
                detail: "Mark once per second, up to twelve times.",
            };
        }
        let view = &mut self.snapshot.monitor.performance;
        view.mark_times.push(at);
        view.marks = view.mark_times.len().min(MAX_MARKS);
        DispatchOutcome::accepted()
    }

    pub(super) fn recording_expired(&mut self, request: RequestId) {
        if self
            .performance
            .active
            .as_ref()
            .is_some_and(|r| r.request == request)
        {
            self.finish_recording();
        }
    }

    fn release_recording(&mut self) {
        if let Some(handle) = self.workers.monitor.as_ref() {
            let _ = handle.set_recording(false);
        }
        let view = &mut self.snapshot.monitor.performance;
        view.recording = false;
        if view.minimized == MinimizedRecording::Allowed {
            view.minimized = MinimizedRecording::Available;
        }
        let _ = self.apply_monitor_activity();
        self.queue.mark_changes(SnapshotChanges::MONITOR);
    }

    pub(super) fn finish_recording(&mut self) -> DispatchOutcome {
        let Some(mut active) = self.performance.active.take() else {
            return DispatchOutcome::Ignored {
                detail: "No recording in progress.",
            };
        };
        self.release_recording();
        let request = active.request;
        let start = active.started;
        let end = self.ports.environment.now();
        let report = std::mem::take(&mut active.recorder).finish(start, end);
        let marks = report.marks.clone();
        self.snapshot.monitor.performance.report = Some(Arc::new(report));
        self.snapshot.monitor.performance.checking_events = true;
        self.performance.context = Some(request);
        let tasks: Vec<_> = ["event_logs", "event_codes_critical"]
            .into_iter()
            .filter(|id| {
                self.snapshot.catalog.iter().any(|task| {
                    task.id == *id
                        && super::task_runnable(
                            task,
                            self.snapshot.is_admin(),
                            self.snapshot.settings.network_tests_enabled,
                        )
                })
            })
            .collect();
        if tasks.is_empty() || self.snapshot.monitor.performance.samples == 0 {
            self.recording_events(request, None);
            return DispatchOutcome::accepted();
        }
        let diagnostics = Arc::clone(&self.ports.diagnostics);
        let environment = Arc::clone(&self.ports.environment);
        let tx = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        self.spawn(async move {
            let collect = async {
                let mut results = HashMap::new();
                for id in tasks {
                    let result = diagnostics.execute(id.to_owned()).await;
                    if result.success {
                        results.insert(id.to_owned(), result);
                    }
                }
                if results.is_empty() {
                    return None;
                }
                // The logs were read after the recording stopped: rows
                // written in between are current, not from the future. The
                // nearby window below is still bounded by `end`.
                let collected = environment.now();
                let ctx = DetectCtx {
                    results: &results,
                    now: if collected > end { collected } else { end },
                    temp_file_count: None,
                    parsed_cache: std::cell::RefCell::default(),
                };
                let insights = Insights::collect(&ctx);
                let complete = insights.covers_recording_logs(&ctx, start.secs.saturating_sub(30));
                Some(Correlation {
                    events: RecordingNote::nearby_events(start, end, &marks, insights.events),
                    complete,
                })
            };
            let events = tokio::time::timeout(Duration::from_secs(20), collect)
                .await
                .ok()
                .flatten();
            let _ = tx.send(Internal::RecordingEvents { request, events });
            queue.wake();
        });
        DispatchOutcome::accepted()
    }

    pub(super) fn recording_events(&mut self, request: RequestId, events: Option<Correlation>) {
        if self.performance.context != Some(request) {
            return;
        }
        self.performance.context = None;
        let can_attach = self.case_edit_blocker().is_none();
        let view = &mut self.snapshot.monitor.performance;
        view.checking_events = false;
        let Some(report) = view.report.as_mut() else {
            return;
        };
        let report = Arc::make_mut(report);
        match events {
            None => report
                .summary
                .push_str("\nWindows event correlation unavailable."),
            Some(Correlation { events, complete }) => {
                if !complete {
                    report.summary.push_str("\nWindows event coverage is incomplete. Missing incidents cannot be ruled out.");
                }
                if events.is_empty() {
                    if complete {
                        report
                            .summary
                            .push_str("\nNo nearby incidents found in the checked logs.");
                    }
                } else {
                    report
                        .summary
                        .push_str("\nNearby events within 30 seconds may be related.");
                    report.nearby = events;
                }
            }
        }
        // Finishing before the first usable sample must not overwrite the
        // last real recording stored in this session.
        if can_attach
            && view.samples > 0
            && self
                .snapshot
                .guidance
                .current
                .as_ref()
                .is_some_and(|c| Some(&c.session_id) == self.performance.session_id.as_ref())
        {
            let completed = report.clone();
            self.store_recording(Some(completed));
        }
        self.queue
            .push(AppEvent::Monitor(MonitorEvent::RecordingFinished));
    }

    pub(super) fn clear_recording_link(&mut self) {
        self.performance.session_id = None;
        self.snapshot.monitor.performance.attached = false;
        self.queue.mark_changes(SnapshotChanges::MONITOR);
    }

    fn store_recording(&mut self, note: Option<RecordingNote>) {
        if let Some(case) = self.snapshot.guidance.current.as_mut() {
            self.snapshot.monitor.performance.attached = note.is_some();
            Arc::make_mut(case).recording = note;
            self.snapshot.guidance.project();
            self.persist_case();
        }
    }

    pub(super) fn attach_recording(&mut self) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        let view = &self.snapshot.monitor.performance;
        if let Some(report) = &view.report
            && view.samples > 0
            && !view.checking_events
            && self.snapshot.guidance.current.is_some()
        {
            self.store_recording(Some(report.as_ref().clone()));
            return DispatchOutcome::accepted();
        }
        DispatchOutcome::Rejected(RejectReason::NotReady {
            detail: "Finish a recording with at least one usable sample and run a scan first."
                .into(),
        })
    }

    pub(super) fn discard_recording(&mut self) -> DispatchOutcome {
        // Always allow a live recorder to stop. An attached report must
        // remain available for retry until we can edit its saved session.
        if self.performance.active.is_none()
            && self.recording_may_be_attached()
            && let Some(reason) = self.case_edit_blocker()
        {
            return DispatchOutcome::Rejected(reason);
        }
        if self.performance.active.take().is_some() {
            self.release_recording();
        }
        if self.snapshot.monitor.performance.attached {
            self.store_recording(None);
        }
        self.performance.context = None;
        self.clear_recording_link();
        let view = &mut self.snapshot.monitor.performance;
        view.checking_events = false;
        view.report = None;
        view.samples = 0;
        view.marks = 0;
        view.mark_times.clear();
        DispatchOutcome::accepted()
    }
}
