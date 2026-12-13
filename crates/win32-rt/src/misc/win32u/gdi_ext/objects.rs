//! GDI object adapters with Win64 layouts from ntgdi.h and winddi.h.
use super::*;
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, OnceLock};

#[derive(Clone, Copy)]
#[repr(C)]
struct PatRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    brush: usize,
}
const _: () = assert!(std::mem::size_of::<PatRect>() == 24);

pub unsafe extern "win64" fn NtGdiPolyPatBlt(
    hdc: usize,
    rop: u32,
    records: *const u8,
    count: u32,
    mode: u32,
) -> BOOL {
    const OBJ_BRUSH: u32 = 2;
    if mode != 0 {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if gdi32::GetCurrentObject(hdc, OBJ_BRUSH) == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let records = records.cast::<PatRect>();
    let count = count as usize;
    if !guest_buffer(records, count, false) {
        return invalid_parameter();
    }
    // Capture the entire list. Callers may store it in the destination DIB.
    let mut batch = Vec::new();
    if batch.try_reserve_exact(count).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    for i in 0..count {
        let r = records.add(i).read_unaligned();
        if gdi32::GetObjectType(r.brush) != OBJ_BRUSH {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        }
        batch.push(r);
    }
    for r in batch {
        if gdi32::pat_blt_with_brush(hdc, r.brush, r.x, r.y, r.width, r.height, rop) == FALSE {
            return FALSE;
        }
    }
    TRUE
}

fn indexed_palettes() -> MutexGuard<'static, HashSet<usize>> {
    static ALL: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    ALL.get_or_init(Default::default).lock().unwrap()
}

pub unsafe extern "win64" fn NtGdiEngCreatePalette(
    mode: u32,
    count: u32,
    colors: *const u32,
    _red: u32,
    _green: u32,
    _blue: u32,
) -> usize {
    const PAL_INDEXED: u32 = 1;
    if mode != PAL_INDEXED {
        // Direct/bitfield palettes require a driver association.
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    if count == 0 || count > u16::MAX as u32 || !guest_buffer(colors, count as usize, false) {
        invalid_parameter();
        return 0;
    }
    let mut handles = indexed_palettes();
    let mut logical = Vec::new();
    if handles.try_reserve(1).is_err() || logical.try_reserve_exact(1 + count as usize).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    // LOGPALETTE starts with two WORDs. Only the low three bytes of each
    // PAL_INDEXED color are part of the RGB value. The high byte is not
    // a set of logical-palette flags.
    logical.push((count << 16) | 0x300);
    for i in 0..count as usize {
        logical.push(colors.add(i).read_unaligned() & 0x00ff_ffff);
    }
    let handle = gdi32::CreatePalette(logical.as_ptr().cast());
    if handle != 0 {
        handles.insert(handle);
    }
    handle
}

pub unsafe extern "win64" fn NtGdiEngDeletePalette(handle: usize) -> BOOL {
    let mut handles = indexed_palettes();
    if !handles.contains(&handle) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = gdi32::DeleteObject(handle);
    if removed != FALSE || gdi32::GetObjectType(handle) == 0 {
        handles.remove(&handle);
    }
    removed
}

pub unsafe extern "win64" fn NtGdiSetIcmMode(hdc: usize, command: u32, mode: u32) -> BOOL {
    const ICM_SET_MODE: u32 = 1;
    if command != ICM_SET_MODE || !matches!(mode, 1 | 2) {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    BOOL::from(gdi32::SetICMMode(hdc, mode as i32) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_palette_round_trips_real_entries_without_flags() {
        unsafe {
            let mut input = [0u8; 9];
            let colors = input.as_mut_ptr().add(1).cast::<u32>();
            colors.write_unaligned(0x7f332211);
            colors.add(1).write_unaligned(0x80554433);
            assert_eq!(NtGdiEngCreatePalette(1, 0, colors, 0, 0, 0), 0);
            assert_eq!(NtGdiEngCreatePalette(2, 2, colors, 0, 0, 0), 0);
            let handle = NtGdiEngCreatePalette(1, 2, colors, 0, 0, 0);
            assert_ne!(handle, 0);
            input.fill(0);
            let mut out = [0u32; 3];
            assert_eq!(
                gdi32::GetPaletteEntries(handle, 0, 2, out.as_mut_ptr().cast()),
                2
            );
            assert_eq!(out, [0x332211, 0x554433, 0]);
            assert_eq!(NtGdiEngDeletePalette(handle), TRUE);
            assert_eq!(
                gdi32::GetPaletteEntries(handle, 0, 2, out.as_mut_ptr().cast()),
                0
            );
            assert_eq!(NtGdiEngDeletePalette(handle), FALSE);
        }
    }

    #[test]
    fn brush_batches_validate_first_and_leave_the_selected_brush_alone() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let image = gdi32::CreateBitmap(8, 4, 1, 32, std::ptr::null());
            let old = gdi32::SelectObject(dc, image);
            let selected = gdi32::GetCurrentObject(dc, 2);
            let red = gdi32::CreateSolidBrush(0x0000ff);
            let colors = [0xff00ff00u32, 0xff0000ff];
            let tile = gdi32::CreateBitmap(2, 1, 1, 32, colors.as_ptr().cast());
            let pattern = gdi32::CreatePatternBrush(tile);
            assert_ne!(selected, 0);
            assert_ne!(pattern, 0);
            assert_eq!(gdi32::DeleteObject(tile), TRUE);
            let mut bytes = [0u8; 49];
            let batch = bytes.as_mut_ptr().add(1).cast::<PatRect>();
            batch.write_unaligned(PatRect {
                x: 0,
                y: 1,
                width: 3,
                height: 2,
                brush: red,
            });
            let second = PatRect {
                x: 4,
                y: 0,
                width: 5,
                height: 3,
                brush: pattern,
            };
            batch.add(1).write_unaligned(PatRect {
                brush: image,
                ..second
            });
            let before = gdi32::GetPixel(dc, 1, 2);
            assert_eq!(NtGdiPolyPatBlt(dc, 0xf00021, batch.cast(), 2, 0), FALSE);
            assert_eq!(gdi32::GetPixel(dc, 1, 2), before);
            batch.add(1).write_unaligned(second);
            assert_eq!(NtGdiPolyPatBlt(dc, 0xf00021, batch.cast(), 2, 1), FALSE);
            assert_eq!(NtGdiPolyPatBlt(dc, 0xcc0020, batch.cast(), 2, 0), FALSE);
            assert_eq!(NtGdiPolyPatBlt(dc, 0xf00021, batch.cast(), 2, 0), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 1, 2), 0xff);
            assert_eq!(gdi32::GetPixel(dc, 4, 2), 0xff00);
            assert_eq!(gdi32::GetPixel(dc, 5, 2), 0xff0000);
            assert_eq!(gdi32::GetCurrentObject(dc, 2), selected);
            assert_eq!(gdi32::DeleteObject(red), TRUE);
            assert_eq!(gdi32::DeleteObject(pattern), TRUE);
            assert_eq!(gdi32::SelectObject(dc, old), image);
            assert_eq!(gdi32::DeleteObject(image), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn icm_mode_updates_the_public_dc_and_rejects_calibration() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            assert_eq!(NtGdiSetIcmMode(dc, 1, 1), TRUE);
            assert_eq!(gdi32::SetICMMode(dc, 3), 1);
            assert_eq!(NtGdiSetIcmMode(dc, 1, 2), TRUE);
            assert_eq!(gdi32::SetICMMode(dc, 3), 2);
            assert_eq!(NtGdiSetIcmMode(dc, 2, 1), FALSE);
            assert_eq!(gdi32::SetICMMode(dc, 3), 2);
            assert_eq!(NtGdiSetIcmMode(dc, 1, 1), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }
}
