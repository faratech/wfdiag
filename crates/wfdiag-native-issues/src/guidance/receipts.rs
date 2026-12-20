//! An attempt records what ran. A separate, bounded pair of observations
//! records what could actually be measured afterwards. Never infer the
//! amount freed from a folder estimate, or compare different volumes.
use super::{Attempt, Case, Coverage, Outcome, readings::Volume};
use crate::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Execution {
    Completed,
    Opened,
    Partial,
    Failed,
    Cancelled,
}

impl Execution {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Completed => "Command completed",
            Self::Opened => "Tool opened",
            Self::Partial => "Partial results",
            Self::Failed => "Action failed",
            Self::Cancelled => "Stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub at: Timestamp,
    pub volume: Volume,
}

/// An attempt index is local to the case. It is shifted together with the
/// bounded log and copied with inherited attempts when resuming a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub index: usize,
    pub run_id: String,
    pub execution: Execution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<super::outcomes::Evidence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<super::outcomes::StepState>,
    pub before: Option<Observation>,
    pub after: Option<Observation>,
    pub checked_at: Option<Timestamp>,
    /// The original verification remains dated even when the user runs
    /// another recheck and the current state subsequently changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_verdict: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<MetricPair>,
    pub changed_target: bool,
    #[serde(default)]
    pub location: Option<LocationPair>,
    #[serde(default)]
    pub counts: Option<(usize, Option<usize>)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricPair {
    pub kind: super::facts::Measure,
    pub before: u64,
    pub at: Timestamp,
    pub after: Option<u64>,
}

/// Folder observations describe the measured scope, never a promise
/// of how many bytes were reclaimed on a volume.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationPair {
    pub drive: String,
    pub id: super::ConsumerId,
    pub before: u64,
    pub after: Option<u64>,
    pub at: Option<Timestamp>,
    capacity: u64,
    key: Option<[u8; 32]>,
}

impl LocationPair {
    /// Use the same location and capture time in review and in the receipt.
    #[must_use]
    pub fn capture(case: &Case, issue: Option<&str>, action: &str) -> Option<Self> {
        let storage = case.insights.storage.as_ref().filter(|s| !s.historical())?;
        if issue != Some("space_consumers") {
            return None;
        }
        let (id, before) = storage
            .ordered()
            .into_iter()
            .find(|(id, _)| id.remediation() == Some(action))?;
        Some(Self {
            drive: storage.drive.clone(),
            key: storage.volume_key,
            capacity: storage.capacity,
            id,
            before,
            after: None,
            at: storage.measured_at(),
        })
    }
}

impl Receipt {
    #[must_use]
    pub fn delta(&self) -> Option<String> {
        if self.changed_target {
            return None;
        }
        self.after
            .as_ref()?
            .volume
            .difference(&self.before.as_ref()?.volume)
    }

    #[must_use]
    pub fn detail(&self) -> String {
        if self.changed_target {
            return "The volume, capacity or device identity could not be matched. No comparison is available.".into();
        }
        if let Some(delta) = self.delta() {
            return format!(
                "{delta} since the baseline. Other activity can affect this measurement."
            );
        }
        if self.before.is_some() {
            return "No comparable reading after this action. The earlier value is historical."
                .into();
        }
        "No numeric baseline for this action.".into()
    }
}

impl Case {
    /// Only closed numeric measures may accompany a command result.
    #[must_use]
    pub fn review_metric(&self, issue: Option<&str>) -> Option<MetricPair> {
        let id = issue?;
        self.insights
            .measurements
            .facts
            .values()
            .filter(|f| !f.historical)
            .find_map(|f| {
                let &(kind, before) = f.metrics.iter().find(|(key, _)| key.describes(id))?;
                Some(MetricPair {
                    kind,
                    before,
                    at: f.at,
                    after: None,
                })
            })
    }

    /// The subject of a storage action is determined by the selected rule,
    /// never by whichever volume happens to be highlighted in the shell.
    #[must_use]
    pub fn review_volume(&self, issue: Option<&str>) -> Option<Observation> {
        let scan = &self.insights.measurements;
        if scan.historical || scan.incomplete {
            return None;
        }
        if issue? != "low_disk_space" {
            return None;
        }
        let volume = scan.volumes.first().filter(|v| v.low())?;
        Some(Observation {
            at: scan.volume_time?,
            volume: volume.clone(),
        })
    }

    pub fn record_execution(
        &mut self,
        step: Attempt,
        run_id: &str,
        execution: Execution,
        baseline: &Self,
    ) {
        let before = baseline.review_volume(step.issue_id.as_deref());
        let metric = baseline.review_metric(step.issue_id.as_deref());
        let location = LocationPair::capture(baseline, step.issue_id.as_deref(), &step.action_id);
        let counts = (step.issue_id.as_deref() == Some("temp_files"))
            .then_some(baseline.insights.measurements.temp_entries)
            .flatten()
            .map(|n| (n, None));
        let evidence = step
            .issue_id
            .as_deref()
            .and_then(|issue| super::outcomes::Evidence::before(baseline, issue, &step.action_id));
        self.log(step);
        self.receipts.push(Receipt {
            index: self.attempts.len() - 1,
            run_id: run_id.into(),
            execution,
            evidence,
            steps: Vec::new(),
            before,
            after: None,
            checked_at: None,
            initial_verdict: None,
            metric,
            changed_target: false,
            location,
            counts,
        });
    }

    pub(super) fn capture_receipts(&mut self, at: Timestamp, scope: &Coverage) {
        let fresh = scope.collected.iter().any(|id| id == "logical_disk");
        let attempted = |id: &str| {
            scope
                .collected
                .iter()
                .chain(scope.retryable())
                .chain(&scope.skipped)
                .any(|s| s == id)
        };
        let now = &self.insights.measurements;
        for r in &mut self.receipts {
            let Some(step) = self.attempts.get(r.index) else {
                continue;
            };
            if r.after.is_some()
                || r.changed_target
                || matches!(
                    r.execution,
                    Execution::Cancelled | Execution::Failed | Execution::Partial
                )
                || self
                    .attempts
                    .iter()
                    .skip(r.index.saturating_add(1))
                    .any(|new| new.issue_id == step.issue_id)
            {
                continue;
            }
            if let Some(evidence) = &mut r.evidence {
                evidence.check(now, scope, at);
            }
            if let Some(pair) = &mut r.metric
                && pair.after.is_none()
                && attempted(pair.kind.source())
            {
                r.checked_at = Some(at);
                if let Some(next) = now
                    .facts
                    .get(pair.kind.source())
                    .filter(|row| !row.historical && row.at == at)
                    && scope.collected.iter().any(|s| s == pair.kind.source())
                {
                    pair.after = next
                        .metrics
                        .iter()
                        .find(|(kind, _)| *kind == pair.kind)
                        .map(|(_, value)| *value);
                }
            }
            if let Some(pair) = r.location.as_mut()
                && pair.after.is_none()
                && scope.collected.iter().any(|id| id == "disk_usage")
                && let Some(reading) = self.insights.storage.as_ref().filter(|s| !s.historical())
            {
                r.checked_at = Some(at);
                if reading.drive != pair.drive
                    || reading.capacity != pair.capacity
                    || reading.volume_key != pair.key
                {
                    r.changed_target = true;
                } else if pair.key.is_some() {
                    pair.after = reading.categories.get(&pair.id).copied();
                }
            }
            let Some(before) = &r.before else { continue };
            if !attempted("logical_disk") {
                continue;
            }
            r.checked_at = Some(at);
            if !fresh || now.historical || now.incomplete || now.volume_time != Some(at) {
                continue;
            }
            let Some(volume) = now.volume(&before.volume.name) else {
                r.changed_target = true;
                continue;
            };
            if !volume.same_volume(&before.volume) {
                r.changed_target = true;
                continue;
            }
            r.after = Some(Observation {
                at,
                volume: volume.clone(),
            });
        }
    }

    fn checks_attempt(&self, index: usize, check: usize) -> bool {
        if index < self.inherited_attempts {
            return false;
        }
        let Some(step) = self.attempts.get(index) else {
            return false;
        };
        let Some(end) = self.attempt_start(check).filter(|end| index < *end) else {
            return false;
        };
        if self.attempts[index + 1..end]
            .iter()
            .any(|new| new.issue_id == step.issue_id)
        {
            return false;
        }
        let Some(scope) = self.rechecks.get(check).and_then(|r| r.coverage.as_ref()) else {
            return false;
        };
        let Some(rule) = crate::catalog()
            .iter()
            .find(|spec| Some(spec.id) == step.issue_id.as_deref())
        else {
            return false;
        };
        rule.source_tasks.iter().any(|task| {
            scope
                .collected
                .iter()
                .chain(scope.retryable())
                .chain(&scope.skipped)
                .any(|item| item == task)
        })
    }

    /// Offer feedback here only when the latest check covered the source of
    /// this attempt. A new unrelated recheck can still be rated in PC health.
    #[must_use]
    pub fn action_checkpoint(&self, index: usize) -> Option<super::Checkpoint> {
        let last = self.rechecks.len().checked_sub(1)?;
        self.checks_attempt(index, last)
            .then(|| self.checkpoint(last))
            .flatten()
    }

    /// Feedback belongs to the exact later checkpoint, including when
    /// several attempts and checks have identical second timestamps.
    #[must_use]
    pub fn feedback_for_attempt(&self, index: usize) -> Option<&super::SymptomFeedback> {
        self.feedback.iter().rev().find(|answer| {
            self.rechecks.iter().enumerate().any(|(i, _)| {
                self.checkpoint(i).as_ref() == Some(&answer.checkpoint)
                    && self.checks_attempt(index, i)
            })
        })
    }

    #[must_use]
    pub fn receipt(&self, index: usize) -> Option<&Receipt> {
        self.receipts.iter().find(|r| r.index == index)
    }

    /// A different volume can make the global rule clear. That says
    /// nothing about whether the original volume was actually repaired.
    #[must_use]
    pub fn unverified_target(&self, run_id: &str, issue: &str) -> bool {
        self.receipts.iter().any(|r| {
            r.run_id == run_id
                && self
                    .attempts
                    .get(r.index)
                    .is_some_and(|s| s.issue_id.as_deref() == Some(issue))
                && (r.changed_target
                    || (r.before.is_some() && r.after.is_none())
                    || r.evidence.as_ref().is_some_and(|e| !e.verified()))
        })
    }

    pub(super) fn target_changed(&self, step: &Attempt) -> bool {
        let index = self
            .attempts
            .iter()
            .position(|saved| std::ptr::eq(saved, step))
            .or_else(|| self.attempts.iter().rposition(|saved| saved == step));
        index.and_then(|i| self.receipt(i)).is_some_and(|r| {
            let now = &self.insights.measurements;
            r.changed_target
                || r.evidence.as_ref().is_some_and(|e| !e.verified())
                || r.before.as_ref().is_some_and(|b| {
                    r.after.is_none()
                        || now.historical
                        || now.incomplete
                        || !now
                            .volume(&b.volume.name)
                            .is_some_and(|v| v.same_volume(&b.volume))
                })
        })
    }

    #[must_use]
    pub fn measured_outcome(&self, index: usize) -> Option<Outcome> {
        self.attempts
            .get(index)
            .map(|step| self.current_outcome(step))
    }
}
