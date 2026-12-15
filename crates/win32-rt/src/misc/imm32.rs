//! imm32.dll input contexts, composition state, and window message routing.
//!
//! The guest can edit an INPUTCONTEXT or one of its movable HIMCC blocks
//! directly. Getters and setters therefore share those buffers. No host IME
//! is loaded, and a keyboard layout alone does not imply an installed IME.

// Adapted from Wine 12.0-rc2 dlls/imm32/{imm.c,ime.c,imm32.spec},
// dlls/win32u/imm.c and include/{imm.h,immdev.h}. Copyright 1998 Patrik Stridvall,
// 2002, 2003, 2007 CodeWeavers, Aric Stewart, 2022 Jacek Caban for CodeWeavers,
// 2023 Rémi Bernon for CodeWeavers.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use crate::kernel32::memory;
use crate::types::*;
use crate::user32::{message, window, POINT};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

mod legacy;
mod client115;
pub use client115::{ImmLockClientImc, ImmUnlockClientImc, ImmLockImeDpi, ImmUnlockImeDpi};
// @exports ImmLockClientImc ImmUnlockClientImc ImmLockImeDpi ImmUnlockImeDpi
// @exports CtfImmHideToolbarWnd CtfImmRestoreToolbarWnd CtfImmIsCiceroEnabled CtfImmIsCiceroStartedInThread
// @exports CtfImmIsTextFrameServiceDisabled ImmDisableLegacyIME ImmDisableTextFrameService
// @exports __wine_ime_wnd_proc GetKeyboardLayoutCP
pub use legacy::{
    CtfImmHideToolbarWnd, CtfImmRestoreToolbarWnd, CtfImmIsCiceroEnabled, CtfImmIsCiceroStartedInThread,
    CtfImmIsTextFrameServiceDisabled, ImmDisableLegacyIME, ImmDisableTextFrameService,
    __wine_ime_wnd_proc, GetKeyboardLayoutCP,
};

mod ctf;
mod client469;
pub use client469::CtfImmSetDefaultRemoteKeyboardLayout;
// @exports CtfImmSetDefaultRemoteKeyboardLayout
pub(crate) use ctf::clear_thread_state;
mod flags273;
mod compat314;
// @exports CtfImmAppCompatEnableIMEonProtectedCode CtfImmGetCompatibleKeyboardLayout
pub use compat314::{CtfImmAppCompatEnableIMEonProtectedCode, CtfImmGetCompatibleKeyboardLayout};
// @exports CtfImmGetTMAEFlags
pub use flags273::CtfImmGetTMAEFlags;
// @exports CtfImmNotify
pub use crate::misc::win32u::tsf295::CtfImmNotify;
mod retail;
// @exports CtfImmGetIMEFileName
pub use retail::CtfImmGetIMEFileName;
// @exports CtfImmCoUninitialize CtfImmDispatchDefImeMessage CtfImmEnterCoInitCountSkipMode
// @exports CtfImmGenerateMessage CtfImmGetGuidAtom CtfImmIsGuidMapEnable
// @exports CtfImmLastEnabledWndDestroy CtfImmLeaveCoInitCountSkipMode
// @exports CtfImmSetAppCompatFlags CtfImmSetCiceroStartInThread CtfImmTIMActivate
pub use ctf::{
    CtfImmCoUninitialize, CtfImmDispatchDefImeMessage, CtfImmEnterCoInitCountSkipMode,
    CtfImmGenerateMessage, CtfImmGetGuidAtom, CtfImmIsGuidMapEnable,
    CtfImmLastEnabledWndDestroy, CtfImmLeaveCoInitCountSkipMode, CtfImmSetAppCompatFlags,
    CtfImmSetCiceroStartInThread, CtfImmTIMActivate,
};

mod system;
// @exports ImmGetImeInfoEx ImmLoadLayout ImmPutImeMenuItemsIntoMappedFile
// @exports ImmSetActiveContextConsoleIME ImmSystemHandler
pub use system::{
    ImmGetImeInfoEx, ImmLoadLayout, ImmPutImeMenuItemsIntoMappedFile,
    ImmSetActiveContextConsoleIME, ImmSystemHandler,
};

mod soft_keyboard;
// @exports ImmCreateSoftKeyboard ImmDestroySoftKeyboard ImmShowSoftKeyboard
pub use soft_keyboard::{ImmCreateSoftKeyboard, ImmDestroySoftKeyboard, ImmShowSoftKeyboard};

mod hotkeys;
// @exports ImmGetHotKey
pub use hotkeys::ImmGetHotKey;
pub(crate) use hotkeys::{process_hot_key, set_ime_hot_key};

mod blocks;
mod composition;
mod layout;
mod driver;
pub(crate) use driver::{send_ime_request, switch_layout};
pub use driver::{ImmInstallIMEA, ImmInstallIMEW};
// @exports ImmInstallIMEA ImmInstallIMEW
pub use driver::ImmSimulateHotKey;
// @exports ImmSimulateHotKey
pub use driver::{ImmActivateLayout, ImmProcessKey, ImmTranslateMessage};
// @exports ImmActivateLayout ImmProcessKey ImmTranslateMessage
pub use driver::{ImmGetImeMenuItemsA, ImmGetImeMenuItemsW};
// @exports ImmGetImeMenuItemsA ImmGetImeMenuItemsW
pub use driver::{
    ImmConfigureIMEA, ImmConfigureIMEW, ImmEnumRegisterWordA, ImmEnumRegisterWordW,
    ImmEscapeA, ImmEscapeW, ImmFreeLayout, ImmGetConversionListA, ImmGetConversionListW,
    ImmGetRegisterWordStyleA, ImmGetRegisterWordStyleW, ImmLoadIME,
    ImmRegisterWordA, ImmRegisterWordW, ImmUnregisterWordA, ImmUnregisterWordW,
};
// @exports ImmConfigureIMEA ImmConfigureIMEW ImmEnumRegisterWordA ImmEnumRegisterWordW
// @exports ImmEscapeA ImmEscapeW ImmFreeLayout ImmGetConversionListA ImmGetConversionListW
// @exports ImmGetRegisterWordStyleA ImmGetRegisterWordStyleW ImmLoadIME
// @exports ImmRegisterWordA ImmRegisterWordW ImmUnregisterWordA ImmUnregisterWordW

// Both aliases are named exports in Wine. imm32.spec has no fixed ordinals.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "ImmWINNLSEnableIME",
        ptr: crate::Ptr(crate::user32::misc::WINNLSEnableIME as *const ()),
    },
    crate::Export {
        name: "ImmWINNLSGetEnableStatus",
        ptr: crate::Ptr(crate::user32::misc::WINNLSGetEnableStatus as *const ()),
    },
    crate::Export {
        name: "ImmWINNLSGetIMEHotkey",
        ptr: crate::Ptr(crate::user32::misc::WINNLSGetIMEHotkey as *const ()),
    },
    crate::Export {
        name: "ImmSendIMEMessageExA",
        ptr: crate::Ptr(crate::user32::misc::SendIMEMessageExA as *const ()),
    },
    crate::Export {
        name: "ImmSendIMEMessageExW",
        ptr: crate::Ptr(crate::user32::misc::SendIMEMessageExW as *const ()),
    },
    crate::Export {
        name: "ImmDisableIme",
        ptr: crate::Ptr(ImmDisableIME as *const ()),
    },
    crate::Export {
        name: "ImmGetCompositionString",
        ptr: crate::Ptr(ImmGetCompositionStringA as *const ()),
    },
    crate::Export {
        name: "ImmIMPGetIMEA",
        ptr: crate::Ptr(crate::misc::winnls32::IMPGetIMEA as *const ()),
    },
    crate::Export {
        name: "ImmIMPGetIMEW",
        ptr: crate::Ptr(crate::misc::winnls32::IMPGetIMEW as *const ()),
    },
    crate::Export {
        name: "ImmIMPQueryIMEA",
        ptr: crate::Ptr(crate::misc::winnls32::IMPQueryIMEA as *const ()),
    },
    crate::Export {
        name: "ImmIMPQueryIMEW",
        ptr: crate::Ptr(crate::misc::winnls32::IMPQueryIMEW as *const ()),
    },
    crate::Export {
        name: "ImmIMPSetIMEA",
        ptr: crate::Ptr(crate::misc::winnls32::IMPSetIMEA as *const ()),
    },
    crate::Export {
        name: "ImmIMPSetIMEW",
        ptr: crate::Ptr(crate::misc::winnls32::IMPSetIMEW as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

const GMEM_MOVEABLE_ZEROINIT: u32 = 0x42;

pub unsafe extern "win64" fn ImmCreateIMCC(size: u32) -> HANDLE {
    memory::GlobalAlloc(GMEM_MOVEABLE_ZEROINIT, size as usize)
}

pub unsafe extern "win64" fn ImmDestroyIMCC(block: HANDLE) -> HANDLE {
    memory::GlobalFree(block)
}

pub unsafe extern "win64" fn ImmLockIMCC(block: HANDLE) -> LPVOID {
    memory::GlobalLock(block)
}

pub unsafe extern "win64" fn ImmUnlockIMCC(block: HANDLE) -> BOOL {
    memory::GlobalUnlock(block)
}

pub unsafe extern "win64" fn ImmGetIMCCLockCount(block: HANDLE) -> u32 {
    memory::GlobalFlags(block) & 0xff
}

pub unsafe extern "win64" fn ImmReSizeIMCC(block: HANDLE, size: u32) -> HANDLE {
    memory::GlobalReAlloc(block, size as usize, GMEM_MOVEABLE_ZEROINIT)
}

pub unsafe extern "win64" fn ImmGetIMCCSize(block: HANDLE) -> u32 {
    memory::GlobalSize(block) as u32
}

const GCS_COMPREADSTR: u32 = 0x0001;
const GCS_COMPREADATTR: u32 = 0x0002;
const GCS_COMPREADCLAUSE: u32 = 0x0004;
const GCS_COMPSTR: u32 = 0x0008;
const GCS_COMPATTR: u32 = 0x0010;
const GCS_COMPCLAUSE: u32 = 0x0020;
const GCS_CURSORPOS: u32 = 0x0080;
const GCS_DELTASTART: u32 = 0x0100;
const GCS_RESULTREADSTR: u32 = 0x0200;
const GCS_RESULTREADCLAUSE: u32 = 0x0400;
const GCS_RESULTSTR: u32 = 0x0800;
const GCS_RESULTCLAUSE: u32 = 0x1000;
const SCS_SETSTR: u32 = GCS_COMPREADSTR | GCS_COMPSTR;
const SCS_CHANGEATTR: u32 = GCS_COMPREADATTR | GCS_COMPATTR;
const SCS_CHANGECLAUSE: u32 = GCS_COMPREADCLAUSE | GCS_COMPCLAUSE;
const NI_COMPOSITIONSTR: u32 = 0x0015;
const CPS_COMPLETE: u32 = 0x0001;
const CPS_CANCEL: u32 = 0x0004;
const IACE_CHILDREN: u32 = 0x0001;
const IACE_DEFAULT: u32 = 0x0010;
const IACE_IGNORENOCONTEXT: u32 = 0x0020;
const IMM_ERROR_GENERAL: i32 = -2;
const INIT_STATUSWNDPOS: u32 = 1;
const INIT_LOGFONT: u32 = 8;
const INIT_COMPFORM: u32 = 0x10;
const WM_IME_SETCONTEXT: u32 = 0x281;
const WM_IME_NOTIFY: u32 = 0x282;
const WM_IME_REQUEST: u32 = 0x288;

// Win64 INPUTCONTEXT. Handle fields are pointer-sized values, and all union
// members are stored as bytes so even nonterminated LOGFONTW names round-trip.
#[repr(C)]
#[derive(Clone, Copy)]
struct InputContext {
    hwnd: usize,
    open: BOOL,
    status_pos: POINT,
    soft_keyboard_pos: POINT,
    conversion: u32,
    sentence: u32,
    font: [u8; 92],
    comp_form: [u8; 28],
    candidates: [[u8; 32]; 4],
    _pad: u32,
    comp_str: usize,
    cand_info: usize,
    guideline: usize,
    private: usize,
    message_count: u32,
    _pad2: u32,
    messages: usize,
    init: u32,
    reserved: [u32; 3],
}

const _: () = {
    assert!(std::mem::size_of::<InputContext>() == 352);
    assert!(std::mem::offset_of!(InputContext, font) == 36);
    assert!(std::mem::offset_of!(InputContext, comp_str) == 288);
    assert!(std::mem::offset_of!(InputContext, messages) == 328);
    assert!(std::mem::offset_of!(InputContext, init) == 336);
};

struct ImeContext {
    selection: driver::Selection,
    active_window: Cell<usize>,
    // Stable across hash table growth. The pointer returned to a guest must
    // never refer to refcounts or Rust containers.
    input: client115::InputStorage,
    // Opaque UINT_PTR supplied by a win32u client. It is never a Rust
    // InputContext, nor can it be dereferenced as one by IMM32.
    client_ptr: usize,
    owner: u32,
    locks: Cell<u8>,
    ref_count: u32,
}

impl ImeContext {
    fn new(owner: u32, client_ptr: usize) -> Option<Self> {
        // Win64 INPUTCONTEXT contains only integers, POINTs and byte arrays.
        let mut input: InputContext = unsafe { std::mem::zeroed() };
        for candidate in &mut input.candidates {
            candidate[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        }
        let mut ctx = Self {
            selection: driver::Selection::default(),
            active_window: Cell::new(0),
            input: client115::InputStorage::new(input)?,
            client_ptr,
            owner,
            locks: Cell::new(0),
            ref_count: 0,
        };
        let input = ctx.input.get_mut();
        // Drop rolls back earlier allocations if any subsequent one fails.
        input.comp_str = blocks::create(composition::HEADER_SIZE, true)?;
        input.cand_info = blocks::create(blocks::CANDIDATE_INFO_SIZE, true)?;
        input.guideline = blocks::create(blocks::GUIDELINE_SIZE, true)?;
        input.messages = blocks::create(0, false)?;
        input.private = blocks::create(16, false)?; // BOOL in_composition and HFONT
        Some(ctx)
    }
}

impl Drop for ImeContext {
    fn drop(&mut self) {
        self.selection.discard(self.input.get_mut());
    }
}

#[derive(Default)]
struct ImmState {
    contexts: HashMap<usize, ImeContext>,
    /// An explicit association of zero disables this window. Weak references
    /// let USER32 own its lifetime independently of the IME context.
    window_himc: HashMap<usize, (std::sync::Weak<window::Window>, usize)>,
    /// win32u/imm.c's get_default_input_context shares one HIMC per GUI thread.
    default_himc: HashMap<u32, usize>,
    disabled_tids: HashSet<u32>,
    paused_windows: HashMap<usize, std::sync::Weak<window::Window>>,
    disabled_all: bool,
}

static NEXT_HIMC: AtomicUsize = AtomicUsize::new(0x001E_0004);

static STATE: OnceLock<Mutex<ImmState>> = OnceLock::new();

struct ContextOwner(u32);

impl Drop for ContextOwner {
    fn drop(&mut self) {
        let Some(state) = STATE.get() else { return };
        let mut st = crate::thread::defer_lock(state);
        st.disabled_tids.remove(&self.0);
        st.default_himc.remove(&self.0);
        st.paused_windows
            .retain(|_, w| w.upgrade().is_some_and(|v| v.tid != self.0));
        st.window_himc
            .retain(|_, (window, _)| window.upgrade().is_some_and(|w| w.tid != self.0));
        // Reclaim abandoned explicit contexts as well. A different thread
        // can query these handles, but cannot destroy or modify them.
        st.contexts.retain(|&h, ctx| {
            if ctx.owner != self.0 { return true; }
            client115::on_context_destroy(h, &ctx.input);
            false
        });
    }
}

thread_local! {
    static CONTEXT_OWNER: ContextOwner = ContextOwner(crate::teb::thread_id());
}

fn state() -> &'static Mutex<ImmState> {
    // A foreign thread may run loader initialization on its first TEB access.
    // Let that happen outside the state lock and before arming the TLS cleanup.
    crate::teb::current();
    let _ = CONTEXT_OWNER.try_with(|_| ());
    STATE.get_or_init(|| Mutex::new(ImmState::default()))
}

impl ImmState {
    fn allocate(&mut self, owner: u32, client_ptr: usize) -> Option<usize> {
        let ctx = ImeContext::new(owner, client_ptr)?;
        let h = NEXT_HIMC.fetch_add(4, Ordering::Relaxed);
        self.contexts.insert(h, ctx);
        Some(h)
    }

    fn default_for(&mut self, owner: u32) -> Option<usize> {
        if let Some(&default) = self.default_himc.get(&owner) {
            return Some(default);
        }
        let default = self.allocate(owner, 0)?;
        self.default_himc.insert(owner, default);
        Some(default)
    }

    fn current_for(&mut self, window: &window::Window) -> Option<usize> {
        match self.window_himc.get(&window.hwnd) {
            Some((_, explicit)) => Some(*explicit),
            None => self.default_for(window.tid),
        }
    }

    fn retire_closed_windows(&mut self) {
        self.paused_windows.retain(|_, w| w.strong_count() != 0);
        self.window_himc
            .retain(|_, (window, _)| window.strong_count() != 0);
    }
}

fn lookup(st: &ImmState, himc: usize, owner_only: bool) -> Option<&ImeContext> {
    let Some(ctx) = st.contexts.get(&himc) else {
        // Null read handles leave last error unchanged, unlike stale handles
        // and APIs that must query the owner before writing.
        if himc != 0 || owner_only {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        }
        return None;
    };
    if owner_only && ctx.owner != crate::teb::thread_id() {
        return None;
    }
    Some(ctx)
}

// Hold the map lock while a child block is in use. Work with a copy so a
// guest pointer can reference a field of the same INPUTCONTEXT. Window and
// enumeration callbacks must always run after releasing this lock.
fn read_input<T>(himc: usize, read: impl FnOnce(&InputContext) -> T) -> Option<T> {
    let st = crate::thread::defer_lock(state());
    let ctx = lookup(&st, himc, false)?;
    let input = unsafe { ctx.input.get().read_unaligned() };
    Some(read(&input))
}

fn update_input<T>(himc: usize, update: impl FnOnce(&mut InputContext) -> T) -> Option<T> {
    let st = crate::thread::defer_lock(state());
    let ctx = lookup(&st, himc, true)?;
    let mut input = unsafe { ctx.input.get().read_unaligned() };
    let result = update(&mut input);
    unsafe { ctx.input.get().write_unaligned(input) };
    Some(result)
}

pub unsafe extern "win64" fn ImmLockIMC(himc: usize) -> *mut u8 {
    if crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409
        && context_owner(himc) == Some(crate::teb::thread_id())
        && !driver::ensure(himc)
    {
        return ptr::null_mut();
    }
    let st = crate::thread::defer_lock(state());
    let Some(ctx) = lookup(&st, himc, false) else {
        return ptr::null_mut();
    };
    // Windows saturates both kinds of lock count at GMEM_LOCKCOUNT.
    ctx.locks.set(ctx.locks.get().saturating_add(1));
    ctx.input.get().cast()
}

pub unsafe extern "win64" fn ImmUnlockIMC(himc: usize) -> BOOL {
    let st = crate::thread::defer_lock(state());
    let Some(ctx) = lookup(&st, himc, false) else {
        return FALSE;
    };
    ctx.locks.set(ctx.locks.get().saturating_sub(1));
    TRUE
}

pub unsafe extern "win64" fn ImmGetIMCLockCount(himc: usize) -> u32 {
    let st = crate::thread::defer_lock(state());
    lookup(&st, himc, false).map_or(0, |ctx| ctx.locks.get() as u32)
}

/// The syscall returns this snapshot directly, and IMM32 invokes its
/// callbacks only after releasing the context lock.
pub(super) fn context_handles(tid: u32) -> Vec<usize> {
    let mut handles: Vec<usize> = {
        let mut st = crate::thread::defer_lock(state());
        st.retire_closed_windows();
        st.contexts
            .iter()
            .filter_map(|(&h, ctx)| (tid == u32::MAX || ctx.owner == tid).then_some(h))
            .collect()
    };
    handles.sort_unstable();
    handles
}

pub(super) fn context_owner(himc: usize) -> Option<u32> {
    let st = crate::thread::defer_lock(state());
    st.contexts.get(&himc).map(|ctx| ctx.owner)
}

/// The win32u client cookie is opaque even when the caller passes a pointer.
/// It shares the HIMC lifetime and the owner-only write rule with INPUTCONTEXT.
pub(super) fn replace_context_client(himc: usize, client: usize) -> Result<usize, u32> {
    let owner = crate::teb::thread_id();
    let mut st = crate::thread::defer_lock(state());
    let ctx = st.contexts.get_mut(&himc).ok_or(err::ERROR_INVALID_HANDLE)?;
    if ctx.owner != owner {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(std::mem::replace(&mut ctx.client_ptr, client))
}

pub(super) fn default_input_context() -> usize {
    let tid = crate::teb::thread_id();
    let mut st = crate::thread::defer_lock(state());
    if st.disabled_all || st.disabled_tids.contains(&tid) {
        return 0;
    }
    let last = crate::teb::last_error();
    let himc = st.default_for(tid).unwrap_or(0);
    crate::teb::set_last_error(last);
    himc
}

/// A window query does not acquire an ImmGetContext reference.
pub(super) fn window_input_context(hwnd: HWND) -> usize {
    let Some(window) = window::get(hwnd as usize) else { return 0 };
    let mut st = crate::thread::defer_lock(state());
    if st.disabled_all || st.disabled_tids.contains(&window.tid) {
        return 0;
    }
    st.current_for(&window).unwrap_or(0)
}

pub unsafe extern "win64" fn ImmEnumInputContext(
    thread: u32,
    callback: usize,
    param: isize,
) -> BOOL {
    if callback == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let tid = if thread == 0 {
        crate::teb::thread_id()
    } else {
        thread
    };
    let handles = context_handles(tid);
    if handles.is_empty()
        && tid != u32::MAX
        && tid != crate::teb::thread_id()
        && crate::thread::find_by_tid(tid).is_none()
    {
        crate::teb::set_last_error(1444); // ERROR_INVALID_THREAD_ID
        return FALSE;
    }
    for himc in handles {
        if crate::call_guest8(callback, himc as u64, param as u64, 0, 0, 0, 0, 0, 0) as BOOL
            == FALSE
        {
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn ImmGetContext(hwnd: HWND) -> usize {
    if !super::win32u::imm463::is_imm_enabled() {
        return 0;
    }
    let Some(window) = window::get(hwnd as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    };
    let mut st = crate::thread::defer_lock(state());
    if st.disabled_all || st.disabled_tids.contains(&window.tid) {
        return 0;
    }
    let Some(himc) = st.current_for(&window) else {
        return 0;
    };
    let Some(ctx) = st.contexts.get_mut(&himc) else {
        return 0;
    };
    ctx.ref_count = ctx.ref_count.saturating_add(1);
    drop(st);
    if window.tid == crate::teb::thread_id()
        && crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409
        && (!driver::ensure(himc) || window_input_context(hwnd) != himc)
    {
        ImmReleaseContext(hwnd, himc);
        return 0;
    }
    himc
}

pub unsafe extern "win64" fn ImmReleaseContext(_hwnd: HWND, himc: usize) -> BOOL {
    let mut st = crate::thread::defer_lock(state());
    if let Some(ctx) = st.contexts.get_mut(&himc) {
        ctx.ref_count = ctx.ref_count.saturating_sub(1);
        TRUE
    } else {
        FALSE
    }
}

/// Low-level association only. NtUserAssociateInputContext returns the
/// focus-change indication to its caller. IMM32 additionally sends the
/// activation notifications after the state lock has been released.
pub(super) fn associate_context(hwnd: HWND, himc: usize, flags: u32) -> Option<(usize, usize)> {
    if !matches!(flags, 0 | IACE_DEFAULT | IACE_IGNORENOCONTEXT) {
        return None;
    }
    let key = hwnd as usize;
    let Some(window) = window::get(key) else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return None;
    };
    if !super::win32u::imm463::require_imm() {
        return None;
    }
    let tid = crate::teb::thread_id();
    let owner = window.tid;
    if (himc != 0 || flags == IACE_DEFAULT) && owner != tid {
        return None;
    }
    let (previous, next) = {
        let mut st = crate::thread::defer_lock(state());
        if flags != IACE_DEFAULT && himc != 0 {
            lookup(&st, himc, true)?;
        }
        st.retire_closed_windows();
        let previous = st.current_for(&window)?;
        if flags == IACE_IGNORENOCONTEXT && previous == 0 {
            return Some((0, 0));
        }
        let next = if flags == IACE_DEFAULT {
            let default = st.default_for(owner)?;
            st.window_himc.remove(&key);
            default
        } else {
            st.window_himc
                .insert(key, (std::sync::Arc::downgrade(&window), himc));
            himc
        };
        if previous != next {
            if let Some(ctx) = st.contexts.get_mut(&previous) {
                ctx.selection.cancel_key(key);
            }
        }
        (previous, next)
    };
    Some((previous, next))
}

unsafe fn associate(hwnd: HWND, himc: usize, flags: u32) -> Option<usize> {
    let (previous, next) = associate_context(hwnd, himc, flags)?;
    if previous != next && crate::user32::input::GetFocus() == hwnd {
        ImmSetActiveContext(hwnd, previous, FALSE);
        ImmSetActiveContext(hwnd, next, TRUE);
    }
    Some(previous)
}

pub unsafe extern "win64" fn ImmAssociateContext(hwnd: HWND, himc: usize) -> usize {
    associate(hwnd, himc, 0).unwrap_or(0)
}

pub unsafe extern "win64" fn ImmAssociateContextEx(hwnd: HWND, himc: usize, flags: u32) -> BOOL {
    if flags != IACE_CHILDREN {
        return associate(hwnd, himc, flags).is_some() as BOOL;
    }
    let Some(parent) = window::get(hwnd as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if himc != 0 {
        let st = crate::thread::defer_lock(state());
        if parent.tid != crate::teb::thread_id() || lookup(&st, himc, true).is_none() {
            return FALSE;
        }
    }
    // IACE_CHILDREN affects only existing descendants on the parent's
    // thread. Snapshot the tree before any focus notification can reenter.
    let mut children = Vec::new();
    let mut visited = HashSet::from([parent.hwnd]);
    let mut pending = vec![parent.hwnd];
    while let Some(key) = pending.pop() {
        for child in window::children_of(key) {
            if visited.insert(child) {
                pending.push(child);
                if window::get(child).is_some_and(|w| w.tid == parent.tid) {
                    children.push(child);
                }
            }
        }
    }
    for child in children {
        if window::exists(child) && associate(child as HWND, himc, 0).is_none() {
            return FALSE;
        }
    }
    TRUE
}

pub(super) fn create_input_context(client_ptr: usize) -> usize {
    let owner = crate::teb::thread_id();
    let mut st = crate::thread::defer_lock(state());
    st.retire_closed_windows();
    st.allocate(owner, client_ptr).unwrap_or(0)
}

pub unsafe extern "win64" fn ImmCreateContext() -> usize {
    if !super::win32u::imm463::is_imm_enabled() {
        return 0;
    }
    let himc = create_input_context(0);
    if himc != 0 && crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409
        && !driver::ensure(himc)
    {
        destroy_input_context(himc, false);
        return 0;
    }
    himc
}

pub unsafe extern "win64" fn ImmDestroyContext(himc: usize) -> BOOL {
    if !super::win32u::imm463::is_imm_enabled() {
        return FALSE;
    }
    destroy_input_context(himc, false)
}

pub(super) fn destroy_input_context(himc: usize, protect_locked: bool) -> BOOL {
    let can_destroy = |st: &ImmState| {
        lookup(st, himc, true).is_some_and(|ctx| {
            !ctx.selection.switching && (!protect_locked || ctx.locks.get() == 0)
                && !st.default_himc.values().any(|&h| h == himc)
        })
    };
    let mut st = crate::thread::defer_lock(state());
    if !can_destroy(&st) { return FALSE; }
    if st.contexts[&himc].selection.external() {
        drop(st);
        if !unsafe { driver::unselect(himc) } { return FALSE; }
        st = crate::thread::defer_lock(state());
        if !can_destroy(&st) { return FALSE; }
    }
    if let Some(ctx) = st.contexts.remove(&himc) {
        client115::on_context_destroy(himc, &ctx.input);
    }
    st.window_himc.retain(|_, (_, v)| *v != himc);
    TRUE
}

// Notify the selected IME before delivering the matching WM_IME_NOTIFY.
// The first and last DWORDs of its private HIMCC are driver-owned and
// cannot be interpreted as the fallback IME's composition flags.
unsafe fn context_updated(himc: usize, old: u32, command: u32) {
    if crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409 {
        driver::notify_selected(himc, 3, old, command); // NI_CONTEXTUPDATED
    }
}

unsafe fn notify(hwnd: usize, command: usize, param: isize) {
    if hwnd != 0 {
        message::SendMessageW(hwnd as HWND, WM_IME_NOTIFY, command, param);
    }
}

pub unsafe extern "win64" fn ImmSetCompositionWindow(himc: usize, form: *const u8) -> BOOL {
    let Some(Some(hwnd)) = update_input(himc, |input| {
        if !blocks::accessible(form, 28, false) {
            return None;
        }
        input.comp_form = form.cast::<[u8; 28]>().read_unaligned();
        input.init |= INIT_COMPFORM;
        Some(input.hwnd)
    }) else {
        return FALSE;
    };
    context_updated(himc, 0, 0x0c);
    notify(hwnd, 0x0b, 0); // IMN_SETCOMPOSITIONWINDOW
    TRUE
}

pub unsafe extern "win64" fn ImmGetCompositionWindow(himc: usize, form: *mut u8) -> BOOL {
    if !blocks::accessible(form, 28, true) {
        return FALSE;
    }
    read_input(himc, |input| {
        if input.init & INIT_COMPFORM == 0 {
            return FALSE;
        }
        form.cast::<[u8; 28]>().write_unaligned(input.comp_form);
        TRUE
    })
    .unwrap_or(FALSE)
}

pub unsafe extern "win64" fn ImmSetCandidateWindow(himc: usize, form: *const u8) -> BOOL {
    if !blocks::accessible(form, 32, false) {
        return FALSE;
    }
    let index = form.cast::<u32>().read_unaligned() as usize;
    if index >= 4 {
        return FALSE;
    }
    let Some(hwnd) = update_input(himc, |input| {
        input.candidates[index] = form.cast::<[u8; 32]>().read_unaligned();
        input.hwnd
    }) else {
        return FALSE;
    };
    context_updated(himc, 0, 0x08);
    notify(hwnd, 0x09, 1 << index); // IMN_SETCANDIDATEPOS
    TRUE
}

pub unsafe extern "win64" fn ImmGetCandidateWindow(himc: usize, idx: u32, form: *mut u8) -> BOOL {
    if idx >= 4 || !blocks::accessible(form, 32, true) {
        return FALSE;
    }
    read_input(himc, |input| {
        let candidate = input.candidates[idx as usize];
        if candidate[..4] == u32::MAX.to_le_bytes() {
            return FALSE;
        }
        form.cast::<[u8; 32]>().write_unaligned(candidate);
        TRUE
    })
    .unwrap_or(FALSE)
}

pub unsafe extern "win64" fn ImmSetStatusWindowPos(himc: usize, pos: *const POINT) -> BOOL {
    if !blocks::accessible(pos.cast(), std::mem::size_of::<POINT>(), false) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(hwnd) = update_input(himc, |input| {
        input.status_pos = pos.read_unaligned();
        input.init |= INIT_STATUSWNDPOS;
        input.hwnd
    }) else {
        return FALSE;
    };
    context_updated(himc, 0, 0x10);
    notify(hwnd, 0x0c, 0); // IMN_SETSTATUSWINDOWPOS
    TRUE
}

pub unsafe extern "win64" fn ImmGetStatusWindowPos(himc: usize, pos: *mut POINT) -> BOOL {
    if !blocks::accessible(pos.cast(), std::mem::size_of::<POINT>(), true) {
        return FALSE;
    }
    read_input(himc, |input| {
        if input.init & INIT_STATUSWNDPOS == 0 {
            return FALSE;
        }
        pos.write_unaligned(input.status_pos);
        TRUE
    })
    .unwrap_or(FALSE)
}

unsafe fn set_font(himc: usize, font: *const u8, wide: bool) -> BOOL {
    if !blocks::accessible(font, if wide { 92 } else { 60 }, false) {
        return FALSE;
    }
    let Some(hwnd) = update_input(himc, |input| {
        input.font = if wide {
            font.cast::<[u8; 92]>().read_unaligned()
        } else {
            layout::font_to_wide(font.cast::<[u8; 60]>().read_unaligned())
        };
        input.init |= INIT_LOGFONT;
        input.hwnd
    }) else {
        return FALSE;
    };
    context_updated(himc, 0, 0x0a);
    notify(hwnd, 0x0a, 0); // IMN_SETCOMPOSITIONFONT
    TRUE
}

pub unsafe extern "win64" fn ImmSetCompositionFontW(himc: usize, lf: *const u8) -> BOOL {
    set_font(himc, lf, true)
}

pub unsafe extern "win64" fn ImmSetCompositionFontA(himc: usize, lf: *const u8) -> BOOL {
    set_font(himc, lf, false)
}

unsafe fn get_font(himc: usize, font: *mut u8, wide: bool) -> BOOL {
    if !blocks::accessible(font, if wide { 92 } else { 60 }, true) {
        return FALSE;
    }
    read_input(himc, |input| {
        if input.init & INIT_LOGFONT == 0 {
            return FALSE;
        }
        if wide {
            font.cast::<[u8; 92]>().write_unaligned(input.font);
        } else {
            font.cast::<[u8; 60]>()
                .write_unaligned(layout::font_to_ansi(&input.font));
        }
        TRUE
    })
    .unwrap_or(FALSE)
}

pub unsafe extern "win64" fn ImmGetCompositionFontW(himc: usize, lf: *mut u8) -> BOOL {
    get_font(himc, lf, true)
}

pub unsafe extern "win64" fn ImmGetCompositionFontA(himc: usize, lf: *mut u8) -> BOOL {
    get_font(himc, lf, false)
}

pub unsafe extern "win64" fn ImmGetOpenStatus(himc: usize) -> BOOL {
    read_input(himc, |input| input.open).unwrap_or(FALSE)
}

pub unsafe extern "win64" fn ImmSetOpenStatus(himc: usize, open: BOOL) -> BOOL {
    let Some((hwnd, old)) = update_input(himc, |input| {
        let old = std::mem::replace(&mut input.open, open);
        (input.hwnd, old)
    }) else {
        return FALSE;
    };
    if old != open {
        if crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409 {
            context_updated(himc, 0, 0x06);
        } else if open == FALSE {
            composition::complete(himc, false);
        }
        notify(hwnd, 0x08, 0); // IMN_SETOPENSTATUS
    }
    TRUE
}

pub unsafe extern "win64" fn ImmGetConversionStatus(
    himc: usize,
    conv: *mut u32,
    sent: *mut u32,
) -> BOOL {
    read_input(himc, |input| {
        if (!conv.is_null() && !blocks::accessible(conv.cast(), 4, true))
            || (!sent.is_null() && !blocks::accessible(sent.cast(), 4, true))
        {
            return FALSE;
        }
        if !conv.is_null() {
            conv.write_unaligned(input.conversion);
        }
        if !sent.is_null() {
            sent.write_unaligned(input.sentence);
        }
        TRUE
    })
    .unwrap_or(FALSE)
}

pub unsafe extern "win64" fn ImmSetConversionStatus(himc: usize, conv: u32, sent: u32) -> BOOL {
    let Some((hwnd, old_conv)) = update_input(himc, |input| {
        (input.hwnd, std::mem::replace(&mut input.conversion, conv))
    }) else {
        return FALSE;
    };
    if old_conv != conv {
        context_updated(himc, old_conv, 0x02);
        notify(hwnd, 0x06, 0); // IMN_SETCONVERSIONMODE
    }
    // Either callback may have changed or destroyed this input context.
    let Some((hwnd, old_sent)) = update_input(himc, |input| {
        (input.hwnd, std::mem::replace(&mut input.sentence, sent))
    }) else {
        return FALSE;
    };
    if old_sent != sent {
        context_updated(himc, old_sent, 0x04);
        notify(hwnd, 0x07, 0); // IMN_SETSENTENCEMODE
    }
    TRUE
}

pub unsafe extern "win64" fn ImmGetDefaultIMEWnd(hwnd: HWND) -> HWND {
    legacy::default_window(hwnd)
}

pub unsafe extern "win64" fn ImmGetDescriptionW(hkl: usize, buf: *mut u16, len: u32) -> u32 {
    layout::query(hkl, "Layout Text", buf.cast(), len, true)
}

pub unsafe extern "win64" fn ImmGetDescriptionA(hkl: usize, buf: *mut u8, len: u32) -> u32 {
    layout::query(hkl, "Layout Text", buf, len, false)
}

pub unsafe extern "win64" fn ImmGetIMEFileNameW(hkl: usize, buf: *mut u16, len: u32) -> u32 {
    if let Some(written) = compat314::protected_code_ime_file_name_w(hkl, buf, len) {
        return written;
    }
    layout::query(hkl, "Ime File", buf.cast(), len, true)
}

pub unsafe extern "win64" fn ImmGetIMEFileNameA(hkl: usize, buf: *mut u8, len: u32) -> u32 {
    if let Some(written) = compat314::protected_code_ime_file_name_a(hkl, buf, len) {
        return written;
    }
    layout::query(hkl, "Ime File", buf, len, false)
}

pub unsafe extern "win64" fn ImmIsIME(hkl: usize) -> BOOL {
    if layout::value(hkl, "Ime File").is_some_and(|name| !name.is_empty()) {
        return TRUE;
    }
    compat314::protected_code_is_ime(hkl) as BOOL
}

pub unsafe extern "win64" fn ImmGetProperty(hkl: usize, index: u32) -> u32 {
    if let Some(value) = driver::property(hkl, index) {
        return value;
    }
    if hkl != 0x0409_0409 {
        return 0;
    }
    // Wine's Unicode fallback IME (ime.c, ImeInquire). These describe the
    // context's modes. No external layout module or interactive UI is loaded.
    match index {
        0xffff_fffc => 0x0004_0000, // IGP_GETIMEVERSION: IMEVER_0400
        0x04 => 0x0009_0000,        // IGP_PROPERTY: UNICODE | AT_CARET
        0x08 => 0x0009,             // IGP_CONVERSION: NATIVE | FULLSHAPE
        0x0c => 0x0004,             // IGP_SENTENCE: AUTOMATIC
        0x18 => 1,                  // IGP_SELECT: SELECT_CAP_CONVERSION
        _ => 0,
    }
}

pub unsafe extern "win64" fn ImmGetCandidateListW(
    himc: usize,
    index: u32,
    buf: *mut u8,
    buf_len: u32,
) -> u32 {
    blocks::candidate_list(himc, index, buf, buf_len, true)
}

pub unsafe extern "win64" fn ImmGetCandidateListA(
    himc: usize,
    index: u32,
    buf: *mut u8,
    buf_len: u32,
) -> u32 {
    blocks::candidate_list(himc, index, buf, buf_len, false)
}

pub unsafe extern "win64" fn ImmGetCandidateListCountW(himc: usize, list_count: *mut u32) -> u32 {
    blocks::candidate_count(himc, list_count, true)
}

pub unsafe extern "win64" fn ImmGetCandidateListCountA(himc: usize, list_count: *mut u32) -> u32 {
    blocks::candidate_count(himc, list_count, false)
}

pub unsafe extern "win64" fn ImmGetGuideLineA(
    himc: usize,
    index: u32,
    buf: *mut u8,
    buf_len: u32,
) -> u32 {
    blocks::guideline(himc, index, buf, buf_len, false)
}

pub unsafe extern "win64" fn ImmGetGuideLineW(
    himc: usize,
    index: u32,
    buf: *mut u16,
    buf_len: u32,
) -> u32 {
    blocks::guideline(himc, index, buf.cast(), buf_len, true)
}

pub unsafe extern "win64" fn ImmGetCompositionStringW(
    himc: usize,
    index: u32,
    buf: *mut u8,
    buf_len: u32,
) -> i32 {
    composition::get(himc, index, buf, buf_len, true)
}

pub unsafe extern "win64" fn ImmGetCompositionStringA(
    himc: usize,
    index: u32,
    buf: *mut u8,
    buf_len: u32,
) -> i32 {
    composition::get(himc, index, buf, buf_len, false)
}

pub unsafe extern "win64" fn ImmSetCompositionStringW(
    himc: usize,
    index: u32,
    comp: *const u8,
    comp_len: u32,
    read: *const u8,
    read_len: u32,
) -> BOOL {
    if crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409 {
        return driver::set_composition(himc, index, comp, comp_len, read, read_len, true);
    }
    composition::set(himc, index, comp, comp_len, read, read_len, true)
}

pub unsafe extern "win64" fn ImmSetCompositionStringA(
    himc: usize,
    index: u32,
    comp: *const u8,
    comp_len: u32,
    read: *const u8,
    read_len: u32,
) -> BOOL {
    if crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409 {
        return driver::set_composition(himc, index, comp, comp_len, read, read_len, false);
    }
    composition::set(himc, index, comp, comp_len, read, read_len, false)
}

pub unsafe extern "win64" fn ImmNotifyIME(
    himc: usize,
    action: u32,
    index: u32,
    value: u32,
) -> BOOL {
    if crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409 {
        return driver::notify_selected(himc, action, index, value);
    }
    match (action, index) {
        (NI_COMPOSITIONSTR, CPS_COMPLETE) => composition::complete(himc, false),
        (NI_COMPOSITIONSTR, CPS_CANCEL) => composition::complete(himc, true),
        _ => FALSE,
    }
}

/// Prepare the current thread's default IMC before WM_CREATE, so a
/// subsequent enumeration sees the context even before ImmGetContext.
pub(crate) fn initialize_window_context() {
    legacy::top_level_created();
    let tid = crate::teb::thread_id();
    // Initializing the movable blocks uses GlobalUnlock, which clears
    // last error. Do not leak that internal state into CreateWindowEx.
    let last = crate::teb::last_error();
    {
        let mut st = crate::thread::defer_lock(state());
        if !st.disabled_all && !st.disabled_tids.contains(&tid) {
            let _ = st.default_for(tid);
        }
    }
    crate::teb::set_last_error(last);
}

pub unsafe extern "win64" fn ImmDisableIME(tid: u32) -> BOOL {
    if !super::win32u::imm463::require_imm() {
        return FALSE;
    }
    let current = crate::teb::thread_id();
    let mut st = crate::thread::defer_lock(state());
    if tid == u32::MAX {
        st.disabled_all = true;
    } else if tid == 0 || tid == current {
        st.disabled_tids.insert(current);
    } else {
        return FALSE;
    }
    TRUE
}

// WINNLSEnableIME is a temporary keyboard and UI gate. Unlike
// ImmAssociateContext(hwnd, NULL), programmatic control of the context and
// its composition must remain available, including through ImmGetContext.
fn legacy_paused(hwnd: HWND) -> bool {
    crate::thread::defer_lock(state()).paused_windows.get(&(hwnd as usize))
        .is_some_and(|w| w.strong_count() != 0)
}

pub(crate) unsafe fn legacy_enabled(hwnd: HWND, request: Option<bool>) -> BOOL {
    let Some(window) = window::get(hwnd as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if request.is_some() && window.tid != crate::teb::thread_id() {
        crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let (himc, old, active) = {
        let mut st = crate::thread::defer_lock(state());
        if st.disabled_all || st.disabled_tids.contains(&window.tid) {
            return FALSE;
        }
        st.retire_closed_windows();
        let Some(himc) = st.current_for(&window) else { return FALSE };
        let Some(ctx) = st.contexts.get(&himc) else { return FALSE };
        let active = ctx.active_window.get() == window.hwnd;
        let old = !st.paused_windows.contains_key(&window.hwnd);
        let Some(enabled) = request.filter(|v| *v != old) else {
            return old as BOOL;
        };
        if enabled {
            st.paused_windows.remove(&window.hwnd);
        } else {
            if let Some(ctx) = st.contexts.get_mut(&himc) {
                ctx.selection.cancel_key(window.hwnd);
            }
            st.paused_windows.insert(window.hwnd, std::sync::Arc::downgrade(&window));
        }
        (himc, old, active)
    };
    // A driver may synchronously inspect or change this window. Publish
    // the new state before dispatching, with neither object table locked.
    if active && crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409
        && driver::active(himc, (!old) as BOOL) == FALSE
    {
        log::warn!("WINNLSEnableIME: selected IME rejected the UI visibility update");
    }
    old as BOOL
}

pub unsafe extern "win64" fn ImmGetVirtualKey(hwnd: HWND) -> u32 {
    driver::virtual_key(hwnd)
}

unsafe fn ui_message(hwnd: HWND, msg: u32, wp: usize, lp: isize, wide: bool) -> BOOL {
    if !matches!(
        msg,
        0x10d..=0x10f | WM_IME_SETCONTEXT | WM_IME_NOTIFY | 0x284 | 0x285 | 0x287
    ) {
        return FALSE;
    }
    if !hwnd.is_null() {
        if wide {
            message::SendMessageW(hwnd, msg, wp, lp);
        } else {
            message::SendMessageA(hwnd, msg, wp, lp);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn ImmIsUIMessageW(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> BOOL {
    ui_message(hwnd, msg, wp, lp, true)
}

pub unsafe extern "win64" fn ImmIsUIMessageA(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> BOOL {
    ui_message(hwnd, msg, wp, lp, false)
}

pub unsafe extern "win64" fn ImmSetActiveContext(hwnd: HWND, himc: usize, activate: BOOL) -> BOOL {
    let paused = legacy_paused(hwnd);
    let external = crate::user32::input::GetKeyboardLayout(0) != 0x0409_0409;
    if himc != 0 {
        if external && !driver::ensure(himc) {
            return FALSE;
        }
        let Some(cancel) = update_input(himc, |input| {
            if activate != FALSE {
                input.hwnd = hwnd as usize;
                false
            } else {
                !external && composition::active(input)
            }
        }) else {
            return FALSE;
        };
        // The fallback ImeSetActiveContext ends the current composition
        // before the target receives WM_IME_SETCONTEXT on deactivation.
        if external {
            if !paused && driver::active(himc, activate) == FALSE {
                return FALSE;
            }
        } else if cancel && composition::complete(himc, true) == FALSE {
            return FALSE;
        }
        let st = crate::thread::defer_lock(state());
        let Some(ctx) = lookup(&st, himc, true) else { return FALSE };
        if activate != FALSE {
            ctx.active_window.set(hwnd as usize);
        } else if ctx.active_window.get() == hwnd as usize {
            ctx.active_window.set(0);
        }
    }
    if crate::user32::window::IsWindow(hwnd) != FALSE {
        let ui = if paused { 0 } else { 0xc000_000f };
        message::SendMessageW(hwnd, WM_IME_SETCONTEXT, activate as usize, ui);
    }
    crate::teb::set_last_error(0);
    TRUE
}

unsafe fn request_message(himc: usize, wp: usize, lp: isize, wide: bool) -> isize {
    let hwnd = {
        let st = crate::thread::defer_lock(state());
        let Some(ctx) = lookup(&st, himc, true) else {
            return 0;
        };
        // IMR_COMPOSITIONWINDOW through IMR_DOCUMENTFEED.
        if !(1..=7).contains(&wp) {
            return 0;
        }
        ptr::addr_of!((*ctx.input.get()).hwnd).read_unaligned() as HWND
    };
    if hwnd.is_null() {
        return 0;
    }
    if wide {
        message::SendMessageW(hwnd, WM_IME_REQUEST, wp, lp)
    } else {
        message::SendMessageA(hwnd, WM_IME_REQUEST, wp, lp)
    }
}

pub unsafe extern "win64" fn ImmRequestMessageW(himc: usize, wp: usize, lp: isize) -> isize {
    request_message(himc, wp, lp, true)
}

pub unsafe extern "win64" fn ImmRequestMessageA(himc: usize, wp: usize, lp: isize) -> isize {
    request_message(himc, wp, lp, false)
}

pub unsafe extern "win64" fn ImmGenerateMessage(himc: usize) -> BOOL {
    loop {
        // Remove only the head, then reacquire the context after dispatch.
        // A window procedure may append messages or destroy its context.
        let result = update_input(himc, |input| {
            if input.message_count == 0 {
                return Ok(None);
            }
            if input.hwnd == 0 {
                return Err(());
            }
            let message = blocks::pop_message(input).ok_or(())?;
            Ok(Some((input.hwnd, message)))
        });
        match result {
            Some(Ok(Some((hwnd, (msg, wp, lp))))) => {
                message::SendMessageW(hwnd as HWND, msg, wp, lp);
            }
            Some(Ok(None)) => return TRUE,
            _ => return FALSE,
        }
    }
}

#[cfg(test)]
mod tests;
