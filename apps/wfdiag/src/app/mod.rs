//! The root component: one dispatcher, one engine, one snapshot.
//!
//! # One engine, one snapshot
//!
//! This shell owns exactly one [`AppService`]. Every diagnostic scan, issue
//! projection, history query, provider probe, settings write, export render,
//! chat turn, report, analysis, fix plan, remediation, model catalog and
//! subscription operation is an [`AppCommand`] dispatched into it, and every
//! answer arrives as an [`AppEvent`] drained from it. The seventeen worker
//! runtimes, their receivers, their wait tasks, their request-id counters and
//! their per-domain staleness guards are gone: the facade owns all of them and
//! guarantees that an event a host receives is already current.
//!
//! # One screen, one struct
//!
//! [`WfdiagShell`] holds no page's state. Each screen and each dialog owns a
//! struct of its own, its own message enum, and its own `update` /
//! `on_app_event` / `view`; this component is the dispatcher that hands one
//! message to the owner named by its [`Message`] variant and then performs the
//! [`crate::app::screen::Effect`]s that owner asked for. Screens read the
//! chrome through [`crate::app::screen::ScreenCx`] and
//! [`crate::app::screen::ShellEnv`] and can never write it, which is what
//! keeps `update` a `match` and `view` chrome plus one `match page`.
//!
//! Everything a screen renders is refreshed from [`AppSnapshot`] after every
//! drain (`sync_from_snapshot`); its `on_app_event` only adds the status text
//! and the UI reactions (focus, notifications, navigation) that a read model
//! cannot express.

#![deny(unsafe_code)]

pub(crate) mod bootstrap;
pub(crate) mod chrome;
pub(crate) mod consts;
pub(crate) mod message;
pub(crate) mod native_msg;
pub(crate) mod native_route;
pub(crate) mod navigation;
pub(crate) mod orchestration;
pub(crate) mod policy;
pub(crate) mod screen;
pub(crate) mod shell;
pub(crate) mod shell_msg;
pub(crate) mod shell_route;
pub(crate) mod state;
pub(crate) mod tasks;

use crate::app::bootstrap::{EngineBoot, start_application_service};
use crate::app::consts::WINDOW_COMMAND_POLL;
use crate::app::message::Message;
use crate::app::policy::{
    configured_provider_setup_index, diagnostics_uses_compact_layout, effective_window_theme,
    load_live_test_settings, navigation_rail_forced_collapsed, page_host_scrolls,
    pending_system_info, shell_uses_narrow_layout, window_theme_from_setting,
};
use crate::app::screen::{ScanEnv, ShellEnv};
use crate::app::shell::ShellState;
use crate::app::shell_msg::ShellMsg;
use crate::app::state::{AiMode, Page};
use crate::app::tasks::spawn_instance_watch;
use crate::dialogs::about::state::AboutDialog;
use crate::dialogs::action_review::state::ActionReviewDialog;
use crate::dialogs::export::state::ExportState;
use crate::dialogs::notice::state::NoticeDialog;
use crate::dialogs::palette::state::PaletteDialog;
use crate::dialogs::settings::state::SettingsDialog;
use crate::dialogs::shortcuts_help::state::ShortcutHelpDialog;
use crate::dialogs::update_notice::state::UpdateNoticeDialog;
#[cfg(feature = "validation")]
use crate::fixtures;
use crate::fixtures::knobs::{
    fixture_mode, initial_page_override, initial_window_height, initial_window_width,
    live_test_fixture_from_env, settings_dialog_open_override, startup_theme_setting, visual_state,
};
use crate::fixtures::visual::{LiveTestFixture, VisualState};
#[cfg(feature = "validation")]
use crate::fixtures::visual::{fixture_258_system_info, remediation_partial_visual_run};
use crate::platform::{instance, notifications, ui_wake, window};
use crate::screens::ai::state::AiScreen;
use crate::screens::diagnostics::state::DiagnosticsScreen;
use crate::screens::history::state::HistoryScreen;
use crate::screens::issues::state::IssuesScreen;
use crate::screens::monitor::state::MonitorScreen;
use crate::screens::processes::state::ProcessesScreen;
use crate::widgets::palette_colors::Palette;
use std::sync::Arc;
use wfdiag_app::{AppCommand, AppEventReceiver, AppService, UiWakeHandler};
use wfdiag_native_ai_provider::AIProvider;
use wfdiag_native_diagnostics::{DiagnosticOutput, ScanKind};
use wfdiag_native_settings::AppSettings;
use wfdiag_ui_core::DiagnosticTaskResult;
use windows_reactor::*;

/// Everything the shell renders, plus the one engine handle it drives.
// Independent presentational facts, each read by a different surface. There is
// no state machine here to merge them into: the state machines all moved into
// `wfdiag-app`.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct WfdiagShell {
    pub(crate) navigator: navigation::Navigator,
    /// The one application service. `None` only in the deterministic visual
    /// and fixture modes, which must never start a worker or touch the system.
    pub(crate) app: Option<AppService>,
    /// The engine's event stream, drained on every coalesced wake.
    pub(crate) app_events: Option<AppEventReceiver>,

    /// The chrome's own view state: page, theme, window, host identity and
    /// the status line. Screens read it and never write it.
    pub(crate) shell: ShellState,

    // ---- About and the update notice ----------------------------------
    pub(crate) about: AboutDialog,
    pub(crate) update_notice: UpdateNoticeDialog,
    /// The transient outcome notice (export saved, fix applied, …).
    pub(crate) notice: NoticeDialog,

    // ---- Settings dialog ----------------------------------------------
    pub(crate) settings: SettingsDialog,

    // ---- diagnostics ---------------------------------------------------
    pub(crate) diagnostics: DiagnosticsScreen,

    // ---- issues and remediation ----------------------------------------
    pub(crate) issues: IssuesScreen,
    pub(crate) action_review: ActionReviewDialog,

    // ---- live monitoring and processes ---------------------------------
    pub(crate) monitor: MonitorScreen,
    pub(crate) processes: ProcessesScreen,

    // ---- scan history ---------------------------------------------------
    pub(crate) history: HistoryScreen,

    // ---- AI ------------------------------------------------------------
    pub(crate) ai: AiScreen,

    // ---- export ---------------------------------------------------------
    pub(crate) export: ExportState,

    // ---- palette, shortcuts, window integration --------------------------
    pub(crate) palette: PaletteDialog,
    pub(crate) shortcuts: ShortcutHelpDialog,
}

impl Component for WfdiagShell {
    type Message = Message;
    type Input = ();

    fn create(_input: &(), context: &ComponentContext<Self>) -> Self {
        // Before any control exists: styles read this resource once, when
        // they are applied. A refusal keeps WinUI's 4 px corners.
        let _ = crate::platform::focus::apply_control_corner_radius(
            crate::widgets::typography::CONTROL_RADIUS,
        );
        // Producers wake the native window, whose UI-thread callback enqueues
        // one lightweight drain message. The process hook is single-assignment
        // while the local sender may be replaced if Reactor remounts a scope.
        let _ = ui_wake::install(|| {
            let _ = window::post_ui_wake();
        });
        let ui_sender = context.sender();
        window::set_ui_wake_handler(move || {
            let _ = ui_sender.send(Message::NativeSignalReady);
        });

        // Every knob below resolves to its production default with no
        // environment access unless the `validation` feature is on (#186).
        let visual_state = visual_state();
        let live_test_fixture = live_test_fixture_from_env();
        let (default_width, default_height) = visual_state.default_size();
        let width = initial_window_width(default_width);
        let height = initial_window_height(default_height);
        let initial_page = initial_page_override().unwrap_or_else(|| visual_state.default_page());
        let fixture_mode = fixture_mode();
        let diagnostic_results = if visual_state.has_scan()
            || live_test_fixture.is_some_and(LiveTestFixture::injects_scan)
            || (fixture_mode && !initial_page.consumes_live_telemetry())
        {
            vec![DiagnosticTaskResult::new(
                "visual-fixture",
                "computer_system",
                Arc::new(DiagnosticOutput {
                    success: true,
                    output: "Visual fixture; real results arrive through UiEvent::DiagnosticResult"
                        .to_string(),
                    error: None,
                    duration_ms: 29,
                }),
            )]
        } else {
            Vec::new()
        };
        let mut status = if diagnostic_results.is_empty() {
            "Ready — no scan data".to_string()
        } else {
            "17 collected · 0 errors".to_string()
        };
        let deterministic_visual = fixture_mode
            || visual_state != VisualState::Live
            || live_test_fixture.is_some_and(LiveTestFixture::injects_scan);

        // One engine, started once. The fixture modes deliberately keep
        // `app: None`, which is what makes a screenshot capture incapable of
        // touching WMI, the registry, the network, or the user's settings.
        let (app, app_events) = if deterministic_visual {
            (None, None)
        } else {
            #[cfg(feature = "validation")]
            let started = if live_test_fixture == Some(LiveTestFixture::AccessReview) {
                bootstrap::start_access_review()
            } else if let Some(LiveTestFixture::StorageReview(scenario)) = live_test_fixture {
                bootstrap::start_storage_review(scenario)
            } else if live_test_fixture == Some(LiveTestFixture::DeviceManager) {
                AppService::start(
                    wfdiag_app::AppConfig::default(),
                    wfdiag_app::ports::mock::device_review_ports(),
                )
                .map_err(|e| e.to_string())
            } else {
                start_application_service(true)
            };
            #[cfg(not(feature = "validation"))]
            let started = start_application_service(true);
            match started {
                Ok((service, events)) => {
                    events.set_wake_handler(UiWakeHandler::new(ui_wake::notify));
                    // While the engine runs, closing the window is the
                    // shell's job (`close_for_real`), and a session that ends
                    // without a close still waits for queued History writes.
                    crate::platform::window::set_shell_closes(true);
                    let flush = service.exit_flush();
                    crate::platform::window::set_exit_flush(Some(Box::new(move || {
                        let _ = flush.run(crate::app::consts::ENGINE_SHUTDOWN_BUDGET);
                    })));
                    (Some(service), Some(events))
                }
                Err(error) => {
                    status = format!("The diagnostic engine could not start · {error}");
                    (None, None)
                }
            }
        };

        // #200: the persisted theme is loaded synchronously inside
        // `AppService::start`, so the very first frame paints in the user's
        // theme instead of flashing the hard-coded Dark default.
        let engine = EngineBoot::capture(app.as_ref());
        let mut settings_defaults = engine.settings.clone();
        if deterministic_visual {
            // Preserve the Store 2.5.8 screenshot fixtures. These two visible
            // controls intentionally differ from the shipping persistence
            // defaults and must never leak into a live settings file.
            settings_defaults = AppSettings::default();
            settings_defaults.network_grounding_enabled = true;
            settings_defaults.codex_model = Some("gpt-5.6-luna".to_string());
        }
        let export_fixture = live_test_fixture == Some(LiveTestFixture::ExportFallback);
        if export_fixture {
            match load_live_test_settings() {
                Ok(settings) => settings_defaults = settings,
                Err(error) => {
                    status = format!("Validation fixture settings unavailable · {error}");
                }
            }
        }
        let settings_error = engine.settings_error.clone();
        if let Some(error) = settings_error.as_deref() {
            status = format!("Settings could not be loaded · {error}");
        }

        let diagnostic_catalog = engine.catalog.clone();
        let issue_maintenance = engine.maintenance.clone();
        let has_fixture_scan = !diagnostic_results.is_empty();
        #[cfg(feature = "validation")]
        let issues = if deterministic_visual && has_fixture_scan {
            fixtures::fixture_258_issues()
        } else {
            engine.issues.clone()
        };
        // A shipping build's knobs are compile-time `Live`/`None`/`false`, so
        // the fixture issues could never be selected.
        #[cfg(not(feature = "validation"))]
        let issues = engine.issues.clone();

        // Remediation previews and run history survive a process restart; the
        // engine rehydrates them at start, so adopt them for the first frame.
        #[cfg(feature = "validation")]
        let (action_active_run, action_run_history, action_review) =
            if visual_state == VisualState::RemediationPartial {
                (None, vec![remediation_partial_visual_run()], None)
            } else {
                (
                    engine.active_run.clone(),
                    engine.run_history.clone(),
                    engine.review.clone(),
                )
            };
        #[cfg(not(feature = "validation"))]
        let (action_active_run, action_run_history, action_review) = (
            engine.active_run.clone(),
            engine.run_history.clone(),
            engine.review.clone(),
        );
        let action_expanded_runs = action_active_run
            .iter()
            .chain(
                action_run_history
                    .iter()
                    .filter(|_| visual_state == VisualState::RemediationPartial),
            )
            .map(|run| run.run_id.clone())
            .collect();

        #[cfg(feature = "validation")]
        let initial_system_info = if deterministic_visual {
            fixture_258_system_info()
        } else {
            engine
                .system_info
                .clone()
                .unwrap_or_else(pending_system_info)
        };
        #[cfg(not(feature = "validation"))]
        let initial_system_info = engine
            .system_info
            .clone()
            .unwrap_or_else(pending_system_info);
        let is_admin = initial_system_info.is_admin;

        let window_lifecycle_revision = window::lifecycle_snapshot().revision;
        let instance_wait = if deterministic_visual || instance::activation_wake_registered() {
            None
        } else {
            Some(spawn_instance_watch(context, window_lifecycle_revision))
        };
        // #207: a live watch here means the kernel wait registration was
        // refused and tray/activation delivery is polling instead. Say so from
        // the first frame rather than only after the first re-arm; the same
        // latch keeps `arm_instance_watch` from repeating it.
        let degraded_instance_watch = instance_wait.is_some();
        if degraded_instance_watch {
            status = format!(
                "Tray and single-instance events are polling every {} ms · Windows refused the \
                 event-driven registration",
                WINDOW_COMMAND_POLL.as_millis()
            );
        }

        let settings_open =
            visual_state == VisualState::SettingsBottom || settings_dialog_open_override();
        // Validation knob: WFDIAG_REACTOR_THEME=light|dark|system selects
        // the startup theme. Without the `validation` feature this is always
        // the empty override, which falls through to the persisted setting
        // the engine already loaded (#186, #200).
        let theme_override = startup_theme_setting();
        let initial_theme = if theme_override.is_empty() {
            window_theme_from_setting(&settings_defaults.theme)
        } else {
            window_theme_from_setting(&theme_override)
        };
        let initial_color_scheme = if initial_theme == WindowTheme::Light {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        };
        let initial_provider_setup_index = configured_provider_setup_index(&settings_defaults);

        let mut component = Self {
            navigator: navigation::Navigator::default(),
            app,
            app_events,
            shell: ShellState {
                accessibility: crate::platform::accessibility::read(),
                // The assistant is a panel: a start on its old page opens
                // the panel over PC health.
                page: if initial_page == Page::Ai {
                    Page::Diagnostics
                } else {
                    initial_page
                },
                assistant_open: initial_page == Page::Ai,
                live_test_fixture,
                theme: initial_theme,
                effective_color_scheme: initial_color_scheme,
                window_size: WindowSize { width, height },
                requested_client_width: width,
                requested_client_height: height,
                pane_open: !settings_defaults.nav_rail_collapsed,
                deterministic_visual,
                visual_state,
                status,
                notification_failure_reported: false,
                degraded_instance_watch_reported: degraded_instance_watch,
                settings: settings_defaults.clone(),
                system_info: initial_system_info,
                architecture: engine.architecture.clone(),
                system_error: engine.system_error.clone(),
                is_admin,
                window_hook_installed: false,
                window_hook_retry_failures: 0,
                window_hook_retry_task: None,
                window_lifecycle_revision,
                window_usable: true,
                telemetry_requested: initial_page.consumes_live_telemetry(),
                instance_wait,
            },
            about: AboutDialog::default(),
            update_notice: UpdateNoticeDialog::default(),
            notice: NoticeDialog::default(),
            settings: {
                let mut dialog = SettingsDialog::new(
                    settings_defaults,
                    settings_open,
                    initial_provider_setup_index,
                );
                dialog.error = settings_error;
                dialog
            },
            diagnostics: DiagnosticsScreen {
                results: diagnostic_results,
                catalog: diagnostic_catalog,
                scan_kind: has_fixture_scan.then_some(ScanKind::Quick),
                duration_ms: if has_fixture_scan { 2_300 } else { 0 },
                total: if has_fixture_scan { 17 } else { 0 },
                completed: if has_fixture_scan { 17 } else { 0 },
                ..DiagnosticsScreen::default()
            },
            issues: IssuesScreen {
                issues,
                maintenance: issue_maintenance,
                projected_session_id: has_fixture_scan
                    .then(|| "visual-fixture".to_string())
                    .or_else(|| engine.session_id.clone()),
                active_run: action_active_run,
                run_history: action_run_history,
                expanded_runs: action_expanded_runs,
                ..IssuesScreen::default()
            },
            action_review: ActionReviewDialog {
                review: action_review,
                ..ActionReviewDialog::default()
            },
            monitor: MonitorScreen::new(visual_state, fixture_mode),
            processes: ProcessesScreen::default(),
            history: HistoryScreen::default(),
            ai: AiScreen::default(),
            export: ExportState::default(),
            palette: PaletteDialog::default(),
            shortcuts: ShortcutHelpDialog::default(),
        };

        // The startup-scan gate now lives in the engine: `Start` arms it, and
        // the scan runs once settings and host identity have both settled.
        #[cfg(feature = "validation")]
        if visual_state == VisualState::ScanReview {
            fixtures::issues::load_scan_review(&mut component);
        }
        #[cfg(feature = "validation")]
        if matches!(live_test_fixture, Some(LiveTestFixture::StorageReview(_))) {
            // This closed fixture has no native monitor. Reuse the timed
            // replay to verify that selecting a volume cannot move the pin.
            component.monitor = MonitorScreen::new(VisualState::Live, true);
        }
        component.dispatch(AppCommand::Start {
            startup_scan: component.shell.settings.scan_on_startup,
        });
        window::set_close_to_tray(component.shell.settings.close_to_tray);
        // Keep the collector warm but idle until a live surface consumes it.
        if !initial_page.consumes_live_telemetry() {
            component.dispatch(AppCommand::SetMonitorDemand { active: false });
            component.monitor.paused = true;
        }
        #[cfg(feature = "validation")]
        if deterministic_visual && visual_state != VisualState::ProcessesEmpty {
            component
                .processes
                .sync(&crate::fixtures::visual::process_inventory());
        }
        if initial_page == Page::Processes && !deterministic_visual {
            component.open_processes(context);
        }
        if initial_page == Page::History && !deterministic_visual {
            component.request_history_list(context);
        }
        component
    }

    #[allow(clippy::too_many_lines)]
    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        self.ensure_window_hook(context);
        let previous = self.leaving(&message);
        let mut app_batch = false;
        match message {
            Message::NativeSignalReady => {
                // Each drained message synchronizes its own changes below.
                // The enclosing wake is only an envelope, not another update.
                app_batch = true;
                // #206: the toast worker posts a wake as soon as it records a
                // failure; the atomic guard inside makes this a no-op read on
                // every ordinary wake.
                if let Some(error) = notifications::take_toast_failure() {
                    self.report_notification_failure(error);
                }
                for pending in self.drain_native_messages() {
                    self.update(pending, context);
                }
            }
            Message::App(events) => {
                app_batch = true;
                self.apply_app_events(events, context);
            }
            Message::WindowHookBootstrap => {}
            Message::WindowSize(size) => self.shell.window_size = size,
            Message::ColorSchemeChanged(color_scheme) => {
                self.shell.effective_color_scheme = color_scheme;
            }
            Message::Shell(message) => self.route_shell(message, context),
            Message::Native(message) => self.route_native(message, context),
            Message::Palette(message) => self.route_palette(message, context),
            Message::Shortcuts(message) => self.route_shortcuts(message),
            Message::Settings(message) => self.route_settings(message, context),
            Message::About(message) => self.route_about(message, context),
            Message::UpdateNotice(message) => self.route_update_notice(message, context),
            Message::Notice(message) => self.route_notice(message),
            Message::Export(message) => self.route_export(message, context),
            Message::Ai(message) => self.route_ai(message, context),
            Message::Diagnostics(message) => self.route_diagnostics(message, context),
            Message::Monitor(message) => self.route_monitor(message, context),
            Message::Processes(message) => self.route_processes(message, context),
            Message::History(message) => self.route_history(message, context),
            Message::Issues(message) => self.route_issues(message, context),
            Message::ActionReview(message) => self.route_action_review(message, context),
        }
        // Every arm above may have dispatched. `AppService::dispatch` updates
        // the read model synchronously (a started scan is `Starting` the
        // instant it is accepted), so the frame this message produces must be
        // rendered from the snapshot as it is now, not as it was last wake.
        // An event batch already synced at the top of `apply_app_events`, so
        // a second full clone of the read model here doubled the cost of
        // every batch (2026-09-03 audit); the facade wakes the shell again
        // if a follow-up dispatch queues more work.
        if !app_batch {
            self.sync_from_snapshot();
        }
        // Outcome notices raised anywhere above get their dismissal timer
        // here, where a context is at hand; the keyboard hook learns whether
        // a bare Enter now belongs to the chat composer.
        if let Some(previous) = previous {
            self.remember(previous);
        }
        self.sync_telemetry_demand();
        self.sync_scan_clock(context);
        self.arm_pending_notice(context);
        self.sync_composer_send_arming();
    }

    fn view(&self, _input: &(), context: &mut ViewContext<Self>) -> View {
        context.window_title(format!(
            "WindowsForum Diagnostics — {}",
            self.shell.page.nav_label()
        ));
        context.window_visuals(
            WindowVisuals::new()
                .theme(self.shell.theme)
                .backdrop(SystemBackdrop::MicaAlt)
                .client_size(
                    self.shell.requested_client_width,
                    self.shell.requested_client_height,
                )
                .constraints(WindowConstraints {
                    min_width: Some(720.0),
                    min_height: Some(540.0),
                    max_width: None,
                    max_height: None,
                }),
        );
        context.on_color_scheme(context.callback(Message::ColorSchemeChanged));
        context.on_window_size(context.callback(Message::WindowSize));

        // Effects run after windows-reactor publishes this view's native
        // CreateWindow commands. Use that ordering to bootstrap the Win32
        // bridge exactly once on the healthy path; bounded background retry
        // is reserved for a genuinely slow or rejected hook installation.
        let window_hook_bootstrap = self.needs_window_hook()
            && !self.shell.window_hook_installed
            && self.shell.window_hook_retry_task.is_none();
        let window_hook_sender = context.sender();
        context.use_effect(
            "native-window-hook-bootstrap",
            window_hook_bootstrap,
            move || {
                if window_hook_bootstrap {
                    let _ = window_hook_sender.send(Message::WindowHookBootstrap);
                }
                None
            },
        );

        let effective_theme =
            effective_window_theme(self.shell.theme, self.shell.effective_color_scheme);
        let preferences = self.shell.accessibility;
        let palette = preferences
            .contrast
            .map_or_else(|| Palette::for_theme(effective_theme), Palette::contrast);
        // Re-point WinUI's own theme brushes (TextBox states, the dialog
        // default button, switches, progress) at the palette. Runs once per
        // theme: the brushes are created the first time and only recoloured
        // afterwards. A refusal leaves the stock colours in place.
        context.use_effect("theme-brush-overrides", palette, move || {
            let _ = crate::platform::focus::apply_theme_brushes(&palette.theme_brush_overrides());
            let _ = crate::platform::focus::apply_prose_line_height(
                crate::widgets::typography::PROSE_LINE_HEIGHT,
            );
            None
        });
        // Keyed on the hook as well: the HWND is only known once the native
        // window hook is installed.
        context.use_effect(
            "caption-theme",
            (palette, self.shell.window_hook_installed),
            move || {
                let rgba = |color: Color| [color.a, color.r, color.g, color.b];
                let _ = crate::platform::window::set_caption_button_colors(
                    rgba(palette.text),
                    rgba(palette.muted),
                );
                None
            },
        );
        // The assistant panel docks beside the page while it is open (it
        // shows its own setup or "turned off" state). Below 900 px the page
        // would be too narrow beside it, so the panel takes the content area.
        let assistant_takes_over = self.shell.assistant_open && self.shell.window_size.width < 900.;
        let assistant_width = if self.shell.assistant_open && !assistant_takes_over {
            crate::app::consts::ASSISTANT_PANEL_WIDTH
                .min((self.shell.window_size.width / 2.).max(320.))
        } else {
            0.
        };
        // Layout breakpoints follow the width the page actually gets.
        let usable_width = (self.shell.window_size.width
            - if assistant_width > 0. {
                assistant_width + 8.
            } else {
                0.
            })
            / preferences.text_scale;
        let narrow = shell_uses_narrow_layout(usable_width);
        let diagnostics_compact = diagnostics_uses_compact_layout(usable_width);
        let rail_forced_collapsed = navigation_rail_forced_collapsed(usable_width);
        // Keep content-specific compact layouts independent from the shipping
        // shell's 1100 px forced rail collapse.
        // Keep the user's expanded preference so the full pane returns when the
        // window grows again, but never let it consume the compact content area.
        let pane_expanded = self.shell.pane_open && !rail_forced_collapsed;
        // One read-only bundle of chrome facts, handed to whichever page is
        // open. A screen never reaches back into the shell for these.
        let env = ShellEnv {
            text_scale: preferences.text_scale,
            navigator: &self.navigator,
            #[cfg(feature = "validation")]
            simulated_storage: matches!(
                self.shell.live_test_fixture,
                Some(LiveTestFixture::StorageReview(_))
            ),
            palette,
            theme: effective_theme,
            narrow,
            compact: diagnostics_compact,
            pane_expanded,
            window_size: self.shell.window_size,
            page_width: self.shell.window_size.width
                - if assistant_width > 0. {
                    assistant_width + 8.
                } else {
                    0.
                },
            deterministic_visual: self.shell.deterministic_visual,
            visual_state: self.shell.visual_state,
            is_admin: self.shell.is_admin,
            monitoring_paused: self.monitor.paused,
            telemetry: &self.monitor,
            findings: &self.issues.issues,
            issues: &self.issues,
            guidance: &self.diagnostics.guidance,
            settings: &self.shell.settings,
            scan: ScanEnv {
                assistant_source: if self.shell.assistant_open {
                    self.app
                        .as_ref()
                        .and_then(wfdiag_app::AppService::scan_source)
                } else {
                    None
                },
                overview: self.diagnostics.overview.as_deref(),
                first_message: self
                    .diagnostics
                    .overview
                    .as_ref()
                    .and_then(|summary| summary.first_message(&self.issues.issues)),
                busy: self.diagnostics.busy(),
                cancelling: self.diagnostics.cancelling(),
                completed: self.diagnostics.completed,
                total: self.diagnostics.total,
                current_task: self
                    .diagnostics
                    .activity
                    .as_ref()
                    .and_then(|a| a.running.as_deref()),
                has_results: !self.diagnostics.results.is_empty(),
                session_id: self
                    .diagnostics
                    .results
                    .first()
                    .map(|result| result.session_id.as_str()),
            },
        };
        let issue_projection_current = self.issues.projection_current(env.scan.session_id)
            && (env.deterministic_visual || env.scan.overview.is_some());
        let diagnostic_ai_available = self.shell.settings.ai_enabled
            && !self.shell.deterministic_visual
            && self
                .ai
                .provider_status
                .as_ref()
                .is_some_and(|status| status.active_provider != AIProvider::None);
        let chat_composer_reference = self.ai.composer_reference.clone();
        let focus_chat_composer = self.shell.assistant_open
            && self.ai.mode == AiMode::Assistant
            && self.ai.focus_revision > 0;
        context.use_effect(
            "chat-composer-focus",
            (focus_chat_composer, self.ai.focus_revision),
            move || {
                if focus_chat_composer {
                    let _ = chat_composer_reference.request_focus();
                }
                None
            },
        );
        let transcript_observe_ref = self.ai.transcript_reference.clone();
        let pinned_seen = std::rc::Rc::clone(&self.ai.pinned_seen);
        let scroll_sender = context.sender();
        let observe_transcript = self.shell.assistant_open
            && self.ai.mode == AiMode::Assistant
            && !self.ai.messages.is_empty();
        context.use_effect("chat-transcript-observe", observe_transcript, move || {
            if observe_transcript {
                let observation = transcript_observe_ref.observe_view(move |metrics| {
                    // Every scroll step reports here. Only one that starts or
                    // stops auto-scroll is worth a message and a render.
                    let pinned = crate::screens::ai::update::transcript_pinned(&metrics);
                    if pinned != pinned_seen.get() {
                        pinned_seen.set(pinned);
                        let _ = scroll_sender.send(Message::Ai(
                            crate::screens::ai::state::AiMsg::TranscriptScrolled(metrics),
                        ));
                    }
                });
                Some(Box::new(move || drop(observation)))
            } else {
                None
            }
        });
        let transcript_scroll_ref = self.ai.transcript_reference.clone();
        let scroll_chat = self.shell.assistant_open
            && self.ai.mode == AiMode::Assistant
            && self.ai.scroll_revision > 0;
        let animate_scroll = self.ai.scroll_animate && !self.shell.reduce_motion();
        context.use_effect(
            "chat-transcript-scroll",
            (scroll_chat, self.ai.scroll_revision),
            move || {
                if scroll_chat {
                    let _ =
                        transcript_scroll_ref.request_scroll_to(0.0, 1.0e9, animate_scroll, |_| {});
                }
                None
            },
        );
        let connections = self.shell.page == Page::Monitor
            && self.navigator.panel == Some(wfdiag_app::domain::navigation::Panel::Connections);
        let focus_recorder =
            self.shell.page == Page::Monitor && self.monitor.visit.is_some() && !connections;
        let scroll = self.monitor.page_scroll.clone();
        let target = self.monitor.recorder_focus.clone();
        let back = self.monitor.return_focus.clone();
        context.use_effect_guard("recorder-shortcut", focus_recorder, move || {
            if !focus_recorder {
                return None;
            }
            // WinUI can publish the controls before their ScrollView has
            // arranged them. Wait for the first real viewport. Subsequent
            // samples, resizes and user scrolling must never steal focus.
            let first_layout = std::cell::Cell::new(true);
            let page_ref = scroll.clone();
            Some(scroll.observe_view(move |layout| {
                if layout.viewport_height <= 0.0
                    || layout.extent_height <= 0.0
                    || !first_layout.replace(false)
                {
                    return;
                }
                let _ = page_ref.request_scroll_to(0.0, 0.0, false, |_| {});
                let fallback = back.clone();
                if !target.request_focus_result(move |result| {
                    if !matches!(result, Ok(true)) {
                        let _ = fallback.request_focus();
                    }
                }) {
                    let _ = back.request_focus();
                }
            }))
        });
        let page = match self.shell.page {
            Page::Diagnostics => self
                .diagnostics
                .view(&env, diagnostic_ai_available, context),
            Page::Monitor => self.monitor.view(&env, context),
            Page::Processes => self.processes.view(&env, context),
            // The assistant is a panel now; an old route to its page shows
            // PC health with the panel open.
            Page::Ai => self
                .diagnostics
                .view(&env, diagnostic_ai_available, context),
            Page::Issues => {
                let competing_action_busy = self.issues.busy
                    || self.action_review.open()
                    || self.issues.active_run.is_some();
                self.issues.view(&env, competing_action_busy, context)
            }
            Page::History => self.history.view(&env, context),
        };

        let status_bar = self.status_bar(&env);

        // #193: the page host owns the ONE ScrollViewer. Pages return plain
        // content and never nest a viewer of their own — a nested viewer is
        // measured with unbounded height by this one, so it never scrolls,
        // and the content past the fold becomes unreachable by pointer,
        // keyboard and UI Automation alike. The Diagnostics page keeps its
        // own two arms: at full width it lays itself out inside the viewport
        // and must not scroll at all.
        let page_body = Border::new()
            .padding(Thickness::new(
                crate::widgets::typography::PAGE_GUTTER,
                0.0,
                crate::widgets::typography::PAGE_GUTTER,
                18.0,
            ))
            .content(page);
        // Reactor exposes explicit scroll requests on ScrollView. Use it
        // as the single host for this visit, never nested in ScrollViewer.
        // The virtual socket list needs the same bounded viewport as Processes.
        let scrolling = !connections
            && page_host_scrolls(
                self.shell.page,
                diagnostics_compact
                    || self.diagnostics.busy()
                    || self.diagnostics.guide_active(&env),
            );
        let page_host: View = if focus_recorder {
            ScrollView::new()
                .content_orientation(ScrollingContentOrientation::Vertical)
                .element_ref(&self.monitor.page_scroll)
                .content(page_body)
                .into()
        } else if scrolling {
            ScrollView::new()
                .content_orientation(ScrollingContentOrientation::Vertical)
                .element_ref(&self.navigator.page_scroll)
                .content(page_body)
                .into()
        } else {
            page_body.into()
        };

        // A different destination gets its own scroll origin. Keep the
        // actual viewer and keyboard focus across samples and selection.
        let route = if self.shell.page == Page::Diagnostics {
            format!(
                "diagnostics-{:?}-{:?}-{}",
                self.diagnostics.tab,
                self.diagnostics.topic,
                self.diagnostics.guide_item.as_deref().unwrap_or_default()
            )
        } else {
            self.shell.page.tag().to_owned()
        };
        self.navigator
            .observe(context, route.clone(), scrolling && !focus_recorder);
        let page_host = Grid::new().keyed_children([KeyedView::new(route, page_host)]);

        // Graphite: one opaque panel on an opaque ground, separated by a
        // hairline. The Mica wallpaper used to bleed through translucent
        // panels and made every surface a different colour.
        let content_panel = Border::new()
            .grid_column(1)
            .margin(Thickness::new(0.0, 0.0, 8.0, 0.0))
            .background(palette.panel)
            .border_brush(palette.border)
            .border_thickness(1.0)
            .corner_radius(crate::widgets::typography::PANEL_RADIUS)
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::Star(1.)])
                    .children((self.activity_strip(&env, context), page_host.grid_row(1))),
            );

        let navigation_rail = self.navigation_rail(
            &env,
            issue_projection_current,
            rail_forced_collapsed,
            context,
        );
        // The tool catalog and searchable text live only while the dialog is open.
        let palette_dialog = self.palette.view(&env, self.palette_rows(), context);
        let shortcut_dialog = self.shortcuts.view(&env, context);
        let title_bar = self.title_bar(&env, rail_forced_collapsed, context);
        let arrival = self.navigator.arrival;
        let guide = self.shell.page == Page::Diagnostics
            && self.diagnostics.tab == crate::screens::diagnostics::state::GuideTab::Problems
            && !self.diagnostics.symptom_query.is_empty();
        let button = if guide {
            self.diagnostics.first_guide.clone()
        } else {
            self.navigator.rail.clone()
        };
        let panel = self.navigator.panel_focus.clone();
        let page_start = self.navigator.page_scroll.clone();
        let expanded = self.navigator.panel.is_some();
        context.use_effect("tool-destination", arrival, move || {
            if arrival != 0 {
                let fallback = button.clone();
                if !expanded
                    || !panel.request_focus_result(move |r| {
                        if !matches!(r, Ok(true)) {
                            let _ = fallback.request_focus();
                        }
                    })
                {
                    let _ = page_start.request_scroll_to(0., 0., false, |_| {});
                    let _ = button.request_focus();
                }
            }
            None
        });
        self.navigator
            .restore_focus(context, &self.palette.button_reference);
        let assistant_panel: View = if self.shell.assistant_open {
            // Filling the content area, the panel gets the window less the
            // rail and its own 8 px margin.
            let panel_width = if assistant_takes_over {
                (self.shell.window_size.width
                    - if pane_expanded {
                        crate::app::consts::NAV_RAIL_EXPANDED_WIDTH
                    } else {
                        crate::app::consts::NAV_RAIL_COLLAPSED_WIDTH
                    }
                    - 8.)
                    .max(0.)
            } else {
                assistant_width
            };
            // The panel's own title row comes off the height its workspace
            // is sized from; the body also scrolls on short windows.
            let mut panel_size = env.window_size;
            panel_size.height = (panel_size.height - 52.).max(0.);
            let panel_env = ShellEnv {
                page_width: panel_width,
                narrow: true,
                window_size: panel_size,
                ..env
            };
            Border::new()
                .grid_column(2)
                .margin(Thickness::new(0.0, 0.0, 8.0, 0.0))
                .background(palette.panel)
                .border_brush(palette.border)
                .border_thickness(1.0)
                .corner_radius(crate::widgets::typography::PANEL_RADIUS)
                .padding(Thickness::new(14.0, 8.0, 14.0, 0.0))
                .content(
                    Grid::new()
                        .rows([GridLength::Auto, GridLength::Star(1.)])
                        .children((
                            Grid::new()
                                .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
                                .columns([GridLength::Star(1.0), GridLength::Auto])
                                .children((
                                    TextBlock::new()
                                        .text("Assistant")
                                        .font_size(crate::widgets::typography::SECTION)
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .vertical_alignment(VerticalAlignment::Center)
                                        .automation_heading_level(AutomationHeadingLevel::Level2),
                                    crate::widgets::buttons::Toned::tone(
                                        Button::new(),
                                        palette,
                                        crate::widgets::buttons::Tone::Ghost,
                                    )
                                    .grid_column(1)
                                    .automation_name("Close the assistant")
                                    .on_click(
                                        context.message(Message::Shell(ShellMsg::CloseAssistant)),
                                    )
                                    .content("Close"),
                                )),
                            ScrollViewer::new()
                                .grid_row(1)
                                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                                .content(self.ai.view(&panel_env, context)),
                        )),
                )
                .into()
        } else {
            Border::new().grid_column(2).into()
        };
        let body = Grid::new()
            .grid_row(1)
            .columns([
                GridLength::Pixel(if pane_expanded {
                    crate::app::consts::NAV_RAIL_EXPANDED_WIDTH
                } else {
                    crate::app::consts::NAV_RAIL_COLLAPSED_WIDTH
                }),
                if assistant_takes_over {
                    GridLength::Pixel(0.0)
                } else {
                    GridLength::Star(1.0)
                },
                if assistant_takes_over {
                    GridLength::Star(1.0)
                } else {
                    GridLength::Pixel(assistant_width)
                },
            ])
            .rows([GridLength::Star(1.0), GridLength::Auto])
            .children((
                navigation_rail,
                if assistant_takes_over {
                    Border::new().grid_column(1)
                } else {
                    content_panel
                },
                assistant_panel,
                status_bar,
            ));

        let (settings, subscription_install_dialog) = self.settings.view(
            &env,
            self.ai.provider_status.as_ref(),
            self.ai.status_loading,
            self.app.is_some(),
            &self.diagnostics.catalog,
            context,
        );
        let update_notice = self.update_notice.view(palette, context);
        let notice = self
            .notice
            .view(palette, self.update_notice.visible, context);
        let notices = Grid::new()
            .grid_row_span(2)
            .children((update_notice, notice));
        let (about_scrim, about) =
            self.about
                .overlay(&env, self.update_notice.info.as_ref(), context);
        let (action_review_dialog, repair_dialog) = self.action_review.overlay(&env, context);
        Grid::new()
            .background(palette.ground)
            .rows([GridLength::Pixel(40.0), GridLength::Star(1.0)])
            // Keep Reactor's native accelerators for Ctrl+R and the numpad
            // aliases. The isolated window subclass supplies the shipping
            // main-row/K/slash/Shift chords through the component watcher.
            // Use zero-sized `context.callback(...)` closures so Reactor assigns
            // a stable `CallbackIdentity` and avoids recreating 7 WinRT
            // `KeyboardAccelerator` COM objects on every frame.
            .key_accelerators(KeyAccelerators::new([
                KeyAccelerator::new(
                    AcceleratorKey::R,
                    AcceleratorModifiers::Control,
                    context.callback(|()| Message::Shell(ShellMsg::Refresh)),
                ),
                KeyAccelerator::new(
                    AcceleratorKey::NumberPad1,
                    AcceleratorModifiers::Control,
                    context.callback(|()| {
                        Message::Shell(ShellMsg::Navigate(Some("diagnostics".to_string())))
                    }),
                ),
                KeyAccelerator::new(
                    AcceleratorKey::NumberPad2,
                    AcceleratorModifiers::Control,
                    context.callback(|()| {
                        Message::Shell(ShellMsg::Navigate(Some("monitor".to_string())))
                    }),
                ),
                KeyAccelerator::new(
                    AcceleratorKey::NumberPad3,
                    AcceleratorModifiers::Control,
                    context.callback(|()| {
                        Message::Shell(ShellMsg::Navigate(Some("processes".to_string())))
                    }),
                ),
                KeyAccelerator::new(
                    AcceleratorKey::NumberPad4,
                    AcceleratorModifiers::Control,
                    context
                        .callback(|()| Message::Shell(ShellMsg::Navigate(Some("ai".to_string())))),
                ),
                KeyAccelerator::new(
                    AcceleratorKey::NumberPad5,
                    AcceleratorModifiers::Control,
                    context.callback(|()| {
                        Message::Shell(ShellMsg::Navigate(Some("issues".to_string())))
                    }),
                ),
                KeyAccelerator::new(
                    AcceleratorKey::NumberPad6,
                    AcceleratorModifiers::Control,
                    context.callback(|()| {
                        Message::Shell(ShellMsg::Navigate(Some("history".to_string())))
                    }),
                ),
            ]))
            .children((
                title_bar,
                body,
                notices,
                settings,
                about_scrim,
                about,
                // One permanent overlay host keeps the root Grid topology
                // stable. Dialog nodes remain mounted and toggle native open
                // state rather than being inserted into the live tree.
                Grid::new().grid_row_span(2).children((
                    palette_dialog,
                    shortcut_dialog,
                    action_review_dialog,
                    repair_dialog,
                    subscription_install_dialog,
                    self.export.preview(&env, context),
                    self.ai.local_setup_dialog(&env, context),
                    self.ai.request_review_dialog(&env, context),
                    self.processes
                        .dialog(&env, context, !self.other_dialog_open()),
                )),
            ))
            .into()
    }
}
