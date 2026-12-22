//! Bounded decoder of the shared Windows x64 and ARM64 process layout.
//! Based on the htop-win process iterator, MIT (LICENSE-htop-win).
//! Operate only on returned bytes and never dereference an embedded pointer.
use crate::{Inventory, Key, Name, Sample, State};

const HEADER: usize = 256;
const THREAD: usize = 80;
const INVALID: &str = "Incomplete Windows process inventory";

fn word<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N], &'static str> {
    b.get(at..at + N)
        .and_then(|s| s.try_into().ok())
        .ok_or(INVALID)
}
fn u32_at(b: &[u8], at: usize) -> Result<u32, &'static str> {
    Ok(u32::from_le_bytes(word(b, at)?))
}
fn u64_at(b: &[u8], at: usize) -> Result<u64, &'static str> {
    Ok(u64::from_le_bytes(word(b, at)?))
}
fn nonnegative(b: &[u8], at: usize) -> Result<u64, &'static str> {
    u64::try_from(i64::from_le_bytes(word(b, at)?)).map_err(|_| INVALID)
}
fn process_name(b: &[u8], base: u64, key: Key, previous: &Inventory) -> Result<Name, &'static str> {
    let len = usize::from(u16::from_le_bytes(word(b, 56)?));
    if len == 0 {
        return Ok(Name::new(match key.pid {
            0 => "System Idle Process",
            4 => "System",
            _ => "Unnamed process",
        }));
    }
    let max = usize::from(u16::from_le_bytes(word(b, 58)?));
    let address = u64_at(b, 64)?;
    let index = address
        .checked_sub(base)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(INVALID)?;
    if address == 0
        || len > max
        || !index.is_multiple_of(2)
        || !len.is_multiple_of(2)
        || index < HEADER
    {
        return Err(INVALID);
    }
    let raw = b
        .get(index..index.checked_add(len).ok_or(INVALID)?)
        .ok_or(INVALID)?;
    let units = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]));
    if let Some(old) = previous.get(key)
        && old.sample.name.text.encode_utf16().eq(units.clone())
    {
        return Ok(old.sample.name.clone());
    }
    let mut value = String::with_capacity(len / 2);
    for c in char::decode_utf16(units) {
        let ch = c.unwrap_or(char::REPLACEMENT_CHARACTER);
        value.push(if ch.is_control() { ' ' } else { ch });
    }
    Ok(Name::new(&value))
}
/// Read-only view into the single initialized native buffer. Filtering
/// by lifetime can skip UTF-16 decoding and unrelated thread arrays.
struct Record<'a> {
    bytes: &'a [u8],
    base: u64,
    key: Key,
    threads: u32,
    end: usize,
}
/// One process's state for a suspend or resume review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub state: State,
    /// How many threads are suspended, whatever `state` says. A new thread in a
    /// suspended process makes it read as waiting or running while its own
    /// threads are still frozen.
    pub frozen_threads: usize,
}
impl Reading {
    /// Nothing in the process is suspended.
    #[must_use]
    pub const fn runs_freely(self) -> bool {
        self.frozen_threads == 0
            && matches!(self.state, State::Running | State::IoWait | State::Waiting)
    }
}
impl Record<'_> {
    fn reading(&self) -> Reading {
        Reading {
            state: self.state(),
            frozen_threads: self
                .threads()
                .filter(|(state, reason)| State::thread_suspended(*state, *reason))
                .count(),
        }
    }
    fn state(&self) -> State {
        State::threads(self.threads, self.threads())
    }
    fn threads(&self) -> impl Iterator<Item = (u32, u32)> {
        self.bytes[HEADER..self.end]
            .as_chunks::<THREAD>()
            .0
            .iter()
            .map(|t| {
                // Each chunk is exactly one complete 80-byte thread record.
                let field = |i: usize| u32::from_le_bytes([t[i], t[i + 1], t[i + 2], t[i + 3]]);
                (field(68), field(72))
            })
    }
}
fn walk(
    mut bytes: &[u8],
    mut base: u64,
    mut visit: impl FnMut(Record<'_>) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    loop {
        let next = u32_at(bytes, 0)? as usize;
        let end = if next == 0 { bytes.len() } else { next };
        if end < HEADER || !next.is_multiple_of(8) {
            return Err(INVALID);
        }
        let record = bytes.get(..end).ok_or(INVALID)?;
        let threads = u32_at(record, 4)?;
        let length = (threads as usize)
            .checked_mul(THREAD)
            .and_then(|n| n.checked_add(HEADER))
            .ok_or(INVALID)?;
        if length > record.len() {
            return Err(INVALID);
        }
        let key = Key {
            pid: u32::try_from(u64_at(record, 80)?).map_err(|_| INVALID)?,
            created: i64::from_le_bytes(word(record, 32)?).max(0),
        };
        visit(Record {
            bytes: record,
            base,
            key,
            threads,
            end: length,
        })?;
        if next == 0 {
            return Ok(());
        }
        base = base.checked_add(next as u64).ok_or(INVALID)?;
        bytes = &bytes[next..];
    }
}

/// Observe only the verified target's threads during a fresh action
/// check. No names, rows, or heap storage are built for other processes.
///
/// # Errors
/// Any malformed record invalidates the observation.
pub fn state(bytes: &[u8], key: Key) -> Result<Option<Reading>, &'static str> {
    if !key.known() {
        return Ok(None);
    }
    let mut found = None;
    walk(bytes, 0, |record| {
        if record.key == key {
            if found.is_some() {
                return Err(INVALID);
            }
            found = Some(record.reading());
        }
        Ok(())
    })?;
    Ok(found)
}

/// Read one state per lifetime for a batch preview. Never reused to apply.
///
/// # Errors
/// Reject malformed records and ambiguous identities.
pub fn states(bytes: &[u8]) -> Result<std::collections::HashMap<Key, Reading>, &'static str> {
    let mut values = std::collections::HashMap::new();
    walk(bytes, 0, |record| {
        if record.key.known() && values.insert(record.key, record.reading()).is_some() {
            return Err(INVALID);
        }
        Ok(())
    })?;
    Ok(values)
}

/// Decode only a complete enumeration from a single system query.
/// Input addresses are interpreted as offsets into that exact buffer.
///
/// # Errors
/// A bad offset, name or record rejects the entire frame.
pub fn decode(
    bytes: &[u8],
    base: u64,
    previous: &Inventory,
    out: &mut Vec<Sample>,
) -> Result<(), &'static str> {
    out.clear();
    walk(bytes, base, |item| {
        let Record {
            bytes: record,
            base,
            key,
            threads,
            ..
        } = item;
        let working_set = u64_at(record, 144)?;
        let Reading {
            state,
            frozen_threads,
        } = item.reading();
        out.push(Sample {
            key,
            name: process_name(record, base, key, previous)?,
            parent: u32::try_from(u64_at(record, 88)?).map_err(|_| INVALID)?,
            session: u32_at(record, 100)?,
            priority: i32::from_le_bytes(word(record, 72)?),
            state,
            frozen_threads,
            threads,
            handles: u32_at(record, 96)?,
            cpu_ticks: nonnegative(record, 40)?.saturating_add(nonnegative(record, 48)?),
            private_set: nonnegative(record, 8).ok().filter(|&n| n <= working_set),
            working_set,
            virtual_bytes: u64_at(record, 120)?,
            read: nonnegative(record, 232)?,
            written: nonnegative(record, 240)?,
        });
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame() -> Vec<u8> {
        let mut b = vec![0; 352];
        for (at, v) in [(4, 1u32), (80, 27), (HEADER + 68, 5), (HEADER + 72, 9)] {
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (at, v) in [
            (8, 120u64),
            (32, 100),
            (64, 4096 + 336),
            (120, 1 << 30),
            (144, 1024),
            (232, 31),
            (240, 177),
        ] {
            b[at..at + 8].copy_from_slice(&v.to_le_bytes());
        }
        b[56..60].copy_from_slice(&[4, 0, 6, 0]);
        b[336..340].copy_from_slice(&[65, 0, 66, 0]);
        b
    }
    #[test]
    fn offsets_private_working_set_and_virtual_reservations_are_distinct() {
        let mut out = vec![];
        decode(&frame(), 4096, &Inventory::default(), &mut out).unwrap();
        let r = &out[0];
        assert_eq!(r.name.text.as_ref(), "AB");
        assert_eq!(r.virtual_bytes, 1 << 30);
        assert_eq!((r.private_set, r.working_set), (Some(120), 1024));
        assert_eq!((r.state, r.read, r.written), (State::IoWait, 31, 177));
    }
    #[test]
    fn action_queries_are_lifetime_scoped_and_reject_truncation() {
        let mut batch = frame();
        batch[..4].copy_from_slice(&352u32.to_le_bytes());
        batch.extend(frame());
        let id = Key {
            pid: 27,
            created: 100,
        };
        assert!(states(&batch).is_err());
        assert!(state(&batch, id).is_err());
        batch[352 + 80..352 + 84].copy_from_slice(&28u32.to_le_bytes());
        batch[352 + HEADER + 72..352 + HEADER + 76].copy_from_slice(&5u32.to_le_bytes());
        let last = Key {
            pid: 28,
            created: 100,
        };
        let both = states(&batch).unwrap();
        assert_eq!(both.get(&id).map(|r| r.state), Some(State::IoWait));
        assert_eq!(
            state(&batch, last).unwrap().map(|r| r.state),
            Some(State::Suspended)
        );
        assert_eq!(
            state(
                &batch,
                Key {
                    created: 101,
                    ..last
                }
            )
            .unwrap(),
            None
        );
        assert!(state(&batch[..670], id).is_err());
    }
    #[test]
    fn truncated_walk_and_bad_name_are_rejected() {
        let bad = |v: &[u8]| decode(v, 4096, &Inventory::default(), &mut vec![]).is_err();
        for i in 0..340 {
            assert!(bad(&frame()[..i]));
        }
        for (pos, val) in [
            (0, 1u64),
            (0, 352),
            (4, 50),
            (64, 0),
            (64, 4559),
            (64, u64::MAX),
            (56, 3),
            (240, u64::MAX),
        ] {
            let mut b = frame();
            b[pos..pos + 8].copy_from_slice(&val.to_le_bytes());
            assert!(bad(&b));
        }
    }
}

#[cfg(test)]
mod reading_tests {
    use super::*;

    #[test]
    fn a_new_thread_does_not_hide_the_frozen_ones() {
        let key = Key { pid: 9, created: 7 };
        let read = |threads: &[(u32, u32)]| {
            let mut raw = vec![0_u8; HEADER + threads.len() * THREAD];
            let count = u32::try_from(threads.len()).unwrap();
            raw[4..8].copy_from_slice(&count.to_le_bytes());
            raw[32..40].copy_from_slice(&key.created.to_le_bytes());
            raw[80..88].copy_from_slice(&u64::from(key.pid).to_le_bytes());
            for (index, (state, reason)) in threads.iter().enumerate() {
                let at = HEADER + index * THREAD;
                raw[at + 68..at + 72].copy_from_slice(&state.to_le_bytes());
                raw[at + 72..at + 76].copy_from_slice(&reason.to_le_bytes());
            }
            let one = state(&raw, key).unwrap().unwrap();
            assert_eq!(states(&raw).unwrap()[&key], one);
            one
        };
        assert_eq!(read(&[(5, 5), (5, 5)]).state, State::Suspended);
        for added in [(5, 6), (1, 0), (5, 9)] {
            let mixed = read(&[(5, 5), (5, 5), added]);
            assert_ne!(mixed.state, State::Suspended);
            assert!(
                mixed.frozen_threads > 0 && !mixed.runs_freely(),
                "{mixed:?}"
            );
        }
        assert!(read(&[(5, 6), (5, 13)]).runs_freely());
        assert!(!read(&[(4, 0)]).runs_freely());
    }
}
