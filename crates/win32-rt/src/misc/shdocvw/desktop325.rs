//! Historical `shdocvw.dll` ordinal-only (`-noname`) desktop shell exports:
//! - `#119` `SHCreateDesktop`
//! - `#120` `SHDesktopMessageLoop`
//!
//! # Historical identity & retail x64 PE/PDB verification
//! - Wine 12 (`dlls/shdocvw/shdocvw.spec` lines 16-17):
//!   - `119 stub -noname SHCreateDesktop`
//!   - `120 stub -noname SHDesktopMessageLoop`
//! - Modern retail Windows x64 `shdocvw.dll` (`SHA-256 2ff99695792793e0c7967a3d2a3de3ba650e7e6b17f12beacb90e918b04535a6`,
//!   `shdocvw.pdb` GUID `B803EA72EB2EDD0F10A36124832866031`) forwards the retired
//!   ordinals `#119 -> SHUNIMPL.#121` and `#120 -> SHUNIMPL.#122`, because
//!   Windows moved `SHCreateDesktop` and `SHDesktopMessageLoop` to `shell32.dll`
//!   ordinals `#200` and `#201`.
//! - Verified via read-only static disassembly (`llvm-objdump -d --x86-asm-syntax=intel`)
//!   and CodeView `S_PUB32` PDB symbol matching across two retail Windows x64
//!   `shell32.dll` builds:
//!   1. `shell32.dll` (`SHA-256 79a12c14b5a6f8a9be1c0434fd08ba062991b179bb6e0d94f2ec54d622e5a94d`,
//!      `shell32.pdb` GUID `097E6A6C9A16D5B2955E4DDB47CF9BC41`):
//!      - `#200` `SHCreateDesktop` at RVA `0x106330`
//!      - `#201` `SHDesktopMessageLoop` at RVA `0x0cf3f0`
//!      - `CDesktopBrowser::CDesktopBrowser(IDeskTray*)` at RVA `0x10651c`
//!      - `CDesktopBrowser::s_DesktopWndProc` at RVA `0x0e5020`
//!      - `CDesktopBrowser::_OnCreate` at RVA `0x1d56a4`
//!      - `CDesktopBrowser::_MessageLoop` at RVA `0x065a58`
//!      - `CDesktopBrowser::_OnDestroy` at RVA `0x1d589c`
//!      - `CDesktopBrowser::~CDesktopBrowser` at RVA `0x4499a8`
//!   2. `shell32.dll` (`SHA-256 26c3eabfe46d8bec1dcecb5fefd36f1b5143f02746f592127d0330abe34770f5`,
//!      `shell32.pdb` GUID `55871FC63CBA4530B4203F0D338370B11`):
//!      - `#200` `SHCreateDesktop` at RVA `0x14e2e0`
//!      - `#201` `SHDesktopMessageLoop` at RVA `0x139450`
//!      - `RegisterDesktopClass` at RVA `0x14e3f0`
//!      - `CDesktopBrowser::CDesktopBrowser(IDeskTray*)` at RVA `0x13d658`
//!      - `CDesktopBrowser::s_DesktopWndProc` at RVA `0x0bf4d0`
//!      - `CDesktopBrowser::_WndProcBS` at RVA `0x0bfbf0`
//!      - `CDesktopBrowser::_Initialize` at RVA `0x13d4ac`
//!      - `CDesktopBrowser::_OnCreate` at RVA `0x13d23c`
//!      - `CDesktopBrowser::_ActivateView` at RVA `0x13d1ec`
//!      - `FriendlySetForegroundWindow` at RVA `0x1393d0`
//!      - `CDesktopBrowser::_MessageLoop` at RVA `0x139da0`
//!      - `CDesktopBrowser::_OnDestroy` at RVA `0x14fe34`
//!      - `CDesktopBrowser::~CDesktopBrowser` at RVA `0x14ff98`
//! - Verified Win64 signatures and `IDeskTray` vtable layout:
//!   - `HANDLE WINAPI SHCreateDesktop(IDeskTray *pdt)`
//!   - `BOOL WINAPI SHDesktopMessageLoop(HANDLE hDesktop)`
//!   - `IDeskTray` (`IUnknown` + 4 methods):
//!     - `+0x00` slot 0: `QueryInterface`
//!     - `+0x08` slot 1: `AddRef` (called in `CDesktopBrowser::ctor`)
//!     - `+0x10` slot 2: `Release` (called in `CDesktopBrowser::~CDesktopBrowser`)
//!     - `+0x18` slot 3: `AppBarGetState()` (called in `_WndProcBS` `WM_ERASEBKGND`)
//!     - `+0x20` slot 4: `GetTrayWindow(HWND *phwndTray)` (called in `_OnCreate`)
//!     - `+0x28` slot 5: `SetDesktopWindow(HWND hwndDesktop)` (called in `_OnCreate`)
//!     - `+0x30` slot 6: `SetVar(int var, ULONG val)` (called on `WM_ENDSESSION` with `(0, 0)`)
//!
//! # Guest-local scope & hardening
//! - Creates a real `"Progman"` / `"Program Manager"` window (`CS_DBLCLKS`,
//!   `cbWndExtra = 8`, `WS_POPUP | WS_CLIPCHILDREN`, `WS_EX_TOOLWINDOW`,
//!   virtual-screen bounds) and registers guest-local shell ownership via
//!   `SetShellWindowEx` and `SetProgmanWindow`.
//! - Never auto-accepts a missing/dummy tray: requires a live `IDeskTray`
//!   pointer with validated readable object/vtable slots (`0..=6`) and a live
//!   tray `HWND` returned by `GetTrayWindow`.
//! - Publishes only an opaque handle token (never a raw host pointer) as both
//!   the returned `HANDLE` and the `Progman` window extra slot `0`.
//! - Revalidates `IDeskTray` vtable slots before every individual callout,
//!   drops all internal mutexes before every COM or Win32 callout, rolls back
//!   fully on failure, and guards against stale handles, cross-thread calls,
//!   forged `Progman` creation, and repeated/re-entrant callbacks.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use super::{lock_module, unlock_module};
use crate::kernel32::guest::read as guest_read;
use crate::kernel32::process::GetCurrentProcessId;
use crate::kernel32::threads::GetCurrentThreadId;
use crate::misc::combase::interface::method;
use crate::misc::ole32::{OleInitialize, OleUninitialize};
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::{err, BOOL, E_POINTER, FALSE, HANDLE, HRESULT, HWND, LPVOID, TRUE};
use crate::user32::class::{self, Class, ClassName, CS_DBLCLKS, WNDCLASS};
use crate::user32::defproc::DefWindowProcW;
use crate::user32::input::{GetForegroundWindow, SetForegroundWindow};
use crate::user32::message::{
    DispatchMessageW, PeekMessageW, PostMessageW, PostQuitMessage, SendMessageW, TranslateMessage,
    WaitMessage, PM_REMOVE,
};
use crate::user32::misc::GetSystemMetrics;
use crate::user32::window::{
    CreateWindowExW, DestroyWindow, GetClassLongPtrW, GetDesktopWindow, GetProgmanWindow,
    GetWindowThreadProcessId, IsWindow, RemovePropW, SetProgmanWindow, SetPropW, SetShellWindowEx,
    SetWindowLongPtrW,
};
use crate::user32::{register_typed_host_wndproc, wm, LPARAM, LRESULT, MSG, WPARAM};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const MAX_LIVE_DESKTOPS: usize = 64;

const IDESKTRAY_SLOT_QI: usize = 0;
const IDESKTRAY_SLOT_ADDREF: usize = 1;
const IDESKTRAY_SLOT_RELEASE: usize = 2;
const IDESKTRAY_SLOT_APPBAR_GET_STATE: usize = 3;
const IDESKTRAY_SLOT_GET_TRAY_WINDOW: usize = 4;
const IDESKTRAY_SLOT_SET_DESKTOP_WINDOW: usize = 5;
const IDESKTRAY_SLOT_SET_VAR: usize = 6;
const IDESKTRAY_SLOT_COUNT: usize = 7;

const GCLP_HCURSOR: i32 = -12;
const COLOR_BACKGROUND_BRUSH: usize = 2; // COLOR_BACKGROUND (1) + 1

const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

const WS_POPUP: u32 = 0x8000_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;

const WM_ENDSESSION: u32 = 0x0016;
/// Retail `CDesktopBrowser::_WndProcBS` `WM_CLOSE` (`0x1c26a0`) -> tray shutdown message.
const TM_SHUTDOWN: u32 = 0x0556;
/// Retail `CDesktopBrowser::_ActivateView` (`0x13d223`) -> tray desktop-ready notification.
const TM_DESKTOPSTATE: u32 = 0x0559;

const PROGMAN_CLASS_NAME: &str = "Progman";
const PROGRAM_MANAGER_TITLE: &str = "Program Manager";

const PROP_ALLOW_CONSENT_TO_STEAL_FOCUS: &str = "AllowConsentToStealFocus";
const PROP_NON_RUDE_HWND: &str = "NonRudeHWND";
const PROP_DESKTOP_WINDOW: &str = "DesktopWindow";
const PROP_MULTIMONITOR_ACTIVATION_EXCEPTION: &str = "MultimonitorActivationException";
const PROP_PSZ_DESKTOP_TITLE_W: &str = "pszDesktopTitleW";

// ---------------------------------------------------------------------------
// Global desktop state tables
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DesktopPhase {
    Pending,
    NcCreated,
    Creating,
    Active,
    RunningLoop,
    Closed,
}

struct DesktopState {
    phase: DesktopPhase,
    hwnd: usize,
    hwnd_tray: usize,
    ole_owned: bool,
    tray_addrefed: bool,
    desktop_window_notified: bool,
    desktop_window_rolled_back: bool,
    shell_owned: bool,
    module_locked: bool,
    create_started: bool,
    destroy_ran: bool,
    ncdestroy_ran: bool,
    end_session_ran: bool,
}

struct DesktopInstance {
    handle: usize,
    owner_tid: u32,
    tray_ptr: usize,
    state: Mutex<DesktopState>,
}

impl DesktopInstance {
    fn new(handle: usize, owner_tid: u32, tray_ptr: usize) -> Self {
        Self {
            handle,
            owner_tid,
            tray_ptr,
            state: Mutex::new(DesktopState {
                phase: DesktopPhase::Pending,
                hwnd: 0,
                hwnd_tray: 0,
                ole_owned: false,
                tray_addrefed: false,
                desktop_window_notified: false,
                desktop_window_rolled_back: false,
                shell_owned: false,
                module_locked: false,
                create_started: false,
                destroy_ran: false,
                ncdestroy_ran: false,
                end_session_ran: false,
            }),
        }
    }

    unsafe fn is_window_live(&self) -> bool {
        let hwnd = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.phase == DesktopPhase::Closed || st.hwnd == 0 {
                return false;
            }
            st.hwnd
        };
        IsWindow(hwnd as HWND) != FALSE
    }
}

static NEXT_HANDLE_SEQ: AtomicUsize = AtomicUsize::new(1);
static DESKTOPS: LazyLock<Mutex<HashMap<usize, Arc<DesktopInstance>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static HWND_TO_DESKTOP: LazyLock<Mutex<HashMap<usize, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static PROGMAN_CLASS: LazyLock<Mutex<Option<Weak<Class>>>> = LazyLock::new(|| Mutex::new(None));

thread_local! {
    static EXITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A shell thread can exit without ever entering SHDesktopMessageLoop.
/// Run callbacks before its apartment, DLLs and USER queue go away.
pub(crate) unsafe fn clear_thread_desktops() {
    EXITING.with(|exiting| exiting.set(true));
    let tid = GetCurrentThreadId();
    let owned: Vec<_> = DESKTOPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|d| d.owner_tid == tid)
        .cloned()
        .collect();
    for desktop in owned {
        finalize_desktop(&desktop, true);
    }
}

fn alloc_desktop_handle() -> usize {
    let seq = NEXT_HANDLE_SEQ.fetch_add(1, Ordering::Relaxed);
    // Non-zero, non-aligned opaque token distinguishable from pointers and HWNDs.
    0x5348_4403usize ^ (seq.wrapping_shl(4))
}

fn lookup_desktop(handle: usize) -> Option<Arc<DesktopInstance>> {
    if handle == 0 || handle == usize::MAX {
        return None;
    }
    DESKTOPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&handle)
        .cloned()
}

fn lookup_desktop_by_hwnd(hwnd: HWND) -> Option<Arc<DesktopInstance>> {
    let h = hwnd as usize;
    if h == 0 {
        return None;
    }
    let handle = HWND_TO_DESKTOP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&h)
        .copied()?;
    lookup_desktop(handle)
}

// ---------------------------------------------------------------------------
// Checked IDeskTray COM callouts (never called while holding internal locks)
// ---------------------------------------------------------------------------

unsafe fn validate_idesktray_all(pdt: *mut c_void) -> Result<(), u32> {
    if pdt.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    for slot in IDESKTRAY_SLOT_QI..IDESKTRAY_SLOT_COUNT {
        match method(pdt, slot) {
            Ok(_) => {}
            Err(hr) if hr == E_POINTER => return Err(err::ERROR_NOACCESS),
            Err(_) => return Err(err::ERROR_INVALID_PARAMETER),
        }
    }
    Ok(())
}

unsafe fn checked_tray_call(pdt: usize, slot: usize, a0: u64, a1: u64) -> Result<u64, HRESULT> {
    let obj = pdt as *mut c_void;
    if obj.is_null() {
        return Err(E_POINTER);
    }
    let target = method(obj, slot)?;
    Ok(crate::call_guest8(
        target, pdt as u64, a0, a1, 0, 0, 0, 0, 0,
    ))
}

unsafe fn tray_add_ref(pdt: usize) -> Result<u32, HRESULT> {
    checked_tray_call(pdt, IDESKTRAY_SLOT_ADDREF, 0, 0).map(|v| v as u32)
}

unsafe fn tray_release(pdt: usize) {
    let _ = checked_tray_call(pdt, IDESKTRAY_SLOT_RELEASE, 0, 0);
}

unsafe fn tray_appbar_get_state(pdt: usize) -> Result<u32, HRESULT> {
    checked_tray_call(pdt, IDESKTRAY_SLOT_APPBAR_GET_STATE, 0, 0).map(|v| v as u32)
}

unsafe fn tray_get_tray_window(pdt: usize) -> Result<HWND, HRESULT> {
    let mut hwnd_tray: HWND = null_mut();
    let hr = checked_tray_call(
        pdt,
        IDESKTRAY_SLOT_GET_TRAY_WINDOW,
        &mut hwnd_tray as *mut HWND as u64,
        0,
    )? as HRESULT;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(hwnd_tray)
    }
}

unsafe fn tray_set_desktop_window(pdt: usize, hwnd: HWND) -> HRESULT {
    match checked_tray_call(pdt, IDESKTRAY_SLOT_SET_DESKTOP_WINDOW, hwnd as u64, 0) {
        Ok(v) => v as HRESULT,
        Err(hr) => hr,
    }
}

unsafe fn tray_set_var(pdt: usize, var: i32, val: u32) -> HRESULT {
    match checked_tray_call(pdt, IDESKTRAY_SLOT_SET_VAR, var as u32 as u64, val as u64) {
        Ok(v) => v as HRESULT,
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// Progman window class registration (never hijacks a foreign Progman class)
// ---------------------------------------------------------------------------

unsafe fn ensure_progman_class() -> Result<(), u32> {
    let mut owned = PROGMAN_CLASS.lock().unwrap_or_else(|e| e.into_inner());
    let cls_key = ClassName::Name(PROGMAN_CLASS_NAME.into());
    if let Some(live) = class::find(&cls_key) {
        if owned
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|c| Arc::ptr_eq(&c, &live))
        {
            return Ok(());
        }
        return Err(err::ERROR_CLASS_ALREADY_EXISTS);
    }

    let cls_w = to_wide_z(PROGMAN_CLASS_NAME);
    let desktop_hwnd = GetDesktopWindow();
    let cursor = if desktop_hwnd.is_null() {
        0
    } else {
        GetClassLongPtrW(desktop_hwnd, GCLP_HCURSOR)
    };
    let wc = WNDCLASS {
        style: CS_DBLCLKS,
        wndproc: register_typed_host_wndproc(desktop_wnd_proc),
        cls_extra: 0,
        wnd_extra: 8,
        instance: 0,
        icon: 0,
        cursor,
        background: COLOR_BACKGROUND_BRUSH,
        menu_name: 0,
        class_name: cls_w.as_ptr() as usize,
    };
    let atom = class::RegisterClassW(&wc);
    if atom == 0 {
        return Err(err::ERROR_CLASS_ALREADY_EXISTS);
    }
    let Some(live) = class::find(&ClassName::Atom(atom)) else {
        return Err(err::ERROR_INVALID_PARAMETER);
    };
    *owned = Some(Arc::downgrade(&live));
    Ok(())
}

// ---------------------------------------------------------------------------
// Teardown & rollback (guaranteed at-most-once release / OleUninitialize)
// ---------------------------------------------------------------------------

unsafe fn finalize_desktop(desktop: &Arc<DesktopInstance>, rollback_tray_desktop: bool) {
    let (hwnd_to_destroy, clear_desktop_cb, release_tray, uninit_ole, unlock_mod) = {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        st.phase = DesktopPhase::Closed;
        // Close the handle before DestroyWindow can reenter the loop, but
        // preserve the tray notification until WM_NCDESTROY on normal exit.
        if rollback_tray_desktop {
            st.shell_owned = false;
        }
        let hwnd = st.hwnd;
        let need_clear_cb =
            rollback_tray_desktop && st.desktop_window_notified && !st.desktop_window_rolled_back;
        if need_clear_cb {
            st.desktop_window_rolled_back = true;
        }
        let need_release = std::mem::replace(&mut st.tray_addrefed, false);
        let need_ole = std::mem::replace(&mut st.ole_owned, false);
        let need_unlock = std::mem::replace(&mut st.module_locked, false);
        (hwnd, need_clear_cb, need_release, need_ole, need_unlock)
    };

    if hwnd_to_destroy != 0 && IsWindow(hwnd_to_destroy as HWND) != FALSE {
        let _ = DestroyWindow(hwnd_to_destroy as HWND);
    }
    if hwnd_to_destroy != 0 && GetProgmanWindow() == hwnd_to_destroy as HWND {
        let _ = SetProgmanWindow(null_mut());
    }

    if hwnd_to_destroy != 0 {
        HWND_TO_DESKTOP
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&hwnd_to_destroy);
    }
    DESKTOPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&desktop.handle);

    if clear_desktop_cb {
        let _ = tray_set_desktop_window(desktop.tray_ptr, null_mut());
    }
    if release_tray {
        tray_release(desktop.tray_ptr);
    }
    if uninit_ole {
        OleUninitialize();
    }
    if unlock_mod {
        unlock_module();
    }
}

// ---------------------------------------------------------------------------
// Progman WndProc (`CDesktopBrowser::s_DesktopWndProc` / `_WndProcBS`)
// ---------------------------------------------------------------------------

unsafe fn set_prop_flag(hwnd: HWND, name: &str, val: usize) {
    let w = to_wide_z(name);
    let _ = SetPropW(hwnd, w.as_ptr(), val);
}

unsafe fn remove_prop_flag(hwnd: HWND, name: &str) {
    let w = to_wide_z(name);
    let _ = RemovePropW(hwnd, w.as_ptr());
}

unsafe extern "win64" fn desktop_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        wm::NCCREATE => handle_nccreate(hwnd, msg, wparam, lparam),
        wm::CREATE => handle_create(hwnd),
        wm::ERASEBKGND => handle_erasebkgnd(hwnd, msg, wparam, lparam),
        wm::CLOSE => handle_close(hwnd, lparam),
        WM_ENDSESSION => handle_endsession(hwnd, wparam),
        // A synthetic SendMessage must not detach a still-live Progman.
        wm::DESTROY | wm::NCDESTROY => {
            if !crate::user32::window::get(hwnd as usize).is_some_and(|w| w.data().destroying) {
                return 0;
            }
            if msg == wm::DESTROY {
                handle_destroy(hwnd)
            } else {
                handle_ncdestroy(hwnd)
            }
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_nccreate(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if hwnd.is_null() || lparam == 0 {
        return 0;
    }
    // Reject synthetic WM_NCCREATE sent to an already-bound Progman window.
    if lookup_desktop_by_hwnd(hwnd).is_some() {
        return 0;
    }
    let Ok(raw_token) = guest_read::<8>(lparam as *const u8) else {
        return 0;
    };
    let token = usize::from_ne_bytes(raw_token);
    let Some(desktop) = lookup_desktop(token) else {
        return 0;
    };
    let tid = GetCurrentThreadId();
    {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.phase != DesktopPhase::Pending || desktop.owner_tid != tid || st.hwnd != 0 {
            return 0;
        }
        st.hwnd = hwnd as usize;
        st.phase = DesktopPhase::NcCreated;
    }
    HWND_TO_DESKTOP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hwnd as usize, token);

    let _ = SetWindowLongPtrW(hwnd, 0, token as isize);
    set_prop_flag(hwnd, PROP_MULTIMONITOR_ACTIVATION_EXCEPTION, 1);
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn handle_create(hwnd: HWND) -> LRESULT {
    let Some(desktop) = lookup_desktop_by_hwnd(hwnd) else {
        return -1;
    };
    let tid = GetCurrentThreadId();
    {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        if desktop.owner_tid != tid || st.hwnd != hwnd as usize {
            return -1;
        }
        // Guard against repeated/synthetic WM_CREATE after creation started.
        if st.create_started {
            return 0;
        }
        if st.phase != DesktopPhase::NcCreated {
            return -1;
        }
        st.create_started = true;
        st.phase = DesktopPhase::Creating;
    }

    // 1. Live COM callout: IDeskTray::GetTrayWindow(&hwnd_tray) outside locks.
    let hwnd_tray = match tray_get_tray_window(desktop.tray_ptr) {
        Ok(h) if !h.is_null() && h != hwnd && IsWindow(h) != FALSE => h,
        _ => return -1,
    };

    // Guard against callback destroying Progman or tearing down state.
    if IsWindow(hwnd) == FALSE {
        return -1;
    }
    {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.phase != DesktopPhase::Creating || st.hwnd != hwnd as usize {
            return -1;
        }
        st.hwnd_tray = hwnd_tray as usize;
    }

    // 2. Live COM callout: IDeskTray::SetDesktopWindow(hwnd) outside locks.
    if tray_set_desktop_window(desktop.tray_ptr, hwnd) < 0 {
        return -1;
    }

    // Guard against callback destroying Progman or tearing down state.
    if IsWindow(hwnd) == FALSE {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        st.desktop_window_notified = true;
        return -1;
    }
    {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        st.desktop_window_notified = true;
        if st.phase != DesktopPhase::Creating || st.hwnd != hwnd as usize {
            return -1;
        }
    }

    // 3. Acquire real guest-local shell & Progman ownership.
    if IsWindow(hwnd_tray) == FALSE {
        return -1;
    }
    if SetShellWindowEx(hwnd, hwnd) == FALSE {
        return -1;
    }
    if IsWindow(hwnd_tray) == FALSE || SetProgmanWindow(hwnd) != hwnd {
        return -1;
    }

    // Re-verify Progman survived SetShellWindowEx's synchronous SetWindowPos.
    if IsWindow(hwnd) == FALSE {
        if GetProgmanWindow() == hwnd {
            let _ = SetProgmanWindow(null_mut());
        }
        return -1;
    }

    // 4. Set retail desktop window properties (CDesktopBrowser::_OnCreate / WM_CREATE).
    set_prop_flag(hwnd, PROP_ALLOW_CONSENT_TO_STEAL_FOCUS, 1);
    set_prop_flag(hwnd, PROP_NON_RUDE_HWND, 1);
    set_prop_flag(hwnd, PROP_DESKTOP_WINDOW, 1);
    set_prop_flag(hwnd, PROP_PSZ_DESKTOP_TITLE_W, 1);

    let notify_tray = {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.phase != DesktopPhase::Creating || st.hwnd != hwnd as usize {
            return -1;
        }
        st.shell_owned = true;
        st.phase = DesktopPhase::Active;
        st.hwnd_tray
    };

    // 5. Notify tray that the desktop view is active (CDesktopBrowser::_ActivateView).
    if notify_tray != 0 && IsWindow(notify_tray as HWND) != FALSE {
        let _ = PostMessageW(notify_tray as HWND, TM_DESKTOPSTATE, 0, 0);
    }

    0
}

unsafe fn handle_erasebkgnd(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(desktop) = lookup_desktop_by_hwnd(hwnd) {
        let should_query = {
            let st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
            matches!(st.phase, DesktopPhase::Active | DesktopPhase::RunningLoop)
                && st.hwnd == hwnd as usize
                && !st.ncdestroy_ran
        };
        if should_query {
            // Retail _WndProcBS (0x0c01ab): queries IDeskTray::AppBarGetState().
            let _ = tray_appbar_get_state(desktop.tray_ptr);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn handle_close(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    if let Some(desktop) = lookup_desktop_by_hwnd(hwnd) {
        let tray_hwnd = {
            let st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(st.phase, DesktopPhase::Active | DesktopPhase::RunningLoop)
                && st.hwnd == hwnd as usize
                && !st.ncdestroy_ran
            {
                st.hwnd_tray
            } else {
                0
            }
        };
        if tray_hwnd != 0 && IsWindow(tray_hwnd as HWND) != FALSE {
            let _ = SendMessageW(tray_hwnd as HWND, TM_SHUTDOWN, 0, lparam);
        }
    }
    0
}

unsafe fn handle_endsession(hwnd: HWND, wparam: WPARAM) -> LRESULT {
    if wparam == 0 {
        return 0;
    }
    let Some(desktop) = lookup_desktop_by_hwnd(hwnd) else {
        return 0;
    };
    let should_run = {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.end_session_ran
            || st.ncdestroy_ran
            || !matches!(st.phase, DesktopPhase::Active | DesktopPhase::RunningLoop)
            || st.hwnd != hwnd as usize
        {
            false
        } else {
            st.end_session_ran = true;
            true
        }
    };
    if should_run {
        // Retail _WndProcBS (0x0c07b8): IDeskTray::SetVar(0, 0) then DestroyWindow(hwnd).
        let _ = tray_set_var(desktop.tray_ptr, 0, 0);
        if IsWindow(hwnd) != FALSE {
            let _ = DestroyWindow(hwnd);
        }
    }
    0
}

unsafe fn handle_destroy(hwnd: HWND) -> LRESULT {
    if let Some(desktop) = lookup_desktop_by_hwnd(hwnd) {
        let should_run = {
            let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.destroy_ran || st.hwnd != hwnd as usize {
                false
            } else {
                st.destroy_ran = true;
                true
            }
        };
        if should_run {
            remove_prop_flag(hwnd, PROP_ALLOW_CONSENT_TO_STEAL_FOCUS);
            remove_prop_flag(hwnd, PROP_DESKTOP_WINDOW);
            remove_prop_flag(hwnd, PROP_NON_RUDE_HWND);
        }
    }
    0
}

unsafe fn handle_ncdestroy(hwnd: HWND) -> LRESULT {
    let Some(desktop) = lookup_desktop_by_hwnd(hwnd) else {
        return 0;
    };
    let (should_run, was_active, tray_hwnd) = {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.ncdestroy_ran || st.hwnd != hwnd as usize {
            (false, false, 0)
        } else {
            st.ncdestroy_ran = true;
            let active = st.shell_owned;
            let tray = st.hwnd_tray;
            st.hwnd = 0;
            st.shell_owned = false;
            (true, active, tray)
        }
    };
    if !should_run {
        return 0;
    }

    HWND_TO_DESKTOP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hwnd as usize));

    remove_prop_flag(hwnd, PROP_PSZ_DESKTOP_TITLE_W);
    remove_prop_flag(hwnd, PROP_MULTIMONITOR_ACTIVATION_EXCEPTION);
    let _ = SetWindowLongPtrW(hwnd, 0, 0);

    if GetProgmanWindow() == hwnd {
        let _ = SetProgmanWindow(null_mut());
    }

    // Only notify tray and post WM_QUIT when a live desktop is torn down (never
    // during failed WM_CREATE rollback).
    if was_active {
        if tray_hwnd != 0 && IsWindow(tray_hwnd as HWND) != FALSE {
            let _ = PostMessageW(tray_hwnd as HWND, wm::QUIT, 0, 0);
        }
        PostQuitMessage(0);
    }
    0
}

// ---------------------------------------------------------------------------
// FriendlySetForegroundWindow (retail shell32.dll 0x1393d0 / 0x0cf49c)
// ---------------------------------------------------------------------------

unsafe fn friendly_set_foreground_window(hwnd: HWND) {
    if hwnd.is_null() || IsWindow(hwnd) == FALSE {
        return;
    }
    let fg = GetForegroundWindow();
    if !fg.is_null() {
        let mut fg_pid: u32 = 0;
        let _ = GetWindowThreadProcessId(fg, &mut fg_pid);
        if fg_pid != GetCurrentProcessId() {
            return;
        }
    }
    let _ = SetForegroundWindow(hwnd);
}

// ---------------------------------------------------------------------------
// Exported ordinal-only entry points (`shdocvw.#119`, `shdocvw.#120`)
// ---------------------------------------------------------------------------

/// `shdocvw.#119` (`SHCreateDesktop`, historical identity with `shell32.#200`).
///
/// Win64 ABI: `HANDLE WINAPI SHCreateDesktop(IDeskTray *pdt)`.
pub(super) unsafe extern "win64" fn sh_create_desktop(pdt: *mut c_void) -> HANDLE {
    if EXITING.with(|exiting| exiting.get()) {
        set_last_error(err::ERROR_ACCESS_DENIED);
        return null_mut();
    }
    if let Err(e) = validate_idesktray_all(pdt) {
        set_last_error(e);
        return null_mut();
    }

    let tid = GetCurrentThreadId();
    let handle = alloc_desktop_handle();
    let desktop = Arc::new(DesktopInstance::new(handle, tid, pdt as usize));

    {
        let mut map = DESKTOPS.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_LIVE_DESKTOPS {
            set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return null_mut();
        }
        map.insert(handle, Arc::clone(&desktop));
    }

    lock_module();
    desktop
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .module_locked = true;

    // 1. Retain IDeskTray (`CDesktopBrowser::ctor`).
    if tray_add_ref(desktop.tray_ptr).is_err() {
        finalize_desktop(&desktop, false);
        set_last_error(err::ERROR_NOACCESS);
        return null_mut();
    }
    desktop
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tray_addrefed = true;

    // 2. Initialize OLE STA on the desktop thread (`SHCreateDesktop`).
    let ole_hr = OleInitialize(null_mut());
    if ole_hr >= 0 {
        desktop
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ole_owned = true;
    } else {
        finalize_desktop(&desktop, false);
        return null_mut();
    }

    // 3. Register `"Progman"` class (`RegisterDesktopClass`).
    if let Err(e) = ensure_progman_class() {
        finalize_desktop(&desktop, false);
        set_last_error(e);
        return null_mut();
    }

    // 4. Create the `"Progman"` / `"Program Manager"` window over virtual screen.
    let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let cx = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let cy = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    let cls_w = to_wide_z(PROGMAN_CLASS_NAME);
    let title_w = to_wide_z(PROGRAM_MANAGER_TITLE);

    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        cls_w.as_ptr(),
        title_w.as_ptr(),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        cx,
        cy,
        null_mut(),
        0,
        null_mut(),
        handle as LPVOID,
    );

    let created_ok = !hwnd.is_null() && IsWindow(hwnd) != FALSE && {
        let st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        st.phase == DesktopPhase::Active && st.hwnd == hwnd as usize && st.shell_owned
    };

    if !created_ok {
        finalize_desktop(&desktop, true);
        return null_mut();
    }

    handle as HANDLE
}

/// `shdocvw.#120` (`SHDesktopMessageLoop`, historical identity with `shell32.#201`).
///
/// Win64 ABI: `BOOL WINAPI SHDesktopMessageLoop(HANDLE hDesktop)`.
pub(super) unsafe extern "win64" fn sh_desktop_message_loop(h_desktop: HANDLE) -> BOOL {
    if h_desktop.is_null() {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(desktop) = lookup_desktop(h_desktop as usize) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };

    let tid = GetCurrentThreadId();
    if desktop.owner_tid != tid {
        set_last_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    let hwnd = {
        let mut st = desktop.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.phase {
            DesktopPhase::Active => {
                st.phase = DesktopPhase::RunningLoop;
                st.hwnd
            }
            DesktopPhase::RunningLoop => {
                set_last_error(err::ERROR_ACCESS_DENIED);
                return FALSE;
            }
            _ => {
                set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            }
        }
    };

    // 1. FriendlySetForegroundWindow(hwnd).
    if hwnd != 0 {
        friendly_set_foreground_window(hwnd as HWND);
    }

    // 2. Real Win32 message loop (`CDesktopBrowser::_MessageLoop`).
    let mut msg = MSG::default();
    loop {
        if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) == FALSE {
            if !desktop.is_window_live() {
                break;
            }
            WaitMessage();
            continue;
        }
        if msg.message == wm::QUIT {
            break;
        }
        let _ = TranslateMessage(&msg);
        let _ = DispatchMessageW(&msg);
    }

    // 3. Teardown: DestroyWindow(hwnd) if still alive, clear ownership, release
    //    IDeskTray once, OleUninitialize once, invalidate handle.
    finalize_desktop(&desktop, false);
    TRUE
}

// ---------------------------------------------------------------------------
// Native unit tests (kept strictly at bottom of file for build.rs export scan)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{register_vtable_once, register_vtable_ptrs, Guid};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::teb::last_error;
    use crate::types::{E_FAIL, E_NOINTERFACE, INVALID_HANDLE_VALUE, S_OK};
    use crate::user32::class::UnregisterClassW;
    use crate::user32::window::{
        FindWindowW, GetClassNameW, GetPropW, GetShellWindow, GetWindowLongPtrW, GetWindowLongW,
        GetWindowRect, GetWindowTextW, SetShellWindow,
    };
    use crate::user32::RECT;
    use std::ptr::{null, read_unaligned, write_unaligned};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32};
    use std::sync::OnceLock;

    const PAGE_STRIDE: usize = 0x4000;
    const GWL_STYLE: i32 = -16;
    const GWL_EXSTYLE: i32 = -20;
    const WM_APP_REENTRANT: u32 = 0x8001;
    const WM_APP_PING: u32 = 0x8002;

    static DESKTOP_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    struct TrayTestState {
        refs: AtomicU32,
        addref_calls: AtomicU32,
        release_calls: AtomicU32,
        appbar_calls: AtomicU32,
        get_tray_calls: AtomicU32,
        set_desktop_calls: AtomicU32,
        set_desktop_null_calls: AtomicU32,
        set_var_calls: AtomicU32,
        last_var: AtomicI32,
        last_val: AtomicU32,
        tray_hwnd: AtomicUsize,
        desktop_hwnd: AtomicUsize,
        get_tray_hr: AtomicI32,
        set_desktop_hr: AtomicI32,
        destroy_progman_in_get_tray: AtomicBool,
        corrupt_vtbl_page_in_get_tray: AtomicUsize,
    }

    impl TrayTestState {
        fn new(tray_hwnd: HWND) -> Self {
            Self {
                refs: AtomicU32::new(1),
                addref_calls: AtomicU32::new(0),
                release_calls: AtomicU32::new(0),
                appbar_calls: AtomicU32::new(0),
                get_tray_calls: AtomicU32::new(0),
                set_desktop_calls: AtomicU32::new(0),
                set_desktop_null_calls: AtomicU32::new(0),
                set_var_calls: AtomicU32::new(0),
                last_var: AtomicI32::new(-1),
                last_val: AtomicU32::new(0xFFFF_FFFF),
                tray_hwnd: AtomicUsize::new(tray_hwnd as usize),
                desktop_hwnd: AtomicUsize::new(0),
                get_tray_hr: AtomicI32::new(S_OK),
                set_desktop_hr: AtomicI32::new(S_OK),
                destroy_progman_in_get_tray: AtomicBool::new(false),
                corrupt_vtbl_page_in_get_tray: AtomicUsize::new(0),
            }
        }
    }

    #[repr(C)]
    struct MockDeskTray {
        vtbl: *const usize,
        state: *const TrayTestState,
    }

    unsafe fn mock_state<'a>(this: *mut MockDeskTray) -> &'a TrayTestState {
        let obj = read_unaligned(this);
        &*obj.state
    }

    unsafe extern "win64" fn mock_tray_qi(
        _this: *mut MockDeskTray,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            write_unaligned(ppv, null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_tray_addref(this: *mut MockDeskTray) -> u32 {
        let st = mock_state(this);
        st.addref_calls.fetch_add(1, Ordering::SeqCst);
        st.refs.fetch_add(1, Ordering::SeqCst) + 1
    }

    unsafe extern "win64" fn mock_tray_release(this: *mut MockDeskTray) -> u32 {
        let st = mock_state(this);
        st.release_calls.fetch_add(1, Ordering::SeqCst);
        st.refs.fetch_sub(1, Ordering::SeqCst).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_tray_appbar_get_state(this: *mut MockDeskTray) -> u32 {
        let st = mock_state(this);
        st.appbar_calls.fetch_add(1, Ordering::SeqCst);
        2 // ABS_ALWAYSONTOP
    }

    unsafe extern "win64" fn mock_tray_get_tray_window(
        this: *mut MockDeskTray,
        out: *mut HWND,
    ) -> HRESULT {
        let st = mock_state(this);
        st.get_tray_calls.fetch_add(1, Ordering::SeqCst);
        if st.destroy_progman_in_get_tray.swap(false, Ordering::SeqCst) {
            let cls = to_wide_z(PROGMAN_CLASS_NAME);
            let prog = FindWindowW(cls.as_ptr(), null());
            if !prog.is_null() {
                let _ = DestroyWindow(prog);
            }
        }
        let corrupt_page = st.corrupt_vtbl_page_in_get_tray.swap(0, Ordering::SeqCst);
        if corrupt_page != 0 {
            let mut old = 0u32;
            let _ = VirtualProtect(
                corrupt_page as *mut c_void,
                PAGE_STRIDE,
                PAGE_NOACCESS,
                &mut old,
            );
        }
        let hr = st.get_tray_hr.load(Ordering::SeqCst);
        if !out.is_null() {
            write_unaligned(out, st.tray_hwnd.load(Ordering::SeqCst) as HWND);
        }
        hr
    }

    unsafe extern "win64" fn mock_tray_set_desktop_window(
        this: *mut MockDeskTray,
        hwnd: HWND,
    ) -> HRESULT {
        let st = mock_state(this);
        if hwnd.is_null() {
            st.set_desktop_null_calls.fetch_add(1, Ordering::SeqCst);
        } else {
            st.set_desktop_calls.fetch_add(1, Ordering::SeqCst);
        }
        st.desktop_hwnd.store(hwnd as usize, Ordering::SeqCst);
        st.set_desktop_hr.load(Ordering::SeqCst)
    }

    unsafe extern "win64" fn mock_tray_set_var(
        this: *mut MockDeskTray,
        var: i32,
        val: u32,
    ) -> HRESULT {
        let st = mock_state(this);
        st.set_var_calls.fetch_add(1, Ordering::SeqCst);
        st.last_var.store(var, Ordering::SeqCst);
        st.last_val.store(val, Ordering::SeqCst);
        S_OK
    }

    static MOCK_TRAY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

    fn mock_tray_vtbl() -> *const usize {
        register_vtable_once(&MOCK_TRAY_VTBL, || {
            [
                mock_tray_qi as *const () as usize,
                mock_tray_addref as *const () as usize,
                mock_tray_release as *const () as usize,
                mock_tray_appbar_get_state as *const () as usize,
                mock_tray_get_tray_window as *const () as usize,
                mock_tray_set_desktop_window as *const () as usize,
                mock_tray_set_var as *const () as usize,
            ]
        })
    }

    // Guest-style live tray window state for observing real posted/sent messages.
    struct TrayWndObs {
        desktop_state_msgs: AtomicU32,
        shutdown_msgs: AtomicU32,
        last_shutdown_lparam: AtomicUsize,
        ping_msgs: AtomicU32,
        reentrant_loop_result: AtomicI32,
        active_desktop_handle: AtomicUsize,
        active_progman_hwnd: AtomicUsize,
    }

    static TRAY_WND_OBS: LazyLock<TrayWndObs> = LazyLock::new(|| TrayWndObs {
        desktop_state_msgs: AtomicU32::new(0),
        shutdown_msgs: AtomicU32::new(0),
        last_shutdown_lparam: AtomicUsize::new(0),
        ping_msgs: AtomicU32::new(0),
        reentrant_loop_result: AtomicI32::new(-1),
        active_desktop_handle: AtomicUsize::new(0),
        active_progman_hwnd: AtomicUsize::new(0),
    });

    fn reset_tray_obs() {
        TRAY_WND_OBS.desktop_state_msgs.store(0, Ordering::SeqCst);
        TRAY_WND_OBS.shutdown_msgs.store(0, Ordering::SeqCst);
        TRAY_WND_OBS.last_shutdown_lparam.store(0, Ordering::SeqCst);
        TRAY_WND_OBS.ping_msgs.store(0, Ordering::SeqCst);
        TRAY_WND_OBS
            .reentrant_loop_result
            .store(-1, Ordering::SeqCst);
        TRAY_WND_OBS
            .active_desktop_handle
            .store(0, Ordering::SeqCst);
        TRAY_WND_OBS.active_progman_hwnd.store(0, Ordering::SeqCst);
    }

    unsafe extern "win64" fn test_tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            TM_DESKTOPSTATE => {
                TRAY_WND_OBS
                    .desktop_state_msgs
                    .fetch_add(1, Ordering::SeqCst);
                0
            }
            TM_SHUTDOWN => {
                TRAY_WND_OBS.shutdown_msgs.fetch_add(1, Ordering::SeqCst);
                TRAY_WND_OBS
                    .last_shutdown_lparam
                    .store(lparam as usize, Ordering::SeqCst);
                0
            }
            WM_APP_PING => {
                TRAY_WND_OBS.ping_msgs.fetch_add(1, Ordering::SeqCst);
                0
            }
            WM_APP_REENTRANT => {
                let h = TRAY_WND_OBS.active_desktop_handle.load(Ordering::SeqCst) as HANDLE;
                let r = sh_desktop_message_loop(h);
                TRAY_WND_OBS
                    .reentrant_loop_result
                    .store(r, Ordering::SeqCst);
                // Tamper with Progman extra slot 0 to prove teardown does not trust it.
                let prog = TRAY_WND_OBS.active_progman_hwnd.load(Ordering::SeqCst) as HWND;
                if !prog.is_null() {
                    let _ = SetWindowLongPtrW(prog, 0, 0xDEADusize as isize);
                }
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn create_test_tray_window(cls_name: &str) -> HWND {
        let cls_w = to_wide_z(cls_name);
        let wc = WNDCLASS {
            style: 0,
            wndproc: register_typed_host_wndproc(test_tray_wnd_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls_w.as_ptr() as usize,
        };
        let _ = class::RegisterClassW(&wc);
        let title_w = to_wide_z("TestTray");
        CreateWindowExW(
            0,
            cls_w.as_ptr(),
            title_w.as_ptr(),
            WS_POPUP,
            0,
            0,
            100,
            32,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    unsafe fn drain_thread_messages() {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, null_mut(), wm::QUIT, wm::QUIT, PM_REMOVE) != FALSE {}
    }

    #[test]
    fn export_visibility_matches_wine12_noname_spec() {
        let _: unsafe extern "win64" fn(*mut c_void) -> HANDLE = sh_create_desktop;
        let _: unsafe extern "win64" fn(HANDLE) -> BOOL = sh_desktop_message_loop;

        for (ord, ptr, hidden) in [
            (119u16, sh_create_desktop as *const (), "SHCreateDesktop"),
            (
                120u16,
                sh_desktop_message_loop as *const (),
                "SHDesktopMessageLoop",
            ),
        ] {
            assert_eq!(crate::lookup_ordinal("shdocvw.dll", ord), Some(ptr));
            assert!(crate::lookup("shdocvw.dll", hidden).is_none());
            assert!(crate::lookup("shdocvw.dll", &format!("#{ord}")).is_none());
        }
    }

    #[test]
    fn desktop_create_loop_callbacks_and_teardown_roundtrip() {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            drain_thread_messages();
            reset_tray_obs();
            assert!(GetShellWindow().is_null());
            assert!(GetProgmanWindow().is_null());

            let tray_hwnd = create_test_tray_window("PfDesktop325Tray1");
            assert!(!tray_hwnd.is_null());
            let tray_state = TrayTestState::new(tray_hwnd);
            let mut tray = MockDeskTray {
                vtbl: mock_tray_vtbl(),
                state: &tray_state,
            };

            let h = sh_create_desktop((&mut tray as *mut MockDeskTray).cast());
            assert!(!h.is_null());
            assert_eq!(tray_state.addref_calls.load(Ordering::SeqCst), 1);
            assert_eq!(tray_state.refs.load(Ordering::SeqCst), 2);
            assert_eq!(tray_state.get_tray_calls.load(Ordering::SeqCst), 1);
            assert_eq!(tray_state.set_desktop_calls.load(Ordering::SeqCst), 1);

            let progman = tray_state.desktop_hwnd.load(Ordering::SeqCst) as HWND;
            assert!(!progman.is_null());
            assert_ne!(progman, tray_hwnd);
            assert_ne!(progman as usize, h as usize);
            assert_eq!(IsWindow(progman), TRUE);
            assert_eq!(GetShellWindow(), progman);
            assert_eq!(GetProgmanWindow(), progman);

            let cls_w = to_wide_z(PROGMAN_CLASS_NAME);
            let title_w = to_wide_z(PROGRAM_MANAGER_TITLE);
            assert_eq!(FindWindowW(cls_w.as_ptr(), title_w.as_ptr()), progman);

            let mut cls_buf = [0u16; 32];
            let cls_len = GetClassNameW(progman, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
            assert_eq!(
                String::from_utf16_lossy(&cls_buf[..cls_len as usize]),
                PROGMAN_CLASS_NAME
            );
            let mut title_buf = [0u16; 64];
            let title_len = GetWindowTextW(progman, title_buf.as_mut_ptr(), title_buf.len() as i32);
            assert_eq!(
                String::from_utf16_lossy(&title_buf[..title_len as usize]),
                PROGRAM_MANAGER_TITLE
            );

            let style = GetWindowLongW(progman, GWL_STYLE) as u32;
            let exstyle = GetWindowLongW(progman, GWL_EXSTYLE) as u32;
            assert_eq!(
                style & (WS_POPUP | WS_CLIPCHILDREN),
                WS_POPUP | WS_CLIPCHILDREN
            );
            assert_eq!(exstyle & WS_EX_TOOLWINDOW, WS_EX_TOOLWINDOW);
            assert_eq!(GetWindowLongPtrW(progman, 0) as usize, h as usize);

            let mut rc = RECT::default();
            assert_eq!(GetWindowRect(progman, &mut rc), TRUE);
            assert_eq!(rc.left, GetSystemMetrics(SM_XVIRTUALSCREEN));
            assert_eq!(rc.top, GetSystemMetrics(SM_YVIRTUALSCREEN));

            for prop in [
                PROP_ALLOW_CONSENT_TO_STEAL_FOCUS,
                PROP_NON_RUDE_HWND,
                PROP_DESKTOP_WINDOW,
                PROP_MULTIMONITOR_ACTIVATION_EXCEPTION,
                PROP_PSZ_DESKTOP_TITLE_W,
            ] {
                let p_w = to_wide_z(prop);
                assert_ne!(GetPropW(progman, p_w.as_ptr()), 0, "missing prop {prop}");
            }

            // Repeated synthetic WM_CREATE / WM_NCCREATE must not re-invoke tray callbacks.
            assert_eq!(SendMessageW(progman, wm::CREATE, 0, 0), 0);
            assert_eq!(SendMessageW(progman, wm::NCCREATE, 0, 0), 0);
            assert_eq!(tray_state.get_tray_calls.load(Ordering::SeqCst), 1);
            assert_eq!(tray_state.set_desktop_calls.load(Ordering::SeqCst), 1);

            // Forged CreateWindowExW("Progman", ...) with active handle must fail in WM_NCCREATE.
            let forged = CreateWindowExW(
                0,
                cls_w.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP,
                0,
                0,
                16,
                16,
                null_mut(),
                0,
                null_mut(),
                h,
            );
            assert!(forged.is_null());

            // Queue live messages: erasebkgnd, close -> tray shutdown, ping, re-entrant loop + quit.
            TRAY_WND_OBS
                .active_desktop_handle
                .store(h as usize, Ordering::SeqCst);
            TRAY_WND_OBS
                .active_progman_hwnd
                .store(progman as usize, Ordering::SeqCst);
            assert_eq!(PostMessageW(progman, wm::ERASEBKGND, 0, 0), TRUE);
            assert_eq!(PostMessageW(progman, wm::CLOSE, 0, 0x4321), TRUE);
            assert_eq!(PostMessageW(tray_hwnd, WM_APP_PING, 0, 0), TRUE);
            assert_eq!(PostMessageW(tray_hwnd, WM_APP_REENTRANT, 0, 0), TRUE);

            assert_eq!(sh_desktop_message_loop(h), TRUE);

            assert_eq!(TRAY_WND_OBS.desktop_state_msgs.load(Ordering::SeqCst), 1);
            assert_eq!(tray_state.appbar_calls.load(Ordering::SeqCst), 1);
            assert_eq!(TRAY_WND_OBS.shutdown_msgs.load(Ordering::SeqCst), 1);
            assert_eq!(
                TRAY_WND_OBS.last_shutdown_lparam.load(Ordering::SeqCst),
                0x4321
            );
            assert_eq!(TRAY_WND_OBS.ping_msgs.load(Ordering::SeqCst), 1);
            assert_eq!(
                TRAY_WND_OBS.reentrant_loop_result.load(Ordering::SeqCst),
                FALSE
            );

            // Verify complete teardown & stale handle rejection.
            assert_eq!(IsWindow(progman), FALSE);
            assert!(GetShellWindow().is_null());
            assert!(GetProgmanWindow().is_null());
            assert_eq!(tray_state.release_calls.load(Ordering::SeqCst), 1);
            assert_eq!(tray_state.refs.load(Ordering::SeqCst), 1);

            // WM_NCDESTROY posted WM_QUIT to tray_hwnd.
            let mut qmsg = MSG::default();
            assert_eq!(
                PeekMessageW(&mut qmsg, tray_hwnd, wm::QUIT, wm::QUIT, PM_REMOVE),
                TRUE
            );
            assert_eq!(qmsg.message, wm::QUIT);
            assert_eq!(qmsg.hwnd, tray_hwnd as usize);

            // Stale handle is rejected without double-releasing tray.
            assert_eq!(sh_desktop_message_loop(h), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(tray_state.release_calls.load(Ordering::SeqCst), 1);

            drain_thread_messages();
            assert_eq!(DestroyWindow(tray_hwnd), TRUE);
        }
    }

    #[test]
    fn desktop_endsession_and_cross_thread_wakeup_and_rejection() {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            drain_thread_messages();
            reset_tray_obs();
            assert!(GetShellWindow().is_null());
            assert!(GetProgmanWindow().is_null());

            let tray_hwnd = create_test_tray_window("PfDesktop325Tray2");
            assert!(!tray_hwnd.is_null());
            let tray_state = TrayTestState::new(tray_hwnd);
            let mut tray = MockDeskTray {
                vtbl: mock_tray_vtbl(),
                state: &tray_state,
            };

            let h = sh_create_desktop((&mut tray as *mut MockDeskTray).cast());
            assert!(!h.is_null());
            let progman = tray_state.desktop_hwnd.load(Ordering::SeqCst) as HWND;

            let h_usize = h as usize;
            let prog_usize = progman as usize;
            let worker = std::thread::spawn(move || {
                // Cross-thread SHDesktopMessageLoop must fail with ERROR_ACCESS_DENIED.
                let wrong_tid = sh_desktop_message_loop(h_usize as HANDLE);
                let wrong_err = last_error();
                // WM_ENDSESSION(FALSE) is a no-op; WM_ENDSESSION(TRUE) invokes SetVar(0,0) and destroys Progman.
                assert_eq!(PostMessageW(prog_usize as HWND, WM_ENDSESSION, 0, 0), TRUE);
                assert_eq!(PostMessageW(prog_usize as HWND, WM_ENDSESSION, 1, 0), TRUE);
                assert_eq!(PostMessageW(prog_usize as HWND, WM_ENDSESSION, 1, 0), TRUE);
                (wrong_tid, wrong_err)
            });

            assert_eq!(sh_desktop_message_loop(h), TRUE);
            let (wrong_tid, wrong_err) = worker.join().unwrap();
            assert_eq!(wrong_tid, FALSE);
            assert_eq!(wrong_err, err::ERROR_ACCESS_DENIED);

            // SetVar(0, 0) ran strictly once despite repeated WM_ENDSESSION(TRUE).
            assert_eq!(tray_state.set_var_calls.load(Ordering::SeqCst), 1);
            assert_eq!(tray_state.last_var.load(Ordering::SeqCst), 0);
            assert_eq!(tray_state.last_val.load(Ordering::SeqCst), 0);
            assert_eq!(IsWindow(progman), FALSE);
            assert!(GetShellWindow().is_null());
            assert!(GetProgmanWindow().is_null());
            assert_eq!(tray_state.release_calls.load(Ordering::SeqCst), 1);
            assert_eq!(tray_state.refs.load(Ordering::SeqCst), 1);

            drain_thread_messages();
            assert_eq!(DestroyWindow(tray_hwnd), TRUE);
        }
    }

    #[test]
    fn desktop_negative_rollback_and_collision_guards() {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            drain_thread_messages();
            assert!(GetShellWindow().is_null());
            assert!(GetProgmanWindow().is_null());

            // Invalid inputs to SHCreateDesktop / SHDesktopMessageLoop.
            assert!(sh_create_desktop(null_mut()).is_null());
            assert_eq!(sh_desktop_message_loop(null_mut()), FALSE);
            assert_eq!(sh_desktop_message_loop(INVALID_HANDLE_VALUE), FALSE);
            assert_eq!(sh_desktop_message_loop(0x1234_5678usize as HANDLE), FALSE);

            let tray_hwnd = create_test_tray_window("PfDesktop325TrayNeg");
            assert!(!tray_hwnd.is_null());
            assert_eq!(sh_desktop_message_loop(tray_hwnd as HANDLE), FALSE);

            // 1. GetTrayWindow returns E_FAIL -> full rollback, no SetDesktopWindow, no stray WM_QUIT.
            {
                let st = TrayTestState::new(tray_hwnd);
                st.get_tray_hr.store(E_FAIL, Ordering::SeqCst);
                let mut tray = MockDeskTray {
                    vtbl: mock_tray_vtbl(),
                    state: &st,
                };
                assert!(sh_create_desktop((&mut tray as *mut MockDeskTray).cast()).is_null());
                assert_eq!(st.addref_calls.load(Ordering::SeqCst), 1);
                assert_eq!(st.release_calls.load(Ordering::SeqCst), 1);
                assert_eq!(st.refs.load(Ordering::SeqCst), 1);
                assert_eq!(st.set_desktop_calls.load(Ordering::SeqCst), 0);
                assert!(GetShellWindow().is_null());
                assert!(GetProgmanWindow().is_null());
                let mut m = MSG::default();
                assert_eq!(
                    PeekMessageW(&mut m, null_mut(), wm::QUIT, wm::QUIT, PM_REMOVE),
                    FALSE
                );
            }

            // 2. GetTrayWindow returns S_OK with NULL tray HWND -> rejected (no dummy tray).
            {
                let st = TrayTestState::new(null_mut());
                let mut tray = MockDeskTray {
                    vtbl: mock_tray_vtbl(),
                    state: &st,
                };
                assert!(sh_create_desktop((&mut tray as *mut MockDeskTray).cast()).is_null());
                assert_eq!(st.refs.load(Ordering::SeqCst), 1);
                assert_eq!(st.set_desktop_calls.load(Ordering::SeqCst), 0);
                assert!(GetShellWindow().is_null());
            }

            // 3. GetTrayWindow returns S_OK with non-window HWND -> rejected (no autoaccept).
            {
                let st = TrayTestState::new(0x000B_AD00usize as HWND);
                let mut tray = MockDeskTray {
                    vtbl: mock_tray_vtbl(),
                    state: &st,
                };
                assert!(sh_create_desktop((&mut tray as *mut MockDeskTray).cast()).is_null());
                assert_eq!(st.refs.load(Ordering::SeqCst), 1);
                assert_eq!(st.set_desktop_calls.load(Ordering::SeqCst), 0);
            }

            // 4. SetDesktopWindow returns E_FAIL -> full rollback.
            {
                let st = TrayTestState::new(tray_hwnd);
                st.set_desktop_hr.store(E_FAIL, Ordering::SeqCst);
                let mut tray = MockDeskTray {
                    vtbl: mock_tray_vtbl(),
                    state: &st,
                };
                assert!(sh_create_desktop((&mut tray as *mut MockDeskTray).cast()).is_null());
                assert_eq!(st.refs.load(Ordering::SeqCst), 1);
                assert_eq!(st.set_desktop_calls.load(Ordering::SeqCst), 1);
                assert!(GetShellWindow().is_null());
                assert!(GetProgmanWindow().is_null());
            }

            // 5. GetTrayWindow synchronously destroys Progman -> rejected & rolled back.
            {
                let st = TrayTestState::new(tray_hwnd);
                st.destroy_progman_in_get_tray.store(true, Ordering::SeqCst);
                let mut tray = MockDeskTray {
                    vtbl: mock_tray_vtbl(),
                    state: &st,
                };
                assert!(sh_create_desktop((&mut tray as *mut MockDeskTray).cast()).is_null());
                assert_eq!(st.refs.load(Ordering::SeqCst), 1);
                assert!(GetShellWindow().is_null());
                assert!(GetProgmanWindow().is_null());
            }

            // 6. Second SHCreateDesktop while shell window is already owned -> fails & rolls back SetDesktopWindow(NULL).
            {
                assert_eq!(SetShellWindow(tray_hwnd), TRUE);
                let st = TrayTestState::new(tray_hwnd);
                let mut tray = MockDeskTray {
                    vtbl: mock_tray_vtbl(),
                    state: &st,
                };
                assert!(sh_create_desktop((&mut tray as *mut MockDeskTray).cast()).is_null());
                assert_eq!(st.set_desktop_calls.load(Ordering::SeqCst), 1);
                assert_eq!(st.set_desktop_null_calls.load(Ordering::SeqCst), 1);
                assert_eq!(st.refs.load(Ordering::SeqCst), 1);
                assert_eq!(GetShellWindow(), tray_hwnd);
                assert!(GetProgmanWindow().is_null());
            }

            assert_eq!(DestroyWindow(tray_hwnd), TRUE);
            assert!(GetShellWindow().is_null());

            // 7. Foreign `"Progman"` class collision must be rejected without hijacking.
            let prog_w = to_wide_z(PROGMAN_CLASS_NAME);
            let _ = UnregisterClassW(prog_w.as_ptr(), null_mut());
            *PROGMAN_CLASS.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let foreign_wc = WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(test_tray_wnd_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: prog_w.as_ptr() as usize,
            };
            assert_ne!(class::RegisterClassW(&foreign_wc), 0);

            let tray2 = create_test_tray_window("PfDesktop325TrayForeign");
            let st2 = TrayTestState::new(tray2);
            let mut tray_obj2 = MockDeskTray {
                vtbl: mock_tray_vtbl(),
                state: &st2,
            };
            assert!(sh_create_desktop((&mut tray_obj2 as *mut MockDeskTray).cast()).is_null());
            assert_eq!(last_error(), err::ERROR_CLASS_ALREADY_EXISTS);
            assert_eq!(st2.refs.load(Ordering::SeqCst), 1);

            assert_eq!(UnregisterClassW(prog_w.as_ptr(), null_mut()), TRUE);
            assert_eq!(DestroyWindow(tray2), TRUE);
            drain_thread_messages();
        }
    }

    #[test]
    fn desktop_16kib_guard_boundaries_unaligned_and_midflight_corruption() {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            drain_thread_messages();
            let tray_hwnd = create_test_tray_window("PfDesktop325TrayGuard");
            assert!(!tray_hwnd.is_null());

            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let guard = pages.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            // 1. Direct PAGE_NOACCESS and 16 KiB straddling IDeskTray pointer.
            assert!(sh_create_desktop(guard.cast()).is_null());
            assert!(sh_create_desktop(guard.sub(4).cast()).is_null());

            // 2. Valid object pointing to PAGE_NOACCESS vtable.
            let st = TrayTestState::new(tray_hwnd);
            let mut bad_tray = MockDeskTray {
                vtbl: guard.cast(),
                state: &st,
            };
            assert!(sh_create_desktop((&mut bad_tray as *mut MockDeskTray).cast()).is_null());
            assert_eq!(st.addref_calls.load(Ordering::SeqCst), 0);

            // 3. Truncated 7-slot vtable straddling 16 KiB guard (slot 6 half-unmapped).
            let trunc_vtbl = guard.sub(IDESKTRAY_SLOT_COUNT * 8 - 4);
            let valid_slots = [
                mock_tray_qi as *const () as usize,
                mock_tray_addref as *const () as usize,
                mock_tray_release as *const () as usize,
                mock_tray_appbar_get_state as *const () as usize,
                mock_tray_get_tray_window as *const () as usize,
                mock_tray_set_desktop_window as *const () as usize,
            ];
            register_vtable_ptrs(&valid_slots);
            for (i, &fn_ptr) in valid_slots.iter().enumerate() {
                write_unaligned(trunc_vtbl.add(i * 8).cast::<usize>(), fn_ptr);
            }
            bad_tray.vtbl = trunc_vtbl.cast();
            assert!(sh_create_desktop((&mut bad_tray as *mut MockDeskTray).cast()).is_null());
            assert_eq!(st.addref_calls.load(Ordering::SeqCst), 0);

            // 4. Vtable slot pointing to non-executable RW data rejected before AddRef.
            let mut rw_vtbl = [0usize; IDESKTRAY_SLOT_COUNT];
            std::ptr::copy_nonoverlapping(
                mock_tray_vtbl(),
                rw_vtbl.as_mut_ptr(),
                IDESKTRAY_SLOT_COUNT,
            );
            rw_vtbl[IDESKTRAY_SLOT_SET_DESKTOP_WINDOW] = pages.add(64) as usize;
            bad_tray.vtbl = rw_vtbl.as_ptr();
            assert!(sh_create_desktop((&mut bad_tray as *mut MockDeskTray).cast()).is_null());
            assert_eq!(st.addref_calls.load(Ordering::SeqCst), 0);

            // 5. Mid-flight vtable page becomes PAGE_NOACCESS inside GetTrayWindow -> fails & rolls back safely.
            let mut_vtbl_page = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!mut_vtbl_page.is_null());
            std::ptr::copy_nonoverlapping(
                mock_tray_vtbl() as *const u8,
                mut_vtbl_page,
                IDESKTRAY_SLOT_COUNT * 8,
            );
            let st_corrupt = TrayTestState::new(tray_hwnd);
            st_corrupt
                .corrupt_vtbl_page_in_get_tray
                .store(mut_vtbl_page as usize, Ordering::SeqCst);
            let mut tray_corrupt = MockDeskTray {
                vtbl: mut_vtbl_page.cast(),
                state: &st_corrupt,
            };
            assert!(sh_create_desktop((&mut tray_corrupt as *mut MockDeskTray).cast()).is_null());
            assert!(GetShellWindow().is_null());
            assert!(GetProgmanWindow().is_null());
            assert_eq!(
                VirtualProtect(
                    mut_vtbl_page.cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE,
                    &mut old_prot
                ),
                TRUE
            );
            assert_eq!(VirtualFree(mut_vtbl_page.cast(), 0, MEM_RELEASE), TRUE);

            // 6. Unaligned (+1) valid IDeskTray object AND unaligned (+1) vtable succeed.
            let unaligned_vtbl = pages.add(1);
            std::ptr::copy_nonoverlapping(
                mock_tray_vtbl() as *const u8,
                unaligned_vtbl,
                IDESKTRAY_SLOT_COUNT * 8,
            );
            let unaligned_obj = pages.add(129);
            let st_unaligned = TrayTestState::new(tray_hwnd);
            write_unaligned(
                unaligned_obj.cast::<MockDeskTray>(),
                MockDeskTray {
                    vtbl: unaligned_vtbl.cast(),
                    state: &st_unaligned,
                },
            );
            let h = sh_create_desktop(unaligned_obj.cast());
            assert!(!h.is_null());
            PostQuitMessage(0);
            assert_eq!(sh_desktop_message_loop(h), TRUE);
            assert_eq!(st_unaligned.refs.load(Ordering::SeqCst), 1);
            assert!(GetShellWindow().is_null());
            assert!(GetProgmanWindow().is_null());

            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(DestroyWindow(tray_hwnd), TRUE);
            drain_thread_messages();
        }
    }
}
