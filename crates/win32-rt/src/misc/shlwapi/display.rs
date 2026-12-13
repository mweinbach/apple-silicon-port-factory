//! Shell display helpers. Ported from Wine 12.0-rc2 dlls/shlwapi/string.c
//! (Copyright 1998 Juergen Schmied, 2002 Jon Griffiths) and ordinal.c
//! (Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied, 2001-2003 Jon Griffiths).
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! These use the runtime's English shell resources. The byte and time fields
//! are ASCII, so the ANSI and wide forms take the same number of code units.

use crate::types::{E_FAIL, E_INVALIDARG, HRESULT, S_OK};
use std::ptr::null_mut;

unsafe fn write_ascii<T: From<u8>>(text: &str, dst: *mut T, cap: u32) -> usize {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let len = text.len().min(cap as usize - 1);
    for (i, ch) in text.bytes().take(len).chain([0]).enumerate() {
        dst.add(i).write_unaligned(ch.into());
    }
    len
}

fn interval(ms: u32, digits: i32) -> String {
    // The significant-digit budget covers the whole interval. Seconds are
    // displayed even when zero if digits remain after the previous fields.
    let seconds = ms.wrapping_add(500) / 1000;
    let mut left = if digits < 0 {
        usize::MAX
    } else {
        digits as usize
    };
    let mut text = String::new();
    for (value, unit) in [
        (seconds / 3600, " hr"),
        (seconds / 60 % 60, " min"),
        (seconds % 60, " sec"),
    ] {
        if left == 0 {
            break;
        }
        if value == 0 && unit != " sec" {
            continue;
        }
        let field = value.to_string();
        let used = field.len().min(left);
        text.push(' ');
        text.push_str(&field[..used]);
        text.extend(std::iter::repeat_n('0', field.len() - used));
        text.push_str(unit);
        left -= used;
    }
    text
}

pub unsafe extern "win64" fn StrFromTimeIntervalW(
    dst: *mut u16,
    cap: u32,
    ms: u32,
    digits: i32,
) -> i32 {
    let text = interval(ms, digits);
    if cap == 0 {
        return text.len() as i32 + 1;
    }
    write_ascii(&text, dst, cap) as i32
}

pub unsafe extern "win64" fn StrFromTimeIntervalA(
    dst: *mut u8,
    cap: u32,
    ms: u32,
    digits: i32,
) -> i32 {
    let text = interval(ms, digits);
    if cap == 0 {
        return text.len() as i32 + 1;
    }
    write_ascii(&text, dst, cap) as i32
}

fn kilobytes(bytes: i64) -> String {
    // Ceiling division without overflowing at LONGLONG_MAX.
    let kb = (i128::from(bytes) + 1023) >> 10;
    let digits = kb.unsigned_abs().to_string();
    let mut text = String::new();
    if kb < 0 {
        text.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i) % 3 == 0 {
            text.push(',');
        }
        text.push(ch);
    }
    text
}

pub unsafe extern "win64" fn StrFormatKBSizeW(bytes: i64, dst: *mut u16, cap: u32) -> *mut u16 {
    let mut text = kilobytes(bytes);
    if dst.is_null() || text.len() >= cap as usize {
        return null_mut();
    }
    if text.len() + 4 > cap as usize {
        write_ascii(&text, dst, cap);
        return null_mut();
    }
    text.push_str(" KB");
    write_ascii(&text, dst, cap);
    dst
}

pub unsafe extern "win64" fn StrFormatKBSizeA(bytes: i64, dst: *mut u8, cap: u32) -> *mut u8 {
    let text = format!("{} KB", kilobytes(bytes));
    if dst.is_null() || text.len() >= cap as usize {
        return null_mut();
    }
    write_ascii(&text, dst, cap);
    dst
}

// Three displayed digits, shifting units at 1000 of the current unit. Exact
// integer arithmetic avoids loss around the decimal truncation boundaries.
fn byte_size(bytes: i64, flags: u32) -> Result<(String, &'static str), HRESULT> {
    if bytes < 1024 {
        return Ok(((bytes as i32).to_string(), " bytes"));
    }
    if !matches!(flags, 1 | 2) {
        return Err(E_INVALIDARG);
    }
    let mut value = i128::from(bytes);
    let mut unit = 1024i128;
    for suffix in [" KB", " MB", " GB", " TB", " PB", " EB"] {
        if value < 1000 * unit {
            let places = if value < 10 * unit {
                2
            } else if value < 100 * unit {
                1
            } else {
                0
            };
            // Wine discards sub-megabyte bits from the TB bucket onward.
            if unit >= 1 << 40 {
                value >>= 20;
                unit >>= 20;
            }
            let scale = 10i128.pow(places);
            let n = (value * scale + if flags == 1 { unit / 2 } else { 0 }) / unit;
            let text = if places == 0 {
                n.to_string()
            } else {
                format!(
                    "{}.{:0width$}",
                    n / scale,
                    n % scale,
                    width = places as usize
                )
            };
            return Ok((text, suffix));
        }
        unit *= 1024;
    }
    Err(E_FAIL)
}

pub unsafe extern "win64" fn StrFormatByteSizeEx(
    bytes: i64,
    flags: u32,
    dst: *mut u16,
    cap: u32,
) -> HRESULT {
    if dst.is_null() || cap == 0 {
        return E_INVALIDARG;
    }
    let (mut text, suffix) = match byte_size(bytes, flags) {
        Ok(parts) => parts,
        Err(hr) => return hr,
    };
    // The number must fit GetNumberFormatW. The subsequent StrCatBuffW
    // truncates the suffix to the remaining space.
    if bytes >= 1024 && text.len() >= cap as usize {
        return E_FAIL;
    }
    text.push_str(suffix);
    write_ascii(&text, dst, cap);
    S_OK
}

pub unsafe extern "win64" fn StrFormatByteSizeW(bytes: i64, dst: *mut u16, cap: u32) -> *mut u16 {
    if cap != 0 && StrFormatByteSizeEx(bytes, 2, dst, cap) < 0 {
        return null_mut();
    }
    dst
}

pub unsafe extern "win64" fn StrFormatByteSize64A(bytes: i64, dst: *mut u8, cap: u32) -> *mut u8 {
    if let Ok((mut text, suffix)) = byte_size(bytes, 2) {
        text.push_str(suffix);
        write_ascii(&text, dst, cap);
    }
    dst
}

pub unsafe extern "win64" fn StrFormatByteSizeA(bytes: u32, dst: *mut u8, cap: u32) -> *mut u8 {
    StrFormatByteSize64A(i64::from(bytes), dst, cap)
}

pub unsafe extern "win64" fn ColorRGBToHLS(rgb: u32, h: *mut u16, l: *mut u16, s: *mut u16) {
    let [r, g, b, _] = rgb.to_le_bytes().map(i32::from);
    let hi = r.max(g).max(b);
    let lo = r.min(g).min(b);
    let sum = hi + lo;
    let delta = hi - lo;
    let lum = (sum * 240 + 255) / 510;
    let (hue, sat) = if delta == 0 {
        (160, 0)
    } else {
        let range = if lum <= 120 { sum } else { 510 - sum };
        let norm = |component| (delta / 2 + (hi - component) * 40) / delta;
        let hue: i32 = if r == hi {
            norm(b) - norm(g)
        } else if g == hi {
            80 + norm(r) - norm(b)
        } else {
            160 + norm(g) - norm(r)
        };
        (hue.rem_euclid(240), (range / 2 + delta * 240) / range)
    };
    for (out, value) in [(h, hue), (l, lum), (s, sat)] {
        if !out.is_null() {
            out.write_unaligned(value as u16);
        }
    }
}

pub extern "win64" fn ColorHLSToRGB(hue: u16, lum: u16, sat: u16) -> u32 {
    let l = i32::from(lum.min(240));
    let s = i32::from(sat.min(240));
    if s == 0 {
        return (l * 255 / 240) as u32 * 0x010101;
    }
    let hi = if l > 120 {
        l + s - (s * l + 120) / 240
    } else {
        ((s + 240) * l + 120) / 240
    };
    let lo = 2 * l - hi;
    let channel = |offset: i32| {
        let h = (i32::from(hue) + offset).rem_euclid(240);
        let ramp = h.min(160 - h).clamp(0, 40);
        let level = lo + (ramp * (hi - lo) + 20) / 40;
        ((level * 255 + 120) / 240) as u8
    };
    u32::from_le_bytes([channel(80), channel(0), channel(-80), 0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_buckets_rounding_and_unaligned_output() {
        for (bytes, expected, kb) in [
            (-1023, "-1023 bytes", "0"),
            (309, "309 bytes", "1"),
            (10191, "9.95 KB", "10"),
            (100353, "98.0 KB", "99"),
            (1022286, "998 KB", "999"),
            (1046862, "0.99 MB", "1,023"),
            (1073741775, "0.99 GB", "1,048,576"),
            (0x0fff_ffff_ffff_fa9b, "0.99 EB", "1,125,899,906,842,623"),
        ] {
            let mut buf = [0xccu8; 48];
            unsafe {
                assert_eq!(
                    StrFormatByteSize64A(bytes, buf.as_mut_ptr(), 48),
                    buf.as_mut_ptr()
                );
                assert_eq!(&buf[..expected.len()], expected.as_bytes());
                assert_eq!(buf[expected.len()], 0);
                let name = format!("{kb} KB");
                assert_eq!(
                    StrFormatKBSizeA(bytes, buf.as_mut_ptr(), 48),
                    buf.as_mut_ptr()
                );
                assert_eq!(&buf[..name.len()], name.as_bytes());
                assert_eq!(buf[name.len()], 0);
            }
        }
        let mut buf = [0xabu8; 18];
        let p = unsafe { buf.as_mut_ptr().add(1).cast::<u16>() };
        unsafe {
            assert_eq!(StrFormatByteSizeEx(1024, 1, p, 0), E_INVALIDARG);
            assert_eq!(StrFormatByteSizeEx(1024, 10, p, 8), E_INVALIDARG);
            assert_eq!(StrFormatByteSizeEx(1024, 2, p, 4), E_FAIL);
            assert_eq!(buf, [0xab; 18]);
            for (flags, expected) in [(1, "2.00 GB"), (2, "1.99 GB")] {
                assert_eq!(StrFormatByteSizeEx(2147483647, flags, p, 8), S_OK);
                assert_eq!(crate::strings::from_wide(p), expected);
                assert_eq!((buf[0], buf[17]), (0xab, 0xab));
            }
            assert!(StrFormatKBSizeW(1024, p, 4).is_null());
            assert_eq!(crate::strings::from_wide(p), "1");
            assert_eq!(StrFormatKBSizeW(1024, p, 5), p);
            assert_eq!(crate::strings::from_wide(p), "1 KB");
            assert_eq!(StrFormatByteSizeEx(1, 1, null_mut(), 1), E_INVALIDARG);
        }
    }

    #[test]
    fn time_digits_apply_to_the_whole_interval() {
        for (ms, digits, expected) in [
            (1, 1, " 0 sec"),
            (1_000_000, 1, " 10 min"),
            (1_000_000, 2, " 16 min"),
            (3_999_997, 3, " 1 hr 6 min 40 sec"),
            (149_999_851, 7, " 41 hr 40 min 0 sec"),
            (150_999_850, 3, " 41 hr 50 min"),
            (1, 0, ""),
        ] {
            let mut out = [0xcdu8; 40];
            let len = unsafe { StrFromTimeIntervalA(out.as_mut_ptr(), 40, ms, digits) };
            assert_eq!(len as usize, expected.len());
            assert_eq!(&out[..expected.len()], expected.as_bytes());
            assert_eq!(out[expected.len()], 0);
        }
        let mut out = [0xffffu16; 4];
        unsafe {
            assert_eq!(StrFromTimeIntervalA(null_mut(), 0, 34_000, 3), 8);
            assert_eq!(StrFromTimeIntervalW(null_mut(), 0, 34_000, 3), 8);
            assert_eq!(StrFromTimeIntervalW(out.as_mut_ptr(), 3, 500, 1), 2);
            assert_eq!(out, [32, 49, 0, 0xffff]);
            assert_eq!(StrFromTimeIntervalW(null_mut(), 5, 500, 1), 0);
        }
    }

    #[test]
    fn colorref_has_red_in_low_byte_and_an_achromatic_sentinel() {
        let mut buf = [0xabu8; 8];
        let p = unsafe { buf.as_mut_ptr().add(1).cast::<u16>() };
        unsafe {
            for (rgb, hue) in [
                (0x0000ff, 0),
                (0x00ff00, 80),
                (0xff0000, 160),
                (0xff00ff, 200),
            ] {
                ColorRGBToHLS(rgb, p, p.add(1), p.add(2));
                assert_eq!(
                    [
                        p.read_unaligned(),
                        p.add(1).read_unaligned(),
                        p.add(2).read_unaligned()
                    ],
                    [hue, 120, 240]
                );
                assert_eq!(ColorHLSToRGB(hue, 120, 240), rgb);
            }
            ColorRGBToHLS(0xffffff, p, null_mut(), p.add(2));
            assert_eq!(p.read_unaligned(), 160);
            assert_eq!(p.add(2).read_unaligned(), 0);
            assert_eq!(ColorHLSToRGB(160, 120, 0), 0x7f7f7f);
            assert_eq!((buf[0], buf[7]), (0xab, 0xab));
        }
    }
}
