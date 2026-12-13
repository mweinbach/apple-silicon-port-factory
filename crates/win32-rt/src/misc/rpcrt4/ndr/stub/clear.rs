//! Cleanup for [out] arguments on a failed client call. Based on Microsoft's
//! NdrClearOutParameters contract. The caller and native sizing conventions
//! follow Wine 12.0-rc2 dlls/rpcrt4/ndr_stubless.c, Copyright 2001 Ove Kåven,
//! TransGaming Technologies, 2003-2005 Robert Shearman for CodeWeavers,
//! and include/ndrtypes.h, Copyright 2006 Robert Shearman for CodeWeavers.
//! LGPL-2.1-or-later. Wine's NdrClearOutParameters itself is a stub.

use super::super::super::com;
use super::super::{usermarshal, xmit};
use super::values::Kind;
use super::*;

// The generated stub passes ArgAddr, the caller's storage, already one
// dereference past a top-level FC_RP. Never pass that storage to pfnFree.
unsafe fn target(format: usize) -> Result<(usize, u8)> {
    let fc = read::<u8>(format, 0)?;
    if fc != 0x11 {
        // A top-level [out]-only pointer must be [ref]. Do not mistake
        // the first bytes of an [in,out] referent for a releasable slot.
        if matches!(fc, 0x12..=0x14 | 0x2f) {
            return Err(UNSUPPORTED);
        }
        return Ok((format, fc));
    }
    let flags = read::<u8>(format, 1)?;
    if flags & !0x1e != 0 {
        return Err(UNSUPPORTED);
    }
    let anchor = format.checked_add(2).ok_or(BAD)?;
    let inner = if flags & 0x08 != 0 {
        anchor
    } else {
        anchor
            .checked_add_signed(read::<i16>(anchor, 0)? as isize)
            .ok_or(BAD)?
    };
    let fc = read::<u8>(inner, 0)?;
    if (flags & 0x10 != 0) != matches!(fc, 0x12..=0x14 | 0x2f) {
        return Err(UNSUPPORTED);
    }
    if flags & 0x08 != 0 && !matches!(fc, 1..=14 | 16 | 0x22 | 0x25 | 0xb8 | 0xb9) {
        return Err(BAD);
    }
    Ok((inner, fc))
}

unsafe fn destination(arg: usize, bytes: usize) -> Result<Option<usize>> {
    access(arg, bytes, true)?;
    Ok(crate::heap::size(arg as _))
}

unsafe fn clear_pointer(stub: usize, format: usize, slot: usize, interface: bool) -> Result<()> {
    let owner = destination(slot, size_of::<usize>())?;
    let pointee = read::<usize>(slot, 0)?;
    if pointee == 0 {
        return Ok(());
    }
    let extent = crate::heap::size(pointee as _).unwrap_or(1);
    if pointee < slot + size_of::<usize>()
        && slot < pointee.checked_add(extent.max(1)).ok_or(BAD)?
    {
        return Err(BAD);
    }
    // The release callback can re-enter cleanup. Withdraw the pointer
    // beforehand. A failed validation must not lose the original value.
    set(slot, 0, 0usize);
    let result = if interface {
        com::interface_free(pointee as *mut u8)
    } else {
        pointers::free(stub, pointee, format)
    };
    if result.is_err()
        && destination(slot, size_of::<usize>())? == owner
        && read::<usize>(slot, 0)? == 0
    {
        set(slot, 0, pointee);
    }
    result
}

pub(in super::super::super) unsafe fn out(stub: usize, format: usize, arg: usize) -> Result<()> {
    if arg == 0 {
        return Ok(());
    }
    access(stub, 1, false)?;
    let (format, fc) = target(format)?;
    let mut owner = None;
    let len = match fc {
        1..=14 | 16 | 0xb8 | 0xb9 => scalar_layout(fc)?.1,
        0x12..=0x14 | 0x2f => return clear_pointer(stub, format, arg, fc == 0x2f),
        0x1a if complex::deferred::present(complex::Form::Struct, stub, format)? => {
            return complex::deferred::clear(stub, arg, format);
        }
        0x1a => complex::output_size(complex::Form::Struct, stub, format)?,
        0x21 if complex::deferred::present(complex::Form::Array, stub, format)? => {
            return complex::deferred::clear(stub, arg, format);
        }
        0x21 => complex::output_size(complex::Form::Array, stub, format)?,
        0x2a => unions::output_size(unions::Form::Encapsulated, stub, format)?,
        0x2b => unions::output_size(unions::Form::NonEncapsulated, stub, format)?,
        0xb1 => hard::output_size(stub, format)?,
        0x2d | 0x2e | 0xb4 => {
            // The presented size, not the transmitted size, describes ArgAddr.
            let bytes = read::<u16>(format, 4)? as usize;
            owner = Some(destination(arg, bytes)?);
            if fc == 0xb4 {
                usermarshal::free(stub, arg, format)?;
            } else {
                xmit::free(stub, arg, format)?;
            }
            bytes
        }
        0xb7 => {
            let native = read::<u8>(format, 1)? & 15;
            if !matches!(native, 1..=9 | 13 | 14) {
                return Err(BAD);
            }
            scalar_layout(native)?.1
        }
        _ => {
            let kind = match fc {
                0x15 => Kind::SimpleStruct,
                0x17 => Kind::ConformantStruct,
                0x19 => Kind::ConformantVaryingStruct,
                0x1b => Kind::ConformantArray,
                0x1c => Kind::ConformantVaryingArray,
                0x1d | 0x1e => Kind::FixedArray,
                0x1f | 0x20 => Kind::VaryingArray,
                0x22 | 0x25 => Kind::ConformantString,
                0x26 | 0x29 => Kind::NonConformantString,
                _ => return Err(UNSUPPORTED),
            };
            values::output_size(stub, format, kind)?
        }
    };
    // A guest user-marshal or transmit-as callback may have unmapped ArgAddr.
    let current = destination(arg, len)?;
    if owner.is_some_and(|before| before != current) {
        return Err(BAD);
    }
    ptr::write_bytes(arg as *mut u8, 0, len);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::super as rpc;
    use super::*;

    #[test]
    fn flat_output_sizes_use_native_width_and_declared_capacity() {
        unsafe {
            let mut stub = [0u8; 401];
            let s = stub.as_mut_ptr().add(1) as usize;
            let count = 3u32;
            set(s, 136, ptr::addr_of!(count) as usize);
            for (format, len) in [
                (&[0x11, 8, 13, 0x5c][..], 4), // FC_ENUM16 is an int in memory
                (&[0x11, 8, 0xb8, 0x5c], 8),
                (&[0x15, 3, 12, 0], 12),
                (&[0x11, 0, 2, 0, 0x1d, 1, 6, 0, 7], 6),
                (&[0x29, 0x5c, 5, 0], 10),
                (&[0x25, 0x44, 0x29, 0, 0, 0], 6),
                (&[0x1b, 3, 4, 0, 0x29, 0, 0, 0, 9], 12),
            ] {
                let mut raw = [0x77u8; 18];
                rpc::NdrClearOutParameters(s as _, format.as_ptr(), raw.as_mut_ptr().add(1).cast());
                assert_eq!(raw[0], 0x77);
                assert!(raw[1..=len].iter().all(|v| *v == 0));
                assert!(raw[len + 1..].iter().all(|v| *v == 0x77));
            }
        }
    }

    #[test]
    fn failed_out_pointer_releases_just_the_pointee() {
        unsafe {
            let mut stub = [0u8; 401];
            let s = stub.as_mut_ptr().add(1) as usize;
            let format = [0x11u8, 0x10, 2, 0, 0x12, 8, 9, 0x5c];
            let mut storage = [0x33u8; 10];
            let slot = storage.as_mut_ptr().add(1) as usize;
            let node = rpc::NdrOleAllocate(4);
            assert!(!node.is_null());
            set(slot, 0, node);
            assert_eq!(out(s, format.as_ptr() as usize, slot), Err(BAD));
            assert_eq!(read::<usize>(slot, 0), Ok(node as usize));
            set(s, ALLOC + 8, rpc::NdrOleFree as *const () as usize);
            rpc::NdrClearOutParameters(s as _, format.as_ptr(), slot as _);
            assert_eq!(read::<usize>(slot, 0), Ok(0));
            assert!(crate::heap::size(node).is_none());
            assert_eq!(out(s, format.as_ptr() as usize, slot), Ok(()));
            assert_eq!((storage[0], storage[9]), (0x33, 0x33));
        }
    }

    #[test]
    fn rejected_output_descriptors_leave_the_destination_untouched() {
        unsafe {
            let stub = [0u8; 400];
            let s = stub.as_ptr() as usize;
            let mut raw = [0x55u8; 16];
            for format in [
                &[0x11u8, 0, 0xfe, 0xff][..],                // cyclic reference
                &[0x25, 0x5c],    // an unfinished string has no reliable bound
                &[0x16, 3, 4, 0], // embedded pointer layout
                &[0x1b, 3, 4, 0, 0x40, 0xff, 0xff, 0xff, 9], // oversized
                &[0x1b, 3, 4, 0, 0x29, 0, 0, 0, 9], // missing stack
            ] {
                assert!(out(s, format.as_ptr() as usize, raw.as_mut_ptr() as usize).is_err());
                assert_eq!(raw, [0x55; 16]);
            }
        }
    }

    #[test]
    fn packed_and_discriminated_outputs_clear_the_entire_native_storage() {
        unsafe {
            let mut raw = [0u8; 400];
            let stub = raw.as_mut_ptr() as usize;
            let stack = 3u32;
            set(stub, 136, ptr::addr_of!(stack) as usize);
            for (format, length) in [
                // The native record has a four-byte alignment gap.
                (&[0x1au8, 7, 16, 0, 0, 0, 0, 0, 8, 0x39, 0xb8, 0x5b][..], 16),
                // Three enum16 elements occupy twelve native bytes, even
                // with only one transmitted element.
                (&[0x21, 1, 0, 0, 0x29, 0, 0, 0, 0x40, 0, 1, 0, 13, 0x5b], 12),
                // A fixed header plus a separately bounded array.
                (
                    &[
                        0x17, 3, 4, 0, 4, 0, 8, 0x5b, 0x1b, 3, 4, 0, 0x29, 0, 0, 0, 9, 0x5b,
                    ],
                    16,
                ),
                (
                    &[
                        0x19, 3, 4, 0, 4, 0, 8, 0x5b, 0x1c, 1, 2, 0, 0x29, 0, 0, 0, 0x40, 0, 1, 0,
                        7, 0x5b,
                    ],
                    10,
                ),
                // The failed reply contains no valid tag. Every possible
                // arm is pointer-free, so checking the tag is unnecessary.
                (
                    &[0x2a, 0x88, 8, 0, 1, 0, 7, 0, 0, 0, 6, 0x80, 0xff, 0xff],
                    16,
                ),
                (
                    &[
                        0x2b, 9, 0x29, 0, 0, 0, 2, 0, 8, 0, 1, 0, 3, 0, 0, 0, 4, 0, 0, 0, 0x15, 3,
                        8, 0, 8, 8, 0x5b,
                    ],
                    8,
                ),
            ] {
                let mut output = [0xcdu8; 18];
                let arg = output.as_mut_ptr().add(1) as usize;
                assert_eq!(out(stub, format.as_ptr() as usize, arg), Ok(()));
                assert_eq!(output[0], 0xcd);
                assert!(output[1..=length].iter().all(|&c| c == 0));
                assert!(output[length + 1..].iter().all(|&c| c == 0xcd));
            }
        }
    }

    #[test]
    fn unknown_union_resources_short_blocks_and_pointer_aliases_stay_intact() {
        unsafe {
            let mut raw = [0u8; 400];
            let stub = raw.as_mut_ptr() as usize;
            set(stub, ALLOC + 8, rpc::NdrOleFree as *const () as usize);
            let mem = rpc::NdrOleAllocate(16);
            assert!(!mem.is_null());
            let base = mem as usize;
            set(base, 0, [0x33u8; 16]);
            let tag_only = [
                0x2au8, 0x88, 8, 0, 1, 0, 7, 0, 0, 0, 6, 0x80, 2, 0, 0x12, 8, 9,
                0x5c, // default pointer arm
            ];
            assert!(out(stub, tag_only.as_ptr() as usize, base).is_err());
            let too_long = [0x15u8, 0, 17, 0];
            assert_eq!(out(stub, too_long.as_ptr() as usize, base), Err(BAD));
            assert_eq!(read::<[u8; 16]>(base, 0), Ok([0x33; 16]));
            let pointer = [0x11u8, 0x10, 2, 0, 0x12, 8, 9, 0x5c];
            // A directly supplied FC_UP is not a pointer-to-pointer.
            set(base, 8, base);
            assert_eq!(
                out(stub, pointer.as_ptr().add(4) as usize, base + 8),
                Err(UNSUPPORTED)
            );
            assert_eq!(out(stub, pointer.as_ptr() as usize, base + 8), Err(BAD));
            assert_eq!(read::<usize>(base, 8), Ok(base));
            assert_eq!(crate::heap::size(mem), Some(16));
            rpc::NdrOleFree(mem);
        }
    }

    #[test]
    fn cleanup_export_resolves() {
        let _: unsafe extern "win64" fn(*mut u8, *const u8, *mut std::ffi::c_void) =
            rpc::NdrClearOutParameters;
        assert_eq!(
            crate::lookup("rpcrt4.dll", "NdrClearOutParameters"),
            Some(rpc::NdrClearOutParameters as *const ())
        );
    }
}
