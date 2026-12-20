//! Shared table, inspector and graph values. The original counters remain
//! available in the inspector even when a column uses compact binary units.
use crate::{Column, Inventory, Row};
use std::borrow::Cow;

#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn bytes(value: u64) -> String {
    let mut size = value as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB"] {
        if size < 1024. {
            return if unit == "B" {
                format!("{value} B")
            } else {
                format!("{size:.1} {unit}")
            };
        }
        size /= 1024.;
    }
    format!("{value} B")
}
#[must_use]
pub fn share(value: u64, capacity: u64) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    (capacity > 0).then(|| (value as f64 * 100. / capacity as f64).clamp(0., 100.))
}
#[derive(Clone, Copy, Default, Debug)]
pub struct Scale {
    /// CPU and device utilization have a fixed 0–100% scale. Working
    /// sets use installed RAM. All other columns use a measured maximum.
    io: u64,
    memory: u64,
    virtual_bytes: u64,
    gpu_bytes: u64,
    npu_bytes: u64,
    cpu_ticks: u64,
    threads: u32,
    handles: u32,
    transfers: u64,
}
impl Scale {
    #[must_use]
    pub fn from_inventory(data: &Inventory) -> Self {
        let mut scale = Self {
            memory: data.memory,
            ..Self::default()
        };
        for row in &data.rows {
            let sample = &row.sample;
            scale.io = scale.io.max(row.io_rate().unwrap_or_default());
            scale.virtual_bytes = scale.virtual_bytes.max(sample.virtual_bytes);
            scale.gpu_bytes = scale
                .gpu_bytes
                .max(row.facts.adapters.gpu_bytes.unwrap_or_default());
            scale.npu_bytes = scale
                .npu_bytes
                .max(row.facts.adapters.npu_bytes.unwrap_or_default());
            scale.cpu_ticks = scale.cpu_ticks.max(sample.cpu_ticks);
            scale.threads = scale.threads.max(sample.threads);
            scale.handles = scale.handles.max(sample.handles);
            scale.transfers = scale.transfers.max(sample.read.max(sample.written));
        }
        scale
    }
    #[must_use]
    pub const fn description(c: Column) -> &'static str {
        match c {
            Column::Memory | Column::Private | Column::Shared | Column::MemoryPercent => {
                "Share of physical memory"
            }
            Column::Cpu => "Share of total CPU capacity",
            Column::Npu | Column::Gpu => "Busiest measured engine",
            Column::ReadRate | Column::WriteRate | Column::IoRate => {
                "Relative to the highest combined process I/O rate"
            }
            Column::Read | Column::Written => "Relative to the largest measured transfer total",
            Column::GpuMemory
            | Column::NpuMemory
            | Column::Time
            | Column::Threads
            | Column::Handles
            | Column::Virtual => "Relative to the largest measured value in this column",
            _ => "",
        }
    }
}
impl Row {
    #[must_use]
    pub fn fraction(&self, c: Column, scale: &Scale) -> Option<f64> {
        let a = &self.facts.adapters;
        match c {
            Column::Cpu => self.cpu.map(f64::from),
            Column::Memory | Column::MemoryPercent => self.memory.map(f64::from),
            Column::Gpu => a.gpu.map(f64::from),
            Column::Npu => a.npu.map(f64::from),
            Column::GpuMemory => share(a.gpu_bytes?, scale.gpu_bytes),
            Column::NpuMemory => share(a.npu_bytes?, scale.npu_bytes),
            Column::Virtual => share(self.sample.virtual_bytes, scale.virtual_bytes),
            Column::Time => share(self.sample.cpu_ticks, scale.cpu_ticks),
            Column::Threads => share(self.sample.threads.into(), scale.threads.into()),
            Column::Handles => share(self.sample.handles.into(), scale.handles.into()),
            Column::Read => share(self.sample.read, scale.transfers),
            Column::Written => share(self.sample.written, scale.transfers),
            Column::Private => share(self.sample.private_set?, scale.memory),
            Column::Shared => share(
                self.sample
                    .working_set
                    .checked_sub(self.sample.private_set?)?,
                scale.memory,
            ),
            Column::IoRate => share(self.io_rate()?, scale.io),
            Column::ReadRate => share(self.read_rate?, scale.io),
            Column::WriteRate => share(self.write_rate?, scale.io),
            _ => None,
        }
    }
    /// Compact cell or lossless counter. Missing data has no numeric label.
    #[must_use]
    pub fn cell(&self, c: Column, exact: bool) -> Cow<'_, str> {
        self.value(c, exact).unwrap_or(Cow::Borrowed("—"))
    }
    fn value(&self, c: Column, exact: bool) -> Option<Cow<'_, str>> {
        use std::borrow::Cow::{Borrowed, Owned};
        let p = &self.sample;
        let f = &self.facts;
        let size = |v| if exact { format!("{v} B") } else { bytes(v) };
        let percent = |n: f32| {
            if exact {
                format!("{n}%")
            } else {
                format!("{n:.1}%")
            }
        };
        let time = p.cpu_ticks / 10_000_000;
        Some(match c {
            Column::Name => Borrowed(p.name.text.as_ref()),
            Column::User => Borrowed(&f.owner.as_ref()?.text),
            Column::Pid => Owned(p.key.pid.to_string()),
            Column::Parent => Owned(p.parent.to_string()),
            Column::Status => Borrowed(p.state.label()),
            Column::Cpu => Owned(percent(self.cpu?)),
            Column::Memory => Owned(size(p.working_set)),
            Column::MemoryPercent => Owned(percent(self.memory?)),
            Column::Private => Owned(size(p.private_set?)),
            Column::Shared => Owned(size(p.working_set.checked_sub(p.private_set?)?)),
            Column::Virtual => Owned(size(p.virtual_bytes)),
            Column::Gpu => Owned(percent(f.adapters.gpu?)),
            Column::Npu => Owned(percent(f.adapters.npu?)),
            Column::GpuMemory => Owned(size(f.adapters.gpu_bytes?)),
            Column::NpuMemory => Owned(size(f.adapters.npu_bytes?)),
            Column::Time if exact => Owned(format!("{} × 100 ns", p.cpu_ticks)),
            Column::Time => Owned(format!(
                "{:02}:{:02}:{:02}",
                time / 3600,
                time / 60 % 60,
                time % 60
            )),
            Column::Started => Owned(p.key.start_seconds()?.to_string()),
            Column::Threads => Owned(p.threads.to_string()),
            Column::Handles => Owned(p.handles.to_string()),
            Column::ReadRate => Owned(format!("{}/s", size(self.read_rate?))),
            Column::WriteRate => Owned(format!("{}/s", size(self.write_rate?))),
            Column::IoRate => Owned(format!("{}/s", size(self.io_rate()?))),
            Column::Read => Owned(size(p.read)),
            Column::Written => Owned(size(p.written)),
            Column::Priority => Owned(p.priority.to_string()),
            Column::Class => Borrowed(f.class?.label()),
            Column::Architecture => Borrowed(f.arch?),
            Column::Elevated => Borrowed(if f.elevated? { "Yes" } else { "No" }),
            Column::Efficiency => Borrowed(if f.efficiency? { "On" } else { "Off" }),
            Column::Image => Borrowed(f.image?.label()),
        })
    }
}

/// Fixed-height native rows. The 8-row margin allows fast scrolling while
/// retaining an absolute cap on per-process enrichment.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Viewport {
    pub first: usize,
    pub count: usize,
}
impl Viewport {
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn at(offset: f64, height: f64, line: f64) -> Self {
        if !line.is_finite() || line <= 0. || !offset.is_finite() || !height.is_finite() {
            return Self::default();
        }
        Self {
            first: (offset.max(0.) / line).floor() as usize,
            count: (height / line).ceil().clamp(1., 224.) as usize,
        }
    }
    #[must_use]
    pub fn buffered(self) -> std::ops::Range<usize> {
        self.first.saturating_sub(8)
            ..self
                .first
                .saturating_add(self.count.max(1))
                .saturating_add(8)
    }
    #[must_use]
    pub fn ensure(self, index: usize) -> usize {
        if index < self.first {
            index
        } else if index >= self.first.saturating_add(self.count) {
            index.saturating_add(1).saturating_sub(self.count.max(1))
        } else {
            self.first
        }
    }
}
