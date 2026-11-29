// Ported from Wine 11.23 dlls/cards/ (LGPL-2.1-or-later)
//! `cards.dll`: Windows Solitaire / FreeCell playing-card rendering library
//! (`cdtInit`, `cdtDraw`, `cdtDrawExt`, `cdtAnimate`, `cdtTerm`) with procedural
//! 71x96 playing-card DIBs rendered via `crate::misc::gdi32`.

#![allow(non_camel_case_types, non_snake_case)]

use crate::misc::gdi32;
use crate::types::{BOOL, DWORD, FALSE, TRUE};
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Standard Windows cards.dll dimensions
pub const CARD_WIDTH: i32 = 71;
pub const CARD_HEIGHT: i32 = 96;

// Card suits (card & 3)
pub const CARD_SUIT_CLUBS: i32 = 0;
pub const CARD_SUIT_DIAMONDS: i32 = 1;
pub const CARD_SUIT_HEARTS: i32 = 2;
pub const CARD_SUIT_SPADES: i32 = 3;

// Special card indices (0..=51 are standard 52-card deck)
pub const CARD_FREE_MASK: i32 = 52;
pub const CARD_BACK_CROSSHATCH: i32 = 53;
pub const CARD_BACK_WEAVE1: i32 = 54;
pub const CARD_BACK_WEAVE2: i32 = 55;
pub const CARD_BACK_ROBOT: i32 = 56;
pub const CARD_BACK_FLOWERS: i32 = 57;
pub const CARD_BACK_VINE1: i32 = 58;
pub const CARD_BACK_VINE2: i32 = 59;
pub const CARD_BACK_FISH1: i32 = 60;
pub const CARD_BACK_FISH2: i32 = 61;
pub const CARD_BACK_SHELLS: i32 = 62;
pub const CARD_BACK_CASTLE: i32 = 63;
pub const CARD_BACK_ISLAND: i32 = 64;
pub const CARD_BACK_CARDHAND: i32 = 65;
pub const CARD_BACK_UNUSED: i32 = 66;
pub const CARD_BACK_THE_X: i32 = 67;
pub const CARD_BACK_THE_O: i32 = 68;
pub const CARD_MAX: i32 = 68;

// Drawing modes
pub const MODE_FACEUP: i32 = 0;
pub const MODE_FACEDOWN: i32 = 1;
pub const MODE_HILITE: i32 = 2;
pub const MODE_GHOST: i32 = 3;
pub const MODE_REMOVE: i32 = 4;
pub const MODE_INVISIBLEGHOST: i32 = 5;
pub const MODE_DECKX: i32 = 6;
pub const MODE_DECKO: i32 = 7;

pub const MODEFLAG_DONT_ROUND_CORNERS: i32 = 0x8000_0000u32 as i32;

const SRCCOPY: u32 = 0x00CC_0020;
const NOTSRCCOPY: u32 = 0x0033_0008;
const SRCAND: u32 = 0x0088_00C6;
const PATCOPY: u32 = 0x00F0_0021;
const RGN_AND: i32 = 1;
const RGN_OR: i32 = 2;

struct CardsState {
    initialized: bool,
    width: i32,
    height: i32,
    bitmaps: [usize; (CARD_MAX as usize) + 1],
}

fn state() -> &'static Mutex<CardsState> {
    static STATE: OnceLock<Mutex<CardsState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(CardsState {
            initialized: false,
            width: CARD_WIDTH,
            height: CARD_HEIGHT,
            bitmaps: [0; (CARD_MAX as usize) + 1],
        })
    })
}

#[inline]
fn set_px(buf: &mut [u8], w: usize, h: usize, x: i32, y: i32, r: u8, g: u8, b: u8) {
    if x < 0 || y < 0 || (x as usize) >= w || (y as usize) >= h {
        return;
    }
    let off = ((y as usize) * w + (x as usize)) * 4;
    buf[off] = b;
    buf[off + 1] = g;
    buf[off + 2] = r;
    buf[off + 3] = 0xFF;
}

fn draw_rect_fill(buf: &mut [u8], w: usize, h: usize, x0: i32, y0: i32, x1: i32, y1: i32, rgb: (u8, u8, u8)) {
    for y in y0..y1 {
        for x in x0..x1 {
            set_px(buf, w, h, x, y, rgb.0, rgb.1, rgb.2);
        }
    }
}

fn draw_card_border(buf: &mut [u8], w: usize, h: usize, bg: (u8, u8, u8), border: (u8, u8, u8)) {
    draw_rect_fill(buf, w, h, 0, 0, w as i32, h as i32, bg);
    let wi = w as i32;
    let hi = h as i32;
    for x in 0..wi {
        set_px(buf, w, h, x, 0, border.0, border.1, border.2);
        set_px(buf, w, h, x, hi - 1, border.0, border.1, border.2);
    }
    for y in 0..hi {
        set_px(buf, w, h, 0, y, border.0, border.1, border.2);
        set_px(buf, w, h, wi - 1, y, border.0, border.1, border.2);
    }
}

/// Draw a small 7x7 suit glyph centered at `(cx, cy)`.
fn draw_suit_pip(buf: &mut [u8], w: usize, h: usize, cx: i32, cy: i32, suit: i32, rgb: (u8, u8, u8)) {
    let pattern: [&[u8; 7]; 7] = match suit {
        CARD_SUIT_DIAMONDS => [
            b"...#...",
            b"..###..",
            b".#####.",
            b"#######",
            b".#####.",
            b"..###..",
            b"...#...",
        ],
        CARD_SUIT_HEARTS => [
            b".##.##.",
            b"#######",
            b"#######",
            b"#######",
            b".#####.",
            b"..###..",
            b"...#...",
        ],
        CARD_SUIT_SPADES => [
            b"...#...",
            b"..###..",
            b".#####.",
            b"#######",
            b"#######",
            b".##.##.",
            b"..###..",
        ],
        _ => [
            b"..###..",
            b"..###..",
            b"#######",
            b"#######",
            b"##.#.##",
            b"...#...",
            b"..###..",
        ],
    };
    for (dy, row) in pattern.iter().enumerate() {
        for (dx, &ch) in row.iter().enumerate() {
            if ch == b'#' {
                set_px(buf, w, h, cx - 3 + dx as i32, cy - 3 + dy as i32, rgb.0, rgb.1, rgb.2);
            }
        }
    }
}

/// Procedurally render card `index` (`0..=68`) into a top-down 32bpp BGRA pixel buffer.
fn render_card_pixels(index: i32, w: usize, h: usize, buf: &mut [u8], anim_frame: i32) {
    let wi = w as i32;
    let hi = h as i32;
    if (0..52).contains(&index) {
        let suit = index & 3;
        let face = index >> 2; // 0 = Ace .. 12 = King
        let rgb = if suit == CARD_SUIT_DIAMONDS || suit == CARD_SUIT_HEARTS {
            (0xCC, 0x10, 0x10)
        } else {
            (0x10, 0x10, 0x10)
        };
        draw_card_border(buf, w, h, (0xFF, 0xFF, 0xFF), (0x00, 0x00, 0x00));
        // Corner suit pips
        draw_suit_pip(buf, w, h, 9, 12, suit, rgb);
        draw_suit_pip(buf, w, h, wi - 10, hi - 13, suit, rgb);
        // Center pips proportional to rank (1..=10) or framed court emblem (J/Q/K)
        if face >= 10 {
            draw_rect_fill(buf, w, h, 16, 18, wi - 16, hi - 18, (0xF5, 0xEC, 0xD0));
            draw_suit_pip(buf, w, h, wi / 2, hi / 2, suit, rgb);
            draw_suit_pip(buf, w, h, wi / 2, hi / 2 - 14, suit, rgb);
            draw_suit_pip(buf, w, h, wi / 2, hi / 2 + 14, suit, rgb);
        } else {
            let count = (face + 1).min(10);
            for i in 0..count {
                let col = if count <= 3 { 1 } else { i % 2 };
                let rows = if count <= 3 { count } else { (count + 1) / 2 };
                let row = if count <= 3 { i } else { i / 2 };
                let px = if count <= 3 { wi / 2 } else if col == 0 { 24 } else { wi - 25 };
                let py = 20 + ((hi - 40) * (row * 2 + 1)) / (rows * 2).max(1);
                draw_suit_pip(buf, w, h, px, py, suit, rgb);
            }
        }
    } else if index == CARD_FREE_MASK {
        // Ghost card mask: white interior with dashed black border (for SRCAND)
        draw_rect_fill(buf, w, h, 0, 0, wi, hi, (0xFF, 0xFF, 0xFF));
        for x in 2..(wi - 2) {
            if (x & 3) < 2 {
                set_px(buf, w, h, x, 1, 0, 0, 0);
                set_px(buf, w, h, x, hi - 2, 0, 0, 0);
            }
        }
        for y in 2..(hi - 2) {
            if (y & 3) < 2 {
                set_px(buf, w, h, 1, y, 0, 0, 0);
                set_px(buf, w, h, wi - 2, y, 0, 0, 0);
            }
        }
    } else if index == CARD_BACK_THE_X {
        draw_card_border(buf, w, h, (0xF0, 0xF0, 0xF0), (0x00, 0x00, 0x00));
        for i in 12..(wi - 12) {
            let y1 = 16 + ((i - 12) * (hi - 32)) / (wi - 24).max(1);
            let y2 = hi - 16 - ((i - 12) * (hi - 32)) / (wi - 24).max(1);
            for d in -2..=2 {
                set_px(buf, w, h, i, y1 + d, 0xCC, 0x10, 0x10);
                set_px(buf, w, h, i, y2 + d, 0xCC, 0x10, 0x10);
            }
        }
    } else if index == CARD_BACK_THE_O {
        draw_card_border(buf, w, h, (0xF0, 0xF0, 0xF0), (0x00, 0x00, 0x00));
        let cx = wi / 2;
        let cy = hi / 2;
        for y in 16..(hi - 16) {
            for x in 12..(wi - 12) {
                let dx = x - cx;
                let dy = y - cy;
                let r2 = dx * dx + dy * dy;
                if (324..=576).contains(&r2) {
                    set_px(buf, w, h, x, y, 0x10, 0x80, 0x10);
                }
            }
        }
    } else {
        // Card backs 53..=66 with distinct colors and crosshatch/weave patterns
        let back_id = (index - CARD_BACK_CROSSHATCH).max(0) as u32;
        let palette: [(u8, u8, u8); 7] = [
            (0x18, 0x4C, 0x9C), // classic blue
            (0x9C, 0x18, 0x24), // crimson
            (0x1C, 0x6E, 0x3C), // emerald
            (0x52, 0x36, 0x82), // royal purple
            (0x1A, 0x6A, 0x7A), // teal
            (0x8A, 0x52, 0x18), // bronze
            (0x30, 0x38, 0x50), // slate
        ];
        let base = palette[(back_id as usize) % palette.len()];
        let accent = (
            base.0.saturating_add(0x40),
            base.1.saturating_add(0x40),
            base.2.saturating_add(0x40),
        );
        draw_card_border(buf, w, h, (0xFF, 0xFF, 0xFF), (0x00, 0x00, 0x00));
        draw_rect_fill(buf, w, h, 4, 4, wi - 4, hi - 4, base);
        let phase = (anim_frame.rem_euclid(4)) as i32;
        for y in 6..(hi - 6) {
            for x in 6..(wi - 6) {
                let pat = ((x + y + phase) & 3) == 0 || ((x - y - phase) & 3) == 0;
                if pat {
                    set_px(buf, w, h, x, y, accent.0, accent.1, accent.2);
                }
            }
        }
    }
}

unsafe fn create_card_bitmap(index: i32, w: i32, h: i32, anim_frame: i32) -> usize {
    let mut bmi = [0u8; 40];
    bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
    bmi[4..8].copy_from_slice(&w.to_le_bytes());
    bmi[8..12].copy_from_slice(&(-h).to_le_bytes()); // top-down 32bpp
    bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
    bmi[14..16].copy_from_slice(&32u16.to_le_bytes());

    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbmp = gdi32::CreateDIBSection(0, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
    if hbmp == 0 || bits.is_null() {
        if hbmp != 0 {
            gdi32::DeleteObject(hbmp);
        }
        return 0;
    }
    let byte_len = (w as usize) * (h as usize) * 4;
    let slice = std::slice::from_raw_parts_mut(bits as *mut u8, byte_len);
    render_card_pixels(index, w as usize, h as usize, slice, anim_frame);
    hbmp
}

unsafe fn do_blt(
    hdc: usize,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    card_w: i32,
    card_h: i32,
    mem_dc: usize,
    rop: u32,
) -> BOOL {
    if dx == card_w && dy == card_h {
        gdi32::BitBlt(hdc, x, y, card_w, card_h, mem_dc, 0, 0, rop)
    } else {
        gdi32::StretchBlt(hdc, x, y, dx, dy, mem_dc, 0, 0, card_w, card_h, rop)
    }
}

pub unsafe extern "win64" fn cdtInit(width: *mut i32, height: *mut i32) -> BOOL {
    if width.is_null() || height.is_null() {
        return FALSE;
    }
    cdtTerm();

    let mut bitmaps = [0usize; (CARD_MAX as usize) + 1];
    for (i, slot) in bitmaps.iter_mut().enumerate() {
        let hbmp = create_card_bitmap(i as i32, CARD_WIDTH, CARD_HEIGHT, 0);
        if hbmp == 0 {
            for &b in &bitmaps {
                if b != 0 {
                    gdi32::DeleteObject(b);
                }
            }
            return FALSE;
        }
        *slot = hbmp;
    }

    {
        let mut st = state().lock().unwrap();
        st.initialized = true;
        st.width = CARD_WIDTH;
        st.height = CARD_HEIGHT;
        st.bitmaps = bitmaps;
    }

    width.write_unaligned(CARD_WIDTH);
    height.write_unaligned(CARD_HEIGHT);
    TRUE
}

pub unsafe extern "win64" fn cdtDrawExt(
    hdc: usize,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    mut card: i32,
    mut mode: i32,
    color: DWORD,
) -> BOOL {
    if hdc == 0 || dx <= 0 || dy <= 0 {
        return FALSE;
    }

    let (initialized, card_w, card_h, hcard_lookup) = {
        let st = state().lock().unwrap();
        (st.initialized, st.width, st.height, st.bitmaps)
    };
    if !initialized {
        return FALSE;
    }

    let round_corners =
        (mode & MODEFLAG_DONT_ROUND_CORNERS) == 0 && dx == card_w && dy == card_h;
    mode &= !MODEFLAG_DONT_ROUND_CORNERS;

    if !(0..=CARD_MAX).contains(&card) {
        return FALSE;
    }
    if !(MODE_FACEUP..=MODE_DECKO).contains(&mode) {
        return FALSE;
    }

    let mut rop = SRCCOPY;
    let mut erase = false;
    let mut draw = true;
    match mode {
        MODE_FACEUP | MODE_FACEDOWN => {}
        MODE_HILITE => rop = NOTSRCCOPY,
        MODE_GHOST => {
            card = CARD_FREE_MASK;
            erase = true;
            rop = SRCAND;
        }
        MODE_REMOVE => {
            erase = true;
            draw = false;
        }
        MODE_INVISIBLEGHOST => {
            card = CARD_FREE_MASK;
            rop = SRCAND;
        }
        MODE_DECKX => card = CARD_BACK_THE_X,
        MODE_DECKO => card = CARD_BACK_THE_O,
        _ => return FALSE,
    }

    let mem_dc = gdi32::CreateCompatibleDC(hdc);
    if mem_dc == 0 {
        return FALSE;
    }

    if erase {
        let hbr = gdi32::CreateSolidBrush(color);
        if hbr != 0 {
            let old_br = gdi32::SelectObject(hdc, hbr);
            gdi32::PatBlt(hdc, x, y, dx, dy, PATCOPY);
            gdi32::SelectObject(hdc, old_br);
            gdi32::DeleteObject(hbr);
        }
    }

    let mut ok = TRUE;
    if draw {
        let hcard = hcard_lookup[card as usize];
        if hcard == 0 {
            gdi32::DeleteDC(mem_dc);
            return FALSE;
        }
        let old_bmp = gdi32::SelectObject(mem_dc, hcard);
        if old_bmp == 0 {
            gdi32::DeleteDC(mem_dc);
            return FALSE;
        }

        gdi32::SetBkColor(hdc, color);

        if round_corners {
            let mut saved = gdi32::CreateRectRgn(0, 0, 0, 0);
            let line = gdi32::CreateRectRgn(x + 2, y, x + dx - 2, y + 1);
            let clip = gdi32::CreateRectRgn(x, y + 2, x + dx, y + dy - 2);
            gdi32::CombineRgn(clip, clip, line, RGN_OR);
            gdi32::SetRectRgn(line, x + 1, y + 1, x + dx - 1, y + 2);
            gdi32::CombineRgn(clip, clip, line, RGN_OR);
            gdi32::SetRectRgn(line, x + 1, y + dy - 2, x + dx - 1, y + dy - 1);
            gdi32::CombineRgn(clip, clip, line, RGN_OR);
            gdi32::SetRectRgn(line, x + 2, y + dy - 1, x + dx - 2, y + dy);
            gdi32::CombineRgn(clip, clip, line, RGN_OR);
            gdi32::DeleteObject(line);

            if gdi32::GetClipRgn(hdc, saved) != 1 {
                gdi32::DeleteObject(saved);
                saved = 0;
            }
            gdi32::ExtSelectClipRgn(hdc, clip, RGN_AND);
            gdi32::DeleteObject(clip);

            ok = do_blt(hdc, x, y, dx, dy, card_w, card_h, mem_dc, rop);

            gdi32::SelectClipRgn(hdc, saved);
            if saved != 0 {
                gdi32::DeleteObject(saved);
            }
        } else {
            ok = do_blt(hdc, x, y, dx, dy, card_w, card_h, mem_dc, rop);
        }

        gdi32::SelectObject(mem_dc, old_bmp);
    }

    gdi32::DeleteDC(mem_dc);
    ok
}

pub unsafe extern "win64" fn cdtDraw(
    hdc: usize,
    x: i32,
    y: i32,
    card: i32,
    mode: i32,
    color: DWORD,
) -> BOOL {
    let (w, h) = {
        let st = state().lock().unwrap();
        (st.width, st.height)
    };
    cdtDrawExt(hdc, x, y, w, h, card, mode, color)
}

pub unsafe extern "win64" fn cdtAnimate(
    hdc: usize,
    cardback: i32,
    x: i32,
    y: i32,
    frame: i32,
) -> BOOL {
    if hdc == 0 || frame < 0 {
        return FALSE;
    }
    let (initialized, w, h) = {
        let st = state().lock().unwrap();
        (st.initialized, st.width, st.height)
    };
    if !initialized {
        return FALSE;
    }
    // Classic Windows cards.dll animated backs: Robot (4 frames), Castle (2), Island (4), CardHand (4)
    let max_frames = match cardback {
        CARD_BACK_ROBOT | CARD_BACK_ISLAND | CARD_BACK_CARDHAND => 4,
        CARD_BACK_CASTLE => 2,
        _ => return FALSE,
    };
    if frame >= max_frames {
        return FALSE;
    }
    let hbmp = create_card_bitmap(cardback, w, h, frame);
    if hbmp == 0 {
        return FALSE;
    }
    let mem_dc = gdi32::CreateCompatibleDC(hdc);
    if mem_dc == 0 {
        gdi32::DeleteObject(hbmp);
        return FALSE;
    }
    let old = gdi32::SelectObject(mem_dc, hbmp);
    let ret = gdi32::BitBlt(hdc, x, y, w, h, mem_dc, 0, 0, SRCCOPY);
    gdi32::SelectObject(mem_dc, old);
    gdi32::DeleteDC(mem_dc);
    gdi32::DeleteObject(hbmp);
    ret
}

pub unsafe extern "win64" fn cdtTerm() {
    let old = {
        let mut st = state().lock().unwrap();
        st.initialized = false;
        let bmps = st.bitmaps;
        st.bitmaps = [0; (CARD_MAX as usize) + 1];
        bmps
    };
    for hbmp in old {
        if hbmp != 0 {
            gdi32::DeleteObject(hbmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_cards_table() {
        for sym in ["cdtInit", "cdtDraw", "cdtDrawExt", "cdtAnimate", "cdtTerm"] {
            assert!(
                crate::lookup("cards.dll", sym).is_some(),
                "missing cards.dll!{sym}"
            );
        }
    }

    #[test]
    fn init_draw_animate_and_term_lifecycle() {
        unsafe {
            assert_eq!(cdtInit(std::ptr::null_mut(), std::ptr::null_mut()), FALSE);

            let mut w = 0i32;
            let mut h = 0i32;
            assert_eq!(cdtInit(&mut w, &mut h), TRUE);
            assert_eq!(w, CARD_WIDTH);
            assert_eq!(h, CARD_HEIGHT);

            // Create a target 32bpp DIB DC
            let dst_dc = gdi32::CreateCompatibleDC(0);
            let mut bmi = [0u8; 40];
            bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
            bmi[4..8].copy_from_slice(&128i32.to_le_bytes());
            bmi[8..12].copy_from_slice(&(-128i32).to_le_bytes());
            bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
            bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dst_bmp = gdi32::CreateDIBSection(dst_dc, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old = gdi32::SelectObject(dst_dc, dst_bmp);

            // Draw Ace of Hearts (face=0, suit=2 -> card=2)
            assert_eq!(cdtDraw(dst_dc, 4, 4, 2, MODE_FACEUP, 0x0000_8000), TRUE);
            // Draw stretched with no rounded corners
            assert_eq!(
                cdtDrawExt(
                    dst_dc,
                    0,
                    0,
                    40,
                    50,
                    CARD_BACK_CROSSHATCH,
                    MODE_FACEDOWN | MODEFLAG_DONT_ROUND_CORNERS,
                    0
                ),
                TRUE
            );
            // Test all special modes
            assert_eq!(cdtDraw(dst_dc, 0, 0, 0, MODE_HILITE, 0), TRUE);
            assert_eq!(cdtDraw(dst_dc, 0, 0, 0, MODE_GHOST, 0x0000_8000), TRUE);
            assert_eq!(cdtDraw(dst_dc, 0, 0, 0, MODE_REMOVE, 0x0000_8000), TRUE);
            assert_eq!(cdtDraw(dst_dc, 0, 0, 0, MODE_INVISIBLEGHOST, 0), TRUE);
            assert_eq!(cdtDraw(dst_dc, 0, 0, 0, MODE_DECKX, 0), TRUE);
            assert_eq!(cdtDraw(dst_dc, 0, 0, 0, MODE_DECKO, 0), TRUE);

            // Out-of-range card / mode fail
            assert_eq!(cdtDraw(dst_dc, 0, 0, -1, MODE_FACEUP, 0), FALSE);
            assert_eq!(cdtDraw(dst_dc, 0, 0, CARD_MAX + 1, MODE_FACEUP, 0), FALSE);
            assert_eq!(cdtDraw(dst_dc, 0, 0, 0, 99, 0), FALSE);

            // Animation frames
            assert_eq!(cdtAnimate(dst_dc, CARD_BACK_ROBOT, 0, 0, 0), TRUE);
            assert_eq!(cdtAnimate(dst_dc, CARD_BACK_ROBOT, 0, 0, 3), TRUE);
            assert_eq!(cdtAnimate(dst_dc, CARD_BACK_ROBOT, 0, 0, 4), FALSE);
            assert_eq!(cdtAnimate(dst_dc, CARD_BACK_CROSSHATCH, 0, 0, 0), FALSE);

            gdi32::SelectObject(dst_dc, old);
            gdi32::DeleteObject(dst_bmp);
            gdi32::DeleteDC(dst_dc);

            cdtTerm();
            assert_eq!(cdtDraw(dst_dc, 0, 0, 0, MODE_FACEUP, 0), FALSE);
        }
    }
}
