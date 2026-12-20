//! Worker contract tests. No platform collectors or wall-clock cadence assumptions.
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use wfdiag_process_core::*;

const WAIT: Duration = Duration::from_secs(5);
const FIRST: Key = Key {
    pid: 100,
    created: 123,
};

#[derive(Default)]
struct Observations {
    captures: u64,
    inspected: Vec<Key>,
    needs: Vec<Vec<Need>>,
    released: usize,
    fail: bool,
}
#[derive(Default, Clone)]
struct Fake(Arc<Mutex<Observations>>);
impl Source for Fake {
    fn create(&self) -> Box<dyn Reader> {
        Box::new(self.clone())
    }
}
impl Reader for Fake {
    fn capture(&mut self, _: &Inventory, batch: &mut Capture) -> Result<(), String> {
        let mut o = self.0.lock().unwrap();
        o.captures += 1;
        if o.fail {
            return Err("offline".into());
        }
        batch.processors = 4;
        batch.memory = 1024;
        batch.at_ms = i64::try_from(o.captures).unwrap() * 500;
        batch.monotonic = Duration::from_millis(o.captures * 500);
        batch.samples.extend((0..1000).map(|i| Sample {
            key: Key {
                pid: FIRST.pid + i,
                ..FIRST
            },
            name: Name::new(&format!("work-{i}.exe")),
            cpu_ticks: o.captures * 1_000_000,
            ..Default::default()
        }));
        Ok(())
    }
    fn enrich(&mut self, data: &mut Inventory, needs: &[Need], current: &dyn Fn() -> bool) {
        self.0.lock().unwrap().needs.push(needs.to_vec());
        for (i, (r, need)) in data.rows.iter_mut().zip(needs).enumerate() {
            if !current() {
                return;
            }
            if need.has(Need::OWNER) {
                r.facts.owner = Some(Name::new(if i % 3 == 0 { "Ana" } else { "Bob" }));
            }
            if need.has(Need::GPU) {
                r.facts.adapters.gpu = Some(0.);
            }
        }
    }
    fn inspect(&mut self, key: Key) -> Option<Inspection> {
        self.0.lock().unwrap().inspected.push(key);
        Some(Inspection {
            key,
            access: Access::Owned,
            ..Default::default()
        })
    }
    fn interrupt(&mut self) {
        self.0.lock().unwrap().released += 1;
    }
}
fn start(d: Demand) -> (Fake, Watch, mpsc::Receiver<()>) {
    let src = Fake::default();
    let (wake, rx) = mpsc::channel();
    let worker = Watch::start(Arc::new(src.clone()), d, move || {
        let _ = wake.send(());
    })
    .unwrap();
    (src, worker, rx)
}
fn next(w: &Watch, rx: &mpsc::Receiver<()>) -> Frame {
    loop {
        rx.recv_timeout(WAIT)
            .expect("worker must eventually publish");
        if let Some(f) = w.take()
            && !f.pending
        {
            return f;
        }
    }
}
fn paused() -> Demand {
    Demand {
        paused: true,
        speed: Speed::LowPower,
        ..Demand::default()
    }
}
#[test]
fn paused_watch_starts_idle_and_reprojects_without_new_observations() {
    let mut d = paused();
    let (src, mut w, rx) = start(d.clone());
    assert!(!next(&w, &rx).current());
    assert_eq!(src.0.lock().unwrap().captures, 0);
    w.set(d.clone(), true);
    let all = next(&w, &rx);
    assert_eq!(all.list.entries.len(), 1000);
    d.query.text = "work-52.exe".to_owned();
    d.columns = Need::GPU;
    d.selected = Some(FIRST);
    w.set(d.clone(), false);
    let one = next(&w, &rx);
    assert_eq!(all.observed_at, one.observed_at);
    assert!(Arc::ptr_eq(&all.data, &one.data));
    assert_eq!(one.list.entries.len(), 1);
    assert!(one.inspection.is_none());
    {
        let o = src.0.lock().unwrap();
        assert_eq!(o.captures, 1);
        assert!(o.inspected.is_empty() && o.needs.is_empty());
    }
    d.paused = false;
    w.set(d, false);
    let live = next(&w, &rx);
    assert_eq!(live.data.serial, 2);
    assert_eq!(live.inspection.unwrap().key, FIRST);
    assert!(
        live.data.get(FIRST).unwrap().cpu.is_none(),
        "do not average over the paused period"
    );
}
#[test]
fn viewport_enrichment_uses_sorted_indices_and_offscreen_selection() {
    let mut d = Demand {
        query: Query {
            sort: Column::Pid,
            descending: true,
            ..Default::default()
        },
        visible: 20..26,
        columns: Need::OWNER,
        selected: Some(FIRST),
        ..paused()
    };
    let (src, mut w, rx) = start(d.clone());
    next(&w, &rx);
    w.set(d.clone(), true);
    let all = next(&w, &rx);
    assert_eq!(all.list.entries[20].index, 979);
    {
        let o = src.0.lock().unwrap();
        assert_eq!(o.inspected, [FIRST]);
        let requested = o.needs.last().unwrap();
        assert_eq!(requested[0], Need::COMMON | Need::ADAPTERS);
        assert_eq!(requested.iter().filter(|n| !n.empty()).count(), 7);
        assert!(requested[974..=979].iter().all(|n| *n == Need::OWNER));
    }
    d.query.owner = Some("ana".into());
    w.set(d, true);
    let filtered = next(&w, &rx);
    assert_eq!(filtered.list.entries.len(), 334);
    assert_eq!(filtered.list.unknown_owners, 0);
    assert!(
        src.0
            .lock()
            .unwrap()
            .needs
            .last()
            .unwrap()
            .iter()
            .all(|n| n.has(Need::OWNER))
    );
}
#[test]
fn failed_capture_keeps_the_complete_inventory_and_invalidates_rates() {
    let d = paused();
    let (src, mut w, rx) = start(d.clone());
    next(&w, &rx);
    w.set(d.clone(), true);
    let before = next(&w, &rx);
    src.0.lock().unwrap().fail = true;
    let mut narrowed = d.clone();
    narrowed.query.text = "work-74.exe".into();
    w.set(narrowed, true);
    let stale = next(&w, &rx);
    assert_eq!(stale.observed_at, before.observed_at);
    assert_eq!(stale.stale.as_deref(), Some("offline"));
    assert_eq!(stale.list.entries.len(), 1);
    assert!(Arc::ptr_eq(&before.data, &stale.data));
    src.0.lock().unwrap().fail = false;
    w.set(d, true);
    let next_good = next(&w, &rx);
    assert!(next_good.current());
    assert!(next_good.data.rows.iter().all(|r| r.cpu.is_none()));
}
#[test]
fn visible_window_and_lifetime_are_bounded() {
    let mut d = Demand {
        visible: 12..usize::MAX,
        columns: Need::CLASS,
        selected: Some(Key::default()),
        ..paused()
    };
    d.query.text = "ø".repeat(800);
    d.normalize();
    assert_eq!(d.visible, 12..268);
    assert_eq!(d.query.text.chars().count(), 256);
    assert_eq!(d.needed(12, FIRST), Need::CLASS);
    assert_eq!(d.needed(268, FIRST), Need::NONE);
    assert_eq!(d.selected, None);
    assert_eq!(Speed::default().millis(), 1000);
    assert_eq!(Speed::ALL.map(Speed::millis), [500, 1000, 2000, 5000]);
}

/// The first capture waits on a deterministic barrier to model a busy
/// Windows collector while the filter, sort and selection are changing.
struct Delayed {
    observations: Fake,
    entered: mpsc::Sender<()>,
    resume: Arc<Mutex<mpsc::Receiver<()>>>,
}
impl Source for Delayed {
    fn create(&self) -> Box<dyn Reader> {
        Box::new(Delayed {
            observations: self.observations.clone(),
            entered: self.entered.clone(),
            resume: self.resume.clone(),
        })
    }
}
impl Reader for Delayed {
    fn capture(&mut self, before: &Inventory, batch: &mut Capture) -> Result<(), String> {
        self.entered.send(()).unwrap();
        self.resume.lock().unwrap().recv_timeout(WAIT).unwrap();
        self.observations.capture(before, batch)
    }
}
#[test]
fn a_slow_read_cannot_displace_the_latest_filter_or_queue_old_frames() {
    let src = Fake::default();
    let (enter, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let (wake, frames) = mpsc::channel();
    let mut demand = paused();
    let reader = Delayed {
        observations: src.clone(),
        entered: enter,
        resume: Arc::new(Mutex::new(wait)),
    };
    let mut watch = Watch::start(Arc::new(reader), demand.clone(), move || {
        let _ = wake.send(());
    })
    .unwrap();
    next(&watch, &frames);
    watch.set(demand.clone(), true);
    entered.recv_timeout(WAIT).unwrap();
    for id in 1..=100 {
        demand.query.text = format!("work-{id}.exe");
        watch.set(demand.clone(), false);
    }
    resume.send(()).unwrap();
    let view = next(&watch, &frames);
    assert_eq!(view.list.matches, 1);
    assert_eq!(view.list.keys(&view.data).next().unwrap().pid, 200);
    assert!(watch.take().is_none());
    assert_eq!(src.0.lock().unwrap().captures, 1);
}
#[test]
fn releasing_a_watch_revokes_delivery_even_when_a_driver_is_still_returning() {
    let (enter, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let (wake, frames) = mpsc::channel();
    let reader = Delayed {
        observations: Fake::default(),
        entered: enter,
        resume: Arc::new(Mutex::new(wait)),
    };
    let watch = Watch::start(Arc::new(reader), Demand::default(), move || {
        let _ = wake.send(());
    })
    .unwrap();
    entered.recv_timeout(WAIT).unwrap();
    drop(watch);
    resume.send(()).unwrap();
    assert_eq!(
        frames.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}
