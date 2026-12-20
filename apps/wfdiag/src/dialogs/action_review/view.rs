//! Action review presentation for the remediation confirm surfaces.

#![deny(unsafe_code)]

use crate::app::policy::action_proposal_schedules_restart;
use wfdiag_app::domain::confirmation::ConfirmationPlan;
use wfdiag_native_remediation::broker::{ActionProposal, ApprovalScope};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActionReviewPresentation {
    pub(crate) title: String,
    pub(crate) primary_label: String,
    pub(crate) admin_blocked: bool,
    pub(crate) schedules_restart: bool,
    pub(crate) requires_restart: bool,
    pub(crate) batch: bool,
    /// The single confirmation: wording, warnings and whether the click is
    /// also the broker's explicit repair confirmation.
    pub(crate) plan: ConfirmationPlan,
}

pub(crate) fn action_review_presentation(
    proposal: &ActionProposal,
    is_admin: bool,
) -> ActionReviewPresentation {
    let batch = proposal.approval_scope == ApprovalScope::Batch;
    let admin_blocked = !is_admin
        && proposal
            .actions
            .iter()
            .any(|action| action.remediation.admin_required);
    let plan = ConfirmationPlan::for_proposal(proposal);
    let primary_label = if admin_blocked {
        "Restart as administrator".to_string()
    } else {
        plan.button.clone()
    };
    ActionReviewPresentation {
        title: plan.title.clone(),
        primary_label,
        admin_blocked,
        schedules_restart: action_proposal_schedules_restart(proposal),
        requires_restart: proposal
            .actions
            .iter()
            .any(|action| action.remediation.requires_restart),
        batch,
        plan,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wfdiag_native_remediation::remediation;

    fn action_proposal(
        remediation_id: &str,
        issue_id: Option<&str>,
        approval_scope: ApprovalScope,
    ) -> ActionProposal {
        let spec = remediation::find(remediation_id).expect("test remediation exists");
        ActionProposal {
            proposal_id: format!("proposal-{remediation_id}"),
            approval_scope,
            actions: vec![wfdiag_native_remediation::broker::ActionPreview {
                remediation: spec.summary(),
                issue_id: issue_id.map(str::to_string),
                steps: spec.preview_steps(),
            }],
            scan_fingerprint: "scan-1".to_string(),
            catalog_fingerprint: "catalog-1".to_string(),
            created_at_ms: 10,
            expires_at_ms: 20,
        }
    }

    #[test]
    fn one_confirmation_names_the_consequence_and_carries_the_repair_approval() {
        let restart = action_proposal("restart_system", None, ApprovalScope::Exact);
        let restart_ui = action_review_presentation(&restart, true);
        assert_eq!(restart_ui.primary_label, "Restart in 60 seconds");
        assert!(restart_ui.schedules_restart);
        assert!(restart_ui.plan.confirm_repair);

        let repair = action_proposal("dism_restorehealth", None, ApprovalScope::Exact);
        let repair_ui = action_review_presentation(&repair, true);
        assert_eq!(repair_ui.primary_label, "Repair Windows");
        assert_eq!(repair_ui.title, "Repair Windows?");
        assert!(!repair_ui.admin_blocked);
        let blocked_ui = action_review_presentation(&repair, false);
        assert_eq!(blocked_ui.primary_label, "Restart as administrator");
        assert!(blocked_ui.admin_blocked);

        let safe = action_proposal("flush_dns", None, ApprovalScope::Exact);
        let safe_ui = action_review_presentation(&safe, true);
        assert!(!safe_ui.plan.confirm_repair);
        assert_eq!(safe_ui.primary_label, "Clear saved website addresses");

        let mut batch = action_proposal("flush_dns", None, ApprovalScope::Batch);
        batch.actions.push(
            action_proposal("clear_temp_files", None, ApprovalScope::Exact)
                .actions
                .remove(0),
        );
        let batch_ui = action_review_presentation(&batch, true);
        assert_eq!(batch_ui.title, "Run 2 fixes?");
        assert_eq!(batch_ui.primary_label, "Delete temporary files and 1 more");
        assert!(batch_ui.plan.confirm_repair && batch_ui.plan.permanent);
    }

    // The staged-review staleness guard moved into
    // `wfdiag_app::domain::actions::proposal_matches`, which is unit-tested
    // there (`stale_reviews`, `both_staged_surfaces_are_judged_against_one_snapshot`).
    // This module keeps only the presentation contract.
}
