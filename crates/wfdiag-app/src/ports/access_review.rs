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
