//! Live local socket tables. Use the existing deadline watcher so no
//! periodic wake, process inventory or address lookup runs on idle pages.

use super::{
    AppService, DispatchOutcome, Internal, NetworkTable, RejectReason, RequestId, WorkerKind,
    failure_text,
};
use crate::{AppEvent, MonitorEvent, SnapshotChanges};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Watch {
    visible: bool,
    running: bool,
    retire_reply: bool,
    pub(super) deadline: Option<Instant>,
}

impl AppService {
    pub(super) fn set_connections_visible(&mut self, visible: bool) -> DispatchOutcome {
        if self.connection_watch.visible == visible {
            return DispatchOutcome::Ignored {
                detail: "The connection view is already in that state.",
            };
        }
        self.connection_watch.visible = visible;
        if !visible {
            self.clear_connections();
        }
        DispatchOutcome::accepted()
    }

    fn clear_connections(&mut self) {
        let view = &mut self.snapshot.monitor;
        self.connection_watch.retire_reply = self.network_request_id.is_some();
        view.connections = None;
        view.connection_status.loading = false;
        view.connection_status.captured_at = None;
        view.connection_status.notice = None;
        self.queue.mark_changes(SnapshotChanges::MONITOR);
    }

    pub(super) fn sync_connection_watch(&mut self) {
        let visible = self.connection_watch.visible
            && self.snapshot.window_visible
            && self.monitor_demand
            && !self.terminating;
        let running = visible && !self.snapshot.monitor.user_paused;
        if !visible
            && self.connection_watch.visible
            && (self.snapshot.monitor.connections.is_some()
                || self.snapshot.monitor.connection_status.loading
                || self.snapshot.monitor.connection_status.notice.is_some())
        {
            self.clear_connections();
        }
        if running != self.connection_watch.running {
            self.connection_watch.running = running;
            self.connection_watch.deadline = running.then(Instant::now);
            if !running && self.network_request_id.is_some() {
                self.connection_watch.retire_reply = true;
                self.snapshot.monitor.connection_status.loading = false;
                self.queue.mark_changes(SnapshotChanges::MONITOR);
            }
        }
        if !running {
            return;
        }
        if self.network_request_id.is_some() {
            // A slow read (including a retired one) owns the only slot.
            self.connection_watch.deadline = None;
        } else if self
            .connection_watch
            .deadline
            .is_some_and(|due| Instant::now() >= due)
        {
            self.connection_watch.deadline = None;
            let _ = self.request_network_connections();
        }
    }

    pub(super) fn request_network_connections(&mut self) -> DispatchOutcome {
        if self.connection_watch.visible
            && (self.network_request_id.is_some()
                || !self.snapshot.window_visible
                || !self.monitor_demand)
        {
            return DispatchOutcome::Ignored {
                detail: "The connection table is hidden or updating.",
            };
        }
        let Some(handle) = self.workers.monitor.as_ref() else {
            self.connection_error("Live connections are unavailable on this device.".into());
            return DispatchOutcome::Rejected(self.monitor_unavailable());
        };
        let Some(request) = self.requests.issue() else {
            self.connection_error("Start WFDiag again to refresh connections.".into());
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        match handle.request_network_connections() {
            Ok(reply) => {
                self.network_request_id = Some(request);
                self.connection_watch.retire_reply = false;
                self.connection_watch.deadline = None;
                self.snapshot.monitor.connection_status.loading = true;
                self.queue.mark_changes(SnapshotChanges::MONITOR);
                self.replies
                    .register(WorkerKind::Monitor, request, reply, move |result| {
                        Internal::NetworkConnections {
                            request,
                            connections: result.map_err(failure_text).flatten(),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => {
                self.connection_error(error.clone());
                DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                    worker: WorkerKind::Monitor,
                    detail: error,
                })
            }
        }
    }

    fn connection_error(&mut self, error: String) {
        self.snapshot.monitor.connection_status.notice = Some(error.clone());
        self.snapshot.monitor.connection_status.loading = false;
        self.connection_watch.deadline = (self.connection_watch.running
            && self.workers.monitor.is_some())
        .then(|| Instant::now() + REFRESH);
        self.queue
            .push(AppEvent::Monitor(MonitorEvent::ConnectionError(error)));
    }

    pub(super) fn finish_connections(
        &mut self,
        request: RequestId,
        result: Result<NetworkTable, String>,
    ) {
        // Preserve latest-request-wins for hosts making explicit one-shot
        // queries, even if their monitor port replies out of order.
        if self.network_request_id != Some(request) {
            return;
        }
        self.network_request_id = None;
        self.snapshot.monitor.connection_status.loading = false;
        if std::mem::take(&mut self.connection_watch.retire_reply) {
            self.connection_watch.deadline = self.connection_watch.running.then(Instant::now);
            self.queue.mark_changes(SnapshotChanges::MONITOR);
            return;
        }
        match result {
            Ok(table) => {
                let view = &mut self.snapshot.monitor;
                view.connection_status.notice = (!table.missing.is_empty()).then(|| {
                    format!(
                        "Partial results. Could not read {}.",
                        table.missing.join(", ")
                    )
                });
                view.connection_status.captured_at = Some(self.ports.environment.now().secs);
                // Shell and event consumers share one immutable table. A
                // timestamp-only update keeps the virtualized row source.
                if view.connections.as_deref() != Some(table.rows.as_slice()) {
                    view.connections = Some(table.rows.into());
                }
                if let Some(rows) = &view.connections {
                    self.queue
                        .push(AppEvent::Monitor(MonitorEvent::NetworkConnections(
                            rows.clone(),
                        )));
                }
                self.connection_watch.deadline = self
                    .connection_watch
                    .running
                    .then(|| Instant::now() + REFRESH);
            }
            Err(error) => self.connection_error(error),
        }
    }
}
