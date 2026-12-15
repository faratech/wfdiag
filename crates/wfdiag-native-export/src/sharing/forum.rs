//! The forum title is the only free-text field. It starts with catalog text,
//! never the local session note. Optional context is selected from closed lists.
use super::{Case, Section, Selection};
use wfdiag_native_issues::{
    IssueStatus, catalog,
    guidance::{Attempt, Change, ChangeKind, Checkpoint, Coverage, Outcome, Symptom},
};

pub const ONSET: [&str; 6] = [
    "Leave onset out",
    "Today",
    "In the last week",
    "In the last month",
    "After a recent change",
    "For longer than a month",
];
pub const FREQUENCY: [&str; 5] = [
    "Leave frequency out",
    "Once so far",
    "Occasionally",
    "Every day",
    "Every time I try",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForumEdit {
    /// Zero starts a thread. Positive indexes select a case-bound range.
    ReplySince(usize),
    Title(String),
    Onset(usize),
    Frequency(usize),
    ToggleAttempt(usize),
    ToggleChanges,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptChoice {
    pub label: String,
    pub selected: bool,
    attempt: Attempt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReplyRange {
    Latest,
    Original,
    Linked(String),
    After(Checkpoint),
}

impl ReplyRange {
    fn label(&self) -> String {
        match self {
            Self::Latest => "Latest results".into(),
            Self::Original => "Since original scan".into(),
            Self::Linked(_) => "Since linked session".into(),
            Self::After(c) => format!("Update since {}", c.label()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForumDraft {
    ranges: Vec<(ReplyRange, usize)>,
    session: Option<String>,
    latest: Option<Checkpoint>,
    since: usize,
    pub title: String,
    pub onset: usize,
    pub frequency: usize,
    pub include_changes: bool,
    pub steps: Vec<AttemptChoice>,
}

fn title(symptom: Option<Symptom>) -> String {
    symptom.map_or_else(
        || "Help interpreting my Windows diagnostics".into(),
        |s| format!("{} · Windows troubleshooting", s.guide().label),
    )
}

fn question(symptom: Option<Symptom>) -> &'static str {
    match symptom {
        Some(Symptom::Slow) => "Which reading should I check while the PC is slow?",
        Some(Symptom::Sleep) => "What should I check to distinguish a wake from a restart?",
        Some(Symptom::Startup) => "What should I compare at my next startup?",
        Some(Symptom::Internet) => "Which connection check would narrow this down?",
        Some(Symptom::Update) => "What should I verify before retrying Windows Update?",
        Some(Symptom::Crash) => "Which event should I check around the next crash or freeze?",
        Some(Symptom::Battery) => {
            "How can I distinguish battery wear from an app using too much power?"
        }
        Some(Symptom::Gaming) => "Which measurement should I capture when the game stutters?",
        Some(Symptom::Space) => "What should I review before removing anything to free space?",
        Some(Symptom::Audio) => "Which sound or Bluetooth test should I try next?",
        Some(Symptom::Printer) => "What should I check in the print queue before changing drivers?",
        Some(Symptom::Security) => "Which protection status should I confirm in Windows Security?",
        None => "Which check would be most useful to run next?",
    }
}

/// A later failed, skipped or incomplete measurement supersedes a prior
/// success for the same source, even if the cached rule still reads OK.
fn can_verify(case: &Case, id: &str) -> bool {
    let Some(rule) = catalog().iter().find(|spec| spec.id == id) else {
        return false;
    };
    case.rules
        .iter()
        .any(|s| s.id == id && s.status == IssueStatus::Ok)
        && rule.source_tasks.iter().all(|task| {
            case.rechecks
                .iter()
                .rev()
                .find_map(|row| {
                    let Some(c) = row.coverage.as_ref() else {
                        return Some(false);
                    };
                    if c.failed
                        .iter()
                        .chain(&c.incomplete)
                        .chain(&c.skipped)
                        .any(|item| item == task)
                    {
                        return Some(false);
                    }
                    c.collected.iter().any(|item| item == task).then_some(true)
                })
                .unwrap_or(true)
        })
}

fn step_label(case: &Case, step: &Attempt) -> String {
    let outcome = if step.outcome == Outcome::Cleared
        && !step
            .issue_id
            .as_deref()
            .is_some_and(|id| can_verify(case, id))
    {
        Outcome::Unverified
    } else {
        step.outcome
    };
    format!("{} · {}", step.label(), outcome.label())
}

impl ForumDraft {
    #[must_use]
    pub fn new(case: Option<&Case>) -> Self {
        Self::with_link(case, None)
    }

    #[must_use]
    pub fn with_link(case: Option<&Case>, linked: Option<&Case>) -> Self {
        let mut ranges = Vec::new();
        if let Some(c) = case {
            if !c.rechecks.is_empty() || c.attempts.len() > c.inherited_attempts {
                let offset = c
                    .rechecks
                    .len()
                    .checked_sub(2)
                    .and_then(|i| c.attempt_start(i))
                    .unwrap_or(c.inherited_attempts);
                ranges.push((ReplyRange::Latest, offset));
                ranges.push((ReplyRange::Original, c.inherited_attempts));
            }
            if let Some(old) = linked.filter(|o| Some(&o.session_id) == c.resumed_from.as_ref()) {
                ranges.push((ReplyRange::Linked(old.session_id.clone()), 0));
            }
            ranges.extend((0..c.rechecks.len()).rev().filter_map(|index| {
                Some((
                    ReplyRange::After(c.checkpoint(index)?),
                    c.attempt_start(index)?,
                ))
            }));
        }
        Self {
            ranges,
            session: case.map(|c| c.session_id.clone()),
            latest: case.and_then(Case::latest_checkpoint),
            since: 0,
            title: title(case.and_then(|c| c.symptom)),
            onset: 0,
            frequency: 0,
            include_changes: true,
            steps: case
                .into_iter()
                .flat_map(|c| c.attempts.iter())
                .take(24)
                .map(|step| AttemptChoice {
                    label: case.map_or_else(String::new, |c| step_label(c, step)),
                    selected: true,
                    attempt: step.clone(),
                })
                .collect(),
        }
    }

    pub fn edit(&mut self, edit: ForumEdit) {
        match edit {
            ForumEdit::ReplySince(index) => {
                if index <= self.ranges.len() {
                    self.since = index;
                }
            }
            ForumEdit::Title(value) => self.title = value.chars().take(120).collect(),
            ForumEdit::Onset(index) if index < ONSET.len() => self.onset = index,
            ForumEdit::Frequency(index) if index < FREQUENCY.len() => self.frequency = index,
            ForumEdit::ToggleAttempt(index) => {
                if let Some(step) = self.steps.get_mut(index) {
                    step.selected = !step.selected;
                }
            }
            ForumEdit::ToggleChanges => self.include_changes = !self.include_changes,
            ForumEdit::Onset(_) | ForumEdit::Frequency(_) => {}
        }
    }

    #[must_use]
    pub const fn is_reply(&self) -> bool {
        self.since != 0
    }

    #[must_use]
    pub fn has_checkpoints(&self) -> bool {
        !self.ranges.is_empty()
    }

    #[must_use]
    pub fn reply_choices(&self) -> Vec<String> {
        std::iter::once("New forum post".to_owned())
            .chain(self.ranges.iter().map(|(range, _)| range.label()))
            .collect()
    }

    #[must_use]
    pub const fn reply_selection(&self) -> usize {
        self.since
    }

    #[must_use]
    pub fn first_step(&self) -> usize {
        self.since
            .checked_sub(1)
            .and_then(|i| self.ranges.get(i))
            .map_or(0, |(_, start)| *start)
    }

    fn reply_steps(&self, case: &Case, first: usize, lines: &mut Vec<String>) {
        for (step, choice) in case.attempts.iter().zip(&self.steps).skip(first) {
            if choice.selected
                && *step == choice.attempt
                && wfdiag_native_issues::find_remediation_metadata(&step.action_id).is_some()
            {
                lines.push(format!("Tried {}", step_label(case, step)));
            }
        }
    }

    /// The reply has its own allowlist. No full post body, private change
    /// text, free-form title, issue description or stored note enters it.
    pub(super) fn reply(
        &self,
        selection: &Selection,
        case: Option<&Case>,
        linked: Option<&str>,
        comparison: &[Change],
    ) -> Result<String, crate::ExportError> {
        let case = case
            .filter(|c| {
                Some(&c.session_id) == self.session.as_ref() && c.latest_checkpoint() == self.latest
            })
            .ok_or(crate::ExportError::InvalidSelection)?;
        let (range, first) = self
            .since
            .checked_sub(1)
            .and_then(|i| self.ranges.get(i))
            .ok_or(crate::ExportError::InvalidSelection)?;
        let (start, from, include_link) = match range {
            ReplyRange::Latest => (
                case.rechecks.len().saturating_sub(1),
                self.latest.as_ref().map_or(0, |c| c.sequence),
                false,
            ),
            ReplyRange::Original => (0, 0, false),
            ReplyRange::Linked(id)
                if linked == Some(id.as_str()) && case.resumed_from.as_ref() == Some(id) =>
            {
                (0, 0, true)
            }
            ReplyRange::Linked(_) => return Err(crate::ExportError::InvalidSelection),
            ReplyRange::After(checkpoint) => {
                let i = (0..case.rechecks.len())
                    .find(|&i| case.checkpoint(i).as_ref() == Some(checkpoint))
                    .ok_or(crate::ExportError::InvalidSelection)?;
                (i + 1, checkpoint.sequence, false)
            }
        };
        let subsequent = &case.rechecks[start..];
        let mut lines = Vec::new();
        if selection.includes(Section::Attempts) {
            self.reply_steps(case, *first, &mut lines);
        }
        if selection.includes(Section::Findings) && self.include_changes {
            let rows = subsequent
                .iter()
                .rev()
                .filter_map(|row| {
                    row.coverage
                        .as_ref()
                        .map(|coverage| (&row.changes, coverage))
                })
                .flat_map(|(changes, coverage)| {
                    changes.iter().map(move |change| (change, Some(coverage)))
                });
            let linked_rows = comparison
                .iter()
                .filter(|_| include_link)
                .map(|change| (change, None));
            let mut shown = std::collections::HashSet::new();
            for (change, coverage) in rows.chain(linked_rows) {
                if let Some((id, label)) = shareable_change(case, change, coverage)
                    && shown.insert(id)
                {
                    lines.push(label);
                }
            }
        }
        if selection.includes(Section::Coverage) {
            for row in subsequent {
                match &row.coverage {
                    Some(c)
                        if c.failed.is_empty()
                            && c.incomplete.is_empty()
                            && c.skipped.is_empty()
                            && c.comparable > 0 => {}
                    Some(c) => lines.push(format!("Limited recheck · {}", c.summary())),
                    None => lines.push("Recheck coverage unavailable.".into()),
                }
            }
        }
        if selection.includes(Section::Symptom)
            && let Some(entry) = case.feedback.iter().rev().find(|f| {
                f.checkpoint.session_id == case.session_id && f.checkpoint.sequence >= from
            })
        {
            lines.push(format!("Symptom · {}", entry.answer.label()));
        }
        if lines.is_empty() {
            return Ok("No new shareable results since this recheck.".into());
        }
        let mut text = vec!["[B]Troubleshooting update[/B]".to_owned()];
        text.extend(lines);
        Ok(text.join("\n"))
    }

    pub(super) fn steps(&self, case: Option<&Case>) -> Vec<String> {
        let mut lines: Vec<_> = case
            .into_iter()
            .flat_map(|c| c.attempts.iter())
            .zip(&self.steps)
            .filter(|(step, choice)| choice.selected && *step == &choice.attempt)
            .filter_map(|(step, _)| case.map(|c| step_label(c, step)))
            .collect();
        if lines.is_empty() {
            lines.push("No steps selected for sharing.".into());
        }
        lines
    }

    pub(super) fn post(
        &self,
        selection: &Selection,
        case: Option<&Case>,
        body: &str,
        comparison: &[Change],
    ) -> String {
        let context = selection.includes(Section::Symptom);
        let symptom = case.filter(|_| context).and_then(|c| c.symptom);
        let clean_title: String = self
            .title
            .chars()
            .take(120)
            .filter(|c| {
                !c.is_control()
                    && !matches!(c,'['|']'|'<'|'>'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
            .collect();
        let heading = if context && !clean_title.trim().is_empty() {
            clean_title.trim().to_owned()
        } else {
            title(symptom)
        };
        let mut lines = vec![format!("[B]{heading}[/B]")];
        if context {
            for (label, index, choices) in [
                ("Started", self.onset, ONSET.as_slice()),
                ("Frequency", self.frequency, FREQUENCY.as_slice()),
            ] {
                if index != 0
                    && let Some(value) = choices.get(index)
                {
                    lines.push(format!("{label} · {value}"));
                }
            }
        }
        lines.push(format!("[CODE]\n{body}[/CODE]"));
        if self.include_changes
            && selection.includes(Section::Findings)
            && let Some(c) = case
        {
            let mut seen = std::collections::HashSet::new();
            for change in c
                .rechecks
                .iter()
                .rev()
                .flat_map(|r| &r.changes)
                .chain(comparison)
            {
                if let Some((id, label)) = shareable_change(c, change, None)
                    && seen.insert(id)
                {
                    lines.push(label);
                }
            }
        }
        lines.push(String::new());
        lines.push(question(symptom).into());
        lines.join("\n")
    }
}

/// Never infer recovery from a failed source, or expose the private text
/// of an observation. Linked comparisons are already limited to known pairs.
fn shareable_change(
    case: &Case,
    change: &Change,
    coverage: Option<&Coverage>,
) -> Option<(&'static str, String)> {
    let id = change.rule.as_deref()?;
    let rule = catalog().iter().find(|spec| spec.id == id)?;
    let state = case.rules.iter().find(|s| s.id == id)?;
    let label = match (change.kind, state.status) {
        (ChangeKind::New, IssueStatus::Detected) => "New finding",
        (ChangeKind::Resolved, IssueStatus::Ok) if can_verify(case, id) => "Verified clear",
        _ => return None,
    };
    if let Some(c) = coverage
        && (!rule
            .source_tasks
            .iter()
            .any(|source| c.collected.iter().any(|task| task == source))
            || rule.source_tasks.iter().any(|source| {
                c.failed
                    .iter()
                    .chain(&c.skipped)
                    .chain(&c.incomplete)
                    .any(|task| task == source)
            }))
    {
        return None;
    }
    Some((rule.id, format!("{label} · {}", rule.title)))
}
