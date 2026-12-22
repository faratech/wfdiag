//! Native diagnostic collection and UI-framework-neutral scan orchestration.
//!
//! The coordinator is portable and executor-driven. The Windows executor
//! reuses `WFDiag`'s existing native collectors without taking a dependency on
//! Tauri, Wry, `WebView2`, or Windows Reactor.

#![deny(unsafe_code)]

mod runtime;

pub use runtime::*;

/// Portable disk-space breakdown (walker, budget, consumer table).
pub mod disk_usage;

#[cfg(any(windows, test))]
mod disk_topology;

#[cfg(any(windows, test))]
mod battery_report;

/// Portable blue-screen decoding (dump header parser, stop-code table).
pub mod bugcheck;
pub mod deadlines;

#[cfg(any(windows, test))]
mod dump_files;

#[cfg(any(windows, test))]
mod event_record;

// Only the Windows collectors use these outside the tests.
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod readings;

#[cfg(any(windows, test))]
mod sleep_history;

#[cfg(any(windows, test))]
mod update_events;

/// Portable network-path verdict (probe constants, decision table).
pub mod network_path;

// FFI-heavy collectors keep `unsafe` scoped to themselves; the workspace (and
// this crate) denies `unsafe_code` everywhere else.
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod native_diagnostics;

/// Portable task descriptions. Collection is Windows-only.
pub mod catalog;

#[cfg(windows)]
pub use wfdiag_native_monitor as native_monitor;

#[cfg(windows)]
mod windows_executor {
    use super::{DiagnosticExecutor, DiagnosticFuture, DiagnosticOutput, DiagnosticTask, catalog};

    /// Runs the same native diagnostic collectors used by the shipping Tauri
    /// backend, but without linking any desktop UI framework.
    #[derive(Debug, Default)]
    pub struct NativeDiagnosticExecutor;

    impl DiagnosticExecutor for NativeDiagnosticExecutor {
        fn available_tasks(&self) -> Vec<DiagnosticTask> {
            catalog::get_all_tasks()
        }

        fn recording_adapters(&self) -> DiagnosticFuture<'_> {
            Box::pin(catalog::run_scoped_task(
                "network_adapter",
                std::sync::Arc::new(|| true),
                None,
                crate::network_path::AdapterFields::Recording,
            ))
        }

        fn recording_probe(
            &self,
            permitted: crate::network_path::ProbePermit,
        ) -> DiagnosticFuture<'_> {
            self.execute_scoped("network_path".into(), permitted, None)
        }

        fn execute_scoped(
            &self,
            task_id: String,
            permitted: crate::network_path::ProbePermit,
            progress: Option<tokio::sync::watch::Sender<u16>>,
        ) -> DiagnosticFuture<'_> {
            Box::pin(async move {
                catalog::run_scoped_task(
                    &task_id,
                    permitted,
                    progress,
                    crate::network_path::AdapterFields::Inventory,
                )
                .await
            })
        }

        fn execute(&self, task_id: String) -> DiagnosticFuture<'_> {
            Box::pin(async move {
                let result = catalog::run_diagnostic_task(&task_id).await;
                DiagnosticOutput {
                    success: result.success,
                    output: result.output,
                    error: result.error,
                    duration_ms: result.duration_ms,
                }
            })
        }
    }
}

#[cfg(windows)]
pub use windows_executor::NativeDiagnosticExecutor;
