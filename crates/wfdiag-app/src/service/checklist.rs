//! The renderer can answer one checklist preview. The service alone derives
//! what will run. A checklist does not grant permissions to any other action.
use super::{AppService, DispatchOutcome, RejectReason, ScanKind};
use crate::{
    SnapshotChanges,
    domain::checklist::{Action, Approval, Checklist, PREFIX, Permission},
};

impl AppService {
    pub(super) fn review_saved_checklist(&mut self, ids: &[String]) -> DispatchOutcome {
        self.cases.checklist_continuation = None;
        let text = format!("{PREFIX}{}", ids.join(","));
        self.snapshot.checklist = Checklist::default();
        self.snapshot.checklist.edit(&text);
        self.queue.mark_changes(SnapshotChanges::SCAN);
        self.checklist_action(Action::Review)
    }

    fn checklist_saves(&self) -> bool {
        self.snapshot.settings.retain_history
            && self.snapshot.settings.auto_save
            && !self.snapshot.next_scan_private
    }

    pub(super) fn checklist_action(&mut self, action: Action) -> DispatchOutcome {
        let admin = self.snapshot.is_admin();
        let save = self.checklist_saves();
        let editor = &mut self.snapshot.checklist;
        editor.error = None;
        let result = match action {
            Action::Edit(text) => {
                editor.edit(&text);
                Ok(())
            }
            Action::Toggle(id) => editor.toggle(&id),
            Action::Clear => {
                *editor = Checklist::default();
                self.cases.checklist_continuation = None;
                Ok(())
            }
            Action::Review => editor.preview(&self.snapshot.catalog, admin, save),
            Action::Back => {
                editor.review = None;
                self.cases.checklist_continuation = None;
                Ok(())
            }
            Action::Run(token, permission) => return self.run_checklist(&token, permission),
        };
        if self
            .cases
            .checklist_continuation
            .as_ref()
            .is_some_and(|(mark, _)| editor.review_mark().as_ref() != Some(mark))
        {
            self.cases.checklist_continuation = None;
        }
        match result {
            Ok(()) => DispatchOutcome::accepted(),
            Err(msg) => self.checklist_error(msg),
        }
    }

    pub(super) fn checklist_error(&mut self, message: &str) -> DispatchOutcome {
        self.snapshot.checklist.error = Some(message.to_owned());
        DispatchOutcome::Rejected(RejectReason::Invalid {
            detail: message.to_owned(),
        })
    }

    fn run_checklist(&mut self, token: &Approval, permission: Permission) -> DispatchOutcome {
        if self.pending_intent.is_some()
            || self.automation.active()
            || self.verification.is_some()
            || self.action_pending.is_some()
            || self.scan.is_busy()
        {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "Finish the current operation before starting a checklist.".into(),
            });
        }
        let admin = self.snapshot.is_admin();
        let save = self.checklist_saves();
        // Continue a case only when the user runs the very review it offered.
        let reviewed = self.snapshot.checklist.review_mark();
        // Only an accepted scan ends the offer (the scan start clears it), so
        // a refused run can be answered again and still continue the case.
        let continuation = self
            .cases
            .checklist_continuation
            .as_ref()
            .filter(|(mark, _)| reviewed.as_ref() == Some(mark))
            .map(|(_, case)| std::sync::Arc::clone(case));
        let tasks = match self.snapshot.checklist.reviewed_tasks(
            token,
            permission,
            &self.snapshot.catalog,
            admin,
            save,
        ) {
            Ok(tasks) => tasks,
            Err(error) => {
                // A review dropped as stale no longer exists, so neither
                // does its offer. A refusal that leaves the review open
                // (a permission it does not have) keeps both.
                if self.snapshot.checklist.review.is_none() {
                    self.cases.checklist_continuation = None;
                }
                return self.checklist_error(error);
            }
        };
        let outcome = self.start_scoped_scan(
            ScanKind::Checklist,
            Some(tasks.allowed),
            permission == Permission::IncludeOneConnectionTest,
            tasks.skipped,
        );
        if outcome.is_accepted()
            && let Some(case) = continuation
        {
            self.continue_case(case);
        }
        outcome
    }
}
