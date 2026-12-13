//! WinRT HSTRING user callbacks. SDK signatures from winstring.h. Local
//! Win64 packet layout adapted from Wine 12.0-rc2 dlls/combase/usrmarshal.c
//! and dlls/combase/tests/string.c. Copyright 2005 Robert Shearman,
//! 2009 Huw Davies and Wine contributors. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The payload layout depends on the marshal context and pointer width.
//! In-process carries a duplicated Win64 HSTRING. Local copying carries
//! an explicit UTF-16 byte length. Neither form embeds an NDR pointer.

use super::{
    checked_header, wire_size, WindowsCreateString, WindowsDeleteString, WindowsDuplicateString,
    MSHCTX_DIFFERENTMACHINE, MSHCTX_INPROC, RPC_S_INVALID_TAG, WDT_INPROC64_CALL,
};
use crate::misc::oleaut32::marshal::{
    buffer_limit, check, WireResult, BAD_STUB, INVALID_BOUND, OUT_OF_MEMORY,
};

unsafe fn inproc(flags: *const u32) -> WireResult<bool> {
    check(flags.cast(), 4, false)?;
    match flags.read_unaligned() as u16 {
        MSHCTX_INPROC => Ok(true),
        0 | 1 | 4 => Ok(false),
        MSHCTX_DIFFERENTMACHINE => Err(RPC_S_INVALID_TAG),
        _ => Err(BAD_STUB),
    }
}

unsafe fn window(flags: *const u32, base: *mut u8, len: usize, write: bool) -> WireResult<*mut u8> {
    let available = buffer_limit(flags, base, write)?;
    let pad = base.align_offset(8);
    if pad + len > available {
        return Err(INVALID_BOUND);
    }
    let at = base.wrapping_add(pad);
    check(at, len, write)?;
    Ok(at)
}

pub(super) unsafe fn size(flags: *const u32, start: u32, value: *const usize) -> WireResult<u32> {
    check(value.cast(), 8, false)?;
    let header = checked_header(value.read_unaligned()).map_err(|_| BAD_STUB)?;
    let len = if inproc(flags)? {
        16
    } else {
        8 + 2 * header.map_or(0, |h| h.length)
    };
    wire_size(start, 8, len).ok_or(INVALID_BOUND)
}

pub(super) unsafe fn marshal(
    flags: *const u32,
    base: *mut u8,
    value: *const usize,
) -> WireResult<*mut u8> {
    check(value.cast(), 8, false)?;
    let source = value.read_unaligned();
    let header = checked_header(source).map_err(|_| BAD_STUB)?;
    if inproc(flags)? {
        let at = window(flags, base, 16, true)?;
        let mut duplicate = 0;
        if WindowsDuplicateString(source, &mut duplicate) < 0 {
            return Err(OUT_OF_MEMORY);
        }
        at.cast::<u32>().write_unaligned(WDT_INPROC64_CALL);
        at.add(8).cast::<usize>().write_unaligned(duplicate);
        Ok(at.add(16))
    } else {
        let bytes = 2 * header.map_or(0, |h| h.length as usize);
        let at = window(flags, base, 8 + bytes, true)?;
        if let Some(h) = header {
            std::ptr::copy(h.str_ptr.cast::<u8>(), at.add(8), bytes);
        }
        at.cast::<u32>().write_unaligned(WDT_INPROC64_CALL);
        at.add(4).cast::<u32>().write_unaligned(bytes as u32);
        Ok(at.add(8 + bytes))
    }
}

pub(super) unsafe fn unmarshal(
    flags: *const u32,
    base: *mut u8,
    value: *mut usize,
) -> WireResult<*mut u8> {
    check(value.cast(), 8, true)?;
    // Context comes from the callback's low word, not the wire tag.
    if inproc(flags)? {
        let at = window(flags, base, 16, false)?;
        let handle = at.add(8).cast::<usize>().read_unaligned();
        if checked_header(handle)
            .map_err(|_| BAD_STUB)?
            .is_some_and(|h| h.flags != 0)
        {
            return Err(BAD_STUB);
        }
        value.write_unaligned(handle);
        Ok(at.add(16))
    } else {
        let at = window(flags, base, 8, false)?;
        let bytes = at.add(4).cast::<u32>().read_unaligned();
        if bytes & 1 != 0 {
            return Err(INVALID_BOUND);
        }
        window(flags, base, 8 + bytes as usize, false)?;
        let mut copy = 0;
        if WindowsCreateString(at.add(8).cast(), bytes / 2, &mut copy) < 0 {
            return Err(OUT_OF_MEMORY);
        }
        value.write_unaligned(copy);
        Ok(at.add(8 + bytes as usize))
    }
}

pub(super) unsafe fn free(flags: *const u32, value: *mut usize) -> WireResult<()> {
    if flags.is_null() || value.is_null() {
        return Ok(());
    }
    if inproc(flags)? {
        check(value.cast(), 8, false)?;
        let handle = value.read_unaligned();
        checked_header(handle).map_err(|_| BAD_STUB)?;
        WindowsDeleteString(handle);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{
        read_hstring_units, HSTRING_UserFree64, HSTRING_UserMarshal64, HSTRING_UserSize64,
        HSTRING_UserUnmarshal64, WindowsCreateStringReference,
    };
    use super::*;

    #[test]
    fn win64_context_controls_ownership_with_odd_caller_slots() {
        unsafe {
            let text = [65u16, 0, 0xd800, 99, 0];
            let mut reference = 0;
            let mut hdr = [0u8; 25];
            assert_eq!(
                WindowsCreateStringReference(
                    text.as_ptr(),
                    4,
                    hdr.as_mut_ptr().add(1),
                    &mut reference
                ),
                0
            );
            for flags in [3u32, 0] {
                let mut storage = [0xcccc_cccc_cccc_ccccu64; 6];
                let base = storage.as_mut_ptr().cast::<u8>();
                let mut raw = [0xa5u8; 10];
                let handle = raw.as_mut_ptr().add(1).cast::<usize>();
                handle.write_unaligned(reference);
                assert_eq!(HSTRING_UserSize64(&flags, 1, handle), 24);
                assert_eq!(
                    HSTRING_UserMarshal64(&flags, base.add(1), handle),
                    base.add(24)
                );
                assert_eq!(
                    base.add(8).cast::<u32>().read_unaligned(),
                    WDT_INPROC64_CALL
                );
                assert_eq!(base.add(24).read(), 0xcc);
                handle.write_unaligned(0);
                assert_eq!(
                    HSTRING_UserUnmarshal64(&flags, base.add(1), handle),
                    base.add(24)
                );
                let returned = handle.read_unaligned();
                assert_ne!(returned, reference);
                assert_eq!(read_hstring_units(returned), text[..4]);
                HSTRING_UserFree64(&flags, handle);
                if flags == 0 {
                    WindowsDeleteString(returned);
                }
                assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
            }
            assert_eq!(
                crate::lookup("combase.dll", "WdtpInterfacePointer_UserFree64"),
                crate::lookup("combase.dll", "WdtpInterfacePointer_UserFree")
            );
        }
    }

    #[test]
    fn malformed_packets_leave_output_and_padding_untouched() {
        unsafe {
            let mut storage = [0u64; 4];
            let base = storage.as_mut_ptr().cast::<u8>();
            let mut handle = 42usize;
            base.add(4).cast::<u32>().write_unaligned(1);
            assert_eq!(unmarshal(&0, base, &mut handle), Err(INVALID_BOUND));
            base.add(8).cast::<usize>().write_unaligned(3);
            assert_eq!(unmarshal(&3, base, &mut handle), Err(BAD_STUB));
            assert_eq!(handle, 42);
            assert_eq!(size(&3, u32::MAX, &0), Err(INVALID_BOUND));
            let tiny = crate::heap::alloc(8, true).cast::<u8>();
            assert!(!tiny.is_null());
            assert_eq!(marshal(&3, tiny, &0), Err(INVALID_BOUND));
            assert_eq!(tiny.cast::<u64>().read_unaligned(), 0);
            crate::heap::free(tiny.cast());
        }
    }
}
