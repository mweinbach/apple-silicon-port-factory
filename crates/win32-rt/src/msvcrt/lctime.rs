//! Win64 pre-UCRT time formatting and LC_TIME snapshots before VC11.
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{msvcrt.h,locale.c,time.c}
//! and dlls/msvcrt/tests/{locale,time}.c.
//! Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997, 2000, 2004 Uwe Bonnes, 2000, 2001 Jon Griffiths,
//! 2004 Hans Leidekker, 2004 Dimitrie O. Paun,
//! 2010 Piotr Caban for CodeWeavers and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::string as nls;
use crate::strings::{cstr_slice, from_wide, wide_vec_unaligned};
use crate::ucrt::errno;
use crate::ucrt::locale::{self, TimeLocaleNames};
use crate::ucrt::time::{self, Tm};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};

const NAMES: usize = 43;

#[repr(C)]
struct Prefix {
    narrow: [*const u8; NAMES],
    lcid: u32,
    calendar: i32,
    refs: i32,
}

// VC8/9 store char data immediately after the reference count. VC10 and
// unversioned MSVCRT align a second pointer table to eight bytes first.
const NARROW_DATA: usize = offset_of!(Prefix, refs) + size_of::<i32>();
const WIDE_TABLE: usize = size_of::<Prefix>();
const VC110_WIDE_TABLE: usize = NAMES * size_of::<*const u8>() + 2 * size_of::<i32>();
const EXTENDED_DATA: usize = WIDE_TABLE + size_of::<[*const u16; NAMES]>();
const _: () = assert!(
    NARROW_DATA == 356 && WIDE_TABLE == 360 && VC110_WIDE_TABLE == 352 && EXTENDED_DATA == 704
);

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
enum Version {
    Msvcrt = 0,
    Vc80 = 80,
    Vc100 = 100,
    Vc110 = 110,
}

impl Version {
    fn wide_engine(self) -> bool {
        matches!(self, Self::Vc100 | Self::Vc110)
    }
}

fn name(names: &TimeLocaleNames, i: usize) -> &str {
    match i {
        0..=6 => &names.days_abbr[i],
        7..=13 => &names.days[i - 7],
        14..=25 => &names.mon_abbr[i - 14],
        26..=37 => &names.mons[i - 26],
        38..=39 => &names.ampm[i - 38],
        40 => &names.short_date,
        41 => &names.long_date,
        42 => &names.time_fmt,
        _ => unreachable!(),
    }
}

/// Build a standalone pre-VC11 time table for _Gettnames or an explicit
/// _locale_t. The caller owns the result and releases it with heap::free.
pub(crate) unsafe fn locale_snapshot(active: &TimeLocaleNames, version: u16) -> *mut c_void {
    let wide = match version {
        0 | 100 => true,
        80 | 90 => false,
        _ => {
            errno::set(errno::EINVAL);
            return null_mut();
        }
    };
    let lcid = if active.is_c {
        9 // MAKELCID(LANG_ENGLISH, SORT_DEFAULT) in the CRT's C locale.
    } else if let Some(resolved) = nls::resolve_locale_tag(&active.bcp47) {
        resolved.lcid
    } else {
        errno::set(errno::EINVAL);
        return null_mut();
    };
    let data = if wide { EXTENDED_DATA } else { NARROW_DATA };
    // Wine reserves sizeof(__lc_time_data), including the data[1] member
    // and its trailing padding, plus the terminated narrow strings.
    let header = (data + 1).next_multiple_of(8);
    let encoded: [Vec<u8>; NAMES] =
        std::array::from_fn(|i| locale::encode_in_cp(name(active, i), active.cp));
    let Some(size) = encoded
        .iter()
        .try_fold(header, |n, s| n.checked_add(s.len())?.checked_add(1))
    else {
        errno::set(errno::ENOMEM);
        return null_mut();
    };
    let block = crate::heap::alloc(size, false).cast::<u8>();
    if block.is_null() {
        errno::set(errno::ENOMEM);
        return null_mut();
    }
    let mut cursor = block.add(data);
    let mut prefix = Prefix {
        narrow: [null(); NAMES],
        lcid,
        calendar: 1,
        refs: if active.is_c { -1 } else { 1 },
    };
    for (i, s) in encoded.iter().enumerate() {
        prefix.narrow[i] = cursor;
        cursor = cursor.add(s.len() + 1);
    }
    // Write the prefix before the strings since VC8/9 reuse its tail padding.
    block.cast::<Prefix>().write_unaligned(prefix);
    cursor = block.add(data);
    for (i, s) in encoded.iter().enumerate() {
        std::ptr::copy_nonoverlapping(s.as_ptr(), cursor, s.len());
        cursor.add(s.len()).write(0);
        cursor = cursor.add(s.len() + 1);
        if wide {
            // Pre-110 snapshots borrow stable locale-wide strings. The
            // caller frees only the enclosing block and its narrow data.
            let w = locale::intern_wide_str(name(active, i));
            block
                .add(WIDE_TABLE)
                .cast::<*const u16>()
                .add(i)
                .write_unaligned(w);
        }
    }
    block.cast()
}

struct Format<'a> {
    version: Version,
    table: *const u8,
    active: &'a TimeLocaleNames,
    tm: *const Tm,
    ctype: u32,
}

// The older char-based formatter can consume a caller-built table with
// arbitrary ACP bytes. Map those bytes one-to-one through Rust strings so
// switching the active locale cannot recode an existing narrow snapshot.
fn byte_string(s: &[u8]) -> String {
    s.iter().copied().map(char::from).collect()
}

// A picture and its enclosing format share one output budget. The narrow
// formatter maps each byte to one UTF-16 unit, so this also counts bytes
// for MSVCRT through VC9. Keep the last unit for the caller's ERANGE check.
struct TimeText {
    text: String,
    remaining: usize,
}

impl TimeText {
    fn push(&mut self, ch: char) {
        if self.remaining != 0 {
            self.text.push(ch);
            self.remaining = self.remaining.saturating_sub(ch.len_utf16());
        }
    }

    fn extend(&mut self, chars: impl Iterator<Item = char>) {
        for ch in chars {
            if self.remaining == 0 {
                break;
            }
            self.push(ch);
        }
    }

    fn push_str(&mut self, text: &str) {
        self.extend(text.chars());
    }
}

impl Format<'_> {
    unsafe fn new(version: Version, tm: *const Tm, table: *mut c_void, loc: *mut c_void) -> Self {
        Self {
            version,
            tm,
            table: table.cast(),
            active: locale::time_locale_names(loc),
            ctype: if version.wide_engine() {
                0
            } else {
                locale::locale_obj_cp(loc)
            },
        }
    }

    fn cp(&self) -> u32 {
        if self.active.cp == 0 {
            unsafe { nls::GetACP() }
        } else {
            self.active.cp
        }
    }

    fn native_text(&self, s: &str) -> String {
        if self.version.wide_engine() {
            s.to_owned()
        } else {
            byte_string(&locale::encode_in_cp(s, self.active.cp))
        }
    }

    // Read only referenced entries. MSVCRT accepts a short, caller-built
    // narrow table even though its own _Gettnames also exports wide pointers.
    unsafe fn field(&self, i: usize) -> Option<String> {
        if self.table.is_null() {
            return Some(self.native_text(name(self.active, i)));
        }
        if self.version.wide_engine() {
            let offset = if self.version == Version::Vc110 {
                VC110_WIDE_TABLE
            } else {
                WIDE_TABLE
            };
            let p = self
                .table
                .add(offset)
                .cast::<*const u16>()
                .add(i)
                .read_unaligned();
            (!p.is_null()).then(|| from_wide(p))
        } else {
            let p = self.table.cast::<*const u8>().add(i).read_unaligned();
            (!p.is_null()).then(|| byte_string(cstr_slice(p)))
        }
    }

    unsafe fn part(&self, spec: char, alt: bool) -> Option<String> {
        // render has checked the pointer before dispatching a directive.
        let mut t = self.tm.read_unaligned();
        let valid = match spec {
            'a' | 'A' | 'w' => (0..=6).contains(&t.tm_wday),
            'b' | 'B' | 'm' => (0..=11).contains(&t.tm_mon),
            'd' => (1..=31).contains(&t.tm_mday),
            'H' | 'I' | 'p' => (0..=23).contains(&t.tm_hour),
            'M' => (0..=59).contains(&t.tm_min),
            'S' => (0..=59).contains(&t.tm_sec),
            'j' => (0..=365).contains(&t.tm_yday),
            'U' | 'W' => (0..=365).contains(&t.tm_yday) && (0..=6).contains(&t.tm_wday),
            'y' => t.tm_year >= 0 && t.tm_year.checked_add(1900).is_some(),
            'Y' => (-1900..=8099).contains(&t.tm_year),
            '%' | 'z' | 'Z' => true,
            _ => false,
        };
        if !valid {
            return None;
        }
        match spec {
            'a' => self.field(t.tm_wday as usize),
            'A' => self.field(7 + t.tm_wday as usize),
            'b' => self.field(14 + t.tm_mon as usize),
            'B' => self.field(26 + t.tm_mon as usize),
            'p' => self.field(38 + usize::from(t.tm_hour >= 12)),
            'Y' if !alt => Some(format!("{:04}", t.tm_year + 1900)),
            _ => {
                // Both zone letters request a name, and these CRTs use
                // tm_isdst as a boolean even when its value is -1.
                let code = if matches!(spec, 'z' | 'Z') {
                    t.tm_isdst = i32::from(t.tm_isdst != 0);
                    'Z'
                } else {
                    spec
                } as u32;
                let normal = ['%' as u32, code];
                let alternate = ['%' as u32, '#' as u32, code];
                let fmt: &[u32] = if alt { &alternate } else { &normal };
                let rendered = time::strftime_str_with_names(fmt, &t, self.active)?;
                Some(self.native_text(&rendered))
            }
        }
    }

    // The date/time patterns use Windows picture letters. Extra letters
    // precede the recognized suffix, e.g. ddddd means literal d plus dddd.
    unsafe fn picture(&self, slot: usize, out: &mut TimeText) -> Option<()> {
        if out.remaining == 0 {
            return Some(());
        }
        let text = self.field(slot)?;
        let mut chars = text.chars().peekable();
        while out.remaining != 0 {
            let Some(ch) = chars.next() else { break };
            let mut count = 1;
            while chars.peek() == Some(&ch) {
                chars.next();
                count += 1;
            }
            let (spec, used, unpadded) = match (ch, count) {
                ('\'', _) => {
                    if count % 2 != 0 {
                        for literal in chars.by_ref() {
                            if literal == '\'' || out.remaining == 0 {
                                break;
                            }
                            out.push(literal);
                        }
                    }
                    continue;
                }
                ('d', 1 | 2) => ('d', count, count == 1),
                ('d', 3) => ('a', 3, false),
                ('d', _) => ('A', 4, false),
                ('M', 1 | 2) => ('m', count, count == 1),
                ('M', 3) => ('b', 3, false),
                ('M', _) => ('B', 4, false),
                ('y', 2..) if self.tm.read_unaligned().tm_year < 0 => return None,
                ('y', 2 | 3) => ('y', 2, false),
                ('y', 4..) => ('Y', 4, false),
                ('h' | 'H' | 'm' | 's', _) => {
                    let spec = match ch {
                        'h' => 'I',
                        'H' => 'H',
                        'm' => 'M',
                        _ => 'S',
                    };
                    (spec, count.min(2), count == 1)
                }
                ('t' | 'a' | 'A', _) => {
                    let s = self.part('p', false)?;
                    if ch == 't' && count == 1 {
                        out.extend(s.chars().take(1));
                    } else {
                        out.push_str(&s);
                    }
                    continue;
                }
                _ => {
                    out.extend(std::iter::repeat_n(ch, count));
                    continue;
                }
            };
            out.extend(std::iter::repeat_n(ch, count - used));
            if out.remaining != 0 {
                out.push_str(&self.part(spec, unpadded)?);
            }
        }
        Some(())
    }

    unsafe fn render(&self, fmt: &str, remaining: usize) -> Option<String> {
        let mut chars = fmt.chars().peekable();
        let mut out = TimeText {
            text: String::new(),
            remaining,
        };
        // Stop before interpreting another field once the intermediate
        // buffer is full. The caller checks space for the final terminator.
        while out.remaining != 0 {
            let Some(ch) = chars.next() else { break };
            if ch != '%' {
                out.push(ch);
                // In the pre-VC10 byte engine, a lead byte escapes its
                // following byte even if it looks like a format introducer.
                if out.remaining != 0
                    && !self.version.wide_engine()
                    && self.ctype != 0
                    && !ch.is_ascii()
                    && nls::IsDBCSLeadByteEx(self.ctype, ch as u8) != 0
                {
                    out.push(chars.next()?);
                }
                continue;
            }
            // Literal formats need neither a tm nor a table.
            if self.tm.is_null() {
                return None;
            }
            let alt = chars.next_if_eq(&'#').is_some();
            match chars.next()? {
                'x' => self.picture(if alt { 41 } else { 40 }, &mut out)?,
                'X' => self.picture(42, &mut out)?,
                'c' => {
                    self.picture(if alt { 41 } else { 40 }, &mut out)?;
                    out.push(' ');
                    self.picture(42, &mut out)?;
                }
                spec => out.push_str(&self.part(spec, alt)?),
            }
        }
        Some(out.text)
    }
}

fn invalid(version: Version) -> usize {
    errno::set(errno::EINVAL);
    if version == Version::Msvcrt {
        unsafe { super::_invalid_parameter(null(), null(), null(), 0, 0) };
    } else {
        super::compat::msvcr120_invalid_parameter("strftime");
    }
    0
}

fn fail(code: i32) -> usize {
    errno::set(code);
    0
}

fn recover_bytes(text: &str) -> Vec<u8> {
    debug_assert!(text.chars().all(|c| c as u32 <= 0xff));
    text.chars().map(|c| c as u8).collect()
}

unsafe fn format_time(
    version: Version,
    out: *mut u8,
    max: usize,
    fmt: *const u8,
    tm: *const Tm,
    table: *mut c_void,
    loc: *mut c_void,
) -> usize {
    if !out.is_null() && max != 0 {
        out.write(0);
    }
    if out.is_null() || fmt.is_null() || max == 0 {
        if version.wide_engine() {
            return invalid(version);
        }
        return fail(if out.is_null() || fmt.is_null() {
            errno::EINVAL
        } else {
            errno::ERANGE
        });
    }
    let formatter = Format::new(version, tm, table, loc);
    let format = if version.wide_engine() {
        let Ok(units) = nls::decode_cp_to_utf16_strict(formatter.cp(), cstr_slice(fmt), false)
        else {
            return fail(errno::EILSEQ);
        };
        String::from_utf16_lossy(&units)
    } else {
        byte_string(cstr_slice(fmt))
    };
    let Some(text) = formatter.render(&format, max) else {
        return invalid(version);
    };
    let bytes = if version.wide_engine() {
        // VC10+ first formats in UTF-16. Distinguish overflow of that
        // buffer from a failed conversion into the caller's byte buffer.
        let units: Vec<_> = text.encode_utf16().collect();
        if units.len() >= max {
            return fail(errno::ERANGE);
        }
        let Ok((bytes, _)) = nls::encode_utf16_to_cp(formatter.cp(), &units, Some(b'?')) else {
            return fail(errno::EILSEQ);
        };
        if bytes.len() >= max {
            return fail(errno::EILSEQ);
        }
        bytes
    } else {
        let bytes = recover_bytes(&text);
        if bytes.len() >= max {
            return fail(errno::ERANGE);
        }
        bytes
    };
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    out.add(bytes.len()).write(0);
    bytes.len()
}

unsafe fn format_wide(
    version: Version,
    out: *mut u16,
    max: usize,
    fmt: *const u16,
    tm: *const Tm,
    table: *mut c_void,
    loc: *mut c_void,
) -> usize {
    if out.is_null() || fmt.is_null() {
        if !out.is_null() && max != 0 {
            out.write_unaligned(0);
        }
        return fail(errno::EINVAL);
    }
    if max == 0 {
        return fail(errno::ERANGE);
    }
    out.write_unaligned(0);
    let formatter = Format::new(version, tm, table, loc);
    let units = if version.wide_engine() {
        let Some(text) = formatter.render(&from_wide(fmt), max) else {
            return invalid(version);
        };
        text.encode_utf16().collect::<Vec<_>>()
    } else {
        // MSVCRT through VC9 implement wcsftime as a pair of LC_CTYPE
        // conversions surrounding their narrow LC_TIME formatter.
        let Ok(bytes) =
            crate::ucrt::convert::wc_encode_slice_cp(formatter.ctype, &wide_vec_unaligned(fmt))
        else {
            return fail(errno::EILSEQ);
        };
        let capacity = max.saturating_mul(4);
        let Some(text) = formatter.render(&byte_string(&bytes), capacity) else {
            return invalid(version);
        };
        let bytes = recover_bytes(&text);
        if bytes.len() >= capacity {
            return fail(errno::ERANGE);
        }
        if formatter.ctype == 0 {
            bytes.into_iter().map(u16::from).collect()
        } else {
            let Ok(units) = nls::decode_cp_to_utf16_strict(formatter.ctype, &bytes, true) else {
                return fail(errno::EILSEQ);
            };
            units
        }
    };
    if units.len() >= max {
        return fail(errno::ERANGE);
    }
    for (i, &unit) in units.iter().enumerate() {
        out.add(i).write_unaligned(unit);
    }
    out.add(units.len()).write_unaligned(0);
    units.len()
}

// VC10 and VC11+ share ordinary entry points. Only functions that take
// a caller-provided table need the newer offset for their wide pointers.
macro_rules! exports {
    ($version:expr $(, $localized:ident)?) => {
        pub unsafe extern "win64" fn _Gettnames() -> *mut c_void {
            locale_snapshot(locale::time_locale_names(null_mut()), $version as u16)
        }

        pub unsafe extern "win64" fn _Strftime(
            out: *mut u8,
            max: usize,
            fmt: *const u8,
            tm: *const Tm,
            table: *mut c_void,
        ) -> usize {
            format_time($version, out, max, fmt, tm, table, null_mut())
        }

        pub unsafe extern "win64" fn strftime(
            out: *mut u8,
            max: usize,
            fmt: *const u8,
            tm: *const Tm,
        ) -> usize {
            format_time($version, out, max, fmt, tm, null_mut(), null_mut())
        }

        $(
            pub unsafe extern "win64" fn $localized(
                out: *mut u8,
                max: usize,
                fmt: *const u8,
                tm: *const Tm,
                locale: *mut c_void,
            ) -> usize {
                format_time($version, out, max, fmt, tm, null_mut(), locale)
            }
        )?

        pub unsafe extern "win64" fn wcsftime(
            out: *mut u16,
            max: usize,
            fmt: *const u16,
            tm: *const Tm,
        ) -> usize {
            format_wide($version, out, max, fmt, tm, null_mut(), null_mut())
        }

        pub unsafe extern "win64" fn _wcsftime_l(
            out: *mut u16,
            max: usize,
            fmt: *const u16,
            tm: *const Tm,
            locale: *mut c_void,
        ) -> usize {
            format_wide($version, out, max, fmt, tm, null_mut(), locale)
        }
    };
}

exports!(Version::Msvcrt);

pub(crate) mod vc80 {
    use super::*;
    exports!(Version::Vc80, _strftime_l);
}

pub(crate) mod vc100 {
    use super::*;
    exports!(Version::Vc100, _strftime_l);
}

pub(crate) mod vc110 {
    use super::*;

    pub unsafe extern "win64" fn _Strftime(
        out: *mut u8,
        max: usize,
        fmt: *const u8,
        tm: *const Tm,
        table: *mut c_void,
    ) -> usize {
        format_time(Version::Vc110, out, max, fmt, tm, table, null_mut())
    }

    pub unsafe extern "win64" fn _Wcsftime(
        out: *mut u16,
        max: usize,
        fmt: *const u16,
        tm: *const Tm,
        table: *mut c_void,
    ) -> usize {
        format_wide(Version::Vc110, out, max, fmt, tm, table, null_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type GetNames = unsafe extern "win64" fn() -> *mut c_void;
    type FormatTime =
        unsafe extern "win64" fn(*mut u8, usize, *const u8, *const Tm, *mut c_void) -> usize;
    const VERSIONS: [(GetNames, FormatTime, usize); 3] = [
        (_Gettnames, _Strftime, EXTENDED_DATA),
        (vc80::_Gettnames, vc80::_Strftime, NARROW_DATA),
        (vc100::_Gettnames, vc100::_Strftime, EXTENDED_DATA),
    ];

    struct RestoreTime(Vec<u8>, i32);

    impl RestoreTime {
        unsafe fn c_locale() -> Self {
            let saved_errno = errno::get();
            let old = locale::setlocale(5, null());
            assert!(!old.is_null());
            let mut prior = cstr_slice(old).to_vec();
            prior.push(0);
            let saved = Self(prior, saved_errno);
            assert!(!locale::setlocale(5, b"C\0".as_ptr()).is_null());
            saved
        }
    }

    impl Drop for RestoreTime {
        fn drop(&mut self) {
            unsafe {
                locale::setlocale(5, self.0.as_ptr());
                errno::set(self.1);
            }
        }
    }

    fn leap_day() -> Tm {
        Tm {
            tm_sec: 5,
            tm_min: 4,
            tm_hour: 15,
            tm_mday: 29,
            tm_mon: 1,
            tm_year: 128,
            tm_wday: 2,
            tm_yday: 59,
            tm_isdst: 0,
        }
    }

    #[test]
    fn snapshots_pack_owned_strings_at_the_versioned_offsets() {
        unsafe {
            let _restore = RestoreTime::c_locale();
            for (get, format, offset) in VERSIONS {
                let base = get();
                assert!(!base.is_null());
                let raw = base.cast::<u8>();
                let slots = base.cast::<*const u8>();
                assert_eq!(raw.add(344).cast::<u32>().read_unaligned(), 9);
                assert_eq!(raw.add(348).cast::<i32>().read_unaligned(), 1);
                assert_eq!(raw.add(352).cast::<i32>().read_unaligned(), -1);
                let mut next = raw.add(offset);
                for i in 0..NAMES {
                    let s = slots.add(i).read_unaligned();
                    assert_eq!(s, next.cast_const());
                    next = next.add(cstr_slice(s).len() + 1);
                }
                assert_eq!(cstr_slice(slots.read_unaligned()), b"Sun");
                assert_eq!(cstr_slice(slots.add(42).read_unaligned()), b"HH:mm:ss");
                assert!(crate::heap::size(base).unwrap() >= next as usize - raw as usize);
                if offset == EXTENDED_DATA {
                    let wide = raw.add(WIDE_TABLE).cast::<*const u16>().read_unaligned();
                    assert_ne!(wide.cast::<u8>(), next.cast_const());
                    assert_eq!(from_wide(wide), "Sun");
                }
                let mut out = [0xccu8; 40];
                let result = format(
                    out.as_mut_ptr().add(1),
                    38,
                    b"%c %j\0".as_ptr(),
                    &leap_day(),
                    base,
                );
                assert_eq!(result, 21);
                assert_eq!(&out[1..22], b"02/29/28 15:04:05 060");
                assert_eq!(out[result + 1], 0);
                assert_eq!((out[0], out[39]), (0xcc, 0xcc));
                assert!(crate::heap::free(base));
            }
        }
    }

    #[test]
    fn registered_msvcrt_calendar_functions_select_the_right_layout() {
        let bindings: [(&str, GetNames, FormatTime); 6] = [
            ("msvcrt.dll", _Gettnames, _Strftime),
            ("msvcr80.dll", vc80::_Gettnames, vc80::_Strftime),
            ("msvcr90.dll", vc80::_Gettnames, vc80::_Strftime),
            ("msvcr100.dll", vc100::_Gettnames, vc100::_Strftime),
            ("msvcr110.dll", time::_Gettnames, vc110::_Strftime),
            ("msvcr120.dll", time::_Gettnames, vc110::_Strftime),
        ];
        for (dll, get, format) in bindings {
            assert_eq!(
                crate::lookup(dll, "_Gettnames"),
                Some(get as *const ()),
                "{dll}"
            );
            assert_eq!(
                crate::lookup(dll, "_Strftime"),
                Some(format as *const ()),
                "{dll}"
            );
        }
    }

    #[test]
    fn snapshots_keep_their_lc_time_names_across_locale_changes() {
        unsafe {
            let _restore = RestoreTime::c_locale();
            assert!(!locale::setlocale(5, b"de-DE\0".as_ptr()).is_null());
            let snapshots = VERSIONS.map(|(get, format, _)| (get(), format));
            assert!(!locale::setlocale(5, b"C\0".as_ptr()).is_null());
            for (base, format) in snapshots {
                assert!(!base.is_null());
                let raw = base.cast::<u8>();
                assert_eq!(raw.add(344).cast::<u32>().read_unaligned(), 0x407);
                assert_eq!(raw.add(352).cast::<i32>().read_unaligned(), 1);
                let mut out = [0xccu8; 48];
                for (names, expected) in [
                    (base, b"Dienstag Februar".as_slice()),
                    (null_mut(), b"Tuesday February"),
                ] {
                    let count = format(
                        out.as_mut_ptr(),
                        out.len(),
                        b"%A %B\0".as_ptr(),
                        &leap_day(),
                        names,
                    );
                    assert_eq!(count, expected.len());
                    assert_eq!(&out[..count], expected);
                    assert_eq!(out[count], 0);
                }
                assert!(crate::heap::free(base));
            }
        }
    }

    #[test]
    fn narrow_caller_table_does_not_need_wide_pointers_or_alignment() {
        unsafe {
            let _restore = RestoreTime::c_locale();
            let mut raw = [0u8; NARROW_DATA + 1];
            let table = raw.as_mut_ptr().add(1).cast::<*const u8>();
            let set = |i: usize, s: &'static [u8]| table.add(i).write_unaligned(s.as_ptr());
            set(9, b"Tues\0");
            set(27, b"F\xe9b\0");
            set(39, b"pm\0");
            set(40, b"dd/MM/yy\0");
            set(41, b"ddddd, MMMM d 'of' yyyy\0");
            set(42, b"h:mm:ss tt\0");
            let mut storage = [0u8; size_of::<Tm>() + 1];
            let tm = storage.as_mut_ptr().add(1).cast::<Tm>();
            tm.write_unaligned(leap_day());
            for format in [_Strftime as FormatTime, vc80::_Strftime] {
                let mut out = [0xccu8; 80];
                let expected = b"29/02/28 dTues, F\xe9b 29 of 2028 3:04:05 pm";
                let n = format(
                    out.as_mut_ptr(),
                    out.len(),
                    b"%x %#c\0".as_ptr(),
                    tm,
                    table.cast(),
                );
                assert_eq!(n, expected.len());
                assert_eq!(&out[..n], expected);
                assert_eq!((out[n], out[n + 1]), (0, 0xcc));
            }
        }
    }

    #[test]
    fn vc100_prefers_the_wide_table_and_checks_output_capacity_in_bytes() {
        unsafe {
            let _restore = RestoreTime::c_locale();
            let mut raw = [0u8; EXTENDED_DATA + 1];
            let table = raw.as_mut_ptr().add(1);
            let mut chars = [0u8; 5];
            let wide = chars.as_mut_ptr().add(1).cast::<u16>();
            wide.write_unaligned(b'W' as u16);
            table
                .cast::<*const u8>()
                .add(27)
                .write_unaligned(b"N\0".as_ptr());
            table
                .add(WIDE_TABLE)
                .cast::<*const u16>()
                .add(27)
                .write_unaligned(wide);
            let mut out = [0xccu8; 3];
            for (format, byte) in [
                (_Strftime as FormatTime, b'N'),
                (vc80::_Strftime, b'N'),
                (vc100::_Strftime, b'W'),
            ] {
                assert_eq!(
                    format(
                        out.as_mut_ptr(),
                        2,
                        b"%B\0".as_ptr(),
                        &leap_day(),
                        table.cast()
                    ),
                    1
                );
                assert_eq!(out, [byte, 0, 0xcc]);
                errno::set(0);
                assert_eq!(
                    format(
                        out.as_mut_ptr(),
                        1,
                        b"%B\0".as_ptr(),
                        &leap_day(),
                        table.cast()
                    ),
                    0
                );
                assert_eq!(out, [0, 0, 0xcc]);
                assert_eq!(errno::get(), errno::ERANGE);
            }
        }
    }

    type Narrow = unsafe extern "win64" fn(*mut u8, usize, *const u8, *const Tm) -> usize;
    type Wide = unsafe extern "win64" fn(*mut u16, usize, *const u16, *const Tm) -> usize;
    type WideWithNames =
        unsafe extern "win64" fn(*mut u16, usize, *const u16, *const Tm, *mut c_void) -> usize;
    const FORMATS: [(Narrow, Wide, WideWithNames); 3] = [
        (strftime, wcsftime, _wcsftime_l),
        (vc80::strftime, vc80::wcsftime, vc80::_wcsftime_l),
        (vc100::strftime, vc100::wcsftime, vc100::_wcsftime_l),
    ];

    #[test]
    fn registered_msvcrt_time_formats_cover_every_supported_width_and_locale() {
        for (dll, index) in [
            ("crtdll.dll", 0),
            ("msvcrt.dll", 0),
            ("msvcr80.dll", 1),
            ("msvcr90.dll", 1),
            ("msvcr100.dll", 2),
            ("msvcr110.dll", 2),
            ("msvcr120.dll", 2),
        ] {
            let (narrow, wide, wide_l) = FORMATS[index];
            let check = |name, target| {
                assert_eq!(crate::lookup(dll, name), Some(target), "{dll}!{name}");
            };
            check("strftime", narrow as *const ());
            check("wcsftime", wide as *const ());
            if dll != "crtdll.dll" {
                check("_wcsftime_l", wide_l as *const ());
            }
            if index != 0 {
                let narrow_l: FormatTime = if index == 1 {
                    vc80::_strftime_l
                } else {
                    vc100::_strftime_l
                };
                check("_strftime_l", narrow_l as *const ());
            }
            if matches!(dll, "msvcr110.dll" | "msvcr120.dll") {
                let get_wide: GetNames = time::_W_Gettnames;
                let wide_custom: WideWithNames = vc110::_Wcsftime;
                check("_W_Gettnames", get_wide as *const ());
                check("_Wcsftime", wide_custom as *const ());
            }
        }
    }

    #[test]
    fn standard_formats_use_legacy_picture_strings_and_element_counts() {
        unsafe {
            let _restore = RestoreTime::c_locale();
            let fmt = "%c | %#x | %#d:%#M | %U %W | %#%\0";
            let expected = "02/29/28 15:04:05 | Tuesday, February 29, 2028 | 29:4 | 09 09 | %";
            let mut odd = [0u8; 100];
            let wide_fmt = odd.as_mut_ptr().add(1).cast::<u16>();
            for (i, u) in fmt.encode_utf16().enumerate() {
                wide_fmt.add(i).write_unaligned(u);
            }
            for (narrow, wide, _) in FORMATS {
                let mut bytes = [0xccu8; 180];
                let out = bytes.as_mut_ptr().add(1);
                let n = expected.len();
                assert_eq!(narrow(out, n + 1, fmt.as_ptr(), &leap_day()), n);
                assert_eq!(cstr_slice(out), expected.as_bytes());
                assert_eq!((bytes[0], bytes[n + 2]), (0xcc, 0xcc));
                bytes.fill(0xcc);
                assert_eq!(wide(out.cast(), n + 1, wide_fmt, &leap_day()), n);
                assert_eq!(from_wide(out.cast()), expected);
                assert_eq!((bytes[0], bytes[2 * n + 3]), (0xcc, 0xcc));
                assert_eq!(wide(out.cast(), n, wide_fmt, &leap_day()), 0);
                assert_eq!(out.cast::<u16>().read_unaligned(), 0);
                assert_eq!(errno::get(), errno::ERANGE);
            }
        }
    }

    #[test]
    fn both_legacy_zone_fields_use_the_name_and_a_nonzero_daylight_flag() {
        unsafe {
            let _restore = RestoreTime::c_locale();
            let mut tm = leap_day();
            let mut bytes = [0u8; 128];
            let mut wide = [0u16; 128];
            let fmt: Vec<u16> = "%z|%Z\0".encode_utf16().collect();
            for flag in [0, 1, -1] {
                tm.tm_isdst = flag;
                let ptr = time::__tzname()
                    .add(usize::from(flag != 0))
                    .read_unaligned();
                assert!(!ptr.is_null());
                let name = String::from_utf8_lossy(cstr_slice(ptr));
                let expected = format!("{name}|{name}");
                for (narrow, wide_fn, _) in FORMATS {
                    let n = narrow(bytes.as_mut_ptr(), bytes.len(), b"%z|%Z\0".as_ptr(), &tm);
                    assert_eq!(&bytes[..n], expected.as_bytes());
                    let w = wide_fn(wide.as_mut_ptr(), wide.len(), fmt.as_ptr(), &tm);
                    assert_eq!(w, expected.encode_utf16().count());
                    assert_eq!(from_wide(wide.as_ptr()), expected);
                }
            }
        }
    }

    #[test]
    fn explicit_lc_time_and_ctype_do_not_change_the_active_locale() {
        unsafe {
            let _restore = RestoreTime::c_locale();
            let mut tm = leap_day();
            tm.tm_mon = 2;
            let fmt: Vec<u16> = "%B\0".encode_utf16().collect();
            let mut bytes = [0xccu8; 8];
            let mut units = [0xccccu16; 8];
            for (name, encoded) in [
                (b"de-DE\0".as_slice(), b"M\xe4rz".as_slice()),
                (b"de-DE.utf8\0", "März".as_bytes()),
            ] {
                let l = locale::_create_locale(0, name.as_ptr());
                assert!(!l.is_null());
                for narrow_l in [vc80::_strftime_l as FormatTime, vc100::_strftime_l] {
                    let n = narrow_l(bytes.as_mut_ptr(), bytes.len(), b"%B\0".as_ptr(), &tm, l);
                    assert_eq!(n, encoded.len());
                    assert_eq!(&bytes[..n], encoded);
                    assert_eq!(bytes[n], 0);
                }
                for (_, _, wide_l) in FORMATS {
                    assert_eq!(wide_l(units.as_mut_ptr(), 5, fmt.as_ptr(), &tm, l), 4);
                    assert_eq!(from_wide(units.as_ptr()), "März");
                    assert_eq!(units[5], 0xcccc);
                }
                if encoded.len() == 5 {
                    // UTF-16 fits but the multibyte result needs a sixth byte.
                    assert_eq!(
                        vc100::_strftime_l(bytes.as_mut_ptr(), 5, b"%B\0".as_ptr(), &tm, l),
                        0
                    );
                    assert_eq!((bytes[0], errno::get()), (0, errno::EILSEQ));
                }
                locale::_free_locale(l);
            }
            assert_eq!(
                strftime(bytes.as_mut_ptr(), bytes.len(), b"%B\0".as_ptr(), &tm),
                5
            );
            assert_eq!(cstr_slice(bytes.as_ptr()), b"March");

            let ja = locale::_create_locale(0, b"ja-JP\0".as_ptr());
            assert!(!ja.is_null());
            assert_eq!(
                vc80::_strftime_l(
                    bytes.as_mut_ptr(),
                    bytes.len(),
                    b"\x82%c\0".as_ptr(),
                    &tm,
                    ja
                ),
                3
            );
            assert_eq!(&bytes[..4], b"\x82%c\0");
            locale::_free_locale(ja);
        }
    }

    #[test]
    fn vc110_time_names_begin_after_two_integers_and_support_unicode() {
        unsafe {
            let _restore = RestoreTime::c_locale();
            let mut table = [0u8; 705];
            let ptr = table.as_mut_ptr().add(1);
            let slot = ptr.add(352).cast::<*const u16>().add(27);
            let narrow = ptr.cast::<*const u8>().add(27);
            narrow.write_unaligned(b"N\0".as_ptr());
            let text: Vec<u16> = "Wide\0".encode_utf16().collect();
            slot.write_unaligned(text.as_ptr());
            let mut out = [0xccu8; 8];
            assert_eq!(
                vc110::_Strftime(
                    out.as_mut_ptr(),
                    5,
                    b"%B\0".as_ptr(),
                    &leap_day(),
                    ptr.cast()
                ),
                4
            );
            assert_eq!(&out[..6], b"Wide\0\xcc");

            let unicode: Vec<u16> = "春🌸\0".encode_utf16().collect();
            slot.write_unaligned(unicode.as_ptr());
            let fmt: Vec<u16> = "%B\0".encode_utf16().collect();
            let mut wide = [0xccccu16; 5];
            assert_eq!(
                vc110::_Wcsftime(wide.as_mut_ptr(), 4, fmt.as_ptr(), &leap_day(), ptr.cast()),
                3
            );
            assert_eq!(&wide[..4], &unicode);
            assert_eq!(wide[4], 0xcccc);
            assert_eq!(
                vc110::_Wcsftime(wide.as_mut_ptr(), 3, fmt.as_ptr(), &leap_day(), ptr.cast()),
                0
            );
            assert_eq!((wide[0], errno::get()), (0, errno::ERANGE));
        }
    }

    #[test]
    fn literal_ignores_null_tm_and_bad_fields_use_legacy_parameter_policy() {
        use crate::ucrt::runtime;
        use std::cell::Cell;
        thread_local! {
            static CALLS: Cell<u32> = const { Cell::new(0) };
        }
        unsafe extern "win64" fn invalid(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {
            CALLS.set(CALLS.get() + 1);
        }
        struct Restore(usize, i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    runtime::_set_invalid_parameter_handler(self.0);
                    errno::set(self.1);
                }
            }
        }
        unsafe {
            CALLS.set(0);
            let _restore = Restore(
                runtime::_set_invalid_parameter_handler(invalid as *const () as usize),
                errno::get(),
            );
            let mut out = [0xccu8; 9];
            for (_, format, _) in VERSIONS {
                assert_eq!(
                    format(
                        out.as_mut_ptr(),
                        8,
                        b"literal\0".as_ptr(),
                        null(),
                        null_mut()
                    ),
                    7
                );
                assert_eq!(&out, b"literal\0\xcc");
            }
            assert_eq!(CALLS.get(), 0);
            // A full output buffer stops parsing before the invalid field.
            // In VC8+ erroneously reaching it can invoke a fatal default.
            for (_, format, _) in VERSIONS {
                for fmt in [b"abc%F\0".as_slice(), b"%Y%F\0"] {
                    errno::set(0);
                    assert_eq!(
                        format(out.as_mut_ptr(), 3, fmt.as_ptr(), &leap_day(), null_mut()),
                        0
                    );
                    assert_eq!((out[0], errno::get(), CALLS.get()), (0, errno::ERANGE, 0));
                }
            }
            // A literal that already exceeds capacity in the short date
            // picture must stop before HH or the time field of %c.
            let mut tm = leap_day();
            tm.tm_hour = 24;
            let date = b"'oversize'HH\0";
            let date_w: Vec<u16> = date.iter().copied().map(u16::from).collect();
            let mut raw = [0u8; EXTENDED_DATA + 1];
            let table = raw.as_mut_ptr().add(1);
            table
                .cast::<*const u8>()
                .add(40)
                .write_unaligned(date.as_ptr());
            table
                .add(WIDE_TABLE)
                .cast::<*const u16>()
                .add(40)
                .write_unaligned(date_w.as_ptr());
            for (_, format, _) in VERSIONS {
                for fmt in [b"%x\0", b"%c\0"] {
                    out.fill(0xcc);
                    errno::set(0);
                    assert_eq!(
                        format(out.as_mut_ptr(), 3, fmt.as_ptr(), &tm, table.cast()),
                        0
                    );
                    assert_eq!(
                        (out[0], out[3], errno::get(), CALLS.get()),
                        (0, 0xcc, errno::ERANGE, 0)
                    );
                }
            }
            table
                .add(VC110_WIDE_TABLE)
                .cast::<*const u16>()
                .add(40)
                .write_unaligned(date_w.as_ptr());
            let mut wide = [0xcccc; 4];
            let wide_fmt = [b'%' as u16, b'x' as u16, 0];
            errno::set(0);
            assert_eq!(
                vc110::_Wcsftime(wide.as_mut_ptr(), 3, wide_fmt.as_ptr(), &tm, table.cast()),
                0
            );
            assert_eq!(
                (wide[0], wide[3], errno::get(), CALLS.get()),
                (0, 0xcccc, errno::ERANGE, 0)
            );

            let mut tm = leap_day();
            tm.tm_sec = 60;
            for (_, format, _) in VERSIONS {
                for fmt in [b"%S\0", b"%F\0"] {
                    errno::set(0);
                    let before = CALLS.get();
                    assert_eq!(
                        format(out.as_mut_ptr(), 8, fmt.as_ptr(), &tm, null_mut()),
                        0
                    );
                    assert_eq!((out[0], errno::get()), (0, errno::EINVAL));
                    assert_eq!(CALLS.get(), before + 1);
                }
            }
        }
    }
}
