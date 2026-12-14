//! Guest-local `user32.dll` private ordinal DPI, scaling, and window helpers
//! (`user32::u_scale`), replacing Wine 12 `-noname` stub slots:
//! - `#2553` `ToUnicodeExNonDestructive` (8 args, RVA `0x97ae0`)
//! - `#2557` `TransformPoint` (3 args, RVA `0xe640`)
//! - `#2558` `TransformRect` (3 args, RVA `0xfbf0`)
//! - `#2559` `NtUserGetOwnerTransformedMonitorRect` (4 args, RVA `0x73960`;
//!   already wired in `user32/mod.rs` directly to
//!   `crate::misc::win32u::NtUserGetOwnerTransformedMonitorRect`)
//! - `#2560` `GetHimetricScaleFactorFromPixelLocation` (4 args, RVA `0x50580`)
//! - `#2565` `IsCurrentProcessGdiScaledX` (0 args, RVA `0x61160`)
//! - `#2635` `IsWindowGdiScaledX` (1 arg, RVA `0x1fb70`)
//! - `#2700` `GetDialogBaseUnits96` (0 args, RVA `0x68110`)
//! - `#2707` `GetWindowDPI` (1 arg, RVA `0xed00`)
//! - `#2712` `GetRealWindowOwner` (1 arg, RVA `0x140b0`)
//! - `#2713` `GetDpiForSession` (0 args, RVA `0x61690`)
//! - `#2714` `GetOemCheckboxSize` (0 args, returns packed 8-byte `SIZE` in
//!   `RAX`, RVA `0x75490`)
//!
//! All exports are ordinal-only (`pub(crate)` so `win32-rt/build.rs` does not
//! expose Rust names in the PE export name table) and wired in `user32/mod.rs`
//! via `EXTRA_EXPORTS` (`"#NNNN"`) and `ORDINALS`.

use super::{dialog, e, guest, input, misc, monitor, set_error, window, POINT, RECT};
use crate::misc::{gdi32, win32u};
use crate::types::{BOOL, FALSE, HWND, TRUE};
use std::ptr::null_mut;
use std::sync::OnceLock;

const DPI_PROCESS: u32 = 0x8000_0000;
const DPI_GDI_SCALED: u32 = 0x4000_0000;
const DPI_UNAWARE: u32 = (96 << 8) | 0x10;
const DPI_UNAWARE_GDISCALED: u32 = DPI_UNAWARE | DPI_GDI_SCALED;
const DPI_PER_MONITOR_V1: u32 = 0x12;
const DPI_PER_MONITOR_V2: u32 = 0x22;
const DPI_GDI_SCALED_MASK: u32 = DPI_GDI_SCALED | 0x0000_000f;
const TO_UNICODE_PRESERVE_STATE: u32 = 0x0004;
const OBI_CHECKBOXES: u32 = 0x48;

fn is_valid_system_dpi(dpi: u32) -> bool {
    ((96..=480).contains(&dpi) && dpi % 24 == 0) || dpi == window::dpi()
}

/// Validates and normalizes a `DPI_AWARENESS_CONTEXT` pseudo-handle or bitmask
/// for query/transform use (`setting == false`), matching `user32` context
/// validation at RVA `0x10120` / `0x1023c`.
fn normalize_dpi_context(context: isize) -> Option<u32> {
    match context {
        -1 => Some(DPI_UNAWARE),
        -2 => Some(((window::dpi() & 0x1ff) << 8) | 0x11),
        -3 => Some(DPI_PER_MONITOR_V1),
        -4 => Some(DPI_PER_MONITOR_V2),
        -5 => Some(DPI_UNAWARE_GDISCALED),
        _ if (context as usize) <= u32::MAX as usize => {
            let raw = context as u32;
            let unmasked = raw & !DPI_PROCESS;
            let valid = match unmasked {
                DPI_UNAWARE | DPI_UNAWARE_GDISCALED | DPI_PER_MONITOR_V1 | DPI_PER_MONITOR_V2 => {
                    true
                }
                _ if (unmasked & 0xfffe_00ff) == 0x11 => {
                    is_valid_system_dpi((unmasked >> 8) & 0x1ff)
                }
                _ => false,
            };
            valid.then_some(raw)
        }
        _ => None,
    }
}

/// `user32!#2553` (`ToUnicodeExNonDestructive`): validates `hwnd`, forces bit
/// `0x4` (preserve keyboard/dead-key state) in `flags`, and delegates to
/// `ToUnicodeEx`.
pub(crate) unsafe extern "win64" fn to_unicode_ex_non_destructive(
    hwnd: HWND,
    vk: u32,
    scan: u32,
    state: *const u8,
    buf: *mut u16,
    cap: i32,
    flags: u32,
    hkl: usize,
) -> i32 {
    let h = hwnd as usize;
    if !window::desktop_handle_allowed(h) {
        return 0;
    }
    if h != window::DESKTOP_HWND && window::get(h).is_none() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if !state.is_null() && !guest::valid(state as usize, 256, false) {
        set_error(e::NOACCESS);
        return 0;
    }
    if cap < 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if cap > 0 {
        if buf.is_null() {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        let Some(bytes) = (cap as usize).checked_mul(2) else {
            set_error(e::INVALID_PARAMETER);
            return 0;
        };
        if !guest::valid(buf as usize, bytes, true) {
            set_error(e::NOACCESS);
            return 0;
        }
    }
    let n = input::ToUnicodeEx(
        vk,
        scan,
        state,
        buf,
        cap,
        flags | TO_UNICODE_PRESERVE_STATE,
        hkl,
    );
    if n == 0 && cap > 0 && !buf.is_null() {
        buf.write_unaligned(0);
    }
    n
}

/// `user32!#2557` (`TransformPoint`): 3-argument wrapper around
/// `win32u!NtUserTransformPoint` with `hmonitor = NULL` and identical-encoded-DPI
/// fast path.
pub(crate) unsafe extern "win64" fn transform_point(
    point: *mut POINT,
    from_ctx: isize,
    to_ctx: isize,
) -> BOOL {
    let Some(from_bits) = normalize_dpi_context(from_ctx) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    let Some(to_bits) = normalize_dpi_context(to_ctx) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    if ((from_bits >> 8) & 0x1ff) == ((to_bits >> 8) & 0x1ff) {
        return TRUE;
    }
    win32u::NtUserTransformPoint(
        point,
        from_bits as usize as isize,
        to_bits as usize as isize,
        0,
    )
}

/// `user32!#2558` (`TransformRect`): 3-argument wrapper around
/// `win32u!NtUserTransformRect` with `hmonitor = NULL` and identical-encoded-DPI
/// fast path.
pub(crate) unsafe extern "win64" fn transform_rect(
    rect: *mut RECT,
    from_ctx: isize,
    to_ctx: isize,
) -> BOOL {
    let Some(from_bits) = normalize_dpi_context(from_ctx) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    let Some(to_bits) = normalize_dpi_context(to_ctx) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    if ((from_bits >> 8) & 0x1ff) == ((to_bits >> 8) & 0x1ff) {
        return TRUE;
    }
    win32u::NtUserTransformRect(
        rect,
        from_bits as usize as isize,
        to_bits as usize as isize,
        0,
    )
}

/// `user32!#2560` (`GetHimetricScaleFactorFromPixelLocation`): rejects null
/// `arg1` / output pointers with `ERROR_INVALID_PARAMETER`, returns `(1, 1)` on
/// the single-monitor or per-monitor-aware fast path, and reports
/// `ERROR_CALL_NOT_IMPLEMENTED` on the multi-monitor non-per-monitor fallback
/// where kernel `NtUserGetHimetricScaleFactorFromPixelLocation` is unverified.
pub(crate) unsafe extern "win64" fn get_himetric_scale_factor_from_pixel_location(
    arg1: usize,
    _arg2: usize,
    out_scale_x: *mut u32,
    out_scale_y: *mut u32,
) -> BOOL {
    if arg1 == 0 || out_scale_x.is_null() || out_scale_y.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(out_scale_x as usize, std::mem::size_of::<u32>(), true)
        || !guest::valid(out_scale_y as usize, std::mem::size_of::<u32>(), true)
    {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let single_monitor = monitor::guest_monitors(false).len() <= 1;
    let per_monitor_aware = (misc::thread_dpi_context() & 0xf) == 2;
    if single_monitor || per_monitor_aware {
        out_scale_x.write_unaligned(1);
        out_scale_y.write_unaligned(1);
        return TRUE;
    }
    set_error(e::CALL_NOT_IMPLEMENTED);
    FALSE
}

/// `user32!#2565` (`IsCurrentProcessGdiScaledX`): returns `TRUE` iff the
/// current process DPI awareness context is `UNAWARE_GDISCALED`.
pub(crate) unsafe extern "win64" fn is_current_process_gdi_scaled_x() -> BOOL {
    let ctx = misc::GetDpiAwarenessContextForProcess(null_mut()) as u32;
    ((ctx & DPI_GDI_SCALED_MASK) == DPI_GDI_SCALED) as BOOL
}

/// `user32!#2635` (`IsWindowGdiScaledX`): returns `TRUE` iff `hwnd` was created
/// under `DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED`, or `FALSE` with
/// `ERROR_INVALID_PARAMETER` for an invalid handle.
pub(crate) unsafe extern "win64" fn is_window_gdi_scaled_x(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if !window::desktop_handle_allowed(h) {
        return FALSE;
    }
    if h == window::DESKTOP_HWND {
        return FALSE;
    }
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    ((w.dpi_context & DPI_GDI_SCALED_MASK) == DPI_GDI_SCALED) as BOOL
}

/// `user32!#2700` (`GetDialogBaseUnits96`): returns unscaled 96-DPI system
/// dialog base units as `MAKELONG(cx96, cy96)`.
pub(crate) unsafe extern "win64" fn get_dialog_base_units_96() -> u32 {
    static BASE_96: OnceLock<(i32, i32)> = OnceLock::new();
    let (cx, cy) = *BASE_96.get_or_init(|| dialog::dialog_font_units(0).unwrap_or((8, 16)));
    u32::from(cx as u16) | (u32::from(cy as u16) << 16)
}

/// `user32!#2707` (`GetWindowDPI`): returns fixed context DPI for unaware and
/// system-aware windows; for PMv1 (`0x12`) windows without `#2704` child DPI
/// messaging returns `NtUserGetDpiForCurrentProcess()`; for PMv2 (`0x22`) or
/// PMv1 with `#2704` returns the window's override or monitor DPI.
pub(crate) unsafe extern "win64" fn get_window_dpi(hwnd: HWND) -> u32 {
    let h = hwnd as usize;
    if !window::desktop_handle_allowed(h) {
        return 0;
    }
    if h == window::DESKTOP_HWND {
        return window::dpi();
    }
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_PARAMETER);
        return 0;
    };
    let ctx = w.dpi_context;
    let fixed_dpi = (ctx >> 8) & 0x1ff;
    if fixed_dpi != 0 {
        return fixed_dpi;
    }
    if (ctx & 0xf0) == 0x10 && input::is_child_window_dpi_message_enabled(hwnd) == FALSE {
        return win32u::NtUserGetDpiForCurrentProcess();
    }
    let dpi = w.data().override_dpi;
    dpi.unwrap_or_else(|| monitor::dpi_for_window(h))
}

/// `user32!#2712` (`GetRealWindowOwner`): returns the owning process ID of
/// `hwnd`, or `0` with `ERROR_INVALID_WINDOW_HANDLE` for invalid/destroying
/// windows.
pub(crate) unsafe extern "win64" fn get_real_window_owner(hwnd: HWND) -> u32 {
    let h = hwnd as usize;
    if !window::desktop_handle_allowed(h) {
        return 0;
    }
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    if w.data().destroying {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    crate::kernel32::process::GetCurrentProcessId()
}

/// `user32!#2713` (`GetDpiForSession`): returns the session's base DPI
/// unfiltered by thread DPI awareness.
pub(crate) unsafe extern "win64" fn get_dpi_for_session() -> u32 {
    window::dpi()
}

/// `user32!#2714` (`GetOemCheckboxSize`): queries `NtUserGetOemBitmapSize(0x48)`
/// and returns the 8-byte `SIZE` by value in `RAX` (`cx` low32, `cy` high32).
pub(crate) unsafe extern "win64" fn get_oem_checkbox_size() -> u64 {
    let mut size = gdi32::SIZE { cx: 0, cy: 0 };
    let _ = win32u::NtUserGetOemBitmapSize(OBI_CHECKBOXES, &mut size);
    (u64::from(size.cy as u32) << 32) | u64::from(size.cx as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn make_window_under(class: &str, ctx: isize) -> HWND {
        let saved = misc::SetThreadDpiAwarenessContext(ctx);
        let h = window::create_virtual_dialog_hwnd(
            class,
            "",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        misc::SetThreadDpiAwarenessContext(saved);
        h
    }

    #[test]
    fn to_unicode_ex_non_destructive_validates_and_translates() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let h = make_window_under("rt_u_scale_2553", -4);
            let mut key_state = [0u8; 256];
            let mut raw = [0x5au8; 16];
            let buf = raw.as_mut_ptr().add(1).cast::<u16>();

            assert_eq!(
                to_unicode_ex_non_destructive(
                    null_mut(),
                    b'A' as u32,
                    0x1e,
                    key_state.as_ptr(),
                    buf,
                    4,
                    0,
                    0,
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(
                to_unicode_ex_non_destructive(
                    h,
                    b'A' as u32,
                    0x1e,
                    key_state.as_ptr(),
                    null_mut(),
                    4,
                    0,
                    0,
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(
                to_unicode_ex_non_destructive(
                    h,
                    b'A' as u32,
                    0x1e,
                    key_state.as_ptr(),
                    buf,
                    -1,
                    0,
                    0,
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            key_state[0x10] = 0x80; // VK_SHIFT
            let mut ref_buf = [0u16; 4];
            let ref_count = input::ToUnicodeEx(
                b'A' as u32,
                0x1e,
                key_state.as_ptr(),
                ref_buf.as_mut_ptr(),
                4,
                TO_UNICODE_PRESERVE_STATE,
                0,
            );
            let count = to_unicode_ex_non_destructive(
                h,
                b'A' as u32,
                0x1e,
                key_state.as_ptr(),
                buf,
                4,
                0,
                0,
            );
            assert_eq!(count, ref_count);
            assert!(count >= 1);
            assert_eq!(buf.read_unaligned(), ref_buf[0]);
            assert_eq!(buf.add(1).read_unaligned(), 0);
            assert_eq!((raw[0], raw[15]), (0x5a, 0x5a));

            // Key-up clears the first output WCHAR and returns 0.
            let up = to_unicode_ex_non_destructive(
                h,
                b'A' as u32,
                0x801e,
                key_state.as_ptr(),
                buf,
                4,
                0,
                0,
            );
            assert_eq!(up, 0);
            assert_eq!(buf.read_unaligned(), 0);

            assert_eq!(window::DestroyWindow(h), TRUE);
            assert_eq!(
                to_unicode_ex_non_destructive(
                    h,
                    b'A' as u32,
                    0x1e,
                    key_state.as_ptr(),
                    buf,
                    4,
                    0,
                    0,
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        }
    }

    #[test]
    fn transform_point_and_rect_scale_unaligned_and_validate() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ctx96 = ((96isize) << 8) | 0x11;
            let ctx192 = ((192isize) << 8) | 0x11;
            let ctx144 = ((144isize) << 8) | 0x11;
            let bad_ctx = 0x1234isize;
            let bad_dpi = ((100isize) << 8) | 0x11;

            let mut pt_raw = [0x5au8; 12];
            let pt = pt_raw.as_mut_ptr().add(1).cast::<POINT>();
            pt.write_unaligned(POINT { x: 100, y: -40 });
            assert_eq!(transform_point(pt, ctx96, ctx192), TRUE);
            assert_eq!(pt.read_unaligned(), POINT { x: 200, y: -80 });
            assert_eq!(transform_point(pt, ctx192, ctx144), TRUE);
            assert_eq!(pt.read_unaligned(), POINT { x: 150, y: -60 });
            assert_eq!(transform_point(pt, -1, -5), TRUE);
            assert_eq!(pt.read_unaligned(), POINT { x: 150, y: -60 });
            assert_eq!((pt_raw[0], pt_raw[9]), (0x5a, 0x5a));

            assert_eq!(transform_point(null_mut(), ctx96, ctx192), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(transform_point(pt, bad_ctx, ctx192), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(transform_point(pt, ctx96, bad_dpi), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mut rc_raw = [0x5au8; 20];
            let rc = rc_raw.as_mut_ptr().add(1).cast::<RECT>();
            rc.write_unaligned(RECT::new(10, -20, 110, 80));
            assert_eq!(transform_rect(rc, ctx96, ctx192), TRUE);
            assert_eq!(rc.read_unaligned(), RECT::new(20, -40, 220, 160));
            assert_eq!(transform_rect(rc, -4, -4), TRUE);
            assert_eq!(rc.read_unaligned(), RECT::new(20, -40, 220, 160));
            assert_eq!((rc_raw[0], rc_raw[17]), (0x5a, 0x5a));

            assert_eq!(transform_rect(null_mut(), ctx96, ctx192), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(transform_rect(rc, ctx96, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        }
    }

    #[test]
    fn himetric_scale_and_owner_monitor_rect_validate() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let saved = misc::SetThreadDpiAwarenessContext(-4);
            let mut sx_raw = [0x5au8; 8];
            let mut sy_raw = [0x5au8; 8];
            let sx = sx_raw.as_mut_ptr().add(1).cast::<u32>();
            let sy = sy_raw.as_mut_ptr().add(1).cast::<u32>();
            sx.write_unaligned(99);
            sy.write_unaligned(99);

            assert_eq!(
                get_himetric_scale_factor_from_pixel_location(0, 0, sx, sy),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                get_himetric_scale_factor_from_pixel_location(1, 0, null_mut(), sy),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                get_himetric_scale_factor_from_pixel_location(1, 0, sx, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!((sx.read_unaligned(), sy.read_unaligned()), (99, 99));

            assert_eq!(
                get_himetric_scale_factor_from_pixel_location(1, 0, sx, sy),
                TRUE
            );
            assert_eq!((sx.read_unaligned(), sy.read_unaligned()), (1, 1));
            assert_eq!(
                (sx_raw[0], sx_raw[5], sy_raw[0], sy_raw[5]),
                (0x5a, 0x5a, 0x5a, 0x5a)
            );

            // #2559 is already wired to win32u::NtUserGetOwnerTransformedMonitorRect.
            let pm2 = make_window_under("rt_u_scale_2559", -4);
            let hmon = monitor::MonitorFromWindow(pm2, 1);
            let mut rect = RECT::default();
            assert_eq!(
                win32u::NtUserGetOwnerTransformedMonitorRect(pm2, hmon, 0, &mut rect),
                1
            );
            assert_eq!(rect, monitor::primary_rect());
            assert_eq!(
                win32u::NtUserGetOwnerTransformedMonitorRect(null_mut(), hmon, 0, &mut rect),
                0
            );
            assert_eq!(
                win32u::NtUserGetOwnerTransformedMonitorRect(pm2, 0, 0, &mut rect),
                0
            );
            assert_eq!(
                win32u::NtUserGetOwnerTransformedMonitorRect(pm2, hmon, 1, &mut rect),
                0
            );
            assert_eq!(window::DestroyWindow(pm2), TRUE);
            misc::SetThreadDpiAwarenessContext(saved);
        }
    }

    #[test]
    fn gdi_scaled_window_dpi_owner_session_base_units_and_checkbox() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let saved = misc::SetThreadDpiAwarenessContext(-4);
            let proc_ctx = misc::GetDpiAwarenessContextForProcess(null_mut()) as u32;
            let expected_proc_gdi = ((proc_ctx & DPI_GDI_SCALED_MASK) == DPI_GDI_SCALED) as BOOL;
            assert_eq!(is_current_process_gdi_scaled_x(), expected_proc_gdi);

            let pm1 = make_window_under("rt_u_scale_pm1", -3);
            let pm2 = make_window_under("rt_u_scale_pm2", -4);
            let unaware = make_window_under("rt_u_scale_unaware", -1);
            let sys_win = make_window_under("rt_u_scale_sys", -2);
            let gdi_win = make_window_under("rt_u_scale_gdi", -5);

            // Thread context does not flip process GDI-scaled bit.
            let prev_t = misc::SetThreadDpiAwarenessContext(-5);
            assert_eq!(is_current_process_gdi_scaled_x(), expected_proc_gdi);
            misc::SetThreadDpiAwarenessContext(prev_t);

            assert_eq!(is_window_gdi_scaled_x(gdi_win), TRUE);
            assert_eq!(is_window_gdi_scaled_x(pm2), FALSE);
            assert_eq!(is_window_gdi_scaled_x(unaware), FALSE);
            assert_eq!(is_window_gdi_scaled_x(window::DESKTOP_HWND as HWND), FALSE);
            assert_eq!(is_window_gdi_scaled_x(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let proc_dpi = win32u::NtUserGetDpiForCurrentProcess();
            let forced_dpi = if proc_dpi == 144 { 192 } else { 144 };
            assert_eq!(win32u::NtUserForceWindowToDpiForTest(pm1, forced_dpi), TRUE);
            assert_eq!(win32u::NtUserForceWindowToDpiForTest(pm2, forced_dpi), TRUE);

            assert_eq!(window::GetDpiForWindow(pm1), forced_dpi);
            assert_eq!(get_window_dpi(pm1), proc_dpi);
            assert_eq!(input::enable_child_window_dpi_message(pm1, TRUE), 1);
            assert_eq!(get_window_dpi(pm1), forced_dpi);
            assert_eq!(get_window_dpi(pm2), forced_dpi);
            assert_eq!(get_window_dpi(unaware), 96);
            assert_eq!(get_window_dpi(sys_win), window::dpi());
            assert_eq!(get_window_dpi(gdi_win), 96);
            assert_eq!(get_window_dpi(window::DESKTOP_HWND as HWND), window::dpi());
            assert_eq!(get_window_dpi(null_mut()), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mut expected_pid = 0u32;
            assert_ne!(window::GetWindowThreadProcessId(pm2, &mut expected_pid), 0);
            assert_eq!(get_real_window_owner(pm2), expected_pid);
            assert_eq!(get_real_window_owner(null_mut()), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // #2713 GetDpiForSession is unaffected by thread awareness (-1).
            let session_dpi = get_dpi_for_session();
            assert_eq!(session_dpi, window::dpi());
            let prev_u = misc::SetThreadDpiAwarenessContext(-1);
            assert_eq!(window::GetDpiForSystem(), 96);
            assert_eq!(get_dpi_for_session(), session_dpi);
            let units_at_96 = dialog::GetDialogBaseUnits();
            assert_eq!(get_dialog_base_units_96(), units_at_96);
            misc::SetThreadDpiAwarenessContext(-4);
            assert_eq!(get_dialog_base_units_96(), units_at_96);
            assert_ne!(units_at_96 & 0xffff, 0);
            assert_ne!(units_at_96 >> 16, 0);
            misc::SetThreadDpiAwarenessContext(prev_u);

            // #2714 GetOemCheckboxSize matches NtUserGetOemBitmapSize(0x48).
            let mut expected_sz = gdi32::SIZE { cx: 0, cy: 0 };
            assert_eq!(
                win32u::NtUserGetOemBitmapSize(OBI_CHECKBOXES, &mut expected_sz),
                TRUE
            );
            let packed = get_oem_checkbox_size();
            assert_eq!((packed & 0xffff_ffff) as i32, expected_sz.cx);
            assert_eq!((packed >> 32) as i32, expected_sz.cy);
            assert!(expected_sz.cx > 0 && expected_sz.cy > 0);

            for h in [pm1, pm2, unaware, sys_win, gdi_win] {
                assert_eq!(window::DestroyWindow(h), TRUE);
            }
            assert_eq!(is_window_gdi_scaled_x(gdi_win), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(get_window_dpi(pm2), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(get_real_window_owner(pm2), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            misc::SetThreadDpiAwarenessContext(saved);
        }
    }
}
