//! Fresh task outcomes and earlier observations are different evidence.
//! A failed collector may keep a local reference, never a current verdict.
use super::{Case, Insights, RuleState};
use crate::{IssueStatus, Timestamp, catalog};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub source: String,
    pub at: Timestamp,
    pub text: String,
    pub states: Vec<(String, IssueStatus)>,
}

impl Reading {
    /// A partial check can replace one rule without measuring its siblings.
    /// Keep only the untouched states at the original time. The old combined
    /// description could mention replaced metrics, so rebuild it from those states.
    fn keep_unmeasured(&mut self, fresh: &Self) -> bool {
        self.states
            .retain(|(id, _)| !fresh.states.iter().any(|(measured, _)| measured == id));
        if self.states.is_empty() {
            return false;
        }
        self.text = state_labels(&self.states).collect::<Vec<_>>().join(" · ");
        true
    }
}

/// Task counts are mutually exclusive. A completed collector can still
/// leave a rule undecidable. No private reading is part of the summary.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coverage {
    pub collected: Vec<String>,
    pub failed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timed_out: Vec<String>,
    pub skipped: Vec<String>,
    pub incomplete: Vec<String>,
    pub comparable: usize,
    pub previous: Vec<Reading>,
}

pub struct CheckNotice {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub retry: Option<String>,
}

impl Coverage {
    /// Without a current permission check, never suggest sending new probes.
    pub fn notices(&self, label: impl Fn(&str) -> Option<String>) -> Vec<CheckNotice> {
        self.notices_with_access(|id| label(id).map(|name| (name, id != "network_path")))
    }

    /// Supply each task's display name and whether an immediate retry is allowed.
    pub fn notices_with_access(
        &self,
        task: impl Fn(&str) -> Option<(String, bool)>,
    ) -> Vec<CheckNotice> {
        self.retryable()
            .chain(&self.skipped)
            .filter_map(|id| {
                let (name, runnable) = task(id)?;
                let skipped = self.skipped.contains(id);
                let history_only = id == "windows_update" && self.incomplete.contains(id);
                let title = if skipped {
                    format!("Skipped · {name}")
                } else if self.timed_out.contains(id) {
                    format!("Timed out · {name}")
                } else if history_only {
                    "Check pending updates in Windows Update settings".to_owned()
                } else if self.incomplete.contains(id) {
                    format!("Inconclusive · {name}")
                } else if id == "logical_disk" {
                    "Couldn’t recheck disk space".into()
                } else {
                    format!("Couldn’t recheck · {name}")
                };
                let previous: Vec<_> = self
                    .previous
                    .iter()
                    .rev()
                    .filter(|row| row.source == *id)
                    .map(|row| {
                        format!(
                            "Previous reading · {} UTC · {}",
                            row.at.format("%Y-%m-%d %H:%M:%S"),
                            row.text
                        )
                    })
                    .collect();
                let detail = if previous.is_empty() {
                    "No earlier verified reading is available.".to_owned()
                } else {
                    previous.join("\n")
                };
                Some(CheckNotice {
                    id: id.clone(),
                    title,
                    detail,
                    retry: (!skipped && runnable && !history_only).then(|| {
                        if id == "logical_disk" {
                            "Retry disk check".to_owned()
                        } else {
                            format!("Retry · {name}")
                        }
                    }),
                })
            })
            .collect()
    }

    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "{} collected · {} failed · {} timed out · {} skipped · {} inconclusive · {} comparable",
            self.collected.len(),
            self.failed.len(),
            self.timed_out.len(),
            self.skipped.len(),
            self.incomplete.len(),
            self.comparable
        )
    }

    pub fn retryable(&self) -> impl Iterator<Item = &String> {
        self.failed
            .iter()
            .chain(&self.timed_out)
            .chain(&self.incomplete)
    }

    #[must_use]
    pub fn comparable_message(&self) -> &'static str {
        if self.comparable == 0 {
            "No comparable readings were available."
        } else {
            "No change in the comparable readings."
        }
    }
}

fn relevant<'a>(
    source: &'a str,
    rules: &'a [RuleState],
    image: crate::windows_image::ImageHealth,
) -> impl Iterator<Item = &'a RuleState> {
    rules.iter().filter(move |rule| {
        if rule.id == crate::windows_image::RULE {
            return source == image.primary();
        }
        catalog()
            .iter()
            .any(|spec| spec.id == rule.id && spec.source_tasks == [source])
    })
}

fn known(rule: &RuleState) -> bool {
    matches!(rule.status, IssueStatus::Ok | IssueStatus::Detected)
}

fn state_labels(states: &[(String, IssueStatus)]) -> impl Iterator<Item = String> {
    states.iter().map(|(id, status)| {
        let title = catalog()
            .iter()
            .find(|r| r.id == id)
            .map_or("Unknown check", |r| r.title);
        let label = if *status == IssueStatus::Detected {
            "detected"
        } else {
            "clear"
        };
        format!("{title} · {label}")
    })
}

fn reading(
    source: &str,
    at: Timestamp,
    rules: &[RuleState],
    insights: &Insights,
) -> Option<Reading> {
    let mut parts: Vec<_> = insights
        .observations
        .iter()
        .filter(|item| item.source == source)
        .take(3)
        .map(|item| format!("{} · {}", item.key, item.value))
        .collect();
    let states: Vec<_> = relevant(source, rules, insights.image_health)
        .filter(|r| known(r))
        .map(|rule| (rule.id.clone(), rule.status))
        .collect();
    parts.extend(state_labels(&states));
    (!parts.is_empty()).then(|| Reading {
        source: source.to_owned(),
        at,
        text: parts.join(" · "),
        states,
    })
}

impl Case {
    /// Replace only readings for sources freshly checked. Preserve the time
    /// of each last usable result across unrelated rechecks and failures.
    pub(super) fn record_readings(
        &mut self,
        at: Timestamp,
        coverage: &mut Coverage,
        subjects: super::sessions::Subjects,
    ) {
        let old = self.last_readings.clone();
        let mut collected = Vec::new();
        for task in std::mem::take(&mut coverage.collected) {
            let current = reading(&task, at, &self.rules, &self.insights);
            let undecided =
                relevant(&task, &self.rules, self.insights.image_health).any(|r| !known(r));
            if let Some(row) = current {
                if subjects.matches(&task)
                    && self.last_readings.iter().any(|old| {
                        old.source == task
                            && (old
                                .states
                                .iter()
                                .any(|(id, _)| row.states.iter().any(|(new, _)| id == new))
                                || (old.states.is_empty() && row.states.is_empty()))
                    })
                {
                    coverage.comparable += 1;
                }
                self.last_readings
                    .retain_mut(|r| r.source != task || (undecided && r.keep_unmeasured(&row)));
                self.last_readings.push(row);
            }
            if undecided {
                coverage.incomplete.push(task);
            } else {
                collected.push(task);
            }
        }
        coverage.collected = collected;
        coverage.previous = old
            .into_iter()
            .filter(|r| {
                coverage
                    .retryable()
                    .chain(&coverage.skipped)
                    .any(|id| *id == r.source)
            })
            .collect();
    }

    pub(super) fn initial_readings(&mut self) {
        let mut sources: Vec<&str> = catalog()
            .iter()
            .flat_map(|spec| spec.source_tasks.iter().copied())
            .chain([self.insights.image_health.primary()])
            .chain(self.insights.observations.iter().map(|o| o.source.as_str()))
            .filter(|id| !id.is_empty())
            .collect();
        sources.sort_unstable();
        sources.dedup();
        self.last_readings = sources
            .into_iter()
            .filter_map(|id| reading(id, self.at, &self.rules, &self.insights))
            .collect();
    }
}
