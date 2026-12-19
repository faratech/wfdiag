//! Provider-neutral text and JSON envelopes for the bounded chat tools.
//!
//! Every function here is pure: the host maps its own domain values (scan
//! results, detected issues, remediation catalog entries) onto the small
//! borrowed views below and receives exactly the bounded, model-visible text
//! both shells send today. Keeping the wording, ordering, and JSON envelope
//! shapes in this crate makes them testable without a Windows host.

use serde_json::{Value, json};

use crate::{
    BoundedToolCatalog, DiagnosticToolDescriptor, RemediationToolDescriptor, ScanCoverage,
};

/// Upper bound on the compact argument summary shown in tool activity.
const TOOL_ARGS_SUMMARY_CHARS: usize = 80;

/// Build the bounded catalog from the host's diagnostic tasks (id and
/// description) and the ids of its vetted remediations.
#[must_use]
pub fn tool_catalog<'a>(
    tasks: impl IntoIterator<Item = (&'a str, &'a str)>,
    remediation_ids: impl IntoIterator<Item = &'a str>,
) -> BoundedToolCatalog {
    BoundedToolCatalog::new(
        tasks
            .into_iter()
            .map(|(id, description)| DiagnosticToolDescriptor {
                id: id.to_string(),
                description: description.to_string(),
            })
            .collect(),
        remediation_ids
            .into_iter()
            .map(|id| RemediationToolDescriptor { id: id.to_string() })
            .collect(),
    )
}

/// Compact, user-visible summary of a tool call's arguments. The model's
/// free-text `reason` is deliberately excluded: it is prompt content, not an
/// argument the user needs to see in the activity row.
#[must_use]
pub fn summarize_tool_arguments(arguments: &Value) -> String {
    let summary = arguments.as_object().map_or_else(
        || arguments.to_string(),
        |map| {
            map.iter()
                .filter_map(|(key, value)| {
                    if key == "reason" {
                        return None;
                    }
                    let value = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_string);
                    Some(format!("{key}: {value}"))
                })
                .collect::<Vec<_>>()
                .join(", ")
        },
    );
    summary.chars().take(TOOL_ARGS_SUMMARY_CHARS).collect()
}

/// Scan breadth as the host classified it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanTextKind {
    Quick,
    Full,
    Targeted,
}

impl ScanTextKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Full => "full",
            Self::Targeted => "targeted",
        }
    }
}

/// One collected task result as the model sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskResultText<'a> {
    pub task_id: &'a str,
    pub success: bool,
    pub output: &'a str,
    pub error: Option<&'a str>,
}

/// The host's current scan projected onto the fields the prompt text uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanText<'a> {
    pub kind: ScanTextKind,
    pub running: bool,
    pub selected_tasks: usize,
    /// Age of the original scan when the turn was prepared.
    pub age_minutes: Option<u64>,
    pub results: Vec<TaskResultText<'a>>,
}

/// Classify how much evidence one scan actually covers.
#[must_use]
pub fn scan_coverage(scan: Option<&ScanText<'_>>) -> ScanCoverage {
    let Some(scan) = scan else {
        return ScanCoverage::None;
    };
    if scan.running || scan.results.len() < scan.selected_tasks {
        return ScanCoverage::InProgress;
    }
    match scan.kind {
        ScanTextKind::Quick => ScanCoverage::Quick,
        ScanTextKind::Full => ScanCoverage::Full,
        ScanTextKind::Targeted => ScanCoverage::Targeted,
    }
}

/// Default for hosts without a per-turn allowance. The tool backend supplies
/// the actual (often smaller) result budget to the bounded formatter.
#[must_use]
pub fn scan_summary_text(overview: Option<&str>, scan: Option<&ScanText<'_>>) -> String {
    bounded_scan_summary_text(overview, scan, crate::engine::MAX_TOOL_RESULT_CHARS, &[])
}

fn detail<'a>(row: &TaskResultText<'a>) -> &'a str {
    if row.success {
        row.output
    } else {
        row.error.unwrap_or("unknown error")
    }
}

/// Keep a complete small summary byte-for-byte. For large scans, reserve
/// coverage and task names first. Only read the visible prefix of a value,
/// never build or count the entire inventory to keep a few thousand chars.
#[must_use]
pub fn bounded_scan_summary_text(
    overview: Option<&str>,
    scan: Option<&ScanText<'_>>,
    limit: usize,
    preferred: &[String],
) -> String {
    let mut text = if let Some(scan) = scan {
        let kind = scan.kind.as_str();
        let state = if scan.running { "running" } else { "complete" };
        let collected = scan.results.iter().filter(|result| result.success).count();
        let failures = scan.results.len().saturating_sub(collected);
        let age = scan.age_minutes.map_or_else(
            || "Scan age unavailable".into(),
            |n| format!("Scan from {n} minute(s) ago"),
        );
        format!(
            "SCAN_SCOPE kind={kind} state={state} selected={} completed={}. {age} · {collected} collected, {failures} collection failures.",
            scan.selected_tasks,
            scan.results.len()
        )
    } else {
        "SCAN_SCOPE kind=none state=empty selected=0 completed=0. No scan data is available yet."
            .into()
    };
    let scope = text.chars().count();
    if limit <= scope {
        return text.chars().take(limit).collect();
    }
    let mut left = limit - scope;
    if let Some(overview) = overview {
        let prefix = "SYSTEM OVERVIEW\n";
        let cost = prefix.len() + overview.len() + 1;
        if cost <= left / 2 {
            text = format!("{prefix}{overview}\n{text}");
            left -= cost;
        }
    }
    let Some(scan) = scan else { return text };
    let mut rows = scan.results.clone();
    // This byte bound is conservative with multibyte values. It only decides
    // whether the full, task-ordered rendering is cheap enough to try.
    let fits = rows.iter().try_fold(left, |remaining, row| {
        remaining.checked_sub(row.task_id.len() + detail(row).len() + 24)
    });
    if fits.is_some() {
        use std::fmt::Write as _;
        rows.sort_unstable_by_key(|r| r.task_id);
        for row in &rows {
            if row.success {
                let _ = write!(text, "\n{}: COLLECTED — {}", row.task_id, row.output);
            } else {
                let _ = write!(
                    text,
                    "\n{}: COLLECTION ERROR ({})",
                    row.task_id,
                    detail(row)
                );
            }
        }
        return text;
    }
    append_summary_rows(&mut text, &mut rows, left, preferred);
    text
}

fn append_summary_rows(
    text: &mut String,
    rows: &mut [TaskResultText<'_>],
    left: usize,
    preferred: &[String],
) {
    use std::fmt::Write as _;
    rows.sort_unstable_by_key(|row| {
        (
            !preferred.iter().any(|id| id == row.task_id),
            row.success,
            detail(row).len(),
            row.task_id,
        )
    });
    let reserve = "\nOMITTED details=".len() + rows.len().to_string().len();
    if left < reserve {
        return;
    }
    let mut left = left - reserve;
    let mut omitted = rows.len();
    // Even at the smallest tool allowance a full catalog must leave
    // room for the requested reading and the most useful error details.
    let mut name_budget = left - (left / 3).min(512);
    // Keep names and collection status visible even when an inventory would
    // take the whole response. The compact list precedes all excerpts.
    for (success, label) in [(false, "\nCOLLECTION ERROR"), (true, "\nCOLLECTED")] {
        let mut prefix = label;
        for row in rows.iter().filter(|r| r.success == success) {
            let cost = prefix.len() + 1 + row.task_id.len();
            if cost > name_budget {
                continue;
            }
            let _ = write!(text, "{prefix} {}", row.task_id);
            name_budget -= cost;
            left -= cost;
            prefix = ",";
        }
    }
    for row in rows {
        let prefix = row.task_id.len() + 3;
        if left <= prefix {
            continue;
        }
        let allowance = (left - prefix).min(512);
        let raw = detail(row);
        let mut chars = raw.chars();
        let count = chars.by_ref().take(allowance).count();
        let value = &raw[..raw.len() - chars.as_str().len()];
        let truncated = value.len() < raw.len();
        if truncated && count < 16 {
            continue;
        }
        let _ = write!(text, "\n{}: ", row.task_id);
        if truncated {
            text.push_str(&value[..value.floor_char_boundary(value.len() - 1)]);
            text.push('…');
        } else {
            text.push_str(value);
            omitted -= 1;
        }
        left -= prefix + count;
    }
    let _ = write!(text, "\nOMITTED details={omitted}");
}

/// Severity as rendered into issue evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueTextSeverity {
    Critical,
    Warning,
    Info,
    Ok,
}

impl IssueTextSeverity {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "CRITICAL",
            Self::Warning => "WARNING",
            Self::Info => "INFO",
            Self::Ok => "OK",
        }
    }
}

/// Detection outcome for one catalog check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueTextStatus {
    /// The rule fired: the issue is present.
    Detected,
    /// The rule could not be evaluated (missing or skipped evidence).
    Unverified,
    /// The rule evaluated cleanly; healthy checks are never listed.
    Ok,
}

/// One catalog issue projected onto the fields the evidence text uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IssueText<'a> {
    pub id: &'a str,
    pub remediation_id: Option<&'a str>,
    /// The vetted fix, when the issue has one.
    pub fix: Option<FixText<'a>>,
    /// The in-app destination when the fix is a page of this app.
    pub in_app: Option<&'a str>,
    /// The detected issue this one is most likely a consequence of.
    pub likely_cause: Option<&'a str>,
    pub severity: IssueTextSeverity,
    pub status: IssueTextStatus,
    pub title: &'a str,
    pub description: &'a str,
    pub recommendation: &'a str,
}

/// How a fix runs, in the model's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixTextTier {
    AutoSafe,
    Repair,
    OpenTool,
}

/// A detected issue's vetted fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixText<'a> {
    pub label: &'a str,
    pub tier: FixTextTier,
    pub admin_required: bool,
}

impl FixText<'_> {
    fn describe(self) -> String {
        let how = match self.tier {
            FixTextTier::AutoSafe => "one-click safe fix",
            FixTextTier::Repair => "built-in repair, the user confirms once",
            FixTextTier::OpenTool => "opens a Windows tool for the user",
        };
        format!(
            "{} ({how}{})",
            self.label,
            if self.admin_required {
                ", administrator required"
            } else {
                ""
            }
        )
    }
}

/// Rule-based issue evidence: detected issues first, then the checks that
/// could not be verified. Healthy checks are omitted entirely.
#[must_use]
pub fn detected_issues_text(
    issues: &[IssueText<'_>],
    assistant_may_run_safe_fixes: bool,
) -> String {
    if issues.is_empty() {
        return "Detected issues: none. No rule-based issue evidence is available for this scan."
            .to_string();
    }
    let mut detected = Vec::new();
    let mut unknown = Vec::new();
    let mut safe_fixes = 0usize;
    for issue in issues {
        match issue.status {
            IssueTextStatus::Detected => {
                if issue
                    .fix
                    .is_some_and(|fix| fix.tier == FixTextTier::AutoSafe && !fix.admin_required)
                {
                    safe_fixes += 1;
                }
                let fix = match (issue.fix, issue.in_app) {
                    (Some(fix), _) => fix.describe(),
                    (None, Some(page)) => format!("in this app — {page}"),
                    (None, None) => "none vetted; follow the recommendation".to_string(),
                };
                let cause = issue
                    .likely_cause
                    .map_or_else(String::new, |cause| format!(" | Likely cause: {cause}"));
                detected.push(format!(
                    "Issue ID: {} | Remediation ID: {} | Fix: {fix}{cause} | Severity: {} | {} — {} | Recommendation: {}",
                    issue.id,
                    issue.remediation_id.unwrap_or("none"),
                    issue.severity.as_str(),
                    issue.title,
                    issue.description,
                    issue.recommendation,
                ));
            }
            IssueTextStatus::Unverified => unknown.push(format!(
                "Issue ID: {} | Status: UNKNOWN | {} — {}",
                issue.id, issue.title, issue.description
            )),
            IssueTextStatus::Ok => {}
        }
    }
    let mut sections = vec![if detected.is_empty() {
        "Detected issues: none.".to_string()
    } else {
        format!(
            "{} issue(s) detected:\n{}",
            detected.len(),
            detected.join("\n")
        )
    }];
    if !detected.is_empty() {
        sections.push(format!(
            "SAFE FIXES: {safe_fixes} of these have a one-click safe fix. The assistant's \
             permission to run safe fixes is {}. Repairs always wait for the user's confirmation; \
             tool handoffs open a Windows tool for the user.",
            if assistant_may_run_safe_fixes {
                "ON: staging a safe fix with stage_remediation runs it right away"
            } else {
                "OFF: stage_remediation only asks the user to approve"
            }
        ));
    }
    if !unknown.is_empty() {
        sections.push(format!(
            "{} check(s) could not be verified:\n{}",
            unknown.len(),
            unknown.join("\n")
        ));
    }
    sections.join("\n\n")
}

/// Answer a `request_full_scan` call. A Full Scan is only ever *requested*:
/// the returned envelope asks the UI to confirm and starts nothing.
pub fn request_full_scan_envelope(coverage: ScanCoverage, reason: &str) -> Result<String, String> {
    match coverage {
        ScanCoverage::Quick | ScanCoverage::Targeted => serde_json::to_string(&json!({
            "kind": "scan_request",
            "scanKind": "full",
            "reason": reason,
            "notice": "Confirmation requested only. The Full Scan has not started."
        }))
        .map_err(|error| format!("Could not serialize the Full Scan request: {error}")),
        ScanCoverage::None => Ok(
            "No scan evidence is available. Complete the automatic Quick Scan first.".to_string(),
        ),
        ScanCoverage::InProgress => {
            Ok("A scan is still in progress. Wait for it to finish.".to_string())
        }
        ScanCoverage::Full => {
            Ok("The current session already contains a Full Scan. Use its evidence.".to_string())
        }
    }
}

/// One vetted remediation the model may stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageableRemediation<'a> {
    pub id: &'a str,
    pub label: &'a str,
    /// Always-available maintenance entries may be staged without an issue.
    pub maintenance: bool,
    /// `AutoSafe` without a restart: the automation layer may run it when
    /// the user allowed the assistant to.
    pub auto_safe: bool,
}

/// One *detected* issue and the remediation the catalog maps it to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageableIssue<'a> {
    pub id: &'a str,
    pub remediation_id: Option<&'a str>,
}

/// Answer a `stage_remediation` call. Nothing is executed here: the envelope
/// only asks the UI to present the proposal for the user's exact approval, and
/// the model may only name a catalog id that is mapped to a detected issue (or
/// an always-available maintenance entry).
///
/// `detected_issues` must contain detected issues only.
pub fn stage_remediation_envelope(
    remediations: &[StageableRemediation<'_>],
    detected_issues: &[StageableIssue<'_>],
    remediation_id: &str,
    issue_id: Option<&str>,
    assistant_may_run_safe_fixes: bool,
) -> Result<String, String> {
    let remediation = remediations
        .iter()
        .find(|remediation| remediation.id == remediation_id)
        .ok_or_else(|| format!("Unknown remediation '{remediation_id}'"))?;
    if let Some(issue_id) = issue_id {
        let issue = detected_issues
            .iter()
            .find(|issue| issue.id == issue_id)
            .ok_or_else(|| format!("Detected issue '{issue_id}' is not present"))?;
        if issue.remediation_id != Some(remediation_id) {
            return Err(format!(
                "Remediation '{remediation_id}' is not mapped to issue '{issue_id}'"
            ));
        }
    } else if !remediation.maintenance {
        return Err(format!(
            "Remediation '{remediation_id}' requires its detected issue id"
        ));
    }
    let runs_now = assistant_may_run_safe_fixes && remediation.auto_safe;
    serde_json::to_string(&json!({
        "kind": "staged_action_proposal",
        "proposal": {
            "remediationId": remediation_id,
            "issueId": issue_id,
            "label": remediation.label,
        },
        "autoRun": runs_now,
        "notice": if runs_now {
            "Staged; the user allows the assistant to run safe fixes, so the app runs this one now through its remediation broker. Nothing executed inside this tool call."
        } else {
            "Staged only. Awaiting the user's exact approval; nothing was executed."
        }
    }))
    .map_err(|error| format!("Could not serialize staged proposal: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(kind: ScanTextKind, running: bool) -> ScanText<'static> {
        ScanText {
            kind,
            running,
            selected_tasks: 1,
            age_minutes: Some(3),
            results: vec![TaskResultText {
                task_id: "os_info",
                success: true,
                output: "Windows 11",
                error: None,
            }],
        }
    }

    #[test]
    fn catalog_exposes_exactly_the_canonical_ten_tools() {
        let catalog = tool_catalog(
            [("os_info", "Collect Windows version information")],
            ["open_disk_cleanup"],
        );
        let names = catalog
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "run_diagnostic",
                "search_windows_knowledge",
                "get_scan_summary",
                "request_full_scan",
                "get_detected_issues",
                "compare_with_previous_scan",
                "get_live_stats",
                "list_remediations",
                "list_scan_history",
                "stage_remediation",
            ]
        );
        assert!(!names.iter().any(|name| name == "get_system_overview"));
    }

    #[test]
    fn argument_summary_drops_the_reason_and_stays_bounded() {
        assert_eq!(
            summarize_tool_arguments(&json!({"task_id": "os_info", "reason": "hidden"})),
            "task_id: os_info"
        );
        let long = summarize_tool_arguments(&json!({"query": "x".repeat(200)}));
        assert_eq!(long.chars().count(), TOOL_ARGS_SUMMARY_CHARS);
    }

    #[test]
    fn an_unknown_scan_age_is_not_displayed_as_fresh() {
        let mut evidence = scan(ScanTextKind::Full, false);
        evidence.age_minutes = None;
        let text = scan_summary_text(None, Some(&evidence));
        assert!(text.contains("Scan age unavailable"));
        assert!(!text.contains("0 minute"));
    }

    #[test]
    fn scan_summary_is_ordered_and_reports_scope() {
        let mut evidence = scan(ScanTextKind::Quick, false);
        evidence.selected_tasks = 2;
        evidence.results.insert(
            0,
            TaskResultText {
                task_id: "zz_last",
                success: false,
                output: "",
                error: Some("access denied"),
            },
        );
        let text = scan_summary_text(Some("Windows 11 · ARM64"), Some(&evidence));

        assert!(text.starts_with("SYSTEM OVERVIEW\nWindows 11 · ARM64\nSCAN_SCOPE kind=quick"));
        assert!(text.contains("state=complete selected=2 completed=2"));
        assert!(text.contains("1 collected, 1 collection failures"));
        let os_info = text.find("os_info: COLLECTED").expect("collected line");
        let failure = text
            .find("zz_last: COLLECTION ERROR (access denied)")
            .expect("failure line");
        assert!(os_info < failure, "task lines must be ordered by task id");

        assert_eq!(
            scan_summary_text(None, None),
            "SCAN_SCOPE kind=none state=empty selected=0 completed=0. No scan data is available yet."
        );
    }

    #[test]
    fn oversized_summary_keeps_later_tasks_and_obeys_the_character_limit() {
        let mut evidence = scan(ScanTextKind::Full, false);
        let huge = "🪟".repeat(1_000_000);
        evidence.results.extend([
            TaskResultText {
                task_id: "drivers_list",
                success: true,
                output: &huge,
                error: None,
            },
            TaskResultText {
                task_id: "logical_disk",
                success: true,
                output: "2.5% free",
                error: None,
            },
            TaskResultText {
                task_id: "net",
                success: false,
                output: "",
                error: Some("offline"),
            },
        ]);
        let preferred = ["logical_disk".to_owned()];
        for limit in [0, 1, 64, 138, 180, 249, 256, 300, 500, 600, 2152, 6000] {
            let text = bounded_scan_summary_text(None, Some(&evidence), limit, &preferred);
            assert!(text.chars().count() <= limit);
            if limit >= 300 {
                assert!(text.contains("logical_disk: 2.5% free"));
                assert!(text.contains("os_info") && text.contains("drivers_list"));
                assert!(
                    text.contains("offline") && text.contains("OMITTED details=1"),
                    "{text}"
                );
            }
        }
        assert!(scan_summary_text(None, Some(&evidence)).len() < 6000);
    }

    #[test]
    fn a_full_catalog_cannot_consume_the_allowance_for_the_requested_reading() {
        let mut evidence = scan(ScanTextKind::Full, false);
        let ids: Vec<_> = (0..52).map(|n| format!("collector_{n:02}")).collect();
        evidence.results.extend(ids.iter().map(|id| TaskResultText {
            task_id: id,
            success: false,
            output: "",
            error: Some("Not available"),
        }));
        evidence.selected_tasks = evidence.results.len();
        let summary = bounded_scan_summary_text(None, Some(&evidence), 800, &["os_info".into()]);
        assert!(summary.contains("os_info: Windows 11"), "{summary}");
        assert!(summary.contains("OMITTED") && summary.chars().count() <= 800);
    }

    #[test]
    fn coverage_treats_partial_and_running_scans_as_in_progress() {
        assert_eq!(scan_coverage(None), ScanCoverage::None);
        assert_eq!(
            scan_coverage(Some(&scan(ScanTextKind::Quick, true))),
            ScanCoverage::InProgress
        );
        let mut partial = scan(ScanTextKind::Full, false);
        partial.selected_tasks = 5;
        assert_eq!(scan_coverage(Some(&partial)), ScanCoverage::InProgress);
        assert_eq!(
            scan_coverage(Some(&scan(ScanTextKind::Full, false))),
            ScanCoverage::Full
        );
        assert_eq!(
            scan_coverage(Some(&scan(ScanTextKind::Targeted, false))),
            ScanCoverage::Targeted
        );
    }

    #[test]
    fn issue_text_separates_detected_from_unverified_and_hides_healthy() {
        let issues = [
            IssueText {
                fix: None,
                in_app: None,
                likely_cause: None,
                id: "low_disk_space",
                remediation_id: Some("open_disk_cleanup"),
                severity: IssueTextSeverity::Warning,
                status: IssueTextStatus::Detected,
                title: "Low disk space",
                description: "C: has little free space",
                recommendation: "Review Disk Cleanup",
            },
            IssueText {
                fix: None,
                in_app: None,
                likely_cause: None,
                id: "tpm_ready",
                remediation_id: None,
                severity: IssueTextSeverity::Info,
                status: IssueTextStatus::Unverified,
                title: "TPM",
                description: "Not collected",
                recommendation: "Retry",
            },
            IssueText {
                fix: None,
                in_app: None,
                likely_cause: None,
                id: "secure_boot",
                remediation_id: None,
                severity: IssueTextSeverity::Ok,
                status: IssueTextStatus::Ok,
                title: "Secure Boot",
                description: "Enabled",
                recommendation: "None",
            },
        ];
        let text = detected_issues_text(&issues, false);

        assert!(text.starts_with("1 issue(s) detected:"));
        assert!(text.contains(
            "Remediation ID: open_disk_cleanup | Fix: none vetted; follow the recommendation | Severity: WARNING"
        ));
        assert!(text.contains("SAFE FIXES: 0 of these have a one-click safe fix."));
        assert!(text.contains("permission to run safe fixes is OFF"));

        // A described fix and the standing permission both reach the model.
        let mut with_fix = issues;
        with_fix[0].fix = Some(FixText {
            label: "Clean temp files",
            tier: FixTextTier::AutoSafe,
            admin_required: false,
        });
        let text = detected_issues_text(&with_fix, true);
        assert!(text.contains("Fix: Clean temp files (one-click safe fix)"));
        assert!(text.contains("SAFE FIXES: 1 of these"));
        assert!(
            text.contains("is ON: staging a safe fix with stage_remediation runs it right away")
        );
        assert!(text.contains("1 check(s) could not be verified:"));
        assert!(text.contains("Issue ID: tpm_ready | Status: UNKNOWN"));
        assert!(!text.contains("secure_boot"));
        assert_eq!(
            detected_issues_text(&[], false),
            "Detected issues: none. No rule-based issue evidence is available for this scan."
        );
    }

    #[test]
    fn full_scan_request_only_confirms_from_narrower_coverage() {
        let envelope = request_full_scan_envelope(ScanCoverage::Quick, "need driver evidence")
            .expect("quick coverage should request confirmation");
        let envelope = serde_json::from_str::<Value>(&envelope).unwrap();
        assert_eq!(envelope["kind"], "scan_request");
        assert_eq!(envelope["scanKind"], "full");
        assert!(
            envelope["notice"]
                .as_str()
                .unwrap()
                .contains("has not started")
        );

        for coverage in [
            ScanCoverage::None,
            ScanCoverage::InProgress,
            ScanCoverage::Full,
        ] {
            let answer = request_full_scan_envelope(coverage, "reason").unwrap();
            assert!(serde_json::from_str::<Value>(&answer).is_err());
        }
    }

    #[test]
    fn staging_requires_a_catalog_id_mapped_to_a_detected_issue() {
        let remediations = [
            StageableRemediation {
                id: "open_disk_cleanup",
                label: "Open Disk Cleanup",
                maintenance: false,
                auto_safe: false,
            },
            StageableRemediation {
                id: "run_sfc",
                label: "Run System File Checker",
                maintenance: true,
                auto_safe: false,
            },
        ];
        let issues = [StageableIssue {
            id: "low_disk_space",
            remediation_id: Some("open_disk_cleanup"),
        }];

        let staged = stage_remediation_envelope(
            &remediations,
            &issues,
            "open_disk_cleanup",
            Some("low_disk_space"),
            false,
        )
        .expect("mapped remediation should stage");
        let staged = serde_json::from_str::<Value>(&staged).unwrap();
        assert_eq!(staged["kind"], "staged_action_proposal");
        assert_eq!(staged["proposal"]["remediationId"], "open_disk_cleanup");
        assert_eq!(staged["proposal"]["label"], "Open Disk Cleanup");
        assert!(
            staged["notice"]
                .as_str()
                .unwrap()
                .contains("nothing was executed")
        );

        assert!(
            stage_remediation_envelope(&remediations, &issues, "run_sfc", None, false).is_ok(),
            "maintenance entries stage without an issue"
        );
        assert_eq!(
            stage_remediation_envelope(&remediations, &issues, "powershell", None, false),
            Err("Unknown remediation 'powershell'".to_string())
        );
        assert_eq!(
            stage_remediation_envelope(&remediations, &issues, "open_disk_cleanup", None, false),
            Err("Remediation 'open_disk_cleanup' requires its detected issue id".to_string())
        );
        assert_eq!(
            stage_remediation_envelope(
                &remediations,
                &issues,
                "open_disk_cleanup",
                Some("absent"),
                false
            ),
            Err("Detected issue 'absent' is not present".to_string())
        );
        assert_eq!(
            stage_remediation_envelope(
                &remediations,
                &issues,
                "run_sfc",
                Some("low_disk_space"),
                false
            ),
            Err("Remediation 'run_sfc' is not mapped to issue 'low_disk_space'".to_string())
        );
    }
}
