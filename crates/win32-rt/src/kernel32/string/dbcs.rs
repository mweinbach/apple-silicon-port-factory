//! Windows double-byte conversion rules adapted from Wine 12.0-rc2
//! dlls/kernelbase/locale.c, tools/make_unicode and dlls/kernel32/tests/codepage.c.
//! Copyright 1995 Martin von Loewis, 1998 David Lee Lambert, 2000 Julio César
//! Gázquez, 2002, 2003 Dmitry Timoshkov, 2003 Jon Griffiths, 2008 Colin Finck,
//! 2000, 2002, 2019 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

// An invalid lead/trail combination consumes two bytes on Windows, except
// when the second byte is NUL. ICU's streaming decoder would often consume
// only the lead and produce a different number of WCHARs. Build the native
// map once and handle the Windows character boundaries ourselves.
pub(super) fn lead_ranges(cp: u32) -> &'static [(u8, u8)] {
    match cp {
        932 | 10001 => &[(0x81, 0x9f), (0xe0, 0xfc)],
        936 | 949 | 950 => &[(0x81, 0xfe)],
        1361 => &[(0x84, 0xd3), (0xd8, 0xde), (0xe0, 0xf9)],
        10002 => &[(0x81, 0xfc)],
        10003 | 20949 => &[(0xa1, 0xac), (0xb0, 0xc8), (0xca, 0xfd)],
        10008 => &[(0xa1, 0xa9), (0xb0, 0xf7)],
        20932 => &[(0x8e, 0x8e), (0xa1, 0xfe)],
        _ => &[],
    }
}

pub(super) fn is_lead(cp: u32, byte: u8) -> bool {
    lead_ranges(cp).iter().any(|&(a, b)| (a..=b).contains(&byte))
}

pub(super) fn replacement(cp: u32) -> u16 {
    match cp {
        932 | 10001 | 20932 => 0x30fb,
        _ => u16::from(b'?'),
    }
}

pub(super) struct Page {
    cp: u32,
    decode: Box<[u16]>,
    encode: Box<[u16]>,
}

const INVALID: u16 = 0xffff;
const ENTRIES: usize = 1 << 16;

pub(super) fn page(cp: u32) -> Option<&'static Page> {
    static TABLES: [OnceLock<Option<Page>>; CODE_PAGES.len()] = [const { OnceLock::new() }; CODE_PAGES.len()];
    if lead_ranges(cp).is_empty() {
        return None;
    }
    let index = CODE_PAGES.binary_search(&cp).ok()?;
    TABLES[index].get_or_init(|| Page::load(cp)).as_ref()
}

// The Mac Japanese variants share the Shift-JIS repertoire and add Mac
// keyboard symbols and unit signs. Rows 87 and 88 also replace some NEC
// extension positions. Keep the standard inverse for duplicated kanji.
fn mac_japanese(units: &mut [u16]) {
    units[0xa0] = 0xa0;
    units[0xfd..=0xff].copy_from_slice(&[0xa9, 0x2122, 0x2026]);
    for (start, first, count) in [(0x8540, 0x2460, 20), (0x859f, 0x2160, 10), (0x85b3, 0x2170, 10)] {
        for i in 0..count {
            units[start + i] = first + i as u16;
        }
    }
    for (start, symbols) in [
        (0x8640, "㎜"),
        (0x8642, "㎝"),
        (0x8646, "㎡"),
        (0x8648, "㎞"),
        (0x864a, "㎎"),
        (0x864c, "㎏㏄"),
        (0x869b, "№㏍℡"),
        (0x86d3, "→←↑↓"),
        (0x8740, "日月火水木金土祭祝自至㈹呼㈱資名㈲学財社特監企協労"),
        (0x8791, "大小㊤㊥㊦㊧㊨医財優労印控秘㍉㌢㍍㌔"),
        (0x87a7, "㌃㌶㌘"),
        (0x87ab, "㌧㍑㍊"),
        (0x87af, "㍗㌍"),
        (0x87b2, "㌣㌦㌻㌫"),
        (0x87e5, "㍾㍽㍼㍻"),
        (0x8840, "∮∟⊿"),
    ] {
        for (index, ch) in symbols.encode_utf16().enumerate() {
            units[start + index] = ch;
        }
    }
}

// Korean Johab encodes Hangul in three five-bit fields, reserving a
// filler and gaps in each field. Hanja and symbols are a row/column
// rearrangement of KS X 1001, with archaic jamo replacing compatibility
// forms. Use the same underlying Korean table as CP949 for those rows.
fn johab() -> Option<Box<[u16]>> {
    let korean = &page(949)?.decode;
    let mut units = vec![INVALID; ENTRIES].into_boxed_slice();
    let mut private = 0xf8ec;
    for b in 0..=u8::MAX {
        if b < 0x84 {
            units[b as usize] = b as u16;
        } else if !is_lead(1361, b) {
            units[b as usize] = private;
            private += 1;
        }
    }
    const VOWELS: [usize; 21] = [3, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15, 18, 19, 20, 21, 22, 23, 26, 27, 28, 29];
    for (v, field) in VOWELS.into_iter().enumerate() {
        units[0x8401 | (field << 5)] = 0x1161 + v as u16;
    }
    for t in 0..28 {
        let trailing = t + if t < 17 { 1 } else { 2 };
        if t != 0 {
            units[0x8440 | trailing] = 0x11a7 + t as u16;
        }
        for l in 0..19 {
            let initial = 0x8000 | ((l + 2) << 10);
            units[initial | 0x41] = 0x1100 + l as u16;
            for (v, field) in VOWELS.into_iter().enumerate() {
                units[initial | (field << 5) | trailing] = 0xac00 + ((l * 21 + v) * 28 + t) as u16;
            }
        }
    }
    for lead in 0xd8..=0xf9 {
        if lead == 0xdf {
            continue;
        }
        let row = match lead {
            0xd8 => 0xc9,
            0xd9..=0xde => 0xa1 + 2 * (lead - 0xd9),
            _ => 0xca + 2 * (lead - 0xe0),
        };
        for trail in (0x31..=0x7e).chain(0x91..=0xfe) {
            let (row, cell) = match trail {
                0x31..=0x7e => (row, trail + 0x70),
                0x91..=0xa0 => (row, trail + 0x5e),
                _ if lead == 0xd8 => (0xfe, trail),
                _ => (row + 1, trail),
            };
            units[lead * 256 + trail] = korean[row * 256 + cell];
        }
    }
    units[0xdaa1..=0xdad3].fill(INVALID);
    units[0xdad4..=0xdafe].copy_from_slice(&[
        0x115f, 0x1114, 0x1115, 0x11c7, 0x11c8, 0x11cc, 0x11ce, 0x11d3, 0x11d7, 0x11d9, 0x111c, 0x11dd, 0x11df, 0x111d,
        0x111e, 0x1120, 0x1122, 0x1123, 0x1127, 0x1128, 0x112b, 0x112c, 0x112d, 0x112e, 0x112f, 0x1132, 0x1136, 0x1140,
        0x1147, 0x114c, 0x1145, 0x1146, 0x1157, 0x1158, 0x1159, 0x1184, 0x1185, 0x1188, 0x1191, 0x1192, 0x1194, 0x119e,
        0x11a1,
    ]);
    Some(units)
}

fn native_map(cp: u32) -> Option<Box<[u16]>> {
    if cp == 1361 {
        return johab();
    }
    if cp == 10001 {
        let mut units = page(932)?.decode.clone();
        mac_japanese(&mut units);
        return Some(units);
    }
    let api = icu::api()?;
    let name = icu::c_str(icu_cp_name(cp)?);
    let mut units = vec![INVALID; ENTRIES].into_boxed_slice();
    unsafe {
        let mut status = 0;
        let cnv = (api.ucnv_open)(name.as_ptr(), &mut status);
        if cnv.is_null() {
            return None;
        }
        (api.ucnv_set_to_u_callback)(
            cnv,
            api.ucnv_to_u_cb_stop,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut status,
        );
        let native_size = if cp == 20932 { 3 } else { 2 };
        if status > 0 || (api.ucnv_get_max_char_size)(cnv) != native_size {
            (api.ucnv_close)(cnv);
            return None;
        }
        let mut map = |code: u16| {
            let [lead, trail] = code.to_be_bytes();
            // Windows 20932 packs JIS X 0212 into two bytes by removing
            // SS3 and clearing the trail high bit. Restore both for ICU.
            let mut native = [0x8f, lead, trail];
            let bytes = if code < 256 {
                &native[2..]
            } else if cp == 20932 && lead >= 0xa1 && trail < 0x80 {
                native[2] |= 0x80;
                &native[..]
            } else {
                &native[1..]
            };
            let mut output = [0u16; 2];
            let mut status = 0;
            let n = (api.ucnv_to_uchars)(
                cnv,
                output.as_mut_ptr(),
                2,
                bytes.as_ptr().cast(),
                bytes.len() as i32,
                &mut status,
            );
            if n == 1 && status <= 0 {
                units[code as usize] = output[0];
            }
        };
        for byte in 0..=u8::MAX {
            if is_lead(cp, byte) {
                for trail in 1..=u8::MAX {
                    map(u16::from_be_bytes([byte, trail]));
                }
            } else {
                map(u16::from(byte));
            }
        }
        (api.ucnv_close)(cnv);
    }
    if cp == 932 {
        // Microsoft's Shift-JIS map keeps the C0 controls in place and
        // includes five single-byte mappings absent from IBM's converter.
        for b in [0x1a, 0x1c, 0x7f, 0x80] {
            units[b] = b as u16;
        }
        units[0xa0] = 0xf8f0;
        units[0xfd..=0xff].copy_from_slice(&[0xf8f1, 0xf8f2, 0xf8f3]);
    }
    match cp {
        10002 => {
            // Mac Big5 allocates its user area in byte order.
            units[0xfd..=0xff].copy_from_slice(&[0xa9, 0x2122, 0x2026]);
            units[0xa3e1] = INVALID;
            let mut user = 0xe000;
            for unit in &mut units[0x8100..] {
                if (0xe000..=0xf8ff).contains(unit) {
                    *unit = user;
                    user += 1;
                }
            }
        }
        10003 | 20949 => {
            units[0x8e] = 0x8e;
            units[0x8f] = 0x8f;
            units[0xa0] = 0xf8e6;
            units[0xad..=0xaf].copy_from_slice(&[0xf8e7, 0xf8e8, 0xf8e9]);
            units[0xc9] = 0;
            units[0xfe..=0xff].copy_from_slice(&[0xf8ea, 0xf8eb]);
            if cp == 20949 {
                units[0xa2e6] = 0x20ac;
                units[0xa2e7] = 0xae;
            } else {
                units[0xb4d3] = 0xb2d6;
            }
        }
        10008 => {
            // Mac Simplified Chinese uses the GB2312 rows without the
            // extended GBK characters or user-defined areas.
            for (code, unit) in units.iter_mut().enumerate().skip(256) {
                let trail = code as u8;
                if trail < 0xa1
                    || (0xe000..=0xf8ff).contains(unit)
                    || matches!(code, 0xa2a1..=0xa2aa | 0xa2e3 | 0xa6e0..=0xa6ff | 0xa8bb..=0xa8c4 | 0xa9f0..=0xa9ff)
                {
                    *unit = INVALID;
                }
            }
            units[0x80] = 0x80;
            for (code, unit) in units[0x81..=0xa0].iter_mut().enumerate() {
                *unit = 0xf8d8 + code as u16;
            }
            units[0xaa..=0xaf].fill(0);
            for (code, unit) in units[0xf8..=0xff].iter_mut().enumerate() {
                *unit = 0xf8f8 + code as u16;
            }
            units[0xa1a4] = 0x30fb;
            units[0xa1aa] = 0x2015;
            units[0xa1ac] = 0x2225;
        }
        20932 => {
            units[0x8f] = 0x8f;
            units[0xa0] = 0xf8f0;
            units[0xff] = 0xf8f3;
            units[0x8ee0..=0x8ee4].fill(INVALID);
            units[0xa1bd] = 0x2015;
            units[0xa1f1] = 0xa2;
            units[0xa1f2] = 0xa3;
            units[0xa237] = 0x7e;
            units[0xa2cc] = 0xac;
            for lead in [0xf300, 0xf400] {
                units[lead + 0x21..=lead + 0x7e].fill(INVALID);
            }
        }
        _ => {}
    }
    Some(units)
}

impl Page {
    fn load(cp: u32) -> Option<Self> {
        let decode = native_map(cp)?;
        let mut encode = vec![INVALID; ENTRIES].into_boxed_slice();
        for (code, &unit) in decode.iter().enumerate() {
            // The high single bytes of 20932 decode but have no inverse.
            if unit == INVALID || (cp == 20932 && (0x80..=0xff).contains(&code)) {
                continue;
            }
            let slot = &mut encode[unit as usize];
            // Prefer the IBM extension over the duplicated NEC-selected
            // IBM characters for 932. Big5 has six non-first round trips.
            let replace = match cp {
                932 => matches!(*slot, 0xed40..=0xeefc),
                10001 => {
                    matches!(*slot, 0xff | 0x8740..=0x879e | 0xed40..=0xeefc) && !matches!(*slot, 0x874b | 0x874d | 0x8750)
                }
                950 | 10002 => matches!(*slot, 0xa2a4..=0xa2a7 | 0xa2cc | 0xa2ce),
                _ => false,
            };
            if *slot == INVALID || replace {
                *slot = code as u16;
            }
        }
        Some(Self { cp, decode, encode })
    }

    pub(super) fn decode(&self, src: &[u8], strict: bool) -> Result<Vec<u16>, u32> {
        let mut result = Vec::with_capacity(src.len());
        let mut pos = 0;
        while pos < src.len() {
            let first = src[pos];
            pos += 1;
            let lead = is_lead(self.cp, first);
            let code = if lead && pos < src.len() && src[pos] != 0 {
                pos += 1;
                u16::from_be_bytes([first, src[pos - 1]])
            } else {
                u16::from(first)
            };
            let unit = self.decode[code as usize];
            // Native MB_ERR_INVALID_CHARS rejects single-byte private
            // mappings but permits DBCS user-defined character pairs.
            if strict && (unit == INVALID || (!lead && (0xe000..=0xf8ff).contains(&unit))) {
                return Err(err::ERROR_NO_UNICODE_TRANSLATION);
            }
            result.push(if unit == INVALID { replacement(self.cp) } else { unit });
        }
        Ok(result)
    }

    pub(super) fn lookup(&self, unit: u16) -> Option<u16> {
        let code = self.encode[unit as usize];
        (code != INVALID).then_some(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn dbcs_strict_single_bytes_and_partial_sequences() {
        unsafe {
            for (cp, invalid, expected) in [
                (932, 0xfe, 0xf8f2),
                (936, 0xff, 0xf8f5),
                (949, 0xff, 0xf8f7),
                (950, 0xff, 0xf8f8),
            ] {
                let input = [invalid, 0];
                set_err(0xdeadbeef);
                assert_eq!(MultiByteToWideChar(cp, 8, input.as_ptr(), -1, null_mut(), 0), 0);
                assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
                assert_eq!(mb_to_wide(cp, 0, &input).unwrap(), [expected, 0]);
                assert_eq!(mb_to_wide(cp, 0, &[0x81, 0x20, 0x78]).unwrap(), [replacement(cp), 0x78]);
                assert_eq!(mb_to_wide(cp, 0, &[0x81, 0, 0x78]).unwrap(), [replacement(cp), 0, 0x78]);
                assert_eq!(mb_to_wide(cp, 8, &[0x81, 0]), Err(err::ERROR_NO_UNICODE_TRANSLATION));
            }
            assert_eq!(
                mb_to_wide(932, 8, &[0x1a, 0x1c, 0x7f, 0x80, 0x81, 0x45]).unwrap(),
                [0x1a, 0x1c, 0x7f, 0x80, 0x30fb]
            );
            assert_eq!(mb_to_wide(932, 8, &[0xf0, 0x40]).unwrap(), [0xe000]);
            assert_eq!(
                wide_to_mb(932, 0x400, &[0x7e8a, 0x2160], None).unwrap().0,
                [0xfa, 0x5c, 0x87, 0x54]
            );
            assert_eq!(
                wide_to_mb(950, 0x400, &[0x2550, 0x5345], None).unwrap().0,
                [0xf9, 0xf9, 0xa4, 0xca]
            );
        }
    }

    #[test]
    fn korean_mac_and_packed_euc_use_windows_widths_and_inverses() {
        unsafe {
            for (cp, input, expected, inverse) in [
                (1361, 0x8442u16, 0x11a8, 0x8442u16),
                (1361, 0x8841, 0x1100, 0x8841),
                (1361, 0x8861, 0xac00, 0x8861),
                (1361, 0xd3bd, 0xd7a3, 0xd3bd),
                (1361, 0xdad4, 0x115f, 0xdad4),
                (1361, 0xe031, 0x4f3d, 0xe031),
                (10001, 0x8540, 0x2460, 0x8540),
                (10001, 0x8740, 0x65e5, 0x93fa),
                (10002, 0xfcfe, 0xf70e, 0xfcfe),
                (10003, 0xb4d3, 0xb2d6, 0xb4d3),
                (10008, 0xa1ac, 0x2225, 0xa1ac),
                (20932, 0x8ea1, 0xff61, 0x8ea1),
                (20932, 0xa4a2, 0x3042, 0xa4a2),
                (20932, 0xb021, 0x4e02, 0xb021),
                (20949, 0xa2e6, 0x20ac, 0xa2e6),
                (20949, 0xb4d3, 0xb2d2, 0xb4d3),
            ] {
                assert_eq!(IsDBCSLeadByteEx(cp, (input >> 8) as u8), TRUE);
                assert_eq!(mb_to_wide(cp, 8, &input.to_be_bytes()).unwrap(), [expected], "CP {cp}");
                let output = wide_to_mb(cp, 0x400, &[expected], None).unwrap();
                assert_eq!(output, (inverse.to_be_bytes().to_vec(), false), "CP {cp}");
            }
            let mut info = [0u8; 284];
            assert_eq!(GetCPInfoExA(20932, 0, info.as_mut_ptr()), TRUE);
            assert_eq!(&info[..4], &[2, 0, 0, 0]);
            assert_eq!(&info[6..12], &[0x8e, 0x8e, 0xa1, 0xfe, 0, 0]);
            assert_eq!(&info[18..20], &0x30fbu16.to_le_bytes());
            assert_eq!(&info[24..31], b"EUC-JP\0");
            assert_eq!(mb_to_wide(20932, 8, &[0x8f]).unwrap(), [0x8f]);
            assert_eq!(wide_to_mb(20932, 0x400, &[0x8f], None).unwrap(), (vec![b'?'], true));
        }
    }

    #[test]
    fn dbcs_writes_only_complete_pairs_and_tracks_consumed_defaults() {
        let input = [0x7bb8u16, 0x3d, 0xc813, 0xac00, 0xb77d, 0];
        let default = [0xa3u8, 0xbf, 0];
        let mut bytes = [b'x'; 12];
        let mut used_storage = [0xccu8; 6];
        unsafe {
            let used = used_storage.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(
                WideCharToMultiByte(936, 0, input.as_ptr(), -1, null_mut(), 0, default.as_ptr(), used),
                10
            );
            assert_eq!(used.read_unaligned(), TRUE);
            assert_eq!(
                WideCharToMultiByte(936, 0, input.as_ptr(), -1, bytes.as_mut_ptr(), 1, default.as_ptr(), used),
                0
            );
            assert_eq!(used.read_unaligned(), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(bytes[0], b'x');
            assert_eq!(
                WideCharToMultiByte(936, 0, input.as_ptr(), -1, bytes.as_mut_ptr(), 2, default.as_ptr(), used),
                0
            );
            assert_eq!(used.read_unaligned(), FALSE);
            assert_eq!(&bytes[..3], &[0xf3, 0xe7, b'x']);
            assert_eq!(
                WideCharToMultiByte(936, 0x200, input.as_ptr(), -1, bytes.as_mut_ptr(), 10, default.as_ptr(), used),
                10
            );
            assert_eq!(bytes, [0xf3, 0xe7, 0x3d, 0xa3, 0xbf, 0xa3, 0xbf, 0xa3, 0xbf, 0, b'x', b'x']);
            assert_eq!(used.read_unaligned(), TRUE);
            assert_eq!((used_storage[0], used_storage[5]), (0xcc, 0xcc));
            assert_eq!(
                WideCharToMultiByte(1252, 0, input.as_ptr().add(1), -1, bytes.as_mut_ptr(), 1, null(), used),
                0
            );
            assert_eq!(used.read_unaligned(), FALSE);
        }
    }
}
