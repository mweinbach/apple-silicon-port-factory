//! DirectDraw Video Memory Heap Manager (`dmemmgr.h`, `ddrawi.h`) for `ddraw.dll`.
//! Struct layouts verified against Microsoft WDK / MinGW-w64 `<dmemmgr.h>` and
//! Wine 12.0-rc2 `include/ddrawi.h` (LGPL-2.1-or-later, see LICENSE-LGPL-2.1).
//! <https://learn.microsoft.com/windows-hardware/drivers/ddi/dmemmgr/nf-dmemmgr-heapvidmemallocaligned>
//! <https://learn.microsoft.com/windows-hardware/drivers/ddi/dmemmgr/nf-dmemmgr-vidmemfree>
//!
//! Supports both linear (`VMEMHEAP_LINEAR`, `VMEML` free/alloc lists) and
//! rectangular (`VMEMHEAP_RECTANGULAR`, `VMEMR` free/alloc lists) off-screen
//! heaps with alignment, pitch computation, free-list coalescing, and
//! `DDHAL32_VidMemAlloc`/`DDHAL32_VidMemFree` `DDRAWI_DIRECTDRAW_GBL` dispatch.

use crate::user32::guest;
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::sync::{Mutex, OnceLock};

pub const VMEMHEAP_LINEAR: u32 = 0x1;
pub const VMEMHEAP_RECTANGULAR: u32 = 0x2;
pub const VIDMEM_ISDISABLED: u32 = 0x0000_0020;

const MAX_LIST_NODES: usize = 65_536;

/// Win64 `SURFACEALIGNMENT` (16 bytes, `dmemmgr.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SurfaceAlignment {
    /// Linear: `dwStartAlignment`; Rectangular: `dwXAlignment`.
    pub first_align: u32,
    /// Linear: `dwPitchAlignment`; Rectangular: `dwYAlignment`.
    pub second_align: u32,
    pub flags: u32,
    pub reserved2: u32,
}
const _: () = assert!(size_of::<SurfaceAlignment>() == 16);

/// Win64 `VMEML` linear heap node (24 bytes, `dmemmgr.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VmemL {
    pub next: *mut VmemL,
    pub ptr: usize,
    pub size: u32,
    pub discardable: i32,
}
const _: () = {
    assert!(size_of::<VmemL>() == 24);
    assert!(offset_of!(VmemL, next) == 0);
    assert!(offset_of!(VmemL, ptr) == 8);
    assert!(offset_of!(VmemL, size) == 16);
    assert!(offset_of!(VmemL, discardable) == 20);
};

/// Win64 `VMEMR` rectangular heap node (96 bytes, `dmemmgr.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VmemR {
    pub next: *mut VmemR,
    pub prev: *mut VmemR,
    pub up: *mut VmemR,
    pub down: *mut VmemR,
    pub left: *mut VmemR,
    pub right: *mut VmemR,
    pub ptr: usize,
    pub size: u32,
    pub x: u32,
    pub y: u32,
    pub cx: u32,
    pub cy: u32,
    pub flags: u32,
    pub bits: usize,
    pub discardable: i32,
}
const _: () = {
    assert!(size_of::<VmemR>() == 96);
    assert!(offset_of!(VmemR, next) == 0);
    assert!(offset_of!(VmemR, prev) == 8);
    assert!(offset_of!(VmemR, ptr) == 48);
    assert!(offset_of!(VmemR, size) == 56);
    assert!(offset_of!(VmemR, x) == 60);
    assert!(offset_of!(VmemR, y) == 64);
    assert!(offset_of!(VmemR, cx) == 68);
    assert!(offset_of!(VmemR, cy) == 72);
    assert!(offset_of!(VmemR, bits) == 80);
    assert!(offset_of!(VmemR, discardable) == 88);
};

/// Win64 `VIDMEM` / `VIDEOMEMORY` (40 bytes, `ddrawi.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VidMem {
    pub flags: u32,
    pub fp_start: usize,
    pub fp_end_or_width: usize,
    pub caps: u32,
    pub caps_alt: u32,
    pub lp_heap: *mut c_void,
}
const _: () = {
    assert!(size_of::<VidMem>() == 40);
    assert!(offset_of!(VidMem, flags) == 0);
    assert!(offset_of!(VidMem, fp_start) == 8);
    assert!(offset_of!(VidMem, fp_end_or_width) == 16);
    assert!(offset_of!(VidMem, lp_heap) == 32);
};

// Verified Win64 byte offsets in `VMEMHEAP` (248 bytes, `dmemmgr.h`).
const VMEMHEAP_SIZE: usize = 248;
const OFF_HEAP_FLAGS: usize = 0;
const OFF_HEAP_STRIDE: usize = 4;
const OFF_HEAP_FREE_LIST: usize = 8;
const OFF_HEAP_ALLOC_LIST: usize = 16;
const OFF_HEAP_COALESCE_COUNT: usize = 52;

// Verified Win64 byte offsets in `DDRAWI_DIRECTDRAW_GBL` (1808 bytes, `ddrawi.h`).
const DDRAWI_GBL_SIZE: usize = 1808;
const OFF_GBL_NUM_HEAPS: usize = 1036; // vmiData@960 + dwNumHeaps@76
const OFF_GBL_PVM_LIST: usize = 1040; // vmiData@960 + pvmList@80

/// Tracks heap list nodes allocated by this runtime so caller/guest-owned
/// initial nodes are never mistakenly freed via `Box::from_raw`.
struct NodeRegistry {
    linear: HashSet<usize>,
    rect: HashSet<usize>,
}

fn nodes() -> &'static Mutex<NodeRegistry> {
    static REG: OnceLock<Mutex<NodeRegistry>> = OnceLock::new();
    REG.get_or_init(|| {
        Mutex::new(NodeRegistry {
            linear: HashSet::new(),
            rect: HashSet::new(),
        })
    })
}

fn alloc_vmeml(node: VmemL) -> *mut VmemL {
    let raw = Box::into_raw(Box::new(node));
    nodes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .linear
        .insert(raw as usize);
    raw
}

unsafe fn drop_vmeml_if_owned(ptr: *mut VmemL) {
    if ptr.is_null() {
        return;
    }
    let owned = nodes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .linear
        .remove(&(ptr as usize));
    if owned {
        drop(Box::from_raw(ptr));
    }
}

fn alloc_vmemr(node: VmemR) -> *mut VmemR {
    let raw = Box::into_raw(Box::new(node));
    nodes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rect
        .insert(raw as usize);
    raw
}

unsafe fn drop_vmemr_if_owned(ptr: *mut VmemR) {
    if ptr.is_null() {
        return;
    }
    let owned = nodes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rect
        .remove(&(ptr as usize));
    if owned {
        drop(Box::from_raw(ptr));
    }
}

fn align_up_usize(value: usize, align: usize) -> Option<usize> {
    if align <= 1 {
        return Some(value);
    }
    let rem = value % align;
    if rem == 0 {
        Some(value)
    } else {
        value.checked_add(align - rem)
    }
}

fn align_up_u32(value: u32, align: u32) -> Option<u32> {
    if align <= 1 {
        return Some(value);
    }
    let rem = value % align;
    if rem == 0 {
        Some(value)
    } else {
        value.checked_add(align - rem)
    }
}

unsafe fn heap_rd<T: Copy>(heap: *const u8, off: usize) -> T {
    read_unaligned(heap.add(off).cast::<T>())
}

unsafe fn heap_wr<T>(heap: *mut u8, off: usize, val: T) {
    write_unaligned(heap.add(off).cast::<T>(), val);
}

unsafe fn valid_heap(pvmh: *mut c_void) -> bool {
    !pvmh.is_null() && guest::valid(pvmh as usize, VMEMHEAP_SIZE, true)
}

unsafe fn valid_vmeml(p: *mut VmemL) -> bool {
    !p.is_null() && guest::valid(p as usize, size_of::<VmemL>(), true)
}

unsafe fn valid_vmemr(p: *mut VmemR) -> bool {
    !p.is_null() && guest::valid(p as usize, size_of::<VmemR>(), true)
}

unsafe fn linear_alloc(
    heap: *mut u8,
    width: u32,
    height: u32,
    start_align: u32,
    pitch_align: u32,
    out_pitch: *mut i32,
) -> usize {
    if width == 0 || height == 0 {
        return 0;
    }
    let Some(pitch) = align_up_u32(width, pitch_align) else {
        return 0;
    };
    let Some(bytes) = pitch.checked_mul(height) else {
        return 0;
    };
    if bytes == 0 {
        return 0;
    }
    let bytes_usize = bytes as usize;
    let start_align_usize = start_align.max(1) as usize;

    let mut prev: *mut VmemL = null_mut();
    let mut cur = heap_rd::<*mut VmemL>(heap, OFF_HEAP_FREE_LIST);
    let mut steps = 0usize;

    while !cur.is_null() && steps < MAX_LIST_NODES {
        steps += 1;
        if !valid_vmeml(cur) {
            return 0;
        }
        let node = read_unaligned(cur);
        let Some(node_end) = node.ptr.checked_add(node.size as usize) else {
            return 0;
        };
        let Some(aligned) = align_up_usize(node.ptr, start_align_usize) else {
            prev = cur;
            cur = node.next;
            continue;
        };
        let Some(alloc_end) = aligned.checked_add(bytes_usize) else {
            prev = cur;
            cur = node.next;
            continue;
        };
        if alloc_end <= node_end {
            let lead = aligned - node.ptr;
            let trail = node_end - alloc_end;
            match (lead > 0, trail > 0) {
                (false, false) => {
                    // Exact match: unlink `cur` from freeList.
                    if prev.is_null() {
                        heap_wr(heap, OFF_HEAP_FREE_LIST, node.next);
                    } else {
                        let mut pnode = read_unaligned(prev);
                        pnode.next = node.next;
                        write_unaligned(prev, pnode);
                    }
                    drop_vmeml_if_owned(cur);
                }
                (false, true) => {
                    // Trim front of `cur`.
                    let updated = VmemL {
                        next: node.next,
                        ptr: alloc_end,
                        size: trail as u32,
                        discardable: node.discardable,
                    };
                    write_unaligned(cur, updated);
                }
                (true, false) => {
                    // Trim tail of `cur`.
                    let updated = VmemL {
                        next: node.next,
                        ptr: node.ptr,
                        size: lead as u32,
                        discardable: node.discardable,
                    };
                    write_unaligned(cur, updated);
                }
                (true, true) => {
                    // Split into leading block in `cur` and new trailing block.
                    let tail_node = alloc_vmeml(VmemL {
                        next: node.next,
                        ptr: alloc_end,
                        size: trail as u32,
                        discardable: node.discardable,
                    });
                    let updated = VmemL {
                        next: tail_node,
                        ptr: node.ptr,
                        size: lead as u32,
                        discardable: node.discardable,
                    };
                    write_unaligned(cur, updated);
                }
            }
            let alloc_head = heap_rd::<*mut VmemL>(heap, OFF_HEAP_ALLOC_LIST);
            let allocated = alloc_vmeml(VmemL {
                next: alloc_head,
                ptr: aligned,
                size: bytes,
                discardable: 0,
            });
            heap_wr(heap, OFF_HEAP_ALLOC_LIST, allocated);
            if !out_pitch.is_null() && guest::valid(out_pitch as usize, size_of::<i32>(), true) {
                write_unaligned(out_pitch, pitch as i32);
            }
            return aligned;
        }
        prev = cur;
        cur = node.next;
    }
    0
}

unsafe fn linear_free(heap: *mut u8, ptr: usize) {
    if ptr == 0 {
        return;
    }
    let mut prev: *mut VmemL = null_mut();
    let mut cur = heap_rd::<*mut VmemL>(heap, OFF_HEAP_ALLOC_LIST);
    let mut found: Option<VmemL> = None;
    let mut steps = 0usize;

    while !cur.is_null() && steps < MAX_LIST_NODES {
        steps += 1;
        if !valid_vmeml(cur) {
            return;
        }
        let node = read_unaligned(cur);
        if node.ptr == ptr {
            if prev.is_null() {
                heap_wr(heap, OFF_HEAP_ALLOC_LIST, node.next);
            } else {
                let mut pnode = read_unaligned(prev);
                pnode.next = node.next;
                write_unaligned(prev, pnode);
            }
            drop_vmeml_if_owned(cur);
            found = Some(node);
            break;
        }
        prev = cur;
        cur = node.next;
    }
    let Some(freed) = found else {
        return;
    };

    // Insert into freeList ordered by ascending `ptr`, coalescing neighbors.
    let mut fprev: *mut VmemL = null_mut();
    let mut fcur = heap_rd::<*mut VmemL>(heap, OFF_HEAP_FREE_LIST);
    steps = 0;
    while !fcur.is_null() && steps < MAX_LIST_NODES {
        steps += 1;
        if !valid_vmeml(fcur) {
            break;
        }
        let fnode = read_unaligned(fcur);
        if fnode.ptr >= freed.ptr {
            break;
        }
        fprev = fcur;
        fcur = fnode.next;
    }

    let inserted = alloc_vmeml(VmemL {
        next: fcur,
        ptr: freed.ptr,
        size: freed.size,
        discardable: 0,
    });
    if fprev.is_null() {
        heap_wr(heap, OFF_HEAP_FREE_LIST, inserted);
    } else {
        let mut pnode = read_unaligned(fprev);
        pnode.next = inserted;
        write_unaligned(fprev, pnode);
    }

    let mut coalesced = 0u32;
    // Coalesce `inserted` with `fcur` (next neighbor).
    if !fcur.is_null() && valid_vmeml(fcur) {
        let mut inode = read_unaligned(inserted);
        let nnode = read_unaligned(fcur);
        if inode.ptr.checked_add(inode.size as usize) == Some(nnode.ptr) {
            if let Some(merged) = inode.size.checked_add(nnode.size) {
                inode.size = merged;
                inode.next = nnode.next;
                write_unaligned(inserted, inode);
                drop_vmeml_if_owned(fcur);
                coalesced += 1;
            }
        }
    }
    // Coalesce `fprev` with `inserted` (previous neighbor).
    if !fprev.is_null() && valid_vmeml(fprev) {
        let mut pnode = read_unaligned(fprev);
        let inode = read_unaligned(inserted);
        if pnode.ptr.checked_add(pnode.size as usize) == Some(inode.ptr) {
            if let Some(merged) = pnode.size.checked_add(inode.size) {
                pnode.size = merged;
                pnode.next = inode.next;
                write_unaligned(fprev, pnode);
                drop_vmeml_if_owned(inserted);
                coalesced += 1;
            }
        }
    }
    if coalesced > 0 {
        let count = heap_rd::<u32>(heap, OFF_HEAP_COALESCE_COUNT).wrapping_add(coalesced);
        heap_wr(heap, OFF_HEAP_COALESCE_COUNT, count);
    }
}

unsafe fn rect_alloc(
    heap: *mut u8,
    width: u32,
    height: u32,
    x_align: u32,
    y_align: u32,
    out_pitch: *mut i32,
) -> usize {
    if width == 0 || height == 0 {
        return 0;
    }
    let stride = heap_rd::<u32>(heap, OFF_HEAP_STRIDE);
    if stride == 0 {
        return 0;
    }
    let xa = x_align.max(1);
    let ya = y_align.max(1);

    let mut cur = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
    let mut prev: *mut VmemR = null_mut();
    let mut steps = 0usize;

    while !cur.is_null() && steps < MAX_LIST_NODES {
        steps += 1;
        if !valid_vmemr(cur) {
            return 0;
        }
        let node = read_unaligned(cur);
        let Some(ax) = align_up_u32(node.x, xa) else {
            prev = cur;
            cur = node.next;
            continue;
        };
        let Some(ay) = align_up_u32(node.y, ya) else {
            prev = cur;
            cur = node.next;
            continue;
        };
        let dx = ax - node.x;
        let dy = ay - node.y;
        let Some(need_x) = dx.checked_add(width) else {
            prev = cur;
            cur = node.next;
            continue;
        };
        let Some(need_y) = dy.checked_add(height) else {
            prev = cur;
            cur = node.next;
            continue;
        };
        if need_x <= node.cx && need_y <= node.cy {
            // Unlink `cur` from freeList.
            if prev.is_null() {
                heap_wr(heap, OFF_HEAP_FREE_LIST, node.next);
            } else {
                let mut pnode = read_unaligned(prev);
                pnode.next = node.next;
                write_unaligned(prev, pnode);
            }
            if !node.next.is_null() && valid_vmemr(node.next) {
                let mut nnode = read_unaligned(node.next);
                nnode.prev = prev;
                write_unaligned(node.next, nnode);
            }
            drop_vmemr_if_owned(cur);

            let stride_u = stride as usize;
            let make_rect = |rx: u32, ry: u32, rcx: u32, rcy: u32| -> VmemR {
                let off = (ry - node.y) as usize * stride_u + (rx - node.x) as usize;
                let rptr = node.ptr.wrapping_add(off);
                VmemR {
                    next: null_mut(),
                    prev: null_mut(),
                    up: null_mut(),
                    down: null_mut(),
                    left: null_mut(),
                    right: null_mut(),
                    ptr: rptr,
                    size: rcx.saturating_mul(rcy),
                    x: rx,
                    y: ry,
                    cx: rcx,
                    cy: rcy,
                    flags: node.flags,
                    bits: rptr,
                    discardable: node.discardable,
                }
            };

            // Push up to 4 guillotine remainder strips back onto freeList.
            let push_free = |mut r: VmemR| {
                let head = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
                r.next = head;
                r.prev = null_mut();
                let raw = alloc_vmemr(r);
                if !head.is_null() && valid_vmemr(head) {
                    let mut hnode = read_unaligned(head);
                    hnode.prev = raw;
                    write_unaligned(head, hnode);
                }
                heap_wr(heap, OFF_HEAP_FREE_LIST, raw);
            };
            if dy > 0 {
                push_free(make_rect(node.x, node.y, node.cx, dy));
            }
            let bottom_y = ay + height;
            let bottom_h = node.y + node.cy - bottom_y;
            if bottom_h > 0 {
                push_free(make_rect(node.x, bottom_y, node.cx, bottom_h));
            }
            if dx > 0 {
                push_free(make_rect(node.x, ay, dx, height));
            }
            let right_x = ax + width;
            let right_w = node.x + node.cx - right_x;
            if right_w > 0 {
                push_free(make_rect(right_x, ay, right_w, height));
            }

            let mut allocated = make_rect(ax, ay, width, height);
            let alloc_head = heap_rd::<*mut VmemR>(heap, OFF_HEAP_ALLOC_LIST);
            allocated.next = alloc_head;
            allocated.prev = null_mut();
            let result_ptr = allocated.ptr;
            let raw_alloc = alloc_vmemr(allocated);
            if !alloc_head.is_null() && valid_vmemr(alloc_head) {
                let mut hnode = read_unaligned(alloc_head);
                hnode.prev = raw_alloc;
                write_unaligned(alloc_head, hnode);
            }
            heap_wr(heap, OFF_HEAP_ALLOC_LIST, raw_alloc);
            if !out_pitch.is_null() && guest::valid(out_pitch as usize, size_of::<i32>(), true) {
                write_unaligned(out_pitch, stride as i32);
            }
            return result_ptr;
        }
        prev = cur;
        cur = node.next;
    }
    0
}

unsafe fn rect_free(heap: *mut u8, ptr: usize) {
    if ptr == 0 {
        return;
    }
    let mut prev: *mut VmemR = null_mut();
    let mut cur = heap_rd::<*mut VmemR>(heap, OFF_HEAP_ALLOC_LIST);
    let mut found: Option<VmemR> = None;
    let mut steps = 0usize;

    while !cur.is_null() && steps < MAX_LIST_NODES {
        steps += 1;
        if !valid_vmemr(cur) {
            return;
        }
        let node = read_unaligned(cur);
        if node.ptr == ptr {
            if prev.is_null() {
                heap_wr(heap, OFF_HEAP_ALLOC_LIST, node.next);
            } else {
                let mut pnode = read_unaligned(prev);
                pnode.next = node.next;
                write_unaligned(prev, pnode);
            }
            if !node.next.is_null() && valid_vmemr(node.next) {
                let mut nnode = read_unaligned(node.next);
                nnode.prev = prev;
                write_unaligned(node.next, nnode);
            }
            drop_vmemr_if_owned(cur);
            found = Some(node);
            break;
        }
        prev = cur;
        cur = node.next;
    }
    let Some(mut freed) = found else {
        return;
    };

    // Attempt iterative rectangular coalescing with existing freeList entries.
    let mut coalesced = 0u32;
    loop {
        let mut merged = false;
        let mut fprev: *mut VmemR = null_mut();
        let mut fcur = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
        steps = 0;
        while !fcur.is_null() && steps < MAX_LIST_NODES {
            steps += 1;
            if !valid_vmemr(fcur) {
                break;
            }
            let fnode = read_unaligned(fcur);
            let horiz = freed.y == fnode.y
                && freed.cy == fnode.cy
                && (freed.x + freed.cx == fnode.x || fnode.x + fnode.cx == freed.x);
            let vert = freed.x == fnode.x
                && freed.cx == fnode.cx
                && (freed.y + freed.cy == fnode.y || fnode.y + fnode.cy == freed.y);
            if horiz || vert {
                if fprev.is_null() {
                    heap_wr(heap, OFF_HEAP_FREE_LIST, fnode.next);
                } else {
                    let mut pnode = read_unaligned(fprev);
                    pnode.next = fnode.next;
                    write_unaligned(fprev, pnode);
                }
                if !fnode.next.is_null() && valid_vmemr(fnode.next) {
                    let mut nnode = read_unaligned(fnode.next);
                    nnode.prev = fprev;
                    write_unaligned(fnode.next, nnode);
                }
                drop_vmemr_if_owned(fcur);
                if horiz {
                    if fnode.x < freed.x {
                        freed.x = fnode.x;
                        freed.ptr = fnode.ptr;
                        freed.bits = fnode.bits;
                    }
                    freed.cx += fnode.cx;
                } else {
                    if fnode.y < freed.y {
                        freed.y = fnode.y;
                        freed.ptr = fnode.ptr;
                        freed.bits = fnode.bits;
                    }
                    freed.cy += fnode.cy;
                }
                freed.size = freed.cx.saturating_mul(freed.cy);
                coalesced += 1;
                merged = true;
                break;
            }
            fprev = fcur;
            fcur = fnode.next;
        }
        if !merged {
            break;
        }
    }

    let head = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
    freed.next = head;
    freed.prev = null_mut();
    let raw = alloc_vmemr(freed);
    if !head.is_null() && valid_vmemr(head) {
        let mut hnode = read_unaligned(head);
        hnode.prev = raw;
        write_unaligned(head, hnode);
    }
    heap_wr(heap, OFF_HEAP_FREE_LIST, raw);
    if coalesced > 0 {
        let count = heap_rd::<u32>(heap, OFF_HEAP_COALESCE_COUNT).wrapping_add(coalesced);
        heap_wr(heap, OFF_HEAP_COALESCE_COUNT, count);
    }
}

/// `FLATPTR WINAPI VidMemAlloc(LPVMEMHEAP pvmh, DWORD width, DWORD height)` (`dmemmgr.h`).
pub unsafe extern "win64" fn VidMemAlloc(pvmh: *mut c_void, width: u32, height: u32) -> usize {
    if !valid_heap(pvmh) {
        return 0;
    }
    let heap = pvmh.cast::<u8>();
    let flags = heap_rd::<u32>(heap, OFF_HEAP_FLAGS);
    if flags & VMEMHEAP_LINEAR != 0 {
        linear_alloc(heap, width, height, 1, 1, null_mut())
    } else if flags & VMEMHEAP_RECTANGULAR != 0 {
        rect_alloc(heap, width, height, 1, 1, null_mut())
    } else {
        0
    }
}

/// `FLATPTR WINAPI HeapVidMemAllocAligned(LPVIDMEM lpVidMem, DWORD dwWidth, DWORD dwHeight,
/// LPSURFACEALIGNMENT lpAlignment, LPLONG lpNewPitch)` (`dmemmgr.h`).
pub unsafe extern "win64" fn HeapVidMemAllocAligned(
    lp_vid_mem: *mut c_void,
    width: u32,
    height: u32,
    lp_alignment: *const c_void,
    lp_new_pitch: *mut i32,
) -> usize {
    if lp_vid_mem.is_null() || !guest::valid(lp_vid_mem as usize, size_of::<VidMem>(), false) {
        return 0;
    }
    let vm = read_unaligned(lp_vid_mem.cast::<VidMem>());
    if vm.flags & VIDMEM_ISDISABLED != 0 || !valid_heap(vm.lp_heap) {
        return 0;
    }
    let align = if !lp_alignment.is_null() {
        if !guest::valid(lp_alignment as usize, size_of::<SurfaceAlignment>(), false) {
            return 0;
        }
        read_unaligned(lp_alignment.cast::<SurfaceAlignment>())
    } else {
        SurfaceAlignment::default()
    };
    let heap = vm.lp_heap.cast::<u8>();
    let flags = heap_rd::<u32>(heap, OFF_HEAP_FLAGS);
    if flags & VMEMHEAP_LINEAR != 0 {
        linear_alloc(
            heap,
            width,
            height,
            align.first_align,
            align.second_align,
            lp_new_pitch,
        )
    } else if flags & VMEMHEAP_RECTANGULAR != 0 {
        rect_alloc(
            heap,
            width,
            height,
            align.first_align,
            align.second_align,
            lp_new_pitch,
        )
    } else {
        0
    }
}

/// `void WINAPI VidMemFree(LPVMEMHEAP pvmh, FLATPTR ptr)` (`dmemmgr.h`).
pub unsafe extern "win64" fn VidMemFree(pvmh: *mut c_void, ptr: usize) {
    if !valid_heap(pvmh) || ptr == 0 {
        return;
    }
    let heap = pvmh.cast::<u8>();
    let flags = heap_rd::<u32>(heap, OFF_HEAP_FLAGS);
    if flags & VMEMHEAP_LINEAR != 0 {
        linear_free(heap, ptr);
    } else if flags & VMEMHEAP_RECTANGULAR != 0 {
        rect_free(heap, ptr);
    }
}

unsafe fn resolve_ddhal_heap(lp_dd: *mut c_void, heap_index: i32) -> Option<*mut c_void> {
    if lp_dd.is_null() || heap_index < 0 || !guest::valid(lp_dd as usize, DDRAWI_GBL_SIZE, false) {
        return None;
    }
    let gbl = lp_dd.cast::<u8>();
    let num_heaps = read_unaligned(gbl.add(OFF_GBL_NUM_HEAPS).cast::<u32>());
    let idx = heap_index as u32;
    if idx >= num_heaps {
        return None;
    }
    let pvm_list = read_unaligned(gbl.add(OFF_GBL_PVM_LIST).cast::<*const VidMem>());
    let total_bytes = (idx as usize + 1).checked_mul(size_of::<VidMem>())?;
    if pvm_list.is_null() || !guest::valid(pvm_list as usize, total_bytes, false) {
        return None;
    }
    let vm = read_unaligned(pvm_list.add(idx as usize));
    if vm.flags & VIDMEM_ISDISABLED != 0 || vm.lp_heap.is_null() {
        return None;
    }
    Some(vm.lp_heap)
}

/// `FLATPTR WINAPI DDHAL32_VidMemAlloc(LPDDRAWI_DIRECTDRAW_GBL lpDD, int heap, DWORD dwWidth, DWORD dwHeight)` (`ddrawi.h`).
pub unsafe extern "win64" fn DDHAL32_VidMemAlloc(
    lp_dd: *mut c_void,
    heap: i32,
    width: u32,
    height: u32,
) -> usize {
    let Some(pvmh) = resolve_ddhal_heap(lp_dd, heap) else {
        return 0;
    };
    VidMemAlloc(pvmh, width, height)
}

/// `void WINAPI DDHAL32_VidMemFree(LPDDRAWI_DIRECTDRAW_GBL lpDD, int heap, FLATPTR fpMem)` (`ddrawi.h`).
pub unsafe extern "win64" fn DDHAL32_VidMemFree(lp_dd: *mut c_void, heap: i32, fp_mem: usize) {
    let Some(pvmh) = resolve_ddhal_heap(lp_dd, heap) else {
        return;
    };
    VidMemFree(pvmh, fp_mem);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_heap_alloc_aligned_free_coalesce_and_ddhal_dispatch() {
        unsafe {
            assert_eq!(VidMemAlloc(null_mut(), 64, 1), 0);
            assert_eq!(HeapVidMemAllocAligned(null_mut(), 64, 1, null_mut(), null_mut()), 0);
            assert_eq!(DDHAL32_VidMemAlloc(null_mut(), 0, 64, 1), 0);

            // Unaligned VMEMHEAP storage (offset +1).
            let mut raw_heap = [0u8; VMEMHEAP_SIZE + 8];
            let heap = raw_heap.as_mut_ptr().add(1);
            let mut root_free = VmemL {
                next: null_mut(),
                ptr: 0x1000_0003,
                size: 4096,
                discardable: 0,
            };
            heap_wr(heap, OFF_HEAP_FLAGS, VMEMHEAP_LINEAR);
            heap_wr(heap, OFF_HEAP_FREE_LIST, &mut root_free as *mut VmemL);
            heap_wr(heap, OFF_HEAP_ALLOC_LIST, null_mut::<VmemL>());
            heap_wr(heap, OFF_HEAP_COALESCE_COUNT, 0u32);

            let mut vm = VidMem {
                flags: 1, // VIDMEM_ISLINEAR
                fp_start: 0x1000_0003,
                fp_end_or_width: 0x1000_0003 + 4095,
                caps: 0,
                caps_alt: 0,
                lp_heap: heap.cast(),
            };
            let align = SurfaceAlignment {
                first_align: 64,
                second_align: 32,
                flags: 0,
                reserved2: 0,
            };
            let mut pitch = 0i32;
            let p1 = HeapVidMemAllocAligned(
                (&mut vm as *mut VidMem).cast(),
                100,
                4,
                (&align as *const SurfaceAlignment).cast(),
                &mut pitch,
            );
            assert_eq!(pitch, 128);
            assert_eq!(p1 % 64, 0);
            assert!(p1 >= 0x1000_0003);

            // DDHAL32_VidMemAlloc dispatches via DDRAWI_DIRECTDRAW_GBL.vmiData.
            let mut gbl = vec![0u8; DDRAWI_GBL_SIZE];
            write_unaligned(gbl.as_mut_ptr().add(OFF_GBL_NUM_HEAPS).cast::<u32>(), 1);
            write_unaligned(
                gbl.as_mut_ptr().add(OFF_GBL_PVM_LIST).cast::<*const VidMem>(),
                &vm as *const VidMem,
            );
            assert_eq!(DDHAL32_VidMemAlloc(gbl.as_mut_ptr().cast(), -1, 64, 1), 0);
            assert_eq!(DDHAL32_VidMemAlloc(gbl.as_mut_ptr().cast(), 1, 64, 1), 0);
            let p2 = DDHAL32_VidMemAlloc(gbl.as_mut_ptr().cast(), 0, 256, 2);
            assert_eq!(p2, p1 + 128 * 4);

            // Free both and confirm coalescing restores full 4096-byte free block.
            DDHAL32_VidMemFree(gbl.as_mut_ptr().cast(), 0, p2);
            VidMemFree(heap.cast(), p1);
            let coalesced = heap_rd::<u32>(heap, OFF_HEAP_COALESCE_COUNT);
            assert!(coalesced >= 2);
            assert!(heap_rd::<*mut VmemL>(heap, OFF_HEAP_ALLOC_LIST).is_null());
            let head = heap_rd::<*mut VmemL>(heap, OFF_HEAP_FREE_LIST);
            assert!(!head.is_null());
            let f = read_unaligned(head);
            assert_eq!((f.ptr, f.size), (0x1000_0003, 4096));
            assert!(f.next.is_null());
            drop_vmeml_if_owned(head);
        }
    }

    #[test]
    fn rectangular_heap_alloc_aligned_and_free_coalesce() {
        unsafe {
            let mut heap_buf = [0u8; VMEMHEAP_SIZE];
            let heap = heap_buf.as_mut_ptr();
            let mut root = VmemR {
                next: null_mut(),
                prev: null_mut(),
                up: null_mut(),
                down: null_mut(),
                left: null_mut(),
                right: null_mut(),
                ptr: 0x2000_0000,
                size: 512 * 256,
                x: 0,
                y: 0,
                cx: 512,
                cy: 256,
                flags: 0,
                bits: 0x2000_0000,
                discardable: 0,
            };
            heap_wr(heap, OFF_HEAP_FLAGS, VMEMHEAP_RECTANGULAR);
            heap_wr(heap, OFF_HEAP_STRIDE, 512u32);
            heap_wr(heap, OFF_HEAP_FREE_LIST, &mut root as *mut VmemR);
            heap_wr(heap, OFF_HEAP_ALLOC_LIST, null_mut::<VmemR>());

            let a = VidMemAlloc(heap.cast(), 128, 64);
            let b = VidMemAlloc(heap.cast(), 128, 64);
            assert_ne!(a, 0);
            assert_ne!(b, 0);
            assert_ne!(a, b);
            VidMemFree(heap.cast(), b);
            VidMemFree(heap.cast(), a);
            assert!(heap_rd::<*mut VmemR>(heap, OFF_HEAP_ALLOC_LIST).is_null());
            assert!(heap_rd::<u32>(heap, OFF_HEAP_COALESCE_COUNT) >= 1);
            // Clean up any owned free-list nodes left after test.
            let mut cur = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
            while !cur.is_null() {
                let next = read_unaligned(cur).next;
                drop_vmemr_if_owned(cur);
                cur = next;
            }
        }
    }

    #[test]
    fn ddraw_exports_vidmem_functions_without_wine_stubs() {
        for sym in [
            "VidMemAlloc",
            "HeapVidMemAllocAligned",
            "VidMemFree",
            "DDHAL32_VidMemAlloc",
            "DDHAL32_VidMemFree",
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
