//! ID3D12GraphicsCommandList10 over `d3d12_metal::metal::cmdlist::CommandList`.
//!
//! Methods capture their arguments (CPU descriptors are read at call time,
//! D3D12 semantics) and [`rec`] queues the Metal encoding for the command
//! stream thread ([`super::cs`]), which replays it into the list's
//! `MTL4CommandBuffer` in order. Root arguments and compute PSOs feed
//! `Dispatch`; graphics state is stored until the draw paths arrive with
//! graphics PSOs.

use super::com::*;
use super::cs;
use super::descheap::read_target;
use super::device::{current_health, Health};
use super::{dsv_trace, failed};
use super::queue;
use super::resource;
use super::tr::{self, tr};
use super::vtables::*;
use crate::types::*;
use d3d12_metal::metal::cmdlist::{AliasingBarrier, CommandList as MtlList, DescriptorBindings, IndirectBuffer, TargetView};
use d3d12_metal::metal::queue::ListType;
use d3d12_metal::types::{Rect, ResourceBarrier};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use d3d12_metal::types::Viewport;

/// COM-level list state (draw state lives in the Metal list).
#[derive(Default)]
pub struct GfxState {
    /// `ID3D12DescriptorHeap*` (not owned, D3D12 semantics).
    pub heaps: Vec<usize>,
}

pub struct ListState {
    pub l: MtlList,
    pub gfx: GfxState,
    // A bad root setter can precede the first native PSO. Retain the first
    // error through CS batch boundaries and decide at Close which policy applies.
    pub(super) error: Option<(HRESULT, String)>,
    pub(super) close_hr: HRESULT,
}

impl ListState {
    fn error(&mut self, hr: HRESULT, detail: std::fmt::Arguments<'_>) {
        log::warn!(target: "d3d", "{detail}");
        self.error.get_or_insert_with(|| (hr, detail.to_string()));
    }

    fn draw_error(&mut self, detail: std::fmt::Arguments<'_>) {
        if dsv_trace::enabled() {
            self.error(E_FAIL, format_args!("{detail} {}", self.l.depth_diagnostic()));
        } else {
            self.error(E_FAIL, detail);
        }
    }

    fn finish(&mut self, native: bool) {
        // Always end any open Metal encoders, even on a poisoned recording.
        self.close_hr = match self.l.close() {
            Ok(()) => S_OK,
            Err(e) => {
                self.error(E_FAIL, format_args!("ID3D12GraphicsCommandList::Close: {e}"));
                E_FAIL
            }
        };
        if native {
            if let Some((hr, detail)) = &mut self.error {
                if dsv_trace::enabled() {
                    // The guest may have rebound the output merger after the
                    // rejected draw. Preserve both snapshots through Execute.
                    detail.push_str(&format!(" final_close_dsv={:?} [{}]", self.l.gfx.dsv, self.l.depth_diagnostic()));
                }
                self.close_hr = failed!(*hr, "Close rejected native recording: {detail}");
            }
        }
    }
}

#[derive(Default)]
struct Recording {
    allocator: Option<queue::AllocatorUse>,
    // Also set after participation in a mixed submission. The reference
    // members have the same one-commit restriction as the native members.
    native: bool,
    submitted: bool,
    failed: HRESULT,
}

pub struct CommandList {
    pub kind: ListType,
    health: Arc<Health>,
    // Guard the hot recording path without taking a second mutex per command.
    open: AtomicBool,
    has_native: AtomicBool,
    /// Set when a `launch_cubin` encode failed on this recording (cleared on Reset
    /// or `take_cubin_failed`); kept separate from `Recording::failed` so hosted NGX
    /// callers can cleanly fall back to MetalFX without poisoning the command list.
    cubin_failed: AtomicBool,
    /// Calling-thread state. Reset may precede CS replay of a previous list.
    recording: Mutex<Recording>,
    /// Metal-side state, touched only by replayed commands (CS thread).
    pub state: Mutex<ListState>,
    /// Commands recorded since the last batch handed to the CS thread.
    pending: Mutex<cs::CmdBuf<ListState>>,
}

impl CommandList {
    #[inline]
    fn mark_native(&self) {
        if !self.has_native.load(Ordering::Relaxed) {
            self.has_native.store(true, Ordering::Relaxed);
            self.recording.lock().unwrap().native = true;
        }
    }

    /// None drops the whole call. An unclosed list is a dropped call under
    /// D3D12, whereas stale allocator storage requires device removal.
    pub(super) fn can_submit(
        &self, health: &Arc<Health>, i: usize, list: usize, queue: usize, kind: ListType,
    ) -> Option<bool> {
        let r = self.recording.lock().unwrap();
        if !Arc::ptr_eq(health, &self.health) {
            log::error!(target: "d3d", "ExecuteCommandLists dropped entire batch: list {i} belongs to another device");
            return None;
        }
        if r.failed != S_OK {
            let mut detail = self.state.lock().unwrap().error.as_ref()
                .map(|(_, e)| format!(": {e}")).unwrap_or_default();
            if dsv_trace::enabled() {
                detail.push_str(&format!(" execute_list={list:#x} queue_handle={queue:#x} queue_kind={kind:?}"));
            }
            let hr = r.failed;
            drop(r);
            health.remove(
                DXGI_ERROR_INVALID_CALL,
                format!("ExecuteCommandLists rejected batch: list {i} failed Close ({hr:#010x}){detail}"),
            );
            return None;
        }
        if let Some(a) = &r.allocator {
            if a.open {
                log::error!(target: "d3d", "ExecuteCommandLists dropped entire batch: list {i} is still open");
                return None;
            }
            if a.stale() {
                drop(r);
                health.remove(
                    DXGI_ERROR_INVALID_CALL,
                    format!("ExecuteCommandLists rejected batch: allocator reset after Close on list {i}"),
                );
                return None;
            }
        }
        Some(r.native)
    }

    /// Called only after validating the whole array. A dropped open-list
    /// call must leave every other member executable. After this point any
    /// rejection removes the device, so there is no guest retry to roll back.
    pub(super) fn claim_submission(&self, native: bool) -> bool {
        let mut r = self.recording.lock().unwrap();
        if r.allocator.is_none() {
            return true; // CreateCommandList1 before its first recording
        }
        if r.submitted && (r.native || native) {
            return false;
        }
        r.native |= native;
        r.submitted = true;
        true
    }
}

static CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for CommandList {
    fn belongs_to(&self, device: &super::device::Device) -> bool {
        device.owns(&self.health)
    }

    fn class() -> &'static Class {
        class_once(&CLASS, || Class {
            name: "ID3D12GraphicsCommandList10",
            vtbl: build_named::<CommandList>(
                "ID3D12GraphicsCommandList10",
                ID3D12GraphicsCommandList10,
                &[
                    m!("SetName" => set_name_list),
                    m!("GetType" => get_type),
                    m!("Close" => close),
                    m!("Reset" => reset),
                    m!("ClearState" => clear_state),
                    m!("ResourceBarrier" => resource_barrier),
                    m!("ClearRenderTargetView" => clear_render_target_view),
                    m!("ClearDepthStencilView" => crate::bridge_entry!(clear_depth_stencil_view)),
                    m!("OMSetRenderTargets" => om_set_render_targets),
                    m!("CopyBufferRegion" => copy_buffer_region),
                    m!("CopyTextureRegion" => copy_texture_region),
                    m!("CopyResource" => copy_resource),
                    m!("RSSetViewports" => rs_set_viewports),
                    m!("RSSetScissorRects" => rs_set_scissor_rects),
                    m!("IASetPrimitiveTopology" => ia_set_primitive_topology),
                    m!("OMSetBlendFactor" => om_set_blend_factor),
                    m!("OMSetStencilRef" => om_set_stencil_ref),
                    m!("OMSetFrontAndBackStencilRef" => om_set_front_and_back_stencil_ref),
                    m!("SetDescriptorHeaps" => set_descriptor_heaps),
                    m!("SetPipelineState" => set_pipeline_state),
                    m!("SetComputeRootSignature" => set_compute_root_signature),
                    m!("SetGraphicsRootSignature" => set_graphics_root_signature),
                    m!("SetComputeRootDescriptorTable" => set_compute_root_descriptor_table),
                    m!("SetGraphicsRootDescriptorTable" => set_graphics_root_descriptor_table),
                    m!("SetComputeRoot32BitConstant" => set_compute_root_constant),
                    m!("SetGraphicsRoot32BitConstant" => set_graphics_root_constant),
                    m!("SetComputeRoot32BitConstants" => set_compute_root_constants),
                    m!("SetGraphicsRoot32BitConstants" => set_graphics_root_constants),
                    m!("SetComputeRootConstantBufferView" => set_compute_root_cbv),
                    m!("SetGraphicsRootConstantBufferView" => set_graphics_root_cbv),
                    m!("SetComputeRootShaderResourceView" => set_compute_root_srv),
                    m!("SetGraphicsRootShaderResourceView" => set_graphics_root_srv),
                    m!("SetComputeRootUnorderedAccessView" => set_compute_root_uav),
                    m!("SetGraphicsRootUnorderedAccessView" => set_graphics_root_uav),
                    m!("Dispatch" => dispatch),
                    m!("DrawInstanced" => draw_instanced),
                    m!("DrawIndexedInstanced" => draw_indexed_instanced),
                    m!("ExecuteIndirect" => execute_indirect),
                    m!("ClearUnorderedAccessViewUint" => clear_uav_uint),
                    m!("ClearUnorderedAccessViewFloat" => clear_uav_float),
                    m!("DiscardResource" => discard_resource),
                    m!("ResolveSubresource" => resolve_subresource),
                    m!("DispatchMesh" => dispatch_mesh),
                    m!("IASetVertexBuffers" => ia_set_vertex_buffers),
                    m!("IASetIndexBuffer" => ia_set_index_buffer),
                    m!("OMSetDepthBounds" => crate::bridge_entry!(om_set_depth_bounds)),
                    m!("SetSamplePositions" => set_sample_positions),
                    m!("BeginQuery" => begin_query),
                    m!("EndQuery" => end_query),
                    m!("ResolveQueryData" => resolve_query_data),
                    m!("SetPredication" => set_predication),
                    m!("SetMarker" => set_marker),
                    m!("BeginEvent" => begin_event),
                    m!("EndEvent" => end_event),
                    m!("BuildRaytracingAccelerationStructure" => build_raytracing_acceleration_structure),
                    m!("EmitRaytracingAccelerationStructurePostbuildInfo" => emit_raytracing_acceleration_structure_postbuild_info),
                    m!("CopyRaytracingAccelerationStructure" => copy_raytracing_acceleration_structure),
                    m!("SetPipelineState1" => set_pipeline_state1),
                    m!("DispatchRays" => dispatch_rays),
                ],
            ),
            iids: &[
                IID_ID3D12Object,
                IID_ID3D12DeviceChild,
                IID_ID3D12CommandList,
                IID_ID3D12GraphicsCommandList,
                IID_ID3D12GraphicsCommandList1,
                IID_ID3D12GraphicsCommandList2,
                IID_ID3D12GraphicsCommandList3,
                IID_ID3D12GraphicsCommandList4,
                IID_ID3D12GraphicsCommandList5,
                IID_ID3D12GraphicsCommandList6,
                IID_ID3D12GraphicsCommandList7,
                IID_ID3D12GraphicsCommandList8,
                IID_ID3D12GraphicsCommandList9,
                IID_ID3D12GraphicsCommandList10,
            ],
        })
    }
}

pub type PL = *mut Obj<CommandList>;

pub unsafe fn from_ptr<'a>(p: *mut c_void) -> Option<&'a CommandList> {
    Obj::<CommandList>::from_iface(p).map(|o| &(*o).inner)
}

unsafe fn new_list(ty: u32, alloc: Option<*mut c_void>, pso: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let Some(kind) = ListType::from_raw(ty) else { return failed!(E_INVALIDARG, "CreateCommandList: type {ty}") };
    if out.is_null() {
        return S_FALSE;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if kind == ListType::Bundle {
        return failed!(E_NOTIMPL, "CreateCommandList: bundles are not implemented");
    }
    let Some(l) = MtlList::new_for_queue(kind) else { return failed!(E_OUTOFMEMORY, "CreateCommandList({kind:?}): newCommandBuffer failed") };
    let o = Obj::new(CommandList {
        kind,
        health: current_health(),
        open: AtomicBool::new(false),
        has_native: AtomicBool::new(false),
        cubin_failed: AtomicBool::new(false),
        recording: Mutex::default(),
        state: Mutex::new(ListState { l, gfx: GfxState::default(), error: None, close_hr: S_OK }),
        pending: Mutex::default(),
    });
    if let Some(a) = alloc {
        let hr = begin_list(o, a, pso);
        if hr != S_OK {
            Obj::release(o);
            return hr;
        }
    }
    let hr = query_out_obj(o, riid, out);
    Obj::release(o);
    hr
}

/// `CreateCommandList(node, type, allocator, initial PSO)`: open.
pub unsafe fn create(ty: u32, alloc: *mut c_void, pso: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    new_list(ty, Some(alloc), pso, riid, out)
}

/// `CreateCommandList1(node, type, flags)`: closed.
pub unsafe fn create1(ty: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    new_list(ty, None, std::ptr::null_mut(), riid, out)
}

unsafe fn st<'a>(this: PL) -> std::sync::MutexGuard<'a, ListState> {
    Obj::get(this).state.lock().unwrap()
}

/// Queue `f` (the Metal side of a command) for the CS thread, or run it now
/// with `AW2_D3D_CS=0`.
#[inline]
unsafe fn rec<F: FnOnce(&mut ListState) + 'static>(this: PL, f: F) {
    let list = Obj::get(this);
    if !list.open.load(Ordering::Relaxed) {
        let mut r = list.recording.lock().unwrap();
        if r.failed == S_OK {
            r.failed = failed!(E_FAIL, "command recorded outside Begin/Close");
        }
        return;
    }
    enqueue(this, f);
}

#[inline]
unsafe fn enqueue<F: FnOnce(&mut ListState) + 'static>(this: PL, f: F) {
    if !cs::enabled() {
        f(&mut st(this));
        return;
    }
    let mut p = Obj::get(this).pending.lock().unwrap();
    p.push(f);
    if p.len() >= cs::BATCH {
        send(this, &mut p);
    }
}

fn buf_pool() -> &'static Mutex<Vec<cs::CmdBuf<ListState>>> {
    static P: OnceLock<Mutex<Vec<cs::CmdBuf<ListState>>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// Hand the recorded commands to the CS thread (the list stays alive until
/// they have been replayed).
unsafe fn send(this: PL, p: &mut cs::CmdBuf<ListState>) -> u64 {
    debug_assert!(!p.is_empty());
    let fresh = buf_pool().lock().unwrap().pop().unwrap_or_default();
    let mut batch = std::mem::replace(p, fresh);
    Obj::add_ref(this);
    let lp = cs::SendPtr(this as *const Obj<CommandList>);
    cs::push_job(move || {
        let this = lp.get() as PL;
        batch.run(&mut st(this));
        buf_pool().lock().unwrap().push(batch);
        Obj::release(this);
    }, false)
}

/// A pipeline state to bind (resolved at call time).
enum PsoCmd {
    Compute(Arc<d3d12_metal::metal::pipeline::ComputePipeline>),
    Graphics(Arc<d3d12_metal::metal::pipeline::GraphicsPipeline>),
    Mesh(Arc<d3d12_metal::mesh::MeshPipeline>),
}

impl PsoCmd {
    // Inspect actual compiled stages. A selected or cache-only process can
    // mix producers, and a later PSO switch must not hide earlier failures.
    fn native(&self) -> bool {
        match self {
            Self::Compute(p) => p.shader.producer.is_native(),
            Self::Graphics(p) => p.vs.producer.is_native()
                || p.ps.as_ref().is_some_and(|s| s.producer.is_native())
                || p.gs_emu.as_ref().is_some_and(|g| g.gs.producer.is_native())
                || p.tess_emu.as_ref().is_some_and(|t| t.hs.producer.is_native()
                    || t.ds.producer.is_native()
                    || t.gs.as_ref().is_some_and(|s| s.producer.is_native())),
            Self::Mesh(p) => p.mesh.producer.is_native()
                || p.amplification.as_ref().is_some_and(|s| s.producer.is_native())
                || p.pixel.as_ref().is_some_and(|s| s.producer.is_native()),
        }
    }
}

unsafe fn invalid(this: PL, detail: impl Into<String>) {
    let detail = detail.into();
    rec(this, move |s| s.error(E_INVALIDARG, format_args!("{detail}")));
}

unsafe fn pso_cmd(pso: *mut c_void) -> Option<PsoCmd> {
    if pso.is_null() {
        return None;
    }
    let Some(p) = super::pso::pso_from_ptr(pso) else {
        log::error!(target: "d3d", "SetPipelineState: foreign PSO {pso:?}");
        return None;
    };
    Some(match &p.kind {
        super::pso::PipelineKind::Compute(c) => PsoCmd::Compute(c.clone()),
        super::pso::PipelineKind::Graphics(g) => PsoCmd::Graphics(g.clone()),
        super::pso::PipelineKind::Mesh(m) => PsoCmd::Mesh(m.clone()),
    })
}

/// Apply a PSO to the list (`SetPipelineState`, initial PSO of
/// `Reset`/`CreateCommandList`).
fn apply_pso(s: &mut ListState, p: Option<PsoCmd>) {
    match p {
        None => {}
        Some(PsoCmd::Compute(c)) => s.l.set_compute_pipeline(c),
        Some(PsoCmd::Graphics(g)) => s.l.set_graphics_pipeline(g),
        Some(PsoCmd::Mesh(m)) => s.l.set_mesh_pipeline(m),
    }
}

type Res = d3d12_metal::metal::resource::Resource;

// A copy or clear can be the only placement use in a list. Finish
// admission before Execute returns, so an immediately following Release
// cannot retire an operand while the command stream is still checking it.
unsafe fn note_placement(this: PL, r: &Res) {
    if r.placed_in.is_some() && AliasingBarrier::admission_enabled() {
        Obj::get(this).mark_native();
    }
}

unsafe fn note_clear(this: PL, view: &d3d12_metal::metal::cmdlist::TargetView) {
    if AliasingBarrier::admission_enabled() {
        // As for clear_rtv/clear_dsv, the non-null TargetView contains the
        // live resource supplied when the guest made this descriptor. Use
        // it only during recording. Submission checks a weak registration.
        note_placement(this, &*(view.resource as *const Res));
    }
}

/// The Metal resource behind an `ID3D12Resource*` (lifetime: D3D12 rules).
unsafe fn res_ptr(this: PL, p: *mut c_void) -> Option<cs::SendPtr<Res>> {
    let r = &resource::from_ptr(p)?.r;
    note_placement(this, r);
    Some(cs::SendPtr(Arc::as_ptr(r)))
}

/// Owned clone for a utility pass that can outlive its guest interface.
unsafe fn res_arc(this: PL, p: *mut c_void) -> Option<Arc<Res>> {
    let r = &resource::from_ptr(p)?.r;
    note_placement(this, r);
    Some(r.clone())
}

unsafe extern "win64" fn set_name_list(this: PL, name: *const u16) -> HRESULT {
    let label = read_wstr(name);
    // Object metadata is legal even on a closed list. Preserve CS ordering
    // so the next begin sees the label.
    enqueue(this, move |s| s.l.label = label);
    set_name::<CommandList>(this, name)
}

unsafe extern "win64" fn get_type(this: PL) -> u32 {
    Obj::get(this).kind as u32
}

unsafe extern "win64" fn close(this: PL) -> HRESULT {
    tr!(Call::Close { list: this as u64 });
    let list = Obj::get(this);
    let native = {
        let mut r = list.recording.lock().unwrap();
        if r.failed != S_OK { return r.failed; }
        if !list.open.swap(false, Ordering::Relaxed) {
            r.failed = failed!(E_FAIL, "Close: command list is not open");
            return r.failed;
        }
        r.native |= list.has_native.load(Ordering::Relaxed);
        r.native
    };
    let sync_native = native && !d3d12_metal::metal::compat_async_replay();
    if cs::enabled() {
        let target = {
            let mut pending = list.pending.lock().unwrap();
            pending.push(move |s| s.finish(native));
            send(this, &mut pending)
        };
        if sync_native {
            cs::wait_for_replay(target);
        }
    } else {
        st(this).finish(native);
    }
    let mut r = list.recording.lock().unwrap();
    r.allocator.as_mut().unwrap().close();
    if sync_native || !cs::enabled() {
        r.failed = st(this).close_hr;
    }
    if r.failed == S_OK && list.health.removed() {
        r.failed = DXGI_ERROR_DEVICE_REMOVED;
    }
    r.failed
}

unsafe extern "win64" fn reset(this: PL, alloc: *mut c_void, pso: *mut c_void) -> HRESULT {
    tr!(Call::Reset { list: this as u64, allocator: alloc as u64, pso: pso as u64 });
    begin_list(this, alloc, pso)
}

unsafe fn begin_list(this: PL, alloc: *mut c_void, pso: *mut c_void) -> HRESULT {
    let list = Obj::get(this);
    let mut r = list.recording.lock().unwrap();
    // Microsoft specifies that Reset repeats a failed Close forever.
    if r.failed != S_OK { return r.failed; }
    if list.health.removed() { return DXGI_ERROR_DEVICE_REMOVED; }
    if r.allocator.as_ref().is_some_and(|a| a.open) {
        return failed!(E_FAIL, "Reset: command list is still open");
    }
    let Some(a) = queue::allocator_from_ptr(alloc) else { return failed!(E_INVALIDARG, "foreign command allocator {alloc:?}") };
    if !Arc::ptr_eq(&list.health, &a.health) {
        return failed!(E_INVALIDARG, "command allocator belongs to another device");
    }
    let p = pso_cmd(pso);
    if !pso.is_null() && p.is_none() { return E_INVALIDARG; }
    r.allocator = match a.begin(list.kind) {
        Ok(usage) => Some(usage),
        Err(hr) => return hr,
    };
    let is_native = p.as_ref().is_some_and(PsoCmd::native);
    r.native = is_native;
    list.has_native.store(is_native, Ordering::Relaxed);
    list.cubin_failed.store(false, Ordering::Release);
    r.submitted = false;
    list.open.store(true, Ordering::Relaxed);
    drop(r);
    // Ordered after any pending allocator Reset on the CS thread.
    let a = a.a.clone();
    rec(this, move |s| {
        s.error = None;
        s.close_hr = S_OK;
        s.gfx.heaps.clear();
        if let Err(e) = s.l.begin(&a) {
            s.error(E_FAIL, format_args!("begin command list: {e}"));
            return;
        }
        apply_pso(s, p);
    });
    S_OK
}

unsafe extern "win64" fn clear_state(this: PL, pso: *mut c_void) {
    tr!(Call::ClearState { list: this as u64, pso: pso as u64 });
    let p = pso_cmd(pso);
    if p.as_ref().is_some_and(PsoCmd::native) {
        Obj::get(this).mark_native();
    } else if !pso.is_null() && p.is_none() {
        invalid(this, "ClearState: foreign pipeline");
    }
    rec(this, move |s| {
        s.gfx.heaps.clear();
        s.l.clear_state();
        apply_pso(s, p);
    });
}

unsafe extern "win64" fn resource_barrier(this: PL, n: u32, b: *const ResourceBarrier) {
    tr!(Call::ResourceBarrier { list: this as u64, barriers: tr::raw_n(b, n as usize) });
    if n == 0 || b.is_null() {
        return;
    }
    use d3d12_metal::metal::cmdlist::Barrier;
    let res_id = |p: u64| -> usize {
        if p == 0 {
            return 0;
        }
        match resource::from_ptr(p as *mut c_void) {
            Some(d) => {
                let r: &d3d12_metal::metal::resource::Resource = &d.r;
                r as *const _ as usize
            }
            None => 0,
        }
    };
    let endpoint = |p: u64| -> Result<Option<&Res>, &'static str> {
        if p == 0 {
            return Ok(None);
        }
        resource::from_ptr(p as *mut c_void)
            .map(|r| Some(r.r.as_ref()))
            .ok_or("ResourceBarrier: foreign alias endpoint")
    };
    let mut aliases = Vec::new();
    let mut parse = |rb: ResourceBarrier| -> Result<Barrier, &'static str> {
        Ok(match rb.Type {
            // u[1] = Subresource | StateBefore << 32; u[2] low half = StateAfter.
            // Flags bit 0 = D3D12_RESOURCE_BARRIER_FLAG_BEGIN_ONLY, bit 1 = END_ONLY.
            0 if rb.Flags & 1 != 0 => Barrier::SplitBegin(
                res_id(rb.u[0]),
                rb.u[1] as u32,
                (rb.u[1] >> 32) as u32,
                rb.u[2] as u32,
            ),
            0 if rb.Flags & 2 != 0 => Barrier::SplitEnd(
                res_id(rb.u[0]),
                rb.u[1] as u32,
                (rb.u[1] >> 32) as u32,
                rb.u[2] as u32,
            ),
            0 => Barrier::Transition(res_id(rb.u[0]), (rb.u[1] >> 32) as u32, rb.u[2] as u32),
            1 => {
                // A barrier-only list can reject a whole Execute call. Make
                // Close and Execute observe its errors on the command stream.
                if aliases.is_empty() && AliasingBarrier::admission_enabled() {
                    Obj::get(this).mark_native();
                }
                if rb.Flags != 0 {
                    return Err("ResourceBarrier: invalid alias flags");
                }
                aliases.push(AliasingBarrier::new(endpoint(rb.u[0])?, endpoint(rb.u[1])?));
                Barrier::Full
            }
            2 => Barrier::Uav(res_id(rb.u[0])),
            _ => return Err("ResourceBarrier: unknown barrier type"),
        })
    };
    let n = n as usize;
    if n <= 8 {
        let mut inline = [Barrier::Full; 8];
        for (i, dst) in inline[..n].iter_mut().enumerate() {
            *dst = match parse(std::ptr::read_unaligned(b.add(i))) {
                Ok(item) => item,
                Err(e) => return invalid(this, e),
            };
        }
        if n == 1 && aliases.is_empty() {
            let one = inline[0];
            rec(this, move |s| s.l.barrier_list(std::slice::from_ref(&one)));
        } else {
            rec(this, move |s| s.l.barrier_list_scoped(&inline[..n], aliases));
        }
    } else {
        let mut items = Vec::with_capacity(n);
        for i in 0..n {
            match parse(std::ptr::read_unaligned(b.add(i))) {
                Ok(item) => items.push(item),
                Err(e) => return invalid(this, e),
            }
        }
        rec(this, move |s| s.l.barrier_list_scoped(&items, aliases));
    }
    // Only inspect endpoints after normal parsing accepted the entire array.
    if dsv_trace::enabled() {
        let events = dsv_trace::barriers(this as usize, b, n);
        if !events.is_empty() {
            rec(this, move |_| dsv_trace::record(events));
        }
    }
}

unsafe extern "win64" fn clear_render_target_view(this: PL, rtv: usize, color: *const [f32; 4], n: u32, rects: *const Rect) {
    let c = if color.is_null() { [0.0; 4] } else { std::ptr::read_unaligned(color) };
    tr!(Call::ClearRenderTargetView { list: this as u64, rtv: rtv as u64, color: c, rects: tr::raw_n(rects, n as usize) });
    let mut v = read_target(rtv);
    if color.is_null() || (n != 0 && rects.is_null()) {
        v.invalidate_clear_proof();
    }
    if v.resource == 0 {
        invalid(this, format!("ClearRenderTargetView: null RTV {rtv:#x}"));
        return;
    }
    note_clear(this, &v);
    if n == 0 || rects.is_null() {
        rec(this, move |s| {
            if let Err(e) = s.l.clear_rtv(&v, c, &[]) {
                s.error(E_FAIL, format_args!("ClearRenderTargetView: {e}"));
            }
        });
    } else if n <= 4 {
        let mut inline = [Rect::default(); 4];
        let len = n as u8;
        for i in 0..n as usize {
            inline[i] = std::ptr::read_unaligned(rects.add(i));
        }
        rec(this, move |s| {
            if let Err(e) = s.l.clear_rtv(&v, c, &inline[..len as usize]) {
                s.error(E_FAIL, format_args!("ClearRenderTargetView: {e}"));
            }
        });
    } else {
        let mut rs = Vec::with_capacity(n as usize);
        for i in 0..n as usize {
            rs.push(std::ptr::read_unaligned(rects.add(i)));
        }
        rec(this, move |s| {
            if let Err(e) = s.l.clear_rtv(&v, c, &rs) {
                s.error(E_FAIL, format_args!("ClearRenderTargetView: {e}"));
            }
        });
    }
}

unsafe fn read_clear_dsv(
    dsv: usize,
    flags: u32,
    n: u32,
    rects: *const Rect,
) -> d3d12_metal::metal::cmdlist::TargetView {
    let mut v = read_target(dsv);
    // Keep the original descriptor intact. Masking unknown bits or reducing
    // a nonzero count to an empty slice cannot establish a whole clear.
    if flags & !3 != 0 || (n != 0 && rects.is_null()) {
        v.invalidate_depth_clear_proof();
    }
    v
}

unsafe extern "win64" fn clear_depth_stencil_view(this: PL, dsv: usize, flags: u32, depth: f32, stencil: u8, n: u32, rects: *const Rect) {
    tr!(Call::ClearDepthStencilView { list: this as u64, dsv: dsv as u64, flags, depth, stencil, rects: tr::raw_n(rects, n as usize) });
    let v = read_clear_dsv(dsv, flags, n, rects);
    if v.resource == 0 {
        invalid(this, format!("ClearDepthStencilView: null DSV {dsv:#x}"));
        return;
    }
    if dsv_trace::enabled() {
        let detail = format!("flags={flags:#x} depth={depth} stencil={stencil} rects={n} view={v:?}");
        let event = dsv_trace::clear(this as usize, dsv, detail);
        rec(this, move |_| dsv_trace::record(event));
    }
    note_clear(this, &v);
    let clear_depth = flags & 1 != 0;
    let clear_stencil = flags & 2 != 0;
    if n == 0 || rects.is_null() {
        rec(this, move |s| {
            if let Err(e) = s.l.clear_dsv(&v, clear_depth, depth, clear_stencil, stencil, &[]) {
                s.error(E_FAIL, format_args!("ClearDepthStencilView: {e}"));
            }
        });
    } else if n <= 4 {
        let mut inline = [Rect::default(); 4];
        let len = n as u8;
        for i in 0..n as usize {
            inline[i] = std::ptr::read_unaligned(rects.add(i));
        }
        rec(this, move |s| {
            if let Err(e) = s.l.clear_dsv(&v, clear_depth, depth, clear_stencil, stencil, &inline[..len as usize]) {
                s.error(E_FAIL, format_args!("ClearDepthStencilView: {e}"));
            }
        });
    } else {
        let mut rs = Vec::with_capacity(n as usize);
        for i in 0..n as usize {
            rs.push(std::ptr::read_unaligned(rects.add(i)));
        }
        rec(this, move |s| {
            if let Err(e) = s.l.clear_dsv(&v, clear_depth, depth, clear_stencil, stencil, &rs) {
                s.error(E_FAIL, format_args!("ClearDepthStencilView: {e}"));
            }
        });
    }
}

// ClearDepthStencilView takes `depth: f32` in Win64 slot 4 (xmm3) between
// integer slots. On aarch64 a plain signature read depth from xmm0, and read
// stencil/NumRects/pRects one slot early, so pRects became
// `NumRects | stack_junk << 32` (e.g. 0x7d00000000) and `clear_dsv` faulted.
// The bridge entry reads every slot positionally (see `crate::bridge`).
crate::win64_bridge!(fn clear_depth_stencil_view(PL, usize, u32, f32, u8, u32, *const Rect) -> ());

/// Descriptors are read at call time (D3D12 semantics).
unsafe extern "win64" fn om_set_render_targets(this: PL, n: u32, rtvs: *const usize, single_range: BOOL, dsv: *const usize) {
    let n = if rtvs.is_null() { 0 } else { n as usize };
    let base_rtv = if n > 0 && single_range != 0 { std::ptr::read_unaligned(rtvs) } else { 0 };
    let read_i = |i: usize| -> TargetView {
        let h = if single_range != 0 {
            base_rtv + i * d3d12_metal::metal::descriptor::TARGET_DESCRIPTOR_SIZE as usize
        } else {
            std::ptr::read_unaligned(rtvs.add(i))
        };
        read_target(h)
    };
    let dsv_h = if dsv.is_null() { 0 } else { std::ptr::read_unaligned(dsv) };
    let d = if dsv.is_null() { None } else { Some(read_target(dsv_h)) };
    tr!(
        let hs: Vec<u64> = (0..n)
            .map(|i| {
                if single_range != 0 {
                    (base_rtv + i * d3d12_metal::metal::descriptor::TARGET_DESCRIPTOR_SIZE as usize) as u64
                } else {
                    std::ptr::read_unaligned(rtvs.add(i)) as u64
                }
            })
            .collect();
        Call::OMSetRenderTargets { list: this as u64, rtvs: U64s::from_slice(&hs), dsv: dsv_h as u64 }
    );
    let origin = if dsv_trace::enabled() {
        // Both the CPU descriptor and its heap may disappear before replay.
        Some(dsv_trace::binding(this as usize, dsv_h, d.map_or(0, |v| v.resource)))
    } else {
        None
    };
    macro_rules! dispatch_rtvs {
        ($make_vec:expr) => {
            if let Some(origin) = origin {
                rec(this, move |s| {
                    s.l.set_render_targets($make_vec, d);
                    s.l.set_depth_origin(origin);
                });
            } else {
                rec(this, move |s| s.l.set_render_targets($make_vec, d));
            }
        };
    }
    if n == 0 {
        dispatch_rtvs!(Vec::new());
    } else if n <= 2 {
        let mut inline = [TargetView::NULL; 2];
        for (i, slot) in inline[..n].iter_mut().enumerate() {
            *slot = read_i(i);
        }
        let len = n as u8;
        dispatch_rtvs!(inline[..len as usize].to_vec());
    } else if n <= 8 {
        let mut inline = [TargetView::NULL; 8];
        for (i, slot) in inline[..n].iter_mut().enumerate() {
            *slot = read_i(i);
        }
        let len = n as u8;
        dispatch_rtvs!(inline[..len as usize].to_vec());
    } else {
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            v.push(read_i(i));
        }
        dispatch_rtvs!(v);
    }
}

unsafe extern "win64" fn copy_buffer_region(this: PL, dst: *mut c_void, dst_off: u64, src: *mut c_void, src_off: u64, bytes: u64) {
    tr!(Call::CopyBufferRegion { list: this as u64, dst: dst as u64, dst_offset: dst_off, src: src as u64, src_offset: src_off, size: bytes });
    let (Some(d), Some(s)) = (res_ptr(this, dst), res_ptr(this, src)) else {
        invalid(this, format!("CopyBufferRegion: foreign resource ({dst:?}, {src:?})"));
        return;
    };
    rec(this, move |l| {
        if let Err(e) = l.l.copy_buffer(&*d.0, dst_off, &*s.0, src_off, bytes) {
            l.error(E_FAIL, format_args!("CopyBufferRegion: {e}"));
        }
    });
}

unsafe extern "win64" fn rs_set_viewports(this: PL, n: u32, v: *const Viewport) {
    tr!(Call::RSSetViewports { list: this as u64, viewports: tr::raw_n(v, n as usize) });
    if n == 0 || v.is_null() {
        rec(this, |s| s.l.set_viewports_d3d(&[]));
        return;
    }
    let n = n as usize;
    if n <= 2 {
        let mut inline = [Viewport::default(); 2];
        for i in 0..n {
            inline[i] = std::ptr::read_unaligned(v.add(i));
        }
        let len = n as u8;
        rec(this, move |s| s.l.set_viewports_d3d(&inline[..len as usize]));
    } else {
        let mut vs = Vec::with_capacity(n);
        for i in 0..n {
            vs.push(std::ptr::read_unaligned(v.add(i)));
        }
        rec(this, move |s| s.l.set_viewports_d3d(&vs));
    }
}

unsafe extern "win64" fn rs_set_scissor_rects(this: PL, n: u32, r: *const Rect) {
    tr!(Call::RSSetScissorRects { list: this as u64, rects: tr::raw_n(r, n as usize) });
    if n == 0 || r.is_null() {
        rec(this, |s| s.l.set_scissors(Vec::new()));
        return;
    }
    let n = n as usize;
    if n <= 4 {
        let mut inline = [Rect::default(); 4];
        for i in 0..n {
            inline[i] = std::ptr::read_unaligned(r.add(i));
        }
        let len = n as u8;
        rec(this, move |s| s.l.set_scissors(inline[..len as usize].to_vec()));
    } else if n <= 16 {
        let mut inline = [Rect::default(); 16];
        for i in 0..n {
            inline[i] = std::ptr::read_unaligned(r.add(i));
        }
        let len = n as u8;
        rec(this, move |s| s.l.set_scissors(inline[..len as usize].to_vec()));
    } else {
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(std::ptr::read_unaligned(r.add(i)));
        }
        rec(this, move |s| s.l.set_scissors(out));
    }
}

unsafe extern "win64" fn ia_set_primitive_topology(this: PL, t: u32) {
    tr!(Call::IASetPrimitiveTopology { list: this as u64, topology: t });
    rec(this, move |s| s.l.gfx.topology = t);
}

unsafe extern "win64" fn om_set_blend_factor(this: PL, f: *const [f32; 4]) {
    let f = if f.is_null() { [1.0; 4] } else { std::ptr::read_unaligned(f) };
    tr!(Call::OMSetBlendFactor { list: this as u64, factor: f });
    rec(this, move |s| s.l.set_blend_factor(f));
}

unsafe extern "win64" fn om_set_stencil_ref(this: PL, r: u32) {
    tr!(Call::OMSetStencilRef { list: this as u64, stencil_ref: r });
    rec(this, move |s| s.l.set_stencil_ref(r));
}

unsafe extern "win64" fn om_set_front_and_back_stencil_ref(this: PL, front: u32, back: u32) {
    tr!(Call::OMSetFrontAndBackStencilRef { list: this as u64, front, back });
    rec(this, move |s| s.l.set_front_and_back_stencil_ref(front, back));
}

unsafe extern "win64" fn set_predication(this: PL, buffer: *mut c_void, aligned_offset: u64, op: u32) {
    tr!(Call::SetPredication { list: this as u64, buffer: buffer as u64, aligned_offset, operation: op });
    if buffer.is_null() {
        rec(this, |s| s.l.set_predication(None));
        return;
    }
    let Some(r) = resource::from_ptr(buffer) else {
        invalid(this, format!("SetPredication: foreign resource {buffer:?}"));
        return;
    };
    note_placement(this, &r.r);
    let Some(binding) = IndirectBuffer::new(&r.r, aligned_offset) else {
        invalid(this, "SetPredication: invalid predicate buffer");
        return;
    };
    rec(this, move |s| {
        if let Err(e) = s.l.set_predication_buffer(binding, op) {
            s.error(E_INVALIDARG, format_args!("SetPredication: {e}"));
        }
    });
}

unsafe extern "win64" fn set_descriptor_heaps(this: PL, n: u32, heaps: *const *mut c_void) {
    if heaps.is_null() && n != 0 {
        invalid(this, "SetDescriptorHeaps: null heap array");
    }
    let n = if heaps.is_null() { 0 } else { n as usize };
    let resolve = |hs: &[usize]| {
        let mut addr = [0u64; 2];
        for &h in hs {
            match super::descheap::from_ptr(h as *mut c_void) {
                Some(d) if d.h.shader_visible && (d.h.kind as usize) < 2 => {
                    let slot = &mut addr[d.h.kind as usize];
                    if *slot != 0 {
                        invalid(this, format!("SetDescriptorHeaps: duplicate heap type {}", d.h.kind));
                    }
                    *slot = d.h.gpu_base;
                }
                Some(d) => invalid(this, format!("SetDescriptorHeaps: heap {h:#x} (type {}, visible {}) is not a shader-visible CBV/SRV/UAV or sampler heap", d.h.kind, d.h.shader_visible)),
                None => invalid(this, format!("SetDescriptorHeaps: foreign heap {h:#x}")),
            }
        }
        DescriptorBindings::capture(addr[0], addr[1])
    };
    if n <= 2 {
        let mut inline = [0usize; 2];
        for i in 0..n {
            inline[i] = std::ptr::read_unaligned(heaps.add(i)) as usize;
        }
        tr!(
            let ids = [inline[0] as u64, inline[1] as u64];
            Call::SetDescriptorHeaps { list: this as u64, heaps: U64s::from_slice(&ids[..n]) }
        );
        let bindings = resolve(&inline[..n]);
        let len = n as u8;
        rec(this, move |s| {
            s.l.set_bound_descriptor_heaps(bindings);
            s.gfx.heaps.clear();
            s.gfx.heaps.extend_from_slice(&inline[..len as usize]);
        });
    } else {
        let mut hs = Vec::with_capacity(n);
        for i in 0..n {
            hs.push(std::ptr::read_unaligned(heaps.add(i)) as usize);
        }
        tr!(
            let ids: Vec<u64> = hs.iter().map(|&h| h as u64).collect();
            Call::SetDescriptorHeaps { list: this as u64, heaps: U64s::from_slice(&ids) }
        );
        let bindings = resolve(&hs);
        rec(this, move |s| {
            s.l.set_bound_descriptor_heaps(bindings);
            s.gfx.heaps = hs;
        });
    }
}


unsafe extern "win64" fn set_pipeline_state(this: PL, pso: *mut c_void) {
    tr!(Call::SetPipelineState { list: this as u64, pso: pso as u64 });
    let p = pso_cmd(pso);
    if p.as_ref().is_some_and(PsoCmd::native) {
        Obj::get(this).mark_native();
    } else if p.is_none() {
        invalid(this, "SetPipelineState: missing or foreign pipeline");
    }
    rec(this, move |s| apply_pso(s, p));
}

fn set_root(
    s: &mut ListState,
    what: &str,
    compute: bool,
    apply: impl FnOnce(&mut d3d12_metal::metal::binding::RootState) -> Result<(), String>,
) {
    let root = if compute { &mut s.l.compute_root } else { &mut s.l.gfx_root };
    if let Err(e) = apply(root) {
        s.error(E_INVALIDARG, format_args!("Set{}{what}: {e}", if compute { "ComputeRoot" } else { "GraphicsRoot" }));
    }
}

unsafe fn set_root_signature(this: PL, rs: *mut c_void, compute: bool) {
    tr!(if compute { Call::SetComputeRootSignature { list: this as u64, root_signature: rs as u64 } } else { Call::SetGraphicsRootSignature { list: this as u64, root_signature: rs as u64 } });
    if rs.is_null() {
        // Both D3D setters accept NULL. Invalidate cached bindings as well
        // as the root image so a subsequent draw cannot reuse stale state.
        rec(this, move |s| {
            let root = if compute { &mut s.l.compute_root } else { &mut s.l.gfx_root };
            let next = root.bind_gen.wrapping_add(1);
            *root = Default::default();
            root.bind_gen = next;
        });
        return;
    }
    let Some(r) = super::pso::root_signature_from_ptr(rs) else {
        invalid(this, format!("Set{}RootSignature: foreign root signature {rs:?}", if compute { "Compute" } else { "Graphics" }));
        return;
    };
    let rs = r.rs.clone();
    rec(this, move |s| set_root(s, "Signature", compute, |root| root.set_root_signature(rs)));
}

unsafe extern "win64" fn set_compute_root_signature(this: PL, rs: *mut c_void) {
    set_root_signature(this, rs, true);
}
unsafe extern "win64" fn set_graphics_root_signature(this: PL, rs: *mut c_void) {
    set_root_signature(this, rs, false);
}

unsafe fn set_table(this: PL, i: u32, h: u64, compute: bool) {
    tr!(Call::SetRootDescriptorTable { list: this as u64, compute, param: i, gpu_handle: h });
    rec(this, move |s| set_root(s, "DescriptorTable", compute, |root| root.set_table(i, h)));
}
unsafe extern "win64" fn set_compute_root_descriptor_table(this: PL, i: u32, h: u64) {
    set_table(this, i, h, true);
}
unsafe extern "win64" fn set_graphics_root_descriptor_table(this: PL, i: u32, h: u64) {
    set_table(this, i, h, false);
}

unsafe fn set_constants_slice(this: PL, i: u32, values: &[u32], dest: u32, compute: bool) {
    // Up to 64 root DWORDs (D3D12 limit) are captured inline, sized to the
    // common small counts so 1..4 DWORD calls don't copy 256 bytes into CmdBuf.
    let n = values.len().min(64);
    match n {
        0 => rec(this, move |s| {
            set_root(s, "32BitConstants", compute, |root| root.set_constants(i, dest, &[]));
        }),
        1 => {
            let v0 = values[0];
            rec(this, move |s| {
                set_root(s, "32BitConstants", compute, |root| root.set_constants(i, dest, std::slice::from_ref(&v0)));
            });
        }
        2..=4 => {
            let mut buf = [0u32; 4];
            buf[..n].copy_from_slice(&values[..n]);
            let len = n as u8;
            rec(this, move |s| {
                set_root(s, "32BitConstants", compute, |root| root.set_constants(i, dest, &buf[..len as usize]));
            });
        }
        5..=16 => {
            let mut buf = [0u32; 16];
            buf[..n].copy_from_slice(&values[..n]);
            let len = n as u8;
            rec(this, move |s| {
                set_root(s, "32BitConstants", compute, |root| root.set_constants(i, dest, &buf[..len as usize]));
            });
        }
        _ => {
            let mut buf = [0u32; 64];
            buf[..n].copy_from_slice(&values[..n]);
            let len = n as u8;
            rec(this, move |s| {
                set_root(s, "32BitConstants", compute, |root| root.set_constants(i, dest, &buf[..len as usize]));
            });
        }
    }
}
unsafe fn set_constants_ptr(this: PL, i: u32, n: u32, data: *const u32, dest: u32, compute: bool) {
    if n == 0 || data.is_null() {
        if n != 0 { invalid(this, "SetRoot32BitConstants: null data"); }
        tr!(Call::SetRoot32BitConstants { list: this as u64, compute, param: i, dest_offset: dest, values: U32s::from_slice(&[]) });
        set_constants_slice(this, i, &[], dest, compute);
        return;
    }
    let total = n as usize;
    if total <= 4 {
        let mut buf = [0u32; 4];
        for k in 0..total {
            buf[k] = std::ptr::read_unaligned(data.add(k));
        }
        tr!(Call::SetRoot32BitConstants { list: this as u64, compute, param: i, dest_offset: dest, values: U32s::from_slice(&buf[..total]) });
        set_constants_slice(this, i, &buf[..total], dest, compute);
    } else if total <= 16 {
        let mut buf = [0u32; 16];
        for k in 0..total {
            buf[k] = std::ptr::read_unaligned(data.add(k));
        }
        tr!(Call::SetRoot32BitConstants { list: this as u64, compute, param: i, dest_offset: dest, values: U32s::from_slice(&buf[..total]) });
        set_constants_slice(this, i, &buf[..total], dest, compute);
    } else {
        let clamped = total.min(64);
        let mut buf = [0u32; 64];
        for k in 0..clamped {
            buf[k] = std::ptr::read_unaligned(data.add(k));
        }
        tr!(
            let extra: Vec<u32> = if total > 64 {
                (0..total).map(|k| std::ptr::read_unaligned(data.add(k))).collect()
            } else {
                Vec::new()
            };
            let slice: &[u32] = if total <= 64 { &buf[..total] } else { &extra };
            Call::SetRoot32BitConstants { list: this as u64, compute, param: i, dest_offset: dest, values: U32s::from_slice(slice) }
        );
        if total > 64 {
            invalid(this, format!("SetRoot32BitConstants: {total} values (max 64)"));
        }
        set_constants_slice(this, i, &buf[..clamped], dest, compute);
    }
}
unsafe extern "win64" fn set_compute_root_constant(this: PL, i: u32, v: u32, dest: u32) {
    tr!(Call::SetRoot32BitConstants { list: this as u64, compute: true, param: i, dest_offset: dest, values: U32s::from_slice(std::slice::from_ref(&v)) });
    set_constants_slice(this, i, std::slice::from_ref(&v), dest, true);
}
unsafe extern "win64" fn set_graphics_root_constant(this: PL, i: u32, v: u32, dest: u32) {
    tr!(Call::SetRoot32BitConstants { list: this as u64, compute: false, param: i, dest_offset: dest, values: U32s::from_slice(std::slice::from_ref(&v)) });
    set_constants_slice(this, i, std::slice::from_ref(&v), dest, false);
}
unsafe extern "win64" fn set_compute_root_constants(this: PL, i: u32, n: u32, data: *const u32, dest: u32) {
    set_constants_ptr(this, i, n, data, dest, true);
}
unsafe extern "win64" fn set_graphics_root_constants(this: PL, i: u32, n: u32, data: *const u32, dest: u32) {
    set_constants_ptr(this, i, n, data, dest, false);
}

/// `kind`: 0 = CBV, 1 = SRV, 2 = UAV.
unsafe fn set_root_descriptor(this: PL, i: u32, va: u64, compute: bool, kind: u8) {
    tr!(Call::SetRootView { list: this as u64, compute, param: i, kind, gpu_va: va });
    use dxil_metal::{RootDescriptorKind as Kind, RootParameterKind};
    let (what, expected) = match kind {
        0 => ("ConstantBufferView", Kind::Cbv),
        1 => ("ShaderResourceView", Kind::Srv),
        _ => ("UnorderedAccessView", Kind::Uav),
    };
    rec(this, move |s| set_root(s, what, compute, |root| {
        // The Metal setter accepts any root VA. Preserve its legacy binding
        // but retain an incompatible D3D setter as a recording error.
        root.set_descriptor(i, va)?;
        let param = root.rs.as_ref().and_then(|rs| rs.desc().parameters.get(i as usize));
        let Some(RootParameterKind::Descriptor(actual, _)) = param.map(|p| &p.kind) else {
            return Err(format!("missing root descriptor {i}"));
        };
        if *actual != expected {
            return Err(format!("root parameter {i} is {actual:?}, setter expects {expected:?}"));
        }
        Ok(())
    }));
}
unsafe extern "win64" fn set_compute_root_cbv(this: PL, i: u32, va: u64) {
    set_root_descriptor(this, i, va, true, 0);
}
unsafe extern "win64" fn set_graphics_root_cbv(this: PL, i: u32, va: u64) {
    set_root_descriptor(this, i, va, false, 0);
}
unsafe extern "win64" fn set_compute_root_srv(this: PL, i: u32, va: u64) {
    set_root_descriptor(this, i, va, true, 1);
}
unsafe extern "win64" fn set_graphics_root_srv(this: PL, i: u32, va: u64) {
    set_root_descriptor(this, i, va, false, 1);
}
unsafe extern "win64" fn set_compute_root_uav(this: PL, i: u32, va: u64) {
    set_root_descriptor(this, i, va, true, 2);
}
unsafe extern "win64" fn set_graphics_root_uav(this: PL, i: u32, va: u64) {
    set_root_descriptor(this, i, va, false, 2);
}

unsafe extern "win64" fn dispatch(this: PL, x: u32, y: u32, z: u32) {
    tr!(Call::Dispatch { list: this as u64, x, y, z });
    rec(this, move |s| {
        if let Err(e) = s.l.dispatch(x, y, z) {
            s.error(E_FAIL, format_args!("Dispatch({x}, {y}, {z}): {e}"));
        }
    });
}

/// PIX markers: `meta` 0 = WINPIX_EVENT_UNICODE_VERSION (UTF-16),
/// 1 = ANSI, 2 = PIX encoded (opaque).
pub unsafe fn marker_text(meta: u32, data: *const c_void, size: u32) -> String {
    if data.is_null() || size == 0 {
        return String::new();
    }
    match meta {
        0 => {
            let w = std::slice::from_raw_parts(data as *const u16, size as usize / 2);
            String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
        }
        1 => {
            let b = std::slice::from_raw_parts(data as *const u8, size as usize);
            String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]).into_owned()
        }
        _ => format!("<pix {size} bytes>"),
    }
}

unsafe extern "win64" fn set_marker(this: PL, meta: u32, data: *const c_void, size: u32) {
    tr!(Call::Marker { list: this as u64, kind: 2, text: &marker_text(meta, data, size) });
}
unsafe extern "win64" fn begin_event(this: PL, meta: u32, data: *const c_void, size: u32) {
    tr!(Call::Marker { list: this as u64, kind: 0, text: &marker_text(meta, data, size) });
}
unsafe extern "win64" fn end_event(this: PL) {
    tr!(Call::Marker { list: this as u64, kind: 1, text: "" });
}

/// `D3D12_TEXTURE_COPY_LOCATION` (48 bytes).
#[repr(C)]
pub struct CopyLocation {
    pub resource: *mut c_void,
    pub ty: u32,
    pub _pad: u32,
    /// PlacedFootprint (32 bytes) or SubresourceIndex (first u32).
    pub u: d3d12_metal::layout::PlacedFootprint,
}

fn copy_loc<'a>(r: &'a Res, l: &CopyLocation) -> Result<d3d12_metal::metal::cmdlist::CopyLoc<'a>, String> {
    use d3d12_metal::metal::cmdlist::CopyLoc;
    Ok(match l.ty {
        0 => CopyLoc::Subresource(r, l.u.offset as u32),
        1 => CopyLoc::Footprint(r, l.u),
        t => return Err(format!("copy location type {t}")),
    })
}

unsafe extern "win64" fn copy_texture_region(this: PL, dst: *const CopyLocation, x: u32, y: u32, z: u32, src: *const CopyLocation, bx: *const d3d12_metal::metal::cmdlist::CopyBox) {
    tr!(Call::CopyTextureRegion { list: this as u64, dst: tr::raw(dst), dst_x: x, dst_y: y, dst_z: z, src: tr::raw(src), src_box: tr::opt(bx) });
    let (dl, sl) = (std::ptr::read_unaligned(dst), std::ptr::read_unaligned(src));
    let (Some(dr), Some(sr)) = (res_ptr(this, dl.resource), res_ptr(this, sl.resource)) else {
        invalid(this, "CopyTextureRegion: foreign resource");
        return;
    };
    let b = if bx.is_null() { None } else { Some(std::ptr::read_unaligned(bx)) };
    rec(this, move |l| {
        let r = (|| -> Result<(), String> {
            let d = copy_loc(&*dr.0, &dl)?;
            let s = copy_loc(&*sr.0, &sl)?;
            l.l.copy_texture_region(d, [x, y, z], s, b)
        })();
        if let Err(e) = r {
            l.error(E_FAIL, format_args!("CopyTextureRegion: {e}"));
        }
    });
}

unsafe extern "win64" fn copy_resource(this: PL, dst: *mut c_void, src: *mut c_void) {
    tr!(Call::CopyResource { list: this as u64, dst: dst as u64, src: src as u64 });
    let (Some(d), Some(s)) = (res_ptr(this, dst), res_ptr(this, src)) else {
        invalid(this, format!("CopyResource: foreign resource ({dst:?}, {src:?})"));
        return;
    };
    rec(this, move |l| {
        if let Err(e) = l.l.copy_resource(&*d.0, &*s.0) {
            l.error(E_FAIL, format_args!("CopyResource: {e}"));
        }
    });
}

pub fn temporal_upscale_enabled() -> bool {
    d3d12_metal::metal::metalfx::is_temporal_enabled()
}

/// Whether the MetalFX denoising temporal scaler (`MTL4FXTemporalDenoisedScaler`,
/// DLSS Ray Reconstruction equivalent) is enabled and supported.
pub fn denoised_upscale_enabled() -> bool {
    d3d12_metal::metal::metalfx::is_denoised_temporal_enabled()
}

/// Whether the MetalFX frame interpolator (`MTL4FXFrameInterpolator`, DLSS Frame
/// Generation equivalent) is enabled and supported.
pub fn frame_interpolate_enabled() -> bool {
    d3d12_metal::metal::metalfx::is_frame_interpolator_enabled()
}

/// True when the native Metal DLSS 4.5 (rrlite M/L) backend is enabled globally
/// or for the current scoped auto-DLSS call.
pub fn dlss45_enabled() -> bool {
    d3d12_metal::metal::dlss45::is_enabled()
}

/// Register an auto-discovered `nvngx_dlss.dll` path with the DLSS 4.5 backend.
pub fn dlss45_register_discovered_dll(path: std::path::PathBuf) {
    d3d12_metal::metal::dlss45::register_discovered_dll(path);
}

/// Probe and lazily initialize the native DLSS 4.5 engine for `path` (when it
/// contains 310.7+ rrlite preset M/L tables and `PORT_DLSS45` is not `0`).
pub fn dlss45_try_activate_for_dll(path: &std::path::Path) -> bool {
    d3d12_metal::metal::dlss45::try_activate_for_dll(path)
}

/// Run `f` with the native DLSS 4.5 engine enabled strictly for this thread.
pub fn dlss45_with_auto_enabled<R>(f: impl FnOnce() -> R) -> R {
    d3d12_metal::metal::dlss45::with_auto_enabled(f)
}

/// Evict all cached `MTL4FXTemporalScaler` history entries associated with `context_id`.
pub fn evict_temporal_scaler_context(context_id: u64) {
    d3d12_metal::metal::metalfx::evict_temporal_scaler_context(context_id);
}

pub struct TemporalUpscaleDesc {
    pub context_id: u64,
    pub output: *mut c_void,
    pub color: *mut c_void,
    pub depth: *mut c_void,
    pub motion: *mut c_void,
    pub exposure: *mut c_void,
    pub reactive_mask: *mut c_void,
    pub render_size: [u32; 2],
    pub upscale_size: [u32; 2],
    pub jitter_offset: [f32; 2],
    pub motion_vector_scale: [f32; 2],
    pub reset: bool,
    pub depth_reversed: bool,
    pub pre_exposure: f32,
    pub exposure_scale: f32,
    pub auto_exposure: bool,
    pub dynamic_resolution: bool,
    pub output_resolution_motion_vectors: bool,
    pub jittered_motion_vectors: bool,
    pub color_is_hdr: Option<bool>,
    pub render_preset: u32,
    pub color_origin: [u32; 2],
    pub depth_origin: [u32; 2],
    pub motion_origin: [u32; 2],
    pub reactive_origin: [u32; 2],
    pub output_origin: [u32; 2],
    pub camera_near: Option<f32>,
    pub camera_far: Option<f32>,
    pub camera_fov_deg: Option<f32>,
}

pub unsafe fn upscale_temporal(list: *mut c_void, desc: TemporalUpscaleDesc) -> bool {
    let Some(this) = Obj::<CommandList>::from_iface(list) else {
        log::error!(target: "d3d", "upscale_temporal: foreign command list {list:?}");
        return false;
    };
    let (Some(d), Some(c)) = (res_arc(this, desc.output), res_arc(this, desc.color)) else {
        log::error!(
            target: "d3d",
            "upscale_temporal: foreign resource (output={:?}, color={:?})",
            desc.output,
            desc.color
        );
        return false;
    };
    let (Some(depth), Some(motion)) = (res_arc(this, desc.depth), res_arc(this, desc.motion)) else {
        return upscale_resources_subrect(
            list,
            desc.output,
            desc.color,
            desc.render_size,
            desc.upscale_size,
            desc.color_origin,
            desc.output_origin,
        );
    };
    let exposure = if desc.exposure.is_null() { None } else { res_arc(this, desc.exposure) };
    let reactive = if desc.reactive_mask.is_null() { None } else { res_arc(this, desc.reactive_mask) };
    let context_id = desc.context_id;
    let render_size = desc.render_size;
    let upscale_size = desc.upscale_size;
    let jitter_offset = desc.jitter_offset;
    let motion_vector_scale = desc.motion_vector_scale;
    let reset = desc.reset;
    let depth_reversed = desc.depth_reversed;
    let pre_exposure = desc.pre_exposure;
    let exposure_scale = desc.exposure_scale;
    let auto_exposure = desc.auto_exposure;
    let dynamic_resolution = desc.dynamic_resolution;
    let output_resolution_motion_vectors = desc.output_resolution_motion_vectors;
    let jittered_motion_vectors = desc.jittered_motion_vectors;
    let color_is_hdr = desc.color_is_hdr;
    let render_preset = desc.render_preset;
    let color_origin = desc.color_origin;
    let depth_origin = desc.depth_origin;
    let motion_origin = desc.motion_origin;
    let reactive_origin = desc.reactive_origin;
    let output_origin = desc.output_origin;
    let camera_near = desc.camera_near;
    let camera_far = desc.camera_far;
    let camera_fov_deg = desc.camera_fov_deg;
    let auto_dlss45 = dlss45_enabled();
    rec(this, move |l| {
        let mut params = d3d12_metal::metal::metalfx::TemporalUpscaleParams::new(
            &d,
            &c,
            &depth,
            &motion,
            render_size,
            upscale_size,
        );
        params.context_id = context_id;
        params.exposure = exposure.as_deref();
        params.reactive_mask = reactive.as_deref();
        params.jitter_offset = jitter_offset;
        params.motion_vector_scale = motion_vector_scale;
        params.reset = reset;
        params.depth_reversed = depth_reversed;
        params.pre_exposure = pre_exposure;
        params.exposure_scale = exposure_scale;
        params.auto_exposure = auto_exposure;
        params.dynamic_resolution = dynamic_resolution;
        params.output_resolution_motion_vectors = output_resolution_motion_vectors;
        params.jittered_motion_vectors = jittered_motion_vectors;
        params.color_is_hdr = color_is_hdr;
        params.render_preset = render_preset;
        params.color_origin = color_origin;
        params.depth_origin = depth_origin;
        params.motion_origin = motion_origin;
        params.reactive_origin = reactive_origin;
        params.output_origin = output_origin;
        params.camera_near = camera_near;
        params.camera_far = camera_far;
        params.camera_fov_deg = camera_fov_deg;
        let res = if auto_dlss45 {
            dlss45_with_auto_enabled(|| l.l.upscale_temporal(&params))
        } else {
            l.l.upscale_temporal(&params)
        };
        if let Err(e) = res {
            log::warn!(target: "d3d", "upscale_temporal: {e}");
        }
    });
    true
}

/// Parameters for a denoising temporal upscale (DLSS Ray Reconstruction equivalent).
/// `base` mirrors [`TemporalUpscaleDesc`]; the extra AOV pointers are optional (`null`
/// when not tagged).
pub struct DenoisedUpscaleDesc {
    pub base: TemporalUpscaleDesc,
    pub diffuse_albedo: *mut c_void,
    pub specular_albedo: *mut c_void,
    pub normal: *mut c_void,
    pub roughness: *mut c_void,
    pub specular_hit_distance: *mut c_void,
    pub transparency_overlay: *mut c_void,
    /// True when roughness is packed into `normal.w`.
    pub normal_roughness_packed: bool,
    /// Optional 4x4 world-to-view camera matrix (row-major row-vector layout).
    pub world_to_view: Option<[f32; 16]>,
    /// Optional 4x4 view-to-clip projection matrix (row-major row-vector layout).
    pub view_to_clip: Option<[f32; 16]>,
}

pub unsafe fn upscale_temporal_denoised(list: *mut c_void, desc: DenoisedUpscaleDesc) -> bool {
    let Some(this) = Obj::<CommandList>::from_iface(list) else {
        log::error!(target: "d3d", "upscale_temporal_denoised: foreign command list {list:?}");
        return false;
    };
    let base = desc.base;
    let (Some(d), Some(c)) = (res_arc(this, base.output), res_arc(this, base.color)) else {
        log::error!(
            target: "d3d",
            "upscale_temporal_denoised: foreign resource (output={:?}, color={:?})",
            base.output,
            base.color
        );
        return false;
    };
    let (Some(depth), Some(motion)) = (res_arc(this, base.depth), res_arc(this, base.motion)) else {
        return upscale_resources_subrect(
            list,
            base.output,
            base.color,
            base.render_size,
            base.upscale_size,
            base.color_origin,
            base.output_origin,
        );
    };
    let exposure = if base.exposure.is_null() { None } else { res_arc(this, base.exposure) };
    let reactive =
        if base.reactive_mask.is_null() { None } else { res_arc(this, base.reactive_mask) };
    let aov = |p: *mut c_void| if p.is_null() { None } else { res_arc(this, p) };
    let diffuse_albedo = aov(desc.diffuse_albedo);
    let specular_albedo = aov(desc.specular_albedo);
    let normal = aov(desc.normal);
    let roughness = aov(desc.roughness);
    let specular_hit_distance = aov(desc.specular_hit_distance);
    let transparency_overlay = aov(desc.transparency_overlay);
    let normal_roughness_packed = desc.normal_roughness_packed;
    let world_to_view = desc.world_to_view;
    let view_to_clip = desc.view_to_clip;
    let context_id = base.context_id;
    let render_size = base.render_size;
    let upscale_size = base.upscale_size;
    let jitter_offset = base.jitter_offset;
    let motion_vector_scale = base.motion_vector_scale;
    let reset = base.reset;
    let depth_reversed = base.depth_reversed;
    let pre_exposure = base.pre_exposure;
    let exposure_scale = base.exposure_scale;
    let auto_exposure = base.auto_exposure;
    let dynamic_resolution = base.dynamic_resolution;
    let output_resolution_motion_vectors = base.output_resolution_motion_vectors;
    let jittered_motion_vectors = base.jittered_motion_vectors;
    let color_is_hdr = base.color_is_hdr;
    let render_preset = base.render_preset;
    let color_origin = base.color_origin;
    let depth_origin = base.depth_origin;
    let motion_origin = base.motion_origin;
    let reactive_origin = base.reactive_origin;
    let output_origin = base.output_origin;
    rec(this, move |l| {
        let mut params = d3d12_metal::metal::metalfx::TemporalUpscaleParams::new(
            &d,
            &c,
            &depth,
            &motion,
            render_size,
            upscale_size,
        );
        params.context_id = context_id;
        params.exposure = exposure.as_deref();
        params.reactive_mask = reactive.as_deref();
        params.jitter_offset = jitter_offset;
        params.motion_vector_scale = motion_vector_scale;
        params.reset = reset;
        params.depth_reversed = depth_reversed;
        params.pre_exposure = pre_exposure;
        params.exposure_scale = exposure_scale;
        params.auto_exposure = auto_exposure;
        params.dynamic_resolution = dynamic_resolution;
        params.output_resolution_motion_vectors = output_resolution_motion_vectors;
        params.jittered_motion_vectors = jittered_motion_vectors;
        params.color_is_hdr = color_is_hdr;
        params.render_preset = render_preset;
        params.color_origin = color_origin;
        params.depth_origin = depth_origin;
        params.motion_origin = motion_origin;
        params.reactive_origin = reactive_origin;
        params.output_origin = output_origin;
        let mut denoised = d3d12_metal::metal::metalfx::DenoisedUpscaleParams::new(params);
        denoised.diffuse_albedo = diffuse_albedo.as_deref();
        denoised.specular_albedo = specular_albedo.as_deref();
        denoised.normal = normal.as_deref();
        denoised.roughness = roughness.as_deref();
        denoised.specular_hit_distance = specular_hit_distance.as_deref();
        denoised.transparency_overlay = transparency_overlay.as_deref();
        denoised.normal_roughness_packed = normal_roughness_packed;
        denoised.world_to_view = world_to_view;
        denoised.view_to_clip = view_to_clip;
        if let Err(e) = l.l.upscale_temporal_denoised(&denoised) {
            log::warn!(target: "d3d", "upscale_temporal_denoised: {e}");
        }
    });
    true
}

/// Parameters for a frame interpolation pass (DLSS Frame Generation equivalent).
pub struct FrameInterpolateDesc {
    pub context_id: u64,
    pub output: *mut c_void,
    pub color: *mut c_void,
    pub prev_color: *mut c_void,
    pub depth: *mut c_void,
    pub motion: *mut c_void,
    pub ui: *mut c_void,
    pub distortion: *mut c_void,
    pub output_size: [u32; 2],
    pub input_size: [u32; 2],
    pub motion_vector_scale: [f32; 2],
    pub jitter_offset: [f32; 2],
    pub reset: bool,
    pub depth_reversed: bool,
    pub delta_time: f32,
    pub near_plane: f32,
    pub far_plane: f32,
    pub field_of_view: f32,
    pub aspect_ratio: f32,
    pub ui_composited: bool,
}

/// Outcome of a synchronous MetalFX frame-interpolation encode request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameInterpolateStatus {
    /// MetalFX encoded an interpolated frame (`Ok(true)`).
    Encoded,
    /// Foreign or closed command list, or foreign required resource.
    InvalidArgs,
    /// MetalFX frame interpolation is disabled/unavailable or rejected the inputs (`Ok(false)`).
    Unavailable,
    /// Backend encode failed (`Err(_)`) or command-stream replay did not complete.
    Failed,
}

struct ResolvedFrameInterpolate {
    output: Arc<Res>,
    color: Arc<Res>,
    depth: Arc<Res>,
    motion: Arc<Res>,
    prev: Option<Arc<Res>>,
    ui: Option<Arc<Res>>,
    distortion: Option<Arc<Res>>,
    desc: FrameInterpolateDesc,
}

impl ResolvedFrameInterpolate {
    unsafe fn resolve(list: *mut c_void, desc: FrameInterpolateDesc) -> Option<(PL, Self)> {
        let Some(this) = Obj::<CommandList>::from_iface(list) else {
            log::error!(target: "d3d", "frame_interpolate: foreign command list {list:?}");
            return None;
        };
        let (Some(output), Some(color), Some(depth), Some(motion)) = (
            res_arc(this, desc.output),
            res_arc(this, desc.color),
            res_arc(this, desc.depth),
            res_arc(this, desc.motion),
        ) else {
            log::error!(
                target: "d3d",
                "frame_interpolate: foreign resource (output={:?}, color={:?}, depth={:?}, motion={:?})",
                desc.output,
                desc.color,
                desc.depth,
                desc.motion
            );
            return None;
        };
        let opt = |p: *mut c_void| if p.is_null() { None } else { res_arc(this, p) };
        Some((
            this,
            Self {
                output,
                color,
                depth,
                motion,
                prev: opt(desc.prev_color),
                ui: opt(desc.ui),
                distortion: opt(desc.distortion),
                desc,
            },
        ))
    }

    fn encode(self, l: &mut ListState) -> FrameInterpolateStatus {
        let mut params = d3d12_metal::metal::metalfx::FrameInterpolateParams::new(
            &self.output,
            &self.color,
            &self.depth,
            &self.motion,
        );
        params.context_id = self.desc.context_id;
        params.prev_color = self.prev.as_deref();
        params.ui = self.ui.as_deref();
        params.distortion = self.distortion.as_deref();
        params.output_size = self.desc.output_size;
        params.input_size = self.desc.input_size;
        params.motion_vector_scale = self.desc.motion_vector_scale;
        params.jitter_offset = self.desc.jitter_offset;
        params.reset = self.desc.reset;
        params.depth_reversed = self.desc.depth_reversed;
        params.delta_time = self.desc.delta_time;
        params.near_plane = self.desc.near_plane;
        params.far_plane = self.desc.far_plane;
        params.field_of_view = self.desc.field_of_view;
        params.aspect_ratio = self.desc.aspect_ratio;
        params.ui_composited = self.desc.ui_composited;
        match l.l.frame_interpolate(&params) {
            Ok(true) => FrameInterpolateStatus::Encoded,
            Ok(false) => {
                log::debug!(target: "d3d", "frame_interpolate: MetalFX frame interpolator unavailable; skipping frame");
                FrameInterpolateStatus::Unavailable
            }
            Err(e) => {
                log::warn!(target: "d3d", "frame_interpolate: {e}");
                FrameInterpolateStatus::Failed
            }
        }
    }
}

/// Flush pending commands on `this`, execute `f` in stream order (on the CS
/// thread when active and not already on it), and wait for its result.
unsafe fn run_sync<T: Send + 'static, F: FnOnce(&mut ListState) -> T + 'static>(
    this: PL,
    f: F,
) -> Option<T> {
    let cl = Obj::get(this);
    let res: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
    let res_out = Arc::clone(&res);
    let run = move |l: &mut ListState| {
        *res_out.lock().unwrap() = Some(f(l));
    };
    if cs::enabled() && !cs::on_cs() {
        let target = {
            let mut pending = cl.pending.lock().unwrap();
            pending.push(run);
            send(this, &mut pending)
        };
        cs::wait_for_replay(target);
    } else {
        let batch = {
            let mut pending = cl.pending.lock().unwrap();
            if pending.is_empty() {
                None
            } else {
                let fresh = buf_pool().lock().unwrap().pop().unwrap_or_default();
                Some(std::mem::replace(&mut *pending, fresh))
            }
        };
        let mut s = st(this);
        if let Some(mut batch) = batch {
            batch.run(&mut s);
            buf_pool().lock().unwrap().push(batch);
        }
        run(&mut s);
    }
    let out = res.lock().unwrap().take();
    out
}

/// Record a MetalFX frame-interpolation pass on `list` and wait for command-stream
/// replay so callers observe whether an interpolated frame was actually encoded.
pub unsafe fn frame_interpolate(
    list: *mut c_void,
    desc: FrameInterpolateDesc,
) -> FrameInterpolateStatus {
    let Some((this, resolved)) = ResolvedFrameInterpolate::resolve(list, desc) else {
        return FrameInterpolateStatus::InvalidArgs;
    };
    let cl = Obj::get(this);
    if !cl.open.load(Ordering::Relaxed) {
        let mut r = cl.recording.lock().unwrap();
        if r.failed == S_OK {
            r.failed = failed!(E_FAIL, "command recorded outside Begin/Close");
        }
        return FrameInterpolateStatus::InvalidArgs;
    }
    if !frame_interpolate_enabled() {
        return FrameInterpolateStatus::Unavailable;
    }
    run_sync(this, move |l| resolved.encode(l)).unwrap_or(FrameInterpolateStatus::Failed)
}

/// Async variant of [`frame_interpolate`] that sets `encoded` to `true` once the
/// command-stream worker confirms MetalFX actually encoded a frame (`Ok(true)`).
/// Callers must call `super::cs::flush()` after `close_list` before reading `encoded`.
pub(super) unsafe fn frame_interpolate_tracked(
    list: *mut c_void,
    desc: FrameInterpolateDesc,
    encoded: Arc<AtomicBool>,
) -> bool {
    let Some((this, resolved)) = ResolvedFrameInterpolate::resolve(list, desc) else {
        return false;
    };
    rec(this, move |l| {
        if resolved.encode(l) == FrameInterpolateStatus::Encoded {
            encoded.store(true, Ordering::Release);
        }
    });
    true
}

pub unsafe fn upscale_resources(
    list: *mut c_void,
    dst: *mut c_void,
    src: *mut c_void,
    render_size: [u32; 2],
    upscale_size: [u32; 2],
) -> bool {
    upscale_resources_subrect(list, dst, src, render_size, upscale_size, [0, 0], [0, 0])
}

/// Return `[width, height]` of a D3D12 resource COM interface (used by upscaler bridges
/// when a caller omits explicit texture dimensions on tagged resources).
pub unsafe fn resource_dimensions(iface: *mut c_void) -> Option<[u32; 2]> {
    let d = resource::from_ptr(iface)?;
    Some([d.r.desc.Width as u32, d.r.desc.Height])
}

/// Return the DXGI format of a D3D12 `Resource` COM object, or `0` if invalid.
pub unsafe fn resource_format(iface: *mut c_void) -> u32 {
    resource::from_ptr(iface).map_or(0, |d| d.r.desc.Format)
}

/// Clone the backing `d3d12_metal` `Resource` handle for a COM `ID3D12Resource*`.
pub(super) unsafe fn resource_arc(iface: *mut c_void) -> Option<Arc<Res>> {
    resource::from_ptr(iface).map(|d| d.r.clone())
}

/// Map an `_SRGB` DXGI swapchain format to its UAV-compatible linear format
/// so frame-generation compute kernels can bind it as an `OutputInterpolated` UAV.
pub fn uav_linear_dxgi_format(dxgi: u32) -> u32 {
    match dxgi {
        29 => 28, // R8G8B8A8_UNORM_SRGB -> R8G8B8A8_UNORM
        91 => 87, // B8G8R8A8_UNORM_SRGB -> B8G8R8A8_UNORM
        93 => 87, // B8G8R8X8_UNORM_SRGB -> B8G8R8A8_UNORM
        other => other,
    }
}

/// Allocate a private committed 2D texture usable as a frame-generation output
/// (both UAV and RTV, plus SRV for presentation). Caller releases with [`release_resource_iface`].
pub unsafe fn create_fg_output_resource(w: u32, h: u32, dxgi_fmt: u32) -> Option<*mut c_void> {
    if w == 0 || h == 0 {
        return None;
    }
    let fmt = uav_linear_dxgi_format(dxgi_fmt);
    let desc = d3d12_metal::types::ResourceDesc {
        Dimension: d3d12_metal::types::dim::TEXTURE2D,
        Width: w as u64,
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: fmt,
        SampleCount: 1,
        Flags: d3d12_metal::types::resource_flags::ALLOW_UNORDERED_ACCESS
            | d3d12_metal::types::resource_flags::ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let hp = d3d12_metal::types::HeapProperties {
        Type: d3d12_metal::types::heap_type::DEFAULT,
        ..Default::default()
    };
    let mtl = match Res::new_committed_default(&desc, &hp, "dlssg_fg_output") {
        Ok(r) => r,
        Err(e) => {
            log::warn!(target: "d3d", "create_fg_output_resource({w}x{h}, fmt={fmt}): {e:?}");
            return None;
        }
    };
    Some(resource::Resource::wrap(Arc::new(mtl), 0, 0) as *mut c_void)
}

/// Create a closed-on-demand direct `(ID3D12CommandAllocator*, ID3D12GraphicsCommandList*)`
/// pair for internal present-time frame-generation work (initially closed).
pub(crate) unsafe fn create_internal_direct_pair() -> Option<(*mut c_void, *mut c_void)> {
    let mut alloc = std::ptr::null_mut();
    if super::queue::create_allocator(0, &IID_ID3D12CommandAllocator, &mut alloc) != S_OK {
        return None;
    }
    let mut list = std::ptr::null_mut();
    if create(0, alloc, std::ptr::null_mut(), &IID_ID3D12GraphicsCommandList, &mut list) != S_OK {
        com_release(alloc);
        return None;
    }
    let _ = close_list(list);
    Some((alloc, list))
}

pub(crate) unsafe fn reset_list(list: *mut c_void, alloc: *mut c_void) -> HRESULT {
    let Some(this) = Obj::<CommandList>::from_iface(list) else {
        return E_INVALIDARG;
    };
    reset(this, alloc, std::ptr::null_mut())
}

pub(crate) unsafe fn close_list(list: *mut c_void) -> HRESULT {
    let Some(this) = Obj::<CommandList>::from_iface(list) else {
        return E_INVALIDARG;
    };
    close(this)
}

pub(crate) unsafe fn release_com(iface: *mut c_void) {
    if !iface.is_null() {
        com_release(iface);
    }
}

/// Compile or retrieve a cached CUDA fatbin/PTX compute shader.
pub fn cubin_create_shader(
    blob: &[u8],
    block: [u32; 3],
    entry_name: Option<&str>,
    dyn_shared_bytes: u32,
) -> Result<u64, String> {
    d3d12_metal::metal::cubin::create_shader(blob, block, entry_name, dyn_shared_bytes)
}

/// Release a compiled cubin shader handle.
pub fn cubin_destroy_shader(handle: u64) -> bool {
    d3d12_metal::metal::cubin::destroy_shader(handle)
}

/// Register a CUDA texture object from D3D12 SRV + sampler CPU descriptor handles.
pub unsafe fn cubin_register_texture(srv_cpu: usize, smp_cpu: usize) -> Result<u32, String> {
    d3d12_metal::metal::cubin::register_texture_from_cpu_handles(srv_cpu, smp_cpu)
}

/// Register a CUDA surface object from a D3D12 UAV CPU descriptor handle,
/// optionally passing the UAV's `DXGI_FORMAT` for packed `sust.b.2d.b32` stores.
pub unsafe fn cubin_register_surface_with_format(
    uav_cpu: usize,
    dxgi_fmt: u32,
) -> Result<u32, String> {
    d3d12_metal::metal::cubin::register_surface_from_cpu_handle_with_format(uav_cpu, dxgi_fmt)
}

/// Read the raw sampler GPU resource ID from a D3D12 sampler CPU descriptor handle.
pub unsafe fn cubin_read_sampler_id(smp_cpu: usize) -> u64 {
    d3d12_metal::metal::cubin::read_sampler_id_from_cpu_handle(smp_cpu)
}

/// Read the raw texture GPU resource ID from a D3D12 SRV/UAV CPU descriptor handle.
pub unsafe fn cubin_read_texture_id(desc_cpu: usize) -> u64 {
    d3d12_metal::metal::cubin::read_texture_id_from_cpu_handle(desc_cpu)
}

/// Register a `(texture_id, sampler_id)` pair directly in the cubin object table.
pub fn cubin_register_texture_id(tex_id: u64, smp_id: u64) -> Result<u32, String> {
    d3d12_metal::metal::cubin::register_texture_id(tex_id, smp_id)
}

/// Register a surface texture GPU resource ID directly in the cubin object table.
pub fn cubin_register_surface_id(rw_id: u64) -> Result<u32, String> {
    d3d12_metal::metal::cubin::register_surface_id(rw_id)
}

/// Return and clear whether any [`launch_cubin`] call failed on `list`.
pub(crate) unsafe fn take_cubin_failed(list: *mut c_void) -> bool {
    Obj::<CommandList>::from_iface(list)
        .is_some_and(|this| Obj::get(this).cubin_failed.swap(false, Ordering::AcqRel))
}

/// Record a compiled CUDA cubin compute dispatch on a D3D12 command list.
///
/// Waits for command-stream replay so encode failures (for example unknown
/// handles, shader compile errors, or spilled-shared-memory pool limits) are
/// returned directly instead of reported as `NVAPI_OK`.
pub unsafe fn launch_cubin(
    list: *mut c_void,
    handle: u64,
    grid: [u32; 3],
    params: &[u8],
) -> Result<(), String> {
    let Some(this) = Obj::<CommandList>::from_iface(list) else {
        return Err(format!("launch_cubin: foreign command list {list:?}"));
    };
    let cl = Obj::get(this);
    if !cl.open.load(Ordering::Relaxed) {
        let mut r = cl.recording.lock().unwrap();
        if r.failed == S_OK {
            r.failed = failed!(E_FAIL, "command recorded outside Begin/Close");
        }
        cl.cubin_failed.store(true, Ordering::Release);
        return Err("launch_cubin: command list is not open".into());
    }
    let owned = params.to_vec();
    let out = run_sync(this, move |l| l.l.launch_cubin(handle, grid, &owned)).unwrap_or_else(|| {
        Err(format!("launch_cubin({handle:#x}, {grid:?}): replay did not complete"))
    });
    if let Err(ref e) = out {
        cl.cubin_failed.store(true, Ordering::Release);
        log::warn!(target: "d3d", "launch_cubin({handle:#x}, {grid:?}): {e}");
    }
    out
}

/// Returns `true` when `iface` is a valid D3D12 `CommandList` COM object created by us.
pub unsafe fn is_valid_command_list(iface: *mut c_void) -> bool {
    Obj::<CommandList>::from_iface(iface).is_some()
}

/// Returns `true` when `iface` is a valid D3D12 `Resource` COM object created by us.
pub unsafe fn is_valid_resource(iface: *mut c_void) -> bool {
    resource::from_ptr(iface).is_some()
}

/// Release one reference on an owned D3D12 `Resource` COM interface (deferring Metal drop
/// until queued GPU work drains).
pub unsafe fn release_resource_iface(iface: *mut c_void) {
    if let Some(obj) = Obj::<resource::Resource>::from_iface(iface) {
        Obj::release(obj);
    }
}

/// Snapshot a volatile D3D12 resource's current GPU contents on `list` into a private
/// committed resource (`*reuse`), reusing `*reuse` when its descriptor matches.
///
/// Captures `Arc` handles in the recorded copy command so the copy stays valid even if the
/// caller overwrites or releases `src` immediately after returning.
pub unsafe fn snapshot_resource(
    list: *mut c_void,
    src: *mut c_void,
    reuse: &mut Option<*mut c_void>,
) -> Option<(*mut c_void, [u32; 2])> {
    let this = Obj::<CommandList>::from_iface(list)?;
    let src_res = resource::from_ptr(src)?;
    let mut desc = src_res.r.desc;
    desc.Alignment = 0;
    desc.Flags &= !d3d12_metal::types::resource_flags::DENY_SHADER_RESOURCE;

    let same_desc = |a: &d3d12_metal::types::ResourceDesc,
                     b: &d3d12_metal::types::ResourceDesc| {
        a.Dimension == b.Dimension
            && a.Width == b.Width
            && a.Height == b.Height
            && a.DepthOrArraySize == b.DepthOrArraySize
            && a.MipLevels == b.MipLevels
            && a.Format == b.Format
            && a.SampleCount == b.SampleCount
            && a.SampleQuality == b.SampleQuality
            && a.Layout == b.Layout
            && a.Flags == b.Flags
    };

    let dst_iface = match *reuse {
        Some(existing)
            if resource::from_ptr(existing).is_some_and(|r| same_desc(&r.r.desc, &desc)) =>
        {
            existing
        }
        _ => {
            let heap_props = d3d12_metal::types::HeapProperties {
                Type: d3d12_metal::types::heap_type::DEFAULT,
                ..Default::default()
            };
            let mtl = match Res::new_committed_default(&desc, &heap_props, "sl_volatile_snapshot") {
                Ok(r) => r,
                Err(e) => {
                    log::warn!(target: "d3d", "snapshot_resource({desc:?}): {e:?}");
                    return None;
                }
            };
            let new_ptr = resource::Resource::wrap(Arc::new(mtl), 0, 0) as *mut c_void;
            if let Some(old) = reuse.replace(new_ptr) {
                release_resource_iface(old);
            }
            new_ptr
        }
    };

    note_placement(this, &src_res.r);
    let src_arc = src_res.r.clone();
    let dst_arc = resource::from_ptr(dst_iface)?.r.clone();
    rec(this, move |l| {
        if let Err(e) = l.l.copy_resource(&dst_arc, &src_arc) {
            log::warn!(target: "d3d", "snapshot_resource copy_resource: {e}");
        }
    });
    Some((dst_iface, [desc.Width as u32, desc.Height]))
}

pub unsafe fn upscale_resources_subrect(
    list: *mut c_void,
    dst: *mut c_void,
    src: *mut c_void,
    render_size: [u32; 2],
    upscale_size: [u32; 2],
    src_origin: [u32; 2],
    dst_origin: [u32; 2],
) -> bool {
    let Some(this) = Obj::<CommandList>::from_iface(list) else {
        log::error!(target: "d3d", "upscale_resources: foreign command list {list:?}");
        return false;
    };
    let (Some(d), Some(s)) = (res_arc(this, dst), res_arc(this, src)) else {
        log::error!(target: "d3d", "upscale_resources: foreign resource ({dst:?}, {src:?})");
        return false;
    };
    rec(this, move |l| {
        if let Err(e) = l.l.upscale_resource_subrect(
            &d,
            &s,
            render_size,
            upscale_size,
            src_origin,
            dst_origin,
        ) {
            log::warn!(target: "d3d", "upscale_resources: {e}");
        }
    });
    true
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn generate_reactive_mask(
    list: *mut c_void,
    opaque: *mut c_void,
    pre_upscale: *mut c_void,
    out_reactive: *mut c_void,
    render_size: [u32; 2],
    scale: f32,
    cutoff_threshold: f32,
    binary_value: f32,
    flags: u32,
) -> bool {
    let Some(this) = Obj::<CommandList>::from_iface(list) else {
        log::error!(target: "d3d", "generate_reactive_mask: foreign command list {list:?}");
        return false;
    };
    let (Some(o), Some(p), Some(out)) =
        (res_ptr(this, opaque), res_ptr(this, pre_upscale), res_ptr(this, out_reactive))
    else {
        return false;
    };
    rec(this, move |l| {
        if let Err(e) = l.l.generate_reactive_mask(
            &*o.0,
            &*p.0,
            &*out.0,
            render_size,
            scale,
            cutoff_threshold,
            binary_value,
            flags,
        ) {
            log::warn!(target: "d3d", "generate_reactive_mask: {e}");
        }
    });
    true
}

/// An unimplemented path inside an implemented method: same contract as a
/// trapped vtable slot (log, exit), so no fabricated result reaches the game.
fn trap(what: String) -> ! {
    d3d12_metal::trace::flush();
    log::error!("UNIMPLEMENTED {what}");
    eprintln!("UNIMPLEMENTED {what}");
    crate::process::exit_process(0xC000_0139)
}

/// `D3D12_SAMPLE_POSITION`: signed 4-bit subpixel offset (`[-8, 7]` in 1/16th pixel units).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SamplePosition {
    pub x: i8,
    pub y: i8,
}
const _: () = assert!(std::mem::size_of::<SamplePosition>() == 2);

unsafe extern "win64" fn set_sample_positions(
    this: PL,
    num_samples_per_pixel: u32,
    num_pixels: u32,
    positions: *const SamplePosition,
) {
    if num_samples_per_pixel == 0 || num_pixels == 0 || positions.is_null() {
        rec(this, move |s| s.l.set_sample_positions(&[]));
        return;
    }
    if num_pixels > 1 {
        log::debug!(
            target: "d3d",
            "SetSamplePositions: NumPixels={num_pixels} > 1 (Metal supports Tier 1 single-pixel pattern; using first pixel)"
        );
    }
    let count = (num_samples_per_pixel as usize).min(16);
    let mut inline = [(0.0f32, 0.0f32); 16];
    for i in 0..count {
        let sp = std::ptr::read_unaligned(positions.add(i));
        inline[i] = d3d12_metal::metal::cmdlist::d3d12_sample_position_to_metal(sp.x, sp.y);
    }
    let len = count as u8;
    rec(this, move |s| s.l.set_sample_positions(&inline[..len as usize]));
}

/// Direct `pub(crate)` helper for builtin middleware (e.g. `misc::nri`) calling
/// `ID3D12GraphicsCommandList1::SetSamplePositions` on a `d3d12::CommandList`
/// (with vtable slot 63 fallback for foreign/mock COM command lists).
pub(crate) unsafe fn cmd_set_sample_positions(
    list: *mut c_void,
    num_samples_per_pixel: u32,
    num_pixels: u32,
    positions: *const SamplePosition,
) {
    if list.is_null() {
        return;
    }
    if let Some(o) = Obj::<CommandList>::from_iface(list) {
        set_sample_positions(o, num_samples_per_pixel, num_pixels, positions);
    } else {
        let vt = std::ptr::read_unaligned(list as *const *const usize);
        let f: unsafe extern "win64" fn(*mut c_void, u32, u32, *const SamplePosition) =
            std::mem::transmute(std::ptr::read_unaligned(vt.add(63)));
        f(list, num_samples_per_pixel, num_pixels, positions);
    }
}

use d3d12_metal::metal::query::query_type;

unsafe extern "win64" fn begin_query(this: PL, heap: *mut c_void, ty: u32, index: u32) {
    tr!(Call::BeginQuery { list: this as u64, heap: heap as u64, query_type: ty, index });
    let Some(h) = super::heap::query_heap_from_ptr(heap) else {
        invalid(this, format!("BeginQuery: foreign query heap {heap:?}"));
        return;
    };
    if !matches!(
        ty,
        query_type::OCCLUSION
            | query_type::BINARY_OCCLUSION
            | query_type::PIPELINE_STATISTICS
            | query_type::PIPELINE_STATISTICS1
    ) {
        trap(format!("ID3D12GraphicsCommandList::BeginQuery(heap type {}, query type {ty}, index {index})", h.desc.ty));
    }
    let q = cs::SendPtr(Arc::as_ptr(&h.q));
    rec(this, move |s| {
        let r = match ty {
            query_type::OCCLUSION | query_type::BINARY_OCCLUSION => {
                s.l.begin_occlusion(&*q.0, index, ty == query_type::BINARY_OCCLUSION)
            }
            query_type::PIPELINE_STATISTICS => s.l.begin_pipeline_statistics(&*q.0, index, false),
            query_type::PIPELINE_STATISTICS1 => s.l.begin_pipeline_statistics(&*q.0, index, true),
            _ => Ok(()),
        };
        if let Err(e) = r {
            s.error(E_FAIL, format_args!("BeginQuery({ty}, {index}): {e}"));
        }
    });
}

unsafe extern "win64" fn end_query(this: PL, heap: *mut c_void, ty: u32, index: u32) {
    tr!(Call::EndQuery { list: this as u64, heap: heap as u64, query_type: ty, index });
    let Some(h) = super::heap::query_heap_from_ptr(heap) else {
        invalid(this, format!("EndQuery: foreign query heap {heap:?}"));
        return;
    };
    if !matches!(
        ty,
        query_type::TIMESTAMP
            | query_type::OCCLUSION
            | query_type::BINARY_OCCLUSION
            | query_type::PIPELINE_STATISTICS
            | query_type::PIPELINE_STATISTICS1
    ) {
        trap(format!("ID3D12GraphicsCommandList::EndQuery(query type {ty})"));
    }
    let q = cs::SendPtr(Arc::as_ptr(&h.q));
    rec(this, move |s| {
        let r = match ty {
            query_type::TIMESTAMP => s.l.write_timestamp(&*q.0, index),
            query_type::PIPELINE_STATISTICS => s.l.end_pipeline_statistics(&*q.0, index, false),
            query_type::PIPELINE_STATISTICS1 => s.l.end_pipeline_statistics(&*q.0, index, true),
            _ => s.l.end_occlusion(&*q.0, index),
        };
        if let Err(e) = r {
            s.error(E_FAIL, format_args!("EndQuery({ty}, {index}): {e}"));
        }
    });
}

unsafe extern "win64" fn resolve_query_data(this: PL, heap: *mut c_void, ty: u32, start: u32, n: u32, dst: *mut c_void, offset: u64) {
    tr!(Call::ResolveQueryData { list: this as u64, heap: heap as u64, query_type: ty, start, count: n, dst: dst as u64, dst_offset: offset });
    let (Some(h), Some(d)) = (super::heap::query_heap_from_ptr(heap), res_ptr(this, dst)) else {
        invalid(this, format!("ResolveQueryData: foreign heap/resource ({heap:?}, {dst:?})"));
        return;
    };
    if !matches!(
        ty,
        query_type::TIMESTAMP
            | query_type::OCCLUSION
            | query_type::BINARY_OCCLUSION
            | query_type::PIPELINE_STATISTICS
            | query_type::PIPELINE_STATISTICS1
    ) {
        trap(format!("ID3D12GraphicsCommandList::ResolveQueryData(query type {ty})"));
    }
    let q = cs::SendPtr(Arc::as_ptr(&h.q));
    rec(this, move |s| {
        let r = match ty {
            query_type::TIMESTAMP => s.l.resolve_timestamps(&*q.0, start, n, &*d.0, offset),
            query_type::BINARY_OCCLUSION => s.l.resolve_binary_occlusion(&*q.0, start, n, &*d.0, offset),
            query_type::PIPELINE_STATISTICS => s.l.resolve_pipeline_statistics(&*q.0, start, n, &*d.0, offset, false),
            query_type::PIPELINE_STATISTICS1 => s.l.resolve_pipeline_statistics(&*q.0, start, n, &*d.0, offset, true),
            _ => s.l.resolve_occlusion(&*q.0, start, n, &*d.0, offset),
        };
        if let Err(e) = r {
            s.error(E_FAIL, format_args!("ResolveQueryData({ty}, {start}+{n}): {e}"));
        }
    });
}

/// `D3D12_VERTEX_BUFFER_VIEW`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VertexBufferView {
    pub va: u64,
    pub size: u32,
    pub stride: u32,
}

/// `D3D12_INDEX_BUFFER_VIEW`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct IndexBufferView {
    pub va: u64,
    pub size: u32,
    pub format: u32,
}

/// Returns `true` if a vertex buffer binding at `slot` is beyond the supported
/// `MAX_VERTEX_SLOTS` range and carries a non-null view (`va != 0 || size != 0`).
/// Null/empty clears (`va == 0 && size == 0`) on out-of-range slots (e.g.
/// `IASetVertexBuffers(0, 32, NULL)`) are harmless no-ops and do not warn.
#[inline]
fn is_unsupported_nonnull_vb_slot(slot: u32, max_slots: usize, view: (u64, u32, u32)) -> bool {
    slot as usize >= max_slots && (view.0 != 0 || view.1 != 0)
}

unsafe extern "win64" fn ia_set_vertex_buffers(this: PL, start: u32, n: u32, views: *const VertexBufferView) {
    tr!(Call::IASetVertexBuffers { list: this as u64, start_slot: start, views: tr::raw_n(views, n as usize) });
    const MAX: usize = d3d12_metal::metal::pipeline::MAX_VERTEX_SLOTS as usize;
    let mut vs = [(0u64, 0u32, 0u32); MAX];
    let mut m = 0usize;
    for i in 0..n {
        let Some(slot) = start.checked_add(i) else {
            break;
        };
        let view = if views.is_null() {
            (0, 0, 0)
        } else {
            let v = std::ptr::read_unaligned(views.add(i as usize));
            (v.va, v.size, v.stride)
        };
        if slot as usize >= MAX {
            if is_unsupported_nonnull_vb_slot(slot, MAX, view) {
                invalid(this, format!(
                    "IASetVertexBuffers: non-null vertex buffer bound to slot {slot} beyond the {MAX} supported slots (va={:#x}, size={}, stride={})",
                    view.0,
                    view.1,
                    view.2
                ));
            }
            continue;
        }
        vs[m] = view;
        m += 1;
    }
    let first = start as usize;
    match m {
        0 => {}
        1 => {
            let v0 = vs[0];
            rec(this, move |s| s.l.gfx.vbs[first] = v0);
        }
        2..=4 => {
            let small = [vs[0], vs[1], vs[2], vs[3]];
            let len = m as u8;
            rec(this, move |s| s.l.gfx.vbs[first..first + len as usize].copy_from_slice(&small[..len as usize]));
        }
        _ => {
            let len = m as u8;
            rec(this, move |s| s.l.gfx.vbs[first..first + len as usize].copy_from_slice(&vs[..len as usize]));
        }
    }
}

unsafe extern "win64" fn ia_set_index_buffer(this: PL, view: *const IndexBufferView) {
    tr!(Call::IASetIndexBuffer { list: this as u64, view: tr::opt(view) });
    let ib = if view.is_null() {
        None
    } else {
        let v = std::ptr::read_unaligned(view);
        Some((v.va, v.size, v.format))
    };
    rec(this, move |s| s.l.gfx.ib = ib);
}

unsafe extern "win64" fn om_set_depth_bounds(this: PL, min: f32, max: f32) {
    tr!(Call::OMSetDepthBounds { list: this as u64, min, max });
    rec(this, move |s| s.l.set_depth_bounds(min, max));
}

crate::win64_bridge!(fn om_set_depth_bounds(PL, f32, f32) -> ());

unsafe extern "win64" fn draw_instanced(this: PL, vertices: u32, instances: u32, first_vertex: u32, first_instance: u32) {
    tr!(Call::DrawInstanced { list: this as u64, vertex_count: vertices, instance_count: instances, start_vertex: first_vertex, start_instance: first_instance });
    rec(this, move |s| {
        if let Err(e) = s.l.draw(vertices, instances, first_vertex, first_instance) {
            s.draw_error(format_args!("DrawInstanced({vertices}, {instances}, {first_vertex}, {first_instance}): {e}"));
        }
    });
}

unsafe extern "win64" fn draw_indexed_instanced(this: PL, indices: u32, instances: u32, first_index: u32, base_vertex: i32, first_instance: u32) {
    tr!(Call::DrawIndexedInstanced { list: this as u64, index_count: indices, instance_count: instances, start_index: first_index, base_vertex, start_instance: first_instance });
    rec(this, move |s| {
        if let Err(e) = s.l.draw_indexed(indices, instances, first_index, base_vertex, first_instance) {
            s.draw_error(format_args!("DrawIndexedInstanced({indices}, {instances}, {first_index}, {base_vertex}, {first_instance}): {e}"));
        }
    });
}

unsafe extern "win64" fn execute_indirect(this: PL, sig: *mut c_void, max_count: u32, args: *mut c_void, args_off: u64, count: *mut c_void, count_off: u64) {
    tr!(Call::ExecuteIndirect { list: this as u64, signature: sig as u64, max_count, args: args as u64, args_offset: args_off, count: count as u64, count_offset: count_off });
    let Some(s) = super::pso::command_signature_from_ptr(sig) else {
        invalid(this, format!("ExecuteIndirect: foreign command signature {sig:?}"));
        return;
    };
    let l = match &s.layout {
        Ok(l) => l,
        Err(e) if Obj::get(this).recording.lock().unwrap().native => {
            invalid(this, format!("ExecuteIndirect({:?}): {e}", s.args));
            return;
        }
        Err(e) => trap(format!("ID3D12GraphicsCommandList::ExecuteIndirect({:?}): {e}", s.args)),
    };
    let Some(a) = res_ptr(this, args) else {
        invalid(this, format!("ExecuteIndirect: foreign argument buffer {args:?}"));
        return;
    };
    let bytes = u64::from(max_count) * u64::from(l.stride);
    let Some(binding) = IndirectBuffer::new(&*a.0, args_off).filter(|b| b.covers(bytes, 4)) else {
        invalid(this, "ExecuteIndirect: invalid argument buffer range or alignment");
        return;
    };
    let c = if count.is_null() {
        None
    } else {
        match resource::from_ptr(count) {
            Some(c) => {
                note_placement(this, &c.r);
                let Some(binding) = IndirectBuffer::new(&c.r, count_off).filter(|b| b.covers(4, 4)) else {
                    invalid(this, "ExecuteIndirect: invalid count buffer range or alignment");
                    return;
                };
                Some(binding)
            }
            None => {
                invalid(this, format!("ExecuteIndirect: foreign count buffer {count:?}"));
                return;
            }
        }
    };
    let lp = cs::SendPtr(l as *const d3d12_metal::metal::indirect::IndirectLayout);
    rec(this, move |s| {
        let (l, a) = (&*lp.0, &*a.0);
        let args_owned;
        let args_cpu = if l.ib_offset.is_some() || !l.vb_offsets.is_empty() {
            let byte_len = (max_count as usize).saturating_mul(l.stride as usize);
            if let Some(slice) = a.shared_slice(args_off, byte_len) {
                Some(slice)
            } else {
                args_owned = a.cpu_bytes(args_off, byte_len);
                args_owned.as_deref()
            }
        } else {
            None
        };
        if let Err(e) = s.l.execute_indirect_buffers(l, max_count, binding, args_cpu, c) {
            s.draw_error(format_args!("ExecuteIndirect({:?} x{max_count}): {e}", l.work));
        }
    });
}

unsafe fn clear_uav(this: PL, what: &'static str, gpu: u64, cpu: usize, res: *mut c_void, v: d3d12_metal::metal::clear::ClearValue, n: u32, rects: *const Rect) {
    let Some(r) = resource::from_ptr(res) else {
        invalid(this, format!("{what}: foreign resource {res:?}"));
        return;
    };
    note_placement(this, &r.r);
    // A missing rect array cannot witness a whole clear, even though the
    // ordinary encoder treats it as an empty list.
    let gpu = if n != 0 && rects.is_null() { 0 } else { gpu };
    let desc = match d3d12_metal::metal::descriptor::resource_heap::ResolvedClear::capture(cpu, gpu, &r.r, what) {
        Some(d) => d,
        None => {
            trap(format!("ID3D12GraphicsCommandList::{what}: CPU handle {cpu:#x} holds no UAV created by CreateUnorderedAccessView"));
        }
    };
    let rp = cs::SendPtr(Arc::as_ptr(&r.r));
    if n == 0 || rects.is_null() {
        rec(this, move |s| {
            let r = &*rp.0;
            if let Err(e) = s.l.clear_uav_resolved(r, desc, v, &[]) {
                s.error(E_FAIL, format_args!("ID3D12GraphicsCommandList::{what}({:?}): {e}", r.desc));
            }
        });
    } else if n <= 4 {
        let mut inline = [Rect::default(); 4];
        let len = n as u8;
        for i in 0..n as usize {
            inline[i] = std::ptr::read_unaligned(rects.add(i));
        }
        rec(this, move |s| {
            let r = &*rp.0;
            if let Err(e) = s.l.clear_uav_resolved(r, desc, v, &inline[..len as usize]) {
                s.error(E_FAIL, format_args!("ID3D12GraphicsCommandList::{what}({:?}): {e}", r.desc));
            }
        });
    } else {
        let mut rs = Vec::with_capacity(n as usize);
        for i in 0..n as usize {
            rs.push(std::ptr::read_unaligned(rects.add(i)));
        }
        rec(this, move |s| {
            let r = &*rp.0;
            if let Err(e) = s.l.clear_uav_resolved(r, desc, v, &rs) {
                s.error(E_FAIL, format_args!("ID3D12GraphicsCommandList::{what}({:?}): {e}", r.desc));
            }
        });
    }
}

unsafe extern "win64" fn clear_uav_uint(this: PL, gpu: u64, cpu: usize, res: *mut c_void, values: *const [u32; 4], n: u32, rects: *const Rect) {
    let vals = if values.is_null() { [0; 4] } else { std::ptr::read_unaligned(values) };
    tr!(Call::ClearUnorderedAccessViewUint { list: this as u64, gpu_handle: gpu, cpu_handle: cpu as u64, resource: res as u64, values: U32s::from_slice(&vals), rects: tr::raw_n(rects, n as usize) });
    clear_uav(this, "ClearUnorderedAccessViewUint", if values.is_null() { 0 } else { gpu }, cpu, res, d3d12_metal::metal::clear::ClearValue::Uint(vals), n, rects);
}

unsafe extern "win64" fn clear_uav_float(this: PL, gpu: u64, cpu: usize, res: *mut c_void, values: *const [f32; 4], n: u32, rects: *const Rect) {
    let vals = if values.is_null() { [0.0; 4] } else { std::ptr::read_unaligned(values) };
    tr!(Call::ClearUnorderedAccessViewFloat { list: this as u64, gpu_handle: gpu, cpu_handle: cpu as u64, resource: res as u64, values: vals, rects: tr::raw_n(rects, n as usize) });
    clear_uav(this, "ClearUnorderedAccessViewFloat", if values.is_null() { 0 } else { gpu }, cpu, res, d3d12_metal::metal::clear::ClearValue::Float(vals), n, rects);
}

/// `D3D12_DISCARD_REGION` (NumRects, pRects, FirstSubresource, NumSubresources).
#[repr(C)]
struct DiscardRegion {
    num_rects: u32,
    _rects: *const Rect,
    first: u32,
    count: u32,
}

/// `DiscardResource`: the contents become undefined (keeping them is valid).
/// Whole-resource discards are recorded so the next render pass attaching
/// the resource may skip loading it (`AW2_RP_DISCARD=1`, see
/// `CommandList::discard_resource`).
unsafe extern "win64" fn discard_resource(this: PL, res: *mut c_void, region: *const DiscardRegion) {
    tr!(Call::DiscardResource { list: this as u64, resource: res as u64, region: tr::opt(region) });
    let Some(r) = res_ptr(this, res) else {
        return;
    };
    let region = (!region.is_null()).then(|| {
        let g = std::ptr::read_unaligned(region);
        (g.num_rects, g.first, g.count)
    });
    if dsv_trace::enabled() {
        if let Some(event) = resource::from_ptr(res).and_then(|r| dsv_trace::discard(this as usize, r, region)) {
            rec(this, move |_| dsv_trace::record([event]));
        }
    }
    rec(this, move |s| s.l.discard_resource(&*r.0, region));
}

unsafe extern "win64" fn resolve_subresource(this: PL, dst: *mut c_void, dst_sub: u32, src: *mut c_void, src_sub: u32, format: u32) {
    tr!(Call::ResolveSubresource { list: this as u64, dst: dst as u64, dst_sub, src: src as u64, src_sub, format });
    let (Some(d), Some(s)) = (res_ptr(this, dst), res_ptr(this, src)) else {
        invalid(this, format!("ResolveSubresource: foreign resource ({dst:?}, {src:?})"));
        return;
    };
    rec(this, move |l| {
        if let Err(e) = l.l.resolve_subresource(&*d.0, dst_sub, &*s.0, src_sub, format) {
            trap(format!("ID3D12GraphicsCommandList::ResolveSubresource: {e}"));
        }
    });
}

unsafe extern "win64" fn dispatch_mesh(this: PL, x: u32, y: u32, z: u32) {
    tr!(Call::DispatchMesh { list: this as u64, x, y, z });
    rec(this, move |s| {
        if let Err(e) = s.l.dispatch_mesh(x, y, z) {
            s.draw_error(format_args!("DispatchMesh({x}, {y}, {z}): {e}"));
        }
    });
}

unsafe extern "win64" fn build_raytracing_acceleration_structure(
    this: PL,
    desc: *const d3d12_metal::rt::d3d::BuildDesc,
    num_postbuild: u32,
    postbuild: *const d3d12_metal::rt::d3d::PostbuildInfoDesc,
) {
    if desc.is_null() {
        invalid(this, "BuildRaytracingAccelerationStructure: null desc");
        return;
    }
    let d = std::ptr::read_unaligned(desc);
    let post_n = if postbuild.is_null() { 0 } else { num_postbuild as usize };
    let inputs = match d3d12_metal::rt::d3d::Inputs::from_raw(&d.Inputs) {
        Ok(i) => i,
        Err(e) => {
            invalid(this, format!("BuildRaytracingAccelerationStructure({:?}): {e}", d.Inputs));
            return;
        }
    };
    tr!(
        let geoms: Vec<d3d12_metal::rt::d3d::GeometryDesc> = match &inputs {
            d3d12_metal::rt::d3d::Inputs::Bottom { geometries, .. } => geometries.iter().map(|g| g.to_desc()).collect(),
            d3d12_metal::rt::d3d::Inputs::Top { .. } => Vec::new(),
        };
        let instances_va = if d.Inputs.Type == d3d12_metal::rt::d3d::TYPE_TOP_LEVEL { d.Inputs.Descs } else { 0 };
        Call::BuildRaytracingAccelerationStructure {
            list: this as u64,
            dest: d.DestAccelerationStructureData,
            source: d.SourceAccelerationStructureData,
            scratch: d.ScratchAccelerationStructureData,
            inputs_type: d.Inputs.Type,
            flags: d.Inputs.Flags,
            num_descs: d.Inputs.NumDescs,
            descs_layout: d.Inputs.DescsLayout,
            instances_va,
            geometries: tr::raw_n(geoms.as_ptr(), geoms.len()),
            postbuild: tr::raw_n(postbuild, post_n),
        }
    );
    let args = d3d12_metal::rt::accel::BuildArgs {
        dest: d.DestAccelerationStructureData,
        source: d.SourceAccelerationStructureData,
        scratch: d.ScratchAccelerationStructureData,
        inputs,
        owner: 0,
    };
    let dest = d.DestAccelerationStructureData;
    if post_n == 0 {
        rec(this, move |s| {
            if let Err(e) = s.l.build_accel(&args, &[]) {
                s.error(E_FAIL, format_args!("BuildRaytracingAccelerationStructure(dest {dest:#x}): {e}"));
            }
        });
    } else if post_n <= 2 {
        let mut inline = [d3d12_metal::rt::d3d::PostbuildInfoDesc::default(); 2];
        for i in 0..post_n {
            inline[i] = std::ptr::read_unaligned(postbuild.add(i));
        }
        let len = post_n as u8;
        rec(this, move |s| {
            if let Err(e) = s.l.build_accel(&args, &inline[..len as usize]) {
                s.error(E_FAIL, format_args!("BuildRaytracingAccelerationStructure(dest {dest:#x}): {e}"));
            }
        });
    } else {
        let mut post = Vec::with_capacity(post_n);
        for i in 0..post_n {
            post.push(std::ptr::read_unaligned(postbuild.add(i)));
        }
        rec(this, move |s| {
            if let Err(e) = s.l.build_accel(&args, &post) {
                s.error(E_FAIL, format_args!("BuildRaytracingAccelerationStructure(dest {dest:#x}): {e}"));
            }
        });
    }
}

unsafe extern "win64" fn emit_raytracing_acceleration_structure_postbuild_info(
    this: PL,
    desc: *const d3d12_metal::rt::d3d::PostbuildInfoDesc,
    num_sources: u32,
    sources: *const u64,
) {
    if desc.is_null() {
        invalid(this, "EmitRaytracingAccelerationStructurePostbuildInfo: null desc");
        return;
    }
    let d = std::ptr::read_unaligned(desc);
    let n = if sources.is_null() { 0 } else { num_sources as usize };
    if n == 0 {
        tr!(Call::EmitRaytracingAccelerationStructurePostbuildInfo {
            list: this as u64,
            dest_buffer: d.DestBuffer,
            info_type: d.InfoType,
            sources: U64s::from_slice(&[]),
        });
        rec(this, move |s| {
            if let Err(e) = s.l.emit_accel_postbuild(&d, &[]) {
                s.error(E_FAIL, format_args!("EmitRaytracingAccelerationStructurePostbuildInfo(type {}, n={num_sources}): {e}", d.InfoType));
            }
        });
    } else if n <= 4 {
        let mut inline = [0u64; 4];
        for i in 0..n {
            inline[i] = std::ptr::read_unaligned(sources.add(i));
        }
        tr!(Call::EmitRaytracingAccelerationStructurePostbuildInfo {
            list: this as u64,
            dest_buffer: d.DestBuffer,
            info_type: d.InfoType,
            sources: U64s::from_slice(&inline[..n]),
        });
        let len = n as u8;
        rec(this, move |s| {
            if let Err(e) = s.l.emit_accel_postbuild(&d, &inline[..len as usize]) {
                s.error(E_FAIL, format_args!("EmitRaytracingAccelerationStructurePostbuildInfo(type {}, n={num_sources}): {e}", d.InfoType));
            }
        });
    } else {
        let mut srcs = Vec::with_capacity(n);
        for i in 0..n {
            srcs.push(std::ptr::read_unaligned(sources.add(i)));
        }
        tr!(Call::EmitRaytracingAccelerationStructurePostbuildInfo {
            list: this as u64,
            dest_buffer: d.DestBuffer,
            info_type: d.InfoType,
            sources: U64s::from_slice(&srcs),
        });
        rec(this, move |s| {
            if let Err(e) = s.l.emit_accel_postbuild(&d, &srcs) {
                s.error(E_FAIL, format_args!("EmitRaytracingAccelerationStructurePostbuildInfo(type {}, n={num_sources}): {e}", d.InfoType));
            }
        });
    }
}

unsafe extern "win64" fn copy_raytracing_acceleration_structure(this: PL, dest: u64, source: u64, mode: u32) {
    tr!(Call::CopyRaytracingAccelerationStructure { list: this as u64, dest, source, mode });
    rec(this, move |s| {
        if let Err(e) = s.l.copy_accel(dest, source, mode, 0) {
            s.error(E_FAIL, format_args!("CopyRaytracingAccelerationStructure({dest:#x} <- {source:#x}, mode {mode}): {e}"));
        }
    });
}

unsafe extern "win64" fn set_pipeline_state1(this: PL, state_object: *mut c_void) {
    tr!(Call::SetPipelineState1 { list: this as u64, state_object: state_object as u64 });
    if state_object.is_null() {
        invalid(this, "SetPipelineState1: null state object");
        return;
    }
    let Some(so) = super::pso::state_object_from_ptr(state_object) else {
        invalid(this, format!("SetPipelineState1: foreign state object {state_object:?}"));
        return;
    };
    let so = so.clone();
    if so.pipeline.as_ref().is_some_and(|p| p.native_shader().is_some()) {
        Obj::get(this).mark_native();
    }
    rec(this, move |s| s.l.set_raytracing_pipeline(so));
}

unsafe extern "win64" fn dispatch_rays(this: PL, desc: *const d3d12_metal::rt::pipeline::DispatchRaysDesc) {
    if desc.is_null() {
        invalid(this, "DispatchRays: null desc");
        return;
    }
    let d = std::ptr::read_unaligned(desc);
    tr!(Call::DispatchRays {
        list: this as u64,
        width: d.Width,
        height: d.Height,
        depth: d.Depth,
        desc: tr::raw(&d),
    });
    rec(this, move |s| {
        if let Err(e) = s.l.dispatch_rays(&d) {
            s.error(E_FAIL, format_args!("DispatchRays({}x{}x{}): {e}", d.Width, d.Height, d.Depth));
        }
    });
}

/// Pure-integer leaf D3D12 command list COM methods (<= 8 integer args, no XMM args,
/// never re-enter guest code) eligible for `DF_PLAIN` direct calls.
pub(crate) fn plain_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        vec![
            set_name_list as *const () as usize,
            get_type as *const () as usize,
            close as *const () as usize,
            reset as *const () as usize,
            clear_state as *const () as usize,
            resource_barrier as *const () as usize,
            clear_render_target_view as *const () as usize,
            om_set_render_targets as *const () as usize,
            copy_buffer_region as *const () as usize,
            copy_texture_region as *const () as usize,
            copy_resource as *const () as usize,
            rs_set_viewports as *const () as usize,
            rs_set_scissor_rects as *const () as usize,
            ia_set_primitive_topology as *const () as usize,
            om_set_blend_factor as *const () as usize,
            om_set_stencil_ref as *const () as usize,
            om_set_front_and_back_stencil_ref as *const () as usize,
            set_descriptor_heaps as *const () as usize,
            set_pipeline_state as *const () as usize,
            set_compute_root_signature as *const () as usize,
            set_graphics_root_signature as *const () as usize,
            set_compute_root_descriptor_table as *const () as usize,
            set_graphics_root_descriptor_table as *const () as usize,
            set_compute_root_constant as *const () as usize,
            set_graphics_root_constant as *const () as usize,
            set_compute_root_constants as *const () as usize,
            set_graphics_root_constants as *const () as usize,
            set_compute_root_cbv as *const () as usize,
            set_graphics_root_cbv as *const () as usize,
            set_compute_root_srv as *const () as usize,
            set_graphics_root_srv as *const () as usize,
            set_compute_root_uav as *const () as usize,
            set_graphics_root_uav as *const () as usize,
            dispatch as *const () as usize,
            draw_instanced as *const () as usize,
            draw_indexed_instanced as *const () as usize,
            execute_indirect as *const () as usize,
            clear_uav_uint as *const () as usize,
            clear_uav_float as *const () as usize,
            discard_resource as *const () as usize,
            resolve_subresource as *const () as usize,
            dispatch_mesh as *const () as usize,
            ia_set_vertex_buffers as *const () as usize,
            ia_set_index_buffer as *const () as usize,
            set_sample_positions as *const () as usize,
            begin_query as *const () as usize,
            end_query as *const () as usize,
            resolve_query_data as *const () as usize,
            set_predication as *const () as usize,
            set_marker as *const () as usize,
            begin_event as *const () as usize,
            end_event as *const () as usize,
            build_raytracing_acceleration_structure as *const () as usize,
            emit_raytracing_acceleration_structure_postbuild_info as *const () as usize,
            copy_raytracing_acceleration_structure as *const () as usize,
            set_pipeline_state1 as *const () as usize,
            dispatch_rays as *const () as usize,
        ]
        .into_boxed_slice()
    })
}

/// Pure-host leaf `ID3D12GraphicsCommandList` COM methods using `win64_bridge!`
/// (16 raw `u64` slots + 4 `f64` XMM slots on aarch64, never re-enter guest code)
/// eligible for `DF_PLAIN | DF_PLAIN_XMM | DF_PLAIN_STACK`.
pub(crate) fn plain_xmm_stack_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        vec![
            crate::bridge_entry!(clear_depth_stencil_view) as usize,
            crate::bridge_entry!(om_set_depth_bounds) as usize,
        ]
        .into_boxed_slice()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_clear_proof_uses_original_arguments_and_preserves_descriptor() {
        use d3d12_metal::metal::cmdlist::{view_flags, TargetView};
        let mut storage = [0u64; 5];
        let ptr = unsafe { storage.as_mut_ptr().cast::<u8>().add(1).cast::<TargetView>() };
        let v = TargetView { flags: view_flags::IS_DSV, ..TargetView::NULL };
        unsafe { ptr.write_unaligned(v) };
        let handle = ptr as usize;
        let null = std::ptr::null();
        unsafe {
            assert_ne!(read_clear_dsv(handle, 5, 0, null).flags, v.flags);
            assert_ne!(read_clear_dsv(handle, 1, 1, null).flags, v.flags);
            assert_eq!(read_clear_dsv(handle, 1, 0, null).flags, v.flags);
            assert_eq!(read_clear_dsv(handle, 3, 0, null).flags, v.flags);
            assert_eq!(read_target(handle).flags, v.flags);
        }
    }

    #[test]
    fn ia_set_vertex_buffers_ignores_null_clears_past_max_slots_but_flags_nonnull() {
        const MAX: usize = d3d12_metal::metal::pipeline::MAX_VERTEX_SLOTS as usize;
        assert!(!is_unsupported_nonnull_vb_slot(0, MAX, (0x1000, 64, 16)));
        assert!(!is_unsupported_nonnull_vb_slot((MAX - 1) as u32, MAX, (0x1000, 64, 16)));
        // Null/empty clears past MAX_VERTEX_SLOTS (e.g. IASetVertexBuffers(0, 32, NULL)) are no-ops.
        assert!(!is_unsupported_nonnull_vb_slot(MAX as u32, MAX, (0, 0, 0)));
        assert!(!is_unsupported_nonnull_vb_slot(31, MAX, (0, 0, 16)));
        // Non-null vertex buffers past MAX_VERTEX_SLOTS must still warn honestly.
        assert!(is_unsupported_nonnull_vb_slot(MAX as u32, MAX, (0x1000, 64, 16)));
        assert!(is_unsupported_nonnull_vb_slot(31, MAX, (0, 64, 16)));
    }

    #[test]
    fn set_sample_positions_com_slot_and_helper_roundtrip() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        unsafe {
            let mut alloc: *mut c_void = std::ptr::null_mut();
            let hr = queue::create_allocator(0, &IID_ID3D12CommandAllocator, &mut alloc);
            assert_eq!(hr, S_OK);
            let mut list: *mut c_void = std::ptr::null_mut();
            let hr = create(0, alloc, std::ptr::null_mut(), &IID_ID3D12GraphicsCommandList1, &mut list);
            assert_eq!(hr, S_OK);

            // Unaligned buffer holding 4 D3D12_SAMPLE_POSITION entries at byte offset +1.
            let mut unaligned = [0u8; 9];
            let raw = [
                SamplePosition { x: -8, y: -8 },
                SamplePosition { x: -4, y: 4 },
                SamplePosition { x: 0, y: 0 },
                SamplePosition { x: 7, y: 7 },
            ];
            std::ptr::copy_nonoverlapping(
                raw.as_ptr() as *const u8,
                unaligned.as_mut_ptr().add(1),
                8,
            );
            // Invoke via COM vtable slot 63 (ID3D12GraphicsCommandList1::SetSamplePositions).
            let vt = std::ptr::read_unaligned(list as *const *const usize);
            let set_sp: unsafe extern "win64" fn(*mut c_void, u32, u32, *const SamplePosition) =
                std::mem::transmute(std::ptr::read_unaligned(vt.add(63)));
            set_sp(list, 4, 1, unaligned.as_ptr().add(1) as *const SamplePosition);
            // Close flushes pending batch to the CS thread; cs::flush waits for replay.
            let close_fn: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(std::ptr::read_unaligned(vt.add(9)));
            assert_eq!(close_fn(list), S_OK);
            cs::flush();

            let cl = from_ptr(list).unwrap();
            let got = cl.state.lock().unwrap().l.sample_positions();
            assert_eq!(
                got,
                vec![(0.0, 0.0), (0.25, 0.75), (0.5, 0.5), (15.0 / 16.0, 15.0 / 16.0)]
            );

            // Reset command list and clear sample positions via pub(crate) helper.
            let reset_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT =
                std::mem::transmute(std::ptr::read_unaligned(vt.add(10)));
            assert_eq!(reset_fn(list, alloc, std::ptr::null_mut()), S_OK);
            cmd_set_sample_positions(list, 2, 1, raw.as_ptr());
            assert_eq!(close_fn(list), S_OK);
            cs::flush();
            assert_eq!(
                cl.state.lock().unwrap().l.sample_positions(),
                vec![(0.0, 0.0), (0.25, 0.75)]
            );

            assert_eq!(reset_fn(list, alloc, std::ptr::null_mut()), S_OK);
            cmd_set_sample_positions(list, 0, 0, std::ptr::null());
            assert_eq!(close_fn(list), S_OK);
            cs::flush();
            assert!(cl.state.lock().unwrap().l.sample_positions().is_empty());

            com_release(list);
            com_release(alloc);
        }
    }

    #[test]
    fn launch_cubin_propagates_backend_failure() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        unsafe {
            assert!(launch_cubin(std::ptr::null_mut(), 1, [1, 1, 1], &[]).is_err());

            let mut alloc: *mut c_void = std::ptr::null_mut();
            assert_eq!(queue::create_allocator(0, &IID_ID3D12CommandAllocator, &mut alloc), S_OK);
            let mut list: *mut c_void = std::ptr::null_mut();
            assert_eq!(create(0, alloc, std::ptr::null_mut(), &IID_ID3D12GraphicsCommandList, &mut list), S_OK);

            // Unknown cubin handle must return Err synchronously and set `cubin_failed`
            // without poisoning the command list for MetalFX fallback.
            assert!(launch_cubin(list, 0xdead_beef, [1, 1, 1], &[]).is_err());
            assert!(take_cubin_failed(list));
            assert!(!take_cubin_failed(list));

            // Oversized spilled-shared-memory pool (> MAX_SPILLED_SMEM_POOL_BYTES) must also fail.
            let ptx = ".version 8.3\n.target sm_89\n.address_size 64\n.visible .entry e() { .shared .b8 s[40960]; st.shared.u8 [s], 0; ret; }\n";
            let h = cubin_create_shader(ptx.as_bytes(), [32, 1, 1], Some("e"), 0).unwrap();
            assert!(launch_cubin(list, h, [16384, 1, 1], &[]).is_err());
            assert!(take_cubin_failed(list));
            assert!(cubin_destroy_shader(h));

            // Closing remains valid; launching on a closed list fails and sets the flag.
            assert_eq!(close_list(list), S_OK);
            assert!(launch_cubin(list, 0xdead_beef, [1, 1, 1], &[]).is_err());
            assert!(take_cubin_failed(list));

            com_release(list);
            com_release(alloc);
        }
    }
}


