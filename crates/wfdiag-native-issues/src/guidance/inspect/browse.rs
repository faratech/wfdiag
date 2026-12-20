//! Selection and comparison operate on bounded, structured records. A row
//! number is meaningful only on the original immutable dataset.
use super::{Dataset, Item, Spec, spec};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Weak};

pub const PAGE_SIZE: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    All,
    Differences,
    Added,
    Changed,
    Removed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Removed,
    Changed,
    Same,
    Unmatched,
}
impl Change {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Added => "Added",
            Self::Removed => "Removed",
            Self::Changed => "Changed",
            Self::Same => "Unchanged",
            Self::Unmatched => "Unmatched",
        }
    }
}
/// A difference always points to the two original datasets, never a
/// reconstructed estimate. For duplicate address mappings, cancel exact
/// pairs first and preserve original positions for each remaining pair.
#[derive(Default, Debug)]
pub struct ChangeSet {
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub unmatched: usize,
    pub removals_verified: bool,
    pairs: Vec<Option<usize>>,
    changes: Vec<Change>,
    absent: Vec<usize>,
}
impl ChangeSet {
    #[must_use]
    pub const fn count(&self) -> usize {
        self.added + self.removed + self.changed
    }
    #[must_use]
    pub fn between(source: &str, now: &Dataset, old: &Dataset) -> Self {
        let equal_scope = now.complete()
            && old.complete()
            && now.keyed.len() == now.items.len()
            && old.keyed.len() == old.items.len();
        let hosts = source == "hosts_file";
        let complete = if hosts {
            !now.clipped && !old.clipped && !now.partial && !old.partial
        } else {
            equal_scope
        };
        let membership = matches!(
            source,
            "installed_programs"
                | "store_apps"
                | "startup_command"
                | "drivers_list"
                | "system_driver"
                | "services"
                | "environment"
                | "hosts_file"
                | "media_devices"
                | "printer"
        );
        let mut set = Self {
            removals_verified: complete && membership,
            ..Self::default()
        };
        set.pairs = if hosts {
            host_pairs(now, old)
        } else {
            now.items
                .iter()
                .map(|r| old.by_identity(r).map(|v| v.ordinal))
                .collect()
        };
        let mut seen = vec![false; old.items.len()];
        for (record, prior) in now.items.iter().zip(&set.pairs) {
            let state = if let Some(i) = *prior {
                seen[i] = true;
                let before = &old.items[i];
                match record.comparison.as_ref().zip(before.comparison.as_ref()) {
                    Some((v, u)) if v == u => Change::Same,
                    Some(_) => {
                        set.changed += 1;
                        Change::Changed
                    }
                    None => {
                        set.unmatched += 1;
                        Change::Unmatched
                    }
                }
            } else if set.removals_verified {
                set.added += 1;
                Change::Added
            } else {
                set.unmatched += 1;
                Change::Unmatched
            };
            set.changes.push(state);
        }
        if set.removals_verified {
            set.absent = seen
                .iter()
                .enumerate()
                .filter_map(|(i, &present)| (!present).then_some(i))
                .collect();
            set.removed = set.absent.len();
        }
        set
    }
}
fn host_pairs(now: &Dataset, old: &Dataset) -> Vec<Option<usize>> {
    let mut exact = BTreeMap::<_, VecDeque<usize>>::new();
    for v in &old.items {
        if let Some(key) = v.match_name.as_ref().zip(v.comparison.as_ref()) {
            exact.entry(key).or_default().push_back(v.ordinal);
        }
    }
    let mut pairs = vec![None; now.items.len()];
    let mut seen = vec![false; old.items.len()];
    for row in &now.items {
        if let Some(key) = row.match_name.as_ref().zip(row.comparison.as_ref())
            && let Some(i) = exact.get_mut(&key).and_then(VecDeque::pop_front)
        {
            seen[i] = true;
            pairs[row.ordinal] = Some(i);
        }
    }
    let mut by_name = BTreeMap::<_, VecDeque<usize>>::new();
    for row in &old.items {
        if !seen[row.ordinal]
            && let Some(k) = &row.match_name
        {
            by_name.entry(k).or_default().push_back(row.ordinal);
        }
    }
    for row in &now.items {
        if pairs[row.ordinal].is_none()
            && let Some(k) = &row.match_name
        {
            pairs[row.ordinal] = by_name.get_mut(k).and_then(VecDeque::pop_front);
        }
    }
    pairs
}

#[derive(Debug, Clone)]
pub struct RowId {
    source: Weak<Dataset>,
    ordinal: usize,
    key: Option<String>,
    removed: bool,
}
impl RowId {
    pub(super) fn for_item(data: &Arc<Dataset>, item: &Item, removed: bool) -> Self {
        Self {
            source: Arc::downgrade(data),
            ordinal: item.ordinal,
            key: item.key.clone(),
            removed,
        }
    }
    fn matches(&self, data: &Arc<Dataset>, item: &Item, removed: bool) -> bool {
        self.removed == removed
            && if self.source.ptr_eq(&Arc::downgrade(data)) {
                self.ordinal == item.ordinal
            } else {
                self.key.is_some() && self.key == item.key
            }
    }
    fn fresh(&self, data: &Arc<Dataset>) -> bool {
        self.source.ptr_eq(&Arc::downgrade(data))
    }
}

#[derive(Debug, Clone)]
pub enum Choice {
    Assignment(String),
    Find(String),
    Group(Option<String>),
    SetMode(Mode),
    Offset(usize),
    Select(RowId),
    Reveal(RowId, bool),
    Reset,
}

#[derive(Debug, Clone, Default)]
pub struct Browse {
    pub task: String,
    pub needle: String,
    pub group: Option<String>,
    pub assignment: Option<String>,
    pub mode: Mode,
    offset: usize,
    focus: Option<RowId>,
    revealed: Option<RowId>,
}
pub struct Line<'a> {
    pub item: &'a Item,
    pub prior: Option<&'a Item>,
    pub change: Option<Change>,
    pub key: RowId,
    pub selected: bool,
}
pub struct Page<'a> {
    pub spec: &'static Spec,
    pub lines: Vec<Line<'a>>,
    pub offset: usize,
    pub count: usize,
    pub next: Option<usize>,
    pub previous: Option<usize>,
    pub changes: Option<ChangeSet>,
    pub selection_missing: bool,
    pub reveal: bool,
}
impl Browse {
    /// Scope all inputs, including reveal, to a specific source.
    #[must_use]
    pub fn new(task: &str) -> Self {
        Self {
            task: task.into(),
            ..Self::default()
        }
    }
    pub fn apply(&mut self, choice: Choice) {
        // A native control can publish its initial value during mount.
        // It must not reset the row that opened this pane.
        if matches!(&choice,Choice::Find(v) if *v==self.needle)
            || matches!(&choice,Choice::Group(v) if *v==self.group)
        {
            return;
        }
        self.revealed = None;
        match choice {
            Choice::Assignment(label) => self.assignment = Some(label),
            Choice::Find(value) => self.needle = value.chars().take(160).collect(),
            Choice::Group(group) => self.group = group,
            Choice::SetMode(mode) => {
                self.mode = mode;
                self.group = None;
            }
            Choice::Offset(n) => {
                self.offset = n;
                self.focus = None;
                return;
            }
            Choice::Select(row) => {
                self.focus = Some(row);
                return;
            }
            Choice::Reveal(row, reveal) => {
                self.revealed = reveal.then_some(row);
                return;
            }
            Choice::Reset => *self = Self::new(&self.task),
        }
        self.offset = 0;
        self.focus = None;
    }
    /// Never remember the local disclosure when navigating away.
    pub fn conceal(&mut self) {
        self.revealed = None;
    }
    /// Callers supply a dated, compatible earlier dataset or None.
    #[must_use]
    pub fn page<'a>(
        &self,
        data: &'a Arc<Dataset>,
        prior: Option<&'a Arc<Dataset>>,
    ) -> Option<Page<'a>> {
        let spec = spec(&self.task)?;
        let prior = prior.filter(|_| spec.change);
        let changes = prior.map(|old| ChangeSet::between(&self.task, data, old));
        let q = self.needle.trim().to_lowercase();
        let matches = |item: &Item, change: Option<Change>| {
            let mode = match self.mode {
                Mode::All => true,
                Mode::Differences => matches!(
                    change,
                    Some(Change::Changed | Change::Removed | Change::Added)
                ),
                Mode::Added => change == Some(Change::Added),
                Mode::Changed => change == Some(Change::Changed),
                Mode::Removed => change == Some(Change::Removed),
            };
            mode && self
                .assignment
                .as_ref()
                .is_none_or(|a| item.assignments.contains(a))
                && self.group.as_ref().is_none_or(|g| &item.group == g)
                && (q.is_empty()
                    || [&item.label, &item.group, &item.value]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&q))
                    || item
                        .fields
                        .iter()
                        .filter_map(|f| f.visible(false))
                        .any(|v| v.to_lowercase().contains(&q)))
        };
        let mut visible = Vec::new();
        for item in &data.items {
            let change = changes.as_ref().map(|c| c.changes[item.ordinal]);
            if matches(item, change) {
                let old = changes
                    .as_ref()
                    .and_then(|c| c.pairs[item.ordinal])
                    .and_then(|i| prior?.items.get(i));
                visible.push((data, item, old, change));
            }
        }
        if let (Some(old), Some(diff)) = (prior, &changes) {
            for &index in &diff.absent {
                let item = &old.items[index];
                if matches(item, Some(Change::Removed)) {
                    visible.push((old, item, None, Some(Change::Removed)));
                }
            }
        }
        let count = visible.len();
        let chosen = self.focus.as_ref().and_then(|key| {
            visible.iter().position(|(source, row, _, change)| {
                key.matches(source, row, *change == Some(Change::Removed))
            })
        });
        let selection_missing = self.focus.is_some() && chosen.is_none();
        let focus = chosen.unwrap_or_else(|| self.offset.min(count.saturating_sub(1)));
        let offset = focus / PAGE_SIZE * PAGE_SIZE;
        let mut reveal = false;
        let lines = visible
            .into_iter()
            .enumerate()
            .skip(offset)
            .take(PAGE_SIZE)
            .map(|(i, (source, item, before, change))| {
                let selected = !selection_missing && focus == i;
                let removed = change == Some(Change::Removed);
                if selected {
                    reveal = self
                        .revealed
                        .as_ref()
                        .is_some_and(|id| id.fresh(source) && id.matches(source, item, removed));
                }
                Line {
                    item,
                    prior: before,
                    change,
                    key: RowId::for_item(source, item, removed),
                    selected,
                }
            })
            .collect();
        Some(Page {
            spec,
            lines,
            offset,
            count,
            next: (offset + PAGE_SIZE < count).then_some(offset + PAGE_SIZE),
            previous: offset.checked_sub(PAGE_SIZE),
            changes,
            selection_missing,
            reveal,
        })
    }
}

/// A bounded, privacy-aware headline. The expanded inspection view owns
/// record selection and local-only fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub unmatched: usize,
    pub membership: bool,
    pub examples: Vec<String>,
}
impl Difference {
    #[must_use]
    pub fn count(&self) -> usize {
        self.added + self.changed + self.removed
    }
    #[must_use]
    pub fn summary(&self) -> String {
        let mut title = if self.membership {
            format!(
                "{} added · {} changed · {} removed",
                self.added, self.changed, self.removed
            )
        } else {
            format!("{} matched changes", self.changed)
        };
        if self.unmatched > 0 {
            use std::fmt::Write as _;
            let _ = write!(title, " · {} unmatched", self.unmatched);
        }
        title
    }
    #[must_use]
    pub fn between(source: &str, now: &Dataset, old: &Dataset) -> Self {
        let diff = ChangeSet::between(source, now, old);
        let mut examples = Vec::new();
        if !matches!(
            source,
            "environment" | "hosts_file" | "network_adapter" | "ipconfig" | "dsregcmd"
        ) {
            for r in &now.items {
                if examples.len() >= 3 {
                    break;
                }
                match diff.changes[r.ordinal] {
                    Change::Changed => {
                        if let Some(prior) =
                            diff.pairs[r.ordinal].and_then(|idx| old.items.get(idx))
                        {
                            if prior.value == r.value {
                                examples.push(format!("{} · Configuration changed", r.label));
                            } else {
                                examples
                                    .push(format!("{} · {} → {}", r.label, prior.value, r.value));
                            }
                        }
                    }
                    Change::Added => examples.push(format!("Added · {} · {}", r.label, r.value)),
                    _ => {}
                }
            }
            for idx in diff.absent.iter().take(3 - examples.len()) {
                let r = &old.items[*idx];
                examples.push(format!("Removed · {} · {}", r.label, r.value));
            }
        }
        Self {
            added: diff.added,
            changed: diff.changed,
            removed: diff.removed,
            unmatched: diff.unmatched,
            membership: diff.removals_verified,
            examples,
        }
    }
}
