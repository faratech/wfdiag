//! The first result of a guided scan. Keep the scope and evidence age tied
//! to the selected problem. This projection never requests a measurement.
use super::{cases::CaseSnapshot, follow_up::Suggestion};
use wfdiag_native_issues::{
    IssueStatus, Timestamp,
    guidance::{Case, Conclusion, Confidence},
    next_steps::NextStep,
    overview::{CheckGap, ScanOverview},
};

/// One suggestion, using exactly the same eligibility and permission checks
/// as the expanded views.
#[derive(Debug)]
pub enum HealthAction<'a> {
    /// Review a catalog action or open the associated in-app view.
    Recommendation(&'a NextStep),
    /// Ask for one missing measurement. It may always be declined.
    FollowUp(&'a Suggestion),
    /// Inspect a finding that has no eligible action.
    ReviewIssues,
    /// Continue with local advice, without automatically changing anything.
    Advice(&'static str),
}

/// Local display only. No new machine values enter exports or AI prompts.
#[derive(Debug)]
pub struct HealthBrief<'a> {
    /// The selected finding or a cautious description of coverage.
    pub title: String,
    /// What the current evidence can establish.
    pub confidence: Confidence,
    /// Why this assessment was chosen.
    pub reason: String,
    /// Relative age and UTC time. A past result is explicitly historical.
    pub evidence: String,
    /// Separate collection failures from tasks outside the user's selection.
    pub coverage: String,
    /// The first useful action for this assessment.
    pub next: HealthAction<'a>,
    /// Independent critical findings remain visible regardless of focus.
    pub other_critical: Vec<&'a str>,
}

fn age(at: Timestamp, now: Timestamp, historical: bool) -> String {
    let Some(seconds) = now
        .secs
        .checked_sub(at.secs)
        .filter(|n| *n >= 0 && at.secs > 0)
    else {
        return "Measurement time unavailable".into();
    };
    let relative = match seconds {
        0..60 => "less than a minute ago".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86400),
    };
    let prefix = if historical {
        "Previous reading only ·"
    } else {
        "Checked"
    };
    format!("{prefix} {relative} · {} UTC", at.format("%Y-%m-%d %H:%M"))
}

fn evidence_label(case: &Case, row: &Conclusion, now: Timestamp) -> String {
    let historical = row.confidence == Confidence::Missing;
    let at = case.last_readings.iter().rev().find_map(|reading| {
        reading
            .states
            .iter()
            .any(|(id, _)| *id == row.issue_id)
            .then_some(reading.at)
    });
    match at {
        Some(at) => age(at, now, historical),
        None if historical => "No verified reading for this check".into(),
        // An old case or a separately sampled check has no per-rule clock.
        // An unrelated recheck must never become its timestamp.
        None => "Measurement time unavailable".into(),
    }
}

fn in_scope(case: &Case, id: &str) -> bool {
    if !case.checklist.is_empty() {
        return wfdiag_native_issues::catalog()
            .iter()
            .find(|spec| spec.id == id)
            .is_some_and(|spec| {
                spec.source_tasks
                    .iter()
                    .any(|task| case.checklist.iter().any(|id| id == task))
            });
    }
    case.symptom.is_none_or(|symptom| symptom.includes_rule(id))
}

fn coverage(case: &Case, overview: &ScanOverview) -> String {
    let mut text = overview.task_counts();
    // Unknown checks outside a guide must not make a focused scan look
    // like a long list of failures or requests for elevation.
    let gaps = CheckGap::ALL
        .into_iter()
        .filter_map(|gap| {
            let count = overview
                .gaps
                .iter()
                .filter(|(id, original)| {
                    let reason = if in_scope(case, id) {
                        *original
                    } else {
                        CheckGap::NotRun
                    };
                    reason == gap
                })
                .count();
            (count > 0).then(|| format!("{} ({count})", gap.label()))
        })
        .collect::<Vec<_>>()
        .join(" · ");
    if !gaps.is_empty() {
        text.push_str("\nUnverified checks · ");
        text.push_str(&gaps);
    }
    text
}

impl CaseSnapshot {
    /// Lead with the selected symptom. Keep unrelated critical findings
    /// separate so a problem elsewhere is never called the cause.
    #[must_use]
    pub fn health_brief(&self, overview: &ScanOverview, now: Timestamp) -> Option<HealthBrief<'_>> {
        let case = self.current.as_deref()?;
        let offer = self
            .suggestion
            .as_ref()
            .filter(|s| s.session_id == case.session_id);
        let mut relevant = self.conclusions.iter().filter(|c| {
            if c.confidence == Confidence::Missing {
                // An unverified check belongs here when it could answer it.
                case.in_scope(&c.issue_id) && in_scope(case, &c.issue_id)
            } else {
                case.relevant(&c.issue_id)
            }
        });
        let first = relevant
            .clone()
            .find(|c| c.confidence != Confidence::Missing)
            .or_else(|| {
                offer.and_then(|s| {
                    relevant
                        .clone()
                        .find(|c| c.sources().contains(&s.task.as_str()))
                })
            })
            .or_else(|| relevant.next());
        let other_critical = self
            .conclusions
            .iter()
            .filter(|row| row.critical && first.is_none_or(|top| row.issue_id != top.issue_id))
            .map(|row| row.title.as_str())
            .collect();
        let (title, confidence, reason, evidence) = if let Some(row) = first {
            let title = if row.critical {
                format!("Critical · {}", row.title)
            } else {
                row.title.clone()
            };
            (
                title,
                row.confidence,
                row.reason.clone(),
                evidence_label(case, row, now),
            )
        } else {
            let observed = case
                .rules
                .iter()
                .any(|rule| rule.status == IssueStatus::Ok && case.in_scope(&rule.id));
            let title = if observed {
                "No matching finding in completed checks"
            } else {
                "More evidence is needed"
            };
            let confidence = if observed {
                Confidence::Observed
            } else {
                Confidence::Missing
            };
            (
                title.to_owned(),
                confidence,
                "A short check can miss an intermittent problem. Review the measurements below."
                    .into(),
                format!("Original scan · {}", age(case.at, now, false)),
            )
        };
        let next = if case.symptom_resolved {
            HealthAction::Advice(
                "You marked this symptom resolved. Reopen it in Sessions if it returns.",
            )
        } else if let Some(step) = self.recommendation.as_ref().filter(|step| {
            first
                .is_some_and(|c| c.confidence != Confidence::Missing && c.issue_id == step.issue_id)
        }) {
            HealthAction::Recommendation(step)
        } else if let Some(suggestion) = offer.filter(|s| {
            first.is_none_or(|c| {
                c.confidence == Confidence::Missing || c.sources().contains(&s.task.as_str())
            })
        }) {
            HealthAction::FollowUp(suggestion)
        } else if let Some(advice) = case.recurrence_advice() {
            HealthAction::Advice(advice)
        } else if let Some(symptom) = case
            .symptom
            .filter(|_| first.is_none_or(|c| c.confidence == Confidence::Missing || !c.critical))
        {
            HealthAction::Advice(symptom.guide().next)
        } else {
            HealthAction::ReviewIssues
        };
        Some(HealthBrief {
            title,
            confidence,
            reason,
            evidence,
            coverage: coverage(case, overview),
            next,
            other_critical,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_does_not_guess_when_the_clock_moves_backwards() {
        let clock = Timestamp::from_secs;
        for time in [0, -1, 500] {
            assert_eq!(
                age(clock(time), clock(400), false),
                "Measurement time unavailable"
            );
        }
        assert!(age(clock(100), clock(3_700), false).contains("1 h ago"));
        assert!(age(clock(100), clock(86_500), true).contains("1 d ago"));
    }
}
