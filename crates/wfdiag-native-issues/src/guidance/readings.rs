//! Bounded measurements produced by the detection worker. A capacity belongs
//! to a volume. Neither its name nor its size identifies a physical device.
use super::{Coverage, evidence::string};
use crate::issue_detector::{self as detect, json_u64};
use crate::{DetectCtx, IssueSeverity, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_VOLUMES: usize = 32;
const MAX_DEVICES: usize = 64;

#[must_use]
pub fn bytes_text(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    let (unit, suffix) = if bytes >= GIB {
        (GIB, "GiB")
    } else if bytes >= MIB {
        (MIB, "MiB")
    } else if bytes >= 1024 {
        (1024, "KiB")
    } else {
        return format!("{bytes} B");
    };
    let tenths = (u128::from(bytes) * 10 + u128::from(unit) / 2) / u128::from(unit);
    format!("{}.{} {suffix}", tenths / 10, tenths % 10)
}

/// Calculate ratios after validating both inputs, never from displayed text.
#[must_use]
#[allow(clippy::cast_precision_loss)] // Only used for geometry. Exact bytes are retained.
pub fn percent(value: u64, total: u64) -> Option<f64> {
    (total > 0 && value <= total).then(|| value as f64 * 100. / total as f64)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volume {
    pub name: String,
    pub label: Option<String>,
    pub file_system: Option<String>,
    pub capacity: u64,
    pub free: u64,
    /// Opaque local comparison key. Never include serials in a UI label.
    key: Option<[u8; 32]>,
}

impl Volume {
    /// Live capacity is a separate observation, unsuitable as a verified
    /// comparison baseline without an identity and a fresh diagnostic.
    #[must_use]
    pub fn live(name: &str, capacity: u64, free: u64, file_system: &str) -> Option<Self> {
        percent(free, capacity)?;
        Some(Self {
            name: name.into(),
            label: None,
            file_system: Some(file_system.into()),
            capacity,
            free,
            key: None,
        })
    }

    pub(super) fn key(&self) -> Option<[u8; 32]> {
        self.key
    }
    pub(super) fn read(row: &Value) -> Option<Self> {
        use sha2::{Digest, Sha256};
        let space = detect::DiskSpace::read(row)?;
        let name = space
            .name
            .trim_end_matches(['\\', '/'])
            .to_ascii_uppercase();
        if !matches!(name.as_bytes(), [b'A'..=b'Z', b':']) {
            return None;
        }
        let file_system = string(&row["FileSystem"]).map(|fs| fs.to_ascii_uppercase());
        let key = (|| {
            let fs = file_system
                .as_deref()
                .filter(|&fs| !matches!(fs, "UNKNOWN" | "RAW"))?;
            let host = row["SystemName"].as_str()?.trim();
            let serial = row["VolumeSerialNumber"].as_str()?.trim();
            if host.is_empty()
                || serial.len() > 16
                || serial.is_empty()
                || !serial.bytes().all(|b| b.is_ascii_hexdigit())
                || serial.bytes().all(|b| b == b'0')
            {
                return None;
            }
            let mut digest = Sha256::new();
            digest.update(host.to_ascii_uppercase().as_bytes());
            digest.update([0]);
            digest.update(serial.to_ascii_uppercase().as_bytes());
            digest.update([0]);
            digest.update(fs.as_bytes());
            Some(digest.finalize().into())
        })();
        Some(Self {
            name,
            label: string(&row["VolumeName"]),
            file_system,
            capacity: space.capacity,
            free: space.free,
            key,
        })
    }

    #[must_use]
    pub fn used(&self) -> u64 {
        self.capacity.saturating_sub(self.free)
    }

    #[must_use]
    pub fn free_percent(&self) -> Option<f64> {
        percent(self.free, self.capacity)
    }

    fn space(&self) -> detect::DiskSpace<'_> {
        detect::DiskSpace {
            name: &self.name,
            free: self.free,
            capacity: self.capacity,
        }
    }

    #[must_use]
    pub fn minimum_free(&self) -> u64 {
        self.space().minimum_free()
    }

    /// Order by the same exact free fraction as the rule.
    #[must_use]
    pub fn cmp_free(&self, other: &Self) -> std::cmp::Ordering {
        self.space().cmp_free(&other.space())
    }

    #[must_use]
    pub fn free_percentage(&self) -> String {
        self.space().percentage()
    }

    #[must_use]
    pub fn low(&self) -> bool {
        self.free < self.minimum_free()
    }

    #[must_use]
    pub fn free_label(&self) -> String {
        let Some(p) = self.free_percent() else {
            return "Free space unavailable".into();
        };
        if self.low() && p + 0.05 >= f64::from(detect::MIN_FREE_PERCENT) {
            return format!("Below {}% free", detect::MIN_FREE_PERCENT);
        }
        format!("{p:.1}% free")
    }

    #[must_use]
    pub fn same_volume(&self, other: &Self) -> bool {
        self.key.is_some()
            && self.key == other.key
            && self.name == other.name
            && self.capacity == other.capacity
            && self.file_system == other.file_system
    }

    #[must_use]
    pub fn difference(&self, earlier: &Self) -> Option<String> {
        if !self.same_volume(earlier)
            || self.free_percent().is_none()
            || earlier.free_percent().is_none()
        {
            return None;
        }
        let change = self.free.abs_diff(earlier.free);
        Some(if change == 0 {
            "Free space unchanged".to_owned()
        } else {
            format!(
                "{} {} free",
                bytes_text(change),
                if self.free > earlier.free {
                    "more"
                } else {
                    "less"
                }
            )
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceHealth {
    Healthy,
    Unknown,
    Warning,
    Critical,
    PredictedFailure,
}
impl DeviceHealth {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Healthy => "Reported healthy",
            Self::Unknown => "Health unverified",
            Self::Warning => "Degraded",
            Self::Critical => "Device error",
            Self::PredictedFailure => "Failure predicted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicalDevice {
    pub name: String,
    /// Mounts at the time of the disk check only. Never a history key.
    pub mounts: Vec<String>,
    pub health: DeviceHealth,
    pub detail: String,
    pub capacity: Option<u64>,
    pub temperature_c: Option<u64>,
    pub wear_percent: Option<u64>,
}
fn identifier(value: &Value) -> Option<String> {
    string(value).or_else(|| value.as_u64().map(|n| n.to_string()))
}

pub(super) fn physical(report: &Value) -> Vec<PhysicalDevice> {
    let Some(devices) = report["disks"].as_array() else {
        return Vec::new();
    };
    let counters = report["reliability_counters"].as_array();
    let mut readings = Vec::new();
    for (index, row) in devices.iter().enumerate() {
        let health = if detect::predictive_failure(row) {
            DeviceHealth::PredictedFailure
        } else if let Some(problem) = detect::disk_warning(row) {
            if problem.severity == Some(IssueSeverity::Critical) {
                DeviceHealth::Critical
            } else {
                DeviceHealth::Warning
            }
        } else if detect::disk_reports_healthy(row) {
            DeviceHealth::Healthy
        } else {
            DeviceHealth::Unknown
        };
        let id = identifier(&row["DeviceId"]);
        let name = string(&row["FriendlyName"])
            .or_else(|| string(&row["Model"]))
            .unwrap_or_else(|| format!("Physical disk {}", index + 1));
        let detail = [
            "BusTypeText",
            "MediaTypeText",
            "InterfaceType",
            "HealthStatusText",
            "OperationalStatusText",
        ]
        .iter()
        .filter_map(|k| string(&row[k]))
        .collect::<Vec<_>>()
        .join(" · ");
        let mut device = PhysicalDevice {
            name: id
                .as_ref()
                .map_or_else(|| name.clone(), |id| format!("Disk {id} · {name}")),
            mounts: row["VerifiedMounts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| matches!(s.as_bytes(), [b'A'..=b'Z', b':']))
                .take(26)
                .map(str::to_owned)
                .collect(),
            health,
            detail: if detect::operational_status_known(row) {
                detail
            } else if detail.is_empty() {
                "SMART unverified".to_owned()
            } else {
                format!("{detail} · SMART unverified")
            },
            capacity: json_u64(&row["Size"]).filter(|n| *n > 0),
            temperature_c: None,
            wear_percent: None,
        };
        // PhysicalDisk.DeviceId and Disk.Number both name counters.
        // Require a verified direct association and no duplicate results.
        if let (Some(id), Some(counters)) = (id.as_deref(), counters)
            && row["CounterDeviceMatched"] == true
            && devices
                .iter()
                .filter(|x| identifier(&x["DeviceId"]).as_deref() == Some(id))
                .take(2)
                .count()
                == 1
        {
            let mut same = counters
                .iter()
                .filter(|x| identifier(&x["DeviceId"]).as_deref() == Some(id));
            if let Some(row) = same.next()
                && same.next().is_none()
            {
                device.temperature_c =
                    json_u64(&row["Temperature"]).filter(|n| (1..=150).contains(n));
                device.wear_percent = json_u64(&row["Wear"]).filter(|n| *n <= 100);
            }
        }
        readings.push(device);
    }
    readings.sort_by_key(|d| std::cmp::Reverse(d.health));
    readings.truncate(MAX_DEVICES);
    readings
}

/// Data that belongs to one captured scan. Only the small volume readings
/// survive serialization. The worker can rebuild the other projections.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measurements {
    #[serde(skip)]
    pub scope: Option<super::inspect::Scope>,
    #[serde(skip)]
    pub temp_entries: Option<usize>,
    pub volumes: Vec<Volume>,
    pub volume_time: Option<Timestamp>,
    pub historical: bool,
    pub incomplete: bool,
    #[serde(skip)]
    pub devices: Vec<PhysicalDevice>,
    #[serde(skip)]
    pub device_time: Option<Timestamp>,
    #[serde(skip)]
    pub device_history: bool,
    #[serde(skip)]
    pub facts: BTreeMap<String, super::facts::TaskFacts>,
}

fn attempted(scope: &Coverage, id: &str) -> bool {
    scope
        .collected
        .iter()
        .chain(scope.retryable())
        .chain(&scope.skipped)
        .any(|s| s == id)
}

impl Measurements {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.volumes.is_empty()
    }

    pub(super) fn collect(ctx: &DetectCtx<'_>) -> Self {
        let mut result = Self {
            temp_entries: ctx.temp_file_count,
            ..Self::default()
        };
        if let Some(rows) = ctx.cached_task_json("logical_disk")
            && let Some(rows) = rows.as_array()
        {
            for row in rows {
                if let Some(v) = Volume::read(row)
                    && result.volumes.len() < MAX_VOLUMES
                {
                    result.volumes.push(v);
                }
            }
            result.incomplete = result.volumes.len() != rows.len();
            // Ambiguous drive letters must not be accepted as a subject.
            let mut counts = BTreeMap::new();
            for v in &result.volumes {
                *counts.entry(v.name.clone()).or_insert(0) += 1;
            }
            result.volumes.retain(|v| counts.get(&v.name) == Some(&1));
            result.incomplete |= result.volumes.len() != rows.len();
            result.volumes.sort_by(Volume::cmp_free);
        }
        if let Some(report) = ctx.cached_task_json("chkdsk") {
            result.devices = physical(&report);
        }
        result.facts = super::facts::extract(ctx);
        result.stamp(ctx.now);
        result
    }

    pub(super) fn stamp(&mut self, at: Timestamp) {
        self.volume_time = (!self.volumes.is_empty()).then_some(at);
        self.device_time = (!self.devices.is_empty()).then_some(at);
        for f in self.facts.values_mut() {
            f.at = at;
        }
    }

    pub(super) fn refresh(&mut self, old: &Self, at: Timestamp, scope: &Coverage) {
        self.stamp(at);
        if !attempted(scope, "logical_disk")
            || self.volumes.is_empty()
            || !scope.collected.iter().any(|id| id == "logical_disk")
        {
            self.volumes.clone_from(&old.volumes);
            self.volume_time = old.volume_time;
            self.incomplete = old.incomplete;
            self.historical = old.historical || attempted(scope, "logical_disk");
        }
        if !attempted(scope, "chkdsk")
            || self.devices.is_empty()
            || !scope.collected.iter().any(|id| id == "chkdsk")
        {
            self.devices.clone_from(&old.devices);
            self.device_time = old.device_time;
            self.device_history = old.device_history || attempted(scope, "chkdsk");
        }
        self.facts.retain(|id, _| scope.collected.contains(id));
        for (id, row) in &old.facts {
            if let Some(next) = self.facts.get_mut(id) {
                if self.scope.is_some()
                    && self.scope == old.scope
                    && super::inspect::spec(id).is_some_and(|s| s.change)
                {
                    next.earlier = Some((row.at, std::sync::Arc::clone(&row.dataset)));
                }
            } else {
                let mut row = row.clone();
                row.historical |= attempted(scope, id);
                self.facts.insert(id.clone(), row);
            }
        }
    }

    #[must_use]
    pub fn volume(&self, name: &str) -> Option<&Volume> {
        self.volumes
            .iter()
            .find(|x| x.name.eq_ignore_ascii_case(name))
    }

    /// Session-wide conclusions require the complete population. A single
    /// identified volume can still have its own receipt when a peer changes.
    pub(super) fn same_inventory(&self, previous: &Self) -> bool {
        !self.historical
            && !self.incomplete
            && !previous.incomplete
            && !self.volumes.is_empty()
            && self.volumes.len() == previous.volumes.len()
            && self.volumes.iter().all(|v| {
                previous
                    .volume(&v.name)
                    .is_some_and(|old| old.same_volume(v))
            })
    }

    #[must_use]
    pub fn device_warning(&self) -> Option<&PhysicalDevice> {
        self.devices
            .iter()
            .find(|d| d.health >= DeviceHealth::Warning)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        TaskResult,
        guidance::{Case, Insights},
    };
    use serde_json::json;
    use std::collections::HashMap;

    pub(super) fn example(rows: Value, devices: Value) -> Insights {
        let results = HashMap::<String, TaskResult>::from_iter(
            [("logical_disk", rows), ("chkdsk", devices)]
                .into_iter()
                .map(|(id, value)| {
                    (
                        id.to_owned(),
                        TaskResult {
                            success: true,
                            output: value.to_string(),
                            error: None,
                            duration_ms: 5,
                        },
                    )
                }),
        );
        Insights::collect(&DetectCtx {
            results: &results,
            now: Timestamp::from_secs(100),
            temp_file_count: None,
            parsed_cache: std::cell::RefCell::default(),
        })
    }

    fn drive(free: u64) -> Value {
        json!({"Name":"C:", "SystemName":"TEST", "Size":"549755813888","FreeSpace":free.to_string(),"VolumeSerialNumber":"FF123454","FileSystem":"NTFS"})
    }

    #[test]
    fn missing_filesystems_do_not_establish_a_volume_identity() {
        let mut row = drive(24 << 30);
        row["FileSystem"] = Value::Null;
        let volume = Volume::read(&row).unwrap();
        assert!(volume.low());
        assert!(volume.key().is_none());
        assert!(volume.difference(&volume).is_none());
    }

    #[test]
    fn bytes_and_identity_are_preserved_without_a_rounded_verdict() {
        let v = Volume::read(&drive(24 << 30)).unwrap();
        assert_eq!(v.used(), 488 << 30);
        assert_eq!(v.minimum_free(), 54_975_581_389);
        assert_eq!(v.free_label(), "4.7% free");
        assert!(v.low());
        assert_eq!(bytes_text(v.free), "24.0 GiB");
        let repaired = Volume::read(&drive(64 << 30)).unwrap();
        assert_eq!(
            repaired.difference(&v).as_deref(),
            Some("40.0 GiB more free")
        );
        let near = Volume::read(&drive(v.minimum_free() - 1)).unwrap();
        assert!(near.low());
        assert!(near.free_label().starts_with("Below"));
        assert!(!Volume::read(&drive(v.minimum_free())).unwrap().low());
        for (name, bad) in [
            ("VolumeSerialNumber", json!("CAFE")),
            ("VolumeSerialNumber", Value::Null),
            ("FileSystem", json!("ReFS")),
            ("Size", json!(600_000_000_000_u64)),
            ("SystemName", json!("OTHER")),
            ("Name", json!("F:")),
        ] {
            let mut other = drive(64 << 30);
            other[name] = bad;
            assert_eq!(Volume::read(&other).unwrap().difference(&v), None);
        }
        assert!(Volume::read(&drive(999 << 30)).is_none());
    }

    #[test]
    fn duplicate_volume_letters_and_invalid_values_do_not_become_zeroes() {
        let rows = json!([drive(1),drive(2),{"Name":"X:", "Size":0,"FreeSpace":0},{"Name":"D:","Size":512,"FreeSpace":0}]);
        let scan = example(rows, Value::Null).measurements;
        assert!(scan.incomplete);
        assert_eq!(scan.volumes.len(), 1);
        assert_eq!(scan.volume("D:").unwrap().free, 0);
        assert!(scan.volume("C:").is_none());
    }

    #[test]
    fn physical_risk_beats_ok_and_only_an_unambiguous_id_can_own_a_counter() {
        let health = json!({"disks":[
            {"DeviceId":"1","CounterDeviceMatched":true,"VerifiedMounts":["C:","invalid"],"HealthStatusText":"OK","OperationalStatus":[2,5]},
            {"DeviceId":"2","HealthStatus":0,"OperationalStatus":[6]},
            {"DeviceId":"3","CounterDeviceMatched":true,"HealthStatus":0},
            {"DeviceId":"4","HealthStatus":255},
            {"DeviceId":"5","HealthStatus":1}],
            "reliability_counters":[{"DeviceId":"1","Temperature":42,"Wear":"5"},{"DeviceId":3,"Temperature":35},{"DeviceId":"3","Temperature":30}]});
        let set = example(json!([]), health).measurements;
        assert_eq!(
            set.devices.iter().map(|x| x.health).collect::<Vec<_>>(),
            [
                DeviceHealth::PredictedFailure,
                DeviceHealth::Critical,
                DeviceHealth::Warning,
                DeviceHealth::Unknown,
                DeviceHealth::Healthy
            ]
        );
        assert_eq!(set.devices[0].temperature_c, Some(42));
        assert_eq!(set.devices[0].mounts, ["C:"]);
        assert_eq!(set.devices[0].wear_percent, Some(5));
        assert!(set.devices[4].temperature_c.is_none());
        assert!(set.devices[4].detail.contains("SMART unverified"));
    }

    #[test]
    fn reprojecting_or_failing_a_source_never_refreshes_the_last_reading() {
        let sample = example(json!([drive(24 << 30)]), Value::Null);
        let time = Timestamp::from_secs(80);
        let mut current = Case::new("case".into(), time, None, &[], sample.clone());
        current.recheck(
            Timestamp::from_secs(101),
            &[],
            sample.clone(),
            Coverage {
                collected: vec!["os_info".into()],
                ..Coverage::default()
            },
        );
        assert_eq!(current.insights.measurements.volume_time, Some(time));
        current.recheck(
            Timestamp::from_secs(103),
            &[],
            Insights::default(),
            Coverage {
                timed_out: vec!["logical_disk".into()],
                ..Coverage::default()
            },
        );
        assert!(current.insights.measurements.historical);
        assert_eq!(current.insights.measurements.volume_time, Some(time));
        current.recheck(
            Timestamp::from_secs(104),
            &[],
            sample,
            Coverage {
                collected: vec!["logical_disk".into()],
                ..Coverage::default()
            },
        );
        assert!(!current.insights.measurements.historical);
        assert_eq!(
            current.insights.measurements.volume_time,
            Some(Timestamp::from_secs(104))
        );
    }
}
