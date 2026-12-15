//! Historical `shdocvw.dll` ordinal-only (`-noname`) splash screen export:
//! - `#131` `SHCreateSplashScreen`
//!
//! # Retail PE/PDB verification
//! Verified via read-only static disassembly (`llvm-objdump -d --x86-asm-syntax=intel`)
//! and CodeView RSDS `S_PUB32` + OMAP-from-source symbol matching against retail
//! Windows Server 2003 SP2 x64 `shdocvw.dll`
//! (`SHA-256 17ea7a0abaf1417babaeee46f72ab0cd174a4f4f44e0502e3730ae5def786ede`,
//! `shdocvw.pdb` RSDS `F9D86C68FE0C4F86A53FCE957B1E68F62`):
//! - `#131` `SHCreateSplashScreen` (RVA `0x118300`):
//!   - Signature: `HRESULT WINAPI SHCreateSplashScreen(ISplashScreen **ppss)`
//!   - Allocates `CIESplashScreen` (`ref = 1`, increments module refcount),
//!     stores `*ppss`, returns `S_OK` or `E_OUTOFMEMORY`.
//! - `??_7CIESplashScreen@@6B@` (RVA `0x3408`, 5-slot `ISplashScreen` vtable):
//!   - `IID_ISplashScreen` (`0x55fe8`): `{cb81a3cb-1039-11d1-ab74-00c04fc30936}`
//!   - `CLSID_IESplashScreen` (`0x22c78`): `{a2b0dd40-cc59-11d0-a3a5-00c04fd706ec}`
//!   - slot 0 (`0x2cd80`): `QueryInterface` — supports `IID_IUnknown` and `IID_ISplashScreen`
//!   - slot 1 (`0x2cdf0`): `AddRef`
//!   - slot 2 (`0x2d6c0`): `Release` — restores/deletes memory DC + bitmap and unlocks module
//!   - slot 3 (`0x2ce00`): `Show(HINSTANCE, UINT iResId, UINT iResId256, HWND *phwnd)`:
//!     - `phwnd == NULL` -> `E_INVALIDARG` (`0x80070057`)
//!     - already shown (`g_fShown != 0`) -> `S_OK` without creating a second window
//!     - otherwise invokes `ShowSplashScreen`, stores `*phwnd`, returns `S_OK` if
//!       non-null or `E_UNEXPECTED` (`0x8000FFFF`) on failure
//!   - slot 4 (`0x2d850`): `Dismiss()` — sends `WM_USER` (`0x0400`) and posts
//!     `WM_CLOSE` (`0x0010`) to the live splash `HWND`, returns `S_OK`
//! - `CIESplashScreen::ShowSplashScreen` (RVA `0x2d190`):
//!   - Suppresses self-splash on integrated shell (`WhichPlatform() == 2` and
//!     `hInstance == shdocvw`) and when policy `REST_NOSPLASH` (`0x5000001c`,
//!     `Software\Policies\Microsoft\Internet Explorer\Infodelivery\Restrictions\NoSplash`)
//!     is non-zero.
//!   - Registers window class `"CIESplashScreen"` (`cbWndExtra = 8`,
//!     `hbrBackground = COLOR_HIGHLIGHT (13)`).
//!   - Selects `iResId` when `SHGetCurColorRes() > 8` else `iResId256`, loads
//!     via `LoadImageW(hInstance, MAKEINTRESOURCEW(id), IMAGE_BITMAP, 0, 0, LR_CREATEDIBSECTION)`,
//!     creates a compatible memory DC, selects the bitmap, creates the
//!     `WS_EX_TOOLWINDOW | WS_CLIPCHILDREN` window, and shows it.
//! - `CIESplashScreen::s_WndProc` (RVA `0x2d6f0`):
//!   - `WM_CREATE`: binds splash state, clears `WS_EX_LAYOUTRTL`, queries bitmap
//!     size via `GetObjectW`, strips `0x00CC0000` (`WS_CAPTION | WS_THICKFRAME | WS_SYSMENU`),
//!     centers on `SM_CXSCREEN x SM_CYSCREEN` via `SetWindowPos`, arms 15s timer
//!     ID `1`, marks shown, and locks module refcount.
//!   - `WM_ERASEBKGND`: `BitBlt(hdc, 0, 0, rc.right, rc.bottom, hdcMem, 0, 0, SRCCOPY)`, returns `1`.
//!   - `WM_ACTIVATE` (`WA_INACTIVE`): shortens timer ID `1` to 2s (`2000` ms).
//!   - `WM_TIMER` (`1`): kills timer ID `1` and posts `WM_CLOSE`.
//!   - `WM_USER` (`0x0400`): hides window (`SW_HIDE`) and clears window extra slot `0`.
//!   - `WM_NCDESTROY`: clears shown state and unlocks window module refcount.
//!
//! # Guest-local scope & hardening
//! - Uses `PrivateComTable<SplashState>` with bounded capacity (`64`), checked
//!   unaligned guest memory reads/writes, COM header overlap protection, and
//!   opaque window extra tokens (never raw host pointers).
//! - Rejects unsupported modes without fabricating UI: null `hInstance` (blocks
//!   synthetic OEM bitmaps), builtin `shdocvw.dll` self-splash, `-1`/zero/out-of-range
//!   resource IDs, missing/corrupt bitmap resources, `NoSplash` policy restriction,
//!   and foreign-registered `"CIESplashScreen"` classes.
//! - Drops all internal mutexes before every USER32/GDI32/registry callout,
//!   verifies live HWND/token identities, and guards against forged `WM_CREATE`
//!   and synthetic `WM_NCDESTROY`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use super::{lock_module, unlock_module, PLATFORM_INTEGRATED};
use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid};
use crate::kernel32::guest::{read as guest_read, writable as guest_writable, write as guest_write};
use crate::kernel32::module::lookup_loaded_module;
use crate::kernel32::threads::GetCurrentThreadId;
use crate::misc::gdi32::{
    BitBlt, CreateCompatibleDC, DeleteDC, DeleteObject, GetObjectW, SelectObject,
};
use crate::misc::shlwapi::SHGetCurColorRes;
use crate::strings::to_wide_z;
use crate::types::{
    E_INVALIDARG, E_POINTER, FALSE, HINSTANCE, HRESULT, HWND, LPCWSTR, LPVOID, S_OK,
};
use crate::user32::class::{self, Class, ClassName, WNDCLASS};
use crate::user32::cursor::LoadImageW;
use crate::user32::defproc::DefWindowProcW;
use crate::user32::message::{KillTimer, PostMessageW, SendMessageW, SetTimer};
use crate::user32::misc::GetSystemMetrics;
use crate::user32::window::{
    self, CreateWindowExW, DestroyWindow, GetClientRect, GetWindowLongPtrW, GetWindowLongW,
    IsWindow, SetWindowLongPtrW, SetWindowLongW, SetWindowPos, ShowWindow, UpdateWindow,
    GWL_EXSTYLE, GWL_STYLE, SW_HIDE, SW_SHOWNORMAL,
};
use crate::user32::{register_typed_host_wndproc, wm, LPARAM, LRESULT, RECT, WPARAM};

// ---------------------------------------------------------------------------
// Constants & Retail GUIDs
// ---------------------------------------------------------------------------

const IID_ISPLASHSCREEN: Guid = guid("cb81a3cb-1039-11d1-ab74-00c04fc30936");

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;

const MAX_LIVE_SPLASH_SCREENS: usize = 64;
const MAX_SPLASH_DIM: i32 = 4096;

/// `REST_NOSPLASH` (`Software\Policies\Microsoft\Internet Explorer\Infodelivery\Restrictions\NoSplash`).
const REST_NOSPLASH: u32 = 0x5000_001C;

const SPLASH_CLASS_NAME: &str = "CIESplashScreen";
const SPLASH_TIMER_ID: usize = 1;
const SPLASH_INITIAL_TIMEOUT_MS: u32 = 15_000;
const SPLASH_INACTIVE_TIMEOUT_MS: u32 = 2_000;

const IMAGE_BITMAP: u32 = 0;
const LR_CREATEDIBSECTION: u32 = 0x2000;
const SRCCOPY: u32 = 0x00CC_0020;

const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_LAYOUTRTL: u32 = 0x0040_0000;
/// Clears `WS_CAPTION | WS_THICKFRAME | WS_SYSMENU` (`0x00CC0000`), matching WS03 `0x2cefd`.
const SPLASH_STRIP_STYLE_MASK: u32 = 0xFF33_FFFF;

const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
const COLOR_HIGHLIGHT_BRUSH: usize = 13;

const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const WA_INACTIVE: usize = 0;

// ---------------------------------------------------------------------------
// Private State & Bounded Tables
// ---------------------------------------------------------------------------

/// Owned GDI memory DC + guest bitmap section. Dropped only outside internal
/// locks, and pinned via `Arc` during `WM_ERASEBKGND` `BitBlt`.
struct SplashGdi {
    hbmp: usize,
    hbmp_old: usize,
    hdc_mem: usize,
    width: i32,
    height: i32,
}

impl Drop for SplashGdi {
    fn drop(&mut self) {
        unsafe {
            if self.hdc_mem != 0 {
                if self.hbmp_old != 0 {
                    let _ = SelectObject(self.hdc_mem, self.hbmp_old);
                }
                let _ = DeleteDC(self.hdc_mem);
            }
            if self.hbmp != 0 {
                let _ = DeleteObject(self.hbmp);
            }
        }
    }
}

struct SplashInner {
    gdi: Option<Arc<SplashGdi>>,
    hwnd: usize,
    window_token: usize,
    com_module_locked: bool,
}

struct SplashState {
    inner: Mutex<SplashInner>,
}

impl SplashState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(SplashInner {
                gdi: None,
                hwnd: 0,
                window_token: 0,
                com_module_locked: true,
            }),
        }
    }
}

struct PendingCreate {
    owner_tid: u32,
    state: Arc<SplashState>,
    gdi: Arc<SplashGdi>,
}

struct SplashWindowRecord {
    token: usize,
    state: Weak<SplashState>,
    attached: bool,
    window_module_locked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveSplash {
    Creating(usize),
    Active { hwnd: usize, token: usize },
}

static SPLASH_SCREENS: LazyLock<PrivateComTable<SplashState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_SPLASH_SCREENS));
static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(1);
static SPLASH_CLASS: LazyLock<Mutex<Option<Weak<Class>>>> = LazyLock::new(|| Mutex::new(None));
static PENDING_CREATES: LazyLock<Mutex<HashMap<usize, PendingCreate>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LIVE_WINDOWS: LazyLock<Mutex<HashMap<usize, SplashWindowRecord>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ACTIVE_SPLASH: LazyLock<Mutex<Option<ActiveSplash>>> = LazyLock::new(|| Mutex::new(None));

fn alloc_window_token() -> usize {
    let seq = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    // Non-zero, non-aligned opaque token distinct from host pointers and HWNDs.
    let token = 0x5350_4C03usize ^ seq.wrapping_shl(4);
    if token == 0 {
        0x5350_4C13usize
    } else {
        token
    }
}

// ---------------------------------------------------------------------------
// Checked Guest-Memory Helpers
// ---------------------------------------------------------------------------

#[inline]
fn valid_out_bytes(out: *mut c_void, len: usize) -> bool {
    let addr = out as usize;
    addr > u16::MAX as usize
        && len > 0
        && guest_writable(out, len)
        && !SPLASH_SCREENS.overlaps_any(addr, len)
}

#[inline]
fn valid_out<T>(out: *mut T) -> bool {
    valid_out_bytes(out.cast(), size_of::<T>())
}

unsafe fn write_out_ptr_checked(ppv: *mut *mut c_void, val: *mut c_void) -> Result<(), HRESULT> {
    if !valid_out(ppv) {
        return Err(E_POINTER);
    }
    guest_write(ppv, &(val as usize).to_le_bytes()).map_err(|_| E_POINTER)
}

// ---------------------------------------------------------------------------
// Live Identity & Class Ownership Helpers
// ---------------------------------------------------------------------------

unsafe fn is_live_splash_window(hwnd: HWND, token: usize) -> bool {
    let h = hwnd as usize;
    if h == 0 || token == 0 {
        return false;
    }
    let matches_table = LIVE_WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&h)
        .is_some_and(|rec| rec.token == token);
    matches_table && IsWindow(hwnd) != FALSE
}

/// Verify whether a splash screen is currently creating or live; clears stale
/// state if a previously recorded HWND vanished without `WM_NCDESTROY`.
unsafe fn active_splash_is_live() -> bool {
    let snapshot = *ACTIVE_SPLASH.lock().unwrap_or_else(|e| e.into_inner());
    match snapshot {
        None => false,
        Some(ActiveSplash::Creating(_)) => true,
        Some(ActiveSplash::Active { hwnd, token }) => {
            if is_live_splash_window(hwnd as HWND, token) {
                true
            } else {
                let mut active = ACTIVE_SPLASH.lock().unwrap_or_else(|e| e.into_inner());
                if *active == Some(ActiveSplash::Active { hwnd, token }) {
                    *active = None;
                }
                false
            }
        }
    }
}

fn clear_active_if_token(token: usize) {
    let mut active = ACTIVE_SPLASH.lock().unwrap_or_else(|e| e.into_inner());
    match *active {
        Some(ActiveSplash::Creating(t)) | Some(ActiveSplash::Active { token: t, .. })
            if t == token =>
        {
            *active = None;
        }
        _ => {}
    }
}

unsafe fn is_shdocvw_module(hinstance: HINSTANCE) -> bool {
    let inst = hinstance as usize;
    if inst == 0 {
        return false;
    }
    lookup_loaded_module("shdocvw.dll", None) == Some(inst)
}

/// Ensure `"CIESplashScreen"` is registered and owned by this module.
/// Refuses to hijack a foreign-registered class of the same name.
unsafe fn ensure_splash_class() -> bool {
    let mut owned = SPLASH_CLASS.lock().unwrap_or_else(|e| e.into_inner());
    let cls_key = ClassName::Name(SPLASH_CLASS_NAME.into());
    if let Some(live) = class::find(&cls_key) {
        return owned
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|c| Arc::ptr_eq(&c, &live));
    }

    let cls_w = to_wide_z(SPLASH_CLASS_NAME);
    let wc = WNDCLASS {
        style: 0,
        wndproc: register_typed_host_wndproc(splash_wnd_proc),
        cls_extra: 0,
        wnd_extra: size_of::<usize>() as i32,
        instance: 0,
        icon: 0,
        cursor: 0,
        background: COLOR_HIGHLIGHT_BRUSH,
        menu_name: 0,
        class_name: cls_w.as_ptr() as usize,
    };
    let atom = class::RegisterClassW(&wc);
    if atom == 0 {
        return false;
    }
    let Some(live) = class::find(&ClassName::Atom(atom)) else {
        return false;
    };
    *owned = Some(Arc::downgrade(&live));
    true
}

unsafe fn load_splash_bitmap(hinstance: HINSTANCE, res_id: u16) -> Option<Arc<SplashGdi>> {
    let hbmp = LoadImageW(
        hinstance,
        res_id as usize as LPCWSTR,
        IMAGE_BITMAP,
        0,
        0,
        LR_CREATEDIBSECTION,
    );
    if hbmp == 0 {
        return None;
    }
    let mut bm = [0u8; 32];
    if GetObjectW(hbmp, 32, bm.as_mut_ptr()) != 32 {
        let _ = DeleteObject(hbmp);
        return None;
    }
    let width = i32::from_le_bytes([bm[4], bm[5], bm[6], bm[7]]);
    let height = i32::from_le_bytes([bm[8], bm[9], bm[10], bm[11]]);
    if !(1..=MAX_SPLASH_DIM).contains(&width) || !(1..=MAX_SPLASH_DIM).contains(&height) {
        let _ = DeleteObject(hbmp);
        return None;
    }
    let hdc_mem = CreateCompatibleDC(0);
    if hdc_mem == 0 {
        let _ = DeleteObject(hbmp);
        return None;
    }
    let hbmp_old = SelectObject(hdc_mem, hbmp);
    if hbmp_old == 0 {
        let _ = DeleteDC(hdc_mem);
        let _ = DeleteObject(hbmp);
        return None;
    }
    Some(Arc::new(SplashGdi {
        hbmp,
        hbmp_old,
        hdc_mem,
        width,
        height,
    }))
}

// ---------------------------------------------------------------------------
// Splash Window Procedure (`CIESplashScreen::s_WndProc`, RVA 0x2d6f0)
// ---------------------------------------------------------------------------

unsafe fn lookup_attached_gdi(hwnd: HWND) -> Option<Arc<SplashGdi>> {
    let h = hwnd as usize;
    if h == 0 {
        return None;
    }
    let slot0 = GetWindowLongPtrW(hwnd, 0) as usize;
    if slot0 == 0 {
        return None;
    }
    let state = {
        let map = LIVE_WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
        let rec = map.get(&h)?;
        if !rec.attached || rec.token != slot0 {
            return None;
        }
        rec.state.upgrade()?
    };
    let gdi = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .gdi
        .clone();
    gdi
}

unsafe fn is_attached_window(hwnd: HWND) -> bool {
    let h = hwnd as usize;
    if h == 0 {
        return false;
    }
    let slot0 = GetWindowLongPtrW(hwnd, 0) as usize;
    if slot0 == 0 {
        return false;
    }
    LIVE_WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&h)
        .is_some_and(|rec| rec.attached && rec.token == slot0)
}

unsafe fn detach_window(hwnd: HWND) -> bool {
    let h = hwnd as usize;
    if h == 0 {
        return false;
    }
    let slot0 = GetWindowLongPtrW(hwnd, 0) as usize;
    if slot0 == 0 {
        return false;
    }
    let mut map = LIVE_WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = map.get_mut(&h) else {
        return false;
    };
    if !rec.attached || rec.token != slot0 {
        return false;
    }
    rec.attached = false;
    true
}

unsafe extern "win64" fn splash_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        wm::CREATE => handle_create(hwnd, lparam),
        wm::ERASEBKGND => handle_erasebkgnd(hwnd, msg, wparam, lparam),
        wm::ACTIVATE => handle_activate(hwnd, msg, wparam, lparam),
        wm::TIMER => handle_timer(hwnd, msg, wparam, lparam),
        wm::USER => handle_user_dismiss(hwnd, msg, wparam, lparam),
        wm::NCDESTROY => handle_ncdestroy(hwnd),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_create(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    if hwnd.is_null() || lparam == 0 {
        return -1;
    }
    // Ignore synthetic WM_CREATE sent to an already-live splash window.
    if LIVE_WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(hwnd as usize))
    {
        return 0;
    }
    let Ok(raw_token) = guest_read::<8>(lparam as *const u8) else {
        return -1;
    };
    let token = usize::from_le_bytes(raw_token);
    if token == 0 {
        return -1;
    }
    let tid = GetCurrentThreadId();
    let pending = {
        let mut map = PENDING_CREATES.lock().unwrap_or_else(|e| e.into_inner());
        let matches = map.get(&token).is_some_and(|p| p.owner_tid == tid);
        if matches {
            map.remove(&token)
        } else {
            None
        }
    };
    let Some(pending) = pending else {
        return -1;
    };

    {
        let mut live = LIVE_WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
        live.insert(
            hwnd as usize,
            SplashWindowRecord {
                token,
                state: Arc::downgrade(&pending.state),
                attached: true,
                window_module_locked: true,
            },
        );
    }
    {
        let mut active = ACTIVE_SPLASH.lock().unwrap_or_else(|e| e.into_inner());
        *active = Some(ActiveSplash::Active {
            hwnd: hwnd as usize,
            token,
        });
    }
    lock_module();

    let _ = SetWindowLongPtrW(hwnd, 0, token as isize);

    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex_style & WS_EX_LAYOUTRTL != 0 {
        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, (ex_style & !WS_EX_LAYOUTRTL) as i32);
    }

    let mut bm = [0u8; 32];
    let (bm_w, bm_h) = if GetObjectW(pending.gdi.hbmp, 32, bm.as_mut_ptr()) == 32 {
        (
            i32::from_le_bytes([bm[4], bm[5], bm[6], bm[7]]),
            i32::from_le_bytes([bm[8], bm[9], bm[10], bm[11]]),
        )
    } else {
        (pending.gdi.width, pending.gdi.height)
    };

    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    let _ = SetWindowLongW(hwnd, GWL_STYLE, (style & SPLASH_STRIP_STYLE_MASK) as i32);

    let cx_screen = GetSystemMetrics(SM_CXSCREEN);
    let cy_screen = GetSystemMetrics(SM_CYSCREEN);
    let x = cx_screen.saturating_sub(bm_w) / 2;
    let y = cy_screen.saturating_sub(bm_h) / 2;
    let _ = SetWindowPos(hwnd, null_mut(), x, y, bm_w, bm_h, 0);
    let _ = SetTimer(hwnd, SPLASH_TIMER_ID, SPLASH_INITIAL_TIMEOUT_MS, 0);
    0
}

unsafe fn handle_erasebkgnd(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if wparam != 0 {
        if let Some(gdi) = lookup_attached_gdi(hwnd) {
            let mut rc = RECT::default();
            if GetClientRect(hwnd, &mut rc) != FALSE && rc.right > 0 && rc.bottom > 0 {
                let _ = BitBlt(wparam, 0, 0, rc.right, rc.bottom, gdi.hdc_mem, 0, 0, SRCCOPY);
                return 1;
            }
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn handle_activate(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if wparam == WA_INACTIVE && !hwnd.is_null() && is_attached_window(hwnd) {
        let _ = KillTimer(hwnd, SPLASH_TIMER_ID);
        let _ = SetTimer(hwnd, SPLASH_TIMER_ID, SPLASH_INACTIVE_TIMEOUT_MS, 0);
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn handle_timer(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if wparam == SPLASH_TIMER_ID && is_attached_window(hwnd) {
        let _ = KillTimer(hwnd, SPLASH_TIMER_ID);
        let _ = PostMessageW(hwnd, wm::CLOSE, 0, 0);
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn handle_user_dismiss(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if detach_window(hwnd) {
        let _ = KillTimer(hwnd, SPLASH_TIMER_ID);
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = SetWindowLongPtrW(hwnd, 0, 0);
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn handle_ncdestroy(hwnd: HWND) -> LRESULT {
    // Reject synthetic WM_NCDESTROY sent while the window is not destroying.
    if !window::get(hwnd as usize).is_some_and(|w| w.data().destroying) {
        return 0;
    }
    let rec = LIVE_WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hwnd as usize));
    if let Some(rec) = rec {
        clear_active_if_token(rec.token);
        if let Some(state) = rec.state.upgrade() {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.window_token == rec.token {
                inner.hwnd = 0;
                inner.window_token = 0;
            }
        }
        let _ = KillTimer(hwnd, SPLASH_TIMER_ID);
        let _ = SetWindowLongPtrW(hwnd, 0, 0);
        if rec.window_module_locked {
            unlock_module();
        }
    }
    0
}

// ---------------------------------------------------------------------------
// `ISplashScreen` COM Vtable (`??_7CIESplashScreen@@6B@`, RVA 0x3408)
// ---------------------------------------------------------------------------

static SPLASH_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn splash_vtbl() -> *const usize {
    register_vtable_once(&SPLASH_VTBL, || {
        [
            splash_qi as *const () as usize,
            splash_add_ref as *const () as usize,
            splash_release as *const () as usize,
            splash_show as *const () as usize,
            splash_dismiss as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn splash_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    SPLASH_SCREENS.query_interface(this, riid, ppv, &[IID_ISPLASHSCREEN], |p| valid_out(p))
}

unsafe extern "win64" fn splash_add_ref(this: *mut c_void) -> u32 {
    SPLASH_SCREENS.add_ref(this)
}

unsafe extern "win64" fn splash_release(this: *mut c_void) -> u32 {
    let (rem, dropped) = SPLASH_SCREENS.release(this);
    if let Some(state) = dropped {
        let (gdi, need_unlock) = {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            let gdi = inner.gdi.take();
            let unlock = std::mem::replace(&mut inner.com_module_locked, false);
            (gdi, unlock)
        };
        drop(gdi);
        if need_unlock {
            unlock_module();
        }
    }
    rem
}

unsafe extern "win64" fn splash_show(
    this: *mut c_void,
    hinstance: HINSTANCE,
    i_res_id: u32,
    i_res_id_256: u32,
    phwnd: *mut HWND,
) -> HRESULT {
    let Some(state) = SPLASH_SCREENS.pin(this) else {
        return E_INVALIDARG;
    };
    if phwnd.is_null() {
        return E_INVALIDARG;
    }
    let Some(output) = crate::heap::OutputSpan::capture(phwnd as usize, size_of::<HWND>(),
        |addr, len| valid_out_bytes(addr as *mut c_void, len)) else {
        return E_POINTER;
    };
    let fail_unexpected = |out: *mut HWND| {
        if output.publish(None, || out.write_unaligned(null_mut())) { E_UNEXPECTED } else { E_POINTER }
    };
    if active_splash_is_live() {
        return S_OK;
    }

    // Reject null HINSTANCE (never fall back to synthetic OEM bitmaps).
    if hinstance.is_null() {
        return fail_unexpected(phwnd);
    }
    // Reject shdocvw self-splash on integrated shell (no fabricated IE UI).
    if super::WhichPlatform() == PLATFORM_INTEGRATED && is_shdocvw_module(hinstance) {
        return fail_unexpected(phwnd);
    }
    // Reject when policy REST_NOSPLASH is active.
    if super::restrictions::sh_restricted2_w(REST_NOSPLASH, null(), 0) != 0 {
        return fail_unexpected(phwnd);
    }

    // Retail color-depth selection: SHGetCurColorRes() > 8 selects iResId, else iResId256.
    let color_res = SHGetCurColorRes();
    let selected_id = if color_res > 8 { i_res_id } else { i_res_id_256 };
    if selected_id == 0 || selected_id > u16::MAX as u32 {
        return fail_unexpected(phwnd);
    }

    if !ensure_splash_class() {
        return fail_unexpected(phwnd);
    }

    let Some(gdi) = load_splash_bitmap(hinstance, selected_id as u16) else {
        return fail_unexpected(phwnd);
    };

    let token = alloc_window_token();
    {
        let mut active = ACTIVE_SPLASH.lock().unwrap_or_else(|e| e.into_inner());
        if active.is_some() {
            drop(active);
            drop(gdi);
            return S_OK;
        }
        *active = Some(ActiveSplash::Creating(token));
    }

    let prev_gdi = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.gdi.replace(Arc::clone(&gdi))
    };
    drop(prev_gdi);

    let owner_tid = GetCurrentThreadId();
    {
        let mut pending = PENDING_CREATES.lock().unwrap_or_else(|e| e.into_inner());
        pending.insert(
            token,
            PendingCreate {
                owner_tid,
                state: Arc::clone(&state),
                gdi: Arc::clone(&gdi),
            },
        );
    }

    let cls_w = to_wide_z(SPLASH_CLASS_NAME);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        cls_w.as_ptr(),
        null(),
        WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        null_mut(),
        0,
        null_mut(),
        token as LPVOID,
    );

    PENDING_CREATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token);

    if hwnd.is_null() {
        clear_active_if_token(token);
        let rollback_gdi = {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.gdi.as_ref().is_some_and(|g| Arc::ptr_eq(g, &gdi)) {
                inner.gdi.take()
            } else {
                None
            }
        };
        drop(rollback_gdi);
        drop(gdi);
        return fail_unexpected(phwnd);
    }

    if is_live_splash_window(hwnd, token) {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.hwnd = hwnd as usize;
        inner.window_token = token;
    } else {
        clear_active_if_token(token);
        return fail_unexpected(phwnd);
    }

    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    if is_live_splash_window(hwnd, token) {
        let _ = UpdateWindow(hwnd);
    }

    if !is_live_splash_window(hwnd, token)
        || !SPLASH_SCREENS.pin(this).is_some_and(|live| Arc::ptr_eq(&live, &state))
        || !output.publish(None, || phwnd.write_unaligned(hwnd))
    {
        if is_live_splash_window(hwnd, token) {
            let _ = DestroyWindow(hwnd);
        }
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn splash_dismiss(this: *mut c_void) -> HRESULT {
    let Some(state) = SPLASH_SCREENS.pin(this) else {
        return E_INVALIDARG;
    };
    let (hwnd, token) = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (inner.hwnd, inner.window_token)
    };
    if hwnd != 0 && is_live_splash_window(hwnd as HWND, token) {
        let _ = SendMessageW(hwnd as HWND, wm::USER, 0, 0);
        if is_live_splash_window(hwnd as HWND, token) {
            let _ = PostMessageW(hwnd as HWND, wm::CLOSE, 0, 0);
        }
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Export: `SHCreateSplashScreen` (private ordinal `#131`, RVA 0x118300)
// ---------------------------------------------------------------------------

#[allow(non_snake_case)]
pub(super) unsafe extern "win64" fn SHCreateSplashScreen(ppss: *mut *mut c_void) -> HRESULT {
    if write_out_ptr_checked(ppss, null_mut()).is_err() {
        return E_POINTER;
    }
    let state = Arc::new(SplashState::new());
    let obj = match SPLASH_SCREENS.alloc(splash_vtbl(), state) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    lock_module();
    if write_out_ptr_checked(ppss, obj).is_err() {
        if let Some(revoked) = SPLASH_SCREENS.revoke(obj) {
            let need_unlock = {
                let mut inner = revoked.inner.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut inner.com_module_locked, false)
            };
            if need_unlock {
                unlock_module();
            }
        }
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Native Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW,
    };
    use crate::com::IID_IUnknown;
    use crate::misc::gdi32::GetPixel;
    use crate::types::{E_NOINTERFACE, E_OUTOFMEMORY, HANDLE, TRUE};
    use crate::user32::class::UnregisterClassW;
    use crate::user32::message::{DispatchMessageW, PeekMessageW, PM_REMOVE};
    use crate::user32::window::{
        GetClassNameW, GetDC, GetWindowRect, InvalidateRect, IsWindowVisible, ReleaseDC,
    };
    use crate::user32::MSG;

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_DWORD: u32 = 4;
    const RT_BITMAP: u32 = 2;

    type FnQi = unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
    type FnAddRef = unsafe extern "win64" fn(*mut c_void) -> u32;
    type FnRelease = unsafe extern "win64" fn(*mut c_void) -> u32;
    type FnShow = unsafe extern "win64" fn(*mut c_void, HINSTANCE, u32, u32, *mut HWND) -> HRESULT;
    type FnDismiss = unsafe extern "win64" fn(*mut c_void) -> HRESULT;

    unsafe fn vtbl_slot<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vt = (obj as *const *const usize).read_unaligned();
        let addr = vt.add(slot).read_unaligned();
        std::mem::transmute_copy(&addr)
    }

    unsafe fn call_qi(obj: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        let f: FnQi = vtbl_slot(obj, 0);
        f(obj, riid, ppv)
    }

    unsafe fn call_add_ref(obj: *mut c_void) -> u32 {
        let f: FnAddRef = vtbl_slot(obj, 1);
        f(obj)
    }

    unsafe fn call_release(obj: *mut c_void) -> u32 {
        let f: FnRelease = vtbl_slot(obj, 2);
        f(obj)
    }

    unsafe fn call_show(
        obj: *mut c_void,
        hinst: HINSTANCE,
        id: u32,
        id256: u32,
        phwnd: *mut HWND,
    ) -> HRESULT {
        let f: FnShow = vtbl_slot(obj, 3);
        f(obj, hinst, id, id256, phwnd)
    }

    unsafe fn call_dismiss(obj: *mut c_void) -> HRESULT {
        let f: FnDismiss = vtbl_slot(obj, 4);
        f(obj)
    }

    unsafe fn pump_messages(limit: usize) {
        let mut msg = MSG::default();
        for _ in 0..limit {
            if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) == FALSE {
                break;
            }
            let _ = DispatchMessageW(&msg);
        }
    }

    /// Build a synthetic PE32+ image containing two genuine DIB `RT_BITMAP` resources:
    /// - ID `301`: 16x12 24bpp bottom-up DIB with distinct quadrant colors
    /// - ID `302`: 12x8 32bpp top-down DIB with distinct color
    /// - ID `303`: truncated corrupt DIB
    fn build_bitmap_pe() -> Vec<u8> {
        let mut img = vec![0u8; 0x4000];
        const RSRC_RVA: usize = 0x1000;
        img[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        img[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        img[0x80..0x84].copy_from_slice(&0x0000_4550u32.to_le_bytes());
        img[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        img[0x84 + 16..0x84 + 18].copy_from_slice(&0xF0u16.to_le_bytes());
        let opt = 0x84 + 20;
        let img_len = img.len() as u32;
        img[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes());
        img[opt + 56..opt + 60].copy_from_slice(&img_len.to_le_bytes());
        img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        img[opt + 112 + 16..opt + 112 + 20].copy_from_slice(&(RSRC_RVA as u32).to_le_bytes());
        img[opt + 112 + 20..opt + 112 + 24].copy_from_slice(&0x3000u32.to_le_bytes());

        // Bitmap 301: 16x12 24bpp bottom-up DIB (stride = 48 bytes)
        let mut bmp301 = Vec::new();
        bmp301.extend_from_slice(&40u32.to_le_bytes());
        bmp301.extend_from_slice(&16i32.to_le_bytes());
        bmp301.extend_from_slice(&12i32.to_le_bytes());
        bmp301.extend_from_slice(&1u16.to_le_bytes());
        bmp301.extend_from_slice(&24u16.to_le_bytes());
        bmp301.extend_from_slice(&[0u8; 24]);
        for row in 0..12usize {
            // Bottom-up: row 0 is y=11 (bottom), row 11 is y=0 (top).
            let y = 11 - row;
            for x in 0..16usize {
                let bgr: [u8; 3] = match (x < 8, y < 6) {
                    (true, true) => [0x44, 0x22, 0xD1],   // RGB(0xD1, 0x22, 0x44)
                    (false, true) => [0x3C, 0xA5, 0x18],  // RGB(0x18, 0xA5, 0x3C)
                    (true, false) => [0xE2, 0x55, 0x20],  // RGB(0x20, 0x55, 0xE2)
                    (false, false) => [0x10, 0xC4, 0xF0], // RGB(0xF0, 0xC4, 0x10)
                };
                bmp301.extend_from_slice(&bgr);
            }
        }

        // Bitmap 302: 12x8 32bpp top-down DIB
        let mut bmp302 = Vec::new();
        bmp302.extend_from_slice(&40u32.to_le_bytes());
        bmp302.extend_from_slice(&12i32.to_le_bytes());
        bmp302.extend_from_slice(&(-8i32).to_le_bytes());
        bmp302.extend_from_slice(&1u16.to_le_bytes());
        bmp302.extend_from_slice(&32u16.to_le_bytes());
        bmp302.extend_from_slice(&[0u8; 24]);
        for y in 0..8usize {
            for x in 0..12usize {
                if x == 0 && y == 0 {
                    bmp302.extend_from_slice(&[0x99, 0x11, 0xEE, 0xFF]); // RGB(0xEE, 0x11, 0x99)
                } else {
                    bmp302.extend_from_slice(&[0xC8, 0x3B, 0x7A, 0xFF]); // RGB(0x7A, 0x3B, 0xC8)
                }
            }
        }

        let bmp303 = [0x28u8, 0, 0, 0, 4, 0, 0, 0, 4, 0, 0, 0]; // truncated corrupt DIB

        let off301 = 0x300usize;
        let off302 = 0x800usize;
        let off303 = 0xB00usize;
        img[RSRC_RVA + off301..RSRC_RVA + off301 + bmp301.len()].copy_from_slice(&bmp301);
        img[RSRC_RVA + off302..RSRC_RVA + off302 + bmp302.len()].copy_from_slice(&bmp302);
        img[RSRC_RVA + off303..RSRC_RVA + off303 + bmp303.len()].copy_from_slice(&bmp303);

        let write_dir = |buf: &mut [u8], off: usize, entries: &[(u32, u32)]| {
            let b = RSRC_RVA + off;
            buf[b + 14..b + 16].copy_from_slice(&(entries.len() as u16).to_le_bytes());
            for (i, &(k, v)) in entries.iter().enumerate() {
                let e = b + 16 + i * 8;
                buf[e..e + 4].copy_from_slice(&k.to_le_bytes());
                buf[e + 4..e + 8].copy_from_slice(&v.to_le_bytes());
            }
        };
        let write_leaf = |buf: &mut [u8], off: usize, data_off: usize, size: usize| {
            let b = RSRC_RVA + off;
            buf[b..b + 4].copy_from_slice(&((RSRC_RVA + data_off) as u32).to_le_bytes());
            buf[b + 4..b + 8].copy_from_slice(&(size as u32).to_le_bytes());
        };

        write_dir(&mut img, 0x000, &[(RT_BITMAP, 0x8000_0040)]);
        write_dir(
            &mut img,
            0x040,
            &[
                (301, 0x8000_0100),
                (302, 0x8000_0140),
                (303, 0x8000_0180),
            ],
        );
        write_dir(&mut img, 0x100, &[(0x0409, 0x200)]);
        write_dir(&mut img, 0x140, &[(0x0409, 0x220)]);
        write_dir(&mut img, 0x180, &[(0x0409, 0x240)]);
        write_leaf(&mut img, 0x200, off301, bmp301.len());
        write_leaf(&mut img, 0x220, off302, bmp302.len());
        write_leaf(&mut img, 0x240, off303, bmp303.len());
        img
    }

    #[test]
    fn com_identity_unaligned_aliasing_and_tamper_guards() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(SHCreateSplashScreen(null_mut()), E_POINTER);
            assert_eq!(SHCreateSplashScreen(0x1234usize as *mut *mut c_void), E_POINTER);

            // Odd-aligned output buffer with sentinel guard bytes.
            let mut raw = [0xAAu8; 16];
            let ppss = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(SHCreateSplashScreen(ppss), S_OK);
            assert_eq!(raw[0], 0xAA);
            assert_eq!(raw[1 + size_of::<usize>()], 0xAA);
            let obj = ppss.read_unaligned();
            assert!(!obj.is_null());

            // Output pointer overlapping live private COM header is rejected.
            assert_eq!(SHCreateSplashScreen(obj.cast()), E_POINTER);

            // QueryInterface: IID_IUnknown & IID_ISplashScreen (odd-aligned + aliased).
            let mut out: *mut c_void = null_mut();
            assert_eq!(call_qi(obj, &IID_IUnknown, &mut out), S_OK);
            assert_eq!(out, obj);
            assert_eq!(call_release(obj), 1);

            let mut aliased = [0u8; 24];
            let iid_ptr = aliased.as_mut_ptr().add(1);
            std::ptr::copy_nonoverlapping(
                (&IID_ISPLASHSCREEN as *const Guid).cast::<u8>(),
                iid_ptr,
                size_of::<Guid>(),
            );
            assert_eq!(
                call_qi(obj, iid_ptr.cast::<Guid>(), iid_ptr.cast::<*mut c_void>()),
                S_OK
            );
            assert_eq!(iid_ptr.cast::<*mut c_void>().read_unaligned(), obj);
            assert_eq!(call_release(obj), 1);

            let bogus_iid = guid("11111111-2222-3333-4444-555555555555");
            out = 0xDEADusize as *mut c_void;
            assert_eq!(call_qi(obj, &bogus_iid, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            out = 0xDEADusize as *mut c_void;
            assert_eq!(call_qi(obj, null(), &mut out), E_POINTER);
            assert!(out.is_null());
            assert_eq!(call_qi(obj, &IID_ISPLASHSCREEN, null_mut()), E_POINTER);
            assert_eq!(call_qi(obj, &IID_ISPLASHSCREEN, obj.cast()), E_POINTER);

            // Tampering with COM vtable header invalidates all operations.
            let orig_vt = (obj as *const usize).read_unaligned();
            (obj as *mut usize).write_unaligned(orig_vt ^ 0x10);
            assert_eq!(splash_add_ref(obj), 0);
            assert_eq!(splash_qi(obj, &IID_ISPLASHSCREEN, &mut out), E_INVALIDARG);
            let mut hwnd: HWND = null_mut();
            assert_eq!(splash_show(obj, null_mut(), 301, 302, &mut hwnd), E_INVALIDARG);
            assert_eq!(splash_dismiss(obj), E_INVALIDARG);
            assert_eq!(splash_release(obj), 0);
            // Restore header so final Release frees cleanly.
            (obj as *mut usize).write_unaligned(orig_vt);
            assert_eq!(call_add_ref(obj), 2);
            assert_eq!(call_release(obj), 1);
            assert_eq!(call_release(obj), 0);

            // Post-release stale pointer is rejected.
            assert_eq!(splash_add_ref(obj), 0);
            assert_eq!(splash_dismiss(obj), E_INVALIDARG);
        }
    }

    #[test]
    fn genuine_bitmap_paint_dismiss_timer_and_reopen_lifecycle() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pe = build_bitmap_pe();
        let hinst = pe.as_ptr() as HINSTANCE;
        unsafe {
            let mut obj: *mut c_void = null_mut();
            assert_eq!(SHCreateSplashScreen(&mut obj), S_OK);

            // Odd-aligned HWND out-pointer.
            let mut raw_hwnd = [0x55u8; 16];
            let phwnd = raw_hwnd.as_mut_ptr().add(1).cast::<HWND>();
            assert_eq!(call_show(obj, hinst, 301, 302, phwnd), S_OK);
            assert_eq!(raw_hwnd[0], 0x55);
            assert_eq!(raw_hwnd[1 + size_of::<usize>()], 0x55);
            let hwnd = phwnd.read_unaligned();
            assert!(!hwnd.is_null());
            assert_eq!(IsWindow(hwnd), TRUE);
            assert_eq!(IsWindowVisible(hwnd), TRUE);

            // Verify class name, style stripping, centering, and opaque extra slot 0.
            let mut cls_buf = [0u16; 32];
            let cls_len = GetClassNameW(hwnd, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
            assert_eq!(
                String::from_utf16_lossy(&cls_buf[..cls_len as usize]),
                SPLASH_CLASS_NAME
            );
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            assert_ne!(ex & WS_EX_TOOLWINDOW, 0);
            assert_eq!(ex & WS_EX_LAYOUTRTL, 0);
            let st = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            assert_eq!(st & !SPLASH_STRIP_STYLE_MASK, 0);
            let slot0 = GetWindowLongPtrW(hwnd, 0) as usize;
            assert_ne!(slot0, 0);
            assert_ne!(slot0, obj as usize);

            let mut client = RECT::default();
            assert_eq!(GetClientRect(hwnd, &mut client), TRUE);
            assert_eq!((client.right, client.bottom), (16, 12));
            let mut wr = RECT::default();
            assert_eq!(GetWindowRect(hwnd, &mut wr), TRUE);
            let cx = GetSystemMetrics(SM_CXSCREEN);
            let cy = GetSystemMetrics(SM_CYSCREEN);
            assert_eq!(wr.left, (cx - 16) / 2);
            assert_eq!(wr.top, (cy - 12) / 2);
            assert_eq!(wr.right - wr.left, 16);
            assert_eq!(wr.bottom - wr.top, 12);

            // Verify live painted pixels match bitmap #301 (not #302).
            let dc = GetDC(hwnd);
            assert_ne!(dc, 0);
            assert_eq!(GetPixel(dc, 1, 1), 0x0044_22D1);
            assert_eq!(GetPixel(dc, 14, 1), 0x003C_A518);
            assert_eq!(GetPixel(dc, 1, 10), 0x00E2_5520);
            assert_eq!(GetPixel(dc, 14, 10), 0x0010_C4F0);
            let _ = ReleaseDC(hwnd, dc);

            // Repaint through InvalidateRect + UpdateWindow preserves pixels.
            assert_eq!(InvalidateRect(hwnd, null(), TRUE), TRUE);
            assert_eq!(UpdateWindow(hwnd), TRUE);
            let dc2 = GetDC(hwnd);
            assert_eq!(GetPixel(dc2, 1, 1), 0x0044_22D1);
            let _ = ReleaseDC(hwnd, dc2);

            // Second Show while live returns S_OK without creating another window.
            let mut second_hwnd: HWND = 0x1234usize as HWND;
            assert_eq!(call_show(obj, hinst, 302, 301, &mut second_hwnd), S_OK);
            assert_eq!(second_hwnd, 0x1234usize as HWND);

            // Forged CreateWindowExW for CIESplashScreen is rejected.
            let cls_w = to_wide_z(SPLASH_CLASS_NAME);
            assert!(CreateWindowExW(
                WS_EX_TOOLWINDOW,
                cls_w.as_ptr(),
                null(),
                WS_CLIPCHILDREN,
                0,
                0,
                16,
                12,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            )
            .is_null());

            // Synthetic WM_NCDESTROY does not detach live window.
            let _ = SendMessageW(hwnd, wm::NCDESTROY, 0, 0);
            assert_eq!(IsWindow(hwnd), TRUE);
            assert_eq!(GetWindowLongPtrW(hwnd, 0) as usize, slot0);

            // WM_ACTIVATE(WA_INACTIVE) shortens timer and returns 0.
            assert_eq!(SendMessageW(hwnd, wm::ACTIVATE, WA_INACTIVE, 0), 0);

            // Dismiss hides immediately, clears slot 0, and posts WM_CLOSE.
            assert_eq!(call_dismiss(obj), S_OK);
            assert_eq!(IsWindowVisible(hwnd), FALSE);
            assert_eq!(GetWindowLongPtrW(hwnd, 0), 0);
            assert_eq!(call_dismiss(obj), S_OK); // idempotent

            pump_messages(16);
            assert_eq!(IsWindow(hwnd), FALSE);
            assert_eq!(call_release(obj), 0);

            // Second lifetime with bitmap #302 (12x8 32bpp top-down) + WM_TIMER dismissal.
            let mut obj2: *mut c_void = null_mut();
            assert_eq!(SHCreateSplashScreen(&mut obj2), S_OK);
            let mut hwnd2: HWND = null_mut();
            assert_eq!(call_show(obj2, hinst, 302, 301, &mut hwnd2), S_OK);
            assert!(!hwnd2.is_null());
            assert_eq!(GetClientRect(hwnd2, &mut client), TRUE);
            assert_eq!((client.right, client.bottom), (12, 8));
            let dc3 = GetDC(hwnd2);
            assert_eq!(GetPixel(dc3, 0, 0), 0x0099_11EE);
            assert_eq!(GetPixel(dc3, 6, 4), 0x00C8_3B7A);
            let _ = ReleaseDC(hwnd2, dc3);

            assert_eq!(SendMessageW(hwnd2, wm::TIMER, SPLASH_TIMER_ID, 0), 0);
            pump_messages(16);
            assert_eq!(IsWindow(hwnd2), FALSE);
            assert_eq!(call_dismiss(obj2), S_OK);
            assert_eq!(call_release(obj2), 0);

            // Third lifetime: Release() before DestroyWindow() cleans GDI safely.
            let mut obj3: *mut c_void = null_mut();
            assert_eq!(SHCreateSplashScreen(&mut obj3), S_OK);
            let mut hwnd3: HWND = null_mut();
            assert_eq!(call_show(obj3, hinst, 301, 302, &mut hwnd3), S_OK);
            assert_eq!(call_release(obj3), 0);
            let dc4 = GetDC(hwnd3);
            let _ = SendMessageW(hwnd3, wm::ERASEBKGND, dc4, 0);
            let _ = ReleaseDC(hwnd3, dc4);
            assert_eq!(DestroyWindow(hwnd3), TRUE);
            assert_eq!(IsWindow(hwnd3), FALSE);
        }
    }

    #[test]
    fn rejects_unsupported_modes_policy_foreign_class_and_bounds() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pe = build_bitmap_pe();
        let hinst = pe.as_ptr() as HINSTANCE;
        unsafe {
            let mut obj: *mut c_void = null_mut();
            assert_eq!(SHCreateSplashScreen(&mut obj), S_OK);
            let mut hwnd: HWND = 0x1111usize as HWND;

            // NULL / invalid phwnd
            assert_eq!(call_show(obj, hinst, 301, 302, null_mut()), E_INVALIDARG);
            assert_eq!(call_show(obj, hinst, 301, 302, obj.cast()), E_POINTER);

            // NULL hInstance (blocks OEM bitmap 32754 fallback)
            assert_eq!(call_show(obj, null_mut(), 32754, 32754, &mut hwnd), E_UNEXPECTED);
            assert!(hwnd.is_null());

            // Zero, -1 sentinel, out-of-range, missing, and corrupt resources
            for bad_id in [0u32, u32::MAX, 0x0001_012D, 999, 303] {
                hwnd = 0x2222usize as HWND;
                assert_eq!(call_show(obj, hinst, bad_id, 302, &mut hwnd), E_UNEXPECTED);
                assert!(hwnd.is_null());
            }

            // REST_NOSPLASH policy blocks splash creation cleanly.
            let subkey = to_wide_z(
                r"Software\Policies\Microsoft\Internet Explorer\Infodelivery\Restrictions",
            );
            let val_name = to_wide_z("NoSplash");
            let mut hk: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    subkey.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_SET_VALUE,
                    null_mut(),
                    &mut hk,
                    null_mut(),
                ),
                0
            );
            let one = 1u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hk, val_name.as_ptr(), 0, REG_DWORD, one.as_ptr(), 4),
                0
            );
            hwnd = 0x3333usize as HWND;
            assert_eq!(call_show(obj, hinst, 301, 302, &mut hwnd), E_UNEXPECTED);
            assert!(hwnd.is_null());
            let _ = RegDeleteValueW(hk, val_name.as_ptr());
            let _ = RegCloseKey(hk);

            // Foreign-registered CIESplashScreen class is never hijacked.
            let cls_w = to_wide_z(SPLASH_CLASS_NAME);
            let _ = UnregisterClassW(cls_w.as_ptr(), null_mut());
            *SPLASH_CLASS.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let foreign = WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls_w.as_ptr() as usize,
            };
            assert_ne!(class::RegisterClassW(&foreign), 0);
            hwnd = 0x4444usize as HWND;
            assert_eq!(call_show(obj, hinst, 301, 302, &mut hwnd), E_UNEXPECTED);
            assert!(hwnd.is_null());
            assert_eq!(UnregisterClassW(cls_w.as_ptr(), null_mut()), TRUE);

            assert_eq!(call_release(obj), 0);

            // Bounded PrivateComTable capacity (64 live objects max).
            let mut live = Vec::with_capacity(MAX_LIVE_SPLASH_SCREENS);
            for _ in 0..MAX_LIVE_SPLASH_SCREENS {
                let mut p: *mut c_void = null_mut();
                assert_eq!(SHCreateSplashScreen(&mut p), S_OK);
                live.push(p);
            }
            let mut extra: *mut c_void = 0x5555usize as *mut c_void;
            assert_eq!(SHCreateSplashScreen(&mut extra), E_OUTOFMEMORY);
            assert!(extra.is_null());
            for p in live {
                assert_eq!(call_release(p), 0);
            }
        }
    }
}
