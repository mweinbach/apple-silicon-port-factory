//! WDK 8-bpp halftone palette syscalls (`NtGdiHT_Get8BPPFormatPalette`,
//! `NtGdiHT_Get8BPPMaskPalette`).
//!
//! Win64 signatures and contracts follow mingw-w64 `ntgdi.h` and Microsoft
//! Learn WDK `winddi.h` (`HT_Get8BPPFormatPalette`, `HT_Get8BPPMaskPalette`).

use crate::misc::gdi32::guest_buffer;
use crate::types::{err, BOOL, FALSE};

/// Standard 20 Windows system palette RGB triplets (0..10 and 246..256).
const SYSTEM_COLORS: [[u8; 3]; 20] = [
    [0x00, 0x00, 0x00],
    [0x80, 0x00, 0x00],
    [0x00, 0x80, 0x00],
    [0x80, 0x80, 0x00],
    [0x00, 0x00, 0x80],
    [0x80, 0x00, 0x80],
    [0x00, 0x80, 0x80],
    [0xc0, 0xc0, 0xc0],
    [0xc0, 0xdc, 0xc0],
    [0xa6, 0xca, 0xf0],
    [0xff, 0xfb, 0xf0],
    [0xa0, 0xa0, 0xa4],
    [0x80, 0x80, 0x80],
    [0xff, 0x00, 0x00],
    [0x00, 0xff, 0x00],
    [0xff, 0xff, 0x00],
    [0x00, 0x00, 0xff],
    [0xff, 0x00, 0xff],
    [0x00, 0xff, 0xff],
    [0xff, 0xff, 0xff],
];

fn gamma_channel(step: usize, levels: usize, raw_gamma: u16) -> u8 {
    if levels <= 1 || step == 0 {
        return 0;
    }
    if step >= levels - 1 {
        return 255;
    }
    // WDK specifies fixed-point 4 implied decimal places (10000 = 1.0000,
    // 20000 = 2.0000); 0 defaults to unit gamma (1.0).
    let gamma = if raw_gamma == 0 {
        1.0
    } else {
        f64::from(raw_gamma) / 10000.0
    };
    let norm = (step as f64) / ((levels - 1) as f64);
    let corrected = norm.powf(1.0 / gamma).clamp(0.0, 1.0);
    (corrected * 255.0).round() as u8
}

#[inline]
unsafe fn write_entry(out: *mut u8, index: usize, r: u8, g: u8, b: u8) {
    out.add(index * 4)
        .cast::<[u8; 4]>()
        .write_unaligned([r, g, b, 0]);
}

pub unsafe extern "win64" fn NtGdiHT_Get8BPPFormatPalette(
    palette_entry: *mut u8,
    red_gamma: u16,
    green_gamma: u16,
    blue_gamma: u16,
) -> i32 {
    const TOTAL: usize = 256;
    if palette_entry.is_null() {
        return TOTAL as i32;
    }
    if !guest_buffer(palette_entry, TOTAL * 4, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    // 6x6x6 RGB halftone cube (216 entries) + 20 system colors + 20 extra gray steps = 256.
    // Place the 10 low and 10 high Windows static colors at 0..10 and 246..256,
    // and pack the 216 cube colors and 20 intermediate gray steps in 10..246.
    for (i, &[r, g, b]) in SYSTEM_COLORS[..10].iter().enumerate() {
        write_entry(palette_entry, i, r, g, b);
    }
    let mut idx = 10usize;
    for r in 0..6 {
        let rv = gamma_channel(r, 6, red_gamma);
        for g in 0..6 {
            let gv = gamma_channel(g, 6, green_gamma);
            for b in 0..6 {
                let bv = gamma_channel(b, 6, blue_gamma);
                write_entry(palette_entry, idx, rv, gv, bv);
                idx += 1;
            }
        }
    }
    // 20 intermediate grayscale entries spanning 1..=20 out of 21 steps.
    for step in 1..=20 {
        let rv = gamma_channel(step, 22, red_gamma);
        let gv = gamma_channel(step, 22, green_gamma);
        let bv = gamma_channel(step, 22, blue_gamma);
        write_entry(palette_entry, idx, rv, gv, bv);
        idx += 1;
    }
    debug_assert_eq!(idx, 246);
    for (i, &[r, g, b]) in SYSTEM_COLORS[10..].iter().enumerate() {
        write_entry(palette_entry, 246 + i, r, g, b);
    }
    TOTAL as i32
}

pub unsafe extern "win64" fn NtGdiHT_Get8BPPMaskPalette(
    palette_entry: *mut u8,
    use_8bpp_mask_pal: BOOL,
    cmy_mask: u8,
    red_gamma: u16,
    green_gamma: u16,
    blue_gamma: u16,
) -> i32 {
    if use_8bpp_mask_pal == FALSE {
        return NtGdiHT_Get8BPPFormatPalette(palette_entry, red_gamma, green_gamma, blue_gamma);
    }
    enum Mode {
        Grayscale(usize),
        Cmy(usize, usize, usize),
    }
    let mode = match cmy_mask {
        0 => Mode::Grayscale(256),
        1 => Mode::Cmy(5, 5, 5),
        2 => Mode::Cmy(6, 6, 6),
        m => {
            let c = usize::from((m >> 5) & 0x7);
            let mag = usize::from((m >> 2) & 0x7);
            let y = usize::from(m & 0x3);
            if c == 0 || mag == 0 || y == 0 {
                return 0;
            }
            Mode::Cmy(c, mag, y)
        }
    };
    let count = match mode {
        Mode::Grayscale(n) => n,
        Mode::Cmy(c, m, y) => c * m * y,
    };
    if palette_entry.is_null() {
        return count as i32;
    }
    if !guest_buffer(palette_entry, count * 4, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    match mode {
        Mode::Grayscale(n) => {
            for i in 0..n {
                let r = gamma_channel(i, n, red_gamma);
                let g = gamma_channel(i, n, green_gamma);
                let b = gamma_channel(i, n, blue_gamma);
                write_entry(palette_entry, i, r, g, b);
            }
        }
        Mode::Cmy(c_levels, m_levels, y_levels) => {
            let mut idx = 0usize;
            for c in 0..c_levels {
                let r = 255 - gamma_channel(c, c_levels, red_gamma);
                for m in 0..m_levels {
                    let g = 255 - gamma_channel(m, m_levels, green_gamma);
                    for y in 0..y_levels {
                        let b = 255 - gamma_channel(y, y_levels, blue_gamma);
                        write_entry(palette_entry, idx, r, g, b);
                        idx += 1;
                    }
                }
            }
        }
    }
    count as i32
}
