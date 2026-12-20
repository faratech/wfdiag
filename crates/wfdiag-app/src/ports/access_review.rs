//! Scripted desktop checks for accessibility validation. No real provider,
//! process collection, elevation, repair or network probe can run here.
use super::{AppPorts, mock::MockPorts};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use wfdiag_native_ai_provider::ProviderProbeSnapshot;
use wfdiag_native_diagnostics::{
    DiagnosticExecutor, DiagnosticFuture, DiagnosticOutput, DiagnosticTask,
    network_path::ProbePermit,
};
use wfdiag_native_issues::windows_image::DEEP;

#[derive(Default)]
struct ReviewChecks(AtomicUsize);

impl DiagnosticExecutor for ReviewChecks {
    fn available_tasks(&self) -> Vec<DiagnosticTask> {
        [
            ("os_info", "Windows version"),
            (DEEP, "DISM Deep Health Scan"),
            ("network_path", "Connection test"),
        ]
        .into_iter()
        .map(|(id, name)| DiagnosticTask {
            id: id.into(),
            name: name.into(),
            description: "Simulated measurement".into(),
            category: "Validation".into(),
            admin_required: id == DEEP,
        })
        .collect()
    }

    fn execute(&self, id: String) -> DiagnosticFuture<'_> {
        self.execute_scoped(id, Arc::new(|| true), None)
    }

    fn execute_scoped(
        &self,
        id: String,
        permitted: ProbePermit,
        progress: Option<tokio::sync::watch::Sender<u16>>,
    ) -> DiagnosticFuture<'_> {
        Box::pin(async move {
            let mut result = DiagnosticOutput {
                output: String::new(),
                error: None,
                success: false,
                duration_ms: 1,
            };
            if id == DEEP {
                // First a timeout, then a cancellable run, then recovery.
                match self.0.fetch_add(1, Ordering::Relaxed) {
                    0 => {
                        result.error = Some(
                            "Image scan timed out after 300 seconds without reported progress."
                                .into(),
                        );
                        result.duration_ms = 300_000;
                        return result;
                    }
                    1 => {
                        if let Some(tx) = progress {
                            let _ = tx.send(425);
                        }
                        for _ in 0..900 {
                            if !permitted() {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        result.error = Some("Image scan cancelled.".into());
                        return result;
                    }
                    _ => result.output = r#"{"check":"ScanHealth","status":"Healthy"}"#.into(),
                }
            } else if id == "os_info" {
                result.output = r#"{"BuildNumber":"26100"}"#.into();
            } else {
                result.error = Some("No live tests in the review fixture.".into());
                return result;
            }
            result.success = true;
            result
        })
    }
}

/// Construct the review from in-memory ports. Only the caller's new,
/// isolated directory is used by the real encrypted History worker.
#[must_use]
pub fn ports() -> AppPorts {
    let mock = MockPorts::new();
    mock.settings_storage.seed(br#"{"autoSave":true,"retainHistory":true,"autoFixSafeIssues":false,"assistantMayRunSafeFixes":false,"scanOnStartup":false,"showNotifications":false,"closeToTray":false,"aiEnabled":true,"aiOnboardingSeen":true,"preferredAIProvider":"ollama","ollamaModel":"review-model","networkTestsEnabled":false,"networkGroundingEnabled":false,"cloudFallbackPolicy":"never"}"#.to_vec());
    mock.provider_backend.set_probes(ProviderProbeSnapshot {
        ollama_endpoint: Some("http://127.0.0.1:11434".into()),
        ..ProviderProbeSnapshot::default()
    });
    let mut ports = mock.into_ports();
    ports.diagnostics = Arc::new(ReviewChecks::default());
    ports
}

/// Controlled outcomes for the isolated Storage validation journey.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageScenario {
    /// Capacity rises above the threshold.
    Clear,
    /// Space improves but remains below the threshold.
    Low,
    /// The command completes but the check times out.
    Timeout,
    /// A physical device reports an independent warning.
    Risk,
    /// Physical status is unavailable without administrator access.
    Denied,
    /// The same letter now refers to a replacement disk.
    Replaced,
    /// The measured free space did not change.
    Unchanged,
    /// A second volume remains below the rule threshold.
    OtherLow,
}

struct StorageChecks {
    scenario: StorageScenario,
    recorder: super::mock_ai::MockActions,
}

impl DiagnosticExecutor for StorageChecks {
    fn available_tasks(&self) -> Vec<DiagnosticTask> {
        [
            ("logical_disk", "Logical Disks"),
            ("disk_usage", "Disk Space Breakdown"),
            ("chkdsk", "Disk Check"),
        ]
        .into_iter()
        .map(|(id, name)| DiagnosticTask {
            id: id.into(),
            name: name.into(),
            description: "Isolated storage fixture".into(),
            category: "Storage".into(),
            admin_required: id == "chkdsk",
        })
        .collect()
    }

    fn execute(&self, id: String) -> DiagnosticFuture<'_> {
        Box::pin(async move {
            use serde_json::json;
            const GIB: u64 = 1 << 30;
            let after = !self.recorder.executed().is_empty();
            let free = if !after || self.scenario == StorageScenario::Unchanged {
                24
            } else if self.scenario == StorageScenario::Low {
                36
            } else {
                64
            };
            let serial = if after && self.scenario == StorageScenario::Replaced {
                "DEADBEEF"
            } else {
                "0011ABCD"
            };
            let d_free = if self.scenario == StorageScenario::OtherLow {
                72
            } else {
                682
            };
            let failed = after && id == "logical_disk" && self.scenario == StorageScenario::Timeout;
            let rows = match id.as_str() {
                "logical_disk" => json!([
                    {"Name":"C:","VolumeName":"Validation","VolumeSerialNumber":serial,"SystemName":"TEST-PC","FileSystem":"NTFS","FreeSpace":free*GIB,"Size":512*GIB},
                    {"Name":"D:","VolumeName":"Archive","VolumeSerialNumber":"2233EFAB","SystemName":"TEST-PC","FileSystem":"NTFS","FreeSpace":d_free*GIB,"Size":1024*GIB}]),
                "disk_usage" => {
                    json!({"drive":"C:","measured_at":"2025-06-15T15:06:40Z","total_bytes":512*GIB,"free_bytes":free*GIB,"budget_exhausted":false,"consumers":[{"id":"user_temp","bytes":(68-free)*GIB,"label":"Temporary files","remediation":"clear_temp_files","reclaimable":true,"access_denied":false,"truncated":false,"missing":false}]})
                }
                "chkdsk" => {
                    json!({"disks":[{"Model":"Isolated NVMe","DeviceId":"0","HealthStatus":0,"OperationalStatus":[if self.scenario==StorageScenario::Risk{5}else{2}]}]})
                }
                _ => serde_json::Value::Null,
            };
            DiagnosticOutput {
                output: if failed {
                    String::new()
                } else {
                    rows.to_string()
                },
                success: !failed && !rows.is_null(),
                error: failed.then(|| "Timed out reading volume capacity".into()),
                duration_ms: 1,
            }
        })
    }
}

/// Build a fully isolated service with real policy and a recording-only executor.
#[must_use]
pub fn storage_ports(
    scenario: StorageScenario,
    theme: &str,
    display: wfdiag_native_settings::DisplayOptions,
) -> AppPorts {
    let mock = MockPorts::new();
    if scenario == StorageScenario::Denied {
        mock.system.set_info(Ok(wfdiag_native_system::SystemInfo {
            is_admin: false,
            computer_name: "TEST-PC".into(),
            os_version: "Windows 11".into(),
        }));
    }
    // Only display choices cross the marker boundary. All permissions and
    // workers are fixed by the isolated fixture.
    mock.settings_storage.seed(
        serde_json::json!({
            "theme":theme, "display":display, "autoSave":true, "retainHistory":true,
            "autoFixSafeIssues":false, "assistantMayRunSafeFixes":false,
            "scanOnStartup":false, "showNotifications":false, "closeToTray":false,
            "aiEnabled":false, "networkTestsEnabled":false, "networkGroundingEnabled":false
        })
        .to_string()
        .into_bytes(),
    );
    let mut ports = mock.to_ports();
    ports.diagnostics = Arc::new(StorageChecks {
        scenario,
        recorder: mock.ai.actions,
    });
    ports
}
