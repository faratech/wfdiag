//! Resolve explicit `Win32_PnPAllocatedResource` references collected in the
//! same system-device inventory. Never infer an owner from a number alone.
use super::{Item, Mark, Value, opaque_id};
use crate::issue_detector::json_u64;
use std::collections::{BTreeMap, BTreeSet};

fn resource(path: &str) -> Option<String> {
    let local = path.split_once(':').map_or(path, |(_, tail)| tail);
    let (name, key) = local.split_once('=')?;
    let value = key
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(key);
    if !value.bytes().all(|n| n.is_ascii_digit()) {
        return None;
    }
    let number = value.parse::<u64>().ok()?;
    if name.eq_ignore_ascii_case("Win32_IRQResource.IRQNumber") {
        Some(format!("IRQ {number}"))
    } else if name.eq_ignore_ascii_case("Win32_DMAChannel.DMAChannel") {
        Some(format!("DMA {number}"))
    } else if name.eq_ignore_ascii_case("Win32_DeviceMemoryAddress.StartingAddress") {
        Some(format!("Address {number:#X}"))
    } else {
        None
    }
}
fn device(reference: &Value) -> Option<String> {
    let raw = reference.as_str()?.trim();
    let local = raw.split_once(':').map_or(raw, |(_, tail)| tail);
    let (kind, value) = local.split_once('=')?;
    if !kind.eq_ignore_ascii_case("Win32_PnPEntity.DeviceID") || value.trim_matches('"').is_empty()
    {
        return None;
    }
    // Compare the entire reference. Different namespaces and machines,
    // including a relative path on one side, cannot be assumed identical.
    opaque_id(&[raw])
}

/// Attach only the verified channel or address labels. Do not add any new
/// device path to the collector output. Duplicate parents stay unresolved.
pub fn attach(devices: &mut [Value], links: &[Value]) {
    if devices.len() > 16384 || links.len() > 32768 {
        return;
    }
    let mut counts = BTreeMap::<String, usize>::new();
    for d in devices.iter() {
        if let Some(id) = device(&d["PartComponent"]) {
            *counts.entry(id).or_default() += 1;
        }
    }
    let mut owners = BTreeMap::<String, BTreeSet<String>>::new();
    for link in links {
        if let Some(owner) = device(&link["Dependent"])
            && counts.get(&owner) == Some(&1)
            && let Some(label) = link["Antecedent"].as_str().and_then(resource)
        {
            owners.entry(owner).or_default().insert(label);
        }
    }
    for row in devices {
        if let Some(key) = device(&row["PartComponent"])
            && let Some(assignments) = owners.remove(&key)
        {
            row["AssignedResources"] = serde_json::json!(assignments);
        }
    }
}
impl super::Dataset {
    pub(in crate::guidance) fn contains_assignment(&self, assignment: &str) -> bool {
        self.items
            .iter()
            .any(|row| row.assignments.iter().any(|item| item == assignment))
    }
}
impl Item {
    #[must_use]
    pub fn assignment(&self) -> Option<String> {
        match self.mark {
            Mark::Interval { start, .. } if self.group == "Address map" => {
                Some(format!("Address {start:#X}"))
            }
            _ if self.group.starts_with("IRQ ") || self.group.starts_with("DMA ") => {
                Some(self.group.clone())
            }
            _ => None,
        }
    }
    pub(super) fn links(mut self, row: &Value) -> Self {
        if let Some(arr) = row["AssignedResources"].as_array() {
            self.assignments = arr
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|t| t.len() < 64)
                .take(128)
                .map(str::to_owned)
                .collect();
            if !self.assignments.is_empty() {
                self.value = self.assignments.join(" · ");
            }
        }
        self
    }
}
#[must_use]
pub(super) fn channel(row: &Value, key: &str) -> String {
    json_u64(&row[key]).map_or_else(|| "Unknown".into(), |v| v.to_string())
}

/// Read only the `DeviceID` portion of a WMI association whose parent and
/// member agree on their local namespace. A complete reference cannot be
/// interpreted as the raw ID returned in a `PnP` inventory.
fn member_key(row: &Value) -> Option<(String, &'static str)> {
    fn split(path: &str) -> Option<(&str, &str)> {
        if path.starts_with(r"\\") {
            path.split_once(':')
        } else {
            Some(("", path))
        }
    }
    let (parent, system) = split(row["GroupComponent"].as_str()?)?;
    let (member, device) = split(row["PartComponent"].as_str()?)?;
    if !parent.eq_ignore_ascii_case(member) {
        return None;
    }
    let (kind, machine) = system.split_once('=')?;
    if !kind.eq_ignore_ascii_case("Win32_ComputerSystem.Name") {
        return None;
    }
    let host = machine.strip_prefix('"')?.strip_suffix('"')?;
    if host.is_empty()
        || (!member.is_empty() && !member.eq_ignore_ascii_case(&format!(r"\\{host}\root\cimv2")))
    {
        return None;
    }
    let (kind, escaped) = device.split_once('=')?;
    if !kind.eq_ignore_ascii_case("Win32_PnPEntity.DeviceID") || escaped.len() > 4096 {
        return None;
    }
    let mut chars = escaped.strip_prefix('"')?.strip_suffix('"')?.chars();
    let mut raw = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if chars.next()? == '\\' => raw.push('\\'),
            '"' | '\\' => return None,
            _ if ch.is_control() => return None,
            _ => raw.push(ch),
        }
    }
    let (enumerator, tail) = raw.split_once('\\')?;
    if tail.is_empty() {
        return None;
    }
    // Never use the opaque suffix as an inventory title.
    let label = [
        "ACPI", "BTH", "BTHENUM", "DISPLAY", "HDAUDIO", "HID", "PCI", "ROOT", "SCSI", "STORAGE",
        "SWD", "USB", "USBPRINT",
    ]
    .into_iter()
    .find(|v| v.eq_ignore_ascii_case(enumerator))
    .unwrap_or("Other PnP devices");
    Some((opaque_id(&[&raw])?, label))
}

/// A repeated pair of explicit references is one association. Count the
/// original rows and preserve every one of them in the source output.
pub(super) fn associations(out: &mut super::Dataset, v: &Value) {
    let mut pairs = BTreeMap::new();
    for row in super::rows(v).iter().take(super::MAX_ITEMS) {
        let pair = super::key_fields(row, &["GroupComponent", "PartComponent"]);
        if let Some(key) = pair {
            let entry = pairs.entry(key).or_insert((out.items.len(), 0_usize));
            entry.1 += 1;
            if entry.1 > 1 {
                continue;
            }
        }
        let number = out.items.len() + 1;
        let row_item = if let Some((key, class)) = member_key(row) {
            Item::new(format!("Device {number}"), class, class).identity(Some(key), None)
        } else {
            Item::new(
                format!("Association {number}"),
                "Member details",
                "Other associations",
            )
        };
        out.push(row_item.links(row).fields(
            row,
            &[("GroupComponent", "Parent"), ("PartComponent", "Member")],
            true,
        ));
    }
    for (_, (i, n)) in pairs {
        if n > 1 {
            out.items[i].add("Repeated association", format!("{n} source rows"), false);
        }
    }
}

/// Only gateways with one reported interface and devices with an explicit,
/// unique identity have related records. A click opens an existing record.
pub(in crate::guidance) fn related_sources(id: &str) -> &'static [&'static str] {
    match id {
        "network_adapter" | "network_path" | "ipconfig" => {
            &["network_adapter", "ipconfig", "network_path"]
        }
        "drivers_list" | "device_errors" | "media_devices" | "system_devices" | "dxdiag" => &[
            "system_devices",
            "device_errors",
            "drivers_list",
            "media_devices",
            "dxdiag",
        ],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn multiple_explicit_assignments_are_supported_but_repeated_or_wrong_paths_are_rejected() {
        let owner = r#"\\BOX\root\CIMV2:Win32_PnPEntity.DeviceID="PCI\\A""#;
        let other = r#"\\BOX\root\CIMV2:Win32_PnPEntity.DeviceID="PCI\\B""#;
        let device = |key| json!({"PartComponent":key});
        let record = |who, what| json!({"Antecedent":what,"Dependent":who});
        let mut items = [device(owner), device(other), device("invalid")];
        let rows = [
            record(owner, "Win32_IRQResource.IRQNumber=3"),
            record(owner, "Win32_IRQResource.IRQNumber=3"),
            record(owner, "Win32_DMAChannel.DMAChannel=4"),
            record(other, "Win32_IRQResource.IRQNumber=3"),
            record(other, "Win32_IRQResource.IRQNumber=32,other=1"),
            record("invalid", "Win32_IRQResource.IRQNumber=10"),
        ];
        attach(&mut items, &rows);
        assert_eq!(items[0]["AssignedResources"], json!(["DMA 4", "IRQ 3"]));
        assert_eq!(items[1]["AssignedResources"], json!(["IRQ 3"]));
        assert!(items[2].get("AssignedResources").is_none());
        let mut duplicate = [device(owner), device(owner)];
        attach(&mut duplicate, &rows);
        assert!(
            duplicate
                .iter()
                .all(|r| r.get("AssignedResources").is_none())
        );
    }
}
