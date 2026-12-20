//! The root's dispatcher: screen messages in, [`Effect`]s out.
//!
//! Every per-screen message arm in [`WfdiagShell::update`] is one line that
//! lands here. The screen mutates only its own state through a
//! [`crate::app::screen::ScreenCx`]; anything it needs the shell to do comes
//! back as an [`Effect`] and is applied, in order, by [`WfdiagShell::apply_effects`].

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::screen::{Effect, ScanFacts, route_screen};
use crate::app::state::{AiMode, Page};
use crate::dialogs::action_review::state::ActionReviewMsg;
use crate::dialogs::notice::state::{NoticeKind, NoticeRequest};
use crate::platform::external::{reveal_in_explorer, write_text_to_clipboard};
use crate::platform::notifications;
use crate::screens::ai::state::AiMsg;
use crate::screens::diagnostics::state::DiagnosticsMsg;
use crate::screens::history::state::HistoryMsg;
use crate::screens::issues::state::IssuesMsg;
use crate::screens::monitor::state::MonitorMsg;
use crate::screens::processes::state::ProcessesMsg;
use wfdiag_app::AppEvent;
use wfdiag_app::ports::monitor::ProcessSortKey;
use wfdiag_native_issues::next_steps::InAppAction;
use windows_reactor::*;

impl WfdiagShell {
    /// The scan facts every screen may read while it updates.
    pub(crate) fn scan_facts(&self) -> ScanFacts {
        ScanFacts {
            busy: self.diagnostics.busy(),
            has_results: !self.diagnostics.results.is_empty(),
            session_id: self.diagnostics.visible_session_id().map(str::to_string),
        }
    }

    /// Perform the work a screen asked for, in the order it asked.
    pub(crate) fn apply_effects(&mut self, effects: Vec<Effect>, context: &ComponentContext<Self>) {
        for effect in effects {
            match effect {
                Effect::Dispatch(command) => {
                    let _ = self.dispatch(command);
                }
                Effect::Status(text) => self.shell.status = text,
                Effect::Notice(request) => self.show_notice(request),
                Effect::RevealInExplorer(path) => {
                    if let Err(error) = reveal_in_explorer(&path) {
                        self.shell.status = format!("Could not open the file location · {error}");
                    }
                }
                Effect::NewCriticalToast { title, count } => {
                    if !self.shell.deterministic_visual
                        && self.shell.settings.show_notifications
                        && let Err(error) = notifications::request_new_critical_toast(&title, count)
                    {
                        self.report_notification_failure(error);
                    }
                }
                Effect::OpenWorkflowControl(target) => self.open_tool(target, context),
                Effect::Transition(page) => {
                    self.transition_to_page(page);
                }
                Effect::OpenRecorder(link) => {
                    if self.shell.page == Page::Diagnostics
                        && !self.shell.deterministic_visual
                        && self
                            .app
                            .as_ref()
                            .is_some_and(|app| link.return_to(app.snapshot()).is_some())
                    {
                        self.monitor.visit = Some(link);
                        self.navigate_to_page(Page::Monitor, context);
                    } else {
                        self.shell.status =
                            "Return to the current assessment before opening its recorder.".into();
                    }
                }
                Effect::ReturnFromRecorder(link) => {
                    use crate::screens::diagnostics::state::GuideTab;
                    use wfdiag_app::domain::recording_link::ReturnTo;
                    if self.shell.page != Page::Monitor
                        || self.monitor.visit.as_ref() != Some(&link)
                    {
                        continue;
                    }
                    let Some(original) = self
                        .app
                        .as_ref()
                        .and_then(|app| link.return_to(app.snapshot()))
                    else {
                        self.shell.status =
                            "The original assessment is no longer available.".into();
                        self.monitor.visit = None;
                        continue;
                    };
                    self.diagnostics.tab = match original {
                        ReturnTo::Health => GuideTab::Health,
                        ReturnTo::Application => GuideTab::Applications,
                    };
                    self.transition_to_page(Page::Diagnostics);
                }
                Effect::ShowProcesses(action) => {
                    self.processes.focus(match action {
                        InAppAction::ProcessesByCpu => ProcessSortKey::CpuPercent,
                        InAppAction::ProcessesByMemory => ProcessSortKey::MemoryMb,
                    });
                    self.navigate_to_page(Page::Processes, context);
                }
                Effect::BeginScan(kind) => self.begin_diagnostic_scan(kind),
                Effect::BeginTargetedScan(task_ids) => self.begin_targeted_checks(task_ids),
                Effect::AskAi { prompt } => {
                    self.transition_to_page(Page::Ai);
                    self.ai.mode = AiMode::Assistant;
                    self.begin_chat_send(prompt, context);
                }
                Effect::RestartAsAdmin => self.request_admin_relaunch(),
                Effect::CopyText { text, label } => match write_text_to_clipboard(&text) {
                    Ok(()) => {
                        self.shell.status = format!("{label} copied to the clipboard");
                        self.show_notice(NoticeRequest::new(
                            NoticeKind::Success,
                            "Copied",
                            format!("{label} is on the clipboard"),
                        ));
                    }
                    Err(error) => {
                        self.shell.status = format!("Could not copy {label} · {error}");
                        self.show_notice(NoticeRequest::new(
                            NoticeKind::Error,
                            "Copy failed",
                            error.to_string(),
                        ));
                    }
                },
                Effect::StageRemediation {
                    remediation_id,
                    issue_id,
                } => self.stage_chat_remediation(remediation_id, issue_id, context),
            }
        }
    }

    pub(crate) fn route_monitor(&mut self, message: MonitorMsg, context: &ComponentContext<Self>) {
        route_screen!(self, context, monitor.update(message));
    }

    pub(crate) fn resolve_task_exit(
        &mut self,
        leaving: Option<&[wfdiag_app::domain::processes::core::Key]>,
        context: &ComponentContext<Self>,
    ) {
        use crate::screens::processes::state::Exit;
        self.sync_task_exit_state();
        if let Some(target) = self.processes.finish_exit(leaving) {
            match target {
                Exit::Close => {
                    self.close_for_real(context, super::lifecycle::Successor::NextLaunch);
                }
                Exit::Elevate => self.request_admin_relaunch(),
            }
        }
    }

    pub(crate) fn route_processes(
        &mut self,
        message: ProcessesMsg,
        context: &ComponentContext<Self>,
    ) {
        if let ProcessesMsg::LeaveSuspended(keys) = &message {
            self.resolve_task_exit(Some(keys), context);
        } else {
            route_screen!(self, context, processes.update(message));
        }
    }

    pub(crate) fn route_ai(&mut self, message: AiMsg, context: &ComponentContext<Self>) {
        if matches!(message, AiMsg::StreamTick) {
            self.ai.stream_timer = None;
        }
        route_screen!(self, context, ai.update(message));
        self.sync_ai_stream_timer(context);
    }

    pub(crate) fn sync_ai_stream_timer(&mut self, context: &ComponentContext<Self>) {
        // The typewriter is for a reader. Off the assistant page or with the
        // window hidden, the text goes in at once, and no 60 Hz timer
        // re-renders the shell for an answer nobody sees.
        let reading = crate::app::policy::chat_stream_visible(
            if self.shell.assistant_open {
                Page::Ai
            } else {
                self.shell.page
            },
            self.ai.mode,
            crate::platform::window::lifecycle_snapshot(),
        );
        if !reading {
            self.ai.flush_pending_stream();
        }
        if self.ai.pending_stream_chars.is_empty() {
            self.ai.stream_timer = None;
        } else if self.ai.stream_timer.is_none() {
            self.ai.stream_timer = Some(context.set_timeout(
                std::time::Duration::from_millis(16),
                crate::app::message::Message::Ai(AiMsg::StreamTick),
            ));
        }
    }

    /// Send one prompt to the assistant from shell-owned orchestration.
    pub(crate) fn begin_chat_send(&mut self, prompt: String, context: &ComponentContext<Self>) {
        route_screen!(self, context, ai.begin_chat_send(prompt));
    }

    /// Recompute from the monotonic clock when visible. Navigating away,
    /// minimizing, or completing the scan drops the one-shot timer.
    pub(crate) fn sync_scan_clock(&mut self, context: &ComponentContext<Self>) {
        if self.diagnostics.activity.is_none()
            || self.shell.page != Page::Diagnostics
            || !crate::app::policy::scan_clock_visible(crate::platform::window::lifecycle_snapshot())
        {
            self.diagnostics.clock = None;
        } else if self.diagnostics.clock.is_none() {
            self.diagnostics.clock = Some(context.set_timeout(
                std::time::Duration::from_secs(1),
                crate::app::message::Message::Diagnostics(DiagnosticsMsg::Elapsed),
            ));
        }
    }

    pub(crate) fn route_diagnostics(
        &mut self,
        message: DiagnosticsMsg,
        context: &ComponentContext<Self>,
    ) {
        if matches!(
            message,
            DiagnosticsMsg::Section(_) | DiagnosticsMsg::Inspect(_)
        ) {
            self.navigator.panel = None;
        }
        route_screen!(self, context, diagnostics.update(message));
    }

    pub(crate) fn route_issues(&mut self, message: IssuesMsg, context: &ComponentContext<Self>) {
        route_screen!(self, context, issues.update(message));
    }

    pub(crate) fn route_action_review(
        &mut self,
        message: ActionReviewMsg,
        context: &ComponentContext<Self>,
    ) {
        route_screen!(self, context, action_review.update(message));
    }

    /// Ask the Issues screen to re-detect from shell-owned orchestration
    /// (the Refresh command and the palette).
    pub(crate) fn request_issue_refresh(&mut self, context: &ComponentContext<Self>) -> bool {
        let mut effects = Vec::new();
        let accepted = {
            let scan = ScanFacts {
                busy: self.diagnostics.busy(),
                has_results: !self.diagnostics.results.is_empty(),
                session_id: self.diagnostics.visible_session_id().map(str::to_string),
            };
            let mut cx = crate::app::screen::ScreenCx::new(
                &self.shell,
                scan,
                self.app.as_mut(),
                &mut effects,
            );
            self.issues.request_refresh(&mut cx)
        };
        self.apply_effects(effects, context);
        accepted
    }

    /// Stage the remediation the assistant asked for, through the normal
    /// Issues-page prepare/approve flow.
    pub(crate) fn stage_chat_remediation(
        &mut self,
        remediation_id: String,
        issue_id: Option<String>,
        context: &ComponentContext<Self>,
    ) {
        route_screen!(
            self,
            context,
            issues.run_assistant_remediation(remediation_id, issue_id)
        );
    }

    pub(crate) fn route_history(&mut self, message: HistoryMsg, context: &ComponentContext<Self>) {
        route_screen!(self, context, history.update(message));
    }

    /// Ask the History screen to reload the scan list from shell-owned
    /// orchestration (navigation, Refresh, and a finalized scan).
    pub(crate) fn request_history_list(&mut self, context: &ComponentContext<Self>) {
        route_screen!(self, context, history.request_list());
    }

    /// Start or update the one foreground process reader.
    pub(crate) fn open_processes(&mut self, context: &ComponentContext<Self>) {
        route_screen!(self, context, processes.open());
    }

    /// Hand one engine fact to every interested screen.
    pub(crate) fn fan_out_app_event(&mut self, event: &AppEvent, context: &ComponentContext<Self>) {
        route_screen!(self, context, monitor.on_app_event(event));
        if let AppEvent::Processes(n) = event {
            self.processes.notice(n);
        }
        route_screen!(self, context, history.on_app_event(event));
        route_screen!(self, context, diagnostics.on_app_event(event));
        route_screen!(self, context, issues.on_app_event(event));
        route_screen!(self, context, ai.on_app_event(event));
    }
}
