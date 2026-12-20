//! Compare bounded measurements from the same drive by typed category.
//! Never use a display label, a partial walk or a missing path as a zero.
use super::{Case, Coverage};
use crate::Timestamp;
use crate::evidence::size::format_bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// The consumers the breakdown knows how to name and act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsumerId {
    Downloads,
    Desktop,
    Documents,
    Videos,
    Pictures,
    UserTemp,
    WindowsTemp,
    SoftwareDistribution,
    RecycleBin,
    HibernationFile,
    PageFile,
    WindowsOld,
    OneDriveCache,
}

impl ConsumerId {
    /// Plain label for the issue description and the raw output.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Downloads => "Downloads",
            Self::Desktop => "Desktop",
            Self::Documents => "Documents",
            Self::Videos => "Videos",
            Self::Pictures => "Pictures",
            Self::UserTemp => "Temporary files",
            Self::WindowsTemp => "Windows temporary files",
            Self::SoftwareDistribution => "Windows Update download cache",
            Self::RecycleBin => "Recycle Bin",
            Self::HibernationFile => "Hibernation file",
            Self::PageFile => "Page file",
            Self::WindowsOld => "Previous Windows installation (Windows.old)",
            Self::OneDriveCache => "OneDrive local cache",
        }
    }

    /// The vetted catalog remediation that reclaims or reviews this consumer.
    /// Hibernation and page files are informational: the app never suggests
    /// turning them off.
    #[must_use]
    pub const fn remediation(self) -> Option<&'static str> {
        match self {
            Self::Downloads => Some("open_downloads_folder"),
            Self::Desktop
            | Self::Documents
            | Self::Videos
            | Self::Pictures
            | Self::WindowsOld
            | Self::OneDriveCache => Some("open_storage_settings"),
            Self::UserTemp => Some("clear_temp_files"),
            Self::WindowsTemp => Some("clear_windows_temp"),
            Self::SoftwareDistribution => Some("windows_update_reset"),
            Self::RecycleBin => Some("empty_recycle_bin"),
            Self::HibernationFile | Self::PageFile => None,
        }
    }

    /// Whether the remediation actually frees space (as opposed to opening a
    /// folder or settings page for the user to decide).
    #[must_use]
    pub const fn reclaimable(self) -> bool {
        matches!(
            self,
            Self::UserTemp | Self::WindowsTemp | Self::SoftwareDistribution | Self::RecycleBin
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageReading {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) volume_key: Option<[u8; 32]>,
    pub(super) drive: String,
    pub(super) capacity: u64,
    free: Option<u64>,
    pub(super) categories: BTreeMap<ConsumerId, u64>,
    partial: bool,
    #[serde(default)]
    measured_at: Option<Timestamp>,
    #[serde(default)]
    historical: bool,
    // Last complete values of categories missed by a partial refresh.
    // They are never candidates for a current growth calculation.
    #[serde(default)]
    missing: BTreeMap<ConsumerId, (u64, Option<Timestamp>)>,
    #[serde(default)]
    missing_free: Option<(u64, Option<Timestamp>)>,
}

impl StorageReading {
    pub(super) fn identify(&mut self, measurements: &super::readings::Measurements) {
        self.volume_key = measurements
            .volume(&self.drive)
            .filter(|v| {
                v.capacity == self.capacity && !measurements.incomplete && !measurements.historical
            })
            .and_then(super::readings::Volume::key);
    }

    #[must_use]
    pub fn belongs_to(&self, volume: &super::readings::Volume) -> bool {
        self.volume_key.is_some()
            && self.drive == volume.name
            && self.capacity == volume.capacity
            && self.volume_key == volume.key()
    }

    #[must_use]
    pub fn ordered(&self) -> Vec<(ConsumerId, u64)> {
        let mut rows = self
            .categories
            .iter()
            .map(|(&id, &n)| (id, n))
            .collect::<Vec<_>>();
        rows.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        rows
    }

    #[must_use]
    pub const fn historical(&self) -> bool {
        self.historical
    }
    /// The breakdown's own reading. A volume observed in a different
    /// collection may be an entirely different device at the same letter.
    pub(super) fn current_free(&self) -> Option<u64> {
        self.free
            .filter(|v| !self.historical && *v <= self.capacity)
    }
    #[must_use]
    pub const fn partial(&self) -> bool {
        self.partial
    }
    #[must_use]
    pub const fn measured_at(&self) -> Option<Timestamp> {
        self.measured_at
    }

    pub(super) fn parse(report: &Value) -> Option<Self> {
        let drive = report["drive"]
            .as_str()?
            .trim_end_matches(['\\', '/'])
            .to_ascii_uppercase();
        if !matches!(drive.as_bytes(), [b'A'..=b'Z', b':']) {
            return None;
        }
        let capacity = report["total_bytes"].as_u64().filter(|v| *v > 0)?;
        let free = report["free_bytes"].as_u64().filter(|v| *v <= capacity);
        let mut reading = Self {
            volume_key: None,
            drive,
            capacity,
            free,
            categories: BTreeMap::new(),
            partial: report["budget_exhausted"] == true,
            measured_at: report["measured_at"]
                .as_str()
                .and_then(|s| Timestamp::from_iso_string(s).ok()),
            historical: false,
            missing: BTreeMap::new(),
            missing_free: None,
        };
        let mut seen = BTreeSet::new();
        for row in report["consumers"].as_array()? {
            let Ok(id) = serde_json::from_value::<ConsumerId>(row["id"].clone()) else {
                reading.partial = true;
                continue;
            };
            if !seen.insert(id) {
                reading.categories.remove(&id);
                reading.partial = true;
                continue;
            }
            let usable = ["truncated", "missing", "access_denied"]
                .iter()
                .all(|flag| row[*flag] == false);
            if usable && let Some(bytes) = row["bytes"].as_u64() {
                reading.categories.insert(id, bytes);
            } else {
                reading.partial = true;
            }
        }
        Some(reading)
    }
    /// Reprojecting a merged scan cannot refresh a reading. Only the
    /// freshly requested collector may replace it.
    pub(super) fn refresh(
        slot: &mut Option<Self>,
        previous: Option<&Self>,
        at: Timestamp,
        coverage: &Coverage,
    ) {
        let collected = coverage.collected.iter().any(|id| id == "disk_usage");
        let attempted = collected
            || coverage
                .retryable()
                .chain(&coverage.skipped)
                .any(|id| id == "disk_usage");
        if !collected
            || slot
                .as_ref()
                .is_none_or(|r| r.categories.is_empty() && r.free.is_none())
        {
            *slot = previous.cloned();
            if attempted && let Some(last) = slot {
                last.historical = true;
            }
            return;
        }
        let Some(current) = slot else { return };
        current.measured_at.get_or_insert(at);
        current.historical = false;
        // A recheck merges old and fresh rows. An earlier logical-disk
        // record cannot identify the disk just walked at this letter.
        if !coverage.collected.iter().any(|id| id == "logical_disk") {
            current.volume_key = None;
        }
        if let Some(old) = previous.filter(|old| {
            current.volume_key.is_some()
                && old.drive == current.drive
                && old.capacity == current.capacity
                && old.volume_key == current.volume_key
        }) {
            current.missing.clone_from(&old.missing);
            for (&id, &bytes) in &old.categories {
                current.missing.insert(id, (bytes, old.measured_at));
            }
            current
                .missing
                .retain(|id, _| !current.categories.contains_key(id));
            current.missing_free = current
                .free
                .is_none()
                .then(|| {
                    old.free
                        .map(|bytes| (bytes, old.measured_at))
                        .or(old.missing_free)
                })
                .flatten();
        }
    }

    fn timing(at: Option<Timestamp>) -> String {
        at.map_or_else(
            || "Measurement time unavailable".into(),
            |t| format!("{} UTC", t.format("%Y-%m-%d %H:%M:%S")),
        )
    }

    fn description(&self) -> String {
        let mut text = format!("{} · {}", self.drive, Self::timing(self.measured_at));
        if self.historical {
            text.push_str(" · Historical reading. The latest disk check could not refresh it.");
            if let Some(free) = self.free {
                let _ = write!(text, "\nLast free space {}", format_bytes(free));
            }
            for (id, n) in &self.categories {
                let _ = write!(text, "\n{} · {}", id.label(), format_bytes(*n));
            }
        }
        let mut historical = |name: &str, (bytes, time)| {
            let _ = write!(
                text,
                "\nHistorical · {name} · {} · {}",
                format_bytes(bytes),
                Self::timing(time)
            );
        };
        if let Some(old) = self.missing_free {
            historical("Free space", old);
        }
        for (id, &last) in &self.missing {
            historical(id.label(), last);
        }
        text
    }

    pub(super) fn matches(&self, previous: &Self) -> bool {
        self.volume_key.is_some()
            && self.volume_key == previous.volume_key
            && !self.historical
            && !previous.historical
            && self.drive == previous.drive
            && self.capacity == previous.capacity
            && self
                .categories
                .keys()
                .any(|id| previous.categories.contains_key(id))
    }
}

/// Local-only text for the storage section. No category sizes flow into
/// public reports through the generic comparison pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageComparison {
    pub summary: String,
    pub growth: Vec<String>,
    /// Complete matching observations in descending order of signed change.
    pub changes: Vec<LocationChange>,
    pub partial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocationChange {
    pub location: ConsumerId,
    pub before: u64,
    pub after: u64,
}
impl LocationChange {
    #[must_use]
    pub fn difference(self) -> i128 {
        i128::from(self.after) - i128::from(self.before)
    }
    #[must_use]
    pub fn label(self) -> String {
        use std::cmp::Ordering;
        let direction = match self.after.cmp(&self.before) {
            Ordering::Equal => return format!("{} · unchanged", self.location.label()),
            Ordering::Less => "smaller",
            Ordering::Greater => "larger",
        };
        format!(
            "{} · {} {direction}",
            self.location.label(),
            super::readings::bytes_text(self.after.abs_diff(self.before))
        )
    }
}

impl Case {
    #[must_use]
    pub fn shares_storage(&self, other: &Self) -> bool {
        self.insights
            .storage
            .as_ref()
            .zip(other.insights.storage.as_ref())
            .is_some_and(|(current, previous)| current.matches(previous))
    }

    /// A selected baseline remains authoritative even when incompatible.
    #[must_use]
    pub fn storage_comparison(
        &self,
        previous: Option<&Self>,
        label: &str,
    ) -> Option<StorageComparison> {
        let current = self.insights.storage.as_ref()?;
        let unavailable = |summary: String| {
            Some(StorageComparison {
                summary,
                growth: Vec::new(),
                changes: Vec::new(),
                partial: true,
            })
        };
        if current.historical {
            return unavailable(current.description());
        }
        let Some(case) = previous else {
            return unavailable(format!(
                "{}\nRun Low disk space again after saving a complete scan of {} to compare categories.",
                current.description(),
                current.drive
            ));
        };
        let Some(old) = case
            .insights
            .storage
            .as_ref()
            .filter(|old| current.matches(old))
        else {
            return unavailable(format!(
                "{}\n{label} has no comparable storage categories for {}.",
                current.description(),
                current.drive
            ));
        };
        let mut changes: Vec<_> = current
            .categories
            .iter()
            .filter_map(|(id, &now)| {
                let before = *old.categories.get(id)?;
                Some(LocationChange {
                    location: *id,
                    before,
                    after: now,
                })
            })
            .collect();
        changes.sort_by_key(|row| (std::cmp::Reverse(row.difference()), row.location));
        let growth: Vec<_> = changes
            .iter()
            .filter(|v| v.after > v.before)
            .map(|v| {
                format!(
                    "{} grew by {} · {} → {}",
                    v.location.label(),
                    format_bytes(v.after - v.before),
                    format_bytes(v.before),
                    format_bytes(v.after)
                )
            })
            .collect();
        let mut summary = format!(
            "{label} · {}{}\nCurrent · {}",
            StorageReading::timing(old.measured_at),
            if old.historical {
                " · Historical reading"
            } else {
                ""
            },
            current.description()
        );
        if let (Some(was), Some(now)) = (old.free, current.free) {
            let _ = write!(
                summary,
                "\nFree space {} → {}",
                format_bytes(was),
                format_bytes(now)
            );
        }
        if growth.is_empty() {
            summary.push_str("\nNo measured category grew.");
        }
        Some(StorageComparison {
            summary,
            growth,
            changes,
            partial: old.historical
                || !current.missing.is_empty()
                || current.missing_free.is_some()
                || old.partial
                || current.partial
                || !old.categories.keys().eq(current.categories.keys()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn scan(drive: &str, values: &[(&str, u64, bool)]) -> Case {
        let consumers:Vec<_>=values.iter().map(|(id,n,partial)|json!({
            "id":id,"label":"untrusted label","bytes":n,"truncated":partial,"access_denied":false,"missing":false
        })).collect();
        let mut case = Case::new(
            "scan".into(),
            crate::Timestamp::from_secs(12),
            Some(super::super::Symptom::Space),
            &[],
            super::super::Insights::default(),
        );
        case.insights.storage = StorageReading::parse(
            &json!({"consumers":consumers,"drive":drive,"total_bytes":10000,"free_bytes":100}),
        );
        case.insights.storage.as_mut().unwrap().volume_key = Some([7; 32]);
        case
    }

    #[test]
    fn actual_measurement_times_survive_reprojection_failure_and_partial_rechecks() {
        let mut old = scan("C:", &[("desktop", 1, false)]);
        let mut now = scan("C:", &[("desktop", 50, false), ("videos", 100, false)]);
        assert_eq!(
            now.storage_comparison(Some(&old), "Last")
                .unwrap()
                .summary
                .matches("Measurement time unavailable")
                .count(),
            2
        );
        old.insights.storage.as_mut().unwrap().measured_at = Some(Timestamp::from_secs(0));
        now.insights.storage.as_mut().unwrap().measured_at = Some(Timestamp::from_secs(60));
        let requested = |source: &str| Coverage {
            collected: vec![source.into()],
            ..Coverage::default()
        };
        let at = Timestamp::from_secs;
        old.recheck(
            at(3600),
            &[],
            super::super::Insights::default(),
            requested("performance"),
        );
        now.recheck(
            at(7200),
            &[],
            super::super::Insights::default(),
            requested("performance"),
        );
        let check = |case: &Case| case.storage_comparison(Some(&old), "Last").unwrap();
        let compared = check(&now);
        assert!(
            compared.summary.contains("00:00:00 UTC") && compared.summary.contains("00:01:00 UTC")
        );
        assert!(
            !compared.summary.contains("01:00:00 UTC")
                && !compared.summary.contains("02:00:00 UTC")
        );
        now.recheck(
            at(7500),
            &[],
            super::super::Insights::default(),
            Coverage {
                failed: vec!["disk_usage".into()],
                ..Coverage::default()
            },
        );
        let failed = check(&now);
        assert!(
            failed.summary.contains("Historical")
                && failed.summary.contains("00:01:00 UTC")
                && failed.summary.contains("50 B")
        );
        assert_eq!(failed.growth, [] as [String; 0]);
        let mut now: Case = serde_json::from_slice(&serde_json::to_vec(&now).unwrap()).unwrap();
        now.recheck(
            at(7600),
            &[],
            old.insights.clone(),
            requested("performance"),
        );
        assert_eq!(check(&now), failed);
        let fresh = scan("C:", &[("desktop", 70, false), ("videos", 999, true)]);
        let paired = || Coverage {
            collected: vec!["logical_disk".into(), "disk_usage".into()],
            ..Coverage::default()
        };
        now.recheck(at(10800), &[], fresh.insights, paired());
        let partial = check(&now);
        assert!(partial.summary.contains("03:00:00 UTC"));
        assert!(
            partial
                .summary
                .contains("Historical · Videos · 100 B · 1970-01-01 00:01:00 UTC")
        );
        assert_eq!(partial.growth.len(), 1);
        let all = scan("C:", &[("desktop", 80, false), ("videos", 200, false)]);
        now.recheck(at(14400), &[], all.insights, paired());
        let updated = check(&now);
        assert!(
            !updated.summary.contains("Historical") && updated.summary.contains("04:00:00 UTC")
        );
    }

    #[test]
    fn a_partial_overlay_cannot_use_a_previous_drive_identity_for_fresh_growth() {
        let prior = scan("C:", &[("downloads", 11, false)]);
        let mut current = prior.clone();
        let fresh = scan("C:", &[("downloads", 22, false)]);
        current.recheck(
            Timestamp::from_secs(1400),
            &[],
            fresh.insights,
            Coverage {
                collected: vec!["disk_usage".into()],
                failed: vec!["logical_disk".into()],
                ..Coverage::default()
            },
        );
        assert!(!current.shares_storage(&prior));
        let comparison = current
            .storage_comparison(Some(&prior), "Previous")
            .unwrap();
        assert!(comparison.partial);
        assert_eq!(comparison.changes, Vec::new());
    }
    #[test]
    fn comparable_locations_keep_decreases_and_ties_without_unsigned_wrap() {
        let old = scan(
            "C:",
            &[
                ("desktop", u64::MAX, false),
                ("downloads", 3, false),
                ("pictures", 2, false),
                ("videos", 100, true),
            ],
        );
        let now = scan(
            "C:",
            &[
                ("desktop", 0, false),
                ("downloads", 3, false),
                ("pictures", 90, false),
                ("videos", 10, false),
            ],
        );
        let result = now.storage_comparison(Some(&old), "Reference").unwrap();
        assert_eq!(
            result
                .changes
                .iter()
                .map(|v| v.difference())
                .collect::<Vec<_>>(),
            [88, 0, -i128::from(u64::MAX)]
        );
        assert!(result.changes[1].label().contains("unchanged"));
        assert!(result.changes[2].label().contains("smaller"));
    }
    #[test]
    fn order_is_by_growth_and_only_complete_shared_categories_are_used() {
        let old = scan(
            "c:",
            &[
                ("desktop", 1, false),
                ("downloads", 100, false),
                ("videos", 0, true),
            ],
        );
        let now = scan(
            "C:\\",
            &[
                ("downloads", 150, false),
                ("desktop", 80, false),
                ("videos", 900, false),
                ("pictures", 901, false),
            ],
        );
        let result = now.storage_comparison(Some(&old), "Last scan").unwrap();
        assert!(result.partial);
        assert_eq!(result.growth.len(), 2);
        assert!(result.growth[0].starts_with("Desktop grew by 79 B"));
        assert!(result.growth[1].starts_with("Downloads grew by 50 B"));
        assert!(!result.growth.join("").contains("untrusted"));
        assert_eq!(
            old.storage_comparison(Some(&now), "Last scan")
                .unwrap()
                .growth,
            [] as [String; 0]
        );
    }

    #[test]
    fn unrelated_missing_duplicate_and_inaccessible_measurements_are_unknown() {
        let now = scan("C:", &[("desktop", 50, false)]);
        let mut missing = scan("C:", &[("desktop", 1, false)]);
        missing.insights.storage.as_mut().unwrap().volume_key = None;
        assert!(!now.shares_storage(&missing));
        assert!(!missing.shares_storage(&missing));
        let mut replaced = scan("C:", &[("desktop", 1, false)]);
        replaced.insights.storage.as_mut().unwrap().volume_key = Some([9; 32]);
        assert!(!now.shares_storage(&replaced));
        assert!(!now.shares_storage(&scan("D:", &[("desktop", 1, false)])));
        assert!(!now.shares_storage(&scan("C:", &[("desktop", 1, false), ("desktop", 2, false)])));
        for field in ["access_denied", "missing", "truncated"] {
            let mut row = json!({"id":"desktop","bytes":1,"access_denied":false,"missing":false,"truncated":false});
            row[field] = true.into();
            let reading =
                StorageReading::parse(&json!({"drive":"C:","total_bytes":10000,"consumers":[row]}))
                    .unwrap();
            assert!(reading.categories.is_empty() && reading.partial);
        }
        assert!(
            StorageReading::parse(&json!({"drive":"private path","total_bytes":12,"consumers":[]}))
                .is_none()
        );
    }
}
