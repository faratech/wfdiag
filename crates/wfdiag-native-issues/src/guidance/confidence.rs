//! Categorical evidence labels, deliberately independent of severity.
//! A measured warning can be real without explaining the user's symptom.
use super::{Case, explain};
use crate::{
    IssueSeverity, IssueStatus, catalog,
    correlation::CORRELATIONS,
    overview::{CheckGap, ScanOverview},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    Observed,
    Possible,
    Missing,
}
impl Confidence {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Observed => "Observed",
            Self::Possible => "Possible contributor",
            Self::Missing => "Needs evidence",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conclusion {
    pub issue_id: String,
    pub title: String,
    pub confidence: Confidence,
    pub reason: String,
    sources: &'static [&'static str],
    pub critical: bool,
}

impl Conclusion {
    /// The filter changes presentation only. Every critical conclusion
    /// remains visible even when there are more than two.
    #[must_use]
    pub fn visible(&self, index: usize, advanced: bool) -> bool {
        advanced || self.critical || index < 2
    }

    #[must_use]
    pub const fn sources(&self) -> &'static [&'static str] {
        self.sources
    }
}

/// A single busy sample or a nearby event cannot sustain a causal claim.
#[must_use]
pub fn confidence(id: &str, status: IssueStatus) -> Confidence {
    match status {
        IssueStatus::Unknown | IssueStatus::Skipped => Confidence::Missing,
        IssueStatus::Ok => Confidence::Observed,
        IssueStatus::Detected => match id {
            "high_cpu_usage"
            | "high_memory_usage"
            | "page_file_pressure"
            | "startup_bloat"
            | "event_log_errors"
            | "bsod_recent"
            | "unexpected_shutdowns"
            | "kernel_power_crashes"
            | "service_crash_loops"
            | "outdated_drivers"
            | "unsigned_drivers" => Confidence::Possible,
            _ => Confidence::Observed,
        },
    }
}

fn missing_reason(gap: CheckGap) -> &'static str {
    match gap {
        CheckGap::NotRun => {
            "The source was outside this scan. Check the relevant health area to add evidence."
        }
        CheckGap::Administrator => {
            "Windows requires administrator access to collect this evidence. Reopen as administrator if you want to check it."
        }
        CheckGap::ConnectivityOff => {
            "Live connection testing is off. A connection test needs your permission."
        }
        CheckGap::WindowsUpdate => {
            "Installed hotfixes do not show what is pending. Check Windows Update in Settings for live status."
        }
        CheckGap::Inconclusive => {
            "The source failed or returned incomplete evidence. Review the task in Results and retry it."
        }
    }
}

impl Case {
    /// Resolve optional sources from the same evidence as the verdict.
    /// The catalog alone describes only the normal, quick image check.
    #[must_use]
    pub fn evidence_sources(&self, id: &str) -> &'static [&'static str] {
        if id == crate::windows_image::RULE {
            self.insights.image_health.sources()
        } else {
            catalog()
                .iter()
                .find(|s| s.id == id)
                .map_or(&[], |s| s.source_tasks)
        }
    }

    /// The first applicable relationship is a hypothesis, even when both
    /// observations are verified. Shared sources must also match the symptom.
    #[must_use]
    pub fn evidence_reason(&self, id: &str) -> String {
        if id == crate::windows_image::RULE && self.insights.image_health.attempted() {
            return self.insights.image_health.description();
        }
        let guidance = explain(id);
        let description = match confidence(id, IssueStatus::Detected) {
            Confidence::Possible
                if matches!(
                    id,
                    "high_cpu_usage" | "high_memory_usage" | "page_file_pressure"
                ) =>
            {
                "This is one reading. Record a slowdown to see if the pressure persists."
            }
            Confidence::Possible
                if matches!(
                    id,
                    "startup_bloat" | "outdated_drivers" | "unsigned_drivers"
                ) =>
            {
                "This inventory is a clue. Compare a working scan before attributing the problem to a change."
            }
            Confidence::Possible => {
                "The event was recorded. Compare its time with the symptom before drawing a conclusion."
            }
            _ => "This check found the condition. Its effect on your symptom is still uncertain.",
        };
        let related = CORRELATIONS.iter().find(|rel| {
            rel.symptom == id
                && self.relevant(rel.cause)
                && self
                    .rules
                    .iter()
                    .any(|r| r.id == rel.cause && r.status == IssueStatus::Detected)
        });
        if let Some(relation) = related
            && let Some(spec) = catalog().iter().find(|s| s.id == relation.cause)
        {
            return format!(
                "{description} Check {} first. A possible link is that {}.",
                spec.title, relation.note
            );
        }
        if matches!(id, "stopped_services" | "device_manager_errors")
            && let Some(advice) = self.device_advice()
        {
            return format!("{description} {advice}");
        }
        format!("{description} {guidance}")
    }

    #[must_use]
    pub fn conclusions(&self, overview: &ScanOverview) -> Vec<Conclusion> {
        let mut rows = Vec::new();
        for item in &overview.findings {
            let critical = item.severity == IssueSeverity::Critical;
            if !critical && !self.relevant(&item.issue_id) {
                continue;
            }
            rows.push(Conclusion {
                sources: self.evidence_sources(&item.issue_id),
                issue_id: item.issue_id.clone(),
                title: item.title.clone(),
                confidence: confidence(&item.issue_id, IssueStatus::Detected),
                reason: self.evidence_reason(&item.issue_id),
                critical,
            });
        }
        for (id, gap) in &overview.gaps {
            if *gap == CheckGap::NotRun || !self.relevant(id) {
                continue;
            }
            if let Some(spec) = catalog().iter().find(|s| s.id == id) {
                rows.push(Conclusion {
                    sources: self.evidence_sources(id),
                    issue_id: id.clone(),
                    title: spec.ok_title.into(),
                    confidence: Confidence::Missing,
                    reason: if id == crate::windows_image::RULE
                        && self.insights.image_health.attempted()
                    {
                        self.insights.image_health.description()
                    } else {
                        missing_reason(*gap).into()
                    },
                    critical: false,
                });
            }
        }
        rows
    }
}
