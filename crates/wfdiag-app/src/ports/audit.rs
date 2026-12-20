//! The audit trail: every state-changing action the app ran, and every
//! automation decision, as one JSON line each. Read-only diagnostics never
//! appear here; this is the record a user (or a support thread) reads to
//! learn exactly what `WFDiag` changed and whether it worked.

use crate::event::SafeFixOrigin;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use wfdiag_native_issues::Timestamp;

/// What an entry records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditKind {
    /// Reviewed local operation with no command lines, paths or account names.
    ProcessOperation,
    /// A remediation run reached a terminal state (`detail.run` is the
    /// run summary, per action).
    RunFinished,
    /// The engine exited before the worker could confirm the final outcome.
    RunUnconfirmed,
    /// The automation layer decided what to run and what to defer.
    SafeFixesPlanned,
    /// The automation layer finished a session.
    SafeFixesFinished,
    /// A finished run was checked against fresh evidence.
    Verified,
}

impl AuditKind {
    /// The wire id.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::ProcessOperation => "process_operation",
            Self::RunFinished => "run_finished",
            Self::RunUnconfirmed => "run_unconfirmed",
            Self::SafeFixesPlanned => "safe_fixes_planned",
            Self::SafeFixesFinished => "safe_fixes_finished",
            Self::Verified => "verified",
        }
    }
}

/// One line of the trail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    /// When it happened.
    pub at: Timestamp,
    /// What happened.
    pub kind: AuditKind,
    /// The automation origin, or `None` for an action the user approved
    /// through the review dialog.
    pub origin: Option<SafeFixOrigin>,
    /// Kind-specific facts.
    pub detail: Value,
}

impl AuditEntry {
    /// The JSON object written for this entry.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "at": self.at.to_iso_string(),
            "kind": self.kind.id(),
            "origin": self.origin.map_or("user_review", SafeFixOrigin::id),
            "detail": self.detail,
        })
    }
}

/// Where entries go.
pub trait AuditSink: Send + Sync {
    /// Record one entry. Failures are swallowed: the trail must never stop
    /// the action it describes.
    fn record(&self, entry: &AuditEntry);
}

/// One FIFO per engine. A burst shares a single blocking task. Never hold
/// the queue lock during file I/O or rotation, or keep a thread when idle.
pub(crate) struct AuditQueue {
    sink: Arc<dyn AuditSink>,
    state: Mutex<Pending>,
    idle: Condvar,
}

#[derive(Default)]
struct Pending {
    entries: VecDeque<AuditEntry>,
    running: bool,
}

impl AuditQueue {
    pub(crate) fn new(sink: Arc<dyn AuditSink>) -> Arc<Self> {
        Arc::new(Self {
            sink,
            state: Mutex::default(),
            idle: Condvar::new(),
        })
    }

    pub(crate) fn submit(self: &Arc<Self>, executor: &tokio::runtime::Runtime, entry: AuditEntry) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.entries.push_back(entry);
        if state.running {
            return;
        }
        state.running = true;
        drop(state);
        let queue = Arc::clone(self);
        executor.spawn_blocking(move || {
            while let Some(entry) = queue.next() {
                queue.sink.record(&entry);
            }
        });
    }

    fn next(&self) -> Option<AuditEntry> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = state.entries.pop_front();
        if next.is_none() {
            state.running = false;
            self.idle.notify_all();
        }
        next
    }

    pub(crate) fn flush(&self, budget: Duration) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (state, _) = self
            .idle
            .wait_timeout_while(state, budget, |s| s.running)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !state.running
    }
}

/// Drops every entry.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAuditSink;

impl AuditSink for NoopAuditSink {
    fn record(&self, _entry: &AuditEntry) {}
}

/// Keeps entries in memory, for tests.
#[derive(Debug, Default, Clone)]
pub struct MemoryAuditSink {
    entries: Arc<Mutex<Vec<AuditEntry>>>,
}

impl MemoryAuditSink {
    /// Every entry recorded so far, oldest first.
    #[must_use]
    pub fn entries(&self) -> Vec<AuditEntry> {
        self.entries
            .lock()
            .map_or_default(|entries| entries.clone())
    }
}

impl AuditSink for MemoryAuditSink {
    fn record(&self, entry: &AuditEntry) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.push(entry.clone());
        }
    }
}

/// Rotate the trail once it passes this size; one older generation is kept.
pub const AUDIT_ROTATE_BYTES: u64 = 4 * 1024 * 1024;

/// Appends JSON lines to `actions.jsonl` in a directory the app owns.
#[derive(Debug, Clone)]
pub struct FileAuditSink {
    path: PathBuf,
}

impl FileAuditSink {
    /// The trail file inside `directory` (created on first write).
    #[must_use]
    pub fn in_directory(directory: &Path) -> Self {
        Self {
            path: directory.join("actions.jsonl"),
        }
    }

    /// The file being written.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn append(&self, line: &str) -> std::io::Result<()> {
        if let Some(directory) = self.path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        // Never write through a planted link: the trail is a regular file
        // or it does not exist yet.
        match std::fs::symlink_metadata(&self.path) {
            Ok(metadata) if !metadata.is_file() => {
                return Err(std::io::Error::other("audit path is not a regular file"));
            }
            Ok(metadata) if metadata.len() >= AUDIT_ROTATE_BYTES => {
                let _ = std::fs::rename(&self.path, self.path.with_extension("jsonl.1"));
            }
            _ => {}
        }
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")
    }
}

impl AuditSink for FileAuditSink {
    fn record(&self, entry: &AuditEntry) {
        let _ = self.append(&entry.to_json().to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_waits_for_the_active_entry_and_preserves_queue_order() {
        use std::sync::mpsc;

        struct SlowSink {
            arrived: mpsc::Sender<AuditKind>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        impl AuditSink for SlowSink {
            fn record(&self, entry: &AuditEntry) {
                self.arrived.send(entry.kind).unwrap();
                if entry.kind == AuditKind::RunFinished {
                    self.release
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                }
            }
        }

        let executor = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (arrived, received) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let queue = AuditQueue::new(Arc::new(SlowSink {
            arrived,
            release: Mutex::new(resume),
        }));
        let post = |kind| {
            queue.submit(
                &executor,
                AuditEntry {
                    at: Timestamp::from_secs(1_700_000_000),
                    kind,
                    origin: None,
                    detail: Value::Null,
                },
            );
        };
        post(AuditKind::RunFinished);
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)).unwrap(),
            AuditKind::RunFinished
        );
        assert!(!queue.flush(Duration::ZERO));
        post(AuditKind::Verified);
        post(AuditKind::SafeFixesFinished);
        assert!(received.try_recv().is_err());
        release.send(()).unwrap();
        assert!(queue.flush(Duration::from_secs(2)));
        assert_eq!(
            received.try_iter().collect::<Vec<_>>(),
            [AuditKind::Verified, AuditKind::SafeFixesFinished]
        );
    }

    #[test]
    fn entries_are_json_lines_and_the_file_never_follows_a_non_file() {
        let directory = std::env::temp_dir().join(format!(
            "wfdiag-audit-{}-{}",
            std::process::id(),
            Timestamp::now().to_iso_string().replace(':', "-")
        ));
        let _ = std::fs::remove_dir_all(&directory);
        let sink = FileAuditSink::in_directory(&directory);
        sink.record(&AuditEntry {
            at: Timestamp::from_secs(1_700_000_000),
            kind: AuditKind::RunFinished,
            origin: Some(SafeFixOrigin::AfterScan),
            detail: json!({"run": {"runId": "r1"}}),
        });
        sink.record(&AuditEntry {
            at: Timestamp::from_secs(1_700_000_001),
            kind: AuditKind::Verified,
            origin: None,
            detail: json!({"resolved": ["low_disk_space"]}),
        });
        let text = std::fs::read_to_string(sink.path()).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["kind"], "run_finished");
        assert_eq!(lines[0]["origin"], "after_scan");
        assert_eq!(lines[0]["detail"]["run"]["runId"], "r1");
        assert_eq!(lines[1]["origin"], "user_review");
        assert!(lines[1]["at"].as_str().unwrap().starts_with("2023-11-14"));

        let blocked = FileAuditSink::in_directory(&directory);
        std::fs::remove_file(blocked.path()).unwrap();
        std::fs::create_dir(blocked.path()).unwrap();
        blocked.record(&AuditEntry {
            at: Timestamp::from_secs(1),
            kind: AuditKind::SafeFixesFinished,
            origin: Some(SafeFixOrigin::User),
            detail: json!({}),
        });
        assert!(
            blocked.path().is_dir(),
            "a directory at the path is left alone"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
