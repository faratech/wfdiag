//! Progress is a liveness signal, never an image-health verdict. Only the
//! fixed read-only DISM scan can use this budget. Repairs have no access.
use super::DEFAULT_COMMAND_TIMEOUT;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

/// Never grant unbounded time, even if a meter advances continuously.
pub const IMAGE_SCAN_LIMIT: Duration = Duration::from_mins(15);

/// DISM can paint a percentage repeatedly on a single line using carriage
/// returns. Parse only complete, bounded bracketed meters, in tenths of a
/// percent. The ASCII subset also works on UTF-16LE with NULs removed.
fn meter(bytes: &[u8]) -> Option<u16> {
    let ascii: Vec<_> = bytes.iter().copied().filter(|b| *b != 0).collect();
    ascii
        .split(|b| *b == b'[')
        .skip(1)
        .filter_map(|line| {
            let end = line.iter().position(|b| *b == b']')?;
            let value = std::str::from_utf8(&line[..end])
                .ok()?
                .trim_matches(['=', ' '])
                .strip_suffix('%')?;
            let (whole, fraction) = value.split_once(['.', ',']).unwrap_or((value, "0"));
            if whole.len() > 3
                || !whole.bytes().all(|b| b.is_ascii_digit())
                || fraction.len() != 1
                || !fraction.as_bytes()[0].is_ascii_digit()
            {
                return None;
            }
            let amount = whole.parse::<u16>().ok()? * 10 + u16::from(fraction.as_bytes()[0] - b'0');
            (amount <= 1000).then_some(amount)
        })
        .max()
}

struct Progress {
    maximum: u16,
    last_advance: Instant,
}

impl Progress {
    fn record(&mut self, amount: u16, now: Instant) -> bool {
        if amount <= self.maximum || amount > 1000 {
            return false;
        }
        self.maximum = amount;
        self.last_advance = now;
        true
    }

    fn stalled(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_advance) >= DEFAULT_COMMAND_TIMEOUT
    }
}

pub(super) struct ImageScan<'a> {
    pub permitted: &'a dyn Fn() -> bool,
    pub report: &'a mut dyn FnMut(u16),
}

pub(super) struct MeterReader {
    reader: Option<File>,
    progress: Progress,
    next: Instant,
}

impl MeterReader {
    pub fn new(reader: Option<File>, started: Instant) -> Self {
        Self {
            reader,
            progress: Progress {
                maximum: 0,
                last_advance: started,
            },
            next: started,
        }
    }

    /// Use an independent read handle. Never seek on the child's write
    /// handle. A missing or unparseable meter gets the original timeout.
    pub fn stalled(&mut self, now: Instant, report: &mut dyn FnMut(u16)) -> bool {
        if now >= self.next {
            self.next = now + Duration::from_secs(1);
            if let Some(value) = self.reader.as_mut().and_then(read_tail)
                && self.progress.record(value, now)
            {
                report(value);
            }
        }
        self.progress.stalled(now)
    }
}

fn read_tail(file: &mut File) -> Option<u16> {
    let mut buf = [0; 8192];
    let length = file.metadata().ok()?.len();
    let offset = length.saturating_sub(buf.len() as u64);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let read = file.read(&mut buf).ok()?;
    meter(&buf[..read])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_dism_progress_can_extend_the_stall_budget() {
        assert_eq!(meter(b"\r[== 9.0%   ]\r[=== 10.6%   ]\r[== 20."), Some(106));
        assert_eq!(meter(b"[===100.0%===]"), Some(1000));
        let wide = "[=15,9%  ]"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(meter(&wide), Some(159));
        for text in [
            "42%",
            "[timed out]",
            "[200.0%]",
            "[-7%]",
            "[3.14%]",
            "[50%",
            "[9.%]",
            "[=files 30%]",
        ] {
            assert_eq!(meter(text.as_bytes()), None, "{text}");
        }
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut meter = Progress {
            maximum: 0,
            last_advance: start,
        };
        assert!(meter.stalled(at(300)));
        assert!(meter.record(102, at(296)));
        assert!(!meter.stalled(at(301)));
        assert!(!meter.record(102, at(590)));
        assert!(!meter.record(99, at(593)));
        assert!(meter.stalled(at(596)));
        assert_eq!(IMAGE_SCAN_LIMIT.as_secs(), 900);
    }

    #[test]
    fn an_unavailable_meter_keeps_the_normal_bound_and_never_fakes_progress() {
        let start = Instant::now();
        let mut reader = MeterReader::new(None, start);
        assert!(!reader.stalled(start + Duration::from_secs(299), &mut |_| panic!()));
        assert!(reader.stalled(start + Duration::from_secs(300), &mut |_| panic!()));
    }
}
