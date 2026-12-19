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
    #[serde(default)]
    stamp: Option<FileStamp>,
}

#[derive(Serialize, Deserialize)]
struct UnreadableScan {
    id: String,
    stamp: Option<FileStamp>,
}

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

/// A snapshot of the History directory. A record that cannot be opened
/// has no displayable identity. Only its presence contributes to the count.
#[derive(Clone, Debug, Default)]
pub struct HistoryInventory {
    pub summaries: Vec<ScanSummary>,
    pub unreadable: usize,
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
        if self.current_error.is_some() || self.previous_error.is_some() {
            return None;
        }
        task_differences(&self.task_id, &self.previous_output, &self.current_output)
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

fn collection_error(result: &TaskResult) -> Option<&str> {
    (!result.success).then(|| {
        result
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("No details available.")
    })
}

fn result_changed(task: &str, current: &TaskResult, previous: &TaskResult) -> bool {
    if current.success && previous.success {
        !ScanStorage::outputs_are_equivalent_for_task(task, &current.output, &previous.output)
    } else {
        current.output != previous.output || collection_error(current) != collection_error(previous)
    }
}

fn comparable_json(task: &str, output: &str) -> Option<serde_json::Value> {
    let mut value = serde_json::from_str::<serde_json::Value>(output).ok()?;
    if task == "disk_usage"
        && let Some(object) = value.as_object_mut()
    {
        object.remove("elapsed_ms");
        object.remove("measured_at");
    }
    Some(value)
}

/// Map the previous inventory into the current display order only when
/// both arrays have the same unique identities. Missing or ambiguous keys
/// retain the ordinary positional diff.
fn align_rows(before: &mut serde_json::Value, after: &serde_json::Value) {
    use serde_json::Value;
    match (before, after) {
        (Value::Object(old), Value::Object(new)) => {
            for (key, row) in old {
                if let Some(next) = new.get(key) {
                    align_rows(row, next);
                }
            }
        }
        (Value::Array(old), Value::Array(new)) => {
            if let Some(indices) = row_permutation(old, new) {
                let mut original = std::mem::take(old);
                old.extend(indices.into_iter().map(|i| original[i].take()));
            }
            for (left, right) in old.iter_mut().zip(new) {
                align_rows(left, right);
            }
        }
        _ => {}
    }
}

fn row_permutation(old: &[serde_json::Value], new: &[serde_json::Value]) -> Option<Vec<usize>> {
    if old.len() != new.len() || old.len() < 2 {
        return None;
    }
    let mut keys = std::collections::HashMap::with_capacity(old.len());
    for (i, row) in old.iter().enumerate() {
        if keys.insert(ScanStorage::json_identity(row)?, i).is_some() {
            return None;
        }
    }
    new.iter()
        .map(|row| keys.remove(&ScanStorage::json_identity(row)?))
        .collect()
}

fn task_differences(
    task: &str,
    previous: &str,
    current: &str,
) -> Option<Vec<wfdiag_native_projection::json_diff::JsonDifference>> {
    let mut old = comparable_json(task, previous)?;
    let new = comparable_json(task, current)?;
    align_rows(&mut old, &new);
    Some(wfdiag_native_projection::json_diff::compare_stored_values(
        &old, &new,
    ))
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
    task_differences(task, previous, current)
        .map(|differences| differences.len())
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
    pub current_success: bool,
    pub previous_success: bool,
    pub current_output: String,
    pub previous_output: String,
    pub output_changed: bool,
}

/// The number of scans History keeps for a configured limit. Trimming, the
/// known-good reference and the Sessions list all use this one clamp, so a
/// hand-edited `0` or an oversized value means the same thing everywhere.
#[must_use]
pub fn effective_history_limit(configured: u32) -> usize {
    configured.clamp(1, 500) as usize
}

pub struct ScanStorage {
    storage_dir: PathBuf,
    encrypted_storage: EncryptedStorage,
    retention_provider: Arc<dyn Fn() -> (bool, u32) + Send + Sync>,
    task_catalog_provider: Arc<dyn Fn() -> Vec<crate::diagnostics::DiagnosticTask> + Send + Sync>,
}

impl ScanStorage {
    fn summary_for(scan: &ScanRecord) -> ScanSummary {
        ScanSummary {
            id: scan.id.clone(),
            timestamp: scan.timestamp,
            computer_name: scan.computer_name.clone(),
            task_count: scan.task_count,
            success_count: scan.success_count,
            failure_count: scan.failure_count,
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
        self.upsert_summary(Self::summary_for(scan), true)?;

        println!("Successfully saved encrypted scan {}", scan.id);

        // Clean up old scans
        self.cleanup_old_scans()?;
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
        scan.case = Some(Box::new(case));
        self.encrypted_storage
            .store(&scan.id, &scan)
            .map_err(|e| e.to_string())
    }

    fn original_case(scan: ScanRecord) -> Case {
        let ctx = DetectCtx {
            results: &scan.results,
            now: scan.timestamp,
            temp_file_count: None,
            parsed_cache: std::cell::RefCell::default(),
        };
        let issues = detect_all_with(&ctx, &|_| None);
        let symptom = scan.case.as_ref().and_then(|c| c.symptom).or_else(|| {
            wfdiag_native_issues::guidance::GUIDES
                .iter()
                .find(|g| scan.tags.iter().any(|tag| tag == g.label))
                .map(|g| g.symptom)
        });
        let mut case = Case::new(
            scan.id,
            scan.timestamp,
            symptom,
            &issues,
            Insights::collect(&ctx),
        );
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
            if case.shared_readings(&case) == 0 {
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
            let Ok(mut scan) = self.load_scan(&row.id) else {
                continue;
            };
            if let Some(mut case) = scan.case.take().filter(|c| c.session_id == scan.id) {
                case.recover_image_evidence(&DetectCtx {
                    results: &scan.results,
                    now: scan.timestamp,
                    temp_file_count: None,
                    parsed_cache: std::cell::RefCell::default(),
                });
                recent.push(*case);
            } else {
                recent.push(Self::original_case(scan));
            }
        }
        Ok(recent)
    }

    pub fn list_scans(&self) -> Result<Vec<ScanSummary>, String> {
        self.inventory().map(|view| view.summaries)
    }

    /// List accessible scans and count unavailable scans from the same read.
    pub fn inventory(&self) -> Result<HistoryInventory, String> {
        let (rows, unreadable) = self.indexed_scans()?;
        Ok(HistoryInventory {
            summaries: rows.into_iter().map(|row| row.summary).collect(),
            unreadable,
        })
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
        Ok(self
            .read_index(Some(verification))?
            .map(|(rows, unreadable)| HistoryInventory {
                summaries: rows.into_iter().map(|row| row.summary).collect(),
                unreadable,
            }))
    }

    fn indexed_scans(&self) -> Result<(Vec<IndexedScan>, usize), String> {
        self.read_index(None)?
            .ok_or_else(|| "History reading was interrupted.".into())
    }

    fn read_index(
        &self,
        verify: Option<&Verification>,
    ) -> Result<Option<(Vec<IndexedScan>, usize)>, String> {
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
            if verify.is_none() && stamp.is_some() && stamp == row.stamp {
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
        Ok(Some((rows, unreadable.len())))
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
        let mut rows = self
            .encrypted_storage
            .load_internal::<Vec<IndexedScan>>(SUMMARY_INDEX_ID)
            .unwrap_or_default();
        let row = IndexedScan {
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
        let current = self.load_scan(current_id)?;
        let previous = self.load_scan(previous_id)?;
        let current_result = current.results.get(task_id).ok_or_else(|| {
            DiagError::storage(
                "scan_task_diff",
                format!("Task '{task_id}' is not present in the current scan"),
            )
            .to_string()
        })?;
        let previous_result = previous.results.get(task_id).ok_or_else(|| {
            DiagError::storage(
                "scan_task_diff",
                format!("Task '{task_id}' is not present in the previous scan"),
            )
            .to_string()
        })?;
        Ok(TaskDiffDetail {
            current_error: collection_error(current_result).map(str::to_owned),
            previous_error: collection_error(previous_result).map(str::to_owned),
            task_id: task_id.to_string(),
            current_output: current_result.output.clone(),
            previous_output: previous_result.output.clone(),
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
                current_success: current_result.success,
                previous_success: previous_result.success,
                current_output: current_result.output.clone(),
                previous_output: previous_result.output.clone(),
                output_changed,
            };

            if current_result.success == previous_result.success {
                status_unchanged.push(change);
            } else if current_result.success && !previous_result.success {
                new_successes.push(change);
            } else {
                new_failures.push(change);
            }
        }

        let total_changes = new_failures.len()
            + new_successes.len()
            + status_unchanged.iter().filter(|c| c.output_changed).count();

        ComparisonResult {
            current_scan: Self::record_summary(current),
            previous_scan: Self::record_summary(previous),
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

            let output_changed = result_changed(task_id, current_result, previous_result);

            let changed_fields = if current_result.success && previous_result.success {
                task_field_count(
                    task_id,
                    output_changed,
                    &previous_result.output,
                    &current_result.output,
                )
            } else {
                None
            };
            let summary = TaskChangeSummary {
                changed_fields,
                task_id: task_id.clone(),
                task_name,
                category,
                current_success: current_result.success,
                previous_success: previous_result.success,
                output_changed,
            };

            if current_result.success == previous_result.success {
                status_unchanged.push(summary);
            } else if current_result.success && !previous_result.success {
                new_successes.push(summary);
            } else {
                new_failures.push(summary);
            }
        }

        let total_changes = new_failures.len()
            + new_successes.len()
            + status_unchanged.iter().filter(|c| c.output_changed).count();

        ComparisonSummary {
            current_scan: Self::record_summary(current),
            previous_scan: Self::record_summary(previous),
            total_changes,
            new_failures,
            new_successes,
            status_unchanged,
        }
    }

    fn record_summary(record: &ScanRecord) -> ScanSummary {
        ScanSummary {
            id: record.id.clone(),
            timestamp: record.timestamp,
            computer_name: record.computer_name.clone(),
            task_count: record.task_count,
            success_count: record.success_count,
            failure_count: record.failure_count,
            duration_ms: record.duration_ms,
            label: record.label.clone(),
            tags: record.tags.clone(),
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

    /// Replace metadata tags on a stored scan. Kept for compatibility; user
    /// labels are stored independently by `update_label`.
    pub fn update_tags(&self, scan_id: &str, tags: Vec<String>) -> Result<(), String> {
        let mut scan = self.load_scan(scan_id)?;
        scan.tags = tags;
        self.encrypted_storage
            .store(&scan.id, &scan)
            .map_err(|e| DiagError::storage("update_tags", e.to_string()))?;
        self.upsert_summary(Self::summary_for(&scan), false)
    }

    pub fn update_label(&self, scan_id: &str, label: Option<String>) -> Result<(), String> {
        let mut scan = self.load_scan(scan_id)?;
        scan.label = label
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.encrypted_storage
            .store(&scan.id, &scan)
            .map_err(|e| DiagError::storage("update_label", e.to_string()))?;
        self.upsert_summary(Self::summary_for(&scan), false)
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
                if !result.success {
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
    fn hold_exclusively(path: &std::path::Path) -> Option<impl Drop> {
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
        // A folder in the file's place fails the same way on every platform
        // and user: the file cannot be read, so the entry keeps no stamp.
        let contents = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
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
        fs::remove_dir(&path).unwrap();
        fs::write(&path, &contents).unwrap();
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
        storage.clear_history().unwrap();
        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| Path::new(name).extension().is_some_and(|ext| ext == "enc"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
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
