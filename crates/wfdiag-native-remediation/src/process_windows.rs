//! Native side of reviewed process operations. Adapted from htop-win's
//! process controls (MIT, see wfdiag-process-core/LICENSE-htop-win). Never
//! enable debug privilege, wait on the UI thread or fall back to a command.
use crate::broker::process::{
    Backend, Condition, Observation, Permit, Refusal, ReviewLookup, Target, Verification,
};
use wfdiag_native_monitor::verified::{OpenFailure, Verified};
use wfdiag_process_core::{Access, Key, Operation, Priority, State, windows_records::Reading};
use windows::Win32::{
    Foundation::{HANDLE, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM},
    System::{
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        Threading as t,
    },
    UI::WindowsAndMessaging as wm,
};
use windows::core::{s, w};

#[derive(Default)]
pub struct WindowsControl;
struct Process {
    key: Key,
    object: Verified,
    operation: Operation,
    /// The approved change started from a partly suspended target.
    partly: bool,
}

impl Backend for WindowsControl {
    fn open(&self, key: Key, op: Operation) -> Result<Box<dyn Target>, Refusal> {
        Ok(Box::new(Process::open(key, op)?))
    }
    fn reviewer(&self, op: Operation, count: usize) -> ReviewLookup<'_> {
        if count > 1 && matches!(op, Operation::Suspend | Operation::Resume) {
            let states = Verified::preview_states();
            return Box::new(move |key| {
                let p = Process::open(key, op)?;
                let access = p.checked_access()?;
                let current = states
                    .as_ref()
                    .ok_or(Refusal::Unverified)?
                    .get(&key)
                    .copied();
                Ok(Observation {
                    access,
                    state: suspension_review(current)?,
                })
            });
        }
        if count > 1 && op == Operation::Close {
            let windows = Verified::preview_windows();
            return Box::new(move |key| {
                let p = Process::open(key, op)?;
                let access = p.checked_access()?;
                let ids = windows
                    .as_ref()
                    .ok_or(Refusal::Unverified)?
                    .get(&key.pid)
                    .cloned()
                    .unwrap_or_default();
                Ok(Observation {
                    access,
                    state: Condition::Windows(ids),
                })
            });
        }
        Box::new(move |key| Process::open(key, op)?.observe())
    }
}
/// A review must not call a process with a frozen thread "running": the app
/// exits on that answer to Resume, and nothing could resume it later.
fn suspension_review(reading: Option<Reading>) -> Result<Condition, Refusal> {
    match suspension(reading)? {
        Condition::Suspended(false) if !reading.is_some_and(Reading::runs_freely) => Ok(
            Condition::PartlySuspended(reading.map_or(0, |reading| reading.frozen_threads)),
        ),
        condition => Ok(condition),
    }
}
fn suspension(reading: Option<Reading>) -> Result<Condition, Refusal> {
    if pause_api(false).is_none() || pause_api(true).is_none() {
        return Err(Refusal::Unsupported);
    }
    match reading.map(|reading| reading.state) {
        Some(State::Suspended) => Ok(Condition::Suspended(true)),
        Some(State::Running | State::IoWait | State::Waiting) => Ok(Condition::Suspended(false)),
        _ => Err(Refusal::Unverified),
    }
}
impl Process {
    fn open(key: Key, op: Operation) -> Result<Self, Refusal> {
        if key.pid == std::process::id() || key.pid <= 4 {
            return Err(Refusal::Protected);
        }
        if op == Operation::Priority(Priority::Realtime) && !Verified::caller_elevated() {
            return Err(Refusal::OtherUser);
        }
        let rights = match op {
            Operation::Close => t::PROCESS_ACCESS_RIGHTS(0),
            Operation::ForceEnd => t::PROCESS_TERMINATE,
            Operation::Suspend | Operation::Resume => t::PROCESS_SUSPEND_RESUME,
            _ => t::PROCESS_SET_INFORMATION,
        };
        let object = Verified::open(key, rights | t::PROCESS_SYNCHRONIZE).map_err(|e| match e {
            OpenFailure::Ended => Refusal::Exited,
            OpenFailure::Denied => Refusal::AccessDenied,
            OpenFailure::Unverified => Refusal::Unverified,
        })?;
        if !object.live() {
            return Err(Refusal::Exited);
        }
        Ok(Self {
            key,
            object,
            operation: op,
            partly: false,
        })
    }
}

type PauseApi = unsafe extern "system" fn(HANDLE) -> i32;
fn pause_api(resume: bool) -> Option<PauseApi> {
    // SAFETY: the system module is already loaded for the lifetime of
    // this process. Both optional NT APIs have the same NTSTATUS signature.
    unsafe {
        let module = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let name = if resume {
            s!("NtResumeProcess")
        } else {
            s!("NtSuspendProcess")
        };
        let ptr = GetProcAddress(module, name)?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            PauseApi,
        >(ptr))
    }
}
fn priority(class: Priority) -> t::PROCESS_CREATION_FLAGS {
    match class {
        Priority::Idle => t::IDLE_PRIORITY_CLASS,
        Priority::BelowNormal => t::BELOW_NORMAL_PRIORITY_CLASS,
        Priority::Normal => t::NORMAL_PRIORITY_CLASS,
        Priority::AboveNormal => t::ABOVE_NORMAL_PRIORITY_CLASS,
        Priority::High => t::HIGH_PRIORITY_CLASS,
        Priority::Realtime => t::REALTIME_PRIORITY_CLASS,
    }
}
impl Process {
    fn read(&self) -> Result<Condition, Refusal> {
        let p = &self.object;
        if !p.live() {
            return Err(Refusal::Exited);
        }
        Ok(match self.operation {
            Operation::ForceEnd => Condition::Running,
            Operation::Close => {
                let mut windows: Vec<_> = p.windows().into_iter().map(|h| h.0 as isize).collect();
                windows.sort_unstable();
                Condition::Windows(windows)
            }
            Operation::Suspend | Operation::Resume => suspension(p.state())?,
            Operation::Priority(_) => Condition::Class(p.priority().ok_or(Refusal::Unverified)?),
            Operation::Efficiency(_) => {
                Condition::Efficiency(p.efficiency().ok_or(Refusal::Unsupported)?)
            }
            Operation::Affinity { .. } => {
                let (group, current, available) = p.affinity().ok_or(Refusal::Unsupported)?;
                Condition::Affinity {
                    group,
                    current,
                    available,
                }
            }
        })
    }
    fn close(&self, permit: &Permit) -> Result<(), Refusal> {
        let Condition::Windows(before) = permit.reviewed() else {
            return Err(Refusal::Unverified);
        };
        let mut count = 0;
        for window in self.object.windows() {
            if !before.contains(&(window.0 as isize)) {
                continue;
            }
            let mut pid = 0;
            // SAFETY: posting a normal close request carries no pointers.
            // Check the window's owner again immediately before posting.
            unsafe {
                wm::GetWindowThreadProcessId(window, Some(&raw mut pid));
                if pid != self.key.pid || !self.object.live() {
                    return Err(Refusal::Changed);
                }
                wm::PostMessageW(Some(window), wm::WM_CLOSE, WPARAM(0), LPARAM(0))
                    .map_err(|_| Refusal::AccessDenied)?;
            }
            count += 1;
        }
        if count == before.len() && count > 0 {
            Ok(())
        } else {
            Err(Refusal::Changed)
        }
    }
}
impl Process {
    fn checked_access(&self) -> Result<Access, Refusal> {
        let access = self.object.access();
        match access {
            Access::OtherUser if !Verified::caller_elevated() => return Err(Refusal::OtherUser),
            Access::Owned | Access::OtherUser => {}
            Access::Protected => return Err(Refusal::Protected),
            Access::Service => return Err(Refusal::Service),
            Access::OwnTool => return Err(Refusal::SelfTarget),
            Access::Unknown => return Err(Refusal::Unverified),
        }
        Ok(access)
    }
}
impl Target for Process {
    fn observe(&self) -> Result<Observation, Refusal> {
        Ok(Observation {
            access: self.checked_access()?,
            state: if matches!(self.operation, Operation::Suspend | Operation::Resume) {
                if !self.object.live() {
                    return Err(Refusal::Exited);
                }
                suspension_review(self.object.state())?
            } else {
                self.read()?
            },
        })
    }
    fn apply(&mut self, permit: Permit) -> Result<(), Refusal> {
        if permit.key() != self.key
            || permit.operation() != self.operation
            || !self.object.live()
            || self.checked_access()? != permit.access()
        {
            return Err(Refusal::Changed);
        }
        self.partly = matches!(permit.reviewed(), Condition::PartlySuspended(_));
        let h = self.object.handle();
        // SAFETY: the broker consumed one interactive grant. The same
        // verified process handle supplied the freshly checked observation.
        unsafe {
            match self.operation {
                Operation::Close => return self.close(&permit),
                Operation::ForceEnd => t::TerminateProcess(h, 1),
                Operation::Suspend | Operation::Resume => {
                    let change = pause_api(self.operation == Operation::Resume)
                        .ok_or(Refusal::Unsupported)?;
                    return if change(h) >= 0 {
                        Ok(())
                    } else {
                        Err(Refusal::AccessDenied)
                    };
                }
                Operation::Priority(class) => t::SetPriorityClass(h, priority(class)),
                Operation::Affinity { mask, .. } => t::SetProcessAffinityMask(
                    h,
                    usize::try_from(mask).map_err(|_| Refusal::InvalidMask)?,
                ),
                Operation::Efficiency(on) => {
                    // Leave unrelated timer-resolution policy alone.
                    let flags = t::PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
                    let mut state = self.object.power_policy().ok_or(Refusal::Unverified)?;
                    if (state.StateMask & flags != 0) == on {
                        return Err(Refusal::Changed);
                    }
                    state.ControlMask |= flags;
                    state.StateMask &= state.ControlMask & !flags;
                    if on {
                        state.StateMask |= flags;
                    }
                    t::SetProcessInformation(
                        h,
                        t::ProcessPowerThrottling,
                        (&raw const state).cast(),
                        u32::try_from(size_of_val(&state)).map_err(|_| Refusal::Unsupported)?,
                    )
                }
            }
            .map_err(|_| Refusal::AccessDenied)
        }
    }
    fn verify(&self, operation: Operation) -> Verification {
        if matches!(operation, Operation::Close | Operation::ForceEnd) {
            // SAFETY: a held handle with SYNCHRONIZE. A timeout never
            // authorizes any second step or escalation.
            return match unsafe {
                t::WaitForSingleObject(
                    self.object.handle(),
                    if operation == Operation::Close {
                        650
                    } else {
                        300
                    },
                )
            } {
                WAIT_OBJECT_0 => Verification::Ended,
                WAIT_TIMEOUT => Verification::StillRunning,
                _ => Verification::Unverified,
            };
        }
        if matches!(operation, Operation::Resume | Operation::Suspend) {
            std::thread::sleep(std::time::Duration::from_millis(35));
        }
        // It read as running before the resume too, so only a process with no
        // frozen thread left proves that the resume reached them.
        if self.partly && !self.object.state().is_some_and(Reading::runs_freely) {
            return Verification::Unverified;
        }
        self.read()
            .map_or(Verification::Unverified, Verification::Observed)
    }
}
