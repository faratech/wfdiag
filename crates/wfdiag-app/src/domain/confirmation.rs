//! The one confirmation before a fix runs.
//!
//! A proposal from the action broker is reviewed in a single dialog whose
//! button names the consequence ("Delete temporary files"). When the
//! proposal contains a Repair-tier action, that click is the explicit repair
//! confirmation the broker requires (`ActionApproval::RepairConfirmed`); for
//! anything else it is an ordinary review. The broker still refuses a Repair
//! without that confirmation, and every grant stays one-use and expiring.

use super::actions::contains_repair;
use super::problem_card::fix_label;
use wfdiag_native_remediation::{RemediationTier, broker::ActionProposal};

/// One line of the dialog's list: what will happen, and a warning if needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmLine {
    /// What will happen, in plain words.
    pub label: String,
    /// "These files can't be recovered afterwards", for a permanent deletion.
    pub warning: Option<&'static str>,
}

/// Everything the confirmation dialog shows and sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmationPlan {
    /// "Delete temporary files?" or "Run 2 fixes?".
    pub title: String,
    /// The primary button: names what will happen.
    pub button: String,
    /// One line per action in the proposal.
    pub lines: Vec<ConfirmLine>,
    /// Short facts under the list: duration, restart, whether it can be stopped.
    pub facts: Vec<&'static str>,
    /// Send `confirm_repair = true` with the approval. True exactly when the
    /// proposal contains a Repair-tier action.
    pub confirm_repair: bool,
    /// Something in the proposal permanently deletes data.
    pub permanent: bool,
}

impl ConfirmationPlan {
    /// Plan the dialog for a broker proposal.
    #[must_use]
    pub fn for_proposal(proposal: &ActionProposal) -> Self {
        let lines: Vec<ConfirmLine> = proposal
            .actions
            .iter()
            .map(|action| ConfirmLine {
                label: fix_label(&action.remediation.id, &action.remediation.label).to_owned(),
                warning: is_permanent(&action.remediation.id)
                    .then_some("These can't be recovered afterwards"),
            })
            .collect();
        let permanent = proposal
            .actions
            .iter()
            .any(|action| is_permanent(&action.remediation.id));
        let confirm_repair = contains_repair(proposal);
        let (title, button) = if let [one] = lines.as_slice() {
            (format!("{}?", one.label), one.label.clone())
        } else {
            // A batch that includes a repair names that repair on the
            // button, because this click is its explicit confirmation.
            let repair = proposal
                .actions
                .iter()
                .zip(&lines)
                .find(|(action, _)| action.remediation.tier == RemediationTier::Repair)
                .map(|(_, line)| line.label.clone());
            let button = match repair {
                Some(label) if confirm_repair => format!("{label} and {} more", lines.len() - 1),
                _ => format!("Run {} fixes", lines.len()),
            };
            (format!("Run {} fixes?", lines.len()), button)
        };
        let any = |f: fn(&wfdiag_native_remediation::broker::ActionPreview) -> bool| {
            proposal.actions.iter().any(f)
        };
        let mut facts = Vec::new();
        if any(|a| a.remediation.long_running) {
            facts.push("Can take several minutes");
        }
        if any(|a| a.remediation.requires_restart) {
            facts.push("Needs a restart to finish");
        } else {
            facts.push("No restart");
        }
        if any(|a| a.remediation.admin_required) {
            facts.push("Uses administrator rights");
        }
        if proposal.actions.iter().all(|a| a.remediation.cancellable) {
            facts.push("You can stop it");
        } else {
            facts.push("Can't be stopped once it starts");
        }
        facts.push("Checked again when it's done");
        Self {
            title,
            button,
            lines,
            facts,
            confirm_repair,
            permanent,
        }
    }
}

fn is_permanent(remediation_id: &str) -> bool {
    wfdiag_native_issues::find_remediation_metadata(remediation_id).is_some_and(|m| m.permanent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wfdiag_native_issues::find_remediation_metadata;
    use wfdiag_native_remediation::broker::{ActionPreview, ApprovalScope};

    fn proposal(ids: &[&str]) -> ActionProposal {
        ActionProposal {
            proposal_id: "p".into(),
            approval_scope: ApprovalScope::Exact,
            actions: ids
                .iter()
                .map(|id| ActionPreview {
                    remediation: find_remediation_metadata(id).unwrap().summary(),
                    issue_id: None,
                    steps: vec![],
                })
                .collect(),
            scan_fingerprint: String::new(),
            catalog_fingerprint: String::new(),
            created_at_ms: 0,
            expires_at_ms: 1,
        }
    }

    #[test]
    fn a_repair_is_confirmed_by_the_one_button_that_names_it() {
        let plan = ConfirmationPlan::for_proposal(&proposal(&["clear_temp_files"]));
        assert!(plan.confirm_repair);
        assert!(plan.permanent);
        assert_eq!(plan.button, "Delete temporary files");
        assert_eq!(plan.title, "Delete temporary files?");
        assert_eq!(
            plan.lines[0].warning,
            Some("These can't be recovered afterwards")
        );
    }

    #[test]
    fn a_safe_fix_is_reviewed_but_never_sends_the_repair_confirmation() {
        let plan = ConfirmationPlan::for_proposal(&proposal(&["update_defender_signatures"]));
        assert!(!plan.confirm_repair);
        assert!(!plan.permanent);
        assert_eq!(plan.button, "Update virus protection");
        assert!(plan.facts.contains(&"No restart"));
    }

    #[test]
    fn several_fixes_are_counted_and_one_repair_makes_it_a_repair() {
        let plan = ConfirmationPlan::for_proposal(&proposal(&["flush_dns", "network_reset"]));
        assert_eq!(plan.button, "Reset network settings and 1 more");
        assert!(plan.facts.contains(&"Uses administrator rights"));
        let safe =
            ConfirmationPlan::for_proposal(&proposal(&["flush_dns", "update_defender_signatures"]));
        assert_eq!(safe.button, "Run 2 fixes");
        assert!(plan.confirm_repair);
        assert!(plan.facts.contains(&"Needs a restart to finish"));
    }
}
