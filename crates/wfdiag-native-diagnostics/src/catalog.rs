//! The diagnostic task catalog and the task-id dispatch table.
//!
//! `run_diagnostic_task` surfaces collector errors inside the returned
//! `TaskResult`; the one fallible helper here forwards its message verbatim, so
//! a `# Errors` section would only restate it.
#![allow(clippy::missing_errors_doc)]

use crate::native_diagnostics::NativeDiagnostics;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticTask {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub admin_required: bool,
}

pub use wfdiag_native_issues::TaskResult;

/// Builds a successful/failed [`TaskResult`] without touching the system.
///
/// Test-support constructor kept `pub` (rather than `#[cfg(test)]`) because it
/// is used from the Tauri shell's own test modules, which live in a different
/// crate and therefore never see this crate's `cfg(test)`.
#[must_use]
pub fn task_result(success: bool, output: String, duration_ms: u64) -> TaskResult {
    TaskResult {
        success,
        output,
        error: None,
        duration_ms,
    }
}

// One flat, auditable table: every shipped task id, name, category and admin
// requirement in a single place.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn get_all_tasks() -> Vec<DiagnosticTask> {
    vec![
        // System Information
        DiagnosticTask {
            id: "comp_system".to_string(),
            name: "Computer System".to_string(),
            description: "Computer system information".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "os_info".to_string(),
            name: "Operating System".to_string(),
            description: "Operating system details".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "bios".to_string(),
            name: "BIOS".to_string(),
            description: "BIOS information".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "baseboard".to_string(),
            name: "Motherboard".to_string(),
            description: "Motherboard details".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "processor".to_string(),
            name: "Processor".to_string(),
            description: "CPU information".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "physical_memory".to_string(),
            name: "Physical Memory".to_string(),
            description: "RAM modules information".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "device_memory".to_string(),
            name: "Device Memory Address".to_string(),
            description: "Memory address ranges".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "dma_channel".to_string(),
            name: "DMA Channels".to_string(),
            description: "Direct Memory Access channels".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "irq_resource".to_string(),
            name: "IRQ Resources".to_string(),
            description: "Interrupt request resources".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "npu_info".to_string(),
            name: "NPU (Neural Processing Unit)".to_string(),
            description: "AI accelerator / Neural Processing Unit detection".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "disk_drive".to_string(),
            name: "Disk Drives".to_string(),
            description: "Physical disk information".to_string(),
            category: "Storage".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "disk_partition".to_string(),
            name: "Disk Partitions".to_string(),
            description: "Partition information".to_string(),
            category: "Storage".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "logical_disk".to_string(),
            name: "Logical Disks".to_string(),
            description: "Logical disk drives with free space".to_string(),
            category: "Storage".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "disk_usage".to_string(),
            name: "Disk Space Breakdown".to_string(),
            description: "What is using space on the system drive: Downloads, temporary files, the Recycle Bin, the Windows Update cache, Windows.old and other well-known consumers".to_string(),
            category: "Storage".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "disk_fragmentation".to_string(),
            name: "Disk Fragmentation".to_string(),
            description: "Analyze disk fragmentation".to_string(),
            category: "Storage".to_string(),
            admin_required: true,
        },
        DiagnosticTask {
            id: "system_devices".to_string(),
            name: "System Devices".to_string(),
            description: "All system devices".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "network_adapter".to_string(),
            name: "Network Adapters".to_string(),
            description: "Network interface cards".to_string(),
            category: "Network".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "network_path".to_string(),
            name: "Network Connectivity Test (sends 3 small probes)".to_string(),
            description: "Pings your router, connects to 1.1.1.1 and 8.8.8.8 on port 443, and resolves www.msftconnecttest.com; requires one-time approval or connectivity tests enabled in Settings".to_string(),
            category: "Network".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "printer".to_string(),
            name: "Printers".to_string(),
            description: "Installed printers".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "environment".to_string(),
            name: "Environment Variables".to_string(),
            description: "System environment variables".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "boot_performance".to_string(),
            name: "Startup Impact".to_string(),
            description: "Measured boot durations and delays attributed to applications or services by Windows".to_string(),
            category: "Performance".to_string(),
            admin_required: true,
        },
        DiagnosticTask {
            id: "power_status".to_string(),
            name: "Battery and Power".to_string(),
            description: "Current charge, battery status and reported time remaining".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "media_devices".to_string(),
            name: "Audio and Bluetooth".to_string(),
            description: "Status and problem codes for sound, audio endpoints and Bluetooth devices".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "startup_command".to_string(),
            name: "Startup Commands".to_string(),
            description: "Programs that run at startup".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "system_driver".to_string(),
            name: "System Drivers".to_string(),
            description: "Installed system drivers".to_string(),
            category: "Drivers".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "dxdiag".to_string(),
            name: "DirectX Diagnostics".to_string(),
            description: "DirectX and graphics information".to_string(),
            category: "Graphics".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "systeminfo".to_string(),
            name: "System Information".to_string(),
            description: "Comprehensive system information".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "drivers_list".to_string(),
            name: "Driver List".to_string(),
            description: "All installed drivers with versions".to_string(),
            category: "Drivers".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "event_logs".to_string(),
            name: "Event Logs".to_string(),
            description: "System and Application event logs".to_string(),
            category: "Logs".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "ipconfig".to_string(),
            name: "Network Configuration".to_string(),
            description: "IP configuration details".to_string(),
            category: "Network".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "installed_programs".to_string(),
            name: "Installed Programs".to_string(),
            description: "List of installed software".to_string(),
            category: "Software".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "store_apps".to_string(),
            name: "Windows Store Apps".to_string(),
            description: "Microsoft Store applications (requires Administrator)".to_string(),
            category: "Software".to_string(),
            admin_required: true,
        },
        DiagnosticTask {
            id: "services".to_string(),
            name: "System Services".to_string(),
            description: "Windows services status".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "processes".to_string(),
            name: "Running Processes".to_string(),
            description: "Currently running processes".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "performance".to_string(),
            name: "Performance Data".to_string(),
            description: "System performance counters".to_string(),
            category: "Performance".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "hosts_file".to_string(),
            name: "HOSTS File".to_string(),
            description: "DNS hosts file contents".to_string(),
            category: "Network".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "dsregcmd".to_string(),
            name: "Domain Registration".to_string(),
            description: "Domain join status".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "scheduled_tasks".to_string(),
            name: "Scheduled Tasks".to_string(),
            description: "Windows Task Scheduler tasks".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "windows_update".to_string(),
            name: "Windows Update History".to_string(),
            description: "Installed Windows updates and hotfix history".to_string(),
            category: "Logs".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "defender_health".to_string(),
            name: "Microsoft Defender Health".to_string(),
            description: "Defender's running mode, real-time protection, signature age and last scan age".to_string(),
            category: "Security".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "windows_update_events".to_string(),
            name: "Windows Update Failures".to_string(),
            description: "Windows Update install and download failures from the last 30 days, with each error code decoded".to_string(),
            category: "Logs".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "sleep_history".to_string(),
            name: "Sleep and wake history".to_string(),
            description: "Read recent sleep, wake and restart events and the last reported wake source".to_string(),
            category: "Logs".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "event_codes_critical".to_string(),
            name: "Critical Event Codes".to_string(),
            description: "Crash, disk and hardware error events (7 days)".to_string(),
            category: "Logs".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "pending_reboot".to_string(),
            name: "Restart Requirements".to_string(),
            description: "Windows restart markers and deferred file operations".to_string(),
            category: "System".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "device_errors".to_string(),
            name: "Device Errors".to_string(),
            description: "Devices with Device Manager problem codes".to_string(),
            category: "Hardware".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "defender_status".to_string(),
            name: "Antivirus Status".to_string(),
            description: "Antivirus products and their state".to_string(),
            category: "Security".to_string(),
            admin_required: false,
        },
        DiagnosticTask {
            id: "firewall_status".to_string(),
            name: "Firewall Status".to_string(),
            description: "Check firewall status".to_string(),
            category: "Security".to_string(),
            admin_required: false,
        },
        // Admin-only tasks
        DiagnosticTask {
            id: "chkdsk".to_string(),
            name: "Disk Check".to_string(),
            description: "Check disk for errors (read-only)".to_string(),
            category: "Storage".to_string(),
            admin_required: true,
        },
        DiagnosticTask {
            id: "dism_health".to_string(),
            name: "DISM Health Check".to_string(),
            description: "Quick Windows image health status".to_string(),
            category: "System".to_string(),
            admin_required: true,
        },
        DiagnosticTask {
            id: "dism_scan_health".to_string(),
            name: "DISM Deep Health Scan".to_string(),
            description: "Thorough Windows image corruption scan (can take several minutes)"
                .to_string(),
            category: "System".to_string(),
            admin_required: true,
        },
        DiagnosticTask {
            id: "battery_report".to_string(),
            name: "Battery Report".to_string(),
            description: "Battery usage statistics".to_string(),
            category: "Hardware".to_string(),
            admin_required: true,
        },
        DiagnosticTask {
            id: "driver_verifier".to_string(),
            name: "Driver Verifier".to_string(),
            description: "Driver verifier settings".to_string(),
            category: "Drivers".to_string(),
            admin_required: true,
        },
        DiagnosticTask {
            id: "minidump".to_string(),
            name: "BSOD Minidumps".to_string(),
            description: "Blue screen crash dumps".to_string(),
            category: "Debug".to_string(),
            admin_required: true,
        },
    ]
}

// Synchronous wrapper for running diagnostic tasks (used by OpenAI integration)
pub fn run_diagnostic_task_sync(task_id: &str) -> Result<TaskResult, String> {
    // Use block_in_place to run the async function in the current runtime
    tokio::task::block_in_place(|| {
        // Get the current runtime handle
        let handle = tokio::runtime::Handle::current();

        // Block on the async function using the current runtime
        handle.block_on(async { Ok(run_diagnostic_task(task_id).await) })
    })
}

pub async fn run_diagnostic_task(task_id: &str) -> TaskResult {
    run_scoped_task(
        task_id,
        std::sync::Arc::new(|| true),
        None,
        crate::network_path::AdapterFields::Inventory,
    )
    .await
}

// One exhaustive task-id dispatch table plus its command fallbacks; splitting it
// would only hide which ids are handled. `as_millis()` never exceeds u64 for a
// single task run.
#[allow(clippy::too_many_lines, clippy::cast_possible_truncation)]
pub(crate) async fn run_scoped_task(
    task_id: &str,
    permitted: crate::network_path::ProbePermit,
    progress: Option<tokio::sync::watch::Sender<u16>>,
    adapter_fields: crate::network_path::AdapterFields,
) -> TaskResult {
    let start = std::time::Instant::now();

    // Run native diagnostics in a blocking task to avoid blocking the async
    // runtime, and never wait past the task's deadline (`deadlines`): a stuck
    // collector must not park the scan at N-1 of N.
    let task_id_owned = task_id.to_string();
    let deadline = crate::deadlines::task_deadline(task_id);
    let collector = tokio::task::spawn_blocking(move || {
        let diagnostics = match NativeDiagnostics::new() {
            Ok(d) => d,
            Err(e) => return Err(e),
        };

        match task_id_owned.as_str() {
            "comp_system" => diagnostics.run_wmi_query("Win32_ComputerSystem", None),
            "os_info" => diagnostics.get_operating_system_info(),
            "bios" => diagnostics.run_wmi_query("Win32_BIOS", None),
            "baseboard" => diagnostics.run_wmi_query("Win32_BaseBoard", None),
            // `LoadPercentage` samples the processor for a second. The load at
            // scan time is in `performance`; History ignores it here anyway.
            "processor" => diagnostics.run_wmi_query_without("Win32_Processor", &["LoadPercentage"]),
            "physical_memory" => diagnostics.run_wmi_query("Win32_PhysicalMemory", None),
            "device_memory" => diagnostics.run_wmi_query("Win32_DeviceMemoryAddress", None),
            "dma_channel" => diagnostics.run_wmi_query("Win32_DMAChannel", None),
            "irq_resource" => diagnostics.run_wmi_query("Win32_IRQResource", None),
            "npu_info" => Ok(crate::native_monitor::get_npu_diagnostic_info()),
            "disk_drive" => diagnostics.run_wmi_query("Win32_DiskDrive", None),
            "disk_partition" => diagnostics.run_wmi_query("Win32_DiskPartition", None),
            "logical_disk" => diagnostics.get_native_disk_space(),
            "disk_fragmentation" => diagnostics.get_disk_fragmentation(),
            "system_devices" => diagnostics.run_wmi_query("Win32_SystemDevices", None),
            "network_adapter" => NativeDiagnostics::network_adapters(adapter_fields),
            "printer" => diagnostics.run_wmi_query("Win32_Printer", None),
            "environment" => diagnostics.run_wmi_query("Win32_Environment", None),
            "boot_performance" => diagnostics.get_boot_performance(),
            "power_status" => diagnostics.run_wmi_custom_query(
                "SELECT BatteryStatus, EstimatedChargeRemaining, EstimatedRunTime, TimeOnBattery FROM Win32_Battery", None,
            ),
            "media_devices" => diagnostics.run_wmi_custom_query(
                "SELECT Name, PNPClass, Status, ConfigManagerErrorCode FROM Win32_PnPEntity WHERE PNPClass='MEDIA' OR PNPClass='AudioEndpoint' OR PNPClass='Bluetooth'", None,
            ),
            "startup_command" => diagnostics.run_wmi_query("Win32_StartupCommand", None),
            "system_driver" => diagnostics.run_wmi_query("Win32_SystemDriver", None),
            "systeminfo" => diagnostics.get_native_system_info(),
            "drivers_list" => diagnostics.get_drivers(),
            "event_logs" => diagnostics.get_event_logs(),
            "installed_programs" => diagnostics.get_installed_programs(),
            "services" => diagnostics.get_native_services(),
            "processes" => diagnostics.run_wmi_custom_query(
                "SELECT ProcessId, Name, ParentProcessId, ThreadCount, HandleCount, WorkingSetSize, VirtualSize, KernelModeTime, UserModeTime FROM Win32_Process",
                None,
            ),
            "dxdiag" => diagnostics.run_dxdiag(),
            "battery_report" => diagnostics.get_battery_report(),
            "minidump" => diagnostics.get_minidumps(),
            "chkdsk" => diagnostics.get_disk_health(),
            "dism_health" => diagnostics.run_dism_health(),
            "dism_scan_health" => NativeDiagnostics::scan_image(permitted.as_ref(), &mut |amount| {
                if let Some(progress) = &progress { let _ = progress.send(amount); }
            }),
            "ipconfig" => diagnostics.run_ipconfig(),
            "hosts_file" => diagnostics.read_hosts_file(),
            "dsregcmd" => diagnostics.run_dsregcmd(),
            "windows_update" => diagnostics.get_windows_update_history(),
            "windows_update_events" => diagnostics.get_windows_update_events(),
            "disk_usage" => diagnostics.get_disk_usage(),
            "defender_health" => diagnostics.get_defender_health(),
            "network_path" => diagnostics.get_network_path(permitted),
            "sleep_history" => diagnostics.get_sleep_history(),
            "event_codes_critical" => diagnostics.get_critical_event_codes(),
            "pending_reboot" => diagnostics.get_pending_reboot(),
            "device_errors" => diagnostics.get_device_errors(),
            "defender_status" => diagnostics.get_defender_status(),
            "firewall_status" => diagnostics.get_firewall_status(),
            "store_apps" => diagnostics.get_store_apps(),
            "performance" => diagnostics.get_performance_data(),
            "scheduled_tasks" => diagnostics.get_scheduled_tasks(),
            "driver_verifier" => diagnostics.get_driver_verifier(),
            _ => Err(anyhow::anyhow!("Not implemented in native diagnostics")),
        }
    });
    let native_result = match tokio::time::timeout(deadline, collector).await {
        Ok(joined) => joined.unwrap_or_else(|_| Err(anyhow::anyhow!("Task panicked"))),
        Err(_elapsed) => {
            let task_name = get_all_tasks()
                .into_iter()
                .find(|task| task.id == task_id)
                .map_or_else(|| task_id.to_string(), |task| task.name);
            return TaskResult {
                success: false,
                output: String::new(),
                error: Some(crate::deadlines::deadline_error(&task_name, deadline)),
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }
    };

    let result = match native_result {
        Ok(json_value) => TaskResult {
            success: true,
            output: serde_json::to_string(&json_value).unwrap_or_else(|_| json_value.to_string()),
            error: None,
            duration_ms: 0,
        },
        Err(e) => {
            // Log the native diagnostic error for debugging
            let error_msg = format!("{e:?}");
            eprintln!("Native diagnostic failed for {task_id}: {error_msg}");

            // The command fallback shares the task's remaining deadline: an
            // unbounded second command after a failed collector held the scan
            // slot for deadline + executor timeout (2026-09-03 audit). There
            // is no `dism_scan_health` fallback any more - its native path IS
            // that command, so re-running a full /scanhealth after it just
            // failed only multiplied the wait.
            let task_name = get_all_tasks()
                .into_iter()
                .find(|task| task.id == task_id)
                .map_or_else(|| task_id.to_string(), |task| task.name);
            let remaining = deadline.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return TaskResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Native diagnostic failed: {error_msg}")),
                    duration_ms: start.elapsed().as_millis() as u64,
                };
            }
            let fallback_id = task_id.to_string();
            let fallback_error = error_msg.clone();
            let fallback = tokio::task::spawn_blocking(move || match fallback_id.as_str() {
                "ipconfig" => run_command("ipconfig", &["/all"]),
                "hosts_file" => read_hosts_file(),
                "dsregcmd" => run_command("dsregcmd", &["/status"]),
                // Neither image check may rerun its identical command or
                // substitute unparsed output for a failed health verdict.
                "driver_verifier" => run_command("verifier", &["/querysettings"]),
                // These now have native implementations, return detailed error
                _ if get_all_tasks().iter().any(|task| task.id == fallback_id) => TaskResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Native diagnostic failed: {fallback_error}")),
                    duration_ms: 0,
                },
                _ => TaskResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Unknown task: {fallback_id}")),
                    duration_ms: 0,
                },
            });
            match tokio::time::timeout(remaining, fallback).await {
                Ok(joined) => joined.unwrap_or_else(|_| TaskResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Native diagnostic failed: {error_msg}")),
                    duration_ms: 0,
                }),
                Err(_elapsed) => TaskResult {
                    success: false,
                    output: String::new(),
                    error: Some(crate::deadlines::deadline_error(&task_name, deadline)),
                    duration_ms: start.elapsed().as_millis() as u64,
                },
            }
        }
    };

    let mut result = result;
    result.duration_ms = start.elapsed().as_millis() as u64;
    result
}

fn run_command(cmd: &str, args: &[&str]) -> TaskResult {
    // Use secure command execution
    let executor = wfdiag_native_core::security::SecureCommandExecutor::new();
    match executor.execute_command(cmd, args) {
        Ok(output) => {
            let output_str = decode_command_output(&output.stdout);
            let error_str = decode_command_output(&output.stderr);

            TaskResult {
                success: output.status.success(),
                output: output_str,
                error: if error_str.is_empty() {
                    None
                } else {
                    Some(error_str)
                },
                duration_ms: 0,
            }
        }
        Err(e) => TaskResult {
            success: false,
            output: String::new(),
            error: Some(e.to_string()),
            duration_ms: 0,
        },
    }
}

#[cfg(windows)]
fn decode_command_output(bytes: &[u8]) -> String {
    wfdiag_native_core::security::decode_windows_output(bytes)
}

#[cfg(not(windows))]
fn decode_command_output(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

fn read_hosts_file() -> TaskResult {
    let hosts_path = Path::new("C:\\Windows\\System32\\drivers\\etc\\hosts");

    match fs::read_to_string(hosts_path) {
        Ok(content) => TaskResult {
            success: true,
            output: content,
            error: None,
            duration_ms: 0,
        },
        Err(e) => TaskResult {
            success: false,
            output: String::new(),
            error: Some(format!("Failed to read hosts file: {e}")),
            duration_ms: 0,
        },
    }
}
