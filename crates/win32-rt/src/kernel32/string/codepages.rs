//! Windows code-page conversion, adapted from Wine 12.0-rc2
//! dlls/kernelbase/locale.c and tools/make_unicode. Copyright 1995 Martin
//! von Loewis, 1998 David Lee Lambert, 2000 Julio César Gázquez, 2003 Jon
//! Griffiths, 2005 Dmitry Timoshkov, 2000, 2002, 2019 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Build each single-byte map from its system ICU converter on first use.
//! Windows has a few mappings that differ from IBM and ISO standards,
//! especially in positions where it preserves an unassigned input byte as
//! a private-use WCHAR. Derive the inverse from this same corrected table.

use super::*;

pub(super) struct SingleByte {
    decode: [u16; 256],
    encode: Vec<(u16, u8)>,
}

pub(super) fn default_byte(cp: u32) -> u8 {
    if matches!(cp, 37 | 500 | 875 | 1026) {
        0x6f
    } else {
        b'?'
    }
}

fn multibyte(cp: u32) -> bool {
    matches!(cp, CP_UTF7 | CP_UTF8) || !dbcs::lead_ranges(cp).is_empty()
}

pub(super) fn single_byte(cp: u32) -> Option<&'static SingleByte> {
    static MAPS: [OnceLock<Option<SingleByte>>; CODE_PAGES.len()] = [const { OnceLock::new() }; CODE_PAGES.len()];
    if multibyte(cp) {
        return None;
    }
    let index = CODE_PAGES.binary_search(&cp).ok()?;
    MAPS[index].get_or_init(|| SingleByte::load(cp)).as_ref()
}

pub(super) fn installed(cp: u32) -> bool {
    if matches!(cp, CP_UTF7 | CP_UTF8) {
        return true;
    }
    if !multibyte(cp) {
        return single_byte(cp).is_some();
    }
    static AVAILABLE: [OnceLock<bool>; CODE_PAGES.len()] = [const { OnceLock::new() }; CODE_PAGES.len()];
    let Ok(index) = CODE_PAGES.binary_search(&cp) else {
        return false;
    };
    *AVAILABLE[index].get_or_init(|| {
        let Some((api, name)) = icu::api().zip(icu_cp_name(cp)) else {
            return false;
        };
        unsafe {
            let mut status = 0;
            let cnv = (api.ucnv_open)(icu::c_str(name).as_ptr(), &mut status);
            if !cnv.is_null() {
                (api.ucnv_close)(cnv);
            }
            !cnv.is_null() && status <= 0
        }
    })
}

impl SingleByte {
    fn load(cp: u32) -> Option<Self> {
        let api = icu::api()?;
        let name = icu::c_str(icu_cp_name(cp)?);
        let bytes = std::array::from_fn::<u8, 256, _>(|i| i as u8);
        let mut units = [0u16; 256];
        unsafe {
            let mut status = 0;
            let cnv = (api.ucnv_open)(name.as_ptr(), &mut status);
            if cnv.is_null() {
                return None;
            }
            if status > 0 || (api.ucnv_get_max_char_size)(cnv) != 1 {
                (api.ucnv_close)(cnv);
                return None;
            }
            status = 0;
            let count = (api.ucnv_to_uchars)(cnv, units.as_mut_ptr(), 256, bytes.as_ptr().cast(), 256, &mut status);
            (api.ucnv_close)(cnv);
            if count != 256 || status > 0 {
                return None;
            }
        }
        correct(cp, &mut units);
        let mut encode: Vec<_> = units.into_iter().zip(bytes).collect();
        // Mac Thai prefers standard tone marks to the alternate display
        // forms at 0x83..0x9c. Other duplicate mappings prefer the low byte.
        encode.sort_unstable_by_key(|&(unit, byte)| (unit, cp == 10021 && (0x83..=0x9c).contains(&byte), byte));
        // CP20127 masks the high bit, so use the lower byte on output.
        encode.dedup_by_key(|(unit, _)| *unit);
        Some(Self { decode: units, encode })
    }

    pub(super) fn decode(&self, src: &[u8], strict: bool) -> Result<Vec<u16>, u32> {
        let mut result = Vec::with_capacity(src.len());
        for &byte in src {
            let unit = self.decode[byte as usize];
            if strict && (0xe000..=0xf8ff).contains(&unit) {
                return Err(err::ERROR_NO_UNICODE_TRANSLATION);
            }
            result.push(unit);
        }
        Ok(result)
    }

    fn lookup(&self, value: u16) -> Option<u8> {
        if value < 128 && self.decode[value as usize] == value {
            Some(value as u8)
        } else {
            self.encode
                .binary_search_by_key(&value, |&(unit, _)| unit)
                .ok()
                .map(|index| self.encode[index].1)
        }
    }
}

// Sparse differences verified against Wine 12's c_*.nls tables. The
// private-use runs retain byte identity in lossless conversions.
fn correct(cp: u32, units: &mut [u16; 256]) {
    if matches!(cp, 437 | 720 | 737 | 775 | 850..=869) {
        for b in [0x1a, 0x1c, 0x7f] {
            units[b] = b as u16;
        }
    }
    fn private(units: &mut [u16], start: u16, indices: &[usize]) {
        for (i, &b) in indices.iter().enumerate() {
            units[b] = start + i as u16;
        }
    }
    match cp {
        437 | 860..=863 | 865 => units[0xe6] = 0xb5,
        708 => {
            // ASMO 708 retains the ISO 8859-6 Arabic letters but replaces
            // its unused cells and most C1 controls with DOS graphics.
            for (start, glyphs) in [
                (0x80, "│┤éâ╡à╢çêëèïî╖╕╣║╗╝ô╜╛ûù┐└"),
                (0xa1, "┴┬├"),
                (0xa5, "─┼╞╟╚╔╩"),
                (0xad, "╦«»░▒▓╠═╬╧╨╤╥╙"),
                (0xbc, "╘╒╓"),
                (0xc0, "╫"),
                (0xdb, "█▄▌▐▀"),
                (0xf9, "╪┘┌µ£■"),
            ] {
                for (index, unit) in glyphs.encode_utf16().enumerate() {
                    units[start + index] = unit;
                }
            }
            private(units, 0xf8c1, &[0xa0, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8]);
            units[0xff] = 0xa0;
        }
        10004 => {
            units[0x80..=0x9f].copy_from_slice(&[
                0xc4, 0xa0, 0xc7, 0xc9, 0xd1, 0xd6, 0xdc, 0xe1, 0xe0, 0xe2, 0xe4, 0x06ba, 0xab, 0xe7, 0xe9, 0xe8, 0xea,
                0xeb, 0xed, 0x2026, 0xee, 0xef, 0xf1, 0xf3, 0xbb, 0xf4, 0xf6, 0xf7, 0xfa, 0xf9, 0xfb, 0xfc,
            ]);
            private(
                units,
                0xf827,
                &[
                    0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xad, 0xae, 0xaf, 0xba, 0xbc, 0xbd,
                    0xbe, 0xdb, 0xdc, 0xdd, 0xde, 0xdf, 0xfb, 0xfc, 0xfd,
                ],
            );
            units[0xa5] = 0x066a;
            for i in 0..10 {
                units[0xb0 + i] = 0x0660 + i as u16;
            }
            units[0xc0] = 0x066d;
            units[0xf3..=0xfa].copy_from_slice(&[0x067e, 0x0679, 0x0686, 0x06d5, 0x06a4, 0x06af, 0x0688, 0x0691]);
            units[0xfe..=0xff].copy_from_slice(&[0x0698, 0x06d2]);
        }
        10005 => {
            let mut next = 0xf7fc;
            for b in (0xa0..=0xc8).chain(0xd6..=0xd7).chain(0xfb..=0xff) {
                units[b] = match b {
                    0xa4 => 0xa4,
                    0xa6 => 0x20aa,
                    0xc1 => 0x201e,
                    0xc5 => 0x05bd,
                    0xc6 => 0x05bc,
                    _ => {
                        next += 1;
                        next - 1
                    }
                };
            }
            units[0xcb..=0xcf].copy_from_slice(&[0x05b8, 0x05b7, 0x05b5, 0x05b6, 0x05b4]);
            units[0xd8..=0xdf].copy_from_slice(&[0x05be, 0x05b0, 0x05b2, 0x05b1, 0x05bb, 0x05c1, 0x05b8, 0x05b3]);
            for i in 0..27 {
                units[0xe0 + i] = 0x05d0 + i as u16;
            }
        }
        10010 | 10079 | 10082 => {
            // Romanian, Icelandic and Croatian inherit the Mac Roman map.
            units[0xbd] = 0x2126;
            units[0xdb] = 0xa4;
            if cp == 10010 {
                units[0xae..=0xaf].copy_from_slice(&[0x0102, 0x015e]);
                units[0xbe..=0xbf].copy_from_slice(&[0x0103, 0x015f]);
                units[0xde..=0xdf].copy_from_slice(&[0x0162, 0x0163]);
            } else if cp == 10079 {
                units[0xa0] = 0xdd;
                units[0xdc..=0xe0].copy_from_slice(&[0xd0, 0xf0, 0xde, 0xfe, 0xfd]);
            } else {
                for (b, unit) in [
                    (0xa9, 0x0160),
                    (0xae, 0x017d),
                    (0xb4, 0x2206),
                    (0xb9, 0x0161),
                    (0xbe, 0x017e),
                    (0xc6, 0x0106),
                    (0xc8, 0x010c),
                    (0xd0, 0x0110),
                    (0xd8, 0xf8ff),
                    (0xd9, 0xa9),
                    (0xde, 0xc6),
                    (0xdf, 0xbb),
                    (0xe0, 0x2013),
                    (0xe6, 0x0107),
                    (0xe8, 0x010d),
                    (0xf0, 0x0111),
                    (0xf9, 0x03c0),
                    (0xfa, 0xcb),
                    (0xfd, 0xca),
                    (0xfe, 0xe6),
                ] {
                    units[b] = unit;
                }
            }
        }
        10021 => {
            units[0x7f..=0x9f].copy_from_slice(&[
                0, 0xab, 0xbb, 0x2026, 0x0e48, 0x0e49, 0x0e4a, 0x0e4b, 0x0e4c, 0x0e48, 0x0e49, 0x0e4a, 0x0e4b, 0x0e4c,
                0x201c, 0x201d, 0x0e4d, 0, 0x2022, 0x0e31, 0x0e47, 0x0e34, 0x0e35, 0x0e36, 0x0e37, 0x0e48, 0x0e49, 0x0e4a,
                0x0e4b, 0x0e4c, 0x2018, 0x2019, 0,
            ]);
            units[0xdb..=0xde].copy_from_slice(&[0xfeff, 0x200b, 0x2013, 0x2014]);
            units[0xee] = 0x2122;
            units[0xfa..=0xff].copy_from_slice(&[0xae, 0xa9, 0, 0, 0, 0]);
        }
        720 | 869 => {
            for b in 0x80..=0x9f {
                if units[b] == 0xfffd {
                    units[b] = b as u16;
                }
            }
            if cp == 869 {
                units[0x88] = 0x00b7;
                units[0xef] = 0x0384;
            }
        }
        852 => units[0xaa] = 0x00ac,
        857 => private(units, 0xf8bb, &[0xd5, 0xe7, 0xf2]),
        864 => {
            for b in [0x9b, 0x9c, 0x9f] {
                units[b] = b as u16;
            }
            units[0xd7] = 0xfec1;
            units[0xd8] = 0xfec5;
            units[0xf1] = 0x0651;
            private(units, 0xf8be, &[0xa6, 0xa7, 0xff]);
        }
        875 => {
            for b in [0xdc, 0xe1, 0xec, 0xed, 0xfc, 0xfd] {
                units[b] = 0x001a;
            }
        }
        1026 => units[0x9a] = 0x00aa,
        1253 => private(units, 0xf8f9, &[0xaa, 0xd2, 0xff]),
        1255 => {
            units[0xca] = 0x05ba;
            private(units, 0xf88d, &[0xd9, 0xda, 0xdb, 0xdc, 0xdd, 0xde, 0xdf, 0xfb, 0xfc, 0xff]);
        }
        1257 => private(units, 0xf8fc, &[0xa1, 0xa5]),
        10000 | 10081 => units[0xbd] = 0x2126,
        10006 => {
            units[0x9c] = 0xad;
            units[0xaf] = 0x0387;
            units[0xff] = 0xf8a0;
        }
        10007 => {
            units[0xa2] = 0x00a2;
            units[0xb6] = 0x2202;
            units[0xff] = 0x00a4;
        }
        10017 => units[0xff] = 0x00a4,
        20127 => {
            for (i, unit) in units.iter_mut().enumerate() {
                *unit = (i & 0x7f) as u16;
            }
        }
        21866 => {
            units[0xae] = 0x045e;
            units[0xbe] = 0x040e;
        }
        28593 => private(units, 0xf7f5, &[0xa5, 0xae, 0xbe, 0xc3, 0xd0, 0xe3, 0xf0]),
        28596 => {
            let mut next = 0xf7c8;
            for unit in units.iter_mut() {
                if *unit == 0xfffd {
                    *unit = next;
                    next += 1;
                }
            }
        }
        28597 => {
            units[0xa1] = 0x02bd;
            units[0xa2] = 0x02bc;
            private(units, 0xf7c2, &[0xa4, 0xa5, 0xaa, 0xae, 0xd2, 0xff]);
        }
        28598 => {
            units[0xaf] = 0x203e;
            let mut next = 0xf79c;
            for (index, unit) in units.iter_mut().enumerate() {
                if *unit == 0xfffd || matches!(index, 0xfd | 0xfe) {
                    *unit = next;
                    next += 1;
                }
            }
        }
        _ => {}
    }
}

const MB_COMPOSITE: u32 = 2;
const MB_USEGLYPHCHARS: u32 = 4;
const WC_DISCARDNS: u32 = 0x10;
const WC_DEFAULTCHAR: u32 = 0x40;
const WC_COMPOSITECHECK: u32 = 0x0200;
const WC_NO_BEST_FIT_CHARS: u32 = 0x0400;

// DOS glyph tables differ from the text maps only in C0 and DEL. CP864
// replaces DEL alone. Pages without an alternate map ignore the flag.
fn glyphs(cp: u32, units: &mut [u16]) {
    if !matches!(cp, 437 | 720 | 737 | 775 | 850..=869 | 874) {
        return;
    }
    const C0: [u16; 32] = [
        0, 0x263a, 0x263b, 0x2665, 0x2666, 0x2663, 0x2660, 0x2022, 0x25d8, 0x25cb, 0x25d9, 0x2642, 0x2640, 0x266a, 0x266b,
        0x263c, 0x25ba, 0x25c4, 0x2195, 0x203c, 0x00b6, 0x00a7, 0x25ac, 0x21a8, 0x2191, 0x2193, 0x2192, 0x2190, 0x221f,
        0x2194, 0x25b2, 0x25bc,
    ];
    for unit in units {
        if *unit == 0x7f {
            *unit = 0x2302;
        } else if *unit < 32 && cp != 864 {
            *unit = C0[*unit as usize];
        }
    }
}

fn nfd() -> Result<(&'static icu::IcuNls, *const c_void), u32> {
    let api = icu::api().ok_or(err::ERROR_NOT_SUPPORTED)?;
    let mut status = 0;
    let handle = unsafe { (api.unorm2_get_nfd_instance)(&mut status) };
    if handle.is_null() || status > 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok((api, handle))
}

// Decompose each Windows input character separately. Normalizing the
// entire string would reorder adjacent combining marks and could leave a
// partial decomposition in a short output buffer.
pub(super) fn decode(cp: u32, flags: u32, src: &[u8], limit: usize) -> Result<(Vec<u16>, bool), u32> {
    let mut units = decode_cp_to_utf16_strict(cp, src, flags & MB_ERR_INVALID_CHARS != 0)?;
    if flags & MB_USEGLYPHCHARS != 0 {
        glyphs(cp, &mut units);
    }
    if flags & MB_COMPOSITE == 0 {
        return Ok((units, true));
    }
    let (api, handle) = nfd()?;
    let decompose = api.decomposition.ok_or(err::ERROR_NOT_SUPPORTED)?;
    let mut result = Vec::with_capacity(units.len().min(limit));
    let mut buf = [0; 16];
    for unit in units {
        let mut status = 0;
        // KernelBase uses the explicit NFC decomposition and composition
        // tables only. Hangul syllables are algorithmic, absent from both.
        let n = if (0xac00..=0xd7a3).contains(&unit) {
            -1
        } else {
            unsafe { decompose(handle, i32::from(unit), buf.as_mut_ptr(), buf.len() as i32, &mut status) }
        };
        if status > 0 {
            return Err(err::ERROR_NO_UNICODE_TRANSLATION);
        }
        let seq = if n < 0 {
            std::slice::from_ref(&unit)
        } else {
            &buf[..n as usize]
        };
        if seq.len() > limit - result.len() {
            return Ok((result, false));
        }
        result.extend_from_slice(seq);
    }
    Ok((result, true))
}

enum Map {
    Single(&'static SingleByte),
    Double(&'static dbcs::Page),
}

impl Map {
    fn for_page(cp: u32) -> Result<Self, u32> {
        single_byte(cp)
            .map(Self::Single)
            .or_else(|| dbcs::page(cp).map(Self::Double))
            .ok_or(err::ERROR_INVALID_PARAMETER)
    }

    fn lookup(&self, unit: u16) -> Option<u16> {
        match self {
            Self::Single(page) => page.lookup(unit).map(u16::from),
            Self::Double(page) => page.lookup(unit),
        }
    }

    fn aliases(&self, cp: u32) -> &'static [(u16, u16)] {
        type Aliases = Box<[(u16, u16)]>;
        static FITS: [OnceLock<Aliases>; CODE_PAGES.len()] = [const { OnceLock::new() }; CODE_PAGES.len()];
        let Ok(index) = CODE_PAGES.binary_search(&cp) else {
            return &[];
        };
        FITS[index].get_or_init(|| {
            let mut result = Vec::new();
            let mut add = |source, target| {
                if self.lookup(source).is_some() {
                    return;
                }
                // Mac Japanese uses the single-byte ellipsis as the best
                // fit for U+00ff. The ordinary inverse of U+2026 is 8163.
                if cp == 10001 && source == 0x00ff {
                    result.push((source, 0xff));
                } else if let Some(code) = self.lookup(target) {
                    result.push((source, code));
                }
            };
            for &(pages, first, last, base) in bestfit::LINEAR {
                if pages.contains(&cp) {
                    for source in first..=last {
                        add(source, base + (source - first));
                    }
                }
            }
            for &(pages, first, targets) in bestfit::SPANS {
                if pages.contains(&cp) {
                    for (i, &target) in targets.iter().enumerate() {
                        add(first + i as u16, target);
                    }
                }
            }
            for &(pages, pairs) in bestfit::PAIRS {
                if pages.contains(&cp) {
                    for &(source, target) in pairs {
                        add(source, target);
                    }
                }
            }
            result.sort_unstable();
            result.into_boxed_slice()
        })
    }
}

// Internal Rust callers request one replacement per Unicode scalar. The
// Win32 API below instead visits each WCHAR in its counted input.
pub(super) fn encode_scalars(cp: u32, src: &[u16], default: Option<u8>) -> Result<(Vec<u8>, bool), u32> {
    let page = Map::for_page(cp)?;
    let default = default.unwrap_or_else(|| default_byte(cp));
    let mut bytes = Vec::with_capacity(src.len());
    let mut used = false;
    for scalar in char::decode_utf16(src.iter().copied()) {
        let unit = scalar.ok().and_then(|ch| u16::try_from(ch as u32).ok());
        let value = unit.and_then(|unit| page.lookup(unit)).unwrap_or_else(|| {
            used = true;
            u16::from(default)
        });
        if value > 0xff {
            bytes.push((value >> 8) as u8);
        }
        bytes.push(value as u8);
    }
    Ok((bytes, used))
}

pub(super) struct Encoded {
    pub bytes: Vec<u8>,
    pub used: bool,
    pub complete: bool,
}

pub(super) fn encode(cp: u32, flags: u32, src: &[u16], default: u16, limit: usize) -> Result<Encoded, u32> {
    let map = Map::for_page(cp)?;
    let mut cached = None;
    let mut lookup = |unit| {
        let direct = map.lookup(unit);
        if direct.is_some() || flags & WC_NO_BEST_FIT_CHARS != 0 {
            return direct;
        }
        let aliases = *cached.get_or_insert_with(|| map.aliases(cp));
        aliases
            .binary_search_by_key(&unit, |entry| entry.0)
            .ok()
            .map(|i| aliases[i].1)
    };
    let composition = if flags & WC_COMPOSITECHECK != 0 && src.len() >= 2 {
        let (api, nfd) = nfd()?;
        Some((api.compose_pair.ok_or(err::ERROR_NOT_SUPPORTED)?, nfd))
    } else {
        None
    };
    let mut bytes = Vec::with_capacity(src.len().min(limit));
    let mut used = false;
    let mut pos = 0;
    while pos < src.len() && bytes.len() < limit {
        let unit = src[pos];
        let mut consumed = 1;
        let mut code = lookup(unit);
        if let Some((compose, handle)) = composition.filter(|_| pos + 1 < src.len()) {
            let composed = unsafe { compose(handle, unit.into(), src[pos + 1].into()) };
            if let Some(composed) = u16::try_from(composed).ok().filter(|u| !(0xac00..=0xd7a3).contains(u)) {
                if let Some(mapped) = lookup(composed) {
                    code = Some(mapped);
                    consumed = 2;
                } else if flags & WC_DEFAULTCHAR != 0 {
                    code = None;
                    consumed = 2;
                } else if flags & WC_DISCARDNS != 0 {
                    consumed = 2;
                }
                // WC_SEPCHARS is the default when composition fails.
            }
        }
        let value = code.unwrap_or_else(|| {
            used = true;
            default
        });
        if value > 0xff {
            if limit - bytes.len() < 2 {
                break;
            }
            bytes.push((value >> 8) as u8);
        }
        bytes.push(value as u8);
        pos += consumed;
    }
    Ok(Encoded {
        bytes,
        used,
        complete: pos == src.len(),
    })
}

pub(super) unsafe fn write(
    cp: u32,
    flags: u32,
    src: &[u16],
    dst: LPSTR,
    cap: usize,
    default: LPCSTR,
    used: *mut BOOL,
) -> i32 {
    let default = if default.is_null() {
        u16::from(default_byte(cp))
    } else {
        let first = default.read();
        if dbcs::is_lead(cp, first) && default.add(1).read() != 0 {
            u16::from_be_bytes([first, default.add(1).read()])
        } else {
            u16::from(first)
        }
    };
    let limit = if cap == 0 { usize::MAX } else { cap };
    let encoded = match encode(cp, flags, src, default, limit) {
        Ok(out) => out,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    if !used.is_null() {
        used.write_unaligned(encoded.used as BOOL);
    }
    if cap != 0 {
        std::ptr::copy_nonoverlapping(encoded.bytes.as_ptr(), dst, encoded.bytes.len());
    }
    if !encoded.complete {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    encoded.bytes.len() as i32
}

pub(super) unsafe fn encode_symbol(
    flags: u32,
    src: LPCWSTR,
    count: usize,
    dst: LPSTR,
    cap: usize,
    default_char: LPCSTR,
    used: *mut BOOL,
) -> i32 {
    if flags != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    if !default_char.is_null() || !used.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if cap == 0 {
        return count as i32;
    }
    for i in 0..cap.min(count) {
        let unit = src.add(i).read_unaligned();
        if !(unit < 0x20 || (0xf020..=0xf0ff).contains(&unit)) {
            set_err(err::ERROR_NO_UNICODE_TRANSLATION);
            return 0;
        }
        dst.add(i).write(unit as u8);
    }
    if count > cap {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    count as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn code_page_selectors_use_system_and_thread_locales() {
        struct Restore(u32);
        impl Drop for Restore {
            fn drop(&mut self) {
                THREAD_LOCALE.with(|slot| slot.set(self.0));
            }
        }
        unsafe {
            let _restore = Restore(GetThreadLocale());
            assert_eq!(SetThreadLocale(0x411), TRUE);
            let mut raw = [0xcdu8; 546];
            let info = raw.as_mut_ptr().add(1);
            for (selector, code, max_size, replacement) in [
                (CP_THREAD_ACP, 932, 2, 0x30fb),
                (CP_ACP, ACP, 4, 0xfffd),
                (CP_OEMCP, ACP, 4, 0xfffd),
                (CP_MACCP, 10000, 1, 63),
                (CP_UTF7, CP_UTF7, 5, 0xfffd),
            ] {
                assert_eq!(GetCPInfoExW(selector, 0, info), TRUE);
                assert_eq!(info.cast::<u32>().read_unaligned(), max_size);
                assert_eq!(info.add(18).cast::<u16>().read_unaligned(), replacement);
                assert_eq!(info.add(20).cast::<u32>().read_unaligned(), code);
                assert_eq!(from_wide(info.add(24).cast()), code_page_label(code));
                assert_eq!(IsValidCodePage(code), TRUE);
                assert_eq!((raw[0], raw[545]), (0xcd, 0xcd));
            }
            assert_eq!(IsDBCSLeadByteEx(CP_THREAD_ACP, 0x81), TRUE);
            assert_eq!(IsDBCSLeadByteEx(CP_ACP, 0x81), FALSE);
            assert_eq!(SetThreadLocale(0x439), TRUE); // Hindi, no legacy ANSI code page
            assert_eq!(GetCPInfoExA(CP_THREAD_ACP, 0, info), TRUE);
            assert_eq!(info.add(20).cast::<u32>().read_unaligned(), ACP);
            assert_eq!(GetCPInfoExA(CP_UTF7, 0, info), TRUE);
            assert_eq!(from_ansi(info.add(24)), "65000 (UTF-7)");
            for cp in [CP_ACP, CP_OEMCP, CP_MACCP, CP_THREAD_ACP, CP_SYMBOL, 1200, 1201, u32::MAX] {
                assert_eq!(IsValidCodePage(cp), FALSE, "CP {cp}");
            }
            raw.fill(0xcd);
            assert_eq!(GetCPInfo(37, info), TRUE);
            assert_eq!(raw[5], 0x6f); // EBCDIC question mark
            assert_eq!(raw[19], 0xcd); // CPINFO tail padding
        }
    }

    #[test]
    fn single_byte_maps_round_trip_and_validate_windows_private_bytes() {
        let bytes = std::array::from_fn::<u8, 256, _>(|i| i as u8);
        assert!(CODE_PAGES.windows(2).all(|pair| pair[0] < pair[1]));
        for &cp in CODE_PAGES {
            if multibyte(cp) {
                continue;
            }
            let page = single_byte(cp).unwrap_or_else(|| panic!("missing converter for CP {cp}"));
            let units = page.decode(&bytes, false).unwrap();
            let (encoded, used) = encode_scalars(cp, &units, None).unwrap();
            assert!(!used);
            assert_eq!(page.decode(&encoded, false).unwrap(), units, "CP {cp}");
            // These pages contain duplicate byte mappings. The inverse
            // selects the canonical byte for each WCHAR.
            if !matches!(cp, 20127 | 875 | 10005 | 10021) {
                assert_eq!(encoded, bytes, "CP {cp}");
            }
        }
        unsafe {
            for (cp, byte, expected) in [
                (37, 0x6f, 0x003f),
                (437, 0xe6, 0x00b5),
                (708, 0x80, 0x2502),
                (10004, 0xb3, 0x0663),
                (10005, 0xe1, 0x05d1),
                (10010, 0xae, 0x0102),
                (10021, 0xe8, 0x0e48),
                (10079, 0xdd, 0xf0),
                (10082, 0xc8, 0x010c),
                (1252, 0x90, 0x0090),
                (1255, 0xca, 0x05ba),
                (10000, 0xbd, 0x2126),
                (10007, 0xa2, 0x00a2),
                (10017, 0xa2, 0x0490),
                (20866, 0xe1, 0x0410),
                (21866, 0xae, 0x045e),
            ] {
                assert_eq!(mb_to_wide(cp, MB_ERR_INVALID_CHARS, &[byte]).unwrap(), [expected], "CP {cp}");
                assert_eq!(wide_to_mb(cp, 0, &[expected], None).unwrap(), (vec![byte], false));
            }
            for (cp, byte, preserved) in [
                (874, 0xdd, 0xf8c3),
                (1253, 0xaa, 0xf8f9),
                (1255, 0xff, 0xf896),
                (1257, 0xa5, 0xf8fd),
            ] {
                let mut out = 0xaaaa;
                assert_eq!(MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, &byte, 1, &mut out, 1), 0);
                assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
                assert_eq!(out, 0xaaaa);
                assert_eq!(MultiByteToWideChar(cp, 0, &byte, 1, &mut out, 1), 1);
                assert_eq!(out, preserved, "CP {cp}");
            }
            assert_eq!(wide_to_mb(37, 0, &[0x2603], None).unwrap(), (vec![0x6f], true));
        }
    }

    #[test]
    fn legacy_code_pages_distinguish_direct_mappings_best_fit_and_substitution() {
        let mut checked = 0;
        let mut aliases = 0;
        unsafe {
            for &cp in CODE_PAGES {
                if matches!(cp, CP_UTF7 | CP_UTF8) {
                    continue;
                }
                checked += 1;
                let map = Map::for_page(cp).unwrap();
                let fits = map.aliases(cp);
                assert!(fits.windows(2).all(|pair| pair[0].0 < pair[1].0));
                for &(source, code) in fits {
                    aliases += 1;
                    assert!(map.lookup(source).is_none());
                    let encoded = code.to_be_bytes();
                    let expected = if code > 255 { &encoded[..] } else { &encoded[1..] };
                    let mut bytes = [0xcc; 3];
                    let mut used = -1;
                    let n = WideCharToMultiByte(cp, 0, &source, 1, bytes.as_mut_ptr(), 2, null(), &mut used);
                    assert_eq!(n as usize, expected.len(), "CP {cp}, source {source:04x}");
                    assert_eq!(&bytes[..n as usize], expected);
                    assert_eq!(bytes[2], 0xcc);
                    assert_eq!(used, FALSE);
                    let n =
                        WideCharToMultiByte(cp, WC_NO_BEST_FIT_CHARS, &source, 1, bytes.as_mut_ptr(), 2, null(), &mut used);
                    assert_eq!(n, 1);
                    assert_eq!(bytes[0], default_byte(cp));
                    assert_eq!(used, TRUE);
                }
                for flags in [0, WC_NO_BEST_FIT_CHARS] {
                    let direct = wide_to_mb(cp, flags, &[0x3f], None).unwrap();
                    assert_eq!(direct, (vec![default_byte(cp)], false));
                    let unmappable = wide_to_mb(cp, flags, &[0xffff], Some(b'!')).unwrap();
                    assert_eq!(unmappable, (vec![b'!'], true));
                }
            }
            assert_eq!((checked, aliases), (68, 16288));
            for (cp, source, expected) in [
                (37, 0xff21, &b"\xc1"[..]),
                (720, 0xfe8e, b"\x9f"),
                (932, 0x00a5, b"\\"),
                (950, 0xf900, b"\xb0\x5a"),
                (1251, 0x00e4, b"a"),
                (1252, 0x0100, b"A"),
                (1361, 0x3131, b"\x88\x41"),
                (10001, 0x00ff, b"\xff"),
            ] {
                assert_eq!(wide_to_mb(cp, 0, &[source], None).unwrap(), (expected.to_vec(), false));
            }
            assert_eq!(wide_to_mb(1252, 0, &[0xff1f], Some(b'_')).unwrap(), (vec![b'_'], true));
            assert_eq!(
                wide_to_mb(1252, WC_COMPOSITECHECK, &[0x41, 0x304], None).unwrap(),
                (vec![b'A'], false)
            );
        }
    }

    #[test]
    fn dos_glyphs_and_canonical_decomposition_keep_character_boundaries() {
        unsafe {
            assert_eq!(
                mb_to_wide(437, MB_USEGLYPHCHARS, &[1, 2, 0x7f]).unwrap(),
                [0x263a, 0x263b, 0x2302]
            );
            assert_eq!(mb_to_wide(864, MB_USEGLYPHCHARS, &[1, 0x7f]).unwrap(), [1, 0x2302]);
            assert_eq!(mb_to_wide(1252, MB_USEGLYPHCHARS, &[1, 0x7f]).unwrap(), [1, 0x7f]);
            let src = [b'A', 0xe9, 0];
            let mut dst = [0xccccu16; 5];
            assert_eq!(MultiByteToWideChar(1252, MB_COMPOSITE, src.as_ptr(), -1, null_mut(), 0), 4);
            assert_eq!(
                MultiByteToWideChar(1252, MB_COMPOSITE, src.as_ptr(), -1, dst.as_mut_ptr(), 2),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(&dst[..3], &[65, 0xcccc, 0xcccc]);
            assert_eq!(
                MultiByteToWideChar(1252, MB_COMPOSITE, src.as_ptr(), -1, dst.as_mut_ptr(), 4),
                4
            );
            assert_eq!(dst, [65, 101, 0x301, 0, 0xcccc]);
            assert_eq!(mb_to_wide(949, MB_COMPOSITE, &[0xb0, 0xa1]).unwrap(), [0xac00]);
            assert_eq!(mb_to_wide(932, MB_COMPOSITE, &[0x82, 0xaa]).unwrap(), [0x304b, 0x3099]);
        }
    }

    #[test]
    fn composition_flags_choose_mapping_discard_separation_or_default() {
        unsafe {
            let base = WC_COMPOSITECHECK | 0x400;
            assert_eq!(wide_to_mb(1252, base, &[101, 0x301], None).unwrap(), (vec![0xe9], false));
            assert_eq!(
                wide_to_mb(932, base, &[0x304b, 0x3099], None).unwrap(),
                (vec![0x82, 0xaa], false)
            );
            let unencodable = [97, 0x304];
            for (flag, expected, used) in [
                (0, &b"a!"[..], true),
                (0x20, b"a!", true),
                (WC_DISCARDNS, b"a", false),
                (WC_DEFAULTCHAR, b"!", true),
                (WC_DEFAULTCHAR | WC_DISCARDNS, b"!", true),
            ] {
                let actual = wide_to_mb(1252, base | flag, &unencodable, Some(b'!')).unwrap();
                assert_eq!(actual, (expected.to_vec(), used));
            }
            assert_eq!(wide_to_mb(1252, 0, &[0xd83d, 0xde00], None).unwrap(), (b"??".to_vec(), true));
        }
    }

    #[test]
    fn symbol_page_reverses_only_control_or_font_private_characters() {
        let input = [0x09, 0x20, 0x41, 0xff, 0];
        let mut raw = [0xcdu8; 12];
        let mut bytes = [0xabu8; 6];
        unsafe {
            let wide = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(MultiByteToWideChar(CP_SYMBOL, 0, input.as_ptr(), -1, wide, 5), 5);
            assert_eq!(read_wide_slice(wide, 5), [9, 0xf020, 0xf041, 0xf0ff, 0]);
            assert_eq!((raw[0], raw[11]), (0xcd, 0xcd));
            assert_eq!(
                WideCharToMultiByte(CP_SYMBOL, 0, wide, -1, bytes.as_mut_ptr(), 5, null(), null_mut()),
                5
            );
            assert_eq!(bytes[..5], input);
            assert_eq!(bytes[5], 0xab);
            assert_eq!(MultiByteToWideChar(CP_SYMBOL, 1, input.as_ptr(), 1, wide, 5), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(
                WideCharToMultiByte(CP_SYMBOL, 0, &65, 1, null_mut(), 0, null(), null_mut()),
                1
            );
            assert_eq!(
                WideCharToMultiByte(CP_SYMBOL, 0, &65, 1, bytes.as_mut_ptr(), 1, null(), null_mut()),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
            assert_eq!(WideCharToMultiByte(CP_SYMBOL, 0, wide, -1, null_mut(), 0, null(), &mut 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            bytes.fill(0xab);
            assert_eq!(
                WideCharToMultiByte(CP_SYMBOL, 0, wide, -1, bytes.as_mut_ptr(), 2, null(), null_mut()),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(&bytes[..3], &[0x09, 0x20, 0xab]);
        }
    }
}
