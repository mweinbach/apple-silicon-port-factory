//! Verified guest-local DirectComposition HWND target, HWND bitmap, and window
//! redirection info syscalls for `win32u.dll` (`win32u::target86`).
//!
//! # Implemented exports (5 `win32u.dll` syscalls)
//! - `NtUserCreateDCompositionHwndTarget(hwnd: HWND, target_type: u32, out_target_handle: *mut HANDLE) -> BOOL`
//! - `NtUserDestroyDCompositionHwndTarget(hwnd: HWND, target_type: u32) -> BOOL`
//! - `NtUserGetDCompositionHwndBitmap(hwnd: HWND, out_bitmap_handle: *mut HANDLE) -> BOOL`
//! - `NtUserHwndQueryRedirectionInfo(hwnd: HWND, info_class: u32, out_buffer: *mut u8, inout_size: *mut u32) -> BOOL`
//! - `NtUserHwndSetRedirectionInfo(hwnd: HWND, info_class: u32, in_buffer: *const u8, in_size: u32) -> BOOL`
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! - Retail x64 `win32kfull.sys` (`10.0.26100.863`, ImageBase `0x1c0000000`):
//!   - `NtUserCreateDCompositionHwndTarget` (`0x1fdb60..0x1fdcf8`, precheck
//!     `0x1fdd00..0x1fdde4`, slot probe `0x1fdee0..0x1fdf42`, attach
//!     `0x1fddec..0x1fdeda`, target prop `0x1fdf48..0x1fe067`):
//!     - 3 arguments `(HWND, ULONG target_type, PHANDLE out_target_handle) -> BOOL`.
//!     - Rejects null `out_target_handle` and `target_type >= 3` with
//!       `STATUS_INVALID_PARAMETER` (`0xC000000D`).
//!     - Validates live window via `ValidateHwnd`, rejects desktop (`FNID 0x29d`)
//!       and message-only (`FNID 0x29f`) windows with `STATUS_INVALID_PARAMETER`,
//!       and rejects duplicate target slots (`0`, `1`, `2`) with
//!       `DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED` (`0x803E0006`).
//!     - Creates a `SharedSystemVisual` composition object (`win32kbase.sys`
//!       `CreateSharedSystemVisualObject` `0x16f330`), attaches it to
//!       `CHwndTargetProp` (`win32kbase.sys` `SetSystemVisual` `0x15ac70`),
//!       marks window DComp bit (`0x4` for slot `0`, `0x8` for slot `1`), opens
//!       a `COMPOSITIONOBJECT_READ` (`0x1`) handle, and copies out 8 bytes with
//!       full rollback on fault. Failures call `SetLastNtError(status, 0)`
//!       (`0x12fe38`, writing `TEB.LastStatusValue` without clobbering
//!       `TEB.LastErrorValue`).
//!   - `NtUserDestroyDCompositionHwndTarget` (`0x12f770..0x12f7d3`, inner
//!     `0x12f7dc..0x12f8c4`, remove `0x12f6b8..0x12f75d`):
//!     - 2 arguments `(HWND, ULONG target_type) -> BOOL`.
//!     - Rejects `target_type >= 3` with `STATUS_INVALID_PARAMETER`, invalid /
//!       desktop / message-only HWNDs with `STATUS_UNSUCCESSFUL` (`0xC0000001`),
//!       and empty slots (`win32kbase.sys` `CHwndTargetProp::ClearSystemVisual`
//!       `0x156d50` returning `0`) with `STATUS_NOT_FOUND` (`0xC0000225`).
//!     - Failures call `SetLastNtError(status, 1)` (setting both
//!       `TEB.LastStatusValue` and `TEB.LastErrorValue`).
//!   - `NtUserGetDCompositionHwndBitmap` (`0x261da0..0x261e8f`, inner
//!     `0x261e98..0x261f69`, core `0x197804..0x1978d8`, init
//!     `0x253cb4..0x253d5f`):
//!     - 2 arguments `(HWND, PHANDLE out_bitmap_handle) -> BOOL`.
//!     - Rejects null `out_bitmap_handle`, invalid/destroying HWNDs
//!       (`ValidateHwnd` -> `ERROR_INVALID_WINDOW_HANDLE`), and desktop /
//!       message-only windows without calling `SetLastNtError`.
//!     - Lazily creates one per-window `SharedSystemVisualBitmapObject`
//!       (`win32kbase.sys` `0x239010`), caches it on the window, and opens a
//!       fresh handle on each call.
//!   - `NtUserHwndQueryRedirectionInfo` (`0x12f960..0x12fe2f`, class 0/2
//!     `0x12ffc0..0x1303f4`, exclusion `0x1303f4..0x1304ed`, flags
//!     `0x1304f4..0x130570`, class 1 `0x31276c..0x3128be`, class 3 gate
//!     `0xbb520..0xbb545`):
//!     - 4 arguments `(HWND, ULONG info_class, PVOID out_buf, PULONG inout_size) -> BOOL`.
//!     - Resolves the nearest `WS_EX_LAYERED` or DWM-redirected top-level
//!       ancestor (excluding desktop and message-only windows); rejects
//!       `WS_EX_NOREDIRECTIONBITMAP` (`0x00200000`) with
//!       `STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED` (`0xC01E000B`).
//!     - Class `0` (`0x20` bytes; backs `user32!DwmGetDxSharedSurface`
//!       `0x4edf0`): validates input `flags & !0x4 == 0`, returns
//!       `{format=87, flags, update_id (bit 63 if flags&2), adapter_luid, shared_handle=0}`
//!       for realized GDI window DIBs, or `STATUS_NOT_IMPLEMENTED` (`0xC0000002`)
//!       when no DIB is realized.
//!     - Class `1` (`0x10` bytes; backs `user32!DwmGetRedirSurfaceUpdateId`
//!       `0x8d680`): returns `{update_id (bit 63 if flags&2), revision}` for
//!       realized window DIBs, or `0xC01E000B` when unrealized.
//!     - Class `2` (`0x04` bytes; backs `user32!DwmGetRedirSurfacePresentFlags`
//!       `0x8d630`): returns stored `present_flags` (`u32`) for realized window
//!       DIBs, or succeeds with `1` when `0xC0000002` (no realized DIB).
//!     - Class `3`: DWM-only (`IsProcessDwm` -> `STATUS_ACCESS_DENIED` `0xC0000022`).
//!     - Other classes: `STATUS_INVALID_INFO_CLASS` (`0xC0000003`); short
//!       buffers: `STATUS_INVALID_BUFFER_SIZE` (`0xC0000206`).
//!   - `NtUserHwndSetRedirectionInfo` (`0x2a17c0..0x2a190a`, class 2
//!     `0x312ba8..0x312c7e`, `GetStyleWindow` `0x5b130..0x5b186`; backs
//!     `user32!DwmSetRedirSurfacePresentFlags` `0x8d710`):
//!     - 4 arguments `(HWND, ULONG info_class, PCVOID in_buf, ULONG in_size) -> BOOL`.
//!     - Accepts only `info_class == 2` with `in_size >= 4`, validates non-null
//!       readable guest input and non-`WS_EX_NOREDIRECTIONBITMAP` redirected
//!       window, and stores `present_flags: u32`.
//! - Retail x64 `dcomp.dll` (`10.0.17763.592`) `0x5f062..0x5f087`, `0x5efb5..0x5efc7`,
//!   and failure path `0x93eb5` (`ntdll!RtlGetLastNtStatus`) confirm the
//!   `CreateDCompositionHwndTarget` / `DestroyDCompositionHwndTarget` contract.
//!
//! # Documented limits
//! - Strictly single-process, guest-local state: no external `dwm.exe` process
//!   or host window-manager compositor is modified. `NtUserHwndQueryRedirectionInfo`
//!   class `3` (`IsProcessDwm`) therefore returns `STATUS_ACCESS_DENIED`.
//! - Virtual guest windows are backed by 32-bpp BGRA GDI DIBs (`DXGI_FORMAT_B8G8R8A8_UNORM`
//!   = `87`), not GPU-shared DirectX swapchain handles; class `0` reports
//!   `shared_handle = 0` rather than fabricating a non-openable DX handle.

use crate::user32::monitor::ccd_adapter_luid as expected_adapter_luid;
use crate::handles::{self, KObject};
use crate::kernel32::memory;
use crate::misc::{dwmapi, gdi32};
use crate::ntdll::{
    RtlNtStatusToDosError, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION,
    STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER, STATUS_NOT_IMPLEMENTED,
    STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::types::{BOOL, FALSE, HANDLE, HWND, NTSTATUS, S_OK, TRUE};
use crate::user32::{e, window, ws};
use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const HWND_TARGET_SLOT_COUNT: usize = 3;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
const OBJ_BITMAP: u32 = 7;

const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;

const REDIR_CLASS_DX_SHARED_SURFACE: u32 = 0;
const REDIR_CLASS_UPDATE_ID: u32 = 1;
const REDIR_CLASS_PRESENT_FLAGS: u32 = 2;
const REDIR_CLASS_DWM_PRIVATE: u32 = 3;

const REDIR_CLASS0_SIZE: usize = 0x20;
const REDIR_CLASS1_SIZE: usize = 0x10;
const REDIR_CLASS2_SIZE: usize = 0x04;
const REDIR_INPUT_FLAG_SYNC_LUID: u32 = 0x4;
const REDIR_PRESENT_FLAG_HIGH_BIT: u32 = 0x2;
const REDIR_PRESENT_FLAG_NO_SURFACE: u32 = 0x1;

const STATUS_INVALID_BUFFER_SIZE: NTSTATUS = 0xC000_0206u32 as i32;
const STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225u32 as i32;
const STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED: NTSTATUS = 0xC01E_000Bu32 as i32;
const DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED: NTSTATUS = 0x803E_0006u32 as i32;

static NEXT_COMP_OBJECT_ID: AtomicU64 = AtomicU64::new(1);

struct DCompositionHwndTargetObject {
    id: u64,
    hwnd: usize,
    target_type: u32,
}

impl KObject for DCompositionHwndTargetObject {
    fn type_name(&self) -> &'static str {
        "DCompositionHwndTarget"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct DCompositionHwndBitmapObject {
    id: u64,
    hwnd: usize,
    dib_bitmap: AtomicUsize,
}

impl KObject for DCompositionHwndBitmapObject {
    fn type_name(&self) -> &'static str {
        "DCompositionHwndBitmap"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct WindowTargetState {
    window: Weak<window::Window>,
    slots: [Option<Arc<DCompositionHwndTargetObject>>; HWND_TARGET_SLOT_COUNT],
    dcomp_flags: u32,
    bitmap: Option<Arc<DCompositionHwndBitmapObject>>,
    redir_present_flags: u32,
    redir_has_flags: bool,
    redir_update_id: u64,
    redir_revision: u64,
    redir_dib_hbm: usize,
    redir_dib_size: (i32, i32),
}

impl WindowTargetState {
    fn new(win: &Arc<window::Window>) -> Self {
        Self {
            window: Arc::downgrade(win),
            slots: [None, None, None],
            dcomp_flags: 0,
            bitmap: None,
            redir_present_flags: 0,
            redir_has_flags: false,
            redir_update_id: 0,
            redir_revision: 0,
            redir_dib_hbm: 0,
            redir_dib_size: (0, 0),
        }
    }

    fn matches(&self, win: &Arc<window::Window>) -> bool {
        self.window.strong_count() > 0 && self.window.as_ptr() == Arc::as_ptr(win)
    }

    fn recompute_dcomp_flags(&mut self) {
        let mut flags = 0u32;
        if self.slots[0].is_some() {
            flags |= 0x4;
        }
        if self.slots[1].is_some() {
            flags |= 0x8;
        }
        self.dcomp_flags = flags;
    }

    fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
            && self.dcomp_flags == 0
            && self.bitmap.is_none()
            && !self.redir_has_flags
            && self.redir_update_id == 0
    }
}

static WINDOW_STATES: LazyLock<Mutex<HashMap<usize, WindowTargetState>>> =
    LazyLock::new(Default::default);

/// Retires per-window DirectComposition target, bitmap, and redirection state
/// when USER32 destroys `hwnd`.
pub(crate) fn retire_dcomp_target_window(hwnd: usize) {
    WINDOW_STATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
}

fn prune_dead(map: &mut HashMap<usize, WindowTargetState>) {
    map.retain(|&h, entry| entry.window.strong_count() > 0 && window::exists(h));
}

fn entry_for_window<'a>(
    map: &'a mut HashMap<usize, WindowTargetState>,
    win: &Arc<window::Window>,
) -> &'a mut WindowTargetState {
    let entry = map
        .entry(win.hwnd)
        .or_insert_with(|| WindowTargetState::new(win));
    if !entry.matches(win) {
        *entry = WindowTargetState::new(win);
    }
    entry
}

/// Mirrors `win32kfull.sys` `SetLastNtError` (`0x12fe38`): records `status` in
/// `TEB.LastStatusValue`, and when `set_dos_error` is true maps it via
/// `RtlNtStatusToDosError` into `TEB.LastErrorValue` (collapsing DComp facility
/// `0x3e`/`0x3f` failures to `STATUS_UNSUCCESSFUL` for DOS mapping while
/// preserving the original status in `TEB.LastStatusValue`).
fn set_last_nt_error(status: NTSTATUS, set_dos_error: bool) {
    let raw = status as u32;
    let facility = raw & 0x1fff_0000;
    let dos_status = if facility == 0x003e_0000 || facility == 0x003f_0000 {
        if status < 0 {
            STATUS_UNSUCCESSFUL
        } else {
            0
        }
    } else {
        status
    };
    if set_dos_error {
        let dos = unsafe { RtlNtStatusToDosError(dos_status) };
        teb::set_last_error(dos);
    }
    teb::set_last_status(raw);
}

enum WindowLookup {
    Valid(Arc<window::Window>),
    InvalidHandle,
    SpecialWindow,
}

fn lookup_dcomp_window(hwnd: HWND) -> WindowLookup {
    let h = hwnd as usize;
    if h == 0 {
        return WindowLookup::InvalidHandle;
    }
    if h == window::DESKTOP_HWND {
        return WindowLookup::SpecialWindow;
    }
    let Some(win) = window::get(h) else {
        return WindowLookup::InvalidHandle;
    };
    let (destroying, message_only) = {
        let d = win.data();
        (d.destroying, d.message_only)
    };
    if destroying {
        return WindowLookup::InvalidHandle;
    }
    if message_only {
        return WindowLookup::SpecialWindow;
    }
    WindowLookup::Valid(win)
}

/// Resolves the redirection target window for `win` by walking up `parent` to
/// the nearest `WS_EX_LAYERED` window or DWM-redirected top-level window,
/// rejecting desktop and message-only windows.
fn resolve_redirection_window(win: &Arc<window::Window>) -> Option<Arc<window::Window>> {
    let mut cur = Arc::clone(win);
    for _ in 0..64 {
        if cur.hwnd == window::DESKTOP_HWND {
            return None;
        }
        let (destroying, message_only, exstyle, style, parent) = {
            let d = cur.data();
            (d.destroying, d.message_only, d.exstyle, d.style, d.parent)
        };
        if destroying || message_only {
            return None;
        }
        if (exstyle & WS_EX_LAYERED) != 0 || (style & ws::CHILD) == 0 {
            return Some(cur);
        }
        if parent == 0 || parent == window::DESKTOP_HWND || parent == cur.hwnd {
            return None;
        }
        cur = window::get(parent)?;
    }
    None
}

fn dwm_is_active() -> bool {
    let mut enabled: BOOL = FALSE;
    unsafe { dwmapi::DwmIsCompositionEnabled(&mut enabled) == S_OK && enabled != FALSE }
}

/// Ensures or inspects the live 32-bpp BGRA GDI window DIB for `win`.
/// Never called while holding `WinData` or `WINDOW_STATES`.
fn ensure_window_redirection_dib(win: &Arc<window::Window>) -> Option<(usize, i32, i32)> {
    let (destroying, message_only, exstyle, rect, client) = {
        let d = win.data();
        (d.destroying, d.message_only, d.exstyle, d.rect, d.client)
    };
    if destroying || message_only || (exstyle & WS_EX_NOREDIRECTIONBITMAP) != 0 {
        return None;
    }
    let (w_px, h_px) = if client.width() > 0 && client.height() > 0 {
        (client.width(), client.height())
    } else {
        (rect.width(), rect.height())
    };
    if w_px <= 0 || h_px <= 0 {
        return None;
    }
    let saved_err = teb::last_error();
    let hdc = gdi32::window_dc(win.hwnd);
    let ok = gdi32::ensure_window_bitmap(hdc, w_px, h_px);
    let hbm = if ok {
        unsafe { gdi32::GetCurrentObject(hdc, OBJ_BITMAP) }
    } else {
        0
    };
    teb::set_last_error(saved_err);
    if !window::exists(win.hwnd) {
        gdi32::forget_window_dc(win.hwnd);
        return None;
    }
    if !ok || hbm == 0 {
        return None;
    }
    Some((hbm, w_px, h_px))
}

unsafe fn read_guest_u32(ptr: *const u32) -> Result<u32, NTSTATUS> {
    if ptr.is_null() || !memory::guest_io_accessible(ptr as usize, 4, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut buf = [0u8; 4];
    memory::read_guest_io_bytes(ptr.cast(), &mut buf).map_err(|_| STATUS_INVALID_PARAMETER)?;
    Ok(u32::from_le_bytes(buf))
}

pub unsafe extern "win64" fn NtUserCreateDCompositionHwndTarget(
    hwnd: HWND,
    target_type: u32,
    out_target_handle: *mut HANDLE,
) -> BOOL {
    if out_target_handle.is_null() || target_type >= HWND_TARGET_SLOT_COUNT as u32 {
        set_last_nt_error(STATUS_INVALID_PARAMETER, false);
        return FALSE;
    }

    let win = match lookup_dcomp_window(hwnd) {
        WindowLookup::Valid(w) => w,
        WindowLookup::InvalidHandle => {
            teb::set_last_error(e::INVALID_WINDOW_HANDLE);
            set_last_nt_error(STATUS_INVALID_PARAMETER, false);
            return FALSE;
        }
        WindowLookup::SpecialWindow => {
            set_last_nt_error(STATUS_INVALID_PARAMETER, false);
            return FALSE;
        }
    };

    let slot_idx = target_type as usize;
    let obj = {
        let mut map = WINDOW_STATES.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead(&mut map);
        let entry = entry_for_window(&mut map, &win);
        if entry.slots[slot_idx].is_some() {
            set_last_nt_error(DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED, false);
            return FALSE;
        }
        if !memory::guest_io_accessible(
            out_target_handle as usize,
            std::mem::size_of::<HANDLE>(),
            true,
        ) {
            if entry.is_empty() {
                map.remove(&win.hwnd);
            }
            set_last_nt_error(STATUS_ACCESS_VIOLATION, false);
            return FALSE;
        }
        let id = NEXT_COMP_OBJECT_ID.fetch_add(1, Ordering::Relaxed).max(1);
        let target = Arc::new(DCompositionHwndTargetObject {
            id,
            hwnd: win.hwnd,
            target_type,
        });
        entry.slots[slot_idx] = Some(Arc::clone(&target));
        entry.recompute_dcomp_flags();
        target
    };

    let handle = handles::insert(Arc::clone(&obj) as Arc<dyn KObject>);
    let write_ok = memory::write_guest_io_bytes(
        out_target_handle.cast(),
        &(handle as usize).to_le_bytes(),
    )
    .is_ok();
    if !write_ok {
        handles::close(handle);
        let mut map = WINDOW_STATES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&win.hwnd) {
            if entry.matches(&win)
                && entry.slots[slot_idx]
                    .as_ref()
                    .is_some_and(|slot| Arc::ptr_eq(slot, &obj))
            {
                entry.slots[slot_idx] = None;
                entry.recompute_dcomp_flags();
            }
            if entry.is_empty() {
                map.remove(&win.hwnd);
            }
        }
        set_last_nt_error(STATUS_ACCESS_VIOLATION, false);
        return FALSE;
    }

    TRUE
}

pub unsafe extern "win64" fn NtUserDestroyDCompositionHwndTarget(
    hwnd: HWND,
    target_type: u32,
) -> BOOL {
    if target_type >= HWND_TARGET_SLOT_COUNT as u32 {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    }

    let win = match lookup_dcomp_window(hwnd) {
        WindowLookup::Valid(w) => w,
        WindowLookup::InvalidHandle | WindowLookup::SpecialWindow => {
            set_last_nt_error(STATUS_UNSUCCESSFUL, true);
            return FALSE;
        }
    };

    let slot_idx = target_type as usize;
    let removed = {
        let mut map = WINDOW_STATES.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead(&mut map);
        let mut found = false;
        let mut remove_entry = false;
        if let Some(entry) = map.get_mut(&win.hwnd) {
            if entry.matches(&win) {
                if let Some(obj) = entry.slots[slot_idx].take() {
                    found = obj.hwnd == win.hwnd && obj.target_type == target_type && obj.id != 0;
                    entry.recompute_dcomp_flags();
                }
                remove_entry = entry.is_empty();
            } else {
                remove_entry = true;
            }
        }
        if remove_entry {
            map.remove(&win.hwnd);
        }
        found
    };

    if !removed {
        set_last_nt_error(STATUS_NOT_FOUND, true);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn NtUserGetDCompositionHwndBitmap(
    hwnd: HWND,
    out_bitmap_handle: *mut HANDLE,
) -> BOOL {
    if out_bitmap_handle.is_null() {
        return FALSE;
    }

    let win = match lookup_dcomp_window(hwnd) {
        WindowLookup::Valid(w) => w,
        WindowLookup::InvalidHandle => {
            teb::set_last_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        }
        WindowLookup::SpecialWindow => {
            return FALSE;
        }
    };

    if !memory::guest_io_accessible(
        out_bitmap_handle as usize,
        std::mem::size_of::<HANDLE>(),
        true,
    ) {
        return FALSE;
    }

    let Some((dib_hbm, _, _)) = ensure_window_redirection_dib(&win) else {
        set_last_nt_error(STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED, true);
        return FALSE;
    };

    let obj = {
        let mut map = WINDOW_STATES.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead(&mut map);
        let entry = entry_for_window(&mut map, &win);
        if let Some(existing) = entry
            .bitmap
            .as_ref()
            .filter(|bm| bm.hwnd == win.hwnd && bm.id != 0)
        {
            existing.dib_bitmap.store(dib_hbm, Ordering::Release);
            Arc::clone(existing)
        } else {
            let id = NEXT_COMP_OBJECT_ID.fetch_add(1, Ordering::Relaxed).max(1);
            let bm = Arc::new(DCompositionHwndBitmapObject {
                id,
                hwnd: win.hwnd,
                dib_bitmap: AtomicUsize::new(dib_hbm),
            });
            entry.bitmap = Some(Arc::clone(&bm));
            bm
        }
    };

    let handle = handles::insert(obj as Arc<dyn KObject>);
    if memory::write_guest_io_bytes(
        out_bitmap_handle.cast(),
        &(handle as usize).to_le_bytes(),
    )
    .is_err()
    {
        handles::close(handle);
        return FALSE;
    }

    TRUE
}

pub unsafe extern "win64" fn NtUserHwndQueryRedirectionInfo(
    hwnd: HWND,
    info_class: u32,
    out_buffer: *mut u8,
    inout_size: *mut u32,
) -> BOOL {
    let h = hwnd as usize;
    let Some(win) = (if h == 0 { None } else { window::get(h) }) else {
        teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if win.data().destroying {
        teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }

    if (info_class as i32) >= 5 {
        set_last_nt_error(STATUS_INVALID_INFO_CLASS, true);
        return FALSE;
    }

    let Some(target) = resolve_redirection_window(&win) else {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    };

    let caller_size = match read_guest_u32(inout_size) {
        Ok(sz) => sz,
        Err(status) => {
            set_last_nt_error(status, true);
            return FALSE;
        }
    };

    if info_class == REDIR_CLASS_DWM_PRIVATE {
        set_last_nt_error(STATUS_ACCESS_DENIED, true);
        return FALSE;
    }

    let req_size = match info_class {
        REDIR_CLASS_DX_SHARED_SURFACE => REDIR_CLASS0_SIZE,
        REDIR_CLASS_UPDATE_ID => REDIR_CLASS1_SIZE,
        REDIR_CLASS_PRESENT_FLAGS => REDIR_CLASS2_SIZE,
        _ => {
            set_last_nt_error(STATUS_INVALID_INFO_CLASS, true);
            return FALSE;
        }
    };

    if out_buffer.is_null() {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    }
    if (caller_size as usize) < req_size {
        set_last_nt_error(STATUS_INVALID_BUFFER_SIZE, true);
        return FALSE;
    }

    let mut class0_in_flags = 0u32;
    let mut class0_in_luid = 0u64;
    if info_class == REDIR_CLASS_DX_SHARED_SURFACE {
        if !memory::guest_io_accessible(out_buffer as usize, REDIR_CLASS0_SIZE, false) {
            set_last_nt_error(STATUS_INVALID_PARAMETER, true);
            return FALSE;
        }
        let mut in_buf = [0u8; REDIR_CLASS0_SIZE];
        if memory::read_guest_io_bytes(out_buffer, &mut in_buf).is_err() {
            set_last_nt_error(STATUS_INVALID_PARAMETER, true);
            return FALSE;
        }
        class0_in_flags = u32::from_le_bytes(in_buf[4..8].try_into().unwrap());
        class0_in_luid = u64::from_le_bytes(in_buf[16..24].try_into().unwrap());
        if (class0_in_flags & !REDIR_INPUT_FLAG_SYNC_LUID) != 0 {
            set_last_nt_error(STATUS_INVALID_PARAMETER, true);
            return FALSE;
        }
    }

    if ((out_buffer as usize) < (inout_size as usize).saturating_add(4)
        && (inout_size as usize) < (out_buffer as usize).saturating_add(req_size))
        || !memory::guest_io_accessible(out_buffer as usize, req_size, true)
        || !memory::guest_io_accessible(inout_size as usize, 4, true)
    {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    }

    if !dwm_is_active() {
        set_last_nt_error(STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED, true);
        return FALSE;
    }

    if (target.data().exstyle & WS_EX_NOREDIRECTIONBITMAP) != 0 {
        set_last_nt_error(STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED, true);
        return FALSE;
    }

    let dib = ensure_window_redirection_dib(&target);
    let mut out_bytes = [0u8; REDIR_CLASS0_SIZE];

    match dib {
        Some((hbm, w_px, h_px)) => {
            let luid = expected_adapter_luid();
            let (flags, effective_uid, revision) = {
                let mut map = WINDOW_STATES.lock().unwrap_or_else(|e| e.into_inner());
                prune_dead(&mut map);
                let entry = entry_for_window(&mut map, &target);
                let sync_mismatch = info_class == REDIR_CLASS_DX_SHARED_SURFACE
                    && (class0_in_flags & REDIR_INPUT_FLAG_SYNC_LUID) != 0
                    && class0_in_luid != luid;
                if entry.redir_update_id == 0
                    || entry.redir_dib_hbm != hbm
                    || entry.redir_dib_size != (w_px, h_px)
                    || sync_mismatch
                {
                    entry.redir_update_id = entry.redir_update_id.wrapping_add(1).max(1);
                    entry.redir_revision = entry.redir_revision.wrapping_add(1).max(1);
                    entry.redir_dib_hbm = hbm;
                    entry.redir_dib_size = (w_px, h_px);
                }
                let flags = entry.redir_present_flags;
                let effective_uid = if (flags & REDIR_PRESENT_FLAG_HIGH_BIT) != 0 {
                    entry.redir_update_id | (1u64 << 63)
                } else {
                    entry.redir_update_id
                };
                (flags, effective_uid, entry.redir_revision)
            };

            match info_class {
                REDIR_CLASS_DX_SHARED_SURFACE => {
                    out_bytes[0..4].copy_from_slice(&DXGI_FORMAT_B8G8R8A8_UNORM.to_le_bytes());
                    out_bytes[4..8].copy_from_slice(&flags.to_le_bytes());
                    out_bytes[8..16].copy_from_slice(&effective_uid.to_le_bytes());
                    out_bytes[16..24].copy_from_slice(&luid.to_le_bytes());
                    out_bytes[24..32].copy_from_slice(&0u64.to_le_bytes());
                }
                REDIR_CLASS_UPDATE_ID => {
                    out_bytes[0..8].copy_from_slice(&effective_uid.to_le_bytes());
                    out_bytes[8..16].copy_from_slice(&revision.to_le_bytes());
                }
                REDIR_CLASS_PRESENT_FLAGS => {
                    out_bytes[0..4].copy_from_slice(&flags.to_le_bytes());
                }
                _ => unreachable!(),
            }
        }
        None => match info_class {
            REDIR_CLASS_DX_SHARED_SURFACE => {
                set_last_nt_error(STATUS_NOT_IMPLEMENTED, true);
                return FALSE;
            }
            REDIR_CLASS_UPDATE_ID => {
                set_last_nt_error(STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED, true);
                return FALSE;
            }
            REDIR_CLASS_PRESENT_FLAGS => {
                out_bytes[0..4].copy_from_slice(&REDIR_PRESENT_FLAG_NO_SURFACE.to_le_bytes());
            }
            _ => unreachable!(),
        },
    }

    if memory::write_guest_io_bytes(out_buffer, &out_bytes[..req_size]).is_err()
        || memory::write_guest_io_bytes(inout_size.cast(), &(req_size as u32).to_le_bytes())
            .is_err()
    {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    }

    TRUE
}

pub unsafe extern "win64" fn NtUserHwndSetRedirectionInfo(
    hwnd: HWND,
    info_class: u32,
    in_buffer: *const u8,
    in_size: u32,
) -> BOOL {
    let h = hwnd as usize;
    let Some(win) = (if h == 0 { None } else { window::get(h) }) else {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    };
    let Some(target) = resolve_redirection_window(&win) else {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    };

    if info_class != REDIR_CLASS_PRESENT_FLAGS {
        set_last_nt_error(STATUS_INVALID_INFO_CLASS, true);
        return FALSE;
    }
    if in_buffer.is_null() {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    }
    if in_size < REDIR_CLASS2_SIZE as u32 {
        set_last_nt_error(STATUS_INVALID_BUFFER_SIZE, true);
        return FALSE;
    }

    let flags = match read_guest_u32(in_buffer.cast()) {
        Ok(v) => v,
        Err(status) => {
            set_last_nt_error(status, true);
            return FALSE;
        }
    };

    if !dwm_is_active() {
        set_last_nt_error(STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED, true);
        return FALSE;
    }
    if (target.data().exstyle & WS_EX_NOREDIRECTIONBITMAP) != 0 {
        set_last_nt_error(STATUS_INVALID_PARAMETER, true);
        return FALSE;
    }

    {
        let mut map = WINDOW_STATES.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead(&mut map);
        let entry = entry_for_window(&mut map, &target);
        entry.redir_present_flags = flags;
        entry.redir_has_flags = true;
    }

    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::{process, threads};
    use crate::ntdll::{NtClose, RtlGetLastNtStatus, STATUS_OBJECT_TYPE_MISMATCH};
    use crate::types::err;
    use crate::user32::{class, cursor, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const ERROR_GEN_FAILURE: u32 = 31;
    const ERROR_NOT_FOUND: u32 = 1168;
    const ERROR_INVALID_USER_BUFFER: u32 = 1784;
    const ERROR_MR_MID_NOT_FOUND: u32 = 317;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(
        name: &str,
        exstyle: u32,
        style: u32,
        w: i32,
        h: i32,
        parent: HWND,
    ) -> (Vec<u16>, HWND) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as crate::types::LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            exstyle,
            cls.as_ptr(),
            null(),
            style,
            0,
            0,
            w,
            h,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (cls, hwnd)
    }

    #[test]
    fn hwnd_target_slots_handle_lifetime_duplication_and_negative_validation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (_cls1, w1) = make_window(
                "target86_slot_w1",
                0,
                WS_OVERLAPPEDWINDOW,
                160,
                120,
                null_mut(),
            );
            let (_cls_msg, w_msg) = make_window(
                "target86_slot_msg",
                0,
                0,
                16,
                16,
                window::HWND_MESSAGE as HWND,
            );

            // Unaligned output buffer with guard bytes.
            let mut guard = [0xa5u8; 10];
            let out_h = guard.as_mut_ptr().add(1).cast::<HANDLE>();
            out_h.write_unaligned(0x1111_2222usize as HANDLE);

            // Positive: independent slots 0, 1, 2 on the same live window.
            teb::set_last_error(0x8600_0001);
            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 0, out_h), TRUE);
            let h0 = out_h.read_unaligned();
            assert!(!h0.is_null());
            assert_eq!(guard[0], 0xa5);
            assert_eq!(guard[9], 0xa5);

            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 1, out_h), TRUE);
            let h1 = out_h.read_unaligned();
            assert!(!h1.is_null() && h1 != h0);

            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 2, out_h), TRUE);
            let h2 = out_h.read_unaligned();
            assert!(!h2.is_null() && h2 != h0 && h2 != h1);
            assert_eq!(teb::last_error(), 0x8600_0001);

            // Target handle is a distinct CompositionObject subtype, not a surface handle.
            let mut luid = 0u64;
            assert_eq!(
                super::super::NtValidateCompositionSurfaceHandle(h0, &mut luid),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // Duplicate slot fails with DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED,
            // setting LastStatusValue without clobbering LastErrorValue or output.
            out_h.write_unaligned(0x3333_4444usize as HANDLE);
            teb::set_last_error(0x8600_0002);
            teb::set_last_status(0);
            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 0, out_h), FALSE);
            assert_eq!(RtlGetLastNtStatus(), DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED);
            assert_eq!(teb::last_error(), 0x8600_0002);
            assert_eq!(out_h.read_unaligned(), 0x3333_4444usize as HANDLE);

            // Closing the returned handle does NOT clear the window's target slot.
            assert_eq!(threads::CloseHandle(h0), TRUE);
            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 0, out_h), FALSE);
            assert_eq!(RtlGetLastNtStatus(), DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED);

            // Destroying slot 0 frees only slot 0; double-destroy fails with STATUS_NOT_FOUND.
            assert_eq!(NtUserDestroyDCompositionHwndTarget(w1, 0), TRUE);
            assert_eq!(NtUserDestroyDCompositionHwndTarget(w1, 0), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_NOT_FOUND);
            assert_eq!(teb::last_error(), ERROR_NOT_FOUND);

            // Slot 1 & 2 remain active; slot 0 can be recreated.
            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 1, out_h), FALSE);
            assert_eq!(RtlGetLastNtStatus(), DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED);
            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 0, out_h), TRUE);
            let h0_re = out_h.read_unaligned();
            assert!(!h0_re.is_null());

            // Negative validation: bad target_type, null/unwritable out, desktop, message-only, bogus HWND.
            teb::set_last_error(0x8600_0003);
            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 3, out_h), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
            assert_eq!(teb::last_error(), 0x8600_0003);

            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 0, null_mut()), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);

            assert_eq!(NtUserDestroyDCompositionHwndTarget(w1, 3), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            for special in [window::DESKTOP_HWND as HWND, w_msg] {
                teb::set_last_error(0x8600_0004);
                assert_eq!(NtUserCreateDCompositionHwndTarget(special, 0, out_h), FALSE);
                assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
                assert_eq!(teb::last_error(), 0x8600_0004);

                assert_eq!(NtUserDestroyDCompositionHwndTarget(special, 0), FALSE);
                assert_eq!(RtlGetLastNtStatus(), STATUS_UNSUCCESSFUL);
                assert_eq!(teb::last_error(), ERROR_GEN_FAILURE);
            }

            let bogus = 0xDEAD_BEEFusize as HWND;
            assert_eq!(NtUserCreateDCompositionHwndTarget(bogus, 0, out_h), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);

            assert_eq!(NtUserDestroyDCompositionHwndTarget(bogus, 0), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_UNSUCCESSFUL);
            assert_eq!(teb::last_error(), ERROR_GEN_FAILURE);

            // Unwritable output pointer on a free slot fails with STATUS_ACCESS_VIOLATION
            // and leaves the slot unoccupied.
            assert_eq!(NtUserDestroyDCompositionHwndTarget(w1, 2), TRUE);
            assert_eq!(
                NtUserCreateDCompositionHwndTarget(w1, 2, 0x10usize as *mut HANDLE),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_ACCESS_VIOLATION);
            assert_eq!(NtUserCreateDCompositionHwndTarget(w1, 2, out_h), TRUE);
            let h2_re = out_h.read_unaligned();

            // Destroying the window retires all targets cleanly.
            assert_eq!(window::DestroyWindow(w1), TRUE);
            assert_eq!(NtUserDestroyDCompositionHwndTarget(w1, 0), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_UNSUCCESSFUL);

            assert_eq!(window::DestroyWindow(w_msg), TRUE);
            assert_eq!(threads::CloseHandle(h1), TRUE);
            assert_eq!(threads::CloseHandle(h2), TRUE);
            assert_eq!(threads::CloseHandle(h0_re), TRUE);
            assert_eq!(threads::CloseHandle(h2_re), TRUE);
        }
    }

    #[test]
    fn hwnd_bitmap_lazy_identity_dib_association_and_lifetime() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (_cls, w1) = make_window(
                "target86_bm_w1",
                0,
                WS_OVERLAPPEDWINDOW,
                96,
                64,
                null_mut(),
            );
            let (_cls_msg, w_msg) = make_window(
                "target86_bm_msg",
                0,
                0,
                16,
                16,
                window::HWND_MESSAGE as HWND,
            );

            let mut guard = [0x5au8; 10];
            let out_h = guard.as_mut_ptr().add(1).cast::<HANDLE>();

            assert_eq!(NtUserGetDCompositionHwndBitmap(w1, out_h), TRUE);
            let h1 = out_h.read_unaligned();
            assert!(!h1.is_null());
            assert_eq!(guard[0], 0x5a);
            assert_eq!(guard[9], 0x5a);

            // Second call returns a fresh handle backed by the same per-window bitmap object.
            assert_eq!(NtUserGetDCompositionHwndBitmap(w1, out_h), TRUE);
            let h2 = out_h.read_unaligned();
            assert!(!h2.is_null() && h2 != h1);

            let o1 = handles::get_as::<DCompositionHwndBitmapObject>(h1).unwrap();
            let o2 = handles::get_as::<DCompositionHwndBitmapObject>(h2).unwrap();
            assert!(Arc::ptr_eq(&o1, &o2));
            assert_eq!(o1.hwnd, w1 as usize);
            assert_ne!(o1.dib_bitmap.load(Ordering::Acquire), 0);
            drop(o1);
            drop(o2);

            // Handle duplication works and survives closing the first handle.
            let mut dup: HANDLE = null_mut();
            let cur = process::GetCurrentProcess();
            assert_eq!(
                threads::DuplicateHandle(cur, h1, cur, &mut dup, 0, FALSE, DUPLICATE_SAME_ACCESS),
                TRUE
            );
            assert!(!dup.is_null() && dup != h1);
            assert_eq!(threads::CloseHandle(h1), TRUE);
            assert!(handles::get_as::<DCompositionHwndBitmapObject>(dup).is_some());

            // Negative checks: null out, unwritable out, desktop, message-only, destroyed HWND.
            teb::set_last_error(0x8600_0010);
            assert_eq!(NtUserGetDCompositionHwndBitmap(w1, null_mut()), FALSE);
            assert_eq!(NtUserGetDCompositionHwndBitmap(w1, 0x10usize as *mut HANDLE), FALSE);
            assert_eq!(NtUserGetDCompositionHwndBitmap(window::DESKTOP_HWND as HWND, out_h), FALSE);
            assert_eq!(NtUserGetDCompositionHwndBitmap(w_msg, out_h), FALSE);
            assert_eq!(teb::last_error(), 0x8600_0010);

            assert_eq!(window::DestroyWindow(w1), TRUE);
            assert_eq!(NtUserGetDCompositionHwndBitmap(w1, out_h), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            assert_eq!(window::DestroyWindow(w_msg), TRUE);
            assert_eq!(NtClose(h2), 0);
            assert_eq!(threads::CloseHandle(dup), TRUE);
        }
    }

    #[test]
    fn redirection_info_classes_dib_lifecycle_child_and_noredirection_rules() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (_cls_top, w_top) = make_window(
                "target86_redir_top",
                0,
                WS_OVERLAPPEDWINDOW,
                120,
                80,
                null_mut(),
            );
            let (_cls_child, w_child) = make_window(
                "target86_redir_child",
                0,
                ws::CHILD,
                40,
                30,
                w_top,
            );
            let (_cls_lchild, w_layered_child) = make_window(
                "target86_redir_lchild",
                WS_EX_LAYERED,
                ws::CHILD,
                40,
                30,
                w_top,
            );
            let (_cls_noredir, w_noredir) = make_window(
                "target86_redir_no",
                WS_EX_NOREDIRECTIONBITMAP,
                WS_OVERLAPPEDWINDOW,
                100,
                80,
                null_mut(),
            );
            let (_cls_zero, w_zero) = make_window(
                "target86_redir_zero",
                0,
                ws::POPUP,
                0,
                0,
                null_mut(),
            );

            // Class 0 on realized top-level window DIB.
            let mut buf32 = [0u8; REDIR_CLASS0_SIZE];
            let mut sz: u32 = REDIR_CLASS0_SIZE as u32;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_top, 0, buf32.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(sz, REDIR_CLASS0_SIZE as u32);
            let fmt = u32::from_le_bytes(buf32[0..4].try_into().unwrap());
            let flags0 = u32::from_le_bytes(buf32[4..8].try_into().unwrap());
            let uid0 = u64::from_le_bytes(buf32[8..16].try_into().unwrap());
            let luid0 = u64::from_le_bytes(buf32[16..24].try_into().unwrap());
            let sh0 = u64::from_le_bytes(buf32[24..32].try_into().unwrap());
            assert_eq!(fmt, DXGI_FORMAT_B8G8R8A8_UNORM);
            assert_eq!(flags0, 0);
            assert_ne!(uid0, 0);
            assert_eq!(luid0, expected_adapter_luid());
            assert_eq!(sh0, 0);

            // Set class 2 flags (bit 1 sets bit 63 on returned update_id in classes 0 and 1).
            let new_flags = 0x0000_0007u32.to_le_bytes();
            assert_eq!(
                NtUserHwndSetRedirectionInfo(w_child, 2, new_flags.as_ptr(), 4),
                TRUE
            );

            // Non-layered child shares redirection state with its top-level parent;
            // layered child maintains its own independent state.
            let mut out_flags = 0u32;
            sz = 4;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(
                    w_top,
                    2,
                    (&mut out_flags as *mut u32).cast(),
                    &mut sz
                ),
                TRUE
            );
            assert_eq!(sz, 4);
            assert_eq!(out_flags, 0x0000_0007);

            let mut layered_flags = 0xdead_beefu32;
            sz = 4;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(
                    w_layered_child,
                    2,
                    (&mut layered_flags as *mut u32).cast(),
                    &mut sz
                ),
                TRUE
            );
            assert_eq!(layered_flags, 0);

            // Class 1 reflects bit 63 when present_flags & 0x2 != 0, and advances on resize.
            let mut buf16 = [0u8; REDIR_CLASS1_SIZE];
            sz = REDIR_CLASS1_SIZE as u32;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_top, 1, buf16.as_mut_ptr(), &mut sz),
                TRUE
            );
            assert_eq!(sz, REDIR_CLASS1_SIZE as u32);
            let c1_uid = u64::from_le_bytes(buf16[0..8].try_into().unwrap());
            let c1_rev = u64::from_le_bytes(buf16[8..16].try_into().unwrap());
            assert_eq!(c1_uid, uid0 | (1u64 << 63));
            assert_ne!(c1_rev, 0);

            assert_eq!(
                window::SetWindowPos(w_top, null_mut(), 0, 0, 180, 110, SWP_NOMOVE | SWP_NOZORDER),
                TRUE
            );
            sz = REDIR_CLASS1_SIZE as u32;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_top, 1, buf16.as_mut_ptr(), &mut sz),
                TRUE
            );
            let c1_uid_resized = u64::from_le_bytes(buf16[0..8].try_into().unwrap());
            let c1_rev_resized = u64::from_le_bytes(buf16[8..16].try_into().unwrap());
            assert!((c1_uid_resized & !(1u64 << 63)) > uid0);
            assert!(c1_rev_resized > c1_rev);

            // Unrealized 0x0 window: class 0 -> STATUS_NOT_IMPLEMENTED, class 1 -> 0xC01E000B,
            // class 2 -> TRUE with flags == 1; after resize, stored flags become visible.
            let stored_zero = 0x15u32.to_le_bytes();
            assert_eq!(
                NtUserHwndSetRedirectionInfo(w_zero, 2, stored_zero.as_ptr(), 4),
                TRUE
            );
            buf32 = [0u8; REDIR_CLASS0_SIZE];
            sz = REDIR_CLASS0_SIZE as u32;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_zero, 0, buf32.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_NOT_IMPLEMENTED);

            sz = REDIR_CLASS1_SIZE as u32;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_zero, 1, buf16.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);

            out_flags = 0;
            sz = 4;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(
                    w_zero,
                    2,
                    (&mut out_flags as *mut u32).cast(),
                    &mut sz
                ),
                TRUE
            );
            assert_eq!(out_flags, 1);

            assert_eq!(
                window::SetWindowPos(w_zero, null_mut(), 0, 0, 64, 48, SWP_NOMOVE | SWP_NOZORDER),
                TRUE
            );
            out_flags = 0;
            sz = 4;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(
                    w_zero,
                    2,
                    (&mut out_flags as *mut u32).cast(),
                    &mut sz
                ),
                TRUE
            );
            assert_eq!(out_flags, 0x15);

            // WS_EX_NOREDIRECTIONBITMAP rejects query (0xC01E000B) and set (0xC000000D).
            sz = 4;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(
                    w_noredir,
                    2,
                    (&mut out_flags as *mut u32).cast(),
                    &mut sz
                ),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);
            assert_eq!(teb::last_error(), ERROR_MR_MID_NOT_FOUND);

            assert_eq!(
                NtUserHwndSetRedirectionInfo(w_noredir, 2, stored_zero.as_ptr(), 4),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Class 3 (DWM-only), bad classes, bad flags, short buffers, bad pointers.
            sz = REDIR_CLASS1_SIZE as u32;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_top, 3, buf16.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_ACCESS_DENIED);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            sz = 4;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_top, 5, buf32.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_INFO_CLASS);

            sz = 12;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_top, 0, buf32.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_BUFFER_SIZE);
            assert_eq!(teb::last_error(), ERROR_INVALID_USER_BUFFER);

            buf32 = [0u8; REDIR_CLASS0_SIZE];
            buf32[4..8].copy_from_slice(&0x1u32.to_le_bytes()); // unsupported input flag
            sz = REDIR_CLASS0_SIZE as u32;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(w_top, 0, buf32.as_mut_ptr(), &mut sz),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);

            assert_eq!(NtUserHwndSetRedirectionInfo(w_top, 1, stored_zero.as_ptr(), 4), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_INFO_CLASS);

            assert_eq!(NtUserHwndSetRedirectionInfo(w_top, 2, stored_zero.as_ptr(), 3), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_BUFFER_SIZE);
            assert_eq!(teb::last_error(), ERROR_INVALID_USER_BUFFER);

            assert_eq!(NtUserHwndSetRedirectionInfo(w_top, 2, null(), 4), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);

            assert_eq!(window::DestroyWindow(w_top), TRUE);
            assert_eq!(window::DestroyWindow(w_noredir), TRUE);
            assert_eq!(window::DestroyWindow(w_zero), TRUE);

            sz = 4;
            assert_eq!(
                NtUserHwndQueryRedirectionInfo(
                    w_top,
                    2,
                    (&mut out_flags as *mut u32).cast(),
                    &mut sz
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserHwndSetRedirectionInfo(w_top, 2, stored_zero.as_ptr(), 4),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
        }
    }
}
