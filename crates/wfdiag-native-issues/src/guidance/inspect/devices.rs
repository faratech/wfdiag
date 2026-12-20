//! Hardware identity and ranges. Nominal capabilities, measured activity
//! and diagnostic results have independent scales and clocks.
use super::{
    Dataset, Item, MAX_ITEMS, Mark, State, Value, field, first, json_u64, key_fields, rows, version,
};
use crate::guidance::{
    facts::battery_capacity,
    readings::{self, DeviceHealth, Volume, bytes_text},
};

fn add_range(out: &mut Dataset, row: &Value, partition: bool) {
    let start = json_u64(
        &row[if partition {
            "StartingOffset"
        } else {
            "StartingAddress"
        }],
    );
    let end = if partition {
        start
            .zip(json_u64(&row["Size"]))
            .and_then(|(s, n)| s.checked_add(n.checked_sub(1)?))
    } else {
        json_u64(&row["EndingAddress"])
    };
    let group = if partition {
        if let Some(index) = json_u64(&row["DiskIndex"]) {
            format!("Disk {index}")
        } else {
            out.partial = true;
            "Disk unknown".into()
        }
    } else {
        "Address map".into()
    };
    let label = first(row, &["Name", "Caption", "Description"])
        .unwrap_or_else(|| format!("Range {}", out.items.len() + 1));
    let mut item = if let Some((a, b)) = start.zip(end).filter(|(a, b)| a <= b) {
        let n = u128::from(b) - u128::from(a) + 1;
        let text = if partition {
            format!("{n} B at {a}")
        } else {
            format!("{a:#X}–{b:#X}")
        };
        let mut item = Item::new(label, text, group).mark(Mark::Interval { start: a, end: b });
        item.add("Inclusive length", format!("{n} B"), false);
        item.add("Start and end", format!("{a} – {b}"), false);
        item
    } else {
        out.partial = true;
        Item::new(label, "Extent unavailable", group).state(State::Unavailable)
    };
    item = item.fields(
        row,
        &[
            ("Type", "Partition type"),
            ("Status", "Status"),
            ("Index", "Source index"),
        ],
        false,
    );
    out.push(item);
}

fn problems(out: &mut Dataset, row: &Value, id: &str) {
    let label = first(row, &["Name", "Caption"])
        .unwrap_or_else(|| format!("Device {}", out.items.len() + 1));
    let class = first(row, &["PNPClass", "ClassName"]).unwrap_or_else(|| "Other devices".into());
    let code = json_u64(&row["ConfigManagerErrorCode"]);
    let (value, state) = match code {
        Some(0) => ("No reported problem · 0".to_owned(), State::Confirmed),
        Some(22) => ("Disabled · 22".to_owned(), State::Neutral),
        Some(n) => (format!("Problem · {n}"), State::Attention),
        None => (
            field(row, "Status").unwrap_or_else(|| "Status unavailable".into()),
            State::Unavailable,
        ),
    };
    let key = super::unique_key(row, "DeviceRef").or_else(|| key_fields(row, &["DeviceID"]));
    if key.is_none() && id == "device_errors" {
        out.partial = true;
    }
    out.push(
        Item::new(label, value, class)
            .state(state)
            .identity(key, code.map(|n| n.to_string()))
            .fields(
                row,
                &[
                    ("Status", "Windows status"),
                    ("ConfigManagerErrorCode", "Device Manager code"),
                    ("Manufacturer", "Manufacturer"),
                ],
                false,
            )
            .fields(row, &[("DeviceID", "Device ID")], true),
    );
}
fn hardware(out: &mut Dataset, id: &str, row: &Value) {
    let value = |key: &str| field(row, key).unwrap_or_else(|| "Unknown".into());
    let label = first(row, &["Name", "Model", "Caption"])
        .unwrap_or_else(|| format!("Record {}", out.items.len() + 1));
    let item = match id {
        "processor" => {
            let distinct = json_u64(&row["NumberOfCores"]);
            let logical = json_u64(&row["NumberOfLogicalProcessors"]);
            let mut cpu = Item::new(
                label,
                format!(
                    "{} cores · {} logical",
                    value("NumberOfCores"),
                    value("NumberOfLogicalProcessors")
                ),
                "CPU package",
            )
            .fields(
                row,
                &[
                    ("MaxClockSpeed", "Rated maximum MHz"),
                    ("CurrentClockSpeed", "Clock at scan MHz"),
                    ("SocketDesignation", "Socket"),
                    ("L2CacheSize", "L2 KiB"),
                    ("L3CacheSize", "L3 KiB"),
                ],
                false,
            );
            if let Some((part, total)) = distinct.zip(logical).filter(|(a, b)| *a > 0 && a <= b) {
                cpu.mark = Mark::Ratio { part, total };
            }
            cpu
        }
        "physical_memory" => {
            let locator = first(row, &["DeviceLocator", "BankLabel"])
                .unwrap_or_else(|| format!("Module {}", out.items.len() + 1));
            let amount = json_u64(&row["Capacity"]).filter(|&n| n > 0);
            let mut entry = Item::new(
                locator,
                amount.map_or_else(|| "Capacity unavailable".into(), bytes_text),
                "Installed memory",
            )
            .fields(
                row,
                &[
                    ("Capacity", "Capacity in bytes"),
                    ("BankLabel", "Bank"),
                    ("ConfiguredClockSpeed", "Configured MHz"),
                    ("Speed", "Reported speed"),
                    ("Manufacturer", "Manufacturer"),
                    ("PartNumber", "Part"),
                ],
                false,
            )
            .fields(row, &[("SerialNumber", "Serial number")], true);
            if let Some(n) = amount {
                entry.mark = Mark::Rank(n);
            }
            entry
        }
        "baseboard" => Item::new(value("Product"), value("Manufacturer"), "Board")
            .fields(
                row,
                &[
                    ("Version", "Revision"),
                    ("Status", "Status"),
                    ("Model", "Model"),
                ],
                false,
            )
            .fields(row, &[("SerialNumber", "Serial number")], true),
        _ => return,
    };
    out.push(item);
}
fn peripherals(out: &mut Dataset, id: &str, row: &Value) {
    let value = |key: &str| field(row, key).unwrap_or_else(|| "Unknown".into());
    let label = first(row, &["Name", "Model", "Caption"])
        .unwrap_or_else(|| format!("Record {}", out.items.len() + 1));
    let item = match id {
        "irq_resource" | "dma_channel" => {
            let (name, k) = if id == "irq_resource" {
                ("IRQ", "IRQNumber")
            } else {
                ("DMA", "DMAChannel")
            };
            let group = format!("{name} {}", super::links::channel(row, k));
            Item::new(&label, value("Status"), group)
                .fields(
                    row,
                    &[
                        ("Description", "Description"),
                        ("Shareable", "Shareable"),
                        ("Availability", "Availability"),
                        ("TriggerType", "Trigger"),
                    ],
                    false,
                )
                .fields(row, &[("Dependent", "Associated resource")], true)
        }
        "printer" => {
            let status = if row["WorkOffline"] == true {
                "Offline".into()
            } else {
                field(row, "Status").unwrap_or_else(|| "Unknown".into())
            };
            let key = key_fields(row, &["DeviceID", "PortName"]);
            Item::new(label, &status, "Print queues")
                .identity(key, Some(status.clone()))
                .fields(
                    row,
                    &[
                        ("PrinterStatus", "Queue state code"),
                        ("WorkOffline", "Work offline"),
                        ("Default", "Default"),
                        ("DriverName", "Driver"),
                    ],
                    false,
                )
                .fields(
                    row,
                    &[("PortName", "Port"), ("DeviceID", "Device ID")],
                    true,
                )
        }
        _ => return,
    };
    out.push(item);
}
fn power_and_display(out: &mut Dataset, id: &str, row: &Value) {
    let label = first(row, &["Name", "Model", "Caption"])
        .unwrap_or_else(|| format!("Record {}", out.items.len() + 1));
    let item = match id {
        "power_status" => {
            let charge = json_u64(&row["EstimatedChargeRemaining"]).filter(|&v| v <= 100);
            let status = json_u64(&row["BatteryStatus"]);
            let supply = match status {
                Some(1 | 4 | 5) => "Discharging",
                Some(2) => "External power",
                Some(3) => "Full",
                Some(6..=9) => "Charging",
                Some(11) => "Partially charged",
                _ => "Power state unknown",
            };
            let mut cell = Item::new(
                format!("Battery {} · current charge", out.items.len() + 1),
                charge.map_or_else(|| "Charge unavailable".into(), |n| format!("{n}%")),
                supply,
            )
            .fields(
                row,
                &[
                    ("BatteryStatus", "Status code"),
                    ("TimeOnBattery", "Seconds on battery"),
                ],
                false,
            );
            if matches!(status, Some(1 | 4 | 5)) {
                cell = cell.fields(
                    row,
                    &[("EstimatedRunTime", "Estimated minutes remaining")],
                    false,
                );
            }
            if let Some(part) = charge {
                cell.mark = Mark::Ratio { part, total: 100 };
            }
            cell
        }
        "dxdiag" => {
            let display =
                field(row, "DriverVersion").unwrap_or_else(|| "Driver unavailable".into());
            let mut gpu = Item::new(label, display, "Graphics adapters")
                .identity(
                    key_fields(row, &["PNPDeviceID"]),
                    version(row, &["DriverVersion"]),
                )
                .fields(
                    row,
                    &[
                        ("CurrentHorizontalResolution", "Width in pixels"),
                        ("CurrentVerticalResolution", "Height in pixels"),
                        ("CurrentRefreshRate", "Refresh Hz"),
                        ("AdapterRAM", "Reported video memory B"),
                        ("Status", "Status"),
                        ("VideoProcessor", "Video processor"),
                    ],
                    false,
                )
                .fields(row, &[("PNPDeviceID", "Device identifier")], true);
            if let Some(size) = json_u64(&row["AdapterRAM"]).filter(|&n| n > 0) {
                gpu.mark = Mark::Rank(size);
            }
            gpu
        }
        _ => return,
    };
    out.push(item);
}
fn battery(out: &mut Dataset, v: &Value) {
    let summary = &v["battery_summary"];
    let packs = rows(&summary["installed_packs"]);
    out.clipped |= packs.len() > 16;
    for (i, row) in packs.iter().take(16).enumerate() {
        let full = battery_capacity(&row["full_charge_capacity"]);
        let design = battery_capacity(&row["design_capacity"]);
        let label = format!("Battery {}", i + 1);
        let mut item = if let Some((n, rating)) = full.zip(design) {
            Item::new(label, format!("{n} / {rating} mWh"), "Installed batteries").mark(
                Mark::Ratio {
                    part: n,
                    total: n.max(rating),
                },
            )
        } else {
            out.partial = true;
            Item::new(label, "Capacity incomplete", "Installed batteries").state(State::Unavailable)
        };
        if let Some(n) = full {
            item.add("Full charge capacity", format!("{n} mWh"), false);
        }
        if let Some(n) = design {
            item.add("Design rating", format!("{n} mWh"), false);
        }
        // A column index identifies a selection inside this report only.
        // Never carry it into another report or a live charge observation.
        out.push(item);
    }
    let hist = rows(&summary["battery_capacity_history"]);
    let Some(rating) = hist
        .last()
        .and_then(|r| battery_capacity(&r["design_capacity"]))
    else {
        return;
    };
    let mut seen = std::collections::BTreeSet::new();
    for r in hist.iter().rev().take(128) {
        if battery_capacity(&r["design_capacity"]) != Some(rating) {
            break;
        }
        let Some(full) = battery_capacity(&r["full_charge_capacity"]) else {
            out.partial = true;
            continue;
        };
        let date = field(r, "period");
        if date.as_ref().is_some_and(|s| !seen.insert(s.clone())) {
            continue;
        }
        let title = date.unwrap_or_else(|| format!("Reading {}", out.items.len() + 1));
        let mut cell = Item::new(
            title,
            format!("{full} / {rating} mWh"),
            "Full charge vs design",
        )
        .mark(Mark::Ratio {
            part: full,
            total: rating.max(full),
        });
        cell.add("Design rating", format!("{rating} mWh"), false);
        cell.add("Full charge capacity", format!("{full} mWh"), false);
        if full > rating {
            cell.add("Above rating", format!("{} mWh", full - rating), false);
        }
        out.push(cell);
    }
    out.clipped |= hist.len() > 128;
}
fn disks(out: &mut Dataset, id: &str, v: &Value) {
    if id == "disk_usage" {
        if let Some(s) = crate::guidance::StorageReading::parse(v) {
            out.partial |= s.partial();
            for (folder, n) in s.ordered() {
                out.push(
                    Item::new(
                        folder.label(),
                        format!("{} · {n} B", bytes_text(n)),
                        "Complete locations",
                    )
                    .mark(Mark::Rank(n)),
                );
            }
        }
        return;
    }
    if id == "chkdsk" {
        for d in readings::physical(v) {
            let state = match d.health {
                DeviceHealth::Healthy => State::Confirmed,
                DeviceHealth::Unknown => State::Unavailable,
                _ => State::Attention,
            };
            let mut item = Item::new(d.name, d.health.label(), "Physical devices").state(state);
            item.add("Status", d.detail, false);
            if !d.mounts.is_empty() {
                item.add("Verified mounts", d.mounts.join(", "), false);
            }
            if let Some(n) = d.temperature_c {
                item.add("Temperature", format!("{n} °C"), false);
            }
            if let Some(n) = d.wear_percent {
                item.add("Wear", format!("{n}%"), false);
                item.mark = Mark::Ratio {
                    part: n,
                    total: 100,
                };
            }
            if let Some(n) = d.capacity {
                item.add("Capacity", format!("{n} B"), false);
            }
            out.push(item);
        }
        return;
    }
    disk_inventory(out, id, v);
}
fn disk_inventory(out: &mut Dataset, id: &str, v: &Value) {
    for row in rows(v).iter().take(MAX_ITEMS) {
        match id {
            "disk_drive" => {
                let n = json_u64(&row["Size"]);
                let mut disk = Item::new(
                    field(row, "Model").unwrap_or_else(|| "Physical disk".into()),
                    n.map_or_else(|| "Size unknown".into(), bytes_text),
                    "Disk inventory",
                )
                .fields(
                    row,
                    &[
                        ("Index", "Disk index"),
                        ("Size", "Capacity B"),
                        ("Partitions", "Partitions"),
                        ("MediaType", "Media type"),
                        ("InterfaceType", "Interface"),
                        ("Status", "Reported status"),
                    ],
                    false,
                );
                if let Some(size) = n {
                    disk.mark = Mark::Rank(size);
                }
                out.push(disk);
            }
            "disk_partition" => add_range(out, row, true),
            "logical_disk" => {
                if let Some(v) = Volume::read(row) {
                    out.push(
                        Item::new(&v.name, v.free_label(), "Volume use")
                            .mark(Mark::Ratio {
                                part: v.used(),
                                total: v.capacity,
                            })
                            .fields(
                                row,
                                &[
                                    ("VolumeName", "Label"),
                                    ("FileSystem", "Filesystem"),
                                    ("Size", "Capacity B"),
                                    ("FreeSpace", "Free B"),
                                ],
                                false,
                            ),
                    );
                } else {
                    out.partial = true;
                }
            }
            "disk_fragmentation" => {
                let Some(name) = field(row, "drive") else {
                    continue;
                };
                let mut entry = Item::new(name, "Analysis unavailable", "Fragmentation")
                    .state(State::Unavailable)
                    .fields(row, &[("status", "Analysis status")], true)
                    .identity(super::analysis_key(row), None);
                if let Some(value) =
                    super::super::facts::numeric("Fragmentation", &row["fragmentation_percent"])
                {
                    entry.value.clone_from(&value.value);
                    entry.comparison =
                        crate::issue_detector::fragmentation(row).map(|n| n.to_string());
                    entry.state = if crate::issue_detector::fragmentation(row)
                        .is_some_and(|n| n > crate::issue_detector::MAX_FRAGMENTATION_PERCENT)
                    {
                        State::Attention
                    } else {
                        State::Neutral
                    };
                    if let Some((part, total)) = value.ratio() {
                        entry.mark = Mark::Ratio { part, total };
                    }
                }
                out.push(entry);
            }
            _ => {}
        }
    }
}
pub(super) fn collect(out: &mut Dataset, id: &str, v: &Value) {
    match id {
        "npu_info" => out.push(
            Item::new(
                field(v, "name").unwrap_or_else(|| "Neural processor".into()),
                field(v, "status").unwrap_or_else(|| "Unverified".into()),
                "Detection",
            )
            .fields(
                v,
                &[
                    ("detected", "Detected"),
                    ("detection_method", "Detection source"),
                ],
                false,
            ),
        ),
        "system_devices" => super::links::associations(out, v),
        "battery_report" => battery(out, v),
        "dxdiag" => {
            for row in rows(&v["video_controllers"]).iter().take(MAX_ITEMS) {
                power_and_display(out, id, row);
            }
        }
        "disk_drive" | "disk_partition" | "logical_disk" | "disk_usage" | "disk_fragmentation"
        | "chkdsk" => disks(out, id, v),
        _ => {
            for row in rows(v).iter().take(MAX_ITEMS) {
                match id {
                    "device_errors" | "media_devices" => problems(out, row, id),
                    "device_memory" => add_range(out, row, false),
                    "irq_resource" | "dma_channel" | "printer" => {
                        peripherals(out, id, row);
                    }
                    "power_status" => power_and_display(out, id, row),
                    _ => hardware(out, id, row),
                }
            }
        }
    }
}
