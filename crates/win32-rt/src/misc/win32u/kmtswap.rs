//! Guest-local WDDM indirect / shared swapchain NT object syscalls for `win32u.dll`.
//!
//! # Primary references
//! - Microsoft WDK `km/d3dkmthk.h` (Windows 10 SDK 10.0.16299.0, lines 3190–3274,
//!   4294–4299, 4496–4501):
//!   - `D3DKMT_CREATESWAPCHAIN` (`NtGdiDdDDICreateSwapChain`)
//!   - `D3DKMT_OPENSWAPCHAIN` (`NtGdiDdDDIOpenSwapChain`)
//!   - `D3DKMT_ADDSURFACETOSWAPCHAIN` (`NtGdiDdDDIAddSurfaceToSwapChain`)
//!   - `D3DKMT_REMOVESURFACEFROMSWAPCHAIN` (`NtGdiDdDDIRemoveSurfaceFromSwapChain`)
//!   - `D3DKMT_ABANDONSWAPCHAIN` (`NtGdiDdDDIAbandonSwapChain`)
//!   - `D3DKMT_UNORDEREDPRESENTSWAPCHAIN` (`NtGdiDdDDIUnOrderedPresentSwapChain`)
//!   - `D3DKMT_RELEASESWAPCHAIN` (`NtGdiDdDDIReleaseSwapChain`)
//!   - `D3DKMT_ACQUIRESWAPCHAIN` (`NtGdiDdDDIAcquireSwapChain`)
//!   - `D3DKMT_GETSETSWAPCHAINMETADATA` (`NtGdiDdDDIGetSetSwapChainMetadata`)
//! - System Informer `phnt/include/ntd3dkmt.h` (`D3DKMT*SwapChain` syscall map).
//! - Wine 12.0-rc2 `dlls/win32u/win32u.spec` and `include/ntstatus.h`
//!   (`STATUS_GRAPHICS_INDIRECT_DISPLAY_ABANDON_SWAPCHAIN`,
//!   `STATUS_GRAPHICS_ALLOCATION_BUSY`).
//!
//! # Documented limits
//! - Swapchains are process-local NT kernel objects (`DxgkSharedSwapChainObject`)
//!   wrapping existing guest `DxgkSharedResource` allocations from `super::kmt`.
//! - No WDDM kernel driver submission, DRM, physical address queries, or host
//!   presentation side effects are performed.
//! - `NtGdiDdDDIGetSwapChainSurfacePhysicalAddress` (no public WDK struct ABI
//!   and requires physical memory mapping) and `NtGdiDdDDISetDodIndirectSwapchain`
//!   (requires a KMDOD indirect display driver and VidPN scanout submission) are
//!   intentionally left out of this module.

use super::kmt::{
    self, packet, read, registry, status, unsupported, write, Result, ACCESS_DENIED, INVALID,
    INVALID_HANDLE, NO_MEMORY,
};
use super::{ObjectAttributes, STATUS_SUCCESS};
use crate::handles::{self, Event, KObject};
use crate::types::{HANDLE, NTSTATUS};
use crate::user32::guest;
use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as i32;
const TYPE_MISMATCH: NTSTATUS = 0xc000_0024u32 as i32;
const NAME_NOT_FOUND: NTSTATUS = 0xc000_0034u32 as i32;
const NAME_COLLISION: NTSTATUS = 0xc000_0035u32 as i32;
const ABANDONED_SWAPCHAIN: NTSTATUS = 0xc01e_0012u32 as i32;
const ALLOCATION_BUSY: NTSTATUS = 0xc01e_0102u32 as i32;

const GENERIC_ALL: u32 = 0x1000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const STANDARD_RIGHTS_ALL: u32 = 0x001f_0000;
const MAX_SURFACES: usize = 128;
const MAX_METADATA_SIZE: usize = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BufferState {
    Free,
    AcquiredByProducer,
    QueuedForConsumer,
    AcquiredByConsumer,
}

struct SurfaceSlot {
    obj: Arc<dyn KObject>,
    state: BufferState,
    metadata: Vec<u8>,
}

struct Endpoint {
    device: u32,
    fail_if_busy: bool,
    available_event: Option<Arc<Event>>,
    acquired: Option<usize>,
}

struct SwapChainState {
    abandoned: bool,
    producer: Option<Endpoint>,
    consumer: Option<Endpoint>,
    surfaces: Vec<Option<SurfaceSlot>>,
    free_queue: VecDeque<usize>,
    ready_queue: VecDeque<usize>,
    global_metadata: Vec<u8>,
}

impl SwapChainState {
    fn endpoint(&self, is_producer: bool) -> Result<&Endpoint> {
        if is_producer {
            self.producer.as_ref().ok_or(INVALID)
        } else {
            self.consumer.as_ref().ok_or(INVALID)
        }
    }

    fn endpoint_mut(&mut self, is_producer: bool) -> Result<&mut Endpoint> {
        if is_producer {
            self.producer.as_mut().ok_or(INVALID)
        } else {
            self.consumer.as_mut().ok_or(INVALID)
        }
    }

    fn trim_trailing_empty_slots(&mut self) {
        while matches!(self.surfaces.last(), Some(None)) {
            self.surfaces.pop();
        }
    }

    fn sync_events(&self) {
        if self.abandoned {
            if let Some(ev) = self
                .producer
                .as_ref()
                .and_then(|ep| ep.available_event.as_ref())
            {
                ev.set();
            }
            if let Some(ev) = self
                .consumer
                .as_ref()
                .and_then(|ep| ep.available_event.as_ref())
            {
                ev.set();
            }
            return;
        }
        if let Some(prod) = self.producer.as_ref() {
            if let Some(ev) = prod.available_event.as_ref() {
                let prod_ready = !self.free_queue.is_empty()
                    || (!prod.fail_if_busy && !self.ready_queue.is_empty());
                if prod_ready {
                    ev.set();
                } else {
                    ev.reset();
                }
            }
        }
        if let Some(cons) = self.consumer.as_ref() {
            if let Some(ev) = cons.available_event.as_ref() {
                if !self.ready_queue.is_empty() {
                    ev.set();
                } else {
                    ev.reset();
                }
            }
        }
    }

    fn release_held_buffer(&mut self, is_producer: bool, metadata: Vec<u8>) -> Result {
        let idx = self.endpoint(is_producer)?.acquired.ok_or(INVALID)?;
        let slot = self
            .surfaces
            .get_mut(idx)
            .and_then(|s| s.as_mut())
            .ok_or(INVALID)?;
        if is_producer {
            if slot.state != BufferState::AcquiredByProducer {
                return Err(INVALID);
            }
            slot.metadata = metadata;
            slot.state = BufferState::QueuedForConsumer;
            self.ready_queue.push_back(idx);
        } else {
            if slot.state != BufferState::AcquiredByConsumer {
                return Err(INVALID);
            }
            slot.metadata = metadata;
            slot.state = BufferState::Free;
            self.free_queue.push_back(idx);
        }
        if let Ok(ep) = self.endpoint_mut(is_producer) {
            ep.acquired = None;
        }
        self.sync_events();
        Ok(())
    }
}

struct SwapChain {
    luid: u64,
    access: u32,
    name: Option<String>,
    open: AtomicUsize,
    state: Mutex<SwapChainState>,
}

impl KObject for SwapChain {
    fn type_name(&self) -> &'static str {
        "DxgkSharedSwapChainObject"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn on_handle_open(&self) {
        self.open.fetch_add(1, Ordering::AcqRel);
    }

    fn on_handle_close(&self) {
        if self.open.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(name) = &self.name {
                handles::unregister_named_object(
                    name,
                    self as *const Self as *const (),
                    &self.open,
                );
            }
        }
    }

    fn has_open_handles(&self) -> bool {
        self.open.load(Ordering::Acquire) != 0
    }
}

fn overlaps(a: *const u8, a_len: usize, b: *const u8, b_len: usize) -> bool {
    a_len != 0
        && b_len != 0
        && (a as usize) < (b as usize).saturating_add(b_len)
        && (b as usize) < (a as usize).saturating_add(a_len)
}

fn handle_flags(attributes: u32) -> u32 {
    if attributes & 2 != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    }
}

fn lookup_swapchain(handle: HANDLE) -> Result<Arc<SwapChain>> {
    handles::get_as::<SwapChain>(handle).ok_or_else(|| {
        if handles::get(handle).is_some() {
            TYPE_MISMATCH
        } else {
            INVALID_HANDLE
        }
    })
}

fn lookup_optional_event(handle: HANDLE) -> Result<Option<Arc<Event>>> {
    if handle.is_null() {
        return Ok(None);
    }
    let event = handles::get_as::<Event>(handle).ok_or_else(|| {
        if handles::get(handle).is_some() {
            TYPE_MISMATCH
        } else {
            INVALID_HANDLE
        }
    })?;
    Ok(Some(event))
}

fn device_luid(device: u32) -> Result<u64> {
    Ok(registry().device(device)?.luid)
}

/// Validates that `handle` is an openable, same-adapter guest `DxgkSharedResource`
/// belonging to `device`'s adapter without mutating any KMT table.
unsafe fn validate_surface(device: u32, handle: HANDLE) -> Result<Arc<dyn KObject>> {
    let obj = handles::get(handle).ok_or(INVALID_HANDLE)?;
    if obj.type_name() != "DxgkSharedResource" {
        return Err(TYPE_MISMATCH);
    }
    let mut query = [0u8; 40];
    write(query.as_mut_ptr(), 0, device);
    write(query.as_mut_ptr(), 8, handle);
    let st = kmt::NtGdiDdDDIQueryResourceInfoFromNtHandle(query.as_mut_ptr());
    if st != STATUS_SUCCESS {
        return Err(st);
    }
    Ok(obj)
}

unsafe fn capture_metadata(data: *const u8, size: u32) -> Result<Vec<u8>> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let len = size as usize;
    if len > MAX_METADATA_SIZE {
        return Err(NO_MEMORY);
    }
    packet(data, len, false)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| NO_MEMORY)?;
    std::ptr::copy_nonoverlapping(data, bytes.as_mut_ptr(), len);
    bytes.set_len(len);
    Ok(bytes)
}

unsafe fn create_swapchain(p: *mut u8) -> Result {
    // D3DKMT_CREATESWAPCHAIN (x64): 56 bytes.
    // bProducer(0:BOOL), hDevice(4:u32), pObjectAttributes(8:ptr),
    // DesiredAccess(16:u32), SurfaceCount(20:u32), pNtSurfaceHandles(24:ptr),
    // bFailAcquireIfSurfaceBusy(32:BOOL), BufferAvailableEvent(40:HANDLE),
    // hNtSwapChain(48:HANDLE out).
    packet(p, 56, true)?;
    let is_producer = read::<i32>(p, 0) != 0;
    let device = read::<u32>(p, 4);
    let attrs = read::<*const ObjectAttributes>(p, 8);
    let access = read::<u32>(p, 16);
    let surface_count = read::<u32>(p, 20) as usize;
    let surface_handles_ptr = read::<*const HANDLE>(p, 24);
    let fail_if_busy = read::<i32>(p, 32) != 0;
    let event_handle = read::<HANDLE>(p, 40);

    if access == 0 {
        return Err(ACCESS_DENIED);
    }
    if surface_count > MAX_SURFACES {
        return Err(NO_MEMORY);
    }
    let luid = device_luid(device)?;
    let available_event = lookup_optional_event(event_handle)?;

    let (flags, name) = crate::ntdll::kmt_attributes(attrs.cast())?;
    if flags & !0x42 != 0 {
        return Err(unsupported("swapchain object creation flags"));
    }

    let mut surfaces = Vec::new();
    let mut free_queue = VecDeque::new();
    if surface_count != 0 {
        if surface_handles_ptr.is_null() {
            return Err(INVALID);
        }
        let table_bytes = surface_count.checked_mul(8).ok_or(INVALID)?;
        packet(surface_handles_ptr.cast(), table_bytes, false)?;
        if overlaps(p, 56, surface_handles_ptr.cast(), table_bytes) {
            return Err(INVALID);
        }
        surfaces
            .try_reserve_exact(surface_count)
            .map_err(|_| NO_MEMORY)?;
        free_queue
            .try_reserve_exact(surface_count)
            .map_err(|_| NO_MEMORY)?;
        for idx in 0..surface_count {
            let surf_h = surface_handles_ptr.add(idx).read_unaligned();
            let obj = validate_surface(device, surf_h)?;
            if surfaces.iter().any(|existing: &Option<SurfaceSlot>| {
                existing
                    .as_ref()
                    .is_some_and(|slot| Arc::ptr_eq(&slot.obj, &obj))
            }) {
                return Err(INVALID);
            }
            surfaces.push(Some(SurfaceSlot {
                obj,
                state: BufferState::Free,
                metadata: Vec::new(),
            }));
            free_queue.push_back(idx);
        }
    }

    let endpoint = Endpoint {
        device,
        fail_if_busy,
        available_event,
        acquired: None,
    };
    let (producer, consumer) = if is_producer {
        (Some(endpoint), None)
    } else {
        (None, Some(endpoint))
    };

    let state = SwapChainState {
        abandoned: false,
        producer,
        consumer,
        surfaces,
        free_queue,
        ready_queue: VecDeque::new(),
        global_metadata: Vec::new(),
    };

    let swapchain = Arc::new(SwapChain {
        luid,
        access: access | STANDARD_RIGHTS_ALL,
        name: name.clone(),
        open: AtomicUsize::new(0),
        state: Mutex::new(state),
    });

    let handle = if let Some(name) = name {
        let mut map = crate::thread::defer_lock(handles::named_objects());
        if map
            .iter()
            .any(|(n, o)| n.eq_ignore_ascii_case(&name) && o.has_open_handles())
        {
            return Err(NAME_COLLISION);
        }
        map.try_reserve(1).map_err(|_| NO_MEMORY)?;
        let h = handles::insert_with_flags(swapchain.clone(), handle_flags(flags));
        map.insert(name, swapchain.clone());
        h
    } else {
        handles::insert_with_flags(swapchain.clone(), handle_flags(flags))
    };

    swapchain
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sync_events();
    write(p, 48, handle);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateSwapChain(p: *mut u8) -> NTSTATUS {
    status(create_swapchain(p))
}

unsafe fn open_swapchain(p: *mut u8) -> Result {
    // D3DKMT_OPENSWAPCHAIN (x64): 64 bytes.
    // hNtSwapChain(0:HANDLE in/out_opt), pObjectAttributes(8:ptr in_opt),
    // bProducer(16:BOOL), hDevice(20:u32), bFailAcquireIfSurfaceBusy(24:BOOL),
    // DesiredAccess(28:u32), DesiredAccessTextures(32:u32),
    // BufferAvailableEvent(40:HANDLE), SurfaceCount(48:u32 in/out),
    // pNtSurfaceHandles(56:ptr out).
    packet(p, 64, true)?;
    let in_handle = read::<HANDLE>(p, 0);
    let attrs = read::<*const ObjectAttributes>(p, 8);
    let is_producer = read::<i32>(p, 16) != 0;
    let device = read::<u32>(p, 20);
    let fail_if_busy = read::<i32>(p, 24) != 0;
    let desired_access = read::<u32>(p, 28);
    let desired_textures = read::<u32>(p, 32);
    let event_handle = read::<HANDLE>(p, 40);
    let surface_capacity = read::<u32>(p, 48) as usize;
    let out_surfaces = read::<*mut HANDLE>(p, 56);

    if in_handle.is_null() == attrs.is_null() {
        return Err(INVALID);
    }
    if surface_capacity != 0 && out_surfaces.is_null() {
        return Err(INVALID);
    }
    if desired_access == 0 || desired_textures == 0 {
        return Err(ACCESS_DENIED);
    }

    let luid = device_luid(device)?;
    let available_event = lookup_optional_event(event_handle)?;

    let (swapchain, open_by_name_flags): (Arc<SwapChain>, Option<u32>) = if !in_handle.is_null() {
        (lookup_swapchain(in_handle)?, None)
    } else {
        let (flags, name) = crate::ntdll::kmt_attributes(attrs.cast())?;
        if flags & !0x42 != 0 {
            return Err(unsupported("swapchain object open flags"));
        }
        let name = name.ok_or(INVALID)?;
        let map = crate::thread::defer_lock(handles::named_objects());
        let (_, existing) = map
            .iter()
            .find(|(n, o)| n.eq_ignore_ascii_case(&name) && o.has_open_handles())
            .ok_or(NAME_NOT_FOUND)?;
        if !existing.as_any().is::<SwapChain>() {
            return Err(TYPE_MISMATCH);
        }
        let cloned = Arc::clone(existing);
        drop(map);
        let ptr = Arc::into_raw(cloned) as *const SwapChain;
        (Arc::from_raw(ptr), Some(flags))
    };

    if swapchain.access & GENERIC_ALL == 0
        && desired_access & !(swapchain.access | MAXIMUM_ALLOWED) != 0
    {
        return Err(ACCESS_DENIED);
    }
    if swapchain.luid != luid {
        return Err(INVALID);
    }

    // Snapshot surface slots under the swapchain lock, validate capacity and
    // role availability, then drop the lock before opening & validating KMT
    // resource handles so locks are never nested.
    let snapshot: Vec<Option<Arc<dyn KObject>>> = {
        let state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.abandoned {
            return Err(ABANDONED_SWAPCHAIN);
        }
        let role_occupied = if is_producer {
            state.producer.is_some()
        } else {
            state.consumer.is_some()
        };
        if role_occupied {
            return Err(ACCESS_DENIED);
        }
        let needed = state.surfaces.len();
        if surface_capacity < needed {
            drop(state);
            write(p, 48, needed as u32);
            return Err(BUFFER_TOO_SMALL);
        }
        state
            .surfaces
            .iter()
            .map(|slot| slot.as_ref().map(|s| Arc::clone(&s.obj)))
            .collect()
    };

    let needed = snapshot.len();
    if needed != 0 {
        let out_bytes = needed.checked_mul(8).ok_or(INVALID)?;
        if out_surfaces.is_null()
            || !guest::valid(out_surfaces as usize, out_bytes, true)
            || overlaps(p, 64, out_surfaces.cast(), out_bytes)
        {
            return Err(INVALID);
        }
    }

    let h_flags = open_by_name_flags.map(handle_flags).unwrap_or(0);
    let mut opened_handles: Vec<HANDLE> = Vec::new();
    opened_handles
        .try_reserve_exact(needed)
        .map_err(|_| NO_MEMORY)?;
    for slot in &snapshot {
        let Some(obj) = slot else {
            opened_handles.push(std::ptr::null_mut());
            continue;
        };
        let h = handles::insert_with_flags(Arc::clone(obj), h_flags);
        if let Err(err) = validate_surface(device, h) {
            handles::close(h);
            for prev in opened_handles {
                if !prev.is_null() {
                    handles::close(prev);
                }
            }
            return Err(err);
        }
        opened_handles.push(h);
    }

    let close_all = |hs: &[HANDLE]| {
        for &h in hs {
            if !h.is_null() {
                handles::close(h);
            }
        }
    };

    let mut state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.abandoned {
        drop(state);
        close_all(&opened_handles);
        return Err(ABANDONED_SWAPCHAIN);
    }
    let role_occupied = if is_producer {
        state.producer.is_some()
    } else {
        state.consumer.is_some()
    };
    if role_occupied {
        drop(state);
        close_all(&opened_handles);
        return Err(ACCESS_DENIED);
    }
    let matches_snapshot = state.surfaces.len() == snapshot.len()
        && state
            .surfaces
            .iter()
            .zip(snapshot.iter())
            .all(|(cur, snap)| match (cur, snap) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(&a.obj, b),
                _ => false,
            });
    if !matches_snapshot {
        let current_needed = state.surfaces.len();
        drop(state);
        close_all(&opened_handles);
        if surface_capacity < current_needed {
            write(p, 48, current_needed as u32);
            return Err(BUFFER_TOO_SMALL);
        }
        return Err(ALLOCATION_BUSY);
    }

    let endpoint = Endpoint {
        device,
        fail_if_busy,
        available_event,
        acquired: None,
    };
    if is_producer {
        state.producer = Some(endpoint);
    } else {
        state.consumer = Some(endpoint);
    }
    state.sync_events();
    drop(state);

    if let Some(flags) = open_by_name_flags {
        let new_handle = handles::insert_with_flags(swapchain, handle_flags(flags));
        write(p, 0, new_handle);
    }
    for (idx, h) in opened_handles.into_iter().enumerate() {
        out_surfaces.add(idx).write_unaligned(h);
    }
    write(p, 48, needed as u32);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenSwapChain(p: *mut u8) -> NTSTATUS {
    status(open_swapchain(p))
}

unsafe fn add_surface(p: *mut u8) -> Result {
    // D3DKMT_ADDSURFACETOSWAPCHAIN (x64): 32 bytes.
    // hNtSwapChain(0:HANDLE), bProducer(8:BOOL), hNtSurfaceHandle(16:HANDLE),
    // BufferIdx(24:UINT out).
    packet(p, 32, true)?;
    let sc_handle = read::<HANDLE>(p, 0);
    let is_producer = read::<i32>(p, 8) != 0;
    let surf_handle = read::<HANDLE>(p, 16);

    let swapchain = lookup_swapchain(sc_handle)?;
    let device = {
        let state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.abandoned {
            return Err(ABANDONED_SWAPCHAIN);
        }
        state.endpoint(is_producer)?.device
    };

    let obj = validate_surface(device, surf_handle)?;

    let mut state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.abandoned {
        return Err(ABANDONED_SWAPCHAIN);
    }
    state.endpoint(is_producer)?;
    if state
        .surfaces
        .iter()
        .any(|slot| slot.as_ref().is_some_and(|s| Arc::ptr_eq(&s.obj, &obj)))
    {
        return Err(INVALID);
    }

    let idx = if let Some(empty) = state.surfaces.iter().position(|s| s.is_none()) {
        state.free_queue.try_reserve(1).map_err(|_| NO_MEMORY)?;
        state.surfaces[empty] = Some(SurfaceSlot {
            obj,
            state: BufferState::Free,
            metadata: Vec::new(),
        });
        empty
    } else {
        if state.surfaces.len() >= MAX_SURFACES {
            return Err(NO_MEMORY);
        }
        state.surfaces.try_reserve(1).map_err(|_| NO_MEMORY)?;
        state.free_queue.try_reserve(1).map_err(|_| NO_MEMORY)?;
        let idx = state.surfaces.len();
        state.surfaces.push(Some(SurfaceSlot {
            obj,
            state: BufferState::Free,
            metadata: Vec::new(),
        }));
        idx
    };
    state.free_queue.push_back(idx);
    state.sync_events();
    drop(state);

    write(p, 24, idx as u32);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIAddSurfaceToSwapChain(p: *mut u8) -> NTSTATUS {
    status(add_surface(p))
}

unsafe fn remove_surface(p: *const u8) -> Result {
    // D3DKMT_REMOVESURFACEFROMSWAPCHAIN (x64): 32 bytes.
    // hNtSwapChain(0:HANDLE), bProducer(8:BOOL), hNtSurfaceHandle(16:HANDLE),
    // BufferIdx(24:UINT in).
    packet(p, 32, false)?;
    let sc_handle = read::<HANDLE>(p, 0);
    let is_producer = read::<i32>(p, 8) != 0;
    let surf_handle = read::<HANDLE>(p, 16);
    let idx = read::<u32>(p, 24) as usize;

    let swapchain = lookup_swapchain(sc_handle)?;
    let surf_obj = handles::get(surf_handle).ok_or(INVALID_HANDLE)?;
    if surf_obj.type_name() != "DxgkSharedResource" {
        return Err(TYPE_MISMATCH);
    }

    let mut state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.abandoned {
        return Err(ABANDONED_SWAPCHAIN);
    }
    state.endpoint(is_producer)?;
    let slot = state
        .surfaces
        .get(idx)
        .and_then(|s| s.as_ref())
        .ok_or(INVALID)?;
    if !Arc::ptr_eq(&slot.obj, &surf_obj) {
        return Err(INVALID);
    }
    if matches!(
        slot.state,
        BufferState::AcquiredByProducer | BufferState::AcquiredByConsumer
    ) {
        return Err(ALLOCATION_BUSY);
    }

    state.free_queue.retain(|&x| x != idx);
    state.ready_queue.retain(|&x| x != idx);
    state.surfaces[idx] = None;
    state.trim_trailing_empty_slots();
    state.sync_events();
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIRemoveSurfaceFromSwapChain(p: *const u8) -> NTSTATUS {
    status(remove_surface(p))
}

unsafe fn abandon_swapchain(p: *const u8) -> Result {
    // D3DKMT_ABANDONSWAPCHAIN (x64): 8 bytes.
    // hNtSwapChain(0:HANDLE).
    packet(p, 8, false)?;
    let swapchain = lookup_swapchain(read(p, 0))?;
    let mut state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
    state.abandoned = true;
    state.sync_events();
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIAbandonSwapChain(p: *const u8) -> NTSTATUS {
    status(abandon_swapchain(p))
}

unsafe fn unordered_present(p: *const u8) -> Result {
    // D3DKMT_UNORDEREDPRESENTSWAPCHAIN (x64): 32 bytes.
    // hNtSwapChain(0:HANDLE), bProducer(8:BOOL), PresentBufferIdx(12:UINT),
    // MetaDataSize(16:UINT), pMetaData(24:PVOID).
    packet(p, 32, false)?;
    let sc_handle = read::<HANDLE>(p, 0);
    let is_producer = read::<i32>(p, 8) != 0;
    let idx = read::<u32>(p, 12) as usize;
    let meta_size = read::<u32>(p, 16);
    let meta_ptr = read::<*const u8>(p, 24);

    if !is_producer {
        return Err(INVALID);
    }
    let swapchain = lookup_swapchain(sc_handle)?;
    let metadata = capture_metadata(meta_ptr, meta_size)?;

    let mut state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.abandoned {
        return Err(ABANDONED_SWAPCHAIN);
    }
    let prod_acquired = state.endpoint(true)?.acquired;
    let slot_state = state
        .surfaces
        .get(idx)
        .and_then(|s| s.as_ref())
        .ok_or(INVALID)?
        .state;

    match slot_state {
        BufferState::AcquiredByConsumer | BufferState::QueuedForConsumer => {
            return Err(ALLOCATION_BUSY);
        }
        BufferState::AcquiredByProducer => {
            if prod_acquired != Some(idx) {
                return Err(INVALID);
            }
            state.endpoint_mut(true)?.acquired = None;
        }
        BufferState::Free => {
            state.free_queue.retain(|&x| x != idx);
        }
    }

    let slot = state.surfaces[idx].as_mut().ok_or(INVALID)?;
    slot.metadata = metadata;
    slot.state = BufferState::QueuedForConsumer;
    state.ready_queue.push_back(idx);
    state.sync_events();
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIUnOrderedPresentSwapChain(p: *const u8) -> NTSTATUS {
    status(unordered_present(p))
}

unsafe fn release_swapchain(p: *const u8) -> Result {
    // D3DKMT_RELEASESWAPCHAIN (x64): 24 bytes.
    // hNtSwapChain(0:HANDLE), bProducer(8:BOOL), MetaDataSize(12:UINT),
    // pMetaData(16:PVOID).
    packet(p, 24, false)?;
    let sc_handle = read::<HANDLE>(p, 0);
    let is_producer = read::<i32>(p, 8) != 0;
    let meta_size = read::<u32>(p, 12);
    let meta_ptr = read::<*const u8>(p, 16);

    let swapchain = lookup_swapchain(sc_handle)?;
    let metadata = capture_metadata(meta_ptr, meta_size)?;

    let mut state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.abandoned {
        return Err(ABANDONED_SWAPCHAIN);
    }
    state.release_held_buffer(is_producer, metadata)
}

pub unsafe extern "win64" fn NtGdiDdDDIReleaseSwapChain(p: *const u8) -> NTSTATUS {
    status(release_swapchain(p))
}

unsafe fn acquire_swapchain(p: *mut u8) -> Result {
    // D3DKMT_ACQUIRESWAPCHAIN (x64): 48 bytes.
    // hNtSwapChain(0:HANDLE), bReleaseBeforeAcquire(8:BOOL), bProducer(12:BOOL),
    // ReleaseInfo(16..40:D3DKMT_RELEASESWAPCHAIN):
    //   hNtSwapChain(16), bProducer(24), MetaDataSize(28), pMetaData(32),
    // AcquiredBufferIdx(40:UINT out), AcquireMetadataSize(44:UINT out).
    packet(p, 48, true)?;
    let sc_handle = read::<HANDLE>(p, 0);
    let release_before = read::<i32>(p, 8) != 0;
    let is_producer = read::<i32>(p, 12) != 0;

    let swapchain = lookup_swapchain(sc_handle)?;
    let release_meta = if release_before {
        let rel_handle = read::<HANDLE>(p, 16);
        let rel_prod = read::<i32>(p, 24) != 0;
        let rel_size = read::<u32>(p, 28);
        let rel_ptr = read::<*const u8>(p, 32);
        if !rel_handle.is_null() {
            let rel_swap = lookup_swapchain(rel_handle)?;
            if !Arc::ptr_eq(&swapchain, &rel_swap) || rel_prod != is_producer {
                return Err(INVALID);
            }
        }
        Some(capture_metadata(rel_ptr, rel_size)?)
    } else {
        None
    };

    let mut state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.abandoned {
        return Err(ABANDONED_SWAPCHAIN);
    }
    let already_acquired = state.endpoint(is_producer)?.acquired;
    if let Some(meta) = release_meta {
        if already_acquired.is_none() {
            return Err(INVALID);
        }
        state.release_held_buffer(is_producer, meta)?;
    } else if already_acquired.is_some() {
        return Err(INVALID);
    }

    let (idx, meta_size) = if is_producer {
        let fail_if_busy = state.endpoint(true)?.fail_if_busy;
        let (idx, reclaimed) = if let Some(i) = state.free_queue.pop_front() {
            (i, false)
        } else if !fail_if_busy {
            let Some(i) = state.ready_queue.pop_front() else {
                state.sync_events();
                return Err(ALLOCATION_BUSY);
            };
            (i, true)
        } else {
            state.sync_events();
            return Err(ALLOCATION_BUSY);
        };
        let slot = state.surfaces[idx].as_mut().ok_or(INVALID)?;
        if reclaimed {
            slot.metadata.clear();
        }
        slot.state = BufferState::AcquiredByProducer;
        let meta_len = slot.metadata.len() as u32;
        state.endpoint_mut(true)?.acquired = Some(idx);
        state.sync_events();
        (idx, meta_len)
    } else {
        let Some(idx) = state.ready_queue.pop_front() else {
            state.sync_events();
            return Err(ALLOCATION_BUSY);
        };
        let slot = state.surfaces[idx].as_mut().ok_or(INVALID)?;
        slot.state = BufferState::AcquiredByConsumer;
        let meta_len = slot.metadata.len() as u32;
        state.endpoint_mut(false)?.acquired = Some(idx);
        state.sync_events();
        (idx, meta_len)
    };
    drop(state);

    write(p, 40, idx as u32);
    write(p, 44, meta_size);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIAcquireSwapChain(p: *mut u8) -> NTSTATUS {
    status(acquire_swapchain(p))
}

unsafe fn get_set_metadata(p: *mut u8) -> Result {
    // D3DKMT_GETSETSWAPCHAINMETADATA (x64): 40 bytes.
    // hNtSwapChain(0:HANDLE), bSetMetaData(8:BOOL), bProducer(12:BOOL),
    // bGlobalMetaData(16:BOOL), BufferSize(20:UINT), pBuffer(24:PVOID),
    // DataCopied(32:UINT out).
    packet(p, 40, true)?;
    let sc_handle = read::<HANDLE>(p, 0);
    let is_set = read::<i32>(p, 8) != 0;
    let is_producer = read::<i32>(p, 12) != 0;
    let is_global = read::<i32>(p, 16) != 0;
    let buf_size = read::<u32>(p, 20);
    let buf_ptr = read::<*mut u8>(p, 24);

    let swapchain = lookup_swapchain(sc_handle)?;

    if is_set {
        let incoming = capture_metadata(buf_ptr, buf_size)?;
        let mut state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.abandoned {
            return Err(ABANDONED_SWAPCHAIN);
        }
        let acquired = state.endpoint(is_producer)?.acquired;
        if is_global {
            state.global_metadata = incoming;
        } else {
            let idx = acquired.ok_or(INVALID)?;
            let slot = state
                .surfaces
                .get_mut(idx)
                .and_then(|s| s.as_mut())
                .ok_or(INVALID)?;
            slot.metadata = incoming;
        }
        drop(state);
        write(p, 32, buf_size);
        return Ok(());
    }

    let state = swapchain.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.abandoned {
        return Err(ABANDONED_SWAPCHAIN);
    }
    let acquired = state.endpoint(is_producer)?.acquired;
    let src: &[u8] = if is_global {
        &state.global_metadata
    } else {
        let idx = acquired.ok_or(INVALID)?;
        let slot = state
            .surfaces
            .get(idx)
            .and_then(|s| s.as_ref())
            .ok_or(INVALID)?;
        &slot.metadata
    };
    let needed = src.len();
    if needed == 0 {
        drop(state);
        write(p, 32, 0u32);
        return Ok(());
    }
    if (buf_size as usize) < needed {
        drop(state);
        write(p, 32, needed as u32);
        return Err(BUFFER_TOO_SMALL);
    }
    if buf_ptr.is_null()
        || !guest::valid(buf_ptr as usize, needed, true)
        || overlaps(p, 40, buf_ptr, needed)
    {
        return Err(INVALID);
    }
    std::ptr::copy_nonoverlapping(src.as_ptr(), buf_ptr, needed);
    drop(state);
    write(p, 32, needed as u32);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetSetSwapChainMetadata(p: *mut u8) -> NTSTATUS {
    status(get_set_metadata(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::adapter as dxgi;
    use crate::misc::win32u::{adapter, UnicodeString};
    use std::ptr::{null, null_mut};

    const UNSUPPORTED_ST: NTSTATUS = 0xc000_00bbu32 as i32;

    #[repr(align(4096))]
    struct Page([u8; 4096]);

    unsafe fn open_adapter() -> Option<u32> {
        let luid = dxgi::adapter_luid();
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        let st = adapter::open_from_luid(pkt.as_mut_ptr().cast());
        if luid == 0 {
            assert_eq!(st, INVALID);
            return None;
        }
        assert_eq!(st, STATUS_SUCCESS);
        Some(pkt[2])
    }

    unsafe fn close_adapter(h: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(h).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_device(ad: u32) -> u32 {
        let mut buf = [0u8; 64];
        write(buf.as_mut_ptr(), 0, ad);
        assert_eq!(
            kmt::NtGdiDdDDICreateDevice(buf.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let dev = read::<u32>(buf.as_ptr(), 12);
        assert_ne!(dev, 0);
        dev
    }

    unsafe fn destroy_device(dev: u32) {
        assert_eq!(
            kmt::NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(dev).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_shared_surface(dev: u32, page: *mut u8, runtime: &[u8]) -> (u32, u32, HANDLE) {
        let standard = [1u64, 4096u64, 0u64];
        let mut info = [0u8; 96];
        write(info.as_mut_ptr(), 8, page);
        let mut desc = [0u8; 72];
        write(desc.as_mut_ptr(), 0, dev);
        if !runtime.is_empty() {
            write(desc.as_mut_ptr(), 16, runtime.as_ptr());
            write(desc.as_mut_ptr(), 24, runtime.len() as u32);
        }
        write(desc.as_mut_ptr(), 32, standard.as_ptr());
        write(desc.as_mut_ptr(), 44, 1u32);
        write(desc.as_mut_ptr(), 48, info.as_mut_ptr());
        // STANDARD | EXISTING_SYS_MEM | CREATE_RESOURCE | CREATE_SHARED | NT_SHARING
        write(desc.as_mut_ptr(), 56, 0x10063u32);
        assert_eq!(
            kmt::NtGdiDdDDICreateAllocation2(desc.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let res = read::<u32>(desc.as_ptr(), 4);
        let alloc = read::<u32>(info.as_ptr(), 0);
        assert_ne!(res, 0);
        assert_ne!(alloc, 0);

        let mut nt_handle: HANDLE = null_mut();
        assert_eq!(
            kmt::NtGdiDdDDIShareObjects(1, &res, null(), 0x1000_0000, &mut nt_handle),
            STATUS_SUCCESS
        );
        assert!(!nt_handle.is_null());
        (res, alloc, nt_handle)
    }

    unsafe fn destroy_resource(dev: u32, res: u32) {
        let mut pkt = [0u8; 24];
        write(pkt.as_mut_ptr(), 0, [dev, res]);
        assert_eq!(
            kmt::NtGdiDdDDIDestroyAllocation2(pkt.as_ptr()),
            STATUS_SUCCESS
        );
    }

    fn make_event(manual_reset: bool) -> (HANDLE, Arc<Event>) {
        let ev = Arc::new(Event::new(manual_reset, false, None));
        let h = handles::insert(ev.clone());
        (h, ev)
    }

    #[test]
    fn kmtswap_null_invalid_and_unaligned_packet_checks() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NtGdiDdDDICreateSwapChain(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIOpenSwapChain(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIAddSurfaceToSwapChain(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIRemoveSurfaceFromSwapChain(null()), INVALID);
            assert_eq!(NtGdiDdDDIAbandonSwapChain(null()), INVALID);
            assert_eq!(NtGdiDdDDIUnOrderedPresentSwapChain(null()), INVALID);
            assert_eq!(NtGdiDdDDIReleaseSwapChain(null()), INVALID);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIGetSetSwapChainMetadata(null_mut()), INVALID);

            let Some(ad) = open_adapter() else {
                return;
            };
            let dev = make_device(ad);
            let mut page = Page([0x11; 4096]);
            let (res, _alloc, surf_h) = make_shared_surface(dev, page.0.as_mut_ptr(), b"rt0");
            let (ev_h, _ev) = make_event(true);

            // Wrong handle type / invalid handle across operations.
            let mut abandon = [0u8; 8];
            write(abandon.as_mut_ptr(), 0, 0x1234_5678usize as HANDLE);
            assert_eq!(NtGdiDdDDIAbandonSwapChain(abandon.as_ptr()), INVALID_HANDLE);
            write(abandon.as_mut_ptr(), 0, ev_h);
            assert_eq!(NtGdiDdDDIAbandonSwapChain(abandon.as_ptr()), TYPE_MISMATCH);
            write(abandon.as_mut_ptr(), 0, surf_h);
            assert_eq!(NtGdiDdDDIAbandonSwapChain(abandon.as_ptr()), TYPE_MISMATCH);

            // CreateSwapChain negative checks using unaligned packet with guard bytes.
            let mut create_raw = [0x5au8; 58];
            let cp = create_raw.as_mut_ptr().add(1);
            write(cp, 0, 1i32); // bProducer
            write(cp, 4, dev);
            write(cp, 8, null::<ObjectAttributes>());
            write(cp, 16, 0u32); // DesiredAccess == 0
            write(cp, 20, 0u32);
            write(cp, 24, null::<HANDLE>());
            write(cp, 32, 1i32);
            write(cp, 40, null_mut::<std::ffi::c_void>());
            write(cp, 48, null_mut::<std::ffi::c_void>());
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), ACCESS_DENIED);

            write(cp, 16, 0x1000_0000u32);
            write(cp, 4, 0u32); // invalid device
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), INVALID);

            write(cp, 4, dev);
            write(cp, 20, 1u32); // SurfaceCount == 1, null pNtSurfaceHandles
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), INVALID);

            // Surface array overlapping the 56-byte packet is rejected.
            write(cp, 24, cp.add(48) as *const HANDLE);
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), INVALID);

            // Non-resource handle in pNtSurfaceHandles is rejected.
            let bad_surfaces = [ev_h];
            write(cp, 24, bad_surfaces.as_ptr());
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), TYPE_MISMATCH);

            // Duplicate surface handles are rejected.
            let dup_surfaces = [surf_h, surf_h];
            write(cp, 20, 2u32);
            write(cp, 24, dup_surfaces.as_ptr());
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), INVALID);

            // Invalid BufferAvailableEvent (wrong type / bogus handle).
            let one_surface = [surf_h];
            write(cp, 20, 1u32);
            write(cp, 24, one_surface.as_ptr());
            write(cp, 40, surf_h); // resource handle instead of event
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), TYPE_MISMATCH);
            write(cp, 40, 0x7777_0000usize as HANDLE);
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), INVALID_HANDLE);
            write(cp, 40, null_mut::<std::ffi::c_void>());

            // Unsupported OBJ_OPENIF flag in OBJECT_ATTRIBUTES.
            let bad_attrs = ObjectAttributes {
                length: 48,
                _pad: 0,
                root: 0,
                name: null(),
                attributes: 0x80,
                _pad2: 0,
                security: null(),
                qos: null(),
            };
            write(cp, 8, &bad_attrs as *const ObjectAttributes);
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), UNSUPPORTED_ST);
            write(cp, 8, null::<ObjectAttributes>());

            // Revoking shared resource access via ConfigureSharedResource blocks creation.
            let mut cfg = [0u8; 32];
            write(cfg.as_mut_ptr(), 0, [dev, res]);
            write(cfg.as_mut_ptr(), 8, 0u8); // IsDwm = FALSE
            write(cfg.as_mut_ptr(), 16, handles::CURRENT_PROCESS);
            write(cfg.as_mut_ptr(), 24, 0u8); // AllowAccess = FALSE
            assert_eq!(
                kmt::NtGdiDdDDIConfigureSharedResource(cfg.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), ACCESS_DENIED);
            assert_eq!((create_raw[0], create_raw[57]), (0x5a, 0x5a));

            handles::close(ev_h);
            handles::close(surf_h);
            destroy_resource(dev, res);
            destroy_device(dev);
            close_adapter(ad);
        }
    }

    #[test]
    fn kmtswap_producer_consumer_lifecycle_events_metadata_and_abandon() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let Some(ad) = open_adapter() else {
                return;
            };
            let prod_dev = make_device(ad);
            let cons_dev = make_device(ad);

            let mut page0 = Page([0x21; 4096]);
            let mut page1 = Page([0x42; 4096]);
            let mut page2 = Page([0x63; 4096]);
            let (res0, _a0, h_s0) = make_shared_surface(prod_dev, page0.0.as_mut_ptr(), b"surf0");
            let (res1, _a1, h_s1) = make_shared_surface(prod_dev, page1.0.as_mut_ptr(), b"surf1");
            let (res2, _a2, h_s2) = make_shared_surface(prod_dev, page2.0.as_mut_ptr(), b"surf2");

            let (prod_ev_h, prod_ev) = make_event(true);
            let (cons_ev_h, cons_ev) = make_event(true);

            let mut utf16: Vec<u16> = r"\BaseNamedObjects\KmtSwapUnitNamed"
                .encode_utf16()
                .collect();
            let name_us = UnicodeString {
                length: (utf16.len() * 2) as u16,
                maximum_length: (utf16.len() * 2) as u16,
                _pad: 0,
                buffer: utf16.as_mut_ptr(),
            };
            let attrs = ObjectAttributes {
                length: 48,
                _pad: 0,
                root: 0,
                name: &name_us,
                attributes: 0x40, // OBJ_CASE_INSENSITIVE
                _pad2: 0,
                security: null(),
                qos: null(),
            };

            let init_surfaces = [h_s0, h_s1];
            let mut create_raw = [0x99u8; 58];
            let cp = create_raw.as_mut_ptr().add(1);
            write(cp, 0, 1i32); // bProducer = TRUE
            write(cp, 4, prod_dev);
            write(cp, 8, &attrs as *const ObjectAttributes);
            write(cp, 16, 0x1000_0000u32); // GENERIC_ALL
            write(cp, 20, 2u32);
            write(cp, 24, init_surfaces.as_ptr());
            write(cp, 32, 1i32); // bFailAcquireIfSurfaceBusy = TRUE
            write(cp, 36, 0x7777_8888u32); // interior padding sentinel
            write(cp, 40, prod_ev_h);
            write(cp, 48, null_mut::<std::ffi::c_void>());
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), STATUS_SUCCESS);
            let prod_sc = read::<HANDLE>(cp, 48);
            assert!(!prod_sc.is_null());
            assert_eq!(read::<u32>(cp, 36), 0x7777_8888);
            assert_eq!((create_raw[0], create_raw[57]), (0x99, 0x99));
            assert!(prod_ev.diag_state().0);

            // Duplicate named create returns NAME_COLLISION.
            assert_eq!(NtGdiDdDDICreateSwapChain(cp), NAME_COLLISION);

            // OpenSwapChain negative checks + two-call size query + named consumer open.
            let mut open_raw = [0x66u8; 66];
            let op = open_raw.as_mut_ptr().add(1);
            write(op, 0, null_mut::<std::ffi::c_void>());
            write(op, 8, null::<ObjectAttributes>());
            write(op, 16, 0i32); // consumer
            write(op, 20, cons_dev);
            write(op, 24, 1i32);
            write(op, 28, 0x1000_0000u32);
            write(op, 32, 0x1000_0000u32);
            write(op, 36, 0x1122_3344u32); // padding sentinel
            write(op, 40, cons_ev_h);
            write(op, 48, 0u32);
            write(op, 52, 0x5566_7788u32); // padding sentinel
            write(op, 56, null_mut::<HANDLE>());
            // Both hNtSwapChain and pObjectAttributes NULL -> INVALID.
            assert_eq!(NtGdiDdDDIOpenSwapChain(op), INVALID);
            // Both non-NULL -> INVALID.
            write(op, 0, prod_sc);
            write(op, 8, &attrs as *const ObjectAttributes);
            assert_eq!(NtGdiDdDDIOpenSwapChain(op), INVALID);

            // Query by name with SurfaceCount == 0 -> BUFFER_TOO_SMALL, writes SurfaceCount = 2.
            write(op, 0, null_mut::<std::ffi::c_void>());
            assert_eq!(NtGdiDdDDIOpenSwapChain(op), BUFFER_TOO_SMALL);
            assert_eq!(read::<u32>(op, 48), 2);
            assert!(read::<HANDLE>(op, 0).is_null());

            // Already-occupied producer role -> ACCESS_DENIED.
            let mut cons_surfaces: [HANDLE; 2] = [null_mut(); 2];
            write(op, 16, 1i32); // bProducer = TRUE (already owned)
            write(op, 48, 2u32);
            write(op, 56, cons_surfaces.as_mut_ptr());
            assert_eq!(NtGdiDdDDIOpenSwapChain(op), ACCESS_DENIED);

            // Zero texture access -> ACCESS_DENIED.
            write(op, 16, 0i32);
            write(op, 32, 0u32);
            assert_eq!(NtGdiDdDDIOpenSwapChain(op), ACCESS_DENIED);
            write(op, 32, 0x1000_0000u32);

            // Real consumer open by name.
            assert_eq!(NtGdiDdDDIOpenSwapChain(op), STATUS_SUCCESS);
            let cons_sc = read::<HANDLE>(op, 0);
            assert!(!cons_sc.is_null());
            assert_ne!(cons_sc, prod_sc);
            assert_eq!(read::<u32>(op, 48), 2);
            assert_eq!(read::<u32>(op, 36), 0x1122_3344);
            assert_eq!(read::<u32>(op, 52), 0x5566_7788);
            assert_eq!((open_raw[0], open_raw[65]), (0x66, 0x66));
            assert!(!cons_surfaces[0].is_null() && !cons_surfaces[1].is_null());
            assert!(!cons_ev.diag_state().0);

            // Verify consumer's returned surface handles are real DxgkSharedResource handles.
            let mut qinfo = [0u8; 40];
            write(qinfo.as_mut_ptr(), 0, cons_dev);
            write(qinfo.as_mut_ptr(), 8, cons_surfaces[0]);
            assert_eq!(
                kmt::NtGdiDdDDIQueryResourceInfoFromNtHandle(qinfo.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u32>(qinfo.as_ptr(), 24), 5); // "surf0"

            // Second consumer open is denied.
            write(op, 0, null_mut::<std::ffi::c_void>());
            assert_eq!(NtGdiDdDDIOpenSwapChain(op), ACCESS_DENIED);

            // Global metadata: empty read -> 0 bytes; write -> read back; short buffer -> BUFFER_TOO_SMALL.
            let mut meta_raw = [0x33u8; 42];
            let mp = meta_raw.as_mut_ptr().add(1);
            write(mp, 0, cons_sc);
            write(mp, 8, 0i32); // GET
            write(mp, 12, 0i32); // consumer
            write(mp, 16, 1i32); // global
            write(mp, 20, 0u32);
            write(mp, 24, null_mut::<u8>());
            write(mp, 32, 0xffff_ffffu32);
            assert_eq!(NtGdiDdDDIGetSetSwapChainMetadata(mp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(mp, 32), 0);

            // Surface metadata before acquire fails with INVALID.
            write(mp, 16, 0i32);
            assert_eq!(NtGdiDdDDIGetSetSwapChainMetadata(mp), INVALID);

            // Producer sets global metadata.
            let global_payload = b"HDR10-meta";
            write(mp, 0, prod_sc);
            write(mp, 8, 1i32); // SET
            write(mp, 12, 1i32); // producer
            write(mp, 16, 1i32); // global
            write(mp, 20, global_payload.len() as u32);
            write(mp, 24, global_payload.as_ptr() as *mut u8);
            assert_eq!(NtGdiDdDDIGetSetSwapChainMetadata(mp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(mp, 32), global_payload.len() as u32);

            // Consumer reads global metadata with too-small buffer, then exact buffer.
            let mut out_buf = [0u8; 32];
            write(mp, 0, cons_sc);
            write(mp, 8, 0i32);
            write(mp, 12, 0i32);
            write(mp, 20, 4u32);
            write(mp, 24, out_buf.as_mut_ptr());
            assert_eq!(NtGdiDdDDIGetSetSwapChainMetadata(mp), BUFFER_TOO_SMALL);
            assert_eq!(read::<u32>(mp, 32), global_payload.len() as u32);

            write(mp, 20, out_buf.len() as u32);
            assert_eq!(NtGdiDdDDIGetSetSwapChainMetadata(mp), STATUS_SUCCESS);
            assert_eq!(read::<u32>(mp, 32), global_payload.len() as u32);
            assert_eq!(&out_buf[..global_payload.len()], global_payload);
            assert_eq!((meta_raw[0], meta_raw[41]), (0x33, 0x33));

            // Consumer acquire fails before any frame is released.
            let mut acq_raw = [0x77u8; 50];
            let ap = acq_raw.as_mut_ptr().add(1);
            write(ap, 0, cons_sc);
            write(ap, 8, 0i32);
            write(ap, 12, 0i32);
            write(ap, 40, 0xdead_beefu32);
            write(ap, 44, 0xdead_beefu32);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), ALLOCATION_BUSY);
            assert_eq!(read::<u32>(ap, 40), 0xdead_beef);

            // Producer acquires buffer 0, fails double acquire, releases with "frame-0".
            write(ap, 0, prod_sc);
            write(ap, 8, 0i32);
            write(ap, 12, 1i32);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), STATUS_SUCCESS);
            assert_eq!(read::<u32>(ap, 40), 0);
            assert_eq!(read::<u32>(ap, 44), 0);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), INVALID);

            let mut rel = [0u8; 24];
            let frame0 = b"frame-0";
            write(rel.as_mut_ptr(), 0, prod_sc);
            write(rel.as_mut_ptr(), 8, 1i32);
            write(rel.as_mut_ptr(), 12, frame0.len() as u32);
            write(rel.as_mut_ptr(), 16, frame0.as_ptr() as *mut u8);
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);
            assert!(cons_ev.diag_state().0);

            // Producer acquires buffer 1 (exhausting free buffers -> prod_ev reset) and releases "frame-1".
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), STATUS_SUCCESS);
            assert_eq!(read::<u32>(ap, 40), 1);
            assert!(!prod_ev.diag_state().0);

            let frame1 = b"frame-1";
            write(rel.as_mut_ptr(), 12, frame1.len() as u32);
            write(rel.as_mut_ptr(), 16, frame1.as_ptr() as *mut u8);
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);

            // Both surfaces are queued; with bFailAcquireIfSurfaceBusy=TRUE producer gets ALLOCATION_BUSY.
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), ALLOCATION_BUSY);

            // Consumer acquires buffer 0, reads "frame-0", then atomically releases 0 ("ack-0") & acquires 1.
            write(ap, 0, cons_sc);
            write(ap, 8, 0i32);
            write(ap, 12, 0i32);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), STATUS_SUCCESS);
            assert_eq!(read::<u32>(ap, 40), 0);
            assert_eq!(read::<u32>(ap, 44), frame0.len() as u32);

            write(mp, 0, cons_sc);
            write(mp, 8, 0i32);
            write(mp, 12, 0i32);
            write(mp, 16, 0i32); // surface metadata
            write(mp, 20, out_buf.len() as u32);
            write(mp, 24, out_buf.as_mut_ptr());
            assert_eq!(NtGdiDdDDIGetSetSwapChainMetadata(mp), STATUS_SUCCESS);
            assert_eq!(&out_buf[..frame0.len()], frame0);

            let ack0 = b"ack-0";
            write(ap, 8, 1i32); // bReleaseBeforeAcquire = TRUE
            write(ap, 16, cons_sc);
            write(ap, 24, 0i32);
            write(ap, 28, ack0.len() as u32);
            write(ap, 32, ack0.as_ptr() as *mut u8);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), STATUS_SUCCESS);
            assert_eq!(read::<u32>(ap, 40), 1);
            assert_eq!(read::<u32>(ap, 44), frame1.len() as u32);
            assert!(prod_ev.diag_state().0);

            // Consumer releases buffer 1.
            write(rel.as_mut_ptr(), 0, cons_sc);
            write(rel.as_mut_ptr(), 8, 0i32);
            write(rel.as_mut_ptr(), 12, 0u32);
            write(rel.as_mut_ptr(), 16, null_mut::<u8>());
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);

            // Producer acquires buffer 0 and sees consumer's "ack-0" release metadata.
            write(ap, 0, prod_sc);
            write(ap, 8, 0i32);
            write(ap, 12, 1i32);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), STATUS_SUCCESS);
            assert_eq!(read::<u32>(ap, 40), 0);
            assert_eq!(read::<u32>(ap, 44), ack0.len() as u32);
            assert_eq!((acq_raw[0], acq_raw[49]), (0x77, 0x77));

            write(rel.as_mut_ptr(), 0, prod_sc);
            write(rel.as_mut_ptr(), 8, 1i32);
            write(rel.as_mut_ptr(), 12, 0u32);
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);
            write(ap, 0, cons_sc);
            write(ap, 8, 0i32);
            write(ap, 12, 0i32);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), STATUS_SUCCESS);
            write(rel.as_mut_ptr(), 0, cons_sc);
            write(rel.as_mut_ptr(), 8, 0i32);
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);

            // AddSurfaceToSwapChain -> idx 2, duplicate fails, UnOrderedPresent -> consumer acquires idx 2.
            let mut add_pkt = [0u8; 32];
            write(add_pkt.as_mut_ptr(), 0, prod_sc);
            write(add_pkt.as_mut_ptr(), 8, 1i32);
            write(add_pkt.as_mut_ptr(), 16, h_s2);
            assert_eq!(
                NtGdiDdDDIAddSurfaceToSwapChain(add_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u32>(add_pkt.as_ptr(), 24), 2);
            assert_eq!(
                NtGdiDdDDIAddSurfaceToSwapChain(add_pkt.as_mut_ptr()),
                INVALID
            );

            let mut unord = [0u8; 32];
            let unord_meta = b"unord-2";
            write(unord.as_mut_ptr(), 0, cons_sc);
            write(unord.as_mut_ptr(), 8, 0i32); // consumer not allowed
            write(unord.as_mut_ptr(), 12, 2u32);
            assert_eq!(NtGdiDdDDIUnOrderedPresentSwapChain(unord.as_ptr()), INVALID);

            write(unord.as_mut_ptr(), 0, prod_sc);
            write(unord.as_mut_ptr(), 8, 1i32);
            write(unord.as_mut_ptr(), 12, 2u32);
            write(unord.as_mut_ptr(), 16, unord_meta.len() as u32);
            write(unord.as_mut_ptr(), 24, unord_meta.as_ptr() as *mut u8);
            assert_eq!(
                NtGdiDdDDIUnOrderedPresentSwapChain(unord.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), STATUS_SUCCESS);
            assert_eq!(read::<u32>(ap, 40), 2);
            assert_eq!(read::<u32>(ap, 44), unord_meta.len() as u32);

            // Cannot remove buffer 2 while acquired by consumer.
            let mut rem = [0u8; 32];
            write(rem.as_mut_ptr(), 0, prod_sc);
            write(rem.as_mut_ptr(), 8, 1i32);
            write(rem.as_mut_ptr(), 16, h_s2);
            write(rem.as_mut_ptr(), 24, 2u32);
            assert_eq!(
                NtGdiDdDDIRemoveSurfaceFromSwapChain(rem.as_ptr()),
                ALLOCATION_BUSY
            );
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);

            // Wrong handle for slot 2 fails; matching handle succeeds; second remove fails.
            write(rem.as_mut_ptr(), 16, h_s0);
            assert_eq!(NtGdiDdDDIRemoveSurfaceFromSwapChain(rem.as_ptr()), INVALID);
            write(rem.as_mut_ptr(), 16, h_s2);
            assert_eq!(
                NtGdiDdDDIRemoveSurfaceFromSwapChain(rem.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDIRemoveSurfaceFromSwapChain(rem.as_ptr()), INVALID);

            // AbandonSwapChain sets both events and rejects subsequent operations.
            let mut ab = [0u8; 8];
            write(ab.as_mut_ptr(), 0, prod_sc);
            assert_eq!(NtGdiDdDDIAbandonSwapChain(ab.as_ptr()), STATUS_SUCCESS);
            assert!(prod_ev.diag_state().0 && cons_ev.diag_state().0);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(ap), ABANDONED_SWAPCHAIN);
            assert_eq!(
                NtGdiDdDDIReleaseSwapChain(rel.as_ptr()),
                ABANDONED_SWAPCHAIN
            );
            assert_eq!(
                NtGdiDdDDIAddSurfaceToSwapChain(add_pkt.as_mut_ptr()),
                ABANDONED_SWAPCHAIN
            );
            assert_eq!(
                NtGdiDdDDIRemoveSurfaceFromSwapChain(rem.as_ptr()),
                ABANDONED_SWAPCHAIN
            );
            assert_eq!(
                NtGdiDdDDIUnOrderedPresentSwapChain(unord.as_ptr()),
                ABANDONED_SWAPCHAIN
            );
            assert_eq!(NtGdiDdDDIGetSetSwapChainMetadata(mp), ABANDONED_SWAPCHAIN);
            assert_eq!(NtGdiDdDDIAbandonSwapChain(ab.as_ptr()), STATUS_SUCCESS);

            // Closing all handles unregisters the named swapchain.
            handles::close(cons_surfaces[0]);
            handles::close(cons_surfaces[1]);
            handles::close(cons_sc);
            handles::close(prod_sc);

            write(op, 0, null_mut::<std::ffi::c_void>());
            write(op, 8, &attrs as *const ObjectAttributes);
            assert_eq!(NtGdiDdDDIOpenSwapChain(op), NAME_NOT_FOUND);

            handles::close(prod_ev_h);
            handles::close(cons_ev_h);
            handles::close(h_s0);
            handles::close(h_s1);
            handles::close(h_s2);
            destroy_resource(prod_dev, res0);
            destroy_resource(prod_dev, res1);
            destroy_resource(prod_dev, res2);
            destroy_device(cons_dev);
            destroy_device(prod_dev);
            close_adapter(ad);
        }
    }

    #[test]
    fn kmtswap_reclaim_unconsumed_and_sparse_slot_open() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let Some(ad) = open_adapter() else {
                return;
            };
            let dev = make_device(ad);
            let mut page0 = Page([0xaa; 4096]);
            let mut page1 = Page([0xbb; 4096]);
            let (res0, _a0, h_s0) = make_shared_surface(dev, page0.0.as_mut_ptr(), b"p0");
            let (res1, _a1, h_s1) = make_shared_surface(dev, page1.0.as_mut_ptr(), b"p1");

            // Anonymous swapchain with bFailAcquireIfSurfaceBusy = FALSE.
            let init = [h_s0, h_s1];
            let mut create = [0u8; 56];
            write(create.as_mut_ptr(), 0, 1i32); // producer
            write(create.as_mut_ptr(), 4, dev);
            write(create.as_mut_ptr(), 16, 0x1000_0000u32);
            write(create.as_mut_ptr(), 20, 2u32);
            write(create.as_mut_ptr(), 24, init.as_ptr());
            write(create.as_mut_ptr(), 32, 0i32); // bFailAcquireIfSurfaceBusy = FALSE
            assert_eq!(
                NtGdiDdDDICreateSwapChain(create.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let sc = read::<HANDLE>(create.as_ptr(), 48);
            assert!(!sc.is_null());

            // Remove slot 0 before consumer opens -> sparse table [None, Some(s1)].
            let mut rem = [0u8; 32];
            write(rem.as_mut_ptr(), 0, sc);
            write(rem.as_mut_ptr(), 8, 1i32);
            write(rem.as_mut_ptr(), 16, h_s0);
            write(rem.as_mut_ptr(), 24, 0u32);
            assert_eq!(
                NtGdiDdDDIRemoveSurfaceFromSwapChain(rem.as_ptr()),
                STATUS_SUCCESS
            );

            // Consumer opens by existing handle and observes SurfaceCount == 2 with slot 0 NULL.
            let mut out_handles: [HANDLE; 2] = [0x1usize as HANDLE; 2];
            let mut open = [0u8; 64];
            write(open.as_mut_ptr(), 0, sc);
            write(open.as_mut_ptr(), 16, 0i32);
            write(open.as_mut_ptr(), 20, dev);
            write(open.as_mut_ptr(), 24, 0i32);
            write(open.as_mut_ptr(), 28, 0x1000_0000u32);
            write(open.as_mut_ptr(), 32, 0x1000_0000u32);
            write(open.as_mut_ptr(), 48, 2u32);
            write(open.as_mut_ptr(), 56, out_handles.as_mut_ptr());
            assert_eq!(NtGdiDdDDIOpenSwapChain(open.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<HANDLE>(open.as_ptr(), 0), sc);
            assert_eq!(read::<u32>(open.as_ptr(), 48), 2);
            assert!(out_handles[0].is_null());
            assert!(!out_handles[1].is_null());

            // Re-adding h_s0 reuses sparse slot 0.
            let mut add = [0u8; 32];
            write(add.as_mut_ptr(), 0, sc);
            write(add.as_mut_ptr(), 8, 1i32);
            write(add.as_mut_ptr(), 16, h_s0);
            assert_eq!(
                NtGdiDdDDIAddSurfaceToSwapChain(add.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u32>(add.as_ptr(), 24), 0);

            // Producer queues both buffers (1 then 0), then reclaims oldest unconsumed (1).
            let mut acq = [0u8; 48];
            let mut rel = [0u8; 24];
            write(acq.as_mut_ptr(), 0, sc);
            write(acq.as_mut_ptr(), 12, 1i32);
            write(rel.as_mut_ptr(), 0, sc);
            write(rel.as_mut_ptr(), 8, 1i32);

            assert_eq!(NtGdiDdDDIAcquireSwapChain(acq.as_mut_ptr()), STATUS_SUCCESS);
            let first = read::<u32>(acq.as_ptr(), 40);
            let m0 = b"stale";
            write(rel.as_mut_ptr(), 12, m0.len() as u32);
            write(rel.as_mut_ptr(), 16, m0.as_ptr() as *mut u8);
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);

            assert_eq!(NtGdiDdDDIAcquireSwapChain(acq.as_mut_ptr()), STATUS_SUCCESS);
            let second = read::<u32>(acq.as_ptr(), 40);
            assert_ne!(first, second);
            let m1 = b"fresh-frame";
            write(rel.as_mut_ptr(), 12, m1.len() as u32);
            write(rel.as_mut_ptr(), 16, m1.as_ptr() as *mut u8);
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);

            // Both queued; bFailAcquireIfSurfaceBusy=FALSE reclaims `first` and drops "stale".
            assert_eq!(NtGdiDdDDIAcquireSwapChain(acq.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<u32>(acq.as_ptr(), 40), first);
            assert_eq!(read::<u32>(acq.as_ptr(), 44), 0);

            // Consumer receives `second` with "fresh-frame".
            write(acq.as_mut_ptr(), 12, 0i32);
            assert_eq!(NtGdiDdDDIAcquireSwapChain(acq.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<u32>(acq.as_ptr(), 40), second);
            assert_eq!(read::<u32>(acq.as_ptr(), 44), m1.len() as u32);

            // Consumer can remove slot `second` after releasing using consumer's opened handle (for slot 1).
            write(rel.as_mut_ptr(), 8, 0i32);
            write(rel.as_mut_ptr(), 12, 0u32);
            assert_eq!(NtGdiDdDDIReleaseSwapChain(rel.as_ptr()), STATUS_SUCCESS);

            handles::close(out_handles[1]);
            handles::close(sc);
            handles::close(h_s0);
            handles::close(h_s1);
            destroy_resource(dev, res0);
            destroy_resource(dev, res1);
            destroy_device(dev);
            close_adapter(ad);
        }
    }
}
