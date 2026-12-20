//! Keyboard and pointer input address the same ordered set of rows.
use super::{Availability, Directory, Group, Target, catalog::Entry};
use wfdiag_native_issues::guidance::{Guide, SymptomQuery};

/// The input is bounded like the local problem finder.
pub(crate) fn normalize(text: &str) -> String {
    text.to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .replace("wi fi", "wifi")
        .replace("i o ", "io ")
}

// Keep original labels and aliases authoritative. A second pass handles
// familiar navigation verbs and questions without enumerating every phrase.
fn intent(query: &str) -> String {
    let rest = [
        "go to ",
        "take me to ",
        "switch to ",
        "check my ",
        "how do i ",
        "how can i ",
        "how much ",
        "where is ",
        "show me ",
        "find ",
        "show ",
        "open ",
        "change ",
        "generate ",
    ]
    .into_iter()
    .find_map(|prefix| query.strip_prefix(prefix))
    .unwrap_or(query);
    let words = rest
        .split_whitespace()
        .filter(|word| {
            !matches!(
                *word,
                "the" | "a" | "an" | "my" | "do" | "have" | "as" | "by" | "please" | "i"
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    if words.is_empty() {
        query.to_owned()
    } else {
        words
    }
}

// Prefer visible titles over hidden aliases, then individual words,
// symptom synonyms and finally abbreviated titles such as "prcs".
fn rank(entry: &Entry, original: &str, query: &str, guides: &[&Guide]) -> Option<usize> {
    if entry.title == original {
        return Some(10_000);
    }
    if entry.aliases.iter().any(|s| s == original) {
        return Some(9_800);
    }
    if entry.title == query {
        return Some(9_600);
    }
    if entry.aliases.iter().any(|s| s == query) {
        return Some(9_400);
    }
    if entry.title.starts_with(query) {
        return Some(8_000_usize.saturating_sub(entry.title.len()));
    }
    if entry.title.contains(query) {
        return Some(7_000_usize.saturating_sub(entry.title.len()));
    }
    if let Target::Guide(symptom) = entry.target
        && let Some(pos) = guides.iter().position(|g| g.symptom == symptom)
    {
        return Some(6_000 - pos);
    }
    if entry.aliases.iter().any(|s| s.starts_with(query)) {
        return Some(5_000);
    }
    if query.split_whitespace().all(|word| {
        entry
            .terms
            .split_whitespace()
            .any(|term| term.starts_with(word))
    }) {
        return Some(4_000);
    }
    if query.len() < 2 || query.contains(' ') {
        return None;
    }
    std::iter::once(&entry.title)
        .chain(&entry.aliases)
        .filter_map(|phrase| {
            let mut chars = phrase.chars().enumerate();
            let mut score = 0;
            let mut last = None;
            for letter in query.chars() {
                let (index, _) = chars.find(|&(_, c)| c == letter)?;
                score += if last.is_some_and(|i| index == i + 1) {
                    4
                } else {
                    1
                };
                if index == 0 {
                    score += 6;
                }
                last = Some(index);
            }
            Some(score)
        })
        .max()
}

/// A group, another page of the same list or a navigation request.
/// There is deliberately no command to execute a scan, repair or export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Toggle one task group.
    Group(Group),
    /// Reveal more matching rows in place.
    More,
    /// Navigate to a catalog destination.
    Open(Target),
}

/// A visible list row with a stable identity and a plain language description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Unique within the directory, including across filter changes.
    pub key: String,
    /// What the user is looking for.
    pub label: String,
    /// Where the tool leads, or why it cannot currently be used.
    pub hint: String,
    /// Task group used for the icon and location.
    pub group: Option<Group>,
    /// Whether the group disclosure is open.
    pub expanded: bool,
    /// Blocked choices keep their explanation in the results.
    pub enabled: bool,
    /// Typed destination or disclosure.
    pub choice: Choice,
}

impl Row {
    fn group(group: Group, expanded: bool) -> Self {
        Self {
            key: format!("group-{group:?}").to_lowercase(),
            label: group.label().into(),
            hint: group.hint().into(),
            group: Some(group),
            expanded,
            enabled: true,
            choice: Choice::Group(group),
        }
    }
    fn item(entry: &Entry, availability: Availability) -> Self {
        let reason = entry.target.unavailable(availability);
        Self {
            key: entry.key.clone(),
            label: entry.label.clone(),
            hint: reason.unwrap_or(&entry.hint).to_owned(),
            group: Some(entry.group),
            expanded: false,
            enabled: reason.is_none(),
            choice: Choice::Open(entry.target.clone()),
        }
    }
}

/// Presentation-only state for one visit. Never saved to settings or history.
#[derive(Debug, Default)]
pub struct Browser {
    query: String,
    group: Option<Group>,
    show_all: bool,
    highlighted: Option<Choice>,
    active: usize,
}

impl Browser {
    /// Current search box contents.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }
    /// A new search includes every group and starts at its best match.
    pub fn search(&mut self, text: &str) {
        self.query = text.chars().take(160).collect();
        self.active = 0;
        self.show_all = false;
        self.highlighted = None;
        self.group = None;
    }
    /// Match rows independently of the navigation rail. Only the first
    /// chunk is realized initially. Every subsequent match is reachable.
    #[must_use]
    pub fn rows(&self, directory: &Directory, state: Availability) -> Vec<Row> {
        let mut rows = Vec::new();
        if self.query.trim().is_empty() {
            for group in Group::ALL {
                rows.push(Row::group(group, self.group == Some(group)));
                if self.group == Some(group) {
                    let entries = directory
                        .entries
                        .iter()
                        .filter(|entry| {
                            entry.group == group
                                && (entry.target != Target::Progress || state.scanning)
                        })
                        .collect::<Vec<_>>();
                    let limit = match group {
                        Group::Check => 4 + usize::from(state.scanning),
                        Group::Fix => 4,
                        Group::Explore => 8,
                        Group::Activity | Group::Review => 6,
                        Group::Settings => 5,
                    };
                    self.append(&mut rows, &entries, limit, state);
                }
            }
        } else {
            let needle = normalize(&self.query);
            if needle.is_empty() {
                return rows;
            }
            let query = intent(&needle);
            let guides = SymptomQuery::new(&self.query).matches();
            let mut ranked = directory
                .entries
                .iter()
                .filter_map(|entry| {
                    rank(entry, &needle, &query, &guides).map(|score| (score, entry))
                })
                .collect::<Vec<_>>();
            ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
            // With an exact title or alias, the short list should contain
            // only that match and close title matches. A single shared
            // word in a guide or scattered letters in a long description
            // should not imply that a different tool is relevant.
            let cutoff = match ranked.first().map(|item| item.0) {
                Some(9_400..) => 6_500,
                Some(4_000..) => 4_000,
                _ => 0,
            };
            let initial = ranked.partition_point(|(score, _)| *score >= cutoff).min(8);
            let entries = ranked
                .into_iter()
                .map(|(_, entry)| entry)
                .collect::<Vec<_>>();
            self.append(&mut rows, &entries, initial, state);
        }
        rows
    }

    fn append(&self, rows: &mut Vec<Row>, entries: &[&Entry], limit: usize, state: Availability) {
        let end = if self.show_all {
            entries.len()
        } else {
            limit.min(entries.len())
        };
        rows.extend(entries[..end].iter().map(|e| Row::item(e, state)));
        let remaining = entries.len() - end;
        if remaining > 0 {
            let label = match self.group {
                Some(Group::Check) => "Individual checks",
                Some(Group::Fix) => "All guides and maintenance tools",
                Some(Group::Explore) => "More PC details",
                Some(Group::Activity) => "More graphs and process tools",
                Some(Group::Review) => "Session tools and scan evidence",
                Some(Group::Settings) => "Setup, shortcuts and about",
                None => "Show all matches",
            };
            rows.push(Row {
                key: "more".into(),
                label: label.to_owned(),
                hint: if remaining == 1 {
                    "One more result".into()
                } else {
                    format!("{remaining} more results")
                },
                group: self.group,
                expanded: false,
                enabled: true,
                choice: Choice::More,
            });
        }
    }
    /// Index of the selected row in the latest projection.
    #[must_use]
    pub fn active(&self, rows: &[Row]) -> usize {
        // A scan can finish while the list is open. Hold the selected
        // destination by identity when the progress row disappears.
        if let Some(choice) = &self.highlighted {
            return rows
                .iter()
                .position(|r| &r.choice == choice)
                .unwrap_or_default();
        }
        self.active.min(rows.len().saturating_sub(1))
    }

    /// Follow keyboard navigation or the currently focused native row.
    pub fn point(&mut self, index: usize, rows: &[Row]) {
        self.active = index.min(rows.len().saturating_sub(1));
        self.highlighted = rows.get(self.active).map(|row| row.choice.clone());
    }
    /// Move the selection without ever wrapping to an unrelated group.
    pub fn step(&mut self, next: bool, rows: &[Row]) {
        let index = self.active(rows);
        self.point(
            if next {
                index + 1
            } else {
                index.saturating_sub(1)
            },
            rows,
        );
    }

    /// Revalidate the selected object against today's visible choices.
    /// A stale pointer event must never open the item now occupying its row.
    pub fn select(&mut self, choice: &Choice, rows: &[Row]) -> Option<Target> {
        let index = rows.iter().position(|r| r.enabled && &r.choice == choice)?;
        match choice {
            Choice::Group(g) => {
                self.group = (self.group != Some(*g)).then_some(*g);
                self.show_all = false;
                self.highlighted = None;
                // The expanded group's header follows only collapsed groups.
                self.active = Group::ALL.iter().position(|x| x == g).unwrap_or_default();
            }
            Choice::More => {
                self.show_all = true;
                self.highlighted = None;
                self.active = index;
            }
            Choice::Open(target) => return Some(target.clone()),
        }
        None
    }
}
