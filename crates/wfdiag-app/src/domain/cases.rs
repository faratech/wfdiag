//! Local troubleshooting read model. None of these records authorize actions.
use std::sync::Arc;
use wfdiag_native_issues::guidance::{
    AreaStatus, Case, Change, TimelineItem, comparison, health, timeline,
};

/// The current assessment and a bounded window of local scan history.
#[derive(Clone, Debug, Default)]
pub struct CaseSnapshot {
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
