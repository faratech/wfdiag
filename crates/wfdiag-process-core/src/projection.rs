//! Filter and sort indices, never process records. Iterative, ordered
//! child lists adapted from htop-win's display scratch (MIT).
use crate::{Column, Inventory, Key, Mode, Need, Row, State, filter::FilterPattern};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Query {
    pub mode: Mode,
    pub sort: Column,
    pub descending: bool,
    pub text: String,
    pub regex: bool,
    pub owner: Option<String>,
    pub owners: bool,
    pub state: Option<State>,
    pub collapsed: Arc<HashSet<Key>>,
}
impl Default for Query {
    fn default() -> Self {
        Self {
            mode: Mode::List,
            sort: Column::Cpu,
            descending: true,
            text: String::new(),
            regex: false,
            owner: None,
            owners: false,
            state: None,
            collapsed: Arc::default(),
        }
    }
}
impl Query {
    #[must_use]
    pub fn filtered(&self) -> bool {
        !self.text.trim().is_empty() || self.owner.is_some() || self.state.is_some()
    }
    /// Only keys which can change membership or global order require a full pass.
    #[must_use]
    pub fn required(&self) -> Need {
        self.sort.needs()
            | if self.owner.is_some() || self.owners {
                Need::OWNER
            } else {
                Need::NONE
            }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Entry {
    pub index: usize,
    pub depth: usize,
    pub has_children: bool,
    pub collapsed: bool,
    pub context: bool,
}
#[derive(Debug, Default, Clone)]
pub struct Projection {
    pub entries: Vec<Entry>,
    positions: Vec<usize>,
    pub matches: usize,
    pub regex_fallback: bool,
    pub unknown_owners: usize,
    pub counts: [usize; 6],
}
impl Projection {
    #[must_use]
    pub fn position(&self, data: &Inventory, key: Key) -> Option<usize> {
        let index = data.index(key)?;
        self.positions
            .get(index)
            .copied()
            .filter(|&i| i != usize::MAX)
    }
    /// Whether this lifetime participates in the current filtered,
    /// expanded selection, excluding contextual parent rows.
    #[must_use]
    pub fn matches_key(&self, data: &Inventory, key: Key) -> bool {
        self.position(data, key)
            .is_some_and(|i| !self.entries[i].context)
    }
    /// Match navigation wraps in either direction. Context parents and
    /// unknown lifetimes never consume a step or inherit selection.
    #[must_use]
    pub fn step(&self, data: &Inventory, selected: Option<Key>, forward: bool) -> Option<Key> {
        let count = self.entries.len();
        let start = selected.and_then(|key| self.position(data, key));
        for offset in 0..count {
            let position = if forward {
                (start.map_or(0, |n| n + 1) + offset) % count
            } else {
                (start.unwrap_or(count) + count - 1 - offset) % count
            };
            let entry = self.entries[position];
            let key = data.rows[entry.index].sample.key;
            if !entry.context && key.known() {
                return Some(key);
            }
        }
        None
    }

    pub fn keys<'a>(&'a self, data: &'a Inventory) -> impl Iterator<Item = Key> + 'a {
        self.entries
            .iter()
            .filter(|e| !e.context)
            .map(|e| data.rows[e.index].sample.key)
            .filter(|key| key.known())
    }
}

#[derive(Default)]
pub struct Projector {
    filter: FilterPattern,
    pattern: String,
    regex: bool,
    order: Vec<(Option<u64>, usize)>,
    visible: Vec<u8>,
    first: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
    stack: Vec<(usize, usize)>,
}

fn numeric(r: &Row, c: Column) -> Option<u64> {
    let p = &r.sample;
    let pct = |v: f32| u64::from((v + 0.).to_bits());
    Some(match c {
        Column::Pid => p.key.pid.into(),
        Column::Parent => p.parent.into(),
        Column::Cpu => pct(r.cpu?),
        Column::Memory => p.working_set,
        Column::MemoryPercent => pct(r.memory?),
        Column::Private => p.private_set?,
        Column::Shared => p.working_set.checked_sub(p.private_set?)?,
        Column::Virtual => p.virtual_bytes,
        Column::Gpu => pct(r.facts.adapters.gpu?),
        Column::Npu => pct(r.facts.adapters.npu?),
        Column::GpuMemory => r.facts.adapters.gpu_bytes?,
        Column::NpuMemory => r.facts.adapters.npu_bytes?,
        Column::IoRate => r.io_rate()?,
        Column::ReadRate => r.read_rate?,
        Column::WriteRate => r.write_rate?,
        Column::Read => p.read,
        Column::Written => p.written,
        Column::Time => p.cpu_ticks,
        Column::Started => u64::try_from(p.key.created).ok().filter(|i| *i > 0)?,
        Column::Threads => p.threads.into(),
        Column::Handles => p.handles.into(),
        Column::Status if p.state != State::Unknown => p.state as u64,
        Column::Priority => u64::from(p.priority.cast_unsigned() ^ (1 << 31)),
        Column::Class => r.facts.class? as u64,
        Column::Elevated => r.facts.elevated?.into(),
        Column::Efficiency => r.facts.efficiency?.into(),
        Column::Image => r.facts.image? as u64,
        _ => return None,
    })
}
fn ordered<T: Ord>(l: Option<T>, r: Option<T>, desc: bool) -> Ordering {
    // Unknown values stay at the bottom in both directions.
    match (l, r) {
        (Some(a), Some(b)) if desc => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}
fn status_lower(s: State) -> &'static str {
    match s {
        State::Running => "running",
        State::Waiting => "waiting",
        State::IoWait => "i/o wait",
        State::Suspended => "suspended",
        State::Exiting => "exiting",
        State::Unknown => "unknown",
    }
}
impl Projector {
    pub fn project(&mut self, data: &Inventory, q: &Query, out: &mut Projection) {
        self.project_while(data, q, out, || true);
    }
    /// Returns false if superseded. The caller must then discard the partial output.
    pub fn project_while(
        &mut self,
        data: &Inventory,
        q: &Query,
        out: &mut Projection,
        active: impl Fn() -> bool,
    ) -> bool {
        let text = q.text.trim();
        if self.pattern != text || self.regex != q.regex {
            self.pattern = text.chars().take(256).collect();
            self.regex = q.regex;
            self.filter = FilterPattern::compile(&self.pattern, q.regex);
        }
        let rows = &data.rows;
        self.order.clear();
        self.order.reserve(rows.len());
        self.visible.clear();
        self.visible.resize(rows.len(), 0);
        out.entries.clear();
        out.entries.reserve(rows.len());
        out.counts = [0; 6];
        out.unknown_owners = 0;
        out.regex_fallback = self.filter.fallback();
        out.matches = 0;
        let owner = q.owner.as_deref().map(str::to_lowercase);
        let tree = q.mode == Mode::Tree;
        for (i, r) in rows.iter().enumerate() {
            if i % 64 == 0 && !active() {
                return false;
            }
            let p = &r.sample;
            out.counts[p.state as usize] += 1;
            if q.state.is_some_and(|state| state != p.state) {
                continue;
            }
            if let Some(user) = &owner {
                let Some(actual) = &r.facts.owner else {
                    out.unknown_owners += 1;
                    continue;
                };
                if actual.folded.as_ref() != user {
                    continue;
                }
            }
            if !self.filter.is_empty()
                && !self.filter.is_match_lower(&p.name.folded)
                && !self.filter.matches_pid(p.key.pid)
                && !self.filter.is_match_lower(status_lower(p.state))
            {
                continue;
            }
            out.matches += 1;
            self.visible[i] = 2;
            if tree {
                // Keep context above matching descendants, without tagging it.
                let mut p = data.parent(i);
                while let Some(a) = p {
                    if self.visible[a] != 0 {
                        break;
                    }
                    self.visible[a] = 1;
                    p = data.parent(a);
                }
            } else {
                self.order.push((numeric(r, q.sort), i));
            }
        }
        if tree {
            self.order.extend(
                rows.iter()
                    .enumerate()
                    .filter(|(i, _)| self.visible[*i] != 0)
                    .map(|(i, r)| (numeric(r, q.sort), i)),
            );
        }
        self.sort(rows, q);
        if tree {
            self.tree(data, q, out);
        } else {
            out.entries
                .extend(self.order.iter().map(|&(_, index)| Entry {
                    index,
                    ..Entry::default()
                }));
        }
        out.positions.clear();
        out.positions.resize(rows.len(), usize::MAX);
        for (i, entry) in out.entries.iter().enumerate() {
            out.positions[entry.index] = i;
        }
        active()
    }
    // Pick the comparator once per projection. A numeric comparison
    // reads only its cached values unless there is a tie. PID is unique
    // inside a complete inventory and remains ascending for every tie.
    fn sort(&mut self, rows: &[Row], q: &Query) {
        let tie = |i: usize, j: usize| rows[i].sample.key.pid.cmp(&rows[j].sample.key.pid);
        match q.sort {
            Column::Name => self.order.sort_unstable_by(|&(_, i), &(_, j)| {
                let (left, right) = (&rows[i].sample, &rows[j].sample);
                let order = if q.descending {
                    right.name.folded.cmp(&left.name.folded)
                } else {
                    left.name.folded.cmp(&right.name.folded)
                };
                order.then_with(|| left.key.pid.cmp(&right.key.pid))
            }),
            Column::User => self.order.sort_unstable_by(|&(_, i), &(_, j)| {
                let user =
                    |index: usize| rows[index].facts.owner.as_ref().map(|n| n.folded.as_ref());
                ordered(user(i), user(j), q.descending).then_with(|| tie(i, j))
            }),
            Column::Architecture => self.order.sort_unstable_by(|&(_, i), &(_, j)| {
                ordered(rows[i].facts.arch, rows[j].facts.arch, q.descending)
                    .then_with(|| tie(i, j))
            }),
            _ => self.order.sort_unstable_by(|&(a, i), &(b, j)| {
                ordered(a, b, q.descending).then_with(|| tie(i, j))
            }),
        }
    }
    fn tree(&mut self, data: &Inventory, q: &Query, out: &mut Projection) {
        let n = data.rows.len();
        self.first.clear();
        self.first.resize(n, None);
        self.next.clear();
        self.next.resize(n, None);
        self.stack.clear();
        for &(_, i) in self.order.iter().rev() {
            if let Some(parent) = data.parent(i) {
                self.next[i] = self.first[parent].replace(i);
            } else {
                self.stack.push((i, 0));
            }
        }
        let filtering = q.filtered();
        while let Some((i, depth)) = self.stack.pop() {
            let has_children = self.first[i].is_some();
            let collapsed =
                has_children && !filtering && q.collapsed.contains(&data.rows[i].sample.key);
            out.entries.push(Entry {
                index: i,
                depth,
                has_children,
                collapsed,
                context: self.visible[i] == 1,
            });
            if let Some(next) = self.next[i] {
                self.stack.push((next, depth));
            }
            if !collapsed && let Some(first) = self.first[i] {
                self.stack.push((first, depth + 1));
            }
        }
    }
}

/// UI-independent state, always keyed by positive creation ticks.
#[derive(Default, Debug)]
pub struct Selection {
    pub selected: Option<Key>,
    pub tagged: Arc<HashSet<Key>>,
    pub collapsed: Arc<HashSet<Key>>,
    pub follow: bool,
}
impl Selection {
    pub fn reconcile(&mut self, data: &Inventory) {
        if self.selected.is_some_and(|k| data.index(k).is_none()) {
            self.selected = None;
            self.follow = false;
        }
        if self.tagged.iter().any(|k| data.index(*k).is_none()) {
            Arc::make_mut(&mut self.tagged).retain(|k| data.index(*k).is_some());
        }
        if self.collapsed.iter().any(|k| data.index(*k).is_none()) {
            Arc::make_mut(&mut self.collapsed).retain(|k| data.index(*k).is_some());
        }
    }
    pub fn toggle(&mut self, key: Key) {
        if key.known() {
            let tags = Arc::make_mut(&mut self.tagged);
            if !tags.remove(&key) {
                tags.insert(key);
            }
        }
    }
    pub fn branch(&mut self, key: Key, collapse: bool) {
        if key.known() {
            let set = Arc::make_mut(&mut self.collapsed);
            if collapse {
                set.insert(key);
            } else {
                set.remove(&key);
            }
        }
    }
    pub fn tag_rows(&mut self, list: &Projection, data: &Inventory, matching_name: Option<Key>) {
        let name = matching_name
            .and_then(|k| data.get(k))
            .map(|r| &r.sample.name.folded);
        if matching_name.is_some() && name.is_none() {
            return;
        }
        let eligible = |key: &Key| {
            name.is_none_or(|n| data.get(*key).is_some_and(|r| &r.sample.name.folded == n))
        };
        let remove = list
            .keys(data)
            .filter(eligible)
            .all(|k| self.tagged.contains(&k));
        let tags = Arc::make_mut(&mut self.tagged);
        for k in list.keys(data).filter(eligible) {
            if remove {
                tags.remove(&k);
            } else {
                tags.insert(k);
            }
        }
    }
}
