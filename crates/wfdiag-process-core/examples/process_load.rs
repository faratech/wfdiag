//! Portable synthetic process benchmark. Run the release build with
//! `cargo run --locked --release -p wfdiag-process-core --example process_load`
//! No native process queries, `WinUI` controls or management operations.
use std::{
    hint::black_box,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use wfdiag_process_core::{
    Capture, Column, Demand, Frame, Inventory, Key, Mode, Name, Projection, Projector, Query,
    Reader, Sample, Scale, Source, State, Viewport, Watch,
};

const FRAMES: usize = 200;
fn measure(n: u32, name: &str, mut work: impl FnMut()) {
    for _ in 0..12 {
        work();
    }
    let mut times = Vec::with_capacity(FRAMES);
    for _ in 0..FRAMES {
        let started = Instant::now();
        work();
        times.push(started.elapsed().as_nanos());
    }
    times.sort_unstable();
    let percentile = |p| times[FRAMES * p / 100];
    println!(
        "{n},{name},{FRAMES},{},{},{}",
        percentile(50),
        percentile(95),
        percentile(99)
    );
}
struct Factory(u32);
impl Source for Factory {
    fn create(&self) -> Box<dyn Reader> {
        Box::new(Load::new(self.0))
    }
}
struct Load {
    subjects: Vec<Sample>,
    step: u64,
}
impl Load {
    fn new(n: u32) -> Self {
        let subjects = (0..n)
            .map(|id| Sample {
                name: Name::new(&format!("process-{:04}.exe", id % 261)),
                key: Key {
                    pid: id + 1,
                    created: i64::from(id) + 123,
                },
                parent: id / 4,
                working_set: u64::from(id + 1) * 65_536,
                virtual_bytes: u64::from(id + 1) * 131_072,
                state: State::Running,
                threads: 8,
                handles: 60,
                priority: 8,
                ..Sample::default()
            })
            .collect();
        Self { subjects, step: 0 }
    }
}
impl Reader for Load {
    fn capture(&mut self, _: &Inventory, out: &mut Capture) -> Result<(), String> {
        self.step += 1;
        out.memory = 16 << 30;
        out.processors = 8;
        out.at_ms = i64::try_from(self.step * 1000).unwrap();
        out.monotonic = Duration::from_secs(self.step);
        for sample in &mut self.subjects {
            let id = u64::from(sample.key.pid - 1);
            sample.cpu_ticks += ((self.step * 7931 + id * 1999) % 127) * 8000;
            sample.read += 500;
            sample.written += 200;
            out.samples.push(sample.clone());
        }
        Ok(())
    }
}
fn engine(n: u32) {
    let mut source = Load::new(n);
    let mut current = Inventory::default();
    let mut spare = Inventory::default();
    let mut capture = Capture::default();
    let mut query = Query::default();
    let mut projection = Projection::default();
    let mut projector = Projector::default();
    measure(n, "capture_cpu_sort", || {
        source.capture(&current, &mut capture).unwrap();
        spare.rebuild(&mut capture, &current, false).unwrap();
        projector.project(&spare, &query, &mut projection);
        black_box(&projection);
        std::mem::swap(&mut current, &mut spare);
    });
    query.text = "pro".into();
    query.sort = Column::Name;
    measure(n, "cached_filter_sort", || {
        projector.project(&current, &query, &mut projection);
        black_box(&projection);
    });
    query.text.clear();
    query.mode = Mode::Tree;
    measure(n, "cached_tree", || {
        projector.project(&current, &query, &mut projection);
        black_box(&projection);
    });
}
fn stream(n: u32) {
    // Manual refresh in a paused stream removes wall-clock cadence from
    // the measurement. Include wake, handoff and formatting visible cells.
    let (tx, rx) = mpsc::channel();
    let demand = Demand {
        paused: true,
        visible: Viewport {
            first: 37,
            count: 24,
        }
        .buffered(),
        ..Demand::default()
    };
    let mut stream = Watch::start(Arc::new(Factory(n)), demand.clone(), move || {
        let _ = tx.send(());
    })
    .unwrap();
    let receive = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
    receive();
    let mut last: Frame = stream.take().unwrap();
    measure(n, "worker_and_40_rows", || {
        stream.set(demand.clone(), true);
        receive();
        let frame = stream.take().unwrap();
        assert!(frame.current() && !frame.pending);
        assert_eq!(frame.data.serial, last.data.serial + 1);
        black_box(frame.same_order(&last));
        black_box(Scale::from_inventory(&frame.data));
        for entry in &frame.list.entries[demand.visible.clone()] {
            let row = &frame.data.rows[entry.index];
            for column in [
                Column::Name,
                Column::Pid,
                Column::Cpu,
                Column::Memory,
                Column::Threads,
                Column::Status,
            ] {
                black_box(row.cell(column, false));
                black_box(row.cell(column, true));
            }
        }
        last = frame;
    });
}
fn main() {
    println!("rows,path,iterations,p50_ns,p95_ns,p99_ns");
    for n in [100, 500, 2000, 5000, 10000] {
        engine(n);
        stream(n);
    }
}
