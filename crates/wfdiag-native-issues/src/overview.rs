//! A small, deterministic summary shared by Diagnostics, Issues and exports.
//! Only catalog titles and severities leave the issue projection here.

use crate::next_steps::do_this_first;
use crate::projection::{IssueCounts, project_issues};
use crate::{Issue, IssueSeverity};

/// Why an issue rule could not be decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckGap {
    /// Its source was outside the selected scan.
    NotRun,
    /// The source needs elevation.
    Administrator,
    /// The optional connectivity test is off.
    ConnectivityOff,
    /// The Windows collector reports installed hotfixes. Live status is in Settings.
    WindowsUpdate,
    /// A source failed, was incomplete, or could not be interpreted.
    Inconclusive,
}

impl CheckGap {
    /// Display order for coverage and retry guidance.
    pub const ALL: [Self; 5] = [
        Self::Inconclusive,
        Self::NotRun,
        Self::Administrator,
        Self::ConnectivityOff,
        Self::WindowsUpdate,
    ];

    /// Plain-language label shared by the screen and report.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotRun => "Outside this scan",
            Self::Administrator => "Requires administrator",
            Self::ConnectivityOff => "Connectivity tests off",
            Self::WindowsUpdate => "Check in Windows Update",
            Self::Inconclusive => "Failed or incomplete",
        }
    }
}

/// A shareable finding, without diagnostic output or machine-specific details.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub issue_id: String,
    pub title: String,
    pub severity: IssueSeverity,
}

/// One committed scan and its matching assessment. Task counts and rule
/// counts have separate denominators: one task can inform many rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanOverview {
    /// A focused assessment still keeps the complete finding list.
    pub focus: Option<crate::guidance::Symptom>,
    /// Restrict only the headline to the selected service or device.
    pub focused_findings: Option<Vec<String>>,
    pub collected: usize,
    pub failed: usize,
    pub counts: IssueCounts,
    pub findings: Vec<Finding>,
    pub gaps: Vec<(String, CheckGap)>,
    /// Eligible source tasks, grouped and deduplicated in catalog order.
    pub additional_tasks: Vec<String>,
    pub retry_tasks: Vec<String>,
}

impl ScanOverview {
    /// Rank findings with the same policy as the Issues page. The host
    /// supplies source availability without coupling this crate to a shell.
    #[must_use]
    pub fn new(
        issues: &[Issue],
        collected: usize,
        failed: usize,
        source_gap: impl Fn(&str) -> CheckGap,
    ) -> Self {
        let projection = project_issues(issues);
        let findings = do_this_first(&projection, usize::MAX)
            .into_iter()
            .map(|step| Finding {
                issue_id: step.issue_id,
                title: step.title,
                severity: step.severity,
            })
            .collect();
        let mut additional_tasks = Vec::new();
        let mut retry_tasks = Vec::new();
        let gaps = projection
            .unknown
            .iter()
            .map(|issue| {
                let gap = issue
                    .source_tasks
                    .iter()
                    .flatten()
                    .map(|id| source_gap(id))
                    .max_by_key(|reason| match reason {
                        CheckGap::Inconclusive => 0,
                        CheckGap::NotRun => 1,
                        CheckGap::Administrator => 2,
                        CheckGap::ConnectivityOff => 3,
                        CheckGap::WindowsUpdate => 4,
                    })
                    .unwrap_or(CheckGap::Inconclusive);
                if let Some(tasks) = match gap {
                    CheckGap::NotRun => Some(&mut additional_tasks),
                    CheckGap::Inconclusive => Some(&mut retry_tasks),
                    _ => None,
                } {
                    for task in issue.source_tasks.iter().flatten() {
                        if source_gap(task) == gap && !tasks.contains(task) {
                            tasks.push(task.clone());
                        }
                    }
                }
                (issue.id.clone(), gap)
            })
            .collect();
        Self {
            focus: None,
            focused_findings: None,
            collected,
            failed,
            counts: projection.counts,
            findings,
            gaps,
            additional_tasks,
            retry_tasks,
        }
    }

    #[must_use]
    pub fn gap_for(&self, issue_id: &str) -> Option<CheckGap> {
        self.gaps
            .iter()
            .find(|(id, _)| id == issue_id)
            .map(|(_, gap)| *gap)
    }

    /// Show a short explanation on the device. Keep the actual description
    /// out of the shareable summary and leave long diagnostic text in Issues.
    #[must_use]
    pub fn first_message<'a>(&'a self, issues: &'a [Issue]) -> Option<&'a str> {
        let first = self.findings.iter().find(|item| {
            item.severity == IssueSeverity::Critical
                || self.focused_findings.as_ref().map_or_else(
                    || {
                        self.focus
                            .is_none_or(|focus| focus.includes_rule(&item.issue_id))
                    },
                    |ids| ids.contains(&item.issue_id),
                )
        })?;
        if self.focus.is_some()
            && matches!(
                first.issue_id.as_str(),
                "device_manager_errors" | "stopped_services"
            )
        {
            return Some(&first.title);
        }
        let detail = issues
            .iter()
            .find(|issue| issue.id == first.issue_id)
            .map(|issue| issue.description.trim())
            .filter(|text| !text.is_empty() && text.chars().take(121).count() <= 120);
        Some(detail.unwrap_or(&first.title))
    }

    /// Include only populated groups, always in the same order.
    #[must_use]
    pub fn coverage_text(&self) -> String {
        CheckGap::ALL
            .into_iter()
            .filter_map(|gap| {
                let count = self
                    .gaps
                    .iter()
                    .filter(|(_, reason)| *reason == gap)
                    .count();
                (count > 0).then(|| format!("{} ({count})", gap.label()))
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    #[must_use]
    pub fn summary_text(&self) -> String {
        let counts = self.counts;
        let findings = counts.detected;
        let mut parts = Vec::new();
        if findings == 0 {
            parts.push(if counts.passed == 0 {
                "No checks verified".to_string()
            } else {
                "No issues detected in completed checks".to_string()
            });
        }
        if counts.critical > 0 {
            parts.push(format!(
                "{} critical issue{}",
                counts.critical,
                if counts.critical == 1 { "" } else { "s" }
            ));
        }
        if counts.warnings > 0 {
            parts.push(format!(
                "{} warning{}",
                counts.warnings,
                if counts.warnings == 1 { "" } else { "s" }
            ));
        }
        let info = findings.saturating_sub(counts.critical + counts.warnings);
        if info > 0 {
            parts.push(format!("{info} informational"));
        }
        if counts.passed > 0 {
            parts.push(format!(
                "{} clear check{}",
                counts.passed,
                if counts.passed == 1 { "" } else { "s" }
            ));
        }
        if counts.unknown > 0 {
            parts.push(format!(
                "{} unverified check{}",
                counts.unknown,
                if counts.unknown == 1 { "" } else { "s" }
            ));
        }
        parts.join(" · ")
    }
}
