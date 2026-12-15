//! Guest-local DirectComposition shared-visual consumers (`win32u.dll`) backed
//! by `share286` `MIL_RESOURCE_TYPE_VISUAL` (`0xb5`) handles and integrated
//! directly into `dwmapi::thumbnail`'s `THUMBNAILS` table (`PrintWindow` and
//! virtual-desktop composition) and `deleted278` channel deletion lifecycles.
//!
//! # Implemented exports (3 `win32u.dll` syscalls)
//! - `NtDCompositionRegisterThumbnailVisual(hwnd_destination, hwnd_source, flags, thumb_flags, rc_destination, rc_source, opacity, thumbnail_id, shared_visual_handle) -> NTSTATUS`
//! - `NtDCompositionRegisterVirtualDesktopVisual(hwnd_destination, thumbnail_id, shared_visual_handle) -> NTSTATUS`
//! - `NtDCompositionSetChildRootVisual(hwnd, shared_visual_handle) -> NTSTATUS`
//!
//! # Primary factual ABI & semantics evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 binaries and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kbase.sys` + `win32kbase_26100.pdb`,
//!   `win32kfull.sys` + `win32kfull_26100.pdb`, `win32u.dll` (`26100`, `22621`, `22000`),
//!   Windows 10 `10.0.17763.802` `win32kbase.sys`, and retail `dwmapi.dll`:
//!   - `NtDCompositionRegisterThumbnailVisual` (`26100` RVA `0x5c1f0..0x5c516`,
//!     `17763` RVA `0x2de0..0x3080`; `win32u.dll` `26100` ord `45` RVA `0x38d0`
//!     ssn `0x1133`, `22621` ord `43` RVA `0x3b40` ssn `0x1135`, `17763` ord `36`
//!     RVA `0x1710` ssn `0x1038`; called by `dwmapi.dll!#147` at `0x7458`):
//!     9 Win64 arguments. Probes `*thumbnail_id` (`u64`, 8B), `*rc_destination`
//!     (`RECT`, 16B), and `*rc_source` (`RECT`, 16B) unconditionally under SEH
//!     (`STATUS_INVALID_PARAMETER` `0xC000000D` on fault). Unpacks `flags` bits:
//!     bit `0` = desktop source (`dwmapi!#147` `0x74f0` requires `hwnd_source == NULL`),
//!     bit `1` = layered flag (unsupported here -> `STATUS_NOT_SUPPORTED`),
//!     bit `2` = `fVisible` (`0x5c304`), bit `3` = `fSourceClientAreaOnly` (`0x5c314`).
//!     Validates `(thumb_flags & 0x9) == 0x9`, `rc_source` ordering when
//!     `thumb_flags & 2 != 0`, `rc_destination` ordering with `left == 0 && top == 0`
//!     (`0x5c3ad..0x5c3c3`), and `(hwnd_destination as u16) != (hwnd_source as u16)`
//!     (`0x5c3c9`). Resolves `shared_visual_handle` via
//!     `DirectComposition::ResourceObject::ResolveHandle` (`0xab91c`:
//!     `STATUS_INVALID_HANDLE` / `STATUS_OBJECT_TYPE_MISMATCH`), requires
//!     `[obj+0x24] == 0xb5` (`MIL_RESOURCE_TYPE_VISUAL`, `0x5c405`, else
//!     `STATUS_INVALID_PARAMETER`), and dispatches `DwmAsyncRegisterSharedThumbnailVisual`
//!     (`win32kfull` `0x22ce44`).
//!   - `NtDCompositionRegisterVirtualDesktopVisual` (`26100` RVA `0x190e80..0x190fcd`,
//!     `17763` RVA `0x16dbf0..0x16dced`; `win32u.dll` `26100` ord `46` RVA `0x38f0`
//!     ssn `0x1134`, `22621` ord `44` RVA `0x3b60` ssn `0x1136`; called by
//!     `dwmapi.dll!#163` at `0x891f`):
//!     3 Win64 arguments. Probes `*thumbnail_id` (`u64`, 8B) under SEH
//!     (`STATUS_INVALID_PARAMETER` on fault), resolves `shared_visual_handle` via
//!     `ResourceObject::ResolveHandle` (`0xab91c`), requires `[obj+0x24] == 0xb5`
//!     (`0x190f17`), and dispatches `DwmAsyncRegisterSharedVirtualDesktopVisual`
//!     (`win32kfull` `0x25a120`).
//!   - `NtDCompositionSetChildRootVisual` (`26100` RVA `0x239a50..0x239b55`,
//!     `17763` RVA `0x16dd00..0x16ddc1`; `win32u.dll` `26100` ord `52` RVA `0x39b0`
//!     ssn `0x113a`, `22621` ord `50` RVA `0x3c20` ssn `0x113c`; called by
//!     `dwmapi.dll!#166` at `0x13327`):
//!     2 Win64 arguments. When `shared_visual_handle != NULL`, resolves
//!     `ResourceObject::ResolveHandle` (`0xab91c`), requires `[obj+0x24] == 0xb5`
//!     (`0x239a9d`), and dispatches `DwmAsyncSetChildRootVisual` (`win32kfull`
//!     `0x314780`); `NULL` detaches any child root visual on `hwnd`.
//!
//! # Lock ordering
//! `composition::resource_transaction()` strictly precedes `THUMBNAILS` and
//! `CHILD_ROOTS`. Window queries (`live_window`, `Window::data`) and object
//! drops (`VisualReaderLease`, `Thumbnail`, `ChildRootBinding`) never execute
//! while holding `THUMBNAILS` or `CHILD_ROOTS`.

use super::composition;
use super::share286::{self, SharedResourceObject, MIL_RESOURCE_TYPE_VISUAL};
use crate::kernel32::memory;
use crate::misc::dwmapi;
use crate::misc::dwmapi::thumbnail::{self, Endpoint, Options};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_SUCCESS,
};
use crate::types::{HANDLE, HWND, NTSTATUS};
use crate::user32::{window, RECT};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const MAX_CHILD_ROOTS: usize = 4096;

const DWM_TNP_RECTDESTINATION: u32 = 0x0000_0001;
const DWM_TNP_RECTSOURCE: u32 = 0x0000_0002;
const DWM_TNP_OPACITY: u32 = 0x0000_0004;
const DWM_TNP_VISIBLE: u32 = 0x0000_0008;
const DWM_TNP_SOURCECLIENTAREAONLY: u32 = 0x0000_0010;
const DWM_TNP_PUBLIC_MASK: u32 = 0x0000_001f;
const DWM_TNP_PRIVATE_3D_MASK: u32 = 0x0c00_0000;

const FLAG_DESKTOP_SOURCE: u32 = 0x0000_0001;
const FLAG_LAYERED: u32 = 0x0000_0002;
const FLAG_VISIBLE: u32 = 0x0000_0004;
const FLAG_CLIENT_ONLY: u32 = 0x0000_0008;
const FLAG_KNOWN_MASK: u32 =
    FLAG_DESKTOP_SOURCE | FLAG_LAYERED | FLAG_VISIBLE | FLAG_CLIENT_ONLY;

#[inline]
fn guest_readable(ptr: *const u8, len: usize) -> bool {
    let addr = ptr as usize;
    addr != 0
        && addr.checked_add(len).is_some()
        && memory::guest_io_accessible(addr, len, false)
}

unsafe fn read_guest_bytes<const N: usize>(ptr: *const u8) -> Option<[u8; N]> {
    if !guest_readable(ptr, N) {
        return None;
    }
    let mut buf = [0u8; N];
    match memory::allocation_generation(ptr as usize) {
        Some(id) => memory::read_guest_io_generation(ptr, &mut buf, id).ok()?,
        None => memory::read_guest_io_bytes(ptr, &mut buf).ok()?,
    }
    Some(buf)
}

unsafe fn read_guest_u64(ptr: *const u64) -> Option<u64> {
    Some(u64::from_le_bytes(read_guest_bytes::<8>(ptr.cast())?))
}

pub(super) unsafe fn read_guest_rect(ptr: *const RECT) -> Option<RECT> {
    let raw = read_guest_bytes::<16>(ptr.cast())?;
    let left = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let top = i32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let right = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let bottom = i32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
    Some(RECT::new(left, top, right, bottom))
}

/// Exclusive `0xb5` (`CVisualTargetMarshaler`) reader lease serialized with
/// `composition::resource_transaction()`.
pub(crate) struct VisualReaderLease {
    obj: Arc<SharedResourceObject>,
    previous_reader: u32,
    held: AtomicBool,
}

impl VisualReaderLease {
    /// Caller must hold `composition::resource_transaction()`.
    fn acquire_locked(obj: Arc<SharedResourceObject>) -> Result<Self, NTSTATUS> {
        let previous_reader = obj.try_claim_reader().ok_or(STATUS_ACCESS_DENIED)?;
        Ok(Self {
            obj,
            previous_reader,
            held: AtomicBool::new(true),
        })
    }

    fn obj_id(&self) -> u64 {
        self.obj.id()
    }

    pub(crate) fn active(&self) -> bool {
        self.held.load(Ordering::Acquire)
    }

    /// Caller must hold `composition::resource_transaction()`.
    fn rollback_locked(&self) {
        if self.held.load(Ordering::Acquire) {
            self.obj.rollback_reader(self.previous_reader);
            self.held.store(false, Ordering::Release);
        }
    }

    /// Caller must hold `composition::resource_transaction()`.
    fn release_locked(&self) {
        if self.held.load(Ordering::Acquire) {
            self.obj.release_reader();
            self.held.store(false, Ordering::Release);
        }
    }

    /// Releases the reader lease outside any registry lock or resource transaction.
    pub(crate) fn release(&self) {
        if !self.held.load(Ordering::Acquire) {
            return;
        }
        let _resources = composition::resource_transaction();
        self.release_locked();
    }
}

impl Drop for VisualReaderLease {
    fn drop(&mut self) {
        if *self.held.get_mut() {
            let _resources = composition::resource_transaction();
            self.release_locked();
        }
    }
}

struct ChildRootBinding {
    identity: u64,
    owner: Weak<window::Window>,
    lease: VisualReaderLease,
}

static CHILD_ROOTS: LazyLock<Mutex<HashMap<usize, ChildRootBinding>>> =
    LazyLock::new(Default::default);

fn next_child_root_identity() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn drain_dead_child_roots(roots: &mut HashMap<usize, ChildRootBinding>) -> Vec<ChildRootBinding> {
    let dead: Vec<usize> = roots
        .iter()
        .filter_map(|(&hwnd, entry)| (entry.owner.strong_count() == 0).then_some(hwnd))
        .collect();
    let mut retired = Vec::with_capacity(dead.len());
    for hwnd in dead {
        if let Some(entry) = roots.remove(&hwnd) {
            retired.push(entry);
        }
    }
    retired
}

fn register_direct_visual(
    thumb_id: u64,
    dest: Endpoint,
    dest_win: Arc<window::Window>,
    source: Endpoint,
    src_win: Option<Arc<window::Window>>,
    options: Options,
    desktop: bool,
    obj: Arc<SharedResourceObject>,
) -> NTSTATUS {
    let Ok(key) = usize::try_from(thumb_id) else {
        return STATUS_INVALID_PARAMETER;
    };
    if key == 0 {
        return STATUS_INVALID_PARAMETER;
    }

    let _tx = composition::resource_transaction();
    let retired1 = thumbnail::prune_dead_thumbnails();
    retired1.for_each_lease(|lease| lease.release_locked());

    if let Err(st) = thumbnail::preflight_direct_id(key) {
        drop(_tx);
        drop(retired1);
        return st;
    }

    let lease = match VisualReaderLease::acquire_locked(obj) {
        Ok(lease) => Arc::new(lease),
        Err(st) => {
            drop(_tx);
            drop(retired1);
            return st;
        }
    };

    let (identity, retired2) = match thumbnail::insert_direct_thumbnail(
        key,
        dest.clone(),
        source.clone(),
        options,
        desktop,
        Arc::clone(&lease),
    ) {
        Ok(ok) => ok,
        Err(err) => {
            err.retired.for_each_lease(|l| l.release_locked());
            lease.rollback_locked();
            drop(_tx);
            let status = err.status;
            drop(err);
            drop(retired1);
            drop(lease);
            return status;
        }
    };
    retired2.for_each_lease(|l| l.release_locked());

    // Re-check endpoint liveness strictly outside THUMBNAILS to close races with DestroyWindow.
    if !dest.valid() || !source.valid() {
        let rolled_back = thumbnail::rollback_direct_if_identity(key, identity);
        if rolled_back.is_some() {
            lease.rollback_locked();
        }
        drop(_tx);
        drop(rolled_back);
        drop(retired2);
        drop(retired1);
        drop(lease);
        return STATUS_INVALID_PARAMETER;
    }

    drop(_tx);
    drop(retired2);
    drop(retired1);
    drop(lease);

    if let Some(src_win) = src_win {
        thumbnail::request_iconic_for_direct(&dest_win, &src_win, options);
    }
    STATUS_SUCCESS
}

/// Registers a guest-local shared thumbnail visual (`win32kbase!NtDCompositionRegisterThumbnailVisual`,
/// `26100` RVA `0x5c1f0`, `17763` RVA `0x2de0`).
///
/// Consumes a `share286` `MIL_RESOURCE_TYPE_VISUAL` (`0xb5`) handle, claims its
/// exclusive single-reader lease under `composition::resource_transaction()`,
/// and registers the thumbnail in `dwmapi::thumbnail`'s `THUMBNAILS` table
/// under `*thumbnail_id`.
pub unsafe extern "win64" fn NtDCompositionRegisterThumbnailVisual(
    hwnd_destination: HWND,
    hwnd_source: HWND,
    flags: u32,
    thumb_flags: u32,
    rc_destination: *const RECT,
    rc_source: *const RECT,
    opacity: u8,
    thumbnail_id: *const u64,
    shared_visual_handle: HANDLE,
) -> NTSTATUS {
    let Some(thumb_id) = read_guest_u64(thumbnail_id) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(dst_rect) = read_guest_rect(rc_destination) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(src_rect) = read_guest_rect(rc_source) else {
        return STATUS_INVALID_PARAMETER;
    };

    if (flags & !FLAG_KNOWN_MASK) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if (flags & FLAG_LAYERED) != 0 {
        return STATUS_NOT_SUPPORTED;
    }

    if (thumb_flags & (DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE))
        != (DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE)
        || (thumb_flags & !(DWM_TNP_PUBLIC_MASK | DWM_TNP_PRIVATE_3D_MASK)) != 0
        || (thumb_flags & DWM_TNP_PRIVATE_3D_MASK) == DWM_TNP_PRIVATE_3D_MASK
    {
        return STATUS_INVALID_PARAMETER;
    }
    if (thumb_flags & DWM_TNP_PRIVATE_3D_MASK) != 0 {
        return STATUS_NOT_SUPPORTED;
    }

    if (thumb_flags & DWM_TNP_RECTSOURCE) != 0
        && (src_rect.left < 0 || src_rect.top < 0 || !thumbnail::valid_region(src_rect))
    {
        return STATUS_INVALID_PARAMETER;
    }

    if dst_rect.left != 0 || dst_rect.top != 0 || !thumbnail::valid_region(dst_rect) {
        return STATUS_INVALID_PARAMETER;
    }

    let source_is_desktop = (flags & FLAG_DESKTOP_SOURCE) != 0;
    if source_is_desktop {
        if !hwnd_source.is_null() && hwnd_source as usize != window::DESKTOP_HWND {
            return STATUS_INVALID_PARAMETER;
        }
        if (thumb_flags & (DWM_TNP_RECTSOURCE | DWM_TNP_SOURCECLIENTAREAONLY)) != 0 {
            return STATUS_NOT_SUPPORTED;
        }
    } else if (hwnd_destination as usize as u16) == (hwnd_source as usize as u16)
        || hwnd_destination == hwnd_source
    {
        return STATUS_INVALID_PARAMETER;
    }

    let obj = match share286::resolve_shared_handle(shared_visual_handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    if obj.resource_type() != MIL_RESOURCE_TYPE_VISUAL {
        return STATUS_INVALID_PARAMETER;
    }

    if thumb_id == 0 {
        return STATUS_INVALID_PARAMETER;
    }

    let (dest, dest_win) = match Endpoint::capture_guest_top_level(hwnd_destination) {
        Ok(pair) => pair,
        Err(status) => return status,
    };

    let (source, src_win) = if source_is_desktop {
        (Endpoint::desktop(), None)
    } else {
        let (src, win) = match Endpoint::capture_guest_top_level(hwnd_source) {
            Ok(pair) => pair,
            Err(status) => return status,
        };
        (src, Some(win))
    };

    let options = Options {
        destination: Some(dst_rect),
        source: ((thumb_flags & DWM_TNP_RECTSOURCE) != 0).then_some(src_rect),
        opacity: if (thumb_flags & DWM_TNP_OPACITY) != 0 {
            opacity
        } else {
            255
        },
        visible: (flags & FLAG_VISIBLE) != 0,
        client_only: (thumb_flags & DWM_TNP_SOURCECLIENTAREAONLY) != 0
            && (flags & FLAG_CLIENT_ONLY) != 0,
    };

    register_direct_visual(
        thumb_id,
        dest,
        dest_win,
        source,
        src_win,
        options,
        source_is_desktop,
        obj,
    )
}

/// Registers a guest-local shared virtual desktop visual
/// (`win32kbase!NtDCompositionRegisterVirtualDesktopVisual`, `26100` RVA `0x190e80`,
/// `17763` RVA `0x16dbf0`).
///
/// Consumes a `share286` `MIL_RESOURCE_TYPE_VISUAL` (`0xb5`) handle, claims its
/// exclusive single-reader lease under `composition::resource_transaction()`,
/// and registers a virtual-desktop thumbnail in `dwmapi::thumbnail`'s
/// `THUMBNAILS` table under `*thumbnail_id`.
pub unsafe extern "win64" fn NtDCompositionRegisterVirtualDesktopVisual(
    hwnd_destination: HWND,
    thumbnail_id: *const u64,
    shared_visual_handle: HANDLE,
) -> NTSTATUS {
    let Some(thumb_id) = read_guest_u64(thumbnail_id) else {
        return STATUS_INVALID_PARAMETER;
    };

    let obj = match share286::resolve_shared_handle(shared_visual_handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    if obj.resource_type() != MIL_RESOURCE_TYPE_VISUAL {
        return STATUS_INVALID_PARAMETER;
    }

    if thumb_id == 0 {
        return STATUS_INVALID_PARAMETER;
    }

    let (dest, dest_win) = match Endpoint::capture_guest_top_level(hwnd_destination) {
        Ok(pair) => pair,
        Err(status) => return status,
    };

    register_direct_visual(
        thumb_id,
        dest,
        dest_win,
        Endpoint::desktop(),
        None,
        Options::default(),
        true,
        obj,
    )
}

/// Attaches or detaches a `share286` `MIL_RESOURCE_TYPE_VISUAL` (`0xb5`) handle
/// as a live guest window's child root visual (`win32kbase!NtDCompositionSetChildRootVisual`,
/// `26100` RVA `0x239a50`, `17763` RVA `0x16dd00`).
///
/// Non-null handles must resolve to a `0xb5` `SharedResourceObject` and acquire
/// its exclusive single-reader lease (idempotent when rebinding the same object
/// on the same window). `NULL` detaches any bound visual and releases its lease.
pub unsafe extern "win64" fn NtDCompositionSetChildRootVisual(
    hwnd: HWND,
    shared_visual_handle: HANDLE,
) -> NTSTATUS {
    let new_obj = if shared_visual_handle.is_null() {
        None
    } else {
        let obj = match share286::resolve_shared_handle(shared_visual_handle) {
            Ok(obj) => obj,
            Err(status) => return status,
        };
        if obj.resource_type() != MIL_RESOURCE_TYPE_VISUAL {
            return STATUS_INVALID_PARAMETER;
        }
        Some(obj)
    };

    if hwnd as usize == window::DESKTOP_HWND {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(win) = dwmapi::live_window(hwnd) else {
        return STATUS_INVALID_PARAMETER;
    };
    if win.data().native {
        return STATUS_NOT_SUPPORTED;
    }

    let _tx = composition::resource_transaction();
    match new_obj {
        None => {
            let (removed, retired) = {
                let mut roots = CHILD_ROOTS.lock().unwrap_or_else(|e| e.into_inner());
                let retired = drain_dead_child_roots(&mut roots);
                let removed = roots.remove(&win.hwnd);
                (removed, retired)
            };
            for entry in &retired {
                entry.lease.release_locked();
            }
            if let Some(entry) = &removed {
                entry.lease.release_locked();
            }
            drop(_tx);
            drop(removed);
            drop(retired);
            STATUS_SUCCESS
        }
        Some(obj) => {
            let (same, full, retired) = {
                let mut roots = CHILD_ROOTS.lock().unwrap_or_else(|e| e.into_inner());
                let retired = drain_dead_child_roots(&mut roots);
                let same = roots.get(&win.hwnd).is_some_and(|existing| {
                    existing.owner.as_ptr() == Arc::as_ptr(&win)
                        && existing.lease.obj_id() == obj.id()
                });
                let full = !same
                    && !roots.contains_key(&win.hwnd)
                    && roots.len() >= MAX_CHILD_ROOTS;
                (same, full, retired)
            };
            for entry in &retired {
                entry.lease.release_locked();
            }
            if same {
                let still_live = dwmapi::live_window(hwnd)
                    .is_some_and(|w| Arc::as_ptr(&w) == Arc::as_ptr(&win));
                if !still_live {
                    let removed = {
                        let mut roots = CHILD_ROOTS.lock().unwrap_or_else(|e| e.into_inner());
                        if roots
                            .get(&win.hwnd)
                            .is_some_and(|b| b.owner.as_ptr() == Arc::as_ptr(&win))
                        {
                            roots.remove(&win.hwnd)
                        } else {
                            None
                        }
                    };
                    if let Some(entry) = &removed {
                        entry.lease.release_locked();
                    }
                    drop(_tx);
                    drop(removed);
                    drop(retired);
                    return STATUS_INVALID_PARAMETER;
                }
                drop(_tx);
                drop(retired);
                return STATUS_SUCCESS;
            }
            if full {
                drop(_tx);
                drop(retired);
                return STATUS_NO_MEMORY;
            }

            let lease = match VisualReaderLease::acquire_locked(obj) {
                Ok(lease) => lease,
                Err(st) => {
                    drop(_tx);
                    drop(retired);
                    return st;
                }
            };

            let identity = next_child_root_identity();
            let binding = ChildRootBinding {
                identity,
                owner: Arc::downgrade(&win),
                lease,
            };
            let insert_res = {
                let mut roots = CHILD_ROOTS.lock().unwrap_or_else(|e| e.into_inner());
                if !roots.contains_key(&win.hwnd) && roots.len() >= MAX_CHILD_ROOTS {
                    Err(binding)
                } else {
                    Ok(roots.insert(win.hwnd, binding))
                }
            };
            let old = match insert_res {
                Ok(old) => old,
                Err(rejected) => {
                    rejected.lease.rollback_locked();
                    drop(_tx);
                    drop(rejected);
                    drop(retired);
                    return STATUS_NO_MEMORY;
                }
            };

            // Re-check window liveness outside CHILD_ROOTS to close races with DestroyWindow.
            let still_live = dwmapi::live_window(hwnd)
                .is_some_and(|w| Arc::as_ptr(&w) == Arc::as_ptr(&win));
            if !still_live {
                let rolled_back = {
                    let mut roots = CHILD_ROOTS.lock().unwrap_or_else(|e| e.into_inner());
                    if roots.get(&win.hwnd).is_some_and(|b| b.identity == identity) {
                        roots.remove(&win.hwnd)
                    } else {
                        None
                    }
                };
                if let Some(entry) = &rolled_back {
                    entry.lease.rollback_locked();
                }
                if let Some(prev) = &old {
                    prev.lease.release_locked();
                }
                drop(_tx);
                drop(rolled_back);
                drop(old);
                drop(retired);
                return STATUS_INVALID_PARAMETER;
            }

            if let Some(prev) = &old {
                prev.lease.release_locked();
            }
            drop(_tx);
            drop(old);
            drop(retired);
            STATUS_SUCCESS
        }
    }
}

/// Tears down any child root visual bound to `hwnd` and releases its `0xb5`
/// reader lease. Thumbnail teardown runs via `dwmapi::thumbnail::forget_window`.
pub(crate) fn forget_window(hwnd: usize) {
    let removed = {
        CHILD_ROOTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&hwnd)
    };
    if let Some(binding) = removed {
        binding.lease.release();
        drop(binding);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::process::GetCurrentProcessId;
    use crate::kernel32::threads::{CloseHandle, CreateEventW};
    use crate::misc::dwmapi::{
        DwmInvalidateIconicBitmaps, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail,
        DwmSetIconicThumbnail, DwmSetWindowAttribute, DwmUnregisterThumbnail,
        DwmUpdateThumbnailProperties,
    };
    use crate::misc::gdi32 as gdi;
    use crate::misc::win32u::{batch132, dcomp52, dconn, deleted278};
    use crate::ntdll::{STATUS_INVALID_HANDLE, STATUS_OBJECT_TYPE_MISMATCH};
    use crate::teb;
    use crate::types::{BOOL, E_INVALIDARG, E_NOTIMPL, FALSE, HRESULT, LPCWSTR, S_OK, TRUE};
    use crate::user32::{
        class, cursor, defproc, misc, register_typed_host_wndproc, wm, ws, LPARAM, LRESULT, WPARAM,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize};

    const PAGE_STRIDE: usize = 0x4000;
    const PW_CLIENTONLY: u32 = 1;
    const DWMWA_FORCE_ICONIC_REPRESENTATION: u32 = 7;
    const DWMWA_HAS_ICONIC_BITMAP: u32 = 10;
    const DWMWA_CLOAK: u32 = 13;

    const CMD_CREATE_RESOURCE: u32 = 2;
    const CMD_OPEN_SHARED_RESOURCE: u32 = 3;
    const CMD_RELEASE_RESOURCE: u32 = 4;
    const CMD_OPEN_SHARED_RESOURCE_HANDLE: u32 = 9;
    const CMD_SET_DELETED_TAG: u32 = 19;
    const CMD_ADD_VISUAL_CHILD: u32 = 20;
    const CMD_REMOVE_VISUAL_CHILD: u32 = 23;

    #[repr(C, packed)]
    #[derive(Clone, Copy, Default)]
    struct ThumbnailProperties {
        flags: u32,
        destination: RECT,
        source: RECT,
        opacity: u8,
        visible: BOOL,
        client_only: BOOL,
    }
    const _: () = assert!(std::mem::size_of::<ThumbnailProperties>() == 45);

    type FnQueryThumbType = unsafe extern "win64" fn(usize, *mut u32) -> HRESULT;
    type FnUpdateVDesktop = unsafe extern "win64" fn(
        usize,
        *const HWND,
        u32,
        *const HWND,
        u32,
        *mut RECT,
        *mut [i32; 2],
    ) -> HRESULT;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ChannelFixture {
        handle: HANDLE,
        id: u32,
        map: *mut u8,
    }

    impl ChannelFixture {
        unsafe fn new() -> Self {
            let mut ch: HANDLE = null_mut();
            let mut sz: usize = PAGE_STRIDE;
            let mut map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut sz, &mut map),
                STATUS_SUCCESS
            );
            Self {
                handle: ch,
                id: ch as usize as u32,
                map: map.cast(),
            }
        }

        unsafe fn run(&self, words: &[u32]) -> (NTSTATUS, u32, u8) {
            for (i, &w) in words.iter().enumerate() {
                std::ptr::copy_nonoverlapping(w.to_le_bytes().as_ptr(), self.map.add(i * 4), 4);
            }
            let mut proc_cnt = 0u32;
            let mut has_del = 0u8;
            let st = batch132::NtDCompositionProcessChannelBatchBuffer(
                self.id,
                (words.len() * 4) as u32,
                &mut proc_cnt,
                &mut has_del,
            );
            (st, proc_cnt, has_del)
        }

        unsafe fn read_handle_at_word(&self, word_idx: usize) -> HANDLE {
            let mut buf = [0u8; 8];
            std::ptr::copy_nonoverlapping(self.map.add(word_idx * 4), buf.as_mut_ptr(), 8);
            usize::from_le_bytes(buf) as HANDLE
        }
    }

    impl Drop for ChannelFixture {
        fn drop(&mut self) {
            unsafe {
                let _ = composition::NtDCompositionDestroyChannel(self.handle);
            }
        }
    }

    unsafe fn register_class(name: &str, wndproc: usize) -> Vec<u16> {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        cls
    }

    unsafe fn create_win(
        cls: &[u16],
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
    ) -> HWND {
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            w,
            h,
            parent,
            0usize,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    unsafe fn make_dib(width: i32, height: i32, bgra: u32) -> (usize, usize, *mut u32) {
        let dc = gdi::CreateCompatibleDC(0);
        let mut info = [0u32; 10];
        info[..4].copy_from_slice(&[40, width as u32, (-height) as u32, 0x0020_0001]);
        let mut bits: *mut c_void = null_mut();
        let bmp = gdi::CreateDIBSection(dc, info.as_ptr().cast(), 0, &mut bits, null_mut(), 0);
        assert!(dc != 0 && bmp != 0 && !bits.is_null());
        let pixels = bits.cast::<u32>();
        for i in 0..(width * height) as usize {
            pixels.add(i).write_unaligned(bgra);
        }
        (dc, bmp, pixels)
    }

    unsafe fn paint_window_solid(hwnd: HWND, w: i32, h: i32, colorref: u32, client_only: bool) {
        let dc = if client_only {
            window::GetDC(hwnd)
        } else {
            window::GetWindowDC(hwnd)
        };
        assert_ne!(dc, 0);
        let brush = gdi::CreateSolidBrush(colorref);
        assert_ne!(brush, 0);
        let rc = RECT::new(0, 0, w, h);
        assert_ne!(misc::FillRect(dc, &rc, brush), 0);
        assert_ne!(gdi::DeleteObject(brush), FALSE);
        window::ReleaseDC(hwnd, dc);
    }

    static CB_MODE: AtomicU32 = AtomicU32::new(0);
    static CB_HITS: AtomicU32 = AtomicU32::new(0);
    static CB_THUMB_ID: AtomicU64 = AtomicU64::new(0);
    static CB_TARGET_HWND: AtomicUsize = AtomicUsize::new(0);
    static CB_DESTROY_HWND: AtomicUsize = AtomicUsize::new(0);
    static CB_CHILD_HWND: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn reentrant_paint_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::PAINT && hwnd as usize == CB_TARGET_HWND.load(Ordering::Acquire) {
            let mode = CB_MODE.swap(0, Ordering::AcqRel);
            if mode != 0 {
                CB_HITS.fetch_add(1, Ordering::AcqRel);
                let tid = CB_THUMB_ID.load(Ordering::Acquire) as usize;
                match mode {
                    1 => {
                        let mut raw = [0u8; 45];
                        raw.as_mut_ptr()
                            .cast::<ThumbnailProperties>()
                            .write_unaligned(ThumbnailProperties {
                                flags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
                                destination: RECT::new(8, 8, 16, 16),
                                source: RECT::new(0, 0, 0, 0),
                                opacity: 255,
                                visible: TRUE,
                                client_only: FALSE,
                            });
                        assert_eq!(DwmUpdateThumbnailProperties(tid, raw.as_ptr()), S_OK);
                    }
                    2 => {
                        assert_eq!(DwmUnregisterThumbnail(tid), S_OK);
                    }
                    3 => {
                        let victim = CB_DESTROY_HWND.load(Ordering::Acquire) as HWND;
                        assert_eq!(window::DestroyWindow(victim), TRUE);
                    }
                    4 => {
                        let child = CB_CHILD_HWND.load(Ordering::Acquire) as HWND;
                        assert_eq!(
                            NtDCompositionSetChildRootVisual(child, null_mut()),
                            STATUS_SUCCESS
                        );
                    }
                    _ => {}
                }
            }
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    #[test]
    fn thumbnail_visual_validation_collisions_leases_compositing_and_callbacks() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            CB_MODE.store(0, Ordering::Release);
            CB_TARGET_HWND.store(0, Ordering::Release);
            let wndproc = register_typed_host_wndproc(reentrant_paint_wndproc);
            let cls = register_class("shared296_thumb_cls", wndproc);
            let dest = create_win(&cls, ws::POPUP | ws::VISIBLE, 10, 10, 32, 32, null_mut());
            let src = create_win(&cls, ws::POPUP | ws::VISIBLE, 60, 10, 24, 16, null_mut());
            let child = create_win(&cls, ws::CHILD | ws::VISIBLE, 2, 2, 10, 10, dest);

            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            let ro = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!ro.is_null());
            assert_ne!(
                VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );

            let mut h_vis: HANDLE = null_mut();
            let mut h_cap: HANDLE = null_mut();
            let mut h_reg: HANDLE = null_mut();
            let mut h_sync: HANDLE = null_mut();
            assert_eq!(
                share286::NtDCompositionCreateSharedResourceHandle(
                    MIL_RESOURCE_TYPE_VISUAL,
                    &mut h_vis
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                share286::NtDCompositionCreateSharedResourceHandle(
                    share286::MIL_RESOURCE_TYPE_CAPTURE_CONTROLLER,
                    &mut h_cap
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                share286::NtDCompositionCreateSharedResourceHandle(
                    share286::MIL_RESOURCE_TYPE_REGION_GEOMETRY,
                    &mut h_reg
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                dconn::NtDCompositionCreateSynchronizationObject(&mut h_sync),
                STATUS_SUCCESS
            );
            let h_ev = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!h_ev.is_null());

            let rc_dst = RECT::new(0, 0, 16, 16);
            let rc_src = RECT::new(0, 0, 12, 12);
            let mut tid = 0x5348_0296_0000_0001u64;

            teb::set_last_error(0x2960_0001);

            // 1. Checked memory probes (NULL, NOACCESS, 0x4000 straddles, wraparound).
            for bad_tid in [
                null::<u64>(),
                pair.add(PAGE_STRIDE).cast(),
                pair.add(PAGE_STRIDE - 4).cast(),
                (usize::MAX - 3) as *const u64,
            ] {
                assert_eq!(
                    NtDCompositionRegisterThumbnailVisual(
                        dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, bad_tid, h_vis
                    ),
                    STATUS_INVALID_PARAMETER
                );
            }
            for bad_rc in [
                null::<RECT>(),
                pair.add(PAGE_STRIDE).cast(),
                pair.add(PAGE_STRIDE - 8).cast(),
                (usize::MAX - 7) as *const RECT,
            ] {
                assert_eq!(
                    NtDCompositionRegisterThumbnailVisual(
                        dest, src, 0x4, 0x9, bad_rc, &rc_src, 255, &tid, h_vis
                    ),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(
                    NtDCompositionRegisterThumbnailVisual(
                        dest, src, 0x4, 0x9, &rc_dst, bad_rc, 255, &tid, h_vis
                    ),
                    STATUS_INVALID_PARAMETER
                );
            }

            // 2. Retail property / unsupported flag / rect / hwnd / handle validation.
            let bad_origin = RECT::new(1, 0, 16, 16);
            let bad_order = RECT::new(0, 0, -1, 16);
            let bad_src_neg = RECT::new(-1, 0, 8, 8);
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4 | FLAG_LAYERED, 0x9, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4 | 0x10, 0x9, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9 | 0x0400_0000, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9 | DWM_TNP_PRIVATE_3D_MASK, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest,
                    null_mut(),
                    FLAG_DESKTOP_SOURCE | FLAG_VISIBLE,
                    0x9 | DWM_TNP_RECTSOURCE,
                    &rc_dst,
                    &rc_src,
                    255,
                    &tid,
                    h_vis
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest,
                    null_mut(),
                    FLAG_DESKTOP_SOURCE | FLAG_VISIBLE,
                    0x9 | DWM_TNP_SOURCECLIENTAREAONLY,
                    &rc_dst,
                    &rc_src,
                    255,
                    &tid,
                    h_vis
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x1, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x8, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &bad_origin, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &bad_order, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0xB, &rc_dst, &bad_src_neg, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, dest, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, null_mut()
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest,
                    src,
                    0x4,
                    0x9,
                    &rc_dst,
                    &rc_src,
                    255,
                    &tid,
                    0xbad0usize as HANDLE
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, h_ev
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, h_sync
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, h_cap
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, h_reg
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    child, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            let zero_tid = 0u64;
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &zero_tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), 0x2960_0001);

            // 3. Bidirectional collision safety between native THUMBNAILS handles and direct IDs.
            let mut native_h = 0usize;
            assert_eq!(DwmRegisterThumbnail(dest, src, &mut native_h), S_OK);
            assert_ne!(native_h, 0);
            let native_tid = native_h as u64;
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &native_tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterVirtualDesktopVisual(dest, &native_tid, h_vis),
                STATUS_INVALID_PARAMETER
            );
            // Pre-occupy native_h + 1 with a direct ID; next native handle must skip it cleanly.
            let next_tid = native_tid + 1;
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &next_tid, h_vis
                ),
                STATUS_SUCCESS
            );
            let mut native_h2 = 0usize;
            assert_eq!(DwmRegisterThumbnail(dest, src, &mut native_h2), S_OK);
            assert_ne!(native_h2, 0);
            assert_ne!(native_h2, next_tid as usize);
            let mut sz_chk = [0i32; 2];
            assert_eq!(DwmQueryThumbnailSourceSize(native_h, &mut sz_chk), S_OK);
            assert_eq!(DwmQueryThumbnailSourceSize(next_tid as usize, &mut sz_chk), S_OK);
            assert_eq!(DwmQueryThumbnailSourceSize(native_h2, &mut sz_chk), S_OK);
            assert_eq!(DwmUnregisterThumbnail(native_h2), S_OK);
            assert_eq!(DwmUnregisterThumbnail(next_tid as usize), S_OK);
            assert_eq!(DwmUnregisterThumbnail(native_h), S_OK);

            // 4. Producer flow via batch132 cmd 2 (shared=1, 0xb5) + cmd 9 + deleted278 cmd 19/cmd 4.
            let ch1 = ChannelFixture::new();
            let ch2 = ChannelFixture::new();
            assert_eq!(
                ch1.run(&[
                    CMD_CREATE_RESOURCE,
                    1,
                    MIL_RESOURCE_TYPE_VISUAL,
                    1,
                    CMD_OPEN_SHARED_RESOURCE_HANDLE,
                    1,
                    0,
                    0,
                ]),
                (STATUS_SUCCESS, 2, 0)
            );
            let h_ch_vis = ch1.read_handle_at_word(6);
            assert!(!h_ch_vis.is_null());

            let pid = GetCurrentProcessId() as i32;
            let mut h_ch_dup: HANDLE = null_mut();
            assert_eq!(
                composition::NtDCompositionDuplicateHandleToProcess(h_ch_vis, pid, &mut h_ch_dup),
                STATUS_SUCCESS
            );

            // Register via odd-aligned (+1) buffers with guard bytes.
            let mut odd_tid = [0x5au8; 10];
            let mut odd_dst = [0x6bu8; 18];
            let mut odd_src = [0x7cu8; 18];
            odd_tid.as_mut_ptr().add(1).cast::<u64>().write_unaligned(tid);
            odd_dst
                .as_mut_ptr()
                .add(1)
                .cast::<RECT>()
                .write_unaligned(RECT::new(0, 0, 12, 10));
            odd_src
                .as_mut_ptr()
                .add(1)
                .cast::<RECT>()
                .write_unaligned(RECT::new(2, 2, 10, 8));

            teb::set_last_error(0x2960_0001);
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest,
                    src,
                    FLAG_VISIBLE | FLAG_CLIENT_ONLY,
                    DWM_TNP_RECTDESTINATION
                        | DWM_TNP_RECTSOURCE
                        | DWM_TNP_OPACITY
                        | DWM_TNP_VISIBLE
                        | DWM_TNP_SOURCECLIENTAREAONLY,
                    odd_dst.as_ptr().add(1).cast(),
                    odd_src.as_ptr().add(1).cast(),
                    255,
                    odd_tid.as_ptr().add(1).cast(),
                    h_ch_dup,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x2960_0001);
            assert_eq!((odd_tid[0], odd_tid[9]), (0x5a, 0x5a));
            assert_eq!((odd_dst[0], odd_dst[17]), (0x6b, 0x6b));
            assert_eq!((odd_src[0], odd_src[17]), (0x7c, 0x7c));

            // Exclusive 0xb5 reader lease blocks competing channel read-open and second registration.
            let h_lo = (h_ch_vis as usize) as u32;
            let h_hi = ((h_ch_vis as usize) >> 32) as u32;
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    h_lo,
                    h_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );
            let tid2 = tid + 1;
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid2, h_ch_vis
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, h_vis
                ),
                STATUS_INVALID_PARAMETER
            );

            // Writer channel manipulates hierarchy, tags with cmd 19, releases with cmd 4 -> deleted278 drains tag.
            let tag_vis = 0x2960_cafe_0000_0001u64;
            assert_eq!(
                ch1.run(&[
                    CMD_CREATE_RESOURCE,
                    2,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_ADD_VISUAL_CHILD,
                    1,
                    2,
                    1,
                    0,
                    CMD_REMOVE_VISUAL_CHILD,
                    1,
                    2,
                    CMD_SET_DELETED_TAG,
                    1,
                    tag_vis as u32,
                    (tag_vis >> 32) as u32,
                    CMD_RELEASE_RESOURCE,
                    1,
                ]),
                (STATUS_SUCCESS, 5, 1)
            );
            let mut drained = [0u64; 8];
            let mut got = 0u32;
            assert_eq!(
                deleted278::NtDCompositionGetDeletedResources(
                    ch1.id,
                    8,
                    drained.as_mut_ptr(),
                    &mut got
                ),
                STATUS_SUCCESS
            );
            assert_eq!((got, drained[0]), (1, tag_vis));

            // 5. Real dwmapi & PrintWindow consumption via unified THUMBNAILS.
            let mut size = [0i32; 2];
            assert_eq!(DwmQueryThumbnailSourceSize(tid as usize, &mut size), S_OK);
            assert_eq!(size, [24, 16]);
            assert_eq!(
                DwmQueryThumbnailSourceSize(tid as usize, ro.cast()),
                E_INVALIDARG
            );

            let query_type: FnQueryThumbType =
                std::mem::transmute(crate::lookup_ordinal("dwmapi.dll", 114).unwrap());
            let mut kind = 99u32;
            assert_eq!(query_type(tid as usize, &mut kind), S_OK);
            assert_eq!(kind, 0);

            let paint_color = 0x0033_6699u32;
            paint_window_solid(src, 24, 16, paint_color, true);
            let (memdc, dib, bits) = make_dib(32, 32, 0xff00_0000);
            let old_bmp = gdi::SelectObject(memdc, dib);
            assert_eq!(window::PrintWindow(dest, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(gdi::GetPixel(memdc, 4, 4), paint_color);
            assert_eq!(gdi::GetPixel(memdc, 20, 20), 0);

            // Iconic bitmap override + refresh_iconic -> DwmpQueryThumbnailType (0 -> 3 -> 4 -> 3).
            let one = 1u32;
            assert_eq!(
                DwmSetWindowAttribute(
                    src,
                    DWMWA_FORCE_ICONIC_REPRESENTATION,
                    std::ptr::addr_of!(one).cast(),
                    4
                ),
                S_OK
            );
            assert_eq!(
                DwmSetWindowAttribute(
                    src,
                    DWMWA_HAS_ICONIC_BITMAP,
                    std::ptr::addr_of!(one).cast(),
                    4
                ),
                S_OK
            );
            assert_eq!(query_type(tid as usize, &mut kind), S_OK);
            assert_eq!(kind, 3);

            let (icon_dc, icon_bmp, _icon_bits) = make_dib(4, 4, 0xffaa_bbcc);
            assert_eq!(DwmSetIconicThumbnail(src, icon_bmp, 0), S_OK);
            assert_eq!(query_type(tid as usize, &mut kind), S_OK);
            assert_eq!(kind, 4);
            for i in 0..(32 * 32) {
                bits.add(i).write_unaligned(0xff00_0000);
            }
            assert_eq!(window::PrintWindow(dest, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(gdi::GetPixel(memdc, 4, 4), 0x00cc_bbaa);
            assert_eq!(DwmInvalidateIconicBitmaps(src), S_OK);
            assert_eq!(query_type(tid as usize, &mut kind), S_OK);
            assert_eq!(kind, 3);
            assert_ne!(gdi::DeleteObject(icon_bmp), FALSE);
            assert_ne!(gdi::DeleteDC(icon_dc), FALSE);

            let zero = 0u32;
            assert_eq!(
                DwmSetWindowAttribute(
                    src,
                    DWMWA_FORCE_ICONIC_REPRESENTATION,
                    std::ptr::addr_of!(zero).cast(),
                    4
                ),
                S_OK
            );
            assert_eq!(
                DwmSetWindowAttribute(
                    src,
                    DWMWA_HAS_ICONIC_BITMAP,
                    std::ptr::addr_of!(zero).cast(),
                    4
                ),
                S_OK
            );

            // 6. Callback revalidation during WM_PAINT.
            CB_TARGET_HWND.store(dest as usize, Ordering::Release);
            CB_THUMB_ID.store(tid, Ordering::Release);
            CB_HITS.store(0, Ordering::Release);
            CB_MODE.store(1, Ordering::Release);
            for i in 0..(32 * 32) {
                bits.add(i).write_unaligned(0xff00_0000);
            }
            assert_eq!(window::PrintWindow(dest, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(CB_HITS.load(Ordering::Acquire), 1);
            assert_eq!(gdi::GetPixel(memdc, 2, 2), 0);
            assert_eq!(gdi::GetPixel(memdc, 10, 10), paint_color);

            // Mode 2: unregister inside WM_PAINT -> zero stale draw & reader lease released.
            CB_MODE.store(2, Ordering::Release);
            for i in 0..(32 * 32) {
                bits.add(i).write_unaligned(0xff00_0000);
            }
            assert_eq!(window::PrintWindow(dest, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(CB_HITS.load(Ordering::Acquire), 2);
            assert_eq!(gdi::GetPixel(memdc, 10, 10), 0);
            assert_eq!(
                DwmQueryThumbnailSourceSize(tid as usize, &mut size),
                E_INVALIDARG
            );
            assert_eq!(DwmUnregisterThumbnail(tid as usize), E_INVALIDARG);

            let tag_r = 0x2960_cafe_0000_0002u64;
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    3,
                    h_lo,
                    h_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_SET_DELETED_TAG,
                    3,
                    tag_r as u32,
                    (tag_r >> 32) as u32,
                ]),
                (STATUS_SUCCESS, 2, 0)
            );
            let mut pending = 0u8;
            assert_eq!(
                dcomp52::NtDCompositionReleaseAllResources(ch2.id, &mut pending),
                STATUS_SUCCESS
            );
            assert_eq!(pending, 1);
            assert_eq!(
                deleted278::NtDCompositionGetDeletedResources(
                    ch2.id,
                    8,
                    drained.as_mut_ptr(),
                    &mut got
                ),
                STATUS_SUCCESS
            );
            assert_eq!((got, drained[0]), (1, tag_r));

            // Mode 3: re-register and destroy src inside WM_PAINT -> zero stale draw & lease released.
            tid += 10;
            assert_eq!(
                NtDCompositionRegisterThumbnailVisual(
                    dest, src, 0x4, 0x9, &rc_dst, &rc_src, 255, &tid, h_ch_vis
                ),
                STATUS_SUCCESS
            );
            CB_THUMB_ID.store(tid, Ordering::Release);
            CB_DESTROY_HWND.store(src as usize, Ordering::Release);
            CB_MODE.store(3, Ordering::Release);
            for i in 0..(32 * 32) {
                bits.add(i).write_unaligned(0xff00_0000);
            }
            assert_eq!(window::PrintWindow(dest, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(CB_HITS.load(Ordering::Acquire), 3);
            assert_eq!(gdi::GetPixel(memdc, 4, 4), 0);
            assert_eq!(
                DwmQueryThumbnailSourceSize(tid as usize, &mut size),
                E_INVALIDARG
            );
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    4,
                    h_lo,
                    h_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_RELEASE_RESOURCE,
                    4,
                ])
                .0,
                STATUS_SUCCESS
            );

            CB_TARGET_HWND.store(0, Ordering::Release);
            gdi::SelectObject(memdc, old_bmp);
            gdi::DeleteObject(dib);
            gdi::DeleteDC(memdc);
            assert_eq!(window::DestroyWindow(dest), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
            assert_ne!(CloseHandle(h_ev), FALSE);
            assert!(handles::close(h_sync));
            assert!(handles::close(h_reg));
            assert!(handles::close(h_cap));
            assert!(handles::close(h_vis));
            assert!(handles::close(h_ch_dup));
            assert!(handles::close(h_ch_vis));
            assert_ne!(VirtualFree(ro.cast(), 0, MEM_RELEASE), 0);
            assert_ne!(VirtualFree(pair.cast(), 0, MEM_RELEASE), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn virtual_desktop_and_child_root_visuals_leases_compositing_and_teardown() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            CB_MODE.store(0, Ordering::Release);
            CB_TARGET_HWND.store(0, Ordering::Release);
            let wndproc = register_typed_host_wndproc(reentrant_paint_wndproc);
            let cls = register_class("shared296_vd_cls", wndproc);
            let screen = misc::virtual_screen();
            let panel_w = (screen.width() / 4).clamp(64, 512);
            let panel_h = (screen.height() / 4).clamp(64, 512);
            let dest = create_win(&cls, ws::POPUP | ws::VISIBLE, 0, 0, 64, 64, null_mut());
            let win_a = create_win(
                &cls,
                ws::POPUP | ws::VISIBLE,
                screen.left,
                screen.top,
                panel_w,
                panel_h,
                null_mut(),
            );
            let win_b = create_win(
                &cls,
                ws::POPUP | ws::VISIBLE,
                screen.left + panel_w,
                screen.top,
                panel_w,
                panel_h,
                null_mut(),
            );
            let child = create_win(&cls, ws::CHILD | ws::VISIBLE, 48, 48, 12, 12, dest);

            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );

            let mut h_vd: HANDLE = null_mut();
            let mut h_child1: HANDLE = null_mut();
            let mut h_child2: HANDLE = null_mut();
            let mut h_cap: HANDLE = null_mut();
            assert_eq!(
                share286::NtDCompositionCreateSharedResourceHandle(
                    MIL_RESOURCE_TYPE_VISUAL,
                    &mut h_vd
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                share286::NtDCompositionCreateSharedResourceHandle(
                    MIL_RESOURCE_TYPE_VISUAL,
                    &mut h_child1
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                share286::NtDCompositionCreateSharedResourceHandle(
                    MIL_RESOURCE_TYPE_VISUAL,
                    &mut h_child2
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                share286::NtDCompositionCreateSharedResourceHandle(
                    share286::MIL_RESOURCE_TYPE_CAPTURE_CONTROLLER,
                    &mut h_cap
                ),
                STATUS_SUCCESS
            );
            let h_ev = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!h_ev.is_null());

            let ch = ChannelFixture::new();
            teb::set_last_error(0x2960_0002);

            // 1. NtDCompositionRegisterVirtualDesktopVisual validation & odd-aligned probe.
            let vd_tid = 0x5644_0296_0000_0001u64;
            for bad_tid in [
                null::<u64>(),
                pair.add(PAGE_STRIDE).cast(),
                pair.add(PAGE_STRIDE - 4).cast(),
                (usize::MAX - 3) as *const u64,
            ] {
                assert_eq!(
                    NtDCompositionRegisterVirtualDesktopVisual(dest, bad_tid, h_vd),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(
                NtDCompositionRegisterVirtualDesktopVisual(dest, &vd_tid, null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionRegisterVirtualDesktopVisual(dest, &vd_tid, h_ev),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtDCompositionRegisterVirtualDesktopVisual(dest, &vd_tid, h_cap),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionRegisterVirtualDesktopVisual(child, &vd_tid, h_vd),
                STATUS_INVALID_PARAMETER
            );
            let zero_tid = 0u64;
            assert_eq!(
                NtDCompositionRegisterVirtualDesktopVisual(dest, &zero_tid, h_vd),
                STATUS_INVALID_PARAMETER
            );

            let mut odd_tid = [0x4du8; 10];
            odd_tid
                .as_mut_ptr()
                .add(1)
                .cast::<u64>()
                .write_unaligned(vd_tid);
            assert_eq!(
                NtDCompositionRegisterVirtualDesktopVisual(
                    dest,
                    odd_tid.as_ptr().add(1).cast(),
                    h_vd
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x2960_0002);
            assert_eq!((odd_tid[0], odd_tid[9]), (0x4d, 0x4d));

            let vd_lo = (h_vd as usize) as u32;
            let vd_hi = ((h_vd as usize) >> 32) as u32;
            assert_eq!(
                ch.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    vd_lo,
                    vd_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );

            // 2. Drive registered virtual desktop via dwmapi!#164 + DwmUpdateThumbnailProperties + PrintWindow.
            let update_vd: FnUpdateVDesktop =
                std::mem::transmute(crate::lookup_ordinal("dwmapi.dll", 164).unwrap());
            let mut odd_src_out = [0x22u8; 18];
            let mut odd_sz_out = [0x33u8; 10];
            let inc = [win_a, win_b];
            let exc = [win_b];
            assert_eq!(
                update_vd(
                    vd_tid as usize,
                    inc.as_ptr(),
                    2,
                    exc.as_ptr(),
                    1,
                    odd_src_out.as_mut_ptr().add(1).cast(),
                    odd_sz_out.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!((odd_src_out[0], odd_src_out[17]), (0x22, 0x22));
            assert_eq!((odd_sz_out[0], odd_sz_out[9]), (0x33, 0x33));
            let got_src = odd_src_out.as_ptr().add(1).cast::<RECT>().read_unaligned();
            let got_sz = odd_sz_out
                .as_ptr()
                .add(1)
                .cast::<[i32; 2]>()
                .read_unaligned();
            assert_eq!(got_src, screen);
            assert_eq!(got_sz, [screen.width(), screen.height()]);

            let mut props_raw = [0u8; 45];
            props_raw
                .as_mut_ptr()
                .cast::<ThumbnailProperties>()
                .write_unaligned(ThumbnailProperties {
                    flags: DWM_TNP_RECTSOURCE,
                    source: RECT::new(0, 0, 10, 10),
                    ..Default::default()
                });
            assert_eq!(
                DwmUpdateThumbnailProperties(vd_tid as usize, props_raw.as_ptr()),
                E_NOTIMPL
            );
            props_raw
                .as_mut_ptr()
                .cast::<ThumbnailProperties>()
                .write_unaligned(ThumbnailProperties {
                    flags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
                    destination: RECT::new(0, 0, 64, 64),
                    visible: TRUE,
                    ..Default::default()
                });
            assert_eq!(
                DwmUpdateThumbnailProperties(vd_tid as usize, props_raw.as_ptr()),
                S_OK
            );

            let color_a = 0x0011_88eeu32;
            let color_b = 0x00ee_2211u32;
            paint_window_solid(win_a, panel_w, panel_h, color_a, false);
            paint_window_solid(win_b, panel_w, panel_h, color_b, false);

            let (memdc, dib, bits) = make_dib(64, 64, 0xff00_0000);
            let old_bmp = gdi::SelectObject(memdc, dib);
            let sample_ax = ((panel_w / 2) as i64 * 64 / screen.width() as i64) as i32;
            let sample_bx = ((panel_w + panel_w / 2) as i64 * 64 / screen.width() as i64) as i32;
            let sample_y = ((panel_h / 2) as i64 * 64 / screen.height() as i64) as i32;

            assert_eq!(window::PrintWindow(dest, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(gdi::GetPixel(memdc, sample_ax, sample_y), color_a);
            assert_eq!(gdi::GetPixel(memdc, sample_bx, sample_y), 0);

            let one = 1u32;
            let zero = 0u32;
            assert_eq!(
                DwmSetWindowAttribute(win_a, DWMWA_CLOAK, std::ptr::addr_of!(one).cast(), 4),
                S_OK
            );
            for i in 0..(64 * 64) {
                bits.add(i).write_unaligned(0xff00_0000);
            }
            assert_eq!(window::PrintWindow(dest, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(gdi::GetPixel(memdc, sample_ax, sample_y), 0);
            assert_eq!(
                DwmSetWindowAttribute(win_a, DWMWA_CLOAK, std::ptr::addr_of!(zero).cast(), 4),
                S_OK
            );

            assert_eq!(DwmUnregisterThumbnail(vd_tid as usize), S_OK);
            assert_eq!(
                ch.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    2,
                    vd_lo,
                    vd_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_RELEASE_RESOURCE,
                    2,
                ])
                .0,
                STATUS_SUCCESS
            );

            // 3. NtDCompositionSetChildRootVisual validation, idempotency, replacement, callback detach & DestroyWindow.
            assert_eq!(
                NtDCompositionSetChildRootVisual(child, 0xbad1usize as HANDLE),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionSetChildRootVisual(child, h_ev),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtDCompositionSetChildRootVisual(child, h_cap),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionSetChildRootVisual(null_mut(), h_child1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionSetChildRootVisual(window::DESKTOP_HWND as HWND, h_child1),
                STATUS_INVALID_PARAMETER
            );

            let pid = GetCurrentProcessId() as i32;
            let mut h_child1_dup: HANDLE = null_mut();
            assert_eq!(
                composition::NtDCompositionDuplicateHandleToProcess(
                    h_child1,
                    pid,
                    &mut h_child1_dup
                ),
                STATUS_SUCCESS
            );
            teb::set_last_error(0x2960_0003);
            assert_eq!(NtDCompositionSetChildRootVisual(child, h_child1), STATUS_SUCCESS);
            assert_eq!(
                NtDCompositionSetChildRootVisual(child, h_child1_dup),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x2960_0003);
            let c1_lo = (h_child1 as usize) as u32;
            let c1_hi = ((h_child1 as usize) >> 32) as u32;
            assert_eq!(
                ch.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    5,
                    c1_lo,
                    c1_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionSetChildRootVisual(win_a, h_child1),
                STATUS_ACCESS_DENIED
            );

            // Failed replacement with an already-leased handle leaves child's h_child1 intact.
            assert_eq!(
                NtDCompositionSetChildRootVisual(win_a, h_child2),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionSetChildRootVisual(child, h_child2),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                ch.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    6,
                    c1_lo,
                    c1_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionSetChildRootVisual(win_a, null_mut()),
                STATUS_SUCCESS
            );

            // Replacing child with h_child2 releases h_child1 and locks h_child2.
            assert_eq!(NtDCompositionSetChildRootVisual(child, h_child2), STATUS_SUCCESS);
            assert_eq!(
                ch.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    6,
                    c1_lo,
                    c1_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_RELEASE_RESOURCE,
                    6,
                ])
                .0,
                STATUS_SUCCESS
            );
            let c2_lo = (h_child2 as usize) as u32;
            let c2_hi = ((h_child2 as usize) >> 32) as u32;
            assert_eq!(
                ch.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    7,
                    c2_lo,
                    c2_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );

            // Re-entrant WM_PAINT callback detaching child root visual (Mode 4) releases h_child2.
            CB_TARGET_HWND.store(dest as usize, Ordering::Release);
            CB_CHILD_HWND.store(child as usize, Ordering::Release);
            CB_HITS.store(0, Ordering::Release);
            CB_MODE.store(4, Ordering::Release);
            assert_eq!(window::PrintWindow(dest, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(CB_HITS.load(Ordering::Acquire), 1);
            assert_eq!(
                ch.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    8,
                    c2_lo,
                    c2_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_RELEASE_RESOURCE,
                    8,
                ])
                .0,
                STATUS_SUCCESS
            );

            // Re-attach h_child2 then DestroyWindow(child) -> releases h_child2 cleanly.
            assert_eq!(NtDCompositionSetChildRootVisual(child, h_child2), STATUS_SUCCESS);
            assert_eq!(window::DestroyWindow(child), TRUE);
            assert_eq!(
                ch.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    9,
                    c2_lo,
                    c2_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_RELEASE_RESOURCE,
                    9,
                ])
                .0,
                STATUS_SUCCESS
            );

            CB_TARGET_HWND.store(0, Ordering::Release);
            gdi::SelectObject(memdc, old_bmp);
            gdi::DeleteObject(dib);
            gdi::DeleteDC(memdc);
            assert_eq!(window::DestroyWindow(win_b), TRUE);
            assert_eq!(window::DestroyWindow(win_a), TRUE);
            assert_eq!(window::DestroyWindow(dest), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
            assert_ne!(CloseHandle(h_ev), FALSE);
            assert!(handles::close(h_child1_dup));
            assert!(handles::close(h_cap));
            assert!(handles::close(h_child2));
            assert!(handles::close(h_child1));
            assert!(handles::close(h_vd));
            assert_ne!(VirtualFree(pair.cast(), 0, MEM_RELEASE), 0);
        })
        .join()
        .unwrap();
    }
}
