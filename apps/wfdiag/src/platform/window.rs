//! Tray icon + close-to-tray + show/hide lifecycle via documented Win32
//! interop (the owner-approved path for surfaces Reactor's own API does not
//! expose yet).
//!
//! All raw interop lives in this one file so a future Reactor-native
//! equivalent is a single-file swap. The main window's procedure is
//! subclassed with `SetWindowSubclass` (comctl32), which chains to the
//! original Reactor procedure for every message it does not intercept:
//!
//! - `WM_CLOSE` is swallowed while close-to-tray is enabled and the window
//!   is visible (hide + add the tray icon instead), and while an engine is
//!   running: then the shell is asked to stop the engine and close for real
//!   (`close_action`). A second close while the shell still holds the first
//!   goes through, so the window can always be closed.
//! - `WM_ENDSESSION` waits for History writes already queued.
//! - The registered tray callback message (see `tray_callback_message`) is
//!   the tray icon's callback: left click restores, right
//!   click opens the Store 2.5.8 tray menu (Show / Quick Scan / Exit).
//! - Shipping global key chords are decoded without touching component state
//!   and published alongside the tray command. One coalesced app-defined
//!   message wakes Reactor so its state remains UI-thread-only without polling.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use super::instance;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyState};
use windows::Win32::UI::Shell::{
    DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, RemoveWindowSubclass, SetWindowSubclass, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::TrackPopupMenu;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreatePopupMenu, DestroyMenu, GetClassNameW, GetCursorPos,
    GetForegroundWindow, HHOOK, IDI_APPLICATION, IsIconic, IsWindowVisible, LoadIconW,
    MF_SEPARATOR, MF_STRING, PostMessageW, RegisterWindowMessageW, SIZE_MINIMIZED, SW_HIDE,
    SW_RESTORE, SW_SHOW, SetForegroundWindow, SetWindowsHookExW, ShowWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, UnhookWindowsHookEx, WA_INACTIVE, WH_KEYBOARD,
    WM_ACTIVATE, WM_CLOSE, WM_ENDSESSION, WM_NCDESTROY, WM_NULL, WM_SETTINGCHANGE, WM_SHOWWINDOW,
    WM_SIZE, WM_SYSCOLORCHANGE, WM_THEMECHANGED, WM_WINDOWPOSCHANGED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIcon, DestroyIcon, HICON, MF_GRAYED, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL,
    PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, WM_DESTROY, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE,
    WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT, WTS_REMOTE_CONNECT, WTS_REMOTE_DISCONNECT,
    WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::{PCWSTR, w};

/// Sentinel: no tray command pending.
pub const TRAY_COMMAND_NONE: u8 = 0;
/// Tray menu: show/restore the window.
pub const TRAY_COMMAND_SHOW: u8 = 1;
/// Tray menu: start the Quick Scan.
pub const TRAY_COMMAND_QUICK_SCAN: u8 = 2;
/// Tray menu: exit the application (bypasses close-to-tray).
pub const TRAY_COMMAND_EXIT: u8 = 3;

pub const TRAY_COMMAND_MARK: u8 = 4;
pub const TRAY_COMMAND_FINISH: u8 = 5;
pub const TRAY_COMMAND_DISCARD: u8 = 6;

/// Integer resource id declared in `apps/wfdiag/app-icon.rc`.
const APP_ICON_RESOURCE_ID: u16 = 1;

/// One shipping application-wide shortcut captured by the window subclass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GlobalShortcutCommand {
    TogglePalette,
    PalettePrevious,
    PaletteNext,
    PaletteExecute,
    PaletteClose,
    Navigate(u8),
    ShowHelp,
    QuickScan,
    FullScan,
    /// A bare Enter inside the armed chat composer (see
    /// [`set_composer_send_armed`]).
    ComposerSend,
}

/// Shortcut evidence captured at key-down time.
///
/// WinUI 3 controls are normally windowless. `editable_focused` is therefore
/// best-effort: it is exact for HWND-backed Edit/RichEdit/ComboBox controls,
/// while the UI-thread policy remains the authoritative overlay/scan gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GlobalShortcutEvent {
    pub command: GlobalShortcutCommand,
    pub editable_focused: bool,
}

/// Menu ids for `TrackPopupMenu` with `TPM_RETURNCMD`.
const MENU_SHOW: u32 = 1;
const MENU_QUICK_SCAN: u32 = 2;
const MENU_EXIT: u32 = 3;
const MENU_MARK: u32 = 10;
const MENU_FINISH: u32 = 11;
const MENU_DISCARD: u32 = 12;
const CAPTURE_IDLE: u8 = 0;
const CAPTURE_ACTIVE: u8 = 1;
const CAPTURE_PAUSED: u8 = 2;
static TRAY_CAPTURE: AtomicU8 = AtomicU8::new(CAPTURE_IDLE);
static SESSION_OWNER: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Fallback ids if `RegisterWindowMessageW` ever fails (it returns 0). Raw
/// `WM_APP`/`WM_APP + 1` on a window we do not own is exactly the collision
/// #201 is about, so these are a last resort, not the normal path.
const WM_APP_TRAY_FALLBACK: u32 = 0x8000; // WM_APP
const WM_APP_UI_WAKE_FALLBACK: u32 = WM_APP_TRAY_FALLBACK + 1;

/// The tray icon's callback message.
///
/// #201: the subclassed HWND belongs to WinUI/Reactor, not to us, so the
/// `WM_APP` range is not ours to allocate from — any other component on that
/// window may already use `WM_APP`/`WM_APP + 1` for its own purposes.
/// `RegisterWindowMessageW` returns a system-wide unique id in the
/// `0xC000-0xFFFF` range, which is the documented way to add a message to a
/// window you do not own. Both ids are resolved once and cached.
fn tray_callback_message() -> u32 {
    static TRAY_CALLBACK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *TRAY_CALLBACK.get_or_init(|| {
        // SAFETY: registers a private window message; no side effects.
        let registered = unsafe { RegisterWindowMessageW(w!("WFDiagReactorTrayCallback")) };
        if registered == 0 {
            WM_APP_TRAY_FALLBACK
        } else {
            registered
        }
    })
}

/// Event-driven bridge from native/backend producers back to the Reactor UI
/// thread. See [`tray_callback_message`] for why this is registered too.
fn ui_wake_message() -> u32 {
    static UI_WAKE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *UI_WAKE.get_or_init(|| {
        // SAFETY: registers a private window message; no side effects.
        let registered = unsafe { RegisterWindowMessageW(w!("WFDiagReactorUiWake")) };
        if registered == 0 {
            WM_APP_UI_WAKE_FALLBACK
        } else {
            registered
        }
    })
}
const SUBCLASS_ID: usize = 0x5754_4449; // "WTDI"

const FLAG_REGISTERED: u16 = 1 << 0;
const FLAG_VISIBLE: u16 = 1 << 1;
const FLAG_MINIMIZED: u16 = 1 << 2;
const FLAG_FOCUSED: u16 = 1 << 3;
const FLAG_TRAY_PRESENT: u16 = 1 << 4;
const FLAG_CLOSE_TO_TRAY: u16 = 1 << 5;
const FLAG_SESSION_HOOK: u16 = 1 << 6;
const FLAG_LOCKED: u16 = 1 << 7;
const FLAG_DISCONNECTED: u16 = 1 << 8;
const FLAG_SLEEP: u16 = 1 << 9;
const FLAG_INDICATOR_FAILED: u16 = 1 << 10;
const INTERRUPT_FLAGS: u16 = FLAG_LOCKED | FLAG_DISCONNECTED | FLAG_SLEEP;
const WINDOW_STATE_FLAGS: u16 = FLAG_REGISTERED | FLAG_VISIBLE | FLAG_MINIMIZED | FLAG_FOCUSED;
const STATE_FLAGS_MASK: u64 = 0xffff;
const STATE_REVISION_SHIFT: u32 = 16;

/// One atomically published word: low sixteen bits are state flags and the
/// remaining bits are a monotonically wrapping revision. A single word keeps
/// readers from observing a new visibility flag with an old revision (or vice
/// versa) while the Win32 subclass and the component watcher run on different
/// threads.
static LIFECYCLE_STATE: AtomicU64 = AtomicU64::new(0);
static TRAY_COMMAND: AtomicU8 = AtomicU8::new(TRAY_COMMAND_NONE);
/// Mirrored from component state so the raw subclass only captures and
/// consumes palette-local navigation keys while the palette actually owns
/// them. Ordinary TextBox arrows/Enter/Escape otherwise remain untouched.
static PALETTE_OPEN: AtomicBool = AtomicBool::new(false);
/// Whether a bare Enter in a focused WinUI editable sends the chat composer.
static COMPOSER_SEND_ARMED: AtomicBool = AtomicBool::new(false);
/// Preserve discrete key-down order between the Win32 callback and Reactor's
/// 50 ms poll. A single atomic slot lost rapid sequences such as Down+Enter.
static SHORTCUT_EVENTS: Mutex<VecDeque<u16>> = Mutex::new(VecDeque::new());
const SHORTCUT_QUEUE_CAPACITY: usize = 64;
/// Set when the user picks Exit so the next WM_CLOSE passes through.
static FORCE_CLOSE: AtomicBool = AtomicBool::new(false);
/// Whether a real close belongs to the shell. It does while an engine runs:
/// the engine must be stopped, which waits for queued History writes, before
/// the window goes. With no engine the window simply closes.
static SHELL_CLOSES: AtomicBool = AtomicBool::new(false);
/// One real close asked of the shell: idle, asked, or being carried out.
static CLOSE_REQUEST: AtomicU8 = AtomicU8::new(CLOSE_IDLE);
const CLOSE_IDLE: u8 = 0;
const CLOSE_ASKED: u8 = 1;
const CLOSE_RUNNING: u8 = 2;
/// Runs when Windows ends the session: no close message follows and the
/// process may end as soon as the window procedure returns.
static EXIT_FLUSH: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);
/// At most one native wake message is queued at a time. This replaces the
/// former 50 ms Reactor polling task without allowing a busy producer to
/// flood the Win32 queue.
static UI_WAKE_PENDING: AtomicBool = AtomicBool::new(false);
static DISPLAY_CHANGED: AtomicBool = AtomicBool::new(false);

/// Read the latest accessibility settings on the UI thread after a change.
pub(crate) fn take_display_change() -> bool {
    DISPLAY_CHANGED.swap(false, Ordering::AcqRel)
}

#[derive(Clone, Copy, Debug, Default)]
struct KeyboardHookState {
    top_window: isize,
    hook: isize,
}

thread_local! {
    /// Reactor's `LocalSender` is deliberately !Send. Keeping the callback in
    /// UI-thread local storage lets the raw window procedure notify the
    /// component without moving that sender through a worker thread.
    static UI_WAKE_HANDLER: RefCell<Option<Rc<dyn Fn()>>> = RefCell::new(None);
    /// `WH_KEYBOARD` is scoped to the Reactor UI thread. It observes the
    /// thread's WinUI/XAML input route without installing a desktop-global
    /// hook and without depending on implementation-detail child HWNDs.
    static KEYBOARD_HOOK_STATE: RefCell<KeyboardHookState> = RefCell::new(KeyboardHookState::default());
}

const SHORTCUT_EDITABLE_FLAG: u16 = 1 << 8;
const SHORTCUT_COMMAND_MASK: u16 = 0xff;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ShortcutModifiers {
    control: bool,
    shift: bool,
    alt: bool,
}

/// Coherent window/tray state published by the Win32 subclass.
///
/// The component retains `revision` and calls
/// [`lifecycle_snapshot_if_changed`] after a coalesced native wake. No raw
/// window procedure crosses directly into Reactor component state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WindowLifecycleSnapshot {
    pub revision: u64,
    pub registered: bool,
    pub visible: bool,
    pub minimized: bool,
    pub focused: bool,
    pub tray_icon_present: bool,
    pub interrupted: bool,
    pub recording_controls: bool,
    pub close_to_tray_enabled: bool,
}

/// Installation failure with enough detail for the component to distinguish
/// a missing tray icon from a missing event-delivery subclass.
///
/// Once `core_installed` is true, lifecycle and UI-wake delivery are
/// usable even if Explorer rejected the optional notification-area icon.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowHookInstallError {
    message: String,
    core_installed: bool,
}

impl WindowHookInstallError {
    fn core(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            core_installed: false,
        }
    }

    fn tray(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            core_installed: true,
        }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    #[must_use]
    pub fn core_installed(&self) -> bool {
        self.core_installed
    }
}

/// Return a coherent current lifecycle snapshot.
#[must_use]
pub fn lifecycle_snapshot() -> WindowLifecycleSnapshot {
    decode_lifecycle_word(LIFECYCLE_STATE.load(Ordering::Acquire))
}

/// Return a snapshot only after a transition newer than `last_revision`.
///
/// Revisions wrap after 2^56 state changes; equality is the only meaningful
/// comparison and therefore remains correct across wrapping.
#[must_use]
pub fn lifecycle_snapshot_if_changed(last_revision: u64) -> Option<WindowLifecycleSnapshot> {
    let snapshot = lifecycle_snapshot();
    (snapshot.revision != last_revision).then_some(snapshot)
}

/// Install the close-to-tray behavior and the tray icon on the given window.
///
/// # Errors
/// When the subclass or tray icon cannot be installed.
pub fn install(window: HWND, tooltip: &str) -> Result<(), WindowHookInstallError> {
    install_core(window, Some(tooltip))
}

/// Install the lifecycle, shortcut, and event-driven wake bridge without a
/// notification-area icon or close-to-tray behavior.
///
/// This is the safe path for the `WFDIAG_NO_TRAY` investigation switch. The
/// native subclass is still required because it owns the UI-wake message; merely
/// skipping [`install`] would strand worker events once polling is removed.
pub fn install_without_tray(window: HWND) -> Result<(), WindowHookInstallError> {
    // A remount can follow a tray-enabled window in tests or diagnostics.
    // Never leave close-to-tray armed when there is no icon to restore from.
    set_close_to_tray(false);
    install_core(window, None)
}

fn install_core(window: HWND, tooltip: Option<&str>) -> Result<(), WindowHookInstallError> {
    if !instance::register_main_window(window) {
        return Err(WindowHookInstallError::core(
            "The Reactor main window handle is stale or does not belong to this process"
                .to_string(),
        ));
    }

    // SAFETY: the window belongs to this thread; comctl32 subclassing chains
    // to the previous procedure for every message not handled below.
    let ok = unsafe { SetWindowSubclass(window, Some(tray_subclass_proc), SUBCLASS_ID, 0) };
    if !ok.as_bool() {
        // Do not let worker threads post wake messages to a window that has no
        // matching subclass; Windows would accept those messages, but nobody
        // would clear the coalescing flag after consuming them.
        instance::unregister_main_window(window);
        // A worker can race the tiny interval between HWND registration and
        // SetWindowSubclass. Its PostMessage succeeds but the unhooked window
        // cannot clear the coalescing bit, so explicitly make a later retry
        // eligible to post a fresh wake.
        UI_WAKE_PENDING.store(false, Ordering::Release);
        return Err(WindowHookInstallError::core(
            "Windows refused the native window subclass installation",
        ));
    }
    if let Err(error) = install_keyboard_hook(window) {
        // Shortcut capture is part of the core native integration. Roll back
        // the otherwise healthy top hook so Reactor's bounded startup retry
        // can install both pieces as one coherent generation.
        unsafe {
            let _ = RemoveWindowSubclass(window, Some(tray_subclass_proc), SUBCLASS_ID);
        }
        instance::unregister_main_window(window);
        UI_WAKE_PENDING.store(false, Ordering::Release);
        return Err(WindowHookInstallError::core(error));
    }
    register_session(window);
    // Refresh only after the subclass is live. `refresh_window_state` posts a
    // wake on the first registration; posting before SetWindowSubclass would
    // leave `UI_WAKE_PENDING` stuck if subclass installation failed.
    refresh_window_state(window);
    if let Some(tooltip) = tooltip {
        add_tray_icon(window, tooltip).map_err(WindowHookInstallError::tray)
    } else {
        Ok(())
    }
}

/// Update the close-to-tray policy (wired to the settings toggle).
pub fn set_close_to_tray(enabled: bool) {
    set_lifecycle_flag(FLAG_CLOSE_TO_TRAY, enabled);
}

/// Publish whether the command palette currently owns local navigation keys.
pub fn set_palette_open(open: bool) {
    PALETTE_OPEN.store(open, Ordering::Release);
}

/// Arm or disarm Enter-to-send for the chat composer.
///
/// While armed, a bare Enter pressed inside a focused WinUI editable is
/// consumed and published as [`GlobalShortcutCommand::ComposerSend`] instead
/// of inserting a line break; Shift+Enter is never classified and reaches the
/// TextBox. The shell arms it only while the Assistant page is open with no
/// blocking overlay, so no other editable in the app is affected.
pub fn set_composer_send_armed(armed: bool) {
    COMPOSER_SEND_ARMED.store(armed, Ordering::Release);
}

/// Install the UI-thread callback invoked by [`post_ui_wake`].
///
/// The callback normally sends one lightweight drain message through
/// Reactor's local component sender. Replacing an existing callback is safe
/// during component remount; teardown should call [`clear_ui_wake_handler`].
pub fn set_ui_wake_handler(handler: impl Fn() + 'static) {
    UI_WAKE_HANDLER.with(|slot| *slot.borrow_mut() = Some(Rc::new(handler)));
    if native_signal_pending() {
        let _ = post_ui_wake();
    }
}

/// Remove the current UI-thread callback.
pub fn clear_ui_wake_handler() {
    UI_WAKE_HANDLER.with(|slot| slot.borrow_mut().take());
    UI_WAKE_PENDING.store(false, Ordering::Release);
}

/// Queue one event-driven callback on the Reactor window's UI thread.
///
/// This function is safe to call from backend workers. Repeated calls before
/// the window processes the message coalesce into a single wake.
#[must_use]
pub fn post_ui_wake() -> bool {
    // Coalesce repeated worker wakes into a single posted Win32 message.
    // `dispatch_ui_wake` clears the flag before draining, so any work queued
    // after drain begins will post a fresh wake.
    if UI_WAKE_PENDING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return true;
    }
    // Worker notifications must never enumerate desktop windows. The UI
    // thread discovers and registers the exact Reactor window during hook
    // installation; its initial lifecycle transition then drains anything
    // queued before registration.
    let Some(window) = instance::registered_main_window_hwnd() else {
        UI_WAKE_PENDING.store(false, Ordering::Release);
        return false;
    };
    if unsafe { PostMessageW(Some(window), ui_wake_message(), WPARAM(0), LPARAM(0)) }.is_err() {
        UI_WAKE_PENDING.store(false, Ordering::Release);
        return false;
    }
    true
}

fn dispatch_ui_wake() {
    // Clear first. Anything published while the callback/drain is running can
    // enqueue the next message and therefore cannot be stranded.
    UI_WAKE_PENDING.store(false, Ordering::Release);
    // Clone the UI-thread-only Rc and release the RefCell borrow before
    // invoking application code. This permits a callback to replace or clear
    // itself during component teardown without a re-entrant borrow panic.
    let handler = UI_WAKE_HANDLER.with(|slot| slot.borrow().clone());
    if let Some(handler) = handler {
        handler();
    }
}

fn native_signal_pending() -> bool {
    lifecycle_snapshot().revision != 0
        || TRAY_COMMAND.load(Ordering::Acquire) != TRAY_COMMAND_NONE
        || CLOSE_REQUEST.load(Ordering::Acquire) == CLOSE_ASKED
        || !shortcut_events().is_empty()
}

// One notification registration per HWND. Unregister before destruction
// and when Reactor replaces the top-level window.
fn register_session(window: HWND) {
    let previous = SESSION_OWNER.load(Ordering::Acquire);
    if previous == window.0 as isize {
        return;
    }
    if previous != 0 {
        unregister_session(HWND(previous as *mut _));
    }
    // SAFETY: this is the live, subclassed top-level HWND on the UI thread.
    if unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) }.is_ok() {
        SESSION_OWNER.store(window.0 as isize, Ordering::Release);
        set_lifecycle_flag(FLAG_SESSION_HOOK, true);
    }
}

fn unregister_session(window: HWND) {
    if SESSION_OWNER
        .compare_exchange(window.0 as isize, 0, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
    {
        // SAFETY: this HWND was successfully registered exactly once.
        let _ = unsafe { WTSUnRegisterSessionNotification(window) };
        update_lifecycle_flags(
            0,
            FLAG_SESSION_HOOK | INTERRUPT_FLAGS | FLAG_INDICATOR_FAILED,
        );
    }
}

/// The shell copies the icon, so the temporary HICON is released immediately.
/// A red disc means capturing, amber bars mean paused, including in high DPI.
fn recording_icon(mode: u8) -> Option<HICON> {
    let mut mask = [0xffu8; 32];
    let mut pixels = [0u8; 16 * 16 * 4];
    for y in 0..16usize {
        for x in 0..16usize {
            let d = (2 * x).abs_diff(15).pow(2) + (2 * y).abs_diff(15).pow(2);
            let color = if mode == CAPTURE_PAUSED {
                if !(2..14).contains(&y) || !matches!(x,3..=6|9..=12) {
                    continue;
                }
                [0x18, 0xb1, 0xff, 0xff]
            } else if d <= 155 {
                [0x36, 0x33, 0xe8, 0xff]
            } else if d <= 202 {
                [0xff; 4]
            } else {
                continue;
            };
            mask[y * 2 + x / 8] &= !(0x80 >> (x % 8));
            let start = (y * 16 + x) * 4;
            pixels[start..start + 4].copy_from_slice(&color);
        }
    }
    // SAFETY: 16x16 1-bpp AND and 32-bpp XOR buffers have exact scanline
    // sizes and remain alive through this synchronous copy.
    unsafe { CreateIcon(None, 16, 16, 1, 32, mask.as_ptr(), pixels.as_ptr()).ok() }
}

pub fn set_tray_recording(recording: bool, paused: bool) {
    let mode = if !recording {
        CAPTURE_IDLE
    } else if paused {
        CAPTURE_PAUSED
    } else {
        CAPTURE_ACTIVE
    };
    if TRAY_CAPTURE.swap(mode, Ordering::AcqRel) == mode {
        return;
    }
    refresh_capture_icon(mode);
}

fn refresh_capture_icon(mode: u8) {
    let handle = TRAY_ICON_OWNER.load(Ordering::Acquire);
    if handle == 0 || !lifecycle_flag_is_set(FLAG_TRAY_PRESENT) {
        return;
    }
    let icon = if mode == CAPTURE_IDLE {
        None
    } else {
        recording_icon(mode)
    };
    let mut data = NOTIFYICONDATAW {
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(u32::MAX),
        hWnd: HWND(handle as *mut _),
        uID: 1,
        uFlags: NIF_ICON | NIF_TIP,
        hIcon: icon.unwrap_or_else(tray_icon),
        szTip: [0; 128],
        ..Default::default()
    };
    let tooltip = match mode {
        CAPTURE_ACTIVE => "WFDiag · Recording a slowdown · right-click for controls",
        CAPTURE_PAUSED => "WFDiag · Recording paused · right-click to finish or discard",
        _ => TRAY_TOOLTIP
            .get()
            .map_or("WindowsForum Diagnostics", String::as_str),
    };
    let tip = encode_tray_tooltip(tooltip, data.szTip.len());
    data.szTip[..tip.len()].copy_from_slice(&tip);
    // SAFETY: only the existing WFDiag tray entry is changed. Never destroy
    // the shared normal icon. The local buffers outlive the shell call.
    let updated = unsafe {
        let ok = Shell_NotifyIconW(NIM_MODIFY, &data).as_bool();
        if let Some(icon) = icon {
            let _ = DestroyIcon(icon);
        }
        ok
    };
    set_lifecycle_flag(
        FLAG_INDICATOR_FAILED,
        !updated || (mode != CAPTURE_IDLE && icon.is_none()),
    );
}

/// Remove the tray icon (called before a real exit).
pub fn remove_tray_icon(window: HWND) {
    if !lifecycle_flag_is_set(FLAG_TRAY_PRESENT) {
        return;
    }
    let data = NOTIFYICONDATAW {
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(u32::MAX),
        hWnd: window,
        uID: 1,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
    TRAY_ICON_OWNER.store(0, std::sync::atomic::Ordering::Release);
    set_lifecycle_flag(FLAG_TRAY_PRESENT, false);
}

/// Take and clear a pending tray command, if any.
#[must_use]
pub fn take_tray_command() -> u8 {
    TRAY_COMMAND.swap(TRAY_COMMAND_NONE, Ordering::SeqCst)
}

/// Captured intent behind `TRAY_COMMAND_SHOW`: hide if the window was visible
/// when its menu entry was built, restore otherwise. Values mirror the
/// command sentinel style.
pub const TRAY_MENU_INTENT_SHOW: u8 = 0;
/// See [`TRAY_MENU_INTENT_SHOW`].
pub const TRAY_MENU_INTENT_HIDE: u8 = 1;

static TRAY_MENU_INTENT: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(TRAY_MENU_INTENT_SHOW);

/// Take and clear the captured show/hide intent for the pending
/// `TRAY_COMMAND_SHOW`.
#[must_use]
pub fn take_tray_menu_intent() -> u8 {
    TRAY_MENU_INTENT.swap(TRAY_MENU_INTENT_SHOW, Ordering::SeqCst)
}

/// Take the oldest captured shipping shortcut.
///
/// No raw window callback ever enters Reactor component state; the bounded
/// queue preserves rapid multi-key sequences until the component polls them.
#[must_use]
pub fn take_global_shortcut() -> Option<GlobalShortcutEvent> {
    // Never block: the queue is drained by a background poll loop that
    // retries on its next tick, so a contended miss costs nothing. The hook
    // side keeps the blocking lock, but its critical section is a push of a
    // few nanoseconds on the UI thread itself.
    let mut events = match SHORTCUT_EVENTS.try_lock() {
        Ok(events) => events,
        Err(std::sync::TryLockError::WouldBlock) => return None,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
    };
    let encoded = pop_shortcut_event(&mut events)?;
    decode_shortcut_event(encoded)
}

fn publish_global_shortcut(command: GlobalShortcutCommand, editable_focused: bool) {
    let encoded = encode_shortcut_event(GlobalShortcutEvent {
        command,
        editable_focused,
    });
    if encoded == 0 {
        return;
    }
    let mut events = shortcut_events();
    push_shortcut_event(&mut events, encoded);
    drop(events);
    let _ = post_ui_wake();
}

fn push_shortcut_event(events: &mut VecDeque<u16>, encoded: u16) {
    if events.len() == SHORTCUT_QUEUE_CAPACITY {
        // Prefer the newest complete interaction when auto-repeat floods the
        // queue. Remaining entries retain strict FIFO order.
        let _ = events.pop_front();
    }
    events.push_back(encoded);
}

fn pop_shortcut_event(events: &mut VecDeque<u16>) -> Option<u16> {
    events.pop_front()
}

fn shortcut_events() -> std::sync::MutexGuard<'static, VecDeque<u16>> {
    SHORTCUT_EVENTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn clear_global_shortcuts() {
    shortcut_events().clear();
}

fn encode_shortcut_event(event: GlobalShortcutEvent) -> u16 {
    let command = match event.command {
        GlobalShortcutCommand::TogglePalette => 1,
        GlobalShortcutCommand::Navigate(index @ 1..=6) => u16::from(index) + 1,
        GlobalShortcutCommand::Navigate(_) => return 0,
        GlobalShortcutCommand::ShowHelp => 8,
        GlobalShortcutCommand::QuickScan => 9,
        GlobalShortcutCommand::FullScan => 10,
        GlobalShortcutCommand::PalettePrevious => 11,
        GlobalShortcutCommand::PaletteNext => 12,
        GlobalShortcutCommand::PaletteExecute => 13,
        GlobalShortcutCommand::PaletteClose => 14,
        GlobalShortcutCommand::ComposerSend => 15,
    };
    command
        | if event.editable_focused {
            SHORTCUT_EDITABLE_FLAG
        } else {
            0
        }
}

fn decode_shortcut_event(encoded: u16) -> Option<GlobalShortcutEvent> {
    let command = match encoded & SHORTCUT_COMMAND_MASK {
        1 => GlobalShortcutCommand::TogglePalette,
        code @ 2..=7 => GlobalShortcutCommand::Navigate((code - 1) as u8),
        8 => GlobalShortcutCommand::ShowHelp,
        9 => GlobalShortcutCommand::QuickScan,
        10 => GlobalShortcutCommand::FullScan,
        11 => GlobalShortcutCommand::PalettePrevious,
        12 => GlobalShortcutCommand::PaletteNext,
        13 => GlobalShortcutCommand::PaletteExecute,
        14 => GlobalShortcutCommand::PaletteClose,
        15 => GlobalShortcutCommand::ComposerSend,
        _ => return None,
    };
    Some(GlobalShortcutEvent {
        command,
        editable_focused: encoded & SHORTCUT_EDITABLE_FLAG != 0,
    })
}

fn classify_global_shortcut(
    virtual_key: u32,
    modifiers: ShortcutModifiers,
) -> Option<GlobalShortcutCommand> {
    if modifiers.alt {
        return None;
    }
    if !modifiers.control && !modifiers.shift {
        return match virtual_key {
            0x26 => Some(GlobalShortcutCommand::PalettePrevious), // Up
            0x28 => Some(GlobalShortcutCommand::PaletteNext),     // Down
            0x0d => Some(GlobalShortcutCommand::PaletteExecute),  // Enter
            0x1b => Some(GlobalShortcutCommand::PaletteClose),    // Escape
            _ => None,
        };
    }
    if !modifiers.control {
        return None;
    }
    match (virtual_key, modifiers.shift) {
        (0x4b, false) => Some(GlobalShortcutCommand::TogglePalette), // K
        (key @ 0x31..=0x36, false) => Some(GlobalShortcutCommand::Navigate((key - 0x30) as u8)),
        (0xbf | 0x6f, false) => Some(GlobalShortcutCommand::ShowHelp), // OEM / or numpad /
        (0x51, true) => Some(GlobalShortcutCommand::QuickScan),        // Q
        (0x46, true) => Some(GlobalShortcutCommand::FullScan),         // F
        _ => None,
    }
}

fn key_is_down(virtual_key: i32) -> bool {
    (unsafe { GetKeyState(virtual_key) }) < 0
}

fn current_shortcut_modifiers() -> ShortcutModifiers {
    ShortcutModifiers {
        control: key_is_down(0x11),
        shift: key_is_down(0x10),
        alt: key_is_down(0x12),
    }
}

/// Publish a recognized chord and report whether XAML must not process the
/// same key. Palette-local navigation is consumed only while the palette owns
/// it; every application-wide chord continues through the native input path.
fn handle_key_down(virtual_key: u32, repeated: bool) -> bool {
    let Some(command) = classify_global_shortcut(virtual_key, current_shortcut_modifiers()) else {
        return false;
    };
    let palette_local = matches!(
        command,
        GlobalShortcutCommand::PalettePrevious
            | GlobalShortcutCommand::PaletteNext
            | GlobalShortcutCommand::PaletteExecute
            | GlobalShortcutCommand::PaletteClose
    );
    if palette_local && !PALETTE_OPEN.load(Ordering::Acquire) {
        // A bare Enter outside the palette sends the chat composer's text
        // while the shell has armed it and a WinUI editable has focus. The
        // key is consumed so the TextBox does not also insert a line break;
        // a held key is swallowed without re-sending.
        if command == GlobalShortcutCommand::PaletteExecute
            && COMPOSER_SEND_ARMED.load(Ordering::Acquire)
            && super::focus::editable_control_focused()
        {
            if !repeated {
                publish_global_shortcut(GlobalShortcutCommand::ComposerSend, true);
            }
            return true;
        }
        return false;
    }
    // Arrow-key repeat is useful while traversing an open palette. Every
    // application-wide chord is edge-triggered so holding Ctrl+K cannot
    // oscillate the palette or launch the same scan more than once.
    if repeated && !palette_local {
        return false;
    }
    publish_global_shortcut(command, focused_control_is_editable());
    palette_local
}

fn install_keyboard_hook(top_window: HWND) -> Result<(), String> {
    let top_window = top_window.0 as isize;
    let current = KEYBOARD_HOOK_STATE.with(|slot| *slot.borrow());
    if current.hook != 0 {
        // The hook is owned by the UI thread, not by an HWND. A Reactor
        // top-window replacement on the same thread only changes foreground
        // scoping; installing a second hook would duplicate every chord.
        KEYBOARD_HOOK_STATE.with(|slot| slot.borrow_mut().top_window = top_window);
        return Ok(());
    }

    // SAFETY: a zero module handle is valid for a hook procedure in this
    // executable when the hook is restricted to the current UI thread.
    let hook = unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD,
            Some(keyboard_hook_proc),
            None,
            GetCurrentThreadId(),
        )
    }
    .map_err(|error| format!("Windows refused the UI-thread keyboard hook: {error}"))?;

    KEYBOARD_HOOK_STATE.with(|slot| {
        *slot.borrow_mut() = KeyboardHookState {
            top_window,
            hook: hook.0 as isize,
        };
    });
    Ok(())
}

fn remove_keyboard_hook(top_window: HWND) {
    let top_window = top_window.0 as isize;
    let hook = KEYBOARD_HOOK_STATE.with(|slot| {
        let mut state = slot.borrow_mut();
        if state.top_window != top_window {
            return 0;
        }
        let hook = state.hook;
        *state = KeyboardHookState::default();
        hook
    });
    if hook != 0 {
        // SAFETY: top-window teardown runs on the thread that installed this
        // thread-specific hook.
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(hook as *mut std::ffi::c_void));
        }
    }
}

unsafe extern "system" fn keyboard_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Bit 31 is clear for key-down and set for key-up. Negative hook codes
    // must pass through untouched. Scope the chord to the foreground Reactor
    // window even though the hook itself is already confined to its UI thread.
    let bits = lparam.0 as usize;
    let key_down = (bits & (1_usize << 31)) == 0;
    let repeated = (bits & (1_usize << 30)) != 0;
    let owns_foreground = KEYBOARD_HOOK_STATE.with(|slot| {
        let state = slot.borrow();
        state.top_window != 0 && unsafe { GetForegroundWindow() }.0 as isize == state.top_window
    });
    // HC_ACTION is the only actionable notification. HC_NOREMOVE must chain:
    // the same message will be observed again when the pump actually removes
    // it, and publishing during both peeks would duplicate the shortcut.
    if code == 0 && key_down && owns_foreground && handle_key_down(wparam.0 as u32, repeated) {
        return LRESULT(1);
    }
    // SAFETY: the hook contract requires every event not exclusively consumed
    // by the open command palette to continue through the hook chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn focused_control_is_editable() -> bool {
    let focused = unsafe { GetFocus() };
    if focused.is_invalid() {
        return false;
    }
    let mut class_name = [0_u16; 128];
    let length = unsafe { GetClassNameW(focused, &mut class_name) };
    if length <= 0 {
        return false;
    }
    class_name_is_editable(&String::from_utf16_lossy(
        &class_name[..usize::try_from(length).unwrap_or_default()],
    ))
}

fn class_name_is_editable(class_name: &str) -> bool {
    let class_name = class_name.trim().to_ascii_lowercase();
    class_name == "edit"
        || class_name.starts_with("richedit")
        || class_name == "combobox"
        || class_name.contains("textbox")
        || class_name.contains("passwordbox")
}

/// Restore + foreground the window (tray Show, activation hand-off).
pub fn restore(window: HWND) {
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        } else {
            let _ = ShowWindow(window, SW_SHOW);
        }
        let _ = SetForegroundWindow(window);
    }
    refresh_window_state(window);
}

/// Hide the window to the tray (tray menu "Hide to tray").
pub fn hide(window: HWND) {
    unsafe {
        let _ = ShowWindow(window, SW_HIDE);
    }
    refresh_window_state(window);
}

fn add_tray_icon(window: HWND, tooltip: &str) -> Result<(), String> {
    // Remember the tooltip so a shell restart can re-add the icon (see
    // `tray_subclass_proc`). First tooltip wins; the app uses one constant.
    let _ = TRAY_TOOLTIP.set(tooltip.to_string());
    let mut data = NOTIFYICONDATAW {
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(u32::MAX),
        hWnd: window,
        uID: 1,
        // NIF_ICON is required for `hIcon` to be shown at all; without it the
        // notification area reserved a blank slot and the restore affordance
        // was invisible.
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: tray_callback_message(),
        hIcon: tray_icon(),
        szTip: [0; 128],
        ..Default::default()
    };
    let tip = encode_tray_tooltip(tooltip, data.szTip.len());
    data.szTip[..tip.len()].copy_from_slice(&tip);
    // SAFETY: data is fully initialized for NIM_ADD.
    let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
    if ok.as_bool() {
        TRAY_ICON_OWNER.store(window.0 as isize, std::sync::atomic::Ordering::Release);
        set_lifecycle_flag(FLAG_TRAY_PRESENT, true);
        let mode = TRAY_CAPTURE.load(Ordering::Acquire);
        if mode != CAPTURE_IDLE {
            refresh_capture_icon(mode);
        }
        Ok(())
    } else {
        Err("Windows refused the tray icon".to_string())
    }
}

/// NUL-terminated UTF-16 tray tooltip that fits `capacity` code units.
///
/// #221: the previous `encode_utf16().take(capacity - 1)` truncated the
/// *encoded* sequence, so a tooltip long enough to be cut mid-astral-character
/// left a lone high surrogate as the last unit — an ill-formed UTF-16 string
/// that the notification area renders as U+FFFD or drops. Truncating on a Rust
/// `char` boundary first makes that unrepresentable: a `char` is either wholly
/// included or wholly excluded.
fn encode_tray_tooltip(tooltip: &str, capacity: usize) -> Vec<u16> {
    let limit = capacity.saturating_sub(1);
    let mut encoded: Vec<u16> = Vec::with_capacity(limit + 1);
    for character in tooltip.chars() {
        if encoded.len() + character.len_utf16() > limit {
            break;
        }
        let mut buffer = [0_u16; 2];
        encoded.extend_from_slice(character.encode_utf16(&mut buffer));
    }
    encoded.push(0);
    encoded
}

/// The process-wide tray icon. `Shell_NotifyIconW` copies the icon, so the
/// handle is loaded once and reused across add/remove cycles. Stored as a
/// `usize` because raw `HICON` wrappers are not `Sync`.
fn tray_icon() -> windows::Win32::UI::WindowsAndMessaging::HICON {
    static TRAY_ICON: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let handle = *TRAY_ICON.get_or_init(|| load_app_icon().0 as usize);
    windows::Win32::UI::WindowsAndMessaging::HICON(handle as *mut core::ffi::c_void)
}

static TRAY_TOOLTIP: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The HWND that added the live tray icon (`0` when none). The icon is bound
/// to that HWND in the notification area, so a superseded window must still
/// take it down when it is destroyed (2026-09-03 audit).
static TRAY_ICON_OWNER: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Remove the tray icon only when `window` owns the live one.
fn remove_tray_icon_owned_by(window: HWND) {
    let owner = TRAY_ICON_OWNER.load(std::sync::atomic::Ordering::Acquire);
    if owner != 0 && owner == window.0 as isize {
        remove_tray_icon(window);
    }
}

/// `TaskbarCreated` is broadcast whenever the shell restarts (Explorer crash,
/// shell relaunch, some DPI changes). Without re-adding the icon,
/// close-to-tray would keep hiding the window with no restore affordance.
fn taskbar_created_message() -> u32 {
    static TASKBAR_CREATED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *TASKBAR_CREATED.get_or_init(|| {
        // SAFETY: registers a well-known window message; no side effects.
        let registered = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if registered == 0 {
            // Registration failed: match nothing. 0 is WM_NULL, which the
            // shell itself posts after every TrackPopupMenu — a 0 here would
            // cycle the tray on every menu message. u32::MAX degrades to
            // "never re-add on shell restart", the honest failure mode for a
            // broadcast that cannot be re-synthesized privately.
            u32::MAX
        } else {
            registered
        }
    })
}

/// Re-add the tray icon after a shell restart. A no-op when the icon was
/// never installed or the re-add is refused; in the latter case the lifecycle
/// flag stays clear so close-to-tray degrades to a real close (matching the
/// install-time failure policy) instead of hiding the window into nothing.
fn restore_tray_icon_after_shell_restart(window: HWND) {
    if !lifecycle_flag_is_set(FLAG_TRAY_PRESENT) {
        return;
    }
    remove_tray_icon(window);
    if let Some(tooltip) = TRAY_TOOLTIP.get() {
        let _ = add_tray_icon(window, tooltip);
    }
}

/// The executable's WFDiag icon resource, or the default application icon.
fn load_app_icon() -> windows::Win32::UI::WindowsAndMessaging::HICON {
    unsafe {
        if let Ok(module) = GetModuleHandleW(None) {
            let instance = HINSTANCE(module.0);
            // MAKEINTRESOURCEW(id): integer resources are represented by a
            // pointer whose high word is zero. `LoadIconW` selects the best
            // image from the embedded multi-resolution icon group.
            let resource = PCWSTR::from_raw(usize::from(APP_ICON_RESOURCE_ID) as *const u16);
            if let Ok(icon) = LoadIconW(Some(instance), resource) {
                return icon;
            }
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

unsafe extern "system" fn tray_subclass_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _context: usize,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            let visible = unsafe { IsWindowVisible(window) }.as_bool();
            match close_action(CloseFacts {
                forced: FORCE_CLOSE.swap(false, Ordering::SeqCst),
                close_to_tray: lifecycle_flag_is_set(FLAG_CLOSE_TO_TRAY),
                tray_present: lifecycle_flag_is_set(FLAG_TRAY_PRESENT),
                visible,
                shell_closes: SHELL_CLOSES.load(Ordering::Acquire),
                already_asked: CLOSE_REQUEST.load(Ordering::Acquire) != CLOSE_IDLE,
            }) {
                CloseAction::Hide => {
                    // Hide to the tray instead of closing; the tray menu's
                    // Exit sets FORCE_CLOSE so the next close is real.
                    unsafe {
                        let _ = ShowWindow(window, SW_HIDE);
                    }
                    refresh_window_state(window);
                    return LRESULT(0);
                }
                // The shell stops the engine first and then closes for real.
                // If it cannot be told, the window closes now instead.
                CloseAction::AskShell if ask_shell_to_close() => return LRESULT(0),
                CloseAction::AskShell | CloseAction::Close => {}
            }
        }
        // The session is ending for certain. Nothing else will run, so wait
        // here for the History writes already queued.
        WM_ENDSESSION if wparam.0 != 0 => run_exit_flush(),
        WM_WTSSESSION_CHANGE if instance::is_registered_main_window(window) => {
            match wparam.0 as u32 {
                WTS_SESSION_LOCK => set_lifecycle_flag(FLAG_LOCKED, true),
                WTS_SESSION_UNLOCK => set_lifecycle_flag(FLAG_LOCKED, false),
                WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => {
                    set_lifecycle_flag(FLAG_DISCONNECTED, true)
                }
                WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => {
                    set_lifecycle_flag(FLAG_DISCONNECTED, false)
                }
                _ => {}
            }
        }
        WM_POWERBROADCAST if instance::is_registered_main_window(window) => match wparam.0 as u32 {
            PBT_APMSUSPEND => set_lifecycle_flag(FLAG_SLEEP, true),
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL => {
                set_lifecycle_flag(FLAG_SLEEP, false)
            }
            _ => {}
        },
        WM_DESTROY => unregister_session(window),
        WM_SHOWWINDOW => {
            let shown = wparam.0 != 0;
            set_lifecycle_flag(FLAG_VISIBLE, shown);
            if !shown {
                set_lifecycle_flag(FLAG_FOCUSED, false);
            }
        }
        WM_SIZE => {
            set_lifecycle_flag(FLAG_MINIMIZED, wparam.0 as u32 == SIZE_MINIMIZED);
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
            if !DISPLAY_CHANGED.swap(true, Ordering::AcqRel) {
                let _ = post_ui_wake();
            }
        }
        WM_ACTIVATE => {
            let activation = (wparam.0 & 0xffff) as u32;
            set_lifecycle_flag(FLAG_FOCUSED, activation != WA_INACTIVE);
        }
        WM_WINDOWPOSCHANGED => {
            // Covers visibility changes made through SetWindowPos paths that
            // do not emit WM_SHOWWINDOW, and records the actual outcome if
            // Windows foreground-lock policy rejects an activation request.
            refresh_window_state(window);
        }
        // #201: registered ids are runtime values, so these are guard arms
        // rather than constant patterns.
        message if message == tray_callback_message() => {
            // lParam carries the mouse event for tray callback icons.
            let mouse_event = lparam.0 as u32;
            const WM_LBUTTONUP: u32 = 0x0202;
            const WM_RBUTTONUP: u32 = 0x0205;
            if mouse_event == WM_LBUTTONUP {
                // Left click always means "restore".
                TRAY_MENU_INTENT.store(TRAY_MENU_INTENT_SHOW, Ordering::SeqCst);
                TRAY_COMMAND.store(TRAY_COMMAND_SHOW, Ordering::SeqCst);
                let _ = post_ui_wake();
            } else if mouse_event == WM_RBUTTONUP {
                show_tray_menu(window);
            }
            return LRESULT(0);
        }
        message if message == taskbar_created_message() => {
            restore_tray_icon_after_shell_restart(window);
            // The shell's broadcast expects normal message processing.
            return unsafe { DefSubclassProc(window, message, wparam, lparam) };
        }
        message if message == ui_wake_message() => {
            dispatch_ui_wake();
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            unregister_session(window);
            // A replaced top-level HWND can finish destroying after its
            // successor is registered. Only the current generation owns the
            // shared hook, tray, wake handler, shortcut queue, and lifecycle.
            remove_tray_icon_owned_by(window);
            super::focus::clear_pre_palette_focus();
            super::focus::clear_theme_brushes();
            if instance::is_registered_main_window(window) {
                remove_keyboard_hook(window);
                instance::unregister_main_window(window);
                clear_global_shortcuts();
                clear_ui_wake_handler();
                update_lifecycle_flags(0, WINDOW_STATE_FLAGS);
            }
            // Win32 requires subclasses to remove themselves before the
            // underlying window storage disappears. All other messages keep
            // chaining through DefSubclassProc below.
            unsafe {
                let _ = RemoveWindowSubclass(window, Some(tray_subclass_proc), SUBCLASS_ID);
            }
        }
        _ => {}
    }
    // SAFETY: the subclass contract hands the original procedure back for
    // every message we do not fully handle.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

fn show_tray_menu(window: HWND) {
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        if menu.is_invalid() {
            return;
        }
        let visible = IsWindowVisible(window).as_bool();
        // Snapshot the intended action NOW: the command is drained later, and
        // re-deciding from live visibility at drain time can invert against
        // the label the user just read (e.g. a WM_SHOWWINDOW from the scan
        // restore path lands in between).
        TRAY_MENU_INTENT.store(
            if visible {
                TRAY_MENU_INTENT_HIDE
            } else {
                TRAY_MENU_INTENT_SHOW
            },
            Ordering::SeqCst,
        );
        let show_label: Vec<u16> = if visible {
            "Hide to tray"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect()
        } else {
            "Show".encode_utf16().chain(std::iter::once(0)).collect()
        };
        let quick_label: Vec<u16> = "Quick Scan"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let exit_label: Vec<u16> = "Exit".encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: the menu is owned by this scope; text pointers outlive
        // each AppendMenuW call.
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_SHOW as usize,
            PCWSTR(show_label.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_QUICK_SCAN as usize,
            PCWSTR(quick_label.as_ptr()),
        );
        let capture = TRAY_CAPTURE.load(Ordering::Acquire);
        if capture != CAPTURE_IDLE {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let flags = if capture == CAPTURE_PAUSED {
                MF_STRING | MF_GRAYED
            } else {
                MF_STRING
            };
            let _ = AppendMenuW(menu, flags, MENU_MARK as usize, w!("Mark slowdown"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_FINISH as usize, w!("Stop recording"));
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                MENU_DISCARD as usize,
                w!("Discard recording"),
            );
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_EXIT as usize,
            PCWSTR(exit_label.as_ptr()),
        );

        // The tray click arrives on the window's thread; foreground first so
        // the menu dismisses on outside clicks.
        let _ = SetForegroundWindow(window);
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        // With TPM_RETURNCMD the chosen menu id comes back in the BOOL.
        // #202: TPM_NONOTIFY suppresses the WM_COMMAND that TPM_RETURNCMD
        // already makes redundant — without it a pick can be handled twice,
        // once here and once in the subclass's WM_COMMAND arm.
        let chosen = TrackPopupMenu(
            menu,
            TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
            cursor.x,
            cursor.y,
            None,
            window,
            None,
        );
        let _ = DestroyMenu(menu);
        // #202: the documented tray-menu recipe. Without a benign message
        // after TrackPopupMenu the notification-area menu can stay on screen
        // after the click that dismissed it.
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        // #202: map through the same table the WM_COMMAND arm uses. The old
        // `chosen.0 as u8` truncating cast silently turned any menu id above
        // 255 into an unrelated tray command, and only worked at all because
        // the menu ids and the tray command values happen to coincide today.
        if let Some(command) = tray_command_for_menu_id(u32::try_from(chosen.0).unwrap_or_default())
        {
            if command == TRAY_COMMAND_QUICK_SCAN {
                // Match the shipping Tauri flow: surface the scan before the
                // component receives the command. This is safe while hidden
                // because install registered this exact HWND independently of
                // its visibility.
                restore(window);
            }
            TRAY_COMMAND.store(command, Ordering::SeqCst);
            let _ = post_ui_wake();
        }
    }
}

/// The single mapping from popup-menu id to tray command (#202).
///
/// Both the `TPM_RETURNCMD` return value and the `WM_COMMAND` arm go through
/// this, so the two paths cannot drift and neither can invent a command from
/// an id that is not on the menu.
fn tray_command_for_menu_id(menu_id: u32) -> Option<u8> {
    match menu_id {
        MENU_SHOW => Some(TRAY_COMMAND_SHOW),
        MENU_QUICK_SCAN => Some(TRAY_COMMAND_QUICK_SCAN),
        MENU_EXIT => Some(TRAY_COMMAND_EXIT),
        MENU_MARK => Some(TRAY_COMMAND_MARK),
        MENU_FINISH => Some(TRAY_COMMAND_FINISH),
        MENU_DISCARD => Some(TRAY_COMMAND_DISCARD),
        _ => None,
    }
}

/// Arm a real close for the next WM_CLOSE, bypassing close-to-tray once.
pub fn request_forced_close() {
    FORCE_CLOSE.store(true, Ordering::SeqCst);
}

/// Disarm a close bypass when Reactor rejected the corresponding close
/// request. This prevents a later ordinary title-bar close from unexpectedly
/// exiting instead of honoring close-to-tray.
pub fn cancel_forced_close() {
    FORCE_CLOSE.store(false, Ordering::SeqCst);
}

/// Hand real closes to the shell (an engine is running) or back to the
/// window (there is none, or it has been stopped).
pub fn set_shell_closes(enabled: bool) {
    SHELL_CLOSES.store(enabled, Ordering::Release);
}

/// Install or remove what runs when Windows ends the session.
pub fn set_exit_flush(flush: Option<Box<dyn Fn() + Send>>) {
    *EXIT_FLUSH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = flush;
}

fn run_exit_flush() {
    let flush = EXIT_FLUSH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(flush) = flush.as_ref() {
        flush();
    }
}

/// Whether the window asked the shell to close it. Taking the request makes
/// the shell responsible for it.
pub fn take_close_request() -> bool {
    CLOSE_REQUEST
        .compare_exchange(
            CLOSE_ASKED,
            CLOSE_RUNNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

/// The shell could not close the window after all. The next close asks again.
pub fn abandon_close_request() {
    CLOSE_REQUEST.store(CLOSE_IDLE, Ordering::Release);
}

fn ask_shell_to_close() -> bool {
    if CLOSE_REQUEST
        .compare_exchange(CLOSE_IDLE, CLOSE_ASKED, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    if post_ui_wake() {
        return true;
    }
    CLOSE_REQUEST.store(CLOSE_IDLE, Ordering::Release);
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseAction {
    /// Close-to-tray: keep running, out of sight.
    Hide,
    /// Swallow this message and let the shell stop the engine, then close.
    AskShell,
    /// Let the window close now.
    Close,
}

#[derive(Clone, Copy, Debug)]
struct CloseFacts {
    /// The shell armed this close itself.
    forced: bool,
    close_to_tray: bool,
    tray_present: bool,
    visible: bool,
    /// An engine is running, so a real close is the shell's to perform.
    shell_closes: bool,
    /// An earlier close is still with the shell.
    already_asked: bool,
}

/// What one `WM_CLOSE` does. A window must never become impossible to
/// close: a second close while the shell still holds the first goes through.
fn close_action(facts: CloseFacts) -> CloseAction {
    if facts.forced {
        return CloseAction::Close;
    }
    if facts.close_to_tray && facts.tray_present && facts.visible {
        return CloseAction::Hide;
    }
    if facts.shell_closes && !facts.already_asked {
        return CloseAction::AskShell;
    }
    CloseAction::Close
}

fn refresh_window_state(window: HWND) {
    let mut set = FLAG_REGISTERED;
    if unsafe { IsWindowVisible(window) }.as_bool() {
        set |= FLAG_VISIBLE;
    }
    if unsafe { IsIconic(window) }.as_bool() {
        set |= FLAG_MINIMIZED;
    }
    if unsafe { GetForegroundWindow() } == window {
        set |= FLAG_FOCUSED;
    }
    update_lifecycle_flags(set, WINDOW_STATE_FLAGS & !set);
}

fn lifecycle_flag_is_set(flag: u16) -> bool {
    (LIFECYCLE_STATE.load(Ordering::Acquire) as u16 & flag) != 0
}

fn set_lifecycle_flag(flag: u16, value: bool) {
    if value {
        update_lifecycle_flags(flag, 0);
    } else {
        update_lifecycle_flags(0, flag);
    }
}

fn update_lifecycle_flags(set: u16, clear: u16) -> bool {
    let mut current = LIFECYCLE_STATE.load(Ordering::Acquire);
    loop {
        let next = next_lifecycle_word(current, set, clear);
        if next == current {
            return false;
        }
        match LIFECYCLE_STATE.compare_exchange_weak(
            current,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                let _ = post_ui_wake();
                return true;
            }
            Err(observed) => current = observed,
        }
    }
}

fn next_lifecycle_word(current: u64, set: u16, clear: u16) -> u64 {
    let current_flags = (current & STATE_FLAGS_MASK) as u16;
    let next_flags = (current_flags | set) & !clear;
    if next_flags == current_flags {
        return current;
    }
    let next_revision = (current >> STATE_REVISION_SHIFT).wrapping_add(1);
    (next_revision << STATE_REVISION_SHIFT) | u64::from(next_flags)
}

fn decode_lifecycle_word(word: u64) -> WindowLifecycleSnapshot {
    let flags = (word & STATE_FLAGS_MASK) as u16;
    WindowLifecycleSnapshot {
        revision: word >> STATE_REVISION_SHIFT,
        registered: flags & FLAG_REGISTERED != 0,
        visible: flags & FLAG_VISIBLE != 0,
        minimized: flags & FLAG_MINIMIZED != 0,
        focused: flags & FLAG_FOCUSED != 0,
        tray_icon_present: flags & FLAG_TRAY_PRESENT != 0,
        interrupted: flags & INTERRUPT_FLAGS != 0,
        recording_controls: flags & (FLAG_TRAY_PRESENT | FLAG_SESSION_HOOK | FLAG_INDICATOR_FAILED)
            == (FLAG_TRAY_PRESENT | FLAG_SESSION_HOOK),
        close_to_tray_enabled: flags & FLAG_CLOSE_TO_TRAY != 0,
    }
}

/// Colour the caption buttons to contrast with the shell's title bar.
/// Returns `false` until the main window is registered; the caller retries.
pub fn set_caption_button_colors(active: [u8; 4], inactive: [u8; 4]) -> bool {
    instance::main_window_hwnd().is_some_and(|window| {
        super::focus::set_caption_button_colors(window.0 as isize, active, inactive)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_tooltip_never_splits_a_surrogate_pair() {
        // 128 is the real szTip capacity; a NUL always terminates the value.
        const CAPACITY: usize = 128;
        // Each emoji is two UTF-16 units, so 64 of them exactly fill the
        // buffer and the 64th would have had to be cut in half.
        let astral = "\u{1F600}".repeat(80);
        let encoded = encode_tray_tooltip(&astral, CAPACITY);
        assert_eq!(encoded.last(), Some(&0));
        assert!(encoded.len() <= CAPACITY);
        assert_eq!(
            String::from_utf16(&encoded[..encoded.len() - 1]).expect("well-formed UTF-16"),
            "\u{1F600}".repeat((CAPACITY - 1) / 2)
        );
    }

    #[test]
    fn tray_tooltip_keeps_short_text_intact_and_terminated() {
        let encoded = encode_tray_tooltip("WindowsForum Diagnostics", 128);
        assert_eq!(encoded.last(), Some(&0));
        assert_eq!(
            String::from_utf16_lossy(&encoded[..encoded.len() - 1]),
            "WindowsForum Diagnostics"
        );
    }

    #[test]
    fn tray_menu_ids_map_only_to_shipping_commands() {
        assert_eq!(tray_command_for_menu_id(MENU_MARK), Some(TRAY_COMMAND_MARK));
        assert_eq!(
            tray_command_for_menu_id(MENU_FINISH),
            Some(TRAY_COMMAND_FINISH)
        );
        assert_eq!(
            tray_command_for_menu_id(MENU_DISCARD),
            Some(TRAY_COMMAND_DISCARD)
        );
        assert_eq!(tray_command_for_menu_id(MENU_SHOW), Some(TRAY_COMMAND_SHOW));
        assert_eq!(
            tray_command_for_menu_id(MENU_QUICK_SCAN),
            Some(TRAY_COMMAND_QUICK_SCAN)
        );
        assert_eq!(tray_command_for_menu_id(MENU_EXIT), Some(TRAY_COMMAND_EXIT));
        // The truncating `as u8` cast this replaced mapped 0x100 + id back
        // onto a real command; the table cannot (#202).
        for rejected in [0, 4, 0x100, 0x101, 0x102, u32::from(u16::MAX)] {
            assert_eq!(tray_command_for_menu_id(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn tray_capture_requires_notifications_and_survives_independent_interruptions() {
        let tray = next_lifecycle_word(0, FLAG_TRAY_PRESENT, 0);
        assert!(!decode_lifecycle_word(tray).recording_controls);
        let ready = next_lifecycle_word(tray, FLAG_SESSION_HOOK, 0);
        assert!(decode_lifecycle_word(ready).recording_controls);
        let interrupted = next_lifecycle_word(ready, FLAG_SLEEP | FLAG_LOCKED, 0);
        assert!(decode_lifecycle_word(interrupted).interrupted);
        let awake = next_lifecycle_word(interrupted, 0, FLAG_SLEEP);
        assert!(decode_lifecycle_word(awake).interrupted);
        let restored = next_lifecycle_word(awake, FLAG_INDICATOR_FAILED, FLAG_LOCKED);
        assert!(!decode_lifecycle_word(restored).interrupted);
        assert!(!decode_lifecycle_word(restored).recording_controls);
    }

    #[test]
    fn lifecycle_word_updates_flags_and_revision_atomically() {
        let initial = next_lifecycle_word(0, FLAG_REGISTERED | FLAG_VISIBLE | FLAG_FOCUSED, 0);
        let shown = decode_lifecycle_word(initial);
        assert_eq!(shown.revision, 1);
        assert!(shown.registered);
        assert!(shown.visible);
        assert!(shown.focused);
        assert!(!shown.minimized);

        let hidden = next_lifecycle_word(initial, 0, FLAG_VISIBLE | FLAG_FOCUSED);
        let hidden = decode_lifecycle_word(hidden);
        assert_eq!(hidden.revision, 2);
        assert!(hidden.registered);
        assert!(!hidden.visible);
        assert!(!hidden.focused);
    }

    #[test]
    fn unchanged_lifecycle_state_does_not_advance_revision() {
        let current = next_lifecycle_word(0, FLAG_REGISTERED | FLAG_VISIBLE, 0);
        assert_eq!(
            next_lifecycle_word(current, FLAG_REGISTERED | FLAG_VISIBLE, FLAG_MINIMIZED),
            current
        );
    }

    #[test]
    fn tray_and_policy_are_part_of_the_coherent_snapshot() {
        let word = next_lifecycle_word(0, FLAG_TRAY_PRESENT | FLAG_CLOSE_TO_TRAY, 0);
        let snapshot = decode_lifecycle_word(word);
        assert!(snapshot.tray_icon_present);
        assert!(snapshot.close_to_tray_enabled);
        assert!(!snapshot.registered);
    }

    #[test]
    fn window_teardown_preserves_tray_policy_but_clears_window_state() {
        let word = next_lifecycle_word(
            0,
            WINDOW_STATE_FLAGS | FLAG_TRAY_PRESENT | FLAG_CLOSE_TO_TRAY,
            0,
        );
        let word = next_lifecycle_word(word, 0, WINDOW_STATE_FLAGS | FLAG_TRAY_PRESENT);
        let snapshot = decode_lifecycle_word(word);
        assert!(!snapshot.registered);
        assert!(!snapshot.visible);
        assert!(!snapshot.minimized);
        assert!(!snapshot.focused);
        assert!(!snapshot.tray_icon_present);
        assert!(snapshot.close_to_tray_enabled);
    }

    fn facts() -> CloseFacts {
        CloseFacts {
            forced: false,
            close_to_tray: true,
            tray_present: true,
            visible: true,
            shell_closes: false,
            already_asked: false,
        }
    }

    #[test]
    fn close_to_tray_never_hides_an_unrecoverable_window() {
        use CloseAction::{Close, Hide};
        assert_eq!(close_action(facts()), Hide);
        for unrecoverable in [
            CloseFacts {
                tray_present: false,
                ..facts()
            },
            CloseFacts {
                forced: true,
                ..facts()
            },
            CloseFacts {
                visible: false,
                ..facts()
            },
            CloseFacts {
                close_to_tray: false,
                ..facts()
            },
        ] {
            assert_eq!(close_action(unrecoverable), Close, "{unrecoverable:?}");
        }
    }

    #[test]
    fn a_real_close_goes_to_the_shell_only_while_an_engine_runs() {
        use CloseAction::{AskShell, Close, Hide};
        let real = CloseFacts {
            close_to_tray: false,
            shell_closes: true,
            ..facts()
        };
        // The default title-bar close, and a close of a window in the tray.
        assert_eq!(close_action(real), AskShell);
        assert_eq!(
            close_action(CloseFacts {
                close_to_tray: true,
                visible: false,
                ..real
            }),
            AskShell
        );
        // Close-to-tray still wins while the window can be brought back.
        assert_eq!(
            close_action(CloseFacts {
                close_to_tray: true,
                ..real
            }),
            Hide
        );
        // The shell's own close, after it stopped the engine.
        assert_eq!(
            close_action(CloseFacts {
                forced: true,
                ..real
            }),
            Close
        );
        // No engine yet, or the engine could not start.
        assert_eq!(
            close_action(CloseFacts {
                shell_closes: false,
                ..real
            }),
            Close
        );
        // The shell still holds an earlier close: never trap the user.
        assert_eq!(
            close_action(CloseFacts {
                already_asked: true,
                ..real
            }),
            Close
        );
    }

    #[test]
    fn a_close_request_is_taken_once_and_can_be_asked_again_after_a_refusal() {
        // No window is registered in a unit test, so the wake cannot be
        // posted: the request is withdrawn and the window closes by itself.
        abandon_close_request();
        assert!(!ask_shell_to_close());
        assert!(!take_close_request());
        CLOSE_REQUEST.store(CLOSE_ASKED, Ordering::Release);
        assert!(native_signal_pending());
        assert!(take_close_request());
        assert!(!take_close_request(), "one request, one close");
        assert_eq!(CLOSE_REQUEST.load(Ordering::Acquire), CLOSE_RUNNING);
        abandon_close_request();
        assert_eq!(CLOSE_REQUEST.load(Ordering::Acquire), CLOSE_IDLE);
    }

    #[test]
    fn the_session_end_flush_runs_only_while_installed() {
        use std::sync::atomic::AtomicUsize;
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        run_exit_flush();
        assert_eq!(RUNS.load(Ordering::SeqCst), 0);
        set_exit_flush(Some(Box::new(|| {
            RUNS.fetch_add(1, Ordering::SeqCst);
        })));
        run_exit_flush();
        assert_eq!(RUNS.load(Ordering::SeqCst), 1);
        set_exit_flush(None);
        run_exit_flush();
        assert_eq!(RUNS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn shipping_shortcuts_require_the_exact_modifier_shapes() {
        let ctrl = ShortcutModifiers {
            control: true,
            ..ShortcutModifiers::default()
        };
        let ctrl_shift = ShortcutModifiers {
            control: true,
            shift: true,
            alt: false,
        };
        assert_eq!(
            classify_global_shortcut(0x4b, ctrl),
            Some(GlobalShortcutCommand::TogglePalette)
        );
        for (key, index) in (0x31..=0x36).zip(1..=6) {
            assert_eq!(
                classify_global_shortcut(key, ctrl),
                Some(GlobalShortcutCommand::Navigate(index))
            );
        }
        assert_eq!(
            classify_global_shortcut(0xbf, ctrl),
            Some(GlobalShortcutCommand::ShowHelp)
        );
        assert_eq!(
            classify_global_shortcut(0x6f, ctrl),
            Some(GlobalShortcutCommand::ShowHelp)
        );
        assert_eq!(
            classify_global_shortcut(0x51, ctrl_shift),
            Some(GlobalShortcutCommand::QuickScan)
        );
        assert_eq!(
            classify_global_shortcut(0x46, ctrl_shift),
            Some(GlobalShortcutCommand::FullScan)
        );
        for (key, command) in [
            (0x26, GlobalShortcutCommand::PalettePrevious),
            (0x28, GlobalShortcutCommand::PaletteNext),
            (0x0d, GlobalShortcutCommand::PaletteExecute),
            (0x1b, GlobalShortcutCommand::PaletteClose),
        ] {
            assert_eq!(
                classify_global_shortcut(key, ShortcutModifiers::default()),
                Some(command)
            );
        }

        assert_eq!(
            classify_global_shortcut(0x4b, ShortcutModifiers::default()),
            None
        );
        assert_eq!(classify_global_shortcut(0x4b, ctrl_shift), None);
        assert_eq!(
            classify_global_shortcut(
                0x4b,
                ShortcutModifiers {
                    control: true,
                    shift: false,
                    alt: true,
                }
            ),
            None
        );
        assert_eq!(classify_global_shortcut(0x37, ctrl), None);
    }

    #[test]
    fn shortcut_handoff_preserves_command_and_editable_evidence() {
        for event in [
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::TogglePalette,
                editable_focused: true,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::Navigate(6),
                editable_focused: false,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::ShowHelp,
                editable_focused: true,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::QuickScan,
                editable_focused: false,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::FullScan,
                editable_focused: false,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::PalettePrevious,
                editable_focused: true,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::PaletteNext,
                editable_focused: true,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::PaletteExecute,
                editable_focused: true,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::PaletteClose,
                editable_focused: true,
            },
            GlobalShortcutEvent {
                command: GlobalShortcutCommand::ComposerSend,
                editable_focused: true,
            },
        ] {
            assert_eq!(
                decode_shortcut_event(encode_shortcut_event(event)),
                Some(event)
            );
        }
        assert_eq!(
            encode_shortcut_event(GlobalShortcutEvent {
                command: GlobalShortcutCommand::Navigate(7),
                editable_focused: false,
            }),
            0
        );
        assert_eq!(decode_shortcut_event(0), None);
    }

    #[test]
    fn shortcut_handoff_preserves_rapid_navigation_then_execution_order() {
        let mut queue = VecDeque::new();
        push_shortcut_event(
            &mut queue,
            encode_shortcut_event(GlobalShortcutEvent {
                command: GlobalShortcutCommand::PaletteNext,
                editable_focused: true,
            }),
        );
        push_shortcut_event(
            &mut queue,
            encode_shortcut_event(GlobalShortcutEvent {
                command: GlobalShortcutCommand::PaletteExecute,
                editable_focused: true,
            }),
        );
        assert_eq!(
            decode_shortcut_event(pop_shortcut_event(&mut queue).unwrap_or_default()),
            Some(GlobalShortcutEvent {
                command: GlobalShortcutCommand::PaletteNext,
                editable_focused: true,
            })
        );
        assert_eq!(
            decode_shortcut_event(pop_shortcut_event(&mut queue).unwrap_or_default()),
            Some(GlobalShortcutEvent {
                command: GlobalShortcutCommand::PaletteExecute,
                editable_focused: true,
            })
        );
        assert_eq!(pop_shortcut_event(&mut queue), None);
    }

    #[test]
    fn shortcut_handoff_is_bounded_and_keeps_the_newest_events() {
        let previous = encode_shortcut_event(GlobalShortcutEvent {
            command: GlobalShortcutCommand::PalettePrevious,
            editable_focused: false,
        });
        let next = encode_shortcut_event(GlobalShortcutEvent {
            command: GlobalShortcutCommand::PaletteNext,
            editable_focused: false,
        });
        let mut queue = VecDeque::new();
        push_shortcut_event(&mut queue, previous);
        for _ in 0..SHORTCUT_QUEUE_CAPACITY {
            push_shortcut_event(&mut queue, next);
        }
        assert_eq!(queue.len(), SHORTCUT_QUEUE_CAPACITY);
        assert_eq!(
            decode_shortcut_event(pop_shortcut_event(&mut queue).unwrap_or_default())
                .map(|event| event.command),
            Some(GlobalShortcutCommand::PaletteNext)
        );
    }

    #[test]
    fn editable_hwnd_classes_are_detected_conservatively() {
        for class_name in ["Edit", "RICHEDIT50W", "ComboBox", "Windows.TextBox"] {
            assert!(class_name_is_editable(class_name), "{class_name}");
        }
        for class_name in [
            "Button",
            "WinUIDesktopWin32WindowClass",
            "Microsoft.UI.Content.DesktopChildSiteBridge",
        ] {
            assert!(!class_name_is_editable(class_name), "{class_name}");
        }
    }
}
