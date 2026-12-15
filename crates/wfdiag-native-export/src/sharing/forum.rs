//! The forum title is the only free-text field. It starts with catalog text,
//! never the local session note. Optional context is selected from closed lists.
use super::{Case, Section, Selection};
use wfdiag_native_issues::{
    IssueStatus, catalog,
    guidance::{Attempt, Change, ChangeKind, Symptom},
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
pub struct ForumDraft {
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

impl ForumDraft {
    #[must_use]
    pub fn new(case: Option<&Case>) -> Self {
        Self {
            title: title(case.and_then(|c| c.symptom)),
            onset: 0,
            frequency: 0,
            include_changes: true,
            steps: case
                .into_iter()
                .flat_map(|c| c.attempts.iter())
                .take(24)
                .map(|step| AttemptChoice {
                    label: format!("{} · {}", step.label(), step.outcome.label()),
                    selected: true,
                    attempt: step.clone(),
                })
                .collect(),
        }
    }

    pub fn edit(&mut self, edit: ForumEdit) {
        match edit {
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

    pub(super) fn steps(&self, case: Option<&Case>) -> Vec<String> {
        let mut lines: Vec<_> = case
            .into_iter()
            .flat_map(|c| c.attempts.iter())
            .zip(&self.steps)
            .filter(|(step, choice)| choice.selected && *step == &choice.attempt)
            .map(|(step, _)| format!("{} · {}", step.label(), step.outcome.label()))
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
                // Only recognized rules still in the advertised state. Neither
                // dynamic change descriptions nor observation keys are public.
                let Some(id) = &change.rule else {
                    continue;
                };
                let Some(rule) = catalog().iter().find(|rule| rule.id == id) else {
                    continue;
                };
                let Some(state) = c.rules.iter().find(|state| &state.id == id) else {
                    continue;
                };
                let label = match (change.kind, state.status) {
                    (ChangeKind::Resolved, IssueStatus::Ok) => "Verified clear",
                    (ChangeKind::New, IssueStatus::Detected) => "New finding",
                    _ => continue,
                };
                if seen.insert(id) {
                    lines.push(format!("{label} · {}", rule.title));
                }
            }
        }
        lines.push(String::new());
        lines.push(question(symptom).into());
        lines.join("\n")
    }
}
