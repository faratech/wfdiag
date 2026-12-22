//! Fixed process lifetime and monotonic counter semantics. Based on the
//! htop-win native iterator and fused rate update (MIT, LICENSE-htop-win).
use crate::Facts;
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

/// A positive Windows creation time is mandatory for following a process.
/// No fallback from Windows' 100 ns ticks to Unix seconds is permitted.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct Key {
    pub pid: u32,
    pub created: i64,
}
impl Key {
    #[must_use]
    pub const fn known(self) -> bool {
        self.pid > 0 && self.created > 0
    }
    #[must_use]
    pub fn start_seconds(self) -> Option<i64> {
        self.created
            .checked_sub(116_444_736_000_000_000)
            .filter(|v| *v >= 0)
            .map(|v| v / 10_000_000)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum State {
    Running,
    Waiting,
    IoWait,
    Suspended,
    Exiting,
    #[default]
    Unknown,
}
impl State {
    pub const ALL: [Self; 6] = [
        Self::Running,
        Self::Waiting,
        Self::IoWait,
        Self::Suspended,
        Self::Exiting,
        Self::Unknown,
    ];
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::IoWait => "I/O wait",
            Self::Suspended => "Suspended",
            Self::Exiting => "Exiting",
            Self::Unknown => "Unknown",
        }
    }
    /// Whether one thread's state and wait reason mean it is suspended.
    #[must_use]
    pub const fn thread_suspended(state: u32, reason: u32) -> bool {
        state == 5 && matches!(reason, 5 | 12)
    }
    /// Running or ready beats a page wait. Suspension requires every live
    /// thread. Windows also lists threads that have ended but are still
    /// referenced (state 4) and threads not yet started (state 0); neither says
    /// anything about suspension, so a suspended process with one of them
    /// still reads as suspended.
    pub fn threads(expected: u32, observations: impl IntoIterator<Item = (u32, u32)>) -> Self {
        let mut count = 0_u32;
        let mut live = 0_u32;
        let mut terminated = 0_u32;
        let mut runnable = false;
        let mut paging = false;
        let mut suspended = true;
        let mut supported = true;
        for (state, reason) in observations {
            count = count.saturating_add(1);
            runnable |= matches!(state, 1..=3 | 7);
            paging |= state == 5 && matches!(reason, 2 | 9);
            match state {
                4 => terminated = terminated.saturating_add(1),
                0 => {}
                _ => {
                    live = live.saturating_add(1);
                    suspended &= Self::thread_suspended(state, reason);
                }
            }
            supported &= state <= 9;
        }
        if count != expected || !supported {
            Self::Unknown
        } else if count == 0 || terminated == count {
            Self::Exiting
        } else if live == 0 {
            Self::Unknown
        } else if runnable {
            Self::Running
        } else if suspended {
            Self::Suspended
        } else if paging {
            Self::IoWait
        } else {
            Self::Waiting
        }
    }
}

/// Two shared strings per lifetime. The usual all-lowercase case shares one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Name {
    pub text: Arc<str>,
    pub folded: Arc<str>,
}
impl Name {
    #[must_use]
    pub fn new(s: &str) -> Self {
        let text = Arc::<str>::from(s);
        let folded = if s.is_ascii() && !s.as_bytes().iter().any(u8::is_ascii_uppercase) {
            Arc::clone(&text)
        } else {
            Arc::from(s.to_lowercase())
        };
        Self { text, folded }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub key: Key,
    pub parent: u32,
    pub session: u32,
    pub name: Name,
    pub state: State,
    /// Some thread is suspended, whatever `state` says.
    pub frozen_threads: usize,
    pub working_set: u64,
    pub private_set: Option<u64>,
    pub virtual_bytes: u64,
    pub cpu_ticks: u64,
    pub read: u64,
    pub written: u64,
    pub threads: u32,
    pub handles: u32,
    pub priority: i32,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// A compact presentation token. Identity checks must always use Key.
    /// No string allocation or lossy hashing when the visible order changes.
    pub token: u64,
    pub sample: Sample,
    pub cpu: Option<f32>,
    pub memory: Option<f32>,
    pub read_rate: Option<u64>,
    pub write_rate: Option<u64>,
    pub facts: Facts,
}
impl Row {
    #[must_use]
    pub fn io_rate(&self) -> Option<u64> {
        self.read_rate?.checked_add(self.write_rate?)
    }
}
/// The native adapter uses the same scratch vector for the next capture.
#[derive(Debug, Default)]
pub struct Capture {
    pub at_ms: i64,
    pub monotonic: Duration,
    pub processors: u32,
    pub memory: u64,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Default, Clone)]
pub struct Inventory {
    pub serial: u64,
    pub at_ms: i64,
    pub monotonic: Duration,
    pub processors: u32,
    pub memory: u64,
    pub rows: Vec<Row>,
    index: HashMap<u32, usize>,
    parents: Vec<Option<usize>>,
    scratch: TreeScratch,
}
#[derive(Debug, Default, Clone)]
struct TreeScratch {
    colors: Vec<u8>,
    path: Vec<usize>,
}
#[must_use]
pub fn per_second(now: u64, before: u64, elapsed: Duration) -> Option<u64> {
    let n = u128::from(now.checked_sub(before)?) * 1_000_000_000;
    u64::try_from(n.checked_div(elapsed.as_nanos())?).ok()
}
impl Inventory {
    /// Capture ordering is authoritative only within this exact frame.
    #[must_use]
    pub fn index(&self, key: Key) -> Option<usize> {
        if !key.known() {
            return None;
        }
        let i = *self.index.get(&key.pid)?;
        (self.rows.get(i)?.sample.key == key).then_some(i)
    }
    #[must_use]
    pub fn get(&self, key: Key) -> Option<&Row> {
        self.rows.get(self.index(key)?)
    }
    #[must_use]
    pub fn parent(&self, index: usize) -> Option<usize> {
        self.parents.get(index).copied().flatten()
    }

    /// Build in reusable storage. Never commit a failed read as a new list.
    /// A duplicate PID invalidates the entire observation.
    ///
    /// # Errors
    /// Inconsistent captures are rejected before replacing the published list.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    pub fn rebuild(
        &mut self,
        input: &mut Capture,
        before: &Self,
        gap: bool,
    ) -> Result<(), &'static str> {
        if input.samples.is_empty() {
            return Err("Windows returned no process records.");
        }
        self.serial = before
            .serial
            .checked_add(1)
            .ok_or("Process capture counter exhausted.")?;
        self.at_ms = input.at_ms;
        self.monotonic = input.monotonic;
        self.processors = input.processors;
        self.memory = input.memory;
        self.rows.clear();
        self.index.clear();
        self.rows.reserve(input.samples.len());
        self.index.reserve(input.samples.len());
        let dt = input
            .monotonic
            .checked_sub(before.monotonic)
            .filter(|d| !gap && !d.is_zero() && *d <= Duration::from_secs(10));
        for sample in input.samples.drain(..) {
            let key = sample.key;
            if self.index.insert(key.pid, self.rows.len()).is_some() {
                return Err("Duplicate process identifier in the capture.");
            }
            let old = before.get(key);
            let pair = old.zip(dt);
            let cpu = pair.and_then(|(p, d)| {
                if input.processors == 0 || input.processors != before.processors {
                    return None;
                }
                let ticks = sample.cpu_ticks.checked_sub(p.sample.cpu_ticks)?;
                let capacity = d.as_secs_f64() * 10_000_000. * f64::from(input.processors);
                Some((ticks as f64 * 100. / capacity).clamp(0., 100.) as f32)
            });
            let read_rate = pair.and_then(|(p, d)| per_second(sample.read, p.sample.read, d));
            let write_rate =
                pair.and_then(|(p, d)| per_second(sample.written, p.sample.written, d));
            let memory = (input.memory > 0 && sample.working_set <= input.memory)
                .then(|| (sample.working_set as f64 * 100. / input.memory as f64) as f32);
            let token = if let Some(r) = old {
                r.token
            } else {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                    .map_err(|_| "Process row counter exhausted.")?
            };
            self.rows.push(Row {
                token,
                sample,
                cpu,
                memory,
                read_rate,
                write_rate,
                facts: Facts::default(),
            });
        }
        self.link_parents();
        Ok(())
    }

    // Adapted from htop-win's validated_parents. Equal timestamps can form
    // cycles. Disconnect every member of a cycle rather than choose an owner.
    fn link_parents(&mut self) {
        self.parents.clear();
        self.parents.extend(self.rows.iter().map(|r| {
            let s = &r.sample;
            if !s.key.known() || s.parent == 0 || s.parent == s.key.pid {
                return None;
            }
            let p = *self.index.get(&s.parent)?;
            let candidate = self.rows[p].sample.key;
            (candidate.known() && candidate.created <= s.key.created).then_some(p)
        }));
        let TreeScratch { colors, path } = &mut self.scratch;
        colors.resize(self.rows.len(), 0);
        for i in 0..self.rows.len() {
            if colors[i] != 0 {
                continue;
            }
            let mut at = Some(i);
            while let Some(j) = at {
                match colors[j] {
                    0 => {
                        colors[j] = 1;
                        path.push(j);
                        at = self.parents[j];
                    }
                    1 => {
                        let mut cycle = Some(j);
                        while let Some(k) = cycle {
                            cycle = self.parents[k].take();
                        }
                        break;
                    }
                    _ => break,
                }
            }
            for n in path.drain(..) {
                colors[n] = 2;
            }
        }
        colors.clear();
    }
    /// Descendants come from the full capture, even below a collapsed node.
    /// Emit children first and deduplicate overlapping roots by lifetime.
    #[must_use]
    pub fn descendants(&self, roots: &[Key]) -> Vec<Key> {
        let mut children = vec![Vec::new(); self.rows.len()];
        for (i, p) in self.parents.iter().enumerate() {
            if let Some(p) = p {
                children[*p].push(i);
            }
        }
        let mut stack: Vec<_> = roots
            .iter()
            .filter_map(|&k| self.index(k).map(|i| (i, false)))
            .collect();
        let mut seen = HashSet::new();
        let mut post = Vec::new();
        while let Some((i, visited)) = stack.pop() {
            if visited {
                post.push(self.rows[i].sample.key);
            } else if seen.insert(i) {
                stack.push((i, true));
                stack.extend(children[i].iter().map(|&j| (j, false)));
            }
        }
        post
    }
}
