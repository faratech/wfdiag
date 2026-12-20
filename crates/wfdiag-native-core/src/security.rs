use anyhow::Result;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod image_scan;
pub use image_scan::IMAGE_SCAN_LIMIT;
use image_scan::{ImageScan, MeterReader};

const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

/// Decode Windows command output from OEM code page to UTF-8
///
/// Windows command-line tools (dism, verifier, etc.) output text in the OEM code page,
/// which is typically Windows-1252 or similar on Western systems. This function:
/// 1. First tries to decode as UTF-8 (for modern commands)
/// 2. Falls back to Windows-1252 for OEM code page output
#[cfg(windows)]
#[must_use]
pub fn decode_windows_output(bytes: &[u8]) -> String {
    // UTF-16LE first: sfc.exe (and some other system tools) emit UTF-16,
    // which the UTF-8/1252 paths would garble into interleaved NULs.
    // Heuristic: even length + NULs dominating the odd byte positions.
    if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
        let probe = &bytes[..bytes.len().min(64)];
        let odd_nuls = probe.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
        if odd_nuls > probe.len() / 4 {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            return String::from_utf16_lossy(&units)
                .trim_start_matches('\u{feff}')
                .to_string();
        }
    }
    // Try UTF-8 (modern tools may output UTF-8)
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    // Fall back to Windows-1252 for OEM code page output
    encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned()
}

/// Secure command execution with strict whitelisting
pub struct SecureCommandExecutor {
    allowed_commands: HashMap<String, CommandConfig>,
}

#[derive(Debug, Clone)]
pub struct CommandConfig {
    pub executable: String,
    pub allowed_args: Vec<String>,
    pub max_args: usize,
}

impl Default for SecureCommandExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl SecureCommandExecutor {
    #[must_use]
    pub fn new() -> Self {
        let mut allowed_commands = HashMap::new();

        // System diagnostic commands - read-only operations only
        allowed_commands.insert(
            "dxdiag".to_string(),
            CommandConfig {
                executable: "dxdiag.exe".to_string(),
                allowed_args: vec!["/t".to_string(), "/whql:off".to_string()],
                max_args: 3, // /t <path> /whql:off
            },
        );

        allowed_commands.insert(
            "chkdsk".to_string(),
            CommandConfig {
                executable: "chkdsk.exe".to_string(),
                allowed_args: vec!["C:".to_string()], // Read-only scan of C: drive
                max_args: 1,
            },
        );

        allowed_commands.insert(
            "dism".to_string(),
            CommandConfig {
                executable: "dism.exe".to_string(),
                allowed_args: vec![
                    "/online".to_string(),
                    "/cleanup-image".to_string(),
                    "/checkhealth".to_string(),
                    "/scanhealth".to_string(),
                    // Forces English output so the response parser is
                    // deterministic on localized Windows installations.
                    "/english".to_string(),
                ],
                max_args: 4, // /online /cleanup-image <mode> /english
            },
        );

        allowed_commands.insert(
            "verifier".to_string(),
            CommandConfig {
                executable: "verifier.exe".to_string(),
                allowed_args: vec!["/querysettings".to_string()],
                max_args: 1,
            },
        );

        allowed_commands.insert(
            "powercfg".to_string(),
            CommandConfig {
                executable: "powercfg.exe".to_string(),
                allowed_args: vec!["/batteryreport".to_string(), "/output".to_string()],
                max_args: 3, // /batteryreport /output <path>
            },
        );

        allowed_commands.insert(
            "dsregcmd".to_string(),
            CommandConfig {
                executable: "dsregcmd.exe".to_string(),
                allowed_args: vec!["/status".to_string()],
                max_args: 1,
            },
        );

        allowed_commands.insert(
            "wevtutil".to_string(),
            CommandConfig {
                executable: "wevtutil.exe".to_string(),
                allowed_args: vec![
                    "qe".to_string(),
                    "System".to_string(),
                    "Application".to_string(),
                    "/c:100".to_string(),
                    "/f:text".to_string(),
                ],
                max_args: 4, // qe <log> /c:100 /f:text
            },
        );

        allowed_commands.insert(
            "netstat".to_string(),
            CommandConfig {
                executable: "netstat.exe".to_string(),
                allowed_args: vec!["-an".to_string()],
                max_args: 1,
            },
        );

        allowed_commands.insert(
            "ipconfig".to_string(),
            CommandConfig {
                executable: "ipconfig.exe".to_string(),
                allowed_args: vec!["/all".to_string()],
                max_args: 1,
            },
        );

        allowed_commands.insert(
            "defrag".to_string(),
            CommandConfig {
                executable: "defrag.exe".to_string(),
                allowed_args: vec!["/A".to_string()], // Analysis only, no modifications
                max_args: 2,                          // drive letter and /A flag only
            },
        );

        Self { allowed_commands }
    }

    /// Validate and execute a command with strict security checks
    ///
    /// # Errors
    /// Returns an error when `cmd` is not whitelisted, when `args` exceed the
    /// entry's budget or fail its per-command validation, when the trusted
    /// executable cannot be resolved, or when the child fails or times out.
    pub fn execute_command(&self, cmd: &str, args: &[&str]) -> Result<std::process::Output> {
        let command = self.validated_command(cmd, args)?;
        self.output_with_timeout(command, DEFAULT_COMMAND_TIMEOUT, cmd, None)
    }

    /// Run only the fixed, read-only Windows image scan. The callback
    /// receives tenths of a percent, never any command output.
    ///
    /// # Errors
    /// Returns an error on refusal, cancellation, a stalled meter or timeout.
    pub fn scan_image(
        &self,
        permitted: &dyn Fn() -> bool,
        report: &mut dyn FnMut(u16),
    ) -> Result<std::process::Output> {
        if !permitted() {
            return Err(anyhow::anyhow!("Image scan cancelled."));
        }
        let command = self.validated_command(
            "dism",
            &["/online", "/cleanup-image", "/scanhealth", "/english"],
        )?;
        self.output_with_timeout(
            command,
            IMAGE_SCAN_LIMIT,
            "dism",
            Some(ImageScan { permitted, report }),
        )
    }

    fn validated_command(&self, cmd: &str, args: &[&str]) -> Result<Command> {
        // Check if command is allowed
        let config = self
            .allowed_commands
            .get(cmd)
            .ok_or_else(|| anyhow::anyhow!("Command '{cmd}' not in whitelist"))?;

        // Check argument count
        if args.len() > config.max_args {
            return Err(anyhow::anyhow!(
                "Too many arguments for '{}': {} > {}",
                cmd,
                args.len(),
                config.max_args
            ));
        }

        // Validate each argument against whitelist
        self.validate_arguments(cmd, args, config)?;

        // Build and execute command with security flags
        let mut command = self.create_secure_command(&config.executable)?;
        command.args(args);

        Ok(command)
    }

    fn validate_arguments(&self, cmd: &str, args: &[&str], config: &CommandConfig) -> Result<()> {
        match cmd {
            "dxdiag" => {
                // Only allow /t <temp_path> /whql:off
                if args.len() == 3 && args[0] == "/t" && args[2] == "/whql:off" {
                    self.validate_temp_path(args[1])?;
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("Invalid dxdiag arguments"))
                }
            }
            "powercfg" => {
                // Only allow /batteryreport /output <temp_path>
                if args.len() == 3 && args[0] == "/batteryreport" && args[1] == "/output" {
                    self.validate_temp_path(args[2])?;
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("Invalid powercfg arguments"))
                }
            }
            "dism" => {
                // Only allow the component-store health checks exactly as
                // the diagnostics invoke them: /online /cleanup-image <mode>
                // /english. Anything else (add/package/repair...) is refused.
                if args.len() == 4
                    && args[0] == "/online"
                    && args[1] == "/cleanup-image"
                    && (args[2] == "/checkhealth" || args[2] == "/scanhealth")
                    && args[3] == "/english"
                {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!(
                        "Invalid dism arguments - only read-only health checks allowed"
                    ))
                }
            }
            "wevtutil" => {
                // Only allow querying System or Application logs
                if args.len() == 4
                    && args[0] == "qe"
                    && (args[1] == "System" || args[1] == "Application")
                    && args[2] == "/c:100"
                    && args[3] == "/f:text"
                {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("Invalid wevtutil arguments"))
                }
            }
            "ipconfig" => {
                // Only allow /all flag
                if args.len() == 1 && args[0] == "/all" {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("Invalid ipconfig arguments"))
                }
            }
            "defrag" => {
                // Only allow drive letter and /A flag (analysis only)
                if args.len() == 2 && args[1] == "/A" {
                    self.validate_drive_letter(args[0])?;
                    Ok(())
                } else {
                    Err(anyhow::anyhow!(
                        "Invalid defrag arguments - only analysis mode allowed"
                    ))
                }
            }
            _ => {
                // For other commands, just check args are in allowed list
                for arg in args {
                    if !config.allowed_args.contains(&arg.to_string())
                        && !self.is_safe_argument(cmd, arg)
                    {
                        return Err(anyhow::anyhow!("Argument '{arg}' not allowed for '{cmd}'"));
                    }
                }
                Ok(())
            }
        }
    }

    #[allow(clippy::unused_self)]
    fn validate_temp_path(&self, path: &str) -> Result<()> {
        // Ensure path is in temp directory and has safe filename
        let temp_dir = std::env::temp_dir();
        // canonicalize() returns a VERBATIM (\\?\C:\...) path on Windows, so
        // BOTH sides must be canonicalized — comparing against the plain
        // temp_dir could never match an existing file's canonical form.
        let temp_dir_canonical = temp_dir.canonicalize().unwrap_or(temp_dir.clone());
        let path_buf = std::path::PathBuf::from(path);

        // A dangling symlink looks absent to exists()/canonicalize(), so
        // resolve a present symlink final component via symlink_metadata.
        let resolved: Option<PathBuf> = match fs::symlink_metadata(&path_buf) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                if let Ok(canonical) = path_buf.canonicalize() {
                    Some(canonical)
                } else {
                    Some(resolve_dangling_symlink(&path_buf)?)
                }
            }
            Ok(_) => path_buf.canonicalize().ok(),
            Err(_) => None,
        };

        // Check if path is in temp directory
        if let Some(canonical_path) = resolved {
            if !canonical_path.starts_with(&temp_dir_canonical) {
                return Err(anyhow::anyhow!("Path must be in temp directory"));
            }
        } else {
            // For non-existent files, check parent directory
            let Some(parent) = path_buf.parent() else {
                return Err(anyhow::anyhow!("Path must be in temp directory"));
            };
            let parent_in_temp = parent == temp_dir
                || parent
                    .canonicalize()
                    .is_ok_and(|canonical| canonical.starts_with(&temp_dir_canonical));
            if !parent_in_temp {
                return Err(anyhow::anyhow!("Path must be in temp directory"));
            }
        }

        // Check filename starts with safe prefix
        let Some(filename) = path_buf.file_name().and_then(|f| f.to_str()) else {
            return Err(anyhow::anyhow!("Temp path must include a valid filename"));
        };
        if !filename.starts_with("wfdiag_") {
            return Err(anyhow::anyhow!("Temp filename must start with 'wfdiag_'"));
        }

        Ok(())
    }

    #[allow(clippy::unused_self)]
    fn validate_drive_letter(&self, drive: &str) -> Result<()> {
        // Validate drive letter format (A: through Z:)
        if drive.len() != 2 {
            return Err(anyhow::anyhow!("Drive letter must be in format 'X:'"));
        }

        let chars: Vec<char> = drive.chars().collect();
        if chars.len() != 2 || chars[1] != ':' {
            return Err(anyhow::anyhow!("Drive letter must be in format 'X:'"));
        }

        let letter = chars[0].to_ascii_uppercase();
        if !letter.is_ascii_alphabetic() || !letter.is_ascii_uppercase() {
            return Err(anyhow::anyhow!("Drive letter must be A-Z"));
        }

        Ok(())
    }

    #[allow(clippy::unused_self)]
    fn is_safe_argument(&self, cmd: &str, arg: &str) -> bool {
        // Scoped per command: an argument safe for one command must not
        // become acceptable for every other fallback command.
        match cmd {
            "chkdsk" => arg == "C:",
            "verifier" => arg == "/querysettings",
            "dsregcmd" => arg == "/status",
            "netstat" => arg == "-an",
            _ => false,
        }
    }

    /// Build a [`Command`] for a trusted, fully-resolved Windows executable.
    ///
    /// # Errors
    /// Returns an error when `executable` contains a path separator or cannot
    /// be found in the trusted OS location.
    // The allowlist lives on the type, not in per-call state; keeping these
    // helpers as methods preserves the shipping call sites unchanged.
    #[allow(clippy::unused_self)]
    pub(crate) fn create_secure_command(&self, executable: &str) -> Result<Command> {
        let program = trusted_system_program(executable)?;
        #[cfg(windows)]
        let mut cmd = Command::new(program);
        #[cfg(not(windows))]
        let cmd = Command::new(program);

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        Ok(cmd)
    }

    #[allow(clippy::unused_self)]
    fn output_with_timeout(
        &self,
        mut command: Command,
        timeout: Duration,
        label: &str,
        mut scan: Option<ImageScan<'_>>,
    ) -> Result<std::process::Output> {
        let temp_files = TempOutputFiles {
            stdout_path: unique_output_path(label, "stdout"),
            stderr_path: unique_output_path(label, "stderr"),
        };
        let stdout_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_files.stdout_path)?;
        let stderr_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_files.stderr_path)?;

        let reader = scan
            .as_ref()
            .and_then(|_| fs::File::open(&temp_files.stdout_path).ok());
        command.stdout(Stdio::from(stdout_file));
        command.stderr(Stdio::from(stderr_file));

        let mut child = command
            .spawn()
            .map_err(|e| anyhow::anyhow!("Failed to execute command '{label}': {e}"))?;
        // Release the parent's copies of the redirected handles before cleanup.
        drop(command);
        let started = Instant::now();
        let deadline = started + timeout;
        let mut meter = MeterReader::new(reader, started);

        loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| anyhow::anyhow!("Failed while waiting for '{label}': {e}"))?
            {
                let stdout = fs::read(&temp_files.stdout_path).unwrap_or_default();
                let stderr = fs::read(&temp_files.stderr_path).unwrap_or_default();
                return Ok(std::process::Output {
                    status,
                    stdout,
                    stderr,
                });
            }

            let now = Instant::now();
            let cancelled = scan.as_ref().is_some_and(|watch| !(watch.permitted)());
            let stalled = scan
                .as_mut()
                .is_some_and(|watch| meter.stalled(now, watch.report));
            if cancelled || stalled || now >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                if cancelled {
                    return Err(anyhow::anyhow!("Image scan cancelled."));
                }
                if stalled {
                    return Err(anyhow::anyhow!(
                        "The Windows image scan timed out after {} seconds without reported progress. Retry the deep check on its own.",
                        DEFAULT_COMMAND_TIMEOUT.as_secs()
                    ));
                }
                return Err(anyhow::anyhow!(
                    "Command '{}' timed out after {} second(s)",
                    label,
                    timeout.as_secs()
                ));
            }

            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_dangling_symlink(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..16 {
        let target = fs::read_link(&current)?;
        let parent = current
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Symlink has no parent"))?;
        let canonical_parent = parent.canonicalize()?;
        let joined = if target.is_absolute() {
            target
        } else {
            canonical_parent.join(target)
        };
        let normalized = normalize_lexically(&joined);
        if let Ok(metadata) = fs::symlink_metadata(&normalized)
            && metadata.file_type().is_symlink()
        {
            if let Ok(canonical) = normalized.canonicalize() {
                return Ok(canonical);
            }
            current = normalized;
            continue;
        }
        return Ok(normalized);
    }
    Err(anyhow::anyhow!("Too many levels of symbolic links"))
}

struct TempOutputFiles {
    stdout_path: PathBuf,
    stderr_path: PathBuf,
}

impl Drop for TempOutputFiles {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.stdout_path);
        let _ = fs::remove_file(&self.stderr_path);
    }
}

fn unique_output_path(label: &str, stream: &str) -> PathBuf {
    static OUTPUT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let safe_label: String = label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = OUTPUT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "wfdiag_{}_{nonce}_{seq}_{safe_label}_{stream}.tmp",
        std::process::id(),
    ))
}

/// `%SystemRoot%\Temp`: the machine-wide temp directory the
/// `clear_windows_temp` remediation empties (the user temp is
/// `std::env::temp_dir()`). Non-Windows dev hosts get the process temp dir.
#[must_use]
pub fn windows_temp_dir() -> PathBuf {
    #[cfg(windows)]
    {
        windows_root().join("Temp")
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir()
    }
}

/// The Program Files folder, from the OS. The environment is never read: a
/// same-user `ProgramFiles` override would redirect an elevated launch.
#[cfg(windows)]
fn program_files() -> PathBuf {
    crate::system_dirs::program_files_directory()
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

/// Absolute Windows installation directory used for system file lookups.
#[cfg(windows)]
#[must_use]
pub fn windows_root() -> PathBuf {
    // From the OS, never from `SystemRoot`/`WINDIR`: those are ordinary
    // environment variables that code running as the same user can set, and
    // every trusted program path starts here.
    crate::system_dirs::windows_directory().unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

#[cfg(windows)]
fn with_exe_extension(program: &str) -> String {
    if program.to_ascii_lowercase().ends_with(".exe") {
        program.to_string()
    } else {
        format!("{program}.exe")
    }
}

/// Resolve a fixed Windows executable to a trusted OS location. This avoids
/// launching elevated diagnostics or remediations through the current directory
/// or PATH search order.
///
/// Every name resolves under `%SystemRoot%\System32`, except the two
/// components Windows installs elsewhere: `explorer.exe` (the Windows root)
/// and Microsoft Defender's `MpCmdRun.exe` (`%ProgramFiles%\Windows Defender`,
/// a stub that forwards to the current platform version).
///
/// # Errors
/// Returns an error when `program` carries a path separator or is absolute,
/// or (on Windows) when the resolved trusted path does not exist.
// The non-Windows build resolves every name to itself, so `Result` looks
// redundant there; the Windows build — the only one that ships — really can
// fail, and callers are shared.
#[cfg_attr(not(windows), allow(clippy::unnecessary_wraps))]
pub fn trusted_system_program(program: &str) -> Result<PathBuf> {
    if program.contains('\\') || program.contains('/') || Path::new(program).is_absolute() {
        return Err(anyhow::anyhow!(
            "Trusted command names must not include paths: {program}"
        ));
    }

    #[cfg(windows)]
    {
        let root = windows_root();
        let lower = program.to_ascii_lowercase();
        let path = match lower.as_str() {
            "explorer" | "explorer.exe" => root.join("explorer.exe"),
            "mpcmdrun" | "mpcmdrun.exe" => program_files()
                .join("Windows Defender")
                .join("MpCmdRun.exe"),
            _ => root.join("System32").join(with_exe_extension(program)),
        };
        if path.exists() {
            Ok(path)
        } else {
            Err(anyhow::anyhow!(
                "Trusted Windows command not found: {}",
                path.display()
            ))
        }
    }

    #[cfg(not(windows))]
    {
        Ok(PathBuf::from(program))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(windows)]
    fn decode_handles_utf16le_sfc_output() {
        use super::decode_windows_output;
        let text = "Windows Resource Protection did not find any integrity violations.";
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode_windows_output(&utf16), text);
        // Plain UTF-8 still passes through unchanged
        assert_eq!(decode_windows_output(b"plain ascii"), "plain ascii");
    }

    use super::*;

    #[test]
    #[cfg(windows)]
    fn trusted_folders_come_from_the_os_and_hold_real_programs() {
        // Asked of the OS, not of SystemRoot/WINDIR/ProgramFiles: those
        // environment variables can be set by code running as the user.
        let root = windows_root();
        assert!(root.is_absolute());
        assert!(root.join("System32").join("cmd.exe").exists(), "{root:?}");
        assert!(trusted_system_program("cmd").unwrap().starts_with(&root));
        assert!(program_files().is_absolute());
    }

    #[test]
    #[cfg(windows)]
    fn trusted_folders_ignore_the_environment() {
        // A same-user override of SystemRoot, WINDIR or ProgramFiles must not
        // move a trusted program. The probe runs in a child process, because
        // the environment of a running test cannot be changed safely.
        const PROBE: &str = "WFDIAG_TRUSTED_FOLDER_PROBE";
        if std::env::var_os(PROBE).is_some() {
            let root = windows_root();
            assert!(
                !root.starts_with(r"C:\wfdiag-planted"),
                "windows_root() followed the environment: {root:?}"
            );
            assert!(!program_files().starts_with(r"C:\wfdiag-planted"));
            assert!(trusted_system_program("cmd").unwrap().starts_with(&root));
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "security::tests::trusted_folders_ignore_the_environment",
                "--nocapture",
            ])
            .env(PROBE, "1")
            .env("SystemRoot", r"C:\wfdiag-planted\windows")
            .env("WINDIR", r"C:\wfdiag-planted\windows")
            .env("ProgramFiles", r"C:\wfdiag-planted\programs")
            .status()
            .unwrap();
        assert!(status.success(), "the probe saw a planted folder");
    }

    #[test]
    fn test_command_whitelist() {
        let executor = SecureCommandExecutor::new();

        // Should allow whitelisted commands
        assert!(executor.allowed_commands.contains_key("dxdiag"));

        // Should reject non-whitelisted commands
        assert!(!executor.allowed_commands.contains_key("cmd"));
        assert!(!executor.allowed_commands.contains_key("notepad"));
        assert!(!executor.allowed_commands.contains_key("powershell"));
        assert!(!executor.allowed_commands.contains_key("wmic"));
    }

    #[test]
    fn dism_accepts_exactly_the_health_check_invocations() {
        let executor = SecureCommandExecutor::new();
        let config = &executor.allowed_commands["dism"];

        // The exact shapes both diagnostics call sites use must validate.
        for mode in ["/checkhealth", "/scanhealth"] {
            let args = ["/online", "/cleanup-image", mode, "/english"];
            assert!(args.len() <= config.max_args, "{mode}: arg budget");
            executor
                .validate_arguments("dism", &args, config)
                .expect("health-check invocation must be allowed");
        }

        // Everything else is refused — including the 3-arg legacy shape,
        // repair modes and reordered flags.
        for bad in [
            vec!["/online", "/cleanup-image", "/checkhealth"],
            vec!["/online", "/cleanup-image", "/restorehealth", "/english"],
            vec!["/online", "/get-packages", "/english"],
            vec!["/cleanup-image", "/online", "/checkhealth", "/english"],
            vec!["/online", "/cleanup-image", "/analyzecomponentstore"],
        ] {
            let refs: Vec<&str> = bad.clone();
            assert!(
                executor.validate_arguments("dism", &refs, config).is_err(),
                "must refuse {refs:?}"
            );
        }
    }

    #[test]
    fn validate_temp_path_accepts_existing_temp_files() {
        let executor = SecureCommandExecutor::new();
        let dir = std::env::temp_dir().join("wfdiag_validate_temp_test");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("wfdiag_probe.html");
        std::fs::write(&file, b"probe").unwrap();

        // An EXISTING file inside %TEMP% must pass containment. Its
        // canonical form carries the verbatim \\?\ prefix on Windows, which
        // never prefix-matched the plain temp dir before the fix.
        assert!(executor.validate_temp_path(file.to_str().unwrap()).is_ok());
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);

        // Outside temp stays rejected (nonexistent path → parent check).
        assert!(
            executor
                .validate_temp_path("C:\\Windows\\wfdiag_evil.html")
                .is_err()
        );
    }

    #[test]
    fn fallback_arguments_are_scoped_per_command() {
        let executor = SecureCommandExecutor::new();
        let cases: [(&str, &str); 4] = [
            ("chkdsk", "C:"),
            ("verifier", "/querysettings"),
            ("dsregcmd", "/status"),
            ("netstat", "-an"),
        ];
        for (cmd, good) in cases {
            let config = &executor.allowed_commands[cmd];
            assert!(
                executor.validate_arguments(cmd, &[good], config).is_ok(),
                "{cmd} must accept {good}"
            );
            for (_, other) in cases {
                if other != good {
                    let config = &executor.allowed_commands[cmd];
                    assert!(
                        executor.validate_arguments(cmd, &[other], config).is_err(),
                        "{cmd} must reject other command's argument {other}"
                    );
                }
            }
            // Global-union leak: /all belongs to ipconfig only.
            let config = &executor.allowed_commands[cmd];
            assert!(
                executor.validate_arguments(cmd, &["/all"], config).is_err(),
                "{cmd} must reject /all"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn validate_temp_path_rejects_dangling_symlink_to_outside() {
        use std::os::unix::fs::symlink;
        let executor = SecureCommandExecutor::new();
        let dir = std::env::temp_dir().join(format!(
            "wfdiag_validate_temp_dangling_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("wfdiag_link.html");
        // Dangling absolute target outside temp.
        symlink("/wfdiag-outside-target/wfdiag_evil.html", &link).unwrap();
        assert!(
            executor.validate_temp_path(link.to_str().unwrap()).is_err(),
            "dangling symlink to outside temp must be rejected"
        );
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn temp_output_files_remove_existing_paths_on_drop() {
        let paths = TempOutputFiles {
            stdout_path: unique_output_path("cleanup_test", "stdout"),
            stderr_path: unique_output_path("cleanup_test", "stderr"),
        };
        std::fs::write(&paths.stdout_path, b"stdout").unwrap();
        std::fs::write(&paths.stderr_path, b"stderr").unwrap();
        let stdout_path = paths.stdout_path.clone();
        let stderr_path = paths.stderr_path.clone();

        drop(paths);

        assert!(!stdout_path.exists());
        assert!(!stderr_path.exists());
    }
}
