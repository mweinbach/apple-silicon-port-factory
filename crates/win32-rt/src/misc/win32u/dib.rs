//! Win32k DIB system calls. Adapted from Wine 12.0-rc2 include/ntgdi.h,
//! dlls/win32u/dib.c and dlls/gdi32/{dc,objects}.c. Copyright 1993, 1994
//! Alexandre Julliard, 1997 Bertho A. Stultiens, 1999 Huw D M Davies,
//! 2021 Jacek Caban for CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;

const CBM_INIT: u32 = 4;
const OBJ_BITMAP: u32 = 7;

/// Zero byte counts are implicit lengths at the Wine GDI32 boundary. With
/// explicit limits the header, optional palette/masks and all touched scan
/// lines must fit before a handle is allocated or a destination is changed.
unsafe fn valid_transfer(
    info: *const u8,
    usage: u32,
    max_info: u32,
    max_bits: u32,
    scans: Option<u32>,
) -> bool {
    if !gdi32::dib_transfer_range(info, usage, max_info, max_bits, scans) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    true
}

pub unsafe extern "win64" fn NtGdiCreateDIBitmapInternal(
    hdc: usize,
    width: i32,
    height: i32,
    init: u32,
    bits: *const u8,
    info: *const u8,
    usage: u32,
    max_info: u32,
    max_bits: u32,
    flags: u32,
    transform: HANDLE,
) -> usize {
    if flags != 0 || !transform.is_null() {
        log::warn!("NtGdiCreateDIBitmapInternal: unsupported flags {flags:#x} or color transform");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    if init & CBM_INIT != 0
        && !valid_transfer(info, usage, max_info, max_bits, Some(height.unsigned_abs()))
    {
        return 0;
    }
    gdi32::create_dibitmap_internal(hdc, width, height, init, bits, info, usage)
}

pub unsafe extern "win64" fn NtGdiSetDIBitsToDeviceInternal(
    hdc: usize,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    x_src: i32,
    y_src: i32,
    start: u32,
    lines: u32,
    bits: *const u8,
    info: *const u8,
    usage: u32,
    max_bits: u32,
    max_info: u32,
    transform_coords: BOOL,
    transform: HANDLE,
) -> i32 {
    if transform_coords != FALSE {
        log::warn!("NtGdiSetDIBitsToDeviceInternal: coordinate transformation is unavailable");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    if bits.is_null() || !valid_transfer(info, usage, max_info, max_bits, Some(lines)) {
        return 0;
    }
    if !transform.is_null() {
        // The Wine GDI32 SetDIBits caller passes a bitmap in the last
        // slot with exactly zero geometry. Never reinterpret a color
        // transform or any ordinary destination transfer as a bitmap.
        let bitmap = transform as usize;
        if (x, y, width, height, x_src, y_src) != (0, 0, 0, 0, 0, 0)
            || gdi32::GetObjectType(bitmap) != OBJ_BITMAP
        {
            log::warn!("NtGdiSetDIBitsToDeviceInternal: unsupported color transform or invalid SetDIBits call");
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return 0;
        }
        return gdi32::SetDIBits(hdc, bitmap, start, lines, bits, info, usage);
    }
    gdi32::SetDIBitsToDevice(
        hdc, x, y, width, height, x_src, y_src, start, lines, bits, info, usage,
    )
}

pub unsafe extern "win64" fn NtGdiStretchDIBitsInternal(
    hdc: usize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    x_src: i32,
    y_src: i32,
    width_src: i32,
    height_src: i32,
    bits: *const u8,
    info: *const u8,
    usage: u32,
    rop: u32,
    max_info: u32,
    max_bits: u32,
    transform: HANDLE,
) -> i32 {
    if !transform.is_null() {
        log::warn!("NtGdiStretchDIBitsInternal: color transformation is unavailable");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    // StretchDIBits accepts the two size limits in the opposite order
    // from SetDIBitsToDevice, and may address the entire source image.
    if bits.is_null() || !valid_transfer(info, usage, max_info, max_bits, None) {
        return 0;
    }
    gdi32::StretchDIBits(
        hdc, x, y, width, height, x_src, y_src, width_src, height_src, bits, info, usage, rop,
    )
}

// Wine 12.0-rc2 dlls/win32u/brush.c, Copyright 1993, 1994 Alexandre
// Julliard (LGPL-2.1-or-later). The normal creation path takes a snapshot
// of either a bitmap or packed DIB. Legacy 8x8 and pen modes are separate.
pub unsafe extern "win64" fn NtGdiCreatePatternBrushInternal(
    bitmap: usize,
    pen: BOOL,
    is_8x8: BOOL,
) -> usize {
    if pen != FALSE || is_8x8 != FALSE {
        log::warn!(
            "NtGdiCreatePatternBrushInternal: unsupported pen {pen} or legacy 8x8 {is_8x8} mode"
        );
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    gdi32::CreatePatternBrush(bitmap)
}

pub unsafe extern "win64" fn NtGdiCreateDIBBrush(
    data: *const u8,
    usage: u32,
    size: u32,
    is_8x8: BOOL,
    pen: BOOL,
    _client: *const c_void,
) -> usize {
    if pen != FALSE || is_8x8 != FALSE {
        log::warn!("NtGdiCreateDIBBrush: unsupported pen {pen} or legacy 8x8 {is_8x8} mode");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    // _client is the caller's original HGLOBAL or source address. Read
    // only the checked packed bytes at data, never that opaque token.
    gdi32::create_dib_brush(data, usage, size)
}

/// Mode zero retrieves the retained pattern directly. The optional reserved
/// BOOL is not an output in this mode (Wine 12.0-rc2 dlls/win32u/brush.c).
pub unsafe extern "win64" fn NtGdiIcmBrushInfo(
    _hdc: usize,
    brush: usize,
    info: *mut u8,
    bits: *mut u8,
    bits_size: *mut u32,
    usage: *mut u32,
    _reserved: *mut BOOL,
    mode: u32,
) -> BOOL {
    if mode != 0 {
        log::warn!("NtGdiIcmBrushInfo: unsupported color conversion mode {mode}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    gdi32::icm_brush_info(brush, info, bits, bits_size, usage)
}
