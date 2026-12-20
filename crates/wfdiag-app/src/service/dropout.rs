//! Independent, foreground-only recording. Local sampling and connection
//! checks have separate clocks so a timed-out probe cannot hide a link change.
use super::{AppService, DispatchOutcome, Internal, RejectReason, RequestId};
use crate::{
    SnapshotChanges,
    domain::dropout::{
        Action, Capture, DURATION, DropoutView, LOCAL_INTERVAL, Local, PATH_INTERVAL, Path,
        Reading, Review,
    },
    ports::EnvironmentPort,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use wfdiag_native_diagnostics::network_path::ProbePermit;

pub(super) enum Reply {
    Sample(u64, Reading),
    End,
}

#[derive(Clone)]
struct Window {
    clock: Arc<dyn EnvironmentPort>,
    start: u64,
    opened: Instant,
    token: CancellationToken,
}
impl Window {
    fn elapsed(&self) -> u64 {
        let wall = self
            .clock
            .now_millis()
            .checked_sub(self.start)
            .map_or(DURATION, |n| n / 1000);
        wall.max(self.opened.elapsed().as_secs()).min(DURATION)
    }
    fn open(&self) -> bool {
        !self.token.is_cancelled() && self.elapsed() < DURATION
    }
    fn permit(&self, round: Instant) -> ProbePermit {
        let window = self.clone();
        Arc::new(move || window.open() && round.elapsed() < Duration::from_secs(PATH_INTERVAL))
    }
}

pub(super) struct Active {
    request: RequestId,
    window: Window,
    workers: Vec<JoinHandle<()>>,
    capture: Capture,
}
impl Drop for Active {
    fn drop(&mut self) {
        self.window.token.cancel();
        for worker in &self.workers {
            worker.abort();
        }
    }
}

fn refuse(message: &'static str) -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::NotReady {
        detail: message.into(),
    })
}

impl AppService {
    pub(super) fn dropout_action(&mut self, action: Action) -> DispatchOutcome {
        self.expire_dropout();
        match action {
            Action::Dismiss => self.snapshot.monitor.dropout.review = None,
            Action::Discard => self.discard_dropout(),
            Action::Stop if self.dropout.is_some() => self.interrupt_dropout("Recording stopped"),
            Action::Stop => return refuse("No dropout recording is running."),
            Action::Mark => {
                let Some(active) = self.dropout.as_mut() else {
                    return refuse("Start recording before marking an interruption.");
                };
                let t = active.window.elapsed();
                if t >= DURATION || !active.capture.mark(t, &mut self.snapshot.monitor.dropout) {
                    return refuse(
                        "Wait a second between marks. Each recording can hold up to 12.",
                    );
                }
            }
            Action::Local | Action::Review | Action::Approve(_) => {
                if self.dropout.is_some() || self.snapshot.monitor.dropout.report.is_some() {
                    return refuse("Finish and discard the previous recording first.");
                }
                if !self.snapshot.window_visible || self.snapshot.monitor.user_paused {
                    return refuse("Resume Live Monitor with the window visible.");
                }
                let available = |id: &str| {
                    self.snapshot
                        .catalog
                        .iter()
                        .any(|task| task.id == id && !task.admin_required)
                };
                if !available("network_adapter")
                    || (!matches!(action, Action::Local) && !available("network_path"))
                {
                    return refuse("The required connectivity checks are unavailable.");
                }
                if matches!(action, Action::Review) {
                    self.snapshot.monitor.dropout.review = Some(Review(Arc::new(())));
                } else {
                    let probes = if let Action::Approve(answer) = action {
                        if !self
                            .snapshot
                            .monitor
                            .dropout
                            .review
                            .as_ref()
                            .is_some_and(|pending| Arc::ptr_eq(&pending.0, &answer.0))
                        {
                            return refuse("Review these repeated tests before recording.");
                        }
                        true
                    } else {
                        false
                    };
                    self.snapshot.monitor.dropout.review = None;
                    return self.start_dropout(probes);
                }
            }
        }
        DispatchOutcome::accepted()
    }

    fn start_dropout(&mut self, probes: bool) -> DispatchOutcome {
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let Some(executor) = self.executor.as_ref() else {
            return DispatchOutcome::Rejected(RejectReason::Terminating);
        };
        let window = Window {
            clock: Arc::clone(&self.ports.environment),
            start: self.ports.environment.now_millis(),
            opened: Instant::now(),
            token: CancellationToken::new(),
        };
        let mut workers = Vec::new();
        let tx = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        let until = tokio::time::Instant::now() + Duration::from_secs(DURATION);
        workers.push(executor.spawn(async move {
            tokio::time::sleep_until(until).await;
            let _ = tx.send(Internal::Dropout(request, Reply::End));
            queue.wake();
        }));
        for external in [false, true]
            .into_iter()
            .filter(|external| !*external || probes)
        {
            let period = if external {
                PATH_INTERVAL
            } else {
                LOCAL_INTERVAL
            };
            let tx = self.internal_tx.clone();
            let queue = Arc::clone(&self.queue);
            let diagnostics = Arc::clone(&self.ports.diagnostics);
            let window = window.clone();
            workers.push(executor.spawn(async move {
                // No catch-up burst on resume. Do not start multiple rounds
                // concurrently, even when an individual collector times out.
                for _ in 0..DURATION / period {
                    if !window.open() {
                        break;
                    }
                    let tick = Instant::now();
                    let next = tokio::time::Instant::now() + Duration::from_secs(period);
                    let operation = if external {
                        diagnostics.recording_probe(window.permit(tick))
                    } else {
                        diagnostics.recording_adapters()
                    };
                    // Let a slow WMI call reach its own bounded deadline before
                    // the next round. The permit independently expires after
                    // one interval, including inside the blocking collector.
                    let result = tokio::time::timeout_at(until, operation)
                        .await
                        .ok()
                        .filter(|r| r.success && tick.elapsed() < Duration::from_secs(period));
                    if !window.open() {
                        break;
                    }
                    let raw = result.as_ref().map(|r| r.output.as_str());
                    let row = if external {
                        Reading::Network(raw.and_then(Path::parse))
                    } else {
                        Reading::Adapter(raw.and_then(Local::parse))
                    };
                    let reply = Reply::Sample(window.elapsed(), row);
                    if tx.send(Internal::Dropout(request, reply)).is_err() {
                        break;
                    }
                    queue.wake();
                    tokio::time::sleep_until(next).await;
                }
            }));
        }
        self.dropout = Some(Active {
            request,
            window,
            workers,
            capture: Capture::default(),
        });
        self.snapshot.monitor.dropout = DropoutView {
            recording: true,
            probes,
            ..DropoutView::default()
        };
        DispatchOutcome::accepted()
    }

    pub(super) fn dropout_reply(&mut self, request: RequestId, reply: Reply) {
        let Some(active) = self.dropout.as_mut().filter(|a| a.request == request) else {
            return;
        };
        match reply {
            Reply::End => self.interrupt_dropout("Two minutes complete"),
            Reply::Sample(t, reading) if t < DURATION => {
                self.snapshot.monitor.dropout.elapsed_seconds = active.window.elapsed();
                active
                    .capture
                    .record(t, reading, &mut self.snapshot.monitor.dropout);
                self.queue.mark_changes(SnapshotChanges::MONITOR);
            }
            Reply::Sample(..) => {}
        }
    }
    pub(super) fn expire_dropout(&mut self) {
        if self
            .dropout
            .as_ref()
            .is_some_and(|active| !active.window.open())
        {
            self.interrupt_dropout("Recording window ended");
        }
    }
    pub(super) fn interrupt_dropout(&mut self, reason: &str) {
        let view = &mut self.snapshot.monitor.dropout;
        view.review = None;
        if let Some(active) = self.dropout.take() {
            active.window.token.cancel();
            active.capture.finish(active.window.elapsed(), reason, view);
            self.queue.mark_changes(SnapshotChanges::MONITOR);
        }
    }
    pub(super) fn discard_dropout(&mut self) {
        self.dropout = None;
        self.snapshot.monitor.dropout = DropoutView::default();
        self.queue.mark_changes(SnapshotChanges::MONITOR);
    }
}
