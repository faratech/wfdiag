//! The dedicated process worker owns these handles and caches. It is
//! dropped when Processes closes, including on minimize or session lock.
use crate::{
    adapter_monitor::{self, Baselines},
    verified::{AccountNames, Verified},
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use wfdiag_process_core::{
    Accelerators, AdapterCache, Capture, Facts, Inspection, Inventory, Key, Need, Reader, Source,
};
use windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS;

#[derive(Default)]
pub struct WindowsProcesses;
impl Source for WindowsProcesses {
    fn reveal(
        &self,
        key: Key,
        field: wfdiag_process_core::PrivateField,
    ) -> Result<wfdiag_process_core::Disclosure, String> {
        crate::local_details::reveal(key, field).map_err(str::to_owned)
    }
    fn create(&self) -> Box<dyn Reader> {
        Box::new(Collector {
            origin: Instant::now(),
            cache: HashMap::new(),
        })
    }
}
#[derive(Default)]
struct Cached {
    handle: Option<Verified>,
    denied: Option<Instant>,
    facts: Facts,
    queried: Need,
    refresh: Option<Instant>,
    lanes: AdapterCache,
    nodes: Baselines,
}
struct Collector {
    origin: Instant,
    cache: HashMap<Key, Cached>,
}
impl Reader for Collector {
    fn capture(&mut self, before: &Inventory, buffer: &mut Capture) -> Result<(), String> {
        crate::inventory::collect(self.origin, before, buffer)
    }
    fn hydrate(&mut self, data: &mut Inventory) {
        self.cache.retain(|key, _| data.index(*key).is_some());
        for row in &mut data.rows {
            if let Some(entry) = self.cache.get(&row.sample.key) {
                row.facts.clone_from(&entry.facts);
                row.facts.adapters = Accelerators::default();
            }
        }
    }
    fn enrich(&mut self, data: &mut Inventory, needs: &[Need], current: &dyn Fn() -> bool) {
        let now = Instant::now();
        let mut devices = None;
        let mut names = AccountNames::default();
        let mut kept = 0;
        for (row, &need) in data.rows.iter_mut().zip(needs) {
            if !current() {
                break;
            }
            let key = row.sample.key;
            if key.pid <= 4 || !key.known() {
                continue;
            }
            if need.empty() {
                if let Some(c) = self.cache.get_mut(&key) {
                    c.handle = None;
                    row.facts.adapters = Accelerators::default();
                }
                continue;
            }
            let c = self.cache.entry(key).or_default();
            if c.denied
                .is_some_and(|t| now.duration_since(t) < Duration::from_secs(15))
            {
                continue;
            }
            let ordinary = need.and(Need::COMMON);
            let adapter = need.and(Need::ADAPTERS);
            if c.refresh
                .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(10))
            {
                c.refresh = Some(now);
                c.queried = Need::NONE;
            }
            let req = ordinary.without(c.queried);
            // A sort and a viewport can ask for different counters on
            // the same capture. Never take the same running-time delta twice.
            let missing = c.lanes.missing(data.serial, adapter);
            if req.empty() && missing.empty() {
                if adapter.empty() || kept >= 256 {
                    c.handle = None;
                } else if c.handle.is_some() {
                    kept += 1;
                }
                row.facts.clone_from(&c.facts);
                row.facts.adapters.clone_from(c.lanes.values());
                continue;
            }
            if c.handle.is_none() {
                let Ok(h) = Verified::open(key, PROCESS_ACCESS_RIGHTS(0)) else {
                    *c = Cached {
                        denied: Some(now),
                        ..Cached::default()
                    };
                    row.facts = Facts::default();
                    continue;
                };
                c.denied = None;
                c.handle = Some(h);
            }
            let Some(h) = c.handle.as_ref() else {
                continue;
            };
            observe_metadata(&mut c.facts, req, h, key, &mut names);
            if !missing.empty() {
                let observations = c.nodes.sample(
                    devices.get_or_insert_with(adapter_monitor::devices),
                    h.handle(),
                    missing,
                    data.serial,
                );
                c.lanes.record(missing, &observations);
            }
            c.facts.adapters.clone_from(c.lanes.values());
            c.queried = c.queried | req;
            row.facts.clone_from(&c.facts);
            if adapter.empty() || kept >= 256 {
                c.handle = None;
            } else {
                kept += 1;
            }
        }
    }
    fn inspect(&mut self, key: Key) -> Option<Inspection> {
        Some(match Verified::open(key, PROCESS_ACCESS_RIGHTS(0)) {
            Ok(h) => Inspection {
                key,
                path: h.path(),
                affinity: h.affinity(),
                access: h.access(),
                can_close: !h.windows().is_empty(),
                denied: false,
            },
            Err(_) => Inspection {
                key,
                denied: true,
                ..Inspection::default()
            },
        })
    }
    fn interrupt(&mut self) {
        self.cache.clear();
    }
}

fn observe_metadata(
    facts: &mut Facts,
    req: Need,
    h: &Verified,
    key: Key,
    names: &mut AccountNames,
) {
    if req.has(Need::OWNER | Need::ELEVATED) {
        let (owner, elevated) = h.account(req.has(Need::OWNER), names);
        if req.has(Need::OWNER) {
            facts.owner = owner;
        }
        facts.elevated = elevated;
    }
    if req.has(Need::ARCH) {
        facts.arch = h.architecture();
    }
    if req.has(Need::CLASS) {
        facts.class = h.priority();
    }
    if req.has(Need::ECO) {
        facts.efficiency = h.efficiency();
    }
    if req.has(Need::IMAGE) {
        facts.image = h
            .path()
            .and_then(|path| crate::image::check(&path, key.created));
    }
}
