//! Every environmental boundary the application service depends on.
//!
//! [`AppPorts`] is the complete list. A real Windows shell builds it from
//! [`native::windows_ports`]; a headless test builds it from [`mock`]. The
//! service itself never names a platform API, which is what lets its
//! integration tests run on Linux with no GUI.

#[cfg(feature = "validation")]
pub mod access_review;
pub mod ai;
pub mod audit;
pub mod chat_tools;

pub mod mock;
pub mod mock_ai;
pub mod monitor;
#[cfg(windows)]
pub mod native;

use std::fmt;
use std::sync::Arc;
use wfdiag_native_ai_provider::ProviderManagementBackend;
use wfdiag_native_diagnostics::DiagnosticExecutor;
use wfdiag_native_issues::Timestamp;
use wfdiag_native_settings::{CredentialStorage, SettingsStorage, SettingsValidator};
use wfdiag_native_system::SystemProvider;
use wfdiag_native_update::{CurrentVersionProvider, ReleaseHttp, SignatureProvider};

pub use audit::{AuditEntry, AuditKind, AuditSink, FileAuditSink, MemoryAuditSink, NoopAuditSink};
pub use monitor::{MonitorPort, MonitorProfileKind, NoopMonitor};

/// Clock and environment inputs that must be injectable for determinism.
///
/// Issue detection is a pure function of scan evidence plus these two values,
/// so they are read here rather than inside a detector.
pub trait EnvironmentPort: Send + Sync {
    /// UTC boot time, read once on a blocking worker. Missing data never
    /// authorizes a restart verdict.
    fn boot_time(&self) -> Option<Timestamp> {
        None
    }
    /// The start time Windows recorded for this boot. Unlike `boot_time` it
    /// does not move when the clock is changed. Missing data only removes a
    /// safeguard. It never authorizes a restart verdict.
    fn boot_started(&self) -> Option<Timestamp> {
        None
    }
    /// The current UTC time used for issue detection and history records.
    fn now(&self) -> Timestamp;
    /// Milliseconds since the Unix epoch, for the update throttle.
    fn now_millis(&self) -> u64;
    /// How many entries the temporary directory holds, when countable.
    fn temp_file_count(&self) -> Option<usize>;
}

/// The real clock and temporary directory.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemEnvironment;

impl EnvironmentPort for SystemEnvironment {
    #[cfg(windows)]
    fn boot_time(&self) -> Option<Timestamp> {
        let rows = wfdiag_native_diagnostics::native_diagnostics::NativeDiagnostics::new()
            .ok()?
            .run_wmi_custom_query("SELECT LastBootUpTime FROM Win32_OperatingSystem", None)
            .ok()?;
        let raw = rows[0]["LastBootUpTime"].as_str()?;
        // Require a concrete CIM UTC offset, including across daylight
        // saving changes. An unspecified offset is not a boot observation.
        if raw.len() != 25
            || !matches!(raw.as_bytes()[21], b'+' | b'-')
            || !raw.as_bytes()[22..].iter().all(u8::is_ascii_digit)
        {
            return None;
        }
        wfdiag_native_issues::timestamp::parse_wmi_datetime(raw)
    }

    #[cfg(windows)]
    fn boot_started(&self) -> Option<Timestamp> {
        wfdiag_native_diagnostics::native_diagnostics::NativeDiagnostics::boot_started()
    }

    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn now_millis(&self) -> u64 {
        wfdiag_native_update::policy::unix_time_millis()
    }

    fn temp_file_count(&self) -> Option<usize> {
        // Deliberately uncached (2026-09-03 audit #283): this count is
        // evidence for issue detection, and a cached value read before a
        // remediation ran made the post-fix verification re-detect the very
        // issue the fix had cleared. The detection path pays the walk; the
        // perf concern behind #272 only matters for non-evidence callers.
        std::fs::read_dir(std::env::temp_dir())
            .ok()
            .map(Iterator::count)
    }
}

/// Persistence for the once-per-day startup update throttle.
pub trait UpdateThrottlePort: Send + Sync {
    /// Whether a passive check may run at `now_millis`.
    fn should_check(&self, now_millis: u64) -> bool;

    /// Record that a check completed.
    ///
    /// # Errors
    ///
    /// Returns the persistence diagnostic. Failure is fail-open: the next
    /// launch simply checks again.
    fn record(&self, now_millis: u64) -> Result<(), String>;
}

/// A throttle that always allows and never persists. This is the default for
/// hosts that do not ship the GitHub update channel.
#[derive(Debug, Default, Clone, Copy)]
pub struct AlwaysCheckThrottle;

impl UpdateThrottlePort for AlwaysCheckThrottle {
    fn should_check(&self, _now_millis: u64) -> bool {
        true
    }

    fn record(&self, _now_millis: u64) -> Result<(), String> {
        Ok(())
    }
}

/// Relaunching the application with administrator rights.
pub trait ElevationPort: Send + Sync {
    /// Ask the host to relaunch elevated.
    ///
    /// `Ok(true)` means the elevated process started and this one should
    /// exit; `Ok(false)` means the user declined.
    ///
    /// # Errors
    ///
    /// Returns a message when the relaunch could not be attempted.
    fn restart_as_admin(&self) -> Result<bool, String>;
}

/// An elevation port for hosts that cannot elevate.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedElevation;

impl ElevationPort for UnsupportedElevation {
    fn restart_as_admin(&self) -> Result<bool, String> {
        Err("Elevation is not supported on this host".to_string())
    }
}

/// Every boundary the application service depends on, in one bundle.
#[derive(Clone)]
pub struct AppPorts {
    /// Executes diagnostic tasks.
    pub diagnostics: Arc<dyn DiagnosticExecutor>,
    /// Reads host identity and CPU architecture.
    pub system: Arc<dyn SystemProvider>,
    /// Reads and writes the settings document.
    pub settings_storage: Arc<dyn SettingsStorage>,
    /// Reads and writes provider API keys.
    pub credentials: Arc<dyn CredentialStorage>,
    /// Admission policy applied before a settings document is saved.
    pub settings_validator: Arc<dyn SettingsValidator>,
    /// Fetches the latest public release.
    pub release_http: Arc<dyn ReleaseHttp>,
    /// Classifies the running package's signature.
    pub signature: Arc<dyn SignatureProvider>,
    /// Reports the running application version.
    pub current_version: Arc<dyn CurrentVersionProvider>,
    /// Probes and mutates AI provider selection.
    pub provider_backend: Arc<dyn ProviderManagementBackend>,
    /// Windows component acquisition requires a confirmed on-device review.
    pub ondevice_setup: Arc<dyn wfdiag_native_phi::OnDeviceSetupBackend>,
    /// Explicitly requested local model setup. No installer runs at startup.
    pub ollama_setup: Arc<dyn wfdiag_native_ai_chat::ollama_setup::Backend>,
    /// Starts live system monitoring.
    pub monitor: Arc<dyn MonitorPort>,
    /// Visible process workspace and private, local detail requests.
    pub processes: Arc<dyn wfdiag_process_core::Source>,
    /// A native target can act only with the broker's one-use permit.
    pub process_control: Arc<dyn wfdiag_native_remediation::broker::process::Backend>,
    /// Relaunches elevated.
    pub elevation: Arc<dyn ElevationPort>,
    /// Clock and temporary-directory inputs.
    pub environment: Arc<dyn EnvironmentPort>,
    /// Persists the update-check throttle.
    pub update_throttle: Arc<dyn UpdateThrottlePort>,
    /// Every AI, remediation, and provider-setup seam.
    pub ai: ai::AiPorts,
    /// Records every state-changing action and automation decision.
    pub audit: Arc<dyn AuditSink>,
}

impl fmt::Debug for AppPorts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("AppPorts").finish_non_exhaustive()
    }
}

impl AppPorts {
    /// A complete in-memory port bundle for headless tests.
    ///
    /// Use [`mock::MockPorts`] instead when the test needs to script an
    /// executor, inspect what was saved, or advance the clock.
    #[must_use]
    pub fn mock() -> Self {
        mock::MockPorts::new().into_ports()
    }
}

/// The real Windows observations behind a restart check. Nothing here depends
/// on how long the machine has been running.
#[cfg(all(test, windows))]
mod boot_observation_tests {
    use super::{EnvironmentPort, SystemEnvironment};
    use wfdiag_native_issues::Timestamp;
    use wfdiag_native_issues::guidance::{Attempt, Boot, Outcome};

    #[test]
    fn the_running_boot_is_never_a_restart_even_after_a_clock_step() {
        let environment = SystemEnvironment;
        let now = environment.now();
        let reported = environment
            .boot_time()
            .expect("Windows reports a boot time");
        assert!(reported.secs > 0 && reported <= now, "{reported:?}");
        // The System log normally still holds this boot's start record. Once
        // it has rolled over there is no marker and the earlier rule stands.
        // The record keeps the clock reading of that moment, so it can even
        // be later than now on a PC whose clock was corrected since.
        let started = environment.boot_started();
        assert!(
            started.is_none_or(|started| started.secs > 0),
            "{started:?}"
        );
        let attempt = Attempt {
            at: now,
            boot: Some(reported),
            boot_started: started,
            action_id: "restart_system".into(),
            issue_id: Some("pending_reboot".into()),
            outcome: Outcome::RestartNeeded,
        };
        assert!(!attempt.restarted(Boot {
            reported: Some(reported),
            started,
        }));
        // A clock set ahead moves the reported boot time past the repair.
        // The start record is what it was, so this is still the same boot.
        let stepped = Timestamp::from_secs(now.secs + 3600);
        assert_eq!(
            attempt.restarted(Boot {
                reported: Some(stepped),
                started,
            }),
            started.is_none(),
            "only a machine without the record falls back to the reported time"
        );
        // A restart writes a new record.
        assert!(attempt.restarted(Boot {
            reported: Some(stepped),
            started: Some(stepped),
        }));
    }
}
