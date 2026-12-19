//! Deadlined worker replies, and the only polling thread in the crate.
//!
//! Several engine crates answer on a `tokio::sync::oneshot`. Awaiting one
//! needs an async context the host may not have, and the native shell's
//! workaround — a background task per request that slept 50 ms in a loop —
//! multiplied threads and still hung when a worker never answered.
//!
//! [`PendingReplies`] instead keeps every outstanding reply in one list that
//! [`crate::AppService::drain`] polls, and gives each a deadline: a reply that
//! never arrives is reported as a typed timeout instead of hanging.
//! Oneshots register a completion waker. [`ReplyWatcher`] sleeps until the
//! nearest deadline, polling only legacy channels without wake support, and
//! blocks on a condition variable when neither deadlines nor legacy work exist.

use crate::command::WorkerKind;
use crate::event::EventQueue;
use crate::ids::RequestId;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Why a reply produced no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyFailure {
    /// The worker dropped the sender without answering.
    WorkerStopped,
    /// The deadline elapsed first.
    TimedOut,
}

impl std::fmt::Display for ReplyFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WorkerStopped => formatter.write_str("the worker stopped before replying"),
            Self::TimedOut => formatter.write_str("the worker did not reply in time"),
        }
    }
}

/// Whether `worker` runs one request at a time, in the order they were asked.
/// It cannot have started a request while an earlier one is outstanding, so
/// the time a request spends behind another says nothing about whether it
/// will be answered: a save queued behind a long read still runs.
const fn answers_in_turn(worker: WorkerKind) -> bool {
    matches!(worker, WorkerKind::History)
}

/// How far a worker that answers in turn has got through its queue.
pub(crate) trait TurnSource {
    /// The place of the last request this thread sent; read right after
    /// sending one, that request's place.
    fn sent(&self) -> u64;
    /// Requests the worker has begun, and when it began the last of them.
    fn begun(&self) -> (u64, Option<Instant>);
    /// Wake the host each time the worker begins a request.
    fn wake_on_begin(&self, waker: Waker);
}

impl TurnSource for wfdiag_native_history::QueueProgress {
    fn sent(&self) -> u64 {
        wfdiag_native_history::QueueProgress::sent(self)
    }

    fn begun(&self) -> (u64, Option<Instant>) {
        wfdiag_native_history::QueueProgress::begun(self)
    }

    fn wake_on_begin(&self, waker: Waker) {
        wfdiag_native_history::QueueProgress::wake_on_begin(self, waker);
    }
}

/// How many deadlines a queued request may wait while the worker begins
/// nothing at all. Past that the worker is taken to be stuck and the request
/// fails. A queue that moves, however slowly, never trips it: each request
/// the worker begins has its own deadline.
const QUEUE_LIMIT_TURNS: u32 = 4;

trait PendingReply<M> {
    fn worker(&self) -> WorkerKind;
    fn request(&self) -> RequestId;
    /// Its place in its worker's queue, when the worker reports one.
    fn ticket(&self) -> Option<u64>;
    fn queued_since(&self) -> Instant;
    /// `None` while the request waits behind another on its worker.
    fn deadline(&self) -> Option<Instant>;
    fn start(&mut self, deadline: Instant);
    fn poll(&mut self, context: &mut Context<'_>) -> Option<M>;
    fn expire(&mut self) -> Option<M>;
}

struct OneshotReply<T, M, F> {
    worker: WorkerKind,
    request: RequestId,
    ticket: Option<u64>,
    queued_since: Instant,
    deadline: Option<Instant>,
    receiver: oneshot::Receiver<T>,
    map: Option<F>,
    marker: std::marker::PhantomData<fn() -> M>,
}

impl<T, M, F> PendingReply<M> for OneshotReply<T, M, F>
where
    F: FnOnce(Result<T, ReplyFailure>) -> M,
{
    fn worker(&self) -> WorkerKind {
        self.worker
    }

    fn request(&self) -> RequestId {
        self.request
    }

    fn ticket(&self) -> Option<u64> {
        self.ticket
    }

    fn queued_since(&self) -> Instant {
        self.queued_since
    }

    fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    fn start(&mut self, deadline: Instant) {
        self.deadline = Some(deadline);
    }

    fn poll(&mut self, context: &mut Context<'_>) -> Option<M> {
        match Pin::new(&mut self.receiver).poll(context) {
            Poll::Ready(Ok(value)) => self.map.take().map(|map| map(Ok(value))),
            Poll::Pending => None,
            Poll::Ready(Err(_)) => self
                .map
                .take()
                .map(|map| map(Err(ReplyFailure::WorkerStopped))),
        }
    }

    fn expire(&mut self) -> Option<M> {
        self.map.take().map(|map| map(Err(ReplyFailure::TimedOut)))
    }
}

/// Since when a queued request has seen the worker begin nothing: its own
/// queuing, or the last request the worker began, whichever is later.
fn waiting_since(queued: Instant, last_began: Option<Instant>) -> Instant {
    last_began.map_or(queued, |began| began.max(queued))
}

/// One elapsed deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReplyTimeout {
    /// Which worker owed the answer.
    pub(crate) worker: WorkerKind,
    /// The request that expired.
    pub(crate) request: RequestId,
}

/// Everything the polled worker replies produced in one pass.
pub(crate) struct ReplyBatch<M> {
    /// The mapped messages, answers and failures alike.
    pub(crate) messages: Vec<M>,
    /// The deadlines that elapsed in this pass.
    pub(crate) timeouts: Vec<ReplyTimeout>,
}

/// Every outstanding worker reply, with its deadline.
pub(crate) struct PendingReplies<M> {
    entries: Vec<Box<dyn PendingReply<M>>>,
    timeout: Duration,
    waker: Option<Waker>,
    /// The History worker's queue, once it runs.
    history_turns: Option<Box<dyn TurnSource>>,
}

impl<M> std::fmt::Debug for PendingReplies<M> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingReplies")
            .field("outstanding", &self.entries.len())
            .field("timeout", &self.timeout)
            .field("waker", &self.waker)
            .field("follows_history_queue", &self.history_turns.is_some())
            .finish()
    }
}

impl<M> PendingReplies<M> {
    pub(crate) const fn new(timeout: Duration) -> Self {
        Self {
            entries: Vec::new(),
            timeout,
            waker: None,
            history_turns: None,
        }
    }

    /// Time each History request from when the worker begins it.
    pub(crate) fn follow_history_queue(&mut self, turns: Box<dyn TurnSource>) {
        if let Some(waker) = &self.waker {
            turns.wake_on_begin(waker.clone());
        }
        self.history_turns = Some(turns);
    }

    fn queue_limit(&self) -> Duration {
        self.timeout.saturating_mul(QUEUE_LIMIT_TURNS)
    }

    pub(crate) fn with_waker(mut self, waker: Waker) -> Self {
        self.waker = Some(waker);
        self
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        let last_began = self
            .history_turns
            .as_ref()
            .and_then(|turns| turns.begun().1);
        self.entries
            .iter()
            .filter_map(|entry| {
                entry.deadline().or_else(|| {
                    entry.ticket().map(|_| {
                        waiting_since(entry.queued_since(), last_began) + self.queue_limit()
                    })
                })
            })
            .min()
    }

    /// Register one reply. `map` turns the answer — or the failure — into the
    /// message the service guards and translates.
    ///
    /// The deadline runs from now, unless the worker answers in turn and
    /// still owes an earlier reply: then it runs from that request's turn.
    pub(crate) fn register<T, F>(
        &mut self,
        worker: WorkerKind,
        request: RequestId,
        receiver: oneshot::Receiver<T>,
        map: F,
    ) where
        T: 'static,
        M: 'static,
        F: FnOnce(Result<T, ReplyFailure>) -> M + 'static,
    {
        let ticket = match (&self.history_turns, worker) {
            (Some(turns), WorkerKind::History) => Some(turns.sent()),
            _ => None,
        };
        let waits = ticket.is_some() || (answers_in_turn(worker) && self.owes(worker));
        let now = Instant::now();
        self.entries.push(Box::new(OneshotReply {
            worker,
            request,
            ticket,
            queued_since: now,
            deadline: (!waits).then(|| now + self.timeout),
            receiver,
            map: Some(map),
            marker: std::marker::PhantomData,
        }));
        // Prime the Future on the next host drain to register its waker.
        if let Some(waker) = &self.waker {
            waker.wake_by_ref();
        }
    }

    fn owes(&self, worker: WorkerKind) -> bool {
        self.entries.iter().any(|entry| entry.worker() == worker)
    }

    /// Start the deadline of each request that has reached the front of its
    /// worker's queue: the request ahead of it was answered, or given up on.
    /// Giving up counts, so a worker that never answers cannot hold the
    /// requests behind it forever.
    ///
    /// A worker that reports its queue says when it began each request, so
    /// that request is timed from then: a request ahead that ran past its
    /// own deadline is still holding the worker. One the worker has not
    /// begun after [`QUEUE_LIMIT_TURNS`] deadlines in which the worker began
    /// nothing fails, so a stuck worker cannot hold the requests behind it
    /// forever.
    fn start_turns(&mut self, now: Instant) {
        let begun = self.history_turns.as_ref().map(|turns| turns.begun());
        let limit = self.queue_limit();
        for index in 0..self.entries.len() {
            if self.entries[index].deadline().is_some() {
                continue;
            }
            if let (Some(ticket), Some((count, began_at))) = (self.entries[index].ticket(), begun) {
                if count >= ticket {
                    // Begun now, or answered already and a later one begun.
                    let from = if count == ticket {
                        began_at.unwrap_or(now)
                    } else {
                        now
                    };
                    self.entries[index].start(from + self.timeout);
                } else if now.saturating_duration_since(waiting_since(
                    self.entries[index].queued_since(),
                    began_at,
                )) >= limit
                {
                    self.entries[index].start(now);
                }
                continue;
            }
            let worker = self.entries[index].worker();
            if !self.entries[..index]
                .iter()
                .any(|ahead| ahead.worker() == worker)
            {
                self.entries[index].start(now + self.timeout);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Poll every outstanding reply once.
    pub(crate) fn poll(&mut self, now: Instant) -> ReplyBatch<M> {
        let mut messages = Vec::new();
        let mut timeouts = Vec::new();
        let mut retained: Vec<Box<dyn PendingReply<M>>> = Vec::with_capacity(self.entries.len());
        let mut context = Context::from_waker(self.waker.as_ref().unwrap_or(Waker::noop()));
        for mut entry in self.entries.drain(..) {
            if let Some(message) = entry.poll(&mut context) {
                messages.push(message);
                continue;
            }
            if entry.deadline().is_some_and(|deadline| now >= deadline) {
                timeouts.push(ReplyTimeout {
                    worker: entry.worker(),
                    request: entry.request(),
                });
                if let Some(message) = entry.expire() {
                    messages.push(message);
                }
                continue;
            }
            retained.push(entry);
        }
        self.entries = retained;
        self.start_turns(now);
        ReplyBatch { messages, timeouts }
    }

    /// Stop waiting for one request. Its receiver is dropped, so a worker
    /// that has not reached it yet can see that nobody wants the answer and
    /// skip it. No message is produced for it.
    pub(crate) fn retire(&mut self, worker: WorkerKind, request: RequestId) {
        self.entries
            .retain(|entry| entry.worker() != worker || entry.request() != request);
    }

    /// Fail every outstanding reply immediately (used during shutdown).
    pub(crate) fn drain_as_stopped(&mut self) -> Vec<M> {
        self.entries
            .drain(..)
            .filter_map(|mut entry| entry.expire())
            .collect()
    }
}

#[derive(Debug, Default)]
struct WatchState {
    pending: usize,
    deadline: Option<Instant>,
    stop: bool,
}

impl WatchState {
    /// A timed wait can return just before the scheduled instant on Windows.
    /// Only the current deadline can authorize a deadline wake. A polling
    /// tick is useful solely while a legacy channel still needs polling.
    fn take_wake(&mut self, now: Instant, timed_out: bool) -> bool {
        if self.deadline.is_some_and(|deadline| deadline <= now) {
            self.deadline = None;
            return true;
        }
        timed_out && self.pending > 0
    }
}

/// The shared "is anything outstanding" signal the watcher waits on.
#[derive(Debug, Default)]
pub(crate) struct WorkSignal {
    state: Mutex<WatchState>,
    changed: Condvar,
}

impl WorkSignal {
    fn lock(&self) -> std::sync::MutexGuard<'_, WatchState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Publish how many units of work are outstanding.
    #[cfg(test)]
    pub(crate) fn set_pending(&self, pending: usize) {
        self.set_schedule(pending, None);
    }

    pub(crate) fn set_schedule(&self, pending: usize, deadline: Option<Instant>) {
        let mut state = self.lock();
        if state.pending != pending || state.deadline != deadline {
            state.pending = pending;
            state.deadline = deadline;
            drop(state);
            self.changed.notify_all();
        }
    }

    fn stop(&self) {
        let mut state = self.lock();
        state.stop = true;
        drop(state);
        self.changed.notify_all();
    }
}

/// One thread that wakes the host while replies are outstanding.
pub(crate) struct ReplyWatcher {
    signal: Arc<WorkSignal>,
    running: Arc<AtomicBool>,
    finished: std::sync::mpsc::Receiver<()>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for ReplyWatcher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReplyWatcher")
            .field("running", &self.running.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl ReplyWatcher {
    pub(crate) fn start(queue: &Arc<EventQueue>, interval: Duration) -> Self {
        let signal = Arc::new(WorkSignal::default());
        let running = Arc::new(AtomicBool::new(true));
        let worker_signal = Arc::clone(&signal);
        let worker_running = Arc::clone(&running);
        let worker_queue = Arc::clone(queue);
        let (finished_tx, finished) = std::sync::mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("wfdiag-app-reply-watcher".to_string())
            .spawn(move || {
                loop {
                    let mut state = worker_signal.lock();
                    while !state.stop && state.pending == 0 && state.deadline.is_none() {
                        state = worker_signal
                            .changed
                            .wait(state)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                    if state.stop {
                        break;
                    }
                    let delay = state
                        .deadline
                        .map(|deadline| deadline.saturating_duration_since(Instant::now()));
                    let delay = if state.pending > 0 {
                        delay.map_or(interval, |delay| delay.min(interval))
                    } else {
                        delay.unwrap_or(interval)
                    };
                    let (mut state, timeout) = worker_signal
                        .changed
                        .wait_timeout(state, delay)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if state.stop {
                        break;
                    }
                    let wake = state.take_wake(Instant::now(), timeout.timed_out());
                    drop(state);
                    if wake {
                        worker_queue.wake();
                    }
                }
                worker_running.store(false, Ordering::Release);
                let _ = finished_tx.send(());
            })
            .ok();
        if worker.is_none() {
            running.store(false, Ordering::Release);
        }
        Self {
            signal,
            running,
            finished,
            worker,
        }
    }

    pub(crate) fn signal(&self) -> Arc<WorkSignal> {
        Arc::clone(&self.signal)
    }

    /// Stop the watcher and wait at most `budget` for it to exit.
    pub(crate) fn stop(&mut self, budget: Duration) -> bool {
        self.signal.stop();
        let Some(worker) = self.worker.take() else {
            return true;
        };
        if self.finished.recv_timeout(budget).is_err() {
            // Never block past the budget: hand the handle to a detached
            // reaper so the thread is still joined instead of leaked.
            std::thread::Builder::new()
                .name("wfdiag-app-watcher-reaper".to_string())
                .spawn(move || {
                    let _ = worker.join();
                })
                .ok();
            return false;
        }
        worker.join().is_ok()
    }
}

impl Drop for ReplyWatcher {
    fn drop(&mut self) {
        self.signal.stop();
        if let Some(worker) = self.worker.take() {
            std::thread::Builder::new()
                .name("wfdiag-app-watcher-reaper".to_string())
                .spawn(move || {
                    let _ = worker.join();
                })
                .ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PendingReplies, ReplyFailure, ReplyWatcher, WatchState};
    use crate::command::WorkerKind;
    use crate::event::EventQueue;
    use crate::ids::RequestId;
    use std::time::{Duration, Instant};
    use tokio::sync::oneshot;

    #[test]
    fn completion_wakes_the_host_without_a_polling_tick() {
        let queue = EventQueue::new(8);
        let events = crate::AppEventReceiver::new(std::sync::Arc::clone(&queue));
        let (wake_tx, wake_rx) = std::sync::mpsc::channel();
        events.set_wake_handler(wfdiag_ui_core::UiWakeHandler::new(move || {
            let _ = wake_tx.send(());
        }));
        let mut replies =
            PendingReplies::new(Duration::from_secs(30)).with_waker(std::task::Waker::from(queue));
        let (sender, receiver) = oneshot::channel();
        replies.register(
            WorkerKind::System,
            RequestId::from_raw(1),
            receiver,
            map_message,
        );
        wake_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("registration primes polling");
        assert_eq!(replies.poll(Instant::now()).messages.len(), 0);
        sender.send(7).unwrap();
        wake_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("completion wakes directly");
        assert_eq!(replies.poll(Instant::now()).messages, ["ok:7"]);
    }

    #[test]
    fn a_retired_request_closes_its_receiver_and_produces_no_message() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let (first_sender, first) = oneshot::channel();
        let (second_sender, second) = oneshot::channel();
        replies.register(
            WorkerKind::History,
            RequestId::from_raw(1),
            first,
            map_message,
        );
        replies.register(
            WorkerKind::History,
            RequestId::from_raw(2),
            second,
            map_message,
        );
        replies.retire(WorkerKind::History, RequestId::from_raw(1));
        assert!(first_sender.is_closed(), "the worker can see nobody waits");
        assert!(!second_sender.is_closed());
        assert_eq!(replies.len(), 1);
        second_sender.send(3).unwrap();
        assert_eq!(replies.poll(Instant::now()).messages, ["ok:3"]);
        // A request of another worker with the same number is left alone.
        let (other_sender, other) = oneshot::channel();
        replies.register(
            WorkerKind::System,
            RequestId::from_raw(2),
            other,
            map_message,
        );
        replies.retire(WorkerKind::History, RequestId::from_raw(2));
        assert!(!other_sender.is_closed());
    }

    #[test]
    fn early_and_superseded_timeouts_cannot_wake_a_deadline_only_wait() {
        let now = Instant::now();
        let first = now + Duration::from_nanos(1);
        let later = first + Duration::from_secs(1);
        let mut state = WatchState {
            deadline: Some(first),
            ..WatchState::default()
        };
        assert!(!state.take_wake(now, true));
        assert_eq!(state.deadline, Some(first));
        state.deadline = Some(later);
        assert!(!state.take_wake(first, true));
        assert_eq!(state.deadline, Some(later));
        assert!(state.take_wake(later, true));
        assert_eq!(state.deadline, None);
        assert!(!state.take_wake(later, true));
    }

    #[test]
    fn legacy_ticks_require_pending_work_and_do_not_consume_future_deadlines() {
        let now = Instant::now();
        let deadline = now + Duration::from_secs(1);
        let mut state = WatchState {
            pending: 1,
            deadline: Some(deadline),
            ..WatchState::default()
        };
        assert!(!state.take_wake(now, false));
        assert!(state.take_wake(now, true));
        assert_eq!(state.deadline, Some(deadline));
        state.pending = 0;
        assert!(!state.take_wake(now, true));
        assert!(state.take_wake(deadline, false));
        assert_eq!(state.deadline, None);
    }

    #[test]
    fn a_deadline_only_wait_does_not_tick_and_wakes_once_at_expiry() {
        let queue = EventQueue::new(8);
        let events = crate::AppEventReceiver::new(std::sync::Arc::clone(&queue));
        let (wake_tx, wake_rx) = std::sync::mpsc::channel();
        events.set_wake_handler(wfdiag_ui_core::UiWakeHandler::new(move || {
            let _ = wake_tx.send(Instant::now());
        }));
        let mut watcher = ReplyWatcher::start(&queue, Duration::from_millis(5));
        let deadline = Instant::now() + Duration::from_millis(100);
        watcher.signal().set_schedule(0, Some(deadline));
        let wake = wake_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("deadline wakes");
        assert!(wake >= deadline, "the watcher woke before its deadline");
        assert!(wake_rx.recv_timeout(Duration::from_millis(25)).is_err());
        assert!(watcher.stop(Duration::from_secs(1)));
    }

    fn map_message(result: Result<u8, ReplyFailure>) -> String {
        match result {
            Ok(value) => format!("ok:{value}"),
            Err(failure) => format!("err:{failure:?}"),
        }
    }

    #[test]
    fn a_reply_that_lands_is_delivered_once() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let (sender, receiver) = oneshot::channel();
        replies.register(
            WorkerKind::System,
            RequestId::from_raw(1),
            receiver,
            map_message,
        );
        assert_eq!(replies.poll(Instant::now()).messages.len(), 0);
        sender.send(7).expect("receiver is alive");
        let batch = replies.poll(Instant::now());
        assert_eq!(batch.messages, ["ok:7"]);
        assert_eq!(replies.len(), 0);
        assert_eq!(replies.poll(Instant::now()).messages.len(), 0);
    }

    #[test]
    fn a_dropped_sender_reports_the_worker_stopping() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let (sender, receiver) = oneshot::channel::<u8>();
        replies.register(
            WorkerKind::History,
            RequestId::from_raw(2),
            receiver,
            map_message,
        );
        drop(sender);
        let batch = replies.poll(Instant::now());
        assert_eq!(batch.messages, ["err:WorkerStopped"]);
        assert_eq!(batch.timeouts.len(), 0);
    }

    #[test]
    fn an_elapsed_deadline_produces_a_typed_timeout_instead_of_a_hang() {
        let mut replies = PendingReplies::new(Duration::from_millis(0));
        let (_sender, receiver) = oneshot::channel::<u8>();
        replies.register(
            WorkerKind::Provider,
            RequestId::from_raw(3),
            receiver,
            map_message,
        );
        let batch = replies.poll(Instant::now() + Duration::from_millis(1));
        assert_eq!(batch.messages, ["err:TimedOut"]);
        assert_eq!(batch.timeouts.len(), 1);
        assert_eq!(batch.timeouts[0].worker, WorkerKind::Provider);
        assert_eq!(batch.timeouts[0].request, RequestId::from_raw(3));
        assert_eq!(replies.len(), 0);
    }

    /// Ask `worker` for something it does not answer until the returned
    /// sender is used.
    fn ask(
        replies: &mut PendingReplies<String>,
        worker: WorkerKind,
        request: u64,
    ) -> oneshot::Sender<u8> {
        let (sender, receiver) = oneshot::channel();
        replies.register(worker, RequestId::from_raw(request), receiver, map_message);
        sender
    }

    /// No request given up on.
    const NOTHING: [u64; 0] = [];

    /// The requests one pass at `now` gives up on.
    fn given_up(replies: &mut PendingReplies<String>, now: Instant) -> Vec<u64> {
        let batch = replies.poll(now);
        assert_eq!(batch.messages.len(), batch.timeouts.len());
        batch
            .timeouts
            .iter()
            .map(|timeout| timeout.request.get())
            .collect()
    }

    /// A History queue the test moves by hand.
    #[derive(Clone, Default)]
    struct FakeQueue(std::sync::Arc<std::sync::Mutex<(u64, u64, Option<Instant>)>>);

    impl FakeQueue {
        fn send(&self) {
            self.0.lock().unwrap().0 += 1;
        }

        fn begin(&self, at: Instant) {
            let mut state = self.0.lock().unwrap();
            state.1 += 1;
            state.2 = Some(at);
        }
    }

    impl super::TurnSource for FakeQueue {
        fn sent(&self) -> u64 {
            self.0.lock().unwrap().0
        }

        fn begun(&self) -> (u64, Option<Instant>) {
            let state = self.0.lock().unwrap();
            (state.1, state.2)
        }

        fn wake_on_begin(&self, _waker: std::task::Waker) {}
    }

    fn ask_in_queue(
        replies: &mut PendingReplies<String>,
        queue: &FakeQueue,
        request: u64,
    ) -> oneshot::Sender<u8> {
        queue.send();
        ask(replies, WorkerKind::History, request)
    }

    /// #709: a save queued behind a read that ran past its own deadline is
    /// timed from when the worker begins the save, not from that deadline.
    #[test]
    fn a_save_behind_a_read_that_outlasts_two_deadlines_is_timed_from_its_own_start() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let queue = FakeQueue::default();
        replies.follow_history_queue(Box::new(queue.clone()));
        let asked = Instant::now();
        let at = |seconds| asked + Duration::from_secs(seconds);
        let _reading = ask_in_queue(&mut replies, &queue, 1);
        let saving = ask_in_queue(&mut replies, &queue, 2);
        queue.begin(asked);
        assert_eq!(given_up(&mut replies, at(1)), NOTHING);
        assert_eq!(given_up(&mut replies, at(31)), [1]);
        // The read is still running: the worker has not begun the save.
        assert_eq!(given_up(&mut replies, at(61)), NOTHING);
        assert_eq!(given_up(&mut replies, at(75)), NOTHING);
        queue.begin(at(80));
        assert_eq!(given_up(&mut replies, at(81)), NOTHING);
        saving.send(7).expect("the save is still awaited");
        let batch = replies.poll(at(100));
        assert_eq!(batch.messages, ["ok:7"]);
        assert_eq!(batch.timeouts.len(), 0);
    }

    #[test]
    fn a_request_the_worker_began_and_did_not_answer_times_out_from_its_start() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let queue = FakeQueue::default();
        replies.follow_history_queue(Box::new(queue.clone()));
        let asked = Instant::now();
        let at = |seconds| asked + Duration::from_secs(seconds);
        let _reading = ask_in_queue(&mut replies, &queue, 1);
        queue.begin(at(10));
        assert_eq!(given_up(&mut replies, at(11)), NOTHING);
        assert_eq!(replies.next_deadline(), Some(at(40)));
        assert_eq!(given_up(&mut replies, at(40)), [1]);
    }

    /// A queue that moves slowly never trips the stuck-worker limit: each
    /// request is timed from its own start.
    #[test]
    fn a_slow_queue_that_keeps_moving_fails_nothing_for_waiting() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let queue = FakeQueue::default();
        replies.follow_history_queue(Box::new(queue.clone()));
        let asked = Instant::now();
        let at = |seconds| asked + Duration::from_secs(seconds);
        let senders: Vec<_> = (1..=6)
            .map(|request| ask_in_queue(&mut replies, &queue, request))
            .collect();
        // Each request takes 25 s, inside its own 30 s.
        for (index, sender) in senders.into_iter().enumerate() {
            let began = at(25 * index as u64);
            queue.begin(began);
            assert_eq!(
                given_up(&mut replies, began + Duration::from_secs(1)),
                NOTHING
            );
            sender.send(1).expect("still awaited");
            let batch = replies.poll(began + Duration::from_secs(25));
            assert_eq!(
                (batch.messages.len(), batch.timeouts.len()),
                (1, 0),
                "request {}",
                index + 1
            );
        }
    }

    #[test]
    fn a_queue_the_worker_never_moves_still_fails_every_request() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let queue = FakeQueue::default();
        replies.follow_history_queue(Box::new(queue.clone()));
        let asked = Instant::now();
        let at = |seconds| asked + Duration::from_secs(seconds);
        let _held: Vec<_> = (1..=3)
            .map(|request| ask_in_queue(&mut replies, &queue, request))
            .collect();
        // Nothing begun: each waits the queue limit, then fails.
        let limit = replies.next_deadline().expect("a wake for the queue limit");
        assert!(limit >= asked + Duration::from_secs(120) && limit <= at(121));
        assert_eq!(given_up(&mut replies, at(119)), NOTHING);
        assert_eq!(
            given_up(&mut replies, at(121)),
            NOTHING,
            "the limit starts a deadline"
        );
        assert_eq!(given_up(&mut replies, at(121)), [1, 2, 3]);
    }

    #[test]
    fn a_save_queued_behind_a_long_read_is_timed_from_its_own_turn() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let asked = Instant::now();
        let _reading = ask(&mut replies, WorkerKind::History, 1);
        let saving = ask(&mut replies, WorkerKind::History, 2);
        // The read outlives its deadline. The worker has not reached the
        // save yet, so nothing says the save is late.
        assert_eq!(given_up(&mut replies, asked + Duration::from_secs(31)), [1]);
        assert_eq!(replies.len(), 1);
        // The worker gets to the save and answers it.
        saving.send(7).expect("the save is still awaited");
        let batch = replies.poll(asked + Duration::from_secs(45));
        assert_eq!(batch.messages, ["ok:7"]);
        assert_eq!(batch.timeouts.len(), 0);
        assert_eq!(replies.len(), 0);
    }

    #[test]
    fn a_worker_that_never_answers_still_fails_every_queued_request() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let asked = Instant::now();
        let _held: Vec<_> = (1..=3)
            .map(|request| ask(&mut replies, WorkerKind::History, request))
            .collect();
        let at = |seconds| asked + Duration::from_secs(seconds);
        assert_eq!(given_up(&mut replies, at(31)), [1]);
        // Each turn begins when the request ahead is given up on. Nothing
        // here tells a stuck worker from one still busy with that request,
        // so a request ahead that runs past two deadlines costs this one too.
        assert_eq!(given_up(&mut replies, at(60)), NOTHING);
        assert_eq!(given_up(&mut replies, at(61)), [2]);
        assert_eq!(given_up(&mut replies, at(90)), NOTHING);
        assert_eq!(given_up(&mut replies, at(91)), [3]);
        assert_eq!(replies.len(), 0);
    }

    #[test]
    fn a_request_asked_after_the_one_ahead_was_given_up_on_is_timed_from_asking() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let asked = Instant::now();
        let _reading = ask(&mut replies, WorkerKind::History, 1);
        assert_eq!(given_up(&mut replies, asked + Duration::from_secs(31)), [1]);
        // No reply is owed any more, so nothing shows whether the worker is
        // still busy with the read: the save gets an ordinary deadline.
        let _saving = ask(&mut replies, WorkerKind::History, 2);
        let limit = asked + Duration::from_secs(31);
        assert!(replies.next_deadline().is_some_and(|due| due < limit));
    }

    #[test]
    fn a_queued_request_is_timed_from_the_answer_to_the_one_ahead() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let asked = Instant::now();
        let reading = ask(&mut replies, WorkerKind::History, 1);
        let _saving = ask(&mut replies, WorkerKind::History, 2);
        let at = |seconds| asked + Duration::from_secs(seconds);
        // Only the request being worked on has a deadline to wake for.
        assert!(replies.next_deadline().is_some_and(|due| due < at(31)));
        reading.send(1).expect("the read is still awaited");
        assert_eq!(replies.poll(at(5)).messages, ["ok:1"]);
        assert_eq!(replies.next_deadline(), Some(at(35)));
        assert_eq!(given_up(&mut replies, at(34)), NOTHING);
        assert_eq!(given_up(&mut replies, at(35)), [2]);
    }

    #[test]
    fn requests_that_do_not_wait_for_each_other_keep_their_own_deadlines() {
        let mut replies = PendingReplies::new(Duration::from_secs(30));
        let asked = Instant::now();
        let _held = [
            ask(&mut replies, WorkerKind::Provider, 1),
            ask(&mut replies, WorkerKind::Provider, 2),
            ask(&mut replies, WorkerKind::Monitor, 3),
            // Another worker's outstanding requests do not delay History's.
            ask(&mut replies, WorkerKind::History, 4),
        ];
        assert_eq!(
            given_up(&mut replies, asked + Duration::from_secs(29)),
            NOTHING
        );
        assert_eq!(
            given_up(&mut replies, asked + Duration::from_secs(31)),
            [1, 2, 3, 4]
        );
    }

    #[test]
    fn the_watcher_starts_stops_and_never_outlives_its_budget() {
        let queue = EventQueue::new(8);
        let mut watcher = ReplyWatcher::start(&queue, Duration::from_millis(5));
        let signal = watcher.signal();
        signal.set_pending(1);
        std::thread::sleep(Duration::from_millis(30));
        signal.set_pending(0);
        assert!(watcher.stop(Duration::from_secs(2)));
    }
}
