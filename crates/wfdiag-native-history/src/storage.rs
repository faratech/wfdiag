//! Every fallible entry point here returns the shipping `String` error the
//! two shells surface verbatim, so per-function `# Errors` sections would only
//! restate the message.
#![allow(clippy::missing_errors_doc)]

use crate::diagnostics::TaskResult;
use crate::encrypted_storage::EncryptedStorage;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wfdiag_native_core::error::DiagError;
use wfdiag_native_core::timestamp::Timestamp;
use wfdiag_native_issues::{
    DetectCtx, detect_all_with,
    guidance::{Case, Insights},
};
use wfdiag_native_projection::json_diff::{
    DifferenceCollector, JsonDifference, JsonDifferenceKind,
};

/// The encrypted pointer contains only an id. A recheck never edits the
/// saved scan's original task results, which define the reference.
pub(crate) const KNOWN_GOOD_ID: &str = "_scan_known_good";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnownGood {
    Read,
    Choose(String),
    Clear,
}

const SUMMARY_INDEX_ID: &str = "_scan_summary_index";
/// Failed reads are cached separately. An unchanged bad envelope should
/// not require a full decryption pass over every other scan.
const UNREADABLE_INDEX_ID: &str = "_scan_unreadable_index";

/// An acknowledged write may have been skipped by the live retention
/// policy. Only Stored permits attaching subsequent session updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    Stored,
    NotRetained,
}

// Simplified scan record for storage
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanRecord {
    /// Latest assessment for this troubleshooting session. Existing v2 scans
    /// without a case remain readable and can be assessed on the worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case: Option<Box<wfdiag_native_issues::guidance::Case>>,
    pub id: String,
    pub timestamp: Timestamp,
    pub computer_name: String,
    pub os_version: String,
    pub is_admin: bool,
    pub results: HashMap<String, TaskResult>,
    pub task_count: usize,
    pub success_count: usize,
    pub failure_count: usize,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub tags: Vec<String>,
}

// Simplified scan summary for listing
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSummary {
    pub id: String,
    pub timestamp: Timestamp,
    pub computer_name: String,
    pub task_count: usize,
    pub success_count: usize,
    pub failure_count: usize,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub tags: Vec<String>,
}

/// A cheap change detector for the encrypted index only. Never used as
/// authorization to open, delete or overwrite a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    bytes: u64,
    modified: std::time::Duration,
}

/// Retain the old summary fields for older readers. Entries from an older
/// cache have no stamp, so each is refreshed once from the actual envelope.
#[derive(Clone, Serialize, Deserialize)]
struct IndexedScan {
    #[serde(flatten)]
    summary: ScanSummary,
    // A legacy count only described command exit codes. Reclassify it
    // once, without changing the stored evidence or the envelope version.
    #[serde(default)]
    classified: bool,
    #[serde(default)]
    stamp: Option<FileStamp>,
}

#[derive(Serialize, Deserialize)]
struct UnreadableScan {
    id: String,
    stamp: Option<FileStamp>,
}

type ScanIndex = (Vec<IndexedScan>, Vec<UnreadableScan>);

/// A single verification pass. Cancellation can win up to the commit
/// boundary. Once the worker starts replacing the small indexes, it must
/// finish and report the real outcome instead of promising a cancellation.
#[derive(Clone, Debug, Default)]
pub struct Verification {
    phase: Arc<std::sync::atomic::AtomicU8>,
}

impl Verification {
    const READING: u8 = 0;
    const CANCELLED: u8 = 1;
    const COMMITTING: u8 = 2;

    fn claim(&self, next: u8) -> bool {
        use std::sync::atomic::Ordering;
        self.phase
            .compare_exchange(Self::READING, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Stop at the next file boundary, without changing either index.
    #[must_use]
    pub fn cancel(&self) -> bool {
        self.claim(Self::CANCELLED)
    }

    fn stopped(&self) -> bool {
        self.phase.load(std::sync::atomic::Ordering::Acquire) != Self::READING
    }
}

/// What the listing established about the exact open case after a failed clear.
/// Unreadable IDs stay on the worker. Other unreadable files never hold up edits.
#[derive(Clone, Debug, Default)]
pub enum CaseRecovery {
    #[default]
    NoMatch,
    Unavailable,
    Recovered(Arc<Case>),
}

/// A snapshot of the History directory. A record that cannot be opened
/// has no displayable identity. Only its presence contributes to the count.
#[derive(Clone, Debug, Default)]
pub struct HistoryInventory {
    pub summaries: Vec<ScanSummary>,
    pub unreadable: usize,
    pub recovery: CaseRecovery,
}

// Simplified comparison result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComparisonResult {
    pub current_scan: ScanSummary,
    pub previous_scan: ScanSummary,
    pub total_changes: usize,
    pub new_failures: Vec<TaskChange>,
    pub new_successes: Vec<TaskChange>,
    pub status_unchanged: Vec<TaskChange>,
}

/// Lightweight comparison contract for the History screen. Full diagnostic
/// outputs are fetched only when the user expands one task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComparisonSummary {
    /// Local-only paired measurements, derived once on the history worker.
    #[serde(skip)]
    pub readings: Vec<wfdiag_native_issues::guidance::facts::Datum>,
    pub current_scan: ScanSummary,
    pub previous_scan: ScanSummary,
    pub total_changes: usize,
    pub new_failures: Vec<TaskChangeSummary>,
    pub new_successes: Vec<TaskChangeSummary>,
    pub status_unchanged: Vec<TaskChangeSummary>,
}

impl ComparisonSummary {
    /// A check belongs to exactly one of these three shared-task partitions.
    #[must_use]
    pub fn shared_count(&self) -> usize {
        self.new_failures.len() + self.new_successes.len() + self.status_unchanged.len()
    }

    /// Selection differences are coverage, never a regression or recovery.
    #[must_use]
    pub fn coverage_text(&self) -> String {
        let shared = self.shared_count();
        let latest_only = self.current_scan.task_count.saturating_sub(shared);
        let earlier_only = self.previous_scan.task_count.saturating_sub(shared);
        let compared = match shared {
            0 => "No checks in common".to_string(),
            1 => "1 check compared".to_string(),
            n => format!("{n} checks compared"),
        };
        if latest_only == 0 && earlier_only == 0 {
            compared
        } else {
            format!(
                "{compared} · {latest_only} only in latest · {earlier_only} only in earlier scan"
            )
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskChangeSummary {
    pub task_id: String,
    pub task_name: String,
    pub category: String,
    /// Whether each side produced usable evidence, independent of exit code.
    pub current_success: bool,
    pub previous_success: bool,
    pub output_changed: bool,
    /// How many JSON leaf values differ between the two outputs, when both
    /// are JSON and the output changed; `None` when the outputs are not
    /// comparable field by field (plain text, or one side failed).
    #[serde(default)]
    pub changed_fields: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskDiffDetail {
    pub task_id: String,
    pub current_output: String,
    pub previous_output: String,
    /// Error text stays in the on-demand local view. Full AI comparisons
    /// need only the fact that the failure changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_error: Option<String>,
}

impl TaskDiffDetail {
    /// Structured differences use the same scope as the History badge.
    /// Stored previous and current outputs remain byte-for-byte intact.
    #[must_use]
    pub fn differences(&self) -> Option<Vec<wfdiag_native_projection::json_diff::JsonDifference>> {
        self.collect_differences(usize::MAX)
            .map(DifferenceCollector::into_rows)
    }

    pub(crate) fn collect_differences(&self, limit: usize) -> Option<DifferenceCollector> {
        if self.current_error.is_some() || self.previous_error.is_some() {
            return None;
        }
        task_differences(
            &self.task_id,
            &self.previous_output,
            &self.current_output,
            limit,
        )
    }

    /// The reason and any partial output are both useful for a failed check.
    #[must_use]
    pub fn previous_text(&self) -> std::borrow::Cow<'_, str> {
        detail_text(&self.previous_output, self.previous_error.as_deref())
    }

    #[must_use]
    pub fn current_text(&self) -> std::borrow::Cow<'_, str> {
        detail_text(&self.current_output, self.current_error.as_deref())
    }
}

fn detail_text<'a>(output: &'a str, error: Option<&str>) -> std::borrow::Cow<'a, str> {
    match error {
        None => output.into(),
        Some(reason) if output.is_empty() || output.trim() == reason => {
            format!("Collection failed · {reason}").into()
        }
        Some(reason) => format!("Collection failed · {reason}\n\n{output}").into(),
    }
}

fn collection_error<'a>(id: &str, result: &'a TaskResult) -> Option<&'a str> {
    use wfdiag_native_issues::CollectionStatus;
    let status = result.status_for(id);
    if status == CollectionStatus::Succeeded {
        return None;
    }
    Some(
        result
            .error
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .unwrap_or(if status == CollectionStatus::Inconclusive {
                "Inconclusive result. This check did not return a usable reading."
            } else {
                "No details available."
            }),
    )
}

fn result_changed(task: &str, current: &TaskResult, previous: &TaskResult) -> bool {
    if current.collected_for(task) && previous.collected_for(task) {
        !ScanStorage::outputs_are_equivalent_for_task(task, &current.output, &previous.output)
    } else {
        current.output != previous.output
            || collection_error(task, current) != collection_error(task, previous)
    }
}

/// Count without constructing every changed leaf or parsing changed JSON twice.
/// Volatile readings and the restart key have their own equivalence rules.
fn summary_change(
    task: &str,
    current: &TaskResult,
    previous: &TaskResult,
) -> (bool, Option<usize>) {
    if !current.collected_for(task) || !previous.collected_for(task) {
        return (result_changed(task, current, previous), None);
    }
    if current.output == previous.output || matches!(task, "processes" | "performance") {
        return (false, Some(0));
    }
    if task == "pending_reboot" && !result_changed(task, current, previous) {
        return (false, Some(0));
    }
    if let Some(diffs) = task_differences(task, &previous.output, &current.output, 0) {
        let count = diffs.total();
        return (count != 0, Some(count));
    }
    let changed =
        current.output.trim().replace("\r\n", "\n") != previous.output.trim().replace("\r\n", "\n");
    (changed, (!changed).then_some(0))
}

/// What Windows reports about the moment it was asked, not about how the
/// machine is set up: the clock, the last restart, free memory, and how many
/// processes and sessions are running. These differ between scans of a
/// machine that has not changed.
const OS_LIVE_READINGS: &[&str] = &[
    "LocalDateTime",
    "LastBootUpTime",
    "FreePhysicalMemory",
    "FreeVirtualMemory",
    "FreeSpaceInPagingFiles",
    "NumberOfProcesses",
    "NumberOfUsers",
];

/// Drop the named readings from an object, or from each row of a list.
fn forget_readings(value: &mut serde_json::Value, readings: &[&str]) {
    let rows = match value {
        serde_json::Value::Array(rows) => rows.as_mut_slice(),
        row => std::slice::from_mut(row),
    };
    for row in rows.iter_mut().filter_map(serde_json::Value::as_object_mut) {
        row.retain(|key, _| !readings.contains(&key.as_str()));
    }
}

/// Parse an output for comparison, without the values that record when or
/// under what momentary load it was collected. Only the copy being compared
/// loses them; the stored output is never changed.
fn comparable_json(task: &str, output: &str) -> Option<serde_json::Value> {
    let mut value = serde_json::from_str::<serde_json::Value>(output).ok()?;
    match task {
        "disk_usage" => forget_readings(&mut value, &["elapsed_ms", "measured_at"]),
        "os_info" => forget_readings(&mut value, OS_LIVE_READINGS),
        "systeminfo" => {
            if let Some(os) = value.get_mut("os_version") {
                forget_readings(os, OS_LIVE_READINGS);
            }
        }
        "processor" => forget_readings(&mut value, &["LoadPercentage"]),
        _ => {}
    }
    Some(value)
}

/// Put the previous rows in the order of the current ones wherever every row
/// on both sides has its own identity and at least one row is on both sides.
/// A row found on one side only is reported whole, as added or removed,
/// instead of being compared with whichever row has its position. Missing or
/// ambiguous keys, and lists with no row in common, retain the ordinary
/// positional diff.
///
/// `path` names the value being aligned the way the leaf diff names it, so
/// both kinds of difference read alike.
fn align_rows(
    before: &mut serde_json::Value,
    after: &serde_json::Value,
    path: &mut String,
    unmatched: &mut DifferenceCollector,
) {
    use serde_json::Value;
    use std::fmt::Write as _;
    let parent = path.len();
    match (before, after) {
        (Value::Object(old), Value::Object(new)) => {
            for (key, row) in old {
                if let Some(next) = new.get(key) {
                    if parent > 0 {
                        path.push('.');
                    }
                    path.push_str(key);
                    align_rows(row, next, path, unmatched);
                    path.truncate(parent);
                }
            }
        }
        (Value::Array(old), Value::Array(new)) => {
            match_rows(old, new, path, unmatched);
            for (index, (left, right)) in old.iter_mut().zip(new).enumerate() {
                let _ = write!(path, "[{index}]");
                align_rows(left, right, path, unmatched);
                path.truncate(parent);
            }
        }
        _ => {}
    }
}

/// Line `old` up with `new` by row identity, as [`align_rows`] describes.
fn match_rows(
    old: &mut Vec<serde_json::Value>,
    new: &[serde_json::Value],
    list: &str,
    unmatched: &mut DifferenceCollector,
) {
    let Some(old_keys) = row_identities(old) else {
        return;
    };
    let Some(new_keys) = row_identities(new) else {
        return;
    };
    let mut places: HashMap<&str, usize> = old_keys.iter().map(String::as_str).zip(0..).collect();
    if !new_keys.iter().any(|key| places.contains_key(key.as_str())) {
        return;
    }
    let mut previous = std::mem::take(old);
    for (index, (key, row)) in new_keys.iter().zip(new).enumerate() {
        if let Some(place) = places.remove(key.as_str()) {
            old.push(previous[place].take());
        } else {
            // An equal stand-in keeps the rows after it in step and gives the
            // leaf diff nothing to report here.
            old.push(row.clone());
            unmatched.record(|| JsonDifference {
                matched_row: None,
                path: format!("{list}[{index}]"),
                kind: JsonDifferenceKind::Added,
                old_value: None,
                new_value: Some(row.clone()),
            });
        }
    }
    let mut removed: Vec<usize> = places.into_values().collect();
    removed.sort_unstable();
    for place in removed {
        unmatched.record(|| JsonDifference {
            matched_row: None,
            path: format!("{list}[{place}]"),
            kind: JsonDifferenceKind::Removed,
            old_value: Some(previous[place].take()),
            new_value: None,
        });
    }
}

/// Each row's identity, when every row has one and no two rows share it.
fn row_identities(rows: &[serde_json::Value]) -> Option<Vec<String>> {
    let identities: Vec<String> = rows
        .iter()
        .map(ScanStorage::json_identity)
        .collect::<Option<_>>()?;
    let distinct = identities
        .iter()
        .collect::<std::collections::HashSet<_>>()
        .len();
    (distinct == identities.len()).then_some(identities)
}

fn task_differences(
    task: &str,
    previous: &str,
    current: &str,
    limit: usize,
) -> Option<DifferenceCollector> {
    if task == "hosts_file"
        && let Some(diffs) = crate::hosts::differences(previous, current, limit)
    {
        return Some(diffs);
    }
    let mut old = comparable_json(task, previous)?;
    let new = comparable_json(task, current)?;
    // Rows that came or went lead the list. What changed inside the rows
    // both scans have follows.
    let mut differences = DifferenceCollector::new(limit);
    align_rows(&mut old, &new, &mut String::new(), &mut differences);
    differences.compare_stored(&old, &new);
    Some(differences)
}

impl From<TaskChange> for TaskChangeSummary {
    fn from(change: TaskChange) -> Self {
        let changed_fields = if change.current_success && change.previous_success {
            task_field_count(
                &change.task_id,
                change.output_changed,
                &change.previous_output,
                &change.current_output,
            )
        } else {
            None
        };
        Self {
            changed_fields,
            task_id: change.task_id,
            task_name: change.task_name,
            category: change.category,
            current_success: change.current_success,
            previous_success: change.previous_success,
            output_changed: change.output_changed,
        }
    }
}

/// The number of differing JSON leaf values between two outputs, so the
/// History list can say "3 fields" without loading the full diff.
#[must_use]
pub fn changed_field_count(output_changed: bool, previous: &str, current: &str) -> Option<usize> {
    task_field_count("", output_changed, previous, current)
}

fn task_field_count(
    task: &str,
    output_changed: bool,
    previous: &str,
    current: &str,
) -> Option<usize> {
    if !output_changed {
        return Some(0);
    }
    task_differences(task, previous, current, 0)
        .map(|differences| differences.total())
        .filter(|count| *count > 0)
}

// Failure trend for one task across recent scans
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskTrend {
    pub task_id: String,
    /// Scans (of the considered window) in which the task failed
    pub failed: usize,
    /// Scans in which the task was present at all
    pub seen_in: usize,
    /// Size of the window actually loaded
    pub scans_considered: usize,
}

// Simple task change representation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskChange {
    pub task_id: String,
    pub task_name: String,
    pub category: String,
    /// Whether each side produced usable evidence, independent of exit code.
    pub current_success: bool,
    pub previous_success: bool,
    pub current_output: String,
    pub previous_output: String,
    pub output_changed: bool,
}

/// A write stages its copy and renames it within moments. One that is still
/// there after this long was left by a run that did not finish.
const ABANDONED_STAGING_AGE: std::time::Duration = std::time::Duration::from_secs(60);

/// The number of scans History keeps for a configured limit. Trimming, the
/// known-good reference and the Sessions list all use this one clamp, so a
/// hand-edited `0` or an oversized value means the same thing everywhere.
#[must_use]
pub fn effective_history_limit(configured: u32) -> usize {
    configured.clamp(1, 500) as usize
}

/// Tags the app writes to say what kind of scan a record is, and later reads
/// back (`original_case`) to decide its coverage.
const SCAN_KIND_TAGS: [&str; 2] = ["Full Scan", "WindowsForum checklist"];

pub struct ScanStorage {
    storage_dir: PathBuf,
    encrypted_storage: EncryptedStorage,
    retention_provider: Arc<dyn Fn() -> (bool, u32) + Send + Sync>,
    task_catalog_provider: Arc<dyn Fn() -> Vec<crate::diagnostics::DiagnosticTask> + Send + Sync>,
}

impl ScanStorage {
    fn summary_for(scan: &ScanRecord) -> ScanSummary {
        let success_count = scan
            .results
            .iter()
            .filter(|(id, result)| result.collected_for(id))
            .count();
        ScanSummary {
            id: scan.id.clone(),
            timestamp: scan.timestamp,
            computer_name: scan.computer_name.clone(),
            task_count: scan.task_count,
            success_count,
            failure_count: scan.results.len().saturating_sub(success_count),
            duration_ms: scan.duration_ms,
            label: scan.label.clone(),
            tags: scan.tags.clone(),
        }
    }

    /// Open the existing scan-history format at an explicit directory.
    ///
    /// Providers are evaluated for every save/cleanup or comparison so a UI
    /// shell can update settings and diagnostic metadata without recreating
    /// the store. Keeping these policies injected is what lets both Tauri and
    /// native `WinUI` use this implementation without either UI framework
    /// leaking into the persistence layer.
    pub fn new_in<R, C>(
        storage_dir: PathBuf,
        retention_provider: R,
        task_catalog_provider: C,
    ) -> Result<Self, String>
    where
        R: Fn() -> (bool, u32) + Send + Sync + 'static,
        C: Fn() -> Vec<crate::diagnostics::DiagnosticTask> + Send + Sync + 'static,
    {
        // Create directory if it doesn't exist
        if let Err(e) = fs::create_dir_all(&storage_dir) {
            return Err(DiagError::file(storage_dir.display().to_string(), e.to_string()).into());
        }

        // Initialize encrypted storage
        let encrypted_storage = EncryptedStorage::new(storage_dir.clone())
            .map_err(|e| DiagError::storage("init_encrypted_storage", e.to_string()))?;

        // A staging copy this old belongs to a run that was killed mid-write.
        encrypted_storage.remove_abandoned_staging_files(ABANDONED_STAGING_AGE);

        println!("Scan storage initialized at: {}", storage_dir.display());

        Ok(Self {
            storage_dir,
            encrypted_storage,
            retention_provider: Arc::new(retention_provider),
            task_catalog_provider: Arc::new(task_catalog_provider),
        })
    }

    pub fn default_storage_directory() -> Result<PathBuf, String> {
        let app_data = std::env::var("APPDATA")
            .map_err(|_| DiagError::internal("Failed to get APPDATA directory"))?;

        Ok(PathBuf::from(app_data).join("wfdiag-tauri").join("scans"))
    }

    #[must_use]
    pub fn storage_directory(&self) -> &Path {
        &self.storage_dir
    }

    pub fn save_scan(&self, scan: &ScanRecord) -> Result<(), String> {
        self.save_scan_tracked(scan).map(|_| ())
    }

    pub(crate) fn save_scan_tracked(&self, scan: &ScanRecord) -> Result<SaveOutcome, String> {
        if scan.id == SUMMARY_INDEX_ID || scan.id == UNREADABLE_INDEX_ID || scan.id == KNOWN_GOOD_ID
        {
            return Err(DiagError::storage(
                "save_scan",
                format!("Scan ID '{}' is reserved", scan.id),
            )
            .into());
        }
        println!("Saving encrypted scan {}", scan.id);

        let (retain_history, _) = (self.retention_provider)();
        if !retain_history {
            return Ok(SaveOutcome::NotRetained);
        }

        // Validate scan data
        if scan.id.is_empty() {
            return Err(DiagError::storage("save_scan", "Scan ID cannot be empty").into());
        }

        if scan.results.is_empty() {
            return Err(
                DiagError::storage("save_scan", "Scan must have at least one result").into(),
            );
        }

        // Store using encrypted storage
        self.encrypted_storage
            .store(&scan.id, scan)
            .map_err(|e| DiagError::storage("save_encrypted_scan", e.to_string()))?;
        println!("Successfully saved encrypted scan {}", scan.id);

        // The record is on disk, so the scan is in History whatever happens
        // next. The index and the trim are housekeeping that the next listing
        // or save repeats from the directory; reporting their failure as a
        // failed save would disown a scan that is there.
        if let Err(error) = self.upsert_summary(Self::summary_for(scan), true) {
            println!("Warning: Failed to index saved scan '{}': {error}", scan.id);
        }
        if let Err(error) = self.cleanup_old_scans() {
            println!(
                "Warning: Failed to trim old scans after saving '{}': {error}",
                scan.id
            );
        }
        Ok(if self.encrypted_storage.exists(&scan.id) {
            SaveOutcome::Stored
        } else {
            SaveOutcome::NotRetained
        })
    }

    pub fn load_scan(&self, scan_id: &str) -> Result<ScanRecord, String> {
        self.read_scan(scan_id).map_err(|(_, error)| error)
    }

    /// The error also says whether the file itself could not be read. That
    /// can pass by itself, unlike damaged or foreign contents.
    fn read_scan(&self, scan_id: &str) -> Result<ScanRecord, (bool, String)> {
        if !self.encrypted_storage.exists(scan_id) {
            return Err((
                false,
                DiagError::storage("load_scan", format!("Encrypted scan '{scan_id}' not found"))
                    .into(),
            ));
        }

        println!("Loading encrypted scan {scan_id}");

        let scan: ScanRecord = self.encrypted_storage.load(scan_id).map_err(|e| {
            (
                e.downcast_ref::<crate::encrypted_storage::ReadInterrupted>()
                    .is_some(),
                DiagError::storage("load_encrypted_scan", e.to_string()).into(),
            )
        })?;

        // Validate loaded scan
        if scan.id != scan_id {
            return Err((
                false,
                DiagError::SessionMismatch {
                    expected: scan_id.to_string(),
                    actual: scan.id.clone(),
                }
                .into(),
            ));
        }

        Ok(scan)
    }

    /// Update the small, evolving session in its original DPAPI envelope.
    /// The worker serializes this with label/tag changes and history clearing.
    /// Never recreate a cleared/expired scan or replace the original results.
    pub fn update_case(&self, case: wfdiag_native_issues::guidance::Case) -> Result<(), String> {
        if !(self.retention_provider)().0 {
            return Ok(());
        }
        let mut scan = self.load_scan(&case.session_id)?;
        if scan.timestamp != case.at {
            return Err("The saved session changed. Refresh History before editing it.".into());
        }
        scan.case = Some(Box::new(case));
        self.encrypted_storage
            .store(&scan.id, &scan)
            .map_err(|e| e.to_string())?;
        // As with labels and tags, the rewrite changes the stamp. Keeping
        // the row current saves a second full decryption on the next list.
        self.index_edit(&scan);
        Ok(())
    }

    fn original_case(scan: ScanRecord) -> Case {
        let ctx = DetectCtx {
            results: &scan.results,
            now: scan.timestamp,
            temp_file_count: None,
            parsed_cache: std::cell::RefCell::default(),
        };
        let issues = detect_all_with(&ctx, &|_| None);
        // A record that has its own session says which guide it was. Only an
        // older record without one is read by the tag the app wrote.
        let symptom = match &scan.case {
            Some(case) => case.symptom,
            None => wfdiag_native_issues::guidance::GUIDES
                .iter()
                .find(|g| scan.tags.iter().any(|tag| tag == g.label))
                .map(|g| g.symptom),
        };
        let mut case = Case::new(
            scan.id,
            scan.timestamp,
            symptom,
            &issues,
            Insights::collect(&ctx),
        );
        case.insights.measurements.scope =
            wfdiag_native_issues::guidance::inspect::Scope::new(&scan.computer_name, scan.is_admin);
        if scan.tags.iter().any(|t| t == "WindowsForum checklist") {
            case.checklist = scan.results.keys().cloned().collect();
            case.checklist.sort();
        }
        case.full = scan.tags.iter().any(|t| t == "Full Scan");
        case
    }

    /// Read, replace or forget the single encrypted reference on the history worker.
    /// Resolve its target against current retention every time. Never keep a
    /// second copy of the task outputs, and never recreate a removed scan.
    pub fn known_good(&self, action: KnownGood) -> Result<Option<Case>, String> {
        let store = &self.encrypted_storage;
        if action == KnownGood::Clear {
            store
                .delete_internal(KNOWN_GOOD_ID)
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        let (retain, limit) = (self.retention_provider)();
        if !retain {
            return Ok(None);
        }
        let choosing = matches!(action, KnownGood::Choose(_));
        let id = if let KnownGood::Choose(id) = action {
            id
        } else {
            if !store.exists_internal(KNOWN_GOOD_ID) {
                return Ok(None);
            }
            store
                .load_internal::<String>(KNOWN_GOOD_ID)
                .map_err(|e| e.to_string())?
        };
        let listed = self.list_scans()?;
        if store.exists(&id) && !listed.iter().any(|row| row.id == id) {
            return Err("The reference could not be opened. Verify saved scans with the Windows account that saved it.".into());
        }
        if !store.exists(&id)
            || !listed
                .iter()
                .take(effective_history_limit(limit))
                .any(|scan| scan.id == id)
        {
            if choosing {
                return Err("Choose a scan that is still in your history.".into());
            }
            store
                .delete_internal(KNOWN_GOOD_ID)
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        let case = Self::original_case(self.load_scan(&id)?);
        if choosing {
            if !case.has_reference_readings() {
                return Err(
                    "This scan has no comparable measurements. Choose another scan.".into(),
                );
            }
            store
                .store_internal(KNOWN_GOOD_ID, &id)
                .map_err(|e| e.to_string())?;
        }
        Ok(Some(case))
    }

    /// Summaries only. Work is bounded and kept off the host thread.
    pub fn recent_cases(&self) -> Result<Vec<wfdiag_native_issues::guidance::Case>, String> {
        if !(self.retention_provider)().0 {
            return Ok(Vec::new());
        }
        let mut recent = Vec::new();
        for row in self.list_scans()?.into_iter().take(12) {
            let Ok(scan) = self.load_scan(&row.id) else {
                continue;
            };
            recent.push(Self::stored_case(scan));
        }
        Ok(recent)
    }

    fn stored_case(mut scan: ScanRecord) -> Case {
        if let Some(mut case) = scan.case.take().filter(|c| c.session_id == scan.id) {
            let ctx = DetectCtx {
                results: &scan.results,
                now: scan.timestamp,
                temp_file_count: None,
                parsed_cache: std::cell::RefCell::default(),
            };
            case.recover_image_evidence(&ctx);
            case.restore_inspection(&ctx, &scan.computer_name, scan.is_admin);
            *case
        } else {
            Self::original_case(scan)
        }
    }

    fn recover_case(
        &self,
        target: Option<&(String, Timestamp)>,
        rows: &[IndexedScan],
        unreadable: &[UnreadableScan],
    ) -> CaseRecovery {
        let Some((id, at)) = target else {
            return CaseRecovery::NoMatch;
        };
        if !(self.retention_provider)().0 {
            return CaseRecovery::NoMatch;
        }
        if unreadable.iter().any(|entry| &entry.id == id) {
            return CaseRecovery::Unavailable;
        }
        if !rows
            .iter()
            .any(|r| &r.summary.id == id && r.summary.timestamp == *at)
        {
            return CaseRecovery::NoMatch;
        }
        match self.load_scan(id) {
            Ok(scan) if scan.timestamp == *at => {
                CaseRecovery::Recovered(Arc::new(Self::stored_case(scan)))
            }
            Ok(_) => CaseRecovery::NoMatch,
            Err(_) => CaseRecovery::Unavailable,
        }
    }

    pub(crate) fn inventory_with_case(
        &self,
        verify: Option<&Verification>,
        target: Option<&(String, Timestamp)>,
    ) -> Result<Option<HistoryInventory>, String> {
        Ok(self
            .read_index(verify)?
            .map(|(rows, unreadable)| HistoryInventory {
                recovery: self.recover_case(target, &rows, &unreadable),
                unreadable: unreadable.len(),
                summaries: rows.into_iter().map(|row| row.summary).collect(),
            }))
    }

    pub fn list_scans(&self) -> Result<Vec<ScanSummary>, String> {
        self.inventory().map(|view| view.summaries)
    }

    /// List accessible scans and count unavailable scans from the same read.
    pub fn inventory(&self) -> Result<HistoryInventory, String> {
        self.inventory_with_case(None, None)?
            .ok_or_else(|| "History reading was interrupted.".into())
    }

    // Called only for an enumerated file or a successfully stored scan ID.
    fn file_stamp(&self, id: &str) -> Option<FileStamp> {
        let info = fs::metadata(self.storage_dir.join(format!("{id}.enc"))).ok()?;
        Some(FileStamp {
            bytes: info.len(),
            modified: info
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?,
        })
    }

    /// Bypass the per-file cache once, preserving all scan envelopes.
    /// Returning None means cancellation won before the index replacement.
    pub fn verify(&self, verification: &Verification) -> Result<Option<HistoryInventory>, String> {
        self.inventory_with_case(Some(verification), None)
    }

    fn indexed_scans(&self) -> Result<ScanIndex, String> {
        self.read_index(None)?
            .ok_or_else(|| "History reading was interrupted.".into())
    }

    fn read_index(&self, verify: Option<&Verification>) -> Result<Option<ScanIndex>, String> {
        let cancelled = || verify.is_some_and(Verification::stopped);
        if cancelled() {
            return Ok(None);
        }
        let mut stored: std::collections::BTreeSet<String> = self
            .encrypted_storage
            .list_files()
            .map_err(|e| DiagError::storage("list_scans", e.to_string()))?
            .into_iter()
            .filter(|id| id != SUMMARY_INDEX_ID && id != UNREADABLE_INDEX_ID && id != KNOWN_GOOD_ID)
            .collect();
        let cached = self
            .encrypted_storage
            .load_internal::<Vec<IndexedScan>>(SUMMARY_INDEX_ID);
        let unavailable = self
            .encrypted_storage
            .load_internal::<Vec<UnreadableScan>>(UNREADABLE_INDEX_ID);
        let mut changed = verify.is_some() || cached.is_err() || unavailable.is_err();
        let mut rows = Vec::new();
        let mut unreadable = Vec::new();
        // Consume each ID once. Keep the previous order for same-second
        // scans even if another entry is damaged, replaced or restored.
        for row in cached.unwrap_or_default() {
            if cancelled() {
                return Ok(None);
            }
            let id = &row.summary.id;
            if !stored.remove(id) {
                changed = true;
                continue;
            }
            let stamp = self.file_stamp(id);
            if verify.is_none() && row.classified && stamp.is_some() && stamp == row.stamp {
                rows.push(row);
            } else {
                changed = true;
                self.index_one(id, stamp, &mut rows, &mut unreadable);
            }
        }
        for item in unavailable.unwrap_or_default() {
            if cancelled() {
                return Ok(None);
            }
            if !stored.remove(&item.id) {
                changed = true;
                continue;
            }
            let stamp = self.file_stamp(&item.id);
            if verify.is_none() && stamp.is_some() && stamp == item.stamp {
                unreadable.push(item);
            } else {
                let readable = rows.len();
                self.index_one(&item.id, stamp, &mut rows, &mut unreadable);
                // A file that still cannot be read leaves the same entry, so
                // retrying it on every listing rewrites nothing.
                changed |= rows.len() != readable
                    || unreadable
                        .last()
                        .is_none_or(|entry| entry.stamp != item.stamp);
            }
        }
        for id in stored {
            if cancelled() {
                return Ok(None);
            }
            changed = true;
            self.index_one(&id, self.file_stamp(&id), &mut rows, &mut unreadable);
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.summary.timestamp));
        if verify.is_some_and(|token| !token.claim(Verification::COMMITTING)) {
            return Ok(None);
        }
        if changed {
            self.encrypted_storage
                .store_internal(SUMMARY_INDEX_ID, &rows)
                .map_err(|e| DiagError::storage("write_summary_index", e.to_string()))?;
            self.encrypted_storage
                .store_internal(UNREADABLE_INDEX_ID, &unreadable)
                .map_err(|e| DiagError::storage("write_unreadable_index", e.to_string()))?;
        }
        Ok(Some((rows, unreadable)))
    }

    fn index_one(
        &self,
        id: &str,
        stamp: Option<FileStamp>,
        rows: &mut Vec<IndexedScan>,
        unreadable: &mut Vec<UnreadableScan>,
    ) {
        match self.read_scan(id) {
            Ok(scan) => rows.push(IndexedScan {
                classified: true,
                summary: Self::summary_for(&scan),
                stamp,
            }),
            // A file that could not be read at all is tried again on the next
            // listing: an entry without a stamp never matches the file.
            Err((interrupted, _)) => unreadable.push(UnreadableScan {
                id: id.to_owned(),
                stamp: stamp.filter(|_| !interrupted),
            }),
        }
    }

    fn upsert_summary(&self, summary: ScanSummary, new_scan: bool) -> Result<(), String> {
        let mut rows = match self
            .encrypted_storage
            .load_internal::<Vec<IndexedScan>>(SUMMARY_INDEX_ID)
        {
            Ok(rows) => rows,
            // Only an index that is not there starts empty. One that is there
            // but could not be read still lists every other scan: a single
            // row written over it would make the next listing read them all
            // again. Left alone, that listing adds this scan from its record.
            Err(_) if self.encrypted_storage.exists_internal(SUMMARY_INDEX_ID) => return Ok(()),
            Err(_) => Vec::new(),
        };
        let row = IndexedScan {
            classified: true,
            stamp: self.file_stamp(&summary.id),
            summary,
        };
        if new_scan {
            rows.retain(|old| old.summary.id != row.summary.id);
            rows.insert(0, row);
        } else if let Some(old) = rows.iter_mut().find(|old| old.summary.id == row.summary.id) {
            *old = row;
        } else {
            rows.push(row);
        }
        rows.sort_by_key(|item| std::cmp::Reverse(item.summary.timestamp));
        self.encrypted_storage
            .store_internal(SUMMARY_INDEX_ID, &rows)
            .map_err(|e| DiagError::storage("write_summary_index", e.to_string()).into())
    }

    pub fn compare_scans(
        &self,
        current_id: &str,
        previous_id: &str,
    ) -> Result<ComparisonResult, String> {
        println!("Comparing scans: '{current_id}' vs '{previous_id}'");

        if current_id == previous_id {
            return Err(
                DiagError::storage("compare_scans", "Cannot compare scan with itself").into(),
            );
        }

        // Load both scans
        let current = self.load_scan(current_id)?;
        let previous = self.load_scan(previous_id)?;

        println!("Loaded current scan: {} results", current.results.len());
        println!("Loaded previous scan: {} results", previous.results.len());

        let tasks = (self.task_catalog_provider)();
        Ok(Self::compute_comparison_with_catalog(
            &current, &previous, &tasks,
        ))
    }

    pub fn compare_scans_summary(
        &self,
        current_id: &str,
        previous_id: &str,
    ) -> Result<ComparisonSummary, String> {
        if current_id == previous_id {
            return Err(DiagError::storage(
                "compare_scans_summary",
                "Cannot compare scan with itself",
            )
            .into());
        }
        let current = self.load_scan(current_id)?;
        let previous = self.load_scan(previous_id)?;
        let tasks = (self.task_catalog_provider)();
        Ok(Self::compute_comparison_summary_with_catalog(
            &current, &previous, &tasks,
        ))
    }

    /// Compare a live current scan with the newest stored scan other than the
    /// current one (scan ids are unique per run, so this is the automatic
    /// "previous run" baseline).
    ///
    /// Report generation can run when history retention is disabled or before
    /// the current scan has been persisted, so the current record is supplied
    /// directly. An unreadable automatic baseline is treated as no baseline,
    /// matching the report service's established Tauri behavior.
    // The shells hold the live scan as a shared `Arc`; taking it by value keeps
    // every call site clone-free and is part of the shipped signature.
    #[allow(clippy::needless_pass_by_value)]
    pub fn compare_current_to_latest_stored(
        &self,
        current: std::sync::Arc<ScanRecord>,
    ) -> Result<Option<ComparisonResult>, String> {
        // This is an implicit baseline: history index/storage failures must
        // not prevent a report from being generated. The Tauri report path
        // has always treated an unreadable automatic baseline as no
        // comparison (only an explicitly selected id is a hard error).
        let previous_id = self.list_scans().ok().and_then(|summaries| {
            summaries
                .into_iter()
                .map(|summary| summary.id)
                .find(|id| *id != current.id)
        });
        let Some(previous_id) = previous_id else {
            return Ok(None);
        };
        let Ok(previous) = self.load_scan(&previous_id) else {
            return Ok(None);
        };
        let tasks = (self.task_catalog_provider)();
        Ok(Some(Self::compute_comparison_with_catalog(
            &current, &previous, &tasks,
        )))
    }

    pub fn scan_task_diff(
        &self,
        current_id: &str,
        previous_id: &str,
        task_id: &str,
    ) -> Result<TaskDiffDetail, String> {
        if current_id == previous_id {
            return Err(
                DiagError::storage("scan_task_diff", "Cannot compare scan with itself").into(),
            );
        }
        // Only one task is opened. Free the rest of each scan immediately
        // and transfer its output into the reply without another large copy.
        let take = |id: &str, side: &str| -> Result<TaskResult, String> {
            self.load_scan(id)?.results.remove(task_id).ok_or_else(|| {
                DiagError::storage(
                    "scan_task_diff",
                    format!("Task '{task_id}' is not present in the {side} scan"),
                )
                .to_string()
            })
        };
        let current = take(current_id, "current")?;
        let previous = take(previous_id, "previous")?;
        Ok(TaskDiffDetail {
            current_error: collection_error(task_id, &current).map(str::to_owned),
            previous_error: collection_error(task_id, &previous).map(str::to_owned),
            task_id: task_id.to_string(),
            current_output: Arc::unwrap_or_clone(current).output,
            previous_output: Arc::unwrap_or_clone(previous).output,
        })
    }

    /// Pure diff of two loaded scans (storage-free, so it is unit-testable).
    #[must_use]
    #[allow(clippy::needless_pass_by_value)]
    pub fn compute_comparison(current: ScanRecord, previous: ScanRecord) -> ComparisonResult {
        let all_tasks = crate::diagnostics::get_all_tasks();
        Self::compute_comparison_with_catalog(&current, &previous, &all_tasks)
    }

    /// Pure diff with injected diagnostic metadata. Native UI shells use this
    /// form so comparison labels come from the same task catalog as the
    /// executor driving their scans.
    #[must_use]
    pub fn compute_comparison_with_catalog(
        current: &ScanRecord,
        previous: &ScanRecord,
        all_tasks: &[crate::diagnostics::DiagnosticTask],
    ) -> ComparisonResult {
        // Get task metadata for proper names and categories
        let task_map: HashMap<&str, &crate::diagnostics::DiagnosticTask> =
            all_tasks.iter().map(|t| (t.id.as_str(), t)).collect();

        let mut new_failures = Vec::new();
        let mut new_successes = Vec::new();
        let mut status_unchanged = Vec::new();

        for (task_id, current_result) in &current.results {
            let Some(previous_result) = previous.results.get(task_id) else {
                continue;
            };

            let task_info = task_map.get(task_id.as_str());
            let task_name = task_info.map_or_else(|| task_id.clone(), |t| t.name.clone());
            let category = task_info.map_or_else(|| "Unknown".to_string(), |t| t.category.clone());

            let output_changed = result_changed(task_id, current_result, previous_result);

            let change = TaskChange {
                task_id: task_id.clone(),
                task_name,
                category,
                current_success: current_result.collected_for(task_id),
                previous_success: previous_result.collected_for(task_id),
                current_output: current_result.output.clone(),
                previous_output: previous_result.output.clone(),
                output_changed,
            };

            if change.current_success == change.previous_success {
                status_unchanged.push(change);
            } else if change.current_success {
                new_successes.push(change);
            } else {
                new_failures.push(change);
            }
        }

        let total_changes = new_failures.len()
            + new_successes.len()
            + status_unchanged.iter().filter(|c| c.output_changed).count();

        ComparisonResult {
            current_scan: Self::summary_for(current),
            previous_scan: Self::summary_for(previous),
            total_changes,
            new_failures,
            new_successes,
            status_unchanged,
        }
    }

    #[must_use]
    pub fn compute_comparison_summary_with_catalog(
        current: &ScanRecord,
        previous: &ScanRecord,
        all_tasks: &[crate::diagnostics::DiagnosticTask],
    ) -> ComparisonSummary {
        let task_map: HashMap<&str, &crate::diagnostics::DiagnosticTask> =
            all_tasks.iter().map(|t| (t.id.as_str(), t)).collect();

        let mut new_failures = Vec::new();
        let mut new_successes = Vec::new();
        let mut status_unchanged = Vec::new();

        for (task_id, current_result) in &current.results {
            let Some(previous_result) = previous.results.get(task_id) else {
                continue;
            };

            let task_info = task_map.get(task_id.as_str());
            let task_name = task_info.map_or_else(|| task_id.clone(), |t| t.name.clone());
            let category = task_info.map_or_else(|| "Unknown".to_string(), |t| t.category.clone());

            let (output_changed, changed_fields) =
                summary_change(task_id, current_result, previous_result);
            let summary = TaskChangeSummary {
                changed_fields,
                task_id: task_id.clone(),
                task_name,
                category,
                current_success: current_result.collected_for(task_id),
                previous_success: previous_result.collected_for(task_id),
                output_changed,
            };

            if summary.current_success == summary.previous_success {
                status_unchanged.push(summary);
            } else if summary.current_success {
                new_successes.push(summary);
            } else {
                new_failures.push(summary);
            }
        }

        let total_changes = new_failures.len()
            + new_successes.len()
            + status_unchanged.iter().filter(|c| c.output_changed).count();

        let mut readings = Vec::new();
        if !current.computer_name.trim().is_empty()
            && !current.computer_name.eq_ignore_ascii_case("unknown")
            && current
                .computer_name
                .eq_ignore_ascii_case(&previous.computer_name)
        {
            for id in [
                "logical_disk",
                "performance",
                "battery_report",
                "startup_command",
            ]
            .into_iter()
            .chain(
                wfdiag_native_issues::guidance::inspect::SPECS
                    .iter()
                    .filter(|spec| {
                        spec.change
                            && spec.id != "startup_command"
                            && current.is_admin == previous.is_admin
                    })
                    .map(|spec| spec.id),
            ) {
                if let Some((old, new)) = previous.results.get(id).zip(current.results.get(id))
                    && old.collected_for(id)
                    && new.collected_for(id)
                    && old.output != new.output
                {
                    readings.extend(wfdiag_native_issues::guidance::facts::comparison(
                        id,
                        &old.output,
                        &new.output,
                    ));
                }
            }
        }
        ComparisonSummary {
            readings,
            current_scan: Self::summary_for(current),
            previous_scan: Self::summary_for(previous),
            total_changes,
            new_failures,
            new_successes,
            status_unchanged,
        }
    }

    /// Compare two outputs intelligently, parsing JSON when possible
    #[cfg(test)]
    fn outputs_are_equivalent(output1: &str, output2: &str) -> bool {
        Self::outputs_are_equivalent_for_task("", output1, output2)
    }

    fn outputs_are_equivalent_for_task(task_id: &str, output1: &str, output2: &str) -> bool {
        // First, try quick string comparison
        if output1 == output2 {
            return true;
        }

        // These snapshots are intentionally volatile and do not represent
        // configuration drift. Their pass/fail transition remains visible,
        // but comparing every sampled value produces noise rather than signal.
        if matches!(task_id, "processes" | "performance") {
            return true;
        }

        // Deferred-file-operation counts are volatile housekeeping, not a
        // restart-state transition. Track only the authoritative requirement
        // and its recognized Windows source markers.
        if task_id == "pending_reboot"
            && let (Some(current), Some(previous)) = (
                Self::pending_reboot_comparison_key(output1),
                Self::pending_reboot_comparison_key(output2),
            )
        {
            return current == previous;
        }

        if task_id == "hosts_file"
            && let Some(diffs) = crate::hosts::differences(output1, output2, 0)
        {
            return diffs.total() == 0;
        }

        // Try to parse both as JSON for deep comparison
        if let (Some(json1), Some(json2)) = (
            comparable_json(task_id, output1),
            comparable_json(task_id, output2),
        ) {
            // Compare parsed JSON objects
            Self::json_values_equal(&json1, &json2)
        } else {
            // Not JSON or parsing failed, fall back to string comparison
            // Normalize whitespace and compare
            let normalized1 = output1.trim().replace("\r\n", "\n");
            let normalized2 = output2.trim().replace("\r\n", "\n");
            normalized1 == normalized2
        }
    }

    fn pending_reboot_comparison_key(output: &str) -> Option<(bool, Vec<String>)> {
        let value = serde_json::from_str::<serde_json::Value>(output).ok()?;
        let object = value.as_object()?;
        let explicit = match object.get("restart_required") {
            Some(value) => Some(value.as_bool()?),
            None => None,
        };
        let pending = match object.get("pending") {
            Some(value) => Some(value.as_bool()?),
            None => None,
        };
        if explicit.is_none() && pending.is_none() {
            return None;
        }
        let mut reasons = Vec::new();
        for reason in object.get("reasons")?.as_array()? {
            let reason = reason.as_str()?;
            match reason {
                "component_based_servicing" | "windows_update" => {
                    reasons.push(reason.to_string());
                }
                "pending_file_rename" | "pending_file_operations" => {}
                _ => return None,
            }
        }
        reasons.sort_unstable();
        reasons.dedup();
        let required = explicit.unwrap_or_else(|| pending == Some(true) && !reasons.is_empty());
        Some((required, reasons))
    }

    /// Deep comparison of JSON values, ignoring formatting and key order
    fn json_values_equal(val1: &serde_json::Value, val2: &serde_json::Value) -> bool {
        use serde_json::Value;

        match (val1, val2) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => {
                wfdiag_native_projection::json_diff::stored_numbers_equal(a, b)
            }
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => {
                fn keyed(items: &[Value]) -> Option<std::collections::BTreeMap<String, &Value>> {
                    let mut map = std::collections::BTreeMap::new();
                    for item in items {
                        let identity = ScanStorage::json_identity(item)?;
                        if map.insert(identity, item).is_some() {
                            return None;
                        }
                    }
                    Some(map)
                }

                if a.len() != b.len() {
                    return false;
                }

                // WMI does not guarantee row order. When rows expose a stable
                // identity, compare them as a keyed set instead of positionally.
                if let (Some(left), Some(right)) = (keyed(a), keyed(b)) {
                    if left.keys().ne(right.keys()) {
                        return false;
                    }
                    return left.iter().all(|(identity, left_value)| {
                        right.get(identity).is_some_and(|right_value| {
                            Self::json_values_equal(left_value, right_value)
                        })
                    });
                }

                a.iter()
                    .zip(b.iter())
                    .all(|(left, right)| Self::json_values_equal(left, right))
            }
            (Value::Object(a), Value::Object(b)) => {
                if a.len() != b.len() {
                    return false;
                }
                // Compare all keys and values
                for (key, val1) in a {
                    match b.get(key) {
                        Some(val2) => {
                            if !Self::json_values_equal(val1, val2) {
                                return false;
                            }
                        }
                        None => return false,
                    }
                }
                true
            }
            _ => false, // Different types
        }
    }

    fn json_identity(value: &serde_json::Value) -> Option<String> {
        const IDENTITY_KEYS: &[&str] = &[
            "id",
            "deviceid",
            "device_id",
            "pnpdeviceid",
            "guid",
            "name",
            "displayname",
            "display_name",
            "caption",
            "driveletter",
            "mount_point",
            "pid",
        ];

        let object = value.as_object()?;
        for wanted in IDENTITY_KEYS {
            if let Some((key, value)) = object
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
            {
                let rendered = match value {
                    serde_json::Value::String(value) => value.clone(),
                    serde_json::Value::Number(value) => value.to_string(),
                    _ => continue,
                };
                if !rendered.is_empty() {
                    return Some(format!("{}={}", key.to_ascii_lowercase(), rendered));
                }
            }
        }
        None
    }

    /// Replace the person's tags on a stored scan. The tags that say what kind
    /// of scan this was (`Full Scan`, `WindowsForum checklist`, and the guide's
    /// name on a record without its own session) are facts the
    /// app wrote and later reads back as evidence about the scan's coverage,
    /// so they are kept as they are and cannot be added by typing them.
    /// User labels are stored independently by `update_label`.
    pub fn update_tags(&self, scan_id: &str, tags: Vec<String>) -> Result<(), String> {
        let mut scan = self.load_scan(scan_id)?;
        let has_session = scan.case.is_some();
        let is_kind = |tag: &str| {
            let same = |kind: &str| kind.eq_ignore_ascii_case(tag.trim());
            SCAN_KIND_TAGS.iter().any(|kind| same(kind))
                || (!has_session
                    && wfdiag_native_issues::guidance::GUIDES
                        .iter()
                        .any(|guide| same(guide.label)))
        };
        let mut merged: Vec<String> = scan
            .tags
            .iter()
            .filter(|tag| is_kind(tag))
            .cloned()
            .collect();
        for tag in tags {
            let tag = tag.trim().to_string();
            if !tag.is_empty()
                && !is_kind(&tag)
                && !merged.iter().any(|have| have.eq_ignore_ascii_case(&tag))
            {
                merged.push(tag);
            }
        }
        scan.tags = merged;
        self.encrypted_storage
            .store(&scan.id, &scan)
            .map_err(|e| DiagError::storage("update_tags", e.to_string()))?;
        self.index_edit(&scan);
        Ok(())
    }

    pub fn update_label(&self, scan_id: &str, label: Option<String>) -> Result<(), String> {
        let mut scan = self.load_scan(scan_id)?;
        scan.label = label
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.encrypted_storage
            .store(&scan.id, &scan)
            .map_err(|e| DiagError::storage("update_label", e.to_string()))?;
        self.index_edit(&scan);
        Ok(())
    }

    /// Refresh the index row of a record that was just rewritten. The edit
    /// is already on disk, so a failure here is not a failed edit: the next
    /// listing sees that the file changed and reads it again.
    fn index_edit(&self, scan: &ScanRecord) {
        if let Err(error) = self.upsert_summary(Self::summary_for(scan), false) {
            println!(
                "Warning: Failed to index edited scan '{}': {error}",
                scan.id
            );
        }
    }

    /// Per-task failure counts over the newest `limit` scans, for trend
    /// badges ("failed in N of last M scans"). Only tasks that failed at
    /// least once are returned.
    pub fn task_failure_trends(&self, limit: usize) -> Result<Vec<TaskTrend>, String> {
        let summaries = self.list_scans()?; // newest first
        let mut failed: HashMap<String, usize> = HashMap::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut scans_used = 0usize;

        for summary in summaries.iter().take(limit) {
            let Ok(scan) = self.load_scan(&summary.id) else {
                continue; // corrupt/unreadable scans don't poison the trend
            };
            scans_used += 1;
            for (task_id, result) in &scan.results {
                *seen.entry(task_id.clone()).or_default() += 1;
                if !result.collected_for(task_id) {
                    *failed.entry(task_id.clone()).or_default() += 1;
                }
            }
        }

        let mut trends: Vec<TaskTrend> = failed
            .into_iter()
            .map(|(task_id, fail_count)| TaskTrend {
                seen_in: *seen.get(&task_id).unwrap_or(&fail_count),
                scans_considered: scans_used,
                failed: fail_count,
                task_id,
            })
            .collect();
        trends.sort_by(|a, b| b.failed.cmp(&a.failed).then(a.task_id.cmp(&b.task_id)));
        Ok(trends)
    }

    fn cleanup_old_scans(&self) -> Result<(), String> {
        let (summaries, _) = self.indexed_scans()?;
        let (_, configured_limit) = (self.retention_provider)();
        let max_scans = effective_history_limit(configured_limit);

        if summaries.len() > max_scans {
            println!(
                "Cleaning up old encrypted scans: {} total, keeping {}",
                summaries.len(),
                max_scans
            );

            // Remove oldest scans (summaries are already sorted newest first)
            let mut failed_deletions = Vec::new();
            for entry in summaries.iter().skip(max_scans) {
                let summary = &entry.summary;
                if let Err(e) = self.encrypted_storage.delete(&summary.id) {
                    println!(
                        "Warning: Failed to remove old encrypted scan '{}': {}",
                        summary.id, e
                    );
                    // Keep the summary visible so a later cleanup can retry;
                    // dropping it from the index would strand an encrypted
                    // file that users could no longer see or clear normally.
                    failed_deletions.push(entry.clone());
                } else {
                    println!("Removed old encrypted scan: {}", summary.id);
                }
            }

            let mut retained: Vec<IndexedScan> = summaries.into_iter().take(max_scans).collect();
            if self.encrypted_storage.exists_internal(KNOWN_GOOD_ID)
                && let Ok(id) = self
                    .encrypted_storage
                    .load_internal::<String>(KNOWN_GOOD_ID)
                && !retained.iter().any(|row| row.summary.id == id)
                && !self.encrypted_storage.exists(&id)
            {
                self.encrypted_storage
                    .delete_internal(KNOWN_GOOD_ID)
                    .map_err(|e| e.to_string())?;
            }
            retained.extend(failed_deletions);
            self.encrypted_storage
                .store_internal(SUMMARY_INDEX_ID, &retained)
                .map_err(|error| DiagError::storage("trim_summary_index", error.to_string()))?;
        }

        Ok(())
    }

    /// Delete exactly the reviewed entry. Like all history writes, this is
    /// serialized with case updates, labels, tags, saves and reference changes.
    pub fn delete_scan(&self, id: &str, at: Timestamp) -> Result<(), String> {
        // Validate the closed filename set and the encrypted payload identity
        // before touching either index or the selected reference.
        let original = self.load_scan(id)?;
        if original.timestamp != at {
            return Err("This session changed. Refresh History and review it again.".into());
        }
        let (mut rows, _) = self.indexed_scans()?;
        let Some(index) = rows
            .iter()
            .position(|row| row.summary.id == id && row.summary.timestamp == at)
        else {
            return Err("Select a saved session from History.".into());
        };
        let removed = rows.remove(index);
        let storage = &self.encrypted_storage;
        let is_reference = storage.exists_internal(KNOWN_GOOD_ID)
            && storage
                .load_internal::<String>(KNOWN_GOOD_ID)
                .is_ok_and(|chosen| chosen == id);
        // Write the smaller index first. Any interruption before unlinking
        // leaves the original file recoverable via the next directory reconciliation.
        storage
            .store_internal(SUMMARY_INDEX_ID, &rows)
            .map_err(|e| e.to_string())?;
        if is_reference {
            storage
                .delete_internal(KNOWN_GOOD_ID)
                .map_err(|e| e.to_string())?;
        }
        if let Err(error) = storage.delete(id) {
            rows.insert(index, removed);
            let _ = storage.store_internal(SUMMARY_INDEX_ID, &rows);
            if is_reference {
                let _ = storage.store_internal(KNOWN_GOOD_ID, &id);
            }
            return Err(error.to_string());
        }
        Ok(())
    }

    pub fn clear_history(&self) -> Result<(), String> {
        println!("Clearing all scan history...");

        // Get list of all scan files (returns filenames without .enc extension)
        let scan_files = self
            .encrypted_storage
            .list_files()
            .map_err(|e| format!("Failed to list scan files: {e}"))?;

        let mut deleted_count = 0;
        let mut failed_count = 0;

        // Delete each scan - list_files returns the base filename (without .enc)
        for scan_file in scan_files {
            match self.encrypted_storage.delete_listed(&scan_file) {
                Ok(()) => {
                    deleted_count += 1;
                    println!("Deleted scan: {scan_file}");
                }
                Err(e) => {
                    failed_count += 1;
                    println!("Warning: Failed to delete scan '{scan_file}': {e}");
                }
            }
        }

        failed_count += self.encrypted_storage.remove_staging_files();

        println!("Clear history completed: {deleted_count} deleted, {failed_count} failed");

        if failed_count > 0 {
            Err(DiagError::storage(
                "clear_history",
                format!("Cleared {deleted_count} scans, but {failed_count} failed to delete"),
            )
            .into())
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(success: bool, output: &str) -> TaskResult {
        crate::diagnostics::task_result(success, output.to_string(), 5)
    }

    fn scan(id: &str, results: Vec<(&str, TaskResult)>) -> ScanRecord {
        let results: HashMap<String, TaskResult> = results
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        let success_count = results.values().filter(|r| r.success).count();
        ScanRecord {
            case: None,
            id: id.to_string(),
            timestamp: Timestamp::from_iso_string("2026-06-12T10:00:00Z").unwrap(),
            computer_name: "TEST-PC".to_string(),
            os_version: "Windows 11".to_string(),
            is_admin: false,
            task_count: results.len(),
            success_count,
            failure_count: results.len() - success_count,
            duration_ms: 1000,
            label: None,
            tags: vec![],
            results,
        }
    }

    #[test]
    fn only_usable_readings_count_as_recoveries_in_both_comparison_paths() {
        let task = "dism_health";
        let failed = scan("failed", vec![(task, result(false, "timeout"))]);
        let unknown = scan(
            "unknown",
            vec![(task, result(true, r#"{"status":"Unknown"}"#))],
        );
        let healthy = scan(
            "healthy",
            vec![(task, result(true, r#"{"status":"Healthy"}"#))],
        );
        for (old, new, regressed, recovered) in [
            (&failed, &unknown, 0, 0),
            (&unknown, &failed, 0, 0),
            (&healthy, &unknown, 1, 0),
            (&unknown, &healthy, 0, 1),
        ] {
            let full = ScanStorage::compute_comparison_with_catalog(new, old, &[]);
            let summary = ScanStorage::compute_comparison_summary_with_catalog(new, old, &[]);
            assert_eq!(
                (full.new_failures.len(), full.new_successes.len()),
                (regressed, recovered)
            );
            assert_eq!(
                (summary.new_failures.len(), summary.new_successes.len()),
                (regressed, recovered)
            );
            assert_eq!((full.total_changes, summary.total_changes), (1, 1));
            assert_eq!(
                summary.current_scan.success_count,
                usize::from(new.id == "healthy")
            );
        }
        assert!(
            unknown.results[task].success,
            "keep the raw command outcome"
        );
        let (dir, storage) = index_fixture("classification", 30);
        storage.save_scan(&unknown).unwrap();
        let mut old = storage
            .encrypted_storage
            .load_internal::<Vec<IndexedScan>>(SUMMARY_INDEX_ID)
            .unwrap();
        old[0].classified = false;
        old[0].summary.success_count = 1;
        storage
            .encrypted_storage
            .store_internal(SUMMARY_INDEX_ID, &old)
            .unwrap();
        let refreshed = storage.list_scans().unwrap();
        assert_eq!(refreshed[0].success_count, 0);
        assert_eq!(refreshed[0].failure_count, 1);
        assert_eq!(storage.task_failure_trends(1).unwrap()[0].failed, 1);
        storage.save_scan(&healthy).unwrap();
        let detail = storage.scan_task_diff("healthy", "unknown", task).unwrap();
        assert!(detail.previous_text().contains("Inconclusive"));
        assert_eq!(detail.current_text(), healthy.results[task].output);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn repeated_errors_and_partial_output_keep_their_meaning() {
        let failed = |reason: &str| {
            let mut r = result(false, r#"{"partial":1}"#);
            Arc::make_mut(&mut r).error = Some(reason.to_string());
            r
        };
        let previous = scan("prev", vec![("os_info", failed("first error"))]);
        for (reason, count) in [(" first error\r\n", 0), ("new reason", 1)] {
            let current = scan("cur", vec![("os_info", failed(reason))]);
            let full = ScanStorage::compute_comparison_with_catalog(&current, &previous, &[]);
            let summary =
                ScanStorage::compute_comparison_summary_with_catalog(&current, &previous, &[]);
            assert_eq!(full.total_changes, count);
            assert_eq!(summary.total_changes, count);
            assert!(summary.status_unchanged[0].changed_fields.is_none());
            assert!(
                TaskChangeSummary::from(full.status_unchanged[0].clone())
                    .changed_fields
                    .is_none()
            );
            assert!(
                !serde_json::to_string(&full)
                    .unwrap()
                    .contains("first error")
            );
        }
        let detail = TaskDiffDetail {
            previous_error: Some("first error".into()),
            current_error: None,
            task_id: "os_info".into(),
            previous_output: r#"{"partial":1}"#.into(),
            current_output: r#"{"ok":true}"#.into(),
        };
        assert!(detail.differences().is_none());
        assert!(detail.previous_text().contains("first error"));
        assert!(detail.previous_text().contains("partial"));
        assert_eq!(detail.current_text(), detail.current_output);
        assert_eq!(
            detail_text("duplicate", Some("duplicate"))
                .matches("duplicate")
                .count(),
            1
        );
    }

    #[test]
    fn regression_lands_in_new_failures() {
        let current = scan("cur", vec![("os_info", result(false, "boom"))]);
        let previous = scan("prev", vec![("os_info", result(true, "fine"))]);
        let cmp = ScanStorage::compute_comparison(current, previous);
        assert_eq!(cmp.new_failures.len(), 1);
        assert_eq!(cmp.new_failures[0].task_id, "os_info");
        assert_eq!(cmp.new_successes.len(), 0);
        assert_eq!(cmp.total_changes, 1);
    }

    #[test]
    fn recovery_lands_in_new_successes() {
        let current = scan("cur", vec![("os_info", result(true, "fine"))]);
        let previous = scan("prev", vec![("os_info", result(false, "boom"))]);
        let cmp = ScanStorage::compute_comparison(current, previous);
        assert_eq!(cmp.new_successes.len(), 1);
        assert_eq!(cmp.new_failures.len(), 0);
        assert_eq!(cmp.total_changes, 1);
    }

    #[test]
    fn disk_comparison_ignores_collection_time_and_counts_only_actual_value_changes() {
        let old = r#"{"drive":"C:","elapsed_ms":55,"consumers":[{"id":"desktop","bytes":6},{"id":"downloads","bytes":1}]}"#;
        let previous = scan("previous", vec![("disk_usage", result(true, old))]);
        for (bytes, count) in [(1, 0), (8, 1)] {
            let raw=serde_json::json!({"drive":"C:","elapsed_ms":96,"measured_at":"2026-12-15T00:00:00Z","consumers":[{"id":"downloads","bytes":bytes},{"id":"desktop","bytes":6}]}).to_string();
            let current = scan("now", vec![("disk_usage", result(true, &raw))]);
            let full = ScanStorage::compute_comparison_with_catalog(&current, &previous, &[]);
            let summary =
                ScanStorage::compute_comparison_summary_with_catalog(&current, &previous, &[]);
            assert_eq!(full.total_changes, count);
            assert_eq!(summary.total_changes, count);
            assert_eq!(summary.status_unchanged[0].changed_fields, Some(count));
            assert_eq!(full.status_unchanged[0].current_output, raw);
            assert_eq!(
                TaskChangeSummary::from(full.status_unchanged[0].clone()).changed_fields,
                Some(count)
            );
        }
    }

    #[test]
    fn reordered_device_inventory_keeps_field_counts_aligned_with_the_matched_row() {
        let old = r#"[{"DeviceID":"A","v":1},{"DeviceID":"B","v":2}]"#;
        let new = r#"[{"DeviceID":"B","v":3},{"DeviceID":"A","v":1}]"#;
        let previous = scan("then", vec![("drivers_list", result(true, old))]);
        let current = scan("now", vec![("drivers_list", result(true, new))]);
        let summary =
            ScanStorage::compute_comparison_summary_with_catalog(&current, &previous, &[]);
        assert_eq!(summary.status_unchanged[0].changed_fields, Some(1));
        let view = TaskDiffDetail {
            current_error: None,
            previous_error: None,
            task_id: "drivers_list".into(),
            previous_output: old.into(),
            current_output: new.into(),
        };
        let changes = view.differences().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].old_value, Some(serde_json::json!(2)));
        assert_eq!(changes[0].new_value, Some(serde_json::json!(3)));
        assert_eq!(view.previous_output, old);
    }

    fn device_diff(previous: &str, current: &str) -> TaskDiffDetail {
        TaskDiffDetail {
            current_error: None,
            previous_error: None,
            task_id: "drivers_list".into(),
            previous_output: previous.into(),
            current_output: current.into(),
        }
    }

    #[test]
    fn an_inserted_row_is_one_addition_and_the_rows_after_it_stay_matched() {
        use wfdiag_native_projection::json_diff::JsonDifferenceKind;
        let old = r#"[{"DeviceID":"A","v":1},{"DeviceID":"B","v":2},{"DeviceID":"C","v":3}]"#;
        let new = r#"[{"DeviceID":"A","v":1},{"DeviceID":"X","v":9},{"DeviceID":"B","v":2},{"DeviceID":"C","v":3}]"#;
        let previous = scan("then", vec![("drivers_list", result(true, old))]);
        let current = scan("now", vec![("drivers_list", result(true, new))]);
        let summary =
            ScanStorage::compute_comparison_summary_with_catalog(&current, &previous, &[]);
        assert_eq!(summary.total_changes, 1);
        assert_eq!(summary.status_unchanged[0].changed_fields, Some(1));
        let row = serde_json::json!({"DeviceID":"X","v":9});
        let added = device_diff(old, new).differences().unwrap();
        assert_eq!(added.len(), 1, "{added:?}");
        assert_eq!(added[0].kind, JsonDifferenceKind::Added);
        assert_eq!(added[0].path, "[1]");
        assert_eq!(added[0].new_value.as_ref(), Some(&row));
        // The same row leaving is one removal, named by the place it had.
        let removed = device_diff(new, old).differences().unwrap();
        assert_eq!(removed.len(), 1, "{removed:?}");
        assert_eq!(removed[0].kind, JsonDifferenceKind::Removed);
        assert_eq!(removed[0].path, "[1]");
        assert_eq!(removed[0].old_value.as_ref(), Some(&row));
    }

    #[test]
    fn one_hosts_insertion_is_one_mapping_change_even_with_a_full_text_copy() {
        let make = |start: usize| {
            let entries: Vec<_> = (start..=1000)
                .map(|i| {
                    serde_json::json!({
                        "hostname":format!("host-{i}.test"), "ip":"0.0.0.0"
                    })
                })
                .collect();
            let content = (start..=1000)
                .map(|i| format!("0.0.0.0 host-{i}.test"))
                .collect::<Vec<_>>()
                .join("\n");
            serde_json::json!({"entries": entries,"path":"hosts","content":content}).to_string()
        };
        let before = make(1);
        let after = make(0);
        let old = scan("old", vec![("hosts_file", result(true, &before))]);
        let new = scan("new", vec![("hosts_file", result(true, &after))]);
        let summary = ScanStorage::compute_comparison_summary_with_catalog(&new, &old, &[]);
        assert_eq!(summary.status_unchanged[0].changed_fields, Some(1));
        let detail = TaskDiffDetail {
            task_id: "hosts_file".into(),
            ..device_diff(&before, &after)
        };
        let rows = detail.differences().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, JsonDifferenceKind::Added);
        assert_eq!(rows[0].path, "entries[0]");
        assert_eq!(
            rows[0].new_value.as_ref().unwrap()["hostname"],
            "host-0.test"
        );
    }

    #[test]
    fn rows_that_left_and_arrived_are_never_compared_with_each_other() {
        use wfdiag_native_projection::json_diff::JsonDifferenceKind::{Added, Modified, Removed};
        let old = r#"{"devices":[{"id":"a","v":1},{"id":"gone","v":2},{"id":"c","v":3}]}"#;
        let new = r#"{"devices":[{"id":"new","v":7},{"id":"c","v":4},{"id":"a","v":1}]}"#;
        let mut changes: Vec<_> = device_diff(old, new)
            .differences()
            .unwrap()
            .into_iter()
            .map(|change| (change.path, change.kind))
            .collect();
        changes.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            changes,
            [
                ("devices[0]".to_string(), Added),
                ("devices[1]".to_string(), Removed),
                ("devices[1].v".to_string(), Modified),
            ]
        );
        assert_eq!(changed_field_count(true, old, new), Some(3));
        // With no row in common nothing says which row became which, so the
        // rows are still compared by position and the changed field is named.
        let renamed = device_diff(
            r#"[{"Name":"one","v":1}]"#,
            r#"[{"Name":"two","v":1},{"Name":"three","v":1}]"#,
        )
        .differences()
        .unwrap();
        assert_eq!(renamed.len(), 2, "{renamed:?}");
        let named: Vec<_> = renamed.iter().map(|change| change.path.as_str()).collect();
        assert_eq!(named, ["[0].Name", "[1]"]);
        assert_eq!((renamed[0].kind, renamed[1].kind), (Modified, Added));
    }

    #[test]
    fn the_native_history_diff_keeps_integer_precision_and_collection_shapes() {
        let before = r#"{"samples":[{"bytes":9007199254740992}],"probe":[],"n":1}"#;
        let after = r#"{"samples":[{"bytes":9007199254740993}],"probe":{},"n":1.0}"#;
        let detail = TaskDiffDetail {
            previous_error: None,
            current_error: None,
            task_id: "disk".into(),
            previous_output: before.into(),
            current_output: after.into(),
        };
        assert_eq!(detail.differences().unwrap().len(), 2);
        assert_eq!(changed_field_count(true, before, after), Some(2));
    }

    #[test]
    fn ambiguous_device_rows_and_non_disk_timestamps_remain_visible() {
        let detail = TaskDiffDetail {
            current_error: None,
            previous_error: None,
            task_id: "other".into(),
            previous_output: r#"{"measured_at":1,"items":[{"id":1,"v":2},{"id":1,"v":3}]}"#.into(),
            current_output: r#"{"measured_at":2,"items":[{"id":1,"v":3},{"id":1,"v":2}]}"#.into(),
        };
        assert_eq!(detail.differences().unwrap().len(), 3);
        let only_time = TaskDiffDetail {
            current_error: None,
            previous_error: None,
            task_id: "disk_usage".into(),
            previous_output: r#"{"measured_at":1,"elapsed_ms":55,"bytes":5}"#.into(),
            current_output: r#"{"measured_at":2,"elapsed_ms":1,"bytes":5}"#.into(),
        };
        assert_eq!(only_time.differences().unwrap().len(), 0);
    }

    #[test]
    fn json_key_order_is_not_a_change() {
        let current = scan("cur", vec![("disk", result(true, r#"{"a": 1, "b": 2}"#))]);
        let previous = scan("prev", vec![("disk", result(true, r#"{"b": 2, "a": 1}"#))]);
        let cmp = ScanStorage::compute_comparison(current, previous);
        assert_eq!(cmp.total_changes, 0);
        assert_eq!(cmp.status_unchanged.len(), 1);
        assert!(!cmp.status_unchanged[0].output_changed);
    }

    #[test]
    fn real_output_change_is_counted() {
        let current = scan("cur", vec![("disk", result(true, r#"{"free": 10}"#))]);
        let previous = scan("prev", vec![("disk", result(true, r#"{"free": 90}"#))]);
        let cmp = ScanStorage::compute_comparison(current, previous);
        assert_eq!(cmp.total_changes, 1);
        assert!(cmp.status_unchanged[0].output_changed);
    }

    #[test]
    fn wmi_style_arrays_compare_by_stable_identity() {
        let current = scan(
            "cur",
            vec![(
                "services",
                result(
                    true,
                    r#"[{"Name":"Beta","State":"Running"},{"Name":"Alpha","State":"Stopped"}]"#,
                ),
            )],
        );
        let previous = scan(
            "prev",
            vec![(
                "services",
                result(
                    true,
                    r#"[{"Name":"Alpha","State":"Stopped"},{"Name":"Beta","State":"Running"}]"#,
                ),
            )],
        );
        let cmp = ScanStorage::compute_comparison(current, previous);
        assert_eq!(cmp.total_changes, 0);
    }

    #[test]
    fn volatile_performance_samples_do_not_create_drift() {
        let current = scan("cur", vec![("performance", result(true, r#"{"cpu":91}"#))]);
        let previous = scan("prev", vec![("performance", result(true, r#"{"cpu":2}"#))]);
        let cmp = ScanStorage::compute_comparison(current, previous);
        assert_eq!(cmp.total_changes, 0);
    }

    /// The three checks that carry live readings, shaped as their collectors
    /// write them. `minute` sets the clock and, with it, every other reading
    /// of the moment, the last restart included.
    fn machine_outputs(
        minute: u32,
        free: u64,
        load: u32,
        (build, memory, cpu): (&str, u64, &str),
    ) -> Vec<(&'static str, TaskResult)> {
        let os = serde_json::json!({
            "Caption": "Microsoft Windows 11 Pro",
            "BuildNumber": build,
            "CSName": "TEST-PC",
            "TotalVisibleMemorySize": 33_000_000_u64,
            "LastBootUpTime": format!("202612{minute:02}080000.500000+000"),
            "LocalDateTime": format!("2026121810{minute:02}00.000000+000"),
            "FreePhysicalMemory": free,
            "FreeVirtualMemory": free + 4_000_000,
            "FreeSpaceInPagingFiles": free / 2,
            "NumberOfProcesses": 180 + minute,
            "NumberOfUsers": 1 + minute % 2,
        });
        let system = serde_json::json!({
            "os_version": os,
            "computer_system": {"Model": "Test Model", "TotalPhysicalMemory": memory},
            "cpu_name": cpu,
        });
        let processor = serde_json::json!([{
            "DeviceID": "CPU0",
            "Name": cpu,
            "NumberOfCores": 8,
            "MaxClockSpeed": 3000,
            "LoadPercentage": load,
        }]);
        let rows = serde_json::json!([os]);
        vec![
            ("os_info", result(true, &rows.to_string())),
            ("systeminfo", result(true, &system.to_string())),
            ("processor", result(true, &processor.to_string())),
        ]
    }

    #[test]
    fn live_readings_of_an_unchanged_machine_are_not_reported_as_changes() {
        let machine = ("26100", 34_359_738_368, "Example CPU");
        let earlier = scan("earlier", machine_outputs(15, 9_000_000, 4, machine));
        let later = scan("later", machine_outputs(16, 7_500_000, 61, machine));
        let quiet = ScanStorage::compute_comparison_summary_with_catalog(&later, &earlier, &[]);
        assert_eq!(quiet.total_changes, 0, "{:?}", quiet.status_unchanged);
        assert_eq!(quiet.status_unchanged.len(), 3);
        for row in &quiet.status_unchanged {
            assert!(!row.output_changed, "{}", row.task_id);
            assert_eq!(row.changed_fields, Some(0), "{}", row.task_id);
        }
        let full = ScanStorage::compute_comparison_with_catalog(&later, &earlier, &[]);
        assert_eq!(full.total_changes, 0);
        for change in &full.status_unchanged {
            let detail = TaskDiffDetail {
                current_error: None,
                previous_error: None,
                task_id: change.task_id.clone(),
                previous_output: change.previous_output.clone(),
                current_output: change.current_output.clone(),
            };
            assert_eq!(detail.differences().unwrap().len(), 0, "{}", change.task_id);
        }
        // The saved outputs themselves keep every reading.
        assert!(
            later.results["os_info"]
                .output
                .contains("\"LocalDateTime\":\"20261218101600.000000+000\"")
        );
    }

    #[test]
    fn a_real_change_beside_the_live_readings_is_still_reported() {
        let earlier = scan(
            "earlier",
            machine_outputs(15, 9_000_000, 4, ("26100", 34_359_738_368, "Example CPU")),
        );
        let upgraded = scan(
            "upgraded",
            machine_outputs(17, 8_000_000, 9, ("26200", 68_719_476_736, "Another CPU")),
        );
        let real = ScanStorage::compute_comparison_summary_with_catalog(&upgraded, &earlier, &[]);
        assert_eq!(real.total_changes, 3);
        let fields = |task: &str| {
            let row = real.status_unchanged.iter().find(|row| row.task_id == task);
            row.unwrap().changed_fields
        };
        // Only the build, the memory size and the processor name are counted.
        assert_eq!(fields("os_info"), Some(1));
        assert_eq!(fields("systeminfo"), Some(3));
        assert_eq!(fields("processor"), Some(1));
        let build_only = scan(
            "build",
            machine_outputs(18, 5_000_000, 30, ("26200", 34_359_738_368, "Example CPU")),
        );
        // The operating system check and the system summary both carry it.
        let build =
            ScanStorage::compute_comparison_summary_with_catalog(&build_only, &earlier, &[]);
        assert_eq!(build.total_changes, 2);
        // The same field names mean nothing special in another check.
        assert!(!ScanStorage::outputs_are_equivalent_for_task(
            "services",
            r#"[{"Name":"one","LoadPercentage":1}]"#,
            r#"[{"Name":"one","LoadPercentage":2}]"#
        ));
    }

    #[test]
    fn deferred_file_operation_churn_does_not_create_restart_drift() {
        let previous = r#"{"pending":false,"restart_required":false,"reasons":[],"summary":"2 deferred operations","deferred_file_operations":{"pending":true,"operation_count":2}}"#;
        let current = r#"{"pending":false,"restart_required":false,"reasons":[],"summary":"48 deferred operations","deferred_file_operations":{"pending":true,"operation_count":48}}"#;
        assert!(ScanStorage::outputs_are_equivalent_for_task(
            "pending_reboot",
            previous,
            current
        ));
    }

    #[test]
    fn authoritative_restart_source_changes_remain_visible() {
        let clear = r#"{"pending":false,"restart_required":false,"reasons":[]}"#;
        let update = r#"{"pending":true,"restart_required":true,"reasons":["windows_update"]}"#;
        let servicing =
            r#"{"pending":true,"restart_required":true,"reasons":["component_based_servicing"]}"#;
        assert!(!ScanStorage::outputs_are_equivalent_for_task(
            "pending_reboot",
            clear,
            update
        ));
        assert!(!ScanStorage::outputs_are_equivalent_for_task(
            "pending_reboot",
            update,
            servicing
        ));
    }

    #[test]
    fn non_intersecting_tasks_are_skipped() {
        // A task present in only one scan is a selection difference, not a
        // regression — it must not inflate new_failures/total_changes
        let current = scan("cur", vec![("only_in_current", result(true, "x"))]);
        let previous = scan("prev", vec![("only_in_previous", result(true, "y"))]);
        let summary =
            ScanStorage::compute_comparison_summary_with_catalog(&current, &previous, &[]);
        assert_eq!(summary.shared_count(), 0);
        assert!(summary.coverage_text().starts_with("No checks in common"));
        let cmp = ScanStorage::compute_comparison(current, previous);
        assert_eq!(cmp.new_failures.len(), 0);
        assert_eq!(cmp.new_successes.len(), 0);
        assert_eq!(cmp.status_unchanged.len(), 0);
        assert_eq!(cmp.total_changes, 0);
    }

    #[test]
    fn selection_coverage_is_separate_from_changes_in_the_shared_checks() {
        let current = scan(
            "current",
            vec![
                ("shared", result(true, "x")),
                ("extra", result(true, "new")),
            ],
        );
        let previous = scan("previous", vec![("shared", result(true, "x"))]);
        let compare = |a, b| ScanStorage::compute_comparison_summary_with_catalog(a, b, &[]);
        let partial = compare(&current, &previous);
        assert_eq!(partial.shared_count(), 1);
        assert_eq!(partial.total_changes, 0);
        assert_eq!(
            partial.coverage_text(),
            "1 check compared · 1 only in latest · 0 only in earlier scan"
        );
        assert_eq!(
            compare(&previous, &previous).coverage_text(),
            "1 check compared"
        );
        let changed = scan(
            "changed",
            vec![
                ("shared", result(false, "error")),
                ("extra", result(true, "different")),
            ],
        );
        let full = compare(&changed, &current);
        assert_eq!(full.shared_count(), 2);
        assert_eq!(full.total_changes, 2);
        assert_eq!(full.coverage_text(), "2 checks compared");
    }

    #[test]
    fn outputs_equivalence_rules() {
        // CRLF / surrounding whitespace normalize away for non-JSON
        assert!(ScanStorage::outputs_are_equivalent("a\r\nb", "a\nb"));
        assert!(ScanStorage::outputs_are_equivalent(" x ", "x"));
        // Numeric representation differences inside JSON are equal as floats
        assert!(ScanStorage::outputs_are_equivalent(
            r#"{"v": 1.0}"#,
            r#"{"v": 1}"#
        ));
        // Genuinely different values are a change
        assert!(!ScanStorage::outputs_are_equivalent(
            r#"{"v": 1}"#,
            r#"{"v": 2}"#
        ));
        assert!(!ScanStorage::outputs_are_equivalent(
            r#"{"bytes": 9007199254740992}"#,
            r#"{"bytes": 9007199254740993}"#
        ));
        assert!(!ScanStorage::outputs_are_equivalent("abc", "abd"));
    }

    #[test]
    fn editing_tags_cannot_change_what_kind_of_scan_it_was() {
        let dir = std::env::temp_dir().join(format!(
            "wfdiag_tags_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let storage = ScanStorage::new_in(dir.clone(), || (true, 5), Vec::new).unwrap();
        let mut full = scan("full", vec![("os_info", result(true, "x"))]);
        full.tags = vec!["Full Scan".into(), "old".into()];
        let mut quick = scan("quick", vec![("os_info", result(true, "x"))]);
        quick.tags = vec!["Quick Scan".into()];
        storage.save_scan(&full).unwrap();
        storage.save_scan(&quick).unwrap();

        // Deleting the app's own tag, or typing one onto another scan, changes
        // nothing about the kind; the person's tags do change.
        storage
            .update_tags("full", vec!["baseline".into(), "kept".into()])
            .unwrap();
        storage
            .update_tags(
                "quick",
                vec![
                    " Full Scan ".into(),
                    "full scan".into(),
                    "WindowsForum checklist".into(),
                    "mine".into(),
                    "Mine".into(),
                    "  ".into(),
                ],
            )
            .unwrap();
        assert_eq!(
            storage.load_scan("full").unwrap().tags,
            ["Full Scan", "baseline", "kept"]
        );
        assert_eq!(storage.load_scan("quick").unwrap().tags, ["mine"]);

        // A guide's name is an ordinary tag on a scan that recorded its own
        // session. Only a record without one is read by it.
        let guide = &wfdiag_native_issues::guidance::GUIDES[0];
        let mut own = scan("own", vec![("os_info", result(true, "x"))]);
        own.case = Some(Box::new(ScanStorage::original_case(own.clone())));
        storage.save_scan(&own).unwrap();
        for id in ["own", "quick"] {
            storage.update_tags(id, vec![guide.label.into()]).unwrap();
        }
        let own = storage.load_scan("own").unwrap();
        assert_eq!(own.tags, [guide.label]);
        assert_eq!(ScanStorage::original_case(own).symptom, None);
        let quick = storage.load_scan("quick").unwrap();
        assert_eq!(ScanStorage::original_case(quick).symptom, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn case_updates_keep_the_original_data_labels_and_retention_boundary() {
        use wfdiag_native_issues::guidance::{Case, Insights, Symptom};
        let dir = std::env::temp_dir().join(format!(
            "wfdiag_case_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let storage = ScanStorage::new_in(dir.clone(), || (true, 2), Vec::new).unwrap();
        let original = scan("example", vec![("os_info", result(true, "ORIGINAL"))]);
        storage.save_scan(&original).unwrap();
        storage
            .update_tags("example", vec!["baseline".into()])
            .unwrap();
        storage
            .update_label("example", Some("Before repair".into()))
            .unwrap();
        let mut case = Case::new(
            "example".into(),
            original.timestamp,
            Some(Symptom::Crash),
            &[],
            Insights::default(),
        );
        case.note = "Unshared session note".into();
        storage.update_case(case.clone()).unwrap();
        storage
            .update_label("example", Some("Keep me".into()))
            .unwrap();
        let loaded = storage.load_scan("example").unwrap();
        assert_eq!(loaded.results["os_info"].output, "ORIGINAL");
        assert_eq!(loaded.tags, ["baseline"]);
        assert_eq!(loaded.label.as_deref(), Some("Keep me"));
        assert_eq!(loaded.case.as_deref(), Some(&case));
        assert_eq!(storage.recent_cases().unwrap(), [case.clone()]);
        #[cfg(windows)]
        {
            let bytes = std::fs::read(dir.join("example.enc")).unwrap();
            assert!(
                !bytes
                    .windows(case.note.len())
                    .any(|s| s == case.note.as_bytes())
            );
        }
        storage.clear_history().unwrap();
        assert!(storage.update_case(case).is_err());
        assert_eq!(storage.list_scans().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recovery_distinguishes_a_temporarily_unreadable_record_from_a_missing_one() {
        let (dir, storage) = index_fixture("recover_identity", 5);
        let original = scan("scan_target", vec![("os_info", result(true, "original"))]);
        let target = (original.id.clone(), original.timestamp);
        let recover = || {
            storage
                .inventory_with_case(None, Some(&target))
                .unwrap()
                .unwrap()
                .recovery
        };
        storage.save_scan(&original).unwrap();
        let file = dir.join("scan_target.enc");
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, b"unreadable").unwrap();
        assert!(matches!(recover(), CaseRecovery::Unavailable));
        fs::write(&file, bytes).unwrap();
        assert!(matches!(recover(), CaseRecovery::Recovered(_)));
        fs::write(dir.join("other.enc"), b"still unreadable").unwrap();
        fs::remove_file(&file).unwrap();
        assert!(matches!(recover(), CaseRecovery::NoMatch));
        let mut replacement = original.clone();
        replacement.timestamp = Timestamp::from_secs(original.timestamp.secs + 1);
        storage.save_scan(&replacement).unwrap();
        assert!(matches!(recover(), CaseRecovery::NoMatch));
        assert!(
            storage
                .update_case(ScanStorage::original_case(original))
                .is_err()
        );
        assert!(storage.load_scan(&target.0).unwrap().case.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_case_edit_refreshes_the_stamp_without_reordering_same_second_scans() {
        let (dir, storage) = index_fixture("note_stamp", 5);
        for id in ["scan_a", "scan_b"] {
            storage
                .save_scan(&scan(id, vec![("os_info", result(true, "original"))]))
                .unwrap();
        }
        let mut case = ScanStorage::original_case(storage.load_scan("scan_a").unwrap());
        case.note = "persisted".into();
        storage.update_case(case).unwrap();
        let index = storage
            .encrypted_storage
            .load_internal::<Vec<IndexedScan>>(SUMMARY_INDEX_ID)
            .unwrap();
        assert_eq!(index[1].summary.id, "scan_a");
        assert!(index[1].stamp.is_some());
        assert_eq!(index[1].stamp, storage.file_stamp("scan_a"));
        let lock = hold_exclusively(&dir.join("scan_a.enc"));
        let listed = storage.inventory().unwrap();
        assert_eq!(listed.unreadable, 0);
        assert_eq!(listed.summaries[1].id, "scan_a");
        drop(lock);
        fs::remove_dir_all(dir).unwrap();
    }

    fn index_fixture(label: &str, limit: u32) -> (PathBuf, ScanStorage) {
        let dir = std::env::temp_dir().join(format!(
            "wfdiag_history_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let storage = ScanStorage::new_in(dir.clone(), move || (true, limit), Vec::new).unwrap();
        (dir, storage)
    }

    /// Make reads of `path` fail without changing its size or modified time,
    /// as another program holding the file does. `None` where that cannot be
    /// arranged: a Unix superuser reads through any file mode.
    fn hold_exclusively(path: &std::path::Path) -> Option<impl Drop + use<>> {
        struct Held {
            #[cfg(windows)]
            _file: fs::File,
            #[cfg(unix)]
            restore: (PathBuf, fs::Permissions),
        }
        impl Drop for Held {
            fn drop(&mut self) {
                #[cfg(unix)]
                let _ = fs::set_permissions(&self.restore.0, self.restore.1.clone());
            }
        }
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            Held {
                _file: fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(path)
                    .ok()?,
            }
        };
        #[cfg(unix)]
        let held = {
            use std::os::unix::fs::PermissionsExt;
            let restore = (path.to_owned(), fs::metadata(path).ok()?.permissions());
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).ok()?;
            Held { restore }
        };
        fs::read(path).is_err().then_some(held)
    }

    #[test]
    fn a_scan_whose_file_was_busy_during_a_check_returns_without_another_check() {
        let (dir, storage) = index_fixture("busy_file", 30);
        for name in ["held", "other"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
        }
        let path = dir.join("held.enc");
        // The entry is there but cannot be read, so it keeps no stamp. A
        // folder in its place no longer serves: a folder is not listed as a
        // scan at all. On Unix a link to a folder fails for every user,
        // root included; on Windows an exclusive handle does.
        #[cfg(unix)]
        let restore = {
            let contents = fs::read(&path).unwrap();
            let target = dir.join("held_target");
            fs::remove_file(&path).unwrap();
            fs::create_dir(&target).unwrap();
            std::os::unix::fs::symlink(&target, &path).unwrap();
            let path = path.clone();
            move || {
                fs::remove_file(&path).unwrap();
                fs::remove_dir(&target).unwrap();
                fs::write(&path, &contents).unwrap();
            }
        };
        #[cfg(windows)]
        let restore = {
            let held = hold_exclusively(&path).expect("an exclusive handle blocks every reader");
            move || drop(held)
        };
        let report = storage.verify(&Verification::default()).unwrap().unwrap();
        assert_eq!((report.summaries.len(), report.unreadable), (1, 1));
        let entry = &storage
            .encrypted_storage
            .load_internal::<Vec<UnreadableScan>>(UNREADABLE_INDEX_ID)
            .unwrap()[0];
        assert_eq!((entry.id.as_str(), entry.stamp), ("held", None));
        // It is tried again on each listing, without rewriting the indexes
        // while nothing about it changes.
        let index = dir.join(format!("{UNREADABLE_INDEX_ID}.enc"));
        let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_hours(24);
        fs::File::options()
            .write(true)
            .open(&index)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        assert_eq!(storage.inventory().unwrap().unreadable, 1);
        assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), long_ago);
        restore();
        // Damaged contents are a lasting verdict and keep their stamp.
        fs::write(dir.join("other.enc"), b"damaged").unwrap();
        let report = storage.inventory().unwrap();
        assert_eq!((report.summaries.len(), report.unreadable), (1, 1));
        assert_eq!(report.summaries[0].id, "held");
        let entry = &storage
            .encrypted_storage
            .load_internal::<Vec<UnreadableScan>>(UNREADABLE_INDEX_ID)
            .unwrap()[0];
        assert_eq!(entry.id, "other");
        assert!(entry.stamp.is_some());

        // The real case: another program holds the unchanged file open.
        let held = hold_exclusively(&path);
        #[cfg(windows)]
        assert!(held.is_some(), "an exclusive handle blocks every reader");
        if let Some(held) = held {
            let busy = storage.verify(&Verification::default()).unwrap().unwrap();
            assert_eq!((busy.summaries.len(), busy.unreadable), (0, 2));
            drop(held);
            let again = storage.inventory().unwrap();
            assert_eq!(
                again
                    .summaries
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect::<Vec<_>>(),
                ["held"],
                "nothing about the file changed, so only a retry can find it"
            );
            assert_eq!(again.unreadable, 1);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_written_record_is_a_stored_save_even_when_the_index_cannot_be_updated() {
        let (dir, storage) = index_fixture("index_unwritable", 30);
        storage
            .save_scan(&scan("earlier", vec![("os_info", result(true, "ok"))]))
            .unwrap();
        // A folder where the index belongs can be neither read nor replaced,
        // by any user on any platform.
        let index = dir.join(format!("{SUMMARY_INDEX_ID}.enc"));
        fs::remove_file(&index).unwrap();
        fs::create_dir(&index).unwrap();
        let mut newer = scan("newer", vec![("os_info", result(true, "ok"))]);
        newer.timestamp.secs += 60;
        assert_eq!(storage.save_scan_tracked(&newer), Ok(SaveOutcome::Stored));
        assert_eq!(storage.load_scan("newer").unwrap().id, "newer");
        // The same holds for an edit: the label and tags are in the record.
        assert_eq!(storage.update_label("earlier", Some("kept".into())), Ok(()));
        assert_eq!(
            storage.update_tags("earlier", vec!["baseline".into()]),
            Ok(())
        );
        let edited = storage.load_scan("earlier").unwrap();
        assert_eq!(edited.label.as_deref(), Some("kept"));
        assert_eq!(edited.tags, ["baseline"]);
        // A record that could not be written is still a failed save.
        fs::create_dir(dir.join("blocked.enc")).unwrap();
        let blocked = scan("blocked", vec![("os_info", result(true, "ok"))]);
        assert!(storage.save_scan_tracked(&blocked).is_err());
        fs::remove_dir(dir.join("blocked.enc")).unwrap();
        fs::remove_dir(&index).unwrap();
        // The next listing finds both records in the directory.
        let listed: Vec<_> = storage
            .list_scans()
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(listed, ["newer", "earlier"]);
        assert_eq!(
            storage.list_scans().unwrap()[1].label.as_deref(),
            Some("kept"),
            "the listing reads the edited record again"
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// Make the summary index unreadable where it stands, as another program
    /// holding it would, until the returned closure runs. On Unix a link to
    /// a folder fails for every reader, root included, yet can be replaced;
    /// on Windows an exclusive handle prevents both.
    fn block_index(dir: &Path) -> impl FnOnce() {
        let index = dir.join(format!("{SUMMARY_INDEX_ID}.enc"));
        #[cfg(unix)]
        {
            let contents = fs::read(&index).unwrap();
            let target = dir.join("index_target");
            fs::remove_file(&index).unwrap();
            fs::create_dir(&target).unwrap();
            std::os::unix::fs::symlink(&target, &index).unwrap();
            move || {
                // The original comes back unless a rebuilt index took the
                // link's place.
                let entry = fs::symlink_metadata(&index).unwrap();
                if entry.file_type().is_symlink() {
                    fs::remove_file(&index).unwrap();
                    fs::write(&index, &contents).unwrap();
                }
                fs::remove_dir(&target).unwrap();
            }
        }
        #[cfg(windows)]
        {
            let held = hold_exclusively(&index).expect("an exclusive handle blocks every reader");
            move || drop(held)
        }
    }

    #[test]
    fn an_index_that_cannot_be_read_is_not_replaced_by_one_listing_a_single_scan() {
        let (dir, storage) = index_fixture("index_unreadable", 30);
        for name in ["first", "second"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
        }
        let index = dir.join(format!("{SUMMARY_INDEX_ID}.enc"));
        let before = fs::read(&index).unwrap();
        let release = block_index(&dir);
        storage
            .update_label("first", Some("kept".into()))
            .expect("the label is in the record");
        #[cfg(unix)]
        {
            let entry = fs::symlink_metadata(&index).unwrap();
            assert!(
                entry.file_type().is_symlink(),
                "the unreadable index was overwritten"
            );
        }
        release();
        assert_eq!(fs::read(&index).unwrap(), before);
        // The index still knows both scans, and the next listing reads the
        // change from the record itself.
        let listed = storage.list_scans().unwrap();
        assert_eq!(listed.len(), 2);
        let first = listed.iter().find(|row| row.id == "first").unwrap();
        assert_eq!(first.label.as_deref(), Some("kept"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_save_beside_an_unreadable_index_is_stored_and_every_scan_stays_listed() {
        let (dir, storage) = index_fixture("index_unreadable_save", 30);
        for name in ["first", "second"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
        }
        let release = block_index(&dir);
        let mut third = scan("third", vec![("os_info", result(true, "ok"))]);
        third.timestamp.secs += 60;
        assert_eq!(storage.save_scan_tracked(&third), Ok(SaveOutcome::Stored));
        // Where the index can be replaced, the trim that follows a save has
        // already rebuilt it from the directory, with every scan in it.
        #[cfg(unix)]
        {
            let rebuilt: Vec<IndexedScan> = storage
                .encrypted_storage
                .load_internal(SUMMARY_INDEX_ID)
                .unwrap();
            assert_eq!(rebuilt.len(), 3);
        }
        release();
        let mut listed: Vec<_> = storage
            .list_scans()
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(listed[0], "third");
        listed.sort();
        assert_eq!(listed, ["first", "second", "third"]);
        let _ = fs::remove_dir_all(dir);
    }

    /// Another program holds one scan open for reading, so Windows refuses
    /// to delete it. Clear reports the failure and that scan stays intact.
    #[cfg(windows)]
    #[test]
    fn a_scan_open_elsewhere_survives_clear_and_can_still_be_loaded() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let (dir, storage) = index_fixture("clear_survivor", 30);
        for name in ["kept", "gone"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
        }
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(dir.join("kept.enc"))
            .unwrap();
        assert!(storage.clear_history().is_err());
        assert!(!dir.join("gone.enc").exists());
        let listed = storage.inventory().unwrap();
        assert_eq!((listed.summaries.len(), listed.unreadable), (1, 0));
        assert_eq!(listed.summaries[0].id, "kept");
        assert!(storage.load_scan("kept").is_ok());
        drop(reader);
        assert!(storage.clear_history().is_ok());
        assert!(storage.list_scans().unwrap().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn clear_removes_stray_encrypted_names_it_cannot_load() {
        let (dir, storage) = index_fixture("clear_stray", 30);
        storage
            .save_scan(&scan("kept", vec![("os_info", result(true, "ok"))]))
            .unwrap();
        // An Explorer copy cannot pass the id grammar, but Clear promises
        // that every saved scan is deleted.
        fs::write(dir.join("kept - Copy.enc"), b"copy").unwrap();
        // A link whose target is gone is still an entry with a scan's name.
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("missing-target"), dir.join("scan_gone.enc")).unwrap();
        // A folder is not a scan, whatever it is called. It is neither
        // counted as an unreadable scan nor deleted.
        fs::create_dir(dir.join("scan_folder.enc")).unwrap();
        fs::write(dir.join("scan_folder.enc").join("inside.txt"), b"not ours").unwrap();
        let listed = storage.inventory().unwrap();
        assert_eq!(listed.summaries.len(), 1);
        assert_eq!(
            listed.unreadable,
            if cfg!(unix) { 2 } else { 1 },
            "the copy and the dead link are unreadable scans; the folder is not"
        );
        storage.clear_history().unwrap();
        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| Path::new(name).extension().is_some_and(|ext| ext == "enc"))
            .collect();
        assert_eq!(left, ["scan_folder.enc"]);
        assert!(dir.join("scan_folder.enc").join("inside.txt").exists());
        let after = storage.inventory().unwrap();
        assert_eq!((after.summaries.len(), after.unreadable), (0, 0));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn deleting_or_trimming_a_scan_removes_its_staging_copies() {
        let (dir, storage) = index_fixture("staging_of_one", 2);
        for name in ["scan_a", "scan_b"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
            fs::write(
                dir.join(format!("{name}.enc.4242.7.tmp")),
                b"encrypted copy",
            )
            .unwrap();
        }
        let at = storage.load_scan("scan_b").unwrap().timestamp;
        storage.delete_scan("scan_b", at).unwrap();
        assert!(!dir.join("scan_b.enc.4242.7.tmp").exists());
        assert!(
            dir.join("scan_a.enc.4242.7.tmp").exists(),
            "another scan's copy is not this delete's business"
        );
        // Two newer scans push scan_a past the limit of two.
        for name in ["scan_c", "scan_d"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
        }
        assert!(storage.load_scan("scan_a").is_err());
        assert!(!dir.join("scan_a.enc.4242.7.tmp").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn opening_the_store_removes_only_staging_copies_no_write_can_be_using() {
        let (dir, storage) = index_fixture("staging_at_open", 30);
        storage
            .save_scan(&scan("kept", vec![("os_info", result(true, "ok"))]))
            .unwrap();
        let old = dir.join("kept.enc.4242.7.tmp");
        let fresh = dir.join("kept.enc.4242.8.tmp");
        fs::write(&old, b"left by a killed run").unwrap();
        fs::write(&fresh, b"a write in progress").unwrap();
        fs::write(dir.join("notes.txt"), b"not ours").unwrap();
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        drop(storage);
        let reopened = ScanStorage::new_in(dir.clone(), || (true, 30), Vec::new).unwrap();
        assert!(!old.exists(), "an hour-old staging copy is abandoned");
        assert!(
            fresh.exists(),
            "a new one may belong to a write in progress"
        );
        assert!(dir.join("notes.txt").exists());
        assert!(reopened.load_scan("kept").is_ok());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn clear_removes_staging_copies_left_by_an_interrupted_write() {
        let (dir, storage) = index_fixture("clear_staging", 30);
        storage
            .save_scan(&scan("kept", vec![("os_info", result(true, "ok"))]))
            .unwrap();
        // `fs_atomic` stages `<name>.<pid>.<n>.tmp`; a killed write leaves it.
        fs::write(dir.join("kept.enc.4242.7.tmp"), b"encrypted copy").unwrap();
        fs::write(dir.join("notes.txt"), b"not ours").unwrap();
        storage.clear_history().unwrap();
        assert!(!dir.join("kept.enc.4242.7.tmp").exists());
        assert!(dir.join("notes.txt").exists(), "only our staging files go");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn recovery_keeps_tied_scan_order_and_retains_the_right_neighbor() {
        let (dir, storage) = index_fixture("same_second_recovery", 2);
        for name in ["a_older", "z_newer"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
        }
        assert_eq!(storage.list_scans().unwrap()[0].id, "z_newer");
        fs::write(dir.join("unreadable.enc"), b"broken").unwrap();
        assert_eq!(storage.list_scans().unwrap()[0].id, "z_newer");
        storage
            .save_scan(&scan("latest", vec![("os_info", result(true, "ok"))]))
            .unwrap();
        assert!(storage.load_scan("z_newer").is_ok());
        assert!(storage.load_scan("a_older").is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn duplicate_index_entries_cannot_hide_an_existing_scan() {
        let (dir, storage) = index_fixture("duplicate", 30);
        for name in ["a", "b"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
        }
        let entry = storage.list_scans().unwrap()[0].clone();
        storage
            .encrypted_storage
            .store_internal(SUMMARY_INDEX_ID, &vec![entry.clone(), entry])
            .unwrap();
        let rows = storage.list_scans().unwrap();
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].id, rows[1].id);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_case_health_is_recovered_from_the_saved_deep_scan_in_memory_only() {
        use wfdiag_native_issues::{
            IssueStatus,
            windows_image::{DEEP, QUICK, RULE},
        };
        let (dir, storage) = index_fixture("dism_legacy", 30);
        let mut scan = scan(
            "earlier",
            vec![(QUICK, result(true, r#"{"status":"Healthy"}"#))],
        );
        let mut case = ScanStorage::original_case(scan.clone());
        case.insights.image_health = wfdiag_native_issues::windows_image::ImageHealth::default();
        assert!(
            case.rules
                .iter()
                .any(|r| r.id == RULE && r.status == IssueStatus::Ok)
        );
        case.note = "same note".into();
        scan.case = Some(Box::new(case));
        scan.results
            .insert(DEEP.into(), result(true, r#"{"status":"Corrupted"}"#));
        storage.save_scan(&scan).unwrap();
        let raw = fs::read(dir.join("earlier.enc")).unwrap();
        let recent = storage.recent_cases().unwrap();
        assert!(
            recent[0]
                .rules
                .iter()
                .any(|r| r.id == RULE && r.status == IssueStatus::Detected)
        );
        assert_eq!(recent[0].note, "same note");
        assert_eq!(fs::read(dir.join("earlier.enc")).unwrap(), raw);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn verification_bypasses_identical_stamps_and_never_rewrites_a_scan() {
        let (dir, storage) = index_fixture("force_verify", 30);
        let mut value = scan(
            "current",
            vec![(
                "logical_disk",
                result(true, r#"[{"Name":"C:","Size":500,"FreeSpace":260}]"#),
            )],
        );
        value.label = Some("Before".into());
        value.tags = vec!["home".into()];
        let mut case = ScanStorage::original_case(value.clone());
        case.note = "Preserve my note".into();
        value.case = Some(Box::new(case));
        storage.save_scan(&value).unwrap();
        storage
            .known_good(KnownGood::Choose("current".into()))
            .unwrap();
        let path = dir.join("current.enc");
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        value.label = Some("After!".into());
        storage.encrypted_storage.store(&value.id, &value).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let restored = fs::read(&path).unwrap();
        // Guarantee a cache collision even on systems whose encryption envelope
        // length varies between saves.
        let mut index: Vec<IndexedScan> = storage
            .encrypted_storage
            .load_internal(SUMMARY_INDEX_ID)
            .unwrap();
        index[0].stamp = storage.file_stamp(&value.id);
        storage
            .encrypted_storage
            .store_internal(SUMMARY_INDEX_ID, &index)
            .unwrap();
        assert_eq!(
            storage.list_scans().unwrap()[0].label.as_deref(),
            Some("Before")
        );
        let cached = fs::read(dir.join(format!("{SUMMARY_INDEX_ID}.enc"))).unwrap();
        let stopped = Verification::default();
        assert!(stopped.cancel());
        assert!(storage.verify(&stopped).unwrap().is_none());
        assert_eq!(
            fs::read(dir.join(format!("{SUMMARY_INDEX_ID}.enc"))).unwrap(),
            cached
        );
        let check = Verification::default();
        let report = storage.verify(&check).unwrap().unwrap();
        assert!(!check.cancel());
        assert_eq!(report.unreadable, 0);
        assert_eq!(report.summaries[0].label.as_deref(), Some("After!"));
        assert_eq!(report.summaries[0].tags, ["home"]);
        assert_eq!(fs::read(&path).unwrap(), restored);
        assert_eq!(storage.recent_cases().unwrap()[0].note, "Preserve my note");
        assert!(storage.known_good(KnownGood::Read).unwrap().is_some());

        fs::write(&path, b"not readable").unwrap();
        let damage = storage.verify(&Verification::default()).unwrap().unwrap();
        assert_eq!(damage.unreadable, 1);
        assert!(storage.known_good(KnownGood::Read).is_err());
        assert!(storage.encrypted_storage.exists_internal(KNOWN_GOOD_ID));
        fs::write(&path, &restored).unwrap();
        storage.verify(&Verification::default()).unwrap().unwrap();
        assert!(storage.known_good(KnownGood::Read).unwrap().is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_history_indexes_upgrade_without_touching_the_saved_scan() {
        let (dir, storage) = index_fixture("old_index", 30);
        let row = scan("original", vec![("logical_disk", result(true, "original"))]);
        storage.save_scan(&row).unwrap();
        let old = storage.list_scans().unwrap();
        let data = fs::read(dir.join("original.enc")).unwrap();
        // An older writer stored plain summaries and a list of unreadable IDs.
        storage
            .encrypted_storage
            .store_internal(SUMMARY_INDEX_ID, &old)
            .unwrap();
        storage
            .encrypted_storage
            .store_internal(UNREADABLE_INDEX_ID, &vec!["missing"])
            .unwrap();
        assert_eq!(storage.list_scans().unwrap()[0].id, "original");
        let index = dir.join(format!("{SUMMARY_INDEX_ID}.enc"));
        let upgraded = fs::read(&index).unwrap();
        let rows: Vec<IndexedScan> = storage
            .encrypted_storage
            .load_internal(SUMMARY_INDEX_ID)
            .unwrap();
        assert!(rows[0].stamp.is_some());
        let legacy: Vec<ScanSummary> = storage
            .encrypted_storage
            .load_internal(SUMMARY_INDEX_ID)
            .unwrap();
        assert_eq!(legacy[0].id, row.id);
        let reopened = ScanStorage::new_in(dir.clone(), || (true, 30), Vec::new).unwrap();
        assert_eq!(reopened.list_scans().unwrap()[0].id, "original");
        assert_eq!(fs::read(index).unwrap(), upgraded);
        assert_eq!(fs::read(dir.join("original.enc")).unwrap(), data);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn replacing_a_saved_envelope_updates_its_summary_without_changing_neighbors() {
        let (dir, storage) = index_fixture("replaced_index_entry", 30);
        let mut current = scan("current", vec![("os_info", result(true, "ok"))]);
        storage.save_scan(&current).unwrap();
        storage
            .save_scan(&scan("neighbor", vec![("os_info", result(true, "ok"))]))
            .unwrap();
        current.label = Some("restored label".into());
        storage
            .encrypted_storage
            .store(&current.id, &current)
            .unwrap();
        let rows = storage.list_scans().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "neighbor");
        assert_eq!(rows[1].label, current.label);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn recovered_history_is_visible_even_when_the_file_name_never_changed() {
        let (dir, storage) = index_fixture("restored_entry", 30);
        let value = scan("restored", vec![("os_info", result(true, "restored"))]);
        storage.save_scan(&value).unwrap();
        let path = dir.join("restored.enc");
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"broken").unwrap();
        storage
            .encrypted_storage
            .delete_internal(SUMMARY_INDEX_ID)
            .unwrap();
        assert!(storage.list_scans().unwrap().is_empty());
        fs::write(&path, &original).unwrap();
        assert_eq!(storage.list_scans().unwrap()[0].id, "restored");
        assert_eq!(fs::read(path).unwrap(), original);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_damaged_indexed_scan_cannot_evict_a_good_record() {
        let (dir, storage) = index_fixture("damaged_retention", 2);
        for name in ["reference", "newer"] {
            storage
                .save_scan(&scan(name, vec![("os_info", result(true, "ok"))]))
                .unwrap();
        }
        fs::write(dir.join("newer.enc"), b"bad").unwrap();
        storage
            .save_scan(&scan("last", vec![("os_info", result(true, "ok"))]))
            .unwrap();
        assert!(storage.load_scan("reference").is_ok());
        assert_eq!(storage.list_scans().unwrap().len(), 2);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delete_verifies_identity_preserves_neighbors_and_rejects_late_writes() {
        let dir = std::env::temp_dir().join(format!(
            "wfdiag_selective_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let storage = ScanStorage::new_in(dir.clone(), || (true, 30), Vec::new).unwrap();
        let mut row = scan(
            "keep",
            vec![(
                "logical_disk",
                result(
                    true,
                    r#"[{"Name":"C:","Size":"100000","FreeSpace":"50000"}]"#,
                ),
            )],
        );
        storage.save_scan(&row).unwrap();
        let bytes = std::fs::read(dir.join("keep.enc")).unwrap();
        row.id = "delete".into();
        row.timestamp.secs += 1;
        storage.save_scan(&row).unwrap();
        let case = storage
            .known_good(KnownGood::Choose("delete".into()))
            .unwrap()
            .unwrap();
        for invalid in [
            KNOWN_GOOD_ID,
            SUMMARY_INDEX_ID,
            UNREADABLE_INDEX_ID,
            "../keep",
            "missing",
        ] {
            assert!(storage.delete_scan(invalid, row.timestamp).is_err());
        }
        assert!(storage.delete_scan("keep", row.timestamp).is_err());
        assert_eq!(storage.list_scans().unwrap().len(), 2);
        storage.delete_scan("delete", row.timestamp).unwrap();
        assert!(storage.known_good(KnownGood::Read).unwrap().is_none());
        assert!(!storage.encrypted_storage.exists_internal(KNOWN_GOOD_ID));
        assert!(storage.update_case(case).is_err());
        assert!(storage.update_label("delete", Some("late".into())).is_err());
        assert!(storage.update_tags("delete", vec!["late".into()]).is_err());
        let rows = storage.list_scans().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "keep");
        assert_eq!(std::fs::read(dir.join("keep.enc")).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn known_good_reference_never_extends_retention_or_enters_the_list() {
        let dir = std::env::temp_dir().join(format!(
            "wfdiag_reference_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let storage = ScanStorage::new_in(dir.clone(), || (true, 1), Vec::new).unwrap();
        let mut record = scan(
            "first",
            vec![(
                "logical_disk",
                result(
                    true,
                    r#"[{"Name":"C:","Size":"100000","FreeSpace":"50000"}]"#,
                ),
            )],
        );
        storage.save_scan(&record).unwrap();
        let first = storage
            .known_good(KnownGood::Choose("first".into()))
            .unwrap()
            .unwrap();
        assert_eq!(storage.known_good(KnownGood::Read).unwrap(), Some(first));
        assert_eq!(storage.list_scans().unwrap().len(), 1);
        assert!(storage.load_scan(KNOWN_GOOD_ID).is_err());
        record.id = "second".into();
        record.timestamp.secs += 10;
        storage.save_scan(&record).unwrap();
        assert!(storage.known_good(KnownGood::Read).unwrap().is_none());
        assert!(!storage.encrypted_storage.exists_internal(KNOWN_GOOD_ID));
        assert!(
            storage
                .known_good(KnownGood::Choose("first".into()))
                .is_err()
        );
        storage
            .known_good(KnownGood::Choose("second".into()))
            .unwrap();
        storage.clear_history().unwrap();
        assert!(storage.known_good(KnownGood::Read).unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn known_good_uses_the_same_retention_limit_as_trimming() {
        // A hand-edited limit of 0 keeps one scan (trimming clamps to 1-500),
        // so the reference to that one scan must stay usable too.
        let (dir, storage) = index_fixture("known_good_limit", 0);
        let record = scan(
            "only",
            vec![(
                "logical_disk",
                result(
                    true,
                    r#"[{"Name":"C:","Size":"100000","FreeSpace":"50000"}]"#,
                ),
            )],
        );
        storage.save_scan(&record).unwrap();
        assert_eq!(storage.list_scans().unwrap().len(), 1);
        assert!(
            storage
                .known_good(KnownGood::Choose("only".into()))
                .unwrap()
                .is_some()
        );
        assert!(storage.known_good(KnownGood::Read).unwrap().is_some());
        assert_eq!(effective_history_limit(0), 1);
        assert_eq!(effective_history_limit(30), 30);
        assert_eq!(effective_history_limit(9_000), 500);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_scan_rejects_reserved_index_ids() {
        let dir = std::env::temp_dir().join(format!(
            "wfdiag_history_reserved_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let storage = ScanStorage::new_in(dir.clone(), || (true, 100), Vec::new).expect("storage");
        for reserved in ["_scan_summary_index", "_scan_unreadable_index"] {
            let record = scan(reserved, vec![("os_info", result(true, "ok"))]);
            assert!(
                storage.save_scan(&record).is_err(),
                "save_scan must reject reserved id {reserved}"
            );
        }
        // Normal id still saves and lists.
        let normal = scan("normal1", vec![("os_info", result(true, "ok"))]);
        storage.save_scan(&normal).expect("normal save");
        assert_eq!(storage.list_scans().expect("list").len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn scan_record_roundtrips_through_serde() {
        let original = scan(
            "rt",
            vec![
                ("os_info", result(true, "ok")),
                ("disk", result(false, "err")),
            ],
        );
        let json = serde_json::to_string(&original).unwrap();
        let restored: ScanRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.id, original.id);
        assert_eq!(restored.task_count, original.task_count);
        assert_eq!(restored.success_count, original.success_count);
        assert_eq!(restored.results.len(), original.results.len());
        assert!(!restored.results["disk"].success);
        assert_eq!(restored.results["os_info"].output, "ok");
    }
}

#[cfg(test)]
mod changed_field_count_tests {
    use super::changed_field_count;

    #[test]
    fn counts_json_leaf_differences_only_when_output_changed() {
        let previous = r#"{"FreeSpace":"412.6 GB","PercentFree":43.4,"Name":"C:"}"#;
        let current = r#"{"FreeSpace":"409.8 GB","PercentFree":43.1,"Name":"C:"}"#;
        assert_eq!(changed_field_count(true, previous, current), Some(2));
        assert_eq!(changed_field_count(false, previous, current), Some(0));
        assert_eq!(changed_field_count(true, "plain", "text"), None);
    }
}
