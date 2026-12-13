//! Message inserts and line breaking adapted from Wine 12.0-rc2
//! dlls/ntdll/rtlstr.c and dlls/ntdll/tests/rtlstr.c.
//! Copyright (C) 1996-1998 Marcus Meissner
//! Copyright (C) 2000 Alexandre Julliard
//! Copyright (C) 2002 Robert Shearman
//! Copyright (C) 2003 Thomas Mertes
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    crt_format::_vsnwprintf_s, STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
};
use crate::{types::NTSTATUS, va::VaList};
use std::ptr;

const CR: u16 = b'\r' as u16;
const LF: u16 = b'\n' as u16;
const SPACE: u16 = b' ' as u16;
const TAB: u16 = b'\t' as u16;
const PERCENT: u16 = b'%' as u16;
const FORMAT_SIZE: usize = 32;

fn ascii(unit: u16) -> u8 {
    u8::try_from(unit).unwrap_or(0xff)
}

// A Win64 argument array is passed directly. A va_list is passed by
// address and the caller observes each fetch, even on buffer overflow.
// Only the first 99 positions can be referenced by number. Further star
// arguments need no cache and must not overrun the numbered slots.
struct Arguments {
    args: *mut *const u8,
    array: bool,
    last: usize,
    cache: [u64; 99],
}

impl Arguments {
    unsafe fn get(&mut self, number: usize) -> Result<u64, NTSTATUS> {
        if self.args.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if self.array {
            self.last = self.last.max(number);
            return Ok(self.args.cast::<u64>().add(number - 1).read_unaligned());
        }
        if number <= self.last {
            return self
                .cache
                .get(number - 1)
                .copied()
                .ok_or(STATUS_INVALID_PARAMETER);
        }
        let mut list = VaList::new(self.args.read_unaligned());
        if list.as_ptr().is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut value = 0;
        while self.last < number {
            value = list.next_u64();
            if let Some(slot) = self.cache.get_mut(self.last) {
                *slot = value;
            }
            self.last += 1;
        }
        self.args.write_unaligned(list.as_ptr());
        Ok(value)
    }

    unsafe fn insert(&mut self, number: usize, slots: &mut [u64]) -> Result<(), NTSTATUS> {
        slots[0] = self.get(number)?;
        let stars = slots.len() - 1;
        for i in 1..=stars {
            // Win64 va_list inserts drop the last cached position before
            // consuming the value after dynamic width or precision. Arrays
            // simply continue past the highest index seen so far.
            if !self.array && i == stars {
                self.last -= 1;
            }
            slots[i] = self.get(self.last + 1)?;
        }
        Ok(())
    }
}

struct Message {
    dst: *mut u16,
    capacity: usize,
    used: usize,
    line: usize,
    space: Option<usize>,
}

impl Message {
    unsafe fn append(&mut self, units: &[u16]) -> Result<(), NTSTATUS> {
        if units.len() > self.capacity - self.used {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        for &unit in units {
            self.dst.add(self.used).write_unaligned(unit);
            self.used += 1;
        }
        Ok(())
    }

    unsafe fn newline(&mut self, units: &[u16]) -> Result<(), NTSTATUS> {
        self.append(units)?;
        self.line = self.used;
        self.space = None;
        Ok(())
    }

    unsafe fn wrap(&mut self) -> Result<(), NTSTATUS> {
        let Some(mut split) = self.space else {
            return self.newline(&[CR, LF]);
        };
        let next = split + 1;
        while split > self.line && matches!(self.dst.add(split - 1).read_unaligned(), SPACE | TAB) {
            split -= 1;
        }
        // Replacing the last run of spaces with CRLF can move the rest
        // of the line in either direction. Check before changing anything.
        let tail = self.used - next;
        if split + 2 + tail > self.capacity {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        if tail != 0 {
            ptr::copy(
                self.dst.add(next).cast::<u8>(),
                self.dst.add(split + 2).cast::<u8>(),
                tail * 2,
            );
        }
        self.used = split;
        self.newline(&[CR, LF])?;
        self.used += tail;
        Ok(())
    }

    unsafe fn insert(
        &mut self,
        mut number: usize,
        src: &mut *const u16,
        ansi: bool,
        args: &mut Arguments,
    ) -> Result<(), NTSTATUS> {
        let digit = ascii(src.read_unaligned());
        if digit.is_ascii_digit() {
            number = number * 10 + usize::from(digit - b'0');
            *src = src.add(1);
        }

        let mut fmt = [0u16; FORMAT_SIZE];
        fmt[0] = PERCENT;
        let mut stars = 0;
        if src.read_unaligned() == b'!' as u16 {
            *src = src.add(1);
            let mut len = 1;
            let mut prefix = true;
            loop {
                let mut unit = src.read_unaligned();
                if unit == 0 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                *src = src.add(1);
                if unit == b'!' as u16 {
                    break;
                }
                if len == fmt.len() - 1 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let code = ascii(unit);
                if prefix && b"0123456789 +-*#.".contains(&code) {
                    if code == b'*' {
                        stars += 1;
                        if stars > 2 {
                            return Err(STATUS_INVALID_PARAMETER);
                        }
                    }
                } else if prefix {
                    // An explicit h, l or w modifier takes precedence.
                    if ansi && matches!(code, b'c' | b'C' | b's' | b'S') {
                        unit ^= 0x20;
                    }
                    prefix = false;
                }
                fmt[len] = unit;
                len += 1;
            }
        } else {
            fmt[1] = u16::from(if ansi { b'S' } else { b's' });
        }

        // Each slot consumed by the formatter requires at least one format
        // unit. Zero-fill enough scratch space even for malformed suffixes.
        let mut slots = [0u64; FORMAT_SIZE];
        args.insert(number, &mut slots[..=stars])?;
        let room = self.capacity - self.used;
        if room == 0 {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        let written = _vsnwprintf_s(
            self.dst.add(self.used),
            room,
            room - 1,
            fmt.as_ptr(),
            slots.as_ptr().cast(),
        );
        self.used += usize::try_from(written).map_err(|_| STATUS_BUFFER_OVERFLOW)?;
        Ok(())
    }

    unsafe fn format(
        &mut self,
        mut src: *const u16,
        width: usize,
        ignore: bool,
        ansi: bool,
        args: &mut Arguments,
    ) -> Result<(), NTSTATUS> {
        loop {
            let unit = src.read_unaligned();
            if unit == 0 {
                break;
            }
            src = src.add(1);
            let mut stop = false;
            match unit {
                CR | LF | SPACE => {
                    if unit == CR && src.read_unaligned() == LF {
                        src = src.add(1);
                    }
                    if unit != SPACE && width == 0 {
                        self.newline(&[CR, LF])?;
                    } else {
                        self.space = Some(self.used);
                        self.append(&[SPACE])?;
                    }
                }
                TAB => {
                    if self.space.is_some_and(|pos| pos + 1 == self.used) {
                        self.space = Some(self.used);
                    }
                    self.append(&[TAB])?;
                }
                PERCENT => {
                    let escaped = src.read_unaligned();
                    src = src.add(1);
                    match ascii(escaped) {
                        0 => return Err(STATUS_INVALID_PARAMETER),
                        b'0' => stop = true,
                        b't' if width == 0 => self.append(&[TAB])?,
                        b't' | b'n' => self.newline(&[CR, LF])?,
                        b'r' => self.newline(&[CR])?,
                        c @ b'1'..=b'9' if !ignore => {
                            self.insert(usize::from(c - b'0'), &mut src, ansi, args)?;
                        }
                        _ if ignore => self.append(&[PERCENT, escaped])?,
                        _ => self.append(&[escaped])?,
                    }
                }
                _ => self.append(&[unit])?,
            }
            // A complete insert is one unit for breaking purposes, even
            // when it contains whitespace or is longer than the width.
            if width != 0 && self.used - self.line >= width {
                self.wrap()?;
            }
            if stop {
                break;
            }
        }
        self.append(&[0])
    }
}

pub unsafe extern "win64" fn RtlFormatMessage(
    src: *const u16,
    width: u32,
    ignore_inserts: u8,
    ansi: u8,
    is_array: u8,
    args: *mut *const u8,
    buffer: *mut u16,
    size: u32,
    retsize: *mut u32,
) -> NTSTATUS {
    RtlFormatMessageEx(
        src,
        width,
        ignore_inserts,
        ansi,
        is_array,
        args,
        buffer,
        size,
        retsize,
        0,
    )
}

pub unsafe extern "win64" fn RtlFormatMessageEx(
    src: *const u16,
    width: u32,
    ignore_inserts: u8,
    ansi: u8,
    is_array: u8,
    args: *mut *const u8,
    buffer: *mut u16,
    size: u32,
    retsize: *mut u32,
    _flags: u32,
) -> NTSTATUS {
    // The Win64 prototype here follows Wine 12 ntdll.spec and winternl.h.
    // Wine ignores this flags word. PHNT's alternate ParseContext output
    // for that slot is unsupported. Both APIs accept an optional ReturnLength.
    if src.is_null() || (buffer.is_null() && size >= 2) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut arguments = Arguments {
        args,
        array: is_array != 0,
        last: 0,
        cache: [0; 99],
    };
    let mut message = Message {
        dst: buffer,
        capacity: size as usize / 2,
        used: 0,
        line: 0,
        space: None,
    };
    match message.format(
        src,
        width as usize,
        ignore_inserts != 0,
        ansi != 0,
        &mut arguments,
    ) {
        Ok(()) => {
            // Success includes the terminating WCHAR. Failures preserve retsize.
            if !retsize.is_null() {
                retsize.write_unaligned((message.used * 2) as u32);
            }
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    #[test]
    fn registered_message_exports_accept_unaligned_guest_buffers_and_slots() {
        type Format = unsafe extern "win64" fn(
            *const u16,
            u32,
            u8,
            u8,
            u8,
            *mut *const u8,
            *mut u16,
            u32,
            *mut u32,
        ) -> NTSTATUS;
        type FormatEx = unsafe extern "win64" fn(
            *const u16,
            u32,
            u8,
            u8,
            u8,
            *mut *const u8,
            *mut u16,
            u32,
            *mut u32,
            u32,
        ) -> NTSTATUS;
        let _: Format = crate::ntdll::RtlFormatMessage;
        let _: FormatEx = crate::ntdll::RtlFormatMessageEx;
        let resolve = |name| {
            let entry = crate::ntdll::EXPORTS
                .iter()
                .find(|e| e.name == name)
                .unwrap();
            let addr = crate::lookup("ntdll.dll", name).unwrap();
            assert!(!addr.is_null());
            assert_eq!(addr, entry.ptr.0);
            addr
        };
        unsafe {
            let basic: Format = std::mem::transmute(resolve("RtlFormatMessage"));
            let extended: FormatEx = std::mem::transmute(resolve("RtlFormatMessageEx"));
            let mut source = vec![0u8];
            source.extend(wide("%2!04X!%1!u!").into_iter().flat_map(u16::to_le_bytes));
            let src = source.as_ptr().add(1).cast::<u16>();
            let mut arg_bytes = [0u8; 17];
            let slots = arg_bytes.as_mut_ptr().add(1).cast::<u64>();
            slots.write_unaligned(3);
            slots.add(1).write_unaligned(0xbeef);
            let mut cursor_bytes = [0u8; 9];
            let cursor = cursor_bytes.as_mut_ptr().add(1).cast::<*const u8>();
            cursor.write_unaligned(slots.cast());
            let mut ret_bytes = [0xccu8; 6];
            let size = ret_bytes.as_mut_ptr().add(1).cast::<u32>();
            for array in [false, true] {
                let mut bytes = [0xccu8; 15];
                let dst = bytes.as_mut_ptr().add(1).cast::<u16>();
                size.write_unaligned(u32::MAX);
                let result = if array {
                    extended(src, 0, 0, 0, 1, slots.cast(), dst, 13, size, 1)
                } else {
                    basic(src, 0, 0, 0, 0, cursor, dst, 13, size)
                };
                assert_eq!(result, STATUS_SUCCESS);
                assert_eq!(size.read_unaligned(), 12);
                assert_eq!((ret_bytes[0], ret_bytes[5]), (0xcc, 0xcc));
                let actual = (0..6)
                    .map(|i| dst.add(i).read_unaligned())
                    .collect::<Vec<_>>();
                assert_eq!(actual, wide("BEEF3"));
                assert_eq!((bytes[0], bytes[13], bytes[14]), (0xcc, 0xcc, 0xcc));
            }
            assert_eq!(cursor.read_unaligned(), slots.add(2).cast_const().cast());
            assert_eq!(slots.read_unaligned(), 3);
            assert_eq!(slots.add(1).read_unaligned(), 0xbeef);
        }
    }

    // Return the number of physical slots consumed from the list.
    fn check(
        src: &str,
        width: u32,
        ansi: bool,
        array: bool,
        args: &[u64],
        expected: &str,
    ) -> usize {
        let mut dst = [0xccccu16; 128];
        let mut size = u32::MAX;
        let start = args.as_ptr().cast::<u8>();
        let mut cursor = start;
        let raw = if args.is_empty() {
            ptr::null_mut()
        } else if array {
            start.cast_mut().cast()
        } else {
            &mut cursor
        };
        let status = unsafe {
            RtlFormatMessage(
                wide(src).as_ptr(),
                width,
                0,
                ansi as u8,
                array as u8,
                raw,
                dst.as_mut_ptr(),
                256,
                &mut size,
            )
        };
        assert_eq!(status, STATUS_SUCCESS, "{src:?}");
        let expected = wide(expected);
        assert_eq!(size as usize, expected.len() * 2, "{src:?}");
        assert_eq!(&dst[..expected.len()], expected, "{src:?}");
        (cursor as usize - start as usize) / 8
    }

    #[test]
    fn numbered_stars_distinguish_array_indices_from_cached_va_list_positions() {
        let args = [19, 17, 15, 13, 11, 9, 7];
        let fmt = "%2!*.*I64x! %1!u! %4!u! %2!u!";
        assert_eq!(
            check(fmt, 0, false, false, &args, "  00000000000000d 19 11 17"),
            5
        );
        check(fmt, 0, false, true, &args, "  00000000000000d 19 13 17");
        let fmt = "%1!*.*u!,%1!*.*u!";
        assert_eq!(
            check(fmt, 0, false, false, &[5, 3, 1, 4, 2], "  001, 0002"),
            5
        );
        check(fmt, 0, false, true, &[6, 4, 2, 5, 3, 1], "  0002, 00003");
        let fmt = "%99!*.*u!".repeat(10);
        assert_eq!(check(&fmt, 0, false, false, &[1; 119], "1111111111"), 119);
    }

    #[test]
    fn insert_width_modifiers_ansi_inversion_and_format_length_boundary() {
        let word = wide("魚");
        let args = [b"hello\0".as_ptr() as u64, word.as_ptr() as u64, 0];
        check(
            "%1 %2!S! %1!hs! %2!ls! %2!wS! %3",
            0,
            true,
            true,
            &args,
            "hello 魚 hello 魚 魚 (null)",
        );
        check(
            "%2 %1!Saa! %1!hS! %3!!",
            0,
            false,
            false,
            &args,
            "魚 helloaa hello ",
        );
        check(
            "%1!#.000000000000000000000000000x!",
            0,
            false,
            false,
            &[34],
            "0x22",
        );
        check(
            "%1!#I64x! %1!x!",
            0,
            false,
            false,
            &[0x11223344aabbccdd],
            "0x11223344aabbccdd aabbccdd",
        );
    }

    #[test]
    fn widths_break_at_space_runs_and_treat_each_insert_as_a_whole() {
        for (src, width, expected) in [
            ("", 0, ""),
            ("%.%%%Z%n%t%r%!% ", 0, ".%Z\r\n\t\r! "),
            ("a\r\nb\rc\r\rd\r\r\ne", 0, "a\r\nb\r\nc\r\n\r\nd\r\n\r\ne"),
            ("test abcd ", 4, "test\r\n\r\nabcd\r\n "),
            ("te st    ab    d\nfoo", 7, "te st\r\n  ab\r\n d foo"),
            (
                "te\tst\t\t\t\tab\t\t\td\nfoo",
                7,
                "te\tst\t\t\r\n\t\tab\t\t\t\r\nd foo",
            ),
            (
                "te st\r\nabc d\n\nfoo\rbar",
                u32::MAX,
                "te st abc d  foo bar",
            ),
            ("a%tb%r%nc%0unused%", 3, "a\r\nb\r\r\nc"),
        ] {
            check(src, width, false, false, &[], expected);
        }
        let a = wide("testing");
        let b = wide("foo bar");
        check(
            "%1a\nb%2",
            3,
            false,
            true,
            &[a.as_ptr() as u64, b.as_ptr() as u64],
            "testing\r\na\r\nbfoo bar\r\n",
        );
    }

    #[test]
    fn return_length_is_optional_and_missing_inputs_are_rejected() {
        let src = wide("abc");
        let mut dst = [0xccccu16; 4];
        unsafe {
            let ok = RtlFormatMessage(
                src.as_ptr(),
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                dst.as_mut_ptr(),
                8,
                ptr::null_mut(),
            );
            assert_eq!(ok, STATUS_SUCCESS);
            assert_eq!(dst.as_slice(), src);
            let mut size = u32::MAX;
            let mut call = |src, array, args, buf, n| {
                RtlFormatMessageEx(src, 0, 0, 0, array, args, buf, n, &mut size, 0)
            };
            let out = dst.as_mut_ptr();
            let fmt = wide("%1");
            let mut null_list = ptr::null();
            let bad = STATUS_INVALID_PARAMETER;
            assert_eq!(call(ptr::null(), 0, ptr::null_mut(), out, 8), bad);
            assert_eq!(
                call(src.as_ptr(), 0, ptr::null_mut(), ptr::null_mut(), 8),
                bad
            );
            assert_eq!(
                call(src.as_ptr(), 0, ptr::null_mut(), ptr::null_mut(), 0),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(call(fmt.as_ptr(), 1, ptr::null_mut(), out, 8), bad);
            assert_eq!(call(fmt.as_ptr(), 0, &mut null_list, out, 8), bad);
            assert_eq!(size, u32::MAX);
            assert_eq!(dst.as_slice(), src);
        }
    }

    #[test]
    fn ignored_inserts_and_errors_preserve_size_and_partial_writes() {
        let mut size = u32::MAX;
        let mut dst = [0xccccu16; 32];
        unsafe {
            let fmt = wide("%1!x!%r%%%n%t%0abc");
            assert_eq!(
                RtlFormatMessage(
                    fmt.as_ptr(),
                    0,
                    1,
                    0,
                    0,
                    ptr::null_mut(),
                    dst.as_mut_ptr(),
                    64,
                    &mut size
                ),
                STATUS_SUCCESS
            );
            let expected = wide("%1!x!\r%%\r\n\t");
            assert_eq!(&dst[..expected.len()], expected);
            assert_eq!(size as usize, 2 * expected.len());
            assert_eq!(dst[expected.len()], 0xcccc);
        }
        let val = wide("test");
        let insert = val.as_ptr() as u64;
        for (fmt, bytes, arg, status, prefix) in [
            ("testing", 8, None, STATUS_BUFFER_OVERFLOW, "test"),
            ("ab%n", 6, None, STATUS_BUFFER_OVERFLOW, "ab"),
            ("%1", 8, Some(insert), STATUS_BUFFER_OVERFLOW, "tes\0"),
            (
                "%1!x!",
                8,
                Some(0x12345678),
                STATUS_BUFFER_OVERFLOW,
                "123\0",
            ),
            ("%1!s! %2!s!", 1, Some(insert), STATUS_BUFFER_OVERFLOW, ""),
            ("abc%1", 64, None, STATUS_INVALID_PARAMETER, "abc"),
            ("abc%", 64, None, STATUS_INVALID_PARAMETER, "abc"),
            ("abc%1!u", 64, Some(1), STATUS_INVALID_PARAMETER, "abc"),
            ("abc%1!***u!", 64, Some(1), STATUS_INVALID_PARAMETER, "abc"),
            (
                "abc%1!#.0000000000000000000000000000x!",
                64,
                Some(1),
                STATUS_INVALID_PARAMETER,
                "abc",
            ),
        ] {
            size = 0xdeadbeef;
            dst.fill(0xcccc);
            let mut list = arg
                .as_ref()
                .map_or(ptr::null(), |v| ptr::from_ref(v).cast::<u8>());
            let start = list;
            let args = if arg.is_some() {
                &mut list
            } else {
                ptr::null_mut()
            };
            let result = unsafe {
                RtlFormatMessage(
                    wide(fmt).as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    args,
                    dst.as_mut_ptr(),
                    bytes,
                    &mut size,
                )
            };
            assert_eq!(result, status, "{fmt:?}");
            assert_eq!(size, 0xdeadbeef, "{fmt:?}");
            let consumed = status == STATUS_BUFFER_OVERFLOW && arg.is_some();
            assert_eq!(list, start.wrapping_add(if consumed { 8 } else { 0 }));
            let units: Vec<_> = prefix.encode_utf16().collect();
            assert_eq!(&dst[..units.len()], units);
            assert!(dst[units.len()..].iter().all(|&x| x == 0xcccc));
        }
    }
}
