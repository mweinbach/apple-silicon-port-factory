//! Caller-managed handle tables adapted from Wine 12.0-rc2
//! dlls/ntdll/handletable.c and include/winternl.h.
//! Copyright 2004 Robert Shearman. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::kernel32::memory::{
    virtual_alloc, virtual_free, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use crate::types::NTSTATUS;
use std::ptr::null_mut;

// The first machine word of each free slot is a next pointer. The caller
// sets its low bit when publishing a live handle. Indexes are zero-based.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Table {
    count: u32,
    stride: u32,
    unused: [u32; 2],
    free: usize,
    first: usize,
    committed_end: usize,
    end: usize,
}
pub(super) const TABLE_BYTES: usize = std::mem::size_of::<Table>();
const _: () = assert!(TABLE_BYTES == 48);

impl Table {
    fn contains(&self, address: usize) -> bool {
        self.first != 0
            && self.stride >= 8
            && address >= self.first
            && address < self.committed_end
            && address < self.end
            && (address - self.first) % self.stride as usize == 0
    }

    unsafe fn grow(&mut self) -> bool {
        let stride = self.stride as usize;
        if stride < 8 || stride & 1 != 0 || self.count == 0 {
            return false;
        }
        if self.first == 0 {
            let Some(bytes) = stride
                .checked_mul(self.count as usize)
                .filter(|&n| n <= isize::MAX as usize)
            else {
                return false;
            };
            let Ok(address) = virtual_alloc(0, bytes, MEM_RESERVE, PAGE_READWRITE) else {
                return false;
            };
            self.first = address;
            self.committed_end = address;
            self.end = address + bytes;
        }
        let remaining = self.end.saturating_sub(self.committed_end) / stride;
        let count = remaining.min((4096 / stride).max(1));
        if count == 0 {
            return false;
        }
        let bytes = count * stride;
        let start = self.committed_end;
        if virtual_alloc(start, bytes, MEM_COMMIT, PAGE_READWRITE).is_err() {
            return false;
        }
        for index in 0..count {
            let current = start + index * stride;
            let next = if index + 1 == count {
                0
            } else {
                current + stride
            };
            (current as *mut usize).write_unaligned(next);
        }
        self.free = start;
        self.committed_end += bytes;
        true
    }
}

pub unsafe extern "win64" fn RtlInitializeHandleTable(count: u32, stride: u32, table: *mut u8) {
    if !table.is_null() {
        table.cast::<Table>().write_unaligned(Table {
            count,
            stride,
            ..Table::default()
        });
    }
}

pub unsafe extern "win64" fn RtlDestroyHandleTable(table: *mut u8) -> NTSTATUS {
    if table.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let t = table.cast::<Table>().read_unaligned();
    if t.first != 0 && virtual_free(t.first, 0, MEM_RELEASE).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    table.cast::<Table>().write_unaligned(Table::default());
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlAllocateHandle(table: *mut u8, index: *mut u32) -> *mut u8 {
    if table.is_null() {
        return null_mut();
    }
    let mut t = table.cast::<Table>().read_unaligned();
    if t.free == 0 && !t.grow() {
        // Preserve a successful reservation even if its first commit failed.
        table.cast::<Table>().write_unaligned(t);
        return null_mut();
    }
    let address = t.free;
    if !t.contains(address) {
        return null_mut();
    }
    t.free = (address as *const usize).read_unaligned();
    table.cast::<Table>().write_unaligned(t);
    if !index.is_null() {
        index.write_unaligned(((address - t.first) / t.stride as usize) as u32);
    }
    address as *mut u8
}

pub unsafe extern "win64" fn RtlIsValidHandle(table: *const u8, handle: *const u8) -> u8 {
    if table.is_null() || handle.is_null() {
        return 0;
    }
    let t = table.cast::<Table>().read_unaligned();
    (t.contains(handle as usize) && handle.read() & 1 != 0) as u8
}

pub unsafe extern "win64" fn RtlIsValidIndexHandle(
    table: *const u8,
    index: u32,
    out: *mut *mut u8,
) -> u8 {
    if table.is_null() {
        return 0;
    }
    let t = table.cast::<Table>().read_unaligned();
    if index >= t.count {
        return 0;
    }
    let Some(address) = t.first.checked_add(index as usize * t.stride as usize) else {
        return 0;
    };
    let handle = address as *mut u8;
    if RtlIsValidHandle(table, handle) == 0 {
        return 0;
    }
    if !out.is_null() {
        out.write_unaligned(handle);
    }
    1
}

pub unsafe extern "win64" fn RtlFreeHandle(table: *mut u8, handle: *mut u8) -> u8 {
    if RtlIsValidHandle(table, handle) == 0 {
        return 0;
    }
    let mut t = table.cast::<Table>().read_unaligned();
    handle.write_bytes(0, t.stride as usize);
    handle.cast::<usize>().write_unaligned(t.free);
    t.free = handle as usize;
    table.cast::<Table>().write_unaligned(t);
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_slots_grow_by_batch_and_only_marked_slots_are_live() {
        unsafe {
            let mut raw = [0xcdu8; 50];
            let table = raw.as_mut_ptr().add(1);
            RtlInitializeHandleTable(257, 16, table);
            let mut number = u32::MAX;
            let mut handles = Vec::new();
            for i in 0..257 {
                let handle = RtlAllocateHandle(table, &mut number);
                assert!(!handle.is_null());
                assert_eq!(number, i);
                assert_eq!(RtlIsValidHandle(table, handle), 0);
                handle.cast::<usize>().write_unaligned(1);
                handle.add(8).cast::<u64>().write_unaligned(123);
                assert_eq!(RtlIsValidHandle(table, handle), 1);
                assert_eq!(RtlIsValidHandle(table, handle.add(1)), 0);
                handles.push(handle);
            }
            assert!(RtlAllocateHandle(table, &mut number).is_null());
            let mut p = null_mut();
            assert_eq!(RtlIsValidIndexHandle(table, 256, &mut p), 1);
            assert_eq!(p, handles[256]);
            assert_eq!(RtlIsValidIndexHandle(table, u32::MAX, &mut p), 0);
            assert_eq!(p, handles[256]);
            assert_eq!(RtlFreeHandle(table, handles[37]), 1);
            assert_eq!(RtlFreeHandle(table, handles[37]), 0);
            assert_eq!(RtlIsValidIndexHandle(table, 37, &mut p), 0);
            assert_eq!(RtlAllocateHandle(table, &mut number), handles[37]);
            assert_eq!(number, 37);
            assert_eq!(handles[37].add(8).cast::<u64>().read_unaligned(), 0);
            assert_eq!(RtlDestroyHandleTable(table), STATUS_SUCCESS);
            assert_eq!((raw[0], raw[49]), (0xcd, 0xcd));
        }
    }
}
