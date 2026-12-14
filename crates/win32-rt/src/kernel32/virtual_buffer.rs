//! Win32 NT virtual buffer management helpers (`CreateVirtualBuffer`,
//! `ExtendVirtualBuffer`, `TrimVirtualBuffer`, `FreeVirtualBuffer`,
//! `VirtualBufferExceptionHandler`).
//!
//! Structure layout (`VIRTUAL_BUFFER`: `Base`, `CommitLimit`, `ReserveLimit`)
//! and on-demand page commitment via `VirtualAlloc`/`VirtualFree` follow
//! Windows NT `kernel32` (`vdm.c` / SDK `VIRTUAL_BUFFER`) and ReactOS
//! `dll/win32/kernel32`. SPDX-License-Identifier: LGPL-2.1-or-later

use super::memory::{self, VirtualAlloc, VirtualFree};
use crate::teb;
use crate::types::{err, BOOL, FALSE, TRUE};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

const PAGE_SIZE: usize = 0x1000;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READWRITE: u32 = 0x04;

const STATUS_ACCESS_VIOLATION_U32: u32 = 0xC000_0005;
const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtualBuffer {
    base: *mut c_void,
    commit_limit: *mut c_void,
    reserve_limit: *mut c_void,
}

const VB_SIZE: usize = size_of::<VirtualBuffer>();
const _: () = {
    assert!(VB_SIZE == 24);
    assert!(offset_of!(VirtualBuffer, commit_limit) == 8);
    assert!(offset_of!(VirtualBuffer, reserve_limit) == 16);
};

fn round_up_page(size: usize) -> Option<usize> {
    if size == 0 {
        return Some(0);
    }
    size.checked_add(PAGE_SIZE - 1).map(|v| v & !(PAGE_SIZE - 1))
}

unsafe fn read_vb(buffer: *mut c_void) -> Option<VirtualBuffer> {
    if buffer.is_null() || memory::inaccessible(buffer as usize, VB_SIZE, true).is_some() {
        return None;
    }
    Some(buffer.cast::<VirtualBuffer>().read_unaligned())
}

unsafe fn write_vb(buffer: *mut c_void, vb: VirtualBuffer) {
    buffer.cast::<VirtualBuffer>().write_unaligned(vb);
}

pub unsafe extern "win64" fn CreateVirtualBuffer(
    buffer: *mut c_void,
    commit_size: usize,
    reserve_size: usize,
) -> BOOL {
    if buffer.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if memory::inaccessible(buffer as usize, VB_SIZE, true).is_some() {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    let Some(commit) = round_up_page(commit_size) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let req_reserve = reserve_size.max(commit).max(PAGE_SIZE);
    let Some(reserve) = round_up_page(req_reserve) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    let base = VirtualAlloc(null_mut(), reserve, MEM_RESERVE, PAGE_NOACCESS);
    if base.is_null() {
        return FALSE;
    }
    if commit > 0 {
        let committed = VirtualAlloc(base, commit, MEM_COMMIT, PAGE_READWRITE);
        if committed.is_null() {
            let _ = VirtualFree(base, 0, MEM_RELEASE);
            return FALSE;
        }
    }
    let base_addr = base as usize;
    write_vb(
        buffer,
        VirtualBuffer {
            base,
            commit_limit: (base_addr + commit) as *mut c_void,
            reserve_limit: (base_addr + reserve) as *mut c_void,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn ExtendVirtualBuffer(
    buffer: *mut c_void,
    address: *mut c_void,
) -> BOOL {
    let Some(mut vb) = read_vb(buffer) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let base = vb.base as usize;
    let commit = vb.commit_limit as usize;
    let reserve = vb.reserve_limit as usize;
    let target = address as usize;
    if base == 0 || base > commit || commit > reserve || target < base || target >= reserve {
        teb::set_last_error(err::ERROR_INVALID_ADDRESS);
        return FALSE;
    }
    if target < commit {
        return TRUE;
    }
    let Some(end_needed) = target
        .checked_add(1)
        .and_then(|v| v.checked_sub(base))
        .and_then(round_up_page)
        .and_then(|delta| base.checked_add(delta))
    else {
        teb::set_last_error(err::ERROR_INVALID_ADDRESS);
        return FALSE;
    };
    let new_commit = end_needed.min(reserve);
    let grow = new_commit.saturating_sub(commit);
    if grow > 0 {
        let p = VirtualAlloc(commit as *mut c_void, grow, MEM_COMMIT, PAGE_READWRITE);
        if p.is_null() {
            return FALSE;
        }
        vb.commit_limit = new_commit as *mut c_void;
        write_vb(buffer, vb);
    }
    TRUE
}

pub unsafe extern "win64" fn TrimVirtualBuffer(buffer: *mut c_void) -> BOOL {
    let Some(mut vb) = read_vb(buffer) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let base = vb.base as usize;
    let commit = vb.commit_limit as usize;
    let reserve = vb.reserve_limit as usize;
    if base == 0 || base > commit || commit > reserve {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let committed = commit - base;
    if committed > 0 && VirtualFree(vb.base, committed, MEM_DECOMMIT) == FALSE {
        return FALSE;
    }
    vb.commit_limit = vb.base;
    write_vb(buffer, vb);
    TRUE
}

pub unsafe extern "win64" fn FreeVirtualBuffer(buffer: *mut c_void) -> BOOL {
    let Some(vb) = read_vb(buffer) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if vb.base.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ok = VirtualFree(vb.base, 0, MEM_RELEASE);
    if ok != FALSE {
        write_vb(
            buffer,
            VirtualBuffer {
                base: null_mut(),
                commit_limit: null_mut(),
                reserve_limit: null_mut(),
            },
        );
    }
    ok
}

pub unsafe extern "win64" fn VirtualBufferExceptionHandler(
    exception_code: u32,
    exception_info: *const c_void,
    buffer: *mut c_void,
) -> i32 {
    if exception_code != STATUS_ACCESS_VIOLATION_U32 || exception_info.is_null() || buffer.is_null()
    {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if memory::inaccessible(exception_info as usize, size_of::<usize>(), false).is_some() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let rec = exception_info.cast::<*const u8>().read_unaligned();
    // EXCEPTION_RECORD: NumberParameters at +24 (u32), ExceptionInformation[1] at +40 (usize).
    if rec.is_null() || memory::inaccessible(rec as usize, 48, false).is_some() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let num_params = rec.add(24).cast::<u32>().read_unaligned();
    if num_params < 2 {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let fault_addr = rec.add(40).cast::<usize>().read_unaligned();
    let Some(vb) = read_vb(buffer) else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    let commit = vb.commit_limit as usize;
    let reserve = vb.reserve_limit as usize;
    if fault_addr >= commit && fault_addr < reserve {
        if ExtendVirtualBuffer(buffer, fault_addr as *mut c_void) != FALSE {
            return EXCEPTION_CONTINUE_EXECUTION;
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_buffer_lifecycle_extend_trim_free_and_exception_filter() {
        unsafe {
            let _: unsafe extern "win64" fn(*mut c_void, usize, usize) -> BOOL =
                CreateVirtualBuffer;
            let _: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> BOOL =
                ExtendVirtualBuffer;
            let _: unsafe extern "win64" fn(*mut c_void) -> BOOL = TrimVirtualBuffer;
            let _: unsafe extern "win64" fn(*mut c_void) -> BOOL = FreeVirtualBuffer;
            let _: unsafe extern "win64" fn(u32, *const c_void, *mut c_void) -> i32 =
                VirtualBufferExceptionHandler;

            let mut raw = [0xCCu8; VB_SIZE + 2];
            let odd_vb = raw.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(CreateVirtualBuffer(odd_vb, PAGE_SIZE, 4 * PAGE_SIZE), TRUE);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(raw[VB_SIZE + 1], 0xCC);

            let vb = read_vb(odd_vb).unwrap();
            assert!(!vb.base.is_null());
            assert_eq!(vb.commit_limit as usize - vb.base as usize, PAGE_SIZE);
            assert_eq!(vb.reserve_limit as usize - vb.base as usize, 4 * PAGE_SIZE);

            // Write into first committed page.
            vb.base.cast::<u32>().write_unaligned(0xCAFE_BABE);
            assert_eq!(vb.base.cast::<u32>().read_unaligned(), 0xCAFE_BABE);

            // Extend into third page via ExtendVirtualBuffer.
            let page2 = (vb.base as usize + 2 * PAGE_SIZE + 17) as *mut c_void;
            assert_eq!(ExtendVirtualBuffer(odd_vb, page2), TRUE);
            let vb2 = read_vb(odd_vb).unwrap();
            assert_eq!(vb2.commit_limit as usize - vb2.base as usize, 3 * PAGE_SIZE);
            page2.cast::<u8>().write_unaligned(0x5A);
            assert_eq!(page2.cast::<u8>().read_unaligned(), 0x5A);

            // Synthetic EXCEPTION_POINTERS targeting uncommitted 4th page commits it.
            let mut rec = [0u8; 48];
            rec[0..4].copy_from_slice(&STATUS_ACCESS_VIOLATION_U32.to_le_bytes());
            rec[24..28].copy_from_slice(&2u32.to_le_bytes());
            let page3 = vb2.base as usize + 3 * PAGE_SIZE + 8;
            rec[40..48].copy_from_slice(&page3.to_le_bytes());
            let ep: [*const u8; 2] = [rec.as_ptr(), std::ptr::null()];
            assert_eq!(
                VirtualBufferExceptionHandler(
                    STATUS_ACCESS_VIOLATION_U32,
                    ep.as_ptr().cast(),
                    odd_vb,
                ),
                EXCEPTION_CONTINUE_EXECUTION
            );
            let vb3 = read_vb(odd_vb).unwrap();
            assert_eq!(vb3.commit_limit, vb3.reserve_limit);

            // Out-of-range fault continues search.
            let oob = vb3.reserve_limit as usize + 0x100;
            rec[40..48].copy_from_slice(&oob.to_le_bytes());
            assert_eq!(
                VirtualBufferExceptionHandler(
                    STATUS_ACCESS_VIOLATION_U32,
                    ep.as_ptr().cast(),
                    odd_vb,
                ),
                EXCEPTION_CONTINUE_SEARCH
            );

            // Trim decommits all pages back to base.
            assert_eq!(TrimVirtualBuffer(odd_vb), TRUE);
            let vb4 = read_vb(odd_vb).unwrap();
            assert_eq!(vb4.commit_limit, vb4.base);

            // Free releases the reservation and zeroes descriptor.
            assert_eq!(FreeVirtualBuffer(odd_vb), TRUE);
            let vb5 = read_vb(odd_vb).unwrap();
            assert!(vb5.base.is_null());
            assert_eq!(FreeVirtualBuffer(odd_vb), FALSE);
        }
    }
}
