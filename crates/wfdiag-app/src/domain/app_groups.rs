//! The processes using the most right now.
//!
//! The Performance page's "Using the most right now" card lists the busiest
//! processes. A row carries its image name, not a verified location, so
//! nothing is pooled or renamed by name: a look-alike `svchost.exe` from
//! another folder stays its own row, with its own share, instead of
//! disappearing into a trusted group (CLAUDE.md: never combine unknown
//! locations by name). The System Idle Process (PID 0) measures idle time,
//! not work, and is left out. Only names are shown; controls still target
//! one verified lifetime.

use super::processes::core::{Key, Row};
use std::sync::Arc;

/// One busy process lifetime.
#[derive(Clone, Debug, PartialEq)]
pub struct Busy {
    /// The lifetime, for the inspector.
    pub key: Key,
    /// The image name as Windows reports it.
    pub name: Arc<str>,
    /// Processor share, when measured.
    pub cpu: Option<f32>,
    /// Working set in bytes.
    pub memory: u64,
}

/// The `count` busiest processes, by processor share and then memory.
#[must_use]
pub fn busiest<'a>(rows: impl IntoIterator<Item = &'a Row>, count: usize) -> Vec<Busy> {
    let mut busy: Vec<Busy> = rows
        .into_iter()
        .filter(|row| row.sample.key.pid != 0)
        .map(|row| Busy {
            key: row.sample.key,
            name: Arc::clone(&row.sample.name.text),
            cpu: row.cpu,
            memory: row.sample.working_set,
        })
        .collect();
    busy.sort_by(|a, b| {
        b.cpu
            .unwrap_or(0.)
            .total_cmp(&a.cpu.unwrap_or(0.))
            .then(b.memory.cmp(&a.memory))
    });
    busy.truncate(count);
    busy
}

#[cfg(test)]
mod tests {
    use super::super::processes::core::{Key, Name, Sample};
    use super::*;

    fn row(pid: u32, name: &str, cpu: f32, memory: u64) -> Row {
        Row {
            sample: Sample {
                key: Key { pid, created: 1 },
                name: Name::new(name),
                working_set: memory,
                ..Sample::default()
            },
            cpu: Some(cpu),
            ..Row::default()
        }
    }

    #[test]
    fn the_busiest_processes_stay_separate_and_idle_time_is_not_work() {
        let rows = [
            row(0, "System Idle Process", 97.0, 0),
            row(10, "svchost.exe", 1.0, 100),
            // A look-alike from another folder: same name, never pooled.
            row(11, "svchost.exe", 40.0, 100),
            row(12, "chrome.exe", 4.0, 700),
            row(13, "chrome.exe", 4.0, 300),
        ];
        let busy = busiest(rows.iter(), 3);
        assert_eq!(busy.len(), 3);
        assert_eq!(busy[0].key.pid, 11);
        assert_eq!(busy[0].cpu, Some(40.0));
        // Equal processor share: more memory first.
        assert_eq!((busy[1].key.pid, busy[2].key.pid), (12, 13));
        assert!(busy.iter().all(|b| b.key.pid != 0));
    }
}
