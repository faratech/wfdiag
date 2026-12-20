//! Local review and completion tracking for the built-in scan runtime.
//! Only one accepted transaction can release a batch of plan steps.

use super::{
    AppEvent, AppService, DispatchOutcome, Operation, Origin, Phase, SnapshotChanges, Workflow,
};
use crate::{
    ScanEvent,
    domain::scan::{task_allowed_by_privacy, task_runnable},
};
use wfdiag_native_diagnostics::ScanKind;

const PERMISSION: &str = "This test contacts your router, 1.1.1.1 and 8.8.8.8 on port 443, and resolves www.msftconnecttest.com. Allow it for this step only? Your settings will not change.";

#[derive(PartialEq, Eq)]
pub(super) struct ScanScope {
    permissions: (bool, bool),
    history: (bool, bool),
    quick_tasks: Option<Vec<String>>,
    session: Option<String>,
}

pub(super) struct Batch {
    kind: ScanKind,
    tasks: Vec<String>,
    overlay: Option<String>,
    started: Option<String>,
    committed: Option<String>,
}

impl Batch {
    fn observe(&mut self, event: &ScanEvent) {
        match event {
            ScanEvent::Started {
                session_id, kind, ..
            } if *kind == self.kind => {
                self.started = Some(session_id.clone());
            }
            ScanEvent::Committed { session_id, .. }
                if self.overlay.is_none() && self.started.as_ref() == Some(session_id) =>
            {
                self.committed = Some(session_id.clone());
            }
            ScanEvent::TargetedCommitted {
                session_id,
                task_ids,
            } if self.started.is_some()
                && self.overlay.as_ref() == Some(session_id)
                && task_ids.len() == self.tasks.len()
                && self.tasks.iter().all(|id| task_ids.contains(id)) =>
            {
                self.committed = Some(session_id.clone());
            }
            _ => {}
        }
    }
}

impl AppService {
    fn plan_scan_scope(&self) -> ScanScope {
        let settings = &self.snapshot.settings;
        ScanScope {
            permissions: (self.snapshot.is_admin(), settings.network_tests_enabled),
            history: (
                settings.auto_save && settings.retain_history,
                self.snapshot.next_scan_private,
            ),
            quick_tasks: settings.quick_scan_tasks.clone(),
            session: self.scan.committed_snapshot().session_id.clone(),
        }
    }

    fn scan_storage_label(&self) -> &'static str {
        if self.snapshot.next_scan_private {
            "The next new scan stays private."
        } else if self.snapshot.settings.auto_save && self.snapshot.settings.retain_history {
            "New scans are saved to History."
        } else {
            "New scans are not saved to History."
        }
    }

    pub(in crate::service) fn assistant_scan_summary(&self, kind: ScanKind) -> String {
        let (selected, skipped) = self.scan_targets(kind, None, false);
        let probes = if selected
            .iter()
            .any(|id| !task_allowed_by_privacy(id, false))
        {
            " Includes a connection test outside this PC."
        } else {
            ""
        };
        format!(
            "{} checks · {} skipped. Replaces current results. {}{probes}",
            selected.len(),
            skipped.len(),
            self.scan_storage_label()
        )
    }

    pub(super) fn describe_workflow(&mut self, plan: &mut Workflow) {
        self.workflow.scope = Some(self.plan_scan_scope());
        let mut collects = false;
        for step in &mut plan.steps[plan.current..] {
            match &step.operation {
                Operation::Scan(kind) => {
                    collects = true;
                    step.detail = self.assistant_scan_summary(*kind);
                }
                Operation::Check(id) => {
                    collects = true;
                    if !task_allowed_by_privacy(id, false) {
                        step.detail =
                            "Connection test · asks before sending probes outside this PC".into();
                    }
                }
                Operation::Open(_) | Operation::Review(_) => {}
            }
        }
        plan.notice = if collects {
            format!(
                "Consecutive checks run together. Individual checks update the current scan when possible. {} No automatic repairs or additional AI requests.",
                self.scan_storage_label()
            )
        } else {
            "You review each step separately. Opening a screen does not change anything.".into()
        };
    }

    pub(in crate::service) fn start_assistant_scan(
        &mut self,
        kind: ScanKind,
        selection: Option<Vec<String>>,
        once: bool,
    ) -> DispatchOutcome {
        self.start_scan_request(kind, selection, once, Vec::new(), Origin::Assistant)
    }

    pub(in crate::service) fn interrupt_plan_checks(&mut self, origin: Origin) {
        if origin == Origin::Manual
            && self.workflow.batch.take().is_some()
            && let Some(plan) = self.snapshot.ai.workflow.as_mut()
        {
            plan.transition(
                Phase::Blocked,
                "Another scan took over. Review the latest results before continuing.",
            );
            self.queue.mark_changes(SnapshotChanges::AI_CHAT);
        }
    }

    /// Group only an uninterrupted run of permitted local checks.
    /// Isolate a network check, even if the global setting allows it.
    fn check_tasks(&self, plan: &Workflow) -> Vec<String> {
        let mut ids = Vec::new();
        for step in &plan.steps[plan.current..] {
            let Operation::Check(id) = &step.operation else {
                break;
            };
            let Some(task) = self.snapshot.catalog.iter().find(|task| task.id == *id) else {
                break;
            };
            if !task_runnable(task, self.snapshot.is_admin(), true) {
                break;
            }
            if !task_allowed_by_privacy(id, false) {
                if ids.is_empty() && id == "network_path" {
                    ids.push(id.clone());
                }
                break;
            }
            ids.push(id.clone());
        }
        ids
    }

    pub(super) fn run_plan_checks(&mut self, plan: &mut Workflow) {
        if self.workflow.scope.as_ref() != Some(&self.plan_scan_scope()) {
            self.describe_workflow(plan);
            plan.transition(
                Phase::Review,
                "The scan or settings changed. Review the remaining checks again.",
            );
            return;
        }
        let Some(step) = plan.next() else { return };
        let (kind, tasks, probes) = match step.operation {
            Operation::Scan(kind) => {
                let (ids, _) = self.scan_targets(kind, None, false);
                (
                    kind,
                    Vec::new(),
                    ids.iter().any(|id| !task_allowed_by_privacy(id, false)),
                )
            }
            Operation::Check(_) => {
                if self.scan.committed_snapshot().scan_kind == Some(ScanKind::Checklist) {
                    plan.transition(Phase::Blocked,"This session is restricted to its reviewed checklist. Start a new scan before adding other checks.");
                    return;
                }
                let ids = self.check_tasks(plan);
                if ids.is_empty() {
                    plan.transition(Phase::Blocked, "This check is unavailable or needs administrator access. Review its requirements in All tools.");
                    return;
                }
                let network = ids == ["network_path"];
                (ScanKind::Targeted, ids, network)
            }
            _ => return,
        };
        if probes && plan.phase != Phase::Connectivity {
            plan.transition(Phase::Connectivity, PERMISSION);
            return;
        }
        let selection = (!tasks.is_empty()).then(|| tasks.clone());
        let overlay = if kind == ScanKind::Targeted {
            self.scan.committed_snapshot().session_id.clone()
        } else {
            None
        };
        let result =
            self.start_assistant_scan(kind, selection, probes && kind == ScanKind::Targeted);
        if result.is_accepted() {
            self.workflow.batch = Some(Batch {
                kind,
                tasks,
                overlay,
                started: None,
                committed: None,
            });
            self.queue.mark_changes(SnapshotChanges::SCAN);
            plan.transition(
                Phase::Checking,
                "Collecting measurements and assessing results.",
            );
        } else {
            plan.transition(
                Phase::Blocked,
                "The scan could not start with the current settings. No step was completed.",
            );
        }
    }

    pub(super) fn update_plan_checks(&mut self, plan: &mut Workflow, events: &[AppEvent]) {
        let Some(mut batch) = self.workflow.batch.take() else {
            return;
        };
        for event in events {
            if let AppEvent::Scan(event) = event {
                batch.observe(event);
            }
        }
        if self.scan.is_busy() || self.issues.pending().is_some() {
            self.workflow.batch = Some(batch);
            return;
        }
        let scan = self.scan.committed_snapshot();
        if batch.committed.is_none()
            || batch.committed != scan.session_id
            || !self.findings_current()
            || batch.kind != ScanKind::Targeted && scan.scan_kind != Some(batch.kind)
        {
            plan.transition(
                Phase::Blocked,
                "The scan stopped or did not produce a current assessment. No further steps ran.",
            );
            return;
        }
        let mut failed = false;
        if batch.tasks.is_empty() {
            let report = self.snapshot.scan_overview.as_ref();
            let collected = report.map_or(0, |r| r.collected);
            let gaps = report.map_or(0, |r| r.failed + r.timed_out + r.skipped + r.inconclusive);
            let findings = report.map_or(0, |r| r.counts.detected);
            failed = collected == 0 || report.is_some_and(|r| r.failed + r.timed_out > 0);
            let mut outcome = format!(
                "{collected} collected · {gaps} incomplete or skipped · {findings} findings"
            );
            if let Some(first) = report.and_then(|r| r.findings.first()) {
                outcome.push_str(" · ");
                outcome.push_str(&first.title);
            }
            plan.finish_step(outcome);
        } else {
            for id in batch.tasks {
                let Some(row) = scan.results.iter().find(|row| row.task_id == id) else {
                    failed = true;
                    plan.finish_step("Missing result");
                    continue;
                };
                if row.collected_for(&id) {
                    let mut result = format!("Collected in {} ms", row.duration_ms);
                    if let Some(reading) = self
                        .snapshot
                        .guidance
                        .current
                        .as_ref()
                        .and_then(|case| case.task_reading(&id))
                    {
                        result.push_str(" · ");
                        result.push_str(&reading);
                    }
                    plan.finish_step(result);
                } else {
                    failed = true;
                    plan.finish_step(format!(
                        "No conclusive reading · {}",
                        row.status_for(&id).label()
                    ));
                }
            }
        }
        // A committed replacement consumes at most one private-scan choice.
        // Do not silently adopt any other setting edited during collection.
        if let Some(scope) = self.workflow.scope.as_mut() {
            scope.session.clone_from(&scan.session_id);
            if batch.overlay.is_none() && scan.private {
                scope.history.1 = false;
            }
        }
        if failed && !plan.phase.finished() {
            plan.transition(
                Phase::Ready,
                "Some evidence is missing. Review results before continuing.",
            );
        } else if !plan.phase.finished() {
            self.continue_checks(plan);
        }
    }
}
