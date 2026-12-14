//! Win32 kernel32 heap tagging wrappers (`HeapCreateTagsW`, `HeapQueryTagW`).
//!
//! Delegates to `ntdll!RtlCreateTagHeap` and `ntdll!RtlQueryTagHeap` over the
//! same guest heap handles. Signatures follow Windows NT `kernel32` / ReactOS
//! `dll/win32/kernel32/client/heapmem.c`. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::heap;
use crate::ntdll::{RtlCreateTagHeap, RtlQueryTagHeap};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR, LPVOID, LPWSTR};

pub unsafe extern "win64" fn HeapCreateTagsW(
    h_heap: HANDLE,
    dw_flags: u32,
    lp_tag_name: LPCWSTR,
    lp_tag_sub_name: LPCWSTR,
) -> u32 {
    let result = RtlCreateTagHeap(h_heap, dw_flags, lp_tag_name, lp_tag_sub_name);
    if result == 0 {
        let code = if heap::compatibility(h_heap).is_none() {
            err::ERROR_INVALID_HANDLE
        } else {
            err::ERROR_INVALID_PARAMETER
        };
        teb::set_last_error(code);
    }
    result
}

pub unsafe extern "win64" fn HeapQueryTagW(
    h_heap: HANDLE,
    dw_flags: u32,
    w_tag_index: u16,
    b_reset_counters: BOOL,
    lp_tag_info: LPVOID,
) -> LPWSTR {
    let result = RtlQueryTagHeap(
        h_heap,
        dw_flags,
        w_tag_index,
        (b_reset_counters != FALSE) as u8,
        lp_tag_info,
    );
    if result.is_null() {
        let code = if heap::compatibility(h_heap).is_none() {
            err::ERROR_INVALID_HANDLE
        } else {
            err::ERROR_INVALID_PARAMETER
        };
        teb::set_last_error(code);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{HeapAlloc, HeapCreate, HeapDestroy, HeapFree, HeapReAlloc};
    use crate::types::TRUE;
    use std::ptr::{null, null_mut};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct TagInfo {
        allocs: u32,
        frees: u32,
        bytes: usize,
    }

    unsafe fn read_utf16z(p: LPWSTR) -> String {
        let mut units = Vec::new();
        let mut i = 0;
        while *p.add(i) != 0 {
            units.push(*p.add(i));
            i += 1;
        }
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn kernel32_heap_tag_wrappers_roundtrip_and_set_last_error() {
        unsafe {
            let _: unsafe extern "win64" fn(HANDLE, u32, LPCWSTR, LPCWSTR) -> u32 =
                HeapCreateTagsW;
            let _: unsafe extern "win64" fn(HANDLE, u32, u16, BOOL, LPVOID) -> LPWSTR =
                HeapQueryTagW;

            let h = HeapCreate(0, 0, 0);
            assert!(!h.is_null());

            // '!' in tag prefix is preserved verbatim and must not reset tags.
            let prefix: Vec<u16> = "K32!".encode_utf16().chain([0]).collect();
            let names: Vec<u16> = "ONE\0TWO\0\0".encode_utf16().collect();
            let base = HeapCreateTagsW(h, 0, prefix.as_ptr(), names.as_ptr());
            assert_eq!(base, 1u32 << 18);

            let prefix_bang: Vec<u16> = "!EXT_".encode_utf16().chain([0]).collect();
            let names_more: Vec<u16> = "THREE\0\0".encode_utf16().collect();
            assert_eq!(
                HeapCreateTagsW(h, 0, prefix_bang.as_ptr(), names_more.as_ptr()),
                3u32 << 18
            );

            // Tagged alloc, realloc, free update per-tag info and reset on b_reset_counters = TRUE.
            let p = HeapAlloc(h, 2u32 << 18, 40);
            assert!(!p.is_null());
            let p = HeapReAlloc(h, 0, p, 72);
            assert!(!p.is_null());

            let mut info = TagInfo {
                allocs: 9,
                frees: 9,
                bytes: 9,
            };
            let name2 = HeapQueryTagW(h, 0, 2, FALSE, (&mut info as *mut TagInfo).cast());
            assert!(!name2.is_null());
            assert_eq!(read_utf16z(name2), "K32!TWO");
            assert_eq!(info.allocs, 1);
            assert_eq!(info.frees, 0);
            assert_eq!(info.bytes, 72);

            assert_eq!(HeapFree(h, 0, p), TRUE);
            let name2_after = HeapQueryTagW(h, 0, 2, TRUE, (&mut info as *mut TagInfo).cast());
            assert!(!name2_after.is_null());
            assert_eq!(info.allocs, 1);
            assert_eq!(info.frees, 1);
            assert_eq!(info.bytes, 0);

            assert!(!HeapQueryTagW(h, 0, 2, FALSE, (&mut info as *mut TagInfo).cast()).is_null());
            assert_eq!((info.allocs, info.frees, info.bytes), (0, 0, 0));

            let name3 = HeapQueryTagW(h, 0, 3, FALSE, null_mut());
            assert!(!name3.is_null());
            assert_eq!(read_utf16z(name3), "!EXT_THREE");

            // Negative tests: invalid tag index, null handle, destroyed heap.
            assert!(HeapQueryTagW(h, 0, 99, FALSE, null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(HeapCreateTagsW(null_mut(), 0, null(), names.as_ptr()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            assert_eq!(HeapDestroy(h), TRUE);
            assert!(HeapQueryTagW(h, 0, 1, FALSE, null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }
}
