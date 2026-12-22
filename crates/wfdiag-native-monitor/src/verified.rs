//! Scoped, identity-checked Windows observations. Adapted from htop-win's
//! `open_verified_process_query` (MIT). A cached read handle is never used
//! for an action or disclosure. No privilege is enabled here.
use std::mem::{offset_of, size_of};
use std::sync::Arc;
use wfdiag_process_core::{Access, Key, Name, Priority, windows_records::Reading};
use windows::Win32::{
    Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, HWND, LPARAM,
        WAIT_TIMEOUT,
    },
    Security::{self as sec, TOKEN_INFORMATION_CLASS},
    System::{SystemInformation as si, Threading as t},
    UI::WindowsAndMessaging as wm,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: produced by a successful OpenProcess / OpenProcessToken.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
fn size<T>() -> u32 {
    u32::try_from(size_of::<T>()).unwrap_or_default()
}

/// One lookup per unique account per enrichment pass. Never retain
/// borrowed token pointers or cache ownership decisions.
#[derive(Default)]
pub(super) struct AccountNames(std::collections::HashMap<Vec<u8>, Option<Name>>);

struct Token(Owned);
impl Token {
    fn open(process: HANDLE) -> Option<Self> {
        let mut h = HANDLE::default();
        // SAFETY: h is a writable out parameter. No impersonation.
        unsafe { t::OpenProcessToken(process, sec::TOKEN_QUERY, &raw mut h) }.ok()?;
        Some(Self(Owned(h)))
    }
    fn value(&self, kind: TOKEN_INFORMATION_CLASS) -> Option<u32> {
        let (mut n, mut len) = (0u32, 0u32);
        // SAFETY: only TokenSessionId and TokenElevation are requested here.
        unsafe {
            sec::GetTokenInformation(self.0.0, kind, Some((&raw mut n).cast()), 4, &raw mut len)
        }
        .ok()?;
        (len == 4).then_some(n)
    }
    fn info(&self, kind: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
        let mut n = 0u32;
        // SAFETY: the initial query requests size only.
        unsafe {
            let _ = sec::GetTokenInformation(self.0.0, kind, None, 0, &raw mut n);
        }
        if !(4..=1024 * 1024).contains(&n) {
            return None;
        }
        let mut data = vec![0u64; (n as usize).div_ceil(8)];
        let mut written = 0;
        // SAFETY: data is 8-byte aligned and large enough for n bytes.
        unsafe {
            sec::GetTokenInformation(
                self.0.0,
                kind,
                Some(data.as_mut_ptr().cast()),
                n,
                &raw mut written,
            )
        }
        .ok()?;
        (written == n).then_some(data)
    }
    fn with_user<T>(&self, f: impl FnOnce(sec::PSID) -> T) -> Option<T> {
        let data = self.info(sec::TokenUser)?;
        if data.len() * 8 < size_of::<sec::TOKEN_USER>() {
            return None;
        }
        // SAFETY: the successful TokenUser result includes the SID and it
        // remains in this buffer until after f returns.
        let sid = unsafe { (*data.as_ptr().cast::<sec::TOKEN_USER>()).User.Sid };
        Some(f(sid))
    }
    fn interactive(&self) -> Option<bool> {
        let data = self.info(sec::TokenGroups)?;
        let offset = offset_of!(sec::TOKEN_GROUPS, Groups);
        // SAFETY: the count is the first DWORD in the returned groups array.
        let n = unsafe { *data.as_ptr().cast::<u32>() } as usize;
        if n > (data.len() * 8).checked_sub(offset)? / size_of::<sec::SID_AND_ATTRIBUTES>() {
            return None;
        }
        // SAFETY: aligned group entries are contained in the checked array.
        let groups = unsafe {
            std::slice::from_raw_parts(
                data.as_ptr()
                    .byte_add(offset)
                    .cast::<sec::SID_AND_ATTRIBUTES>(),
                n,
            )
        };
        let mut interactive = false;
        for group in groups {
            // SAFETY: TokenGroups keeps every SID valid during this walk.
            unsafe {
                if sec::IsWellKnownSid(group.Sid, sec::WinServiceSid).as_bool() {
                    return Some(false);
                }
                interactive |= sec::IsWellKnownSid(group.Sid, sec::WinInteractiveSid).as_bool();
            }
        }
        Some(interactive)
    }
    fn name(&self, names: &mut AccountNames) -> Option<Name> {
        self.with_user(|sid| {
            // SAFETY: with_user keeps the OS-owned TokenUser SID in our
            // buffer for this callback. Verify before querying its length.
            let bytes = unsafe {
                if !sec::IsValidSid(sid).as_bool() {
                    return None;
                }
                let length = sec::GetLengthSid(sid) as usize;
                std::slice::from_raw_parts(sid.0.cast::<u8>(), length)
            };
            if let Some(cached) = names.0.get(bytes) {
                return cached.clone();
            }
            let name = Self::lookup(sid);
            names.0.insert(bytes.to_vec(), name.clone());
            name
        })?
    }
    fn lookup(sid: sec::PSID) -> Option<Name> {
        let mut user = [0u16; 512];
        let mut domain = [0u16; 512];
        let (mut length, mut domain_used) = (512, 512);
        let mut kind = sec::SID_NAME_USE::default();
        // SAFETY: both buffer capacities are supplied in UTF-16 units.
        unsafe {
            sec::LookupAccountSidW(
                PCWSTR::null(),
                sid,
                Some(PWSTR(user.as_mut_ptr())),
                &raw mut length,
                Some(PWSTR(domain.as_mut_ptr())),
                &raw mut domain_used,
                &raw mut kind,
            )
        }
        .ok()?;
        let text = String::from_utf16_lossy(user.get(..length as usize)?);
        let parent = String::from_utf16_lossy(domain.get(..domain_used as usize)?);
        if text.is_empty() {
            return None;
        }
        Some(if parent.is_empty() {
            Name::new(&text)
        } else {
            Name::new(&format!("{parent}\\{text}"))
        })
    }
}

/// Reason the requested lifetime could not be opened.
pub enum OpenFailure {
    Ended,
    Denied,
    Unverified,
}
/// Holds exactly the Windows process object that supplied the creation stamp.
pub struct Verified {
    handle: Owned,
    key: Key,
}
impl Verified {
    /// # Errors
    /// Returns no handle for unknown, replaced or inaccessible processes.
    pub fn open(key: Key, extra: t::PROCESS_ACCESS_RIGHTS) -> Result<Self, OpenFailure> {
        if !key.known() {
            return Err(OpenFailure::Unverified);
        }
        // SAFETY: process handle ownership is immediately transferred to Owned.
        let h =
            unsafe { t::OpenProcess(t::PROCESS_QUERY_LIMITED_INFORMATION | extra, false, key.pid) }
                .map_err(|err| match err.code() {
                    code if code == ERROR_INVALID_PARAMETER.to_hresult() => OpenFailure::Ended,
                    code if code == ERROR_ACCESS_DENIED.to_hresult() => OpenFailure::Denied,
                    _ => OpenFailure::Unverified,
                })?;
        let p = Self {
            handle: Owned(h),
            key,
        };
        let (mut start, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: all four out parameters and the process handle are valid.
        unsafe {
            t::GetProcessTimes(
                h,
                &raw mut start,
                &raw mut exit,
                &raw mut kernel,
                &raw mut user,
            )
        }
        .map_err(|_| OpenFailure::Unverified)?;
        let created = i64::from(start.dwLowDateTime) | (i64::from(start.dwHighDateTime) << 32);
        if created != key.created || exit.dwLowDateTime != 0 || exit.dwHighDateTime != 0 {
            return Err(OpenFailure::Ended);
        }
        Ok(p)
    }
    #[must_use]
    pub const fn handle(&self) -> HANDLE {
        self.handle.0
    }

    #[must_use]
    pub fn path(&self) -> Option<Arc<str>> {
        let mut buf = vec![0u16; 512];
        for n in [512, 32768] {
            buf.resize(n, 0);
            let mut len = u32::try_from(n).ok()?;
            // SAFETY: the mutable UTF-16 buffer is valid for len elements.
            if unsafe {
                t::QueryFullProcessImageNameW(
                    self.handle(),
                    t::PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &raw mut len,
                )
            }
            .is_ok()
            {
                let path = String::from_utf16(buf.get(..len as usize)?).ok()?;
                return (!path.is_empty()).then(|| Arc::from(path));
            }
        }
        None
    }

    #[must_use]
    pub fn session(&self) -> Option<u32> {
        Token::open(self.handle())?.value(sec::TokenSessionId)
    }
    #[must_use]
    pub fn access(&self) -> Access {
        self.checked_access().unwrap_or_default()
    }
    fn checked_access(&self) -> Option<Access> {
        if self.key.pid == std::process::id() {
            return Some(Access::OwnTool);
        }
        if self.key.pid <= 4 {
            return Some(Access::Protected);
        }
        let mut critical = BOOL::default();
        let mut protection = t::PROCESS_PROTECTION_LEVEL_INFORMATION::default();
        // SAFETY: each query targets this same verified handle, with a
        // size-checked Windows structure; uncertainty fails closed.
        unsafe {
            t::IsProcessCritical(self.handle(), &raw mut critical).ok()?;
            t::GetProcessInformation(
                self.handle(),
                t::ProcessProtectionLevelInfo,
                (&raw mut protection).cast(),
                size::<t::PROCESS_PROTECTION_LEVEL_INFORMATION>(),
            )
            .ok()?;
        }
        if critical.as_bool() || protection.ProtectionLevel != t::PROTECTION_LEVEL_NONE {
            return Some(Access::Protected);
        }
        let target = Token::open(self.handle())?;
        let session = target.value(sec::TokenSessionId)?;
        let service_account = target.with_user(|sid| {
            // SAFETY: the token user buffer keeps the SID valid for the call.
            [
                sec::WinLocalSystemSid,
                sec::WinLocalServiceSid,
                sec::WinNetworkServiceSid,
            ]
            .iter()
            .any(|kind| unsafe { sec::IsWellKnownSid(sid, *kind) }.as_bool())
        })?;
        if session == 0 || service_account || !target.interactive()? {
            return Some(Access::Service);
        }
        // SAFETY: GetCurrentProcess returns a pseudo-handle and is not closed.
        let caller = Token::open(unsafe { t::GetCurrentProcess() })?;
        let owned = target.with_user(|a| {
            caller.with_user(|b| {
                // SAFETY: both SID owners are live inside these callbacks.
                unsafe { sec::EqualSid(a, b) }.is_ok()
            })
        })??;
        Some(if owned && caller.value(sec::TokenSessionId)? == session {
            Access::Owned
        } else {
            Access::OtherUser
        })
    }
    pub(super) fn account(
        &self,
        want_name: bool,
        names: &mut AccountNames,
    ) -> (Option<Name>, Option<bool>) {
        let Some(token) = Token::open(self.handle()) else {
            return (None, None);
        };
        (
            want_name.then(|| token.name(names)).flatten(),
            token.value(sec::TokenElevation).map(|v| v != 0),
        )
    }
    #[must_use]
    pub fn architecture(&self) -> Option<&'static str> {
        let (mut process, mut native) = (
            si::IMAGE_FILE_MACHINE::default(),
            si::IMAGE_FILE_MACHINE::default(),
        );
        // SAFETY: process and native are valid out parameters.
        unsafe { t::IsWow64Process2(self.handle(), &raw mut process, Some(&raw mut native)) }
            .ok()?;
        // ARM64 Windows runs x64 apps without WOW64, so "not a guest" does
        // not name their machine.
        let machine = if process.0 != 0 {
            process
        } else if native == si::IMAGE_FILE_MACHINE_ARM64 {
            self.machine().unwrap_or(native)
        } else {
            native
        };
        match machine {
            si::IMAGE_FILE_MACHINE_AMD64 => Some("x64"),
            si::IMAGE_FILE_MACHINE_I386 => Some("x86"),
            si::IMAGE_FILE_MACHINE_ARM64 => Some("ARM64"),
            _ => None,
        }
    }
    /// The machine Windows says the process runs as (Windows 11 only).
    fn machine(&self) -> Option<si::IMAGE_FILE_MACHINE> {
        let mut info = t::PROCESS_MACHINE_INFORMATION::default();
        // SAFETY: query only; the out value matches the requested class.
        unsafe {
            t::GetProcessInformation(
                self.handle(),
                t::ProcessMachineTypeInfo,
                (&raw mut info).cast(),
                size::<t::PROCESS_MACHINE_INFORMATION>(),
            )
        }
        .ok()?;
        (info.ProcessMachine.0 != 0).then_some(info.ProcessMachine)
    }
    #[must_use]
    pub fn priority(&self) -> Option<Priority> {
        // SAFETY: query only, using the verified handle.
        match t::PROCESS_CREATION_FLAGS(unsafe { t::GetPriorityClass(self.handle()) }) {
            t::IDLE_PRIORITY_CLASS => Some(Priority::Idle),
            t::BELOW_NORMAL_PRIORITY_CLASS => Some(Priority::BelowNormal),
            t::NORMAL_PRIORITY_CLASS => Some(Priority::Normal),
            t::ABOVE_NORMAL_PRIORITY_CLASS => Some(Priority::AboveNormal),
            t::HIGH_PRIORITY_CLASS => Some(Priority::High),
            t::REALTIME_PRIORITY_CLASS => Some(Priority::Realtime),
            _ => None,
        }
    }
    #[must_use]
    pub fn efficiency(&self) -> Option<bool> {
        Some(self.power_policy()?.StateMask & t::PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0)
    }
    #[must_use]
    pub fn power_policy(&self) -> Option<t::PROCESS_POWER_THROTTLING_STATE> {
        let mut state = t::PROCESS_POWER_THROTTLING_STATE {
            Version: t::PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ..Default::default()
        };
        // SAFETY: power-throttling statement and length match.
        unsafe {
            t::GetProcessInformation(
                self.handle(),
                t::ProcessPowerThrottling,
                (&raw mut state).cast(),
                size::<t::PROCESS_POWER_THROTTLING_STATE>(),
            )
        }
        .ok()?;
        Some(state)
    }
    #[must_use]
    pub fn affinity(&self) -> Option<(u16, u64, u64)> {
        let (mut active, mut system) = (0usize, 0usize);
        let (mut groups, mut group) = (1u16, 0u16);
        // SAFETY: single-slot group query intentionally fails for processes
        // spanning groups. No partial group mask may be offered as all CPUs.
        unsafe {
            if !t::GetProcessGroupAffinity(self.handle(), &raw mut groups, &raw mut group).as_bool()
                || groups != 1
            {
                return None;
            }
            t::GetProcessAffinityMask(self.handle(), &raw mut active, &raw mut system).ok()?;
        }
        (active != 0 && active & !system == 0).then_some((group, active as u64, system as u64))
    }
    #[must_use]
    pub fn live(&self) -> bool {
        // SAFETY: a zero timeout never waits. The action path opens SYNCHRONIZE.
        unsafe { t::WaitForSingleObject(self.handle(), 0) == WAIT_TIMEOUT }
    }
    #[must_use]
    pub fn windows(&self) -> Vec<HWND> {
        Self::collect_windows(Some(self.key.pid))
            .unwrap_or_default()
            .into_iter()
            .map(|(_, hwnd)| hwnd)
            .collect()
    }
    /// Batch close preview. The native action rechecks each window and
    /// its owning process immediately before posting the request.
    #[must_use]
    pub fn preview_windows() -> Option<std::collections::HashMap<u32, Vec<isize>>> {
        let mut by_pid = std::collections::HashMap::new();
        for (pid, window) in Self::collect_windows(None)? {
            by_pid
                .entry(pid)
                .or_insert_with(Vec::new)
                .push(window.0 as isize);
        }
        for ids in by_pid.values_mut() {
            ids.sort_unstable();
        }
        Some(by_pid)
    }
    fn collect_windows(only: Option<u32>) -> Option<Vec<(u32, HWND)>> {
        struct Found {
            only: Option<u32>,
            windows: Vec<(u32, HWND)>,
        }
        unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
            // SAFETY: EnumWindows is synchronous and only this callback has
            // mutable access to the collector during enumeration.
            let result = unsafe { &mut *(param.0 as *mut Found) };
            let mut pid = 0;
            unsafe {
                wm::GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
                if pid != 0
                    && result.only.is_none_or(|owner| pid == owner)
                    && wm::IsWindowVisible(hwnd).as_bool()
                    && wm::GetWindow(hwnd, wm::GW_OWNER).is_err()
                {
                    result.windows.push((pid, hwnd));
                }
            }
            BOOL(1)
        }
        let mut found = Found {
            only,
            windows: vec![],
        };
        // SAFETY: the stack collector lives for the entire enumeration.
        unsafe {
            wm::EnumWindows(Some(visit), LPARAM((&raw mut found) as isize)).ok()?;
        }
        Some(found.windows)
    }
    #[must_use]
    pub fn state(&self) -> Option<Reading> {
        crate::inventory::read_raw(|raw, _| {
            wfdiag_process_core::windows_records::state(raw, self.key)
        })
        .ok()
        .flatten()
    }

    /// Batch review only. Execution always uses a new per-target reading.
    #[must_use]
    pub fn preview_states() -> Option<std::collections::HashMap<Key, Reading>> {
        crate::inventory::read_raw(|raw, _| wfdiag_process_core::windows_records::states(raw)).ok()
    }
}

impl Verified {
    #[must_use]
    pub fn caller_elevated() -> bool {
        // SAFETY: borrowed pseudo-handle, never closed.
        Token::open(unsafe { t::GetCurrentProcess() }).and_then(|t| t.value(sec::TokenElevation))
            == Some(1)
    }
}
