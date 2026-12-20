//! Windows process capture. Buffer handling ported from htop-win e145cb7
//! (MIT, see wfdiag-process-core/LICENSE-htop-win). No WMI or PDH query per PID.
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use wfdiag_process_core::{Capture, Inventory, Sample, windows_records};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetActiveProcessorCount, GetActiveProcessorGroupCount};

const MAX_BYTES: usize = 128 * 1024 * 1024;
thread_local! {
    static BUFFER: std::cell::RefCell<Vec<u64>> = std::cell::RefCell::new(vec![0;256*1024/8]);
}

/// Uses the native ABI shared by the two shipped 64-bit architectures.
pub(super) fn enumerate(previous: &Inventory, out: &mut Vec<Sample>) -> Result<(), String> {
    read_raw(|slice, base| windows_records::decode(slice, base, previous, out))
}

pub(super) fn read_raw<T>(
    decode: impl FnOnce(&[u8], u64) -> Result<T, &'static str>,
) -> Result<T, String> {
    if usize::BITS != 64 {
        return Err("Unsupported process record layout.".into());
    }
    BUFFER.with(|buf| {
        let mut words = buf.borrow_mut();
        for _ in 0..8 {
            let mut returned = 0u32;
            let bytes = std::mem::size_of_val(words.as_slice());
            // SAFETY: initialized aligned storage is valid for the supplied
            // byte count. No pointer into it survives the synchronous decode.
            let status = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    words.as_mut_ptr().cast(),
                    u32::try_from(bytes).map_err(|_| "Inventory buffer is too large.")?,
                    &raw mut returned,
                )
            };
            let used = returned as usize;
            if status.is_ok() {
                if used == 0 || used > bytes {
                    return Err("Windows reported an invalid inventory length.".into());
                }
                // SAFETY: the previous check bounds this byte view by the
                // initialized length. The decoder bounds every nested offset.
                let slice =
                    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), used) };
                return decode(slice, words.as_ptr() as u64).map_err(str::to_string);
            }
            if status.0.cast_unsigned() != 0xc000_0004 {
                return Err(format!(
                    "Windows could not read the process list ({:#X}).",
                    status.0
                ));
            }
            let next = used.saturating_add(65536).max(bytes.saturating_mul(2));
            if next > MAX_BYTES {
                break;
            }
            let count = next.div_ceil(8);
            let extra = count - words.len();
            words
                .try_reserve_exact(extra)
                .map_err(|_| "Process inventory allocation failed.")?;
            words.resize(count, 0);
        }
        Err("Windows could not return a complete process list.".into())
    })
}

pub(super) fn processors() -> u32 {
    // SAFETY: both APIs only query the active scheduler topology.
    unsafe {
        (0..GetActiveProcessorGroupCount())
            .map(|group| GetActiveProcessorCount(group))
            .sum()
    }
}
pub(super) fn collect(
    start: Instant,
    before: &Inventory,
    buffer: &mut Capture,
) -> Result<(), String> {
    enumerate(before, &mut buffer.samples)?;
    buffer.monotonic = start.elapsed();
    buffer.at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    buffer.processors = processors();
    let mut mem = MEMORYSTATUSEX {
        dwLength: u32::try_from(size_of::<MEMORYSTATUSEX>()).unwrap_or_default(),
        ..Default::default()
    };
    // SAFETY: the structure and size refer to the same initialized memory.
    buffer.memory = if unsafe { GlobalMemoryStatusEx(&raw mut mem) }.is_ok() {
        mem.ullTotalPhys
    } else {
        0
    };
    Ok(())
}
