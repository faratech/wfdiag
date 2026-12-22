//! The two Win32 edges of running a console tool.

use std::os::windows::io::AsRawHandle;
use std::process::Child;
use std::sync::OnceLock;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Globalization::{CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::core::PCWSTR;

pub(super) fn decode_oem(bytes: &[u8]) -> String {
    decode_page(CP_OEMCP, bytes)
}

pub(super) fn decode_page(page: u32, bytes: &[u8]) -> String {
    let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS::default();
    // SAFETY: both calls only read `bytes` and write inside `units`.
    let units = unsafe {
        let length = MultiByteToWideChar(page, flags, bytes, None);
        let mut units = vec![0_u16; usize::try_from(length).unwrap_or_default()];
        let written = MultiByteToWideChar(page, flags, bytes, Some(&mut units));
        units.truncate(usize::try_from(written).unwrap_or_default());
        units
    };
    if units.is_empty() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    String::from_utf16_lossy(&units)
}

/// A job that ends its members when its last handle closes.
fn new_job() -> Option<HANDLE> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: a new unnamed job, and limits of the type the class names.
    unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            u32::try_from(size_of_val(&limits)).ok()?,
        )
        .ok()?;
        Some(job)
    }
}

/// One job for the app's lifetime. Its only handle is kept open on purpose:
/// Windows closes it when the app ends, however that happens.
fn job() -> Option<HANDLE> {
    static JOB: OnceLock<Option<usize>> = OnceLock::new();
    JOB.get_or_init(|| new_job().map(|job| job.0 as usize))
        .map(|raw| HANDLE(raw as *mut _))
}

fn assign(job: HANDLE, child: &Child) -> bool {
    // SAFETY: the child is held by the caller, so its handle is open.
    unsafe { AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())).is_ok() }
}

/// Tie `child` to this app. A failure leaves it with its timeout only.
pub(super) fn end_with_this_app(child: &Child) -> bool {
    job().is_some_and(|job| assign(job, child))
}

/// Put `child` in a job of its own, close that job, and see the child end.
#[cfg(test)]
pub(super) fn ends_with_its_job(child: &mut Child) -> bool {
    let Some(job) = new_job() else { return false };
    let tied = assign(job, child);
    // SAFETY: the only handle of the job made above.
    let closed = unsafe { windows::Win32::Foundation::CloseHandle(job).is_ok() };
    std::thread::sleep(std::time::Duration::from_secs(1));
    tied && closed && child.try_wait().is_ok_and(|status| status.is_some())
}
