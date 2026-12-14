//! KernelBase resource ID mapping and release helpers
//! (`BaseDllMapResourceIdW`, `BaseDllFreeResourceId`).
//!
//! Normalizes integer IDs (`IS_INTRESOURCE`), `#<decimal>` strings and
//! uppercased string resource identifiers allocated on the process heap.
//! Follows Windows `kernelbase` / ReactOS resource-loader mapping semantics.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::heap;
use crate::kernel32::memory;
use crate::teb;
use crate::types::{err, LPCWSTR};
use std::ffi::c_void;

const MAX_RESOURCE_NAME_CHARS: usize = 32_768;

fn is_int_resource(value: usize) -> bool {
    (value >> 16) == 0
}

fn upcase_bmp_unit(unit: u16) -> u16 {
    if let Some(ch) = char::from_u32(u32::from(unit)) {
        let mut up = ch.to_uppercase();
        if let Some(first) = up.next() {
            if up.next().is_none() && first.len_utf16() == 1 {
                return first as u16;
            }
        }
    }
    unit
}

pub unsafe extern "win64" fn BaseDllMapResourceIdW(id: LPCWSTR) -> usize {
    let raw = id as usize;
    if is_int_resource(raw) {
        return raw;
    }
    let bytes = match memory::read_terminated_bytes::<2>(raw, MAX_RESOURCE_NAME_CHARS) {
        Ok(b) => b,
        Err(code) => {
            teb::set_last_error(code);
            return usize::MAX;
        }
    };
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();

    if units.first() == Some(&(b'#' as u16)) {
        let digits = &units[1..];
        if digits.is_empty() {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return usize::MAX;
        }
        let mut acc: u32 = 0;
        for &d in digits {
            if !(b'0' as u16..=b'9' as u16).contains(&d) {
                teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return usize::MAX;
            }
            acc = acc
                .saturating_mul(10)
                .saturating_add(u32::from(d - b'0' as u16));
            if acc > u32::from(u16::MAX) {
                teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return usize::MAX;
            }
        }
        return acc as usize;
    }

    let Some(byte_len) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return usize::MAX;
    };
    let out = heap::alloc_in(heap::process_heap(), byte_len, false).cast::<u16>();
    if out.is_null() {
        teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return usize::MAX;
    }
    for (i, &u) in units.iter().enumerate() {
        out.add(i).write_unaligned(upcase_bmp_unit(u));
    }
    out.add(units.len()).write_unaligned(0);
    out as usize
}

pub unsafe extern "win64" fn BaseDllFreeResourceId(id: usize) {
    if !is_int_resource(id) && id != usize::MAX {
        let _ = heap::free_in(heap::process_heap(), 0, id as *mut c_void);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_id_mapping_handles_int_hash_strings_and_free() {
        unsafe {
            let _: unsafe extern "win64" fn(LPCWSTR) -> usize = BaseDllMapResourceIdW;
            let _: unsafe extern "win64" fn(usize) = BaseDllFreeResourceId;

            // Integer resource ID passes through unchanged; freeing is a safe no-op.
            assert_eq!(BaseDllMapResourceIdW(42usize as LPCWSTR), 42);
            BaseDllFreeResourceId(42);
            BaseDllFreeResourceId(usize::MAX);

            // "#1234" maps to integer 1234.
            let hash_ok: Vec<u16> = "#1234".encode_utf16().chain([0]).collect();
            assert_eq!(BaseDllMapResourceIdW(hash_ok.as_ptr()), 1234);

            // Invalid "#abc" or "#70000" returns -1.
            let hash_bad: Vec<u16> = "#abc".encode_utf16().chain([0]).collect();
            assert_eq!(BaseDllMapResourceIdW(hash_bad.as_ptr()), usize::MAX);
            let hash_big: Vec<u16> = "#70000".encode_utf16().chain([0]).collect();
            assert_eq!(BaseDllMapResourceIdW(hash_big.as_ptr()), usize::MAX);

            // Normal string allocates an uppercased copy freeable via BaseDllFreeResourceId.
            let name: Vec<u16> = "my_ResName".encode_utf16().chain([0]).collect();
            let mapped = BaseDllMapResourceIdW(name.as_ptr());
            assert!(!is_int_resource(mapped) && mapped != usize::MAX);
            let p = mapped as *const u16;
            let mut got = Vec::new();
            let mut i = 0;
            while p.add(i).read_unaligned() != 0 {
                got.push(p.add(i).read_unaligned());
                i += 1;
            }
            assert_eq!(String::from_utf16_lossy(&got), "MY_RESNAME");
            BaseDllFreeResourceId(mapped);
        }
    }
}
