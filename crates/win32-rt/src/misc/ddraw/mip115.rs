//! DirectDraw internal mipmap traversal, surface lock/unlock, and deferred
//! surface memory allocation (`GetNextMipMap`, `InternalLock`, `InternalUnlock`,
//! `LateAllocateSurfaceMem`) for `ddraw.dll`.
//!
//! # Evidence & ABI verification
//! - `<ddrawi.h>` (Windows PSDK / DirectX DDK, ReactOS `sdk/include/psdk/ddrawi.h`
//!   lines 650-651, 1375, 2025-2033) & `<ddrawint.h>` (MinGW-w64 WDK lines 1390-1391):
//!   - `LPDIRECTDRAWSURFACE WINAPI GetNextMipMap(LPDIRECTDRAWSURFACE lpLevel);`
//!   - `HRESULT WINAPI LateAllocateSurfaceMem(LPDIRECTDRAWSURFACE lpSurface,
//!     DWORD dwPleaseAllocType, DWORD dwWidthInBytesOrSize, DWORD dwHeight);`
//!   - `DDHAL_PLEASEALLOC_BLOCKSIZE = 2`, `DDHAL_PLEASEALLOC_LINEARSIZE = 3`,
//!     `DDHAL_PLEASEALLOC_USERMEM = 4`, `DDRAWISURFGBL_LATEALLOCATELINEAR = 0x2000`.
//! - Retail Windows 10 x64 `ddraw.dll` (`10.0.10586.0`, SHA-256
//!   `1f05c69a3778ced1f588dad41dae9ddd60c918bd31b1d669a70b07e01fd3c994`,
//!   ImageBase `0x180000000`) + matched `ddraw.pdb`
//!   (`6706C6ACCDE84256BA53FCA58295D5C81`):
//!   - `InternalLock` (`0x180038ed0..0x18003956b`):
//!     `HRESULT WINAPI InternalLock(LPDDRAWI_DDRAWSURFACE_LCL lpSurfLcl,
//!     LPVOID *lpBits, LPRECT lpRect, DWORD dwFlags)`.
//!     Called by `DDInternalLock` (`0x180038790`, `lpRect=NULL, dwFlags=0x180`) and
//!     `DD_Surface_Lock` (`0x180038c5c`, `dwFlags |= 0x440`). Supports whole-surface
//!     and disjoint sub-rectangle (`ACCESSRECTLIST`, 56 bytes = `0x38`) locking,
//!     `DDLOCK_WAIT` (`0x1`) retry on `DDERR_WASSTILLDRAWING`, `DDLOCK_NOSYSLOCK`
//!     (`0x800`), `0xFFBADBAD` sentinel with flag `0x400` -> `DDERR_CANTLOCKSURFACE`,
//!     HAL/HEL surface & execute-buffer `Lock(LPDDHAL_LOCKDATA)` dispatch, and
//!     `dwUsageCount` / `dwSurfaceLockCount` / `dwWin16LockCnt` accounting.
//!   - `InternalUnlock` (`0x180039574..0x18003986f`):
//!     `HRESULT WINAPI InternalUnlock(LPDDRAWI_DDRAWSURFACE_LCL lpSurfLcl,
//!     LPVOID lpSurfaceData, LPRECT lpRect, DWORD dwFlags)`.
//!     Called by `DDInternalUnlock` (`0x1800387b0`, `dwFlags=0x80`) and
//!     `unlockMain` (`0x180039a1c`, `dwFlags=0x40`). Unlinks `ACCESSRECTLIST` by
//!     single-node shortcut, exact `RECT` match, or `lpSurfaceData` pointer match,
//!     decrements counts, invokes HAL/HEL `Unlock(LPDDHAL_UNLOCKDATA)`, and
//!     releases `dwWin16LockCnt`.
//!   - `FindAttachedMipMap` (`0x180056b24..0x180056b53`): walks `lpLcl->lpAttachList`
//!     (`+0x18`), testing `al->lpIAttached->lpLcl->ddsCaps.dwCaps & DDSCAPS_MIPMAP`
//!     (`0x0040_0000` at `+0x34`), returning the attached mipmap interface without
//!     incrementing refcount (`NULL` when none found).
//!   - `AllocSurfaceMem` (`0x180039ac8..0x180039bb5`): `DDRAWI_DDRAWSURFACE_GBL`
//!     offsets (`+0x04` flags, `+0x10` `lpVidMemHeap`, `+0x18` `lpDD`, `+0x20`
//!     `fpVidMem`, `+0x28` `lPitch`/`dwLinearSize`, `+0x30` `dwUsageCount`),
//!     `DDSCAPS_LOCALVIDMEM` promotion (`0x180039b4a..0x180039b5e`), and
//!     `DDERR_OUTOFVIDEOMEMORY` (`0x8876_017c` at `0x180039baf`).
//!
//! All four exports operate on privately registered live runtime
//! `IDirectDrawSurface`/`IDirectDrawSurface7` (`ComObj<DDrawSurface>`) allocations
//! created by `ddraw.dll` (pinned via non-resurrecting COM references and released
//! outside all locks, with forged/retired headers rejected without DDI fallback
//! and lock state cleaned up on retirement) as well as guest-owned Win64
//! `DDRAWI_*` structures, with full page-checked unaligned memory access, private
//! ownership tracking, reentry-safe unlocked callback dispatch, and validated
//! callback targets.
//!
//! # Scope and limits
//! - Strictly guest-local: touches no host files, registry, network, or kernel
//!   display locks (`GdiEntry13` / `D3DKMT*`).
//! - `InternalLock` / `InternalUnlock` on `DDRAWI_*` structures do not invoke
//!   D3D-managed dirty-rect / `DdResetVisrgn` / `FlushD3DStates` kernel hooks,
//!   and `DDLOCK_WAIT` retries are bounded (`MAX_WAIT_RETRIES`) to prevent hangs
//!   from misbehaving guest callbacks.
//! - `LateAllocateSurfaceMem` on runtime `DDrawSurface` objects caps allocations
//!   at `MAX_SURFACE_ALLOC` (64 MiB), matching `ddraw.rs::new_dd_surface`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::alloc::{alloc, dealloc, Layout};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::ComObj;
use crate::kernel32::memory::{guest_io_accessible, LocalAlloc};
use crate::kernel32::threadpool::valid_callback;
use crate::types::HRESULT;
use crate::user32::RECT;

use super::vidmem::{VidMem, VidMemAlloc, VIDMEM_ISDISABLED};
use super::{
    lookup_live_surface, register_surface_retire_hook, DDrawSurface, LiveSurfaceLookup,
    DDERR_INVALIDPARAMS, DD_OK, DDSD_PITCH,
};

// ---------------------------------------------------------------------------
// Verified DirectDraw HRESULTs, flags, and constants (<ddraw.h>, <ddrawi.h>)
// ---------------------------------------------------------------------------

const DDERR_INVALIDRECT: HRESULT = 0x8876_0096u32 as i32;
const DDERR_OUTOFVIDEOMEMORY: HRESULT = 0x8876_017Cu32 as i32;
const DDERR_SURFACEBUSY: HRESULT = 0x8876_01AEu32 as i32;
const DDERR_CANTLOCKSURFACE: HRESULT = 0x8876_01B3u32 as i32;
const DDERR_SURFACELOST: HRESULT = 0x8876_01C2u32 as i32;
const DDERR_WASSTILLDRAWING: HRESULT = 0x8876_021Cu32 as i32;
const DDERR_NOTLOCKED: HRESULT = 0x8876_0248u32 as i32;
const DDERR_OUTOFMEMORY: HRESULT = 0x8007_000Eu32 as i32;

const DDHAL_DRIVER_HANDLED: u32 = 1;

pub const DDHAL_PLEASEALLOC_BLOCKSIZE: u32 = 0x0000_0002;
pub const DDHAL_PLEASEALLOC_LINEARSIZE: u32 = 0x0000_0003;
pub const DDHAL_PLEASEALLOC_USERMEM: u32 = 0x0000_0004;

const DDSD_LINEARSIZE: u32 = 0x0008_0000;

const DDSCAPS_SYSTEMMEMORY: u32 = 0x0000_0800;
const DDSCAPS_VIDEOMEMORY: u32 = 0x0000_4000;
const DDSCAPS_MIPMAP: u32 = 0x0040_0000;
const DDSCAPS_EXECUTEBUFFER: u32 = 0x0080_0000;
const DDSCAPS_LOCALVIDMEM: u32 = 0x1000_0000;
const DDSCAPS_NONLOCALVIDMEM: u32 = 0x2000_0000;

const DDLOCK_WAIT: u32 = 0x0000_0001;
const DDLOCK_READONLY: u32 = 0x0000_0010;
const DDLOCK_NOSYSLOCK: u32 = 0x0000_0800;
const DDLOCK_DRIVER_MASK: u32 = 0x0000_3830; // retail 0x18003931f

const DDILOCK_SURFACE_WIN16: u32 = 0x0000_0040; // retail 0x18003907c / 0x180039809
const DDILOCK_VIDMEM_WIN16: u32 = 0x0000_0080; // retail 0x18003908d / 0x18003981c
const DDILOCK_CHECK_LOST: u32 = 0x0000_0100; // retail 0x1800390c0
const DDILOCK_CHECK_BADBAD: u32 = 0x0000_0400; // retail 0x180039435

const DDRAWISURF_HELCB: u32 = 0x0200_0000;
const DDRAWISURF_INVALID: u32 = 0x1000_0000;

const DDRAWISURFGBL_MEMFREE: u32 = 0x0000_0001;
const DDRAWISURFGBL_SYSMEMREQUESTED: u32 = 0x0000_0002;
const DDRAWISURFGBL_LOCKNOTHOLDINGWIN16LOCK: u32 = 0x0000_0010;
const DDRAWISURFGBL_LOCK_STATE_MASK: u32 = 0x0000_0070;
const DDRAWISURFGBL_LATEALLOCATELINEAR: u32 = 0x0000_2000;

const DDRAWI_DISPLAYDRV: u32 = 0x0000_0020;
const DDRAWILCL_MULTILOCK_ALLOW: u32 = 0x0020_0000; // retail 0x1800390e4
const SURFMORE_CAPS2_MULTILOCK: u32 = 0x0000_0010; // retail 0x1800390ed

const ACCESSRECT_NOTHOLDINGWIN16LOCK: u32 = 0x0000_0002;

const INVALID_LOCK_BITS_SENTINEL: usize = 0x8000_0000; // retail 0x180039504
const BADBAD_LOCK_BITS_SENTINEL: usize = 0xFFBA_DBAD; // retail 0x180039422

const LPTR: u32 = 0x0040;
const MAX_SURFACE_ALLOC: usize = 64 * 1024 * 1024;
const MAX_LIST_STEPS: usize = 4096;
const MAX_WAIT_RETRIES: u32 = 256;
const MAX_VIDMEM_HEAPS: usize = 64;

// Verified Win64 byte offsets in `DDRAWI_DDRAWSURFACE_INT` (`ddrawi.h`, retail 0x180056b29).
const OFF_SURF_INT_LCL: usize = 0x08;
const SURF_INT_MIN_SIZE: usize = 0x10;

// Verified Win64 byte offsets in `ATTACHLIST` (`ddrawi.h`, retail 0x180056b33..0x180056b44).
const OFF_ATTACHLIST_LINK: usize = 0x08;
const OFF_ATTACHLIST_IATTACHED: usize = 0x18;
const ATTACHLIST_SIZE: usize = 0x20;

// Verified Win64 byte offsets in `DDRAWI_DDRAWSURFACE_LCL` (`ddrawi.h`, retail 0x180038ed0..0x180056b3b).
const OFF_SURF_LCL_MORE: usize = 0x00;
const OFF_SURF_LCL_GBL: usize = 0x08;
const OFF_SURF_LCL_ATTACH_LIST: usize = 0x18;
const OFF_SURF_LCL_FLAGS: usize = 0x30;
const OFF_SURF_LCL_CAPS: usize = 0x34;
const SURF_LCL_MIN_SIZE: usize = 0x38;

// Verified Win64 byte offsets in `DDRAWI_DDRAWSURFACE_MORE`.
const OFF_SURF_MORE_DD_LCL: usize = 0x10;
const OFF_SURF_MORE_CAPS2: usize = 0x60;
const SURF_MORE_MIN_SIZE_LOCK: usize = 0x64;
const SURF_MORE_MIN_SIZE_UNLOCK: usize = 0x18;

// Verified Win64 byte offsets in `DDRAWI_DDRAWSURFACE_GBL` (`ddrawi.h`, retail 0x180039b01..0x180039b40).
const OFF_SURF_GBL_FLAGS: usize = 0x04;
const OFF_SURF_GBL_RECT_LIST: usize = 0x08;
const OFF_SURF_GBL_VIDMEM_HEAP: usize = 0x10;
const OFF_SURF_GBL_DD: usize = 0x18;
const OFF_SURF_GBL_FP_VIDMEM: usize = 0x20;
const OFF_SURF_GBL_PITCH: usize = 0x28;
const OFF_SURF_GBL_USAGE_COUNT: usize = 0x30;
const SURF_GBL_MIN_SIZE: usize = 0x34;

// Verified Win64 byte offsets in `ACCESSRECTLIST` (`ddrawi.h`, retail 0x1800391cd..0x180039705).
const OFF_RECT_LIST_LINK: usize = 0x00;
const OFF_RECT_LIST_RECT: usize = 0x08;
const OFF_RECT_LIST_OWNER: usize = 0x18;
const OFF_RECT_LIST_SURF_DATA: usize = 0x20;
const OFF_RECT_LIST_FLAGS: usize = 0x28;
const RECT_LIST_SIZE: usize = 0x38;

// Verified Win64 byte offsets in `DDRAWI_DIRECTDRAW_LCL`.
const OFF_DD_LCL_GBL: usize = 0x08;
const OFF_DD_LCL_FLAGS: usize = 0x14;
const OFF_DD_LCL_DDCB: usize = 0x70;
const OFF_DD_LCL_HDD: usize = 0xa0;
const DD_LCL_MIN_SIZE_LOCK: usize = 0xa8;
const DD_LCL_MIN_SIZE_UNLOCK: usize = 0x78;

// Verified Win64 byte offsets in `DDRAWI_DIRECTDRAW_GBL`.
const OFF_DD_GBL_FLAGS: usize = 0x04;
const OFF_DD_GBL_NUM_HEAPS: usize = 1036; // vmiData@960 + dwNumHeaps@76
const OFF_DD_GBL_PVM_LIST: usize = 1040; // vmiData@960 + pvmList@80
const DD_GBL_VIDMEM_MIN_SIZE: usize = 1048;
const OFF_DD_GBL_SURFACE_LOCK_COUNT: usize = 0x468;
const OFF_DD_GBL_HDD: usize = 0x478;
const OFF_DD_GBL_WIN16_LOCK_CNT: usize = 0x4c4;
const DD_GBL_MIN_SIZE: usize = 0x4c8;

// Verified Win64 byte offsets in `DDHAL_CALLBACKS` (retail 0x180039145..0x1800397b1).
const OFF_DDCB_CB_SURF_LOCK: usize = 0x78;
const OFF_DDCB_CB_SURF_UNLOCK: usize = 0x80;
const OFF_DDCB_HAL_SURF_LOCK: usize = 0x160;
const OFF_DDCB_HAL_SURF_UNLOCK: usize = 0x168;
const OFF_DDCB_HEL_SURF_LOCK: usize = 0x248;
const OFF_DDCB_HEL_SURF_UNLOCK: usize = 0x250;
const OFF_DDCB_CB_EXEBUF_LOCK: usize = 0x2d8;
const OFF_DDCB_CB_EXEBUF_UNLOCK: usize = 0x2e0;
const OFF_DDCB_HAL_EXEBUF_LOCK: usize = 0x308;
const OFF_DDCB_HAL_EXEBUF_UNLOCK: usize = 0x310;
const OFF_DDCB_HEL_EXEBUF_LOCK: usize = 0x338;
const OFF_DDCB_HEL_EXEBUF_UNLOCK: usize = 0x340;
const DDCB_MIN_SIZE: usize = 0x348;

// ---------------------------------------------------------------------------
// Verified Win64 DDI structures (`ddrawi.h`, retail `ddraw.dll`)
// ---------------------------------------------------------------------------

/// Win64 `ACCESSRECTLIST` (56 bytes = `0x38`, verified against `<ddrawi.h>` and
/// retail `ddraw.dll` `0x1800391cd..0x180039208`, `0x1800394be..0x1800394d5`).
#[repr(C)]
#[derive(Clone, Copy)]
struct AccessRectList {
    lp_link: *mut u8,
    r_dest: RECT,
    lp_owner: *const u8,
    lp_surface_data: *mut c_void,
    dw_flags: u32,
    _pad0: u32,
    lp_heap_alias_info: *mut c_void,
}

const _: () = {
    assert!(size_of::<AccessRectList>() == RECT_LIST_SIZE);
    assert!(offset_of!(AccessRectList, lp_link) == OFF_RECT_LIST_LINK);
    assert!(offset_of!(AccessRectList, r_dest) == OFF_RECT_LIST_RECT);
    assert!(offset_of!(AccessRectList, lp_owner) == OFF_RECT_LIST_OWNER);
    assert!(offset_of!(AccessRectList, lp_surface_data) == OFF_RECT_LIST_SURF_DATA);
    assert!(offset_of!(AccessRectList, dw_flags) == OFF_RECT_LIST_FLAGS);
};

/// Win64 `DDHAL_LOCKDATA` (72 bytes = `0x48`, verified against `<ddrawi.h>` and
/// retail `ddraw.dll` `0x180039315..0x180039449`).
#[repr(C)]
#[derive(Clone, Copy)]
struct DdHalLockData {
    lp_dd: *mut c_void,
    lp_dd_surface: *mut c_void,
    b_has_rect: u32,
    r_area: [i32; 4],
    _pad0: u32,
    lp_surf_data: *mut c_void,
    dd_rval: HRESULT,
    _pad1: u32,
    lock_cb: usize,
    dw_flags: u32,
    _pad2: u32,
}

const _: () = {
    assert!(size_of::<DdHalLockData>() == 0x48);
    assert!(offset_of!(DdHalLockData, lp_dd) == 0x00);
    assert!(offset_of!(DdHalLockData, lp_dd_surface) == 0x08);
    assert!(offset_of!(DdHalLockData, b_has_rect) == 0x10);
    assert!(offset_of!(DdHalLockData, r_area) == 0x14);
    assert!(offset_of!(DdHalLockData, lp_surf_data) == 0x28);
    assert!(offset_of!(DdHalLockData, dd_rval) == 0x30);
    assert!(offset_of!(DdHalLockData, lock_cb) == 0x38);
    assert!(offset_of!(DdHalLockData, dw_flags) == 0x40);
};

/// Win64 `DDHAL_UNLOCKDATA` (32 bytes = `0x20`, verified against `<ddrawi.h>` and
/// retail `ddraw.dll` `0x1800397b6..0x1800397f6`).
#[repr(C)]
#[derive(Clone, Copy)]
struct DdHalUnlockData {
    lp_dd: *mut c_void,
    lp_dd_surface: *mut c_void,
    dd_rval: HRESULT,
    _pad0: u32,
    unlock_cb: usize,
}

const _: () = {
    assert!(size_of::<DdHalUnlockData>() == 0x20);
    assert!(offset_of!(DdHalUnlockData, lp_dd) == 0x00);
    assert!(offset_of!(DdHalUnlockData, lp_dd_surface) == 0x08);
    assert!(offset_of!(DdHalUnlockData, dd_rval) == 0x10);
    assert!(offset_of!(DdHalUnlockData, unlock_cb) == 0x18);
};

// ---------------------------------------------------------------------------
// Private ownership tables (runtime locks & runtime-owned ACCESSRECTLIST nodes)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct RuntimeLockEntry {
    rect: Option<RECT>,
    bits: usize,
    flags: u32,
}

static RUNTIME_LOCKS: OnceLock<Mutex<HashMap<u64, Vec<RuntimeLockEntry>>>> = OnceLock::new();

fn cleanup_retired_surface_locks(surface_id: u64) {
    if let Some(locks) = RUNTIME_LOCKS.get() {
        let mut tbl = locks.lock().unwrap_or_else(|e| e.into_inner());
        tbl.remove(&surface_id);
    }
}

fn runtime_locks() -> &'static Mutex<HashMap<u64, Vec<RuntimeLockEntry>>> {
    let locks = RUNTIME_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    register_surface_retire_hook(cleanup_retired_surface_locks);
    locks
}

struct OwnedRectNode {
    id: u64,
    surf_gbl: usize,
    in_flight: bool,
    retired: bool,
}

static NEXT_RECT_NODE_ID: AtomicU64 = AtomicU64::new(1);

fn owned_rect_nodes() -> &'static Mutex<HashMap<usize, OwnedRectNode>> {
    static NODES: OnceLock<Mutex<HashMap<usize, OwnedRectNode>>> = OnceLock::new();
    NODES.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn dealloc_rect_node(ptr: *mut u8) {
    let typed = ptr.cast::<AccessRectList>();
    std::ptr::drop_in_place(typed);
    dealloc(ptr, Layout::new::<AccessRectList>());
}

fn alloc_owned_rect_node(surf_gbl: *mut u8, node: AccessRectList) -> Option<(*mut u8, u64)> {
    let mut map = owned_rect_nodes()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if map.try_reserve(1).is_err() {
        return None;
    }
    let layout = Layout::new::<AccessRectList>();
    // SAFETY: `AccessRectList` is non-zero-sized (`size_of == 0x38`); null is checked.
    let raw_typed = unsafe { alloc(layout).cast::<AccessRectList>() };
    if raw_typed.is_null() {
        return None;
    }
    unsafe {
        raw_typed.write(node);
    }
    let raw = raw_typed.cast::<u8>();
    let id = NEXT_RECT_NODE_ID.fetch_add(1, Ordering::Relaxed);
    map.insert(
        raw as usize,
        OwnedRectNode {
            id,
            surf_gbl: surf_gbl as usize,
            in_flight: true,
            retired: false,
        },
    );
    Some((raw, id))
}

unsafe fn retire_owned_rect_node(ptr: *mut u8, surf_gbl: *mut u8) {
    if ptr.is_null() {
        return;
    }
    let free_now = {
        let mut map = owned_rect_nodes()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match map.get_mut(&(ptr as usize)) {
            Some(entry) if entry.surf_gbl == surf_gbl as usize => {
                if entry.in_flight {
                    // `ddrawi_internal_lock` is currently executing a guest callback
                    // with this node. Mark retired so the outer lock reclaims it once
                    // the callback returns without use-after-free.
                    entry.retired = true;
                    false
                } else {
                    map.remove(&(ptr as usize));
                    true
                }
            }
            _ => false,
        }
    };
    if free_now {
        dealloc_rect_node(ptr);
    }
}

/// Complete an in-flight runtime-owned `ACCESSRECTLIST` node after a successful
/// DDHAL/DDHEL Lock callback. Returns `true` if the node remained live and was
/// updated; returns `false` if a re-entrant `InternalUnlock` already unlinked
/// and retired it during the callback (in which case it is freed outside locks).
unsafe fn finish_owned_rect_node(
    ptr: *mut u8,
    node_id: u64,
    surf_data: *mut c_void,
    set_no_win16_flag: bool,
) -> bool {
    if ptr.is_null() {
        return false;
    }
    let mut free_now = false;
    let still_live = {
        let mut map = owned_rect_nodes()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match map.get_mut(&(ptr as usize)) {
            Some(entry) if entry.id == node_id => {
                if entry.retired {
                    map.remove(&(ptr as usize));
                    free_now = true;
                    false
                } else {
                    wr(ptr, OFF_RECT_LIST_SURF_DATA, surf_data);
                    if set_no_win16_flag {
                        let rf =
                            rd::<u32>(ptr, OFF_RECT_LIST_FLAGS) | ACCESSRECT_NOTHOLDINGWIN16LOCK;
                        wr(ptr, OFF_RECT_LIST_FLAGS, rf);
                    }
                    entry.in_flight = false;
                    true
                }
            }
            _ => false,
        }
    };
    if free_now {
        dealloc_rect_node(ptr);
    }
    still_live
}

// ---------------------------------------------------------------------------
// Unaligned guest memory & validation helpers
// ---------------------------------------------------------------------------

#[inline]
unsafe fn rd<T: Copy>(base: *const u8, off: usize) -> T {
    read_unaligned(base.add(off).cast::<T>())
}

#[inline]
unsafe fn wr<T>(base: *mut u8, off: usize, val: T) {
    write_unaligned(base.add(off).cast::<T>(), val);
}

#[inline]
fn accessible(ptr: *const u8, len: usize, write: bool) -> bool {
    !ptr.is_null() && guest_io_accessible(ptr as usize, len, write)
}

#[inline]
fn rects_equal(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

#[inline]
fn rects_intersect(a: RECT, b: RECT) -> bool {
    if a.left >= a.right || a.top >= a.bottom || b.left >= b.right || b.top >= b.bottom {
        return false;
    }
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

unsafe fn ddrawi_surface_int_has_mipmap(ptr: *mut c_void) -> bool {
    let surf_int = ptr.cast::<u8>();
    if !accessible(surf_int, SURF_INT_MIN_SIZE, false) {
        return false;
    }
    let surf_lcl = rd::<*const u8>(surf_int, OFF_SURF_INT_LCL);
    if !accessible(surf_lcl, SURF_LCL_MIN_SIZE, false) {
        return false;
    }
    (rd::<u32>(surf_lcl, OFF_SURF_LCL_CAPS) & DDSCAPS_MIPMAP) != 0
}

#[inline]
unsafe fn select_ddhal_lock_cbs(ddcb: *const u8, use_hel: bool, is_exebuf: bool) -> (usize, usize) {
    if use_hel {
        let cb = if is_exebuf {
            rd::<usize>(ddcb, OFF_DDCB_HEL_EXEBUF_LOCK)
        } else {
            rd::<usize>(ddcb, OFF_DDCB_HEL_SURF_LOCK)
        };
        (cb, cb)
    } else if is_exebuf {
        (
            rd::<usize>(ddcb, OFF_DDCB_HAL_EXEBUF_LOCK),
            rd::<usize>(ddcb, OFF_DDCB_CB_EXEBUF_LOCK),
        )
    } else {
        (
            rd::<usize>(ddcb, OFF_DDCB_HAL_SURF_LOCK),
            rd::<usize>(ddcb, OFF_DDCB_CB_SURF_LOCK),
        )
    }
}

#[inline]
unsafe fn select_ddhal_unlock_cbs(
    ddcb: *const u8,
    use_hel: bool,
    is_exebuf: bool,
) -> (usize, usize) {
    if use_hel {
        let cb = if is_exebuf {
            rd::<usize>(ddcb, OFF_DDCB_HEL_EXEBUF_UNLOCK)
        } else {
            rd::<usize>(ddcb, OFF_DDCB_HEL_SURF_UNLOCK)
        };
        (cb, cb)
    } else if is_exebuf {
        (
            rd::<usize>(ddcb, OFF_DDCB_HAL_EXEBUF_UNLOCK),
            rd::<usize>(ddcb, OFF_DDCB_CB_EXEBUF_UNLOCK),
        )
    } else {
        (
            rd::<usize>(ddcb, OFF_DDCB_HAL_SURF_UNLOCK),
            rd::<usize>(ddcb, OFF_DDCB_CB_SURF_UNLOCK),
        )
    }
}

enum UnlinkResult {
    Unlinked,
    NotPresent,
    Blocked,
}

unsafe fn unlink_owned_rect(surf_gbl: *mut u8, target: *mut u8) -> UnlinkResult {
    if target.is_null() {
        return UnlinkResult::NotPresent;
    }
    if !accessible(surf_gbl, SURF_GBL_MIN_SIZE, true) {
        return UnlinkResult::Blocked;
    }
    let mut prev: *mut u8 = null_mut();
    let mut cur = rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST);
    let mut visited = HashSet::new();
    while !cur.is_null() && visited.len() < MAX_LIST_STEPS {
        if !visited.insert(cur as usize) || !accessible(cur, RECT_LIST_SIZE, false) {
            return UnlinkResult::Blocked;
        }
        let next = rd::<*mut u8>(cur, OFF_RECT_LIST_LINK);
        if cur == target {
            if prev.is_null() {
                wr(surf_gbl, OFF_SURF_GBL_RECT_LIST, next);
                return UnlinkResult::Unlinked;
            } else if accessible(prev, RECT_LIST_SIZE, true) {
                wr(prev, OFF_RECT_LIST_LINK, next);
                return UnlinkResult::Unlinked;
            } else {
                return UnlinkResult::Blocked;
            }
        }
        prev = cur;
        cur = next;
    }
    if cur.is_null() {
        UnlinkResult::NotPresent
    } else {
        UnlinkResult::Blocked
    }
}

unsafe fn rollback_ddrawi_lock(
    surf_gbl: *mut u8,
    dd_gbl: *mut u8,
    owned_node: *mut u8,
    owned_node_id: u64,
) {
    let already_retired = if !owned_node.is_null() {
        let was_retired = {
            let mut map = owned_rect_nodes()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match map.get(&(owned_node as usize)) {
                Some(entry) if entry.id == owned_node_id && entry.retired => {
                    map.remove(&(owned_node as usize));
                    true
                }
                _ => false,
            }
        };
        if was_retired {
            dealloc_rect_node(owned_node);
            true
        } else {
            let unlink_res = unlink_owned_rect(surf_gbl, owned_node);
            let (free_now, retired_now) = {
                let mut map = owned_rect_nodes()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match map.get_mut(&(owned_node as usize)) {
                    Some(entry) if entry.id == owned_node_id => {
                        let retired = entry.retired;
                        if retired
                            || matches!(
                                unlink_res,
                                UnlinkResult::Unlinked | UnlinkResult::NotPresent
                            )
                        {
                            map.remove(&(owned_node as usize));
                            (true, retired)
                        } else {
                            // Could not verify unlink from guest list; leave tracked
                            // and non-in-flight so a future unlock can reclaim safely.
                            entry.in_flight = false;
                            (false, false)
                        }
                    }
                    _ => (false, false),
                }
            };
            if free_now {
                dealloc_rect_node(owned_node);
            }
            retired_now
        }
    } else {
        false
    };

    if !already_retired && accessible(surf_gbl, SURF_GBL_MIN_SIZE, true) {
        let usage = rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT).saturating_sub(1);
        wr(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, usage);
        let gflags = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS);
        if (gflags & DDRAWISURFGBL_SYSMEMREQUESTED) == 0
            && accessible(dd_gbl, DD_GBL_MIN_SIZE, true)
        {
            let lock_cnt = rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT).saturating_sub(1);
            wr(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT, lock_cnt);
        }
    }
}

// ---------------------------------------------------------------------------
// Export 1: GetNextMipMap (<ddrawi.h>, retail FindAttachedMipMap 0x180056b24)
// ---------------------------------------------------------------------------

/// `LPDIRECTDRAWSURFACE WINAPI GetNextMipMap(LPDIRECTDRAWSURFACE lpLevel)`
pub unsafe extern "win64" fn GetNextMipMap(lp_level: *mut c_void) -> *mut c_void {
    if lp_level.is_null() {
        return null_mut();
    }

    // Path A: Privately registered live ComObj<DDrawSurface> pinned via non-resurrecting ref.
    match lookup_live_surface(lp_level) {
        LiveSurfaceLookup::Live(surf) => {
            let attached = surf
                .as_ref()
                .inner
                .attached
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let mut found = null_mut();
            for p in attached {
                if p.is_null() || p == lp_level {
                    continue;
                }
                match lookup_live_surface(p) {
                    LiveSurfaceLookup::Live(child) => {
                        let caps = child
                            .as_ref()
                            .inner
                            .desc
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .dds_caps
                            .caps;
                        drop(child);
                        if (caps & DDSCAPS_MIPMAP) != 0 {
                            found = p;
                            break;
                        }
                    }
                    LiveSurfaceLookup::ForgedOrRetired => continue,
                    LiveSurfaceLookup::NotRuntime => {
                        if ddrawi_surface_int_has_mipmap(p) {
                            found = p;
                            break;
                        }
                    }
                }
            }
            drop(surf);
            return found;
        }
        LiveSurfaceLookup::ForgedOrRetired => return null_mut(),
        LiveSurfaceLookup::NotRuntime => {}
    }

    // Path B: Guest DDRAWI_DDRAWSURFACE_INT -> lpLcl -> lpAttachList (retail 0x180056b24).
    let surf_int = lp_level.cast::<u8>();
    if !accessible(surf_int, SURF_INT_MIN_SIZE, false) {
        return null_mut();
    }
    let surf_lcl = rd::<*const u8>(surf_int, OFF_SURF_INT_LCL);
    if !accessible(surf_lcl, SURF_LCL_MIN_SIZE, false) {
        return null_mut();
    }
    let mut al = rd::<*const u8>(surf_lcl, OFF_SURF_LCL_ATTACH_LIST);
    let mut visited = HashSet::new();
    while !al.is_null() && visited.len() < MAX_LIST_STEPS {
        if !visited.insert(al as usize) || !accessible(al, ATTACHLIST_SIZE, false) {
            break;
        }
        let attached_int = rd::<*mut c_void>(al, OFF_ATTACHLIST_IATTACHED);
        if !attached_int.is_null() && attached_int != lp_level {
            match lookup_live_surface(attached_int) {
                LiveSurfaceLookup::Live(child) => {
                    let caps = child
                        .as_ref()
                        .inner
                        .desc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .dds_caps
                        .caps;
                    drop(child);
                    if (caps & DDSCAPS_MIPMAP) != 0 {
                        return attached_int;
                    }
                }
                LiveSurfaceLookup::ForgedOrRetired => {}
                LiveSurfaceLookup::NotRuntime => {
                    if ddrawi_surface_int_has_mipmap(attached_int) {
                        return attached_int;
                    }
                }
            }
        }
        al = rd::<*const u8>(al, OFF_ATTACHLIST_LINK);
    }
    null_mut()
}

// ---------------------------------------------------------------------------
// Export 2: InternalLock (retail 0x180038ed0 + runtime ComObj<DDrawSurface>)
// ---------------------------------------------------------------------------

unsafe fn runtime_internal_lock(
    surf_id: u64,
    surf: &ComObj<DDrawSurface>,
    lp_bits: *mut *mut c_void,
    lp_rect: *const RECT,
    dw_flags: u32,
) -> HRESULT {
    let req_rect = if !lp_rect.is_null() {
        Some(read_unaligned(lp_rect))
    } else {
        None
    };

    // Strict lock hierarchy: runtime_locks -> surf.inner.desc -> surf.inner.pixels.
    let bits_ptr = {
        let mut tbl = runtime_locks().lock().unwrap_or_else(|e| e.into_inner());
        let existing = tbl.get(&surf_id);
        if let Some(list) = existing {
            if list.len() >= MAX_LIST_STEPS {
                return DDERR_OUTOFMEMORY;
            }
            if list.iter().any(|e| e.rect.is_none()) {
                return DDERR_SURFACEBUSY;
            }
            match req_rect {
                None => {
                    if !list.is_empty() {
                        return DDERR_SURFACEBUSY;
                    }
                }
                Some(r) => {
                    if list
                        .iter()
                        .any(|e| e.rect.is_some_and(|er| rects_intersect(er, r)))
                    {
                        return DDERR_SURFACEBUSY;
                    }
                }
            }
        }

        let desc = *surf.inner.desc.lock().unwrap_or_else(|e| e.into_inner());
        let mut pixels = surf.inner.pixels.lock().unwrap_or_else(|e| e.into_inner());
        let buf_len = pixels.len();
        if buf_len == 0 {
            return DDERR_SURFACELOST;
        }
        let base_ptr = pixels.as_mut_ptr();

        let locked_ptr = match req_rect {
            None => base_ptr,
            Some(r) => {
                if r.left < 0
                    || r.top < 0
                    || r.left >= r.right
                    || r.top >= r.bottom
                    || (r.right as u32) > desc.width
                    || (r.bottom as u32) > desc.height
                {
                    return DDERR_INVALIDRECT;
                }
                let bpp = ((desc.pixel_format.rgb_bit_count + 7) / 8).clamp(1, 16) as usize;
                let pitch = if (desc.flags & DDSD_LINEARSIZE) == 0 && desc.pitch_or_linear_size > 0
                {
                    desc.pitch_or_linear_size as usize
                } else {
                    (desc.width as usize).saturating_mul(bpp)
                };
                let Some(left_bytes) = (r.left as usize).checked_mul(bpp) else {
                    return DDERR_INVALIDRECT;
                };
                let Some(right_bytes) = (r.right as usize).checked_mul(bpp) else {
                    return DDERR_INVALIDRECT;
                };
                let Some(start_off) = (r.top as usize)
                    .checked_mul(pitch)
                    .and_then(|o| o.checked_add(left_bytes))
                else {
                    return DDERR_INVALIDRECT;
                };
                let Some(end_off) = (r.bottom as usize - 1)
                    .checked_mul(pitch)
                    .and_then(|o| o.checked_add(right_bytes))
                else {
                    return DDERR_INVALIDRECT;
                };
                if end_off > buf_len || start_off >= buf_len {
                    return DDERR_INVALIDRECT;
                }
                base_ptr.add(start_off)
            }
        };

        if !tbl.contains_key(&surf_id) && tbl.try_reserve(1).is_err() {
            return DDERR_OUTOFMEMORY;
        }
        let entries = tbl.entry(surf_id).or_default();
        if entries.try_reserve(1).is_err() {
            if entries.is_empty() {
                tbl.remove(&surf_id);
            }
            return DDERR_OUTOFMEMORY;
        }
        entries.push(RuntimeLockEntry {
            rect: req_rect,
            bits: locked_ptr as usize,
            flags: dw_flags,
        });
        locked_ptr
    };

    write_unaligned(lp_bits, bits_ptr.cast());
    DD_OK
}

unsafe fn ddrawi_internal_lock(
    lp_surf_lcl: *mut c_void,
    lp_bits: *mut *mut c_void,
    lp_rect: *const RECT,
    dw_flags: u32,
) -> HRESULT {
    let surf_lcl = lp_surf_lcl.cast::<u8>();
    if !accessible(surf_lcl, SURF_LCL_MIN_SIZE, false) {
        return DDERR_INVALIDPARAMS;
    }

    let surf_more = rd::<*const u8>(surf_lcl, OFF_SURF_LCL_MORE);
    let surf_gbl = rd::<*mut u8>(surf_lcl, OFF_SURF_LCL_GBL);
    if !accessible(surf_more, SURF_MORE_MIN_SIZE_LOCK, false)
        || !accessible(surf_gbl, SURF_GBL_MIN_SIZE, true)
    {
        return DDERR_INVALIDPARAMS;
    }

    let dd_lcl = rd::<*const u8>(surf_more, OFF_SURF_MORE_DD_LCL);
    if !accessible(dd_lcl, DD_LCL_MIN_SIZE_LOCK, false) {
        return DDERR_INVALIDPARAMS;
    }
    let dd_gbl = rd::<*mut u8>(dd_lcl, OFF_DD_LCL_GBL);
    if !accessible(dd_gbl, DD_GBL_MIN_SIZE, true) {
        return DDERR_INVALIDPARAMS;
    }

    let lcl_flags = rd::<u32>(surf_lcl, OFF_SURF_LCL_FLAGS);
    let dds_caps = rd::<u32>(surf_lcl, OFF_SURF_LCL_CAPS);
    let gbl_flags = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS);

    // Retail 0x18003907c..0x1800390b4: Win16 lock requirement from dwFlags bits 0x40 / 0x80.
    let win16_cond = ((dw_flags & DDILOCK_SURFACE_WIN16) != 0
        && (gbl_flags & DDRAWISURFGBL_SYSMEMREQUESTED) == 0)
        || ((dw_flags & DDILOCK_VIDMEM_WIN16) != 0 && (dds_caps & DDSCAPS_VIDEOMEMORY) != 0);
    let need_win16_lock =
        win16_cond && (rd::<u32>(dd_gbl, OFF_DD_GBL_FLAGS) & DDRAWI_DISPLAYDRV) != 0;

    // Retail 0x1800390c0..0x1800390d7: lost surface check when bit 8 (0x100) is set.
    if (dw_flags & DDILOCK_CHECK_LOST) != 0 && (lcl_flags & DDRAWISURF_INVALID) != 0 {
        return DDERR_SURFACELOST;
    }

    let req_rect = if !lp_rect.is_null() {
        Some(read_unaligned(lp_rect))
    } else {
        None
    };

    // Retail 0x1800390dc..0x1800391a5: single-lock / sub-rect overlap enforcement.
    let dd_lcl_flags = rd::<u32>(dd_lcl, OFF_DD_LCL_FLAGS);
    let surf_caps2 = rd::<u32>(surf_more, OFF_SURF_MORE_CAPS2);
    let allow_multilock = (dd_lcl_flags & DDRAWILCL_MULTILOCK_ALLOW) != 0
        && (surf_caps2 & SURFMORE_CAPS2_MULTILOCK) != 0;

    let usage = rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT);
    if usage == u32::MAX {
        return DDERR_SURFACEBUSY;
    }
    if !allow_multilock {
        let rect_list = rd::<*const u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST);
        match req_rect {
            Some(r) => {
                if rect_list.is_null() {
                    if usage > 0 {
                        return DDERR_SURFACEBUSY;
                    }
                } else {
                    let mut cur = rect_list;
                    let mut visited = HashSet::new();
                    while !cur.is_null() && visited.len() < MAX_LIST_STEPS {
                        if !visited.insert(cur as usize) {
                            return DDERR_INVALIDPARAMS;
                        }
                        if !accessible(cur, RECT_LIST_SIZE, false) {
                            return DDERR_INVALIDPARAMS;
                        }
                        let existing = rd::<RECT>(cur, OFF_RECT_LIST_RECT);
                        if rects_intersect(existing, r) {
                            return DDERR_SURFACEBUSY;
                        }
                        cur = rd::<*const u8>(cur, OFF_RECT_LIST_LINK);
                    }
                    if !cur.is_null() {
                        return DDERR_INVALIDPARAMS;
                    }
                }
            }
            None => {
                if usage > 0 || !rect_list.is_null() {
                    return DDERR_SURFACEBUSY;
                }
            }
        }
    }

    // Validate callback table & callback pointer before mutating hDD, counts, or lpRectList.
    let ddcb = rd::<*const u8>(dd_lcl, OFF_DD_LCL_DDCB);
    if !accessible(ddcb, DDCB_MIN_SIZE, false) {
        return DDERR_INVALIDPARAMS;
    }
    let use_hel = (dds_caps & DDSCAPS_SYSTEMMEMORY) != 0 || (lcl_flags & DDRAWISURF_HELCB) != 0;
    let is_exebuf = (dds_caps & DDSCAPS_EXECUTEBUFFER) != 0;
    let (invoke_fn, data_cb) = select_ddhal_lock_cbs(ddcb, use_hel, is_exebuf);
    if data_cb != 0 && invoke_fn != 0 && !valid_callback(invoke_fn) {
        return DDERR_INVALIDPARAMS;
    }

    // Retail 0x1800391cd..0x180039208: fallibly allocate & prepend private ACCESSRECTLIST.
    let (owned_node, owned_node_id) = if !allow_multilock {
        if let Some(r) = req_rect {
            let old_head = rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST);
            let Some((node_ptr, node_id)) = alloc_owned_rect_node(
                surf_gbl,
                AccessRectList {
                    lp_link: old_head,
                    r_dest: r,
                    lp_owner: dd_lcl,
                    lp_surface_data: null_mut(),
                    dw_flags: 0,
                    _pad0: 0,
                    lp_heap_alias_info: null_mut(),
                },
            ) else {
                return DDERR_OUTOFMEMORY;
            };
            wr(surf_gbl, OFF_SURF_GBL_RECT_LIST, node_ptr);
            (node_ptr, node_id)
        } else {
            (null_mut(), 0)
        }
    } else {
        (null_mut(), 0)
    };

    // Retail 0x180038f49..0x180038f50: mirror lpDD_lcl->hDD into lpDD_gbl->hDD.
    let hdd = rd::<usize>(dd_lcl, OFF_DD_LCL_HDD);
    wr(dd_gbl, OFF_DD_GBL_HDD, hdd);

    // Retail 0x1800390ff..0x180039109: increment surface & device lock counts before callback.
    let new_usage = usage + 1;
    wr(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, new_usage);
    if (gbl_flags & DDRAWISURFGBL_SYSMEMREQUESTED) == 0 {
        let new_lock_cnt = rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT).saturating_add(1);
        wr(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT, new_lock_cnt);
    }

    let (b_has_rect, r_area) = match req_rect {
        Some(r) => (1u32, [r.left, r.top, r.right, r.bottom]),
        None => (0u32, [0i32; 4]),
    };
    let mut lock_data = DdHalLockData {
        lp_dd: dd_gbl.cast(),
        lp_dd_surface: lp_surf_lcl,
        b_has_rect,
        r_area,
        _pad0: 0,
        lp_surf_data: null_mut(),
        dd_rval: DD_OK,
        _pad1: 0,
        lock_cb: data_cb,
        dw_flags: dw_flags & DDLOCK_DRIVER_MASK,
        _pad2: 0,
    };

    // Retail 0x180039360..0x1800393af: invoke validated callback with zero internal locks held,
    // retrying on DDERR_WASSTILLDRAWING when DDLOCK_WAIT is set (bounded, re-validated).
    let mut handled = 0u32;
    if data_cb != 0 && invoke_fn != 0 {
        for attempt in 0..MAX_WAIT_RETRIES {
            if attempt > 0 && !valid_callback(invoke_fn) {
                handled = 0;
                break;
            }
            handled = crate::call_guest8(
                invoke_fn,
                (&mut lock_data as *mut DdHalLockData) as usize as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as u32;
            if handled == DDHAL_DRIVER_HANDLED
                && lock_data.dd_rval == DDERR_WASSTILLDRAWING
                && (dw_flags & DDLOCK_WAIT) != 0
            {
                continue;
            }
            break;
        }
    }

    if handled != DDHAL_DRIVER_HANDLED {
        if accessible(lp_bits.cast::<u8>(), size_of::<*mut c_void>(), true) {
            write_unaligned(lp_bits, INVALID_LOCK_BITS_SENTINEL as *mut c_void);
        }
        rollback_ddrawi_lock(surf_gbl, dd_gbl, owned_node, owned_node_id);
        return DDERR_SURFACEBUSY;
    }

    // Retail 0x18003941e..0x180039450: handle DD_OK, 0xFFBADBAD sentinel with flag 0x400, and write *lpBits.
    if lock_data.dd_rval == DD_OK {
        if lock_data.lp_surf_data as usize == BADBAD_LOCK_BITS_SENTINEL
            && (dw_flags & DDILOCK_CHECK_BADBAD) != 0
        {
            lock_data.dd_rval = DDERR_CANTLOCKSURFACE;
        }
        if !accessible(lp_bits.cast::<u8>(), size_of::<*mut c_void>(), true) {
            rollback_ddrawi_lock(surf_gbl, dd_gbl, owned_node, owned_node_id);
            return DDERR_INVALIDPARAMS;
        }
        write_unaligned(lp_bits, lock_data.lp_surf_data);
    }

    if lock_data.dd_rval != DD_OK {
        rollback_ddrawi_lock(surf_gbl, dd_gbl, owned_node, owned_node_id);
        return lock_data.dd_rval;
    }

    // Retail 0x1800394b6..0x1800394fd: save lpSurfaceData on rect node and update Win16 lock state.
    let no_syslock = (dw_flags & DDLOCK_NOSYSLOCK) != 0;
    if !owned_node.is_null() {
        let node_live = finish_owned_rect_node(
            owned_node,
            owned_node_id,
            lock_data.lp_surf_data,
            need_win16_lock && no_syslock,
        );
        if node_live
            && need_win16_lock
            && !no_syslock
            && accessible(dd_gbl, DD_GBL_MIN_SIZE, true)
        {
            let w16 = rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT).saturating_add(1);
            wr(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT, w16);
        }
    } else if need_win16_lock {
        if no_syslock {
            if accessible(surf_gbl, SURF_GBL_MIN_SIZE, true) {
                let gf = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS)
                    | DDRAWISURFGBL_LOCKNOTHOLDINGWIN16LOCK;
                wr(surf_gbl, OFF_SURF_GBL_FLAGS, gf);
            }
        } else if accessible(dd_gbl, DD_GBL_MIN_SIZE, true) {
            let w16 = rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT).saturating_add(1);
            wr(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT, w16);
        }
    }

    DD_OK
}

/// `HRESULT WINAPI InternalLock(LPDDRAWI_DDRAWSURFACE_LCL lpSurfLcl, LPVOID *lpBits, LPRECT lpRect, DWORD dwFlags)`
pub unsafe extern "win64" fn InternalLock(
    lp_surf_lcl: *mut c_void,
    lp_bits: *mut *mut c_void,
    lp_rect: *const RECT,
    dw_flags: u32,
) -> HRESULT {
    if lp_surf_lcl.is_null() || !accessible(lp_bits.cast::<u8>(), size_of::<*mut c_void>(), true) {
        return DDERR_INVALIDPARAMS;
    }
    if !lp_rect.is_null() && !accessible(lp_rect.cast::<u8>(), size_of::<RECT>(), false) {
        return DDERR_INVALIDPARAMS;
    }

    match lookup_live_surface(lp_surf_lcl) {
        LiveSurfaceLookup::Live(surf) => {
            let hr = runtime_internal_lock(surf.id(), surf.as_ref(), lp_bits, lp_rect, dw_flags);
            drop(surf);
            hr
        }
        LiveSurfaceLookup::ForgedOrRetired => DDERR_INVALIDPARAMS,
        LiveSurfaceLookup::NotRuntime => ddrawi_internal_lock(lp_surf_lcl, lp_bits, lp_rect, dw_flags),
    }
}

// ---------------------------------------------------------------------------
// Export 3: InternalUnlock (retail 0x180039574 + runtime ComObj<DDrawSurface>)
// ---------------------------------------------------------------------------

unsafe fn runtime_internal_unlock(
    surf_id: u64,
    surf: &ComObj<DDrawSurface>,
    lp_surface_data: *mut c_void,
    lp_rect: *const RECT,
) -> HRESULT {
    let want_rect = if !lp_rect.is_null() {
        Some(read_unaligned(lp_rect))
    } else {
        None
    };

    let was_readonly = {
        let mut tbl = runtime_locks().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entries) = tbl.get_mut(&surf_id) else {
            return DDERR_NOTLOCKED;
        };
        if entries.is_empty() {
            tbl.remove(&surf_id);
            return DDERR_NOTLOCKED;
        }

        let remove_idx = if entries.len() == 1 && entries[0].rect.is_none() {
            if want_rect.is_some() {
                return DDERR_INVALIDRECT;
            }
            if !lp_surface_data.is_null() && entries[0].bits != lp_surface_data as usize {
                return DDERR_NOTLOCKED;
            }
            0
        } else if want_rect.is_none() && lp_surface_data.is_null() {
            if entries.len() > 1 {
                return DDERR_INVALIDRECT;
            }
            0
        } else if let Some(wr_rect) = want_rect {
            let Some(pos) = entries
                .iter()
                .position(|e| e.rect.is_some_and(|er| rects_equal(er, wr_rect)))
            else {
                return DDERR_NOTLOCKED;
            };
            pos
        } else {
            let target = lp_surface_data as usize;
            let Some(pos) = entries.iter().position(|e| e.bits == target) else {
                return DDERR_NOTLOCKED;
            };
            pos
        };

        let removed = entries.remove(remove_idx);
        if entries.is_empty() {
            tbl.remove(&surf_id);
        }
        (removed.flags & DDLOCK_READONLY) != 0
    };

    if !was_readonly {
        surf.inner.uniqueness.fetch_add(1, Ordering::AcqRel);
    }
    DD_OK
}

unsafe fn ddrawi_internal_unlock(
    lp_surf_lcl: *mut c_void,
    lp_surface_data: *mut c_void,
    lp_rect: *const RECT,
    dw_flags: u32,
) -> HRESULT {
    let surf_lcl = lp_surf_lcl.cast::<u8>();
    if !accessible(surf_lcl, SURF_LCL_MIN_SIZE, false) {
        return DDERR_INVALIDPARAMS;
    }

    let surf_more = rd::<*const u8>(surf_lcl, OFF_SURF_LCL_MORE);
    let surf_gbl = rd::<*mut u8>(surf_lcl, OFF_SURF_LCL_GBL);
    if !accessible(surf_more, SURF_MORE_MIN_SIZE_UNLOCK, false)
        || !accessible(surf_gbl, SURF_GBL_MIN_SIZE, true)
    {
        return DDERR_INVALIDPARAMS;
    }

    let dd_lcl = rd::<*const u8>(surf_more, OFF_SURF_MORE_DD_LCL);
    if !accessible(dd_lcl, DD_LCL_MIN_SIZE_UNLOCK, false) {
        return DDERR_INVALIDPARAMS;
    }
    let dd_gbl = rd::<*mut u8>(dd_lcl, OFF_DD_LCL_GBL);
    if !accessible(dd_gbl, DD_GBL_MIN_SIZE, true) {
        return DDERR_INVALIDPARAMS;
    }

    // Retail 0x1800395b3..0x1800395be: unlocking with dwUsageCount == 0 fails.
    let usage = rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT);
    if usage == 0 {
        return DDERR_NOTLOCKED;
    }

    // Validate callback table & callback pointer before mutating lpRectList or lock counts.
    let lcl_flags = rd::<u32>(surf_lcl, OFF_SURF_LCL_FLAGS);
    let dds_caps = rd::<u32>(surf_lcl, OFF_SURF_LCL_CAPS);
    let ddcb = rd::<*const u8>(dd_lcl, OFF_DD_LCL_DDCB);
    let (invoke_fn, data_cb) = if ddcb.is_null() {
        (0, 0)
    } else if accessible(ddcb, DDCB_MIN_SIZE, false) {
        let use_hel = (dds_caps & DDSCAPS_SYSTEMMEMORY) != 0 || (lcl_flags & DDRAWISURF_HELCB) != 0;
        let is_exebuf = (dds_caps & DDSCAPS_EXECUTEBUFFER) != 0;
        select_ddhal_unlock_cbs(ddcb, use_hel, is_exebuf)
    } else {
        return DDERR_INVALIDPARAMS;
    };
    if data_cb != 0 && invoke_fn != 0 && !valid_callback(invoke_fn) {
        return DDERR_INVALIDPARAMS;
    }

    // Retail 0x180039636..0x180039723: unlink matching ACCESSRECTLIST or clear lock bits 0x70.
    let rect_list = rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST);
    let (held_win16, unlinked_node) = if !rect_list.is_null() {
        if lp_rect.is_null() && lp_surface_data.is_null() {
            if !accessible(rect_list, RECT_LIST_SIZE, false) {
                return DDERR_INVALIDPARAMS;
            }
            let next = rd::<*mut u8>(rect_list, OFF_RECT_LIST_LINK);
            if !next.is_null() {
                return DDERR_INVALIDRECT;
            }
            let owner = rd::<*const u8>(rect_list, OFF_RECT_LIST_OWNER);
            if owner != dd_lcl {
                return DDERR_NOTLOCKED;
            }
            let rflags = rd::<u32>(rect_list, OFF_RECT_LIST_FLAGS);
            wr(surf_gbl, OFF_SURF_GBL_RECT_LIST, null_mut::<u8>());
            ((rflags & ACCESSRECT_NOTHOLDINGWIN16LOCK) == 0, rect_list)
        } else {
            let want_rect = if !lp_rect.is_null() {
                Some(read_unaligned(lp_rect))
            } else {
                None
            };
            let mut prev: *mut u8 = null_mut();
            let mut cur = rect_list;
            let mut visited = HashSet::new();
            let mut found: Option<(*mut u8, *mut u8, *mut u8, u32)> = None;
            while !cur.is_null() && visited.len() < MAX_LIST_STEPS {
                if !visited.insert(cur as usize) {
                    return DDERR_INVALIDPARAMS;
                }
                if !accessible(cur, RECT_LIST_SIZE, false) {
                    return DDERR_INVALIDPARAMS;
                }
                let next = rd::<*mut u8>(cur, OFF_RECT_LIST_LINK);
                let matched = match want_rect {
                    Some(wr_rect) => rects_equal(rd::<RECT>(cur, OFF_RECT_LIST_RECT), wr_rect),
                    None => rd::<*mut c_void>(cur, OFF_RECT_LIST_SURF_DATA) == lp_surface_data,
                };
                if matched {
                    let owner = rd::<*const u8>(cur, OFF_RECT_LIST_OWNER);
                    if owner != dd_lcl {
                        return DDERR_NOTLOCKED;
                    }
                    let rflags = rd::<u32>(cur, OFF_RECT_LIST_FLAGS);
                    found = Some((prev, cur, next, rflags));
                    break;
                }
                prev = cur;
                cur = next;
            }
            let Some((p, node, next, rflags)) = found else {
                return if !cur.is_null() {
                    DDERR_INVALIDPARAMS
                } else {
                    DDERR_NOTLOCKED
                };
            };
            if p.is_null() {
                wr(surf_gbl, OFF_SURF_GBL_RECT_LIST, next);
            } else {
                if !accessible(p, RECT_LIST_SIZE, true) {
                    return DDERR_INVALIDPARAMS;
                }
                wr(p, OFF_RECT_LIST_LINK, next);
            }
            ((rflags & ACCESSRECT_NOTHOLDINGWIN16LOCK) == 0, node)
        }
    } else {
        let gflags = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS);
        wr(
            surf_gbl,
            OFF_SURF_GBL_FLAGS,
            gflags & !DDRAWISURFGBL_LOCK_STATE_MASK,
        );
        (
            (gflags & DDRAWISURFGBL_LOCKNOTHOLDINGWIN16LOCK) == 0,
            null_mut(),
        )
    };

    // Reclaim unlinked node only if it was allocated by this runtime for this surface
    // (never free guest-owned nodes, and defer reclaim if an outer Lock callback is in-flight).
    retire_owned_rect_node(unlinked_node, surf_gbl);

    // Retail 0x180039741..0x180039752: decrement surface & device lock counts.
    wr(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, usage - 1);
    let gbl_flags = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS);
    if (gbl_flags & DDRAWISURFGBL_SYSMEMREQUESTED) == 0 {
        let lock_cnt = rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT).saturating_sub(1);
        wr(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT, lock_cnt);
    }

    let mut ddrval = DD_OK;
    if data_cb != 0 && invoke_fn != 0 {
        let mut unlock_data = DdHalUnlockData {
            lp_dd: dd_gbl.cast(),
            lp_dd_surface: lp_surf_lcl,
            dd_rval: DD_OK,
            _pad0: 0,
            unlock_cb: data_cb,
        };
        let handled = crate::call_guest8(
            invoke_fn,
            (&mut unlock_data as *mut DdHalUnlockData) as usize as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as u32;
        if handled == DDHAL_DRIVER_HANDLED {
            ddrval = unlock_data.dd_rval;
        }
    }

    // Retail 0x1800397fa..0x180039836 & 0x1800398f8..0x180039925: release Win16 lock count.
    let win16_cond = ((dw_flags & DDILOCK_SURFACE_WIN16) != 0
        && (gbl_flags & DDRAWISURFGBL_SYSMEMREQUESTED) == 0)
        || ((dw_flags & DDILOCK_VIDMEM_WIN16) != 0 && (dds_caps & DDSCAPS_VIDEOMEMORY) != 0);
    if win16_cond
        && held_win16
        && accessible(dd_gbl, DD_GBL_MIN_SIZE, true)
        && (rd::<u32>(dd_gbl, OFF_DD_GBL_FLAGS) & DDRAWI_DISPLAYDRV) != 0
    {
        let w16 = rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT);
        if w16 != 0 {
            wr(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT, w16 - 1);
        }
    }

    ddrval
}

/// `HRESULT WINAPI InternalUnlock(LPDDRAWI_DDRAWSURFACE_LCL lpSurfLcl, LPVOID lpSurfaceData, LPRECT lpRect, DWORD dwFlags)`
pub unsafe extern "win64" fn InternalUnlock(
    lp_surf_lcl: *mut c_void,
    lp_surface_data: *mut c_void,
    lp_rect: *const RECT,
    dw_flags: u32,
) -> HRESULT {
    if lp_surf_lcl.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    if !lp_rect.is_null() && !accessible(lp_rect.cast::<u8>(), size_of::<RECT>(), false) {
        return DDERR_INVALIDPARAMS;
    }

    match lookup_live_surface(lp_surf_lcl) {
        LiveSurfaceLookup::Live(surf) => {
            let hr = runtime_internal_unlock(surf.id(), surf.as_ref(), lp_surface_data, lp_rect);
            drop(surf);
            hr
        }
        LiveSurfaceLookup::ForgedOrRetired => DDERR_INVALIDPARAMS,
        LiveSurfaceLookup::NotRuntime => {
            ddrawi_internal_unlock(lp_surf_lcl, lp_surface_data, lp_rect, dw_flags)
        }
    }
}

// ---------------------------------------------------------------------------
// Export 4: LateAllocateSurfaceMem (<ddrawi.h>, <ddrawint.h>, retail AllocSurfaceMem)
// ---------------------------------------------------------------------------

unsafe fn runtime_late_alloc(
    surf_id: u64,
    surf: &ComObj<DDrawSurface>,
    dw_please_alloc_type: u32,
    dw_width_in_bytes_or_size: u32,
    dw_height: u32,
) -> HRESULT {
    let total = match dw_please_alloc_type {
        DDHAL_PLEASEALLOC_BLOCKSIZE => {
            if dw_height == 0 {
                return DDERR_INVALIDPARAMS;
            }
            let Some(bytes) = (dw_width_in_bytes_or_size as usize).checked_mul(dw_height as usize)
            else {
                return DDERR_OUTOFVIDEOMEMORY;
            };
            if bytes > MAX_SURFACE_ALLOC || dw_width_in_bytes_or_size > i32::MAX as u32 {
                return DDERR_OUTOFVIDEOMEMORY;
            }
            bytes
        }
        DDHAL_PLEASEALLOC_LINEARSIZE => {
            let bytes = dw_width_in_bytes_or_size as usize;
            if bytes > MAX_SURFACE_ALLOC || dw_width_in_bytes_or_size > i32::MAX as u32 {
                return DDERR_OUTOFVIDEOMEMORY;
            }
            bytes
        }
        DDHAL_PLEASEALLOC_USERMEM => {
            let bytes = dw_width_in_bytes_or_size as usize;
            if bytes > MAX_SURFACE_ALLOC || dw_width_in_bytes_or_size > i32::MAX as u32 {
                return DDERR_OUTOFMEMORY;
            }
            bytes
        }
        _ => return DDERR_INVALIDPARAMS,
    };

    // Fast busy check before allocating up to MAX_SURFACE_ALLOC outside all locks.
    {
        let tbl = runtime_locks().lock().unwrap_or_else(|e| e.into_inner());
        if tbl.get(&surf_id).is_some_and(|v| !v.is_empty()) {
            return DDERR_SURFACEBUSY;
        }
    }

    let mut new_buf = Vec::new();
    if new_buf.try_reserve_exact(total).is_err() {
        return if dw_please_alloc_type == DDHAL_PLEASEALLOC_USERMEM {
            DDERR_OUTOFMEMORY
        } else {
            DDERR_OUTOFVIDEOMEMORY
        };
    }
    new_buf.resize(total, 0);

    // Strict lock hierarchy: runtime_locks -> surf.inner.desc -> surf.inner.pixels.
    // Re-check busy under lock and swap old buffer out so deallocation happens outside locks.
    let old_buf = {
        let tbl = runtime_locks().lock().unwrap_or_else(|e| e.into_inner());
        if tbl.get(&surf_id).is_some_and(|v| !v.is_empty()) {
            drop(tbl);
            drop(new_buf);
            return DDERR_SURFACEBUSY;
        }
        let mut desc = surf.inner.desc.lock().unwrap_or_else(|e| e.into_inner());
        let mut pixels = surf.inner.pixels.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::mem::replace(&mut *pixels, new_buf);
        desc.pitch_or_linear_size = dw_width_in_bytes_or_size as i32;
        match dw_please_alloc_type {
            DDHAL_PLEASEALLOC_BLOCKSIZE => {
                desc.flags = (desc.flags & !DDSD_LINEARSIZE) | DDSD_PITCH;
                desc.height = dw_height;
                desc.dds_caps.caps =
                    (desc.dds_caps.caps & !DDSCAPS_SYSTEMMEMORY) | DDSCAPS_VIDEOMEMORY;
            }
            DDHAL_PLEASEALLOC_LINEARSIZE => {
                desc.flags = (desc.flags & !DDSD_PITCH) | DDSD_LINEARSIZE;
                desc.dds_caps.caps =
                    (desc.dds_caps.caps & !DDSCAPS_SYSTEMMEMORY) | DDSCAPS_VIDEOMEMORY;
            }
            DDHAL_PLEASEALLOC_USERMEM => {
                desc.flags = (desc.flags & !DDSD_PITCH) | DDSD_LINEARSIZE;
                desc.dds_caps.caps =
                    (desc.dds_caps.caps & !DDSCAPS_VIDEOMEMORY) | DDSCAPS_SYSTEMMEMORY;
            }
            _ => unreachable!(),
        }
        old
    };
    drop(old_buf);

    surf.inner.uniqueness.fetch_add(1, Ordering::AcqRel);
    DD_OK
}

unsafe fn ddrawi_late_alloc(
    lp_surface: *mut c_void,
    dw_please_alloc_type: u32,
    dw_width_in_bytes_or_size: u32,
    dw_height: u32,
) -> HRESULT {
    let surf_int = lp_surface.cast::<u8>();
    if !accessible(surf_int, SURF_INT_MIN_SIZE, false) {
        return DDERR_INVALIDPARAMS;
    }
    let surf_lcl = rd::<*mut u8>(surf_int, OFF_SURF_INT_LCL);
    if !accessible(surf_lcl, SURF_LCL_MIN_SIZE, true) {
        return DDERR_INVALIDPARAMS;
    }
    let surf_gbl = rd::<*mut u8>(surf_lcl, OFF_SURF_LCL_GBL);
    if !accessible(surf_gbl, SURF_GBL_MIN_SIZE, true) {
        return DDERR_INVALIDPARAMS;
    }

    if rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) > 0
        || !rd::<*const u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST).is_null()
    {
        return DDERR_SURFACEBUSY;
    }

    let cur_fp = rd::<usize>(surf_gbl, OFF_SURF_GBL_FP_VIDMEM);
    let gbl_flags = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS);
    let is_deferred_sentinel = cur_fp == 0
        || cur_fp == DDHAL_PLEASEALLOC_BLOCKSIZE as usize
        || cur_fp == DDHAL_PLEASEALLOC_LINEARSIZE as usize
        || cur_fp == DDHAL_PLEASEALLOC_USERMEM as usize;
    if !is_deferred_sentinel && (gbl_flags & DDRAWISURFGBL_MEMFREE) == 0 {
        return DDERR_INVALIDPARAMS;
    }

    if dw_please_alloc_type == DDHAL_PLEASEALLOC_USERMEM {
        let bytes = dw_width_in_bytes_or_size as usize;
        if bytes > MAX_SURFACE_ALLOC || dw_width_in_bytes_or_size > i32::MAX as u32 {
            return DDERR_OUTOFMEMORY;
        }
        let mem = LocalAlloc(LPTR, bytes);
        if mem.is_null() {
            return DDERR_OUTOFMEMORY;
        }
        wr(surf_gbl, OFF_SURF_GBL_VIDMEM_HEAP, null_mut::<c_void>());
        wr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM, mem as usize);
        wr(
            surf_gbl,
            OFF_SURF_GBL_PITCH,
            dw_width_in_bytes_or_size as i32,
        );
        let new_gflags = (gbl_flags & !(DDRAWISURFGBL_MEMFREE | DDRAWISURFGBL_LATEALLOCATELINEAR))
            | DDRAWISURFGBL_SYSMEMREQUESTED;
        wr(surf_gbl, OFF_SURF_GBL_FLAGS, new_gflags);
        let new_caps = (rd::<u32>(surf_lcl, OFF_SURF_LCL_CAPS)
            & !(DDSCAPS_VIDEOMEMORY | DDSCAPS_LOCALVIDMEM | DDSCAPS_NONLOCALVIDMEM))
            | DDSCAPS_SYSTEMMEMORY;
        wr(surf_lcl, OFF_SURF_LCL_CAPS, new_caps);
        return DD_OK;
    }

    let (alloc_w, alloc_h) = match dw_please_alloc_type {
        DDHAL_PLEASEALLOC_BLOCKSIZE => {
            if dw_height == 0 {
                return DDERR_INVALIDPARAMS;
            }
            if dw_width_in_bytes_or_size > i32::MAX as u32
                || dw_width_in_bytes_or_size.checked_mul(dw_height).is_none()
            {
                return DDERR_OUTOFVIDEOMEMORY;
            }
            (dw_width_in_bytes_or_size, dw_height)
        }
        DDHAL_PLEASEALLOC_LINEARSIZE => {
            if dw_width_in_bytes_or_size > i32::MAX as u32 {
                return DDERR_OUTOFVIDEOMEMORY;
            }
            (dw_width_in_bytes_or_size, 1)
        }
        _ => return DDERR_INVALIDPARAMS,
    };

    let dd_gbl = rd::<*const u8>(surf_gbl, OFF_SURF_GBL_DD);
    if !accessible(dd_gbl, DD_GBL_VIDMEM_MIN_SIZE, false) {
        return DDERR_OUTOFVIDEOMEMORY;
    }
    let num_heaps = (rd::<u32>(dd_gbl, OFF_DD_GBL_NUM_HEAPS) as usize).min(MAX_VIDMEM_HEAPS);
    let pvm_list = rd::<*const VidMem>(dd_gbl, OFF_DD_GBL_PVM_LIST);
    if num_heaps == 0 || pvm_list.is_null() {
        return DDERR_OUTOFVIDEOMEMORY;
    }
    let Some(list_bytes) = num_heaps.checked_mul(size_of::<VidMem>()) else {
        return DDERR_OUTOFVIDEOMEMORY;
    };
    if !accessible(pvm_list.cast::<u8>(), list_bytes, false) {
        return DDERR_OUTOFVIDEOMEMORY;
    }

    let surf_caps = rd::<u32>(surf_lcl, OFF_SURF_LCL_CAPS);
    for pass in 0..2 {
        for idx in 0..num_heaps {
            let vm = read_unaligned(pvm_list.add(idx));
            if (vm.flags & VIDMEM_ISDISABLED) != 0 || vm.lp_heap.is_null() {
                continue;
            }
            let disallow = if pass == 0 { vm.caps } else { vm.caps_alt };
            if (disallow & surf_caps) != 0 {
                continue;
            }
            let fp = VidMemAlloc(vm.lp_heap, alloc_w, alloc_h);
            if fp != 0 {
                wr(surf_gbl, OFF_SURF_GBL_VIDMEM_HEAP, vm.lp_heap);
                wr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM, fp);
                wr(
                    surf_gbl,
                    OFF_SURF_GBL_PITCH,
                    dw_width_in_bytes_or_size as i32,
                );
                let mut new_gflags =
                    gbl_flags & !(DDRAWISURFGBL_MEMFREE | DDRAWISURFGBL_SYSMEMREQUESTED);
                if dw_please_alloc_type == DDHAL_PLEASEALLOC_LINEARSIZE {
                    new_gflags |= DDRAWISURFGBL_LATEALLOCATELINEAR;
                } else {
                    new_gflags &= !DDRAWISURFGBL_LATEALLOCATELINEAR;
                }
                wr(surf_gbl, OFF_SURF_GBL_FLAGS, new_gflags);

                // Retail AllocSurfaceMem 0x180039b4a..0x180039b5e: promote VIDEOMEMORY -> LOCALVIDMEM.
                let mut new_caps =
                    (surf_caps & !DDSCAPS_SYSTEMMEMORY) | DDSCAPS_VIDEOMEMORY;
                if (new_caps & (DDSCAPS_LOCALVIDMEM | DDSCAPS_NONLOCALVIDMEM)) == 0 {
                    new_caps |= DDSCAPS_LOCALVIDMEM;
                }
                wr(surf_lcl, OFF_SURF_LCL_CAPS, new_caps);
                return DD_OK;
            }
        }
    }

    DDERR_OUTOFVIDEOMEMORY
}

/// `HRESULT WINAPI LateAllocateSurfaceMem(LPDIRECTDRAWSURFACE lpSurface, DWORD dwPleaseAllocType, DWORD dwWidthInBytesOrSize, DWORD dwHeight)`
pub unsafe extern "win64" fn LateAllocateSurfaceMem(
    lp_surface: *mut c_void,
    dw_please_alloc_type: u32,
    dw_width_in_bytes_or_size: u32,
    dw_height: u32,
) -> HRESULT {
    if lp_surface.is_null() || dw_width_in_bytes_or_size == 0 {
        return DDERR_INVALIDPARAMS;
    }
    match dw_please_alloc_type {
        DDHAL_PLEASEALLOC_BLOCKSIZE => {
            if dw_height == 0 {
                return DDERR_INVALIDPARAMS;
            }
        }
        DDHAL_PLEASEALLOC_LINEARSIZE | DDHAL_PLEASEALLOC_USERMEM => {}
        _ => return DDERR_INVALIDPARAMS,
    }

    match lookup_live_surface(lp_surface) {
        LiveSurfaceLookup::Live(surf) => {
            let hr = runtime_late_alloc(
                surf.id(),
                surf.as_ref(),
                dw_please_alloc_type,
                dw_width_in_bytes_or_size,
                dw_height,
            );
            drop(surf);
            hr
        }
        LiveSurfaceLookup::ForgedOrRetired => DDERR_INVALIDPARAMS,
        LiveSurfaceLookup::NotRuntime => ddrawi_late_alloc(
            lp_surface,
            dw_please_alloc_type,
            dw_width_in_bytes_or_size,
            dw_height,
        ),
    }
}

// ---------------------------------------------------------------------------
// Native unit tests (must stay at bottom of file for win32-rt/build.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_release, com_call_slot};
    use crate::kernel32::memory::LocalFree;
    use crate::types::HANDLE;
    use crate::user32::TEST_SERIAL;
    use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize};

    use super::super::vidmem::{VidMemFree, VmemL, VMEMHEAP_LINEAR};
    use super::super::{
        surface_vtbl, DirectDrawCreateEx, DDSCAPS2, DDSURFACEDESC2, IID_IDirectDraw7,
        DDSCAPS_BACKBUFFER, DDSD_CAPS, DDSD_HEIGHT, DDSD_WIDTH,
    };

    const DDSCAPS_TEXTURE: u32 = 0x0000_1000;
    const VMEMHEAP_SIZE: usize = 248;
    const OFF_HEAP_FLAGS: usize = 0;
    const OFF_HEAP_FREE_LIST: usize = 8;
    const OFF_HEAP_ALLOC_LIST: usize = 16;

    static MOCK_LOCK_CALLS: AtomicU32 = AtomicU32::new(0);
    static MOCK_UNLOCK_CALLS: AtomicU32 = AtomicU32::new(0);
    static MOCK_LAST_HAS_RECT: AtomicU32 = AtomicU32::new(0);
    static MOCK_LAST_FLAGS: AtomicU32 = AtomicU32::new(0);
    static MOCK_WAIT_REMAINING: AtomicU32 = AtomicU32::new(0);
    static MOCK_LOCK_HANDLED: AtomicU32 = AtomicU32::new(DDHAL_DRIVER_HANDLED);
    static MOCK_LOCK_RVAL: AtomicI32 = AtomicI32::new(DD_OK);
    static MOCK_LOCK_PTR: AtomicUsize = AtomicUsize::new(0x2233_4455);
    static MOCK_REENTER_SURFACE: AtomicUsize = AtomicUsize::new(0);
    static MOCK_REENTER_HR: AtomicI32 = AtomicI32::new(0);

    unsafe extern "win64" fn mock_ddhal_lock(data: *mut DdHalLockData) -> u32 {
        MOCK_LOCK_CALLS.fetch_add(1, Ordering::SeqCst);
        let mut d = read_unaligned(data);
        MOCK_LAST_HAS_RECT.store(d.b_has_rect, Ordering::SeqCst);
        MOCK_LAST_FLAGS.store(d.dw_flags, Ordering::SeqCst);

        // Optional re-entrant InternalLock probe while callback executes unlocked.
        let reenter = MOCK_REENTER_SURFACE.swap(0, Ordering::SeqCst);
        if reenter != 0 {
            let mut inner_bits: *mut c_void = null_mut();
            let hr = InternalLock(reenter as *mut c_void, &mut inner_bits, std::ptr::null(), 0);
            MOCK_REENTER_HR.store(hr, Ordering::SeqCst);
        }

        let rem = MOCK_WAIT_REMAINING.load(Ordering::SeqCst);
        if rem > 0 {
            MOCK_WAIT_REMAINING.store(rem - 1, Ordering::SeqCst);
            d.dd_rval = DDERR_WASSTILLDRAWING;
            write_unaligned(data, d);
            return DDHAL_DRIVER_HANDLED;
        }

        d.lp_surf_data = MOCK_LOCK_PTR.load(Ordering::SeqCst) as *mut c_void;
        d.dd_rval = MOCK_LOCK_RVAL.load(Ordering::SeqCst);
        write_unaligned(data, d);
        MOCK_LOCK_HANDLED.load(Ordering::SeqCst)
    }

    unsafe extern "win64" fn mock_ddhal_unlock(data: *mut DdHalUnlockData) -> u32 {
        MOCK_UNLOCK_CALLS.fetch_add(1, Ordering::SeqCst);
        let mut d = read_unaligned(data);
        d.dd_rval = DD_OK;
        write_unaligned(data, d);
        DDHAL_DRIVER_HANDLED
    }

    fn reset_mocks() {
        MOCK_LOCK_CALLS.store(0, Ordering::SeqCst);
        MOCK_UNLOCK_CALLS.store(0, Ordering::SeqCst);
        MOCK_LAST_HAS_RECT.store(0, Ordering::SeqCst);
        MOCK_LAST_FLAGS.store(0, Ordering::SeqCst);
        MOCK_WAIT_REMAINING.store(0, Ordering::SeqCst);
        MOCK_LOCK_HANDLED.store(DDHAL_DRIVER_HANDLED, Ordering::SeqCst);
        MOCK_LOCK_RVAL.store(DD_OK, Ordering::SeqCst);
        MOCK_LOCK_PTR.store(0x2233_4455, Ordering::SeqCst);
        MOCK_REENTER_SURFACE.store(0, Ordering::SeqCst);
        MOCK_REENTER_HR.store(0, Ordering::SeqCst);
    }

    unsafe fn create_rt_surface(dd: *mut c_void, w: u32, h: u32, caps: u32) -> *mut c_void {
        let desc = DDSURFACEDESC2 {
            size: size_of::<DDSURFACEDESC2>() as u32,
            flags: DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT,
            width: w,
            height: h,
            dds_caps: DDSCAPS2 {
                caps,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut surf: *mut c_void = null_mut();
        assert_eq!(
            com_call_slot(
                dd,
                6, // IDirectDraw7::CreateSurface
                (&desc as *const DDSURFACEDESC2) as u64,
                (&mut surf as *mut *mut c_void) as u64,
                0,
            ),
            DD_OK
        );
        assert!(!surf.is_null());
        surf
    }

    #[test]
    fn runtime_directdraw_mipmap_lock_unlock_and_late_alloc() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Negative pointer guards.
            assert!(GetNextMipMap(null_mut()).is_null());
            assert!(GetNextMipMap(0x100usize as *mut c_void).is_null());
            let mut out_bits: *mut c_void = null_mut();
            assert_eq!(
                InternalLock(null_mut(), &mut out_bits, std::ptr::null(), 0),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                InternalLock(0x100usize as *mut c_void, &mut out_bits, std::ptr::null(), 0),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                InternalUnlock(null_mut(), null_mut(), std::ptr::null(), 0),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                LateAllocateSurfaceMem(null_mut(), DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 4),
                DDERR_INVALIDPARAMS
            );

            // Create live runtime IDirectDraw7 and surfaces.
            let mut dd: *mut c_void = null_mut();
            assert_eq!(
                DirectDrawCreateEx(std::ptr::null(), &mut dd, &IID_IDirectDraw7, null_mut()),
                DD_OK
            );
            let non_mip = create_rt_surface(dd, 32, 32, DDSCAPS_BACKBUFFER);
            let mip0 = create_rt_surface(dd, 32, 32, DDSCAPS_TEXTURE | DDSCAPS_MIPMAP);
            let mip1 = create_rt_surface(dd, 16, 16, DDSCAPS_TEXTURE | DDSCAPS_MIPMAP);
            let mip2 = create_rt_surface(dd, 8, 8, DDSCAPS_TEXTURE | DDSCAPS_MIPMAP);

            // Attach non-mipmap first, then mip1 to mip0, and mip2 to mip1.
            assert_eq!(com_call_slot(mip0, 3, non_mip as u64, 0, 0), DD_OK);
            assert_eq!(com_call_slot(mip0, 3, mip1 as u64, 0, 0), DD_OK);
            assert_eq!(com_call_slot(mip1, 3, mip2 as u64, 0, 0), DD_OK);

            // GetNextMipMap skips non-mipmap attachment, traverses mip0 -> mip1 -> mip2 -> NULL,
            // and does not inflate COM refcounts.
            assert_eq!(GetNextMipMap(non_mip), null_mut());
            assert_eq!(GetNextMipMap(mip0), mip1);
            assert_eq!(GetNextMipMap(mip1), mip2);
            assert_eq!(GetNextMipMap(mip2), null_mut());
            let rc = com_call_add_ref(mip1);
            assert_eq!(rc, 3); // caller + mip0.attached + temp add_ref
            assert_eq!(com_call_release(mip1), 2);

            // Runtime InternalLock / InternalUnlock: unaligned output & rect, disjoint sub-rects,
            // pixel visibility via IDirectDrawSurface7::Lock, and uniqueness accounting.
            let mut bits_raw = [0xA5u8; size_of::<*mut c_void>() + 4];
            let unaligned_bits = bits_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mut rect_raw = [0u8; size_of::<RECT>() + 4];
            let unaligned_rect = rect_raw.as_mut_ptr().add(1).cast::<RECT>();

            let mut u0 = 0u32;
            assert_eq!(com_call_slot(mip0, 43, (&mut u0 as *mut u32) as u64, 0, 0), DD_OK);

            // Whole-surface lock, write sentinel pixel, verify busy on second lock.
            assert_eq!(
                InternalLock(mip0, unaligned_bits, std::ptr::null(), 0),
                DD_OK
            );
            assert_eq!(bits_raw[0], 0xA5);
            assert_eq!(bits_raw[1 + size_of::<*mut c_void>()], 0xA5);
            let base_px = read_unaligned(unaligned_bits);
            assert!(!base_px.is_null());
            write_unaligned(base_px.cast::<u32>(), 0x1122_3344);
            assert_eq!(
                InternalLock(mip0, unaligned_bits, std::ptr::null(), 0),
                DDERR_SURFACEBUSY
            );
            // LateAllocateSurfaceMem rejects locked surface.
            assert_eq!(
                LateAllocateSurfaceMem(mip0, DDHAL_PLEASEALLOC_BLOCKSIZE, 256, 16),
                DDERR_SURFACEBUSY
            );
            assert_eq!(
                InternalUnlock(mip0, null_mut(), std::ptr::null(), 0),
                DD_OK
            );
            assert_eq!(
                InternalUnlock(mip0, null_mut(), std::ptr::null(), 0),
                DDERR_NOTLOCKED
            );

            let mut u1 = 0u32;
            assert_eq!(com_call_slot(mip0, 43, (&mut u1 as *mut u32) as u64, 0, 0), DD_OK);
            assert!(u1 > u0);

            // Disjoint sub-rect locks + overlap rejection + exact pixel offset verification.
            let r1 = RECT::new(0, 0, 8, 8);
            let r2 = RECT::new(8, 2, 16, 10);
            let r_overlap = RECT::new(4, 4, 12, 12);
            let r_oob = RECT::new(0, 0, 64, 8);

            write_unaligned(unaligned_rect, r_oob);
            assert_eq!(
                InternalLock(mip0, unaligned_bits, unaligned_rect, 0),
                DDERR_INVALIDRECT
            );

            write_unaligned(unaligned_rect, r1);
            assert_eq!(InternalLock(mip0, unaligned_bits, unaligned_rect, 0), DD_OK);
            let p_r1 = read_unaligned(unaligned_bits);

            write_unaligned(unaligned_rect, r_overlap);
            assert_eq!(
                InternalLock(mip0, unaligned_bits, unaligned_rect, 0),
                DDERR_SURFACEBUSY
            );

            write_unaligned(unaligned_rect, r2);
            assert_eq!(
                InternalLock(mip0, unaligned_bits, unaligned_rect, DDLOCK_READONLY),
                DD_OK
            );
            let p_r2 = read_unaligned(unaligned_bits);
            // 32px * 4bpp = 128 byte pitch; offset of (8, 2) = 2 * 128 + 8 * 4 = 288.
            assert_eq!((p_r2 as usize) - (p_r1 as usize), 2 * 128 + 8 * 4);
            write_unaligned(p_r2.cast::<u32>(), 0xDEAD_BEEF);

            // Ambiguous NULL unlock while 2 rects locked -> DDERR_INVALIDRECT.
            assert_eq!(
                InternalUnlock(mip0, null_mut(), std::ptr::null(), 0),
                DDERR_INVALIDRECT
            );
            // Unlock r1 by unaligned rect, r2 by lpSurfaceData.
            write_unaligned(unaligned_rect, r1);
            assert_eq!(InternalUnlock(mip0, null_mut(), unaligned_rect, 0), DD_OK);
            assert_eq!(InternalUnlock(mip0, p_r2, std::ptr::null(), 0), DD_OK);

            // Confirm written pixels are visible through COM IDirectDrawSurface7::Lock.
            let mut locked_desc = DDSURFACEDESC2::default();
            let svt = *(mip0 as *const *const usize);
            let com_lock: unsafe extern "win64" fn(
                *mut c_void,
                *const RECT,
                *mut DDSURFACEDESC2,
                u32,
                HANDLE,
            ) -> HRESULT = std::mem::transmute(*svt.add(25));
            assert_eq!(
                com_lock(mip0, std::ptr::null(), &mut locked_desc, 0, null_mut()),
                DD_OK
            );
            assert_eq!(read_unaligned(locked_desc.surface.cast::<u32>()), 0x1122_3344);
            assert_eq!(
                read_unaligned(locked_desc.surface.cast::<u8>().add(288).cast::<u32>()),
                0xDEAD_BEEF
            );
            assert_eq!(com_call_slot(mip0, 32, 0, 0, 0), DD_OK);

            // Runtime LateAllocateSurfaceMem: negative guards + BLOCKSIZE / LINEARSIZE / USERMEM.
            assert_eq!(LateAllocateSurfaceMem(mip2, 0, 64, 4), DDERR_INVALIDPARAMS);
            assert_eq!(LateAllocateSurfaceMem(mip2, 99, 64, 4), DDERR_INVALIDPARAMS);
            assert_eq!(
                LateAllocateSurfaceMem(mip2, DDHAL_PLEASEALLOC_BLOCKSIZE, 0, 4),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                LateAllocateSurfaceMem(mip2, DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 0),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                LateAllocateSurfaceMem(mip2, DDHAL_PLEASEALLOC_LINEARSIZE, 128 * 1024 * 1024, 1),
                DDERR_OUTOFVIDEOMEMORY
            );
            assert_eq!(
                LateAllocateSurfaceMem(mip2, DDHAL_PLEASEALLOC_USERMEM, 128 * 1024 * 1024, 1),
                DDERR_OUTOFMEMORY
            );

            assert_eq!(
                LateAllocateSurfaceMem(mip2, DDHAL_PLEASEALLOC_BLOCKSIZE, 256, 16),
                DD_OK
            );
            let mut desc_after = DDSURFACEDESC2::default();
            assert_eq!(
                com_call_slot(mip2, 22, (&mut desc_after as *mut DDSURFACEDESC2) as u64, 0, 0),
                DD_OK
            );
            assert_eq!(desc_after.pitch_or_linear_size, 256);
            assert_eq!(desc_after.height, 16);
            assert_ne!(desc_after.flags & DDSD_PITCH, 0);
            assert_eq!(desc_after.flags & DDSD_LINEARSIZE, 0);

            assert_eq!(
                LateAllocateSurfaceMem(mip2, DDHAL_PLEASEALLOC_LINEARSIZE, 4096, 1),
                DD_OK
            );
            desc_after = DDSURFACEDESC2::default();
            assert_eq!(
                com_call_slot(mip2, 22, (&mut desc_after as *mut DDSURFACEDESC2) as u64, 0, 0),
                DD_OK
            );
            assert_eq!(desc_after.pitch_or_linear_size, 4096);
            assert_ne!(desc_after.flags & DDSD_LINEARSIZE, 0);
            assert_ne!(desc_after.dds_caps.caps & DDSCAPS_VIDEOMEMORY, 0);

            assert_eq!(
                LateAllocateSurfaceMem(mip2, DDHAL_PLEASEALLOC_USERMEM, 1024, 0),
                DD_OK
            );
            desc_after = DDSURFACEDESC2::default();
            assert_eq!(
                com_call_slot(mip2, 22, (&mut desc_after as *mut DDSURFACEDESC2) as u64, 0, 0),
                DD_OK
            );
            assert_eq!(desc_after.pitch_or_linear_size, 1024);
            assert_ne!(desc_after.dds_caps.caps & DDSCAPS_SYSTEMMEMORY, 0);
            assert_eq!(desc_after.dds_caps.caps & DDSCAPS_VIDEOMEMORY, 0);

            // Lock newly late-allocated USERMEM buffer and confirm writable end-to-end.
            assert_eq!(InternalLock(mip2, unaligned_bits, std::ptr::null(), 0), DD_OK);
            let p_late = read_unaligned(unaligned_bits).cast::<u8>();
            write_unaligned(p_late.add(1020).cast::<u32>(), 0xCAFE_1155);
            assert_eq!(read_unaligned(p_late.add(1020).cast::<u32>()), 0xCAFE_1155);
            assert_eq!(InternalUnlock(mip2, null_mut(), std::ptr::null(), 0), DD_OK);

            assert_eq!(com_call_release(mip2), 1);
            assert_eq!(com_call_release(mip1), 1);
            assert_eq!(com_call_release(non_mip), 1);
            assert_eq!(com_call_release(mip0), 0);
            assert_eq!(com_call_release(dd), 0);
        }
    }

    #[test]
    fn ddrawi_unaligned_structs_reentry_ownership_and_vidmem_late_alloc() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Unaligned (+1 byte) DDRAWI_* structures matching retail x64 layout.
            let mut raw_int0 = vec![0u8; SURF_INT_MIN_SIZE + 8];
            let mut raw_int1 = vec![0u8; SURF_INT_MIN_SIZE + 8];
            let mut raw_int_nonmip = vec![0u8; SURF_INT_MIN_SIZE + 8];
            let mut raw_lcl0 = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let mut raw_lcl1 = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let mut raw_lcl_nonmip = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let mut raw_al0 = vec![0u8; ATTACHLIST_SIZE + 8];
            let mut raw_al1 = vec![0u8; ATTACHLIST_SIZE + 8];
            let mut raw_more = vec![0u8; SURF_MORE_MIN_SIZE_LOCK + 8];
            let mut raw_gbl = vec![0u8; SURF_GBL_MIN_SIZE + 8];
            let mut raw_dd_lcl = vec![0u8; DD_LCL_MIN_SIZE_LOCK + 8];
            let mut raw_dd_gbl = vec![0u8; DD_GBL_MIN_SIZE + 8];
            let mut raw_ddcb = vec![0u8; DDCB_MIN_SIZE + 8];

            let int0 = raw_int0.as_mut_ptr().add(1);
            let int1 = raw_int1.as_mut_ptr().add(1);
            let int_nonmip = raw_int_nonmip.as_mut_ptr().add(1);
            let lcl0 = raw_lcl0.as_mut_ptr().add(1);
            let lcl1 = raw_lcl1.as_mut_ptr().add(1);
            let lcl_nonmip = raw_lcl_nonmip.as_mut_ptr().add(1);
            let al0 = raw_al0.as_mut_ptr().add(1);
            let al1 = raw_al1.as_mut_ptr().add(1);
            let surf_more = raw_more.as_mut_ptr().add(1);
            let surf_gbl = raw_gbl.as_mut_ptr().add(1);
            let dd_lcl = raw_dd_lcl.as_mut_ptr().add(1);
            let dd_gbl = raw_dd_gbl.as_mut_ptr().add(1);
            let ddcb = raw_ddcb.as_mut_ptr().add(1);

            // Wire ATTACHLIST chain: int0 -> [non-mip, mip1], and cyclic check on non-mip.
            wr(int0, OFF_SURF_INT_LCL, lcl0);
            wr(int1, OFF_SURF_INT_LCL, lcl1);
            wr(int_nonmip, OFF_SURF_INT_LCL, lcl_nonmip);
            wr(lcl0, OFF_SURF_LCL_ATTACH_LIST, al0);
            wr(lcl_nonmip, OFF_SURF_LCL_CAPS, DDSCAPS_BACKBUFFER);
            wr(lcl1, OFF_SURF_LCL_CAPS, DDSCAPS_TEXTURE | DDSCAPS_MIPMAP);
            wr(al0, OFF_ATTACHLIST_IATTACHED, int_nonmip);
            wr(al0, OFF_ATTACHLIST_LINK, al1);
            wr(al1, OFF_ATTACHLIST_IATTACHED, int1);
            wr(al1, OFF_ATTACHLIST_LINK, null_mut::<u8>());
            assert_eq!(GetNextMipMap(int0.cast()), int1.cast());

            // Cycle in non-mipmap list terminates cleanly with NULL.
            wr(al1, OFF_ATTACHLIST_IATTACHED, int_nonmip);
            wr(al1, OFF_ATTACHLIST_LINK, al0);
            assert_eq!(GetNextMipMap(int0.cast()), null_mut());
            wr(al1, OFF_ATTACHLIST_LINK, null_mut::<u8>());

            // Wire DDRAWI_DDRAWSURFACE_LCL for InternalLock / InternalUnlock.
            wr(lcl0, OFF_SURF_LCL_MORE, surf_more);
            wr(lcl0, OFF_SURF_LCL_GBL, surf_gbl);
            wr(lcl0, OFF_SURF_LCL_CAPS, DDSCAPS_VIDEOMEMORY);
            wr(surf_more, OFF_SURF_MORE_DD_LCL, dd_lcl);
            wr(dd_lcl, OFF_DD_LCL_GBL, dd_gbl);
            wr(dd_lcl, OFF_DD_LCL_DDCB, ddcb);
            wr(dd_gbl, OFF_DD_GBL_FLAGS, DDRAWI_DISPLAYDRV);
            wr(surf_gbl, OFF_SURF_GBL_DD, dd_gbl);

            let lock_fn = mock_ddhal_lock as *const () as usize;
            let unlock_fn = mock_ddhal_unlock as *const () as usize;
            wr(ddcb, OFF_DDCB_HAL_SURF_LOCK, lock_fn);
            wr(ddcb, OFF_DDCB_CB_SURF_LOCK, 0x1111usize);
            wr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, unlock_fn);
            wr(ddcb, OFF_DDCB_CB_SURF_UNLOCK, 0x2222usize);

            let mut out_bits: *mut c_void = null_mut();

            // Invalid callback pointer rejected without mutating counts or lpRectList.
            wr(ddcb, OFF_DDCB_HAL_SURF_LOCK, 0x1234usize);
            let r_a = RECT::new(0, 0, 8, 8);
            assert_eq!(
                InternalLock(lcl0.cast(), &mut out_bits, &r_a, DDILOCK_SURFACE_WIN16),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);
            assert!(rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST).is_null());
            wr(ddcb, OFF_DDCB_HAL_SURF_LOCK, lock_fn);

            // Lost surface rejected when DDILOCK_CHECK_LOST (0x100) is set.
            wr(lcl0, OFF_SURF_LCL_FLAGS, DDRAWISURF_INVALID);
            assert_eq!(
                InternalLock(lcl0.cast(), &mut out_bits, std::ptr::null(), DDILOCK_CHECK_LOST),
                DDERR_SURFACELOST
            );
            wr(lcl0, OFF_SURF_LCL_FLAGS, 0u32);

            // DDLOCK_WAIT retry + re-entrant InternalLock inside callback -> DDERR_SURFACEBUSY.
            reset_mocks();
            MOCK_WAIT_REMAINING.store(2, Ordering::SeqCst);
            MOCK_REENTER_SURFACE.store(lcl0 as usize, Ordering::SeqCst);
            assert_eq!(
                InternalLock(
                    lcl0.cast(),
                    &mut out_bits,
                    &r_a,
                    DDLOCK_WAIT | DDLOCK_NOSYSLOCK | DDILOCK_SURFACE_WIN16
                ),
                DD_OK
            );
            assert_eq!(MOCK_LOCK_CALLS.load(Ordering::SeqCst), 3);
            assert_eq!(MOCK_LAST_HAS_RECT.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_LAST_FLAGS.load(Ordering::SeqCst), DDLOCK_NOSYSLOCK);
            assert_eq!(MOCK_REENTER_HR.load(Ordering::SeqCst), DDERR_SURFACEBUSY);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT), 0); // NOSYSLOCK skipped win16
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 1);

            // Second disjoint sub-rect lock succeeds; overlapping fails.
            let r_b = RECT::new(8, 0, 16, 8);
            let r_ov = RECT::new(4, 0, 12, 8);
            assert_eq!(
                InternalLock(lcl0.cast(), &mut out_bits, &r_ov, DDILOCK_SURFACE_WIN16),
                DDERR_SURFACEBUSY
            );
            MOCK_LOCK_PTR.store(0x3344_5566, Ordering::SeqCst);
            assert_eq!(
                InternalLock(lcl0.cast(), &mut out_bits, &r_b, DDILOCK_SURFACE_WIN16),
                DD_OK
            );
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 2);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT), 1);

            // Unlock r_b by lpSurfaceData, then r_a by lpRect.
            assert_eq!(
                InternalUnlock(
                    lcl0.cast(),
                    0x3344_5566usize as *mut c_void,
                    std::ptr::null(),
                    DDILOCK_SURFACE_WIN16
                ),
                DD_OK
            );
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT), 0);
            assert_eq!(
                InternalUnlock(lcl0.cast(), null_mut(), &r_a, DDILOCK_SURFACE_WIN16),
                DD_OK
            );
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);
            assert!(rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST).is_null());

            // 0xFFBADBAD sentinel with DDILOCK_CHECK_BADBAD returns DDERR_CANTLOCKSURFACE & rolls back.
            reset_mocks();
            MOCK_LOCK_PTR.store(BADBAD_LOCK_BITS_SENTINEL, Ordering::SeqCst);
            assert_eq!(
                InternalLock(lcl0.cast(), &mut out_bits, std::ptr::null(), DDILOCK_CHECK_BADBAD),
                DDERR_CANTLOCKSURFACE
            );
            assert_eq!(out_bits as usize, BADBAD_LOCK_BITS_SENTINEL);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);

            // Guest-owned ACCESSRECTLIST node: wrong owner -> DDERR_NOTLOCKED,
            // matching owner -> unlinked cleanly without being freed by Rust.
            let mut guest_node = [0u8; RECT_LIST_SIZE];
            wr(guest_node.as_mut_ptr(), OFF_RECT_LIST_OWNER, dd_lcl.add(4));
            wr(guest_node.as_mut_ptr(), OFF_RECT_LIST_RECT, r_a);
            wr(surf_gbl, OFF_SURF_GBL_RECT_LIST, guest_node.as_mut_ptr());
            wr(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, 1u32);
            wr(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT, 1u32);
            assert_eq!(
                InternalUnlock(lcl0.cast(), null_mut(), &r_a, DDILOCK_SURFACE_WIN16),
                DDERR_NOTLOCKED
            );
            wr(guest_node.as_mut_ptr(), OFF_RECT_LIST_OWNER, dd_lcl);
            assert_eq!(
                InternalUnlock(lcl0.cast(), null_mut(), &r_a, DDILOCK_SURFACE_WIN16),
                DD_OK
            );
            assert!(rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST).is_null());
            assert_eq!(MOCK_UNLOCK_CALLS.load(Ordering::SeqCst), 1);

            // DDRAWI LateAllocateSurfaceMem backed by VMEMHEAP_LINEAR in DDRAWI_DIRECTDRAW_GBL.
            let mut raw_heap = [0u8; VMEMHEAP_SIZE + 8];
            let heap = raw_heap.as_mut_ptr().add(1);
            let mut root_free = VmemL {
                next: null_mut(),
                ptr: 0x3000_0000,
                size: 4096,
                discardable: 0,
            };
            wr(heap, OFF_HEAP_FLAGS, VMEMHEAP_LINEAR);
            wr(heap, OFF_HEAP_FREE_LIST, &mut root_free as *mut VmemL);
            wr(heap, OFF_HEAP_ALLOC_LIST, null_mut::<VmemL>());

            let vm = VidMem {
                flags: 1, // VIDMEM_ISLINEAR
                fp_start: 0x3000_0000,
                fp_end_or_width: 0x3000_0000 + 4095,
                caps: 0,
                caps_alt: 0,
                lp_heap: heap.cast(),
            };
            wr(dd_gbl, OFF_DD_GBL_NUM_HEAPS, 1u32);
            wr(dd_gbl, OFF_DD_GBL_PVM_LIST, &vm as *const VidMem);

            wr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM, DDHAL_PLEASEALLOC_LINEARSIZE as usize);
            wr(surf_gbl, OFF_SURF_GBL_FLAGS, DDRAWISURFGBL_MEMFREE);
            assert_eq!(
                LateAllocateSurfaceMem(int0.cast(), DDHAL_PLEASEALLOC_LINEARSIZE, 1024, 1),
                DD_OK
            );
            let fp1 = rd::<usize>(surf_gbl, OFF_SURF_GBL_FP_VIDMEM);
            assert_eq!(fp1, 0x3000_0000);
            assert_eq!(rd::<i32>(surf_gbl, OFF_SURF_GBL_PITCH), 1024);
            assert_ne!(
                rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS) & DDRAWISURFGBL_LATEALLOCATELINEAR,
                0
            );
            assert_ne!(rd::<u32>(lcl0, OFF_SURF_LCL_CAPS) & DDSCAPS_LOCALVIDMEM, 0);

            // Already-allocated non-free surface rejected.
            assert_eq!(
                LateAllocateSurfaceMem(int0.cast(), DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 4),
                DDERR_INVALIDPARAMS
            );
            VidMemFree(heap.cast(), fp1);

            // Exhausting heap returns DDERR_OUTOFVIDEOMEMORY.
            wr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM, 0usize);
            assert_eq!(
                LateAllocateSurfaceMem(int0.cast(), DDHAL_PLEASEALLOC_LINEARSIZE, 8192, 1),
                DDERR_OUTOFVIDEOMEMORY
            );

            // USERMEM allocates guest-accessible system memory.
            assert_eq!(
                LateAllocateSurfaceMem(int0.cast(), DDHAL_PLEASEALLOC_USERMEM, 512, 0),
                DD_OK
            );
            let umem = rd::<usize>(surf_gbl, OFF_SURF_GBL_FP_VIDMEM);
            assert_ne!(umem, 0);
            assert_ne!(
                rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS) & DDRAWISURFGBL_SYSMEMREQUESTED,
                0
            );
            assert_ne!(rd::<u32>(lcl0, OFF_SURF_LCL_CAPS) & DDSCAPS_SYSTEMMEMORY, 0);
            write_unaligned((umem as *mut u8).add(508).cast::<u32>(), 0x55AA_9966);
            assert_eq!(
                read_unaligned((umem as *const u8).add(508).cast::<u32>()),
                0x55AA_9966
            );
            LocalFree(umem as HANDLE);
        }
    }

    static MOCK_REENTER_UNLOCK_HR: AtomicI32 = AtomicI32::new(0);
    static MOCK_REENTER_UNLOCK_RVAL: AtomicI32 = AtomicI32::new(DD_OK);

    unsafe extern "win64" fn mock_ddhal_lock_reenter_unlock(data: *mut DdHalLockData) -> u32 {
        MOCK_LOCK_CALLS.fetch_add(1, Ordering::SeqCst);
        let mut d = read_unaligned(data);
        let r = RECT::new(d.r_area[0], d.r_area[1], d.r_area[2], d.r_area[3]);
        let hr = InternalUnlock(d.lp_dd_surface, null_mut(), &r, DDILOCK_SURFACE_WIN16);
        MOCK_REENTER_UNLOCK_HR.store(hr, Ordering::SeqCst);
        d.lp_surf_data = 0x4455_6677usize as *mut c_void;
        d.dd_rval = MOCK_REENTER_UNLOCK_RVAL.load(Ordering::SeqCst);
        write_unaligned(data, d);
        DDHAL_DRIVER_HANDLED
    }

    #[test]
    fn forged_header_rejected_without_ddi_fallback_and_retirement_cleans_locks() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut dd: *mut c_void = null_mut();
            assert_eq!(
                DirectDrawCreateEx(std::ptr::null(), &mut dd, &IID_IDirectDraw7, null_mut()),
                DD_OK
            );
            let live = create_rt_surface(dd, 16, 16, DDSCAPS_TEXTURE | DDSCAPS_MIPMAP);
            let vtbl = surface_vtbl() as usize;
            assert_eq!(read_unaligned(live.cast::<usize>()), vtbl);

            // 1. Plain forged ComObj<DDrawSurface> headers (aligned and +1 unaligned)
            //    with valid vtbl, non-zero fake refcount, and valid ddraw pointer.
            let mut forged_com_raw = vec![0u8; size_of::<ComObj<DDrawSurface>>() + 16];
            let mut out_bits: *mut c_void = null_mut();
            for off in [0usize, 1usize] {
                forged_com_raw.fill(0);
                let forged_com = forged_com_raw.as_mut_ptr().add(off);
                wr(forged_com, 0, vtbl);
                wr(forged_com, size_of::<usize>(), 1u32);
                wr(forged_com, size_of::<usize>() * 2, dd as usize);

                assert!(GetNextMipMap(forged_com.cast()).is_null());
                assert_eq!(
                    InternalLock(forged_com.cast(), &mut out_bits, std::ptr::null(), 0),
                    DDERR_INVALIDPARAMS
                );
                assert_eq!(
                    InternalUnlock(forged_com.cast(), null_mut(), std::ptr::null(), 0),
                    DDERR_INVALIDPARAMS
                );
                assert_eq!(
                    LateAllocateSurfaceMem(forged_com.cast(), DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 4),
                    DDERR_INVALIDPARAMS
                );
            }

            // 2. Forged surface_vtbl() headers carrying valid DDRAWI_* payloads at +0x08
            //    must be rejected immediately WITHOUT falling back to guest DDI paths.
            let mut raw_lcl0 = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let mut raw_lcl1 = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let mut raw_int1 = vec![0u8; SURF_INT_MIN_SIZE + 8];
            let mut raw_host_int = vec![0u8; SURF_INT_MIN_SIZE + 8];
            let mut raw_host_lcl = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let mut raw_al0 = vec![0u8; ATTACHLIST_SIZE + 8];
            let mut raw_al_host = vec![0u8; ATTACHLIST_SIZE + 8];
            let mut raw_more = vec![0u8; SURF_MORE_MIN_SIZE_LOCK + 8];
            let mut raw_gbl = vec![0u8; SURF_GBL_MIN_SIZE + 8];
            let mut raw_dd_lcl = vec![0u8; DD_LCL_MIN_SIZE_LOCK + 8];
            let mut raw_dd_gbl = vec![0u8; DD_GBL_MIN_SIZE + 8];
            let mut raw_ddcb = vec![0u8; DDCB_MIN_SIZE + 8];

            let lcl0 = raw_lcl0.as_mut_ptr();
            let lcl1 = raw_lcl1.as_mut_ptr();
            let int1 = raw_int1.as_mut_ptr();
            let host_int = raw_host_int.as_mut_ptr();
            let host_lcl = raw_host_lcl.as_mut_ptr();
            let al0 = raw_al0.as_mut_ptr();
            let al_host = raw_al_host.as_mut_ptr();
            let surf_more = raw_more.as_mut_ptr();
            let surf_gbl = raw_gbl.as_mut_ptr();
            let dd_lcl = raw_dd_lcl.as_mut_ptr();
            let dd_gbl = raw_dd_gbl.as_mut_ptr();
            let ddcb = raw_ddcb.as_mut_ptr();

            wr(int1, OFF_SURF_INT_LCL, lcl1);
            wr(lcl1, OFF_SURF_LCL_CAPS, DDSCAPS_TEXTURE | DDSCAPS_MIPMAP);
            wr(al0, OFF_ATTACHLIST_IATTACHED, int1);
            wr(al0, OFF_ATTACHLIST_LINK, null_mut::<u8>());
            wr(lcl0, OFF_SURF_LCL_ATTACH_LIST, al0);
            wr(lcl0, OFF_SURF_LCL_MORE, surf_more);
            wr(lcl0, OFF_SURF_LCL_GBL, surf_gbl);
            wr(lcl0, OFF_SURF_LCL_CAPS, DDSCAPS_VIDEOMEMORY | DDSCAPS_MIPMAP);
            wr(surf_more, OFF_SURF_MORE_DD_LCL, dd_lcl);
            wr(dd_lcl, OFF_DD_LCL_GBL, dd_gbl);
            wr(dd_lcl, OFF_DD_LCL_DDCB, ddcb);
            wr(surf_gbl, OFF_SURF_GBL_DD, dd_gbl);

            reset_mocks();
            wr(ddcb, OFF_DDCB_HAL_SURF_LOCK, mock_ddhal_lock as *const () as usize);
            wr(ddcb, OFF_DDCB_CB_SURF_LOCK, 0x1111usize);
            wr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, mock_ddhal_unlock as *const () as usize);
            wr(ddcb, OFF_DDCB_CB_SURF_UNLOCK, 0x2222usize);

            let mut raw_heap = [0u8; VMEMHEAP_SIZE + 8];
            let heap = raw_heap.as_mut_ptr();
            let mut root_free = VmemL {
                next: null_mut(),
                ptr: 0x4000_0000,
                size: 4096,
                discardable: 0,
            };
            wr(heap, OFF_HEAP_FLAGS, VMEMHEAP_LINEAR);
            wr(heap, OFF_HEAP_FREE_LIST, &mut root_free as *mut VmemL);
            wr(heap, OFF_HEAP_ALLOC_LIST, null_mut::<VmemL>());
            let vm = VidMem {
                flags: 1,
                fp_start: 0x4000_0000,
                fp_end_or_width: 0x4000_0000 + 4095,
                caps: 0,
                caps_alt: 0,
                lp_heap: heap.cast(),
            };
            wr(dd_gbl, OFF_DD_GBL_NUM_HEAPS, 1u32);
            wr(dd_gbl, OFF_DD_GBL_PVM_LIST, &vm as *const VidMem);
            wr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM, DDHAL_PLEASEALLOC_LINEARSIZE as usize);
            wr(surf_gbl, OFF_SURF_GBL_FLAGS, DDRAWISURFGBL_MEMFREE);

            // Forged DDRAWI_DDRAWSURFACE_INT: offset 0 = surface_vtbl(), offset 8 = valid lcl0.
            let mut forged_ddi_int_raw = vec![0u8; SURF_INT_MIN_SIZE + 8];
            for off in [0usize, 1usize] {
                let forged_ddi_int = forged_ddi_int_raw.as_mut_ptr().add(off);
                wr(forged_ddi_int, 0, vtbl);
                wr(forged_ddi_int, OFF_SURF_INT_LCL, lcl0);

                assert!(GetNextMipMap(forged_ddi_int.cast()).is_null());
                assert_eq!(
                    LateAllocateSurfaceMem(
                        forged_ddi_int.cast(),
                        DDHAL_PLEASEALLOC_LINEARSIZE,
                        256,
                        1
                    ),
                    DDERR_INVALIDPARAMS
                );
                assert_eq!(
                    rd::<usize>(surf_gbl, OFF_SURF_GBL_FP_VIDMEM),
                    DDHAL_PLEASEALLOC_LINEARSIZE as usize
                );

                // Forged child inside a genuine ATTACHLIST is also rejected without DDI fallback.
                wr(host_int, OFF_SURF_INT_LCL, host_lcl);
                wr(host_lcl, OFF_SURF_LCL_ATTACH_LIST, al_host);
                wr(al_host, OFF_ATTACHLIST_IATTACHED, forged_ddi_int);
                wr(al_host, OFF_ATTACHLIST_LINK, null_mut::<u8>());
                assert!(GetNextMipMap(host_int.cast()).is_null());
            }

            // Forged DDRAWI_DDRAWSURFACE_LCL: offset 0 = surface_vtbl(), offset 8 = valid surf_gbl.
            let mut forged_ddi_lcl_raw = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let forged_ddi_lcl = forged_ddi_lcl_raw.as_mut_ptr().add(1);
            wr(forged_ddi_lcl, 0, vtbl);
            wr(forged_ddi_lcl, OFF_SURF_LCL_GBL, surf_gbl);
            wr(forged_ddi_lcl, OFF_SURF_LCL_ATTACH_LIST, al0);
            wr(forged_ddi_lcl, OFF_SURF_LCL_CAPS, DDSCAPS_VIDEOMEMORY);
            wr(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, 1u32);
            assert_eq!(
                InternalLock(forged_ddi_lcl.cast(), &mut out_bits, std::ptr::null(), 0),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                InternalUnlock(forged_ddi_lcl.cast(), null_mut(), std::ptr::null(), 0),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(MOCK_LOCK_CALLS.load(Ordering::SeqCst), 0);
            assert_eq!(MOCK_UNLOCK_CALLS.load(Ordering::SeqCst), 0);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 1);

            // 3. Non-resurrecting pin: a registered surface whose refcount has reached 0
            //    must be rejected without incrementing refs and without DDI fallback.
            let dying = create_rt_surface(dd, 16, 16, DDSCAPS_TEXTURE | DDSCAPS_MIPMAP);
            let dying_obj = &*(dying as *const ComObj<DDrawSurface>);
            assert_eq!(dying_obj.refs.swap(0, Ordering::AcqRel), 1);
            assert!(GetNextMipMap(dying).is_null());
            assert_eq!(
                InternalLock(dying, &mut out_bits, std::ptr::null(), 0),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                InternalUnlock(dying, null_mut(), std::ptr::null(), 0),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                LateAllocateSurfaceMem(dying, DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 4),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(dying_obj.refs.load(Ordering::Acquire), 0);
            dying_obj.refs.store(1, Ordering::Release);
            assert_eq!(com_call_release(dying), 0);

            // 4. Lock state cleanup on retirement: releasing a locked runtime surface
            //    without InternalUnlock cleans up its entry in `runtime_locks()`.
            let surf_id = match lookup_live_surface(live) {
                LiveSurfaceLookup::Live(pinned) => {
                    let id = pinned.id();
                    drop(pinned);
                    id
                }
                _ => panic!("expected live surface to be privately registered"),
            };
            assert_eq!(
                InternalLock(live, &mut out_bits, std::ptr::null(), 0),
                DD_OK
            );
            assert!(
                runtime_locks()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&surf_id)
            );
            assert_eq!(com_call_release(live), 0);
            assert!(
                !runtime_locks()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&surf_id)
            );

            assert_eq!(com_call_release(dd), 0);
        }
    }

    #[test]
    fn ddrawi_reentrant_unlock_during_lock_callback_is_uaf_safe() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut raw_lcl = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let mut raw_more = vec![0u8; SURF_MORE_MIN_SIZE_LOCK + 8];
            let mut raw_gbl = vec![0u8; SURF_GBL_MIN_SIZE + 8];
            let mut raw_dd_lcl = vec![0u8; DD_LCL_MIN_SIZE_LOCK + 8];
            let mut raw_dd_gbl = vec![0u8; DD_GBL_MIN_SIZE + 8];
            let mut raw_ddcb = vec![0u8; DDCB_MIN_SIZE + 8];

            let lcl = raw_lcl.as_mut_ptr().add(1);
            let surf_more = raw_more.as_mut_ptr().add(1);
            let surf_gbl = raw_gbl.as_mut_ptr().add(1);
            let dd_lcl = raw_dd_lcl.as_mut_ptr().add(1);
            let dd_gbl = raw_dd_gbl.as_mut_ptr().add(1);
            let ddcb = raw_ddcb.as_mut_ptr().add(1);

            wr(lcl, OFF_SURF_LCL_MORE, surf_more);
            wr(lcl, OFF_SURF_LCL_GBL, surf_gbl);
            wr(lcl, OFF_SURF_LCL_CAPS, DDSCAPS_VIDEOMEMORY);
            wr(surf_more, OFF_SURF_MORE_DD_LCL, dd_lcl);
            wr(dd_lcl, OFF_DD_LCL_GBL, dd_gbl);
            wr(dd_lcl, OFF_DD_LCL_DDCB, ddcb);
            wr(dd_gbl, OFF_DD_GBL_FLAGS, DDRAWI_DISPLAYDRV);
            wr(surf_gbl, OFF_SURF_GBL_DD, dd_gbl);

            wr(
                ddcb,
                OFF_DDCB_HAL_SURF_LOCK,
                mock_ddhal_lock_reenter_unlock as *const () as usize,
            );
            wr(ddcb, OFF_DDCB_CB_SURF_LOCK, 0x1111usize);
            wr(
                ddcb,
                OFF_DDCB_HAL_SURF_UNLOCK,
                mock_ddhal_unlock as *const () as usize,
            );
            wr(ddcb, OFF_DDCB_CB_SURF_UNLOCK, 0x2222usize);

            let rect = RECT::new(0, 0, 8, 8);
            let mut out_bits: *mut c_void = null_mut();

            // Case A: Re-entrant InternalUnlock retires in-flight node, then callback returns DD_OK.
            reset_mocks();
            MOCK_REENTER_UNLOCK_HR.store(-1, Ordering::SeqCst);
            MOCK_REENTER_UNLOCK_RVAL.store(DD_OK, Ordering::SeqCst);
            assert_eq!(
                InternalLock(lcl.cast(), &mut out_bits, &rect, DDILOCK_SURFACE_WIN16),
                DD_OK
            );
            assert_eq!(MOCK_REENTER_UNLOCK_HR.load(Ordering::SeqCst), DD_OK);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT), 0);
            assert!(rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST).is_null());
            assert!(
                owned_rect_nodes()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty()
            );

            // Case B: Re-entrant InternalUnlock retires in-flight node, then callback fails (rollback).
            reset_mocks();
            MOCK_REENTER_UNLOCK_HR.store(-1, Ordering::SeqCst);
            MOCK_REENTER_UNLOCK_RVAL.store(DDERR_SURFACEBUSY, Ordering::SeqCst);
            assert_eq!(
                InternalLock(lcl.cast(), &mut out_bits, &rect, DDILOCK_SURFACE_WIN16),
                DDERR_SURFACEBUSY
            );
            assert_eq!(MOCK_REENTER_UNLOCK_HR.load(Ordering::SeqCst), DD_OK);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT), 0);
            assert!(rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST).is_null());
            assert!(
                owned_rect_nodes()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty()
            );
        }
    }
}
