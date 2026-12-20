//! The facade's read-only chat tool backend.
//!
//! The tool registry is **strictly read-only**. `run_diagnostic` executes one
//! catalog task and returns its text; nothing else touches the system, and the
//! two tools that look like actions —`request_full_scan` and
//! `stage_remediation` — deliberately return a typed envelope for the host to
//! act on rather than starting a scan or running a remediation themselves.
//!
//! The evidence a turn reads is captured once, on the service's thread, into
//! [`ChatToolSnapshot`]. The worker may read that value but holds no reference
//! back into service state, which is what lets a turn keep answering about the
//! scan it was asked about even while a newer scan replaces it.

use crate::domain::scan::task_allowed_by_privacy;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use wfdiag_native_ai_chat::tools::{
    FixText, FixTextTier, IssueText, IssueTextSeverity, IssueTextStatus, ScanText, ScanTextKind,
    StageableIssue, StageableRemediation, TaskResultText, bounded_scan_summary_text,
    detected_issues_text, request_full_scan_envelope, scan_coverage, scan_summary_text,
    stage_remediation_envelope, tool_catalog,
};
use wfdiag_native_ai_chat::{
    BoundedToolBackend, BoundedToolCatalog, BoundedToolOperation, ChatTurnTools, ScanCoverage,
    ToolFuture, search_windows_knowledge, truncate_output,
};
use wfdiag_native_diagnostics::network_path::ProbePermit;
use wfdiag_native_diagnostics::{DiagnosticExecutor, ScanKind};
use wfdiag_native_history::{NativeHistoryRuntime, ScanRecord, ScanSummary, TaskChange};
use wfdiag_native_issues::RemediationTier;
use wfdiag_native_issues::correlation::likely_cause;
use wfdiag_native_issues::next_steps::{InAppAction, do_this_first, in_app_action};
use wfdiag_native_issues::projection::project_issues;
use wfdiag_native_issues::{Issue, IssueSeverity, IssueStatus, RemediationSummary};
use wfdiag_ui_core::{DiagnosticTaskResult, SystemStats};

/// The scan half of one turn's evidence.
#[derive(Clone, Debug)]
pub struct ChatScanSnapshot {
    /// The session the evidence came from.
    pub session_id: String,
    /// Age of the committed scan at turn capture, shared by all retries.
    pub age_minutes: Option<u64>,
    /// Which scan produced it.
    pub scan_kind: ScanKind,
    /// The tasks the scan selected.
    pub selected_tasks: Vec<String>,
    /// The results collected so far.
    pub results: Vec<DiagnosticTaskResult>,
    /// Whether the scan is still running.
    pub running: bool,
}

/// A reviewed conversation has a narrower evidence boundary than normal chat.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceMode {
    /// Standard bounded, read-only diagnostic tools.
    #[default]
    Diagnostic,
    /// Only the reviewed question and subsequent user turns.
    SummaryOnly,
}

/// Everything one chat turn may read, captured once.
#[derive(Clone, Debug, Default)]
pub struct ChatToolSnapshot {
    /// True for a reviewed, summary-only conversation. Suppresses the
    /// catalog, tool execution and additional scan context in the worker.
    pub mode: EvidenceMode,
    /// Local, identifier-free text for the approved initial PC health
    /// answer only. It is never sent with that request. If displayed,
    /// it becomes part of the conversation for follow-ups.
    pub reviewed_assessment: Option<String>,
    /// A planning request has only numbered local options. It never
    /// shares the regular chat history, evidence or tool executors.
    pub(crate) planning: Option<Arc<crate::domain::workflow::menu::Menu>>,
    /// Host identity, rendered for the model.
    pub system_overview: Option<String>,
    /// A committed scan with a matching issue projection, when available.
    pub scan: Option<ChatScanSnapshot>,
    /// The current scan projected into history form, used only as the left
    /// side of a comparison. The history worker picks the right side.
    pub current_history_scan: Option<ScanRecord>,
    /// The current issue projection.
    pub issues: Vec<Issue>,
    /// Stored scans, as a fallback when the history worker is unavailable.
    pub history: Vec<ScanSummary>,
    /// The newest sample when monitoring was active at turn capture.
    pub live_stats: Option<SystemStats>,
    /// The remediation catalog, for staging.
    pub remediations: Vec<RemediationSummary>,
    /// Whether the user enabled live network grounding.
    pub network_grounding_enabled: bool,
    /// Whether scans may send connectivity probes off the machine; gates the
    /// `run_diagnostic` tool exactly like every other scan path.
    pub network_tests_enabled: bool,
    /// Whether the user lets the assistant run `AutoSafe` fixes it stages
    /// (the facade's automation layer approves them; nothing runs here).
    pub assistant_may_run_safe_fixes: bool,
}

/// The read-only platform ports the tools reach through.
#[derive(Clone)]
pub struct ChatToolPorts {
    diagnostics: Arc<dyn DiagnosticExecutor>,
    history: Option<Arc<NativeHistoryRuntime>>,
    clock: Arc<dyn super::EnvironmentPort>,
}

impl std::fmt::Debug for ChatToolPorts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChatToolPorts")
            .field("history", &self.history.is_some())
            .finish_non_exhaustive()
    }
}

impl ChatToolPorts {
    /// Bind the tool backend to a diagnostic executor and, when one started, a
    /// history runtime.
    #[must_use]
    pub fn new(
        diagnostics: Arc<dyn DiagnosticExecutor>,
        history: Option<Arc<NativeHistoryRuntime>>,
    ) -> Self {
        Self {
            diagnostics,
            history,
            clock: Arc::new(super::SystemEnvironment),
        }
    }

    pub(crate) fn with_clock(mut self, clock: Arc<dyn super::EnvironmentPort>) -> Self {
        self.clock = clock;
        self
    }
}

/// Binds the facade's evidence snapshot to the chat crate's tool surface.
pub struct AppChatTools {
    ports: ChatToolPorts,
}

impl AppChatTools {
    /// Bind the tool surface to `ports`.
    #[must_use]
    pub const fn new(ports: ChatToolPorts) -> Self {
        Self { ports }
    }

    fn relevant_sources(&self, evidence: &ChatToolSnapshot, question: &str) -> Vec<String> {
        let Some(scan) = &evidence.scan else {
            return Vec::new();
        };
        if let [only] = scan.results.as_slice() {
            return vec![only.task_id.clone()];
        }
        let catalog = self.ports.diagnostics.available_tasks();
        wfdiag_native_ai_report::evidence::relevant_diagnostics(
            question,
            catalog
                .iter()
                .filter(|task| scan.results.iter().any(|row| row.task_id == task.id))
                .map(|task| {
                    (
                        task.id.as_str(),
                        task.name.as_str(),
                        task.description.as_str(),
                    )
                }),
        )
    }
}

impl ChatTurnTools for AppChatTools {
    type Evidence = ChatToolSnapshot;

    fn summary_only(&self, evidence: &Self::Evidence) -> bool {
        evidence.mode == EvidenceMode::SummaryOnly
    }

    fn reviewed_assessment<'a>(&self, evidence: &'a Self::Evidence) -> Option<&'a str> {
        evidence.reviewed_assessment.as_deref()
    }

    fn full_scan_receipt(&self, evidence: &Self::Evidence) -> String {
        let Some(scan) = evidence.scan.as_ref() else {
            return "Full Scan results are no longer available.".into();
        };
        let total = scan.selected_tasks.len();
        let collected = scan
            .results
            .iter()
            .filter(|r| r.collected_for(&r.task_id))
            .count();
        let detected = evidence
            .issues
            .iter()
            .filter(|i| i.status == IssueStatus::Detected)
            .count();
        format!(
            "WFDiag completed the Full Scan. {collected} of {total} selected checks returned usable readings, with {detected} findings. The assistant repeated the scan request without interpreting the results. Review the new evidence in PC health → Scan details."
        )
    }

    fn planning_instructions<'a>(&self, evidence: &'a Self::Evidence) -> Option<&'a str> {
        evidence.planning.as_ref().map(|m| m.system.as_str())
    }

    fn catalog(&self, evidence: &Self::Evidence) -> BoundedToolCatalog {
        let tasks = self.ports.diagnostics.available_tasks();
        tool_catalog(
            tasks
                .iter()
                .filter(|task| fits_tool_call(&task.id))
                .map(|task| (task.id.as_str(), task.description.as_str())),
            evidence
                .remediations
                .iter()
                .map(|remediation| remediation.id.as_str()),
        )
    }

    fn backend(
        &self,
        evidence: &Self::Evidence,
        max_result_chars: usize,
    ) -> Box<dyn BoundedToolBackend> {
        Box::new(AppChatToolBackend::new(
            evidence.clone(),
            self.ports.clone(),
            max_result_chars,
        ))
    }

    fn backend_for_question(
        &self,
        evidence: &Self::Evidence,
        question: &str,
        max_result_chars: usize,
    ) -> Box<dyn BoundedToolBackend> {
        Box::new(AppChatToolBackend {
            preferred: self.relevant_sources(evidence, question),
            snapshot: evidence.clone(),
            ports: self.ports.clone(),
            max_result_chars,
        })
    }

    fn prompt_evidence(&self, evidence: &Self::Evidence) -> String {
        format!(
            "{}\n\n{}",
            snapshot_scan_summary_text(evidence),
            snapshot_detected_issues_text(evidence)
        )
    }

    fn ondevice_evidence(
        &self,
        evidence: &Self::Evidence,
        question: &str,
        max_chars: usize,
    ) -> String {
        ondevice_evidence(
            evidence,
            question,
            max_chars,
            &self.relevant_sources(evidence, question),
        )
    }

    fn network_grounding_enabled(&self, evidence: &Self::Evidence) -> bool {
        evidence.network_grounding_enabled
    }

    fn scan_coverage(&self, evidence: &Self::Evidence) -> ScanCoverage {
        let scan = evidence.scan.as_ref().map(scan_text);
        scan_coverage(scan.as_ref())
    }

    fn scan_session_id(&self, evidence: &Self::Evidence) -> String {
        evidence
            .scan
            .as_ref()
            .map_or_else(String::new, |scan| scan.session_id.clone())
    }
}

/// A tool call waits `TOOL_TIMEOUT_SECS` for its result, so the assistant is
/// offered only the checks that normally answer within seconds. The image
/// and disk tools and the long reports would be reported as timed out while
/// their collectors ran on for minutes. A deadline is a worst case, not a
/// typical time: most checks carry sixty or ninety seconds and finish in one.
fn fits_tool_call(task_id: &str) -> bool {
    wfdiag_native_diagnostics::deadlines::is_interactive(task_id)
}

/// The read-only backend behind one turn's validated tool operations.
pub struct AppChatToolBackend {
    preferred: Vec<String>,
    snapshot: ChatToolSnapshot,
    ports: ChatToolPorts,
    max_result_chars: usize,
}

impl AppChatToolBackend {
    /// Build a backend directly, for tests that exercise the tool surface
    /// without a chat runtime.
    #[must_use]
    pub const fn new(
        snapshot: ChatToolSnapshot,
        ports: ChatToolPorts,
        max_result_chars: usize,
    ) -> Self {
        Self {
            preferred: Vec::new(),
            snapshot,
            ports,
            max_result_chars,
        }
    }
}

impl BoundedToolBackend for AppChatToolBackend {
    #[allow(clippy::elidable_lifetime_names)] // Mirrors the trait's own signature.
    fn execute<'a>(
        &'a self,
        operation: BoundedToolOperation,
        cancel: CancellationToken,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            match operation {
                BoundedToolOperation::RunDiagnostic { task_id, .. } => {
                    if !task_allowed_by_privacy(&task_id, self.snapshot.network_tests_enabled) {
                        return Err(format!(
                            "Diagnostic {task_id} sends network probes and is disabled in Settings"
                        ));
                    }
                    // The call's token ends with the call, whether it was
                    // cancelled, timed out or dropped. A collector that asks
                    // its permit between operations stops there; one already
                    // inside a blocking Windows call still finishes it.
                    let call = cancel.clone();
                    let permitted: ProbePermit = Arc::new(move || !call.is_cancelled());
                    let execution =
                        self.ports
                            .diagnostics
                            .execute_scoped(task_id.clone(), permitted, None);
                    let output = tokio::select! {
                        biased;
                        () = cancel.cancelled() => return Err("Diagnostic cancelled".to_string()),
                        output = execution => output,
                    };
                    if output.collected_for(&task_id) {
                        Ok(bounded_readable_text(&output.output, self.max_result_chars))
                    } else {
                        Err(truncate_output(
                            &format!(
                                "Task {task_id} COLLECTION ERROR: {}",
                                output.error.as_deref().unwrap_or(if output.success {
                                    "Inconclusive reading"
                                } else {
                                    "unknown error"
                                })
                            ),
                            self.max_result_chars,
                        ))
                    }
                }
                BoundedToolOperation::SearchWindowsKnowledge { query } => {
                    if self.snapshot.network_grounding_enabled {
                        search_windows_knowledge(&query, self.max_result_chars, &cancel).await
                    } else {
                        Err("Network grounding is disabled in Settings".to_string())
                    }
                }
                BoundedToolOperation::GetScanSummary => {
                    let scan = self.snapshot.scan.as_ref().map(scan_text);
                    Ok(bounded_scan_summary_text(
                        self.snapshot.system_overview.as_deref(),
                        scan.as_ref(),
                        self.max_result_chars,
                        &self.preferred,
                    ))
                }
                BoundedToolOperation::RequestFullScan { reason } => {
                    let scan = self.snapshot.scan.as_ref().map(scan_text);
                    request_full_scan_envelope(scan_coverage(scan.as_ref()), &reason)
                }
                BoundedToolOperation::GetDetectedIssues => Ok(truncate_output(
                    &snapshot_detected_issues_text(&self.snapshot),
                    self.max_result_chars,
                )),
                BoundedToolOperation::CompareWithPreviousScan => {
                    self.compare_with_previous_scan(&cancel).await
                }
                BoundedToolOperation::GetLiveStats => self.live_stats(),
                BoundedToolOperation::ListRemediations => Ok(truncate_output(
                    &remediation_list_text(&self.snapshot.remediations),
                    self.max_result_chars,
                )),
                BoundedToolOperation::ListScanHistory => self.list_scan_history(&cancel).await,
                BoundedToolOperation::StageRemediation {
                    remediation_id,
                    issue_id,
                } => stage_remediation_envelope(
                    &stageable_remediations(&self.snapshot.remediations),
                    &stageable_detected_issues(&self.snapshot.issues),
                    &remediation_id,
                    issue_id.as_deref(),
                    self.snapshot.assistant_may_run_safe_fixes,
                ),
            }
        })
    }
}

impl AppChatToolBackend {
    fn live_stats(&self) -> Result<String, String> {
        // Samples arrive once a second. Allow for scheduling and the
        // independently updated slow counters, but never present a stalled
        // monitor or a long-delayed tool call as a live observation.
        let sample = self.snapshot.live_stats.as_ref().ok_or_else(|| {
            "Live monitoring is paused or unavailable. There is no current reading.".to_owned()
        })?;
        let now = self.ports.clock.now().secs;
        let age = crate::domain::telemetry::live_age(sample.timestamp, now).ok_or_else(|| {
            "The last monitor sample is stale. Current readings are unavailable.".to_owned()
        })?;
        let Ok(serde_json::Value::Object(mut values)) = serde_json::to_value(sample) else {
            return Err("The latest monitor reading is unavailable.".to_owned());
        };
        // The compatibility wire format predates per-counter availability.
        // A missing baseline must not turn into a reassuring zero here.
        for (unavailable, keys) in [
            (
                sample.cpu_unavailable,
                &["cpu_utilization", "per_cpu_utilization"][..],
            ),
            (
                sample.network_unavailable,
                &["network_upload_kb", "network_download_kb"][..],
            ),
            (
                !sample.gpu_available,
                &[
                    "gpu_utilization",
                    "gpu_memory_used_mb",
                    "gpu_memory_total_mb",
                ][..],
            ),
            (
                !sample.npu_available,
                &[
                    "npu_utilization",
                    "npu_memory_used_mb",
                    "npu_memory_total_mb",
                ][..],
            ),
            (sample.swap_total_gb <= 0., &["swap_utilization"][..]),
            (
                sample.disks.is_empty()
                    || sample
                        .disks
                        .iter()
                        .any(|d| !crate::domain::telemetry::current_capacity(d.observed_at, now)),
                &["storage_used_percent", "disk_utilization", "disks"][..],
            ),
        ] {
            if unavailable {
                for &key in keys {
                    values.remove(key);
                }
            }
        }
        if !sample.per_cpu_available {
            values.remove("per_cpu_utilization");
        }
        let mut document = serde_json::Map::new();
        document.insert("sample_age_seconds".into(), age.into());
        document.extend(values);
        Ok(truncate_output(
            &serde_json::Value::Object(document).to_string(),
            self.max_result_chars,
        ))
    }

    async fn compare_with_previous_scan(
        &self,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let Some(current) = self.snapshot.current_history_scan.clone() else {
            return Ok(
                "Comparison is unavailable because the current scan has not been projected into history format."
                    .to_string(),
            );
        };
        let Some(history) = self.ports.history.as_ref() else {
            return Ok("Scan history storage is unavailable on this system.".to_string());
        };
        let comparison = history
            .request_compare_current_to_latest(Arc::new(current))
            .map_err(|error| error.to_string())?;
        let comparison = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err("History comparison cancelled".to_string()),
            result = comparison => result.map_err(|_| "Scan history worker stopped".to_string())??,
        };
        let Some(comparison) = comparison else {
            return Ok(
                "No different stored scan is available to compare with the current scan."
                    .to_string(),
            );
        };
        let task_ids = |changes: &[TaskChange]| {
            changes
                .iter()
                .map(|change| change.task_id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        Ok(truncate_output(
            &format!(
                "Compared {} (current) with {} (previous): {} change(s).\nNew collection errors: {}\nNewly collected: {}",
                comparison.current_scan.timestamp,
                comparison.previous_scan.timestamp,
                comparison.total_changes,
                if comparison.new_failures.is_empty() {
                    "none".to_string()
                } else {
                    task_ids(&comparison.new_failures)
                },
                if comparison.new_successes.is_empty() {
                    "none".to_string()
                } else {
                    task_ids(&comparison.new_successes)
                },
            ),
            self.max_result_chars,
        ))
    }

    async fn list_scan_history(&self, cancel: &CancellationToken) -> Result<String, String> {
        let scans = if let Some(history) = self.ports.history.as_ref() {
            let reply = history.request_list().map_err(|error| error.to_string())?;
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Err("Scan history request cancelled".to_string()),
                result = reply => result.map_err(|_| "Scan history worker stopped".to_string())??,
            }
        } else {
            self.snapshot.history.clone()
        };
        Ok(truncate_output(
            &scan_history_text(&scans),
            self.max_result_chars,
        ))
    }
}

fn scan_text(scan: &ChatScanSnapshot) -> ScanText<'_> {
    ScanText {
        kind: match scan.scan_kind {
            ScanKind::Quick => ScanTextKind::Quick,
            ScanKind::Full => ScanTextKind::Full,
            ScanKind::Checklist | ScanKind::Targeted | ScanKind::Guided(_) => {
                ScanTextKind::Targeted
            }
        },
        running: scan.running,
        selected_tasks: scan.selected_tasks.len(),
        age_minutes: scan.age_minutes,
        results: scan
            .results
            .iter()
            .map(|result| {
                let success = result.collected_for(&result.task_id);
                TaskResultText {
                    task_id: &result.task_id,
                    success,
                    output: &result.output,
                    error: result
                        .error
                        .as_deref()
                        .or((!success && result.success).then_some("Inconclusive reading")),
                }
            })
            .collect(),
    }
}

/// Use the same prioritization and complete evidence records as scan
/// reports. The question is already in the chat history, so include it only
/// in selection and omit its JSON copy from the system evidence.
fn ondevice_evidence(
    snapshot: &ChatToolSnapshot,
    question: &str,
    limit: usize,
    preferred: &[String],
) -> String {
    use wfdiag_native_ai_report::evidence::{
        EvidencePolicy, EvidenceRequest, build_compact_evidence,
    };
    let scan = snapshot.scan.as_ref();
    let scope = scan.map_or_else(
        || "SCAN_SCOPE kind=none state=empty".into(),
        |scan| {
            let kind = match scan.scan_kind {
                ScanKind::Quick => "quick",
                ScanKind::Full => "full",
                ScanKind::Checklist => "checklist",
                ScanKind::Guided(_) | ScanKind::Targeted => "targeted",
            };
            let state = if scan.running { "running" } else { "complete" };
            format!(
                "SCAN_SCOPE kind={kind} state={state} selected={} completed={}",
                scan.selected_tasks.len(),
                scan.results.len()
            )
        },
    );
    if limit < scope.chars().count() {
        return String::new();
    }
    let mut out = String::new();
    let mut left = limit;
    let mut add = |record: &str| {
        let cost = record.chars().count() + usize::from(!out.is_empty());
        if cost <= left {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(record);
            left -= cost;
        }
    };
    add(&scope);
    let results = scan
        .into_iter()
        .flat_map(|scan| &scan.results)
        .map(|task| (task.task_id.clone(), task.result.clone()))
        .collect();
    let question_cost = serde_json::to_string(question).map_or(0, |json| json.chars().count());
    let budget = limit
        .saturating_sub(scope.chars().count() + 1)
        .saturating_add(question_cost + "EVIDENCE v1\nQUESTION_JSON \n".len());
    let mut policy = EvidencePolicy::compact(budget);
    policy.include_collected_tasks = true;
    policy.max_record_chars = (limit / 5).clamp(72, 360);
    let packet = build_compact_evidence(
        EvidenceRequest {
            question,
            scan_id: None,
            captured_at: None,
            age_minutes: scan.and_then(|s| s.age_minutes),
            results: &results,
            issues: &snapshot.issues,
            comparison: None,
            preferred_source_ids: preferred,
        },
        policy,
    );
    if let Ok(evidence) = packet
        && !evidence.packet.records.is_empty()
    {
        for record in evidence.rendered.lines().skip(2) {
            add(record);
        }
    } else {
        // Even if the metadata alone fills a compact model's allowance, a
        // complete finding ID and title are more useful than a cut-off value.
        for issue in issue_texts(&snapshot.issues)
            .into_iter()
            .filter(|i| matches!(i.status, IssueTextStatus::Detected))
        {
            add(&format!(
                "Detected {} | {} | {}",
                issue.id,
                issue.severity.as_str(),
                issue.title
            ));
        }
        add("Limited evidence. Some checks may be omitted.");
    }
    if let Some(overview) = snapshot.system_overview.as_deref() {
        add(overview);
    }
    out
}

fn snapshot_scan_summary_text(snapshot: &ChatToolSnapshot) -> String {
    let scan = snapshot.scan.as_ref().map(scan_text);
    scan_summary_text(snapshot.system_overview.as_deref(), scan.as_ref())
}

fn snapshot_detected_issues_text(snapshot: &ChatToolSnapshot) -> String {
    detected_issues_text(
        &issue_texts(&snapshot.issues),
        snapshot.assistant_may_run_safe_fixes,
    )
}

fn issue_texts(issues: &[Issue]) -> Vec<IssueText<'_>> {
    let detected: Vec<&Issue> = issues
        .iter()
        .filter(|issue| issue.status == IssueStatus::Detected)
        .collect();
    // Detected issues in "do this first" order (severity, root cause before
    // symptom, fixable first), then everything else in catalog order.
    let ranked: Vec<String> = do_this_first(&project_issues(issues), usize::MAX)
        .into_iter()
        .map(|step| step.issue_id)
        .collect();
    let mut ordered: Vec<&Issue> = issues.iter().collect();
    ordered.sort_by_key(|issue| {
        ranked
            .iter()
            .position(|id| id == &issue.id)
            .unwrap_or(usize::MAX)
    });
    ordered
        .into_iter()
        .map(|issue| IssueText {
            likely_cause: likely_cause(&issue.id, &detected).map(|(cause, _)| cause.id.as_str()),
            id: &issue.id,
            remediation_id: issue
                .remediation
                .as_ref()
                .map(|remediation| remediation.id.as_str()),
            fix: issue.remediation.as_ref().map(|remediation| FixText {
                label: &remediation.label,
                tier: match remediation.tier {
                    RemediationTier::AutoSafe => FixTextTier::AutoSafe,
                    RemediationTier::Repair => FixTextTier::Repair,
                    RemediationTier::OpenTool => FixTextTier::OpenTool,
                },
                admin_required: remediation.admin_required,
            }),
            in_app: in_app_action(&issue.id).map(InAppAction::label),
            severity: match issue.severity {
                IssueSeverity::Critical => IssueTextSeverity::Critical,
                IssueSeverity::Warning => IssueTextSeverity::Warning,
                IssueSeverity::Info => IssueTextSeverity::Info,
                IssueSeverity::Ok => IssueTextSeverity::Ok,
            },
            status: match issue.status {
                IssueStatus::Detected => IssueTextStatus::Detected,
                IssueStatus::Unknown | IssueStatus::Skipped => IssueTextStatus::Unverified,
                IssueStatus::Ok => IssueTextStatus::Ok,
            },
            title: &issue.title,
            description: &issue.description,
            recommendation: &issue.recommendation,
        })
        .collect()
}

fn stageable_remediations(remediations: &[RemediationSummary]) -> Vec<StageableRemediation<'_>> {
    remediations
        .iter()
        .map(|remediation| StageableRemediation {
            id: &remediation.id,
            label: &remediation.label,
            maintenance: remediation.maintenance,
            auto_safe: remediation.tier == RemediationTier::AutoSafe
                && !remediation.requires_restart,
        })
        .collect()
}

fn stageable_detected_issues(issues: &[Issue]) -> Vec<StageableIssue<'_>> {
    issues
        .iter()
        .filter(|issue| issue.status == IssueStatus::Detected)
        .map(|issue| StageableIssue {
            id: &issue.id,
            remediation_id: issue
                .remediation
                .as_ref()
                .map(|remediation| remediation.id.as_str()),
        })
        .collect()
}

fn bounded_readable_text(value: &str, max_chars: usize) -> String {
    const MAX_PRETTY_JSON_BYTES: usize = 32 * 1024;
    if value.len() > MAX_PRETTY_JSON_BYTES {
        return truncate_output(value, max_chars);
    }
    let rendered = serde_json::from_str::<serde_json::Value>(value).map_or_else(
        |_| value.to_string(),
        |parsed| serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| value.to_string()),
    );
    truncate_output(&rendered, max_chars)
}

fn scan_history_text(scans: &[ScanSummary]) -> String {
    if scans.is_empty() {
        return "No stored scans yet.".to_string();
    }
    scans
        .iter()
        .take(10)
        .map(|scan| {
            format!(
                "{} | {} | {} collected / {} collection errors{}",
                scan.id,
                scan.timestamp,
                scan.success_count,
                scan.failure_count,
                if scan.tags.is_empty() {
                    String::new()
                } else {
                    format!(" | tags: {}", scan.tags.join(", "))
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn remediation_list_text(remediations: &[RemediationSummary]) -> String {
    if remediations.is_empty() {
        return "No vetted remediations are available.".to_string();
    }
    remediations
        .iter()
        .map(|remediation| {
            format!(
                "{} | {} | {:?}{} | {}",
                remediation.id,
                remediation.label,
                remediation.tier,
                if remediation.admin_required {
                    " | admin"
                } else {
                    ""
                },
                remediation.description,
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod windows_evidence_tests {
    use super::*;
    use wfdiag_native_issues::TaskResult;

    #[test]
    fn long_scans_preserve_whole_critical_findings_before_collected_data() {
        let mut issues: Vec<_> = (0..30)
            .map(|i| Issue {
                id: format!("finding-{i}"),
                title: format!("Finding {i}"),
                severity: IssueSeverity::Info,
                category: "Storage".into(),
                description: "Check storage.".into(),
                recommendation: "Read the details.".into(),
                detected: true,
                status: IssueStatus::Detected,
                source_tasks: None,
                remediation: None,
            })
            .collect();
        let highest = issues.last_mut().unwrap();
        highest.title = "Disk space critical 🪟".into();
        highest.severity = IssueSeverity::Critical;
        let snapshot = ChatToolSnapshot {
            issues,
            scan: Some(ChatScanSnapshot {
                scan_kind: ScanKind::Quick,
                session_id: "test".into(),
                age_minutes: Some(47),
                running: false,
                selected_tasks: vec!["storage".into()],
                results: vec![DiagnosticTaskResult::new(
                    "test",
                    "storage",
                    Arc::new(TaskResult {
                        output: "low priority ".repeat(20_000),
                        success: true,
                        error: None,
                        duration_ms: 1,
                    }),
                )],
            }),
            ..Default::default()
        };
        for budget in [405, 4_680] {
            let packet = ondevice_evidence(&snapshot, "Which disk is full?", budget, &[]);
            assert!(packet.starts_with("SCAN_SCOPE kind=quick"));
            assert!(packet.contains("Disk space critical 🪟"), "{packet}");
            assert!(packet.contains("finding-29"));
            assert!(packet.chars().count() <= budget);
            assert!(!packet.contains("QUESTION_JSON"));
        }
        assert_eq!(ondevice_evidence(&snapshot, "question", 0, &[]), "");
    }
}

#[cfg(test)]
mod diagnostic_tool_tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;
    use wfdiag_native_ai_chat::{TOOL_TIMEOUT_SECS, ToolCall};
    use wfdiag_native_diagnostics::deadlines::task_deadline;
    use wfdiag_native_diagnostics::{DiagnosticFuture, DiagnosticOutput, DiagnosticTask};

    /// A collector that keeps the permit it was started with and never
    /// returns, like one waiting on the network.
    #[derive(Default)]
    struct HeldCheck(Mutex<Option<ProbePermit>>);

    impl DiagnosticExecutor for HeldCheck {
        fn available_tasks(&self) -> Vec<DiagnosticTask> {
            [
                "os_info",
                "event_logs",
                "dism_scan_health",
                "disk_usage",
                "minidump",
                "network_path",
            ]
            .into_iter()
            .map(|id| DiagnosticTask {
                id: id.into(),
                name: id.into(),
                description: format!("Check {id}"),
                category: "Test".into(),
                admin_required: false,
            })
            .collect()
        }

        fn execute(&self, _task_id: String) -> DiagnosticFuture<'_> {
            Box::pin(async {
                DiagnosticOutput {
                    success: true,
                    output: "ran without a permit".into(),
                    error: None,
                    duration_ms: 0,
                }
            })
        }

        fn execute_scoped(
            &self,
            _task_id: String,
            permitted: ProbePermit,
            _progress: Option<tokio::sync::watch::Sender<u16>>,
        ) -> DiagnosticFuture<'_> {
            *self.0.lock().unwrap() = Some(permitted);
            Box::pin(std::future::pending())
        }
    }

    #[test]
    fn the_assistant_is_offered_only_checks_that_fit_one_tool_call() {
        let tools = AppChatTools::new(ChatToolPorts::new(Arc::new(HeldCheck::default()), None));
        let catalog = tools.catalog(&ChatToolSnapshot::default());
        let specs = catalog.specs();
        assert_eq!(specs.len(), 10);
        assert_eq!(specs[0].name, "run_diagnostic");
        // Checks that normally answer in seconds are offered, whatever their
        // worst-case deadline. The long-running tools are not.
        assert_eq!(
            specs[0].parameters["properties"]["task_id"]["enum"],
            serde_json::json!([
                "os_info",
                "event_logs",
                "disk_usage",
                "minidump",
                "network_path"
            ])
        );
        assert!(task_deadline("event_logs") > Duration::from_secs(TOOL_TIMEOUT_SECS));
        {
            let id = "dism_scan_health";
            let refused = catalog
                .parse(&ToolCall {
                    id: "1".into(),
                    name: "run_diagnostic".into(),
                    arguments: serde_json::json!({"task_id": id, "reason": "check"}),
                })
                .unwrap_err();
            assert!(refused.contains("Unknown diagnostic task"), "{refused}");
        }
    }

    #[test]
    fn an_ended_tool_call_revokes_the_check_it_started() {
        let checks = Arc::new(HeldCheck::default());
        let backend = AppChatToolBackend::new(
            ChatToolSnapshot {
                network_tests_enabled: true,
                ..Default::default()
            },
            ChatToolPorts::new(checks.clone(), None),
            800,
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let call = CancellationToken::new();
            let run = backend.execute(
                BoundedToolOperation::RunDiagnostic {
                    task_id: "network_path".into(),
                    reason: "is the router reachable".into(),
                },
                call.clone(),
            );
            tokio::pin!(run);
            let held = tokio::time::timeout(Duration::from_millis(20), &mut run).await;
            assert!(held.is_err(), "the check must still be running: {held:?}");
            let permit = checks
                .0
                .lock()
                .unwrap()
                .clone()
                .expect("the check runs through the scoped entry point");
            assert!(permit(), "a live call may keep probing");
            // The turn loop cancels this token when the call times out, is
            // cancelled or is dropped.
            call.cancel();
            assert_eq!(run.await.unwrap_err(), "Diagnostic cancelled");
            assert!(!permit(), "the ended call revoked its check");
        });
    }
}
