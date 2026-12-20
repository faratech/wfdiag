//! Pure scan-session state machine.
//!
//! This is the portable form of the native shell's diagnostic state (its
//! `DiagnosticSnapshot`, `TargetedDiagnosticOverlay`, and the
//! `begin`/`started`/`finished`/`cancel` message handlers). It performs no
//! I/O: the caller owns the runtime and feeds it worker outcomes.
//!
//! Two transactions live here:
//!
//! * A **replacement scan** (quick or full) stashes the currently committed
//!   snapshot in `previous` and clears the visible results when the session
//!   starts. Any failure path restores `previous` untouched.
//! * A **targeted rerun** of exactly one task keeps the committed snapshot
//!   visible for the whole run and stages the single replacement in an
//!   overlay. The overlay commits by merging exactly one row into the base;
//!   every failure path rolls back to the base with nothing else disturbed.

use std::collections::HashMap;
use std::time::Instant;
use wfdiag_native_diagnostics::{DiagnosticTask, ScanKind};
use wfdiag_native_issues::{
    CollectionStatus, ScanEvidence, SharedScanEvidence, overview::ScanOverview,
};
use wfdiag_ui_core::{DiagnosticTaskResult, TaskProgress, TaskProgressStatus};

/// Everything the UI shows about one committed or in-flight scan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanSnapshot {
    /// When the original evidence committed. Targeted rechecks keep this
    /// time and record their own fresh measurement times in the case.
    pub captured_at: Option<wfdiag_native_issues::Timestamp>,
    /// This scan and its overlays stay out of History for this session only.
    pub private: bool,
    /// Per-task results in catalog order.
    pub results: Vec<DiagnosticTaskResult>,
    /// The kind of scan that produced `results`, when one has run.
    pub scan_kind: Option<ScanKind>,
    /// The task ids the scan was asked to collect.
    pub task_ids: Vec<String>,
    /// Selected for this scope but unavailable or not authorized. Excludes
    /// other guides, and never grants permission for a retry.
    pub skipped_ids: Vec<String>,
    /// The diagnostic session id that produced `results`.
    pub session_id: Option<String>,
    /// Wall-clock duration of the run that produced `results`.
    pub duration_ms: u64,
    /// Number of tasks expected.
    pub total: usize,
    /// Number of tasks whose result has arrived.
    pub completed: usize,
    /// Number of arrived results that failed.
    pub errors: usize,
}

impl ScanSnapshot {
    /// Classify missing evidence independently of the detector's error text.
    #[must_use]
    pub fn overview(
        &self,
        issues: &[wfdiag_native_issues::Issue],
        catalog: &[DiagnosticTask],
        is_admin: bool,
        network_tests_enabled: bool,
    ) -> ScanOverview {
        use wfdiag_native_issues::overview::CheckGap;
        // Checklists require a new, explicit review on every connection test.
        let network = retry_network_allowed(self.scan_kind, network_tests_enabled);
        let mut overview = ScanOverview::new(issues, 0, 0, |id| {
            if !task_allowed_by_privacy(id, network) {
                CheckGap::ConnectivityOff
            } else if !is_admin
                && catalog
                    .iter()
                    .any(|task| task.id == id && task.admin_required)
            {
                CheckGap::Administrator
            } else if id == "windows_update"
                && self.results.iter().any(|row| {
                    row.task_id == id && row.status_for(id) == CollectionStatus::Succeeded
                })
            {
                CheckGap::WindowsUpdate
            } else if self.results.iter().any(|row| row.task_id == id) {
                CheckGap::Inconclusive
            } else {
                CheckGap::NotRun
            }
        });
        if let Some(ScanKind::Guided(symptom)) = self.scan_kind {
            overview.focus = Some(symptom);
        }
        self.complete_overview(&mut overview, catalog, is_admin, network);
        overview
    }

    fn complete_overview(
        &self,
        view: &mut ScanOverview,
        catalog: &[DiagnosticTask],
        admin: bool,
        network: bool,
    ) {
        let eligible = |id: &str| {
            catalog
                .iter()
                .any(|task| task.id == id && task_runnable(task, admin, network))
        };
        view.additional_tasks
            .retain(|id| self.scan_kind != Some(ScanKind::Checklist) && eligible(id));
        let unknown = std::mem::take(&mut view.retry_tasks);
        for row in &self.results {
            view.record_task(&row.task_id, row.status_for(&row.task_id));
        }
        view.skipped = self.skipped_ids.len();
        let task = |id: &String| catalog.iter().find(|t| t.id == *id);
        let mut details = Vec::new();
        for (id, status) in &view.incomplete_tasks {
            let Some(source) = task(id) else { continue };
            details.push(format!("{} · {}", status.label(), source.name));
            if eligible(id) {
                view.retry_tasks.push(id.clone());
            }
        }
        // A failed source is the first retry. Do not make the user repeat
        // already successful checks from the same or unrelated rules.
        if view.incomplete_tasks.is_empty() {
            view.retry_tasks
                .extend(unknown.into_iter().filter(|id| eligible(id)));
        }
        if !details.is_empty() {
            let more = details.len().saturating_sub(3);
            details.truncate(3);
            if more > 0 {
                details.push(format!("{more} more in Results"));
            }
            details.push("These checks could not verify their part of the assessment.".into());
        }
        let needs_access = |id: &str| {
            self.skipped_ids.iter().any(|skipped| skipped == id)
                || view
                    .incomplete_tasks
                    .iter()
                    .any(|(task, _)| task == id && !eligible(id))
        };
        if catalog
            .iter()
            .any(|t| needs_access(&t.id) && t.admin_required && !admin)
        {
            details.push("Some checks require administrator access.".into());
        }
        if self.skipped_ids.iter().any(|id| task(id).is_none()) {
            details.push("Some requested checks are unavailable on this PC.".into());
        }
        if needs_access("network_path") && !network {
            details.push(
                if self.scan_kind == Some(ScanKind::Checklist) {
                    "A connection test needs a new checklist review."
                } else {
                    "A connection test needs permission. Choose Internet or Wi-Fi to review it."
                }
                .into(),
            );
        }
        view.collection_details = details;
    }

    /// True when no scan has ever committed evidence.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.results.is_empty() && self.session_id.is_none()
    }

    /// The session id, falling back to the one carried by the first result.
    #[must_use]
    pub fn effective_session_id(&self) -> Option<String> {
        self.session_id
            .clone()
            .or_else(|| self.results.first().map(|result| result.session_id.clone()))
    }

    /// The evidence map matching `results`, ready for issue detection or
    /// export without a second deep copy of any task output.
    #[must_use]
    pub fn evidence(&self) -> SharedScanEvidence {
        std::sync::Arc::new(
            self.results
                .iter()
                .map(|result| {
                    (
                        result.task_id.clone(),
                        std::sync::Arc::clone(&result.result),
                    )
                })
                .collect(),
        )
    }
}

/// The targeted rerun transaction: one committed session re-run for a set
/// of tasks, each result merged back into the committed snapshot in place.
/// A post-fix verification reruns several source tasks at once, and the old
/// single-row overlay forced every wider rerun into a *replacement*
/// transaction that wiped the committed scan (2026-09-03 audit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetedOverlay {
    target_task_ids: Vec<String>,
    base: ScanSnapshot,
    staged_results: Vec<DiagnosticTaskResult>,
}

impl TargetedOverlay {
    /// Open an overlay when a committed session is being re-run for a
    /// specific task set. An empty set or no committed session returns
    /// `None` and the caller performs a normal replacement transaction
    /// instead.
    #[must_use]
    pub fn for_committed_session(
        scan_kind: ScanKind,
        task_ids: &[String],
        base: ScanSnapshot,
    ) -> Option<Self> {
        (!task_ids.is_empty() && scan_kind == ScanKind::Targeted && base.session_id.is_some()).then(
            || Self {
                target_task_ids: task_ids.to_vec(),
                base,
                staged_results: Vec::new(),
            },
        )
    }

    /// The tasks this rerun is allowed to replace.
    #[must_use]
    pub fn target_task_ids(&self) -> &[String] {
        &self.target_task_ids
    }

    /// Stage a streamed result. Anything outside the target set, or a
    /// second result for an already-staged task, is ignored.
    pub fn stage(&mut self, result: DiagnosticTaskResult) {
        if self.target_task_ids.contains(&result.task_id)
            && !self
                .staged_results
                .iter()
                .any(|staged| staged.task_id == result.task_id)
        {
            self.staged_results.push(result);
        }
    }

    /// Progress counters for the rerun itself, not the base snapshot.
    #[must_use]
    pub fn staged_counts(&self) -> (usize, usize) {
        (
            self.staged_results.len(),
            self.staged_results
                .iter()
                .filter(|result| !result.success)
                .count(),
        )
    }

    /// Abandon the rerun, restoring the untouched committed snapshot.
    #[must_use]
    pub fn rollback(self) -> ScanSnapshot {
        self.base
    }

    /// Merge the authoritative replacements into the base snapshot.
    ///
    /// # Errors
    ///
    /// Returns a message when the runtime did not return one result for
    /// every task this overlay was opened for.
    pub fn commit(
        &self,
        mut staged: Vec<DiagnosticTaskResult>,
        catalog: &[DiagnosticTask],
    ) -> Result<ScanSnapshot, String> {
        let mut results = self.base.results.clone();
        for target in &self.target_task_ids {
            let position = staged.iter().position(|result| &result.task_id == target);
            let Some(position) = position else {
                return Err(format!("targeted rerun did not return `{target}`"));
            };
            let replacement = staged.remove(position);
            results = merge_targeted_result(
                results,
                target,
                replacement,
                self.base.session_id.as_deref(),
                catalog,
            )?;
        }
        let mut task_ids = self.base.task_ids.clone();
        for target in &self.target_task_ids {
            if !task_ids.iter().any(|id| id == target) {
                task_ids.push(target.clone());
            }
        }
        let completed = results.len();
        let errors = results.iter().filter(|result| !result.success).count();
        Ok(ScanSnapshot {
            captured_at: self.base.captured_at,
            private: self.base.private,
            results,
            scan_kind: self.base.scan_kind,
            total: task_ids.len(),
            task_ids,
            skipped_ids: self
                .base
                .skipped_ids
                .iter()
                .filter(|id| !self.target_task_ids.contains(id))
                .cloned()
                .collect(),
            session_id: self.base.session_id.clone(),
            duration_ms: self.base.duration_ms,
            completed,
            errors,
        })
    }
}

/// Replace exactly one row of a committed result list, preserving catalog
/// order for known tasks and prior order for unknown ones.
///
/// # Errors
///
/// Returns a message when `replacement` is not the requested task.
pub fn merge_targeted_result(
    mut prior: Vec<DiagnosticTaskResult>,
    target_task_id: &str,
    mut replacement: DiagnosticTaskResult,
    base_session_id: Option<&str>,
    catalog: &[DiagnosticTask],
) -> Result<Vec<DiagnosticTaskResult>, String> {
    if replacement.task_id != target_task_id {
        return Err(format!(
            "targeted rerun returned `{}` instead of `{target_task_id}`",
            replacement.task_id
        ));
    }
    let replacement_index = prior
        .iter()
        .position(|result| result.task_id == target_task_id);
    if let Some(session_id) = base_session_id {
        replacement.session_id = session_id.to_string();
    }
    let prior_order: HashMap<String, usize> = prior
        .iter()
        .enumerate()
        .map(|(index, result)| (result.task_id.clone(), index))
        .collect();
    if let Some(index) = replacement_index {
        prior[index] = replacement;
    } else {
        prior.push(replacement);
    }
    let catalog_order = catalog_order(catalog);
    prior.sort_by_key(|result| {
        catalog_order
            .get(result.task_id.as_str())
            .copied()
            .map_or_else(
                || {
                    (
                        1,
                        prior_order
                            .get(&result.task_id)
                            .copied()
                            .unwrap_or(usize::MAX),
                    )
                },
                |index| (0, index),
            )
    });
    Ok(prior)
}

fn catalog_order(catalog: &[DiagnosticTask]) -> HashMap<&str, usize> {
    catalog
        .iter()
        .enumerate()
        .map(|(index, task)| (task.id.as_str(), index))
        .collect()
}

/// Project the runtime's authoritative evidence map into catalog-ordered rows.
#[must_use]
pub fn authoritative_rows(
    session_id: &str,
    evidence: &ScanEvidence,
    catalog: &[DiagnosticTask],
) -> Vec<DiagnosticTaskResult> {
    let order = catalog_order(catalog);
    let mut results: Vec<DiagnosticTaskResult> = evidence
        .iter()
        .map(|(task_id, result)| {
            DiagnosticTaskResult::new(session_id, task_id, std::sync::Arc::clone(result))
        })
        .collect();
    results.sort_by_key(|result| {
        order
            .get(result.task_id.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });
    results
}

/// Whether the runtime returned exactly the requested task set.
#[must_use]
pub fn evidence_is_complete(evidence: &ScanEvidence, expected_task_ids: &[String]) -> bool {
    let expected: std::collections::HashSet<&str> =
        expected_task_ids.iter().map(String::as_str).collect();
    expected.len() == expected_task_ids.len()
        && evidence.len() == expected_task_ids.len()
        && evidence
            .keys()
            .all(|task_id| expected.contains(task_id.as_str()))
}

/// Where the scan machine currently is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanPhase {
    /// Nothing is running; `snapshot` is the committed evidence.
    #[default]
    Idle,
    /// A session has been requested but the runtime has not answered.
    Starting,
    /// The runtime is executing tasks.
    Running,
    /// Cancellation was requested; in-flight tasks are still finishing.
    Cancelling,
    /// The run completed and optional history persistence is pending.
    Finalizing,
}

/// Per-scan policy captured from settings when the scan starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanPolicy {
    /// One-shot privacy captured at the start of a new session.
    pub private: bool,
    /// A new scan can only schedule fixes when enabled at its start.
    pub after_scan_fixes: bool,
    /// Whether the completed scan should be written to history.
    pub auto_save: bool,
    /// Executor concurrency for this run.
    pub max_concurrent_tasks: usize,
    /// The history tag written with the saved record.
    pub history_tag: String,
}

/// The terminal decision for one finished run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// The completion belongs to a session that is no longer visible.
    Stale,
    /// The scan was stopped; the previous snapshot is visible again.
    Cancelled,
    /// The run failed; the previous snapshot is visible again.
    Failed {
        /// The runtime's diagnostic.
        error: String,
        /// Whether the user had asked to stop before the failure.
        stopped: bool,
    },
    /// The runtime returned a result set that is not the requested task set.
    Incomplete {
        /// How many results arrived.
        completed: usize,
        /// How many were requested.
        expected: usize,
    },
    /// A complete replacement scan committed.
    Committed {
        /// The committed session id.
        session_id: String,
        /// The authoritative evidence, shared with the committed snapshot.
        evidence: SharedScanEvidence,
        /// Whether history auto-save should run for this scan.
        auto_save: bool,
    },
    /// A targeted rerun committed into the existing snapshot.
    TargetedCommitted {
        /// The session id of the committed evidence (the base session).
        session_id: String,
        /// The tasks that were replaced.
        task_ids: Vec<String>,
        /// The merged evidence for the whole snapshot.
        evidence: SharedScanEvidence,
    },
    /// The rerun could not be merged; the base snapshot is visible again.
    TargetedFailed {
        /// Why the merge was refused.
        error: String,
    },
}

/// Live, monotonic measurements are intentionally absent from saved scans.
/// The host can repaint a clock without polling workers or copying evidence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanActivity {
    started: Instant,
    longest: Option<(String, Instant)>,
    /// Checks that have actually started and have not produced a result yet.
    pub running: Option<String>,
    /// A stable explanation, separate from the clock for screen readers.
    pub explanation: &'static str,
    /// Stop applies to queued work. No partial replacement is committed.
    pub stop_help: &'static str,
    /// Stop has been requested, even during session startup.
    pub stopping: bool,
    /// No new cancellation request is meaningful while saving or stopping.
    pub can_stop: bool,
}

impl ScanActivity {
    /// Wall-clock estimates would jump when the user corrects the PC clock.
    /// Show the real wait, without pretending to predict time remaining.
    #[must_use]
    pub fn elapsed(&self, now: Instant) -> String {
        fn time(seconds: u64) -> String {
            if seconds >= 60 {
                format!("{} min {:02} s", seconds / 60, seconds % 60)
            } else {
                format!("{seconds} s")
            }
        }
        let since = |start| time(now.saturating_duration_since(start).as_secs());
        let total = since(self.started);
        if let Some((name, at)) = &self.longest {
            format!(
                "Elapsed {total} · Longest running check · {name} ({})",
                since(*at)
            )
        } else {
            format!("Elapsed {total}")
        }
    }
}

#[derive(Debug)]
struct RunningCheck {
    id: String,
    name: String,
    started: Instant,
}

fn check_explanation(id: &str) -> &'static str {
    match id {
        "dism_scan_health" => {
            "Windows is checking its system image for corruption. This deep check can take several minutes and makes no repairs."
        }
        "dism_health" => {
            "Windows is checking whether it has already recorded a problem with its system image."
        }
        "disk_fragmentation" | "chkdsk" | "disk_usage" => {
            "Windows is inspecting storage. On large or busy drives this can take several minutes."
        }
        "windows_update" | "windows_update_events" => {
            "Windows is reading recent update records. This check does not install updates."
        }
        "event_logs" | "event_codes_critical" => {
            "Windows is reading recent event records. Large logs can take longer to search."
        }
        "network_path" => {
            "Checking the network path. A connection that does not respond can take longer to check."
        }
        _ => "Some checks take longer than others. Progress counts finished checks.",
    }
}

/// The portable scan session machine.
#[derive(Debug, Default)]
pub struct ScanState {
    snapshot: ScanSnapshot,
    phase: ScanPhase,
    previous: Option<ScanSnapshot>,
    overlay: Option<TargetedOverlay>,
    policy: Option<ScanPolicy>,
    statuses: HashMap<String, TaskProgressStatus>,
    current_task: Option<String>,
    /// The tasks still running, in start order: the label names them all, so a
    /// slow task is never hidden behind the one that merely started last.
    running: Vec<RunningCheck>,
    cancel_requested: bool,
    started_at: Option<Instant>,
}

/// "Disk Fragmentation · BSOD Minidumps": every task still running, oldest
/// first, at most three named.
#[must_use]
pub fn running_label(running: &[(String, String)]) -> Option<String> {
    running_names(running.iter().map(|(_, name)| name.as_str()))
}

fn running_names<'a>(running: impl ExactSizeIterator<Item = &'a str>) -> Option<String> {
    if running.len() == 0 {
        return None;
    }
    let rest = running.len().saturating_sub(3);
    let names: Vec<_> = running.take(3).collect();
    let label = names.join(" · ");
    Some(if rest > 0 {
        format!("{label} · +{rest} more")
    } else {
        label
    })
}

impl ScanState {
    /// A machine with no committed evidence.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The committed (or in-flight) snapshot.
    #[must_use]
    pub const fn snapshot(&self) -> &ScanSnapshot {
        &self.snapshot
    }

    /// Whether the committed evidence (the session a retained case belongs
    /// to) is private. A replacement scan sets `snapshot.private` from its
    /// own policy the moment it begins; that must not reach the case it is
    /// about to replace.
    #[must_use]
    pub fn committed_private(&self) -> bool {
        self.committed_snapshot().private
    }

    /// Issue replies can still describe the committed session while another
    /// scan is starting or collecting. Neither transaction has committed yet.
    pub(crate) fn committed_snapshot(&self) -> &ScanSnapshot {
        self.previous
            .as_ref()
            .or_else(|| self.overlay.as_ref().map(|overlay| &overlay.base))
            .unwrap_or(&self.snapshot)
    }

    pub(crate) fn mark_captured(&mut self, at: wfdiag_native_issues::Timestamp) {
        self.snapshot.captured_at = Some(at);
    }

    /// The current phase.
    #[must_use]
    pub const fn phase(&self) -> ScanPhase {
        self.phase
    }

    /// The policy captured when the current scan started.
    #[must_use]
    pub const fn policy(&self) -> Option<&ScanPolicy> {
        self.policy.as_ref()
    }

    /// Per-task progress for the current scan.
    #[must_use]
    pub const fn statuses(&self) -> &HashMap<String, TaskProgressStatus> {
        &self.statuses
    }

    /// The task currently reported as running.
    #[must_use]
    pub fn current_task(&self) -> Option<&str> {
        self.current_task.as_deref()
    }

    /// The oldest unfinished task changes only when a task starts or ends.
    #[must_use]
    pub fn activity(&self) -> Option<ScanActivity> {
        let started = self.started_at?;
        let first = self.running.first();
        let finishing = self.phase == ScanPhase::Finalizing;
        let stopping = self.cancel_requested;
        let explanation = if finishing {
            "Checks finished. Saving the results to History…"
        } else if let Some(task) = first {
            check_explanation(&task.id)
        } else if stopping {
            "Waiting for Windows to finish stopping the scan…"
        } else if self.snapshot.completed == self.snapshot.total && self.snapshot.total > 0 {
            "Preparing your results…"
        } else {
            "Preparing the next checks…"
        };
        Some(ScanActivity {
            started,
            longest: first.map(|task| (task.name.clone(), task.started)),
            running: self.current_task.clone(),
            explanation,
            stop_help: if finishing {
                "The checks are complete."
            } else if stopping {
                "Queued checks have stopped. Waiting for active checks to finish. Your previous results will be kept."
            } else {
                "Stop prevents queued checks from starting and waits for active checks to finish. Your previous results are kept."
            },
            stopping,
            can_stop: !stopping && !finishing,
        })
    }

    /// Whether a targeted-rerun transaction is open.
    #[must_use]
    pub const fn has_overlay(&self) -> bool {
        self.overlay.is_some()
    }

    /// Whether a scan occupies the machine.
    #[must_use]
    pub const fn is_busy(&self) -> bool {
        !matches!(self.phase, ScanPhase::Idle)
    }

    /// Whether the user has asked for the current scan to stop.
    #[must_use]
    pub const fn cancel_requested(&self) -> bool {
        self.cancel_requested
    }

    /// Open a scan transaction.
    ///
    /// Returns `true` when the transaction invalidates derived content
    /// immediately (every replacement scan). A targeted rerun returns `false`:
    /// it defers invalidation to its commit so a failure leaves the previous
    /// evidence and every projection derived from it intact.
    pub fn begin(
        &mut self,
        scan_kind: ScanKind,
        task_ids: Vec<String>,
        policy: ScanPolicy,
    ) -> bool {
        let previous = self.snapshot.clone();
        self.previous = None;
        self.overlay =
            TargetedOverlay::for_committed_session(scan_kind, &task_ids, previous.clone());
        let replacement = self.overlay.is_none();
        if replacement {
            self.snapshot.captured_at = None;
            self.snapshot.private = policy.private;
            self.previous = Some(previous);
        }
        self.statuses = task_ids
            .iter()
            .cloned()
            .map(|task_id| (task_id, TaskProgressStatus::Queued))
            .collect();
        self.snapshot.skipped_ids.clear();
        self.snapshot.task_ids = task_ids;
        self.snapshot.scan_kind = Some(scan_kind);
        self.snapshot.total = self.snapshot.task_ids.len();
        self.snapshot.completed = 0;
        self.snapshot.errors = 0;
        self.snapshot.duration_ms = 0;
        self.policy = Some(policy);
        self.phase = ScanPhase::Starting;
        self.cancel_requested = false;
        self.current_task = None;
        self.running.clear();
        self.started_at = Some(Instant::now());
        replacement
    }

    /// Record scope separately from runnable task IDs. These IDs are never
    /// forwarded to the executor or promoted to a future approval.
    pub(crate) fn record_skipped(&mut self, ids: &[String]) {
        self.snapshot.skipped_ids = ids.to_vec();
    }

    /// Accept the runtime's session id.
    ///
    /// Returns `false` for a stale start completion, which must never replace
    /// newer visible evidence.
    pub fn session_started(
        &mut self,
        session_id: String,
        scan_kind: ScanKind,
        total: usize,
    ) -> bool {
        if self.phase != ScanPhase::Starting || self.snapshot.scan_kind != Some(scan_kind) {
            return false;
        }
        self.phase = ScanPhase::Running;
        self.snapshot.total = total;
        self.snapshot.completed = 0;
        self.snapshot.errors = 0;
        self.snapshot.duration_ms = 0;
        self.snapshot.session_id = Some(session_id);
        self.current_task = None;
        self.running.clear();
        if self.overlay.is_none() {
            self.snapshot.results.clear();
        }
        true
    }

    /// The session could not be created; restore the previous snapshot.
    pub fn start_failed(&mut self) {
        self.restore_previous();
        self.reset();
    }

    /// Apply one streamed progress event. Returns `false` when it belongs to
    /// another session.
    pub fn apply_progress(&mut self, progress: &TaskProgress, catalog: &[DiagnosticTask]) -> bool {
        if !matches!(self.phase, ScanPhase::Running | ScanPhase::Cancelling)
            || self.snapshot.session_id.as_deref() != Some(progress.session_id.as_str())
            || !self.statuses.contains_key(&progress.task_id)
            || (progress.status == TaskProgressStatus::Running
                && self.statuses[&progress.task_id].is_terminal())
        {
            return false;
        }
        self.statuses
            .insert(progress.task_id.clone(), progress.status);
        if progress.status == TaskProgressStatus::Running {
            let name = progress.task_name.clone().unwrap_or_else(|| {
                catalog
                    .iter()
                    .find(|task| task.id == progress.task_id)
                    .map_or_else(|| progress.task_id.clone(), |task| task.name.clone())
            });
            if let Some(check) = self
                .running
                .iter_mut()
                .find(|check| check.id == progress.task_id)
            {
                // DISM can update its percentage without restarting the clock.
                check.name = name;
            } else {
                self.running.push(RunningCheck {
                    id: progress.task_id.clone(),
                    name,
                    started: Instant::now(),
                });
            }
        } else {
            self.running.retain(|check| check.id != progress.task_id);
        }
        self.current_task = running_names(self.running.iter().map(|check| check.name.as_str()));
        self.update_counts();
        true
    }

    /// Apply one streamed task result. Returns `false` when it belongs to
    /// another session.
    pub fn apply_result(
        &mut self,
        result: DiagnosticTaskResult,
        catalog: &[DiagnosticTask],
    ) -> bool {
        if !matches!(self.phase, ScanPhase::Running | ScanPhase::Cancelling)
            || self.snapshot.session_id.as_deref() != Some(result.session_id.as_str())
            || !self.statuses.contains_key(&result.task_id)
        {
            return false;
        }
        self.statuses.insert(
            result.task_id.clone(),
            if result.success {
                TaskProgressStatus::Completed
            } else {
                TaskProgressStatus::Failed
            },
        );
        self.running.retain(|check| check.id != result.task_id);
        self.current_task = running_names(self.running.iter().map(|check| check.name.as_str()));
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.stage(result);
            self.update_counts();
            return true;
        }
        if let Some(existing) = self
            .snapshot
            .results
            .iter_mut()
            .find(|existing| existing.task_id == result.task_id)
        {
            *existing = result;
        } else {
            self.snapshot.results.push(result);
        }
        let order = catalog_order(catalog);
        self.snapshot.results.sort_by_key(|result| {
            order
                .get(result.task_id.as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });
        self.update_counts();
        true
    }

    /// Revoking permission during collection takes effect before the scan
    /// is queued for saving. Enabling it only applies to future sessions.
    pub(crate) fn disarm_history(&mut self) {
        if let Some(policy) = &mut self.policy {
            policy.auto_save = false;
        }
    }

    /// Once revoked, this scan can never arm a new automatic run.
    pub(crate) fn disarm_fixes(&mut self) {
        if let Some(policy) = &mut self.policy {
            policy.after_scan_fixes = false;
        }
    }

    /// Record that the user asked to stop.
    ///
    /// Returns `true` when the caller should send a cancel request to the
    /// runtime; a scan that is still starting only records the intent and
    /// cancels once its session exists.
    pub fn request_cancel(&mut self) -> bool {
        self.disarm_fixes();
        match self.phase {
            ScanPhase::Starting => {
                self.cancel_requested = true;
                false
            }
            ScanPhase::Running => {
                self.cancel_requested = true;
                self.phase = ScanPhase::Cancelling;
                true
            }
            ScanPhase::Idle | ScanPhase::Cancelling | ScanPhase::Finalizing => false,
        }
    }

    /// Cancellation was refused by the runtime; the run continues.
    pub fn cancel_failed(&mut self) {
        if self.phase == ScanPhase::Cancelling {
            self.phase = ScanPhase::Running;
        }
        self.cancel_requested = false;
    }

    /// Decide what one finished run means for the visible evidence.
    pub fn finish_run(
        &mut self,
        session_id: &str,
        cancelled: bool,
        evidence: Result<SharedScanEvidence, String>,
        catalog: &[DiagnosticTask],
    ) -> RunOutcome {
        if self.snapshot.session_id.as_deref() != Some(session_id) {
            return RunOutcome::Stale;
        }
        self.update_counts();
        // Stop may reach the UI before the last result, but reach the
        // worker after it. The visible transaction must still roll back.
        if cancelled || self.cancel_requested {
            self.restore_previous();
            self.reset();
            return RunOutcome::Cancelled;
        }
        let evidence = match evidence {
            Ok(evidence) => evidence,
            Err(error) => {
                let stopped = self.cancel_requested || self.phase == ScanPhase::Cancelling;
                self.restore_previous();
                self.reset();
                return RunOutcome::Failed { error, stopped };
            }
        };
        let expected = self.snapshot.task_ids.len();
        if !evidence_is_complete(&evidence, &self.snapshot.task_ids) {
            let completed = evidence.len();
            self.restore_previous();
            self.reset();
            return RunOutcome::Incomplete {
                completed,
                expected,
            };
        }

        if let Some(overlay) = self.overlay.as_ref() {
            let targets = overlay.target_task_ids().to_vec();
            let mut staged = Vec::with_capacity(targets.len());
            for target in &targets {
                let Some(output) = evidence.get(target) else {
                    let error = format!("targeted rerun did not return `{target}`");
                    self.restore_previous();
                    self.reset();
                    return RunOutcome::TargetedFailed { error };
                };
                staged.push(DiagnosticTaskResult::new(
                    session_id,
                    target.clone(),
                    std::sync::Arc::clone(output),
                ));
            }
            return match overlay.commit(staged, catalog) {
                Ok(mut committed) => {
                    // A denied recheck cannot erase a previously collected
                    // measurement. Its own coverage still records the denial.
                    for id in &self.snapshot.skipped_ids {
                        if !committed.task_ids.contains(id) && !committed.skipped_ids.contains(id) {
                            committed.skipped_ids.push(id.clone());
                        }
                    }
                    let committed_session = committed
                        .effective_session_id()
                        .unwrap_or_else(|| session_id.to_string());
                    let merged = committed.evidence();
                    self.snapshot = committed;
                    self.overlay = None;
                    self.previous = None;
                    self.reset();
                    RunOutcome::TargetedCommitted {
                        session_id: committed_session,
                        task_ids: targets,
                        evidence: merged,
                    }
                }
                Err(error) => {
                    self.restore_previous();
                    self.reset();
                    RunOutcome::TargetedFailed { error }
                }
            };
        }

        self.snapshot.results = authoritative_rows(session_id, &evidence, catalog);
        self.update_counts();
        self.previous = None;
        let auto_save = self
            .policy
            .as_ref()
            .is_some_and(|policy| policy.auto_save && !policy.private);
        self.phase = ScanPhase::Finalizing;
        self.cancel_requested = false;
        self.current_task = None;
        self.running.clear();
        if !auto_save {
            self.reset();
        }
        RunOutcome::Committed {
            session_id: session_id.to_string(),
            evidence,
            auto_save,
        }
    }

    /// History persistence finished (or was skipped); leave the finalizing
    /// phase. Returns `false` when the acknowledgement is stale.
    pub fn finish_finalization(&mut self, session_id: &str) -> bool {
        if self.phase != ScanPhase::Finalizing
            || self.snapshot.session_id.as_deref() != Some(session_id)
        {
            return false;
        }
        self.reset();
        true
    }

    /// Adopt an externally loaded snapshot (a history scan opened by the
    /// user). Refused while a scan is in flight.
    pub fn adopt(&mut self, snapshot: ScanSnapshot) -> bool {
        if self.is_busy() {
            return false;
        }
        self.previous = None;
        self.overlay = None;
        self.snapshot = snapshot;
        true
    }

    fn restore_previous(&mut self) {
        let previous = self
            .overlay
            .take()
            .map(TargetedOverlay::rollback)
            .or_else(|| self.previous.take());
        self.snapshot = previous.unwrap_or_default();
    }

    fn reset(&mut self) {
        self.phase = ScanPhase::Idle;
        self.policy = None;
        self.overlay = None;
        self.statuses.clear();
        self.current_task = None;
        self.running.clear();
        self.cancel_requested = false;
        self.started_at = None;
    }

    fn update_counts(&mut self) {
        if let Some(overlay) = self.overlay.as_ref() {
            (self.snapshot.completed, self.snapshot.errors) = overlay.staged_counts();
        } else {
            self.snapshot.completed = self.snapshot.results.len();
            self.snapshot.errors = self
                .snapshot
                .results
                .iter()
                .filter(|result| !result.success)
                .count();
        }
        if let Some(started) = self.started_at {
            self.snapshot.duration_ms =
                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RunOutcome, ScanPhase, ScanPolicy, ScanState, TargetedOverlay, running_label};
    use std::collections::HashMap;
    use std::sync::Arc;
    use wfdiag_native_diagnostics::{DiagnosticTask, ScanKind};
    use wfdiag_native_issues::TaskResult;
    use wfdiag_ui_core::DiagnosticTaskResult;
    use wfdiag_ui_core::{TaskProgress, TaskProgressStatus};

    fn catalog() -> Vec<DiagnosticTask> {
        ["os_info", "processor", "logical_disk"]
            .into_iter()
            .map(|id| DiagnosticTask {
                id: id.to_string(),
                name: format!("Task {id}"),
                description: String::new(),
                category: "Test".to_string(),
                admin_required: false,
            })
            .collect()
    }

    fn row(session: &str, task: &str, success: bool) -> DiagnosticTaskResult {
        DiagnosticTaskResult::new(
            session,
            task,
            Arc::new(TaskResult {
                success,
                output: format!("{task}-output"),
                error: None,
                duration_ms: 1,
            }),
        )
    }

    fn evidence(session: &str, tasks: &[(&str, bool)]) -> wfdiag_native_issues::SharedScanEvidence {
        let _ = session;
        Arc::new(
            tasks
                .iter()
                .map(|(task, success)| {
                    (
                        (*task).to_string(),
                        Arc::new(TaskResult {
                            success: *success,
                            output: format!("{task}-output"),
                            error: None,
                            duration_ms: 1,
                        }),
                    )
                })
                .collect::<HashMap<_, _>>(),
        )
    }

    fn policy() -> ScanPolicy {
        ScanPolicy {
            after_scan_fixes: true,
            private: false,
            auto_save: true,
            max_concurrent_tasks: 5,
            history_tag: "Quick Scan".to_string(),
        }
    }

    fn committed_quick_scan() -> ScanState {
        let mut state = ScanState::new();
        assert!(state.begin(
            ScanKind::Quick,
            vec!["os_info".to_string(), "processor".to_string()],
            policy(),
        ));
        assert!(state.session_started("scan_1".to_string(), ScanKind::Quick, 2));
        let outcome = state.finish_run(
            "scan_1",
            false,
            Ok(evidence(
                "scan_1",
                &[("os_info", true), ("processor", true)],
            )),
            &catalog(),
        );
        assert!(matches!(outcome, RunOutcome::Committed { .. }));
        assert!(state.finish_finalization("scan_1"));
        state
    }

    #[test]
    fn the_running_label_names_every_task_still_running_not_the_last_started() {
        let mut state = ScanState::new();
        assert!(state.begin(
            ScanKind::Quick,
            vec![
                "disk_fragmentation".to_string(),
                "minidump".to_string(),
                "os_info".to_string(),
            ],
            policy(),
        ));
        assert!(state.session_started("scan_1".to_string(), ScanKind::Quick, 3));
        let progress = |task_id: &str, status: TaskProgressStatus| TaskProgress {
            session_id: "scan_1".to_string(),
            task_id: task_id.to_string(),
            status,
            task_name: Some(task_id.replace('_', " ")),
            success: None,
        };
        let catalog = catalog();
        state.apply_progress(
            &progress("disk_fragmentation", TaskProgressStatus::Running),
            &catalog,
        );
        state.apply_progress(&progress("minidump", TaskProgressStatus::Running), &catalog);
        assert_eq!(state.current_task(), Some("disk fragmentation · minidump"));
        // The last-started task finishes first: the label must fall back to
        // the one that is actually still running.
        state.apply_progress(
            &progress("minidump", TaskProgressStatus::Completed),
            &catalog,
        );
        assert_eq!(state.current_task(), Some("disk fragmentation"));
        state.apply_progress(
            &progress("disk_fragmentation", TaskProgressStatus::Completed),
            &catalog,
        );
        assert_eq!(state.current_task(), None);
        assert_eq!(
            running_label(&[
                ("a".to_string(), "A".to_string()),
                ("b".to_string(), "B".to_string()),
                ("c".to_string(), "C".to_string()),
                ("d".to_string(), "D".to_string()),
            ]),
            Some("A · B · C · +1 more".to_string())
        );
    }

    #[test]
    fn scan_clock_follows_the_oldest_active_check_and_stop_restores_the_base() {
        use std::time::Duration;
        let mut state = committed_quick_scan();
        let previous = state.snapshot().clone();
        assert!(state.activity().is_none());
        let ids = vec!["dism_scan_health".to_owned(), "chkdsk".to_owned()];
        assert!(state.begin(ScanKind::Full, ids, policy()));
        assert!(state.session_started("slow".into(), ScanKind::Full, 2));
        let start = state.started_at.unwrap();
        let running = |id: &str| TaskProgress {
            session_id: "slow".into(),
            task_id: id.into(),
            task_name: Some(id.to_string()),
            status: TaskProgressStatus::Running,
            success: None,
        };
        assert!(state.apply_progress(&running("dism_scan_health"), &[]));
        assert!(state.apply_progress(&running("chkdsk"), &[]));
        state.running[0].started = start + Duration::from_secs(3);
        state.running[1].started = start + Duration::from_secs(20);
        assert!(state.apply_progress(&running("dism_scan_health"), &[]));
        let now = start + Duration::from_secs(121);
        let waiting = state.activity().unwrap();
        assert_eq!(
            waiting.elapsed(now),
            "Elapsed 2 min 01 s · Longest running check · dism_scan_health (1 min 58 s)"
        );
        assert!(waiting.explanation.contains("several minutes") && waiting.can_stop);
        assert!(state.apply_result(row("slow", "dism_scan_health", false), &[]));
        assert!(!state.apply_progress(&running("dism_scan_health"), &[]));
        assert!(
            state
                .activity()
                .unwrap()
                .elapsed(now)
                .ends_with("chkdsk (1 min 41 s)")
        );
        assert!(state.request_cancel());
        let stopping = state.activity().unwrap();
        assert!(stopping.stopping && !stopping.can_stop);
        assert!(stopping.stop_help.contains("active checks"));
        assert!(matches!(
            state.finish_run("slow", true, Ok(evidence("slow", &[])), &[]),
            RunOutcome::Cancelled
        ));
        assert!(state.activity().is_none());
        assert_eq!(state.snapshot(), &previous);
    }

    #[test]
    fn a_replacement_scan_commits_catalog_ordered_evidence() {
        let state = committed_quick_scan();
        assert_eq!(state.phase(), ScanPhase::Idle);
        let ids: Vec<&str> = state
            .snapshot()
            .results
            .iter()
            .map(|result| result.task_id.as_str())
            .collect();
        assert_eq!(ids, ["os_info", "processor"]);
        assert_eq!(state.snapshot().completed, 2);
        assert_eq!(state.snapshot().errors, 0);
    }

    #[test]
    fn a_stale_start_completion_cannot_replace_newer_evidence() {
        let mut state = committed_quick_scan();
        assert!(!state.session_started("scan_stale".to_string(), ScanKind::Full, 9));
        assert_eq!(state.snapshot().session_id.as_deref(), Some("scan_1"));
    }

    #[test]
    fn a_targeted_rerun_replaces_exactly_one_row_and_keeps_the_rest() {
        let mut state = committed_quick_scan();
        let deferred = state.begin(
            ScanKind::Targeted,
            vec!["processor".to_string()],
            ScanPolicy {
                auto_save: false,
                ..policy()
            },
        );
        assert!(!deferred, "a targeted rerun defers invalidation to commit");
        assert!(state.has_overlay());
        assert!(state.session_started("scan_2".to_string(), ScanKind::Targeted, 1));
        // The base snapshot stays visible while the rerun is in flight.
        assert_eq!(state.snapshot().results.len(), 2);

        assert!(state.apply_result(row("scan_2", "processor", false), &catalog()));
        assert_eq!(state.snapshot().completed, 1);
        assert_eq!(state.snapshot().errors, 1);

        let outcome = state.finish_run(
            "scan_2",
            false,
            Ok(evidence("scan_2", &[("processor", false)])),
            &catalog(),
        );
        let RunOutcome::TargetedCommitted {
            session_id,
            task_ids,
            evidence,
        } = outcome
        else {
            panic!("the rerun should commit into the base snapshot")
        };
        assert_eq!(session_id, "scan_1");
        assert_eq!(task_ids, ["processor"]);
        assert_eq!(evidence.len(), 2);
        assert_eq!(state.snapshot().results.len(), 2);
        assert!(!state.snapshot().results[1].success, "processor replaced");
        assert!(state.snapshot().results[0].success, "os_info untouched");
        // Every row keeps the committed session identity.
        assert!(
            state
                .snapshot()
                .results
                .iter()
                .all(|result| result.session_id == "scan_1")
        );
        assert!(!state.has_overlay());
    }

    #[test]
    fn a_failed_targeted_rerun_rolls_back_to_the_untouched_base() {
        let mut state = committed_quick_scan();
        state.begin(
            ScanKind::Targeted,
            vec!["processor".to_string()],
            ScanPolicy {
                auto_save: false,
                ..policy()
            },
        );
        assert!(state.session_started("scan_2".to_string(), ScanKind::Targeted, 1));
        let outcome = state.finish_run("scan_2", false, Err("boom".to_string()), &catalog());
        assert_eq!(
            outcome,
            RunOutcome::Failed {
                error: "boom".to_string(),
                stopped: false
            }
        );
        assert_eq!(state.snapshot().session_id.as_deref(), Some("scan_1"));
        assert_eq!(state.snapshot().results.len(), 2);
        assert!(state.snapshot().results.iter().all(|row| row.success));
        assert_eq!(state.phase(), ScanPhase::Idle);
    }

    #[test]
    fn an_incomplete_result_set_restores_the_previous_snapshot() {
        let mut state = committed_quick_scan();
        state.begin(
            ScanKind::Full,
            vec!["os_info".to_string(), "logical_disk".to_string()],
            policy(),
        );
        assert!(state.session_started("scan_3".to_string(), ScanKind::Full, 2));
        let outcome = state.finish_run(
            "scan_3",
            false,
            Ok(evidence("scan_3", &[("os_info", true)])),
            &catalog(),
        );
        assert_eq!(
            outcome,
            RunOutcome::Incomplete {
                completed: 1,
                expected: 2
            }
        );
        assert_eq!(state.snapshot().session_id.as_deref(), Some("scan_1"));
        assert_eq!(state.snapshot().results.len(), 2);
    }

    #[test]
    fn cancelling_restores_the_previous_snapshot_and_skips_auto_save() {
        let mut state = committed_quick_scan();
        state.begin(ScanKind::Full, vec!["os_info".to_string()], policy());
        assert!(state.session_started("scan_4".to_string(), ScanKind::Full, 1));
        assert!(state.request_cancel());
        assert_eq!(state.phase(), ScanPhase::Cancelling);
        let outcome = state.finish_run("scan_4", true, Err("cancelled".to_string()), &catalog());
        assert_eq!(outcome, RunOutcome::Cancelled);
        assert_eq!(state.snapshot().session_id.as_deref(), Some("scan_1"));
    }

    #[test]
    fn a_natural_completion_that_races_stop_restores_the_original_without_saving() {
        let mut state = committed_quick_scan();
        state.begin(ScanKind::Full, vec!["os_info".to_string()], policy());
        assert!(state.session_started("scan_5".to_string(), ScanKind::Full, 1));
        assert!(state.request_cancel());
        let outcome = state.finish_run(
            "scan_5",
            false,
            Ok(evidence("scan_5", &[("os_info", true)])),
            &catalog(),
        );
        assert_eq!(outcome, RunOutcome::Cancelled);
        assert_eq!(state.snapshot().session_id.as_deref(), Some("scan_1"));
        assert_eq!(state.phase(), ScanPhase::Idle);
    }

    #[test]
    fn stopping_a_targeted_retry_discards_even_an_already_queued_result() {
        let mut state = committed_quick_scan();
        let before = state.snapshot().clone();
        assert!(!state.begin(ScanKind::Targeted, vec!["processor".into()], policy()));
        assert!(state.session_started("late".into(), ScanKind::Targeted, 1));
        assert!(state.request_cancel());
        let completed = evidence("late", &[("processor", false)]);
        assert_eq!(
            state.finish_run("late", false, Ok(completed), &catalog()),
            RunOutcome::Cancelled
        );
        assert_eq!(state.snapshot(), &before);
    }

    #[test]
    fn an_overlay_refuses_to_open_without_a_committed_session() {
        assert!(
            TargetedOverlay::for_committed_session(
                ScanKind::Targeted,
                &["processor".to_string()],
                super::ScanSnapshot::default(),
            )
            .is_none()
        );
    }
}

/// The Store 2.5.8 Quick Scan task set.
pub const QUICK_SCAN_TASK_IDS: [&str; 20] = [
    "comp_system",
    "os_info",
    "processor",
    "physical_memory",
    "disk_drive",
    "logical_disk",
    "network_adapter",
    "systeminfo",
    "pending_reboot",
    "device_errors",
    "defender_status",
    "event_codes_critical",
    "services",
    "performance",
    "startup_command",
    "hosts_file",
    "firewall_status",
    "windows_update_events",
    "disk_usage",
    "defender_health",
];

/// Cheap, non-admin issue sources always unioned into a customised Quick Scan
/// so issue detection keeps working when the user trims the task list.
pub const QUICK_DETECTION_SOURCE_TASK_IDS: [&str; 14] = [
    "logical_disk",
    "network_adapter",
    "pending_reboot",
    "device_errors",
    "defender_status",
    "event_codes_critical",
    "services",
    "performance",
    "startup_command",
    "hosts_file",
    "firewall_status",
    "windows_update_events",
    "disk_usage",
    "defender_health",
];

/// Keep a separate set of policy exclusions for a targeted recheck.
/// Duplicated ids can never form a complete scan. A single-use approval
/// has no effect on any other collector or on stored settings.
pub(crate) fn targeted_tasks(
    requested: Vec<String>,
    catalog: &[DiagnosticTask],
    admin: bool,
    network: bool,
    once: bool,
) -> (Vec<String>, Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    let mut allowed = Vec::new();
    let mut skipped = Vec::new();
    let single_connection = once && requested == ["network_path"];
    for id in requested {
        let Some(task) = catalog.iter().find(|task| task.id == id) else {
            continue;
        };
        if !seen.insert(task.id.as_str()) {
            continue;
        }
        if task_runnable(task, admin, network || single_connection) {
            allowed.push(id);
        } else {
            skipped.push(id);
        }
    }
    (allowed, skipped)
}

/// Choose the tasks one scan runs.
///
/// A full scan drops admin-only tasks when the process is not elevated.
/// Targeted scans require a separate list of task IDs and have no default.
/// A quick scan uses the user's custom set when they have one, always
/// unioned with the cheap issue sources. Tasks that send probes off the
/// machine run only when the user has turned connectivity tests on.
#[must_use]
pub fn select_scan_tasks(
    catalog: &[DiagnosticTask],
    scan_kind: ScanKind,
    is_admin: bool,
    custom_quick_tasks: Option<&[String]>,
    network_tests_enabled: bool,
) -> Vec<String> {
    let custom_quick_tasks = custom_quick_tasks.filter(|tasks| !tasks.is_empty());
    catalog
        .iter()
        .filter(|task| task_runnable(task, is_admin, network_tests_enabled))
        .filter(|task| requested(task, scan_kind, custom_quick_tasks))
        .map(|task| task.id.clone())
        .collect()
}

/// Tasks that send probes off this machine. They run only when the user has
/// turned connectivity tests on (`AppSettings::network_tests_enabled`), in
/// every scan kind, from every caller — including the AI chat's
/// `run_diagnostic` tool.
pub const NETWORK_PROBE_TASK_IDS: [&str; 1] = ["network_path"];

/// Whether a task may run under the user's privacy settings.
#[must_use]
pub fn task_allowed_by_privacy(task_id: &str, network_tests_enabled: bool) -> bool {
    network_tests_enabled || !NETWORK_PROBE_TASK_IDS.contains(&task_id)
}

/// A connection approval from a checklist expires after that run, even
/// when the general connection setting is on.
#[must_use]
pub const fn retry_network_allowed(kind: Option<ScanKind>, enabled: bool) -> bool {
    enabled && !matches!(kind, Some(ScanKind::Checklist))
}

/// Whether a diagnostic can be selected or rechecked under current policy.
#[must_use]
pub fn task_runnable(task: &DiagnosticTask, is_admin: bool, network_tests_enabled: bool) -> bool {
    (is_admin || !task.admin_required) && task_allowed_by_privacy(&task.id, network_tests_enabled)
}

#[cfg(test)]
mod selection_tests {
    use super::{Scope, guide_access, select_scan_tasks, task_allowed_by_privacy};
    use wfdiag_native_diagnostics::{DiagnosticTask, ScanKind};

    fn task(id: &str, admin_required: bool) -> DiagnosticTask {
        DiagnosticTask {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            category: "Test".to_string(),
            admin_required,
        }
    }

    #[test]
    fn a_full_scan_drops_admin_tasks_without_elevation() {
        let catalog = vec![task("os_info", false), task("bsod_dumps", true)];
        assert_eq!(
            select_scan_tasks(&catalog, ScanKind::Full, false, None, false),
            ["os_info"]
        );
        assert_eq!(
            select_scan_tasks(&catalog, ScanKind::Full, true, None, false).len(),
            2
        );
    }

    #[test]
    fn a_custom_quick_scan_still_includes_the_issue_sources() {
        let catalog = vec![
            task("os_info", false),
            task("logical_disk", false),
            task("processor", false),
        ];
        let custom = vec!["processor".to_string()];
        let selected = select_scan_tasks(&catalog, ScanKind::Quick, false, Some(&custom), false);
        assert!(selected.contains(&"processor".to_string()));
        assert!(
            selected.contains(&"logical_disk".to_string()),
            "cheap issue sources are always unioned in"
        );
        assert!(!selected.contains(&"os_info".to_string()));
    }

    #[test]
    fn displayed_scope_and_access_follow_the_real_selection_policy() {
        let catalog = vec![
            task("logical_disk", false),
            task("network_path", false),
            task("chkdsk", true),
            task("os_info", false),
            task("comp_system", false),
        ];
        for admin in [false, true] {
            for online in [false, true] {
                for full in [true, false] {
                    let scope = Scope::preview(&catalog, full, admin, None, online);
                    let kind = if full {
                        ScanKind::Full
                    } else {
                        ScanKind::Quick
                    };
                    assert_eq!(
                        scope.available(),
                        select_scan_tasks(&catalog, kind, admin, None, online).len()
                    );
                }
                for choice in [
                    wfdiag_native_issues::guidance::Symptom::Space,
                    wfdiag_native_issues::guidance::Symptom::Internet,
                ] {
                    let info = guide_access(&catalog, choice, admin, online);
                    let count =
                        select_scan_tasks(&catalog, ScanKind::Guided(choice), admin, None, online)
                            .len();
                    assert!(info.starts_with(&format!("{count} checks")));
                    assert_eq!(
                        info.contains("admin access"),
                        !admin && choice == wfdiag_native_issues::guidance::Symptom::Space
                    );
                    assert_eq!(
                        info.contains("Connection tests on"),
                        online && choice == wfdiag_native_issues::guidance::Symptom::Internet
                    );
                }
            }
        }
    }
    #[test]
    fn overview_groups_gaps_and_offers_only_distinct_runnable_sources() {
        use wfdiag_native_issues::{DetectCtx, Timestamp, detect_all_with, overview::CheckGap};
        let catalog = vec![
            task("performance", false),
            task("network_path", false),
            task("drivers_list", false),
            task("chkdsk", true),
        ];
        let scan = super::ScanSnapshot {
            results: vec![wfdiag_ui_core::DiagnosticTaskResult::new(
                "s",
                "performance",
                std::sync::Arc::new(wfdiag_native_issues::TaskResult {
                    success: false,
                    output: String::new(),
                    error: Some("timed out".into()),
                    duration_ms: 1,
                }),
            )],
            completed: 1,
            errors: 1,
            ..super::ScanSnapshot::default()
        };
        let evidence = scan.evidence();
        let issues = detect_all_with(
            &DetectCtx {
                results: evidence.as_ref(),
                now: Timestamp::from_secs(1_800_000_000),
                temp_file_count: Some(0),
                parsed_cache: std::cell::RefCell::default(),
            },
            &|_| None,
        );
        let overview = scan.overview(&issues, &catalog, false, false);
        assert_eq!(
            overview.gap_for("high_memory_usage"),
            Some(CheckGap::Inconclusive)
        );
        assert_eq!(overview.gap_for("outdated_drivers"), Some(CheckGap::NotRun));
        assert_eq!(
            overview.gap_for("disk_unhealthy"),
            Some(CheckGap::Administrator)
        );
        assert_eq!(
            overview.gap_for("no_internet"),
            Some(CheckGap::ConnectivityOff)
        );
        assert_eq!(overview.additional_tasks, ["drivers_list"]);
        assert_eq!(overview.retry_tasks, ["performance"]);
        assert_eq!(
            (overview.collected, overview.failed, overview.timed_out),
            (0, 0, 1)
        );
        let enabled = scan.overview(&issues, &catalog, true, true);
        assert_eq!(
            enabled.additional_tasks,
            ["drivers_list", "network_path", "chkdsk"]
        );
    }

    #[test]
    fn the_default_quick_scan_uses_the_shipping_task_set() {
        let catalog = vec![task("os_info", false), task("unlisted", false)];
        assert_eq!(
            select_scan_tasks(&catalog, ScanKind::Quick, true, None, false),
            ["os_info"]
        );
    }

    #[test]
    fn network_probes_run_only_when_connectivity_tests_are_on() {
        let catalog = vec![task("os_info", false), task("network_path", false)];
        for kind in [ScanKind::Quick, ScanKind::Full, ScanKind::Targeted] {
            let custom = vec!["network_path".to_string()];
            let selected = select_scan_tasks(&catalog, kind, true, Some(&custom), false);
            assert!(
                !selected.iter().any(|id| id == "network_path"),
                "{kind:?} must not probe the network while tests are off"
            );
        }
        assert!(
            select_scan_tasks(&catalog, ScanKind::Full, true, None, true)
                .iter()
                .any(|id| id == "network_path")
        );
        assert!(task_allowed_by_privacy("os_info", false));
        assert!(!task_allowed_by_privacy("network_path", false));
        assert!(task_allowed_by_privacy("network_path", true));
    }

    #[test]
    fn custom_quick_scan_respects_admin_required_filter() {
        let catalog = vec![task("os_info", false), task("defender_status", true)];
        let custom = vec!["os_info".to_string(), "defender_status".to_string()];
        assert_eq!(
            select_scan_tasks(&catalog, ScanKind::Quick, false, Some(&custom), false),
            ["os_info"]
        );
        assert_eq!(
            select_scan_tasks(&catalog, ScanKind::Quick, true, Some(&custom), false),
            ["os_info", "defender_status"]
        );
    }
}

fn requested(
    task: &DiagnosticTask,
    scan_kind: ScanKind,
    custom_quick_tasks: Option<&[String]>,
) -> bool {
    match scan_kind {
        ScanKind::Quick => custom_quick_tasks.map_or_else(
            || QUICK_SCAN_TASK_IDS.contains(&task.id.as_str()),
            |tasks| {
                tasks.iter().any(|task_id| task_id == &task.id)
                    || QUICK_DETECTION_SOURCE_TASK_IDS.contains(&task.id.as_str())
            },
        ),
        ScanKind::Guided(symptom) => {
            matches!(task.id.as_str(), "comp_system" | "os_info")
                || symptom.guide().checks.contains(&task.id.as_str())
        }
        // Only explicit IDs can start a targeted scan or reviewed checklist.
        ScanKind::Checklist | ScanKind::Targeted => false,
        ScanKind::Full => true,
    }
}

/// Scope details for a symptom tile. No change to the task policy or permissions.
#[must_use]
pub fn guide_access(
    catalog: &[DiagnosticTask],
    symptom: wfdiag_native_issues::guidance::Symptom,
    admin: bool,
    network: bool,
) -> String {
    let mut eligible = 0;
    let mut elevated = 0;
    let mut probe = false;
    for task in catalog
        .iter()
        .filter(|task| requested(task, ScanKind::Guided(symptom), None))
    {
        probe |= !task_allowed_by_privacy(&task.id, false);
        if task_runnable(task, admin, network) {
            eligible += 1;
        } else if !admin && task.admin_required {
            elevated += 1;
        }
    }
    let checks = if eligible == 1 { "check" } else { "checks" };
    let mut parts = vec![format!("{eligible} {checks}")];
    if elevated > 0 {
        parts.push(format!("{elevated} more with admin access"));
    }
    if probe {
        parts.push(
            if network {
                "Connection tests on"
            } else {
                "Connection tests off"
            }
            .into(),
        );
    }
    parts.join(" · ")
}

/// Read-only preview using exactly the policy that dispatch will evaluate
/// again. Never expands a custom quick list, consent or a checklist.
pub struct Scope<'a> {
    /// Sections in shipping catalog order.
    pub categories: Vec<&'a str>,
    /// Each requested check with any reason it cannot run.
    pub rows: Vec<(&'a DiagnosticTask, Option<&'static str>)>,
}
impl<'a> Scope<'a> {
    /// A preview is not authorization to start a scan.
    #[must_use]
    pub fn preview(
        catalog: &'a [DiagnosticTask],
        full: bool,
        admin: bool,
        custom: Option<&[String]>,
        network: bool,
    ) -> Self {
        let kind = if full {
            ScanKind::Full
        } else {
            ScanKind::Quick
        };
        let custom = custom.filter(|tasks| !tasks.is_empty());
        let mut categories = Vec::new();
        let mut rows = Vec::new();
        for task in catalog.iter().filter(|t| requested(t, kind, custom)) {
            if !categories.contains(&task.category.as_str()) {
                categories.push(task.category.as_str());
            }
            let blocked = if !task_allowed_by_privacy(&task.id, network) {
                Some("Connection tests off")
            } else if task.admin_required && !admin {
                Some("Administrator access")
            } else {
                None
            };
            rows.push((task, blocked));
        }
        Self { categories, rows }
    }

    /// Number of checks currently eligible.
    #[must_use]
    pub fn available(&self) -> usize {
        self.rows
            .iter()
            .filter(|(_, reason)| reason.is_none())
            .count()
    }
}

/// A preview for one visual section. Only displayed sources can be selected.
/// A checklist is deliberately not a source of arbitrary targeted requests.
impl<'a> Scope<'a> {
    /// Preserve catalog order and the existing access and network policy.
    #[must_use]
    pub fn section(
        catalog: &'a [DiagnosticTask],
        area: wfdiag_native_issues::guidance::Area,
        topic: super::dashboard::Topic,
        admin: bool,
        network_enabled: bool,
        checklist: bool,
    ) -> Self {
        let ids = area.display_sources();
        let mut scope = Self::preview(catalog, true, admin, None, network_enabled);
        scope
            .rows
            .retain(|(task, _)| ids.contains(&task.id) && topic.shows(area, &task.id));
        if checklist {
            for (_, blocked) in &mut scope.rows {
                *blocked = Some("Review the original checklist");
            }
        }
        scope.categories.retain(|category| {
            scope
                .rows
                .iter()
                .any(|(task, _)| task.category == *category)
        });
        scope
    }
    /// Never widen the displayed set if access changes between view and click.
    #[must_use]
    pub fn permitted(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|(_, reason)| reason.is_none())
            .map(|(task, _)| task.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;
    use crate::domain::dashboard::Topic;
    use wfdiag_native_issues::guidance::Area;
    #[test]
    fn the_section_request_is_explicit_and_never_inherits_one_time_permission() {
        let catalog = [
            "network_adapter",
            "network_path",
            "store_apps",
            "installed_programs",
            "drivers_list",
        ]
        .map(|id| DiagnosticTask {
            id: id.into(),
            name: id.into(),
            category: "Test".into(),
            description: String::new(),
            admin_required: id == "store_apps",
        });
        let section = |area, topic, admin, enabled, checklist| {
            Scope::section(&catalog, area, topic, admin, enabled, checklist).permitted()
        };
        assert_eq!(
            section(Area::Performance, Topic::Apps, false, false, false),
            ["installed_programs"]
        );
        assert_eq!(
            section(Area::Performance, Topic::Apps, true, true, false),
            ["store_apps", "installed_programs"]
        );
        assert_eq!(
            section(Area::Network, Topic::Overview, true, false, false),
            ["network_adapter"]
        );
        assert_eq!(
            section(Area::Network, Topic::Overview, true, true, false),
            ["network_adapter", "network_path"]
        );
        assert_eq!(
            section(Area::Network, Topic::Overview, true, true, true),
            Vec::<String>::new()
        );
        assert_eq!(
            section(Area::Hardware, Topic::Drivers, false, false, false),
            ["drivers_list"]
        );
    }
}
