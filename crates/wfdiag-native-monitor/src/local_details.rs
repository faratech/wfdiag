//! Explicit, local-only inspection of a single interactive process. This path
//! has no connection to the inventory cache, action executor, or report APIs.
use crate::verified::Verified;
use std::mem::{offset_of, size_of};
use wfdiag_process_core::{Access, Disclosure, Key, PrivateField};
use windows::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
    ProcessWow64Information,
};
use windows::Win32::Foundation::UNICODE_STRING;
use windows::Win32::System::{Diagnostics::Debug::ReadProcessMemory, Threading as t};
use zeroize::Zeroizing;

const DENIED: &str =
    "Only your own interactive applications in this Windows session can be inspected.";
const UNAVAILABLE: &str = "The process exited, changed, or did not supply a complete reading.";
const LIMIT: usize = 131_072;

pub(super) fn reveal(key: Key, field: PrivateField) -> Result<Disclosure, &'static str> {
    // Check with query-only access first. Never request read access for
    // another user, for a protected process or for an unsupported layout.
    let initial = Verified::open(key, t::PROCESS_SYNCHRONIZE).map_err(|_| DENIED)?;
    if initial.access() != Access::Owned || !initial.live() {
        return Err(DENIED);
    }
    let result = match field {
        PrivateField::CommandLine => command_line(&initial, key),
        PrivateField::Environment => {
            let arch = initial.architecture().ok_or(UNAVAILABLE)?;
            let owned = Verified::open(key, t::PROCESS_VM_READ | t::PROCESS_SYNCHRONIZE)
                .map_err(|_| DENIED)?;
            if owned.access() != Access::Owned || !owned.live() {
                return Err(DENIED);
            }
            environment(&owned, key, arch == "x86")
        }
    };
    if !initial.live() || initial.access() != Access::Owned {
        return Err(UNAVAILABLE);
    }
    result.ok_or(UNAVAILABLE)
}

/// Based on htop-win's length-negotiated command-line query. Validate the
/// returned string against the actual initialized byte count before decoding.
fn command_line(p: &Verified, key: Key) -> Option<Disclosure> {
    let mut buf = Zeroizing::new(vec![0u64; 64]);
    for _ in 0..3 {
        let mut returned = 0u32;
        let bytes = u32::try_from(buf.len() * 8).ok()?;
        // SAFETY: the aligned, initialized buffer has exactly bytes bytes.
        let status = unsafe {
            NtQueryInformationProcess(
                p.handle(),
                ProcessCommandLineInformation,
                buf.as_mut_ptr().cast(),
                bytes,
                &raw mut returned,
            )
        };
        if status.is_ok() {
            if returned > bytes || (returned as usize) < size_of::<UNICODE_STRING>() {
                return None;
            }
            // SAFETY: a complete aligned UNICODE_STRING header is present.
            let text = unsafe { &*buf.as_ptr().cast::<UNICODE_STRING>() };
            let len = usize::from(text.Length);
            let offset = (text.Buffer.0 as usize).checked_sub(buf.as_ptr() as usize)?;
            if len == 0
                || len % 2 != 0
                || text.MaximumLength < text.Length
                || offset % 2 != 0
                || offset < size_of::<UNICODE_STRING>()
                || offset.checked_add(len)? > returned as usize
            {
                return None;
            }
            // SAFETY: range and alignment were checked, use buffer provenance.
            let wide = unsafe {
                std::slice::from_raw_parts(buf.as_ptr().byte_add(offset).cast::<u16>(), len / 2)
            };
            let line = Zeroizing::new(String::from_utf16(wide).ok()?);
            return Some(Disclosure {
                key,
                field: PrivateField::CommandLine,
                fields: vec![(Zeroizing::new("Command line".into()), line)],
            });
        }
        if !matches!(status.0.cast_unsigned(), 0xc000_0004 | 0xc000_0023)
            || returned <= bytes
            || returned > 131_072
        {
            return None;
        }
        buf = Zeroizing::new(vec![0u64; (returned as usize).div_ceil(8)]);
    }
    None
}

/// Read the environment associated with this exact process. The two supported
/// layouts are native 64-bit and x86 under WOW64. Unexpected data fails closed.
/// Neither addresses nor arbitrary ranges are accepted from callers.
fn environment(p: &Verified, key: Key, x86: bool) -> Option<Disclosure> {
    let pointer = |address: usize| -> Option<usize> {
        let mut field = [0u8; size_of::<usize>()];
        let width = if x86 { 4 } else { size_of::<usize>() };
        if address < 65536 || !address.is_multiple_of(width) {
            return None;
        }
        let mut got = 0;
        // SAFETY: exact pointer-sized destination; Windows validates the
        // source in the verified process. No local dereference of that address.
        unsafe {
            ReadProcessMemory(
                p.handle(),
                address as *const _,
                field.as_mut_ptr().cast(),
                width,
                Some(&raw mut got),
            )
        }
        .ok()?;
        (got == width)
            .then(|| usize::from_le_bytes(field))
            .filter(|v| *v >= 65536)
    };
    let mut written = 0;
    let (parameters_at, environment_offset) = if x86 {
        let mut wow = 0usize;
        // SAFETY: ProcessWow64Information returns one ULONG_PTR.
        let size = u32::try_from(size_of::<usize>()).ok()?;
        unsafe {
            NtQueryInformationProcess(
                p.handle(),
                ProcessWow64Information,
                (&raw mut wow).cast(),
                size,
                &raw mut written,
            )
        }
        .ok()
        .ok()?;
        if written != size || wow == 0 || wow > u32::MAX as usize {
            return None;
        }
        (wow.checked_add(16)?, 72)
    } else {
        let mut basic = t::PROCESS_BASIC_INFORMATION::default();
        let size = u32::try_from(size_of::<t::PROCESS_BASIC_INFORMATION>()).ok()?;
        // SAFETY: the basic information output and size agree.
        unsafe {
            NtQueryInformationProcess(
                p.handle(),
                ProcessBasicInformation,
                (&raw mut basic).cast(),
                size,
                &raw mut written,
            )
        }
        .ok()
        .ok()?;
        if written != size
            || basic.UniqueProcessId != key.pid as usize
            || basic.PebBaseAddress.is_null()
        {
            return None;
        }
        // The environment follows the published prefix ending in CommandLine.
        (
            (basic.PebBaseAddress as usize).checked_add(offset_of!(t::PEB, ProcessParameters))?,
            size_of::<t::RTL_USER_PROCESS_PARAMETERS>(),
        )
    };
    let parameters = pointer(parameters_at)?;
    let field = parameters.checked_add(environment_offset)?;
    let start = pointer(field)?;
    if start % 2 != 0 {
        return None;
    }
    let mut words = Zeroizing::new(vec![0u16; LIMIT]);
    let mut used = 0;
    while used < LIMIT {
        let addr = start.checked_add(used * 2)?;
        let n = ((4096 - addr % 4096) / 2).min(LIMIT - used);
        let mut got = 0;
        // SAFETY: the destination is the remaining initialized, bounded
        // buffer. Stop at the first complete double terminator.
        unsafe {
            ReadProcessMemory(
                p.handle(),
                addr as *const _,
                words[used..].as_mut_ptr().cast(),
                n * 2,
                Some(&raw mut got),
            )
        }
        .ok()?;
        if got != n * 2 {
            return None;
        }
        let from = used.saturating_sub(1);
        used += n;
        if let Some(end) = words[from..used].windows(2).position(|pair| pair == [0, 0]) {
            if pointer(parameters_at)? != parameters || pointer(field)? != start {
                return None;
            }
            return Disclosure::environment(key, &words[..from + end + 2]);
        }
    }
    None
}
