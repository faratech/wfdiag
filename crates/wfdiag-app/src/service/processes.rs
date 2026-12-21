//! Native inventories and process operations use different workers. A slow
//! call or an exit confirmation cannot block window dispatch or telemetry.
use super::{AppService, DispatchOutcome, Internal, RejectReason, RequestId};
use crate::{
    AppEvent, SnapshotChanges,
    domain::processes::{
        Command, Measurement, Notice, Outcome, Review, Run, Stage,
        core::{Demand, Disclosure, Frame, Intent, Key, Operation, PrivateField, Scope, Watch},
    },
    ports::{AuditEntry, AuditKind},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use wfdiag_native_remediation::broker::{
    ActionBroker,
    process::{DecisionResult, Grant, REVIEW_LIFETIME},
};

pub(super) enum Reply {
    Prepared(Box<ActionBroker>, Review),
    Failed(String),
    Progress(usize, usize),
    Done(Run),
    Private(Result<Disclosure, String>),
    ExpirePrivate,
    ExpireReview,
}
struct Job {
    request: RequestId,
    cancellation: CancellationToken,
    exiting: bool,
}
#[derive(Default)]
pub(super) struct Runtime {
    pub(super) relaunch_pending: bool,
    watch: Option<Watch>,
    demand: Option<Demand>,
    broker: Option<Box<ActionBroker>>,
    review_id: Option<RequestId>,
    reveal: Option<(RequestId, Key, PrivateField)>,
    reading: Option<RequestId>,
    pending: Option<Job>,
    measured: Option<Instant>,
    origin: Option<Measurement>,
    settled_at: Option<Instant>,
    epoch: u64,
    observed_epoch: u64,
}
fn refused(msg: impl Into<String>) -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::NotReady { detail: msg.into() })
}
fn invalid(msg: impl Into<String>) -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::Invalid { detail: msg.into() })
}
impl AppService {
    fn process_signal(&self, notice: Notice) {
        self.queue.push(AppEvent::Processes(notice));
    }
    fn conceal(&mut self) {
        self.snapshot.processes.local_subject = None;
        if self.processes.reveal.take().is_some() {
            self.process_signal(Notice::Concealed);
        }
    }
    fn forget_process_review(&mut self) {
        self.processes.broker = None;
        self.processes.review_id = None;
        self.processes.origin = None;
        self.snapshot.processes.review = None;
    }
    fn interrupt_processes(&mut self) {
        self.conceal();
        self.forget_process_review();
        if let Some(job) = &self.processes.pending {
            job.cancellation.cancel();
        }
    }
    pub(super) fn stop_processes(&mut self) {
        self.interrupt_processes();
        self.processes.watch = None;
        self.processes.demand = None;
        self.processes.measured = None;
        self.snapshot.processes.frame = Frame::default();
        self.queue.mark_changes(SnapshotChanges::PROCESSES);
    }

    pub(super) fn process_visibility(&mut self) {
        if self.processes.demand.is_none() {
            return;
        }
        if !self.snapshot.window_visible || !self.monitor_demand {
            // Focus can move to another app's save prompt during Close.
            // Retire unapproved work and local values, but let a reviewed
            // action report its result while Windows asks for attention.
            if self.snapshot.window_visible && self.snapshot.processes.progress.is_some() {
                self.conceal();
            } else {
                self.interrupt_processes();
            }
            self.processes.watch = None;
            self.processes.measured = None;
            self.snapshot.processes.frame.inspection = None;
            self.snapshot.processes.frame.stale =
                Some("Monitoring paused while the window is inactive.".into());
            self.queue.mark_changes(SnapshotChanges::PROCESSES);
        } else if self.processes.watch.is_none() {
            self.update_process_watch(false);
        }
    }
    pub(super) fn process_pause(&mut self, paused: bool) {
        if paused {
            self.conceal();
        }
        if let Some(d) = &mut self.processes.demand {
            d.paused = paused;
            self.update_process_watch(false);
        }
    }
    fn update_process_watch(&mut self, force: bool) {
        let Some(demand) = self.processes.demand.clone() else {
            return;
        };
        if !self.snapshot.window_visible || !self.monitor_demand {
            return;
        }
        let state = &mut self.processes;
        if let Some(watch) = &mut state.watch {
            watch.set(demand, force);
            return;
        }
        let queue = self.queue.clone();
        state.epoch = state.epoch.wrapping_add(1);
        match Watch::start(self.ports.processes.clone(), demand, move || queue.wake()) {
            Ok(watch) => state.watch = Some(watch),
            Err(e) => {
                self.snapshot.processes.error = Some(format!("Process inventory unavailable. {e}"));
            }
        }
    }
    pub(super) fn drain_processes(&mut self) {
        let Some(frame) = self.processes.watch.as_ref().and_then(Watch::take) else {
            return;
        };
        let p = &mut self.snapshot.processes;
        let new = frame.current()
            && (p.frame.data.serial != frame.data.serial
                || self.processes.observed_epoch != self.processes.epoch);
        if new {
            let preceding = self.processes.measured;
            self.processes.measured = frame.observed_at;
            self.processes.observed_epoch = self.processes.epoch;
            // A delayed read that started before the operation settled
            // cannot describe its result or retire a suspended lifetime.
            let after_run = self
                .processes
                .settled_at
                .is_none_or(|done| frame.observed_at.is_some_and(|observed| observed >= done));
            if after_run
                && p.after.as_ref().is_none_or(|r| r.awaiting_cpu)
                && let Some(run) = p.result.as_ref()
                && let Some(mut measurement) = Measurement::read(&frame, &run.review)
            {
                // CPU is a delta. Memory and membership are already valid
                // on the first read, but its interval may straddle the change.
                if measurement.present > 0
                    && self
                        .processes
                        .settled_at
                        .is_some_and(|done| preceding.is_none_or(|t| t < done))
                {
                    measurement.cpu = None;
                    measurement.awaiting_cpu = true;
                }
                p.after = Some(measurement);
            }
            if after_run && !p.suspended.is_empty() {
                p.prune_suspended(|key| {
                    let sample = &frame.data.get(key)?.sample;
                    Some((sample.state, sample.frozen_thread))
                });
            }
        }
        let clear = self.processes.reveal.is_some_and(|(_, k, _)| {
            !frame.current()
                || frame.data.get(k).is_none()
                || (!frame.pending
                    && !frame
                        .inspection
                        .as_ref()
                        .is_some_and(|i| i.key == k && i.is_owned()))
        });
        p.frame = frame;
        if clear {
            self.conceal();
        }
        self.process_signal(Notice::Updated);
    }

    pub(super) fn prepare_relaunch(&mut self) -> bool {
        if self.snapshot.processes.needs_exit_review() {
            self.process_signal(Notice::ReviewRelaunch);
            false
        } else {
            true
        }
    }
    pub(super) fn release_review(&mut self) {
        self.conceal();
        self.forget_process_review();
    }

    fn can_observe(&self) -> bool {
        self.snapshot.window_visible
            && self.monitor_demand
            && self.processes.watch.is_some()
            && self.snapshot.processes.frame.current()
    }
    pub(super) fn process_action(&mut self, action: Command) -> DispatchOutcome {
        match action {
            Command::Leave => self.stop_processes(),
            Command::View(mut request) => {
                request.normalize();
                request.paused |= self.snapshot.monitor.user_paused;
                if self
                    .processes
                    .reveal
                    .is_some_and(|(_, k, _)| request.selected != Some(k))
                {
                    self.conceal();
                }
                self.processes.demand = Some(*request);
                self.update_process_watch(false);
            }
            Command::Refresh => {
                if self.processes.demand.is_none()
                    || !self.snapshot.window_visible
                    || !self.monitor_demand
                {
                    return refused("Open Processes to refresh the inventory.");
                }
                self.update_process_watch(true);
            }
            Command::Admin(enable) => {
                if enable && (!self.snapshot.is_admin() || !self.snapshot.window_visible) {
                    return refused("Reopen WFDiag as administrator first.");
                }
                if self.processes.pending.is_some() {
                    return refused("Wait for the active operation.");
                }
                self.forget_process_review();
                self.conceal();
                self.snapshot.processes.admin = enable;
            }
            Command::Conceal => self.conceal(),
            Command::Reveal(key, field) => return self.request_private(key, field),
            Command::Prepare(intent) => return self.prepare_process(&intent, false),
            Command::Approve(id, stage) => return self.approve_process(&id, stage),
            Command::Discard(id) => {
                if self
                    .snapshot
                    .processes
                    .review
                    .as_ref()
                    .is_none_or(|v| v.id != id)
                {
                    return invalid("The review changed.");
                }
                self.forget_process_review();
            }
            Command::Cancel => {
                if let Some(job) = &self.processes.pending {
                    job.cancellation.cancel();
                } else {
                    self.forget_process_review();
                }
            }
            Command::ClearResult => {
                self.snapshot.processes.result = None;
                self.snapshot.processes.before = None;
                self.snapshot.processes.after = None;
                self.snapshot.processes.error = None;
            }
            Command::RelaunchLeaving(keys) => {
                if !self.snapshot.window_visible
                    || keys.is_empty()
                    || !self.snapshot.processes.same_suspended(&keys)
                    || self.processes.pending.is_some()
                {
                    return refused("The suspended application list changed. Review it again.");
                }
                return self.restart_after_review();
            }
            Command::ResumeAndExit(keys) => {
                if !self.snapshot.window_visible
                    || !self.snapshot.processes.same_suspended(&keys)
                    || keys.is_empty()
                {
                    return refused("The suspended application list changed. Review it again.");
                }
                return self.prepare_process(
                    &Intent {
                        keys,
                        scope: Scope::Tagged,
                        operation: Operation::Resume,
                    },
                    true,
                );
            }
        }
        DispatchOutcome::accepted()
    }
    fn request_private(&mut self, key: Key, field: PrivateField) -> DispatchOutcome {
        if !self.can_observe()
            || self.processes.demand.as_ref().and_then(|d| d.selected) != Some(key)
            || !self
                .snapshot
                .processes
                .frame
                .inspection
                .as_ref()
                .is_some_and(|i| i.key == key && i.is_owned())
            || self.snapshot.processes.frame.data.get(key).is_none()
        {
            return refused("Select one of your own running applications to inspect it.");
        }
        if self.processes.reading.is_some() {
            return refused("Wait for the current local request to finish.");
        }
        self.conceal();
        let Some(id) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let Some(exec) = self.executor.as_ref() else {
            return DispatchOutcome::Rejected(RejectReason::Terminating);
        };
        self.processes.reading = Some(id);
        self.processes.reveal = Some((id, key, field));
        self.snapshot.processes.local_subject = Some(key);
        let src = self.ports.processes.clone();
        let send = self.process_sender(id);
        exec.spawn_blocking(move || send(Reply::Private(src.reveal(key, field))));
        self.process_timer(id, Duration::from_secs(60), Reply::ExpirePrivate);
        DispatchOutcome::accepted_request(id)
    }

    fn process_sender(&self, id: RequestId) -> impl Fn(Reply) + Send + 'static + use<> {
        let send = self.internal_tx.clone();
        let queue = self.queue.clone();
        move |r| {
            if send.send(Internal::Processes(id, r)).is_ok() {
                queue.wake();
            }
        }
    }
    fn process_timer(&self, id: RequestId, delay: Duration, reply: Reply) {
        if let Some(exec) = self.executor.as_ref() {
            let send = self.process_sender(id);
            exec.spawn(async move {
                tokio::time::sleep(delay).await;
                send(reply);
            });
        }
    }
    fn prepare_process(&mut self, intent: &Intent, exiting: bool) -> DispatchOutcome {
        if self.processes.relaunch_pending
            || self.processes.pending.is_some()
            || self.action_pending.is_some()
            || self.snapshot.actions.active_run.is_some()
        {
            return refused("Finish the current operation before reviewing another.");
        }
        if !exiting
            && (!self.can_observe()
                || self
                    .processes
                    .measured
                    .is_none_or(|t| t.elapsed() > Duration::from_secs(10)))
        {
            return refused("Refresh the process list before reviewing this change.");
        }
        let mut targets = if exiting {
            self.snapshot.processes.suspended.to_vec()
        } else {
            match self.snapshot.processes.resolve(intent) {
                Ok(v) => v,
                Err(s) => return invalid(s),
            }
        };
        for target in &mut targets {
            target.held = self
                .snapshot
                .processes
                .suspended
                .iter()
                .any(|held| held.key == target.key);
        }
        self.conceal();
        self.forget_process_review();
        let Some(id) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let Some(exec) = self.executor.as_ref() else {
            return DispatchOutcome::Rejected(RejectReason::Terminating);
        };
        let admin = self.snapshot.processes.admin && self.snapshot.is_admin();
        let (operation, scope) = (intent.operation, intent.scope);
        let token = CancellationToken::new();
        self.processes.pending = Some(Job {
            request: id,
            exiting,
            cancellation: token.clone(),
        });
        self.snapshot.processes.busy = Some("Checking selected processes…");
        self.snapshot.processes.error = None;
        let backend = self.ports.process_control.clone();
        let send = self.process_sender(id);
        exec.spawn_blocking(move || {
            let mut broker = Box::new(ActionBroker::default());
            let result =
                broker.prepare_process(backend.as_ref(), operation, scope, targets, admin, || {
                    !token.is_cancelled()
                });
            send(match result {
                Ok(review) => Reply::Prepared(broker, review),
                Err(e) => Reply::Failed(e.to_owned()),
            });
        });
        DispatchOutcome::accepted_request(id)
    }
    fn approve_process(&mut self, id: &str, stage: Stage) -> DispatchOutcome {
        if self.processes.relaunch_pending
            || !self.can_observe()
            || self.processes.pending.is_some()
            || self.action_pending.is_some()
            || self.snapshot.actions.active_run.is_some()
        {
            return refused("Review the current processes again.");
        }
        let admin = self.snapshot.processes.admin && self.snapshot.is_admin();
        let Some(broker) = self.processes.broker.as_mut() else {
            return refused("Review the current processes again.");
        };
        match broker.approve_process(id, stage, admin) {
            Ok(DecisionResult::Confirm(review)) => {
                self.snapshot.processes.review = Some(review);
                self.process_signal(Notice::Updated);
                DispatchOutcome::accepted()
            }
            Ok(DecisionResult::Granted(grant)) => {
                let Some(request) = self.requests.issue() else {
                    return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
                };
                self.start_process_run(request, grant, false);
                DispatchOutcome::accepted_request(request)
            }
            Err(reason) => invalid(reason),
        }
    }
    fn start_process_run(&mut self, id: RequestId, grant: Grant, exiting: bool) {
        let Some(exec) = self.executor.as_ref() else {
            return;
        };
        let count = self
            .snapshot
            .processes
            .review
            .as_ref()
            .map_or(self.snapshot.processes.suspended.len(), |r| r.rows.len());
        self.snapshot.processes.busy = Some("Applying reviewed change…");
        self.snapshot.processes.progress = Some((0, count));
        self.snapshot.processes.error = None;
        self.snapshot.processes.review = None;
        self.processes.broker = None;
        self.processes.review_id = None;
        let token = CancellationToken::new();
        self.processes.pending = Some(Job {
            request: id,
            cancellation: token.clone(),
            exiting,
        });
        let backend = self.ports.process_control.clone();
        let send = self.process_sender(id);
        exec.spawn_blocking(move || {
            let run = grant.execute(
                backend.as_ref(),
                || !token.is_cancelled(),
                |n| {
                    if n <= 10 || n.is_multiple_of(32) {
                        send(Reply::Progress(n, count));
                    }
                },
            );
            send(Reply::Done(run));
        });
        self.process_signal(Notice::Updated);
    }

    fn process_error(&mut self, s: String, exiting: bool) {
        self.snapshot.processes.error = Some(s);
        self.snapshot.processes.busy = None;
        self.snapshot.processes.progress = None;
        self.process_signal(if exiting {
            Notice::ExitReady(false)
        } else {
            Notice::Updated
        });
    }
    pub(super) fn process_reply(&mut self, id: RequestId, reply: Reply) {
        match reply {
            Reply::ExpireReview if self.processes.review_id == Some(id) => {
                self.forget_process_review();
                self.process_error("Review expired. Select the processes again.".into(), false);
            }
            Reply::ExpirePrivate if self.processes.reveal.is_some_and(|(req, ..)| req == id) => {
                self.snapshot.processes.local_subject = None;
                self.processes.reveal = None;
                self.process_signal(Notice::Expired);
            }
            Reply::Private(result) => {
                if self.processes.reading == Some(id) {
                    self.processes.reading = None;
                }
                if let Some((req, key, field)) = self.processes.reveal
                    && id == req
                    && self.can_observe()
                    && self.snapshot.processes.frame.data.get(key).is_some()
                {
                    match result {
                        Ok(record) if record.key == key && record.field == field => {
                            self.process_signal(Notice::Local(Arc::new(record)));
                        }
                        Ok(_) => self.conceal(),
                        Err(s) => {
                            self.conceal();
                            self.snapshot.processes.error = Some(s);
                            self.process_signal(Notice::Updated);
                        }
                    }
                }
            }
            Reply::ExpireReview | Reply::ExpirePrivate => {}
            _ if self
                .processes
                .pending
                .as_ref()
                .is_none_or(|job| job.request != id) => {}
            Reply::Progress(done, total) => {
                self.snapshot.processes.progress = Some((done, total));
                self.process_signal(Notice::Updated);
            }
            terminal => {
                let Some(job) = self.processes.pending.take() else {
                    return;
                };
                self.snapshot.processes.busy = None;
                self.snapshot.processes.progress = None;
                match terminal {
                    Reply::Prepared(_, _) if job.cancellation.is_cancelled() => {
                        self.process_error("Review cancelled.".into(), job.exiting);
                    }
                    Reply::Prepared(_, review)
                        if job.exiting
                            && review.rows.iter().all(|row| {
                                row.before.as_ref().err().is_some_and(|&reason| {
                                    let skipped = Outcome::Skipped(reason);
                                    self.snapshot.processes.settles(row.target.key, &skipped)
                                })
                            }) =>
                    {
                        // Every app has ended or runs again: nothing to resume.
                        let outcomes = review
                            .rows
                            .iter()
                            .filter_map(|row| row.before.as_ref().err())
                            .map(|&reason| Outcome::Skipped(reason))
                            .collect();
                        self.finish_process_run(Run { review, outcomes }, true);
                    }
                    Reply::Prepared(mut broker, review) if job.exiting => {
                        // The user explicitly selected Resume and exit for the frozen
                        // suspended set. A changed or excluded process blocks exit.
                        match broker.approve_process(
                            &review.id,
                            Stage::Review,
                            self.snapshot.processes.admin && self.snapshot.is_admin(),
                        ) {
                            Ok(DecisionResult::Granted(grant)) => {
                                self.start_process_run(id, grant, true);
                            }
                            _ => self.process_error(
                                "Unable to resume every application. Review the suspended list."
                                    .into(),
                                true,
                            ),
                        }
                    }
                    Reply::Prepared(broker, review) => {
                        self.processes.origin =
                            Measurement::read(&self.snapshot.processes.frame, &review);
                        self.processes.broker = Some(broker);
                        self.processes.review_id = Some(id);
                        self.snapshot.processes.review = Some(review);
                        self.process_timer(id, REVIEW_LIFETIME, Reply::ExpireReview);
                        self.process_signal(Notice::Updated);
                    }
                    Reply::Done(run) => self.finish_process_run(run, job.exiting),
                    Reply::Failed(reason) => self.process_error(reason, job.exiting),
                    _ => {}
                }
            }
        }
    }
    fn finish_process_run(&mut self, run: Run, exiting: bool) {
        let complete = run
            .review
            .rows
            .iter()
            .zip(&run.outcomes)
            .all(|(row, o)| self.snapshot.processes.settles(row.target.key, o));
        self.enqueue_audit(AuditEntry{
            at:self.ports.environment.now(),origin:None,kind:AuditKind::ProcessOperation,
            detail:serde_json::json!({"review":run.review.id,"operation":run.review.operation.description(),
                "targets":run.review.rows.iter().zip(&run.outcomes).map(|(d,outcome)|
                 serde_json::json!({"pid":d.target.key.pid,"outcome":outcome.detail()})).collect::<Vec<_>>()})
        });
        let p = &mut self.snapshot.processes;
        p.track(&run);
        p.result = Some(Arc::new(run));
        p.before = self.processes.origin.take();
        p.after = None;
        self.processes.settled_at = Some(Instant::now());
        if exiting && !complete {
            p.error = Some("Some applications could not be resumed. WFDiag remains open.".into());
        }
        self.update_process_watch(true);
        self.process_signal(if exiting {
            Notice::ExitReady(complete)
        } else {
            Notice::Updated
        });
    }
}
