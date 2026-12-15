//! Guest-local `msctf.dll!TF_CheckThreadInputIdle` and per-thread
//! `CicMarshalWndClass` message-pump marshaling window.
//!
//! # Static retail ABI & behavioral evidence
//! Verified read-only via PE export tables, CodeView RSDS GUID/age matching,
//! PDB `S_PUB32` + `OMAP_FROM_SRC` symbol resolution, and `xcrun llvm-objdump`
//! against official Microsoft Symbol Server Windows Server 2003 SP2 x64
//! `msctf.dll` (MSDL key `45D6CC809f000`, SHA-256
//! `fec6e1a77c5e3c8ff615b3e5b461f74d04b1ee20275e0fc47f7a3783b9398522`) and
//! matched `msctf.pdb` (`9D1D20A415244E3CB8544D17525F91EA2`):
//!
//! 1. **`TF_CheckThreadInputIdle`** (ord `#18`, RVA `0x320d0..0x32433`):
//!    - Signature: `DWORD WINAPI TF_CheckThreadInputIdle(DWORD dwThreadId, DWORD dwTimeout)`.
//!    - Calls `GetCurrentThreadId()` (`+0x320f6`); when `dwThreadId == cur_tid`,
//!      returns `WAIT_OBJECT_0` (`0`) immediately without modifying `LastError`.
//!    - Looks up the target thread's `CicMarshalWndClass` window via
//!      `CTimList::GetMarshalWnd(dwThreadId)` (`+0x32118`) and validates:
//!      `IsWindow(hwnd)` (`+0x32123`), `GetWindowThreadProcessId(hwnd, NULL) == dwThreadId`
//!      (`+0x32132`), and `GetClassLongPtrA(hwnd, GCW_ATOM /* -32 */) == g_atomMarshalClass`
//!      (`+0x32144..+0x32151`). On mismatch, clears the thread's marshal window
//!      slot via `CTimList::SetMarshalWnd(dwThreadId, NULL)` (`+0x3215f`) and
//!      returns `WAIT_FAILED` (`0xFFFFFFFF`).
//!    - Builds named auto-reset event `"MSCTF.CheckThreadInptIdle.Event."`
//!      (`0x6d6b8`) + LSB-first nibble-`'A'` encoding of `dwThreadId` + `"."` +
//!      LSB-first nibble-`'A'` encoding of the `DWORD` token (`GetTickCount()`
//!      in retail; collision-free `u32` token starting from `GetTickCount()` here
//!      so concurrent or same-millisecond calls never share or spoof events).
//!    - Creates the event with `CreateEventA(sa, FALSE, FALSE, name)` (`+0x32302`),
//!      posts registered message `"MSUIM.Msg.CheckThreadInputIdel"` (`0x5470`,
//!      registered via `RegisterWindowMessageA` in `ProcessAttach` at `0x1f9b`)
//!      to the marshal window with `PostMessageA(hwnd, msg, 0, token)` (`+0x32329`),
//!      then waits via `WaitForSingleObject(hEvent, 0)` (`+0x32336`) followed by
//!      `WaitForSingleObject(hEvent, dwTimeout)` (`+0x323b2`). Closes the event
//!      and returns `WAIT_OBJECT_0` (`0`) if signaled, `WAIT_TIMEOUT` (`0x102`)
//!      if timed out, or `WAIT_FAILED` (`0xFFFFFFFF`) on setup/lookup failure.
//!
//! 2. **`RegisterMarshalWndClass`** (RVA `0x2c90..0x2d00`):
//!    - Registers ANSI class `"CicMarshalWndClass"` (`0x5650`, style
//!      `CS_VREDRAW | CS_HREDRAW = 0x3`, `IDC_ARROW = 0x7f00`, wndproc
//!      `CicMarshalWndProc`) via `RegisterClassExA` and stores `g_atomMarshalClass`.
//!
//! 3. **`EnsureMarshalWnd`** (RVA `0x312b0..0x31452`, invoked during
//!    `CThreadInputMgr::ActivateEx` -> `TF_CreateLangBarItemMgr` ->
//!    `CLangBarItemMgr::CLangBarItemMgr` at `0x2bd69`):
//!    - Creates a message-only (`HWND_MESSAGE = -3`) window of class
//!      `"CicMarshalWndClass"`, title `"CicMarshalWnd"` (`0x31460`) +
//!      nibble-`'A'` encoding of `GetCurrentThreadId()`, style
//!      `WS_POPUP | WS_DISABLED` (`0x8800_0000`), and records it per thread.
//!
//! 4. **`CicMarshalWndProc`** (RVA `0x332d0..0x33593`):
//!    - `WM_DESTROY` (`0x0002`): clears the thread's marshal window registration
//!      and forwards to `DefWindowProcA`.
//!    - `WM_CLOSE` (`0x0010`) / `WM_QUERYENDSESSION` (`0x0011`): destroys the
//!      marshal window via `DestroyWindow` and forwards to `DefWindowProcA`.
//!    - `g_msgCheckThreadInputIdel`: reconstructs the exact event name from
//!      `GetCurrentThreadId()` and `(DWORD)lParam` (`CCheckThreadInputIdle` at
//!      `0x30760`), calls `OpenEventA(EVENT_ALL_ACCESS /* 0x1F0003 */, FALSE, name)`,
//!      calls `SetEvent` + `CloseHandle` if found, and forwards to `DefWindowProcA`.

use super::thread_mgr::{current_tid, is_activation_current};
use crate::kernel32::module::GetModuleHandleA;
use crate::kernel32::threads::{
    CloseHandle, CreateEventA, OpenEventA, SetEvent, WaitForSingleObject,
};
use crate::kernel32::time::GetTickCount;
use crate::types::{err, FALSE, HANDLE, HINSTANCE, HWND, LPCSTR};
use crate::user32::{
    class::{self, ClassName, CS_HREDRAW, CS_VREDRAW, WNDCLASSEX},
    cursor, defproc, message, misc as user_misc, register_typed_host_wndproc, window, ws, ATOM,
    LPARAM, LRESULT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

const WAIT_OBJECT_0: u32 = 0x0000_0000;
const WAIT_FAILED: u32 = 0xFFFF_FFFF;

const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_QUERYENDSESSION: u32 = 0x0011;

const GCW_ATOM: i32 = -32;
const IDC_ARROW: usize = 0x7F00;
const EVENT_ALL_ACCESS: u32 = 0x001F_0003;
const MAX_TOKEN_RETRIES: u32 = 256;
const MAX_ENSURE_RETRIES: u32 = 8;
const MAX_DRAIN_PASSES: u32 = 8;

const CIC_MARSHAL_CLASS_NAME: &str = "CicMarshalWndClass";
const CIC_MARSHAL_CLASS_CSTR: &[u8] = b"CicMarshalWndClass\0";
const CIC_MARSHAL_WND_PREFIX: &[u8] = b"CicMarshalWnd";
const CHECK_IDLE_MSG_CSTR: &[u8] = b"MSUIM.Msg.CheckThreadInputIdel\0";
const CHECK_IDLE_EVENT_PREFIX: &[u8] = b"MSCTF.CheckThreadInptIdle.Event.";
const MSCTF_DLL_CSTR: &[u8] = b"msctf.dll\0";

#[derive(Clone)]
struct MarshalWndRecord {
    hwnd: usize,
    window: Weak<window::Window>,
    generation: u64,
    owner_mgr: u64,
    owner_activation: u64,
    tracked_in_win32_table: bool,
}

impl MarshalWndRecord {
    fn live(&self, tid: u32) -> bool {
        let atom = MARSHAL_CLASS_ATOM.load(Ordering::Acquire);
        atom != 0
            && self.window.upgrade().is_some_and(|expected| {
                window::get(self.hwnd).is_some_and(|w| {
                    Arc::ptr_eq(&w, &expected)
                        && w.tid == tid
                        && w.class.atom == atom
                        && !w.data().destroying
                })
            })
    }
}

#[derive(Clone)]
struct RetiredMarshalWnd {
    hwnd: usize,
    window: Weak<window::Window>,
}

impl RetiredMarshalWnd {
    fn matches_window(&self, hwnd: usize, window: &Weak<window::Window>) -> bool {
        self.hwnd == hwnd && self.window.ptr_eq(window)
    }
}

#[derive(Default)]
struct MarshalState {
    active: HashMap<u32, MarshalWndRecord>,
    retired: HashMap<u32, Vec<RetiredMarshalWnd>>,
}

// A timed-out post can be delivered after the named event has been
// closed and recreated. Authorize only outstanding calls on this window.
static IDLE_CALLS: LazyLock<Mutex<HashMap<(u32, u32), u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static MARSHAL_WNDPROC: OnceLock<usize> = OnceLock::new();
static MARSHAL_CLASS_ATOM: AtomicU16 = AtomicU16::new(0);
static CHECK_IDLE_MSG: AtomicU32 = AtomicU32::new(0);
static NEXT_MARSHAL_GEN: AtomicU64 = AtomicU64::new(1);
static LAST_IDLE_TOKEN: AtomicU32 = AtomicU32::new(0);
static MARSHAL_STATE: LazyLock<Mutex<MarshalState>> =
    LazyLock::new(|| Mutex::new(MarshalState::default()));

struct ThreadExitMarshalGuard {
    tid: u32,
}

impl Drop for ThreadExitMarshalGuard {
    fn drop(&mut self) {
        unsafe {
            retire_thread_marshal_state(self.tid);
        }
    }
}

thread_local! {
    static THREAD_EXIT_GUARD: RefCell<Option<ThreadExitMarshalGuard>> =
        const { RefCell::new(None) };
    static CREATING_MARSHAL: Cell<bool> = const { Cell::new(false) };
    static PENDING_ENSURE: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

pub(super) fn arm_thread_exit_guard(tid: u32) {
    if tid == 0 || crate::teb::current_tid() != tid {
        return;
    }
    let _ = THREAD_EXIT_GUARD.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if slot.as_ref().map_or(true, |g| g.tid != tid) {
                *slot = Some(ThreadExitMarshalGuard { tid });
            }
        }
    });
}

struct LastErrorGuard(Option<u32>);

impl LastErrorGuard {
    fn save() -> Self {
        if crate::teb::current_raw().is_null() {
            Self(None)
        } else {
            Self(Some(crate::teb::last_error()))
        }
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        if let Some(err) = self.0 {
            if !crate::teb::current_raw().is_null() {
                crate::teb::set_last_error(err);
            }
        }
    }
}

/// WS03 `msctf.dll` LSB-first nibble-`'A'` encoding (`0x307e0`, `0x313a9`, `0x3221f`).
fn push_nibbles_a(mut value: u32, out: &mut Vec<u8>) {
    while value != 0 {
        out.push(b'A' + (value & 0x0F) as u8);
        value >>= 4;
    }
}

fn format_marshal_wnd_title(tid: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(CIC_MARSHAL_WND_PREFIX.len() + 9);
    buf.extend_from_slice(CIC_MARSHAL_WND_PREFIX);
    push_nibbles_a(tid, &mut buf);
    buf.push(0);
    buf
}

fn format_idle_event_name(tid: u32, token: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(CHECK_IDLE_EVENT_PREFIX.len() + 18);
    buf.extend_from_slice(CHECK_IDLE_EVENT_PREFIX);
    push_nibbles_a(tid, &mut buf);
    buf.push(b'.');
    push_nibbles_a(token, &mut buf);
    buf.push(0);
    buf
}

fn marshal_wndproc_handle() -> usize {
    *MARSHAL_WNDPROC.get_or_init(|| register_typed_host_wndproc(cic_marshal_wndproc))
}

unsafe fn check_idle_msg() -> u32 {
    let cached = CHECK_IDLE_MSG.load(Ordering::Acquire);
    if cached != 0 {
        return cached;
    }
    let msg = user_misc::RegisterWindowMessageA(CHECK_IDLE_MSG_CSTR.as_ptr());
    if msg != 0 {
        CHECK_IDLE_MSG.store(msg, Ordering::Release);
    }
    msg
}

unsafe fn msctf_hinstance() -> HINSTANCE {
    GetModuleHandleA(MSCTF_DLL_CSTR.as_ptr())
}

/// Registers `"CicMarshalWndClass"` (WS03 `RegisterMarshalWndClass`, RVA `0x2c90`)
/// and returns its verified class atom, refusing to adopt any foreign class
/// registered under the same name with a different WndProc.
unsafe fn ensure_marshal_class_atom() -> Option<ATOM> {
    let expected_proc = marshal_wndproc_handle();
    if let Some(cls) = class::find(&ClassName::Name(CIC_MARSHAL_CLASS_NAME.to_owned())) {
        if cls.wndproc.load(Ordering::Acquire) == expected_proc {
            MARSHAL_CLASS_ATOM.store(cls.atom, Ordering::Release);
            return Some(cls.atom);
        }
        return None;
    }

    let wcx = WNDCLASSEX {
        cb_size: std::mem::size_of::<WNDCLASSEX>() as u32,
        style: CS_VREDRAW | CS_HREDRAW,
        wndproc: expected_proc,
        cls_extra: 0,
        wnd_extra: 0,
        instance: msctf_hinstance() as usize,
        icon: 0,
        cursor: cursor::LoadCursorA(ptr::null_mut(), IDC_ARROW as LPCSTR),
        background: 0,
        menu_name: 0,
        class_name: CIC_MARSHAL_CLASS_CSTR.as_ptr() as usize,
        icon_sm: 0,
    };
    let atom = class::RegisterClassExA(&wcx);
    if atom != 0 {
        MARSHAL_CLASS_ATOM.store(atom, Ordering::Release);
        return Some(atom);
    }

    // Handle a concurrent first-time registration race on another thread.
    if let Some(cls) = class::find(&ClassName::Name(CIC_MARSHAL_CLASS_NAME.to_owned())) {
        if cls.wndproc.load(Ordering::Acquire) == expected_proc {
            MARSHAL_CLASS_ATOM.store(cls.atom, Ordering::Release);
            return Some(cls.atom);
        }
    }
    None
}

unsafe fn is_valid_marshal_wnd(tid: u32, hwnd: usize) -> bool {
    if hwnd == 0 || tid == 0 {
        return false;
    }
    let atom = MARSHAL_CLASS_ATOM.load(Ordering::Acquire);
    if atom == 0 {
        return false;
    }
    let h = hwnd as HWND;
    if window::IsWindow(h) == FALSE {
        return false;
    }
    if window::GetWindowThreadProcessId(h, ptr::null_mut()) != tid {
        return false;
    }
    (window::GetClassLongPtrA(h, GCW_ATOM) as u16) == atom
}

fn clear_marshal_if_hwnd(tid: u32, hwnd: usize) {
    let live_wnd = window::get(hwnd);
    let mut state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let active_matches = state.active.get(&tid).is_some_and(|rec| {
        rec.hwnd == hwnd
            && live_wnd
                .as_ref()
                .map_or(true, |w| rec.window.as_ptr() == Arc::as_ptr(w))
    });
    if active_matches {
        state.active.remove(&tid);
    }
    if let Some(list) = state.retired.get_mut(&tid) {
        list.retain(|entry| {
            !(entry.hwnd == hwnd
                && live_wnd
                    .as_ref()
                    .map_or(true, |w| entry.window.as_ptr() == Arc::as_ptr(w)))
        });
        if list.is_empty() {
            state.retired.remove(&tid);
        }
    }
}

unsafe fn destroy_marshal_window_on_owner(
    tid: u32,
    hwnd: usize,
    expected: &Weak<window::Window>,
) {
    if tid == 0 || hwnd == 0 || crate::teb::current_tid() != tid {
        return;
    }
    let should_destroy = expected.upgrade().is_some_and(|exp| {
        window::get(hwnd)
            .is_some_and(|w| Arc::ptr_eq(&w, &exp) && w.tid == tid && !w.data().destroying)
    });
    if should_destroy {
        let _ = window::DestroyWindow(hwnd as HWND);
    }
}

pub(super) unsafe fn drain_retired_marshal_wnds_for_current_thread(tid: u32) {
    if tid == 0 || crate::teb::current_tid() != tid {
        return;
    }
    let _err_guard = LastErrorGuard::save();
    for _ in 0..MAX_DRAIN_PASSES {
        let retired = {
            let mut state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
            state.retired.remove(&tid).unwrap_or_default()
        };
        if retired.is_empty() {
            break;
        }
        for entry in retired {
            destroy_marshal_window_on_owner(tid, entry.hwnd, &entry.window);
        }
    }
}

fn schedule_foreign_destroy(tid: u32, hwnd: usize, window: Weak<window::Window>) {
    let alive_wnd = window.upgrade().is_some_and(|exp| {
        window::get(hwnd)
            .is_some_and(|w| Arc::ptr_eq(&w, &exp) && w.tid == tid && !w.data().destroying)
    });
    if alive_wnd {
        if let Some(q) = message::queue_of(tid).filter(|q| q.has_owner()) {
            q.call(move || unsafe {
                drain_retired_marshal_wnds_for_current_thread(tid);
            });
            return;
        }
    }
    // Window is already gone/destroying or owning thread no longer has an
    // attached queue; drop the retired record so dead TIDs cannot accumulate.
    let mut state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(list) = state.retired.get_mut(&tid) {
        list.retain(|entry| !entry.matches_window(hwnd, &window));
        if list.is_empty() {
            state.retired.remove(&tid);
        }
    }
}

unsafe fn retire_marshal_if_gen(tid: u32, generation: u64) {
    let on_owner = tid != 0 && crate::teb::current_tid() == tid;
    let removed = {
        let mut state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if !state
            .active
            .get(&tid)
            .is_some_and(|rec| rec.generation == generation)
        {
            return;
        }
        let rec = state.active.remove(&tid).unwrap();
        if !on_owner {
            state.retired.entry(tid).or_default().push(RetiredMarshalWnd {
                hwnd: rec.hwnd,
                window: rec.window.clone(),
            });
        }
        rec
    };
    if on_owner {
        let _err_guard = LastErrorGuard::save();
        destroy_marshal_window_on_owner(tid, removed.hwnd, &removed.window);
        drain_retired_marshal_wnds_for_current_thread(tid);
    } else {
        schedule_foreign_destroy(tid, removed.hwnd, removed.window);
    }
}

/// Retires all `CicMarshalWndClass` state and active `ThreadMgrObj` registry
/// association for an exiting thread `tid`.
///
/// Safe to invoke from `thread::finish_current_thread`, `user32::message::detach_queue`,
/// or TLS destruction (`ThreadExitMarshalGuard::drop`). Idempotent; synchronously
/// destroys live marshal windows only when called on `tid` while its TEB is live.
pub(super) unsafe fn retire_thread_marshal_state(tid: u32) {
    if tid == 0 {
        return;
    }
    super::thread_mgr::retire_thread_mgr_on_exit(tid);
    let on_owner = crate::teb::current_tid() == tid;
    let _err_guard = if on_owner {
        Some(LastErrorGuard::save())
    } else {
        None
    };
    let mut to_destroy = {
        let mut state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = state.retired.remove(&tid).unwrap_or_default();
        if let Some(rec) = state.active.remove(&tid) {
            list.push(RetiredMarshalWnd {
                hwnd: rec.hwnd,
                window: rec.window,
            });
        }
        list
    };
    if on_owner {
        for entry in to_destroy.drain(..) {
            destroy_marshal_window_on_owner(tid, entry.hwnd, &entry.window);
        }
        drain_retired_marshal_wnds_for_current_thread(tid);
    }
}

fn next_generation() -> u64 {
    loop {
        let g = NEXT_MARSHAL_GEN.fetch_add(1, Ordering::Relaxed);
        if g != 0 {
            return g;
        }
    }
}

/// Allocates a collision-free `u32` token anchored at `GetTickCount()` so
/// rapid or concurrent `TF_CheckThreadInputIdle` calls never share an event.
fn next_idle_token(tick: u32) -> u32 {
    let mut prev = LAST_IDLE_TOKEN.load(Ordering::Relaxed);
    loop {
        let next = if tick.wrapping_sub(prev) as i32 > 0 {
            tick
        } else {
            prev.wrapping_add(1)
        };
        match LAST_IDLE_TOKEN.compare_exchange_weak(
            prev,
            next,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => return next,
            Err(cur) => prev = cur,
        }
    }
}

unsafe fn create_unique_idle_event(target_tid: u32) -> Option<(HANDLE, u32)> {
    for _ in 0..MAX_TOKEN_RETRIES {
        let token = next_idle_token(GetTickCount());
        let name = format_idle_event_name(target_tid, token);
        let h = CreateEventA(ptr::null_mut(), FALSE, FALSE, name.as_ptr());
        if !h.is_null() {
            if crate::teb::last_error() == err::ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h);
                continue;
            }
            return Some((h, token));
        }
        if crate::teb::last_error() == err::ERROR_INVALID_HANDLE {
            continue;
        }
        return None;
    }
    None
}

/// WS03 `msctf.dll` `CicMarshalWndProc` (RVA `0x332d0..0x33593`).
unsafe extern "win64" fn cic_marshal_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DESTROY {
        let tid = current_tid();
        clear_marshal_if_hwnd(tid, hwnd as usize);
        return defproc::DefWindowProcA(hwnd, msg, wparam, lparam);
    }

    if msg == WM_CLOSE || msg == WM_QUERYENDSESSION {
        let _ = window::DestroyWindow(hwnd);
        return defproc::DefWindowProcA(hwnd, msg, wparam, lparam);
    }

    let idle_msg = CHECK_IDLE_MSG.load(Ordering::Acquire);
    if idle_msg != 0 && msg == idle_msg {
        let tid = current_tid();
        let token = lparam as u32;
        let rec = MARSHAL_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .get(&tid)
            .cloned();
        if let Some(rec) = rec.filter(|rec| {
            wparam == 0
                && rec.hwnd == hwnd as usize
                && rec.live(tid)
                && is_activation_current(tid, rec.owner_mgr, rec.owner_activation)
        }) {
            let name = format_idle_event_name(tid, token);
            let calls = IDLE_CALLS.lock().unwrap_or_else(|e| e.into_inner());
            if calls.get(&(tid, token)) == Some(&rec.generation) {
                let ev = OpenEventA(EVENT_ALL_ACCESS, FALSE, name.as_ptr());
                if !ev.is_null() {
                    let _ = SetEvent(ev);
                    let _ = CloseHandle(ev);
                }
            }
        }
        return defproc::DefWindowProcA(hwnd, msg, wparam, lparam);
    }

    defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
}

/// Ensures the calling thread has a live `CicMarshalWndClass` message-only
/// window registered for the exact active `(mgr_id, activation_id)`.
///
/// Called only from `CThreadInputMgr::Activate` / `ActivateEx` on the owning
/// thread. Preserves `LastError`.
pub(super) unsafe fn ensure_marshal_wnd_for_current_thread(mgr_id: u64, activation_id: u64) {
    if mgr_id == 0 || activation_id == 0 {
        return;
    }
    let entered = CREATING_MARSHAL.try_with(|creating| {
        if creating.get() {
            // A creation hook may release/replace this manager and activate a
            // newer one before CreateWindowExA returns; coalesce and retry once
            // the outer creation unwinds.
            let _ = PENDING_ENSURE.try_with(|pending| pending.set(Some((mgr_id, activation_id))));
            false
        } else {
            creating.set(true);
            true
        }
    });
    if entered != Ok(true) {
        return;
    }

    struct CreatingGuard;
    impl Drop for CreatingGuard {
        fn drop(&mut self) {
            let _ = PENDING_ENSURE.try_with(|pending| pending.set(None));
            let _ = CREATING_MARSHAL.try_with(|creating| creating.set(false));
        }
    }
    let _creating_guard = CreatingGuard;

    let mut target = (mgr_id, activation_id);
    for _ in 0..MAX_ENSURE_RETRIES {
        ensure_marshal_window_once(target.0, target.1);
        let next = PENDING_ENSURE
            .try_with(|pending| pending.take())
            .ok()
            .flatten();
        match next {
            Some(pair) => target = pair,
            None => break,
        }
    }
}

unsafe fn ensure_marshal_window_once(mgr_id: u64, activation_id: u64) {
    let _err_guard = LastErrorGuard::save();
    let tid = current_tid();
    if tid == 0 {
        return;
    }
    arm_thread_exit_guard(tid);
    drain_retired_marshal_wnds_for_current_thread(tid);
    if !is_activation_current(tid, mgr_id, activation_id) {
        return;
    }

    let existing = {
        let state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.active.get(&tid).cloned()
    };
    if let Some(rec) = existing {
        if rec.owner_mgr == mgr_id
            && rec.owner_activation == activation_id
            && rec.live(tid)
        {
            return;
        }
        // Stale, destroying, or owned by a superseded manager/activation whose
        // foreign teardown has not run yet: tear it down before creating ours.
        retire_marshal_if_gen(tid, rec.generation);
        if !is_activation_current(tid, mgr_id, activation_id) {
            return;
        }
    }

    let Some(atom) = ensure_marshal_class_atom() else {
        return;
    };
    let _ = check_idle_msg();

    let title = format_marshal_wnd_title(tid);
    let hwnd = window::CreateWindowExA(
        0,
        CIC_MARSHAL_CLASS_CSTR.as_ptr(),
        title.as_ptr(),
        ws::POPUP | ws::DISABLED,
        0,
        0,
        0,
        0,
        window::HWND_MESSAGE as HWND,
        0,
        msctf_hinstance(),
        ptr::null_mut(),
    );
    if hwnd.is_null() {
        return;
    }

    // Re-check ownership/activation after CreateWindowExA in case a hook or
    // another thread deactivated, released, or replaced this manager.
    let Some(wnd) = window::get(hwnd as usize) else {
        return;
    };
    let valid = wnd.tid == tid
        && wnd.class.atom == atom
        && !wnd.data().destroying
        && is_valid_marshal_wnd(tid, hwnd as usize);
    if !valid || !is_activation_current(tid, mgr_id, activation_id) {
        let _ = window::DestroyWindow(hwnd);
        return;
    }

    let generation = next_generation();
    let tracked_in_win32_table = crate::thread::find_by_tid(tid).is_some();
    let wnd_weak = Arc::downgrade(&wnd);
    let rec = MarshalWndRecord {
        hwnd: hwnd as usize,
        window: wnd_weak.clone(),
        generation,
        owner_mgr: mgr_id,
        owner_activation: activation_id,
        tracked_in_win32_table,
    };
    let displaced = {
        let mut state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut to_destroy = state.retired.remove(&tid).unwrap_or_default();
        if let Some(prev) = state.active.insert(tid, rec) {
            if prev.hwnd != hwnd as usize || !prev.window.ptr_eq(&wnd_weak) {
                to_destroy.push(RetiredMarshalWnd {
                    hwnd: prev.hwnd,
                    window: prev.window,
                });
            }
        }
        to_destroy
    };
    for entry in displaced {
        destroy_marshal_window_on_owner(tid, entry.hwnd, &entry.window);
    }

    // Post-publish verification closes the publish-vs-foreign-teardown race:
    // if a foreign Deactivate/Release cleared this activation before our insert,
    // is_activation_current is guaranteed to observe it now.
    if !is_activation_current(tid, mgr_id, activation_id) {
        retire_marshal_if_gen(tid, generation);
        drain_retired_marshal_wnds_for_current_thread(tid);
    }
}

/// Tears down `tid`'s `CicMarshalWndClass` window only if it is owned by the
/// exact `(mgr_id, activation_id)` pair. Preserves `LastError`.
pub(super) unsafe fn teardown_marshal_wnd_for_activation(
    tid: u32,
    mgr_id: u64,
    activation_id: u64,
) {
    if tid == 0 || mgr_id == 0 || activation_id == 0 {
        return;
    }
    let _err_guard = LastErrorGuard::save();
    let on_owner = crate::teb::current_tid() == tid;
    let removed = {
        let mut state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let matches = state.active.get(&tid).is_some_and(|rec| {
            rec.owner_mgr == mgr_id && rec.owner_activation == activation_id
        });
        if !matches {
            None
        } else {
            let rec = state.active.remove(&tid).unwrap();
            if !on_owner {
                state.retired.entry(tid).or_default().push(RetiredMarshalWnd {
                    hwnd: rec.hwnd,
                    window: rec.window.clone(),
                });
            }
            Some(rec)
        }
    };
    if let Some(rec) = removed {
        if on_owner {
            destroy_marshal_window_on_owner(tid, rec.hwnd, &rec.window);
            drain_retired_marshal_wnds_for_current_thread(tid);
        } else {
            schedule_foreign_destroy(tid, rec.hwnd, rec.window);
        }
    } else if on_owner {
        drain_retired_marshal_wnds_for_current_thread(tid);
    }
}

/// WS03 x64 `msctf.dll` ord `#18` (RVA `0x320d0..0x32433`):
/// `DWORD WINAPI TF_CheckThreadInputIdle(DWORD dwThreadId, DWORD dwTimeout)`.
///
/// Waits up to `dw_timeout` milliseconds for `dw_thread_id`'s message pump to
/// process a posted `MSUIM.Msg.CheckThreadInputIdel` message through its live
/// `CicMarshalWndClass` window. Returns `WAIT_OBJECT_0` (`0`),
/// `WAIT_TIMEOUT` (`0x102`), or `WAIT_FAILED` (`0xFFFF_FFFF`).
pub unsafe extern "win64" fn TF_CheckThreadInputIdle(dw_thread_id: u32, dw_timeout: u32) -> u32 {
    if dw_thread_id == current_tid() {
        return WAIT_OBJECT_0;
    }
    if dw_thread_id == 0 {
        return WAIT_FAILED;
    }

    let Some(rec) = ({
        let state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.active.get(&dw_thread_id).cloned()
    }) else {
        return WAIT_FAILED;
    };

    let thread_alive = message::queue_of(dw_thread_id).is_some_and(|q| q.has_owner())
        && (!rec.tracked_in_win32_table
            || crate::thread::find_by_tid(dw_thread_id)
                .is_some_and(|t| t.exit_code().is_none()));
    if !thread_alive
        || !rec.live(dw_thread_id)
        || !is_activation_current(dw_thread_id, rec.owner_mgr, rec.owner_activation)
    {
        retire_marshal_if_gen(dw_thread_id, rec.generation);
        return WAIT_FAILED;
    }

    let msg = check_idle_msg();
    if msg == 0 {
        return WAIT_FAILED;
    }

    let Some((event_handle, token)) = create_unique_idle_event(dw_thread_id) else {
        return WAIT_FAILED;
    };

    let key = (dw_thread_id, token);
    IDLE_CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, rec.generation);
    let result = if message::PostMessageA(rec.hwnd as HWND, msg, 0, token as LPARAM) == FALSE {
        if !rec.live(dw_thread_id) {
            retire_marshal_if_gen(dw_thread_id, rec.generation);
        }
        WAIT_FAILED
    } else {
        WaitForSingleObject(event_handle, dw_timeout)
    };
    IDLE_CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    let _ = CloseHandle(event_handle);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    const WAIT_TIMEOUT: u32 = 0x102;
    use crate::misc::msctf::abi::TfClientId;
    use crate::misc::msctf::thread_mgr::{active_flags, is_activation_current, ITfThreadMgrExVtbl};
    use crate::misc::msctf::TF_CreateThreadMgr;
    use crate::types::{S_OK, TRUE};
    use crate::user32::MSG;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    const WM_WORKER_QUIT: u32 = 0x8001;
    const WM_WORKER_DEACTIVATE: u32 = 0x8002;
    const WM_WORKER_ACTIVATE: u32 = 0x8003;
    const WM_WORKER_RELEASE_ACTIVE: u32 = 0x8004;
    const WM_WORKER_PING: u32 = 0x8005;

    static SUB_PREV_PROC: AtomicUsize = AtomicUsize::new(0);
    static SUB_SWALLOW: AtomicBool = AtomicBool::new(false);
    static SUB_CALLS: AtomicU32 = AtomicU32::new(0);
    static SUB_LAST_WPARAM: AtomicUsize = AtomicUsize::new(usize::MAX);
    static SUB_REENTRANT_OK: AtomicBool = AtomicBool::new(false);
    static SUB_EVENT_FOUND: AtomicBool = AtomicBool::new(false);

    unsafe extern "win64" fn test_marshal_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let idle_msg = check_idle_msg();
        if idle_msg != 0 && msg == idle_msg {
            SUB_CALLS.fetch_add(1, Ordering::AcqRel);
            SUB_LAST_WPARAM.store(wparam, Ordering::Release);
            let tid = current_tid();
            let self_ret = TF_CheckThreadInputIdle(tid, 0);
            SUB_REENTRANT_OK.store(self_ret == WAIT_OBJECT_0, Ordering::Release);

            let ev_name = format_idle_event_name(tid, lparam as u32);
            let probe = OpenEventA(EVENT_ALL_ACCESS, FALSE, ev_name.as_ptr());
            if !probe.is_null() {
                SUB_EVENT_FOUND.store(true, Ordering::Release);
                let _ = CloseHandle(probe);
            }

            if SUB_SWALLOW.load(Ordering::Acquire) {
                return 0;
            }
        }
        let prev = SUB_PREV_PROC.load(Ordering::Acquire);
        if prev != 0 {
            message::CallWindowProcA(prev, hwnd, msg, wparam, lparam)
        } else {
            defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
        }
    }

    #[test]
    fn export_binds_and_ws03_nibble_encoding_matches() {
        let ptr = crate::lookup("msctf.dll", "TF_CheckThreadInputIdle")
            .expect("TF_CheckThreadInputIdle export");
        assert_eq!(ptr, TF_CheckThreadInputIdle as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "TF_CheckThreadInputIdle must not be wine stub"
        );

        assert_eq!(format_marshal_wnd_title(0), b"CicMarshalWnd\0");
        assert_eq!(format_marshal_wnd_title(0x1), b"CicMarshalWndB\0");
        assert_eq!(format_marshal_wnd_title(0x10), b"CicMarshalWndAB\0");
        assert_eq!(format_marshal_wnd_title(0x1234), b"CicMarshalWndEDCB\0");
        assert_eq!(
            format_idle_event_name(0x12, 0x34),
            b"MSCTF.CheckThreadInptIdle.Event.CB.ED\0"
        );
        assert_eq!(
            format_idle_event_name(0x1, 0),
            b"MSCTF.CheckThreadInptIdle.Event.B.\0"
        );
    }

    #[test]
    fn same_thread_fast_path_and_invalid_tid_rejection() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let tid = current_tid();
            let saved_err = crate::teb::last_error();
            crate::teb::set_last_error(0x2468);
            assert_eq!(TF_CheckThreadInputIdle(tid, 0), WAIT_OBJECT_0);
            assert_eq!(TF_CheckThreadInputIdle(tid, 5_000), WAIT_OBJECT_0);
            assert_eq!(crate::teb::last_error(), 0x2468);
            crate::teb::set_last_error(saved_err);

            assert_eq!(TF_CheckThreadInputIdle(0, 100), WAIT_FAILED);
            assert_eq!(TF_CheckThreadInputIdle(0x7FFF_FFFE, 100), WAIT_FAILED);
        }
    }

    #[test]
    fn lifecycle_timeout_pump_subclass_reentrancy_and_teardown() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        SUB_PREV_PROC.store(0, Ordering::Release);
        SUB_SWALLOW.store(false, Ordering::Release);
        SUB_CALLS.store(0, Ordering::Release);
        SUB_LAST_WPARAM.store(usize::MAX, Ordering::Release);
        SUB_REENTRANT_OK.store(false, Ordering::Release);
        SUB_EVENT_FOUND.store(false, Ordering::Release);

        let (tx, rx) = mpsc::channel::<(u32, usize)>();
        let (go_tx, go_rx) = mpsc::channel::<()>();

        let worker = std::thread::spawn(move || unsafe {
            let tid = current_tid();
            // Step 1: thread has no ThreadMgr -> no marshal window.
            tx.send((tid, 0)).unwrap();
            go_rx.recv().unwrap();

            // Step 2: TF_CreateThreadMgr without Activate -> still no marshal window.
            let mut tm_raw: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm_raw), S_OK);
            let tm_vt = &*(*(tm_raw as *const *const ITfThreadMgrExVtbl));
            tx.send((tid, 0)).unwrap();
            go_rx.recv().unwrap();

            // Step 3: Activate twice (nested) -> real CicMarshalWndClass created.
            let mut cid1: TfClientId = 0;
            let mut cid2: TfClientId = 0;
            assert_eq!((tm_vt.activate)(tm_raw, &mut cid1), S_OK);
            let title = format_marshal_wnd_title(tid);
            let hwnd1 = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd1.is_null());
            assert_eq!(
                window::GetWindowLongPtrA(hwnd1, window::GWL_STYLE) as u32,
                ws::POPUP | ws::DISABLED
            );
            assert_eq!((tm_vt.activate)(tm_raw, &mut cid2), S_OK);
            let hwnd2 = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert_eq!(hwnd1, hwnd2);

            // Step 4: Hold without pumping while caller checks timeout (0ms and 35ms).
            tx.send((tid, hwnd1 as usize)).unwrap();
            go_rx.recv().unwrap();

            // Step 5: Subclass CicMarshalWnd, enter real message pump.
            let prev = window::SetWindowLongPtrA(
                hwnd1,
                window::GWLP_WNDPROC,
                register_typed_host_wndproc(test_marshal_subclass) as isize,
            );
            assert_ne!(prev, 0);
            SUB_PREV_PROC.store(prev as usize, Ordering::Release);
            tx.send((tid, hwnd1 as usize)).unwrap();

            let mut msg = MSG::default();
            while message::GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                match msg.message {
                    WM_WORKER_QUIT => break,
                    WM_WORKER_DEACTIVATE => {
                        assert_eq!((tm_vt.deactivate)(tm_raw), S_OK);
                        let cur = window::FindWindowExA(
                            window::HWND_MESSAGE as HWND,
                            ptr::null_mut(),
                            CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                            title.as_ptr(),
                        );
                        tx.send((tid, cur as usize)).unwrap();
                    }
                    WM_WORKER_ACTIVATE => {
                        let mut cid: TfClientId = 0;
                        assert_eq!((tm_vt.activate)(tm_raw, &mut cid), S_OK);
                        let cur = window::FindWindowExA(
                            window::HWND_MESSAGE as HWND,
                            ptr::null_mut(),
                            CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                            title.as_ptr(),
                        );
                        tx.send((tid, cur as usize)).unwrap();
                    }
                    WM_WORKER_RELEASE_ACTIVE => {
                        (tm_vt.release)(tm_raw);
                        tm_raw = ptr::null_mut();
                        let cur = window::FindWindowExA(
                            window::HWND_MESSAGE as HWND,
                            ptr::null_mut(),
                            CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                            title.as_ptr(),
                        );
                        tx.send((tid, cur as usize)).unwrap();
                        break;
                    }
                    _ => {
                        message::DispatchMessageW(&msg);
                    }
                }
            }
            if !tm_raw.is_null() {
                (tm_vt.release)(tm_raw);
            }
        });

        unsafe {
            // 1. No ThreadMgr -> WAIT_FAILED.
            let (worker_tid, _) = rx.recv().unwrap();
            assert_ne!(worker_tid, current_tid());
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 50), WAIT_FAILED);
            go_tx.send(()).unwrap();

            // 2. Created but unactivated ThreadMgr -> WAIT_FAILED.
            let (_, _) = rx.recv().unwrap();
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 50), WAIT_FAILED);
            go_tx.send(()).unwrap();

            // 3. Activated but not pumping -> genuine WAIT_TIMEOUT (0ms and 35ms).
            let (_, hwnd_active) = rx.recv().unwrap();
            assert_ne!(hwnd_active, 0);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 0), WAIT_TIMEOUT);
            let t0 = Instant::now();
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 35), WAIT_TIMEOUT);
            assert!(t0.elapsed() >= Duration::from_millis(20));
            // Recreate the expired event under the same public name before
            // the worker sees the old post. It no longer belongs to a waiter.
            let stale_name = format_idle_event_name(worker_tid, LAST_IDLE_TOKEN.load(Ordering::Acquire));
            let stale = CreateEventA(ptr::null_mut(), FALSE, FALSE, stale_name.as_ptr());
            assert!(!stale.is_null());
            go_tx.send(()).unwrap();

            // 4. Worker pumping: first drain any prior timed-out posts and verify
            //    genuine pump completion, then prove swallowing in subclass causes
            //    genuine WAIT_TIMEOUT (no polling / synthetic completion).
            let (_, _) = rx.recv().unwrap();
            SUB_SWALLOW.store(false, Ordering::Release);
            SUB_REENTRANT_OK.store(false, Ordering::Release);
            SUB_EVENT_FOUND.store(false, Ordering::Release);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 5_000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(stale, 0), WAIT_TIMEOUT);
            CloseHandle(stale);
            assert!(SUB_REENTRANT_OK.load(Ordering::Acquire));
            assert!(SUB_EVENT_FOUND.load(Ordering::Acquire));
            assert_eq!(SUB_LAST_WPARAM.load(Ordering::Acquire), 0);

            // 5. Subclass swallows MSUIM.Msg.CheckThreadInputIdel -> genuine WAIT_TIMEOUT.
            SUB_SWALLOW.store(true, Ordering::Release);
            let calls_before = SUB_CALLS.load(Ordering::Acquire);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 35), WAIT_TIMEOUT);
            assert!(SUB_CALLS.load(Ordering::Acquire) > calls_before);
            assert_eq!(SUB_LAST_WPARAM.load(Ordering::Acquire), 0);
            SUB_SWALLOW.store(false, Ordering::Release);

            // 6. Two concurrent cross-thread callers both complete cleanly.
            let c1 = std::thread::spawn(move || TF_CheckThreadInputIdle(worker_tid, 5_000));
            let c2 = std::thread::spawn(move || TF_CheckThreadInputIdle(worker_tid, 5_000));
            assert_eq!(c1.join().unwrap(), WAIT_OBJECT_0);
            assert_eq!(c2.join().unwrap(), WAIT_OBJECT_0);

            // 7. Nested Deactivate (2 -> 1): marshal window stays alive and responsive.
            assert_eq!(
                message::PostThreadMessageW(worker_tid, WM_WORKER_DEACTIVATE, 0, 0),
                TRUE
            );
            let (_, hwnd_still) = rx.recv().unwrap();
            assert_eq!(hwnd_still, hwnd_active);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 5_000), WAIT_OBJECT_0);

            // 8. Final Deactivate (1 -> 0): marshal window destroyed -> WAIT_FAILED.
            assert_eq!(
                message::PostThreadMessageW(worker_tid, WM_WORKER_DEACTIVATE, 0, 0),
                TRUE
            );
            let (_, hwnd_gone) = rx.recv().unwrap();
            assert_eq!(hwnd_gone, 0);
            assert_eq!(window::IsWindow(hwnd_active as HWND), FALSE);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 50), WAIT_FAILED);

            // 9. Re-activate, then WM_CLOSE tears down marshal window -> WAIT_FAILED.
            assert_eq!(
                message::PostThreadMessageW(worker_tid, WM_WORKER_ACTIVATE, 0, 0),
                TRUE
            );
            let (_, hwnd_re) = rx.recv().unwrap();
            assert_ne!(hwnd_re, 0);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 5_000), WAIT_OBJECT_0);
            let _ = message::SendMessageA(hwnd_re as HWND, WM_CLOSE, 0, 0);
            assert_eq!(window::IsWindow(hwnd_re as HWND), FALSE);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 50), WAIT_FAILED);

            // 10. Re-activate again (nested over still-active manager recreates HWND),
            //     then final Release without Deactivate destroys HWND -> WAIT_FAILED.
            assert_eq!(
                message::PostThreadMessageW(worker_tid, WM_WORKER_ACTIVATE, 0, 0),
                TRUE
            );
            let (_, hwnd_re2) = rx.recv().unwrap();
            assert_ne!(hwnd_re2, 0);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 5_000), WAIT_OBJECT_0);

            assert_eq!(
                message::PostThreadMessageW(worker_tid, WM_WORKER_RELEASE_ACTIVE, 0, 0),
                TRUE
            );
            let (_, hwnd_released) = rx.recv().unwrap();
            assert_eq!(hwnd_released, 0);
            assert_eq!(window::IsWindow(hwnd_re2 as HWND), FALSE);
        }

        worker.join().unwrap();

        // 11. Thread exit while activated (no Deactivate/Release) cleans up -> WAIT_FAILED.
        let (tx2, rx2) = mpsc::channel::<(u32, usize)>();
        let (exit_tx, exit_rx) = mpsc::channel::<()>();
        let leaker = std::thread::spawn(move || unsafe {
            let tid = current_tid();
            let mut tm_raw: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm_raw), S_OK);
            let tm_vt = &*(*(tm_raw as *const *const ITfThreadMgrExVtbl));
            let mut cid: TfClientId = 0;
            assert_eq!((tm_vt.activate)(tm_raw, &mut cid), S_OK);
            let title = format_marshal_wnd_title(tid);
            let hwnd = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd.is_null());
            tx2.send((tid, hwnd as usize)).unwrap();
            exit_rx.recv().unwrap();
            // Intentionally exit thread without calling Deactivate or Release.
        });

        let (leaker_tid, leaker_hwnd) = rx2.recv().unwrap();
        exit_tx.send(()).unwrap();
        leaker.join().unwrap();

        unsafe {
            assert_eq!(window::IsWindow(leaker_hwnd as HWND), FALSE);
            assert_eq!(active_flags(leaker_tid), 0);
            assert_eq!(TF_CheckThreadInputIdle(leaker_tid, 50), WAIT_FAILED);
        }
    }

    thread_local! {
        static SWALLOW_CLOSE_PREV: Cell<usize> = const { Cell::new(0) };
        static HOOK_TM1: Cell<usize> = const { Cell::new(0) };
        static HOOK_DROPPED_HWND: Cell<usize> = const { Cell::new(0) };
        static HOOK_TM2: Cell<usize> = const { Cell::new(0) };
        static REENTER_PREV: Cell<usize> = const { Cell::new(0) };
        static REENTER_MODE: Cell<u32> = const { Cell::new(0) };
        static REENTER_TM: Cell<usize> = const { Cell::new(0) };
        static REENTER_NEW_TM: Cell<usize> = const { Cell::new(0) };
        static REENTER_NEW_HWND: Cell<usize> = const { Cell::new(0) };
    }

    const MODE_DESTROY_RELEASE_REPLACE: u32 = 1;
    const MODE_CLOSE_NESTED_ACTIVATE: u32 = 2;

    unsafe extern "win64" fn swallow_close_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_CLOSE {
            return 0;
        }
        let prev = SWALLOW_CLOSE_PREV.with(|c| c.get());
        if prev != 0 {
            message::CallWindowProcA(prev, hwnd, msg, wparam, lparam)
        } else {
            defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
        }
    }

    unsafe extern "win64" fn create_replace_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = (lparam as *const user_misc::CWPSTRUCT).read_unaligned();
            let atom = MARSHAL_CLASS_ATOM.load(Ordering::Acquire);
            if cwp.message == crate::user32::wm::CREATE
                && atom != 0
                && (window::GetClassLongPtrA(cwp.hwnd as HWND, GCW_ATOM) as u16) == atom
            {
                let tm1 = HOOK_TM1.with(|c| c.replace(0));
                if tm1 != 0 {
                    HOOK_DROPPED_HWND.with(|c| c.set(cwp.hwnd));
                    let vt1 = &*(*(tm1 as *const *const ITfThreadMgrExVtbl));
                    assert_eq!((vt1.release)(tm1 as *mut c_void), 0);
                    let mut tm2: *mut c_void = ptr::null_mut();
                    assert_eq!(TF_CreateThreadMgr(&mut tm2), S_OK);
                    assert!(!tm2.is_null());
                    let vt2 = &*(*(tm2 as *const *const ITfThreadMgrExVtbl));
                    let mut cid2: TfClientId = 0;
                    assert_eq!((vt2.activate)(tm2, &mut cid2), S_OK);
                    HOOK_TM2.with(|c| c.set(tm2 as usize));
                }
            }
        }
        user_misc::CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe extern "win64" fn reenter_destroy_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_DESTROY {
            let mode = REENTER_MODE.with(|c| c.replace(0));
            let tm_raw = REENTER_TM.with(|c| c.replace(0));
            if mode == MODE_DESTROY_RELEASE_REPLACE && tm_raw != 0 {
                let vt1 = &*(*(tm_raw as *const *const ITfThreadMgrExVtbl));
                assert_eq!((vt1.release)(tm_raw as *mut c_void), 0);
                let mut tm2: *mut c_void = ptr::null_mut();
                assert_eq!(TF_CreateThreadMgr(&mut tm2), S_OK);
                assert!(!tm2.is_null());
                let vt2 = &*(*(tm2 as *const *const ITfThreadMgrExVtbl));
                let mut cid2: TfClientId = 0;
                assert_eq!((vt2.activate)(tm2, &mut cid2), S_OK);
                let tid = current_tid();
                let hwnd2 = MARSHAL_STATE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active
                    .get(&tid)
                    .map_or(0, |r| r.hwnd);
                REENTER_NEW_TM.with(|c| c.set(tm2 as usize));
                REENTER_NEW_HWND.with(|c| c.set(hwnd2));
            } else if mode == MODE_CLOSE_NESTED_ACTIVATE && tm_raw != 0 {
                let vt = &*(*(tm_raw as *const *const ITfThreadMgrExVtbl));
                let mut cid: TfClientId = 0;
                assert_eq!((vt.activate)(tm_raw as *mut c_void, &mut cid), S_OK);
                let tid = current_tid();
                let hwnd_new = MARSHAL_STATE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active
                    .get(&tid)
                    .map_or(0, |r| r.hwnd);
                REENTER_NEW_HWND.with(|c| c.set(hwnd_new));
            }
        }
        let prev = REENTER_PREV.with(|c| c.get());
        if prev != 0 {
            message::CallWindowProcA(prev, hwnd, msg, wparam, lparam)
        } else {
            defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
        }
    }

    #[test]
    fn foreign_final_release_tears_down_marshal_wnd_and_preserves_replacement_manager() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // A. Foreign final release destroys marshal window on pumping owner even
        //    when a subclass swallows WM_CLOSE.
        let (tx, rx) = mpsc::channel::<(u32, usize, usize)>();
        let (ping_tx, ping_rx) = mpsc::channel::<usize>();
        let (go_tx, go_rx) = mpsc::channel::<()>();

        let worker = std::thread::spawn(move || unsafe {
            let tid = current_tid();
            let title = format_marshal_wnd_title(tid);
            let mut tm1: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm1), S_OK);
            let vt1 = &*(*(tm1 as *const *const ITfThreadMgrExVtbl));
            let mut cid1: TfClientId = 0;
            assert_eq!((vt1.activate)(tm1, &mut cid1), S_OK);
            let hwnd1 = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd1.is_null());
            let prev = window::SetWindowLongPtrA(
                hwnd1,
                window::GWLP_WNDPROC,
                register_typed_host_wndproc(swallow_close_subclass) as isize,
            );
            assert_ne!(prev, 0);
            SWALLOW_CLOSE_PREV.with(|c| c.set(prev as usize));
            tx.send((tid, hwnd1 as usize, tm1 as usize)).unwrap();

            let mut msg = MSG::default();
            while message::GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                match msg.message {
                    WM_WORKER_PING => {
                        let cur = window::FindWindowExA(
                            window::HWND_MESSAGE as HWND,
                            ptr::null_mut(),
                            CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                            title.as_ptr(),
                        );
                        ping_tx.send(cur as usize).unwrap();
                    }
                    WM_WORKER_QUIT => break,
                    _ => {
                        message::DispatchMessageW(&msg);
                    }
                }
            }

            // B. Foreign final release while NOT pumping, followed by immediate
            //    replacement manager creation + activation before pumping.
            let mut tm2: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm2), S_OK);
            let vt2 = &*(*(tm2 as *const *const ITfThreadMgrExVtbl));
            let mut cid2: TfClientId = 0;
            assert_eq!((vt2.activate)(tm2, &mut cid2), S_OK);
            let hwnd2 = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd2.is_null());
            tx.send((tid, hwnd2 as usize, tm2 as usize)).unwrap();
            // Wait without pumping while main thread performs foreign final Release(tm2).
            go_rx.recv().unwrap();

            let mut tm3: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm3), S_OK);
            let vt3 = &*(*(tm3 as *const *const ITfThreadMgrExVtbl));
            let mut cid3: TfClientId = 0;
            assert_eq!((vt3.activate)(tm3, &mut cid3), S_OK);
            assert_eq!(window::IsWindow(hwnd2), FALSE);
            let hwnd3 = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd3.is_null());
            assert_ne!(hwnd3, hwnd2);
            tx.send((tid, hwnd3 as usize, 0)).unwrap();

            while message::GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                match msg.message {
                    WM_WORKER_QUIT => break,
                    _ => {
                        message::DispatchMessageW(&msg);
                    }
                }
            }
            assert_eq!((vt3.release)(tm3), 0);
            assert_eq!(window::IsWindow(hwnd3), FALSE);
        });

        unsafe {
            // Part A checks.
            let (worker_tid, hwnd1, tm1_raw) = rx.recv().unwrap();
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 5_000), WAIT_OBJECT_0);
            let vt1 = &*(*(tm1_raw as *const *const ITfThreadMgrExVtbl));
            assert_eq!((vt1.release)(tm1_raw as *mut c_void), 0);
            assert_eq!(active_flags(worker_tid), 0);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 50), WAIT_FAILED);
            assert_eq!(
                message::PostThreadMessageW(worker_tid, WM_WORKER_PING, 0, 0),
                TRUE
            );
            assert_eq!(ping_rx.recv().unwrap(), 0);
            assert_eq!(window::IsWindow(hwnd1 as HWND), FALSE);
            assert_eq!(
                message::PostThreadMessageW(worker_tid, WM_WORKER_QUIT, 0, 0),
                TRUE
            );

            // Part B checks (unpumped foreign release + replacement + stale teardown immunity).
            let (_, hwnd2, tm2_raw) = rx.recv().unwrap();
            let (tm2_mgr_id, tm2_act_id) = {
                let state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let rec = state.active.get(&worker_tid).expect("tm2 marshal record");
                assert_eq!(rec.hwnd, hwnd2);
                (rec.owner_mgr, rec.owner_activation)
            };
            let vt2 = &*(*(tm2_raw as *const *const ITfThreadMgrExVtbl));
            assert_eq!((vt2.release)(tm2_raw as *mut c_void), 0);
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 50), WAIT_FAILED);
            go_tx.send(()).unwrap();

            let (_, hwnd3, _) = rx.recv().unwrap();
            assert_ne!(hwnd3, 0);
            assert_ne!(hwnd3, hwnd2);
            assert_eq!(window::IsWindow(hwnd2 as HWND), FALSE);
            assert_eq!(window::IsWindow(hwnd3 as HWND), TRUE);
            let gen3 = {
                let state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let rec = state.active.get(&worker_tid).expect("tm3 marshal record");
                assert_eq!(rec.hwnd, hwnd3);
                assert_ne!(rec.owner_mgr, tm2_mgr_id);
                assert_ne!(rec.owner_activation, tm2_act_id);
                rec.generation
            };
            // A delayed teardown carrying the superseded manager's identity must
            // never retire or destroy the replacement manager's marshal window.
            teardown_marshal_wnd_for_activation(worker_tid, tm2_mgr_id, tm2_act_id);
            assert_eq!(window::IsWindow(hwnd3 as HWND), TRUE);
            {
                let state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let rec = state.active.get(&worker_tid).expect("tm3 still active");
                assert_eq!(rec.hwnd, hwnd3);
                assert_eq!(rec.generation, gen3);
            }
            assert_eq!(TF_CheckThreadInputIdle(worker_tid, 5_000), WAIT_OBJECT_0);
            assert_eq!(
                message::PostThreadMessageW(worker_tid, WM_WORKER_QUIT, 0, 0),
                TRUE
            );
        }
        worker.join().unwrap();

        // C. Foreign final release on a non-pumping thread followed by thread exit
        //    still destroys the retired HWND on exit.
        let (tx2, rx2) = mpsc::channel::<(u32, usize, usize)>();
        let (exit_tx2, exit_rx2) = mpsc::channel::<()>();
        let worker2 = std::thread::spawn(move || unsafe {
            let tid = current_tid();
            let title = format_marshal_wnd_title(tid);
            let mut tm: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm), S_OK);
            let vt = &*(*(tm as *const *const ITfThreadMgrExVtbl));
            let mut cid: TfClientId = 0;
            assert_eq!((vt.activate)(tm, &mut cid), S_OK);
            let hwnd = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd.is_null());
            tx2.send((tid, hwnd as usize, tm as usize)).unwrap();
            exit_rx2.recv().unwrap();
            // Intentionally exit without pumping after main releases `tm`.
        });
        let (tid2, hwnd_retired, tm_retired) = rx2.recv().unwrap();
        unsafe {
            let vt = &*(*(tm_retired as *const *const ITfThreadMgrExVtbl));
            assert_eq!((vt.release)(tm_retired as *mut c_void), 0);
            assert_eq!(TF_CheckThreadInputIdle(tid2, 50), WAIT_FAILED);
        }
        exit_tx2.send(()).unwrap();
        worker2.join().unwrap();
        unsafe {
            assert_eq!(window::IsWindow(hwnd_retired as HWND), FALSE);
            assert_eq!(TF_CheckThreadInputIdle(tid2, 50), WAIT_FAILED);
        }

        // D. Owner exits while a foreign thread retains a COM ref to the active manager:
        //    thread exit destroys the HWND and detaches the registry; foreign Release succeeds.
        let (tx3, rx3) = mpsc::channel::<(u32, usize, usize)>();
        let (exit_tx3, exit_rx3) = mpsc::channel::<()>();
        let worker3 = std::thread::spawn(move || unsafe {
            let tid = current_tid();
            let title = format_marshal_wnd_title(tid);
            let mut tm: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm), S_OK);
            let vt = &*(*(tm as *const *const ITfThreadMgrExVtbl));
            let mut cid: TfClientId = 0;
            assert_eq!((vt.activate)(tm, &mut cid), S_OK);
            let hwnd = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd.is_null());
            tx3.send((tid, hwnd as usize, tm as usize)).unwrap();
            exit_rx3.recv().unwrap();
        });
        let (tid3, hwnd_held, tm_held) = rx3.recv().unwrap();
        let (held_mgr_id, held_act_id) = {
            let state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
            let rec = state.active.get(&tid3).expect("held marshal record");
            (rec.owner_mgr, rec.owner_activation)
        };
        exit_tx3.send(()).unwrap();
        worker3.join().unwrap();
        unsafe {
            assert_eq!(window::IsWindow(hwnd_held as HWND), FALSE);
            assert!(!is_activation_current(tid3, held_mgr_id, held_act_id));
            assert_eq!(active_flags(tid3), 0);
            assert_eq!(TF_CheckThreadInputIdle(tid3, 50), WAIT_FAILED);
            let vt = &*(*(tm_held as *const *const ITfThreadMgrExVtbl));
            assert_eq!((vt.deactivate)(tm_held as *mut c_void), S_OK);
            assert_eq!((vt.release)(tm_held as *mut c_void), 0);
        }
    }

    #[test]
    fn window_callback_reentrancy_create_replacement_and_destroy_release() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // A. WH_CALLWNDPROC during CreateWindowExA(WM_CREATE) releases M1 and
        //    creates+activates replacement M2 -> M1's window is torn down and
        //    M2's replacement marshal window is created and responsive.
        let (tx_a, rx_a) = mpsc::channel::<(u32, usize, usize)>();
        let worker_a = std::thread::spawn(move || unsafe {
            let tid = current_tid();
            let title = format_marshal_wnd_title(tid);
            let mut tm1: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm1), S_OK);
            let vt1 = &*(*(tm1 as *const *const ITfThreadMgrExVtbl));

            HOOK_TM1.with(|c| c.set(tm1 as usize));
            HOOK_DROPPED_HWND.with(|c| c.set(0));
            HOOK_TM2.with(|c| c.set(0));

            let hook_fn = create_replace_hook as *const () as usize;
            crate::register_native_va(hook_fn as u64, hook_fn);
            let hhk = user_misc::SetWindowsHookExW(
                user_misc::WH_CALLWNDPROC,
                hook_fn,
                ptr::null_mut(),
                tid,
            );
            assert_ne!(hhk, 0);

            let mut cid1: TfClientId = 0;
            assert_eq!((vt1.activate)(tm1, &mut cid1), S_OK);
            assert_eq!(user_misc::UnhookWindowsHookEx(hhk), TRUE);

            let dropped_hwnd = HOOK_DROPPED_HWND.with(|c| c.get());
            let tm2 = HOOK_TM2.with(|c| c.get()) as *mut c_void;
            assert_ne!(dropped_hwnd, 0);
            assert!(!tm2.is_null());
            assert_eq!(window::IsWindow(dropped_hwnd as HWND), FALSE);

            let hwnd2 = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd2.is_null());
            assert_ne!(hwnd2 as usize, dropped_hwnd);
            tx_a.send((tid, dropped_hwnd, hwnd2 as usize)).unwrap();

            let mut msg = MSG::default();
            while message::GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_WORKER_QUIT {
                    break;
                }
                message::DispatchMessageW(&msg);
            }
            let vt2 = &*(*(tm2 as *const *const ITfThreadMgrExVtbl));
            assert_eq!((vt2.release)(tm2), 0);
            assert_eq!(window::IsWindow(hwnd2), FALSE);
        });

        unsafe {
            let (tid_a, dropped_hwnd, hwnd2) = rx_a.recv().unwrap();
            assert_eq!(window::IsWindow(dropped_hwnd as HWND), FALSE);
            assert_eq!(window::IsWindow(hwnd2 as HWND), TRUE);
            assert_eq!(TF_CheckThreadInputIdle(tid_a, 5_000), WAIT_OBJECT_0);
            assert_eq!(
                message::PostThreadMessageW(tid_a, WM_WORKER_QUIT, 0, 0),
                TRUE
            );
        }
        worker_a.join().unwrap();

        // B & C.
        // B: WM_DESTROY subclass during Deactivate() (with non-null focus_doc_mgr)
        //    releases M1 (freeing it before focus-sink notification) and creates+
        //    activates replacement M2 -> no UAF and M2's H2 survives H1's WM_DESTROY.
        // C: WM_DESTROY subclass during SendMessageA(H2, WM_CLOSE) calls nested
        //    Activate() before forwarding WM_DESTROY -> destroying H2 is not adopted,
        //    fresh H3 with a new generation survives, and stale gen2 token is rejected.
        let (tx_b, rx_b) = mpsc::channel::<(u32, usize, usize)>();
        let worker_b = std::thread::spawn(move || unsafe {
            let tid = current_tid();
            let title = format_marshal_wnd_title(tid);
            let mut tm1: *mut c_void = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm1), S_OK);
            let vt1 = &*(*(tm1 as *const *const ITfThreadMgrExVtbl));
            let mut cid1: TfClientId = 0;
            assert_eq!((vt1.activate)(tm1, &mut cid1), S_OK);

            // Attach a focus DocumentMgr so Deactivate takes old_focus and runs
            // notify_focus_sinks after marshal-window teardown.
            let mut dm: *mut c_void = ptr::null_mut();
            assert_eq!((vt1.create_document_mgr)(tm1, &mut dm), S_OK);
            assert!(!dm.is_null());
            assert_eq!((vt1.set_focus)(tm1, dm), S_OK);
            crate::com::com_call_release(dm);

            let hwnd1 = window::FindWindowExA(
                window::HWND_MESSAGE as HWND,
                ptr::null_mut(),
                CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                title.as_ptr(),
            );
            assert!(!hwnd1.is_null());

            let prev1 = window::SetWindowLongPtrA(
                hwnd1,
                window::GWLP_WNDPROC,
                register_typed_host_wndproc(reenter_destroy_subclass) as isize,
            );
            assert_ne!(prev1, 0);
            REENTER_PREV.with(|c| c.set(prev1 as usize));
            REENTER_MODE.with(|c| c.set(MODE_DESTROY_RELEASE_REPLACE));
            REENTER_TM.with(|c| c.set(tm1 as usize));
            REENTER_NEW_TM.with(|c| c.set(0));
            REENTER_NEW_HWND.with(|c| c.set(0));

            assert_eq!((vt1.deactivate)(tm1), S_OK);
            assert_eq!(window::IsWindow(hwnd1), FALSE);

            let tm2 = REENTER_NEW_TM.with(|c| c.get()) as *mut c_void;
            let hwnd2 = REENTER_NEW_HWND.with(|c| c.get()) as HWND;
            assert!(!tm2.is_null());
            assert!(!hwnd2.is_null());
            assert_ne!(hwnd2, hwnd1);
            assert_eq!(window::IsWindow(hwnd2), TRUE);
            assert_eq!(
                window::FindWindowExA(
                    window::HWND_MESSAGE as HWND,
                    ptr::null_mut(),
                    CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                    title.as_ptr(),
                ),
                hwnd2
            );

            // Arm Part C subclass on hwnd2 before entering pump.
            let prev2 = window::SetWindowLongPtrA(
                hwnd2,
                window::GWLP_WNDPROC,
                register_typed_host_wndproc(reenter_destroy_subclass) as isize,
            );
            assert_ne!(prev2, 0);
            REENTER_PREV.with(|c| c.set(prev2 as usize));
            REENTER_MODE.with(|c| c.set(MODE_CLOSE_NESTED_ACTIVATE));
            REENTER_TM.with(|c| c.set(tm2 as usize));
            REENTER_NEW_HWND.with(|c| c.set(0));

            tx_b.send((tid, hwnd1 as usize, hwnd2 as usize)).unwrap();

            let mut msg = MSG::default();
            while message::GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_WORKER_QUIT {
                    break;
                }
                message::DispatchMessageW(&msg);
            }

            let hwnd3 = REENTER_NEW_HWND.with(|c| c.get()) as HWND;
            assert!(!hwnd3.is_null());
            assert_ne!(hwnd3, hwnd2);
            assert_eq!(
                window::FindWindowExA(
                    window::HWND_MESSAGE as HWND,
                    ptr::null_mut(),
                    CIC_MARSHAL_CLASS_CSTR.as_ptr(),
                    title.as_ptr(),
                ),
                hwnd3
            );
            let vt2 = &*(*(tm2 as *const *const ITfThreadMgrExVtbl));
            assert_eq!((vt2.release)(tm2), 0);
            assert_eq!(window::IsWindow(hwnd3), FALSE);
        });

        unsafe {
            let (tid_b, hwnd1, hwnd2) = rx_b.recv().unwrap();
            assert_eq!(window::IsWindow(hwnd1 as HWND), FALSE);
            assert_eq!(window::IsWindow(hwnd2 as HWND), TRUE);
            assert_eq!(TF_CheckThreadInputIdle(tid_b, 5_000), WAIT_OBJECT_0);

            let gen2 = {
                let state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let rec = state.active.get(&tid_b).expect("hwnd2 active record");
                assert_eq!(rec.hwnd, hwnd2);
                rec.generation
            };

            // Trigger Part C: WM_CLOSE destroys hwnd2; its WM_DESTROY subclass
            // calls nested Activate() before forwarding WM_DESTROY.
            let _ = message::SendMessageA(hwnd2 as HWND, WM_CLOSE, 0, 0);
            assert_eq!(window::IsWindow(hwnd2 as HWND), FALSE);

            let (hwnd3, gen3) = {
                let state = MARSHAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let rec = state.active.get(&tid_b).expect("hwnd3 active record");
                (rec.hwnd, rec.generation)
            };
            assert_ne!(hwnd3, 0);
            assert_ne!(hwnd3, hwnd2);
            assert_ne!(gen3, gen2);
            assert_eq!(window::IsWindow(hwnd3 as HWND), TRUE);

            // Token authorized for hwnd2's old generation must NOT signal on hwnd3.
            let (stale_ev, stale_token) =
                create_unique_idle_event(tid_b).expect("create stale-gen event");
            let stale_key = (tid_b, stale_token);
            IDLE_CALLS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(stale_key, gen2);
            let _ = message::SendMessageA(
                hwnd3 as HWND,
                check_idle_msg(),
                0,
                stale_token as LPARAM,
            );
            assert_eq!(WaitForSingleObject(stale_ev, 0), WAIT_TIMEOUT);
            IDLE_CALLS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&stale_key);
            let _ = CloseHandle(stale_ev);

            // Real TF_CheckThreadInputIdle succeeds on hwnd3 with gen3.
            assert_eq!(TF_CheckThreadInputIdle(tid_b, 5_000), WAIT_OBJECT_0);

            assert_eq!(
                message::PostThreadMessageW(tid_b, WM_WORKER_QUIT, 0, 0),
                TRUE
            );
        }
        worker_b.join().unwrap();
    }
}
