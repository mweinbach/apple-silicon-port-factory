//! Win64 ALPC attribute layout. Adapted from Wine 12.0-rc2
//! dlls/ntdll/alpc.c and include/winternl.h, Copyright 2026 Zhiyi Zhang
//! for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{registry, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL, STATUS_SUCCESS};
use crate::types::NTSTATUS;
use std::ffi::c_void;

// Security, view, context, handle, token, direct, work-on-behalf.
// Win64 reserves natural pointer alignment even for an unaligned caller.
const SIZES: [usize; 7] = [24, 32, 32, 24, 24, 8, 8];
const ALL: u32 = 0xfe00_0000;

pub unsafe extern "win64" fn AlpcGetHeaderSize(flags: u32) -> usize {
    let mut size = 8;
    for (index, bytes) in SIZES.iter().enumerate() {
        if flags & (0x8000_0000 >> index) != 0 {
            size += bytes;
        }
    }
    size
}

pub unsafe extern "win64" fn AlpcGetMessageAttribute(
    buffer: *mut c_void,
    flag: u32,
) -> *mut c_void {
    if !flag.is_power_of_two() || flag & ALL == 0 {
        return std::ptr::null_mut();
    }
    let Ok(mask) = registry::read::<4>(buffer.cast()) else {
        return std::ptr::null_mut();
    };
    let flags = u32::from_le_bytes(mask);
    if flag & flags == 0 {
        return std::ptr::null_mut();
    }
    let offset = AlpcGetHeaderSize(flags & !(flag | (flag - 1)));
    buffer.wrapping_byte_add(offset)
}

pub unsafe extern "win64" fn AlpcInitializeMessageAttribute(
    flags: u32,
    buffer: *mut c_void,
    bytes: usize,
    required: *mut usize,
) -> NTSTATUS {
    let size = AlpcGetHeaderSize(flags);
    if registry::write(required.cast(), &size.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if bytes < size {
        return STATUS_BUFFER_TOO_SMALL;
    }
    // Only the allocated and valid masks are initialized.
    if !buffer.is_null() && registry::write(buffer.cast(), &(flags as u64).to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribute_layout_all_subsets_odd_buffer_and_sizing_boundaries() {
        let mut storage = [0xcdu8; 164];
        let buffer = storage.as_mut_ptr().wrapping_add(1).cast();
        unsafe {
            for subset in 0..128u32 {
                let flags = subset << 25 | 0x1234;
                let mut size = 0;
                storage.fill(0xcd);
                assert_eq!(
                    AlpcInitializeMessageAttribute(flags, buffer, 7, &mut size),
                    STATUS_BUFFER_TOO_SMALL
                );
                assert_eq!(storage, [0xcd; 164]);
                assert_eq!(
                    AlpcInitializeMessageAttribute(flags, buffer, size, &mut size),
                    STATUS_SUCCESS
                );
                assert_eq!(&storage[1..9], &(flags as u64).to_le_bytes());
                assert_eq!(storage[0], 0xcd);
                assert!(storage[9..].iter().all(|&v| v == 0xcd));
                let mut cursor = 8;
                for (i, len) in [24, 32, 32, 24, 24, 8, 8].into_iter().enumerate() {
                    let bit = 1u32 << (31 - i);
                    let actual = AlpcGetMessageAttribute(buffer, bit);
                    if flags & bit == 0 {
                        assert!(actual.is_null());
                    } else {
                        assert_eq!(actual, buffer.wrapping_byte_add(cursor));
                        cursor += len;
                    }
                }
                assert_eq!(cursor, size);
                for bad in [0, 4, 0xc000_0000] {
                    assert!(AlpcGetMessageAttribute(buffer, bad).is_null());
                }
            }
            assert_eq!(AlpcGetHeaderSize(u32::MAX), 160);
            assert_eq!(
                AlpcInitializeMessageAttribute(0, buffer, 8, std::ptr::null_mut()),
                STATUS_ACCESS_VIOLATION
            );
        }
    }
}
