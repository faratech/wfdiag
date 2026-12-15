use crate::{
    DetectCtx, Issue, RemediationSummary, SharedScanEvidence, Timestamp, catalog, detect_all_with,
};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

/// One immutable issue-detection request.
///
/// Time and temporary-directory state are explicit inputs so replaying the
/// same completed diagnostic evidence always produces the same output.
#[derive(Debug, Clone)]
pub struct IssueDetectionRequest {
    pub request_id: u64,
    pub results: SharedScanEvidence,
    pub now: Timestamp,
    pub temp_file_count: Option<usize>,
    /// Permit a fresh local count in addition to the supplied scan outputs.
    /// A reviewed checklist never authorizes a side measurement.
    pub sample_temp_files: bool,
}

/// Worker response carrying the exact shipping Issue projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueDetectionCompleted {
    pub request_id: u64,
    pub issues: Vec<Issue>,
    pub insights: crate::guidance::Insights,
}

#[derive(Debug)]
enum WorkerCommand {
    Detect(IssueDetectionRequest),
    Stop,
}

/// Errors establishing or communicating with the issue worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueRuntimeError {
    Spawn(String),
    Disconnected,
    ShutdownTimedOut,
    DuplicateRemediationSummary(String),
    MissingRemediationSummary {
        issue_id: &'static str,
        remediation_id: &'static str,
    },
}

impl fmt::Display for IssueRuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(reason) => write!(formatter, "failed to start issue worker: {reason}"),
            Self::Disconnected => formatter.write_str("issue worker is disconnected"),
            Self::ShutdownTimedOut => {
                formatter.write_str("issue worker did not stop within the shutdown budget")
            }
            Self::DuplicateRemediationSummary(id) => {
                write!(formatter, "duplicate remediation summary '{id}'")
            }
            Self::MissingRemediationSummary {
                issue_id,
                remediation_id,
            } => write!(
                formatter,
                "issue '{issue_id}' references missing remediation summary '{remediation_id}'"
            ),
        }
    }
}

impl std::error::Error for IssueRuntimeError {}

/// Dedicated issue-detection worker suitable for a native UI thread.
///
/// `enqueue` only sends to an unbounded in-process channel; JSON parsing and
/// the complete catalog sweep happen on the worker thread. Remediation data is
/// immutable and read-only. This runtime exposes no execution operation.
pub struct IssueRuntime {
    commands: mpsc::Sender<WorkerCommand>,
    remediation_summaries: Arc<HashMap<String, RemediationSummary>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl fmt::Debug for IssueRuntime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("IssueRuntime")
            .field(
                "remediation_summary_count",
                &self.remediation_summaries.len(),
            )
            .finish_non_exhaustive()
    }
}

impl IssueRuntime {
    /// Start with the complete canonical read-only metadata catalog.
    ///
    /// This retains the same completeness/duplicate validation as [`Self::start`]
    /// and exposes no remediation execution capability.
    ///
    /// # Errors
    ///
    /// Returns the same invariant or worker-spawn errors as [`Self::start`].
    pub fn start_canonical()
    -> Result<(Self, mpsc::Receiver<IssueDetectionCompleted>), IssueRuntimeError> {
        Self::start(crate::remediation_summaries())
    }

    /// Start the worker with a snapshot of the canonical remediation catalog.
    ///
    /// Every remediation referenced by an issue must resolve before a worker
    /// starts, preventing a native shell from silently losing action metadata.
    ///
    /// # Errors
    ///
    /// Returns an invariant error for missing or duplicate summaries, or a
    /// spawn error when the operating system cannot create the worker thread.
    pub fn start(
        remediation_summaries: Vec<RemediationSummary>,
    ) -> Result<(Self, mpsc::Receiver<IssueDetectionCompleted>), IssueRuntimeError> {
        Self::start_with_temp_count(remediation_summaries, || None)
    }

    /// Sample temporary-file evidence on the worker for each new request.
    /// Explicit counts remain authoritative when replaying a fixture.
    ///
    /// # Errors
    ///
    /// Returns the same startup failures as [`Self::start`].
    pub fn start_with_temp_count(
        remediation_summaries: Vec<RemediationSummary>,
        temp_count: impl Fn() -> Option<usize> + Send + 'static,
    ) -> Result<(Self, mpsc::Receiver<IssueDetectionCompleted>), IssueRuntimeError> {
        let mut by_id = HashMap::with_capacity(remediation_summaries.len());
        for summary in remediation_summaries {
            let id = summary.id.clone();
            if by_id.insert(id.clone(), summary).is_some() {
                return Err(IssueRuntimeError::DuplicateRemediationSummary(id));
            }
        }
        for spec in catalog() {
            if let Some(remediation_id) = spec.remediation_id
                && !by_id.contains_key(remediation_id)
            {
                return Err(IssueRuntimeError::MissingRemediationSummary {
                    issue_id: spec.id,
                    remediation_id,
                });
            }
        }

        let remediation_summaries = Arc::new(by_id);
        let summaries_for_worker = Arc::clone(&remediation_summaries);
        let (command_tx, command_rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("wfdiag-issue-detection".to_string())
            .spawn(move || {
                while let Ok(command) = command_rx.recv() {
                    match command {
                        WorkerCommand::Detect(request) => {
                            let ctx = DetectCtx {
                                parsed_cache: std::cell::RefCell::new(HashMap::new()),
                                results: request.results.as_ref(),
                                now: request.now,
                                temp_file_count: if request.sample_temp_files {
                                    request.temp_file_count.or_else(&temp_count)
                                } else {
                                    None
                                },
                            };
                            let resolve = |id: &str| summaries_for_worker.get(id).cloned();
                            let issues = detect_all_with(&ctx, &resolve);
                            if reply_tx
                                .send(IssueDetectionCompleted {
                                    request_id: request.request_id,
                                    issues,
                                    insights: crate::guidance::Insights::collect(&ctx),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        WorkerCommand::Stop => break,
                    }
                }
            })
            .map_err(|error| IssueRuntimeError::Spawn(error.to_string()))?;

        Ok((
            Self {
                commands: command_tx,
                remediation_summaries,
                worker: Some(worker),
            },
            reply_rx,
        ))
    }

    /// Queue detection without performing parsing or catalog work on the
    /// caller's thread.
    ///
    /// # Errors
    ///
    /// Returns [`IssueRuntimeError::Disconnected`] after worker shutdown.
    pub fn enqueue(&self, request: IssueDetectionRequest) -> Result<(), IssueRuntimeError> {
        self.commands
            .send(WorkerCommand::Detect(request))
            .map_err(|_| IssueRuntimeError::Disconnected)
    }

    /// Read one immutable remediation summary for native issue rendering.
    #[must_use]
    pub fn remediation_summary(&self, id: &str) -> Option<RemediationSummary> {
        self.remediation_summaries.get(id).cloned()
    }

    /// Return the complete read-only remediation snapshot in stable id order.
    #[must_use]
    pub fn remediation_summaries(&self) -> Vec<RemediationSummary> {
        let mut summaries: Vec<_> = self.remediation_summaries.values().cloned().collect();
        summaries.sort_unstable_by(|left, right| left.id.cmp(&right.id));
        summaries
    }

    /// Bounded, ordered teardown from a non-UI shutdown path.
    ///
    /// # Errors
    ///
    /// Returns [`IssueRuntimeError::ShutdownTimedOut`] when the worker had not exited
    /// within `budget`. The worker is still reaped on a detached thread.
    pub fn shutdown(mut self, budget: Duration) -> Result<(), IssueRuntimeError> {
        if self.stop_and_join(budget) {
            Ok(())
        } else {
            Err(IssueRuntimeError::ShutdownTimedOut)
        }
    }

    /// Stop the worker and wait up to `budget` for it to exit.
    ///
    /// Returns `false` when the worker was still running when the budget
    /// expired. Either way the handle has already been handed to a detached
    /// reaper, so the thread is joined eventually and the caller never blocks
    /// past `budget`. A second call after the handle is gone is a no-op that
    /// reports success.
    pub fn stop_and_join(&mut self, budget: Duration) -> bool {
        let _ = self.commands.send(WorkerCommand::Stop);
        let Some(worker) = self.worker.take() else {
            return true;
        };
        let (done, finished) = mpsc::channel();
        reap_worker(worker, Some(done));
        finished.recv_timeout(budget).is_ok()
    }
}

impl Drop for IssueRuntime {
    fn drop(&mut self) {
        // Never join inline: this runtime is owned by the UI shell, and a
        // queued unit of work would otherwise freeze the window at close.
        // Hand the handle to a detached reaper so the thread is still joined
        // instead of leaked (#203).
        let _ = self.commands.send(WorkerCommand::Stop);
        if let Some(worker) = self.worker.take() {
            reap_worker(worker, None);
        }
    }
}

/// Join a stopped worker on a detached thread so the caller never blocks.
/// `done` (when supplied) receives one message once the join completes.
fn reap_worker(worker: thread::JoinHandle<()>, done: Option<mpsc::Sender<()>>) {
    let spawned = thread::Builder::new()
        .name("wfdiag-issues-reaper".to_string())
        .spawn(move || {
            let _ = worker.join();
            if let Some(done) = done {
                let _ = done.send(());
            }
        });
    if spawned.is_err() {
        // Thread creation failed: the worker still exits on its own after
        // `Stop`, so leaking the handle is the only non-blocking option left.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IssueStatus, TaskResult};
    use std::time::{Duration, Instant};

    fn complete_remediation_catalog() -> Vec<RemediationSummary> {
        crate::remediation_summaries()
    }

    fn low_disk_request(request_id: u64) -> IssueDetectionRequest {
        IssueDetectionRequest {
            request_id,
            results: Arc::new(HashMap::from([(
                "logical_disk".to_string(),
                Arc::new(TaskResult {
                    success: true,
                    output: r#"[{"Name":"C:","FreeSpace":5,"Size":100}]"#.to_string(),
                    error: None,
                    duration_ms: 3,
                }),
            )])),
            now: Timestamp::from_secs(1_781_264_000),
            temp_file_count: Some(1),
            sample_temp_files: true,
        }
    }

    #[test]
    fn stop_and_join_reaps_the_worker_and_drop_returns_promptly() {
        let (mut runtime, _events) = IssueRuntime::start_canonical().unwrap();
        assert!(runtime.stop_and_join(Duration::from_secs(2)));
        // The worker thread really exited: its command receiver is gone, so
        // the next enqueue cannot be delivered.
        assert_eq!(
            runtime.enqueue(IssueDetectionRequest {
                request_id: 1,
                results: Arc::new(std::collections::HashMap::new()),
                now: Timestamp::from_secs(0),
                temp_file_count: None,
                sample_temp_files: true,
            }),
            Err(IssueRuntimeError::Disconnected)
        );
        // The handle has already been taken, so a second call is a no-op.
        assert!(runtime.stop_and_join(Duration::from_millis(1)));

        let (fresh, _events) = IssueRuntime::start_canonical().unwrap();
        let started = Instant::now();
        drop(fresh);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "drop blocked the caller: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_restricted_request_cannot_probe_or_reuse_a_count() {
        let (runtime, replies) =
            IssueRuntime::start_with_temp_count(complete_remediation_catalog(), || {
                panic!("unexpected folder read")
            })
            .unwrap();
        for supplied in [None, Some(999)] {
            let mut request = low_disk_request(1);
            request.sample_temp_files = false;
            request.temp_file_count = supplied;
            runtime.enqueue(request).unwrap();
            let result = replies.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(
                result
                    .issues
                    .iter()
                    .find(|row| row.id == "temp_files")
                    .unwrap()
                    .status,
                IssueStatus::Unknown
            );
        }
        runtime.shutdown(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn temp_count_is_fresh_on_the_issue_worker_and_never_blocks_enqueue() {
        let host = thread::current().id();
        let (started, worker) = mpsc::channel();
        let (release, counts) = mpsc::channel();
        let (runtime, replies) =
            IssueRuntime::start_with_temp_count(complete_remediation_catalog(), move || {
                started.send(thread::current().id()).unwrap();
                counts.recv_timeout(Duration::from_secs(2)).ok()
            })
            .unwrap();
        for (id, count, expected) in [(1, 101, IssueStatus::Detected), (2, 1, IssueStatus::Ok)] {
            let mut request = low_disk_request(id);
            request.temp_file_count = None;
            runtime.enqueue(request).unwrap();
            assert_ne!(host, worker.recv_timeout(Duration::from_secs(2)).unwrap());
            release.send(count).unwrap();
            let reply = replies.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(reply.request_id, id);
            assert_eq!(
                reply
                    .issues
                    .iter()
                    .find(|i| i.id == "temp_files")
                    .unwrap()
                    .status,
                expected
            );
        }
        runtime.shutdown(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn worker_is_deterministic_and_embeds_the_supplied_summary() {
        let summaries = complete_remediation_catalog();
        let by_id: HashMap<_, _> = summaries
            .iter()
            .cloned()
            .map(|summary| (summary.id.clone(), summary))
            .collect();
        let direct_request = low_disk_request(0);
        let direct_ctx = DetectCtx {
            parsed_cache: std::cell::RefCell::new(HashMap::new()),
            results: direct_request.results.as_ref(),
            now: direct_request.now,
            temp_file_count: direct_request.temp_file_count,
        };
        let resolve = |id: &str| by_id.get(id).cloned();
        let direct = detect_all_with(&direct_ctx, &resolve);

        let (runtime, replies) = IssueRuntime::start_canonical().unwrap();
        runtime.enqueue(low_disk_request(10)).unwrap();
        runtime.enqueue(low_disk_request(11)).unwrap();

        let first = replies.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = replies.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first.request_id, 10);
        assert_eq!(second.request_id, 11);
        assert_eq!(first.issues, second.issues);
        assert_eq!(first.issues, direct);

        let low_disk = first
            .issues
            .iter()
            .find(|issue| issue.id == "low_disk_space")
            .unwrap();
        assert_eq!(low_disk.status, IssueStatus::Detected);
        assert_eq!(
            low_disk.remediation.as_ref().map(|value| value.id.as_str()),
            Some("open_storage_settings")
        );
        runtime.shutdown(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn worker_refuses_an_incomplete_or_duplicate_remediation_snapshot() {
        assert!(matches!(
            IssueRuntime::start(Vec::new()),
            Err(IssueRuntimeError::MissingRemediationSummary { .. })
        ));
        let mut summaries = complete_remediation_catalog();
        summaries.push(summaries[0].clone());
        assert!(matches!(
            IssueRuntime::start(summaries),
            Err(IssueRuntimeError::DuplicateRemediationSummary(_))
        ));
    }

    #[test]
    fn issue_json_matches_the_shipping_field_contract() {
        let (runtime, replies) = IssueRuntime::start_canonical().unwrap();
        runtime.enqueue(low_disk_request(1)).unwrap();
        let response = replies.recv_timeout(Duration::from_secs(2)).unwrap();
        let issue = response
            .issues
            .iter()
            .find(|issue| issue.id == "low_disk_space")
            .unwrap();
        let value = serde_json::to_value(issue).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "id": "low_disk_space",
                "category": "Storage",
                "severity": "Critical",
                "status": "detected",
                "title": "Low Disk Space",
                "description": "The disk 'C:' is running low on space (5.00% free).",
                "recommendation": "Review the affected drive in Storage settings. Move large files or remove items you no longer need.",
                "detected": true,
                "source_tasks": ["logical_disk"],
                "remediation": {
                    "id": "open_storage_settings",
                    "label": "Open Storage settings",
                    "description": "Opens Settings > System > Storage (ms-settings:storagesense) to see what is using space and remove Windows.old, temporary files and unused apps.",
                    "tier": "open_tool",
                    "admin_required": false,
                    "requires_restart": false,
                    "long_running": false,
                    "maintenance": false,
                    "batch_eligible": false,
                    "cancellable": false
                }
            })
        );
        runtime.shutdown(Duration::from_secs(2)).unwrap();
    }
}
