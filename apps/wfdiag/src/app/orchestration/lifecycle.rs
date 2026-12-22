//! Window lifecycle, navigation, the palette, and the coalesced wake drain.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::consts::WINDOW_COMMAND_POLL;
use crate::app::message::Message;
use crate::app::native_msg::NativeMsg;
use crate::app::policy::{
    MonitoringTransition, global_shortcut_is_allowed, monitoring_lifecycle_transition,
    onboarding_probe_wanted, window_hook_retry_delay, window_is_usable,
};
use crate::app::state::{AiMode, Page, PageTransition};
use crate::app::tasks::{spawn_instance_watch, spawn_palette_focus_delay, spawn_window_hook_retry};
use crate::dialogs::export::msg::ExportMsg;
use crate::dialogs::export::msg::ExportPickerKind;
use crate::dialogs::palette::msg::PaletteFocusAction;
use crate::fixtures::knobs::tray_enabled;
use crate::platform::{focus, instance, ui_wake, window};
use crate::screens::ai::state::AiMsg;
use wfdiag_app::AppCommand;
use wfdiag_app::domain::tools::{Browser, Directory};
use wfdiag_native_diagnostics::ScanKind;
use windows_reactor::*;

/// Who takes this copy's place once it has closed for real.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Successor {
    /// Nobody yet: whichever copy is launched next.
    NextLaunch,
    /// The elevated copy this one just started, already waiting for the lock.
    ElevatedCopy,
}

impl WfdiagShell {
    /// Drain everything the coalesced native wake stands for.
    ///
    /// There is exactly one engine channel left — the application service's own
    /// event queue — plus the Win32 signals the shell owns itself. The former
    /// per-worker receivers and their `spawn_*_wait` tasks are gone.
    pub(crate) fn drain_native_messages(&mut self) -> Vec<Message> {
        let mut messages = Vec::new();
        if window::take_display_change() {
            self.shell.accessibility = crate::platform::accessibility::read();
        }

        if let Some(snapshot) =
            window::lifecycle_snapshot_if_changed(self.shell.window_lifecycle_revision)
        {
            messages.push(Message::Native(NativeMsg::WindowLifecycleChanged(snapshot)));
        }
        if instance::activation_requested() {
            messages.push(Message::Native(NativeMsg::InstanceActivated));
        }
        while let Some(shortcut) = window::take_global_shortcut() {
            messages.push(Message::Native(NativeMsg::GlobalShortcut(shortcut)));
        }
        let tray_command = window::take_tray_command();
        if tray_command != window::TRAY_COMMAND_NONE {
            messages.push(Message::Native(NativeMsg::TrayCommand(tray_command)));
        }
        if window::take_close_request() {
            messages.push(Message::Native(NativeMsg::CloseRequested));
        }
        // The save picker runs on its own STA thread (#140) and answers
        // through the same coalesced wake every other producer uses. Drain
        // the whole queue: one wake may carry more than one closed dialog.
        while let Some(completion) = crate::platform::save_picker::take_completed_picker() {
            messages.push(Message::Export(ExportMsg::PickerFinished {
                epoch: completion.epoch,
                kind: match completion.request {
                    crate::platform::save_picker::SavePickerRequest::Export(_) => {
                        ExportPickerKind::File
                    }
                    crate::platform::save_picker::SavePickerRequest::SupportPackage => {
                        ExportPickerKind::SupportPackage
                    }
                },
                outcome: Box::new(completion.reply),
            }));
        }

        // `AppService::drain` is the only reader of worker output and the only
        // writer of the snapshot, so this is the single point where engine
        // state enters the UI thread. It is pumped even when the batch is
        // empty, because a drain also advances reply deadlines.
        if self.app.is_some() {
            let events = self
                .app
                .as_mut()
                .map(wfdiag_app::AppService::drain)
                .unwrap_or_default();
            messages.push(Message::App(events));
        }
        messages
    }

    /// Re-arm the degraded-path instance/lifecycle watch.
    ///
    /// Only used when the kernel wait registration is unavailable. Dropping a
    /// `ComponentTask` does NOT cancel its closure (windows-reactor keeps the
    /// thread running), so re-arming without cancelling would accumulate live
    /// poll threads until the 64-slot background budget starts rejecting
    /// every other spawn in the app.
    pub(crate) fn arm_instance_watch(
        &mut self,
        context: &ComponentContext<Self>,
        lifecycle_revision: u64,
    ) {
        if instance::activation_wake_registered() {
            return;
        }
        if let Some(previous) = self.shell.instance_wait.take() {
            previous.cancel();
        }
        // #207: this fallback used to spin at 50 ms for the rest of the
        // session with nothing anywhere saying so. It now runs at
        // WINDOW_COMMAND_POLL (250 ms) and says it once.
        if !self.shell.degraded_instance_watch_reported {
            self.shell.degraded_instance_watch_reported = true;
            self.shell.status = format!(
                "Tray and single-instance events are polling every {} ms · Windows refused the \
                 event-driven registration",
                WINDOW_COMMAND_POLL.as_millis()
            );
        }
        self.shell.instance_wait = Some(spawn_instance_watch(context, lifecycle_revision));
    }

    /// The save picker needs a registered owner even though its validation
    /// fixture has no service. Static screenshot fixtures stay hook-free.
    pub(crate) fn needs_window_hook(&self) -> bool {
        !self.shell.deterministic_visual
            || self.shell.live_test_fixture
                == Some(crate::fixtures::visual::LiveTestFixture::ExportFallback)
    }

    /// Install the tray + close-to-tray hook once the WinUI window exists.
    /// Runs on the UI thread (subclassing requires the owning thread); the
    /// bool guard makes it a cheap no-op afterwards.
    pub(crate) fn ensure_window_hook(&mut self, context: &ComponentContext<Self>) {
        if self.shell.window_hook_installed
            || self.shell.window_hook_retry_task.is_some()
            || !self.needs_window_hook()
        {
            return;
        }
        let Some(window) = instance::main_window_hwnd() else {
            // `create` runs before windows-reactor materializes its HWND. A
            // one-shot bootstrap reaches this path after the first delay; if
            // window creation is slower, continue with bounded backoff until
            // the exact process-owned window can be discovered.
            self.shell.window_hook_retry_failures =
                self.shell.window_hook_retry_failures.saturating_add(1);
            let delay = window_hook_retry_delay(self.shell.window_hook_retry_failures);
            self.shell.window_hook_retry_task = Some(spawn_window_hook_retry(context, delay));
            return;
        };
        // The validation switch omits only the notification-area icon. The
        // native wake/lifecycle subclass remains required for event delivery.
        let tray_disabled = !tray_enabled() || self.shell.live_test_fixture.is_some();
        let installed = if tray_disabled {
            window::install_without_tray(window)
        } else {
            window::install(window, "WindowsForum Diagnostics")
        };
        if let Err(error) = installed {
            if error.core_installed() {
                // Explorer can reject a notification-area icon while the
                // lifecycle/shortcut/wake subclass itself is healthy. Keep
                // event-driven delivery and explicitly disable close-to-tray
                // so the user can never hide a window that has no restore
                // affordance.
                window::set_close_to_tray(false);
                self.shell.status = format!("System tray unavailable · {}", error.message());
                self.shell.window_hook_installed = true;
                self.shell.window_hook_retry_failures = 0;
                ui_wake::notify();
                return;
            }

            self.shell.window_hook_retry_failures =
                self.shell.window_hook_retry_failures.saturating_add(1);
            let delay = window_hook_retry_delay(self.shell.window_hook_retry_failures);
            self.shell.status = format!(
                "Native window integration is retrying in {} ms · {}",
                delay.as_millis(),
                error.message()
            );
            self.shell.window_hook_retry_task = Some(spawn_window_hook_retry(context, delay));
            return;
        }
        window::set_close_to_tray(!tray_disabled && self.shell.settings.close_to_tray);
        self.shell.window_hook_installed = true;
        self.shell.window_hook_retry_failures = 0;
        // Producers may have queued data before the HWND became available.
        ui_wake::notify();
        // #32: warm the provider probes once for a fresh, nothing-configured
        // profile so the onboarding card on the AI page answers instantly.
        // The AI page itself re-requests on every navigation; this only
        // removes the first-visit "checking" wait.
        if !self.shell.deterministic_visual
            && onboarding_probe_wanted(&self.shell.settings)
            && self.app.is_some()
        {
            let _ = self.dispatch(AppCommand::RequestProviderStatus);
        }
        // The subscription CLIs' accounts, at startup, for every AI-enabled
        // profile: a credential-cache look and, only when a cache exists,
        // the vendor status command. No other provider is probed.
        if !self.shell.deterministic_visual && self.shell.settings.ai_enabled && self.app.is_some()
        {
            let _ = self.dispatch(AppCommand::RequestSubscriptionAccounts);
        }
    }

    pub(crate) fn apply_window_lifecycle(
        &mut self,
        snapshot: window::WindowLifecycleSnapshot,
        context: &ComponentContext<Self>,
    ) {
        self.shell.window_lifecycle_revision = snapshot.revision;
        self.shell.window_usable = window_is_usable(snapshot);
        // Apply the power and visibility facts before resuming any passive
        // demand. Only an explicit, current recording can run minimized.
        let window = wfdiag_app::domain::performance::MonitorWindow::from_visibility(
            snapshot.registered && snapshot.visible,
            snapshot.minimized,
            snapshot.interrupted,
        );
        self.dispatch(AppCommand::MonitorPresentation {
            window,
            tray_controls: snapshot.recording_controls,
        });
        self.sync_telemetry_demand();
        if !self.shell.telemetry_requested && !self.shell.page.consumes_live_telemetry() {
            return;
        }
        let paused = self
            .app
            .as_ref()
            .is_none_or(|app| app.snapshot().monitor.paused);
        match monitoring_lifecycle_transition(paused, self.monitor.paused, self.shell.window_usable)
        {
            MonitoringTransition::Resume => {
                let _ = self.dispatch(AppCommand::MonitorRefresh);
                if self.shell.page == Page::Processes {
                    self.open_processes(context);
                }
                self.shell.status = "Live monitoring resumed and refreshed".to_string();
            }
            MonitoringTransition::PausedWhileUnusable => {
                self.shell.status =
                    "Live monitoring paused while the window is inactive".to_string();
            }
            MonitoringTransition::None => {}
        }
        self.monitor.paused = paused;
    }

    /// WinUI permits one ContentDialog per window. An exit review waits
    /// for a native dialog already on screen, preserving both decisions.
    pub(crate) fn other_dialog_open(&self) -> bool {
        self.about.open
            || self.palette.open
            || self.shortcuts.open
            || self.action_review.open()
            || self.export.review.is_some()
            || self.ai.review.is_some()
            || matches!(
                self.ai.local_setup,
                wfdiag_app::snapshot_ai::LocalSetup::Review(_)
            )
            || self.settings.subscription_install_prompt.is_some()
    }
    pub(crate) fn sync_task_exit_state(&mut self) {
        if let Some(app) = &self.app {
            self.processes.sync(&app.snapshot().processes);
        }
    }

    /// A dialog that takes the keyboard: Settings, the other dialogs, a
    /// process review, a clear-History confirmation.
    pub(crate) fn modal_dialog_open(&self) -> bool {
        self.settings.open
            || self.other_dialog_open()
            || self.processes.modal_open()
            || self.history.clear_confirm
    }

    /// Anything that should hold back global shortcuts and navigation. The
    /// assistant's inline offers (a Full Scan or cloud question) count only
    /// while the panel that shows them is open, and the update toast counts
    /// while it is up.
    pub(crate) fn blocking_overlay_open(&self) -> bool {
        self.modal_dialog_open()
            || (self.shell.assistant_open
                && (self.ai.full_scan_consent.is_some()
                    || self.ai.cloud_fallback_consent.is_some()))
            || self.update_notice.visible
    }

    pub(crate) fn set_palette_visibility(&mut self, open: bool, context: &ComponentContext<Self>) {
        if self.palette.open == open {
            return;
        }
        if let Some(task) = self.palette.focus_task.take() {
            task.cancel();
        }
        if open {
            focus::capture_pre_palette_focus();
        }
        self.palette.pending = None;
        self.palette.open = open;
        self.palette.close_focused = false;
        window::set_palette_open(open);
        self.palette.browser = Browser::default();
        self.palette.directory =
            open.then(|| Directory::new(&self.diagnostics.catalog, &self.issues.maintenance));
        self.palette.epoch = self.palette.epoch.wrapping_add(1);
        let action = if open {
            PaletteFocusAction::FocusQuery
        } else {
            PaletteFocusAction::RestorePrevious
        };
        self.palette.focus_task = Some(spawn_palette_focus_delay(
            context,
            self.palette.epoch,
            action,
        ));
    }

    /// Apply a Win32-captured chord only after revalidating the current UI
    /// state on Reactor's component thread. This mirrors the shipping hook's
    /// overlay, editable-target, and active-scan gates without allowing the
    /// raw window procedure to mutate component state.
    pub(crate) fn handle_global_shortcut(
        &mut self,
        mut event: window::GlobalShortcutEvent,
        context: &ComponentContext<Self>,
    ) {
        // WinUI 3 controls are windowless. Replace the Win32 HWND hint with
        // the authoritative focused XAML object while we are on the UI thread.
        event.editable_focused |= focus::editable_control_focused();
        if !global_shortcut_is_allowed(
            event,
            self.blocking_overlay_open(),
            self.palette.open,
            self.diagnostics.busy(),
        ) {
            return;
        }
        match event.command {
            window::GlobalShortcutCommand::TogglePalette => {
                self.set_palette_visibility(!self.palette.open, context);
            }
            window::GlobalShortcutCommand::PalettePrevious
            | window::GlobalShortcutCommand::PaletteNext => {
                let rows = self.palette_rows();
                let next = event.command == window::GlobalShortcutCommand::PaletteNext;
                self.palette.browser.step(next, &rows);
                self.palette.close_focused = false;
                self.palette.focus_active();
                if let Some(row) = rows.get(self.palette.browser.active(&rows)) {
                    let _ = self.palette.query_reference.request_notification(
                        AutomationNotification::new(format!("{} · {}", row.label, row.hint)),
                    );
                }
            }
            window::GlobalShortcutCommand::PaletteExecute if self.palette.close_focused => {
                self.set_palette_visibility(false, context);
            }
            window::GlobalShortcutCommand::PaletteExecute => {
                let rows = self.palette_rows();
                if let Some(row) = rows.get(self.palette.browser.active(&rows)) {
                    self.select_tool(&row.choice, context);
                }
            }
            window::GlobalShortcutCommand::PaletteClose => {
                self.set_palette_visibility(false, context);
            }
            window::GlobalShortcutCommand::Navigate(index) => {
                let Some(page) = index
                    .checked_sub(1)
                    .and_then(|index| Page::ALL.get(usize::from(index)))
                    .copied()
                else {
                    return;
                };
                self.navigate_to_page(page, context);
            }
            window::GlobalShortcutCommand::ShowHelp => {
                self.shortcuts.open = true;
            }
            window::GlobalShortcutCommand::QuickScan => {
                self.begin_diagnostic_scan(ScanKind::Quick);
            }
            window::GlobalShortcutCommand::FullScan => {
                self.begin_diagnostic_scan(ScanKind::Full);
            }
            window::GlobalShortcutCommand::ComposerSend => {
                if self.shell.assistant_open && self.ai.mode == AiMode::Assistant {
                    self.route_ai(AiMsg::SendChat, context);
                }
            }
        }
    }

    /// Tell the keyboard hook whether a bare Enter belongs to the chat
    /// composer: only while focus is inside it, with the panel open and no
    /// blocking overlay, so no other editable in the app loses its Enter.
    pub(crate) fn sync_composer_send_arming(&self) {
        window::set_composer_send_armed(
            self.shell.assistant_open
                && self.ai.composer_focused
                && self.ai.mode == AiMode::Assistant
                && (self.ai.workflow.is_none() || self.ai.plan_tucked)
                // The offers the composer answers ("reply Yes or No") and the
                // update toast must not turn Enter into a new line.
                && !self.modal_dialog_open(),
        );
    }

    pub(crate) fn toggle_navigation_rail(&mut self) {
        let next_open = !self.shell.pane_open;
        let mut submitted = self.shell.settings.clone();
        submitted.nav_rail_collapsed = !next_open;
        if self.persist_shell_settings(submitted) {
            self.shell.pane_open = next_open;
            self.shell.status = if self.shell.pane_open {
                "Navigation expanded"
            } else {
                "Navigation collapsed"
            }
            .to_string();
        }
    }

    /// Keep idle pages quiet. Summary charts use the same system-only
    /// profile as Monitor without requesting any process inventory.
    pub(crate) fn sync_telemetry_demand(&mut self) {
        use crate::screens::diagnostics::state::GuideTab;
        let page = self.shell.page;
        let chart = page == Page::Diagnostics
            && !self.diagnostics.busy()
            && match self.diagnostics.tab {
                GuideTab::Health | GuideTab::Areas => true,
                GuideTab::Area(area) => self.diagnostics.topic.metric(area).is_some(),
                _ => false,
            };
        let active = self.shell.window_usable && (page.consumes_live_telemetry() || chart);
        if active != self.shell.telemetry_requested {
            self.shell.telemetry_requested = active;
            if !active {
                self.monitor.history.interrupt();
            } else if self.shell.settings.display.reduce_motion && !self.monitor.cursor.pinned() {
                self.monitor.pin_next_sample = true;
            }
            self.dispatch(AppCommand::SetMonitorDemand { active });
        }
        let table = page == Page::Monitor
            && self.navigator.panel == Some(wfdiag_app::domain::navigation::Panel::Connections);
        let visible = table && self.shell.window_usable && !self.shell.deterministic_visual;
        if visible != self.monitor.watching_connections {
            self.monitor.watching_connections = visible;
            self.dispatch(AppCommand::SetConnectionsVisible { visible });
            if !visible {
                self.monitor.connections.update(None);
                self.monitor.connection_status = Default::default();
            }
        }
        if !table
            && (!self.monitor.connections.query().is_empty()
                || self.monitor.connections.filter() != Default::default())
        {
            self.monitor.connections = Default::default();
        }
    }

    /// The only path that mutates the active page. Keeping the exit lifecycle
    /// here prevents direct actions (AI, scans, tray), navigation, and command
    /// palette commands from leaving a process query alive behind another page.
    pub(crate) fn transition_to_page(&mut self, next: Page) -> bool {
        // The assistant is a panel beside the current page, not a page.
        // Where the panel fills the content area (below 900 px), choosing a
        // page shows that page.
        if next != Page::Ai && self.shell.window_size.width < 900. {
            self.shell.assistant_open = false;
        }
        if next == Page::Ai {
            let opened = !self.shell.assistant_open;
            self.shell.assistant_open = true;
            return opened;
        }
        // Findings is part of PC health: Ctrl+5, links and palette entries
        // that name it open PC health, where every problem is listed.
        let next = if next == Page::Issues {
            Page::Diagnostics
        } else {
            next
        };
        let Some(transition) = PageTransition::between(self.shell.page, next) else {
            return false;
        };
        if self.shell.page == Page::Monitor {
            self.monitor.visit = None;
        }
        // The confirmation is part of the page. Left open, it would block the
        // shortcuts from elsewhere and come back unasked.
        if self.shell.page == Page::History {
            self.history.clear_confirm = false;
        }
        if transition.leaves_processes() {
            self.processes.leave();
            let _ = self.dispatch(AppCommand::Processes(
                wfdiag_app::domain::processes::Command::Leave,
            ));
        }
        if !self.monitor.cursor.pinned() {
            self.monitor.cursor.metric = None;
        }
        self.navigator.panel = None;
        self.shell.page = transition.next;
        self.sync_telemetry_demand();
        true
    }

    /// Navigation additionally performs the destination's normal entry work.
    /// Direct workflow transitions use `transition_to_page` so they retain
    /// their existing provider/scan sequencing while sharing the exit guard.
    pub(crate) fn navigate_to_page(&mut self, page: Page, context: &ComponentContext<Self>) {
        // Findings is part of PC health: open PC health at its problem list,
        // also when it is already the current page.
        let page = if page == Page::Issues {
            Page::Diagnostics
        } else {
            page
        };
        if page == Page::Diagnostics {
            self.navigator.panel = None;
            self.diagnostics.guide_item = None;
            self.diagnostics.tab = crate::screens::diagnostics::state::GuideTab::Start;
            self.diagnostics.topic = Default::default();
        }
        // Network connections is a panel of Monitor. Asking for Monitor itself
        // shows the overview, also when that panel is what is open.
        if page == Page::Monitor
            && self.navigator.panel == Some(wfdiag_app::domain::navigation::Panel::Connections)
        {
            self.navigator.panel = None;
        }
        if !self.transition_to_page(page) {
            return;
        }
        match page {
            Page::Processes | Page::Monitor => {
                self.resume_live_monitoring();
                if page == Page::Processes {
                    // Saved filters and selection are reconciled against
                    // the next complete inventory by exact creation time.
                    self.open_processes(context);
                }
            }
            Page::History => self.request_history_list(context),
            Page::Ai if self.shell.settings.ai_enabled => {
                let _ = self.dispatch(AppCommand::RequestProviderStatus);
                self.request_active_provider_model_refresh(false);
            }
            Page::Ai => {}
            Page::Diagnostics | Page::Issues => {}
        }
    }

    /// Resume one-second sampling for a live surface.
    ///
    /// A pause the *lifecycle* imposed is only lifted once the window is
    /// usable again, so entering the page while minimized keeps the collector
    /// idle and records the intent instead.
    fn resume_live_monitoring(&mut self) {
        if self
            .app
            .as_ref()
            .is_some_and(|app| !app.snapshot().monitor.paused)
        {
            let _ = self.dispatch(AppCommand::MonitorRefresh);
        }
    }

    // ---- live monitoring surfaces ------------------------------------------

    pub(crate) fn refresh_current_page(&mut self, context: &ComponentContext<Self>) {
        match self.shell.page {
            Page::Ai if !self.shell.settings.ai_enabled => {
                self.shell.status = "AI insights are turned off".to_string();
            }
            Page::Ai => {
                let accepted = self
                    .dispatch(AppCommand::RequestProviderStatus)
                    .is_accepted();
                self.request_active_provider_model_refresh(true);
                self.shell.status = if accepted {
                    "Checking AI providers…".to_string()
                } else {
                    self.ai.status_error.clone().unwrap_or_else(|| {
                        "Native AI provider discovery is unavailable".to_string()
                    })
                };
            }
            // Findings is part of PC health: after a scan, refresh re-checks
            // the problems from the latest completed scan.
            Page::Issues | Page::Diagnostics
                if !self.diagnostics.busy() && !self.diagnostics.results.is_empty() =>
            {
                self.shell.status = if self.shell.deterministic_visual {
                    "Visual fixture mode · live issue refresh disabled".to_string()
                } else if self.diagnostics.results.is_empty() {
                    "Run a completed scan before refreshing issues".to_string()
                } else if self.request_issue_refresh(context) {
                    crate::app::consts::REFRESHING_ISSUES.to_string()
                } else {
                    self.issues
                        .error
                        .clone()
                        .unwrap_or_else(|| "Native issue detection is unavailable".to_string())
                };
            }
            Page::History => {
                self.request_history_list(context);
            }
            Page::Diagnostics | Page::Issues => {
                self.shell.status = if self.diagnostics.busy() {
                    "A diagnostic scan is already running".to_string()
                } else {
                    "Run Quick Scan or Full Scan to refresh diagnostic results".to_string()
                };
            }
            Page::Monitor if self.monitor.watching_connections => {
                self.route_monitor(
                    crate::screens::monitor::state::MonitorMsg::RequestNetworkConnections,
                    context,
                );
            }
            Page::Monitor | Page::Processes => {
                let accepted = self.dispatch(AppCommand::MonitorRefresh).is_accepted();
                if self.shell.page == Page::Processes {
                    let _ = self.dispatch(AppCommand::Processes(
                        wfdiag_app::domain::processes::Command::Refresh,
                    ));
                }
                self.shell.status = if accepted {
                    format!("{} refresh requested", self.shell.page.nav_label())
                } else {
                    "Native monitoring refresh is unavailable".to_string()
                };
            }
        }
    }

    // ---- tray ---------------------------------------------------------------

    pub(crate) fn handle_tray_command(&mut self, command: u8, context: &ComponentContext<Self>) {
        match command {
            window::TRAY_COMMAND_SHOW => match instance::main_window_hwnd() {
                Some(target) => {
                    // Honor the intent captured when the user opened the menu
                    // (or left-clicked), not live visibility at drain time.
                    if window::take_tray_menu_intent() == window::TRAY_MENU_INTENT_HIDE {
                        window::hide(target);
                    } else {
                        window::restore(target);
                    }
                }
                None => instance::activate_main_window(),
            },
            window::TRAY_COMMAND_MARK
            | window::TRAY_COMMAND_FINISH
            | window::TRAY_COMMAND_DISCARD => {
                use wfdiag_app::domain::performance::TrayRecordingAction;
                let operation = match command {
                    window::TRAY_COMMAND_MARK => TrayRecordingAction::Mark,
                    window::TRAY_COMMAND_FINISH => TrayRecordingAction::Stop,
                    _ => TrayRecordingAction::Discard,
                };
                let outcome = self.dispatch(AppCommand::TrayRecording(operation));
                self.report_rejection(&outcome);
            }
            window::TRAY_COMMAND_QUICK_SCAN => {
                self.transition_to_page(Page::Diagnostics);
                self.begin_diagnostic_scan(ScanKind::Quick);
            }
            window::TRAY_COMMAND_EXIT => {
                // Close for real, not to tray.
                if !self.close_for_real(context, Successor::NextLaunch)
                    && let Some(target) = instance::main_window_hwnd()
                {
                    // Reactor declined the close (never seen in practice).
                    // The engine is gone, so the tray menu has nothing left
                    // to drive: drop the icon.
                    window::remove_tray_icon(target);
                }
            }
            _ => (),
        }
    }

    /// The one way this window closes for real: the title-bar close, the
    /// tray's Exit and the hand-off to an elevated copy all end here.
    ///
    /// The engine is stopped first, which waits for the History writes
    /// already queued, and the window is hidden while that happens so a slow
    /// worker never leaves a frozen window on screen. Returns `false` when
    /// Reactor refused the close.
    pub(crate) fn close_for_real(
        &mut self,
        context: &ComponentContext<Self>,
        successor: Successor,
    ) -> bool {
        self.sync_task_exit_state();
        // Typed Settings text not yet written goes before the engine stops;
        // the settings worker finishes queued writes when it is joined.
        self.send_settings_edit();
        if successor == Successor::NextLaunch
            && self
                .processes
                .exit_review(crate::screens::processes::state::Exit::Close)
        {
            window::abandon_close_request();
            if let Some(target) = instance::main_window_hwnd() {
                window::restore(target);
            }
            return true;
        }
        // From here until the process exits this copy has no window but
        // still holds the single-instance lock. A launch in that time waits
        // for it and takes over, instead of asking it to come forward. The
        // announcement is made before the window is hidden, so a launch that
        // comes after the window went can already see it.
        //
        // Not when an elevated copy is already waiting for the lock: an
        // ordinary launch must not be invited to race it for the lock, and
        // the user gets that copy's window either way.
        if successor == Successor::NextLaunch {
            instance::announce_closing(crate::app::consts::INSTANCE_ID);
        }
        let target = instance::main_window_hwnd();
        if let Some(target) = target {
            window::hide(target);
        }
        // Zero in a release build. The exit gate holds a validation build
        // here to start another copy while this one is closing.
        let hold = crate::fixtures::knobs::close_hold();
        if !hold.is_zero() {
            std::thread::sleep(hold);
        }
        self.begin_engine_shutdown();
        window::request_forced_close();
        if context.close_window() {
            return true;
        }
        // Disarm the forced close so a later title-bar close still honours
        // close-to-tray (#197), and let the next close ask again. With the
        // engine stopped that close goes straight through.
        instance::withdraw_closing();
        window::cancel_forced_close();
        window::abandon_close_request();
        if let Some(target) = target {
            window::restore(target);
        }
        self.shell.status = "This window could not close · close it again to exit".to_string();
        false
    }

    /// Stop the engine and reap its workers inside the shutdown budget.
    pub(crate) fn begin_engine_shutdown(&mut self) {
        let _ = self.dispatch(AppCommand::Shutdown);
        // From here a close is the window's own again.
        window::set_shell_closes(false);
        window::set_exit_flush(None);
        if let Some(app) = self.app.take() {
            self.app_events = None;
            let report = app.shutdown(crate::app::consts::ENGINE_SHUTDOWN_BUDGET);
            if !report.is_clean() {
                self.shell.status =
                    "Some background work did not stop inside its budget".to_string();
            }
        }
    }
}
