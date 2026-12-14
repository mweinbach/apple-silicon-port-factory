//! DirectDraw Video Memory Heap Lifecycle & Free-Space Queries
//! (`VidMemInit`, `VidMemFini`, `VidMemAmountFree`, `VidMemLargestFree`)
//! for `ddraw.dll`.
//!
//! # Evidence & ABI verification
//! - `<dmemmgr.h>` (Windows 10 SDK `10.0.10240.0/um/dmemmgr.h`, MinGW-w64
//!   `dmemmgr.h`) and `<ddrawi.h>` (Windows 10 SDK `10.0.10240.0/um/ddrawi.h`):
//!   - `VMEMHEAP` (248 bytes = `0xf8`), `VMEML` (24 bytes = `0x18`), `VMEMR`
//!     (96 bytes = `0x60`), `VMEMHEAP_LINEAR = 0x1`, `VMEMHEAP_RECTANGULAR = 0x2`,
//!     `VMEMHEAP_ALIGNMENT = 0x4`.
//! - Retail Windows 7 x64 `dxg.sys` (`6.1.7600`, SHA-256
//!   `ad3dfc34f0f4af0ec7a2c018f7dcef72deca85e569baeba39484407956594d8b`,
//!   ImageBase `0x10000`) + matched `dxg.pdb` (`BBB1C86C1AF247E188DDC8DA3ABC2E401`):
//!   - `VidMemInit` (`0x12644..0x12717`) and caller `vDdInitHeaps`
//!     (`0x14d82..0x14db9`):
//!     `LPVMEMHEAP WINAPI VidMemInit(DWORD flags, FLATPTR start,
//!     FLATPTR width_or_end, DWORD height, DWORD pitch)`.
//!     Allocates zero-initialized 248-byte (`0xf8`) `VMEMHEAP`, sets `dwFlags`
//!     (`+0x00`), zeroes `Alignment.ddsCaps.dwCaps` (`+0x3c`), and initializes
//!     either a linear heap (`dwTotalSize = (width_or_end - start) + 1` at
//!     `+0x18`, initial `VMEML` at `freeList` `+0x08` with `ptr = start`,
//!     `size = dwTotalSize`, `allocList = NULL` at `+0x10`) or a rectangular
//!     heap (`stride = pitch` at `+0x04`, `dwTotalSize = height * pitch` at
//!     `+0x18`, initial `VMEMR` with `x = 0, y = 0, cx = width, cy = height,
//!     ptr = start, flags |= 1`).
//!   - `HeapVidMemFini` (`0x12740..0x1284c`, inlining `VidMemFini`):
//!     `void WINAPI VidMemFini(LPVMEMHEAP pvmh)`.
//!     Walks and releases `freeList` (`+0x08`) and `allocList` (`+0x10`),
//!     clears both list heads to `NULL`, and frees `pvmh`.
//!   - `DxDdGetAvailDriverMemory` (`0x1d8ce..0x1d958`, inlining linear and
//!     rectangular `VidMemAmountFree`):
//!     `DWORD WINAPI VidMemAmountFree(LPVMEMHEAP pvmh)`.
//!     Linear sums `VMEML.size` (`+0x10`) over `freeList` plus `allocList` nodes
//!     with `bDiscardable != 0` (`+0x14`); rectangular sums `VMEMR.cx * VMEMR.cy`
//!     (`+0x44` * `+0x48`) over `freeList` plus `allocList` nodes with
//!     `bDiscardable != 0` (`+0x58`).
//!   - `VidMemLargestFree`:
//!     `DWORD WINAPI VidMemLargestFree(LPVMEMHEAP pvmh)`.
//!     Scans `freeList` and returns the largest single free block size in bytes
//!     (`VMEML.size` for linear, `VMEMR.cx * VMEMR.cy` for rectangular).
//!
//! # Interoperability & Safety
//! - Rectangular heaps initialized by `VidMemInit` use NULL-terminated `VmemR`
//!   lists so they interoperate directly with `ddraw::vidmem::{VidMemAlloc,
//!   HeapVidMemAllocAligned, VidMemFree, DDHAL32_VidMemAlloc, DDHAL32_VidMemFree}`.
//! - `VidMemAmountFree` and `VidMemLargestFree` support both NULL-terminated
//!   `VmemR` lists and Windows `dxg.sys`-style circular `0x7fff_ffff`-sentinel
//!   `VmemR` lists, always computing area from `cx * cy`.
//! - Every guest `VMEMHEAP`, `VMEML`, and `VMEMR` pointer is page-validated via
//!   `guest::valid`, read/written unaligned, bounded by `MAX_LIST_NODES`,
//!   checked for list cycles, and validated against the shared `vidmem`
//!   ownership table (backed by `heap::ProcessView`, bounded by explicit caps,
//!   and serialized under one lock to prevent cross-owner corruption or nested
//!   deadlocks).
//! - Strictly guest-local: touches no host files, registry, network, or kernel
//!   display driver state.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null_mut, read_unaligned, write_bytes, write_unaligned};

use crate::user32::guest;

use super::vidmem::{
    with_state, NodeKind, VidMemState, VmemL, VmemR, MAX_LIST_NODES, VMEMHEAP_LINEAR,
    VMEMHEAP_RECTANGULAR, VMEMHEAP_SIZE,
};

const VMEMHEAP_ALIGNMENT: u32 = 0x4;
const VALID_VMEMHEAP_FLAGS: u32 = VMEMHEAP_LINEAR | VMEMHEAP_RECTANGULAR | VMEMHEAP_ALIGNMENT;

const VMEMR_IS_FREE: u32 = 0x1;
const RECT_SENTINEL_SIZE: u32 = 0x7fff_ffff;

// Verified Win64 byte offsets in `VMEMHEAP` (248 bytes = 0xf8, `<dmemmgr.h>`,
// retail x64 `dxg.sys` 0x12665..0x1284c, 0x13613..0x136a0, 0x14df0..0x14e14,
// 0x1517b..0x151ab).
const OFF_HEAP_FLAGS: usize = 0x00;
const OFF_HEAP_STRIDE: usize = 0x04;
const OFF_HEAP_FREE_LIST: usize = 0x08;
const OFF_HEAP_ALLOC_LIST: usize = 0x10;
const OFF_HEAP_TOTAL_SIZE: usize = 0x18;
const OFF_HEAP_GART_LIN: usize = 0x20;
const OFF_HEAP_GART_DEV: usize = 0x28;
const OFF_HEAP_COMMITED_SIZE: usize = 0x30;
const OFF_HEAP_COALESCE_COUNT: usize = 0x34;
const OFF_HEAP_ALIGNMENT: usize = 0x38;
const OFF_HEAP_ALIGN_CAPS: usize = 0x3c;
const OFF_HEAP_DDS_CAPS_EX: usize = 0xb4;
const OFF_HEAP_DDS_CAPS_EX_ALT: usize = 0xc0;
const OFF_HEAP_PHYS_AGP_BASE: usize = 0xd0;
const OFF_HEAP_HDEV_AGP: usize = 0xd8;
const OFF_HEAP_PV_PHYS_RSRV: usize = 0xe0;
const OFF_HEAP_AGP_COMMIT_MASK: usize = 0xe8;
const OFF_HEAP_AGP_COMMIT_MASK_SIZE: usize = 0xf0;

/// Full Win64 `VMEMHEAP` layout check against `<dmemmgr.h>` and `dxg.sys`.
#[allow(dead_code)]
#[repr(C)]
struct VmemHeapLayout {
    dw_flags: u32,
    stride: u32,
    free_list: *mut c_void,
    alloc_list: *mut c_void,
    dw_total_size: u32,
    fp_gart_lin: usize,
    fp_gart_dev: usize,
    dw_commited_size: u32,
    dw_coalesce_count: u32,
    alignment_dw_size: u32,
    alignment_dds_caps: u32,
    alignment_rest: [u8; 116],
    dds_caps_ex: [u32; 3],
    dds_caps_ex_alt: [u32; 3],
    li_phys_agp_base: i64,
    hdev_agp: *mut c_void,
    pv_phys_rsrv: *mut c_void,
    p_agp_commit_mask: *mut u8,
    dw_agp_commit_mask_size: u32,
}

const _: () = {
    assert!(size_of::<VmemHeapLayout>() == VMEMHEAP_SIZE);
    assert!(offset_of!(VmemHeapLayout, dw_flags) == OFF_HEAP_FLAGS);
    assert!(offset_of!(VmemHeapLayout, stride) == OFF_HEAP_STRIDE);
    assert!(offset_of!(VmemHeapLayout, free_list) == OFF_HEAP_FREE_LIST);
    assert!(offset_of!(VmemHeapLayout, alloc_list) == OFF_HEAP_ALLOC_LIST);
    assert!(offset_of!(VmemHeapLayout, dw_total_size) == OFF_HEAP_TOTAL_SIZE);
    assert!(offset_of!(VmemHeapLayout, fp_gart_lin) == OFF_HEAP_GART_LIN);
    assert!(offset_of!(VmemHeapLayout, fp_gart_dev) == OFF_HEAP_GART_DEV);
    assert!(offset_of!(VmemHeapLayout, dw_commited_size) == OFF_HEAP_COMMITED_SIZE);
    assert!(offset_of!(VmemHeapLayout, dw_coalesce_count) == OFF_HEAP_COALESCE_COUNT);
    assert!(offset_of!(VmemHeapLayout, alignment_dw_size) == OFF_HEAP_ALIGNMENT);
    assert!(offset_of!(VmemHeapLayout, alignment_dds_caps) == OFF_HEAP_ALIGN_CAPS);
    assert!(offset_of!(VmemHeapLayout, dds_caps_ex) == OFF_HEAP_DDS_CAPS_EX);
    assert!(offset_of!(VmemHeapLayout, dds_caps_ex_alt) == OFF_HEAP_DDS_CAPS_EX_ALT);
    assert!(offset_of!(VmemHeapLayout, li_phys_agp_base) == OFF_HEAP_PHYS_AGP_BASE);
    assert!(offset_of!(VmemHeapLayout, hdev_agp) == OFF_HEAP_HDEV_AGP);
    assert!(offset_of!(VmemHeapLayout, pv_phys_rsrv) == OFF_HEAP_PV_PHYS_RSRV);
    assert!(offset_of!(VmemHeapLayout, p_agp_commit_mask) == OFF_HEAP_AGP_COMMIT_MASK);
    assert!(offset_of!(VmemHeapLayout, dw_agp_commit_mask_size) == OFF_HEAP_AGP_COMMIT_MASK_SIZE);

    assert!(size_of::<VmemL>() == 0x18);
    assert!(offset_of!(VmemL, next) == 0x00);
    assert!(offset_of!(VmemL, ptr) == 0x08);
    assert!(offset_of!(VmemL, size) == 0x10);
    assert!(offset_of!(VmemL, discardable) == 0x14);

    assert!(size_of::<VmemR>() == 0x60);
    assert!(offset_of!(VmemR, next) == 0x00);
    assert!(offset_of!(VmemR, prev) == 0x08);
    assert!(offset_of!(VmemR, up) == 0x10);
    assert!(offset_of!(VmemR, down) == 0x18);
    assert!(offset_of!(VmemR, left) == 0x20);
    assert!(offset_of!(VmemR, right) == 0x28);
    assert!(offset_of!(VmemR, ptr) == 0x30);
    assert!(offset_of!(VmemR, size) == 0x38);
    assert!(offset_of!(VmemR, x) == 0x3c);
    assert!(offset_of!(VmemR, y) == 0x40);
    assert!(offset_of!(VmemR, cx) == 0x44);
    assert!(offset_of!(VmemR, cy) == 0x48);
    assert!(offset_of!(VmemR, flags) == 0x4c);
    assert!(offset_of!(VmemR, bits) == 0x50);
    assert!(offset_of!(VmemR, discardable) == 0x58);
};

#[inline]
unsafe fn heap_rd<T: Copy>(heap: *const u8, off: usize) -> T {
    read_unaligned(heap.add(off).cast::<T>())
}

#[inline]
unsafe fn heap_wr<T>(heap: *mut u8, off: usize, val: T) {
    write_unaligned(heap.add(off).cast::<T>(), val);
}

#[inline]
unsafe fn valid_heap(pvmh: *const c_void, write: bool) -> bool {
    !pvmh.is_null() && guest::valid(pvmh as usize, VMEMHEAP_SIZE, write)
}

#[inline]
unsafe fn valid_vmeml(p: *const VmemL) -> bool {
    !p.is_null() && guest::valid(p as usize, size_of::<VmemL>(), false)
}

#[inline]
unsafe fn valid_vmemr(p: *const VmemR) -> bool {
    !p.is_null() && guest::valid(p as usize, size_of::<VmemR>(), false)
}

/// Validates and traverses a NULL-terminated `VMEML` list with cycle detection,
/// ownership validation, and node count bound. Returns `false` if any node is
/// inaccessible, cross-owner, or cyclic.
unsafe fn walk_linear_list(
    state: &VidMemState,
    heap_addr: usize,
    head: *const VmemL,
    mut visit: impl FnMut(&VmemL),
) -> bool {
    let mut cur = head;
    let mut visited = HashSet::new();
    let mut steps = 0usize;
    while !cur.is_null() {
        if steps >= MAX_LIST_NODES
            || !valid_vmeml(cur)
            || !state.node_allowed_for_heap(heap_addr, cur as usize, NodeKind::Linear)
            || !visited.insert(cur as usize)
        {
            return false;
        }
        steps += 1;
        let node = read_unaligned(cur);
        visit(&node);
        cur = node.next;
    }
    true
}

/// Validates and traverses either a NULL-terminated `VMEMR` list (as used by
/// `ddraw::vidmem`) or a Windows `dxg.sys`-style circular doubly-linked `VMEMR`
/// list headed by a `size == 0x7fff_ffff` sentinel node. Returns `false` if any
/// visited node is inaccessible, cross-owner, cyclic, or exceeds `MAX_LIST_NODES`.
unsafe fn walk_rect_list(
    state: &VidMemState,
    heap_addr: usize,
    head: *const VmemR,
    mut visit: impl FnMut(&VmemR),
) -> bool {
    if head.is_null() {
        return true;
    }
    if !valid_vmemr(head) || !state.node_allowed_for_heap(heap_addr, head as usize, NodeKind::Rect) {
        return false;
    }
    let first = read_unaligned(head);
    let mut visited = HashSet::new();
    let mut steps = 0usize;

    if first.size == RECT_SENTINEL_SIZE {
        // Windows dxg.sys circular doubly-linked list headed by sentinel.
        visited.insert(head as usize);
        let mut cur: *const VmemR = first.next;
        while cur != head {
            if steps >= MAX_LIST_NODES
                || cur.is_null()
                || !valid_vmemr(cur)
                || !state.node_allowed_for_heap(heap_addr, cur as usize, NodeKind::Rect)
                || !visited.insert(cur as usize)
            {
                return false;
            }
            steps += 1;
            let node = read_unaligned(cur);
            if node.size == RECT_SENTINEL_SIZE {
                break;
            }
            visit(&node);
            cur = node.next;
        }
        return true;
    }

    // NULL-terminated VMEMR list (vidmem.rs / VidMemInit format).
    let mut cur = head;
    while !cur.is_null() {
        if steps >= MAX_LIST_NODES
            || !valid_vmemr(cur)
            || !state.node_allowed_for_heap(heap_addr, cur as usize, NodeKind::Rect)
            || !visited.insert(cur as usize)
        {
            return false;
        }
        steps += 1;
        let node = read_unaligned(cur);
        if node.size == RECT_SENTINEL_SIZE {
            break;
        }
        visit(&node);
        cur = node.next;
    }
    true
}

/// `LPVMEMHEAP WINAPI VidMemInit(DWORD flags, FLATPTR start, FLATPTR width_or_end, DWORD height, DWORD pitch)`
/// (`dxg.sys` `0x12644..0x12717`).
pub unsafe extern "win64" fn VidMemInit(
    flags: u32,
    start: usize,
    width_or_end: usize,
    height: u32,
    pitch: u32,
) -> *mut c_void {
    let is_linear = (flags & VMEMHEAP_LINEAR) != 0;
    let is_rect = (flags & VMEMHEAP_RECTANGULAR) != 0;
    if !(is_linear ^ is_rect) || (flags & !VALID_VMEMHEAP_FLAGS) != 0 {
        return null_mut();
    }

    if is_linear {
        if width_or_end < start {
            return null_mut();
        }
        let span = width_or_end - start;
        if span >= u32::MAX as usize {
            return null_mut();
        }
        let total_size = (span + 1) as u32;
        if start.checked_add(total_size as usize).is_none() {
            return null_mut();
        }

        with_state(|state| {
            let Some((pvmh, root_raw)) = state.create_owned_heap(NodeKind::Linear) else {
                return null_mut();
            };
            let root = root_raw.cast::<VmemL>();
            write_unaligned(
                root,
                VmemL {
                    next: null_mut(),
                    ptr: start,
                    size: total_size,
                    discardable: 0,
                },
            );

            let heap = pvmh.cast::<u8>();
            heap_wr(heap, OFF_HEAP_FLAGS, flags);
            heap_wr(heap, OFF_HEAP_STRIDE, 0u32);
            heap_wr(heap, OFF_HEAP_FREE_LIST, root);
            heap_wr(heap, OFF_HEAP_ALLOC_LIST, null_mut::<VmemL>());
            heap_wr(heap, OFF_HEAP_TOTAL_SIZE, total_size);
            heap_wr(heap, OFF_HEAP_ALIGN_CAPS, 0u32);
            pvmh
        })
    } else {
        if width_or_end == 0 || width_or_end > u32::MAX as usize || height == 0 || pitch == 0 {
            return null_mut();
        }
        let width = width_or_end as u32;
        if pitch < width || width == RECT_SENTINEL_SIZE || height == RECT_SENTINEL_SIZE {
            return null_mut();
        }
        let Some(total_size) = height.checked_mul(pitch) else {
            return null_mut();
        };
        let Some(rect_area) = width.checked_mul(height) else {
            return null_mut();
        };
        if rect_area == RECT_SENTINEL_SIZE || start.checked_add(total_size as usize).is_none() {
            return null_mut();
        }

        with_state(|state| {
            let Some((pvmh, root_raw)) = state.create_owned_heap(NodeKind::Rect) else {
                return null_mut();
            };
            let root = root_raw.cast::<VmemR>();
            write_unaligned(
                root,
                VmemR {
                    next: null_mut(),
                    prev: null_mut(),
                    up: null_mut(),
                    down: null_mut(),
                    left: null_mut(),
                    right: null_mut(),
                    ptr: start,
                    size: rect_area,
                    x: 0,
                    y: 0,
                    cx: width,
                    cy: height,
                    flags: VMEMR_IS_FREE,
                    bits: start,
                    discardable: 0,
                },
            );

            let heap = pvmh.cast::<u8>();
            heap_wr(heap, OFF_HEAP_FLAGS, flags);
            heap_wr(heap, OFF_HEAP_STRIDE, pitch);
            heap_wr(heap, OFF_HEAP_FREE_LIST, root);
            heap_wr(heap, OFF_HEAP_ALLOC_LIST, null_mut::<VmemR>());
            heap_wr(heap, OFF_HEAP_TOTAL_SIZE, total_size);
            heap_wr(heap, OFF_HEAP_ALIGN_CAPS, 0u32);
            pvmh
        })
    }
}

/// `void WINAPI VidMemFini(LPVMEMHEAP pvmh)` (`dxg.sys` `HeapVidMemFini` `0x127a4..0x1284c`).
pub unsafe extern "win64" fn VidMemFini(pvmh: *mut c_void) {
    if pvmh.is_null() {
        return;
    }
    with_state(|state| {
        let heap_addr = pvmh as usize;
        if let Some(owned_heap) = state.take_owned_heap(heap_addr) {
            state.reclaim_heap_nodes(heap_addr);
            if valid_heap(pvmh, true) {
                write_bytes(pvmh.cast::<u8>(), 0, VMEMHEAP_SIZE);
            }
            drop(owned_heap);
            return;
        }

        if !valid_heap(pvmh, true) || !state.heap_addr_allowed(heap_addr) {
            return;
        }
        // Caller-owned VMEMHEAP buffer: detach list heads if flags identify a valid
        // video memory heap, and reclaim all runtime-owned nodes associated with
        // this heap without freeing guest-owned storage.
        let heap = pvmh.cast::<u8>();
        let flags = heap_rd::<u32>(heap, OFF_HEAP_FLAGS);
        let is_linear = (flags & VMEMHEAP_LINEAR) != 0;
        let is_rect = (flags & VMEMHEAP_RECTANGULAR) != 0;
        if is_linear ^ is_rect {
            heap_wr(heap, OFF_HEAP_FREE_LIST, null_mut::<c_void>());
            heap_wr(heap, OFF_HEAP_ALLOC_LIST, null_mut::<c_void>());
        }
        state.reclaim_heap_nodes(heap_addr);
    });
}

/// `DWORD WINAPI VidMemAmountFree(LPVMEMHEAP pvmh)`
/// (`dxg.sys` `DxDdGetAvailDriverMemory` `0x1d8ce..0x1d958`).
pub unsafe extern "win64" fn VidMemAmountFree(pvmh: *mut c_void) -> u32 {
    with_state(|state| {
        if !valid_heap(pvmh, false) || !state.heap_addr_allowed(pvmh as usize) {
            return 0;
        }
        let heap_addr = pvmh as usize;
        let heap = pvmh.cast::<u8>();
        let flags = heap_rd::<u32>(heap, OFF_HEAP_FLAGS);
        let is_linear = (flags & VMEMHEAP_LINEAR) != 0;
        let is_rect = (flags & VMEMHEAP_RECTANGULAR) != 0;
        if !(is_linear ^ is_rect) {
            return 0;
        }

        let mut total = 0u32;
        if is_linear {
            let free_head = heap_rd::<*const VmemL>(heap, OFF_HEAP_FREE_LIST);
            if !walk_linear_list(state, heap_addr, free_head, |n| {
                total = total.saturating_add(n.size);
            }) {
                return 0;
            }
            let alloc_head = heap_rd::<*const VmemL>(heap, OFF_HEAP_ALLOC_LIST);
            if !walk_linear_list(state, heap_addr, alloc_head, |n| {
                if n.discardable != 0 {
                    total = total.saturating_add(n.size);
                }
            }) {
                return 0;
            }
        } else {
            let free_head = heap_rd::<*const VmemR>(heap, OFF_HEAP_FREE_LIST);
            if !walk_rect_list(state, heap_addr, free_head, |n| {
                total = total.saturating_add(n.cx.saturating_mul(n.cy));
            }) {
                return 0;
            }
            let alloc_head = heap_rd::<*const VmemR>(heap, OFF_HEAP_ALLOC_LIST);
            if !walk_rect_list(state, heap_addr, alloc_head, |n| {
                if n.discardable != 0 {
                    total = total.saturating_add(n.cx.saturating_mul(n.cy));
                }
            }) {
                return 0;
            }
        }
        total
    })
}

/// `DWORD WINAPI VidMemLargestFree(LPVMEMHEAP pvmh)`.
pub unsafe extern "win64" fn VidMemLargestFree(pvmh: *mut c_void) -> u32 {
    with_state(|state| {
        if !valid_heap(pvmh, false) || !state.heap_addr_allowed(pvmh as usize) {
            return 0;
        }
        let heap_addr = pvmh as usize;
        let heap = pvmh.cast::<u8>();
        let flags = heap_rd::<u32>(heap, OFF_HEAP_FLAGS);
        let is_linear = (flags & VMEMHEAP_LINEAR) != 0;
        let is_rect = (flags & VMEMHEAP_RECTANGULAR) != 0;
        if !(is_linear ^ is_rect) {
            return 0;
        }

        let mut largest = 0u32;
        if is_linear {
            let free_head = heap_rd::<*const VmemL>(heap, OFF_HEAP_FREE_LIST);
            if !walk_linear_list(state, heap_addr, free_head, |n| {
                largest = largest.max(n.size);
            }) {
                return 0;
            }
        } else {
            let free_head = heap_rd::<*const VmemR>(heap, OFF_HEAP_FREE_LIST);
            if !walk_rect_list(state, heap_addr, free_head, |n| {
                largest = largest.max(n.cx.saturating_mul(n.cy));
            }) {
                return 0;
            }
        }
        largest
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::vidmem::{
        HeapVidMemAllocAligned, SurfaceAlignment, VidMem, VidMemAlloc, VidMemFree,
    };

    #[test]
    fn linear_lifecycle_fragmentation_discardable_and_fini() {
        unsafe {
            let base: usize = 0x1000_0000;
            let h = VidMemInit(VMEMHEAP_LINEAR, base, base + 4095, 0, 0);
            assert!(!h.is_null());

            let hb = h.cast::<u8>();
            assert_eq!(heap_rd::<u32>(hb, OFF_HEAP_FLAGS), VMEMHEAP_LINEAR);
            assert_eq!(heap_rd::<u32>(hb, OFF_HEAP_TOTAL_SIZE), 4096);
            assert!(heap_rd::<*mut VmemL>(hb, OFF_HEAP_ALLOC_LIST).is_null());
            assert_eq!(VidMemAmountFree(h), 4096);
            assert_eq!(VidMemLargestFree(h), 4096);

            // Real allocations reduce AmountFree and LargestFree accurately.
            let a = VidMemAlloc(h, 512, 1);
            let b = VidMemAlloc(h, 1536, 1);
            let c = VidMemAlloc(h, 1024, 1);
            assert_eq!(a, base);
            assert_eq!(b, base + 512);
            assert_eq!(c, base + 2048);
            assert_eq!(VidMemAmountFree(h), 1024);
            assert_eq!(VidMemLargestFree(h), 1024);

            // Allocate remaining 1024 bytes -> heap completely full (0 free).
            let d = VidMemAlloc(h, 1024, 1);
            assert_eq!(d, base + 3072);
            assert_eq!(VidMemAmountFree(h), 0);
            assert_eq!(VidMemLargestFree(h), 0);

            // Free `a` (512), `c` (1024), and `d` (1024 -> coalesces with `c` to 2048)
            // while `b` (1536) remains allocated.
            VidMemFree(h, a);
            VidMemFree(h, c);
            VidMemFree(h, d);
            assert_eq!(VidMemAmountFree(h), 2560);
            assert_eq!(VidMemLargestFree(h), 2048);

            // Marking `b` discardable includes it in AmountFree (dxg.sys 0x1d8f3)
            // while LargestFree still reflects the largest freeList block.
            let alloc_node = heap_rd::<*mut VmemL>(hb, OFF_HEAP_ALLOC_LIST);
            assert!(!alloc_node.is_null());
            let mut an = read_unaligned(alloc_node);
            assert_eq!((an.ptr, an.size), (b, 1536));
            an.discardable = 1;
            write_unaligned(alloc_node, an);
            assert_eq!(VidMemAmountFree(h), 4096);
            assert_eq!(VidMemLargestFree(h), 2048);

            // Restore non-discardable and free `b` -> full coalesced 4096.
            an.discardable = 0;
            write_unaligned(alloc_node, an);
            VidMemFree(h, b);
            assert_eq!(VidMemAmountFree(h), 4096);
            assert_eq!(VidMemLargestFree(h), 4096);

            VidMemFini(h);
        }
    }

    #[test]
    fn rectangular_lifecycle_aligned_alloc_and_dxg_sentinel_heap() {
        unsafe {
            let base: usize = 0x2000_0000;
            let h = VidMemInit(VMEMHEAP_RECTANGULAR, base, 512, 256, 512);
            assert!(!h.is_null());
            let hb = h.cast::<u8>();
            assert_eq!(heap_rd::<u32>(hb, OFF_HEAP_FLAGS), VMEMHEAP_RECTANGULAR);
            assert_eq!(heap_rd::<u32>(hb, OFF_HEAP_STRIDE), 512);
            assert_eq!(heap_rd::<u32>(hb, OFF_HEAP_TOTAL_SIZE), 512 * 256);
            assert_eq!(VidMemAmountFree(h), 131_072);
            assert_eq!(VidMemLargestFree(h), 131_072);

            let a = VidMemAlloc(h, 128, 64);
            assert_eq!(a, base);
            assert_eq!(VidMemAmountFree(h), 131_072 - 128 * 64);
            assert_eq!(VidMemLargestFree(h), 512 * 192);

            // HeapVidMemAllocAligned against VidMem wrapping VidMemInit heap.
            let mut vm = VidMem {
                flags: 2, // VIDMEM_ISRECTANGULAR
                fp_start: base,
                fp_end_or_width: 512,
                caps: 0,
                caps_alt: 0,
                lp_heap: h,
            };
            let align = SurfaceAlignment {
                first_align: 64,
                second_align: 32,
                flags: 0,
                reserved2: 0,
            };
            let mut pitch = 0i32;
            let b = HeapVidMemAllocAligned(
                (&mut vm as *mut VidMem).cast(),
                64,
                64,
                (&align as *const SurfaceAlignment).cast(),
                &mut pitch,
            );
            assert_ne!(b, 0);
            assert_eq!(pitch, 512);
            assert_eq!(VidMemAmountFree(h), 131_072 - 128 * 64 - 64 * 64);
            assert!(VidMemLargestFree(h) <= VidMemAmountFree(h));

            VidMemFree(h, b);
            VidMemFree(h, a);
            assert_eq!(VidMemAmountFree(h), 131_072);
            assert_eq!(VidMemLargestFree(h), 131_072);
            VidMemFini(h);

            // Pitch wider than width: dwTotalSize == height * pitch, free area == width * height.
            let h2 = VidMemInit(VMEMHEAP_RECTANGULAR, base, 320, 200, 512);
            assert!(!h2.is_null());
            assert_eq!(heap_rd::<u32>(h2.cast::<u8>(), OFF_HEAP_TOTAL_SIZE), 200 * 512);
            assert_eq!(VidMemAmountFree(h2), 320 * 200);
            assert_eq!(VidMemLargestFree(h2), 320 * 200);
            VidMemFini(h2);

            // Hand-crafted unaligned (+1) Windows dxg.sys circular 0x7fff_ffff-sentinel
            // rectangular VMEMHEAP with packed `size = (cx << 16) | cy` and discardable alloc.
            let mut raw_heap = [0u8; VMEMHEAP_SIZE + 4];
            let uheap = raw_heap.as_mut_ptr().add(1);
            let mut free_sent = VmemR {
                next: null_mut(),
                prev: null_mut(),
                up: null_mut(),
                down: null_mut(),
                left: null_mut(),
                right: null_mut(),
                ptr: 0,
                size: RECT_SENTINEL_SIZE,
                x: 0,
                y: 0,
                cx: RECT_SENTINEL_SIZE,
                cy: RECT_SENTINEL_SIZE,
                flags: 0,
                bits: 0,
                discardable: 0,
            };
            let mut f1 = VmemR {
                next: null_mut(),
                prev: null_mut(),
                up: null_mut(),
                down: null_mut(),
                left: null_mut(),
                right: null_mut(),
                ptr: base,
                size: (100u32 << 16) | 40u32, // packed dxg.sys key, NOT byte area
                x: 0,
                y: 0,
                cx: 100,
                cy: 40,
                flags: VMEMR_IS_FREE,
                bits: base,
                discardable: 0,
            };
            let mut f2 = VmemR {
                next: null_mut(),
                prev: null_mut(),
                up: null_mut(),
                down: null_mut(),
                left: null_mut(),
                right: null_mut(),
                ptr: base + 0x1000,
                size: (256u32 << 16) | 64u32,
                x: 100,
                y: 0,
                cx: 256,
                cy: 64,
                flags: VMEMR_IS_FREE,
                bits: base + 0x1000,
                discardable: 0,
            };
            free_sent.next = &mut f1;
            free_sent.prev = &mut f2;
            f1.prev = &mut free_sent;
            f1.next = &mut f2;
            f2.prev = &mut f1;
            f2.next = &mut free_sent;

            let mut alloc_sent = free_sent;
            let mut a_pinned = VmemR {
                next: null_mut(),
                prev: null_mut(),
                up: null_mut(),
                down: null_mut(),
                left: null_mut(),
                right: null_mut(),
                ptr: base + 0x8000,
                size: (80u32 << 16) | 20u32,
                x: 0,
                y: 64,
                cx: 80,
                cy: 20,
                flags: 0,
                bits: base + 0x8000,
                discardable: 0,
            };
            let mut a_disc = VmemR {
                next: null_mut(),
                prev: null_mut(),
                up: null_mut(),
                down: null_mut(),
                left: null_mut(),
                right: null_mut(),
                ptr: base + 0x9000,
                size: (50u32 << 16) | 30u32,
                x: 80,
                y: 64,
                cx: 50,
                cy: 30,
                flags: 0,
                bits: base + 0x9000,
                discardable: 1,
            };
            alloc_sent.next = &mut a_pinned;
            alloc_sent.prev = &mut a_disc;
            a_pinned.prev = &mut alloc_sent;
            a_pinned.next = &mut a_disc;
            a_disc.prev = &mut a_pinned;
            a_disc.next = &mut alloc_sent;

            heap_wr(uheap, OFF_HEAP_FLAGS, VMEMHEAP_RECTANGULAR);
            heap_wr(uheap, OFF_HEAP_STRIDE, 512u32);
            heap_wr(uheap, OFF_HEAP_FREE_LIST, &mut free_sent as *mut VmemR);
            heap_wr(uheap, OFF_HEAP_ALLOC_LIST, &mut alloc_sent as *mut VmemR);

            // Free area = 100*40 + 256*64 + discardable(50*30) = 4000 + 16384 + 1500 = 21884
            assert_eq!(VidMemAmountFree(uheap.cast()), 21_884);
            // Largest freeList block = max(4000, 16384) = 16384
            assert_eq!(VidMemLargestFree(uheap.cast()), 16_384);
            assert_eq!(f2.prev, std::ptr::addr_of_mut!(f1));
            assert_eq!(f2.next, std::ptr::addr_of_mut!(free_sent));
            assert_eq!(a_disc.prev, std::ptr::addr_of_mut!(a_pinned));
            assert_eq!(a_disc.next, std::ptr::addr_of_mut!(alloc_sent));

            // Caller-owned VidMemFini clears list heads without freeing caller buffers,
            // and is idempotent if called again.
            VidMemFini(uheap.cast());
            VidMemFini(uheap.cast());
            assert!(heap_rd::<*mut VmemR>(uheap, OFF_HEAP_FREE_LIST).is_null());
            assert!(heap_rd::<*mut VmemR>(uheap, OFF_HEAP_ALLOC_LIST).is_null());
            assert_eq!(VidMemAmountFree(uheap.cast()), 0);
            assert_eq!(VidMemLargestFree(uheap.cast()), 0);
        }
    }

    #[test]
    fn negative_invalid_args_corrupt_lists_and_cycles() {
        unsafe {
            // VidMemInit invalid flags & bounds.
            assert!(VidMemInit(0, 0x1000, 0x1fff, 0, 0).is_null());
            assert!(
                VidMemInit(VMEMHEAP_LINEAR | VMEMHEAP_RECTANGULAR, 0x1000, 0x1fff, 64, 64)
                    .is_null()
            );
            assert!(VidMemInit(VMEMHEAP_LINEAR | 0x80, 0x1000, 0x1fff, 0, 0).is_null());
            assert!(VidMemInit(VMEMHEAP_LINEAR, 0x2000, 0x1000, 0, 0).is_null());
            assert!(VidMemInit(VMEMHEAP_LINEAR, 0x1000, 0x1000 + u32::MAX as usize, 0, 0).is_null());
            assert!(VidMemInit(VMEMHEAP_LINEAR, usize::MAX, usize::MAX, 0, 0).is_null());

            assert!(VidMemInit(VMEMHEAP_RECTANGULAR, 0x1000, 0, 64, 64).is_null());
            assert!(VidMemInit(VMEMHEAP_RECTANGULAR, 0x1000, 64, 0, 64).is_null());
            assert!(VidMemInit(VMEMHEAP_RECTANGULAR, 0x1000, 64, 64, 0).is_null());
            assert!(VidMemInit(VMEMHEAP_RECTANGULAR, 0x1000, 128, 64, 64).is_null());
            assert!(VidMemInit(VMEMHEAP_RECTANGULAR, 0x1000, 0x1_0000, 0x1_0000, 0x1_0000).is_null());
            assert!(
                VidMemInit(VMEMHEAP_RECTANGULAR, 0x1000, (u32::MAX as usize) + 1, 1, u32::MAX)
                    .is_null()
            );

            // Null and bogus addresses.
            assert_eq!(VidMemAmountFree(null_mut()), 0);
            assert_eq!(VidMemLargestFree(null_mut()), 0);
            assert_eq!(VidMemAmountFree(0x100usize as *mut c_void), 0);
            assert_eq!(VidMemLargestFree(0x100usize as *mut c_void), 0);
            VidMemFini(null_mut());
            VidMemFini(0x100usize as *mut c_void);

            // Invalid flags in VMEMHEAP.
            let mut buf = [0u8; VMEMHEAP_SIZE];
            let p = buf.as_mut_ptr();
            assert_eq!(VidMemAmountFree(p.cast()), 0);
            assert_eq!(VidMemLargestFree(p.cast()), 0);
            heap_wr(p, OFF_HEAP_FLAGS, VMEMHEAP_LINEAR | VMEMHEAP_RECTANGULAR);
            assert_eq!(VidMemAmountFree(p.cast()), 0);
            assert_eq!(VidMemLargestFree(p.cast()), 0);

            // Corrupt unmapped node pointer fails closed to 0.
            heap_wr(p, OFF_HEAP_FLAGS, VMEMHEAP_LINEAR);
            heap_wr(p, OFF_HEAP_FREE_LIST, 0x123usize as *mut VmemL);
            assert_eq!(VidMemAmountFree(p.cast()), 0);
            assert_eq!(VidMemLargestFree(p.cast()), 0);

            // Cyclic linear freeList fails closed to 0.
            let mut cyc = VmemL {
                next: null_mut(),
                ptr: 0x3000_0000,
                size: 512,
                discardable: 0,
            };
            cyc.next = &mut cyc;
            heap_wr(p, OFF_HEAP_FREE_LIST, &mut cyc as *mut VmemL);
            heap_wr(p, OFF_HEAP_ALLOC_LIST, null_mut::<VmemL>());
            assert_eq!(VidMemAmountFree(p.cast()), 0);
            assert_eq!(VidMemLargestFree(p.cast()), 0);

            // Cyclic non-sentinel rectangular freeList fails closed to 0.
            let mut rcyc = VmemR {
                next: null_mut(),
                prev: null_mut(),
                up: null_mut(),
                down: null_mut(),
                left: null_mut(),
                right: null_mut(),
                ptr: 0x4000_0000,
                size: 64 * 64,
                x: 0,
                y: 0,
                cx: 64,
                cy: 64,
                flags: VMEMR_IS_FREE,
                bits: 0x4000_0000,
                discardable: 0,
            };
            rcyc.next = &mut rcyc;
            heap_wr(p, OFF_HEAP_FLAGS, VMEMHEAP_RECTANGULAR);
            heap_wr(p, OFF_HEAP_FREE_LIST, &mut rcyc as *mut VmemR);
            assert_eq!(VidMemAmountFree(p.cast()), 0);
            assert_eq!(VidMemLargestFree(p.cast()), 0);
        }
    }

    #[test]
    fn process_view_rejects_guest_local_and_heap_free() {
        use crate::kernel32::memory::{GetProcessHeap, GlobalFree, HeapFree, LocalFree};
        use super::super::vidmem::{is_owned_heap_tracked, tracked_node_count_for};

        unsafe {
            let base: usize = 0x1800_0003;
            let h = VidMemInit(VMEMHEAP_LINEAR, base, base + 4095, 0, 0);
            assert!(!h.is_null());
            let hb = h.cast::<u8>();
            let root = heap_rd::<*mut c_void>(hb, OFF_HEAP_FREE_LIST);
            assert!(!root.is_null());

            // Force a middle split so both split free-list and alloc-list nodes exist.
            let mut vm = VidMem {
                flags: 1,
                fp_start: base,
                fp_end_or_width: base + 4095,
                caps: 0,
                caps_alt: 0,
                lp_heap: h,
            };
            let align = SurfaceAlignment {
                first_align: 64,
                second_align: 1,
                flags: 0,
                reserved2: 0,
            };
            let p = HeapVidMemAllocAligned(
                (&mut vm as *mut VidMem).cast(),
                256,
                1,
                (&align as *const SurfaceAlignment).cast(),
                null_mut(),
            );
            assert_ne!(p, 0);
            let alloc_node = heap_rd::<*mut c_void>(hb, OFF_HEAP_ALLOC_LIST);
            let split_node = read_unaligned(root.cast::<VmemL>()).next.cast::<c_void>();
            assert!(!alloc_node.is_null() && !split_node.is_null());

            let proc_heap = GetProcessHeap();
            for ptr in [h, root, alloc_node, split_node] {
                assert_eq!(LocalFree(ptr), ptr);
                assert_eq!(GlobalFree(ptr), ptr);
                assert_eq!(HeapFree(proc_heap, 0, ptr), 0);
            }

            // Heap and nodes remain intact and usable after rejected guest frees.
            assert!(is_owned_heap_tracked(h as usize));
            assert_eq!(tracked_node_count_for(h as usize), 3);
            assert_eq!(VidMemAmountFree(h), 4096 - 256);
            VidMemFree(h, p);
            assert_eq!(VidMemAmountFree(h), 4096);
            VidMemFini(h);
            assert!(!is_owned_heap_tracked(h as usize));
            assert_eq!(tracked_node_count_for(h as usize), 0);
        }
    }

    #[test]
    fn fini_reclaims_split_nodes_even_when_lists_and_flags_corrupted() {
        use super::super::vidmem::{is_owned_heap_tracked, tracked_node_count_for};

        unsafe {
            // 1. Linear VidMemInit heap with split + alloc nodes, then corrupted lists/flags.
            let base: usize = 0x1900_0003;
            let h = VidMemInit(VMEMHEAP_LINEAR, base, base + 4095, 0, 0);
            assert!(!h.is_null());
            let mut vm = VidMem {
                flags: 1,
                fp_start: base,
                fp_end_or_width: base + 4095,
                caps: 0,
                caps_alt: 0,
                lp_heap: h,
            };
            let align = SurfaceAlignment {
                first_align: 64,
                second_align: 1,
                flags: 0,
                reserved2: 0,
            };
            let p1 = HeapVidMemAllocAligned(
                (&mut vm as *mut VidMem).cast(),
                256,
                1,
                (&align as *const SurfaceAlignment).cast(),
                null_mut(),
            );
            let p2 = VidMemAlloc(h, 512, 1);
            assert_ne!(p1, 0);
            assert_ne!(p2, 0);
            assert!(tracked_node_count_for(h as usize) >= 4);

            // Corrupt flags and list heads before VidMemFini.
            let hb = h.cast::<u8>();
            heap_wr(hb, OFF_HEAP_FLAGS, 0xDEAD_BEEFu32);
            heap_wr(hb, OFF_HEAP_FREE_LIST, 0x123usize as *mut c_void);
            heap_wr(hb, OFF_HEAP_ALLOC_LIST, 0x456usize as *mut c_void);
            VidMemFini(h);
            assert!(!is_owned_heap_tracked(h as usize));
            assert_eq!(tracked_node_count_for(h as usize), 0);

            // 2. Rectangular VidMemInit heap with guillotine split nodes, corrupted to cycle.
            let rh = VidMemInit(VMEMHEAP_RECTANGULAR, 0x2200_0000, 256, 256, 256);
            assert!(!rh.is_null());
            assert_ne!(VidMemAlloc(rh, 64, 64), 0);
            assert!(tracked_node_count_for(rh as usize) >= 3);
            let rhb = rh.cast::<u8>();
            let rfree = heap_rd::<*mut VmemR>(rhb, OFF_HEAP_FREE_LIST);
            let mut rnode = read_unaligned(rfree);
            rnode.next = rfree; // forge self-cycle
            write_unaligned(rfree, rnode);
            heap_wr(rhb, OFF_HEAP_ALLOC_LIST, null_mut::<c_void>());
            VidMemFini(rh);
            assert!(!is_owned_heap_tracked(rh as usize));
            assert_eq!(tracked_node_count_for(rh as usize), 0);

            // 3. Caller-owned unaligned (+1) heap with split nodes and corrupted lists.
            let mut raw = [0u8; VMEMHEAP_SIZE + 4];
            let uheap = raw.as_mut_ptr().add(1);
            let mut root = VmemL {
                next: null_mut(),
                ptr: base,
                size: 4096,
                discardable: 0,
            };
            heap_wr(uheap, OFF_HEAP_FLAGS, VMEMHEAP_LINEAR);
            heap_wr(uheap, OFF_HEAP_FREE_LIST, &mut root as *mut VmemL);
            heap_wr(uheap, OFF_HEAP_ALLOC_LIST, null_mut::<VmemL>());
            let mut uvm = VidMem {
                flags: 1,
                fp_start: base,
                fp_end_or_width: base + 4095,
                caps: 0,
                caps_alt: 0,
                lp_heap: uheap.cast(),
            };
            assert_ne!(
                HeapVidMemAllocAligned(
                    (&mut uvm as *mut VidMem).cast(),
                    128,
                    1,
                    (&align as *const SurfaceAlignment).cast(),
                    null_mut(),
                ),
                0
            );
            assert!(tracked_node_count_for(uheap as usize) >= 2);
            heap_wr(uheap, OFF_HEAP_FREE_LIST, 0x123usize as *mut c_void);
            heap_wr(uheap, OFF_HEAP_ALLOC_LIST, 0x456usize as *mut c_void);
            VidMemFini(uheap.cast());
            assert_eq!(tracked_node_count_for(uheap as usize), 0);
            assert!(heap_rd::<*mut c_void>(uheap, OFF_HEAP_FREE_LIST).is_null());
            assert!(heap_rd::<*mut c_void>(uheap, OFF_HEAP_ALLOC_LIST).is_null());
        }
    }

    #[test]
    fn forged_interior_heap_wrong_kind_and_concurrent_serialization() {
        use super::super::vidmem::{is_owned_heap_tracked, tracked_node_count_for};

        unsafe {
            let h = VidMemInit(VMEMHEAP_LINEAR, 0x3500_0000, 0x3500_0fff, 0, 0);
            assert!(!h.is_null());
            let interior = h.cast::<u8>().add(1).cast::<c_void>();
            assert_eq!(VidMemAmountFree(interior), 0);
            assert_eq!(VidMemLargestFree(interior), 0);
            assert_eq!(VidMemAlloc(interior, 64, 1), 0);
            VidMemFini(interior);
            assert!(is_owned_heap_tracked(h as usize));
            assert_eq!(VidMemAmountFree(h), 4096);

            // Mutating flags from LINEAR to RECTANGULAR rejects mismatched VmemL root.
            heap_wr(h.cast::<u8>(), OFF_HEAP_FLAGS, VMEMHEAP_RECTANGULAR);
            heap_wr(h.cast::<u8>(), OFF_HEAP_STRIDE, 64u32);
            assert_eq!(VidMemAmountFree(h), 0);
            assert_eq!(VidMemLargestFree(h), 0);
            assert_eq!(VidMemAlloc(h, 16, 16), 0);
            VidMemFini(h);
            assert!(!is_owned_heap_tracked(h as usize));
            assert_eq!(tracked_node_count_for(h as usize), 0);

            // Concurrent queries/allocs/frees/inits/finis serialize without deadlocks.
            let shared = VidMemInit(VMEMHEAP_LINEAR, 0x3600_0000, 0x3600_ffff, 0, 0);
            assert!(!shared.is_null());
            let shared_addr = shared as usize;
            let mut handles = Vec::new();
            for tid in 0..4usize {
                handles.push(std::thread::spawn(move || {
                    let h = shared_addr as *mut c_void;
                    for i in 0..100usize {
                        let p = VidMemAlloc(h, 64, 1);
                        let _ = VidMemAmountFree(h);
                        let _ = VidMemLargestFree(h);
                        if p != 0 {
                            VidMemFree(h, p);
                        }
                        if i % 10 == 0 {
                            let base = 0x3700_0000usize + tid * 0x1_0000;
                            let tmp = VidMemInit(VMEMHEAP_LINEAR, base, base + 4095, 0, 0);
                            if !tmp.is_null() {
                                let tp = VidMemAlloc(tmp, 128, 1);
                                let _ = VidMemAmountFree(tmp);
                                if tp != 0 {
                                    VidMemFree(tmp, tp);
                                }
                                VidMemFini(tmp);
                            }
                        }
                    }
                }));
            }
            for th in handles {
                th.join().expect("worker thread panicked");
            }
            assert_eq!(VidMemAmountFree(shared), 65_536);
            assert_eq!(VidMemLargestFree(shared), 65_536);
            VidMemFini(shared);
            assert_eq!(tracked_node_count_for(shared_addr), 0);
        }
    }

    #[test]
    fn ddraw_exports_vid175_functions_without_wine_stubs() {
        for sym in [
            "VidMemInit",
            "VidMemFini",
            "VidMemAmountFree",
            "VidMemLargestFree",
        ] {
            let ptr = crate::lookup("ddraw.dll", sym);
            assert!(ptr.is_some(), "ddraw.dll missing {sym}");
            assert!(
                !crate::is_wine_stub(ptr.unwrap()),
                "ddraw.dll!{sym} still points to Wine stub"
            );
        }
    }
}
