//! Retail-verified guest-local `setupapi.dll` mini-icon list exports replacing
//! their Wine 12 `db/wine12_exports.tsv` stub rows:
//! - `pSetupAddMiniIconToList`
//! - `AddMiniIconToList` (Windows 2000 unprefixed alias of
//!   `pSetupAddMiniIconToList`)
//!
//! # Static retail ABI evidence
//! Verified via read-only PE/CodeView header parsing, PDB `S_PUB32` symbol
//! resolution, and `llvm-objdump -d --no-show-raw-insn` against public
//! Microsoft Symbol Server (MSDL) retail binaries and PDBs (never executed):
//! - **Windows 11 x64 `setupapi.dll`** (MSDL `FE97FF8D47c000`, `ImageBase
//!   0x180000000`, SHA-256
//!   `388c52e742cab788258e7d388688b04a9ecea2436309b91842f98d2292d8991a`,
//!   matching `setupapi.pdb` key `878AB9B7E0A11794767C2D57630149541`, SHA-256
//!   `d4485f4dd9e2b1796e1a3f8a72b1ad002a43849f96781d1109361211e3e3842a`):
//!   - `pSetupAddMiniIconToList` (ord `#602`, RVA `0x58ee0`, VA
//!     `0x180058ee0..0x1800593ae`): ensures `GlobalMiniIconList` (`0x1801224c0`)
//!     is initialized via `CreateMiniIcons` (`0x180057e38`), creates a temporary
//!     compatible DC, expands both the color (`+0x08`) and 1-bpp monochrome mask
//!     (`+0x10`, `CreateBitmap((uNumImages + 1) * 16, 16, 1, 1, NULL)`) strips by
//!     one 16x16 slot, selects caller `rcx` (`hbmImage`) and `rdx` (`hbmMask`)
//!     into `hdcMiniMem`, queries each via `GetObjectW(hbm, 0x20, &bm)`
//!     (`sizeof(BITMAP)` on Win64), scales each to `16x16` via `StretchBlt(...,
//!     SRCCOPY)`, restores `hdcMiniMem`, commits the new slot, increments
//!     `uNumImages` (`+0x18`), and returns the newly assigned 0-based `INT` index
//!     or `-1` on failure.
//!   - Internal caller `NewMiniIcon` (RVA `0x582a4`, VA `0x18005830d..0x1800583dd`)
//!     calls `GetIconInfo(hIcon, &iconInfo)` and invokes
//!     `pSetupAddMiniIconToList(iconInfo.hbmColor, iconInfo.hbmMask)`
//!     (`rcx = +0x18 hbmColor`, `rdx = +0x10 hbmMask`), then immediately calls
//!     `DeleteObject` on both bitmaps, proving parameter order `(hbmImage,
//!     hbmMask)` and that the caller retains bitmap ownership.
//!   - `SetupDiDrawMiniIcon` (ord `#320`, RVA `0x585d0`, VA
//!     `0x1800585d0..0x1800589ad`) consumes `GlobalMiniIconList` slots by index.
//! - **Windows 10 19041 x64 `setupapi.dll`** (`10.0.19041.1`, MSDL
//!   `ACF10CD5467000`, SHA-256
//!   `700e8dbe6619118a8130e7ef6514e1cc88e00c380ff941cb0590fc0bad25398c`):
//!   `pSetupAddMiniIconToList` (ord `#602`, RVA `0x40c20`).
//! - **Windows 7 SP1 `setupapi.pdb`** x64 (`59FE89504C234732A39999043CA804FE2`,
//!   SHA-256 `2cc60eb08d30de7f5f5c2412cdb61aa6e2c15d7dfc4b567e7ff5884185a79bc5`,
//!   `pSetupAddMiniIconToList` at `sec 1:0xfbd8`) and x86
//!   (`C6B7CC380FCD42C29EDB1B61757DFD922`, SHA-256
//!   `c357b0e484dbf670439a1de3da31e747f1005dcd848a90fc8768727b81d2e575`,
//!   `_pSetupAddMiniIconToList@8` at `sec 1:0x24537`).
//! - **Windows XP SP3 x86 `setupapi.dll`** (`5.1.2600.5512`, MSDL
//!   `4802A10Bf3000`, SHA-256
//!   `b1c5a16a73250dea900ff6ece71f604e2411b4fdfd497564beb7d867a75640bf`,
//!   matching `setupapi.pdb` `9D52182415AA4179960B37F4C694F90D2`):
//!   `pSetupAddMiniIconToList` (ord `#533`, RVA `0x24848`, VA
//!   `0x77944848..0x77944a15`, PDB `_pSetupAddMiniIconToList@8` at
//!   `sec 1:0x159cf`), identical two-`HBITMAP` stretch-and-append implementation.
//! - **Unprefixed alias `AddMiniIconToList` proof**: Windows 2000 `setupapi.dll`
//!   exported the private setup utilities without the `pSetup` prefix prior to
//!   the Windows XP `pSetup*` rename pass, verified by the original Windows 2000
//!   `w32api` / `mingw-w64` `lib32/setupapi.def` (commit `9ff1fefdad`:
//!   `AddMiniIconToList@8` alongside `AcquireSCMLock@8`,
//!   `AddTagToGroupOrderListEntry@12`, `FreeStringArray@8`,
//!   `InfIsFromOemLocation@8`, `ShouldDeviceBeExcluded@12`), its exact 1:1
//!   XP/Vista replacement in `mingw-w64` commit `b0a96fb31f`
//!   (`-AddMiniIconToList@8` / `+pSetupAddMiniIconToList@8`, matching the exact
//!   8-byte stdcall frame of `_pSetupAddMiniIconToList@8` in XP SP3 and Win7
//!   SP1 PDBs), and Wine commit `2e2f666032` (`dlls/setupapi/setupapi.spec`).
//!   Because both parameters are `HBITMAP` handles with no string or struct
//!   arguments, the Win64 ABI is unambiguously identical:
//!   `INT WINAPI pSetupAddMiniIconToList(HBITMAP hbmImage, HBITMAP hbmMask)` /
//!   `INT WINAPI AddMiniIconToList(HBITMAP hbmImage, HBITMAP hbmMask)`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ptr::null;

use crate::misc::gdi32::{
    CreateBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetObjectType, GetObjectW,
    SelectObject, StretchBlt,
};
use crate::types::{FALSE, TRUE};
use crate::user32::cursor::{CreateIconIndirect, ICONINFO};

use super::cfgmgr::icons::add_custom_mini_icon;

const MINI_ICON_SIZE: i32 = 16;
const OBJ_BITMAP: u32 = 7;
const SRCCOPY: u32 = 0x00CC_0020;
const BITMAP_STRUCT_BYTES: i32 = 32;

struct TempDc(usize);

impl Drop for TempDc {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                DeleteDC(self.0);
            }
        }
    }
}

struct TempBitmap(usize);

impl Drop for TempBitmap {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                DeleteObject(self.0);
            }
        }
    }
}

struct SelectedObject {
    dc: usize,
    previous: usize,
}

impl SelectedObject {
    unsafe fn select(dc: usize, obj: usize) -> Option<Self> {
        let previous = SelectObject(dc, obj);
        (previous != 0).then_some(Self { dc, previous })
    }
}

impl Drop for SelectedObject {
    fn drop(&mut self) {
        if self.dc != 0 && self.previous != 0 {
            unsafe {
                SelectObject(self.dc, self.previous);
            }
        }
    }
}

unsafe fn bitmap_dims(hbm: usize) -> Option<(i32, i32)> {
    if hbm == 0 || GetObjectType(hbm) != OBJ_BITMAP {
        return None;
    }
    let mut raw = [0u8; BITMAP_STRUCT_BYTES as usize];
    if GetObjectW(hbm, BITMAP_STRUCT_BYTES, raw.as_mut_ptr()) < 20 {
        return None;
    }
    let width = i32::from_le_bytes(raw[4..8].try_into().unwrap());
    let height = i32::from_le_bytes(raw[8..12].try_into().unwrap());
    (width > 0 && height > 0).then_some((width, height))
}

unsafe fn snapshot_mini_bitmap(
    src_dc: usize,
    dst_dc: usize,
    src_hbm: usize,
    src_w: i32,
    src_h: i32,
    dst_bpp: u32,
) -> Option<TempBitmap> {
    let _src_guard = SelectedObject::select(src_dc, src_hbm)?;
    let dst_hbm = CreateBitmap(MINI_ICON_SIZE, MINI_ICON_SIZE, 1, dst_bpp, null());
    if dst_hbm == 0 {
        return None;
    }
    let dst_bitmap = TempBitmap(dst_hbm);
    let _dst_guard = SelectedObject::select(dst_dc, dst_bitmap.0)?;
    if StretchBlt(
        dst_dc,
        0,
        0,
        MINI_ICON_SIZE,
        MINI_ICON_SIZE,
        src_dc,
        0,
        0,
        src_w,
        src_h,
        SRCCOPY,
    ) == FALSE
    {
        return None;
    }
    drop(_dst_guard);
    drop(_src_guard);
    Some(dst_bitmap)
}

unsafe fn add_mini_icon_impl(hbm_image: usize, hbm_mask: usize) -> Option<i32> {
    let (img_w, img_h) = bitmap_dims(hbm_image)?;
    let (mask_w, mask_h) = bitmap_dims(hbm_mask)?;

    let src_dc = CreateCompatibleDC(0);
    if src_dc == 0 {
        return None;
    }
    let src_dc = TempDc(src_dc);
    let dst_dc = CreateCompatibleDC(0);
    if dst_dc == 0 {
        return None;
    }
    let dst_dc = TempDc(dst_dc);

    // Snapshot to a 24-bpp color DDB and 1-bpp monochrome mask DDB so
    // SetupDiDrawMiniIcon always honors the binary mask (matching retail
    // GlobalMiniIconList) even when the caller supplies a 32-bpp hbmImage.
    let color = snapshot_mini_bitmap(src_dc.0, dst_dc.0, hbm_image, img_w, img_h, 24)?;
    let mask = snapshot_mini_bitmap(src_dc.0, dst_dc.0, hbm_mask, mask_w, mask_h, 1)?;

    let info = ICONINFO {
        f_icon: TRUE,
        x_hotspot: (MINI_ICON_SIZE / 2) as u32,
        y_hotspot: (MINI_ICON_SIZE / 2) as u32,
        hbm_mask: mask.0,
        hbm_color: color.0,
    };
    let hicon = CreateIconIndirect(&info);
    drop(mask);
    drop(color);
    drop(dst_dc);
    drop(src_dc);
    if hicon == 0 {
        return None;
    }

    add_custom_mini_icon(hicon)
}

/// Append a caller-supplied `(hbmImage, hbmMask)` bitmap pair scaled to 16x16
/// into the shared `SetupDiDrawMiniIcon` mini-icon cache. Returns the newly
/// assigned 0-based mini-icon index on success, or `-1` on failure.
pub unsafe extern "win64" fn pSetupAddMiniIconToList(hbm_image: usize, hbm_mask: usize) -> i32 {
    add_mini_icon_impl(hbm_image, hbm_mask).unwrap_or(-1)
}

/// Windows 2000 unprefixed alias of `pSetupAddMiniIconToList`.
pub unsafe extern "win64" fn AddMiniIconToList(hbm_image: usize, hbm_mask: usize) -> i32 {
    pSetupAddMiniIconToList(hbm_image, hbm_mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{CreateSolidBrush, GetPixel};
    use crate::user32::misc::GetSysColor;

    use super::super::cfgmgr::SetupDiDrawMiniIcon;

    const DMI_MASK: u32 = 1;
    const DMI_BKCOLOR: u32 = 2;
    const DMI_USERECT: u32 = 4;
    const COLOR_WINDOW: i32 = 5;
    const COLOR_HIGHLIGHT: i32 = 13;

    #[test]
    fn add_mini_icon_to_list_roundtrips_with_draw_mini_icon_and_stretches() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. 16x16 32-bpp color bitmap (left half red with alpha=0xFF, right half black)
            //    paired with a 16x16 1-bpp mask (left half 0 = opaque, right half 1 = transparent).
            let mut color_bits = [0u8; 16 * 16 * 4];
            for y in 0..16 {
                for x in 0..8 {
                    let off = (y * 16 + x) * 4;
                    color_bits[off] = 0x10; // B
                    color_bits[off + 1] = 0x20; // G
                    color_bits[off + 2] = 0xE0; // R
                    color_bits[off + 3] = 0xFF; // non-zero alpha must not override mask
                }
            }
            let mut mask_bits = [0u8; 16 * 2];
            for y in 0..16 {
                mask_bits[y * 2] = 0x00; // x = 0..8 opaque
                mask_bits[y * 2 + 1] = 0xFF; // x = 8..16 transparent
            }
            let hbm_color = CreateBitmap(16, 16, 1, 32, color_bits.as_ptr());
            let hbm_mask = CreateBitmap(16, 16, 1, 1, mask_bits.as_ptr());
            assert_ne!(hbm_color, 0);
            assert_ne!(hbm_mask, 0);

            let idx1 = pSetupAddMiniIconToList(hbm_color, hbm_mask);
            assert!(idx1 >= 19, "expected dynamic mini-icon index >= 19, got {idx1}");

            // Caller retains ownership and can delete both bitmaps immediately.
            assert_eq!(DeleteObject(hbm_color), TRUE);
            assert_eq!(DeleteObject(hbm_mask), TRUE);

            // Draw into a 24x24 guest surface and verify opaque, background, mask, and centered modes.
            let dc = CreateCompatibleDC(0);
            let surface = CreateBitmap(24, 24, 1, 32, [0u8; 24 * 24 * 4].as_ptr());
            assert_ne!(dc, 0);
            assert_ne!(surface, 0);
            let old = SelectObject(dc, surface);

            let mut rect_buf = [0xCCu8; 18];
            let rect = rect_buf.as_mut_ptr().add(1);
            rect.cast::<[i32; 4]>().write_unaligned([2, 2, 18, 18]);

            let expected_red = 0x0010_20E0u32; // COLORREF 0x00BBGGRR
            let expected_window = GetSysColor(COLOR_WINDOW);
            let expected_highlight = GetSysColor(COLOR_HIGHLIGHT);

            assert_eq!(SetupDiDrawMiniIcon(dc, rect, idx1, DMI_USERECT), 16);
            assert_eq!(GetPixel(dc, 0, 0), 0);
            assert_eq!(GetPixel(dc, 4, 6), expected_red);
            assert_eq!(GetPixel(dc, 14, 6), expected_window);

            let bk_flags = DMI_USERECT | DMI_BKCOLOR | ((COLOR_HIGHLIGHT as u32) << 16);
            assert_eq!(SetupDiDrawMiniIcon(dc, rect, idx1, bk_flags), 16);
            assert_eq!(GetPixel(dc, 4, 6), expected_red);
            assert_eq!(GetPixel(dc, 14, 6), expected_highlight);

            assert_eq!(
                SetupDiDrawMiniIcon(dc, rect, idx1, DMI_USERECT | DMI_MASK),
                16
            );
            assert_eq!(GetPixel(dc, 4, 6), 0x0000_0000);
            assert_eq!(GetPixel(dc, 14, 6), 0x00FF_FFFF);

            // Default (non-DMI_USERECT) draws 16x16 vertically centered inside [0, 0, 24, 24].
            rect.cast::<[i32; 4]>().write_unaligned([0, 0, 24, 24]);
            assert_eq!(SetupDiDrawMiniIcon(dc, rect, idx1, 0), 16);
            assert_eq!(GetPixel(dc, 3, 8), expected_red);
            assert_eq!(GetPixel(dc, 12, 8), expected_window);
            assert_eq!((rect_buf[0], rect_buf[17]), (0xCC, 0xCC));

            // 2. Non-16x16 inputs (32x32 color + 8x8 mask) via unprefixed AddMiniIconToList.
            let mut big_color = [0u8; 32 * 32 * 4];
            for y in 0..16 {
                for x in 0..32 {
                    let off = (y * 32 + x) * 4;
                    big_color[off] = 0x30; // B
                    big_color[off + 1] = 0xC0; // G
                    big_color[off + 2] = 0x10; // R
                    big_color[off + 3] = 0xFF;
                }
            }
            let mut small_mask = [0u8; 8 * 2];
            for y in 0..4 {
                small_mask[y * 2] = 0x00; // top half opaque
            }
            for y in 4..8 {
                small_mask[y * 2] = 0xFF; // bottom half transparent
            }
            let hbm_big = CreateBitmap(32, 32, 1, 32, big_color.as_ptr());
            let hbm_small_mask = CreateBitmap(8, 8, 1, 1, small_mask.as_ptr());
            let idx2 = AddMiniIconToList(hbm_big, hbm_small_mask);
            assert!(idx2 > idx1, "expected idx2 ({idx2}) > idx1 ({idx1})");
            assert_eq!(DeleteObject(hbm_big), TRUE);
            assert_eq!(DeleteObject(hbm_small_mask), TRUE);

            rect.cast::<[i32; 4]>().write_unaligned([0, 0, 16, 16]);
            assert_eq!(SetupDiDrawMiniIcon(dc, rect, idx2, DMI_USERECT), 16);
            assert_eq!(GetPixel(dc, 8, 2), 0x0030_C010);
            assert_eq!(GetPixel(dc, 8, 12), expected_window);

            // Earlier slot remains intact after subsequent appends.
            assert_eq!(SetupDiDrawMiniIcon(dc, rect, idx1, DMI_USERECT), 16);
            assert_eq!(GetPixel(dc, 2, 8), expected_red);

            // 3. Passing the same 1-bpp bitmap for both arguments succeeds cleanly.
            let mono = CreateBitmap(16, 16, 1, 1, mask_bits.as_ptr());
            assert_ne!(mono, 0);
            let idx3 = pSetupAddMiniIconToList(mono, mono);
            assert!(idx3 > idx2);
            assert_eq!(DeleteObject(mono), TRUE);

            SelectObject(dc, old);
            assert_eq!(DeleteObject(surface), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn add_mini_icon_to_list_rejects_invalid_and_selected_handles() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let color = CreateBitmap(16, 16, 1, 24, [0u8; 16 * 16 * 3].as_ptr());
            let mask = CreateBitmap(16, 16, 1, 1, [0u8; 16 * 2].as_ptr());
            let brush = CreateSolidBrush(0x0011_2233);
            let dc = CreateCompatibleDC(0);
            assert_ne!(color, 0);
            assert_ne!(mask, 0);
            assert_ne!(brush, 0);
            assert_ne!(dc, 0);

            assert_eq!(pSetupAddMiniIconToList(0, 0), -1);
            assert_eq!(pSetupAddMiniIconToList(0, mask), -1);
            assert_eq!(pSetupAddMiniIconToList(color, 0), -1);
            assert_eq!(AddMiniIconToList(0, mask), -1);
            assert_eq!(AddMiniIconToList(color, 0), -1);

            assert_eq!(pSetupAddMiniIconToList(0xDEAD_BEEF, mask), -1);
            assert_eq!(pSetupAddMiniIconToList(color, 0xDEAD_BEEF), -1);
            assert_eq!(pSetupAddMiniIconToList(brush, mask), -1);
            assert_eq!(pSetupAddMiniIconToList(color, brush), -1);
            assert_eq!(pSetupAddMiniIconToList(dc, mask), -1);
            assert_eq!(AddMiniIconToList(color, dc), -1);

            // A bitmap currently selected into another DC cannot be selected into our scratch DC.
            let prev = SelectObject(dc, color);
            assert_ne!(prev, 0);
            assert_eq!(pSetupAddMiniIconToList(color, mask), -1);
            assert_eq!(AddMiniIconToList(color, mask), -1);
            SelectObject(dc, prev);

            // Once unselected, the same bitmap pair succeeds.
            let idx = pSetupAddMiniIconToList(color, mask);
            assert!(idx >= 19);

            // Deleted bitmap handles are rejected.
            assert_eq!(DeleteObject(color), TRUE);
            assert_eq!(pSetupAddMiniIconToList(color, mask), -1);
            assert_eq!(DeleteObject(mask), TRUE);
            assert_eq!(AddMiniIconToList(color, mask), -1);

            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
