//! Compile-time constants shared by the shell: asset payloads, task id
//! unions, layout breakpoints, and the timing budgets the update loop uses.

#![deny(unsafe_code)]

use std::time::Duration;
use wfdiag_native_ai_provider::AIProvider;

pub(crate) const APP_VERSION: &str = env!("WFDIAG_APP_VERSION");

pub(crate) const HISTORY_TREND_SCAN_LIMIT: usize = 10;

pub(crate) const ABOUT_DESCRIPTION: &str = "A native Windows diagnostics tool by WindowsForum.com. Runs hardware, driver, storage, network, security and log diagnostics locally — with optional on-device or cloud AI analysis.";

/// Validation-only entry point (#212): the probe itself lives in
/// `fixtures::knobs` and is compiled out without the `validation` feature, so
/// its flag and destination variable are too.
#[cfg(feature = "validation")]
pub(crate) const VERSION_PROBE_FLAG: &str = "--wfdiag-version-probe";

pub(crate) const ELEVATED_RELAUNCH_FLAG: &str = "--wfdiag-elevated-relaunch";

/// Names this application's single-instance objects.
pub(crate) const INSTANCE_ID: &str = "com.windowsforum.diagnostics";

#[cfg(feature = "validation")]
pub(crate) const VERSION_PROBE_FILE_ENV: &str = "WFDIAG_REACTOR_VERSION_PROBE_FILE";

pub(crate) const APP_BADGE: &[u8] = include_bytes!("../../assets/app-badge.png");

pub(crate) const BOT_AVATAR: &[u8] = include_bytes!("../../assets/chatgpt-bot-avatar.webp");

pub(crate) const ISSUE_SHIELD_LIGHT: &[u8] =
    include_bytes!("../../assets/issue-shield-halved-light.png");

pub(crate) const ISSUE_SHIELD_DARK: &[u8] =
    include_bytes!("../../assets/issue-shield-halved-dark.png");

// The default Quick Scan set is single-sourced in the facade; the Settings
// dialog reads it to show which tasks a customised Quick Scan starts from.
pub(crate) use wfdiag_app::domain::scan::QUICK_SCAN_TASK_IDS;

pub(crate) const PROCESS_PAGE_SIZE: usize =
    wfdiag_native_projection::render::PROCESS_REPEATER_SLOTS;

pub(crate) const PROCESS_FILTER_DEBOUNCE: Duration = Duration::from_millis(180);

/// How often the Processes page re-reads the table while telemetry is live.
///
/// Telemetry itself ticks every second; enumerating processes that often is
/// wasteful, so the page rides every other sample.
pub(crate) const PROCESS_LIVE_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// Below this client width the pages use their narrow arrangement: stacked
/// History and Monitor panes, a two-column metric grid, the trimmed AI
/// runtime pill and full-width filters. The Store shell's container queries
/// fire between 944 and 764 px of window width; one shell-wide value keeps
/// every page switching together.
pub(crate) const SHELL_NARROW_BREAKPOINT: f64 = 940.0;

/// Below this client height optional AI chrome (the suggestion chips) is
/// dropped so the composer stays on screen — the Store shell's
/// `@media (max-height: 650px)` rule.
pub(crate) const SHELL_SHORT_BREAKPOINT: f64 = 650.0;

pub(crate) const DIAGNOSTICS_COMPACT_BREAKPOINT: f64 = 840.0;

/// Below this client width the AI runtime pill keeps only the status dot,
/// the provider name and the gear: the Store shell's
/// `@container content (max-width: 680px)` rule, which with the rail
/// collapsed (always, at or under 1100 px) is 764 px of window width. Kept
/// apart from `SHELL_NARROW_BREAKPOINT` so the 900 px compact captures
/// stay pixel-identical.
pub(crate) const AI_RUNTIME_PILL_COMPACT_BREAKPOINT: f64 = 764.0;

/// The Settings dialog: a section rail (184 px) beside the section's rows, up
/// to 880 px wide, fitted to the client area under the title bar so the
/// Save/Cancel footer is always on screen down to the 720×540 minimum.
pub(crate) const SETTINGS_DIALOG_MAX_WIDTH: f64 = 880.0;

pub(crate) const SETTINGS_DIALOG_MAX_HEIGHT: f64 = 810.0;

/// The shell's title-bar row; modal panels are centred below it.
pub(crate) const SHELL_TITLE_BAR_HEIGHT: f64 = 40.0;

pub(crate) const SETTINGS_DIALOG_MIN_WIDTH: f64 = 360.0;

pub(crate) const SETTINGS_DIALOG_MIN_HEIGHT: f64 = 360.0;

pub(crate) const SETTINGS_DIALOG_HORIZONTAL_MARGIN: f64 = 48.0;

pub(crate) const PROCESS_WIDE_CONTENT_MIN_WIDTH: f64 = 1_012.0;

/// Horizontal space the shell takes from the page: the content panel's right
/// margin (8) and border (2) plus the page gutter on both sides (2 × 20).
pub(crate) const SHELL_CONTENT_HORIZONTAL_CHROME: f64 = 50.0;

/// The navigation rail's width, expanded and collapsed.
pub(crate) const NAV_RAIL_EXPANDED_WIDTH: f64 = 216.0;

pub(crate) const NAV_RAIL_COLLAPSED_WIDTH: f64 = 52.0;

pub(crate) const PROCESS_DETAILS_COLUMN_WIDTH: f64 = 300.0;

/// Everything above and below the AI workspace: title bar 40, status bar 28,
/// panel border 2, page header 52 + 16 gap, page bottom padding 18, plus 4
/// of slack so rounding never shows a page scrollbar.
pub(crate) const AI_WORKSPACE_VERTICAL_CHROME: f64 = 160.0;

pub(crate) const AI_WORKSPACE_MIN_HEIGHT: f64 = 240.0;

pub(crate) const PALETTE_FOCUS_DELAY: Duration = Duration::from_millis(125);

pub(crate) const PALETTE_RESTORE_DELAY: Duration = Duration::from_millis(200);

pub(crate) const SETTINGS_MAX_CONCURRENT_TASKS: u32 = 16;

/// Interval of the DEGRADED instance/lifecycle watch (#207).
///
/// This poll only runs when `RegisterWaitForSingleObject` refused to arm the
/// event-driven path; the healthy build never spins at all. It used to run at
/// 50 ms forever, which burned a wakeup 20×/second for the whole session for
/// no benefit — tray clicks and single-instance activation are not latency
/// critical, so the degraded fallback is a quarter-second and the shell says
/// so once in the status line.
pub(crate) const WINDOW_COMMAND_POLL: Duration = Duration::from_millis(250);

/// How long the shell waits for the engine's workers to stop on exit.
///
/// This is the budget `AppService::shutdown` reaps each worker inside; the
/// tray Exit path must not hang on a worker that will not stop.
pub(crate) const ENGINE_SHUTDOWN_BUDGET: Duration = Duration::from_secs(2);

/// How long an elevated copy waits for this one to let go of the
/// single-instance lock.
pub(crate) const ELEVATED_HANDOFF_WAIT: Duration = Duration::from_secs(30);

// This copy stops its engine before it closes, so even with every worker
// using its whole budget the hand-off must still fit.
const _: () = assert!(
    wfdiag_app::worst_case_shutdown(ENGINE_SHUTDOWN_BUDGET).as_millis()
        < ELEVATED_HANDOFF_WAIT.as_millis()
);
// A launch that finds this copy closing waits for the same teardown.
const _: () = assert!(
    wfdiag_app::worst_case_shutdown(ENGINE_SHUTDOWN_BUDGET).as_millis()
        < crate::platform::instance::CLOSING_HANDOFF_WAIT.as_millis()
);

pub(crate) const WINDOW_HOOK_RETRY_MIN: Duration = Duration::from_millis(100);

pub(crate) const WINDOW_HOOK_RETRY_MAX: Duration = Duration::from_millis(3_200);

const AI_PROVIDER_COUNT: usize = 12 + cfg!(feature = "validation") as usize;

pub(crate) const AI_PROVIDER_LABELS: [&str; AI_PROVIDER_COUNT] = [
    "Auto",
    #[cfg(feature = "validation")]
    "Aion Instruct Preview (developer only)",
    "Windows AI (on device)",
    "Foundry Local (local server)",
    "Ollama (local server)",
    "Custom endpoint",
    "ChatGPT via Codex CLI (subscription)",
    "Claude via Claude Code CLI (subscription)",
    "OpenAI (cloud)",
    "Anthropic Claude (cloud)",
    "Google Gemini (cloud)",
    "DeepSeek (cloud)",
    "ChatGPT plan",
];

pub(crate) const AI_PROVIDER_IDS: [&str; AI_PROVIDER_COUNT] = [
    "auto",
    #[cfg(feature = "validation")]
    "aion_instruct",
    "phi_silica",
    "foundry_local",
    "ollama",
    "custom_openai",
    "codex_cli",
    "claude_code",
    "openai",
    "anthropic",
    "gemini",
    "deepseek",
    "chatgpt",
];

pub(crate) const CODEX_MODEL_IDS: [&str; 3] = ["gpt-5.6-luna", "gpt-5.6-sol", "gpt-5.5"];

pub(crate) const PROVIDER_SETUP_LABELS: [&str; 11] = [
    "Windows AI (on device)",
    "Foundry Local (local server)",
    "Ollama (local server)",
    "ChatGPT via Codex CLI",
    "Claude via Claude Code CLI",
    "OpenAI",
    "Anthropic Claude",
    "Google Gemini",
    "DeepSeek",
    "Custom OpenAI-compatible endpoint",
    "ChatGPT plan (Continue with ChatGPT)",
];

pub(crate) const PROVIDER_SETUP_PROVIDERS: [AIProvider; 11] = [
    AIProvider::PhiSilica,
    AIProvider::FoundryLocal,
    AIProvider::Ollama,
    AIProvider::CodexCli,
    AIProvider::ClaudeCode,
    AIProvider::OpenAI,
    AIProvider::Anthropic,
    AIProvider::Gemini,
    AIProvider::DeepSeek,
    AIProvider::CustomOpenAI,
    AIProvider::ChatGPT,
];
