//! GDI palette ICM, bitmap color-space, and info-DC `NtGdi*` syscalls:
//! - `NtGdiColorCorrectPalette`
//! - `NtGdiGetColorSpaceforBitmap`
//! - `NtGdiMakeInfoDC`
//!
//! Win64 signatures and enums follow mingw-w64 `ntgdi.h`
//! (`COLORPALETTEINFO { ColorPaletteQuery, ColorPaletteSet }`,
//! `NtGdiGetColorSpaceforBitmap`, `NtGdiCreateDIBSection`,
//! `NtGdiMakeInfoDC`) and Microsoft Learn (`CreateIC`).

use crate::misc::gdi32::{self, guest_buffer};
use crate::types::{err, BOOL, FALSE};

const OBJ_DC: u32 = 3;
const OBJ_PAL: u32 = 5;
const OBJ_MEMDC: u32 = 10;
const OBJ_ENHMETADC: u32 = 12;

const COLOR_PALETTE_QUERY: u32 = 0;
const COLOR_PALETTE_SET: u32 = 1;

unsafe fn is_valid_dc(hdc: usize) -> bool {
    matches!(
        gdi32::GetObjectType(hdc),
        OBJ_DC | OBJ_MEMDC | OBJ_ENHMETADC
    )
}

/// `ntgdi.h` `NtGdiColorCorrectPalette(HDC, HPALETTE, ULONG, ULONG, PALETTEENTRY*, ULONG) -> ULONG`:
/// queries (`ColorPaletteQuery = 0`) or updates (`ColorPaletteSet = 1`) a
/// validated slice of `PALETTEENTRY` records on a live `HPALETTE` for a valid
/// DC. Returns the number of entries read or written, or `0` on failure.
pub unsafe extern "win64" fn NtGdiColorCorrectPalette(
    hdc: usize,
    hpal: usize,
    first_entry: u32,
    number_of_entries: u32,
    pal_entry: *mut u8,
    command: u32,
) -> u32 {
    if !is_valid_dc(hdc) || gdi32::GetObjectType(hpal) != OBJ_PAL {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    if command > COLOR_PALETTE_SET {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let total = gdi32::GetPaletteEntries(hpal, 0, 0, std::ptr::null_mut());
    if total == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    let Some(end) = first_entry.checked_add(number_of_entries) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    if number_of_entries == 0 || end > total {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(bytes) = (number_of_entries as usize).checked_mul(4) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let writable = command == COLOR_PALETTE_QUERY;
    if !guest_buffer(pal_entry, bytes, writable) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    match command {
        COLOR_PALETTE_QUERY => {
            gdi32::GetPaletteEntries(hpal, first_entry, number_of_entries, pal_entry)
        }
        COLOR_PALETTE_SET => {
            // Reject mutating the stock default palette.
            let default_pal = gdi32::GetStockObject(15); // DEFAULT_PALETTE
            if hpal == default_pal {
                crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
                return 0;
            }
            gdi32::SetPaletteEntries(hpal, first_entry, number_of_entries, pal_entry)
        }
        _ => unreachable!(),
    }
}

/// `ntgdi.h` `NtGdiGetColorSpaceforBitmap(HBITMAP hsurf) -> ULONG_PTR`:
/// returns the `dwColorSpace` value associated with `hsurf` (populated by
/// `NtGdiCreateDIBSection`), or `0` if none is attached or `hsurf` is invalid.
pub unsafe extern "win64" fn NtGdiGetColorSpaceforBitmap(hsurf: usize) -> usize {
    match gdi32::bitmap_color_space(hsurf) {
        Some(cs) => cs,
        None => {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
            0
        }
    }
}

/// `ntgdi.h` `NtGdiMakeInfoDC(HDC hdc, BOOL bSet) -> BOOL`: transitions a
/// direct display or printer DC into (`bSet != FALSE`) or back out of
/// (`bSet == FALSE`) temporary information-DC mode. Permanent `CreateIC`
/// contexts, memory DCs, and metafile DCs cannot be converted.
pub unsafe extern "win64" fn NtGdiMakeInfoDC(hdc: usize, b_set: BOOL) -> BOOL {
    gdi32::make_info_dc(hdc, b_set != FALSE)
}
