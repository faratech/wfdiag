//! Local troubleshooting read model. None of these records authorize actions.
use std::sync::Arc;
use wfdiag_native_issues::guidance::{
    AreaStatus, Case, Change, TimelineItem, comparison, health, timeline_entries,
};

/// Recovery of the open case, independent of unrelated History requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionRecovery {
    /// No pending recovery for this scan.
    #[default]
    Idle,
    /// History is checking whether this exact record survived.
    Reading,
    /// The read ended without establishing whether the record survived.
    NeedsRetry,
}

impl SessionRecovery {
    /// Explain why the temporary view cannot accept edits yet.
    #[must_use]
    pub const fn message(self) -> Option<&'static str> {
        match self {
            Self::Idle => None,
            Self::Reading => Some(
                "Recovering saved session details. Wait for History to refresh before editing this session.",
            ),
            Self::NeedsRetry => Some(
                "The saved session could not be read. Close any program using the file, then refresh History before editing.",
            ),
        }
    }
}

/// The current assessment and a bounded window of local scan history.
#[derive(Clone, Debug, Default)]
pub struct CaseSnapshot {
    /// Frozen process observation or a selector into still-retained events.
    pub(crate) application: Option<super::applications::Focus>,
    /// A local boot observation, deliberately absent from shared summaries.
    pub(crate) boot: wfdiag_native_issues::guidance::Boot,
    pub(crate) dismissed_restarts: std::collections::HashSet<String>,
    /// Most recent retained session that can now be checked after a restart.
    pub restart_offer: Option<Arc<Case>>,
    /// Last committed projection. A pending or failed scan never edits it.
    pub current: Option<Arc<Case>>,
    /// Previous saved scans, newest first. Never includes the current scan.
    pub recent: Vec<Arc<Case>>,
    /// Growth of complete disk usage categories against one explicitly labeled scan.
    pub storage: Option<wfdiag_native_issues::guidance::StorageComparison>,
    /// One relevant step; unresolved attempts are never recommended again.
    pub recommendation: Option<wfdiag_native_issues::next_steps::NextStep>,
    /// Each conclusion is labeled separately from its severity.
    pub conclusions: Vec<wfdiag_native_issues::guidance::Conclusion>,
    /// Evidence coverage and findings by area.
    pub health: Vec<AreaStatus>,
    /// The original saved assessment selected by the user, while retained.
    pub known_good: Option<Arc<Case>>,
    /// A history worker operation is still resolving the reference.
    pub reference_pending: bool,
    /// Explain a missing or expired reference rather than quietly switching scans.
    pub reference_error: Option<String>,
    /// Comparison choice and observation time on each side, or why it is missing.
    pub comparison_label: Option<String>,
    /// Selected session may be just outside the recent display window.
    pub(crate) resumed: Option<Arc<Case>>,
    /// Differences between comparable checks.
    pub changes: Vec<Change>,
    /// Visual comparisons of compatible inventories and settings.
    pub source_differences: Arc<[SourceDifference]>,
    /// Trends over distinct boots, daily battery readings and recording times.
    pub trends: Vec<wfdiag_native_issues::guidance::Trend>,
    /// A single scoped, optional next measurement.
    pub suggestion: Option<super::follow_up::Suggestion>,
    /// Local incidents and changes, in reverse time order.
    pub timeline: Arc<Vec<TimelineItem>>,
    /// Whether the current scan was successfully saved to history.
    pub retained: bool,
    /// Whether a failed clear still needs a matching record check.
    pub recovery: SessionRecovery,
    /// Latest case update is still being saved.
    pub saving: bool,
    /// A read or write failure. The case is still available in memory.
    pub error: Option<String>,
}

fn comparison_result(shared: usize, changes: usize) -> String {
    let reading = if shared == 1 { "reading" } else { "readings" };
    match changes {
        0 => format!("No change across {shared} comparable {reading}."),
        1 => format!("1 change across {shared} comparable {reading}."),
        _ => format!("{changes} changes across {shared} comparable {reading}."),
    }
}

/// A small index of comparable sources. Rebuilt with case projection, never
/// from an event-loop telemetry tick. It never retains local field content.
#[derive(Clone, Debug)]
pub struct SourceDifference {
    /// Source and human title from the presentation catalog.
    pub source: &'static wfdiag_native_issues::guidance::inspect::Spec,
    /// Independently dated reference and current sample.
    pub reference: &'static str,
    /// Reference date.
    pub earlier: wfdiag_native_issues::Timestamp,
    /// Current date.
    pub latest: wfdiag_native_issues::Timestamp,
    /// Counts and a few local examples.
    pub delta: wfdiag_native_issues::guidance::inspect::Difference,
}

impl CaseSnapshot {
    fn source_differences(&self) -> Vec<SourceDifference> {
        use wfdiag_native_issues::guidance::inspect::{Difference, SPECS};
        let Some(current) = self.current.as_ref() else {
            return Vec::new();
        };
        SPECS
            .iter()
            .filter(|s| s.change)
            .filter_map(|source| {
                let prior = self.inspection_reference(source.id)?;
                let now = current.insights.measurements.facts.get(source.id)?;
                if Arc::ptr_eq(&now.dataset, prior.data) {
                    return None;
                }
                let delta = Difference::between(source.id, &now.dataset, prior.data);
                if delta.count() == 0 {
                    return None;
                }
                Some(SourceDifference {
                    source,
                    reference: prior.label,
                    earlier: prior.at,
                    latest: now.at,
                    delta,
                })
            })
            .collect()
    }
}

/// The exact original observation named by the comparison controls.
pub struct InspectionReference<'a> {
    /// Source of this reference.
    pub label: &'static str,
    /// Measurement time, independent of later session edits.
    pub at: wfdiag_native_issues::Timestamp,
    /// Immutable, local comparison data.
    pub data: &'a Arc<wfdiag_native_issues::guidance::inspect::Dataset>,
}

impl CaseSnapshot {
    /// The selected baseline for an individual readout. A lost, pending or
    /// incompatible explicit choice must not turn into a silent fallback.
    #[must_use]
    pub fn inspection_reference(&self, id: &str) -> Option<InspectionReference<'_>> {
        use wfdiag_native_issues::guidance::inspect;
        let current = self.current.as_deref()?;
        let values = &current.insights.measurements;
        let fact = values.facts.get(id)?;
        if !inspect::spec(id)?.change || fact.historical {
            return None;
        }
        let matching = |other: &Case| {
            let before = &other.insights.measurements;
            values.scope.is_some()
                && values.scope == before.scope
                && (current.session_id != other.session_id || fact.earlier.is_some())
                && before.facts.get(id).is_some_and(|f| !f.historical)
        };
        let (origin, case) = if current.resumed_from.is_some() {
            ("Resumed session", self.linked_case()?)
        } else if self.reference_pending {
            return None;
        } else if let Some(old) = self.known_good.as_deref() {
            ("Known-good scan", old)
        } else if self.reference_error.is_some() {
            return None;
        } else if let Some((at, data)) = &fact.earlier {
            return Some(InspectionReference {
                label: "Before recheck",
                at: *at,
                data,
            });
        } else {
            (
                "Previous comparable scan",
                self.recent.iter().find(|c| matching(c))?.as_ref(),
            )
        };
        if !matching(case) {
            return None;
        }
        let source = case.insights.measurements.facts.get(id)?;
        Some(InspectionReference {
            label: origin,
            at: source.at,
            data: &source.dataset,
        })
    }

    /// Only a still-retained parent can supply an earlier forum comparison.
    #[must_use]
    pub fn linked_case(&self) -> Option<&Case> {
        let id = self.current.as_ref()?.resumed_from.as_ref()?;
        self.resumed
            .iter()
            .chain(&self.recent)
            .find(|old| &old.session_id == id)
            .map(AsRef::as_ref)
    }

    fn project_comparison(&mut self) {
        self.changes.clear();
        self.storage = None;
        self.comparison_label = None;
        let Some(current) = &self.current else { return };
        let resumed = current.resumed_from.is_some();
        // Rejecting a replacement leaves the stored reference in place. An
        // expired or unreadable reference, however, must not fall back silently.
        if !resumed
            && (self.reference_pending
                || (self.reference_error.is_some() && self.known_good.is_none()))
        {
            self.comparison_label = self.reference_error.clone();
            return;
        }
        let reference = if !resumed && self.known_good.is_some() {
            self.known_good.as_deref()
        } else {
            current.reference(self.resumed.iter().chain(&self.recent).map(AsRef::as_ref))
        };
        self.storage = if resumed || self.known_good.is_some() {
            current.storage_comparison(
                reference,
                if resumed {
                    "Resumed session"
                } else {
                    "Known-good scan"
                },
            )
        } else {
            let previous = self
                .recent
                .iter()
                .find(|case| current.shares_storage(case))
                .map(AsRef::as_ref);
            current.storage_comparison(previous, "Last comparable storage scan")
        };
        let Some(old) = reference else {
            if current.resumed_from.is_some() {
                self.comparison_label=Some("The selected session is no longer retained. Its earlier evidence is unavailable.".into());
            }
            return;
        };
        let label = if resumed {
            "Resumed session"
        } else if self.known_good.is_some() {
            "Known-good scan"
        } else {
            "Last comparable scan"
        };
        let shared = current.shared_readings(old);
        let result = if shared == 0 {
            "No verified readings in common.".to_owned()
        } else {
            self.changes = comparison(old, current);
            comparison_result(shared, self.changes.len())
        };
        self.comparison_label = Some(format!(
            "{label} · {}\nCurrent · {}\n{result}",
            old.caption(),
            current.caption()
        ));
    }

    pub(crate) fn project(&mut self) {
        self.project_comparison();
        self.source_differences = self.source_differences().into();
        let records: Vec<_> = self
            .current
            .iter()
            .chain(&self.recent)
            .map(AsRef::as_ref)
            .collect();
        self.restart_offer = {
            let mut seen = std::collections::HashSet::new();
            // Resumed cases copy prior attempts. Only the newest observation
            // of each attempt may prompt, even if the older file still exists.
            self.current
                .iter()
                .chain(&self.recent)
                .find(|case| {
                    let mut pending = false;
                    for (index, step) in case.attempts.iter().enumerate().rev() {
                        if seen.insert(case.attempt_origin(index, &records))
                            && step.restarted(self.boot)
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
        self.trends = wfdiag_native_issues::guidance::trends(&records);
        self.timeline = Arc::new(timeline_entries(&records));
    }
}

impl CaseSnapshot {
    /// Comparison for a specific volume. An explicit reference is never
    /// silently replaced with a better-looking previous measurement.
    #[must_use]
    pub fn volume_reference<'a>(
        &'a self,
        volume: &wfdiag_native_issues::guidance::readings::Volume,
    ) -> Option<(
        &'static str,
        &'a wfdiag_native_issues::guidance::readings::Volume,
        wfdiag_native_issues::Timestamp,
    )> {
        let current = self.current.as_ref()?;
        if current.insights.measurements.historical || current.insights.measurements.incomplete {
            return None;
        }
        let matching = |reference: &'a Case| {
            let readings = &reference.insights.measurements;
            let old = readings.volume(&volume.name)?;
            if readings.historical
                || readings.incomplete
                || !volume.same_volume(old)
                || reference.session_id == current.session_id
            {
                return None;
            }
            Some((old, readings.volume_time?))
        };
        let (label, (old, at)) = if current.resumed_from.is_some() {
            ("Resumed session", matching(self.linked_case()?)?)
        } else if self.reference_pending {
            return None;
        } else if let Some(reference) = self.known_good.as_deref() {
            ("Known-good scan", matching(reference)?)
        } else if self.reference_error.is_some() {
            return None;
        } else {
            (
                "Previous comparable scan",
                self.recent.iter().find_map(|c| matching(c))?,
            )
        };
        Some((label, old, at))
    }
}

#[cfg(test)]
mod tests {
    use super::comparison_result;

    #[test]
    fn comparison_labels_count_readings_and_changes_independently() {
        assert_eq!(
            comparison_result(1, 0),
            "No change across 1 comparable reading."
        );
        assert_eq!(
            comparison_result(1, 1),
            "1 change across 1 comparable reading."
        );
        assert_eq!(
            comparison_result(2, 1),
            "1 change across 2 comparable readings."
        );
        assert_eq!(
            comparison_result(3, 2),
            "2 changes across 3 comparable readings."
        );
    }
}
