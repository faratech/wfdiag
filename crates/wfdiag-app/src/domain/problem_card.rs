//! One detected problem as PC health shows it: plain words first, one fix,
//! and what to know about that fix before choosing it. The catalog title and
//! the detector's own description stay available for "Technical details".

use super::vocabulary::{FixSafety, severity_label};
use wfdiag_native_issues::{Issue, IssueSeverity, find_remediation_metadata, plain::plain};

/// A problem card. Everything here is ready to show; the shell decides nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProblemCard {
    /// The issue rule id.
    pub issue_id: String,
    /// How urgent it is.
    pub severity: IssueSeverity,
    /// "Important", "Should fix" or "Worth a look".
    pub severity_label: &'static str,
    /// Plain title, such as "A drive is almost full".
    pub title: String,
    /// Why it matters, in one or two sentences.
    pub why: String,
    /// The detector's measured description ("The disk 'C:' is running low on
    /// space (7% free)"). Shown under the plain text, and in technical details.
    pub detail: String,
    /// The catalog's technical title, for technical details.
    pub technical_title: String,
    /// The single fix offered on the card, if the catalog has one.
    pub fix: Option<FixChoice>,
}

/// The fix a card offers, labelled by what it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixChoice {
    /// The catalog remediation id.
    pub remediation_id: String,
    /// What the button says: "Update virus protection", "Open Storage settings".
    pub label: String,
    /// What to know before choosing it.
    pub safety: FixSafety,
}

/// Build the card for a detected issue. `elevated` is whether this copy of
/// the app already has administrator rights.
#[must_use]
pub fn problem_card(issue: &Issue, elevated: bool) -> ProblemCard {
    let words = plain(&issue.id);
    let fix = issue.remediation.as_ref().and_then(|summary| {
        let metadata = find_remediation_metadata(&summary.id)?;
        Some(FixChoice {
            remediation_id: summary.id.clone(),
            label: fix_label(&summary.id, &summary.label).to_owned(),
            safety: FixSafety::for_fix(metadata, elevated),
        })
    });
    ProblemCard {
        issue_id: issue.id.clone(),
        severity: issue.severity,
        severity_label: severity_label(issue.severity),
        title: words.map_or_else(|| issue.title.clone(), |w| w.title.to_owned()),
        why: words.map_or_else(|| issue.recommendation.clone(), |w| w.why.to_owned()),
        detail: issue.description.clone(),
        technical_title: issue.title.clone(),
        fix,
    }
}

/// One way to fix a problem, for the problem's own page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixOption {
    /// The fix, labelled by what it does.
    pub choice: FixChoice,
    /// The catalog's description of exactly what it does.
    pub description: String,
    /// The problem to bind it to. Only the fix the detector chose for this
    /// problem may name it; other catalog fixes run as maintenance, which
    /// the broker allows only for maintenance entries.
    pub issue_id: Option<String>,
}

/// The ways to fix `issue`: the detector's chosen fix first, then the other
/// catalog fixes for this rule that can run on their own (maintenance
/// entries). Fixes the broker would refuse without a bound issue are left out.
#[must_use]
pub fn fix_options(issue: &Issue, elevated: bool) -> Vec<FixOption> {
    let option = |id: &str, issue_id: Option<String>| {
        let metadata = find_remediation_metadata(id)?;
        Some(FixOption {
            choice: FixChoice {
                remediation_id: metadata.id.to_owned(),
                label: fix_label(metadata.id, metadata.label).to_owned(),
                safety: FixSafety::for_fix(metadata, elevated),
            },
            description: metadata.description.to_owned(),
            issue_id,
        })
    };
    let chosen = issue.remediation.as_ref().map(|r| r.id.as_str());
    let mut out: Vec<FixOption> = chosen
        .and_then(|id| option(id, Some(issue.id.clone())))
        .into_iter()
        .collect();
    if let Some(spec) = wfdiag_native_issues::issue_catalog::catalog()
        .iter()
        .find(|spec| spec.id == issue.id)
    {
        for id in spec
            .remediation_id
            .into_iter()
            .chain(spec.alternate_remediations.iter().copied())
        {
            let runs_alone = find_remediation_metadata(id).is_some_and(|m| m.maintenance);
            if Some(id) != chosen && runs_alone && out.iter().all(|o| o.choice.remediation_id != id)
            {
                out.extend(option(id, None));
            }
        }
    }
    out
}

/// The button label for a fix: what it does, in plain words. Catalog labels
/// that are already plain ("Open Storage settings") are kept.
#[must_use]
pub fn fix_label<'a>(remediation_id: &str, catalog_label: &'a str) -> &'a str {
    match remediation_id {
        "flush_dns" => "Clear saved website addresses",
        "clear_icon_cache" => "Rebuild icons and thumbnails",
        "empty_recycle_bin" => "Empty the Recycle Bin",
        "clear_temp_files" => "Delete temporary files",
        "clear_windows_temp" => "Delete Windows temporary files",
        "start_critical_services" => "Start Windows services",
        "windows_update_reset" => "Reset Windows Update",
        "dism_restorehealth" => "Repair Windows",
        "sfc_scannow" => "Repair Windows files",
        "network_reset" => "Reset network settings",
        "restart_system" => "Restart in 60 seconds",
        "enable_windows_update_service" => "Turn Windows updates back on",
        "update_defender_signatures" => "Update virus protection",
        "defender_quick_scan" => "Scan for viruses",
        "enable_firewall" => "Turn on the firewall",
        "renew_ip_lease" => "Get a new network address",
        "schedule_memory_diagnostic" => "Test memory at next restart",
        "open_memory_diagnostic" => "Open Memory Diagnostic",
        _ => catalog_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wfdiag_native_issues::{IssueStatus, remediation_catalog};

    fn detected(id: &str, severity: IssueSeverity, fix: Option<&str>) -> Issue {
        Issue {
            id: id.into(),
            category: "Test".into(),
            severity,
            status: IssueStatus::Detected,
            title: "Technical Title".into(),
            description: "The disk 'C:' is running low on space (7% free).".into(),
            recommendation: "Catalog recommendation.".into(),
            detected: true,
            source_tasks: None,
            remediation: fix.map(|id| find_remediation_metadata(id).unwrap().summary()),
        }
    }

    #[test]
    fn a_card_leads_with_plain_words_and_keeps_the_technical_ones() {
        let card = problem_card(
            &detected(
                "low_disk_space",
                IssueSeverity::Critical,
                Some("open_storage_settings"),
            ),
            false,
        );
        assert_eq!(card.title, "A drive is almost full");
        assert_eq!(card.severity_label, "Important");
        assert_eq!(card.technical_title, "Technical Title");
        assert!(card.detail.contains("7% free"));
        let fix = card.fix.unwrap();
        assert_eq!(fix.label, "Open Storage settings");
        assert_eq!(fix.safety, FixSafety::OpensWindows);
    }

    #[test]
    fn a_card_without_plain_words_or_a_fix_falls_back_to_the_catalog() {
        let card = problem_card(&detected("unknown_rule", IssueSeverity::Info, None), true);
        assert_eq!(card.title, "Technical Title");
        assert_eq!(card.why, "Catalog recommendation.");
        assert!(card.fix.is_none());
    }

    #[test]
    fn the_chosen_fix_comes_first_and_only_maintenance_fixes_run_alone() {
        let issue = detected(
            "low_disk_space",
            IssueSeverity::Critical,
            Some("open_storage_settings"),
        );
        let options = fix_options(&issue, false);
        assert_eq!(options[0].choice.remediation_id, "open_storage_settings");
        assert_eq!(options[0].issue_id.as_deref(), Some("low_disk_space"));
        let others: Vec<&str> = options[1..]
            .iter()
            .map(|o| o.choice.remediation_id.as_str())
            .collect();
        assert!(others.contains(&"empty_recycle_bin") && others.contains(&"clear_temp_files"));
        // Not maintenance entries, so the broker would refuse them unbound.
        assert!(
            !others.contains(&"open_downloads_folder") && !others.contains(&"open_disk_cleanup")
        );
        assert!(options[1..].iter().all(|o| o.issue_id.is_none()));
    }

    #[test]
    fn every_fix_label_is_short_and_plain() {
        for fix in remediation_catalog() {
            let label = fix_label(fix.id, fix.label);
            assert!(label.chars().count() <= 32, "{label}");
            for jargon in ["DNS", "DISM", "sfc", "IP", "(60s)"] {
                assert!(!label.contains(jargon), "{jargon} in {label}");
            }
        }
    }
}
