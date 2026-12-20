//! The inventory worker owns one reader. A reader never crosses threads,
//! so its scratch buffers and verified read handles can be recycled safely.
use crate::{Capture, Disclosure, Inspection, Inventory, Key, Need, PrivateField, Query, Speed};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Demand {
    pub query: Query,
    pub speed: Speed,
    pub visible: Range<usize>,
    pub columns: Need,
    pub selected: Option<Key>,
    pub paused: bool,
}
impl Default for Demand {
    fn default() -> Self {
        Self {
            query: Query::default(),
            speed: Speed::default(),
            visible: 0..48,
            columns: Need::NONE,
            selected: None,
            paused: false,
        }
    }
}
impl Demand {
    pub fn normalize(&mut self) {
        self.query.text = self.query.text.chars().take(256).collect();
        self.visible.end = self
            .visible
            .end
            .min(self.visible.start.saturating_add(256))
            .max(self.visible.start);
        self.selected = self.selected.filter(|k| k.known());
    }
    #[must_use]
    pub fn needed(&self, index: usize, key: Key) -> Need {
        let mut n = self.query.required();
        if self.visible.contains(&index) {
            n = n | self.columns;
        }
        if self.selected == Some(key) {
            n = n | Need::COMMON | Need::ADAPTERS;
        }
        n
    }
}

pub trait Source: Send + Sync {
    fn create(&self) -> Box<dyn Reader>;
    /// # Errors
    /// The native provider requires a verified, owned process in this session.
    fn reveal(&self, _key: Key, _field: PrivateField) -> Result<Disclosure, String> {
        Err("Local details are unavailable.".into())
    }
}
/// All methods run on a dedicated worker.
pub trait Reader {
    /// # Errors
    /// Failed observations must not replace the last complete inventory.
    fn capture(&mut self, before: &Inventory, buffer: &mut Capture) -> Result<(), String>;
    /// Hydrate cached facts before publishing the list.
    fn hydrate(&mut self, _data: &mut Inventory) {}
    /// Only the requested columns may cause process or accelerator queries.
    fn enrich(&mut self, _data: &mut Inventory, _needs: &[Need], _current: &dyn Fn() -> bool) {}
    fn inspect(&mut self, _key: Key) -> Option<Inspection> {
        None
    }
    fn interrupt(&mut self) {}
}
#[derive(Default)]
pub struct Unavailable;
impl Source for Unavailable {
    fn create(&self) -> Box<dyn Reader> {
        Box::new(Self)
    }
}
impl Reader for Unavailable {
    fn capture(&mut self, _: &Inventory, _: &mut Capture) -> Result<(), String> {
        Err("Process inventory unavailable.".into())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Frame {
    /// Start of the underlying read. Filtering, scrolling and metadata
    /// enrichment of a cached observation must never advance this clock.
    pub observed_at: Option<std::time::Instant>,
    pub data: Arc<Inventory>,
    pub list: Arc<crate::Projection>,
    pub inspection: Option<Inspection>,
    pub stale: Option<String>,
    pub pending: bool,
}

impl Frame {
    /// Reactor reuses its existing index when a new observation changes
    /// values without changing which lifetimes occupy each position.
    #[must_use]
    pub fn same_order(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.list, &other.list) && Arc::ptr_eq(&self.data, &other.data) {
            return true;
        }
        self.list.entries.len() == other.list.entries.len()
            && self
                .list
                .entries
                .iter()
                .zip(&other.list.entries)
                .all(|(a, b)| self.data.rows[a.index].token == other.data.rows[b.index].token)
    }
    #[must_use]
    pub fn current(&self) -> bool {
        self.data.serial != 0 && self.stale.is_none()
    }
}
