//! Disk-space breakdown: how much of the system drive the reclaimable and
//! well-known consumers hold, measured inside a strict budget.
//!
//! Portable by design: the walker uses only `std::fs`, never follows
//! symlinks or junctions, and reports every truncation, so the Windows
//! collector only resolves the folders and serialises the result. No absolute
//! user-profile path leaves this module — exports get pasted on forums.

use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub use wfdiag_native_issues::guidance::ConsumerId;

/// How a consumer is measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetKind {
    /// Walk the directory tree (bounded by the budget).
    Directory,
    /// One file; its size is its metadata length.
    SingleFile,
    /// Already measured by the platform (the Recycle Bin shell query).
    Measured { bytes: u64, entries: u64 },
}

/// One consumer to measure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumerTarget {
    pub id: ConsumerId,
    pub root: PathBuf,
    pub kind: TargetKind,
}

/// The walk's limits. The whole measurement shares one budget so a huge
/// Downloads folder cannot starve the consumers after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkBudget {
    pub max_entries: usize,
    pub max_duration: Duration,
    pub max_depth: usize,
    /// Threads that walk one folder tree together. Listing a folder waits on
    /// the file system, so a tree of many small folders is walked faster
    /// side by side. On a Windows 11 PC with an SSD and 16 logical
    /// processors, the whole breakdown (250,000 files and folders) took
    /// 12.2 s on one thread, 3.7 s on four and 2.3 s on eight. The time
    /// limit still bounds the walk, so a disk that gains nothing from it
    /// never waits longer than before.
    pub threads: usize,
}

impl Default for WalkBudget {
    fn default() -> Self {
        Self {
            // Entries are files and folders. The time limit is the guard;
            // this only stops a walk the clock would let run on.
            max_entries: 1_000_000,
            max_duration: Duration::from_secs(4),
            max_depth: 12,
            threads: default_walk_threads(),
        }
    }
}

/// Half the logical processors, at least one and at most eight: the walk
/// shares the PC with the scan's other checks, and `performance` samples the
/// processor load while it runs.
fn default_walk_threads() -> usize {
    std::thread::available_parallelism().map_or(2, |count| (count.get() / 2).clamp(1, 8))
}

/// One measured consumer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)] // independent facts about one walk, all serialised
pub struct ConsumerUsage {
    pub id: ConsumerId,
    pub label: &'static str,
    pub bytes: u64,
    pub entries: u64,
    /// A limit or filesystem error prevented a complete walk. The bytes
    /// counted so far are only a lower bound.
    pub truncated: bool,
    /// The root itself could not be read (typically a standard user on a
    /// system folder).
    pub access_denied: bool,
    /// The root does not exist on this machine (no hibernation file, no
    /// Windows.old); reported so the reader knows it was checked.
    pub missing: bool,
    pub remediation: Option<&'static str>,
    pub reclaimable: bool,
}

/// The full breakdown, largest consumer first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiskUsageReport {
    pub drive: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub consumers: Vec<ConsumerUsage>,
    pub budget_exhausted: bool,
    pub elapsed_ms: u64,
}

/// A predicate for files that only look local (cloud placeholders); the
/// Windows collector checks the offline/recall attributes, tests pass
/// `|_| false`.
pub type PlaceholderCheck<'a> = &'a (dyn Fn(&fs::Metadata) -> bool + Sync);

/// The clock the time limit is read from; injected so tests can move it.
pub type Clock<'a> = &'a (dyn Fn() -> Instant + Sync);

/// The budget every walking thread spends from.
struct Budget<'a> {
    limits: WalkBudget,
    started: Instant,
    entries: AtomicUsize,
    now: Clock<'a>,
    exhausted: AtomicBool,
}

impl Budget<'_> {
    fn out_of_time(&self) -> bool {
        (self.now)().saturating_duration_since(self.started) >= self.limits.max_duration
    }

    // A pending directory may be empty. Visiting thousands of them would
    // otherwise never reach the entry check that observes the deadline.
    fn can_list_child(&self) -> bool {
        if self.is_exhausted() || self.out_of_time() {
            self.exhausted.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    fn spend(&self) -> bool {
        if self.exhausted.load(Ordering::Relaxed) {
            return false;
        }
        let entries = self.entries.fetch_add(1, Ordering::Relaxed) + 1;
        // A single directory entry on slow storage can take tens of
        // milliseconds. Check at every boundary between blocking operations.
        if entries > self.limits.max_entries || self.out_of_time() {
            self.exhausted.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    fn is_exhausted(&self) -> bool {
        self.exhausted.load(Ordering::Relaxed)
    }
}

struct WalkOutcome {
    bytes: u64,
    entries: u64,
    truncated: bool,
    access_denied: bool,
    missing: bool,
}

/// What the threads walking one tree share.
#[derive(Default)]
struct Tally {
    bytes: AtomicU64,
    entries: AtomicU64,
    truncated: AtomicBool,
    access_denied: AtomicBool,
}

/// The folders of one tree that are still to be listed, and how many
/// threads are listing one now. The walk is over when both are empty.
#[derive(Default)]
struct Pending {
    folders: Vec<(PathBuf, usize)>,
    listing: usize,
}

/// Sum a directory tree without following symlinks or junctions.
fn walk_directory(
    root: &Path,
    budget: &Budget<'_>,
    placeholder: PlaceholderCheck<'_>,
) -> WalkOutcome {
    let mut outcome = WalkOutcome {
        bytes: 0,
        entries: 0,
        truncated: false,
        access_denied: false,
        missing: false,
    };
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            // A symlink or file where a folder was expected: not ours to count.
            outcome.missing = true;
            return outcome;
        }
        Err(error) => {
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                outcome.access_denied = true;
            } else if error.kind() == std::io::ErrorKind::NotFound {
                outcome.missing = true;
            } else {
                outcome.truncated = true;
            }
            return outcome;
        }
    }
    let tally = Tally::default();
    let pending = Mutex::new(Pending {
        folders: vec![(root.to_path_buf(), 0)],
        listing: 0,
    });
    let changed = Condvar::new();
    // Once spent, a single listing still distinguishes empty and inaccessible
    // roots. There can be no subdirectories for more threads to share.
    let threads = if budget.is_exhausted() || budget.out_of_time() {
        1
    } else {
        budget.limits.threads.max(1)
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            // A thread Windows will not start is one walker fewer; this
            // thread always walks too.
            let started = std::thread::Builder::new()
                .name("wfdiag-disk-walk".to_string())
                .spawn_scoped(scope, || {
                    walk_folders(&pending, &changed, budget, &tally, placeholder);
                });
            if started.is_err() {
                break;
            }
        }
        walk_folders(&pending, &changed, budget, &tally, placeholder);
    });
    outcome.bytes = tally.bytes.into_inner();
    outcome.entries = tally.entries.into_inner();
    outcome.truncated = tally.truncated.into_inner();
    outcome.access_denied = tally.access_denied.into_inner();
    outcome
}

/// One thread's share of a tree walk: take a folder, list it, hand back the
/// folders found in it, until no folder is left and no thread is listing.
fn walk_folders(
    pending: &Mutex<Pending>,
    changed: &Condvar,
    budget: &Budget<'_>,
    tally: &Tally,
    placeholder: PlaceholderCheck<'_>,
) {
    loop {
        let (directory, depth) = {
            let mut state = pending.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if let Some(&(_, depth)) = state.folders.last() {
                    // A spent budget lists nothing more. The root is still
                    // listed, as one thread did: an empty root is complete
                    // and an unreadable one is "access denied", while one
                    // with entries is truncated at its first.
                    if depth > 0 && !budget.can_list_child() {
                        tally.truncated.store(true, Ordering::Relaxed);
                        state.folders.clear();
                        changed.notify_all();
                        return;
                    }
                    if let Some(next) = state.folders.pop() {
                        state.listing += 1;
                        break next;
                    }
                }
                if state.listing == 0 || budget.is_exhausted() {
                    changed.notify_all();
                    return;
                }
                state = changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let listing = Listing { pending, changed };
        let found = list_folder(&directory, depth, budget, tally, placeholder);
        listing.done(found);
    }
}

/// One folder being listed. However the listing ends, even by a panic, the
/// count of folders being listed goes down again, so the other threads are
/// never left waiting for it.
struct Listing<'a> {
    pending: &'a Mutex<Pending>,
    changed: &'a Condvar,
}

impl Listing<'_> {
    /// Hand back the folders found, then stop counting this one.
    fn done(self, found: Vec<(PathBuf, usize)>) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .folders
            .extend(found);
        // Drop lowers the count and wakes the others.
    }
}

impl Drop for Listing<'_> {
    fn drop(&mut self) {
        let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        state.listing -= 1;
        self.changed.notify_all();
    }
}

/// Count one folder's files and return its subfolders to walk.
fn list_folder(
    directory: &Path,
    depth: usize,
    budget: &Budget<'_>,
    tally: &Tally,
    placeholder: PlaceholderCheck<'_>,
) -> Vec<(PathBuf, usize)> {
    let mut found = Vec::new();
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            if depth == 0 && error.kind() == std::io::ErrorKind::PermissionDenied {
                tally.access_denied.store(true, Ordering::Relaxed);
            } else {
                tally.truncated.store(true, Ordering::Relaxed);
            }
            return found;
        }
    };
    let (mut bytes, mut files) = (0_u64, 0_u64);
    for entry in entries {
        if !budget.spend() {
            tally.truncated.store(true, Ordering::Relaxed);
            break;
        }
        let Ok(entry) = entry else {
            tally.truncated.store(true, Ordering::Relaxed);
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            tally.truncated.store(true, Ordering::Relaxed);
            continue;
        };
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if depth + 1 < budget.limits.max_depth {
                found.push((entry.path(), depth + 1));
            } else {
                tally.truncated.store(true, Ordering::Relaxed);
            }
            continue;
        }
        if placeholder(&metadata) {
            continue;
        }
        files += 1;
        bytes = bytes.saturating_add(metadata.len());
    }
    tally.entries.fetch_add(files, Ordering::Relaxed);
    // Saturating like the single-threaded sum: a total past u64 is unreal.
    let _ = tally
        .bytes
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |total| {
            Some(total.saturating_add(bytes))
        });
    found
}

fn measure_single_file(path: &Path) -> WalkOutcome {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => WalkOutcome {
            bytes: metadata.len(),
            entries: 1,
            truncated: false,
            access_denied: false,
            missing: false,
        },
        Ok(_) => WalkOutcome {
            bytes: 0,
            entries: 0,
            truncated: false,
            access_denied: false,
            missing: true,
        },
        Err(error) => WalkOutcome {
            bytes: 0,
            entries: 0,
            truncated: !matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
            ),
            access_denied: error.kind() == std::io::ErrorKind::PermissionDenied,
            missing: error.kind() == std::io::ErrorKind::NotFound,
        },
    }
}

/// When a target is walked, lowest first. The budget is shared, so what is
/// walked last is what a large folder leaves unmeasured. Files and platform
/// figures cost nothing. The Windows Update download cache and Windows' own
/// temporary folder come next: they are small or unreadable for a standard
/// user, and a full disk's advice acts on them. Then the user's temporary
/// files, which the app can clean, then the previous Windows installation,
/// which is often the largest tree of all, and last the user's own folders,
/// which are reported but never cleaned.
fn walk_rank(target: &ConsumerTarget) -> u8 {
    match (&target.kind, target.id) {
        (TargetKind::SingleFile | TargetKind::Measured { .. }, _) => 0,
        (TargetKind::Directory, ConsumerId::SoftwareDistribution | ConsumerId::WindowsTemp) => 1,
        (TargetKind::Directory, id) if id.reclaimable() => 2,
        (TargetKind::Directory, ConsumerId::WindowsOld) => 3,
        (TargetKind::Directory, _) => 4,
    }
}

/// Measure every target under one shared budget. `now` is injected so the
/// time limit is testable; `drive`, `total_bytes` and `free_bytes` come from
/// the platform. Targets are walked in [`walk_rank`] order, then in the order
/// given; the result is ranked by size.
#[must_use]
pub fn measure(
    drive: &str,
    total_bytes: u64,
    free_bytes: u64,
    targets: &[ConsumerTarget],
    limits: WalkBudget,
    now: Clock<'_>,
    placeholder: PlaceholderCheck<'_>,
) -> DiskUsageReport {
    let started = now();
    let budget = Budget {
        limits,
        started,
        entries: AtomicUsize::new(0),
        now,
        exhausted: AtomicBool::new(false),
    };
    let mut walk_order: Vec<&ConsumerTarget> = targets.iter().collect();
    walk_order.sort_by_key(|target| walk_rank(target));
    let mut consumers: Vec<ConsumerUsage> = walk_order
        .into_iter()
        .map(|target| {
            let outcome = match &target.kind {
                TargetKind::Directory => walk_directory(&target.root, &budget, placeholder),
                TargetKind::SingleFile => measure_single_file(&target.root),
                TargetKind::Measured { bytes, entries } => WalkOutcome {
                    bytes: *bytes,
                    entries: *entries,
                    truncated: false,
                    access_denied: false,
                    missing: false,
                },
            };
            ConsumerUsage {
                id: target.id,
                label: target.id.label(),
                bytes: outcome.bytes,
                entries: outcome.entries,
                truncated: outcome.truncated,
                access_denied: outcome.access_denied,
                missing: outcome.missing,
                remediation: target.id.remediation(),
                reclaimable: target.id.reclaimable(),
            }
        })
        .collect();
    consumers.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.label.cmp(b.label)));
    let elapsed = now().saturating_duration_since(started);
    DiskUsageReport {
        drive: drive.to_string(),
        total_bytes,
        free_bytes,
        consumers,
        budget_exhausted: budget.is_exhausted(),
        elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
    }
}

pub use wfdiag_native_issues::evidence::size::format_bytes;

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("wfdiag_disk_usage_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    fn no_placeholders(_: &fs::Metadata) -> bool {
        false
    }

    #[test]
    fn sums_trees_ranks_consumers_and_reports_missing_roots() {
        let dir = scratch("sum");
        write(&dir.join("downloads/a.iso"), 3_000);
        write(&dir.join("downloads/nested/b.bin"), 1_000);
        write(&dir.join("temp/t.tmp"), 500);
        write(&dir.join("hiberfil.sys"), 700);
        let targets = vec![
            ConsumerTarget {
                id: ConsumerId::UserTemp,
                root: dir.join("temp"),
                kind: TargetKind::Directory,
            },
            ConsumerTarget {
                id: ConsumerId::Downloads,
                root: dir.join("downloads"),
                kind: TargetKind::Directory,
            },
            ConsumerTarget {
                id: ConsumerId::HibernationFile,
                root: dir.join("hiberfil.sys"),
                kind: TargetKind::SingleFile,
            },
            ConsumerTarget {
                id: ConsumerId::WindowsOld,
                root: dir.join("Windows.old"),
                kind: TargetKind::Directory,
            },
            ConsumerTarget {
                id: ConsumerId::RecycleBin,
                root: PathBuf::new(),
                kind: TargetKind::Measured {
                    bytes: 2_000,
                    entries: 7,
                },
            },
        ];
        let report = measure(
            "C:",
            100_000,
            40_000,
            &targets,
            WalkBudget::default(),
            &Instant::now,
            &no_placeholders,
        );
        let ranked: Vec<(ConsumerId, u64)> = report
            .consumers
            .iter()
            .map(|consumer| (consumer.id, consumer.bytes))
            .collect();
        assert_eq!(
            ranked,
            [
                (ConsumerId::Downloads, 4_000),
                (ConsumerId::RecycleBin, 2_000),
                (ConsumerId::HibernationFile, 700),
                (ConsumerId::UserTemp, 500),
                (ConsumerId::WindowsOld, 0),
            ]
        );
        let downloads = &report.consumers[0];
        assert_eq!(downloads.entries, 2);
        assert!(!downloads.truncated);
        assert_eq!(downloads.remediation, Some("open_downloads_folder"));
        assert!(!downloads.reclaimable);
        assert!(report.consumers[4].missing);
        assert!(report.consumers[1].reclaimable);
        assert!(report.consumers[2].remediation.is_none());
        assert!(!report.budget_exhausted);
        assert_eq!(report.drive, "C:");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_symlinks() {
        let dir = scratch("symlink");
        write(&dir.join("real/big.bin"), 5_000);
        fs::create_dir_all(dir.join("watched")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("watched/loop")).unwrap();
        std::os::unix::fs::symlink(dir.join("real/big.bin"), dir.join("watched/file")).unwrap();
        let targets = vec![ConsumerTarget {
            id: ConsumerId::Documents,
            root: dir.join("watched"),
            kind: TargetKind::Directory,
        }];
        let report = measure(
            "C:",
            1,
            1,
            &targets,
            WalkBudget::default(),
            &Instant::now,
            &no_placeholders,
        );
        assert_eq!(report.consumers[0].bytes, 0);
        assert_eq!(report.consumers[0].entries, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A budget that a large user folder would use up is spent on the
    /// folders the advice for a full disk acts on first.
    #[test]
    fn the_folders_that_can_be_cleaned_are_walked_before_the_users_own() {
        let dir = scratch("order");
        for index in 0..20 {
            write(&dir.join(format!("documents/{index}.bin")), 10);
        }
        write(&dir.join("update/a.cab"), 10);
        write(&dir.join("temp/a.tmp"), 10);
        let directory = |id, name: &str| ConsumerTarget {
            id,
            root: dir.join(name),
            kind: TargetKind::Directory,
        };
        let targets = vec![
            directory(ConsumerId::Documents, "documents"),
            directory(ConsumerId::UserTemp, "temp"),
            directory(ConsumerId::SoftwareDistribution, "update"),
        ];
        let report = measure(
            "C:",
            1,
            1,
            &targets,
            WalkBudget {
                max_entries: 4,
                max_duration: Duration::from_secs(60),
                max_depth: 12,
                threads: 4,
            },
            &Instant::now,
            &no_placeholders,
        );
        let consumer = |id| {
            report
                .consumers
                .iter()
                .find(|consumer| consumer.id == id)
                .unwrap()
        };
        assert!(!consumer(ConsumerId::SoftwareDistribution).truncated);
        assert_eq!(consumer(ConsumerId::SoftwareDistribution).entries, 1);
        assert!(!consumer(ConsumerId::UserTemp).truncated);
        assert_eq!(consumer(ConsumerId::UserTemp).entries, 1);
        assert!(consumer(ConsumerId::Documents).truncated);
        assert!(report.budget_exhausted);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Several threads walking one tree count exactly what one thread does.
    #[test]
    fn a_tree_walked_by_several_threads_sums_the_same() {
        let dir = scratch("threads");
        let mut expected_bytes = 0_u64;
        for branch in 0..12 {
            for leaf in 0..4 {
                for file in 0..3 {
                    let size = 1 + branch * 7 + leaf * 3 + file;
                    write(
                        &dir.join(format!("tree/{branch}/{leaf}/deeper/{file}.bin")),
                        size,
                    );
                    expected_bytes += size as u64;
                }
            }
        }
        let targets = vec![ConsumerTarget {
            id: ConsumerId::Documents,
            root: dir.join("tree"),
            kind: TargetKind::Directory,
        }];
        for threads in [1, 2, 4, 8] {
            let report = measure(
                "C:",
                1,
                1,
                &targets,
                WalkBudget {
                    threads,
                    ..WalkBudget::default()
                },
                &Instant::now,
                &no_placeholders,
            );
            let documents = &report.consumers[0];
            assert_eq!(
                (documents.entries, documents.bytes, documents.truncated),
                (12 * 4 * 3, expected_bytes, false),
                "{threads} threads"
            );
            assert!(!report.budget_exhausted);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// Once the budget is spent, an empty folder is still complete and a
    /// folder with entries is truncated, as with one thread.
    #[test]
    fn a_spent_budget_still_tells_an_empty_folder_from_an_unmeasured_one() {
        let dir = scratch("spent");
        for index in 0..10 {
            write(&dir.join(format!("full/{index}.bin")), 10);
        }
        fs::create_dir_all(dir.join("empty")).unwrap();
        write(&dir.join("later/a.bin"), 10);
        let directory = |id, name: &str| ConsumerTarget {
            id,
            root: dir.join(name),
            kind: TargetKind::Directory,
        };
        let targets = vec![
            directory(ConsumerId::Downloads, "full"),
            directory(ConsumerId::Desktop, "empty"),
            directory(ConsumerId::Documents, "later"),
        ];
        let report = measure(
            "C:",
            1,
            1,
            &targets,
            WalkBudget {
                max_entries: 3,
                ..WalkBudget::default()
            },
            &Instant::now,
            &no_placeholders,
        );
        let consumer = |id| {
            report
                .consumers
                .iter()
                .find(|consumer| consumer.id == id)
                .unwrap()
        };
        assert!(report.budget_exhausted);
        assert!(consumer(ConsumerId::Downloads).truncated);
        assert!(
            !consumer(ConsumerId::Desktop).truncated,
            "nothing in it to miss"
        );
        assert!(consumer(ConsumerId::Documents).truncated);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn entry_budget_truncates_and_marks_the_consumer() {
        let dir = scratch("budget");
        for index in 0..20 {
            write(&dir.join(format!("many/{index}.bin")), 10);
        }
        write(&dir.join("after/z.bin"), 10);
        let targets = vec![
            ConsumerTarget {
                id: ConsumerId::Downloads,
                root: dir.join("many"),
                kind: TargetKind::Directory,
            },
            ConsumerTarget {
                id: ConsumerId::Desktop,
                root: dir.join("after"),
                kind: TargetKind::Directory,
            },
        ];
        let report = measure(
            "C:",
            1,
            1,
            &targets,
            WalkBudget {
                max_entries: 5,
                max_duration: Duration::from_secs(60),
                max_depth: 12,
                threads: 4,
            },
            &Instant::now,
            &no_placeholders,
        );
        assert!(report.budget_exhausted);
        let downloads = report
            .consumers
            .iter()
            .find(|consumer| consumer.id == ConsumerId::Downloads)
            .unwrap();
        assert!(downloads.truncated);
        assert!(downloads.bytes < 200);
        let desktop = report
            .consumers
            .iter()
            .find(|consumer| consumer.id == ConsumerId::Desktop)
            .unwrap();
        assert!(
            desktop.truncated,
            "a spent budget truncates later consumers too"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_slow_directory_cannot_spend_another_250_entries_past_the_deadline() {
        let root = scratch("slow_clock");
        for index in 0..100 {
            write(&root.join(index.to_string()), 1);
        }
        let began = Instant::now();
        let millis = AtomicU64::new(0);
        let targets = [ConsumerTarget {
            id: ConsumerId::Downloads,
            root: root.clone(),
            kind: TargetKind::Directory,
        }];
        let report = measure(
            "C:",
            100_000,
            1000,
            &targets,
            WalkBudget::default(),
            &|| began + Duration::from_millis(millis.load(Ordering::Relaxed)),
            &|_| {
                millis.fetch_add(50, Ordering::Relaxed);
                false
            },
        );
        assert!(report.budget_exhausted && report.consumers[0].truncated);
        assert_eq!(report.consumers[0].entries, 80);
        assert_eq!(report.elapsed_ms, 4000);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_deadline_also_applies_between_empty_directories() {
        let root = scratch("empty_children");
        let started = Instant::now();
        let budget = Budget {
            limits: WalkBudget::default(),
            started,
            entries: AtomicUsize::new(1),
            now: &|| started + Duration::from_secs(5),
            exhausted: AtomicBool::new(false),
        };
        let pending = Mutex::new(Pending {
            folders: vec![(root.clone(), 1)],
            listing: 0,
        });
        let tally = Tally::default();
        walk_folders(&pending, &Condvar::new(), &budget, &tally, &no_placeholders);
        assert!(budget.is_exhausted());
        assert!(tally.truncated.load(Ordering::Relaxed));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_child_that_cannot_be_listed_makes_the_measurement_partial() {
        let root = scratch("missing_child");
        let tally = Tally::default();
        let budget = Budget {
            limits: WalkBudget::default(),
            started: Instant::now(),
            entries: AtomicUsize::new(0),
            now: &Instant::now,
            exhausted: AtomicBool::new(false),
        };
        // A child can disappear after its parent has already been listed.
        let _ = list_folder(&root.join("gone"), 1, &budget, &tally, &no_placeholders);
        assert!(tally.truncated.load(Ordering::Relaxed));
        assert!(!budget.is_exhausted());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn time_budget_is_read_from_the_injected_clock() {
        let dir = scratch("clock");
        for index in 0..5 {
            write(&dir.join(format!("d/{index}.bin")), 10);
        }
        let targets = vec![ConsumerTarget {
            id: ConsumerId::Downloads,
            root: dir.join("d"),
            kind: TargetKind::Directory,
        }];
        let ticks = std::sync::atomic::AtomicU32::new(0);
        let base = Instant::now();
        let clock = move || {
            let tick = ticks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            base + Duration::from_secs(u64::from(tick) * 3)
        };
        let report = measure(
            "C:",
            1,
            1,
            &targets,
            WalkBudget {
                max_entries: 1_000,
                max_duration: Duration::from_secs(4),
                max_depth: 12,
                threads: 4,
            },
            &clock,
            &no_placeholders,
        );
        assert!(report.budget_exhausted);
        assert!(report.consumers[0].truncated);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholders_are_not_counted_as_local_bytes() {
        let dir = scratch("placeholder");
        write(&dir.join("cloud/local.bin"), 100);
        write(&dir.join("cloud/remote.bin"), 900);
        let targets = vec![ConsumerTarget {
            id: ConsumerId::OneDriveCache,
            root: dir.join("cloud"),
            kind: TargetKind::Directory,
        }];
        let is_remote = |metadata: &fs::Metadata| metadata.len() == 900;
        let report = measure(
            "C:",
            1,
            1,
            &targets,
            WalkBudget::default(),
            &Instant::now,
            &is_remote,
        );
        assert_eq!(report.consumers[0].bytes, 100);
        assert_eq!(report.consumers[0].entries, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_consumer_remediation_exists_in_the_catalog() {
        let all = [
            ConsumerId::Downloads,
            ConsumerId::Desktop,
            ConsumerId::Documents,
            ConsumerId::Videos,
            ConsumerId::Pictures,
            ConsumerId::UserTemp,
            ConsumerId::WindowsTemp,
            ConsumerId::SoftwareDistribution,
            ConsumerId::RecycleBin,
            ConsumerId::HibernationFile,
            ConsumerId::PageFile,
            ConsumerId::WindowsOld,
            ConsumerId::OneDriveCache,
        ];
        for id in all {
            if let Some(remediation) = id.remediation() {
                assert!(
                    wfdiag_native_issues::remediation_catalog()
                        .iter()
                        .any(|metadata| metadata.id == remediation),
                    "{id:?} -> {remediation}"
                );
            }
        }
        assert_eq!(format_bytes(6_657_199_309), "6.2 GB");
    }
}
