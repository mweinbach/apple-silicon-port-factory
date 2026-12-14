//! Verified Win64 guest operations for remaining `dcomp.dll` ordinal exports:
//! - `#1017` (`dcomp_ord_1017`, RVA `0x061b20` = `DCompositionCreateDevice2` alias)
//! - `#1031` (`dcomp_ord_1031`, RVA `0x062020`, `DCompositionGetFrameStatistics`)
//! - `#1038` (`dcomp_ord_1038`, RVA `0x008180`, open shared visual handle as `IDCompositionTarget`)
//! - `#1039` (`dcomp_ord_1039`, RVA `0x0ae620`, create shared visual + bound `IDCompositionTarget`)
//! - `#1041` (`dcomp_ord_1041`, RVA `0x005c40`, create shared visual + shared visual kernel handle)
//!
//! All state operates strictly on live `dcomp` devices, visuals, committed frame
//! history (`super::frames`), and kernel handle table entries (`crate::handles`).
//! Guest memory I/O is unaligned and bounds-checked, and caller-supplied COM
//! callbacks are validated before dispatch.

use super::frames::{dcomp_frame_stats_to_le_bytes, frame_statistics_snapshot};
use super::shared::{create_shared_visual, SharedVisual};
use super::{
    register_iid_names, visual_vtbl, DCompDeviceObj, VisualInner, VisualState,
    DCOMPOSITION_FRAME_STATISTICS, E_HANDLE, IID_IDCompositionDesktopDevice,
    IID_IDCompositionDevice, IID_IDCompositionDevice2, IID_IDCompositionDevice3,
    IID_IDCompositionTarget, IID_IDCompositionVisual,
};
use crate::com::{com_call_release, register_vtable_once, ComObj, ComPtr, Guid, IID_IUnknown};
use crate::handles::{self, KObject};
use crate::kernel32::memory::{
    guest_io_accessible, inaccessible, read_guest_io_bytes, write_guest_io_bytes,
};
use crate::kernel32::threads::DuplicateHandle;
use crate::misc::dwmapi::composition_clock;
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{align_of, size_of};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

const D3D_FEATURE_LEVEL_11_0: u32 = 0xB000;
const D3D_FEATURE_LEVEL_12_0: u32 = 0xC000;
const DUPLICATE_SAME_ACCESS: u32 = 0x0002;
const CURRENT_PROCESS_HANDLE: HANDLE = (-1isize) as HANDLE;
const HRESULT_FROM_NT_ACCESS_VIOLATION: HRESULT = 0xD000_0005u32 as i32;
const HRESULT_FROM_NT_PRESENT_OCCLUDED: HRESULT = 0xD01E_0006u32 as i32;
const MAX_CYCLE_WALK: usize = 4096;

const SUPPORTED_DEVICE_IIDS: [Guid; 4] = [
    IID_IDCompositionDevice,
    IID_IDCompositionDevice2,
    IID_IDCompositionDesktopDevice,
    IID_IDCompositionDevice3,
];

const QUERY_DEVICE_IIDS: [Guid; 4] = [
    IID_IDCompositionDesktopDevice,
    IID_IDCompositionDevice,
    IID_IDCompositionDevice2,
    IID_IDCompositionDevice3,
];

static NEXT_SHARED_VISUAL_ID: AtomicU64 = AtomicU64::new(1);
static LAST_MIN_FEATURE_LEVEL: AtomicU32 = AtomicU32::new(D3D_FEATURE_LEVEL_11_0);

type VisualOwnerEntry = (Weak<Mutex<VisualState>>, usize);

static SHARED_VISUAL_OWNERS: LazyLock<Mutex<HashMap<usize, VisualOwnerEntry>>> =
    LazyLock::new(Default::default);
static LIVE_SHARED_TARGETS: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(Default::default);

// ---------------------------------------------------------------------------
// Checked Unaligned Guest I/O & Validated COM Callback Helpers
// ---------------------------------------------------------------------------

#[inline]
fn guest_readable(addr: usize, len: usize) -> bool {
    addr > u16::MAX as usize && guest_io_accessible(addr, len, false)
}

#[inline]
fn guest_writable(addr: usize, len: usize) -> bool {
    addr > u16::MAX as usize && guest_io_accessible(addr, len, true)
}

unsafe fn read_guest_usize(ptr: *const u8) -> Result<usize, HRESULT> {
    if !guest_readable(ptr as usize, size_of::<usize>()) {
        return Err(E_POINTER);
    }
    let mut buf = [0u8; size_of::<usize>()];
    read_guest_io_bytes(ptr, &mut buf).map_err(|_| E_POINTER)?;
    Ok(usize::from_le_bytes(buf))
}

unsafe fn write_guest_usize(ptr: *mut u8, val: usize) -> Result<(), HRESULT> {
    if !guest_writable(ptr as usize, size_of::<usize>()) {
        return Err(E_POINTER);
    }
    write_guest_io_bytes(ptr, &val.to_le_bytes()).map_err(|_| E_POINTER)
}

unsafe fn write_guest_u32(ptr: *mut u8, val: u32) -> Result<(), HRESULT> {
    if !guest_writable(ptr as usize, size_of::<u32>()) {
        return Err(E_POINTER);
    }
    write_guest_io_bytes(ptr, &val.to_le_bytes()).map_err(|_| E_POINTER)
}

unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if !guest_readable(ptr as usize, size_of::<Guid>()) {
        return Err(E_POINTER);
    }
    let mut buf = [0u8; 16];
    read_guest_io_bytes(ptr.cast(), &mut buf).map_err(|_| E_POINTER)?;
    Ok(Guid::from_bytes(buf))
}

/// Validate a caller-supplied COM interface vtable slot before indirect call.
unsafe fn checked_com_slot(object: *mut c_void, slot: usize) -> Result<usize, HRESULT> {
    let vtbl = read_guest_usize(object.cast()).map_err(|_| E_INVALIDARG)?;
    let bytes = slot
        .checked_add(1)
        .and_then(|n| n.checked_mul(size_of::<usize>()))
        .ok_or(E_INVALIDARG)?;
    if !guest_readable(vtbl, bytes) {
        return Err(E_INVALIDARG);
    }
    let entry_ptr = (vtbl as *const u8).add(slot * size_of::<usize>());
    let entry = read_guest_usize(entry_ptr).map_err(|_| E_INVALIDARG)?;
    if entry <= u16::MAX as usize
        || !guest_io_accessible(entry, 1, false)
        || crate::is_unregistered_host_text(entry)
    {
        return Err(E_INVALIDARG);
    }
    Ok(entry)
}

/// Retain a caller-supplied COM interface after validating `AddRef` and `Release`.
unsafe fn checked_com_retain(object: *mut c_void) -> Result<ComPtr, HRESULT> {
    let add_ref = checked_com_slot(object, 1)?;
    let _release = checked_com_slot(object, 2)?;
    let _ = crate::call_guest8(add_ref, object as u64, 0, 0, 0, 0, 0, 0, 0);
    ComPtr::from_raw(object).ok_or(E_INVALIDARG)
}

/// Safely release a COM interface only if its `Release` slot is valid.
unsafe fn checked_com_release(object: *mut c_void) {
    if let Ok(release) = checked_com_slot(object, 2) {
        let _ = crate::call_guest8(release, object as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// Invoke `IUnknown::QueryInterface` on a caller-supplied object after validating
/// both `QueryInterface` and `Release` vtable entries.
unsafe fn checked_com_qi(object: *mut c_void, iid: &Guid) -> Result<*mut c_void, HRESULT> {
    let qi = checked_com_slot(object, 0)?;
    let _release = checked_com_slot(object, 2)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi,
        object as u64,
        iid as *const Guid as u64,
        &mut out as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0 && !out.is_null() {
        Ok(out)
    } else if hr >= 0 {
        Err(E_NOINTERFACE)
    } else {
        Err(hr)
    }
}

/// Safely downcast a pointer to a live native `dcomp` `IDCompositionVisual`
/// (`ComObj<VisualInner>`) without dereferencing untrusted or misaligned memory.
unsafe fn as_native_visual(ptr: *mut c_void) -> Option<(*mut ComObj<VisualInner>, Arc<Mutex<VisualState>>)> {
    let addr = ptr as usize;
    if addr <= u16::MAX as usize
        || addr % align_of::<ComObj<VisualInner>>() != 0
        || inaccessible(addr, size_of::<ComObj<VisualInner>>(), false).is_some()
    {
        return None;
    }
    let vtbl = std::ptr::read_unaligned(ptr as *const *const usize);
    if vtbl != visual_vtbl() {
        return None;
    }
    let vis = ptr as *mut ComObj<VisualInner>;
    let state = Arc::clone(&ComObj::inner(vis).state);
    Some((vis, state))
}

/// Resolve a caller-supplied visual pointer (either a direct native visual or a
/// guest COM wrapper whose `QueryInterface(IID_IDCompositionVisual)` returns a
/// native visual) into an owned `(ComPtr, Arc<Mutex<VisualState>>)`.
unsafe fn resolve_visual(ptr: *mut c_void) -> Result<(ComPtr, Arc<Mutex<VisualState>>), HRESULT> {
    if let Some((vis, state)) = as_native_visual(ptr) {
        let retained = ComPtr::retain(vis.cast()).ok_or(E_INVALIDARG)?;
        return Ok((retained, state));
    }
    let unwrapped = checked_com_qi(ptr, &IID_IDCompositionVisual).map_err(|_| E_INVALIDARG)?;
    if let Some((vis, state)) = as_native_visual(unwrapped) {
        let owned = ComPtr::from_raw(vis.cast()).ok_or(E_INVALIDARG)?;
        return Ok((owned, state));
    }
    checked_com_release(unwrapped);
    Err(E_INVALIDARG)
}

/// Check whether `target_state` is reachable from `root_state` via `VisualState::children`
/// (preventing self-cycles and multi-hop visual tree cycles without nesting locks).
unsafe fn visual_subtree_contains(
    root_state: &Arc<Mutex<VisualState>>,
    target_state: &Arc<Mutex<VisualState>>,
) -> bool {
    if Arc::ptr_eq(root_state, target_state) {
        return true;
    }
    let mut visited = HashSet::new();
    let mut stack = vec![Arc::clone(root_state)];
    let mut steps = 0usize;
    while let Some(node) = stack.pop() {
        if steps >= MAX_CYCLE_WALK {
            return true;
        }
        steps += 1;
        let key = Arc::as_ptr(&node) as usize;
        if !visited.insert(key) {
            continue;
        }
        let child_ptrs: Vec<*mut c_void> = {
            let st = node.lock().unwrap_or_else(|e| e.into_inner());
            st.children.iter().map(ComPtr::as_ptr).collect()
        };
        for child_ptr in child_ptrs {
            if let Some((_, child_state)) = as_native_visual(child_ptr) {
                if Arc::ptr_eq(&child_state, target_state) {
                    return true;
                }
                stack.push(child_state);
            }
        }
    }
    false
}

/// Create a native visual on a live `DCompDeviceObj` face and clear the DWM
/// thumbnail `shared_handle` marker so general transforms remain unrestricted.
unsafe fn create_visual_on_device_face(
    dev_face: *mut c_void,
) -> Result<(ComPtr, SharedVisual, Arc<Mutex<VisualState>>), HRESULT> {
    let (visual, link) = create_shared_visual(dev_face, 0)?;
    let (_, state) = as_native_visual(visual.as_ptr()).ok_or(E_INVALIDARG)?;
    state.lock().unwrap_or_else(|e| e.into_inner()).shared_handle = None;
    Ok((visual, link, state))
}

/// Resolve `device_or_visual` to a live native `DCompDeviceObj` face and create
/// a real visual on it. Supports:
/// 1. Direct live `IDCompositionDevice` / `Device2` / `DesktopDevice` / `Device3`
/// 2. Live shared visual created by `#1041` / `#1039`
/// 3. Guest COM wrapper whose validated `QueryInterface` yields a live device
unsafe fn create_visual_from_device_or_visual(
    device_or_visual: *mut c_void,
) -> Result<(ComPtr, SharedVisual, Arc<Mutex<VisualState>>, usize), HRESULT> {
    if (device_or_visual as usize) <= u16::MAX as usize {
        return Err(E_INVALIDARG);
    }

    // 1. Direct live DCompDeviceObj face (no untrusted pointer dereference).
    if let Ok((vis, link, state)) = create_visual_on_device_face(device_or_visual) {
        return Ok((vis, link, state, device_or_visual as usize));
    }

    // 2. Live shared visual created by #1041 / #1039.
    let known_owner = {
        let map = SHARED_VISUAL_OWNERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.get(&(device_or_visual as usize))
            .filter(|(weak, _)| weak.strong_count() > 0)
            .map(|(_, dev_face)| *dev_face)
    };
    if let Some(dev_face) = known_owner {
        if let Ok((vis, link, state)) = create_visual_on_device_face(dev_face as *mut c_void) {
            return Ok((vis, link, state, dev_face));
        }
    }

    // 3. Validated guest COM wrapper delegating QueryInterface to a live device.
    for iid in &QUERY_DEVICE_IIDS {
        if let Ok(candidate) = checked_com_qi(device_or_visual, iid) {
            let created = create_visual_on_device_face(candidate);
            checked_com_release(candidate);
            if let Ok((vis, link, state)) = created {
                return Ok((vis, link, state, candidate as usize));
            }
        }
    }

    Err(E_INVALIDARG)
}

fn record_shared_visual_owner(visual_addr: usize, state: &Arc<Mutex<VisualState>>, dev_face: usize) {
    let mut map = SHARED_VISUAL_OWNERS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if map.len() >= 256 && map.len() % 128 == 0 {
        map.retain(|_, (weak, _)| weak.strong_count() > 0);
    }
    map.insert(visual_addr, (Arc::downgrade(state), dev_face));
}

// ---------------------------------------------------------------------------
// Kernel Handle Object for Shared Visual (`#1041` -> `#1038`)
// ---------------------------------------------------------------------------

struct SharedVisualHandle {
    _id: u64,
    host_visual: Weak<Mutex<VisualState>>,
    host_link: SharedVisual,
}

impl KObject for SharedVisualHandle {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn type_name(&self) -> &'static str {
        "CompositionSharedVisual"
    }
}

// ---------------------------------------------------------------------------
// Shared Visual `IDCompositionTarget` (`#1038` / `#1039`)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SharedTargetState {
    root: Option<ComPtr>,
    attached_to_host: bool,
}

struct SharedTargetInner {
    dup_handle: HANDLE,
    state: Mutex<SharedTargetState>,
}

type PSharedTarget = *mut ComObj<SharedTargetInner>;

impl SharedTargetInner {
    unsafe fn detach_from_host(&self, old_root: &ComPtr) -> Option<ComPtr> {
        let shared = handles::get_as::<SharedVisualHandle>(self.dup_handle)?;
        let host_state = shared.host_visual.upgrade()?;
        let mut st = host_state.lock().unwrap_or_else(|e| e.into_inner());
        let pos = st.children.iter().position(|c| c.as_ptr() == old_root.as_ptr())?;
        Some(st.children.remove(pos))
    }
}

impl Drop for SharedTargetInner {
    fn drop(&mut self) {
        let (old_root, attached) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.root.take(), std::mem::replace(&mut st.attached_to_host, false))
        };
        let host_removed = if attached {
            old_root
                .as_ref()
                .and_then(|r| unsafe { self.detach_from_host(r) })
        } else {
            None
        };
        // Drop retained COM references outside every mutex.
        drop(host_removed);
        drop(old_root);
        if !self.dup_handle.is_null() && self.dup_handle != INVALID_HANDLE_VALUE {
            handles::close(self.dup_handle);
        }
    }
}

fn is_live_shared_target(this: PSharedTarget) -> bool {
    !this.is_null()
        && LIVE_SHARED_TARGETS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(this as usize))
}

unsafe extern "win64" fn shared_target_qi(
    this: PSharedTarget,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !guest_writable(ppv as usize, size_of::<usize>()) {
        return E_INVALIDARG;
    }
    if write_guest_usize(ppv.cast(), 0).is_err() {
        return E_INVALIDARG;
    }
    if !is_live_shared_target(this) {
        return E_INVALIDARG;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IDCompositionTarget || iid == IID_IUnknown {
        ComObj::add_ref(this);
        let _ = write_guest_usize(ppv.cast(), this as usize);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn shared_target_add_ref(this: PSharedTarget) -> u32 {
    if !is_live_shared_target(this) {
        return 0;
    }
    ComObj::add_ref(this)
}

unsafe extern "win64" fn shared_target_release(this: PSharedTarget) -> u32 {
    if !is_live_shared_target(this) {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_SHARED_TARGETS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(this as usize));
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn shared_target_set_root(
    this: PSharedTarget,
    visual: *mut c_void,
) -> HRESULT {
    if !is_live_shared_target(this) {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);

    // NULL visual detaches the existing root from the host shared visual.
    if visual.is_null() {
        let (old_root, attached) = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.root.take(), std::mem::replace(&mut st.attached_to_host, false))
        };
        let host_removed = if attached {
            old_root.as_ref().and_then(|r| inner.detach_from_host(r))
        } else {
            None
        };
        drop(host_removed);
        drop(old_root);
        return S_OK;
    }

    let Some(shared) = handles::get_as::<SharedVisualHandle>(inner.dup_handle) else {
        return E_HANDLE;
    };

    let (new_root, root_state) = match resolve_visual(visual) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };

    // Fast path: setting the exact same root already bound on this target.
    {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st
            .root
            .as_ref()
            .is_some_and(|cur| cur.as_ptr() == new_root.as_ptr())
        {
            drop(st);
            drop(new_root);
            return S_OK;
        }
    }

    let host_state_opt = if shared.host_link.live() {
        shared.host_visual.upgrade()
    } else {
        None
    };

    if let Some(ref host_state) = host_state_opt {
        if visual_subtree_contains(&root_state, host_state) {
            drop(new_root);
            return E_INVALIDARG;
        }
    }

    // Prepare an additional ref for the host visual's children list before taking any lock.
    let mut host_child_ref = if host_state_opt.is_some() {
        ComPtr::retain(new_root.as_ptr())
    } else {
        None
    };

    // Detach previous root first, dropping old COM refs outside all locks.
    let (old_root, old_attached) = {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.root.take(), std::mem::replace(&mut st.attached_to_host, false))
    };
    let old_host_removed = if old_attached {
        old_root.as_ref().and_then(|r| inner.detach_from_host(r))
    } else {
        None
    };
    drop(old_host_removed);
    drop(old_root);

    // Attach new root into the live host visual's children list if not already present.
    let attached = if let Some(ref host_state) = host_state_opt {
        let mut hst = host_state.lock().unwrap_or_else(|e| e.into_inner());
        if hst.children.iter().any(|c| c.as_ptr() == new_root.as_ptr()) {
            false
        } else if let Some(child_ref) = host_child_ref.take() {
            hst.children.push(child_ref);
            true
        } else {
            false
        }
    } else {
        false
    };
    drop(host_child_ref);

    // Publish the new root on this target; if another thread raced, detach the replaced one.
    let (raced_root, raced_attached) = {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let prev_root = st.root.replace(new_root);
        let prev_attached = std::mem::replace(&mut st.attached_to_host, attached);
        (prev_root, prev_attached)
    };
    let raced_removed = if raced_attached {
        raced_root.as_ref().and_then(|r| inner.detach_from_host(r))
    } else {
        None
    };
    drop(raced_removed);
    drop(raced_root);
    S_OK
}

fn shared_target_vtbl() -> *const usize {
    static V: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            shared_target_qi as *const () as usize,
            shared_target_add_ref as *const () as usize,
            shared_target_release as *const () as usize,
            shared_target_set_root as *const () as usize,
        ]
    })
}

fn new_shared_target(dup_handle: HANDLE) -> PSharedTarget {
    let target = ComObj::new(
        shared_target_vtbl(),
        SharedTargetInner {
            dup_handle,
            state: Mutex::new(SharedTargetState::default()),
        },
    );
    LIVE_SHARED_TARGETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(target as usize);
    target
}

// ---------------------------------------------------------------------------
// Exported Win64 Entry Points (wired by parent into `dcomp.rs` ordinals)
// ---------------------------------------------------------------------------

/// `dcomp.dll` `#1017` (RVA `0x061b20`): ordinal alias of `DCompositionCreateDevice2`.
pub unsafe extern "win64" fn dcomp_ord_1017(
    rendering_device: *mut c_void,
    iid: *const Guid,
    device: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if !guest_writable(device as usize, size_of::<usize>()) {
        return E_INVALIDARG;
    }
    if write_guest_usize(device.cast(), 0).is_err() {
        return E_INVALIDARG;
    }
    let Ok(req_iid) = read_guest_guid(iid) else {
        return E_POINTER;
    };
    if !SUPPORTED_DEVICE_IIDS.contains(&req_iid) {
        return E_NOINTERFACE;
    }
    let rdev = if rendering_device.is_null() {
        None
    } else {
        match checked_com_retain(rendering_device) {
            Ok(cp) => Some(cp),
            Err(hr) => return hr,
        }
    };
    let dev = DCompDeviceObj::new(rdev);
    let mut iface: *mut c_void = null_mut();
    let hr = DCompDeviceObj::qi(dev, &req_iid, &mut iface);
    DCompDeviceObj::release(dev);
    if hr < 0 {
        return hr;
    }
    if write_guest_usize(device.cast(), iface as usize).is_err() {
        com_call_release(iface);
        return E_INVALIDARG;
    }
    S_OK
}

/// `dcomp.dll` `#1031` (RVA `0x062020`): `DCompositionGetFrameStatistics`.
///
/// Queries guest-local DirectComposition frame statistics from committed frame
/// history and optionally reports `minSafeFeatureLevel` and `maxHardwareFeatureLevel`.
pub unsafe extern "win64" fn dcomp_ord_1031(
    statistics: *mut DCOMPOSITION_FRAME_STATISTICS,
    min_safe_feature_level: *mut u32,
    max_hardware_feature_level: *mut u32,
) -> HRESULT {
    const STATS_BYTES: usize = size_of::<DCOMPOSITION_FRAME_STATISTICS>();
    if !guest_writable(statistics as usize, STATS_BYTES) {
        return HRESULT_FROM_NT_ACCESS_VIOLATION;
    }
    if (!min_safe_feature_level.is_null()
        && !guest_writable(min_safe_feature_level as usize, size_of::<u32>()))
        || (!max_hardware_feature_level.is_null()
            && !guest_writable(max_hardware_feature_level as usize, size_of::<u32>()))
    {
        let _ = write_guest_io_bytes(statistics.cast(), &[0u8; STATS_BYTES]);
        return E_POINTER;
    }
    if composition_clock().is_none() {
        let _ = write_guest_io_bytes(statistics.cast(), &[0u8; STATS_BYTES]);
        return HRESULT_FROM_NT_PRESENT_OCCLUDED;
    }
    let bytes = dcomp_frame_stats_to_le_bytes(frame_statistics_snapshot());
    if write_guest_io_bytes(statistics.cast(), &bytes).is_err() {
        return HRESULT_FROM_NT_ACCESS_VIOLATION;
    }
    LAST_MIN_FEATURE_LEVEL.store(D3D_FEATURE_LEVEL_11_0, Ordering::Release);
    if !min_safe_feature_level.is_null()
        && write_guest_u32(min_safe_feature_level.cast(), D3D_FEATURE_LEVEL_11_0).is_err()
    {
        let _ = write_guest_io_bytes(statistics.cast(), &[0u8; STATS_BYTES]);
        return E_POINTER;
    }
    if !max_hardware_feature_level.is_null()
        && write_guest_u32(max_hardware_feature_level.cast(), D3D_FEATURE_LEVEL_12_0).is_err()
    {
        let _ = write_guest_io_bytes(statistics.cast(), &[0u8; STATS_BYTES]);
        return E_POINTER;
    }
    S_OK
}

/// `dcomp.dll` `#1041` (RVA `0x005c40`): create a shared `IDCompositionVisual`
/// and a kernel `HANDLE` representing its cross-target shared visual endpoint.
pub unsafe extern "win64" fn dcomp_ord_1041(
    device_or_visual: *mut c_void,
    out_visual: *mut *mut c_void,
    out_handle: *mut HANDLE,
) -> HRESULT {
    if !guest_writable(out_visual as usize, size_of::<usize>())
        || !guest_writable(out_handle as usize, size_of::<HANDLE>())
    {
        return E_INVALIDARG;
    }
    if write_guest_usize(out_visual.cast(), 0).is_err()
        || write_guest_usize(out_handle.cast(), INVALID_HANDLE_VALUE as usize).is_err()
    {
        return E_INVALIDARG;
    }
    let (visual, host_link, visual_state, owner_dev_face) =
        match create_visual_from_device_or_visual(device_or_visual) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
    let vis_addr = visual.as_usize();
    record_shared_visual_owner(vis_addr, &visual_state, owner_dev_face);

    let id = NEXT_SHARED_VISUAL_ID.fetch_add(1, Ordering::Relaxed);
    let handle = handles::insert(Arc::new(SharedVisualHandle {
        _id: id,
        host_visual: Arc::downgrade(&visual_state),
        host_link,
    }));
    let vis_raw = visual.into_raw();
    if write_guest_usize(out_visual.cast(), vis_raw as usize).is_err()
        || write_guest_usize(out_handle.cast(), handle as usize).is_err()
    {
        let _ = write_guest_usize(out_visual.cast(), 0);
        let _ = write_guest_usize(out_handle.cast(), INVALID_HANDLE_VALUE as usize);
        handles::close(handle);
        com_call_release(vis_raw);
        return E_INVALIDARG;
    }
    S_OK
}

/// `dcomp.dll` `#1038` (RVA `0x008180`): duplicate a shared visual `HANDLE` and
/// return an `IDCompositionTarget` whose `SetRoot` binds into that shared visual.
pub unsafe extern "win64" fn dcomp_ord_1038(
    shared_handle: HANDLE,
    out_target: *mut *mut c_void,
) -> HRESULT {
    if shared_handle.is_null()
        || shared_handle == INVALID_HANDLE_VALUE
        || !guest_writable(out_target as usize, size_of::<usize>())
    {
        return E_INVALIDARG;
    }
    if write_guest_usize(out_target.cast(), 0).is_err() {
        return E_INVALIDARG;
    }
    if handles::get_as::<SharedVisualHandle>(shared_handle).is_none() {
        return E_HANDLE;
    }
    let mut dup: HANDLE = null_mut();
    if DuplicateHandle(
        CURRENT_PROCESS_HANDLE,
        shared_handle,
        CURRENT_PROCESS_HANDLE,
        &mut dup,
        0,
        FALSE,
        DUPLICATE_SAME_ACCESS,
    ) == FALSE
        || dup.is_null()
        || dup == INVALID_HANDLE_VALUE
    {
        return E_HANDLE;
    }
    let target = new_shared_target(dup);
    if write_guest_usize(out_target.cast(), target as usize).is_err() {
        shared_target_release(target);
        return E_INVALIDARG;
    }
    S_OK
}

/// `dcomp.dll` `#1039` (RVA `0x0ae620`): create a shared `IDCompositionVisual`
/// and a bound `IDCompositionTarget` in one step (closing the transient handle).
pub unsafe extern "win64" fn dcomp_ord_1039(
    device_or_visual: *mut c_void,
    out_visual: *mut *mut c_void,
    out_target: *mut *mut c_void,
) -> HRESULT {
    if !guest_writable(out_visual as usize, size_of::<usize>())
        || !guest_writable(out_target as usize, size_of::<usize>())
    {
        return E_INVALIDARG;
    }
    if write_guest_usize(out_visual.cast(), 0).is_err()
        || write_guest_usize(out_target.cast(), 0).is_err()
    {
        return E_INVALIDARG;
    }
    let mut visual: *mut c_void = null_mut();
    let mut handle: HANDLE = INVALID_HANDLE_VALUE;
    let hr = dcomp_ord_1041(device_or_visual, &mut visual, &mut handle);
    if hr < 0 {
        return hr;
    }
    let mut target: *mut c_void = null_mut();
    let hr2 = dcomp_ord_1038(handle, &mut target);
    if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
        handles::close(handle);
    }
    if hr2 < 0 {
        com_call_release(visual);
        return hr2;
    }
    if write_guest_usize(out_visual.cast(), visual as usize).is_err()
        || write_guest_usize(out_target.cast(), target as usize).is_err()
    {
        let _ = write_guest_usize(out_visual.cast(), 0);
        let _ = write_guest_usize(out_target.cast(), 0);
        com_call_release(target);
        com_call_release(visual);
        return E_INVALIDARG;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_call_qi, com_release};

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vtbl = *(obj as *const *const usize);
        let addr = *vtbl.add(slot);
        std::mem::transmute_copy(&addr)
    }

    struct WrapperInner {
        target: *mut c_void,
        expected_iid: Guid,
        qi_calls: AtomicU32,
        add_refs: AtomicU32,
        releases: AtomicU32,
    }

    unsafe extern "win64" fn wrapper_qi(
        this: *mut ComObj<WrapperInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if this.is_null() || ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let inner = ComObj::inner(this);
        inner.qi_calls.fetch_add(1, Ordering::Relaxed);
        let req = riid.read_unaligned();
        if req == inner.expected_iid {
            com_call_qi(inner.target, &req, ppv)
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn wrapper_add_ref(this: *mut ComObj<WrapperInner>) -> u32 {
        if !this.is_null() {
            ComObj::inner(this).add_refs.fetch_add(1, Ordering::Relaxed);
        }
        com_add_ref(this)
    }

    unsafe extern "win64" fn wrapper_release(this: *mut ComObj<WrapperInner>) -> u32 {
        if !this.is_null() {
            ComObj::inner(this).releases.fetch_add(1, Ordering::Relaxed);
        }
        com_release(this)
    }

    fn wrapper_vtbl() -> *const usize {
        static V: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                wrapper_qi as *const () as usize,
                wrapper_add_ref as *const () as usize,
                wrapper_release as *const () as usize,
            ]
        })
    }

    #[test]
    fn ord_1017_creates_real_device_validates_callbacks_and_unaligned_io() {
        unsafe {
            assert_eq!(
                dcomp_ord_1017(null_mut(), &IID_IDCompositionDesktopDevice, null_mut()),
                E_INVALIDARG
            );

            // Odd-aligned GUID and output pointer with sentinel guards.
            let mut guid_buf = [0xA5u8; 18];
            guid_buf[1..17].copy_from_slice(&IID_IDCompositionDesktopDevice.to_bytes());
            let mut out_buf = [0x5Au8; 10];
            assert_eq!(
                dcomp_ord_1017(
                    null_mut(),
                    guid_buf.as_ptr().add(1).cast::<Guid>(),
                    out_buf.as_mut_ptr().add(1).cast::<*mut c_void>(),
                ),
                S_OK
            );
            assert_eq!(out_buf[0], 0x5A);
            assert_eq!(out_buf[9], 0x5A);
            let dev = usize::from_le_bytes(out_buf[1..9].try_into().unwrap()) as *mut c_void;
            assert!(!dev.is_null());

            // Reject IUnknown and unknown IID with E_NOINTERFACE and cleared output.
            let mut bad_out = 0x1234usize as *mut c_void;
            assert_eq!(
                dcomp_ord_1017(null_mut(), &IID_IUnknown, &mut bad_out),
                E_NOINTERFACE
            );
            assert!(bad_out.is_null());

            // Reject invalid non-null rendering device (null vtable & bogus method slot).
            let mut fake_obj: usize = 0;
            let mut dev_bad = 0x1234usize as *mut c_void;
            assert_eq!(
                dcomp_ord_1017(
                    (&mut fake_obj as *mut usize).cast(),
                    &IID_IDCompositionDevice2,
                    &mut dev_bad,
                ),
                E_INVALIDARG
            );
            assert!(dev_bad.is_null());

            let bad_vtbl: [usize; 3] = [0x42, 0x42, 0x42];
            let mut fake_obj2: *const usize = bad_vtbl.as_ptr();
            assert_eq!(
                dcomp_ord_1017(
                    (&mut fake_obj2 as *mut *const usize).cast(),
                    &IID_IDCompositionDevice2,
                    &mut dev_bad,
                ),
                E_INVALIDARG
            );
            assert!(dev_bad.is_null());

            // Validated rendering device callback is retained on create and released on drop.
            let rdev = ComObj::new(
                wrapper_vtbl(),
                WrapperInner {
                    target: null_mut(),
                    expected_iid: IID_IUnknown,
                    qi_calls: AtomicU32::new(0),
                    add_refs: AtomicU32::new(0),
                    releases: AtomicU32::new(0),
                },
            );
            let mut dev3: *mut c_void = null_mut();
            assert_eq!(
                dcomp_ord_1017(rdev.cast(), &IID_IDCompositionDevice3, &mut dev3),
                S_OK
            );
            assert!(!dev3.is_null());
            assert_eq!(ComObj::inner(rdev).add_refs.load(Ordering::Relaxed), 1);
            com_call_release(dev3);
            assert_eq!(ComObj::inner(rdev).releases.load(Ordering::Relaxed), 1);
            com_call_release(rdev.cast());
            com_call_release(dev);
        }
    }

    #[test]
    fn ord_1031_reports_committed_frame_stats_feature_levels_and_odd_alignment() {
        unsafe {
            assert_eq!(
                dcomp_ord_1031(null_mut(), null_mut(), null_mut()),
                HRESULT_FROM_NT_ACCESS_VIOLATION
            );

            // Commit a real DComp frame first so frame_statistics_snapshot sees it.
            let mut dev: *mut c_void = null_mut();
            assert_eq!(
                dcomp_ord_1017(null_mut(), &IID_IDCompositionDevice, &mut dev),
                S_OK
            );
            let commit: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vtbl_fn(dev, 3);
            assert_eq!(commit(dev), S_OK);

            // Odd-aligned 40-byte stats and 4-byte feature level outputs with guards.
            let mut stats_buf = [0xCCu8; 42];
            let mut min_buf = [0xD1u8; 6];
            let mut max_buf = [0xE2u8; 6];
            assert_eq!(
                dcomp_ord_1031(
                    stats_buf.as_mut_ptr().add(1).cast(),
                    min_buf.as_mut_ptr().add(1).cast(),
                    max_buf.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!(stats_buf[0], 0xCC);
            assert_eq!(stats_buf[41], 0xCC);
            assert_eq!(min_buf[0], 0xD1);
            assert_eq!(min_buf[5], 0xD1);
            assert_eq!(max_buf[0], 0xE2);
            assert_eq!(max_buf[5], 0xE2);

            let last_frame = i64::from_le_bytes(stats_buf[1..9].try_into().unwrap());
            let rate_num = u32::from_le_bytes(stats_buf[9..13].try_into().unwrap());
            let rate_den = u32::from_le_bytes(stats_buf[13..17].try_into().unwrap());
            let cur_time = i64::from_le_bytes(stats_buf[17..25].try_into().unwrap());
            let freq = i64::from_le_bytes(stats_buf[25..33].try_into().unwrap());
            let next_est = i64::from_le_bytes(stats_buf[33..41].try_into().unwrap());
            let min_fl = u32::from_le_bytes(min_buf[1..5].try_into().unwrap());
            let max_fl = u32::from_le_bytes(max_buf[1..5].try_into().unwrap());

            assert!(last_frame > 0);
            assert!(rate_num >= 1);
            assert_eq!(rate_den, 1);
            assert!(freq > 0);
            assert!(next_est > cur_time);
            assert_eq!(min_fl, D3D_FEATURE_LEVEL_11_0);
            assert_eq!(max_fl, D3D_FEATURE_LEVEL_12_0);

            // Optional NULL feature level pointers still succeed.
            let mut stats = DCOMPOSITION_FRAME_STATISTICS::default();
            assert_eq!(dcomp_ord_1031(&mut stats, null_mut(), null_mut()), S_OK);
            assert_eq!(stats.time_frequency, freq);

            // Invalid non-null feature level pointer zeroes stats and returns E_POINTER.
            assert_eq!(
                dcomp_ord_1031(&mut stats, 0x10usize as *mut u32, null_mut()),
                E_POINTER
            );
            assert_eq!(stats.time_frequency, 0);
            assert_eq!(stats.last_frame_time, 0);

            com_call_release(dev);
        }
    }

    #[test]
    fn ord_1041_1038_1039_bind_real_visual_state_cycles_wrappers_and_cleanup() {
        unsafe {
            let mut dev1: *mut c_void = null_mut();
            let mut dev2: *mut c_void = null_mut();
            assert_eq!(
                dcomp_ord_1017(null_mut(), &IID_IDCompositionDesktopDevice, &mut dev1),
                S_OK
            );
            assert_eq!(
                dcomp_ord_1017(null_mut(), &IID_IDCompositionDevice, &mut dev2),
                S_OK
            );

            // #1041 rejects null outputs and invalid devices, initializing handle to INVALID_HANDLE_VALUE.
            let mut bad_vis = 0x11usize as *mut c_void;
            let mut bad_h = 0x22usize as HANDLE;
            assert_eq!(
                dcomp_ord_1041(0x100usize as *mut c_void, &mut bad_vis, &mut bad_h),
                E_INVALIDARG
            );
            assert!(bad_vis.is_null());
            assert_eq!(bad_h, INVALID_HANDLE_VALUE);

            // Create shared visual + handle on dev1 via #1041 (odd-aligned outputs).
            let mut vis_buf = [0xA1u8; 10];
            let mut h_buf = [0xB2u8; 10];
            assert_eq!(
                dcomp_ord_1041(
                    dev1,
                    vis_buf.as_mut_ptr().add(1).cast(),
                    h_buf.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!(vis_buf[0], 0xA1);
            assert_eq!(vis_buf[9], 0xA1);
            assert_eq!(h_buf[0], 0xB2);
            assert_eq!(h_buf[9], 0xB2);
            let host_vis = usize::from_le_bytes(vis_buf[1..9].try_into().unwrap()) as *mut c_void;
            let h_shared = usize::from_le_bytes(h_buf[1..9].try_into().unwrap()) as HANDLE;
            assert!(!host_vis.is_null());
            assert!(!h_shared.is_null() && h_shared != INVALID_HANDLE_VALUE);

            // #1038 rejects non-shared-visual handles (e.g. surface handle).
            let mut surf_h: HANDLE = null_mut();
            assert_eq!(
                super::super::DCompositionCreateSurfaceHandle(
                    super::super::COMPOSITIONOBJECT_ALL_ACCESS,
                    std::ptr::null(),
                    &mut surf_h,
                ),
                S_OK
            );
            let mut tgt_bad: *mut c_void = 0x99usize as *mut c_void;
            assert_eq!(dcomp_ord_1038(surf_h, &mut tgt_bad), E_HANDLE);
            assert!(tgt_bad.is_null());
            assert!(handles::close(surf_h));

            // #1038 opens shared visual handle as IDCompositionTarget and duplicates it.
            let mut target: *mut c_void = null_mut();
            assert_eq!(dcomp_ord_1038(h_shared, &mut target), S_OK);
            assert!(!target.is_null());
            // Closing original handle succeeds; target keeps its duplicate alive.
            assert!(handles::close(h_shared));
            assert_eq!(dcomp_ord_1038(h_shared, &mut tgt_bad), E_HANDLE);

            // QI on target supports IID_IDCompositionTarget & IID_IUnknown, rejects others.
            let mut qi_same: *mut c_void = null_mut();
            assert_eq!(com_call_qi(target, &IID_IDCompositionTarget, &mut qi_same), S_OK);
            assert_eq!(qi_same, target);
            com_call_release(qi_same);
            assert_eq!(
                com_call_qi(target, &IID_IDCompositionVisual, &mut qi_same),
                E_NOINTERFACE
            );
            assert!(qi_same.is_null());

            // Create two root visuals on dev2 and bind via target->SetRoot.
            let create_vis2: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                vtbl_fn(dev2, 7);
            let mut root1: *mut c_void = null_mut();
            let mut root2: *mut c_void = null_mut();
            assert_eq!(create_vis2(dev2, &mut root1), S_OK);
            assert_eq!(create_vis2(dev2, &mut root2), S_OK);

            let set_root: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
                vtbl_fn(target, 3);
            assert_eq!(set_root(target, host_vis), E_INVALIDARG); // self-cycle rejected
            assert_eq!(set_root(target, root1), S_OK);
            {
                let st = ComObj::inner(host_vis as *mut ComObj<VisualInner>)
                    .state
                    .lock()
                    .unwrap();
                assert_eq!(st.children.len(), 1);
                assert_eq!(st.children[0].as_ptr(), root1);
            }

            // Rebind via guest COM wrapper implementing QueryInterface(IID_IDCompositionVisual).
            let vis_wrap = ComObj::new(
                wrapper_vtbl(),
                WrapperInner {
                    target: root2,
                    expected_iid: IID_IDCompositionVisual,
                    qi_calls: AtomicU32::new(0),
                    add_refs: AtomicU32::new(0),
                    releases: AtomicU32::new(0),
                },
            );
            assert_eq!(set_root(target, vis_wrap.cast()), S_OK);
            assert_eq!(ComObj::inner(vis_wrap).qi_calls.load(Ordering::Relaxed), 1);
            {
                let st = ComObj::inner(host_vis as *mut ComObj<VisualInner>)
                    .state
                    .lock()
                    .unwrap();
                assert_eq!(st.children.len(), 1);
                assert_eq!(st.children[0].as_ptr(), root2);
            }
            com_call_release(vis_wrap.cast());

            // Detach with NULL clears host_vis.children.
            assert_eq!(set_root(target, null_mut()), S_OK);
            assert!(ComObj::inner(host_vis as *mut ComObj<VisualInner>)
                .state
                .lock()
                .unwrap()
                .children
                .is_empty());

            // 2-hop cycle: root1 -> host_vis, then target->SetRoot(root1) rejected.
            let add_vis: unsafe extern "win64" fn(*mut c_void, *mut c_void, BOOL, *mut c_void) -> HRESULT =
                vtbl_fn(root1, 16);
            let rem_vis: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
                vtbl_fn(root1, 17);
            assert_eq!(add_vis(root1, host_vis, TRUE, null_mut()), S_OK);
            assert_eq!(set_root(target, root1), E_INVALIDARG);
            assert_eq!(rem_vis(root1, host_vis), S_OK);

            // Bind root1 again and verify target Release automatically detaches it.
            assert_eq!(set_root(target, root1), S_OK);
            assert_eq!(
                ComObj::inner(host_vis as *mut ComObj<VisualInner>)
                    .state
                    .lock()
                    .unwrap()
                    .children
                    .len(),
                1
            );
            com_call_release(target);
            assert!(ComObj::inner(host_vis as *mut ComObj<VisualInner>)
                .state
                .lock()
                .unwrap()
                .children
                .is_empty());

            // #1039 creates shared visual + bound target via validated device wrapper.
            let dev_wrap = ComObj::new(
                wrapper_vtbl(),
                WrapperInner {
                    target: dev1,
                    expected_iid: IID_IDCompositionDesktopDevice,
                    qi_calls: AtomicU32::new(0),
                    add_refs: AtomicU32::new(0),
                    releases: AtomicU32::new(0),
                },
            );
            let mut vis2: *mut c_void = null_mut();
            let mut tgt2: *mut c_void = null_mut();
            assert_eq!(dcomp_ord_1039(dev_wrap.cast(), &mut vis2, &mut tgt2), S_OK);
            assert!(ComObj::inner(dev_wrap).qi_calls.load(Ordering::Relaxed) >= 1);
            assert!(!vis2.is_null() && !tgt2.is_null());
            let set_root2: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
                vtbl_fn(tgt2, 3);
            assert_eq!(set_root2(tgt2, root2), S_OK);
            assert_eq!(
                ComObj::inner(vis2 as *mut ComObj<VisualInner>)
                    .state
                    .lock()
                    .unwrap()
                    .children[0]
                    .as_ptr(),
                root2
            );

            // #1041 accepts a shared visual (`vis2`) to resolve its owning device.
            let mut vis3: *mut c_void = null_mut();
            let mut h3: HANDLE = null_mut();
            assert_eq!(dcomp_ord_1041(vis2, &mut vis3, &mut h3), S_OK);
            assert!(!vis3.is_null() && !h3.is_null() && h3 != INVALID_HANDLE_VALUE);
            assert!(handles::close(h3));

            com_call_release(vis3);
            com_call_release(tgt2);
            com_call_release(vis2);
            com_call_release(dev_wrap.cast());
            com_call_release(root2);
            com_call_release(root1);
            com_call_release(host_vis);
            com_call_release(dev2);
            com_call_release(dev1);
        }
    }
}
