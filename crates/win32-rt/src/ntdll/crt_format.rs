//! NTDLL formatted I/O adapted from Wine 12.0-rc2,
//! dlls/ntdll/{printf.c,printf.h,string.c} and tests/string.c.
//! Copyright 1999, 2000, 2009 Alexandre Julliard
//! Copyright 2000 Jon Griffiths
//! Copyright 2003 Thomas Mertes
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The native DLL has its own integer-only dialect. Forwarding to UCRT
//! would consume floating-point arguments, change the meaning of %n and
//! invoke invalid-parameter callbacks on NTDLL truncation paths.

use super::{
    crt_text::{strnlen, wcsnlen},
    RtlMultiByteToUnicodeN, RtlMultiByteToUnicodeSize, RtlUnicodeToMultiByteN,
    RtlUnicodeToMultiByteSize, STATUS_SUCCESS,
};
use crate::va::{win64_varargs_thunk, VaList};
use std::{mem::size_of, ptr};

const INT_MAX: usize = i32::MAX as usize;

// A cursor over unaligned guest format units. Non-ASCII wide characters
// cannot be directives. Their original units are copied when emitted.
struct Cursor<T>(*const T);

impl<T: Copy + Into<u16>> Cursor<T> {
    unsafe fn at(&self, offset: usize) -> u8 {
        u8::try_from(self.0.add(offset).read_unaligned().into()).unwrap_or(0xff)
    }

    unsafe fn pop(&mut self) -> u8 {
        let c = self.at(0);
        if c != 0 {
            self.0 = self.0.add(1);
        }
        c
    }

    unsafe fn take(&mut self, c: u8) -> bool {
        if self.at(0) != c {
            return false;
        }
        self.0 = self.0.add(1);
        true
    }

    unsafe fn decimal(&mut self) -> Result<usize, ()> {
        let mut n = 0;
        while self.at(0).is_ascii_digit() {
            // n is bounded by INT_MAX before every multiplication.
            n = n * 10 + usize::from(self.pop() - b'0');
            if n > INT_MAX {
                return Err(());
            }
        }
        Ok(n)
    }
}

unsafe fn argument(args: &mut VaList) -> Result<u64, ()> {
    if args.as_ptr().is_null() {
        return Err(());
    }
    Ok(args.next_u64())
}

#[derive(Default)]
struct Spec {
    left: bool,
    zero: bool,
    alternate: bool,
    sign: Option<u8>,
    width: usize,
    precision: Option<usize>,
    short: bool,
    int64: bool,
    wide: bool,
}

unsafe fn parse_spec<T: Copy + Into<u16>>(
    fmt: &mut Cursor<T>,
    args: &mut VaList,
) -> Result<Spec, ()> {
    let mut spec = Spec::default();
    loop {
        match fmt.at(0) {
            b'+' => spec.sign = Some(b'+'),
            b' ' => spec.sign = spec.sign.or(Some(b' ')),
            b'-' => spec.left = true,
            b'#' => spec.alternate = true,
            b'0' => spec.zero = true,
            _ => break,
        }
        fmt.pop();
    }
    spec.width = if fmt.take(b'*') {
        let width = argument(args)? as i32;
        spec.left |= width < 0;
        width.checked_abs().ok_or(())? as usize
    } else {
        fmt.decimal()?
    };
    if fmt.take(b'.') {
        spec.precision = if fmt.take(b'*') {
            usize::try_from(argument(args)? as i32).ok()
        } else {
            Some(fmt.decimal()?)
        };
    }
    // Repeated l modifiers are significant. An ll pair selects 64-bit
    // integers but only an unpaired l selects wide strings.
    loop {
        match fmt.at(0) {
            b'l' if fmt.at(1) == b'l' => {
                spec.int64 = true;
                fmt.pop();
            }
            b'l' | b'w' => spec.wide = true,
            b'L' | b'F' => {}
            b'h' => spec.short = true,
            b'j' => spec.int64 = true,
            b'I' if fmt.at(1) == b'6' && fmt.at(2) == b'4' => {
                spec.int64 = true;
                fmt.pop();
                fmt.pop();
            }
            b'I' if fmt.at(1) == b'3' && fmt.at(2) == b'2' => {
                fmt.pop();
                fmt.pop();
            }
            b'I' | b'z' | b't' if b"diouxX".contains(&fmt.at(1)) => spec.int64 = true,
            b'I' if fmt.at(1) != 0 && !fmt.at(1).is_ascii_digit() => {}
            _ => break,
        }
        fmt.pop();
    }
    Ok(spec)
}

// Stream into the guest buffer, or just count units for a null target.
// A large field width must not force a temporary allocation. An overflow
// ends formatting before any further argument or %n destination is read.
struct Output<T> {
    dst: *mut T,
    limit: usize,
    used: usize,
}

impl<T: Copy + From<u8>> Output<T> {
    unsafe fn emit(
        &mut self,
        len: usize,
        write: impl FnOnce(*mut T, usize) -> Result<(), ()>,
    ) -> Result<(), ()> {
        let n = len.min(self.limit - self.used);
        if n != 0 && !self.dst.is_null() {
            write(self.dst.add(self.used), n)?;
        }
        self.used += n;
        (n == len).then_some(()).ok_or(())
    }

    unsafe fn native(&mut self, src: *const T, len: usize) -> Result<(), ()> {
        self.emit(len, |dst, n| {
            ptr::copy(src.cast::<u8>(), dst.cast::<u8>(), n * size_of::<T>());
            Ok(())
        })
    }

    unsafe fn ascii(&mut self, text: &[u8]) -> Result<(), ()> {
        self.emit(text.len(), |dst, n| {
            for (i, &c) in text[..n].iter().enumerate() {
                dst.add(i).write_unaligned(c.into());
            }
            Ok(())
        })
    }

    unsafe fn pad(&mut self, len: usize, c: u8) -> Result<(), ()> {
        self.emit(len, |dst, n| {
            for i in 0..n {
                dst.add(i).write_unaligned(c.into());
            }
            Ok(())
        })
    }

    // Width and precision count source characters, but the return value
    // and truncation limit count output units after the ACP conversion.
    unsafe fn text(&mut self, src: *const u8, wide: bool, len: usize) -> Result<(), ()> {
        if wide == (size_of::<T>() == 2) {
            return self.native(src.cast(), len);
        }
        let bytes = u32::try_from(len).map_err(|_| ())?;
        let mut needed = 0;
        if wide {
            let bytes = bytes.checked_mul(2).ok_or(())?;
            if RtlUnicodeToMultiByteSize(&mut needed, src.cast(), bytes) != STATUS_SUCCESS {
                return Err(());
            }
            self.emit(needed as usize, |dst, n| {
                let status = RtlUnicodeToMultiByteN(
                    dst.cast(),
                    n as u32,
                    ptr::null_mut(),
                    src.cast(),
                    bytes,
                );
                (status == STATUS_SUCCESS).then_some(()).ok_or(())
            })
        } else {
            if RtlMultiByteToUnicodeSize(&mut needed, src, bytes) != STATUS_SUCCESS {
                return Err(());
            }
            self.emit(needed as usize / 2, |dst, n| {
                let status =
                    RtlMultiByteToUnicodeN(dst.cast(), n as u32 * 2, ptr::null_mut(), src, bytes);
                (status == STATUS_SUCCESS).then_some(()).ok_or(())
            })
        }
    }

    unsafe fn string(&mut self, spec: &Spec, code: u8, value: u64) -> Result<(), ()> {
        let inverted = code.is_ascii_uppercase();
        let mut wide = if size_of::<T>() == 2 {
            !spec.short && (!inverted || spec.wide)
        } else {
            spec.wide || (inverted && !spec.short)
        };
        let ch = (value as u16).to_le_bytes();
        let max = spec.precision.unwrap_or(usize::MAX);
        let (src, len) = if matches!(code, b'c' | b'C') {
            (ch.as_ptr(), max.min(1))
        } else if value == 0 {
            wide = false;
            (b"(null)".as_ptr(), max.min(6))
        } else {
            let src = value as *const u8;
            let len = if wide {
                wcsnlen(src.cast(), max)
            } else {
                strnlen(src, max)
            };
            (src, len)
        };
        self.padded_text(spec, src, wide, len)
    }

    // DbgPrint additionally accepts counted ANSI_STRING and UNICODE_STRING
    // arguments. Their Length and MaximumLength fields are byte counts.
    unsafe fn counted(&mut self, spec: &Spec, value: u64) -> Result<(), ()> {
        if value == 0 {
            return self.string(spec, b's', 0);
        }
        let (src, bytes, capacity) = if spec.wide {
            let s = (value as *const super::UNICODE_STRING).read_unaligned();
            (s.buf.cast::<u8>(), s.len, s.max)
        } else {
            let s = (value as *const super::ANSI_STRING).read_unaligned();
            (s.buf, s.len, s.max)
        };
        if src.is_null() {
            return self.string(spec, b's', 0);
        }
        if bytes > capacity || (spec.wide && bytes & 1 != 0) {
            return Err(());
        }
        let units = usize::from(bytes) / if spec.wide { 2 } else { 1 };
        let len = units.min(spec.precision.unwrap_or(units));
        self.padded_text(spec, src, spec.wide, len)
    }

    unsafe fn padded_text(
        &mut self,
        spec: &Spec,
        src: *const u8,
        wide: bool,
        len: usize,
    ) -> Result<(), ()> {
        let padding = spec.width.saturating_sub(len);
        if !spec.left {
            self.pad(padding, if spec.zero { b'0' } else { b' ' })?;
        }
        self.text(src, wide, len)?;
        if spec.left {
            self.pad(padding, b' ')?;
        }
        Ok(())
    }

    unsafe fn number(&mut self, spec: &Spec, code: u8, value: u64) -> Result<(), ()> {
        let signed = matches!(code, b'd' | b'i');
        let mut sign = if signed { spec.sign } else { None };
        let mut mag = if signed {
            let v = if spec.int64 {
                value as i64
            } else if spec.short {
                i64::from(value as i16)
            } else {
                i64::from(value as i32)
            };
            if v < 0 {
                sign = Some(b'-');
            }
            v.unsigned_abs()
        } else if spec.int64 || code == b'p' {
            value
        } else if spec.short {
            u64::from(value as u16)
        } else {
            u64::from(value as u32)
        };
        let base = match code {
            b'o' => 8,
            b'x' | b'X' | b'p' => 16,
            _ => 10,
        };
        let upper = matches!(code, b'X' | b'p');
        let digits = if upper {
            b"0123456789ABCDEF"
        } else {
            b"0123456789abcdef"
        };
        let alternate = spec.alternate && mag != 0;
        let mut buf = [b'0'; 24]; // 22 octal digits suffice even for UINT64_MAX.
        let mut pos = buf.len();
        while mag != 0 {
            pos -= 1;
            buf[pos] = digits[(mag % base) as usize];
            mag /= base;
        }

        if code == b'p' {
            // Pointer precision clips the fixed-width hexadecimal text.
            pos = buf.len() - 16;
            if alternate {
                pos -= 2;
                buf[pos + 1] = b'X';
            }
            let len = (buf.len() - pos).min(spec.precision.unwrap_or(usize::MAX));
            let padding = spec.width.saturating_sub(len);
            if !spec.left {
                self.pad(padding, b' ')?;
            }
            self.ascii(&buf[pos..pos + len])?;
            if spec.left {
                self.pad(padding, b' ')?;
            }
            return Ok(());
        }

        let text = &buf[pos..];
        let mut precision = spec.precision.unwrap_or(1);
        if alternate && base == 8 {
            precision = precision.max(text.len() + 1);
        }
        let zeros = precision.saturating_sub(text.len());
        let prefix: &[u8] = if alternate && base == 16 {
            if upper {
                b"0X"
            } else {
                b"0x"
            }
        } else {
            b""
        };
        let len = usize::from(sign.is_some()) + prefix.len() + zeros + text.len();
        let padding = spec.width.saturating_sub(len);
        if !spec.left && !spec.zero {
            self.pad(padding, b' ')?;
        }
        if let Some(sign) = sign {
            self.ascii(&[sign])?;
        }
        self.ascii(prefix)?;
        if !spec.left && spec.zero {
            self.pad(padding, b'0')?;
        }
        self.pad(zeros, b'0')?;
        self.ascii(text)?;
        if spec.left {
            self.pad(padding, b' ')?;
        }
        Ok(())
    }
}

unsafe fn format<const DEBUG: bool, T: Copy + Into<u16> + From<u8>>(
    out: &mut Output<T>,
    fmt: *const T,
    va: *const u8,
) -> Result<(), ()> {
    if fmt.is_null() {
        return Err(());
    }
    let mut fmt = Cursor(fmt);
    let mut args = VaList::new(va);
    while (!DEBUG || out.used < out.limit) && fmt.at(0) != 0 {
        let start = fmt.0;
        let mut len = 0;
        while (!DEBUG || len < out.limit - out.used) && !matches!(fmt.at(0), b'%' | 0) {
            fmt.pop();
            len += 1;
        }
        out.native(start, len)?;
        if (DEBUG && out.used == out.limit) || !fmt.take(b'%') {
            break;
        }
        if fmt.take(b'%') {
            out.ascii(b"%")?;
            continue;
        }

        let spec = parse_spec(&mut fmt, &mut args)?;
        let directive = fmt.0;
        let code = fmt.pop();
        match code {
            0 => break,
            b'$' => return Err(()),
            b'Z' if DEBUG => out.counted(&spec, argument(&mut args)?)?,
            // DbgPrint does not support floating point. Stop before a
            // following pointer conversion could consume the wrong slot.
            b'f' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' if DEBUG => return Err(()),
            b'c' | b'C' | b's' | b'S' => {
                let mut spec = spec;
                if DEBUG {
                    // Once a string fills the rest of the record, only
                    // right alignment can require a longer length check.
                    let room = out.limit - out.used;
                    let cap = if spec.left {
                        room
                    } else {
                        room.max(spec.width)
                    };
                    spec.precision = Some(spec.precision.unwrap_or(cap).min(cap));
                }
                out.string(&spec, code, argument(&mut args)?)?;
            }
            b'd' | b'i' | b'u' | b'o' | b'x' | b'X' | b'p' => {
                out.number(&spec, code, argument(&mut args)?)?;
            }
            b'n' => {
                let dst = argument(&mut args)? as *mut i32;
                if dst.is_null() {
                    return Err(());
                }
                dst.write_unaligned(out.used as i32);
            }
            // Unknown conversions are ordinary text and consume no slot.
            _ => out.native(directive, 1)?,
        }
    }
    Ok(())
}

// DbgPrint sends a bounded payload. Filling the transmit buffer is a
// successful truncation and stops before fetching another argument.
pub(super) unsafe fn debug_buffer(
    dst: &mut [u8],
    fmt: *const u8,
    va: *const u8,
) -> Result<usize, ()> {
    let mut out = Output {
        dst: dst.as_mut_ptr(),
        limit: dst.len(),
        used: 0,
    };
    let result = format::<true, _>(&mut out, fmt, va);
    if out.used < out.limit {
        result?;
    }
    Ok(out.used)
}

unsafe fn render<T: Copy + Into<u16> + From<u8>>(
    dst: *mut T,
    size: usize,
    count: Option<usize>,
    fmt: *const T,
    va: *const u8,
) -> i32 {
    // Only the non-secure null/zero call is a sizing pass.
    if (dst.is_null() && size != 0) || (count.is_some() && size == 0) {
        return -1;
    }
    let limit = if dst.is_null() {
        INT_MAX
    } else {
        size.min(count.unwrap_or(size)).min(INT_MAX)
    };
    let mut out = Output {
        dst,
        limit,
        used: 0,
    };
    let result = format::<false, _>(&mut out, fmt, va);
    if out.used < size {
        dst.add(out.used).write_unaligned(0.into());
    } else if count.is_some() {
        // Even _TRUNCATE clears the destination if size itself is reached.
        dst.write_unaligned(0.into());
        return -1;
    }
    if result.is_ok() {
        out.used as i32
    } else {
        -1
    }
}

pub unsafe extern "win64" fn _vscprintf(fmt: *const u8, va: *const u8) -> i32 {
    _vsnprintf(ptr::null_mut(), 0, fmt, va)
}

pub unsafe extern "win64" fn _vscwprintf(fmt: *const u16, va: *const u8) -> i32 {
    _vsnwprintf(ptr::null_mut(), 0, fmt, va)
}

pub unsafe extern "win64" fn _vsnprintf(
    dst: *mut u8,
    size: usize,
    fmt: *const u8,
    va: *const u8,
) -> i32 {
    render(dst, size, None, fmt, va)
}

pub unsafe extern "win64" fn _vsnwprintf(
    dst: *mut u16,
    size: usize,
    fmt: *const u16,
    va: *const u8,
) -> i32 {
    render(dst, size, None, fmt, va)
}

// Wine 12 ntdll.spec omits the count slot here. Both ntdll/printf.c and
// include/msvcrt/stdio.h declare the five-argument Win64 interface.
pub unsafe extern "win64" fn _vsnprintf_s(
    dst: *mut u8,
    size: usize,
    count: usize,
    fmt: *const u8,
    va: *const u8,
) -> i32 {
    render(dst, size, Some(count), fmt, va)
}

pub unsafe extern "win64" fn _vsnwprintf_s(
    dst: *mut u16,
    size: usize,
    count: usize,
    fmt: *const u16,
    va: *const u8,
) -> i32 {
    render(dst, size, Some(count), fmt, va)
}

pub unsafe extern "win64" fn vsprintf(dst: *mut u8, fmt: *const u8, va: *const u8) -> i32 {
    _vsnprintf(dst, isize::MAX as usize, fmt, va)
}

pub unsafe extern "win64" fn _vswprintf(dst: *mut u16, fmt: *const u16, va: *const u8) -> i32 {
    _vsnwprintf(dst, isize::MAX as usize, fmt, va)
}

pub unsafe extern "win64" fn vsprintf_s(
    dst: *mut u8,
    size: usize,
    fmt: *const u8,
    va: *const u8,
) -> i32 {
    _vsnprintf_s(dst, size, size, fmt, va)
}

pub unsafe extern "win64" fn vswprintf_s(
    dst: *mut u16,
    size: usize,
    fmt: *const u16,
    va: *const u8,
) -> i32 {
    _vsnwprintf_s(dst, size, size, fmt, va)
}

unsafe extern "win64" fn sprintf_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    vsprintf(args.next_ptr(), args.next_ptr(), args.as_ptr())
}

unsafe extern "win64" fn swprintf_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    _vswprintf(args.next_ptr(), args.next_ptr(), args.as_ptr())
}

unsafe extern "win64" fn snprintf_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    _vsnprintf(
        args.next_ptr(),
        args.next_u64() as usize,
        args.next_ptr(),
        args.as_ptr(),
    )
}

unsafe extern "win64" fn snwprintf_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    _vsnwprintf(
        args.next_ptr(),
        args.next_u64() as usize,
        args.next_ptr(),
        args.as_ptr(),
    )
}

unsafe extern "win64" fn snprintf_s_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    _vsnprintf_s(
        args.next_ptr(),
        args.next_u64() as usize,
        args.next_u64() as usize,
        args.next_ptr(),
        args.as_ptr(),
    )
}

unsafe extern "win64" fn snwprintf_s_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    _vsnwprintf_s(
        args.next_ptr(),
        args.next_u64() as usize,
        args.next_u64() as usize,
        args.next_ptr(),
        args.as_ptr(),
    )
}

unsafe extern "win64" fn sprintf_s_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    vsprintf_s(
        args.next_ptr(),
        args.next_u64() as usize,
        args.next_ptr(),
        args.as_ptr(),
    )
}

unsafe extern "win64" fn swprintf_s_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    vswprintf_s(
        args.next_ptr(),
        args.next_u64() as usize,
        args.next_ptr(),
        args.as_ptr(),
    )
}

win64_varargs_thunk!(sprintf => sprintf_impl);
win64_varargs_thunk!(swprintf => swprintf_impl);
win64_varargs_thunk!(_snprintf => snprintf_impl);
win64_varargs_thunk!(_snwprintf => snwprintf_impl);
win64_varargs_thunk!(_snprintf_s => snprintf_s_impl);
win64_varargs_thunk!(_snwprintf_s => snwprintf_s_impl);
win64_varargs_thunk!(sprintf_s => sprintf_s_impl);
win64_varargs_thunk!(swprintf_s => swprintf_s_impl);
pub use self::swprintf as _swprintf;

// NTDLL sscanf accepts integer, character, string and scan-set directives.
// Unsupported directives (including floating-point ones) match literals.
fn space(c: u8) -> bool {
    matches!(c, 9..=13 | b' ')
}

impl Cursor<u8> {
    unsafe fn skip_space(&mut self) {
        while space(self.at(0)) {
            self.pop();
        }
    }

    unsafe fn number(&mut self, code: u8, mut width: usize) -> Option<u64> {
        self.skip_space();
        let mut base = match code {
            b'p' | b'P' | b'x' | b'X' => 16,
            b'o' => 8,
            b'i' => 0,
            _ => 10,
        };
        let negative = self.take(b'-');
        if negative || self.take(b'+') {
            width -= 1;
        }
        let mut seen = false;
        // %p accepts hex digits directly. In particular, "0x1" stops at x.
        if width != 0 && !matches!(code, b'p' | b'P') && self.take(b'0') {
            width -= 1;
            seen = true;
            if width != 0 && matches!(base, 0 | 16) && matches!(self.at(0), b'x' | b'X') {
                self.pop();
                width -= 1;
                base = 16;
                seen = false;
            } else if base == 0 {
                base = 8;
            }
        }
        if base == 0 {
            base = 10;
        }
        let mut value = 0u64;
        while width != 0 {
            let Some(digit) = char::from(self.at(0)).to_digit(base) else {
                break;
            };
            self.pop();
            width -= 1;
            seen = true;
            value = value
                .wrapping_mul(u64::from(base))
                .wrapping_add(u64::from(digit));
        }
        seen.then_some(if negative {
            value.wrapping_neg()
        } else {
            value
        })
    }

    unsafe fn scan_set(&mut self) -> Option<[bool; 256]> {
        let invert = self.take(b'^');
        let mut set = [invert; 256];
        let mut previous = None;
        if self.take(b']') {
            set[b']' as usize] = !invert;
            previous = Some(b']');
        }
        loop {
            match self.pop() {
                0 => return None,
                b']' => return Some(set),
                b'-' if previous.is_some() && !matches!(self.at(0), 0 | b']') => {
                    let start = previous?;
                    let end = self.pop();
                    set[usize::from(start.min(end))..=usize::from(start.max(end))].fill(!invert);
                    previous = Some(end);
                }
                c => {
                    set[c as usize] = !invert;
                    previous = Some(c);
                }
            }
        }
    }
}

unsafe extern "win64" fn sscanf_impl(slots: *const u64) -> i32 {
    let mut args = VaList::new(slots.cast());
    let src = args.next_ptr::<u8>();
    let mut fmt = Cursor(args.next_ptr::<u8>());
    if src.is_null() || fmt.0.is_null() {
        return -1;
    }
    if fmt.at(0) == 0 {
        return 0;
    }
    let mut input = Cursor(src);
    if input.at(0) == 0 {
        return -1;
    }

    let mut assigned = 0;
    while fmt.at(0) != 0 {
        let c = fmt.pop();
        if space(c) {
            input.skip_space();
            continue;
        }
        if c != b'%' {
            if !input.take(c) {
                break;
            }
            continue;
        }

        let suppress = fmt.take(b'*');
        let Ok(width) = fmt.decimal() else { break };
        let mut h = 0usize;
        let mut long = false;
        let mut wide = false;
        let mut int64 = false;
        loop {
            match fmt.at(0) {
                b'h' => h += 1,
                b'w' => wide = true,
                b'l' => {
                    long = true;
                    if fmt.at(1) == b'l' {
                        int64 = true;
                        fmt.pop();
                    }
                }
                b'I' => {
                    if fmt.at(1) == b'6' && fmt.at(2) == b'4' {
                        int64 = true;
                        fmt.pop();
                        fmt.pop();
                    }
                }
                _ => break,
            }
            fmt.pop();
        }

        let code = fmt.pop();
        let character = matches!(code, b'c' | b'C');
        let width = match width {
            0 if character => 1,
            0 => usize::MAX,
            n => n,
        };
        match code {
            0 => break,
            b'd' | b'i' | b'o' | b'u' | b'x' | b'X' | b'p' | b'P' => {
                let Some(value) = input.number(code, width) else {
                    break;
                };
                if !suppress {
                    let dst = args.next_ptr::<u8>();
                    if dst.is_null() {
                        break;
                    }
                    if int64 || matches!(code, b'p' | b'P') {
                        dst.cast::<u64>().write_unaligned(value);
                    } else if h == 1 && !long {
                        dst.cast::<u16>().write_unaligned(value as u16);
                    } else {
                        dst.cast::<u32>().write_unaligned(value as u32);
                    }
                }
            }
            b'n' => {
                if !suppress {
                    let dst = args.next_ptr::<i32>();
                    if dst.is_null() {
                        break;
                    }
                    dst.write_unaligned(input.0.offset_from(src) as i32);
                }
                continue;
            }
            b's' | b'S' | b'c' | b'C' | b'[' => {
                let set = if code == b'[' {
                    let Some(set) = fmt.scan_set() else { break };
                    Some(set)
                } else {
                    if !character {
                        input.skip_space();
                    }
                    None
                };
                let dst = if suppress {
                    ptr::null_mut()
                } else {
                    let p = args.next_ptr::<u8>();
                    if p.is_null() {
                        break;
                    }
                    p
                };
                let wide = set.is_none() && (wide || long || (h == 0 && code.is_ascii_uppercase()));
                let mut len = 0;
                while len < width {
                    let c = input.at(0);
                    if c == 0
                        || !set
                            .as_ref()
                            .map_or(character || !space(c), |s| s[c as usize])
                    {
                        break;
                    }
                    if !suppress {
                        if wide {
                            // This scanner widens individual input bytes.
                            dst.cast::<u16>().add(len).write_unaligned(c as i8 as u16);
                        } else {
                            dst.add(len).write(c);
                        }
                    }
                    input.pop();
                    len += 1;
                }
                if !suppress && !character && (len != 0 || set.is_some()) {
                    if wide {
                        dst.cast::<u16>().add(len).write_unaligned(0);
                    } else {
                        dst.add(len).write(0);
                    }
                }
                if len == 0 {
                    break;
                }
            }
            _ => {
                input.skip_space();
                if !input.take(code) {
                    break;
                }
                continue;
            }
        }
        if !suppress {
            assigned += 1;
        }
    }
    assigned
}

win64_varargs_thunk!(sscanf => sscanf_impl);

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    unsafe fn check_wide(p: *const u16, expected: &str) {
        for (i, ch) in wide(expected).into_iter().enumerate() {
            assert_eq!(p.add(i).read_unaligned(), ch, "unit {i}");
        }
    }

    #[test]
    fn ntdll_format_registration_and_va_list_shape() {
        #[cfg(target_arch = "x86_64")]
        type Thunk = unsafe extern "win64" fn();
        #[cfg(not(target_arch = "x86_64"))]
        type Thunk = unsafe extern "win64" fn(
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
        ) -> i32;
        macro_rules! check {
            ($ty:ty; $($f:ident),+) => {$({
                let _: $ty = crate::ntdll::$f;
                let name = stringify!($f);
                let entry = crate::ntdll::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert!(!entry.ptr.0.is_null(), "{name}");
                assert_eq!(crate::lookup("ntdll.dll", name), Some(entry.ptr.0), "{name}");
            })+};
        }
        check!(Thunk; sprintf, swprintf, _swprintf, _snprintf, _snwprintf, _snprintf_s, _snwprintf_s, sprintf_s, swprintf_s, sscanf);
        check!(unsafe extern "win64" fn(*const u8, *const u8) -> i32; _vscprintf);
        check!(unsafe extern "win64" fn(*const u16, *const u8) -> i32; _vscwprintf);
        check!(unsafe extern "win64" fn(*mut u8, *const u8, *const u8) -> i32; vsprintf);
        check!(unsafe extern "win64" fn(*mut u16, *const u16, *const u8) -> i32; _vswprintf);
        check!(unsafe extern "win64" fn(*mut u8, usize, *const u8, *const u8) -> i32; _vsnprintf, vsprintf_s);
        check!(unsafe extern "win64" fn(*mut u16, usize, *const u16, *const u8) -> i32; _vsnwprintf, vswprintf_s);
        check!(unsafe extern "win64" fn(*mut u8, usize, usize, *const u8, *const u8) -> i32; _vsnprintf_s);
        check!(unsafe extern "win64" fn(*mut u16, usize, usize, *const u16, *const u8) -> i32; _vsnwprintf_s);
        unsafe {
            let call: unsafe extern "win64" fn(*mut u8, usize, usize, *const u8, *const u8) -> i32 =
                std::mem::transmute(crate::lookup("ntdll.dll", "_vsnprintf_s").unwrap());
            let mut dst = [0xcc; 6];
            let slot = 0x1234u64;
            assert_eq!(
                call(
                    dst.as_mut_ptr(),
                    6,
                    3,
                    b"%x\0".as_ptr(),
                    ptr::addr_of!(slot).cast()
                ),
                -1
            );
            assert_eq!(&dst, b"123\0\xcc\xcc");
        }
    }

    #[test]
    fn exact_fill_legacy_and_counted_termination_differ() {
        unsafe {
            let fmt = b"test\0".as_ptr();
            let mut buf = [0x7c; 6];
            let p = buf.as_mut_ptr();
            assert_eq!(_vsnprintf(ptr::null_mut(), 0, fmt, ptr::null()), 4);
            assert_eq!(_vsnprintf(ptr::null_mut(), 1, fmt, ptr::null()), -1);
            assert_eq!(_vsnprintf(p, 0, fmt, ptr::null()), -1);
            assert_eq!(_vsnprintf(p, 3, fmt, ptr::null()), -1);
            assert_eq!(&buf, b"tes|||");
            assert_eq!(_vsnprintf(p, 4, fmt, ptr::null()), 4);
            assert_eq!(&buf, b"test||");
            assert_eq!(_vsnprintf(p, 5, fmt, ptr::null()), 4);
            assert_eq!(&buf, b"test\0|");

            assert_eq!(_vsnprintf_s(p, 5, 3, fmt, ptr::null()), -1);
            assert_eq!(&buf[..4], b"tes\0");
            assert_eq!(_vsnprintf_s(p, 5, 4, fmt, ptr::null()), 4);
            assert_eq!(&buf, b"test\0|");
            assert_eq!(_vsnprintf_s(p, 4, usize::MAX, fmt, ptr::null()), -1);
            assert_eq!(&buf[..4], b"\0est");
            assert_eq!(vsprintf_s(p, 4, fmt, ptr::null()), -1);
            assert_eq!(buf[0], 0);
            assert_eq!(
                _vsnprintf_s(p, 6, 5, b"test%c\0".as_ptr(), [0u64].as_ptr().cast()),
                5
            );
            assert_eq!(&buf, b"test\0\0");
            assert_eq!(_vsnprintf_s(p, 0, 5, fmt, ptr::null()), -1);
            assert_eq!(buf[0], b't');
            assert_eq!(_vsnprintf_s(p, 5, 4, ptr::null(), ptr::null()), -1);
            assert_eq!(buf[0], 0);
            assert_eq!(_vsnprintf_s(ptr::null_mut(), 0, 0, fmt, ptr::null()), -1);
            assert_eq!(_vscprintf(b"%s\0".as_ptr(), ptr::null()), -1);
        }
    }

    #[test]
    fn integer_modifiers_padding_and_unknown_directives() {
        let cases: &[(&[u8], &[u64], &[u8])] = &[
            (
                b"%hx %hd %lu\0",
                &[0x123456, 987654, 0x100000001],
                b"3456 4614 1",
            ),
            (
                b"%I64x %I32x\0",
                &[0x1234567890, 0x1000000ff],
                b"1234567890 ff",
            ),
            (
                b"%Ix %zx %tx %jx\0",
                &[0x100000000; 4],
                b"100000000 100000000 100000000 100000000",
            ),
            (b"%#x %#08x %#o\0", &[0, 0xab, 12], b"0 0x0000ab 014"),
            (
                b"%#lllx %hllu\0",
                &[0x1000000000, 0x100000000],
                b"0x1000000000 4294967296",
            ),
            (
                b"%+05d % 6d %I64d\0",
                &[12, u64::MAX, i64::MIN as u64],
                b"+0012     -1 -9223372036854775808",
            ),
            (b"%*.3d|%-4u\0", &[(-5i32) as u64, 7, 42], b"007  |42  "),
            (
                b"%.0d|%p|%.4p\0",
                &[0, 0x123abc, 0x123456789abcdef0],
                b"|0000000000123ABC|1234",
            ),
            (b"%%:%q%u %f%u %ll\0", &[10, 20], b"%:q10 f20 "),
            (b"%.3s\0", &[0], b"(nu"),
        ];
        unsafe {
            let mut dst = [0u8; 96];
            for &(fmt, slots, expected) in cases {
                let va = slots.as_ptr().cast();
                let len = expected.len() as i32;
                assert_eq!(_vscprintf(fmt.as_ptr(), va), len, "{fmt:?}");
                assert_eq!(vsprintf(dst.as_mut_ptr(), fmt.as_ptr(), va), len);
                assert_eq!(&dst[..len as usize], expected);
                assert_eq!(dst[len as usize], 0);
            }
            let arg = [123u64];
            assert_eq!(
                _vscprintf(b"%2147483647d\0".as_ptr(), arg.as_ptr().cast()),
                i32::MAX
            );
            assert_eq!(
                _vscprintf(b"%2147483648d\0".as_ptr(), arg.as_ptr().cast()),
                -1
            );
            assert_eq!(_vscprintf(b"%1$d\0".as_ptr(), arg.as_ptr().cast()), -1);
            assert_eq!(
                _vscprintf(b"%*d\0".as_ptr(), [i32::MIN as u64].as_ptr().cast()),
                -1
            );
        }
    }

    #[test]
    fn mixed_width_strings_unaligned_va_slots_and_percent_n() {
        unsafe {
            let narrow = "é\0".as_ptr();
            let text = wide("ß");
            let mut bytes = [0u64; 8];
            let va = bytes.as_mut_ptr().cast::<u8>().add(1);
            let mut marker = [0xccccccccu32; 2];
            let count = marker.as_mut_ptr().cast::<u8>().add(1).cast::<i32>();
            for (i, value) in [
                text.as_ptr() as u64,
                narrow as u64,
                3,
                b"xyz".as_ptr() as u64,
                count as u64,
            ]
            .into_iter()
            .enumerate()
            {
                va.add(i * 8).cast::<u64>().write_unaligned(value);
            }
            let mut buf = [0xccu8; 12];
            let p = buf.as_mut_ptr();
            assert_eq!(vsprintf(p, b"%ls:%hs:%.*s%n\0".as_ptr(), va), 9);
            assert_eq!(&buf[..10], "ß:é:xyz\0".as_bytes());
            assert_eq!(count.read_unaligned(), 9);
            count.write_unaligned(-1);
            let clipped = [text.as_ptr() as u64, count as u64];
            assert_eq!(
                _vsnprintf(p, 2, b"%Sx%n\0".as_ptr(), clipped.as_ptr().cast()),
                -1
            );
            assert_eq!(count.read_unaligned(), -1);

            let mut raw = [0xccccu16; 16];
            let dst = raw.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let mut raw_format = [0u16; 32];
            let fmt = raw_format.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            super::super::crt_text::wcscpy(fmt, wide("%s:%S:%.*hs%n").as_ptr());
            assert_eq!(_vscwprintf(fmt, va), 7);
            assert_eq!(count.read_unaligned(), 7);
            assert_eq!(_vswprintf(dst, fmt, va), 7);
            check_wide(dst, "ß:é:xyz");
            assert_eq!(_vsnwprintf_s(dst, 7, 4, fmt, va), -1);
            check_wide(dst, "ß:é:");
            assert_eq!(vswprintf_s(dst, 7, fmt, va), -1);
            assert_eq!(dst.read_unaligned(), 0);
            assert_eq!(raw.as_ptr().cast::<u8>().read(), 0xcc);
        }
    }

    #[test]
    fn win64_fixed_slots_precede_the_variadic_arguments() {
        unsafe {
            let mut bytes = [0xccu8; 24];
            let dst = bytes.as_mut_ptr() as u64;
            let fmt = b"%d:%I64x\0".as_ptr() as u64;
            let v = 0x100000000;
            assert_eq!(sprintf_impl([dst, fmt, 1, v].as_ptr()), 11);
            assert_eq!(&bytes[..12], b"1:100000000\0");
            assert_eq!(snprintf_impl([dst, 4, fmt, 2, v].as_ptr()), -1);
            assert_eq!(&bytes[..4], b"2:10");
            assert_eq!(sprintf_s_impl([dst, 24, fmt, 3, v].as_ptr()), 11);
            assert_eq!(snprintf_s_impl([dst, 24, 4, fmt, 4, v].as_ptr()), -1);
            assert_eq!(&bytes[..5], b"4:10\0");

            let mut raw = [0xccccu16; 12];
            let p = raw.as_mut_ptr();
            let wfmt = wide("%s-%u");
            let text = wide("ok");
            let fmt = wfmt.as_ptr() as u64;
            let arg = text.as_ptr() as u64;
            assert_eq!(swprintf_impl([p as u64, fmt, arg, 1].as_ptr()), 4);
            check_wide(p, "ok-1");
            assert_eq!(snwprintf_impl([p as u64, 3, fmt, arg, 2].as_ptr()), -1);
            assert_eq!(raw[3], b'1' as u16);
            assert_eq!(swprintf_s_impl([p as u64, 12, fmt, arg, 3].as_ptr()), 4);
            check_wide(p, "ok-3");
            assert_eq!(
                snwprintf_s_impl([p as u64, 12, 3, fmt, arg, 4].as_ptr()),
                -1
            );
            check_wide(p, "ok-");

            #[cfg(not(target_arch = "x86_64"))]
            {
                let call: unsafe extern "win64" fn(
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                ) -> i32 = std::mem::transmute(crate::lookup("ntdll.dll", "_snprintf_s").unwrap());
                assert_eq!(
                    call(
                        dst,
                        24,
                        20,
                        b"%u%u%u%u%u%u%u%u\0".as_ptr() as u64,
                        1,
                        2,
                        3,
                        4,
                        5,
                        6,
                        7,
                        8
                    ),
                    8
                );
                assert_eq!(&bytes[..9], b"12345678\0");
            }
        }
    }

    #[test]
    fn scanner_honors_integer_widths_suppression_and_n() {
        unsafe {
            let mut raw = [0xccccccccccccccccu64; 4];
            let p = raw.as_mut_ptr().cast::<u8>().add(1);
            let dst = p as u64;
            let slots = [
                b" -12 077 0Xff 1122334455667788!\0".as_ptr() as u64,
                b"%hd %i %*x %I64x%n!\0".as_ptr() as u64,
                dst,
                dst + 2,
                dst + 6,
                dst + 14,
            ];
            assert_eq!(sscanf_impl(slots.as_ptr()), 3);
            assert_eq!(p.cast::<i16>().read_unaligned(), -12);
            assert_eq!(p.add(2).cast::<u32>().read_unaligned(), 63);
            assert_eq!(p.add(6).cast::<u64>().read_unaligned(), 0x1122334455667788);
            assert_eq!(p.add(14).cast::<i32>().read_unaligned(), 30);
            assert_eq!(p.add(18).read(), 0xcc);

            let slots = [
                b"0x11\0".as_ptr() as u64,
                b"%p%n\0".as_ptr() as u64,
                dst,
                dst + 8,
            ];
            assert_eq!(sscanf_impl(slots.as_ptr()), 1);
            assert_eq!(p.cast::<u64>().read_unaligned(), 0);
            assert_eq!(p.add(8).cast::<i32>().read_unaligned(), 1);
            p.cast::<u64>().write_unaligned(0x1234);
            for fmt in [b"%f\0".as_slice(), b"%lf\0", b"%e\0", b"%g\0", b"%[abc\0"] {
                let slots = [b"10\0".as_ptr() as u64, fmt.as_ptr() as u64, dst];
                assert_eq!(sscanf_impl(slots.as_ptr()), 0);
                assert_eq!(p.cast::<u64>().read_unaligned(), 0x1234);
            }
            assert_eq!(
                sscanf_impl([b"\0".as_ptr() as u64, b"%d\0".as_ptr() as u64, dst].as_ptr()),
                -1
            );
            assert_eq!(
                sscanf_impl([b"\0".as_ptr() as u64, b"\0".as_ptr() as u64].as_ptr()),
                0
            );
        }
    }

    #[test]
    fn scanner_handles_reversed_ranges_and_wide_output() {
        unsafe {
            let mut raw = [0xccccu16; 16];
            let p = raw.as_mut_ptr().cast::<u8>().add(1);
            let dst = p as u64;
            let slots = [
                b"abc@X,Y done!\0".as_ptr() as u64,
                b"%3[z-a]@%3[^ ] %4S%1c\0".as_ptr() as u64,
                dst,
                dst + 4,
                dst + 8,
                dst + 18,
            ];
            assert_eq!(sscanf_impl(slots.as_ptr()), 4);
            assert_eq!(std::slice::from_raw_parts(p, 8), b"abc\0X,Y\0");
            check_wide(p.add(8).cast(), "done");
            assert_eq!(p.add(18).read(), b'!');
            assert_eq!(p.add(19).read(), 0xcc);
        }
    }
}
