//! Retail Windows x64 `comdlg32.dll` guest-local implementations for the 4
//! remaining Wine 12 `comdlg32.spec` stub exports (`db/wine12_exports.tsv`).
//!
//! # Verified static ABI evidence
//! Read-only static inspection via `xcrun llvm-objdump -p -d --no-show-raw-insn`
//! against SHA256-verified Microsoft x64 `comdlg32.dll` version `10.0.26100.712`
//! (SHA256 `463656e774aaadef40e492df7332874363a43e3e3eb764b19fcf243ba8dcb941`;
//! no matching `.map` file is present in the reference directory):
//!
//! - `LoadAlterBitmap` (retail ordinal `#117`, PDATA RVA `0x4cb10..0x4ccb8`;
//!   Wine 12 `comdlg32.spec` named-only `@` export):
//!   `unsafe extern "win64" fn(id: i32, rgb_replace: DWORD, rgb_instead: DWORD) -> usize`
//!   (`HBITMAP WINAPI LoadAlterBitmap(int id, DWORD rgbReplace, DWORD rgbInstead)`).
//!   Truncates `id` to `u16` (`movzx edx, cx`), resolves `RT_BITMAP` (`2`) from
//!   `comdlg32`'s module (`g_hinst` at `.data` RVA `0xd3ec8`) via `FindResourceW` /
//!   `LoadResource` / `SizeofResource` / `LockResource`, copies the packed DIB,
//!   converts `rgbReplace` and `rgbInstead` from `COLORREF` (`0x00BBGGRR`) to
//!   `RGBQUAD` (`(R << 16) | (G << 8) | B`, LE bytes `[B, G, R, 0]`), replaces
//!   the first matching color-table entry starting at `dib + biSize`, computes
//!   `lpBits = dib + 4 * (10 + (1 << biBitCount))` (for standard 40-byte
//!   `BITMAPINFOHEADER`), creates a compatible bitmap via `GetDC(NULL)` ->
//!   `CreateDIBitmap(hdc, hdr, CBM_INIT /* 4 */, bits, info, DIB_RGB_COLORS /* 0 */)`
//!   -> `ReleaseDC(NULL, hdc)`, and returns the `HBITMAP` (`0` on failure).
//!   Retail callers at RVAs `0x52de5` and `0x52efb` invoke
//!   `LoadAlterBitmap(0x240, 0x00ff0000, rgb)`.
//! - `WantArrows` (retail ordinal `#127`, PDATA RVA `0x4a570..0x4a70e`;
//!   Wine 12 `comdlg32.spec` named-only `@` export):
//!   `unsafe extern "win64" fn(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT`
//!   (standard `WNDPROC`).
//!   - `WM_GETDLGCODE` (`0x0087`) -> returns `0x81` (`DLGC_WANTARROWS | DLGC_WANTCHARS`).
//!   - `WM_KEYDOWN` (`0x0100`) / `WM_CHAR` (`0x0102`) -> returns
//!     `SendMessageW(GetParent(hwnd), msg, wparam, lparam)`.
//!   - `WM_SETFOCUS` (`0x0007`) / `WM_KILLFOCUS` (`0x0008`) -> queries
//!     `GetPropW(GetParent(hwnd), MAKEINTATOM(0xa000))`; when non-null, reads
//!     `GetWindowLongW(hwnd, GWL_ID /* -12 */)`, selects `u16` box index at
//!     `+0x3a` when `id == 0x2d0` (`COLOR_BOX1`) else `+0x38` (`COLOR_CUSTOM1`),
//!     copies swatch rect `0..64` (computed via retail `InitColor` grid layout at
//!     RVAs `0x4a0ae..0x4a24b`), calls `CopyRect`, `InflateRect(&rc, 3, 3)`,
//!     `GetDC(parent)` -> `DrawFocusRect(hdc, &rc)` -> `ReleaseDC(parent, hdc)`,
//!     then falls through to `CallWindowProcW(g_lpfnStatic, hwnd, msg, wparam, lparam)`.
//!   - All other messages -> `CallWindowProcW(g_lpfnStatic, hwnd, msg, wparam, lparam)`.
//! - `dwLBSubclass` (retail ordinal `#128`, PDATA RVA `0x56190..0x56261`;
//!   Wine 12 `comdlg32.spec` named-only `@` export):
//!   `unsafe extern "win64" fn(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT`.
//!   On `WM_KILLFOCUS` (`0x0008`), queries `parent = GetParent(hwnd)` and
//!   `h_ok = GetDlgItem(parent, IDOK /* 1 */)`. Stores `g_bKillFocusOK`
//!   (`.data` RVA `0xd3ee8`) according to whether focus moved to `IDOK`; when it
//!   did not, queries `GetPropW(parent, MAKEINTATOM(0xa000))`, reads `u32` at
//!   `+0x1054`, and sends `SendMessageW(hwnd, LB_SETCURSEL /* 0x186 */, (val - 1) as u32 as usize, 0)`.
//!   Always delegates to `CallWindowProcW(g_lpfnLB, hwnd, msg, wparam, lparam)`.
//! - `dwOKSubclass` (retail ordinal `#129`, PDATA RVA `0x56270..0x56338`;
//!   Wine 12 `comdlg32.spec` named-only `@` export):
//!   `unsafe extern "win64" fn(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT`.
//!   On `WM_KILLFOCUS` (`0x0008`), if `g_bKillFocusOK` (`.data` RVA `0xd3ee8`) is
//!   non-zero, clears it, queries `parent = GetParent(hwnd)` and
//!   `GetPropW(parent, MAKEINTATOM(0xa000))`, reads `u32` at `+0x1054`, and calls
//!   `SendDlgItemMessageW(parent, 0x461 /* lst2 */, LB_SETCURSEL /* 0x186 */, (val - 1) as u32 as usize, 0)`.
//!   Always delegates to `CallWindowProcW(g_lpfnOK, hwnd, msg, wparam, lparam)`.
//!
//! # Scope and limitations
//! - Built-in `comdlg32.dll` does not ship a PE `.rsrc` MUI satellite; `LoadAlterBitmap`
//!   first checks `FindResourceW` on the loaded `comdlg32.dll` module and falls back
//!   to original 4bpp 16-color VGA-palette DIB strips for verified legacy resource IDs
//!   `0x0240` (`576`, drive/folder strip, `128x12`) and `0x0026` (`38`, `BMFONT` strip,
//!   `100x12`), returning `0` for unknown IDs. Palette scanning is bounded to the DIB's
//!   color table so non-matching `rgb_replace` values never scan out of bounds.
//! - Because `ChooseColorW` is not yet an interactive dialog in `comdlg32.rs`,
//!   `WantArrows` computes swatch rectangles on demand from the parent's `0x2d0`/`0x2d1`
//!   controls using retail's exact `InitColor` formula (`0x4a0ae..0x4a24b`) and bounds-
//!   checks `box_idx < 64`; `WantArrows`, `dwLBSubclass`, and `dwOKSubclass` delegate to
//!   the registered `"Static"`, `"ListBox"`, and `"Button"` class window procedures via
//!   `CallWindowProcW`.
//! - All guest property-pointer dereferences (`+0x38`, `+0x3a`, `+0x1054`) use checked
//!   unaligned reads (`user32::guest::valid` + `read_unaligned`), and no locks are held
//!   across `SendMessageW`, `SendDlgItemMessageW`, or `CallWindowProcW`.

use crate::kernel32::memory::read_guest_io_bytes;
use crate::kernel32::module::{
    FindResourceW, GetModuleHandleW, LoadResource, LockResource, SizeofResource,
};
use crate::misc::gdi32;
use crate::strings::to_wide_z;
use crate::types::{DWORD, FALSE, HWND, LPCWSTR};
use crate::user32::class::{GetClassInfoW, WNDCLASS};
use crate::user32::dialog::{GetDlgItem, SendDlgItemMessageW};
use crate::user32::guest;
use crate::user32::message::{CallWindowProcW, SendMessageW};
use crate::user32::misc::{CopyRect, DrawFocusRect, InflateRect};
use crate::user32::window::{
    GetDC, GetParent, GetPropW, GetWindowLongW, GetWindowRect, MapWindowPoints, ReleaseDC,
};
use crate::user32::{
    LPARAM, LRESULT, POINT, RECT, WNDPROC_HANDLE_BUTTON, WNDPROC_HANDLE_DEFAULT_CTRL,
    WNDPROC_HANDLE_DEF_WINDOW_W, WNDPROC_HANDLE_STATIC, WPARAM,
};
use std::ptr::{null_mut, read_unaligned};
use std::sync::atomic::{AtomicBool, Ordering};

const RT_BITMAP: usize = 2;
const CBM_INIT: u32 = 4;
const DIB_RGB_COLORS: u32 = 0;
const BITMAPINFOHEADER_SIZE: usize = 40;
const MAX_DIB_RESOURCE_BYTES: usize = 16 * 1024 * 1024;

// Verified legacy comdlg32 RT_BITMAP resource IDs:
// - 0x0240 (576): legacy file-dialog drive/folder strip (retail RVAs 0x52de5, 0x52efb).
// - 0x0026 (38): legacy ChooseFont font-type strip (Wine 12 comdlg32.rc:595).
const IDB_COMDLG_DRIVE_FOLDER: u16 = 0x0240;
const IDB_COMDLG_FONT_PICS: u16 = 0x0026;

const COMMDLG_PROP_ATOM: usize = 0xa000;
const GWL_ID: i32 = -12;

const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_GETDLGCODE: u32 = 0x0087;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const LB_SETCURSEL: u32 = 0x0186;

const DLGC_WANTARROWS_AND_CHARS: LRESULT = 0x0081;

const COLOR_BOX1: i32 = 0x02d0;
const COLOR_CUSTOM1: i32 = 0x02d1;
const COLORINFO_CUSTOM_BOX_OFFSET: usize = 0x38;
const COLORINFO_BASIC_BOX_OFFSET: usize = 0x3a;
const COLOR_BOX_BASIC_COUNT: usize = 48;
const COLOR_BOX_TOTAL_COUNT: usize = 64;

const IDOK: i32 = 1;
const LST2_ID: i32 = 0x0461;
const OFN_DIR_CURSEL_OFFSET: usize = 0x1054;

// Retail `.data` RVA `0xd3ee8`: tracks whether `dwLBSubclass` observed focus
// transferring from the directory listbox (`lst2`) to the `IDOK` button.
static KILL_FOCUS_OK: AtomicBool = AtomicBool::new(false);

// Standard 16-color Windows VGA palette as little-endian RGBQUAD dwords
// (`0x00RRGGBB`, bytes `[B, G, R, 0]`).
const VGA16_RGBQUAD: [u32; 16] = [
    0x0000_0000, //  0: black
    0x0080_0000, //  1: dark red
    0x0000_8000, //  2: dark green
    0x0080_8000, //  3: olive
    0x0000_0080, //  4: navy
    0x0080_0080, //  5: purple
    0x0000_8080, //  6: teal
    0x00c0_c0c0, //  7: silver
    0x0080_8080, //  8: gray
    0x00ff_0000, //  9: red
    0x0000_ff00, // 10: green
    0x00ff_ff00, // 11: yellow
    0x0000_00ff, // 12: blue (COLORREF 0x00ff0000 background key for 0x0240)
    0x00ff_00ff, // 13: magenta
    0x0000_ffff, // 14: cyan
    0x00ff_ffff, // 15: white (COLORREF 0x00ffffff background key for 0x0026)
];

#[inline]
fn colorref_to_rgbquad(colorref: u32) -> u32 {
    let r = colorref & 0xff;
    let g = (colorref >> 8) & 0xff;
    let b = (colorref >> 16) & 0xff;
    (r << 16) | (g << 8) | b
}

/// Build an original 4bpp 16-color packed DIB (`BITMAPINFOHEADER` + 16 `RGBQUAD`
/// entries + bottom-up 4-byte-aligned pixel rows) containing `glyph_count`
/// bordered glyph cells so color-table replacement alters background pixels
/// while leaving foreground glyph pixels untouched.
fn build_builtin_4bpp_dib(
    width: usize,
    height: usize,
    glyph_w: usize,
    bg_idx: u8,
    border_idx: u8,
    fill_idx: u8,
) -> Vec<u8> {
    let stride = (width * 4).div_ceil(32) * 4;
    let pixel_bytes = stride * height;
    let mut dib = Vec::with_capacity(BITMAPINFOHEADER_SIZE + 16 * 4 + pixel_bytes);

    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&(BITMAPINFOHEADER_SIZE as u32).to_le_bytes());
    dib.extend_from_slice(&(width as i32).to_le_bytes());
    dib.extend_from_slice(&(height as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&4u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // 16-entry RGBQUAD color table
    for quad in VGA16_RGBQUAD {
        dib.extend_from_slice(&quad.to_le_bytes());
    }

    // Bottom-up 4bpp pixel data (row 0 = visual bottom, row height-1 = visual top).
    // Visual coordinates (x, y) draw a clean inset glyph per cell while keeping
    // outer border pixels (including (0, 0)) at `bg_idx`.
    let pixels_start = dib.len();
    dib.resize(pixels_start + pixel_bytes, 0);
    for vis_y in 0..height {
        let dib_row = height - 1 - vis_y;
        let row_off = pixels_start + dib_row * stride;
        for x in 0..width {
            let local_x = x % glyph_w;
            let on_frame_x = local_x >= 2 && local_x + 2 < glyph_w;
            let on_frame_y = vis_y >= 2 && vis_y + 2 < height;
            let idx = if !on_frame_x || !on_frame_y {
                bg_idx
            } else if local_x == 2 || local_x + 3 == glyph_w || vis_y == 2 || vis_y + 3 == height {
                border_idx
            } else {
                fill_idx
            };
            let byte_off = row_off + (x / 2);
            if x & 1 == 0 {
                dib[byte_off] |= (idx & 0x0f) << 4;
            } else {
                dib[byte_off] |= idx & 0x0f;
            }
        }
    }
    dib
}

unsafe fn load_comdlg_bitmap_dib(res_id: u16) -> Option<Vec<u8>> {
    // First honor any real PE `.rsrc` RT_BITMAP attached to comdlg32.dll.
    let comdlg_name = to_wide_z("comdlg32.dll");
    let hmod = GetModuleHandleW(comdlg_name.as_ptr());
    if !hmod.is_null() {
        let hres = FindResourceW(hmod, (res_id as usize) as LPCWSTR, RT_BITMAP as LPCWSTR);
        if !hres.is_null() {
            let hmem = LoadResource(hmod, hres);
            let cb = SizeofResource(hmod, hres) as usize;
            let ptr = LockResource(hmem);
            if !ptr.is_null() && cb >= BITMAPINFOHEADER_SIZE && cb <= MAX_DIB_RESOURCE_BYTES {
                let mut buf = vec![0u8; cb];
                if read_guest_io_bytes(ptr.cast::<u8>(), &mut buf).is_ok() {
                    return Some(buf);
                }
            }
        }
    }

    // Fallback to verified guest-local comdlg32 legacy bitmap strips.
    match res_id {
        // 8 glyphs x 16px = 128x12, blue background (idx 12 = COLORREF 0x00ff0000),
        // black outline (idx 0), yellow folder/drive interior (idx 11).
        IDB_COMDLG_DRIVE_FOLDER => Some(build_builtin_4bpp_dib(128, 12, 16, 12, 0, 11)),
        // 5 glyphs x 20px = 100x12, white background (idx 15 = COLORREF 0x00ffffff),
        // black outline (idx 0), silver interior (idx 7).
        IDB_COMDLG_FONT_PICS => Some(build_builtin_4bpp_dib(100, 12, 20, 15, 0, 7)),
        _ => None,
    }
}

/// Retail `comdlg32.dll!LoadAlterBitmap` (ordinal `#117`, RVA `0x4cb10..0x4ccb8`).
pub unsafe extern "win64" fn LoadAlterBitmap(
    id: i32,
    rgb_replace: DWORD,
    rgb_instead: DWORD,
) -> usize {
    let mut dib = match load_comdlg_bitmap_dib(id as u16) {
        Some(buf) => buf,
        None => return 0,
    };
    if dib.len() < BITMAPINFOHEADER_SIZE {
        return 0;
    }

    let bi_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if bi_size < BITMAPINFOHEADER_SIZE || bi_size > dib.len() {
        return 0;
    }
    let bi_bit_count = u16::from_le_bytes([dib[14], dib[15]]) as u32;
    let bi_clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;

    if !matches!(bi_bit_count, 1 | 4 | 8) || dib[16..20] != [0; 4] {
        return 0;
    }
    let full = 1usize << bi_bit_count;
    if bi_clr_used > full {
        return 0;
    }
    let palette_entries = if bi_clr_used == 0 { full } else { bi_clr_used };

    let Some(palette_bytes) = palette_entries.checked_mul(4) else {
        return 0;
    };
    let Some(bits_off) = bi_size.checked_add(palette_bytes) else {
        return 0;
    };
    if bits_off >= dib.len()
        || !gdi32::dib_transfer_range(
            dib.as_ptr(),
            DIB_RGB_COLORS,
            bits_off as u32,
            (dib.len() - bits_off) as u32,
            None,
        )
    {
        return 0;
    }

    // Replace the first matching RGBQUAD color-table entry (bounded safely to
    // the palette rather than retail's unbounded scan at 0x4cc19..0x4cc23).
    let replace_quad = colorref_to_rgbquad(rgb_replace);
    let instead_quad = colorref_to_rgbquad(rgb_instead);
    for i in 0..palette_entries {
        let off = bi_size + i * 4;
        let cur = u32::from_le_bytes([dib[off], dib[off + 1], dib[off + 2], dib[off + 3]]);
        if cur == replace_quad {
            dib[off..off + 4].copy_from_slice(&instead_quad.to_le_bytes());
            break;
        }
    }

    let hdc = GetDC(null_mut());
    if hdc == 0 {
        return 0;
    }
    let hbm = gdi32::CreateDIBitmap(
        hdc,
        dib.as_ptr(),
        CBM_INIT,
        dib.as_ptr().add(bits_off),
        dib.as_ptr(),
        DIB_RGB_COLORS,
    );
    ReleaseDC(null_mut(), hdc);
    hbm
}

unsafe fn read_u16_checked(base: usize, offset: usize) -> Option<u16> {
    if base == 0 {
        return None;
    }
    let addr = base.checked_add(offset)?;
    if !guest::valid(addr, std::mem::size_of::<u16>(), false) {
        return None;
    }
    Some(read_unaligned(addr as *const u16))
}

unsafe fn read_u32_checked(base: usize, offset: usize) -> Option<u32> {
    if base == 0 {
        return None;
    }
    let addr = base.checked_add(offset)?;
    if !guest::valid(addr, std::mem::size_of::<u32>(), false) {
        return None;
    }
    Some(read_unaligned(addr as *const u32))
}

unsafe fn class_wndproc(name: &str, fallback_handle: usize) -> usize {
    let wide = to_wide_z(name);
    let mut wc = WNDCLASS {
        style: 0,
        wndproc: 0,
        cls_extra: 0,
        wnd_extra: 0,
        instance: 0,
        icon: 0,
        cursor: 0,
        background: 0,
        menu_name: 0,
        class_name: 0,
    };
    if GetClassInfoW(null_mut(), wide.as_ptr(), &mut wc) != FALSE && wc.wndproc != 0 {
        wc.wndproc
    } else if fallback_handle != 0 {
        fallback_handle
    } else {
        WNDPROC_HANDLE_DEF_WINDOW_W
    }
}

/// Compute swatch rectangle `box_idx` (`0..64`) in `parent` client coordinates
/// using retail `InitColor`'s exact geometry (`comdlg32.dll` RVAs `0x4a0ae..0x4a24b`).
unsafe fn color_box_rect(parent: HWND, box_idx: usize) -> Option<RECT> {
    if box_idx >= COLOR_BOX_TOTAL_COUNT {
        return None;
    }
    let h_box1 = GetDlgItem(parent, COLOR_BOX1);
    if h_box1.is_null() {
        return None;
    }
    let mut r_basic = RECT::default();
    if GetWindowRect(h_box1, &mut r_basic) == FALSE {
        return None;
    }
    MapWindowPoints(
        null_mut(),
        parent,
        (&mut r_basic as *mut RECT).cast::<POINT>(),
        2,
    );

    let basic_left = r_basic.left.wrapping_add(4);
    let basic_right = r_basic.right.wrapping_add(4);
    let basic_top = r_basic.top.wrapping_add(3);
    let basic_bottom = r_basic.bottom.wrapping_sub(3);

    // Match retail 16-bit truncating / sign-extending cell stride (`0x4a107..0x4a14c`).
    let dx = (basic_right.wrapping_sub(basic_left) / 8) as i16 as i32;
    let dy = (basic_bottom.wrapping_sub(basic_top) / 6) as i16 as i32;

    if box_idx < COLOR_BOX_BASIC_COUNT {
        let col = (box_idx & 7) as i32;
        let row = (box_idx >> 3) as i32;
        let left = basic_left.wrapping_add(col.wrapping_mul(dx));
        let top = basic_top.wrapping_add(row.wrapping_mul(dy));
        return Some(RECT {
            left,
            top,
            right: left.wrapping_add(dx).wrapping_sub(7),
            bottom: top.wrapping_add(dy).wrapping_sub(5),
        });
    }

    let h_custom = GetDlgItem(parent, COLOR_CUSTOM1);
    if h_custom.is_null() {
        return None;
    }
    let mut r_custom = RECT::default();
    if GetWindowRect(h_custom, &mut r_custom) == FALSE {
        return None;
    }
    MapWindowPoints(
        null_mut(),
        parent,
        (&mut r_custom as *mut RECT).cast::<POINT>(),
        2,
    );

    let custom_left = r_custom.left.wrapping_add(4);
    let custom_top = r_custom.top.wrapping_add(3);
    let rel = (box_idx - COLOR_BOX_BASIC_COUNT) as i32;
    let col = rel % 8;
    let row = rel / 8;
    let left = custom_left.wrapping_add(col.wrapping_mul(dx));
    let top = custom_top.wrapping_add(row.wrapping_mul(dy));
    Some(RECT {
        left,
        top,
        right: left.wrapping_add(dx).wrapping_sub(7),
        bottom: top.wrapping_add(dy).wrapping_sub(5),
    })
}

/// Retail `comdlg32.dll!WantArrows` (ordinal `#127`, RVA `0x4a570..0x4a70e`).
pub unsafe extern "win64" fn WantArrows(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_GETDLGCODE => DLGC_WANTARROWS_AND_CHARS,
        WM_KEYDOWN | WM_CHAR => {
            let parent = GetParent(hwnd);
            if parent.is_null() {
                0
            } else {
                SendMessageW(parent, msg, wparam, lparam)
            }
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let parent = GetParent(hwnd);
            if !parent.is_null() {
                let prop = GetPropW(parent, COMMDLG_PROP_ATOM as LPCWSTR);
                if prop != 0 {
                    let ctrl_id = GetWindowLongW(hwnd, GWL_ID);
                    let offset = if ctrl_id == COLOR_BOX1 {
                        COLORINFO_BASIC_BOX_OFFSET
                    } else {
                        COLORINFO_CUSTOM_BOX_OFFSET
                    };
                    if let Some(box_idx) = read_u16_checked(prop, offset) {
                        if let Some(src_rect) = color_box_rect(parent, box_idx as usize) {
                            let dc_parent = GetParent(hwnd);
                            let hdc = GetDC(dc_parent);
                            if hdc != 0 {
                                let mut rc = RECT::default();
                                CopyRect(&mut rc, &src_rect);
                                InflateRect(&mut rc, 3, 3);
                                DrawFocusRect(hdc, &rc);
                                ReleaseDC(dc_parent, hdc);
                            }
                        }
                    }
                }
            }
            CallWindowProcW(
                class_wndproc("Static", WNDPROC_HANDLE_STATIC),
                hwnd,
                msg,
                wparam,
                lparam,
            )
        }
        _ => CallWindowProcW(
            class_wndproc("Static", WNDPROC_HANDLE_STATIC),
            hwnd,
            msg,
            wparam,
            lparam,
        ),
    }
}

/// Retail `comdlg32.dll!dwLBSubclass` (ordinal `#128`, RVA `0x56190..0x56261`).
pub unsafe extern "win64" fn dwLBSubclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KILLFOCUS {
        let parent = GetParent(hwnd);
        let h_ok = if parent.is_null() {
            null_mut()
        } else {
            GetDlgItem(parent, IDOK)
        };
        let to_ok = !h_ok.is_null() && (h_ok as usize) == wparam;
        KILL_FOCUS_OK.store(to_ok, Ordering::SeqCst);
        if !to_ok && !parent.is_null() {
            let prop = GetPropW(parent, COMMDLG_PROP_ATOM as LPCWSTR);
            if let Some(val) = read_u32_checked(prop, OFN_DIR_CURSEL_OFFSET) {
                let sel = val.wrapping_sub(1) as usize;
                SendMessageW(hwnd, LB_SETCURSEL, sel, 0);
            }
        }
    }
    CallWindowProcW(
        class_wndproc("ListBox", WNDPROC_HANDLE_DEFAULT_CTRL),
        hwnd,
        msg,
        wparam,
        lparam,
    )
}

/// Retail `comdlg32.dll!dwOKSubclass` (ordinal `#129`, RVA `0x56270..0x56338`).
pub unsafe extern "win64" fn dwOKSubclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KILLFOCUS && KILL_FOCUS_OK.swap(false, Ordering::SeqCst) {
        let parent = GetParent(hwnd);
        if !parent.is_null() {
            let prop = GetPropW(parent, COMMDLG_PROP_ATOM as LPCWSTR);
            if let Some(val) = read_u32_checked(prop, OFN_DIR_CURSEL_OFFSET) {
                let sel = val.wrapping_sub(1) as usize;
                SendDlgItemMessageW(parent, LST2_ID, LB_SETCURSEL, sel, 0);
            }
        }
    }
    CallWindowProcW(
        class_wndproc("Button", WNDPROC_HANDLE_BUTTON),
        hwnd,
        msg,
        wparam,
        lparam,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::class::{RegisterClassW, UnregisterClassW};
    use crate::user32::defproc::DefWindowProcW;
    use crate::user32::register_typed_host_wndproc;
    use crate::user32::window::{
        CreateWindowExW, DestroyWindow, RemovePropW, SetPropW, SetWindowLongPtrW,
    };
    use crate::user32::ws;
    use std::cell::Cell;

    const GWLP_WNDPROC: i32 = -4;
    const LB_ADDSTRING: u32 = 0x0180;
    const LB_GETCURSEL: u32 = 0x0188;
    const LB_ERR: LRESULT = -1;
    const WM_SETTEXT: u32 = 0x000C;
    const WM_GETTEXT: u32 = 0x000D;
    const BM_GETSTATE: u32 = 0x00F2;
    const BST_FOCUS: LRESULT = 0x0008;

    thread_local! {
        static PARENT_LAST_MSG: Cell<u32> = const { Cell::new(0) };
        static PARENT_LAST_WP: Cell<WPARAM> = const { Cell::new(0) };
        static PARENT_LAST_LP: Cell<LPARAM> = const { Cell::new(0) };
        static PARENT_REENTRANT_DLGCODE: Cell<LRESULT> = const { Cell::new(0) };
        static PARENT_REENTRANT_CHILD: Cell<usize> = const { Cell::new(0) };
        static LB_SETCURSEL_COUNT: Cell<u32> = const { Cell::new(0) };
        static LB_SETCURSEL_LAST_WP: Cell<WPARAM> = const { Cell::new(0) };
    }

    unsafe extern "win64" fn test_parent_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == WM_KEYDOWN || msg == WM_CHAR {
            PARENT_LAST_MSG.set(msg);
            PARENT_LAST_WP.set(wp);
            PARENT_LAST_LP.set(lp);
            let child = PARENT_REENTRANT_CHILD.get() as HWND;
            if !child.is_null() {
                PARENT_REENTRANT_DLGCODE.set(WantArrows(child, WM_GETDLGCODE, 0, 0));
            }
            return (msg as LRESULT) ^ 0x55AA;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }

    unsafe extern "win64" fn test_lb_trampoline(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == LB_SETCURSEL {
            LB_SETCURSEL_COUNT.set(LB_SETCURSEL_COUNT.get() + 1);
            LB_SETCURSEL_LAST_WP.set(wp);
        }
        dwLBSubclass(hwnd, msg, wp, lp)
    }

    #[test]
    fn retail_exports_are_registered_and_not_stubs() {
        for (name, expected) in [
            ("LoadAlterBitmap", LoadAlterBitmap as *const ()),
            ("WantArrows", WantArrows as *const ()),
            ("dwLBSubclass", dwLBSubclass as *const ()),
            ("dwOKSubclass", dwOKSubclass as *const ()),
        ] {
            let ptr = crate::lookup("comdlg32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be a wine stub");
        }
    }

    #[test]
    fn load_alter_bitmap_replaces_palette_color_and_rejects_unknown() {
        unsafe {
            assert_eq!(LoadAlterBitmap(0, 0, 0), 0);
            assert_eq!(LoadAlterBitmap(0x9999, 0x00ff_0000, 0x0012_3456), 0);

            // 0x0240: blue background (COLORREF 0x00ff0000) -> 0x00123456.
            let hbm = LoadAlterBitmap(IDB_COMDLG_DRIVE_FOLDER as i32, 0x00ff_0000, 0x0012_3456);
            assert_ne!(hbm, 0);
            let mut bm = [0u8; 32];
            assert!(gdi32::GetObjectW(hbm, 32, bm.as_mut_ptr()) >= 24);
            let w = i32::from_le_bytes([bm[4], bm[5], bm[6], bm[7]]);
            let h = i32::from_le_bytes([bm[8], bm[9], bm[10], bm[11]]);
            assert_eq!((w, h), (128, 12));

            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let old = gdi32::SelectObject(dc, hbm);
            // Background pixel (0, 0) reflects replacement; outline (2, 2) stays black;
            // interior (4, 4) stays yellow (COLORREF 0x0000ffff).
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x0012_3456);
            assert_eq!(gdi32::GetPixel(dc, 2, 2), 0x0000_0000);
            assert_eq!(gdi32::GetPixel(dc, 4, 4), 0x0000_ffff);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(hbm);

            // Upper 16 bits of `id` are truncated (retail `movzx edx, cx`).
            let hbm_trunc = LoadAlterBitmap(
                (IDB_COMDLG_DRIVE_FOLDER as i32) | 0x3456_0000,
                0x0000_ffff,
                0x00aa_5511,
            );
            assert_ne!(hbm_trunc, 0);
            let old = gdi32::SelectObject(dc, hbm_trunc);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x00ff_0000);
            assert_eq!(gdi32::GetPixel(dc, 4, 4), 0x00aa_5511);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(hbm_trunc);

            // Non-matching rgb_replace terminates bounded scan cleanly.
            let hbm_nomatch =
                LoadAlterBitmap(IDB_COMDLG_DRIVE_FOLDER as i32, 0x0011_2233, 0x0044_5566);
            assert_ne!(hbm_nomatch, 0);
            let old = gdi32::SelectObject(dc, hbm_nomatch);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x00ff_0000);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(hbm_nomatch);

            // 0x0026 (BMFONT): white background -> 0x00336699, dimensions 100x12.
            let hbm_font = LoadAlterBitmap(IDB_COMDLG_FONT_PICS as i32, 0x00ff_ffff, 0x0033_6699);
            assert_ne!(hbm_font, 0);
            let old = gdi32::SelectObject(dc, hbm_font);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x0033_6699);
            assert_eq!(gdi32::GetPixel(dc, 2, 2), 0x0000_0000);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(hbm_font);
            gdi32::DeleteDC(dc);
        }
    }

    #[test]
    fn want_arrows_dlgcode_forwarding_reentrancy_and_focus_rect() {
        unsafe {
            assert_eq!(WantArrows(null_mut(), WM_GETDLGCODE, 0, 0), 0x81);

            let cls = to_wide_z("ComdlgRetailWantArrowsParent");
            let static_cls = to_wide_z("Static");
            let wc = WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(test_parent_wndproc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            assert_ne!(RegisterClassW(&wc), 0);

            let parent = CreateWindowExW(
                0,
                cls.as_ptr(),
                to_wide_z("Parent").as_ptr(),
                ws::POPUP,
                0,
                0,
                300,
                260,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!parent.is_null());

            let h_box1 = CreateWindowExW(
                0,
                static_cls.as_ptr(),
                to_wide_z("Box1").as_ptr(),
                ws::CHILD,
                16,
                20,
                160,
                126,
                parent,
                COLOR_BOX1 as usize,
                null_mut(),
                null_mut(),
            );
            let h_custom = CreateWindowExW(
                0,
                static_cls.as_ptr(),
                to_wide_z("Custom1").as_ptr(),
                ws::CHILD,
                16,
                160,
                160,
                46,
                parent,
                COLOR_CUSTOM1 as usize,
                null_mut(),
                null_mut(),
            );
            assert!(!h_box1.is_null() && !h_custom.is_null());

            // Forward WM_KEYDOWN & WM_CHAR to parent with reentrant WantArrows check.
            PARENT_REENTRANT_CHILD.set(h_box1 as usize);
            PARENT_REENTRANT_DLGCODE.set(0);
            assert_eq!(
                WantArrows(h_box1, WM_KEYDOWN, 0x27, 0x1234),
                (WM_KEYDOWN as LRESULT) ^ 0x55AA
            );
            assert_eq!(PARENT_LAST_MSG.get(), WM_KEYDOWN);
            assert_eq!(PARENT_LAST_WP.get(), 0x27);
            assert_eq!(PARENT_LAST_LP.get(), 0x1234);
            assert_eq!(PARENT_REENTRANT_DLGCODE.get(), 0x81);

            assert_eq!(
                WantArrows(h_box1, WM_CHAR, b'A' as usize, 0x5678),
                (WM_CHAR as LRESULT) ^ 0x55AA
            );
            assert_eq!(PARENT_LAST_MSG.get(), WM_CHAR);
            assert_eq!(PARENT_LAST_WP.get(), b'A' as usize);
            assert_eq!(PARENT_LAST_LP.get(), 0x5678);
            PARENT_REENTRANT_CHILD.set(0);

            // Unaligned COLORINFO struct at +1 offset: +0x3a = 0 (basic), +0x38 = 48 (custom).
            let mut ci_raw = [0u8; 0x41];
            let ci_ptr = ci_raw.as_mut_ptr().add(1);
            ci_ptr
                .add(COLORINFO_CUSTOM_BOX_OFFSET)
                .cast::<u16>()
                .write_unaligned(48);
            ci_ptr
                .add(COLORINFO_BASIC_BOX_OFFSET)
                .cast::<u16>()
                .write_unaligned(0);
            assert_ne!(
                SetPropW(parent, COMMDLG_PROP_ATOM as LPCWSTR, ci_ptr as usize),
                FALSE
            );

            // Seed known pixels on parent DC at expected inflated focus-rect corners:
            // basic[0] = (20, 23, 33, 38) -> inflated (17, 20, 36, 41)
            // custom[48] = (20, 163, 33, 178) -> inflated (17, 160, 36, 181)
            let hdc = GetDC(parent);
            assert_ne!(hdc, 0);
            gdi32::SetPixel(hdc, 17, 20, 0x0011_2233);
            gdi32::SetPixel(hdc, 25, 30, 0x0011_2233);
            gdi32::SetPixel(hdc, 17, 160, 0x0011_2233);
            ReleaseDC(parent, hdc);

            WantArrows(h_box1, WM_SETFOCUS, 0, 0);
            let hdc = GetDC(parent);
            assert_eq!(gdi32::GetPixel(hdc, 17, 20), 0x00ee_ddcc);
            assert_eq!(gdi32::GetPixel(hdc, 25, 30), 0x0011_2233);
            ReleaseDC(parent, hdc);

            WantArrows(h_box1, WM_KILLFOCUS, 0, 0);
            let hdc = GetDC(parent);
            assert_eq!(gdi32::GetPixel(hdc, 17, 20), 0x0011_2233);
            ReleaseDC(parent, hdc);

            WantArrows(h_custom, WM_SETFOCUS, 0, 0);
            let hdc = GetDC(parent);
            assert_eq!(gdi32::GetPixel(hdc, 17, 160), 0x00ee_ddcc);
            ReleaseDC(parent, hdc);

            WantArrows(h_custom, WM_KILLFOCUS, 0, 0);
            let hdc = GetDC(parent);
            assert_eq!(gdi32::GetPixel(hdc, 17, 160), 0x0011_2233);
            ReleaseDC(parent, hdc);

            // Out-of-bounds box index and unmapped property pointer are rejected cleanly.
            ci_ptr
                .add(COLORINFO_BASIC_BOX_OFFSET)
                .cast::<u16>()
                .write_unaligned(99);
            WantArrows(h_box1, WM_SETFOCUS, 0, 0);
            let hdc = GetDC(parent);
            assert_eq!(gdi32::GetPixel(hdc, 17, 20), 0x0011_2233);
            ReleaseDC(parent, hdc);

            assert_ne!(
                SetPropW(parent, COMMDLG_PROP_ATOM as LPCWSTR, 0x1000),
                FALSE
            );
            WantArrows(h_box1, WM_SETFOCUS, 0, 0);

            // Non-intercepted messages delegate to the Static class window procedure.
            let label = to_wide_z("Swatch");
            assert_eq!(
                WantArrows(h_box1, WM_SETTEXT, 0, label.as_ptr() as LPARAM),
                1
            );
            let mut got = [0u16; 16];
            assert_eq!(
                WantArrows(h_box1, WM_GETTEXT, got.len(), got.as_mut_ptr() as LPARAM),
                6
            );
            assert_eq!(&got[..6], &label[..6]);

            RemovePropW(parent, COMMDLG_PROP_ATOM as LPCWSTR);
            DestroyWindow(parent);
            UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn lb_and_ok_subclass_focus_state_machine_and_reentrancy() {
        unsafe {
            KILL_FOCUS_OK.store(false, Ordering::SeqCst);
            LB_SETCURSEL_COUNT.set(0);
            LB_SETCURSEL_LAST_WP.set(0);

            let cls = to_wide_z("ComdlgRetailSubclassParent");
            let lb_cls = to_wide_z("ListBox");
            let btn_cls = to_wide_z("Button");
            let wc = WNDCLASS {
                style: 0,
                wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            assert_ne!(RegisterClassW(&wc), 0);

            let parent = CreateWindowExW(
                0,
                cls.as_ptr(),
                to_wide_z("FileDlg").as_ptr(),
                ws::POPUP,
                0,
                0,
                320,
                200,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            let h_lb = CreateWindowExW(
                0,
                lb_cls.as_ptr(),
                to_wide_z("").as_ptr(),
                ws::CHILD,
                8,
                8,
                140,
                120,
                parent,
                LST2_ID as usize,
                null_mut(),
                null_mut(),
            );
            let h_ok = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                to_wide_z("OK").as_ptr(),
                ws::CHILD,
                160,
                8,
                80,
                24,
                parent,
                IDOK as usize,
                null_mut(),
                null_mut(),
            );
            let h_other = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                to_wide_z("Cancel").as_ptr(),
                ws::CHILD,
                160,
                40,
                80,
                24,
                parent,
                2,
                null_mut(),
                null_mut(),
            );
            assert!(!parent.is_null() && !h_lb.is_null() && !h_ok.is_null() && !h_other.is_null());

            // Subclass both controls via registered host wndproc handles.
            let lb_handle = register_typed_host_wndproc(test_lb_trampoline);
            let ok_handle = register_typed_host_wndproc(dwOKSubclass);
            assert_ne!(SetWindowLongPtrW(h_lb, GWLP_WNDPROC, lb_handle as isize), 0);
            assert_ne!(SetWindowLongPtrW(h_ok, GWLP_WNDPROC, ok_handle as isize), 0);

            // Populate listbox through dwLBSubclass delegation.
            for item in ["dir0", "dir1", "dir2"] {
                let w = to_wide_z(item);
                assert!(SendMessageW(h_lb, LB_ADDSTRING, 0, w.as_ptr() as LPARAM) >= 0);
            }
            assert_eq!(SendMessageW(h_lb, LB_SETCURSEL, 2, 0), 2);
            assert_eq!(SendMessageW(h_lb, LB_GETCURSEL, 0, 0), 2);

            // Unaligned OFN property buffer at +1 offset, with +0x1054 = 2 (restores index 1).
            let mut ofn_raw = vec![0u8; OFN_DIR_CURSEL_OFFSET + 8];
            let ofn_ptr = ofn_raw.as_mut_ptr().add(1);
            ofn_ptr
                .add(OFN_DIR_CURSEL_OFFSET)
                .cast::<u32>()
                .write_unaligned(2);
            assert_ne!(
                SetPropW(parent, COMMDLG_PROP_ATOM as LPCWSTR, ofn_ptr as usize),
                FALSE
            );

            // 1. Focus moves from listbox to h_other (not IDOK): restores selection to 2 - 1 = 1.
            let before = LB_SETCURSEL_COUNT.get();
            SendMessageW(h_lb, WM_KILLFOCUS, h_other as usize, 0);
            assert_eq!(LB_SETCURSEL_COUNT.get(), before + 1);
            assert_eq!(LB_SETCURSEL_LAST_WP.get(), 1);
            assert_eq!(SendMessageW(h_lb, LB_GETCURSEL, 0, 0), 1);
            assert!(!KILL_FOCUS_OK.load(Ordering::SeqCst));

            // 2. Focus moves from listbox to IDOK: preserves selection 2 and arms KILL_FOCUS_OK.
            assert_eq!(SendMessageW(h_lb, LB_SETCURSEL, 2, 0), 2);
            let before = LB_SETCURSEL_COUNT.get();
            SendMessageW(h_lb, WM_KILLFOCUS, h_ok as usize, 0);
            assert_eq!(LB_SETCURSEL_COUNT.get(), before);
            assert_eq!(SendMessageW(h_lb, LB_GETCURSEL, 0, 0), 2);
            assert!(KILL_FOCUS_OK.load(Ordering::SeqCst));

            // 3. Focus leaves IDOK: dwOKSubclass restores lst2 selection to 1, disarms flag,
            //    and delegates WM_KILLFOCUS to Button proc (clearing BST_FOCUS).
            SendMessageW(h_ok, WM_SETFOCUS, 0, 0);
            assert_ne!(SendMessageW(h_ok, BM_GETSTATE, 0, 0) & BST_FOCUS, 0);
            let before = LB_SETCURSEL_COUNT.get();
            SendMessageW(h_ok, WM_KILLFOCUS, h_other as usize, 0);
            assert_eq!(LB_SETCURSEL_COUNT.get(), before + 1);
            assert_eq!(SendMessageW(h_lb, LB_GETCURSEL, 0, 0), 1);
            assert!(!KILL_FOCUS_OK.load(Ordering::SeqCst));
            assert_eq!(SendMessageW(h_ok, BM_GETSTATE, 0, 0) & BST_FOCUS, 0);

            // 4. Second WM_KILLFOCUS on IDOK while disarmed does not touch lst2.
            assert_eq!(SendMessageW(h_lb, LB_SETCURSEL, 2, 0), 2);
            let before = LB_SETCURSEL_COUNT.get();
            SendMessageW(h_ok, WM_KILLFOCUS, h_other as usize, 0);
            assert_eq!(LB_SETCURSEL_COUNT.get(), before);
            assert_eq!(SendMessageW(h_lb, LB_GETCURSEL, 0, 0), 2);

            // 5. Value 0 at +0x1054 wraps to 0xffff_ffff (-1), deselecting the listbox.
            ofn_ptr
                .add(OFN_DIR_CURSEL_OFFSET)
                .cast::<u32>()
                .write_unaligned(0);
            SendMessageW(h_lb, WM_KILLFOCUS, h_other as usize, 0);
            assert_eq!(LB_SETCURSEL_LAST_WP.get(), 0xffff_ffff);
            assert_eq!(SendMessageW(h_lb, LB_GETCURSEL, 0, 0), LB_ERR);

            // 6. Unmapped prop pointer is rejected safely by both subclasses.
            assert_ne!(
                SetPropW(parent, COMMDLG_PROP_ATOM as LPCWSTR, 0x1000),
                FALSE
            );
            SendMessageW(h_lb, WM_KILLFOCUS, h_other as usize, 0);
            SendMessageW(h_lb, WM_KILLFOCUS, h_ok as usize, 0);
            SendMessageW(h_ok, WM_KILLFOCUS, h_other as usize, 0);

            RemovePropW(parent, COMMDLG_PROP_ATOM as LPCWSTR);
            DestroyWindow(parent);
            UnregisterClassW(cls.as_ptr(), null_mut());
            KILL_FOCUS_OK.store(false, Ordering::SeqCst);
        }
    }
}
