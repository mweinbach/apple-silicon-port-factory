//! NT RTL heap tagging, usage reporting and zero-free validation helpers
//! (`RtlCreateTagHeap`, `RtlQueryTagHeap`, `RtlUsageHeap`, `RtlZeroHeap`).
//!
//! Structure layouts (`RTL_HEAP_TAG_INFO`, `RTL_HEAP_USAGE`,
//! `RTL_HEAP_USAGE_ENTRY`) and `HEAP_TAG_SHIFT` (18) follow PHNT `ntrtl.h`,
//! Windows SDK `winnt.h`, and ReactOS `sdk/lib/rtl/heap.c`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS,
};
use crate::heap;
use crate::kernel32::memory;
use crate::types::{HANDLE, LPCWSTR, LPWSTR, NTSTATUS};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::{Mutex, OnceLock};

const HEAP_TAG_SHIFT: u32 = 18;
const HEAP_MAXIMUM_TAG: u16 = 0x0FFF;
const MAX_TAG_CHARS: usize = 24;
const MAX_TAGS_PER_CALL: usize = 256;
// Windows `winnt.h` / PHNT `ntrtl.h` flag aliases for `RtlUsageHeap`.
const HEAP_USAGE_ALLOCATED_BLOCKS: u32 = heap::HEAP_REALLOC_IN_PLACE_ONLY; // 0x0000_0010
const HEAP_USAGE_FREE_BUFFER: u32 = heap::HEAP_ZERO_MEMORY; // 0x0000_0008

#[repr(C)]
#[derive(Clone, Copy)]
struct RtlHeapTagInfo {
    number_of_allocations: u32,
    number_of_frees: u32,
    bytes_allocated: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RtlHeapUsageEntry {
    next: *mut RtlHeapUsageEntry,
    address: *mut c_void,
    size: usize,
    allocator_back_trace_index: u16,
    tag_index: u16,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RtlHeapUsage {
    length: u32,
    _pad: u32,
    bytes_allocated: usize,
    bytes_committed: usize,
    bytes_reserved: usize,
    bytes_reserved_maximum: usize,
    entries: *mut RtlHeapUsageEntry,
    added_entries: *mut RtlHeapUsageEntry,
    removed_entries: *mut RtlHeapUsageEntry,
    reserved: [usize; 8],
}

const _: () = {
    assert!(HEAP_USAGE_ALLOCATED_BLOCKS == 0x0000_0010);
    assert!(HEAP_USAGE_FREE_BUFFER == 0x0000_0008);
    assert!(HEAP_MAXIMUM_TAG == 0x0FFF);
    assert!(size_of::<RtlHeapTagInfo>() == 16);
    assert!(offset_of!(RtlHeapTagInfo, bytes_allocated) == 8);
    assert!(size_of::<RtlHeapUsageEntry>() == 32);
    assert!(offset_of!(RtlHeapUsageEntry, address) == 8);
    assert!(offset_of!(RtlHeapUsageEntry, size) == 16);
    assert!(offset_of!(RtlHeapUsageEntry, tag_index) == 26);
    assert!(size_of::<RtlHeapUsage>() == 128);
    assert!(offset_of!(RtlHeapUsage, bytes_allocated) == 8);
    assert!(offset_of!(RtlHeapUsage, entries) == 40);
};

struct TagRecord {
    /// Stable NUL-terminated UTF-16 name buffer (kept alive across queries).
    name: Box<[u16]>,
    allocs: u32,
    frees: u32,
    bytes: usize,
}

#[derive(Default)]
struct HeapTagTable {
    tags: Vec<TagRecord>,
    default_allocs: u32,
    default_frees: u32,
    default_bytes: usize,
    /// Live private-heap block attributions: user ptr -> (tag_index, requested_size).
    blocks: HashMap<usize, (u16, usize)>,
}

fn tag_tables() -> &'static Mutex<HashMap<usize, HeapTagTable>> {
    static MAP: OnceLock<Mutex<HashMap<usize, HeapTagTable>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn usage_buffers() -> &'static Mutex<HashMap<usize, usize>> {
    static MAP: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[inline]
fn tag_index_from_flags(flags: u32) -> u16 {
    ((flags >> HEAP_TAG_SHIFT) as u16) & HEAP_MAXIMUM_TAG
}

/// Record a private-heap allocation for heap tag accounting.
/// Lock order is strictly `heap::custom_heaps` -> `tag_tables` (never reversed).
pub(crate) fn on_heap_alloc(handle: HANDLE, ptr: *mut c_void, size: usize, flags: u32) {
    if crate::shadow::heap_on() || handle == heap::process_heap() || ptr.is_null() {
        return;
    }
    let mut tables = crate::thread::defer_lock(tag_tables());
    let table = tables.entry(handle as usize).or_default();
    let raw_tag = tag_index_from_flags(flags);
    let tag = if raw_tag != 0 && usize::from(raw_tag) <= table.tags.len() {
        raw_tag
    } else {
        0
    };
    if tag == 0 {
        table.default_allocs = table.default_allocs.wrapping_add(1);
        table.default_bytes = table.default_bytes.saturating_add(size);
    } else {
        let rec = &mut table.tags[usize::from(tag - 1)];
        rec.allocs = rec.allocs.wrapping_add(1);
        rec.bytes = rec.bytes.saturating_add(size);
    }
    table.blocks.insert(ptr as usize, (tag, size));
}

/// Update private-heap tag accounting on reallocation.
pub(crate) fn on_heap_realloc(
    handle: HANDLE,
    old_ptr: *mut c_void,
    new_ptr: *mut c_void,
    old_size: usize,
    new_size: usize,
    flags: u32,
) {
    if crate::shadow::heap_on() || handle == heap::process_heap() || new_ptr.is_null() {
        return;
    }
    let mut tables = crate::thread::defer_lock(tag_tables());
    let table = tables.entry(handle as usize).or_default();
    let (old_tag, prev_size) = table
        .blocks
        .remove(&(old_ptr as usize))
        .unwrap_or((0, old_size));
    let req_tag = tag_index_from_flags(flags);
    let new_tag = if req_tag != 0 && usize::from(req_tag) <= table.tags.len() {
        req_tag
    } else if old_tag != 0 && usize::from(old_tag) <= table.tags.len() {
        old_tag
    } else {
        0
    };
    if old_tag == new_tag {
        if new_tag == 0 {
            table.default_bytes = table
                .default_bytes
                .saturating_sub(prev_size)
                .saturating_add(new_size);
        } else {
            let rec = &mut table.tags[usize::from(new_tag - 1)];
            rec.bytes = rec
                .bytes
                .saturating_sub(prev_size)
                .saturating_add(new_size);
        }
    } else {
        if old_tag == 0 {
            table.default_frees = table.default_frees.wrapping_add(1);
            table.default_bytes = table.default_bytes.saturating_sub(prev_size);
        } else if let Some(rec) = table.tags.get_mut(usize::from(old_tag - 1)) {
            rec.frees = rec.frees.wrapping_add(1);
            rec.bytes = rec.bytes.saturating_sub(prev_size);
        }
        if new_tag == 0 {
            table.default_allocs = table.default_allocs.wrapping_add(1);
            table.default_bytes = table.default_bytes.saturating_add(new_size);
        } else {
            let rec = &mut table.tags[usize::from(new_tag - 1)];
            rec.allocs = rec.allocs.wrapping_add(1);
            rec.bytes = rec.bytes.saturating_add(new_size);
        }
    }
    table.blocks.insert(new_ptr as usize, (new_tag, new_size));
}

/// Record a private-heap free for heap tag accounting.
pub(crate) fn on_heap_free(handle: HANDLE, ptr: *mut c_void) {
    if crate::shadow::heap_on() || handle == heap::process_heap() || ptr.is_null() {
        return;
    }
    let mut tables = crate::thread::defer_lock(tag_tables());
    let Some(table) = tables.get_mut(&(handle as usize)) else {
        return;
    };
    let Some((tag, size)) = table.blocks.remove(&(ptr as usize)) else {
        return;
    };
    if tag == 0 {
        table.default_frees = table.default_frees.wrapping_add(1);
        table.default_bytes = table.default_bytes.saturating_sub(size);
    } else if let Some(rec) = table.tags.get_mut(usize::from(tag - 1)) {
        rec.frees = rec.frees.wrapping_add(1);
        rec.bytes = rec.bytes.saturating_sub(size);
    }
}

/// Purge tag definitions and block attributions when a private heap is destroyed.
pub(crate) fn on_heap_destroy(handle: HANDLE) {
    if crate::shadow::heap_on() || handle == heap::process_heap() {
        return;
    }
    crate::thread::defer_lock(tag_tables()).remove(&(handle as usize));
}

unsafe fn read_wide_z_bounded(ptr: LPCWSTR, max_chars: usize) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return Some(Vec::new());
    }
    let bytes = memory::read_terminated_bytes::<2>(ptr as usize, max_chars).ok()?;
    Some(
        bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect(),
    )
}

unsafe fn read_multi_sz(ptr: LPCWSTR) -> Option<Vec<Vec<u16>>> {
    if ptr.is_null() {
        return None;
    }
    let mut names = Vec::new();
    let mut cursor = ptr as usize;
    while names.len() < MAX_TAGS_PER_CALL {
        let bytes = memory::read_terminated_bytes::<2>(cursor, 256).ok()?;
        let chars: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if chars.is_empty() {
            break;
        }
        cursor = cursor.checked_add((chars.len() + 1) * 2)?;
        names.push(chars);
    }
    Some(names)
}

fn format_tag_name(prefix: &[u16], name: &[u16]) -> Box<[u16]> {
    let mut out = Vec::with_capacity(MAX_TAG_CHARS + 1);
    for &ch in prefix.iter().chain(name.iter()) {
        if out.len() >= MAX_TAG_CHARS {
            break;
        }
        out.push(ch);
    }
    out.push(0);
    out.into_boxed_slice()
}

pub unsafe extern "win64" fn RtlCreateTagHeap(
    handle: HANDLE,
    _flags: u32,
    tag_prefix: LPCWSTR,
    tag_names: LPCWSTR,
) -> u32 {
    if heap::compatibility(handle).is_none() || tag_names.is_null() {
        return 0;
    }
    let Some(raw_prefix) = read_wide_z_bounded(tag_prefix, 256) else {
        return 0;
    };
    let Some(mut raw_names) = read_multi_sz(tag_names) else {
        return 0;
    };
    if raw_names.is_empty() {
        return 0;
    }

    // Per Windows NT / ReactOS convention, only a leading '!' on `tag_names`
    // resets the heap's tag table. '!' in `tag_prefix` (e.g. L"SMSS!") is a
    // literal prefix character.
    let mut reset = false;
    if let Some(first) = raw_names.first_mut() {
        if first.first() == Some(&(b'!' as u16)) {
            reset = true;
            first.remove(0);
            if first.is_empty() {
                raw_names.clear();
            }
        }
    }

    let mut tables = crate::thread::defer_lock(tag_tables());
    let table = tables.entry(handle as usize).or_default();
    if reset {
        table.tags.clear();
        table.blocks.retain(|_, (tag, _)| *tag == 0);
    }
    if raw_names.is_empty() {
        return 0;
    }
    // Tag index 0 is reserved as the heap's default untagged entry; user tags start at 1.
    let first_index = table.tags.len() + 1;
    if first_index + raw_names.len() - 1 > usize::from(HEAP_MAXIMUM_TAG) {
        return 0;
    }
    for name in raw_names {
        table.tags.push(TagRecord {
            name: format_tag_name(&raw_prefix, &name),
            allocs: 0,
            frees: 0,
            bytes: 0,
        });
    }
    (first_index as u32) << HEAP_TAG_SHIFT
}

pub unsafe extern "win64" fn RtlQueryTagHeap(
    handle: HANDLE,
    _flags: u32,
    tag_index: u16,
    reset_counters: u8,
    tag_info: *mut c_void,
) -> LPWSTR {
    if heap::compatibility(handle).is_none() {
        return null_mut();
    }
    if !tag_info.is_null()
        && memory::inaccessible(tag_info as usize, size_of::<RtlHeapTagInfo>(), true).is_some()
    {
        return null_mut();
    }
    if tag_index == 0 {
        static EMPTY_TAG: [u16; 1] = [0];
        if handle == heap::process_heap() {
            if !tag_info.is_null() {
                let (alloc_bytes, _) = heap::process_heap_usage();
                tag_info.cast::<RtlHeapTagInfo>().write_unaligned(RtlHeapTagInfo {
                    number_of_allocations: 0,
                    number_of_frees: 0,
                    bytes_allocated: alloc_bytes,
                });
            }
            return EMPTY_TAG.as_ptr() as LPWSTR;
        }
        let mut tables = crate::thread::defer_lock(tag_tables());
        let (allocs, frees, bytes) = if let Some(table) = tables.get_mut(&(handle as usize)) {
            let snapshot = (table.default_allocs, table.default_frees, table.default_bytes);
            if reset_counters != 0 {
                table.default_allocs = 0;
                table.default_frees = 0;
                table.default_bytes = 0;
            }
            snapshot
        } else {
            (0, 0, 0)
        };
        if !tag_info.is_null() {
            tag_info.cast::<RtlHeapTagInfo>().write_unaligned(RtlHeapTagInfo {
                number_of_allocations: allocs,
                number_of_frees: frees,
                bytes_allocated: bytes,
            });
        }
        return EMPTY_TAG.as_ptr() as LPWSTR;
    }

    let mut tables = crate::thread::defer_lock(tag_tables());
    let Some(table) = tables.get_mut(&(handle as usize)) else {
        return null_mut();
    };
    let Some(rec) = table.tags.get_mut(usize::from(tag_index - 1)) else {
        return null_mut();
    };
    if !tag_info.is_null() {
        tag_info.cast::<RtlHeapTagInfo>().write_unaligned(RtlHeapTagInfo {
            number_of_allocations: rec.allocs,
            number_of_frees: rec.frees,
            bytes_allocated: rec.bytes,
        });
    }
    if reset_counters != 0 {
        rec.allocs = 0;
        rec.frees = 0;
        rec.bytes = 0;
    }
    rec.name.as_mut_ptr()
}

unsafe fn free_tracked_usage_chain(head: *mut RtlHeapUsageEntry) {
    if head.is_null() {
        return;
    }
    let key = head as usize;
    let owned = crate::thread::defer_lock(usage_buffers())
        .remove(&key)
        .is_some();
    if owned {
        let _ = heap::free_in(heap::process_heap(), 0, head.cast());
    }
}

pub unsafe extern "win64" fn RtlUsageHeap(
    handle: HANDLE,
    flags: u32,
    usage: *mut c_void,
) -> NTSTATUS {
    if usage.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if memory::inaccessible(usage as usize, size_of::<RtlHeapUsage>(), true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    let out = usage.cast::<RtlHeapUsage>();
    let length = addr_of!((*out).length).read_unaligned();
    if length as usize != size_of::<RtlHeapUsage>() {
        return STATUS_INVALID_PARAMETER;
    }
    if heap::compatibility(handle).is_none() {
        return STATUS_INVALID_HANDLE;
    }

    if flags & HEAP_USAGE_FREE_BUFFER != 0 {
        let existing = addr_of!((*out).entries).read_unaligned();
        free_tracked_usage_chain(existing);
        addr_of_mut!((*out).entries).write_unaligned(null_mut());
        addr_of_mut!((*out).added_entries).write_unaligned(null_mut());
        addr_of_mut!((*out).removed_entries).write_unaligned(null_mut());
        return STATUS_SUCCESS;
    }

    let (allocated, committed) = if handle == heap::process_heap() {
        heap::process_heap_usage()
    } else {
        match heap::summary_with_flags(handle, flags & heap::HEAP_NO_SERIALIZE) {
            Ok(totals) => totals,
            Err(status) => return status,
        }
    };

    // Release any prior chain attached to this RTL_HEAP_USAGE before allocating a new one.
    let prior = addr_of!((*out).entries).read_unaligned();
    free_tracked_usage_chain(prior);
    addr_of_mut!((*out).entries).write_unaligned(null_mut());

    let mut head: *mut RtlHeapUsageEntry = null_mut();
    if flags & HEAP_USAGE_ALLOCATED_BLOCKS != 0 && handle != heap::process_heap() {
        let mut blocks = Vec::new();
        let mut prev: *const c_void = std::ptr::null();
        while let Ok((ptr, sz, _overhead)) = heap::walk_checked(handle, prev) {
            blocks.push((ptr, sz));
            prev = ptr;
        }
        if !blocks.is_empty() {
            let Some(total_bytes) = blocks.len().checked_mul(size_of::<RtlHeapUsageEntry>()) else {
                return STATUS_NO_MEMORY;
            };
            let raw = heap::alloc_in(heap::process_heap(), total_bytes, true)
                .cast::<RtlHeapUsageEntry>();
            if raw.is_null() {
                return STATUS_NO_MEMORY;
            }
            let block_tags: Vec<u16> = {
                let tables = crate::thread::defer_lock(tag_tables());
                let table = tables.get(&(handle as usize));
                blocks
                    .iter()
                    .map(|&(addr, _)| {
                        table
                            .and_then(|t| t.blocks.get(&(addr as usize)))
                            .map_or(0, |&(tag, _)| tag)
                    })
                    .collect()
            };
            for (i, (&(addr, size), &tag_index)) in
                blocks.iter().zip(block_tags.iter()).enumerate()
            {
                let next = if i + 1 < blocks.len() {
                    raw.add(i + 1)
                } else {
                    null_mut()
                };
                raw.add(i).write_unaligned(RtlHeapUsageEntry {
                    next,
                    address: addr,
                    size,
                    allocator_back_trace_index: 0,
                    tag_index,
                    _pad: 0,
                });
            }
            head = raw;
            crate::thread::defer_lock(usage_buffers()).insert(raw as usize, blocks.len());
        }
    }

    addr_of_mut!((*out).bytes_allocated).write_unaligned(allocated);
    addr_of_mut!((*out).bytes_committed).write_unaligned(committed);
    addr_of_mut!((*out).bytes_reserved).write_unaligned(committed);
    addr_of_mut!((*out).bytes_reserved_maximum).write_unaligned(committed);
    addr_of_mut!((*out).entries).write_unaligned(head);
    addr_of_mut!((*out).added_entries).write_unaligned(null_mut());
    addr_of_mut!((*out).removed_entries).write_unaligned(null_mut());
    STATUS_SUCCESS
}

/// Validates heap integrity and confirms no deferred guest free-list blocks
/// remain unzeroed (freed blocks are returned immediately to host storage).
pub unsafe extern "win64" fn RtlZeroHeap(handle: HANDLE, flags: u32) -> u8 {
    if handle == heap::process_heap() {
        return 1;
    }
    heap::summary_with_flags(handle, flags & heap::HEAP_NO_SERIALIZE).is_ok() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::{
        RtlAllocateHeap, RtlCreateHeap, RtlDestroyHeap, RtlFreeHeap, RtlReAllocateHeap,
    };

    unsafe fn read_utf16z(ptr: LPWSTR) -> String {
        let mut units = Vec::new();
        let mut i = 0;
        while *ptr.add(i) != 0 {
            units.push(*ptr.add(i));
            i += 1;
        }
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn heap_tags_usage_and_zero_work_on_private_and_process_heaps() {
        unsafe {
            let _: unsafe extern "win64" fn(HANDLE, u32, LPCWSTR, LPCWSTR) -> u32 =
                RtlCreateTagHeap;
            let _: unsafe extern "win64" fn(HANDLE, u32, u16, u8, *mut c_void) -> LPWSTR =
                RtlQueryTagHeap;
            let _: unsafe extern "win64" fn(HANDLE, u32, *mut c_void) -> NTSTATUS = RtlUsageHeap;
            let _: unsafe extern "win64" fn(HANDLE, u32) -> u8 = RtlZeroHeap;

            let h = RtlCreateHeap(0, null_mut(), 0, 0, null_mut(), std::ptr::null());
            assert!(!h.is_null());

            // '!' inside or leading tag_prefix is preserved literally and must NOT reset tags.
            let prefix1: Vec<u16> = "SMSS!".encode_utf16().chain([0]).collect();
            let names1: Vec<u16> = "ALPHA\0BETA\0\0".encode_utf16().collect();
            let base1 = RtlCreateTagHeap(h, 0, prefix1.as_ptr(), names1.as_ptr());
            assert_eq!(base1, 1u32 << HEAP_TAG_SHIFT);

            let prefix2: Vec<u16> = "!BANG_".encode_utf16().chain([0]).collect();
            let names2: Vec<u16> = "GAMMA\0\0".encode_utf16().collect();
            let base2 = RtlCreateTagHeap(h, 0, prefix2.as_ptr(), names2.as_ptr());
            assert_eq!(base2, 3u32 << HEAP_TAG_SHIFT);

            let q1 = RtlQueryTagHeap(h, 0, 1, 0, null_mut());
            assert!(!q1.is_null());
            assert_eq!(read_utf16z(q1), "SMSS!ALPHA");
            let q3 = RtlQueryTagHeap(h, 0, 3, 0, null_mut());
            assert!(!q3.is_null());
            assert_eq!(read_utf16z(q3), "!BANG_GAMMA");

            // Leading '!' on tag_names resets the tag table cleanly.
            let reset_names: Vec<u16> = "!ONE\0TWO\0\0".encode_utf16().collect();
            let base_reset = RtlCreateTagHeap(h, 0, prefix1.as_ptr(), reset_names.as_ptr());
            assert_eq!(base_reset, 1u32 << HEAP_TAG_SHIFT);
            assert_eq!(read_utf16z(RtlQueryTagHeap(h, 0, 1, 0, null_mut())), "SMSS!ONE");
            assert_eq!(read_utf16z(RtlQueryTagHeap(h, 0, 2, 0, null_mut())), "SMSS!TWO");
            assert!(RtlQueryTagHeap(h, 0, 3, 0, null_mut()).is_null());

            // Per-tag alloc, realloc (in-place/move and tag switch), free, and tag 0 accounting.
            let b1 = RtlAllocateHeap(h, 1u32 << HEAP_TAG_SHIFT, 48);
            let b2 = RtlAllocateHeap(h, 2u32 << HEAP_TAG_SHIFT, 80);
            let b0 = RtlAllocateHeap(h, 0, 24);
            assert!(!b1.is_null() && !b2.is_null() && !b0.is_null());

            let mut info = RtlHeapTagInfo {
                number_of_allocations: 99,
                number_of_frees: 99,
                bytes_allocated: 99,
            };
            assert!(!RtlQueryTagHeap(h, 0, 1, 0, (&mut info as *mut RtlHeapTagInfo).cast()).is_null());
            assert_eq!(info.number_of_allocations, 1);
            assert_eq!(info.number_of_frees, 0);
            assert_eq!(info.bytes_allocated, 48);

            assert!(!RtlQueryTagHeap(h, 0, 0, 0, (&mut info as *mut RtlHeapTagInfo).cast()).is_null());
            assert_eq!(info.number_of_allocations, 1);
            assert_eq!(info.number_of_frees, 0);
            assert_eq!(info.bytes_allocated, 24);

            // Realloc b1 keeping tag 1 -> updates bytes without extra alloc/free.
            let b1 = RtlReAllocateHeap(h, 0, b1, 64);
            assert!(!b1.is_null());
            assert!(!RtlQueryTagHeap(h, 0, 1, 0, (&mut info as *mut RtlHeapTagInfo).cast()).is_null());
            assert_eq!(info.number_of_allocations, 1);
            assert_eq!(info.number_of_frees, 0);
            assert_eq!(info.bytes_allocated, 64);

            // RtlUsageHeap flag verification (unaligned RTL_HEAP_USAGE):
            let mut raw = [0u8; size_of::<RtlHeapUsage>() + 2];
            let odd_usage = raw.as_mut_ptr().add(1).cast::<RtlHeapUsage>();
            addr_of_mut!((*odd_usage).length).write_unaligned(0);
            assert_eq!(
                RtlUsageHeap(h, HEAP_USAGE_ALLOCATED_BLOCKS, odd_usage.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlUsageHeap(h, 0, null_mut()), STATUS_INVALID_PARAMETER);

            addr_of_mut!((*odd_usage).length).write_unaligned(size_of::<RtlHeapUsage>() as u32);

            // HEAP_NO_SERIALIZE (0x01) must NOT allocate entries!
            assert_eq!(
                RtlUsageHeap(h, heap::HEAP_NO_SERIALIZE, odd_usage.cast()),
                STATUS_SUCCESS
            );
            let u_noser = odd_usage.read_unaligned();
            assert_eq!(u_noser.bytes_allocated, 64 + 80 + 24);
            assert!(u_noser.entries.is_null());

            // HEAP_USAGE_ALLOCATED_BLOCKS (0x10) enumerates blocks with tag indices.
            assert_eq!(
                RtlUsageHeap(h, HEAP_USAGE_ALLOCATED_BLOCKS, odd_usage.cast()),
                STATUS_SUCCESS
            );
            let u = odd_usage.read_unaligned();
            assert_eq!(u.bytes_allocated, 168);
            assert!(u.bytes_committed >= 168);
            assert!(!u.entries.is_null());

            let mut seen = Vec::new();
            let mut cur = u.entries;
            while !cur.is_null() {
                let e = cur.read_unaligned();
                seen.push((e.address, e.size, e.tag_index));
                cur = e.next;
            }
            assert_eq!(seen.len(), 3);
            assert!(seen.contains(&(b1, 64, 1)));
            assert!(seen.contains(&(b2, 80, 2)));
            assert!(seen.contains(&(b0, 24, 0)));

            // HEAP_USAGE_FREE_BUFFER (0x08) must validate handle first and leave entries intact on failure.
            assert_eq!(
                RtlUsageHeap(0xdead_0000usize as HANDLE, HEAP_USAGE_FREE_BUFFER, odd_usage.cast()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(odd_usage.read_unaligned().entries, u.entries);

            // Valid HEAP_USAGE_FREE_BUFFER frees and clears entries.
            assert_eq!(
                RtlUsageHeap(h, HEAP_USAGE_FREE_BUFFER, odd_usage.cast()),
                STATUS_SUCCESS
            );
            assert!(odd_usage.read_unaligned().entries.is_null());

            // Process heap reports totals without block enumeration.
            assert_eq!(
                RtlUsageHeap(
                    heap::process_heap(),
                    HEAP_USAGE_ALLOCATED_BLOCKS,
                    odd_usage.cast()
                ),
                STATUS_SUCCESS
            );
            assert!(odd_usage.read_unaligned().entries.is_null());

            // Freeing updates tag counters and reset_counters zeroes them after reading.
            assert_eq!(RtlFreeHeap(h, 0, b1), 1);
            assert!(!RtlQueryTagHeap(h, 0, 1, 1, (&mut info as *mut RtlHeapTagInfo).cast()).is_null());
            assert_eq!(info.number_of_allocations, 1);
            assert_eq!(info.number_of_frees, 1);
            assert_eq!(info.bytes_allocated, 0);
            assert!(!RtlQueryTagHeap(h, 0, 1, 0, (&mut info as *mut RtlHeapTagInfo).cast()).is_null());
            assert_eq!(info.number_of_allocations, 0);
            assert_eq!(info.number_of_frees, 0);
            assert_eq!(info.bytes_allocated, 0);

            // Lone "!\0\0" resets the tag table and returns 0.
            let clear_only: Vec<u16> = "!\0\0".encode_utf16().collect();
            assert_eq!(
                RtlCreateTagHeap(h, 0, std::ptr::null(), clear_only.as_ptr()),
                0
            );
            assert!(RtlQueryTagHeap(h, 0, 1, 0, null_mut()).is_null());

            // RtlZeroHeap succeeds on valid heaps and fails on invalid handles.
            assert_eq!(RtlZeroHeap(h, 0), 1);
            assert_eq!(RtlZeroHeap(heap::process_heap(), 0), 1);
            assert_eq!(RtlZeroHeap(0xdead_0000usize as HANDLE, 0), 0);

            assert_eq!(RtlFreeHeap(h, 0, b2), 1);
            assert_eq!(RtlFreeHeap(h, 0, b0), 1);
            assert!(RtlDestroyHeap(h).is_null());
            assert_eq!(RtlZeroHeap(h, 0), 0);
            assert!(RtlQueryTagHeap(h, 0, 0, 0, null_mut()).is_null());
            // Destroyed heap tag table must be purged (no leak / ID reuse hazard).
            assert!(!crate::thread::defer_lock(tag_tables()).contains_key(&(h as usize)));
        }
    }
}
