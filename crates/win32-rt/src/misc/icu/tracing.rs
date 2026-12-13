// The Win64 declarations follow Wine 12.0-rc2 dlls/icu/icu.spec (Wine
// project authors, LGPL-2.1-or-later) and include/icu.h (Copyright ©
// 2016-2025 Unicode, Inc., Unicode-3.0). Formatting and names are adapted
// from that revision's libs/icucommon/{utrace.cpp,unicode/utrace.h}.
// Copyright (C) 2003-2014 International Business Machines Corporation and
// others. © 2016 and later Unicode, Inc. and others. Unicode-DFS-2016.
// See NOTICE.txt for the included ICU licenses.

use super::*;
use crate::va::{win64_varargs_thunk, VaList};

// Wine builds libs/icucommon/utrace.cpp with U_ENABLE_TRACING=0 (the
// unicode/uconfig.h default). utracimp.h therefore removes entry, exit
// and data events, but the registration and level APIs still store and
// return the guest's settings. ICU_DATA_DIR_WINDOWS also makes the public
// u_cleanup leave them intact (ucln_cmn.cpp). Never install guest callback
// addresses into the host process's shared Apple ICU.
#[derive(Clone, Copy, Default)]
struct TraceSettings {
    level: i32,
    context: usize,
    entry: usize,
    exit: usize,
    data: usize,
}

fn settings() -> std::sync::MutexGuard<'static, TraceSettings> {
    // UTRACE_ERROR (0) is the initial level.
    static SETTINGS: OnceLock<Mutex<TraceSettings>> = OnceLock::new();
    SETTINGS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub unsafe extern "win64" fn utrace_setLevel(level: i32) {
    settings().level = level.clamp(-1, 9);
}

pub unsafe extern "win64" fn utrace_getLevel() -> i32 {
    settings().level
}

pub unsafe extern "win64" fn utrace_setFunctions(
    context: *const c_void,
    entry: usize,
    exit: usize,
    data: usize,
) {
    let mut state = settings();
    state.context = context as usize;
    state.entry = entry;
    state.exit = exit;
    state.data = data;
}

pub unsafe extern "win64" fn utrace_getFunctions(
    context: *mut *const c_void,
    entry: *mut usize,
    exit: *mut usize,
    data: *mut usize,
) {
    if !text_span(context, 1, true)
        || !text_span(entry, 1, true)
        || !text_span(exit, 1, true)
        || !text_span(data, 1, true)
    {
        return;
    }
    let state = *settings();
    entry.write_unaligned(state.entry);
    exit.write_unaligned(state.exit);
    data.write_unaligned(state.data);
    context.write_unaligned(state.context as *const c_void);
}

// The break-iterator event ids also appear in utrace.h, but the function
// name table in utrace.cpp stops at the resource events.
pub unsafe extern "win64" fn utrace_functionName(number: i32) -> *const c_char {
    match number {
        0 => c"u_init",
        1 => c"u_cleanup",
        0x1000 => c"ucnv_open",
        0x1001 => c"ucnv_openPackage",
        0x1002 => c"ucnv_openAlgorithmic",
        0x1003 => c"ucnv_clone",
        0x1004 => c"ucnv_close",
        0x1005 => c"ucnv_flushCache",
        0x1006 => c"ucnv_load",
        0x1007 => c"ucnv_unload",
        0x2000 => c"ucol_open",
        0x2001 => c"ucol_close",
        0x2002 => c"ucol_strcoll",
        0x2003 => c"ucol_getSortKey",
        0x2004 => c"ucol_getLocale",
        0x2005 => c"ucol_nextSortKeyPart",
        0x2006 => c"ucol_strcollIter",
        0x2007 => c"ucol_openFromShortString",
        0x2008 => c"ucol_strcollUTF8",
        0x3000 => c"resc",
        0x3001 => c"bundle-open",
        0x3002 => c"file-open",
        0x3003 => c"res-open",
        _ => c"[BOGUS Trace Function Number]",
    }
    .as_ptr()
}

// A Win64 va_list is a pointer to consecutive eight-byte slots. Never pass
// it to the native platform's variadic functions.
struct Slots {
    args: VaList,
    start: *const u8,
    limit: usize,
}

impl Slots {
    fn new(args: VaList, limit: usize) -> Self {
        Self {
            start: args.as_ptr(),
            args,
            limit,
        }
    }

    unsafe fn next(&mut self) -> Option<u64> {
        // Keep the base address for the allocation-size check. Testing
        // each slot separately would miss the end of a guest heap block
        // when a subsequent slot is on the same readable page.
        let end = (self.args.as_ptr() as usize).checked_add(8)?;
        let size = end.checked_sub(self.start as usize)?;
        if end > self.limit || !text_span(self.start, size, false) {
            return None;
        }
        Some(self.args.next_u64())
    }
}

struct TraceText {
    dest: *mut u8,
    capacity: usize,
    indent: usize,
    len: usize,
    newline: bool,
}

impl TraceText {
    // Trace output length includes the terminator. Keep room for it in
    // the signed return value even when preflighting with zero capacity.
    fn advance(&mut self, count: usize) -> Option<usize> {
        let old = self.len;
        let end = old.checked_add(count)?;
        if end >= i32::MAX as usize {
            return None;
        }
        self.len = end;
        Some(old)
    }

    unsafe fn put(&mut self, byte: u8, indent: usize) -> Option<()> {
        // ICU counts indentation at each overflowing newline because it
        // cannot inspect the preceding output byte past the destination.
        if self.len == 0
            || (self.len < self.capacity && self.newline && !matches!(byte, 0 | b'\n'))
            || (self.len >= self.capacity && byte == b'\n')
        {
            let start = self.advance(indent)?;
            let spaces = self.capacity.saturating_sub(start).min(indent);
            if spaces != 0 {
                self.dest.add(start).write_bytes(b' ', spaces);
            }
            if indent != 0 {
                self.newline = false;
            }
        }
        if self.len < self.capacity {
            self.dest.add(self.len).write(byte);
        }
        // A string's null terminator is overwritten by the next token.
        if byte != 0 {
            self.advance(1)?;
            self.newline = byte == b'\n';
        }
        Some(())
    }

    unsafe fn character(&mut self, c: u8) -> Option<()> {
        self.put(c, self.indent)
    }

    unsafe fn hex(&mut self, value: u64, digits: usize) -> Option<()> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for shift in (0..digits).rev() {
            let digit = (value >> (shift * 4)) & 15;
            // ICU hex and pointer output bypass line indentation.
            self.put(HEX[digit as usize], 0)?;
        }
        Some(())
    }

    unsafe fn string(&mut self, text: *const u8) -> Option<()> {
        if text.is_null() {
            for &c in b"*NULL*\0" {
                self.character(c)?;
            }
        } else {
            let len = checked_text_len(text, -1).ok()?;
            for i in 0..len {
                self.character(text.add(i).read())?;
            }
            self.character(0)?;
        }
        Some(())
    }

    unsafe fn wide(&mut self, text: *const u16, length: i32) -> Option<()> {
        if text.is_null() {
            return self.string(std::ptr::null());
        }
        self.integers(text, length)
    }

    unsafe fn vector(&mut self, kind: u8, data: *const u8, length: i32) -> Option<()> {
        if data.is_null() {
            self.string(std::ptr::null())?;
            self.character(b' ')?;
        } else {
            match kind {
                b'b' => self.integers(data, length)?,
                b'h' => self.integers(data.cast::<u16>(), length)?,
                b'd' => self.integers(data.cast::<u32>(), length)?,
                b'l' => self.integers(data.cast::<u64>(), length)?,
                b'c' => {
                    for i in 0..vector_len(data, length)? {
                        self.character(data.add(i).read())?;
                    }
                }
                b'p' | b's' | b'S' => {
                    let pointers = data.cast::<u64>();
                    for i in 0..vector_len(pointers, length)? {
                        let value = pointers.add(i).read_unaligned();
                        match kind {
                            b'p' => self.hex(value, 16)?,
                            b's' => {
                                self.string(value as *const u8)?;
                                self.character(b'\n')?;
                            }
                            _ => {
                                self.wide(value as *const u16, -1)?;
                                self.character(b'\n')?;
                            }
                        }
                    }
                }
                // A missing or unknown vector specifier has no element
                // representation. The length suffix is still printed.
                _ => {}
            }
        }
        self.character(b'[')?;
        self.hex(length as u32 as u64, 8)?;
        self.character(b']')
    }

    unsafe fn integers<T: Copy + Default + PartialEq + Into<u64>>(
        &mut self,
        data: *const T,
        length: i32,
    ) -> Option<()> {
        let n = vector_len(data, length)?;
        let digits = std::mem::size_of::<T>() * 2;
        if n.checked_mul(digits + 1)? >= i32::MAX as usize - self.len {
            return None;
        }
        for i in 0..n {
            self.hex(data.add(i).read_unaligned().into(), digits)?;
            self.character(b' ')?;
        }
        Some(())
    }

    unsafe fn format(&mut self, spec: &[u8], mut args: Slots) -> Option<i32> {
        let mut chars = spec.iter().copied();
        while let Some(c) = chars.next() {
            if c != b'%' {
                self.character(c)?;
                continue;
            }
            match chars.next().unwrap_or(b'%') {
                b'b' => self.hex(args.next()?, 2)?,
                b'h' => self.hex(args.next()?, 4)?,
                b'd' => self.hex(args.next()?, 8)?,
                b'l' | b'p' => self.hex(args.next()?, 16)?,
                b'c' => self.character(args.next()? as u8)?,
                b's' => self.string(args.next()? as *const u8)?,
                b'S' => self.wide(args.next()? as *const u16, args.next()? as i32)?,
                b'v' => self.vector(
                    chars.next().unwrap_or(0),
                    args.next()? as *const u8,
                    args.next()? as i32,
                )?,
                literal => self.character(literal)?,
            }
        }
        self.character(0)?;
        Some(self.len as i32 + 1)
    }
}

// In the trace syntax a sentinel *is* formatted as the last element of
// a terminated vector or UChar string. A counted vector includes exactly n.
unsafe fn vector_len<T: Copy + Default + PartialEq>(data: *const T, length: i32) -> Option<usize> {
    if length < -1 {
        return Some(0);
    }
    let n = checked_text_len(data, length).ok()?;
    n.checked_add(usize::from(length == -1))
}

unsafe fn render(
    out: *mut c_char,
    capacity: i32,
    indent: i32,
    fmt: *const c_char,
    args: Slots,
) -> Option<i32> {
    let capacity = capacity.max(0);
    output(out, capacity).ok()?;
    let spec = checked_text_input(fmt.cast::<u8>(), -1).ok()?;
    let mut text = TraceText {
        dest: out.cast(),
        capacity: capacity as usize,
        indent: indent.max(0) as usize,
        len: 0,
        newline: false,
    };
    text.format(&spec, args)
}

pub unsafe extern "win64" fn utrace_vformat(
    out: *mut c_char,
    capacity: i32,
    indent: i32,
    fmt: *const c_char,
    args: *const u8,
) -> i32 {
    let slots = Slots::new(VaList::new(args), usize::MAX);
    render(out, capacity, indent, fmt, slots).unwrap_or(0)
}

// @exports utrace_format
win64_varargs_thunk!(utrace_format => format_impl);

unsafe extern "win64" fn format_impl(slots: *const u64) -> i32 {
    if !text_span(slots, 4, false) {
        return 0;
    }
    let mut args = VaList::new(slots.cast());
    let out = args.next_ptr();
    let capacity = args.next_i32();
    let indent = args.next_i32();
    let fmt = args.next_ptr();
    #[cfg(target_arch = "x86_64")]
    let limit = usize::MAX;
    #[cfg(not(target_arch = "x86_64"))]
    let limit = {
        let (lo, hi) = crate::incoming_rsp();
        if lo != 0 && lo == slots as u64 {
            hi as usize
        } else {
            // A direct native call uses the thunk's twelve-slot scratch array.
            (slots as usize).saturating_add(12 * 8)
        }
    };
    render(out, capacity, indent, fmt, Slots::new(args, limit)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use std::ptr::{null, null_mut};

    unsafe fn formatted(spec: &CStr, args: &[u64], indent: i32, cap: usize) -> (i32, Vec<u8>) {
        let mut buf = vec![0x55u8; cap + 2];
        let mut space = vec![0u64; args.len() + 1];
        let slots = space.as_mut_ptr().cast::<u8>().add(1);
        for (i, a) in args.iter().enumerate() {
            slots.cast::<u64>().add(i).write_unaligned(*a);
        }
        let dest = if cap == 0 {
            null_mut()
        } else {
            buf.as_mut_ptr().add(1).cast()
        };
        let n = utrace_vformat(dest, cap as i32, indent, spec.as_ptr(), slots);
        assert_eq!((buf[0], buf[cap + 1]), (0x55, 0x55));
        (n, buf[1..=cap].to_vec())
    }

    unsafe fn expect(spec: &CStr, args: &[u64], indent: i32, expected: &CStr) {
        let expected = expected.to_bytes_with_nul();
        let (n, buf) = formatted(spec, args, indent, expected.len());
        assert_eq!(n as usize, expected.len());
        assert_eq!(buf, expected);
    }

    #[test]
    fn function_names_are_limited_to_the_four_icu_tables() {
        unsafe {
            for (id, name) in [
                (0, c"u_init"),
                (1, c"u_cleanup"),
                (0x1003, c"ucnv_clone"),
                (0x2008, c"ucol_strcollUTF8"),
                (0x3000, c"resc"),
                (0x3003, c"res-open"),
            ] {
                assert_eq!(CStr::from_ptr(utrace_functionName(id)), name);
            }
            for id in [-1, 2, 0x1008, 0x2009, 0x3004, 0x4000, i32::MAX] {
                assert_eq!(
                    CStr::from_ptr(utrace_functionName(id)),
                    c"[BOGUS Trace Function Number]"
                );
            }
        }
    }

    #[test]
    fn scalar_slots_use_promoted_integer_widths_and_win64_pointers() {
        unsafe {
            let vf: unsafe extern "win64" fn(
                *mut c_char,
                i32,
                i32,
                *const c_char,
                *const u8,
            ) -> i32 = utrace_vformat;
            assert_eq!(
                crate::lookup("icu.dll", "utrace_vformat"),
                Some(vf as *const ())
            );
            assert_eq!(
                crate::lookup("icu.dll", "utrace_format"),
                Some(utrace_format as *const ())
            );
            let spec = c"%c %s %S %b %h %d %l %p";
            let args = [
                0xfeed0041,
                c"hola".as_ptr() as u64,
                0,
                u64::MAX,
                0x11df,
                0x12341234,
                0xfeed_face_0000_0024,
                0x1234_5678_9abc_def0,
                0xfee,
            ];
            expect(
                spec,
                &args,
                2,
                c"  A hola *NULL* df 1234 00000024 123456789abcdef0 0000000000000fee",
            );
            expect(
                c"%%:\n%c\n%d:%x%",
                &[65, u64::MAX],
                2,
                c"  %:\n  A\nffffffff:x%",
            );
            expect(
                c"%b\n%d\n%s",
                &[0x12345, 9, 0],
                3,
                c"45\n00000009\n   *NULL*",
            );
            expect(c"", &[], 2, c"  ");
            expect(c"%c%c", &[0, 65], 0, c"A");
            assert_eq!(
                utrace_vformat(null_mut(), 0, 0, c"literal".as_ptr(), null()),
                8
            );
            assert_eq!(utrace_vformat(null_mut(), 0, 0, c"%h".as_ptr(), null()), 0);
            assert_eq!(utrace_vformat(null_mut(), 1, 0, c"%h".as_ptr(), null()), 0);
            assert_eq!(
                utrace_vformat(null_mut(), 0, i32::MAX, c"a".as_ptr(), null()),
                0
            );
            assert_eq!(utrace_vformat(null_mut(), 0, 0, null(), null()), 0);
        }
    }

    #[test]
    fn terminated_vectors_include_the_sentinel_and_counted_vectors_preserve_zeroes() {
        unsafe {
            let mut units = [0u64; 2];
            let text = units.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            text.write_unaligned(0x41);
            text.add(1).write_unaligned(0x03bb);
            let p = text as u64;
            expect(
                c"%S:%S",
                &[p, u64::MAX, p, 2],
                1,
                c"0041 03bb 0000 :0041 03bb ",
            );
            expect(c"%vh", &[p, 3], 0, c"0041 03bb 0000 [00000003]");
            let bytes = [0x41u8, 0x42, 0, 0xff];
            expect(
                c"%vb",
                &[bytes.as_ptr() as u64, 4],
                0,
                c"41 42 00 ff [00000004]",
            );
            expect(
                c"%vc",
                &[bytes.as_ptr() as u64, u64::MAX],
                0,
                c"AB[ffffffff]",
            );
            let longs = [u64::MAX, 0x1234];
            expect(
                c"%vl",
                &[longs.as_ptr() as u64, 2],
                0,
                c"ffffffffffffffff 0000000000001234 [00000002]",
            );
            let words = [0x12345678u32, u32::MAX, 0];
            expect(
                c"%vd",
                &[words.as_ptr() as u64, u64::MAX],
                3,
                c"12345678 ffffffff 00000000 [ffffffff]",
            );
            let pointers = [0xfeedu64, 0];
            expect(
                c"%vp",
                &[pointers.as_ptr() as u64, u64::MAX],
                0,
                c"000000000000feed0000000000000000[ffffffff]",
            );
            let strings = [c"alpha".as_ptr(), c"beta".as_ptr(), null()];
            expect(
                c"%vs",
                &[strings.as_ptr() as u64, u64::MAX],
                2,
                c"  alpha\n  beta\n  *NULL*\n  [ffffffff]",
            );
            let mut pointers = [0u64; 3];
            let array = pointers.as_mut_ptr().cast::<u8>().add(1).cast::<u64>();
            array.write_unaligned(p);
            expect(
                c"%vS",
                &[array as u64, 2],
                0,
                c"0041 03bb 0000 \n*NULL*\n[00000002]",
            );
            expect(
                c"%vS:%vs",
                &[0, u64::MAX, 0, 2],
                1,
                c" *NULL* [ffffffff]:*NULL* [00000002]",
            );
        }
    }

    #[test]
    fn trace_respects_the_end_of_a_guest_allocated_va_list() {
        unsafe {
            let ptr = crate::heap::alloc(8, true);
            assert!(!ptr.is_null());
            ptr.cast::<u64>().write_unaligned(0xab);
            let one = utrace_vformat(null_mut(), 0, 0, c"%b".as_ptr(), ptr.cast());
            let two = utrace_vformat(null_mut(), 0, 0, c"%b%b".as_ptr(), ptr.cast());
            assert!(crate::heap::free(ptr));
            assert_eq!((one, two), (3, 0));
        }
    }

    #[test]
    fn trace_preflight_and_truncation_count_overflowing_newlines() {
        unsafe {
            for (cap, required, content) in [
                (0, 11, &b""[..]),
                (1, 11, b" "),
                (3, 11, b"  A"),
                (4, 9, b"  A\n"),
                (5, 11, b"  A\n "),
                (7, 11, b"  A\n  B"),
                (8, 9, b"  A\n  B\n"),
                (9, 9, b"  A\n  B\n\0"),
            ] {
                let (n, buf) = formatted(c"A\nB\n", &[], 2, cap);
                assert_eq!(n, required);
                assert_eq!(buf, content);
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn trace_thunk_materializes_the_win64_argument_area() {
        unsafe {
            let mut dest = [0i8; 64];
            let n = utrace_format(
                dest.as_mut_ptr() as u64,
                64,
                0,
                c"%s %d %vh".as_ptr() as u64,
                c"tag".as_ptr() as u64,
                0xffff_eeee_0000_000a,
                [0x41u16, 0xf00d].as_ptr() as u64,
                2,
                0,
                0,
                0,
                0,
            );
            let expected = c"tag 0000000a 0041 f00d [00000002]";
            assert_eq!(n as usize, expected.to_bytes_with_nul().len());
            assert_eq!(CStr::from_ptr(dest.as_ptr()), expected);
        }
    }
    #[test]
    fn settings_round_trip_and_survive_windows_icu_cleanup_without_host_callbacks() {
        struct Restore(TraceSettings);
        impl Drop for Restore {
            fn drop(&mut self) {
                *settings() = self.0;
            }
        }
        let _restore = Restore(*settings());
        unsafe {
            let set: unsafe extern "win64" fn(*const c_void, usize, usize, usize) =
                utrace_setFunctions;
            let get: unsafe extern "win64" fn(
                *mut *const c_void,
                *mut usize,
                *mut usize,
                *mut usize,
            ) = utrace_getFunctions;
            assert_eq!(
                crate::lookup("icu.dll", "utrace_setFunctions"),
                Some(set as *const ())
            );
            assert_eq!(
                crate::lookup("icu.dll", "utrace_getFunctions"),
                Some(get as *const ())
            );
            assert_eq!(
                crate::lookup("icu.dll", "utrace_setLevel"),
                Some(utrace_setLevel as *const ())
            );
            assert_eq!(
                crate::lookup("icu.dll", "utrace_getLevel"),
                Some(utrace_getLevel as *const ())
            );
            let mut storage = [u64::MAX; 5];
            let slots = storage.as_mut_ptr().cast::<u8>().add(1).cast::<usize>();
            let entry = slots.add(1);
            let exit = slots.add(2);
            let data = slots.add(3);
            let context = slots.cast::<*const c_void>();
            let token = 0x1234_5678_9abc_def0usize as *const c_void;
            let values = [0x1000_0001eusize, 0x1000_0002e, 0x1000_0003e];
            set(token, values[0], values[1], values[2]);
            for (requested, actual) in [(i32::MIN, -1), (0, 0), (6, 6), (i32::MAX, 9)] {
                utrace_setLevel(requested);
                assert_eq!(utrace_getLevel(), actual);
            }
            u_cleanup();
            assert_eq!(utrace_getLevel(), 9);
            get(context, entry, exit, data);
            assert_eq!(context.read_unaligned(), token);
            assert_eq!(
                [
                    entry.read_unaligned(),
                    exit.read_unaligned(),
                    data.read_unaligned()
                ],
                values
            );
            assert_eq!(slots.cast::<u8>().sub(1).read(), 0xff);
            assert_eq!(slots.add(4).cast::<u8>().read(), 0xff);
            set(null(), 0, 0, 0);
            get(context, entry, null_mut(), data);
            assert_eq!(entry.read_unaligned(), values[0]);
            get(context, entry, exit, data);
            assert!(context.read_unaligned().is_null());
            assert_eq!(
                [
                    entry.read_unaligned(),
                    exit.read_unaligned(),
                    data.read_unaligned()
                ],
                [0; 3]
            );
            assert_eq!(utrace_getLevel(), 9);
        }
    }
}
