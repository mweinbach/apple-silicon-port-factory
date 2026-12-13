//! NT RTL range list operations (`RtlDeleteRange`, `RtlDeleteOwnersRanges`,
//! `RtlFindRange`).
//!
//! Structure layouts (`RTL_RANGE_LIST`, `RTL_RANGE`, `RTLP_RANGE_LIST_ENTRY`)
//! and flag semantics follow WDK `ntddk.h`, ReactOS `sdk/lib/rtl/rangelist.c`
//! & `sdk/include/ndk/rtltypes.h`, and Geoff Chappell's `RTL_RANGE_LIST`
//! documentation. SPDX-License-Identifier: LGPL-2.1-or-later

use super::rtl_heap::valid_enumerator;
use super::{STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::heap;
use crate::kernel32::memory::inaccessible;
use crate::types::NTSTATUS;
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, addr_of_mut};

const STATUS_RANGE_NOT_FOUND: NTSTATUS = 0xC000_028Cu32 as i32;

const RTL_RANGE_SHARED: u8 = 0x01;
const RTLP_RANGE_LIST_ENTRY_MERGED: u16 = 0x0001;

const RTL_RANGE_LIST_SHARED_OK: u32 = 0x0000_0001;
const RTL_RANGE_LIST_NULL_CONFLICT_OK: u32 = 0x0000_0002;
const MAX_RANGE_NODES: usize = 65_536;

#[repr(C)]
#[derive(Clone, Copy)]
struct ListEntry {
    flink: *mut u8,
    blink: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RtlRangeList {
    list_head: ListEntry,
    flags: u32,
    count: u32,
    stamp: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RtlRange {
    start: u64,
    end: u64,
    user_data: *mut c_void,
    owner: *mut c_void,
    attributes: u8,
    flags: u8,
    _pad: [u8; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RtlRangeListEntry {
    start: u64,
    end: u64,
    /// When `private_flags & RTLP_RANGE_LIST_ENTRY_MERGED == 0`: `UserData`.
    /// When merged: `Merged.ListHead.Flink`.
    user_data_or_flink: *mut u8,
    /// When not merged: `Owner`.
    /// When merged: `Merged.ListHead.Blink`.
    owner_or_blink: *mut u8,
    attributes: u8,
    public_flags: u8,
    private_flags: u16,
    _pad: u32,
    list_entry: ListEntry,
}

const ENTRY_LIST_OFFSET: usize = offset_of!(RtlRangeListEntry, list_entry);
const MERGED_HEAD_OFFSET: usize = offset_of!(RtlRangeListEntry, user_data_or_flink);

const _: () = {
    assert!(size_of::<ListEntry>() == 16);
    assert!(size_of::<RtlRangeList>() == 32);
    assert!(offset_of!(RtlRangeList, count) == 20);
    assert!(offset_of!(RtlRangeList, stamp) == 24);
    assert!(size_of::<RtlRange>() == 40);
    assert!(size_of::<RtlRangeListEntry>() == 56);
    assert!(MERGED_HEAD_OFFSET == 16);
    assert!(offset_of!(RtlRangeListEntry, attributes) == 32);
    assert!(offset_of!(RtlRangeListEntry, public_flags) == 33);
    assert!(offset_of!(RtlRangeListEntry, private_flags) == 34);
    assert!(ENTRY_LIST_OFFSET == 40);
};

unsafe fn read_list_entry(addr: usize) -> Result<ListEntry, NTSTATUS> {
    if addr == 0 || inaccessible(addr, size_of::<ListEntry>(), false).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok((addr as *const ListEntry).read_unaligned())
}

unsafe fn read_node(entry_addr: usize) -> Result<RtlRangeListEntry, NTSTATUS> {
    if entry_addr == 0 || inaccessible(entry_addr, size_of::<RtlRangeListEntry>(), false).is_some()
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok((entry_addr as *const RtlRangeListEntry).read_unaligned())
}

unsafe fn unlink_link(link_addr: usize) -> Result<(), NTSTATUS> {
    if link_addr == 0 || inaccessible(link_addr, size_of::<ListEntry>(), true).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let link = (link_addr as *const ListEntry).read_unaligned();
    let flink = link.flink as usize;
    let blink = link.blink as usize;
    if flink == 0
        || blink == 0
        || inaccessible(flink, size_of::<ListEntry>(), true).is_some()
        || inaccessible(blink, size_of::<ListEntry>(), true).is_some()
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    addr_of_mut!((*(blink as *mut ListEntry)).flink).write_unaligned(link.flink);
    addr_of_mut!((*(flink as *mut ListEntry)).blink).write_unaligned(link.blink);
    addr_of_mut!((*(link_addr as *mut ListEntry)).flink).write_unaligned(link_addr as *mut u8);
    addr_of_mut!((*(link_addr as *mut ListEntry)).blink).write_unaligned(link_addr as *mut u8);
    Ok(())
}

unsafe fn release_if_process_heap(entry_addr: usize) {
    let _ = heap::free_in(heap::process_heap(), 0, entry_addr as *mut c_void);
}

/// Collect `RtlRangeListEntry` base addresses linked under `head_addr`.
unsafe fn collect_nodes(head_addr: usize) -> Result<Vec<usize>, NTSTATUS> {
    let head = read_list_entry(head_addr)?;
    let mut cur = head.flink as usize;
    let mut visited = HashSet::new();
    let mut nodes = Vec::new();
    while cur != head_addr {
        if cur == 0 || !visited.insert(cur) || nodes.len() >= MAX_RANGE_NODES {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let Some(entry_addr) = cur.checked_sub(ENTRY_LIST_OFFSET) else {
            return Err(STATUS_ACCESS_VIOLATION);
        };
        let node = read_node(entry_addr)?;
        nodes.push(entry_addr);
        cur = node.list_entry.flink as usize;
    }
    Ok(nodes)
}

unsafe fn update_merged_bounds(merged_addr: usize) -> Result<bool, NTSTATUS> {
    let sub_head = merged_addr + MERGED_HEAD_OFFSET;
    let subs = collect_nodes(sub_head)?;
    if subs.is_empty() {
        unlink_link(merged_addr + ENTRY_LIST_OFFSET)?;
        release_if_process_heap(merged_addr);
        return Ok(true);
    }
    if subs.len() == 1 {
        let only = read_node(subs[0])?;
        if inaccessible(merged_addr, size_of::<RtlRangeListEntry>(), true).is_some() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        let m = merged_addr as *mut RtlRangeListEntry;
        addr_of_mut!((*m).start).write_unaligned(only.start);
        addr_of_mut!((*m).end).write_unaligned(only.end);
        addr_of_mut!((*m).user_data_or_flink).write_unaligned(only.user_data_or_flink);
        addr_of_mut!((*m).owner_or_blink).write_unaligned(only.owner_or_blink);
        addr_of_mut!((*m).attributes).write_unaligned(only.attributes);
        addr_of_mut!((*m).public_flags).write_unaligned(only.public_flags);
        addr_of_mut!((*m).private_flags)
            .write_unaligned(only.private_flags & !RTLP_RANGE_LIST_ENTRY_MERGED);
        release_if_process_heap(subs[0]);
        return Ok(false);
    }
    let mut min_start = u64::MAX;
    let mut max_end = 0u64;
    let mut attrs = 0u8;
    for &sub_addr in &subs {
        let sub = read_node(sub_addr)?;
        min_start = min_start.min(sub.start);
        max_end = max_end.max(sub.end);
        attrs |= sub.attributes;
    }
    if inaccessible(merged_addr, size_of::<RtlRangeListEntry>(), true).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let m = merged_addr as *mut RtlRangeListEntry;
    addr_of_mut!((*m).start).write_unaligned(min_start);
    addr_of_mut!((*m).end).write_unaligned(max_end);
    addr_of_mut!((*m).attributes).write_unaligned(attrs);
    Ok(false)
}

unsafe fn remove_matching(
    range_list: *mut c_void,
    mut predicate: impl FnMut(&RtlRangeListEntry) -> bool,
) -> Result<u32, NTSTATUS> {
    if range_list.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let list_addr = range_list as usize;
    if inaccessible(list_addr, size_of::<RtlRangeList>(), true).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let nodes = collect_nodes(list_addr)?;
    let mut removed = 0u32;

    for entry_addr in nodes {
        let node = read_node(entry_addr)?;
        if node.private_flags & RTLP_RANGE_LIST_ENTRY_MERGED != 0 {
            let sub_head = entry_addr + MERGED_HEAD_OFFSET;
            let subs = collect_nodes(sub_head)?;
            let mut sub_removed = 0u32;
            for sub_addr in subs {
                let sub = read_node(sub_addr)?;
                if predicate(&sub) {
                    unlink_link(sub_addr + ENTRY_LIST_OFFSET)?;
                    release_if_process_heap(sub_addr);
                    sub_removed = sub_removed.saturating_add(1);
                }
            }
            if sub_removed > 0 {
                removed = removed.saturating_add(sub_removed);
                let _ = update_merged_bounds(entry_addr)?;
            }
        } else if predicate(&node) {
            unlink_link(entry_addr + ENTRY_LIST_OFFSET)?;
            release_if_process_heap(entry_addr);
            removed = removed.saturating_add(1);
        }
    }

    if removed > 0 {
        let list = range_list.cast::<RtlRangeList>();
        let old_count = addr_of!((*list).count).read_unaligned();
        let old_stamp = addr_of!((*list).stamp).read_unaligned();
        addr_of_mut!((*list).count).write_unaligned(old_count.saturating_sub(removed));
        addr_of_mut!((*list).stamp).write_unaligned(old_stamp.wrapping_add(1));
    }
    Ok(removed)
}

pub unsafe extern "win64" fn RtlDeleteRange(
    range_list: *mut c_void,
    start: u64,
    end: u64,
    owner: *mut c_void,
) -> NTSTATUS {
    if range_list.is_null() || start > end {
        return STATUS_INVALID_PARAMETER;
    }
    match remove_matching(range_list, |node| {
        node.start == start && node.end == end && node.owner_or_blink.cast::<c_void>() == owner
    }) {
        Ok(0) => STATUS_RANGE_NOT_FOUND,
        Ok(_) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn RtlDeleteOwnersRanges(
    range_list: *mut c_void,
    owner: *mut c_void,
) -> NTSTATUS {
    if range_list.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    match remove_matching(range_list, |node| {
        node.owner_or_blink.cast::<c_void>() == owner
    }) {
        Ok(_) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

unsafe fn invoke_conflict_callback(
    callback: usize,
    context: *mut c_void,
    node: &RtlRangeListEntry,
) -> Result<bool, NTSTATUS> {
    let mut range = RtlRange {
        start: node.start,
        end: node.end,
        user_data: node.user_data_or_flink.cast(),
        owner: node.owner_or_blink.cast(),
        attributes: node.attributes,
        flags: node.public_flags,
        _pad: [0; 6],
    };
    if crate::has_guest_dispatcher() {
        if !valid_enumerator(callback) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let res = crate::call_guest8(
            callback,
            context as u64,
            (&mut range as *mut RtlRange) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        return Ok((res as u8) != 0);
    }
    if cfg!(test) {
        let f: unsafe extern "win64" fn(*mut c_void, *mut RtlRange) -> u8 =
            std::mem::transmute(callback);
        return Ok(f(context, &mut range) != 0);
    }
    let _ = (&mut range, context);
    Err(STATUS_INVALID_PARAMETER)
}

unsafe fn node_conflicts(
    node: &RtlRangeListEntry,
    flags: u32,
    attr_avail_mask: u8,
    context: *mut c_void,
    callback: usize,
) -> Result<bool, NTSTATUS> {
    if (node.attributes & attr_avail_mask) != 0 {
        return Ok(false);
    }
    if (flags & RTL_RANGE_LIST_SHARED_OK) != 0 && (node.public_flags & RTL_RANGE_SHARED) != 0 {
        return Ok(false);
    }
    if (flags & RTL_RANGE_LIST_NULL_CONFLICT_OK) != 0 && node.owner_or_blink.is_null() {
        return Ok(false);
    }
    if callback != 0 && invoke_conflict_callback(callback, context, node)? {
        return Ok(false);
    }
    Ok(true)
}

unsafe fn collect_flat_ranges(list_addr: usize) -> Result<Vec<RtlRangeListEntry>, NTSTATUS> {
    let nodes = collect_nodes(list_addr)?;
    let mut flat = Vec::new();
    for entry_addr in nodes {
        let node = read_node(entry_addr)?;
        if node.private_flags & RTLP_RANGE_LIST_ENTRY_MERGED != 0 {
            let subs = collect_nodes(entry_addr + MERGED_HEAD_OFFSET)?;
            for sub_addr in subs {
                flat.push(read_node(sub_addr)?);
            }
        } else {
            flat.push(node);
        }
    }
    Ok(flat)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RtlFindRange(
    range_list: *mut c_void,
    minimum: u64,
    maximum: u64,
    length: u32,
    alignment: u32,
    flags: u32,
    attribute_available_mask: u8,
    context: *mut c_void,
    callback: usize,
    start_out: *mut u64,
) -> NTSTATUS {
    if range_list.is_null()
        || start_out.is_null()
        || length == 0
        || alignment == 0
        || minimum > maximum
    {
        return STATUS_INVALID_PARAMETER;
    }
    let list_addr = range_list as usize;
    if inaccessible(list_addr, size_of::<RtlRangeList>(), false).is_some()
        || inaccessible(start_out as usize, size_of::<u64>(), true).is_some()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let len = u64::from(length);
    let align = u64::from(alignment);
    let len_minus_one = len - 1;
    // Ensure `[minimum, maximum]` can hold `length` bytes without u64 overflow.
    if maximum - minimum < len_minus_one {
        return STATUS_RANGE_NOT_FOUND;
    }

    let entries = match collect_flat_ranges(list_addr) {
        Ok(v) => v,
        Err(status) => return status,
    };

    // Start at the highest aligned address `cand` where `cand + len - 1 <= maximum`.
    let max_start = maximum - len_minus_one;
    let mut cand = max_start - (max_start % align);
    if cand < minimum {
        return STATUS_RANGE_NOT_FOUND;
    }

    // Search top-down (matching NT/ReactOS `RtlFindRange`), jumping directly
    // below any conflicting range so huge address spaces terminate in O(N).
    loop {
        let cand_end = cand + len_minus_one;
        let mut lowest_conflict_start: Option<u64> = None;

        for entry in &entries {
            if entry.start <= cand_end && entry.end >= cand {
                let conflict = match node_conflicts(
                    entry,
                    flags,
                    attribute_available_mask,
                    context,
                    callback,
                ) {
                    Ok(c) => c,
                    Err(status) => return status,
                };
                if conflict {
                    lowest_conflict_start = Some(match lowest_conflict_start {
                        Some(prev) => prev.min(entry.start),
                        None => entry.start,
                    });
                }
            }
        }

        let Some(block_start) = lowest_conflict_start else {
            start_out.write_unaligned(cand);
            return STATUS_SUCCESS;
        };

        // Next candidate must end strictly before `block_start`, i.e.
        // `next_cand + len - 1 < block_start` => `next_cand + len <= block_start`.
        let Some(limit) = block_start.checked_sub(len) else {
            return STATUS_RANGE_NOT_FOUND;
        };
        let next = limit - (limit % align);
        if next < minimum || next >= cand {
            return STATUS_RANGE_NOT_FOUND;
        }
        cand = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    fn init_list(list: &mut RtlRangeList) {
        let head = (&mut list.list_head as *mut ListEntry).cast::<u8>();
        list.list_head = ListEntry {
            flink: head,
            blink: head,
        };
        list.flags = 0;
        list.count = 0;
        list.stamp = 0;
    }

    unsafe fn push_node(list: &mut RtlRangeList, node: *mut RtlRangeListEntry) {
        let head = (&mut list.list_head as *mut ListEntry).cast::<u8>();
        let tail = list.list_head.blink;
        let link = (&mut (*node).list_entry as *mut ListEntry).cast::<u8>();
        (*node).list_entry = ListEntry {
            flink: head,
            blink: tail,
        };
        (*(tail as *mut ListEntry)).flink = link;
        list.list_head.blink = link;
        list.count += 1;
        list.stamp += 1;
    }

    unsafe fn make_heap_node(
        start: u64,
        end: u64,
        owner: *mut c_void,
        attributes: u8,
        public_flags: u8,
    ) -> *mut RtlRangeListEntry {
        let raw = heap::alloc(size_of::<RtlRangeListEntry>(), true).cast::<RtlRangeListEntry>();
        assert!(!raw.is_null());
        raw.write_unaligned(RtlRangeListEntry {
            start,
            end,
            user_data_or_flink: null_mut(),
            owner_or_blink: owner.cast(),
            attributes,
            public_flags,
            private_flags: 0,
            _pad: 0,
            list_entry: ListEntry {
                flink: null_mut(),
                blink: null_mut(),
            },
        });
        raw
    }

    unsafe extern "win64" fn accept_attr_4(ctx: *mut c_void, range: *mut RtlRange) -> u8 {
        let seen = ctx.cast::<u64>();
        seen.write_unaligned(seen.read_unaligned() + 1);
        ((*range).attributes == 4) as u8
    }

    #[test]
    fn range_list_find_delete_and_owner_purge_work() {
        unsafe {
            let _: unsafe extern "win64" fn(*mut c_void, u64, u64, *mut c_void) -> NTSTATUS =
                RtlDeleteRange;
            let _: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> NTSTATUS =
                RtlDeleteOwnersRanges;
            let _: unsafe extern "win64" fn(
                *mut c_void,
                u64,
                u64,
                u32,
                u32,
                u32,
                u8,
                *mut c_void,
                usize,
                *mut u64,
            ) -> NTSTATUS = RtlFindRange;

            let mut list = RtlRangeList {
                list_head: ListEntry {
                    flink: null_mut(),
                    blink: null_mut(),
                },
                flags: 0,
                count: 0,
                stamp: 0,
                _pad: 0,
            };
            init_list(&mut list);

            let owner_a = 0x1000usize as *mut c_void;
            let owner_b = 0x2000usize as *mut c_void;
            let n1 = make_heap_node(0x1000, 0x1fff, owner_a, 0x02, 0);
            let n2 = make_heap_node(0x3000, 0x3fff, owner_b, 0x04, RTL_RANGE_SHARED);
            let n3 = make_heap_node(0x5000, 0x5fff, owner_a, 0x00, 0);
            push_node(&mut list, n1);
            push_node(&mut list, n2);
            push_node(&mut list, n3);

            // Odd-aligned output pointer.
            let mut raw_out = [0xeeu8; 10];
            let odd_out = raw_out.as_mut_ptr().add(1).cast::<u64>();

            // Top-down search in [0x0, 0x5fff] for 0x1000 aligned to 0x1000 finds 0x4000.
            assert_eq!(
                RtlFindRange(
                    (&mut list as *mut RtlRangeList).cast(),
                    0x0,
                    0x5fff,
                    0x1000,
                    0x1000,
                    0,
                    0,
                    null_mut(),
                    0,
                    odd_out,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(odd_out.read_unaligned(), 0x4000);
            assert_eq!(raw_out[0], 0xee);
            assert_eq!(raw_out[9], 0xee);

            // Searching [0x3000, 0x3fff] fails without SHARED_OK, succeeds with SHARED_OK.
            assert_eq!(
                RtlFindRange(
                    (&mut list as *mut RtlRangeList).cast(),
                    0x3000,
                    0x3fff,
                    0x1000,
                    0x1000,
                    0,
                    0,
                    null_mut(),
                    0,
                    odd_out,
                ),
                STATUS_RANGE_NOT_FOUND
            );
            assert_eq!(
                RtlFindRange(
                    (&mut list as *mut RtlRangeList).cast(),
                    0x3000,
                    0x3fff,
                    0x1000,
                    0x1000,
                    RTL_RANGE_LIST_SHARED_OK,
                    0,
                    null_mut(),
                    0,
                    odd_out,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(odd_out.read_unaligned(), 0x3000);

            // Conflict callback accepting attribute 4 allows [0x3000, 0x3fff].
            let mut calls = 0u64;
            assert_eq!(
                RtlFindRange(
                    (&mut list as *mut RtlRangeList).cast(),
                    0x3000,
                    0x3fff,
                    0x1000,
                    0x1000,
                    0,
                    0,
                    (&mut calls as *mut u64).cast(),
                    accept_attr_4 as *const () as usize,
                    odd_out,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(calls, 1);

            // AttributeAvailableMask = 0x02 skips n1 conflict.
            assert_eq!(
                RtlFindRange(
                    (&mut list as *mut RtlRangeList).cast(),
                    0x1000,
                    0x1fff,
                    0x1000,
                    0x1000,
                    0,
                    0x02,
                    null_mut(),
                    0,
                    odd_out,
                ),
                STATUS_SUCCESS
            );

            // Delete exact range: wrong owner fails, right owner succeeds.
            assert_eq!(
                RtlDeleteRange((&mut list as *mut RtlRangeList).cast(), 0x5000, 0x5fff, owner_b),
                STATUS_RANGE_NOT_FOUND
            );
            assert_eq!(
                RtlDeleteRange((&mut list as *mut RtlRangeList).cast(), 0x5000, 0x5fff, owner_a),
                STATUS_SUCCESS
            );
            assert_eq!(list.count, 2);

            // Delete remaining ranges for owner_a and owner_b.
            assert_eq!(
                RtlDeleteOwnersRanges((&mut list as *mut RtlRangeList).cast(), owner_a),
                STATUS_SUCCESS
            );
            assert_eq!(list.count, 1);
            assert_eq!(
                RtlDeleteOwnersRanges((&mut list as *mut RtlRangeList).cast(), owner_b),
                STATUS_SUCCESS
            );
            assert_eq!(list.count, 0);

            // Validation failures.
            assert_eq!(RtlDeleteRange(null_mut(), 0, 1, null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                RtlDeleteRange((&mut list as *mut RtlRangeList).cast(), 10, 5, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlFindRange(
                    (&mut list as *mut RtlRangeList).cast(),
                    0,
                    0x100,
                    0,
                    1,
                    0,
                    0,
                    null_mut(),
                    0,
                    odd_out,
                ),
                STATUS_INVALID_PARAMETER
            );
        }
    }
}
