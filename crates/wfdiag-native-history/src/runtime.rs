use crate::{
    ComparisonResult, ComparisonSummary, DiagnosticTask, ScanRecord, ScanStorage, ScanSummary,
    TaskDiffDetail, TaskTrend,
};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use wfdiag_native_issues::guidance::Case;

pub type HistoryReply<T> = oneshot::Receiver<Result<T, String>>;

/// Settings and task metadata providers for one history worker.
///
/// Both callbacks are evaluated lazily by `ScanStorage`: retention changes
/// take effect on the next save, while diagnostic labels used for comparisons
/// always reflect the current executor catalog.
#[derive(Clone)]
pub struct HistoryRuntimeConfig {
    pub storage_dir: PathBuf,
    retention_provider: Arc<dyn Fn() -> (bool, u32) + Send + Sync>,
    task_catalog_provider: Arc<dyn Fn() -> Vec<DiagnosticTask> + Send + Sync>,
}

impl std::fmt::Debug for HistoryRuntimeConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HistoryRuntimeConfig")
            .field("storage_dir", &self.storage_dir)
            .finish_non_exhaustive()
    }
}

impl HistoryRuntimeConfig {
    #[must_use]
    pub fn new<R, C>(storage_dir: PathBuf, retention_provider: R, task_catalog_provider: C) -> Self
    where
        R: Fn() -> (bool, u32) + Send + Sync + 'static,
        C: Fn() -> Vec<DiagnosticTask> + Send + Sync + 'static,
    {
        Self {
            storage_dir,
            retention_provider: Arc::new(retention_provider),
            task_catalog_provider: Arc::new(task_catalog_provider),
        }
    }

    /// Use the exact shipping history path and default 30-scan retention.
    /// A native settings service should prefer [`Self::new`] and inject its
    /// live retention callback.
    ///
    /// # Errors
    ///
    /// Returns the same structured string error as `ScanStorage` when
    /// `APPDATA` is unavailable.
    pub fn shipping_defaults() -> Result<Self, String> {
        Ok(Self::new(
            ScanStorage::default_storage_directory()?,
            || (true, 30),
            Vec::new,
        ))
    }
}

enum HistoryCommand {
    KnownGood(
        crate::KnownGood,
        oneshot::Sender<Result<Option<Case>, String>>,
    ),
    Cases(oneshot::Sender<Result<Vec<Case>, String>>),
    UpdateCase(Box<Case>, oneshot::Sender<Result<(), String>>),
    SaveTracked {
        scan: ScanRecord,
        reply: oneshot::Sender<Result<crate::SaveOutcome, String>>,
    },
    Save {
        scan: ScanRecord,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Inventory {
        verification: Option<crate::Verification>,
        reply: oneshot::Sender<Result<Option<crate::HistoryInventory>, String>>,
    },
    List {
        reply: oneshot::Sender<Result<Vec<ScanSummary>, String>>,
    },
    Load {
        scan_id: String,
        reply: oneshot::Sender<Result<ScanRecord, String>>,
    },
    Compare {
        current_id: String,
        previous_id: String,
        reply: oneshot::Sender<Result<ComparisonResult, String>>,
    },
    CompareCurrentToLatest {
        // Arc: the record carries every result body and must not be copied
        // into the command channel just to be handed to storage.
        current: std::sync::Arc<ScanRecord>,
        reply: oneshot::Sender<Result<Option<ComparisonResult>, String>>,
    },
    CompareSummary {
        current_id: String,
        previous_id: String,
        reply: oneshot::Sender<Result<ComparisonSummary, String>>,
    },
    TaskDiff {
        current_id: String,
        previous_id: String,
        task_id: String,
        reply: oneshot::Sender<Result<TaskDiffDetail, String>>,
    },
    UpdateTags {
        scan_id: String,
        tags: Vec<String>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    UpdateLabel {
        scan_id: String,
        label: Option<String>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Trends {
        limit: usize,
        reply: oneshot::Sender<Result<Vec<TaskTrend>, String>>,
    },
    Delete {
        scan_id: String,
        at: crate::Timestamp,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Clear {
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Answered once every request queued before it has run.
    Barrier(std_mpsc::Sender<()>),
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryRuntimeError {
    WorkerStopped,
}

impl std::fmt::Display for HistoryRuntimeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WorkerStopped => formatter.write_str("native history worker stopped"),
        }
    }
}

impl std::error::Error for HistoryRuntimeError {}

/// Set once the worker thread has exited, whoever asked it to stop.
#[derive(Default)]
struct Exited {
    done: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
}

impl Exited {
    fn mark(&self) {
        *self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    /// Whether the worker has exited, waiting up to `budget` for it.
    fn wait(&self, budget: Duration) -> bool {
        let done = self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (done, _) = self
            .changed
            .wait_timeout_while(done, budget, |done| !*done)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *done
    }
}

/// Join a stopped worker on a detached thread so the caller never blocks,
/// and record that it exited.
fn reap_worker(worker: JoinHandle<()>, exited: Arc<Exited>) {
    let _ = std::thread::Builder::new()
        .name("wfdiag-history-reaper".to_string())
        .spawn(move || {
            let _ = worker.join();
            exited.mark();
        });
}

/// Dedicated scan-history worker for native UI shells.
///
/// Every request method only allocates a Tokio oneshot and enqueues on an
/// unbounded control channel. DPAPI, JSON and filesystem operations never run
/// on the caller (normally `WinUI`) thread. Receivers may be awaited by any
/// application worker and their results marshalled through `DispatcherQueue`.
pub struct NativeHistoryRuntime {
    commands: mpsc::UnboundedSender<HistoryCommand>,
    // Shared handles stop the one worker, so taking it needs no `&mut`.
    worker: std::sync::Mutex<Option<JoinHandle<()>>>,
    exited: Arc<Exited>,
}

impl NativeHistoryRuntime {
    /// Start the dedicated worker and synchronously verify storage can open.
    ///
    /// # Errors
    ///
    /// Returns if the thread/runtime cannot be created, initialization fails,
    /// or the worker does not acknowledge startup within five seconds.
    #[allow(clippy::too_many_lines)]
    pub fn start(config: HistoryRuntimeConfig) -> io::Result<Self> {
        let (commands, mut command_receiver) = mpsc::unbounded_channel();
        let (startup_sender, startup_receiver) = std_mpsc::sync_channel(1);

        let worker = std::thread::Builder::new()
            .name("wfdiag-native-history".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = startup_sender.send(Err(error.to_string()));
                        return;
                    }
                };

                let retention = Arc::clone(&config.retention_provider);
                let catalog = Arc::clone(&config.task_catalog_provider);
                let storage = match ScanStorage::new_in(
                    config.storage_dir,
                    move || retention(),
                    move || catalog(),
                ) {
                    Ok(storage) => storage,
                    Err(error) => {
                        let _ = startup_sender.send(Err(error));
                        return;
                    }
                };
                let _ = startup_sender.send(Ok::<(), String>(()));

                runtime.block_on(async move {
                    while let Some(command) = command_receiver.recv().await {
                        match command {
                            HistoryCommand::KnownGood(action, reply) => {
                                let _ = reply.send(storage.known_good(action));
                            }
                            HistoryCommand::Cases(reply) => {
                                let _ = reply.send(storage.recent_cases());
                            }
                            HistoryCommand::UpdateCase(case, reply) => {
                                let _ = reply.send(storage.update_case(*case));
                            }
                            HistoryCommand::SaveTracked { scan, reply } => {
                                let _ = reply.send(storage.save_scan_tracked(&scan));
                            }
                            HistoryCommand::Save { scan, reply } => {
                                let _ = reply.send(storage.save_scan(&scan));
                            }
                            HistoryCommand::Inventory {
                                verification,
                                reply,
                            } => {
                                if !reply.is_closed() {
                                    let listing = match verification {
                                        Some(token) => storage.verify(&token),
                                        None => storage.inventory().map(Some),
                                    };
                                    let _ = reply.send(listing);
                                }
                            }
                            HistoryCommand::List { reply } => {
                                let _ = reply.send(storage.list_scans());
                            }
                            HistoryCommand::Load { scan_id, reply } => {
                                let _ = reply.send(storage.load_scan(&scan_id));
                            }
                            HistoryCommand::Compare {
                                current_id,
                                previous_id,
                                reply,
                            } => {
                                let _ =
                                    reply.send(storage.compare_scans(&current_id, &previous_id));
                            }
                            HistoryCommand::CompareCurrentToLatest { current, reply } => {
                                let _ =
                                    reply.send(storage.compare_current_to_latest_stored(current));
                            }
                            HistoryCommand::CompareSummary {
                                current_id,
                                previous_id,
                                reply,
                            } => {
                                let _ = reply
                                    .send(storage.compare_scans_summary(&current_id, &previous_id));
                            }
                            HistoryCommand::TaskDiff {
                                current_id,
                                previous_id,
                                task_id,
                                reply,
                            } => {
                                let _ = reply.send(storage.scan_task_diff(
                                    &current_id,
                                    &previous_id,
                                    &task_id,
                                ));
                            }
                            HistoryCommand::UpdateTags {
                                scan_id,
                                tags,
                                reply,
                            } => {
                                let _ = reply.send(storage.update_tags(&scan_id, tags));
                            }
                            HistoryCommand::UpdateLabel {
                                scan_id,
                                label,
                                reply,
                            } => {
                                let _ = reply.send(storage.update_label(&scan_id, label));
                            }
                            HistoryCommand::Trends { limit, reply } => {
                                let _ = reply.send(storage.task_failure_trends(limit));
                            }
                            HistoryCommand::Delete { scan_id, at, reply } => {
                                let _ = reply.send(storage.delete_scan(&scan_id, at));
                            }
                            HistoryCommand::Clear { reply } => {
                                let _ = reply.send(storage.clear_history());
                            }
                            HistoryCommand::Barrier(reached) => {
                                let _ = reached.send(());
                            }
                            HistoryCommand::Shutdown => break,
                        }
                    }
                });
            })?;

        match startup_receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                commands,
                worker: std::sync::Mutex::new(Some(worker)),
                exited: Arc::default(),
            }),
            Ok(Err(message)) => {
                let _ = worker.join();
                Err(io::Error::other(message))
            }
            Err(error) => {
                let _ = commands.send(HistoryCommand::Shutdown);
                reap_worker(worker, Arc::default());
                Err(io::Error::new(io::ErrorKind::TimedOut, error.to_string()))
            }
        }
    }

    fn send(&self, command: HistoryCommand) -> Result<(), HistoryRuntimeError> {
        self.commands
            .send(command)
            .map_err(|_| HistoryRuntimeError::WorkerStopped)
    }

    /// Ask the serialized history worker to resolve or change the reference.
    /// # Errors
    /// Returns an error if the worker stopped.
    pub fn request_known_good(
        &self,
        action: crate::KnownGood,
    ) -> Result<HistoryReply<Option<Case>>, HistoryRuntimeError> {
        let (tx, rx) = oneshot::channel();
        self.send(HistoryCommand::KnownGood(action, tx))?;
        Ok(rx)
    }

    /// Queue the most recent case summaries.
    /// # Errors
    /// Returns an error if the worker stopped.
    pub fn request_cases(&self) -> Result<HistoryReply<Vec<Case>>, HistoryRuntimeError> {
        let (tx, rx) = oneshot::channel();
        self.send(HistoryCommand::Cases(tx))?;
        Ok(rx)
    }

    /// Save with explicit notification of whether a record was retained.
    ///
    /// # Errors
    /// Returns an error if the history worker stopped.
    pub fn request_tracked_save(
        &self,
        scan: ScanRecord,
    ) -> Result<HistoryReply<crate::SaveOutcome>, HistoryRuntimeError> {
        let (reply, rx) = oneshot::channel();
        self.send(HistoryCommand::SaveTracked { scan, reply })?;
        Ok(rx)
    }

    /// Queue a case update for a scan that still exists.
    /// # Errors
    /// Returns an error if the worker stopped.
    pub fn request_update_case(&self, case: Case) -> Result<HistoryReply<()>, HistoryRuntimeError> {
        let (tx, rx) = oneshot::channel();
        self.send(HistoryCommand::UpdateCase(Box::new(case), tx))?;
        Ok(rx)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_save(&self, scan: ScanRecord) -> Result<HistoryReply<()>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::Save { scan, reply })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_inventory(
        &self,
        verification: Option<crate::Verification>,
    ) -> Result<HistoryReply<Option<crate::HistoryInventory>>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::Inventory {
            verification,
            reply,
        })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_list(&self) -> Result<HistoryReply<Vec<ScanSummary>>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::List { reply })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_load(
        &self,
        scan_id: impl Into<String>,
    ) -> Result<HistoryReply<ScanRecord>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::Load {
            scan_id: scan_id.into(),
            reply,
        })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_compare(
        &self,
        current_id: impl Into<String>,
        previous_id: impl Into<String>,
    ) -> Result<HistoryReply<ComparisonResult>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::Compare {
            current_id: current_id.into(),
            previous_id: previous_id.into(),
            reply,
        })?;
        Ok(receiver)
    }

    /// Compare a live scan snapshot against the newest persisted scan other
    /// than the current one (scan ids are unique per run). This is the
    /// report-generation baseline policy; it works even when the current scan
    /// has not itself been saved.
    ///
    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_compare_current_to_latest(
        &self,
        current: std::sync::Arc<ScanRecord>,
    ) -> Result<HistoryReply<Option<ComparisonResult>>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::CompareCurrentToLatest { current, reply })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_compare_summary(
        &self,
        current_id: impl Into<String>,
        previous_id: impl Into<String>,
    ) -> Result<HistoryReply<ComparisonSummary>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::CompareSummary {
            current_id: current_id.into(),
            previous_id: previous_id.into(),
            reply,
        })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_task_diff(
        &self,
        current_id: impl Into<String>,
        previous_id: impl Into<String>,
        task_id: impl Into<String>,
    ) -> Result<HistoryReply<TaskDiffDetail>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::TaskDiff {
            current_id: current_id.into(),
            previous_id: previous_id.into(),
            task_id: task_id.into(),
            reply,
        })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_update_tags(
        &self,
        scan_id: impl Into<String>,
        tags: Vec<String>,
    ) -> Result<HistoryReply<()>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::UpdateTags {
            scan_id: scan_id.into(),
            tags,
            reply,
        })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_update_label(
        &self,
        scan_id: impl Into<String>,
        label: Option<String>,
    ) -> Result<HistoryReply<()>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::UpdateLabel {
            scan_id: scan_id.into(),
            label,
            reply,
        })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_trends(
        &self,
        limit: usize,
    ) -> Result<HistoryReply<Vec<TaskTrend>>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::Trends { limit, reply })?;
        Ok(receiver)
    }

    /// Delete a single reviewed session.
    ///
    /// # Errors
    /// Returns an error if the history worker stopped.
    pub fn request_delete(
        &self,
        scan_id: String,
        at: crate::Timestamp,
    ) -> Result<HistoryReply<()>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::Delete { scan_id, at, reply })?;
        Ok(receiver)
    }

    /// # Errors
    /// Returns [`HistoryRuntimeError::WorkerStopped`] if the worker exited.
    pub fn request_clear(&self) -> Result<HistoryReply<()>, HistoryRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.send(HistoryCommand::Clear { reply })?;
        Ok(receiver)
    }
}

impl NativeHistoryRuntime {
    /// Ask the worker to stop and wait at most `budget` for it to exit.
    ///
    /// Returns `true` when it exited within the budget. The worker is strict
    /// FIFO, so the stop queues behind every save, session update and
    /// deletion already requested, and those finish first. An application
    /// that exits without waiting can lose them. A worker that is still busy
    /// when the budget elapses is reaped on a detached thread, as `Drop` does
    /// without waiting. Requests sent after this call are not answered.
    ///
    /// Every call reports the worker's real state: a second call after one
    /// that ran out of budget waits again and is `true` only once the worker
    /// has exited.
    pub fn stop_and_join(&self, budget: Duration) -> bool {
        let _ = self.commands.send(HistoryCommand::Shutdown);
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(worker) = worker {
            reap_worker(worker, Arc::clone(&self.exited));
        }
        self.exited.wait(budget)
    }

    /// Wait until every request queued so far has run, up to `budget`. The
    /// worker keeps running. Returns `true` when the queue was reached, or
    /// when the worker has already stopped and can run nothing more.
    ///
    /// For a host that is told its session is ending and has no time left to
    /// tear anything down in order.
    pub fn flush(&self, budget: Duration) -> bool {
        let (reached, done) = std_mpsc::channel();
        if self
            .commands
            .send(HistoryCommand::Barrier(reached))
            .is_err()
        {
            return true;
        }
        // A worker that drops the barrier unanswered stopped first, which
        // also means nothing queued can still run. Only a timeout is a "no".
        !matches!(
            done.recv_timeout(budget),
            Err(std_mpsc::RecvTimeoutError::Timeout)
        )
    }
}

impl Drop for NativeHistoryRuntime {
    fn drop(&mut self) {
        // Never join on the dropping thread: a queued DPAPI or file
        // operation would freeze the window that owns this runtime.
        let _ = self.commands.send(HistoryCommand::Shutdown);
        let worker = self
            .worker
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(worker) = worker {
            reap_worker(worker, Arc::clone(&self.exited));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TaskResult, Timestamp};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(label: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "wfdiag_history_runtime_{label}_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn scan(id: &str, timestamp: &str, success: bool) -> ScanRecord {
        ScanRecord {
            case: None,
            id: id.into(),
            timestamp: Timestamp::from_iso_string(timestamp).expect("timestamp"),
            computer_name: "TEST-PC".into(),
            os_version: "Windows 11".into(),
            is_admin: false,
            results: HashMap::from([(
                "os_info".into(),
                Arc::new(TaskResult {
                    success,
                    output: if success { "ok" } else { "failed" }.into(),
                    error: None,
                    duration_ms: 5,
                }),
            )]),
            task_count: 1,
            success_count: usize::from(success),
            failure_count: usize::from(!success),
            duration_ms: 5,
            label: None,
            tags: Vec::new(),
        }
    }

    fn task_catalog() -> Vec<DiagnosticTask> {
        vec![DiagnosticTask {
            id: "os_info".into(),
            name: "Operating System".into(),
            description: "Operating system details".into(),
            category: "System".into(),
            admin_required: false,
        }]
    }

    #[test]
    fn stopping_waits_for_the_writes_already_queued() {
        let directory = temp_dir("stop_and_join");
        let runtime = Arc::new(
            NativeHistoryRuntime::start(HistoryRuntimeConfig::new(
                directory.clone(),
                || (true, 30),
                task_catalog,
            ))
            .expect("start runtime"),
        );
        // Nothing waits for these replies: the application is closing.
        let replies: Vec<_> = (0..12)
            .map(|index| {
                runtime
                    .request_save(scan(
                        &format!("queued_{index:02}"),
                        &format!("2026-06-12T10:00:{index:02}Z"),
                        true,
                    ))
                    .expect("queue save")
            })
            .collect();
        let delete = runtime.request_clear().expect("queue clear");
        let last = runtime
            .request_save(scan("after_clear", "2026-06-12T11:00:00Z", true))
            .expect("queue save");
        // Another holder of the handle, as the chat tools have.
        let reader = Arc::clone(&runtime);
        assert!(runtime.stop_and_join(Duration::from_secs(30)));
        // Every queued request ran, in order, before the worker stopped.
        let storage = crate::ScanStorage::new_in(directory.clone(), || (true, 30), task_catalog)
            .expect("reopen");
        assert_eq!(
            storage
                .list_scans()
                .expect("list")
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["after_clear"]
        );
        drop((replies, delete, last));
        // A second stop has nothing left to wait for, and a later request is
        // refused or left unanswered without blocking the caller.
        assert!(reader.stop_and_join(Duration::ZERO));
        if let Ok(reply) = reader.request_list() {
            assert!(reply.blocking_recv().is_err());
        }
        assert!(
            reader.flush(Duration::ZERO),
            "a stopped worker runs nothing"
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_stop_that_ran_out_of_budget_is_not_reported_as_done_by_the_next_call() {
        let directory = temp_dir("stop_twice");
        // The worker asks for the retention policy inside each save. Holding
        // that answer holds the worker there for as long as the test wants.
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Mutex::new(held);
        let runtime = NativeHistoryRuntime::start(HistoryRuntimeConfig::new(
            directory.clone(),
            move || {
                let _ = held.lock().unwrap().recv();
                (true, 100)
            },
            task_catalog,
        ))
        .expect("start runtime");
        let reply = runtime
            .request_save(scan("held", "2026-06-12T10:00:00Z", true))
            .expect("queue save");
        assert!(!runtime.stop_and_join(Duration::ZERO));
        assert!(
            !runtime.stop_and_join(Duration::from_millis(50)),
            "the worker is still writing, whoever asked first"
        );
        // Let every later question through as well.
        drop(release);
        assert!(runtime.stop_and_join(Duration::from_secs(60)));
        assert!(runtime.stop_and_join(Duration::ZERO));
        drop(reply);
        let storage = crate::ScanStorage::new_in(directory.clone(), || (true, 100), task_catalog)
            .expect("reopen");
        assert_eq!(storage.list_scans().expect("list").len(), 1);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_flush_waits_for_queued_writes_and_leaves_the_worker_running() {
        let directory = temp_dir("flush");
        let runtime = NativeHistoryRuntime::start(HistoryRuntimeConfig::new(
            directory.clone(),
            || (true, 100),
            task_catalog,
        ))
        .expect("start runtime");
        let replies: Vec<_> = (0..20)
            .map(|index| {
                runtime
                    .request_save(scan(
                        &format!("flushed_{index:02}"),
                        &format!("2026-06-12T10:00:{index:02}Z"),
                        true,
                    ))
                    .expect("queue save")
            })
            .collect();
        assert!(runtime.flush(Duration::from_secs(60)));
        // Read with a second store: the worker itself is not asked.
        let storage = crate::ScanStorage::new_in(directory.clone(), || (true, 100), task_catalog)
            .expect("reopen");
        assert_eq!(storage.list_scans().expect("list").len(), 20);
        drop(replies);
        // The worker still answers.
        let listed = runtime
            .request_list()
            .expect("queue list")
            .blocking_recv()
            .expect("answered")
            .expect("list");
        assert_eq!(listed.len(), 20);
        assert!(runtime.stop_and_join(Duration::from_secs(30)));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn runtime_roundtrips_lists_compares_updates_and_clears() {
        let directory = temp_dir("roundtrip");
        let runtime = NativeHistoryRuntime::start(HistoryRuntimeConfig::new(
            directory.clone(),
            || (true, 30),
            task_catalog,
        ))
        .expect("start runtime");

        runtime
            .request_save(scan("older", "2026-06-12T10:00:00Z", true))
            .expect("queue save")
            .await
            .expect("worker reply")
            .expect("save older");
        runtime
            .request_save(scan("newer", "2026-06-12T11:00:00Z", false))
            .expect("queue save")
            .await
            .expect("worker reply")
            .expect("save newer");

        let summaries = runtime
            .request_list()
            .expect("queue list")
            .await
            .expect("worker reply")
            .expect("list");
        assert_eq!(
            summaries
                .iter()
                .map(|scan| scan.id.as_str())
                .collect::<Vec<_>>(),
            vec!["newer", "older"]
        );

        let comparison = runtime
            .request_compare("newer", "older")
            .expect("queue comparison")
            .await
            .expect("worker reply")
            .expect("compare");
        assert_eq!(comparison.new_failures.len(), 1);
        assert_eq!(comparison.new_failures[0].task_name, "Operating System");

        runtime
            .request_update_label("newer", Some("  After update  ".into()))
            .expect("queue label")
            .await
            .expect("worker reply")
            .expect("label");
        runtime
            .request_update_tags("newer", vec!["regression".into()])
            .expect("queue tags")
            .await
            .expect("worker reply")
            .expect("tags");
        let loaded = runtime
            .request_load("newer")
            .expect("queue load")
            .await
            .expect("worker reply")
            .expect("load");
        assert_eq!(loaded.label.as_deref(), Some("After update"));
        assert_eq!(loaded.tags, ["regression"]);

        let trends = runtime
            .request_trends(30)
            .expect("queue trends")
            .await
            .expect("worker reply")
            .expect("trends");
        assert_eq!(trends[0].failed, 1);
        assert_eq!(trends[0].seen_in, 2);

        runtime
            .request_clear()
            .expect("queue clear")
            .await
            .expect("worker reply")
            .expect("clear");
        assert!(
            runtime
                .request_list()
                .expect("queue list")
                .await
                .expect("worker reply")
                .expect("list")
                .is_empty()
        );
        drop(runtime);
        std::fs::remove_dir_all(directory).ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn live_comparison_uses_newest_other_session_and_handles_empty_history() {
        let directory = temp_dir("live-comparison");
        let runtime = NativeHistoryRuntime::start(HistoryRuntimeConfig::new(
            directory.clone(),
            || (true, 30),
            task_catalog,
        ))
        .expect("start runtime");
        for stored in [
            scan("older", "2026-06-12T10:00:00Z", true),
            scan("newer", "2026-06-12T11:00:00Z", false),
        ] {
            runtime
                .request_save(stored)
                .expect("queue save")
                .await
                .expect("worker reply")
                .expect("save scan");
        }

        let live_comparison = runtime
            .request_compare_current_to_latest(std::sync::Arc::new(scan(
                "live",
                "2026-06-12T12:00:00Z",
                true,
            )))
            .expect("queue live comparison")
            .await
            .expect("worker reply")
            .expect("compare live scan")
            .expect("newest baseline");
        assert_eq!(live_comparison.current_scan.id, "live");
        assert_eq!(live_comparison.previous_scan.id, "newer");
        assert_eq!(live_comparison.new_successes.len(), 1);

        let autosaved_current = runtime
            .request_compare_current_to_latest(std::sync::Arc::new(scan(
                "newer",
                "2026-06-12T12:00:00Z",
                false,
            )))
            .expect("queue autosaved-current comparison")
            .await
            .expect("worker reply")
            .expect("compare autosaved current")
            .expect("older baseline");
        assert_eq!(autosaved_current.previous_scan.id, "older");

        runtime
            .request_clear()
            .expect("queue clear")
            .await
            .expect("worker reply")
            .expect("clear");
        let empty = runtime
            .request_compare_current_to_latest(std::sync::Arc::new(scan(
                "after-clear",
                "2026-06-12T13:00:00Z",
                true,
            )))
            .expect("queue empty comparison")
            .await
            .expect("worker reply")
            .expect("compare empty history");
        assert!(empty.is_none());

        drop(runtime);
        std::fs::remove_dir_all(directory).ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn retention_policy_is_injected_and_enforced() {
        let directory = temp_dir("retention");
        let runtime = NativeHistoryRuntime::start(HistoryRuntimeConfig::new(
            directory.clone(),
            || (true, 2),
            task_catalog,
        ))
        .expect("start runtime");
        for (id, time) in [
            ("first", "2026-06-12T10:00:00Z"),
            ("second", "2026-06-12T11:00:00Z"),
            ("third", "2026-06-12T12:00:00Z"),
        ] {
            runtime
                .request_save(scan(id, time, true))
                .expect("queue save")
                .await
                .expect("worker reply")
                .expect("save");
        }
        let summaries = runtime
            .request_list()
            .expect("queue list")
            .await
            .expect("worker reply")
            .expect("list");
        assert_eq!(
            summaries
                .iter()
                .map(|scan| scan.id.as_str())
                .collect::<Vec<_>>(),
            vec!["third", "second"]
        );
        drop(runtime);
        std::fs::remove_dir_all(directory).ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn same_second_scans_keep_newest_write_and_edits_never_reorder_the_pair() {
        let directory = temp_dir("same-second");
        let config = || HistoryRuntimeConfig::new(directory.clone(), || (true, 2), task_catalog);
        let runtime = NativeHistoryRuntime::start(config()).unwrap();
        let save = |id: &str| {
            runtime
                .request_tracked_save(scan(id, "2026-06-12T10:00:00Z", true))
                .unwrap()
        };
        for id in ["z", "a"] {
            assert_eq!(save(id).await.unwrap().unwrap(), crate::SaveOutcome::Stored);
        }
        let rows = runtime.request_list().unwrap().await.unwrap().unwrap();
        assert_eq!(
            rows[0].id, "a",
            "same-second order must follow the write order"
        );
        runtime
            .request_update_label("z", Some("Original".into()))
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        runtime
            .request_update_tags("a", vec!["second".into()])
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        let rows = runtime.request_list().unwrap().await.unwrap().unwrap();
        assert_eq!(rows[0].id, "a");
        assert_eq!(
            save("m").await.unwrap().unwrap(),
            crate::SaveOutcome::Stored
        );
        drop(runtime);
        let reopened = NativeHistoryRuntime::start(config()).unwrap();
        let rows = reopened.request_list().unwrap().await.unwrap().unwrap();
        assert_eq!(
            rows.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["m", "a"]
        );
        assert_eq!(rows[1].tags, ["second"]);
        drop(reopened);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn disabled_retention_acknowledges_without_writing() {
        let directory = temp_dir("disabled");
        let runtime = NativeHistoryRuntime::start(HistoryRuntimeConfig::new(
            directory.clone(),
            || (false, 30),
            task_catalog,
        ))
        .expect("start runtime");
        assert_eq!(
            runtime
                .request_tracked_save(scan("also_ignored", "2026-06-12T10:00:00Z", true))
                .unwrap()
                .await
                .unwrap()
                .unwrap(),
            crate::SaveOutcome::NotRetained
        );
        runtime
            .request_save(scan("ignored", "2026-06-12T10:00:00Z", true))
            .expect("queue save")
            .await
            .expect("worker reply")
            .expect("save is a no-op");
        assert!(
            runtime
                .request_list()
                .expect("queue list")
                .await
                .expect("worker reply")
                .expect("list")
                .is_empty()
        );
        drop(runtime);
        std::fs::remove_dir_all(directory).ok();
    }
}
