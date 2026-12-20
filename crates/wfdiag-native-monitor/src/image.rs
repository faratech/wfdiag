//! htop-win local-only image change checks (MIT, LICENSE-htop-win).
use std::time::{Duration, Instant};
use wfdiag_process_core::{ImageState, native_volume_path};
/// What the local lookup learned about a file without leaving the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalFileStat {
    /// Opened on a local disk volume; last write time in FILETIME units.
    Present { last_write_100ns: u64 },
    /// The local volume reports the file, or one of its directories, missing.
    Missing,
    /// Not looked at, or not answerable: the path is not on a local disk
    /// volume, a reparse point lies on the way, access was denied, ...
    Unknown,
}

/// First target of the DOS device link for drive `letter` (`X:`), cached per
/// drive letter with a 60s TTL to avoid repeated `QueryDosDeviceW` syscalls.
#[cfg(windows)]
fn dos_device_target(letter: u8) -> Option<String> {
    use std::sync::Mutex;
    use windows::Win32::Storage::FileSystem::QueryDosDeviceW;

    const DRIVE_TTL: Duration = Duration::from_secs(60);
    type DriveEntry = (Option<String>, Option<Instant>);
    static DRIVE_CACHE: Mutex<Option<[DriveEntry; 26]>> = Mutex::new(None);

    let idx = letter.to_ascii_uppercase().checked_sub(b'A')? as usize;
    if idx >= 26 {
        return None;
    }
    let now = Instant::now();
    {
        let guard = DRIVE_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(table) = guard.as_ref()
            && let (cached, Some(ts)) = &table[idx]
            && now.saturating_duration_since(*ts) < DRIVE_TTL
        {
            return cached.clone();
        }
    }

    let name = [u16::from(letter), u16::from(b':'), 0];
    let mut target = [0u16; 512];
    let len = unsafe { QueryDosDeviceW(windows::core::PCWSTR(name.as_ptr()), Some(&mut target)) };
    // A multi-string; the first entry is the current target.
    let first = target[..len as usize].split(|&c| c == 0).next()?;
    let resolved = (!first.is_empty()).then(|| String::from_utf16_lossy(first));

    let mut guard = DRIVE_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let table = guard.get_or_insert_with(|| std::array::from_fn(|_| (None, None)));
    table[idx] = (resolved.clone(), Some(now));
    resolved
}

fn open_without_reparse(native_path: &str) -> LocalFileStat {
    use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows::Wdk::Storage::FileSystem::{
        FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
    };
    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, STATUS_OBJECT_NAME_NOT_FOUND,
        STATUS_OBJECT_PATH_NOT_FOUND, UNICODE_STRING,
    };
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFileInformationByHandle, SYNCHRONIZE,
    };
    use windows::Win32::System::IO::IO_STATUS_BLOCK;

    // STATUS_DELETE_PENDING (0xC0000056): file is marked for deletion and gone.
    const STATUS_DELETE_PENDING: i32 = 0xC000_0056_u32.cast_signed();
    let mut wide: Vec<u16> = native_path.encode_utf16().collect();
    let Ok(byte_len) = u16::try_from(wide.len() * 2) else {
        return LocalFileStat::Unknown;
    };
    let name = UNICODE_STRING {
        Length: byte_len,
        MaximumLength: byte_len,
        Buffer: windows::core::PWSTR(wide.as_mut_ptr()),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: u32::try_from(std::mem::size_of::<OBJECT_ATTRIBUTES>()).unwrap_or_default(),
        ObjectName: &raw const name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut handle = HANDLE::default();
    let mut io_status = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtOpenFile(
            &raw mut handle,
            (FILE_READ_ATTRIBUTES | SYNCHRONIZE).0,
            &raw const attributes,
            &raw mut io_status,
            (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0,
            (FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT).0,
        )
    };
    if status == STATUS_OBJECT_NAME_NOT_FOUND
        || status == STATUS_OBJECT_PATH_NOT_FOUND
        || status.0 == STATUS_DELETE_PENDING
    {
        return LocalFileStat::Missing;
    }
    if status.0 < 0 {
        // Includes STATUS_REPARSE_POINT_ENCOUNTERED.
        return LocalFileStat::Unknown;
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let queried = unsafe { GetFileInformationByHandle(handle, &raw mut info) }.is_ok();
    unsafe {
        let _ = CloseHandle(handle);
    }
    if !queried {
        return LocalFileStat::Unknown;
    }
    let written = info.ftLastWriteTime;
    LocalFileStat::Present {
        last_write_100ns: (u64::from(written.dwHighDateTime) << 32)
            | u64::from(written.dwLowDateTime),
    }
}

pub(super) fn check(path: &str, created: i64) -> Option<ImageState> {
    let local = native_volume_path(path, dos_device_target)?;
    match open_without_reparse(&local) {
        LocalFileStat::Unknown => None,
        LocalFileStat::Missing => Some(ImageState::Missing),
        LocalFileStat::Present { last_write_100ns } => {
            Some(if last_write_100ns > u64::try_from(created).ok()? {
                ImageState::Changed
            } else {
                ImageState::Present
            })
        }
    }
}
