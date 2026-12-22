//! `ID3D11Device` (43 base slots) / `ID3D11Device1` (50 total slots) and
//! `IDXGIDevice1` tear-off + D3D11-aware DXGI adapter/factory bridge.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use d3d12_metal::metal::cmdlist::CopyLoc;
use d3d12_metal::metal::device::Device as MtlDevice;
use d3d12_metal::metal::query::QueryHeap;
use d3d12_metal::metal::queue::Queue;
use d3d12_metal::metal::resource::Resource as MtlResource;
use d3d12_metal::metal::views;
use d3d12_metal::types::{dim, heap_type, HeapProperties, ResourceDesc};
use dxil_metal::dxbc::{Container, ProgramKind};
use dxil_metal::root_signature::RootSignature;
use dxil_metal::signature::{read_signature, SignatureKind};
use dxil_metal::InputElement;

use crate::dxgi::swapchain::{FullscreenDesc, SwapChainDesc, SwapChainDesc1};
use crate::types::*;

use super::com::*;
use super::context::{D3d11Context, FrameStats, ImmediateExec};
use super::resources::*;
use super::sm5;
use super::state::*;
use super::types::*;

/// Exact Windows x64 `ID3D11Device` base vtable length (slots 0..42).
pub const ID3D11_DEVICE_BASE_SLOTS: usize = 43;
/// Exact Windows x64 `ID3D11Device1` vtable length (slots 0..49).
pub const ID3D11_DEVICE1_TOTAL_SLOTS: usize = 50;
/// Exact Windows x64 `IDXGIDevice` base vtable length (slots 0..11).
pub const IDXGI_DEVICE_BASE_SLOTS: usize = 12;
/// Exact Windows x64 `IDXGIDevice1` vtable length (slots 0..13).
pub const IDXGI_DEVICE1_TOTAL_SLOTS: usize = 14;
/// Exact Windows x64 `IDXGIDevice3` vtable length (slots 0..17).
pub const IDXGI_DEVICE3_TOTAL_SLOTS: usize = 18;

const QUERY_POOL_CHUNK: u32 = 4096;
/// 2048 x 8-byte slots = 16 KiB (one Apple Silicon page) per shared query readback buffer.
const QUERY_RB_CHUNK_SLOTS: u32 = 2048;
/// Cap total batched initial-upload staging bytes held in an open immediate command list
/// before flushing, bounding peak loading-screen memory (especially on iOS).
const MAX_BATCHED_INIT_UPLOAD: usize = if cfg!(target_os = "ios") { 8 << 20 } else { 64 << 20 };

/// Shared pool of `QueryHeap` slots for D3D11 timestamp and occlusion queries.
/// Apple AGX caps total `MTL4CounterHeap` objects per process at ~32, and pooling
/// 4096 occlusion slots per heap (well below `MAX_VIS_CHUNK_ENTRIES`) avoids
/// allocating a dedicated visibility-result `MTLBuffer` per occlusion query.
struct QuerySlotPool {
    heap_kind: u32,
    heaps: Vec<Arc<QueryHeap>>,
    free: Vec<(usize, u32)>,
    next_slot: u32,
}

impl QuerySlotPool {
    fn new(heap_kind: u32) -> Self {
        Self { heap_kind, heaps: Vec::new(), free: Vec::new(), next_slot: 0 }
    }

    fn alloc(&mut self) -> Option<(Arc<QueryHeap>, u32)> {
        if let Some((idx, slot)) = self.free.pop() {
            return Some((self.heaps[idx].clone(), slot));
        }
        if self.heaps.is_empty() || self.next_slot >= QUERY_POOL_CHUNK {
            let h = QueryHeap::new(self.heap_kind, QUERY_POOL_CHUNK).ok()?;
            self.heaps.push(Arc::new(h));
            self.next_slot = 0;
        }
        let slot = self.next_slot;
        self.next_slot += 1;
        Some((self.heaps.last()?.clone(), slot))
    }

    fn free(&mut self, heap: &Arc<QueryHeap>, slot: u32) {
        if let Some(idx) = self.heaps.iter().position(|h| Arc::ptr_eq(h, heap)) {
            self.free.push((idx, slot));
        }
    }
}

/// Sub-allocator of 8-byte query readback slots out of shared 16 KiB `READBACK`
/// buffers, avoiding one page-aligned `MTLBuffer` allocation per query.
#[derive(Default)]
struct QueryReadbackPool {
    bufs: Vec<Arc<MtlResource>>,
    free: Vec<(usize, u64)>,
    next_slot: u32,
}

impl QueryReadbackPool {
    fn alloc(&mut self) -> Option<(Arc<MtlResource>, u64)> {
        if let Some((idx, off)) = self.free.pop() {
            return Some((self.bufs[idx].clone(), off));
        }
        if self.bufs.is_empty() || self.next_slot >= QUERY_RB_CHUNK_SLOTS {
            let rdesc = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: (QUERY_RB_CHUNK_SLOTS as u64) * 8,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: heap_type::READBACK, ..Default::default() };
            let r = Arc::new(new_committed_resource(&rdesc, &hp, "d3d11 query rb pool").ok()?);
            r.register_ptr();
            self.bufs.push(r);
            self.next_slot = 0;
        }
        let off = (self.next_slot as u64) * 8;
        self.next_slot += 1;
        Some((self.bufs.last()?.clone(), off))
    }

    fn free(&mut self, buf: &Arc<MtlResource>, offset: u64) {
        if let Some(idx) = self.bufs.iter().position(|b| Arc::ptr_eq(b, buf)) {
            self.free.push((idx, offset));
        }
    }
}

/// Size-class pool for dedicated `Map(WRITE_DISCARD)` dynamic buffers (`> 64 KiB` or
/// `BIND_SHADER_RESOURCE`), recycled once `Queue::timeline` finishes with them.
#[derive(Default)]
pub struct DynamicBufPool {
    in_flight: VecDeque<(u64, u64, Arc<MtlResource>)>,
    ready: HashMap<u64, Vec<Arc<MtlResource>>>,
    ready_bytes: u64,
}

const MAX_DYNAMIC_POOL_BYTES: u64 = if cfg!(target_os = "ios") { 16 << 20 } else { 64 << 20 };

impl DynamicBufPool {
    fn reclaim(&mut self, completed: u64) {
        while self.in_flight.front().is_some_and(|entry| entry.0 <= completed) {
            let (_, class_size, buf) = self.in_flight.pop_front().unwrap();
            if Arc::strong_count(&buf) == 1
                && self.ready_bytes.saturating_add(class_size) <= MAX_DYNAMIC_POOL_BYTES
            {
                self.ready.entry(class_size).or_default().push(buf);
                self.ready_bytes = self.ready_bytes.saturating_add(class_size);
            }
        }
    }

    pub fn acquire(&mut self, class_size: u64, completed: u64) -> Result<Arc<MtlResource>, String> {
        self.reclaim(completed);
        if let Some(bucket) = self.ready.get_mut(&class_size) {
            if let Some(buf) = bucket.pop() {
                self.ready_bytes = self.ready_bytes.saturating_sub(class_size);
                return Ok(buf);
            }
        }
        let rdesc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: class_size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let hp = HeapProperties { Type: heap_type::UPLOAD, ..Default::default() };
        let mtl = Arc::new(
            new_committed_resource(&rdesc, &hp, "d3d11 dynamic pool")
                .map_err(|e| format!("{e:?}"))?,
        );
        mtl.register_ptr();
        Ok(mtl)
    }

    pub fn retire(&mut self, timeline_val: u64, class_size: u64, buf: Arc<MtlResource>) {
        self.in_flight.push_back((timeline_val, class_size, buf));
    }
}

/// Shared core behind an `ID3D11Device` and all of its children.
pub struct DeviceCore {
    pub mtl: &'static MtlDevice,
    pub queue: Arc<Queue>,
    pub feature_level: u32,
    pub creation_flags: u32,
    /// The layer entry points receive an explicit DXGI adapter. Preserve its
    /// COM identity and parent even when the primary device view changes.
    pub(crate) core_adapter: OnceLock<super::context::ComRef>,
    pub exception_mode: AtomicU32,
    pub removed_reason: Mutex<HRESULT>,
    /// Lock-free mirror of `removed_reason != S_OK` updated by [`Self::mark_removed`].
    removed_flag: AtomicBool,
    keyed_opens: Mutex<Vec<std::sync::Weak<KeyedMutexOpen>>>,
    pub gfx_rs: Arc<RootSignature>,
    pub compute_rs: Arc<RootSignature>,
    pub gfx_psos: Mutex<HashMap<GraphicsPsoKey, Arc<CachedGfxPso>>>,
    /// Shared timestamp & occlusion query heap pools (avoids AGX's ~32 counter-heap
    /// ceiling and per-query visibility buffer allocations).
    timestamp_pool: Mutex<QuerySlotPool>,
    occlusion_pool: Mutex<QuerySlotPool>,
    /// Separate 8-byte readback slot pools so occlusion GPU copies never set
    /// `TS_RB_GPU_WRITTEN` on a timestamp readback buffer.
    ts_readback_pool: Mutex<QueryReadbackPool>,
    occ_readback_pool: Mutex<QueryReadbackPool>,
    /// Immediate Metal 4 command encoder/ring backend.
    pub imm_exec: Mutex<ImmediateExec>,
    /// Recycled dedicated dynamic buffers (`> 64 KiB` or `BIND_SHADER_RESOURCE`).
    pub dynamic_pool: Arc<Mutex<DynamicBufPool>>,
    /// Monotonic state-object ID generator for shaders & input layouts.
    next_state_id: AtomicU32,
    /// Canonical per-device state ID interners for compact `GraphicsPsoKey`s.
    blend_ids: Mutex<HashMap<d3d12_metal::state::BlendDesc, u32>>,
    raster_ids: Mutex<HashMap<RasterKey, u32>>,
    ds_ids: Mutex<HashMap<d3d12_metal::state::DepthStencilState, u32>>,
    /// True once any resource on this device has been shared with another device.
    pub has_shared_resources: AtomicBool,
    /// Bumped whenever a CB/SRV/UAV resource swaps its backing or changes minLOD.
    pub desc_resource_version: AtomicU64,
    /// Non-owning pointer to the primary `Obj<D3d11Device>` while alive (0 once released).
    pub device_com: AtomicUsize,
    /// Non-owning pointer to the immediate `Obj<D3d11Context>` (owned by `D3d11Device`).
    pub imm_ctx_com: AtomicUsize,
    pub gpu_thread_priority: AtomicI32,
    pub max_frame_latency: AtomicU32,
}

impl DeviceCore {
    pub fn new(
        mtl: &'static MtlDevice,
        queue: Arc<Queue>,
        feature_level: u32,
        creation_flags: u32,
    ) -> Result<Arc<Self>, HRESULT> {
        let dynamic_pool = Arc::new(Mutex::new(DynamicBufPool::default()));
        let mut imm_exec = ImmediateExec::new(queue.clone(), dynamic_pool.clone())
            .map_err(|e| d11_failed!(E_OUTOFMEMORY, "D3D11 immediate exec init: {e}"))?;
        Ok(Arc::new_cyclic(|device| Self {
            mtl,
            queue,
            feature_level,
            creation_flags,
            core_adapter: OnceLock::new(),
            exception_mode: AtomicU32::new(0),
            removed_reason: Mutex::new(S_OK),
            removed_flag: AtomicBool::new(false),
            keyed_opens: Mutex::new(Vec::new()),
            gfx_rs: build_graphics_root_signature(),
            compute_rs: build_compute_root_signature(),
            gfx_psos: Mutex::new(HashMap::new()),
            timestamp_pool: Mutex::new(QuerySlotPool::new(
                d3d12_metal::metal::query::heap_type::TIMESTAMP,
            )),
            occlusion_pool: Mutex::new(QuerySlotPool::new(
                d3d12_metal::metal::query::heap_type::OCCLUSION,
            )),
            ts_readback_pool: Mutex::new(QueryReadbackPool::default()),
            occ_readback_pool: Mutex::new(QueryReadbackPool::default()),
            imm_exec: {
                imm_exec.device = device.clone();
                Mutex::new(imm_exec)
            },
            dynamic_pool,
            next_state_id: AtomicU32::new(1),
            blend_ids: Mutex::new(HashMap::new()),
            raster_ids: Mutex::new(HashMap::new()),
            ds_ids: Mutex::new(HashMap::new()),
            has_shared_resources: AtomicBool::new(false),
            desc_resource_version: AtomicU64::new(1),
            device_com: AtomicUsize::new(0),
            imm_ctx_com: AtomicUsize::new(0),
            gpu_thread_priority: AtomicI32::new(0),
            max_frame_latency: AtomicU32::new(3),
        }))
    }

    pub fn alloc_state_id(&self) -> u32 {
        self.next_state_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn intern_blend_id(&self, desc: d3d12_metal::state::BlendDesc) -> u32 {
        let mut m = self.blend_ids.lock().unwrap();
        if let Some(&id) = m.get(&desc) {
            return id;
        }
        let id = (m.len() as u32) + 1;
        m.insert(desc, id);
        id
    }

    pub fn intern_raster_id(&self, key: RasterKey) -> u32 {
        let mut m = self.raster_ids.lock().unwrap();
        if let Some(&id) = m.get(&key) {
            return id;
        }
        let id = (m.len() as u32) + 1;
        m.insert(key, id);
        id
    }

    pub fn intern_ds_id(&self, state: d3d12_metal::state::DepthStencilState) -> u32 {
        let mut m = self.ds_ids.lock().unwrap();
        if let Some(&id) = m.get(&state) {
            return id;
        }
        let id = (m.len() as u32) + 1;
        m.insert(state, id);
        id
    }

    #[inline]
    pub fn bump_desc_resource_version(&self) {
        self.desc_resource_version.fetch_add(1, Ordering::Release);
    }

    #[inline]
    pub fn desc_resource_version(&self) -> u64 {
        self.desc_resource_version.load(Ordering::Acquire)
    }

    #[inline]
    pub(super) fn is_removed(&self) -> bool {
        self.removed_flag.load(Ordering::Acquire)
    }

    pub(super) fn track_keyed_open(&self, open: &Arc<KeyedMutexOpen>) -> Result<(), HRESULT> {
        let mut opens = self.keyed_opens.lock().unwrap();
        if self.is_removed() {
            return Err(DXGI_ERROR_DEVICE_REMOVED);
        }
        if opens.len() == opens.capacity() {
            opens.retain(|weak| weak.strong_count() != 0);
            opens.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        }
        opens.push(Arc::downgrade(open));
        Ok(())
    }

    pub(super) fn mark_removed(&self, reason: HRESULT) {
        *self.removed_reason.lock().unwrap() = reason;
        self.removed_flag.store(reason != S_OK, Ordering::Release);
        let opens = std::mem::take(&mut *self.keyed_opens.lock().unwrap());
        for open in opens.into_iter().filter_map(|weak| weak.upgrade()) {
            open.revoke();
        }
    }

    /// Submit all recorded immediate commands to the Metal 4 queue.
    pub fn flush_immediate(&self) -> u64 {
        self.imm_exec.lock().unwrap().flush()
    }

    /// Snapshot and reset per-frame immediate execution counters (called on `Present`).
    pub fn take_frame_stats(&self) -> FrameStats {
        self.imm_exec.lock().unwrap().take_frame_stats()
    }

    /// Submit all recorded immediate commands and wait for GPU completion.
    pub fn flush_and_wait_idle(&self) {
        self.imm_exec.lock().unwrap().flush();
        self.queue.wait_idle();
    }

    pub fn alloc_timestamp_query_slot(&self) -> Option<(Arc<QueryHeap>, u32)> {
        self.timestamp_pool.lock().unwrap().alloc()
    }

    pub fn free_timestamp_query_slot(&self, heap: &Arc<QueryHeap>, slot: u32) {
        if let Ok(mut pool) = self.timestamp_pool.lock() {
            pool.free(heap, slot);
        }
    }

    pub fn alloc_occlusion_query_slot(&self) -> Option<(Arc<QueryHeap>, u32)> {
        self.occlusion_pool.lock().unwrap().alloc()
    }

    pub fn free_occlusion_query_slot(&self, heap: &Arc<QueryHeap>, slot: u32) {
        if let Ok(mut pool) = self.occlusion_pool.lock() {
            pool.free(heap, slot);
        }
    }

    pub fn alloc_query_readback_slot(&self, is_ts: bool) -> Option<(Arc<MtlResource>, u64)> {
        let pool = if is_ts { &self.ts_readback_pool } else { &self.occ_readback_pool };
        pool.lock().unwrap().alloc()
    }

    pub fn free_query_readback_slot(&self, buf: &Arc<MtlResource>, offset: u64, is_ts: bool) {
        let pool = if is_ts { &self.ts_readback_pool } else { &self.occ_readback_pool };
        if let Ok(mut g) = pool.lock() {
            g.free(buf, offset);
        }
    }

    /// Upload initial subresource bytes onto the immediate executor's open command
    /// list (batching `CreateBuffer` copies into one submission without stalling).
    pub unsafe fn upload_initial_buffer(
        &self,
        dst: &Arc<MtlResource>,
        data: *const u8,
        byte_len: usize,
    ) -> Result<(), String> {
        self.upload_initial_buffer_inner(dst, data, byte_len, None)
    }

    unsafe fn upload_initial_buffer_inner(
        &self,
        dst: &Arc<MtlResource>,
        data: *const u8,
        byte_len: usize,
        track: Option<&Arc<ResourceCore>>,
    ) -> Result<(), String> {
        if byte_len == 0 {
            return Ok(());
        }
        if let Some(cpu) = dst.cpu_ptr() {
            std::ptr::copy_nonoverlapping(data, cpu, byte_len);
            return Ok(());
        }
        let mut exec = self.imm_exec.lock().unwrap();
        exec.ensure_open()?;
        let (up, up_off, cpu) = exec.alloc_upload_slice(byte_len, 256)?;
        std::ptr::copy_nonoverlapping(data, cpu, byte_len);
        exec.cl.copy_buffer(dst, 0, &up, up_off, byte_len as u64)?;
        exec.has_work = true;
        exec.keep_mtl(dst);
        if let Some(res) = track {
            exec.track_mappable_res(res);
        }
        exec.pending_init_upload_bytes = exec.pending_init_upload_bytes.saturating_add(byte_len);
        if exec.pending_init_upload_bytes >= MAX_BATCHED_INIT_UPLOAD {
            exec.flush();
        }
        Ok(())
    }

    /// Unbind any output-merger render target views referencing `resource` on the immediate
    /// context (required by `IDXGISurface1::GetDC`).
    pub(crate) fn unbind_rtv_resource(&self, resource: &Arc<ResourceCore>) {
        let p = self.imm_ctx_com.load(Ordering::Acquire) as *mut Obj<super::context::D3d11Context>;
        if p.is_null() {
            return;
        }
        let mut released = Vec::new();
        {
            let ctx = unsafe { Obj::get(p) };
            let mut st = ctx.state.lock().unwrap();
            let mut unbound = false;
            for slot in &mut st.rtvs {
                if slot.rtv.as_ref().is_some_and(|v| Arc::ptr_eq(&v.resource, resource)) {
                    released.push(std::mem::take(&mut slot.com));
                    slot.rtv = None;
                    unbound = true;
                }
            }
            if unbound {
                st.rt_dirty = true;
                st.pso_dirty = true;
            }
        }
        drop(released);
    }

    /// Upload initial texture subresources (`pInitialData[0..subresource_count]`),
    /// batched onto the immediate executor's open command list.
    pub unsafe fn upload_initial_texture(
        &self,
        dst: &Arc<MtlResource>,
        initial: *const D3D11_SUBRESOURCE_DATA,
    ) -> Result<(), String> {
        self.upload_initial_texture_inner(dst, initial, None)
    }

    unsafe fn upload_initial_texture_inner(
        &self,
        dst: &Arc<MtlResource>,
        initial: *const D3D11_SUBRESOURCE_DATA,
        track: Option<&Arc<ResourceCore>>,
    ) -> Result<(), String> {
        let sub_count = dst.desc.subresource_count();
        let (layouts, total) = d3d12_metal::layout::copyable_footprints(&dst.desc, 0, sub_count, 0)
            .ok_or_else(|| format!("copyable_footprints failed for {:?}", dst.desc))?;
        let alloc_len =
            usize::try_from(total.max(16)).map_err(|_| "init texture upload size overflow".to_string())?;

        let mut exec = self.imm_exec.lock().unwrap();
        exec.ensure_open()?;
        let (up, up_off, dst_base) = exec.alloc_upload_slice(alloc_len, 512)?;

        let mut copied = false;
        for (i, lay) in layouts.iter().enumerate() {
            let sd = std::ptr::read_unaligned(initial.add(i));
            if sd.pSysMem.is_null() {
                continue;
            }
            let mut fp = lay.footprint;
            let num_rows = lay.num_rows as usize;
            let row_size = lay.row_size as usize;
            let depth = fp.depth.max(1) as usize;
            let dst_row_pitch = fp.row_pitch as usize;
            let dst_slice_pitch = dst_row_pitch * num_rows;
            let src_row_pitch = if sd.SysMemPitch == 0 { row_size } else { sd.SysMemPitch as usize };
            let src_slice_pitch = if sd.SysMemSlicePitch == 0 {
                src_row_pitch * num_rows
            } else {
                sd.SysMemSlicePitch as usize
            };
            let src_base = sd.pSysMem as *const u8;
            let sub_dst = dst_base.add(fp.offset as usize);
            for z in 0..depth {
                for y in 0..num_rows {
                    let s = src_base.add(z * src_slice_pitch + y * src_row_pitch);
                    let d = sub_dst.add(z * dst_slice_pitch + y * dst_row_pitch);
                    std::ptr::copy_nonoverlapping(s, d, row_size);
                }
            }
            fp.offset += up_off;
            exec.cl.copy_texture_region(
                CopyLoc::Subresource(dst, i as u32),
                [0, 0, 0],
                CopyLoc::Footprint(&up, fp),
                None,
            )?;
            if !copied {
                exec.has_work = true;
                exec.keep_mtl(dst);
                if let Some(res) = track {
                    exec.track_mappable_res(res);
                }
                copied = true;
            }
        }
        if copied {
            exec.pending_init_upload_bytes = exec.pending_init_upload_bytes.saturating_add(alloc_len);
            if exec.pending_init_upload_bytes >= MAX_BATCHED_INIT_UPLOAD {
                exec.flush();
            }
        }
        Ok(())
    }
}

/// The duplication producer owns key 0 for this whole call. Complete the
/// upload before key 1 can wake a consumer on a different Metal queue.
pub(crate) fn upload_duplication_bgra(core: &Arc<ResourceCore>, pixels: &[u8]) -> Result<(), NTSTATUS> {
    const INVALID: NTSTATUS = 0xc000_000d_u32 as i32;
    const FAILED: NTSTATUS = 0xc000_0001_u32 as i32;
    let ResourceKind::Texture2D(d) = core.kind else { return Err(INVALID) };
    let pitch = d.Width.checked_mul(4).ok_or(INVALID)?;
    let bytes = pitch.checked_mul(d.Height).ok_or(INVALID)?;
    let backing = core.current_mtl();
    if bytes == 0 || bytes as usize != pixels.len() || d.Format != 87
        || d.MipLevels != 1 || d.ArraySize != 1 || d.SampleDesc.Count != 1
        || backing.desc.Width != u64::from(d.Width) || backing.desc.Height != d.Height
        || backing.desc.Format != d.Format || backing.desc.subresource_count() != 1
        || backing.desc.Dimension != dim::TEXTURE2D || backing.desc.SampleCount != 1
    {
        return Err(INVALID);
    }
    core.sync_other_devices(&core.device);
    core.device.flush_and_wait_idle();
    if core.device.is_removed() {
        return Err(FAILED);
    }
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: pitch,
        SysMemSlicePitch: bytes,
    };
    // The immutable snapshot covers the single complete BGRA subresource.
    unsafe { core.device.upload_initial_texture(&backing, &data) }.map_err(|error| {
        log::warn!("D3D11 duplication upload failed: {error}");
        FAILED
    })?;
    core.device.flush_and_wait_idle();
    if core.device.is_removed() || !Arc::ptr_eq(&backing, &core.current_mtl()) {
        return Err(FAILED);
    }
    core.last_gpu_state.store(gpu_state::COPY_DEST, Ordering::Release);
    Ok(())
}

// ---------------------------------------------------------------------------
// ID3D11Device / ID3D11Device1 COM wrapper
// ---------------------------------------------------------------------------

pub struct D3d11Device {
    pub core: Arc<DeviceCore>,
    /// Owned COM ref on the immediate context (only `true` for the primary wrapper).
    owns_imm: bool,
}

impl D3d11Device {
    pub unsafe fn create_pair(
        mtl: &'static MtlDevice,
        queue: Arc<Queue>,
        feature_level: u32,
        creation_flags: u32,
    ) -> Result<(*mut Obj<D3d11Device>, *mut Obj<D3d11Context>), HRESULT> {
        let core = DeviceCore::new(mtl, queue, feature_level, creation_flags)?;
        crate::process::register_exit_hook(d3d12_metal::metal::pipeline::flush_pso_cache_if_initialized);
        crate::process::register_exit_hook(crate::present::drain_captures_on_exit);
        let imm = D3d11Context::new_immediate(core.clone());
        core.imm_ctx_com.store(imm as usize, Ordering::Release);
        // Device holds 1 ref on `imm`; caller also gets 1 ref if requested.
        let dev = Obj::new(D3d11Device { core: core.clone(), owns_imm: true });
        core.device_com.store(dev as usize, Ordering::Release);
        Ok((dev, imm))
    }

    /// Return an AddRef'd `ID3D11Device*` for `core` (reusing the primary COM
    /// identity while alive).
    pub unsafe fn get_or_wrap(core: &Arc<DeviceCore>) -> *mut Obj<D3d11Device> {
        let p = core.device_com.load(Ordering::Acquire);
        if p != 0 {
            let obj = p as *mut Obj<D3d11Device>;
            // Only AddRef if refcount > 0 (avoid resurrecting during final_release).
            let mut cur = (*obj).refs.load(Ordering::Acquire);
            while cur > 0 {
                match (*obj).refs.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => return obj,
                    Err(v) => cur = v,
                }
            }
        }
        Obj::new(D3d11Device { core: core.clone(), owns_imm: false })
    }
}

static DEVICE_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11Device {
    const TRACE_RELEASE: bool = false;

    fn class() -> &'static Class {
        class_once(&DEVICE_CLASS, || {
            let mut s = iunknown_slots::<D3d11Device>();
            s.extend([
                // [3..42]: ID3D11Device
                ("CreateBuffer", Some(create_buffer as *const ())),
                ("CreateTexture1D", Some(create_texture1d as *const ())),
                ("CreateTexture2D", Some(create_texture2d as *const ())),
                ("CreateTexture3D", Some(create_texture3d as *const ())),
                ("CreateShaderResourceView", Some(dev_create_srv as *const ())),
                ("CreateUnorderedAccessView", Some(dev_create_uav as *const ())),
                ("CreateRenderTargetView", Some(dev_create_rtv as *const ())),
                ("CreateDepthStencilView", Some(dev_create_dsv as *const ())),
                ("CreateInputLayout", Some(create_input_layout as *const ())),
                ("CreateVertexShader", Some(create_vertex_shader as *const ())),
                ("CreateGeometryShader", Some(create_geometry_shader as *const ())),
                ("CreateGeometryShaderWithStreamOutput", Some(create_geometry_shader_so as *const ())),
                ("CreatePixelShader", Some(create_pixel_shader as *const ())),
                ("CreateHullShader", Some(create_hull_shader as *const ())),
                ("CreateDomainShader", Some(create_domain_shader as *const ())),
                ("CreateComputeShader", Some(create_compute_shader as *const ())),
                ("CreateClassLinkage", Some(create_class_linkage as *const ())),
                ("CreateBlendState", Some(create_blend_state as *const ())),
                ("CreateDepthStencilState", Some(create_depth_stencil_state as *const ())),
                ("CreateRasterizerState", Some(create_rasterizer_state as *const ())),
                ("CreateSamplerState", Some(create_sampler_state as *const ())),
                ("CreateQuery", Some(create_query as *const ())),
                ("CreatePredicate", Some(create_predicate as *const ())),
                ("CreateCounter", Some(create_counter as *const ())),
                ("CreateDeferredContext", Some(create_deferred_context as *const ())),
                ("OpenSharedResource", Some(open_shared_resource as *const ())),
                ("CheckFormatSupport", Some(check_format_support as *const ())),
                ("CheckMultisampleQualityLevels", Some(check_multisample_quality_levels as *const ())),
                ("CheckCounterInfo", Some(check_counter_info as *const ())),
                ("CheckCounter", Some(check_counter as *const ())),
                ("CheckFeatureSupport", Some(check_feature_support as *const ())),
                ("GetPrivateData", Some(get_private_data::<D3d11Device> as *const ())),
                ("SetPrivateData", Some(set_private_data::<D3d11Device> as *const ())),
                ("SetPrivateDataInterface", Some(set_private_data_interface::<D3d11Device> as *const ())),
                ("GetFeatureLevel", Some(get_feature_level as *const ())),
                ("GetCreationFlags", Some(get_creation_flags as *const ())),
                ("GetDeviceRemovedReason", Some(get_device_removed_reason as *const ())),
                ("GetImmediateContext", Some(get_immediate_context as *const ())),
                ("SetExceptionMode", Some(set_exception_mode as *const ())),
                ("GetExceptionMode", Some(get_exception_mode as *const ())),
                // [43..49]: ID3D11Device1
                ("GetImmediateContext1", Some(get_immediate_context1 as *const ())),
                ("CreateDeferredContext1", Some(create_deferred_context1 as *const ())),
                ("CreateBlendState1", Some(create_blend_state1 as *const ())),
                ("CreateRasterizerState1", Some(create_rasterizer_state1 as *const ())),
                ("CreateDeviceContextState", Some(create_device_context_state as *const ())),
                ("OpenSharedResource1", Some(open_shared_resource1 as *const ())),
                ("OpenSharedResourceByName", Some(open_shared_resource_by_name as *const ())),
            ]);
            debug_assert_eq!(s.len(), ID3D11_DEVICE1_TOTAL_SLOTS);
            Class {
                name: "ID3D11Device1",
                vtbl: build_vtable("ID3D11Device1", &s),
                iids: &[IID_ID3D11Device, IID_ID3D11Device1],
            }
        })
    }

    unsafe fn query_extra(this: *mut Obj<Self>, iid: &Guid) -> Option<*mut c_void> {
        if matches!(
            *iid,
            crate::dxgi::IID_IDXGIObject
                | IID_IDXGIDevice
                | IID_IDXGIDevice1
                | IID_IDXGIDevice2
                | IID_IDXGIDevice3
        ) {
            let core = Obj::get(this).core.clone();
            // DXGID3D10CreateDevice returns the DXGI view as its only
            // reference. Keep the owning immediate context alive with it.
            let owner = core.core_adapter.get().map(|_| super::context::ComRef::from_borrowed(this.cast()));
            return Some(Obj::new(DxgiDevice { core, _owner: owner }) as *mut c_void);
        }
        None
    }

    fn final_release(&self) {
        if self.owns_imm {
            self.core.device_com.store(0, Ordering::Release);
            let imm = self.core.imm_ctx_com.swap(0, Ordering::AcqRel);
            if imm != 0 {
                unsafe { Obj::release(imm as *mut Obj<D3d11Context>) };
            }
        }
    }
}

pub type PDev = *mut Obj<D3d11Device>;

pub unsafe fn device_core_from_ptr(p: *mut c_void) -> Option<Arc<DeviceCore>> {
    if let Some(d) = Obj::<D3d11Device>::from_iface(p) {
        return Some(Obj::get(d).core.clone());
    }
    if let Some(dx) = Obj::<DxgiDevice>::from_iface(p) {
        return Some(Obj::get(dx).core.clone());
    }
    None
}

// ---------------------------------------------------------------------------
// ID3D11Device / ID3D11Device1 method implementations
// ---------------------------------------------------------------------------

pub(crate) unsafe extern "win64" fn create_buffer(
    this: PDev,
    desc: *const D3D11_BUFFER_DESC,
    initial: *const D3D11_SUBRESOURCE_DATA,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateBuffer: null desc");
    }
    let d = std::ptr::read_unaligned(desc);
    if d.Usage == usage::IMMUTABLE && initial.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateBuffer: IMMUTABLE buffer requires pInitialData");
    }
    let core = Obj::get(this).core.clone();
    let res = match ResourceCore::new_buffer(core.clone(), d) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if !initial.is_null() {
        let sd = std::ptr::read_unaligned(initial);
        if !sd.pSysMem.is_null() {
            let mtl = res.current_mtl();
            if let Err(e) = core.upload_initial_buffer_inner(&mtl, sd.pSysMem as *const u8, d.ByteWidth as usize, Some(&res)) {
                return d11_failed!(E_FAIL, "CreateBuffer initial upload: {e}");
            }
            res.last_gpu_state.store(gpu_state::COPY_DEST, Ordering::Release);
        }
    }
    if out.is_null() {
        return S_FALSE;
    }
    let obj = match D3d11Buffer::new_com(core, res) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(out, obj.cast());
    S_OK
}

pub(crate) unsafe extern "win64" fn create_texture1d(
    this: PDev,
    desc: *const D3D11_TEXTURE1D_DESC,
    initial: *const D3D11_SUBRESOURCE_DATA,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateTexture1D: null desc");
    }
    let d = std::ptr::read_unaligned(desc);
    let core = Obj::get(this).core.clone();
    let res = match ResourceCore::new_texture1d(core.clone(), d) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if !initial.is_null() {
        let mtl = res.current_mtl();
        if let Err(e) = core.upload_initial_texture_inner(&mtl, initial, Some(&res)) {
            return d11_failed!(E_FAIL, "CreateTexture1D initial upload: {e}");
        }
        res.last_gpu_state.store(gpu_state::COPY_DEST, Ordering::Release);
    }
    if out.is_null() {
        return S_FALSE;
    }
    let obj = match D3d11Texture1D::new_com(core, res) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(out, obj.cast());
    S_OK
}

pub(crate) unsafe extern "win64" fn create_texture2d(
    this: PDev,
    desc: *const D3D11_TEXTURE2D_DESC,
    initial: *const D3D11_SUBRESOURCE_DATA,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateTexture2D: null desc");
    }
    let d = std::ptr::read_unaligned(desc);
    let core = Obj::get(this).core.clone();
    let res = match ResourceCore::new_texture2d(core.clone(), d) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if !initial.is_null() {
        let mtl = res.current_mtl();
        if let Err(e) = core.upload_initial_texture_inner(&mtl, initial, Some(&res)) {
            return d11_failed!(E_FAIL, "CreateTexture2D initial upload: {e}");
        }
        res.last_gpu_state.store(gpu_state::COPY_DEST, Ordering::Release);
    }
    if out.is_null() {
        return S_FALSE;
    }
    let obj = match D3d11Texture2D::new_com(core, res) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(out, obj.cast());
    S_OK
}

pub(crate) unsafe extern "win64" fn create_texture3d(
    this: PDev,
    desc: *const D3D11_TEXTURE3D_DESC,
    initial: *const D3D11_SUBRESOURCE_DATA,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateTexture3D: null desc");
    }
    let d = std::ptr::read_unaligned(desc);
    let core = Obj::get(this).core.clone();
    let res = match ResourceCore::new_texture3d(core.clone(), d) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if !initial.is_null() {
        let mtl = res.current_mtl();
        if let Err(e) = core.upload_initial_texture_inner(&mtl, initial, Some(&res)) {
            return d11_failed!(E_FAIL, "CreateTexture3D initial upload: {e}");
        }
        res.last_gpu_state.store(gpu_state::COPY_DEST, Ordering::Release);
    }
    if out.is_null() {
        return S_FALSE;
    }
    let obj = match D3d11Texture3D::new_com(core, res) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(out, obj.cast());
    S_OK
}

unsafe extern "win64" fn dev_create_srv(
    _this: PDev,
    res: *mut c_void,
    desc: *const D3D11_SHADER_RESOURCE_VIEW_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    create_srv(res, desc, out)
}

unsafe extern "win64" fn dev_create_uav(
    _this: PDev,
    res: *mut c_void,
    desc: *const D3D11_UNORDERED_ACCESS_VIEW_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    create_uav(res, desc, out)
}

unsafe extern "win64" fn dev_create_rtv(
    _this: PDev,
    res: *mut c_void,
    desc: *const D3D11_RENDER_TARGET_VIEW_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    create_rtv(res, desc, out)
}

unsafe extern "win64" fn dev_create_dsv(
    _this: PDev,
    res: *mut c_void,
    desc: *const D3D11_DEPTH_STENCIL_VIEW_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    create_dsv(res, desc, out)
}

pub(crate) unsafe extern "win64" fn create_input_layout(
    this: PDev,
    descs: *const D3D11_INPUT_ELEMENT_DESC,
    num_elements: u32,
    bytecode: *const c_void,
    bytecode_len: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if num_elements > 32 || (num_elements > 0 && descs.is_null()) || bytecode.is_null() || bytecode_len == 0 {
        return d11_failed!(E_INVALIDARG, "CreateInputLayout: invalid args (n={num_elements}, bc={bytecode_len})");
    }
    let mut elements = Vec::with_capacity(num_elements as usize);
    let mut kh = dxil_metal::hash::KeyHasher::new("d3d11 input layout v1");
    for i in 0..num_elements as usize {
        let e = std::ptr::read_unaligned(descs.add(i));
        let sem = if e.SemanticName.is_null() {
            String::new()
        } else {
            String::from_utf8_lossy(crate::strings::cstr_slice(e.SemanticName)).into_owned()
        };
        if sem.is_empty() || e.InputSlot as usize >= D3D11_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT {
            return d11_failed!(E_INVALIDARG, "CreateInputLayout: invalid semantic or slot for element {i}");
        }
        kh.bytes(sem.as_bytes())
            .u32(e.SemanticIndex)
            .u32(e.Format)
            .u32(e.InputSlot)
            .u32(e.AlignedByteOffset)
            .u32(e.InputSlotClass)
            .u32(e.InstanceDataStepRate);
        elements.push(InputElement {
            semantic_name: sem,
            semantic_index: e.SemanticIndex,
            format: e.Format,
            input_slot: e.InputSlot,
            aligned_byte_offset: e.AlignedByteOffset,
            input_slot_class: e.InputSlotClass,
            instance_data_step_rate: e.InstanceDataStepRate,
        });
    }
    // D3DGetInputSignatureBlob can supply just the signature, without a
    // shader program. Validate consumed semantics and leave format conversion
    // and the mapping to Metal attributes to the pipeline's vertex descriptor.
    let bytes = std::slice::from_raw_parts(bytecode.cast::<u8>(), bytecode_len);
    if let Err(e) = validate_input_signature(bytes, &elements) {
        return d11_failed!(E_INVALIDARG, "CreateInputLayout: {e}");
    }
    if out.is_null() {
        return S_FALSE;
    }
    let core = Obj::get(this).core.clone();
    let id = core.alloc_state_id();
    let inner = Arc::new(InputLayoutInner {
        device: core,
        id,
        elements,
        hash: kh.finish(),
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11InputLayout { inner }) as *mut c_void);
    S_OK
}

fn validate_input_signature(bytes: &[u8], elements: &[InputElement]) -> Result<(), String> {
    let c = Container::parse(bytes).map_err(|e| e.to_string())?;
    let signature = read_signature(&c, SignatureKind::Input).map_err(|e| e.to_string())?;
    // D3D11 vertex inputs have 32 four-component registers. Preserve raw
    // signature bytes for D3DReflect, but validate their IA interpretation.
    let mut occupied = [0u8; 32];
    for input in signature {
        let mask = input.mask & 0xf;
        if input.read_write_mask & mask == 0 {
            continue;
        }
        let Some(used) = occupied.get_mut(input.register as usize) else {
            return Err(format!("invalid vertex input register {}", input.register));
        };
        if input.stream != 0 || !matches!(input.component_type, 1..=3) || *used & mask != 0 {
            return Err(format!("invalid or overlapping vertex input {}{}", input.semantic_name, input.semantic_index));
        }
        *used |= mask;
        // VertexID and InstanceID are scalar integers supplied by the system.
        if matches!(input.system_value_type, 6 | 8) {
            if input.component_type == 3 || mask.count_ones() != 1 {
                return Err(format!("invalid vertex system input {}", input.semantic_name));
            }
            continue;
        }
        let mut matches = elements.iter().filter(|e| input.matches(&e.semantic_name, e.semantic_index));
        if matches.next().is_none() || matches.next().is_some() {
            return Err(format!("missing or duplicate input {}{}", input.semantic_name, input.semantic_index));
        }
    }
    Ok(())
}

unsafe fn read_shader(
    bytecode: *const c_void, len: usize, method: &str,
) -> Result<(Vec<u8>, ProgramKind), HRESULT> {
    if bytecode.is_null() || len < 32 {
        return Err(d11_failed!(E_INVALIDARG, "{method}: invalid bytecode ({len} bytes)"));
    }
    let bytes = std::slice::from_raw_parts(bytecode.cast::<u8>(), len);
    let c = Container::parse(bytes).map_err(|e| d11_failed!(E_INVALIDARG, "{method}: {e}"))?;
    let mut programs = c.parts.iter().filter(|p| matches!(&p.fourcc, b"SHEX" | b"SHDR" | b"DXIL"));
    let Some((part, program)) = programs.next().zip(c.program()) else {
        return Err(d11_failed!(E_INVALIDARG, "{method}: missing or invalid SHEX/SHDR/DXIL program"));
    };
    if programs.next().is_some() {
        return Err(d11_failed!(E_INVALIDARG, "{method}: ambiguous shader programs"));
    }
    if part.fourcc != *b"DXIL" {
        if !matches!((program.major, program.minor), (4 | 5, 0 | 1)) {
            return Err(d11_failed!(E_INVALIDARG, "{method}: invalid legacy shader version {}.{}", program.major, program.minor));
        }
        let tokens = part.data;
        if tokens.len() < 12 || tokens.len() % 4 != 0
            || u32::from_le_bytes(tokens[4..8].try_into().unwrap()) as usize != tokens.len() / 4
        {
            return Err(d11_failed!(E_INVALIDARG, "{method}: invalid token stream length"));
        }
    }
    // A known range outside the canonical tables cannot become valid at
    // graphics link time. Class-linked code is checked after specialization.
    // Only consult the pipeline on an actual range error, preserving legacy
    // validation-only calls that do not need a compiler.
    if c.part(*b"IFCE").is_none() {
        if let Some(resources) = c.declared_resources() {
            let uavs = matches!(program.kind, ProgramKind::Pixel | ProgramKind::Compute);
            if let Err(e) = StageUsage::declared_slots(&resources, uavs) {
                if require_pipeline().unwrap_or(true) {
                    return Err(d11_failed!(E_INVALIDARG, "{method}: {e}"));
                }
            }
        }
    }
    Ok((bytes.to_vec(), program.kind))
}

unsafe fn validate_dxbc(bytecode: *const c_void, len: usize, stage: ProgramKind) -> Result<Vec<u8>, HRESULT> {
    let (bytes, actual) = read_shader(bytecode, len, &format!("Create{stage:?}Shader"))?;
    if actual != stage {
        return Err(d11_failed!(E_INVALIDARG, "Create{stage:?}Shader: got {actual:?} bytecode"));
    }
    Ok(bytes)
}

unsafe fn resolve_optional_linkage(linkage: *mut c_void) -> Result<Option<Arc<ClassLinkageInner>>, HRESULT> {
    if linkage.is_null() {
        return Ok(None);
    }
    class_linkage_from_ptr(linkage)
        .map(Some)
        .ok_or_else(|| d11_failed!(E_INVALIDARG, "CreateShader: invalid ID3D11ClassLinkage pointer {linkage:?}"))
}

fn parse_and_link_ifce(
    bytes: &[u8],
    linkage: &Option<Arc<ClassLinkageInner>>,
    stage: &str,
) -> Result<Option<sm5::IfceMetadata>, HRESULT> {
    let ifce = match sm5::parse_ifce(bytes) {
        Ok(i) => i,
        Err(e) => {
            return Err(d11_failed!(
                E_INVALIDARG,
                "Create{stage}Shader: malformed DXBC IFCE chunk: {e}"
            ));
        }
    };
    if let Some(ref meta) = ifce {
        if meta.interface_slot_count > 0 && linkage.is_none() {
            return Err(d11_failed!(
                E_INVALIDARG,
                "Create{stage}Shader: shader uses {} dynamic linkage interface slot(s) but pClassLinkage is NULL",
                meta.interface_slot_count
            ));
        }
        if let Some(ref cl) = linkage {
            cl.register_ifce(meta);
        }
    }
    Ok(ifce)
}

pub(crate) unsafe extern "win64" fn create_vertex_shader(
    this: PDev,
    bytecode: *const c_void,
    len: usize,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    let bytes = match validate_dxbc(bytecode, len, ProgramKind::Vertex) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let class_linkage = match resolve_optional_linkage(linkage) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let ifce = match parse_and_link_ifce(&bytes, &class_linkage, "Vertex") {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if out.is_null() { return S_FALSE; }
    let hash = dxil_metal::hash::hash128(&bytes);
    let core = Obj::get(this).core.clone();
    let id = core.alloc_state_id();
    let inner = Arc::new(ShaderBlob {
        device: core,
        id,
        bytecode: bytes,
        hash,
        stream_output: None,
        class_linkage,
        ifce,
        gs_meta: sm5::GsMetadata::default(),
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11VertexShader { inner }) as *mut c_void);
    S_OK
}

pub(crate) unsafe extern "win64" fn create_pixel_shader(
    this: PDev,
    bytecode: *const c_void,
    len: usize,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    let bytes = match validate_dxbc(bytecode, len, ProgramKind::Pixel) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let class_linkage = match resolve_optional_linkage(linkage) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let ifce = match parse_and_link_ifce(&bytes, &class_linkage, "Pixel") {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if out.is_null() { return S_FALSE; }
    let hash = dxil_metal::hash::hash128(&bytes);
    let core = Obj::get(this).core.clone();
    let id = core.alloc_state_id();
    let inner = Arc::new(ShaderBlob {
        device: core,
        id,
        bytecode: bytes,
        hash,
        stream_output: None,
        class_linkage,
        ifce,
        gs_meta: sm5::GsMetadata::default(),
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11PixelShader { inner }) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_compute_shader(
    this: PDev,
    bytecode: *const c_void,
    len: usize,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    let bytes = match validate_dxbc(bytecode, len, ProgramKind::Compute) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let class_linkage = match resolve_optional_linkage(linkage) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let ifce = match parse_and_link_ifce(&bytes, &class_linkage, "Compute") {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    // Validate through the installed pipeline. Linked code needs instances.
    let linked = ifce.as_ref().is_some_and(|i| i.interface_slot_count > 0);
    let require_pipeline = !linked && match require_pipeline() {
        Ok(required) => required,
        Err(e) => return d11_failed!(E_FAIL, "CreateComputeShader: {e}"),
    };
    if out.is_null() && !require_pipeline { return S_FALSE; }
    let inner = Arc::new(ComputeShaderInner::new(
        Obj::get(this).core.clone(),
        bytes,
        class_linkage,
        ifce,
    ));
    if !linked {
        if let Err(e) = inner.pipeline() {
            if require_pipeline {
                return d11_failed!(E_FAIL, "CreateComputeShader: {e}");
            }
            log::debug!("CreateComputeShader: deferred pipeline error: {e}");
        }
    }
    if out.is_null() { return S_FALSE; }
    std::ptr::write_unaligned(out, Obj::new(D3d11ComputeShader { inner }) as *mut c_void);
    S_OK
}

pub(crate) unsafe extern "win64" fn create_geometry_shader(
    this: PDev,
    bytecode: *const c_void,
    len: usize,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    let bytes = match validate_dxbc(bytecode, len, ProgramKind::Geometry) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let class_linkage = match resolve_optional_linkage(linkage) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let ifce = match parse_and_link_ifce(&bytes, &class_linkage, "Geometry") {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if out.is_null() { return S_FALSE; }
    let gs_meta = sm5::parse_gs_metadata(&bytes);
    let hash = dxil_metal::hash::hash128(&bytes);
    let core = Obj::get(this).core.clone();
    let id = core.alloc_state_id();
    let inner = Arc::new(ShaderBlob {
        device: core,
        id,
        bytecode: bytes,
        hash,
        stream_output: None,
        class_linkage,
        ifce,
        gs_meta,
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11GeometryShader { inner }) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_geometry_shader_so(
    this: PDev,
    bytecode: *const c_void,
    len: usize,
    so_decl: *const D3D11_SO_DECLARATION_ENTRY,
    num_entries: u32,
    buffer_strides: *const u32,
    num_strides: u32,
    rasterized_stream: u32,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    let (bytes, stage) = match read_shader(bytecode, len, "CreateGeometryShaderWithStreamOutput") {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let is_passthrough = match stage {
        ProgramKind::Geometry => false,
        ProgramKind::Vertex | ProgramKind::Domain => true,
        other => return d11_failed!(
            E_INVALIDARG,
            "CreateGeometryShaderWithStreamOutput: unsupported shader stage {other:?}"
        ),
    };
    create_stream_output_shader(
        this, bytes, is_passthrough, so_decl, num_entries, buffer_strides, num_strides,
        rasterized_stream, linkage, out,
    )
}

/// Each API validates its input container and clears the output first. D3D10
/// also accepts an output signature alone for pass-through capture. Share the
/// declaration validation, original byte storage and executable layout here.
pub(crate) unsafe fn create_stream_output_shader(
    this: PDev,
    bytes: Vec<u8>,
    is_passthrough: bool,
    so_decl: *const D3D11_SO_DECLARATION_ENTRY,
    num_entries: u32,
    buffer_strides: *const u32,
    num_strides: u32,
    rasterized_stream: u32,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let class_linkage = match resolve_optional_linkage(linkage) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let ifce = match parse_and_link_ifce(&bytes, &class_linkage, "GeometryWithStreamOutput") {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    let osgn = match sm5::parse_output_signature(&bytes) {
        Ok(s) => s,
        Err(e) => {
            return d11_failed!(
                E_INVALIDARG,
                "CreateGeometryShaderWithStreamOutput: invalid output signature (OSGN/OSG5): {e}"
            );
        }
    };
    let core = Obj::get(this).core.clone();

    if rasterized_stream != D3D11_SO_NO_RASTERIZED_STREAM && rasterized_stream >= D3D11_SO_STREAM_COUNT {
        return d11_failed!(
            E_INVALIDARG,
            "CreateGeometryShaderWithStreamOutput: invalid RasterizedStream {rasterized_stream}"
        );
    }
    if core.feature_level < D3D_FEATURE_LEVEL_11_0
        && rasterized_stream != 0
        && rasterized_stream != D3D11_SO_NO_RASTERIZED_STREAM
    {
        return d11_failed!(
            E_INVALIDARG,
            "CreateGeometryShaderWithStreamOutput: RasterizedStream {rasterized_stream} invalid for FL {:#x}",
            core.feature_level
        );
    }
    if num_entries > D3D11_SO_STREAM_COUNT * D3D11_SO_OUTPUT_COMPONENT_COUNT {
        return d11_failed!(
            E_INVALIDARG,
            "CreateGeometryShaderWithStreamOutput: NumEntries {num_entries} exceeds limit"
        );
    }
    if (so_decl.is_null() && num_entries > 0) || (!so_decl.is_null() && num_entries == 0) {
        return d11_failed!(
            E_INVALIDARG,
            "CreateGeometryShaderWithStreamOutput: mismatched pSODeclaration ({so_decl:?}) and NumEntries ({num_entries})"
        );
    }
    if so_decl.is_null() && is_passthrough {
        return d11_failed!(
            E_INVALIDARG,
            "CreateGeometryShaderWithStreamOutput: pass-through VS/DS requires pSODeclaration"
        );
    }
    if num_strides > D3D11_SO_BUFFER_SLOT_COUNT as u32 || (buffer_strides.is_null() && num_strides > 0) {
        return d11_failed!(
            E_INVALIDARG,
            "CreateGeometryShaderWithStreamOutput: invalid pBufferStrides ({buffer_strides:?}) / NumStrides ({num_strides})"
        );
    }
    let mut provided_strides = [0u32; D3D11_SO_BUFFER_SLOT_COUNT];
    for i in 0..num_strides as usize {
        let s = std::ptr::read_unaligned(buffer_strides.add(i));
        if s > D3D11_SO_BUFFER_MAX_STRIDE_IN_BYTES || (s % 4) != 0 {
            return d11_failed!(
                E_INVALIDARG,
                "CreateGeometryShaderWithStreamOutput: invalid buffer stride[{i}] = {s}"
            );
        }
        provided_strides[i] = s;
    }

    let mut entries: Vec<StreamOutputEntry> = Vec::with_capacity(num_entries as usize);
    let mut slot_cursor = [0u32; D3D11_SO_BUFFER_SLOT_COUNT];
    let mut slot_elements = [0u32; D3D11_SO_BUFFER_SLOT_COUNT];
    let mut slot_gaps = [0u32; D3D11_SO_BUFFER_SLOT_COUNT];
    let mut slot_owner: [Option<u32>; D3D11_SO_BUFFER_SLOT_COUNT] = [None; D3D11_SO_BUFFER_SLOT_COUNT];
    let mut stream_components = [0u32; D3D11_SO_STREAM_COUNT as usize];

    for i in 0..num_entries as usize {
        let e = std::ptr::read_unaligned(so_decl.add(i));
        if e.Stream >= D3D11_SO_STREAM_COUNT {
            return d11_failed!(
                E_INVALIDARG,
                "CreateGeometryShaderWithStreamOutput: entry[{i}] invalid Stream {}",
                e.Stream
            );
        }
        if e.Stream != 0 && core.feature_level < D3D_FEATURE_LEVEL_11_0 {
            return d11_failed!(
                E_INVALIDARG,
                "CreateGeometryShaderWithStreamOutput: entry[{i}] Stream {} requires FL 11+",
                e.Stream
            );
        }
        if (e.OutputSlot as usize) >= D3D11_SO_BUFFER_SLOT_COUNT {
            return d11_failed!(
                E_INVALIDARG,
                "CreateGeometryShaderWithStreamOutput: entry[{i}] invalid OutputSlot {}",
                e.OutputSlot
            );
        }
        let slot = e.OutputSlot as usize;
        if let Some(owner) = slot_owner[slot] {
            if owner != e.Stream {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: OutputSlot {slot} shared between streams {owner} and {}",
                    e.Stream
                );
            }
        } else {
            slot_owner[slot] = Some(e.Stream);
        }

        let (semantic_name, output_register) = if e.SemanticName.is_null() {
            if e.SemanticIndex != 0
                || e.StartComponent != 0
                || e.ComponentCount == 0
                || e.ComponentCount > 4
            {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: entry[{i}] invalid gap (idx={}, start={}, count={})",
                    e.SemanticIndex,
                    e.StartComponent,
                    e.ComponentCount
                );
            }
            slot_gaps[slot] += 1;
            (None, u32::MAX)
        } else {
            let sem = String::from_utf8_lossy(crate::strings::cstr_slice(e.SemanticName)).into_owned();
            if sem.is_empty() {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: entry[{i}] empty SemanticName"
                );
            }
            if e.ComponentCount == 0
                || e.ComponentCount > 4
                || e.StartComponent > 3
                || (e.StartComponent as u16) + (e.ComponentCount as u16) > 4
            {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: entry[{i}] invalid component range {}..+{}",
                    e.StartComponent,
                    e.ComponentCount
                );
            }
            // Validate semantic, stream, and component mask against the shader's DXBC OSGN/OSG5 output signature.
            let Some(sig_elem) = osgn.iter().find(|s| {
                s.stream == e.Stream
                    && s.semantic_index == e.SemanticIndex
                    && s.semantic_name.eq_ignore_ascii_case(&sem)
            }) else {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: entry[{i}] semantic {sem}{} (stream {}) not found in shader output signature",
                    e.SemanticIndex,
                    e.Stream
                );
            };
            if sig_elem.register == u32::MAX || sig_elem.register >= 64 {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: entry[{i}] semantic {sem}{} has non-streamable register {:#x}",
                    e.SemanticIndex,
                    sig_elem.register
                );
            }
            let req_mask: u8 = (((1u16 << e.ComponentCount) - 1) << e.StartComponent) as u8;
            if (sig_elem.mask & req_mask) != req_mask {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: entry[{i}] semantic {sem}{} requested mask {req_mask:#x} exceeds shader output mask {:#x}",
                    e.SemanticIndex,
                    sig_elem.mask
                );
            }
            // Reject overlapping semantic component ranges within the same stream.
            for prev in &entries {
                if prev.stream == e.Stream
                    && prev.semantic_index == e.SemanticIndex
                    && prev
                        .semantic_name
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(&sem))
                {
                    let a0 = prev.start_component;
                    let a1 = prev.start_component + prev.component_count;
                    let b0 = e.StartComponent;
                    let b1 = e.StartComponent + e.ComponentCount;
                    if a0 < b1 && b0 < a1 {
                        return d11_failed!(
                            E_INVALIDARG,
                            "CreateGeometryShaderWithStreamOutput: overlapping SO entries for {sem}{}",
                            e.SemanticIndex
                        );
                    }
                }
            }
            (Some(sem), sig_elem.register)
        };

        let byte_offset = slot_cursor[slot];
        slot_cursor[slot] = slot_cursor[slot].saturating_add(4 * e.ComponentCount as u32);
        slot_elements[slot] += 1;
        stream_components[e.Stream as usize] =
            stream_components[e.Stream as usize].saturating_add(e.ComponentCount as u32);
        entries.push(StreamOutputEntry {
            stream: e.Stream,
            semantic_name,
            semantic_index: e.SemanticIndex,
            start_component: e.StartComponent,
            component_count: e.ComponentCount,
            output_slot: e.OutputSlot,
            byte_offset,
            output_register,
        });
    }

    for (s, &comps) in stream_components.iter().enumerate() {
        if comps > D3D11_SO_OUTPUT_COMPONENT_COUNT {
            return d11_failed!(
                E_INVALIDARG,
                "CreateGeometryShaderWithStreamOutput: stream {s} component count {comps} exceeds {D3D11_SO_OUTPUT_COMPONENT_COUNT}"
            );
        }
    }

    let mut effective_strides = [0u32; D3D11_SO_BUFFER_SLOT_COUNT];
    for slot in 0..D3D11_SO_BUFFER_SLOT_COUNT {
        if slot_elements[slot] > 0 {
            if slot_elements[slot] == slot_gaps[slot] {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: output slot {slot} contains only gaps"
                );
            }
            if slot_cursor[slot] > D3D11_SO_BUFFER_MAX_STRIDE_IN_BYTES {
                return d11_failed!(
                    E_INVALIDARG,
                    "CreateGeometryShaderWithStreamOutput: output slot {slot} computed stride {} exceeds max",
                    slot_cursor[slot]
                );
            }
            if num_strides > 0 {
                if (num_strides as usize) <= slot {
                    return d11_failed!(
                        E_INVALIDARG,
                        "CreateGeometryShaderWithStreamOutput: pBufferStrides missing stride for slot {slot}"
                    );
                }
                if provided_strides[slot] < slot_cursor[slot] {
                    return d11_failed!(
                        E_INVALIDARG,
                        "CreateGeometryShaderWithStreamOutput: stride[{slot}]={} < required {}",
                        provided_strides[slot],
                        slot_cursor[slot]
                    );
                }
                effective_strides[slot] = provided_strides[slot];
            } else {
                effective_strides[slot] = slot_cursor[slot];
            }
        } else if (slot as u32) < num_strides {
            effective_strides[slot] = provided_strides[slot];
        }
    }

    if out.is_null() {
        return S_FALSE;
    }

    let layout = StreamOutputLayout {
        entries,
        buffer_strides: effective_strides,
        rasterized_stream,
        rasterization_disabled: rasterized_stream == D3D11_SO_NO_RASTERIZED_STREAM,
        is_passthrough,
    };
    let gs_meta = if is_passthrough { sm5::GsMetadata::default() } else { sm5::parse_gs_metadata(&bytes) };
    let hash = dxil_metal::hash::hash128(&bytes);
    let id = core.alloc_state_id();
    let inner = Arc::new(ShaderBlob {
        device: core,
        id,
        bytecode: bytes,
        hash,
        stream_output: Some(layout),
        class_linkage,
        ifce,
        gs_meta,
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11GeometryShader { inner }) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_hull_shader(
    this: PDev,
    bytecode: *const c_void,
    len: usize,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    let bytes = match validate_dxbc(bytecode, len, ProgramKind::Hull) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let class_linkage = match resolve_optional_linkage(linkage) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let ifce = match parse_and_link_ifce(&bytes, &class_linkage, "Hull") {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if out.is_null() { return S_FALSE; }
    let hash = dxil_metal::hash::hash128(&bytes);
    let core = Obj::get(this).core.clone();
    let id = core.alloc_state_id();
    let inner = Arc::new(ShaderBlob {
        device: core,
        id,
        bytecode: bytes,
        hash,
        stream_output: None,
        class_linkage,
        ifce,
        gs_meta: sm5::GsMetadata::default(),
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11HullShader { inner }) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_domain_shader(
    this: PDev,
    bytecode: *const c_void,
    len: usize,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    let bytes = match validate_dxbc(bytecode, len, ProgramKind::Domain) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let class_linkage = match resolve_optional_linkage(linkage) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let ifce = match parse_and_link_ifce(&bytes, &class_linkage, "Domain") {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if out.is_null() { return S_FALSE; }
    let hash = dxil_metal::hash::hash128(&bytes);
    let core = Obj::get(this).core.clone();
    let id = core.alloc_state_id();
    let inner = Arc::new(ShaderBlob {
        device: core,
        id,
        bytecode: bytes,
        hash,
        stream_output: None,
        class_linkage,
        ifce,
        gs_meta: sm5::GsMetadata::default(),
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11DomainShader { inner }) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_class_linkage(this: PDev, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if out.is_null() {
        return S_FALSE;
    }
    let core = Obj::get(this).core.clone();
    let inner = Arc::new(ClassLinkageInner::new(core));
    std::ptr::write_unaligned(out, Obj::new(D3d11ClassLinkage { inner }) as *mut c_void);
    S_OK
}

pub(crate) unsafe extern "win64" fn create_blend_state(
    this: PDev,
    desc: *const D3D11_BLEND_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateBlendState: null desc");
    }
    if out.is_null() { return S_FALSE; }
    let d0 = std::ptr::read_unaligned(desc);
    let d3d12 = d0.to_d3d12();
    let core = Obj::get(this).core.clone();
    let id = core.intern_blend_id(d3d12);
    let inner = Arc::new(BlendStateInner {
        device: core,
        id,
        desc0: d0,
        desc1: d0.to_desc1(),
        d3d12,
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11BlendState { inner }) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_blend_state1(
    this: PDev,
    desc: *const D3D11_BLEND_DESC1,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateBlendState1: null desc");
    }
    if out.is_null() { return S_FALSE; }
    let d1 = std::ptr::read_unaligned(desc);
    let d3d12 = d1.to_d3d12();
    let core = Obj::get(this).core.clone();
    let id = core.intern_blend_id(d3d12);
    let inner = Arc::new(BlendStateInner {
        device: core,
        id,
        desc0: d1.to_desc0(),
        desc1: d1,
        d3d12,
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11BlendState { inner }) as *mut c_void);
    S_OK
}

pub(crate) unsafe extern "win64" fn create_depth_stencil_state(
    this: PDev,
    desc: *const D3D11_DEPTH_STENCIL_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateDepthStencilState: null desc");
    }
    if out.is_null() { return S_FALSE; }
    let d = std::ptr::read_unaligned(desc);
    let mtl = d3d12_metal::state::depth_stencil_state(&d.to_d3d12());
    let core = Obj::get(this).core.clone();
    let id = core.intern_ds_id(mtl);
    let inner = Arc::new(DepthStencilStateInner { device: core, id, desc: d, mtl });
    std::ptr::write_unaligned(out, Obj::new(D3d11DepthStencilState { inner }) as *mut c_void);
    S_OK
}

pub(crate) unsafe extern "win64" fn create_rasterizer_state(
    this: PDev,
    desc: *const D3D11_RASTERIZER_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateRasterizerState: null desc");
    }
    if out.is_null() { return S_FALSE; }
    let d0 = std::ptr::read_unaligned(desc);
    let d1 = d0.to_desc1();
    let mtl = d3d12_metal::state::raster_state(&d1.to_d3d12());
    let core = Obj::get(this).core.clone();
    let id = core.intern_raster_id(RasterKey::from_desc1(&d1));
    let inner = Arc::new(RasterizerStateInner {
        device: core,
        id,
        desc0: d0,
        desc1: d1,
        scissor_enable: d0.ScissorEnable != 0,
        mtl,
        hash: hash_raster_desc(&d1),
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11RasterizerState { inner }) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_rasterizer_state1(
    this: PDev,
    desc: *const D3D11_RASTERIZER_DESC1,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateRasterizerState1: null desc");
    }
    if out.is_null() { return S_FALSE; }
    let d1 = std::ptr::read_unaligned(desc);
    let mtl = d3d12_metal::state::raster_state(&d1.to_d3d12());
    let core = Obj::get(this).core.clone();
    let id = core.intern_raster_id(RasterKey::from_desc1(&d1));
    let inner = Arc::new(RasterizerStateInner {
        device: core,
        id,
        desc0: d1.to_desc0(),
        desc1: d1,
        scissor_enable: d1.ScissorEnable != 0,
        mtl,
        hash: hash_raster_desc(&d1),
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11RasterizerState { inner }) as *mut c_void);
    S_OK
}

pub(crate) unsafe extern "win64" fn create_sampler_state(
    this: PDev,
    desc: *const D3D11_SAMPLER_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateSamplerState: null desc");
    }
    let d = std::ptr::read_unaligned(desc);
    let entry = match views::sampler_entry(&d.to_d3d12()) {
        Ok(e) => e,
        Err(e) => return d11_failed!(E_INVALIDARG, "CreateSamplerState({d:?}): {e}"),
    };
    if out.is_null() { return S_FALSE; }
    let inner = Arc::new(SamplerStateInner { device: Obj::get(this).core.clone(), desc: d, entry });
    std::ptr::write_unaligned(out, Obj::new(D3d11SamplerState { inner }) as *mut c_void);
    S_OK
}

unsafe fn create_query_inner(
    this: PDev,
    desc: *const D3D11_QUERY_DESC,
    is_predicate: bool,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if desc.is_null() {
        return d11_failed!(E_INVALIDARG, "CreateQuery: null desc");
    }
    let d = std::ptr::read_unaligned(desc);
    if d.Query > query_kind::SO_OVERFLOW_PREDICATE_STREAM3 {
        return d11_failed!(E_INVALIDARG, "CreateQuery: invalid query type {}", d.Query);
    }
    if is_predicate
        && !matches!(d.Query, query_kind::OCCLUSION_PREDICATE | query_kind::SO_OVERFLOW_PREDICATE)
    {
        return d11_failed!(E_INVALIDARG, "CreatePredicate: unsupported predicate query type {}", d.Query);
    }
    if out.is_null() { return S_FALSE; }
    let core = Obj::get(this).core.clone();
    let (heap, slot, readback, readback_offset) = match d.Query {
        query_kind::TIMESTAMP => {
            let (h, slot) = match core.alloc_timestamp_query_slot() {
                Some((h, s)) => (Some(h), s),
                None => (None, 0),
            };
            let (rb, off) = match core.alloc_query_readback_slot(true) {
                Some((r, o)) => (Some(r), o),
                None => (None, 0),
            };
            (h, slot, rb, off)
        }
        query_kind::OCCLUSION | query_kind::OCCLUSION_PREDICATE => {
            let (h, slot) = match core.alloc_occlusion_query_slot() {
                Some((h, s)) => (Some(h), s),
                None => (None, 0),
            };
            let (rb, off) = match core.alloc_query_readback_slot(false) {
                Some((r, o)) => (Some(r), o),
                None => (None, 0),
            };
            (h, slot, rb, off)
        }
        _ => (None, 0, None, 0),
    };
    let inner = Arc::new(QueryInner {
        device: core,
        desc: d,
        is_predicate,
        rt: Mutex::new(QueryRuntime {
            ended: false,
            submitted: false,
            timeline_value: 0,
            heap,
            slot,
            readback,
            readback_offset,
            pipeline_stats: D3D11_QUERY_DATA_PIPELINE_STATISTICS::default(),
            pending_indirect_stats: Vec::new(),
            pending_ps_vis: Vec::new(),
            ps_vis_readback: None,
            so_stats: D3D11_QUERY_DATA_SO_STATISTICS::default(),
            so_overflow: false,
        }),
    });
    std::ptr::write_unaligned(out, Obj::new(D3d11Query { inner }) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_query(this: PDev, desc: *const D3D11_QUERY_DESC, out: *mut *mut c_void) -> HRESULT {
    create_query_inner(this, desc, false, out)
}

unsafe extern "win64" fn create_predicate(this: PDev, desc: *const D3D11_QUERY_DESC, out: *mut *mut c_void) -> HRESULT {
    create_query_inner(this, desc, true, out)
}

/// Native-unsupported: Apple Silicon Metal exposes only GPU timestamp counters
/// (`MTLDevice.counterSets == ["timestamp"]`, `MTL4CounterHeapTypeTimestamp`) and
/// zero device-dependent performance counters (`CheckCounterInfo` reports
/// `LastDeviceDependentCounter = 0`, `NumSimultaneousCounters = 0`).
/// Matches Windows D3D11 drivers with no device-dependent counters by validating
/// `pCounterDesc` (`E_INVALIDARG` on null) and returning `DXGI_ERROR_UNSUPPORTED`
/// (Microsoft Learn: `ID3D11Device::CreateCounter`).
unsafe extern "win64" fn create_counter(
    _this: PDev,
    desc: *const D3D11_COUNTER_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if desc.is_null() {
        return E_INVALIDARG;
    }
    DXGI_ERROR_UNSUPPORTED
}

unsafe extern "win64" fn create_deferred_context(this: PDev, flags: u32, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    let core = &Obj::get(this).core;
    if (core.creation_flags & create_device_flag::SINGLETHREADED) != 0 {
        return d11_failed!(
            DXGI_ERROR_INVALID_CALL,
            "ID3D11Device::CreateDeferredContext on SINGLETHREADED device"
        );
    }
    if flags != 0 {
        return d11_failed!(E_INVALIDARG, "ID3D11Device::CreateDeferredContext(flags={flags:#x}): must be 0");
    }
    if out.is_null() {
        return S_FALSE;
    }
    let ctx = D3d11Context::new_deferred(core.clone(), flags);
    std::ptr::write_unaligned(out, ctx as *mut c_void);
    S_OK
}

unsafe extern "win64" fn create_deferred_context1(this: PDev, flags: u32, out: *mut *mut c_void) -> HRESULT {
    create_deferred_context(this, flags, out)
}

unsafe extern "win64" fn open_shared_resource(
    this: PDev,
    h: HANDLE,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    let res_core = match lookup_legacy_shared_resource(h) {
        Ok(c) => c,
        Err(hr) => return d11_failed!(hr, "ID3D11Device::OpenSharedResource({h:?})"),
    };
    wrap_shared_resource(Obj::get(this).core.clone(), res_core, riid, out)
}

unsafe extern "win64" fn open_shared_resource1(
    this: PDev,
    h: HANDLE,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    let res_core = match lookup_nt_shared_resource(h) {
        Ok(c) => c,
        Err(hr) => return d11_failed!(hr, "ID3D11Device1::OpenSharedResource1({h:?})"),
    };
    wrap_shared_resource(Obj::get(this).core.clone(), res_core, riid, out)
}

unsafe extern "win64" fn open_shared_resource_by_name(
    this: PDev,
    name_w: LPCWSTR,
    access: u32,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    let Some(name) = read_wide_unaligned(name_w) else {
        return d11_failed!(E_INVALIDARG, "ID3D11Device1::OpenSharedResourceByName: null lpName");
    };
    let res_core = match lookup_named_shared_resource(&name, access) {
        Ok(c) => c,
        Err(hr) => {
            return d11_failed!(
                hr,
                "ID3D11Device1::OpenSharedResourceByName({name:?}, {access:#x})"
            )
        }
    };
    wrap_shared_resource(Obj::get(this).core.clone(), res_core, riid, out)
}

unsafe extern "win64" fn create_device_context_state(
    this: PDev,
    _flags: u32,
    levels: *const u32,
    n: u32,
    sdk: u32,
    iface: *const Guid,
    chosen: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if sdk != D3D11_SDK_VERSION || (n > 0 && levels.is_null()) || iface.is_null() {
        return E_INVALIDARG;
    }
    let Some(emulated) = Guid::read(iface) else {
        return E_INVALIDARG;
    };
    match emulated {
        IID_ID3D11Device | IID_ID3D11Device1 => {}
        crate::dxgi::adapter::IID_ID3D10Device | IID_ID3D10Device1 => {
            return d11_failed!(
                DXGI_ERROR_UNSUPPORTED,
                "ID3D11Device1::CreateDeviceContextState: D3D10 emulated interface is unsupported"
            );
        }
        _ => return E_INVALIDARG,
    }
    let core = &Obj::get(this).core;
    let selected_level = if n == 0 {
        core.feature_level
    } else {
        let mut found = None;
        for i in 0..n as usize {
            let fl = std::ptr::read_unaligned(levels.add(i));
            if fl <= core.feature_level
                && matches!(
                    fl,
                    D3D_FEATURE_LEVEL_9_1
                        | D3D_FEATURE_LEVEL_9_2
                        | D3D_FEATURE_LEVEL_9_3
                        | D3D_FEATURE_LEVEL_10_0
                        | D3D_FEATURE_LEVEL_10_1
                        | D3D_FEATURE_LEVEL_11_0
                        | D3D_FEATURE_LEVEL_11_1
                )
            {
                found = Some(fl);
                break;
            }
        }
        let Some(fl) = found else {
            return E_INVALIDARG;
        };
        fl
    };
    if !chosen.is_null() {
        std::ptr::write_unaligned(chosen, selected_level);
    }
    if out.is_null() {
        return S_FALSE;
    }
    let st = D3d11DeviceContextState::new_com(
        core.clone(),
        selected_level,
        super::context::ContextState::default(),
    );
    std::ptr::write_unaligned(out, st as *mut c_void);
    S_OK
}

unsafe extern "win64" fn check_format_support(_this: PDev, format: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let (s1, _) = d3d12_metal::format::support(format);
    std::ptr::write_unaligned(out, s1 | if s1 != 0 { 0x20000 } else { 0 }); // + D3D11_FORMAT_SUPPORT_CPU_LOCKABLE
    if s1 == 0 { E_FAIL } else { S_OK }
}

unsafe extern "win64" fn check_multisample_quality_levels(
    _this: PDev,
    format: u32,
    samples: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, d3d12_metal::format::msaa_quality_levels(format, samples));
    S_OK
}

unsafe extern "win64" fn check_counter_info(_this: PDev, out: *mut D3D11_COUNTER_INFO) {
    if !out.is_null() {
        std::ptr::write_unaligned(out, D3D11_COUNTER_INFO::default());
    }
}

/// Native-unsupported: Apple Silicon Metal exposes zero device-dependent performance
/// counters (`CheckCounterInfo` reports `LastDeviceDependentCounter = 0`). Matches
/// Windows D3D11 drivers without device-dependent counters by validating `pDesc`
/// (`E_INVALIDARG` on null) and returning `DXGI_ERROR_UNSUPPORTED`
/// (Microsoft Learn: `ID3D11Device::CheckCounter`).
unsafe extern "win64" fn check_counter(
    _this: PDev,
    desc: *const D3D11_COUNTER_DESC,
    _ty: *mut u32,
    _active: *mut u32,
    _name: *mut u8,
    _name_len: *mut u32,
    _units: *mut u8,
    _units_len: *mut u32,
    _text: *mut u8,
    _text_len: *mut u32,
) -> HRESULT {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    DXGI_ERROR_UNSUPPORTED
}

unsafe extern "win64" fn check_feature_support(_this: PDev, feat: u32, data: *mut c_void, size: u32) -> HRESULT {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let buf = std::slice::from_raw_parts_mut(data as *mut u8, size as usize);
    let put = |b: &mut [u8], vals: &[u32]| {
        for (i, v) in vals.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    };
    let rd = |b: &[u8], i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    match feat {
        feature::THREADING => {
            if size != 8 { return E_INVALIDARG; }
            put(buf, &[1, 1]); // DriverConcurrentCreates, DriverCommandLists
            S_OK
        }
        feature::DOUBLES => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[0]); // Metal has no fp64
            S_OK
        }
        feature::FORMAT_SUPPORT => {
            if size != 8 { return E_INVALIDARG; }
            let (s1, _) = d3d12_metal::format::support(rd(buf, 0));
            put(&mut buf[4..], &[s1 | if s1 != 0 { 0x20000 } else { 0 }]);
            S_OK
        }
        feature::FORMAT_SUPPORT2 => {
            if size != 8 { return E_INVALIDARG; }
            let (_, s2) = d3d12_metal::format::support(rd(buf, 0));
            put(&mut buf[4..], &[s2]);
            S_OK
        }
        feature::D3D10_X_HARDWARE_OPTIONS => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[1]); // ComputeShaders_Plus_RawAndStructuredBuffers_Via_Shader_4_x
            S_OK
        }
        feature::D3D11_OPTIONS => {
            if size != 56 { return E_INVALIDARG; }
            // OutputMergerLogicOp=0, UAVOnlyForcedSampleCount=0, DiscardAPIs=1, FlagsForUpdateCopy=1,
            // ClearView=1, CopyWithOverlap=1, ConstantBufferPartialUpdate=1, ConstantBufferOffsetting=1,
            // MapNoOverwriteDynamicCB=1, MapNoOverwriteDynamicSRV=1, MSRTVForcedSampleOne=0,
            // SAD4=0, ExtendedDoubles=0, ExtendedResourceSharing=0
            put(buf, &[0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0]);
            S_OK
        }
        feature::ARCHITECTURE_INFO => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[1]); // TileBasedDeferredRenderer = TRUE (Apple Silicon TBDR)
            S_OK
        }
        feature::D3D9_OPTIONS | feature::D3D9_SHADOW_SUPPORT | feature::D3D9_SIMPLE_INSTANCING_SUPPORT => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[1]);
            S_OK
        }
        feature::SHADER_MIN_PRECISION_SUPPORT => {
            if size != 8 { return E_INVALIDARG; }
            put(buf, &[2, 2]); // 16-bit
            S_OK
        }
        feature::D3D11_OPTIONS1 => {
            if size != 16 { return E_INVALIDARG; }
            put(buf, &[0, 1, 1, 0]); // TiledResourcesTier=0, MinMaxFiltering=1, ClearViewDepthOnly=1, MapOnDefaultBuffers=0
            S_OK
        }
        feature::MARKER_SUPPORT => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[0]);
            S_OK
        }
        feature::D3D9_OPTIONS1 => {
            if size != 16 { return E_INVALIDARG; }
            put(buf, &[1, 1, 1, 1]);
            S_OK
        }
        feature::D3D11_OPTIONS2 => {
            if size != 32 { return E_INVALIDARG; }
            let rovs = u32::from(
                d3d12_metal::metal::device().is_some_and(|d| d.supports_raster_order_groups()),
            );
            // PSSpecifiedStencilRef=0, TypedUAVLoadAdditionalFormats=1, ROVs=hardware ROG,
            // ConservativeRasterTier=0, TiledTier=0, MapOnDefaultTex=0, StdSwizzle=0, UMA=1
            put(buf, &[0, 1, rovs, 0, 0, 0, 0, 1]);
            S_OK
        }
        feature::D3D11_OPTIONS3 => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[1]); // VPAndRTArrayIndexFromAnyShaderFeedingRasterizer
            S_OK
        }
        feature::GPU_VIRTUAL_ADDRESS_SUPPORT => {
            if size != 8 { return E_INVALIDARG; }
            put(buf, &[40, 40]);
            S_OK
        }
        feature::D3D11_OPTIONS4 => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[0]);
            S_OK
        }
        feature::SHADER_CACHE => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[0]);
            S_OK
        }
        feature::D3D11_OPTIONS5 => {
            if size != 4 { return E_INVALIDARG; }
            put(buf, &[0]);
            S_OK
        }
        _ => d11_failed!(E_INVALIDARG, "ID3D11Device::CheckFeatureSupport({feat}, size {size})"),
    }
}

unsafe extern "win64" fn get_feature_level(this: PDev) -> u32 {
    Obj::get(this).core.feature_level
}

unsafe extern "win64" fn get_creation_flags(this: PDev) -> u32 {
    Obj::get(this).core.creation_flags
}

pub(crate) unsafe extern "win64" fn get_device_removed_reason(this: PDev) -> HRESULT {
    *Obj::get(this).core.removed_reason.lock().unwrap()
}

unsafe extern "win64" fn get_immediate_context(this: PDev, out: *mut *mut c_void) {
    if out.is_null() {
        return;
    }
    let core = &Obj::get(this).core;
    let p = core.imm_ctx_com.load(Ordering::Acquire);
    if p != 0 {
        com_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(out, p as *mut c_void);
    } else {
        std::ptr::write_unaligned(out, D3d11Context::new_immediate(core.clone()) as *mut c_void);
    }
}

unsafe extern "win64" fn get_immediate_context1(this: PDev, out: *mut *mut c_void) {
    get_immediate_context(this, out);
}

unsafe extern "win64" fn set_exception_mode(this: PDev, flags: u32) -> HRESULT {
    Obj::get(this).core.exception_mode.store(flags, Ordering::Relaxed);
    S_OK
}

unsafe extern "win64" fn get_exception_mode(this: PDev) -> u32 {
    Obj::get(this).core.exception_mode.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Tear-off IDXGIDevice1 + D3D11-capable DXGI adapter/factory bridge
// ---------------------------------------------------------------------------

pub struct DxgiDevice {
    pub core: Arc<DeviceCore>,
    _owner: Option<super::context::ComRef>,
}

static DXGI_DEV_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for DxgiDevice {
    const TRACE_RELEASE: bool = false;

    fn class() -> &'static Class {
        class_once(&DXGI_DEV_CLASS, || {
            let mut s = dxgi_object_slots::<DxgiDevice>();
            s.extend([
                ("GetParent", Some(dxgi_dev_get_parent as *const ())),
                ("GetAdapter", Some(dxgi_dev_get_adapter as *const ())),
                ("CreateSurface", Some(dxgi_dev_create_surface as *const ())),
                ("QueryResourceResidency", Some(dxgi_dev_query_residency as *const ())),
                ("SetGPUThreadPriority", Some(dxgi_dev_set_prio as *const ())),
                ("GetGPUThreadPriority", Some(dxgi_dev_get_prio as *const ())),
                // IDXGIDevice1
                ("SetMaximumFrameLatency", Some(dxgi_dev_set_latency as *const ())),
                ("GetMaximumFrameLatency", Some(dxgi_dev_get_latency as *const ())),
                // IDXGIDevice2
                ("OfferResources", Some(dxgi_dev_offer_resources as *const ())),
                ("ReclaimResources", Some(dxgi_dev_reclaim_resources as *const ())),
                ("EnqueueSetEvent", Some(dxgi_dev_enqueue_set_event as *const ())),
                // IDXGIDevice3
                ("Trim", Some(dxgi_dev_trim as *const ())),
            ]);
            debug_assert_eq!(s.len(), IDXGI_DEVICE3_TOTAL_SLOTS);
            Class {
                name: "IDXGIDevice3",
                vtbl: build_vtable("IDXGIDevice3", &s),
                iids: &[
                    crate::dxgi::IID_IDXGIObject,
                    IID_IDXGIDevice,
                    IID_IDXGIDevice1,
                    IID_IDXGIDevice2,
                    IID_IDXGIDevice3,
                ],
            }
        })
    }

    unsafe fn query_extra(this: *mut Obj<Self>, iid: &Guid) -> Option<*mut c_void> {
        if *iid == IID_ID3D11Device || *iid == IID_ID3D11Device1 {
            return Some(D3d11Device::get_or_wrap(&Obj::get(this).core) as *mut c_void);
        }
        None
    }
}

type PGD = *mut Obj<DxgiDevice>;

unsafe extern "win64" fn dxgi_dev_get_parent(this: PGD, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if let Some(adapter) = Obj::get(this).core.core_adapter.get() {
        return query_out(adapter.as_ptr(), riid, out);
    }
    let a = new_d3d11_adapter();
    let hr = query_out(a, riid, out);
    com_release(a);
    hr
}

unsafe extern "win64" fn dxgi_dev_get_adapter(this: PGD, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    if let Some(adapter) = Obj::get(this).core.core_adapter.get() {
        adapter.copy_out(out);
    } else {
        std::ptr::write_unaligned(out, new_d3d11_adapter());
    }
    S_OK
}

unsafe extern "win64" fn dxgi_dev_create_surface(
    this: PGD,
    desc: *const DXGI_SURFACE_DESC,
    num_surfaces: u32,
    dxgi_usage: u32,
    shared: *const HANDLE,
    out: *mut *mut c_void,
) -> HRESULT {
    if desc.is_null() || num_surfaces == 0 || out.is_null() {
        return E_INVALIDARG;
    }
    for i in 0..num_surfaces as usize {
        std::ptr::write_unaligned(out.add(i), std::ptr::null_mut());
    }
    let sd = std::ptr::read_unaligned(desc);
    if sd.Width == 0 || sd.Height == 0 {
        return E_INVALIDARG;
    }
    let core = &Obj::get(this).core;

    // If a shared handle is provided, open it as an IDXGISurface (valid for num_surfaces == 1).
    if !shared.is_null() {
        let h = std::ptr::read_unaligned(shared);
        if !h.is_null() {
            if num_surfaces != 1 {
                return E_INVALIDARG;
            }
            let res_core = match lookup_legacy_shared_resource(h)
                .or_else(|_| lookup_nt_shared_resource(h))
            {
                Ok(c) => c,
                Err(hr) => return hr,
            };
            return wrap_shared_resource(core.clone(), res_core, &IID_IDXGISurface, out);
        }
    }

    // Translate DXGI_USAGE flags into D3D11_TEXTURE2D_DESC fields.
    let cpu_bits = dxgi_usage & 0xF;
    let (d3d_usage, cpu_access) = match cpu_bits {
        1 => (usage::DYNAMIC, cpu_access::WRITE),
        2 | 3 => (usage::STAGING, cpu_access::READ | cpu_access::WRITE),
        _ => (usage::DEFAULT, 0),
    };
    let mut bind_flags = 0u32;
    if dxgi_usage & 0x10 != 0 {
        bind_flags |= bind_flag::SHADER_RESOURCE;
    }
    if dxgi_usage & 0x20 != 0 {
        bind_flags |= bind_flag::RENDER_TARGET;
    }
    if dxgi_usage & 0x400 != 0 {
        bind_flags |= bind_flag::UNORDERED_ACCESS;
    }
    if d3d_usage == usage::STAGING {
        bind_flags = 0;
    }
    let mut misc_flags = 0u32;
    if dxgi_usage & 0x80 != 0 {
        misc_flags |= misc_flag::SHARED;
    }

    let td = D3D11_TEXTURE2D_DESC {
        Width: sd.Width,
        Height: sd.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: sd.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: sd.SampleDesc.Count.max(1),
            Quality: sd.SampleDesc.Quality,
        },
        Usage: d3d_usage,
        BindFlags: bind_flags,
        CPUAccessFlags: cpu_access,
        MiscFlags: misc_flags,
    };

    let mut created: Vec<*mut c_void> = Vec::with_capacity(num_surfaces as usize);
    for _ in 0..num_surfaces {
        let res = match ResourceCore::new_texture2d(core.clone(), td) {
            Ok(r) => r,
            Err(hr) => {
                for p in created {
                    com_release(p);
                }
                return hr;
            }
        };
        let tex = match D3d11Texture2D::new_com(core.clone(), res.clone()) {
            Ok(tex) => tex,
            Err(hr) => {
                for p in created {
                    com_release(p);
                }
                return hr;
            }
        };
        // `DxgiSurface` takes ownership of `tex`'s initial refcount (drops via `com_release`).
        let surf = DxgiSurface::new_com(tex as usize, core.clone(), res, 0);
        created.push(surf);
    }
    for (i, p) in created.into_iter().enumerate() {
        std::ptr::write_unaligned(out.add(i), p);
    }
    S_OK
}

unsafe extern "win64" fn dxgi_dev_query_residency(
    _this: PGD, _res: *const *mut c_void, status: *mut u32, n: u32,
) -> HRESULT {
    if !status.is_null() {
        for i in 0..n as usize {
            std::ptr::write_unaligned(status.add(i), 1); // DXGI_RESIDENCY_FULLY_RESIDENT
        }
    }
    S_OK
}

unsafe extern "win64" fn dxgi_dev_set_prio(this: PGD, prio: i32) -> HRESULT {
    if !(-7..=7).contains(&prio) {
        return E_INVALIDARG;
    }
    Obj::get(this).core.gpu_thread_priority.store(prio, Ordering::Relaxed);
    S_OK
}

unsafe extern "win64" fn dxgi_dev_get_prio(this: PGD, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, Obj::get(this).core.gpu_thread_priority.load(Ordering::Relaxed));
    S_OK
}

unsafe extern "win64" fn dxgi_dev_set_latency(this: PGD, max_latency: u32) -> HRESULT {
    let v = if max_latency == 0 { 3 } else if max_latency <= 16 { max_latency } else { return E_INVALIDARG };
    Obj::get(this).core.max_frame_latency.store(v, Ordering::Relaxed);
    S_OK
}

unsafe extern "win64" fn dxgi_dev_get_latency(this: PGD, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, Obj::get(this).core.max_frame_latency.load(Ordering::Relaxed));
    S_OK
}

unsafe extern "win64" fn dxgi_dev_offer_resources(
    _this: PGD,
    _num: u32,
    _resources: *const *mut c_void,
    _priority: u32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn dxgi_dev_reclaim_resources(
    _this: PGD,
    num: u32,
    _resources: *const *mut c_void,
    discarded: *mut BOOL,
) -> HRESULT {
    if !discarded.is_null() {
        for i in 0..num as usize {
            std::ptr::write_unaligned(discarded.add(i), FALSE);
        }
    }
    S_OK
}

unsafe extern "win64" fn dxgi_dev_enqueue_set_event(this: PGD, event: HANDLE) -> HRESULT {
    if event.is_null() {
        return E_INVALIDARG;
    }
    let Some(ev) = crate::handles::get_as::<crate::handles::Event>(event) else {
        return d11_failed!(E_INVALIDARG, "IDXGIDevice2::EnqueueSetEvent({event:?}): not an event handle");
    };
    let core = &Obj::get(this).core;
    let val = core.flush_immediate();
    if core.is_removed() {
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    core.queue.timeline.on_completion(val, Box::new(move || ev.set()));
    S_OK
}

unsafe extern "win64" fn dxgi_dev_trim(this: PGD) {
    Obj::get(this).core.flush_immediate();
}

// ---------------------------------------------------------------------------
// D3D11-aware DXGI Adapter & Factory wrappers (enables the standard
// `device->QI(IDXGIDevice)->GetAdapter()->GetParent(IDXGIFactory)->CreateSwapChain(device)`
// sequence without modifying `crate::dxgi`).
// ---------------------------------------------------------------------------

pub(crate) unsafe fn is_core_factory_adapter(factory: *mut c_void, adapter: *mut c_void) -> bool {
    unsafe fn native<T: ComClass>(ptr: *mut c_void) -> bool {
        ptr.cast::<Obj<T>>().is_aligned()
            && crate::kernel32::memory::inaccessible(ptr as usize, std::mem::size_of::<Obj<T>>(), false).is_none()
            && Obj::<T>::from_iface(ptr).is_some()
    }
    (native::<crate::dxgi::Factory>(factory) || native::<D3d11DxgiFactory>(factory))
        && (native::<crate::dxgi::adapter::Adapter>(adapter) || native::<D3d11DxgiAdapter>(adapter))
}

struct D3d11DxgiAdapter {
    inner_adapter: usize,
    factory: usize,
}

impl Drop for D3d11DxgiAdapter {
    fn drop(&mut self) {
        unsafe {
            com_release(self.inner_adapter as *mut c_void);
            com_release(self.factory as *mut c_void);
        }
    }
}

static D11_ADAPTER_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11DxgiAdapter {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        use crate::dxgi::adapter::*;
        class_once(&D11_ADAPTER_CLASS, || {
            let mut s = dxgi_object_slots::<D3d11DxgiAdapter>();
            s.extend([
                ("GetParent", Some(adp_get_parent as *const ())),
                ("EnumOutputs", Some(adp_enum_outputs as *const ())),
                ("GetDesc", Some(adp_get_desc as *const ())),
                ("CheckInterfaceSupport", Some(adp_check_iface as *const ())),
                ("GetDesc1", Some(adp_get_desc1 as *const ())),
                ("GetDesc2", Some(adp_get_desc2 as *const ())),
                ("RegisterHardwareContentProtectionTeardownStatusEvent", Some(adp_reg_event as *const ())),
                ("UnregisterHardwareContentProtectionTeardownStatus", Some(adp_unreg as *const ())),
                ("QueryVideoMemoryInfo", Some(adp_query_vmem as *const ())),
                ("SetVideoMemoryReservation", Some(adp_set_vmem as *const ())),
                ("RegisterVideoMemoryBudgetChangeNotificationEvent", Some(adp_reg_event as *const ())),
                ("UnregisterVideoMemoryBudgetChangeNotification", Some(adp_unreg as *const ())),
                ("GetDesc3", Some(adp_get_desc3 as *const ())),
            ]);
            Class {
                name: "IDXGIAdapter4(D3D11)",
                vtbl: build_vtable("IDXGIAdapter4(D3D11)", &s),
                iids: &[
                    crate::dxgi::IID_IDXGIObject,
                    IID_IDXGIAdapter,
                    IID_IDXGIAdapter1,
                    IID_IDXGIAdapter2,
                    IID_IDXGIAdapter3,
                    IID_IDXGIAdapter4,
                ],
            }
        })
    }
}

unsafe fn new_d3d11_adapter() -> *mut c_void {
    let mut base_f: *mut c_void = std::ptr::null_mut();
    let _ = crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut base_f);
    let inner_adapter = if !base_f.is_null() {
        let a = crate::dxgi::adapter::new_adapter(base_f as *mut Obj<crate::dxgi::Factory>) as *mut c_void;
        com_release(base_f);
        a
    } else {
        std::ptr::null_mut()
    };
    let factory = new_d3d11_factory();
    Obj::new(D3d11DxgiAdapter { inner_adapter: inner_adapter as usize, factory: factory as usize }) as *mut c_void
}

unsafe fn adp_call_slot<F>(this: *mut Obj<D3d11DxgiAdapter>, slot: usize) -> Option<(*mut c_void, F)> {
    let p = Obj::get(this).inner_adapter as *mut c_void;
    if p.is_null() { return None; }
    let vt = *(p as *const *const usize);
    Some((p, std::mem::transmute_copy(&*vt.add(slot))))
}

unsafe extern "win64" fn adp_get_parent(this: *mut Obj<D3d11DxgiAdapter>, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    query_out(Obj::get(this).factory as *mut c_void, riid, out)
}
unsafe extern "win64" fn adp_enum_outputs(this: *mut Obj<D3d11DxgiAdapter>, i: u32, out: *mut *mut c_void) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT;
    adp_call_slot::<Fn>(this, 7).map_or(DXGI_ERROR_NOT_FOUND, |(p, f)| f(p, i, out))
}
unsafe extern "win64" fn adp_get_desc(this: *mut Obj<D3d11DxgiAdapter>, out: *mut c_void) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT;
    adp_call_slot::<Fn>(this, 8).map_or(E_FAIL, |(p, f)| f(p, out))
}
unsafe extern "win64" fn adp_check_iface(_this: *mut Obj<D3d11DxgiAdapter>, iid: *const Guid, umd: *mut i64) -> HRESULT {
    crate::dxgi::adapter::check_interface_support_impl(iid, umd)
}
unsafe extern "win64" fn adp_get_desc1(this: *mut Obj<D3d11DxgiAdapter>, out: *mut c_void) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT;
    adp_call_slot::<Fn>(this, 10).map_or(E_FAIL, |(p, f)| f(p, out))
}
unsafe extern "win64" fn adp_get_desc2(this: *mut Obj<D3d11DxgiAdapter>, out: *mut c_void) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT;
    adp_call_slot::<Fn>(this, 11).map_or(E_FAIL, |(p, f)| f(p, out))
}
unsafe extern "win64" fn adp_reg_event(_this: *mut Obj<D3d11DxgiAdapter>, _ev: HANDLE, cookie: *mut u32) -> HRESULT {
    if !cookie.is_null() { std::ptr::write_unaligned(cookie, 1); }
    S_OK
}
unsafe extern "win64" fn adp_unreg(_this: *mut Obj<D3d11DxgiAdapter>, _cookie: u32) {}
unsafe extern "win64" fn adp_query_vmem(this: *mut Obj<D3d11DxgiAdapter>, node: u32, group: u32, out: *mut c_void) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, u32, u32, *mut c_void) -> HRESULT;
    adp_call_slot::<Fn>(this, 14).map_or(E_FAIL, |(p, f)| f(p, node, group, out))
}
unsafe extern "win64" fn adp_set_vmem(_this: *mut Obj<D3d11DxgiAdapter>, _node: u32, _group: u32, _bytes: u64) -> HRESULT { S_OK }
unsafe extern "win64" fn adp_get_desc3(this: *mut Obj<D3d11DxgiAdapter>, out: *mut c_void) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT;
    adp_call_slot::<Fn>(this, 18).map_or(E_FAIL, |(p, f)| f(p, out))
}

struct D3d11DxgiFactory {
    inner: usize,
}

impl Drop for D3d11DxgiFactory {
    fn drop(&mut self) {
        if self.inner != 0 {
            unsafe { com_release(self.inner as *mut c_void) };
        }
    }
}

static D11_FACTORY_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for D3d11DxgiFactory {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        use crate::dxgi::*;
        class_once(&D11_FACTORY_CLASS, || {
            let mut s = dxgi_object_slots::<D3d11DxgiFactory>();
            s.extend([
                ("GetParent", Some(fac_get_parent as *const ())),
                ("EnumAdapters", Some(fac_enum_adapters as *const ())),
                ("MakeWindowAssociation", Some(fac_make_window_assoc as *const ())),
                ("GetWindowAssociation", Some(fac_get_window_assoc as *const ())),
                ("CreateSwapChain", Some(fac_create_swapchain as *const ())),
                ("CreateSoftwareAdapter", Some(fac_create_sw as *const ())),
                ("EnumAdapters1", Some(fac_enum_adapters as *const ())),
                ("IsCurrent", Some(fac_is_current as *const ())),
                ("IsWindowedStereoEnabled", Some(fac_is_stereo as *const ())),
                ("CreateSwapChainForHwnd", Some(fac_create_swapchain_hwnd as *const ())),
                ("CreateSwapChainForCoreWindow", Some(fac_unsupported as *const ())),
                ("GetSharedResourceAdapterLuid", Some(fac_shared_luid as *const ())),
                ("RegisterStereoStatusWindow", Some(fac_reg_status_win as *const ())),
                ("RegisterStereoStatusEvent", Some(fac_reg_status_ev as *const ())),
                ("UnregisterStereoStatus", Some(fac_unreg as *const ())),
                ("RegisterOcclusionStatusWindow", Some(fac_reg_status_win as *const ())),
                ("RegisterOcclusionStatusEvent", Some(fac_reg_status_ev as *const ())),
                ("UnregisterOcclusionStatus", Some(fac_unreg as *const ())),
                ("CreateSwapChainForComposition", Some(fac_unsupported as *const ())),
                ("GetCreationFlags", Some(fac_get_flags as *const ())),
                ("EnumAdapterByLuid", Some(fac_enum_luid as *const ())),
                ("EnumWarpAdapter", Some(fac_enum_warp as *const ())),
                ("CheckFeatureSupport", Some(fac_check_feat as *const ())),
                ("EnumAdapterByGpuPreference", Some(fac_enum_gpu_pref as *const ())),
                ("RegisterAdaptersChangedEvent", Some(fac_reg_status_ev as *const ())),
                ("UnregisterAdaptersChangedEvent", Some(fac_unreg as *const ())),
            ]);
            Class {
                name: "IDXGIFactory7(D3D11)",
                vtbl: build_vtable("IDXGIFactory7(D3D11)", &s),
                iids: &[
                    IID_IDXGIObject,
                    IID_IDXGIFactory,
                    IID_IDXGIFactory1,
                    IID_IDXGIFactory2,
                    IID_IDXGIFactory3,
                    IID_IDXGIFactory4,
                    IID_IDXGIFactory5,
                    IID_IDXGIFactory6,
                    IID_IDXGIFactory7,
                ],
            }
        })
    }
}

pub unsafe fn new_d3d11_factory() -> *mut c_void {
    let mut inner: *mut c_void = std::ptr::null_mut();
    let _ = crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory7, &mut inner);
    Obj::new(D3d11DxgiFactory { inner: inner as usize }) as *mut c_void
}

unsafe fn fac_slot<F>(this: *mut Obj<D3d11DxgiFactory>, slot: usize) -> Option<(*mut c_void, F)> {
    let p = Obj::get(this).inner as *mut c_void;
    if p.is_null() { return None; }
    let vt = *(p as *const *const usize);
    Some((p, std::mem::transmute_copy(&*vt.add(slot))))
}

unsafe extern "win64" fn fac_get_parent(_this: *mut Obj<D3d11DxgiFactory>, _riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    E_NOINTERFACE
}
unsafe extern "win64" fn fac_enum_adapters(_this: *mut Obj<D3d11DxgiFactory>, i: u32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return DXGI_ERROR_INVALID_CALL; }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if i != 0 || d3d12_metal::metal::device().is_none() { return DXGI_ERROR_NOT_FOUND; }
    std::ptr::write_unaligned(out, new_d3d11_adapter());
    S_OK
}
unsafe extern "win64" fn fac_make_window_assoc(this: *mut Obj<D3d11DxgiFactory>, hwnd: HWND, flags: u32) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, HWND, u32) -> HRESULT;
    fac_slot::<Fn>(this, 8).map_or(S_OK, |(p, f)| f(p, hwnd, flags))
}
unsafe extern "win64" fn fac_get_window_assoc(this: *mut Obj<D3d11DxgiFactory>, out: *mut HWND) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, *mut HWND) -> HRESULT;
    fac_slot::<Fn>(this, 9).map_or(E_FAIL, |(p, f)| f(p, out))
}
unsafe extern "win64" fn fac_create_swapchain(
    this: *mut Obj<D3d11DxgiFactory>,
    device: *mut c_void,
    desc: *const SwapChainDesc,
    out: *mut *mut c_void,
) -> HRESULT {
    if desc.is_null() || out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    if let Some(core) = device_core_from_ptr(device) {
        let d = std::ptr::read_unaligned(desc);
        let d1 = SwapChainDesc1 {
            width: d.width,
            height: d.height,
            format: d.format,
            stereo: FALSE,
            sample_count: d.sample_count,
            sample_quality: d.sample_quality,
            buffer_usage: d.buffer_usage,
            buffer_count: d.buffer_count,
            scaling: 0,
            swap_effect: d.swap_effect,
            alpha_mode: 0,
            flags: d.flags,
        };
        let fs = FullscreenDesc {
            refresh_num: d.refresh_num,
            refresh_den: d.refresh_den,
            scanline_ordering: d.scanline_ordering,
            scaling: d.scaling,
            windowed: d.windowed,
        };
        return super::swapchain::create_for_d3d11(core, this as *mut c_void, d.output_window, d1, Some(fs), out);
    }
    type Fn = unsafe extern "win64" fn(*mut c_void, *mut c_void, *const SwapChainDesc, *mut *mut c_void) -> HRESULT;
    fac_slot::<Fn>(this, 10).map_or(DXGI_ERROR_INVALID_CALL, |(p, f)| f(p, device, desc, out))
}
unsafe extern "win64" fn fac_create_swapchain_hwnd(
    this: *mut Obj<D3d11DxgiFactory>,
    device: *mut c_void,
    hwnd: HWND,
    desc: *const SwapChainDesc1,
    fs: *const FullscreenDesc,
    restrict: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if desc.is_null() || out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    if let Some(core) = device_core_from_ptr(device) {
        let d1 = std::ptr::read_unaligned(desc);
        let fs = if fs.is_null() { None } else { Some(std::ptr::read_unaligned(fs)) };
        return super::swapchain::create_for_d3d11(core, this as *mut c_void, hwnd as usize, d1, fs, out);
    }
    type Fn = unsafe extern "win64" fn(*mut c_void, *mut c_void, HWND, *const SwapChainDesc1, *const FullscreenDesc, *mut c_void, *mut *mut c_void) -> HRESULT;
    fac_slot::<Fn>(this, 15).map_or(DXGI_ERROR_INVALID_CALL, |(p, f)| f(p, device, hwnd, desc, fs, restrict, out))
}
unsafe extern "win64" fn fac_create_sw(_this: *mut Obj<D3d11DxgiFactory>, _m: HMODULE, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    DXGI_ERROR_UNSUPPORTED
}
unsafe extern "win64" fn fac_is_current(_this: *mut Obj<D3d11DxgiFactory>) -> BOOL { TRUE }
unsafe extern "win64" fn fac_is_stereo(_this: *mut Obj<D3d11DxgiFactory>) -> BOOL { FALSE }
unsafe extern "win64" fn fac_unsupported(_this: *mut Obj<D3d11DxgiFactory>) -> HRESULT { DXGI_ERROR_UNSUPPORTED }
unsafe extern "win64" fn fac_shared_luid(_this: *mut Obj<D3d11DxgiFactory>, _h: HANDLE, out: *mut u64) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, 0); }
    E_INVALIDARG
}
unsafe extern "win64" fn fac_reg_status_win(_this: *mut Obj<D3d11DxgiFactory>, _hwnd: HWND, _msg: u32, cookie: *mut u32) -> HRESULT {
    if !cookie.is_null() { std::ptr::write_unaligned(cookie, 1); }
    S_OK
}
unsafe extern "win64" fn fac_reg_status_ev(_this: *mut Obj<D3d11DxgiFactory>, _ev: HANDLE, cookie: *mut u32) -> HRESULT {
    if !cookie.is_null() { std::ptr::write_unaligned(cookie, 1); }
    S_OK
}
unsafe extern "win64" fn fac_unreg(_this: *mut Obj<D3d11DxgiFactory>, _cookie: u32) {}
unsafe extern "win64" fn fac_get_flags(_this: *mut Obj<D3d11DxgiFactory>) -> u32 { 0 }
unsafe extern "win64" fn fac_enum_luid(_this: *mut Obj<D3d11DxgiFactory>, luid: u64, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return DXGI_ERROR_INVALID_CALL; }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if luid != crate::dxgi::adapter::adapter_luid() { return DXGI_ERROR_NOT_FOUND; }
    let a = new_d3d11_adapter();
    let hr = query_out(a, riid, out);
    com_release(a);
    hr
}
unsafe extern "win64" fn fac_enum_warp(_this: *mut Obj<D3d11DxgiFactory>, _riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    DXGI_ERROR_NOT_FOUND
}
unsafe extern "win64" fn fac_check_feat(this: *mut Obj<D3d11DxgiFactory>, feat: u32, data: *mut c_void, size: u32) -> HRESULT {
    type Fn = unsafe extern "win64" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT;
    fac_slot::<Fn>(this, 28).map_or(E_INVALIDARG, |(p, f)| f(p, feat, data, size))
}
unsafe extern "win64" fn fac_enum_gpu_pref(_this: *mut Obj<D3d11DxgiFactory>, i: u32, _pref: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return DXGI_ERROR_INVALID_CALL; }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if i != 0 || d3d12_metal::metal::device().is_none() { return DXGI_ERROR_NOT_FOUND; }
    let a = new_d3d11_adapter();
    let hr = query_out(a, riid, out);
    com_release(a);
    hr
}

#[cfg(test)]
mod admission_tests;
