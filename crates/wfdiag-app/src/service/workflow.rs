//! User-reviewed plans. This service chooses the next eligible step, but
//! execution still goes through the normal scan runtime and action broker.

use super::{AppService, DispatchOutcome, RejectReason};
use crate::domain::{
    tools::{Availability, Target},
    workflow::{Decision, Operation, Phase, Ticket, Workflow},
};
use crate::{ActionEvent, AppEvent, ChatEvent, SnapshotChanges};
mod checks;
use checks::{Batch, ScanScope};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    Manual,
    Assistant,
}

use wfdiag_native_issues::IssueStatus;
use wfdiag_native_remediation::runtime::ActionRunStatus;

#[derive(Default)]
pub(super) struct Run {
    pub(super) reply: Option<String>,
    scope: Option<ScanScope>,
    pub(super) preparing: Option<super::RequestId>,
    pub(super) abandoned_review: Option<super::RequestId>,
    batch: Option<Batch>,
    pub(super) proposal: Option<String>,
    action_id: Option<String>,
    awaiting_verification: bool,
}

fn busy(message: &str) -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::Busy {
        detail: message.into(),
    })
}

impl AppService {
    fn stop_workflow(&mut self) {
        if self.workflow.batch.is_some() && self.scan.is_busy() {
            let _ = self.cancel_scan();
        }
        // A broker reply can already be in transit. Never leave a matching
        // but unapproved preview on screen after this plan was stopped.
        let abandoned_review = self
            .workflow
            .preparing
            .take()
            .or(self.workflow.abandoned_review);
        if let Some(id) = self.workflow.proposal.take()
            && self.workflow.action_id.is_none()
            && self
                .snapshot
                .actions
                .review
                .iter()
                .chain(self.snapshot.actions.repair_confirmation.iter())
                .any(|p| p.proposal_id == id)
        {
            let _ = self.discard_proposal(&id);
        }
        self.workflow = Run {
            abandoned_review,
            ..Run::default()
        };
    }

    pub(super) fn clear_workflow(&mut self) {
        self.stop_workflow();
        self.snapshot.ai.workflow = None;
        self.queue.mark_changes(SnapshotChanges::AI_CHAT);
    }

    pub(super) fn planning_chat(&self) -> bool {
        self.chat_attempt
            .as_ref()
            .is_some_and(|a| a.evidence.planning.is_some())
    }

    pub(super) fn prepare_workflow(&mut self, prompt: &str) -> DispatchOutcome {
        let prompt = prompt.trim();
        if prompt.is_empty() || prompt.chars().count() > 4000 {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "Describe a task in 1 to 4,000 characters.".into(),
            });
        }
        if self.snapshot.ai.summary_only {
            return busy("Start a new conversation to plan tasks outside this reviewed summary.");
        }
        let local = crate::domain::workflow::local_command(prompt);
        let progress = local
            .as_ref()
            .is_some_and(|s| s.operation == Operation::Open(Target::Progress));
        if self.snapshot.ai.workflow.is_some()
            || self.chat_pending.is_some()
            || self.snapshot.ai.chat.full_scan_request.is_some()
            || self.chat_consent.is_some()
            || self.chat_policy_write.is_some()
            || self.pending_intent.is_some()
            || self.snapshot.ai.review.is_some()
            || (!progress && (self.scan.is_busy() || self.issues.pending().is_some()))
        {
            return busy("Finish the current request or close the open plan first.");
        }
        if !self.snapshot.settings.ai_enabled || (self.snapshot.provider_loading && local.is_none())
        {
            return busy("Enable the assistant and wait for an available provider.");
        }
        if let Some(step) = local {
            let Some(turn) = self.chat_turns.issue() else {
                return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
            };
            let summary = format!(
                "{} · Prepared on this PC. Review before starting.",
                step.label
            );
            self.chat_turn = Some(turn);
            let mut plan = Workflow::new(turn.get(), vec![step]);
            self.describe_workflow(&mut plan);
            plan.status = "Prepared on this PC. Nothing was sent to a provider or started.".into();
            self.snapshot.ai.workflow = Some(plan);
            self.snapshot.ai.chat = crate::snapshot_ai::ChatSnapshot {
                text: summary.clone(),
                finish_reason: Some("stop".into()),
                ..Default::default()
            };
            self.queue
                .push(AppEvent::Chat(ChatEvent::LocalPlan { summary }));
            return DispatchOutcome::accepted();
        }
        self.begin_chat_turn(prompt.to_owned(), None, true)
    }

    /// Parse only a complete, isolated provider response. The canonical
    /// UI labels are also the only output added to the chat transcript.
    pub(super) fn finish_workflow_plan(&mut self, finish: &str) -> String {
        let raw = self.workflow.reply.take().unwrap_or_default();
        let Some(attempt) = self.chat_attempt.as_ref() else {
            return "Plan unavailable.".into();
        };
        let Some(menu) = attempt.evidence.planning.as_ref() else {
            return "Plan unavailable.".into();
        };
        if finish != "stop" || !self.snapshot.settings.ai_enabled || self.snapshot.ai.summary_only {
            return "The plan did not complete. Nothing was started.".into();
        }
        match menu.parse(attempt.turn, &raw) {
            Ok(mut plan) => {
                self.describe_workflow(&mut plan);
                let n = plan.steps.len();
                let steps = plan
                    .steps
                    .iter()
                    .enumerate()
                    .map(|(i, s)| format!("{}. {}", i + 1, s.label))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.snapshot.ai.workflow = Some(plan);
                format!(
                    "Prepared {n} step{}. Review the plan before starting.\n\n{steps}",
                    if n == 1 { "" } else { "s" }
                )
            }
            Err(message) => message.to_owned(),
        }
    }

    pub(super) fn decide_workflow(
        &mut self,
        ticket: Ticket,
        decision: Decision,
    ) -> DispatchOutcome {
        let Some(mut plan) = self.snapshot.ai.workflow.take() else {
            return DispatchOutcome::Ignored {
                detail: "No plan is pending.",
            };
        };
        if plan.ticket != ticket || self.terminating {
            self.snapshot.ai.workflow = Some(plan);
            return DispatchOutcome::Ignored {
                detail: "The plan has changed. Review the current step.",
            };
        }
        if decision == Decision::Close && plan.phase.finished() {
            if self
                .chat_turn
                .is_some_and(|turn| plan.belongs_to_turn(turn.get()))
            {
                self.snapshot.ai.chat.text = plan.report();
            }
            self.clear_workflow();
            return DispatchOutcome::accepted();
        }
        let outcome = match decision {
            Decision::Stop if !plan.phase.finished() => {
                self.stop_workflow();
                let reason = match plan.phase {
                    Phase::Review if plan.current == 0 => "Plan cancelled. Nothing ran.",
                    Phase::Reviewing => {
                        "Plan stopped. An already approved action may still finish."
                    }
                    Phase::Checking => "Plan stopped. Active checks may take a moment to finish.",
                    _ => "Plan stopped. No more steps will start.",
                };
                plan.transition(Phase::Stopped, reason);
                DispatchOutcome::accepted()
            }
            Decision::Skip
                if matches!(
                    plan.phase,
                    Phase::Ready | Phase::Blocked | Phase::AtControl | Phase::Connectivity
                ) =>
            {
                plan.finish_step("Skipped by you");
                DispatchOutcome::accepted()
            }
            Decision::Advance if !plan.phase.finished() && !plan.phase.busy() => {
                let progress = plan.phase != Phase::AtControl
                    && plan
                        .next()
                        .is_some_and(|s| s.operation == Operation::Open(Target::Progress));
                if self.workflow_busy() && !progress {
                    busy("Finish the current scan, review or action before continuing.")
                } else {
                    self.run_plan_step(&mut plan);
                    DispatchOutcome::accepted()
                }
            }
            _ => DispatchOutcome::Ignored {
                detail: "This choice no longer applies to the plan.",
            },
        };
        self.snapshot.ai.workflow = Some(plan);
        self.queue.mark_changes(SnapshotChanges::AI_CHAT);
        outcome
    }

    fn workflow_busy(&self) -> bool {
        !self.snapshot.settings.ai_enabled
            || self.snapshot.ai.summary_only
            || self.scan.is_busy()
            || self.issues.pending().is_some()
            || self.automation.active()
            || self.after_scan_pending.is_some()
            || self.chat_consent.is_some()
            || self.chat_policy_write.is_some()
            || self.report_pending.is_some()
            || self.analysis_pending.is_some()
            || self.snapshot.actions.active_run.is_some()
            || self.chat_pending.is_some()
            || self.pending_intent.is_some()
            || self.snapshot.ai.review.is_some()
            || self.snapshot.ai.chat.full_scan_request.is_some()
            || self.action_pending.is_some()
            || self.verification.is_some()
            || self.snapshot.actions.review.is_some()
            || self.snapshot.actions.repair_confirmation.is_some()
            || self.snapshot.processes.busy.is_some()
            || self.snapshot.processes.review.is_some()
    }

    fn run_plan_step(&mut self, plan: &mut Workflow) {
        if plan.phase == Phase::AtControl {
            plan.finish_step("Reviewed manually · outcome not verified by WFDiag");
            if plan.phase.finished() {
                return;
            }
            self.continue_checks(plan);
            return;
        }
        let Some(step) = plan.next() else {
            return;
        };
        match step.operation.clone() {
            Operation::Check(_) | Operation::Scan(_) => self.run_plan_checks(plan),
            Operation::Review(id) => self.review_plan_action(plan, &id),
            Operation::Open(target) => self.open_plan_control(plan, target),
        }
    }

    fn open_plan_control(&mut self, plan: &mut Workflow, target: Target) {
        let state = Availability {
            scanning: self.scan.is_busy(),
            results: !self.scan.snapshot().results.is_empty(),
            assessed: self.findings_current(),
            has_case: self.snapshot.guidance.current.is_some(),
            assistant: self.snapshot.settings.ai_enabled,
            share: self.findings_current(),
            ..Availability::default()
        };
        if let Some(reason) = target.unavailable(state) {
            plan.transition(Phase::Blocked, reason);
            return;
        }
        plan.transition(Phase::AtControl,"Use the normal controls, then return here to continue. WFDiag will not assume you made a change.");
        self.queue
            .push(AppEvent::Chat(ChatEvent::OpenWorkflowControl { target }));
    }

    fn review_plan_action(&mut self, plan: &mut Workflow, id: &str) {
        let Some(action) = self.snapshot.remediations.iter().find(|r| r.id == id) else {
            plan.transition(Phase::Blocked, "That action is unavailable.");
            return;
        };
        let issue = if action.maintenance {
            None
        } else {
            let mut matches = self.snapshot.issues.iter().filter(|i| {
                i.status == IssueStatus::Detected
                    && i.remediation.as_ref().is_some_and(|r| r.id == id)
            });
            let Some(issue) = matches.next() else {
                plan.transition(
                    Phase::Blocked,
                    "This action needs a matching current finding. Review Findings or skip it.",
                );
                return;
            };
            if matches.next().is_some() {
                plan.transition(
                    Phase::Blocked,
                    "More than one finding matches. Choose the intended finding in Findings.",
                );
                return;
            }
            Some(issue.id.clone())
        };
        let result = self.prepare_remediation(id.into(), issue);
        if result.is_accepted() {
            self.workflow.proposal = None;
            self.workflow.action_id = None;
            self.workflow.preparing = self.action_pending;
            self.workflow.awaiting_verification = false;
            plan.transition(
                Phase::Reviewing,
                "Waiting for the separate action review and its result.",
            );
        } else {
            plan.transition(
                Phase::Blocked,
                "The action could not be prepared. Review the current findings.",
            );
        }
    }

    fn continue_checks(&mut self, plan: &mut Workflow) {
        if matches!(
            plan.next().map(|step| &step.operation),
            Some(Operation::Check(_) | Operation::Scan(_))
        ) && !self.workflow_busy()
        {
            self.run_plan_checks(plan);
        }
    }

    pub(super) fn advance_workflow(&mut self, events: &[AppEvent]) {
        let Some(phase) = self.snapshot.ai.workflow.as_ref().map(|p| p.phase) else {
            return;
        };
        if self.terminating || !phase.busy() {
            return;
        }
        let Some(mut plan) = self.snapshot.ai.workflow.take() else {
            return;
        };
        let before = plan.ticket;
        if phase == Phase::Checking {
            self.update_plan_checks(&mut plan, events);
        } else {
            self.update_plan_action(&mut plan, events);
        }
        if plan.ticket != before {
            self.queue.mark_changes(SnapshotChanges::AI_CHAT);
        }
        self.snapshot.ai.workflow = Some(plan);
    }

    fn update_plan_action(&mut self, plan: &mut Workflow, events: &[AppEvent]) {
        for event in events {
            let AppEvent::Action(event) = event else {
                continue;
            };
            match event {
                ActionEvent::Approved { run_id, summary }
                    if self.workflow.proposal.as_ref() == Some(&summary.proposal_id) =>
                {
                    self.workflow.action_id = Some(run_id.clone());
                    plan.transition(
                        Phase::Reviewing,
                        "The approved action is running. Wait for the result.",
                    );
                }
                ActionEvent::Summary { summary }
                    if self.workflow.action_id.as_ref() == Some(&summary.run_id)
                        && self.workflow.proposal.as_ref() == Some(&summary.proposal_id) =>
                {
                    let rechecking = self.verification.is_some() || events.iter().any(|event| {
                        matches!(event, AppEvent::Action(ActionEvent::Verified {run_id,..}) if *run_id==summary.run_id)
                    });
                    if summary.status == ActionRunStatus::Succeeded && rechecking {
                        self.workflow.awaiting_verification = true;
                        plan.transition(
                            Phase::Reviewing,
                            "Action finished. Rechecking the original finding.",
                        );
                        continue;
                    }
                    let text = match summary.status {
                        ActionRunStatus::Succeeded => {
                            "Action completed · no verified change reported"
                        }
                        ActionRunStatus::Failed => "Action failed",
                        ActionRunStatus::Partial => "Action partly completed",
                        ActionRunStatus::Cancelled => "Action cancelled",
                        _ => continue,
                    };
                    plan.finish_step(text);
                    if !plan.phase.finished() {
                        plan.transition(
                            Phase::Ready,
                            "Review the action result before continuing.",
                        );
                    }
                    return;
                }
                ActionEvent::Verified {
                    run_id,
                    resolved,
                    unresolved,
                    not_rechecked,
                } if self.workflow.action_id.as_ref() == Some(run_id) => {
                    self.workflow.awaiting_verification = false;
                    plan.finish_step(format!(
                        "Rechecked · {} cleared · {} still detected · {} unverified",
                        resolved.len(),
                        unresolved.len(),
                        not_rechecked.len()
                    ));
                    return;
                }
                ActionEvent::Discarded { proposal_id }
                    if self.workflow.proposal.as_ref() == Some(proposal_id) =>
                {
                    plan.transition(
                        Phase::Blocked,
                        "Action dismissed. You can skip or review it again.",
                    );
                    return;
                }
                ActionEvent::Rejected { message }
                    if self.action_pending.is_none()
                        && self.snapshot.actions.review.is_none()
                        && self.snapshot.actions.repair_confirmation.is_none() =>
                {
                    plan.transition(Phase::Blocked, message.clone());
                    return;
                }
                _ => {}
            }
        }
        // Worker failure, a stale proposal or failed verification can
        // terminate a request without leaving a review or a result.
        if self.action_pending.is_none()
            && self.verification.is_none()
            && self.snapshot.actions.review.is_none()
            && self.snapshot.actions.repair_confirmation.is_none()
            && self.snapshot.actions.active_run.is_none()
        {
            if self.workflow.awaiting_verification {
                plan.finish_step("Action completed · verification unavailable");
                self.workflow.awaiting_verification = false;
            } else {
                plan.transition(
                    Phase::Blocked,
                    "The action is no longer pending. Review the latest results before retrying.",
                );
            }
        }
    }
}
