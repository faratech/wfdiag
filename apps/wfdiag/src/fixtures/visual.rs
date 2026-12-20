//! Deterministic visual fixtures for QA and validation runs.

#![deny(unsafe_code)]

use crate::app::state::Page;
// `ActionRequest` stays ungated: the `LiveTestFixture::permits_actions`
// signature (not validation-gated) names it.
use wfdiag_native_remediation::broker::ActionRequest;
#[cfg(feature = "validation")]
use wfdiag_native_remediation::broker::current_action_catalog_fingerprint;
#[cfg(feature = "validation")]
use wfdiag_native_remediation::remediation;
#[cfg(feature = "validation")]
use wfdiag_native_remediation::runtime::{
    ActionItemRun, ActionItemStatus, ActionRunStatus, ActionRunSummary,
};
#[cfg(feature = "validation")]
use wfdiag_native_system::SystemInfo;
#[cfg(feature = "validation")]
use wfdiag_ui_core::SystemStats;

/// Deterministic Store 2.5.8 visual states used only by screenshot/QA automation.
/// The normal application path remains `Live` unless the environment variable is set.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum VisualState {
    #[default]
    Live,
    MonitorEmpty,
    ProcessesEmpty,
    HistoryEmpty,
    AiEmptyCompact,
    IssueToChat,
    AiConversationDesktop,
    AiConversationTopCompact,
    AiConversationBottomCompact,
    SettingsBottom,
    RemediationPartial,
    #[cfg(feature = "validation")]
    ScanReview,
}

impl VisualState {
    /// Pure parser for the visual-state knob (#186).
    ///
    /// The environment read that feeds this lives in `fixtures::knobs` and is
    /// compiled out without the `validation` feature; a shipping build calls
    /// this with `""` so the production default stays on one code path.
    pub(crate) fn parse(value: &str) -> Self {
        match value.to_ascii_lowercase().replace('_', "-").as_str() {
            "monitor-empty-desktop-dark" | "monitor-empty" => Self::MonitorEmpty,
            "processes-empty-desktop-dark" | "processes-empty" => Self::ProcessesEmpty,
            "history-empty-desktop-dark" | "history-empty" => Self::HistoryEmpty,
            "ai-empty-compact-dark" | "ai-empty-compact" => Self::AiEmptyCompact,
            "issue-to-chat-desktop-dark" | "issue-to-chat" => Self::IssueToChat,
            "ai-conversation-desktop-dark" | "ai-conversation-desktop" => {
                Self::AiConversationDesktop
            }
            "ai-conversation-top-compact-dark" | "ai-conversation-top-compact" => {
                Self::AiConversationTopCompact
            }
            "ai-conversation-bottom-compact-dark" | "ai-conversation-bottom-compact" => {
                Self::AiConversationBottomCompact
            }
            "settings-bottom-desktop-dark" | "settings-bottom" => Self::SettingsBottom,
            "remediation-partial-desktop-dark" | "remediation-partial" => Self::RemediationPartial,
            #[cfg(feature = "validation")]
            "scan-review" => Self::ScanReview,
            _ => Self::Live,
        }
    }

    pub(crate) fn default_page(self) -> Page {
        match self {
            Self::MonitorEmpty | Self::SettingsBottom => Page::Monitor,
            Self::ProcessesEmpty => Page::Processes,
            Self::HistoryEmpty => Page::History,
            Self::RemediationPartial => Page::Issues,
            Self::AiEmptyCompact
            | Self::IssueToChat
            | Self::AiConversationDesktop
            | Self::AiConversationTopCompact
            | Self::AiConversationBottomCompact => Page::Ai,
            Self::Live => Page::Diagnostics,
            #[cfg(feature = "validation")]
            Self::ScanReview => Page::Diagnostics,
        }
    }

    pub(crate) fn default_size(self) -> (f64, f64) {
        match self {
            Self::MonitorEmpty | Self::ProcessesEmpty | Self::HistoryEmpty => (1440.0, 1000.0),
            Self::AiEmptyCompact
            | Self::AiConversationTopCompact
            | Self::AiConversationBottomCompact => (900.0, 800.0),
            Self::IssueToChat
            | Self::AiConversationDesktop
            | Self::SettingsBottom
            | Self::RemediationPartial => (1440.0, 900.0),
            Self::Live => (1200.0, 800.0),
            #[cfg(feature = "validation")]
            Self::ScanReview => (1200.0, 800.0),
        }
    }

    pub(crate) fn has_scan(self) -> bool {
        matches!(
            self,
            Self::IssueToChat
                | Self::AiConversationDesktop
                | Self::AiConversationTopCompact
                | Self::AiConversationBottomCompact
        )
    }

    pub(crate) fn is_conversation(self) -> bool {
        matches!(
            self,
            Self::IssueToChat
                | Self::AiConversationDesktop
                | Self::AiConversationTopCompact
                | Self::AiConversationBottomCompact
                | Self::RemediationPartial
        )
    }
}

/// Closed, validation-build-only live fixtures. Unlike screenshot fixtures,
/// these exercise a deliberately tiny real native path. Production builds do
/// not read `LIVE_TEST_FIXTURE_ENV` (the knob is not even compiled), and the
/// action fixture permits only the one non-mutating catalog item named below.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LiveTestFixture {
    #[cfg(feature = "validation")]
    AccessReview,
    #[cfg(feature = "validation")]
    StorageReview(wfdiag_app::ports::access_review::StorageScenario),
    DeviceManager,
    ExportFallback,
    AdminRelaunch,
}

impl LiveTestFixture {
    /// Pure parser for the live-fixture knob (#186): the environment read
    /// that feeds it lives in `fixtures::knobs` behind the `validation`
    /// feature, and a shipping build calls this with `""` (always `None`).
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            #[cfg(feature = "validation")]
            "access-review" => Some(Self::AccessReview),
            #[cfg(feature = "validation")]
            "storage-clear" => Some(Self::StorageReview(
                wfdiag_app::ports::access_review::StorageScenario::Clear,
            )),
            #[cfg(feature = "validation")]
            "storage-low" => Some(Self::StorageReview(
                wfdiag_app::ports::access_review::StorageScenario::Low,
            )),
            #[cfg(feature = "validation")]
            "storage-timeout" => Some(Self::StorageReview(
                wfdiag_app::ports::access_review::StorageScenario::Timeout,
            )),
            #[cfg(feature = "validation")]
            "storage-risk" => Some(Self::StorageReview(
                wfdiag_app::ports::access_review::StorageScenario::Risk,
            )),
            #[cfg(feature = "validation")]
            "storage-denied" => Some(Self::StorageReview(
                wfdiag_app::ports::access_review::StorageScenario::Denied,
            )),
            #[cfg(feature = "validation")]
            "storage-replaced" => Some(Self::StorageReview(
                wfdiag_app::ports::access_review::StorageScenario::Replaced,
            )),
            #[cfg(feature = "validation")]
            "storage-unchanged" => Some(Self::StorageReview(
                wfdiag_app::ports::access_review::StorageScenario::Unchanged,
            )),
            #[cfg(feature = "validation")]
            "storage-otherlow" => Some(Self::StorageReview(
                wfdiag_app::ports::access_review::StorageScenario::OtherLow,
            )),
            "device-manager" => Some(Self::DeviceManager),
            "export-fallback" => Some(Self::ExportFallback),
            "admin-relaunch" => Some(Self::AdminRelaunch),
            _ => None,
        }
    }

    pub(crate) const fn injects_scan(self) -> bool {
        matches!(self, Self::ExportFallback | Self::AdminRelaunch)
    }

    pub(crate) fn permits_actions(self, actions: &[ActionRequest]) -> bool {
        #[cfg(feature = "validation")]
        if let Self::StorageReview(scenario) = self {
            // This branch has no catalog executor, only a recorder. Never
            // grant even a simulated action for an unrelated issue.
            use wfdiag_app::ports::access_review::StorageScenario;
            return !matches!(scenario, StorageScenario::Risk | StorageScenario::Denied)
                && matches!(actions,[only] if only.issue_id.as_deref()==Some("low_disk_space")&&only.remediation_id=="clear_temp_files");
        }
        self == Self::DeviceManager
            && !actions.is_empty()
            && actions
                .iter()
                .all(|action| action.remediation_id == "open_device_manager")
    }
}

#[cfg(feature = "validation")]
pub(crate) fn remediation_partial_visual_run() -> ActionRunSummary {
    use remediation::{
        FixCompletionStatus, FixResult, RemediationStepResult, RemediationStepStatus,
    };

    let steps = vec![
        RemediationStepResult {
            action: "Reset Winsock catalog".to_string(),
            status: RemediationStepStatus::Succeeded,
            detail: Some("The Winsock catalog was reset.".to_string()),
        },
        RemediationStepResult {
            action: "Reset TCP/IP stack".to_string(),
            status: RemediationStepStatus::Failed,
            detail: Some("Access was denied while applying one step.".to_string()),
        },
    ];
    ActionRunSummary {
        run_id: "visual-partial-run".to_string(),
        proposal_id: "visual-partial-proposal".to_string(),
        authorization_id: "visual-partial-authorization".to_string(),
        status: ActionRunStatus::Partial,
        actions: vec![ActionItemRun {
            remediation_id: "network_reset".to_string(),
            label: "Reset network stack".to_string(),
            cancellable: true,
            status: ActionItemStatus::Partial,
            result: Some(FixResult {
                success: false,
                message: "The remediation completed with partial results.".to_string(),
                actions_taken: steps.iter().map(|step| step.action.clone()).collect(),
                requires_restart: false,
                completion_status: FixCompletionStatus::Partial,
                steps,
            }),
            error: None,
        }],
        current_index: None,
        approved_at_ms: 1_780_000_000_000,
        completed_at_ms: Some(1_780_000_001_000),
        scan_fingerprint: "visual-partial-scan".to_string(),
        catalog_fingerprint: current_action_catalog_fingerprint(),
    }
}

#[cfg(feature = "validation")]
pub(crate) fn fixture_258_system_info() -> SystemInfo {
    SystemInfo {
        computer_name: "ANDROMEDA".to_string(),
        os_version: "Windows 11 Professional (25H2)".to_string(),
        is_admin: false,
    }
}

/// A known cursor target and a gap in the screenshot-only fixture.
/// No runtime or collector runs in this mode.
#[cfg(feature = "validation")]
pub(crate) fn fixture_trace() -> (SystemStats, wfdiag_app::domain::telemetry::History) {
    let mut history = wfdiag_app::domain::telemetry::History::default();
    let mut s = fixture_system_stats();
    let load = [
        18_u32, 21, 19, 12, 13, 15, 11, 8, 9, 21, 45, 77, 50, 72, 59, 67, 42, 18, 33, 41, 26, 17,
        16, 18, 16, 13, 14, 18, 20, 26, 48, 18, 80, 66, 72, 91, 61, 72, 65, 24, 12, 14, 9, 11, 16,
        10, 17, 20, 18, 14, 26, 12, 9, 18, 26, 12, 16, 18, 30, 16, 10,
    ];
    for (i, &value) in load.iter().enumerate() {
        if (16..=18).contains(&i) {
            continue;
        }
        s.timestamp = i as i64;
        s.capture_id = (i + 1) as u64;
        s.cpu_utilization = value as f32;
        s.per_cpu_available = true;
        s.per_cpu_utilization = (0..12)
            .map(|i| s.cpu_utilization + if i % 2 == 0 { 4. } else { -4. })
            .collect();
        s.disk_busy_percent = Some(load[(i + 11) % load.len()] as f32);
        s.disk_latency_ms = Some(value as f32 / 8.);
        s.disk_read_bps = Some(f64::from(value) * 16_384.);
        s.disk_write_bps = Some(f64::from(load[(i + 5) % load.len()]) * 2_048.);
        s.network_download_kb = f64::from(load[(i + 21) % load.len()]) * 12.;
        s.gpu_utilization = Some(load[(i + 23) % load.len()] as f32);
        history.push_stats(&s);
    }
    (s, history)
}

#[cfg(feature = "validation")]
pub(crate) fn fixture_system_stats() -> SystemStats {
    SystemStats {
        accelerators: Default::default(),
        cpu_utilization: 10.3,
        per_cpu_utilization: vec![10.3; 12],
        cpu_frequency: 2_980,
        memory_total_gb: 63.5,
        memory_used_gb: 51.4,
        memory_available_gb: 12.1,
        memory_utilization: 81.0,
        swap_total_gb: 8.0,
        swap_used_gb: 1.0,
        swap_utilization: 12.5,
        storage_used_percent: 64.3,
        disk_utilization: 64.3,
        disk_busy_percent: None,
        disk_latency_ms: None,
        disk_read_bps: None,
        disk_write_bps: None,
        disk_read_bytes: 0,
        disk_write_bytes: 0,
        disks: Vec::new(),
        network_upload_kb: 150.0,
        network_download_kb: 679.44,
        gpu_available: true,
        gpu_name: Some("Adreno 741".to_string()),
        gpu_utilization: Some(23.9),
        gpu_memory_used_mb: 2.17 * 1024.0,
        gpu_memory_total_mb: 8.12 * 1024.0,
        npu_available: true,
        npu_name: Some(
            "Snapdragon(R) X Elite - X1E80100 - Qualcomm(R) Hexagon(TM) NPU".to_string(),
        ),
        npu_utilization: Some(0.0),
        npu_memory_used_mb: 0.0,
        npu_memory_total_mb: 0.0,
        top_processes: Vec::new(),
        capture_id: 0,
        cpu_unavailable: false,
        per_cpu_available: false,
        network_unavailable: false,
        timestamp: 0,
    }
}

#[cfg(feature = "validation")]
#[derive(Clone, Copy)]
pub(crate) struct ProcessFixture258 {
    pub(crate) name: &'static str,
    pub(crate) pid: u32,
    pub(crate) cpu: f32,
    pub(crate) memory: u64,
    pub(crate) memory_percent: f32,
    pub(crate) status: &'static str,
    pub(crate) threads: u32,
}

#[cfg(feature = "validation")]
pub(crate) const PROCESS_ROWS_258: [ProcessFixture258; 19] = [
    ProcessFixture258 {
        name: "firefox.exe",
        pid: 36840,
        cpu: 2.3,
        memory: 134_112_870,
        memory_percent: 0.2,
        status: "Running",
        threads: 40,
    },
    ProcessFixture258 {
        name: "vmmemWSL",
        pid: 13884,
        cpu: 2.3,
        memory: 15_902_116_413,
        memory_percent: 23.3,
        status: "Running",
        threads: 104,
    },
    ProcessFixture258 {
        name: "WorkloadsSessionHost.exe",
        pid: 21428,
        cpu: 2.2,
        memory: 50_646_221,
        memory_percent: 0.1,
        status: "Running",
        threads: 8,
    },
    ProcessFixture258 {
        name: "System",
        pid: 4,
        cpu: 1.2,
        memory: 11_114_906,
        memory_percent: 0.0,
        status: "Running",
        threads: 597,
    },
    ProcessFixture258 {
        name: "Taskmgr.exe",
        pid: 18736,
        cpu: 0.9,
        memory: 218_208_666,
        memory_percent: 0.3,
        status: "Running",
        threads: 24,
    },
    ProcessFixture258 {
        name: "dwm.exe",
        pid: 2692,
        cpu: 0.9,
        memory: 203_843_174,
        memory_percent: 0.3,
        status: "Running",
        threads: 18,
    },
    ProcessFixture258 {
        name: "msedgewebview2.exe",
        pid: 30728,
        cpu: 0.6,
        memory: 137_992_602,
        memory_percent: 0.2,
        status: "Running",
        threads: 18,
    },
    ProcessFixture258 {
        name: "firefox.exe",
        pid: 10892,
        cpu: 0.6,
        memory: 27_367_834,
        memory_percent: 0.0,
        status: "Running",
        threads: 11,
    },
    ProcessFixture258 {
        name: "Paltalk.exe",
        pid: 24468,
        cpu: 0.6,
        memory: 362_702_438,
        memory_percent: 0.5,
        status: "Running",
        threads: 89,
    },
    ProcessFixture258 {
        name: "firefox.exe",
        pid: 33984,
        cpu: 0.5,
        memory: 325_897_421,
        memory_percent: 0.5,
        status: "Running",
        threads: 53,
    },
    ProcessFixture258 {
        name: "WindowsTerminal.exe",
        pid: 25396,
        cpu: 0.4,
        memory: 183_920_230,
        memory_percent: 0.3,
        status: "Running",
        threads: 21,
    },
    ProcessFixture258 {
        name: "WorkloadsSessionHost.exe",
        pid: 22104,
        cpu: 0.4,
        memory: 158_125_261,
        memory_percent: 0.2,
        status: "Running",
        threads: 25,
    },
    ProcessFixture258 {
        name: "audiodg.exe",
        pid: 2832,
        cpu: 0.4,
        memory: 33_869_005,
        memory_percent: 0.0,
        status: "Running",
        threads: 35,
    },
    ProcessFixture258 {
        name: "msedgewebview2.exe",
        pid: 39200,
        cpu: 0.3,
        memory: 341_940_634,
        memory_percent: 0.5,
        status: "Running",
        threads: 17,
    },
    ProcessFixture258 {
        name: "svchost.exe",
        pid: 9852,
        cpu: 0.3,
        memory: 109_681_050,
        memory_percent: 0.2,
        status: "Running",
        threads: 9,
    },
    ProcessFixture258 {
        name: "MsMpEng.exe",
        pid: 5772,
        cpu: 0.3,
        memory: 538_548_634,
        memory_percent: 0.8,
        status: "Running",
        threads: 62,
    },
    ProcessFixture258 {
        name: "Discord.exe",
        pid: 21100,
        cpu: 0.2,
        memory: 772_171_366,
        memory_percent: 1.1,
        status: "Running",
        threads: 592,
    },
    ProcessFixture258 {
        name: "SystemSettings.exe",
        pid: 19340,
        cpu: 0.2,
        memory: 101_502_157,
        memory_percent: 0.2,
        status: "Running",
        threads: 21,
    },
    ProcessFixture258 {
        name: "PhoneExperienceHost.exe",
        pid: 17364,
        cpu: 0.2,
        memory: 149_631_795,
        memory_percent: 0.2,
        status: "Running",
        threads: 32,
    },
];

#[cfg(feature = "validation")]
impl ProcessFixture258 {
    pub(crate) fn virtual_memory(self) -> u64 {
        match self.pid {
            13884 => 19_778_324_398,
            21100 => 2_480_343_613,
            5772 => 1_363_652_116,
            33984 | 36840 => 1_224_065_679,
            _ => 717_225_984,
        }
    }

    pub(crate) fn handles(self) -> u32 {
        self.threads.saturating_mul(14).saturating_add(173)
    }

    pub(crate) fn cpu_time_secs(self) -> u64 {
        (self.pid as u64 % 1_200).saturating_add(self.threads as u64 * 3)
    }

    pub(crate) fn read(self) -> u64 {
        match self.pid {
            4 => 7_312_181_821,
            13884 => 2_222_645_576,
            5772 => 1_524_713_390,
            _ => 155_503_821,
        }
    }

    pub(crate) fn written(self) -> u64 {
        match self.pid {
            4 => 1_846_835_937,
            13884 => 644_454_810,
            21100 => 298_005_299,
            _ => 44_145_050,
        }
    }
}

/// Frozen Store observations feed the shipping virtual table. No live
/// worker, authority or made-up creation timestamps in visual fixtures.
/// Approximate byte counts above are derived from the rounded reference.
#[cfg(feature = "validation")]
pub(crate) fn process_inventory() -> wfdiag_app::domain::processes::Workspace {
    use wfdiag_app::domain::processes::{Workspace, core::*};
    let mut capture = Capture::default();
    for entry in PROCESS_ROWS_258 {
        capture.samples.push(Sample {
            key: Key {
                pid: entry.pid,
                created: 0,
            },
            name: Name::new(entry.name),
            working_set: entry.memory,
            virtual_bytes: entry.virtual_memory(),
            threads: entry.threads,
            handles: entry.handles(),
            cpu_ticks: entry.cpu_time_secs() * 10_000_000,
            read: entry.read(),
            written: entry.written(),
            state: if entry.status == "Running" {
                State::Running
            } else {
                State::Unknown
            },
            ..Sample::default()
        });
    }
    let mut data = Inventory::default();
    data.rebuild(&mut capture, &Inventory::default(), false)
        .expect("fixed validation process reference");
    for (row, entry) in data.rows.iter_mut().zip(PROCESS_ROWS_258) {
        row.cpu = Some(entry.cpu);
        row.memory = Some(entry.memory_percent);
    }
    let mut list = Projection::default();
    Projector::default().project(&data, &Query::default(), &mut list);
    let mut workspace = Workspace::default();
    workspace.frame.data = data.into();
    workspace.frame.list = list.into();
    workspace
}

// The fixture data these tests pin exists only in validation builds.
#[cfg(all(test, feature = "validation"))]
mod tests {
    use super::*;
    use crate::app::policy::{
        action_run_status_text, machine_card_accessibility_name, privilege_label,
    };

    #[test]
    fn process_fixture_uses_the_virtual_table_without_inventing_lifetimes() {
        let view = process_inventory();
        assert_eq!(view.frame.list.entries.len(), PROCESS_ROWS_258.len());
        assert_eq!(view.frame.list.keys(&view.frame.data).count(), 0);
        assert!(view.frame.inspection.is_none());
        assert!(!view.needs_exit_review());
    }
    #[test]
    fn remediation_partial_fixture_is_terminal_and_keeps_failed_step_detail() {
        let run = remediation_partial_visual_run();
        assert_eq!(run.status, ActionRunStatus::Partial);
        assert!(run.status.terminal());
        assert_eq!(run.actions.len(), 1);
        assert_eq!(run.actions[0].status, ActionItemStatus::Partial);
        let result = run.actions[0].result.as_ref().unwrap();
        assert_eq!(
            result.completion_status,
            remediation::FixCompletionStatus::Partial
        );
        assert!(result.steps.iter().any(|step| {
            step.status == remediation::RemediationStepStatus::Failed
                && step.detail.as_deref() == Some("Access was denied while applying one step.")
        }));
        assert!(
            action_run_status_text(&run)
                .starts_with("Remediation finished with partial results · 1 action reviewed")
        );
    }

    #[test]
    fn deterministic_machine_identity_remains_the_exact_store_2_5_8_fixture() {
        let system_info = fixture_258_system_info();
        assert_eq!(system_info.computer_name, "ANDROMEDA");
        assert_eq!(system_info.os_version, "Windows 11 Professional (25H2)");
        assert!(!system_info.is_admin);
        assert_eq!(privilege_label(system_info.is_admin), "Standard user");
        assert_eq!(
            machine_card_accessibility_name(&system_info, None, None),
            "Computer ANDROMEDA, Windows 11 Professional (25H2), Standard user"
        );
    }
}
