//! Compare bounded measurements from the same drive by typed category.
//! Never use a display label, a partial walk or a missing path as a zero.
use super::Case;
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
    drive: String,
    capacity: u64,
    free: Option<u64>,
    categories: BTreeMap<ConsumerId, u64>,
    partial: bool,
}

impl StorageReading {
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
            drive,
            capacity,
            free,
            categories: BTreeMap::new(),
            partial: report["budget_exhausted"] == true,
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
    fn matches(&self, previous: &Self) -> bool {
        self.drive == previous.drive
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
    pub partial: bool,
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
                partial: true,
            })
        };
        let Some(case) = previous else {
            return unavailable(format!(
                "Run Low disk space again after saving a complete scan of {} to compare categories.",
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
                "{label} has no comparable storage categories for {}.",
                current.drive
            ));
        };
        let mut deltas: Vec<_> = current
            .categories
            .iter()
            .filter_map(|(id, &now)| {
                let before = *old.categories.get(id)?;
                (now > before).then(|| (now - before, *id, before, now))
            })
            .collect();
        deltas.sort_by_key(|(difference, id, _, _)| (std::cmp::Reverse(*difference), *id));
        let growth: Vec<_> = deltas
            .into_iter()
            .map(|(difference, id, before, now)| {
                format!(
                    "{} grew by {} · {} → {}",
                    id.label(),
                    format_bytes(difference),
                    format_bytes(before),
                    format_bytes(now)
                )
            })
            .collect();
        let mut summary = format!("{} · {label} · {}", current.drive, case.caption());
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
            partial: old.partial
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
        case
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
