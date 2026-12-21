//! Deterministic, budget-aware evidence packets for AI providers.
//!
//! This module is deliberately presentation-free. It converts a scan into a
//! compact set of provenance-bearing records and fits only complete records
//! into the caller's character budget. The user's current question and the
//! coverage/omission summary are never silently truncated.

use crate::diagnostics::TaskResult;
use crate::issue_catalog::{Issue, IssueSeverity, IssueStatus, catalog};
use crate::results_storage::{ComparisonResult, TaskChange};
use serde::Serialize;
use serde_json::Value;
use std::borrow::Borrow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::fmt::Write as _;
use wfdiag_native_issues::correlation::likely_cause;
use wfdiag_native_issues::{CollectionStatus, RemediationTier};

pub const EVIDENCE_SCHEMA_VERSION: &str = "wfdiag-evidence-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Issue,
    Diagnostic,
    Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceStatus {
    Detected,
    Unknown,
    Failed,
    Collected,
    Changed,
    Recovered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EvidenceRecord {
    /// Packet-local reference used when an answer cites evidence (E1, E2...).
    pub id: String,
    pub source_id: String,
    pub kind: EvidenceKind,
    pub status: EvidenceStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    pub title: String,
    pub value: String,
    pub source_tasks: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CoverageSummary {
    pub collected_tasks: usize,
    pub failed_tasks: usize,
    pub inconclusive_tasks: usize,
    pub detected_checks: usize,
    pub clear_checks: usize,
    pub unknown_checks: usize,
    pub total_checks: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OmissionSummary {
    pub records: usize,
    pub detected: usize,
    pub unknown: usize,
    pub failed: usize,
    pub changes: usize,
    pub diagnostics: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EvidencePacket {
    pub schema_version: &'static str,
    /// The exact current user question. It is never shortened to make room.
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_minutes: Option<u64>,
    pub coverage: CoverageSummary,
    pub records: Vec<EvidenceRecord>,
    pub omissions: OmissionSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactEvidence {
    pub packet: EvidencePacket,
    /// Stable line-oriented form intended for a model prompt.
    pub rendered: String,
}

pub struct EvidenceRequest<'a, R = TaskResult> {
    pub question: &'a str,
    pub scan_id: Option<&'a str>,
    pub captured_at: Option<&'a str>,
    pub age_minutes: Option<u64>,
    pub results: &'a HashMap<String, R>,
    pub issues: &'a [Issue],
    pub comparison: Option<&'a ComparisonResult>,
    /// Task/issue ids explicitly attached by the UI or selected by a tool.
    pub preferred_source_ids: &'a [String],
}

#[derive(Debug, Clone, Copy)]
pub struct EvidencePolicy {
    pub max_chars: usize,
    pub max_record_chars: usize,
    pub max_records: usize,
    /// When false, successful diagnostics are considered only if explicitly
    /// requested, relevant to the question, or part of the small core set.
    pub include_collected_tasks: bool,
}

impl EvidencePolicy {
    #[must_use]
    pub fn compact(max_chars: usize) -> Self {
        Self {
            max_chars,
            // Tiny providers need room for at least one complete record after
            // the mandatory question/coverage metadata. Larger providers cap
            // each value to prevent one verbose diagnostic from dominating.
            max_record_chars: (max_chars / 5).clamp(72, 360),
            max_records: 20,
            include_collected_tasks: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceBuildError {
    EmptyQuestion,
    BudgetTooSmall {
        required_chars: usize,
        available_chars: usize,
    },
}

impl fmt::Display for EvidenceBuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyQuestion => write!(f, "the current user question is empty"),
            Self::BudgetTooSmall {
                required_chars,
                available_chars,
            } => write!(
                f,
                "evidence budget is too small: at least {required_chars} characters are required, but only {available_chars} are available"
            ),
        }
    }
}

impl Error for EvidenceBuildError {}

#[derive(Debug, Clone)]
struct Candidate {
    source_id: String,
    kind: EvidenceKind,
    status: EvidenceStatus,
    severity: Option<String>,
    title: String,
    value: String,
    source_tasks: Vec<String>,
    priority: u8,
    relevance: usize,
    selectable: bool,
}

/// Build a deterministic evidence packet whose rendered form is guaranteed to
/// fit `policy.max_chars`. If even the exact question plus mandatory coverage
/// metadata cannot fit, this returns an error instead of losing the question.
// `EvidenceRequest` is a bundle of borrows built inline at every call site;
// taking it by value is the shipped signature both shells construct against.
#[allow(clippy::needless_pass_by_value)]
pub fn build_compact_evidence<R>(
    request: EvidenceRequest<'_, R>,
    policy: EvidencePolicy,
) -> Result<CompactEvidence, EvidenceBuildError>
where
    R: Borrow<TaskResult>,
{
    if request.question.trim().is_empty() {
        return Err(EvidenceBuildError::EmptyQuestion);
    }

    let preferred: HashSet<&str> = request
        .preferred_source_ids
        .iter()
        .map(String::as_str)
        .collect();
    let question_terms = query_terms(request.question);
    let coverage = coverage_summary(request.results, request.issues);
    let mut candidates = build_candidates(&request, &preferred, &question_terms, policy);
    candidates.sort_by(|left, right| {
        (
            left.priority,
            Reverse(left.relevance),
            kind_rank(left.kind),
            left.source_id.as_str(),
            left.title.as_str(),
        )
            .cmp(&(
                right.priority,
                Reverse(right.relevance),
                kind_rank(right.kind),
                right.source_id.as_str(),
                right.title.as_str(),
            ))
    });

    let metadata = PacketMetadata {
        question: request.question,
        scan_id: request.scan_id,
        captured_at: request.captured_at,
        age_minutes: request.age_minutes,
        coverage: &coverage,
    };
    let selected = Vec::new();
    let minimal_omissions = omission_summary(&candidates, &selected);
    let minimal = render_packet(&metadata, &[], &minimal_omissions);
    let required_chars = char_count(&minimal);
    if required_chars > policy.max_chars {
        return Err(EvidenceBuildError::BudgetTooSmall {
            required_chars,
            available_chars: policy.max_chars,
        });
    }

    let mut selected_indices = Vec::new();
    for index in 0..candidates.len() {
        if selected_indices.len() >= policy.max_records {
            break;
        }
        let candidate = &mut candidates[index];
        if !candidate.selectable {
            continue;
        }
        // Only materialize an inventory when its turn in the ranking
        // arrives. A full packet never parses the lower-ranked bodies.
        if candidate.status == EvidenceStatus::Collected
            && let Some(result) = request.results.get(&candidate.source_id)
        {
            candidate.value = compact_diagnostic_output(
                &result.borrow().output,
                &question_terms,
                policy.max_record_chars,
            );
        }
        let mut trial = selected_indices.clone();
        trial.push(index);
        let records = materialize_records(&candidates, &trial);
        let omissions = omission_summary(&candidates, &trial);
        let rendered = render_packet(&metadata, &records, &omissions);
        if char_count(&rendered) <= policy.max_chars {
            selected_indices = trial;
        }
    }

    let records = materialize_records(&candidates, &selected_indices);
    let omissions = omission_summary(&candidates, &selected_indices);
    let rendered = render_packet(&metadata, &records, &omissions);
    debug_assert!(char_count(&rendered) <= policy.max_chars);

    Ok(CompactEvidence {
        packet: EvidencePacket {
            schema_version: EVIDENCE_SCHEMA_VERSION,
            question: request.question.to_string(),
            scan_id: request.scan_id.map(str::to_string),
            captured_at: request.captured_at.map(str::to_string),
            age_minutes: request.age_minutes,
            coverage,
            records,
            omissions,
        },
        rendered,
    })
}

fn coverage_summary<R>(results: &HashMap<String, R>, issues: &[Issue]) -> CoverageSummary
where
    R: Borrow<TaskResult>,
{
    let mut coverage = CoverageSummary {
        total_checks: issues.len(),
        ..CoverageSummary::default()
    };
    for (id, result) in results {
        match result.borrow().status_for(id) {
            CollectionStatus::Succeeded => coverage.collected_tasks += 1,
            CollectionStatus::Inconclusive => coverage.inconclusive_tasks += 1,
            CollectionStatus::Failed | CollectionStatus::TimedOut => coverage.failed_tasks += 1,
        }
    }
    for issue in issues {
        match issue.status {
            IssueStatus::Detected => coverage.detected_checks += 1,
            IssueStatus::Ok => coverage.clear_checks += 1,
            IssueStatus::Unknown | IssueStatus::Skipped => coverage.unknown_checks += 1,
        }
    }
    coverage
}

// Candidate construction is one deterministic ordering pass; splitting it
// would spread the packet's selection rules across several functions.
#[allow(clippy::too_many_lines)]
fn build_candidates<R>(
    request: &EvidenceRequest<'_, R>,
    preferred: &HashSet<&str>,
    question_terms: &BTreeSet<String>,
    policy: EvidencePolicy,
) -> Vec<Candidate>
where
    R: Borrow<TaskResult>,
{
    let issue_defaults: HashMap<&str, IssueSeverity> = catalog()
        .iter()
        .map(|spec| (spec.id, spec.default_severity))
        .collect();
    let mut candidates = Vec::new();
    let detected: Vec<&Issue> = request
        .issues
        .iter()
        .filter(|issue| issue.status == IssueStatus::Detected)
        .collect();

    for issue in request.issues {
        if issue.status == IssueStatus::Ok {
            continue;
        }
        // The report names the fix and the likely root cause, so the model
        // can recommend the action the app can actually take.
        let fix = issue
            .remediation
            .as_ref()
            .map_or_else(String::new, |remediation| {
                let how = match remediation.tier {
                    RemediationTier::AutoSafe => "one-click safe fix",
                    RemediationTier::Repair => "built-in repair, user confirms",
                    RemediationTier::OpenTool => "opens a Windows tool",
                };
                format!(" Fix: {} ({how}).", remediation.label)
            });
        let cause = likely_cause(&issue.id, &detected).map_or_else(String::new, |(cause, _)| {
            format!(" Likely cause: {}.", cause.title)
        });
        let mut source_tasks = issue.source_tasks.clone().unwrap_or_default();
        source_tasks.sort();
        source_tasks.dedup();
        let explicitly_preferred = preferred.contains(issue.id.as_str())
            || source_tasks
                .iter()
                .any(|source| preferred.contains(source.as_str()));
        let severity = if matches!(issue.status, IssueStatus::Unknown | IssueStatus::Skipped) {
            issue_defaults
                .get(issue.id.as_str())
                .copied()
                .unwrap_or(IssueSeverity::Info)
        } else {
            issue.severity
        };
        let relevance = relevance_score(
            question_terms,
            &format!(
                "{} {} {} {} {}",
                issue.id, issue.category, issue.title, issue.description, issue.recommendation
            ),
        );
        let status = if issue.status == IssueStatus::Detected {
            EvidenceStatus::Detected
        } else {
            EvidenceStatus::Unknown
        };
        let priority = if explicitly_preferred && status == EvidenceStatus::Detected {
            0
        } else {
            // Kept as an explicit priority table: arms that share a number
            // today are separate rules and are tuned independently.
            #[allow(clippy::match_same_arms)]
            match (status, severity) {
                (EvidenceStatus::Detected, IssueSeverity::Critical) => 1,
                (EvidenceStatus::Detected, IssueSeverity::Warning) => 2,
                (EvidenceStatus::Detected, _) => 3,
                // Coverage and omissions already count the unknowns. Keep
                // detected issues, relevant diagnostics and core readings
                // ahead of individual checks that could not be run.
                (EvidenceStatus::Unknown, IssueSeverity::Critical) => 8,
                (EvidenceStatus::Unknown, IssueSeverity::Warning) => 9,
                (EvidenceStatus::Unknown, _) => 10,
                _ => 5,
            }
        };
        let value = compact_plain_text(
            &format!(
                "{} Recommendation: {}{fix}{cause}",
                issue.description, issue.recommendation
            ),
            policy.max_record_chars,
        );
        candidates.push(Candidate {
            source_id: issue.id.clone(),
            kind: EvidenceKind::Issue,
            status,
            severity: Some(severity_name(severity).to_string()),
            title: compact_plain_text(&issue.title, 120),
            value,
            source_tasks,
            priority,
            relevance,
            selectable: true,
        });
    }

    let core_tasks = ["os_info", "logical_disk", "physical_memory", "processor"];
    let mut sorted_results: Vec<_> = request.results.iter().collect();
    sorted_results.sort_by_key(|(task_id, _)| task_id.as_str());
    for (task_id, result) in sorted_results {
        let result = result.borrow();
        let explicitly_preferred = preferred.contains(task_id.as_str());
        let output_excerpt = relevance_excerpt(&result.output, 4_096);
        let relevance = relevance_score(
            question_terms,
            &format!(
                "{} {} {}",
                task_id,
                output_excerpt,
                result.error.as_deref().unwrap_or("")
            ),
        );
        let is_core = core_tasks.contains(&task_id.as_str());
        let status = match result.status_for(task_id) {
            CollectionStatus::Succeeded => EvidenceStatus::Collected,
            CollectionStatus::Inconclusive => EvidenceStatus::Unknown,
            CollectionStatus::Failed | CollectionStatus::TimedOut => EvidenceStatus::Failed,
        };
        let collected = status == EvidenceStatus::Collected;
        let priority = if explicitly_preferred && collected {
            0
        } else if explicitly_preferred || status == EvidenceStatus::Failed {
            // Never ahead of a problem that was found, even when the question
            // names the check: a small budget would drop the problem and keep
            // the check that could not run.
            4
        } else if status == EvidenceStatus::Unknown {
            8
        } else if relevance > 0 {
            5
        } else if is_core {
            6
        } else if result.output.len() <= 4096 || request.results.len() == 1 {
            7
        } else {
            11
        };
        let selectable = !collected
            || policy.include_collected_tasks
            || explicitly_preferred
            || relevance > 0
            || is_core;
        let value = if collected {
            String::new()
        } else if status == EvidenceStatus::Unknown {
            compact_plain_text(
                "Inconclusive result. This check did not return a usable reading.",
                policy.max_record_chars,
            )
        } else {
            compact_plain_text(
                result
                    .error
                    .as_deref()
                    .filter(|error| !error.trim().is_empty())
                    .unwrap_or(&result.output),
                policy.max_record_chars,
            )
        };
        candidates.push(Candidate {
            source_id: task_id.clone(),
            kind: EvidenceKind::Diagnostic,
            status,
            severity: None,
            title: task_id.replace('_', " "),
            value,
            source_tasks: vec![task_id.clone()],
            priority,
            relevance,
            selectable,
        });
    }

    if let Some(comparison) = request.comparison {
        let groups = [
            (&comparison.new_failures, EvidenceStatus::Failed),
            (&comparison.new_successes, EvidenceStatus::Recovered),
            (&comparison.status_unchanged, EvidenceStatus::Changed),
        ];
        for (changes, status) in groups {
            for change in changes {
                if status == EvidenceStatus::Changed && !change.output_changed {
                    continue;
                }
                let current = request
                    .results
                    .get(&change.task_id)
                    .map(|r| r.borrow().status_for(&change.task_id));
                let status = if current == Some(CollectionStatus::Inconclusive) {
                    EvidenceStatus::Unknown
                } else {
                    status
                };
                candidates.push(change_candidate(
                    change,
                    status,
                    preferred,
                    question_terms,
                    policy.max_record_chars,
                ));
            }
        }
    }

    candidates
}

fn change_candidate(
    change: &TaskChange,
    status: EvidenceStatus,
    preferred: &HashSet<&str>,
    question_terms: &BTreeSet<String>,
    max_chars: usize,
) -> Candidate {
    let relevance = relevance_score(
        question_terms,
        &format!(
            "{} {} {} {}",
            change.task_id,
            change.task_name,
            change.category,
            relevance_excerpt(&change.current_output, 4_096),
        ),
    );
    let explicitly_preferred = preferred.contains(change.task_id.as_str());
    let unread = matches!(status, EvidenceStatus::Failed | EvidenceStatus::Unknown);
    let priority = if explicitly_preferred && !unread {
        0
    } else if explicitly_preferred || status == EvidenceStatus::Failed {
        4
    } else {
        5
    };
    let value = if status == EvidenceStatus::Unknown {
        compact_plain_text(
            "This check is unverified. The current reading was inconclusive.",
            max_chars,
        )
    } else if !change.current_success && !change.previous_success {
        compact_plain_text(
            "Collection failed in both scans. The error or partial output changed.",
            max_chars,
        )
    } else {
        let side_budget = (max_chars / 3).max(24);
        let previous =
            compact_diagnostic_output(&change.previous_output, question_terms, side_budget);
        let current =
            compact_diagnostic_output(&change.current_output, question_terms, side_budget);
        compact_plain_text(
            &format!(
                "success:{}→{} before:[{}] after:[{}]",
                change.previous_success, change.current_success, previous, current
            ),
            max_chars,
        )
    };
    Candidate {
        source_id: format!("change:{}", change.task_id),
        kind: EvidenceKind::Change,
        status,
        severity: None,
        title: compact_plain_text(&change.task_name, 120),
        value,
        source_tasks: vec![change.task_id.clone()],
        priority,
        relevance,
        selectable: true,
    }
}

fn materialize_records(candidates: &[Candidate], selected: &[usize]) -> Vec<EvidenceRecord> {
    selected
        .iter()
        .enumerate()
        .map(|(record_index, candidate_index)| {
            let candidate = &candidates[*candidate_index];
            EvidenceRecord {
                id: format!("E{}", record_index + 1),
                source_id: candidate.source_id.clone(),
                kind: candidate.kind,
                status: candidate.status,
                severity: candidate.severity.clone(),
                title: candidate.title.clone(),
                value: candidate.value.clone(),
                source_tasks: candidate.source_tasks.clone(),
            }
        })
        .collect()
}

fn omission_summary(candidates: &[Candidate], selected: &[usize]) -> OmissionSummary {
    let selected: HashSet<usize> = selected.iter().copied().collect();
    let mut omissions = OmissionSummary::default();
    for (index, candidate) in candidates.iter().enumerate() {
        if selected.contains(&index) {
            continue;
        }
        omissions.records += 1;
        match candidate.status {
            EvidenceStatus::Detected => omissions.detected += 1,
            EvidenceStatus::Unknown => omissions.unknown += 1,
            EvidenceStatus::Failed => omissions.failed += 1,
            EvidenceStatus::Changed | EvidenceStatus::Recovered => omissions.changes += 1,
            EvidenceStatus::Collected => {}
        }
        if candidate.kind == EvidenceKind::Diagnostic {
            omissions.diagnostics += 1;
        }
    }
    omissions
}

struct PacketMetadata<'a> {
    question: &'a str,
    scan_id: Option<&'a str>,
    captured_at: Option<&'a str>,
    age_minutes: Option<u64>,
    coverage: &'a CoverageSummary,
}

fn render_packet(
    metadata: &PacketMetadata<'_>,
    records: &[EvidenceRecord],
    omissions: &OmissionSummary,
) -> String {
    // JSON string encoding preserves the exact question while preventing its
    // newlines or delimiter characters from becoming fake evidence records.
    let question_json = serde_json::to_string(metadata.question)
        .unwrap_or_else(|_| "\"<question encoding error>\"".to_string());
    let incomplete = match metadata.coverage.inconclusive_tasks {
        0 => String::new(),
        count => format!(",{count} inconclusive"),
    };
    let mut lines = vec![
        "EVIDENCE v1".to_string(),
        format!("QUESTION_JSON {}", question_json),
        format!(
            "COVERAGE tasks:{} collected,{} failed{incomplete}; checks:{} detected,{} clear,{} unknown,{} total",
            metadata.coverage.collected_tasks,
            metadata.coverage.failed_tasks,
            metadata.coverage.detected_checks,
            metadata.coverage.clear_checks,
            metadata.coverage.unknown_checks,
            metadata.coverage.total_checks,
        ),
    ];
    let mut scan = Vec::new();
    if let Some(scan_id) = metadata.scan_id {
        scan.push(format!("scan={}", clean_field(scan_id)));
    }
    if let Some(captured_at) = metadata.captured_at {
        scan.push(format!("captured={}", clean_field(captured_at)));
    }
    if let Some(age_minutes) = metadata.age_minutes {
        scan.push(format!("age_min={age_minutes}"));
    }
    if !scan.is_empty() {
        lines.insert(2, format!("META {}", scan.join(" ")));
    }
    for record in records {
        lines.push(render_record(record));
    }
    let mut omitted = vec![format!("records={}", omissions.records)];
    for (name, count) in [
        ("detected", omissions.detected),
        ("unknown", omissions.unknown),
        ("failed", omissions.failed),
        ("changes", omissions.changes),
        ("diagnostics", omissions.diagnostics),
    ] {
        if count > 0 {
            omitted.push(format!("{name}={count}"));
        }
    }
    lines.push(format!("OMITTED {}", omitted.join(" ")));
    lines.join("\n")
}

fn render_record(record: &EvidenceRecord) -> String {
    let sources = if record.source_tasks.is_empty() {
        "none".to_string()
    } else {
        record.source_tasks.join(",")
    };
    let classification = record.severity.as_deref().map_or_else(
        || format!("{}/{}", kind_name(record.kind), status_name(record.status)),
        |severity| {
            format!(
                "{}/{}/{}",
                kind_name(record.kind),
                status_name(record.status),
                clean_field(severity)
            )
        },
    );
    format!(
        "{} {} id={} src={} title={} | {}",
        record.id,
        classification,
        clean_field(&record.source_id),
        clean_field(&sources),
        clean_field(&record.title),
        clean_field(&record.value)
    )
}

fn compact_diagnostic_output(
    output: &str,
    question_terms: &BTreeSet<String>,
    max_chars: usize,
) -> String {
    // Some diagnostics (event logs, installed programs) can be many MB. Do
    // not materialize a second full JSON tree just to produce a few hundred
    // prompt characters; those records still get a bounded raw excerpt.
    let parsed = (output.len() <= 512 * 1_024)
        .then(|| serde_json::from_str::<Value>(output.trim()).ok())
        .flatten();
    let Some(value) = parsed else {
        return compact_plain_text(output, max_chars);
    };
    let mut fields = Vec::new();
    collect_scalar_fields(&value, "$", 0, &mut fields);
    if fields.is_empty() {
        return compact_plain_text(output, max_chars);
    }
    // Decorate-sort-undecorate: the comparator used to format + lowercase
    // both sides and build a fresh BTreeSet per comparison (~9k allocations
    // per 512-field sort). Keys are computed once per field; the fitting
    // loop pushes/pops through the real renderer instead of cloning the
    // whole included vector per candidate (2026-09-03 audit).
    let mut decorated: Vec<Decorated<'_>> = fields
        .iter()
        .map(|(path, value)| {
            let text = format!("{path} {value}");
            (
                (
                    Reverse(anomaly_score(&text)),
                    Reverse(relevance_score(question_terms, &text)),
                    Reverse(important_field_score(path)),
                    path.as_str(),
                    value.as_str(),
                ),
                format!("{path}={value}"),
            )
        })
        .collect();
    decorated.sort_by(|left, right| left.0.cmp(&right.0));

    let total = decorated.len();
    let mut included: Vec<String> = Vec::new();
    let mut included_chars = 0_usize;
    for (_, fragment) in &decorated {
        let frag_chars = char_count(fragment);
        let sep_chars = if included.is_empty() { 0 } else { 2 }; // "; "
        let next_len = included.len() + 1;
        let omitted = total.saturating_sub(next_len);
        // Matches `render_field_fragments`: "; ... (+{omitted} more fields)"
        let omitted_chars = if omitted == 0 {
            0
        } else {
            "; ... (+ more fields)".len() + omitted.checked_ilog10().unwrap_or(0) as usize + 1
        };
        if included_chars + sep_chars + frag_chars + omitted_chars <= max_chars {
            included.push(fragment.clone());
            included_chars += sep_chars + frag_chars;
        }
    }
    if included.is_empty() {
        compact_plain_text("structured diagnostic data collected", max_chars)
    } else {
        render_field_fragments(&included, total.saturating_sub(included.len()))
    }
}

/// Sort key for compact field selection: anomaly, question relevance,
/// well-known-field importance, then path/value order.
type Decorated<'a> = (
    (
        std::cmp::Reverse<usize>,
        std::cmp::Reverse<usize>,
        std::cmp::Reverse<usize>,
        &'a str,
        &'a str,
    ),
    String,
);

fn render_field_fragments(included: &[String], omitted: usize) -> String {
    let mut rendered = included.join("; ");
    if omitted > 0 {
        if !rendered.is_empty() {
            rendered.push_str("; ");
        }
        let _ = write!(rendered, "(+{omitted} fields)");
    }
    rendered
}

fn collect_scalar_fields(value: &Value, path: &str, depth: usize, out: &mut Vec<(String, String)>) {
    if depth > 5 || out.len() >= 512 {
        return;
    }
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().take(24).enumerate() {
                collect_scalar_fields(item, &format!("{path}[{index}]"), depth + 1, out);
                if out.len() >= 512 {
                    break;
                }
            }
        }
        Value::Object(map) => {
            // serde_json's default map may preserve insertion order depending
            // on features, so force lexical ordering here.
            let ordered: BTreeMap<_, _> = map.iter().collect();
            for (key, child) in ordered {
                let child_path = if path == "$" {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_scalar_fields(child, &child_path, depth + 1, out);
                if out.len() >= 512 {
                    break;
                }
            }
        }
        Value::Null => out.push((path.to_string(), "null".to_string())),
        Value::Bool(value) => out.push((path.to_string(), value.to_string())),
        Value::Number(value) => out.push((path.to_string(), value.to_string())),
        Value::String(value) => out.push((path.to_string(), compact_plain_text(value, 160))),
    }
}

fn compact_plain_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut collapsed = String::with_capacity(max_chars.min(text.len()));
    let mut chars = 0usize;
    let mut pending_space = false;
    let mut truncated = false;
    for character in text.chars() {
        if character.is_whitespace() {
            pending_space = !collapsed.is_empty();
            continue;
        }
        if pending_space {
            collapsed.push(' ');
            chars += 1;
            pending_space = false;
        }
        collapsed.push(character);
        chars += 1;
        if chars > max_chars {
            truncated = true;
            break;
        }
    }
    if truncated {
        strict_truncate(&collapsed, max_chars, "…")
    } else {
        collapsed
    }
}

fn relevance_excerpt(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn strict_truncate(text: &str, max_chars: usize, marker: &str) -> String {
    if char_count(text) <= max_chars {
        return text.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let marker_chars = char_count(marker);
    if marker_chars >= max_chars {
        return marker.chars().take(max_chars).collect();
    }
    let keep = max_chars - marker_chars;
    let mut shortened: String = text.chars().take(keep).collect();
    shortened.push_str(marker);
    shortened
}

fn clean_field(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "/")
}

/// Match human descriptions as well as wire IDs. The caller only supplies
/// metadata for tasks that actually ran.
#[must_use]
pub fn relevant_diagnostics<'a>(
    question: &str,
    catalog: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> Vec<String> {
    let terms = query_terms(question);
    catalog
        .into_iter()
        .filter(|(id, name, description)| {
            relevance_score(&terms, &format!("{id} {name} {description}")) > 0
        })
        .map(|(id, _, _)| id.to_owned())
        .collect()
}

fn query_terms(text: &str) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    let mut add = |word: &str| {
        if word.len() < 3 {
            return;
        }
        let token = word.to_ascii_lowercase();
        if is_stop_word(&token) {
            return;
        }
        if let Some(synonyms) = synonyms_for(&token) {
            terms.extend(synonyms.iter().map(std::string::ToString::to_string));
        }
        terms.insert(token);
    };
    for token in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        add(token);
        // Preserve the complete WMI field and also match its individual
        // words, for example EstimatedChargeRemaining and BatteryStatus.
        let mut start = 0;
        for (index, pair) in token.as_bytes().windows(2).enumerate() {
            if pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase() {
                add(&token[start..=index]);
                start = index + 1;
            }
        }
        if start != 0 {
            add(&token[start..]);
        }
    }
    terms
}

fn relevance_score(question_terms: &BTreeSet<String>, text: &str) -> usize {
    if question_terms.is_empty() {
        return 0;
    }
    let text_terms = query_terms(text);
    question_terms.intersection(&text_terms).count()
}

fn synonyms_for(term: &str) -> Option<&'static [&'static str]> {
    match term {
        "disk" | "drive" | "storage" | "space" => Some(&["disk", "drive", "storage", "space"]),
        "battery" | "charge" => Some(&["battery", "charge"]),
        "motherboard" | "baseboard" => Some(&["motherboard", "baseboard"]),
        "gpu" | "graphics" | "video" | "dxdiag" => Some(&["gpu", "graphics", "video", "dxdiag"]),
        "memory" | "ram" => Some(&["memory", "ram"]),
        "cpu" | "processor" => Some(&["cpu", "processor"]),
        "network" | "wifi" | "internet" | "dns" => Some(&["network", "wifi", "internet", "dns"]),
        "crash" | "bsod" | "shutdown" => Some(&["crash", "bsod", "shutdown"]),
        "update" | "patch" | "hotfix" => Some(&["update", "patch", "hotfix"]),
        "driver" | "device" => Some(&["driver", "device"]),
        _ => None,
    }
}

fn is_stop_word(term: &str) -> bool {
    matches!(
        term,
        "the"
            | "and"
            | "for"
            | "that"
            | "this"
            | "with"
            | "from"
            | "what"
            | "why"
            | "how"
            | "are"
            | "was"
            | "were"
            | "has"
            | "have"
            | "about"
            | "please"
            | "windows"
            | "computer"
            | "system"
    )
}

fn anomaly_score(text: &str) -> usize {
    let lower = text.to_ascii_lowercase();
    [
        "critical",
        "failure",
        "failed",
        "error",
        "unhealthy",
        "degraded",
        "disabled",
        "warning",
        "unknown",
        "predicted",
        "corrupt",
    ]
    .iter()
    .filter(|needle| lower.contains(**needle))
    .count()
}

fn important_field_score(path: &str) -> usize {
    let lower = path.to_ascii_lowercase();
    [
        "status", "health", "error", "code", "free", "used", "percent", "version", "build",
        "model", "caption", "count", "state",
    ]
    .iter()
    .filter(|needle| lower.contains(**needle))
    .count()
}

fn kind_rank(kind: EvidenceKind) -> u8 {
    match kind {
        EvidenceKind::Issue => 0,
        EvidenceKind::Change => 1,
        EvidenceKind::Diagnostic => 2,
    }
}

fn kind_name(kind: EvidenceKind) -> &'static str {
    match kind {
        EvidenceKind::Issue => "issue",
        EvidenceKind::Diagnostic => "diagnostic",
        EvidenceKind::Change => "change",
    }
}

fn status_name(status: EvidenceStatus) -> &'static str {
    match status {
        EvidenceStatus::Detected => "detected",
        EvidenceStatus::Unknown => "unknown",
        EvidenceStatus::Failed => "failed",
        EvidenceStatus::Collected => "collected",
        EvidenceStatus::Changed => "changed",
        EvidenceStatus::Recovered => "recovered",
    }
}

fn severity_name(severity: IssueSeverity) -> &'static str {
    match severity {
        IssueSeverity::Critical => "critical",
        IssueSeverity::Warning => "warning",
        IssueSeverity::Info => "info",
        IssueSeverity::Ok => "ok",
    }
}

fn char_count(text: &str) -> usize {
    text.chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(success: bool, output: &str, error: Option<&str>) -> TaskResult {
        TaskResult {
            success,
            output: output.to_string(),
            error: error.map(str::to_string),
            duration_ms: 1,
        }
    }

    fn issue(id: &str, severity: IssueSeverity, status: IssueStatus, source: &str) -> Issue {
        Issue {
            id: id.to_string(),
            category: "Test".to_string(),
            severity,
            status,
            title: id.replace('_', " "),
            description: format!("description for {id}"),
            recommendation: "verify the evidence".to_string(),
            detected: status == IssueStatus::Detected,
            source_tasks: Some(vec![source.to_string()]),
            remediation: None,
        }
    }

    fn build(
        question: &str,
        results: &HashMap<String, TaskResult>,
        issues: &[Issue],
        max_chars: usize,
    ) -> Result<CompactEvidence, EvidenceBuildError> {
        build_compact_evidence(
            EvidenceRequest {
                question,
                scan_id: Some("scan-1"),
                captured_at: Some("2026-07-14T12:00:00Z"),
                age_minutes: Some(3),
                results,
                issues,
                comparison: None,
                preferred_source_ids: &[],
            },
            EvidencePolicy::compact(max_chars),
        )
    }

    #[test]
    fn task_descriptions_aliases_and_compound_fields_match_plain_questions() {
        let catalog = [
            ("baseboard", "System board", "Manufacturer and product"),
            ("dxdiag", "DirectX", "Rendering adapter"),
            ("power_status", "Battery and Power", "Current charge"),
            ("sound", "Playback", "Speakers and microphone"),
        ];
        for (question, expected) in [
            ("Which motherboard do I have?", "baseboard"),
            ("What graphics card do I have?", "dxdiag"),
            ("What is my battery percentage?", "power_status"),
            ("Why is the microphone silent?", "sound"),
        ] {
            assert_eq!(relevant_diagnostics(question, catalog), [expected]);
        }
        assert!(relevance_score(&query_terms("charge"), "EstimatedChargeRemaining") > 0);
        assert!(relevance_score(&query_terms("battery"), "BatteryStatus") > 0);
    }

    #[test]
    fn an_error_change_does_not_forward_old_failure_details() {
        let change = TaskChange {
            task_id: "os_info".into(),
            task_name: "System info".into(),
            category: "System".into(),
            current_success: false,
            previous_success: false,
            output_changed: true,
            current_output: "PRIVATE-new".into(),
            previous_output: "PRIVATE-old".into(),
        };
        let candidate = change_candidate(
            &change,
            EvidenceStatus::Changed,
            &HashSet::new(),
            &BTreeSet::new(),
            400,
        );
        assert!(candidate.value.contains("failed in both scans"));
        assert!(!candidate.value.contains("PRIVATE"));
    }

    #[test]
    fn preserves_exact_question_and_never_exceeds_budget() {
        let question = "Why is my disk full?\nDo not lose this second line: 🧭";
        let results = HashMap::from([(
            "logical_disk".to_string(),
            result(
                true,
                r#"[{"Drive":"C:","FreePercent":3,"Status":"Critical"}]"#,
                None,
            ),
        )]);
        let packet = build(question, &results, &[], 700).unwrap();
        assert_eq!(packet.packet.question, question);
        assert!(packet.rendered.chars().count() <= 700);
        assert!(packet.rendered.contains("Do not lose this second line"));
    }

    #[test]
    fn returns_error_instead_of_truncating_question_for_tiny_budget() {
        let question = "q".repeat(300);
        let error = build(&question, &HashMap::new(), &[], 100).unwrap_err();
        assert!(matches!(error, EvidenceBuildError::BudgetTooSmall { .. }));
    }

    #[test]
    fn rendering_is_deterministic_across_hashmap_insertion_order() {
        let first = HashMap::from([
            ("z_task".to_string(), result(true, r#"{"b":2}"#, None)),
            ("a_task".to_string(), result(false, "", Some("failed"))),
        ]);
        let mut second = HashMap::new();
        second.insert("a_task".to_string(), result(false, "", Some("failed")));
        second.insert("z_task".to_string(), result(true, r#"{"b":2}"#, None));
        let left = build("What failed?", &first, &[], 900).unwrap();
        let right = build("What failed?", &second, &[], 900).unwrap();
        assert_eq!(left, right);
    }

    #[test]
    fn detected_issues_name_their_fix_and_likely_cause() {
        let results = HashMap::from([(
            "network_path".to_string(),
            result(true, r#"{"verdict":"dns_resolution_failing"}"#, None),
        )]);
        let mut dns = issue(
            "dns_resolution_failing",
            IssueSeverity::Warning,
            IssueStatus::Detected,
            "network_path",
        );
        dns.remediation = wfdiag_native_issues::remediation_summaries()
            .into_iter()
            .find(|summary| summary.id == "flush_dns");
        let no_internet = issue(
            "no_internet",
            IssueSeverity::Warning,
            IssueStatus::Detected,
            "network_path",
        );
        let packet = build("Why is the web slow?", &results, &[dns, no_internet], 2000).unwrap();
        assert!(
            packet.rendered.contains("Fix: Flush DNS"),
            "{}",
            packet.rendered
        );
        assert!(packet.rendered.contains("one-click safe fix"));
        assert!(packet.rendered.contains("Likely cause: no internet"));
    }

    #[test]
    fn reports_unknown_coverage_and_does_not_call_collection_health_ok() {
        let results = HashMap::from([(
            "logical_disk".to_string(),
            result(true, r#"{"FreePercent":55}"#, None),
        )]);
        let issues = vec![issue(
            "firewall_disabled",
            IssueSeverity::Info,
            IssueStatus::Unknown,
            "firewall_status",
        )];
        let packet = build("Summarize the scan", &results, &issues, 1000).unwrap();
        assert_eq!(packet.packet.coverage.unknown_checks, 1);
        assert!(packet.rendered.contains("1 unknown"));
        assert!(packet.rendered.contains("diagnostic/collected"));
        assert!(!packet.rendered.contains("/ok"));
    }

    #[test]
    fn explicit_source_precedes_critical_and_critical_precedes_warning() {
        let results: HashMap<String, TaskResult> = HashMap::new();
        let issues = vec![
            issue(
                "warning_issue",
                IssueSeverity::Warning,
                IssueStatus::Detected,
                "preferred_task",
            ),
            issue(
                "critical_issue",
                IssueSeverity::Critical,
                IssueStatus::Detected,
                "other_task",
            ),
            issue(
                "info_issue",
                IssueSeverity::Info,
                IssueStatus::Detected,
                "third_task",
            ),
        ];
        let preferred = vec!["preferred_task".to_string()];
        let packet = build_compact_evidence(
            EvidenceRequest {
                question: "Explain the scan",
                scan_id: None,
                captured_at: None,
                age_minutes: None,
                results: &results,
                issues: &issues,
                comparison: None,
                preferred_source_ids: &preferred,
            },
            EvidencePolicy {
                max_chars: 1600,
                max_record_chars: 200,
                max_records: 10,
                include_collected_tasks: false,
            },
        )
        .unwrap();
        let ids: Vec<_> = packet
            .packet
            .records
            .iter()
            .map(|record| record.source_id.as_str())
            .collect();
        assert_eq!(ids, vec!["warning_issue", "critical_issue", "info_issue"]);
    }

    #[test]
    fn checks_that_could_not_run_never_displace_detected_issues() {
        let results: HashMap<String, TaskResult> = [
            ("failed_check", result(false, "", Some("access denied"))),
            ("empty_check", result(true, "null", None)),
        ]
        .into_iter()
        .map(|(id, value)| (id.to_string(), value))
        .collect();
        let issues = vec![
            issue(
                "warning_issue",
                IssueSeverity::Warning,
                IssueStatus::Detected,
                "other_task",
            ),
            issue(
                "info_issue",
                IssueSeverity::Info,
                IssueStatus::Detected,
                "third_task",
            ),
        ];
        // Chat marks the checks a question names as preferred. That must not
        // lift one that could not run over a problem either.
        for preferred in [vec![], vec!["failed_check".into(), "empty_check".into()]] {
            let packet = build_compact_evidence(
                EvidenceRequest {
                    question: "Why is the failed check empty?",
                    scan_id: None,
                    captured_at: None,
                    age_minutes: None,
                    results: &results,
                    issues: &issues,
                    comparison: None,
                    preferred_source_ids: &preferred,
                },
                EvidencePolicy {
                    max_chars: 4_000,
                    max_record_chars: 200,
                    max_records: 10,
                    include_collected_tasks: false,
                },
            )
            .unwrap();
            let ids: Vec<_> = packet
                .packet
                .records
                .iter()
                .map(|record| record.source_id.as_str())
                .collect();
            assert_eq!(ids[..2], ["warning_issue", "info_issue"], "{ids:?}");
            assert!(ids.contains(&"failed_check"), "{ids:?}");
        }
    }

    #[test]
    fn whole_record_fitting_never_emits_partial_record_lines() {
        let results = HashMap::from([
            (
                "logical_disk".to_string(),
                result(true, &format!(r#"{{"data":"{}"}}"#, "x".repeat(800)), None),
            ),
            (
                "processor".to_string(),
                result(true, r#"{"Name":"CPU"}"#, None),
            ),
        ]);
        let packet = build("What hardware is present?", &results, &[], 510).unwrap();
        assert!(packet.rendered.chars().count() <= 510);
        for line in packet.rendered.lines().filter(|line| {
            line.starts_with('E') && line.chars().nth(1).is_some_and(|ch| ch.is_ascii_digit())
        }) {
            assert!(line.contains('/'));
            assert!(line.contains(" title="));
            assert!(line.contains(" | "));
        }
        assert!(
            packet
                .rendered
                .lines()
                .last()
                .unwrap()
                .starts_with("OMITTED ")
        );
    }

    #[test]
    fn phi_sized_budget_keeps_question_coverage_and_a_high_priority_record() {
        let results: HashMap<String, TaskResult> = HashMap::new();
        let issues = vec![issue(
            "low_disk_space",
            IssueSeverity::Critical,
            IssueStatus::Detected,
            "logical_disk",
        )];
        let packet = build_compact_evidence(
            EvidenceRequest {
                question: "Why is my disk full?",
                scan_id: Some("65b22cb8-8aac-4f8e-924d-9d65d1ff9e23"),
                captured_at: None,
                age_minutes: Some(2),
                results: &results,
                issues: &issues,
                comparison: None,
                preferred_source_ids: &[],
            },
            EvidencePolicy::compact(405),
        )
        .unwrap();
        assert!(packet.rendered.chars().count() <= 405);
        assert!(packet.rendered.contains("Why is my disk full?"));
        assert!(packet.rendered.contains("1 detected"));
        assert!(packet.rendered.contains("issue/detected/critical"));
        assert!(packet.rendered.contains("id=low_disk_space"));
    }

    #[test]
    fn strict_truncation_counts_unicode_characters() {
        let shortened = strict_truncate("🧭🧭🧭🧭", 3, "…");
        assert_eq!(shortened, "🧭🧭…");
        assert_eq!(shortened.chars().count(), 3);
    }

    #[test]
    fn output_compactor_prioritizes_anomalies_over_lexical_order() {
        let output = r#"{
            "aaa_model": "normal",
            "zzz_status": "Critical failure",
            "bbb_caption": "device"
        }"#;
        let compact = compact_diagnostic_output(output, &BTreeSet::new(), 54);
        assert!(compact.contains("zzz_status=Critical failure"));
    }
}
