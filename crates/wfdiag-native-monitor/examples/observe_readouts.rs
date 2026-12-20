//! Optional read-only hardware smoke test for the same foreground system
//! profile that feeds the charts. Prints availability counts only.
#[cfg(not(windows))]
fn main() {
    eprintln!("An interactive Windows device is required.");
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::{Duration, Instant};
    use wfdiag_native_monitor::{MonitorProfile, NativeMonitorRuntime};
    use wfdiag_ui_core::UiEvent;

    let (monitor, events) = NativeMonitorRuntime::start_with_profile(MonitorProfile::SystemOnly)?;
    let start = Instant::now();
    let mut frames = std::collections::BTreeSet::new();
    let mut latest = 0;
    let mut volumes = 0;
    let mut counters = [0; 9];
    while start.elapsed() < Duration::from_secs(25) && frames.len() < 12 {
        if !events.wait_for_events_timeout(Duration::from_secs(1)) {
            continue;
        }
        for event in events.drain() {
            let UiEvent::SystemStats(s) = event else {
                continue;
            };
            assert!(
                s.top_processes.is_empty(),
                "a chart must not sample the process inventory"
            );
            assert!(s.capture_id > 0 && s.timestamp > 0);
            assert!(
                s.capture_id >= latest,
                "an older reading overtook a newer one"
            );
            latest = s.capture_id;
            if s.per_cpu_available {
                assert!(!s.cpu_unavailable && !s.per_cpu_utilization.is_empty());
                assert!(
                    s.per_cpu_utilization
                        .iter()
                        .all(|v| (0.0..=100.0).contains(v))
                );
            }
            for volume in &s.disks {
                assert!(volume.capacity_bytes > 0 && volume.free_bytes <= volume.capacity_bytes);
                assert!(volume.observed_at > 0);
            }
            volumes = volumes.max(s.disks.len());
            for value in [s.disk_busy_percent, s.disk_latency_ms]
                .into_iter()
                .flatten()
            {
                assert!(value.is_finite() && value >= 0.);
            }
            for rate in [s.disk_read_bps, s.disk_write_bps].into_iter().flatten() {
                assert!(rate.is_finite() && rate >= 0.);
            }
            if frames.insert(s.capture_id) {
                for (n, ready) in counters.iter_mut().zip([
                    !s.cpu_unavailable,
                    s.memory_total_gb > 0.,
                    !s.network_unavailable,
                    s.disk_busy_percent.is_some(),
                    s.disk_latency_ms.is_some(),
                    s.disk_read_bps.is_some(),
                    s.disk_write_bps.is_some(),
                    s.gpu_utilization.is_some(),
                    s.per_cpu_available,
                ]) {
                    *n += usize::from(ready);
                }
            }
        }
    }
    assert!(monitor.pause());
    let [
        cpu,
        ram,
        network,
        busy,
        latency,
        reads,
        writes,
        gpu,
        individual,
    ] = counters;
    println!(
        "{}",
        serde_json::json!({
            "captures":frames.len(),"volumes":volumes,"cpu":cpu,"ram":ram,"network":network,
            "busy":busy,"latency":latency,"diskReads":reads,"diskWrites":writes,"gpu":gpu,
            "individualProcessors":individual,"elapsedMs":start.elapsed().as_millis()
        })
    );
    if frames.len() < 3 || cpu < 1 || ram < 1 {
        return Err("The system counters produced insufficient usable samples.".into());
    }
    Ok(())
}
