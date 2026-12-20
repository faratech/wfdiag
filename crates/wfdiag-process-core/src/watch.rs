//! Latest-wins process stream. Adapted from htop-win's replaceable snapshot
//! slot. A single worker owns rate baselines, native handles and scratch space.
//! No UI callback runs while a lock is held.
use crate::{Capture, Demand, Frame, Need, Projector, Reader, Source};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    stopped: bool,
    version: u64,
    request: Option<Demand>,
    refresh: bool,
    pending: Option<Frame>,
}
#[derive(Default)]
struct Slot {
    state: Mutex<State>,
    ready: Condvar,
}
pub struct Watch {
    slot: Arc<Slot>,
    previous: Demand,
}
impl Watch {
    /// # Errors
    /// Fails when a background worker could not be started.
    pub fn start(
        source: Arc<dyn Source>,
        demand: Demand,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut demand = demand;
        demand.normalize();
        let slot = Arc::new(Slot {
            state: Mutex::new(State {
                request: Some(demand.clone()),
                ..State::default()
            }),
            ready: Condvar::new(),
        });
        let this = Self {
            slot: slot.clone(),
            previous: demand,
        };
        std::thread::Builder::new()
            .name("wfdiag-processes".into())
            .spawn(move || {
                let mut stream = Stream::default();
                stream.run(&slot, source.create().as_mut(), &wake);
            })?;
        Ok(this)
    }
    pub fn set(&mut self, mut demand: Demand, refresh: bool) {
        demand.normalize();
        if demand == self.previous && !refresh {
            return;
        }
        self.previous = demand.clone();
        let mut state = self
            .slot
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.version = state.version.wrapping_add(1);
        state.request = Some(demand);
        state.refresh |= refresh;
        let old = state.pending.take();
        drop(state);
        drop(old);
        self.slot.ready.notify_one();
    }
    #[must_use]
    pub fn take(&self) -> Option<Frame> {
        self.slot
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending
            .take()
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        let mut state = self
            .slot
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stopped = true;
        drop(state);
        self.slot.ready.notify_one();
        // A driver may still be returning. Its private slot can no longer
        // deliver anything and the worker drops its own handles on return.
    }
}

#[derive(Default)]
struct Stream {
    current: Frame,
    spare: Option<Frame>,
    buffer: Capture,
    projector: Projector,
    demand: Demand,
    needs: Vec<Need>,
    primed: bool,
    next: Option<Instant>,
    gap: bool,
    projected: Option<(u64, crate::Query)>,
}
impl Stream {
    fn request(&self, slot: &Slot) -> Option<(u64, Option<Demand>, bool)> {
        let mut state = slot
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.stopped && state.request.is_none() {
            if let Some(when) = self.next {
                let wait = when.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    break;
                }
                state = slot
                    .ready
                    .wait_timeout(state, wait)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            } else {
                state = slot
                    .ready
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        if state.stopped {
            return None;
        }
        let version = state.version;
        let request = state.request.take();
        let forced = std::mem::take(&mut state.refresh);
        drop(state);
        Some((version, request, forced))
    }

    fn run(&mut self, slot: &Slot, source: &mut dyn Reader, wake: &impl Fn()) {
        loop {
            let Some((version, request, forced)) = self.request(slot) else {
                return;
            };
            let mut interrupt = false;
            if let Some(new) = request {
                if new.paused != self.demand.paused {
                    self.gap = true;
                    self.primed = false;
                    interrupt = true;
                    source.interrupt();
                }
                if new.speed != self.demand.speed && !new.paused {
                    self.next = Some(Instant::now());
                }
                self.demand = new;
            }
            let active = || {
                let state = slot
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                !state.stopped && state.version == version
            };
            let publish = |frame: &Frame| {
                let mut state = slot
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.stopped || state.version != version {
                    return;
                }
                let replaced = state.pending.replace(frame.clone());
                drop(state);
                if replaced.is_none() {
                    wake();
                }
            };
            let start = Instant::now();
            let capture = forced
                || (!self.demand.paused
                    && (interrupt || self.next.is_none_or(|when| when <= start)));
            if self.demand.paused {
                self.next = None;
            }
            if capture {
                if forced && !interrupt {
                    source.interrupt();
                }
                let result = self.capture(source, start);
                let delay = if result.is_ok() && !self.primed {
                    250
                } else {
                    self.demand.speed.millis()
                };
                self.primed = result.is_ok();
                if !self.demand.paused {
                    let duration = Duration::from_millis(delay);
                    self.next = Some(start + duration);
                }
                if let Err(reason) = result {
                    self.current.stale = Some(reason);
                    self.current.pending = false;
                    self.current.inspection = None;
                    self.gap = true;
                    source.interrupt();
                    // The previous read may have been superseded mid-sort.
                    // Rebuild the index for this exact inventory, even if
                    // the last projection was cancelled before publishing.
                    self.project(source, false, false, &active, &publish);
                    continue;
                }
            }
            if !active() {
                continue;
            }
            // First paint does not wait for optional offscreen metadata.
            self.project(source, capture, forced, &active, &publish);
            if self.next.is_some_and(|n| n <= Instant::now()) {
                self.next =
                    Some(Instant::now() + Duration::from_millis(self.demand.speed.millis()));
            }
        }
    }

    fn capture(&mut self, source: &mut dyn Reader, started: Instant) -> Result<(), String> {
        self.buffer.samples.clear();
        source.capture(&self.current.data, &mut self.buffer)?;
        let mut spare = self.spare.take().unwrap_or_default();
        // Recycle the allocations when the shell has released the older
        // frame. An outstanding reader must keep its immutable observation.
        if Arc::get_mut(&mut spare.data).is_none() {
            spare.data = Arc::default();
        }
        let data = Arc::make_mut(&mut spare.data);
        data.rebuild(&mut self.buffer, &self.current.data, self.gap)
            .map_err(str::to_owned)?;
        self.gap = false;
        source.hydrate(data);
        if Arc::get_mut(&mut spare.list).is_none() {
            spare.list = Arc::default();
        }
        spare.observed_at = Some(started);
        spare.inspection = None;
        spare.pending = false;
        spare.stale = None;
        self.spare = Some(std::mem::replace(&mut self.current, spare));
        Ok(())
    }

    fn project(
        &mut self,
        source: &mut dyn Reader,
        new_capture: bool,
        forced: bool,
        active: &impl Fn() -> bool,
        publish: &impl Fn(&Frame),
    ) {
        let d = &self.demand;
        let f = &mut self.current;
        let allowed = (!d.paused || forced) && f.current();
        let required = d.query.required();
        let need_visible = !d.columns.without(required).empty() || d.selected.is_some();
        let n = f.data.rows.len();
        self.needs.clear();
        self.needs.resize(n, required);
        // Reuse the index on scroll and selection. A global sort must
        // obtain its own metadata first, independent of the prior viewport.
        if self
            .projected
            .as_ref()
            .is_none_or(|(serial, q)| *serial != f.data.serial || q != &d.query)
        {
            self.projected = None;
            if allowed && !required.empty() {
                source.enrich(Arc::make_mut(&mut f.data), &self.needs, active);
                if !active() {
                    return;
                }
            }
            if !self
                .projector
                .project_while(&f.data, &d.query, Arc::make_mut(&mut f.list), active)
            {
                return;
            }
            self.projected = Some((f.data.serial, d.query.clone()));
        }
        let selected = d.selected.filter(|key| f.data.index(*key).is_some());
        if f.inspection.as_ref().map(|i| i.key) != selected {
            f.inspection = None;
        }
        f.pending = false;
        if allowed && need_visible {
            if new_capture && f.data.serial == 1 {
                f.pending = true;
                publish(f);
                f.pending = false;
            }
            for e in f
                .list
                .entries
                .iter()
                .take(d.visible.end)
                .skip(d.visible.start)
            {
                self.needs[e.index] = required | d.columns;
            }
            if let Some(key) = selected
                && let Some(index) = f.data.index(key)
            {
                self.needs[index] = self.needs[index] | Need::COMMON | Need::ADAPTERS;
                if new_capture || f.inspection.is_none() {
                    f.inspection = source.inspect(key);
                }
            }
            source.enrich(Arc::make_mut(&mut f.data), &self.needs, active);
        } else if allowed && required.empty() {
            // Give a reader a chance to discard handles after the last
            // dynamic column or inspector was closed.
            source.interrupt();
        }
        publish(f);
    }
}
