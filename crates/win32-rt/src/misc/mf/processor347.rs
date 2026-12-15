//! Retail-verified local Media Foundation topology media processor
//! (`mf.dll!MFCreateMediaProcessor` -> `MFCORE.MFCreateMediaProcessor`).
//!
//! # Static factual ABI evidence
//! Independently verified against retail x64 `mfcore.dll` `10.0.22621.382`
//! (`ImageBase 0x180000000`, SHA-256
//! `01b563a099f096a2e761a402cc1815ffe175730fecb9808aadf4bc72be1ab2f6`, exact
//! CodeView PDB `mfcore.pdb` `{DDDAAD11-A14B-5CC1-6A92-AEE0EF65E327}`),
//! retail x64 `mfcore.dll` `10.0.26100.9818`
//! (`d292a3ea7aafb9ca0c2364c3441d05dfd2c70f972df43f94532c1e2fb937a1d6`), and
//! retail `mf.dll` `10.0.22621.755`
//! (`0dedf7a67ed2bfc98f0b757737f5714aea7b9811c4be1d9927750606a43a92c5`):
//! - `mf.dll` ord `#44` forwards `MFCreateMediaProcessor` to
//!   `MFCORE.MFCreateMediaProcessor`.
//! - `mfcore.dll` ord `#25` (RVA `0x62f40` in `22621.382`, `0xce090` in
//!   `26100.9818`):
//!   `HRESULT WINAPI MFCreateMediaProcessor(IMFMediaProcessor **ppMediaProcessor)`.
//!   Returns `E_INVALIDARG` (`0x80070057`) when `ppMediaProcessor == NULL`.
//! - `CMFMediaProcessor` exposes five public COM interface offsets:
//!   - `+0x00`: `IUnknown`, `IMFMediaEventGenerator`, `IMFMediaProcessor`
//!     (`{7bc6644e-2146-4122-833c-27d74d37121f}`), `IMFMediaProcessorEx`
//!     (`{fe3de6ec-1e5d-4741-9c4d-2a348a43f9fc}`), 17 COM slots (`0..=16`).
//!   - `+0x08`: `IMFGetService`, `IMFGetMultipleServiceProviders`, 5 COM slots.
//!   - `+0x10`: `IMFRateSupport`, 6 COM slots (`IsRateSupported` mixed int+f32
//!     bridged via `win64_bridge!`).
//!   - `+0x18`: `IMFRateControl`, 5 COM slots (`SetRate` mixed int+f32 bridged
//!     via `win64_bridge!`).
//!   - `+0x20`: `IMFTopologyNodeAttributeEditor`, 4 COM slots
//!     (`UpdateNodeAttributes` with 40-byte `MFTOPONODE_ATTRIBUTE_UPDATE`).
//! - `CMFMediaProcessorStream` exposes `IMFMediaProcessorStream`
//!   (`{7bc6644f-2146-4122-833c-27d74d37121f}`), `IMFMediaEventGenerator`,
//!   `IUnknown` (9 COM slots: `IUnknown`, `IMFMediaEventGenerator`, `GetNodeId`,
//!   `RequestSample`).
//! - Retail behavioral anchors verified in `mfcore.dll` `10.0.22621.382`:
//!   - `CMFMediaProcessor::ProcessSample` (`0x180026b4d..0x18012980e`): returns
//!     `0xC00D36F2` (`MF_E_MEDIAPROC_WRONGSTATE` / not-accepting) when stopped,
//!     paused, or after `ME_END_OF_STREAM` (`0xd4`), and `E_UNEXPECTED` when no
//!     topology is active.
//!   - Source-started handler (`0x18003c0af..0x18003c167`): checks `GetStatus`
//!     and preserves `VT_I8` (`0x14`) start timestamps on `MESourceStarted`.
//!   - `CMPTopology::UpdateNodeAttributes` (`0x1801d6cf8..0x1801d6e5e`): only
//!     applies `MF_TOPONODE_MEDIASTOP` (`MF_ATTRIBUTE_UINT64`) to connected
//!     `MF_TOPOLOGY_SOURCESTREAM_NODE` nodes (`0x18003c688`), skipping output
//!     and unconnected nodes.
//!   - `CMFMediaProcessor::HandleStreamSinkFormatInvalidated`
//!     (`0x1801cf848..0x1801cfa58`): returns `S_OK` when `MF_EVENT_OUTPUT_NODE`
//!     is absent or no topology is set; otherwise resolves the output node and
//!     verifies its connected source node (`FindConnectedSourceNode`
//!     `0x1801cdb8c` -> `0x18003c688`).
//!   - `BeginGetEvent` (`0x1800279b4..0x18012a97b`) and `EndGetEvent`
//!     (`0x180046627..0x180046633`, `0x180046cff..0x180046d0b`): reject null
//!     arguments with `E_INVALIDARG` before checking shutdown.
//!
//! # Intentional pipeline restrictions
//! This local implementation supports a bounded synchronous direct pipeline
//! (`MF_TOPOLOGY_SOURCESTREAM_NODE -> MF_TOPOLOGY_OUTPUT_NODE`, verified with
//! local in-memory LPCM sources):
//! - Transform nodes (`MF_TOPOLOGY_TRANSFORM_NODE`), tee nodes, multi-output
//!   fan-out, output sink objects/activates, and unknown node types are
//!   explicitly rejected with `MF_E_TOPO_UNSUPPORTED`.
//! - Topologies with missing edges, missing `MF_TOPONODE_SOURCE`, missing
//!   `MF_TOPONODE_PRESENTATION_DESCRIPTOR`, missing
//!   `MF_TOPONODE_STREAM_DESCRIPTOR` / stream IDs, or unconnected nodes are
//!   rejected with canonical `MF_E_TOPO_*` errors (no unrelated source or
//!   first-stream fallback).
//! - Asynchronous/late source or stream event delivery, absent/malformed
//!   `ME_MEDIA_SAMPLE` payloads, `ME_ERROR`, and failing event `GetStatus()`
//!   values are explicitly rejected rather than returning undelivered `S_OK`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::private::PrivateComTable;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::ops::RangeInclusive;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mferror::{
    MF_E_INVALID_STATE_TRANSITION, MF_E_NO_EVENTS_AVAILABLE, MF_E_REVERSE_UNSUPPORTED,
    MF_E_TOPO_CANNOT_CONNECT, MF_E_TOPO_MISSING_PRESENTATION_DESCRIPTOR, MF_E_TOPO_MISSING_SOURCE,
    MF_E_TOPO_MISSING_STREAM_DESCRIPTOR, MF_E_TOPO_UNSUPPORTED, MF_E_UNEXPECTED,
    MF_E_UNSUPPORTED_RATE, MF_E_UNSUPPORTED_TIME_FORMAT,
};
use crate::misc::mfplat::{
    IID_IMFGetService, IID_IMFMediaEventGenerator, IID_IMFSample, MFCreateEventQueue,
    MFCreateMediaEvent, E_UNEXPECTED, MF_ATTRIBUTE_UINT64, MF_EVENT_FLAG_NO_WAIT,
    MF_E_INVALIDREQUEST, MF_E_INVALIDTYPE, MF_E_NOT_FOUND, MF_E_SHUTDOWN, MF_E_UNSUPPORTED_SERVICE,
};
use crate::misc::ole32::PropVariantClear;
use crate::misc::rtworkq::active_generation;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_OK, TRUE,
};

use super::mf182::{
    clear_out_checked, collect_service_providers, validate_service_args,
    IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS,
};
use super::{
    create_collection, IID_IMFMediaSource, IID_IMFMediaStream, IID_IMFTopology,
    ME_END_OF_PRESENTATION, ME_END_OF_STREAM, ME_ERROR, ME_MEDIA_SAMPLE, ME_NEW_STREAM,
    ME_SOURCE_PAUSED, ME_SOURCE_STOPPED, ME_STREAM_PAUSED, ME_STREAM_STOPPED, ME_UPDATED_STREAM,
    MF_TOPOLOGY_OUTPUT_NODE, MF_TOPOLOGY_SOURCESTREAM_NODE, MF_TOPONODE_PRESENTATION_DESCRIPTOR,
    MF_TOPONODE_SOURCE, MF_TOPONODE_STREAM_DESCRIPTOR,
};

// ============================================================================
// Verified Retail IIDs, Service GUIDs, Event IDs, Constants & Limits
// ============================================================================

/// `IID_IMFMediaProcessor` (`mfcore.dll` `0x18033f5b0`).
const IID_IMF_MEDIA_PROCESSOR: Guid = guid("7bc6644e-2146-4122-833c-27d74d37121f");

/// `IID_IMFMediaProcessorEx` (`mfcore.dll` `0x180334300`).
const IID_IMF_MEDIA_PROCESSOR_EX: Guid = guid("fe3de6ec-1e5d-4741-9c4d-2a348a43f9fc");

/// `IID_IMFMediaProcessorStream` (`mfcore.dll` `0x18033f5c0`).
const IID_IMF_MEDIA_PROCESSOR_STREAM: Guid = guid("7bc6644f-2146-4122-833c-27d74d37121f");

/// `IID_IMFRateSupport` (`mfcore.dll` `0x18033f240`).
const IID_IMF_RATE_SUPPORT: Guid = guid("0a9ccdbc-d797-4563-9667-94ec5d79292d");

/// `IID_IMFRateControl` (`mfcore.dll` `0x18033f250`).
const IID_IMF_RATE_CONTROL: Guid = guid("88ddcd21-03c3-4275-91ed-55ee3929328f");

/// `IID_IMFTopologyNodeAttributeEditor` (`mfcore.dll` `0x18033f340`).
const IID_IMF_TOPOLOGY_NODE_ATTRIBUTE_EDITOR: Guid = guid("676aa6dd-238a-410d-bb99-65668d01605a");

/// `IID_IMFQualityManager` (`mfcore.dll` `0x18033f2d0`).
const IID_IMF_QUALITY_MANAGER: Guid = guid("8d009d86-5b9f-4115-b1fc-9f80d52ab8ab");

/// `MF_RATE_CONTROL_SERVICE` (`mfcore.dll` `0x180334220`).
const MF_RATE_CONTROL_SERVICE: Guid = guid("866fa297-b802-4bf8-9dc9-5e3b6a9f53c9");

/// `MF_TOPONODE_ATTRIBUTE_EDITOR_SERVICE` (`mfcore.dll` `0x18033cf90`).
const MF_TOPONODE_ATTRIBUTE_EDITOR_SERVICE: Guid = guid("65656e1a-077f-4472-83ef-316f11d5087a");

/// `MF_EVENT_OUTPUT_NODE` (`mfcore.dll` `0x18033e340`).
const MF_EVENT_OUTPUT_NODE: Guid = guid("830f1a8b-c060-46dd-a801-1c95dec9b107");

/// `MF_TOPONODE_MEDIASTOP` (`mfcore.dll` `0x180333aa8`).
const MF_TOPONODE_MEDIASTOP: Guid = guid("835c58eb-e075-4bc7-bcba-4de000df9ae6");

/// `MF_EVENT_START_PRESENTATION_TIME` (`mfcore.dll` `0x18033e290`).
const MF_EVENT_START_PRESENTATION_TIME: Guid = guid("5ad914d0-9b45-4a8d-a2c0-81d1e50bfb07");

/// `MF_EVENT_PRESENTATION_TIME_OFFSET` (`mfcore.dll` `0x18033e2a0`).
const MF_EVENT_PRESENTATION_TIME_OFFSET: Guid = guid("5ad914d1-9b45-4a8d-a2c0-81d1e50bfb07");

/// `MF_EVENT_START_PRESENTATION_TIME_AT_OUTPUT` (`mfcore.dll` `0x18033e2b0`).
const MF_EVENT_START_PRESENTATION_TIME_AT_OUTPUT: Guid =
    guid("5ad914d2-9b45-4a8d-a2c0-81d1e50bfb07");

// MediaEventType values verified in `mfcore.dll` & `mfobjects.h`.
const ME_SESSION_NOTIFY_PRESENTATION_TIME: u32 = 112;
const ME_SOURCE_STARTED: u32 = 201;
const ME_STREAM_STARTED: u32 = 202;
const ME_SOURCE_SEEKED: u32 = 203;
const ME_STREAM_SEEKED: u32 = 204;
const ME_SOURCE_RATE_CHANGED: u32 = 217;
const ME_MEDIA_PROCESSOR_TOPOLOGY_SET: u32 = 0x251d; // 9501

/// Retail `mfcore.dll` `10.0.22621.382` `CMFMediaProcessor::ProcessSample`
/// (`0x180026b4d..0x18012980e`) returns `0xC00D36F2` (`MF_E_MEDIAPROC_WRONGSTATE`
/// / not-accepting) when stopped, paused, or after `ME_END_OF_STREAM`.
const MF_E_MEDIAPROC_NOT_ACCEPTING: HRESULT = 0xC00D_36F2u32 as HRESULT;

// Rate directions (`_MFRATE_DIRECTION`).
const MFRATE_FORWARD: u32 = 0;
const MFRATE_REVERSE: u32 = 1;

// `VARENUM` constants.
const VT_EMPTY: u16 = 0;
const VT_R4: u16 = 4;
const VT_UNKNOWN: u16 = 13;
const VT_I8: u16 = 20;

// Bounded resource limits.
const MAX_LIVE_PROCESSORS: usize = 1024;
const MAX_LIVE_STREAMS: usize = 4096;
const MAX_TOPO_NODES: usize = 256;
const MAX_TOPO_CHAIN_DEPTH: usize = 32;
const MAX_ATTR_UPDATES: usize = 256;
const MAX_DRAIN_EVENTS: usize = 256;

/// Retail 40-byte (`0x28`) `MFTOPONODE_ATTRIBUTE_UPDATE` layout verified in
/// `CMFMediaProcessor` (`0x1801d6d06..0x1801d6dc6`).
#[repr(C)]
#[derive(Clone, Copy)]
struct MfTopoNodeAttributeUpdate {
    node_id: u64,
    guid_attribute_key: Guid,
    attr_type: u32,
    _pad: u32,
    value_u64: u64,
}
const _: () = assert!(size_of::<MfTopoNodeAttributeUpdate>() == 0x28);

const PROC_IFACE_COUNT: usize = 5;
const PROC_IFACE_PRIMARY: usize = 0;
const PROC_IFACE_SERVICE: usize = 1;
const PROC_IFACE_RATE_SUPPORT: usize = 2;
const PROC_IFACE_RATE_CONTROL: usize = 3;
const PROC_IFACE_ATTR_EDITOR: usize = 4;

// ============================================================================
// Validated Owned COM Reference (Never Dropped While Holding Any Lock)
// ============================================================================

struct SafeComRef(*mut c_void);

unsafe impl Send for SafeComRef {}
unsafe impl Sync for SafeComRef {}

impl SafeComRef {
    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    #[inline]
    fn into_raw(self) -> *mut c_void {
        let p = self.0;
        std::mem::forget(self);
        p
    }

    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let add_ref_fn = validated_com_method(ptr, 1)?;
        let _ = validated_com_method(ptr, 2)?;
        if crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_INVALIDARG);
        }
        let guard = Self(ptr);
        let _ = validated_com_method(ptr, 2)?;
        Ok(guard)
    }

    unsafe fn adopt(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let _ = validated_com_method(ptr, 2)?;
        Ok(Self(ptr))
    }
}

impl Drop for SafeComRef {
    fn drop(&mut self) {
        unsafe { safe_release_com(self.0) };
    }
}

unsafe fn safe_release_com(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    if let Ok(rel_fn) = validated_com_method(ptr, 2) {
        let _ = crate::call_guest8(rel_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn validate_com_slots(ptr: *mut c_void, slots: RangeInclusive<usize>) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    for slot in slots {
        if validated_com_method(ptr, slot).is_err() {
            return Err(E_POINTER);
        }
    }
    Ok(())
}

unsafe fn safe_call_hr(
    ptr: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
) -> HRESULT {
    let Ok(func) = validated_com_method(ptr, slot) else {
        return E_POINTER;
    };
    crate::call_guest8(func, ptr as u64, a1, a2, a3, a4, 0, 0, 0) as HRESULT
}

unsafe fn safe_call_qi(ptr: *mut c_void, iid: &Guid) -> Result<SafeComRef, HRESULT> {
    let qi_fn = validated_com_method(ptr, 0)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi_fn,
        ptr as u64,
        (iid as *const Guid) as u64,
        (&mut out as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        if !out.is_null() {
            safe_release_com(out);
        }
        return Err(hr);
    }
    SafeComRef::adopt(out)
}

unsafe fn safe_get_service(
    provider: *mut c_void,
    service: &Guid,
    iid: &Guid,
) -> Result<SafeComRef, HRESULT> {
    let gs = safe_call_qi(provider, &IID_IMFGetService)?;
    let slot3 = validated_com_method(gs.as_ptr(), 3)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        slot3,
        gs.as_ptr() as u64,
        (service as *const Guid) as u64,
        (iid as *const Guid) as u64,
        (&mut out as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    drop(gs);
    if hr < 0 {
        if !out.is_null() {
            safe_release_com(out);
        }
        return Err(hr);
    }
    SafeComRef::adopt(out)
}

unsafe fn safe_call_is_rate_supported(
    rate_sup: *mut c_void,
    thin: BOOL,
    rate: f32,
    nearest: *mut f32,
) -> HRESULT {
    let Ok(func) = validated_com_method(rate_sup, 5) else {
        return E_POINTER;
    };
    let bits = rate.to_bits();
    let (ret, _) = crate::call_guest8_xmm(
        func,
        rate_sup as u64,
        thin as u32 as u64,
        bits as u64,
        nearest as u64,
        0,
        0,
        0,
        0,
        [0, 0, bits as u128, 0],
    );
    ret as u32 as HRESULT
}

unsafe fn safe_call_set_rate(rate_ctl: *mut c_void, thin: BOOL, rate: f32) -> HRESULT {
    let Ok(func) = validated_com_method(rate_ctl, 3) else {
        return E_POINTER;
    };
    let bits = rate.to_bits();
    let (ret, _) = crate::call_guest8_xmm(
        func,
        rate_ctl as u64,
        thin as u32 as u64,
        bits as u64,
        0,
        0,
        0,
        0,
        0,
        [0, 0, bits as u128, 0],
    );
    ret as u32 as HRESULT
}

// ============================================================================
// Callback-Safe Private Multi-Interface COM Tables
// ============================================================================

struct ProcessorComTable(PrivateComTable<ProcessorState, PROC_IFACE_COUNT>);
static LIVE_PROCESSORS: LazyLock<ProcessorComTable> =
    LazyLock::new(|| ProcessorComTable(PrivateComTable::new(MAX_LIVE_PROCESSORS)));
static LIVE_STREAMS: LazyLock<PrivateComTable<StreamState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_STREAMS));

impl ProcessorComTable {
    fn base(this: *mut c_void, slot: usize) -> *mut c_void {
        (this as usize).saturating_sub(slot * size_of::<usize>()) as *mut c_void
    }

    unsafe fn pin(
        &self,
        this: *mut c_void,
        slot: usize,
    ) -> Option<(*mut c_void, Arc<ProcessorState>)> {
        let base = Self::base(this, slot);
        Some((base, self.0.pin(base)?))
    }

    unsafe fn add_ref(&self, this: *mut c_void, slot: usize) -> u32 {
        self.0.add_ref(Self::base(this, slot))
    }

    unsafe fn release(&self, this: *mut c_void, slot: usize) -> (u32, Option<Arc<ProcessorState>>) {
        self.0.release(Self::base(this, slot))
    }

    unsafe fn add_ref_for_slot_checked(
        &self,
        base: *mut c_void,
        state: &Arc<ProcessorState>,
        slot: usize,
    ) -> Result<*mut c_void, HRESULT> {
        if slot >= PROC_IFACE_COUNT || self.0.add_ref_pinned(base, state) == 0 {
            return Err(E_INVALIDARG);
        }
        Ok(base.cast::<usize>().add(slot).cast())
    }

    unsafe fn query_interface(
        &self,
        this: *mut c_void,
        iface_slot: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        // Retail `CMFMediaProcessor::QueryInterface` (`0x180049ad6 -> 0x18014a9b2`)
        // returns `E_INVALIDARG` on NULL `ppv`. Non-null unwritable `ppv` -> `E_POINTER`.
        if ppv.is_null() {
            return E_INVALIDARG;
        }
        if !writable_guest(ppv) {
            return E_POINTER;
        }
        // Snapshot `riid` before zeroing `*ppv` so aliasing `riid == ppv` is safe.
        let iid = match read_guest_guid(riid) {
            Ok(g) => g,
            Err(hr) => {
                ppv.write_unaligned(null_mut());
                return hr;
            }
        };
        ppv.write_unaligned(null_mut());

        let Some((base, state)) = self.pin(this, iface_slot) else {
            return E_INVALIDARG;
        };
        let target_slot = if iid == IID_IUnknown
            || iid == IID_IMFMediaEventGenerator
            || iid == IID_IMF_MEDIA_PROCESSOR
            || iid == IID_IMF_MEDIA_PROCESSOR_EX
        {
            Some(PROC_IFACE_PRIMARY)
        } else if iid == IID_IMFGetService || iid == IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS {
            Some(PROC_IFACE_SERVICE)
        } else if iid == IID_IMF_RATE_SUPPORT {
            Some(PROC_IFACE_RATE_SUPPORT)
        } else if iid == IID_IMF_RATE_CONTROL {
            Some(PROC_IFACE_RATE_CONTROL)
        } else if iid == IID_IMF_TOPOLOGY_NODE_ATTRIBUTE_EDITOR {
            Some(PROC_IFACE_ATTR_EDITOR)
        } else {
            None
        };

        let Some(slot) = target_slot else {
            return E_NOINTERFACE;
        };
        let ptr = match self.add_ref_for_slot_checked(base, &state, slot) {
            Ok(ptr) => ptr,
            Err(hr) => return hr,
        };
        ppv.write_unaligned(ptr);
        S_OK
    }
}

// ============================================================================
// Checked Guest Memory Validation
// ============================================================================

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_PROCESSORS.0.overlaps_any(addr, len) || LIVE_STREAMS.overlaps_any(addr, len)
}

#[inline]
fn readable<T>(ptr: *const T) -> bool {
    let addr = ptr as usize;
    let len = size_of::<T>();
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn readable_bytes(ptr: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = ptr as usize;
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable_guest<T>(ptr: *mut T) -> bool {
    let addr = ptr as usize;
    let len = size_of::<T>();
    !ptr.is_null()
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !overlaps_own_com_header(addr, len)
}

#[inline]
unsafe fn write_checked<T>(ptr: *mut T, value: T) -> Result<(), HRESULT> {
    if !writable_guest(ptr) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(value);
    Ok(())
}

#[inline]
unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if !readable(ptr) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

// ============================================================================
// Processor & Stream Internal State (Generation-Bound Lifecycle)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProcessorPhase {
    Stopped,
    Started,
    Paused,
}

struct BoundSource {
    source: Arc<SafeComRef>,
    pd: Arc<SafeComRef>,
}

struct OutputRoute {
    output_node_id: u64,
    source_ptr: usize,
    stream_id: u32,
    source_node: Arc<SafeComRef>,
    output_node: Arc<SafeComRef>,
}

struct ActiveTopology {
    topology: Arc<SafeComRef>,
    topo_id: u64,
    sources: Vec<BoundSource>,
    service_providers: Vec<Arc<SafeComRef>>,
    connected_source_node_ids: HashSet<u64>,
    outputs: Vec<OutputRoute>,
}

impl ActiveTopology {
    // The guest can edit the topology in place from a source callback without
    // calling SetTopology. Pin node identities, not just the guest-assigned IDs.
    unsafe fn validate_routes(&self) -> Result<(), HRESULT> {
        let current = snapshot_topology(self.topology.as_ptr())?;
        if self.topo_id != current.topo_id
            || self.sources.len() != current.sources.len()
            || self.outputs.len() != current.outputs.len()
            || !self.outputs.iter().zip(&current.outputs).all(|(a, b)| {
                a.output_node_id == b.output_node_id
                    && a.source_ptr == b.source_ptr
                    && a.stream_id == b.stream_id
                    && a.source_node.as_ptr() == b.source_node.as_ptr()
                    && a.output_node.as_ptr() == b.output_node.as_ptr()
            })
            || !self.sources.iter().zip(&current.sources).all(|(a, b)| {
                a.source.as_ptr() == b.source.as_ptr() && a.pd.as_ptr() == b.pd.as_ptr()
            })
        {
            return Err(MF_E_TOPO_CANNOT_CONNECT);
        }
        Ok(())
    }
}

struct ActiveStreamSlot {
    output_node_id: u64,
    handle: Arc<SafeComRef>,
    state: Arc<StreamState>,
}

struct ProcessorRuntime {
    shutdown: bool,
    generation: u64,
    transitioning: bool,
    phase: ProcessorPhase,
    rate: f32,
    thinned: bool,
    topology: Option<Arc<ActiveTopology>>,
    quality_manager: Option<Arc<SafeComRef>>,
    streams: Vec<ActiveStreamSlot>,
    eop_queued: bool,
}

struct ProcessorState {
    /// Captures the `rtworkq` MF platform generation active at creation time
    /// (when `MFStartup` was already active). Any subsequent `MFShutdown` or
    /// fresh `MFStartup` generation automatically retires this processor.
    platform_gen: Option<u64>,
    event_queue: Arc<SafeComRef>,
    runtime: Mutex<ProcessorRuntime>,
}

impl ProcessorState {
    fn platform_retired(&self) -> bool {
        match self.platform_gen {
            Some(g) => active_generation() != Some(g),
            None => false,
        }
    }

    fn is_retired(&self) -> bool {
        if self.platform_retired() {
            return true;
        }
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutdown
    }

    fn current_generation_if_alive(&self) -> Option<u64> {
        if self.platform_retired() {
            return None;
        }
        let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            None
        } else {
            Some(rt.generation)
        }
    }
}

impl Drop for ProcessorState {
    fn drop(&mut self) {
        let (topo, qm, streams) = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.shutdown = true;
            rt.generation = rt.generation.wrapping_add(1);
            (
                rt.topology.take(),
                rt.quality_manager.take(),
                std::mem::take(&mut rt.streams),
            )
        };
        unsafe {
            for slot in &streams {
                shutdown_stream_state(&slot.state);
            }
            let _ = safe_call_hr(self.event_queue.as_ptr(), 9, 0, 0, 0, 0);
        }
        drop(streams);
        drop(qm);
        drop(topo);
    }
}

struct StreamRuntime {
    shutdown: bool,
    ended: bool,
    in_flight: bool,
    source_stream: Option<Arc<SafeComRef>>,
}

// Control operations consume the same source/stream queues as RequestSample.
// Reserve them under the parent lock, but never hold a lock across a COM call.
struct ControlGuard<'a>(&'a ProcessorState);

impl<'a> ControlGuard<'a> {
    fn acquire(proc: &'a ProcessorState, generation: u64) -> Result<Self, HRESULT> {
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown || rt.generation != generation {
            return Err(MF_E_SHUTDOWN);
        }
        if rt.transitioning || rt.streams.iter().any(|slot| {
            slot.state.runtime.lock().unwrap_or_else(|e| e.into_inner()).in_flight
        }) {
            return Err(MF_E_MEDIAPROC_NOT_ACCEPTING);
        }
        rt.transitioning = true;
        Ok(Self(proc))
    }
}

impl Drop for ControlGuard<'_> {
    fn drop(&mut self) {
        self.0.runtime.lock().unwrap_or_else(|e| e.into_inner()).transitioning = false;
    }
}

struct StreamInFlightGuard<'a> {
    stream: &'a StreamState,
}

impl Drop for StreamInFlightGuard<'_> {
    fn drop(&mut self) {
        let mut rt = self
            .stream
            .runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        rt.in_flight = false;
    }
}

struct StreamState {
    parent: Weak<ProcessorState>,
    topology_gen: u64,
    output_node_id: u64,
    event_queue: Arc<SafeComRef>,
    runtime: Mutex<StreamRuntime>,
}

impl Drop for StreamState {
    fn drop(&mut self) {
        let src = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.shutdown = true;
            rt.source_stream.take()
        };
        unsafe {
            let _ = safe_call_hr(self.event_queue.as_ptr(), 9, 0, 0, 0, 0);
        }
        drop(src);
    }
}

unsafe fn shutdown_stream_state(stream: &StreamState) {
    let src = {
        let mut rt = stream.runtime.lock().unwrap_or_else(|e| e.into_inner());
        rt.shutdown = true;
        rt.source_stream.take()
    };
    let _ = safe_call_hr(stream.event_queue.as_ptr(), 9, 0, 0, 0, 0);
    drop(src);
}

fn stream_alive(stream: &StreamState) -> Option<Arc<ProcessorState>> {
    if stream
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .shutdown
    {
        return None;
    }
    let parent = stream.parent.upgrade()?;
    let gen = parent.current_generation_if_alive()?;
    if gen != stream.topology_gen {
        return None;
    }
    Some(parent)
}

/// If the MF platform generation that created this processor was retired via
/// `MFShutdown`, proactively close the processor's event queues and release
/// held topology objects strictly outside locks.
unsafe fn check_processor_alive(proc: &ProcessorState) -> Result<u64, HRESULT> {
    if proc.platform_retired() {
        retire_processor_internals(proc);
        return Err(MF_E_SHUTDOWN);
    }
    let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
    if rt.shutdown {
        return Err(MF_E_SHUTDOWN);
    }
    Ok(rt.generation)
}

unsafe fn retire_processor_internals(proc: &ProcessorState) {
    let (topo, qm, streams) = {
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown
            && rt.topology.is_none()
            && rt.quality_manager.is_none()
            && rt.streams.is_empty()
        {
            return;
        }
        rt.shutdown = true;
        rt.generation = rt.generation.wrapping_add(1);
        rt.phase = ProcessorPhase::Stopped;
        (
            rt.topology.take(),
            rt.quality_manager.take(),
            std::mem::take(&mut rt.streams),
        )
    };
    for slot in &streams {
        shutdown_stream_state(&slot.state);
    }
    let _ = safe_call_hr(proc.event_queue.as_ptr(), 9, 0, 0, 0, 0);
    drop(streams);
    drop(qm);
    drop(topo);
}

// ============================================================================
// Event Queue Helpers
// ============================================================================

unsafe fn queue_event_empty(queue: &SafeComRef, met: u32, hr_status: HRESULT) -> HRESULT {
    safe_call_hr(
        queue.as_ptr(),
        7, // QueueEventParamVar
        met as u64,
        (&Guid::ZERO as *const Guid) as u64,
        hr_status as u32 as u64,
        0,
    )
}

unsafe fn queue_event_unk(
    queue: &SafeComRef,
    met: u32,
    hr_status: HRESULT,
    unk: *mut c_void,
) -> HRESULT {
    safe_call_hr(
        queue.as_ptr(),
        8, // QueueEventParamUnk
        met as u64,
        (&Guid::ZERO as *const Guid) as u64,
        hr_status as u32 as u64,
        unk as u64,
    )
}

unsafe fn queue_event_f32(queue: &SafeComRef, met: u32, hr_status: HRESULT, val: f32) -> HRESULT {
    let mut pv = [0u8; 24];
    pv.as_mut_ptr().cast::<u16>().write_unaligned(VT_R4);
    pv.as_mut_ptr().add(8).cast::<f32>().write_unaligned(val);
    safe_call_hr(
        queue.as_ptr(),
        7, // QueueEventParamVar
        met as u64,
        (&Guid::ZERO as *const Guid) as u64,
        hr_status as u32 as u64,
        pv.as_ptr() as u64,
    )
}

unsafe fn queue_event_i8(queue: &SafeComRef, met: u32, hr_status: HRESULT, val: i64) -> HRESULT {
    let mut pv = [0u8; 24];
    pv.as_mut_ptr().cast::<u16>().write_unaligned(VT_I8);
    pv.as_mut_ptr().add(8).cast::<i64>().write_unaligned(val);
    safe_call_hr(
        queue.as_ptr(),
        7, // QueueEventParamVar
        met as u64,
        (&Guid::ZERO as *const Guid) as u64,
        hr_status as u32 as u64,
        pv.as_ptr() as u64,
    )
}

unsafe fn queue_notify_presentation_time(queue: &SafeComRef) -> HRESULT {
    let mut ev_raw: *mut c_void = null_mut();
    let hr = MFCreateMediaEvent(
        ME_SESSION_NOTIFY_PRESENTATION_TIME,
        &Guid::ZERO,
        S_OK,
        std::ptr::null(),
        &mut ev_raw,
    );
    if hr < 0 {
        return hr;
    }
    let Ok(ev) = SafeComRef::adopt(ev_raw) else {
        return E_UNEXPECTED;
    };
    let _ = safe_call_hr(
        ev.as_ptr(),
        22, // IMFAttributes::SetUINT64
        (&MF_EVENT_START_PRESENTATION_TIME as *const Guid) as u64,
        0,
        0,
        0,
    );
    let _ = safe_call_hr(
        ev.as_ptr(),
        22,
        (&MF_EVENT_PRESENTATION_TIME_OFFSET as *const Guid) as u64,
        0,
        0,
        0,
    );
    let _ = safe_call_hr(
        ev.as_ptr(),
        22,
        (&MF_EVENT_START_PRESENTATION_TIME_AT_OUTPUT as *const Guid) as u64,
        0,
        0,
        0,
    );
    let qhr = safe_call_hr(queue.as_ptr(), 6, ev.as_ptr() as u64, 0, 0, 0);
    drop(ev);
    qhr
}

// ============================================================================
// Topology Inspection & Binding (Strictly Unlocked)
// ============================================================================

unsafe fn get_node_unknown_attr(
    node: *mut c_void,
    key: &Guid,
    iid: &Guid,
) -> Option<Arc<SafeComRef>> {
    let mut raw: *mut c_void = null_mut();
    let hr = safe_call_hr(
        node,
        17, // IMFAttributes::GetUnknown
        (key as *const Guid) as u64,
        (iid as *const Guid) as u64,
        (&mut raw as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 || raw.is_null() {
        if !raw.is_null() {
            safe_release_com(raw);
        }
        return None;
    }
    SafeComRef::adopt(raw).ok().map(Arc::new)
}

unsafe fn check_bare_output(node: *mut c_void) -> Result<(), HRESULT> {
    let mut raw: *mut c_void = null_mut();
    let hr = safe_call_hr(
        node,
        34, // IMFTopologyNode::GetObject
        (&mut raw as *mut *mut c_void) as u64,
        0,
        0,
        0,
    );
    // The local topology returns E_FAIL for an unset object. A malformed
    // vtable or a different GetObject failure does not prove the node is bare.
    if !raw.is_null() {
        safe_release_com(raw);
        return Err(MF_E_TOPO_UNSUPPORTED);
    }
    match hr {
        E_FAIL => Ok(()),
        hr if hr < 0 => Err(hr),
        _ => Err(E_UNEXPECTED),
    }
}

unsafe fn get_stream_descriptor_id(sd: *mut c_void) -> Option<u32> {
    let mut id = 0u32;
    let hr = safe_call_hr(
        sd,
        33, // IMFStreamDescriptor::GetStreamIdentifier
        (&mut id as *mut u32) as u64,
        0,
        0,
        0,
    );
    if hr >= 0 {
        Some(id)
    } else {
        None
    }
}

struct SourceNodeInfo {
    node: Arc<SafeComRef>,
    source_ptr: usize,
    stream_id: u32,
}

unsafe fn snapshot_topology(p_topology: *mut c_void) -> Result<Arc<ActiveTopology>, HRESULT> {
    let topo = Arc::new(safe_call_qi(p_topology, &IID_IMFTopology)?);

    let mut topo_id = 0u64;
    let hr = safe_call_hr(
        topo.as_ptr(),
        33, // IMFTopology::GetTopologyID
        (&mut topo_id as *mut u64) as u64,
        0,
        0,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }

    let mut node_count = 0u16;
    let hr = safe_call_hr(
        topo.as_ptr(),
        36, // IMFTopology::GetNodeCount
        (&mut node_count as *mut u16) as u64,
        0,
        0,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    if node_count == 0 {
        return Err(MF_E_TOPO_MISSING_SOURCE);
    }
    if node_count as usize > MAX_TOPO_NODES {
        return Err(E_OUTOFMEMORY);
    }

    let mut sources: Vec<BoundSource> = Vec::new();
    let mut seen_sources: HashSet<usize> = HashSet::new();
    let mut service_providers: Vec<Arc<SafeComRef>> = Vec::new();
    let mut seen_providers: HashSet<usize> = HashSet::new();
    let mut source_nodes: HashMap<u64, SourceNodeInfo> = HashMap::new();
    let mut output_nodes: Vec<(u64, Arc<SafeComRef>)> = Vec::new();
    let mut seen_node_ids = HashSet::new();

    for idx in 0..node_count {
        let mut node_raw: *mut c_void = null_mut();
        let ghr = safe_call_hr(
            topo.as_ptr(),
            37, // IMFTopology::GetNode
            idx as u64,
            (&mut node_raw as *mut *mut c_void) as u64,
            0,
            0,
        );
        if ghr < 0 || node_raw.is_null() {
            if !node_raw.is_null() {
                safe_release_com(node_raw);
            }
            return Err(if ghr < 0 { ghr } else { E_UNEXPECTED });
        }
        let node = Arc::new(SafeComRef::adopt(node_raw)?);

        let mut node_type = u32::MAX;
        let thr = safe_call_hr(
            node.as_ptr(),
            35, // IMFTopologyNode::GetNodeType
            (&mut node_type as *mut u32) as u64,
            0,
            0,
            0,
        );
        if thr < 0 {
            return Err(thr);
        }
        let mut node_id = 0u64;
        let id_hr = safe_call_hr(
            node.as_ptr(),
            36, // IMFTopologyNode::GetTopoNodeID
            (&mut node_id as *mut u64) as u64,
            0,
            0,
            0,
        );
        if id_hr < 0 {
            return Err(id_hr);
        }
        if !seen_node_ids.insert(node_id) {
            return Err(MF_E_TOPO_UNSUPPORTED);
        }

        let mut in_count = 0u32;
        let ichr = safe_call_hr(
            node.as_ptr(),
            38, // IMFTopologyNode::GetInputCount
            (&mut in_count as *mut u32) as u64,
            0,
            0,
            0,
        );
        if ichr < 0 {
            return Err(ichr);
        }
        let mut out_count = 0u32;
        let ochr = safe_call_hr(
            node.as_ptr(),
            39, // IMFTopologyNode::GetOutputCount
            (&mut out_count as *mut u32) as u64,
            0,
            0,
            0,
        );
        if ochr < 0 {
            return Err(ochr);
        }

        if node_type == MF_TOPOLOGY_SOURCESTREAM_NODE {
            if in_count != 0 {
                return Err(MF_E_TOPO_UNSUPPORTED);
            }
            if out_count == 0 {
                return Err(MF_E_TOPO_CANNOT_CONNECT);
            }
            if out_count != 1 {
                return Err(MF_E_TOPO_UNSUPPORTED);
            }
            let Some(src) =
                get_node_unknown_attr(node.as_ptr(), &MF_TOPONODE_SOURCE, &IID_IMFMediaSource)
            else {
                return Err(MF_E_TOPO_MISSING_SOURCE);
            };
            let Some(pd) = get_node_unknown_attr(
                node.as_ptr(),
                &MF_TOPONODE_PRESENTATION_DESCRIPTOR,
                &crate::misc::mfplat::IID_IMFPresentationDescriptor,
            ) else {
                return Err(MF_E_TOPO_MISSING_PRESENTATION_DESCRIPTOR);
            };
            let Some(sd) = get_node_unknown_attr(
                node.as_ptr(),
                &MF_TOPONODE_STREAM_DESCRIPTOR,
                &crate::misc::mfplat::IID_IMFStreamDescriptor,
            ) else {
                return Err(MF_E_TOPO_MISSING_STREAM_DESCRIPTOR);
            };
            let Some(stream_id) = get_stream_descriptor_id(sd.as_ptr()) else {
                return Err(MF_E_TOPO_MISSING_STREAM_DESCRIPTOR);
            };
            drop(sd);

            let src_addr = src.as_ptr() as usize;
            source_nodes.insert(node_id, SourceNodeInfo {
                node,
                source_ptr: src_addr,
                stream_id,
            });
            if seen_providers.insert(src_addr) {
                service_providers.push(Arc::clone(&src));
            }
            if seen_sources.insert(src_addr) {
                sources.push(BoundSource { source: src, pd });
            } else if !sources.iter().any(|s| {
                s.source.as_ptr() == src.as_ptr() && s.pd.as_ptr() == pd.as_ptr()
            }) {
                return Err(MF_E_TOPO_UNSUPPORTED);
            }
        } else if node_type == MF_TOPOLOGY_OUTPUT_NODE {
            if in_count == 0 {
                return Err(MF_E_TOPO_CANNOT_CONNECT);
            }
            if in_count != 1 || out_count != 0 {
                return Err(MF_E_TOPO_UNSUPPORTED);
            }
            // Output nodes with attached sink objects/activates are unsupported here.
            check_bare_output(node.as_ptr())?;
            output_nodes.push((node_id, node));
        } else {
            // Transform nodes, tee nodes, and unknown node types are explicitly
            // restricted so incompatible MFTs or unsupported graphs never run.
            return Err(MF_E_TOPO_UNSUPPORTED);
        }
    }

    if source_nodes.is_empty() {
        return Err(MF_E_TOPO_MISSING_SOURCE);
    }
    if output_nodes.is_empty() {
        return Err(MF_E_TOPO_CANNOT_CONNECT);
    }

    // Verify every output node has a direct, bidirectional 1:1 edge from a
    // validated source stream node in this topology (no unrelated fallback).
    let mut connected_source_node_ids: HashSet<u64> = HashSet::with_capacity(output_nodes.len());
    let mut seen_routes: HashSet<(usize, u32)> = HashSet::with_capacity(output_nodes.len());
    let mut outputs = Vec::with_capacity(output_nodes.len());

    for (output_node_id, out_node) in output_nodes {
        let mut up_raw: *mut c_void = null_mut();
        let mut up_out_idx = u32::MAX;
        let ihr = safe_call_hr(
            out_node.as_ptr(),
            42, // IMFTopologyNode::GetInput
            0,
            (&mut up_raw as *mut *mut c_void) as u64,
            (&mut up_out_idx as *mut u32) as u64,
            0,
        );
        if ihr < 0 || up_raw.is_null() {
            if !up_raw.is_null() {
                safe_release_com(up_raw);
            }
            return Err(MF_E_TOPO_CANNOT_CONNECT);
        }
        let up = SafeComRef::adopt(up_raw)?;
        if up_out_idx != 0 {
            return Err(MF_E_TOPO_UNSUPPORTED);
        }

        let mut up_type = u32::MAX;
        let ut_hr = safe_call_hr(up.as_ptr(), 35, (&mut up_type as *mut u32) as u64, 0, 0, 0);
        if ut_hr < 0 || up_type != MF_TOPOLOGY_SOURCESTREAM_NODE {
            return Err(MF_E_TOPO_UNSUPPORTED);
        }

        let mut up_node_id = 0u64;
        let uid_hr = safe_call_hr(
            up.as_ptr(),
            36, // IMFTopologyNode::GetTopoNodeID
            (&mut up_node_id as *mut u64) as u64,
            0,
            0,
            0,
        );
        if uid_hr < 0 {
            return Err(uid_hr);
        }
        let Some(src_info) = source_nodes.get(&up_node_id) else {
            return Err(MF_E_TOPO_CANNOT_CONNECT);
        };
        // Node IDs are caller-settable. Restrict local graphs to the exact
        // interfaces enumerated above, including both ends of each edge.
        if src_info.node.as_ptr() != up.as_ptr() {
            return Err(MF_E_TOPO_CANNOT_CONNECT);
        }

        // Confirm the reciprocal source -> output edge points back to this output node.
        let mut down_raw: *mut c_void = null_mut();
        let mut down_in_idx = u32::MAX;
        let ohr = safe_call_hr(
            up.as_ptr(),
            43, // IMFTopologyNode::GetOutput
            0,
            (&mut down_raw as *mut *mut c_void) as u64,
            (&mut down_in_idx as *mut u32) as u64,
            0,
        );
        if ohr < 0 || down_raw.is_null() {
            if !down_raw.is_null() {
                safe_release_com(down_raw);
            }
            return Err(MF_E_TOPO_CANNOT_CONNECT);
        }
        let down = SafeComRef::adopt(down_raw)?;
        if down.as_ptr() != out_node.as_ptr() {
            return Err(MF_E_TOPO_CANNOT_CONNECT);
        }
        let mut down_id = 0u64;
        let did_hr = safe_call_hr(
            down.as_ptr(),
            36, // IMFTopologyNode::GetTopoNodeID
            (&mut down_id as *mut u64) as u64,
            0,
            0,
            0,
        );
        drop(down);
        drop(up);
        if did_hr < 0 || down_in_idx != 0 || down_id != output_node_id {
            return Err(MF_E_TOPO_CANNOT_CONNECT);
        }

        if !connected_source_node_ids.insert(up_node_id) {
            return Err(MF_E_TOPO_UNSUPPORTED);
        }
        if !seen_routes.insert((src_info.source_ptr, src_info.stream_id)) {
            return Err(MF_E_TOPO_UNSUPPORTED);
        }
        outputs.push(OutputRoute {
            output_node_id,
            source_ptr: src_info.source_ptr,
            stream_id: src_info.stream_id,
            source_node: Arc::clone(&src_info.node),
            output_node: out_node,
        });
    }

    if connected_source_node_ids.len() != source_nodes.len() {
        return Err(MF_E_TOPO_CANNOT_CONNECT);
    }

    Ok(Arc::new(ActiveTopology {
        topology: topo,
        topo_id,
        sources,
        service_providers,
        connected_source_node_ids,
        outputs,
    }))
}

struct SourceStartDrain {
    streams: HashMap<u32, Arc<SafeComRef>>,
    started_time: Option<i64>,
    stream_transition: u32,
}

unsafe fn drain_source_start(source: *mut c_void) -> Result<SourceStartDrain, HRESULT> {
    let mut streams = HashMap::new();
    let mut started_time: Option<i64> = None;
    let mut stream_transition = None;

    for _ in 0..MAX_DRAIN_EVENTS {
        let mut ev_raw: *mut c_void = null_mut();
        let hr = safe_call_hr(
            source,
            3, // IMFMediaEventGenerator::GetEvent
            MF_EVENT_FLAG_NO_WAIT as u64,
            (&mut ev_raw as *mut *mut c_void) as u64,
            0,
            0,
        );
        if hr == MF_E_NO_EVENTS_AVAILABLE {
            return Ok(SourceStartDrain {
                streams,
                started_time,
                stream_transition: stream_transition.ok_or(MF_E_NO_EVENTS_AVAILABLE)?,
            });
        }
        if hr < 0 {
            if !ev_raw.is_null() {
                safe_release_com(ev_raw);
            }
            return Err(hr);
        }
        if ev_raw.is_null() {
            return Err(E_UNEXPECTED);
        }
        let ev = SafeComRef::adopt(ev_raw)?;

        let mut met = 0u32;
        let mhr = safe_call_hr(ev.as_ptr(), 33, (&mut met as *mut u32) as u64, 0, 0, 0);
        if mhr < 0 {
            return Err(mhr);
        }
        let mut ev_status = S_OK;
        let shr = safe_call_hr(
            ev.as_ptr(),
            35, // IMFMediaEvent::GetStatus
            (&mut ev_status as *mut HRESULT) as u64,
            0,
            0,
            0,
        );
        if shr < 0 {
            return Err(shr);
        }
        if met == ME_ERROR || ev_status < 0 {
            return Err(if ev_status < 0 { ev_status } else { E_FAIL });
        }

        match met {
            ME_NEW_STREAM | ME_UPDATED_STREAM => {
                if stream_transition.is_some() {
                    return Err(MF_E_UNEXPECTED);
                }
                let mut pv = [0u8; 24];
                let vhr = safe_call_hr(ev.as_ptr(), 36, pv.as_mut_ptr() as u64, 0, 0, 0);
                if vhr < 0 {
                    return Err(vhr);
                }
                let vt = pv.as_ptr().cast::<u16>().read_unaligned();
                let unk = pv.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
                let ms_res = if vt == VT_UNKNOWN && !unk.is_null() {
                    safe_call_qi(unk, &IID_IMFMediaStream)
                } else {
                    Err(MF_E_TOPO_MISSING_STREAM_DESCRIPTOR)
                };
                let _ = PropVariantClear(pv.as_mut_ptr());
                let ms = ms_res.map_err(|_| MF_E_TOPO_MISSING_STREAM_DESCRIPTOR)?;

                // IMFMediaStream::GetMediaSource. An unrelated source can use
                // the same stream identifier; compare canonical COM identities.
                let mut owner = null_mut::<c_void>();
                let hr = safe_call_hr(ms.as_ptr(), 7, (&mut owner as *mut *mut c_void) as u64, 0, 0, 0);
                if hr < 0 || owner.is_null() {
                    if !owner.is_null() {
                        safe_release_com(owner);
                    }
                    return Err(MF_E_TOPO_MISSING_SOURCE);
                }
                let owner = SafeComRef::adopt(owner)?;
                let expected = safe_call_qi(source, &IID_IUnknown)?;
                let actual = safe_call_qi(owner.as_ptr(), &IID_IUnknown)?;
                if actual.as_ptr() != expected.as_ptr() {
                    return Err(MF_E_TOPO_MISSING_SOURCE);
                }

                let mut sd_raw: *mut c_void = null_mut();
                let sd_hr = safe_call_hr(
                    ms.as_ptr(),
                    8, // IMFMediaStream::GetStreamDescriptor
                    (&mut sd_raw as *mut *mut c_void) as u64,
                    0,
                    0,
                    0,
                );
                if sd_hr < 0 || sd_raw.is_null() {
                    if !sd_raw.is_null() {
                        safe_release_com(sd_raw);
                    }
                    return Err(MF_E_TOPO_MISSING_STREAM_DESCRIPTOR);
                }
                let sd = SafeComRef::adopt(sd_raw)?;
                let sd = safe_call_qi(sd.as_ptr(), &crate::misc::mfplat::IID_IMFStreamDescriptor)
                    .map_err(|_| MF_E_TOPO_MISSING_STREAM_DESCRIPTOR)?;
                let sid = get_stream_descriptor_id(sd.as_ptr())
                    .ok_or(MF_E_TOPO_MISSING_STREAM_DESCRIPTOR)?;
                drop(sd);
                if streams.insert(sid, Arc::new(ms)).is_some() {
                    return Err(MF_E_TOPO_UNSUPPORTED);
                }
            }
            ME_SOURCE_STARTED | ME_SOURCE_SEEKED => {
                if stream_transition.is_some() {
                    return Err(MF_E_UNEXPECTED);
                }
                // Retail `0x18003c0d4..0x18003c167`: preserve `VT_I8` start timestamp.
                let mut pv = [0u8; 24];
                let vhr = safe_call_hr(ev.as_ptr(), 36, pv.as_mut_ptr() as u64, 0, 0, 0);
                if vhr < 0 {
                    return Err(vhr);
                }
                let vt = pv.as_ptr().cast::<u16>().read_unaligned();
                if vt == VT_I8 {
                    started_time = Some(pv.as_ptr().add(8).cast::<i64>().read_unaligned());
                }
                let _ = PropVariantClear(pv.as_mut_ptr());
                stream_transition = Some(if met == ME_SOURCE_SEEKED {
                    ME_STREAM_SEEKED
                } else {
                    ME_STREAM_STARTED
                });
            }
            ME_END_OF_PRESENTATION if stream_transition.is_none() && streams.is_empty() => {}
            _ => {
                return Err(MF_E_UNEXPECTED);
            }
        }
    }

    Err(MF_E_UNEXPECTED)
}

unsafe fn drain_transition_event(
    source: *mut c_void,
    expected_met: u32,
) -> Result<(), HRESULT> {
    let mut saw_expected = false;
    for _ in 0..MAX_DRAIN_EVENTS {
        let mut ev_raw: *mut c_void = null_mut();
        let hr = safe_call_hr(
            source,
            3, // IMFMediaEventGenerator::GetEvent
            MF_EVENT_FLAG_NO_WAIT as u64,
            (&mut ev_raw as *mut *mut c_void) as u64,
            0,
            0,
        );
        if hr == MF_E_NO_EVENTS_AVAILABLE {
            return if saw_expected { Ok(()) } else { Err(hr) };
        }
        if hr < 0 {
            if !ev_raw.is_null() {
                safe_release_com(ev_raw);
            }
            return Err(hr);
        }
        if ev_raw.is_null() {
            return Err(E_UNEXPECTED);
        }
        let ev = SafeComRef::adopt(ev_raw)?;

        let mut met = 0u32;
        let mhr = safe_call_hr(ev.as_ptr(), 33, (&mut met as *mut u32) as u64, 0, 0, 0);
        if mhr < 0 {
            return Err(mhr);
        }
        let mut ev_status = S_OK;
        let shr = safe_call_hr(
            ev.as_ptr(),
            35, // IMFMediaEvent::GetStatus
            (&mut ev_status as *mut HRESULT) as u64,
            0,
            0,
            0,
        );
        if shr < 0 {
            return Err(shr);
        }
        if met == ME_ERROR || ev_status < 0 {
            return Err(if ev_status < 0 { ev_status } else { E_FAIL });
        }
        if saw_expected {
            return Err(MF_E_UNEXPECTED);
        } else if met == expected_met {
            saw_expected = true;
        } else if met != ME_END_OF_PRESENTATION
            || !matches!(expected_met, ME_SOURCE_PAUSED | ME_SOURCE_STOPPED)
        {
            return Err(MF_E_UNEXPECTED);
        }
    }
    Err(MF_E_UNEXPECTED)
}

/// Retail `FindConnectedSourceNode` (`mfcore.dll` `0x1801cdb8c`): walk upstream
/// input slot 0 from `node` until reaching an `MF_TOPOLOGY_SOURCESTREAM_NODE`.
unsafe fn find_connected_source_node(node: SafeComRef) -> Result<SafeComRef, HRESULT> {
    let mut cur = node;
    let mut visited: HashSet<usize> = HashSet::new();
    for _ in 0..MAX_TOPO_CHAIN_DEPTH {
        if !visited.insert(cur.as_ptr() as usize) {
            return Err(E_FAIL);
        }
        let mut node_type = u32::MAX;
        let thr = safe_call_hr(
            cur.as_ptr(),
            35, // IMFTopologyNode::GetNodeType
            (&mut node_type as *mut u32) as u64,
            0,
            0,
            0,
        );
        if thr < 0 {
            return Err(thr);
        }
        if node_type == MF_TOPOLOGY_SOURCESTREAM_NODE {
            return Ok(cur);
        }
        let mut up_raw: *mut c_void = null_mut();
        let mut up_out_idx = 0u32;
        let ihr = safe_call_hr(
            cur.as_ptr(),
            42, // IMFTopologyNode::GetInput
            0,
            (&mut up_raw as *mut *mut c_void) as u64,
            (&mut up_out_idx as *mut u32) as u64,
            0,
        );
        if ihr < 0 || up_raw.is_null() {
            if !up_raw.is_null() {
                safe_release_com(up_raw);
            }
            return Err(if ihr < 0 { ihr } else { MF_E_NOT_FOUND });
        }
        cur = SafeComRef::adopt(up_raw)?;
    }
    Err(E_FAIL)
}

// ============================================================================
// `CMFMediaProcessor` Primary Interface (`IMFMediaProcessor[Ex]`, 17 slots)
// ============================================================================

unsafe extern "win64" fn proc_primary_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_PROCESSORS.query_interface(this, PROC_IFACE_PRIMARY, riid, ppv)
}

unsafe extern "win64" fn proc_primary_add_ref(this: *mut c_void) -> u32 {
    LIVE_PROCESSORS.add_ref(this, PROC_IFACE_PRIMARY)
}

unsafe extern "win64" fn proc_primary_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_PROCESSORS.release(this, PROC_IFACE_PRIMARY);
    drop(dropped);
    refs
}

unsafe extern "win64" fn proc_get_event(
    this: *mut c_void,
    dw_flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_event) {
        return E_POINTER;
    }
    pp_event.write_unaligned(null_mut());
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }
    let queue = Arc::clone(&proc.event_queue);
    let mut ev: *mut c_void = null_mut();
    let hr = safe_call_hr(
        queue.as_ptr(),
        3,
        dw_flags as u64,
        (&mut ev as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr < 0 {
        if !ev.is_null() {
            safe_release_com(ev);
        }
        return hr;
    }
    if write_checked(pp_event, ev).is_err() {
        safe_release_com(ev);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn proc_begin_get_event(
    this: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    // Retail `0x1800279b4..0x18012a97b`: null pCallback returns E_INVALIDARG before shutdown.
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    if validate_com_slots(p_callback, 0..=4).is_err() {
        return E_POINTER;
    }
    if !punk_state.is_null() && validate_com_slots(punk_state, 0..=2).is_err() {
        return E_POINTER;
    }
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }
    let queue = Arc::clone(&proc.event_queue);
    safe_call_hr(
        queue.as_ptr(),
        4,
        p_callback as u64,
        punk_state as u64,
        0,
        0,
    )
}

unsafe extern "win64" fn proc_end_get_event(
    this: *mut c_void,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    // Retail `0x180046627..0x180046633 -> 0x1801487ca`: null pResult or ppEvent
    // returns E_INVALIDARG before shutdown.
    if p_result.is_null() || pp_event.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(pp_event) {
        return E_POINTER;
    }
    pp_event.write_unaligned(null_mut());
    if validate_com_slots(p_result, 0..=7).is_err() {
        return E_POINTER;
    }
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }
    let queue = Arc::clone(&proc.event_queue);
    let mut ev: *mut c_void = null_mut();
    let hr = safe_call_hr(
        queue.as_ptr(),
        5,
        p_result as u64,
        (&mut ev as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr < 0 {
        if !ev.is_null() {
            safe_release_com(ev);
        }
        return hr;
    }
    if write_checked(pp_event, ev).is_err() {
        safe_release_com(ev);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn proc_queue_event(
    this: *mut c_void,
    met: u32,
    guid_extended_type: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }
    let ext = match read_guest_guid(guid_extended_type) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let mut local_pv = [0u8; 24];
    let pv_ptr = if pv_value.is_null() {
        std::ptr::null()
    } else {
        if !readable_bytes(pv_value, 24) {
            return E_POINTER;
        }
        std::ptr::copy_nonoverlapping(pv_value, local_pv.as_mut_ptr(), 24);
        local_pv.as_ptr()
    };
    let queue = Arc::clone(&proc.event_queue);
    safe_call_hr(
        queue.as_ptr(),
        7,
        met as u64,
        (&ext as *const Guid) as u64,
        hr_status as u32 as u64,
        pv_ptr as u64,
    )
}

unsafe extern "win64" fn proc_get_characteristics(
    this: *mut c_void,
    pdw_characteristics: *mut u32,
) -> HRESULT {
    if !writable_guest(pdw_characteristics) {
        return E_POINTER;
    }
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    let expected_gen = match check_processor_alive(&proc) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let topo = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.topology.clone()
    };
    let Some(topo) = topo else {
        return MF_E_UNEXPECTED;
    };

    let mut combined = 0u32;
    for src in &topo.sources {
        let mut ch = 0u32;
        let hr = safe_call_hr(
            src.source.as_ptr(),
            7, // IMFMediaSource::GetCharacteristics
            (&mut ch as *mut u32) as u64,
            0,
            0,
            0,
        );
        if hr < 0 {
            return hr;
        }
        combined |= ch;
    }
    if check_processor_alive(&proc).ok() != Some(expected_gen) {
        return if proc.is_retired() {
            MF_E_SHUTDOWN
        } else {
            MF_E_UNEXPECTED
        };
    }
    if write_checked(pdw_characteristics, combined).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn proc_start(
    this: *mut c_void,
    pguid_time_format: *const Guid,
    pvar_start_position: *const u8,
) -> HRESULT {
    proc_start_with_telemetry(this, pguid_time_format, pvar_start_position, null_mut())
}

unsafe extern "win64" fn proc_stop(this: *mut c_void) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    let expected_gen = match check_processor_alive(&proc) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let _control = match ControlGuard::acquire(&proc, expected_gen) {
        Ok(guard) => guard,
        Err(hr) => return hr,
    };
    let (topo, source_streams) = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown || rt.generation != expected_gen {
            return MF_E_SHUTDOWN;
        }
        let streams: Vec<Arc<SafeComRef>> = rt
            .streams
            .iter()
            .filter_map(|slot| {
                slot.state
                    .runtime
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .source_stream
                    .clone()
            })
            .collect();
        (rt.topology.clone(), streams)
    };
    let mut op_hr = S_OK;
    if let Some(topo) = topo {
        for src in &topo.sources {
            let hr = safe_call_hr(src.source.as_ptr(), 10, 0, 0, 0, 0); // IMFMediaSource::Stop
            if hr < 0 {
                op_hr = hr;
                break;
            }
            if let Err(dhr) = drain_transition_event(src.source.as_ptr(), ME_SOURCE_STOPPED)
            {
                op_hr = dhr;
                break;
            }
        }
        if op_hr >= 0 {
            for ms in &source_streams {
                if let Err(dhr) = drain_transition_event(ms.as_ptr(), ME_STREAM_STOPPED) {
                    op_hr = dhr;
                    break;
                }
            }
        }
    }
    drop(source_streams);
    {
        if proc.platform_retired() {
            retire_processor_internals(&proc);
            return MF_E_SHUTDOWN;
        }
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        if rt.generation != expected_gen {
            return S_OK;
        }
        if op_hr >= 0 {
            rt.phase = ProcessorPhase::Stopped;
            rt.eop_queued = false;
        }
    }
    let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_STOPPED, op_hr);
    S_OK
}

unsafe extern "win64" fn proc_pause(this: *mut c_void) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    let expected_gen = match check_processor_alive(&proc) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let _control = match ControlGuard::acquire(&proc, expected_gen) {
        Ok(guard) => guard,
        Err(hr) => return hr,
    };
    let (phase, topo, source_streams) = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown || rt.generation != expected_gen {
            return MF_E_SHUTDOWN;
        }
        let streams: Vec<Arc<SafeComRef>> = rt
            .streams
            .iter()
            .filter_map(|slot| {
                slot.state
                    .runtime
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .source_stream
                    .clone()
            })
            .collect();
        (rt.phase, rt.topology.clone(), streams)
    };
    if phase != ProcessorPhase::Started {
        drop(source_streams);
        let _ = queue_event_empty(
            &proc.event_queue,
            ME_SOURCE_PAUSED,
            MF_E_INVALID_STATE_TRANSITION,
        );
        return S_OK;
    }
    let mut op_hr = S_OK;
    if let Some(topo) = topo {
        for src in &topo.sources {
            let hr = safe_call_hr(src.source.as_ptr(), 11, 0, 0, 0, 0); // IMFMediaSource::Pause
            if hr < 0 {
                op_hr = hr;
                break;
            }
            if let Err(dhr) = drain_transition_event(src.source.as_ptr(), ME_SOURCE_PAUSED) {
                op_hr = dhr;
                break;
            }
        }
        if op_hr >= 0 {
            for ms in &source_streams {
                if let Err(dhr) = drain_transition_event(ms.as_ptr(), ME_STREAM_PAUSED) {
                    op_hr = dhr;
                    break;
                }
            }
        }
    }
    drop(source_streams);
    {
        if proc.platform_retired() {
            retire_processor_internals(&proc);
            return MF_E_SHUTDOWN;
        }
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        if rt.generation != expected_gen {
            return S_OK;
        }
        if op_hr >= 0 {
            rt.phase = ProcessorPhase::Paused;
        }
    }
    let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_PAUSED, op_hr);
    S_OK
}

unsafe extern "win64" fn proc_shutdown(this: *mut c_void) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    if proc.platform_retired() {
        retire_processor_internals(&proc);
        return MF_E_SHUTDOWN;
    }
    let (topo, qm, streams) = {
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.shutdown = true;
        rt.generation = rt.generation.wrapping_add(1);
        rt.phase = ProcessorPhase::Stopped;
        (
            rt.topology.take(),
            rt.quality_manager.take(),
            std::mem::take(&mut rt.streams),
        )
    };
    for slot in &streams {
        shutdown_stream_state(&slot.state);
    }
    let _ = safe_call_hr(proc.event_queue.as_ptr(), 9, 0, 0, 0, 0);
    drop(streams);
    drop(qm);
    drop(topo);
    S_OK
}

unsafe extern "win64" fn proc_set_topology(
    this: *mut c_void,
    p_topology: *mut c_void,
    _b_immediate: BOOL,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }

    let new_topo = if p_topology.is_null() {
        None
    } else {
        match snapshot_topology(p_topology) {
            Ok(t) => Some(t),
            Err(hr) => return hr,
        }
    };

    let (new_gen, old_topo, old_streams, qm) = {
        if proc.platform_retired() {
            drop(new_topo);
            retire_processor_internals(&proc);
            return MF_E_SHUTDOWN;
        }
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            drop(rt);
            drop(new_topo);
            return MF_E_SHUTDOWN;
        }
        rt.generation = rt.generation.wrapping_add(1);
        let gen = rt.generation;
        rt.phase = ProcessorPhase::Stopped;
        rt.eop_queued = false;
        let old_topo = std::mem::replace(&mut rt.topology, new_topo.clone());
        let old_streams = std::mem::take(&mut rt.streams);
        let qm = rt.quality_manager.clone();
        (gen, old_topo, old_streams, qm)
    };

    for slot in &old_streams {
        shutdown_stream_state(&slot.state);
    }
    drop(old_streams);
    drop(old_topo);

    if let Some(qm) = qm {
        let topo_ptr = new_topo
            .as_ref()
            .map_or(null_mut(), |t| t.topology.as_ptr());
        let _ = safe_call_hr(
            qm.as_ptr(),
            3, // IMFQualityManager::NotifyTopology
            topo_ptr as u64,
            0,
            0,
            0,
        );
        drop(qm);
    }

    // Re-verify generation and shutdown after any re-entrant NotifyTopology callback.
    if check_processor_alive(&proc).ok() != Some(new_gen) {
        drop(new_topo);
        return if proc.is_retired() {
            MF_E_SHUTDOWN
        } else {
            S_OK
        };
    }

    if let Some(topo) = new_topo {
        let _ = queue_notify_presentation_time(&proc.event_queue);
        let _ = queue_event_unk(
            &proc.event_queue,
            ME_MEDIA_PROCESSOR_TOPOLOGY_SET,
            S_OK,
            topo.topology.as_ptr(),
        );
        drop(topo);
    }
    S_OK
}

unsafe extern "win64" fn proc_force_end_topology(
    this: *mut c_void,
    p_topology: *mut c_void,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }

    let query_topo_id = if p_topology.is_null() {
        None
    } else {
        let topo_ref = match safe_call_qi(p_topology, &IID_IMFTopology) {
            Ok(t) => t,
            Err(hr) => return hr,
        };
        let mut id = 0u64;
        let id_hr = safe_call_hr(topo_ref.as_ptr(), 33, (&mut id as *mut u64) as u64, 0, 0, 0);
        drop(topo_ref);
        if id_hr >= 0 {
            Some(id)
        } else {
            return id_hr;
        }
    };

    let (old_topo, old_streams) = {
        if proc.platform_retired() {
            retire_processor_internals(&proc);
            return MF_E_SHUTDOWN;
        }
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        let matches = match rt.topology.as_ref() {
            None => false,
            Some(cur) => {
                p_topology.is_null()
                    || cur.topology.as_ptr() == p_topology
                    || query_topo_id.is_some_and(|id| id == cur.topo_id)
            }
        };
        if !matches {
            return S_OK;
        }
        rt.generation = rt.generation.wrapping_add(1);
        rt.phase = ProcessorPhase::Stopped;
        rt.eop_queued = false;
        (rt.topology.take(), std::mem::take(&mut rt.streams))
    };

    for slot in &old_streams {
        shutdown_stream_state(&slot.state);
    }
    drop(old_streams);
    drop(old_topo);
    S_OK
}

unsafe extern "win64" fn proc_set_quality_manager(
    this: *mut c_void,
    p_quality_manager: *mut c_void,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }
    let next = if p_quality_manager.is_null() {
        None
    } else {
        match safe_call_qi(p_quality_manager, &IID_IMF_QUALITY_MANAGER) {
            Ok(q) => Some(Arc::new(q)),
            Err(hr) => return hr,
        }
    };
    let old = {
        if proc.platform_retired() {
            drop(next);
            retire_processor_internals(&proc);
            return MF_E_SHUTDOWN;
        }
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            drop(rt);
            drop(next);
            return MF_E_SHUTDOWN;
        }
        std::mem::replace(&mut rt.quality_manager, next)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn proc_handle_stream_sink_format_invalidated(
    this: *mut c_void,
    p_event: *mut c_void,
    _b_flag: BOOL,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }
    if p_event.is_null() {
        return E_POINTER;
    }
    let _ev_guard = match SafeComRef::retain(p_event) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if validated_com_method(p_event, 8).is_err() {
        return E_POINTER;
    }

    // Snapshot active topology strictly before external event/topology calls
    // (retail `0x1801cf7dc..0x1801cf834`).
    let topo = {
        if proc.platform_retired() {
            retire_processor_internals(&proc);
            return MF_E_SHUTDOWN;
        }
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.topology.clone()
    };

    // Retail `0x1801cf848..0x1801cf85d`: `MFGetAttributeUINT64(pEvent, MF_EVENT_OUTPUT_NODE, -1)`
    // returns `S_OK` if the attribute is missing (`u64::MAX`) OR if no topology is active.
    let mut output_node_id = u64::MAX;
    let hr = safe_call_hr(
        p_event,
        8, // IMFAttributes::GetUINT64
        (&MF_EVENT_OUTPUT_NODE as *const Guid) as u64,
        (&mut output_node_id as *mut u64) as u64,
        0,
        0,
    );
    if hr < 0 || output_node_id == u64::MAX {
        return S_OK;
    }
    let Some(topo) = topo else {
        return S_OK;
    };

    // Retail `0x1801cf863..0x1801cfa58`: resolve output node -> FindConnectedSourceNode
    // (`0x1801cdb8c`) -> verify connected bound source (`0x18003c688`).
    let mut node_raw: *mut c_void = null_mut();
    let nhr = safe_call_hr(
        topo.topology.as_ptr(),
        40, // IMFTopology::GetNodeByID
        output_node_id,
        (&mut node_raw as *mut *mut c_void) as u64,
        0,
        0,
    );
    if nhr < 0 || node_raw.is_null() {
        if !node_raw.is_null() {
            safe_release_com(node_raw);
        }
        return if nhr < 0 { nhr } else { MF_E_NOT_FOUND };
    }
    let node = match SafeComRef::adopt(node_raw) {
        Ok(n) => n,
        Err(err) => return err,
    };
    let src_node = match find_connected_source_node(node) {
        Ok(sn) => sn,
        Err(err) => return err,
    };

    let mut src_node_id = 0u64;
    let id_hr = safe_call_hr(
        src_node.as_ptr(),
        36, // IMFTopologyNode::GetTopoNodeID
        (&mut src_node_id as *mut u64) as u64,
        0,
        0,
        0,
    );
    if id_hr < 0 || !topo.connected_source_node_ids.contains(&src_node_id) {
        drop(src_node);
        return if id_hr < 0 { id_hr } else { E_FAIL };
    }
    let has_bound_src =
        get_node_unknown_attr(src_node.as_ptr(), &MF_TOPONODE_SOURCE, &IID_IMFMediaSource)
            .is_some_and(|src| {
                topo.sources
                    .iter()
                    .any(|s| s.source.as_ptr() == src.as_ptr())
            });
    drop(src_node);
    if !has_bound_src {
        return E_FAIL;
    }
    if check_processor_alive(&proc).is_err() {
        return MF_E_SHUTDOWN;
    }
    S_OK
}

unsafe extern "win64" fn proc_start_with_telemetry(
    this: *mut c_void,
    pguid_time_format: *const Guid,
    pvar_start_position: *const u8,
    p_telemetry: *mut c_void,
) -> HRESULT {
    if pvar_start_position.is_null() {
        return E_INVALIDARG;
    }
    if !readable_bytes(pvar_start_position, 24) {
        return E_POINTER;
    }
    let mut start_pv = [0u8; 24];
    std::ptr::copy_nonoverlapping(pvar_start_position, start_pv.as_mut_ptr(), 24);
    let _telemetry_guard = if p_telemetry.is_null() {
        None
    } else {
        match SafeComRef::retain(p_telemetry) {
            Ok(g) => Some(g),
            Err(hr) => return hr,
        }
    };
    let time_format = if pguid_time_format.is_null() {
        Guid::ZERO
    } else {
        match read_guest_guid(pguid_time_format) {
            Ok(g) => g,
            Err(hr) => return hr,
        }
    };
    let vt = start_pv.as_ptr().cast::<u16>().read_unaligned();

    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    let expected_gen = match check_processor_alive(&proc) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    if time_format != Guid::ZERO {
        return MF_E_UNSUPPORTED_TIME_FORMAT;
    }
    if vt != VT_EMPTY && vt != VT_I8 {
        return MF_E_INVALIDTYPE;
    }

    let _control = match ControlGuard::acquire(&proc, expected_gen) {
        Ok(guard) => guard,
        Err(hr) => return hr,
    };
    let topo = {
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown || rt.generation != expected_gen {
            return MF_E_SHUTDOWN;
        }
        // Source Start can change the underlying stream before failing. Retain
        // stream identities for a retry, but only publish a usable binding once
        // every source and stream has confirmed the current transition.
        rt.phase = ProcessorPhase::Stopped;
        rt.topology.clone()
    };
    let Some(topo) = topo else {
        let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_STARTED, E_UNEXPECTED);
        return S_OK;
    };

    if let Err(hr) = topo.validate_routes() {
        if check_processor_alive(&proc).ok() == Some(expected_gen) {
            let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_STARTED, hr);
        }
        return S_OK;
    }
    // Start every bound media source, verify synchronous ME_SOURCE_STARTED + GetStatus,
    // preserve VT_I8 start timestamp (`0x18003c0d4`), and collect concrete stream IDs.
    let mut streams_by_source = HashMap::new();
    let mut started_time: Option<i64> = None;
    for src in &topo.sources {
        if check_processor_alive(&proc).ok() != Some(expected_gen) {
            return if proc.is_retired() { MF_E_SHUTDOWN } else { S_OK };
        }
        let shr = safe_call_hr(
            src.source.as_ptr(),
            9, // IMFMediaSource::Start
            src.pd.as_ptr() as u64,
            (&Guid::ZERO as *const Guid) as u64,
            start_pv.as_ptr() as u64,
            0,
        );
        if shr < 0 {
            if check_processor_alive(&proc).ok() == Some(expected_gen) {
                let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_STARTED, shr);
            }
            return S_OK;
        }
        let drained = match drain_source_start(src.source.as_ptr()) {
            Ok(d) => d,
            Err(dhr) => {
                if check_processor_alive(&proc).ok() == Some(expected_gen) {
                    let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_STARTED, dhr);
                }
                return S_OK;
            }
        };
        if started_time.is_none() {
            started_time = drained.started_time;
        }
        streams_by_source.insert(src.source.as_ptr() as usize, drained);
    }

    if check_processor_alive(&proc).ok() != Some(expected_gen) {
        return if proc.is_retired() {
            MF_E_SHUTDOWN
        } else {
            S_OK
        };
    }

    // Strictly resolve every output route by exact `(source_ptr, stream_id)` with
    // zero fallback to unrelated sources or first-available streams, and drain
    // stream start events to verify `GetStatus` / `ME_ERROR` before committing.
    let mut resolved_routes: Vec<(u64, Arc<SafeComRef>)> = Vec::with_capacity(topo.outputs.len());
    for route in &topo.outputs {
        let bound_ms = streams_by_source.get_mut(&route.source_ptr).and_then(|drain| {
            drain.streams.remove(&route.stream_id).map(|ms| (ms, drain.stream_transition))
        });
        let Some((ms, transition)) = bound_ms else {
            if check_processor_alive(&proc).ok() == Some(expected_gen) {
                let _ = queue_event_empty(
                    &proc.event_queue, ME_SOURCE_STARTED, MF_E_TOPO_MISSING_STREAM_DESCRIPTOR,
                );
            }
            return S_OK;
        };

        if let Err(dhr) = drain_transition_event(ms.as_ptr(), transition) {
            drop(ms);
            if check_processor_alive(&proc).ok() == Some(expected_gen) {
                let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_STARTED, dhr);
            }
            return S_OK;
        }
        resolved_routes.push((route.output_node_id, ms));
    }

    if streams_by_source.values().any(|d| !d.streams.is_empty()) {
        if check_processor_alive(&proc).ok() == Some(expected_gen) {
            let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_STARTED, MF_E_TOPO_UNSUPPORTED);
        }
        return S_OK;
    }
    if check_processor_alive(&proc).ok() != Some(expected_gen) {
        return if proc.is_retired() {
            MF_E_SHUTDOWN
        } else {
            S_OK
        };
    }

    if let Err(hr) = topo.validate_routes() {
        if check_processor_alive(&proc).ok() == Some(expected_gen) {
            let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_STARTED, hr);
        }
        return S_OK;
    }
    // Stage all allocations before replacing even one existing binding.
    let mut additions = Vec::new();
    let mut replacements = Vec::new();
    let mut stream_events: Vec<(u32, Arc<SafeComRef>)> = Vec::with_capacity(resolved_routes.len());
    for (output_node_id, bound_ms) in resolved_routes {
        let existing = {
            let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if rt.shutdown || rt.generation != expected_gen {
                return if rt.shutdown { MF_E_SHUTDOWN } else { S_OK };
            }
            rt.streams
                .iter()
                .find(|s| s.output_node_id == output_node_id)
                .map(|s| (Arc::clone(&s.handle), Arc::clone(&s.state)))
        };

        if let Some((handle, st)) = existing {
            replacements.push((st, bound_ms));
            stream_events.push((ME_UPDATED_STREAM, handle));
            continue;
        }

        let mut eq_raw: *mut c_void = null_mut();
        let ehr = MFCreateEventQueue(&mut eq_raw);
        if ehr < 0 {
            return ehr;
        }
        let Ok(eq) = SafeComRef::adopt(eq_raw) else {
            return E_UNEXPECTED;
        };
        let st = Arc::new(StreamState {
            parent: Arc::downgrade(&proc),
            topology_gen: expected_gen,
            output_node_id,
            event_queue: Arc::new(eq),
            runtime: Mutex::new(StreamRuntime {
                shutdown: false,
                ended: false,
                in_flight: false,
                source_stream: Some(bound_ms),
            }),
        });
        let raw_stream = match LIVE_STREAMS.alloc(stream_vtable(), Arc::clone(&st)) {
            Ok(p) => p,
            Err(hr) => {
                shutdown_stream_state(&st);
                return hr;
            }
        };
        let Ok(stream_ref) = SafeComRef::adopt(raw_stream) else {
            shutdown_stream_state(&st);
            return E_UNEXPECTED;
        };

        let stream_ref = Arc::new(stream_ref);
        additions.push(ActiveStreamSlot {
            output_node_id,
            handle: Arc::clone(&stream_ref),
            state: st,
        });
        stream_events.push((ME_NEW_STREAM, stream_ref));
    }

    let mut retired = Vec::with_capacity(replacements.len());
    {
        if proc.platform_retired() {
            drop(stream_events);
            retire_processor_internals(&proc);
            return MF_E_SHUTDOWN;
        }
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown || rt.generation != expected_gen {
            let is_sd = rt.shutdown;
            drop(rt);
            drop(stream_events);
            return if is_sd { MF_E_SHUTDOWN } else { S_OK };
        }
        for (st, bound_ms) in &replacements {
            let mut srt = st.runtime.lock().unwrap_or_else(|e| e.into_inner());
            srt.ended = false;
            retired.push(srt.source_stream.replace(Arc::clone(bound_ms)));
        }
        rt.streams.extend(additions);
        rt.phase = ProcessorPhase::Started;
        rt.eop_queued = false;
    }

    drop(retired);
    for (met, stream_ref) in stream_events {
        if check_processor_alive(&proc).ok() != Some(expected_gen) {
            return if proc.is_retired() { MF_E_SHUTDOWN } else { S_OK };
        }
        let hr = queue_event_unk(&proc.event_queue, met, S_OK, stream_ref.as_ptr());
        if hr < 0 {
            return hr;
        }
    }
    if check_processor_alive(&proc).ok() != Some(expected_gen) {
        return if proc.is_retired() { MF_E_SHUTDOWN } else { S_OK };
    }
    if let Some(ts) = started_time {
        queue_event_i8(&proc.event_queue, ME_SOURCE_STARTED, S_OK, ts)
    } else {
        queue_event_empty(&proc.event_queue, ME_SOURCE_STARTED, S_OK)
    }
}

fn proc_primary_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            proc_primary_qi as *const () as usize,
            proc_primary_add_ref as *const () as usize,
            proc_primary_release as *const () as usize,
            proc_get_event as *const () as usize,
            proc_begin_get_event as *const () as usize,
            proc_end_get_event as *const () as usize,
            proc_queue_event as *const () as usize,
            proc_get_characteristics as *const () as usize,
            proc_start as *const () as usize,
            proc_stop as *const () as usize,
            proc_pause as *const () as usize,
            proc_shutdown as *const () as usize,
            proc_set_topology as *const () as usize,
            proc_force_end_topology as *const () as usize,
            proc_set_quality_manager as *const () as usize,
            proc_handle_stream_sink_format_invalidated as *const () as usize,
            proc_start_with_telemetry as *const () as usize,
        ]
    })
}

// ============================================================================
// `IMFGetService` + `IMFGetMultipleServiceProviders` (5-slot vtable, slot 1)
// ============================================================================

fn self_service_target_slot(service: &Guid, iid: &Guid) -> Option<Result<usize, HRESULT>> {
    if *service == MF_RATE_CONTROL_SERVICE {
        if *iid == IID_IMF_RATE_SUPPORT {
            Some(Ok(PROC_IFACE_RATE_SUPPORT))
        } else if *iid == IID_IMF_RATE_CONTROL {
            Some(Ok(PROC_IFACE_RATE_CONTROL))
        } else if *iid == IID_IUnknown {
            Some(Ok(PROC_IFACE_PRIMARY))
        } else {
            Some(Err(E_NOINTERFACE))
        }
    } else if *service == MF_TOPONODE_ATTRIBUTE_EDITOR_SERVICE {
        if *iid == IID_IMF_TOPOLOGY_NODE_ATTRIBUTE_EDITOR {
            Some(Ok(PROC_IFACE_ATTR_EDITOR))
        } else if *iid == IID_IUnknown {
            Some(Ok(PROC_IFACE_PRIMARY))
        } else {
            Some(Err(E_NOINTERFACE))
        }
    } else {
        None
    }
}

unsafe extern "win64" fn proc_service_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_PROCESSORS.query_interface(this, PROC_IFACE_SERVICE, riid, ppv)
}

unsafe extern "win64" fn proc_service_add_ref(this: *mut c_void) -> u32 {
    LIVE_PROCESSORS.add_ref(this, PROC_IFACE_SERVICE)
}

unsafe extern "win64" fn proc_service_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_PROCESSORS.release(this, PROC_IFACE_SERVICE);
    drop(dropped);
    refs
}

unsafe extern "win64" fn proc_get_service(
    this: *mut c_void,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_object: *mut *mut c_void,
) -> HRESULT {
    // Retail `CMFMediaProcessor::GetService` (`0x180048d2a -> 0x18014a51a`) returns
    // `MF_E_UNSUPPORTED_SERVICE` on NULL `ppv_object`.
    if ppv_object.is_null() {
        return MF_E_UNSUPPORTED_SERVICE;
    }
    if !writable_guest(ppv_object) {
        return E_POINTER;
    }
    let svc = match read_guest_guid(guid_service) {
        Ok(g) => g,
        Err(hr) => {
            ppv_object.write_unaligned(null_mut());
            return hr;
        }
    };
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => {
            ppv_object.write_unaligned(null_mut());
            return hr;
        }
    };
    ppv_object.write_unaligned(null_mut());

    let Some((base, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_SERVICE) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }

    if let Some(res) = self_service_target_slot(&svc, &iid) {
        let target_slot = match res {
            Ok(slot) => slot,
            Err(hr) => return hr,
        };
        let ptr = match LIVE_PROCESSORS.add_ref_for_slot_checked(base, &proc, target_slot) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        if write_checked(ppv_object, ptr).is_err() {
            let (_, dropped) = LIVE_PROCESSORS.release(ptr, target_slot);
            drop(dropped);
            return E_POINTER;
        }
        return S_OK;
    }

    let providers: Vec<Arc<SafeComRef>> = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.topology
            .as_ref()
            .map_or_else(Vec::new, |t| t.service_providers.clone())
    };
    for p in providers {
        if let Ok(found) = safe_get_service(p.as_ptr(), &svc, &iid) {
            if check_processor_alive(&proc).is_err() {
                drop(found);
                return MF_E_SHUTDOWN;
            }
            if write_checked(ppv_object, found.as_ptr()).is_err() {
                drop(found);
                return E_POINTER;
            }
            let _ = found.into_raw();
            return S_OK;
        }
        if check_processor_alive(&proc).is_err() {
            return MF_E_SHUTDOWN;
        }
    }
    MF_E_UNSUPPORTED_SERVICE
}

unsafe extern "win64" fn proc_get_multiple_service_providers(
    this: *mut c_void,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_objects: *mut *mut c_void,
) -> HRESULT {
    let (svc, iid) = match validate_service_args(guid_service, riid, ppv_objects) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !writable_guest(ppv_objects) {
        return E_POINTER;
    }
    if clear_out_checked(ppv_objects).is_err() {
        return E_POINTER;
    }

    let Some((base, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_SERVICE) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = check_processor_alive(&proc) {
        return hr;
    }

    if let Some(res) = self_service_target_slot(&svc, &iid) {
        let target_slot = match res {
            Ok(slot) => slot,
            Err(hr) => return hr,
        };
        let iface_ptr = match LIVE_PROCESSORS.add_ref_for_slot_checked(base, &proc, target_slot) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let iface_guard = match SafeComRef::adopt(iface_ptr) {
            Ok(g) => g,
            Err(hr) => {
                let (_, dropped) = LIVE_PROCESSORS.release(iface_ptr, target_slot);
                drop(dropped);
                return hr;
            }
        };
        let mut coll_raw: *mut c_void = null_mut();
        let chr = create_collection(&mut coll_raw);
        if chr < 0 {
            drop(iface_guard);
            return chr;
        }
        let Ok(coll) = SafeComRef::adopt(coll_raw) else {
            drop(iface_guard);
            return E_UNEXPECTED;
        };
        let ahr = safe_call_hr(
            coll.as_ptr(),
            5, // IMFCollection::AddElement
            iface_guard.as_ptr() as u64,
            0,
            0,
            0,
        );
        drop(iface_guard);
        if ahr < 0 {
            drop(coll);
            return ahr;
        }
        if write_checked(ppv_objects, coll.as_ptr()).is_err() {
            drop(coll);
            return E_POINTER;
        }
        let _ = coll.into_raw();
        return S_OK;
    }

    let providers: Vec<Arc<SafeComRef>> = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.topology
            .as_ref()
            .map_or_else(Vec::new, |t| t.service_providers.clone())
    };
    let raw_ptrs: Vec<*mut c_void> = providers.iter().map(|p| p.as_ptr()).collect();
    let mut local_coll: *mut c_void = null_mut();
    let hr = collect_service_providers(&raw_ptrs, &svc, &iid, &mut local_coll);
    drop(providers);
    if check_processor_alive(&proc).is_err() {
        if !local_coll.is_null() {
            safe_release_com(local_coll);
        }
        let _ = clear_out_checked(ppv_objects);
        return MF_E_SHUTDOWN;
    }
    if hr < 0 {
        if !local_coll.is_null() {
            safe_release_com(local_coll);
        }
        return hr;
    }
    if write_checked(ppv_objects, local_coll).is_err() {
        safe_release_com(local_coll);
        return E_POINTER;
    }
    S_OK
}

fn proc_service_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            proc_service_qi as *const () as usize,
            proc_service_add_ref as *const () as usize,
            proc_service_release as *const () as usize,
            proc_get_service as *const () as usize,
            proc_get_multiple_service_providers as *const () as usize,
        ]
    })
}

// ============================================================================
// `IMFRateSupport` (6-slot vtable, slot 2; mixed int+f32 via `win64_bridge!`)
// ============================================================================

unsafe extern "win64" fn proc_rate_sup_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_PROCESSORS.query_interface(this, PROC_IFACE_RATE_SUPPORT, riid, ppv)
}

unsafe extern "win64" fn proc_rate_sup_add_ref(this: *mut c_void) -> u32 {
    LIVE_PROCESSORS.add_ref(this, PROC_IFACE_RATE_SUPPORT)
}

unsafe extern "win64" fn proc_rate_sup_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_PROCESSORS.release(this, PROC_IFACE_RATE_SUPPORT);
    drop(dropped);
    refs
}

unsafe fn query_rate_bound(
    this: *mut c_void,
    direction: u32,
    thin: BOOL,
    pfl_rate: *mut f32,
    fastest: bool,
) -> HRESULT {
    // Retail `0x18017e10a` returns `E_INVALIDARG` on NULL `pfl_rate`.
    if pfl_rate.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(pfl_rate) {
        return E_POINTER;
    }
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_RATE_SUPPORT) else {
        return E_INVALIDARG;
    };
    let expected_gen = match check_processor_alive(&proc) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if direction != MFRATE_FORWARD && direction != MFRATE_REVERSE {
        return E_INVALIDARG;
    }
    let topo = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.topology.clone()
    };
    // Retail `0x180045d28` returns `E_POINTER` when no topology is set.
    let Some(topo) = topo else {
        return E_POINTER;
    };

    let slot = if fastest { 4 } else { 3 };
    let mut best: Option<f32> = None;
    for src in &topo.sources {
        let Ok(rs) = safe_get_service(
            src.source.as_ptr(),
            &MF_RATE_CONTROL_SERVICE,
            &IID_IMF_RATE_SUPPORT,
        ) else {
            if direction == MFRATE_REVERSE {
                return MF_E_REVERSE_UNSUPPORTED;
            }
            let fallback = if fastest { 1.0f32 } else { 0.0f32 };
            best = Some(match best {
                None => fallback,
                Some(cur) => {
                    if fastest {
                        cur.min(fallback)
                    } else {
                        cur.max(fallback)
                    }
                }
            });
            continue;
        };
        let mut r = 0.0f32;
        let hr = safe_call_hr(
            rs.as_ptr(),
            slot,
            direction as u64,
            thin as u32 as u64,
            (&mut r as *mut f32) as u64,
            0,
        );
        drop(rs);
        if hr < 0 {
            return hr;
        }
        best = Some(match best {
            None => r,
            Some(cur) => {
                if direction == MFRATE_FORWARD {
                    if fastest {
                        cur.min(r)
                    } else {
                        cur.max(r)
                    }
                } else if fastest {
                    cur.max(r)
                } else {
                    cur.min(r)
                }
            }
        });
    }

    if check_processor_alive(&proc).ok() != Some(expected_gen) {
        return if proc.is_retired() {
            MF_E_SHUTDOWN
        } else {
            E_POINTER
        };
    }

    let result = match best {
        Some(v) => v,
        None => {
            if direction == MFRATE_REVERSE {
                return MF_E_REVERSE_UNSUPPORTED;
            }
            if fastest {
                1.0f32
            } else {
                0.0f32
            }
        }
    };
    if write_checked(pfl_rate, result).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn proc_rate_get_slowest(
    this: *mut c_void,
    direction: u32,
    thin: BOOL,
    pfl_rate: *mut f32,
) -> HRESULT {
    query_rate_bound(this, direction, thin, pfl_rate, false)
}

unsafe extern "win64" fn proc_rate_get_fastest(
    this: *mut c_void,
    direction: u32,
    thin: BOOL,
    pfl_rate: *mut f32,
) -> HRESULT {
    query_rate_bound(this, direction, thin, pfl_rate, true)
}

unsafe extern "win64" fn proc_rate_is_supported(
    this: *mut c_void,
    thin: BOOL,
    fl_rate: f32,
    pfl_nearest: *mut f32,
) -> HRESULT {
    if !pfl_nearest.is_null() && !writable_guest(pfl_nearest) {
        return E_POINTER;
    }
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_RATE_SUPPORT) else {
        return E_INVALIDARG;
    };
    let expected_gen = match check_processor_alive(&proc) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    // Retail `0x1801dcf3c`: initialize optional `*pflNearestSupportedRate = 1.0f`.
    if !pfl_nearest.is_null() && write_checked(pfl_nearest, 1.0f32).is_err() {
        return E_POINTER;
    }
    if !fl_rate.is_finite() {
        return MF_E_UNSUPPORTED_RATE;
    }
    // Retail `0x1801dcf42`: 1.0 and 0.0 succeed immediately even without a topology.
    if fl_rate == 1.0f32 || fl_rate == 0.0f32 {
        return S_OK;
    }

    let topo = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.topology.clone()
    };
    // Retail `0x1801dcf9c`: returns `MF_E_INVALIDREQUEST` (`0xC00D36B2`) without topology.
    let Some(topo) = topo else {
        return MF_E_INVALIDREQUEST;
    };
    if topo.sources.is_empty() {
        return if fl_rate < 0.0 {
            MF_E_REVERSE_UNSUPPORTED
        } else {
            MF_E_UNSUPPORTED_RATE
        };
    }

    let mut nearest_val = 1.0f32;
    let mut final_hr = S_OK;
    for src in &topo.sources {
        let Ok(rs) = safe_get_service(
            src.source.as_ptr(),
            &MF_RATE_CONTROL_SERVICE,
            &IID_IMF_RATE_SUPPORT,
        ) else {
            final_hr = if fl_rate < 0.0 {
                MF_E_REVERSE_UNSUPPORTED
            } else {
                MF_E_UNSUPPORTED_RATE
            };
            nearest_val = if fl_rate < 0.0 { 0.0 } else { 1.0 };
            break;
        };
        let mut src_nearest = 1.0f32;
        let hr = safe_call_is_rate_supported(rs.as_ptr(), thin, fl_rate, &mut src_nearest);
        drop(rs);
        if hr < 0 {
            final_hr = hr;
            nearest_val = src_nearest;
            break;
        }
        nearest_val = src_nearest;
    }

    if check_processor_alive(&proc).ok() != Some(expected_gen) {
        return if proc.is_retired() {
            MF_E_SHUTDOWN
        } else {
            MF_E_INVALIDREQUEST
        };
    }
    if !pfl_nearest.is_null() && write_checked(pfl_nearest, nearest_val).is_err() {
        return E_POINTER;
    }
    final_hr
}
crate::win64_bridge!(fn proc_rate_is_supported(*mut c_void, BOOL, f32, *mut f32) -> HRESULT);

fn proc_rate_support_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            proc_rate_sup_qi as *const () as usize,
            proc_rate_sup_add_ref as *const () as usize,
            proc_rate_sup_release as *const () as usize,
            proc_rate_get_slowest as *const () as usize,
            proc_rate_get_fastest as *const () as usize,
            crate::bridge_entry!(proc_rate_is_supported) as usize,
        ]
    })
}

// ============================================================================
// `IMFRateControl` (5-slot vtable, slot 3; `SetRate` via `win64_bridge!`)
// ============================================================================

unsafe extern "win64" fn proc_rate_ctl_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_PROCESSORS.query_interface(this, PROC_IFACE_RATE_CONTROL, riid, ppv)
}

unsafe extern "win64" fn proc_rate_ctl_add_ref(this: *mut c_void) -> u32 {
    LIVE_PROCESSORS.add_ref(this, PROC_IFACE_RATE_CONTROL)
}

unsafe extern "win64" fn proc_rate_ctl_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_PROCESSORS.release(this, PROC_IFACE_RATE_CONTROL);
    drop(dropped);
    refs
}

unsafe extern "win64" fn proc_rate_set_rate(
    this: *mut c_void,
    thin: BOOL,
    fl_rate: f32,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_RATE_CONTROL) else {
        return E_INVALIDARG;
    };
    let expected_gen = match check_processor_alive(&proc) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let topo = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.topology.clone()
    };
    // Retail `0x1801d06b2`: no topology queues `MESourceRateChanged` with `E_UNEXPECTED`.
    let Some(topo) = topo else {
        let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_RATE_CHANGED, E_UNEXPECTED);
        return S_OK;
    };

    if !fl_rate.is_finite() {
        let _ = queue_event_empty(
            &proc.event_queue,
            ME_SOURCE_RATE_CHANGED,
            MF_E_UNSUPPORTED_RATE,
        );
        return S_OK;
    }

    // Validate against bound sources (when non-default rate) and propagate to `IMFRateControl`.
    let mut op_hr = S_OK;
    if fl_rate != 1.0f32 && fl_rate != 0.0f32 {
        for src in &topo.sources {
            if let Ok(rs) = safe_get_service(
                src.source.as_ptr(),
                &MF_RATE_CONTROL_SERVICE,
                &IID_IMF_RATE_SUPPORT,
            ) {
                let hr = safe_call_is_rate_supported(rs.as_ptr(), thin, fl_rate, null_mut());
                drop(rs);
                if hr < 0 {
                    op_hr = hr;
                    break;
                }
            } else {
                op_hr = if fl_rate < 0.0 {
                    MF_E_REVERSE_UNSUPPORTED
                } else {
                    MF_E_UNSUPPORTED_RATE
                };
                break;
            }
        }
    }
    if op_hr >= 0 {
        for src in &topo.sources {
            if let Ok(rc) = safe_get_service(
                src.source.as_ptr(),
                &MF_RATE_CONTROL_SERVICE,
                &IID_IMF_RATE_CONTROL,
            ) {
                let hr = safe_call_set_rate(rc.as_ptr(), thin, fl_rate);
                drop(rc);
                if hr < 0 {
                    op_hr = hr;
                    break;
                }
            }
        }
    }

    {
        if proc.platform_retired() {
            retire_processor_internals(&proc);
            return MF_E_SHUTDOWN;
        }
        let mut rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        if rt.generation != expected_gen {
            return S_OK;
        }
        if op_hr >= 0 {
            rt.rate = fl_rate;
            rt.thinned = thin != 0;
        }
    }

    if op_hr >= 0 {
        let _ = queue_event_f32(&proc.event_queue, ME_SOURCE_RATE_CHANGED, S_OK, fl_rate);
    } else {
        let _ = queue_event_empty(&proc.event_queue, ME_SOURCE_RATE_CHANGED, op_hr);
    }
    S_OK
}
crate::win64_bridge!(fn proc_rate_set_rate(*mut c_void, BOOL, f32) -> HRESULT);

unsafe extern "win64" fn proc_rate_get_rate(
    this: *mut c_void,
    pf_thin: *mut BOOL,
    pfl_rate: *mut f32,
) -> HRESULT {
    if !writable_guest(pfl_rate) {
        return E_POINTER;
    }
    if !pf_thin.is_null() && !writable_guest(pf_thin) {
        return E_POINTER;
    }
    if !pf_thin.is_null()
        && spans_overlap(
            pf_thin as usize,
            size_of::<BOOL>(),
            pfl_rate as usize,
            size_of::<f32>(),
        )
    {
        return E_INVALIDARG;
    }
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_RATE_CONTROL) else {
        return E_INVALIDARG;
    };
    let (rate, thinned) = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        (rt.rate, rt.thinned)
    };
    pfl_rate.write_unaligned(rate);
    if !pf_thin.is_null() {
        pf_thin.write_unaligned(if thinned { TRUE } else { FALSE });
    }
    S_OK
}

fn proc_rate_control_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            proc_rate_ctl_qi as *const () as usize,
            proc_rate_ctl_add_ref as *const () as usize,
            proc_rate_ctl_release as *const () as usize,
            crate::bridge_entry!(proc_rate_set_rate) as usize,
            proc_rate_get_rate as *const () as usize,
        ]
    })
}

// ============================================================================
// `IMFTopologyNodeAttributeEditor` (4-slot vtable, slot 4)
// ============================================================================

unsafe extern "win64" fn proc_attr_ed_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_PROCESSORS.query_interface(this, PROC_IFACE_ATTR_EDITOR, riid, ppv)
}

unsafe extern "win64" fn proc_attr_ed_add_ref(this: *mut c_void) -> u32 {
    LIVE_PROCESSORS.add_ref(this, PROC_IFACE_ATTR_EDITOR)
}

unsafe extern "win64" fn proc_attr_ed_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_PROCESSORS.release(this, PROC_IFACE_ATTR_EDITOR);
    drop(dropped);
    refs
}

unsafe extern "win64" fn proc_update_node_attributes(
    this: *mut c_void,
    topo_id: u64,
    c_updates: u32,
    p_updates: *const MfTopoNodeAttributeUpdate,
) -> HRESULT {
    let Some((_, proc)) = LIVE_PROCESSORS.pin(this, PROC_IFACE_ATTR_EDITOR) else {
        return E_INVALIDARG;
    };
    let expected_gen = match check_processor_alive(&proc) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let count = c_updates as usize;
    if count > MAX_ATTR_UPDATES {
        return E_INVALIDARG;
    }
    let byte_len = count.saturating_mul(size_of::<MfTopoNodeAttributeUpdate>());
    if count > 0 && !readable_bytes(p_updates.cast::<u8>(), byte_len) {
        return E_POINTER;
    }

    // Snapshot all updates before unlocking / invoking external topology COM methods.
    let mut updates = Vec::with_capacity(count);
    for i in 0..count {
        updates.push(p_updates.add(i).read_unaligned());
    }

    let topo = {
        let rt = proc.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.topology.clone()
    };
    // Retail `0x1801d195c`: returns `MF_E_INVALIDREQUEST` (`0xC00D36B2`) with no topology.
    let Some(topo) = topo else {
        return MF_E_INVALIDREQUEST;
    };

    let mut active_id = 0u64;
    let id_hr = safe_call_hr(
        topo.topology.as_ptr(),
        33, // IMFTopology::GetTopologyID
        (&mut active_id as *mut u64) as u64,
        0,
        0,
        0,
    );
    if id_hr < 0 {
        return id_hr;
    }
    // Retail `0x1801d1a7c`: mismatched TopoId returns `E_INVALIDARG`.
    if active_id != topo_id {
        return E_INVALIDARG;
    }

    for upd in updates {
        if check_processor_alive(&proc).ok() != Some(expected_gen) {
            return if proc.is_retired() {
                MF_E_SHUTDOWN
            } else {
                MF_E_INVALIDREQUEST
            };
        }
        // Retail `0x1801d6d0e..0x1801d6e5e`: applies `MF_TOPONODE_MEDIASTOP`
        // (`MF_ATTRIBUTE_UINT64 = 21`) ONLY to connected source stream nodes
        // (`0x18003c688`), skipping output/unconnected nodes and other attributes.
        if upd.guid_attribute_key != MF_TOPONODE_MEDIASTOP || upd.attr_type != MF_ATTRIBUTE_UINT64 {
            continue;
        }
        if !topo.connected_source_node_ids.contains(&upd.node_id) {
            continue;
        }
        let mut node_raw: *mut c_void = null_mut();
        let ghr = safe_call_hr(
            topo.topology.as_ptr(),
            40, // IMFTopology::GetNodeByID
            upd.node_id,
            (&mut node_raw as *mut *mut c_void) as u64,
            0,
            0,
        );
        if ghr < 0 || node_raw.is_null() {
            if !node_raw.is_null() {
                safe_release_com(node_raw);
            }
            continue;
        }
        let Ok(node) = SafeComRef::adopt(node_raw) else {
            continue;
        };
        let mut node_type = u32::MAX;
        if safe_call_hr(
            node.as_ptr(),
            35, // IMFTopologyNode::GetNodeType
            (&mut node_type as *mut u32) as u64,
            0,
            0,
            0,
        ) < 0
            || node_type != MF_TOPOLOGY_SOURCESTREAM_NODE
        {
            drop(node);
            continue;
        }
        // Confirm the source stream node is still connected downstream.
        let mut down_raw: *mut c_void = null_mut();
        let mut down_in_idx = 0u32;
        let ohr = safe_call_hr(
            node.as_ptr(),
            43, // IMFTopologyNode::GetOutput
            0,
            (&mut down_raw as *mut *mut c_void) as u64,
            (&mut down_in_idx as *mut u32) as u64,
            0,
        );
        if !down_raw.is_null() {
            safe_release_com(down_raw);
        }
        if ohr < 0 || down_raw.is_null() {
            drop(node);
            continue;
        }
        let shr = safe_call_hr(
            node.as_ptr(),
            22, // IMFAttributes::SetUINT64
            (&MF_TOPONODE_MEDIASTOP as *const Guid) as u64,
            upd.value_u64,
            0,
            0,
        );
        drop(node);
        if shr < 0 {
            return shr;
        }
    }
    S_OK
}

fn proc_attr_editor_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            proc_attr_ed_qi as *const () as usize,
            proc_attr_ed_add_ref as *const () as usize,
            proc_attr_ed_release as *const () as usize,
            proc_update_node_attributes as *const () as usize,
        ]
    })
}

// ============================================================================
// `CMFMediaProcessorStream` (`IMFMediaProcessorStream`, 9-slot vtable)
// ============================================================================

unsafe extern "win64" fn stream_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    LIVE_STREAMS.query_interface(
        this,
        riid,
        ppv,
        &[IID_IMFMediaEventGenerator, IID_IMF_MEDIA_PROCESSOR_STREAM],
        writable_guest,
    )
}

unsafe extern "win64" fn stream_add_ref(this: *mut c_void) -> u32 {
    LIVE_STREAMS.add_ref(this)
}

unsafe extern "win64" fn stream_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_STREAMS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn stream_get_event(
    this: *mut c_void,
    dw_flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_event) {
        return E_POINTER;
    }
    pp_event.write_unaligned(null_mut());
    let Some(stream) = LIVE_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if stream_alive(&stream).is_none() {
        shutdown_stream_state(&stream);
        return MF_E_SHUTDOWN;
    }
    let queue = Arc::clone(&stream.event_queue);
    let mut ev: *mut c_void = null_mut();
    let hr = safe_call_hr(
        queue.as_ptr(),
        3,
        dw_flags as u64,
        (&mut ev as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr < 0 {
        if !ev.is_null() {
            safe_release_com(ev);
        }
        return hr;
    }
    if write_checked(pp_event, ev).is_err() {
        safe_release_com(ev);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn stream_begin_get_event(
    this: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(stream) = LIVE_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    // Retail `0x180027879 -> 0x1800279b4`: null pCallback returns E_INVALIDARG before shutdown.
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    if validate_com_slots(p_callback, 0..=4).is_err() {
        return E_POINTER;
    }
    if !punk_state.is_null() && validate_com_slots(punk_state, 0..=2).is_err() {
        return E_POINTER;
    }
    if stream_alive(&stream).is_none() {
        shutdown_stream_state(&stream);
        return MF_E_SHUTDOWN;
    }
    let queue = Arc::clone(&stream.event_queue);
    safe_call_hr(
        queue.as_ptr(),
        4,
        p_callback as u64,
        punk_state as u64,
        0,
        0,
    )
}

unsafe extern "win64" fn stream_end_get_event(
    this: *mut c_void,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    let Some(stream) = LIVE_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    // Retail `0x180046cff..0x180046d0b`: null pResult or ppEvent returns E_INVALIDARG before shutdown.
    if p_result.is_null() || pp_event.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(pp_event) {
        return E_POINTER;
    }
    pp_event.write_unaligned(null_mut());
    if validate_com_slots(p_result, 0..=7).is_err() {
        return E_POINTER;
    }
    if stream_alive(&stream).is_none() {
        shutdown_stream_state(&stream);
        return MF_E_SHUTDOWN;
    }
    let queue = Arc::clone(&stream.event_queue);
    let mut ev: *mut c_void = null_mut();
    let hr = safe_call_hr(
        queue.as_ptr(),
        5,
        p_result as u64,
        (&mut ev as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr < 0 {
        if !ev.is_null() {
            safe_release_com(ev);
        }
        return hr;
    }
    if write_checked(pp_event, ev).is_err() {
        safe_release_com(ev);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn stream_queue_event(
    this: *mut c_void,
    met: u32,
    guid_extended_type: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
) -> HRESULT {
    let Some(stream) = LIVE_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if stream_alive(&stream).is_none() {
        shutdown_stream_state(&stream);
        return MF_E_SHUTDOWN;
    }
    let ext = match read_guest_guid(guid_extended_type) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let mut local_pv = [0u8; 24];
    let pv_ptr = if pv_value.is_null() {
        std::ptr::null()
    } else {
        if !readable_bytes(pv_value, 24) {
            return E_POINTER;
        }
        std::ptr::copy_nonoverlapping(pv_value, local_pv.as_mut_ptr(), 24);
        local_pv.as_ptr()
    };
    let queue = Arc::clone(&stream.event_queue);
    safe_call_hr(
        queue.as_ptr(),
        7,
        met as u64,
        (&ext as *const Guid) as u64,
        hr_status as u32 as u64,
        pv_ptr as u64,
    )
}

unsafe extern "win64" fn stream_get_node_id(this: *mut c_void, p_node_id: *mut u64) -> HRESULT {
    let Some(stream) = LIVE_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    // Retail `0x180194773`: checks shutdown BEFORE null `pNodeId` and returns `E_FAIL`.
    if stream_alive(&stream).is_none() {
        shutdown_stream_state(&stream);
        return E_FAIL;
    }
    // Retail `0x1801947f8`: NULL/unwritable `pNodeId` returns `E_POINTER`.
    if write_checked(p_node_id, stream.output_node_id).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn stream_request_sample(this: *mut c_void, p_token: *mut c_void) -> HRESULT {
    let Some(stream) = LIVE_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(parent) = stream_alive(&stream) else {
        shutdown_stream_state(&stream);
        return MF_E_SHUTDOWN;
    };
    let token_guard = if p_token.is_null() {
        None
    } else {
        match SafeComRef::retain(p_token) {
            Ok(g) => Some(g),
            Err(hr) => return hr,
        }
    };

    // Retail `CMFMediaProcessor::ProcessSample` (`0x180026b4d..0x18012980e`):
    // lock parent -> stream in strict order, reject shutdown (`MF_E_SHUTDOWN`),
    // stopped/paused/EOS (`0xC00D36F2`), missing topology (`E_UNEXPECTED`), and
    // concurrent in-flight requests (`0xC00D36F2`) before releasing locks.
    let source_stream = {
        if parent.platform_retired() {
            drop(token_guard);
            retire_processor_internals(&parent);
            return MF_E_SHUTDOWN;
        }
        let prt = parent.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if prt.shutdown || prt.generation != stream.topology_gen {
            drop(prt);
            drop(token_guard);
            shutdown_stream_state(&stream);
            return MF_E_SHUTDOWN;
        }
        if prt.transitioning || prt.phase != ProcessorPhase::Started || prt.eop_queued {
            drop(prt);
            drop(token_guard);
            return MF_E_MEDIAPROC_NOT_ACCEPTING;
        }
        if prt.topology.is_none() {
            drop(prt);
            drop(token_guard);
            return E_UNEXPECTED;
        }
        let mut srt = stream.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if srt.shutdown {
            drop(srt);
            drop(prt);
            drop(token_guard);
            return MF_E_SHUTDOWN;
        }
        if srt.ended || srt.in_flight {
            drop(srt);
            drop(prt);
            drop(token_guard);
            return MF_E_MEDIAPROC_NOT_ACCEPTING;
        }
        let Some(ms) = srt.source_stream.clone() else {
            drop(srt);
            drop(prt);
            drop(token_guard);
            return E_UNEXPECTED;
        };
        srt.in_flight = true;
        ms
    };
    let _in_flight = StreamInFlightGuard { stream: &stream };

    let rhr = safe_call_hr(
        source_stream.as_ptr(),
        9, // IMFMediaStream::RequestSample
        token_guard.as_ref().map_or(0, |t| t.as_ptr() as u64),
        0,
        0,
        0,
    );
    drop(token_guard);
    if rhr < 0 {
        if rhr == super::MF_E_END_OF_STREAM {
            return mark_stream_ended(&parent, &stream);
        }
        return rhr;
    }

    let mut no_more_events = false;
    for _ in 0..MAX_DRAIN_EVENTS {
        if stream_alive(&stream).is_none() {
            return MF_E_SHUTDOWN;
        }
        {
            let prt = parent.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if prt.shutdown || prt.generation != stream.topology_gen {
                return MF_E_SHUTDOWN;
            }
            if prt.phase != ProcessorPhase::Started || prt.eop_queued {
                return MF_E_MEDIAPROC_NOT_ACCEPTING;
            }
        }

        let mut ev_raw: *mut c_void = null_mut();
        let ghr = safe_call_hr(
            source_stream.as_ptr(),
            3, // IMFMediaEventGenerator::GetEvent
            MF_EVENT_FLAG_NO_WAIT as u64,
            (&mut ev_raw as *mut *mut c_void) as u64,
            0,
            0,
        );
        if ghr == MF_E_NO_EVENTS_AVAILABLE {
            no_more_events = true;
            break;
        }
        if ghr < 0 {
            if !ev_raw.is_null() {
                safe_release_com(ev_raw);
            }
            return ghr;
        }
        if ev_raw.is_null() {
            return E_UNEXPECTED;
        }
        let ev = match SafeComRef::adopt(ev_raw) {
            Ok(e) => e,
            Err(hr) => return hr,
        };

        let mut met = 0u32;
        let mhr = safe_call_hr(ev.as_ptr(), 33, (&mut met as *mut u32) as u64, 0, 0, 0);
        if mhr < 0 {
            return mhr;
        }
        let mut ev_status = S_OK;
        let shr = safe_call_hr(
            ev.as_ptr(),
            35, // IMFMediaEvent::GetStatus
            (&mut ev_status as *mut HRESULT) as u64,
            0,
            0,
            0,
        );
        if shr < 0 {
            return shr;
        }
        if met == ME_ERROR || ev_status < 0 {
            return if ev_status < 0 { ev_status } else { E_FAIL };
        }

        if met == ME_MEDIA_SAMPLE {
            let mut pv = [0u8; 24];
            let vhr = safe_call_hr(ev.as_ptr(), 36, pv.as_mut_ptr() as u64, 0, 0, 0);
            if vhr < 0 {
                return vhr;
            }
            let vt = pv.as_ptr().cast::<u16>().read_unaligned();
            let unk = pv.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
            let sample_res = if vt == VT_UNKNOWN && !unk.is_null() {
                safe_call_qi(unk, &IID_IMFSample)
            } else {
                Err(MF_E_UNEXPECTED)
            };
            let _ = PropVariantClear(pv.as_mut_ptr());
            let Ok(out_sample) = sample_res else {
                return MF_E_UNEXPECTED;
            };

            // Re-verify generation, liveness, and Started phase after callbacks.
            {
                if parent.platform_retired() {
                    drop(out_sample);
                    retire_processor_internals(&parent);
                    return MF_E_SHUTDOWN;
                }
                let prt = parent.runtime.lock().unwrap_or_else(|e| e.into_inner());
                if prt.shutdown || prt.generation != stream.topology_gen {
                    drop(prt);
                    drop(out_sample);
                    return MF_E_SHUTDOWN;
                }
                if prt.phase != ProcessorPhase::Started || prt.eop_queued {
                    drop(prt);
                    drop(out_sample);
                    return MF_E_MEDIAPROC_NOT_ACCEPTING;
                }
                let srt = stream.runtime.lock().unwrap_or_else(|e| e.into_inner());
                if srt.shutdown {
                    drop(srt);
                    drop(prt);
                    drop(out_sample);
                    return MF_E_SHUTDOWN;
                }
                if srt.ended {
                    drop(srt);
                    drop(prt);
                    drop(out_sample);
                    return MF_E_MEDIAPROC_NOT_ACCEPTING;
                }
            }
            let qhr = queue_event_unk(
                &stream.event_queue,
                ME_MEDIA_SAMPLE,
                S_OK,
                out_sample.as_ptr(),
            );
            drop(out_sample);
            return qhr;
        } else if met == ME_END_OF_STREAM {
            return mark_stream_ended(&parent, &stream);
        } else {
            return MF_E_UNEXPECTED;
        }
    }

    // Never report undelivered success when no sample or EOS arrived synchronously.
    if no_more_events {
        MF_E_NO_EVENTS_AVAILABLE
    } else {
        MF_E_UNEXPECTED
    }
}

unsafe fn mark_stream_ended(parent: &ProcessorState, stream: &StreamState) -> HRESULT {
    let should_queue_eop = {
        if parent.platform_retired() {
            retire_processor_internals(parent);
            return MF_E_SHUTDOWN;
        }
        let mut prt = parent.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if prt.shutdown || prt.generation != stream.topology_gen {
            return MF_E_SHUTDOWN;
        }
        {
            let mut srt = stream.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if srt.shutdown {
                return MF_E_SHUTDOWN;
            }
            if srt.ended {
                return MF_E_MEDIAPROC_NOT_ACCEPTING;
            }
            srt.ended = true;
        }
        let all_ended = !prt.streams.is_empty()
            && prt.streams.iter().all(|slot| {
                slot.state
                    .runtime
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ended
            });
        if all_ended && !prt.eop_queued {
            prt.eop_queued = true;
            true
        } else {
            false
        }
    };

    let eos_hr = queue_event_empty(&stream.event_queue, ME_END_OF_STREAM, S_OK);
    if eos_hr < 0 {
        return eos_hr;
    }
    if should_queue_eop {
        let _ = queue_event_empty(&parent.event_queue, ME_END_OF_PRESENTATION, S_OK);
    }
    S_OK
}

fn stream_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            stream_qi as *const () as usize,
            stream_add_ref as *const () as usize,
            stream_release as *const () as usize,
            stream_get_event as *const () as usize,
            stream_begin_get_event as *const () as usize,
            stream_end_get_event as *const () as usize,
            stream_queue_event as *const () as usize,
            stream_get_node_id as *const () as usize,
            stream_request_sample as *const () as usize,
        ]
    })
}

// ============================================================================
// Exported Win64 Factory: `MFCreateMediaProcessor`
// ============================================================================

/// `HRESULT WINAPI MFCreateMediaProcessor(IMFMediaProcessor **ppMediaProcessor)`
///
/// Exported by `mf.dll` (ord `#44`, forwarded to `MFCORE.MFCreateMediaProcessor`,
/// ord `#25`).
pub unsafe extern "win64" fn MFCreateMediaProcessor(
    pp_media_processor: *mut *mut c_void,
) -> HRESULT {
    // Retail `mfcore.dll` `0x180049ad6 -> 0x18014a9b2`: NULL out pointer -> `E_INVALIDARG`.
    if pp_media_processor.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(pp_media_processor) {
        return E_POINTER;
    }
    pp_media_processor.write_unaligned(null_mut());

    let mut eq_raw: *mut c_void = null_mut();
    let hr = MFCreateEventQueue(&mut eq_raw);
    if hr < 0 {
        return hr;
    }
    let Ok(eq) = SafeComRef::adopt(eq_raw) else {
        return E_UNEXPECTED;
    };

    let state = Arc::new(ProcessorState {
        platform_gen: active_generation(),
        event_queue: Arc::new(eq),
        runtime: Mutex::new(ProcessorRuntime {
            shutdown: false,
            generation: 1,
            transitioning: false,
            phase: ProcessorPhase::Stopped,
            rate: 1.0f32,
            thinned: false,
            topology: None,
            quality_manager: None,
            streams: Vec::new(),
            eop_queued: false,
        }),
    });

    let raw_proc = match LIVE_PROCESSORS.0.alloc_interfaces(
        [
            proc_primary_vtable(),
            proc_service_vtable(),
            proc_rate_support_vtable(),
            proc_rate_control_vtable(),
            proc_attr_editor_vtable(),
        ],
        state,
    ) {
        Ok(p) => p,
        Err(err) => return err,
    };
    if write_checked(pp_media_processor, raw_proc).is_err() {
        let (_, dropped) = LIVE_PROCESSORS.release(raw_proc, PROC_IFACE_PRIMARY);
        drop(dropped);
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// Unit Tests (must remain strictly at the bottom for win32-rt/build.rs)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::mf::{
        MFCreateLPCMByteStreamPlugin, MFCreateStandardQualityManager, MFCreateTopology,
        MFCreateTopologyNode, MFGetMultipleServiceProviders, MFGetService, MF_TOPOLOGY_TEE_NODE,
        MF_TOPOLOGY_TRANSFORM_NODE,
    };
    use crate::misc::mferror::MF_E_ATTRIBUTENOTFOUND;
    use crate::misc::mfplat::{
        MFCreateMFByteStreamOnStream, MFCreateMediaType, MFCreatePresentationDescriptor,
        MFCreateStreamDescriptor, MFShutdown, MFStartup,
    };
    use crate::misc::ole32::CreateStreamOnHGlobal;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    const MF_VERSION: u32 = 0x0002_0070;
    const MF_RESOLUTION_MEDIASOURCE: u32 = 1;
    const MF_BYTESTREAM_CONTENT_TYPE: Guid = guid("fc358289-3cb6-460c-a424-b6681260375a");

    unsafe fn next_event(
        gen: *mut c_void,
    ) -> Result<(u32, HRESULT, [u8; 24], SafeComRef), HRESULT> {
        let mut ev_raw: *mut c_void = null_mut();
        let hr = safe_call_hr(
            gen,
            3,
            MF_EVENT_FLAG_NO_WAIT as u64,
            (&mut ev_raw as *mut *mut c_void) as u64,
            0,
            0,
        );
        if hr < 0 {
            return Err(hr);
        }
        let ev = SafeComRef::adopt(ev_raw)?;
        let mut met = 0u32;
        let mut status = 0i32;
        let mut pv = [0u8; 24];
        assert_eq!(
            safe_call_hr(ev.as_ptr(), 33, (&mut met as *mut u32) as u64, 0, 0, 0),
            S_OK
        );
        assert_eq!(
            safe_call_hr(
                ev.as_ptr(),
                35,
                (&mut status as *mut HRESULT) as u64,
                0,
                0,
                0
            ),
            S_OK
        );
        assert_eq!(
            safe_call_hr(ev.as_ptr(), 36, pv.as_mut_ptr() as u64, 0, 0, 0),
            S_OK
        );
        Ok((met, status, pv, ev))
    }

    unsafe fn create_in_memory_lpcm_source(pcm_bytes: &[u8]) -> SafeComRef {
        // Minimal 1-channel 48kHz 16-bit big-endian LPCM payload wrapped in an in-memory IStream.
        let mut stm: *mut c_void = null_mut();
        assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut stm), S_OK);
        let stm = SafeComRef::adopt(stm).unwrap();
        let mut written = 0u32;
        assert_eq!(
            safe_call_hr(
                stm.as_ptr(),
                4, // ISequentialStream::Write
                pcm_bytes.as_ptr() as u64,
                pcm_bytes.len() as u64,
                (&mut written as *mut u32) as u64,
                0,
            ),
            S_OK
        );
        assert_eq!(written as usize, pcm_bytes.len());
        let mut new_pos = 0u64;
        assert_eq!(
            safe_call_hr(
                stm.as_ptr(),
                5, // IStream::Seek
                0,
                0,
                (&mut new_pos as *mut u64) as u64,
                0,
            ),
            S_OK
        );

        let mut bs: *mut c_void = null_mut();
        assert_eq!(MFCreateMFByteStreamOnStream(stm.as_ptr(), &mut bs), S_OK);
        let bs = SafeComRef::adopt(bs).unwrap();
        let bs_attrs = safe_call_qi(bs.as_ptr(), &crate::misc::mfplat::IID_IMFAttributes).unwrap();
        let mime: Vec<u16> = "audio/L16;rate=16000;channels=1\0".encode_utf16().collect();
        assert_eq!(
            safe_call_hr(
                bs_attrs.as_ptr(),
                25, // IMFAttributes::SetString
                (&MF_BYTESTREAM_CONTENT_TYPE as *const Guid) as u64,
                mime.as_ptr() as u64,
                0,
                0,
            ),
            S_OK
        );
        drop(bs_attrs);

        const IID_BYTESTREAM_HANDLER: Guid = guid("bb420aa4-765b-4a1f-91fe-d6a8a143924c");
        let mut handler: *mut c_void = null_mut();
        assert_eq!(
            MFCreateLPCMByteStreamPlugin(&IID_BYTESTREAM_HANDLER, &mut handler),
            S_OK
        );
        let handler = SafeComRef::adopt(handler).unwrap();

        // Sync callback to capture IMFByteStreamHandler::BeginCreateObject result.
        #[repr(C)]
        struct SyncCb {
            vtbl: *const usize,
            refs: AtomicU32,
            done: AtomicBool,
            res: Mutex<usize>,
        }
        unsafe extern "win64" fn cb_qi(
            this: *mut SyncCb,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let g = riid.read_unaligned();
            if g == IID_IUnknown || g == crate::misc::mfplat::IID_IMFAsyncCallback {
                (*this).refs.fetch_add(1, Ordering::AcqRel);
                ppv.write_unaligned(this.cast());
                S_OK
            } else {
                ppv.write_unaligned(null_mut());
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn cb_add(this: *mut SyncCb) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn cb_rel(this: *mut SyncCb) -> u32 {
            let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                drop(Box::from_raw(this));
                0
            } else {
                prev - 1
            }
        }
        unsafe extern "win64" fn cb_params(_: *mut SyncCb, fl: *mut u32, q: *mut u32) -> HRESULT {
            fl.write_unaligned(0);
            q.write_unaligned(0);
            S_OK
        }
        unsafe extern "win64" fn cb_invoke(this: *mut SyncCb, ar: *mut c_void) -> HRESULT {
            if let Ok(r) = SafeComRef::retain(ar) {
                *(*this).res.lock().unwrap() = r.into_raw() as usize;
            }
            (*this).done.store(true, Ordering::Release);
            S_OK
        }
        static CB_VT: OnceLock<[usize; 5]> = OnceLock::new();
        let cb_vt = register_vtable_once(&CB_VT, || {
            [
                cb_qi as *const () as usize,
                cb_add as *const () as usize,
                cb_rel as *const () as usize,
                cb_params as *const () as usize,
                cb_invoke as *const () as usize,
            ]
        });
        let cb_raw = Box::into_raw(Box::new(SyncCb {
            vtbl: cb_vt,
            refs: AtomicU32::new(1),
            done: AtomicBool::new(false),
            res: Mutex::new(0),
        }));
        let cb_guard = SafeComRef::adopt(cb_raw.cast()).unwrap();

        let url: Vec<u16> = "C:\\local\\tone.l16\0".encode_utf16().collect();
        let begin_fn = validated_com_method(handler.as_ptr(), 3).unwrap();
        let bhr = crate::call_guest8(
            begin_fn,
            handler.as_ptr() as u64,
            bs.as_ptr() as u64,
            url.as_ptr() as u64,
            MF_RESOLUTION_MEDIASOURCE as u64,
            0,
            0,
            cb_raw as u64,
            0,
        ) as HRESULT;
        assert_eq!(bhr, S_OK);
        for _ in 0..200 {
            if (*cb_raw).done.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!((*cb_raw).done.load(Ordering::Acquire));
        let ar_ptr = (*(*cb_raw).res.lock().unwrap()) as *mut c_void;
        assert!(!ar_ptr.is_null());
        let ar_guard = SafeComRef::adopt(ar_ptr).unwrap();

        let mut obj_type = 99u32;
        let mut src_raw: *mut c_void = null_mut();
        assert_eq!(
            safe_call_hr(
                handler.as_ptr(),
                4, // EndCreateObject
                ar_guard.as_ptr() as u64,
                (&mut obj_type as *mut u32) as u64,
                (&mut src_raw as *mut *mut c_void) as u64,
                0,
            ),
            S_OK
        );
        assert_eq!(obj_type, 0);
        let src = SafeComRef::adopt(src_raw).unwrap();
        drop(ar_guard);
        drop(cb_guard);
        src
    }

    struct DirectLpcmTopo {
        lpcm_src: SafeComRef,
        pd: SafeComRef,
        _sd: SafeComRef,
        topo: SafeComRef,
        src_node: SafeComRef,
        out_node: SafeComRef,
        topo_id: u64,
        src_node_id: u64,
        out_node_id: u64,
    }

    impl Drop for DirectLpcmTopo {
        fn drop(&mut self) {
            unsafe {
                let _ = safe_call_hr(self.lpcm_src.as_ptr(), 12, 0, 0, 0, 0);
            }
        }
    }

    unsafe fn build_direct_lpcm_topology(pcm_bytes: &[u8]) -> DirectLpcmTopo {
        let lpcm_src = create_in_memory_lpcm_source(pcm_bytes);
        let mut pd_raw: *mut c_void = null_mut();
        assert_eq!(
            safe_call_hr(
                lpcm_src.as_ptr(),
                8,
                (&mut pd_raw as *mut *mut c_void) as u64,
                0,
                0,
                0
            ),
            S_OK
        );
        let pd = SafeComRef::adopt(pd_raw).unwrap();
        let mut selected = 0;
        let mut sd_raw: *mut c_void = null_mut();
        assert_eq!(
            safe_call_hr(
                pd.as_ptr(),
                34, // GetStreamDescriptorByIndex
                0,
                (&mut selected as *mut BOOL) as u64,
                (&mut sd_raw as *mut *mut c_void) as u64,
                0,
            ),
            S_OK
        );
        let sd = SafeComRef::adopt(sd_raw).unwrap();

        let mut topo_raw: *mut c_void = null_mut();
        assert_eq!(MFCreateTopology(&mut topo_raw), S_OK);
        let topo = SafeComRef::adopt(topo_raw).unwrap();

        let mut src_node_raw: *mut c_void = null_mut();
        assert_eq!(
            MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut src_node_raw),
            S_OK
        );
        let src_node = SafeComRef::adopt(src_node_raw).unwrap();
        assert_eq!(
            safe_call_hr(
                src_node.as_ptr(),
                27,
                (&MF_TOPONODE_SOURCE as *const Guid) as u64,
                lpcm_src.as_ptr() as u64,
                0,
                0,
            ),
            S_OK
        );
        assert_eq!(
            safe_call_hr(
                src_node.as_ptr(),
                27,
                (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64,
                pd.as_ptr() as u64,
                0,
                0,
            ),
            S_OK
        );
        assert_eq!(
            safe_call_hr(
                src_node.as_ptr(),
                27,
                (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64,
                sd.as_ptr() as u64,
                0,
                0,
            ),
            S_OK
        );

        let mut out_node_raw: *mut c_void = null_mut();
        assert_eq!(
            MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut out_node_raw),
            S_OK
        );
        let out_node = SafeComRef::adopt(out_node_raw).unwrap();

        assert_eq!(
            com_call_slot(src_node.as_ptr(), 40, 0, out_node.as_ptr() as u64, 0),
            S_OK
        );
        assert_eq!(
            safe_call_hr(topo.as_ptr(), 34, src_node.as_ptr() as u64, 0, 0, 0),
            S_OK
        );
        assert_eq!(
            safe_call_hr(topo.as_ptr(), 34, out_node.as_ptr() as u64, 0, 0, 0),
            S_OK
        );

        let mut topo_id = 0u64;
        assert_eq!(
            safe_call_hr(
                topo.as_ptr(),
                33,
                (&mut topo_id as *mut u64) as u64,
                0,
                0,
                0
            ),
            S_OK
        );
        let mut src_node_id = 0u64;
        assert_eq!(
            safe_call_hr(
                src_node.as_ptr(),
                36,
                (&mut src_node_id as *mut u64) as u64,
                0,
                0,
                0
            ),
            S_OK
        );
        let mut out_node_id = 0u64;
        assert_eq!(
            safe_call_hr(
                out_node.as_ptr(),
                36,
                (&mut out_node_id as *mut u64) as u64,
                0,
                0,
                0
            ),
            S_OK
        );

        DirectLpcmTopo {
            lpcm_src,
            pd,
            _sd: sd,
            topo,
            src_node,
            out_node,
            topo_id,
            src_node_id,
            out_node_id,
        }
    }

    unsafe fn assert_sample_be16_swapped(sample: &SafeComRef, raw_be_pcm: &[u8]) {
        let mut total_len = 0u32;
        assert_eq!(
            safe_call_hr(
                sample.as_ptr(),
                45, // IMFSample::GetTotalLength
                (&mut total_len as *mut u32) as u64,
                0,
                0,
                0
            ),
            S_OK
        );
        assert_eq!(total_len as usize, raw_be_pcm.len());

        let mut buf_raw: *mut c_void = null_mut();
        assert_eq!(
            safe_call_hr(
                sample.as_ptr(),
                40, // IMFSample::GetBufferByIndex
                0,
                (&mut buf_raw as *mut *mut c_void) as u64,
                0,
                0,
            ),
            S_OK
        );
        let buf = SafeComRef::adopt(buf_raw).unwrap();
        let mut data_ptr: *mut u8 = null_mut();
        let mut max_len = 0u32;
        let mut cur_len = 0u32;
        assert_eq!(
            safe_call_hr(
                buf.as_ptr(),
                3, // IMFMediaBuffer::Lock
                (&mut data_ptr as *mut *mut u8) as u64,
                (&mut max_len as *mut u32) as u64,
                (&mut cur_len as *mut u32) as u64,
                0,
            ),
            S_OK
        );
        assert!(!data_ptr.is_null());
        assert_eq!(cur_len as usize, raw_be_pcm.len());
        let got = std::slice::from_raw_parts(data_ptr, cur_len as usize);
        for i in (0..raw_be_pcm.len()).step_by(2) {
            assert_eq!(got[i], raw_be_pcm[i + 1]);
            assert_eq!(got[i + 1], raw_be_pcm[i]);
        }
        assert_eq!(safe_call_hr(buf.as_ptr(), 4, 0, 0, 0, 0), S_OK);
        drop(buf);
    }

    #[test]
    fn factory_qi_and_pre_topology_contracts() {
        unsafe {
            assert_eq!(MFCreateMediaProcessor(null_mut()), E_INVALIDARG);

            let mut proc_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateMediaProcessor(&mut proc_raw), S_OK);
            let proc = SafeComRef::adopt(proc_raw).unwrap();

            // Canonical IUnknown identity across all 5 exposed COM interfaces.
            let unk0 = safe_call_qi(proc.as_ptr(), &IID_IUnknown).unwrap();
            assert_eq!(unk0.as_ptr(), proc.as_ptr());
            let proc_ex = safe_call_qi(proc.as_ptr(), &IID_IMF_MEDIA_PROCESSOR_EX).unwrap();
            assert_eq!(proc_ex.as_ptr(), proc.as_ptr());
            let svc = safe_call_qi(proc.as_ptr(), &IID_IMFGetService).unwrap();
            let multi =
                safe_call_qi(proc.as_ptr(), &IID_IMF_GET_MULTIPLE_SERVICE_PROVIDERS).unwrap();
            assert_eq!(svc.as_ptr(), multi.as_ptr());
            let rs = safe_call_qi(proc.as_ptr(), &IID_IMF_RATE_SUPPORT).unwrap();
            let rc = safe_call_qi(proc.as_ptr(), &IID_IMF_RATE_CONTROL).unwrap();
            let ed = safe_call_qi(proc.as_ptr(), &IID_IMF_TOPOLOGY_NODE_ATTRIBUTE_EDITOR).unwrap();
            assert_eq!(
                safe_call_qi(ed.as_ptr(), &IID_IUnknown).unwrap().as_ptr(),
                proc.as_ptr()
            );

            // Retail QI NULL ppv -> E_INVALIDARG; unknown IID -> E_NOINTERFACE.
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    0,
                    (&IID_IUnknown as *const Guid) as u64,
                    0,
                    0,
                    0
                ),
                E_INVALIDARG
            );
            let bogus = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                safe_call_qi(proc.as_ptr(), &bogus).err(),
                Some(E_NOINTERFACE)
            );

            // Pre-topology contracts.
            assert_eq!(safe_call_hr(proc.as_ptr(), 7, 0, 0, 0, 0), E_POINTER);
            let mut chars = 0u32;
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 7, (&mut chars as *mut u32) as u64, 0, 0, 0),
                MF_E_UNEXPECTED
            );

            // HandleStreamSinkFormatInvalidated succeeds with no active topology (retail 0x1801cf85d).
            let mut fmt_ev_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateMediaEvent(1, &Guid::ZERO, S_OK, std::ptr::null(), &mut fmt_ev_raw),
                S_OK
            );
            let fmt_ev = SafeComRef::adopt(fmt_ev_raw).unwrap();
            assert_eq!(
                safe_call_hr(
                    fmt_ev.as_ptr(),
                    22,
                    (&MF_EVENT_OUTPUT_NODE as *const Guid) as u64,
                    42,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 15, fmt_ev.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            drop(fmt_ev);

            // BeginGetEvent / EndGetEvent null arguments and truncated vtable validation.
            unsafe extern "win64" fn dummy_fn(_: *mut c_void) -> HRESULT {
                S_OK
            }
            static TRUNC_CB_VT: OnceLock<[usize; 5]> = OnceLock::new();
            let trunc_cb_vt = register_vtable_once(&TRUNC_CB_VT, || {
                [
                    dummy_fn as *const () as usize,
                    dummy_fn as *const () as usize,
                    dummy_fn as *const () as usize,
                    dummy_fn as *const () as usize,
                    0, // missing slot 4 (Invoke)
                ]
            });
            let mut trunc_cb = [trunc_cb_vt as usize];
            static VALID_CB_VT: OnceLock<[usize; 5]> = OnceLock::new();
            let valid_cb_vt = register_vtable_once(&VALID_CB_VT, || {
                [dummy_fn as *const () as usize; 5]
            });
            let mut valid_cb = [valid_cb_vt as usize];
            static TRUNC_RES_VT: OnceLock<[usize; 8]> = OnceLock::new();
            let trunc_res_vt = register_vtable_once(&TRUNC_RES_VT, || {
                [
                    dummy_fn as *const () as usize,
                    dummy_fn as *const () as usize,
                    dummy_fn as *const () as usize,
                    dummy_fn as *const () as usize,
                    dummy_fn as *const () as usize,
                    dummy_fn as *const () as usize,
                    0, // missing slot 6 (GetObject)
                    dummy_fn as *const () as usize,
                ]
            });
            let mut trunc_res = [trunc_res_vt as usize];
            static VALID_RES_VT: OnceLock<[usize; 8]> = OnceLock::new();
            let valid_res_vt = register_vtable_once(&VALID_RES_VT, || {
                [dummy_fn as *const () as usize; 8]
            });
            let mut valid_res = [valid_res_vt as usize];

            let mut ev_out: *mut c_void = null_mut();
            assert_eq!(safe_call_hr(proc.as_ptr(), 4, 0, 0, 0, 0), E_INVALIDARG);
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 4, trunc_cb.as_mut_ptr() as u64, 0, 0, 0),
                E_POINTER
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    5,
                    0,
                    (&mut ev_out as *mut *mut c_void) as u64,
                    0,
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 5, valid_res.as_mut_ptr() as u64, 0, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    5,
                    trunc_res.as_mut_ptr() as u64,
                    (&mut ev_out as *mut *mut c_void) as u64,
                    0,
                    0
                ),
                E_POINTER
            );

            // Start with null pos -> E_INVALIDARG; with VT_EMPTY & no topo -> MESourceStarted(E_UNEXPECTED).
            assert_eq!(safe_call_hr(proc.as_ptr(), 8, 0, 0, 0, 0), E_INVALIDARG);
            let empty_pv = [0u8; 24];
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (met, status, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((met, status), (ME_SOURCE_STARTED, E_UNEXPECTED));

            // Pause when not started -> MESourcePaused(MF_E_INVALID_STATE_TRANSITION).
            assert_eq!(safe_call_hr(proc.as_ptr(), 10, 0, 0, 0, 0), S_OK);
            let (met, status, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!(
                (met, status),
                (ME_SOURCE_PAUSED, MF_E_INVALID_STATE_TRANSITION)
            );

            // Stop -> MESourceStopped(S_OK).
            assert_eq!(safe_call_hr(proc.as_ptr(), 9, 0, 0, 0, 0), S_OK);
            let (met, status, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((met, status), (ME_SOURCE_STOPPED, S_OK));

            // Rate support / control pre-topology.
            assert_eq!(
                safe_call_hr(rs.as_ptr(), 3, MFRATE_FORWARD as u64, 0, 0, 0),
                E_INVALIDARG
            );
            let mut r = -1.0f32;
            assert_eq!(
                safe_call_hr(
                    rs.as_ptr(),
                    3,
                    MFRATE_FORWARD as u64,
                    0,
                    (&mut r as *mut f32) as u64,
                    0
                ),
                E_POINTER
            );
            let mut nearest = 0.0f32;
            assert_eq!(
                safe_call_is_rate_supported(rs.as_ptr(), FALSE, 1.0, &mut nearest),
                S_OK
            );
            assert_eq!(nearest, 1.0);
            assert_eq!(
                safe_call_is_rate_supported(rs.as_ptr(), FALSE, 2.0, &mut nearest),
                MF_E_INVALIDREQUEST
            );
            assert_eq!(nearest, 1.0);

            let mut thin = 99;
            assert_eq!(
                safe_call_hr(
                    rc.as_ptr(),
                    4,
                    (&mut thin as *mut BOOL) as u64,
                    (&mut r as *mut f32) as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!((thin, r), (FALSE, 1.0));
            assert_eq!(safe_call_set_rate(rc.as_ptr(), FALSE, 1.0), S_OK);
            let (met, status, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((met, status), (ME_SOURCE_RATE_CHANGED, E_UNEXPECTED));

            // Attribute editor without topology -> MF_E_INVALIDREQUEST.
            assert_eq!(
                safe_call_hr(ed.as_ptr(), 3, 1, 0, 0, 0),
                MF_E_INVALIDREQUEST
            );

            // Shutdown idempotency: first S_OK, second MF_E_SHUTDOWN.
            assert_eq!(safe_call_hr(proc.as_ptr(), 11, 0, 0, 0, 0), S_OK);
            assert_eq!(safe_call_hr(proc.as_ptr(), 11, 0, 0, 0, 0), MF_E_SHUTDOWN);
            assert_eq!(safe_call_hr(proc.as_ptr(), 12, 0, 0, 0, 0), MF_E_SHUTDOWN);

            // BeginGetEvent / EndGetEvent null args return E_INVALIDARG BEFORE shutdown,
            // whereas valid non-null args return MF_E_SHUTDOWN.
            assert_eq!(safe_call_hr(proc.as_ptr(), 4, 0, 0, 0, 0), E_INVALIDARG);
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 4, valid_cb.as_mut_ptr() as u64, 0, 0, 0),
                MF_E_SHUTDOWN
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    5,
                    0,
                    (&mut ev_out as *mut *mut c_void) as u64,
                    0,
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 5, valid_res.as_mut_ptr() as u64, 0, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    5,
                    valid_res.as_mut_ptr() as u64,
                    (&mut ev_out as *mut *mut c_void) as u64,
                    0,
                    0
                ),
                MF_E_SHUTDOWN
            );

            drop(ed);
            drop(rc);
            drop(rs);
            drop(multi);
            drop(svc);
            drop(proc_ex);
            drop(unk0);
            drop(proc);
        }
    }

    #[test]
    fn direct_lpcm_pipeline_services_rate_and_generation_shutdown() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, 0), S_OK);

            let pcm: Vec<u8> = (0..64u8)
                .map(|i| i.wrapping_mul(3).wrapping_add(1))
                .collect();
            let d = build_direct_lpcm_topology(&pcm);

            let mut proc_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateMediaProcessor(&mut proc_raw), S_OK);
            let proc = SafeComRef::adopt(proc_raw).unwrap();

            // Attach standard quality manager & set direct source -> output topology.
            let mut qm_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateStandardQualityManager(&mut qm_raw), S_OK);
            let qm = SafeComRef::adopt(qm_raw).unwrap();
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 14, qm.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    d.topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                S_OK
            );

            // Verify MESessionNotifyPresentationTime (112) + MEMediaProcessorTopologySet (0x251d).
            let (m1, s1, _, ev1) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m1, s1), (ME_SESSION_NOTIFY_PRESENTATION_TIME, S_OK));
            let mut pt = 99u64;
            assert_eq!(
                safe_call_hr(
                    ev1.as_ptr(),
                    8,
                    (&MF_EVENT_START_PRESENTATION_TIME as *const Guid) as u64,
                    (&mut pt as *mut u64) as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(pt, 0);
            let (m2, s2, mut pv2, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m2, s2), (ME_MEDIA_PROCESSOR_TOPOLOGY_SET, S_OK));
            assert_eq!(pv2.as_ptr().cast::<u16>().read_unaligned(), VT_UNKNOWN);
            let _ = PropVariantClear(pv2.as_mut_ptr());

            // Verify GetCharacteristics, MFGetService, and MFGetMultipleServiceProviders.
            let mut chars = 0u32;
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 7, (&mut chars as *mut u32) as u64, 0, 0, 0),
                S_OK
            );
            assert_ne!(chars, 0);

            let mut rs_raw: *mut c_void = null_mut();
            assert_eq!(
                MFGetService(
                    proc.as_ptr(),
                    &MF_RATE_CONTROL_SERVICE,
                    &IID_IMF_RATE_SUPPORT,
                    &mut rs_raw
                ),
                S_OK
            );
            let rs = SafeComRef::adopt(rs_raw).unwrap();
            let mut fastest = 0.0f32;
            assert_eq!(
                safe_call_hr(
                    rs.as_ptr(),
                    4,
                    MFRATE_FORWARD as u64,
                    0,
                    (&mut fastest as *mut f32) as u64,
                    0
                ),
                S_OK
            );
            assert!(fastest >= 1.0);

            let mut coll_raw: *mut c_void = null_mut();
            assert_eq!(
                MFGetMultipleServiceProviders(
                    proc.as_ptr(),
                    &MF_RATE_CONTROL_SERVICE,
                    &IID_IMF_RATE_CONTROL,
                    &mut coll_raw
                ),
                S_OK
            );
            let coll = SafeComRef::adopt(coll_raw).unwrap();
            let mut cnt = 0u32;
            assert_eq!(
                safe_call_hr(coll.as_ptr(), 3, (&mut cnt as *mut u32) as u64, 0, 0, 0),
                S_OK
            );
            assert_eq!(cnt, 1);

            // UpdateNodeAttributes (retail 0x1801d6d7b..0x1801d6e5e): ignores output node,
            // updates MF_TOPONODE_MEDIASTOP ONLY on connected source stream node.
            let mut ed_raw: *mut c_void = null_mut();
            assert_eq!(
                MFGetService(
                    proc.as_ptr(),
                    &MF_TOPONODE_ATTRIBUTE_EDITOR_SERVICE,
                    &IID_IMF_TOPOLOGY_NODE_ATTRIBUTE_EDITOR,
                    &mut ed_raw
                ),
                S_OK
            );
            let ed = SafeComRef::adopt(ed_raw).unwrap();
            let out_upd = MfTopoNodeAttributeUpdate {
                node_id: d.out_node_id,
                guid_attribute_key: MF_TOPONODE_MEDIASTOP,
                attr_type: MF_ATTRIBUTE_UINT64,
                _pad: 0,
                value_u64: 999_999,
            };
            assert_eq!(
                safe_call_hr(
                    ed.as_ptr(),
                    3,
                    d.topo_id,
                    1,
                    (&out_upd as *const MfTopoNodeAttributeUpdate) as u64,
                    0
                ),
                S_OK
            );
            let mut stop_val = 0u64;
            assert_eq!(
                safe_call_hr(
                    d.out_node.as_ptr(),
                    8,
                    (&MF_TOPONODE_MEDIASTOP as *const Guid) as u64,
                    (&mut stop_val as *mut u64) as u64,
                    0,
                    0
                ),
                MF_E_ATTRIBUTENOTFOUND
            );

            let src_upd = MfTopoNodeAttributeUpdate {
                node_id: d.src_node_id,
                guid_attribute_key: MF_TOPONODE_MEDIASTOP,
                attr_type: MF_ATTRIBUTE_UINT64,
                _pad: 0,
                value_u64: 123_456_789,
            };
            assert_eq!(
                safe_call_hr(
                    ed.as_ptr(),
                    3,
                    d.topo_id ^ 1,
                    1,
                    (&src_upd as *const MfTopoNodeAttributeUpdate) as u64,
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(
                safe_call_hr(
                    ed.as_ptr(),
                    3,
                    d.topo_id,
                    1,
                    (&src_upd as *const MfTopoNodeAttributeUpdate) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    d.src_node.as_ptr(),
                    8,
                    (&MF_TOPONODE_MEDIASTOP as *const Guid) as u64,
                    (&mut stop_val as *mut u64) as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(stop_val, 123_456_789);

            // HandleStreamSinkFormatInvalidated (retail 0x1801cf848..0x1801cfa58):
            // succeeds on missing attr or valid connected output node; fails on unknown node.
            let mut fmt_ev_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateMediaEvent(1, &Guid::ZERO, S_OK, std::ptr::null(), &mut fmt_ev_raw),
                S_OK
            );
            let fmt_ev = SafeComRef::adopt(fmt_ev_raw).unwrap();
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    15,
                    fmt_ev.as_ptr() as u64,
                    FALSE as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    fmt_ev.as_ptr(),
                    22,
                    (&MF_EVENT_OUTPUT_NODE as *const Guid) as u64,
                    d.out_node_id,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    15,
                    fmt_ev.as_ptr() as u64,
                    FALSE as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    fmt_ev.as_ptr(),
                    22,
                    (&MF_EVENT_OUTPUT_NODE as *const Guid) as u64,
                    d.out_node_id + 9999,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    15,
                    fmt_ev.as_ptr() as u64,
                    FALSE as u64,
                    0,
                    0
                ),
                MF_E_NOT_FOUND
            );

            // Start -> MENewStream + MESourceStarted preserving VT_I8 (retail 0x18003c0d4).
            let empty_pv = [0u8; 24];
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (m3, s3, mut pv3, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m3, s3), (ME_NEW_STREAM, S_OK));
            assert_eq!(pv3.as_ptr().cast::<u16>().read_unaligned(), VT_UNKNOWN);
            let stream_raw = pv3.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
            let stream = SafeComRef::retain(stream_raw).unwrap();
            let _ = PropVariantClear(pv3.as_mut_ptr());

            let (m4, s4, mut pv4, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m4, s4), (ME_SOURCE_STARTED, S_OK));
            assert_eq!(pv4.as_ptr().cast::<u16>().read_unaligned(), VT_I8);
            assert_eq!(pv4.as_ptr().add(8).cast::<i64>().read_unaligned(), 0);
            let _ = PropVariantClear(pv4.as_mut_ptr());

            let mut got_id = 0u64;
            assert_eq!(
                safe_call_hr(
                    stream.as_ptr(),
                    7,
                    (&mut got_id as *mut u64) as u64,
                    0,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(got_id, d.out_node_id);

            // Pull sample & verify exact byte-swapped LPCM payload bytes (not just length).
            assert_eq!(safe_call_hr(stream.as_ptr(), 8, 0, 0, 0, 0), S_OK);
            let (sm, ss, mut spv, _) = next_event(stream.as_ptr()).unwrap();
            assert_eq!((sm, ss), (ME_MEDIA_SAMPLE, S_OK));
            assert_eq!(spv.as_ptr().cast::<u16>().read_unaligned(), VT_UNKNOWN);
            let sample_raw = spv.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
            let sample = SafeComRef::retain(sample_raw).unwrap();
            let _ = PropVariantClear(spv.as_mut_ptr());
            assert_sample_be16_swapped(&sample, &pcm);

            // Second RequestSample reaches EOS + EOP.
            assert_eq!(safe_call_hr(stream.as_ptr(), 8, 0, 0, 0, 0), S_OK);
            let (em, es, _, _) = next_event(stream.as_ptr()).unwrap();
            assert_eq!((em, es), (ME_END_OF_STREAM, S_OK));
            let (eop_m, eop_s, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((eop_m, eop_s), (ME_END_OF_PRESENTATION, S_OK));

            // RequestSample after EOS returns 0xC00D36F2 (retail 0x180026b9c -> 0x18012980e).
            assert_eq!(
                safe_call_hr(stream.as_ptr(), 8, 0, 0, 0, 0),
                MF_E_MEDIAPROC_NOT_ACCEPTING
            );

            // Rate control update via win64_bridge!.
            let rc = safe_call_qi(proc.as_ptr(), &IID_IMF_RATE_CONTROL).unwrap();
            assert_eq!(safe_call_set_rate(rc.as_ptr(), FALSE, 2.0), S_OK);
            let (rm, rstatus, mut rpv, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((rm, rstatus), (ME_SOURCE_RATE_CHANGED, S_OK));
            assert_eq!(rpv.as_ptr().cast::<u16>().read_unaligned(), VT_R4);
            assert_eq!(rpv.as_ptr().add(8).cast::<f32>().read_unaligned(), 2.0);
            let _ = PropVariantClear(rpv.as_mut_ptr());
            assert_eq!(safe_call_set_rate(rc.as_ptr(), FALSE, 1.0), S_OK);
            let _ = next_event(proc.as_ptr()).unwrap();

            // Pause while started -> S_OK + MESourcePaused(S_OK); RequestSample while Paused -> 0xC00D36F2.
            assert_eq!(safe_call_hr(proc.as_ptr(), 10, 0, 0, 0, 0), S_OK);
            let (pm, ps, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((pm, ps), (ME_SOURCE_PAUSED, S_OK));
            assert_eq!(
                safe_call_hr(stream.as_ptr(), 8, 0, 0, 0, 0),
                MF_E_MEDIAPROC_NOT_ACCEPTING
            );

            // Stop -> MESourceStopped(S_OK); RequestSample while Stopped -> 0xC00D36F2.
            assert_eq!(safe_call_hr(proc.as_ptr(), 9, 0, 0, 0, 0), S_OK);
            let (stm, sts, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((stm, sts), (ME_SOURCE_STOPPED, S_OK));
            assert_eq!(
                safe_call_hr(stream.as_ptr(), 8, 0, 0, 0, 0),
                MF_E_MEDIAPROC_NOT_ACCEPTING
            );

            // Re-Start with VT_I8(10_000 HNS = byte 32) preserves VT_I8 and delivers tail PCM.
            let mut seek_pv = [0u8; 24];
            seek_pv.as_mut_ptr().cast::<u16>().write_unaligned(VT_I8);
            seek_pv
                .as_mut_ptr()
                .add(8)
                .cast::<i64>()
                .write_unaligned(10_000);
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 8, 0, seek_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (um, us, mut upv, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((um, us), (ME_UPDATED_STREAM, S_OK));
            let _ = PropVariantClear(upv.as_mut_ptr());
            let (sm2, ss2, mut spv2, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((sm2, ss2), (ME_SOURCE_STARTED, S_OK));
            assert_eq!(spv2.as_ptr().cast::<u16>().read_unaligned(), VT_I8);
            assert_eq!(spv2.as_ptr().add(8).cast::<i64>().read_unaligned(), 10_000);
            let _ = PropVariantClear(spv2.as_mut_ptr());

            assert_eq!(safe_call_hr(stream.as_ptr(), 8, 0, 0, 0, 0), S_OK);
            let (sm3, ss3, mut spv3, _) = next_event(stream.as_ptr()).unwrap();
            assert_eq!((sm3, ss3), (ME_MEDIA_SAMPLE, S_OK));
            let tail_raw = spv3.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
            let tail_sample = SafeComRef::retain(tail_raw).unwrap();
            let _ = PropVariantClear(spv3.as_mut_ptr());
            assert_sample_be16_swapped(&tail_sample, &pcm[32..]);
            drop(tail_sample);
            assert_eq!(
                next_event(proc.as_ptr()).err(),
                Some(MF_E_NO_EVENTS_AVAILABLE)
            );

            // Platform MFShutdown retires the processor and its stream across generations,
            // while Begin/EndGetEvent null args still return E_INVALIDARG before shutdown.
            assert_eq!(MFShutdown(), S_OK);
            assert_eq!(safe_call_hr(stream.as_ptr(), 4, 0, 0, 0, 0), E_INVALIDARG);
            let mut ev_out: *mut c_void = null_mut();
            assert_eq!(
                safe_call_hr(
                    stream.as_ptr(),
                    5,
                    0,
                    (&mut ev_out as *mut *mut c_void) as u64,
                    0,
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(
                safe_call_hr(
                    stream.as_ptr(),
                    7,
                    (&mut got_id as *mut u64) as u64,
                    0,
                    0,
                    0
                ),
                E_FAIL
            );
            assert_eq!(safe_call_hr(stream.as_ptr(), 8, 0, 0, 0, 0), MF_E_SHUTDOWN);
            assert_eq!(safe_call_hr(proc.as_ptr(), 9, 0, 0, 0, 0), MF_E_SHUTDOWN);

            drop(rc);
            drop(sample);
            drop(stream);
            drop(fmt_ev);
            drop(ed);
            drop(coll);
            drop(rs);
            drop(qm);
            drop(proc);
            drop(d);
        }
    }

    #[test]
    fn reentrant_quality_manager_shutdown_and_force_end_topology() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, 0), S_OK);

            #[repr(C)]
            struct ReentrantQm {
                vtbl: *const usize,
                refs: AtomicU32,
                proc_ptr: usize,
                notified: AtomicBool,
            }
            unsafe extern "win64" fn qm_qi(
                this: *mut ReentrantQm,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                let g = riid.read_unaligned();
                if g == IID_IUnknown || g == IID_IMF_QUALITY_MANAGER {
                    (*this).refs.fetch_add(1, Ordering::AcqRel);
                    ppv.write_unaligned(this.cast());
                    S_OK
                } else {
                    ppv.write_unaligned(null_mut());
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn qm_add(this: *mut ReentrantQm) -> u32 {
                (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn qm_rel(this: *mut ReentrantQm) -> u32 {
                let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
                if prev == 1 {
                    drop(Box::from_raw(this));
                    0
                } else {
                    prev - 1
                }
            }
            unsafe extern "win64" fn qm_notify_topo(
                this: *mut ReentrantQm,
                _topo: *mut c_void,
            ) -> HRESULT {
                (*this).notified.store(true, Ordering::Release);
                // Re-entrantly shut down the media processor mid-SetTopology.
                let p = (*this).proc_ptr as *mut c_void;
                let _ = safe_call_hr(p, 11, 0, 0, 0, 0);
                S_OK
            }
            unsafe extern "win64" fn qm_noop(_: *mut ReentrantQm) -> HRESULT {
                S_OK
            }
            static QM_VT: OnceLock<[usize; 9]> = OnceLock::new();
            let vt = register_vtable_once(&QM_VT, || {
                [
                    qm_qi as *const () as usize,
                    qm_add as *const () as usize,
                    qm_rel as *const () as usize,
                    qm_notify_topo as *const () as usize,
                    qm_noop as *const () as usize,
                    qm_noop as *const () as usize,
                    qm_noop as *const () as usize,
                    qm_noop as *const () as usize,
                    qm_noop as *const () as usize,
                ]
            });

            let pcm = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
            let d = build_direct_lpcm_topology(&pcm);

            let mut proc_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateMediaProcessor(&mut proc_raw), S_OK);
            let proc = SafeComRef::adopt(proc_raw).unwrap();

            let qm_raw = Box::into_raw(Box::new(ReentrantQm {
                vtbl: vt,
                refs: AtomicU32::new(1),
                proc_ptr: proc.as_ptr() as usize,
                notified: AtomicBool::new(false),
            }));
            let qm = SafeComRef::adopt(qm_raw.cast()).unwrap();

            assert_eq!(
                safe_call_hr(proc.as_ptr(), 14, qm.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    d.topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                MF_E_SHUTDOWN
            );
            assert!((*qm_raw).notified.load(Ordering::Acquire));
            assert_eq!(next_event(proc.as_ptr()).err(), Some(MF_E_SHUTDOWN));

            drop(qm);
            drop(proc);

            // ForceEndTopology invalidates existing streams and clears the active topology.
            let mut proc2_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateMediaProcessor(&mut proc2_raw), S_OK);
            let proc2 = SafeComRef::adopt(proc2_raw).unwrap();

            assert_eq!(
                safe_call_hr(
                    proc2.as_ptr(),
                    12,
                    d.topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                S_OK
            );
            let _ = next_event(proc2.as_ptr()).unwrap();
            let _ = next_event(proc2.as_ptr()).unwrap();

            let empty_pv = [0u8; 24];
            assert_eq!(
                safe_call_hr(proc2.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (met, status, mut pv, _) = next_event(proc2.as_ptr()).unwrap();
            assert_eq!((met, status), (ME_NEW_STREAM, S_OK));
            let stream_ptr = pv.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
            let stream = SafeComRef::retain(stream_ptr).unwrap();
            let _ = PropVariantClear(pv.as_mut_ptr());
            let _ = next_event(proc2.as_ptr()).unwrap();

            // Re-Start on same topology emits MEUpdatedStream.
            assert_eq!(
                safe_call_hr(proc2.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (met_u, status_u, mut pv_u, _) = next_event(proc2.as_ptr()).unwrap();
            assert_eq!((met_u, status_u), (ME_UPDATED_STREAM, S_OK));
            let _ = PropVariantClear(pv_u.as_mut_ptr());
            let _ = next_event(proc2.as_ptr()).unwrap();

            // ForceEndTopology clears topology and retires stream.
            assert_eq!(
                safe_call_hr(proc2.as_ptr(), 13, d.topo.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            let mut nid = 0u64;
            assert_eq!(
                safe_call_hr(stream.as_ptr(), 7, (&mut nid as *mut u64) as u64, 0, 0, 0),
                E_FAIL
            );
            assert_eq!(safe_call_hr(stream.as_ptr(), 8, 0, 0, 0, 0), MF_E_SHUTDOWN);

            drop(stream);
            drop(proc2);
            drop(d);
            assert_eq!(MFShutdown(), S_OK);
        }
    }

    #[test]
    fn rejects_unsupported_graphs_and_broken_source_contracts() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, 0), S_OK);

            let pcm = [0x01u8, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
            let d = build_direct_lpcm_topology(&pcm);

            let mut proc_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateMediaProcessor(&mut proc_raw), S_OK);
            let proc = SafeComRef::adopt(proc_raw).unwrap();

            // 1. Reject empty topology, transform node, tee node, missing edge, missing source/PD/SD.
            let mut empty_topo_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateTopology(&mut empty_topo_raw), S_OK);
            let empty_topo = SafeComRef::adopt(empty_topo_raw).unwrap();
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    empty_topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                MF_E_TOPO_MISSING_SOURCE
            );

            // Transform node rejected with MF_E_TOPO_UNSUPPORTED.
            let mut xform_topo_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateTopology(&mut xform_topo_raw), S_OK);
            let xform_topo = SafeComRef::adopt(xform_topo_raw).unwrap();
            let mut xform_node_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateTopologyNode(MF_TOPOLOGY_TRANSFORM_NODE, &mut xform_node_raw),
                S_OK
            );
            let xform_node = SafeComRef::adopt(xform_node_raw).unwrap();
            assert_eq!(
                safe_call_hr(xform_topo.as_ptr(), 34, xform_node.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    xform_topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                MF_E_TOPO_UNSUPPORTED
            );

            // Tee node rejected with MF_E_TOPO_UNSUPPORTED.
            let mut tee_topo_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateTopology(&mut tee_topo_raw), S_OK);
            let tee_topo = SafeComRef::adopt(tee_topo_raw).unwrap();
            let mut tee_node_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateTopologyNode(MF_TOPOLOGY_TEE_NODE, &mut tee_node_raw),
                S_OK
            );
            let tee_node = SafeComRef::adopt(tee_node_raw).unwrap();
            assert_eq!(
                safe_call_hr(tee_topo.as_ptr(), 34, tee_node.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    tee_topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                MF_E_TOPO_UNSUPPORTED
            );

            // Disconnected output node (missing edge) rejected with MF_E_TOPO_CANNOT_CONNECT.
            let mut disc_topo_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateTopology(&mut disc_topo_raw), S_OK);
            let disc_topo = SafeComRef::adopt(disc_topo_raw).unwrap();
            let mut disc_src_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut disc_src_raw),
                S_OK
            );
            let disc_src = SafeComRef::adopt(disc_src_raw).unwrap();
            let mut disc_out_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut disc_out_raw),
                S_OK
            );
            let disc_out = SafeComRef::adopt(disc_out_raw).unwrap();
            assert_eq!(
                safe_call_hr(disc_topo.as_ptr(), 34, disc_src.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(disc_topo.as_ptr(), 34, disc_out.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    disc_topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                MF_E_TOPO_CANNOT_CONNECT
            );

            // Connected nodes missing source / PD / SD rejected with canonical MF_E_TOPO_*.
            assert_eq!(
                com_call_slot(disc_src.as_ptr(), 40, 0, disc_out.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    disc_topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                MF_E_TOPO_MISSING_SOURCE
            );
            assert_eq!(
                safe_call_hr(
                    disc_src.as_ptr(),
                    27,
                    (&MF_TOPONODE_SOURCE as *const Guid) as u64,
                    d.lpcm_src.as_ptr() as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    disc_topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                MF_E_TOPO_MISSING_PRESENTATION_DESCRIPTOR
            );
            assert_eq!(
                safe_call_hr(
                    disc_src.as_ptr(),
                    27,
                    (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64,
                    d.pd.as_ptr() as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    disc_topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                MF_E_TOPO_MISSING_STREAM_DESCRIPTOR
            );

            // Disconnecting edge after SetTopology fails HandleStreamSinkFormatInvalidated
            // and causes UpdateNodeAttributes to skip the disconnected source node.
            assert_eq!(
                safe_call_hr(
                    proc.as_ptr(),
                    12,
                    d.topo.as_ptr() as u64,
                    TRUE as u64,
                    0,
                    0
                ),
                S_OK
            );
            let _ = next_event(proc.as_ptr()).unwrap();
            let _ = next_event(proc.as_ptr()).unwrap();
            assert_eq!(safe_call_hr(d.src_node.as_ptr(), 41, 0, 0, 0, 0), S_OK);
            let mut fmt_ev_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateMediaEvent(1, &Guid::ZERO, S_OK, std::ptr::null(), &mut fmt_ev_raw),
                S_OK
            );
            let fmt_ev = SafeComRef::adopt(fmt_ev_raw).unwrap();
            assert_eq!(
                safe_call_hr(
                    fmt_ev.as_ptr(),
                    22,
                    (&MF_EVENT_OUTPUT_NODE as *const Guid) as u64,
                    d.out_node_id,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 15, fmt_ev.as_ptr() as u64, 0, 0, 0),
                MF_E_NOT_FOUND
            );
            let ed = safe_call_qi(proc.as_ptr(), &IID_IMF_TOPOLOGY_NODE_ATTRIBUTE_EDITOR).unwrap();
            let upd = MfTopoNodeAttributeUpdate {
                node_id: d.src_node_id,
                guid_attribute_key: MF_TOPONODE_MEDIASTOP,
                attr_type: MF_ATTRIBUTE_UINT64,
                _pad: 0,
                value_u64: 555_555,
            };
            assert_eq!(
                safe_call_hr(
                    ed.as_ptr(),
                    3,
                    d.topo_id,
                    1,
                    (&upd as *const MfTopoNodeAttributeUpdate) as u64,
                    0
                ),
                S_OK
            );
            let mut got_stop = 0u64;
            assert_eq!(
                safe_call_hr(
                    d.src_node.as_ptr(),
                    8,
                    (&MF_TOPONODE_MEDIASTOP as *const Guid) as u64,
                    (&mut got_stop as *mut u64) as u64,
                    0,
                    0
                ),
                MF_E_ATTRIBUTENOTFOUND
            );
            drop(ed);
            drop(fmt_ev);

            // 2. Mock source & stream covering late events, ME_ERROR / GetStatus failure,
            //    mismatched stream ID, and absent sample payload (zero fake S_OK).
            #[repr(C)]
            struct MockStream {
                _vtbl: *const usize,
                refs: AtomicU32,
                queue: SafeComRef,
                sd: SafeComRef,
                owner: *mut c_void, // borrowed while mock_src is held
                mode: AtomicU32, // 0=late/empty, 1=absent sample, 2=ME_ERROR
            }
            unsafe extern "win64" fn ms_qi(
                this: *mut MockStream,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                let g = riid.read_unaligned();
                if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFMediaStream {
                    (*this).refs.fetch_add(1, Ordering::AcqRel);
                    ppv.write_unaligned(this.cast());
                    S_OK
                } else {
                    ppv.write_unaligned(null_mut());
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn ms_add(this: *mut MockStream) -> u32 {
                (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn ms_rel(this: *mut MockStream) -> u32 {
                let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
                if prev == 1 {
                    drop(Box::from_raw(this));
                    0
                } else {
                    prev - 1
                }
            }
            unsafe extern "win64" fn ms_get_ev(
                this: *mut MockStream,
                fl: u32,
                out: *mut *mut c_void,
            ) -> HRESULT {
                safe_call_hr((*this).queue.as_ptr(), 3, fl as u64, out as u64, 0, 0)
            }
            unsafe extern "win64" fn ms_noop(_: *mut MockStream) -> HRESULT {
                E_FAIL
            }
            unsafe extern "win64" fn ms_owner(
                this: *mut MockStream,
                out: *mut *mut c_void,
            ) -> HRESULT {
                let Ok(r) = SafeComRef::retain((*this).owner) else {
                    return E_FAIL;
                };
                out.write_unaligned(r.into_raw());
                S_OK
            }
            unsafe extern "win64" fn ms_get_sd(
                this: *mut MockStream,
                out: *mut *mut c_void,
            ) -> HRESULT {
                let Ok(r) = SafeComRef::retain((*this).sd.as_ptr()) else {
                    return E_FAIL;
                };
                out.write_unaligned(r.into_raw());
                S_OK
            }
            unsafe extern "win64" fn ms_req_sample(
                this: *mut MockStream,
                _tok: *mut c_void,
            ) -> HRESULT {
                match (*this).mode.load(Ordering::Acquire) {
                    0 => S_OK, // late/async: queues nothing
                    1 => queue_event_empty(&(*this).queue, ME_MEDIA_SAMPLE, S_OK), // absent sample
                    _ => queue_event_empty(&(*this).queue, ME_ERROR, E_FAIL),
                }
            }
            static MS_VT: OnceLock<[usize; 10]> = OnceLock::new();
            let ms_vt = register_vtable_once(&MS_VT, || {
                [
                    ms_qi as *const () as usize,
                    ms_add as *const () as usize,
                    ms_rel as *const () as usize,
                    ms_get_ev as *const () as usize,
                    ms_noop as *const () as usize,
                    ms_noop as *const () as usize,
                    ms_noop as *const () as usize,
                    ms_owner as *const () as usize,
                    ms_get_sd as *const () as usize,
                    ms_req_sample as *const () as usize,
                ]
            });

            #[repr(C)]
            struct MockSource {
                _vtbl: *const usize,
                refs: AtomicU32,
                queue: SafeComRef,
                stream: SafeComRef,
                mode: AtomicU32,
            }
            unsafe extern "win64" fn src_qi(
                this: *mut MockSource,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                let g = riid.read_unaligned();
                if g == IID_IUnknown || g == IID_IMFMediaEventGenerator || g == IID_IMFMediaSource {
                    (*this).refs.fetch_add(1, Ordering::AcqRel);
                    ppv.write_unaligned(this.cast());
                    S_OK
                } else {
                    ppv.write_unaligned(null_mut());
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn src_add(this: *mut MockSource) -> u32 {
                (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn src_rel(this: *mut MockSource) -> u32 {
                let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
                if prev == 1 {
                    drop(Box::from_raw(this));
                    0
                } else {
                    prev - 1
                }
            }
            unsafe extern "win64" fn src_get_ev(
                this: *mut MockSource,
                fl: u32,
                out: *mut *mut c_void,
            ) -> HRESULT {
                safe_call_hr((*this).queue.as_ptr(), 3, fl as u64, out as u64, 0, 0)
            }
            unsafe extern "win64" fn src_noop(_: *mut MockSource) -> HRESULT {
                S_OK
            }
            unsafe extern "win64" fn src_chars(_: *mut MockSource, out: *mut u32) -> HRESULT {
                out.write_unaligned(0);
                S_OK
            }
            unsafe extern "win64" fn src_start(
                this: *mut MockSource,
                _pd: *mut c_void,
                _fmt: *const Guid,
                _pos: *const u8,
            ) -> HRESULT {
                match (*this).mode.load(Ordering::Acquire) {
                    0 => S_OK, // late/async: emits no ME_SOURCE_STARTED
                    1 => queue_event_empty(&(*this).queue, ME_ERROR, E_FAIL),
                    6 => queue_event_i8(&(*this).queue, ME_SOURCE_STARTED, S_OK, 777),
                    mode => {
                        let _ = queue_event_unk(
                            &(*this).queue,
                            ME_NEW_STREAM,
                            S_OK,
                            (*this).stream.as_ptr(),
                        );
                        let ms = (*this).stream.as_ptr().cast::<MockStream>();
                        match mode {
                            2 => {} // no stream transition
                            3 => return queue_event_unk(
                                &(*this).queue, ME_UPDATED_STREAM, S_OK, (*this).stream.as_ptr(),
                            ),
                            4 => {
                                let _ = queue_event_empty(&(*ms).queue, ME_STREAM_PAUSED, S_OK);
                            }
                            _ => {
                                let _ = queue_event_i8(&(*ms).queue, ME_STREAM_STARTED, S_OK, 777);
                            }
                        }
                        queue_event_i8(&(*this).queue, ME_SOURCE_STARTED, S_OK, 777)
                    }
                }
            }
            static SRC_VT: OnceLock<[usize; 13]> = OnceLock::new();
            let src_vt = register_vtable_once(&SRC_VT, || {
                [
                    src_qi as *const () as usize,
                    src_add as *const () as usize,
                    src_rel as *const () as usize,
                    src_get_ev as *const () as usize,
                    src_noop as *const () as usize,
                    src_noop as *const () as usize,
                    src_noop as *const () as usize,
                    src_chars as *const () as usize,
                    src_noop as *const () as usize,
                    src_start as *const () as usize,
                    src_noop as *const () as usize,
                    src_noop as *const () as usize,
                    src_noop as *const () as usize,
                ]
            });

            let mut mt_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateMediaType(&mut mt_raw), S_OK);
            let mt = SafeComRef::adopt(mt_raw).unwrap();
            let mt_arr = [mt.as_ptr()];
            let mut sd0_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateStreamDescriptor(0, 1, mt_arr.as_ptr(), &mut sd0_raw),
                S_OK
            );
            let sd0 = SafeComRef::adopt(sd0_raw).unwrap();
            let mut sd7_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateStreamDescriptor(7, 1, mt_arr.as_ptr(), &mut sd7_raw),
                S_OK
            );
            let sd7 = SafeComRef::adopt(sd7_raw).unwrap();
            let sd_arr = [sd0.as_ptr()];
            let mut pd_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreatePresentationDescriptor(1, sd_arr.as_ptr(), &mut pd_raw),
                S_OK
            );
            let mock_pd = SafeComRef::adopt(pd_raw).unwrap();

            let mut ms_eq_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateEventQueue(&mut ms_eq_raw), S_OK);
            let ms_raw = Box::into_raw(Box::new(MockStream {
                _vtbl: ms_vt,
                refs: AtomicU32::new(1),
                queue: SafeComRef::adopt(ms_eq_raw).unwrap(),
                sd: SafeComRef::retain(sd7.as_ptr()).unwrap(), // mismatched stream ID 7 vs topo ID 0
                owner: null_mut(),
                mode: AtomicU32::new(0),
            }));
            let mock_ms = SafeComRef::adopt(ms_raw.cast()).unwrap();

            let mut src_eq_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateEventQueue(&mut src_eq_raw), S_OK);
            let src_raw = Box::into_raw(Box::new(MockSource {
                _vtbl: src_vt,
                refs: AtomicU32::new(1),
                queue: SafeComRef::adopt(src_eq_raw).unwrap(),
                stream: SafeComRef::retain(mock_ms.as_ptr()).unwrap(),
                mode: AtomicU32::new(0),
            }));
            let mock_src = SafeComRef::adopt(src_raw.cast()).unwrap();
            (*ms_raw).owner = mock_src.as_ptr();

            let mut mtopo_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateTopology(&mut mtopo_raw), S_OK);
            let mtopo = SafeComRef::adopt(mtopo_raw).unwrap();
            let mut msn_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &mut msn_raw),
                S_OK
            );
            let msn = SafeComRef::adopt(msn_raw).unwrap();
            let mut mon_raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &mut mon_raw),
                S_OK
            );
            let mon = SafeComRef::adopt(mon_raw).unwrap();
            assert_eq!(
                safe_call_hr(
                    msn.as_ptr(),
                    27,
                    (&MF_TOPONODE_SOURCE as *const Guid) as u64,
                    mock_src.as_ptr() as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    msn.as_ptr(),
                    27,
                    (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64,
                    mock_pd.as_ptr() as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                safe_call_hr(
                    msn.as_ptr(),
                    27,
                    (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64,
                    sd0.as_ptr() as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(msn.as_ptr(), 40, 0, mon.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(mtopo.as_ptr(), 34, msn.as_ptr() as u64, 0, 0, 0),
                S_OK
            );
            assert_eq!(
                safe_call_hr(mtopo.as_ptr(), 34, mon.as_ptr() as u64, 0, 0, 0),
                S_OK
            );

            assert_eq!(
                safe_call_hr(proc.as_ptr(), 12, mtopo.as_ptr() as u64, TRUE as u64, 0, 0),
                S_OK
            );
            let _ = next_event(proc.as_ptr()).unwrap();
            let _ = next_event(proc.as_ptr()).unwrap();

            let empty_pv = [0u8; 24];
            // Mode 0: late/async Start -> ME_SOURCE_STARTED(MF_E_NO_EVENTS_AVAILABLE).
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (m, st, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m, st), (ME_SOURCE_STARTED, MF_E_NO_EVENTS_AVAILABLE));

            // Mode 1: ME_ERROR on Start -> ME_SOURCE_STARTED(E_FAIL).
            (*src_raw).mode.store(1, Ordering::Release);
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (m, st, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m, st), (ME_SOURCE_STARTED, E_FAIL));

            // Mode 2 with mismatched stream ID (7 vs 0) -> no fallback to first stream!
            (*src_raw).mode.store(2, Ordering::Release);
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (m, st, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!(
                (m, st),
                (ME_SOURCE_STARTED, MF_E_TOPO_MISSING_STREAM_DESCRIPTOR)
            );

            // Even with the correct ID, a missing transition, a duplicate
            // announcement, or an unrelated transition must not bind a stream.
            (*ms_raw).sd = SafeComRef::retain(sd0.as_ptr()).unwrap();
            for (mode, expected) in [
                (2, MF_E_NO_EVENTS_AVAILABLE),
                (3, MF_E_TOPO_UNSUPPORTED),
                (4, MF_E_UNEXPECTED),
            ] {
                (*src_raw).mode.store(mode, Ordering::Release);
                assert_eq!(safe_call_hr(proc.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0), S_OK);
                let (m, st, _, _) = next_event(proc.as_ptr()).unwrap();
                assert_eq!((m, st), (ME_SOURCE_STARTED, expected));
            }
            (*src_raw).mode.store(5, Ordering::Release);
            assert_eq!(
                safe_call_hr(proc.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0),
                S_OK
            );
            let (m, st, mut pv, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m, st), (ME_NEW_STREAM, S_OK));
            let s_ptr = pv.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
            let mstream = SafeComRef::retain(s_ptr).unwrap();
            let _ = PropVariantClear(pv.as_mut_ptr());
            let (m, st, mut pv, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m, st), (ME_SOURCE_STARTED, S_OK));
            assert_eq!(pv.as_ptr().cast::<u16>().read_unaligned(), VT_I8);
            assert_eq!(pv.as_ptr().add(8).cast::<i64>().read_unaligned(), 777);
            let _ = PropVariantClear(pv.as_mut_ptr());

            // RequestSample negative checks: late/empty -> MF_E_NO_EVENTS_AVAILABLE,
            // absent sample -> MF_E_UNEXPECTED, ME_ERROR -> E_FAIL (never fake S_OK).
            (*ms_raw).mode.store(0, Ordering::Release);
            assert_eq!(
                safe_call_hr(mstream.as_ptr(), 8, 0, 0, 0, 0),
                MF_E_NO_EVENTS_AVAILABLE
            );
            (*ms_raw).mode.store(1, Ordering::Release);
            assert_eq!(
                safe_call_hr(mstream.as_ptr(), 8, 0, 0, 0, 0),
                MF_E_UNEXPECTED
            );
            (*ms_raw).mode.store(2, Ordering::Release);
            assert_eq!(safe_call_hr(mstream.as_ptr(), 8, 0, 0, 0, 0), E_FAIL);

            // A restart cannot recycle the old stream without a fresh announcement.
            (*src_raw).mode.store(6, Ordering::Release);
            assert_eq!(safe_call_hr(proc.as_ptr(), 8, 0, empty_pv.as_ptr() as u64, 0, 0), S_OK);
            let (m, st, _, _) = next_event(proc.as_ptr()).unwrap();
            assert_eq!((m, st), (ME_SOURCE_STARTED, MF_E_TOPO_MISSING_STREAM_DESCRIPTOR));
            assert_eq!(
                safe_call_hr(mstream.as_ptr(), 8, 0, 0, 0, 0),
                MF_E_MEDIAPROC_NOT_ACCEPTING
            );

            drop(mstream);
            drop(proc);
            drop(mon);
            drop(msn);
            drop(mtopo);
            drop(mock_src);
            drop(mock_ms);
            drop(mock_pd);
            drop(sd7);
            drop(sd0);
            drop(mt);
            drop(disc_out);
            drop(disc_src);
            drop(disc_topo);
            drop(tee_node);
            drop(tee_topo);
            drop(xform_node);
            drop(xform_topo);
            drop(empty_topo);
            drop(d);
            assert_eq!(MFShutdown(), S_OK);
        }
    }
}
