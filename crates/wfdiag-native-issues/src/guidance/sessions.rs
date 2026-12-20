//! A compact case file accompanies the original encrypted scan. Rechecks
//! update the case without rewriting the evidence the user originally saved.
use super::TimelineSource;
use super::{
    Coverage, Insights, Observation, Reading, RuleState, Symptom, TimelineItem, issue_states,
};
use crate::{Issue, IssueStatus, Timestamp};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    AwaitingRecheck,
    ToolOpened,
    RestartNeeded,
    RestartUnverified,
    Cleared,
    StillDetected,
    Unverified,
    Failed,
    Cancelled,
}

impl Outcome {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::AwaitingRecheck => "Recheck needed",
            Self::ToolOpened => "Finish in Windows, then recheck",
            Self::RestartNeeded => "Recheck after restarting",
            Self::RestartUnverified => "Restart unverified",
            Self::Cleared => "Verified clear",
            Self::StillDetected => "Still detected",
            Self::Unverified => "Could not verify",
            Self::Failed => "Action failed",
            Self::Cancelled => "Cancelled",
        }
    }
    #[must_use]
    pub const fn follow_up(self) -> &'static str {
        match self {
            Self::Cleared => "Try the original task again. A clear rule only verifies this check.",
            Self::Failed | Self::StillDetected => {
                "Avoid repeating a failed step. Check changes since the last working scan or prepare a support report."
            }
            Self::Cancelled => "Check what completed before you decide whether to try again.",
            Self::RestartNeeded => {
                "Save your work. After restarting, reopen this case and run the recheck."
            }
            Self::RestartUnverified => {
                "The boot time is unavailable. Check the symptom separately. A passing check cannot verify this restart."
            }
            Self::ToolOpened => {
                "Opening a tool does not change the verdict. Finish there, then recheck here."
            }
            Self::Unverified | Self::AwaitingRecheck => {
                "Run the source checks again before drawing a conclusion."
            }
        }
    }
}

/// What one process saw of the boot it runs in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Boot {
    /// When Windows says it started, in today's clock. Windows moves this
    /// value by the same amount every time the clock is changed.
    pub reported: Option<Timestamp>,
    /// The start time Windows recorded while booting. It never changes
    /// during that boot. It can be unavailable once the log has rolled over.
    pub started: Option<Timestamp>,
}

impl From<Option<Timestamp>> for Boot {
    fn from(reported: Option<Timestamp>) -> Self {
        Self {
            reported,
            started: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub at: Timestamp,
    /// Local boot time at execution, only for changes requiring a restart.
    /// Older history has no marker and cannot prove a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<Timestamp>,
    /// The start time Windows recorded for that boot, when it was readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_started: Option<Timestamp>,
    pub action_id: String,
    pub issue_id: Option<String>,
    pub outcome: Outcome,
}

impl Attempt {
    /// A changed clock, stale result or missing observation must never be
    /// enough to verify a restart. Only a later boot after this attempt counts.
    #[must_use]
    pub fn restarted(&self, boot: impl Into<Boot>) -> bool {
        let boot = boot.into();
        matches!(
            self.outcome,
            Outcome::RestartNeeded | Outcome::RestartUnverified
        ) && self
            .boot
            .is_some_and(|start| start.secs > 0 && start <= self.at)
            && boot.reported.is_some_and(|start| start > self.at)
            // A clock set forward moves the reported boot time past the
            // attempt. The recorded start does not move, so the same record
            // means the same boot.
            && self
                .boot_started
                .is_none_or(|then| boot.started != Some(then))
    }

    #[must_use]
    pub fn label(&self) -> &'static str {
        crate::find_remediation_metadata(&self.action_id).map_or("Manual step", |m| m.label)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Case {
    pub session_id: String,
    /// Identity only. Retention of the original always belongs to History.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<String>,
    /// A previously unavailable check. A later process must derive and
    /// validate the corresponding catalog entry again before offering it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_source: Option<String>,
    pub at: Timestamp,
    pub symptom: Option<Symptom>,
    #[serde(default)]
    pub device: Option<super::DeviceKey>,
    /// Resume full scans at full scope, with current permissions.
    #[serde(default)]
    pub full: bool,
    /// IDs only. A resumed checklist must be reviewed with fresh consent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checklist: Vec<String>,
    #[serde(default)]
    pub rechecks: Vec<Recheck>,
    /// Monotone within this scan, including after bounded retention rolls.
    #[serde(default)]
    pub recheck_sequence: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub feedback: Vec<super::SymptomFeedback>,
    #[serde(default)]
    pub last_readings: Vec<Reading>,
    pub rules: Vec<RuleState>,
    pub insights: Insights,
    #[serde(default)]
    pub attempts: Vec<Attempt>,
    /// Local evidence only. Older scans contain no before/after pair.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<super::receipts::Receipt>,
    /// Prefix carried forward from a linked session, excluded from this scan's updates.
    #[serde(default)]
    pub inherited_attempts: usize,
    /// The human can distinguish their symptom from a detector's outcome.
    #[serde(default)]
    pub symptom_resolved: bool,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub recording: Option<RecordingNote>,
}

/// Only the finished summary and marked times are retained in history.
/// The short-lived process sample buffer stays in the foreground runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingNote {
    pub at: Timestamp,
    pub summary: String,
    pub marks: Vec<Timestamp>,
    pub nearby: Vec<TimelineItem>,
    /// One bounded comparison per mark. No raw sample series is stored.
    #[serde(default)]
    pub windows: Vec<String>,
    /// Bounded image-name clues only. A PID cannot identify a saved app.
    #[serde(default)]
    pub app_leads: Vec<super::applications::MarkLead>,
    #[serde(default)]
    pub pressure: Option<PressureRecord>,
}

/// Order is CPU, memory, storage, GPU. Unobserved counters never count as healthy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PressureRecord {
    pub observed: [u16; 4],
    pub longest: [u16; 4],
}

impl RecordingNote {
    /// Maximum number of user marks in a slowdown recording.
    pub const MAX_MARKS: usize = 12;
    const MAX_NEARBY: usize = 8;

    /// Reserve the exact instant and the closest event on each side before
    /// filling a mark's remaining slots. Input is already newest first.
    fn closest(events: &[TimelineItem], at: Timestamp) -> Vec<usize> {
        let mut eligible = events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| (event.at.secs.abs_diff(at.secs) <= 30).then_some(index))
            .collect::<Vec<_>>();
        eligible.sort_by_key(|&i| events[i].at.secs.abs_diff(at.secs));
        let before = eligible.iter().copied().find(|&i| events[i].at < at);
        let after = eligible.iter().copied().find(|&i| events[i].at > at);
        let exact = eligible.first().copied().filter(|&i| events[i].at == at);
        eligible.sort_by_key(|&i| ![exact, before, after].contains(&Some(i)));
        eligible.truncate(Self::MAX_NEARBY);
        eligible
    }

    /// Retain the union of the per-mark selections, in original order. A
    /// shared event belongs to both views but is stored only once.
    #[must_use]
    pub fn nearby_events(
        start: Timestamp,
        end: Timestamp,
        marks: &[Timestamp],
        events: Vec<TimelineItem>,
    ) -> Vec<TimelineItem> {
        if marks.is_empty() {
            return events
                .into_iter()
                .filter(|event| {
                    event.at.secs >= start.secs.saturating_sub(30)
                        && event.at.secs <= end.secs.saturating_add(30)
                })
                .take(Self::MAX_NEARBY)
                .collect();
        }
        let mut keep = vec![false; events.len()];
        for &mark in marks.iter().take(Self::MAX_MARKS) {
            for index in Self::closest(&events, mark) {
                keep[index] = true;
            }
        }
        events
            .into_iter()
            .zip(keep)
            .filter_map(|(event, include)| include.then_some(event))
            .collect()
    }

    #[must_use]
    pub fn mark_detail(&self, index: usize) -> Option<String> {
        let at = *self.marks.get(index)?;
        let mut text = self.windows.get(index)?.clone();
        for event_index in Self::closest(&self.nearby, at) {
            let event = &self.nearby[event_index];
            let _ = write!(
                text,
                "\nNearby · {} UTC · {} · {}",
                event.at.format("%H:%M:%S"),
                event.title,
                event.detail
            );
        }
        Some(text)
    }
}

impl Case {
    #[must_use]
    pub fn new(
        session_id: String,
        at: Timestamp,
        symptom: Option<Symptom>,
        issues: &[Issue],
        insights: Insights,
    ) -> Self {
        let mut case = Self {
            session_id,
            resumed_from: None,
            deferred_source: None,
            at,
            symptom,
            device: None,
            full: false,
            checklist: vec![],
            rechecks: vec![],
            recheck_sequence: 0,
            feedback: Vec::new(),
            last_readings: vec![],
            rules: issue_states(issues),
            insights,
            attempts: vec![],
            receipts: vec![],
            inherited_attempts: 0,
            symptom_resolved: false,
            note: String::new(),
            recording: None,
        };
        case.insights.measurements.stamp(at);
        case.initial_readings();
        case
    }
    #[must_use]
    pub fn title(&self) -> &'static str {
        if self.checklist.is_empty() {
            self.symptom.map_or("PC health", |s| s.guide().label)
        } else {
            "WindowsForum checklist"
        }
    }
    /// Materialize only the small comparable subset on the history worker.
    /// A saved case may have newer checks than the original immutable scan.
    /// Never relabel an older inventory as the result of one of those checks.
    pub fn restore_inspection(&mut self, ctx: &crate::DetectCtx<'_>, host: &str, admin: bool) {
        let scope = super::inspect::Scope::new(host, admin);
        if scope.is_none() || self.recheck_sequence > self.rechecks.len() as u64 {
            return;
        }
        let mut facts = super::facts::extract_for(ctx, |id| {
            super::inspect::spec(id).is_some_and(|s| s.change)
                && !self.rechecks.iter().any(|r| {
                    r.coverage.as_ref().is_none_or(|c| {
                        c.collected
                            .iter()
                            .chain(c.retryable())
                            .chain(&c.skipped)
                            .any(|task| task == id)
                    })
                })
        });
        facts.retain(|_, entry| {
            !entry.dataset.partial
                || entry
                    .dataset
                    .items
                    .iter()
                    .any(|r| entry.dataset.by_identity(r).is_some())
        });
        if facts.is_empty() {
            return;
        }
        self.insights.measurements.scope = scope;
        for entry in facts.values_mut() {
            // Prior headings and comparison keys suffice. Values requiring
            // explicit local disclosure never escape to recent summaries.
            let data = std::sync::Arc::make_mut(&mut entry.dataset);
            for record in &mut data.items {
                record.fields = Vec::new();
            }
        }
        self.insights.measurements.facts = facts;
    }

    /// Project a pre-2.6.3 image check from the original scan without
    /// rewriting History. A later recheck may have superseded those raw
    /// values. In that case do not guess which reading was authoritative.
    pub fn recover_image_evidence(&mut self, ctx: &crate::DetectCtx<'_>) {
        if self.insights.image_health.attempted() {
            return;
        }
        let image = crate::windows_image::ImageHealth::read(ctx);
        if !image.attempted() {
            return;
        }
        let newer = self.rechecks.iter().any(|row| {
            row.coverage.as_ref().is_none_or(|c| {
                c.collected
                    .iter()
                    .chain(c.retryable())
                    .chain(&c.skipped)
                    .any(|id| crate::windows_image::VERIFICATION.contains(&id.as_str()))
            })
        });
        let Some(rule) = self
            .rules
            .iter_mut()
            .find(|r| r.id == crate::windows_image::RULE)
        else {
            return;
        };
        if newer {
            // Prior releases could declare a clear image using CheckHealth
            // alone. Keep positive flags, but withdraw any unsupported clear.
            if rule.status == IssueStatus::Ok {
                rule.status = IssueStatus::Unknown;
                rule.severity = crate::IssueSeverity::Info;
            }
            return;
        }
        self.insights.image_health = image;
        let Some(assessed) = crate::detect_all_with(ctx, &|_| None)
            .into_iter()
            .find(|i| i.id == crate::windows_image::RULE)
        else {
            return;
        };
        rule.status = assessed.status;
        rule.severity = assessed.severity;
        self.last_readings
            .retain(|r| !crate::windows_image::VERIFICATION.contains(&r.source.as_str()));
        if matches!(rule.status, IssueStatus::Ok | IssueStatus::Detected) {
            self.last_readings.push(Reading {
                source: image.primary().to_string(),
                at: self.at,
                text: image.description(),
                states: vec![(rule.id.clone(), rule.status)],
            });
        }
    }

    /// Retire annotations and follow-ups when removing a saved session.
    /// Live diagnostic results are still visible in this window.
    pub fn forget_session_details(&mut self) {
        self.attempts.clear();
        self.receipts.clear();
        self.inherited_attempts = 0;
        self.recheck_sequence = self.recheck_sequence.max(self.rechecks.len() as u64);
        self.rechecks.clear();
        self.feedback.clear();
        self.resumed_from = None;
        self.device = None;
        self.last_readings.clear();
        self.note.clear();
        self.recording = None;
        self.symptom_resolved = false;
    }

    /// Keep the outcome of each independent recheck even if a later one
    /// changes the same finding. Never mutate the original scan evidence.
    pub fn recheck(
        &mut self,
        at: Timestamp,
        issues: &[Issue],
        insights: Insights,
        mut coverage: Coverage,
    ) {
        let mut previous = std::mem::replace(&mut self.rules, issue_states(issues));
        let old = std::mem::replace(&mut self.insights, insights);
        self.insights
            .measurements
            .refresh(&old.measurements, at, &coverage);
        // An intervening failed read must not hide a subsequent verified recovery.
        for last in &self.last_readings {
            if coverage.collected.contains(&last.source) {
                for (id, status) in &last.states {
                    if let Some(rule) = previous.iter_mut().find(|r| {
                        r.id == *id
                            && matches!(r.status, IssueStatus::Unknown | IssueStatus::Skipped)
                    }) {
                        rule.status = *status;
                    }
                }
            }
        }
        super::StorageReading::refresh(
            &mut self.insights.storage,
            old.storage.as_ref(),
            at,
            &coverage,
        );
        // Bind each interval to the last sample before replacing that
        // sample. The previous recheck may have measured a different task.
        let mut observation_starts = Vec::new();
        let mut changes = Vec::new();
        let subjects = Subjects::between(&old, &self.insights);
        for (change, source) in
            compare_states(known_pairs(&previous, &self.rules, subjects), &old, self).take(12)
        {
            if change.kind == ChangeKind::Updated {
                observation_starts.push((changes.len(), self.observed_at(&change, source)));
            }
            changes.push(change);
        }
        self.capture_receipts(at, &coverage);
        self.record_readings(at, &mut coverage, subjects);
        self.recheck_sequence = self
            .recheck_sequence
            .max(self.rechecks.len() as u64)
            .saturating_add(1);
        self.rechecks.push(Recheck {
            observation_starts,
            attempt_offset: Some(self.attempts.len()),
            at,
            changes,
            coverage: Some(coverage),
        });
        let oldest = self.rechecks.len().saturating_sub(12);
        self.rechecks.drain(..oldest);
    }

    fn observed_at(&self, change: &Change, source: Option<&str>) -> Timestamp {
        self.last_readings
            .iter()
            .rev()
            .find(|row| match &change.rule {
                Some(rule) => row.states.iter().any(|(id, _)| id == rule),
                None => source == Some(row.source.as_str()),
            })
            .map_or(self.at, |row| row.at)
    }

    fn shared_rules<'a>(
        &'a self,
        previous: &'a Self,
    ) -> impl Iterator<Item = (&'a RuleState, &'a RuleState)> {
        let subjects = Subjects::between(&previous.insights, &self.insights);
        known_pairs(&previous.rules, &self.rules, subjects).filter(|(old, new)| {
            self.comparable(old, &previous.insights.focus)
                && self.comparable(new, &self.insights.focus)
        })
    }

    /// A saved scan can be a reference even when an older collector did
    /// not record device identities. Only comparing with a second scan
    /// requires proving that both measurements describe the same subject.
    #[must_use]
    pub fn has_reference_readings(&self) -> bool {
        !self.insights.observations.is_empty()
            || self.insights.measurements.facts.iter().any(|(id, f)| {
                !f.historical
                    && super::inspect::spec(id).is_some_and(|s| s.change)
                    && f.dataset
                        .items
                        .iter()
                        .any(|r| f.dataset.by_identity(r).is_some())
            })
            || self.rules.iter().any(|r| {
                matches!(r.status, IssueStatus::Detected | IssueStatus::Ok)
                    && self.comparable(r, &self.insights.focus)
                    && crate::catalog()
                        .iter()
                        .any(|s| s.id == r.id && !s.source_tasks.is_empty())
            })
    }

    /// Ambient checks count alongside shared diagnostic evidence but cannot
    /// make two otherwise unrelated scans comparable on their own.
    #[must_use]
    pub fn shared_readings(&self, previous: &Self) -> usize {
        let mut total = observed_pairs(&previous.insights, &self.insights).count();
        let mut has_source = total > 0;
        for (_, new) in self.shared_rules(previous) {
            total += 1;
            has_source |= crate::catalog()
                .iter()
                .any(|s| s.id == new.id && !s.source_tasks.is_empty());
        }
        if has_source { total } else { 0 }
    }

    /// Explicit choices never fall back to a different scan.
    pub fn reference<'a>(&self, previous: impl IntoIterator<Item = &'a Self>) -> Option<&'a Self> {
        previous.into_iter().find(|case| {
            self.resumed_from.as_ref().map_or_else(
                || self.shared_readings(case) > 0,
                |id| *id == case.session_id,
            )
        })
    }

    #[must_use]
    pub fn caption(&self) -> String {
        let at = self.rechecks.last().map_or(self.at, |r| r.at);
        format!("{} · {} UTC", self.title(), at.format("%Y-%m-%d %H:%M:%S"))
    }

    /// Legacy attempts in the same second cannot safely be classed as later.
    #[must_use]
    pub fn attempt_start(&self, index: usize) -> Option<usize> {
        let row = self.rechecks.get(index)?;
        Some(
            row.attempt_offset
                .unwrap_or_else(|| {
                    self.attempts
                        .iter()
                        .rposition(|step| step.at <= row.at)
                        .map_or(0, |i| i + 1)
                })
                .min(self.attempts.len()),
        )
    }

    /// Identify a logged action across resumptions without merging two real
    /// attempts made during the same second. Each inherited prefix is the
    /// retained suffix of its parent's log. Only the verdict may have changed.
    #[must_use]
    pub fn attempt_origin<'a>(&'a self, mut index: usize, cases: &[&'a Self]) -> (&'a str, usize) {
        let mut current = self;
        // Bound the walk even for corrupted or cyclic history links.
        for _ in 0..cases.len() {
            let inherited = current.inherited_attempts;
            if index >= inherited || inherited > current.attempts.len() {
                break;
            }
            let Some(parent) = current
                .resumed_from
                .as_deref()
                .and_then(|id| cases.iter().copied().find(|case| case.session_id == id))
            else {
                break;
            };
            let Some(start) = parent.attempts.len().checked_sub(inherited) else {
                break;
            };
            let old = &parent.attempts[start + index];
            let step = &current.attempts[index];
            if old.at != step.at
                || old.boot != step.boot
                || old.boot_started != step.boot_started
                || old.action_id != step.action_id
                || old.issue_id != step.issue_id
            {
                break;
            }
            current = parent;
            index += start;
        }
        (&current.session_id, index)
    }

    pub fn log(&mut self, step: Attempt) {
        self.attempts.push(step);
        let oldest = self.attempts.len().saturating_sub(24);
        self.attempts.drain(..oldest);
        self.receipts.retain_mut(|r| {
            if let Some(shifted) = r.index.checked_sub(oldest) {
                r.index = shifted;
                true
            } else {
                false
            }
        });
        self.inherited_attempts = self.inherited_attempts.saturating_sub(oldest);
        if oldest != 0 {
            for row in &mut self.rechecks {
                if let Some(offset) = &mut row.attempt_offset {
                    *offset = offset.saturating_sub(oldest);
                }
            }
        }
    }
    #[must_use]
    pub fn recommendation(&self, issues: &[Issue]) -> Option<crate::next_steps::NextStep> {
        if self.symptom_resolved {
            return None;
        }
        let projection = crate::projection::project_issues(issues);
        crate::next_steps::do_this_first(&projection, usize::MAX)
            .into_iter()
            .find(|step| {
                (step.severity == crate::IssueSeverity::Critical
                    || self.relevant(&step.issue_id))
                    // The catalog action starts five services. A symptom-specific
                    // guide should only ask for the relevant service to be inspected.
                    && (self.symptom.is_none() || step.issue_id != "stopped_services")
                    && (step.remediation.is_some() || step.in_app.is_some())
                    && !self.attempts.iter().any(|attempt| {
                        attempt.issue_id.as_ref() == Some(&step.issue_id)
                            && step
                                .remediation
                                .as_ref()
                                .is_some_and(|action| action.id == attempt.action_id)
                            && (self.recurrence_advice().is_some()
                                || !matches!(attempt.outcome, Outcome::Cleared | Outcome::Cancelled))
                    })
            })
    }

    #[must_use]
    pub fn pending_tasks(&self) -> Vec<String> {
        self.tasks_for(Boot::default(), false)
    }

    /// Only check pending restart actions on the next verified boot. A
    /// handoff with no linked issue cannot be verified by a diagnostic.
    #[must_use]
    pub fn restart_tasks(&self, boot: impl Into<Boot>) -> Vec<String> {
        self.tasks_for(boot.into(), true)
    }

    fn tasks_for(&self, boot: Boot, restarts_only: bool) -> Vec<String> {
        let mut out = vec![];
        let mut seen = std::collections::HashSet::new();
        for attempt in self.attempts.iter().rev() {
            let Some(id) = &attempt.issue_id else {
                continue;
            };
            if !seen.insert(id)
                || matches!(attempt.outcome, Outcome::Cleared | Outcome::Cancelled)
                || (restarts_only && !attempt.restarted(boot))
            {
                continue;
            }
            if let Some(rule) = crate::catalog().iter().find(|r| r.id == id) {
                let sources = if id == crate::windows_image::RULE {
                    crate::windows_image::VERIFICATION
                } else {
                    rule.source_tasks
                };
                for task in sources {
                    if !out.iter().any(|candidate| candidate == task) {
                        out.push((*task).to_string());
                    }
                }
            }
        }
        out
    }

    /// Reconcile only attempts for checks that were actually requested.
    pub fn reconcile(&mut self, requested: &[String]) {
        self.reconcile_on_boot(requested, Boot::default());
    }

    /// Only newly collected evidence from a confirmed later boot can
    /// supersede a pending restart. The finding itself may change sooner.
    pub fn reconcile_on_boot(&mut self, requested: &[String], boot: impl Into<Boot>) {
        let boot = boot.into();
        let mut seen = std::collections::HashSet::new();
        for (index, attempt) in self.attempts.iter_mut().enumerate().rev() {
            let Some(id) = &attempt.issue_id else {
                continue;
            };
            if !seen.insert(id)
                || !matches!(
                    attempt.outcome,
                    Outcome::Unverified
                        | Outcome::AwaitingRecheck
                        | Outcome::ToolOpened
                        | Outcome::RestartNeeded
                        | Outcome::RestartUnverified
                        | Outcome::StillDetected
                )
            {
                continue;
            }
            let Some(spec) = crate::catalog().iter().find(|r| r.id == id) else {
                continue;
            };
            if id == crate::windows_image::RULE {
                // A clean quick flag cannot verify a past repair.
                if !requested
                    .iter()
                    .any(|task| task == crate::windows_image::DEEP)
                {
                    continue;
                }
                attempt.outcome = if self.insights.image_health.deep_verified() {
                    Outcome::Cleared
                } else if self
                    .rules
                    .iter()
                    .any(|rule| rule.id == *id && rule.status == IssueStatus::Detected)
                {
                    Outcome::StillDetected
                } else {
                    Outcome::Unverified
                };
                continue;
            }
            if requested.is_empty()
                || (spec.source_tasks.is_empty() && id != "temp_files")
                || !spec
                    .source_tasks
                    .iter()
                    .all(|task| requested.iter().any(|t| t == task))
            {
                continue;
            }
            if matches!(
                attempt.outcome,
                Outcome::RestartNeeded | Outcome::RestartUnverified
            ) && !attempt.restarted(boot)
            {
                attempt.outcome = if attempt.boot.is_none() || boot.reported.is_none() {
                    Outcome::RestartUnverified
                } else {
                    Outcome::RestartNeeded
                };
                continue;
            }
            let unverified = self
                .receipts
                .iter()
                .find(|r| r.index == index)
                .is_some_and(|r| {
                    r.changed_target
                        || (r.before.is_some() && r.after.is_none())
                        || r.evidence.as_ref().is_some_and(|e| !e.verified())
                });
            attempt.outcome = match self.rules.iter().find(|r| &r.id == id).map(|r| r.status) {
                Some(IssueStatus::Ok) if !unverified => Outcome::Cleared,
                Some(IssueStatus::Detected) => Outcome::StillDetected,
                _ => Outcome::Unverified,
            };
        }
    }

    /// A later failed, skipped or incomplete measurement supersedes a prior
    /// success for the same source, even if the cached rule still reads OK.
    #[must_use]
    pub fn can_verify(&self, id: &str) -> bool {
        if id == crate::windows_image::RULE && !self.insights.image_health.deep_verified() {
            return false;
        }
        if !crate::catalog().iter().any(|spec| spec.id == id) {
            return false;
        }
        self.rules
            .iter()
            .any(|s| s.id == id && s.status == IssueStatus::Ok)
            && self.evidence_sources(id).iter().all(|task| {
                self.rechecks
                    .iter()
                    .rev()
                    .find_map(|row| {
                        let Some(c) = row.coverage.as_ref() else {
                            return Some(false);
                        };
                        if c.retryable().chain(&c.skipped).any(|item| item == task) {
                            return Some(false);
                        }
                        c.collected.iter().any(|item| item == task).then_some(true)
                    })
                    .unwrap_or(true)
            })
    }

    /// Only present an earlier success as currently verified while its
    /// source checks still support it. Never rewrite the historical attempt.
    #[must_use]
    pub fn current_outcome(&self, step: &Attempt) -> Outcome {
        if step.outcome == Outcome::Cleared
            && (self.target_changed(step)
                || !step
                    .issue_id
                    .as_deref()
                    .is_some_and(|id| self.can_verify(id)))
        {
            Outcome::Unverified
        } else {
            step.outcome
        }
    }

    /// Give the user a useful answer without a model or any network call.
    /// Local details and device names stay here. Never use this text
    /// as the reviewed question.
    #[must_use]
    pub fn local_explanation(&self, beginner: bool) -> String {
        let mut lines = vec![self.title().to_owned()];
        let mut findings = self
            .rules
            .iter()
            .filter(|r| {
                r.status == IssueStatus::Detected
                    && (r.severity == crate::IssueSeverity::Critical || self.relevant(&r.id))
            })
            .collect::<Vec<_>>();
        findings.sort_by_key(|row| crate::next_steps::severity_rank(row.severity));
        if findings.is_empty() {
            lines.push("The completed checks did not pinpoint the cause. The problem may be intermittent or involve an unchecked area.".into());
        }
        for row in findings.iter().take(if beginner { 1 } else { 4 }) {
            lines.push(format!(
                "{} · {}\n{}",
                super::confidence(&row.id, row.status).label(),
                row.title(),
                self.evidence_reason(&row.id)
            ));
        }
        if let Some(advice) = self.device_advice() {
            lines.push(advice);
        }
        if !beginner {
            for item in self
                .insights
                .details
                .iter()
                .filter(|item| self.symptom.is_none_or(|s| s == item.symptom))
                .take(4)
            {
                lines.push(format!("{} · {}", item.title, item.detail));
            }
            if let Some(event) = self.insights.events.first() {
                lines.push(format!("{} UTC · {}. Compare with the time the symptom first appeared. Timing alone cannot identify the cause.",event.at.format("%Y-%m-%d %H:%M"),event.title));
            }
        }
        if let Some(step) = self.attempts.last() {
            let status = self.current_outcome(step);
            lines.push(format!(
                "{} · {}. {}",
                step.label(),
                status.label(),
                status.follow_up()
            ));
        } else if let Some(symptom) = self.symptom {
            lines.push(symptom.guide().next.into());
        } else {
            lines.push("Review the first finding in PC health, then rerun its checks. If you can reproduce a slowdown, mark the moment in Live Monitor.".into());
        }
        lines.join("\n\n")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recheck {
    /// Previous observation time by index into this recheck's bounded changes.
    /// Old records lack the detail and keep the wider original scan interval.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observation_starts: Vec<(usize, Timestamp)>,
    /// First later attempt, including actions performed in this same second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_offset: Option<usize>,
    #[serde(default)]
    pub coverage: Option<Coverage>,
    pub at: Timestamp,
    pub changes: Vec<Change>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeKind {
    New,
    Resolved,
    Updated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Typed catalog id for sharing. Observation text is always private.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    pub kind: ChangeKind,
    pub text: String,
}

/// Only comparable checks can be called new or resolved. An omitted or
/// failed source on either side is never an improvement.
#[must_use]
pub fn comparison(previous: &Case, current: &Case) -> Vec<Change> {
    if current.shared_readings(previous) == 0 {
        return vec![];
    }
    compare_states(current.shared_rules(previous), &previous.insights, current)
        .map(|(change, _)| change)
        .collect()
}

/// How problems changed between two saved scans, in the words History uses:
/// new, got worse, fixed. Decided with the same policy as [`comparison`]:
/// only checks both scans could judge, on the same hardware, count, and an
/// omitted or failed source on either side is never an improvement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueChanges {
    /// Rule ids that were fine before and are detected now.
    pub new: Vec<String>,
    /// Rule ids detected both times, now at a higher severity.
    pub worse: Vec<String>,
    /// Rule ids detected both times, now at a lower severity.
    pub better: Vec<String>,
    /// Rule ids that were detected before and are fine now.
    pub fixed: Vec<String>,
    /// Checks both scans judged the same way.
    pub unchanged: usize,
    /// Whether the scans share enough evidence to compare at all. When false,
    /// every list is empty and History says the scans can't be compared.
    pub comparable: bool,
}

/// Problem-level changes from `previous` to `current`.
#[must_use]
pub fn issue_changes(previous: &Case, current: &Case) -> IssueChanges {
    let mut out = IssueChanges::default();
    if current.shared_readings(previous) == 0 {
        return out;
    }
    out.comparable = true;
    for (old, new) in current.shared_rules(previous) {
        match (old.status, new.status) {
            (IssueStatus::Ok, IssueStatus::Detected) => out.new.push(new.id.clone()),
            (IssueStatus::Detected, IssueStatus::Ok) => out.fixed.push(new.id.clone()),
            (IssueStatus::Detected, IssueStatus::Detected)
                if crate::next_steps::severity_rank(new.severity)
                    < crate::next_steps::severity_rank(old.severity) =>
            {
                out.worse.push(new.id.clone());
            }
            (IssueStatus::Detected, IssueStatus::Detected)
                if crate::next_steps::severity_rank(new.severity)
                    > crate::next_steps::severity_rank(old.severity) =>
            {
                out.better.push(new.id.clone());
            }
            _ => out.unchanged += 1,
        }
    }
    out
}

/// The same check ID or display label can refer to different hardware.
/// Apply one comparison policy to the timeline, rule changes, reference
/// selection and recheck counts. Legacy rows retain their original values.
#[derive(Clone, Copy)]
pub(super) struct Subjects {
    volumes: bool,
    locations: bool,
    battery: bool,
}

impl Subjects {
    fn between(previous: &Insights, current: &Insights) -> Self {
        Self {
            volumes: current.measurements.same_inventory(&previous.measurements),
            locations: current
                .storage
                .as_ref()
                .zip(previous.storage.as_ref())
                .is_some_and(|(now, old)| now.matches(old)),
            battery: current
                .battery
                .as_ref()
                .zip(previous.battery.as_ref())
                .is_some_and(|(now, old)| now.same_pack(old)),
        }
    }

    pub(super) fn matches(self, source_or_rule: &str) -> bool {
        match source_or_rule {
            "low_disk_space" | "logical_disk" => self.volumes,
            "space_consumers" | "disk_usage" => self.locations,
            "battery_degraded" | "battery_report" => self.battery,
            _ => true,
        }
    }
}

fn known_pairs<'a>(
    previous: &'a [RuleState],
    current: &'a [RuleState],
    subjects: Subjects,
) -> impl Iterator<Item = (&'a RuleState, &'a RuleState)> {
    let known = |row: &RuleState| matches!(row.status, IssueStatus::Ok | IssueStatus::Detected);
    current.iter().filter_map(move |new| {
        let old = previous.iter().find(|r| r.id == new.id)?;
        (known(old) && known(new) && subjects.matches(&new.id)).then_some((old, new))
    })
}

fn observed_pairs<'a>(
    previous: &'a Insights,
    current: &'a Insights,
) -> impl Iterator<Item = (&'a Observation, &'a Observation)> {
    let subjects = Subjects::between(previous, current);
    current.observations.iter().filter_map(move |new| {
        // Driver display names are not identities. Compare them only in
        // the device-keyed inspection view.
        if new.source == "drivers_list" || !subjects.matches(&new.source) {
            return None;
        }
        let old = previous
            .observations
            .iter()
            .find(|r| r.source == new.source && r.key == new.key)?;
        Some((old, new))
    })
}

// Carry the observation source locally so the timeline can date each
// change without parsing display text or changing the stored case format.
fn compare_states<'a>(
    rules: impl Iterator<Item = (&'a RuleState, &'a RuleState)>,
    insights: &'a Insights,
    current: &'a Case,
) -> impl Iterator<Item = (Change, Option<&'a str>)> {
    let findings = rules.filter_map(|(old, new)| {
        let kind = match (old.status, new.status) {
            (IssueStatus::Ok, IssueStatus::Detected) => ChangeKind::New,
            (IssueStatus::Detected, IssueStatus::Ok) => ChangeKind::Resolved,
            _ => return None,
        };
        Some((
            Change {
                rule: Some(new.id.clone()),
                kind,
                text: new.title().into(),
            },
            None,
        ))
    });
    let readings = observed_pairs(insights, &current.insights)
        .filter(|(old, obs)| old.value != obs.value)
        .map(|(old, obs)| {
            (
                Change {
                    rule: None,
                    kind: ChangeKind::Updated,
                    text: format!("{} · {} → {}", obs.key, old.value, obs.value),
                },
                Some(obs.source.as_str()),
            )
        });
    findings.chain(readings)
}

fn append_comparison(previous: &Case, current: &Case, items: &mut Vec<TimelineItem>) {
    if current.shared_readings(previous) == 0 {
        return;
    }
    for (delta, source) in
        compare_states(current.shared_rules(previous), &previous.insights, current)
    {
        // A recheck already has a dated entry for each transition it found.
        if current.rechecks.iter().any(|r| r.changes.contains(&delta)) {
            continue;
        }
        let at = current.observed_at(&delta, source);
        let since = previous.observed_at(&delta, source);
        let label = match delta.kind {
            ChangeKind::New => "New finding",
            ChangeKind::Resolved => "Verified clear",
            ChangeKind::Updated => "Change observed at scan",
        };
        items.push(TimelineItem {
            source: TimelineSource::Between(since),
            at,
            title: label.into(),
            detail: delta.text,
        });
    }
}

fn append_rechecks(current: &Case, items: &mut Vec<TimelineItem>) {
    for recheck in &current.rechecks {
        let count = recheck.changes.len();
        let noun = if count == 1 { "change" } else { "changes" };
        items.push(TimelineItem {
            source: TimelineSource::Recheck,
            at: recheck.at,
            title: "Rechecked".into(),
            detail: recheck.coverage.as_ref().map_or_else(
                || format!("{} · {count} comparable {noun}", current.title()),
                |c| format!("{} · {} · {count} {noun}", current.title(), c.summary()),
            ),
        });
        for (index, delta) in recheck.changes.iter().enumerate() {
            let what = match delta.kind {
                ChangeKind::New => "Detected on recheck",
                ChangeKind::Resolved => "Verified clear on recheck",
                ChangeKind::Updated => "Changed on recheck",
            };
            items.push(TimelineItem {
                source: if delta.kind == ChangeKind::Updated {
                    let start = recheck
                        .observation_starts
                        .iter()
                        .find(|(i, _)| *i == index)
                        .map_or(current.at, |(_, at)| *at);
                    TimelineSource::Between(start)
                } else {
                    TimelineSource::Recheck
                },
                at: recheck.at,
                title: what.into(),
                detail: delta.text.clone(),
            });
        }
    }
}

#[must_use]
pub fn timeline(cases: &[&Case]) -> Vec<TimelineItem> {
    let mut items = timeline_entries(cases);
    items.truncate(120);
    items
}

/// Pass cases newest first so later verdicts supersede inherited ones.
/// The explorer filters these retained events before imposing a display cap.
#[must_use]
pub fn timeline_entries(cases: &[&Case]) -> Vec<TimelineItem> {
    let mut items = vec![];
    let mut seen_attempts = std::collections::HashSet::new();
    for (i, current) in cases.iter().enumerate() {
        items.extend(current.insights.events.iter().cloned());
        items.extend(current.feedback.iter().map(|entry| TimelineItem {
            source: TimelineSource::Feedback,
            at: entry.at,
            title: "Symptom feedback".into(),
            detail: format!("{} · {}", current.title(), entry.answer.label()),
        }));
        append_rechecks(current, &mut items);
        if let Some(clip) = &current.recording {
            items.push(TimelineItem {
                source: TimelineSource::Recording,
                at: clip.at,
                title: "Performance recording".into(),
                detail: clip.summary.clone(),
            });
            items.extend(clip.nearby.iter().cloned());
            items.extend(
                clip.marks
                    .iter()
                    .enumerate()
                    .map(|(index, &at)| TimelineItem {
                        source: TimelineSource::Mark,
                        at,
                        title: "Slowdown marked".into(),
                        detail: clip.mark_detail(index).unwrap_or_else(|| {
                            "Marked by the user during a performance recording.".into()
                        }),
                    }),
            );
        }
        let findings = current
            .rules
            .iter()
            .filter(|r| r.status == IssueStatus::Detected)
            .count();
        items.push(TimelineItem {
            source: TimelineSource::Scan,
            at: current.at,
            title: current.title().into(),
            detail: if current.rechecks.is_empty() {
                let noun = if findings == 1 { "finding" } else { "findings" };
                format!("Scan · {findings} {noun}")
            } else {
                "Original scan · see later rechecks for changes".into()
            },
        });
        for (index, attempt) in current.attempts.iter().enumerate() {
            if !seen_attempts.insert(current.attempt_origin(index, cases)) {
                continue;
            }
            items.push(TimelineItem {
                source: TimelineSource::Action,
                at: attempt.at,
                title: attempt.label().into(),
                detail: attempt.outcome.label().into(),
            });
        }
        if let Some(previous) = current.reference(cases[i + 1..].iter().copied()) {
            append_comparison(previous, current, &mut items);
        }
    }
    items.sort_by(|a, b| {
        b.at.cmp(&a.at)
            .then(a.title.cmp(&b.title))
            .then(a.detail.cmp(&b.detail))
    });
    items.dedup_by(|a, b| a.source != TimelineSource::Action && a == b);
    items
}
