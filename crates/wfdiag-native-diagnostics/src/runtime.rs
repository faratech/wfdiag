use futures::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;
use tokio::sync::Mutex;
use uuid::Uuid;
use wfdiag_ui_core::{
    DiagnosticTaskResult, TaskProgress, TaskProgressStatus, UiEvent, UiEventReceiver, UiEventSink,
    ui_event_bus,
};

/// Metadata used to validate a requested diagnostic scan before it replaces
/// the current usable session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticTask {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub admin_required: bool,
}

/// Framework-neutral output from one diagnostic executor invocation.
/// This is also the canonical input consumed by native issue detection.
pub use wfdiag_native_issues::{
    ScanEvidence, SharedScanEvidence, SharedTaskResult, TaskResult as DiagnosticOutput,
};

pub type DiagnosticFuture<'a> = Pin<Box<dyn Future<Output = DiagnosticOutput> + Send + 'a>>;

/// Injectable task runner used by the portable scan coordinator.
pub trait DiagnosticExecutor: Send + Sync {
    fn available_tasks(&self) -> Vec<DiagnosticTask>;
    fn execute(&self, task_id: String) -> DiagnosticFuture<'_>;

    /// A session may revoke its own permission to continue. Blocking
    /// collectors that cannot stop safely still finish before the run ends.
    /// Only the deep image check receives a meter (in tenths of a percent).
    fn execute_scoped(
        &self,
        task_id: String,
        _permitted: crate::network_path::ProbePermit,
        _progress: Option<tokio::sync::watch::Sender<u16>>,
    ) -> DiagnosticFuture<'_> {
        self.execute(task_id)
    }

    /// A local-only link sample. Native recording reads just the four fields
    /// used for connectivity comparisons. Existing executors can supply their
    /// usual adapter inventory.
    fn recording_adapters(&self) -> DiagnosticFuture<'_> {
        self.execute("network_adapter".into())
    }

    /// A time-limited, individually revocable connection check. The native
    /// executor also checks the permit inside each blocking operation.
    fn recording_probe(&self, permitted: crate::network_path::ProbePermit) -> DiagnosticFuture<'_> {
        Box::pin(async move {
            if permitted() {
                self.execute("network_path".into()).await
            } else {
                DiagnosticOutput {
                    success: false,
                    output: String::new(),
                    error: Some("Recording ended.".into()),
                    duration_ms: 0,
                }
            }
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanKind {
    Quick,
    Full,
    /// A fresh, explicitly reviewed list of built-in read-only checks.
    Checklist,
    /// A fresh, symptom-specific session with its own identity.
    Guided(wfdiag_native_issues::guidance::Symptom),
    #[default]
    Targeted,
}

/// Durable in-memory evidence for the current scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticSession {
    pub session_id: String,
    pub start_time: SystemTime,
    #[serde(default)]
    pub scan_kind: ScanKind,
    pub selected_tasks: Vec<String>,
    pub results: SharedScanEvidence,
}

#[derive(Debug, Default)]
struct CoordinatorState {
    current: Option<DiagnosticSession>,
    previous: Option<DiagnosticSession>,
    active_runners: HashMap<String, Arc<AtomicBool>>,
}

/// Complete results returned after a scan runner drains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticRunResult {
    pub session_id: String,
    /// Exact immutable result map also retained by the completed session.
    pub evidence: SharedScanEvidence,
    pub cancelled: bool,
    /// Time spent waiting for a collector slot, without its run time.
    #[cfg(feature = "validation")]
    pub queue_wait_ms: HashMap<String, u64>,
}

/// Errors from validation or session ownership checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticRuntimeError {
    NoValidTasks,
    NoActiveSession,
    SessionMismatch { expected: String, actual: String },
    AlreadyRunning { session_id: String },
}

impl std::fmt::Display for DiagnosticRuntimeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoValidTasks => formatter.write_str("no valid diagnostic tasks were provided"),
            Self::NoActiveSession => formatter.write_str("no active diagnostic session"),
            Self::SessionMismatch { expected, actual } => {
                write!(
                    formatter,
                    "session id mismatch: expected {expected}, got {actual}"
                )
            }
            Self::AlreadyRunning { session_id } => {
                write!(
                    formatter,
                    "diagnostics are already running for session {session_id}"
                )
            }
        }
    }
}

impl std::error::Error for DiagnosticRuntimeError {}

/// UI-framework-neutral diagnostic session coordinator.
///
/// The UI owns the receiver and may drain it from a `DispatcherQueue` callback.
/// The coordinator owns no runtime and can be driven from the application's
/// existing Tokio worker.
#[derive(Clone)]
pub struct DiagnosticRuntime {
    executor: Arc<dyn DiagnosticExecutor>,
    sink: Box<dyn UiEventSink>,
    state: Arc<Mutex<CoordinatorState>>,
}

impl std::fmt::Debug for DiagnosticRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DiagnosticRuntime")
            .finish_non_exhaustive()
    }
}

impl DiagnosticRuntime {
    /// Create a coordinator over an arbitrary event sink.
    #[must_use]
    pub fn new(executor: Arc<dyn DiagnosticExecutor>, sink: Box<dyn UiEventSink>) -> Self {
        Self {
            executor,
            sink,
            state: Arc::new(Mutex::new(CoordinatorState::default())),
        }
    }

    /// Create a coordinator and its native UI event receiver.
    #[must_use]
    pub fn with_event_bus(
        executor: Arc<dyn DiagnosticExecutor>,
        lossless_capacity: NonZeroUsize,
    ) -> (Self, UiEventReceiver) {
        let (publisher, receiver) = ui_event_bus(lossless_capacity);
        (Self::new(executor, Box::new(publisher)), receiver)
    }

    /// Return the executor's current task catalog for native task selection.
    #[must_use]
    pub fn available_tasks(&self) -> Vec<DiagnosticTask> {
        self.executor.available_tasks()
    }

    /// Validate a task selection and transactionally replace the visible
    /// session while retaining the previous usable evidence for rollback.
    ///
    /// # Errors
    ///
    /// Returns [`DiagnosticRuntimeError::NoValidTasks`] when none of the
    /// requested identifiers exist in the executor's task catalog.
    pub async fn start_session(
        &self,
        task_ids: Vec<String>,
        scan_kind: ScanKind,
    ) -> Result<String, DiagnosticRuntimeError> {
        let available: HashSet<String> = self
            .executor
            .available_tasks()
            .into_iter()
            .map(|task| task.id)
            .collect();
        let requested_count = task_ids.len();
        let selected_tasks: Vec<String> = task_ids
            .into_iter()
            .filter(|task_id| available.contains(task_id))
            .collect();
        if selected_tasks.is_empty()
            || (scan_kind == ScanKind::Checklist && selected_tasks.len() != requested_count)
        {
            return Err(DiagnosticRuntimeError::NoValidTasks);
        }

        let session_id = format!("scan_{}", Uuid::new_v4().simple());
        let session = DiagnosticSession {
            session_id: session_id.clone(),
            start_time: SystemTime::now(),
            scan_kind,
            selected_tasks,
            results: Arc::new(HashMap::new()),
        };

        let mut state = self.state.lock().await;
        state.previous = state.current.replace(session);
        Ok(session_id)
    }

    /// Run the tasks selected when the session was created.
    ///
    /// Queued tasks observe cancellation before execution; already-running
    /// tasks finish. Only results belonging to the still-current session may
    /// mutate its evidence, preventing a draining old scan from contaminating
    /// a newly started one.
    ///
    /// # Errors
    ///
    /// Returns a session ownership error when the requested session is not
    /// current, or [`DiagnosticRuntimeError::AlreadyRunning`] when it already
    /// has an active runner.
    #[allow(clippy::too_many_lines)]
    pub async fn run_session(
        &self,
        session_id: String,
        max_concurrent: usize,
    ) -> Result<DiagnosticRunResult, DiagnosticRuntimeError> {
        struct ActiveRunnerGuard {
            state: Arc<Mutex<CoordinatorState>>,
            session_id: String,
            stopped: Arc<AtomicBool>,
            armed: bool,
        }

        impl Drop for ActiveRunnerGuard {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                self.stopped.store(true, Ordering::Release);
                let state = Arc::clone(&self.state);
                let session_id = std::mem::take(&mut self.session_id);
                if let Ok(mut guard) = state.try_lock() {
                    guard.active_runners.remove(&session_id);
                } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let mut guard = state.lock().await;
                        guard.active_runners.remove(&session_id);
                    });
                }
            }
        }

        let stopped = Arc::new(AtomicBool::new(false));
        let selected_tasks = {
            let mut state = self.state.lock().await;
            let session = state
                .current
                .as_ref()
                .ok_or(DiagnosticRuntimeError::NoActiveSession)?;
            if session.session_id != session_id {
                return Err(DiagnosticRuntimeError::SessionMismatch {
                    expected: session.session_id.clone(),
                    actual: session_id,
                });
            }
            let selected = session.selected_tasks.clone();
            let std::collections::hash_map::Entry::Vacant(slot) =
                state.active_runners.entry(session_id.clone())
            else {
                return Err(DiagnosticRuntimeError::AlreadyRunning { session_id });
            };
            slot.insert(Arc::clone(&stopped));
            selected
        };
        let mut active_guard = ActiveRunnerGuard {
            state: Arc::clone(&self.state),
            session_id: session_id.clone(),
            stopped: Arc::clone(&stopped),
            armed: true,
        };

        let max_concurrent = max_concurrent.clamp(1, 16);
        let task_metadata: Arc<HashMap<String, DiagnosticTask>> = Arc::new(
            self.executor
                .available_tasks()
                .into_iter()
                .map(|task| (task.id.clone(), task))
                .collect(),
        );

        let expected_task_ids = selected_tasks.clone();
        let selected_tasks = crate::deadlines::start_order(selected_tasks);
        #[cfg(feature = "validation")]
        let mut queue_wait_ms = HashMap::new();
        #[cfg(feature = "validation")]
        let queued = std::time::Instant::now();
        // buffer_unordered pulls a new item only when a slot becomes free.
        let futures = selected_tasks.into_iter().map(|task_id| {
            #[cfg(feature = "validation")]
            queue_wait_ms.insert(
                task_id.clone(),
                u64::try_from(queued.elapsed().as_millis()).unwrap_or(u64::MAX),
            );
            let runtime = self.clone();
            let task_metadata = Arc::clone(&task_metadata);
            let session_id = session_id.clone();
            let signal = Arc::clone(&stopped);
            async move {
                if signal.load(Ordering::Acquire) {
                    return None;
                }

                let Some(task) = task_metadata.get(&task_id) else {
                    let _ = runtime
                        .publish_progress(
                            &session_id,
                            &task_id,
                            TaskProgressStatus::Failed,
                            None,
                            Some(false),
                        )
                        .await;
                    return None;
                };

                if runtime
                    .publish_progress(
                        &session_id,
                        &task_id,
                        TaskProgressStatus::Running,
                        Some(task.name.clone()),
                        None,
                    )
                    .await
                    .is_err()
                {
                    return None;
                }

                // Event delivery can wait for capacity. Recheck permission
                // before starting a collector after that wait.
                if signal.load(Ordering::Acquire) {
                    return None;
                }
                let permitted = Arc::new(move || !signal.load(Ordering::Acquire));
                let output: SharedTaskResult =
                    Arc::new(runtime.collect_task(&session_id, task, permitted).await);

                let result_event = UiEvent::DiagnosticResult(DiagnosticTaskResult::new(
                    session_id.clone(),
                    task_id.clone(),
                    Arc::clone(&output),
                ));
                if runtime.sink.publish(result_event).await.is_err() {
                    return None;
                }

                if runtime
                    .publish_progress(
                        &session_id,
                        &task_id,
                        if output.success {
                            TaskProgressStatus::Completed
                        } else {
                            TaskProgressStatus::Failed
                        },
                        None,
                        Some(output.success),
                    )
                    .await
                    .is_err()
                {
                    return None;
                }

                Some((task_id, output))
            }
        });

        let evidence: SharedScanEvidence = Arc::new(
            stream::iter(futures)
                .buffer_unordered(max_concurrent)
                .filter_map(async |result| result)
                .collect::<ScanEvidence>()
                .await,
        );

        let cancelled = {
            let mut state = self.state.lock().await;
            let cancelled = stopped.load(Ordering::Acquire);
            state.active_runners.remove(&session_id);
            active_guard.armed = false;
            if state
                .current
                .as_ref()
                .is_some_and(|session| session.session_id == session_id)
            {
                let incomplete = expected_task_ids
                    .iter()
                    .any(|task_id| !evidence.contains_key(task_id));
                if incomplete {
                    state.current = state.previous.take();
                } else {
                    if let Some(session) = state.current.as_mut() {
                        session.results = Arc::clone(&evidence);
                    }
                    state.previous = None;
                }
            }
            cancelled
        };

        Ok(DiagnosticRunResult {
            session_id,
            evidence,
            cancelled,
            #[cfg(feature = "validation")]
            queue_wait_ms,
        })
    }

    /// Request task-granular cancellation and immediately restore the prior
    /// complete scan if the requested session is the visible replacement.
    ///
    /// # Errors
    ///
    /// Returns a session ownership error when no matching current session
    /// exists.
    pub async fn cancel_session(&self, session_id: &str) -> Result<(), DiagnosticRuntimeError> {
        let mut state = self.state.lock().await;
        let Some(current) = state.current.as_ref() else {
            return Err(DiagnosticRuntimeError::NoActiveSession);
        };
        if current.session_id != session_id {
            return Err(DiagnosticRuntimeError::SessionMismatch {
                expected: current.session_id.clone(),
                actual: session_id.to_string(),
            });
        }

        // Only a live runner can consume a cancellation marker. A session
        // stopped before launch or after completion has no task to notify.
        let runner = state.active_runners.get(session_id);
        if let Some(signal) = runner {
            signal.store(true, Ordering::Release);
        }
        let incomplete = state.current.as_ref().is_some_and(|session| {
            session
                .selected_tasks
                .iter()
                .any(|task_id| !session.results.contains_key(task_id))
        });
        if runner.is_some() || incomplete {
            state.current = state.previous.take();
        }
        Ok(())
    }

    /// Return a snapshot only when the caller still owns the visible session.
    ///
    /// Contract (2026-08-31): the evidence map is published ONCE, when the
    /// run finishes, shared with the terminal `DiagnosticRunResult` via one
    /// `Arc`. Mid-run callers see the session's pre-run (empty) map, not a
    /// growing one; incremental progress reaches the UI exclusively through
    /// per-task `UiEvent::DiagnosticResult` events, which the native shell
    /// accumulates itself. Do not add mid-run consumers of this method.
    ///
    /// # Errors
    ///
    /// Returns a session ownership error when no matching current session
    /// exists.
    pub async fn session_results(
        &self,
        session_id: &str,
    ) -> Result<SharedScanEvidence, DiagnosticRuntimeError> {
        let state = self.state.lock().await;
        let current = state
            .current
            .as_ref()
            .ok_or(DiagnosticRuntimeError::NoActiveSession)?;
        if current.session_id != session_id {
            return Err(DiagnosticRuntimeError::SessionMismatch {
                expected: current.session_id.clone(),
                actual: session_id.to_string(),
            });
        }
        Ok(Arc::clone(&current.results))
    }

    #[must_use]
    pub async fn current_session(&self) -> Option<DiagnosticSession> {
        self.state.lock().await.current.clone()
    }

    /// Deliver only numeric progress on the existing session-bound event
    /// stream. A watch channel coalesces updates if the UI is busy.
    async fn collect_task(
        &self,
        session: &str,
        task: &DiagnosticTask,
        permitted: crate::network_path::ProbePermit,
    ) -> DiagnosticOutput {
        use futures::future::{Either, select};
        if task.id != wfdiag_native_issues::windows_image::DEEP {
            return self
                .executor
                .execute_scoped(task.id.clone(), permitted, None)
                .await;
        }
        let (tx, mut rx) = tokio::sync::watch::channel(0);
        let mut work = self
            .executor
            .execute_scoped(task.id.clone(), permitted, Some(tx));
        let mut displayed = 0;
        loop {
            work = match select(work, Box::pin(rx.changed())).await {
                Either::Left((result, _)) => return result,
                Either::Right((Err(_), work)) => return work.await,
                Either::Right((Ok(()), work)) => work,
            };
            let value = *rx.borrow_and_update();
            if value <= displayed || value > 1000 {
                continue;
            }
            displayed = value;
            let name = format!("{} · {}.{}%", task.name, value / 10, value % 10);
            let _ = self
                .publish_progress(
                    session,
                    &task.id,
                    TaskProgressStatus::Running,
                    Some(name),
                    None,
                )
                .await;
        }
    }

    async fn publish_progress(
        &self,
        session_id: &str,
        task_id: &str,
        status: TaskProgressStatus,
        task_name: Option<String>,
        success: Option<bool>,
    ) -> Result<(), ()> {
        self.sink
            .publish(UiEvent::TaskProgress(TaskProgress {
                session_id: session_id.to_string(),
                task_id: task_id.to_string(),
                status,
                task_name,
                success,
            }))
            .await
            .map(|_| ())
            .map_err(|_| ())
    }
}

/// Windows native coordinator constructor kept separate so portable tests do
/// not need a Windows target.
#[cfg(windows)]
pub struct NativeDiagnosticRuntime;

#[cfg(windows)]
impl NativeDiagnosticRuntime {
    /// Create native collectors and a typed receiver for the owning UI thread.
    #[must_use]
    pub fn start(lossless_capacity: NonZeroUsize) -> (DiagnosticRuntime, UiEventReceiver) {
        DiagnosticRuntime::with_event_bus(
            Arc::new(crate::NativeDiagnosticExecutor),
            lossless_capacity,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;
    use tokio::sync::Semaphore;

    struct FakeExecutor {
        tasks: Vec<DiagnosticTask>,
        executed: Arc<StdMutex<Vec<String>>>,
        slow_started: Arc<Semaphore>,
        slow_release: Arc<Semaphore>,
    }

    impl FakeExecutor {
        fn new() -> Self {
            Self {
                tasks: ["base", "slow", "queued"]
                    .into_iter()
                    .map(|id| DiagnosticTask {
                        id: id.to_string(),
                        name: format!("Task {id}"),
                        description: format!("Test task {id}"),
                        category: "Test".to_string(),
                        admin_required: false,
                    })
                    .collect(),
                executed: Arc::new(StdMutex::new(Vec::new())),
                slow_started: Arc::new(Semaphore::new(0)),
                slow_release: Arc::new(Semaphore::new(0)),
            }
        }
    }

    impl DiagnosticExecutor for FakeExecutor {
        fn available_tasks(&self) -> Vec<DiagnosticTask> {
            self.tasks.clone()
        }

        fn execute_scoped(
            &self,
            task_id: String,
            permitted: crate::network_path::ProbePermit,
            progress: Option<tokio::sync::watch::Sender<u16>>,
        ) -> DiagnosticFuture<'_> {
            let Some(tx) = progress else {
                return self.execute(task_id);
            };
            Box::pin(async move {
                assert_eq!(task_id, wfdiag_native_issues::windows_image::DEEP);
                assert!(permitted());
                tx.send(417).unwrap();
                self.slow_started.add_permits(1);
                while permitted() {
                    tokio::task::yield_now().await;
                }
                DiagnosticOutput {
                    success: false,
                    error: Some("Image scan cancelled.".into()),
                    output: String::new(),
                    duration_ms: 12,
                }
            })
        }

        fn execute(&self, task_id: String) -> DiagnosticFuture<'_> {
            Box::pin(async move {
                self.executed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(task_id.clone());
                if task_id == "slow" {
                    self.slow_started.add_permits(1);
                    self.slow_release
                        .acquire()
                        .await
                        .expect("test release semaphore remains open")
                        .forget();
                }
                DiagnosticOutput {
                    success: true,
                    output: format!("{{\"task\":\"{task_id}\"}}"),
                    error: None,
                    duration_ms: 7,
                }
            })
        }
    }

    fn capacity() -> NonZeroUsize {
        NonZeroUsize::new(32).expect("test capacity is non-zero")
    }

    #[tokio::test]
    async fn cancel_without_an_active_runner_leaves_no_marker() {
        let (runtime, _rx) =
            DiagnosticRuntime::with_event_bus(Arc::new(FakeExecutor::new()), capacity());
        for finished in [false, true] {
            let id = runtime
                .start_session(vec!["base".into()], ScanKind::Quick)
                .await
                .unwrap();
            if finished {
                runtime.run_session(id.clone(), 1).await.unwrap();
            }
            runtime.cancel_session(&id).await.unwrap();
            assert_eq!(runtime.state.lock().await.active_runners.len(), 0);
        }
    }

    #[tokio::test]
    async fn validates_selection_and_delivers_complete_results_without_a_ui_framework() {
        let executor = Arc::new(FakeExecutor::new());
        let (runtime, receiver) = DiagnosticRuntime::with_event_bus(executor, capacity());

        assert_eq!(
            runtime
                .start_session(vec!["missing".into()], ScanKind::Quick)
                .await,
            Err(DiagnosticRuntimeError::NoValidTasks)
        );

        let session_id = runtime
            .start_session(vec!["base".into(), "missing".into()], ScanKind::Quick)
            .await
            .unwrap();
        let run = runtime.run_session(session_id.clone(), 1).await.unwrap();
        assert_eq!(run.evidence.len(), 1);
        assert!(!run.cancelled);
        let session_evidence = runtime.session_results(&session_id).await.unwrap();
        assert_eq!(session_evidence["base"].output, "{\"task\":\"base\"}");
        assert!(Arc::ptr_eq(&run.evidence, &session_evidence));

        let events = receiver.drain();
        let UiEvent::DiagnosticResult(delivered) = &events[0] else {
            panic!("the first lossless event should be the diagnostic result")
        };
        assert!(Arc::ptr_eq(&delivered.result, &run.evidence["base"]));
        assert_eq!(
            events,
            vec![
                UiEvent::DiagnosticResult(DiagnosticTaskResult::new(
                    session_id.clone(),
                    "base",
                    Arc::clone(&run.evidence["base"]),
                )),
                UiEvent::TaskProgress(TaskProgress {
                    session_id,
                    task_id: "base".into(),
                    status: TaskProgressStatus::Completed,
                    task_name: None,
                    success: Some(true),
                }),
            ]
        );
    }

    #[tokio::test]
    async fn completed_session_serializes_shared_evidence_with_the_legacy_shape() {
        let executor = Arc::new(FakeExecutor::new());
        let (runtime, _receiver) = DiagnosticRuntime::with_event_bus(executor, capacity());
        let session_id = runtime
            .start_session(vec!["base".into()], ScanKind::Quick)
            .await
            .unwrap();
        let run = runtime.run_session(session_id.clone(), 1).await.unwrap();
        let session = runtime.current_session().await.unwrap();

        assert!(Arc::ptr_eq(&session.results, &run.evidence));
        assert_eq!(
            serde_json::to_value(&session).unwrap()["results"]["base"],
            serde_json::json!({
                "success": true,
                "output": "{\"task\":\"base\"}",
                "error": null,
                "duration_ms": 7
            })
        );
    }

    #[tokio::test]
    async fn cancellation_restores_previous_evidence_and_skips_queued_tasks() {
        let executor = Arc::new(FakeExecutor::new());
        let executed = Arc::clone(&executor.executed);
        let started = Arc::clone(&executor.slow_started);
        let release = Arc::clone(&executor.slow_release);
        let (runtime, receiver) = DiagnosticRuntime::with_event_bus(executor, capacity());

        let previous_id = runtime
            .start_session(vec!["base".into()], ScanKind::Quick)
            .await
            .unwrap();
        runtime.run_session(previous_id.clone(), 1).await.unwrap();
        let _ = receiver.drain();

        let replacement_id = runtime
            .start_session(vec!["slow".into(), "queued".into()], ScanKind::Full)
            .await
            .unwrap();
        let running = {
            let runtime = runtime.clone();
            let session_id = replacement_id.clone();
            tokio::spawn(async move { runtime.run_session(session_id, 1).await })
        };

        started
            .acquire()
            .await
            .expect("slow task announces start")
            .forget();
        runtime.cancel_session(&replacement_id).await.unwrap();
        release.add_permits(1);

        let result = running.await.unwrap().unwrap();
        assert!(result.cancelled);
        assert_eq!(
            runtime.current_session().await.unwrap().session_id,
            previous_id
        );
        assert_eq!(
            executed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_slice(),
            ["base", "slow"]
        );
    }

    #[tokio::test]
    async fn an_active_image_scan_reports_progress_and_observes_stop_without_a_timeout() {
        use std::time::Duration;
        use wfdiag_native_issues::windows_image::DEEP;
        let mut executor = FakeExecutor::new();
        executor.tasks.push(DiagnosticTask {
            id: DEEP.into(),
            name: "Image".into(),
            ..executor.tasks[0].clone()
        });
        let executed = Arc::clone(&executor.executed);
        let (runtime, receiver) = DiagnosticRuntime::with_event_bus(Arc::new(executor), capacity());
        let id = runtime
            .start_session(vec![DEEP.into(), "queued".into()], ScanKind::Full)
            .await
            .unwrap();
        let worker = {
            let runtime = runtime.clone();
            let id = id.clone();
            tokio::spawn(async move { runtime.run_session(id, 1).await })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if receiver.drain().iter().any(|e| matches!(e, UiEvent::TaskProgress(p)
                    if p.session_id == id && p.task_id == DEEP && p.status == TaskProgressStatus::Running
                    && p.task_name.as_deref() == Some("Image · 41.7%"))) {
                    break;
                }
                tokio::task::yield_now().await;
            }
            runtime.cancel_session(&id).await.unwrap();
            assert!(worker.await.unwrap().unwrap().cancelled);
        }).await.expect("no external release or five-minute timeout needed to stop");
        assert!(runtime.current_session().await.is_none());
        assert_eq!(executed.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn rejects_a_second_runner_for_the_same_session() {
        let executor = Arc::new(FakeExecutor::new());
        let started = Arc::clone(&executor.slow_started);
        let release = Arc::clone(&executor.slow_release);
        let (runtime, _receiver) = DiagnosticRuntime::with_event_bus(executor, capacity());
        let session_id = runtime
            .start_session(vec!["slow".into()], ScanKind::Targeted)
            .await
            .unwrap();

        let first = {
            let runtime = runtime.clone();
            let session_id = session_id.clone();
            tokio::spawn(async move { runtime.run_session(session_id, 1).await })
        };
        started
            .acquire()
            .await
            .expect("slow task announces start")
            .forget();

        assert_eq!(
            runtime.run_session(session_id.clone(), 1).await,
            Err(DiagnosticRuntimeError::AlreadyRunning {
                session_id: session_id.clone()
            })
        );
        release.add_permits(1);
        first.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn session_evidence_publishes_once_at_the_end_while_events_stream_incrementally() {
        let executor = Arc::new(FakeExecutor::new());
        let (runtime, receiver) = DiagnosticRuntime::with_event_bus(executor.clone(), capacity());
        let session_id = runtime
            .start_session(vec!["slow".into(), "base".into()], ScanKind::Quick)
            .await
            .unwrap();

        let run_runtime = runtime.clone();
        let run_session_id = session_id.clone();
        let run = tokio::spawn(async move {
            run_runtime
                .run_session(run_session_id, 1)
                .await
                .expect("run completes once the slow task is released")
        });

        // max_concurrent=1 keeps "base" behind "slow", so holding the slow
        // task parks the whole run after its first task has started.
        executor
            .slow_started
            .acquire()
            .await
            .expect("test start semaphore remains open")
            .forget();

        let mid_run = runtime.session_results(&session_id).await.unwrap();
        assert!(
            mid_run.is_empty(),
            "the evidence map must stay empty while the run is in flight; \
             incremental progress is delivered via per-task UI events"
        );

        // Release the slow task; the run then completes "base" and finishes.
        executor.slow_release.add_permits(1);
        let run = run.await.expect("run task joins");
        let final_results = runtime.session_results(&session_id).await.unwrap();
        assert_eq!(final_results.len(), 2);
        assert!(Arc::ptr_eq(&run.evidence, &final_results));

        // Per-task results reached the event stream incrementally, in
        // completion order, while the map itself was withheld until the end.
        let delivered: Vec<String> = receiver
            .drain()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::DiagnosticResult(result) => Some(result.task_id),
                _ => None,
            })
            .collect();
        assert_eq!(delivered, ["slow".to_string(), "base".to_string()]);
    }
}
