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

use crate::heap::ProcessView;
use crate::user32::guest;
use std::collections::{BTreeMap, HashSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ops::Bound;
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::sync::{Mutex, OnceLock};

pub const VMEMHEAP_LINEAR: u32 = 0x1;
pub const VMEMHEAP_RECTANGULAR: u32 = 0x2;
pub const VIDMEM_ISDISABLED: u32 = 0x0000_0020;

pub(super) const MAX_LIST_NODES: usize = 65_536;
const MAX_OWNED_HEAPS: usize = 4_096;
const MAX_TRACKED_HEAPS: usize = 4_096;
const MAX_NODES_PER_HEAP: usize = 4_096;
const MAX_OWNED_NODES: usize = 65_536;
const RECT_SENTINEL_SIZE: u32 = 0x7fff_ffff;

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
pub(super) const VMEMHEAP_SIZE: usize = 248;
const OFF_HEAP_FLAGS: usize = 0;
const OFF_HEAP_STRIDE: usize = 4;
const OFF_HEAP_FREE_LIST: usize = 8;
const OFF_HEAP_ALLOC_LIST: usize = 16;
const OFF_HEAP_COALESCE_COUNT: usize = 52;

// Verified Win64 byte offsets in `DDRAWI_DIRECTDRAW_GBL` (1808 bytes, `ddrawi.h`).
const DDRAWI_GBL_SIZE: usize = 1808;
const OFF_GBL_NUM_HEAPS: usize = 1036; // vmiData@960 + dwNumHeaps@76
const OFF_GBL_PVM_LIST: usize = 1040; // vmiData@960 + pvmList@80

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NodeKind {
    Linear,
    Rect,
}

impl NodeKind {
    const fn byte_size(self) -> usize {
        match self {
            Self::Linear => size_of::<VmemL>(),
            Self::Rect => size_of::<VmemR>(),
        }
    }
}

struct OwnedNode {
    owner_heap: usize,
    kind: NodeKind,
    _view: ProcessView,
}

pub(super) struct OwnedHeap {
    _view: ProcessView,
}

/// Unified, serialized registry of runtime-owned `VMEMHEAP` headers (from
/// `VidMemInit`) and runtime-allocated `VmemL`/`VmemR` list nodes (both
/// initial roots and split/alloc/free nodes). All entries are backed by
/// `heap::ProcessView` so guest `LocalFree`/`HeapFree` cannot retire them,
/// bounded by explicit caps, and indexed by owner heap so `VidMemFini`
/// reclaims every owned node even when guest list pointers are corrupted.
pub(super) struct VidMemState {
    owned_heaps: BTreeMap<usize, OwnedHeap>,
    nodes: BTreeMap<usize, OwnedNode>,
    heap_nodes: BTreeMap<usize, HashSet<usize>>,
}

impl VidMemState {
    fn new() -> Self {
        Self {
            owned_heaps: BTreeMap::new(),
            nodes: BTreeMap::new(),
            heap_nodes: BTreeMap::new(),
        }
    }

    fn overlaps_owned_heap(&self, addr: usize, end: usize) -> bool {
        if let Some((&k, _)) = self.owned_heaps.range(..=addr).next_back() {
            if k.saturating_add(VMEMHEAP_SIZE) > addr {
                return true;
            }
        }
        if let Some((&k, _)) = self
            .owned_heaps
            .range((Bound::Excluded(addr), Bound::Unbounded))
            .next()
        {
            if k < end {
                return true;
            }
        }
        false
    }

    /// Rejects forged interior/overlapping heap pointers into runtime-owned
    /// `VMEMHEAP` headers or node allocations while allowing both exact
    /// `VidMemInit`-created heaps and non-overlapping caller-owned heaps.
    pub(super) fn heap_addr_allowed(&self, heap_addr: usize) -> bool {
        let Some(end) = heap_addr.checked_add(VMEMHEAP_SIZE) else {
            return false;
        };
        if let Some((&k, _)) = self.owned_heaps.range(..=heap_addr).next_back() {
            if k != heap_addr && k.saturating_add(VMEMHEAP_SIZE) > heap_addr {
                return false;
            }
        }
        if let Some((&k, _)) = self
            .owned_heaps
            .range((Bound::Excluded(heap_addr), Bound::Unbounded))
            .next()
        {
            if k < end {
                return false;
            }
        }
        if let Some((&k, entry)) = self.nodes.range(..=heap_addr).next_back() {
            if k.saturating_add(entry.kind.byte_size()) > heap_addr {
                return false;
            }
        }
        if let Some((&k, _)) = self
            .nodes
            .range((Bound::Excluded(heap_addr), Bound::Unbounded))
            .next()
        {
            if k < end {
                return false;
            }
        }
        true
    }

    /// Validates that `node_addr` may be accessed as a `kind` list node of
    /// `heap_addr`: allows exact-match nodes owned by `(heap_addr, kind)` and
    /// non-overlapping caller-owned nodes; rejects cross-owner nodes, wrong-kind
    /// nodes, and any overlap with heap headers or other runtime-owned nodes.
    pub(super) fn node_allowed_for_heap(
        &self,
        heap_addr: usize,
        node_addr: usize,
        kind: NodeKind,
    ) -> bool {
        let size = kind.byte_size();
        let Some(end) = node_addr.checked_add(size) else {
            return false;
        };
        let Some(heap_end) = heap_addr.checked_add(VMEMHEAP_SIZE) else {
            return false;
        };
        if node_addr < heap_end && end > heap_addr {
            return false;
        }
        if self.overlaps_owned_heap(node_addr, end) {
            return false;
        }
        if let Some((&k, entry)) = self.nodes.range(..=node_addr).next_back() {
            if k == node_addr {
                if entry.owner_heap != heap_addr || entry.kind != kind {
                    return false;
                }
            } else if k.saturating_add(entry.kind.byte_size()) > node_addr {
                return false;
            }
        }
        if let Some((&k, _)) = self
            .nodes
            .range((Bound::Excluded(node_addr), Bound::Unbounded))
            .next()
        {
            if k < end {
                return false;
            }
        }
        true
    }

    fn is_node_owned_by(&self, heap_addr: usize, node_addr: usize, kind: NodeKind) -> bool {
        self.nodes
            .get(&node_addr)
            .is_some_and(|n| n.owner_heap == heap_addr && n.kind == kind)
    }

    fn can_add_nodes(&self, heap_addr: usize, add: usize, reclaimed: usize) -> bool {
        let heap_set = self.heap_nodes.get(&heap_addr);
        let cur_heap = heap_set.map_or(0, HashSet::len);
        if heap_set.is_none() && add > 0 && self.heap_nodes.len() >= MAX_TRACKED_HEAPS {
            return false;
        }
        let Some(next_heap) = cur_heap.saturating_sub(reclaimed).checked_add(add) else {
            return false;
        };
        let Some(next_global) = self.nodes.len().saturating_sub(reclaimed).checked_add(add) else {
            return false;
        };
        next_heap <= MAX_NODES_PER_HEAP && next_global <= MAX_OWNED_NODES
    }

    fn insert_node_view(&mut self, heap_addr: usize, kind: NodeKind, view: ProcessView) {
        let addr = view.as_ptr() as usize;
        self.nodes.insert(
            addr,
            OwnedNode {
                owner_heap: heap_addr,
                kind,
                _view: view,
            },
        );
        self.heap_nodes.entry(heap_addr).or_default().insert(addr);
    }

    fn drop_owned_node(&mut self, heap_addr: usize, node_addr: usize, kind: NodeKind) {
        if !self.is_node_owned_by(heap_addr, node_addr, kind) {
            return;
        }
        let removed = self.nodes.remove(&node_addr);
        if let Some(set) = self.heap_nodes.get_mut(&heap_addr) {
            set.remove(&node_addr);
            if set.is_empty() {
                self.heap_nodes.remove(&heap_addr);
            }
        }
        drop(removed);
    }

    pub(super) fn reclaim_heap_nodes(&mut self, heap_addr: usize) {
        let Some(addrs) = self.heap_nodes.remove(&heap_addr) else {
            return;
        };
        for addr in addrs {
            let _ = self.nodes.remove(&addr);
        }
    }

    pub(super) fn create_owned_heap(
        &mut self,
        root_kind: NodeKind,
    ) -> Option<(*mut c_void, *mut c_void)> {
        if self.owned_heaps.len() >= MAX_OWNED_HEAPS
            || self.heap_nodes.len() >= MAX_TRACKED_HEAPS
            || self.nodes.len() >= MAX_OWNED_NODES
        {
            return None;
        }
        let heap_view = ProcessView::new(VMEMHEAP_SIZE)?;
        let root_view = ProcessView::new(root_kind.byte_size())?;
        let heap_ptr = heap_view.as_ptr();
        let root_ptr = root_view.as_ptr();
        let heap_addr = heap_ptr as usize;
        // Clear any orphaned nodes left behind by an un-finalized freed
        // caller-owned heap that previously occupied this address.
        self.reclaim_heap_nodes(heap_addr);
        self.owned_heaps
            .insert(heap_addr, OwnedHeap { _view: heap_view });
        self.insert_node_view(heap_addr, root_kind, root_view);
        Some((heap_ptr, root_ptr))
    }

    pub(super) fn take_owned_heap(&mut self, heap_addr: usize) -> Option<OwnedHeap> {
        self.owned_heaps.remove(&heap_addr)
    }
}

/// Runs `f` under the single global video-memory heap lock. Every public
/// export in `vidmem` and `vid175` acquires this lock once at entry and
/// delegates to internal `*_locked` helpers to prevent nested deadlocks.
pub(super) fn with_state<R>(f: impl FnOnce(&mut VidMemState) -> R) -> R {
    static STATE: OnceLock<Mutex<VidMemState>> = OnceLock::new();
    let mut guard = STATE
        .get_or_init(|| Mutex::new(VidMemState::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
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

unsafe fn valid_vmeml(p: *mut VmemL, write: bool) -> bool {
    !p.is_null() && guest::valid(p as usize, size_of::<VmemL>(), write)
}

unsafe fn valid_vmemr(p: *mut VmemR, write: bool) -> bool {
    !p.is_null() && guest::valid(p as usize, size_of::<VmemR>(), write)
}

unsafe fn linear_alloc_locked(
    state: &mut VidMemState,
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
    let heap_addr = heap as usize;
    let alloc_head = heap_rd::<*mut VmemL>(heap, OFF_HEAP_ALLOC_LIST);
    if !alloc_head.is_null()
        && (!valid_vmeml(alloc_head, false)
            || !state.node_allowed_for_heap(heap_addr, alloc_head as usize, NodeKind::Linear))
    {
        return 0;
    }

    let bytes_usize = bytes as usize;
    let start_align_usize = start_align.max(1) as usize;

    let mut prev: *mut VmemL = null_mut();
    let mut cur = heap_rd::<*mut VmemL>(heap, OFF_HEAP_FREE_LIST);
    let mut visited = HashSet::new();
    let mut steps = 0usize;

    while !cur.is_null() {
        if steps >= MAX_LIST_NODES
            || !valid_vmeml(cur, true)
            || !state.node_allowed_for_heap(heap_addr, cur as usize, NodeKind::Linear)
            || !visited.insert(cur as usize)
        {
            return 0;
        }
        steps += 1;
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
            if cur == alloc_head {
                return 0;
            }
            if !node.next.is_null()
                && (node.next == cur
                    || !state.node_allowed_for_heap(
                        heap_addr,
                        node.next as usize,
                        NodeKind::Linear,
                    ))
            {
                return 0;
            }
            let lead = aligned - node.ptr;
            let trail = node_end - alloc_end;
            let exact = lead == 0 && trail == 0;
            let split = lead > 0 && trail > 0;
            let cur_owned =
                exact && state.is_node_owned_by(heap_addr, cur as usize, NodeKind::Linear);
            let need_nodes = if split { 2 } else { 1 };
            if !state.can_add_nodes(heap_addr, need_nodes, usize::from(cur_owned)) {
                return 0;
            }
            let Some(alloc_view) = ProcessView::new(size_of::<VmemL>()) else {
                return 0;
            };
            let tail_view = if split {
                let Some(v) = ProcessView::new(size_of::<VmemL>()) else {
                    return 0;
                };
                Some(v)
            } else {
                None
            };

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
                    state.drop_owned_node(heap_addr, cur as usize, NodeKind::Linear);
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
                    let tv = tail_view.unwrap();
                    let tail_node = tv.as_ptr().cast::<VmemL>();
                    write_unaligned(
                        tail_node,
                        VmemL {
                            next: node.next,
                            ptr: alloc_end,
                            size: trail as u32,
                            discardable: node.discardable,
                        },
                    );
                    state.insert_node_view(heap_addr, NodeKind::Linear, tv);
                    let updated = VmemL {
                        next: tail_node,
                        ptr: node.ptr,
                        size: lead as u32,
                        discardable: node.discardable,
                    };
                    write_unaligned(cur, updated);
                }
            }
            let allocated = alloc_view.as_ptr().cast::<VmemL>();
            write_unaligned(
                allocated,
                VmemL {
                    next: alloc_head,
                    ptr: aligned,
                    size: bytes,
                    discardable: 0,
                },
            );
            state.insert_node_view(heap_addr, NodeKind::Linear, alloc_view);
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

unsafe fn linear_free_locked(state: &mut VidMemState, heap: *mut u8, ptr: usize) {
    if ptr == 0 {
        return;
    }
    let heap_addr = heap as usize;
    let mut prev: *mut VmemL = null_mut();
    let mut cur = heap_rd::<*mut VmemL>(heap, OFF_HEAP_ALLOC_LIST);
    let mut found: Option<(*mut VmemL, *mut VmemL, VmemL)> = None;
    let mut visited_alloc = HashSet::new();
    let mut steps = 0usize;

    while !cur.is_null() {
        if steps >= MAX_LIST_NODES
            || !valid_vmeml(cur, true)
            || !state.node_allowed_for_heap(heap_addr, cur as usize, NodeKind::Linear)
            || !visited_alloc.insert(cur as usize)
        {
            return;
        }
        steps += 1;
        let node = read_unaligned(cur);
        if node.ptr == ptr {
            found = Some((prev, cur, node));
            break;
        }
        prev = cur;
        cur = node.next;
    }
    let Some((alloc_prev, alloc_cur, freed)) = found else {
        return;
    };
    if !freed.next.is_null()
        && (freed.next == alloc_cur
            || !state.node_allowed_for_heap(heap_addr, freed.next as usize, NodeKind::Linear))
    {
        return;
    }

    // Validate the entire freeList before mutating either list so forged
    // cross-owner, invalid, or cyclic nodes never corrupt or free foreign heaps.
    let mut fprev: *mut VmemL = null_mut();
    let mut fcur: *mut VmemL = null_mut();
    let mut insert_found = false;
    let mut scan_prev: *mut VmemL = null_mut();
    let mut scan = heap_rd::<*mut VmemL>(heap, OFF_HEAP_FREE_LIST);
    let mut visited_free = HashSet::new();
    steps = 0;
    while !scan.is_null() {
        if steps >= MAX_LIST_NODES
            || scan == alloc_cur
            || !valid_vmeml(scan, true)
            || !state.node_allowed_for_heap(heap_addr, scan as usize, NodeKind::Linear)
            || !visited_free.insert(scan as usize)
        {
            return;
        }
        steps += 1;
        let fnode = read_unaligned(scan);
        if !insert_found && fnode.ptr >= freed.ptr {
            fprev = scan_prev;
            fcur = scan;
            insert_found = true;
        }
        scan_prev = scan;
        scan = fnode.next;
    }
    if !insert_found {
        fprev = scan_prev;
        fcur = null_mut();
    }

    // Reuse `alloc_cur` when owned by this heap so freeing never fails at the
    // node cap; stage a new node up front for caller-owned `allocList` nodes.
    let reuse_cur = state.is_node_owned_by(heap_addr, alloc_cur as usize, NodeKind::Linear);
    let staged_view = if reuse_cur {
        None
    } else {
        if !state.can_add_nodes(heap_addr, 1, 0) {
            return;
        }
        let Some(v) = ProcessView::new(size_of::<VmemL>()) else {
            return;
        };
        Some(v)
    };

    if alloc_prev.is_null() {
        heap_wr(heap, OFF_HEAP_ALLOC_LIST, freed.next);
    } else {
        let mut pnode = read_unaligned(alloc_prev);
        pnode.next = freed.next;
        write_unaligned(alloc_prev, pnode);
    }

    let inserted = if let Some(view) = staged_view {
        let p = view.as_ptr().cast::<VmemL>();
        write_unaligned(
            p,
            VmemL {
                next: fcur,
                ptr: freed.ptr,
                size: freed.size,
                discardable: 0,
            },
        );
        state.insert_node_view(heap_addr, NodeKind::Linear, view);
        p
    } else {
        write_unaligned(
            alloc_cur,
            VmemL {
                next: fcur,
                ptr: freed.ptr,
                size: freed.size,
                discardable: 0,
            },
        );
        alloc_cur
    };

    if fprev.is_null() {
        heap_wr(heap, OFF_HEAP_FREE_LIST, inserted);
    } else {
        let mut pnode = read_unaligned(fprev);
        pnode.next = inserted;
        write_unaligned(fprev, pnode);
    }

    let mut coalesced = 0u32;
    // Coalesce `inserted` with `fcur` (next neighbor).
    if !fcur.is_null() {
        let mut inode = read_unaligned(inserted);
        let nnode = read_unaligned(fcur);
        if inode.ptr.checked_add(inode.size as usize) == Some(nnode.ptr) {
            if let Some(merged) = inode.size.checked_add(nnode.size) {
                inode.size = merged;
                inode.next = nnode.next;
                write_unaligned(inserted, inode);
                state.drop_owned_node(heap_addr, fcur as usize, NodeKind::Linear);
                coalesced += 1;
            }
        }
    }
    // Coalesce `fprev` with `inserted` (previous neighbor).
    if !fprev.is_null() {
        let mut pnode = read_unaligned(fprev);
        let inode = read_unaligned(inserted);
        if pnode.ptr.checked_add(pnode.size as usize) == Some(inode.ptr) {
            if let Some(merged) = pnode.size.checked_add(inode.size) {
                pnode.size = merged;
                pnode.next = inode.next;
                write_unaligned(fprev, pnode);
                state.drop_owned_node(heap_addr, inserted as usize, NodeKind::Linear);
                coalesced += 1;
            }
        }
    }
    if coalesced > 0 {
        let count = heap_rd::<u32>(heap, OFF_HEAP_COALESCE_COUNT).wrapping_add(coalesced);
        heap_wr(heap, OFF_HEAP_COALESCE_COUNT, count);
    }
}

unsafe fn rect_alloc_locked(
    state: &mut VidMemState,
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
    let heap_addr = heap as usize;
    let alloc_head = heap_rd::<*mut VmemR>(heap, OFF_HEAP_ALLOC_LIST);
    if !alloc_head.is_null()
        && (!valid_vmemr(alloc_head, true)
            || !state.node_allowed_for_heap(heap_addr, alloc_head as usize, NodeKind::Rect)
            || read_unaligned(alloc_head).size == RECT_SENTINEL_SIZE)
    {
        return 0;
    }

    let xa = x_align.max(1);
    let ya = y_align.max(1);

    let mut cur = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
    let mut prev: *mut VmemR = null_mut();
    let mut visited = HashSet::new();
    let mut steps = 0usize;

    while !cur.is_null() {
        if steps >= MAX_LIST_NODES
            || !valid_vmemr(cur, true)
            || !state.node_allowed_for_heap(heap_addr, cur as usize, NodeKind::Rect)
            || !visited.insert(cur as usize)
        {
            return 0;
        }
        steps += 1;
        let node = read_unaligned(cur);
        if node.size == RECT_SENTINEL_SIZE {
            return 0;
        }
        let Some(node_x_end) = node.x.checked_add(node.cx) else {
            prev = cur;
            cur = node.next;
            continue;
        };
        let Some(node_y_end) = node.y.checked_add(node.cy) else {
            prev = cur;
            cur = node.next;
            continue;
        };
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
            if cur == alloc_head {
                return 0;
            }
            if !node.next.is_null()
                && (node.next == cur
                    || !valid_vmemr(node.next, true)
                    || !state.node_allowed_for_heap(heap_addr, node.next as usize, NodeKind::Rect)
                    || read_unaligned(node.next).size == RECT_SENTINEL_SIZE)
            {
                return 0;
            }

            let stride_u = stride as usize;
            let make_rect = |rx: u32, ry: u32, rcx: u32, rcy: u32| -> VmemR {
                let off = ((ry - node.y) as usize)
                    .wrapping_mul(stride_u)
                    .wrapping_add((rx - node.x) as usize);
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

            let mut remainders: Vec<VmemR> = Vec::with_capacity(4);
            if dy > 0 {
                remainders.push(make_rect(node.x, node.y, node.cx, dy));
            }
            let bottom_y = ay + height;
            let bottom_h = node_y_end - bottom_y;
            if bottom_h > 0 {
                remainders.push(make_rect(node.x, bottom_y, node.cx, bottom_h));
            }
            if dx > 0 {
                remainders.push(make_rect(node.x, ay, dx, height));
            }
            let right_x = ax + width;
            let right_w = node_x_end - right_x;
            if right_w > 0 {
                remainders.push(make_rect(right_x, ay, right_w, height));
            }

            let cur_owned = state.is_node_owned_by(heap_addr, cur as usize, NodeKind::Rect);
            let need_nodes = 1 + remainders.len();
            if !state.can_add_nodes(heap_addr, need_nodes, usize::from(cur_owned)) {
                return 0;
            }
            let Some(alloc_view) = ProcessView::new(size_of::<VmemR>()) else {
                return 0;
            };
            let mut rem_views = Vec::with_capacity(remainders.len());
            for _ in 0..remainders.len() {
                let Some(v) = ProcessView::new(size_of::<VmemR>()) else {
                    return 0;
                };
                rem_views.push(v);
            }

            // Unlink `cur` from freeList.
            if prev.is_null() {
                heap_wr(heap, OFF_HEAP_FREE_LIST, node.next);
            } else {
                let mut pnode = read_unaligned(prev);
                pnode.next = node.next;
                write_unaligned(prev, pnode);
            }
            if !node.next.is_null() {
                let mut nnode = read_unaligned(node.next);
                nnode.prev = prev;
                write_unaligned(node.next, nnode);
            }
            state.drop_owned_node(heap_addr, cur as usize, NodeKind::Rect);

            // Push up to 4 guillotine remainder strips back onto freeList.
            let mut head = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
            for (mut r, view) in remainders.into_iter().zip(rem_views) {
                r.next = head;
                r.prev = null_mut();
                let raw = view.as_ptr().cast::<VmemR>();
                write_unaligned(raw, r);
                state.insert_node_view(heap_addr, NodeKind::Rect, view);
                if !head.is_null() {
                    let mut hnode = read_unaligned(head);
                    hnode.prev = raw;
                    write_unaligned(head, hnode);
                }
                heap_wr(heap, OFF_HEAP_FREE_LIST, raw);
                head = raw;
            }

            let mut allocated = make_rect(ax, ay, width, height);
            allocated.next = alloc_head;
            allocated.prev = null_mut();
            let result_ptr = allocated.ptr;
            let raw_alloc = alloc_view.as_ptr().cast::<VmemR>();
            write_unaligned(raw_alloc, allocated);
            state.insert_node_view(heap_addr, NodeKind::Rect, alloc_view);
            if !alloc_head.is_null() {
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

unsafe fn rect_free_locked(state: &mut VidMemState, heap: *mut u8, ptr: usize) {
    if ptr == 0 {
        return;
    }
    let heap_addr = heap as usize;
    let mut prev: *mut VmemR = null_mut();
    let mut cur = heap_rd::<*mut VmemR>(heap, OFF_HEAP_ALLOC_LIST);
    let mut found: Option<(*mut VmemR, *mut VmemR, VmemR)> = None;
    let mut visited_alloc = HashSet::new();
    let mut steps = 0usize;

    while !cur.is_null() {
        if steps >= MAX_LIST_NODES
            || !valid_vmemr(cur, true)
            || !state.node_allowed_for_heap(heap_addr, cur as usize, NodeKind::Rect)
            || !visited_alloc.insert(cur as usize)
        {
            return;
        }
        steps += 1;
        let node = read_unaligned(cur);
        if node.size == RECT_SENTINEL_SIZE {
            return;
        }
        if node.ptr == ptr {
            found = Some((prev, cur, node));
            break;
        }
        prev = cur;
        cur = node.next;
    }
    let Some((alloc_prev, alloc_cur, mut freed)) = found else {
        return;
    };
    if !freed.next.is_null()
        && (freed.next == alloc_cur
            || !valid_vmemr(freed.next, true)
            || !state.node_allowed_for_heap(heap_addr, freed.next as usize, NodeKind::Rect)
            || read_unaligned(freed.next).size == RECT_SENTINEL_SIZE)
    {
        return;
    }

    // Pre-validate the entire freeList before unlinking or coalescing so
    // forged cross-owner, sentinel, invalid, or cyclic nodes fail closed.
    let mut scan = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
    let mut visited_free = HashSet::new();
    steps = 0;
    while !scan.is_null() {
        if steps >= MAX_LIST_NODES
            || scan == alloc_cur
            || !valid_vmemr(scan, true)
            || !state.node_allowed_for_heap(heap_addr, scan as usize, NodeKind::Rect)
            || !visited_free.insert(scan as usize)
        {
            return;
        }
        steps += 1;
        let fnode = read_unaligned(scan);
        if fnode.size == RECT_SENTINEL_SIZE {
            return;
        }
        scan = fnode.next;
    }

    let reuse_cur = state.is_node_owned_by(heap_addr, alloc_cur as usize, NodeKind::Rect);
    let staged_view = if reuse_cur {
        None
    } else {
        if !state.can_add_nodes(heap_addr, 1, 0) {
            return;
        }
        let Some(v) = ProcessView::new(size_of::<VmemR>()) else {
            return;
        };
        Some(v)
    };

    if alloc_prev.is_null() {
        heap_wr(heap, OFF_HEAP_ALLOC_LIST, freed.next);
    } else {
        let mut pnode = read_unaligned(alloc_prev);
        pnode.next = freed.next;
        write_unaligned(alloc_prev, pnode);
    }
    if !freed.next.is_null() {
        let mut nnode = read_unaligned(freed.next);
        nnode.prev = alloc_prev;
        write_unaligned(freed.next, nnode);
    }

    // Iterative rectangular coalescing with pre-validated freeList entries.
    let max_merges = visited_free.len();
    let mut coalesced = 0u32;
    for _ in 0..max_merges {
        let mut merged = false;
        let mut fprev: *mut VmemR = null_mut();
        let mut fcur = heap_rd::<*mut VmemR>(heap, OFF_HEAP_FREE_LIST);
        while !fcur.is_null() {
            let fnode = read_unaligned(fcur);
            let horiz = freed.y == fnode.y
                && freed.cy == fnode.cy
                && (freed.x.checked_add(freed.cx) == Some(fnode.x)
                    || fnode.x.checked_add(fnode.cx) == Some(freed.x))
                && freed.cx.checked_add(fnode.cx).is_some();
            let vert = freed.x == fnode.x
                && freed.cx == fnode.cx
                && (freed.y.checked_add(freed.cy) == Some(fnode.y)
                    || fnode.y.checked_add(fnode.cy) == Some(freed.y))
                && freed.cy.checked_add(fnode.cy).is_some();
            if horiz || vert {
                if fprev.is_null() {
                    heap_wr(heap, OFF_HEAP_FREE_LIST, fnode.next);
                } else {
                    let mut pnode = read_unaligned(fprev);
                    pnode.next = fnode.next;
                    write_unaligned(fprev, pnode);
                }
                if !fnode.next.is_null() {
                    let mut nnode = read_unaligned(fnode.next);
                    nnode.prev = fprev;
                    write_unaligned(fnode.next, nnode);
                }
                state.drop_owned_node(heap_addr, fcur as usize, NodeKind::Rect);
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
    freed.discardable = 0;
    let raw = if let Some(view) = staged_view {
        let p = view.as_ptr().cast::<VmemR>();
        write_unaligned(p, freed);
        state.insert_node_view(heap_addr, NodeKind::Rect, view);
        p
    } else {
        write_unaligned(alloc_cur, freed);
        alloc_cur
    };
    if !head.is_null() {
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

unsafe fn vid_mem_alloc_locked(
    state: &mut VidMemState,
    pvmh: *mut c_void,
    width: u32,
    height: u32,
) -> usize {
    if !valid_heap(pvmh) || !state.heap_addr_allowed(pvmh as usize) {
        return 0;
    }
    let heap = pvmh.cast::<u8>();
    let flags = heap_rd::<u32>(heap, OFF_HEAP_FLAGS);
    let is_linear = flags & VMEMHEAP_LINEAR != 0;
    let is_rect = flags & VMEMHEAP_RECTANGULAR != 0;
    if !(is_linear ^ is_rect) {
        return 0;
    }
    if is_linear {
        linear_alloc_locked(state, heap, width, height, 1, 1, null_mut())
    } else {
        rect_alloc_locked(state, heap, width, height, 1, 1, null_mut())
    }
}

unsafe fn vid_mem_free_locked(state: &mut VidMemState, pvmh: *mut c_void, ptr: usize) {
    if !valid_heap(pvmh) || ptr == 0 || !state.heap_addr_allowed(pvmh as usize) {
        return;
    }
    let heap = pvmh.cast::<u8>();
    let flags = heap_rd::<u32>(heap, OFF_HEAP_FLAGS);
    let is_linear = flags & VMEMHEAP_LINEAR != 0;
    let is_rect = flags & VMEMHEAP_RECTANGULAR != 0;
    if !(is_linear ^ is_rect) {
        return;
    }
    if is_linear {
        linear_free_locked(state, heap, ptr);
    } else {
        rect_free_locked(state, heap, ptr);
    }
}

/// `FLATPTR WINAPI VidMemAlloc(LPVMEMHEAP pvmh, DWORD width, DWORD height)` (`dmemmgr.h`).
pub unsafe extern "win64" fn VidMemAlloc(pvmh: *mut c_void, width: u32, height: u32) -> usize {
    with_state(|state| vid_mem_alloc_locked(state, pvmh, width, height))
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
    with_state(|state| {
        if lp_vid_mem.is_null() || !guest::valid(lp_vid_mem as usize, size_of::<VidMem>(), false) {
            return 0;
        }
        let vm = read_unaligned(lp_vid_mem.cast::<VidMem>());
        if vm.flags & VIDMEM_ISDISABLED != 0
            || !valid_heap(vm.lp_heap)
            || !state.heap_addr_allowed(vm.lp_heap as usize)
        {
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
        let is_linear = flags & VMEMHEAP_LINEAR != 0;
        let is_rect = flags & VMEMHEAP_RECTANGULAR != 0;
        if !(is_linear ^ is_rect) {
            return 0;
        }
        if is_linear {
            linear_alloc_locked(
                state,
                heap,
                width,
                height,
                align.first_align,
                align.second_align,
                lp_new_pitch,
            )
        } else {
            rect_alloc_locked(
                state,
                heap,
                width,
                height,
                align.first_align,
                align.second_align,
                lp_new_pitch,
            )
        }
    })
}

/// `void WINAPI VidMemFree(LPVMEMHEAP pvmh, FLATPTR ptr)` (`dmemmgr.h`).
pub unsafe extern "win64" fn VidMemFree(pvmh: *mut c_void, ptr: usize) {
    with_state(|state| vid_mem_free_locked(state, pvmh, ptr))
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
    with_state(|state| {
        let Some(pvmh) = resolve_ddhal_heap(lp_dd, heap) else {
            return 0;
        };
        vid_mem_alloc_locked(state, pvmh, width, height)
    })
}

/// `void WINAPI DDHAL32_VidMemFree(LPDDRAWI_DIRECTDRAW_GBL lpDD, int heap, FLATPTR fpMem)` (`ddrawi.h`).
pub unsafe extern "win64" fn DDHAL32_VidMemFree(lp_dd: *mut c_void, heap: i32, fp_mem: usize) {
    with_state(|state| {
        let Some(pvmh) = resolve_ddhal_heap(lp_dd, heap) else {
            return;
        };
        vid_mem_free_locked(state, pvmh, fp_mem);
    })
}

#[cfg(test)]
pub(super) fn tracked_node_count_for(heap_addr: usize) -> usize {
    with_state(|s| s.heap_nodes.get(&heap_addr).map_or(0, HashSet::len))
}

#[cfg(test)]
pub(super) fn is_owned_heap_tracked(heap_addr: usize) -> bool {
    with_state(|s| s.owned_heaps.contains_key(&heap_addr))
}

#[cfg(test)]
pub(super) fn is_node_owned_by_heap(heap_addr: usize, node_addr: usize) -> bool {
    with_state(|s| {
        s.nodes
            .get(&node_addr)
            .is_some_and(|n| n.owner_heap == heap_addr)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::vid175::{VidMemAmountFree, VidMemFini, VidMemInit, VidMemLargestFree};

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
            assert_eq!(tracked_node_count_for(heap as usize), 0);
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
            // Clean up all runtime-owned free-list nodes belonging to this caller heap.
            VidMemFini(heap.cast());
            assert_eq!(tracked_node_count_for(heap as usize), 0);
        }
    }

    #[test]
    fn forged_cross_owner_nodes_rejected_in_alloc_free_coalesce_and_fini() {
        unsafe {
            // Linear cross-owner coalescing and alloc/free rejection.
            let h1 = VidMemInit(VMEMHEAP_LINEAR, 0x3000_0000, 0x3000_0fff, 0, 0);
            let h2 = VidMemInit(VMEMHEAP_LINEAR, 0x3000_0000, 0x3000_0fff, 0, 0);
            assert!(!h1.is_null() && !h2.is_null());

            let p1 = VidMemAlloc(h1, 512, 1);
            assert_eq!(p1, 0x3000_0000);
            let h1_free = heap_rd::<*mut VmemL>(h1.cast::<u8>(), OFF_HEAP_FREE_LIST);
            let h1_alloc = heap_rd::<*mut VmemL>(h1.cast::<u8>(), OFF_HEAP_ALLOC_LIST);
            assert!(is_node_owned_by_heap(h1 as usize, h1_free as usize));
            assert!(is_node_owned_by_heap(h1 as usize, h1_alloc as usize));
            let h1_free_before = read_unaligned(h1_free);

            let p2 = VidMemAlloc(h2, 512, 1);
            assert_eq!(p2, 0x3000_0000);

            // Forge h2.freeList -> h1's free node (adjacent to p2!) and try to coalesce.
            let saved_h2_free = heap_rd::<*mut VmemL>(h2.cast::<u8>(), OFF_HEAP_FREE_LIST);
            heap_wr(h2.cast::<u8>(), OFF_HEAP_FREE_LIST, h1_free);
            assert_eq!(VidMemAmountFree(h2), 0);
            assert_eq!(VidMemLargestFree(h2), 0);
            assert_eq!(VidMemAlloc(h2, 64, 1), 0);
            VidMemFree(h2, p2);
            // h1's node must still be owned by h1 and completely unmodified.
            assert!(is_node_owned_by_heap(h1 as usize, h1_free as usize));
            let h1_free_after = read_unaligned(h1_free);
            assert_eq!(
                (h1_free_after.ptr, h1_free_after.size, h1_free_after.next),
                (h1_free_before.ptr, h1_free_before.size, h1_free_before.next)
            );

            // Forge h2.allocList -> h1's alloc node and try to free p1 through h2.
            let saved_h2_alloc = heap_rd::<*mut VmemL>(h2.cast::<u8>(), OFF_HEAP_ALLOC_LIST);
            heap_wr(h2.cast::<u8>(), OFF_HEAP_FREE_LIST, saved_h2_free);
            heap_wr(h2.cast::<u8>(), OFF_HEAP_ALLOC_LIST, h1_alloc);
            VidMemFree(h2, p1);
            assert!(is_node_owned_by_heap(h1 as usize, h1_alloc as usize));

            // Even with forged pointers still installed, VidMemFini(h2) must not touch h1's nodes.
            heap_wr(h2.cast::<u8>(), OFF_HEAP_FREE_LIST, h1_free);
            heap_wr(h2.cast::<u8>(), OFF_HEAP_ALLOC_LIST, saved_h2_alloc);
            VidMemFini(h2);
            assert_eq!(tracked_node_count_for(h2 as usize), 0);
            assert!(is_node_owned_by_heap(h1 as usize, h1_free as usize));
            assert!(is_node_owned_by_heap(h1 as usize, h1_alloc as usize));
            assert_eq!(VidMemAmountFree(h1), 4096 - 512);
            VidMemFree(h1, p1);
            assert_eq!(VidMemAmountFree(h1), 4096);
            VidMemFini(h1);
            assert_eq!(tracked_node_count_for(h1 as usize), 0);

            // Rectangular cross-owner coalescing rejection.
            let r1 = VidMemInit(VMEMHEAP_RECTANGULAR, 0x4000_0000, 256, 256, 256);
            let r2 = VidMemInit(VMEMHEAP_RECTANGULAR, 0x4000_0000, 256, 256, 256);
            assert!(!r1.is_null() && !r2.is_null());
            let ra1 = VidMemAlloc(r1, 128, 64);
            let ra2 = VidMemAlloc(r2, 128, 64);
            assert_eq!(ra1, 0x4000_0000);
            assert_eq!(ra2, 0x4000_0000);
            let r1_free = heap_rd::<*mut VmemR>(r1.cast::<u8>(), OFF_HEAP_FREE_LIST);
            assert!(is_node_owned_by_heap(r1 as usize, r1_free as usize));
            let r1_free_before = read_unaligned(r1_free);

            heap_wr(r2.cast::<u8>(), OFF_HEAP_FREE_LIST, r1_free);
            assert_eq!(VidMemAmountFree(r2), 0);
            assert_eq!(VidMemLargestFree(r2), 0);
            assert_eq!(VidMemAlloc(r2, 32, 32), 0);
            VidMemFree(r2, ra2);
            assert!(is_node_owned_by_heap(r1 as usize, r1_free as usize));
            let r1_free_after = read_unaligned(r1_free);
            assert_eq!(
                (r1_free_after.x, r1_free_after.y, r1_free_after.cx, r1_free_after.cy),
                (r1_free_before.x, r1_free_before.y, r1_free_before.cx, r1_free_before.cy)
            );
            VidMemFini(r2);
            assert_eq!(tracked_node_count_for(r2 as usize), 0);
            assert!(is_node_owned_by_heap(r1 as usize, r1_free as usize));
            VidMemFree(r1, ra1);
            assert_eq!(VidMemAmountFree(r1), 256 * 256);
            VidMemFini(r1);
            assert_eq!(tracked_node_count_for(r1 as usize), 0);
        }
    }

    #[test]
    fn registry_and_per_heap_node_caps_enforce_bounds_cleanly() {
        unsafe {
            // Per-heap node cap via public APIs: MAX_NODES_PER_HEAP - 1 live allocs
            // plus the initial root node reaches MAX_NODES_PER_HEAP.
            let base: usize = 0x5000_0000;
            let total = MAX_NODES_PER_HEAP + 64;
            let h = VidMemInit(VMEMHEAP_LINEAR, base, base + total - 1, 0, 0);
            assert!(!h.is_null());
            let mut last = 0usize;
            for _ in 0..(MAX_NODES_PER_HEAP - 1) {
                last = VidMemAlloc(h, 1, 1);
                assert_ne!(last, 0);
            }
            assert_eq!(tracked_node_count_for(h as usize), MAX_NODES_PER_HEAP);
            // Next allocation hits the cap and fails closed without corrupting free space.
            assert_eq!(VidMemAlloc(h, 1, 1), 0);
            assert_eq!(
                VidMemAmountFree(h),
                (total - (MAX_NODES_PER_HEAP - 1)) as u32
            );
            // Freeing at the cap succeeds by reusing the owned alloc node and coalescing.
            VidMemFree(h, last);
            assert_eq!(tracked_node_count_for(h as usize), MAX_NODES_PER_HEAP - 1);
            assert_ne!(VidMemAlloc(h, 1, 1), 0);
            VidMemFini(h);
            assert_eq!(tracked_node_count_for(h as usize), 0);
        }

        // Isolated state check for MAX_OWNED_HEAPS and MAX_OWNED_NODES caps
        // without contending with concurrent tests on the global registry.
        let mut state = VidMemState::new();
        let mut heaps = Vec::with_capacity(MAX_OWNED_HEAPS);
        for _ in 0..MAX_OWNED_HEAPS {
            let (hp, _rp) = state
                .create_owned_heap(NodeKind::Linear)
                .expect("within MAX_OWNED_HEAPS");
            heaps.push(hp as usize);
        }
        assert!(state.create_owned_heap(NodeKind::Linear).is_none());
        let first = heaps.pop().unwrap();
        state.reclaim_heap_nodes(first);
        let _ = state.take_owned_heap(first);
        let (replacement, _) = state
            .create_owned_heap(NodeKind::Linear)
            .expect("slot freed after reclaim");
        heaps.push(replacement as usize);
        for h in heaps {
            state.reclaim_heap_nodes(h);
            let _ = state.take_owned_heap(h);
        }
        assert!(state.owned_heaps.is_empty());
        assert!(state.nodes.is_empty());
        assert!(state.heap_nodes.is_empty());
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
