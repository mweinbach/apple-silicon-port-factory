//! Shell palette selection, based on Wine 12.0-rc2 dlls/shlwapi/ordinal.c,
//! shlwapi.spec, include/shlwapi.h and the native GDI palette implementation.
//! Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied,
//! 2001–2003 Jon Griffiths. SPDX-License-Identifier: LGPL-2.1-or-later.

use crate::kernel32::memory;
use crate::misc::gdi32;
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::ptr::null_mut;
use std::sync::OnceLock;

const OBJ_DC: u32 = 3;
const OBJ_MEMDC: u32 = 10;
const RASTERCAPS: i32 = 38;
const RC_PALETTE: i32 = 0x0100;
const DEFAULT_PALETTE: i32 = 15;

// SHCreateShellPalette's full table follows Wine's CreateHalftonePalette.
// Microsoft also specifies a default palette for a non-indexed DC. Check
// device capabilities independently of the currently selected bitmap.
// The caller owns a mutable copy of the stock palette.
// https://learn.microsoft.com/windows/win32/api/shlwapi/nf-shlwapi-shcreateshellpalette
// https://learn.microsoft.com/windows/win32/gdi/default-palette
pub unsafe extern "win64" fn SHCreateShellPalette(hdc: usize) -> usize {
    if hdc != 0 && !matches!(gdi32::GetObjectType(hdc), OBJ_DC | OBJ_MEMDC) {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_HANDLE);
        return 0;
    }
    if hdc == 0 || gdi32::GetDeviceCaps(hdc, RASTERCAPS) & RC_PALETTE != 0 {
        return gdi32::CreateHalftonePalette(hdc);
    }

    #[repr(C)]
    struct LogPalette {
        version: u16,
        count: u16,
        entries: [u32; 256],
    }
    let mut palette = LogPalette {
        version: 0x0300,
        count: 0,
        entries: [0; 256],
    };
    let stock = gdi32::GetStockObject(DEFAULT_PALETTE);
    let count = gdi32::GetPaletteEntries(stock, 0, 256, palette.entries.as_mut_ptr().cast());
    if count == 0 {
        return 0;
    }
    palette.count = count as u16;
    gdi32::CreatePalette(std::ptr::addr_of!(palette).cast())
}

const CMAP_SIZE: usize = 1 << 15;
const CMAP_POINTER: usize = std::mem::size_of::<*const u8>();

// A table index is a 5:5:5 RGB word (MSB red). Expand the three channels
// over the full 0–255 range, as GDI does for its RGB555 DIBs. Simply
// shifting would map white to 248 and choose a tinted system color instead.
// The SDK example RGB(0x30, 0x60, 0x40) selects position 6536.
fn colorref(index: usize) -> u32 {
    let red = (index >> 10) & 31;
    let green = (index >> 5) & 31;
    let blue = index & 31;
    let expand = |v: usize| (v * 255 / 31) as u32;
    expand(red) | (expand(green) << 8) | (expand(blue) << 16)
}

unsafe fn inverse_map() -> Result<*const u8, HRESULT> {
    // A borrowed pointer can live as long as this DLL. Allocate a private,
    // non-executable guest mapping and publish it only after write-protecting
    // all pages. No guest-visible pointer refers to the Rust allocator.
    static TABLE: OnceLock<usize> = OnceLock::new();
    if TABLE.get().is_none() {
        let palette = SHCreateShellPalette(0);
        if palette == 0 {
            return Err(E_OUTOFMEMORY);
        }
        if gdi32::GetPaletteEntries(palette, 0, 0, null_mut()) != 256 {
            gdi32::DeleteObject(palette);
            return Err(E_FAIL);
        }
        let buffer = memory::VirtualAlloc(
            null_mut(),
            CMAP_SIZE,
            memory::MEM_RESERVE | memory::MEM_COMMIT,
            memory::PAGE_READWRITE,
        );
        if buffer.is_null() {
            gdi32::DeleteObject(palette);
            return Err(E_OUTOFMEMORY);
        }
        for i in 0..CMAP_SIZE {
            let index = gdi32::GetNearestPaletteIndex(palette, colorref(i));
            buffer.cast::<u8>().add(i).write(index as u8);
        }
        gdi32::DeleteObject(palette);
        let mut old = 0;
        if memory::VirtualProtect(buffer, CMAP_SIZE, memory::PAGE_READONLY, &mut old) == 0 {
            memory::VirtualFree(buffer, 0, memory::MEM_RELEASE);
            return Err(E_FAIL);
        }
        if TABLE.set(buffer as usize).is_err() {
            memory::VirtualFree(buffer, 0, memory::MEM_RELEASE);
        }
    }
    let address = TABLE.get().copied().ok_or(E_FAIL)?;
    if memory::inaccessible(address, CMAP_SIZE, false).is_some() {
        return Err(E_FAIL);
    }
    Ok(address as *const u8)
}

// Wine 12's ordinal.c stub uses a 32-bit placeholder. Use the SDK contract
// for Win64: a pointer-sized output or a complete 32768-byte copy.
// https://learn.microsoft.com/windows/win32/api/shlwapi/nf-shlwapi-shgetinversecmap
pub unsafe extern "win64" fn SHGetInverseCMAP(map: *mut u8, cb_map: u32) -> HRESULT {
    if map.is_null() {
        return E_POINTER;
    }
    let size = cb_map as usize;
    if !matches!(size, CMAP_POINTER | CMAP_SIZE) {
        return E_INVALIDARG;
    }
    if map as usize <= u16::MAX as usize
        || memory::inaccessible(map as usize, size, true).is_some()
        || crate::heap::size(map.cast()).is_some_and(|n| size > n)
    {
        return E_POINTER;
    }
    let data = match inverse_map() {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if size == CMAP_POINTER {
        map.cast::<*const u8>().write_unaligned(data);
    } else {
        std::ptr::copy(data, map, CMAP_SIZE);
    }
    S_OK
}

// Wine 12 shlwapi.spec marks 548 as noname. The public SHAreIconsEqual
// conformance test checks the Win64 call shape and distinguishes images
// by dimensions, color and depth, including separately loaded handles.
// https://doxygen.reactos.org/db/dc4/SHAreIconsEqual_8c.html
// Compare both color and mask data in a single USER32 handle-table snapshot.
// Ordinal-only functions must stay invisible to the named-export scanner.
pub(super) unsafe extern "win64" fn SHAreIconsEqual(icon1: usize, icon2: usize) -> BOOL {
    BOOL::from(crate::user32::cursor::same_icon_data(icon1, icon2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FALSE, TRUE};

    const OBJ_PAL: u32 = 5;

    unsafe fn colors(palette: usize) -> Vec<u32> {
        let count = gdi32::GetPaletteEntries(palette, 0, 0, null_mut());
        let mut data = vec![0u8; count as usize * 4 + 2];
        let dest = data.as_mut_ptr().add(1);
        assert_eq!(gdi32::GetPaletteEntries(palette, 0, count, dest), count);
        assert_eq!((data[0], data[data.len() - 1]), (0, 0));
        (0..count as usize)
            .map(|i| dest.cast::<u32>().add(i).read_unaligned())
            .collect()
    }

    #[test]
    fn shell_palette_uses_full_halftone_for_no_dc_and_rejects_non_dc_handles() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(
                crate::lookup("shlwapi.dll", "SHCreateShellPalette"),
                Some(SHCreateShellPalette as *const ())
            );
            let full = SHCreateShellPalette(0);
            assert_eq!(gdi32::GetObjectType(full), OBJ_PAL);
            let raw = colors(full);
            assert_eq!(raw.len(), 256);
            let expected = gdi32::CreateHalftonePalette(0);
            assert_ne!(full, expected);
            assert_eq!(raw, colors(expected));
            assert_eq!(raw[0], 0);
            assert_eq!(raw[255], 0xffffff);
            assert_eq!(raw[135], 0x8000e0);
            assert_eq!(SHCreateShellPalette(full), 0);
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_INVALID_HANDLE
            );
            assert_eq!(gdi32::DeleteObject(expected), TRUE);
            assert_eq!(gdi32::DeleteObject(full), TRUE);
            assert_eq!(SHCreateShellPalette(full), 0);
        }
    }

    #[test]
    fn shell_palette_for_true_color_is_independent_of_selected_and_stock_handles() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            assert_eq!(gdi32::GetDeviceCaps(dc, RASTERCAPS) & RC_PALETTE, 0);
            let stock = gdi32::GetStockObject(DEFAULT_PALETTE);
            let full = SHCreateShellPalette(0);
            assert_eq!(gdi32::SelectPalette(dc, full, FALSE), stock);
            let palette = SHCreateShellPalette(dc);
            assert_ne!(palette, 0);
            assert_ne!(palette, stock);
            assert_ne!(palette, full);
            assert_eq!(gdi32::GetCurrentObject(dc, OBJ_PAL), full);
            let before = colors(stock);
            assert_eq!(before.len(), 20);
            assert_eq!(colors(palette), before);
            let entry = [0x345678u32];
            assert_eq!(
                gdi32::SetPaletteEntries(palette, 1, 1, entry.as_ptr().cast()),
                1
            );
            assert_eq!(colors(palette)[1], entry[0]);
            assert_eq!(colors(stock), before);
            assert_eq!(gdi32::SelectPalette(dc, palette, FALSE), full);
            assert_eq!(gdi32::SelectPalette(dc, stock, FALSE), palette);
            assert_eq!(gdi32::DeleteObject(full), TRUE);
            assert_eq!(gdi32::DeleteObject(palette), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            assert_eq!(SHCreateShellPalette(dc), 0);
        }
    }
    #[test]
    fn inverse_table_returns_a_stable_pointer_and_exact_unaligned_copy() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(
                crate::lookup("shlwapi.dll", "SHGetInverseCMAP"),
                Some(SHGetInverseCMAP as *const ())
            );
            assert_eq!(CMAP_POINTER, 8);
            let mut slot = [0xa5u8; CMAP_POINTER + 2];
            let output = slot.as_mut_ptr().add(1);
            assert_eq!(SHGetInverseCMAP(output, CMAP_POINTER as u32), S_OK);
            let first = output.cast::<*const u8>().read_unaligned();
            assert!(!first.is_null());
            assert_eq!((slot[0], slot[CMAP_POINTER + 1]), (0xa5, 0xa5));
            assert!(memory::inaccessible(first as usize, CMAP_SIZE, true).is_some());
            assert_eq!(
                SHGetInverseCMAP(first.cast_mut(), CMAP_SIZE as u32),
                E_POINTER
            );
            let mut copy = vec![0x6eu8; CMAP_SIZE + 2];
            assert_eq!(
                SHGetInverseCMAP(copy.as_mut_ptr().add(1), CMAP_SIZE as u32),
                S_OK
            );
            assert_eq!((copy[0], copy[CMAP_SIZE + 1]), (0x6e, 0x6e));
            assert_eq!(
                &copy[1..=CMAP_SIZE],
                std::slice::from_raw_parts(first, CMAP_SIZE)
            );
            let palette = SHCreateShellPalette(0);
            let example = ((0x30 >> 3) << 10) | ((0x60 >> 3) << 5) | (0x40 >> 3);
            assert_eq!(example, 6536);
            assert_eq!(colorref(example), 0x416231);
            assert_eq!(copy[1], 0);
            assert_eq!(copy[CMAP_SIZE], 255);
            for (i, rgb) in [
                (0, 0),
                (6536, 0x416231),
                (31, 0xff0000),
                (31 << 5, 0x00ff00),
                (31 << 10, 0x0000ff),
                (32767, 0xffffff),
            ] {
                assert_eq!(
                    copy[i + 1] as u32,
                    gdi32::GetNearestPaletteIndex(palette, rgb)
                );
            }
            assert_eq!(gdi32::DeleteObject(palette), TRUE);
            copy[1] ^= 0xff;
            assert_ne!(copy[1], first.read());
            assert_eq!(SHGetInverseCMAP(output, CMAP_POINTER as u32), S_OK);
            assert_eq!(output.cast::<*const u8>().read_unaligned(), first);
        }
    }

    #[test]
    fn inverse_table_rejects_wrong_sizes_and_unwritable_addresses_without_touching_outputs() {
        unsafe {
            let mut data = [0x97u8; 16];
            for cb in [0, 1, 4, 8192, 32767, 32769, u32::MAX] {
                assert_eq!(SHGetInverseCMAP(data.as_mut_ptr(), cb), E_INVALIDARG);
            }
            assert_eq!(data, [0x97; 16]);
            assert_eq!(SHGetInverseCMAP(null_mut(), 8), E_POINTER);
            assert_eq!(SHGetInverseCMAP(usize::MAX as *mut u8, 32768), E_POINTER);
        }
    }
    #[test]
    fn icons_compare_independently_of_handles_and_distinguish_color_depth_and_mask() {
        use crate::types::NULL;
        use crate::user32::cursor::{CreateCursor, CreateIcon, DestroyCursor, DestroyIcon};
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(
                crate::lookup_ordinal("shlwapi.dll", 548),
                Some(SHAreIconsEqual as *const ())
            );
            assert_eq!(crate::lookup("shlwapi.dll", "SHAreIconsEqual"), None);
            assert_eq!(crate::lookup("shlwapi.dll", "#548"), None);
            assert_eq!(SHAreIconsEqual(0, 0), FALSE);
            assert_eq!(SHAreIconsEqual(32512, 32512), FALSE);
            let mask = [0u8; 4];
            let different = [0x80, 0, 0, 0];
            let black = [0, 0, 0, 255u8].repeat(4);
            let red = [0, 0, 255, 255u8].repeat(4);
            let make = |w, h, depth, and: &[u8], xor: &[u8]| {
                let handle = CreateIcon(NULL, w, h, 1, depth, and.as_ptr(), xor.as_ptr());
                assert_ne!(handle, 0);
                handle
            };
            let a = make(2, 2, 32, &mask, &black);
            let b = make(2, 2, 32, &mask, &black);
            assert_ne!(a, b);
            assert_eq!(SHAreIconsEqual(a, b), TRUE);
            assert_eq!(SHAreIconsEqual(b, a), TRUE);
            assert_eq!(SHAreIconsEqual(a, a), TRUE);
            for other in [
                make(2, 2, 32, &different, &black),
                make(2, 2, 32, &mask, &red),
                make(1, 2, 32, &mask, &black),
                make(2, 1, 32, &mask, &black),
                make(2, 2, 24, &mask, &[0; 12]),
                make(2, 2, 8, &mask, &[0; 4]),
            ] {
                assert_eq!(SHAreIconsEqual(a, other), FALSE);
                assert_eq!(DestroyIcon(other), TRUE);
            }
            let monochrome = make(2, 2, 1, &mask, &mask);
            let xor = make(2, 2, 1, &mask, &different);
            assert_eq!(SHAreIconsEqual(monochrome, xor), FALSE);
            let cursor = CreateCursor(NULL, 0, 0, 2, 2, mask.as_ptr(), mask.as_ptr());
            assert_ne!(cursor, 0);
            assert_eq!(SHAreIconsEqual(cursor, cursor), FALSE);
            assert_eq!(SHAreIconsEqual(cursor, monochrome), FALSE);
            assert_eq!(DestroyCursor(cursor), TRUE);
            for icon in [monochrome, xor, a, b] {
                assert_eq!(DestroyIcon(icon), TRUE);
                assert_eq!(SHAreIconsEqual(icon, icon), FALSE);
            }
        }
    }
}
