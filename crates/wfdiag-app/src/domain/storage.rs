//! Local, display-only Storage projections. A volume reading never names its
//! backing hardware. The drive letter is only a selector within one source.
use wfdiag_native_issues::{
    Issue, IssueStatus, RemediationSummary, Timestamp,
    guidance::{
        Case, StorageReading,
        readings::{DeviceHealth, Volume},
    },
};
use wfdiag_ui_core::SystemStats;

/// A volume observed by one collector at a particular time.
#[derive(Clone, Debug)]
pub struct Reading {
    /// Raw bytes and filesystem, with a local comparison key when available.
    pub volume: Volume,
    /// Capture time of the capacity operation, independent of CPU sampling.
    pub at: Option<Timestamp>,
    /// True if retained across an unsuccessful refresh.
    pub historical: bool,
}

/// A proposal can only be staged from the actual finding for this volume.
pub struct Review<'a> {
    /// Original rule for the broker.
    pub issue_id: &'a str,
    /// Vetted catalog summary, including the action tier.
    pub action: &'a RemediationSummary,
}

/// Local view for one rendering pass, never a source of action permission.
pub struct Storage<'a> {
    /// Volume rows from a single source.
    pub volumes: Vec<Reading>,
    /// Index within the displayed rows, if any.
    pub selected: Option<usize>,
    /// Whether the rows are diagnostic observations rather than live samples.
    pub scan: bool,
    /// Both sources have something to display.
    pub switchable: bool,
    /// A device warning takes precedence over a space recommendation.
    pub risk: bool,
    /// Matched system-volume breakdown only.
    pub locations: Option<&'a StorageReading>,
    /// An issue-bound action, if the scan provides one.
    pub review: Option<Review<'a>>,
}
impl<'a> Storage<'a> {
    /// Prefer a scan for the reviewed scope and live capacity before a scan.
    #[must_use]
    pub fn project(
        case: Option<&'a Case>,
        issues: &'a [Issue],
        stats: Option<&SystemStats>,
        selected: Option<&str>,
        prefer_scan: Option<bool>,
        paused: bool,
    ) -> Self {
        let measured = case.map(|c| &c.insights.measurements);
        let available = measured.is_some_and(|s| !s.volumes.is_empty());
        let live: Vec<Reading> = stats
            .into_iter()
            .flat_map(|s| &s.disks)
            .filter_map(|d| {
                let volume = Volume::live(&d.name, d.capacity_bytes, d.free_bytes, &d.file_system)?;
                Some(Reading {
                    volume,
                    at: (d.observed_at > 0).then(|| Timestamp::from_secs(d.observed_at)),
                    historical: paused,
                })
            })
            .collect();
        let switchable = available && !live.is_empty();
        let scan = available && (!switchable || prefer_scan.unwrap_or(true));
        let volumes = if scan {
            measured
                .into_iter()
                .flat_map(|s| {
                    s.volumes.iter().cloned().map(|volume| Reading {
                        volume,
                        at: s.volume_time,
                        historical: s.historical,
                    })
                })
                .collect()
        } else {
            live
        };
        let index = selected
            .and_then(|s| volumes.iter().position(|v| v.volume.name == s))
            .or_else(|| {
                volumes
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.volume.cmp_free(&b.volume))
                    .map(|(i, _)| i)
            });
        let row = index.and_then(|i| volumes.get(i));
        let active = case.is_some() && scan;
        let locations = case
            .and_then(|c| c.insights.storage.as_ref())
            .filter(|l| active && row.is_some_and(|r| l.belongs_to(&r.volume)));
        let risk = measured.is_some_and(|m| {
            m.device_warning()
                .is_some_and(|d| d.health >= DeviceHealth::Warning)
        }) || case.is_some()
            && issues.iter().any(|i| {
                matches!(
                    i.id.as_str(),
                    "disk_unhealthy" | "smart_failure_predicted" | "disk_io_errors"
                ) && i.status == IssueStatus::Detected
            });
        let review = row
            .filter(|r| {
                !risk
                    && active
                    && !r.historical
                    && r.volume.low()
                    && measured
                        .is_some_and(|s| !s.incomplete && s.volumes.first() == Some(&r.volume))
            })
            .and_then(|_| {
                issues
                    .iter()
                    .find(|i| i.id == "low_disk_space" && i.status == IssueStatus::Detected)
            })
            .and_then(|i| {
                let action = i.remediation.as_ref()?;
                if action.id != "open_storage_settings"
                    && locations
                        .is_none_or(wfdiag_native_issues::guidance::StorageReading::historical)
                {
                    return None;
                }
                Some(Review {
                    issue_id: &i.id,
                    action,
                })
            });
        Self {
            volumes,
            selected: index,
            scan,
            switchable,
            risk,
            locations,
            review,
        }
    }

    /// The exact observation shown in the meter.
    #[must_use]
    pub fn focused(&self) -> Option<&Reading> {
        self.selected.and_then(|i| self.volumes.get(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_capacity_uses_its_own_time_and_never_grants_a_repair() {
        let mut stats = SystemStats::default();
        stats.disks.push(wfdiag_ui_core::DiskStats {
            name: "Q:".into(),
            mount_point: "Q:\\".into(),
            total_gb: 0.,
            used_gb: 0.,
            available_gb: 0.,
            utilization: 99.,
            file_system: "NTFS".into(),
            disk_type: "Unknown".into(),
            observed_at: 5,
            capacity_bytes: 512 << 30,
            free_bytes: 24 << 30,
        });
        stats.timestamp = 65;
        let storage = Storage::project(None, &[], Some(&stats), None, None, false);
        let r = storage.focused().unwrap();
        assert_eq!(r.at, Some(Timestamp::from_secs(5)));
        assert!(r.volume.low());
        assert!(!storage.scan && storage.review.is_none());
        stats.disks[0].free_bytes = u64::MAX;
        assert!(
            Storage::project(None, &[], Some(&stats), None, None, false)
                .volumes
                .is_empty()
        );
    }
}
