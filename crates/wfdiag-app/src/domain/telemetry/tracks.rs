//! Narrow, time-aligned tracks. Every lane is sampled from the same
//! immutable cursor window and can be drawn without a fresh collection.
use super::{Cursor, History, Metric, Sample, Trace, label, name, valid};

/// A companion series displayed under the focus chart.
#[derive(Debug)]
pub struct Track {
    /// Name of the measured quantity, including its scale when necessary.
    pub label: String,
    /// Source precision at the selected instant, or an explicit gap.
    pub value: String,
    /// Resource family for palette and accessible legend.
    pub metric: Metric,
    /// Geometry with the exact same period and cursor as the primary trace.
    pub trace: Trace,
}

/// Memory components reported by Windows. Invalid values never fill a bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Memory {
    /// Total bytes in the pool.
    pub total: u64,
    /// Used bytes.
    pub used: u64,
    /// Bytes available to the system.
    pub available: u64,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn bytes(n: f64, scale: f64) -> Option<u64> {
    let b = n * scale;
    // Values originate in byte counters and are converted through powers of two.
    (valid(b) && b <= 9_007_199_254_740_991.).then(|| b.round() as u64)
}

impl Sample {
    /// Keep physical, page file and device pools separate.
    #[must_use]
    pub fn memory_pool(&self, metric: Metric) -> Option<Memory> {
        let (used, total, scale) = match metric {
            Metric::Memory => (self.memory_used, self.memory_total, 1_073_741_824.),
            Metric::Commit => (self.swap_used, self.swap_total, 1_073_741_824.),
            Metric::Gpu | Metric::Npu => {
                let (used, total) = self.accelerator_memory(metric)?;
                (used, total, 1_048_576.)
            }
            _ => return None,
        };
        let total = bytes(total, scale).filter(|v| *v > 0)?;
        let used = bytes(used, scale)?;
        let available = if metric == Metric::Memory {
            let n = bytes(self.memory_available, scale)?;
            if used > total || n > total || used.abs_diff(total - n) > 1 {
                return None;
            }
            n
        } else {
            total.checked_sub(used)?
        };
        Some(Memory {
            total,
            used,
            available,
        })
    }
}

impl Cursor {
    /// Additional signals for a resource. A missing counter does not make a
    /// line, and the network panels always share one common KiB/s range.
    #[must_use]
    pub fn companions(&self, h: &History, primary: Metric) -> Vec<Track> {
        let selected = self.selected(h);
        if primary == Metric::Network {
            let [tx, rx] = self.network_traces(h);
            let values = selected.and_then(Sample::network);
            return [
                ("Received", rx, values.map(|(_, rx)| rx)),
                ("Sent", tx, values.map(|(tx, _)| tx)),
            ]
            .into_iter()
            .filter(|(_, trace, _)| trace.points.iter().any(|(_, n)| n.is_some()))
            .map(|(title, trace, n)| Track {
                label: format!("{title} · KiB/s"),
                value: n.map_or_else(|| "Unavailable".to_owned(), |v| format!("{v:.2} KiB/s")),
                metric: primary,
                trace,
            })
            .collect();
        }
        let choices: &[Metric] = match primary {
            Metric::DiskBusy
            | Metric::Latency
            | Metric::DiskRead
            | Metric::DiskWrite
            | Metric::Storage => &[
                Metric::DiskBusy,
                Metric::Latency,
                Metric::DiskRead,
                Metric::DiskWrite,
            ],
            Metric::Memory | Metric::Commit => &[
                Metric::Memory,
                Metric::Commit,
                Metric::Cpu,
                Metric::Gpu,
                Metric::Npu,
            ],
            _ => &[
                Metric::Cpu,
                Metric::Memory,
                Metric::Gpu,
                Metric::Npu,
                Metric::Network,
            ],
        };
        choices
            .iter()
            .copied()
            .filter(|m| *m != primary && self.contains(h, *m))
            .map(|m| {
                let value = selected.and_then(|s| s.value(m));
                Track {
                    label: format!("{} · {}", name(m), super::unit(m).trim()),
                    value: label(m, value),
                    metric: m,
                    trace: self.trace(h, m),
                }
            })
            .collect()
    }

    /// A hardware index is scoped to an observed logical-processor topology.
    /// A changed width or absent per-CPU observation introduces a gap.
    #[must_use]
    pub fn processor_trace(&self, h: &History, index: usize) -> Option<Track> {
        let values = self.selected(h)?.processors()?;
        let value = *values.get(index)?;
        Some(Track {
            label: format!("Logical processor {index} · %"),
            value: format!("{value}%"),
            metric: Metric::Cpu,
            trace: self.series(h, Metric::Cpu, |s| {
                let series = s.processors().filter(|v| v.len() == values.len())?;
                series.get(index).copied().map(f64::from)
            }),
        })
    }
}

impl Sample {
    /// Only adapters which actually answered on this frame. Do not join
    /// a `DXDiag` inventory to a live engine by model or display order.
    #[must_use]
    pub fn accelerators(&self) -> &[wfdiag_ui_core::AcceleratorSample] {
        &self.accelerators
    }
    /// Look up one unambiguous local lifetime. Zero is never a token.
    #[must_use]
    pub fn accelerator(&self, token: u64) -> Option<&wfdiag_ui_core::AcceleratorSample> {
        let mut rows = self
            .accelerators
            .iter()
            .filter(|d| token != 0 && d.token == token);
        let row = rows.next()?;
        rows.next().is_none().then_some(row)
    }
}

impl Cursor {
    /// All adapter and engine traces are bound to a process-local token.
    /// Node order is valid within this monitored lifetime only.
    #[must_use]
    pub fn accelerator_trace(&self, h: &History, token: u64, node: Option<usize>) -> Option<Track> {
        let selected = self.selected(h)?.accelerator(token)?;
        let kind = if selected.neural {
            Metric::Npu
        } else {
            Metric::Gpu
        };
        if node.is_some_and(|i| i >= selected.node_count as usize) {
            return None;
        }
        let quantity = |s: &Sample| {
            let d = s
                .accelerator(token)
                .filter(|d| d.neural == selected.neural && d.node_count == selected.node_count)?;
            let reading = match node {
                Some(i) => *d.nodes.get(i)?,
                None => d.utilization?,
            };
            (0.0..=100.).contains(&reading).then_some(reading)
        };
        Some(Track {
            label: node.map_or_else(
                || selected.name.clone(),
                |i| format!("{} · Engine {i}", selected.name),
            ),
            value: self
                .selected(h)
                .and_then(quantity)
                .map_or_else(|| "Unavailable".into(), |n| format!("{n}%")),
            metric: kind,
            trace: self.series(h, kind, |s| quantity(s).map(f64::from)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::Moment;
    use super::*;
    use wfdiag_ui_core::SystemStats;
    #[test]
    fn matching_names_never_transfer_engine_history_or_identity() {
        use wfdiag_ui_core::AcceleratorSample;
        let mut history = History::default();
        let c = Cursor::default();
        for (tick, token) in [(0, 1), (1, 2), (2, 2)] {
            let mut sample = stats(tick);
            sample.accelerators = vec![AcceleratorSample {
                token,
                name: "Two equal models".into(),
                utilization: (tick != 1).then_some(0.),
                nodes: if tick == 1 { vec![] } else { vec![0.] },
                node_count: 1,
                ..AcceleratorSample::default()
            }]
            .into();
            history.push_stats(&sample);
        }
        assert!(c.accelerator_trace(&history, 1, None).is_none());
        let row = c.accelerator_trace(&history, 2, Some(0)).unwrap();
        assert_eq!(row.value, "0%");
        assert_eq!(
            row.trace.points.iter().map(|v| v.1).collect::<Vec<_>>(),
            [None, None, Some(0.)]
        );
        assert!(c.accelerator_trace(&history, 2, Some(1)).is_none());
        let duplicate = wfdiag_ui_core::AcceleratorSample {
            token: 1,
            ..Default::default()
        };
        let mut stats = stats(3);
        stats.accelerators = vec![duplicate.clone(), duplicate].into();
        assert!(Sample::from(&stats).accelerator(1).is_none());
    }

    fn stats(n: u32) -> SystemStats {
        SystemStats {
            timestamp: 100 + i64::from(n),
            capture_id: u64::from(n) + 1,
            cpu_utilization: 40.,
            per_cpu_utilization: vec![30., 50.],
            per_cpu_available: true,
            memory_total_gb: 16.,
            memory_used_gb: 12.,
            memory_available_gb: 4.,
            memory_utilization: 75.,
            gpu_available: true,
            gpu_utilization: Some(0.),
            gpu_memory_total_mb: 512.,
            gpu_memory_used_mb: 128.,
            network_upload_kb: f64::from(n),
            network_download_kb: 150.,
            ..SystemStats::default()
        }
    }
    #[test]
    fn every_lane_follows_gaps_pins_and_resource_changes() {
        let mut c = Cursor::default();
        let mut h = History::default();
        for i in [0, 1, 4] {
            h.push_stats(&stats(i));
        }
        c.pin_moment(&h, Moment::at(102));
        let main = c.trace(&h, Metric::Cpu);
        let tracks = c.companions(&h, Metric::Cpu);
        assert_eq!(
            tracks.iter().map(|t| t.metric).collect::<Vec<_>>(),
            [Metric::Memory, Metric::Gpu, Metric::Network]
        );
        for track in &tracks {
            assert_eq!(track.trace.cursor, main.cursor);
            assert_eq!(track.value, "Unavailable");
            assert_eq!(track.trace.points[2].1, None);
        }
        c.pin_moment(&h, Moment::at(101));
        h.push_stats(&stats(8));
        let plots = c.companions(&h, Metric::Network);
        assert_eq!(plots[0].value, "150.00 KiB/s");
        assert_eq!(plots[1].value, "1.00 KiB/s");
        assert_eq!(plots[0].trace.ceiling, plots[1].trace.ceiling);
        assert_eq!(c.companions(&h, Metric::Cpu)[1].value, "0.0%");
    }
    #[test]
    fn no_memory_inference_and_no_per_core_interpolation() {
        let mut h = History::default();
        let c = Cursor::default();
        let mut changed = stats(0);
        changed.per_cpu_utilization = vec![30.];
        changed.memory_available_gb = 7.;
        assert!(Sample::from(&changed).memory_pool(Metric::Memory).is_none());
        h.push_stats(&changed);
        h.push_stats(&stats(1));
        let core = c.processor_trace(&h, 0).unwrap();
        assert_eq!(core.trace.points[0].1, None);
        assert_eq!(core.trace.points[1].1, Some(30.));
        assert!(c.processor_trace(&h, 2).is_none());
        let s = c.selected(&h).unwrap();
        assert_eq!(
            s.memory_pool(Metric::Memory),
            Some(Memory {
                total: 16 << 30,
                used: 12 << 30,
                available: 4 << 30
            })
        );
        assert_eq!(s.memory_pool(Metric::Gpu).unwrap().available, 384 << 20);
        assert!(s.memory_pool(Metric::Npu).is_none());
    }
}
