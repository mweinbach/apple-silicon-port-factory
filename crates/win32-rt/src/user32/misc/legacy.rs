//! Legacy USER operations with no OS-wide side effects. Signatures from
//! Wine 12 dlls/user32/{misc,lstr,sysparams}.c and winuser.h.

use super::*;
use crate::misc::gdi32 as gdi;
use std::sync::atomic::{AtomicBool, AtomicU32};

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

static GHOSTING_DISABLED: AtomicBool = AtomicBool::new(false);

pub(crate) fn disable_process_windows_ghosting() {
    GHOSTING_DISABLED.store(true, Ordering::Release);
}

pub(crate) fn is_process_windows_ghosting_disabled() -> bool {
    GHOSTING_DISABLED.load(Ordering::Acquire)
}

pub unsafe extern "win64" fn DisableProcessWindowsGhosting() {
    disable_process_windows_ghosting();
    log::trace!("DisableProcessWindowsGhosting: guest window ghosting disabled");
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

// Windows NT / ReactOS USER32 MBToWCSEx & WCSToMBEx: code-page string
// conversion helpers with optional LMEM_FIXED (process heap) allocation.
pub unsafe extern "win64" fn MBToWCSEx(
    code_page: u16,
    src: LPCSTR,
    src_len: i32,
    dst: *mut LPWSTR,
    dst_len: i32,
    allocate: BOOL,
) -> i32 {
    if src.is_null() || dst.is_null() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if !guest::valid(dst as usize, std::mem::size_of::<LPWSTR>(), allocate != FALSE) {
        set_error(e::NOACCESS);
        return 0;
    }
    if src_len == 0 {
        return 0;
    }
    let in_len = if src_len < 0 { -1 } else { src_len };
    let cp = u32::from(code_page);
    if allocate != FALSE {
        let needed = crate::kernel32::string::MultiByteToWideChar(
            cp,
            0,
            src,
            in_len,
            std::ptr::null_mut(),
            0,
        );
        if needed <= 0 {
            return 0;
        }
        let alloc_units = if in_len < 0 {
            needed as usize
        } else {
            (needed as usize).saturating_add(1)
        };
        let Some(bytes) = alloc_units.checked_mul(2) else {
            set_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return 0;
        };
        let mem = crate::kernel32::memory::LocalAlloc(0, bytes) as LPWSTR;
        if mem.is_null() {
            return 0;
        }
        let written = crate::kernel32::string::MultiByteToWideChar(
            cp,
            0,
            src,
            in_len,
            mem,
            alloc_units as i32,
        );
        if written <= 0 {
            crate::kernel32::memory::LocalFree(mem.cast());
            return 0;
        }
        if in_len > 0 {
            mem.add(written as usize).write_unaligned(0);
        }
        dst.write_unaligned(mem);
        written
    } else {
        if dst_len < 0 {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        if dst_len == 0 {
            return crate::kernel32::string::MultiByteToWideChar(
                cp,
                0,
                src,
                in_len,
                std::ptr::null_mut(),
                0,
            );
        }
        let out_buf = dst.read_unaligned();
        if out_buf.is_null() {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        let Some(out_bytes) = (dst_len as usize).checked_mul(2) else {
            set_error(e::INVALID_PARAMETER);
            return 0;
        };
        if !guest::valid(out_buf as usize, out_bytes, true) {
            set_error(e::NOACCESS);
            return 0;
        }
        crate::kernel32::string::MultiByteToWideChar(cp, 0, src, in_len, out_buf, dst_len)
    }
}

pub unsafe extern "win64" fn WCSToMBEx(
    code_page: u16,
    src: LPCWSTR,
    src_len: i32,
    dst: *mut LPSTR,
    dst_len: i32,
    allocate: BOOL,
) -> i32 {
    if src.is_null() || dst.is_null() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if !guest::valid(dst as usize, std::mem::size_of::<LPSTR>(), allocate != FALSE) {
        set_error(e::NOACCESS);
        return 0;
    }
    if src_len == 0 {
        return 0;
    }
    let in_len = if src_len < 0 { -1 } else { src_len };
    let cp = u32::from(code_page);
    if allocate != FALSE {
        let needed = crate::kernel32::string::WideCharToMultiByte(
            cp,
            0,
            src,
            in_len,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if needed <= 0 {
            return 0;
        }
        let alloc_bytes = if in_len < 0 {
            needed as usize
        } else {
            (needed as usize).saturating_add(1)
        };
        let mem = crate::kernel32::memory::LocalAlloc(0, alloc_bytes) as LPSTR;
        if mem.is_null() {
            return 0;
        }
        let written = crate::kernel32::string::WideCharToMultiByte(
            cp,
            0,
            src,
            in_len,
            mem,
            alloc_bytes as i32,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if written <= 0 {
            crate::kernel32::memory::LocalFree(mem.cast());
            return 0;
        }
        if in_len > 0 {
            mem.add(written as usize).write(0);
        }
        dst.write_unaligned(mem);
        written
    } else {
        if dst_len < 0 {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        if dst_len == 0 {
            return crate::kernel32::string::WideCharToMultiByte(
                cp,
                0,
                src,
                in_len,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
            );
        }
        let out_buf = dst.read_unaligned();
        if out_buf.is_null() {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        if !guest::valid(out_buf as usize, dst_len as usize, true) {
            set_error(e::NOACCESS);
            return 0;
        }
        crate::kernel32::string::WideCharToMultiByte(
            cp,
            0,
            src,
            in_len,
            out_buf,
            dst_len,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn set_process_windows_ghosting_disabled_for_test(disabled: bool) {
        GHOSTING_DISABLED.store(disabled, Ordering::Release);
    }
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

    #[test]
    fn mb_and_wcs_ex_convert_in_place_and_allocate_unaligned_slots() {
        unsafe {
            assert_eq!(MBToWCSEx(65001, std::ptr::null(), -1, std::ptr::null_mut(), 0, FALSE), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(WCSToMBEx(65001, std::ptr::null(), -1, std::ptr::null_mut(), 0, FALSE), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let utf8 = b"Hi\xC3\xA9\0";
            let mut slot_bytes = [0xa5u8; 10];
            let unaligned_wptr = slot_bytes.as_mut_ptr().add(1).cast::<LPWSTR>();
            let n = MBToWCSEx(65001, utf8.as_ptr(), -1, unaligned_wptr, 0, TRUE);
            assert_eq!(n, 4); // 'H', 'i', U+00E9, NUL
            assert_eq!((slot_bytes[0], slot_bytes[9]), (0xa5, 0xa5));
            let wptr = unaligned_wptr.read_unaligned();
            assert!(!wptr.is_null());
            assert_eq!(
                [
                    wptr.read_unaligned(),
                    wptr.add(1).read_unaligned(),
                    wptr.add(2).read_unaligned(),
                    wptr.add(3).read_unaligned(),
                ],
                [b'H' as u16, b'i' as u16, 0x00e9, 0]
            );

            // Caller-provided buffer conversion via WCSToMBEx (non-allocating).
            let mut mb_buf = [0u8; 8];
            let mut mb_ptr = mb_buf.as_mut_ptr();
            let mb_need = WCSToMBEx(65001, wptr, 3, &mut mb_ptr, 0, FALSE);
            assert_eq!(mb_need, 4);
            let mb_written = WCSToMBEx(65001, wptr, 3, &mut mb_ptr, 8, FALSE);
            assert_eq!(mb_written, 4);
            assert_eq!(&mb_buf[..4], b"Hi\xC3\xA9");

            // Allocating WCSToMBEx with explicit length NUL-terminates the heap buffer.
            let mut out_slot = [0x5au8; 10];
            let unaligned_aptr = out_slot.as_mut_ptr().add(1).cast::<LPSTR>();
            let alloc_n = WCSToMBEx(65001, wptr, 3, unaligned_aptr, 0, TRUE);
            assert_eq!(alloc_n, 4);
            let aptr = unaligned_aptr.read_unaligned();
            assert!(!aptr.is_null());
            assert_eq!(std::slice::from_raw_parts(aptr, 5), b"Hi\xC3\xA9\0");
            assert_eq!((out_slot[0], out_slot[9]), (0x5a, 0x5a));

            assert!(crate::kernel32::memory::LocalFree(aptr.cast()).is_null());
            assert!(crate::kernel32::memory::LocalFree(wptr.cast()).is_null());
        }
    }
}
