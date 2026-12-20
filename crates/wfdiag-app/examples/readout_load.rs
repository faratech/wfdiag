//! Portable load and bounded-retention check. Replays three deterministic
//! sizes through the production data projections, never a real worker.
//! The default exercises thirty minutes of ticks at full speed. Pass
//! --realtime to also sample memory externally on a one-second clock.
//! These timings exclude the native control tree and compositor.
use serde_json::json;
use std::hint::black_box;
use std::time::{Duration, Instant};
use wfdiag_app::{
    domain::{
        process_chart::{Activity, Resource},
        storage::Storage,
        telemetry::{Cursor, History, METRICS, Window, guide},
    },
    ports::monitor::{ProcessPage, ProcessRow},
};
use wfdiag_native_projection::plots;
use wfdiag_ui_core::{DiskStats, SystemStats};

const FRAMES: u32 = 1800;
struct Run {
    stats: SystemStats,
    inventory: ProcessPage,
    history: History,
    cursor: Cursor,
    task: Activity,
    geometry_us: Vec<u128>,
    input_us: Vec<u128>,
    max_points: usize,
}

fn scenario(count: usize, processes: u32) -> Run {
    let disks = (0..count)
        .map(|i| DiskStats {
            name: format!("Volume {i}"),
            mount_point: String::new(),
            total_gb: 0.,
            used_gb: 0.,
            available_gb: 0.,
            utilization: 0.,
            file_system: "NTFS".into(),
            disk_type: "Unknown".into(),
            observed_at: 0,
            capacity_bytes: 512 << 30,
            free_bytes: (i as u64 + 1) << 30,
        })
        .collect();
    let items = (1..=processes)
        .map(|pid| ProcessRow {
            pid,
            parent_pid: 1,
            name: format!("example-{pid}"),
            cpu_percent: 25.,
            memory_percent: 10.,
            memory_mb: 32.,
            virtual_memory_mb: 48.,
            gpu_percent: None,
            gpu_memory_mb: None,
            npu_percent: None,
            npu_memory_mb: None,
            cpu_time_secs: 2,
            start_time: 1,
            creation_ticks: i64::from(pid),
            status: "Running".into(),
            thread_count: 6,
            handle_count: 50,
            priority: 8,
            io_read_bytes: 0,
            io_write_bytes: 0,
        })
        .collect();
    Run {
        stats: SystemStats {
            memory_total_gb: 16.,
            memory_used_gb: 8.,
            memory_utilization: 50.,
            disks,
            storage_used_percent: 80.,
            gpu_available: true,
            npu_available: true,
            swap_total_gb: 5.,
            ..SystemStats::default()
        },
        inventory: ProcessPage {
            items,
            ..ProcessPage::default()
        },
        history: History::default(),
        cursor: Cursor::default(),
        task: Activity::default(),
        geometry_us: Vec::with_capacity(FRAMES as usize),
        input_us: Vec::with_capacity(FRAMES as usize),
        max_points: 0,
    }
}
impl Run {
    fn tick(&mut self, t: u32) {
        let s = &mut self.stats;
        let raw = u16::try_from(t % 101).unwrap();
        let now = 1_800_000_000 + i64::from(t);
        s.timestamp = now;
        s.capture_id = u64::from(t) + 1;
        for d in &mut s.disks {
            d.observed_at = now - i64::from(t % 5);
        }
        s.cpu_utilization = f32::from(raw);
        s.network_upload_kb = f64::from(raw) * 10.;
        s.disk_busy_percent = Some(f32::from(100 - raw));
        s.disk_latency_ms = (!t.is_multiple_of(22)).then_some(f32::from(raw) / 10.);
        s.disk_read_bps = Some(f64::from(raw) * 8192.);
        s.disk_write_bps = Some(f64::from(raw) * 250.);
        s.gpu_utilization = Some(f32::from(raw));
        s.npu_utilization = Some(f32::from(raw / 4));
        let started = Instant::now();
        if t.is_multiple_of(83) {
            self.history.interrupt();
        }
        self.history.push_stats(s);
        let n = self.history.samples.len();
        self.history.push_stats(s);
        assert_eq!(self.history.samples.len(), n);
        assert!(n <= 121);
        self.max_points = self.max_points.max(n);
        if t.is_multiple_of(2) {
            // Deliberately place the subject last in an oversized inventory.
            // The shipping view receives at most a page of this data.
            self.inventory.captured_at = now;
            let last = self.inventory.items.last_mut().unwrap();
            last.io_read_bytes = u64::from(t) * 2048;
            self.task
                .observe(Some((last.pid, last.creation_ticks)), Some(&self.inventory));
        }
        let storage = Storage::project(None, &[], Some(s), None, None, false);
        let selected = storage.focused().unwrap();
        assert_eq!(storage.volumes.len(), s.disks.len());
        let resource = METRICS[t as usize % METRICS.len()];
        self.cursor.metric = Some(resource);
        if t.is_multiple_of(41) {
            self.cursor.select_range(Window::ALL[(t as usize / 41) % 3]);
            self.cursor
                .select(&self.history, f64::from(self.cursor.window.seconds()));
        }
        if t % 41 == 7 {
            self.cursor.release();
        }
        self.input_us.push(started.elapsed().as_micros());
        let geometry = Instant::now();
        let used = 1. - selected.volume.free_percent().unwrap() / 100.;
        black_box(plots::capacity_arc(used));
        for metric in METRICS {
            let trace = self.cursor.trace(&self.history, metric);
            if metric == resource {
                black_box(plots::trace(&trace.points, trace.ceiling));
                black_box(plots::guides(
                    trace.cursor,
                    guide(metric).map(|v| v / trace.ceiling),
                ));
            }
            black_box(plots::sparkline(&trace.points, trace.ceiling));
        }
        let last = self.inventory.items.last().unwrap();
        let (process, detail) = self
            .task
            .plot(last.pid, last.creation_ticks, Resource::Read)
            .unwrap();
        assert!(process.points.len() <= 31);
        black_box(plots::trace(&process.points, process.ceiling));
        black_box(detail);
        self.geometry_us.push(geometry.elapsed().as_micros());
    }
    fn summary(&mut self) -> serde_json::Value {
        fn percentiles(us: &mut [u128]) -> serde_json::Value {
            us.sort_unstable();
            let pick = |p| us[(us.len() - 1) * p / 100];
            json!({"p50":pick(50_usize),"p95":pick(95_usize),"p99":pick(99_usize),"max":*us.last().unwrap()})
        }
        json!({
            "volumes":self.stats.disks.len(),
            "process_rows":self.inventory.items.len(),
            "max_history":self.max_points,
            "frames":self.geometry_us.len(),
            "projection_us":percentiles(&mut self.input_us),
            "geometry_us":percentiles(&mut self.geometry_us)
        })
    }
}

fn main() {
    let realtime = std::env::args().any(|s| s == "--realtime");
    let started = Instant::now();
    let mut runs = [scenario(1, 100), scenario(8, 500), scenario(32, 2000)];
    for i in 0..FRAMES {
        for run in &mut runs {
            run.tick(i);
        }
        if realtime {
            std::thread::sleep(
                Duration::from_secs(u64::from(i + 1)).saturating_sub(started.elapsed()),
            );
        }
    }
    for run in &mut runs {
        println!("{}", run.summary());
    }
}
