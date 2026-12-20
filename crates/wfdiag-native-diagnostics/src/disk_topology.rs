//! Only the drive letters from proven, direct GPT mappings leave the
//! collector. All other topology fields are transient. A disk number, a
//! similar model or a capacity alone never establishes a relationship.
use serde_json::Value;

const BASIC_DATA: &str = "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7";

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
fn text<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}
fn unique(rows: &[Value], mut matches: impl FnMut(&Value) -> bool) -> Option<&Value> {
    let mut found = rows.iter().filter(|r| matches(r));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// `MSFT_Disk.Number` is a coordinate for *this observation only*. Require
/// the same bus, device identity and size on both sides of the join.
fn disk_for<'a>(row: &Value, physical: &[Value], system: &'a [Value]) -> Option<&'a Value> {
    let id = text(row, "UniqueId")?;
    let format = number(&row["UniqueIdFormat"])?;
    let bus = number(&row["BusType"])?;
    let size = number(&row["Size"])?;
    let device = number(&row["DeviceId"])?;
    if id.len() < 8
        || !id.bytes().any(|c| c.is_ascii_alphanumeric() && c != b'0')
        || !matches!(format, 2 | 3 | 8)
        || !matches!(bus, 3 | 11 | 17)
        || size == 0
    {
        return None;
    }
    let same_id =
        |other: &Value| text(other, "UniqueId").is_some_and(|v| id.eq_ignore_ascii_case(v));
    unique(physical, same_id)?;
    unique(physical, |v| number(&v["DeviceId"]) == Some(device))?;
    let disk = unique(system, same_id)?;
    if number(&disk["Number"])? != device
        || number(&disk["BusType"])? != bus
        || number(&disk["UniqueIdFormat"])? != format
        || number(&disk["Size"])? != size
        || disk["IsOffline"] != false
    {
        return None;
    }
    unique(system, |v| number(&v["Number"]) == Some(device))
}

fn letter(row: &Value) -> Option<char> {
    let value = &row["DriveLetter"];
    let c = if let Some(s) = value.as_str().filter(|s| s.len() == 1) {
        s.chars().next()?
    } else {
        char::from_u32(u32::try_from(number(value)?).ok()?)?
    };
    c.is_ascii_alphabetic().then(|| c.to_ascii_uppercase())
}

fn root(path: &str) -> bool {
    matches!(path.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\'])
}

fn paths(v: &Value) -> impl Iterator<Item = &str> {
    v["AccessPaths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn volume_path(v: &Value) -> Option<&str> {
    let mut candidates = paths(v).filter(|path| {
        path.get(..11)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"\\?\Volume{"))
            && path
                .strip_prefix(r"\\?\")
                .and_then(|p| p.get(6..))
                .and_then(|s| s.strip_suffix('\\'))
                .is_some_and(|s| uuid::Uuid::try_parse(s).is_ok_and(|id| !id.is_nil()))
    });
    let path = candidates.next()?;
    candidates.next().is_none().then_some(path)
}

fn verified_mounts(disk: &Value, partitions: &[Value]) -> Vec<String> {
    let Some(path) = text(disk, "Path") else {
        return vec![];
    };
    let Some(n) = number(&disk["Number"]) else {
        return vec![];
    };
    let own = partitions
        .iter()
        .filter(|p| number(&p["DiskNumber"]) == Some(n))
        .collect::<Vec<_>>();
    if number(&disk["PartitionStyle"]) != Some(2)
        || number(&disk["NumberOfPartitions"]) != u64::try_from(own.len()).ok()
        || own
            .iter()
            .any(|p| !text(p, "DiskId").is_some_and(|v| path.eq_ignore_ascii_case(v)))
    {
        return vec![];
    }
    let mut letters = Vec::new();
    for p in own {
        let Some(c) = letter(p) else { continue };
        let Some(volume) = volume_path(p) else {
            continue;
        };
        let mount = format!("{c}:\\");
        if p["IsHidden"] != false
            || p["IsOffline"] != false
            || number(&p["OperationalStatus"]) != Some(1)
            || !text(p, "GptType")
                .is_some_and(|v| v.trim_matches(['{', '}']).eq_ignore_ascii_case(BASIC_DATA))
            || !paths(p).any(|v| v.eq_ignore_ascii_case(&mount))
            || paths(p).filter(|s| root(s)).count() != 1
            || unique(partitions, |q| {
                letter(q) == Some(c)
                    || paths(q)
                        .any(|v| v.eq_ignore_ascii_case(volume) || v.eq_ignore_ascii_case(&mount))
            })
            .is_none()
        {
            continue;
        }
        letters.push(format!("{c}:"));
    }
    letters.sort_unstable();
    letters
}

pub(crate) fn annotate(physical: &mut [Value], system: &[Value], partitions: &[Value]) {
    if physical.len() > 64 || system.len() > 64 || partitions.len() > 512 {
        return;
    }
    for i in 0..physical.len() {
        if let Some(disk) = disk_for(&physical[i], physical, system) {
            // Reliability counters can use either device numbering scheme.
            // They agree for a direct match. No hardware ID is exported here.
            physical[i]["CounterDeviceMatched"] = Value::Bool(true);
            let mounts = verified_mounts(disk, partitions);
            if !mounts.is_empty() {
                physical[i]["VerifiedMounts"] = serde_json::json!(mounts);
            }
        }
    }
}

#[cfg(windows)]
pub(crate) fn enrich(storage: &wfdiag_native_core::wmi::WmiConnection, physical: &mut [Value]) {
    if physical.is_empty() || physical.len() > 64 {
        return;
    }
    let rows = |wql| {
        storage.query(wql).map(|items| {
            items
                .into_iter()
                .map(|row| Value::Object(row.into_iter().collect()))
                .collect::<Vec<_>>()
        })
    };
    let Ok(disks) = rows(
        "SELECT Number, UniqueId, UniqueIdFormat, BusType, Size, IsOffline, Path, PartitionStyle, NumberOfPartitions FROM MSFT_Disk",
    ) else {
        return;
    };
    let parts = rows("SELECT DiskNumber, DiskId, DriveLetter, AccessPaths, OperationalStatus, GptType, IsOffline, IsHidden FROM MSFT_Partition").unwrap_or_default();
    annotate(physical, &disks, &parts);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn disk() -> Value {
        json!({"DeviceId":"7","UniqueId":"Sample-31","UniqueIdFormat":8,"BusType":17,"Size":"50000000"})
    }
    fn layout() -> Value {
        json!({"Number":7,"UniqueId":"Sample-31","UniqueIdFormat":8,"BusType":17,"Size":50_000_000,"IsOffline":false,
            "PartitionStyle":2,"Path":"local-device","NumberOfPartitions":1})
    }
    fn part() -> Value {
        json!({"DiskNumber":7,"DiskId":"local-device","DriveLetter":67,"GptType":BASIC_DATA,
            "AccessPaths":["C:\\",r"\\?\Volume{11111111-1111-1111-1111-111111111111}\"],
            "OperationalStatus":1,"IsHidden":false,"IsOffline":false})
    }

    #[test]
    fn links_all_direct_mounts_without_exposing_partition_identifiers() {
        let mut physical = [disk()];
        let mut d = layout();
        d["NumberOfPartitions"] = json!(2);
        let mut e = part();
        e["DriveLetter"] = json!("e");
        e["AccessPaths"] = json!(["E:\\", r"\\?\Volume{22222222-1111-1111-1111-111111111111}\"]);
        annotate(&mut physical, &[d], &[e, part()]);
        assert_eq!(physical[0]["VerifiedMounts"], json!(["C:", "E:"]));
        assert_eq!(physical[0]["CounterDeviceMatched"], true);
        assert!(!physical[0].to_string().contains("11111111"));
    }

    #[test]
    fn ambiguity_offline_devices_and_indirect_storage_publish_no_mount() {
        let mut p = [disk()];
        annotate(&mut p, &[layout(), layout()], &[part()]);
        assert!(p[0]["VerifiedMounts"].is_null());
        for bus in [0, 7, 8, 14, 15, 16] {
            let mut dev = [disk()];
            let mut d = layout();
            dev[0]["BusType"] = json!(bus);
            d["BusType"] = json!(bus);
            annotate(&mut dev, &[d], &[part()]);
            assert!(dev[0]["VerifiedMounts"].is_null());
        }
        for (name, v) in [
            ("IsOffline", json!(true)),
            ("PartitionStyle", json!(1)),
            ("UniqueId", json!("other-id")),
            ("Path", json!("second-device")),
            ("Size", json!(100)),
            ("NumberOfPartitions", json!(2)),
        ] {
            let mut d = layout();
            d[name] = v;
            let mut dev = [disk()];
            annotate(&mut dev, &[d], &[part()]);
            assert!(dev[0]["VerifiedMounts"].is_null(), "{name}");
        }
        let mut other = part();
        other["DiskNumber"] = json!(8);
        let mut dev = [disk()];
        annotate(&mut dev, &[layout()], &[part(), other]);
        assert!(dev[0]["VerifiedMounts"].is_null());
    }
}
