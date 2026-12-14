//! Verified DWM redirection shared-surface metadata and update notifications
//! (`DwmpDxGetWindowSharedSurface` / #100 and `DwmpDxUpdateWindowSharedSurface` / #101).
//!
//! # Primary sources
//! - Microsoft Learn `DwmDxGetWindowSharedSurface` (ordinal 100) and
//!   `DwmDxUpdateWindowSharedSurface` (ordinal 101):
//!   https://learn.microsoft.com/en-us/windows/win32/dwm/dwmdxgetwindowsharedsurface
//!   https://learn.microsoft.com/en-us/windows/win32/dwm/dwmdxupdatewindowsharedsurface
//! - MinGW-w64 `lib32/dwmapi.def` (`DwmpDxGetWindowSharedSurface@32`,
//!   `DwmpDxUpdateWindowSharedSurface@24`) and `lib-common/dwmapi.def`
//! - Wine 12 `dlls/dwmapi/dwmapi.spec` (ordinals 100 and 101) and
//!   `include/winerror.h` (`DWM_E_COMPOSITIONDISABLED`,
//!   `DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE`, `DWM_S_GDI_REDIRECTION_SURFACE`,
//!   `DWM_E_ADAPTER_NOT_FOUND`, `DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI`)
//!
//! # Documented limits
//! - Virtual guest windows in this runtime are backed by system-memory 32-bpp
//!   BGRA GDI surfaces rather than GPU-shared DirectX swapchain redirection
//!   surfaces. When `DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE` (0x10)
//!   is supplied for a live, visible, non-minimized top-level virtual guest
//!   window matching the guest display adapter LUID, `DwmpDxGetWindowSharedSurface`
//!   reports `DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI` (`0x0026_3008`), writes
//!   the resolved BGRA `DXGI_FORMAT`, sets `*phDxSurface = NULL` (never
//!   fabricating a non-openable DX handle), and issues a monotonic per-window
//!   `uiUpdateId`.
//! - Calls without `DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE`, or
//!   targeting native, child, hidden, minimized, or empty windows, return
//!   `DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE` (or `E_HANDLE` for invalid/child
//!   HWNDs).
//! - `DwmpDxUpdateWindowSharedSurface` validates and consumes the active
//!   per-window `uiUpdateId` and invalidates the corresponding guest window
//!   client/non-client dirty region without touching any host display state.
//! - The remaining 48 undocumented `Dwmp*` / `DwmTetherTextContact` / unnamed
//!   ordinal exports in `dwmapi.dll` have unverified ABIs or no guest backend
//!   and are intentionally left unimplemented.

use super::{composition_enabled, live_window, record, DWM_E_COMPOSITIONDISABLED, E_HANDLE};
use crate::types::*;
use crate::user32::{monitor, window, ws, RECT};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE: HRESULT = 0x8026_3003u32 as HRESULT;
const DWM_E_ADAPTER_NOT_FOUND: HRESULT = 0x8026_3005u32 as HRESULT;
const DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI: HRESULT = 0x0026_3008u32 as HRESULT;

// Documented dwFlags for DwmDxGetWindowSharedSurface:
// 0x00 = DWM_REDIRECTION_FLAG_WAIT (default)
// 0x10 = DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE
const DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE: u32 = 0x10;

// 32-bpp BGRA guest backing formats (dxgiformat.h).
const DXGI_FORMAT_UNKNOWN: u32 = 0;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const DXGI_FORMAT_B8G8R8X8_UNORM: u32 = 88;

// Matches user32::monitor::ccd_adapter_luid() when no Metal GPU is present.
const VIRTUAL_DISPLAY_LUID: u64 = 0x0000_063a;

struct SurfaceState {
    owner: Weak<window::Window>,
    pending_update: Option<u64>,
}

static SURFACES: LazyLock<Mutex<HashMap<usize, SurfaceState>>> = LazyLock::new(Default::default);
static NEXT_UPDATE_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn forget_window(hwnd: usize) {
    SURFACES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
}

fn expected_adapter_luid() -> u64 {
    match crate::dxgi::adapter::adapter_luid() {
        0 => VIRTUAL_DISPLAY_LUID,
        luid => luid,
    }
}

fn outputs_disjoint<A, B>(a: *mut A, b: *mut B) -> bool {
    let (start, end) = (a as usize, b as usize);
    start.saturating_add(std::mem::size_of::<A>()) <= end
        || end.saturating_add(std::mem::size_of::<B>()) <= start
}

fn valid_optional_monitor(hmonitor: HANDLE) -> bool {
    hmonitor.is_null() || monitor::dpi_for_monitor(hmonitor as usize).is_some()
}

pub unsafe extern "win64" fn DwmpDxGetWindowSharedSurface(
    hwnd: HWND,
    luid_adapter: u64,
    hmonitor_association: HANDLE,
    flags: DWORD,
    fmt_window: *mut u32,
    dx_surface: *mut HANDLE,
    update_id: *mut u64,
) -> HRESULT {
    if !record::valid(fmt_window, true)
        || !record::valid(dx_surface, true)
        || !record::valid(update_id, true)
        || !outputs_disjoint(fmt_window, dx_surface)
        || !outputs_disjoint(fmt_window, update_id)
        || !outputs_disjoint(dx_surface, update_id)
    {
        return E_INVALIDARG;
    }
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if flags & !DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE != 0 {
        return E_INVALIDARG;
    }
    if !valid_optional_monitor(hmonitor_association) {
        return E_INVALIDARG;
    }
    let Ok(requested_fmt) = record::input(fmt_window) else {
        return E_INVALIDARG;
    };
    let actual_fmt = match requested_fmt {
        DXGI_FORMAT_UNKNOWN | DXGI_FORMAT_B8G8R8A8_UNORM => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8X8_UNORM => DXGI_FORMAT_B8G8R8X8_UNORM,
        _ => return E_INVALIDARG,
    };
    let Some(win) = live_window(hwnd) else {
        return E_HANDLE;
    };
    let (is_child, available) = {
        let data = win.data();
        let child = data.style & ws::CHILD != 0;
        let ok = !data.native
            && data.visible
            && !data.minimized
            && data.rect.width() > 0
            && data.rect.height() > 0;
        (child, ok)
    };
    if is_child {
        return E_HANDLE;
    }
    if luid_adapter != expected_adapter_luid() {
        return DWM_E_ADAPTER_NOT_FOUND;
    }
    if !available || (flags & DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE) == 0 {
        return DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE;
    }
    let id = NEXT_UPDATE_ID.fetch_add(1, Ordering::Relaxed).max(1);
    if record::output(fmt_window, actual_fmt).is_err()
        || record::output(dx_surface, null_mut::<std::ffi::c_void>()).is_err()
        || record::output(update_id, id).is_err()
    {
        return E_INVALIDARG;
    }
    let mut surfaces = SURFACES.lock().unwrap_or_else(|e| e.into_inner());
    surfaces.retain(|_, entry| entry.owner.strong_count() != 0);
    let entry = surfaces.entry(win.hwnd).or_insert_with(|| SurfaceState {
        owner: Arc::downgrade(&win),
        pending_update: None,
    });
    if entry.owner.as_ptr() != Arc::as_ptr(&win) {
        *entry = SurfaceState {
            owner: Arc::downgrade(&win),
            pending_update: None,
        };
    }
    entry.pending_update = Some(id);
    DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI
}

pub unsafe extern "win64" fn DwmpDxUpdateWindowSharedSurface(
    hwnd: HWND,
    update_id: u64,
    flags: DWORD,
    hmonitor_association: HANDLE,
    prc: *const RECT,
) -> HRESULT {
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if flags != 0 || update_id == 0 || !valid_optional_monitor(hmonitor_association) {
        return E_INVALIDARG;
    }
    let dirty = if prc.is_null() {
        None
    } else {
        let Ok(rect) = record::input(prc) else {
            return E_INVALIDARG;
        };
        if rect.left > rect.right || rect.top > rect.bottom {
            return E_INVALIDARG;
        }
        Some(rect)
    };
    let Some(win) = live_window(hwnd) else {
        return E_HANDLE;
    };
    let (is_child, win_rect, client_rect) = {
        let data = win.data();
        (data.style & ws::CHILD != 0, data.rect, data.client)
    };
    if is_child {
        return E_HANDLE;
    }
    {
        let mut surfaces = SURFACES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = surfaces
            .get_mut(&win.hwnd)
            .filter(|e| e.owner.as_ptr() == Arc::as_ptr(&win))
        else {
            return E_INVALIDARG;
        };
        if entry.pending_update != Some(update_id) {
            return E_INVALIDARG;
        }
        entry.pending_update = None;
    }

    if let Some(rect) = dirty {
        let win_w = win_rect.width().max(0);
        let win_h = win_rect.height().max(0);
        let clamped = RECT::new(
            rect.left.max(0),
            rect.top.max(0),
            rect.right.min(win_w),
            rect.bottom.min(win_h),
        );
        if clamped.left < clamped.right && clamped.top < clamped.bottom {
            let cx0 = client_rect.left.saturating_sub(win_rect.left);
            let cy0 = client_rect.top.saturating_sub(win_rect.top);
            let cx1 = client_rect.right.saturating_sub(win_rect.left);
            let cy1 = client_rect.bottom.saturating_sub(win_rect.top);
            let cl = clamped.left.max(cx0).saturating_sub(cx0);
            let ct = clamped.top.max(cy0).saturating_sub(cy0);
            let cr = clamped.right.min(cx1).saturating_sub(cx0);
            let cb = clamped.bottom.min(cy1).saturating_sub(cy0);
            let touches_nc = clamped.left < cx0
                || clamped.top < cy0
                || clamped.right > cx1
                || clamped.bottom > cy1;
            let saved = crate::teb::last_error();
            if cl < cr && ct < cb {
                let client_dirty = RECT::new(cl, ct, cr, cb);
                window::InvalidateRect(hwnd, &client_dirty, FALSE);
            }
            if touches_nc {
                window::invalidate_frame(win.hwnd);
            }
            crate::teb::set_last_error(saved);
        }
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestWindow(HWND);

    impl TestWindow {
        fn new(rect: RECT, client: RECT) -> Self {
            let h = window::create_virtual_dialog_hwnd(
                "DwmDxSharedSurfaceTest",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert_ne!(h, 0);
            let win = window::get(h).unwrap();
            {
                let mut data = win.data();
                data.rect = rect;
                data.client = client;
                data.visible = true;
                data.minimized = false;
                data.native = false;
            }
            unsafe {
                window::ValidateRect(h as HWND, std::ptr::null());
            }
            Self(h as HWND)
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.0);
            }
        }
    }

    #[test]
    fn shared_surface_exports_resolve_by_name_and_ordinal() {
        let get_fn: unsafe extern "win64" fn(
            HWND,
            u64,
            HANDLE,
            DWORD,
            *mut u32,
            *mut HANDLE,
            *mut u64,
        ) -> HRESULT = DwmpDxGetWindowSharedSurface;
        let upd_fn: unsafe extern "win64" fn(HWND, u64, DWORD, HANDLE, *const RECT) -> HRESULT =
            DwmpDxUpdateWindowSharedSurface;
        for (ord, name, ptr) in [
            (100u16, "DwmpDxGetWindowSharedSurface", get_fn as *const ()),
            (
                101u16,
                "DwmpDxUpdateWindowSharedSurface",
                upd_fn as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("dwmapi.dll", name), Some(ptr));
            assert_eq!(crate::lookup_ordinal("dwmapi.dll", ord), Some(ptr));
        }
    }

    #[test]
    fn shared_surface_validates_inputs_and_preserves_outputs_on_error() {
        let top = TestWindow::new(RECT::new(10, 20, 110, 100), RECT::new(14, 44, 106, 96));
        let child = TestWindow::new(RECT::new(0, 0, 20, 20), RECT::new(0, 0, 20, 20));
        {
            let win = window::get(child.0 as usize).unwrap();
            let mut data = win.data();
            data.style = ws::CHILD | ws::VISIBLE;
            data.parent = top.0 as usize;
        }
        let luid = expected_adapter_luid();
        let mut raw = [0x5au8; 32];
        unsafe {
            let fmt = raw.as_mut_ptr().add(1).cast::<u32>();
            let surface = raw.as_mut_ptr().add(7).cast::<HANDLE>();
            let uid = raw.as_mut_ptr().add(17).cast::<u64>();
            fmt.write_unaligned(DXGI_FORMAT_UNKNOWN);
            surface.write_unaligned(0x1234usize as HANDLE);
            uid.write_unaligned(0xfeed_face);
            let snapshot = raw;

            // Null and overlapping output pointers -> E_INVALIDARG.
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    null_mut(),
                    surface,
                    uid,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    null_mut(),
                    uid,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    raw.as_mut_ptr().add(3).cast::<HANDLE>(),
                    uid,
                ),
                E_INVALIDARG
            );
            assert_eq!(raw, snapshot);

            // Unknown flags, bad HMONITOR, unsupported format -> E_INVALIDARG.
            assert_eq!(
                DwmpDxGetWindowSharedSurface(top.0, luid, null_mut(), 0x20, fmt, surface, uid),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    0xdeadusize as HANDLE,
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                E_INVALIDARG
            );
            fmt.write_unaligned(999);
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                E_INVALIDARG
            );
            fmt.write_unaligned(DXGI_FORMAT_UNKNOWN);

            // Invalid/child HWND -> E_HANDLE.
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    null_mut(),
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                E_HANDLE
            );
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    child.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                E_HANDLE
            );

            // Wrong adapter LUID -> DWM_E_ADAPTER_NOT_FOUND.
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid ^ 1,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_E_ADAPTER_NOT_FOUND
            );
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    0,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_E_ADAPTER_NOT_FOUND
            );

            // Missing GDI redirection flag -> honest DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE.
            assert_eq!(
                DwmpDxGetWindowSharedSurface(top.0, luid, null_mut(), 0, fmt, surface, uid),
                DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE
            );

            // Hidden, minimized, and native windows have no redirection surface.
            let win = window::get(top.0 as usize).unwrap();
            win.data().visible = false;
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE
            );
            win.data().visible = true;
            win.data().minimized = true;
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE
            );
            win.data().minimized = false;
            win.data().native = true;
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    top.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE
            );
            win.data().native = false;
            assert_eq!(raw, snapshot);
        }
    }

    #[test]
    fn shared_surface_roundtrip_updates_window_dirty_region_and_enforces_tokens() {
        // Window frame (10, 20)-(110, 100), client inset by (4, 24) -> (14, 44)-(106, 96).
        let a = TestWindow::new(RECT::new(10, 20, 110, 100), RECT::new(14, 44, 106, 96));
        let b = TestWindow::new(RECT::new(0, 0, 50, 50), RECT::new(0, 0, 50, 50));
        let luid = expected_adapter_luid();
        let hmon = unsafe { monitor::MonitorFromWindow(a.0, 2) as HANDLE };
        assert!(!hmon.is_null());

        let mut raw = [0x5au8; 32];
        unsafe {
            crate::teb::set_last_error(0x2468_1357);
            let fmt = raw.as_mut_ptr().add(1).cast::<u32>();
            let surface = raw.as_mut_ptr().add(7).cast::<HANDLE>();
            let uid = raw.as_mut_ptr().add(17).cast::<u64>();
            fmt.write_unaligned(DXGI_FORMAT_UNKNOWN);
            surface.write_unaligned(0xbeefusize as HANDLE);
            uid.write_unaligned(0);

            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    a.0,
                    luid,
                    hmon,
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI
            );
            assert_eq!(crate::teb::last_error(), 0x2468_1357);
            assert_eq!(fmt.read_unaligned(), DXGI_FORMAT_B8G8R8A8_UNORM);
            assert!(surface.read_unaligned().is_null());
            let id1 = uid.read_unaligned();
            assert_ne!(id1, 0);
            assert_eq!((raw[0], raw[5], raw[6], raw[15], raw[16], raw[25]), (0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a));

            // Negative update checks: reserved flags, bad monitor, zero/wrong id, wrong window, inverted rect.
            let inverted = RECT::new(20, 30, 10, 40);
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, id1, 1, null_mut(), std::ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, id1, 0, 0xdeadusize as HANDLE, std::ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, 0, 0, null_mut(), std::ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, id1 + 99, 0, null_mut(), std::ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(b.0, id1, 0, null_mut(), std::ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, id1, 0, null_mut(), &inverted),
                E_INVALIDARG
            );

            // Unaligned window-space rect (6, 26)-(30, 50) maps to client (2, 2)-(26, 26).
            let mut rc_raw = [0x3cu8; 20];
            let rc_ptr = rc_raw.as_mut_ptr().add(1).cast::<RECT>();
            rc_ptr.write_unaligned(RECT::new(6, 26, 30, 50));
            crate::teb::set_last_error(0x2468_1357);
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, id1, 0, hmon, rc_ptr),
                S_OK
            );
            assert_eq!(crate::teb::last_error(), 0x2468_1357);
            assert_eq!((rc_raw[0], rc_raw[17]), (0x3c, 0x3c));
            let mut dirty = RECT::default();
            assert_eq!(window::GetUpdateRect(a.0, &mut dirty, FALSE), TRUE);
            assert_eq!(dirty, RECT::new(2, 2, 26, 26));
            // Second update with already-consumed token fails.
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, id1, 0, hmon, std::ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(window::ValidateRect(a.0, std::ptr::null()), TRUE);
            assert_eq!(window::GetUpdateRect(a.0, &mut dirty, FALSE), FALSE);

            // Explicit B8G8R8X8_UNORM + NULL rect update leaves client clean.
            fmt.write_unaligned(DXGI_FORMAT_B8G8R8X8_UNORM);
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    a.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI
            );
            assert_eq!(fmt.read_unaligned(), DXGI_FORMAT_B8G8R8X8_UNORM);
            let id2 = uid.read_unaligned();
            assert!(id2 > id1);
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, id2, 0, null_mut(), std::ptr::null()),
                S_OK
            );
            assert_eq!(window::GetUpdateRect(a.0, &mut dirty, FALSE), FALSE);

            // Re-acquiring supersedes the prior pending token; non-client rect sets paint.frame.
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    a.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI
            );
            let stale_id = uid.read_unaligned();
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    a.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI
            );
            let fresh_id = uid.read_unaligned();
            assert!(fresh_id > stale_id);
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, stale_id, 0, null_mut(), std::ptr::null()),
                E_INVALIDARG
            );
            let nc_only = RECT::new(0, 0, 20, 10);
            const RDW_VALIDATE: u32 = 0x0008;
            const RDW_NOFRAME: u32 = 0x0800;
            const WM_PAINT: u32 = 0x000F;
            assert_eq!(
                window::RedrawWindow(a.0, std::ptr::null(), 0, RDW_VALIDATE | RDW_NOFRAME),
                TRUE
            );
            let mut msg = crate::user32::MSG::default();
            assert_eq!(
                crate::user32::message::PeekMessageW(&mut msg, a.0, WM_PAINT, WM_PAINT, 0),
                FALSE
            );
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(a.0, fresh_id, 0, null_mut(), &nc_only),
                S_OK
            );
            assert_eq!(
                crate::user32::message::PeekMessageW(&mut msg, a.0, WM_PAINT, WM_PAINT, 0),
                TRUE
            );
            assert_eq!(window::GetUpdateRect(a.0, &mut dirty, FALSE), FALSE);

            // Window teardown clears tracked surface state.
            assert_eq!(
                DwmpDxGetWindowSharedSurface(
                    a.0,
                    luid,
                    null_mut(),
                    DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                    fmt,
                    surface,
                    uid,
                ),
                DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI
            );
            let torn_id = uid.read_unaligned();
            let raw_hwnd = a.0;
            drop(a);
            crate::teb::set_last_error(0x2468_1357);
            assert_eq!(
                DwmpDxUpdateWindowSharedSurface(raw_hwnd, torn_id, 0, null_mut(), std::ptr::null()),
                E_HANDLE
            );
            assert!(!SURFACES.lock().unwrap().contains_key(&(raw_hwnd as usize)));
            assert_eq!(crate::teb::last_error(), 0x2468_1357);
        }
    }
}
