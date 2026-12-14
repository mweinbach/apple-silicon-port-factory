//! Shell icon extraction, image lists and icon location handling.
//!
//! Adapted for the native USER32 and COMCTL32 handles from Wine 12.0-rc2,
//! dlls/shell32/{iconcache,classes,folders,shell32_main,shellord}.c, shresdef.h, shell32.rc,
//! dlls/user32/exticon.c and include/{shellapi.h,shlobj.h,shobjidl.idl}.
//! Copyright 1997–1998 Marcus Meissner, 1998–2000 Juergen Schmied,
//! 2003 Alexandre Julliard and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later.
//! The built-in shell's small vector drawings are original to this runtime.
//! No icon assets are taken from Wine or a Windows installation.

use super::{SHGFI_ICON, SHGFI_ICONLOCATION, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES};
use crate::com::{
    com_add_ref, com_call_slot_raw, com_release, guid, qi_from_table, register_vtable_once, ComObj,
    ComPtr, Guid,
};
use crate::kernel32::{memory::inaccessible, sysinfo::SYSTEM_DIR};
use crate::misc::comctl32::drawing::blend_pixel;
use crate::misc::comctl32_v6 as lists;
use crate::strings::{to_wide_z, write_ansi_buf, write_wide_buf};
use crate::types::*;
use crate::user32::{
    controls, cursor, message::SendMessageW, misc::GetSystemMetrics, window, ws, POINT, RECT,
};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

mod default;
pub use default::{FreeIconList, SHCreateDefaultExtractIcon};
mod handlers;
mod links;
mod picker;
pub use picker::PickIconDlg;

const MAX_PATH: usize = 260;
const GIL_SIMULATEDOC: u32 = 1;
const GIL_PERINSTANCE: u32 = 2;
const GIL_NOTFILENAME: u32 = 8;
const GIL_SHIELD: u32 = 0x200;
const GIL_FORCENOSHIELD: u32 = 0x400;

fn shell_dll() -> String {
    format!(r"{SYSTEM_DIR}\shell32.dll")
}

unsafe fn accessible<T>(ptr: *const T, count: usize, write: bool) -> bool {
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    ptr as usize > u16::MAX as usize
        && inaccessible(ptr as usize, bytes, write).is_none()
        && crate::heap::size(ptr.cast_mut().cast()).is_none_or(|n| bytes <= n)
}

unsafe fn optional_out<T>(p: *mut T) -> bool {
    p.is_null() || accessible(p, 1, true)
}

fn outputs_overlap<T, U>(a: *const T, n: usize, b: *const U, m: usize) -> bool {
    if a.is_null() || b.is_null() || n == 0 || m == 0 {
        return false;
    }
    let a = a as usize;
    let b = b as usize;
    a < b.saturating_add(m.saturating_mul(std::mem::size_of::<U>()))
        && b < a.saturating_add(n.saturating_mul(std::mem::size_of::<T>()))
}

unsafe fn separate_outputs<T>(a: *mut T, b: *mut T) -> bool {
    optional_out(a) && optional_out(b) && !outputs_overlap(a, 1, b, 1)
}

fn path_bytes(text: &str, wide: bool) -> usize {
    if wide {
        (text.encode_utf16().count() + 1) * 2
    } else {
        text.len() + 1
    }
}

// Check each page before reading the first unit on it. A WCHAR can straddle
// two guest pages even when the file name begins in a readable mapping.
unsafe fn icon_path(p: *const u8, wide: bool, limit: usize) -> Option<String> {
    if p as usize <= u16::MAX as usize {
        return None;
    }
    let step = if wide { 2 } else { 1 };
    if inaccessible(p as usize, step, false).is_some() {
        return None;
    }
    let max = crate::heap::size(p.cast_mut().cast()).unwrap_or(usize::MAX) / step;
    let mut probed = 0;
    let mut text = Vec::new();
    for i in 0..limit.min(max) {
        let at = (p as usize).checked_add(i * step)?;
        let end = at.checked_add(step)?;
        if end > probed {
            let span = (4096 - (at & 4095)).max(step);
            if inaccessible(at, span, false).is_some() {
                return None;
            }
            probed = at.checked_add(span)?;
        }
        let unit = if wide {
            p.cast::<u16>().add(i).read_unaligned()
        } else {
            *p.add(i) as u16
        };
        if unit == 0 {
            return if wide {
                String::from_utf16(&text).ok()
            } else {
                let bytes = text.into_iter().map(|c| c as u8).collect::<Vec<_>>();
                String::from_utf8(bytes).ok()
            };
        }
        text.push(unit);
    }
    None
}

unsafe fn write_path(p: *mut u8, wide: bool, cap: usize, text: &str) -> bool {
    if wide {
        let len = text.encode_utf16().count() + 1;
        len <= cap
            && accessible(p.cast::<u16>(), len, true)
            && write_wide_buf(text, p.cast(), cap).0
    } else {
        let len = text.len() + 1;
        len <= cap && accessible(p, len, true) && write_ansi_buf(text, p, cap).0
    }
}

// Only transfer ownership when every required output can be published.
#[derive(Default)]
struct Icon(usize);

impl Icon {
    fn take(&mut self) -> usize {
        std::mem::take(&mut self.0)
    }

    unsafe fn publish(&mut self, dst: *mut usize) {
        if !dst.is_null() {
            dst.write_unaligned(self.take());
        }
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                cursor::DestroyIcon(self.0);
            }
        }
    }
}

// Sorted group resource IDs in the built-in shell, from shresdef.h. Keep
// group ordinals distinct from negative resource IDs, including sparse IDs.
// There is one scalable image per group, with the same image and group ID.
// Include the header-defined empty bin and three default printers (32,
// 168..170) in addition to the groups declared in shell32.rc. Its blank
// resources intentionally use a transparent, fully masked image.
const BUILTIN_ICONS: &[u16] = &[
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50,
    51, 52, 53, 54, 133, 134, 135, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 151,
    152, 153, 154, 155, 156, 157, 160, 161, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175,
    176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 191, 192, 193, 194, 196, 197, 198,
    199, 200, 210, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235,
    236, 237, 238, 239, 240, 241, 242, 243, 244, 245, 246, 247, 251, 252, 254, 258, 260, 261, 262,
    263, 264, 266, 267, 269, 271, 272, 273, 276, 279, 281, 289, 291, 292, 293, 294, 295, 296, 297,
    298, 302, 304, 311, 312, 313, 318, 319, 320, 321, 322, 323, 324, 325, 326, 327, 328, 329, 330,
    331, 337, 338, 512, 1001, 8240, 16747,
];

pub(crate) fn builtin_icon_index(index: i32) -> Option<usize> {
    if index < 0 {
        BUILTIN_ICONS
            .binary_search(&u16::try_from(index.unsigned_abs()).ok()?)
            .ok()
    } else {
        ((index as usize) < BUILTIN_ICONS.len()).then_some(index as usize)
    }
}

// Draw in a 32-unit square with transparent exterior. As in shell32.rc,
// several kinds of document, drive, folder and printer reuse the same art.
fn shell_pixel(id: u16, x: i32, y: i32) -> u32 {
    const INK: u32 = 0xff294461;
    const PAPER: u32 = 0xfff7fbff;
    const BLUE: u32 = 0xff276fbe;
    const SKY: u32 = 0xff80cafe;
    const GOLD: u32 = 0xffffce54;
    const AMBER: u32 = 0xffcb7d0e;
    const GREY: u32 = 0xffa8bdd0;
    const RED: u32 = 0xffcc373c;
    const GREEN: u32 = 0xff248657;
    let rect = |l, t, r, b| x >= l && x < r && y >= t && y < b;
    let disk = |cx: i32, cy: i32, r| (x - cx).pow(2) + (y - cy).pow(2) <= r * r;
    let line = |a: i32, b: i32| (a - b).abs() <= 1;
    let u = (x - 16).abs();
    let v = (y - 16).abs();

    // Canonicalize duplicate artwork by resource name in shell32.rc.
    // Keep separate group and image IDs for the caller, even for aliases.
    let id = match id {
        2 | 133 | 151 | 152 | 154..=157 | 178 | 223 => 1, // document
        25 | 153 | 160 | 182..=185 | 328 => 3,            // window
        34 | 37..=39 | 43 | 138 | 172 | 174 | 176 | 210 | 258 | 264 | 267 | 319 | 326 => 4,
        20 | 29 | 31 | 186 | 187 => 5,                  // open folder
        7 | 8 | 229 | 230 | 233 | 234 | 312 | 313 => 6, // disk drive
        54 | 166 | 167 => 9,                            // drive
        291 => 12,                                      // optical drive
        179 | 193 | 239 | 244 | 247 | 251 | 273 | 276 | 512 => 14, // internet
        18 | 19 | 175 => 15,                            // network
        180 | 181 | 8240 => 16,                         // my computer
        139..=141 | 196..=199 | 245 | 252 | 272 | 311 => 17, // printer
        327 => 21,                                      // recent
        36 | 137 | 177 | 321 | 330 => 22,               // settings
        46 | 134 | 135 | 281 | 323 | 337 => 23,         // search
        263 | 289 | 324 => 24,                          // help
        331 => 27,                                      // eject
        49 | 221 | 329 => 28,                           // shut down
        192 => 33,                                      // full recycle bin
        42 | 171 => 40,                                 // menu
        222 | 228 | 260 | 266 | 292..=298 | 302 | 304 | 318 | 320 => 41, // optical disc
        173 | 322 => 44,                                // favorites
        325 => 45,                                      // log off
        148 | 271 => 47,                                // update
        194 => 48,                                      // security
        50..=53 | 231 | 232 => return 0,                // blank
        143 | 144 | 191 | 254 => 142,                   // trash file
        145 | 146 | 161 | 261 | 262 => 240,             // delete
        147 => 242,                                     // rename
        165 => 243,                                     // copy
        338 => 200,                                     // restricted
        269 | 279 => 220,                               // users
        227 => 224,                                     // video
        236..=238 => 235,                               // documents folder
        _ => id,
    };
    match id {
        1 | 21 => {
            if id == 21 && disk(22, 22, 9) {
                if !disk(22, 22, 7) {
                    return BLUE;
                }
                return if rect(21, 17, 23, 23) || rect(22, 21, 27, 23) {
                    INK
                } else {
                    PAPER
                };
            }
            if !rect(5, 2, 27, 30) || x - y > 16 {
                return 0;
            }
            if x >= 17 && y < 12 {
                return BLUE;
            }
            if !rect(7, 4, 25, 28) {
                return INK;
            }
            if rect(10, 14, 22, 16) || rect(10, 18, 22, 20) || rect(10, 22, 18, 24) {
                return BLUE;
            }
            PAPER
        }
        3 => {
            if !rect(2, 4, 30, 28) {
                return 0;
            }
            if rect(5, 6, 8, 9) || rect(10, 6, 13, 9) {
                return PAPER;
            }
            if rect(4, 11, 28, 26) {
                if rect(8, 14, 24, 16) || rect(8, 18, 20, 20) {
                    return GREY;
                }
                return PAPER;
            }
            BLUE
        }
        4 | 5 => {
            let open = id == 5;
            if open && y >= 12 && y < 27 && 3 * x + y >= 33 && 3 * x + y < 105 {
                return GOLD;
            }
            if !rect(2, 8, 28, 27) && !rect(2, 5, 13, 8) {
                return 0;
            }
            if open && rect(5, 10, 25, 22) {
                return PAPER;
            }
            if y < 11 || open {
                return AMBER;
            }
            GOLD
        }
        6 => {
            if !rect(4, 3, 28, 29) || x - y > 20 {
                return 0;
            }
            if rect(9, 3, 21, 13) {
                return if rect(16, 5, 19, 11) { INK } else { GREY };
            }
            if rect(8, 17, 24, 29) {
                return if rect(11, 20, 21, 22) { GREY } else { PAPER };
            }
            BLUE
        }
        9..=13 => {
            if !rect(2, 6, 30, 26) || u * 4 > y + 39 {
                return 0;
            }
            if y < 17 {
                return GREY;
            }
            if id == 12 && rect(5, 19, 22, 21) {
                return PAPER;
            }
            if matches!(id, 10 | 11) && rect(5, 19, 12, 24) {
                return if id == 11 { RED } else { SKY };
            }
            if disk(25, 21, 1) {
                return GOLD;
            }
            INK
        }
        14 => {
            if !disk(16, 16, 13) {
                return 0;
            }
            if !disk(16, 16, 11) || v <= 1 || (u * u * 4 + v * v - 120).abs() <= 35 {
                return BLUE;
            }
            SKY
        }
        15 => {
            if rect(15, 11, 17, 16) || rect(8, 15, 25, 17) || ((u - 8).abs() < 2 && v < 6) {
                return INK;
            }
            if rect(10, 3, 22, 12) || rect(2, 20, 14, 29) || rect(18, 20, 30, 29) {
                return BLUE;
            }
            0
        }
        16 | 35 => {
            if rect(5, 6, 27, 20) {
                return SKY;
            }
            if rect(2, 3, 30, 23) || rect(14, 23, 18, 27) || rect(8, 26, 24, 29) {
                return INK;
            }
            0
        }
        17 | 168..=170 => {
            if id != 17 && disk(23, 23, 8) {
                return if (x < 22 && x >= 17 && line(y, x + 5)) || (x >= 22 && line(x + y, 49)) {
                    PAPER
                } else {
                    GREEN
                };
            }
            if rect(8, 18, 24, 30) || rect(8, 2, 24, 10) {
                if x == 8 || x == 23 || y == 2 || y == 29 || rect(11, 22, 21, 24) {
                    return BLUE;
                }
                return PAPER;
            }
            if disk(25, 13, 1) {
                return GOLD;
            }
            if rect(2, 10, 30, 23) {
                return INK;
            }
            0
        }
        22 => {
            if disk(16, 16, 5) {
                return 0;
            }
            if disk(16, 16, 11)
                || (u <= 3 && v <= 14)
                || (v <= 3 && u <= 14)
                || ((u - v).abs() <= 3 && u + v <= 20)
            {
                return BLUE;
            }
            0
        }
        23 => {
            if disk(12, 12, 7) {
                return SKY;
            }
            if disk(12, 12, 10) || (rect(17, 17, 30, 30) && (x - y).abs() <= 2) {
                return INK;
            }
            0
        }
        24 | 1001 => {
            if !disk(16, 16, 13) {
                return 0;
            }
            let question =
                (disk(16, 12, 6) && !disk(16, 12, 3) && (x > 15 || y < 13)) || rect(14, 16, 18, 20);
            let info = disk(16, 9, 2) || rect(14, 14, 18, 22) || rect(12, 22, 20, 25);
            if (id == 24 && (question || disk(16, 24, 2))) || (id == 1001 && info) {
                return PAPER;
            }
            BLUE
        }
        26 => {
            if disk(16, 16, 13) && !disk(21, 11, 12) {
                GOLD
            } else {
                0
            }
        }
        27 => {
            if (y < 19 && y >= 5 && u < y - 4) || rect(3, 22, 30, 26) {
                BLUE
            } else {
                0
            }
        }
        28 => {
            if rect(14, 2, 18, 17) || (disk(16, 17, 12) && !disk(16, 17, 8) && (u > 4 || y > 15)) {
                RED
            } else {
                0
            }
        }
        30 => Overlay::Link.pixel(x, y),
        32 | 33 | 142 => {
            if id == 142 && rect(15, 15, 29, 31) {
                return if !rect(17, 17, 27, 29) || (rect(19, 21, 25, 26) && y % 3 == 0) {
                    BLUE
                } else {
                    PAPER
                };
            }
            if rect(4, 6, 28, 10) || rect(12, 3, 20, 6) {
                return INK;
            }
            if !rect(6, 11, 26, 29) {
                return 0;
            }
            if id == 33 && rect(8, 13, 24, 27) {
                return GREEN;
            }
            if rect(9, 12, 23, 26) && u != 3 {
                return PAPER;
            }
            GREY
        }
        40 => {
            if rect(3, 4, 29, 28) && (y - 4) % 8 < 5 {
                BLUE
            } else {
                0
            }
        }
        41 => {
            if disk(16, 16, 3) || !disk(16, 16, 13) {
                return 0;
            }
            if disk(16, 16, 6) || line(u, v) {
                SKY
            } else {
                GREY
            }
        }
        44 => {
            if (y > 1 && y <= 21 && u * 2 < y)
                || (y >= 12 && y < 25 && u + y - 12 <= 14)
                || (y > 19 && y < 29 && u < 10 && y - u < 22)
            {
                GOLD
            } else {
                0
            }
        }
        45 => {
            if rect(12, 14, 29, 18) || (x >= 20 && x + v <= 29) {
                return RED;
            }
            if rect(3, 4, 17, 28) && !rect(6, 7, 17, 25) {
                return INK;
            }
            0
        }
        47 => {
            if (disk(16, 16, 12) && !disk(16, 16, 8) && (x > 16 || y < 16))
                || (rect(8, 4, 17, 16) && x + y > 18)
            {
                BLUE
            } else {
                0
            }
        }
        48 => {
            if rect(6, 13, 26, 29) {
                return if disk(16, 20, 2) || rect(15, 20, 17, 25) {
                    INK
                } else {
                    GOLD
                };
            }
            if disk(16, 11, 8) && !disk(16, 11, 5) {
                return INK;
            }
            0
        }
        200 | 240 => {
            if !disk(16, 16, 13) {
                return 0;
            }
            if id == 200 {
                if disk(16, 16, 9) && !line(x, y) {
                    return PAPER;
                }
            } else if u + v <= 13 && line(u, v) {
                return PAPER;
            }
            RED
        }
        220 => {
            if disk(11, 10, 6) || (disk(11, 26, 9) && y < 28) {
                return BLUE;
            }
            if disk(22, 11, 5) || (disk(22, 25, 8) && y < 28) {
                return GREEN;
            }
            0
        }
        224 => {
            if !rect(2, 5, 30, 27) {
                return 0;
            }
            if !(6..26).contains(&x) && y % 5 < 3 {
                return PAPER;
            }
            if rect(7, 8, 25, 24) {
                return if x >= 12 && x + 2 * v <= 22 {
                    PAPER
                } else {
                    BLUE
                };
            }
            INK
        }
        225 => {
            if rect(10, 7, 13, 24)
                || rect(23, 4, 26, 21)
                || (rect(10, 4, 26, 12) && (36..57).contains(&(4 * y + x)))
                || disk(8, 24, 5)
                || disk(21, 21, 5)
            {
                BLUE
            } else {
                0
            }
        }
        226 => {
            if !rect(2, 4, 30, 28) {
                return 0;
            }
            if !rect(4, 6, 28, 26) {
                return INK;
            }
            if disk(21, 11, 3) {
                return GOLD;
            }
            if y >= 14 + (x - 10).abs() || y >= 17 + (x - 21).abs() {
                GREEN
            } else {
                SKY
            }
        }
        235 => {
            if rect(7, 3, 25, 20) {
                if !rect(9, 5, 23, 20) || (rect(11, 8, 21, 15) && y % 4 < 2) {
                    return BLUE;
                }
                return PAPER;
            }
            if rect(2, 12, 30, 28) {
                return if y <= 19 { AMBER } else { GOLD };
            }
            0
        }
        241 => {
            if (u <= 1 && v <= 13) || (v <= 1 && u <= 13) || (u + v <= 15 && (u >= 9 || v >= 9)) {
                BLUE
            } else {
                0
            }
        }
        243 => {
            if rect(11, 9, 29, 30) {
                return if !rect(13, 11, 27, 28) || (rect(16, 14, 24, 24) && y % 4 < 2) {
                    BLUE
                } else {
                    PAPER
                };
            }
            if rect(3, 2, 21, 23) {
                return if rect(5, 4, 19, 21) { PAPER } else { INK };
            }
            0
        }
        246 => {
            if x >= 7 && x + 2 * v <= 29 {
                GREEN
            } else {
                0
            }
        }
        242 => {
            if x + y >= 26 && x + y < 36 && x - y <= 21 && y - x <= 24 {
                return if x - y > 14 { RED } else { GOLD };
            }
            if rect(4, 27, 28, 30) {
                return INK;
            }
            0
        }
        16747 => {
            if y < 3 || y >= 30 || u > 12 || y + u > 30 {
                return 0;
            }
            if (x < 16) == (y < 16) {
                BLUE
            } else {
                GOLD
            }
        }
        _ => 0,
    }
}

unsafe fn icon_from_bgra(width: usize, height: usize, pixels: &[u8]) -> Icon {
    let stride = width.div_ceil(16) * 2;
    let mut and = vec![0u8; stride * height];
    for (i, p) in pixels.chunks_exact(4).enumerate() {
        if p[3] < 128 {
            let x = i % width;
            and[i / width * stride + x / 8] |= 0x80 >> (x % 8);
        }
    }
    Icon(cursor::CreateIcon(
        NULL,
        width as i32,
        height as i32,
        1,
        32,
        and.as_ptr(),
        pixels.as_ptr(),
    ))
}

// SHGetIconOverlayIndex uses one-based slots, independent of an image's
// ordinary system list index. Load the four standard overlays up front.
// Their pixels also drive SHGFI_LINKOVERLAY and the shell's link resource.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Overlay {
    Share,
    Link,
    SlowFile,
    Default,
}

impl Overlay {
    const ALL: [Self; 4] = [Self::Share, Self::Link, Self::SlowFile, Self::Default];

    fn from_id(index: i32) -> Option<Self> {
        // IDO_SHGIOI_* in shlobj_core.h. Older MinGW-w64 shlobj.h also
        // supplies the latter two IDs as the sign-extended -3 and -4.
        match index {
            0x0fff_ffff => Some(Self::Share),
            0x0fff_fffe => Some(Self::Link),
            0x0fff_fffd | -3 => Some(Self::SlowFile),
            0x0fff_fffc | -4 => Some(Self::Default),
            _ => None,
        }
    }

    fn slot(self) -> i32 {
        self as i32 + 1
    }

    fn pixel(self, x: i32, y: i32) -> u32 {
        let y = y - 18;
        if !(0..14).contains(&x) || !(0..14).contains(&y) {
            return 0;
        }
        const PAPER: u32 = 0xffff_ffff;
        const BLUE: u32 = 0xff276fbe;
        const GREEN: u32 = 0xff248657;
        let d = (x - 7).pow(2) + (y - 7).pow(2);
        match self {
            Self::Link => {
                if (x >= 5 && x < 12 && (2..9).contains(&y) && x >= y + 3)
                    || ((2..11).contains(&x) && (x + y - 13).abs() <= 1)
                {
                    BLUE
                } else {
                    PAPER
                }
            }
            Self::Share => {
                let head = (x - 5).pow(2) + (y - 4).pow(2) <= 5;
                let shoulders = (x - 5).pow(2) + (y - 12).pow(2) <= 20;
                if head || shoulders {
                    BLUE
                } else if (x - 10).pow(2) + (y - 5).pow(2) <= 4
                    || (x - 10).pow(2) + (y - 12).pow(2) <= 12
                {
                    GREEN
                } else {
                    PAPER
                }
            }
            Self::SlowFile => {
                if d > 49 {
                    0
                } else if d >= 32
                    || (x == 7 && (3..=7).contains(&y))
                    || (y == 7 && (7..=11).contains(&x))
                {
                    BLUE
                } else {
                    PAPER
                }
            }
            Self::Default => {
                if d > 49 {
                    0
                } else if (x >= 3 && x <= 6 && (y - x - 3).abs() <= 1)
                    || (x >= 6 && x <= 11 && (x + y - 15).abs() <= 1)
                {
                    PAPER
                } else {
                    GREEN
                }
            }
        }
    }
}

unsafe fn draw_icon(width: i32, height: i32, pixel: impl Fn(i32, i32) -> u32) -> Icon {
    if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
        return Icon::default();
    }
    let mut color = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let value = pixel((2 * x + 1) * 16 / width, (2 * y + 1) * 16 / height);
            color.extend_from_slice(&value.to_le_bytes());
        }
    }
    icon_from_bgra(width as usize, height as usize, &color)
}

unsafe fn builtin_icon(id: u16, width: i32, height: i32) -> Icon {
    if BUILTIN_ICONS.binary_search(&id).is_err() {
        return Icon::default();
    }
    draw_icon(width, height, |x, y| shell_pixel(id, x, y))
}

// USER32 calls this only for shell32.dll after an unsuccessful VFS search.
// A real file with the same basename must always use its own resources.
pub(crate) unsafe fn extract_builtin_icons(
    index: i32,
    cx: i32,
    cy: i32,
    out: *mut usize,
    ids: *mut u32,
    count: u32,
    flags: u32,
) -> u32 {
    if out.is_null() && ids.is_null() {
        return BUILTIN_ICONS.len() as u32;
    }
    let pair = cx as u32 >> 16 != 0 && cy as u32 >> 16 != 0;
    if count == 0 || (pair && count & 1 != 0) {
        return 0;
    }
    if flags & !(0x02 | 0x10 | 0x40) != 0 {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let Some(start) = builtin_icon_index(index) else {
        if !ids.is_null() && accessible(ids, 1, true) {
            ids.write_unaligned(u32::MAX);
        }
        return 0;
    };
    let per_group = if pair { 2 } else { 1 };
    let n = (count as usize).min((BUILTIN_ICONS.len() - start) * per_group);
    if (!out.is_null() && !accessible(out, n, true))
        || (!ids.is_null() && !accessible(ids, n, true))
        || outputs_overlap(out, n, ids, n)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    // Match the disk extractor's retained image bound and publish whole
    // groups only. Failure to make a small copy must not leak its large mate.
    let mut sizes = [(0, 0); 2];
    let mut bytes = 0;
    for (slot, size) in sizes[..per_group].iter_mut().enumerate() {
        let mut w = (cx >> (slot * 16)) & 0xffff;
        let mut h = (cy >> (slot * 16)) & 0xffff;
        if w == 0 {
            w = GetSystemMetrics(11);
        }
        if h == 0 {
            h = GetSystemMetrics(12);
        }
        if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
        *size = (w, h);
        bytes += (w as usize * 4 + (w as usize).div_ceil(16) * 2) * h as usize;
    }
    let mut budget = 80 * 1024 * 1024;
    for first in (0..n).step_by(per_group) {
        let id = BUILTIN_ICONS[start + first / per_group];
        let mut pair = [Icon::default(), Icon::default()];
        if !out.is_null() {
            if bytes > budget {
                crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
                return first as u32;
            }
            budget -= bytes;
            for (slot, &(w, h)) in sizes[..per_group].iter().enumerate() {
                pair[slot] = builtin_icon(id, w, h);
                if pair[slot].0 == 0 {
                    return first as u32;
                }
            }
        }
        for (i, icon) in pair[..per_group].iter_mut().enumerate() {
            if !out.is_null() {
                icon.publish(out.add(first + i));
            }
            if !ids.is_null() {
                ids.add(first + i).write_unaligned(id as u32);
            }
        }
    }
    n as u32
}

// ExtractIconEx and the PrivateExtractIconEx entry points share index -1
// counting, USER32's VFS path lookup, multi-group and paired-size handling.
pub unsafe extern "win64" fn ExtractIconExW(
    file: LPCWSTR,
    index: i32,
    large: *mut usize,
    small: *mut usize,
    count: u32,
) -> u32 {
    cursor::PrivateExtractIconExW(file, index, large, small, count)
}

pub unsafe extern "win64" fn ExtractIconExA(
    file: LPCSTR,
    index: i32,
    large: *mut usize,
    small: *mut usize,
    count: u32,
) -> u32 {
    cursor::PrivateExtractIconExA(file, index, large, small, count)
}

pub unsafe extern "win64" fn ExtractIconW(
    _instance: HINSTANCE,
    file: LPCWSTR,
    index: u32,
) -> usize {
    let mut out = Icon::default();
    let count = if index == u32::MAX {
        cursor::PrivateExtractIconsW(file, 0, 0, 0, null_mut(), null_mut(), 0, 0)
    } else {
        cursor::PrivateExtractIconsW(
            file,
            index as i32,
            GetSystemMetrics(11),
            GetSystemMetrics(12),
            &mut out.0,
            null_mut(),
            1,
            0,
        )
    };
    match count {
        0 | u32::MAX => 0,
        _ if index == u32::MAX => count as usize,
        _ => out.take(),
    }
}

pub unsafe extern "win64" fn ExtractIconA(instance: HINSTANCE, file: LPCSTR, index: u32) -> usize {
    let Some(name) = icon_path(file, false, 32768) else {
        return 0;
    };
    ExtractIconW(instance, to_wide_z(&name).as_ptr(), index)
}

pub unsafe extern "win64" fn DuplicateIcon(_instance: HINSTANCE, source: usize) -> usize {
    // CopyIcon duplicates the runtime color and mask planes, including a
    // monochrome XOR plane, without a lossy round trip through a display DC.
    cursor::CopyIcon(source)
}

const SHGFI_SMALLICON: u32 = 1;
const SHGFI_OPENICON: u32 = 2;
const SHGFI_SHELLICONSIZE: u32 = 4;
const SHGFI_ADDOVERLAYS: u32 = 0x20;
const SHGFI_OVERLAYINDEX: u32 = 0x40;
const SHGFI_LINKOVERLAY: u32 = 0x8000;
const SHGFI_SELECTED: u32 = 0x10000;

fn icon_pixels(handle: usize) -> Option<(usize, usize, Vec<u8>)> {
    let (width, height, mut pixels, mask, depth) = cursor::icon_frame(handle)?;
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || pixels.len() != w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }
    if depth != 32 {
        let stride = w.div_ceil(16) * 2;
        if mask.len() != stride * h {
            return None;
        }
        for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
            let x = i % w;
            let transparent = mask[i / w * stride + x / 8] & (0x80 >> (x % 8)) != 0;
            px[3] = if transparent { 0 } else { 255 };
        }
    }
    Some((w, h, pixels))
}

unsafe fn composite(base: &mut Icon, mut overlay: Icon) -> Option<()> {
    let (w, h, mut dest) = icon_pixels(base.0)?;
    if cursor::icon_dimensions(overlay.0)? != (w as u32, h as u32) {
        overlay = Icon(cursor::copy_icon_resized(overlay.0, w as i32, h as i32));
    }
    let (ow, oh, src) = icon_pixels(overlay.0)?;
    if (ow, oh) != (w, h) {
        return None;
    }
    for (bottom, top) in dest.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        blend_pixel(bottom, top);
    }
    let result = icon_from_bgra(w, h, &dest);
    if result.0 == 0 {
        return None;
    }
    *base = result;
    Some(())
}

// Keep IExtractIcon location flags separate from SHGFI flags. In
// particular, GIL_SHIELD and SHGFI_DISPLAYNAME have the same value.
#[derive(Clone, Copy, Eq, PartialEq)]
struct IconStyle {
    document: bool,
    shield: bool,
}

impl IconStyle {
    const PLAIN: Self = Self {
        document: false,
        shield: false,
    };

    fn from_gil(flags: u32) -> Self {
        Self {
            document: flags & GIL_SIMULATEDOC != 0,
            shield: flags & (GIL_SHIELD | GIL_FORCENOSHIELD) == GIL_SHIELD,
        }
    }
}

// Apply the SDK icon annotation geometry in the lower right. A 16-pixel
// icon takes a 10-pixel annotation. At other sizes use half the extent.
// https://learn.microsoft.com/windows/win32/uxguide/vis-icons
fn shield_pixel(x: usize, y: usize, w: usize, h: usize) -> u32 {
    let extent = |size: usize| if size == 16 { 10 } else { size.div_ceil(2) };
    let (cx, cy) = (extent(w), extent(h));
    let (left, top) = (w - cx, h - cy);
    if x < left || y < top {
        return 0;
    }
    let sx = (2 * (x - left) + 1) * 16 / cx;
    let sy = (2 * (y - top) + 1) * 16 / cy;
    shell_pixel(16747, sx as i32, sy as i32)
}

unsafe fn decorate(icon: &mut Icon, style: IconStyle, flags: u32) -> bool {
    if style == IconStyle::PLAIN && flags & (SHGFI_LINKOVERLAY | SHGFI_SELECTED) == 0 {
        return true;
    }
    let Some((w, h, original)) = icon_pixels(icon.0) else {
        return false;
    };
    let highlight = if flags & SHGFI_SELECTED != 0 {
        crate::user32::misc::GetSysColor(13) // COLOR_HIGHLIGHT, COLORREF
    } else {
        0
    };
    let mut pixels = original.clone();
    for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % w, i / w);
        let (u, v) = ((2 * x + 1) * 16 / w, (2 * y + 1) * 16 / h);
        if style.document {
            let paper = shell_pixel(1, u as i32, v as i32);
            px.copy_from_slice(&paper.to_le_bytes());
            if (8..24).contains(&u) && (10..26).contains(&v) {
                let sx = ((2 * x + 1) * 16 - 8 * w) / 16;
                let sy = ((2 * y + 1) * 16 - 10 * h) / 16;
                let start = (sy * w + sx) * 4;
                blend_pixel(px, &original[start..start + 4]);
            }
        }
        if style.shield {
            blend_pixel(px, &shield_pixel(x, y, w, h).to_le_bytes());
        }
        if flags & SHGFI_LINKOVERLAY != 0 {
            let arrow = Overlay::Link.pixel(u as i32, v as i32);
            if arrow != 0 {
                px.copy_from_slice(&arrow.to_le_bytes());
            }
        }
        if flags & SHGFI_SELECTED != 0 && px[3] != 0 {
            for c in 0..3 {
                px[c] = ((px[c] as u16 + ((highlight >> ((2 - c) * 8)) & 0xff) as u16) / 2) as u8;
            }
        }
    }
    let composed = icon_from_bgra(w, h, &pixels);
    if composed.0 == 0 {
        return false;
    }
    *icon = composed;
    true
}

unsafe fn icon_pair_sizes(size: u32) -> (i32, i32) {
    let lo = if size & 0xffff != 0 {
        (size & 0xffff) as i32
    } else {
        GetSystemMetrics(11)
    };
    let hi = if size >> 16 != 0 {
        (size >> 16) as i32
    } else {
        GetSystemMetrics(49)
    };
    (lo, hi)
}

pub unsafe extern "win64" fn SHDefExtractIconW(
    file: LPCWSTR,
    index: i32,
    flags: u32,
    large: *mut usize,
    small: *mut usize,
    size: u32,
) -> HRESULT {
    if !separate_outputs(large, small) {
        return E_INVALIDARG;
    }
    if flags & GIL_NOTFILENAME != 0 {
        return S_FALSE;
    }
    let (lo, hi) = icon_pair_sizes(size);
    // Request one family. An absent HIWORD must not select the next family.
    let (dim, needed) = if small.is_null() {
        (lo, 1)
    } else if large.is_null() {
        (hi, 1)
    } else {
        (lo | (hi << 16), 2)
    };
    let mut raw = [0usize; 2];
    let found = cursor::PrivateExtractIconsW(
        file,
        index,
        dim,
        dim,
        raw.as_mut_ptr(),
        null_mut(),
        needed,
        0,
    );
    let [mut first, mut second] = raw.map(Icon);
    if found == u32::MAX {
        return E_FAIL;
    }
    if found != needed || first.0 == 0 || (needed == 2 && second.0 == 0) {
        return S_FALSE;
    }
    let style = IconStyle::from_gil(flags & GIL_SIMULATEDOC);
    if style.document
        && (!decorate(&mut first, style, 0) || (needed == 2 && !decorate(&mut second, style, 0)))
    {
        return E_FAIL;
    }
    if large.is_null() {
        first.publish(small);
    } else {
        first.publish(large);
        second.publish(small);
    }
    S_OK
}

pub unsafe extern "win64" fn SHDefExtractIconA(
    file: LPCSTR,
    index: i32,
    flags: u32,
    large: *mut usize,
    small: *mut usize,
    size: u32,
) -> HRESULT {
    let Some(name) = icon_path(file, false, 32768) else {
        return E_FAIL;
    };
    SHDefExtractIconW(to_wide_z(&name).as_ptr(), index, flags, large, small, size)
}

fn registry_text(hive: usize, subkey: &str, name: &str) -> Option<String> {
    registry_string(hive, subkey, name, 2) // RRF_RT_REG_SZ after expansion
}

fn registry_string(hive: usize, subkey: &str, name: &str, types: u32) -> Option<String> {
    let mut value = [0u16; MAX_PATH];
    let mut bytes = (value.len() * 2) as u32;
    let status = unsafe {
        crate::advapi32::RegGetValueW(
            hive as HANDLE,
            to_wide_z(subkey).as_ptr(),
            to_wide_z(name).as_ptr(),
            types,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 || bytes > (MAX_PATH * 2) as u32 || bytes % 2 != 0 {
        return None;
    }
    let value = &value[..bytes as usize / 2];
    let end = value.iter().position(|c| *c == 0)?;
    if value[end..].iter().any(|&unit| unit != 0) {
        return None;
    }
    String::from_utf16(&value[..end])
        .ok()
        .filter(|s| !s.is_empty())
}

const HKCR: usize = 0x8000_0000;

fn class_for_path(path: &str) -> Option<String> {
    let ext = path.rsplit(['\\', '/']).next()?.rsplit_once('.')?.1;
    if ext.is_empty() {
        return None;
    }
    let key = format!(".{ext}");
    Some(registry_text(HKCR, &key, "").unwrap_or(key))
}

fn split_icon_location(value: &str) -> Option<(&str, i32)> {
    let (name, index) = match value.rsplit_once(',') {
        Some((name, id)) if !id.contains('"') => (name, id.trim().parse::<i32>().ok()?),
        _ => (value, 0),
    };
    let name = name.trim();
    let name = if let Some(quoted) = name.strip_prefix('"') {
        quoted.strip_suffix('"')?
    } else {
        name
    };
    (!name.is_empty() && !name.contains('"')).then_some((name, index))
}

fn class_icon(class: &str, file: &str) -> Option<(String, i32)> {
    let value = registry_text(HKCR, &format!(r"{class}\DefaultIcon"), "")?;
    let (name, index) = split_icon_location(&value)?;
    if name == "%1" {
        Some((file.to_string(), 0))
    } else {
        Some((name.to_string(), index))
    }
}

// Resolve a registered executable as data only. No command is launched.
fn associated_executable(class: &str) -> Option<String> {
    let verb = registry_text(HKCR, &format!(r"{class}\shell"), "").unwrap_or_else(|| "open".into());
    let command = registry_text(HKCR, &format!(r"{class}\shell\{verb}\command"), "")?;
    let command = command.trim_start();
    let file = if let Some(quoted) = command.strip_prefix('"') {
        quoted.split_once('"')?.0
    } else {
        command.split_whitespace().next()?
    };
    (!file.is_empty() && !file.contains('%')).then(|| file.into())
}

unsafe fn extract_at(path: &str, index: i32, w: i32, h: i32) -> Option<(Icon, u32)> {
    let mut id = u32::MAX;
    let mut out = Icon::default();
    let ret = cursor::PrivateExtractIconsW(
        to_wide_z(path).as_ptr(),
        index,
        w,
        h,
        &mut out.0,
        &mut id,
        1,
        0,
    );
    (ret == 1 && out.0 != 0).then_some((out, id))
}

// The Ex entry points are stubs in Wine 12. Resolve both WORD selectors,
// then report the index of the group and the ID of its selected RT_ICON.
// A stale child ID after a resource update can still have a valid ordinal.
// https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-extractassociatediconexw
unsafe fn associated(file: *mut u8, wide: bool, index: *mut u16, id: *mut u16) -> usize {
    let Some(path) = icon_path(file, wide, MAX_PATH) else {
        return 0;
    };
    if !separate_outputs(index, id)
        || (!index.is_null() && !accessible(index, 1, false))
        || (!id.is_null() && !accessible(id, 1, false))
    {
        return 0;
    }
    let requested = if index.is_null() {
        0
    } else {
        index.read_unaligned() as i32
    };
    let (w, h) = (GetSystemMetrics(11), GetSystemMetrics(12));
    let requested_id = if id.is_null() { 0 } else { id.read_unaligned() };
    let by_id = |file: &str, ordinal: i32| {
        if requested_id == 0 {
            return ordinal;
        }
        cursor::icon_group_by_image(to_wide_z(file).as_ptr(), requested_id, w, h)
            .and_then(|i| u16::try_from(i).ok())
            .map(i32::from)
            .unwrap_or(ordinal)
    };
    let mut name = path.clone();
    let mut group = by_id(&path, requested);
    let mut chosen = extract_at(&path, group, w, h);
    if chosen.is_none() {
        if let Some(class) = class_for_path(&path) {
            let icon = class_icon(&class, &path);
            let app = associated_executable(&class).map(|file| (file, 0));
            for (candidate, idx) in [icon, app].into_iter().flatten() {
                let idx = by_id(&candidate, idx);
                if let Some(found) = extract_at(&candidate, idx, w, h) {
                    name = candidate;
                    group = idx;
                    chosen = Some(found);
                    break;
                }
            }
        }
    }
    if chosen.is_none() {
        // Windows returns an ordinary application or document shell icon
        // when neither the file nor its class has a usable icon.
        name = shell_dll();
        group = if path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        {
            2
        } else {
            0
        };
        chosen = extract_at(&name, group, w, h);
    }
    let Some((mut icon, selected)) = chosen else {
        return 0;
    };
    if !id.is_null() && selected > u16::MAX as u32 {
        return 0;
    }
    // ExtractAssociatedIcon's WORD is a zero-based group ordinal, even
    // when HKCR specified a resource ID. A sparse PE ID may be much larger
    // than its position in RT_GROUP_ICON.
    let ordinal = if index.is_null() {
        None
    } else {
        let Some(pos) = u16::try_from(group).ok().or_else(|| {
            if group >= 0 {
                return None;
            }
            u16::try_from(cursor::icon_group_index(to_wide_z(&name).as_ptr(), group)?).ok()
        }) else {
            return 0;
        };
        Some(pos)
    };
    // The empty-name case preserves the input terminator. For other
    // names the class lookup may need a longer output than the input.
    let span = path_bytes(if path.is_empty() { &path } else { &name }, wide);
    if outputs_overlap(file, span, index, 1) || outputs_overlap(file, span, id, 1) {
        return 0;
    }
    if !path.is_empty() && path != name && !write_path(file, wide, MAX_PATH, &name) {
        return 0;
    }
    if let Some(ordinal) = ordinal {
        index.write_unaligned(ordinal);
    }
    if !id.is_null() {
        id.write_unaligned(selected as u16);
    }
    icon.take()
}

pub unsafe extern "win64" fn ExtractAssociatedIconA(
    _instance: HINSTANCE,
    path: LPSTR,
    index: *mut u16,
) -> usize {
    associated(path, false, index, null_mut())
}

pub unsafe extern "win64" fn ExtractAssociatedIconW(
    _instance: HINSTANCE,
    path: LPWSTR,
    index: *mut u16,
) -> usize {
    associated(path.cast(), true, index, null_mut())
}

pub unsafe extern "win64" fn ExtractAssociatedIconExA(
    _instance: HINSTANCE,
    path: LPSTR,
    index: *mut u16,
    id: *mut u16,
) -> usize {
    associated(path, false, index, id)
}

pub unsafe extern "win64" fn ExtractAssociatedIconExW(
    _instance: HINSTANCE,
    path: LPWSTR,
    index: *mut u16,
    id: *mut u16,
) -> usize {
    associated(path.cast(), true, index, id)
}

const IID_IMAGE_LIST: Guid = guid("46eb5926-582e-4017-9fdf-e8998daa0950");
const LIST_COUNT: usize = 5; // SHIL_LARGE, SMALL, EXTRALARGE, SYSSMALL, JUMBO

#[derive(Clone, Eq, PartialEq)]
struct CacheKey {
    path: String,
    index: i32,
    style: IconStyle,
    shortcut: bool,
}

impl CacheKey {
    fn new(path: &str, index: i32, style: IconStyle, shortcut: bool) -> Self {
        Self {
            path: crate::path::absolute(path).to_lowercase(),
            index,
            style,
            shortcut,
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
enum ImageEntry {
    File(CacheKey),
    // Icons from shortcuts and desktop.ini keep using bounded local reads
    // even after a cache flush, resize or SHUpdateImage notification.
    Metadata(CacheKey),
    Overlay(Overlay),
    Handler(CacheKey),
    Extracted {
        identity: handlers::Identity,
        token: handlers::Token,
        index: i32,
        style: IconStyle,
        shortcut: bool,
    },
}

impl ImageEntry {
    fn file(&self) -> Option<&CacheKey> {
        match self {
            Self::File(key) => Some(key),
            Self::Metadata(_) | Self::Overlay(_) | Self::Handler(_) | Self::Extracted { .. } => {
                None
            }
        }
    }
}

// The cache owns the initial reference on all five lists. It serializes
// appends across sizes so a single index identifies one icon everywhere.
struct ShellImages {
    handles: [usize; LIST_COUNT],
    entries: Mutex<Vec<ImageEntry>>,
    // If both are needed, take entries before overlays. The catalog
    // holds Arc references so a snapshot cannot call an extension.
    overlays: Mutex<OverlayCatalog>,
}

impl Drop for ShellImages {
    fn drop(&mut self) {
        // Applies to partial initialization and losing initialization races.
        for &list in &self.handles {
            if list != 0 {
                unsafe {
                    lists::ImageList_Destroy(list as *mut c_void);
                }
            }
        }
    }
}

unsafe fn icon_metrics(small: bool) -> (i32, i32) {
    let metric = if small { 49 } else { 11 };
    (GetSystemMetrics(metric), GetSystemMetrics(metric + 1))
}

impl ShellImages {
    unsafe fn initialize() -> Option<Self> {
        let (cx, cy) = icon_metrics(false);
        let sys_small = icon_metrics(true);
        let (large, small) = if crate::user32::misc::IsProcessDPIAware() != FALSE {
            ((cx, cy), (cx / 2, cy / 2))
        } else {
            let size = registry_text(
                0x8000_0001,
                r"Control Panel\Desktop\WindowMetrics",
                "Shell Icon Size",
            )
            .and_then(|v| v.parse::<i32>().ok())
            .filter(|v| (1..=1024).contains(v))
            .unwrap_or(32);
            ((size, size), sys_small)
        };
        let sizes = [
            large,
            small,
            (cx * 3 / 2, cy * 3 / 2),
            sys_small,
            (256, 256),
        ];
        let mut images = Self {
            handles: [0; LIST_COUNT],
            entries: Mutex::new(Vec::new()),
            overlays: Mutex::new(OverlayCatalog::new()),
        };
        for (i, &(w, h)) in sizes.iter().enumerate() {
            let handle = lists::ImageList_Create(w, h, 0x21, 0, 32); // ILC_COLOR32 | ILC_MASK
            if handle.is_null() {
                return None;
            }
            images.handles[i] = handle as usize;
        }
        // Like SIC_Initialize, prime both the index and the negative ID
        // forms of IDI_SHELL_FILE. COMCTL32 owns independent bitmap copies.
        let icons = sizes.map(|(w, h)| builtin_icon(1, w, h));
        let file = shell_dll();
        for index in [0, -1] {
            images.append(
                ImageEntry::File(CacheKey::new(&file, index, IconStyle::PLAIN, false)),
                &icons,
            )?;
        }
        // Install on private, unpublished lists. If any step fails, Drop
        // destroys the complete set including any partially assigned slots.
        for badge in Overlay::ALL {
            let icons = sizes.map(|(w, h)| draw_icon(w, h, |x, y| badge.pixel(x, y)));
            let pos = images.append(ImageEntry::Overlay(badge), &icons)?;
            if !lists::set_overlay_images(&images.handles, pos, badge.slot()) {
                return None;
            }
        }
        Some(images)
    }

    fn handle(&self, i: usize) -> *mut c_void {
        self.handles[i] as *mut c_void
    }

    unsafe fn dimensions(&self) -> Option<[(i32, i32); LIST_COUNT]> {
        let _guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut sizes = [(0, 0); LIST_COUNT];
        for (i, (w, h)) in sizes.iter_mut().enumerate() {
            if lists::ImageList_GetIconSize(self.handle(i), w, h) == FALSE {
                return None;
            }
        }
        Some(sizes)
    }

    unsafe fn prepare(&self, path: &str, key: &CacheKey) -> Option<[Icon; LIST_COUNT]> {
        self.prepare_with(key, |w, h| {
            extract_at(path, key.index, w, h).map(|(icon, _)| icon)
        })
    }

    unsafe fn prepare_with(
        &self,
        key: &CacheKey,
        extract: impl Fn(i32, i32) -> Option<Icon>,
    ) -> Option<[Icon; LIST_COUNT]> {
        let sizes = self.dimensions()?;
        let mut icons: [Icon; LIST_COUNT] = std::array::from_fn(|_| Icon::default());
        for (i, &(w, h)) in sizes.iter().enumerate() {
            if let Some(prev) = sizes[..i].iter().position(|v| *v == (w, h)) {
                icons[i] = Icon(cursor::CopyIcon(icons[prev].0));
                if icons[i].0 == 0 {
                    return None;
                }
                continue;
            }
            let mut image = extract(w, h)?;
            let flags = if key.shortcut { SHGFI_LINKOVERLAY } else { 0 };
            if !decorate(&mut image, key.style, flags) {
                return None;
            }
            icons[i] = image;
        }
        Some(icons)
    }

    unsafe fn stage(&self, icons: &[Icon; LIST_COUNT]) -> Option<lists::ShellIconBatch> {
        lists::ShellIconBatch::prepare(&self.handles, icons.each_ref().map(|icon| icon.0))
    }

    unsafe fn append(&self, key: ImageEntry, icons: &[Icon; LIST_COUNT]) -> Option<i32> {
        let mut batch = self.stage(icons)?;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        self.append_locked(&mut entries, key, &mut batch, None)
    }

    // Declare each batch before the cache guards. Its Drop can release a
    // list pin and, on final release, invoke an IImageList2 callback.
    fn append_locked(
        &self,
        entries: &mut Vec<ImageEntry>,
        key: ImageEntry,
        batch: &mut lists::ShellIconBatch,
        overlay: Option<i32>,
    ) -> Option<i32> {
        if let Some(pos) = entries.iter().position(|k| k == &key) {
            // New overlay slots always come with a new Handler entry.
            // Existing providers already have an assigned index and slot.
            return overlay.is_none().then_some(pos as i32);
        }
        let index = i32::try_from(entries.len()).ok()?;
        entries.try_reserve(1).ok()?;
        if !batch.publish(entries.len(), entries.len(), overlay) {
            return None;
        }
        entries.push(key);
        Some(index)
    }

    unsafe fn resolve(
        &self,
        path: &str,
        index: i32,
        style: IconStyle,
        shortcut: bool,
    ) -> Option<i32> {
        if path.is_empty() {
            return None;
        }
        let key = CacheKey::new(path, index, style, shortcut);
        self.resolve_entry(&ImageEntry::File(key.clone()), || self.prepare(path, &key))
    }

    unsafe fn resolve_entry(
        &self,
        entry: &ImageEntry,
        load: impl FnOnce() -> Option<[Icon; LIST_COUNT]>,
    ) -> Option<i32> {
        let epoch = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = entries.iter().position(|k| k == entry) {
                return Some(pos as i32);
            }
            self.handlers().epoch
        };
        // Never hold a cache mutex across the loader or VFS. Reject stale
        // pixels on reset, and recheck for concurrent appends under lock.
        let images = load()?;
        let mut batch = self.stage(&images)?;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if self.handlers().epoch != epoch {
            return None;
        }
        self.append_locked(&mut entries, entry.clone(), &mut batch, None)
    }

    unsafe fn copy(&self, index: i32, flags: u32, file: &str, group: i32) -> Option<Icon> {
        let key = CacheKey::new(
            file,
            group,
            IconStyle::PLAIN,
            flags & SHGFI_LINKOVERLAY != 0,
        );
        self.copy_entry(index, flags, &ImageEntry::File(key), file)
    }

    unsafe fn copy_entry(
        &self,
        index: i32,
        flags: u32,
        expected: &ImageEntry,
        file: &str,
    ) -> Option<Icon> {
        let list = usize::from(flags & SHGFI_SMALLICON != 0);
        let (w, h) = icon_metrics(list != 0);
        let (cached, resize) = {
            // A concurrent FileIconInit can retire this index after resolve.
            // Keep the cells alive until USER32 has copied both planes.
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if entries.get(index as usize)? != expected {
                return None;
            }
            let (mut cx, mut cy) = (0, 0);
            if lists::ImageList_GetIconSize(self.handle(list), &mut cx, &mut cy) == FALSE {
                return None;
            }
            let resize = flags & SHGFI_SHELLICONSIZE == 0 && (cx, cy) != (w, h);
            let cached = (!resize || expected.file().is_none())
                .then(|| Icon(lists::ImageList_GetIcon(self.handle(list), index, 0)));
            (cached, resize)
        };
        let mut image = if let Some(cached) = cached {
            // An extension can return an opaque token instead of a file.
            // Resize the committed cell without invoking the handler again.
            if resize {
                Icon(cursor::copy_icon_resized(cached.0, w, h))
            } else {
                cached
            }
        } else {
            let key = expected.file()?;
            let (mut icon, _) = extract_at(file, key.index, w, h)?;
            if !decorate(&mut icon, key.style, flags & SHGFI_LINKOVERLAY) {
                return None;
            }
            icon
        };
        if image.0 == 0 || !decorate(&mut image, IconStyle::PLAIN, flags & SHGFI_SELECTED) {
            return None;
        }
        Some(image)
    }
}

static IMAGES: OnceLock<ShellImages> = OnceLock::new();

unsafe fn system_images() -> Option<&'static ShellImages> {
    if IMAGES.get().is_none() {
        let images = ShellImages::initialize()?;
        let _ = IMAGES.set(images);
    }
    let images = IMAGES.get()?;
    static PUBLISHED: std::sync::Once = std::sync::Once::new();
    PUBLISHED.call_once(|| {
        let entries = images.entries.lock().unwrap_or_else(|e| e.into_inner());
        crate::misc::windows_storage::globals::publish_images(&images.handles, entries.len());
    });
    Some(images)
}

// Ordinal 660 reinitializes the system image lists after a settings
// change. Callers may hold borrowed HIMAGELISTs or COM references; replace
// the underlying cells only after preparing all sizes and overlays.
// https://learn.microsoft.com/windows/win32/shell/fileiconinit
pub(super) unsafe extern "win64" fn FileIconInit(restore_cache: BOOL) -> BOOL {
    if restore_cache != FALSE {
        // The native runtime has no persistent Shell icon cache format.
        log::warn!("FileIconInit: disk cache restoration is unsupported");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let Some(images) = system_images() else {
        return FALSE;
    };
    reset_icons(images)
}

// Association changes should invalidate the existing cache, without paying
// to create five image lists for processes that never requested an icon.
pub(super) fn invalidate_icon_cache() {
    if let Some(images) = IMAGES.get() {
        if unsafe { reset_icons(images) } == FALSE {
            log::warn!("SHCNE_ASSOCCHANGED could not rebuild the system image lists");
        }
    }
}

unsafe fn reset_icons(images: &ShellImages) -> BOOL {
    let Some(mut fresh) = ShellImages::initialize() else {
        return FALSE;
    };
    let mut active = images.entries.lock().unwrap_or_else(|e| e.into_inner());
    let staged = fresh.entries.get_mut().unwrap_or_else(|e| e.into_inner());
    if !lists::swap_image_list_contents(&images.handles, &fresh.handles) {
        return FALSE;
    }
    std::mem::swap(&mut *active, staged);
    crate::misc::windows_storage::globals::publish_images(&images.handles, active.len());
    let removed = images.handlers().reset();
    drop(active);
    // Release may enter guest code, including a new SHGetFileInfo call.
    drop(removed);
    TRUE
}

pub unsafe extern "win64" fn Shell_GetImageLists(
    large: *mut *mut c_void,
    small: *mut *mut c_void,
) -> BOOL {
    if !separate_outputs(large, small) {
        return FALSE;
    }
    let Some(images) = system_images() else {
        return FALSE;
    };
    // Both outputs borrow the system handles. Do not AddRef here.
    if !large.is_null() {
        large.write_unaligned(images.handle(0));
    }
    if !small.is_null() {
        small.write_unaligned(images.handle(1));
    }
    TRUE
}

pub unsafe extern "win64" fn SHGetImageList(
    list: i32,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !(0..LIST_COUNT as i32).contains(&list) {
        return E_FAIL;
    }
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    let Some(images) = system_images() else {
        return E_OUTOFMEMORY;
    };
    lists::HIMAGELIST_QueryInterface(images.handle(list as usize), iid, out)
}

unsafe fn cached_image(name: *const u8, wide: bool, index: i32, flags: u32) -> i32 {
    let Some(path) = icon_path(name, wide, 32768) else {
        return -1;
    };
    if flags & GIL_NOTFILENAME != 0 {
        return -1;
    }
    system_images()
        .and_then(|images| images.resolve(&path, index, IconStyle::from_gil(flags), false))
        .unwrap_or(-1)
}

pub unsafe extern "win64" fn Shell_GetCachedImageIndexW(
    path: LPCWSTR,
    index: i32,
    flags: u32,
) -> i32 {
    cached_image(path.cast(), true, index, flags)
}

pub unsafe extern "win64" fn Shell_GetCachedImageIndexA(
    path: LPCSTR,
    index: i32,
    flags: u32,
) -> i32 {
    cached_image(path, false, index, flags)
}

fn stock_resource(id: i32) -> Option<i32> {
    // Explicit stock_icon_id_to_resource_id cases from iconcache.c plus
    // additional stock types with a matching shresdef.h resource. Report
    // the actual extractable resource in SHSTOCKICONINFO::iIcon.
    Some(match id {
        0..=13 | 15..=17 | 22 | 23 | 29 | 31 | 32 | 40 | 47 => id + 1,
        50 => 140,   // network printer
        51 => 267,   // shared folder
        52 => 17,    // fax
        53 => 199,   // network fax
        54 => 141,   // print to file
        58 => 54,    // unknown drive
        59 => 291,   // DVD drive
        60 => 222,   // DVD
        61 => 297,   // DVD-RAM
        62 => 318,   // DVD-RW
        63 => 298,   // DVD-R
        64 => 304,   // DVD-ROM
        66 => 296,   // CD-RW
        67 => 295,   // CD-R
        68 => 266,   // burn disc
        70 => 294,   // CD-ROM
        71 => 225,   // audio file
        72 => 226,   // image file
        73 => 224,   // video file
        74 => 227,   // multimedia file
        77 => 16747, // shield
        79 => 1001,  // information
        80 => 200,   // restricted
        83 => 242,   // rename
        84 => 240,   // delete
        94 => 16,    // desktop computer
        96 => 220,   // users
        103 => 175,  // network connections
        104 => 14,   // internet
        106 => 22,   // settings
        _ => return None,
    })
}

// SHSTOCKICONINFO has four bytes of alignment padding before the Win64
// handle, unlike the packed 32-bit structure. Leave that padding untouched.
const STOCK_INFO_SIZE: usize = 24 + MAX_PATH * 2;

pub unsafe extern "win64" fn SHGetStockIconInfo(id: i32, flags: u32, info: *mut u8) -> HRESULT {
    if !(0..181).contains(&id)
        || !accessible(info.cast::<u32>(), 1, false)
        || info.cast::<u32>().read_unaligned() != STOCK_INFO_SIZE as u32
        || !accessible(info, STOCK_INFO_SIZE, true)
    {
        return E_INVALIDARG;
    }
    let Some(resource) = stock_resource(id) else {
        log::warn!("SHGetStockIconInfo: unsupported stock icon {id}");
        return E_NOTIMPL;
    };
    let file = shell_dll();
    let mut index = -1;
    let mut icon = Icon::default();
    if flags & (SHGFI_ICON | SHGFI_SYSICONINDEX) != 0 {
        let Some(images) = system_images() else {
            return E_OUTOFMEMORY;
        };
        let Some(pos) = images.resolve(
            &file,
            -resource,
            IconStyle::PLAIN,
            flags & SHGFI_LINKOVERLAY != 0,
        ) else {
            return E_FAIL;
        };
        if flags & SHGFI_SYSICONINDEX != 0 {
            index = pos;
        }
        if flags & SHGFI_ICON != 0 {
            let Some(image) = images.copy(pos, flags, &file, -resource) else {
                return E_FAIL;
            };
            icon = image;
        }
    }
    icon.publish(info.add(8).cast());
    info.add(16).cast::<i32>().write_unaligned(index);
    info.add(20).cast::<i32>().write_unaligned(-resource);
    write_wide_buf(&file, info.add(24).cast(), MAX_PATH);
    S_OK
}

// Wine 12 shell32_main.c lists the missing printer distinctions, and
// shresdef.h supplies the corresponding local / network / file / fax IDs.
// A shared local queue is not necessarily a connection to a remote printer.
fn printer_resource(attributes: u32, port: &str, default: bool) -> i32 {
    use crate::misc::winspool_drv::state::PRINTER_ATTRIBUTE_NETWORK;
    const PRINTER_ATTRIBUTE_FAX: u32 = 0x4000; // Win64 SDK winspool.h
    let network = attributes & PRINTER_ATTRIBUTE_NETWORK != 0;
    if attributes & PRINTER_ATTRIBUTE_FAX != 0 {
        return match (network, default) {
            (false, false) => 196,
            (false, true) => 197,
            (true, true) => 198,
            (true, false) => 199,
        };
    }
    if network {
        if default {
            169
        } else {
            140
        }
    } else if port.eq_ignore_ascii_case("FILE:") || port.eq_ignore_ascii_case("PORTPROMPT:") {
        if default {
            170
        } else {
            141
        }
    } else if default {
        168
    } else {
        17
    }
}

fn named_printer_resource(name: &str) -> Option<i32> {
    // Only consult the virtual queue snapshot. The spooler owns any
    // configured host discovery. No connection, print job or printer
    // handle is needed and the guard cannot escape into image loading.
    let spool = crate::misc::winspool_drv::state::spooler()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let queue = spool.find_printer(name)?;
    let default = spool
        .default_printer
        .as_deref()
        .is_some_and(|current| current.eq_ignore_ascii_case(&queue.name));
    Some(printer_resource(
        queue.attributes,
        &queue.port_name,
        default,
    ))
}

pub unsafe extern "win64" fn Printer_LoadIconsW(
    printer: LPCWSTR,
    large: *mut usize,
    small: *mut usize,
) {
    if (large.is_null() && small.is_null()) || !separate_outputs(large, small) {
        return;
    }
    let resource = if printer.is_null() {
        17
    } else {
        let Some(name) = icon_path(printer.cast(), true, 4096) else {
            return;
        };
        if name.is_empty() {
            17
        } else {
            named_printer_resource(&name).unwrap_or(17)
        }
    };
    let file = shell_dll();
    for (dst, small_size) in [(large, false), (small, true)] {
        if dst.is_null() {
            continue;
        }
        let (w, h) = icon_metrics(small_size);
        let mut icon = extract_at(&file, -resource, w, h)
            .map(|v| v.0)
            .unwrap_or_default();
        icon.publish(dst);
    }
}

// Resolve file classes through the virtual registry. As with SHGetFileInfo,
// SHGFI_USEFILEATTRIBUTES permits a query about a file which does not exist.
unsafe fn file_location(path: &str, is_dir: bool, opened: bool, inspect: bool) -> (String, i32) {
    if matches!(path.as_bytes(), [drive, b':', b'\\' | b'/'] if drive.is_ascii_alphabetic()) {
        let resource = match crate::kernel32::file::GetDriveTypeW(to_wide_z(path).as_ptr()) {
            2 => 8,
            4 => 10,
            5 => 12,
            6 => 13,
            _ => {
                if let Some(icon) = class_icon("Drive", path) {
                    return icon;
                }
                9
            }
        };
        return (shell_dll(), -resource);
    }
    if is_dir {
        let (file, mut index) = class_icon("Folder", path).unwrap_or_else(|| (shell_dll(), -4));
        if opened {
            index = if index < 0 {
                index.saturating_sub(1)
            } else {
                index.saturating_add(1)
            };
        }
        return (file, index);
    }
    let link = links::is_link(path);
    if let Some((file, index)) = class_for_path(path).and_then(|class| class_icon(&class, path)) {
        if file != path || (inspect && !link) {
            return (file, index);
        }
    }
    if inspect && link {
        if let Some(location) = links::location(path) {
            return location;
        }
    }
    let extension = path
        .rsplit_once('.')
        .map(|v| v.1.to_ascii_lowercase())
        .unwrap_or_default();
    if inspect && matches!(extension.as_str(), "exe" | "dll" | "ico" | "scr" | "cpl") {
        let count = cursor::PrivateExtractIconsW(
            to_wide_z(path).as_ptr(),
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            0,
            0,
        );
        if count > 0 && count != u32::MAX {
            return (path.to_string(), 0);
        }
    }
    (shell_dll(), if extension == "exe" { -3 } else { 0 })
}

// Only real, inspected directories can opt in to desktop.ini. A custom
// icon keeps its single signed resource selector even for GIL_OPENICON.
// The boolean distinguishes paths originating in untrusted file metadata.
unsafe fn selected_location(
    path: &str,
    directory: bool,
    opened: bool,
    inspect: bool,
) -> ((String, i32), bool) {
    if inspect && directory {
        if let Some(icon) = links::folder_location(path) {
            return (icon, true);
        }
    }
    (
        file_location(path, directory, opened, inspect),
        inspect && !directory && links::is_link(path),
    )
}

pub(super) unsafe fn file_info_icons(
    path: &str,
    win_attrs: u32,
    flags: u32,
    info: *mut u8,
    size: u32,
    wide: bool,
) -> usize {
    let is_dir = win_attrs & crate::kernel32::file::FILE_ATTRIBUTE_DIRECTORY != 0;
    let location = flags & SHGFI_ICONLOCATION != 0;
    let need = if location {
        16 + MAX_PATH * if wide { 2 } else { 1 }
    } else {
        12
    };
    if (size as usize) < need || !accessible(info, need, true) {
        return 0;
    }
    let shortcut = flags & SHGFI_LINKOVERLAY != 0 || (!is_dir && links::is_link(path));
    let Some(selection) = handlers::select_file(path, is_dir, flags, shortcut) else {
        return 0;
    };
    let mut index = selection.group;
    let mut icon = Icon::default();
    let mut ret = 1;
    if flags & (SHGFI_ICON | SHGFI_SYSICONINDEX) != 0 {
        let Some(images) = system_images() else {
            return 0;
        };
        let overlay = shortcut && flags & SHGFI_OVERLAYINDEX != 0;
        let provider = if !shortcut && flags & (SHGFI_ADDOVERLAYS | SHGFI_OVERLAYINDEX) != 0 {
            images.membership(path, win_attrs)
        } else {
            None
        };
        let Some((pos, key)) = selection.position(images, shortcut && !overlay) else {
            return 0;
        };
        index = pos;
        if overlay {
            index |= Overlay::Link.slot() << 24;
        } else if flags & SHGFI_OVERLAYINDEX != 0 {
            if let Some(handler) = &provider {
                index |= handler.slot << 24;
            }
        }
        if flags & SHGFI_ICON != 0 {
            let effects = if shortcut && !overlay {
                flags | SHGFI_LINKOVERLAY
            } else {
                flags & !SHGFI_LINKOVERLAY
            };
            let Some(mut image) =
                images.copy_entry(pos, effects & !SHGFI_SELECTED, &key, &selection.file)
            else {
                return 0;
            };
            if overlay && !decorate(&mut image, IconStyle::PLAIN, SHGFI_LINKOVERLAY) {
                return 0;
            }
            if let Some(handler) = &provider {
                let list = images.handle(usize::from(flags & SHGFI_SMALLICON != 0));
                let overlay = {
                    let _entries = images.entries.lock().unwrap_or_else(|e| e.into_inner());
                    let state = images.handlers();
                    if !state.providers.iter().any(|p| Arc::ptr_eq(p, handler)) {
                        return 0;
                    }
                    Icon(lists::ImageList_GetIcon(list, handler.cell, 0))
                };
                if composite(&mut image, overlay).is_none() {
                    return 0;
                }
            }
            if !decorate(&mut image, IconStyle::PLAIN, flags & SHGFI_SELECTED) {
                return 0;
            }
            icon = image;
        }
    }
    // Extractors and overlay providers can both enter guest code. The
    // caller may have released the output buffer during a callback.
    if !accessible(info, need, true) {
        return 0;
    }
    if location && !write_path(info.add(16), wide, MAX_PATH, &selection.file) {
        return 0;
    }
    if flags & SHGFI_SYSICONINDEX != 0 {
        // Unlike Shell_GetImageLists, SHGetFileInfo supplies a reference.
        let mut list = null_mut();
        if SHGetImageList(
            i32::from(flags & SHGFI_SMALLICON != 0),
            &IID_IMAGE_LIST,
            &mut list,
        ) != S_OK
        {
            return 0;
        }
        ret = list as usize;
    }
    icon.publish(info.cast());
    info.add(8).cast::<i32>().write_unaligned(index);
    ret
}

pub(super) const IID_EXTRACT_W: Guid = guid("000214fa-0000-0000-c000-000000000046");
pub(super) const IID_EXTRACT_A: Guid = guid("000214eb-0000-0000-c000-000000000046");

const IID_PERSIST_FILE: Guid = guid("0000010b-0000-0000-c000-000000000046");
const IID_PERSIST: Guid = crate::com::IID_IPersist;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INVALIDFLAG: HRESULT = 0x8003_00ffu32 as i32;

#[derive(Clone)]
enum IconSource {
    File { path: String, directory: bool },
    Shell(i32),
}

impl IconSource {
    unsafe fn from_file(file: LPCWSTR, mut attrs: u32) -> Option<Self> {
        let name = icon_path(file.cast(), true, 32768).filter(|s| !s.is_empty())?;
        let path = crate::path::absolute(&name);
        if attrs == 0 || attrs == u32::MAX {
            attrs = crate::kernel32::file::GetFileAttributesW(to_wide_z(&path).as_ptr());
        }
        let directory =
            attrs != u32::MAX && attrs & crate::kernel32::file::FILE_ATTRIBUTE_DIRECTORY != 0;
        Some(Self::File { path, directory })
    }
}

// IExtractIconW controls IUnknown. IExtractIconA and IPersistFile live at
// fixed offsets in the same allocation and share its reference count.
#[repr(C)]
struct ExtractorData {
    ansi: *const usize,
    persist: *const usize,
    source: Mutex<IconSource>,
}
type Extractor = ComObj<ExtractorData>;
const ANSI_OFFSET: usize =
    std::mem::offset_of!(Extractor, inner) + std::mem::offset_of!(ExtractorData, ansi);

const PERSIST_OFFSET: usize =
    std::mem::offset_of!(Extractor, inner) + std::mem::offset_of!(ExtractorData, persist);

unsafe fn extractor_owner<const OFFSET: usize>(iface: *mut c_void) -> *mut Extractor {
    if iface.is_null() {
        return null_mut();
    }
    iface.cast::<u8>().sub(OFFSET).cast()
}

unsafe extern "win64" fn extractor_qi(
    this: *mut Extractor,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if this.is_null() || !accessible(iid, 1, false) {
        return E_POINTER;
    }
    let ansi = this.cast::<u8>().add(ANSI_OFFSET).cast();
    let persist = this.cast::<u8>().add(PERSIST_OFFSET).cast();
    qi_from_table(
        this,
        iid,
        out,
        &[
            (IID_EXTRACT_W, this.cast()),
            (IID_EXTRACT_A, ansi),
            (IID_PERSIST, persist),
            (IID_PERSIST_FILE, persist),
        ],
    )
}

unsafe extern "win64" fn extractor_sub_qi<const OFFSET: usize>(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    extractor_qi(extractor_owner::<OFFSET>(this), iid, out)
}

unsafe extern "win64" fn extractor_sub_addref<const OFFSET: usize>(this: *mut c_void) -> u32 {
    ComObj::add_ref(extractor_owner::<OFFSET>(this))
}

unsafe extern "win64" fn extractor_sub_release<const OFFSET: usize>(this: *mut c_void) -> u32 {
    ComObj::release(extractor_owner::<OFFSET>(this))
}

// Wine folders.c exposes IPersistFile and returns GUID_NULL for its internal
// extractor. Shell icon handlers are initialized by Load, without opening
// the target file for writing. See Microsoft, Initializing Shell Extension
// Handlers, https://learn.microsoft.com/windows/win32/shell/int-shell-exts.
unsafe extern "win64" fn persist_class(this: *mut c_void, class: *mut Guid) -> HRESULT {
    if this.is_null() || !accessible(class, 1, true) {
        return E_POINTER;
    }
    class.write_unaligned(Guid::ZERO);
    S_OK
}

unsafe extern "win64" fn persist_dirty(this: *mut c_void) -> HRESULT {
    if this.is_null() {
        E_POINTER
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn persist_load(this: *mut c_void, file: LPCWSTR, mode: u32) -> HRESULT {
    if this.is_null() || file.is_null() {
        return E_POINTER;
    }
    // STGM_READ plus the usual share modes. The extractor has no writable
    // state to persist and cannot create or transact structured storage.
    if mode & !0x73 != 0 || mode & 0x70 > 0x40 || mode & 3 == 3 {
        return STG_E_INVALIDFLAG;
    }
    if mode & 3 != 0 {
        return STG_E_ACCESSDENIED;
    }
    let Some(source) = IconSource::from_file(file, 0) else {
        return E_INVALIDARG;
    };
    let owner = ComObj::inner(extractor_owner::<PERSIST_OFFSET>(this));
    *owner.source.lock().unwrap_or_else(|e| e.into_inner()) = source;
    S_OK
}

unsafe extern "win64" fn persist_save(
    _this: *mut c_void,
    _file: LPCWSTR,
    _remember: BOOL,
) -> HRESULT {
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn persist_save_completed(_this: *mut c_void, _file: LPCWSTR) -> HRESULT {
    // No preceding Save can have put a read-only handler in no-scribble mode.
    0x8000_ffffu32 as i32 // E_UNEXPECTED
}

unsafe extern "win64" fn persist_file(this: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() || !accessible(out, 1, true) {
        return E_POINTER;
    }
    let owner = ComObj::inner(extractor_owner::<PERSIST_OFFSET>(this));
    let source = owner
        .source
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let (file, result) = match source {
        IconSource::File { path, .. } => (path, S_OK),
        IconSource::Shell(_) => ("*.ico".to_owned(), S_FALSE),
    };
    let copy = super::alloc_cotask_wide(&file);
    out.write_unaligned(copy);
    if copy.is_null() {
        E_OUTOFMEMORY
    } else {
        result
    }
}

unsafe fn extractor_location(
    this: *mut Extractor,
    flags: u32,
    name: *mut u8,
    wide: bool,
    capacity: u32,
    index: *mut i32,
    attrs: *mut u32,
) -> HRESULT {
    if this.is_null() || name.is_null() || !accessible(index, 1, true) || !optional_out(attrs) {
        return E_POINTER;
    }
    let source = ComObj::inner(this)
        .source
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let ((file, id), metadata) = match &source {
        IconSource::Shell(id) => ((shell_dll(), -*id), false),
        IconSource::File { path, directory } => selected_location(
            path,
            *directory,
            flags & GIL_OPENICON != 0,
            flags & GIL_DEFAULTICON == 0,
        ),
    };
    let custom_folder = metadata
        && matches!(
            source,
            IconSource::File {
                directory: true,
                ..
            }
        );
    let span = path_bytes(&file, wide);
    let units = if wide { span / 2 } else { span };
    if units > capacity as usize {
        return super::hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if outputs_overlap(name, span, index, 1)
        || outputs_overlap(name, span, attrs, 1)
        || outputs_overlap(index, 1, attrs, 1)
    {
        return E_INVALIDARG;
    }
    if !write_path(name, wide, capacity as usize, &file) {
        return E_POINTER;
    }
    index.write_unaligned(id);
    if !attrs.is_null() {
        attrs.write_unaligned(if custom_folder { GIL_PERINSTANCE } else { 0 });
    }
    S_OK
}

unsafe extern "win64" fn extractor_location_w(
    this: *mut Extractor,
    flags: u32,
    name: LPWSTR,
    cap: u32,
    index: *mut i32,
    attrs: *mut u32,
) -> HRESULT {
    extractor_location(this, flags, name.cast(), true, cap, index, attrs)
}

unsafe extern "win64" fn extractor_location_a(
    this: *mut c_void,
    flags: u32,
    name: LPSTR,
    cap: u32,
    index: *mut i32,
    attrs: *mut u32,
) -> HRESULT {
    extractor_location(
        extractor_owner::<ANSI_OFFSET>(this),
        flags,
        name,
        false,
        cap,
        index,
        attrs,
    )
}

unsafe fn metadata_extractor(this: *mut Extractor) -> bool {
    if this.is_null() {
        return false;
    }
    let source = ComObj::inner(this)
        .source
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    matches!(&*source, IconSource::File { path, directory } if *directory || links::is_link(path))
}

unsafe extern "win64" fn extractor_extract_w(
    this: *mut Extractor,
    file: LPCWSTR,
    index: u32,
    large: *mut usize,
    small: *mut usize,
    size: u32,
) -> HRESULT {
    if metadata_extractor(this) {
        return links::extract(file.cast(), true, index as i32, large, small, size);
    }
    SHDefExtractIconW(file, index as i32, 0, large, small, size)
}

unsafe extern "win64" fn extractor_extract_a(
    this: *mut c_void,
    file: LPCSTR,
    index: u32,
    large: *mut usize,
    small: *mut usize,
    size: u32,
) -> HRESULT {
    if metadata_extractor(extractor_owner::<ANSI_OFFSET>(this)) {
        return links::extract(file, false, index as i32, large, small, size);
    }
    SHDefExtractIconA(file, index as i32, 0, large, small, size)
}

unsafe fn make_extractor(source: IconSource, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    static WIDE: OnceLock<[usize; 5]> = OnceLock::new();
    static ANSI: OnceLock<[usize; 5]> = OnceLock::new();
    let wide = register_vtable_once(&WIDE, || {
        [
            extractor_qi as *const () as usize,
            com_add_ref::<ExtractorData> as *const () as usize,
            com_release::<ExtractorData> as *const () as usize,
            extractor_location_w as *const () as usize,
            extractor_extract_w as *const () as usize,
        ]
    });
    let ansi = register_vtable_once(&ANSI, || {
        [
            extractor_sub_qi::<ANSI_OFFSET> as *const () as usize,
            extractor_sub_addref::<ANSI_OFFSET> as *const () as usize,
            extractor_sub_release::<ANSI_OFFSET> as *const () as usize,
            extractor_location_a as *const () as usize,
            extractor_extract_a as *const () as usize,
        ]
    });
    static PERSIST: OnceLock<[usize; 9]> = OnceLock::new();
    let persist = register_vtable_once(&PERSIST, || {
        [
            extractor_sub_qi::<PERSIST_OFFSET> as *const () as usize,
            extractor_sub_addref::<PERSIST_OFFSET> as *const () as usize,
            extractor_sub_release::<PERSIST_OFFSET> as *const () as usize,
            persist_class as *const () as usize,
            persist_dirty as *const () as usize,
            persist_load as *const () as usize,
            persist_save as *const () as usize,
            persist_save_completed as *const () as usize,
            persist_file as *const () as usize,
        ]
    });
    let obj = ComObj::new(
        wide,
        ExtractorData {
            ansi,
            persist,
            source: Mutex::new(source),
        },
    );
    let result = extractor_qi(obj, iid, out);
    ComObj::release(obj);
    result
}

pub unsafe extern "win64" fn SHCreateFileExtractIconW(
    file: LPCWSTR,
    attrs: u32,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(source) = IconSource::from_file(file, attrs) else {
        return E_INVALIDARG;
    };
    make_extractor(source, iid, out)
}

fn last_item(mut pidl: &[u8]) -> Option<&[u8]> {
    let mut last = None;
    loop {
        let len = u16::from_le_bytes(pidl.get(..2)?.try_into().ok()?) as usize;
        if len == 0 {
            return last;
        }
        if len < 3 {
            return None;
        }
        last = Some(pidl.get(..len)?);
        pidl = &pidl[len..];
    }
}

// IShellFolder::GetUIObjectOf supplies a combined, absolute PIDL. Use the
// encoded folder kind even for synthetic paths without backing files.
pub(super) unsafe fn pidl_extractor(
    pidl: &[u8],
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let source = if pidl == [0, 0] {
        IconSource::Shell(35) // IDI_SHELL_DESKTOP
    } else {
        let Some(item) = last_item(pidl) else {
            return E_INVALIDARG;
        };
        if item[2] == super::PT_GUID && item.get(4..20) == Some(&super::CLSID_MY_COMPUTER_BYTES[..])
        {
            IconSource::Shell(16)
        } else {
            let Some(path) = super::decode_pidl_bytes_to_path(pidl) else {
                return E_NOINTERFACE;
            };
            let directory = !matches!(item[2], super::PT_VALUE | 0x36);
            IconSource::File { path, directory }
        }
    };
    make_extractor(source, iid, out)
}

fn callable(address: usize) -> bool {
    use crate::kernel32::memory::{query, MEM_COMMIT};
    if address <= u16::MAX as usize
        || crate::is_unregistered_host_text(address)
        || inaccessible(address, 1, false).is_some()
    {
        return false;
    }
    crate::try_loader().is_some_and(|loader| loader.is_guest_pe_code(address))
        || query(address).is_some_and(|info| info.state == MEM_COMMIT && info.protect & 0xf0 != 0)
}

unsafe fn readable_method(object: *mut c_void, slot: usize) -> bool {
    if !accessible(object.cast::<*const usize>(), 1, false) {
        return false;
    }
    let table = object.cast::<*const usize>().read_unaligned();
    if !accessible(table, slot + 1, false) {
        return false;
    }
    callable(table.add(slot).read_unaligned())
}

const GIL_OPENICON: u32 = 1;
const GIL_FORSHELL: u32 = 2;
const GIL_ASYNC: u32 = 0x20;
const GIL_DEFAULTICON: u32 = 0x40;
const GIL_FORSHORTCUT: u32 = 0x80;
const GIL_DONTCACHE: u32 = 0x10;
const E_PENDING: HRESULT = 0x8000_000au32 as i32;

struct ItemIcon {
    pidl: Vec<u8>,
    extractor: ComPtr,
    wide: bool,
    shortcut: bool,
}

impl ItemIcon {
    unsafe fn request(folder: *mut c_void, pidl: *const u8) -> Result<Self, HRESULT> {
        if !readable_method(folder, 10) {
            return Err(E_POINTER);
        }
        let bytes = super::read_pidl_bytes(pidl).ok_or(E_INVALIDARG)?;
        let shortcut = last_item(&bytes)
            .filter(|item| matches!(item[2], super::PT_VALUE | 0x36))
            .and_then(super::decode_pidl_item_fs_name)
            .is_some_and(|name| links::is_link(&name));
        // GetUIObjectOf may enter a guest implementation. Hold no cache
        // lock here or when calling GetIconLocation, Extract or Release.
        for (wide, iid) in [(true, &IID_EXTRACT_W), (false, &IID_EXTRACT_A)] {
            let copy = bytes.as_ptr();
            let mut raw: *mut c_void = null_mut();
            let hr = com_call_slot_raw(
                folder,
                10,
                &[
                    0,
                    1,
                    &copy as *const _ as u64,
                    iid as *const _ as u64,
                    0,
                    &mut raw as *mut _ as u64,
                ],
            )
            .ok_or(E_FAIL)? as HRESULT;
            if hr == E_NOINTERFACE && wide {
                continue;
            }
            if hr < 0 {
                return Err(hr);
            }
            if !readable_method(raw, 2) {
                return Err(E_NOINTERFACE);
            }
            let extractor = ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)?;
            if !readable_method(raw, 3) {
                return Err(E_NOINTERFACE);
            }
            return Ok(Self {
                pidl: bytes,
                extractor,
                wide,
                shortcut,
            });
        }
        Err(E_NOINTERFACE)
    }

    unsafe fn index(&self, request: u32) -> Result<i32, HRESULT> {
        handlers::item_index(self, request)
    }

    unsafe fn indices(&self, flags: u32, separate: bool) -> Result<(i32, i32), HRESULT> {
        if separate {
            let normal = self.index(flags & !GIL_OPENICON)?;
            let open = self.index(flags | GIL_OPENICON)?;
            Ok((normal, open))
        } else {
            Ok((self.index(flags)?, -1))
        }
    }
}

pub unsafe extern "win64" fn SHMapPIDLToSystemImageListIndex(
    folder: *mut c_void,
    pidl: *const u8,
    large: *mut i32,
) -> i32 {
    if !optional_out(large) {
        return -1;
    }
    let index = ItemIcon::request(folder, pidl)
        .and_then(|item| item.index(0))
        .unwrap_or(-1);
    // The lists share an index space. Do not repeat guest calls merely to
    // obtain the same image index for another size.
    if !large.is_null() && accessible(large, 1, true) {
        large.write_unaligned(index);
    }
    index
}

// SHELL32 ordinal 148, available on XP. The common immediate path needs
// no scheduler. An extractor reporting E_PENDING requires a real
// IShellTaskScheduler::AddTask and the caller's completion callback.
// https://learn.microsoft.com/previous-versions/windows/desktop/legacy/bb762218(v=vs.85)
const IID_RUNNABLE_TASK: Guid = guid("85788d00-6807-11d0-b810-00c04fd706ec");
const TASK_IDLE: u32 = 0;
const TASK_RUNNING: u32 = 1;
const TASK_SUSPENDED: u32 = 2;
const TASK_PENDING: u32 = 3;
const TASK_FINISHED: u32 = 4;

struct WorkState {
    phase: u32,
    worker: Option<std::thread::ThreadId>,
    notifying: bool,
}
struct IconWork {
    item: ItemIcon,
    flags: u32,
    separate: bool,
    callback: usize,
    data: usize,
    hint: usize,
    state: Mutex<WorkState>,
    stopped: std::sync::Condvar,
}
type IconTask = ComObj<IconWork>;

impl IconWork {
    fn state(&self) -> std::sync::MutexGuard<'_, WorkState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn run(&self, resume: bool) -> HRESULT {
        let mut state = self.state();
        if resume && state.phase != TASK_SUSPENDED {
            return E_FAIL;
        }
        if state.phase == TASK_FINISHED {
            return S_OK;
        }
        if state.phase == TASK_SUSPENDED && !resume {
            return E_PENDING;
        }
        if state.worker.is_some() {
            if resume {
                state.phase = TASK_RUNNING;
                return S_OK;
            }
            return E_PENDING;
        }
        state.worker = Some(std::thread::current().id());
        state.phase = TASK_RUNNING;
        drop(state);
        // IRunnableTask::Run communicates extraction failure through the
        // callback. Its HRESULT only distinguishes completion vs suspension.
        let (normal, open) = self
            .item
            .indices(self.flags & !GIL_ASYNC, self.separate)
            .unwrap_or((-1, -1));
        let mut state = self.state();
        if state.phase == TASK_RUNNING {
            state.notifying = true;
            drop(state);
            if callable(self.callback) {
                crate::call_guest8(
                    self.callback,
                    self.item.pidl.as_ptr() as u64,
                    self.data as u64,
                    self.hint as u64,
                    normal as u32 as u64,
                    open as u32 as u64,
                    0,
                    0,
                    0,
                );
            }
            state = self.state();
            state.notifying = false;
        }
        state.worker = None;
        self.stopped.notify_all();
        if state.phase == TASK_SUSPENDED {
            return E_PENDING;
        }
        state.phase = TASK_FINISHED;
        S_OK
    }

    unsafe fn schedule(self, scheduler: *mut c_void) -> HRESULT {
        static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
        let vtable = register_vtable_once(&TABLE, || {
            [
                task_qi as *const () as usize,
                com_add_ref::<IconWork> as *const () as usize,
                com_release::<IconWork> as *const () as usize,
                task_run as *const () as usize,
                task_kill as *const () as usize,
                task_suspend as *const () as usize,
                task_resume as *const () as usize,
                task_status as *const () as usize,
            ]
        });
        let task = ComObj::new(vtable, self);
        // TOID_NULL, ITSAT_DEFAULT_LPARAM and ITSAT_DEFAULT_PRIORITY.
        let status = com_call_slot_raw(
            scheduler,
            3,
            &[
                task as u64,
                &Guid::ZERO as *const _ as u64,
                u64::MAX,
                0x1000_0000,
            ],
        )
        .map_or(E_FAIL, |hr| hr as HRESULT);
        let completed = ComObj::inner(task).state().phase == TASK_FINISHED;
        let refs = ComObj::release(task);
        if status < 0 && status != E_PENDING {
            return status;
        }
        if status != S_OK || (refs == 0 && !completed) {
            return E_FAIL;
        }
        E_PENDING
    }
}

unsafe extern "win64" fn task_qi(
    this: *mut IconTask,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !accessible(out, 1, true) || !accessible(iid, 1, false) {
        return E_POINTER;
    }
    qi_from_table(this, iid, out, &[(IID_RUNNABLE_TASK, this.cast())])
}

unsafe fn execute_task(this: *mut IconTask, resume: bool) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    // A callback is allowed to release the scheduler's reference.
    ComObj::add_ref(this);
    let status = ComObj::inner(this).run(resume);
    ComObj::release(this);
    status
}

unsafe extern "win64" fn task_run(this: *mut IconTask) -> HRESULT {
    execute_task(this, false)
}

unsafe extern "win64" fn task_kill(this: *mut IconTask, wait: BOOL) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let work = ComObj::inner(this);
    let mut state = work.state();
    if state.phase == TASK_FINISHED {
        return S_FALSE;
    }
    if state.worker.is_none() {
        state.phase = TASK_FINISHED;
        return S_OK;
    }
    // Cancellation is cooperative. A guest call already executing must
    // return before its owning reference and PIDL storage can be released.
    state.phase = TASK_PENDING;
    if wait != FALSE && state.worker != Some(std::thread::current().id()) {
        while state.worker.is_some() {
            state = work.stopped.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
    S_OK
}

unsafe extern "win64" fn task_suspend(this: *mut IconTask) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut state = ComObj::inner(this).state();
    if state.notifying || !matches!(state.phase, TASK_IDLE | TASK_RUNNING) {
        return E_FAIL;
    }
    state.phase = TASK_SUSPENDED;
    S_OK
}

unsafe extern "win64" fn task_resume(this: *mut IconTask) -> HRESULT {
    execute_task(this, true)
}

unsafe extern "win64" fn task_status(this: *mut IconTask) -> u32 {
    if this.is_null() {
        return TASK_IDLE;
    }
    ComObj::inner(this).state().phase
}

pub(in crate::misc) unsafe extern "win64" fn SHMapIDListToImageListIndexAsync(
    scheduler: *mut c_void,
    folder: *mut c_void,
    pidl: *const u8,
    flags: u32,
    callback: usize,
    data: *mut c_void,
    hint: *mut c_void,
    index: *mut i32,
    selected: *mut i32,
) -> HRESULT {
    if !accessible(index, 1, true) || !optional_out(selected) {
        return E_POINTER;
    }
    if flags & !(GIL_OPENICON | GIL_FORSHELL | GIL_ASYNC | GIL_DEFAULTICON | GIL_FORSHORTCUT) != 0
        || outputs_overlap(index, 1, selected, 1)
    {
        return E_INVALIDARG;
    }
    let item = match ItemIcon::request(folder, pidl) {
        Ok(item) => item,
        Err(hr) => return hr,
    };
    let separate = !selected.is_null();
    let (status, (normal, open)) = match item.indices(flags, separate) {
        Ok(indices) => (S_OK, indices),
        Err(E_PENDING) if flags & GIL_ASYNC != 0 => {
            if !callable(callback) || !readable_method(scheduler, 3) {
                return E_INVALIDARG;
            }
            let temporary = match item.indices((flags | GIL_DEFAULTICON) & !GIL_ASYNC, separate) {
                Ok(pair) => pair,
                Err(_) => {
                    // The first shared cell is an actual document icon.
                    if system_images().is_none() {
                        return E_OUTOFMEMORY;
                    }
                    (0, 0)
                }
            };
            let work = IconWork {
                item,
                flags,
                separate,
                callback,
                data: data as usize,
                hint: hint as usize,
                state: Mutex::new(WorkState {
                    phase: TASK_IDLE,
                    worker: None,
                    notifying: false,
                }),
                stopped: std::sync::Condvar::new(),
            };
            let hr = work.schedule(scheduler);
            if hr != E_PENDING {
                return hr;
            }
            (hr, temporary)
        }
        Err(E_PENDING) => return E_FAIL,
        Err(hr) => return hr,
    };
    if !accessible(index, 1, true) || !optional_out(selected) {
        return E_POINTER;
    }
    index.write_unaligned(normal);
    if separate {
        selected.write_unaligned(open);
    }
    status
}

// Both notification layouts are byte-packed, including on Win64. The
// SHChangeUpdateImageIDList fields follow the MinGW-w64 SDK shlobj.h.
// cb ends after the file-name NUL, before the separate zero SHITEMID.
// https://learn.microsoft.com/windows/win32/api/shlobj_core/ns-shlobj_core-shchangeupdateimageidlist
const DWORD_ITEM: usize = 2 + 4 + 4;
const UPDATE_NAME: usize = 2 + 4 + 4 + 4 + 4;
const UPDATE_ITEM: usize = UPDATE_NAME + MAX_PATH * 2;

impl ImageEntry {
    // SHUpdateImage identifies the existing location, group and the
    // GIL_NOTFILENAME / GIL_SIMULATEDOC bits. An old index alone must
    // never retarget a cache entry after FileIconInit or an association
    // change. Keep its existing shortcut and shield presentation.
    // https://learn.microsoft.com/windows/win32/api/shlobj_core/nf-shlobj_core-shupdateimagew
    fn matches_update(&self, file: &str, source: i32, flags: u32) -> bool {
        let opaque = flags & GIL_NOTFILENAME != 0;
        let document = flags & GIL_SIMULATEDOC != 0;
        match self {
            Self::File(key) | Self::Metadata(key) => {
                !opaque
                    && key.index == source
                    && key.style.document == document
                    && key.path == crate::path::absolute(file).to_lowercase()
            }
            Self::Extracted {
                identity: handlers::Identity::Handler { .. },
                token,
                index,
                style,
                ..
            } => {
                *index == source && style.document == document && token.matches_update(file, opaque)
            }
            _ => false,
        }
    }
}

impl ShellImages {
    unsafe fn refresh(&self, file: &str, source: i32, flags: u32, index: i32) -> Option<i32> {
        let slot = usize::try_from(index).ok()?;
        let (original, epoch) = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            (entries.get(slot)?.clone(), self.handlers().epoch)
        };
        if !original.matches_update(file, source, flags) {
            return None;
        }
        // The registry, loader, VFS and all COM calls stay outside both
        // cache locks. Revalidate the slot after the final guest callback.
        let replacements = match &original {
            ImageEntry::File(key) => self.prepare(file, key)?,
            ImageEntry::Metadata(key) => links::prepare(self, file, key)?,
            ImageEntry::Extracted { .. } => handlers::refresh(self, &original, epoch)?,
            _ => return None,
        };
        let mut batch = self.stage(&replacements)?;
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.get(slot)? != &original || self.handlers().epoch != epoch {
            return None;
        }
        // Commit all five private cell copies under ordered list locks.
        // A changed count, size or format leaves the old pixels intact.
        if !batch.publish(entries.len(), slot, None) {
            return None;
        }
        Some(index)
    }
}

fn update_packets(
    file: &str,
    source: i32,
    flags: u32,
    index: i32,
    process: u32,
) -> Option<([u8; DWORD_ITEM + 2], Vec<u8>)> {
    let text = to_wide_z(file);
    if index < 0 || file.is_empty() || text.len() > MAX_PATH {
        return None;
    }
    let mut simple = [0u8; DWORD_ITEM + 2];
    simple[0..2].copy_from_slice(&(DWORD_ITEM as u16).to_le_bytes());
    simple[2..6].copy_from_slice(&index.to_le_bytes()); // dwItem1
    let size = UPDATE_NAME + text.len() * 2;
    let mut extra = vec![0u8; size + 2];
    extra[0..2].copy_from_slice(&(size as u16).to_le_bytes());
    extra[2..6].copy_from_slice(&source.to_le_bytes());
    extra[6..10].copy_from_slice(&index.to_le_bytes());
    extra[10..14].copy_from_slice(&flags.to_le_bytes());
    extra[14..18].copy_from_slice(&process.to_le_bytes());
    for (pair, unit) in extra[UPDATE_NAME..size].chunks_exact_mut(2).zip(text) {
        pair.copy_from_slice(&unit.to_le_bytes());
    }
    Some((simple, extra))
}

thread_local! {
    static IN_UPDATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct UpdatingImage;
impl Drop for UpdatingImage {
    fn drop(&mut self) {
        IN_UPDATE.set(false);
    }
}

unsafe fn update_image(name: *const u8, wide: bool, source: i32, flags: u32, index: i32) {
    // A provider or notification recipient may synchronously request
    // another update. Never recurse into the provider or broadcast loop.
    if IN_UPDATE.replace(true) {
        return;
    }
    let _active = UpdatingImage;
    let Some(file) = icon_path(name, wide, MAX_PATH).filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(images) = system_images() else {
        return;
    };
    let pid = crate::kernel32::process::GetCurrentProcessId();
    let Some((simple, extra)) = update_packets(&file, source, flags, index, pid) else {
        return;
    };
    if images.refresh(&file, source, flags, index).is_none() {
        return;
    }
    // The notification handler can reenter the cache. Release all cache and
    // image-list guards before broadcasting SHCNE_UPDATEIMAGE | SHCNF_IDLIST.
    super::SHChangeNotify(0x8000, 0, simple.as_ptr().cast(), extra.as_ptr().cast());
}

pub unsafe extern "win64" fn SHUpdateImageA(path: LPCSTR, source: i32, flags: u32, index: i32) {
    update_image(path, false, source, flags, index)
}

pub unsafe extern "win64" fn SHUpdateImageW(path: LPCWSTR, source: i32, flags: u32, index: i32) {
    update_image(path.cast(), true, source, flags, index)
}

unsafe fn handle_update(pidl: *const u8) -> Option<i32> {
    if !accessible(pidl.cast::<u16>(), 1, false) {
        return None;
    }
    let size = pidl.cast::<u16>().read_unaligned() as usize;
    // SHHandleUpdateImage takes the callback's second PIDL. Its variable
    // string must terminate inside cb rather than in the following SHITEMID.
    if !(UPDATE_NAME + 2..=UPDATE_ITEM).contains(&size)
        || size % 2 != 0
        || !accessible(pidl, size + 2, false)
        || pidl.add(size).cast::<u16>().read_unaligned() != 0
    {
        return None;
    }
    let index = pidl.add(6).cast::<i32>().read_unaligned();
    let source = pidl.add(2).cast::<i32>().read_unaligned();
    let flags = pidl.add(10).cast::<u32>().read_unaligned();
    let process = pidl.add(14).cast::<u32>().read_unaligned();
    let file = icon_path(pidl.add(UPDATE_NAME), true, (size - UPDATE_NAME) / 2)
        .filter(|s| !s.is_empty())?;
    if index < 0 {
        return None;
    }
    let images = system_images()?;
    if process == crate::kernel32::process::GetCurrentProcessId() {
        let entry = images
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(index as usize)?
            .clone();
        return entry.matches_update(&file, source, flags).then_some(index);
    }
    // A different process's provider token or index has no meaning here.
    // Only an ordinary filename can be remapped to a local cache entry.
    if flags & GIL_NOTFILENAME != 0 {
        return None;
    }
    let style = IconStyle::from_gil(flags);
    let key = CacheKey::new(&file, source, style, false);
    let local = images
        .entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .position(|item| item.file() == Some(&key));
    match local {
        Some(pos) => images.refresh(&file, source, flags, pos as i32),
        None => images.resolve(&file, source, style, false),
    }
}

pub unsafe extern "win64" fn SHHandleUpdateImage(pidl: *const u8) -> i32 {
    handle_update(pidl).unwrap_or(-1)
}

// IShellIconOverlayIdentifier (shlobj.h). Only the runtime's registry
// and COM activation path participate. No InProcServer32 path is opened
// as a native library by the shell.
// https://learn.microsoft.com/windows/win32/shell/how-to-implement-icon-overlay-handlers
const IID_OVERLAY: Guid = guid("0c6c4200-c589-11d0-999a-00c04fd655e1");
const OVERLAY_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\ShellIconOverlayIdentifiers";
const LAST_OVERLAY: i32 = 15;

struct OverlayProvider {
    class: [u8; 16],
    object: ComPtr,
    key: CacheKey,
    priority: i32,
    slot: i32,
    cell: i32,
}

struct OverlayCatalog {
    providers: Vec<Arc<OverlayProvider>>,
    pending: bool,
    scanning: bool,
    epoch: u64,
}

impl OverlayCatalog {
    fn new() -> Self {
        Self {
            providers: Vec::new(),
            pending: true,
            scanning: false,
            epoch: 0,
        }
    }

    fn reset(&mut self) -> Vec<Arc<OverlayProvider>> {
        self.epoch = self.epoch.wrapping_add(1);
        self.pending = true;
        std::mem::take(&mut self.providers)
    }

    fn next_slot(&self) -> i32 {
        self.providers
            .iter()
            .map(|v| v.slot)
            .max()
            .unwrap_or(Overlay::ALL.len() as i32)
            + 1
    }
}

// Snapshot the registered class IDs before any COM call. Subkey order
// determines slot assignment. The priority is used only for membership.
unsafe fn overlay_classes() -> Vec<[u8; 16]> {
    use crate::advapi32::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW};
    const HKLM: usize = 0x8000_0002;
    let mut key: HANDLE = NULL;
    let mut classes = Vec::new();
    if RegOpenKeyExW(
        HKLM as HANDLE,
        to_wide_z(OVERLAY_KEY).as_ptr(),
        0,
        0x20019,
        &mut key,
    ) != 0
    {
        return classes;
    }
    for i in 0..u32::MAX {
        // A registry subkey name is at most 255 code units.
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let status = RegEnumKeyExW(
            key,
            i,
            name.as_mut_ptr(),
            &mut len,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if status == 234 {
            continue;
        }
        if status != 0 {
            break;
        }
        let Ok(name) = String::from_utf16(&name[..len as usize]) else {
            continue;
        };
        let Some(id) = registry_text(key as usize, &name, "") else {
            continue;
        };
        let Some(class) = handlers::class_id(&id) else {
            continue;
        };
        if !classes.contains(&class) {
            classes.push(class);
        }
    }
    RegCloseKey(key);
    classes
}

unsafe fn overlay_location(object: &ComPtr) -> Option<(String, CacheKey)> {
    if !readable_method(object.as_ptr(), 4) {
        return None;
    }
    let mut path = [0xffffu16; MAX_PATH];
    let mut index = 0i32;
    let mut flags = 0u32;
    let hr = com_call_slot_raw(
        object.as_ptr(),
        4,
        &[
            path.as_mut_ptr() as u64,
            MAX_PATH as u64,
            &mut index as *mut _ as u64,
            &mut flags as *mut _ as u64,
        ],
    )? as HRESULT;
    if hr != S_OK || flags & 1 == 0 || flags & !3 != 0 {
        return None;
    }
    // ISIOI_ICONFILE is mandatory. ISIOI_ICONINDEX may be absent for an ICO.
    if flags & 2 == 0 {
        index = 0;
    }
    let file = String::from_utf16(&path[..path.iter().position(|v| *v == 0)?]).ok()?;
    if file.is_empty() {
        return None;
    }
    let key = CacheKey::new(&file, index, IconStyle::PLAIN, false);
    Some((file, key))
}

unsafe fn open_overlay(class: &[u8; 16]) -> Option<(ComPtr, i32, String, CacheKey)> {
    let mut raw = null_mut();
    let hr = super::SHCoCreateInstance(
        std::ptr::null(),
        class.as_ptr(),
        null_mut(),
        IID_OVERLAY.to_bytes().as_ptr(),
        &mut raw,
    );
    if hr != S_OK || !readable_method(raw, 2) {
        return None;
    }
    let object = ComPtr::from_raw(raw)?;
    if !readable_method(raw, 3) || !readable_method(raw, 5) {
        return None;
    }
    let (path, key) = overlay_location(&object)?;
    let mut priority = -1i32;
    let hr = com_call_slot_raw(raw, 5, &[&mut priority as *mut _ as u64])? as HRESULT;
    if hr != S_OK || !(0..=100).contains(&priority) {
        return None;
    }
    Some((object, priority, path, key))
}

impl ShellImages {
    fn handlers(&self) -> std::sync::MutexGuard<'_, OverlayCatalog> {
        self.overlays.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn ensure_overlays(&self) {
        let epoch = {
            let mut state = self.handlers();
            if !state.pending || state.scanning {
                return;
            }
            state.pending = false;
            if state.next_slot() > LAST_OVERLAY {
                return;
            }
            state.scanning = true;
            state.epoch
        };
        // All callbacks, resource loads and unsuccessful Release calls
        // occur without a lock. A provider can ask the shell for its own
        // icon, schedule another scan or reinitialize the image lists.
        for class in overlay_classes() {
            {
                let state = self.handlers();
                if state.epoch != epoch || state.next_slot() > LAST_OVERLAY {
                    break;
                }
                if state.providers.iter().any(|v| v.class == class) {
                    continue;
                }
            }
            let Some((object, priority, path, key)) = open_overlay(&class) else {
                continue;
            };
            let Some(icons) = self.prepare(&path, &key) else {
                continue;
            };
            let Some(mut batch) = self.stage(&icons) else {
                continue;
            };
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let mut state = self.handlers();
            if state.epoch != epoch {
                break;
            }
            let (cell, slot) = if let Some(v) = state.providers.iter().find(|v| v.key == key) {
                (v.cell, v.slot)
            } else {
                let slot = state.next_slot();
                let Some(cell) = self.append_locked(
                    &mut entries,
                    ImageEntry::Handler(key.clone()),
                    &mut batch,
                    Some(slot),
                ) else {
                    continue;
                };
                (cell, slot)
            };
            let provider = Arc::new(OverlayProvider {
                class,
                object,
                key,
                priority,
                slot,
                cell,
            });
            let pos = state.providers.partition_point(|p| p.priority <= priority);
            state.providers.insert(pos, provider);
        }
        self.handlers().scanning = false;
    }

    unsafe fn membership(&self, path: &str, attrs: u32) -> Option<Arc<OverlayProvider>> {
        // Some handlers call SHGetFileInfo recursively from IsMemberOf.
        // They can still request the base icon on this thread.
        std::thread_local! {
            static IN_HANDLER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if IN_HANDLER.with(|s| s.replace(true)) {
            return None;
        }
        self.ensure_overlays();
        let providers = self.handlers().providers.clone();
        let name = to_wide_z(&crate::path::absolute(path));
        let selected = providers.into_iter().find(|v| {
            let object = v.object.as_ptr();
            if !readable_method(object, 3)
                || com_call_slot_raw(object, 3, &[name.as_ptr() as u64, attrs as u64])
                    .map(|v| v as HRESULT)
                    != Some(S_OK)
            {
                return false;
            }
            // The second GetOverlayInfo must identify the same image
            // that was loaded. Do not substitute a different provider.
            overlay_location(&v.object).is_some_and(|(_, key)| key == v.key)
                && self.handlers().providers.iter().any(|p| Arc::ptr_eq(p, v))
        });
        IN_HANDLER.with(|s| s.set(false));
        selected
    }
}

// Schedule discovery only. Existing handlers and their slots stay active.
// https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shloadnonloadediconoverlayidentifiers
pub unsafe extern "win64" fn SHLoadNonloadedIconOverlayIdentifiers() -> HRESULT {
    if let Some(images) = IMAGES.get() {
        images.handlers().pending = true;
    }
    S_OK
}

unsafe fn overlay_index(file: *const u8, wide: bool, index: i32) -> Option<i32> {
    // A lookup can trigger deferred discovery. The caller's file is
    // never an instruction to append an arbitrary new overlay.
    let name = if file.is_null() {
        None
    } else {
        Some(icon_path(file, wide, MAX_PATH)?)
    };
    let images = system_images()?;
    images.ensure_overlays();
    let Some(name) = name else {
        return Some(Overlay::from_id(index)?.slot());
    };
    if (name.eq_ignore_ascii_case("shell32.dll")
        || name.replace('/', "\\").eq_ignore_ascii_case(&shell_dll()))
        && builtin_icon_index(index) == builtin_icon_index(-30)
    {
        return Some(Overlay::Link.slot());
    }
    let key = CacheKey::new(&name, index, IconStyle::PLAIN, false);
    images
        .handlers()
        .providers
        .iter()
        .find(|p| p.key == key)
        .map(|p| p.slot)
}

pub unsafe extern "win64" fn SHGetIconOverlayIndexW(path: LPCWSTR, index: i32) -> i32 {
    overlay_index(path.cast(), true, index).unwrap_or(-1)
}

pub unsafe extern "win64" fn SHGetIconOverlayIndexA(path: LPCSTR, index: i32) -> i32 {
    overlay_index(path, false, index).unwrap_or(-1)
}

// DAD_AutoScroll's AUTO_SCROLL_DATA records the current point and time
// on every call. Only a full sample ring can issue a scroll request.
// https://learn.microsoft.com/windows/win32/api/shlobj_core/nf-shlobj_core-dad_autoscroll
const DRAG_POINTS: usize = 3; // NUM_POINTS

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AutoScroll {
    next: i32,
    last: u32,
    full: BOOL,
    points: [POINT; DRAG_POINTS],
    times: [u32; DRAG_POINTS],
}
const _: () = assert!(std::mem::size_of::<AutoScroll>() == 48);

unsafe fn scroll_line(hwnd: HWND, vertical: bool, forward: bool) -> bool {
    let Some(win) = window::get(hwnd as usize) else {
        return false;
    };
    let style = win.data().style;
    let bit = if vertical { ws::VSCROLL } else { ws::HSCROLL };
    if style & bit == 0 {
        return false;
    }
    // WM_*SCROLL conventionally returns zero. Check for real movement
    // instead. ListBox tracks its top index independently from GetScrollInfo.
    let rows = (win.class.name.eq_ignore_ascii_case("ListBox")
        || win.class.name.eq_ignore_ascii_case("ComboLBox"))
        && (vertical || style & 0x0200 != 0); // LBS_MULTICOLUMN
    let position = || {
        if window::IsWindow(hwnd) == FALSE {
            return None;
        }
        if rows {
            let top = SendMessageW(hwnd, 0x018e, 0, 0); // LB_GETTOPINDEX
            return (top >= 0).then_some(top as i32);
        }
        let mut info = [28i32, 4, 0, 0, 0, 0, 0]; // SCROLLINFO, SIF_POS
        (controls::GetScrollInfo(hwnd, i32::from(vertical), info.as_mut_ptr().cast()) != FALSE)
            .then_some(info[5])
    };
    let Some(before) = position() else {
        return false;
    };
    // Never hold a window or drag lock while sending to a guest procedure.
    let message = if vertical { 0x0115 } else { 0x0114 }; // WM_VSCROLL, WM_HSCROLL
    SendMessageW(hwnd, message, usize::from(forward), 0); // SB_LINEDOWN, SB_LINEUP
    position().is_some_and(|after| after != before)
}

pub unsafe extern "win64" fn DAD_AutoScroll(
    hwnd: HWND,
    samples: *mut u8,
    now: *const POINT,
) -> BOOL {
    let samples = samples.cast::<AutoScroll>();
    if window::IsWindow(hwnd) == FALSE
        || !accessible(samples, 1, false)
        || !accessible(samples, 1, true)
        || !accessible(now, 1, false)
    {
        return FALSE;
    }
    let pt = now.read_unaligned();
    // Only read the caller's two control fields. Unused samples may not
    // have been initialized, and writing them back could clobber an alias.
    let next = std::ptr::addr_of_mut!((*samples).next);
    let full = std::ptr::addr_of_mut!((*samples).full);
    let slot = next.read_unaligned() as usize;
    if slot >= DRAG_POINTS {
        return FALSE;
    }
    let time = crate::kernel32::time::GetTickCount();
    std::ptr::addr_of_mut!((*samples).points[slot]).write_unaligned(pt);
    std::ptr::addr_of_mut!((*samples).times[slot]).write_unaligned(time);
    next.write_unaligned(((slot + 1) % DRAG_POINTS) as i32);
    if slot + 1 == DRAG_POINTS {
        full.write_unaligned(TRUE);
    }
    let mut rect = RECT::default();
    if full.read_unaligned() == FALSE
        || window::GetClientRect(hwnd, &mut rect) == FALSE
        || !(rect.left..rect.right).contains(&pt.x)
        || !(rect.top..rect.bottom).contains(&pt.y)
    {
        return FALSE;
    }
    // Use one scrollbar arrow's extent as the client-edge scroll zone.
    let mut moved = false;
    for (vertical, coord, min, max, metric) in [
        (false, pt.x, rect.left, rect.right, 21), // SM_CXHSCROLL
        (true, pt.y, rect.top, rect.bottom, 20),  // SM_CYVSCROLL
    ] {
        let margin = GetSystemMetrics(metric).min((max - min) / 2);
        if coord < min + margin || coord >= max - margin {
            moved |= scroll_line(hwnd, vertical, coord >= max - margin);
        }
    }
    // A guest WndProc could destroy the target or change the buffer's
    // mapping. Avoid publishing a stale copy over a reentrant sample.
    if moved
        && accessible(samples, 1, false)
        && accessible(samples, 1, true)
        && next.read_unaligned() == ((slot + 1) % DRAG_POINTS) as i32
        && std::ptr::addr_of!((*samples).times[slot]).read_unaligned() == time
        && std::ptr::addr_of!((*samples).points[slot]).read_unaligned() == pt
    {
        std::ptr::addr_of_mut!((*samples).last).write_unaligned(time);
    }
    BOOL::from(moved)
}

// DAD uses the common-controls drag image, which is copied by BeginDrag.
// Remember ownership so a shell clear cannot tear down a drag independently
// started through COMCTL32. Leaving a target does not end the drag operation.
struct ShellDrag {
    token: lists::DragToken,
    owner: std::thread::ThreadId,
    target: Option<usize>,
}

impl ShellDrag {
    fn owned_here(&self) -> bool {
        self.owner == std::thread::current().id()
    }
}
static DRAG: Mutex<Option<ShellDrag>> = Mutex::new(None);

fn current_drag() -> std::sync::MutexGuard<'static, Option<ShellDrag>> {
    let mut drag = DRAG.lock().unwrap_or_else(|e| e.into_inner());
    if drag.as_ref().is_some_and(|state| !state.token.is_active()) {
        *drag = None;
    }
    drag
}

pub unsafe extern "win64" fn DAD_SetDragImage(list: *mut c_void, offset: *const POINT) -> BOOL {
    let mut drag = current_drag();
    // DAD_SetDragImage specifies HIMAGELIST(-1), NULL to clear the
    // calling thread's drag image. It cannot clear another thread's drag.
    if list as usize == usize::MAX {
        if !offset.is_null() || !drag.as_ref().is_some_and(ShellDrag::owned_here) {
            return FALSE;
        }
        let Some(owned) = drag.take() else {
            return FALSE;
        };
        drop(drag);
        // COMCTL32 checks the generation again while removing the drag.
        return lists::end_drag(Some(owned.token));
    }
    if list.is_null() || drag.is_some() {
        return FALSE;
    }
    let hot = if offset.is_null() {
        POINT::default()
    } else if accessible(offset, 1, false) {
        offset.read_unaligned()
    } else {
        return FALSE;
    };
    // The source pin may release a guest IImageList callback. Leave both
    // shell and common-controls drag locks available to such a callback.
    drop(drag);
    let Some(token) = lists::begin_drag(list, 0, hot.x, hot.y) else {
        return FALSE;
    };
    let mut drag = current_drag();
    if drag.is_some() || !token.is_active() {
        drop(drag);
        lists::end_drag(Some(token));
        return FALSE;
    }
    *drag = Some(ShellDrag {
        token,
        owner: std::thread::current().id(),
        target: None,
    });
    TRUE
}

// An eight-byte POINT occupies one Win64 integer argument register.
fn unpack_point(packed: u64) -> POINT {
    POINT {
        x: packed as i32,
        y: (packed >> 32) as i32,
    }
}

unsafe fn window_point(hwnd: HWND, point: POINT) -> Option<POINT> {
    if hwnd.is_null() {
        return Some(point);
    }
    let mut rect = RECT::default();
    if window::GetWindowRect(hwnd, &mut rect) == FALSE {
        return None;
    }
    Some(POINT {
        x: point.x.checked_sub(rect.left)?,
        y: point.y.checked_sub(rect.top)?,
    })
}

pub unsafe extern "win64" fn DAD_DragEnterEx(hwnd: HWND, start: u64) -> BOOL {
    let mut guard = current_drag();
    let Some(drag) = guard.as_mut() else {
        return FALSE;
    };
    if !drag.owned_here()
        || drag.target.is_some()
        || (!hwnd.is_null() && window::IsWindow(hwnd) == FALSE)
    {
        return FALSE;
    }
    // DAD_DragEnterEx and DAD_DragMove take window-relative POINT values.
    let p = unpack_point(start);
    if lists::update_drag(Some(drag.token), lists::DragAction::Enter(hwnd, p.x, p.y)) == FALSE {
        return FALSE;
    }
    drag.target = Some(hwnd as usize);
    TRUE
}

// Ordinal 130 has no public spelling in shell32.spec.
pub(super) unsafe extern "win64" fn DAD_DragEnter(hwnd: HWND) -> BOOL {
    let mut pt = POINT::default();
    if cursor::GetCursorPos(&mut pt) == FALSE {
        return FALSE;
    }
    let Some(pt) = window_point(hwnd, pt) else {
        return FALSE;
    };
    DAD_DragEnterEx(hwnd, pt.x as u32 as u64 | ((pt.y as u32 as u64) << 32))
}

pub unsafe extern "win64" fn DAD_DragMove(point: u64) -> BOOL {
    let guard = current_drag();
    let Some(drag) = guard.as_ref() else {
        return FALSE;
    };
    // The image can move while hidden or between drop targets.
    if !drag.owned_here() {
        return FALSE;
    }
    let p = unpack_point(point);
    lists::update_drag(Some(drag.token), lists::DragAction::Move(p.x, p.y))
}

pub unsafe extern "win64" fn DAD_ShowDragImage(show: BOOL) -> BOOL {
    let guard = current_drag();
    let Some(drag) = guard.as_ref() else {
        return FALSE;
    };
    if !drag.owned_here() || drag.target.is_none() {
        return FALSE;
    }
    lists::update_drag(Some(drag.token), lists::DragAction::Show(show != FALSE))
}

pub unsafe extern "win64" fn DAD_DragLeave() -> BOOL {
    let mut guard = current_drag();
    let Some(drag) = guard.as_mut() else {
        return FALSE;
    };
    if !drag.owned_here()
        || drag.target.is_none()
        || lists::update_drag(Some(drag.token), lists::DragAction::Leave) == FALSE
    {
        return FALSE;
    }
    drag.target = None;
    TRUE
}

/// `SHELL32.177` (`DAD_SetDragImageFromListView`): create a drag image from the
/// selected (or focused) item of a list-view window via `LVM_GETNEXTITEM` and
/// `LVM_CREATEDRAGIMAGE`, then install it with `DAD_SetDragImage`.
///
/// Prototype cross-checked against Wine/ReactOS `undocshell.h` (`HWND`, by-value `POINT`).
pub unsafe extern "win64" fn DAD_SetDragImageFromListView(hwnd_lv: HWND, pt_offset: u64) -> BOOL {
    const LVM_GETNEXTITEM: u32 = 0x100C;
    const LVNI_FOCUSED: isize = 0x0001;
    const LVNI_SELECTED: isize = 0x0002;
    const LVM_CREATEDRAGIMAGE: u32 = 0x1021;

    if hwnd_lv.is_null() || window::IsWindow(hwnd_lv) == FALSE {
        return FALSE;
    }
    let mut item =
        crate::user32::message::SendMessageW(hwnd_lv, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED);
    if item < 0 {
        item = crate::user32::message::SendMessageW(
            hwnd_lv,
            LVM_GETNEXTITEM,
            usize::MAX,
            LVNI_FOCUSED,
        );
    }
    if item < 0 {
        return FALSE;
    }
    let mut origin = POINT::default();
    let himl = crate::user32::message::SendMessageW(
        hwnd_lv,
        LVM_CREATEDRAGIMAGE,
        item as usize,
        (&mut origin as *mut POINT) as isize,
    ) as *mut c_void;
    if himl.is_null() {
        return FALSE;
    }
    let requested = unpack_point(pt_offset);
    let hot = POINT {
        x: requested.x.wrapping_sub(origin.x),
        y: requested.y.wrapping_sub(origin.y),
    };
    let ok = DAD_SetDragImage(himl, &hot);
    lists::ImageList_Destroy(himl);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release, IID_IUnknown};
    use crate::misc::shell32;
    use crate::user32::{LPARAM, LRESULT, WPARAM};
    use std::ptr::null;

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn shell_icon_bindings_use_the_specified_slots_and_forwards() {
        for (ordinal, name, handler) in [
            (3, "SHDefExtractIconA", SHDefExtractIconA as *const ()),
            (6, "SHDefExtractIconW", SHDefExtractIconW as *const ()),
            (71, "Shell_GetImageLists", Shell_GetImageLists as *const ()),
            (
                72,
                "Shell_GetCachedImageIndex",
                Shell_GetCachedImageIndexW as *const (),
            ),
            (
                77,
                "SHMapPIDLToSystemImageListIndex",
                SHMapPIDLToSystemImageListIndex as *const (),
            ),
            (129, "DAD_AutoScroll", DAD_AutoScroll as *const ()),
            (131, "DAD_DragEnterEx", DAD_DragEnterEx as *const ()),
            (132, "DAD_DragLeave", DAD_DragLeave as *const ()),
            (134, "DAD_DragMove", DAD_DragMove as *const ()),
            (136, "DAD_SetDragImage", DAD_SetDragImage as *const ()),
            (137, "DAD_ShowDragImage", DAD_ShowDragImage as *const ()),
            (191, "SHUpdateImageA", SHUpdateImageA as *const ()),
            (192, "SHUpdateImageW", SHUpdateImageW as *const ()),
            (193, "SHHandleUpdateImage", SHHandleUpdateImage as *const ()),
            (205, "Printer_LoadIconsW", Printer_LoadIconsW as *const ()),
            (727, "SHGetImageList", SHGetImageList as *const ()),
            (
                743,
                "SHCreateFileExtractIconW",
                SHCreateFileExtractIconW as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("shell32.dll", name), Some(handler), "{name}");
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", ordinal),
                Some(handler),
                "{name}"
            );
        }
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 130),
            Some(DAD_DragEnter as *const ())
        );
        assert_eq!(crate::lookup("shell32.dll", "DAD_DragEnter"), None);
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 148),
            Some(SHMapIDListToImageListIndexAsync as *const ())
        );
        assert_eq!(
            crate::lookup("shell32.dll", "SHMapIDListToImageListIndexAsync"),
            None
        );
        assert_eq!(crate::lookup("shell32.dll", "#148"), None);
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 660),
            Some(FileIconInit as *const ())
        );
        assert_eq!(crate::lookup("shell32.dll", "FileIconInit"), None);
        assert_eq!(crate::lookup("shell32.dll", "#660"), None);
        assert_eq!(crate::lookup("shell32.dll", "#130"), None);
        for (name, handler) in [
            ("ExtractIconEx", ExtractIconExA as *const ()),
            ("ExtractIconExA", ExtractIconExA as *const ()),
            ("ExtractIconExW", ExtractIconExW as *const ()),
            ("ExtractIconA", ExtractIconA as *const ()),
            ("ExtractIconW", ExtractIconW as *const ()),
            ("SHExtractIconsW", cursor::PrivateExtractIconsW as *const ()),
            ("DuplicateIcon", DuplicateIcon as *const ()),
            (
                "ExtractAssociatedIconA",
                ExtractAssociatedIconA as *const (),
            ),
            (
                "ExtractAssociatedIconW",
                ExtractAssociatedIconW as *const (),
            ),
            (
                "ExtractAssociatedIconExA",
                ExtractAssociatedIconExA as *const (),
            ),
            (
                "ExtractAssociatedIconExW",
                ExtractAssociatedIconExW as *const (),
            ),
            (
                "Shell_GetCachedImageIndexA",
                Shell_GetCachedImageIndexA as *const (),
            ),
            (
                "Shell_GetCachedImageIndexW",
                Shell_GetCachedImageIndexW as *const (),
            ),
            ("SHGetStockIconInfo", SHGetStockIconInfo as *const ()),
            (
                "SHGetIconOverlayIndexA",
                SHGetIconOverlayIndexA as *const (),
            ),
            (
                "SHGetIconOverlayIndexW",
                SHGetIconOverlayIndexW as *const (),
            ),
            (
                "SHLoadNonloadedIconOverlayIdentifiers",
                SHLoadNonloadedIconOverlayIdentifiers as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("shell32.dll", name), Some(handler), "{name}");
        }
    }

    #[test]
    fn builtin_groups_are_drawable_and_pair_output_is_bounded() {
        let _guard = serial();
        unsafe {
            let count = extract_builtin_icons(9, 0, 0, null_mut(), null_mut(), 4, 0);
            assert_eq!(count as usize, BUILTIN_ICONS.len());
            for (ordinal, &id) in BUILTIN_ICONS.iter().enumerate() {
                assert_eq!(builtin_icon_index(-(id as i32)), Some(ordinal));
                let visible = (0..32)
                    .flat_map(|x| (0..32).map(move |y| shell_pixel(id, x, y)))
                    .filter(|p| *p != 0)
                    .count();
                if matches!(id, 50..=53 | 231 | 232) {
                    assert_eq!(visible, 0);
                    continue;
                }
                assert!(
                    (100..900).contains(&visible),
                    "group {id} has {visible} visible pixels"
                );
            }
            let mut packed = [0xcdu8; 10];
            let ids = packed.as_mut_ptr().add(1).cast::<u32>();
            let size = 32 | (16 << 16);
            assert_eq!(
                extract_builtin_icons(-1001, size, size, null_mut(), ids, 1, 0),
                0
            );
            assert_eq!(packed, [0xcd; 10]);
            assert_eq!(
                extract_builtin_icons(-1001, size, size, null_mut(), ids, 2, 0),
                2
            );
            assert_eq!(
                (ids.read_unaligned(), ids.add(1).read_unaligned()),
                (1001, 1001)
            );
            assert_eq!(
                extract_builtin_icons(i32::MIN, size, size, null_mut(), ids, 2, 0),
                0
            );
            assert_eq!(ids.read_unaligned(), u32::MAX);
            assert_eq!(ids.add(1).read_unaligned(), 1001);
            assert_eq!((packed[0], packed[9]), (0xcd, 0xcd));
            assert_eq!(
                extract_builtin_icons(0, 16, 16, usize::MAX as *mut usize, ids, 1, 0),
                0
            );
        }
    }

    #[test]
    fn default_extraction_honors_packed_sizes_and_duplicate_lifetime() {
        let _guard = serial();
        unsafe {
            let mut name = [0u8; 80];
            let wide = name.as_mut_ptr().add(1).cast::<u16>();
            assert!(write_wide_buf("shell32.dll", wide, 39).0);
            let ansi = c"shell32.dll".as_ptr().cast();
            let mut raw = [0xacu8; 18];
            let big = raw.as_mut_ptr().add(1).cast::<usize>();
            let little = big.add(1);
            let dims = 16 | (24 << 16);
            assert_eq!(SHDefExtractIconW(wide, -4, 0, big, little, dims), S_OK);
            let (a, b) = (big.read_unaligned(), little.read_unaligned());
            assert_ne!(a, b);
            assert_eq!(cursor::icon_dimensions(a), Some((16, 16)));
            assert_eq!(cursor::icon_dimensions(b), Some((24, 24)));
            let frame = cursor::icon_frame(a).unwrap();
            let copy = DuplicateIcon(NULL, a);
            assert_ne!(copy, a);
            assert_eq!(cursor::DestroyIcon(a), TRUE);
            assert_eq!(cursor::DestroyIcon(b), TRUE);
            assert_eq!(cursor::icon_frame(copy), Some(frame));
            assert_eq!(DuplicateIcon(NULL, a), 0);
            assert_eq!(cursor::DestroyIcon(copy), TRUE);
            assert_eq!(
                SHDefExtractIconA(ansi, 0, 0, null_mut(), little, dims),
                S_OK
            );
            assert_eq!(
                cursor::icon_dimensions(little.read_unaligned()),
                Some((24, 24))
            );
            assert_eq!(cursor::DestroyIcon(little.read_unaligned()), TRUE);
            assert_eq!(
                SHDefExtractIconA(ansi, 0, 0, null_mut(), null_mut(), dims),
                S_OK
            );
            let before = raw;
            assert_eq!(
                SHDefExtractIconW(wide, i32::MAX, 0, big, little, dims),
                S_FALSE
            );
            assert_eq!(SHDefExtractIconW(wide, 0, 0, big, big, dims), E_INVALIDARG);
            let overlap = raw.as_mut_ptr().add(3).cast::<usize>();
            assert_eq!(
                SHDefExtractIconW(wide, 0, 0, big, overlap, dims),
                E_INVALIDARG
            );
            Printer_LoadIconsW(null(), big, overlap);
            assert_eq!(Shell_GetImageLists(big.cast(), overlap.cast()), FALSE);
            assert_eq!(SHDefExtractIconW(null(), 0, 0, big, little, dims), E_FAIL);
            assert_eq!(raw, before);
            assert_eq!((raw[0], raw[17]), (0xac, 0xac));
            let n = ExtractIconW(NULL, wide, u32::MAX);
            assert!(n > 0);
            assert_eq!(
                ExtractIconExA(ansi, -1, null_mut(), null_mut(), 0),
                n as u32
            );
            let icon = ExtractIconA(NULL, ansi, 3);
            assert_eq!(cursor::icon_dimensions(icon), Some((32, 32)));
            assert_eq!(cursor::DestroyIcon(icon), TRUE);
        }
    }

    #[test]
    fn associated_defaults_preserve_empty_names_and_reject_overlapping_results() {
        let _guard = serial();
        unsafe {
            // Match the empty name and invalid index scenarios in
            // Wine 12 dlls/shell32/tests/shelllink.c.
            let mut buffer = [0u8; MAX_PATH];
            let mut ordinal = 0u16;
            let empty = Icon(ExtractAssociatedIconA(
                NULL,
                buffer.as_mut_ptr(),
                &mut ordinal,
            ));
            assert_ne!(empty.0, 0);
            assert_eq!((buffer[0], ordinal), (0, 0));
            for (name, initial) in [("user32.dll", 5000u16), ("dummy.exe", 0xcaca)] {
                assert!(write_ansi_buf(name, buffer.as_mut_ptr(), MAX_PATH).0);
                ordinal = initial;
                let fallback = Icon(ExtractAssociatedIconA(
                    NULL,
                    buffer.as_mut_ptr(),
                    &mut ordinal,
                ));
                assert_ne!(fallback.0, 0);
                assert_ne!(ordinal, initial);
                assert_eq!(crate::strings::from_ansi(buffer.as_ptr()), shell_dll());
            }
            assert!(write_ansi_buf("shell32.dll", buffer.as_mut_ptr(), MAX_PATH).0);
            let original = buffer;
            let id = buffer.as_mut_ptr().add(1).cast::<u16>();
            ordinal = 0;
            assert_eq!(
                ExtractAssociatedIconExA(NULL, buffer.as_mut_ptr(), &mut ordinal, id),
                0
            );
            assert_eq!(buffer, original);
            assert_eq!(ordinal, 0);
            let mut storage = [0x58u8; MAX_PATH * 2 + 1];
            let wide = storage.as_mut_ptr().add(1).cast::<u16>();
            assert!(write_wide_buf("shell32.dll", wide, MAX_PATH).0);
            let original = storage;
            assert_eq!(ExtractAssociatedIconW(NULL, wide, wide), 0);
            assert_eq!(storage, original);
        }
    }

    #[test]
    fn associated_ex_resolves_sparse_image_ids_and_falls_back_to_valid_ordinals() {
        let _guard = serial();
        unsafe {
            let mut buffer = [0u8; MAX_PATH];
            buffer[..11].copy_from_slice(b"shell32.dll");
            let mut words = [0x5au8; 6];
            let ordinal = words.as_mut_ptr().add(1).cast::<u16>();
            let id = ordinal.add(1);
            ordinal.write_unaligned(0);
            id.write_unaligned(8240);
            let found = Icon(ExtractAssociatedIconExA(
                NULL,
                buffer.as_mut_ptr(),
                ordinal,
                id,
            ));
            assert_eq!(id.read_unaligned(), 8240);
            assert_eq!(
                ordinal.read_unaligned() as usize,
                builtin_icon_index(-8240).unwrap()
            );
            let expected = builtin_icon(8240, 32, 32);
            assert_ne!(found.0, 0);
            assert_eq!(cursor::icon_frame(found.0), cursor::icon_frame(expected.0));
            assert_eq!(&buffer[..12], b"shell32.dll\0");
            ordinal.write_unaligned(3);
            id.write_unaligned(u16::MAX);
            let fallback = Icon(ExtractAssociatedIconExA(
                NULL,
                buffer.as_mut_ptr(),
                ordinal,
                id,
            ));
            assert_ne!(fallback.0, 0);
            assert_eq!(ordinal.read_unaligned(), 3);
            assert_eq!(id.read_unaligned(), 4);
            assert_eq!((words[0], words[5]), (0x5a, 0x5a));
            assert_eq!(
                ExtractAssociatedIconExA(NULL, buffer.as_mut_ptr(), ordinal, ordinal),
                0
            );
            assert_eq!(ordinal.read_unaligned(), 3);
            assert_eq!(id.read_unaligned(), 4);
        }
    }

    // Single 2x2 BGRA DIB with a zero AND mask. The source is a guest file,
    // independent of any preinstalled icon library.
    pub(super) fn ico(color: [u8; 4]) -> Vec<u8> {
        let mut file = vec![
            0, 0, 1, 0, 1, 0, 2, 2, 0, 0, 1, 0, 32, 0, 64, 0, 0, 0, 22, 0, 0, 0,
        ];
        file.extend(40u32.to_le_bytes());
        file.extend(2u32.to_le_bytes());
        file.extend(4u32.to_le_bytes());
        file.extend([1, 0, 32, 0]);
        file.extend([0; 24]);
        file.extend(color.repeat(4));
        file.extend([0; 8]);
        file
    }

    #[test]
    fn virtual_file_association_cache_refresh_and_unaligned_notifications() {
        let _guard = serial();
        let dir = std::env::temp_dir().join(format!("shell-icon-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\shell-icon-test", &dir);
        let source = dir.join("sample.ico");
        let old = [9, 43, 119, 255];
        let new = [252, 103, 39, 255];
        std::fs::write(&source, ico(old)).unwrap();
        let file = r"Q:\shell-icon-test\sample.ico";
        let mut wide = [0u16; MAX_PATH];
        unsafe {
            write_wide_buf(file, wide.as_mut_ptr(), MAX_PATH);
            let mut words = [0xabu8; 6];
            let index = words.as_mut_ptr().add(1).cast::<u16>();
            let id = index.add(1);
            index.write_unaligned(0);
            id.write_unaligned(0);
            let icon = ExtractAssociatedIconExW(NULL, wide.as_mut_ptr(), index, id);
            assert_eq!(id.read_unaligned(), 0);
            assert_eq!(index.read_unaligned(), 0);
            assert_eq!((words[0], words[5]), (0xab, 0xab));
            assert_eq!(crate::strings::from_wide(wide.as_ptr()), file);
            assert_eq!(&cursor::icon_frame(icon).unwrap().2[..4], &old);
            assert_eq!(cursor::DestroyIcon(icon), TRUE);
            let pos = Shell_GetCachedImageIndexW(wide.as_ptr(), 0, 0);
            assert!(pos >= 0);
            let ansi = c"Q:\\shell-icon-test\\sample.ico".as_ptr().cast();
            assert_eq!(Shell_GetCachedImageIndexA(ansi, 0, 0), pos);
            let lists = system_images().unwrap();
            let check_color = |color: &[u8; 4]| {
                for i in 0..LIST_COUNT {
                    let cached = Icon(lists::ImageList_GetIcon(lists.handle(i), pos, 0));
                    assert_eq!(
                        &cursor::icon_frame(cached.0).unwrap().2[..4],
                        color,
                        "list {i}"
                    );
                }
            };
            check_color(&old);
            std::fs::write(&source, ico(new)).unwrap();
            assert_eq!(Shell_GetCachedImageIndexW(wide.as_ptr(), 0, 0), pos);
            check_color(&old);
            // A stale or unrelated notification cannot replace this
            // index or cause this entry to switch to simulated-document
            // rendering. The original mapping and all pixels survive.
            SHUpdateImageW(to_wide_z(&shell_dll()).as_ptr(), -5, 0, pos);
            SHUpdateImageW(wide.as_ptr(), 0, GIL_SIMULATEDOC, pos);
            SHUpdateImageW(wide.as_ptr(), 0, GIL_NOTFILENAME, pos);
            assert_eq!(Shell_GetCachedImageIndexW(wide.as_ptr(), 0, 0), pos);
            check_color(&old);
            SHUpdateImageW(wide.as_ptr(), 0, 0, pos);
            check_color(&new);
            let (simple, extra) = update_packets(file, 0, 0, pos, std::process::id()).unwrap();
            let size = UPDATE_NAME + wide.iter().position(|&c| c == 0).unwrap() * 2 + 2;
            assert_eq!(simple[2..6], pos.to_le_bytes());
            assert_eq!(simple[6..12], [0; 6]);
            assert_eq!(extra.len(), size + 2);
            assert_eq!(extra[..2], (size as u16).to_le_bytes());
            let mut packet = vec![0u8; extra.len() + 1];
            packet[1..].copy_from_slice(&extra);
            assert_eq!(SHHandleUpdateImage(simple.as_ptr()), -1);
            assert_eq!(SHHandleUpdateImage(packet.as_ptr().add(1)), pos);
            packet[1 + size - 2] = 1; // missing filename terminator
            assert_eq!(SHHandleUpdateImage(packet.as_ptr().add(1)), -1);
            packet[1 + size - 2] = 0;
            packet[1 + size] = 1; // missing PIDL terminator
            assert_eq!(SHHandleUpdateImage(packet.as_ptr().add(1)), -1);
            assert_eq!(SHHandleUpdateImage(null()), -1);
            std::fs::write(&source, b"truncated").unwrap();
            SHUpdateImageA(ansi, 0, 0, pos);
            check_color(&new);
            assert_eq!(Shell_GetCachedImageIndexW(wide.as_ptr(), 99, 0), -1);
        }
        std::fs::remove_file(source).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn shell_lists_hold_independent_references_and_valid_overlay_slots() {
        let _guard = serial();
        unsafe {
            let mut borrowed = [0u8; 17];
            let large = borrowed.as_mut_ptr().add(1).cast::<*mut c_void>();
            let small = large.add(1);
            assert_eq!(Shell_GetImageLists(large, small), TRUE);
            let mut list = null_mut();
            assert_eq!(SHGetImageList(0, &IID_IMAGE_LIST, &mut list), S_OK);
            assert_eq!(large.read_unaligned(), list);
            assert_ne!(small.read_unaligned(), list);
            let initial = com_call_add_ref(list);
            assert_eq!(com_call_release(list), initial - 1);
            assert_eq!(Shell_GetImageLists(large, null_mut()), TRUE);
            let mut second = null_mut();
            assert_eq!(SHGetImageList(0, &IID_IMAGE_LIST, &mut second), S_OK);
            assert_eq!(second, list);
            assert_eq!(com_call_release(second), initial - 1);
            assert_eq!(com_call_release(list), initial - 2);
            assert_eq!(SHGetImageList(1, &Guid::ZERO, &mut second), E_NOINTERFACE);
            assert!(second.is_null());
            assert_eq!(SHGetImageList(5, &IID_IMAGE_LIST, &mut second), E_FAIL);
            assert_eq!(SHGetImageList(1, &IID_IMAGE_LIST, null_mut()), E_POINTER);
            let count = lists::ImageList_GetImageCount(large.read_unaligned());
            let mut assigned = std::collections::BTreeSet::new();
            for id in 0x0fff_fffc..=0x0fff_ffff {
                let slot = SHGetIconOverlayIndexW(null(), id);
                assert!((1..=15).contains(&slot));
                assert!(assigned.insert(slot));
                assert_eq!(SHGetIconOverlayIndexA(null(), id), slot);
            }
            let overlay = SHGetIconOverlayIndexW(null(), 0x0fff_fffe);
            let dll = to_wide_z(&shell_dll());
            assert_eq!(SHGetIconOverlayIndexW(dll.as_ptr(), -30), overlay);
            assert_eq!(
                SHGetIconOverlayIndexA(c"shell32.dll".as_ptr().cast(), 29),
                overlay
            );
            assert_eq!(SHGetIconOverlayIndexW(dll.as_ptr(), -4), -1);
            assert_eq!(
                lists::ImageList_GetImageCount(large.read_unaligned()),
                count
            );
            assert!((1..=15).contains(&overlay));
            assert_eq!(SHGetIconOverlayIndexA(null(), 0x0fff_fffe), overlay);
            assert_eq!(SHGetIconOverlayIndexA(null(), 0), -1);
            for i in 0..LIST_COUNT {
                let mut image_list = null_mut();
                assert_eq!(
                    SHGetImageList(i as i32, &IID_IMAGE_LIST, &mut image_list),
                    S_OK
                );
                let mut cell = -1i32;
                let hr = com_call_slot_raw(
                    image_list,
                    31,
                    &[overlay as u64, &mut cell as *mut _ as u64],
                );
                assert_eq!(hr.map(|v| v as HRESULT), Some(S_OK));
                assert!(cell >= 0);
                let icon = Icon(lists::ImageList_GetIcon(image_list, cell, 0));
                let size = [32, 16, 48, 16, 256][i];
                assert_eq!(cursor::icon_dimensions(icon.0), Some((size, size)));
                com_call_release(image_list);
            }
        }
    }

    #[test]
    fn overlay_discovery_is_deferred_and_only_installed_images_are_addressable() {
        let _guard = serial();
        unsafe {
            let images = system_images().unwrap();
            assert_eq!(SHGetIconOverlayIndexW(null(), 0x0fff_fffe), 2);
            assert!(!images.handlers().pending);
            let before = lists::ImageList_GetImageCount(images.handle(0));
            assert_eq!(SHLoadNonloadedIconOverlayIdentifiers(), S_OK);
            assert_eq!(SHLoadNonloadedIconOverlayIdentifiers(), S_OK);
            assert!(images.handlers().pending);
            assert_eq!(lists::ImageList_GetImageCount(images.handle(0)), before);
            let folder = to_wide_z(&shell_dll());
            assert_eq!(SHGetIconOverlayIndexW(folder.as_ptr(), -4), -1);
            assert!(!images.handlers().pending);
            assert_eq!(lists::ImageList_GetImageCount(images.handle(0)), before);
            assert_eq!(SHGetIconOverlayIndexW(folder.as_ptr(), -30), 2);
            assert_eq!(SHGetIconOverlayIndexW(1usize as LPCWSTR, -4), -1);
        }
    }

    #[test]
    fn shield_annotation_has_distinct_cache_identity_and_only_touches_the_lower_right() {
        let _guard = serial();
        unsafe {
            let images = ShellImages::initialize().unwrap();
            let file = shell_dll();
            let plain = images.resolve(&file, -4, IconStyle::PLAIN, false).unwrap();
            let shield = images
                .resolve(&file, -4, IconStyle::from_gil(GIL_SHIELD), false)
                .unwrap();
            assert_ne!(plain, shield);
            assert_eq!(
                images.resolve(&file, -4, IconStyle::from_gil(GIL_FORCENOSHIELD), false),
                Some(plain)
            );
            for i in 0..LIST_COUNT {
                let list = images.handle(i);
                let mut before = Icon(lists::ImageList_GetIcon(list, plain, 0));
                let after = Icon(lists::ImageList_GetIcon(list, shield, 0));
                let (w, h, original) = icon_pixels(before.0).unwrap();
                let (sx, sy, modified) = icon_pixels(after.0).unwrap();
                assert_eq!((sx, sy), (w, h));
                // 0x200 in the SHGFI flags means DISPLAYNAME, never SHIELD.
                assert!(decorate(&mut before, IconStyle::PLAIN, 0x200));
                assert_eq!(icon_pixels(before.0).unwrap().2, original);
                let bounds = |d| if d == 16 { 6 } else { d / 2 };
                let mut changed = 0;
                for (index, (a, b)) in original
                    .chunks_exact(4)
                    .zip(modified.chunks_exact(4))
                    .enumerate()
                {
                    if a != b {
                        assert!(index % w >= bounds(w) && index / w >= bounds(h));
                        changed += 1;
                    }
                }
                assert!(changed > 0);
            }
        }
    }

    #[test]
    fn overlay_composition_resamples_owned_icons_and_blends_with_alpha() {
        let _guard = serial();
        unsafe {
            let bottom = [18, 36, 124, 255];
            let top = [188, 170, 30, 128];
            let mut base = icon_from_bgra(2, 2, &bottom.repeat(4));
            let source = icon_from_bgra(1, 1, &top);
            let old = base.0;
            let badge = source.0;
            assert_ne!(old, 0);
            assert_ne!(badge, 0);
            assert_eq!(composite(&mut base, source), Some(()));
            assert!(cursor::icon_dimensions(old).is_none());
            assert!(cursor::icon_dimensions(badge).is_none());
            let (w, h, pixels) = icon_pixels(base.0).unwrap();
            assert_eq!((w, h), (2, 2));
            assert_eq!(pixels, [103u8, 103, 77, 255].repeat(4));
            let mut clear = [0u8; 4];
            blend_pixel(&mut clear, &top);
            assert_eq!(clear, top);
            blend_pixel(&mut clear, &[255, 255, 255, 0]);
            assert_eq!(clear, top);
            let keep = base.0;
            assert_eq!(composite(&mut base, Icon::default()), None);
            assert_eq!(base.0, keep);
        }
    }

    #[test]
    fn reinitialization_preserves_borrowed_handles_and_live_com_references() {
        let _guard = serial();
        unsafe {
            let mut primary = null_mut();
            assert_eq!(SHGetImageList(0, &IID_IMAGE_LIST, &mut primary), S_OK);
            let images = system_images().unwrap();
            let handles = images.handles;
            let base = 2 + Overlay::ALL.len() as i32;
            let name = to_wide_z(&shell_dll());
            let pos = Shell_GetCachedImageIndexW(name.as_ptr(), -4, 0);
            assert!(pos >= base);
            let owned = Icon(lists::ImageList_GetIcon(primary, pos, 0));
            let before = cursor::icon_frame(owned.0).unwrap();
            assert_eq!(FileIconInit(TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(Shell_GetCachedImageIndexW(name.as_ptr(), -4, 0), pos);
            assert_eq!(FileIconInit(FALSE), TRUE);
            let mut borrowed = null_mut();
            assert_eq!(Shell_GetImageLists(&mut borrowed, null_mut()), TRUE);
            assert_eq!(primary, borrowed);
            assert_eq!(system_images().unwrap().handles, handles);
            for &handle in &handles {
                assert_eq!(lists::ImageList_GetImageCount(handle as *mut c_void), base);
            }
            assert_eq!(cursor::icon_frame(owned.0), Some(before));
            assert_eq!(Shell_GetCachedImageIndexW(name.as_ptr(), -4, 0), base);
            assert!(images.copy(base, 0, &shell_dll(), -5).is_none());
            assert!(images.copy(base, 0, &shell_dll(), -4).is_some());
            invalidate_icon_cache();
            assert!(images.copy(base, 0, &shell_dll(), -4).is_none());
            assert_eq!(lists::ImageList_GetImageCount(primary), base);
            assert_eq!(
                SHGetIconOverlayIndexW(null(), 0x0fff_fffe),
                Overlay::Link.slot()
            );
            com_call_release(primary);
        }
    }

    #[test]
    fn printer_icons_read_queue_metadata_and_preserve_the_default_mark() {
        use crate::misc::winspool_drv::{
            state::{
                DEFAULT_PRINTER_NAME, PRINTER_ATTRIBUTE_LOCAL, PRINTER_ATTRIBUTE_NETWORK,
                PRINTER_ATTRIBUTE_SHARED,
            },
            GetDefaultPrinterW,
        };
        let _guard = serial();
        for (attrs, port, ordinary, default) in [
            (
                PRINTER_ATTRIBUTE_LOCAL | PRINTER_ATTRIBUTE_SHARED,
                "LPT1:",
                17,
                168,
            ),
            (
                PRINTER_ATTRIBUTE_NETWORK | PRINTER_ATTRIBUTE_LOCAL,
                "LPT2:",
                140,
                169,
            ),
            (PRINTER_ATTRIBUTE_LOCAL, "file:", 141, 170),
            (PRINTER_ATTRIBUTE_LOCAL, "PORTPROMPT:", 141, 170),
            (PRINTER_ATTRIBUTE_LOCAL | 0x4000, "FAX:", 196, 197),
            (PRINTER_ATTRIBUTE_NETWORK | 0x4000, "FAX:", 199, 198),
        ] {
            assert_eq!(printer_resource(attrs, port, false), ordinary);
            assert_eq!(printer_resource(attrs, port, true), default);
        }
        unsafe {
            let mut default = [0u16; 4096];
            let mut count = default.len() as u32;
            assert_eq!(GetDefaultPrinterW(default.as_mut_ptr(), &mut count), TRUE);
            let selected = crate::strings::from_wide(default.as_ptr());
            let expected = if selected.eq_ignore_ascii_case(DEFAULT_PRINTER_NAME) {
                170
            } else {
                141
            };
            let name = DEFAULT_PRINTER_NAME.to_ascii_lowercase();
            assert_eq!(named_printer_resource(&name), Some(expected));
            let mut a = Icon::default();
            let mut b = Icon::default();
            Printer_LoadIconsW(to_wide_z(&name).as_ptr(), &mut a.0, &mut b.0);
            for (small, supplied) in [(false, a.0), (true, b.0)] {
                let (w, h) = icon_metrics(small);
                let check = extract_at(&shell_dll(), -expected, w, h).unwrap().0;
                let ordinary = extract_at(&shell_dll(), -17, w, h).unwrap().0;
                assert!(cursor::same_icon_data(supplied, check.0));
                assert_eq!(
                    cursor::same_icon_data(supplied, ordinary.0),
                    expected == 141
                );
            }
            let previous = a.0;
            Printer_LoadIconsW(1usize as LPCWSTR, &mut a.0, null_mut());
            assert_eq!(a.0, previous);
        }
    }

    #[test]
    fn stock_file_and_printer_icons_agree_with_shell_image_list() {
        let _guard = serial();
        unsafe {
            let mut storage = [0x55u8; STOCK_INFO_SIZE + 2];
            let stock = storage.as_mut_ptr().add(1);
            stock.cast::<u32>().write_unaligned(STOCK_INFO_SIZE as u32);
            let flags = SHGFI_ICON | SHGFI_SYSICONINDEX | SHGFI_SMALLICON;
            assert_eq!(SHGetStockIconInfo(3, flags, stock), S_OK);
            let icon = stock.add(8).cast::<usize>().read_unaligned();
            let index = stock.add(16).cast::<i32>().read_unaligned();
            assert!(index >= 0);
            assert_eq!(stock.add(20).cast::<i32>().read_unaligned(), -4);
            assert_eq!(crate::strings::from_wide(stock.add(24).cast()), shell_dll());
            assert_eq!(cursor::icon_dimensions(icon), Some((16, 16)));
            assert_eq!(cursor::DestroyIcon(icon), TRUE);
            assert_eq!((storage[0], storage[STOCK_INFO_SIZE + 1]), (0x55, 0x55));
            assert_eq!(&storage[5..9], &[0x55; 4]);
            assert_eq!(SHGetStockIconInfo(-1, flags, stock), E_INVALIDARG);
            assert_eq!(SHGetStockIconInfo(181, flags, stock), E_INVALIDARG);
            assert_eq!(SHGetStockIconInfo(78, flags, stock), E_NOTIMPL);
            for id in 0..181 {
                let Some(resource) = stock_resource(id) else {
                    continue;
                };
                assert!(builtin_icon_index(-resource).is_some());
                assert_eq!(SHGetStockIconInfo(id, 0, stock), S_OK);
                assert_eq!(stock.add(8).cast::<usize>().read_unaligned(), 0);
                assert_eq!(stock.add(16).cast::<i32>().read_unaligned(), -1);
                assert_eq!(stock.add(20).cast::<i32>().read_unaligned(), -resource);
            }
            stock
                .cast::<u32>()
                .write_unaligned((STOCK_INFO_SIZE - 1) as u32);
            assert_eq!(SHGetStockIconInfo(3, flags, stock), E_INVALIDARG);
            let mut packed = [0x31u8; 698];
            let sfi = packed.as_mut_ptr().add(1);
            let folder = to_wide_z(r"Q:\uncreated-directory");
            let image_list = shell32::SHGetFileInfoW(
                folder.as_ptr(),
                crate::kernel32::file::FILE_ATTRIBUTE_DIRECTORY,
                sfi,
                696,
                flags | SHGFI_USEFILEATTRIBUTES | SHGFI_ICONLOCATION,
            );
            assert_eq!(image_list, system_images().unwrap().handles[1]);
            assert_eq!(sfi.add(8).cast::<i32>().read_unaligned(), index);
            assert_eq!(crate::strings::from_wide(sfi.add(16).cast()), shell_dll());
            let image = sfi.cast::<usize>().read_unaligned();
            assert_eq!(cursor::icon_dimensions(image), Some((16, 16)));
            assert_eq!(cursor::DestroyIcon(image), TRUE);
            com_call_release(image_list as *mut c_void);
            assert_eq!((packed[0], packed[697]), (0x31, 0x31));
            let (mut a, mut b) = (0, 0);
            Printer_LoadIconsW(null(), &mut a, &mut b);
            assert_eq!(cursor::icon_dimensions(a), Some((32, 32)));
            assert_eq!(cursor::icon_dimensions(b), Some((16, 16)));
            assert_eq!(cursor::DestroyIcon(a), TRUE);
            assert_eq!(cursor::DestroyIcon(b), TRUE);
        }
    }

    #[test]
    fn read_only_icon_persist_file_rebinds_both_interfaces_without_saving() {
        let _guard = serial();
        unsafe {
            let original = r"Q:\imaginary-folder";
            let next = r"Q:\document.icon-test-no-handler";
            let mut persist = null_mut();
            assert_eq!(
                SHCreateFileExtractIconW(
                    to_wide_z(original).as_ptr(),
                    crate::kernel32::file::FILE_ATTRIBUTE_DIRECTORY,
                    &IID_PERSIST_FILE,
                    &mut persist
                ),
                S_OK
            );
            let mut base = null_mut();
            let mut wide = null_mut();
            let mut ansi = null_mut();
            let mut identity = null_mut();
            assert_eq!(com_call_qi(persist, &IID_PERSIST, &mut base), S_OK);
            assert_eq!(base, persist);
            assert_eq!(com_call_qi(base, &IID_EXTRACT_W, &mut wide), S_OK);
            assert_eq!(com_call_qi(wide, &IID_EXTRACT_A, &mut ansi), S_OK);
            assert_eq!(com_call_qi(persist, &IID_IUnknown, &mut identity), S_OK);
            assert_eq!(identity, wide);
            assert_ne!(persist, ansi);
            assert_ne!(persist, wide);
            com_call_release(identity);
            com_call_release(base);

            let call =
                |slot, args: &[u64]| com_call_slot_raw(persist, slot, args).unwrap() as HRESULT;
            let mut class = [0x55u8; 18];
            assert_eq!(call(3, &[0]), E_POINTER);
            assert_eq!(call(3, &[class.as_mut_ptr().add(1) as u64]), S_OK);
            assert_eq!(&class[1..17], &[0; 16]);
            assert_eq!((class[0], class[17]), (0x55, 0x55));
            assert_eq!(call(4, &[]), S_FALSE);
            assert_eq!(call(5, &[0, 0]), E_POINTER);
            assert_eq!(call(5, &[to_wide_z("").as_ptr() as u64, 0]), E_INVALIDARG);
            let file = to_wide_z(next);
            assert_eq!(call(5, &[file.as_ptr() as u64, 2]), STG_E_ACCESSDENIED);
            assert_eq!(call(5, &[file.as_ptr() as u64, 0x1000]), STG_E_INVALIDFLAG);
            assert_eq!(call(8, &[0]), E_POINTER);
            let current = |expected: &str| {
                let mut slot = [0u8; 9];
                let out = slot.as_mut_ptr().add(1).cast::<LPWSTR>();
                assert_eq!(call(8, &[out as u64]), S_OK);
                let copy = out.read_unaligned();
                assert_eq!(crate::strings::from_wide(copy), expected);
                crate::misc::ole32::CoTaskMemFree(copy.cast());
            };
            current(original);
            let location = |iface| {
                let mut buf = [0u16; MAX_PATH];
                let mut index = i32::MIN;
                assert_eq!(
                    com_call_slot_raw(
                        iface,
                        3,
                        &[
                            0,
                            buf.as_mut_ptr() as u64,
                            MAX_PATH as u64,
                            &mut index as *mut _ as u64,
                            0
                        ]
                    )
                    .unwrap() as HRESULT,
                    S_OK
                );
                index
            };
            assert_eq!((location(wide), location(ansi)), (-4, -4));
            assert_eq!(call(5, &[file.as_ptr() as u64, 0x40]), S_OK);
            assert_eq!((location(wide), location(ansi)), (0, 0));
            assert_eq!(call(6, &[0, 1]), STG_E_ACCESSDENIED);
            assert_eq!(call(7, &[0]), 0x8000_ffffu32 as i32);
            assert_eq!(call(4, &[]), S_FALSE);
            current(next);
            assert_eq!(com_call_release(ansi), 2);
            assert_eq!(com_call_release(wide), 1);
            assert_eq!(com_call_release(persist), 0);

            let mut desktop = null_mut();
            assert_eq!(
                pidl_extractor(&[0, 0], &IID_PERSIST_FILE, &mut desktop),
                S_OK
            );
            let mut file: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot_raw(desktop, 8, &[&mut file as *mut _ as u64]).unwrap() as HRESULT,
                S_FALSE
            );
            assert_eq!(crate::strings::from_wide(file), "*.ico");
            crate::misc::ole32::CoTaskMemFree(file.cast());
            assert_eq!(com_call_release(desktop), 0);
        }
    }

    #[test]
    fn file_extractor_interfaces_and_folder_dispatch_share_the_same_location() {
        let _guard = serial();
        unsafe {
            let name = to_wide_z(r"Q:\imaginary-folder");
            let mut out = [0xffu8; 9];
            let slot = out.as_mut_ptr().add(1).cast::<*mut c_void>();
            let directory = crate::kernel32::file::FILE_ATTRIBUTE_DIRECTORY;
            assert_eq!(
                SHCreateFileExtractIconW(name.as_ptr(), directory, &Guid::ZERO, slot),
                E_NOINTERFACE
            );
            assert!(slot.read_unaligned().is_null());
            assert_eq!(
                SHCreateFileExtractIconW(name.as_ptr(), directory, &IID_EXTRACT_W, slot),
                S_OK
            );
            let wide = slot.read_unaligned();
            let mut ansi = null_mut();
            assert_eq!(com_call_qi(wide, &IID_EXTRACT_A, &mut ansi), S_OK);
            assert_ne!(ansi, wide);
            let mut original = null_mut();
            assert_eq!(com_call_qi(ansi, &IID_IUnknown, &mut original), S_OK);
            assert_eq!(original, wide);
            com_call_release(original);
            let mut path = [0xacu8; 524];
            let location = path.as_mut_ptr().add(1);
            let mut index = 0i32;
            let mut flags = 0xffu32;
            let call = |obj, opened, cap, index: *mut i32, flags: *mut u32| {
                com_call_slot_raw(
                    obj,
                    3,
                    &[opened, location as u64, cap, index as u64, flags as u64],
                )
                .unwrap() as HRESULT
            };
            assert_eq!(
                call(wide, 0, 1, &mut index, &mut flags),
                super::super::hresult_from_win32(122)
            );
            assert_eq!(path, [0xac; 524]);
            assert_eq!(
                call(wide, 0, 260, location.add(3).cast(), &mut flags),
                E_INVALIDARG
            );
            assert_eq!(
                call(wide, 0, 260, &mut index, location.cast()),
                E_INVALIDARG
            );
            let mut overlap = [0xadu8; 8];
            let first = overlap.as_mut_ptr().cast::<i32>();
            let second = overlap.as_mut_ptr().add(2).cast::<u32>();
            assert_eq!(call(ansi, 0, 260, first, second), E_INVALIDARG);
            assert_eq!(overlap, [0xad; 8]);
            assert_eq!(path, [0xac; 524]);
            assert_eq!((index, flags), (0, 0xff));
            assert_eq!(call(wide, 0, 260, &mut index, &mut flags), S_OK);
            assert_eq!((index, flags), (-4, 0));
            assert_eq!(crate::strings::from_wide(location.cast()), shell_dll());
            assert_eq!(call(ansi, 1, 260, &mut index, &mut flags), S_OK);
            assert_eq!(index, -5);
            assert_eq!(crate::strings::from_ansi(location), shell_dll());
            let mut handle = 0usize;
            let hr = com_call_slot_raw(
                ansi,
                4,
                &[
                    location as u64,
                    index as u32 as u64,
                    &mut handle as *mut _ as u64,
                    0,
                    24,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(cursor::icon_dimensions(handle), Some((24, 24)));
            assert_eq!(cursor::DestroyIcon(handle), TRUE);
            assert_eq!(com_call_release(ansi), 1);
            assert_eq!(com_call_release(wide), 0);
            let mut desktop = null_mut();
            assert_eq!(shell32::SHGetDesktopFolder(&mut desktop), S_OK);
            let pidl = shell32::build_pidl_bytes_for_path(
                r"Q:\imaginary-folder",
                true,
                0,
                directory as u16,
            )
            .unwrap();
            let mut large = 0i32;
            let mapped = SHMapPIDLToSystemImageListIndex(desktop, pidl.as_ptr(), &mut large);
            assert!(mapped >= 0);
            assert_eq!(mapped, large);
            let mut closed = -1;
            let mut open = -1;
            assert_eq!(
                SHMapIDListToImageListIndexAsync(
                    null_mut(),
                    desktop,
                    pidl.as_ptr(),
                    GIL_ASYNC | GIL_FORSHELL,
                    0,
                    null_mut(),
                    null_mut(),
                    &mut closed,
                    &mut open,
                ),
                S_OK
            );
            assert_eq!(closed, mapped);
            assert_eq!(
                open,
                Shell_GetCachedImageIndexW(to_wide_z(&shell_dll()).as_ptr(), -5, 0)
            );
            assert_ne!(open, closed);
            assert_eq!(
                SHMapIDListToImageListIndexAsync(
                    null_mut(),
                    desktop,
                    pidl.as_ptr(),
                    GIL_ASYNC,
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut open,
                ),
                E_POINTER
            );
            assert_eq!(
                mapped,
                Shell_GetCachedImageIndexW(to_wide_z(&shell_dll()).as_ptr(), -4, 0)
            );
            assert_eq!(
                SHMapPIDLToSystemImageListIndex(null_mut(), pidl.as_ptr(), &mut large),
                -1
            );
            assert_eq!(large, -1);
            com_call_release(desktop);
        }
    }

    #[test]
    fn auto_scroll_fills_a_sample_ring_then_scrolls_a_real_listbox() {
        let _guard = serial();
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let list = window::CreateWindowExW(
                0,
                to_wide_z("ListBox").as_ptr(),
                null(),
                ws::POPUP | ws::VSCROLL,
                0,
                0,
                160,
                88,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!list.is_null());
            for i in 0..32 {
                let text = to_wide_z(&format!("row {i}"));
                assert_eq!(SendMessageW(list, 0x180, 0, text.as_ptr() as isize), i);
                // LB_ADDSTRING
            }
            let mut area = RECT::default();
            assert_eq!(window::GetClientRect(list, &mut area), TRUE);
            assert!(area.right >= 32 && area.bottom >= 32);
            let pt = POINT {
                x: area.right / 2,
                y: area.bottom - 1,
            };
            let mut raw = [0x55u8; 50];
            let state = raw.as_mut_ptr().add(1).cast::<AutoScroll>();
            state.write_unaligned(AutoScroll::default());
            assert_eq!(DAD_AutoScroll(null_mut(), state.cast(), &pt), FALSE);
            assert_eq!(DAD_AutoScroll(list, state.cast(), null()), FALSE);
            for i in 0..DRAG_POINTS {
                let did_scroll = DAD_AutoScroll(list, state.cast(), &pt);
                let sample = state.read_unaligned();
                assert_eq!(sample.points[i], pt);
                assert_eq!(sample.next as usize, (i + 1) % DRAG_POINTS);
                assert_eq!(sample.full, BOOL::from(i == 2));
                assert_eq!(did_scroll, sample.full);
                assert_eq!(SendMessageW(list, 0x18e, 0, 0), did_scroll as isize); // LB_GETTOPINDEX
                if did_scroll != FALSE {
                    assert_eq!(sample.last, sample.times[i]);
                }
            }
            let center = POINT {
                x: pt.x,
                y: area.bottom / 2,
            };
            assert_eq!(DAD_AutoScroll(list, state.cast(), &center), FALSE);
            assert_eq!(SendMessageW(list, 0x18e, 0, 0), 1);
            let top = POINT { x: pt.x, y: 0 };
            assert_eq!(DAD_AutoScroll(list, state.cast(), &top), TRUE);
            assert_eq!(SendMessageW(list, 0x18e, 0, 0), 0);
            assert_eq!(DAD_AutoScroll(list, state.cast(), &top), FALSE);
            std::ptr::addr_of_mut!((*state).next).write_unaligned(-1);
            assert_eq!(DAD_AutoScroll(list, state.cast(), &pt), FALSE);
            assert_eq!((raw[0], raw[49]), (0x55, 0x55));
            assert_eq!(window::DestroyWindow(list), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn overlay_replacement_preserves_drag_ownership_but_a_new_drag_must_not_inherit_it() {
        let _guard = serial();
        unsafe {
            let icon = builtin_icon(4, 16, 16);
            let list = lists::ImageList_Create(16, 16, 0x21, 1, 1);
            assert_eq!(lists::ImageList_AddIcon(list, icon.0), 0);
            assert_eq!(DAD_SetDragImage(list, null()), TRUE);
            let original = lists::ImageList_GetDragImage(null_mut(), null_mut());
            assert!(!original.is_null());
            assert_eq!(com_call_add_ref(original), 2);
            let token = current_drag().as_ref().unwrap().token;
            assert_eq!(lists::ImageList_SetDragCursorImage(list, 0, 3, -1), TRUE);
            assert_ne!(
                lists::ImageList_GetDragImage(null_mut(), null_mut()),
                original
            );
            assert!(token.is_active());
            assert_eq!(DAD_DragMove(5 | (7 << 32)), TRUE);

            // Another common-controls client can end the original drag
            // and start its own while an IImageList consumer holds a ref.
            lists::ImageList_EndDrag();
            assert!(!token.is_active());
            assert_eq!(lists::ImageList_GetImageCount(original), 1);
            assert_eq!(lists::ImageList_BeginDrag(list, 0, 0, 0), TRUE);
            let external = lists::ImageList_GetDragImage(null_mut(), null_mut());
            assert_ne!(external, original);
            assert_eq!(
                lists::update_drag(Some(token), lists::DragAction::Move(3, 2)),
                FALSE
            );
            assert_eq!(lists::end_drag(Some(token)), FALSE);
            assert_eq!(DAD_DragMove(2 | (1 << 32)), FALSE);
            assert_eq!(DAD_SetDragImage(usize::MAX as *mut c_void, null()), FALSE);
            let mut pos = POINT { x: -1, y: -1 };
            assert_eq!(
                lists::ImageList_GetDragImage(&mut pos, null_mut()),
                external
            );
            assert_eq!(pos, POINT::default());
            assert_eq!(com_call_release(original), 0);
            lists::ImageList_EndDrag();
            assert_eq!(lists::ImageList_Destroy(list), TRUE);
        }
    }

    #[test]
    fn drag_enter_move_and_leave_restore_the_target_pixels() {
        let _guard = serial();
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            use crate::misc::gdi32::{GetPixel, SetPixel};
            let window = window::CreateWindowExW(
                0,
                to_wide_z("Static").as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                80,
                40,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!window.is_null());
            let dc = window::GetWindowDC(window);
            assert_ne!(dc, 0);
            let left = 0x00ff00ff;
            let right = 0x0000ff00;
            assert_eq!(SetPixel(dc, 12, 16, left), left);
            assert_eq!(SetPixel(dc, 48, 16, right), right);
            let icon = builtin_icon(4, 16, 16);
            let list = lists::ImageList_Create(16, 16, 0x21, 1, 1);
            assert_eq!(lists::ImageList_AddIcon(list, icon.0), 0);
            let hot = POINT { x: 8, y: 8 };
            assert_eq!(DAD_SetDragImage(list, &hot), TRUE);
            let entered = DAD_DragEnterEx(window, 12 | (16u64 << 32));
            let painted = GetPixel(dc, 12, 16);
            let hidden = DAD_ShowDragImage(FALSE);
            let restored = GetPixel(dc, 12, 16);
            let shown = DAD_ShowDragImage(TRUE);
            let shown_color = GetPixel(dc, 12, 16);
            let moved = DAD_DragMove(48 | (16u64 << 32));
            let moved_from = GetPixel(dc, 12, 16);
            let moved_to = GetPixel(dc, 48, 16);
            let left_window = DAD_DragLeave();
            let after = GetPixel(dc, 48, 16);
            let cleared = DAD_SetDragImage(usize::MAX as *mut c_void, null());
            assert_eq!(lists::ImageList_Destroy(list), TRUE);
            assert_eq!(window::ReleaseDC(window, dc), 1);
            assert_eq!(window::DestroyWindow(window), TRUE);
            assert_eq!(
                [entered, hidden, shown, moved, left_window, cleared],
                [TRUE; 6]
            );
            assert_ne!(painted, u32::MAX);
            assert_ne!(painted, left);
            assert_eq!(restored, left);
            assert_eq!(shown_color, painted);
            assert_eq!(moved_from, left);
            assert_ne!(moved_to, u32::MAX);
            assert_ne!(moved_to, right);
            assert_eq!(after, right);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn drag_copy_keeps_the_hotspot_and_owns_only_its_own_drag() {
        let _guard = serial();
        unsafe {
            let icon = builtin_icon(4, 16, 16);
            let list = lists::ImageList_Create(16, 16, 0x21, 1, 1);
            assert_eq!(lists::ImageList_AddIcon(list, icon.0), 0);
            let mut packed = [0u8; 9];
            let offset = packed.as_mut_ptr().add(1).cast::<POINT>();
            offset.write_unaligned(POINT { x: 2, y: -3 });
            assert_eq!(DAD_SetDragImage(list, offset), TRUE);
            assert_eq!(DAD_SetDragImage(list, offset), FALSE);
            assert_eq!(DAD_DragMove((-8i32 as u32 as u64) | (15u64 << 32)), TRUE);
            let mut pt = POINT::default();
            let mut hot = POINT::default();
            let drag = lists::ImageList_GetDragImage(&mut pt, &mut hot);
            assert_ne!(drag, list);
            assert_eq!(pt, POINT { x: -8, y: 15 });
            assert_eq!(hot, POINT { x: 2, y: -3 });
            assert_eq!(DAD_DragEnterEx(usize::MAX as HWND, 0), FALSE);
            assert_eq!(DAD_DragLeave(), FALSE);
            let clear = usize::MAX as *mut c_void;
            assert_eq!(DAD_SetDragImage(null_mut(), null()), FALSE);
            assert_eq!(DAD_SetDragImage(clear, offset), FALSE);
            assert_eq!(
                std::thread::spawn(|| DAD_SetDragImage(usize::MAX as *mut c_void, null()))
                    .join()
                    .unwrap(),
                FALSE
            );
            assert_eq!(lists::ImageList_GetImageCount(drag), 1);
            assert_eq!(DAD_SetDragImage(clear, null()), TRUE);
            assert_eq!(lists::ImageList_GetImageCount(drag), 0);
            assert_eq!(lists::ImageList_BeginDrag(list, 0, 0, 0), TRUE);
            assert_eq!(DAD_SetDragImage(clear, null()), FALSE);
            assert!(!lists::ImageList_GetDragImage(null_mut(), null_mut()).is_null());
            lists::ImageList_EndDrag();
            assert_eq!(lists::ImageList_Destroy(list), TRUE);
        }
    }

    #[test]
    fn drag_image_from_listview_queries_item_sets_hotspot_and_destroys_temp_list() {
        let _guard = serial();
        unsafe extern "win64" fn lv_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            match msg {
                0x100C => {
                    if wparam == usize::MAX && lparam == 0x0002 {
                        2
                    } else {
                        -1
                    }
                }
                0x1021 if wparam == 2 => {
                    if lparam != 0 {
                        (lparam as *mut POINT).write_unaligned(POINT { x: 10, y: 20 });
                    }
                    let icon = builtin_icon(4, 16, 16);
                    let list = lists::ImageList_Create(16, 16, 0x21, 1, 1);
                    let _ = lists::ImageList_AddIcon(list, icon.0);
                    list as LRESULT
                }
                _ => crate::user32::defproc::DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        unsafe {
            assert_eq!(DAD_SetDragImageFromListView(null_mut(), 0), FALSE);
            assert_eq!(DAD_SetDragImageFromListView(usize::MAX as HWND, 0), FALSE);
            let proc = crate::user32::register_typed_host_wndproc(lv_proc);
            let hwnd = window::CreateWindowExW(
                0,
                to_wide_z("Static").as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                64,
                32,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            let _ = window::SetWindowLongPtrW(hwnd, -4, proc as isize);
            let packed = (15u32 as u64) | ((29u32 as u64) << 32);
            assert_eq!(DAD_SetDragImageFromListView(hwnd, packed), TRUE);
            let mut pt = POINT::default();
            let mut hot = POINT::default();
            let drag = lists::ImageList_GetDragImage(&mut pt, &mut hot);
            assert!(!drag.is_null());
            assert_eq!(hot, POINT { x: 5, y: 9 });
            assert_eq!(DAD_SetDragImage(usize::MAX as *mut c_void, null()), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }
}
