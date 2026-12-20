//! Presentation is separate from detection scope. A display path must
//! never enlarge an approved batch of checks.
use super::Area;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Identity,
    Groups,
    Hardware,
    Range,
    Relative,
    Capacity,
    Profile,
    Sequence,
    Inventory,
    Power,
    Network,
    Health,
    Events,
    Software,
    Protection,
    Versions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    pub id: &'static str,
    pub area: Area,
    pub title: &'static str,
    pub style: Style,
    /// Only this small subset can be compared across compatible scans.
    pub change: bool,
}
macro_rules! presentations {
    ($($id:literal $area:ident $style:ident $change:literal $title:literal),+ $(,)?) => {
        pub const SPECS:&[Spec]=&[$(Spec{id:$id,area:Area::$area,style:Style::$style,change:$change,title:$title}),+];
    };
}
presentations! {
    "performance" Performance Capacity false "Resource snapshot",
    "processes" Performance Relative false "Memory by process",
    "boot_performance" Performance Sequence false "Boots and measured delays",
    "startup_command" Performance Inventory true "Startup entries",
    "installed_programs" Performance Software true "Installed programs",
    "store_apps" Performance Software true "Store packages",
    "processor" Hardware Hardware false "Processor topology",
    "physical_memory" Hardware Relative false "Memory modules",
    "dxdiag" Hardware Hardware true "Graphics adapters",
    "npu_info" Hardware Hardware false "Neural processor",
    "power_status" Hardware Power false "Charge and power",
    "battery_report" Hardware Power false "Battery capacity",
    "device_errors" Hardware Hardware true "Device problems",
    "system_devices" Hardware Groups false "Device associations",
    "baseboard" Hardware Identity false "Motherboard",
    "bios" Hardware Versions true "Firmware",
    "printer" Hardware Hardware true "Print queues",
    "media_devices" Hardware Hardware true "Audio and Bluetooth",
    "device_memory" Hardware Range false "Device address ranges",
    "dma_channel" Hardware Groups false "DMA assignments",
    "irq_resource" Hardware Groups false "Interrupt lines",
    "drivers_list" Hardware Versions true "Device drivers",
    "system_driver" Hardware Inventory true "Driver start modes",
    "driver_verifier" Hardware Profile false "Verifier settings",
    "network_adapter" Network Network true "Network interfaces",
    "network_path" Network Network false "Connection path",
    "ipconfig" Network Network true "IP configuration",
    "hosts_file" Network Inventory true "Local name mappings",
    "dsregcmd" Network Identity true "Domain registration",
    "logical_disk" Storage Capacity false "Volume capacity",
    "disk_drive" Storage Relative false "Physical drives",
    "disk_partition" Storage Range false "Partition layout",
    "disk_usage" Storage Relative false "Measured locations",
    "disk_fragmentation" Storage Capacity true "Drive analysis",
    "chkdsk" Storage Health false "Physical health",
    "event_logs" Stability Events false "System and application events",
    "event_codes_critical" Stability Relative false "Critical event groups",
    "sleep_history" Stability Sequence false "Sleep and wake intervals",
    "services" Stability Inventory true "Service state by startup mode",
    "scheduled_tasks" Stability Inventory true "Task scheduler",
    "minidump" Stability Events false "Crash evidence",
    "comp_system" Stability Identity true "Computer",
    "os_info" Stability Identity true "Windows build",
    "systeminfo" Stability Identity true "System inventory",
    "environment" Stability Inventory true "Environment variables",
    "dism_health" Stability Health false "Windows image quick flag",
    "dism_scan_health" Stability Health false "Windows image deep check",
    "windows_update" Updates Events false "Installation history",
    "windows_update_events" Updates Sequence false "Attempts by package",
    "pending_reboot" Updates Profile false "Restart requirements",
    "defender_health" Security Protection true "Protection freshness",
    "defender_status" Security Protection true "Registered providers",
    "firewall_status" Security Profile true "Firewall profiles",
}

#[must_use]
pub fn spec(id: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.id == id)
}

/// Free-form output from these sources can contain paths, addresses, local
/// identifiers, command lines or environment values. Keep it opt-in even
/// while the issue worker is still preparing the structured view.
#[must_use]
pub fn private_source(id: &str) -> bool {
    matches!(
        id,
        "environment"
            | "startup_command"
            | "ipconfig"
            | "network_adapter"
            | "network_path"
            | "hosts_file"
            | "dsregcmd"
            | "installed_programs"
            | "store_apps"
            | "services"
            | "scheduled_tasks"
            | "media_devices"
            | "device_errors"
            | "minidump"
            | "system_devices"
            | "printer"
            | "system_driver"
            | "event_logs"
            | "comp_system"
            | "systeminfo"
            | "baseboard"
            | "bios"
            | "physical_memory"
            | "disk_drive"
            | "disk_fragmentation"
            | "logical_disk"
            | "chkdsk"
            | "drivers_list"
            | "dxdiag"
            | "battery_report"
            | "driver_verifier"
            | "processes"
    )
}
