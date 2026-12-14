//! NT RTL UI-list to API-list canonicalizer (`RtlConvertUiListToApiList`).
//!
//! Signature and UI-to-API comma-list normalization semantics follow Windows NT
//! `ntdll!RtlConvertUiListToApiList` (used by `netapi32` / `I_NetListCanonicalize`),
//! ReactOS `dll/ntdll/rtl/uilist.c` and Geoff Chappell's `ntdll` notes.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    RtlAllocateHeap, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::heap;
use crate::kernel32::memory;
use crate::types::NTSTATUS;
use std::mem::size_of;
use std::ptr::null_mut;

fn is_separator(ch: u16, space_as_sep: bool) -> bool {
    ch == b',' as u16
        || ch == b';' as u16
        || ch == b'\t' as u16
        || (space_as_sep && ch == b' ' as u16)
}

fn is_trim_space(ch: u16) -> bool {
    ch == b' ' as u16 || ch == b'\t' as u16
}

pub unsafe extern "win64" fn RtlConvertUiListToApiList(
    ui_list: *const UNICODE_STRING,
    api_list: *mut UNICODE_STRING,
    space_as_separator: u8,
) -> NTSTATUS {
    if ui_list.is_null() || api_list.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if memory::inaccessible(ui_list as usize, size_of::<UNICODE_STRING>(), false).is_some()
        || memory::inaccessible(api_list as usize, size_of::<UNICODE_STRING>(), true).is_some()
    {
        return STATUS_ACCESS_VIOLATION;
    }

    let input = ui_list.read_unaligned();
    if (input.len & 1) != 0 || (input.max & 1) != 0 || input.len > input.max {
        return STATUS_INVALID_PARAMETER;
    }
    if input.len == 0 {
        api_list.write_unaligned(UNICODE_STRING {
            len: 0,
            max: 0,
            buf: null_mut(),
        });
        return STATUS_SUCCESS;
    }
    if input.buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let byte_len = usize::from(input.len);
    if !memory::guest_io_accessible(input.buf as usize, byte_len, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut raw = vec![0u8; byte_len];
    if memory::read_guest_io_bytes(input.buf.cast(), &mut raw).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();

    let space_sep = space_as_separator != 0;
    let mut out_units: Vec<u16> = Vec::with_capacity(units.len() + 1);
    let mut item: Vec<u16> = Vec::new();
    let flush_item = |buf: &mut Vec<u16>, dest: &mut Vec<u16>| {
        while buf.last().is_some_and(|&c| is_trim_space(c)) {
            buf.pop();
        }
        let start = buf.iter().position(|&c| !is_trim_space(c)).unwrap_or(buf.len());
        if start < buf.len() {
            if !dest.is_empty() {
                dest.push(b',' as u16);
            }
            dest.extend_from_slice(&buf[start..]);
        }
        buf.clear();
    };

    for &ch in &units {
        if ch == 0 {
            break;
        }
        if is_separator(ch, space_sep) {
            flush_item(&mut item, &mut out_units);
        } else {
            item.push(ch);
        }
    }
    flush_item(&mut item, &mut out_units);

    if out_units.is_empty() {
        api_list.write_unaligned(UNICODE_STRING {
            len: 0,
            max: 0,
            buf: null_mut(),
        });
        return STATUS_SUCCESS;
    }

    let out_bytes = out_units.len() * 2;
    let alloc_bytes = out_bytes + 2;
    if alloc_bytes > usize::from(u16::MAX) {
        return STATUS_NO_MEMORY;
    }
    let buf = RtlAllocateHeap(heap::process_heap(), 0, alloc_bytes).cast::<u16>();
    if buf.is_null() {
        return STATUS_NO_MEMORY;
    }
    for (i, &u) in out_units.iter().enumerate() {
        buf.add(i).write_unaligned(u);
    }
    buf.add(out_units.len()).write_unaligned(0);

    api_list.write_unaligned(UNICODE_STRING {
        len: out_bytes as u16,
        max: alloc_bytes as u16,
        buf,
    });
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::RtlFreeUnicodeString;

    unsafe fn to_string(us: &UNICODE_STRING) -> String {
        if us.buf.is_null() || us.len == 0 {
            return String::new();
        }
        let n = usize::from(us.len / 2);
        let mut units = Vec::with_capacity(n);
        for i in 0..n {
            units.push(us.buf.add(i).read_unaligned());
        }
        assert_eq!(us.buf.add(n).read_unaligned(), 0);
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn ui_list_normalizes_separators_whitespace_and_empty_inputs() {
        unsafe {
            let _: unsafe extern "win64" fn(
                *const UNICODE_STRING,
                *mut UNICODE_STRING,
                u8,
            ) -> NTSTATUS = RtlConvertUiListToApiList;

            // SpaceAsSeparator = TRUE: spaces, commas, semicolons, tabs collapse to commas.
            let mut src_u16: Vec<u16> = "  alpha ; beta,,\tgamma   delta ".encode_utf16().collect();
            let ui = UNICODE_STRING {
                len: (src_u16.len() * 2) as u16,
                max: (src_u16.len() * 2) as u16,
                buf: src_u16.as_mut_ptr(),
            };
            let mut raw = [0u8; size_of::<UNICODE_STRING>() + 2];
            let odd_api = raw.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
            assert_eq!(RtlConvertUiListToApiList(&ui, odd_api, 1), STATUS_SUCCESS);
            let mut api = odd_api.read_unaligned();
            assert_eq!(to_string(&api), "alpha,beta,gamma,delta");
            RtlFreeUnicodeString(&mut api);

            // SpaceAsSeparator = FALSE: internal spaces preserved, edge spaces trimmed.
            let mut src2: Vec<u16> = "  first item ; second item , , third ".encode_utf16().collect();
            let ui2 = UNICODE_STRING {
                len: (src2.len() * 2) as u16,
                max: (src2.len() * 2) as u16,
                buf: src2.as_mut_ptr(),
            };
            let mut api2 = UNICODE_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            assert_eq!(RtlConvertUiListToApiList(&ui2, &mut api2, 0), STATUS_SUCCESS);
            assert_eq!(to_string(&api2), "first item,second item,third");
            RtlFreeUnicodeString(&mut api2);

            // Blank/separator-only input yields empty output.
            let mut blank: Vec<u16> = " , ; \t ".encode_utf16().collect();
            let ui3 = UNICODE_STRING {
                len: (blank.len() * 2) as u16,
                max: (blank.len() * 2) as u16,
                buf: blank.as_mut_ptr(),
            };
            assert_eq!(RtlConvertUiListToApiList(&ui3, &mut api2, 1), STATUS_SUCCESS);
            assert_eq!(api2.len, 0);
            assert!(api2.buf.is_null());

            // Invalid parameters.
            assert_eq!(
                RtlConvertUiListToApiList(std::ptr::null(), &mut api2, 0),
                STATUS_INVALID_PARAMETER
            );
            let odd_len = UNICODE_STRING {
                len: 3,
                max: 4,
                buf: src_u16.as_mut_ptr(),
            };
            assert_eq!(
                RtlConvertUiListToApiList(&odd_len, &mut api2, 0),
                STATUS_INVALID_PARAMETER
            );
        }
    }
}
