//! ID3D12Device14 (one object answers ID3D12Device..Device14).

use super::com::*;
use super::tr::{self, tr};
use super::vtables::*;
use super::{failed, register_names};
use crate::types::*;
use d3d12_metal::metal::fence::Fence as MtlFence;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, Weak};

pub struct Device {
    pub mtl: &'static d3d12_metal::metal::Device,
    health: Arc<Health>,
}

/// Shared by children and in-flight callbacks of exactly one device lifetime.
/// A late callback must never look up the current COM singleton.
#[derive(Default)]
pub(super) struct Health {
    failure: OnceLock<(HRESULT, String)>,
    fences: Mutex<HashMap<u64, Arc<MtlFence>>>,
}

impl Health {
    pub(super) fn removed(&self) -> bool {
        self.failure.get().is_some()
    }

    pub(super) fn register(&self, id: u64, f: Arc<MtlFence>) -> Result<(), HRESULT> {
        let mut fences = self.fences.lock().unwrap();
        if self.removed() {
            return Err(DXGI_ERROR_DEVICE_REMOVED);
        }
        fences.insert(id, f);
        Ok(())
    }

    pub(super) fn unregister(&self, id: u64) {
        // Dropping the last Metal fence can detach a deferred queue signal.
        // Release the registry lock first, including on the ordinary listener.
        let fence = self.fences.lock().unwrap().remove(&id);
        drop(fence);
    }

    pub(super) fn remove(&self, reason: HRESULT, diagnostic: String) {
        // Publish the reason before waking *any* waiter. Registration and
        // unregister share this lock. The registry owns each fence throughout
        // the walk. Never take queue locks or signal internal timelines here.
        let fences = self.fences.lock().unwrap();
        if self.failure.set((reason, diagnostic)).is_err() {
            return;
        }
        for f in fences.values() {
            f.signal_device_removed();
        }
        drop(fences);
        log::error!(target: "d3d", "D3D12 device removed ({reason:#010x}): {}", self.failure.get().unwrap().1);
    }
}

impl Device {
    pub(super) fn owns(&self, health: &Arc<Health>) -> bool {
        Arc::ptr_eq(&self.health, health)
    }

    /// Stable first failure for host diagnostics, paired with GetDeviceRemovedReason.
    pub fn removal_diagnostic(&self) -> Option<&str> {
        self.health.failure.get().map(|(_, detail)| detail.as_str())
    }
}

static CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for Device {
    fn class() -> &'static Class {
        class_once(&CLASS, || Class {
            name: "ID3D12Device14",
            vtbl: build_named::<Device>(
                "ID3D12Device14",
                ID3D12Device14,
                &[
                    m!("GetNodeCount" => get_node_count),
                    m!("CheckFeatureSupport" => check_feature_support),
                    m!("GetDescriptorHandleIncrementSize" => get_descriptor_handle_increment_size),
                    m!("GetDeviceRemovedReason" => get_device_removed_reason),
                    m!("SetStablePowerState" => set_stable_power_state),
                    m!("GetAdapterLuid" => get_adapter_luid),
                    m!("CreateCommandQueue" => create_command_queue),
                    m!("CreateCommandAllocator" => create_command_allocator),
                    m!("CreateCommandList" => create_command_list),
                    m!("CreateCommandList1" => create_command_list1),
                    m!("CreateFence" => create_fence),
                    m!("CreateDescriptorHeap" => create_descriptor_heap),
                    m!("CreateRenderTargetView" => super::descheap::create_render_target_view),
                    m!("CreateDepthStencilView" => super::descheap::create_depth_stencil_view),
                    m!("CreateCommittedResource" => create_committed_resource),
                    m!("CreateCommittedResource1" => create_committed_resource1),
                    m!("GetCustomHeapProperties" => get_custom_heap_properties),
                    m!("CreateConstantBufferView" => super::descheap::create_constant_buffer_view),
                    m!("CreateShaderResourceView" => super::descheap::create_shader_resource_view),
                    m!("CreateUnorderedAccessView" => super::descheap::create_unordered_access_view),
                    m!("CreateSampler" => super::descheap::create_sampler),
                    m!("CopyDescriptors" => super::descheap::copy_descriptors),
                    m!("CopyDescriptorsSimple" => super::descheap::copy_descriptors_simple),
                    m!("GetCopyableFootprints" => get_copyable_footprints),
                    m!("GetResourceAllocationInfo" => get_resource_allocation_info),
                    m!("GetResourceAllocationInfo1" => get_resource_allocation_info1),
                    m!("CreateRootSignature" => create_root_signature),
                    m!("CreateHeap" => create_heap),
                    m!("CreatePlacedResource" => create_placed_resource),
                    m!("CreateQueryHeap" => create_query_heap),
                    m!("CreateCommandSignature" => create_command_signature),
                    m!("CreateComputePipelineState" => create_compute_pipeline_state),
                    m!("CreateGraphicsPipelineState" => create_graphics_pipeline_state),
                    m!("CreatePipelineState" => create_pipeline_state),
                    m!("CreateStateObject" => create_state_object),
                    m!("AddToStateObject" => add_to_state_object),
                    m!("GetRaytracingAccelerationStructurePrebuildInfo" => get_raytracing_acceleration_structure_prebuild_info),
                    m!("MakeResident" => make_resident),
                    m!("Evict" => evict),
                    m!("EnqueueMakeResident" => enqueue_make_resident),
                    m!("SetResidencyPriority" => set_residency_priority),
                ],
            ),
            iids: &[
                IID_ID3D12Object,
                IID_ID3D12Device,
                IID_ID3D12Device1,
                IID_ID3D12Device2,
                IID_ID3D12Device3,
                IID_ID3D12Device4,
                IID_ID3D12Device5,
                IID_ID3D12Device6,
                IID_ID3D12Device7,
                IID_ID3D12Device8,
                IID_ID3D12Device9,
                IID_ID3D12Device10,
                IID_ID3D12Device11,
                IID_ID3D12Device12,
                IID_ID3D12Device13,
                IID_ID3D12Device14,
            ],
        })
    }

    fn final_release(&self) {
        // The singleton dies with its last reference; a later
        // D3D12CreateDevice makes a new one.
        let _g = CREATE_LOCK.lock().unwrap();
        let d = DEVICE.load(Ordering::Acquire) as PD;
        if !d.is_null() && std::ptr::eq(unsafe { std::ptr::addr_of!((*d).inner) }, self) {
            DEVICE.store(std::ptr::null_mut(), Ordering::Release);
        }
    }
}

pub type PD = *mut Obj<Device>;

// Serializes singleton publication, acquisition and final release. Also
// protects the weak fallback for direct Rust callers without a COM device.
static CREATE_LOCK: Mutex<Weak<Health>> = Mutex::new(Weak::new());

/// The final Release decrements before entering final_release. While holding
/// CREATE_LOCK the object is still allocated, but a zero count cannot be revived.
unsafe fn acquire_locked() -> PD {
    let d = DEVICE.load(Ordering::Acquire) as PD;
    if d.is_null() {
        return d;
    }
    let acquired = (*d).refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
        (n != 0).then(|| n + 1)
    });
    if acquired.is_ok() { d } else { std::ptr::null_mut() }
}

pub(super) unsafe fn acquire_device() -> PD {
    let _g = CREATE_LOCK.lock().unwrap();
    acquire_locked()
}

/// Return an `AddRef`'d `ID3D12Device*` for the active singleton device (or null).
pub(crate) unsafe fn current_device_iface() -> *mut c_void {
    let d = acquire_device();
    if d.is_null() {
        return std::ptr::null_mut();
    }
    let mut out = std::ptr::null_mut();
    let hr = query_out_obj(d, &IID_ID3D12Device, &mut out);
    Obj::release(d);
    if hr == S_OK { out } else { std::ptr::null_mut() }
}

// Direct Rust creation helpers are also used without a COM device. Share
// health among such live children, but don't keep their failure or pending
// fence registrations alive after the last one goes away.
pub(super) fn current_health() -> Arc<Health> {
    let mut standalone = CREATE_LOCK.lock().unwrap();
    let d = DEVICE.load(Ordering::Acquire) as PD;
    if d.is_null() {
        standalone.upgrade().unwrap_or_else(|| {
            let health = Arc::new(Health::default());
            *standalone = Arc::downgrade(&health);
            health
        })
    } else {
        unsafe { Obj::get(d).health.clone() }
    }
}

/// Object creation on a removed device must leave no usable output pointer.
unsafe fn removed(this: PD, out: *mut *mut c_void) -> bool {
    if !Obj::get(this).health.removed() {
        return false;
    }
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    true
}

const MAX_FEATURE_LEVEL: u32 = d3d12_metal::caps::FL_12_1;

pub unsafe fn create_device(adapter: *mut c_void, min_level: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = Guid::read(riid).unwrap_or_default();
    if !adapter.is_null() && Obj::<crate::dxgi::adapter::Adapter>::from_iface(adapter).is_none() {
        log::warn!(target: "d3d", "D3D12CreateDevice: adapter {adapter:?} is not one of ours; using the default adapter");
    }
    if min_level > MAX_FEATURE_LEVEL || min_level < 0x9100 {
        if !out.is_null() {
            std::ptr::write_unaligned(out, std::ptr::null_mut());
        }
        return failed!(DXGI_ERROR_UNSUPPORTED, "D3D12CreateDevice(min level {min_level:#x}, {iid:?}): max is 12_1");
    }
    let Some(mtl) = d3d12_metal::metal::device() else {
        if !out.is_null() {
            std::ptr::write_unaligned(out, std::ptr::null_mut());
        }
        return failed!(DXGI_ERROR_UNSUPPORTED, "D3D12CreateDevice: no Metal 4 device");
    };
    let g = CREATE_LOCK.lock().unwrap();
    let existing = acquire_locked();
    let d = if !existing.is_null() {
        existing
    } else if out.is_null() {
        return S_FALSE;
    } else {
        let d = Obj::new(Device { mtl, health: Arc::default() });
        DEVICE.store(d as *mut c_void, Ordering::Release);
        crate::process::register_exit_hook(d3d12_metal::metal::pipeline::flush_pso_cache_if_initialized);
        crate::process::register_exit_hook(crate::present::drain_captures_on_exit);
        d
    };
    drop(g);
    if removed(d, out) {
        Obj::release(d);
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    if out.is_null() {
        Obj::release(d);
        return S_FALSE;
    }
    let hr = query_out_obj(d, riid, out);
    Obj::release(d);
    log::info!(target: "d3d", "D3D12CreateDevice(min level {min_level:#x}, {iid:?}) -> {hr:#x} ({:?})", std::ptr::read_unaligned(out));
    if let Some(id) = tr::created(hr, out) {
        tr::set_device(id);
        tr!(Call::CreateDevice { device: id, feature_level: min_level });
    }
    register_names();
    hr
}

unsafe extern "win64" fn get_node_count(_this: PD) -> u32 {
    1
}

unsafe extern "win64" fn check_feature_support(_this: PD, feature: u32, data: *mut c_void, size: u32) -> HRESULT {
    if data.is_null() {
        return failed!(E_INVALIDARG, "CheckFeatureSupport({feature}): null data");
    }
    let buf = std::slice::from_raw_parts_mut(data as *mut u8, size as usize);
    match d3d12_metal::caps::check_feature_support(feature, buf) {
        Ok(()) => {
            log::debug!(target: "d3d", "CheckFeatureSupport({feature}, {size}) -> {:02x?}", &buf[..buf.len().min(64)]);
            S_OK
        }
        Err(d3d12_metal::caps::CapsError::InvalidArg(e)) => failed!(E_INVALIDARG, "CheckFeatureSupport: {e}"),
        Err(d3d12_metal::caps::CapsError::Unknown(f)) => failed!(E_INVALIDARG, "CheckFeatureSupport: unknown feature {f} (size {size})"),
    }
}

/// CBV/SRV/UAV and sampler descriptors are 24-byte `IRDescriptorTableEntry`s
/// (GPU handle = heap gpuAddress + i * 24); RTV/DSV are host records.
pub const DESCRIPTOR_SIZE_RESOURCE: u32 = 24;
pub const DESCRIPTOR_SIZE_RTV_DSV: u32 = 32;

unsafe extern "win64" fn get_descriptor_handle_increment_size(_this: PD, ty: u32) -> u32 {
    match ty {
        0 | 1 => DESCRIPTOR_SIZE_RESOURCE, // CBV_SRV_UAV, SAMPLER
        2 | 3 => DESCRIPTOR_SIZE_RTV_DSV,  // RTV, DSV
        _ => {
            log::warn!(target: "d3d", "GetDescriptorHandleIncrementSize({ty}): bad type");
            0
        }
    }
}

unsafe extern "win64" fn get_device_removed_reason(this: PD) -> HRESULT {
    Obj::get(this).health.failure.get().map_or(S_OK, |f| f.0)
}

unsafe extern "win64" fn set_stable_power_state(_this: PD, enable: BOOL) -> HRESULT {
    log::debug!(target: "d3d", "SetStablePowerState({enable}) ignored");
    S_OK
}

/// Struct return (MSVC): `LUID* GetAdapterLuid(this, LUID* ret)`.
unsafe extern "win64" fn get_adapter_luid(_this: PD, ret: *mut u64) -> *mut u64 {
    if !ret.is_null() {
        std::ptr::write_unaligned(ret, crate::dxgi::adapter::adapter_luid());
    }
    ret
}

// ---------------------------------------------------------------------------
// Object creation
// ---------------------------------------------------------------------------

unsafe extern "win64" fn create_command_queue(this: PD, desc: *const d3d12_metal::types::CommandQueueDesc, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::queue::create(desc, riid, out);
    tr!(Call::CreateCommandQueue { device: tr::device(), queue: tr::created(hr, out).unwrap_or(0), desc: tr::raw(desc) });
    hr
}

unsafe extern "win64" fn create_command_allocator(this: PD, ty: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::queue::create_allocator(ty, riid, out);
    tr!(Call::CreateCommandAllocator { device: tr::device(), allocator: tr::created(hr, out).unwrap_or(0), list_type: ty });
    hr
}

unsafe extern "win64" fn create_command_list(this: PD, _node: u32, ty: u32, alloc: *mut c_void, pso: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::cmdlist::create(ty, alloc, pso, riid, out);
    tr!(Call::CreateCommandList { device: tr::device(), list: tr::created(hr, out).unwrap_or(0), list_type: ty, allocator: alloc as u64, initial_pso: pso as u64 });
    hr
}

unsafe extern "win64" fn create_command_list1(this: PD, _node: u32, ty: u32, _flags: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::cmdlist::create1(ty, riid, out);
    tr!(Call::CreateCommandList { device: tr::device(), list: tr::created(hr, out).unwrap_or(0), list_type: ty, allocator: 0, initial_pso: 0 });
    hr
}

unsafe extern "win64" fn create_fence(this: PD, initial: u64, flags: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    if out.is_null() {
        return S_FALSE;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if flags & !1 != 0 {
        // SHARED / SHARED_CROSS_ADAPTER: no cross-process sharing here.
        log::warn!(target: "d3d", "CreateFence: flags {flags:#x} (sharing) ignored");
    }
    let Some(f) = d3d12_metal::metal::fence::Fence::new(initial) else { return failed!(E_OUTOFMEMORY, "CreateFence: newSharedEvent failed") };
    let o = match super::fence::Fence::new(f, flags, Obj::get(this).health.clone()) {
        Ok(f) => Obj::new(f),
        Err(hr) => return hr,
    };
    let hr = query_out_obj(o, riid, out);
    Obj::release(o);
    tr!(Call::CreateFence { device: tr::device(), fence: tr::created(hr, out).unwrap_or(0), initial_value: initial, flags });
    hr
}

unsafe extern "win64" fn create_descriptor_heap(this: PD, desc: *const d3d12_metal::types::DescriptorHeapDesc, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::descheap::create(desc, riid, out);
    tr!(
        let id = tr::created(hr, out).unwrap_or(0);
        let h = super::descheap::from_ptr(id as *mut c_void);
        Call::CreateDescriptorHeap { device: tr::device(), heap: id, desc: tr::raw(desc), cpu_start: h.map_or(0, |h| h.h.cpu_base as u64), gpu_start: h.map_or(0, |h| h.h.gpu_base) }
    );
    hr
}

unsafe extern "win64" fn create_committed_resource(
    this: PD,
    props: *const d3d12_metal::types::HeapProperties,
    heap_flags: u32,
    desc: *const d3d12_metal::types::ResourceDesc,
    state: u32,
    clear: *const d3d12_metal::types::ClearValue,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::resource::create_committed(props, heap_flags, desc, state, clear, riid, out);
    trace_committed(hr, props, heap_flags, desc, state, clear, out);
    hr
}

unsafe fn trace_committed(hr: HRESULT, props: *const d3d12_metal::types::HeapProperties, heap_flags: u32, desc: *const d3d12_metal::types::ResourceDesc, state: u32, clear: *const d3d12_metal::types::ClearValue, out: *mut *mut c_void) {
    tr!(
        let id = tr::created(hr, out).unwrap_or(0);
        Call::CreateCommittedResource { device: tr::device(), resource: id, heap_properties: tr::raw(props), heap_flags, desc: tr::raw(desc), initial_state: state, clear_value: tr::opt(clear), gpu_va: tr::resource_va(id) }
    );
}

unsafe extern "win64" fn create_committed_resource1(
    this: PD,
    props: *const d3d12_metal::types::HeapProperties,
    heap_flags: u32,
    desc: *const d3d12_metal::types::ResourceDesc,
    state: u32,
    clear: *const d3d12_metal::types::ClearValue,
    session: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    if !session.is_null() {
        return failed!(E_INVALIDARG, "CreateCommittedResource1: protected sessions are not supported");
    }
    let hr = super::resource::create_committed(props, heap_flags, desc, state, clear, riid, out);
    trace_committed(hr, props, heap_flags, desc, state, clear, out);
    hr
}

/// Struct return: `D3D12_HEAP_PROPERTIES* (this, ret, nodeMask, heapType)`.
unsafe extern "win64" fn get_custom_heap_properties(_this: PD, ret: *mut d3d12_metal::types::HeapProperties, _node: u32, ty: u32) -> *mut d3d12_metal::types::HeapProperties {
    if !ret.is_null() {
        std::ptr::write_unaligned(ret, d3d12_metal::types::HeapProperties { Type: ty, ..Default::default() }.custom());
    }
    ret
}

// ---------------------------------------------------------------------------
// Layout queries
// ---------------------------------------------------------------------------

unsafe extern "win64" fn get_copyable_footprints(
    _this: PD,
    desc: *const d3d12_metal::types::ResourceDesc,
    first: u32,
    n: u32,
    base: u64,
    layouts: *mut d3d12_metal::layout::PlacedFootprint,
    rows: *mut u32,
    row_sizes: *mut u64,
    total: *mut u64,
) {
    let parsed_desc = (!desc.is_null()).then(|| std::ptr::read_unaligned(desc));
    let r = parsed_desc.as_ref().and_then(|d| d3d12_metal::layout::copyable_footprints(d, first, n, base));
    let Some((ls, t)) = r else {
        log::warn!(target: "d3d", "GetCopyableFootprints({parsed_desc:?}, {first}, {n}): invalid");
        for i in 0..n as usize {
            if !layouts.is_null() {
                std::ptr::write_unaligned(layouts.add(i), Default::default());
            }
            if !rows.is_null() {
                std::ptr::write_unaligned(rows.add(i), u32::MAX);
            }
            if !row_sizes.is_null() {
                std::ptr::write_unaligned(row_sizes.add(i), u64::MAX);
            }
        }
        if !total.is_null() {
            std::ptr::write_unaligned(total, u64::MAX);
        }
        return;
    };
    for (i, l) in ls.iter().enumerate() {
        if !layouts.is_null() {
            std::ptr::write_unaligned(layouts.add(i), l.footprint);
        }
        if !rows.is_null() {
            std::ptr::write_unaligned(rows.add(i), l.num_rows);
        }
        if !row_sizes.is_null() {
            std::ptr::write_unaligned(row_sizes.add(i), l.row_size);
        }
    }
    if !total.is_null() {
        std::ptr::write_unaligned(total, t);
    }
}

unsafe fn compute_allocation_info(
    n: u32,
    descs: *const d3d12_metal::types::ResourceDesc,
    infos1: *mut d3d12_metal::types::AllocationInfo1,
) -> d3d12_metal::types::AllocationInfo {
    use d3d12_metal::types::{AllocationInfo, AllocationInfo1};
    let fail = AllocationInfo { SizeInBytes: u64::MAX, Alignment: 0 };
    if n == 0 {
        return AllocationInfo { SizeInBytes: 0, Alignment: 0 };
    }
    if descs.is_null() {
        return fail;
    }
    let (mut size, mut align) = (0u64, 0u64);
    for i in 0..n as usize {
        let d = std::ptr::read_unaligned(descs.add(i));
        match d3d12_metal::metal::resource::allocation_info(&d) {
            Ok((s, a)) => {
                let off = size.div_ceil(a).saturating_mul(a);
                if !infos1.is_null() {
                    std::ptr::write_unaligned(
                        infos1.add(i),
                        AllocationInfo1 { Offset: off, Alignment: a, SizeInBytes: s },
                    );
                }
                size = off.saturating_add(s);
                align = align.max(a);
            }
            Err(e) => {
                log::debug!(target: "d3d", "GetResourceAllocationInfo({d:?}): {e:?}");
                if !infos1.is_null() {
                    for j in 0..n as usize {
                        std::ptr::write_unaligned(
                            infos1.add(j),
                            AllocationInfo1 { Offset: u64::MAX, Alignment: 0, SizeInBytes: u64::MAX },
                        );
                    }
                }
                return fail;
            }
        }
    }
    let total = if align > 0 { size.div_ceil(align).saturating_mul(align) } else { size };
    AllocationInfo { SizeInBytes: total, Alignment: align }
}

/// Struct return: `D3D12_RESOURCE_ALLOCATION_INFO* (this, ret, mask, n, descs)`.
unsafe extern "win64" fn get_resource_allocation_info(
    _this: PD,
    ret: *mut d3d12_metal::types::AllocationInfo,
    _mask: u32,
    n: u32,
    descs: *const d3d12_metal::types::ResourceDesc,
) -> *mut d3d12_metal::types::AllocationInfo {
    std::ptr::write_unaligned(ret, compute_allocation_info(n, descs, std::ptr::null_mut()));
    ret
}

/// Struct return: `D3D12_RESOURCE_ALLOCATION_INFO* (this, ret, mask, n, descs, infos1)`.
unsafe extern "win64" fn get_resource_allocation_info1(
    _this: PD,
    ret: *mut d3d12_metal::types::AllocationInfo,
    _mask: u32,
    n: u32,
    descs: *const d3d12_metal::types::ResourceDesc,
    infos1: *mut d3d12_metal::types::AllocationInfo1,
) -> *mut d3d12_metal::types::AllocationInfo {
    std::ptr::write_unaligned(ret, compute_allocation_info(n, descs, infos1));
    ret
}

unsafe extern "win64" fn create_root_signature(this: PD, _node: u32, blob: *const u8, size: usize, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::pso::create_root_signature(blob, size, riid, out);
    tr!(Call::CreateRootSignature { device: tr::device(), root_signature: tr::created(hr, out).unwrap_or(0), blob: tr::raw_n(blob, size) });
    hr
}

unsafe extern "win64" fn create_heap(this: PD, desc: *const d3d12_metal::types::HeapDesc, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::heap::create_heap(desc, riid, out);
    tr!(Call::CreateHeap { device: tr::device(), heap: tr::created(hr, out).unwrap_or(0), desc: tr::raw(desc) });
    hr
}

unsafe extern "win64" fn create_placed_resource(
    this: PD,
    heap: *mut c_void,
    offset: u64,
    desc: *const d3d12_metal::types::ResourceDesc,
    state: u32,
    clear: *const d3d12_metal::types::ClearValue,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::heap::create_placed_resource(heap, offset, desc, state, clear, riid, out);
    tr!(
        let id = tr::created(hr, out).unwrap_or(0);
        Call::CreatePlacedResource { device: tr::device(), resource: id, heap: heap as u64, offset, desc: tr::raw(desc), initial_state: state, clear_value: tr::opt(clear), gpu_va: tr::resource_va(id) }
    );
    hr
}

unsafe extern "win64" fn create_query_heap(this: PD, desc: *const super::heap::QueryHeapDesc, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::heap::create_query_heap(desc, riid, out);
    tr!(Call::CreateQueryHeap { device: tr::device(), heap: tr::created(hr, out).unwrap_or(0), desc: tr::raw(desc) });
    hr
}

unsafe extern "win64" fn create_command_signature(this: PD, desc: *const super::pso::CommandSignatureDesc, rs: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::pso::create_command_signature(desc, rs, riid, out);
    tr!(
        let (stride, args) = if desc.is_null() {
            (0, &[][..])
        } else {
            let d = std::ptr::read_unaligned(desc);
            (d.byte_stride, tr::raw_n(d.args, d.num_args as usize))
        };
        Call::CreateCommandSignature { device: tr::device(), signature: tr::created(hr, out).unwrap_or(0), root_signature: rs as u64, byte_stride: stride, arguments: args }
    );
    hr
}

unsafe extern "win64" fn create_compute_pipeline_state(this: PD, desc: *const super::pso::ComputePipelineDesc, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    let hr = super::pso::create_compute_pipeline(desc, riid, out);
    tr!(
        let (rs, cs, flags) = if desc.is_null() { (0, &[][..], 0) } else { ((*desc).root_signature as u64, (*desc).cs.bytes().unwrap_or(&[]), (*desc).flags) };
        Call::CreateComputePipelineState { device: tr::device(), pso: tr::created(hr, out).unwrap_or(0), root_signature: rs, cs, flags }
    );
    hr
}

unsafe extern "win64" fn create_graphics_pipeline_state(this: PD, desc: *const u8, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    super::pso::create_graphics_pipeline(desc, riid, out)
}

unsafe extern "win64" fn create_pipeline_state(this: PD, desc: *const super::pso::StreamDesc, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    super::pso::create_pipeline_state(desc, riid, out)
}

unsafe extern "win64" fn create_state_object(
    this: PD,
    desc: *const d3d12_metal::rt::pipeline::RawStateObjectDesc,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    super::pso::create_state_object(desc, riid, out)
}

unsafe extern "win64" fn add_to_state_object(
    this: PD,
    addition: *const d3d12_metal::rt::pipeline::RawStateObjectDesc,
    base: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if removed(this, out) { return DXGI_ERROR_DEVICE_REMOVED; }
    super::pso::add_to_state_object(addition, base, riid, out)
}

unsafe extern "win64" fn get_raytracing_acceleration_structure_prebuild_info(
    _this: PD,
    desc: *const d3d12_metal::rt::d3d::BuildInputs,
    info: *mut d3d12_metal::rt::d3d::PrebuildInfo,
) {
    if info.is_null() {
        return;
    }
    if desc.is_null() {
        std::ptr::write_unaligned(info, Default::default());
        return;
    }
    let d = std::ptr::read_unaligned(desc);
    match d3d12_metal::rt::d3d::Inputs::from_raw(&d).and_then(|i| d3d12_metal::rt::accel::prebuild_info(&i)) {
        Ok(pi) => {
            log::trace!(target: "d3d", "GetRaytracingAccelerationStructurePrebuildInfo({d:?}) -> {pi:?}");
            std::ptr::write_unaligned(info, pi);
        }
        Err(e) => {
            log::warn!(target: "d3d", "GetRaytracingAccelerationStructurePrebuildInfo({d:?}): {e}");
            std::ptr::write_unaligned(info, Default::default());
        }
    }
}

unsafe extern "win64" fn make_resident(_this: PD, _n: u32, _objects: *const *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn evict(_this: PD, _n: u32, _objects: *const *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn enqueue_make_resident(this: PD, _flags: u32, _n: u32, _objects: *const *mut c_void, fence: *mut c_void, value: u64) -> HRESULT {
    if Obj::get(this).health.removed() { return DXGI_ERROR_DEVICE_REMOVED; }
    if !fence.is_null() {
        let Some(f) = super::fence::from_ptr(fence) else {
            return failed!(E_INVALIDARG, "EnqueueMakeResident: foreign fence {fence:?}");
        };
        if !Obj::get(this).owns(&f.health) { return E_INVALIDARG; }
        f.f.signal_cpu(value);
    }
    S_OK
}

unsafe extern "win64" fn set_residency_priority(_this: PD, _n: u32, _objects: *const *mut c_void, _priorities: *const u32) -> HRESULT {
    S_OK
}

/// Pure-integer leaf `ID3D12Device` COM methods (`<= 8` integer args, no XMM args, never
/// re-enter guest code) eligible for `DF_PLAIN` direct calls.
pub(crate) fn plain_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        vec![
            get_node_count as *const () as usize,
            check_feature_support as *const () as usize,
            get_descriptor_handle_increment_size as *const () as usize,
            get_device_removed_reason as *const () as usize,
            set_stable_power_state as *const () as usize,
            get_adapter_luid as *const () as usize,
            create_command_queue as *const () as usize,
            create_command_allocator as *const () as usize,
            create_command_list as *const () as usize,
            create_command_list1 as *const () as usize,
            create_fence as *const () as usize,
            create_descriptor_heap as *const () as usize,
            create_committed_resource as *const () as usize,
            get_custom_heap_properties as *const () as usize,
            get_resource_allocation_info as *const () as usize,
            get_resource_allocation_info1 as *const () as usize,
            create_root_signature as *const () as usize,
            create_heap as *const () as usize,
            create_placed_resource as *const () as usize,
            create_query_heap as *const () as usize,
            create_command_signature as *const () as usize,
            get_raytracing_acceleration_structure_prebuild_info as *const () as usize,
            make_resident as *const () as usize,
            evict as *const () as usize,
            enqueue_make_resident as *const () as usize,
            set_residency_priority as *const () as usize,
        ]
        .into_boxed_slice()
    })
}

/// Pure-integer 9-arg leaf `ID3D12Device` COM methods whose 9th (stack) argument is a single
/// 8-byte pointer so Apple AAPCS64 stack layout matches Win64 8-byte qword slots (`DF_PLAIN_STACK`).
pub(crate) fn plain_stack_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        vec![
            get_copyable_footprints as *const () as usize,
            create_committed_resource1 as *const () as usize,
        ]
        .into_boxed_slice()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use d3d12_metal::metal::resource::{DEFAULT_ALIGNMENT, SMALL_ALIGNMENT};
    use d3d12_metal::types::{dim, AllocationInfo, AllocationInfo1, ResourceDesc};

    #[test]
    fn get_resource_allocation_info_rejects_unsupported_4k_and_populates_info1() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        unsafe {
            // 128x128x32 mips=4 R8_UNORM requires 16 KiB on Metal, so Alignment=4096 must
            // return SizeInBytes=UINT64_MAX, Alignment=0 (D3D12 small-alignment probe failure).
            let probe_4k = ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Alignment: SMALL_ALIGNMENT,
                Width: 128,
                Height: 128,
                DepthOrArraySize: 32,
                MipLevels: 4,
                Format: 61,
                SampleCount: 1,
                ..Default::default()
            };
            let mut info = AllocationInfo::default();
            get_resource_allocation_info(std::ptr::null_mut(), &mut info, 0, 1, &probe_4k);
            assert_eq!(info, AllocationInfo { SizeInBytes: u64::MAX, Alignment: 0 });

            // Multi-resource GetResourceAllocationInfo1 with a 4 KiB small texture + 64 KiB array.
            let small = ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Alignment: SMALL_ALIGNMENT,
                Width: 64,
                Height: 64,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 61,
                SampleCount: 1,
                ..Default::default()
            };
            let large = ResourceDesc { Alignment: 0, ..probe_4k };
            let descs = [small, large];
            let mut infos1 = [AllocationInfo1::default(); 2];
            get_resource_allocation_info1(
                std::ptr::null_mut(),
                &mut info,
                0,
                2,
                descs.as_ptr(),
                infos1.as_mut_ptr(),
            );
            assert_eq!(infos1[0].Offset, 0);
            assert_eq!(infos1[0].Alignment, SMALL_ALIGNMENT);
            assert!(infos1[0].SizeInBytes >= SMALL_ALIGNMENT);
            assert_eq!(infos1[1].Alignment, DEFAULT_ALIGNMENT);
            assert_eq!(infos1[1].Offset, DEFAULT_ALIGNMENT);
            assert_eq!(info.Alignment, DEFAULT_ALIGNMENT);
            assert_eq!(info.SizeInBytes, infos1[1].Offset + infos1[1].SizeInBytes);
        }
    }
}



