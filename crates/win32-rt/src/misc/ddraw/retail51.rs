//! Retail Windows x64 `ddraw.dll` guest-local implementations replacing
//! reassessed Wine 12 stub rows in `db/wine12_exports.tsv`.
//!
//! # Reassessment of remaining `ddraw.dll` Wine 12 stub rows (`db/wine12_exports.tsv`, 11 rows)
//! Verified via read-only `xcrun llvm-objdump -p -d` against the SHA-256 verified
//! Microsoft x64 `ddraw.dll` reference binary
//! (`1f05c69a3778ced1f588dad41dae9ddd60c918bd31b1d669a70b07e01fd3c994`, ImageBase
//! `0x180000000`) and public DirectDraw DDI headers (`<ddraw.h>`, `<ddrawi.h>`):
//!
//! - **Implemented (3 exports — all 3 remaining Wine 12 stub rows exported by retail x64
//!   `ddraw.dll`, backed by verified guest-local DDI structs and `user32` windowing)**:
//!   - `DDInternalLock` (retail ord `#5`, RVA `0x38790`):
//!     `HRESULT WINAPI DDInternalLock(LPDDRAWI_DDRAWSURFACE_LCL lpSurfLcl, LPVOID *lpBits)`.
//!     Tail-calls `InternalLock(lpSurfLcl, lpBits, NULL, 0x180)` (`0x180038ed0`).
//!     Validates guest `DDRAWI_DDRAWSURFACE_LCL` / `DDRAWI_DDRAWSURFACE_MORE` /
//!     `DDRAWI_DDRAWSURFACE_GBL` / `DDRAWI_DIRECTDRAW_LCL` / `DDRAWI_DIRECTDRAW_GBL`
//!     pointers with checked unaligned access, propagates `lpDD_lcl->hDD` (`+0xa0`) into
//!     `lpDD_gbl->hDD` (`+0x478`), rejects lost surfaces (`lpSurfLcl->dwFlags & 0x1000_0000`
//!     -> `DDERR_SURFACELOST`) and busy surfaces (`dwUsageCount > 0` or `lpRectList != NULL`
//!     -> `DDERR_SURFACEBUSY`), updates `lpGbl->dwUsageCount` (`+0x30`) and
//!     `lpDD_gbl->dwSurfaceLockCount` (`+0x468`, unless `DDRAWISURFGBL_SYSMEMREQUESTED`),
//!     dispatches the validated HAL/HEL surface or execute-buffer `Lock(LPDDHAL_LOCKDATA)`
//!     callback from `lpDD_lcl->lpDDCB` (`+0x70`) with no locks held, writes `*lpBits`
//!     (or `0x8000_0000` + count rollback on `DDHAL_DRIVER_NOTHANDLED`), and increments
//!     `lpDD_gbl->dwWin16LockCnt` (`+0x4c4`) for display-driver video-memory locks.
//!   - `DDInternalUnlock` (retail ord `#6`, RVA `0x387b0`):
//!     `HRESULT WINAPI DDInternalUnlock(LPDDRAWI_DDRAWSURFACE_LCL lpSurfLcl)`.
//!     Increments `GET_LPDDRAWSURFACE_GBL_MORE(lpGbl)->dwContentsStamp` (`+0x68`) when
//!     non-zero (wrapping `0xFFFF_FFFF -> 1`, `0x1800387b0..0x1800387d9`) and tail-calls
//!     `InternalUnlock(lpSurfLcl, NULL, NULL, 0x80)` (`0x180039574`). Rejects unlocked
//!     surfaces (`dwUsageCount == 0` -> `DDERR_NOTLOCKED`), validates/unlinks single-entry
//!     `lpRectList` (`lpLink != NULL` -> `DDERR_INVALIDRECT`; wrong `lpOwner` ->
//!     `DDERR_NOTLOCKED`) or clears lock bits `0x70` in `lpGbl->dwGlobalFlags`, decrements
//!     `dwUsageCount` and `dwSurfaceLockCount`, dispatches the validated HAL/HEL surface or
//!     execute-buffer `Unlock(LPDDHAL_UNLOCKDATA)` callback with no locks held, and
//!     decrements `lpDD_gbl->dwWin16LockCnt` when held.
//!   - `DSoundHelp` (retail ord `#7`, RVA `0x3d840`):
//!     `HRESULT WINAPI DSoundHelp(HWND hWnd, WNDPROC lpWndProc, DWORD pid)`.
//!     Calls `SetWindowHook(NULL, hWnd, 0, FALSE, lpWndProc, pid)` (`0x18003eb80`).
//!     Maintains a guest-local per-`pid` window-subclass table on `user32` (`GetWindowLongPtrA`
//!     / `SetWindowLongPtrA` / `CallWindowProcA` / `IsWindow` / `IsIconic` / `KillTimer` /
//!     `GetWindowThreadProcessId` / `PostMessageA`). Returns `DDERR_NOHWND` when unhooking
//!     an unknown `pid`, `DDERR_HWNDALREADYSET` when `pid` is already bound to a different
//!     `HWND`, and `DDERR_INVALIDPARAMS` when `hWnd` is invalid, already hooked by another
//!     `pid`, or `lpWndProc` is a non-null unauthorized callback target. The installed
//!     subclass `WNDPROC` suppresses `WM_ACTIVATEAPP` (`0x001C`) activation while iconic,
//!     invokes the validated `lpWndProc` via `CallWindowProcA` with all table locks released,
//!     forwards to the saved original `WNDPROC`, and unhooks cleanly on `DSoundHelp(NULL, ..)`
//!     (including deferred unhook on cross-thread or stacked-subclass cases) or `WM_NCDESTROY`.
//!
//! - **Withheld (8 exports — remain Wine 12 exception thunks)**:
//!   - `VidMemInit`, `VidMemFini`, `VidMemAmountFree`, `VidMemLargestFree`,
//!     `InternalLock`, `InternalUnlock`, `GetNextMipMap`, `LateAllocateSurfaceMem`:
//!     None of these 8 symbols are exported by retail Windows x64 `ddraw.dll` (22 exports
//!     total), none have public Win64 prototypes in `<dmemmgr.h>`, `<ddrawi.h>`, or
//!     Microsoft Learn, and Wine 12 `ddraw.spec` lists them as untyped `@ stub` entries
//!     without ordinals or parameter lists. Withheld to avoid speculative ABIs.
//!
//! # Scope and limits
//! - Strictly guest-local: operates solely on guest-owned `DDRAWI_*` / `DDHAL_*` memory and
//!   guest `user32` windows/callbacks. Touches no host files, registry, network, or policy.
//! - `DDInternalLock` / `DDInternalUnlock` do not allocate or free caller `ACCESSRECTLIST`
//!   nodes (since `DDInternalLock` passes `lpRect == NULL`) and do not invoke kernel
//!   `GdiEntry13` / Win16 display-driver locks.
//! - `DSoundHelp` does not synthesize cross-process `Global\DirectDraw` mutexes or
//!   DirectDraw exclusive-mode Alt-Tab switching; it provides the proven window-subclass
//!   lifecycle, `WM_ACTIVATEAPP` iconic filter, callback notification, and cleanup semantics.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::sync::{Mutex, OnceLock};

use crate::kernel32::memory::guest_io_accessible;
use crate::kernel32::threadpool::valid_callback;
use crate::kernel32::threads::GetCurrentThreadId;
use crate::types::{FALSE, HRESULT, HWND};
use crate::user32::message::{CallWindowProcA, KillTimer, PostMessageA};
use crate::user32::window::{
    GetWindowLongPtrA, GetWindowThreadProcessId, IsIconic, IsWindow, SetWindowLongPtrA,
    GWLP_WNDPROC,
};
use crate::user32::{
    is_validated_guest_wndproc_target, register_typed_host_wndproc, resolve_typed_wndproc, LPARAM,
    LRESULT, WPARAM,
};

use super::{DDERR_INVALIDPARAMS, DD_OK};

// ---------------------------------------------------------------------------
// Verified DirectDraw HRESULTs & flags (<ddraw.h>, <ddrawi.h>, retail ddraw.dll)
// ---------------------------------------------------------------------------

const DDERR_INVALIDRECT: HRESULT = 0x8876_0096u32 as i32;
const DDERR_SURFACEBUSY: HRESULT = 0x8876_01AEu32 as i32;
const DDERR_SURFACELOST: HRESULT = 0x8876_01C2u32 as i32;
const DDERR_NOHWND: HRESULT = 0x8876_0239u32 as i32;
const DDERR_HWNDALREADYSET: HRESULT = 0x8876_023Bu32 as i32;
const DDERR_NOTLOCKED: HRESULT = 0x8876_0248u32 as i32;

const DDHAL_DRIVER_HANDLED: u32 = 1;

const DDSCAPS_SYSTEMMEMORY: u32 = 0x0000_0800;
const DDSCAPS_VIDEOMEMORY: u32 = 0x0000_4000;
const DDSCAPS_EXECUTEBUFFER: u32 = 0x0080_0000;

const DDRAWISURF_HELCB: u32 = 0x0200_0000;
const DDRAWISURF_INVALID: u32 = 0x1000_0000;

const DDRAWISURFGBL_SYSMEMREQUESTED: u32 = 0x0000_0002;
const DDRAWISURFGBL_LOCKNOTHOLDINGWIN16LOCK: u32 = 0x0000_0010;
const DDRAWISURFGBL_LOCK_STATE_MASK: u32 = 0x0000_0070;

const DDRAWI_DISPLAYDRV: u32 = 0x0000_0020;

const DDRAWILCL_MULTILOCK_ALLOW: u32 = 0x0020_0000; // retail 0x1800390e4
const SURFMORE_CAPS2_MULTILOCK: u32 = 0x0000_0010; // retail 0x1800390ed

const ACCESSRECT_NOTHOLDINGWIN16LOCK: u32 = 0x0000_0002;

const INVALID_LOCK_BITS_SENTINEL: usize = 0x8000_0000; // retail 0x180039504

// Verified Win64 byte offsets in `DDRAWI_DDRAWSURFACE_LCL` (`ddrawi.h`, retail 0x180038ed0..0x180039870).
const OFF_SURF_LCL_MORE: usize = 0x00;
const OFF_SURF_LCL_GBL: usize = 0x08;
const OFF_SURF_LCL_FLAGS: usize = 0x30;
const OFF_SURF_LCL_CAPS: usize = 0x34;
const SURF_LCL_MIN_SIZE: usize = 0x38;

// Verified Win64 byte offsets in `DDRAWI_DDRAWSURFACE_MORE`.
const OFF_SURF_MORE_DD_LCL: usize = 0x10;
const OFF_SURF_MORE_CAPS2: usize = 0x60;
const SURF_MORE_MIN_SIZE_LOCK: usize = 0x64;
const SURF_MORE_MIN_SIZE_UNLOCK: usize = 0x18;

// Verified Win64 byte offsets in `DDRAWI_DDRAWSURFACE_GBL`.
const OFF_SURF_GBL_FLAGS: usize = 0x04;
const OFF_SURF_GBL_RECT_LIST: usize = 0x08;
const OFF_SURF_GBL_USAGE_COUNT: usize = 0x30;
const SURF_GBL_MIN_SIZE: usize = 0x34;

// Verified Win64 byte offsets in `DDRAWI_DDRAWSURFACE_GBL_MORE`.
const OFF_SURF_GBL_MORE_STAMP: usize = 0x68;
const SURF_GBL_MORE_MIN_SIZE: usize = 0x6c;

// Verified Win64 byte offsets in `ACCESSRECTLIST`.
const OFF_RECT_LIST_LINK: usize = 0x00;
const OFF_RECT_LIST_OWNER: usize = 0x18;
const OFF_RECT_LIST_FLAGS: usize = 0x28;
const RECT_LIST_MIN_SIZE: usize = 0x2c;

// Verified Win64 byte offsets in `DDRAWI_DIRECTDRAW_LCL`.
const OFF_DD_LCL_GBL: usize = 0x08;
const OFF_DD_LCL_FLAGS: usize = 0x14;
const OFF_DD_LCL_DDCB: usize = 0x70;
const OFF_DD_LCL_HDD: usize = 0xa0;
const DD_LCL_MIN_SIZE_LOCK: usize = 0xa8;
const DD_LCL_MIN_SIZE_UNLOCK: usize = 0x78;

// Verified Win64 byte offsets in `DDRAWI_DIRECTDRAW_GBL`.
const OFF_DD_GBL_FLAGS: usize = 0x04;
const OFF_DD_GBL_SURFACE_LOCK_COUNT: usize = 0x468;
const OFF_DD_GBL_HDD: usize = 0x478;
const OFF_DD_GBL_WIN16_LOCK_CNT: usize = 0x4c4;
const DD_GBL_MIN_SIZE: usize = 0x4c8;

// Verified Win64 byte offsets in `DDHAL_CALLBACKS` (`ddrawi.h`, retail 0x180039145..0x1800397b1).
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

// Verified Win32 messages & DSoundHelp hook flags (retail 0x18003dea0..0x18003ed80).
const WM_ACTIVATEAPP: u32 = 0x001c;
const WM_NCDESTROY: u32 = 0x0082;
const DDRAW_HOOK_TIMER_ID: usize = 0x4242;

const HOOK_FLAG_DDRAW: u32 = 0x01;
const HOOK_FLAG_DSOUND: u32 = 0x02;
const HOOK_FLAG_DEFERRED_FREE: u32 = 0x08;
const HOOK_FLAG_UNHOOK_NOW: u32 = 0x10;

// ---------------------------------------------------------------------------
// Verified Win64 DDHAL callback parameter structures (`ddrawi.h`)
// ---------------------------------------------------------------------------

/// Win64 `DDHAL_LOCKDATA` (72 bytes = `0x48`, verified against `<ddrawi.h>` and
/// retail `ddraw.dll` `0x180039315..0x180039449`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DdHalLockData {
    pub lp_dd: *mut c_void,
    pub lp_dd_surface: *mut c_void,
    pub b_has_rect: u32,
    pub r_area: [i32; 4],
    pub _pad0: u32,
    pub lp_surf_data: *mut c_void,
    pub dd_rval: HRESULT,
    pub _pad1: u32,
    pub lock_cb: usize,
    pub dw_flags: u32,
    pub _pad2: u32,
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
pub struct DdHalUnlockData {
    pub lp_dd: *mut c_void,
    pub lp_dd_surface: *mut c_void,
    pub dd_rval: HRESULT,
    pub _pad0: u32,
    pub unlock_cb: usize,
}

const _: () = {
    assert!(size_of::<DdHalUnlockData>() == 0x20);
    assert!(offset_of!(DdHalUnlockData, lp_dd) == 0x00);
    assert!(offset_of!(DdHalUnlockData, lp_dd_surface) == 0x08);
    assert!(offset_of!(DdHalUnlockData, dd_rval) == 0x10);
    assert!(offset_of!(DdHalUnlockData, unlock_cb) == 0x18);
};

// ---------------------------------------------------------------------------
// Unaligned guest memory helpers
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

unsafe fn rollback_lock_counts(lp_gbl: *mut u8, lp_dd_gbl: *mut u8) {
    if accessible(lp_gbl, SURF_GBL_MIN_SIZE, true) {
        let usage = rd::<u32>(lp_gbl, OFF_SURF_GBL_USAGE_COUNT).wrapping_sub(1);
        wr(lp_gbl, OFF_SURF_GBL_USAGE_COUNT, usage);
        let gflags = rd::<u32>(lp_gbl, OFF_SURF_GBL_FLAGS);
        if (gflags & DDRAWISURFGBL_SYSMEMREQUESTED) == 0
            && accessible(lp_dd_gbl, DD_GBL_MIN_SIZE, true)
        {
            let lock_cnt = rd::<u32>(lp_dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT).wrapping_sub(1);
            wr(lp_dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT, lock_cnt);
        }
    }
}

// ---------------------------------------------------------------------------
// Export 1: DDInternalLock (retail ord #5, RVA 0x38790)
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI DDInternalLock(LPDDRAWI_DDRAWSURFACE_LCL lpSurfLcl, LPVOID *lpBits)`
pub unsafe extern "win64" fn DDInternalLock(
    lp_surf_lcl: *mut c_void,
    lp_bits: *mut *mut c_void,
) -> HRESULT {
    let surf_lcl = lp_surf_lcl.cast::<u8>();
    if !accessible(surf_lcl, SURF_LCL_MIN_SIZE, false)
        || !accessible(lp_bits.cast::<u8>(), size_of::<*mut c_void>(), true)
    {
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

    // Retail 0x180038f49..0x180038f50: mirror lpDD_lcl->hDD into lpDD_gbl->hDD.
    let hdd = rd::<usize>(dd_lcl, OFF_DD_LCL_HDD);
    wr(dd_gbl, OFF_DD_GBL_HDD, hdd);

    let lcl_flags = rd::<u32>(surf_lcl, OFF_SURF_LCL_FLAGS);
    let dds_caps = rd::<u32>(surf_lcl, OFF_SURF_LCL_CAPS);
    let gbl_flags = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS);

    // Retail 0x1800390c0..0x1800390d7: DDInternalLock passes dwFlags=0x180 (bit 8 set),
    // so DDRAWISURF_INVALID (0x1000_0000) returns DDERR_SURFACELOST.
    if (lcl_flags & DDRAWISURF_INVALID) != 0 {
        return DDERR_SURFACELOST;
    }

    // Retail 0x1800390a0..0x1800390b4: dwFlags=0x180 has bit 7 (0x80) set, so a
    // display-driver video-memory surface requests Win16-style lock accounting.
    let need_win16_lock = (dds_caps & DDSCAPS_VIDEOMEMORY) != 0
        && (rd::<u32>(dd_gbl, OFF_DD_GBL_FLAGS) & DDRAWI_DISPLAYDRV) != 0;

    // Retail 0x1800390dc..0x1800391a5: whole-surface lock (lpRect == NULL) rejects an
    // already-locked surface unless the multi-lock capability pair is active.
    let dd_lcl_flags = rd::<u32>(dd_lcl, OFF_DD_LCL_FLAGS);
    let surf_caps2 = rd::<u32>(surf_more, OFF_SURF_MORE_CAPS2);
    let allow_multilock = (dd_lcl_flags & DDRAWILCL_MULTILOCK_ALLOW) != 0
        && (surf_caps2 & SURFMORE_CAPS2_MULTILOCK) != 0;
    if !allow_multilock {
        let usage = rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT);
        let rect_list = rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST);
        if usage > 0 || !rect_list.is_null() {
            return DDERR_SURFACEBUSY;
        }
    }

    // Read HAL/HEL callback pointers before mutating counts so an unreadable lpDDCB
    // fails cleanly as DDERR_INVALIDPARAMS.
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

    // Retail 0x1800390ff..0x180039109: increment surface & device lock counts before callback.
    let new_usage = rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT).wrapping_add(1);
    wr(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, new_usage);
    if (gbl_flags & DDRAWISURFGBL_SYSMEMREQUESTED) == 0 {
        let new_lock_cnt = rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT).wrapping_add(1);
        wr(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT, new_lock_cnt);
    }

    let mut lock_data = DdHalLockData {
        lp_dd: dd_gbl.cast(),
        lp_dd_surface: lp_surf_lcl,
        b_has_rect: 0,
        r_area: [0; 4],
        _pad0: 0,
        lp_surf_data: null_mut(),
        dd_rval: DD_OK,
        _pad1: 0,
        lock_cb: data_cb,
        dw_flags: 0, // 0x180 & 0x3830 == 0
        _pad2: 0,
    };

    let handled = if data_cb != 0 && invoke_fn != 0 {
        crate::call_guest8(
            invoke_fn,
            (&mut lock_data as *mut DdHalLockData) as usize as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as u32
    } else {
        0
    };

    if handled != DDHAL_DRIVER_HANDLED {
        if accessible(lp_bits.cast::<u8>(), size_of::<*mut c_void>(), true) {
            write_unaligned(lp_bits, INVALID_LOCK_BITS_SENTINEL as *mut c_void);
        }
        rollback_lock_counts(surf_gbl, dd_gbl);
        return DDERR_SURFACEBUSY;
    }

    if lock_data.dd_rval != DD_OK {
        rollback_lock_counts(surf_gbl, dd_gbl);
        return lock_data.dd_rval;
    }

    if !accessible(lp_bits.cast::<u8>(), size_of::<*mut c_void>(), true) {
        rollback_lock_counts(surf_gbl, dd_gbl);
        return DDERR_INVALIDPARAMS;
    }
    write_unaligned(lp_bits, lock_data.lp_surf_data);
    if need_win16_lock && accessible(dd_gbl, DD_GBL_MIN_SIZE, true) {
        let w16 = rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT).wrapping_add(1);
        wr(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT, w16);
    }
    DD_OK
}

// ---------------------------------------------------------------------------
// Export 2: DDInternalUnlock (retail ord #6, RVA 0x387b0)
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI DDInternalUnlock(LPDDRAWI_DDRAWSURFACE_LCL lpSurfLcl)`
pub unsafe extern "win64" fn DDInternalUnlock(lp_surf_lcl: *mut c_void) -> HRESULT {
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

    // Retail 0x1800387b0..0x1800387d9: bump GET_LPDDRAWSURFACE_GBL_MORE(lpGbl)->dwContentsStamp
    // (+0x68) whenever it is non-zero, wrapping 0xFFFF_FFFF -> 1.
    if let Some(more_slot) = (surf_gbl as usize).checked_sub(size_of::<usize>()) {
        if guest_io_accessible(more_slot, size_of::<usize>(), false) {
            let gbl_more = read_unaligned(more_slot as *const *mut u8);
            if accessible(gbl_more, SURF_GBL_MORE_MIN_SIZE, true) {
                let stamp = rd::<u32>(gbl_more, OFF_SURF_GBL_MORE_STAMP);
                if stamp != 0 {
                    let next = stamp.wrapping_add(1);
                    wr(
                        gbl_more,
                        OFF_SURF_GBL_MORE_STAMP,
                        if next == 0 { 1 } else { next },
                    );
                }
            }
        }
    }

    // Retail 0x1800395b3..0x1800395be: unlocking a surface with dwUsageCount == 0 fails.
    let usage = rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT);
    if usage == 0 {
        return DDERR_NOTLOCKED;
    }

    // Read & validate callback pointer before mutating rect list or lock counts.
    let lcl_flags = rd::<u32>(surf_lcl, OFF_SURF_LCL_FLAGS);
    let dds_caps = rd::<u32>(surf_lcl, OFF_SURF_LCL_CAPS);
    let ddcb = rd::<*const u8>(dd_lcl, OFF_DD_LCL_DDCB);
    let (invoke_fn, data_cb) = if accessible(ddcb, DDCB_MIN_SIZE, false) {
        let use_hel = (dds_caps & DDSCAPS_SYSTEMMEMORY) != 0 || (lcl_flags & DDRAWISURF_HELCB) != 0;
        let is_exebuf = (dds_caps & DDSCAPS_EXECUTEBUFFER) != 0;
        select_ddhal_unlock_cbs(ddcb, use_hel, is_exebuf)
    } else {
        (0, 0)
    };
    if data_cb != 0 && invoke_fn != 0 && !valid_callback(invoke_fn) {
        return DDERR_INVALIDPARAMS;
    }

    // Retail 0x180039636..0x180039723: validate/unlink lpRectList or clear lock bits 0x70.
    let rect_list = rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST);
    let held_win16 = if !rect_list.is_null() {
        if !accessible(rect_list, RECT_LIST_MIN_SIZE, false) {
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
        (rflags & ACCESSRECT_NOTHOLDINGWIN16LOCK) == 0
    } else {
        let gflags = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS);
        wr(
            surf_gbl,
            OFF_SURF_GBL_FLAGS,
            gflags & !DDRAWISURFGBL_LOCK_STATE_MASK,
        );
        (gflags & DDRAWISURFGBL_LOCKNOTHOLDINGWIN16LOCK) == 0
    };

    // Retail 0x180039741..0x180039752: decrement usage and device surface lock counts.
    wr(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, usage.wrapping_sub(1));
    let gbl_flags = rd::<u32>(surf_gbl, OFF_SURF_GBL_FLAGS);
    if (gbl_flags & DDRAWISURFGBL_SYSMEMREQUESTED) == 0 {
        let lock_cnt = rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT).wrapping_sub(1);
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

    // Retail 0x180039814..0x180039836 & 0x1800398f8..0x180039925: release Win16 lock count.
    if (dds_caps & DDSCAPS_VIDEOMEMORY) != 0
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

// ---------------------------------------------------------------------------
// Export 3: DSoundHelp (retail ord #7, RVA 0x3d840)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct WindowHookEntry {
    pid: u32,
    hwnd: usize,
    old_wndproc: usize,
    dsound_wndproc: usize,
    flags: u32,
}

fn hook_table() -> &'static Mutex<Vec<WindowHookEntry>> {
    static TABLE: OnceLock<Mutex<Vec<WindowHookEntry>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(Vec::new()))
}

fn dsound_subclass_handle() -> usize {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    *HANDLE.get_or_init(|| register_typed_host_wndproc(dsound_subclass_wndproc))
}

fn is_valid_wndproc_callback(proc_addr: usize) -> bool {
    if proc_addr == 0 {
        return true;
    }
    if resolve_typed_wndproc(proc_addr).is_some() {
        return true;
    }
    crate::has_guest_dispatcher()
        && valid_callback(proc_addr)
        && is_validated_guest_wndproc_target(proc_addr)
}

unsafe extern "win64" fn dsound_subclass_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hwnd_key = hwnd as usize;
    let snapshot = {
        let mut tbl = hook_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = tbl.iter().position(|e| e.hwnd == hwnd_key) else {
            return 0;
        };
        if msg == WM_NCDESTROY {
            tbl[pos].flags |= HOOK_FLAG_UNHOOK_NOW;
        }
        let entry = tbl[pos];
        if (entry.flags & HOOK_FLAG_UNHOOK_NOW) != 0
            && ((entry.flags & HOOK_FLAG_DEFERRED_FREE) != 0 || msg == WM_NCDESTROY)
        {
            tbl.remove(pos);
        }
        entry
    };

    if (snapshot.flags & HOOK_FLAG_UNHOOK_NOW) != 0 {
        KillTimer(hwnd, DDRAW_HOOK_TIMER_ID);
        SetWindowLongPtrA(hwnd, GWLP_WNDPROC, snapshot.old_wndproc as isize);
        return CallWindowProcA(snapshot.old_wndproc, hwnd, msg, wparam, lparam);
    }

    // Retail 0x18003dfad..0x18003dfbe: suppress WM_ACTIVATEAPP activation while iconic.
    if msg == WM_ACTIVATEAPP && IsIconic(hwnd) != FALSE && wparam != 0 {
        return 0;
    }

    // Retail 0x18003e028..0x18003e04d: notify DirectSound window procedure before forwarding.
    if (snapshot.flags & HOOK_FLAG_DSOUND) != 0 && snapshot.dsound_wndproc != 0 {
        let _ = CallWindowProcA(snapshot.dsound_wndproc, hwnd, msg, wparam, lparam);
    }

    // Retail 0x18003e05b..0x18003e072: forward to original saved window procedure.
    CallWindowProcA(snapshot.old_wndproc, hwnd, msg, wparam, lparam)
}

/// `HRESULT WINAPI DSoundHelp(HWND hWnd, WNDPROC lpWndProc, DWORD pid)`
pub unsafe extern "win64" fn DSoundHelp(h_wnd: HWND, lp_wnd_proc: usize, pid: u32) -> HRESULT {
    let subclass = dsound_subclass_handle();

    if h_wnd.is_null() {
        // Unhook path (retail 0x18003ebf1..0x18003ecc0).
        let candidate = {
            let mut tbl = hook_table().lock().unwrap_or_else(|e| e.into_inner());
            let Some(pos) = tbl.iter().position(|e| e.pid == pid) else {
                return DDERR_NOHWND;
            };
            tbl[pos].flags &= !HOOK_FLAG_DSOUND;
            tbl[pos].dsound_wndproc = 0;
            if (tbl[pos].flags & (HOOK_FLAG_DDRAW | HOOK_FLAG_DSOUND)) != 0 {
                return DD_OK;
            }
            tbl[pos]
        };

        let target_hwnd = candidate.hwnd as HWND;
        if IsWindow(target_hwnd) == FALSE {
            let mut tbl = hook_table().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = tbl
                .iter()
                .position(|e| e.pid == pid && e.hwnd == candidate.hwnd)
            {
                if (tbl[pos].flags & (HOOK_FLAG_DDRAW | HOOK_FLAG_DSOUND)) == 0 {
                    tbl.remove(pos);
                }
            }
            return DD_OK;
        }

        let cur_proc = GetWindowLongPtrA(target_hwnd, GWLP_WNDPROC) as usize;
        if cur_proc != subclass && cur_proc != candidate.old_wndproc {
            // Another subclass is currently installed above ours: defer cleanup until destroy.
            let mut tbl = hook_table().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = tbl
                .iter()
                .position(|e| e.pid == pid && e.hwnd == candidate.hwnd)
            {
                tbl[pos].flags |= HOOK_FLAG_DEFERRED_FREE;
            }
            return DD_OK;
        }

        let wnd_tid = GetWindowThreadProcessId(target_hwnd, null_mut());
        let cur_tid = GetCurrentThreadId();
        if wnd_tid != 0 && wnd_tid != cur_tid {
            // Cross-thread unhook (retail 0x18003ec70..0x18003ec86): defer to window's thread.
            {
                let mut tbl = hook_table().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = tbl
                    .iter()
                    .position(|e| e.pid == pid && e.hwnd == candidate.hwnd)
                {
                    tbl[pos].flags |= HOOK_FLAG_DEFERRED_FREE | HOOK_FLAG_UNHOOK_NOW;
                }
            }
            PostMessageA(target_hwnd, 0, 0, 0);
            return DD_OK;
        }

        KillTimer(target_hwnd, DDRAW_HOOK_TIMER_ID);
        SetWindowLongPtrA(target_hwnd, GWLP_WNDPROC, candidate.old_wndproc as isize);
        {
            let mut tbl = hook_table().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = tbl
                .iter()
                .position(|e| e.pid == pid && e.hwnd == candidate.hwnd)
            {
                if (tbl[pos].flags & (HOOK_FLAG_DDRAW | HOOK_FLAG_DSOUND)) == 0 {
                    tbl.remove(pos);
                }
            }
        }
        return DD_OK;
    }

    // Hook / update path (retail 0x18003ebd8..0x18003ebe7, 0x18003ecc5..0x18003ed7e).
    if IsWindow(h_wnd) == FALSE || !is_valid_wndproc_callback(lp_wnd_proc) {
        return DDERR_INVALIDPARAMS;
    }

    let hwnd_key = h_wnd as usize;
    {
        let mut tbl = hook_table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = tbl.iter_mut().find(|e| e.pid == pid) {
            if entry.hwnd != hwnd_key {
                return DDERR_HWNDALREADYSET;
            }
            entry.flags = (entry.flags | HOOK_FLAG_DSOUND)
                & !(HOOK_FLAG_DEFERRED_FREE | HOOK_FLAG_UNHOOK_NOW);
            entry.dsound_wndproc = lp_wnd_proc;
            return DD_OK;
        }
        if tbl.iter().any(|e| e.hwnd == hwnd_key) {
            return DDERR_INVALIDPARAMS;
        }
    }

    let old_proc = GetWindowLongPtrA(h_wnd, GWLP_WNDPROC) as usize;
    if old_proc == 0 {
        return DDERR_INVALIDPARAMS;
    }

    {
        let mut tbl = hook_table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = tbl.iter_mut().find(|e| e.pid == pid) {
            if entry.hwnd != hwnd_key {
                return DDERR_HWNDALREADYSET;
            }
            entry.flags = (entry.flags | HOOK_FLAG_DSOUND)
                & !(HOOK_FLAG_DEFERRED_FREE | HOOK_FLAG_UNHOOK_NOW);
            entry.dsound_wndproc = lp_wnd_proc;
            return DD_OK;
        }
        if tbl.iter().any(|e| e.hwnd == hwnd_key) {
            return DDERR_INVALIDPARAMS;
        }
        tbl.push(WindowHookEntry {
            pid,
            hwnd: hwnd_key,
            old_wndproc: old_proc,
            dsound_wndproc: lp_wnd_proc,
            flags: HOOK_FLAG_DSOUND,
        });
    }

    SetWindowLongPtrA(h_wnd, GWLP_WNDPROC, subclass as isize);
    DD_OK
}

// ---------------------------------------------------------------------------
// Native unit tests (must stay at bottom of file for win32-rt/build.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::class::{RegisterClassA, UnregisterClassA, WNDCLASS};
    use crate::user32::defproc::DefWindowProcA;
    use crate::user32::message::SendMessageA;
    use crate::user32::window::{CreateWindowExA, DestroyWindow, ShowWindow, SW_MINIMIZE};
    use crate::user32::{ws, TEST_SERIAL};
    use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};

    const DDERR_WASSTILLDRAWING: HRESULT = 0x8876_021Cu32 as i32;

    static MOCK_LOCK_CALLS: AtomicU32 = AtomicU32::new(0);
    static MOCK_UNLOCK_CALLS: AtomicU32 = AtomicU32::new(0);
    static MOCK_LAST_LOCK_CB: AtomicUsize = AtomicUsize::new(0);
    static MOCK_LAST_UNLOCK_CB: AtomicUsize = AtomicUsize::new(0);
    static MOCK_LOCK_HANDLED: AtomicU32 = AtomicU32::new(DDHAL_DRIVER_HANDLED);
    static MOCK_LOCK_RVAL: AtomicI32 = AtomicI32::new(DD_OK);
    static MOCK_LOCK_PTR: AtomicUsize = AtomicUsize::new(0x1234_5678);
    static MOCK_UNLOCK_HANDLED: AtomicU32 = AtomicU32::new(DDHAL_DRIVER_HANDLED);
    static MOCK_UNLOCK_RVAL: AtomicI32 = AtomicI32::new(DD_OK);

    unsafe extern "win64" fn mock_ddhal_lock(data: *mut DdHalLockData) -> u32 {
        MOCK_LOCK_CALLS.fetch_add(1, Ordering::SeqCst);
        let d = read_unaligned(data);
        MOCK_LAST_LOCK_CB.store(d.lock_cb, Ordering::SeqCst);
        let mut updated = d;
        updated.lp_surf_data = MOCK_LOCK_PTR.load(Ordering::SeqCst) as *mut c_void;
        updated.dd_rval = MOCK_LOCK_RVAL.load(Ordering::SeqCst);
        write_unaligned(data, updated);
        MOCK_LOCK_HANDLED.load(Ordering::SeqCst)
    }

    unsafe extern "win64" fn mock_ddhal_unlock(data: *mut DdHalUnlockData) -> u32 {
        MOCK_UNLOCK_CALLS.fetch_add(1, Ordering::SeqCst);
        let d = read_unaligned(data);
        MOCK_LAST_UNLOCK_CB.store(d.unlock_cb, Ordering::SeqCst);
        let mut updated = d;
        updated.dd_rval = MOCK_UNLOCK_RVAL.load(Ordering::SeqCst);
        write_unaligned(data, updated);
        MOCK_UNLOCK_HANDLED.load(Ordering::SeqCst)
    }

    fn reset_ddhal_mocks() {
        MOCK_LOCK_CALLS.store(0, Ordering::SeqCst);
        MOCK_UNLOCK_CALLS.store(0, Ordering::SeqCst);
        MOCK_LAST_LOCK_CB.store(0, Ordering::SeqCst);
        MOCK_LAST_UNLOCK_CB.store(0, Ordering::SeqCst);
        MOCK_LOCK_HANDLED.store(DDHAL_DRIVER_HANDLED, Ordering::SeqCst);
        MOCK_LOCK_RVAL.store(DD_OK, Ordering::SeqCst);
        MOCK_LOCK_PTR.store(0x1234_5678, Ordering::SeqCst);
        MOCK_UNLOCK_HANDLED.store(DDHAL_DRIVER_HANDLED, Ordering::SeqCst);
        MOCK_UNLOCK_RVAL.store(DD_OK, Ordering::SeqCst);
    }

    #[test]
    fn dd_internal_lock_unlock_unaligned_hal_hel_exebuf_and_guards() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Negative pointer guards.
            let mut out_bits: *mut c_void = null_mut();
            assert_eq!(
                DDInternalLock(null_mut(), &mut out_bits),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(
                DDInternalLock(0x100usize as *mut c_void, &mut out_bits),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(DDInternalUnlock(null_mut()), DDERR_INVALIDPARAMS);
            assert_eq!(
                DDInternalUnlock(0x100usize as *mut c_void),
                DDERR_INVALIDPARAMS
            );

            // Build unaligned (+1 byte) guest-style DDI structures.
            let mut raw_lcl = vec![0u8; SURF_LCL_MIN_SIZE + 8];
            let mut raw_more = vec![0u8; SURF_MORE_MIN_SIZE_LOCK + 8];
            let mut raw_gbl_block = vec![0u8; size_of::<usize>() + SURF_GBL_MIN_SIZE + 8];
            let mut raw_gbl_more = vec![0u8; SURF_GBL_MORE_MIN_SIZE + 8];
            let mut raw_dd_lcl = vec![0u8; DD_LCL_MIN_SIZE_LOCK + 8];
            let mut raw_dd_gbl = vec![0u8; DD_GBL_MIN_SIZE + 8];
            let mut raw_ddcb = vec![0u8; DDCB_MIN_SIZE + 8];
            let mut raw_bits = [0xA5u8; size_of::<*mut c_void>() + 4];

            let surf_lcl = raw_lcl.as_mut_ptr().add(1);
            let surf_more = raw_more.as_mut_ptr().add(1);
            let surf_gbl = raw_gbl_block.as_mut_ptr().add(1 + size_of::<usize>());
            let gbl_more = raw_gbl_more.as_mut_ptr().add(1);
            let dd_lcl = raw_dd_lcl.as_mut_ptr().add(1);
            let dd_gbl = raw_dd_gbl.as_mut_ptr().add(1);
            let ddcb = raw_ddcb.as_mut_ptr().add(1);
            let bits_ptr = raw_bits.as_mut_ptr().add(1).cast::<*mut c_void>();

            // Wire GET_LPDDRAWSURFACE_GBL_MORE(surf_gbl) at surf_gbl - 8.
            write_unaligned(surf_gbl.sub(size_of::<usize>()).cast::<*mut u8>(), gbl_more);
            wr(gbl_more, OFF_SURF_GBL_MORE_STAMP, u32::MAX);

            wr(surf_lcl, OFF_SURF_LCL_MORE, surf_more);
            wr(surf_lcl, OFF_SURF_LCL_GBL, surf_gbl);
            wr(surf_lcl, OFF_SURF_LCL_FLAGS, 0u32);
            wr(surf_lcl, OFF_SURF_LCL_CAPS, DDSCAPS_VIDEOMEMORY);

            wr(surf_more, OFF_SURF_MORE_DD_LCL, dd_lcl);
            wr(dd_lcl, OFF_DD_LCL_GBL, dd_gbl);
            wr(dd_lcl, OFF_DD_LCL_DDCB, ddcb);
            wr(dd_lcl, OFF_DD_LCL_HDD, 0xCAFE_BABEusize);
            wr(dd_gbl, OFF_DD_GBL_FLAGS, DDRAWI_DISPLAYDRV);

            let lock_fn = mock_ddhal_lock as *const () as usize;
            let unlock_fn = mock_ddhal_unlock as *const () as usize;
            let cb_tag_lock = 0x0011_2233usize;
            let cb_tag_unlock = 0x0044_5566usize;
            wr(ddcb, OFF_DDCB_HAL_SURF_LOCK, lock_fn);
            wr(ddcb, OFF_DDCB_CB_SURF_LOCK, cb_tag_lock);
            wr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, unlock_fn);
            wr(ddcb, OFF_DDCB_CB_SURF_UNLOCK, cb_tag_unlock);

            // Unlock before lock returns DDERR_NOTLOCKED and still bumps non-zero stamp (MAX -> 1).
            assert_eq!(DDInternalUnlock(surf_lcl.cast()), DDERR_NOTLOCKED);
            assert_eq!(rd::<u32>(gbl_more, OFF_SURF_GBL_MORE_STAMP), 1);

            // Lost surface rejected.
            wr(surf_lcl, OFF_SURF_LCL_FLAGS, DDRAWISURF_INVALID);
            assert_eq!(DDInternalLock(surf_lcl.cast(), bits_ptr), DDERR_SURFACELOST);
            wr(surf_lcl, OFF_SURF_LCL_FLAGS, 0u32);

            // Invalid callback pointer rejected without executing or leaking lock counts.
            wr(ddcb, OFF_DDCB_HAL_SURF_LOCK, 0x1234usize);
            assert_eq!(
                DDInternalLock(surf_lcl.cast(), bits_ptr),
                DDERR_INVALIDPARAMS
            );
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);
            wr(ddcb, OFF_DDCB_HAL_SURF_LOCK, lock_fn);

            // Positive HAL surface lock/unlock round-trip.
            reset_ddhal_mocks();
            assert_eq!(DDInternalLock(surf_lcl.cast(), bits_ptr), DD_OK);
            assert_eq!(MOCK_LOCK_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_LAST_LOCK_CB.load(Ordering::SeqCst), cb_tag_lock);
            assert_eq!(read_unaligned(bits_ptr) as usize, 0x1234_5678);
            assert_eq!(raw_bits[0], 0xA5);
            assert_eq!(raw_bits[1 + size_of::<*mut c_void>()], 0xA5);
            assert_eq!(rd::<usize>(dd_gbl, OFF_DD_GBL_HDD), 0xCAFE_BABE);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 1);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT), 1);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT), 1);

            // Second lock while held returns DDERR_SURFACEBUSY.
            assert_eq!(DDInternalLock(surf_lcl.cast(), bits_ptr), DDERR_SURFACEBUSY);

            // Invalid unlock callback pointer fails atomically without mutating lock counts.
            wr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, 0x1234usize);
            assert_eq!(DDInternalUnlock(surf_lcl.cast()), DDERR_INVALIDPARAMS);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 1);
            wr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, unlock_fn);
            wr(gbl_more, OFF_SURF_GBL_MORE_STAMP, 1u32);

            // Unlock clears counts, invokes HAL unlock, bumps contents stamp 1 -> 2.
            assert_eq!(DDInternalUnlock(surf_lcl.cast()), DD_OK);
            assert_eq!(MOCK_UNLOCK_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_LAST_UNLOCK_CB.load(Ordering::SeqCst), cb_tag_unlock);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT), 0);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT), 0);
            assert_eq!(rd::<u32>(gbl_more, OFF_SURF_GBL_MORE_STAMP), 2);

            // Driver NOTHANDLED writes sentinel 0x8000_0000 and rolls back counts.
            reset_ddhal_mocks();
            MOCK_LOCK_HANDLED.store(0, Ordering::SeqCst);
            assert_eq!(DDInternalLock(surf_lcl.cast(), bits_ptr), DDERR_SURFACEBUSY);
            assert_eq!(
                read_unaligned(bits_ptr) as usize,
                INVALID_LOCK_BITS_SENTINEL
            );
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT), 0);

            // Driver error (DDERR_WASSTILLDRAWING) propagates and rolls back counts.
            reset_ddhal_mocks();
            MOCK_LOCK_RVAL.store(DDERR_WASSTILLDRAWING, Ordering::SeqCst);
            assert_eq!(
                DDInternalLock(surf_lcl.cast(), bits_ptr),
                DDERR_WASSTILLDRAWING
            );
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);

            // HEL execute-buffer path with SYSMEMREQUESTED leaves dwSurfaceLockCount unchanged.
            reset_ddhal_mocks();
            wr(
                surf_lcl,
                OFF_SURF_LCL_CAPS,
                DDSCAPS_SYSTEMMEMORY | DDSCAPS_EXECUTEBUFFER,
            );
            wr(surf_gbl, OFF_SURF_GBL_FLAGS, DDRAWISURFGBL_SYSMEMREQUESTED);
            wr(ddcb, OFF_DDCB_HEL_EXEBUF_LOCK, lock_fn);
            wr(ddcb, OFF_DDCB_HEL_EXEBUF_UNLOCK, unlock_fn);
            assert_eq!(DDInternalLock(surf_lcl.cast(), bits_ptr), DD_OK);
            assert_eq!(MOCK_LAST_LOCK_CB.load(Ordering::SeqCst), lock_fn);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 1);
            assert_eq!(rd::<u32>(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT), 0);
            assert_eq!(DDInternalUnlock(surf_lcl.cast()), DD_OK);
            assert_eq!(MOCK_LAST_UNLOCK_CB.load(Ordering::SeqCst), unlock_fn);
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);

            // lpRectList validation on unlock: multi-entry -> INVALIDRECT, wrong owner -> NOTLOCKED.
            let mut rect1 = [0u8; RECT_LIST_MIN_SIZE];
            let mut rect2 = [0u8; RECT_LIST_MIN_SIZE];
            wr(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, 1u32);
            wr(rect1.as_mut_ptr(), OFF_RECT_LIST_LINK, rect2.as_mut_ptr());
            wr(rect1.as_mut_ptr(), OFF_RECT_LIST_OWNER, dd_lcl);
            wr(surf_gbl, OFF_SURF_GBL_RECT_LIST, rect1.as_mut_ptr());
            assert_eq!(DDInternalUnlock(surf_lcl.cast()), DDERR_INVALIDRECT);

            wr(rect1.as_mut_ptr(), OFF_RECT_LIST_LINK, null_mut::<u8>());
            wr(rect1.as_mut_ptr(), OFF_RECT_LIST_OWNER, dd_lcl.add(4));
            assert_eq!(DDInternalUnlock(surf_lcl.cast()), DDERR_NOTLOCKED);

            wr(rect1.as_mut_ptr(), OFF_RECT_LIST_OWNER, dd_lcl);
            assert_eq!(DDInternalUnlock(surf_lcl.cast()), DD_OK);
            assert!(rd::<*mut u8>(surf_gbl, OFF_SURF_GBL_RECT_LIST).is_null());
            assert_eq!(rd::<u32>(surf_gbl, OFF_SURF_GBL_USAGE_COUNT), 0);
        }
    }

    static BASE_CALLS: AtomicU32 = AtomicU32::new(0);
    static DSOUND_CALLS: AtomicU32 = AtomicU32::new(0);
    static DSOUND_LAST_MSG: AtomicU32 = AtomicU32::new(0);
    static EXTRA_SUB_OLD: AtomicUsize = AtomicUsize::new(0);
    static EXTRA_SUB_CALLS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn base_test_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == 0x0400 + 77 {
            BASE_CALLS.fetch_add(1, Ordering::SeqCst);
            return 0x5151;
        }
        if msg == WM_ACTIVATEAPP {
            BASE_CALLS.fetch_add(1, Ordering::SeqCst);
            return 0x7777;
        }
        DefWindowProcA(hwnd, msg, wparam, lparam)
    }

    unsafe extern "win64" fn dsound_test_wndproc(
        _hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        _lparam: LPARAM,
    ) -> LRESULT {
        if msg == 0x0400 + 77 || msg == WM_ACTIVATEAPP {
            DSOUND_CALLS.fetch_add(1, Ordering::SeqCst);
            DSOUND_LAST_MSG.store(msg, Ordering::SeqCst);
        }
        0
    }

    unsafe extern "win64" fn extra_top_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == 0x0400 + 77 {
            EXTRA_SUB_CALLS.fetch_add(1, Ordering::SeqCst);
        }
        CallWindowProcA(
            EXTRA_SUB_OLD.load(Ordering::SeqCst),
            hwnd,
            msg,
            wparam,
            lparam,
        )
    }

    #[test]
    fn dsound_help_subclasses_forwards_suppresses_iconic_and_unhooks_cleanly() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            BASE_CALLS.store(0, Ordering::SeqCst);
            DSOUND_CALLS.store(0, Ordering::SeqCst);
            DSOUND_LAST_MSG.store(0, Ordering::SeqCst);
            EXTRA_SUB_CALLS.store(0, Ordering::SeqCst);

            let pid1 = 0x5101u32;
            let pid2 = 0x5102u32;
            assert_eq!(DSoundHelp(null_mut(), 0, pid1), DDERR_NOHWND);
            assert_eq!(
                DSoundHelp(0xdeadusize as HWND, 0, pid1),
                DDERR_INVALIDPARAMS
            );

            let cls_name = b"DdRetail51TestCls\0";
            let base_handle = register_typed_host_wndproc(base_test_wndproc);
            let ds_handle = register_typed_host_wndproc(dsound_test_wndproc);
            let top_handle = register_typed_host_wndproc(extra_top_wndproc);

            let wc = WNDCLASS {
                style: 0,
                wndproc: base_handle,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls_name.as_ptr() as usize,
            };
            assert_ne!(RegisterClassA(&wc), 0);

            let h1 = CreateWindowExA(
                0,
                cls_name.as_ptr(),
                b"W1\0".as_ptr(),
                ws::POPUP | ws::VISIBLE,
                0,
                0,
                64,
                64,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            let h2 = CreateWindowExA(
                0,
                cls_name.as_ptr(),
                b"W2\0".as_ptr(),
                ws::POPUP | ws::VISIBLE,
                0,
                0,
                64,
                64,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!h1.is_null() && !h2.is_null());

            // Unauthorized non-null callback address rejected.
            assert_eq!(DSoundHelp(h1, 0x1234, pid1), DDERR_INVALIDPARAMS);

            // Hook h1 under pid1.
            assert_eq!(DSoundHelp(h1, ds_handle, pid1), DD_OK);
            assert_eq!(
                GetWindowLongPtrA(h1, GWLP_WNDPROC) as usize,
                dsound_subclass_handle()
            );

            // Duplicate pid with different HWND -> DDERR_HWNDALREADYSET; duplicate HWND -> INVALIDPARAMS.
            assert_eq!(DSoundHelp(h2, ds_handle, pid1), DDERR_HWNDALREADYSET);
            assert_eq!(DSoundHelp(h1, ds_handle, pid2), DDERR_INVALIDPARAMS);

            // Creating the visible windows also delivered WM_ACTIVATEAPP.
            BASE_CALLS.store(0, Ordering::SeqCst);
            // Custom message reaches both DSound callback and base WNDPROC.
            assert_eq!(SendMessageA(h1, 0x0400 + 77, 1, 2), 0x5151);
            assert_eq!(DSOUND_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(BASE_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(DSOUND_LAST_MSG.load(Ordering::SeqCst), 0x0400 + 77);

            // Iconic WM_ACTIVATEAPP(TRUE) is suppressed (returns 0 without forwarding).
            ShowWindow(h1, SW_MINIMIZE);
            assert_eq!(SendMessageA(h1, WM_ACTIVATEAPP, 1, 0), 0);
            assert_eq!(DSOUND_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(BASE_CALLS.load(Ordering::SeqCst), 1);

            // Same-thread unhook restores base_handle and stops DSound callback delivery.
            assert_eq!(DSoundHelp(null_mut(), 0, pid1), DD_OK);
            assert_eq!(GetWindowLongPtrA(h1, GWLP_WNDPROC) as usize, base_handle);
            assert_eq!(DSoundHelp(null_mut(), 0, pid1), DDERR_NOHWND);
            assert_eq!(SendMessageA(h1, 0x0400 + 77, 3, 4), 0x5151);
            assert_eq!(DSOUND_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(BASE_CALLS.load(Ordering::SeqCst), 2);

            // Stacked subclass above DSoundHelp defers unlink until WM_NCDESTROY while
            // immediately silencing DSound notifications.
            assert_eq!(DSoundHelp(h2, ds_handle, pid2), DD_OK);
            let prev = SetWindowLongPtrA(h2, GWLP_WNDPROC, top_handle as isize) as usize;
            EXTRA_SUB_OLD.store(prev, Ordering::SeqCst);
            assert_eq!(DSoundHelp(null_mut(), 0, pid2), DD_OK);
            assert_eq!(SendMessageA(h2, 0x0400 + 77, 5, 6), 0x5151);
            assert_eq!(EXTRA_SUB_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(DSOUND_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(BASE_CALLS.load(Ordering::SeqCst), 3);

            DestroyWindow(h2);
            assert_eq!(DSoundHelp(null_mut(), 0, pid2), DDERR_NOHWND);
            DestroyWindow(h1);
            UnregisterClassA(cls_name.as_ptr(), null_mut());
        }
    }
}
