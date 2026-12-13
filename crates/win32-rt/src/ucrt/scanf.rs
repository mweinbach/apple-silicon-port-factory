//! scanf engine (`__stdio_common_vsscanf`, `__stdio_common_vswscanf`,
//! `__stdio_common_vfscanf`, `__stdio_common_vfwscanf`, `__conio_common_vcscanf`,
//! `__conio_common_vcwscanf`).
//!
//! Option bits: 1 = SECURECRT (`%s`/`%c`/`%[` take a buffer size argument
//! after the pointer), 2 = LEGACY_WIDE_SPECIFIERS, 4 = LEGACY_MSVCRT_COMPAT.
//!
//! Legacy scanner behavior adapted from Wine 12.0-rc2 dlls/msvcrt/scanf.h,
//! dlls/msvcrt/string.c, dlls/msvcrt/tests/scanf.c and dlls/ucrtbase/tests/scanf.c.
//! Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997, 2000, 2002, 2003 Uwe Bonnes, 2000 Jon Griffiths,
//! 2002 Daniel Gudbjartsson and the Wine project authors.
//! Adapted portions are LGPL-2.1-or-later.

use crate::va::VaList;
use std::cell::RefCell;
use std::ffi::c_void;

const SECURE: u64 = 1;
pub(crate) const LEGACY_WIDE: u64 = 2;
const WEOF: u32 = 0xFFFF;

struct StreamBuf {
    ahead: Vec<u32>,
    eof: bool,
}

#[derive(Clone, Copy)]
enum Reader {
    File { fp: *mut super::stdio::FILE, cp: u32 },
    Console,
}

enum Source {
    Mem {
        p: *const u8,
        len: usize,
    },
    Stream {
        reader: Reader,
        buf: RefCell<StreamBuf>,
    },
}

struct Input {
    wide: bool,
    src: Source,
    pos: usize,
}

impl Input {
    fn from_mem(wide: bool, p: *const u8, len: usize) -> Self {
        Self { wide, src: Source::Mem { p, len }, pos: 0 }
    }

    fn from_stream(wide: bool, reader: Reader) -> Self {
        Self {
            wide,
            src: Source::Stream {
                reader,
                buf: RefCell::new(StreamBuf { ahead: Vec::new(), eof: false }),
            },
            pos: 0,
        }
    }

    unsafe fn read_stream_unit(wide: bool, reader: Reader) -> Option<u32> {
        // Microsoft Learn _cscanf and _cscanf_s specify echo for fresh
        // characters only. Console pushback is independent of stdin's FILE.
        match reader {
            Reader::Console => super::conio::scan_key(wide),
            Reader::File { fp, cp } if wide => {
                let c = super::stdio::read_stream_wide_cp(fp, cp);
                (c != WEOF).then_some(c)
            }
            Reader::File { fp, .. } => {
                let c = super::stdio::fgetc(fp);
                (c >= 0).then_some(c as u32)
            }
        }
    }

    unsafe fn peek_at(&self, off: usize) -> Option<u32> {
        match &self.src {
            Source::Mem { p, len } => {
                let idx = self.pos.checked_add(off)?;
                if idx >= *len {
                    return None;
                }
                let c = if self.wide {
                    (*p as *const u16).add(idx).read_unaligned() as u32
                } else {
                    *p.add(idx) as u32
                };
                if c == 0 { None } else { Some(c) }
            }
            Source::Stream { reader, buf } => {
                let mut sb = buf.borrow_mut();
                while sb.ahead.len() <= off && !sb.eof {
                    match Self::read_stream_unit(self.wide, *reader) {
                        Some(c) => sb.ahead.push(c),
                        None => sb.eof = true,
                    }
                }
                sb.ahead.get(off).copied()
            }
        }
    }

    unsafe fn peek(&self) -> Option<u32> {
        self.peek_at(0)
    }

    fn bump(&mut self) {
        self.advance(1);
    }

    fn advance(&mut self, n: usize) {
        match &mut self.src {
            Source::Mem { .. } => {
                self.pos += n;
            }
            Source::Stream { reader, buf } => {
                let mut sb = buf.borrow_mut();
                let drain = n.min(sb.ahead.len());
                sb.ahead.drain(..drain);
                let mut consumed = drain;
                for _ in 0..(n - drain) {
                    if sb.eof {
                        break;
                    }
                    match unsafe { Self::read_stream_unit(self.wide, *reader) } {
                        Some(_) => consumed += 1,
                        None => {
                            sb.eof = true;
                            break;
                        }
                    }
                }
                self.pos += consumed;
            }
        }
    }

    /// Put any tentative prefix back in read order, including multi-unit
    /// float or encoding lookahead. Never disturb EOF on an empty queue.
    unsafe fn flush_unget(&mut self) {
        let Source::Stream { reader, buf } = &mut self.src else { return };
        let ahead = &mut buf.get_mut().ahead;
        if ahead.is_empty() {
            return;
        }
        match *reader {
            Reader::Console => super::conio::restore_scan_lookahead(self.wide, ahead),
            Reader::File { fp, cp } if self.wide => {
                // UTF-8 lookahead can end after the high half of a pair.
                // Restore the sequence with the stream's pending low half.
                if !super::stdio::unget_scan_wide_cp(ahead, fp, cp) {
                    log::warn!("fwscanf: failed to restore wide lookahead");
                }
            }
            Reader::File { fp, .. } => {
                for &c in ahead.iter().rev() {
                    let _ = super::stdio::ungetc(c as i32, fp);
                }
            }
        }
        ahead.clear();
    }
}

unsafe fn fmt_at(fmt: *const u8, wide: bool, i: usize) -> u32 {
    if wide {
        (fmt as *const u16).add(i).read_unaligned() as u32
    } else {
        *fmt.add(i) as u32
    }
}

// Wine's UCRT conformance tests verify that option 4 still uses modern
// pointer syntax. Only actual pre-UCRT entry points select legacy parsing.
// Wine 12.0-rc2 dlls/msvcrt/errno.c also distinguishes the pre-80
// nonfatal callback default from the newer invalid-parameter policy.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Ucrt,
    Msvcr120,
    Pre80,
}

struct InvalidOutput;

// A literal-only format or a suppressed assignment has no destination.
// Validate on demand, before dereferencing a list or fetching a capacity.
unsafe fn output(args: &mut VaList) -> Result<*mut u8, InvalidOutput> {
    if args.as_ptr().is_null() {
        return Err(InvalidOutput);
    }
    let p = args.next_ptr::<u8>();
    if p.is_null() {
        Err(InvalidOutput)
    } else {
        Ok(p)
    }
}

fn invalid(dialect: Dialect, reason: &str) -> i32 {
    super::errno::set(super::errno::EINVAL);
    match dialect {
        Dialect::Pre80 => {
            let null = std::ptr::null();
            unsafe { crate::msvcrt::_invalid_parameter(null, null, null, 0, 0) };
        }
        Dialect::Msvcr120 => crate::msvcrt::compat::msvcr120_invalid_parameter(reason),
        Dialect::Ucrt => super::runtime::invalid_parameter(reason),
    }
    -1
}

// Release the FILE or console lock and restore lookahead before entering
// a guest invalid-parameter handler. A handler can reenter the scanner.
fn finish_scan(dialect: Dialect, result: Result<i32, InvalidOutput>) -> i32 {
    result.unwrap_or_else(|_| invalid(dialect, "scanf: NULL output"))
}

/// Returns number of assigned fields, or -1 (EOF) on input failure before
/// the first conversion.
unsafe fn scan(
    input: &mut Input,
    fmt: *const u8,
    opts: u64,
    loc: *mut c_void,
    args: &mut VaList,
    dialect: Dialect,
) -> Result<i32, InvalidOutput> {
    let legacy = dialect != Dialect::Ucrt;
    let wide = input.wide;
    // The older scanner performs its first read before interpreting
    // even whitespace or %n. Empty formats never touch the source.
    if legacy && fmt_at(fmt, wide, 0) != 0 && input.peek().is_none() {
        return Ok(-1);
    }
    let wide_default = wide && opts & LEGACY_WIDE != 0;
    let is_space = |c: u32| {
        if c < 128 {
            c == 0x20 || (0x09..=0x0D).contains(&c)
        } else if wide {
            super::string::iswspace(c as u16) != 0
        } else {
            super::string::_isspace_l(c as i32, loc) != 0
        }
    };
    let mut assigned = 0;
    let mut converted_any = false;
    let mut i = 0usize;
    loop {
        let fc = fmt_at(fmt, wide, i);
        if fc == 0 {
            break;
        }
        if is_space(fc) {
            while input.peek().is_some_and(is_space) {
                input.bump();
            }
            i += 1;
            continue;
        }
        if fc != '%' as u32 {
            match input.peek() {
                Some(c) if c == fc => {
                    input.bump();
                    i += 1;
                    continue;
                }
                None if !converted_any => return Ok(-1),
                _ => break,
            }
        }
        i += 1;
        if fmt_at(fmt, wide, i) == '%' as u32 {
            while input.peek().is_some_and(is_space) {
                input.bump();
            }
            match input.peek() {
                Some(c) if c == '%' as u32 => {
                    input.bump();
                    i += 1;
                    continue;
                }
                None if !converted_any => return Ok(-1),
                _ => break,
            }
        }
        let mut suppress = false;
        if fmt_at(fmt, wide, i) == '*' as u32 {
            suppress = true;
            i += 1;
        }
        let width_start = i;
        let mut width = 0usize;
        let mut size = 4usize; // int
        let mut is_double = false;
        let mut wide_arg: Option<bool> = None;
        loop {
            // Older CRTs also accept digits between modifiers (%2h0d
            // means %20hd). Never let a huge field width wrap to zero,
            // which would turn a bounded conversion into an unbounded one.
            if i == width_start || legacy {
                while let Some(d) = char::from_u32(fmt_at(fmt, wide, i)).and_then(|c| c.to_digit(10)) {
                    let Some(next) = width.checked_mul(10).and_then(|w| w.checked_add(d as usize)) else {
                        return Ok(assigned);
                    };
                    width = next;
                    i += 1;
                }
            }
            match u8::try_from(fmt_at(fmt, wide, i)).unwrap_or(0) {
                b'h' => {
                    if fmt_at(fmt, wide, i + 1) == 'h' as u32 {
                        // Repeated h was ignored by MSVCRT. Wine's
                        // msvcrt and ucrtbase tests distinguish the two
                        // writes against the same four-byte sentinel.
                        size = if legacy { 4 } else { 1 };
                        i += 1;
                    } else {
                        size = 2;
                    }
                    wide_arg = Some(false);
                }
                b'l' => {
                    if fmt_at(fmt, wide, i + 1) == 'l' as u32 {
                        size = 8;
                        if legacy {
                            is_double = true;
                            wide_arg = Some(true);
                        }
                        i += 1;
                    } else {
                        is_double = true;
                        wide_arg = Some(true);
                    }
                }
                b'L' => {
                    if !legacy {
                        size = 8;
                    }
                    is_double = true;
                }
                b'w' => wide_arg = Some(true),
                b'j' => size = 8,
                b'z' if dialect != Dialect::Msvcr120 => size = 8,
                b't' if !legacy => size = 8,
                b'I' => {
                    if fmt_at(fmt, wide, i + 1) == '6' as u32 && fmt_at(fmt, wide, i + 2) == '4' as u32 {
                        size = 8;
                        i += 2;
                    } else if fmt_at(fmt, wide, i + 1) == '3' as u32 && fmt_at(fmt, wide, i + 2) == '2' as u32 {
                        size = 4;
                        i += 2;
                    } else {
                        size = 8;
                    }
                }
                _ => break,
            }
            i += 1;
        }
        let code = fmt_at(fmt, wide, i);
        if code == 0 {
            break;
        }
        // A UTF-16 literal whose low byte resembles a conversion must
        // never cause a destination pointer to be consumed.
        let mut conv = u8::try_from(code).unwrap_or(0);
        if legacy && conv == b'P' {
            conv = b'p';
        }
        i += 1;
        if !matches!(conv, b'c' | b'C' | b'[' | b'n') {
            while input.peek().is_some_and(is_space) {
                input.bump();
            }
        }
        if conv != b'n' && input.peek().is_none() {
            // In older CRTs a wide word consisting only of leading
            // whitespace is a matching failure. Empty input is still EOF.
            let pre80_wide_word = dialect == Dialect::Pre80
                && input.pos != 0
                && matches!(conv, b's' | b'S')
                && wide_arg.unwrap_or((conv == b's') == wide_default);
            if !converted_any && !pre80_wide_word {
                return Ok(-1);
            }
            break;
        }
        let maxw = if width == 0 { usize::MAX } else { width };
        match conv {
            b'd' | b'i' | b'u' | b'o' | b'x' | b'X' | b'p' => {
                let mut base = match conv {
                    b'o' => 8,
                    b'x' | b'X' | b'p' => 16,
                    b'i' => 0,
                    _ => 10,
                };
                let mut n = 0;
                let negative = input.peek() == Some(b'-' as u32);
                if negative || input.peek() == Some(b'+' as u32) {
                    input.bump();
                    n += 1;
                }
                // Pre-UCRT %p and %P accept hex digits, but stop at the x in 0x.
                let allow_prefix = !legacy || conv != b'p';
                let mut seen = false;
                if allow_prefix && (base == 0 || base == 16) && n < maxw
                    && input.peek() == Some(b'0' as u32)
                {
                    input.bump();
                    n += 1;
                    if n < maxw && matches!(input.peek(), Some(0x78) | Some(0x58)) {
                        input.bump();
                        n += 1;
                        base = 16;
                    } else {
                        seen = true;
                        if base == 0 {
                            base = 8;
                        }
                    }
                }
                if base == 0 {
                    base = 10;
                }
                // Stream into a fixed-size accumulator. Wine's legacy
                // ULONGLONG wraps, unlike the modern scanner's saturation.
                let mut magnitude = 0u64;
                while n < maxw {
                    let Some(digit) = input.peek().and_then(char::from_u32)
                        .and_then(|c| c.to_digit(base)) else { break };
                    magnitude = if legacy {
                        magnitude.wrapping_mul(base as u64).wrapping_add(digit as u64)
                    } else {
                        magnitude.saturating_mul(base as u64).saturating_add(digit as u64)
                    };
                    seen = true;
                    input.bump();
                    n += 1;
                }
                if !seen {
                    break;
                }
                let v = if negative { magnitude.wrapping_neg() } else { magnitude };
                converted_any = true;
                if !suppress {
                    let p = output(args)?;
                    let sz = if conv == b'p' { 8 } else { size };
                    match sz {
                        1 => p.write_unaligned(v as u8),
                        2 => (p as *mut u16).write_unaligned(v as u16),
                        8 => (p as *mut u64).write_unaligned(v),
                        _ => (p as *mut u32).write_unaligned(v as u32),
                    }
                    assigned += 1;
                }
            }
            b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A'
                if !legacy || !matches!(conv, b'a' | b'A' | b'F') =>
            {
                let inp = &*input;
                let get = |k: usize| -> u32 {
                    if k >= maxw {
                        return 0;
                    }
                    let c = inp.peek_at(k).unwrap_or(0);
                    if !legacy {
                        return c;
                    }
                    // Older fpnum_parse accepts decimal D exponents but
                    // lacks the later inf, nan and 0x branches. Limit only
                    // the numeric view, preserving delimiters in the input.
                    match u8::try_from(c) {
                        Ok(b'i' | b'I' | b'n' | b'N' | b'x' | b'X') => 0,
                        Ok(b'd' | b'D') => b'e' as u32,
                        _ => c,
                    }
                };
                let mut dec_buf = [0u32; 8];
                let dec_len = if wide {
                    let u = super::locale::numeric_decimal_wide(loc);
                    let n = u.len().min(dec_buf.len());
                    for (idx, &c) in u[..n].iter().enumerate() {
                        dec_buf[idx] = c as u32;
                    }
                    n
                } else {
                    let b = super::locale::numeric_decimal_narrow(loc);
                    let n = b.len().min(dec_buf.len());
                    for (idx, &c) in b[..n].iter().enumerate() {
                        dec_buf[idx] = c as u32;
                    }
                    n
                };
                let (v, used, _) = super::convert::scan_float_with_dec(&get, &dec_buf[..dec_len]);
                if used == 0 {
                    if matches!(get(0), 0x2B | 0x2D) && inp.peek_at(1).is_none() && !converted_any {
                        return Ok(-1);
                    }
                    break;
                }
                // UCRT rejects truncated "infinity" prefixes (e.g. "infi" -> EOF, "infiz" -> 0)
                // while accepting "inf" followed by any other non-'i' character (e.g. "infa").
                let start = if matches!(get(0), 0x2B | 0x2D) { 1 } else { 0 };
                if v.is_infinite()
                    && used == start + 3
                    && get(used) < 0x80
                    && (get(used) as u8).to_ascii_lowercase() == b'i'
                {
                    let mut m = 0usize;
                    while m < 5 {
                        let c = get(used + m);
                        if c < 0x80 && (c as u8).to_ascii_lowercase() == b"inity"[m] {
                            m += 1;
                        } else {
                            break;
                        }
                    }
                    if inp.peek_at(used + m).is_none() && !converted_any {
                        return Ok(-1);
                    }
                    break;
                }
                // UCRT rejects an exponent prefix terminated by EOF or field width ("1e", "1e+", "a0e").
                if !v.is_infinite() && !v.is_nan() {
                    let is_hex = used > start + 2
                        && get(start) == b'0' as u32
                        && get(start + 1) < 0x80
                        && (get(start + 1) as u8).to_ascii_lowercase() == b'x';
                    let exp_ch = if is_hex { b'p' } else { b'e' };
                    let next = get(used);
                    if next < 0x80 && (next as u8).to_ascii_lowercase() == exp_ch {
                        let mut k = used + 1;
                        if matches!(get(k), 0x2B | 0x2D) {
                            k += 1;
                        }
                        if get(k) == 0 {
                            if inp.peek_at(k).is_none() && !converted_any {
                                return Ok(-1);
                            }
                            break;
                        }
                    }
                }
                input.advance(used);
                converted_any = true;
                if !suppress {
                    let p = output(args)?;
                    if is_double {
                        (p as *mut f64).write_unaligned(v);
                    } else {
                        (p as *mut f32).write_unaligned(v as f32);
                    }
                    assigned += 1;
                }
            }
            b's' | b'S' | b'c' | b'C' | b'[' => {
                // Character set for %[.
                let mut set: Vec<(u32, u32)> = Vec::new();
                let mut negate = false;
                if conv == b'[' {
                    if fmt_at(fmt, wide, i) == '^' as u32 {
                        negate = true;
                        i += 1;
                    }
                    let mut first = true;
                    loop {
                        let c = fmt_at(fmt, wide, i);
                        if c == 0 {
                            break;
                        }
                        if c == ']' as u32 {
                            if !first {
                                i += 1;
                                break;
                            }
                            if legacy {
                                // Consume an initial ']' as a singleton,
                                // even when the following character is '-'.
                                set.push((c, c));
                                first = false;
                                i += 1;
                                continue;
                            }
                        }
                        first = false;
                        if fmt_at(fmt, wide, i + 1) == '-' as u32 && fmt_at(fmt, wide, i + 2) != ']' as u32 && fmt_at(fmt, wide, i + 2) != 0 {
                            let hi = fmt_at(fmt, wide, i + 2);
                            set.push((c.min(hi), c.max(hi)));
                            i += 3;
                        } else {
                            set.push((c, c));
                            i += 1;
                        }
                    }
                }
                let lower = conv.to_ascii_lowercase();
                let is_wide = wide_arg.unwrap_or(match conv {
                    b's' | b'c' | b'[' => wide_default,
                    _ => !wide_default,
                });
                let maxc = if lower == b'c' && width == 0 { 1 } else { maxw };
                let mut destination = || -> Result<_, InvalidOutput> {
                    let p = output(args)?;
                    let cap = if opts & SECURE != 0 { args.next_u64() as u32 as usize } else { usize::MAX };
                    Ok((p, cap))
                };
                // Legacy secure fields stop at the first capacity
                // failure. A word needs room for a terminator, while %c
                // accepts an exact fill and rejects the following unit.
                let legacy_dst = (legacy && !suppress && opts & SECURE != 0)
                    .then(&mut destination).transpose()?;
                let limit = if let Some((_, cap)) = legacy_dst {
                    maxc.min(cap.saturating_add(usize::from(lower == b'c')).max(1))
                } else {
                    maxc
                };
                let cp = super::locale::locale_obj_cp(loc);
                // A skipped field still validates each input character and
                // measures its converted width. Retain only assigned output.
                let mut units: Vec<u32> = Vec::new();
                let mut converted = 0usize;
                let mut conv_failed = false;
                let char_ok = |c: u32| -> bool {
                    match lower {
                        b's' => !is_space(c),
                        b'c' => true,
                        _ => set.iter().any(|&(a, b)| c >= a && c <= b) != negate,
                    }
                };
                match (wide, is_wide) {
                    (false, true) => {
                        // Narrow input -> wide UTF-16 destination: bound by destination UTF-16
                        // units (`maxc`) so supplementary characters never overflow `%lc`/`%Nlc`.
                        while converted < limit {
                            let Some(b0) = input.peek() else { break };
                            if !char_ok(b0) {
                                break;
                            }
                            let need_bytes = if cp == 0 {
                                1usize
                            } else if cp == 65001 {
                                match b0 as u8 {
                                    0x00..=0x7F => 1,
                                    0xC2..=0xDF => 2,
                                    0xE0..=0xEF => 3,
                                    0xF0..=0xF4 => 4,
                                    _ => {
                                        super::errno::set(super::errno::EILSEQ);
                                        conv_failed = true;
                                        break;
                                    }
                                }
                            } else if crate::kernel32::string::IsDBCSLeadByteEx(cp, b0 as u8) != 0 {
                                2
                            } else {
                                1
                            };
                            let mut seq = [b0 as u8, 0, 0, 0];
                            let mut complete = true;
                            for k in 1..need_bytes {
                                match input.peek_at(k) {
                                    Some(bk) => seq[k] = bk as u8,
                                    None => {
                                        complete = false;
                                        break;
                                    }
                                }
                            }
                            if !complete {
                                super::errno::set(super::errno::EILSEQ);
                                conv_failed = true;
                                break;
                            }
                            match super::convert::mb_decode_cp(cp, &seq[..need_bytes]) {
                                Ok(Some((w, used))) => {
                                    if w.len() > maxc - converted {
                                        if lower == b'c' || converted == 0 {
                                            super::errno::set(super::errno::EILSEQ);
                                            conv_failed = true;
                                        }
                                        break;
                                    }
                                    converted += w.len();
                                    if !suppress {
                                        units.extend(w.into_iter().map(|u| u as u32));
                                    }
                                    input.advance(used);
                                }
                                Ok(None) | Err(()) => {
                                    super::errno::set(super::errno::EILSEQ);
                                    conv_failed = true;
                                    break;
                                }
                            }
                        }
                    }
                    (true, false) => {
                        // Wide UTF-16 input -> narrow byte destination: bound by destination
                        // byte count (`maxc`) so multibyte encodings never overflow `%hc`/`%Nhc`.
                        while converted < limit {
                            let Some(u0) = input.peek() else { break };
                            if !char_ok(u0) {
                                break;
                            }
                            let u0_16 = u0 as u16;
                            let (enc, step) = if (0xD800..=0xDBFF).contains(&u0_16) {
                                match input.peek_at(1) {
                                    Some(u1) if (0xDC00..=0xDFFF).contains(&(u1 as u16)) => {
                                        (super::convert::wc_encode_slice_cp(cp, &[u0_16, u1 as u16]), 2)
                                    }
                                    _ => (super::convert::wc_encode_cp(cp, u0_16), 1),
                                }
                            } else {
                                (super::convert::wc_encode_cp(cp, u0_16), 1)
                            };
                            match enc {
                                Ok(bytes) => {
                                    if bytes.len() > maxc - converted {
                                        if lower == b'c' || converted == 0 {
                                            super::errno::set(super::errno::EILSEQ);
                                            conv_failed = true;
                                        }
                                        break;
                                    }
                                    converted += bytes.len();
                                    if !suppress {
                                        units.extend(bytes.into_iter().map(|b| b as u32));
                                    }
                                    input.advance(step);
                                }
                                Err(()) => {
                                    super::errno::set(super::errno::EILSEQ);
                                    conv_failed = true;
                                    break;
                                }
                            }
                        }
                    }
                    _ => {
                        while converted < limit {
                            let Some(c) = input.peek() else { break };
                            if !char_ok(c) {
                                break;
                            }
                            if !suppress {
                                units.push(c);
                            }
                            input.bump();
                            converted += 1;
                        }
                    }
                }
                if conv_failed || converted == 0 {
                    break;
                }
                converted_any = true;
                if !suppress {
                    let (p, cap) = match legacy_dst {
                        Some(dst) => dst,
                        None => destination()?,
                    };
                    let write = |k: usize, u: u32| {
                        if is_wide {
                            (p as *mut u16).add(k).write_unaligned(u as u16);
                        } else {
                            *p.add(k) = u as u8;
                        }
                    };
                    let need = units.len() + usize::from(lower != b'c');
                    if need > cap {
                        if legacy_dst.is_some() {
                            // The first element is cleared, but subsequent
                            // characters already stored inside the capacity
                            // remain visible. Never write beyond that capacity.
                            for (k, &u) in units.iter().take(cap).enumerate().skip(1) {
                                write(k, u);
                            }
                        } else {
                            super::errno::set(super::errno::ENOMEM);
                        }
                        if cap > 0 {
                            write(0, 0);
                        }
                        break;
                    }
                    for (k, &u) in units.iter().enumerate() {
                        write(k, u);
                    }
                    if lower != b'c' {
                        write(units.len(), 0);
                    }
                    assigned += 1;
                }
            }
            b'n' => {
                if !suppress {
                    let p = output(args)?;
                    match size {
                        1 => p.write_unaligned(input.pos as u8),
                        2 => (p as *mut u16).write_unaligned(input.pos as u16),
                        8 => (p as *mut u64).write_unaligned(input.pos as u64),
                        _ => (p as *mut u32).write_unaligned(input.pos as u32),
                    }
                }
            }
            _ if legacy && input.peek() == Some(code) => input.bump(),
            _ => {
                log::warn!("scanf: unsupported conversion {:?}", char::from_u32(code));
                break;
            }
        }
    }
    Ok(assigned)
}

unsafe fn scan_string(
    dialect: Dialect,
    wide: bool,
    opts: u64,
    buf: *const u8,
    count: usize,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    if buf.is_null() || fmt.is_null() {
        return invalid(dialect, if wide { "swscanf: NULL" } else { "sscanf: NULL" });
    }
    let mut input = Input::from_mem(wide, buf, count);
    let result = scan(&mut input, fmt, opts, loc, &mut VaList::new(va), dialect);
    finish_scan(dialect, result)
}

unsafe fn scan_reader(
    reader: Reader,
    dialect: Dialect,
    wide: bool,
    opts: u64,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> Result<i32, InvalidOutput> {
    let mut input = Input::from_stream(wide, reader);
    let result = scan(&mut input, fmt, opts, loc, &mut VaList::new(va), dialect);
    input.flush_unget();
    result
}

unsafe fn scan_stream(
    dialect: Dialect,
    wide: bool,
    opts: u64,
    fp: *mut super::stdio::FILE,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    if fp.is_null() || fmt.is_null() {
        return invalid(dialect, if wide { "fwscanf: NULL" } else { "fscanf: NULL" });
    }
    let result = {
        let _lock = super::stdio::Locked::new();
        let reader = Reader::File { fp, cp: super::locale::locale_obj_cp(loc) };
        scan_reader(reader, dialect, wide, opts, fmt, loc, va)
    };
    finish_scan(dialect, result)
}

unsafe fn scan_console(
    dialect: Dialect,
    wide: bool,
    opts: u64,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    if fmt.is_null() || va.is_null() {
        return invalid(dialect, "console scanf: NULL format or argument list");
    }
    let result = {
        let _lock = super::conio::ConsoleLock::acquire();
        scan_reader(Reader::Console, dialect, wide, opts, fmt, loc, va)
    };
    finish_scan(dialect, result)
}

pub unsafe extern "win64" fn __stdio_common_vsscanf(
    opts: u64,
    buf: *const u8,
    count: usize,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    scan_string(Dialect::Ucrt, false, opts, buf, count, fmt, loc, va)
}

pub unsafe extern "win64" fn __stdio_common_vswscanf(
    opts: u64,
    buf: *const u16,
    count: usize,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    scan_string(Dialect::Ucrt, true, opts, buf.cast(), count, fmt.cast(), loc, va)
}

pub unsafe extern "win64" fn __stdio_common_vfscanf(
    opts: u64,
    fp: *mut super::stdio::FILE,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    scan_stream(Dialect::Ucrt, false, opts, fp, fmt, loc, va)
}

pub unsafe extern "win64" fn __stdio_common_vfwscanf(
    opts: u64,
    fp: *mut super::stdio::FILE,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    scan_stream(Dialect::Ucrt, true, opts, fp, fmt.cast(), loc, va)
}

// Win64 argument order from MinGW-w64 conio.h. Unlike FILE input,
// console reads use the application-wide conio state and echo fresh keys.
pub unsafe extern "win64" fn __conio_common_vcscanf(opts: u64, fmt: *const u8, loc: *mut c_void, va: *const u8) -> i32 {
    scan_console(Dialect::Ucrt, false, opts, fmt, loc, va)
}

pub unsafe extern "win64" fn __conio_common_vcwscanf(
    opts: u64,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    scan_console(Dialect::Ucrt, true, opts, fmt.cast(), loc, va)
}

pub(crate) enum LegacyInput {
    String(*const u8, usize),
    Stream(*mut super::stdio::FILE),
    Console,
}

// The pre-UCRT entry points always select the legacy wide conversion
// defaults for UTF-16 input. The UCRT's two choices remain independent.
pub(crate) unsafe fn legacy_scan(
    pre80: bool,
    input: LegacyInput,
    opts: u64,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    let dialect = if pre80 { Dialect::Pre80 } else { Dialect::Msvcr120 };
    if va.is_null() {
        return invalid(dialect, "scanf: NULL va_list");
    }
    let wide = opts & LEGACY_WIDE != 0;
    match input {
        LegacyInput::String(buf, len) => scan_string(dialect, wide, opts, buf, len, fmt, loc, va),
        LegacyInput::Stream(fp) => scan_stream(dialect, wide, opts, fp, fmt, loc, va),
        LegacyInput::Console => scan_console(dialect, wide, opts, fmt, loc, va),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_scan_exports_have_the_win64_va_list_signatures() {
        type Narrow = unsafe extern "win64" fn(u64, *const u8, *mut c_void, *const u8) -> i32;
        type Wide = unsafe extern "win64" fn(u64, *const u16, *mut c_void, *const u8) -> i32;
        let narrow: Narrow = __conio_common_vcscanf;
        let wide: Wide = __conio_common_vcwscanf;
        for (name, ptr) in
            [("__conio_common_vcscanf", narrow as *const ()), ("__conio_common_vcwscanf", wide as *const ())]
        {
            assert_eq!(crate::lookup("ucrtbase.dll", name), Some(ptr));
            assert_eq!(crate::lookup("api-ms-win-crt-conio-l1-1-0.dll", name), Some(ptr));
            assert_eq!(crate::lookup("ucrtbase.dll", &format!("_o_{name}")), Some(ptr));
        }
    }

    #[test]
    fn console_scan_restores_multicharacter_lookahead_without_double_echo() {
        use crate::ucrt::{conio, locale};
        let bytes = b"1,75e+Q";
        let echo = conio::tests::with_console(bytes, || unsafe {
            let mut number = 0f64;
            let mut used = -1i32;
            let args = [&raw mut number as u64, &raw mut used as u64];
            let loc = locale::_create_locale(4, b"de-DE\0".as_ptr());
            assert!(!loc.is_null());
            let n = __conio_common_vcscanf(0, b"%lf%n\0".as_ptr(), loc, args.as_ptr().cast());
            locale::_free_locale(loc);
            assert_eq!((n, number, used), (1, 1.75, 4));
            let mut tail = [0xccu8; 4];
            let args = [tail.as_mut_ptr() as u64, 3];
            let read = || __conio_common_vcscanf(SECURE, b"%3c\0".as_ptr(), std::ptr::null_mut(), args.as_ptr().cast());
            assert_eq!(read(), 1);
            assert_eq!(&tail, b"e+Q\xcc");
            assert_eq!(read(), -1);
        });
        assert_eq!(echo, bytes);
    }

    #[test]
    fn console_scan_wide_default_is_controlled_by_the_option_bit() {
        use crate::ucrt::conio;
        let echo = conio::tests::with_console(b"ab", || unsafe {
            let fmt = [b'%' as u16, b'c' as u16, 0];
            let mut dest = [0xccu8; 4];
            let args = [dest.as_mut_ptr().add(1) as u64, 1];
            let read = |opts| __conio_common_vcwscanf(opts, fmt.as_ptr(), std::ptr::null_mut(), args.as_ptr().cast());
            assert_eq!(read(SECURE), 1);
            assert_eq!(dest, [0xcc, b'a', 0xcc, 0xcc]);
            assert_eq!(read(SECURE | LEGACY_WIDE), 1);
            assert_eq!(dest, [0xcc, b'b', 0, 0xcc]);
        });
        assert_eq!(echo, b"ab");
    }

    #[test]
    fn escaped_wide_literal_must_not_alias_an_ascii_conversion() {
        unsafe {
            let src = [0x0150, b'x' as u16];
            let fmt = [b'%' as u16, 0x0150, b'%' as u16, b'c' as u16, 0];
            let mut out = [0xaaaau16; 4];
            let args = [out.as_mut_ptr() as u64];
            assert_eq!(
                scan_string(
                    Dialect::Msvcr120,
                    true,
                    LEGACY_WIDE,
                    src.as_ptr().cast(),
                    src.len(),
                    fmt.as_ptr().cast(),
                    std::ptr::null_mut(),
                    args.as_ptr().cast()
                ),
                1
            );
            assert_eq!(out, [b'x' as u16, 0xaaaa, 0xaaaa, 0xaaaa]);
        }
    }

    #[test]
    fn legacy_float_grammar_uses_decimal_fields_and_leaves_hex_suffixes_unread() {
        unsafe {
            let mut value = 42.0f64;
            let mut used = -1i32;
            let mut next = 0u8;
            let args = [&raw mut value as u64, &raw mut used as u64, &raw mut next as u64];
            let run = |dialect, src: &[u8], fmt: &[u8]| {
                scan_string(
                    dialect,
                    false,
                    0,
                    src.as_ptr(),
                    src.len(),
                    fmt.as_ptr(),
                    std::ptr::null_mut(),
                    args.as_ptr().cast(),
                )
            };
            for dialect in [Dialect::Pre80, Dialect::Msvcr120] {
                value = 42.0;
                used = -1;
                for text in [b"INF!".as_slice(), b"nan", b"infinity"] {
                    assert_eq!(run(dialect, text, b"%lf%n\0"), 0);
                    assert_eq!((value, used), (42.0, -1));
                }
                assert_eq!(run(dialect, b"-0X1p3!", b"%lf%n%c\0"), 2);
                assert_eq!((value.to_bits(), used, next), ((-0.0f64).to_bits(), 2, b'X'));
                assert_eq!(run(dialect, b"125D-2!", b"%lf%n%c\0"), 2);
                assert_eq!((value, used, next), (1.25, 6, b'!'));

                // Unsupported conversion letters are ordinary characters
                // in the old format grammar. None consumes a destination.
                assert_eq!(run(dialect, b"aAF7!", b"%a%A%F%lf%n%c\0"), 2);
                assert_eq!((value, used, next), (7.0, 4, b'!'));
                for fmt in [b"%la\0", b"%lA\0", b"%lF\0"] {
                    assert_eq!(run(dialect, b"8", fmt), 0);
                    assert_eq!(value, 7.0);
                }
            }
            assert_eq!(run(Dialect::Ucrt, b"-0X1p3!", b"%la%n%c\0"), 2);
            assert_eq!((value, used, next), (-8.0, 6, b'!'));
            assert_eq!(run(Dialect::Ucrt, b"nan", b"%lf%n\0"), 1);
            assert!(value.is_nan());
            assert_eq!(used, 3);
        }
    }

    #[test]
    fn legacy_first_read_distinguishes_empty_format_from_empty_input() {
        unsafe {
            for dialect in [Dialect::Pre80, Dialect::Msvcr120] {
                let mut count = -1i32;
                let args = [&raw mut count as u64];
                let run = |len, fmt: &[u8]| {
                    scan_string(
                        dialect,
                        false,
                        0,
                        b"x".as_ptr(),
                        len,
                        fmt.as_ptr(),
                        std::ptr::null_mut(),
                        args.as_ptr().cast(),
                    )
                };
                assert_eq!(run(0, b"\0"), 0);
                assert_eq!(run(0, b" \0"), -1);
                assert_eq!(run(0, b"%n\0"), -1);
                assert_eq!(count, -1);
                assert_eq!(run(1, b"%n\0"), 0);
                assert_eq!(count, 0);
                assert_eq!(run(1, b"%*c%n\0"), 0);
                assert_eq!(count, 1);
            }
        }
    }

    #[test]
    fn suppressed_scanset_consumes_no_secure_capacity_or_destination() {
        unsafe {
            let mut line = vec![b'x'; 4096];
            line.extend_from_slice(b":15");
            let mut used = -1i32;
            let mut number = -1i32;
            let args = [&raw mut used as u64, &raw mut number as u64];
            for dialect in [Dialect::Pre80, Dialect::Msvcr120, Dialect::Ucrt] {
                let result = scan_string(
                    dialect,
                    false,
                    SECURE,
                    line.as_ptr(),
                    line.len(),
                    b"%*[^:]%n:%d\0".as_ptr(),
                    std::ptr::null_mut(),
                    args.as_ptr().cast(),
                );
                assert_eq!((result, used, number), (1, 4096, 15));
                used = -1;
                number = -1;
            }
        }
    }

    #[test]
    fn legacy_scanset_leading_bracket_is_a_literal_before_range_parsing() {
        unsafe {
            let mut out = [0xccu8; 10];
            let mut next = 0u8;
            let args = [out.as_mut_ptr().add(1) as u64, 7, &raw mut next as u64, 1];
            let src = b"]-zaw!";
            for dialect in [Dialect::Pre80, Dialect::Msvcr120] {
                out.fill(0xcc);
                assert_eq!(
                    scan_string(
                        dialect,
                        false,
                        SECURE,
                        src.as_ptr(),
                        src.len(),
                        b"%[]-z]%c\0".as_ptr(),
                        std::ptr::null_mut(),
                        args.as_ptr().cast()
                    ),
                    2
                );
                assert_eq!(&out[..6], b"\xcc]-z\0\xcc");
                assert_eq!(next, b'a');
            }
        }
    }

    #[test]
    fn legacy_pointer_format_is_not_an_option_on_modern_ucrt() {
        unsafe {
            let mut value = u64::MAX;
            let mut used = -1i32;
            let args = [&raw mut value as u64, &raw mut used as u64];
            let va = args.as_ptr().cast();
            let buf = b"0x12Ab\0".as_ptr();
            let fmt = b"%p%n\0".as_ptr();
            let loc = std::ptr::null_mut();
            for opts in [0, LEGACY_WIDE, 4] {
                assert_eq!(__stdio_common_vsscanf(opts, buf, 6, fmt, loc, va), 1);
                assert_eq!((value, used), (0x12ab, 6));
                assert_eq!(__stdio_common_vsscanf(opts, buf, 6, b"%P\0".as_ptr(), loc, va), 0);
            }
            assert_eq!(scan_string(Dialect::Msvcr120, false, 0, buf, 6, fmt, loc, va), 1);
            assert_eq!((value, used), (0, 1));
            let hex = b"ABCD0123456789EF\0".as_ptr();
            assert_eq!(scan_string(Dialect::Msvcr120, false, 0, hex, 16, b"%P%n\0".as_ptr(), loc, va), 1);
            assert_eq!((value, used), (0xabcd0123456789ef, 16));
            value = 0;
            assert_eq!(scan_string(Dialect::Msvcr120, false, 0, buf, 6, b"%x%n\0".as_ptr(), loc, va), 1);
            assert_eq!((value, used), (0x12ab, 6));
        }
    }

    #[test]
    fn legacy_short_character_field_retains_the_written_tail_and_stops_reading() {
        unsafe {
            use crate::ucrt::stdio;
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            let bytes = b"123XYZ";
            assert_eq!(stdio::fwrite(bytes.as_ptr().cast(), 1, bytes.len(), fp), bytes.len());
            stdio::rewind(fp);
            let mut dest = [0xaau8; 4];
            let args = [dest.as_mut_ptr().add(1) as u64, 2];
            let n = scan_stream(
                Dialect::Msvcr120,
                false,
                SECURE,
                fp,
                b"%5c\0".as_ptr(),
                std::ptr::null_mut(),
                args.as_ptr().cast(),
            );
            let next = stdio::fgetc(fp);
            assert_eq!(stdio::fclose(fp), 0);
            assert_eq!(n, 0);
            assert_eq!(dest, [0xaa, 0, b'2', 0xaa]);
            assert_eq!(next, b'X' as i32);
        }
    }

    #[test]
    fn legacy_width_digits_can_straddle_the_length_modifier_without_wrapping() {
        unsafe {
            let mut value = 0xcafe0000u32;
            let args = [&raw mut value as u64];
            let read = |fmt: &[u8]| {
                scan_string(
                    Dialect::Msvcr120,
                    false,
                    0,
                    b"12345678\0".as_ptr(),
                    8,
                    fmt.as_ptr(),
                    std::ptr::null_mut(),
                    args.as_ptr().cast(),
                )
            };
            assert_eq!(read(b"%h02d\0"), 1);
            assert_eq!(value, 0xcafe000c);
            assert_eq!(read(b"%2h0d\0"), 1);
            assert_eq!(value, 0xcafe614e);
            assert_eq!(read(b"%18446744073709551616d\0"), 0);
            assert_eq!(value, 0xcafe614e);
        }
    }

    #[test]
    fn versioned_integer_targets_keep_their_win64_widths() {
        unsafe {
            let mut out = [0xccu8; 10];
            let slots = [out.as_mut_ptr().add(1) as u64];
            let read = |dialect, text: &[u8], fmt: &[u8]| {
                scan_string(
                    dialect,
                    false,
                    0,
                    text.as_ptr(),
                    text.len(),
                    fmt.as_ptr(),
                    std::ptr::null_mut(),
                    slots.as_ptr().cast(),
                )
            };
            for dialect in [Dialect::Pre80, Dialect::Msvcr120] {
                out.fill(0xcc);
                assert_eq!(read(dialect, b"12345678", b"%hhd\0"), 1);
                assert_eq!(out, [0xcc, 0x4e, 0x61, 0xbc, 0, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);

                // The accumulator in the older CRT is an unsigned 64-bit
                // integer. High bits wrap before sign handling or narrowing.
                assert_eq!(read(dialect, b"-18446744073709551618", b"%I64u\0"), 1);
                assert_eq!(out, [0xcc, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xcc]);
                assert_eq!(read(dialect, b"0x1000000000000000a", b"%llx\0"), 1);
                assert_eq!(out, [0xcc, 10, 0, 0, 0, 0, 0, 0, 0, 0xcc]);
            }

            out.fill(0xcc);
            assert_eq!(read(Dialect::Ucrt, b"12345678", b"%hhd\0"), 1);
            assert_eq!(out, [0xcc, 0x4e, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
            assert_eq!(read(Dialect::Msvcr120, b"123", b"%zd\0"), 0);
            assert_eq!(out[1], 0x4e);
            assert_eq!(read(Dialect::Pre80, b"123", b"%zd\0"), 1);
            assert_eq!(out, [0xcc, 123, 0, 0, 0, 0, 0, 0, 0, 0xcc]);
        }
    }

    #[test]
    fn legacy_wide_whitespace_and_empty_input_are_distinct() {
        unsafe {
            let mut out = [0xffffu16; 2];
            let slots = [out.as_mut_ptr() as u64];
            let fmt = [b'%' as u16, b's' as u16, 0];
            let blank = [b' ' as u16, b'\t' as u16];
            let read = |dialect, len| {
                scan_string(
                    dialect,
                    true,
                    LEGACY_WIDE,
                    blank.as_ptr().cast(),
                    len,
                    fmt.as_ptr().cast(),
                    std::ptr::null_mut(),
                    slots.as_ptr().cast(),
                )
            };
            assert_eq!(read(Dialect::Pre80, 0), -1);
            assert_eq!(read(Dialect::Pre80, blank.len()), 0);
            assert_eq!(read(Dialect::Msvcr120, blank.len()), -1);
            assert_eq!(read(Dialect::Ucrt, blank.len()), -1);
            assert_eq!(out, [0xffff; 2]);
        }
    }

    #[test]
    fn legacy_secure_word_overflow_stops_at_the_first_capacity_failure() {
        unsafe {
            use crate::ucrt::stdio;
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            let bytes = b"1234567";
            assert_eq!(stdio::fwrite(bytes.as_ptr().cast(), 1, bytes.len(), fp), bytes.len());
            stdio::rewind(fp);
            let mut dst = [0xaau8; 5];
            let slots = [dst.as_mut_ptr().add(1) as u64, 3];
            let n = scan_stream(
                Dialect::Pre80,
                false,
                SECURE,
                fp,
                b"%s\0".as_ptr(),
                std::ptr::null_mut(),
                slots.as_ptr().cast(),
            );
            let next = stdio::fgetc(fp);
            assert_eq!(stdio::fclose(fp), 0);
            assert_eq!((n, next), (0, b'4' as i32));
            assert_eq!(dst, [0xaa, 0, b'2', b'3', 0xaa]);
        }
    }

    #[test]
    fn wide_word_and_format_whitespace_use_wide_ctype() {
        unsafe {
            let src: Vec<u16> = "\u{3000}猫\u{00a0}12".encode_utf16().collect();
            let fmt: Vec<u16> = "%s\u{3000}%d%n\0".encode_utf16().collect();
            for dialect in [Dialect::Ucrt, Dialect::Msvcr120, Dialect::Pre80] {
                let mut word = [0xffffu16; 6];
                let mut n = -1i32;
                let mut used = -1i32;
                let slots = [word.as_mut_ptr() as u64, 2, &raw mut n as u64, &raw mut used as u64];
                let read = scan_string(
                    dialect,
                    true,
                    SECURE | LEGACY_WIDE,
                    src.as_ptr().cast(),
                    src.len(),
                    fmt.as_ptr().cast(),
                    std::ptr::null_mut(),
                    slots.as_ptr().cast(),
                );
                assert_eq!((read, n, used), (2, 12, 5));
                assert_eq!(word, ['猫' as u16, 0, 0xffff, 0xffff, 0xffff, 0xffff]);
            }
        }
    }

    #[test]
    fn suppressed_cross_encoding_fields_keep_output_width_and_input_count_distinct() {
        use crate::ucrt::{errno, locale};
        unsafe {
            let prior = errno::get();
            let loc = locale::_create_locale(2, b"de-DE.utf8\0".as_ptr());
            assert!(!loc.is_null());
            // Six UTF-8 bytes become three UTF-16 units. Suppressed fields
            // still convert and check the field width without taking a size.
            let input = "é😀x17\0";
            let mut used = -1i32;
            let mut number = -1i32;
            let slots = [&raw mut used as u64, &raw mut number as u64];
            let va = slots.as_ptr().cast();
            let count = __stdio_common_vsscanf(
                SECURE,
                input.as_ptr(),
                usize::MAX,
                b"%*3l[^:]%nx%d\0".as_ptr(),
                loc,
                va,
            );
            assert_eq!((count, used, number), (1, 6, 17));
            let wide: Vec<u16> = input.encode_utf16().collect();
            let fmt: Vec<u16> = "%*6h[^:]%nx%d\0".encode_utf16().collect();
            used = -1;
            number = -1;
            let count = __stdio_common_vswscanf(
                SECURE | LEGACY_WIDE,
                wide.as_ptr(),
                usize::MAX,
                fmt.as_ptr(),
                loc,
                va,
            );
            assert_eq!((count, used, number), (1, 3, 17));
            used = -1;
            errno::set(0);
            let count = __stdio_common_vsscanf(
                SECURE,
                b"x\xff\0".as_ptr(),
                usize::MAX,
                b"%*2lc%n\0".as_ptr(),
                loc,
                va,
            );
            let error = errno::get();
            locale::_free_locale(loc);
            errno::set(prior);
            assert_eq!((count, used, error), (0, -1, errno::EILSEQ));
        }
    }

    #[test]
    fn wide_file_lookahead_preserves_a_utf8_delimiter_for_byte_reads() {
        use crate::ucrt::{locale, stdio};
        unsafe {
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            assert!(stdio::_setmode(stdio::_fileno(fp), stdio::O_TEXT) >= 0);
            let loc = locale::_create_locale(2, b"de-DE.utf8\0".as_ptr());
            assert!(!loc.is_null());
            let text = "42😀!".as_bytes();
            assert_eq!(stdio::fwrite(text.as_ptr().cast(), 1, text.len(), fp), text.len());
            stdio::rewind(fp);
            let fmt = [b'%' as u16, b'd' as u16, 0];
            let mut number = -1i32;
            let slots = [&raw mut number as u64];
            let n = __stdio_common_vfwscanf(LEGACY_WIDE, fp, fmt.as_ptr(), loc, slots.as_ptr().cast());
            let tail = std::array::from_fn::<_, 5, _>(|_| stdio::fgetc(fp) as u8);
            let end = stdio::fgetc(fp);
            locale::_free_locale(loc);
            assert_eq!(stdio::fclose(fp), 0);
            assert_eq!((n, number, end), (1, 42, -1));
            assert_eq!(&tail, &text[2..]);
        }
    }

    #[test]
    fn sscanf_basic() {
        unsafe {
            let mut a: i32 = 0;
            let mut b: u64 = 0;
            let mut f: f32 = 0.0;
            let mut d: f64 = 0.0;
            let mut s = [0u8; 16];
            let args: [u64; 6] = [
                &mut a as *mut _ as u64,
                &mut b as *mut _ as u64,
                &mut f as *mut _ as u64,
                &mut d as *mut _ as u64,
                s.as_mut_ptr() as u64,
                16,
            ];
            let input = b"-42 0x1F 1.5 2.25e1 word rest\0";
            let fmt = b"%d %llx %f %lf %s\0";
            let n = __stdio_common_vsscanf(SECURE, input.as_ptr(), usize::MAX, fmt.as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8);
            assert_eq!(n, 5);
            assert_eq!((a, b, f, d), (-42, 0x1F, 1.5, 22.5));
            assert_eq!(&s[..5], b"word\0");
            let n = __stdio_common_vsscanf(0, b"\0".as_ptr(), usize::MAX, fmt.as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8);
            assert_eq!(n, -1);
            let mut x: i32 = 0;
            let mut y: i32 = 0;
            let args2: [u64; 2] = [&mut x as *mut _ as u64, &mut y as *mut _ as u64];
            let n = __stdio_common_vsscanf(0, b"10x20\0".as_ptr(), usize::MAX, b"%dx%d\0".as_ptr(), std::ptr::null_mut(), args2.as_ptr() as *const u8);
            assert_eq!((n, x, y), (2, 10, 20));

            // LC_NUMERIC = de-DE uses ',' in sscanf/swscanf float conversions.
            let loc_de = crate::ucrt::locale::_create_locale(4 /* LC_NUMERIC */, b"de-DE\0".as_ptr());
            assert!(!loc_de.is_null());
            let mut df: f64 = 0.0;
            let args_de: [u64; 1] = [&mut df as *mut _ as u64];
            let n = __stdio_common_vsscanf(0, b"1,75\0".as_ptr(), usize::MAX, b"%lf\0".as_ptr(), loc_de, args_de.as_ptr() as *const u8);
            assert_eq!((n, df), (1, 1.75));
            crate::ucrt::locale::_free_locale(loc_de);

            // LC_CTYPE = de-DE (CP1252) & ja-JP (CP932) apply to cross-width %ls/%hs/%lc conversions.
            let loc_de_ct = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"de-DE\0".as_ptr());
            assert!(!loc_de_ct.is_null());
            let mut wbuf = [0u16; 16];
            let cp1252_in: [u8; 3] = [0xE4, 0x80, 0];
            let args_w = [wbuf.as_mut_ptr() as u64];
            assert_eq!(
                __stdio_common_vsscanf(0, cp1252_in.as_ptr(), usize::MAX, b"%ls\0".as_ptr(), loc_de_ct, args_w.as_ptr() as *const u8),
                1
            );
            assert_eq!(&wbuf[..3], &[0x00E4, 0x20AC, 0]);

            let wide_in: Vec<u16> = "ä€\0".encode_utf16().collect();
            let fmt_hs: Vec<u16> = "%hs\0".encode_utf16().collect();
            let mut nbuf = [0u8; 16];
            let args_n = [nbuf.as_mut_ptr() as u64];
            assert_eq!(
                __stdio_common_vswscanf(0, wide_in.as_ptr(), usize::MAX, fmt_hs.as_ptr(), loc_de_ct, args_n.as_ptr() as *const u8),
                1
            );
            assert_eq!(&nbuf[..3], &[0xE4, 0x80, 0]);
            crate::ucrt::locale::_free_locale(loc_de_ct);

            let loc_ja_ct = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"ja-JP\0".as_ptr());
            assert!(!loc_ja_ct.is_null());
            let mut wc = 0u16;
            let cp932_in: [u8; 3] = [0x82, 0xA0, 0];
            let args_wc = [&mut wc as *mut u16 as u64];
            assert_eq!(
                __stdio_common_vsscanf(0, cp932_in.as_ptr(), usize::MAX, b"%lc\0".as_ptr(), loc_ja_ct, args_wc.as_ptr() as *const u8),
                1
            );
            assert_eq!(wc, 0x3042);
            let wide_ja: Vec<u16> = "あ\0".encode_utf16().collect();
            assert_eq!(
                __stdio_common_vswscanf(0, wide_ja.as_ptr(), usize::MAX, fmt_hs.as_ptr(), loc_ja_ct, args_n.as_ptr() as *const u8),
                1
            );
            assert_eq!(&nbuf[..3], &[0x82, 0xA0, 0]);
            // Wide -> narrow %hc must reject 2-byte CP932 char instead of overflowing 1-byte dest.
            let mut ncan = [0xAAu8, 0xEF];
            let fmt_hc: Vec<u16> = "%hc\0".encode_utf16().collect();
            let fmt_2hc: Vec<u16> = "%2hc\0".encode_utf16().collect();
            let args_ncan = [ncan.as_mut_ptr() as u64];
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vswscanf(0, wide_ja.as_ptr(), usize::MAX, fmt_hc.as_ptr(), loc_ja_ct, args_ncan.as_ptr() as *const u8),
                0
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EILSEQ);
            assert_eq!(ncan, [0xAA, 0xEF]);
            let mut ncan2 = [0u8, 0, 0xEF];
            let args_ncan2 = [ncan2.as_mut_ptr() as u64];
            assert_eq!(
                __stdio_common_vswscanf(0, wide_ja.as_ptr(), usize::MAX, fmt_2hc.as_ptr(), loc_ja_ct, args_ncan2.as_ptr() as *const u8),
                1
            );
            assert_eq!(ncan2, [0x82, 0xA0, 0xEF]);
            crate::ucrt::locale::_free_locale(loc_ja_ct);

            // UTF-8 supplementary scalar ("😀" = 2 UTF-16 surrogates) must not overflow %lc (1 wchar_t).
            let loc_u8 = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"de-DE.utf8\0".as_ptr());
            assert!(!loc_u8.is_null());
            let emoji = "😀\0";
            let mut wcan = [0xAAAAu16, 0xBEEF];
            let args_wcan = [wcan.as_mut_ptr() as u64];
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vsscanf(0, emoji.as_ptr(), usize::MAX, b"%lc\0".as_ptr(), loc_u8, args_wcan.as_ptr() as *const u8),
                0
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EILSEQ);
            assert_eq!(wcan, [0xAAAA, 0xBEEF]);

            // %2lc fits the 2 UTF-16 surrogate units cleanly without touching the trailing canary.
            let mut wcan2 = [0u16, 0, 0xBEEF];
            let args_wcan2 = [wcan2.as_mut_ptr() as u64];
            assert_eq!(
                __stdio_common_vsscanf(0, emoji.as_ptr(), usize::MAX, b"%2lc\0".as_ptr(), loc_u8, args_wcan2.as_ptr() as *const u8),
                1
            );
            assert_eq!(wcan2, [0xD83D, 0xDE00, 0xBEEF]);

            // %2lc on "a😀" rejects instead of overwriting past 2 wchar_t slots.
            let a_emoji = "a😀\0";
            let mut wcan3 = [0xAAAAu16, 0xBBBB, 0xBEEF];
            let args_wcan3 = [wcan3.as_mut_ptr() as u64];
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vsscanf(0, a_emoji.as_ptr(), usize::MAX, b"%2lc\0".as_ptr(), loc_u8, args_wcan3.as_ptr() as *const u8),
                0
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EILSEQ);
            assert_eq!(wcan3, [0xAAAA, 0xBBBB, 0xBEEF]);

            // %2ls on "a😀" stores only L"a\0" (1 unit <= 2) and leaves "😀" unconsumed.
            let mut wcan4 = [0xAAAAu16, 0xBBBB, 0xCCCC, 0xBEEF];
            let args_wcan4 = [wcan4.as_mut_ptr() as u64];
            assert_eq!(
                __stdio_common_vsscanf(0, a_emoji.as_ptr(), usize::MAX, b"%2ls\0".as_ptr(), loc_u8, args_wcan4.as_ptr() as *const u8),
                1
            );
            assert_eq!(&wcan4[..2], &[b'a' as u16, 0]);
            assert_eq!(wcan4[3], 0xBEEF);

            // %1ls on "😀" fails cleanly without overflowing.
            let mut wcan5 = [0xAAAAu16, 0xBEEF];
            let args_wcan5 = [wcan5.as_mut_ptr() as u64];
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vsscanf(0, emoji.as_ptr(), usize::MAX, b"%1ls\0".as_ptr(), loc_u8, args_wcan5.as_ptr() as *const u8),
                0
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EILSEQ);
            assert_eq!(wcan5, [0xAAAA, 0xBEEF]);
            crate::ucrt::locale::_free_locale(loc_u8);
        }
    }

    #[test]
    fn vfscanf_stream_roundtrip_and_pushback() {
        unsafe {
            use crate::ucrt::stdio;

            // Helper: populate a temporary binary stream and rewind to 0.
            let make_stream = |bytes: &[u8]| -> *mut stdio::FILE {
                let fp = stdio::tmpfile();
                assert!(!fp.is_null());
                if !bytes.is_empty() {
                    let nw = stdio::fwrite(bytes.as_ptr().cast(), 1, bytes.len(), fp);
                    assert_eq!(nw, bytes.len());
                }
                stdio::rewind(fp);
                fp
            };

            // Install a scoped no-op invalid-parameter handler so NULL-arg checks return -1 + EINVAL
            // rather than fast-failing the test process.
            unsafe extern "win64" fn noop_iph(
                _: *const u16,
                _: *const u16,
                _: *const u16,
                _: u32,
                _: usize,
            ) {}
            struct IphGuard(usize);
            impl Drop for IphGuard {
                fn drop(&mut self) {
                    unsafe {
                        crate::ucrt::runtime::_set_invalid_parameter_handler(self.0);
                    }
                }
            }
            let _iph = IphGuard(crate::ucrt::runtime::_set_invalid_parameter_handler(
                noop_iph as *const () as usize,
            ));

            // Null stream or null format returns EOF (-1) and sets EINVAL.
            let dummy_args = [0u64; 1];
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    std::ptr::null_mut(),
                    b"%d\0".as_ptr(),
                    std::ptr::null_mut(),
                    dummy_args.as_ptr() as *const u8,
                ),
                -1
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EINVAL);

            let fp = make_stream(b"  -42 0x2A 3.5 token [abc]123rest");
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    fp,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    dummy_args.as_ptr() as *const u8,
                ),
                -1
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EINVAL);

            // Null output pointer returns -1 + EINVAL without crashing.
            let fp_null_out = make_stream(b"123");
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    fp_null_out,
                    b"%d\0".as_ptr(),
                    std::ptr::null_mut(),
                    dummy_args.as_ptr() as *const u8,
                ),
                -1
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EINVAL);
            stdio::fclose(fp_null_out);

            // Scan into unaligned output buffers with SECURE flag + %n + %[ set.
            let mut raw = [0u8; 64];
            let p_int = raw.as_mut_ptr().add(1);
            let p_hex = raw.as_mut_ptr().add(7);
            let p_dbl = raw.as_mut_ptr().add(17);
            let p_str = raw.as_mut_ptr().add(27);
            let p_set = raw.as_mut_ptr().add(40);
            let p_n = raw.as_mut_ptr().add(49);
            assert!(!(p_int as *const i32).is_aligned());
            assert!(!(p_hex as *const u64).is_aligned());
            assert!(!(p_dbl as *const f64).is_aligned());
            assert!(!(p_n as *const i16).is_aligned());

            let args: [u64; 8] = [
                p_int as u64,
                p_hex as u64,
                p_dbl as u64,
                p_str as u64,
                12,
                p_set as u64,
                8,
                p_n as u64,
            ];
            let n = __stdio_common_vfscanf(
                SECURE,
                fp,
                b"%d %llx %lf %s [%[a-z]]%hn\0".as_ptr(),
                std::ptr::null_mut(),
                args.as_ptr() as *const u8,
            );
            assert_eq!(n, 5);
            assert_eq!((p_int as *const i32).read_unaligned(), -42);
            assert_eq!((p_hex as *const u64).read_unaligned(), 0x2A);
            assert_eq!((p_dbl as *const f64).read_unaligned(), 3.5);
            assert_eq!(std::slice::from_raw_parts(p_str, 6), b"token\0");
            assert_eq!(std::slice::from_raw_parts(p_set, 4), b"abc\0");
            assert_eq!((p_n as *const i16).read_unaligned(), 26);
            // Next unconsumed byte after ']' is '1', followed by "23rest".
            let mut tail = [0u8; 7];
            for b in &mut tail {
                let c = stdio::fgetc(fp);
                assert!(c >= 0);
                *b = c as u8;
            }
            assert_eq!(&tail, b"123rest");
            assert_eq!(stdio::fgetc(fp), -1);
            assert_ne!(stdio::feof(fp), 0);
            stdio::fclose(fp);

            // Multi-byte float lookahead backtrack ("1.5e+x") must push back "e+x" in exact order.
            let fp_bt = make_stream(b"1.5e+x");
            let mut fv: f64 = 0.0;
            let args_bt = [&mut fv as *mut f64 as u64];
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    fp_bt,
                    b"%lf\0".as_ptr(),
                    std::ptr::null_mut(),
                    args_bt.as_ptr() as *const u8,
                ),
                1
            );
            assert_eq!(fv, 1.5);
            assert_eq!(stdio::fgetc(fp_bt), b'e' as i32);
            assert_eq!(stdio::fgetc(fp_bt), b'+' as i32);
            assert_eq!(stdio::fgetc(fp_bt), b'x' as i32);
            assert_eq!(stdio::fgetc(fp_bt), -1);
            stdio::fclose(fp_bt);

            // Matching failure returns 0 (not EOF) and leaves the offending byte in the stream.
            let fp_mf = make_stream(b"xyz");
            let mut iv = 777i32;
            let args_mf = [&mut iv as *mut i32 as u64];
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    fp_mf,
                    b"%d\0".as_ptr(),
                    std::ptr::null_mut(),
                    args_mf.as_ptr() as *const u8,
                ),
                0
            );
            assert_eq!(iv, 777);
            assert_eq!(stdio::fgetc(fp_mf), b'x' as i32);
            stdio::fclose(fp_mf);

            // Reading to EOF without trailing bytes preserves feof(fp) == 1; empty/EOF returns -1.
            let fp_eof = make_stream(b"99");
            let mut iv2 = 0i32;
            let args_eof = [&mut iv2 as *mut i32 as u64];
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    fp_eof,
                    b"%d\0".as_ptr(),
                    std::ptr::null_mut(),
                    args_eof.as_ptr() as *const u8,
                ),
                1
            );
            assert_eq!(iv2, 99);
            assert_ne!(stdio::feof(fp_eof), 0);
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    fp_eof,
                    b"%d\0".as_ptr(),
                    std::ptr::null_mut(),
                    args_eof.as_ptr() as *const u8,
                ),
                -1
            );
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    fp_eof,
                    b"%%\0".as_ptr(),
                    std::ptr::null_mut(),
                    args_eof.as_ptr() as *const u8,
                ),
                -1
            );
            stdio::fclose(fp_eof);

            // Explicit LC_NUMERIC = de-DE uses ',' decimal separator on FILE* streams.
            let loc_de = crate::ucrt::locale::_create_locale(4 /* LC_NUMERIC */, b"de-DE\0".as_ptr());
            assert!(!loc_de.is_null());
            let fp_de = make_stream(b"2,25!");
            let mut df = 0.0f64;
            let args_de = [&mut df as *mut f64 as u64];
            assert_eq!(
                __stdio_common_vfscanf(
                    0,
                    fp_de,
                    b"%lf\0".as_ptr(),
                    loc_de,
                    args_de.as_ptr() as *const u8,
                ),
                1
            );
            assert_eq!(df, 2.25);
            assert_eq!(stdio::fgetc(fp_de), b'!' as i32);
            stdio::fclose(fp_de);
            crate::ucrt::locale::_free_locale(loc_de);

            // Verify API-set resolution for both new UCRT exports.
            assert!(crate::lookup("api-ms-win-crt-stdio-l1-1-0.dll", "__stdio_common_vfscanf").is_some());
            assert!(crate::lookup("api-ms-win-crt-stdio-l1-1-0.dll", "__stdio_common_vfwscanf").is_some());
        }
    }

    #[test]
    fn vfwscanf_stream_roundtrip_unicode_and_locale() {
        unsafe {
            use crate::ucrt::stdio;

            // Narrow CP1252 file scanned via __stdio_common_vfwscanf with explicit de-DE _locale_t.
            let loc_de_ct = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"de-DE\0".as_ptr());
            assert!(!loc_de_ct.is_null());
            let fp_cp1252 = stdio::tmpfile();
            assert!(!fp_cp1252.is_null());
            assert!(stdio::_setmode(stdio::_fileno(fp_cp1252), stdio::O_TEXT) >= 0);
            let raw_1252: &[u8] = &[b'7', b' ', 0xE4, 0x80, b' ', b'Z']; // "7 ä€ Z" in CP1252
            assert_eq!(stdio::fwrite(raw_1252.as_ptr().cast(), 1, raw_1252.len(), fp_cp1252), raw_1252.len());
            stdio::rewind(fp_cp1252);

            // Unaligned wide format string (odd byte offset).
            let fmt_units: Vec<u16> = "%d %ls\0".encode_utf16().collect();
            let mut raw_fmt = vec![0xAAu8; fmt_units.len() * 2 + 3];
            let odd_fmt = raw_fmt.as_mut_ptr().add(1) as *mut u16;
            assert!(!odd_fmt.is_aligned());
            for (i, &u) in fmt_units.iter().enumerate() {
                odd_fmt.add(i).write_unaligned(u);
            }

            let mut iv = 0i32;
            let mut wbuf = [0u16; 8];
            let args: [u64; 3] = [&mut iv as *mut i32 as u64, wbuf.as_mut_ptr() as u64, 8];
            assert_eq!(
                __stdio_common_vfwscanf(
                    SECURE,
                    fp_cp1252,
                    odd_fmt,
                    loc_de_ct,
                    args.as_ptr() as *const u8,
                ),
                2
            );
            assert_eq!(iv, 7);
            assert_eq!(&wbuf[..3], &[0x00E4, 0x20AC, 0]);
            // Lookahead space before 'Z' was pushed back cleanly.
            assert_eq!(stdio::fgetc(fp_cp1252), b' ' as i32);
            assert_eq!(stdio::fgetc(fp_cp1252), b'Z' as i32);
            stdio::fclose(fp_cp1252);
            crate::ucrt::locale::_free_locale(loc_de_ct);

            // Unicode (_O_U16TEXT) stream with lookahead backtrack pushes back UTF-16LE units cleanly.
            let fp_u16 = stdio::tmpfile();
            assert!(!fp_u16.is_null());
            let u16_units: Vec<u16> = "1.25e+Q".encode_utf16().collect();
            let mut le_bytes = Vec::with_capacity(u16_units.len() * 2);
            for u in &u16_units {
                le_bytes.extend_from_slice(&u.to_le_bytes());
            }
            assert_eq!(stdio::fwrite(le_bytes.as_ptr().cast(), 1, le_bytes.len(), fp_u16), le_bytes.len());
            stdio::rewind(fp_u16);
            let fd = stdio::_fileno(fp_u16);
            assert!(stdio::_setmode(fd, 0x0002_0000 /* _O_U16TEXT */) >= 0);

            let fmt_f: Vec<u16> = "%lf\0".encode_utf16().collect();
            let mut fv = 0.0f64;
            let args_f = [&mut fv as *mut f64 as u64];
            assert_eq!(
                __stdio_common_vfwscanf(
                    0,
                    fp_u16,
                    fmt_f.as_ptr(),
                    std::ptr::null_mut(),
                    args_f.as_ptr() as *const u8,
                ),
                1
            );
            assert_eq!(fv, 1.25);
            assert_eq!(stdio::fgetwc(fp_u16), b'e' as u32);
            assert_eq!(stdio::fgetwc(fp_u16), b'+' as u32);
            assert_eq!(stdio::fgetwc(fp_u16), b'Q' as u32);
            assert_eq!(stdio::fgetwc(fp_u16), WEOF);
            stdio::fclose(fp_u16);
        }
    }

    #[test]
    fn vfscanf_concurrent_readers_serialize_stream_tokens() {
        unsafe {
            use crate::ucrt::stdio;

            const COUNT: usize = 200;
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            let mut payload = String::new();
            for i in 0..COUNT {
                payload.push_str(&format!("{:05}:{:05}\n", i, i * 3 + 7));
            }
            assert_eq!(
                stdio::fwrite(payload.as_ptr().cast(), 1, payload.len(), fp),
                payload.len()
            );
            stdio::rewind(fp);

            let fp_addr = fp as usize;
            let mut handles = Vec::new();
            for _ in 0..4 {
                handles.push(std::thread::spawn(move || {
                    let mut pairs = Vec::new();
                    loop {
                        let mut a: i32 = -1;
                        let mut b: i32 = -1;
                        let args: [u64; 2] = [
                            &mut a as *mut i32 as u64,
                            &mut b as *mut i32 as u64,
                        ];
                        let n = __stdio_common_vfscanf(
                            0,
                            fp_addr as *mut stdio::FILE,
                            b"%d:%d\0".as_ptr(),
                            std::ptr::null_mut(),
                            args.as_ptr() as *const u8,
                        );
                        if n == -1 {
                            break;
                        }
                        assert_eq!(n, 2, "concurrent vfscanf corrupted a token pair");
                        pairs.push((a, b));
                    }
                    pairs
                }));
            }

            let mut all = Vec::with_capacity(COUNT);
            for h in handles {
                all.extend(h.join().unwrap());
            }
            all.sort_unstable();
            assert_eq!(all.len(), COUNT);
            for (i, &(a, b)) in all.iter().enumerate() {
                assert_eq!((a, b), (i as i32, (i * 3 + 7) as i32));
            }
            stdio::fclose(fp);
        }
    }

    #[test]
    fn sscanf_float_incomplete_exponent_and_infinity_edge_cases() {
        unsafe {
            let mut d: f64 = 99.0;
            let mut n: i32 = -1;
            let args: [u64; 2] = [&mut d as *mut f64 as u64, &mut n as *mut i32 as u64];

            // Incomplete exponent at EOF or count boundary returns EOF (-1) before first conversion.
            assert_eq!(
                __stdio_common_vsscanf(0, b"1e\0".as_ptr(), usize::MAX, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                -1
            );
            assert_eq!(
                __stdio_common_vsscanf(0, b"1e \0".as_ptr(), 2, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                -1
            );
            assert_eq!(
                __stdio_common_vsscanf(0, b"1e+\0".as_ptr(), usize::MAX, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                -1
            );
            assert_eq!(
                __stdio_common_vsscanf(0, b"0x1p-\0".as_ptr(), usize::MAX, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                -1
            );
            // After an earlier conversion succeeded, EOF in exponent stops and returns prior count.
            let mut ch: u8 = 0;
            let args_c: [u64; 3] = [
                &mut ch as *mut u8 as u64,
                &mut d as *mut f64 as u64,
                &mut n as *mut i32 as u64,
            ];
            assert_eq!(
                __stdio_common_vsscanf(0, b"a0e\0".as_ptr(), usize::MAX, b"%c%lf%n\0".as_ptr(), std::ptr::null_mut(), args_c.as_ptr() as *const u8),
                1
            );
            assert_eq!(ch, b'a');

            // Field width cutting off before exponent digits is a matching failure (0), not EOF (-1).
            assert_eq!(
                __stdio_common_vsscanf(0, b"1e5\0".as_ptr(), usize::MAX, b"%2lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                0
            );

            // "inf" and "infa" succeed as +infinity consuming 3 chars; "infi" fails with EOF (-1);
            // "infiz" fails with matching failure (0).
            d = 0.0;
            n = 0;
            assert_eq!(
                __stdio_common_vsscanf(0, b"inf\0".as_ptr(), usize::MAX, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                1
            );
            assert!(d.is_infinite() && d.is_sign_positive());
            assert_eq!(n, 3);

            d = 0.0;
            n = 0;
            assert_eq!(
                __stdio_common_vsscanf(0, b"infa\0".as_ptr(), usize::MAX, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                1
            );
            assert!(d.is_infinite() && d.is_sign_positive());
            assert_eq!(n, 3);

            assert_eq!(
                __stdio_common_vsscanf(0, b"infi\0".as_ptr(), usize::MAX, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                -1
            );
            assert_eq!(
                __stdio_common_vsscanf(0, b"infiz\0".as_ptr(), usize::MAX, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                0
            );

            // "0." succeeds with 0.0 and count 2.
            d = 1.0;
            n = 0;
            assert_eq!(
                __stdio_common_vsscanf(0, b"0.\0".as_ptr(), 2, b"%lf%n\0".as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8),
                1
            );
            assert_eq!((d, n), (0.0, 2));
        }
    }
}
