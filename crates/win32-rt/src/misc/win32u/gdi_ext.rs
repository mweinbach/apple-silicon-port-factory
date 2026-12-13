//! Native GDI entry points with no typed declaration in Wine 12's win32u.spec.
//! Win64 signatures follow System Informer's phnt/include/ntgdi.h. The public
//! wrappers share GDI32's object table, font selection and rendering paths.

use crate::misc::gdi32::{self, guest_buffer};
use crate::types::{err, BOOL, FALSE, LPCWSTR, TRUE};

pub(super) mod engine;
pub use engine::*;
mod objects;
pub use objects::*;

pub use crate::misc::gdi32::{
    DeleteColorSpace as NtGdiDeleteColorSpace, DrawEscape as NtGdiDrawEscape,
    GetCharacterPlacementW as NtGdiGetCharacterPlacementW, GetETM as NtGdiGetETM,
};

fn invalid_parameter() -> BOOL {
    crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    FALSE
}

pub unsafe extern "win64" fn NtGdiGetDCforBitmap(bitmap: usize) -> usize {
    gdi32::dc_for_bitmap(bitmap).unwrap_or(0)
}

pub unsafe extern "win64" fn NtGdiGetObjectBitmapHandle(brush: usize, usage: *mut u32) -> usize {
    const OBJ_BRUSH: u32 = 2;
    if !guest_buffer(usage, 1, true) {
        invalid_parameter();
        return 0;
    }
    // DIB patterns and a deleted source retain pixels, but no live HBITMAP.
    let (bitmap, format) = match gdi32::brush_bitmap(brush) {
        Some(info) => info,
        None if gdi32::GetObjectType(brush) == OBJ_BRUSH => (0, 0),
        None => return 0,
    };
    usage.write_unaligned(format);
    bitmap
}

pub unsafe extern "win64" fn NtGdiGetCharSet(hdc: usize) -> u32 {
    let Some((charset, codepage)) = gdi32::font_charset_and_codepage(hdc) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    (u32::from(charset) << 16) | (codepage & 0xffff)
}

pub unsafe extern "win64" fn NtGdiGetTextExtent(
    hdc: usize,
    text: LPCWSTR,
    count: i32,
    size: *mut gdi32::SIZE,
    flags: u32,
) -> BOOL {
    const GTEF_INDICES: u32 = 1;
    if count < 0 || flags & !GTEF_INDICES != 0 || !guest_buffer(size, 1, true) {
        return invalid_parameter();
    }
    if count == 0 {
        size.write_unaligned(gdi32::SIZE { cx: 0, cy: 0 });
        return TRUE;
    }
    if flags & GTEF_INDICES != 0 {
        gdi32::GetTextExtentPointI(hdc, text, count, size)
    } else {
        gdi32::GetTextExtentPoint32W(hdc, text, count, size)
    }
}

pub unsafe extern "win64" fn NtGdiGetGlyphIndicesWInternal(
    hdc: usize,
    text: LPCWSTR,
    count: i32,
    glyphs: *mut u16,
    mode: u32,
    subset: BOOL,
) -> u32 {
    const GDI_ERROR: u32 = u32::MAX;
    if subset != FALSE {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return GDI_ERROR;
    }
    if count == 0 && text.is_null() && glyphs.is_null() && mode == 0 {
        // OpenType maxp 0.5 and 1.0 both store numGlyphs after the version.
        let mut bytes = [0u8; 2];
        let table = u32::from_le_bytes(*b"maxp");
        if gdi32::GetFontData(hdc, table, 4, bytes.as_mut_ptr(), 2) != 2 {
            return GDI_ERROR;
        }
        return u32::from(u16::from_be_bytes(bytes));
    }
    if count <= 0 || mode & !1 != 0 {
        invalid_parameter();
        return GDI_ERROR;
    }
    gdi32::GetGlyphIndicesW(hdc, text, count, glyphs, mode)
}

pub unsafe extern "win64" fn NtGdiPolyTextOutW(
    hdc: usize,
    records: *const u8,
    count: u32,
    _codepage: u32,
) -> BOOL {
    // POLYTEXTW strings are already UTF-16 (or explicit glyph indices).
    let Ok(count) = i32::try_from(count) else {
        return invalid_parameter();
    };
    gdi32::PolyTextOutW(hdc, records, count)
}

pub unsafe extern "win64" fn NtGdiCreateColorSpace(input: *const u8) -> usize {
    // LOGCOLORSPACEEXW ends with a flags DWORD after LOGCOLORSPACEW.
    const LOGCOLORSPACEW: usize = 588;
    if !guest_buffer(input, LOGCOLORSPACEW + 4, false) {
        invalid_parameter();
        return 0;
    }
    if input.add(LOGCOLORSPACEW).cast::<u32>().read_unaligned() != 0 {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    gdi32::CreateColorSpaceW(input)
}

pub unsafe extern "win64" fn NtGdiSetColorSpace(hdc: usize, space: usize) -> BOOL {
    // The public API returns the previous space, including DEFAULT_COLORSPACE.
    BOOL::from(gdi32::SetColorSpace(hdc, space) != 0)
}

pub unsafe extern "win64" fn NtGdiGetFontResourceInfoInternalW(
    files: LPCWSTR,
    cwc: u32,
    file_count: u32,
    bytes: u32,
    size: *mut u32,
    out: *mut u8,
    kind: u32,
) -> BOOL {
    if file_count != 1 {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if !(2..=32768).contains(&cwc)
        || !guest_buffer(files, cwc as usize, false)
        || !guest_buffer(size, 1, true)
        || !guest_buffer(out, bytes as usize, true)
    {
        return invalid_parameter();
    }
    // Keep the public API's NUL-terminated read inside the counted span.
    let end = cwc as usize - 1;
    if files.add(end).read_unaligned() != 0 || (0..end).any(|i| files.add(i).read_unaligned() == 0)
    {
        return invalid_parameter();
    }
    let mut capacity = size.read_unaligned().min(bytes);
    let result = gdi32::GetFontResourceInfoW(files, &mut capacity, out, kind);
    size.write_unaligned(capacity);
    result
}

pub unsafe extern "win64" fn NtGdiCreateServerMetaFile(
    kind: u32,
    size: u32,
    bytes: *const u8,
    mm: u32,
    x: u32,
    y: u32,
) -> crate::types::HANDLE {
    gdi32::create_server_metafile(kind, size, bytes, mm, x, y)
}

pub unsafe extern "win64" fn NtGdiGetServerMetaFileBits(
    handle: crate::types::HANDLE,
    size: u32,
    bytes: *mut u8,
    kind: *mut u32,
    mm: *mut u32,
    x: *mut u32,
    y: *mut u32,
) -> u32 {
    gdi32::get_server_metafile_bits(handle, size, bytes, kind, mm, x, y)
}

#[cfg(test)]
mod tests;
