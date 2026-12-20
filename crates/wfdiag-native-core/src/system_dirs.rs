//! Windows system folders, asked of the OS and never of the environment.
//!
//! `SystemRoot`, `windir` and `ProgramFiles` are ordinary environment
//! variables: code running as the same user can set them (for example in
//! `HKCU\Environment`), and an elevated copy of the app would inherit them.
//! Every "trusted" executable path is built from these folders, so they come
//! from `GetSystemWindowsDirectoryW` and the known-folder API instead.

use std::path::PathBuf;

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

/// The Windows directory, such as `C:\Windows`; `None` if the OS refuses.
pub(crate) fn windows_directory() -> Option<PathBuf> {
    let mut buffer = [0u16; 520];
    // SAFETY: the buffer outlives the call and its length is passed with it.
    let written = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if written == 0 || written >= buffer.len() {
        return None;
    }
    let path = PathBuf::from(String::from_utf16(&buffer[..written]).ok()?);
    path.is_absolute().then_some(path)
}

/// The 64-bit Program Files folder; `None` if the OS refuses.
pub(crate) fn program_files_directory() -> Option<PathBuf> {
    // SAFETY: the call returns a task-allocated string that is copied and
    // then freed exactly once.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        let path = PathBuf::from(text?);
        path.is_absolute().then_some(path)
    }
}
