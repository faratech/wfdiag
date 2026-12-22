//! Machine identity, programs and workload inventories. Full commands,
//! environment values and file paths are restricted to a local reveal.
use super::{
    Dataset, Item, MAX_ITEMS, Mark, State, Value, field, first, json_u64, key_fields, opaque_id,
    rows, unique_key, version,
};
use crate::guidance::readings::bytes_text;

fn section_rows(out: &mut Dataset, id: &str, data: &Value, group: &str, keys: &[(&str, &str)]) {
    for &(k, label) in keys {
        if let Some(value) = field(data, k) {
            let mut item = Item::new(label, &value, group)
                .identity(opaque_id(&[id, group, k]), version(data, &[k]));
            if k == "TotalPhysicalMemory"
                && let Some(bytes) = json_u64(&data[k])
            {
                item.value = format!("{} · {bytes} B", bytes_text(bytes));
            }
            out.push(item);
        }
    }
}
fn manifest(out: &mut Dataset, id: &str, v: &Value) {
    let one = rows(v).first().unwrap_or(v);
    let mut section =
        |data: &Value, group: &str, keys: &[(&str, &str)]| section_rows(out, id, data, group, keys);
    match id {
        "os_info" => section(
            one,
            "Windows",
            &[
                ("Caption", "Edition"),
                ("Version", "Version"),
                ("BuildNumber", "Build"),
                ("OSArchitecture", "Architecture"),
                ("LastBootUpTime", "Last boot"),
                ("InstallDate", "Installation"),
            ],
        ),
        "comp_system" => section(
            one,
            "This PC",
            &[
                ("Manufacturer", "Manufacturer"),
                ("Model", "Model"),
                ("SystemFamily", "Device family"),
                ("SystemType", "Type"),
                ("NumberOfProcessors", "Processors"),
                ("NumberOfLogicalProcessors", "Logical processors"),
                ("TotalPhysicalMemory", "Physical memory"),
            ],
        ),
        "bios" => section(
            one,
            "Firmware",
            &[
                ("Manufacturer", "Manufacturer"),
                ("SMBIOSBIOSVersion", "Revision"),
                ("ReleaseDate", "Release date"),
                ("Version", "Version"),
            ],
        ),
        "systeminfo" => {
            section(
                v,
                "CPU",
                &[
                    ("cpu_name", "Processor"),
                    ("architecture", "Architecture"),
                    ("processor_count", "Logical processors"),
                ],
            );
            section(
                &v["processor_info"],
                "CPU topology",
                &[
                    ("processor_count", "Processors"),
                    ("architecture", "Architecture code"),
                    ("processor_revision", "Revision"),
                    ("processor_level", "Level"),
                ],
            );
            let mut release = v["windows_version_details"].clone();
            // Older scans kept the registry's name for Windows 11.
            if let Some(name) = release["ProductName"].as_str() {
                let build = release["CurrentBuild"].as_str();
                release["ProductName"] = crate::evidence::product_name(name, build).into();
            }
            section(
                &release,
                "Build",
                &[
                    ("ProductName", "Windows"),
                    ("EditionID", "Edition"),
                    ("DisplayVersion", "Release"),
                    ("CurrentBuild", "Build"),
                    ("UBR", "Build revision"),
                ],
            );
            section(
                &v["os_version"],
                "Operating system",
                &[
                    ("Caption", "Edition"),
                    ("OSArchitecture", "Architecture"),
                    ("Version", "Version"),
                    ("BuildNumber", "Build"),
                ],
            );
            section(
                &v["computer_system"],
                "Hardware",
                &[
                    ("Manufacturer", "Manufacturer"),
                    ("Model", "Model"),
                    ("TotalPhysicalMemory", "Physical memory"),
                ],
            );
        }
        _ => {}
    }
}

fn program(row: &Value, store: bool) -> Option<Item> {
    let name = first(row, &["DisplayName", "Name"])?;
    let publisher = field(row, "Publisher").unwrap_or_else(|| "Publisher unknown".into());
    let vkey = if store { "Version" } else { "DisplayVersion" };
    let revision = version(row, &[vkey]);
    let key = unique_key(row, "InstallationRef");
    let mut item = Item::new(
        name,
        revision.as_deref().unwrap_or("Version unavailable"),
        publisher,
    )
    .fields(
        row,
        &[
            ("InstallDate", "Installation date"),
            ("Scope", "Scope"),
            ("Name", "Package name"),
        ],
        false,
    )
    .fields(
        row,
        &[
            ("InstallLocation", "Installation folder"),
            ("PackageFullName", "Full package"),
        ],
        true,
    );
    if let Some(scope) = field(row, "Scope") {
        item.label = format!("{} · {scope}", item.label);
    }
    Some(item.identity(key, revision))
}
fn driver(row: &Value) -> Option<Item> {
    let name = first(row, &["DeviceName", "Name"])?;
    let version = version(row, &["DriverVersion"]);
    let (signature, state) = match row["IsSigned"].as_bool() {
        Some(true) => ("Signed", State::Neutral),
        Some(false) => ("Reported unsigned", State::Attention),
        None => ("Signature unknown", State::Unavailable),
    };
    Some(
        Item::new(
            name,
            format!(
                "{} · {signature}",
                version.as_deref().unwrap_or("Version unavailable")
            ),
            field(row, "DeviceClass").unwrap_or_else(|| "No class reported".into()),
        )
        .identity(
            unique_key(row, "DeviceRef").or_else(|| key_fields(row, &["DeviceID"])),
            version,
        )
        .state(state)
        .fields(
            row,
            &[
                ("DriverProviderName", "Provider"),
                ("Signer", "Signer"),
                ("DriverDate", "Driver date"),
                ("InfName", "INF"),
                ("DriverVersion", "Version"),
            ],
            false,
        )
        .fields(row, &[("DeviceID", "Device identifier")], true),
    )
}
fn service(row: &Value) -> Option<Item> {
    let name = field(row, "Name")?;
    let mode = field(row, "StartMode").unwrap_or_else(|| "Mode unknown".into());
    let state = field(row, "State");
    let group = format!("{mode} · {}", state.as_deref().unwrap_or("Unknown"));
    let item = Item::new(name, state.as_deref().unwrap_or("State unavailable"), group)
        .state(if state.is_none() {
            State::Unavailable
        } else {
            State::Neutral
        })
        .fields(
            row,
            &[
                ("DisplayName", "Display name"),
                ("StartMode", "Start mode"),
                ("Status", "Status"),
            ],
            false,
        )
        .fields(row, &[("PathName", "Local command")], true);
    Some(item.identity(
        key_fields(row, &["Name"]),
        version(row, &["State", "StartMode"]),
    ))
}

fn startup_group(row: &Value) -> &'static str {
    if !crate::issue_detector::registered_for_sign_in(row) {
        "Windows service accounts"
    } else if row["Enabled"] == false {
        "Turned off"
    } else {
        "At sign-in"
    }
}

fn entry(id: &str, row: &Value) -> Option<Item> {
    match id {
        "services" | "system_driver" => service(row),
        "installed_programs" | "store_apps" => program(row, id == "store_apps"),
        "drivers_list" => driver(row),
        "scheduled_tasks" => {
            let state = field(row, "State").unwrap_or_else(|| "Unknown".into());
            let path = field(row, "TaskPath").or_else(|| field(row, "Path"));
            Some(
                Item::new(
                    first(row, &["TaskName", "Name"])?,
                    &state,
                    path.as_deref()
                        .and_then(|p| p.rsplit_once('\\'))
                        .map(|(dir, _)| dir)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Root"),
                )
                .identity(key_fields(row, &["TaskPath"]), version(row, &["State"]))
                .fields(
                    row,
                    &[
                        ("LastTaskResult", "Last result"),
                        ("LastResult", "Last result"),
                        ("LastRunTime", "Last run"),
                        ("NextRunTime", "Next run"),
                        ("Enabled", "Enabled"),
                    ],
                    false,
                )
                .fields(row, &[("TaskPath", "Task path")], true),
            )
        }
        "startup_command" => {
            let label = field(row, "Name")?;
            let location = field(row, "Location").unwrap_or_else(|| "Location unavailable".into());
            Some(
                Item::new(label, "Startup item", startup_group(row))
                    .identity(
                        key_fields(row, &["Name", "Location", "User"]),
                        key_fields(row, &["Command"]),
                    )
                    .fields(row, &[("Command", "Command"), ("User", "User")], true)
                    .with_location(location),
            )
        }
        "environment" => {
            let scope = match row["SystemVariable"].as_bool() {
                Some(true) => "System",
                Some(false) => "User",
                None => "Scope unavailable",
            };
            let key = match row["SystemVariable"].as_bool() {
                Some(true) => key_fields(row, &["Name"]).and_then(|n| opaque_id(&[scope, &n])),
                Some(false) => {
                    key_fields(row, &["Name", "UserName"]).and_then(|n| opaque_id(&[scope, &n]))
                }
                None => None,
            };
            // Compare the presence of a name only. Never fingerprint, persist
            // or expose the value through search or a comparison label.
            Some(
                Item::new(field(row, "Name")?, "Value hidden", scope)
                    .identity(key, Some(scope.into()))
                    .fields(
                        row,
                        &[("VariableValue", "Local value"), ("UserName", "Owner")],
                        true,
                    ),
            )
        }
        "processes" => {
            let size = json_u64(&row["WorkingSetSize"])?;
            let label = format!(
                "{} · PID {}",
                field(row, "Name")?,
                json_u64(&row["ProcessId"])?
            );
            Some(
                Item::new(
                    label,
                    format!("{} · {size} B", bytes_text(size)),
                    "Working set at scan",
                )
                .mark(Mark::Rank(size))
                .fields(
                    row,
                    &[
                        ("ThreadCount", "Threads"),
                        ("HandleCount", "Handles"),
                        ("CreationDate", "Creation time"),
                        ("ParentProcessId", "Parent PID"),
                    ],
                    false,
                ),
            )
        }
        _ => None,
    }
}

impl Item {
    fn with_location(mut self, value: String) -> Self {
        self.add("Startup location", value, true);
        self
    }
}
pub(super) fn collect(out: &mut Dataset, id: &str, v: &Value) {
    if matches!(id, "os_info" | "comp_system" | "systeminfo" | "bios") {
        manifest(out, id, v);
        return;
    }
    if id == "driver_verifier" {
        if let Some(name) = field(v, "status") {
            out.push(
                Item::new("Driver Verifier", name, "Read-only settings").fields(
                    v,
                    &[("verifier_flags", "Flags"), ("boot_mode", "Boot mode")],
                    false,
                ),
            );
        }
        for name in rows(&v["verified_drivers"])
            .iter()
            .take(MAX_ITEMS - 1)
            .filter_map(|row| row.as_str())
        {
            if let Some(s) = super::clean(name, 200) {
                out.push(Item::new(s, "Monitored", "Selected drivers"));
            }
        }
        return;
    }
    if id == "performance" {
        return;
    }
    if matches!(id, "store_apps" | "installed_programs")
        && (rows(v).is_empty() || rows(v).iter().any(|r| r["InventoryComplete"] != true))
    {
        out.partial = true;
    }
    // Task Scheduler returns a bounded inventory of enabled tasks.
    if id == "scheduled_tasks" {
        out.partial = true;
    }
    if v.as_array().is_none() {
        out.partial = true;
    }
    for row in rows(v).iter().take(MAX_ITEMS) {
        if let Some(item) = entry(id, row) {
            out.push(item);
        } else {
            out.partial = true;
        }
    }
    if id == "processes" {
        out.items
            .sort_by_key(|r| std::cmp::Reverse(if let Mark::Rank(v) = r.mark { v } else { 0 }));
    }
}
