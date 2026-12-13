//! Legacy USER operations with no OS-wide side effects. Signatures from
//! Wine 12 dlls/user32/{misc,lstr,sysparams}.c and winuser.h.

use super::*;
use crate::misc::gdi32 as gdi;
use std::sync::atomic::AtomicU32;

// user32/lstr.c: a variable-width code page cannot be applied to a
// Unicode string with these legacy entry points. Preserve last error.
pub unsafe extern "win64" fn CharNextExW(_cp: u16, _current: LPCWSTR, _flags: u32) -> LPWSTR {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CharPrevExW(
    _cp: u16,
    _start: LPCWSTR,
    _current: LPCWSTR,
    _flags: u32,
) -> LPSTR {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn AlignRects(rect: *mut RECT, b: u32, c: u32, d: u32) -> BOOL {
    if !rect.is_null() && !guest::valid(rect as usize, std::mem::size_of::<RECT>(), true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let saved = crate::teb::last_error();
    log::warn!(
        "user32!AlignRects({rect:p}, {b:#x}, {c:#x}, {d:#x}): undocumented alignment contract is unavailable"
    );
    set_error(saved);
    FALSE
}

pub unsafe extern "win64" fn SetSysColorsTemp(
    pens: *const u32,
    brushes: *const usize,
    n: usize,
) -> usize {
    paint::set_sys_colors_temp(pens, brushes, n)
}

// Application compatibility flags are attached to legacy tasks. The
// runtime hosts a native Win64 process and never assigns a Win16 HTASK.
pub unsafe extern "win64" fn GetAppCompatFlags(_task: HANDLE) -> u32 {
    0
}

pub unsafe extern "win64" fn GetAppCompatFlags2(_task: HANDLE) -> u32 {
    0
}

pub unsafe extern "win64" fn IsImmersiveProcess(process: HANDLE) -> BOOL {
    // All runtime ProcessObj and ChildProcessObj instances represent
    // desktop processes. GetProcessId diagnoses inaccessible handles.
    crate::kernel32::process::GetProcessId(process);
    FALSE
}

pub unsafe extern "win64" fn LoadLocalFonts() {
    // The local font collection is already available to GDI. Materialize
    // the built-in UI and fixed-pitch faces through its normal font path.
    let saved = crate::teb::last_error();
    let dc = gdi::CreateCompatibleDC(0);
    if dc == 0 {
        return;
    }
    let mut metrics = std::mem::MaybeUninit::<gdi::TEXTMETRICW>::uninit();
    let mut ok = true;
    for index in [13, 16, 17] {
        let old = gdi::SelectObject(dc, gdi::GetStockObject(index));
        if old == 0 || gdi::GetTextMetricsW(dc, metrics.as_mut_ptr()) == FALSE {
            ok = false;
            break;
        }
        gdi::SelectObject(dc, old);
    }
    gdi::DeleteDC(dc);
    if ok {
        set_error(saved);
    }
}

pub unsafe extern "win64" fn DisableProcessWindowsGhosting() {
    // This guest has no separate ghost window manager. The original HWND
    // remains the only owner of its surface even if its queue hangs.
    // IsHungAppWindow must continue to report pump starvation.
    log::trace!("DisableProcessWindowsGhosting: guest window replacement disabled");
}

static DEBUG_LEVEL: AtomicU32 = AtomicU32::new(0);

pub unsafe extern "win64" fn SetDebugErrorLevel(level: u32) {
    DEBUG_LEVEL.store(level, Ordering::Relaxed);
}

pub(super) fn report_error(code: u32, kind: u32) {
    // The debug threshold only affects tracing, never SetLastError.
    if (1..=3).contains(&kind) && kind <= DEBUG_LEVEL.load(Ordering::Relaxed) {
        log::debug!("SetLastErrorEx({code:#x}, {kind})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn code_page_unicode_queries_and_desktop_process_contract() {
        unsafe {
            let units = [0x41u16, 0];
            crate::teb::set_last_error(12345);
            assert!(CharNextExW(932, units.as_ptr(), 0).is_null());
            assert!(CharPrevExW(932, units.as_ptr(), units.as_ptr().add(1), 0).is_null());
            assert_eq!(crate::teb::last_error(), 12345);
            assert_eq!(IsImmersiveProcess(usize::MAX as HANDLE), FALSE);
            assert_eq!(crate::teb::last_error(), 12345);
            assert_eq!(IsImmersiveProcess(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn diagnostic_level_preserves_explicit_thread_error() {
        unsafe {
            let level = DEBUG_LEVEL.load(Ordering::Relaxed);
            SetDebugErrorLevel(3);
            SetLastErrorEx(45, 2);
            SetDebugErrorLevel(level);
            assert_eq!(crate::teb::last_error(), 45);
        }
    }

    #[test]
    fn align_rects_validates_pointer_and_preserves_state() {
        unsafe {
            crate::teb::set_last_error(0x3344);
            assert_eq!(AlignRects(std::ptr::null_mut(), 0, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), 0x3344);
            let mut r = RECT::new(10, 20, 110, 120);
            assert_eq!(AlignRects(&mut r, 1, 0, 0), FALSE);
            assert_eq!(r, RECT::new(10, 20, 110, 120));
            assert_eq!(crate::teb::last_error(), 0x3344);
            assert_eq!(AlignRects(0x10usize as *mut RECT, 1, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
        }
    }

    #[test]
    fn sys_colors_temp_saves_and_restores_colors_and_brushes() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let orig0 = GetSysColor(0);
            let orig1 = GetSysColor(1);
            let orig_b0 = GetSysColorBrush(0);
            assert_eq!(
                SetSysColorsTemp(std::ptr::null(), std::ptr::null(), 0),
                0
            );
            assert_eq!(
                SetSysColorsTemp(std::ptr::null(), std::ptr::null(), 999),
                0
            );
            let b0 = gdi::CreateSolidBrush(0x0011_2233);
            let b1 = gdi::CreateSolidBrush(0x0044_5566);
            assert!(b0 != 0 && b1 != 0);
            let colors = [0x0011_2233u32, 0x0044_5566u32];
            let brushes = [b0, b1];
            let token = SetSysColorsTemp(colors.as_ptr(), brushes.as_ptr(), 2);
            assert_ne!(token, 0);
            assert_eq!(GetSysColor(0), 0x0011_2233);
            assert_eq!(GetSysColor(1), 0x0044_5566);
            assert_eq!(GetSysColorBrush(0), b0);
            assert_eq!(GetSysColorBrush(1), b1);
            // Nested temporary override and wrong restore token must be rejected.
            assert_eq!(SetSysColorsTemp(colors.as_ptr(), brushes.as_ptr(), 2), 0);
            assert_eq!(
                SetSysColorsTemp(std::ptr::null(), std::ptr::null(), token.wrapping_add(1)),
                0
            );
            assert_eq!(
                SetSysColorsTemp(std::ptr::null(), std::ptr::null(), token),
                1
            );
            assert_eq!(GetSysColor(0), orig0);
            assert_eq!(GetSysColor(1), orig1);
            assert_eq!(GetSysColorBrush(0), orig_b0);
            // Caller-supplied brushes remain owned by the caller.
            assert_eq!(gdi::GetObjectType(b0), 2);
            assert_eq!(gdi::GetObjectType(b1), 2);
            assert_eq!(gdi::DeleteObject(b0), TRUE);
            assert_eq!(gdi::DeleteObject(b1), TRUE);
        }
    }
}
