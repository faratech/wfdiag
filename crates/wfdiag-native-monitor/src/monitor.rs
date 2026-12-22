//! Native Windows system monitoring using Windows APIs instead of sysinfo crate.
//! Optimized with aggressive caching for fluid, low-CPU monitoring.

#![cfg(windows)]
// Telemetry sampling of bounded values. This module's job is turning Win32/PDH/
// D3DKMT counters into the numbers the UI displays: percentages clamped to
// 0..=100, byte counts scaled to MB/GB, per-second rates - and back into the
// fixed-width fields the Win32 structs define (`size_of` values and buffer
// lengths the same APIs already cap at `u32`, `u16` ports carried in `u32`
// fields). The precision these casts drop is far below the resolution of the
// sampled counters themselves, and every truncation is of a value the API
// contract already bounds. Spelling that out per-cast would add ~40 attributes
// across the file without changing a single emitted number, so the two cast
// lints are allowed module-wide; the sign-changing casts are NOT - those stay
// per-function so each one keeps its own justification.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "telemetry sampling of bounded values; see comment above"
)]

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio::time::interval;
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetExtendedTcpTable, GetExtendedUdpTable, GetIfTable2, MIB_IF_ROW2,
    MIB_IF_TABLE2, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
};
use windows::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::GetActiveProcessorGroupCount;
use windows::core::PCWSTR;

// Drive type constants
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOVABLE: u32 = 2;

// ============================================================================
// STATIC CACHES - These values never change and are computed once
// ============================================================================

/// CPU count - never changes
static CPU_COUNT: OnceLock<usize> = OnceLock::new();

/// Every active logical processor. `GetSystemInfo` describes only one
/// processor group, so a PC with more than 64 of them would be measured
/// against a fraction of its processors.
fn processor_count() -> usize {
    crate::inventory::processors().max(1) as usize
}

/// CPU frequency in MHz - rarely changes, cached for session
static CPU_FREQUENCY: OnceLock<u64> = OnceLock::new();

/// NPU info - detected once at startup
/// Uses Option to allow non-blocking check
static NPU_INFO: OnceLock<(bool, Option<String>)> = OnceLock::new();

/// Prevents duplicate slow DXCore/WMI NPU detection work.
static NPU_DETECTION_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// NPU LUID for utilization queries
static NPU_LUID: OnceLock<Option<String>> = OnceLock::new();

/// Total physical memory - never changes
static TOTAL_MEMORY: OnceLock<u64> = OnceLock::new();

// ============================================================================
// DATA STRUCTURES
// ============================================================================

/// Selects the work owned by the one-second system telemetry loop.
///
/// `Legacy` preserves the Tauri monitor contract, including its small
/// `top_processes` projection. Native shells should use `SystemOnly` and let
/// the Processes screen request its independent two-second snapshot instead.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum MonitorProfile {
    Legacy {
        include_process_adapter_stats: bool,
    },
    SystemOnly,
    /// One bounded user-requested recording, including per-process metrics.
    Recording,
}

impl Default for MonitorProfile {
    fn default() -> Self {
        Self::Legacy {
            include_process_adapter_stats: false,
        }
    }
}

impl MonitorProfile {
    pub(crate) const fn for_recording(self, recording: bool) -> Self {
        if recording { Self::Recording } else { self }
    }
    #[inline]
    const fn includes_processes(self) -> bool {
        matches!(self, Self::Legacy { .. } | Self::Recording)
    }

    #[inline]
    const fn includes_process_adapter_stats(self) -> bool {
        matches!(
            self,
            Self::Recording
                | Self::Legacy {
                    include_process_adapter_stats: true
                }
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // Independent missing-counter and device availability signals.
pub struct SystemStats {
    #[serde(skip)]
    pub accelerators: Arc<[wfdiag_ui_core::AcceleratorSample]>,
    pub cpu_utilization: f32,
    pub per_cpu_utilization: Vec<f32>,
    pub cpu_frequency: u64,
    pub memory_total_gb: f64,
    pub memory_used_gb: f64,
    pub memory_available_gb: f64,
    pub memory_utilization: f32,
    pub swap_total_gb: f64,
    pub swap_used_gb: f64,
    pub swap_utilization: f32,
    /// Percentage of provisioned storage capacity currently occupied. This is
    /// intentionally distinct from disk busy/active time.
    pub storage_used_percent: f32,
    /// Backward-compatible alias for older frontends. New consumers should use
    /// `storage_used_percent`.
    pub disk_utilization: f32,
    /// Physical disk active time. Missing counters remain unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_busy_percent: Option<f32>,
    /// Average seconds per physical disk transfer, converted to milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_latency_ms: Option<f32>,
    /// System-wide transfer rates from the same PDH query as latency.
    /// These local chart readings are independent of process I/O totals.
    #[serde(skip)]
    pub disk_read_bps: Option<f64>,
    #[serde(skip)]
    pub disk_write_bps: Option<f64>,
    pub disk_read_bytes: u64,
    pub disk_write_bytes: u64,
    pub disks: Vec<DiskInfo>,
    pub network_upload_kb: f64,
    pub network_download_kb: f64,
    pub gpu_available: bool,
    pub gpu_name: Option<String>,
    pub gpu_utilization: Option<f32>,
    pub gpu_memory_used_mb: f64,
    pub gpu_memory_total_mb: f64,
    pub npu_available: bool,
    pub npu_name: Option<String>,
    pub npu_utilization: Option<f32>,
    pub npu_memory_used_mb: f64,
    pub npu_memory_total_mb: f64,
    pub top_processes: Vec<ProcessInfo>,
    /// Deprecated compatibility field. Process snapshots now belong to
    /// `list_processes`, so live telemetry always leaves this empty and avoids
    /// cloning the complete process table for every projected frame.
    #[deprecated(note = "use SystemMonitor::list_processes for full process snapshots")]
    #[serde(skip)]
    pub all_processes: Vec<ProcessInfo>,
    /// Process-local identity of the CPU/memory observation. Independent
    /// caches can fill in more fields while this observation is still current.
    /// Zero denotes a producer without capture IDs.
    #[serde(skip)]
    pub capture_id: u64,
    #[serde(skip)]
    pub network_unavailable: bool,
    #[serde(skip)]
    pub cpu_unavailable: bool,
    /// True only when each logical processor has an independent measurement.
    #[serde(skip)]
    pub per_cpu_available: bool,
    pub timestamp: i64,
}

/// UI-neutral sink for the live monitoring stream.
///
/// The current Tauri shell adapts this to its `system-stats` event while the
/// native Reactor shell can publish the same samples into its UI event bus.
/// Keeping the monitor unaware of either UI runtime also makes its lifetime
/// and backpressure behavior independently testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorEmission {
    Continue,
    Stop,
}

pub trait MonitorEmitter: Send + Sync {
    /// Cheap preflight used before collecting and projecting the next sample.
    fn accepts_system_stats(&self) -> bool {
        true
    }

    fn emit_system_stats(&self, stats: &SystemStats) -> MonitorEmission;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskInfo {
    pub name: String,
    pub mount_point: String,
    pub total_gb: f64,
    pub used_gb: f64,
    pub available_gb: f64,
    pub utilization: f32,
    pub file_system: String,
    pub disk_type: String,
    #[serde(skip)]
    pub observed_at: i64,
    #[serde(skip)]
    pub capacity_bytes: u64,
    #[serde(skip)]
    pub free_bytes: u64,
}

/// Process architecture (for mixed x86/x64/ARM64 environments)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ProcessArch {
    #[default]
    Native,
    X86,
    X64,
    Arm64,
}

impl ProcessArch {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            ProcessArch::Native => "",
            ProcessArch::X86 => "x86",
            ProcessArch::X64 => "x64",
            ProcessArch::Arm64 => "ARM64",
        }
    }
}

// The bool fields are independent per-process facts the UI renders directly
// (elevated, efficiency mode, tree expansion state); this is a serialized wire
// type shared with the shells, so grouping them into a flags struct would be a
// breaking projection change for no behavioural gain.
#[allow(
    clippy::struct_excessive_bools,
    reason = "serialized UI row; each flag is an independent process fact"
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    // Core identification
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub exe_path: String,
    pub command: String,
    pub user: String,

    // Performance metrics
    pub cpu_percent: f32,
    pub memory_percent: f32,
    pub memory_mb: f64,
    pub virtual_memory_mb: f64,
    pub shared_memory_mb: f64,
    pub gpu_percent: f32,
    pub gpu_memory_mb: f64,
    pub npu_percent: f32,
    pub npu_memory_mb: f64,

    // Timing
    pub cpu_time_secs: u64,
    pub start_time: i64,
    /// Exact Windows creation stamp for in-memory lifetime matching. The
    /// public time field keeps its Unix-second wire format.
    #[serde(skip)]
    pub creation_ticks: i64,
    pub status: String,

    // Counts
    pub thread_count: u32,
    pub handle_count: u32,
    pub priority: i32,

    // I/O
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,

    // Windows-specific
    pub is_elevated: bool,
    pub efficiency_mode: bool,
    pub arch: ProcessArch,

    // Tree view fields
    pub tree_depth: usize,
    pub tree_prefix: String,
    pub has_children: bool,
    pub is_collapsed: bool,

    // Pre-computed for filtering (lowercase)
    #[serde(skip)]
    pub name_lower: String,
    #[serde(skip)]
    pub command_lower: String,
}

/// Fields supported by the on-demand process explorer. Monitoring continues
/// to emit only `top_processes`; this query is used only while Processes is
/// visible so the full list never rides the one-second stats event.
#[derive(Debug, Clone, Copy, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSortKey {
    Name,
    Pid,
    #[default]
    CpuPercent,
    MemoryPercent,
    MemoryMb,
    Status,
    ThreadCount,
    GpuPercent,
    NpuPercent,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSortDirection {
    Asc,
    #[default]
    Desc,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProcessQuery {
    #[serde(default)]
    pub search: String,
    #[serde(default)]
    pub sort_by: ProcessSortKey,
    #[serde(default)]
    pub sort_direction: ProcessSortDirection,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "default_process_page_size")]
    pub limit: usize,
}

fn default_process_page_size() -> usize {
    100
}

impl Default for ProcessQuery {
    fn default() -> Self {
        Self {
            search: String::new(),
            sort_by: ProcessSortKey::default(),
            sort_direction: ProcessSortDirection::default(),
            offset: 0,
            limit: default_process_page_size(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProcessPage {
    pub captured_at: i64,
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub items: Vec<ProcessRow>,
}

/// Truthful lightweight row for the process explorer. Fields that require an
/// expensive or privileged process-handle query are intentionally omitted
/// instead of being serialized as plausible-looking placeholders.
#[derive(Debug, Clone, Serialize)]
pub struct ProcessRow {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_percent: f32,
    pub memory_mb: f64,
    pub virtual_memory_mb: f64,
    pub gpu_percent: Option<f32>,
    pub gpu_memory_mb: Option<f64>,
    pub npu_percent: Option<f32>,
    pub npu_memory_mb: Option<f64>,
    pub cpu_time_secs: u64,
    pub start_time: i64,
    /// Exact Windows creation stamp for in-memory lifetime matching. The
    /// public time field keeps its Unix-second wire format.
    #[serde(skip)]
    pub creation_ticks: i64,
    pub status: String,
    pub thread_count: u32,
    pub handle_count: u32,
    pub priority: i32,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
}

impl From<ProcessInfo> for ProcessRow {
    fn from(process: ProcessInfo) -> Self {
        Self::from(&process)
    }
}

impl From<&ProcessInfo> for ProcessRow {
    fn from(process: &ProcessInfo) -> Self {
        Self {
            pid: process.pid,
            parent_pid: process.parent_pid,
            name: process.name.clone(),
            cpu_percent: process.cpu_percent,
            memory_percent: process.memory_percent,
            memory_mb: process.memory_mb,
            virtual_memory_mb: process.virtual_memory_mb,
            gpu_percent: (process.gpu_percent > 0.0).then_some(process.gpu_percent),
            gpu_memory_mb: (process.gpu_memory_mb > 0.0).then_some(process.gpu_memory_mb),
            npu_percent: (process.npu_percent > 0.0).then_some(process.npu_percent),
            npu_memory_mb: (process.npu_memory_mb > 0.0).then_some(process.npu_memory_mb),
            cpu_time_secs: process.cpu_time_secs,
            start_time: process.start_time,
            creation_ticks: process.creation_ticks,
            status: process.status.clone(),
            thread_count: process.thread_count,
            handle_count: process.handle_count,
            priority: process.priority,
            io_read_bytes: process.io_read_bytes,
            io_write_bytes: process.io_write_bytes,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkConnection {
    #[serde(default)]
    pub pid: u32,
    /// A best-effort display name, never a process-management identity.
    #[serde(skip)]
    pub process_name: Option<Arc<str>>,
    pub protocol: String,
    pub local_addr: String,
    pub remote_addr: String,
    pub status: String,
}

/// Raw process information from `NtQuerySystemInformation`
#[derive(Clone, Debug, Default)]
struct NativeProcessInfo {
    pid: u32,
    parent_pid: u32,
    name: String,
    working_set: u64,
    private_bytes: u64,
    state: wfdiag_process_core::State,
    virtual_size: u64,
    kernel_time: u64,
    user_time: u64,
    create_time: u64,
    read_bytes: u64,
    write_bytes: u64,
    thread_count: u32,
    handle_count: u32,
    base_priority: i32,
}

// ============================================================================
// PDH STATE FOR CPU MONITORING
// ============================================================================

struct SendPtr(*mut std::ffi::c_void);
unsafe impl Send for SendPtr {}
impl SendPtr {
    fn as_query(&self) -> PDH_HQUERY {
        PDH_HQUERY(self.0)
    }
}

struct PdhState {
    query: SendPtr,
    counters: Vec<SendPtr>,
    /// The one counter for all processors, on a PC with several groups.
    every_group: Option<SendPtr>,
    /// When the query was last collected.
    sampled_at: Option<Instant>,
    initialized: bool,
    first_sample_done: bool,
    /// The last system-wide idle, kernel and user times, for the reading
    /// used while the performance counters are unavailable.
    system_times: Option<[u64; 3]>,
}

impl Default for PdhState {
    fn default() -> Self {
        Self {
            query: SendPtr(std::ptr::null_mut()),
            counters: Vec::new(),
            every_group: None,
            sampled_at: None,
            initialized: false,
            first_sample_done: false,
            system_times: None,
        }
    }
}

impl Drop for PdhState {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                let _ = PdhCloseQuery(self.query.as_query());
            }
        }
    }
}

// ============================================================================
// CACHED STATE FOR SLOW-CHANGING DATA
// ============================================================================

struct CachedDiskInfo {
    disks: Vec<DiskInfo>,
    last_update: Instant,
}

struct CachedNpuUtilization {
    utilization: Option<f32>,
    last_update: Instant,
}

#[derive(Clone)]
struct FastStats {
    profile: MonitorProfile,
    captured_at: Instant,
    capture_id: u64,
    // Report the time of the measurement, even when the next sampler is slow.
    timestamp: i64,
    cpu_utilization: f32,
    per_cpu_utilization: Vec<f32>,
    cpu_frequency: u64,
    memory_total: u64,
    memory_used: u64,
    memory_available: u64,
    swap_total: u64,
    swap_used: u64,
    network_unavailable: bool,
    network_upload_kb: f64,
    network_download_kb: f64,
    top_processes: Vec<ProcessInfo>,
    counters: CounterSample,
    disk_read_bytes: u64,
    disk_write_bytes: u64,
    adapter_snapshot: crate::adapter_monitor::AdapterSnapshot,
}

// ============================================================================
// SYSTEM MONITOR
// ============================================================================

type NetworkBytes = HashMap<u64, (u64, u64)>;
type ProcessCpuTimes = HashMap<u32, (u64, u64, Instant)>;

static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(1);
/// Oldest processor and disk sample a rate is still measured from.
const RATE_MAX_AGE: Duration = Duration::from_secs(5);
/// Oldest process reading a processor share is still measured from.
const PROCESS_RATE_MAX_AGE: Duration = Duration::from_secs(10);
const FAST_STATS_MIN_AGE: Duration = Duration::from_millis(750);
pub const PROCESS_SNAPSHOT_INTERVAL: Duration = Duration::from_secs(2);

struct ProcessSnapshot {
    processes: Vec<ProcessInfo>,
    captured_at: i64,
    captured_instant: Instant,
}

impl ProcessSnapshot {
    fn is_fresh_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.captured_instant) < PROCESS_SNAPSHOT_INTERVAL
    }
}

struct NetworkState {
    bytes: NetworkBytes,
    last_update: Instant,
}

pub struct SystemMonitor {
    emitter: Arc<dyn MonitorEmitter>,
    monitoring: Arc<Mutex<bool>>,
    pdh_state: Arc<std::sync::Mutex<PdhState>>,
    previous_network: Arc<Mutex<NetworkState>>,
    // The legacy top-process sampler and the Processes page must never mutate
    // the same CPU-delta baseline. Each cadence owns one history exclusively.
    previous_processes: Arc<Mutex<ProcessCpuTimes>>,
    process_snapshot_history: Arc<Mutex<ProcessCpuTimes>>,
    process_snapshot: Arc<Mutex<Option<ProcessSnapshot>>>,
    process_snapshot_refresh: Arc<Mutex<()>>,
    update_interval: Arc<Mutex<Duration>>,
    // Cached slow-changing data
    cached_disks: Arc<Mutex<Option<CachedDiskInfo>>>,
    cached_npu_util: Arc<Mutex<Option<CachedNpuUtilization>>>,
    // Cached fast-changing data
    cached_fast_stats: Arc<Mutex<Option<Arc<FastStats>>>>,
    monitor_profile: Arc<RwLock<MonitorProfile>>,
    // Tick counter for tiered refresh
    tick_count: Arc<AtomicU64>,
    // Async update flags
    disk_update_in_progress: Arc<AtomicBool>,
    npu_update_in_progress: Arc<AtomicBool>,
    fast_update_in_progress: Arc<AtomicBool>,
    // Single-owner monitoring loop: handle to the currently-spawned loop (for immediate
    // abort on stop/restart) and a generation token so a superseded loop self-terminates
    // on its next tick even if the shared `monitoring` flag has been re-armed.
    monitor_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    generation: Arc<AtomicU64>,
}

impl SystemMonitor {
    /// Construct a monitor for a non-Tauri shell.
    pub fn with_emitter(emitter: Arc<dyn MonitorEmitter>) -> Self {
        // Initialize fast caches synchronously (< 1ms)
        CPU_COUNT.get_or_init(processor_count);
        CPU_FREQUENCY.get_or_init(get_cpu_frequency_uncached);
        TOTAL_MEMORY.get_or_init(|| {
            let mut mem_status = MEMORYSTATUSEX {
                dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            unsafe {
                if GlobalMemoryStatusEx(&raw mut mem_status).is_ok() {
                    mem_status.ullTotalPhys
                } else {
                    0
                }
            }
        });

        Self {
            emitter,
            monitoring: Arc::new(Mutex::new(false)),
            pdh_state: Arc::new(std::sync::Mutex::new(PdhState::default())),
            previous_network: Arc::new(Mutex::new(NetworkState {
                bytes: HashMap::new(),
                last_update: Instant::now(),
            })),
            previous_processes: Arc::new(Mutex::new(HashMap::new())),
            process_snapshot_history: Arc::new(Mutex::new(HashMap::new())),
            process_snapshot: Arc::new(Mutex::new(None)),
            process_snapshot_refresh: Arc::new(Mutex::new(())),
            update_interval: Arc::new(Mutex::new(Duration::from_secs(1))),
            cached_disks: Arc::new(Mutex::new(None)),
            cached_npu_util: Arc::new(Mutex::new(None)),
            cached_fast_stats: Arc::new(Mutex::new(None)),
            monitor_profile: Arc::new(RwLock::new(MonitorProfile::default())),
            tick_count: Arc::new(AtomicU64::new(0)),
            disk_update_in_progress: Arc::new(AtomicBool::new(false)),
            npu_update_in_progress: Arc::new(AtomicBool::new(false)),
            fast_update_in_progress: Arc::new(AtomicBool::new(false)),
            monitor_task: Arc::new(Mutex::new(None)),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Start the legacy Tauri-compatible telemetry profile.
    pub async fn start_monitoring(&self, include_process_adapter_stats: bool) {
        self.start_monitoring_with_profile(MonitorProfile::Legacy {
            include_process_adapter_stats,
        })
        .await;
    }

    /// Switch the work performed on the next tick without replacing the
    /// sampling loop. Profile-tagged cached samples never cross this boundary.
    pub(crate) fn set_profile(&self, profile: MonitorProfile) {
        *self
            .monitor_profile
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = profile;
    }

    /// Start one-second sampling with an explicit work profile.
    ///
    /// `MonitorProfile::SystemOnly` guarantees that the live telemetry path
    /// does not enumerate processes. Full process data remains available from
    /// `list_processes` on its independent two-second snapshot cadence.
    pub async fn start_monitoring_with_profile(&self, profile: MonitorProfile) {
        // Single-owner: supersede any previously-running loop. Bump the generation so a
        // still-running old loop exits on its next tick even if `monitoring` is re-armed
        // below, and abort its task handle for immediate teardown. This makes repeated
        // start_monitoring calls (rapid tab toggles, two monitoring components mounted at
        // once) idempotent instead of accumulating duplicate emission loops.
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut task = self.monitor_task.lock().await;
            if let Some(old) = task.take() {
                old.abort();
            }
        }

        let mut monitoring = self.monitoring.lock().await;
        *monitoring = true;
        drop(monitoring);
        *self
            .monitor_profile
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = profile;

        let emitter = Arc::clone(&self.emitter);
        let monitoring_flag = Arc::clone(&self.monitoring);
        let generation = Arc::clone(&self.generation);
        let pdh_state = Arc::clone(&self.pdh_state);
        let previous_network = Arc::clone(&self.previous_network);
        let previous_processes = Arc::clone(&self.previous_processes);
        let update_interval = Arc::clone(&self.update_interval);
        let cached_disks = Arc::clone(&self.cached_disks);
        let cached_npu_util = Arc::clone(&self.cached_npu_util);
        let cached_fast_stats = Arc::clone(&self.cached_fast_stats);
        let monitor_profile = Arc::clone(&self.monitor_profile);
        let tick_count = Arc::clone(&self.tick_count);
        let disk_update_in_progress = Arc::clone(&self.disk_update_in_progress);
        let npu_update_in_progress = Arc::clone(&self.npu_update_in_progress);
        let fast_update_in_progress = Arc::clone(&self.fast_update_in_progress);

        presample_pdh(&self.pdh_state).await;

        // Wait briefly for meaningful delta between samples
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Seed the fast-stats cache synchronously so the FIRST emitted frame carries real
        // data. Without this, the interval's immediate first tick reads an empty cache and
        // emits an all-zeros sample (0% CPU, 0 GB, no processes).
        {
            let pdh_clone = Arc::clone(&self.pdh_state);
            let net_clone = Arc::clone(&self.previous_network);
            let proc_clone = Arc::clone(&self.previous_processes);
            let initial = tokio::task::spawn_blocking(move || {
                compute_fast_stats(&pdh_clone, &net_clone, &proc_clone, profile)
            })
            .await
            .ok();
            if let Some(initial) = initial {
                *self.cached_fast_stats.lock().await = Some(Arc::new(initial));
            }
        }

        let handle = tokio::spawn(async move {
            let interval_duration = *update_interval.lock().await;
            let mut interval = interval(interval_duration);
            // The clock keeps running while the PC sleeps. Catching up one
            // tick per missed interval would sample thousands of times in a
            // row on resume: take the next one and drop the rest.
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                interval.tick().await;

                let monitoring = monitoring_flag.lock().await;
                if !*monitoring {
                    break;
                }
                drop(monitoring);

                // Superseded by a newer start_monitoring → this loop is stale, exit.
                if generation.load(Ordering::SeqCst) != my_gen {
                    break;
                }

                // A native UI receiver owns the event bus lifetime. Stop before
                // doing another expensive sample/projection once that receiver
                // has gone away.
                if !emitter.accepts_system_stats() {
                    let mut monitoring = monitoring_flag.lock().await;
                    if generation.load(Ordering::SeqCst) == my_gen {
                        *monitoring = false;
                    }
                    break;
                }

                let tick = tick_count.fetch_add(1, Ordering::Relaxed);

                let stats = collect_stats_optimized(
                    &pdh_state,
                    &previous_network,
                    &previous_processes,
                    &cached_disks,
                    &cached_npu_util,
                    &cached_fast_stats,
                    &monitor_profile,
                    &disk_update_in_progress,
                    &npu_update_in_progress,
                    &fast_update_in_progress,
                    tick,
                )
                .await;

                if emitter.emit_system_stats(&stats) == MonitorEmission::Stop {
                    let mut monitoring = monitoring_flag.lock().await;
                    if generation.load(Ordering::SeqCst) == my_gen {
                        *monitoring = false;
                    }
                    break;
                }
            }
        });

        // Record the loop handle so stop/restart can abort it immediately.
        *self.monitor_task.lock().await = Some(handle);
    }

    pub async fn stop_monitoring(&self) {
        let mut monitoring = self.monitoring.lock().await;
        *monitoring = false;
        drop(monitoring);

        // Bump the generation (so any loop that wakes between now and abort exits) and
        // abort the spawned task for immediate teardown rather than waiting up to one tick.
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut task = self.monitor_task.lock().await;
        if let Some(handle) = task.take() {
            handle.abort();
        }
    }

    pub async fn get_current_stats(&self) -> SystemStats {
        let tick = self.tick_count.load(Ordering::Relaxed);
        collect_stats_optimized(
            &self.pdh_state,
            &self.previous_network,
            &self.previous_processes,
            &self.cached_disks,
            &self.cached_npu_util,
            &self.cached_fast_stats,
            &self.monitor_profile,
            &self.disk_update_in_progress,
            &self.npu_update_in_progress,
            &self.fast_update_in_progress,
            tick,
        )
        .await
    }

    /// Query the complete current process set for the Processes screen. The
    /// high-frequency monitor event deliberately stays small; full enumeration
    /// happens only on demand and is filtered/sorted before crossing IPC. A
    /// capture is reused for two seconds so search, sort, and pagination do not
    /// perturb the per-process CPU delta or trigger redundant enumeration.
    ///
    /// # Panics
    ///
    /// Panics only if the snapshot slot this call just filled is observed
    /// empty, which cannot happen while the refresh lock is held.
    pub async fn list_processes(&self, query: ProcessQuery) -> ProcessPage {
        let _refresh_owner = self.process_snapshot_refresh.lock().await;
        let now = Instant::now();

        {
            let snapshot = self.process_snapshot.lock().await;
            if let Some(snapshot) = snapshot.as_ref()
                && snapshot.is_fresh_at(now)
            {
                return paginate_process_snapshot(
                    &snapshot.processes,
                    snapshot.captured_at,
                    &query,
                );
            }
        }

        let processes = get_all_processes(&self.process_snapshot_history).await;
        let captured_at = unix_timestamp_secs();
        let mut snapshot = self.process_snapshot.lock().await;
        if processes.is_empty()
            && let Some(old) = snapshot.as_ref()
        {
            return paginate_process_snapshot(&old.processes, old.captured_at, &query);
        }
        *snapshot = Some(ProcessSnapshot {
            processes,
            captured_at,
            captured_instant: Instant::now(),
        });
        let snapshot = snapshot.as_ref().expect("process snapshot was just stored");
        paginate_process_snapshot(&snapshot.processes, snapshot.captured_at, &query)
    }
}

// ============================================================================
// INITIALIZATION
// ============================================================================

/// Clears `NPU_DETECTION_IN_PROGRESS` however `prewarm_npu_cache` returns.
struct NpuDetectionGuard;

impl Drop for NpuDetectionGuard {
    fn drop(&mut self) {
        NPU_DETECTION_IN_PROGRESS.store(false, Ordering::Release);
    }
}

/// Pre-warm NPU cache in background. Called from lib.rs setup hook.
/// This prevents the 200-500ms delay on first monitoring start.
pub fn prewarm_npu_cache() {
    if NPU_INFO.get().is_some() && NPU_LUID.get().is_some() {
        return;
    }

    if NPU_DETECTION_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _guard = NpuDetectionGuard;

    // Initialize NPU detection (can take 200-500ms for DXCore/WMI queries)
    let npu_result = NPU_INFO.get_or_init(detect_npu_info_uncached);

    // If NPU was detected, also discover LUID for utilization queries
    if npu_result.0 {
        if let Ok(wmi_con) = wfdiag_native_core::wmi::WmiConnection::new() {
            NPU_LUID.get_or_init(|| discover_npu_luid_with_wmi(&wmi_con));
        }
    } else {
        NPU_LUID.get_or_init(|| None);
    }
}

fn detect_npu_info_uncached() -> (bool, Option<String>) {
    // Device evidence only (DXCore, then a PnP device match). The CPU-model
    // heuristic deliberately does not count: Live Monitor must not claim an
    // NPU that isn't actually present/enabled.
    if let Some((name, _)) = detect_npu_dxcore() {
        (true, Some(name))
    } else {
        match detect_npu_pnp_device() {
            Some(name) => (true, Some(name)),
            None => (false, None),
        }
    }
}

fn schedule_npu_cache_warmup() {
    if NPU_INFO.get().is_some()
        || NPU_DETECTION_IN_PROGRESS.load(std::sync::atomic::Ordering::Acquire)
    {
        return;
    }

    tokio::task::spawn_blocking(prewarm_npu_cache);
}

/// Pre-initialize all static caches. Call this at app startup for faster first display.
/// Note: Caches are also initialized lazily on first access, so calling this is optional.
#[allow(dead_code)] // Optional optimization - caches initialize lazily
pub fn initialize_static_caches() {
    // Fast initializations first (< 1ms each)
    CPU_COUNT.get_or_init(processor_count);

    CPU_FREQUENCY.get_or_init(get_cpu_frequency_uncached);

    TOTAL_MEMORY.get_or_init(|| {
        let mut mem_status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            if GlobalMemoryStatusEx(&raw mut mem_status).is_ok() {
                mem_status.ullTotalPhys
            } else {
                0
            }
        }
    });

    let npu_result = NPU_INFO.get_or_init(detect_npu_info_uncached);

    // If NPU was detected, also discover LUID for utilization queries
    if npu_result.0 {
        if let Ok(wmi_con) = wfdiag_native_core::wmi::WmiConnection::new() {
            NPU_LUID.get_or_init(|| discover_npu_luid_with_wmi(&wmi_con));
        }
    } else {
        NPU_LUID.get_or_init(|| None);
    }
}

// ============================================================================
// OPTIMIZED STATS COLLECTION
// ============================================================================

/// Take PDH's mandatory first sample before the emission loop starts.
///
/// PDH needs two samples to produce a CPU delta, so without this warm-up the
/// first emitted frame would read 0% CPU. Initializes the query and per-core
/// counters on the way if they are not up yet.
async fn presample_pdh(pdh_state: &Arc<std::sync::Mutex<PdhState>>) {
    let pdh_clone = Arc::clone(pdh_state);
    tokio::task::spawn_blocking(move || {
        if let Ok(mut state) = pdh_clone.lock() {
            let cpu_count = *CPU_COUNT.get_or_init(processor_count);
            if state.initialize(cpu_count) {
                // SAFETY: the mutex owns the query until it is dropped.
                state.first_sample_done =
                    unsafe { PdhCollectQueryData(state.query.as_query()) == 0 };
                state.sampled_at = Some(Instant::now());
            }
        }
    })
    .await
    .ok();
}

fn legacy_npu_info(native: bool) -> (bool, Option<String>) {
    if native {
        (false, None)
    } else if let Some(info) = NPU_INFO.get() {
        info.clone()
    } else {
        // Keep DXCore/WMI detection off the stats hot path. The startup prewarm
        // usually fills this before the first tick; if not, schedule it and emit
        // a normal stats frame without legacy NPU fields until the cache is ready.
        schedule_npu_cache_warmup();
        (false, None)
    }
}

#[allow(clippy::too_many_arguments)]
async fn collect_stats_optimized(
    pdh_state: &Arc<std::sync::Mutex<PdhState>>,
    previous_network: &Arc<Mutex<NetworkState>>,
    previous_processes: &Arc<Mutex<ProcessCpuTimes>>,
    cached_disks: &Arc<Mutex<Option<CachedDiskInfo>>>,
    cached_npu_util: &Arc<Mutex<Option<CachedNpuUtilization>>>,
    cached_fast_stats: &Arc<Mutex<Option<Arc<FastStats>>>>,
    monitor_profile: &Arc<RwLock<MonitorProfile>>,
    disk_update_in_progress: &Arc<AtomicBool>,
    npu_update_in_progress: &Arc<AtomicBool>,
    fast_update_in_progress: &Arc<AtomicBool>,
    tick: u64,
) -> SystemStats {
    // 1. Get Fast Stats (CPU, Mem, Net, Proc) via non-blocking update
    let fast_stats = get_fast_stats_cached(
        pdh_state,
        previous_network,
        previous_processes,
        cached_fast_stats,
        monitor_profile,
        fast_update_in_progress,
    )
    .await;

    // Calculate derived metrics from fast stats (or use defaults if empty)
    let memory_utilization = if fast_stats.memory_total > 0 {
        (fast_stats.memory_used as f32 / fast_stats.memory_total as f32) * 100.0
    } else {
        0.0
    };
    let swap_utilization = if fast_stats.swap_total > 0 {
        (fast_stats.swap_used as f32 / fast_stats.swap_total as f32) * 100.0
    } else {
        0.0
    };

    // 2. Get Disk Stats (Non-blocking)
    let disks = get_disks_cached(cached_disks, disk_update_in_progress, tick).await;
    let total_disk: u128 = disks.iter().map(|d| u128::from(d.capacity_bytes)).sum();
    let used_disk: u128 = disks
        .iter()
        .map(|d| u128::from(d.capacity_bytes.saturating_sub(d.free_bytes)))
        .sum();
    let disk_utilization = if total_disk > 0 {
        (used_disk as f32 / total_disk as f32) * 100.0
    } else {
        0.0
    };

    // 3. GPU/NPU adapter stats. D3DKMT is primary; the older WMI path remains
    // as an NPU fallback on machines where D3DKMT does not expose the adapter.
    let gpu_info = fast_stats.adapter_snapshot.gpu.as_ref();
    let gpu_available = gpu_info.is_some();
    let gpu_name = gpu_info.map(|gpu| gpu.name.clone());
    let gpu_utilization = gpu_info
        .filter(|gpu| gpu.measured)
        .map(|gpu| gpu.utilization);
    let (gpu_memory_used, gpu_memory_total) =
        gpu_info.map_or_default(crate::adapter_monitor::AdapterMetrics::meter_memory);

    let d3d_npu = fast_stats.adapter_snapshot.npu.as_ref();
    let (legacy_npu_available, legacy_npu_name) = legacy_npu_info(d3d_npu.is_some());
    let legacy_npu_utilization = if d3d_npu.is_none() && legacy_npu_available {
        get_npu_util_cached(cached_npu_util, npu_update_in_progress, tick).await
    } else {
        None
    };
    let npu_available = d3d_npu.is_some() || legacy_npu_available;
    let npu_name = d3d_npu.map(|npu| npu.name.clone()).or(legacy_npu_name);
    let npu_utilization = d3d_npu
        .filter(|npu| npu.measured)
        .map(|npu| npu.utilization)
        .or(legacy_npu_utilization);
    let (npu_memory_used, npu_memory_total) =
        d3d_npu.map_or_default(crate::adapter_monitor::AdapterMetrics::meter_memory);

    #[allow(deprecated)]
    SystemStats {
        accelerators: Arc::clone(&fast_stats.adapter_snapshot.devices),
        cpu_utilization: fast_stats.cpu_utilization,
        per_cpu_utilization: fast_stats.per_cpu_utilization.clone(),
        cpu_frequency: fast_stats.cpu_frequency,
        memory_total_gb: fast_stats.memory_total as f64 / (1024.0 * 1024.0 * 1024.0),
        memory_used_gb: fast_stats.memory_used as f64 / (1024.0 * 1024.0 * 1024.0),
        memory_available_gb: fast_stats.memory_available as f64 / (1024.0 * 1024.0 * 1024.0),
        memory_utilization,
        swap_total_gb: fast_stats.swap_total as f64 / (1024.0 * 1024.0 * 1024.0),
        swap_used_gb: fast_stats.swap_used as f64 / (1024.0 * 1024.0 * 1024.0),
        swap_utilization,
        storage_used_percent: disk_utilization,
        disk_utilization,
        disk_busy_percent: fast_stats.counters.busy_percent,
        disk_latency_ms: fast_stats.counters.latency_ms,
        disk_read_bps: fast_stats.counters.read_bps,
        disk_write_bps: fast_stats.counters.write_bps,
        disk_read_bytes: fast_stats.disk_read_bytes,
        disk_write_bytes: fast_stats.disk_write_bytes,
        disks,
        network_upload_kb: fast_stats.network_upload_kb,
        network_download_kb: fast_stats.network_download_kb,
        gpu_available,
        gpu_name,
        gpu_utilization,
        gpu_memory_used_mb: gpu_memory_used as f64 / (1024.0 * 1024.0),
        gpu_memory_total_mb: gpu_memory_total as f64 / (1024.0 * 1024.0),
        npu_available,
        npu_name,
        npu_utilization,
        npu_memory_used_mb: npu_memory_used as f64 / (1024.0 * 1024.0),
        npu_memory_total_mb: npu_memory_total as f64 / (1024.0 * 1024.0),
        top_processes: fast_stats.top_processes.clone(),
        all_processes: Vec::new(),
        capture_id: fast_stats.capture_id,
        network_unavailable: fast_stats.network_unavailable,
        cpu_unavailable: fast_stats.counters.cpu_unavailable,
        per_cpu_available: fast_stats.counters.per_cpu_available,
        timestamp: fast_stats.timestamp,
    }
}

/// Compute a fresh `FastStats` snapshot synchronously. Must be called from a blocking
/// context (it uses `block_on` for the async network/process helpers). Shared by the
/// async cache-populate path and the synchronous pre-loop seeding in `start_monitoring`.
fn compute_fast_stats(
    pdh_state: &Arc<std::sync::Mutex<PdhState>>,
    previous_network: &Arc<Mutex<NetworkState>>,
    previous_processes: &Arc<Mutex<ProcessCpuTimes>>,
    profile: MonitorProfile,
) -> FastStats {
    // 1. CPU & Swap (PDH)
    let cpu_count = *CPU_COUNT.get_or_init(processor_count);
    let (cpu_utilization, per_cpu_utilization, counters) = get_pdh_stats(pdh_state, cpu_count);
    let cpu_frequency = *CPU_FREQUENCY.get_or_init(get_cpu_frequency_uncached);

    // 2. Memory. swap_used comes straight from get_memory_info so it shares the same
    // (commit-charge) denominator as swap_total instead of being recomputed from the
    // page-file-relative PDH "% Usage" counter.
    let (memory_total, memory_used, memory_available, swap_total, swap_used) = get_memory_info();
    // Record CPU/memory observation time before possibly slow adapter and
    // process enumeration. Re-emitting this cache entry cannot extend a spike.
    let capture_id = NEXT_CAPTURE.fetch_add(1, Ordering::Relaxed);
    let captured_at = Instant::now();
    let timestamp = unix_timestamp_secs();

    // 3. Network
    // Need to lock async mutex in blocking context - use block_on
    let (network_upload_kb, network_download_kb, network_unavailable) =
        futures::executor::block_on(async { get_network_stats(previous_network).await });

    // 4. Adapter stats are part of system telemetry. Process enumeration is
    // profile-gated: native shells use SystemOnly and let the Processes page
    // own its slower, independent snapshot cadence.
    let adapter_snapshot = crate::adapter_monitor::refresh();
    let (top_processes, disk_read_bytes, disk_write_bytes) = if profile.includes_processes() {
        let (processes, disk_read_bytes, disk_write_bytes) = futures::executor::block_on(async {
            get_top_processes_optimized(
                memory_total,
                previous_processes,
                profile.includes_process_adapter_stats(),
                true,
            )
            .await
        });
        let mut selected =
            select_top_processes(&processes, profile.includes_process_adapter_stats());
        if profile == MonitorProfile::Recording
            && let Some(largest) = processes
                .iter()
                .max_by(|a, b| a.memory_mb.total_cmp(&b.memory_mb))
            && !selected.iter().any(|p| p.pid == largest.pid)
        {
            selected.push(largest.clone());
        }
        (selected, disk_read_bytes, disk_write_bytes)
    } else {
        (Vec::new(), 0, 0)
    };

    FastStats {
        profile,
        captured_at,
        capture_id,
        timestamp,
        cpu_utilization,
        per_cpu_utilization,
        cpu_frequency,
        memory_total,
        memory_used,
        memory_available,
        swap_total,
        swap_used,
        network_unavailable,
        network_upload_kb,
        network_download_kb,
        top_processes,
        counters,
        disk_read_bytes,
        disk_write_bytes,
        adapter_snapshot,
    }
}

fn select_top_processes(
    processes: &[ProcessInfo],
    include_adapter_stats: bool,
) -> Vec<ProcessInfo> {
    const CPU_ROWS: usize = 15;
    const EXTENDED_ROWS: usize = 40;
    const ADAPTER_ROWS: usize = 15;

    let mut selected = Vec::with_capacity(if include_adapter_stats {
        EXTENDED_ROWS.min(processes.len())
    } else {
        CPU_ROWS.min(processes.len())
    });
    let mut seen = HashSet::new();

    for process in processes.iter().take(CPU_ROWS) {
        if seen.insert(process.pid) {
            selected.push(process.clone());
        }
    }

    if !include_adapter_stats {
        return selected;
    }

    // Partition instead of four full sorts. The original stable sort by
    // metric descending keeps input (CPU) order on ties; ordering by
    // (metric desc, original index asc) is exactly that total order, so
    // `select_nth_unstable_by` on it yields the same top-`ADAPTER_ROWS`
    // set, and sorting only that prefix yields the same order. Metrics
    // are clamped finite percentages / non-negative memory, so the only
    // `partial_cmp` `None` case (NaN) cannot occur from the producers.
    // Filtering `> 0.0` after taking the prefix is identical: positives
    // sort ahead of non-positives, so no positive lies past a prefix
    // that already contains a non-positive.
    let metrics: [fn(&ProcessInfo) -> f32; 4] = [
        |process| process.gpu_percent,
        |process| process.gpu_memory_mb as f32,
        |process| process.npu_percent,
        |process| process.npu_memory_mb as f32,
    ];
    let mut indices: Vec<usize> = Vec::new();
    for metric in metrics {
        if selected.len() >= EXTENDED_ROWS || processes.is_empty() {
            break;
        }
        indices.clear();
        indices.extend(0..processes.len());
        let take = ADAPTER_ROWS.min(indices.len());
        let by_metric = |a: &usize, b: &usize| {
            metric(&processes[*b])
                .partial_cmp(&metric(&processes[*a]))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.cmp(b))
        };
        if take < indices.len() {
            indices.select_nth_unstable_by(take - 1, by_metric);
        }
        indices[..take].sort_unstable_by(by_metric);
        for &index in &indices[..take] {
            let process = &processes[index];
            if metric(process) <= 0.0 {
                continue;
            }
            if selected.len() >= EXTENDED_ROWS {
                break;
            }
            if seen.insert(process.pid) {
                selected.push(process.clone());
            }
        }
    }

    selected
}

async fn get_fast_stats_cached(
    pdh_state: &Arc<std::sync::Mutex<PdhState>>,
    previous_network: &Arc<Mutex<NetworkState>>,
    previous_processes: &Arc<Mutex<ProcessCpuTimes>>,
    cached: &Arc<Mutex<Option<Arc<FastStats>>>>,
    monitor_profile: &Arc<RwLock<MonitorProfile>>,
    update_in_progress: &Arc<AtomicBool>,
) -> Arc<FastStats> {
    let profile = *monitor_profile
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let should_refresh = {
        let cache = cached.lock().await;
        cache.as_ref().is_none_or(|stats| {
            stats.profile != profile || stats.captured_at.elapsed() >= FAST_STATS_MIN_AGE
        })
    };

    // At most one update owns each profile's CPU/network delta at a time. The
    // freshness gate also prevents the immediate post-seed tick from taking a
    // near-zero process delta and replacing the meaningful first sample.
    if should_refresh && !update_in_progress.swap(true, Ordering::Acquire) {
        let pdh_clone = Arc::clone(pdh_state);
        let net_clone = Arc::clone(previous_network);
        let proc_clone = Arc::clone(previous_processes);
        let cached_clone = Arc::clone(cached);
        let flag_clone = Arc::clone(update_in_progress);
        let profile_state = Arc::clone(monitor_profile);

        tokio::spawn(async move {
            let stats = tokio::task::spawn_blocking(move || {
                compute_fast_stats(&pdh_clone, &net_clone, &proc_clone, profile)
            })
            .await
            .ok();

            let current_profile = *profile_state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(new_stats) = stats
                && current_profile == profile
            {
                let mut cache_lock = cached_clone.lock().await;
                *cache_lock = Some(Arc::new(new_stats));
            }

            flag_clone.store(false, std::sync::atomic::Ordering::Release);
        });
    }

    // Return the shared snapshot (cheap `Arc` clone, not a deep
    // `FastStats` clone); the caller clones only the `Vec`s it must own.
    let cache = cached.lock().await;
    cache
        .as_ref()
        .filter(|stats| stats.profile == profile)
        .cloned()
        .unwrap_or_else(|| Arc::new(FastStats::placeholder(profile)))
}

impl FastStats {
    fn placeholder(profile: MonitorProfile) -> Self {
        Self {
            profile,
            captured_at: Instant::now(),
            capture_id: 0,
            timestamp: 0,
            cpu_utilization: 0.0,
            per_cpu_utilization: Vec::new(),
            cpu_frequency: 0,
            memory_total: 0,
            memory_used: 0,
            memory_available: 0,
            swap_total: 0,
            swap_used: 0,
            network_unavailable: true,
            network_upload_kb: 0.0,
            network_download_kb: 0.0,
            top_processes: Vec::new(),
            counters: CounterSample {
                cpu_unavailable: true,
                ..Default::default()
            },
            disk_read_bytes: 0,
            disk_write_bytes: 0,
            adapter_snapshot: crate::adapter_monitor::AdapterSnapshot::default(),
        }
    }
}

// ============================================================================
// CACHED GETTERS
// ============================================================================

async fn get_disks_cached(
    cached: &Arc<Mutex<Option<CachedDiskInfo>>>,
    update_in_progress: &Arc<std::sync::atomic::AtomicBool>,
    tick: u64,
) -> Vec<DiskInfo> {
    let cache_guard = cached.lock().await;

    // Refresh every 5 ticks (5 seconds at 1Hz)
    let should_refresh = match &*cache_guard {
        Some(c) => tick.is_multiple_of(5) || c.last_update.elapsed() > Duration::from_secs(5),
        None => true,
    };

    if should_refresh {
        // Check if update is already in progress
        if !update_in_progress.swap(true, std::sync::atomic::Ordering::Acquire) {
            // No update in progress, start one in background
            let cached_clone = Arc::clone(cached);
            let update_flag = Arc::clone(update_in_progress);

            tokio::spawn(async move {
                // Run heavy IO in blocking thread
                let disks = tokio::task::spawn_blocking(get_disk_info_optimized)
                    .await
                    .unwrap_or_default();

                // Update cache
                let mut cache_lock = cached_clone.lock().await;
                *cache_lock = Some(CachedDiskInfo {
                    disks,
                    last_update: Instant::now(),
                });

                // Release flag
                update_flag.store(false, std::sync::atomic::Ordering::Release);
            });
        }
    }

    // Return current cache or empty if not yet initialized
    match &*cache_guard {
        Some(c) => c.disks.clone(),
        None => Vec::new(),
    }
}

async fn get_npu_util_cached(
    cached: &Arc<Mutex<Option<CachedNpuUtilization>>>,
    update_in_progress: &Arc<std::sync::atomic::AtomicBool>,
    tick: u64,
) -> Option<f32> {
    let cache_guard = cached.lock().await;

    // Refresh every 5 ticks
    let should_refresh = match &*cache_guard {
        Some(c) => tick.is_multiple_of(5) || c.last_update.elapsed() > Duration::from_secs(5),
        None => true,
    };

    if should_refresh && !update_in_progress.swap(true, std::sync::atomic::Ordering::Acquire) {
        let cached_clone = Arc::clone(cached);
        let update_flag = Arc::clone(update_in_progress);

        tokio::spawn(async move {
            let util = tokio::task::spawn_blocking(get_npu_utilization)
                .await
                .unwrap_or(None);

            let mut cache_lock = cached_clone.lock().await;
            *cache_lock = Some(CachedNpuUtilization {
                utilization: util,
                last_update: Instant::now(),
            });

            update_flag.store(false, std::sync::atomic::Ordering::Release);
        });
    }

    match &*cache_guard {
        Some(c) => c.utilization,
        None => None,
    }
}

// ============================================================================
// CPU & SWAP MONITORING (PDH)
// ============================================================================

#[derive(Debug, Clone, Copy, Default)]
struct CounterSample {
    cpu_unavailable: bool,
    per_cpu_available: bool,
    busy_percent: Option<f32>,
    latency_ms: Option<f32>,
    read_bps: Option<f64>,
    write_bps: Option<f64>,
}

impl PdhState {
    // Keep one registration path for both prewarming and lazy use. The first
    // N CPU slots precede disk idle time, latency and the two byte rates.
    fn initialize(&mut self, cpus: usize) -> bool {
        if self.initialized {
            return true;
        }
        let mut query = PDH_HQUERY::default();
        // SAFETY: the handle is owned by this state and closed in Drop.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &raw mut query) } != 0 {
            return false;
        }
        self.query = SendPtr(query.0);
        self.initialized = true;
        let add = |path: &str| {
            let wide: Vec<_> = path.encode_utf16().chain([0]).collect();
            let mut handle = PDH_HCOUNTER::default();
            // SAFETY: the terminated path and output slot live through this
            // call. A counter handle is borrowed from the open query.
            if unsafe { PdhAddEnglishCounterW(query, PCWSTR(wide.as_ptr()), 0, &raw mut handle) }
                == 0
            {
                SendPtr(handle.0)
            } else {
                SendPtr(std::ptr::null_mut())
            }
        };
        // `Processor` names the processors of one group only. With more
        // groups, one counter reads them all and the slots stay empty.
        // SAFETY: the call only reads the active processor topology.
        if unsafe { GetActiveProcessorGroupCount() } > 1 {
            self.every_group = Some(add(r"\Processor Information(*)\% Processor Time"));
            self.counters
                .extend((0..cpus).map(|_| SendPtr(std::ptr::null_mut())));
        } else {
            self.counters
                .extend((0..cpus).map(|i| add(&format!("\\Processor({i})\\% Processor Time"))));
        }
        self.counters
            .push(add(r"\PhysicalDisk(_Total)\% Idle Time"));
        self.counters
            .push(add(r"\PhysicalDisk(_Total)\Avg. Disk sec/Transfer"));
        self.counters
            .push(add(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec"));
        self.counters
            .push(add(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec"));
        true
    }
}

fn counter_value(handle: &SendPtr) -> Option<f64> {
    if handle.0.is_null() {
        return None;
    }
    let mut value = PDH_FMT_COUNTERVALUE::default();
    // SAFETY: callers hold the query's lock, including while reading the
    // double union member requested by PDH_FMT_DOUBLE on success.
    let status = unsafe {
        PdhGetFormattedCounterValue(PDH_HCOUNTER(handle.0), PDH_FMT_DOUBLE, None, &raw mut value)
    };
    if status != 0 || !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
        return None;
    }
    let result = unsafe { value.Anonymous.doubleValue };
    (result.is_finite() && result >= 0.0).then_some(result)
}

/// The two numbers of a `Processor Information` instance. Totals of a group
/// or of the whole PC have none.
fn processor_instance(name: &str) -> Option<(u32, u32)> {
    let (group, index) = name.split_once(',')?;
    Some((group.trim().parse().ok()?, index.trim().parse().ok()?))
}

/// Every processor of every group, in a stable order.
fn read_processors(handle: &SendPtr) -> Vec<Option<f32>> {
    if handle.0.is_null() {
        return Vec::new();
    }
    let counter = PDH_HCOUNTER(handle.0);
    let (mut bytes, mut count) = (0u32, 0u32);
    // SAFETY: without a buffer the call only reports the size it needs.
    let status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &raw mut bytes,
            &raw mut count,
            None,
        )
    };
    if status != PDH_MORE_DATA || bytes == 0 {
        return Vec::new();
    }
    // Whole items keep the buffer aligned. The names follow the items in it.
    let item = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let mut buffer = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (bytes as usize).div_ceil(item)];
    // SAFETY: the buffer holds at least the number of bytes passed in.
    let status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &raw mut bytes,
            &raw mut count,
            Some(buffer.as_mut_ptr()),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    let mut rows: Vec<_> = buffer
        .iter()
        .take(count as usize)
        .filter_map(|row| {
            // SAFETY: a successful call leaves a terminated name in the
            // buffer, which outlives this read.
            let name = unsafe { row.szName.to_string() }.ok()?;
            let value = matches!(
                row.FmtValue.CStatus,
                PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
            )
            // SAFETY: PDH_FMT_DOUBLE selects this member of the union.
            .then(|| unsafe { row.FmtValue.Anonymous.doubleValue })
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| value as f32);
            Some((processor_instance(&name)?, value))
        })
        .collect();
    rows.sort_by_key(|(instance, _)| *instance);
    rows.into_iter().map(|(_, value)| value).collect()
}

fn read_counter(handle: &SendPtr) -> Option<f32> {
    counter_value(handle)
        .map(|v| v as f32)
        .filter(|n| n.is_finite())
}

/// Busy share of all processors between two readings of the system-wide
/// idle, kernel and user times (kernel time includes idle time). `None`
/// when no time passed or a counter went backwards.
fn cpu_percent_between(previous: [u64; 3], current: [u64; 3]) -> Option<f32> {
    let [idle, kernel, user] = [0, 1, 2].map(|i| current[i].checked_sub(previous[i]));
    let (idle, total) = (idle?, kernel?.checked_add(user?)?);
    if total == 0 || idle > total {
        return None;
    }
    Some(((total - idle) as f64 / total as f64 * 100.0) as f32)
}

fn system_times() -> Option<[u64; 3]> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetSystemTimes;
    let mut times = [FILETIME::default(); 3];
    let [idle, kernel, user] = &mut times;
    // SAFETY: three valid, writable FILETIME values.
    unsafe { GetSystemTimes(Some(idle), Some(kernel), Some(user)) }.ok()?;
    Some(times.map(|t| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)))
}

impl PdhState {
    /// Processor use without the performance counters, which a PC can have
    /// disabled or damaged. Reporting 0 % then would read as an idle PC.
    /// Every processor gets the overall figure: it is the only one known.
    fn without_counters(&mut self, cpu_count: usize) -> (f32, Vec<f32>, CounterSample) {
        let now = system_times();
        let overall = match (self.system_times, now) {
            (Some(before), Some(now)) => cpu_percent_between(before, now),
            _ => None,
        };
        self.system_times = now;
        let value = overall.unwrap_or_default();
        (
            value,
            vec![value; cpu_count],
            CounterSample {
                cpu_unavailable: overall.is_none(),
                ..Default::default()
            },
        )
    }
}

fn get_pdh_stats(
    pdh_state: &Arc<std::sync::Mutex<PdhState>>,
    cpu_count: usize,
) -> (f32, Vec<f32>, CounterSample) {
    let mut state = pdh_state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: initialize provides an open query guarded by the mutex.
    let counters = state.initialize(cpu_count);
    // A rate covers the time since the last sample. After a pause or sleep
    // that is minutes or hours, not the present: start a fresh interval.
    if state
        .sampled_at
        .replace(Instant::now())
        .is_some_and(|at| at.elapsed() > RATE_MAX_AGE)
    {
        if counters {
            // SAFETY: the query is open. A failure shows in the next collection.
            let _ = unsafe { PdhCollectQueryData(state.query.as_query()) };
        }
        state.system_times = system_times();
        std::thread::sleep(Duration::from_millis(100));
    }
    if !counters {
        return state.without_counters(cpu_count);
    }
    // SAFETY: as above.
    if unsafe { PdhCollectQueryData(state.query.as_query()) } != 0 {
        return state.without_counters(cpu_count);
    }
    if !state.first_sample_done {
        state.first_sample_done = true;
        // A rate needs two samples. This one is replaced before it is shown.
        return (
            0.0,
            vec![0.0; cpu_count],
            CounterSample {
                cpu_unavailable: true,
                ..Default::default()
            },
        );
    }
    let mut disk = CounterSample {
        cpu_unavailable: false,
        per_cpu_available: false,
        read_bps: state.counters.get(cpu_count + 2).and_then(counter_value),
        write_bps: state.counters.get(cpu_count + 3).and_then(counter_value),
        busy_percent: state
            .counters
            .get(cpu_count)
            .and_then(read_counter)
            .map(|idle| 100.0 - idle.min(100.0)),
        latency_ms: state
            .counters
            .get(cpu_count + 1)
            .and_then(read_counter)
            .map(|seconds| seconds * 1000.0)
            .filter(|n| n.is_finite()),
    };
    let mut readings: Vec<Option<f32>> = match &state.every_group {
        Some(all) => read_processors(all),
        None => state
            .counters
            .iter()
            .take(cpu_count)
            .map(read_counter)
            .collect(),
    };
    readings.resize(cpu_count, None);
    for value in readings.iter_mut().flatten() {
        *value = value.min(100.0);
    }
    let measured: Vec<f32> = readings.iter().flatten().copied().collect();
    if measured.is_empty() {
        // The query collected, but not one processor counter could be read.
        // The fallback measures from its baseline, which is one tick old,
        // and moves it on. Disk counters are independently usable.
        let (cpu, per_cpu, fallback) = state.without_counters(cpu_count);
        return (
            cpu,
            per_cpu,
            CounterSample {
                cpu_unavailable: fallback.cpu_unavailable,
                ..disk
            },
        );
    }
    // The counters were read, so the fallback is not needed this tick. Keep
    // its baseline one tick old all the same: left from an earlier failure,
    // it would turn the next one into an average over hours.
    state.system_times = system_times();
    let sum: f32 = measured.iter().sum();
    let measured = measured.len();
    let mean = sum / measured as f32;
    disk.per_cpu_available = measured == cpu_count;
    // A processor whose counter failed this once shows the average of the
    // others instead of an idle core.
    let per_cpu = readings
        .into_iter()
        .map(|reading| reading.unwrap_or(mean))
        .collect();
    (mean, per_cpu, disk)
}

fn get_cpu_frequency_uncached() -> u64 {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if let Ok(cpu_key) = hklm.open_subkey("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0")
        && let Ok(mhz) = cpu_key.get_value::<u32, _>("~MHz")
    {
        return u64::from(mhz);
    }
    0
}

// ============================================================================
// MEMORY
// ============================================================================

/// Physical RAM and available bytes on the requested local volume. Called
/// by explicit setup preflight even when Live Monitor is paused.
#[must_use]
pub fn local_capacity(directory: &std::path::Path) -> (u64, Option<u64>) {
    use std::os::windows::ffi::OsStrExt;
    let total = get_memory_info().0;
    let path: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0u64;
    // SAFETY: the input is null-terminated and only available is written.
    let ok =
        unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), Some(&raw mut available), None, None) }
            .is_ok();
    (total, ok.then_some(available))
}

fn get_memory_info() -> (u64, u64, u64, u64, u64) {
    let mut mem_status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };

    let mut perf_info = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };

    unsafe {
        if GlobalMemoryStatusEx(&raw mut mem_status).is_ok() {
            let total = mem_status.ullTotalPhys;
            let available = mem_status.ullAvailPhys;
            let used = total.saturating_sub(available);

            let (swap_total, swap_used) =
                if GetPerformanceInfo(&raw mut perf_info, perf_info.cb).is_ok() {
                    let page_size = perf_info.PageSize as u64;
                    let commit_limit = perf_info.CommitLimit as u64 * page_size;
                    let commit_total = perf_info.CommitTotal as u64 * page_size;
                    let pf_total = commit_limit.saturating_sub(total);
                    let pf_used = commit_total.saturating_sub(used);
                    (pf_total, pf_used.min(pf_total))
                } else {
                    (0, 0)
                };

            return (total, used, available, swap_total, swap_used);
        }
    }
    (0, 0, 0, 0, 0)
}

// ============================================================================
// DISK INFO (Optimized)
// ============================================================================

fn get_disk_info_optimized() -> Vec<DiskInfo> {
    let mut disks = Vec::new();
    let mut buffer = [0u16; 256];

    unsafe {
        let len = GetLogicalDriveStringsW(Some(&mut buffer));
        if len == 0 {
            return disks;
        }

        // The return value is the required size when the buffer is too
        // small; indexing up to it would run past the array (2026-09-03
        // audit). Real hosts fit easily, so exceeding the buffer degrades to
        // "no drives" instead of a panic.
        let filled = (len as usize).min(buffer.len());
        let mut i = 0;
        while i < filled && buffer[i] != 0 {
            let start = i;
            while i < filled && buffer[i] != 0 {
                i += 1;
            }

            let drive_str: String = String::from_utf16_lossy(&buffer[start..i]);
            let drive_wide: Vec<u16> = drive_str.encode_utf16().chain(std::iter::once(0)).collect();

            let drive_type_raw = GetDriveTypeW(PCWSTR(drive_wide.as_ptr()));
            if drive_type_raw != DRIVE_FIXED && drive_type_raw != DRIVE_REMOVABLE {
                i += 1;
                continue;
            }

            let mut free_bytes_available: u64 = 0;
            let mut total_bytes: u64 = 0;

            if GetDiskFreeSpaceExW(
                PCWSTR(drive_wide.as_ptr()),
                Some(&raw mut free_bytes_available),
                Some(&raw mut total_bytes),
                None,
            )
            .is_ok()
            {
                if total_bytes == 0 || free_bytes_available > total_bytes {
                    i += 1;
                    continue;
                }
                // Under a disk quota the total is this account's allowance, so
                // it only compares with the space left to this account.
                let used_bytes = total_bytes - free_bytes_available;
                let utilization = if total_bytes > 0 {
                    (used_bytes as f32 / total_bytes as f32) * 100.0
                } else {
                    0.0
                };

                let mut file_system_buffer = [0u16; 64];
                let file_system = if GetVolumeInformationW(
                    PCWSTR(drive_wide.as_ptr()),
                    None,
                    None,
                    None,
                    None,
                    Some(&mut file_system_buffer),
                )
                .is_ok()
                {
                    let length = file_system_buffer
                        .iter()
                        .position(|value| *value == 0)
                        .unwrap_or(file_system_buffer.len());
                    String::from_utf16_lossy(&file_system_buffer[..length])
                } else {
                    "Unknown".to_string()
                };

                disks.push(DiskInfo {
                    name: drive_str.trim_end_matches('\\').to_string(),
                    mount_point: drive_str.clone(),
                    total_gb: total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                    used_gb: used_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                    available_gb: free_bytes_available as f64 / (1024.0 * 1024.0 * 1024.0),
                    utilization,
                    file_system,
                    // A drive letter does not identify a physical medium.
                    // Display hardware type from the physical inventory only.
                    disk_type: "Unknown".to_string(),
                    observed_at: unix_timestamp_secs(),
                    capacity_bytes: total_bytes,
                    free_bytes: free_bytes_available,
                });
            }

            i += 1;
        }
    }

    disks
}

// ============================================================================
// NETWORK
// ============================================================================

/// What one row of the interface table says about its traffic.
#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // Independent flags of one Windows row.
struct InterfaceRow {
    luid: u64,
    up: bool,
    loopback: bool,
    hardware: bool,
    filter: bool,
    /// Sent, then received.
    bytes: (u64, u64),
}

/// The counters that together count each byte once. The table repeats an
/// adapter's traffic in a row for every filter driver on it, and virtual
/// switches and VPNs carry bytes their physical adapter counts again. Only a
/// PC without a connected physical adapter is measured by its virtual ones.
fn traffic_of(rows: impl Iterator<Item = InterfaceRow>) -> NetworkBytes {
    let rows: Vec<_> = rows
        .filter(|row| row.up && !row.loopback && !row.filter)
        .collect();
    let physical = rows.iter().any(|row| row.hardware);
    rows.iter()
        .filter(|row| row.hardware || !physical)
        .map(|row| (row.luid, row.bytes))
        .collect()
}

async fn get_network_stats(previous_network: &Arc<Mutex<NetworkState>>) -> (f64, f64, bool) {
    let mut current_stats: NetworkBytes = HashMap::new();

    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();

        if GetIfTable2(&raw mut table).is_ok() && !table.is_null() {
            let num_entries = (*table).NumEntries as usize;
            // addr_of! gives the true address of the row array without
            // relying on the 1-element field's declared length
            // (2026-09-03 audit).
            let entries: &[MIB_IF_ROW2] =
                std::slice::from_raw_parts(std::ptr::addr_of!((*table).Table).cast(), num_entries);

            current_stats = traffic_of(entries.iter().map(|entry| {
                let flags = entry.InterfaceAndOperStatusFlags._bitfield;
                InterfaceRow {
                    luid: entry.InterfaceLuid.Value,
                    up: entry.OperStatus.0 == 1,
                    loopback: entry.Type == 24,
                    hardware: flags & 1 != 0,
                    filter: flags & 2 != 0,
                    bytes: (entry.OutOctets, entry.InOctets),
                }
            }));

            FreeMibTable(table as *const _);
        }
    }

    let now = Instant::now();
    let mut prev_state = previous_network.lock().await;

    let mut measured = false;
    let mut upload_kb_per_sec = 0.0;
    let mut download_kb_per_sec = 0.0;

    // Calculate time elapsed since last update (in seconds)
    let elapsed = now.duration_since(prev_state.last_update).as_secs_f64();

    // Update timestamp
    prev_state.last_update = now;

    if !prev_state.bytes.is_empty() && elapsed > 0.001 && elapsed <= 3.0 {
        // Avoid division by zero
        for (interface, (tx, rx)) in &current_stats {
            if let Some((prev_tx, prev_rx)) = prev_state.bytes.get(interface) {
                if tx < prev_tx || rx < prev_rx {
                    continue;
                }
                measured = true;
                let tx_delta = tx.saturating_sub(*prev_tx) as f64;
                let rx_delta = rx.saturating_sub(*prev_rx) as f64;

                // Calculate rate: (Total KB delta) / (Seconds elapsed)
                upload_kb_per_sec += (tx_delta / 1024.0) / elapsed;
                download_kb_per_sec += (rx_delta / 1024.0) / elapsed;
            }
        }
    }

    prev_state.bytes = current_stats;
    (upload_kb_per_sec, download_kb_per_sec, !measured)
}

// ============================================================================
// PROCESS ENUMERATION (Optimized with reusable buffer)
// ============================================================================

fn query_all_processes_optimized() -> Result<Vec<NativeProcessInfo>, String> {
    let mut rows = Vec::new();
    crate::inventory::enumerate(&wfdiag_process_core::Inventory::default(), &mut rows)?;
    Ok(rows
        .into_iter()
        .map(|s| NativeProcessInfo {
            pid: s.key.pid,
            parent_pid: s.parent,
            name: s.name.text.to_string(),
            working_set: s.working_set,
            private_bytes: s.private_set.unwrap_or(s.working_set),
            state: s.state,
            virtual_size: s.virtual_bytes,
            create_time: s.key.created.cast_unsigned(),
            kernel_time: s.cpu_ticks,
            user_time: 0,
            read_bytes: s.read,
            write_bytes: s.written,
            thread_count: s.threads,
            handle_count: s.handles,
            base_priority: s.priority,
        })
        .collect())
}

fn prune_process_cpu_times(prev: &mut ProcessCpuTimes, current_pids: &HashSet<u32>) {
    prev.retain(|pid, _| current_pids.contains(pid));
}

/// Share of TOTAL system CPU one process used since the previous sample, the
/// way Task Manager reports it.
///
/// The System Idle Process (PID 0) accounts for idle time across all cores
/// rather than real work, so it stays at 0 instead of showing 900%+ on a
/// multi-core box. A `create_time` mismatch means the PID was reused and the
/// baseline is discarded.
fn process_cpu_percent(
    proc: &NativeProcessInfo,
    previous: Option<&(u64, u64, Instant)>,
    now: Instant,
    cpu_count: usize,
) -> f32 {
    if proc.pid == 0 {
        return 0.0;
    }
    let Some((prev_time, prev_create, prev_instant)) = previous else {
        return 0.0;
    };
    if *prev_create != proc.create_time {
        return 0.0;
    }

    let total_time = proc.kernel_time + proc.user_time;
    let time_delta = total_time.saturating_sub(*prev_time);
    let elapsed = now.duration_since(*prev_instant);
    // An older baseline would average over a pause or sleep, as if that were
    // the present.
    if elapsed.is_zero() || elapsed > PROCESS_RATE_MAX_AGE {
        return 0.0;
    }
    let elapsed = elapsed.as_nanos() as f64;

    // time_delta is in 100-ns intervals, elapsed is in ns
    // Convert to percentage of TOTAL system CPU (matches Task Manager)
    // Formula: (cpu_time_ns / wall_time_ns) / num_cores * 100
    let cpu_time_ns = time_delta as f64 * 100.0;
    let single_core_fraction = cpu_time_ns / elapsed;
    let system_pct = (single_core_fraction / cpu_count as f64) * 100.0;
    (system_pct as f32).clamp(0.0, 100.0)
}

async fn get_top_processes_optimized(
    total_memory: u64,
    previous_processes: &Arc<Mutex<ProcessCpuTimes>>,
    include_process_adapter_stats: bool,
    order_by_cpu: bool,
) -> (Vec<ProcessInfo>, u64, u64) {
    // Own the CPU baseline for the entire capture, not just the final update.
    // This prevents two captures from observing the same old baseline and then
    // writing near-simultaneous timestamps that make the next delta jitter.
    let mut prev = previous_processes.lock().await;
    let Ok(Ok(native_procs)) = tokio::task::spawn_blocking(query_all_processes_optimized).await
    else {
        return (Vec::new(), 0, 0);
    };
    let current_pids: HashSet<u32> = native_procs.iter().map(|process| process.pid).collect();
    let now = Instant::now();
    let adapter_processes: Vec<(u32, u64)> = if include_process_adapter_stats {
        native_procs
            .iter()
            .map(|process| (process.pid, process.create_time))
            .collect()
    } else {
        Vec::new()
    };
    let adapter_stats = if include_process_adapter_stats {
        crate::adapter_monitor::process_stats(&adapter_processes, true)
    } else {
        HashMap::new()
    };

    prune_process_cpu_times(&mut prev, &current_pids);
    let mut processes = Vec::with_capacity(native_procs.len());
    let mut total_disk_read = 0u64;
    let mut total_disk_write = 0u64;

    // Get CPU count for proper percentage capping
    let cpu_count = *CPU_COUNT.get_or_init(processor_count);

    // Consume the capture so `proc.name` is moved, not cloned twice.
    // `name_lower`/`command_lower` are owned `String` fields consumed by
    // pagination sorting/filtering, so their `to_lowercase` allocation
    // cannot be replaced by a borrowed compare without changing
    // `ProcessInfo`'s stored shape; only the duplicate clone is removed.
    for proc in native_procs {
        total_disk_read += proc.read_bytes;
        total_disk_write += proc.write_bytes;

        let cpu_percent = process_cpu_percent(&proc, prev.get(&proc.pid), now, cpu_count);

        let memory_percent = if total_memory > 0 {
            (proc.working_set as f64 / total_memory as f64 * 100.0) as f32
        } else {
            0.0
        };

        let start_time = filetime_to_unix(proc.create_time);

        // Calculate CPU time in seconds
        let total_100ns = proc.kernel_time + proc.user_time;
        let cpu_time_secs = total_100ns / 10_000_000;

        // Calculate shared memory (working set - private bytes)
        let shared_memory = proc.working_set.saturating_sub(proc.private_bytes);
        let adapter = adapter_stats.get(&proc.pid).copied().unwrap_or_default();

        let name_lower = proc.name.to_lowercase();

        processes.push(ProcessInfo {
            pid: proc.pid,
            parent_pid: proc.parent_pid,
            name: proc.name.clone(),
            exe_path: String::new(), // Requires opening process handle - expensive
            command: proc.name,      // Command line requires separate query
            user: String::new(),     // Requires token query - expensive
            cpu_percent,
            memory_percent,
            memory_mb: proc.working_set as f64 / (1024.0 * 1024.0),
            virtual_memory_mb: proc.virtual_size as f64 / (1024.0 * 1024.0),
            shared_memory_mb: shared_memory as f64 / (1024.0 * 1024.0),
            gpu_percent: adapter.gpu_percent,
            gpu_memory_mb: adapter.gpu_memory as f64 / (1024.0 * 1024.0),
            npu_percent: adapter.npu_percent,
            npu_memory_mb: adapter.npu_memory as f64 / (1024.0 * 1024.0),
            cpu_time_secs,
            start_time: start_time.cast_signed(),
            creation_ticks: proc.create_time.cast_signed().max(0),
            status: proc.state.label().into(),
            thread_count: proc.thread_count,
            handle_count: proc.handle_count,
            priority: proc.base_priority,
            io_read_bytes: proc.read_bytes,
            io_write_bytes: proc.write_bytes,
            is_elevated: false,        // Requires token query - expensive
            efficiency_mode: false,    // Requires PowerThrottling query
            arch: ProcessArch::Native, // Requires IsWow64Process2
            tree_depth: 0,
            tree_prefix: String::new(),
            has_children: false,
            is_collapsed: false,
            name_lower: name_lower.clone(),
            command_lower: name_lower,
        });

        // Update cache with current CPU times
        let total_time = proc.kernel_time + proc.user_time;
        prev.insert(proc.pid, (total_time, proc.create_time, now));
    }

    if order_by_cpu {
        processes.sort_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }

    (processes, total_disk_read, total_disk_write)
}

/// Get ALL processes with full information (for process list view)
pub async fn get_all_processes(
    previous_processes: &Arc<Mutex<ProcessCpuTimes>>,
) -> Vec<ProcessInfo> {
    let total_memory = *TOTAL_MEMORY.get_or_init(|| {
        let mut mem_status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            if GlobalMemoryStatusEx(&raw mut mem_status).is_ok() {
                mem_status.ullTotalPhys
            } else {
                0
            }
        }
    });

    let (processes, _, _) =
        get_top_processes_optimized(total_memory, previous_processes, false, false).await;
    processes
}

#[cfg(test)]
fn paginate_processes(processes: &[ProcessInfo], query: &ProcessQuery) -> ProcessPage {
    paginate_process_snapshot(processes, unix_timestamp_secs(), query)
}

fn paginate_process_snapshot(
    processes: &[ProcessInfo],
    captured_at: i64,
    query: &ProcessQuery,
) -> ProcessPage {
    let search = query.search.trim().to_lowercase();
    let mut processes: Vec<&ProcessInfo> = processes
        .iter()
        .filter(|process| {
            search.is_empty()
                || process.name_lower.contains(&search)
                || process.command_lower.contains(&search)
                || process.pid.to_string().contains(&search)
                || process.status.to_ascii_lowercase().contains(&search)
        })
        .collect();

    let compare_float = |left: f32, right: f32| {
        left.partial_cmp(&right)
            .unwrap_or(std::cmp::Ordering::Equal)
    };
    processes.sort_by(|left, right| {
        let ordering = match query.sort_by {
            ProcessSortKey::Name => left.name_lower.cmp(&right.name_lower),
            ProcessSortKey::Pid => left.pid.cmp(&right.pid),
            ProcessSortKey::CpuPercent => compare_float(left.cpu_percent, right.cpu_percent),
            ProcessSortKey::MemoryPercent => {
                compare_float(left.memory_percent, right.memory_percent)
            }
            ProcessSortKey::MemoryMb => left
                .memory_mb
                .partial_cmp(&right.memory_mb)
                .unwrap_or(std::cmp::Ordering::Equal),
            ProcessSortKey::Status => left.status.cmp(&right.status),
            ProcessSortKey::ThreadCount => left.thread_count.cmp(&right.thread_count),
            ProcessSortKey::GpuPercent => compare_float(left.gpu_percent, right.gpu_percent),
            ProcessSortKey::NpuPercent => compare_float(left.npu_percent, right.npu_percent),
        }
        .then_with(|| left.pid.cmp(&right.pid));

        match query.sort_direction {
            ProcessSortDirection::Asc => ordering,
            ProcessSortDirection::Desc => ordering.reverse(),
        }
    });

    let total = processes.len();
    let limit = query.limit.clamp(1, 250);
    // Process counts change continuously. If a client is viewing a page that
    // disappears, return the new last page instead of an empty, impossible
    // range such as "201–150 of 150".
    let offset = if total == 0 {
        0
    } else {
        query.offset.min(((total - 1) / limit) * limit)
    };
    let items = processes
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(ProcessRow::from)
        .collect();

    ProcessPage {
        captured_at,
        total,
        offset,
        limit,
        items,
    }
}

fn unix_timestamp_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs().cast_signed())
}

/// On-demand identity facts for one process. Kept off the bulk enumeration
/// because it opens a process handle; a limited-information handle is enough
/// for most processes, and a refused one is reported rather than guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessDetail {
    pub pid: u32,
    /// Creation time as Unix seconds, 0 when unavailable.
    pub start_time: i64,
    /// Exact Windows creation stamp for in-memory lifetime matching. The
    /// public time field keeps its Unix-second wire format.
    #[serde(skip)]
    pub creation_ticks: i64,
    /// The full Win32 image path, when Windows exposes it.
    pub image_path: Option<String>,
    /// Windows refused to open the process (system or elevated process).
    pub access_denied: bool,
}

/// Query one process's image path and creation time.
#[must_use]
pub fn query_process_detail(pid: u32) -> ProcessDetail {
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, FILETIME};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;

    let mut detail = ProcessDetail {
        pid,
        start_time: 0,
        creation_ticks: 0,
        image_path: None,
        access_denied: false,
    };
    // SAFETY: opening a process by id; the handle is closed below.
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => handle,
        Err(error) => {
            detail.access_denied = error.code() == E_ACCESSDENIED;
            return detail;
        }
    };
    let mut buffer = vec![0_u16; 32_768];
    let mut length = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
    // SAFETY: the buffer is valid for `length` UTF-16 units and outlives the call.
    if unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut length,
        )
    }
    .is_ok()
    {
        let used = usize::try_from(length).unwrap_or(0).min(buffer.len());
        let path = String::from_utf16_lossy(&buffer[..used]);
        if !path.is_empty() {
            detail.image_path = Some(path);
        }
    }
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: four valid out-pointers for the duration of the call.
    if unsafe {
        GetProcessTimes(
            handle,
            &raw mut creation,
            &raw mut exit,
            &raw mut kernel,
            &raw mut user,
        )
    }
    .is_ok()
    {
        let filetime =
            (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        detail.start_time = filetime_to_unix(filetime).cast_signed();
        detail.creation_ticks = filetime.cast_signed().max(0);
    }
    // SAFETY: closing the handle this function opened.
    let _ = unsafe { CloseHandle(handle) };
    detail
}

#[inline]
fn filetime_to_unix(filetime: u64) -> u64 {
    filetime.saturating_sub(116_444_736_000_000_000) / 10_000_000
}

// ============================================================================
// NETWORK CONNECTIONS
// ============================================================================

/// A single local IP Helper capture. A failed table must never look empty.
#[derive(Default)]
pub struct NetworkTable {
    pub rows: Vec<NetworkConnection>,
    pub missing: Vec<&'static str>,
}

/// Read the four local socket tables on a blocking worker.
///
/// # Errors
/// Returns an error if no table could be read or the worker stopped.
pub async fn get_network_connections() -> Result<NetworkTable, String> {
    tokio::task::spawn_blocking(query_native_network_connections)
        .await
        .map_err(|_| "The connection collector stopped unexpectedly.".to_owned())?
}

const AF_INET_V4: u32 = 2;
const AF_INET_V6: u32 = 23;
const ERROR_INSUFFICIENT_BUFFER_CODE: u32 = 122;

fn query_native_network_connections() -> Result<NetworkTable, String> {
    let mut connections = Vec::new();
    let mut missing = Vec::new();
    // A process born after the capture began might have reused an old PID.
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_nanos() / 100).ok())
        .and_then(|ticks| ticks.checked_add(116_444_736_000_000_000))
        .unwrap_or_default();

    collect_tcp_rows(&mut connections, &mut missing);
    collect_udp_rows(&mut connections, &mut missing);
    if missing.len() == 4 {
        return Err("Windows could not read any local TCP or UDP tables.".into());
    }
    // One system snapshot for all names. No per-row process handles, DNS
    // lookups, command lines or environment reads.
    if !connections.is_empty() {
        let mut processes = Vec::new();
        if crate::inventory::enumerate(&wfdiag_process_core::Inventory::default(), &mut processes)
            .is_ok()
        {
            let owners = processes
                .into_iter()
                .filter(|p| p.key.pid != 0 && p.key.created > 0 && p.key.created <= started)
                .map(|p| (p.key.pid, p.name.text))
                .collect::<HashMap<_, _>>();
            for row in &mut connections {
                row.process_name = owners.get(&row.pid).cloned();
            }
        }
    }

    // Sort once across all four tables, keeping established connections first.
    connections.sort_by(|left, right| {
        network_connection_display_rank(left)
            .cmp(&network_connection_display_rank(right))
            .then_with(|| left.protocol.cmp(&right.protocol))
            .then_with(|| left.local_addr.cmp(&right.local_addr))
            .then_with(|| left.remote_addr.cmp(&right.remote_addr))
            .then_with(|| left.pid.cmp(&right.pid))
            .then_with(|| left.status.cmp(&right.status))
    });

    Ok(NetworkTable {
        rows: connections,
        missing,
    })
}

fn collect_tcp_rows(connections: &mut Vec<NetworkConnection>, missing: &mut Vec<&'static str>) {
    if let Some(buffer) = query_ip_helper_table(|table, size| unsafe {
        GetExtendedTcpTable(table, size, false, AF_INET_V4, TCP_TABLE_OWNER_PID_ALL, 0)
    }) {
        connections.extend(
            ip_helper_rows::<MIB_TCPROW_OWNER_PID>(&buffer)
                .iter()
                .map(|row| NetworkConnection {
                    pid: row.dwOwningPid,
                    process_name: None,
                    protocol: "TCP".to_string(),
                    local_addr: format_ipv4_endpoint(row.dwLocalAddr, row.dwLocalPort),
                    remote_addr: format_ipv4_remote_endpoint(row.dwRemoteAddr, row.dwRemotePort),
                    status: tcp_state_name(row.dwState).to_string(),
                }),
        );
    } else {
        missing.push("TCP IPv4");
    }

    if let Some(buffer) = query_ip_helper_table(|table, size| unsafe {
        GetExtendedTcpTable(table, size, false, AF_INET_V6, TCP_TABLE_OWNER_PID_ALL, 0)
    }) {
        connections.extend(
            ip_helper_rows::<MIB_TCP6ROW_OWNER_PID>(&buffer)
                .iter()
                .map(|row| NetworkConnection {
                    pid: row.dwOwningPid,
                    process_name: None,
                    protocol: "TCPv6".to_string(),
                    local_addr: format_ipv6_endpoint(
                        row.ucLocalAddr,
                        row.dwLocalScopeId,
                        row.dwLocalPort,
                    ),
                    remote_addr: format_ipv6_remote_endpoint(
                        row.ucRemoteAddr,
                        row.dwRemoteScopeId,
                        row.dwRemotePort,
                    ),
                    status: tcp_state_name(row.dwState).to_string(),
                }),
        );
    } else {
        missing.push("TCP IPv6");
    }
}

fn collect_udp_rows(connections: &mut Vec<NetworkConnection>, missing: &mut Vec<&'static str>) {
    if let Some(buffer) = query_ip_helper_table(|table, size| unsafe {
        GetExtendedUdpTable(table, size, false, AF_INET_V4, UDP_TABLE_OWNER_PID, 0)
    }) {
        connections.extend(
            ip_helper_rows::<MIB_UDPROW_OWNER_PID>(&buffer)
                .iter()
                .map(|row| NetworkConnection {
                    pid: row.dwOwningPid,
                    process_name: None,
                    protocol: "UDP".to_string(),
                    local_addr: format_ipv4_endpoint(row.dwLocalAddr, row.dwLocalPort),
                    remote_addr: String::from("—"),
                    status: "BOUND".to_string(),
                }),
        );
    } else {
        missing.push("UDP IPv4");
    }

    if let Some(buffer) = query_ip_helper_table(|table, size| unsafe {
        GetExtendedUdpTable(table, size, false, AF_INET_V6, UDP_TABLE_OWNER_PID, 0)
    }) {
        connections.extend(
            ip_helper_rows::<MIB_UDP6ROW_OWNER_PID>(&buffer)
                .iter()
                .map(|row| NetworkConnection {
                    pid: row.dwOwningPid,
                    process_name: None,
                    protocol: "UDPv6".to_string(),
                    local_addr: format_ipv6_endpoint(
                        row.ucLocalAddr,
                        row.dwLocalScopeId,
                        row.dwLocalPort,
                    ),
                    remote_addr: String::from("—"),
                    status: "BOUND".to_string(),
                }),
        );
    } else {
        missing.push("UDP IPv6");
    }
}

fn network_connection_display_rank(connection: &NetworkConnection) -> u8 {
    match connection.status.as_str() {
        "ESTABLISHED" => 0,
        "SYN_SENT" | "SYN_RECEIVED" | "CLOSE_WAIT" | "FIN_WAIT_1" | "FIN_WAIT_2" | "CLOSING"
        | "LAST_ACK" => 1,
        "TIME_WAIT" => 2,
        "LISTENING" => 3,
        "BOUND" => 4,
        _ => 5,
    }
}

fn query_ip_helper_table(
    mut query: impl FnMut(Option<*mut std::ffi::c_void>, *mut u32) -> u32,
) -> Option<Vec<u32>> {
    let mut byte_len = 0u32;
    let initial = query(None, &raw mut byte_len);
    if initial != 0 && initial != ERROR_INSUFFICIENT_BUFFER_CODE {
        return None;
    }

    // DWORD storage supplies the alignment required by every OWNER_PID row.
    for _ in 0..3 {
        let words = (byte_len as usize).div_ceil(std::mem::size_of::<u32>());
        let mut buffer = vec![0u32; words.max(1)];
        let status = query(Some(buffer.as_mut_ptr().cast()), &raw mut byte_len);
        if status == 0 {
            return Some(buffer);
        }
        if status != ERROR_INSUFFICIENT_BUFFER_CODE {
            return None;
        }
    }

    None
}

fn ip_helper_rows<T>(buffer: &[u32]) -> &[T] {
    if buffer.is_empty()
        || std::mem::size_of::<T>() == 0
        || std::mem::align_of::<T>() > std::mem::align_of::<u32>()
    {
        return &[];
    }

    let available =
        (std::mem::size_of_val(buffer) - std::mem::size_of::<u32>()) / std::mem::size_of::<T>();
    let count = (buffer[0] as usize).min(available);
    let rows = unsafe { buffer.as_ptr().add(1).cast::<T>() };
    // SAFETY: GetExtended*Table writes a DWORD count followed by `count`
    // OWNER_PID rows. `available` bounds corrupt/racing counts to the allocated
    // buffer, and DWORD storage provides the rows' four-byte alignment.
    unsafe { std::slice::from_raw_parts(rows, count) }
}

fn format_ipv4_endpoint(address: u32, port: u32) -> String {
    let address = Ipv4Addr::from(u32::from_be(address));
    let port = u16::from_be(port as u16);
    if address.is_unspecified() {
        format!("All interfaces:{port}")
    } else {
        format!("{address}:{port}")
    }
}

fn format_ipv4_remote_endpoint(address: u32, port: u32) -> String {
    let address = Ipv4Addr::from(u32::from_be(address));
    let port = u16::from_be(port as u16);
    if address.is_unspecified() && port == 0 {
        "—".to_string()
    } else if address.is_unspecified() {
        format!("*:{port}")
    } else {
        format!("{address}:{port}")
    }
}

fn format_ipv6_endpoint(address: [u8; 16], scope_id: u32, port: u32) -> String {
    let address = Ipv6Addr::from(address);
    let port = u16::from_be(port as u16);
    if address.is_unspecified() {
        format!("All interfaces:{port}")
    } else if scope_id == 0 {
        format!("[{address}]:{port}")
    } else {
        format!("[{address}%{scope_id}]:{port}")
    }
}

fn format_ipv6_remote_endpoint(address: [u8; 16], scope_id: u32, port: u32) -> String {
    let address = Ipv6Addr::from(address);
    let port = u16::from_be(port as u16);
    if address.is_unspecified() && port == 0 {
        "—".to_string()
    } else if address.is_unspecified() {
        format!("*:{port}")
    } else if scope_id == 0 {
        format!("[{address}]:{port}")
    } else {
        format!("[{address}%{scope_id}]:{port}")
    }
}

fn tcp_state_name(state: u32) -> &'static str {
    match state {
        1 => "CLOSED",
        2 => "LISTENING",
        3 => "SYN_SENT",
        4 => "SYN_RECEIVED",
        5 => "ESTABLISHED",
        6 => "FIN_WAIT_1",
        7 => "FIN_WAIT_2",
        8 => "CLOSE_WAIT",
        9 => "CLOSING",
        10 => "LAST_ACK",
        11 => "TIME_WAIT",
        12 => "DELETE_TCB",
        _ => "UNKNOWN",
    }
}

// ============================================================================
// NPU DETECTION
// ============================================================================

pub fn get_npu_utilization() -> Option<f32> {
    use wfdiag_native_core::wmi::WmiConnection;

    // Check if we have a cached NPU LUID first (fast path)
    // Only create WMI connection if we have a LUID to query
    let npu_luid = match NPU_LUID.get() {
        Some(Some(luid)) => luid.clone(),
        Some(None) => return None, // No NPU LUID was found during init
        None => {
            // LUID not yet initialized - try to discover it
            let wmi_con = WmiConnection::new().ok()?;
            let luid = NPU_LUID.get_or_init(|| discover_npu_luid_with_wmi(&wmi_con));
            luid.clone()?
        }
    };

    // Now query utilization with the known LUID. The discovery only ever
    // yields `luid_0x..._0x...`, so reject anything that could bend the
    // interpolated WQL, and constrain the match to the NPU's own engine
    // type instead of summing every engine on the adapter
    // (2026-09-03 audit).
    if npu_luid.is_empty()
        || !npu_luid
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '_' || c == 'x')
    {
        return None;
    }
    let wmi_con = WmiConnection::new().ok()?;

    // GPU Engine counter names include `_phys_<P>_eng_<E>` between the LUID and
    // `_engtype_<Type>`, and NPU adapters expose Compute or NPU engines.
    let query = format!(
        "SELECT UtilizationPercentage FROM Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine WHERE Name LIKE '%{npu_luid}%[_]engtype[_]Compute' OR Name LIKE '%{npu_luid}%[_]engtype[_]NPU'"
    );

    if let Ok(results) = wmi_con.query(&query) {
        let mut total_util: u64 = 0;
        let mut count = 0;

        for counter in &results {
            if let Some(util) = counter.get("UtilizationPercentage") {
                // WMI can return UtilizationPercentage as string or integer
                let util_val = util
                    .as_u64()
                    .or_else(|| util.as_i64().map(i64::cast_unsigned))
                    .or_else(|| util.as_str().and_then(|s| s.parse::<u64>().ok()));
                if let Some(u) = util_val {
                    total_util += u;
                    count += 1;
                }
            }
        }

        if count > 0 {
            return Some((total_util as f32).min(100.0));
        }
    }

    None
}

fn discover_npu_luid_with_wmi(wmi_con: &wfdiag_native_core::wmi::WmiConnection) -> Option<String> {
    use std::collections::HashSet;

    if let Ok(results) =
        wmi_con.query("SELECT Name FROM Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine")
    {
        let mut luid_engines: HashMap<String, HashSet<String>> = HashMap::new();

        for counter in &results {
            if let Some(name) = counter.get("Name").and_then(|v| v.as_str())
                && let Some(luid_start) = name.find("luid_")
                && let Some(phys_start) = name.find("_phys_")
                // The two scans are independent: a name carrying `_phys_`
                // before `luid_` would make the slice range invalid and
                // abort the process (release profile) on a background
                // sampler thread (2026-09-03 audit). Skip such rows.
                && phys_start > luid_start
            {
                let luid = &name[luid_start..phys_start];
                if let Some(engtype_start) = name.find("_engtype_") {
                    let engtype = &name[engtype_start + 9..];
                    luid_engines
                        .entry(luid.to_string())
                        .or_default()
                        .insert(engtype.to_string());
                }
            }
        }

        let has_npu_engine = |engine_types: &HashSet<String>| {
            engine_types.contains("Compute") || engine_types.contains("NPU")
        };

        // First: find device with ONLY Compute/NPU engine (definitely NPU)
        for (luid, engine_types) in &luid_engines {
            if engine_types.len() == 1 && has_npu_engine(engine_types) {
                return Some(luid.clone());
            }
        }

        // Second: find device without 3D but with Compute/NPU (likely NPU)
        for (luid, engine_types) in &luid_engines {
            if !engine_types.contains("3D") && has_npu_engine(engine_types) {
                return Some(luid.clone());
            }
        }
    }

    None
}

// DXCore attribute GUIDs that are not (yet) in the windows crate metadata.
// Values are from Microsoft's dxcore_interface.h documentation
// (learn.microsoft.com "DXCore adapter attribute GUIDs"). The D3D12
// CORE_COMPUTE / GRAPHICS attributes ARE bound by the crate and are used
// via their crate constants.

/// ML-capable devices (NPUs and GPUs); reported by drivers that support the
/// DirectX meta-commands required for ML workloads.
const DXCORE_ADAPTER_ATTRIBUTE_D3D12_GENERIC_ML: windows::core::GUID =
    windows::core::GUID::from_values(
        0xb71b_0d41,
        0x1088,
        0x422f,
        [0xa2, 0x7c, 0x02, 0x50, 0xb7, 0xd3, 0xa9, 0x88],
    );

/// The runtime-agnostic hardware type Microsoft documents for NPUs —
/// "declared by NPUs with or without compute shader support", reported by
/// the driver or inferred by `DXCore` itself (the same signal Task Manager
/// uses to label adapters). This is the primary, OS-authoritative NPU
/// detection on Windows 11 24H2+.
const DXCORE_HARDWARE_TYPE_ATTRIBUTE_NPU: windows::core::GUID = windows::core::GUID::from_values(
    0xd461_40c4,
    0xadd7,
    0x451b,
    [0x9e, 0x56, 0x06, 0xfe, 0x8c, 0x3b, 0x58, 0xed],
);

/// Known non-NPU device names, kept as defense-in-depth for the fallback
/// classifier on Windows builds that predate the hardware-type attributes.
const NPU_EXCLUDED_NAMES: &[&str] = &[
    // Virtual/emulated devices
    "umbus",
    "enumerator",
    "virtual",
    "microsoft basic",
    "remote desktop",
    "remote display",
    // USB/HID/Input devices (Issue #10)
    "usb",
    "hid",
    "input device",
    "keyboard",
    "mouse",
    "touchpad",
    "touchscreen",
    "gamepad",
    "joystick",
    "controller",
    // Storage/Network (sometimes have compute caps)
    "storage",
    "ahci",
    "nvme controller",
    "sata",
    "raid",
    "ethernet",
    "wifi",
    "wireless",
    "network adapter",
    "bluetooth",
];

/// Names that positively identify an NPU.
const NPU_IDENTIFIERS: &[&str] = &[
    "neural",
    "hexagon",
    "ai accelerator",
    "ai boost",
    "xdna",
    "myriad",
];

/// PCI/ACPI vendor ids of NPU silicon vendors: Intel 0x8086; AMD 0x1022
/// (NPU/IPU devices — deliberately not 0x1002, which is Radeon graphics);
/// Qualcomm 0x17CB (PCI) and 0x5143 ("QCOM" ACPI). "Microsoft" is NOT
/// vendor evidence — that matched virtual devices.
const NPU_VENDOR_IDS: &[u32] = &[0x8086, 0x1022, 0x17CB, 0x5143];

/// Everything the fallback classifier may consider about one `DXCore`
/// adapter. Pure data, so classification is unit-testable.
#[derive(Debug, Clone, Default)]
struct NpuAdapterEvidence {
    name: String,
    /// The OS itself reports the NPU hardware type for this adapter.
    os_reports_npu: bool,
    has_compute: bool,
    has_graphics: bool,
    /// `DXCoreAdapterProperty::IsHardware`; None = property unsupported.
    is_hardware: Option<bool>,
    /// `vendorID` from `DXCoreAdapterProperty::HardwareID`; None = unavailable.
    vendor_id: Option<u32>,
}

/// Whether a lower-case name says NPU. "npu" counts only as its own word,
/// numbered or not: "input" contains it too.
fn names_npu(name: &str) -> bool {
    NPU_IDENTIFIERS.iter().any(|id| name.contains(id))
        || name
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word.trim_end_matches(|c: char| c.is_ascii_digit()) == "npu")
}

/// Fallback NPU classification for Windows builds without the hardware-type
/// attribute: positive evidence only — a software adapter or a blocklisted
/// virtual device is never an NPU, a name match is sufficient, and a
/// capability-only match additionally requires known NPU silicon (by
/// hardware id when available, by vendor name otherwise).
fn classify_npu_adapter(e: &NpuAdapterEvidence) -> bool {
    let name = e.name.to_lowercase();
    if name.is_empty() || e.is_hardware == Some(false) {
        return false;
    }
    if NPU_EXCLUDED_NAMES.iter().any(|ex| name.contains(ex)) {
        return false;
    }
    if e.os_reports_npu {
        return true;
    }
    if names_npu(&name) {
        return true;
    }
    if !e.has_compute || e.has_graphics {
        return false;
    }
    match e.vendor_id {
        Some(vendor) => NPU_VENDOR_IDS.contains(&vendor),
        None => ["qualcomm", "intel", "amd"]
            .iter()
            .any(|vendor| name.contains(vendor)),
    }
}

/// `DXCoreAdapterProperty::IsHardware` for an adapter, if the OS supports it.
unsafe fn dxcore_adapter_is_hardware(
    adapter: &windows::Win32::Graphics::DXCore::IDXCoreAdapter,
) -> Option<bool> {
    use windows::Win32::Graphics::DXCore::IsHardware;
    unsafe {
        if !adapter.IsPropertySupported(IsHardware) {
            return None;
        }
        let mut value = false;
        adapter
            .GetProperty(
                IsHardware,
                std::mem::size_of::<bool>(),
                (&raw mut value).cast(),
            )
            .ok()?;
        Some(value)
    }
}

/// `vendorID` from `DXCoreAdapterProperty::HardwareID`, if available.
unsafe fn dxcore_adapter_vendor_id(
    adapter: &windows::Win32::Graphics::DXCore::IDXCoreAdapter,
) -> Option<u32> {
    use windows::Win32::Graphics::DXCore::{DXCoreHardwareID, HardwareID};
    unsafe {
        if !adapter.IsPropertySupported(HardwareID) {
            return None;
        }
        let mut hardware_id = DXCoreHardwareID::default();
        adapter
            .GetProperty(
                HardwareID,
                std::mem::size_of::<DXCoreHardwareID>(),
                (&raw mut hardware_id).cast(),
            )
            .ok()?;
        Some(hardware_id.vendorID)
    }
}

/// `DriverDescription` of an adapter, trimmed; None when empty/unreadable.
unsafe fn dxcore_adapter_name(
    adapter: &windows::Win32::Graphics::DXCore::IDXCoreAdapter,
) -> Option<String> {
    use windows::Win32::Graphics::DXCore::DriverDescription;
    unsafe {
        let size = adapter
            .GetPropertySize(DriverDescription)
            .ok()
            .filter(|size| *size > 0)?;
        let mut buffer: Vec<u8> = vec![0; size];
        adapter
            .GetProperty(DriverDescription, size, buffer.as_mut_ptr().cast())
            .ok()?;
        let name = String::from_utf8_lossy(&buffer)
            .trim_end_matches('\0')
            .to_string();
        (!name.is_empty()).then_some(name)
    }
}

/// Primary detection, exactly the way Microsoft documents it: ask `DXCore`
/// for the adapters whose hardware type IS "NPU" (driver-declared or
/// OS-inferred; also catches MCDM NPUs without a D3D user-mode driver) and
/// take the first real hardware one.
unsafe fn find_npu_by_hardware_type(
    factory: &windows::Win32::Graphics::DXCore::IDXCoreAdapterFactory,
) -> Option<String> {
    use windows::Win32::Graphics::DXCore::{IDXCoreAdapter, IDXCoreAdapterList};
    unsafe {
        let list: IDXCoreAdapterList = factory
            .CreateAdapterList(&[DXCORE_HARDWARE_TYPE_ATTRIBUTE_NPU])
            .ok()?;
        for index in 0..list.GetAdapterCount() {
            let Ok(adapter) = list.GetAdapter::<IDXCoreAdapter>(index) else {
                continue;
            };
            if dxcore_adapter_is_hardware(&adapter) == Some(false) {
                continue;
            }
            if let Some(name) = dxcore_adapter_name(&adapter) {
                return Some(name);
            }
        }
        None
    }
}

/// Fallback for Windows builds that predate the hardware-type attributes:
/// enumerate ML/compute adapters and apply `classify_npu_adapter`.
unsafe fn find_npu_by_ml_evidence(
    factory: &windows::Win32::Graphics::DXCore::IDXCoreAdapterFactory,
) -> Option<String> {
    use windows::Win32::Graphics::DXCore::{
        DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE, DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS,
        IDXCoreAdapter, IDXCoreAdapterList,
    };
    unsafe {
        let list: IDXCoreAdapterList = factory
            .CreateAdapterList(&[DXCORE_ADAPTER_ATTRIBUTE_D3D12_GENERIC_ML])
            .or_else(|_| factory.CreateAdapterList(&[DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE]))
            .ok()?;
        for index in 0..list.GetAdapterCount() {
            let Ok(adapter) = list.GetAdapter::<IDXCoreAdapter>(index) else {
                continue;
            };
            let Some(name) = dxcore_adapter_name(&adapter) else {
                continue;
            };
            let evidence = NpuAdapterEvidence {
                name,
                os_reports_npu: adapter.IsAttributeSupported(&DXCORE_HARDWARE_TYPE_ATTRIBUTE_NPU),
                has_compute: adapter
                    .IsAttributeSupported(&DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE),
                has_graphics: adapter
                    .IsAttributeSupported(&DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS),
                is_hardware: dxcore_adapter_is_hardware(&adapter),
                vendor_id: dxcore_adapter_vendor_id(&adapter),
            };
            if classify_npu_adapter(&evidence) {
                return Some(evidence.name);
            }
        }
        None
    }
}

fn detect_npu_dxcore() -> Option<(String, u32)> {
    use windows::Win32::Graphics::DXCore::{DXCoreCreateAdapterFactory, IDXCoreAdapterFactory};

    unsafe {
        let factory: IDXCoreAdapterFactory = DXCoreCreateAdapterFactory().ok()?;
        if let Some(name) = find_npu_by_hardware_type(&factory) {
            return Some((name, 1));
        }
        find_npu_by_ml_evidence(&factory).map(|name| (name, 1))
    }
}

/// The query for candidates also returns every device with "input" in its
/// name, so the name or description itself must say NPU. The device's vendor
/// is no evidence here. Endpoints that software creates (`SWD\`), such as
/// microphones and voices, are not processors.
fn pnp_device_is_npu(name: &str, description: &str, device_id: &str) -> bool {
    !device_id.to_ascii_uppercase().starts_with("SWD\\")
        && classify_npu_adapter(&NpuAdapterEvidence {
            name: format!("{name} {description}"),
            ..NpuAdapterEvidence::default()
        })
}

/// Positive `PnP` device evidence of an NPU (an actual device is present).
/// This is the only WMI signal allowed to claim NPU availability. The loose
/// LIKE query alone is NOT trusted: every candidate goes through the same
/// exclusion list / classifier as the `DXCore` fallback, so a virtual or
/// bus-enumerator device whose name merely contains "NPU" cannot be
/// promoted to a real NPU.
fn detect_npu_pnp_device() -> Option<String> {
    use wfdiag_native_core::wmi::WmiConnection;

    let wmi_con = WmiConnection::new().ok()?;
    let results = wmi_con
        .query(
            "SELECT Name, DeviceID, Description FROM Win32_PnPEntity WHERE \
             Name LIKE '%NPU%' OR \
             Name LIKE '%Neural%' OR \
             Name LIKE '%AI Accelerator%' OR \
             Name LIKE '%Hexagon%' OR \
             Description LIKE '%Neural Processing%' OR \
             DeviceID LIKE '%NPU%'",
        )
        .ok()?;
    results.iter().find_map(|device| {
        let text = |key: &str| device.get(key).and_then(|v| v.as_str()).unwrap_or("");
        let name = device.get("Name").and_then(|v| v.as_str())?;
        pnp_device_is_npu(name, text("Description"), text("DeviceID")).then(|| name.to_string())
    })
}

/// CPU-family heuristic: this processor family normally ships with an NPU.
/// NOT device evidence — the NPU may be disabled or missing a driver — so
/// it never sets `npu_available`; it only enriches the diagnostics text.
fn detect_npu_cpu_hint() -> Option<String> {
    use wfdiag_native_core::wmi::WmiConnection;

    let wmi_con = WmiConnection::new().ok()?;
    let cpu_results = wmi_con.query("SELECT Name FROM Win32_Processor").ok()?;
    let name = cpu_results
        .first()
        .and_then(|cpu| cpu.get("Name"))
        .and_then(|value| value.as_str())?;
    let name_lower = name.to_lowercase();

    if name_lower.contains("core ultra")
        || name_lower.contains("meteor lake")
        || name_lower.contains("arrow lake")
        || name_lower.contains("lunar lake")
    {
        return Some(format!("{name} (Intel NPU)"));
    }
    if name_lower.contains("ryzen ai")
        || name_lower.contains("ryzen 8000")
        || name_lower.contains("ryzen 9000")
    {
        return Some(format!("{name} (AMD XDNA NPU)"));
    }
    if name_lower.contains("snapdragon")
        || name_lower.contains("x elite")
        || name_lower.contains("x plus")
    {
        return Some(format!("{name} (Qualcomm Hexagon NPU)"));
    }
    None
}

// ============================================================================
// UPTIME
// ============================================================================

#[must_use]
pub fn get_uptime_seconds() -> u64 {
    unsafe { GetTickCount64() / 1000 }
}

// ============================================================================
// NPU DIAGNOSTIC INFO
// ============================================================================

/// Get detailed NPU diagnostic information for the diagnostics tab
#[must_use]
pub fn get_npu_diagnostic_info() -> serde_json::Value {
    use serde_json::json;

    // Try DXCore first (fast)
    if let Some((name, _)) = detect_npu_dxcore() {
        let tops = estimate_npu_tops(&name);
        return json!({
            "detected": true,
            "name": name,
            "detection_method": "DXCore",
            "tops_estimate": tops,
            "phi_silica_capable": tops.map(|t| t >= 40),
            "status": "Available",
            "description": format_npu_description(&name, tops),
        });
    }

    // Fall back to WMI device evidence (slower but catches more devices)
    if let Some(name) = detect_npu_pnp_device() {
        let tops = estimate_npu_tops(&name);
        return json!({
            "detected": true,
            "name": name,
            "detection_method": "WMI",
            "tops_estimate": tops,
            "phi_silica_capable": tops.map(|t| t >= 40),
            "status": "Available",
            "description": format_npu_description(&name, tops),
        });
    }

    // No NPU device found. The CPU-family heuristic is context, not
    // detection: the silicon normally includes an NPU, but no device is
    // visible (disabled in firmware, missing driver, or cut-down SKU).
    if let Some(hint) = detect_npu_cpu_hint() {
        return json!({
            "detected": false,
            "name": null,
            "detection_method": null,
            "tops_estimate": null,
            "phi_silica_capable": false,
            "status": "Not Detected",
            "cpu_hint": hint,
            "description": format!(
                "No NPU device was detected. This processor ({hint}) normally includes one — \
                 it may be disabled in firmware or missing a driver."
            ),
        });
    }

    // No NPU detected
    json!({
        "detected": false,
        "name": null,
        "detection_method": null,
        "tops_estimate": null,
        "phi_silica_capable": false,
        "status": "Not Detected",
        "description": "No Neural Processing Unit (NPU) detected. NPUs are available on Copilot+ PCs with Snapdragon X, Intel Core Ultra, or AMD Ryzen AI processors.",
    })
}

/// Published speed (TOPS) of the NPU generation a device name identifies.
/// Most names do not: "Intel(R) AI Boost" is on 11 and 48 TOPS processors.
/// Those give no figure rather than a wrong one.
fn estimate_npu_tops(name: &str) -> Option<u32> {
    let name = name.to_lowercase();
    // The second generation is faster, by how much depends on the model.
    if name.split_whitespace().any(|word| word == "x2") {
        return None;
    }
    [
        (["snapdragon x", "x elite", "x plus"], 45),
        (["lunar lake"; 3], 48),
        (["xdna 2", "xdna2", "strix"], 50),
    ]
    .into_iter()
    .find(|(names, _)| names.iter().any(|known| name.contains(known)))
    .map(|(_, tops)| tops)
}

/// Format a human-readable NPU description
fn format_npu_description(name: &str, tops: Option<u32>) -> String {
    let tops_str = tops.map_or_else(
        || "Unknown performance".to_string(),
        |t| format!("{t} TOPS"),
    );

    let copilot_status = if tops.is_some_and(|t| t >= 40) {
        "Meets the Copilot+ NPU threshold (40+ TOPS). Check Windows AI availability in Settings."
    } else if tops.is_some() {
        "Below the Copilot+ NPU threshold (40 TOPS)."
    } else {
        "Performance specifications unknown."
    };

    format!("{name}\nEstimated Performance: {tops_str}\n{copilot_status}")
}

#[cfg(test)]
mod tests {

    #[test]
    fn stalled_refresh_reuses_the_capture_timestamp() {
        let mut frame = FastStats::placeholder(MonitorProfile::SystemOnly);
        frame.capture_id = 25;
        frame.timestamp = 1_750_000_000;
        frame.captured_at = Instant::now()
            .checked_sub(Duration::from_secs(30))
            .unwrap_or(frame.captured_at);
        frame.cpu_utilization = 96.0;
        frame.memory_total = 1 << 30;
        frame.adapter_snapshot.npu = Some(crate::adapter_monitor::AdapterMetrics::default());
        let cache = Arc::new(Mutex::new(Some(Arc::new(frame))));
        // Hold all refreshes, including the independent disk and NPU caches.
        let refreshing = Arc::new(AtomicBool::new(true));
        for tick in 0..16 {
            let sample = futures::executor::block_on(collect_stats_optimized(
                &Arc::default(),
                &Arc::new(Mutex::new(NetworkState {
                    bytes: HashMap::new(),
                    last_update: Instant::now(),
                })),
                &Arc::default(),
                &Arc::default(),
                &Arc::default(),
                &cache,
                &Arc::new(RwLock::new(MonitorProfile::SystemOnly)),
                &refreshing,
                &refreshing,
                &refreshing,
                tick,
            ));
            assert_eq!(sample.capture_id, 25);
            assert_eq!(sample.timestamp, 1_750_000_000);
        }
    }

    #[test]
    fn processor_use_falls_back_to_the_system_times() {
        // Kernel time includes idle time: 400 idle of 1,000 total is 60 % busy.
        assert_eq!(
            cpu_percent_between([1_000, 5_000, 2_000], [1_400, 5_700, 2_300]),
            Some(60.0)
        );
        assert_eq!(
            cpu_percent_between([0, 0, 0], [1_000, 1_000, 0]),
            Some(0.0),
            "a fully idle interval"
        );
        // No time passed, or a counter went backwards: unknown, not a figure.
        assert_eq!(cpu_percent_between([5, 5, 5], [5, 5, 5]), None);
        assert_eq!(cpu_percent_between([9, 9, 9], [1, 9, 9]), None);

        // The real call works for any user, and two readings give a figure.
        let mut state = PdhState::default();
        let (first, per_cpu, _) = state.without_counters(4);
        assert_eq!(
            (first, per_cpu.len()),
            (0.0, 4),
            "one reading is not a rate"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
        let (overall, per_cpu, _) = state.without_counters(4);
        assert!((0.0..=100.0).contains(&overall), "{overall}");
        assert_eq!(per_cpu, vec![overall; 4]);
    }

    /// The fallback also serves a tick where the query collected but no
    /// processor counter could be read. Its interval must be that tick, not
    /// the instant since the baseline was last touched.
    #[test]
    fn the_fallback_measures_a_whole_tick_when_no_processor_counter_can_be_read() {
        let state = Arc::new(std::sync::Mutex::new(PdhState::default()));
        // Opens the query and takes the first sample a rate needs.
        let _ = get_pdh_stats(&state, 1);
        // Asking for no processors leaves no processor counter to read,
        // which is what a failed read of every one of them looks like.
        let _ = get_pdh_stats(&state, 0);
        let busy_until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        let mut spins = 0_u64;
        while std::time::Instant::now() < busy_until {
            spins = std::hint::black_box(spins.wrapping_add(1));
        }
        let (overall, _, _) = get_pdh_stats(&state, 0);
        assert!(overall > 0.0, "a busy tick read as {overall} %");
    }
    use super::*;

    fn process(pid: u32, name: &str, cpu_percent: f32, memory_percent: f32) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: 0,
            name: name.to_string(),
            exe_path: String::new(),
            command: name.to_string(),
            user: String::new(),
            cpu_percent,
            memory_percent,
            memory_mb: f64::from(memory_percent) * 10.0,
            virtual_memory_mb: 100.0,
            shared_memory_mb: 0.0,
            gpu_percent: 0.0,
            gpu_memory_mb: 0.0,
            npu_percent: 0.0,
            npu_memory_mb: 0.0,
            cpu_time_secs: 0,
            start_time: 1,
            creation_ticks: 1,
            status: "Running".to_string(),
            thread_count: 1,
            handle_count: 1,
            priority: 0,
            io_read_bytes: 0,
            io_write_bytes: 0,
            is_elevated: false,
            efficiency_mode: false,
            arch: ProcessArch::Native,
            tree_depth: 0,
            tree_prefix: String::new(),
            has_children: false,
            is_collapsed: false,
            name_lower: name.to_lowercase(),
            command_lower: name.to_lowercase(),
        }
    }

    #[test]
    fn process_cpu_history_prunes_exited_pids() {
        let now = Instant::now();
        let mut prev = ProcessCpuTimes::from([
            (100, (10, 1, now)),
            (200, (20, 1, now)),
            (300, (30, 1, now)),
        ]);
        let current_pids = HashSet::from([100, 300]);

        prune_process_cpu_times(&mut prev, &current_pids);

        assert!(prev.contains_key(&100));
        assert!(!prev.contains_key(&200));
        assert!(prev.contains_key(&300));
    }

    #[test]
    fn monitor_profiles_make_process_demand_explicit() {
        let basic = MonitorProfile::Legacy {
            include_process_adapter_stats: false,
        };
        let extended = MonitorProfile::Legacy {
            include_process_adapter_stats: true,
        };

        assert!(basic.includes_processes());
        assert!(!basic.includes_process_adapter_stats());
        assert!(extended.includes_processes());
        assert!(extended.includes_process_adapter_stats());
        assert!(!MonitorProfile::SystemOnly.includes_processes());
        assert!(!MonitorProfile::SystemOnly.includes_process_adapter_stats());
    }

    #[test]
    fn process_snapshot_expires_on_the_two_second_boundary() {
        let captured_instant = Instant::now();
        let snapshot = ProcessSnapshot {
            processes: Vec::new(),
            captured_at: 123,
            captured_instant,
        };

        assert!(snapshot.is_fresh_at(captured_instant));
        assert!(
            snapshot.is_fresh_at(
                (captured_instant + PROCESS_SNAPSHOT_INTERVAL)
                    .checked_sub(Duration::from_millis(1))
                    .expect("interval is longer than 1ms")
            )
        );
        assert!(!snapshot.is_fresh_at(captured_instant + PROCESS_SNAPSHOT_INTERVAL));
    }

    #[test]
    fn process_snapshot_pagination_preserves_capture_time() {
        let processes = vec![
            process(1, "alpha.exe", 5.0, 10.0),
            process(2, "beta.exe", 20.0, 30.0),
        ];

        let page = paginate_process_snapshot(
            &processes,
            1_234_567,
            &ProcessQuery {
                search: "beta".to_string(),
                ..ProcessQuery::default()
            },
        );

        assert_eq!(page.captured_at, 1_234_567);
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].pid, 2);
    }

    #[test]
    fn programmatic_process_query_default_uses_the_ui_page_size() {
        let query = ProcessQuery::default();

        assert_eq!(query.offset, 0);
        assert_eq!(query.limit, 100);
        assert_eq!(query.search.len(), 0);
    }

    #[test]
    fn process_page_filters_sorts_and_clamps_page_size() {
        let page = paginate_processes(
            &[
                process(1, "alpha.exe", 5.0, 10.0),
                process(2, "beta.exe", 20.0, 30.0),
                process(3, "beta-helper.exe", 10.0, 20.0),
            ],
            &ProcessQuery {
                search: "BETA".to_string(),
                sort_by: ProcessSortKey::CpuPercent,
                sort_direction: ProcessSortDirection::Desc,
                offset: 0,
                limit: 999,
            },
        );

        assert_eq!(page.total, 2);
        assert_eq!(page.limit, 250);
        assert_eq!(page.items[0].pid, 2);
        assert_eq!(page.items[1].pid, 3);
    }

    #[test]
    fn process_page_filter_matches_pid_and_status() {
        let mut suspended = process(42, "alpha.exe", 5.0, 10.0);
        suspended.status = "Suspended".to_string();
        let running = process(9001, "beta.exe", 20.0, 30.0);

        let by_pid = paginate_processes(
            &[suspended.clone(), running.clone()],
            &ProcessQuery {
                search: "9001".to_string(),
                ..ProcessQuery::default()
            },
        );
        assert_eq!(by_pid.items.len(), 1);
        assert_eq!(by_pid.items[0].pid, 9001);

        let by_status = paginate_processes(
            &[suspended, running],
            &ProcessQuery {
                search: "SUSPENDED".to_string(),
                ..ProcessQuery::default()
            },
        );
        assert_eq!(by_status.items.len(), 1);
        assert_eq!(by_status.items[0].pid, 42);
    }

    #[test]
    fn process_page_moves_an_out_of_range_offset_to_the_last_page() {
        let page = paginate_processes(
            &[
                process(1, "alpha.exe", 5.0, 10.0),
                process(2, "beta.exe", 20.0, 30.0),
                process(3, "gamma.exe", 10.0, 20.0),
            ],
            &ProcessQuery {
                search: String::new(),
                sort_by: ProcessSortKey::Name,
                sort_direction: ProcessSortDirection::Asc,
                offset: 100,
                limit: 2,
            },
        );

        assert_eq!(page.offset, 2);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].name, "gamma.exe");
    }

    #[test]
    fn native_network_rows_format_addresses_ports_and_states() {
        assert_eq!(format_ipv4_endpoint(0x0100_007f, 0x5000), "127.0.0.1:80");
        assert_eq!(format_ipv4_endpoint(0, 0x5000), "All interfaces:80");
        assert_eq!(format_ipv4_remote_endpoint(0, 0), "—");
        assert_eq!(
            format_ipv6_endpoint(Ipv6Addr::LOCALHOST.octets(), 0, 0x9001),
            "[::1]:400"
        );
        assert_eq!(
            format_ipv6_endpoint(Ipv6Addr::UNSPECIFIED.octets(), 0, 0x5000),
            "All interfaces:80"
        );
        assert_eq!(
            format_ipv6_remote_endpoint(Ipv6Addr::UNSPECIFIED.octets(), 0, 0),
            "—"
        );
        assert_eq!(
            format_ipv6_endpoint("fe80::1".parse::<Ipv6Addr>().unwrap().octets(), 7, 0x5000,),
            "[fe80::1%7]:80"
        );
        assert_eq!(tcp_state_name(2), "LISTENING");
        assert_eq!(tcp_state_name(5), "ESTABLISHED");
        assert_eq!(tcp_state_name(u32::MAX), "UNKNOWN");
    }

    #[test]
    fn active_network_connections_sort_ahead_of_wildcard_listeners() {
        let connection = |status: &str, local: &str, remote: &str| NetworkConnection {
            pid: 0,
            process_name: None,
            protocol: "TCP".to_string(),
            local_addr: local.to_string(),
            remote_addr: remote.to_string(),
            status: status.to_string(),
        };
        let mut connections = [
            connection("BOUND", "All interfaces:5353", "—"),
            connection("LISTENING", "All interfaces:445", "—"),
            connection("TIME_WAIT", "192.0.2.10:51000", "198.51.100.20:443"),
            connection("ESTABLISHED", "192.0.2.10:51001", "198.51.100.20:443"),
        ];
        connections.sort_by_key(network_connection_display_rank);

        assert_eq!(connections[0].status, "ESTABLISHED");
        assert_eq!(connections[1].status, "TIME_WAIT");
        assert_eq!(connections[2].status, "LISTENING");
        assert_eq!(connections[3].status, "BOUND");
    }

    fn npu_evidence(name: &str) -> NpuAdapterEvidence {
        NpuAdapterEvidence {
            name: name.to_string(),
            os_reports_npu: false,
            has_compute: true,
            has_graphics: false,
            is_hardware: None,
            vendor_id: None,
        }
    }

    #[test]
    fn each_byte_on_the_network_is_counted_once() {
        let row = |luid, hardware, filter, sent| InterfaceRow {
            luid,
            up: true,
            loopback: false,
            hardware,
            filter,
            bytes: (sent, 2 * sent),
        };
        let table = [
            row(1, true, false, 100),
            // Filter drivers on the adapter repeat its counters.
            row(2, false, true, 100),
            row(3, false, true, 100),
            // A VPN's traffic also leaves through the adapter.
            row(4, false, false, 60),
        ];
        assert_eq!(
            traffic_of(table.into_iter()),
            HashMap::from([(1, (100, 200))])
        );
        let mut away = table;
        away[0].up = false;
        assert_eq!(
            traffic_of(away.into_iter()),
            HashMap::from([(4, (60, 120))]),
            "without a physical link the virtual one is what is measured"
        );
        away[3].loopback = true;
        assert!(traffic_of(away.into_iter()).is_empty());
    }

    #[test]
    fn processor_instances_leave_the_totals_out() {
        assert_eq!(processor_instance("0,3"), Some((0, 3)));
        assert_eq!(processor_instance("1,63"), Some((1, 63)));
        assert_eq!(processor_instance("0,_Total"), None);
        assert_eq!(processor_instance("_Total"), None);
    }

    /// The counter for PCs with several processor groups lists every
    /// processor on any PC.
    #[test]
    fn one_counter_reads_every_processor() {
        let mut query = PDH_HQUERY::default();
        let path: Vec<u16> = r"\Processor Information(*)\% Processor Time"
            .encode_utf16()
            .chain([0])
            .collect();
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: valid output slots and a terminated path; the query is
        // closed below.
        unsafe {
            assert_eq!(PdhOpenQueryW(PCWSTR::null(), 0, &raw mut query), 0);
            assert_eq!(
                PdhAddEnglishCounterW(query, PCWSTR(path.as_ptr()), 0, &raw mut counter),
                0
            );
            assert_eq!(PdhCollectQueryData(query), 0);
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(PdhCollectQueryData(query), 0);
        }
        let values = read_processors(&SendPtr(counter.0));
        // SAFETY: the query is open and not used again.
        unsafe { PdhCloseQuery(query) };
        assert_eq!(values.len(), processor_count());
        assert!(values.iter().flatten().count() > 0);
    }

    #[test]
    fn a_process_share_is_not_measured_across_a_pause() {
        let now = Instant::now();
        let busy = NativeProcessInfo {
            pid: 4,
            create_time: 1,
            kernel_time: 10_000_000,
            ..Default::default()
        };
        let share = |age: u64| {
            now.checked_sub(Duration::from_secs(age))
                .map(|then| process_cpu_percent(&busy, Some(&(0, 1, then)), now, 1))
        };
        assert_eq!(share(2), Some(50.0));
        assert_eq!(share(3_600), Some(0.0));
    }

    #[test]
    fn input_devices_are_not_npus() {
        for name in [
            "Portable Device Control (Input)",
            "Microphone Input (Intel(R) Smart Sound)",
            "HID-compliant consumer input",
        ] {
            assert!(!names_npu(&name.to_lowercase()), "{name}");
            assert!(!pnp_device_is_npu(name, "", r"PCI\VEN_8086"), "{name}");
        }
        assert!(names_npu("npu compute accelerator device"));
        assert!(names_npu("snapdragon(r) npu0"));
        assert!(pnp_device_is_npu(
            "NPU Compute Accelerator Device",
            "",
            r"PCI\VEN_1022"
        ));
        assert!(!pnp_device_is_npu("Neural voice", "", r"SWD\MMDEVAPI\1"));
    }

    #[test]
    fn a_name_shared_by_several_npus_gives_no_speed() {
        for name in [
            "Intel(R) AI Boost",
            "NPU Compute Accelerator Device",
            "AMD IPU Device",
            "Qualcomm(R) Hexagon(TM) NPU",
            "Snapdragon X2 Elite NPU",
        ] {
            assert_eq!(estimate_npu_tops(name), None, "{name}");
        }
        assert_eq!(estimate_npu_tops("Snapdragon(R) X Elite NPU"), Some(45));
    }

    #[test]
    fn umbus_and_virtual_adapters_are_never_npus() {
        for name in [
            "UMBus Enumerator",
            "UMBus Root Bus Enumerator",
            "Microsoft Basic Render Driver",
            "Microsoft Remote Display Adapter",
        ] {
            assert!(!classify_npu_adapter(&npu_evidence(name)), "{name}");
            // Even with a claimed vendor id, the blocklist wins.
            assert!(
                !classify_npu_adapter(&NpuAdapterEvidence {
                    vendor_id: Some(0x1414),
                    ..npu_evidence(name)
                }),
                "{name} with vendor id"
            );
        }
    }

    #[test]
    fn software_adapters_are_rejected_even_with_npu_names() {
        assert!(!classify_npu_adapter(&NpuAdapterEvidence {
            is_hardware: Some(false),
            ..npu_evidence("Some Emulated NPU Device")
        }));
        assert!(!classify_npu_adapter(&npu_evidence("")));
    }

    #[test]
    fn npu_name_identifiers_are_sufficient_evidence() {
        assert!(classify_npu_adapter(&npu_evidence("Intel(R) AI Boost")));
        assert!(classify_npu_adapter(&npu_evidence(
            "Qualcomm(R) Hexagon(TM) NPU"
        )));
        assert!(classify_npu_adapter(&npu_evidence("AMD XDNA Processor")));
    }

    #[test]
    fn os_reported_npu_hardware_type_is_decisive() {
        assert!(classify_npu_adapter(&NpuAdapterEvidence {
            os_reports_npu: true,
            has_compute: false,
            ..npu_evidence("Vendor ML Coprocessor")
        }));
    }

    #[test]
    fn vendor_hardware_id_beats_name_matching() {
        // Real AMD NPU device id → accepted even without an NPU-ish name
        assert!(classify_npu_adapter(&NpuAdapterEvidence {
            vendor_id: Some(0x1022),
            ..npu_evidence("AMD IPU Device")
        }));
        // A Microsoft vendor id must NOT count as NPU silicon
        assert!(!classify_npu_adapter(&NpuAdapterEvidence {
            vendor_id: Some(0x1414),
            ..npu_evidence("Compute Device")
        }));
        // Without a hardware id, a vendor name is the (weaker) fallback
        assert!(classify_npu_adapter(&npu_evidence("AMD IPU Device")));
        assert!(!classify_npu_adapter(&npu_evidence(
            "Microsoft Compute Device"
        )));
    }

    #[test]
    fn graphics_capable_adapters_are_gpus_not_npus() {
        for name in ["NVIDIA GeForce RTX 4080", "Intel(R) Iris(R) Xe Graphics"] {
            assert!(
                !classify_npu_adapter(&NpuAdapterEvidence {
                    has_graphics: true,
                    vendor_id: Some(0x8086),
                    ..npu_evidence(name)
                }),
                "{name}"
            );
        }
    }
}
