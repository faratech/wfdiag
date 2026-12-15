//! Offline application troubleshooting. Keep uncertain names separate and
//! prepare optional assistant input from counts, never from local strings.
use super::cases::CaseSnapshot;
use crate::ports::monitor::ProcessPage;
use std::collections::{BTreeMap, BTreeSet};
use wfdiag_native_issues::{
    Timestamp,
    guidance::{
        RecordingNote,
        applications::{Failure, Identity, image_name},
    },
};

/// The exact row displayed in Processes, or a Windows failure group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Both fields must match a row in the current process page.
    Running {
        /// Windows process ID.
        pid: u32,
        /// Creation time prevents reusing a recycled PID.
        start_time: i64,
    },
    /// Opaque key from the local failure list.
    Recent(Identity),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Focus {
    selection: Selection,
    name: String,
    observation: Option<String>,
}

/// One local, read-only assessment with independent evidence sections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppReport {
    /// Image name for local display only.
    pub name: String,
    /// How the app was selected and what can be inferred.
    pub context: String,
    /// Which Windows events were counted.
    pub assessment: String,
    /// Event IDs, times and observed versions.
    pub events: Vec<String>,
    /// Marked performance observations are name matches only.
    pub marks: Vec<String>,
    /// A next check that does not require a provider.
    pub next: &'static str,
    pub(crate) question: String,
}

type Groups<'a> = BTreeMap<&'a Identity, BTreeSet<&'a Failure>>;
fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else if noun == "crash" {
        format!("{n} crashes")
    } else {
        format!("{n} {noun}s")
    }
}

fn percent(value: f32) -> String {
    if value.is_finite() && (0.0..=100.0).contains(&value) {
        format!("{value:.1}%")
    } else {
        "unavailable".to_owned()
    }
}

impl CaseSnapshot {
    fn failures(&self) -> Groups<'_> {
        let mut groups = Groups::new();
        for event in self
            .current
            .iter()
            .chain(&self.recent)
            .flat_map(|case| case.insights.applications.iter().take(100))
        {
            groups.entry(&event.id).or_default().insert(event);
        }
        groups
    }

    pub(super) fn selected_application(&self) -> Option<&Selection> {
        let selection = &self.application.as_ref()?.selection;
        if let Selection::Recent(id) = selection
            && !self.failures().contains_key(id)
        {
            return None;
        }
        Some(selection)
    }

    /// Same executable names from different locations remain separate.
    /// Repeated scans of the same Windows entry count once.
    #[must_use]
    pub fn recent_apps(&self) -> Vec<(Selection, String)> {
        let mut choices = self
            .failures()
            .into_iter()
            .filter_map(|(identity, events)| {
                let last = events.last()?;
                let evidence = if identity.isolated() {
                    "single event · location unknown".to_owned()
                } else {
                    format!("{} at one location", counted(events.len(), "event"))
                };
                let label = format!("{} · {} · {evidence}", identity.name(), last.description());
                Some((last.at, Selection::Recent(identity.clone()), label))
            })
            .collect::<Vec<_>>();
        choices.sort_by_key(|row| std::cmp::Reverse(row.0));
        choices
            .into_iter()
            .take(24)
            .enumerate()
            .map(|(i, (_, choice, title))| (choice, format!("{} · {title}", i + 1)))
            .collect()
    }

    pub(crate) fn select_app(
        &mut self,
        selection: Selection,
        page: Option<&ProcessPage>,
    ) -> Option<()> {
        let (name, observation) = match &selection {
            Selection::Running { pid, start_time } => {
                let page = page?;
                if page.creation_stamp(*pid) != Some(*start_time) {
                    return None;
                }
                let row = page
                    .items
                    .iter()
                    .find(|row| row.pid == *pid && row.creation_ticks == *start_time)?;
                let name = image_name(&row.name)?;
                let at = if page.captured_at > 0 {
                    format!(
                        "{} UTC",
                        Timestamp::from_secs(page.captured_at).format("%Y-%m-%d %H:%M:%S")
                    )
                } else {
                    "Time unavailable".into()
                };
                let detail = format!(
                    "Process snapshot · {at} · PID {pid}\nCPU {} · Memory {} · GPU {}\nA single reading cannot show a sustained slowdown. Windows events with this file name may be from another copy or instance.",
                    percent(row.cpu_percent),
                    percent(row.memory_percent),
                    row.gpu_percent
                        .map_or_else(|| "unavailable".into(), percent)
                );
                (name, Some(detail))
            }
            Selection::Recent(key) if self.failures().contains_key(key) => {
                (key.name().to_owned(), None)
            }
            Selection::Recent(_) => return None,
        };
        self.application = Some(Focus {
            selection,
            name,
            observation,
        });
        Some(())
    }

    fn marked_leads(&self, name: &str, clip: Option<&RecordingNote>) -> Vec<String> {
        self.current
            .iter()
            .chain(&self.recent)
            .filter_map(|c| c.recording.as_ref())
            .chain(clip)
            .flat_map(|recording| {
                recording
                    .app_leads
                    .iter()
                    .filter(|lead| recording.marks.contains(&lead.at))
            })
            .filter(|lead| lead.image == name)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .rev()
            .take(12)
            .map(wfdiag_native_issues::guidance::applications::MarkLead::description)
            .collect()
    }

    /// Rebuild against the current retained window on every review. A
    /// forgotten event cannot be resurrected from an old selection.
    #[must_use]
    pub fn app_report(&self, clip: Option<&RecordingNote>) -> Option<AppReport> {
        let focus = self.application.as_ref()?;
        let groups = self.failures();
        let candidates: Vec<_> = groups
            .iter()
            .filter(|(id, _)| id.name() == focus.name)
            .collect();
        let (selected, context, possible) = match &focus.selection {
            Selection::Recent(id) => (
                Some(groups.get(id)?),
                if id.isolated() {
                    "This event has no reliable file location. It is shown separately.".to_owned()
                } else {
                    "These events identify the same executable location. Versions and process instances may differ.".to_owned()
                },
                false,
            ),
            Selection::Running { .. } => (
                if candidates.len() == 1 {
                    Some(candidates[0].1)
                } else {
                    None
                },
                focus.observation.clone()?,
                true,
            ),
        };
        let rows: Vec<_> = selected.into_iter().flatten().copied().rev().collect();
        let count = |code| rows.iter().filter(|e| e.code == code).count();
        let (hangs, crashes, reports) = (count(1002), count(1000), count(1001));
        let versions = rows
            .iter()
            .filter_map(|row| row.version.as_ref())
            .collect::<BTreeSet<_>>()
            .len();
        let events = rows
            .iter()
            .take(12)
            .map(|event| event.description())
            .collect();
        let marks = self.marked_leads(&focus.name, clip);
        let coverage = self
            .current
            .as_ref()
            .is_some_and(|c| c.insights.error_log_checked);
        let ambiguous = possible && candidates.len() > 1;
        let assessment = if ambiguous {
            format!(
                "{} separate matches. Choose a recent event below to review it. These counts have not been combined.",
                candidates.len()
            )
        } else if rows.is_empty() {
            if coverage {"No matching application failures were found in the available logs. Older events may be missing."}
            else {"No matching evidence yet. Collect Windows application events for this PC."}.to_owned()
        } else {
            let prefix = if possible {
                "Possible match by file name · "
            } else {
                ""
            };
            format!(
                "{prefix}{} · {} · {} · {}. Reports can describe the same failure. Showing up to 12 latest entries.",
                counted(hangs, "hang"),
                counted(crashes, "crash"),
                counted(reports, "error report"),
                counted(versions, "known version")
            )
        };
        let next = if ambiguous {
            "Review each same-name match separately. Compare its time and version with the app you were using."
        } else if hangs >= 2 {
            "Repeated hangs were recorded. Mark the next freeze in Live Monitor and compare CPU, memory and disk activity."
        } else if crashes >= 2 || versions >= 2 {
            "Compare the versions in the crash entries with the installed app. Check the app publisher’s update history before changing Windows."
        } else if !coverage {
            "Collect application events. A missing log cannot rule out a failure."
        } else if !marks.is_empty() {
            "Compare the marked activity with a normal run of the same app. A resource leader alone cannot identify a cause."
        } else {
            "Record the next occurrence in Live Monitor and mark the moment the app slows down."
        };
        let question = format!(
            "Interpret this Windows app troubleshooting summary and suggest one safe, read-only next check. Do not infer causation. Current log coverage available: {coverage}. Selected by process name only: {possible}. Multiple ambiguous groups excluded: {ambiguous}. Observed hangs: {hangs}, crashes: {crashes}, potentially duplicate Windows reports: {reports}, distinct reported versions: {versions}. Name-only resource leads around user marks: {}. These may involve other instances. Missing evidence is inconclusive.",
            marks.len()
        );
        Some(AppReport {
            name: focus.name.clone(),
            context,
            assessment,
            events,
            marks,
            next,
            question,
        })
    }
}
