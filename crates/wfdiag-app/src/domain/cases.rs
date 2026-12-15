//! Local troubleshooting read model. None of these records authorize actions.
use std::sync::Arc;
use wfdiag_native_issues::Timestamp;
use wfdiag_native_issues::guidance::{
    AreaStatus, Case, Change, TimelineItem, comparison, health, timeline,
};

/// The current assessment and a bounded window of local scan history.
#[derive(Clone, Debug, Default)]
pub struct CaseSnapshot {
    /// A local boot observation, deliberately absent from shared summaries.
    pub(crate) boot: Option<Timestamp>,
    pub(crate) dismissed_restarts: std::collections::HashSet<String>,
    /// Most recent retained session that can now be checked after a restart.
    pub restart_offer: Option<Arc<Case>>,
    /// Last committed projection. A pending or failed scan never edits it.
    pub current: Option<Arc<Case>>,
    /// Previous saved scans, newest first. Never includes the current scan.
    pub recent: Vec<Arc<Case>>,
    /// One relevant step; unresolved attempts are never recommended again.
    pub recommendation: Option<wfdiag_native_issues::next_steps::NextStep>,
    /// Evidence coverage and findings by area.
    pub health: Vec<AreaStatus>,
    /// Differences between comparable checks.
    pub changes: Vec<Change>,
    /// Local incidents and changes, in reverse time order.
    pub timeline: Arc<Vec<TimelineItem>>,
    /// Whether the current scan was successfully saved to history.
    pub retained: bool,
    /// Latest case update is still being saved.
    pub saving: bool,
    /// A read or write failure. The case is still available in memory.
    pub error: Option<String>,
}

impl CaseSnapshot {
    pub(crate) fn project(&mut self) {
        self.restart_offer = {
            let mut seen = std::collections::HashSet::new();
            // Resumed cases copy prior attempts. Only the newest observation
            // of each attempt may prompt, even if the older file still exists.
            self.current
                .iter()
                .chain(&self.recent)
                .find(|case| {
                    let mut pending = false;
                    for step in case.attempts.iter().rev() {
                        if seen.insert((
                            step.at.secs,
                            step.action_id.clone(),
                            step.issue_id.clone(),
                        )) && step.restarted(self.boot)
                        {
                            pending = true;
                        }
                    }
                    pending
                        && !case.symptom_resolved
                        && !self.dismissed_restarts.contains(&case.session_id)
                        && !case.restart_tasks(self.boot).is_empty()
                })
                .cloned()
        };
        self.health = self
            .current
            .as_ref()
            .map_or_else(Vec::new, |case| health(&case.rules));
        self.changes = self
            .current
            .as_ref()
            .zip(self.recent.first())
            .map_or_else(Vec::new, |(case, old)| comparison(old, case));
        let records: Vec<_> = self
            .current
            .iter()
            .chain(&self.recent)
            .map(AsRef::as_ref)
            .collect();
        self.timeline = Arc::new(timeline(&records));
    }
}
