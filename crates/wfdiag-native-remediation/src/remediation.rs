//! Remediation engine: the vetted, tiered catalog of everything wfdiag can
//! run to fix a detected issue.
//!
//! Tiers:
//! - **`OpenTool`** — launches a Windows GUI (Task Manager, Disk Cleanup, …).
//! - **`AutoSafe`** — non-destructive commands/cleanups, one click.
//! - **Repair**  — admin and/or system-altering (DISM, SFC, network reset,
//!   restart). Production execution is reachable only after the action broker
//!   atomically consumes an unexpired, exact catalog proposal approved by the
//!   user. The webview cannot submit an execution boolean or an argv.
//!
//! SAFETY: every command is a compile-time constant — no user or model input
//! ever reaches an argv. The AI fix-plan path only ever yields catalog IDs,
//! which are validated against this table before the UI offers a Run button.

use serde::{Deserialize, Serialize};
use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use wfdiag_native_core::security::{trusted_system_program, windows_temp_dir};
use wfdiag_remediation_catalog as remediation_catalog;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixResult {
    /// Compatibility summary: true only when every required step succeeded
    /// or was already satisfied.
    pub success: bool,
    pub message: String,
    pub actions_taken: Vec<String>,
    pub requires_restart: bool,
    #[serde(default)]
    pub completion_status: FixCompletionStatus,
    #[serde(default)]
    pub steps: Vec<RemediationStepResult>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixCompletionStatus {
    #[default]
    Succeeded,
    Partial,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemediationStepStatus {
    Succeeded,
    AlreadySatisfied,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemediationStepResult {
    pub action: String,
    pub status: RemediationStepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Wire forms shared with native issue detection. Execution remains in this
/// module and is never exposed by the portable metadata crate.
pub use wfdiag_remediation_catalog::{RemediationMetadata, RemediationSummary, RemediationTier};

pub struct CmdStep {
    pub program: &'static str,
    pub args: &'static [&'static str],
    /// Continue the sequence even if this step fails. The failure is still
    /// returned to the caller and makes the overall result partial/failed.
    pub ignore_failure: bool,
    pub action_label: &'static str,
}

pub enum RunKind {
    /// Fire-and-forget GUI launch
    Spawn {
        program: &'static str,
        args: &'static [&'static str],
    },
    /// Sequential commands, awaited with a timeout
    Steps {
        steps: &'static [CmdStep],
        timeout_secs: u64,
        success_msg: &'static str,
    },
    /// Filesystem-based cleanups that don't shell out
    Custom {
        f: fn(&CancellationToken) -> anyhow::Result<FixResult>,
    },
}

pub struct RemediationSpec {
    /// Shared immutable UI/issue metadata. Execution-only data stays below.
    pub metadata: &'static RemediationMetadata,
    pub run: RunKind,
}

impl Deref for RemediationSpec {
    type Target = RemediationMetadata;

    fn deref(&self) -> &Self::Target {
        self.metadata
    }
}

impl RemediationSpec {
    #[must_use]
    pub fn batch_eligible(&self) -> bool {
        self.metadata.batch_eligible()
    }

    #[must_use]
    pub fn cancellable(&self) -> bool {
        match &self.run {
            // Do not terminate integrity-repair tools midway through a write,
            // and never leave an adapter between `release` and `renew`. A
            // drive optimization or a Defender scan is safe to interrupt.
            RunKind::Steps { .. } => {
                (!self.long_running || matches!(self.id, "optimize_drives" | "defender_quick_scan"))
                    && !matches!(self.id, "restart_system" | "renew_ip_lease")
            }
            RunKind::Custom { .. } => matches!(
                self.id,
                "clear_icon_cache" | "clear_temp_files" | "clear_windows_temp"
            ),
            RunKind::Spawn { .. } => false,
        }
    }

    /// Human-facing, immutable preview derived only from catalog constants.
    #[must_use]
    pub fn preview_steps(&self) -> Vec<String> {
        match &self.run {
            RunKind::Spawn { program, args } => vec![format!(
                "Open {}{}",
                program,
                if args.is_empty() {
                    String::new()
                } else {
                    format!(" {}", args.join(" "))
                }
            )],
            RunKind::Steps { steps, .. } => steps
                .iter()
                .map(|step| {
                    format!("{} {}", step.program, step.args.join(" "))
                        .trim()
                        .to_string()
                })
                .collect(),
            RunKind::Custom { .. } => vec![self.description.to_string()],
        }
    }

    #[must_use]
    pub fn summary(&self) -> RemediationSummary {
        let summary = self.metadata.summary();
        debug_assert_eq!(summary.batch_eligible, self.batch_eligible());
        debug_assert_eq!(summary.cancellable, self.cancellable());
        summary
    }
}

// ============================================================================
// Command execution (injectable for tests)
// ============================================================================

pub struct CmdOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

type RunFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<CmdOutput>> + Send + 'a>>;

type ServiceFuture<'a> =
    Pin<Box<dyn Future<Output = anyhow::Result<Vec<&'static str>>> + Send + 'a>>;

/// Runs commands. A trait so the confirm-gate and step-sequence tests can
/// assert exactly which commands would run without touching the system.
pub trait CommandRunner: Send + Sync {
    /// Fail closed if an executor cannot check the current service state.
    fn eligible_core_services(&self) -> ServiceFuture<'_> {
        Box::pin(async { anyhow::bail!("Core service state is unavailable.") })
    }
    fn spawn(&self, program: &str, args: &[&str]) -> anyhow::Result<()>;
    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        timeout: Duration,
        cancel: &'a CancellationToken,
    ) -> RunFuture<'a>;
}

/// Real runner: tokio process with hidden console windows and timeouts.
pub struct RealRunner;

impl CommandRunner for RealRunner {
    #[cfg(windows)]
    fn eligible_core_services(&self) -> ServiceFuture<'_> {
        Box::pin(async {
            tokio::task::spawn_blocking(|| {
                let rows = wfdiag_native_core::wmi::wmi_query(
                    "SELECT Name, StartMode, State FROM Win32_Service",
                )?;
                let inventory = wfdiag_native_issues::issue_detector::CoreServices::inspect(
                    rows.iter().map(|row| {
                        let field =
                            |key: &str| row.get(key).and_then(|v| v.as_str()).unwrap_or_default();
                        (field("Name"), field("StartMode"), field("State"))
                    }),
                );
                inventory.targets().ok_or_else(|| {
                    anyhow::anyhow!(
                        "Core service status changed or is incomplete. Recheck the services."
                    )
                })
            })
            .await?
        })
    }

    fn spawn(&self, program: &str, args: &[&str]) -> anyhow::Result<()> {
        let mut cmd = std::process::Command::new(trusted_system_program(program)?);
        cmd.args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            // GUI tools create their own windows; this only suppresses a
            // transient console host for console-subsystem launchers
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.spawn()?;
        Ok(())
    }

    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        timeout: Duration,
        cancel: &'a CancellationToken,
    ) -> RunFuture<'a> {
        Box::pin(async move {
            let mut cmd = tokio::process::Command::new(trusted_system_program(program)?);
            cmd.args(args);
            cmd.stdin(std::process::Stdio::null());
            cmd.stdout(std::process::Stdio::piped());
            cmd.stderr(std::process::Stdio::piped());
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            cmd.kill_on_drop(true);
            let child = cmd.spawn()?;
            let output = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    return Err(anyhow::anyhow!("Remediation cancelled"));
                }
                result = tokio::time::timeout(timeout, child.wait_with_output()) => {
                    result.map_err(|_| {
                        anyhow::anyhow!(
                            "'{}' timed out after {} and was stopped",
                            program,
                            describe_timeout(timeout)
                        )
                    })??
                }
            };
            #[cfg(windows)]
            let (stdout, stderr) = (
                wfdiag_native_core::security::decode_windows_output(&output.stdout),
                wfdiag_native_core::security::decode_windows_output(&output.stderr),
            );
            #[cfg(not(windows))]
            let (stdout, stderr) = (
                String::from_utf8_lossy(&output.stdout).to_string(),
                String::from_utf8_lossy(&output.stderr).to_string(),
            );
            Ok(CmdOutput {
                success: output.status.success(),
                stdout,
                stderr,
            })
        })
    }
}

// ============================================================================
// The catalog
// ============================================================================

// The whole vetted catalog is one auditable table on purpose: splitting it
// would hide entries from a single-screen security review.
#[allow(clippy::too_many_lines)]
#[must_use]
pub fn remediations() -> &'static [RemediationSpec] {
    &[
        // ---- OpenTool ----
        RemediationSpec {
            metadata: remediation_catalog::OPEN_DEFRAG,
            run: RunKind::Spawn {
                program: "dfrgui.exe",
                args: &[],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_DISK_CLEANUP,
            run: RunKind::Spawn {
                program: "cleanmgr.exe",
                args: &[],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_TASK_MANAGER,
            run: RunKind::Spawn {
                program: "taskmgr.exe",
                args: &[],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_WINDOWS_UPDATE,
            run: RunKind::Spawn {
                program: "explorer.exe",
                args: &["ms-settings:windowsupdate"],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_SECURITY_CENTER,
            run: RunKind::Spawn {
                program: "explorer.exe",
                args: &["windowsdefender://"],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_DEVICE_MANAGER,
            run: RunKind::Spawn {
                // Directly creating mmc.exe returns ERROR_ELEVATION_REQUIRED
                // for a standard-user process on current Windows 11 builds.
                // The canonical Control Panel route opens Device Manager in
                // its supported read-only standard-user mode instead.
                program: "control.exe",
                args: &["/name", "Microsoft.DeviceManager"],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_SYSTEM_PROTECTION,
            run: RunKind::Spawn {
                program: "SystemPropertiesProtection.exe",
                args: &[],
            },
        },
        // ---- AutoSafe ----
        RemediationSpec {
            metadata: remediation_catalog::FLUSH_DNS,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "ipconfig",
                    args: &["/flushdns"],
                    ignore_failure: false,
                    action_label: "Flushed the DNS resolver cache",
                }],
                timeout_secs: 30,
                success_msg: "DNS cache flushed.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::CLEAR_ICON_CACHE,
            run: RunKind::Custom {
                f: clear_icon_cache,
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::EMPTY_RECYCLE_BIN,
            run: RunKind::Custom {
                f: empty_recycle_bin,
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::CLEAR_TEMP_FILES,
            run: RunKind::Custom {
                f: clear_temp_files,
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::START_CRITICAL_SERVICES,
            run: RunKind::Steps {
                steps: &[
                    CmdStep {
                        program: "sc",
                        args: &["start", "wuauserv"],
                        ignore_failure: true,
                        action_label: "Started wuauserv",
                    },
                    CmdStep {
                        program: "sc",
                        args: &["start", "BITS"],
                        ignore_failure: true,
                        action_label: "Started BITS",
                    },
                    CmdStep {
                        program: "sc",
                        args: &["start", "Spooler"],
                        ignore_failure: true,
                        action_label: "Started Spooler",
                    },
                    CmdStep {
                        program: "sc",
                        args: &["start", "Themes"],
                        ignore_failure: true,
                        action_label: "Started Themes",
                    },
                    CmdStep {
                        program: "sc",
                        args: &["start", "AudioSrv"],
                        ignore_failure: true,
                        action_label: "Started AudioSrv",
                    },
                ],
                timeout_secs: 120,
                success_msg: "Start requests completed for the stopped automatic core services.",
            },
        },
        // ---- Repair (confirm-gated) ----
        RemediationSpec {
            metadata: remediation_catalog::WINDOWS_UPDATE_RESET,
            run: RunKind::Custom {
                f: reset_windows_update,
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::DISM_RESTOREHEALTH,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "dism",
                    args: &["/online", "/cleanup-image", "/restorehealth"],
                    ignore_failure: false,
                    action_label: "Ran DISM RestoreHealth",
                }],
                timeout_secs: 2700,
                success_msg: "DISM repair completed. Consider running System File Checker next.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::SFC_SCANNOW,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "sfc",
                    args: &["/scannow"],
                    ignore_failure: false,
                    action_label: "Ran System File Checker",
                }],
                timeout_secs: 1800,
                success_msg: "System File Checker completed.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::NETWORK_RESET,
            run: RunKind::Steps {
                steps: &[
                    CmdStep {
                        program: "netsh",
                        args: &["winsock", "reset"],
                        ignore_failure: false,
                        action_label: "Reset Winsock catalog",
                    },
                    CmdStep {
                        program: "netsh",
                        args: &["int", "ip", "reset"],
                        ignore_failure: false,
                        action_label: "Reset TCP/IP stack",
                    },
                ],
                timeout_secs: 120,
                success_msg: "Network stack reset. Restart Windows to apply.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::RESTART_SYSTEM,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "shutdown",
                    args: &["/r", "/t", "60"],
                    ignore_failure: false,
                    action_label: "Scheduled a restart in 60 seconds",
                }],
                timeout_secs: 30,
                success_msg: "Restart scheduled for 60 seconds from now. Run 'shutdown /a' to \
                              cancel.",
            },
        },
        // ---- 2.6: evidence-driven handoffs. Folder paths never enter argv:
        // known-folder names (`shell:`) and `ms-settings:` URIs are the
        // compile-time constants Explorer resolves itself. ----
        RemediationSpec {
            metadata: remediation_catalog::OPEN_DOWNLOADS_FOLDER,
            run: RunKind::Spawn {
                program: "explorer.exe",
                args: &["shell:Downloads"],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_STORAGE_SETTINGS,
            run: RunKind::Spawn {
                program: "explorer.exe",
                args: &["ms-settings:storagesense"],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_NETWORK_SETTINGS,
            run: RunKind::Spawn {
                program: "explorer.exe",
                args: &["ms-settings:network-status"],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::OPEN_MEMORY_DIAGNOSTIC,
            run: RunKind::Spawn {
                // mdsched.exe declares requireAdministrator; the broker's
                // admin gate keeps a standard user from an elevation error.
                program: "mdsched.exe",
                args: &[],
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::ENABLE_WINDOWS_UPDATE_SERVICE,
            run: RunKind::Steps {
                steps: &[
                    CmdStep {
                        program: "sc",
                        // `sc` insists on the space after `start=`.
                        args: &["config", "wuauserv", "start=", "demand"],
                        ignore_failure: false,
                        action_label: "Set the Windows Update service to start on demand",
                    },
                    CmdStep {
                        program: "sc",
                        args: &["start", "wuauserv"],
                        ignore_failure: true,
                        action_label: "Started the Windows Update service",
                    },
                ],
                timeout_secs: 60,
                success_msg: "The Windows Update service is enabled again. Open Windows Update \
                              and check for updates.",
            },
        },
        // ---- 2.6: built-in fixes. Each is the constant command the matching
        // Windows tool would run for the user; the tool handoffs stay in the
        // catalog as alternates. ----
        RemediationSpec {
            metadata: remediation_catalog::OPTIMIZE_DRIVES,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "defrag",
                    // /C = every volume, /O = the right operation per media
                    // (defragment HDDs, retrim SSDs) — what the weekly task does.
                    args: &["/C", "/O"],
                    ignore_failure: false,
                    action_label: "Optimized every drive",
                }],
                timeout_secs: 7200,
                success_msg: "Drives optimized.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::CLEAR_WINDOWS_TEMP,
            run: RunKind::Custom {
                f: clear_windows_temp,
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::UPDATE_DEFENDER_SIGNATURES,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "MpCmdRun.exe",
                    args: &["-SignatureUpdate"],
                    ignore_failure: false,
                    action_label: "Updated Microsoft Defender definitions",
                }],
                timeout_secs: 600,
                success_msg: "Microsoft Defender's protection definitions are up to date.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::DEFENDER_QUICK_SCAN,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "MpCmdRun.exe",
                    // ScanType 1 = quick scan. Exit 0 means no malware, or
                    // malware found and removed; exit 2 means malware that was
                    // not removed, a step that needs the person, or scan
                    // errors (Microsoft Learn, MpCmdRun). So a non-zero exit is
                    // a result that needs attention, recorded as a failure with
                    // Defender's own output. (`ignore_failure` only lets a
                    // sequence go on to its next step; this has none.)
                    args: &["-Scan", "-ScanType", "1"],
                    ignore_failure: true,
                    action_label: "Ran a Microsoft Defender quick scan",
                }],
                timeout_secs: 1800,
                success_msg: "Quick scan finished. Windows Security lists anything it found.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::ENABLE_FIREWALL,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "netsh",
                    args: &["advfirewall", "set", "allprofiles", "state", "on"],
                    ignore_failure: false,
                    action_label: "Turned Windows Firewall on for every profile",
                }],
                timeout_secs: 60,
                success_msg: "Windows Firewall is on for every network profile.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::RENEW_IP_LEASE,
            run: RunKind::Steps {
                steps: &[
                    CmdStep {
                        program: "ipconfig",
                        args: &["/release"],
                        // Nothing to release when the adapter never had a lease.
                        ignore_failure: true,
                        action_label: "Released the current address",
                    },
                    CmdStep {
                        program: "ipconfig",
                        args: &["/renew"],
                        ignore_failure: false,
                        action_label: "Asked the router for a new address",
                    },
                    CmdStep {
                        program: "ipconfig",
                        args: &["/flushdns"],
                        ignore_failure: true,
                        action_label: "Flushed the DNS cache",
                    },
                ],
                timeout_secs: 120,
                success_msg: "Network address renewed. If the router still does not answer, \
                              restart it.",
            },
        },
        RemediationSpec {
            metadata: remediation_catalog::SCHEDULE_MEMORY_DIAGNOSTIC,
            run: RunKind::Steps {
                steps: &[CmdStep {
                    program: "bcdedit",
                    // One-time boot sequence: the memory test runs at the next
                    // restart only, then the normal boot order resumes.
                    args: &["/bootsequence", "{memdiag}"],
                    ignore_failure: false,
                    action_label: "Scheduled Windows Memory Diagnostic for the next restart",
                }],
                timeout_secs: 30,
                success_msg: "Windows Memory Diagnostic will test your RAM at the next restart; \
                              results appear after Windows starts.",
            },
        },
    ]
}

#[must_use]
pub fn find(remediation_id: &str) -> Option<&'static RemediationSpec> {
    remediations().iter().find(|r| r.id == remediation_id)
}

/// Wire summary for an id (used by `issue_catalog` to embed in Issues).
#[must_use]
pub fn summary(remediation_id: &str) -> Option<RemediationSummary> {
    find(remediation_id).map(RemediationSpec::summary)
}

// ============================================================================
// Engine
// ============================================================================

/// Authorized catalog execution with cooperative cancellation.
///
/// SECURITY: this is `pub(crate)` on purpose. The only way to reach it from
/// outside the crate is [`crate::broker::RealCatalogExecutor`], whose
/// signature demands a [`crate::broker::AuthorizedAction`] — a value that can
/// only be minted by an [`crate::broker::ActionGrant`] the broker produced
/// after it accepted the approval (Repair tiers included). Model and frontend
/// strings never become programs, arguments, or a confirmation boolean.
#[allow(clippy::too_many_lines)] // One exhaustive RunKind state machine.
pub(crate) async fn execute_authorized(
    remediation_id: &str,
    runner: &dyn CommandRunner,
    cancel: &CancellationToken,
) -> Result<FixResult, String> {
    let spec =
        find(remediation_id).ok_or_else(|| format!("Unknown remediation '{remediation_id}'"))?;

    let result = if cancel.is_cancelled() {
        cancelled_result("Remediation cancelled before it started")
    } else {
        match &spec.run {
            RunKind::Spawn { program, args } => match runner.spawn(program, args) {
                Ok(()) => FixResult {
                    success: true,
                    message: format!("{} opened.", spec.label),
                    actions_taken: vec![format!("Launched {}", program)],
                    requires_restart: false,
                    completion_status: FixCompletionStatus::Succeeded,
                    steps: vec![RemediationStepResult {
                        action: format!("Launch {program}"),
                        status: RemediationStepStatus::Succeeded,
                        detail: None,
                    }],
                },
                Err(e) => FixResult {
                    success: false,
                    message: format!("Could not launch {program}: {e}"),
                    actions_taken: vec![],
                    requires_restart: false,
                    completion_status: FixCompletionStatus::Failed,
                    steps: vec![RemediationStepResult {
                        action: format!("Launch {program}"),
                        status: RemediationStepStatus::Failed,
                        detail: Some(e.to_string()),
                    }],
                },
            },
            RunKind::Steps {
                steps,
                timeout_secs,
                success_msg,
            } => {
                let mut actions_taken = Vec::new();
                let mut step_results = Vec::new();
                let timeout = Duration::from_secs(*timeout_secs);
                let mut failures = Vec::new();
                // `timeout_secs` budgets the whole sequence, not each step:
                // healthy steps finish in seconds, so a sequence still
                // running at the budget boundary is wedged and must not
                // start further work. Handing every step a fresh timeout
                // gave this AutoSafe action an N x budget worst case
                // (2026-09-03 audit).
                let sequence_started = std::time::Instant::now();
                let services = if spec.id == remediation_catalog::START_CRITICAL_SERVICES.id {
                    let result = tokio::select! {
                        biased;
                        ()=cancel.cancelled()=>return Ok(cancelled_result("Service check cancelled.")),
                        response=tokio::time::timeout(Duration::from_secs(15),runner.eligible_core_services())=>response,
                    };
                    match result {
                        Ok(Ok(targets)) => Some(targets),
                        Ok(Err(error)) => return Ok(failed_result(error.to_string())),
                        Err(_) => {
                            return Ok(failed_result(
                                "Checking service status timed out. No start requests were made."
                                    .into(),
                            ));
                        }
                    }
                } else {
                    None
                };
                for step in *steps {
                    if let Some(eligible) = &services
                        && !matches!(step.args,["start",name] if step.program=="sc" && eligible.contains(name))
                    {
                        continue;
                    }
                    if cancel.is_cancelled() {
                        step_results.push(RemediationStepResult {
                            action: step.action_label.to_string(),
                            status: RemediationStepStatus::Cancelled,
                            detail: Some("Cancelled before this step started".to_string()),
                        });
                        break;
                    }
                    let Some(step_timeout) = timeout.checked_sub(sequence_started.elapsed()) else {
                        step_results.push(RemediationStepResult {
                            action: step.action_label.to_string(),
                            status: RemediationStepStatus::Cancelled,
                            detail: Some("Sequence budget exhausted".to_string()),
                        });
                        break;
                    };
                    match runner
                        .run(step.program, step.args, step_timeout, cancel)
                        .await
                    {
                        Ok(output) if output.success => {
                            actions_taken.push(step.action_label.to_string());
                            step_results.push(RemediationStepResult {
                                action: step.action_label.to_string(),
                                status: RemediationStepStatus::Succeeded,
                                detail: None,
                            });
                        }
                        Ok(output) => {
                            let detail = if output.stderr.trim().is_empty() {
                                output.stdout
                            } else {
                                output.stderr
                            };
                            let detail = detail.trim().chars().take(400).collect::<String>();
                            if command_already_satisfied(&detail) {
                                step_results.push(RemediationStepResult {
                                    action: step.action_label.to_string(),
                                    status: RemediationStepStatus::AlreadySatisfied,
                                    detail: (!detail.is_empty()).then_some(detail),
                                });
                                continue;
                            }
                            let failure = format!(
                                "'{} {}' failed: {}",
                                step.program,
                                step.args.join(" "),
                                detail
                            );
                            step_results.push(RemediationStepResult {
                                action: step.action_label.to_string(),
                                status: RemediationStepStatus::Failed,
                                detail: Some(failure.clone()),
                            });
                            failures.push(failure);
                            if !step.ignore_failure {
                                break;
                            }
                        }
                        Err(e) => {
                            if cancel.is_cancelled() {
                                step_results.push(RemediationStepResult {
                                    action: step.action_label.to_string(),
                                    status: RemediationStepStatus::Cancelled,
                                    detail: Some(
                                        "Cancelled while this step was running".to_string(),
                                    ),
                                });
                                break;
                            }
                            let failure = e.to_string();
                            step_results.push(RemediationStepResult {
                                action: step.action_label.to_string(),
                                status: RemediationStepStatus::Failed,
                                detail: Some(failure.clone()),
                            });
                            failures.push(failure);
                            if !step.ignore_failure {
                                break;
                            }
                        }
                    }
                }
                let completion_status = completion_status(&step_results);
                let success = completion_status == FixCompletionStatus::Succeeded;
                FixResult {
                    success,
                    message: if completion_status == FixCompletionStatus::Cancelled {
                        "Remediation cancelled.".to_string()
                    } else if success && services.is_some() && step_results.is_empty() {
                        "No automatic core service is currently stopped.".to_owned()
                    } else if success {
                        success_msg.to_string()
                    } else {
                        format!(
                            "{} remediation step(s) failed: {}",
                            failures.len(),
                            failures.join("; ")
                        )
                    },
                    requires_restart: spec.requires_restart
                        && step_results
                            .iter()
                            .any(|step| step.status == RemediationStepStatus::Succeeded),
                    actions_taken,
                    completion_status,
                    steps: step_results,
                }
            }
            RunKind::Custom { f } => {
                // Filesystem and Windows Shell custom actions are blocking. Keep
                // them off Tokio's async worker threads.
                let custom = *f;
                let cancel = cancel.clone();
                match tokio::task::spawn_blocking(move || custom(&cancel)).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(e)) => failed_result(e.to_string()),
                    Err(e) => failed_result(format!("Remediation worker failed: {e}")),
                }
            }
        }
    };

    Ok(result)
}

/// "30 seconds", "1 minute", "30 minutes": a timeout in the unit it was set in.
fn describe_timeout(timeout: Duration) -> String {
    let seconds = timeout.as_secs();
    let plural = |n: u64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    if seconds >= 60 && seconds.is_multiple_of(60) {
        plural(seconds / 60, "minute")
    } else {
        plural(seconds, "second")
    }
}

fn command_already_satisfied(detail: &str) -> bool {
    let detail = detail.to_ascii_lowercase();
    detail.contains("already been started")
        || detail.contains("service is already running")
        || detail.contains("instance of the service is already running")
}

fn completion_status(steps: &[RemediationStepResult]) -> FixCompletionStatus {
    let succeeded = steps.iter().any(|step| {
        matches!(
            step.status,
            RemediationStepStatus::Succeeded | RemediationStepStatus::AlreadySatisfied
        )
    });
    let failed = steps
        .iter()
        .any(|step| step.status == RemediationStepStatus::Failed);
    let cancelled = steps
        .iter()
        .any(|step| step.status == RemediationStepStatus::Cancelled);
    if cancelled {
        return FixCompletionStatus::Cancelled;
    }
    match (succeeded, failed) {
        (_, false) => FixCompletionStatus::Succeeded,
        (true, true) => FixCompletionStatus::Partial,
        (false, true) => FixCompletionStatus::Failed,
    }
}

fn cancelled_result(message: &str) -> FixResult {
    FixResult {
        success: false,
        message: message.to_string(),
        actions_taken: vec![],
        requires_restart: false,
        completion_status: FixCompletionStatus::Cancelled,
        steps: vec![RemediationStepResult {
            action: "Run remediation".to_string(),
            status: RemediationStepStatus::Cancelled,
            detail: Some(message.to_string()),
        }],
    }
}

fn failed_result(message: String) -> FixResult {
    FixResult {
        success: false,
        message: message.clone(),
        actions_taken: vec![],
        requires_restart: false,
        completion_status: FixCompletionStatus::Failed,
        steps: vec![RemediationStepResult {
            action: "Run remediation".to_string(),
            status: RemediationStepStatus::Failed,
            detail: Some(message),
        }],
    }
}

// ============================================================================
// Custom (filesystem) remediations
// ============================================================================

fn clear_icon_cache(cancel: &CancellationToken) -> anyhow::Result<FixResult> {
    let mut actions_taken = Vec::new();
    let mut failures = Vec::new();
    let profile =
        std::env::var("USERPROFILE").map_err(|_| anyhow::anyhow!("USERPROFILE is unavailable"))?;
    let icon_cache = std::path::Path::new(&profile).join(r"AppData\Local\IconCache.db");
    if cancel.is_cancelled() {
        return Ok(cancelled_result(
            "Icon-cache cleanup cancelled before it started",
        ));
    }
    if icon_cache.exists() {
        match std::fs::remove_file(&icon_cache) {
            Ok(()) => actions_taken.push("Deleted IconCache.db".to_string()),
            Err(error) => failures.push(format!("IconCache.db: {error}")),
        }
    }
    let explorer_dir =
        std::path::Path::new(&profile).join(r"AppData\Local\Microsoft\Windows\Explorer");
    if explorer_dir.exists() {
        match std::fs::read_dir(&explorer_dir) {
            Ok(entries) => {
                let mut removed = 0;
                for entry in entries {
                    if cancel.is_cancelled() {
                        return Ok(cancelled_result("Icon-cache cleanup cancelled"));
                    }
                    let Ok(entry) = entry else {
                        failures.push("Could not enumerate a thumbnail cache entry".to_string());
                        continue;
                    };
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    if name.starts_with("thumbcache") {
                        match std::fs::remove_file(entry.path()) {
                            Ok(()) => removed += 1,
                            Err(error) => failures.push(format!("{name}: {error}")),
                        }
                    }
                }
                if removed > 0 {
                    actions_taken.push(format!("Deleted {removed} thumbnail cache file(s)"));
                }
            }
            Err(error) => failures.push(format!("Thumbnail cache directory: {error}")),
        }
    }
    let completion_status = if failures.is_empty() {
        FixCompletionStatus::Succeeded
    } else if actions_taken.is_empty() {
        FixCompletionStatus::Failed
    } else {
        FixCompletionStatus::Partial
    };
    let changed = !actions_taken.is_empty();
    Ok(FixResult {
        success: failures.is_empty(),
        message: if failures.is_empty() && !changed {
            "Icon and thumbnail caches were already clear.".to_string()
        } else if failures.is_empty() {
            "Icon and thumbnail caches cleared. They rebuild after you sign in again.".to_string()
        } else {
            format!(
                "Some icon-cache items could not be removed: {}",
                failures.join("; ")
            )
        },
        actions_taken,
        requires_restart: changed && completion_status != FixCompletionStatus::Failed,
        completion_status,
        steps: vec![RemediationStepResult {
            action: "Clear icon and thumbnail caches".to_string(),
            status: if failures.is_empty() && !changed {
                RemediationStepStatus::AlreadySatisfied
            } else if failures.is_empty() {
                RemediationStepStatus::Succeeded
            } else {
                RemediationStepStatus::Failed
            },
            detail: (!failures.is_empty()).then(|| failures.join("; ")),
        }],
    })
}

// The single FFI call in this module: `SHEmptyRecycleBinW` has no safe binding
// and takes only compile-time-constant flags plus two null pointers.
#[allow(unsafe_code)]
#[cfg(windows)]
fn empty_recycle_bin(_cancel: &CancellationToken) -> anyhow::Result<FixResult> {
    use windows::Win32::Foundation::E_UNEXPECTED;
    use windows::Win32::UI::Shell::{
        SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW,
    };
    use windows::core::PCWSTR;

    // SAFETY: null hwnd/root path are documented as "all drives, no owner
    // window"; the flag bits are catalog constants.
    let already_empty = match unsafe {
        SHEmptyRecycleBinW(
            None,
            PCWSTR(std::ptr::null()),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )
    } {
        Ok(()) => false,
        // Windows returns E_UNEXPECTED when the Recycle Bin is already empty.
        Err(error) if error.code() == E_UNEXPECTED => true,
        Err(error) => return Err(error.into()),
    };

    if already_empty {
        return Ok(FixResult {
            success: true,
            message: "Recycle Bin is already empty.".to_string(),
            actions_taken: vec!["Recycle Bin was already empty".to_string()],
            requires_restart: false,
            completion_status: FixCompletionStatus::Succeeded,
            steps: vec![RemediationStepResult {
                action: "Empty the Recycle Bin".to_string(),
                status: RemediationStepStatus::AlreadySatisfied,
                detail: Some("Recycle Bin was already empty".to_string()),
            }],
        });
    }

    Ok(FixResult {
        success: true,
        message: "Recycle Bin emptied.".to_string(),
        actions_taken: vec!["Emptied the Recycle Bin via Windows Shell API".to_string()],
        requires_restart: false,
        completion_status: FixCompletionStatus::Succeeded,
        steps: vec![RemediationStepResult {
            action: "Empty the Recycle Bin".to_string(),
            status: RemediationStepStatus::Succeeded,
            detail: None,
        }],
    })
}

#[cfg(not(windows))]
fn empty_recycle_bin(_cancel: &CancellationToken) -> anyhow::Result<FixResult> {
    anyhow::bail!("Empty Recycle Bin is only supported on Windows")
}

fn clear_temp_files(cancel: &CancellationToken) -> anyhow::Result<FixResult> {
    clear_directory(&std::env::temp_dir(), cancel)
}

fn clear_windows_temp(cancel: &CancellationToken) -> anyhow::Result<FixResult> {
    clear_directory(&windows_temp_dir(), cancel)
}

/// Whether `dir` (already resolved) is a folder this cleanup may empty: one
/// named `Temp` or `Tmp`, or a numeric session folder inside one (Remote
/// Desktop gives each session `...\Temp\2`). A drive root has no name, so it
/// never qualifies. `TEMP`/`TMP` are ordinary settings, and Windows falls back
/// to the user profile when both are missing, so a person with `TEMP=D:\` (or
/// none) must never have the top of that drive emptied.
fn is_temp_style_directory(dir: &std::path::Path) -> bool {
    let named = |path: &std::path::Path| {
        path.file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("temp") || name.eq_ignore_ascii_case("tmp")
            })
    };
    let session_folder = dir
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()));
    named(dir) || (session_folder && dir.parent().is_some_and(named))
}

/// Delete everything inside `temp` (never `temp` itself); items in use by
/// running programs are expected and counted as skipped.
fn clear_directory(
    temp: &std::path::Path,
    cancel: &CancellationToken,
) -> anyhow::Result<FixResult> {
    // Resolve once: the check and every delete use the same folder, so a
    // junction named Temp cannot point the cleanup somewhere else. A folder
    // that cannot be resolved is not emptied.
    let resolved = temp.canonicalize().map_err(|error| {
        anyhow::anyhow!(
            "Nothing was deleted: could not resolve {}: {error}",
            temp.display()
        )
    })?;
    // Windows resolves to the verbatim form (`\\?\C:\...`); show the plain path.
    let shown = {
        let text = resolved.display().to_string();
        text.strip_prefix(r"\\?\")
            .map_or(text.clone(), str::to_owned)
    };
    if !is_temp_style_directory(&resolved) {
        anyhow::bail!(
            "Nothing was deleted: {shown} is not a folder named Temp or Tmp. Point the TEMP and TMP \
             settings at one, or empty it yourself."
        );
    }
    let temp = resolved.as_path();
    let mut removed = 0u32;
    let mut skipped = 0u32;
    let entries = std::fs::read_dir(temp)
        .map_err(|error| anyhow::anyhow!("Could not read {shown}: {error}"))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Ok(cancelled_result(&format!(
                "Temp cleanup cancelled after removing {removed} item(s)"
            )));
        }
        let Ok(entry) = entry else {
            skipped += 1;
            continue;
        };
        let path = entry.path();
        let outcome = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match outcome {
            Ok(()) => removed += 1,
            Err(_) => skipped += 1, // locked by running apps — expected
        }
    }
    Ok(FixResult {
        success: skipped == 0,
        message: format!("Removed {removed} temp item(s); {skipped} in use were skipped."),
        actions_taken: (removed > 0)
            .then(|| format!("Removed {removed} item(s) from {shown}"))
            .into_iter()
            .collect(),
        requires_restart: false,
        completion_status: if skipped == 0 {
            FixCompletionStatus::Succeeded
        } else if removed > 0 {
            FixCompletionStatus::Partial
        } else {
            FixCompletionStatus::Failed
        },
        steps: vec![RemediationStepResult {
            action: format!("Clean {}", temp.display()),
            status: if skipped == 0 {
                RemediationStepStatus::Succeeded
            } else {
                RemediationStepStatus::Failed
            },
            detail: (skipped > 0).then(|| format!("{skipped} locked item(s) could not be removed")),
        }],
    })
}

/// `net stop`/`net start` report "the service is ALREADY in that state" as a
/// FAILURE exit (NET HELPMSG 3521 / 2182). For this reset those are no-op
/// successes — recognize the benign messages (pure for testability).
fn benign_service_state_output(output: &str) -> bool {
    // Matched by phrase AND by NET HELPMSG number: localized Windows
    // translates the text but keeps the message number.
    const BENIGN_MARKERS: [&str; 5] = [
        "not started",
        "3521",
        "already been started",
        "already running",
        "2182",
    ];
    let text = output.to_lowercase();
    BENIGN_MARKERS.iter().any(|marker| text.contains(marker))
}

/// Empty the Windows Update download cache. The cache is in use while the
/// service runs, so clearing it after a failed stop would leave a half-reset:
/// when the service did not stop, it is left alone and reported as such.
fn clear_update_cache(
    dir: &std::path::Path,
    service_stopped: bool,
) -> (RemediationStepResult, Option<String>) {
    let action = "Clear Windows Update download cache".to_string();
    if !service_stopped {
        let step = RemediationStepResult {
            action,
            status: RemediationStepStatus::Failed,
            detail: Some("Not cleared: the Windows Update service did not stop".to_string()),
        };
        return (step, None);
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            let step = RemediationStepResult {
                action,
                status: RemediationStepStatus::Failed,
                detail: Some(error.to_string()),
            };
            return (step, None);
        }
    };
    let mut removed = 0;
    let mut failed = 0;
    for entry in entries {
        let Ok(entry) = entry else {
            failed += 1;
            continue;
        };
        let path = entry.path();
        let ok = if path.is_dir() {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            std::fs::remove_file(&path).is_ok()
        };
        if ok {
            removed += 1;
        } else {
            failed += 1;
        }
    }
    let step = RemediationStepResult {
        action,
        status: if failed == 0 {
            RemediationStepStatus::Succeeded
        } else {
            RemediationStepStatus::Failed
        },
        detail: (failed > 0).then(|| format!("{failed} cache item(s) could not be removed")),
    };
    (
        step,
        Some(format!("Cleared {removed} item(s) from the update cache")),
    )
}

/// `%SystemRoot%\SoftwareDistribution\Download`, with the Windows folder from
/// the OS (it need not be `C:\Windows`).
fn update_download_cache() -> std::path::PathBuf {
    #[cfg(windows)]
    let root = wfdiag_native_core::security::windows_root();
    #[cfg(not(windows))]
    let root = std::path::PathBuf::from("/windows");
    update_download_cache_under(&root)
}

fn update_download_cache_under(root: &std::path::Path) -> std::path::PathBuf {
    root.join("SoftwareDistribution").join("Download")
}

// Long by nature (stop -> clear -> start with per-step reporting), and the
// `anyhow::Result` is required by the `RunKind::Custom` fn-pointer signature
// even though this arm cannot fail early.
#[allow(clippy::too_many_lines, clippy::unnecessary_wraps)]
fn reset_windows_update(_cancel: &CancellationToken) -> anyhow::Result<FixResult> {
    // Stop -> clear download cache -> start. Bound service-control waits so a
    // hung SCM call cannot stall the remediation indefinitely.
    let mut actions_taken = Vec::new();

    // Returns (exit_ok, combined output) — the output lets callers tell a
    // real failure from a benign "already in target state" result.
    let run_quiet = |program: &str, args: &[&str]| -> anyhow::Result<(bool, String)> {
        fn drain<R: std::io::Read + Send + 'static>(
            pipe: Option<R>,
        ) -> std::thread::JoinHandle<Vec<u8>> {
            std::thread::spawn(move || {
                let mut buffer = Vec::new();
                if let Some(mut pipe) = pipe {
                    let _ = std::io::Read::read_to_end(&mut pipe, &mut buffer);
                }
                buffer
            })
        }
        let mut cmd = std::process::Command::new(trusted_system_program(program)?);
        cmd.args(args);
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        let timeout = Duration::from_secs(60);
        let deadline = std::time::Instant::now() + timeout;
        // Drain both pipes on threads while the child runs: reading them
        // only after exit assumed the output fits the OS pipe buffer, and a
        // child that filled one would block forever on write and get
        // misreported as a timeout (2026-09-03 audit).
        let stdout_reader = drain(child.stdout.take());
        let stderr_reader = drain(child.stderr.take());
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                anyhow::bail!(
                    "'{} {}' timed out after {} second(s)",
                    program,
                    args.join(" "),
                    timeout.as_secs()
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        let mut output = String::from_utf8_lossy(&stdout).into_owned();
        output.push('\n');
        output.push_str(&String::from_utf8_lossy(&stderr));
        Ok((status.success(), output))
    };

    let mut steps = Vec::new();
    let stopped = match run_quiet("net", &["stop", "wuauserv"]) {
        Ok((true, _)) => {
            actions_taken.push("Stopped Windows Update service".to_string());
            steps.push(RemediationStepResult {
                action: "Stop Windows Update service".to_string(),
                status: RemediationStepStatus::Succeeded,
                detail: None,
            });
            true
        }
        Ok((false, output)) if benign_service_state_output(&output) => {
            actions_taken.push("Windows Update service was already stopped".to_string());
            steps.push(RemediationStepResult {
                action: "Stop Windows Update service".to_string(),
                status: RemediationStepStatus::Succeeded,
                detail: Some("Service was already stopped".to_string()),
            });
            true
        }
        Ok((false, output)) => {
            let output = output.trim().chars().take(300).collect::<String>();
            steps.push(RemediationStepResult {
                action: "Stop Windows Update service".to_string(),
                status: RemediationStepStatus::Failed,
                detail: Some(if output.is_empty() {
                    "Service-control command returned a failure status".to_string()
                } else {
                    format!("Service-control command returned a failure status: {output}")
                }),
            });
            false
        }
        Err(error) => {
            steps.push(RemediationStepResult {
                action: "Stop Windows Update service".to_string(),
                status: RemediationStepStatus::Failed,
                detail: Some(error.to_string()),
            });
            false
        }
    };

    let (cache_step, cache_action) = clear_update_cache(&update_download_cache(), stopped);
    steps.push(cache_step);
    actions_taken.extend(cache_action);

    // Finally-style restoration: starting the service is attempted regardless
    // of stop/cache failures so a partial reset cannot leave it disabled.
    match run_quiet("net", &["start", "wuauserv"]) {
        Ok((true, _)) => {
            actions_taken.push("Restarted Windows Update service".to_string());
            steps.push(RemediationStepResult {
                action: "Start Windows Update service".to_string(),
                status: RemediationStepStatus::Succeeded,
                detail: None,
            });
        }
        Ok((false, output)) if benign_service_state_output(&output) => {
            actions_taken.push("Windows Update service was already running".to_string());
            steps.push(RemediationStepResult {
                action: "Start Windows Update service".to_string(),
                status: RemediationStepStatus::Succeeded,
                detail: Some("Service was already running".to_string()),
            });
        }
        Ok((false, _)) => steps.push(RemediationStepResult {
            action: "Start Windows Update service".to_string(),
            status: RemediationStepStatus::Failed,
            detail: Some("Service-control command returned a failure status".to_string()),
        }),
        Err(error) => steps.push(RemediationStepResult {
            action: "Start Windows Update service".to_string(),
            status: RemediationStepStatus::Failed,
            detail: Some(error.to_string()),
        }),
    }

    let completion_status = completion_status(&steps);
    let success = completion_status == FixCompletionStatus::Succeeded;
    Ok(FixResult {
        success,
        message: if success {
            "Windows Update components reset.".to_string()
        } else {
            "Windows Update reset completed only partially; review the failed steps.".to_string()
        },
        actions_taken,
        requires_restart: false,
        completion_status,
        steps,
    })
}

/// Test doubles shared by this module's engine tests and the broker's
/// approval-gate regression tests. Compiled only for `cfg(test)`.
#[cfg(test)]
pub(crate) mod testing {
    use super::{CmdOutput, CommandRunner, RunFuture};
    use std::sync::Mutex;
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    /// Records every call; never touches the system.
    #[derive(Default)]
    pub(crate) struct RecordingRunner {
        pub(crate) eligible: Option<Vec<&'static str>>,
        pub(crate) calls: Mutex<Vec<String>>,
        pub(crate) fail_on: Option<&'static str>,
        pub(crate) fail_args: Option<&'static str>,
    }

    impl RecordingRunner {
        pub(crate) fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl CommandRunner for RecordingRunner {
        fn eligible_core_services(&self) -> super::ServiceFuture<'_> {
            Box::pin(async move {
                self.eligible
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("Unavailable"))
            })
        }

        fn spawn(&self, program: &str, args: &[&str]) -> anyhow::Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("spawn:{} {}", program, args.join(" ")));
            Ok(())
        }

        fn run<'a>(
            &'a self,
            program: &'a str,
            args: &'a [&'a str],
            _timeout: Duration,
            _cancel: &'a CancellationToken,
        ) -> RunFuture<'a> {
            let line = format!("run:{} {}", program, args.join(" "));
            self.calls.lock().unwrap().push(line);
            let fail = self.fail_on.is_some_and(|f| program == f)
                || self
                    .fail_args
                    .is_some_and(|needle| args.join(" ") == needle);
            Box::pin(async move {
                Ok(CmdOutput {
                    success: !fail,
                    stdout: String::new(),
                    stderr: if fail { "boom".into() } else { String::new() },
                })
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::RecordingRunner;
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let base = std::env::temp_dir().join(format!("wfdiag-clear-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn timeouts_are_described_in_the_unit_they_were_set_in() {
        assert_eq!(describe_timeout(Duration::from_secs(30)), "30 seconds");
        assert_eq!(describe_timeout(Duration::from_secs(1)), "1 second");
        assert_eq!(describe_timeout(Duration::from_mins(1)), "1 minute");
        assert_eq!(describe_timeout(Duration::from_mins(30)), "30 minutes");
        assert_eq!(describe_timeout(Duration::from_secs(90)), "90 seconds");
    }

    #[test]
    fn the_update_cache_is_under_the_windows_folder() {
        let root = std::path::Path::new("/some/windows");
        assert_eq!(
            update_download_cache_under(root),
            root.join("SoftwareDistribution").join("Download")
        );
    }

    #[test]
    fn the_update_cache_is_left_alone_when_the_service_did_not_stop() {
        let base = scratch("update-cache");
        let cache = base.join("Download");
        std::fs::create_dir_all(cache.join("pending")).unwrap();
        std::fs::write(cache.join("pending").join("a.cab"), b"x").unwrap();

        let (step, action) = clear_update_cache(&cache, false);
        assert_eq!(step.status, RemediationStepStatus::Failed);
        assert!(step.detail.unwrap().contains("did not stop"));
        assert!(action.is_none());
        assert!(
            cache.join("pending").join("a.cab").exists(),
            "nothing was deleted"
        );

        let (step, action) = clear_update_cache(&cache, true);
        assert_eq!(step.status, RemediationStepStatus::Succeeded);
        assert_eq!(
            action.as_deref(),
            Some("Cleared 1 item(s) from the update cache")
        );
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn temp_cleanup_only_empties_folders_named_temp_or_tmp() {
        let base = scratch("named");
        let temp = base.join("Temp");
        std::fs::create_dir_all(temp.join("inner")).unwrap();
        std::fs::write(temp.join("a.tmp"), b"x").unwrap();
        std::fs::write(temp.join("inner").join("b.tmp"), b"x").unwrap();
        let result = clear_directory(&temp, &CancellationToken::new()).unwrap();
        assert!(result.success);
        assert!(temp.exists(), "the folder itself stays");
        assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn temp_cleanup_refuses_a_folder_that_is_not_a_temp_folder() {
        // `TEMP=D:\` or a missing TEMP (Windows then uses the profile folder)
        // must never empty the top of a drive or a user's files.
        let base = scratch("refused");
        let documents = base.join("Documents");
        std::fs::create_dir_all(&documents).unwrap();
        std::fs::write(documents.join("thesis.docx"), b"keep").unwrap();
        let error = clear_directory(&base, &CancellationToken::new()).unwrap_err();
        assert!(error.to_string().contains("Nothing was deleted"), "{error}");
        assert!(documents.join("thesis.docx").exists());
        let root = base.ancestors().last().unwrap().to_path_buf();
        assert!(!is_temp_style_directory(&root), "a drive root has no name");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn temp_cleanup_refuses_a_folder_it_cannot_resolve() {
        let missing = std::env::temp_dir()
            .join("wfdiag-no-such-folder")
            .join("Temp");
        let error = clear_directory(&missing, &CancellationToken::new()).unwrap_err();
        assert!(error.to_string().contains("Nothing was deleted"), "{error}");
    }

    #[test]
    fn temp_cleanup_accepts_numbered_session_folders_inside_temp() {
        // Remote Desktop and Azure Virtual Desktop hosts: ...\Temp\2
        assert!(is_temp_style_directory(std::path::Path::new(
            "/u/AppData/Local/Temp/2"
        )));
        assert!(is_temp_style_directory(std::path::Path::new(
            "/u/AppData/Local/TEMP"
        )));
        assert!(is_temp_style_directory(std::path::Path::new("/tmp")));
        assert!(!is_temp_style_directory(std::path::Path::new(
            "/u/Documents/2"
        )));
        assert!(!is_temp_style_directory(std::path::Path::new(
            "/u/Temp/notes"
        )));
        assert!(!is_temp_style_directory(std::path::Path::new("/")));
    }

    #[test]
    fn benign_service_states_are_recognized() {
        // `net stop` on an already-stopped service (English + message number)
        assert!(benign_service_state_output(
            "The Windows Update service is not started.\n\nNET HELPMSG 3521"
        ));
        // `net start` on an already-running service
        assert!(benign_service_state_output(
            "The wuauserv service is already running.\n\nNET HELPMSG 2182"
        ));
        assert!(benign_service_state_output(
            "Der Dienst wurde bereits gestartet.\n\nNET HELPMSG 2182"
        ));
        // Real failures must stay failures.
        assert!(!benign_service_state_output(
            "System error 5 has occurred.\n\nAccess is denied."
        ));
        assert!(!benign_service_state_output(""));
    }

    #[test]
    fn catalog_invariants() {
        let mut ids: Vec<&str> = remediations().iter().map(|r| r.id).collect();
        let before = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), before, "duplicate remediation ids");

        for spec in remediations() {
            assert!(!spec.label.is_empty(), "{} missing label", spec.id);
            assert!(
                !spec.description.is_empty(),
                "{} missing description",
                spec.id
            );
        }

        let metadata_catalog = remediation_catalog::catalog();
        assert_eq!(
            remediations().len(),
            metadata_catalog.len(),
            "every metadata entry must have one trusted execution entry"
        );
        for metadata in metadata_catalog {
            let matches: Vec<_> = remediations()
                .iter()
                .filter(|spec| spec.id == metadata.id)
                .collect();
            assert_eq!(
                matches.len(),
                1,
                "metadata '{}' must map to exactly one execution entry",
                metadata.id
            );
            let spec = matches[0];
            assert!(
                std::ptr::eq(spec.metadata, metadata),
                "execution '{}' must reference the canonical metadata object",
                metadata.id
            );
            assert_eq!(spec.summary(), metadata.summary());
            assert_eq!(
                spec.cancellable(),
                metadata.cancellable,
                "execution cancellation policy drift for '{}'",
                metadata.id
            );
        }

        // Every issue's remediation_id (and every alternate a detector may
        // choose) resolves to exactly one metadata and trusted execution entry.
        for issue in wfdiag_native_issues::catalog() {
            for remediation_id in issue
                .remediation_id
                .iter()
                .copied()
                .chain(issue.alternate_remediations.iter().copied())
            {
                assert_eq!(
                    metadata_catalog
                        .iter()
                        .filter(|metadata| metadata.id == remediation_id)
                        .count(),
                    1,
                    "issue '{}' must resolve canonical remediation '{}' exactly once",
                    issue.id,
                    remediation_id
                );
                assert_eq!(
                    remediations()
                        .iter()
                        .filter(|spec| spec.id == remediation_id)
                        .count(),
                    1,
                    "issue '{}' must resolve execution remediation '{}' exactly once",
                    issue.id,
                    remediation_id
                );
            }
        }
    }

    /// Remediation arguments are constants; a filesystem path (drive letter,
    /// backslash) would mean a user-influenced value reached a command line.
    #[test]
    fn no_remediation_argument_carries_a_filesystem_path() {
        const SCHEMES: [&str; 3] = ["shell:", "ms-settings:", "windowsdefender:"];
        let check = |id: &str, arg: &str| {
            assert!(!arg.contains('\\'), "{id}: '{arg}' looks like a path");
            if arg.contains(':') {
                assert!(
                    SCHEMES.iter().any(|scheme| arg.starts_with(scheme)),
                    "{id}: '{arg}' carries a colon outside the known URI schemes"
                );
            }
        };
        for spec in remediations() {
            match &spec.run {
                RunKind::Spawn { args, .. } => args.iter().for_each(|arg| check(spec.id, arg)),
                RunKind::Steps { steps, .. } => steps
                    .iter()
                    .flat_map(|step| step.args.iter())
                    .for_each(|arg| check(spec.id, arg)),
                RunKind::Custom { .. } => {}
            }
        }
    }

    #[test]
    fn evidence_driven_handoffs_spawn_constant_targets() {
        let expect = |id: &str, program: &str, args: &[&str]| {
            let spec = remediations()
                .iter()
                .find(|spec| spec.id == id)
                .unwrap_or_else(|| panic!("{id} missing"));
            match &spec.run {
                RunKind::Spawn {
                    program: actual,
                    args: actual_args,
                } => {
                    assert_eq!(*actual, program, "{id}");
                    assert_eq!(*actual_args, args, "{id}");
                }
                _ => panic!("{id} must be a Spawn"),
            }
        };
        expect(
            "open_downloads_folder",
            "explorer.exe",
            &["shell:Downloads"],
        );
        expect(
            "open_storage_settings",
            "explorer.exe",
            &["ms-settings:storagesense"],
        );
        expect(
            "open_network_settings",
            "explorer.exe",
            &["ms-settings:network-status"],
        );
        expect("open_memory_diagnostic", "mdsched.exe", &[]);
        let enable = remediations()
            .iter()
            .find(|spec| spec.id == "enable_windows_update_service")
            .unwrap();
        let RunKind::Steps { steps, .. } = &enable.run else {
            panic!("enable_windows_update_service must be Steps");
        };
        assert_eq!(steps[0].args, ["config", "wuauserv", "start=", "demand"]);
        assert_eq!(steps[1].args, ["start", "wuauserv"]);
        assert!(enable.cancellable());
    }

    /// 2.6: every built-in fix is the constant command the matching Windows
    /// tool would run; nothing is composed at runtime.
    #[test]
    fn built_in_fixes_run_constant_commands() {
        let steps_of = |id: &str| -> Vec<(String, Vec<String>, bool)> {
            let spec = remediations()
                .iter()
                .find(|spec| spec.id == id)
                .unwrap_or_else(|| panic!("{id} missing"));
            let RunKind::Steps { steps, .. } = &spec.run else {
                panic!("{id} must be Steps");
            };
            steps
                .iter()
                .map(|step| {
                    (
                        step.program.to_string(),
                        step.args.iter().map(ToString::to_string).collect(),
                        step.ignore_failure,
                    )
                })
                .collect()
        };
        let step = |program: &str, args: &[&str], ignore: bool| {
            (
                program.to_string(),
                args.iter().map(ToString::to_string).collect::<Vec<_>>(),
                ignore,
            )
        };
        assert_eq!(
            steps_of("optimize_drives"),
            [step("defrag", &["/C", "/O"], false)]
        );
        assert_eq!(
            steps_of("update_defender_signatures"),
            [step("MpCmdRun.exe", &["-SignatureUpdate"], false)]
        );
        assert_eq!(
            steps_of("defender_quick_scan"),
            [step("MpCmdRun.exe", &["-Scan", "-ScanType", "1"], true)]
        );
        assert_eq!(
            steps_of("enable_firewall"),
            [step(
                "netsh",
                &["advfirewall", "set", "allprofiles", "state", "on"],
                false
            )]
        );
        assert_eq!(
            steps_of("renew_ip_lease"),
            [
                step("ipconfig", &["/release"], true),
                step("ipconfig", &["/renew"], false),
                step("ipconfig", &["/flushdns"], true),
            ]
        );
        assert_eq!(
            steps_of("schedule_memory_diagnostic"),
            [step("bcdedit", &["/bootsequence", "{memdiag}"], false)]
        );
        let custom = |id: &str| {
            matches!(
                remediations()
                    .iter()
                    .find(|spec| spec.id == id)
                    .unwrap()
                    .run,
                RunKind::Custom { .. }
            )
        };
        assert!(custom("clear_windows_temp"));
    }

    #[test]
    fn catalog_does_not_shell_out_to_powershell() {
        for spec in remediations() {
            if let RunKind::Steps { steps, .. } = &spec.run {
                for step in *steps {
                    assert_ne!(
                        step.program.to_ascii_lowercase(),
                        "powershell",
                        "{}",
                        spec.id
                    );
                    assert_ne!(
                        step.program.to_ascii_lowercase(),
                        "powershell.exe",
                        "{}",
                        spec.id
                    );
                }
            }
        }
    }

    /// The tier gate is NOT here: it lives in `broker::ActionBroker::authorize`
    /// (see `broker`'s `repair_*` tests). These cover the engine an already
    /// authorized grant reaches.
    #[tokio::test]
    async fn authorized_repair_runs_steps_in_order() {
        let runner = RecordingRunner::default();
        let result = execute_authorized("network_reset", &runner, &CancellationToken::new())
            .await
            .unwrap();
        assert!(result.success);
        assert!(result.requires_restart);
        assert_eq!(
            runner.calls(),
            vec![
                "run:netsh winsock reset".to_string(),
                "run:netsh int ip reset".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn core_services_only_start_currently_eligible_entries() {
        let runner = RecordingRunner {
            eligible: Some(vec!["Spooler"]),
            ..Default::default()
        };
        let result = execute_authorized(
            "start_critical_services",
            &runner,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(result.success);
        assert_eq!(runner.calls(), ["run:sc start Spooler"]);
        assert_eq!(result.actions_taken, ["Started Spooler"]);
        let unavailable = RecordingRunner::default();
        let result = execute_authorized(
            "start_critical_services",
            &unavailable,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(!result.success);
        assert_eq!(unavailable.calls(), [] as [String; 0]);
        let changed = RecordingRunner {
            eligible: Some(vec![]),
            ..Default::default()
        };
        let result = execute_authorized(
            "start_critical_services",
            &changed,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(result.success);
        assert_eq!(changed.calls(), [] as [String; 0]);
    }

    #[tokio::test]
    async fn authorized_auto_safe_runs_its_single_step() {
        let runner = RecordingRunner::default();
        let result = execute_authorized("flush_dns", &runner, &CancellationToken::new())
            .await
            .unwrap();
        assert!(result.success);
        assert_eq!(runner.calls(), vec!["run:ipconfig /flushdns".to_string()]);
    }

    #[tokio::test]
    async fn open_tool_spawns_without_waiting() {
        let runner = RecordingRunner::default();
        let result = execute_authorized("open_task_manager", &runner, &CancellationToken::new())
            .await
            .unwrap();
        assert!(result.success);
        assert_eq!(runner.calls(), vec!["spawn:taskmgr.exe ".to_string()]);
    }

    #[tokio::test]
    async fn device_manager_uses_the_standard_user_control_panel_route() {
        let runner = RecordingRunner::default();
        let result = execute_authorized("open_device_manager", &runner, &CancellationToken::new())
            .await
            .unwrap();
        assert!(result.success);
        assert_eq!(
            runner.calls(),
            vec!["spawn:control.exe /name Microsoft.DeviceManager".to_string()]
        );
    }

    #[tokio::test]
    async fn failing_step_stops_the_sequence_and_reports() {
        let runner = RecordingRunner {
            fail_on: Some("netsh"),
            ..Default::default()
        };
        let result = execute_authorized("network_reset", &runner, &CancellationToken::new())
            .await
            .unwrap();
        assert!(!result.success);
        assert!(result.message.contains("netsh winsock reset"));
        // First step failed (not ignore_failure) => second never ran
        assert_eq!(runner.calls().len(), 1);
    }

    #[tokio::test]
    async fn later_step_failure_reports_partial_result() {
        let runner = RecordingRunner {
            fail_args: Some("int ip reset"),
            ..Default::default()
        };
        let result = execute_authorized("network_reset", &runner, &CancellationToken::new())
            .await
            .unwrap();
        assert!(!result.success);
        assert_eq!(result.completion_status, FixCompletionStatus::Partial);
        assert_eq!(result.steps.len(), 2);
        assert_eq!(result.steps[0].status, RemediationStepStatus::Succeeded);
        assert_eq!(result.steps[1].status, RemediationStepStatus::Failed);
        assert!(result.requires_restart);
    }

    #[test]
    fn prefetch_cleanup_is_not_in_the_catalog() {
        assert!(find("clear_prefetch").is_none());
    }

    #[test]
    fn already_running_service_is_not_a_failed_step() {
        assert!(command_already_satisfied(
            "An instance of the service is already running."
        ));
        let steps = vec![RemediationStepResult {
            action: "Start service".to_string(),
            status: RemediationStepStatus::AlreadySatisfied,
            detail: None,
        }];
        assert_eq!(completion_status(&steps), FixCompletionStatus::Succeeded);
    }

    #[tokio::test]
    async fn unknown_remediation_is_an_error() {
        let runner = RecordingRunner::default();
        assert!(
            execute_authorized("nuke_everything", &runner, &CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(runner.calls(), [] as [std::string::String; 0]);
    }

    #[tokio::test]
    async fn cancelled_execution_never_constructs_a_command() {
        let runner = RecordingRunner::default();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = execute_authorized("flush_dns", &runner, &cancel)
            .await
            .unwrap();
        assert_eq!(result.completion_status, FixCompletionStatus::Cancelled);
        assert_eq!(runner.calls(), [] as [std::string::String; 0]);
    }

    #[test]
    fn only_low_impact_actions_are_batch_eligible() {
        for spec in remediations() {
            if spec.batch_eligible() {
                assert_eq!(spec.tier, RemediationTier::AutoSafe);
                assert!(!spec.admin_required);
                assert!(!spec.requires_restart);
                assert!(!spec.long_running);
            }
            assert_eq!(spec.summary().batch_eligible, spec.batch_eligible());
        }
        assert!(find("flush_dns").unwrap().batch_eligible());
        assert!(!find("sfc_scannow").unwrap().batch_eligible());
    }
}
