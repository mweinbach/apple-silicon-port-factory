//! Guest-local Win64 `win32u.dll` activation-object lifecycle, configuration,
//! and foreground-redirection syscalls (`win32u::act298`), plus `user32.dll`
//! `-noname` ordinal forwards (`#2633`, `#2647`, `#2648`).
//!
//! # Implemented exports (5 `win32u.dll` syscalls + 3 `user32.dll` `-noname` ordinals)
//! - `win32u!NtUserCreateActivationObject(hwnd: HWND, cookie: *const u64, out_luid: *mut LUID) -> BOOL`
//!   (direct target of `user32!#2633` `-noname CreateActivationObject`):
//!   - Rejects `hwnd == NULL` with `ERROR_INVALID_PARAMETER (87)`.
//!   - Performs checked unaligned read of the 8-byte `cookie` (`ERROR_NOACCESS (998)` on fault).
//!   - Validates `hwnd` is a live, non-desktop, non-destroying, job-allowed window owned
//!     by the calling thread (`_HMPkheFromObjectWorker->pOwner == W32GetCurrentThread()`,
//!     otherwise `ERROR_INVALID_PARAMETER (87)`).
//!   - Validates `out_luid` is writable for 8 bytes (`ERROR_NOACCESS (998)` on fault).
//!   - Allocates a fresh non-zero `LUID`, inserts a `CActivationObject` with initial state
//!     `AO_STATE_ACTIVATABLE (0x1)`, writes `out_luid` unaligned, and returns `TRUE`
//!     preserving `LastError`.
//! - `win32u!NtUserConfigureActivationObject(p_luid: *const LUID, reason: u32, behavior: u32, mask: u32, value: u32) -> BOOL`
//!   (direct target of `user32!#2647` `-noname ConfigureActivationObject`):
//!   - Checked unaligned read of 8-byte `p_luid` (`ERROR_INVALID_PARAMETER (87)` on fault).
//!   - Retail `(reason, behavior)` gate:
//!     - `reason == 0 && behavior == 0` (`AOSCR_SYSTEM` / `AOCB_DEFAULT`): allowed directly.
//!     - `reason == 0 && behavior == 1` (`AOCB_NO_ACTIVATION_EVENTS`): requires live object
//!       (`ERROR_INVALID_PARAMETER`), matching owner PID (`ERROR_ACCESS_DENIED`), live
//!       revalidated `HWND` (`ERROR_INVALID_PARAMETER`), and current-process AO foreground
//!       ownership (`CheckProcessForeground(pid)`, else `ERROR_ACCESS_DENIED`).
//!     - `reason == 1` (`AOSCR_INPUT`): retail `IsCurrentProcessDwm()` gate (`ERROR_ACCESS_DENIED`,
//!       since `win32-rt` never hosts `dwm.exe`).
//!     - Any other `reason`/`behavior`: `ERROR_INVALID_PARAMETER (87)`.
//!   - Looks up `LUID` (`ERROR_NOT_FOUND (1168)` when absent), applies bit 0 (`ACTIVATABLE`)
//!     and bit 1 (`NO_SYSTEM_ACTIVATION`) before evaluating bit 2 (`FOREGROUND`), follows
//!     single-hop `redirection_luid` (self-healing if target vanished), rejects non-activatable
//!     or already-foreground targets with `ERROR_INVALID_STATE (5023)` (`STATUS_INVALID_STATE_TRANSITION`),
//!     and drives real guest foreground transitions (`ClipCursor(NULL)` + guest window activation /
//!     deactivation when `behavior == 0`, quiet AO handoff + `ClipCursor(NULL)` when `behavior == 1`).
//! - `win32u!NtUserDestroyActivationObject(p_luid: *const LUID) -> BOOL`
//!   (direct target of `user32!#2648` `-noname DestroyActivationObject`):
//!   - Checked unaligned read of 8-byte `p_luid` (`ERROR_INVALID_PARAMETER (87)` on fault).
//!   - Absent `LUID`: returns `TRUE` preserving `LastError` (retail `DestroyActivationObject`
//!     initializes `status = STATUS_SUCCESS` and succeeds when absent).
//!   - Owned by another thread: fails with `FALSE` + `ERROR_ACCESS_DENIED (5)`.
//!   - Owned by calling thread: removes object; if foreground, zaps foreground (`ClipCursor(NULL)`
//!     and deactivates the guest window when active) and returns `TRUE` preserving `LastError`.
//! - `win32u!NtUserSetForegroundRedirectionForActivationObject(p_src: *const LUID, p_dst: *const LUID) -> BOOL`:
//!   - Checked unaligned reads of both 8-byte `LUID`s (`ERROR_INVALID_PARAMETER (87)` on fault).
//!   - Absent `src`: `FALSE` + `ERROR_NOT_FOUND (1168)`.
//!   - Zero `dst` (`{0, 0}`): clears `src.redirection_luid` and returns `TRUE`.
//!   - Non-zero absent `dst`: `FALSE` + `ERROR_INVALID_PARAMETER (87)`.
//!   - Non-zero live `dst`: stores `src.redirection_luid = dst`; if `src` is currently foreground
//!     and `dst` is activatable, immediately transfers foreground to `dst` (single-hop redirect
//!     resolution) via `SetForeground(..., reason=0, behavior=0)` and returns `TRUE` preserving
//!     `LastError`.
//! - `win32u!NtUserQueryActivationObject(p_luid: *const LUID, out_info: *mut ActivationObjectInformation) -> BOOL`:
//!   - Checked unaligned read of 8-byte `p_luid` first (`ERROR_INVALID_PARAMETER (87)` on fault).
//!   - Looks up `LUID` in `AO_STATE` with no thread or process ownership requirement; absent `LUID`
//!     returns `FALSE` + `ERROR_NOT_FOUND (1168)` before probing `out_info`.
//!   - Checks `out_info` is writable for 16 bytes (`ERROR_INVALID_PARAMETER (87)` on fault),
//!     writes unaligned `{ cookie: u64 (+0), state: u32 (+8), group_id: u32 = 1 (+12) }`, and
//!     returns `TRUE` preserving `LastError`.
//!
//! # Withheld candidates (verified retail PE/PDB evidence; zero guesses)
//! - `NtUserCreateActivationGroup`, `NtUserDestroyActivationGroup`:
//!   - Removed in Windows 11 (`win32u_22000_x64.dll`, `win32u_22621_x64.dll`, `win32u.dll`
//!     `10.0.26100.863`, `win32k.sys` `10.0.26100.863`, `win32kbase.sys` `10.0.26100.863`).
//!   - In Windows 10 `10.0.19041.1526` `win32kbase.sys` (`PDB 79576A998A0C9DD76C4807FAFC6F05B71`),
//!     both exports are ICF-folded to a single constant-`FALSE` stub at RVA `0x1321e0`.
//!     Intentionally withheld (do not replace constant-false group syscalls; `ntuser_a.c`
//!     lines 585-586 continue to assert both remain blocked Wine stubs).
//! - `user32` ordinal `#2646` (Windows 10 `QueryActivationObject`):
//!   - Not declared in Wine 12 `user32.spec` (skips `#2645` -> `#2647`) and absent (`0x0`) in
//!     Windows 11 `user32.dll` (`10.0.26100.712`, `10.0.28000.1516`).
//! - `user32` ordinal `#2328` for `SetForegroundRedirectionForActivationObject`:
//!   - **NOT assigned** due to verified ordinal reuse: `10.0.10240` `user32.dll` exported
//!     `SetWindowCompositionAttribute` at auto-assigned ordinal `2328`, while `10.0.26100.712`
//!     / `10.0.28000.1516` auto-assigned `2328` to `SetForegroundRedirectionForActivationObject`
//!     and Wine 12 `user32.spec:1046` keeps it commented out (`# @ stub`).
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 10 `10.0.19041.1526` `win32kbase.sys` + `win32kbase.pdb`
//!   (`79576A998A0C9DD76C4807FAFC6F05B71`):
//!   - `NtUserQueryActivationObject` (`0xaf840..0xaf90c`): reads unaligned 8-byte `LUID` first
//!     (`0xaf874..0xaf896`, SEH `0xaf8a0` -> `UserSetLastError(0x57)` = `87`), calls
//!     `CActivationObjectManager::QueryActivationObject` (`0x8234c..0x823f8`, no ownership check;
//!     absent -> `STATUS_NOT_FOUND (0xC0000225)` -> `0x111ebc` `RtlNtStatusToDosError` ->
//!     `ERROR_NOT_FOUND (1168)` before probing output), writes 16-byte `_tagActivationObjectInformation`
//!     unaligned (`0xaf8c6..0xaf8dc` `movdqu`, SEH `0xaf8e6` -> `UserSetLastError(0x57)` = `87`),
//!     and returns `TRUE` preserving `LastError`.
//!   - `_tagActivationObjectInformation` layout (16 bytes): `+0` `u64` cookie
//!     (`CActivationObject+0x48`), `+8` `u32` state (`CActivationObject+0x50`), `+12` `u32` group id
//!     (`GetContainingGroupIdFromActivationObject` `0x8240c`, default group id `1` created in
//!     `CActivationObjectManager::CActivationObjectManager` `0x977ad` and bound on creation at
//!     `0x81c2d`).
//!   - `NtUserCreateActivationGroup` / `NtUserDestroyActivationGroup`: ICF-folded constant `FALSE`
//!     at RVA `0x1321e0`.
//! - Windows 11 `10.0.26100.863` `win32kbase.sys` (`reference-pexk4xyk/win32kbase.sys`) +
//!   `win32kbase.pdb` (`6D76500C9E5AA59812CC93815DB95EA2`):
//!   - `NtUserCreateActivationObject` (`0x10300..0x10443`, SEH filters `0x25420a` / `0x254236`
//!     -> `0x1024c4` `UserSetLastError(RtlNtStatusToDosError(exc))`),
//!     `CActivationObjectManager::CreateActivationObject` (`0x1044c..0x10570`:
//!     `HMValidateHandleNoSecure(hwnd, -1)` + `_HMPkheFromObjectWorker->pOwner == W32GetCurrentThread()`),
//!     `CActivationObject::Create` (`0x10570..0x106a2`: `ZwAllocateLocallyUniqueId`, body `0x50`,
//!     initial state `+0x38 = 1`, cookie `+0x30`, hwnd `+0x48`).
//!   - `NtUserConfigureActivationObject` (`0x1463c0..0x146598`, SEH `0x254f1b` -> target `0x14645f`
//!     `UserSetLastError(0x57)`), `ForegroundManagement::ConfigureActivationObject` (`0x1465a0`),
//!     `CActivationObjectManager::ConfigureActivationObject` (`0x146608..0x146716`),
//!     `CActivationObjectManager::SetForeground` (`0x1c6bf4..0x1c6de1`, returns `0xC000A003`
//!     `STATUS_INVALID_STATE_TRANSITION` -> `ERROR_INVALID_STATE (5023)`),
//!     `CActivationObjectManager::ZapForeground` (`0x1c6f60..0x1c702f`),
//!     `ForegroundChangeTracker::~ForegroundChangeTracker` (`0x16150..0x161be` -> `CCursorClip::ClearClip()`),
//!     `ForegroundManagement::CheckProcessForeground` (`0x1c6930..0x1c699f`).
//!   - `NtUserDestroyActivationObject` (`0x146110..0x1461fa`, SEH `0x254ee9` -> target `0x1461d4`
//!     `UserSetLastError(0x57)`), `CActivationObjectManager::DestroyActivationObject`
//!     (`0x146200..0x1463b1`: absent -> `STATUS_SUCCESS`, wrong thread -> `0xC0000022`).
//!   - `NtUserSetForegroundRedirectionForActivationObject` (`0x1d64c0..0x1d65d5`, SEH `0x255839`
//!     -> target `0x1d65b1` `UserSetLastError(0x57)`),
//!     `CActivationObjectManager::SetForegroundRedirectionLuid` (`0x1c6dec..0x1c6f55`: absent src
//!     `0xC0000225`, absent non-zero dst `0xC000000D`, live handoff when `src & 4` and `dst & 1`).
//!   - `CActivationObjectManager::OnThreadTermination` (`0x15f9c..0x16148`, called from
//!     `xxxDestroyThreadInfo` `0x1a5869`): removes thread-owned AOs and zaps foreground.
//! - Retail `win32k.sys` `10.0.26100.863` (`6F6F5421...`): `W32pArgumentTable` = 4 stack bytes
//!   (5 args) for `NtUserConfigureActivationObject`, 0 stack bytes (<= 4 args) for the other 3.
//! - Retail `win32u.dll` (`22000`, `22621`, `26100.863`) and `user32.dll` (`10.0.10240`,
//!   `10.0.26100.712`, `10.0.28000.1516`): `#2633`, `#2647`, `#2648` are strictly `-noname`
//!   (absent/0 in `10240`, zero historical reuse) and tail-jump directly to `win32u.dll`.
//!
//! # Lock ordering
//! `AO_STATE` is a strict leaf lock: it is never held while calling into `user32::window`,
//! `user32::input`, `user32::cursor`, `user32::message`, `advapi32`, or any guest callback.

use crate::kernel32::process;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{cursor, guest, input, message, set_error, window, wm, ws, LPARAM};
use std::cell::Cell;
use std::collections::HashMap;
use std::ptr::null;
use std::sync::{Arc, LazyLock, Mutex, Weak};

/// Win64 `LUID` (8 bytes, little-endian `LowPart` + `HighPart`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LUID {
    pub low_part: u32,
    pub high_part: i32,
}

impl LUID {
    #[inline]
    fn to_u64(self) -> u64 {
        (self.low_part as u64) | ((self.high_part as u32 as u64) << 32)
    }

    #[inline]
    fn from_u64(v: u64) -> Self {
        Self {
            low_part: v as u32,
            high_part: (v >> 32) as u32 as i32,
        }
    }
}

/// Retail `_tagActivationObjectInformation` (16 bytes, `win32kbase.sys` `10.0.19041.1526`
/// `CActivationObjectManager::QueryActivationObject` RVA `0x8234c`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActivationObjectInformation {
    pub cookie: u64,
    pub state: u32,
    pub group_id: u32,
}

const _: () = assert!(std::mem::size_of::<ActivationObjectInformation>() == 16);

/// Retail `ACTIVATION_OBJECT_STATE` bit flags (`CActivationObject+0x38` in 26100, `+0x50` in 19041).
const AO_STATE_ACTIVATABLE: u32 = 0x1;
const AO_STATE_NO_SYSTEM_ACTIVATION: u32 = 0x2;
const AO_STATE_FOREGROUND: u32 = 0x4;

/// Default activation group ID created by `CActivationObjectManager::CActivationObjectManager`
/// (`win32kbase.sys` `10.0.19041.1526` RVA `0x977ad`) and bound to every live AO (`0x81c2d`).
const DEFAULT_ACTIVATION_GROUP_ID: u32 = 1;

/// Retail `ACTIVATIONOBJECTSTATECHANGE_REASON` values (`NtUserConfigureActivationObject`).
const AOSCR_SYSTEM: u32 = 0;
const AOSCR_INPUT: u32 = 1;

/// Retail `ACTIVATION_OBJECT_CONFIG_BEHAVIOR` values (`NtUserConfigureActivationObject`).
const AOCB_DEFAULT: u32 = 0;
const AOCB_NO_ACTIVATION_EVENTS: u32 = 1;

/// Win32 DOS error for `STATUS_INVALID_STATE_TRANSITION (0xC000A003)`.
const ERROR_INVALID_STATE: u32 = 5023;

const WA_INACTIVE: usize = 0;
const MAX_ACTIVATION_OBJECTS: usize = 4096;
const MAX_ANCESTOR_DEPTH: usize = 64;
const MAX_TRANSITION_DEPTH: u32 = 8;

#[derive(Clone)]
struct ActivationObject {
    hwnd: usize,
    owner: Weak<window::Window>,
    owner_tid: u32,
    owner_pid: u32,
    cookie: u64,
    state: u32,
    redirection_luid: u64,
}

#[derive(Default)]
struct ActivationManager {
    objects: HashMap<u64, ActivationObject>,
    foreground: Option<u64>,
}

static AO_STATE: LazyLock<Mutex<ActivationManager>> =
    LazyLock::new(|| Mutex::new(ActivationManager::default()));

thread_local! {
    static TRANSITION_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

struct DepthGuard;

impl DepthGuard {
    fn enter() -> Option<Self> {
        TRANSITION_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_TRANSITION_DEPTH {
                None
            } else {
                d.set(cur + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        TRANSITION_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

enum ForegroundTransition {
    None,
    Activate {
        target_luid: u64,
        target_hwnd: usize,
        target_owner: Weak<window::Window>,
        target_tid: u32,
        quiet: bool,
    },
    Zap {
        old_hwnd: usize,
        old_owner: Weak<window::Window>,
        old_tid: u32,
        send_messages: bool,
    },
}

#[inline]
unsafe fn read_guest_u64(ptr: *const u64) -> Option<u64> {
    if !guest::valid(ptr as usize, std::mem::size_of::<u64>(), false) {
        return None;
    }
    Some(ptr.read_unaligned())
}

#[inline]
unsafe fn read_guest_luid(ptr: *const LUID) -> Option<u64> {
    if !guest::valid(ptr as usize, std::mem::size_of::<LUID>(), false) {
        return None;
    }
    Some(ptr.read_unaligned().to_u64())
}

fn live_window(owner: &Weak<window::Window>, hwnd: usize, expected_tid: u32) -> Option<Arc<window::Window>> {
    let win = window::get(hwnd)?;
    if owner.as_ptr() != Arc::as_ptr(&win) || win.tid != expected_tid {
        return None;
    }
    if win.data().destroying {
        return None;
    }
    Some(win)
}

fn top_level_of(hwnd: usize) -> usize {
    let mut cur = hwnd;
    for _ in 0..MAX_ANCESTOR_DEPTH {
        let Some(w) = window::get(cur) else {
            return 0;
        };
        let d = w.data();
        if d.destroying || d.message_only {
            return 0;
        }
        if (d.style & ws::CHILD) == 0 {
            return cur;
        }
        cur = d.parent;
    }
    0
}

fn on_owner_thread(tid: u32, f: impl FnOnce() + Send + 'static) {
    if tid == teb::thread_id() {
        f();
    } else if let Some(q) = message::queue_of(tid) {
        q.call(f);
    }
}

/// Retail `ForegroundManagement::CheckProcessForeground` (`win32kbase.sys` `0x1c6930`).
fn is_process_foreground(st: &ActivationManager, pid: u32) -> bool {
    let Some(fg_luid) = st.foreground else {
        return false;
    };
    st.objects
        .get(&fg_luid)
        .is_some_and(|obj| obj.owner_pid == pid)
}

/// Executes retail `CActivationObjectManager::SetForeground` (`0x1c6bf4..0x1c6de1`)
/// under `AO_STATE`. Caller must apply any returned `ForegroundTransition` outside `AO_STATE`.
fn set_foreground_locked(
    st: &mut ActivationManager,
    initial_luid: u64,
    reason: u32,
    behavior: u32,
) -> Result<ForegroundTransition, u32> {
    let mut target_luid = initial_luid;

    // Single-hop foreground redirection resolution (`0x1c6c10..0x1c6c39`).
    // If the redirect target no longer exists, self-heal by clearing redirection_luid.
    let redir = st
        .objects
        .get(&initial_luid)
        .map_or(0, |o| o.redirection_luid);
    if redir != 0 {
        if st.objects.contains_key(&redir) {
            target_luid = redir;
        } else if let Some(src) = st.objects.get_mut(&initial_luid) {
            src.redirection_luid = 0;
        }
    }

    let target_state = st
        .objects
        .get(&target_luid)
        .map(|o| o.state)
        .ok_or(err::ERROR_NOT_FOUND)?;

    // Reject already-foreground, disallowed-for-reason-1, or non-activatable targets
    // with STATUS_INVALID_STATE_TRANSITION (0xC000A003 -> ERROR_INVALID_STATE 5023).
    if (target_state & AO_STATE_FOREGROUND) != 0
        || (reason == AOSCR_INPUT && (target_state & AO_STATE_NO_SYSTEM_ACTIVATION) != 0)
        || (target_state & AO_STATE_ACTIVATABLE) == 0
    {
        return Err(ERROR_INVALID_STATE);
    }

    if let Some(prev_luid) = st.foreground {
        if let Some(prev) = st.objects.get_mut(&prev_luid) {
            prev.state &= !AO_STATE_FOREGROUND;
        }
    }

    let target = st
        .objects
        .get_mut(&target_luid)
        .ok_or(err::ERROR_NOT_FOUND)?;
    target.state |= AO_STATE_FOREGROUND;
    let target_hwnd = target.hwnd;
    let target_owner = target.owner.clone();
    let target_tid = target.owner_tid;
    st.foreground = Some(target_luid);

    Ok(ForegroundTransition::Activate {
        target_luid,
        target_hwnd,
        target_owner,
        target_tid,
        quiet: behavior == AOCB_NO_ACTIVATION_EVENTS,
    })
}

/// Executes retail `CActivationObjectManager::ZapForeground` (`0x1c6f60..0x1c702f`)
/// under `AO_STATE`. Caller must apply the returned `ForegroundTransition` outside `AO_STATE`.
fn zap_foreground_locked(st: &mut ActivationManager, send_messages: bool) -> ForegroundTransition {
    let Some(old_luid) = st.foreground.take() else {
        return ForegroundTransition::None;
    };
    let Some(old) = st.objects.get_mut(&old_luid) else {
        return ForegroundTransition::None;
    };
    old.state &= !AO_STATE_FOREGROUND;
    ForegroundTransition::Zap {
        old_hwnd: old.hwnd,
        old_owner: old.owner.clone(),
        old_tid: old.owner_tid,
        send_messages,
    }
}

/// Applies guest-observable foreground side effects strictly outside `AO_STATE`:
/// - Clears guest cursor clip (`CCursorClip::ClearClip()` from `~ForegroundChangeTracker`).
/// - When not quiet / not in TLS teardown, activates or deactivates the live guest window
///   with strict handle & state revalidation across synchronous `WndProc` callbacks.
unsafe fn apply_transition(transition: ForegroundTransition) {
    let _err_guard = LastErrorGuard::save();
    match transition {
        ForegroundTransition::None => {}
        ForegroundTransition::Activate {
            target_luid,
            target_hwnd,
            target_owner,
            target_tid,
            quiet,
        } => {
            // Retail ForegroundChangeTracker::~ForegroundChangeTracker (`0x161ad`):
            // unconditionally releases cursor clip on foreground AO change.
            let _ = cursor::ClipCursor(null());
            if quiet {
                return;
            }
            let Some(_depth) = DepthGuard::enter() else {
                return;
            };
            if live_window(&target_owner, target_hwnd, target_tid).is_none() {
                return;
            }
            let top = top_level_of(target_hwnd);
            if top == 0 {
                return;
            }
            let Some(top_win) = window::get(top) else {
                return;
            };
            let top_tid = top_win.tid;
            let top_weak = Arc::downgrade(&top_win);
            drop(top_win);

            on_owner_thread(top_tid, move || {
                let still_fg = {
                    let st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
                    st.foreground == Some(target_luid)
                };
                if !still_fg
                    || live_window(&target_owner, target_hwnd, target_tid).is_none()
                    || live_window(&top_weak, top, top_tid).is_none()
                {
                    return;
                }
                input::set_active_window(top, false);
                // Post-callback revalidation: if a synchronous WM_NCACTIVATE/WM_ACTIVATE
                // callback destroyed `top` or moved foreground to another activation object,
                // keep guest ACTIVE/FOCUS coherent with the surviving foreground window.
                let still_fg_after = {
                    let st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
                    st.foreground == Some(target_luid)
                };
                if live_window(&top_weak, top, top_tid).is_none()
                    && (input::active_window() == top || input::focus_window() == top)
                {
                    input::zap_active_and_focus();
                    cursor::update_state();
                } else if !still_fg_after && input::focus_window() == top {
                    let cur_active = input::active_window();
                    if cur_active != top {
                        input::set_focus(cur_active);
                    }
                }
            });
        }
        ForegroundTransition::Zap {
            old_hwnd,
            old_owner,
            old_tid,
            send_messages,
        } => {
            let _ = cursor::ClipCursor(null());
            if !send_messages {
                return;
            }
            let Some(_depth) = DepthGuard::enter() else {
                return;
            };
            if live_window(&old_owner, old_hwnd, old_tid).is_none() {
                return;
            }
            let old_top = top_level_of(old_hwnd);
            if old_top == 0 || input::active_window() != old_top {
                return;
            }
            let Some(top_win) = window::get(old_top) else {
                return;
            };
            let top_tid = top_win.tid;
            let top_weak = Arc::downgrade(&top_win);
            drop(top_win);

            on_owner_thread(top_tid, move || {
                let still_zapped = {
                    let st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
                    st.foreground.is_none()
                };
                if !still_zapped
                    || input::active_window() != old_top
                    || live_window(&top_weak, old_top, top_tid).is_none()
                {
                    return;
                }
                input::zap_active_and_focus();
                if live_window(&top_weak, old_top, top_tid).is_some() {
                    message::send_message(old_top, wm::NCACTIVATE, 0, 0);
                }
                if input::active_window() == 0
                    && AO_STATE.lock().unwrap_or_else(|e| e.into_inner()).foreground.is_none()
                    && live_window(&top_weak, old_top, top_tid).is_some()
                {
                    message::send_message(old_top, wm::ACTIVATE, WA_INACTIVE, 0 as LPARAM);
                }
                if input::active_window() == 0 && input::focus_window() == old_top {
                    input::set_focus(0);
                }
                cursor::update_state();
            });
        }
    }
}

/// Retires all activation objects owned by `tid` on thread teardown, matching
/// retail `win32kbase!CActivationObjectManager::OnThreadTermination` (`0x15f9c`,
/// called from `xxxDestroyThreadInfo` `0x1a5869`).
///
/// Safe during TLS / queue detachment (`user32::message::detach_queue`): never
/// invokes guest callbacks or touches thread-local storage.
pub(crate) fn retire_activation_thread(tid: u32) {
    if tid == 0 {
        return;
    }
    retire_matching(|o| o.owner_tid == tid);
}

pub(crate) fn retire_activation_window(hwnd: usize) {
    retire_matching(|o| o.hwnd == hwnd);
}

fn retire_matching(retire: impl Fn(&ActivationObject) -> bool) {
    let zapped = {
        let mut st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let fg_owned = st
            .foreground
            .and_then(|l| st.objects.get(&l))
            .is_some_and(&retire);
        if fg_owned {
            st.foreground = None;
        }
        st.objects.retain(|_, o| !retire(o));
        fg_owned
    };
    // TLS may already be going away. Do not construct a LastErrorGuard or
    // deliver activation messages when a thread or window disappears.
    if zapped {
        unsafe { cursor::ClipCursor(null()) };
    }
}

/// Creates a Win64 activation object bound to a calling-thread `HWND` and 64-bit
/// cookie, returning its unique `LUID` (`win32kbase!NtUserCreateActivationObject`
/// `10.0.26100.863` RVA `0x10300`; direct target of `user32!#2633`).
pub unsafe extern "win64" fn NtUserCreateActivationObject(
    hwnd: HWND,
    cookie: *const u64,
    out_luid: *mut LUID,
) -> BOOL {
    let h = hwnd as usize;
    if h == 0 {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let Some(cookie_val) = read_guest_u64(cookie) else {
        set_error(err::ERROR_NOACCESS);
        return FALSE;
    };

    if h == window::DESKTOP_HWND || !process::job_allows_session_handle(h) {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let tid = teb::thread_id();
    let Some(win) = window::get(h) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let valid_owner = win.tid == tid && !win.data().destroying;
    let weak_owner = Arc::downgrade(&win);
    drop(win);
    if !valid_owner {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    if !guest::valid(out_luid as usize, std::mem::size_of::<LUID>(), true) {
        set_error(err::ERROR_NOACCESS);
        return FALSE;
    }

    let raw_luid = {
        let _err_guard = LastErrorGuard::save();
        let mut id = 0u64;
        if crate::advapi32::AllocateLocallyUniqueId(&mut id) == FALSE || id == 0 {
            id = 0;
        }
        id
    };
    if raw_luid == 0 {
        set_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }

    let pid = std::process::id();
    let result = window::with_live_window(h, |live| {
        if !std::ptr::eq(live, weak_owner.as_ptr()) || live.data().destroying {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if st.objects.len() >= MAX_ACTIVATION_OBJECTS || st.objects.try_reserve(1).is_err() {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        st.objects.insert(
            raw_luid,
            ActivationObject {
                hwnd: h,
                owner: weak_owner,
                owner_tid: tid,
                owner_pid: pid,
                cookie: cookie_val,
                state: AO_STATE_ACTIVATABLE,
                redirection_luid: 0,
            },
        );
        out_luid.write_unaligned(LUID::from_u64(raw_luid));
        Ok(())
    });
    if let Err(code) = result.unwrap_or(Err(err::ERROR_INVALID_PARAMETER)) {
        set_error(code);
        return FALSE;
    }
    log::trace!(
        "NtUserCreateActivationObject: hwnd={h:#x}, cookie={cookie_val:#x}, luid={raw_luid:#x}"
    );
    TRUE
}

/// Configures activation state flags (`ACTIVATABLE=0x1`, `NO_SYSTEM_ACTIVATION=0x2`,
/// `FOREGROUND=0x4`) on an existing activation object (`win32kbase!NtUserConfigureActivationObject`
/// `10.0.26100.863` RVA `0x1463c0`; direct target of `user32!#2647`).
pub unsafe extern "win64" fn NtUserConfigureActivationObject(
    p_luid: *const LUID,
    reason: u32,
    behavior: u32,
    mask: u32,
    value: u32,
) -> BOOL {
    let Some(luid) = read_guest_luid(p_luid) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    // Retail access & parameter gate (`0x14646b..0x146582`).
    match reason {
        AOSCR_SYSTEM => match behavior {
            AOCB_DEFAULT => {}
            AOCB_NO_ACTIVATION_EVENTS => {
                let current_pid = std::process::id();
                let precheck = {
                    let st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
                    st.objects.get(&luid).map(|obj| {
                        (
                            obj.owner_pid,
                            obj.hwnd,
                            obj.owner.clone(),
                            obj.owner_tid,
                        )
                    })
                };
                let Some((owner_pid, hwnd, owner_weak, owner_tid)) = precheck else {
                    set_error(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                };
                if owner_pid != current_pid {
                    set_error(err::ERROR_ACCESS_DENIED);
                    return FALSE;
                }
                if live_window(&owner_weak, hwnd, owner_tid).is_none() {
                    set_error(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
            }
            _ => {
                set_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        },
        AOSCR_INPUT => {
            // Retail `0x1464e5`: strictly gated on `IsCurrentProcessDwm()`.
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        _ => {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    }

    let transition = {
        let mut st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(old_state) = st.objects.get(&luid).map(|o| o.state) else {
            set_error(err::ERROR_NOT_FOUND);
            return FALSE;
        };

        if behavior == AOCB_NO_ACTIVATION_EVENTS && !is_process_foreground(&st, std::process::id()) {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        let desired = (old_state & !mask) | (value & mask);
        let diff = desired ^ old_state;

        // Retail (`0x1466be..0x146706`) updates bits 0 and 1 before evaluating bit 2.
        if (diff & (AO_STATE_ACTIVATABLE | AO_STATE_NO_SYSTEM_ACTIVATION)) != 0 {
            if let Some(obj) = st.objects.get_mut(&luid) {
                if (diff & AO_STATE_ACTIVATABLE) != 0 {
                    obj.state ^= AO_STATE_ACTIVATABLE;
                }
                if (diff & AO_STATE_NO_SYSTEM_ACTIVATION) != 0 {
                    obj.state ^= AO_STATE_NO_SYSTEM_ACTIVATION;
                }
            }
        }

        if (diff & AO_STATE_FOREGROUND) == 0 {
            ForegroundTransition::None
        } else if (old_state & AO_STATE_FOREGROUND) == 0 {
            match set_foreground_locked(&mut st, luid, reason, behavior) {
                Ok(t) => t,
                Err(code) => {
                    set_error(code);
                    return FALSE;
                }
            }
        } else {
            zap_foreground_locked(&mut st, behavior != AOCB_NO_ACTIVATION_EVENTS)
        }
    };

    apply_transition(transition);
    TRUE
}

/// Destroys a calling-thread-owned activation object by `LUID`, zapping foreground
/// if it was active (`win32kbase!NtUserDestroyActivationObject` `10.0.26100.863`
/// RVA `0x146110`; direct target of `user32!#2648`).
pub unsafe extern "win64" fn NtUserDestroyActivationObject(p_luid: *const LUID) -> BOOL {
    let Some(luid) = read_guest_luid(p_luid) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    let tid = teb::thread_id();
    let transition = {
        let mut st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(owner_tid) = st.objects.get(&luid).map(|o| o.owner_tid) else {
            // Retail `DestroyActivationObject` (`0x14621a`/`0x146259`): absent LUID
            // returns STATUS_SUCCESS (TRUE) preserving LastError.
            return TRUE;
        };
        if owner_tid != tid {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        let was_fg = st
            .objects
            .get(&luid)
            .is_some_and(|o| (o.state & AO_STATE_FOREGROUND) != 0);
        let t = if was_fg {
            zap_foreground_locked(&mut st, true)
        } else {
            ForegroundTransition::None
        };
        if let Some(removed) = st.objects.remove(&luid) {
            log::trace!(
                "NtUserDestroyActivationObject: luid={luid:#x}, hwnd={:#x}, cookie={:#x}",
                removed.hwnd,
                removed.cookie
            );
        }
        t
    };

    apply_transition(transition);
    TRUE
}

/// Sets or clears a foreground-redirection target `LUID` on an activation object
/// (`win32kbase!NtUserSetForegroundRedirectionForActivationObject` `10.0.26100.863`
/// RVA `0x1d64c0`).
pub unsafe extern "win64" fn NtUserSetForegroundRedirectionForActivationObject(
    p_src: *const LUID,
    p_dst: *const LUID,
) -> BOOL {
    let Some(src_luid) = read_guest_luid(p_src) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(dst_luid) = read_guest_luid(p_dst) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    let transition = {
        let mut st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(src_state) = st.objects.get(&src_luid).map(|o| o.state) else {
            set_error(err::ERROR_NOT_FOUND);
            return FALSE;
        };

        if dst_luid == 0 {
            if let Some(src) = st.objects.get_mut(&src_luid) {
                src.redirection_luid = 0;
            }
            ForegroundTransition::None
        } else {
            let Some(dst_state) = st.objects.get(&dst_luid).map(|o| o.state) else {
                // Retail `0x1c6ee2`: absent non-zero destination returns
                // STATUS_INVALID_PARAMETER (ERROR_INVALID_PARAMETER = 87).
                set_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            };
            if let Some(src) = st.objects.get_mut(&src_luid) {
                src.redirection_luid = dst_luid;
            }
            // Live immediate handoff (`0x1c6eb8..0x1c6ee0`): if src is currently
            // foreground and dst is activatable, call SetForeground(dst, 0, 0).
            // Per retail `0x1c6edb..0x1c6ee0`, SetForeground failure (e.g. self-redirect)
            // does not fail SetForegroundRedirectionLuid.
            if (src_state & AO_STATE_FOREGROUND) != 0 && (dst_state & AO_STATE_ACTIVATABLE) != 0 {
                set_foreground_locked(&mut st, dst_luid, AOSCR_SYSTEM, AOCB_DEFAULT)
                    .unwrap_or(ForegroundTransition::None)
            } else {
                ForegroundTransition::None
            }
        }
    };

    apply_transition(transition);
    TRUE
}

/// Queries a live activation object's cookie, state flags, and containing group ID by `LUID`
/// (`win32kbase!NtUserQueryActivationObject` `10.0.19041.1526` RVA `0xaf840`,
/// `CActivationObjectManager::QueryActivationObject` RVA `0x8234c`).
pub unsafe extern "win64" fn NtUserQueryActivationObject(
    p_luid: *const LUID,
    out_info: *mut ActivationObjectInformation,
) -> BOOL {
    // 1. Checked unaligned 8-byte LUID read first (`0xaf874..0xaf896`, SEH `0xaf8a0` -> 87).
    let Some(luid) = read_guest_luid(p_luid) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    // 2. Lookup live AO with no ownership requirement (`0x8234c..0x823f8`).
    //    Absent LUID fails with ERROR_NOT_FOUND (1168) BEFORE probing `out_info` (`0x111ebc`).
    let info = {
        let st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(obj) = st.objects.get(&luid) else {
            set_error(err::ERROR_NOT_FOUND);
            return FALSE;
        };
        ActivationObjectInformation {
            cookie: obj.cookie,
            state: obj.state,
            group_id: DEFAULT_ACTIVATION_GROUP_ID,
        }
    };

    // 3. Checked unaligned 16-byte write (`0xaf8c6..0xaf8dc`, SEH `0xaf8e6` -> 87).
    if !guest::valid(
        out_info as usize,
        std::mem::size_of::<ActivationObjectInformation>(),
        true,
    ) {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    out_info.write_unaligned(info);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{
        class, defproc, register_typed_host_wndproc, LRESULT, RECT, WNDPROC_HANDLE_DEF_WINDOW_W,
        WPARAM,
    };
    use std::mem::size_of;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct ActResetGuard;

    impl ActResetGuard {
        fn new() -> Self {
            reset_for_test();
            Self
        }
    }

    impl Drop for ActResetGuard {
        fn drop(&mut self) {
            reset_for_test();
        }
    }

    fn reset_for_test() {
        {
            let mut st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.objects.clear();
            st.foreground = None;
        }
        unsafe {
            let _ = cursor::ClipCursor(null());
        }
        input::zap_active_and_focus();
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str, wndproc: usize) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            40,
            40,
            160,
            120,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    fn current_ao_snapshot(luid: LUID) -> Option<(u32, u64, u64)> {
        let st = AO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.objects
            .get(&luid.to_u64())
            .map(|o| (o.state, o.cookie, o.redirection_luid))
    }

    #[test]
    fn validation_unaligned_and_core_lifecycle() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ActResetGuard::new();

        unsafe {
            let (win_a, cls_a) = make_window("act298_val_a", WNDPROC_HANDLE_DEF_WINDOW_W);
            let (win_b, cls_b) = make_window("act298_val_b", WNDPROC_HANDLE_DEF_WINDOW_W);
            let cookie = 0x1122_3344_5566_7788u64;
            let mut luid = LUID::default();

            // 1. Create validation: null/invalid/desktop hwnd -> ERROR_INVALID_PARAMETER;
            //    null/low cookie or out_luid -> ERROR_NOACCESS.
            set_error(0);
            assert_eq!(NtUserCreateActivationObject(null_mut(), &cookie, &mut luid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(
                NtUserCreateActivationObject(0x1234_5678usize as HWND, &cookie, &mut luid),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(
                NtUserCreateActivationObject(window::DESKTOP_HWND as HWND, &cookie, &mut luid),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserCreateActivationObject(win_a, null(), &mut luid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            set_error(0);
            assert_eq!(NtUserCreateActivationObject(win_a, &cookie, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // 2. Unaligned cookie and unaligned out_luid succeed preserving LastError.
            let mut odd_cookie = [0xAAu8; 16];
            odd_cookie[1..9].copy_from_slice(&cookie.to_le_bytes());
            let mut odd_luid_a = [0x55u8; 16];
            set_error(0x2980_0001);
            assert_eq!(
                NtUserCreateActivationObject(
                    win_a,
                    odd_cookie.as_ptr().add(1).cast::<u64>(),
                    odd_luid_a.as_mut_ptr().add(3).cast::<LUID>(),
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2980_0001);
            let luid_a = odd_luid_a.as_ptr().add(3).cast::<LUID>().read_unaligned();
            assert_ne!(luid_a.to_u64(), 0);
            assert_eq!(current_ao_snapshot(luid_a), Some((AO_STATE_ACTIVATABLE, cookie, 0)));

            let mut luid_b = LUID::default();
            assert_eq!(NtUserCreateActivationObject(win_b, &cookie, &mut luid_b), TRUE);
            assert_ne!(luid_b.to_u64(), 0);
            assert_ne!(luid_b, luid_a);

            // 3. Configure/Destroy/Redirection pointer & parameter contracts.
            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(null(), 0, 0, 4, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&luid_a, 2, 0, 4, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&luid_a, 0, 2, 4, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // reason == 1 is DWM-only -> ERROR_ACCESS_DENIED.
            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&luid_a, 1, 0, 4, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // behavior == 1 before any AO is foreground -> ERROR_ACCESS_DENIED.
            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&luid_a, 0, 1, 4, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            let unknown = LUID { low_part: 0xDEAD_BEEF, high_part: 0x1234 };
            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&unknown, 0, 0, 4, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&unknown, 0, 1, 4, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Destroy null -> ERROR_INVALID_PARAMETER; absent -> TRUE preserving LastError.
            set_error(0);
            assert_eq!(NtUserDestroyActivationObject(null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0x2980_0002);
            assert_eq!(NtUserDestroyActivationObject(&unknown), TRUE);
            assert_eq!(teb::last_error(), 0x2980_0002);

            // Redirection pointer & missing-LUID contracts.
            set_error(0);
            assert_eq!(NtUserSetForegroundRedirectionForActivationObject(null(), &luid_b), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetForegroundRedirectionForActivationObject(&luid_a, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetForegroundRedirectionForActivationObject(&unknown, &luid_b), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            set_error(0);
            assert_eq!(NtUserSetForegroundRedirectionForActivationObject(&luid_a, &unknown), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(NtUserDestroyActivationObject(&luid_a), TRUE);
            assert_eq!(NtUserDestroyActivationObject(&luid_b), TRUE);
            assert_eq!(window::DestroyWindow(win_b), TRUE);
            assert_eq!(window::DestroyWindow(win_a), TRUE);
            let _ = class::UnregisterClassW(cls_b.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
        }
    }

    #[test]
    fn guest_foreground_clip_redirection_and_quiet_handoff() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ActResetGuard::new();

        static ACT_ACTIVE_H: AtomicUsize = AtomicUsize::new(0);
        static ACT_INACTIVE_H: AtomicUsize = AtomicUsize::new(0);
        static ACT_COUNT: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "win64" fn track_wndproc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == wm::ACTIVATE {
                ACT_COUNT.fetch_add(1, Ordering::AcqRel);
                if (wp & 0xFFFF) == 0 {
                    ACT_INACTIVE_H.store(hwnd as usize, Ordering::Release);
                } else {
                    ACT_ACTIVE_H.store(hwnd as usize, Ordering::Release);
                }
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            let wp = register_typed_host_wndproc(track_wndproc);
            let (win_a, cls_a) = make_window("act298_fg_a", wp);
            let (win_b, cls_b) = make_window("act298_fg_b", wp);
            let (win_c, cls_c) = make_window("act298_fg_c", wp);
            let cookie = 7u64;
            let mut luid_a = LUID::default();
            let mut luid_b = LUID::default();
            let mut luid_c = LUID::default();
            assert_eq!(NtUserCreateActivationObject(win_a, &cookie, &mut luid_a), TRUE);
            assert_eq!(NtUserCreateActivationObject(win_b, &cookie, &mut luid_b), TRUE);
            assert_eq!(NtUserCreateActivationObject(win_c, &cookie, &mut luid_c), TRUE);

            // Set cursor clip before foreground change.
            let clip_rc = RECT::new(10, 10, 50, 50);
            let mut got_rc = RECT::new(0, 0, 0, 0);
            assert_eq!(cursor::ClipCursor(&clip_rc), TRUE);
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_eq!(got_rc, clip_rc);

            // Activate luid_a -> clears ClipCursor, activates win_a.
            ACT_ACTIVE_H.store(0, Ordering::Release);
            set_error(0x2980_0010);
            assert_eq!(
                NtUserConfigureActivationObject(&luid_a, AOSCR_SYSTEM, AOCB_DEFAULT, 4, 4),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2980_0010);
            assert_eq!(input::GetForegroundWindow(), win_a);
            assert_eq!(ACT_ACTIVE_H.load(Ordering::Acquire), win_a as usize);
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_ne!(got_rc, clip_rc);

            // Idempotent re-configure on already-foreground AO preserves ClipCursor.
            assert_eq!(cursor::ClipCursor(&clip_rc), TRUE);
            assert_eq!(
                NtUserConfigureActivationObject(&luid_a, AOSCR_SYSTEM, AOCB_DEFAULT, 4, 4),
                TRUE
            );
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_eq!(got_rc, clip_rc);

            // Disable activatable bit on luid_b -> foreground request fails ERROR_INVALID_STATE.
            assert_eq!(NtUserConfigureActivationObject(&luid_b, 0, 0, 1, 0), TRUE);
            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&luid_b, 0, 0, 4, 4), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
            assert_eq!(input::GetForegroundWindow(), win_a);

            // Atomic enable + foreground (mask=5, val=5) succeeds and switches win_a -> win_b.
            ACT_INACTIVE_H.store(0, Ordering::Release);
            ACT_ACTIVE_H.store(0, Ordering::Release);
            assert_eq!(NtUserConfigureActivationObject(&luid_b, 0, 0, 5, 5), TRUE);
            assert_eq!(input::GetForegroundWindow(), win_b);
            assert_eq!(ACT_INACTIVE_H.load(Ordering::Acquire), win_a as usize);
            assert_eq!(ACT_ACTIVE_H.load(Ordering::Acquire), win_b as usize);
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_ne!(got_rc, clip_rc);

            // Quiet handoff (behavior == 1) while current process owns AO foreground:
            // clears ClipCursor and transfers AO foreground without WM_ACTIVATE.
            assert_eq!(cursor::ClipCursor(&clip_rc), TRUE);
            let before_cnt = ACT_COUNT.load(Ordering::Acquire);
            assert_eq!(
                NtUserConfigureActivationObject(&luid_a, AOSCR_SYSTEM, AOCB_NO_ACTIVATION_EVENTS, 4, 4),
                TRUE
            );
            assert_eq!(ACT_COUNT.load(Ordering::Acquire), before_cnt);
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_ne!(got_rc, clip_rc);
            assert_eq!(current_ao_snapshot(luid_a).unwrap().0 & AO_STATE_FOREGROUND, AO_STATE_FOREGROUND);
            assert_eq!(current_ao_snapshot(luid_b).unwrap().0 & AO_STATE_FOREGROUND, 0);

            // Deferred redirection: luid_c -> luid_b, then configuring luid_c activates win_b.
            assert_eq!(NtUserSetForegroundRedirectionForActivationObject(&luid_c, &luid_b), TRUE);
            assert_eq!(NtUserConfigureActivationObject(&luid_c, 0, 0, 4, 4), TRUE);
            assert_eq!(input::GetForegroundWindow(), win_b);
            assert_eq!(current_ao_snapshot(luid_b).unwrap().0 & AO_STATE_FOREGROUND, AO_STATE_FOREGROUND);

            // Calling Configure on luid_c while its target luid_b is already foreground
            // fails with ERROR_INVALID_STATE.
            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&luid_c, 0, 0, 4, 4), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // Live immediate handoff: while luid_b is foreground, redirect luid_b -> luid_a.
            assert_eq!(cursor::ClipCursor(&clip_rc), TRUE);
            assert_eq!(NtUserSetForegroundRedirectionForActivationObject(&luid_b, &luid_a), TRUE);
            assert_eq!(input::GetForegroundWindow(), win_a);
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_ne!(got_rc, clip_rc);
            assert_eq!(current_ao_snapshot(luid_a).unwrap().0 & AO_STATE_FOREGROUND, AO_STATE_FOREGROUND);

            // Clear redirection with zero LUID and verify stale-target self-healing.
            let zero = LUID::default();
            assert_eq!(NtUserSetForegroundRedirectionForActivationObject(&luid_b, &zero), TRUE);
            assert_eq!(NtUserSetForegroundRedirectionForActivationObject(&luid_b, &luid_c), TRUE);
            assert_eq!(NtUserDestroyActivationObject(&luid_c), TRUE);
            assert_eq!(NtUserConfigureActivationObject(&luid_b, 0, 0, 4, 4), TRUE);
            assert_eq!(input::GetForegroundWindow(), win_b);
            assert_eq!(current_ao_snapshot(luid_b).unwrap().2, 0);

            // Zap foreground via Configure(mask=4, val=0) clears ClipCursor and deactivates win_b.
            assert_eq!(cursor::ClipCursor(&clip_rc), TRUE);
            assert_eq!(NtUserConfigureActivationObject(&luid_b, 0, 0, 4, 0), TRUE);
            assert_eq!(input::GetForegroundWindow(), null_mut());
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_ne!(got_rc, clip_rc);

            // Destroy foreground AO zaps foreground and clears ClipCursor.
            assert_eq!(NtUserConfigureActivationObject(&luid_a, 0, 0, 4, 4), TRUE);
            assert_eq!(input::GetForegroundWindow(), win_a);
            assert_eq!(cursor::ClipCursor(&clip_rc), TRUE);
            assert_eq!(NtUserDestroyActivationObject(&luid_a), TRUE);
            assert_eq!(input::GetForegroundWindow(), null_mut());
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_ne!(got_rc, clip_rc);

            assert_eq!(NtUserDestroyActivationObject(&luid_b), TRUE);
            assert_eq!(window::DestroyWindow(win_c), TRUE);
            assert_eq!(window::DestroyWindow(win_b), TRUE);
            assert_eq!(window::DestroyWindow(win_a), TRUE);
            let _ = class::UnregisterClassW(cls_c.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_b.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
        }
    }

    #[test]
    fn cross_thread_ownership_teardown_and_callback_revalidation() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ActResetGuard::new();

        static DOOMED_HWND: AtomicUsize = AtomicUsize::new(0);
        static DOOMED_LUID_LO: AtomicUsize = AtomicUsize::new(0);
        static DOOMED_LUID_HI: AtomicUsize = AtomicUsize::new(0);
        static DESTROY_ON_INACTIVATE: AtomicBool = AtomicBool::new(false);

        unsafe extern "win64" fn reentrant_wndproc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == wm::ACTIVATE
                && (wp & 0xFFFF) == 0
                && DESTROY_ON_INACTIVATE.swap(false, Ordering::AcqRel)
            {
                let target_h = DOOMED_HWND.load(Ordering::Acquire) as HWND;
                let target_luid = LUID {
                    low_part: DOOMED_LUID_LO.load(Ordering::Acquire) as u32,
                    high_part: DOOMED_LUID_HI.load(Ordering::Acquire) as i32,
                };
                if !target_h.is_null() {
                    let _ = window::DestroyWindow(target_h);
                }
                let _ = NtUserDestroyActivationObject(&target_luid);
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            // 1. Cross-thread ownership and retire_activation_thread teardown.
            let (tx, rx) = std::sync::mpsc::channel::<(usize, LUID, u32)>();
            let (tx_go, rx_go) = std::sync::mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let (w, cls) = make_window("act298_worker_w", WNDPROC_HANDLE_DEF_WINDOW_W);
                let cookie = 99u64;
                let mut wluid = LUID::default();
                assert_eq!(NtUserCreateActivationObject(w, &cookie, &mut wluid), TRUE);
                assert_eq!(NtUserConfigureActivationObject(&wluid, 0, 0, 4, 4), TRUE);
                let tid = teb::thread_id();
                tx.send((w as usize, wluid, tid)).unwrap();
                rx_go.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
                retire_activation_thread(tid);
                assert_eq!(window::DestroyWindow(w), TRUE);
                let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
            });

            let (w_raw, wluid, _wtid) = super::super::tests::pump_until(|| rx.try_recv().ok());
            let cookie = 1u64;
            let mut tmp = LUID::default();
            // Wrong thread cannot create AO on worker's HWND or destroy worker's AO.
            set_error(0);
            assert_eq!(NtUserCreateActivationObject(w_raw as HWND, &cookie, &mut tmp), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserDestroyActivationObject(&wluid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            let clip_rc = RECT::new(12, 12, 60, 60);
            assert_eq!(cursor::ClipCursor(&clip_rc), TRUE);
            tx_go.send(()).unwrap();
            super::super::tests::pump_until(|| worker.is_finished().then_some(()));
            worker.join().unwrap();

            // Thread teardown removed wluid and cleared ClipCursor.
            let mut got_rc = RECT::new(0, 0, 0, 0);
            assert_eq!(cursor::GetClipCursor(&mut got_rc), TRUE);
            assert_ne!(got_rc, clip_rc);
            set_error(0);
            assert_eq!(NtUserConfigureActivationObject(&wluid, 0, 0, 4, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            // 2. Callback revalidation: WM_ACTIVATE(WA_INACTIVE) destroys target window & AO.
            let wp = register_typed_host_wndproc(reentrant_wndproc);
            let (win_old, cls_old) = make_window("act298_reent_old", wp);
            let (win_doomed, cls_doomed) =
                make_window("act298_reent_doomed", WNDPROC_HANDLE_DEF_WINDOW_W);
            let (win_dead, cls_dead) =
                make_window("act298_dead_w", WNDPROC_HANDLE_DEF_WINDOW_W);

            let mut luid_old = LUID::default();
            let mut luid_doomed = LUID::default();
            let mut luid_dead = LUID::default();
            assert_eq!(NtUserCreateActivationObject(win_old, &cookie, &mut luid_old), TRUE);
            assert_eq!(NtUserCreateActivationObject(win_doomed, &cookie, &mut luid_doomed), TRUE);
            assert_eq!(NtUserCreateActivationObject(win_dead, &cookie, &mut luid_dead), TRUE);
            assert_eq!(NtUserConfigureActivationObject(&luid_old, 0, 0, 4, 4), TRUE);
            assert_eq!(input::GetForegroundWindow(), win_old);

            // Destroyed window rejected by behavior == 1 revalidation (`ValidateHbwnd == NULL`).
            assert_eq!(window::DestroyWindow(win_dead), TRUE);
            set_error(0);
            assert_eq!(
                NtUserConfigureActivationObject(&luid_dead, AOSCR_SYSTEM, AOCB_NO_ACTIVATION_EVENTS, 4, 4),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserDestroyActivationObject(&luid_dead), TRUE);

            DOOMED_HWND.store(win_doomed as usize, Ordering::Release);
            DOOMED_LUID_LO.store(luid_doomed.low_part as usize, Ordering::Release);
            DOOMED_LUID_HI.store(luid_doomed.high_part as u32 as usize, Ordering::Release);
            DESTROY_ON_INACTIVATE.store(true, Ordering::Release);

            assert_eq!(NtUserConfigureActivationObject(&luid_doomed, 0, 0, 4, 4), TRUE);
            assert!(!window::exists(win_doomed as usize));
            assert_ne!(input::GetForegroundWindow(), win_doomed);
            assert_ne!(input::GetFocus(), win_doomed);
            assert!(current_ao_snapshot(luid_doomed).is_none());

            assert_eq!(NtUserDestroyActivationObject(&luid_old), TRUE);
            assert_eq!(window::DestroyWindow(win_old), TRUE);
            let _ = class::UnregisterClassW(cls_dead.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_doomed.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_old.as_ptr(), null_mut());
        }
    }

    #[test]
    fn query_activation_object_live_state_pages_and_errors() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
        };
        use std::ffi::c_void;

        const PAGE_STRIDE: usize = 0x4000;

        struct VmGuard(*mut c_void);
        impl Drop for VmGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let _ = VirtualFree(self.0, 0, MEM_RELEASE);
                    }
                }
            }
        }

        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ActResetGuard::new();

        unsafe {
            let (win_a, cls_a) = make_window("act298_query_a", WNDPROC_HANDLE_DEF_WINDOW_W);
            let (win_b, cls_b) = make_window("act298_query_b", WNDPROC_HANDLE_DEF_WINDOW_W);

            let cookie_a = 0x1122_3344_5566_7788u64;
            let cookie_b = 0x99AA_BBCC_DDEE_FF01u64;
            let mut luid_a = LUID::default();
            let mut luid_b = LUID::default();
            assert_eq!(NtUserCreateActivationObject(win_a, &cookie_a, &mut luid_a), TRUE);
            assert_eq!(NtUserCreateActivationObject(win_b, &cookie_b, &mut luid_b), TRUE);

            // 1. Checked pointer failures, guard/noaccess/readonly pages, and error precedence.
            let base = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let _vm_pair = VmGuard(base);
            let region = base as *mut u8;
            std::ptr::write_bytes(region, 0xCC, PAGE_STRIDE);

            let ro_base = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!ro_base.is_null());
            let _vm_ro = VmGuard(ro_base);
            let ro_page = ro_base as *mut u8;
            ro_page.add(1).cast::<LUID>().write_unaligned(luid_a);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(ro_base, PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            // Second page = PAGE_NOACCESS.
            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );

            let sentinel = ActivationObjectInformation {
                cookie: 0xDEAD_BEEF_CAFE_BABEu64,
                state: 0xA5A5_5A5A,
                group_id: 0x5A5A_A5A5,
            };
            let mut info = sentinel;

            // Bad p_luid read -> ERROR_INVALID_PARAMETER (87), even if out_info is also NULL.
            let region_ro = region as *const u8;
            for bad_luid in [
                null::<LUID>(),
                0x1000usize as *const LUID,
                region_ro.add(PAGE_STRIDE).cast::<LUID>(),
                region_ro.add(PAGE_STRIDE - 4).cast::<LUID>(),
                region_ro.add(PAGE_STRIDE - 7).cast::<LUID>(),
            ] {
                set_error(0);
                assert_eq!(NtUserQueryActivationObject(bad_luid, &mut info), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(info, sentinel);

                set_error(0);
                assert_eq!(NtUserQueryActivationObject(bad_luid, null_mut()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // Absent LUID (and zero LUID) -> ERROR_NOT_FOUND (1168) BEFORE probing out_info.
            let absent = LUID {
                low_part: 0xDEAD_0358,
                high_part: 0x19041,
            };
            let zero_luid = LUID::default();
            for missing in [&absent, &zero_luid] {
                for out_ptr in [
                    &mut info as *mut ActivationObjectInformation,
                    null_mut(),
                    0x1000usize as *mut ActivationObjectInformation,
                    ro_page.cast::<ActivationObjectInformation>(),
                    region.add(PAGE_STRIDE).cast::<ActivationObjectInformation>(),
                    region.add(PAGE_STRIDE - 8).cast::<ActivationObjectInformation>(),
                ] {
                    set_error(0);
                    assert_eq!(NtUserQueryActivationObject(missing, out_ptr), FALSE);
                    assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);
                }
            }
            assert_eq!(info, sentinel);

            // Bad out_info write on a live LUID -> ERROR_INVALID_PARAMETER (87).
            for bad_out in [
                null_mut::<ActivationObjectInformation>(),
                0x1000usize as *mut ActivationObjectInformation,
                ro_page.cast::<ActivationObjectInformation>(),
                ro_page.add(1).cast::<ActivationObjectInformation>(),
                region.add(PAGE_STRIDE).cast::<ActivationObjectInformation>(),
                region.add(PAGE_STRIDE - 15).cast::<ActivationObjectInformation>(),
                region.add(PAGE_STRIDE - 8).cast::<ActivationObjectInformation>(),
                region.add(PAGE_STRIDE - 1).cast::<ActivationObjectInformation>(),
            ] {
                set_error(0);
                assert_eq!(NtUserQueryActivationObject(&luid_a, bad_out), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            // Verify RW prefix before NOACCESS page was not modified by failed straddling writes.
            assert_eq!(
                std::slice::from_raw_parts(region.add(PAGE_STRIDE - 16), 16),
                &[0xCCu8; 16]
            );

            // Second page = PAGE_GUARD: straddling LUID read & out_info write both fail with 87,
            // while exact-fit end-of-RW-page reads & writes succeed.
            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(
                NtUserQueryActivationObject(
                    region_ro.add(PAGE_STRIDE - 4).cast::<LUID>(),
                    &mut info,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(
                NtUserQueryActivationObject(
                    region_ro.add(PAGE_STRIDE).cast::<LUID>(),
                    &mut info,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(
                NtUserQueryActivationObject(
                    &luid_a,
                    region.add(PAGE_STRIDE - 12).cast::<ActivationObjectInformation>(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(
                NtUserQueryActivationObject(
                    &luid_a,
                    region.add(PAGE_STRIDE).cast::<ActivationObjectInformation>(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Absent LUID with PAGE_GUARD out_info still returns ERROR_NOT_FOUND (1168).
            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(
                NtUserQueryActivationObject(
                    &absent,
                    region.add(PAGE_STRIDE).cast::<ActivationObjectInformation>(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            // Exact-fit at end of RW page just before PAGE_GUARD succeeds preserving LastError.
            let tail_luid = region.add(PAGE_STRIDE - 24);
            let tail_out = region.add(PAGE_STRIDE - 16);
            tail_luid.cast::<LUID>().write_unaligned(luid_a);
            set_error(0x3580_0001);
            assert_eq!(
                NtUserQueryActivationObject(
                    (tail_luid as *const u8).cast::<LUID>(),
                    tail_out.cast::<ActivationObjectInformation>(),
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3580_0001);
            let tail_got = tail_out
                .cast::<ActivationObjectInformation>()
                .read_unaligned();
            assert_eq!(
                tail_got,
                ActivationObjectInformation {
                    cookie: cookie_a,
                    state: AO_STATE_ACTIVATABLE,
                    group_id: DEFAULT_ACTIVATION_GROUP_ID,
                }
            );

            // 2. Unaligned buffers (with sentinel bytes), PAGE_READONLY input, and aliasing.
            let mut odd_luid = [0xAAu8; 16];
            odd_luid[3..11].copy_from_slice(&luid_a.to_u64().to_le_bytes());
            let mut odd_out = [0x5Au8; 32];
            set_error(0x3580_0002);
            assert_eq!(
                NtUserQueryActivationObject(
                    odd_luid.as_ptr().add(3).cast::<LUID>(),
                    odd_out.as_mut_ptr().add(5).cast::<ActivationObjectInformation>(),
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3580_0002);
            assert!(odd_out[..5].iter().all(|&b| b == 0x5A));
            assert!(odd_out[21..].iter().all(|&b| b == 0x5A));
            assert_eq!(
                u64::from_le_bytes(odd_out[5..13].try_into().unwrap()),
                cookie_a
            );
            assert_eq!(
                u32::from_le_bytes(odd_out[13..17].try_into().unwrap()),
                AO_STATE_ACTIVATABLE
            );
            assert_eq!(
                u32::from_le_bytes(odd_out[17..21].try_into().unwrap()),
                DEFAULT_ACTIVATION_GROUP_ID
            );

            // Readable unaligned LUID on PAGE_READONLY succeeds.
            let mut ro_got = ActivationObjectInformation::default();
            set_error(0x3580_0003);
            assert_eq!(
                NtUserQueryActivationObject(
                    (ro_page as *const u8).add(1).cast::<LUID>(),
                    &mut ro_got,
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3580_0003);
            assert_eq!(ro_got.cookie, cookie_a);
            assert_eq!(ro_got.state, AO_STATE_ACTIVATABLE);
            assert_eq!(ro_got.group_id, DEFAULT_ACTIVATION_GROUP_ID);

            // In-place aliasing (p_luid == out_info, unaligned +1).
            let mut alias = [0xEEu8; 24];
            alias[1..9].copy_from_slice(&luid_b.to_u64().to_le_bytes());
            assert_eq!(
                NtUserQueryActivationObject(
                    alias.as_ptr().add(1).cast::<LUID>(),
                    alias.as_mut_ptr().add(1).cast::<ActivationObjectInformation>(),
                ),
                TRUE
            );
            assert_eq!(
                alias.as_ptr().add(1).cast::<ActivationObjectInformation>().read_unaligned(),
                ActivationObjectInformation {
                    cookie: cookie_b,
                    state: AO_STATE_ACTIVATABLE,
                    group_id: DEFAULT_ACTIVATION_GROUP_ID,
                }
            );

            // 3. Live state mutations & foreground transitions (normal, quiet, redirection, zap).
            assert_eq!(
                NtUserConfigureActivationObject(&luid_a, AOSCR_SYSTEM, AOCB_DEFAULT, 1, 0),
                TRUE
            );
            assert_eq!(NtUserQueryActivationObject(&luid_a, &mut info), TRUE);
            assert_eq!(info.cookie, cookie_a);
            assert_eq!(info.state, 0);
            assert_eq!(info.group_id, DEFAULT_ACTIVATION_GROUP_ID);

            assert_eq!(
                NtUserConfigureActivationObject(
                    &luid_a,
                    AOSCR_SYSTEM,
                    AOCB_DEFAULT,
                    AO_STATE_NO_SYSTEM_ACTIVATION,
                    AO_STATE_NO_SYSTEM_ACTIVATION,
                ),
                TRUE
            );
            assert_eq!(NtUserQueryActivationObject(&luid_a, &mut info), TRUE);
            assert_eq!(info.state, AO_STATE_NO_SYSTEM_ACTIVATION);

            // Enable ACTIVATABLE + FOREGROUND -> state becomes 0x7 (1 | 2 | 4).
            assert_eq!(
                NtUserConfigureActivationObject(
                    &luid_a,
                    AOSCR_SYSTEM,
                    AOCB_DEFAULT,
                    AO_STATE_ACTIVATABLE | AO_STATE_FOREGROUND,
                    AO_STATE_ACTIVATABLE | AO_STATE_FOREGROUND,
                ),
                TRUE
            );
            assert_eq!(NtUserQueryActivationObject(&luid_a, &mut info), TRUE);
            assert_eq!(
                info.state,
                AO_STATE_ACTIVATABLE | AO_STATE_NO_SYSTEM_ACTIVATION | AO_STATE_FOREGROUND
            );
            assert_eq!(info.group_id, DEFAULT_ACTIVATION_GROUP_ID);

            // Normal foreground switch A -> B clears FOREGROUND on A and sets it on B.
            assert_eq!(
                NtUserConfigureActivationObject(
                    &luid_b,
                    AOSCR_SYSTEM,
                    AOCB_DEFAULT,
                    AO_STATE_FOREGROUND,
                    AO_STATE_FOREGROUND,
                ),
                TRUE
            );
            let mut info_a = ActivationObjectInformation::default();
            let mut info_b = ActivationObjectInformation::default();
            assert_eq!(NtUserQueryActivationObject(&luid_a, &mut info_a), TRUE);
            assert_eq!(NtUserQueryActivationObject(&luid_b, &mut info_b), TRUE);
            assert_eq!(
                info_a.state,
                AO_STATE_ACTIVATABLE | AO_STATE_NO_SYSTEM_ACTIVATION
            );
            assert_eq!(info_b.state, AO_STATE_ACTIVATABLE | AO_STATE_FOREGROUND);
            assert_eq!(info_a.group_id, DEFAULT_ACTIVATION_GROUP_ID);
            assert_eq!(info_b.group_id, DEFAULT_ACTIVATION_GROUP_ID);

            // Quiet foreground handoff B -> A (behavior == 1).
            assert_eq!(
                NtUserConfigureActivationObject(
                    &luid_a,
                    AOSCR_SYSTEM,
                    AOCB_NO_ACTIVATION_EVENTS,
                    AO_STATE_FOREGROUND,
                    AO_STATE_FOREGROUND,
                ),
                TRUE
            );
            assert_eq!(NtUserQueryActivationObject(&luid_a, &mut info_a), TRUE);
            assert_eq!(NtUserQueryActivationObject(&luid_b, &mut info_b), TRUE);
            assert_eq!(
                info_a.state,
                AO_STATE_ACTIVATABLE | AO_STATE_NO_SYSTEM_ACTIVATION | AO_STATE_FOREGROUND
            );
            assert_eq!(info_b.state, AO_STATE_ACTIVATABLE);

            // Live redirection handoff A -> B moves FOREGROUND bit to B.
            assert_eq!(
                NtUserSetForegroundRedirectionForActivationObject(&luid_a, &luid_b),
                TRUE
            );
            assert_eq!(NtUserQueryActivationObject(&luid_a, &mut info_a), TRUE);
            assert_eq!(NtUserQueryActivationObject(&luid_b, &mut info_b), TRUE);
            assert_eq!(
                info_a.state,
                AO_STATE_ACTIVATABLE | AO_STATE_NO_SYSTEM_ACTIVATION
            );
            assert_eq!(info_b.state, AO_STATE_ACTIVATABLE | AO_STATE_FOREGROUND);

            // Zap foreground on B clears FOREGROUND bit.
            assert_eq!(
                NtUserConfigureActivationObject(
                    &luid_b,
                    AOSCR_SYSTEM,
                    AOCB_DEFAULT,
                    AO_STATE_FOREGROUND,
                    0,
                ),
                TRUE
            );
            assert_eq!(NtUserQueryActivationObject(&luid_b, &mut info_b), TRUE);
            assert_eq!(info_b.state, AO_STATE_ACTIVATABLE);

            // 4. Cross-thread query (no ownership requirement) & thread teardown retirement.
            let worker_cookie = 0xCAFE_BABE_3580_0042u64;
            let (tx, rx) = std::sync::mpsc::channel::<LUID>();
            let (tx_go, rx_go) = std::sync::mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let (w, cls) = make_window("act298_query_worker", WNDPROC_HANDLE_DEF_WINDOW_W);
                let mut wluid = LUID::default();
                assert_eq!(
                    NtUserCreateActivationObject(w, &worker_cookie, &mut wluid),
                    TRUE
                );
                assert_eq!(
                    NtUserConfigureActivationObject(
                        &wluid,
                        AOSCR_SYSTEM,
                        AOCB_DEFAULT,
                        AO_STATE_FOREGROUND,
                        AO_STATE_FOREGROUND,
                    ),
                    TRUE
                );
                tx.send(wluid).unwrap();
                rx_go
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap();
                retire_activation_thread(teb::thread_id());
                assert_eq!(window::DestroyWindow(w), TRUE);
                let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
            });

            let wluid = super::super::tests::pump_until(|| rx.try_recv().ok());
            let mut winfo = ActivationObjectInformation::default();
            set_error(0x3580_0004);
            assert_eq!(NtUserQueryActivationObject(&wluid, &mut winfo), TRUE);
            assert_eq!(teb::last_error(), 0x3580_0004);
            assert_eq!(
                winfo,
                ActivationObjectInformation {
                    cookie: worker_cookie,
                    state: AO_STATE_ACTIVATABLE | AO_STATE_FOREGROUND,
                    group_id: DEFAULT_ACTIVATION_GROUP_ID,
                }
            );

            tx_go.send(()).unwrap();
            super::super::tests::pump_until(|| worker.is_finished().then_some(()));
            worker.join().unwrap();

            set_error(0);
            assert_eq!(NtUserQueryActivationObject(&wluid, &mut winfo), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            // 5. Explicit destroy & DestroyWindow retirement both make query return ERROR_NOT_FOUND.
            assert_eq!(NtUserDestroyActivationObject(&luid_a), TRUE);
            set_error(0);
            assert_eq!(NtUserQueryActivationObject(&luid_a, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            assert_eq!(window::DestroyWindow(win_b), TRUE);
            set_error(0);
            assert_eq!(NtUserQueryActivationObject(&luid_b, &mut info_b), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            assert_eq!(window::DestroyWindow(win_a), TRUE);
            let _ = class::UnregisterClassW(cls_b.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
        }
    }
}
