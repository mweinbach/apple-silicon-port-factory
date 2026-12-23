//! Graphics & mesh state setters, lazy `OMSetRenderTargets` render-pass open,
//! direct draws, geometry-shader emulation, and `DispatchMesh`.

mod geometry;
mod ordered;
mod vertex;
pub(super) use vertex::VertexArgs;

use super::opts::rp_discard;
use super::state::{
    available_slices, layered, view_flags, ClearKind, DirectBind, DrawOp, DrawSeg, DrawSegExact,
    DynSnapshot, Encoder, PendingClear, TargetView, GFX_DIRTY_ALL, GFX_DIRTY_BLEND,
    GFX_DIRTY_DEPTH_BOUNDS, GFX_DIRTY_PSO, GFX_DIRTY_SCISSORS, GFX_DIRTY_SHARED, GFX_DIRTY_STENCIL,
    GFX_DIRTY_VIEWPORTS, PRE_RASTER,
};
use super::CommandList;
use dxil_metal::runtime::{
    ARGUMENT_BUFFER_BIND_POINT, ARGUMENT_BUFFER_DRAW_ARGUMENTS_BIND_POINT,
    ARGUMENT_BUFFER_HULL_DOMAIN_BIND_POINT, ARGUMENT_BUFFER_UNIFORMS_BIND_POINT,
    DESCRIPTOR_HEAP_BIND_POINT, NON_INDEXED_DRAW, SAMPLER_HEAP_BIND_POINT,
    VERTEX_BUFFER_BIND_POINT,
};
use crate::metal::binding;
use crate::metal::encstats as stats;
use crate::metal::gpunan;
use crate::metal::indirect::{self, IndirectLayout, KernelParams, Work};
use crate::metal::passtiming as pt;
use crate::metal::pipeline::{GraphicsPipeline, NativeDepth, READS_BUF, READS_TEX};
use crate::metal::resource::{MtlTexture, Resource};
use crate::types::Rect;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTL4ArgumentTable, MTL4CommandEncoder, MTL4ComputeCommandEncoder, MTL4RenderCommandEncoder,
    MTL4VisibilityOptions,
    MTL4RenderPassDescriptor, MTLClearColor, MTLLoadAction, MTLPixelFormat, MTLPrimitiveType,
    MTLRenderStages, MTLSamplePosition, MTLScissorRect, MTLSize, MTLStages, MTLStoreAction,
    MTLTexture, MTLTextureType, MTLViewport,
};
use std::sync::Arc;

/// Maximum programmable sample coordinate representable on a 4-bit subpixel grid (`15 / 16`),
/// strictly inside Metal's `[0.0, 1.0)` range.
const MAX_METAL_SAMPLE_POS: f32 = 15.0 / 16.0;

/// Convert a D3D12 / NRI signed 4-bit subpixel sample position (`[-8, 7]` in
/// 1/16th pixel units relative to pixel center) to Metal's `[0.0, 1.0)` space
/// (`coord / 16.0 + 0.5`).
#[inline]
pub fn d3d12_sample_position_to_metal(x: i8, y: i8) -> (f32, f32) {
    (
        (x.clamp(-8, 7) as f32) / 16.0 + 0.5,
        (y.clamp(-8, 7) as f32) / 16.0 + 0.5,
    )
}

#[inline]
fn sanitize_metal_sample_position(x: f32, y: f32) -> MTLSamplePosition {
    let clamp = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, MAX_METAL_SAMPLE_POS)
        } else {
            0.5
        }
    };
    MTLSamplePosition { x: clamp(x), y: clamp(y) }
}

#[inline]
fn effective_gfx_depth(p: &GraphicsPipeline) -> NativeDepth {
    if p.admits_native() || !crate::metal::native::compat_relaxed_placements() {
        p.native_depth
    } else {
        NativeDepth::Other
    }
}

#[inline]
fn effective_mesh_depth(p: &crate::mesh::MeshPipeline) -> NativeDepth {
    if p.admits_native() || !crate::metal::native::compat_relaxed_placements() {
        p.native_depth
    } else {
        NativeDepth::Other
    }
}

impl super::GfxState {
    fn native_depth(&self) -> NativeDepth {
        self.depth_binding(None).map_or(NativeDepth::Other, |(state, _, _)| state)
    }

    pub(super) fn depth_binding(
        &self,
        captured: Option<&GraphicsPipeline>,
    ) -> Option<(NativeDepth, u32, u32)> {
        if let Some(p) = captured.or(self.pso.as_deref()) {
            Some((effective_gfx_depth(p), p.dsv_format, p.sample_count))
        } else {
            self.mesh.as_ref().map(|p| (effective_mesh_depth(p), p.dsv_format, p.sample_count))
        }
    }

    // Admission and encoding must agree about which DSV touches real heap
    // storage. The caller holds the bound target resources live while recording.
    pub(super) unsafe fn transient_dsv(
        &self,
        captured: Option<&GraphicsPipeline>,
    ) -> Result<Option<TargetView>, String> {
        let Some(v) = self.dsv.filter(|v| v.resource != 0) else { return Ok(None) };
        let Some((NativeDepth::Unused, format, samples)) = self.depth_binding(captured) else {
            return Ok(None);
        };
        let r = &*(v.resource as *const Resource);
        let Some(heap) = r.placed_in.as_ref() else { return Ok(None) };
        if let Err(reason) = v.check_depth(r, format, samples) {
            return Err(format!(
                "invalid inactive depth/stencil view for native pipeline ({reason}) {} pipeline_format={format} samples={samples} draw_dsv={v:?} resource={r:p} desc={:?} metal_format={} heap={:p} span={:#x}..{:#x} rejected_draw_actions=none",
                self.depth_identity(captured), r.desc, r.mtl_format.0, Arc::as_ptr(heap),
                r.placed_span.0, r.placed_span.1,
            ));
        }
        Ok(Some(v))
    }
}

impl CommandList {
    /// Native fetches require real IA bindings. The reference path can synthesize
    /// a constant zero slot and the indirect expanders can substitute static views
    /// for a null per-command view. Neither is a validated native input contract.
    #[inline]
    pub(super) fn validate_native_draw(
        &self,
        indexed: bool,
        changes_views: bool,
    ) -> Result<(), String> {
        let Some(p) = &self.gfx.pso else { return Ok(()) };
        // Geometry validates topology and restart separately, but still requires
        // real views, compatible targets and every declared vertex buffer.
        if !p.vs.producer.is_native() {
            return Ok(());
        }
        if changes_views {
            return Err(
                "native ExecuteIndirect does not support per-command vertex/index views".into()
            );
        }
        let topology = self.gfx.topology;
        if let Some(tess) = &p.tess_emu {
            tess.check_patch_size(topology)?;
        } else if p.gs_emu.is_none()
            && (!crate::topology::compatible(topology, p.topology_type)
                || !crate::topology::topology(topology).is_some_and(|t| t.is_native()))
        {
            return Err(format!("incompatible native draw topology {topology}"));
        }
        if indexed {
            let (address, size, format) =
                self.gfx.ib.ok_or("native indexed draw needs an index buffer")?;
            if address == 0 || size == 0 {
                return Err("native indexed draw needs a bound index buffer".into());
            }
            if p.gs_emu.is_none() && p.tess_emu.is_none() {
                if self.expand_ordered_draw(true)? {
                    if topology == crate::topology::d3d::TRIANGLESTRIP && p.strip_cut != 0 {
                        return Err("expanded ordered strips do not support index restart".into());
                    }
                } else if !crate::topology::strip_cut_matches(p.strip_cut, format, topology) {
                    return Err("native indexed strip cut differs from Metal restart".into());
                }
            }
        }
        let views = self.gfx.viewports.len();
        if !(1..=16).contains(&views) || self.gfx.scissors.len().max(1) != views {
            return Err("native draw needs 1..16 viewports and matching scissors".into());
        }
        // The reference render pass can skip an unrepresentable sample pattern.
        // Decline before recording direct work or queueing an indirect segment.
        let samples = self.gfx.sample_positions.len();
        if samples != 0
            && (!matches!(samples, 2 | 4 | 8)
                || samples != p.sample_count as usize
                || !crate::metal::device()
                    .is_some_and(|d| d.supports_programmable_sample_positions()))
        {
            return Err("native draw cannot apply these sample positions".into());
        }
        let multisampled = |v: &TargetView| {
            v.ty == MTLTextureType::Type2DMultisample.0 as u32
                || v.ty == MTLTextureType::Type2DMultisampleArray.0 as u32
        };
        if p.sample_count > 1
            || self
                .gfx
                .rtvs
                .iter()
                .chain(self.gfx.dsv.iter())
                .any(|v| v.resource != 0 && (v.slices != 1 || multisampled(v)))
        {
            let (rtvs, n) = self.effective_rtvs();
            let rtvs = &rtvs[..n];
            // SAFETY: As in draw_encoder_for, bound target descriptors refer to
            // live resources through this draw. Check the effective pass before
            // deferred ICB recording can change which PSO is bound.
            let layers = unsafe { Self::draw_pass_layers(rtvs, self.gfx.dsv) };
            for v in rtvs.iter().chain(self.gfx.dsv.iter()).filter(|v| v.resource != 0) {
                if v.slices as usize != layers {
                    return Err("native draw needs compatible layered target views".into());
                }
                let r = unsafe { &*(v.resource as *const Resource) };
                if r.desc.SampleCount.max(1) != p.sample_count {
                    return Err("native draw target sample count differs from pipeline".into());
                }
            }
        }
        let mut slots = p.vertex_slots;
        while slots != 0 {
            let slot = slots.trailing_zeros() as usize;
            slots &= slots - 1;
            let (addr, size, _) = self.gfx.vbs[slot];
            if addr == 0 || size == 0 {
                return Err(format!("native draw requires a bound vertex buffer at slot {slot}"));
            }
        }
        Ok(())
    }

    /// Record per-draw stage read/HK/exact-bind metadata on the open render pass
    /// (called before `render_mid_barrier` and UAV dirty flagging).
    pub(super) fn record_gfx_draw_pre_barrier(
        &mut self,
        p: &GraphicsPipeline,
        eff_reads: u8,
        writes_uav: bool,
        uav_indirect: bool,
    ) {
        self.rp_sync.enc_pre_raster_reads |= eff_reads;
        self.rp_sync.enc_pre_raster_srv_uav_reads |= self.gfx_pso_srv_uav_pre_raster_reads(p);
        self.rp_sync.enc_ps_reads |= p.ps_read_classes;
        self.rp_sync.enc_ps_srv_uav_reads |= p.ps_srv_uav_classes;
        if self.hk_any_active() {
            let (pre_hk, ps_hk, pre_unb_hk, ps_unb_hk) = self.gfx_pso_stage_hk(p);
            self.rp_sync.enc_pre_raster_hk |= pre_hk;
            self.rp_sync.enc_ps_hk |= ps_hk;
            if !self.opts.opt_gfx_desc_table_exact {
                self.rp_sync.enc_pre_raster_unb_hk |= pre_unb_hk | pre_hk;
                self.rp_sync.enc_ps_unb_hk |= ps_unb_hk | ps_hk;
            }
        }
        self.rp_sync.enc_uav_used |= writes_uav || p.uses_uav;
        if self.opts.opt_gfx_desc_table_exact {
            if self.rp_sync.cur_draw_exact_valid {
                self.commit_cur_draw_exact_to_enc();
            } else {
                self.commit_gfx_bind_cache_to_enc(p);
            }
        }
        if writes_uav && self.opts.opt_rp_split_exact_keep {
            self.commit_gfx_bind_cache_uav_writes(uav_indirect);
        }
    }

    /// Update open render-pass UAV write state after a graphics/mesh/emulated draw.
    #[inline]
    pub(super) fn record_gfx_draw_uav_writes(
        &mut self,
        writes_uav: bool,
        pre_writes_uav: bool,
        ps_writes_uav: bool,
        pre_stages: MTLStages,
    ) {
        self.gfx.pass_uav |= writes_uav;
        if writes_uav {
            self.bar.uav_gfx_dirty = true;
            self.bar.enc_had_uav_gfx = true;
            if pre_writes_uav {
                self.rp_sync.enc_uav_write_stages |= pre_stages;
            }
            if ps_writes_uav {
                self.rp_sync.enc_uav_write_stages |= MTLStages::Fragment;
            }
            self.disc_unmark(0);
        }
    }

    /// Check whether a direct draw in an active ICB batch must split for a pass UAV hazard.
    fn check_batched_draw_uav_hazard(&mut self, indexed: bool) -> bool {
        self.gfx.pass_uav_hazard
            && self.gfx.pso.clone().is_some_and(|p| {
                let w = self.gfx_pso_writes_uav(&p);
                if self.opts.opt_rp_split_exact_keep {
                    if !(w || p.uses_uav) {
                        false
                    } else {
                        self.resolve_gfx_binds_cached(
                            &p,
                            indexed,
                            false,
                            false,
                            false,
                            false,
                            Some(&[]),
                            true,
                            w && self.opts.opt_rp_split_exact_keep,
                        );
                        self.gfx_cached_overlaps_pass_hazard(false)
                    }
                } else {
                    w
                }
            })
    }

    /// `SetPipelineState` with a graphics PSO.
    pub fn set_graphics_pipeline(&mut self, p: Arc<GraphicsPipeline>) {
        if gpunan::is_capturing() {
            self.diag_last_kind = "gfx";
            self.diag_last_key = p.ps.as_ref().map_or(p.vs.key as u64, |ps| ps.key as u64);
            self.diag_last_vs_key = p.vs.key as u64;
        }
        if self.gfx.pso.as_ref().is_some_and(|c| Arc::ptr_eq(c, &p)) {
            return;
        }
        if self.gfx.pso.as_ref().is_none_or(|c| {
            c.rtv_formats != p.rtv_formats || effective_gfx_depth(c) != effective_gfx_depth(&p)
        }) {
            self.gfx.targets_clean = false;
        }
        self.gfx.pso = Some(p);
        self.gfx.mesh = None;
        self.gfx.dirty |= GFX_DIRTY_PSO;
    }

    /// `SetPipelineState` with a mesh-shader PSO.
    pub fn set_mesh_pipeline(&mut self, p: Arc<crate::mesh::MeshPipeline>) {
        if gpunan::is_capturing() {
            self.diag_last_kind = "mesh";
            self.diag_last_key = 0;
            self.diag_last_vs_key = 0;
        }
        if self.gfx.mesh.as_ref().is_some_and(|c| Arc::ptr_eq(c, &p)) {
            return;
        }
        if self.gfx.mesh.as_ref().is_none_or(|c| {
            c.rtv_formats != p.rtv_formats || effective_mesh_depth(c) != effective_mesh_depth(&p)
        }) {
            self.gfx.targets_clean = false;
        }
        self.gfx.mesh = Some(p);
        self.gfx.pso = None;
        self.gfx.dirty |= GFX_DIRTY_PSO;
    }

    /// `OMSetRenderTargets`: a draw after this opens a new render pass.
    pub fn set_render_targets(&mut self, rtvs: Vec<TargetView>, dsv: Option<TargetView>) {
        let same = Self::same_targets(&self.gfx.rtvs, self.gfx.dsv, &rtvs, dsv);
        if !same && !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(true);
        }
        self.depth_origin = None;
        self.gfx.rtvs = rtvs;
        self.gfx.dsv = dsv;
        if !same {
            self.gfx.targets_clean = false;
            if self.gfx.draw_pass {
                if self.opts.opt_rp_split_exact_keep {
                    self.gfx.had_target_rebind = true;
                } else {
                    self.end_encoder();
                }
            }
        }
    }

    pub fn set_viewports(&mut self, v: Vec<MTLViewport>) {
        self.gfx.viewports = v;
        self.gfx.dirty |= GFX_DIRTY_VIEWPORTS;
    }

    /// Set D3D12 viewports without exposing `objc2_metal::MTLViewport` to callers.
    pub fn set_viewports_d3d(&mut self, viewports: &[crate::types::Viewport]) {
        let m = viewports
            .iter()
            .map(|v| MTLViewport {
                originX: v.x as f64,
                originY: v.y as f64,
                width: v.w as f64,
                height: v.h as f64,
                znear: v.min_depth as f64,
                zfar: v.max_depth as f64,
            })
            .collect();
        self.set_viewports(m);
    }

    /// Set viewports from raw `(x, y, width, height, min_depth, max_depth)` tuples.
    pub fn set_viewports_raw(&mut self, viewports: &[(f32, f32, f32, f32, f32, f32)]) {
        let m = viewports
            .iter()
            .map(|&(x, y, w, h, znear, zfar)| MTLViewport {
                originX: x as f64,
                originY: y as f64,
                width: w as f64,
                height: h as f64,
                znear: znear as f64,
                zfar: zfar as f64,
            })
            .collect();
        self.set_viewports(m);
    }

    pub fn set_scissors(&mut self, r: Vec<Rect>) {
        self.gfx.scissors = r;
        self.gfx.dirty |= GFX_DIRTY_SCISSORS;
    }

    pub fn set_blend_factor(&mut self, f: [f32; 4]) {
        self.gfx.blend_factor = f;
        self.gfx.dirty |= GFX_DIRTY_BLEND;
    }

    pub fn set_stencil_ref(&mut self, r: u32) {
        self.gfx.stencil_ref = r;
        self.gfx.stencil_back_ref = r;
        self.gfx.dirty |= GFX_DIRTY_STENCIL;
    }

    pub fn set_front_and_back_stencil_ref(&mut self, front: u32, back: u32) {
        self.gfx.stencil_ref = front;
        self.gfx.stencil_back_ref = back;
        self.gfx.dirty |= GFX_DIRTY_STENCIL;
    }

    pub fn set_depth_bounds(&mut self, min: f32, max: f32) {
        self.gfx.depth_bounds = (min, max);
        self.gfx.dirty |= GFX_DIRTY_DEPTH_BOUNDS;
    }

    /// `ID3D12GraphicsCommandList1::SetSamplePositions`: configure programmable MSAA
    /// sample positions in Metal `[0.0, 1.0)` pixel coordinates (empty slice disables
    /// custom sample positions and restores hardware defaults).
    ///
    /// Because Metal binds sample positions on `MTL4RenderPassDescriptor`, changing them
    /// while a render pass is already open splits the pass so subsequent draws use the
    /// new positions without losing prior attachment contents (`MTLStoreAction::Store` +
    /// `MTLLoadAction::Load`).
    pub fn set_sample_positions(&mut self, samples: &[(f32, f32)]) {
        let count = samples.len().min(16);
        let mut next: Vec<MTLSamplePosition> = Vec::with_capacity(count);
        for &(x, y) in &samples[..count] {
            next.push(sanitize_metal_sample_position(x, y));
        }
        if self.gfx.sample_positions == next {
            return;
        }
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(true);
        }
        if matches!(self.enc, Encoder::Render(_)) {
            self.end_encoder();
        }
        self.gfx.sample_positions = next;
    }

    /// Currently configured programmable sample positions in Metal `[0.0, 1.0)` space
    /// (empty when hardware defaults are active).
    pub fn sample_positions(&self) -> Vec<(f32, f32)> {
        self.gfx.sample_positions.iter().map(|p| (p.x, p.y)).collect()
    }

    /// `DiscardResource`: the contents become undefined, so the next render
    /// pass attaching the resource may skip loading it (LoadAction DontCare,
    /// with `AW2_RP_DISCARD=1`; the counters run either way). Only
    /// whole-resource discards of textures are marked (`region` = (NumRects,
    /// FirstSubresource, NumSubresources)). A mark is dropped by any later
    /// write to the resource (clears, copies, resolves, upscales, UAV writes
    /// by dispatches or UAV-writing draws) and consumed by the next pass
    /// attaching it.
    pub fn discard_resource(&mut self, r: &Resource, region: Option<(u32, u32, u32)>) {
        self.flush_icb_prepass_if_pending();
        self.placed_access(r);
        stats::inc(&stats::c::disc_call);
        if r.texture().is_none() {
            return;
        }
        let whole = match region {
            None => true,
            Some((rects, first, count)) => {
                rects == 0 && first == 0 && count >= r.desc.subresource_count()
            }
        };
        if !whole {
            return;
        }
        let key = r as *const Resource as usize;
        // Attached to the open pass: draws after the discard keep their output.
        let attached = self.gfx.draw_pass
            && (self.active_rtvs().iter().any(|v| v.resource == key)
                || self.active_dsv().is_some_and(|v| v.resource == key));
        if attached || self.bar.pass_targets.contains(&key) {
            return;
        }
        stats::inc(&stats::c::disc_whole);
        if !self.clears.discards.contains(&key) {
            self.gfx.targets_clean = false;
            self.clears.discards.push(key);
        }
    }

    /// Drop the discard mark of resource `r` (0: all marks, for writes to
    /// unknown resources).
    #[inline]
    pub(super) fn disc_unmark(&mut self, r: usize) {
        if self.clears.discards.is_empty() {
            return;
        }
        if r == 0 {
            self.clears.discards.clear();
        } else {
            self.clears.discards.retain(|&d| d != r);
        }
    }

    /// Whether an attachment load of discarded resource `r` becomes
    /// DontCare (counts `disc_hit` / `disc_dc` per attachment plane).
    fn disc_load(&self, r: usize) -> bool {
        if !self.clears.discards.contains(&r) {
            return false;
        }
        stats::inc(&stats::c::disc_hit);
        let on = rp_discard();
        if on {
            stats::inc(&stats::c::disc_dc);
        }
        on
    }

    /// Compute the Metal `renderTargetArrayLength` for the attachments of a
    /// draw pass (`1` = standard single-slice render pass, `> 1` = layered
    /// render pass enabling `SV_RenderTargetArrayIndex` writes across slices).
    unsafe fn draw_pass_layers(rtvs: &[TargetView], dsv: Option<TargetView>) -> usize {
        let any_multi_slice = rtvs.iter().any(|v| v.resource != 0 && v.slices > 1)
            || dsv.is_some_and(|v| v.resource != 0 && v.slices > 1);
        if !any_multi_slice {
            return 1;
        }
        let mut layers = usize::MAX;
        for v in rtvs.iter().chain(dsv.iter()).filter(|v| v.resource != 0) {
            let r = &*(v.resource as *const Resource);
            let Some(t) = r.texture() else {
                return 1;
            };
            if !layered(t) {
                return 1;
            }
            // Metal requires `depthPlane == 0` when `renderTargetArrayLength > 1`
            // and does not support depth-plane sub-views on `Type3D` textures.
            if t.textureType() == MTLTextureType::Type3D && v.first_slice > 0 {
                return 1;
            }
            let avail = available_slices(t, v.mip as usize, v.first_slice as usize);
            let req = (v.slices.max(1) as usize).min(avail);
            layers = layers.min(req);
        }
        if layers == usize::MAX || layers < 1 {
            1
        } else {
            layers
        }
    }

    /// True if every slice in `[v.first_slice .. v.first_slice + pass_layers)`
    /// has a pending clear matching `(v, dsv)` with identical clear values, so
    /// the entire attachment clear can fold into `MTLLoadAction::Clear`.
    fn can_fold_clear(&self, v: &TargetView, dsv: bool, pass_layers: usize) -> bool {
        if v.resource == 0 {
            return false;
        }
        if pass_layers <= 1 {
            return v.slices <= 1
                && self.clears.pending_clears.iter().any(|p| p.same_key(v, dsv));
        }
        if pass_layers != v.slices.max(1) as usize {
            return false;
        }
        let count = pass_layers as u32;
        let first = v.first_slice;
        let mut kind: Option<ClearKind> = None;
        for s in 0..count {
            let Some(p) = self
                .clears
                .pending_clears
                .iter()
                .find(|p| p.matches_slice(v, dsv, first + s))
            else {
                return false;
            };
            match kind {
                None => kind = Some(p.kind),
                Some(k) if k.same_value(&p.kind) => {}
                Some(_) => return false,
            }
        }
        kind.is_some()
    }

    /// Take the pending clear(s) for attachment `v` across `pass_layers`
    /// slices, if foldable. For layered passes, removes all `pass_layers`
    /// per-slice entries so none remain in `pending_clears` to overwrite slices
    /// after the draw pass closes.
    fn take_clear(&mut self, v: &TargetView, dsv: bool, pass_layers: usize) -> Option<ClearKind> {
        if pass_layers <= 1 {
            if v.slices > 1 {
                return None;
            }
            let i = self.clears.pending_clears.iter().position(|p| p.same_key(v, dsv))?;
            stats::inc(&stats::c::clear_folded);
            return Some(self.clears.pending_clears.remove(i).kind);
        }
        if !self.can_fold_clear(v, dsv, pass_layers) {
            return None;
        }
        let first = v.first_slice;
        let end = first.saturating_add(pass_layers as u32);
        let mut kind: Option<ClearKind> = None;
        let mut removed = 0u64;
        self.clears.pending_clears.retain(|p| {
            let in_range = p.view.first_slice >= first
                && p.view.first_slice < end
                && p.matches_slice(v, dsv, p.view.first_slice);
            if in_range {
                if kind.is_none() {
                    kind = Some(p.kind);
                }
                removed += 1;
                false
            } else {
                true
            }
        });
        if removed > 0 {
            stats::add(&stats::c::clear_folded, removed);
        }
        kind
    }

    #[cfg(test)]
    pub(super) unsafe fn draw_encoder(
        &mut self,
    ) -> Result<(Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>, (usize, usize)), String> {
        self.draw_encoder_for(0)
    }

    const NULL_TARGET_VIEW: TargetView = TargetView {
        resource: 0,
        format: 0,
        mip: 0,
        plane: 0,
        first_slice: 0,
        slices: 0,
        ty: 0,
        flags: 0,
    };

    /// Mask `rtvs` to only color attachment slots declared non-`Invalid` by `pso_rtvs`
    /// into a stack buffer (up to 8 D3D12 color attachments — zero heap allocation).
    ///
    /// In D3D12, `OMSetRenderTargets` may bind more RTVs than a subsequent PSO writes
    /// (excess slots are silently untouched). Metal 4 validation (`MTL_DEBUG_LAYER=1`)
    /// aborts if a framebuffer attaches a non-nil color texture where the active pipeline's
    /// `colorAttachments[i].pixelFormat` is `MTLPixelFormatInvalid`.
    pub(super) fn mask_rtvs_for_formats(
        rtvs: &[TargetView],
        pso_rtvs: &[u32],
    ) -> ([TargetView; 8], usize) {
        let mut out = [Self::NULL_TARGET_VIEW; 8];
        let n = rtvs.len().min(8);
        for (i, v) in rtvs.iter().take(n).enumerate() {
            let valid = pso_rtvs
                .get(i)
                .copied()
                .is_some_and(|f| crate::format::info(f).mtl != MTLPixelFormat::Invalid);
            if valid {
                out[i] = *v;
            }
        }
        (out, n)
    }

    /// Active RTVs masked against `pso_rtv_override` (if provided) or the currently bound
    /// graphics/mesh PSO's `rtv_formats` into a stack buffer (zero heap allocation on the
    /// hot per-draw path). When neither is set, returns `self.gfx.rtvs` unmasked.
    pub(super) fn effective_rtvs_for(
        &self,
        pso_rtv_override: Option<&[u32]>,
    ) -> ([TargetView; 8], usize) {
        let pso_rtvs: Option<&[u32]> = pso_rtv_override.or_else(|| {
            self.gfx
                .pso
                .as_ref()
                .map(|p| p.rtv_formats.as_slice())
                .or_else(|| self.gfx.mesh.as_ref().map(|m| m.rtv_formats.as_slice()))
        });
        match pso_rtvs {
            Some(fmts) => Self::mask_rtvs_for_formats(&self.gfx.rtvs, fmts),
            None => {
                let mut out = [Self::NULL_TARGET_VIEW; 8];
                let n = self.gfx.rtvs.len().min(8);
                out[..n].copy_from_slice(&self.gfx.rtvs[..n]);
                (out, n)
            }
        }
    }

    /// Active RTVs masked against the currently bound graphics or mesh PSO's `rtv_formats`
    /// into a stack buffer (zero heap allocation on the hot per-draw path).
    #[inline]
    pub(super) fn effective_rtvs(&self) -> ([TargetView; 8], usize) {
        self.effective_rtvs_for(None)
    }

    /// Match the vertex expander to the same masked attachments as the next
    /// pass. The archive probe must happen before choosing a render or compute
    /// encoder. Preserve the PSO slice in the common fully attached case.
    pub(super) fn icb_rtv_formats<'a>(&self, formats: &'a [u32]) -> std::borrow::Cow<'a, [u32]> {
        let mut out = std::borrow::Cow::Borrowed(formats);
        for (i, &f) in formats.iter().enumerate() {
            if f != 0 && !self.gfx.rtvs.get(i).is_some_and(|v| v.resource != 0) {
                out.to_mut()[i] = 0;
            }
        }
        out
    }

    /// Both the color mask and depth attachment must match the staged ICB
    /// batch or open pass for batching to continue.
    pub(super) fn batch_targets_compatible(&self) -> bool {
        let (eff_buf, eff_len) = self.effective_rtvs();
        let eff = &eff_buf[..eff_len];
        if self.icb.icb_prepass_pending {
            if let Some(first) = self.icb.icb_segs.first() {
                let (first_buf, first_len) =
                    Self::mask_rtvs_for_formats(&self.gfx.rtvs, &first.pso.rtv_formats);
                return effective_gfx_depth(&first.pso) == self.gfx.native_depth()
                    && Self::same_targets(&first_buf[..first_len], self.gfx.dsv, eff, self.gfx.dsv);
            }
        }
        if self.gfx.draw_pass {
            let dsv_norm = self.gfx.dsv.filter(|v| v.resource != 0);
            return self.gfx.open_native_depth == self.gfx.native_depth()
                && Self::same_targets(&self.gfx.open_rtvs, self.gfx.open_dsv, eff, dsv_norm);
        }
        true
    }

    /// Open a render pass for the current targets (loading and storing
    /// their contents, or clearing them when a deferred clear is pending).
    /// Returns the encoder and the render target size.
    #[inline]
    pub(super) unsafe fn draw_encoder_for(
        &mut self,
        opening_pre_raster_reads: u8,
    ) -> Result<(Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>, (usize, usize)), String> {
        self.draw_encoder_for_pipeline(opening_pre_raster_reads, None)
    }

    /// A deferred ICB batch can outlive the current PSO binding. Use its
    /// captured color mask and depth/stencil state together.
    pub(super) unsafe fn draw_encoder_for_pipeline(
        &mut self,
        opening_pre_raster_reads: u8,
        captured: Option<&GraphicsPipeline>,
    ) -> Result<(Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>, (usize, usize)), String> {
        self.open_draw_encoder(opening_pre_raster_reads, captured, None, None)
    }

    unsafe fn open_draw_encoder(
        &mut self,
        opening_pre_raster_reads: u8,
        captured: Option<&GraphicsPipeline>,
        observe: Option<&mut Option<usize>>,
        preflight: Option<super::fragment_filters::Preflight<'_>>,
    ) -> Result<(Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>, (usize, usize)), String> {
        let pso_rtv_override = captured.map(|p| p.rtv_formats.as_slice());
        if pso_rtv_override.is_none() && self.gfx.targets_clean {
            if let (Encoder::Render(e), true) = (&self.enc, self.gfx.draw_pass) {
                if !self.rp_sync.rp_kept_writes.is_empty()
                    && self.rp_sync.rp_kept_writes.iter().any(|kw| kw.eff_s1 == 0)
                {
                    self.rp_sync.rp_kept_later_draw = true;
                }
                return Ok((e.clone(), self.gfx.pass_size));
            }
        }
        let (rtv_buf, rtv_len) = self.effective_rtvs_for(pso_rtv_override);
        let rtvs = &rtv_buf[..rtv_len];
        let dsv = self.gfx.dsv.filter(|v| v.resource != 0);
        // A descriptor-free writer can follow a sampled depth draw. Keep
        // it out of that pass even if the target views are identical.
        let depth = captured.map_or_else(|| self.gfx.native_depth(), effective_gfx_depth);
        if let (Encoder::Render(e), true) = (&self.enc, self.gfx.draw_pass) {
            let same_open = self.gfx.open_native_depth == depth && Self::same_targets(
                &self.gfx.open_rtvs,
                self.gfx.open_dsv,
                rtvs,
                dsv,
            );
            if self.opts.opt_rp_split_exact_keep {
                let pending_hit = !self.clears.pending_clears.is_empty()
                    && self.clears.pending_clears.iter().any(|p| {
                        rtvs.iter()
                            .chain(dsv.iter())
                            .any(|v| v.resource != 0 && v.resource == p.view.resource)
                    });
                let disc_hit = !self.clears.discards.is_empty()
                    && self.clears.discards.iter().any(|&d| {
                        rtvs.iter()
                            .chain(dsv.iter())
                            .any(|v| v.resource == d)
                    });
                if !same_open || pending_hit || disc_hit {
                    self.end_encoder();
                } else {
                    if std::mem::replace(&mut self.gfx.had_target_rebind, false) {
                        stats::inc(&stats::c::rp_split_exact_keep);
                    }
                    if !self.rp_sync.rp_kept_writes.is_empty()
                        && self.rp_sync.rp_kept_writes.iter().any(|kw| kw.eff_s1 == 0)
                    {
                        self.rp_sync.rp_kept_later_draw = true;
                    }
                    if pso_rtv_override.is_none() {
                        self.gfx.targets_clean = true;
                    }
                    return Ok((e.clone(), self.gfx.pass_size));
                }
            } else if !same_open {
                self.end_encoder();
            } else {
                if !self.rp_sync.rp_kept_writes.is_empty()
                    && self.rp_sync.rp_kept_writes.iter().any(|kw| kw.eff_s1 == 0)
                {
                    self.rp_sync.rp_kept_later_draw = true;
                }
                if pso_rtv_override.is_none() {
                    self.gfx.targets_clean = true;
                }
                return Ok((e.clone(), self.gfx.pass_size));
            }
        }
        let pass_layers = Self::draw_pass_layers(rtvs, dsv);
        // The registered DSV still constrains pass dimensions, samples and
        // layers. Its heap bytes must remain untouched when both tests and
        // writes are disabled. An explicit clear still targets the real DSV.
        let transient = self.gfx.transient_dsv(captured)?;
        if !self.clears.pending_clears.is_empty() {
            let mut rtv_foldable = [false; 8];
            for (i, v) in rtvs.iter().enumerate().take(8) {
                rtv_foldable[i] = self.can_fold_clear(v, false, pass_layers);
            }
            let dsv_foldable = transient.is_none()
                && dsv.is_some_and(|v| self.can_fold_clear(&v, true, pass_layers));
            let covered_by = |p: &PendingClear, v: &TargetView, is_dsv: bool, foldable: bool| {
                foldable
                    && p.view.first_slice >= v.first_slice
                    && p.view.first_slice < v.first_slice.saturating_add(pass_layers as u32)
                    && p.matches_slice(v, is_dsv, p.view.first_slice)
            };
            // Any pending clear overlapping an attached subresource that cannot
            // be folded uniformly into this pass (e.g. different view format,
            // partial slice range, or mismatched clear values across slices)
            // must land before the draw pass opens.
            let conflicts = |p: &PendingClear| {
                let overlaps = rtvs.iter().chain(dsv.iter()).any(|v| {
                    v.resource != 0
                        && v.resource == p.view.resource
                        && v.mip == p.view.mip
                        && v.slices_overlap(&p.view)
                });
                if !overlaps {
                    return false;
                }
                let folded_rtv = rtvs
                    .iter()
                    .enumerate()
                    .take(8)
                    .any(|(i, v)| covered_by(p, v, false, rtv_foldable[i]));
                let folded_dsv = dsv.is_some_and(|v| covered_by(p, &v, true, dsv_foldable));
                !folded_rtv && !folded_dsv
            };
            self.flush_clears(&stats::c::cf_view, conflicts)?;
        }
        let mut size = (usize::MAX, usize::MAX);
        let mut fit = |t: &MtlTexture, level: usize| {
            size.0 = size.0.min((t.width() >> level).max(1));
            size.1 = size.1.min((t.height() >> level).max(1));
        };
        let rp = MTL4RenderPassDescriptor::new();
        if pass_layers > 1 {
            rp.setRenderTargetArrayLength(pass_layers);
        }
        let mut sync_targets = [0usize; 9];
        let mut sync_len = 0usize;
        let mut write_targets = [0usize; 9];
        let mut write_len = 0usize;
        let mut pass_sample_count: Option<usize> = None;
        for (i, v) in rtvs.iter().enumerate() {
            if v.resource == 0 {
                continue;
            }
            let (tex, level, slice) = Self::target_texture_layered(v, pass_layers)
                .ok_or("RTV does not reference a texture")?;
            fit(&tex, level);
            pass_sample_count.get_or_insert_with(|| tex.sampleCount());
            sync_targets[sync_len] = v.resource;
            sync_len += 1;
            write_targets[write_len] = v.resource;
            write_len += 1;
            let ca = rp.colorAttachments().objectAtIndexedSubscript(i);
            ca.setTexture(Some(&tex));
            ca.setLevel(level);
            if tex.textureType() == MTLTextureType::Type3D {
                ca.setDepthPlane(slice);
            } else {
                ca.setSlice(slice);
            }
            match self.take_clear(v, false, pass_layers) {
                Some(ClearKind::Color(c)) => {
                    ca.setLoadAction(MTLLoadAction::Clear);
                    ca.setClearColor(MTLClearColor {
                        red: c[0] as f64,
                        green: c[1] as f64,
                        blue: c[2] as f64,
                        alpha: c[3] as f64,
                    });
                }
                _ if self.disc_load(v.resource) => ca.setLoadAction(MTLLoadAction::DontCare),
                _ => ca.setLoadAction(MTLLoadAction::Load),
            }
            ca.setStoreAction(MTLStoreAction::Store);
        }
        if let Some(v) = transient {
            let r = &*(v.resource as *const Resource);
            let tex = r.transient_depth(v.mip.into(), pass_layers)?;
            fit(&tex, 0);
            pass_sample_count.get_or_insert_with(|| tex.sampleCount());
            let depth = rp.depthAttachment();
            depth.setTexture(Some(&tex));
            depth.setLoadAction(MTLLoadAction::DontCare);
            depth.setStoreAction(MTLStoreAction::DontCare);
            if tex.pixelFormat() == MTLPixelFormat::Depth32Float_Stencil8 {
                let stencil = rp.stencilAttachment();
                stencil.setTexture(Some(&tex));
                stencil.setLoadAction(MTLLoadAction::DontCare);
                stencil.setStoreAction(MTLStoreAction::DontCare);
            }
        } else if let Some(v) = dsv {
            let (tex, level, slice) = Self::target_texture_layered(&v, pass_layers)
                .ok_or("DSV does not reference a texture")?;
            fit(&tex, level);
            pass_sample_count.get_or_insert_with(|| tex.sampleCount());
            let (cd, cs) = match self.take_clear(&v, true, pass_layers) {
                Some(ClearKind::DepthStencil { depth, stencil }) => (depth, stencil),
                _ => (None, None),
            };
            let pf = tex.pixelFormat();
            let has_depth = pf != MTLPixelFormat::X32_Stencil8 && pf != MTLPixelFormat::Stencil8;
            let has_stencil = matches!(
                pf,
                MTLPixelFormat::Depth32Float_Stencil8
                    | MTLPixelFormat::X32_Stencil8
                    | MTLPixelFormat::Stencil8
            );
            let mut depth_ro_dc = false;
            let mut stencil_ro_dc = false;
            // An ordered layered draw may reuse the pass. A native SRV can
            // select either exposed plane after recording. A D3D11 read-only
            // plane must survive a view switch. DontCare leaves it undefined.
            let r = &*(v.resource as *const Resource);
            let ro = view_flags::DSV_READ_ONLY_DEPTH | view_flags::DSV_READ_ONLY_STENCIL;
            let d3d11_read_only = v.flags & view_flags::D3D11_DSV != 0 && v.flags & ro != 0;
            let native_depth = has_depth && (!has_stencil || r.desc.Format == 19) && r.native.is_some()
                && r.desc.Flags & crate::types::resource_flags::DENY_SHADER_RESOURCE == 0;
            let preserve_planes = pass_layers > 1 || native_depth || d3d11_read_only;
            if has_depth {
                let da = rp.depthAttachment();
                da.setTexture(Some(&tex));
                da.setLevel(level);
                da.setSlice(slice);
                let disc_d = if let Some(d) = cd {
                    da.setLoadAction(MTLLoadAction::Clear);
                    da.setClearDepth(d as f64);
                    false
                } else if self.disc_load(v.resource) {
                    da.setLoadAction(MTLLoadAction::DontCare);
                    true
                } else {
                    da.setLoadAction(MTLLoadAction::Load);
                    false
                };
                depth_ro_dc = self.opts.opt_ro_dsv_dontcare
                    && !preserve_planes
                    && (v.flags & view_flags::DSV_READ_ONLY_DEPTH != 0)
                    && cd.is_none()
                    && !disc_d;
                if depth_ro_dc {
                    da.setStoreAction(MTLStoreAction::DontCare);
                    stats::inc(&stats::c::ro_dsv_dontcare);
                } else {
                    da.setStoreAction(MTLStoreAction::Store);
                }
            }
            if has_stencil {
                let sa = rp.stencilAttachment();
                sa.setTexture(Some(&tex));
                sa.setLevel(level);
                sa.setSlice(slice);
                let disc_s = if let Some(s) = cs {
                    sa.setLoadAction(MTLLoadAction::Clear);
                    sa.setClearStencil(s as u32);
                    false
                } else if self.disc_load(v.resource) {
                    sa.setLoadAction(MTLLoadAction::DontCare);
                    true
                } else {
                    sa.setLoadAction(MTLLoadAction::Load);
                    false
                };
                stencil_ro_dc = self.opts.opt_ro_dsv_dontcare
                    && !preserve_planes
                    && (v.flags & view_flags::DSV_READ_ONLY_STENCIL != 0)
                    && cs.is_none()
                    && !disc_s;
                if stencil_ro_dc {
                    sa.setStoreAction(MTLStoreAction::DontCare);
                    stats::inc(&stats::c::ro_dsv_dontcare);
                } else {
                    sa.setStoreAction(MTLStoreAction::Store);
                }
            }
            if self.opts.opt_ro_dsv_dontcare || native_depth || d3d11_read_only {
                sync_targets[sync_len] = v.resource;
                sync_len += 1;
                let writes_any_plane =
                    (has_depth && !depth_ro_dc) || (has_stencil && !stencil_ro_dc);
                if writes_any_plane {
                    write_targets[write_len] = v.resource;
                    write_len += 1;
                }
            } else {
                if v.flags & ro != ro {
                    sync_targets[sync_len] = v.resource;
                    sync_len += 1;
                    write_targets[write_len] = v.resource;
                    write_len += 1;
                }
            }
        }
        // The pass consumes the discard marks of its attachments (later
        // passes load what this one stores).
        if !self.clears.discards.is_empty() {
            let dr = dsv.filter(|_| transient.is_none()).map(|v| v.resource);
            self.clears
                .discards
                .retain(|&d| !rtvs.iter().any(|v| v.resource == d) && dr != Some(d));
        }
        if size.0 == usize::MAX {
            // Attachment-less pass (UAV-only rendering): size from the viewport.
            let vp = self
                .gfx
                .viewports
                .first()
                .ok_or("draw without render targets or viewport")?;
            size = (
                ((vp.originX + vp.width).ceil() as usize).max(1),
                ((vp.originY + vp.height).ceil() as usize).max(1),
            );
            rp.setRenderTargetWidth(size.0);
            rp.setRenderTargetHeight(size.1);
            if let Some(n) = self
                .gfx
                .pso
                .as_ref()
                .map(|p| p.sample_count)
                .or(self.gfx.mesh.as_ref().map(|m| m.sample_count))
            {
                rp.setDefaultRasterSampleCount(n as usize);
                pass_sample_count = Some(n as usize);
            } else {
                rp.setDefaultRasterSampleCount(1);
                pass_sample_count = Some(1);
            }
        }
        if !self.gfx.sample_positions.is_empty() {
            if let Some(dev) = crate::metal::device() {
                let count = self.gfx.sample_positions.len();
                // Metal 4 `-[MTL4RenderPassDescriptor setSamplePositions:count:]` only permits
                // MSAA counts `2`, `4`, or `8` (passing `1` triggers a Metal validation assert).
                if matches!(count, 2 | 4 | 8)
                    && dev.supports_programmable_sample_positions()
                    && pass_sample_count == Some(count)
                    && dev.supports_sample_count(count as u32)
                {
                    unsafe {
                        rp.setSamplePositions_count(self.gfx.sample_positions.as_ptr(), count);
                    }
                } else {
                    log::debug!(
                        target: "d3d",
                        "render pass: skipping custom sample positions (count={count}, pass_samples={pass_sample_count:?}, supported={})",
                        dev.supports_programmable_sample_positions()
                    );
                }
            }
        }
        if let Some(pending) = &mut self.copy_pass {
            pending.check(&rp)?;
        }
        if let Some(check) = preflight {
            self.check_fragment_visibility(&rp, check.root, check.grid)?;
            *check.output = self.check_fragment_filters(check.root, check.grid)?;
        }
        // Arm only on a pass that was already opening. Never split an
        // ordinary pass, reuse a guest query, or infer actions on a kept pass.
        if let (Some(slot), [v], None, Some(plan), Some(p)) =
            (observe, rtvs, dsv, &mut self.native_checks, self.gfx.pso.as_deref())
        {
            if v.flags == view_flags::EXACT_R16_RTV && v.resource != 0
                && v.mip == 0 && v.plane == 0 && v.first_slice == 0 && v.slices == 1
                && self.occlusion.is_none() && self.predication.is_none()
                && matches!(self.gfx.topology, 4 | 5)
            {
                *slot = plan.observe_render_draw(&*(v.resource as *const Resource), p, &rp);
            }
        }
        stats::inc(&stats::c::draw_pass);
        let e = self
            .render_pass_with_sync(
                &rp,
                &sync_targets[..sync_len],
                &write_targets[..write_len],
                opening_pre_raster_reads,
            )
            .ok_or("render encoder")?;
        if super::depth_trace_enabled() {
            self.note_depth_pass(&rp, dsv, transient.is_some(), pass_layers, rtvs.len());
        }
        if let (Some(v), None, Some(plan)) = (dsv, &transient, &mut self.native_checks) {
            let r = &*(v.resource as *const Resource);
            plan.depth_pass(r, &rp, depth == NativeDepth::TestOnly && self.predication.is_none());
        }
        e.setArgumentTable_atStages(&self.table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        self.gfx.draw_pass = true;
        self.gfx.targets_clean = pso_rtv_override.is_none();
        self.gfx.open_rtvs.clear();
        self.gfx.open_rtvs.extend_from_slice(rtvs);
        self.gfx.open_dsv = dsv;
        self.gfx.open_native_depth = depth;
        self.gfx.had_target_rebind = false;
        self.gfx.dirty = GFX_DIRTY_ALL;
        self.gfx.pass_size = size;
        if let Some(m) = self.pt_cur() {
            (m.w, m.h) = (size.0 as u32, size.1 as u32);
        }
        Ok((e, size))
    }

    pub(super) fn apply_dynamic(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        p: &GraphicsPipeline,
        size: (usize, usize),
    ) {
        self.apply_dynamic_for(e, p, size, false);
    }

    fn apply_dynamic_for(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        p: &GraphicsPipeline,
        size: (usize, usize),
        allow_native_spec: bool,
    ) {
        let mut dirty = std::mem::replace(&mut self.gfx.dirty, 0);
        let native_spec = if allow_native_spec && p.has_native_spec() {
            let vf = crate::metal::native::live_flags(&p.rs, &self.gfx_root, self.heaps, &p.vs);
            let pf = p.ps.as_deref().map_or(0, |ps| {
                crate::metal::native::live_flags(&p.rs, &self.gfx_root, self.heaps, ps)
            });
            ((vf | pf) != 0).then_some((vf, pf))
        } else {
            None
        };
        if let Some((vf, pf)) = native_spec {
            let tag = (1u64 << 63) | (u64::from(vf) << 16) | u64::from(pf);
            if self.rp_sync.enc_render_cache.pso_tbuf_gen != Some(tag) {
                dirty |= GFX_DIRTY_PSO;
            }
        } else if p.needs_tbuf_respec()
            || self.rp_sync.enc_render_cache.pso_tbuf_gen != Some(p.tbuf_spec_gen())
        {
            dirty |= GFX_DIRTY_PSO;
        }
        if dirty == 0 {
            return;
        }
        let fast = self.opts.opt_fast_enc_state;
        if (dirty & GFX_DIRTY_PSO) != 0 {
            let res = if let Some((vf, pf)) = native_spec {
                p.specialize_flags(vf, pf)
            } else {
                p.active_pso_with_gen()
            };
            match res {
                Ok((mtl_pso, gen)) => {
                    self.rp_sync.enc_render_cache.apply_pso(e, &mtl_pso, fast);
                    self.rp_sync.enc_render_cache.pso_tbuf_gen = Some(gen);
                }
                Err(err) => {
                    log::warn!(target: "d3d", "apply_dynamic: tbuf/native spec failed ({err}); using primary pso");
                    self.rp_sync.enc_render_cache.apply_pso(e, &p.pso, fast);
                    self.rp_sync.enc_render_cache.pso_tbuf_gen = None;
                }
            }
            self.rp_sync.enc_render_cache.apply_raster(e, &p.raster, fast);
            self.rp_sync.enc_render_cache.apply_ds(e, &p.depth_stencil, fast);
        } else if fast && stats::active() {
            stats::add(&stats::c::enc_state_skip, 3);
        }
        if (dirty & GFX_DIRTY_SHARED) != 0 {
            self.rp_sync.enc_render_cache.apply_shared_dirty(
                e,
                size,
                dirty,
                &self.gfx.viewports,
                &self.gfx.scissors,
                self.gfx.blend_factor,
                self.gfx.stencil_ref,
                self.gfx.stencil_back_ref,
                fast,
            );
        }
        if fast && stats::active() {
            let clean_shared = (GFX_DIRTY_SHARED & !dirty).count_ones() as u64;
            if clean_shared > 0 {
                stats::add(&stats::c::enc_state_skip, clean_shared);
            }
        }
    }

    pub(super) fn apply_shared_dynamic_snap(
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        d: &DynSnapshot,
        size: (usize, usize),
    ) {
        Self::apply_shared_dynamic_raw(
            e,
            size,
            &d.viewports,
            &d.scissors,
            d.blend_factor,
            d.stencil_ref,
            d.stencil_back_ref,
        );
    }

    fn apply_shared_dynamic_raw(
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        size: (usize, usize),
        viewports: &[MTLViewport],
        scissors: &[Rect],
        blend_factor: [f32; 4],
        stencil_ref: u32,
        stencil_back_ref: u32,
    ) {
        if stencil_ref == stencil_back_ref {
            e.setStencilReferenceValue(stencil_ref);
        } else {
            e.setStencilFrontReferenceValue_backReferenceValue(stencil_ref, stencil_back_ref);
        }
        e.setBlendColorRed_green_blue_alpha(
            blend_factor[0],
            blend_factor[1],
            blend_factor[2],
            blend_factor[3],
        );
        // Depth bounds: reported unsupported (D3D12_OPTIONS2); the AGX G15
        // driver traps on setDepthTestMinBound, so never call it.
        let mut full = [MTLViewport {
            originX: 0.0,
            originY: 0.0,
            width: size.0 as f64,
            height: size.1 as f64,
            znear: 0.0,
            zfar: 1.0,
        }];
        // Scissors are mandatory in D3D12; Metal requires them inside the target.
        let mut sc_buf = [MTLScissorRect { x: 0, y: 0, width: size.0, height: size.1 }; 16];
        let sc_len = if scissors.is_empty() {
            1
        } else {
            let n = scissors.len().min(sc_buf.len());
            for (dst, r) in sc_buf[..n].iter_mut().zip(&scissors[..n]) {
                let x = (r.left.max(0) as usize).min(size.0);
                let y = (r.top.max(0) as usize).min(size.1);
                let r_ = (r.right.max(0) as usize).min(size.0);
                let b = (r.bottom.max(0) as usize).min(size.1);
                *dst = MTLScissorRect {
                    x,
                    y,
                    width: r_.saturating_sub(x),
                    height: b.saturating_sub(y),
                };
            }
            n
        };
        unsafe {
            if viewports.is_empty() {
                e.setViewports_count(std::ptr::NonNull::new(full.as_mut_ptr()).unwrap(), 1);
            } else {
                e.setViewports_count(
                    std::ptr::NonNull::new(viewports.as_ptr() as *mut MTLViewport).unwrap(),
                    viewports.len(),
                );
            }
            e.setScissorRects_count(std::ptr::NonNull::new(sc_buf.as_mut_ptr()).unwrap(), sc_len);
        }
    }

    /// Flush dirty graphics root arguments and/or upload `RuntimeDrawParams` under a
    /// single `UploadRing` lock (zero locks when neither is dirty).
    #[inline]
    pub(super) fn flush_gfx_root_and_draw_params(
        &mut self,
        needs_draw_params: bool,
        params: &[u8],
    ) -> Result<(u64, u64), String> {
        let need_root = self.gfx_root.rs.is_some() && self.gfx_root.is_dirty();
        let (need_params, cached_pa) = if !needs_draw_params {
            (false, 0)
        } else if self.opts.opt_fast_enc_state
            && self.rp_sync.last_draw_params_va != 0
            && params.len() <= 20
            && self.rp_sync.last_draw_params_len as usize == params.len()
            && self.rp_sync.last_draw_params[..params.len()] == *params
        {
            stats::inc(&stats::c::enc_state_skip);
            (false, self.rp_sync.last_draw_params_va)
        } else {
            (true, 0)
        };
        if !need_root && !need_params {
            let root = if self.gfx_root.rs.is_some() { self.gfx_root.bound_image() } else { 0 };
            return Ok((root, cached_pa));
        }
        let ring = self.ring.as_ref().ok_or("command list is not open")?;
        let mut r = ring.lock().unwrap();
        let root = if need_root {
            self.gfx_root.flush(&mut r)?
        } else if self.gfx_root.rs.is_some() {
            self.gfx_root.bound_image()
        } else {
            0
        };
        let pa = if need_params {
            let va = r.upload(params, 16)?;
            if params.len() <= 20 {
                self.rp_sync.last_draw_params[..params.len()].copy_from_slice(params);
                self.rp_sync.last_draw_params_len = params.len() as u8;
                self.rp_sync.last_draw_params_va = va;
            }
            va
        } else {
            cached_pa
        };
        Ok((root, pa))
    }

    #[cfg(test)]
    pub(super) fn upload_draw_params(&mut self, params: &[u8]) -> Result<u64, String> {
        if self.opts.opt_fast_enc_state
            && self.rp_sync.last_draw_params_va != 0
            && params.len() <= 20
            && self.rp_sync.last_draw_params_len as usize == params.len()
            && self.rp_sync.last_draw_params[..params.len()] == *params
        {
            stats::inc(&stats::c::enc_state_skip);
            return Ok(self.rp_sync.last_draw_params_va);
        }
        let ring = self.ring.as_ref().ok_or("command list is not open")?;
        let va = ring.lock().unwrap().upload(params, 16)?;
        if params.len() <= 20 {
            self.rp_sync.last_draw_params[..params.len()].copy_from_slice(params);
            self.rp_sync.last_draw_params_len = params.len() as u8;
            self.rp_sync.last_draw_params_va = va;
        }
        Ok(va)
    }

    fn begin_draw_batched(
        &mut self,
        indexed: Option<u16>,
        params: &[u8],
    ) -> Result<
        (Arc<GraphicsPipeline>, MTLPrimitiveType, u32, DirectBind, Option<Box<DrawSegExact>>),
        String,
    > {
        let p = self.gfx.pso.clone().ok_or("draw without a graphics PSO")?;
        let t = crate::topology::topology(self.gfx.topology)
            .ok_or_else(|| format!("primitive topology {}", self.gfx.topology))?;
        let prim = match t.primitive {
            Some(pr) if t.is_native() => pr,
            _ => {
                return Err(format!(
                    "primitive topology {} needs emulation (adjacency/fan/patch), not implemented",
                    self.gfx.topology
                ))
            }
        };
        let (root, pa) = self.flush_gfx_root_and_draw_params(p.needs_draw_params, params)?;
        let ia = binding::static_index_type_va(indexed.unwrap_or(NON_INDEXED_DRAW))?;
        if self.icb.icb_prepass_pending {
            let meta = self.snapshot_gfx_seg_exact(
                &p,
                indexed.is_some(),
                false,
                false,
                false,
                false,
                Some(&[]),
            );
            let dyn_idx = self.record_batch_dyn_idx();
            let bind = self.snapshot_direct_bind(&p, root, pa, ia);
            return Ok((p, prim, dyn_idx, bind, Some(Box::new(meta))));
        }
        let writes_uav = self.gfx_pso_writes_uav(&p);
        let mut eff_reads = self.effective_gfx_pre_raster_reads(&p, indexed.is_some(), false);
        if p.vs_writes_uav && self.bar.list_unwaited_vtx_frag {
            eff_reads |= READS_TEX;
        }
        let need_pre_open = self.need_pre_open_cur_draw_exact();
        let do_gfx = need_pre_open || self.opts.opt_gfx_desc_table_exact;
        let do_uav = writes_uav && self.opts.opt_rp_split_exact_keep;
        if do_gfx || do_uav {
            self.resolve_gfx_binds_cached(
                &p,
                indexed.is_some(),
                false,
                false,
                false,
                false,
                Some(&[]),
                do_gfx,
                do_uav,
            );
        }
        if need_pre_open {
            self.apply_gfx_bind_cache_to_cur_draw(&p);
        } else {
            self.rp_sync.cur_draw_exact_valid = false;
        }
        self.bar.opening_render_split_ok = !p.vs_writes_uav
            && (!self.has_frag_buf_write()
                || ((self.opts.opt_queue_start_stage_exact || self.list_rsplit_v2_active())
                    && self.occlusion.is_none()));
        self.bar.opening_pre_raster_stages = MTLStages::Vertex;
        let enc_res = unsafe { self.draw_encoder_for(eff_reads) };
        self.bar.opening_pre_raster_stages = PRE_RASTER;
        self.bar.opening_render_split_ok = false;
        let (_e, _size) = match enc_res {
            Ok(v) => v,
            Err(err) => {
                self.rp_sync.cur_draw_exact_valid = false;
                return Err(err);
            }
        };
        self.record_gfx_draw_pre_barrier(&p, eff_reads, writes_uav, false);
        self.record_gfx_draw_uav_writes(writes_uav, p.vs_writes_uav, p.ps_writes_uav, MTLStages::Vertex);
        self.collect_batch_qbarriers(eff_reads, MTLStages::Vertex);
        self.rp_sync.cur_draw_exact_valid = false;
        let shader_key =
            p.vs.key as u64 ^ p.ps.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1));
        self.pt_record_work(p.active_contrib_id(), shader_key, 1, 0, 0);
        let dyn_idx = self.record_batch_dyn_idx();
        let bind = self.snapshot_direct_bind(&p, root, pa, ia);
        Ok((p, prim, dyn_idx, bind, None))
    }

    /// Common draw setup; returns the encoder and pipeline.
    #[inline]
    fn begin_draw(
        &mut self,
        indexed: Option<u16>,
        params: &[u8],
    ) -> Result<
        (
            Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>,
            Arc<GraphicsPipeline>,
            MTLPrimitiveType,
        ),
        String,
    > {
        self.begin_draw_ext(indexed, params, false)
    }

    pub(super) fn begin_draw_ext(
        &mut self,
        indexed: Option<u16>,
        params: &[u8],
        indirect: bool,
    ) -> Result<
        (
            Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>,
            Arc<GraphicsPipeline>,
            MTLPrimitiveType,
        ),
        String,
    > {
        self.begin_draw_observed(indexed, params, indirect, None)
    }

    fn begin_draw_observed(
        &mut self,
        indexed: Option<u16>,
        params: &[u8],
        indirect: bool,
        observe: Option<&mut Option<usize>>,
    ) -> Result<
        (
            Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>,
            Arc<GraphicsPipeline>,
            MTLPrimitiveType,
        ),
        String,
    > {
        let ia = match self.ordered_native_va()? {
            Some(va) => va,
            None => binding::static_index_type_va(indexed.unwrap_or(NON_INDEXED_DRAW))?,
        };
        self.begin_draw_with_ia(indexed.is_some(), params, indirect, ia, observe)
    }

    fn begin_draw_with_ia(
        &mut self,
        indexed: bool,
        params: &[u8],
        indirect: bool,
        ia: u64,
        observe: Option<&mut Option<usize>>,
    ) -> Result<
        (
            Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>,
            Arc<GraphicsPipeline>,
            MTLPrimitiveType,
        ),
        String,
    > {
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(true);
        }
        let p = self.gfx.pso.clone().ok_or("draw without a graphics PSO")?;
        let t = crate::topology::topology(self.gfx.topology)
            .ok_or_else(|| format!("primitive topology {}", self.gfx.topology))?;
        let prim = match t.primitive {
            Some(pr) if t.is_native() => pr,
            _ => {
                return Err(format!(
                    "primitive topology {} needs emulation (adjacency/fan/patch), not implemented",
                    self.gfx.topology
                ))
            }
        };
        self.pt_split();
        let (root, pa) = self.flush_gfx_root_and_draw_params(p.needs_draw_params, params)?;
        let writes_uav = self.gfx_pso_writes_uav(&p);
        let check_hazard =
            self.gfx.pass_uav_hazard && self.opts.opt_rp_split_exact_keep && (writes_uav || p.uses_uav);
        let need_pre_open = self.need_pre_open_cur_draw_exact();
        let do_gfx = check_hazard || need_pre_open || self.opts.opt_gfx_desc_table_exact;
        let do_uav = writes_uav && self.opts.opt_rp_split_exact_keep;
        if do_gfx || do_uav {
            self.resolve_gfx_binds_cached(
                &p,
                indexed,
                indirect,
                indirect,
                indirect,
                indirect,
                if indirect { None } else { Some(&[]) },
                do_gfx,
                do_uav,
            );
        }
        if self.gfx.pass_uav_hazard {
            if self.opts.opt_rp_split_exact_keep {
                if (writes_uav || p.uses_uav) && self.gfx_cached_overlaps_pass_hazard(indirect) {
                    stats::inc(&stats::c::rb_uav_split);
                    self.end_encoder();
                } else if writes_uav {
                    stats::inc(&stats::c::rp_split_exact_keep);
                }
            } else if writes_uav {
                stats::inc(&stats::c::rb_uav_split);
                self.end_encoder();
            }
        }
        let mut eff_reads = self.effective_gfx_pre_raster_reads(&p, indexed, indirect);
        if p.vs_writes_uav && self.bar.list_unwaited_vtx_frag {
            eff_reads |= READS_TEX;
        }
        if need_pre_open {
            self.apply_gfx_bind_cache_to_cur_draw(&p);
        } else {
            self.rp_sync.cur_draw_exact_valid = false;
        }
        self.bar.opening_render_split_ok = !p.vs_writes_uav
            && (!self.has_frag_buf_write()
                || ((self.opts.opt_queue_start_stage_exact || self.list_rsplit_v2_active())
                    && self.occlusion.is_none()));
        self.bar.opening_pre_raster_stages = MTLStages::Vertex;
        let enc_res = unsafe { self.open_draw_encoder(eff_reads, None, observe, None) };
        self.bar.opening_pre_raster_stages = PRE_RASTER;
        self.bar.opening_render_split_ok = false;
        let (e, size) = match enc_res {
            Ok(v) => v,
            Err(err) => {
                self.rp_sync.cur_draw_exact_valid = false;
                return Err(err);
            }
        };
        self.record_gfx_draw_pre_barrier(&p, eff_reads, writes_uav, indirect);
        self.render_mid_barrier(&e, MTLStages::Vertex);
        self.record_gfx_draw_uav_writes(writes_uav, p.vs_writes_uav, p.ps_writes_uav, MTLStages::Vertex);
        self.sync_pre_raster(&e, eff_reads, MTLStages::Vertex);
        self.rp_sync.cur_draw_exact_valid = false;
        self.apply_dynamic_for(&e, &p, size, !indirect);
        let shader_key =
            p.vs.key as u64 ^ p.ps.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1));
        self.pt_record_work(p.active_contrib_id(), shader_key, 1, 0, 0);
        self.bind_table(root);
        if pa != 0 {
            self.set_table_addr(pa, ARGUMENT_BUFFER_DRAW_ARGUMENTS_BIND_POINT as usize);
        }
        self.set_table_addr(ia, ARGUMENT_BUFFER_UNIFORMS_BIND_POINT as usize);
        self.sync_fragment_rov_table(&e, root, p.ps_uses_rov)?;
        let mut slots = p.vertex_slots;
        while slots != 0 {
            let s = slots.trailing_zeros();
            slots &= slots - 1;
            let (addr, _size, stride) = self.gfx.vbs[s as usize];
            if addr != 0 {
                self.set_table_vb(addr, stride as usize, s);
            } else if let Ok(zero_va) = binding::static_index_type_va(0) {
                self.set_table_vb(zero_va, 0, s);
            }
        }
        let mut ran = MTLStages::Vertex;
        if !self.bar.pass_targets.is_empty()
            || self.active_dsv().is_some_and(|v| v.resource != 0)
            || p.ps.is_some()
        {
            ran |= MTLStages::Fragment;
        }
        self.note_stage_ran(ran);
        Ok((e, p, prim))
    }

    /// Synchronizes the fragment-stage argument table for Rasterizer Order View (`bufROG`)
    /// shaders.
    ///
    /// Regular draws share `self.table` across pre-raster and fragment stages with zero
    /// overhead. When a fragment shader uses ROVs (`struct.UniformFramentStruct` at
    /// `buffer(5)`), fragment slot 5 must point to [`binding::static_rov_uniform_va`] while
    /// vertex/object/mesh slot 5 keeps `IRRuntimeDrawInfo`, so we bind a lazily-created
    /// fragment-only `MTL4ArgumentTable` at `MTLRenderStages::Fragment`.
    pub(super) fn sync_fragment_rov_table(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        root: u64,
        ps_uses_rov: bool,
    ) -> Result<(), String> {
        if !ps_uses_rov {
            if self.rp_sync.enc_render_cache.frag_rov_bound {
                e.setArgumentTable_atStages(&self.table, MTLRenderStages::Fragment);
                self.rp_sync.enc_render_cache.frag_rov_bound = false;
            }
            return Ok(());
        }
        let rov_va = binding::static_rov_uniform_va()?;
        let table = match &self.frag_rov_table {
            Some(t) => t,
            None => {
                let t = binding::new_argument_table("port fragment ROV")
                    .ok_or("failed to create fragment ROV argument table")?;
                self.frag_rov_table.insert(t)
            }
        };
        let res_va = if self.heaps[0] != 0 {
            self.heaps[0]
        } else {
            binding::empty_heap_va().unwrap_or(0)
        };
        let samp_va = if self.heaps[1] != 0 {
            self.heaps[1]
        } else {
            binding::empty_heap_va().unwrap_or(0)
        };
        unsafe {
            if res_va != 0 {
                table.setAddress_atIndex(res_va, DESCRIPTOR_HEAP_BIND_POINT as usize);
            }
            if samp_va != 0 {
                table.setAddress_atIndex(samp_va, SAMPLER_HEAP_BIND_POINT as usize);
            }
            if root != 0 {
                table.setAddress_atIndex(root, ARGUMENT_BUFFER_BIND_POINT as usize);
            }
            table.setAddress_atIndex(rov_va, ARGUMENT_BUFFER_UNIFORMS_BIND_POINT as usize);
        }
        e.setArgumentTable_atStages(table, MTLRenderStages::Fragment);
        self.rp_sync.enc_render_cache.frag_rov_bound = true;
        Ok(())
    }

    /// Evaluates active GPU predication (`self.predication`) for an emulated object+mesh draw
    /// (`draw_geometry_emulated` / `draw_tessellation_emulated`). When predication is active,
    /// runs the indirect expansion compute kernel to zero `{x, y, z}` when suppressed and returns
    /// the GPU VA of the 12-byte `MTLDispatchThreadgroupsIndirectArguments` buffer.
    fn prepare_predicated_mesh_grid(
        &mut self,
        x: u32,
        y: u32,
        z: u32,
    ) -> Result<Option<u64>, String> {
        self.prepare_predicated_commands(Work::DispatchMesh, 1, |dst| {
            dst[0..4].copy_from_slice(&x.to_le_bytes());
            dst[4..8].copy_from_slice(&y.to_le_bytes());
            dst[8..12].copy_from_slice(&z.to_le_bytes());
        })
    }

    /// Evaluate the original predicate on the GPU before any part of the
    /// draw executes. The expander disables suppressed draws by zeroing
    /// their instance count, or the entire grid for object/mesh work.
    fn prepare_predicated_commands(
        &mut self,
        work: Work,
        count: u32,
        fill: impl FnOnce(&mut [u8]),
    ) -> Result<Option<u64>, String> {
        let Some(pred) = self.predication else { return Ok(None) };
        let ring = self.ring.clone().ok_or("command list is not open")?;
        let stride = work.size();
        let bytes = stride as usize * count as usize;
        let (args_out, params_va) = {
            let mut r = ring.lock().unwrap();
            let args_in = r.try_upload(bytes, 16, |_, dst| {
                fill(dst);
                Ok(())
            })?;
            let (out, _) = r.alloc(bytes, 16)?;
            let (zero_word, zero_n) = work.zero();
            let p = KernelParams {
                args: args_in,
                args_out: out,
                stride,
                max_count: count,
                work_size: stride,
                out_stride: stride,
                zero_word,
                zero_n,
                pred: pred.gpu_va,
                pred_op: pred.op,
                ..Default::default()
            };
            (out, r.upload(p.bytes(), 256)?)
        };
        let k = indirect::kernel()?;
        let e = self.compute().ok_or("compute encoder")?;
        self.pt_note_util(pt::synth::EI_EXPAND, 1);
        e.setComputePipelineState(k);
        self.compute_pso_bound = false;
        self.set_table_addr(params_va, 0);
        e.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: count.div_ceil(64) as usize, height: 1, depth: 1 },
            MTLSize { width: 64, height: 1, depth: 1 },
        );
        self.note_stage_ran(MTLStages::Dispatch);
        stats::inc(&stats::c::ei_expand);
        self.produced(
            MTLStages::Dispatch,
            MTLStages::Vertex
                | MTLStages::Object
                | MTLStages::Mesh
                | MTLStages::Fragment
                | MTLStages::Dispatch,
        );
        Ok(Some(args_out))
    }

    /// Encode a geometry draw through the linked object and mesh functions.
    fn draw_geometry_emulated(
        &mut self,
        indexed: Option<(u16, u64)>,
        count: u32,
        instances: u32,
        draw_params: &[u8; 20],
    ) -> Result<(), String> {
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(true);
        }
        let p = self.gfx.pso.clone().ok_or("geometry draw without a graphics PSO")?;
        let emu = p.gs_emu.as_ref().ok_or("not a geometry-emulation PSO")?;
        let grid = geometry::grid(emu, self.gfx.topology, p.strip_cut, count, indexed)?;
        if grid.groups == 0 {
            return Ok(());
        }
        self.record_native_graphics(indexed.is_some(), &[])?;
        self.pt_split();
        let root = self.flush_root(false)?;
        let ring = self.ring.clone().ok_or("command list is not open")?;
        let (params_va, (info_va, prepare_va), vbs_va) = {
            let mut r = ring.lock().unwrap();
            let index_bytes = self.gfx.ib.map_or(0, |(_, size, _)| size);
            (
                r.upload(draw_params, 16)?,
                grid.upload(self, &mut r, index_bytes, count)?,
                self.geometry_vertices(emu, &mut r)?,
            )
        };
        let dispatch = match self.prepare_predicated_mesh_grid(grid.groups, instances, 1)? {
            Some(grid_va) => geometry::Dispatch::Indirect { grid_va },
            None => geometry::Dispatch::Direct { instances },
        };
        self.encode_geometry(&p, &grid, geometry::Draw {
            root, params_va, info_va, prepare_va, vbs_va, dispatch,
        })
    }

    fn encode_geometry(
        &mut self,
        p: &GraphicsPipeline,
        grid: &geometry::Grid,
        draw: geometry::Draw,
    ) -> Result<(), String> {
        let geometry::Draw { root, params_va, info_va, prepare_va, vbs_va, dispatch } = draw;
        let writes_uav = self.gfx_pso_writes_uav(p);
        if self.gfx.pass_uav_hazard && writes_uav {
            self.end_encoder();
        }
        let eff_reads = p.pre_raster_reads | READS_BUF;
        let emu_pre = MTLStages::Object | MTLStages::Mesh;
        self.bar.opening_pre_raster_stages = emu_pre;
        let enc_res = unsafe { self.draw_encoder_for(eff_reads) };
        self.bar.opening_pre_raster_stages = PRE_RASTER;
        let (e, size) = enc_res?;
        self.rp_sync.enc_pre_raster_reads |= eff_reads;
        self.rp_sync.enc_pre_raster_srv_uav_reads |= eff_reads;
        self.rp_sync.enc_ps_reads |= p.ps_read_classes;
        self.rp_sync.enc_ps_srv_uav_reads |= p.ps_srv_uav_classes;
        if self.hk_any_active() {
            self.rp_sync.enc_pre_raster_hk |= crate::metal::resource::HK_ALL;
            self.rp_sync.enc_pre_raster_unb_hk |= crate::metal::resource::HK_ALL;
            self.rp_sync.enc_ps_hk |= crate::metal::resource::HK_ALL;
            self.rp_sync.enc_ps_unb_hk |= crate::metal::resource::HK_ALL;
        }
        self.rp_sync.enc_uav_used |= writes_uav || p.uses_uav;
        self.render_mid_barrier(&e, emu_pre);
        self.record_gfx_draw_uav_writes(
            writes_uav,
            p.vs_writes_uav,
            p.ps_writes_uav,
            emu_pre,
        );
        self.sync_pre_raster(&e, eff_reads, emu_pre);
        self.apply_dynamic(&e, p, size);
        let fast = self.opts.opt_fast_enc_state;
        if !(fast && self.rp_sync.enc_render_cache.mesh_stages_bound) {
            e.setArgumentTable_atStages(&self.table, crate::mesh::STAGES);
            self.rp_sync.enc_render_cache.mesh_stages_bound = true;
        }
        self.bind_table(root);
        self.set_table_addr(params_va, ARGUMENT_BUFFER_DRAW_ARGUMENTS_BIND_POINT as usize);
        self.set_table_addr(vbs_va, VERTEX_BUFFER_BIND_POINT as usize);
        if let Some(prepare) = prepare_va {
            // The same object entry builds a restart map and spawns no mesh
            // groups in this pass. Keep the map private to this draw and
            // order its writes before the rasterizing groups read it.
            self.set_table_addr(prepare, ARGUMENT_BUFFER_UNIFORMS_BIND_POINT as usize);
            let one = MTLSize { width: 1, height: 1, depth: 1 };
            e.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                one,
                MTLSize { width: dxil_metal::native_dxil::geometry::ASSEMBLY_THREADS, ..one },
                one,
            );
            e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                MTLStages::Object,
                MTLStages::Object,
                MTL4VisibilityOptions::Device,
            );
        }
        self.set_table_addr(info_va, ARGUMENT_BUFFER_UNIFORMS_BIND_POINT as usize);
        self.sync_fragment_rov_table(&e, root, p.ps_uses_rov)?;

        let mut ran = MTLStages::Object | MTLStages::Mesh;
        if !self.bar.pass_targets.is_empty()
            || self.active_dsv().is_some_and(|v| v.resource != 0)
            || p.ps.is_some()
        {
            ran |= MTLStages::Fragment;
        }
        self.note_stage_ran(ran);
        let shader_key =
            p.vs.key as u64 ^ p.ps.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1));
        self.pt_record_work(p.active_contrib_id(), shader_key, 1, 0, 0);
        let object = MTLSize { width: grid.object_threads as usize, height: 1, depth: 1 };
        let mesh = MTLSize { width: grid.mesh_threads as usize, height: 1, depth: 1 };
        match dispatch {
            geometry::Dispatch::Indirect { grid_va } => {
                e.drawMeshThreadgroupsWithIndirectBuffer_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                    grid_va, object, mesh,
                );
            }
            geometry::Dispatch::Direct { instances } => {
                e.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                    MTLSize { width: grid.groups as usize, height: instances as usize, depth: 1 },
                    object, mesh,
                );
            }
        }
        Ok(())
    }

    // validate_native_draw checked equal layer counts on the effective
    // attachments. Geometry and tessellation use these same ushort limits.
    fn native_raster_counts(&self) -> Result<(u16, u16), String> {
        let (rtvs, count) = self.effective_rtvs();
        let layers = rtvs[..count]
            .iter()
            .chain(self.gfx.dsv.iter())
            .find(|v| v.resource != 0)
            .map_or(1, |v| v.slices.max(1));
        let layers = u16::try_from(layers).map_err(|_| "too many native target layers")?;
        let views = u16::try_from(self.gfx.viewports.len()).map_err(|_| "too many viewports")?;
        Ok((layers, views))
    }

    fn native_raster_limits(&self) -> Result<[u8; 4], String> {
        let (layers, views) = self.native_raster_counts()?;
        Ok((u32::from(layers) | (u32::from(views) << 16)).to_le_bytes())
    }

    pub(super) fn upload_tess_draw_info(
        &self,
        ring: &mut binding::UploadRing,
        emu: &crate::metal::pipeline::TessellationEmulation,
        info: dxil_metal::runtime::RuntimeDrawInfo,
    ) -> Result<u64, String> {
        if emu.native_fetch.is_none() {
            return ring.upload(&info.to_bytes(), 16);
        }
        let mut bytes = [0; 32];
        bytes[..24].copy_from_slice(&info.to_bytes());
        let ib_bytes = self.gfx.ib.map_or(0, |(_, size, _)| size);
        bytes[24..28].copy_from_slice(&ib_bytes.to_le_bytes());
        bytes[28..32].copy_from_slice(&self.native_raster_limits()?);
        ring.upload(&bytes, 16)
    }

    /// Encodes a draw through a tessellation-emulation pipeline (Metal 4 object + mesh +
    /// fragment), mirroring Apple's `IRRuntime4Draw[Indexed]PatchesTessellationEmulation`.
    fn draw_tessellation_emulated(
        &mut self,
        indexed: Option<(u16, u64)>,
        count: u32,
        instances: u32,
        draw_params: &[u8; 20],
    ) -> Result<(), String> {
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(true);
        }
        let p = self.gfx.pso.clone().ok_or("tessellation draw without a graphics PSO")?;
        let emu = p.tess_emu.as_ref().ok_or("not a tessellation-emulation PSO")?;
        let ir_prim = crate::topology::ir_primitive_type(self.gfx.topology)
            .ok_or_else(|| format!("unsupported tessellation topology {}", self.gfx.topology))?;

        let mesh_overlap: u16 = match emu.output_primitive {
            1 => 0, // Point
            2 => 1, // Line
            _ => 2, // TriangleCW / TriangleCCW
        };
        let max_input_prims = emu.gs_max_input_primitives_per_mesh_threadgroup.max(1);
        let patches_per_obj_tg = emu.hs_max_patches_per_object_threadgroup.max(1);
        let input_cps = emu.hs_input_control_point_count.max(1);
        let threads_per_patch = emu.hs_max_object_threads_per_patch.max(1);
        let obj_tg_vtx_stride = patches_per_obj_tg.saturating_mul(input_cps).max(1);
        let obj_tg_count_x = count.div_ceil(obj_tg_vtx_stride);
        if obj_tg_count_x == 0 {
            return Ok(());
        }
        if !emu.native_direct || self.pending_depth() {
            self.record_native_graphics(indexed.is_some(), &[])?;
        } else {
            if self.native_checks.is_some() {
                self.opaque_depth_work();
            }
            self.finish_native_reads();
        }
        let obj_tg_size = patches_per_obj_tg.saturating_mul(threads_per_patch).max(1);
        let mesh_tg_size = max_input_prims;

        let (index_type, index_buffer) = match indexed {
            Some((ir_idx, ib_va)) => (ir_idx, ib_va),
            None => (NON_INDEXED_DRAW, 0),
        };
        let draw_info = dxil_metal::runtime::RuntimeDrawInfo {
            index_type,
            primitive_topology: ir_prim,
            threads_per_patch: threads_per_patch.min(u8::MAX as u32) as u8,
            max_input_primitives_per_mesh_threadgroup: max_input_prims as u16,
            object_threadgroup_vertex_stride: obj_tg_vtx_stride as u16,
            mesh_threadgroup_primitive_stride: (max_input_prims as u16).saturating_sub(mesh_overlap),
            gs_instance_count: emu.gs_instance_count.min(u16::MAX as u32) as u16,
            patches_per_object_threadgroup: patches_per_obj_tg as u16,
            input_control_points_per_patch: input_cps as u16,
            index_buffer,
        };

        self.pt_split();
        let ring = self.ring.clone().ok_or("command list is not open")?;
        let (root, params_va, info_va, vbs_va) = {
            let mut r = ring.lock().unwrap();
            let root = if self.gfx_root.rs.is_some() {
                if self.gfx_root.is_dirty() {
                    self.gfx_root.flush(&mut r)?
                } else {
                    self.gfx_root.bound_image()
                }
            } else {
                0
            };
            let pa = r.upload(draw_params, 16)?;
            let ia = self.upload_tess_draw_info(&mut r, emu, draw_info)?;
            let va = r.upload(emu.vertices(&self.gfx.vbs, &mut [0; 1008]), 16)?;
            (root, pa, ia, va)
        };

        let [x, y, z] = match emu.geometry_batches() {
            Some(batches) => [batches, obj_tg_count_x, instances],
            None => [obj_tg_count_x, instances, 1],
        };
        let pred_grid_va = self.prepare_predicated_mesh_grid(x, y, z)?;
        let writes_uav = self.gfx_pso_writes_uav(&p);
        if self.gfx.pass_uav_hazard && writes_uav {
            self.end_encoder();
        }
        let eff_reads = p.pre_raster_reads | READS_BUF;
        let emu_pre = MTLStages::Object | MTLStages::Mesh;
        self.bar.opening_pre_raster_stages = emu_pre;
        let enc_res = unsafe { self.draw_encoder_for(eff_reads) };
        self.bar.opening_pre_raster_stages = PRE_RASTER;
        let (e, size) = enc_res?;
        self.rp_sync.enc_pre_raster_reads |= eff_reads;
        self.rp_sync.enc_pre_raster_srv_uav_reads |= eff_reads;
        self.rp_sync.enc_ps_reads |= p.ps_read_classes;
        self.rp_sync.enc_ps_srv_uav_reads |= p.ps_srv_uav_classes;
        if self.hk_any_active() {
            self.rp_sync.enc_pre_raster_hk |= crate::metal::resource::HK_ALL;
            self.rp_sync.enc_pre_raster_unb_hk |= crate::metal::resource::HK_ALL;
            self.rp_sync.enc_ps_hk |= crate::metal::resource::HK_ALL;
            self.rp_sync.enc_ps_unb_hk |= crate::metal::resource::HK_ALL;
        }
        self.rp_sync.enc_uav_used |= writes_uav || p.uses_uav;
        self.render_mid_barrier(&e, emu_pre);
        self.record_gfx_draw_uav_writes(
            writes_uav,
            p.vs_writes_uav,
            p.ps_writes_uav,
            emu_pre,
        );
        self.sync_pre_raster(&e, eff_reads, emu_pre);
        self.apply_dynamic(&e, &p, size);
        let fast = self.opts.opt_fast_enc_state;
        if !(fast && self.rp_sync.enc_render_cache.mesh_stages_bound) {
            e.setArgumentTable_atStages(&self.table, crate::mesh::STAGES);
            self.rp_sync.enc_render_cache.mesh_stages_bound = true;
        }
        self.bind_table(root);
        if emu.native_fetch.is_none() {
            if root != 0 {
                self.set_table_addr(root, ARGUMENT_BUFFER_HULL_DOMAIN_BIND_POINT as usize);
            }
            let tables = binding::tessellator_tables_va()?;
            self.set_table_addr(tables, dxil_metal::runtime::TESSELLATOR_TABLES_BIND_POINT as usize);
        }
        self.set_table_addr(params_va, ARGUMENT_BUFFER_DRAW_ARGUMENTS_BIND_POINT as usize);
        self.set_table_addr(info_va, ARGUMENT_BUFFER_UNIFORMS_BIND_POINT as usize);
        self.set_table_addr(vbs_va, VERTEX_BUFFER_BIND_POINT as usize);
        self.sync_fragment_rov_table(&e, root, p.ps_uses_rov)?;

        let mut ran = MTLStages::Object | MTLStages::Mesh;
        if !self.bar.pass_targets.is_empty()
            || self.active_dsv().is_some_and(|v| v.resource != 0)
            || p.ps.is_some()
        {
            ran |= MTLStages::Fragment;
        }
        self.note_stage_ran(ran);
        let shader_key =
            p.vs.key as u64 ^ p.ps.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1));
        self.pt_record_work(p.active_contrib_id(), shader_key, 1, 0, 0);
        if emu.native_fetch.is_none() {
            unsafe { e.setObjectThreadgroupMemoryLength_atIndex(15360, 0) };
        }
        if let Some(grid_va) = pred_grid_va {
            e.drawMeshThreadgroupsWithIndirectBuffer_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                grid_va,
                MTLSize { width: obj_tg_size as usize, height: 1, depth: 1 },
                MTLSize { width: mesh_tg_size as usize, height: 1, depth: 1 },
            );
        } else {
            e.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                MTLSize { width: x as usize, height: y as usize, depth: z as usize },
                MTLSize { width: obj_tg_size as usize, height: 1, depth: 1 },
                MTLSize { width: mesh_tg_size as usize, height: 1, depth: 1 },
            );
        }
        Ok(())
    }

    /// `DrawInstanced`.
    pub fn draw(
        &mut self,
        vertices: u32,
        instances: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<(), String> {
        let result = self.encode_draw(vertices, instances, first_vertex, first_instance);
        self.gfx_root.draw_image = None;
        self.finish_copy_draw(result)
    }

    fn encode_draw(
        &mut self,
        vertices: u32,
        instances: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<(), String> {
        if vertices == 0 || instances == 0 {
            return Ok(());
        }
        if self.admits_native_graphics() {
            self.validate_native_draw(false, false)?;
        }
        // The non-indexed arguments occupy four words of the five-word
        // union. Initialize its padding before copying the same bytes to
        // the raster and reporting entries.
        let mut params = [0u8; 20];
        for (dst, word) in params.chunks_exact_mut(4)
            .zip([vertices, instances, first_vertex, first_instance])
        {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        if self.gfx.pso.as_ref().is_some_and(|p| p.tess_emu.is_some()) {
            self.draw_tessellation_emulated(None, vertices, instances, &params)?;
            self.note_pipeline_stats_draw(vertices, instances);
            return Ok(());
        }
        if self.gfx.pso.as_ref().is_some_and(|p| p.gs_emu.is_some()) {
            self.draw_geometry_emulated(None, vertices, instances, &params)?;
            self.note_pipeline_stats_draw(vertices, instances);
            return Ok(());
        }
        if self.expand_ordered_draw(false)? {
            self.draw_ordered_triangles(None, vertices, instances, first_vertex, first_instance)?;
            self.note_pipeline_stats_draw(vertices, instances);
            return Ok(());
        }
        if self.predication.is_some() {
            let ring = self.ring.clone().ok_or("command list is not open")?;
            let a = ring.lock().unwrap().upload(&params[..16], 16)?;
            let layout = IndirectLayout {
                stride: 16,
                work: Work::Draw,
                work_offset: 0,
                patches: Vec::new(),
                vb_offsets: Vec::new(),
                ib_offset: None,
            };
            self.execute_indirect(&layout, 1, a, None, None)?;
            self.note_pipeline_stats_draw(vertices, instances);
            return Ok(());
        }
        let (heap, attachments, reader) = self.record_native_direct(false)?;
        if !self.icb.icb_segs.is_empty()
            && self.batch_targets_compatible()
            && !self.check_batched_draw_uav_hazard(false)
            && !self.gfx.pso.as_ref().is_some_and(|p| {
                p.ps_uses_rov || p.ordered_route.is_some() || (p.admits_native() && p.vertex_check.is_some())
            })
        {
            let (pso, prim, dyn_idx, mut bind, deferred_meta) =
                self.begin_draw_batched(None, &params)?;
            if let Some(address) = heap {
                bind.heaps[0] = address;
            }
            self.icb.icb_segs.push(DrawSeg {
                pso,
                dyn_idx,
                deferred_meta,
                op: DrawOp::Draw {
                    bind,
                    prim,
                    first_vertex: first_vertex as usize,
                    vertices: vertices as usize,
                    instances: instances as usize,
                    first_instance: first_instance as usize,
                },
            });
            self.note_pipeline_stats_draw(vertices, instances);
            return Ok(());
        }
        let mut slot = None;
        let observe = (vertices == 3
            && instances == 1
            && first_vertex == 0
            && first_instance == 0
            && self.admits_native_graphics())
            .then_some(&mut slot);
        let (e, p, prim) = self.begin_draw_observed(None, &params, false, observe)?;
        if let Some(address) = heap {
            self.set_table_addr(address, DESCRIPTOR_HEAP_BIND_POINT as usize);
        }
        self.vertex_draw(&e, &p, VertexArgs::Direct(&params[..16]), None, || unsafe {
            if slot.is_some() {
                e.setVisibilityResultMode_offset(objc2_metal::MTLVisibilityResultMode::Counting, 0);
            }
            e.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                prim,
                first_vertex as usize,
                vertices as usize,
                instances as usize,
                first_instance as usize,
            );
            if slot.is_some() {
                e.setVisibilityResultMode_offset(objc2_metal::MTLVisibilityResultMode::Disabled, 0);
            }
        })?;
        if let Some(slot) = slot {
            self.native_checks.as_mut().unwrap().issued_render_draw(slot);
        }
        if let Some(step) = reader {
            self.native_checks.as_mut().unwrap().issued_fragment_draw(step);
        }
        self.rp_sync.native_attachments = attachments;
        self.note_pipeline_stats_draw(vertices, instances);
        Ok(())
    }

    /// `DrawIndexedInstanced`.
    pub fn draw_indexed(
        &mut self,
        indices: u32,
        instances: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) -> Result<(), String> {
        let traced = self.indexed_trace.filter(|&&args| {
            args == (indices, instances, first_index, base_vertex, first_instance)
        });
        let result = self.encode_draw_indexed(indices, instances, first_index, base_vertex, first_instance);
        self.gfx_root.draw_image = None;
        let result = self.finish_copy_draw(result);
        if let Some(&args) = traced {
            self.note_indexed_draw(args, result.is_ok());
        }
        result
    }

    fn encode_draw_indexed(
        &mut self,
        indices: u32,
        instances: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) -> Result<(), String> {
        if indices == 0 || instances == 0 {
            return Ok(());
        }
        if self.admits_native_graphics() {
            self.validate_native_draw(true, false)?;
        }
        let (addr, size, fmt) = self.gfx.ib.ok_or("indexed draw without an index buffer")?;
        let f = crate::topology::index_format(fmt)
            .ok_or_else(|| format!("index format {fmt}"))?;
        let off = first_index as u64 * f.size as u64;
        if off + indices as u64 * f.size as u64 > size as u64 {
            return Err(format!(
                "indices {first_index}+{indices} exceed the index buffer ({size} bytes)"
            ));
        }
        let args = dxil_metal::runtime::RuntimeDrawParams {
            draw_indexed: dxil_metal::runtime::RuntimeDrawIndexedArgument {
                index_count_per_instance: indices,
                instance_count: instances,
                start_index_location: first_index,
                base_vertex_location: base_vertex,
                start_instance_location: first_instance,
            },
        };
        if self.gfx.pso.as_ref().is_some_and(|p| p.tess_emu.is_some()) {
            self.draw_tessellation_emulated(
                Some((f.ir, addr)),
                indices,
                instances,
                &args.to_bytes(),
            )?;
            self.note_pipeline_stats_draw(indices, instances);
            return Ok(());
        }
        if self.gfx.pso.as_ref().is_some_and(|p| p.gs_emu.is_some()) {
            self.draw_geometry_emulated(
                Some((f.ir, addr)),
                indices,
                instances,
                &args.to_bytes(),
            )?;
            self.note_pipeline_stats_draw(indices, instances);
            return Ok(());
        }
        if self.expand_ordered_draw(true)? {
            let first = addr.checked_add(off).ok_or("ordered index address overflow")?;
            self.draw_ordered_triangles(
                Some((first, f.size)), indices, instances, base_vertex as u32, first_instance,
            )?;
            self.note_pipeline_stats_draw(indices, instances);
            return Ok(());
        }
        if self.predication.is_some() {
            let ring = self.ring.clone().ok_or("command list is not open")?;
            let a = ring.lock().unwrap().upload(&args.to_bytes(), 16)?;
            let layout = IndirectLayout {
                stride: 20,
                work: Work::DrawIndexed,
                work_offset: 0,
                patches: Vec::new(),
                vb_offsets: Vec::new(),
                ib_offset: None,
            };
            self.execute_indirect(&layout, 1, a, None, None)?;
            self.note_pipeline_stats_draw(indices, instances);
            return Ok(());
        }
        let (heap, attachments, reader) = self.record_native_direct(true)?;
        if !self.icb.icb_segs.is_empty()
            && self.batch_targets_compatible()
            && !self.check_batched_draw_uav_hazard(true)
            && !self.gfx.pso.as_ref().is_some_and(|p| {
                p.ps_uses_rov || p.ordered_route.is_some() || (p.admits_native() && p.vertex_check.is_some())
            })
        {
            let (pso, prim, dyn_idx, mut bind, deferred_meta) =
                self.begin_draw_batched(Some(f.ir), &args.to_bytes())?;
            if let Some(address) = heap {
                bind.heaps[0] = address;
            }
            if !crate::topology::strip_cut_matches(pso.strip_cut, fmt, self.gfx.topology) {
                log::debug!(
                    target: "d3d",
                    "DrawIndexedInstanced: strip-cut value {} differs from Metal's restart rule (topology {}, format {fmt})",
                    pso.strip_cut,
                    self.gfx.topology
                );
            }
            self.icb.icb_segs.push(DrawSeg {
                pso,
                dyn_idx,
                deferred_meta,
                op: DrawOp::DrawIndexed {
                    bind,
                    prim,
                    indices: indices as usize,
                    index_type: f.mtl,
                    ib_va: addr + off,
                    ib_len: (size as u64 - off) as usize,
                    instances: instances as usize,
                    base_vertex: base_vertex as isize,
                    first_instance: first_instance as usize,
                },
            });
            self.note_pipeline_stats_draw(indices, instances);
            return Ok(());
        }
        let params = args.to_bytes();
        let (e, p, prim) = self.begin_draw(Some(f.ir), &params)?;
        if let Some(address) = heap {
            self.set_table_addr(address, DESCRIPTOR_HEAP_BIND_POINT as usize);
        }
        if !crate::topology::strip_cut_matches(p.strip_cut, fmt, self.gfx.topology) {
            log::debug!(
                target: "d3d",
                "DrawIndexedInstanced: strip-cut value {} differs from Metal's restart rule (topology {}, format {fmt})",
                p.strip_cut,
                self.gfx.topology
            );
        }
        self.vertex_draw(&e, &p, VertexArgs::Direct(&params), Some((addr, size, f)), || unsafe {
            e.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferLength_instanceCount_baseVertex_baseInstance(
                prim,
                indices as usize,
                f.mtl,
                addr + off,
                (size as u64 - off) as usize,
                instances as usize,
                base_vertex as isize,
                first_instance as usize,
            )
        })?;
        if let Some(step) = reader {
            self.native_checks.as_mut().unwrap().issued_fragment_draw(step);
        }
        self.rp_sync.native_attachments = attachments;
        self.note_pipeline_stats_draw(indices, instances);
        Ok(())
    }

    /// `DispatchMesh(x, y, z)` with the bound mesh PSO (graphics root
    /// state). No draw params, index uniforms or vertex buffers.
    pub fn dispatch_mesh(&mut self, x: u32, y: u32, z: u32) -> Result<(), String> {
        let result = self.encode_mesh(x, y, z);
        self.gfx_root.draw_image = None;
        result
    }

    fn encode_mesh(&mut self, x: u32, y: u32, z: u32) -> Result<(), String> {
        if !crate::mesh::check_dispatch(x, y, z)? {
            return Ok(());
        }
        self.finish_native_reads();
        if self.predication.is_some() {
            let ring = self.ring.clone().ok_or("command list is not open")?;
            let mut bytes = [0u8; 12];
            bytes[0..4].copy_from_slice(&x.to_le_bytes());
            bytes[4..8].copy_from_slice(&y.to_le_bytes());
            bytes[8..12].copy_from_slice(&z.to_le_bytes());
            let args = ring.lock().unwrap().upload(&bytes, 16)?;
            let layout = IndirectLayout {
                stride: 12,
                work: Work::DispatchMesh,
                work_offset: 0,
                patches: Vec::new(),
                vb_offsets: Vec::new(),
                ib_offset: None,
            };
            self.execute_indirect(&layout, 1, args, None, None)?;
            self.note_pipeline_stats_mesh(x, y, z);
            return Ok(());
        }
        self.record_native_mesh(&[], true)?;
        let (e, p) = self.begin_mesh(false)?;
        crate::mesh::encode_dispatch(&e, &p, x, y, z)?;
        self.note_pipeline_stats_mesh(x, y, z);
        Ok(())
    }

    /// Snapshot the entire linked group once. Indirect expansion, predication
    /// and ICB execution share the same check before their first encoder.
    pub(super) fn record_native_mesh(
        &mut self,
        patches: &[crate::metal::indirect::RootPatch],
        direct: bool,
    ) -> Result<(), String> {
        let p = self.gfx.mesh.as_ref().ok_or("DispatchMesh without a mesh PSO")?;
        let native = p.mesh.producer.is_native();
        let (admit_native, admission_probe) = if direct && patches.is_empty() && !self.pending_depth() {
            p.admission_probe()
        } else {
            (native, None)
        };
        if !admit_native {
            if !native || self.native_checks.is_some() {
                self.opaque_depth_work();
            }
            return Ok(());
        }
        let p = p.clone();
        let stages = p.amplification.as_deref().into_iter()
            .chain([p.mesh.as_ref()])
            .chain(p.pixel.as_deref());
        self.record_native_bindings(crate::metal::native::GroupKind::Graphics { indexed: false, view_lod: None }, &p.rs, stages, patches)?;
        if let Some(probe) = admission_probe {
            if let Some(plan) = self.native_checks.as_mut() {
                plan.set_admission_probe(probe);
            }
        }
        Ok(())
    }

    /// Mesh draw setup: render pass, table at the mesh stages, pipeline and
    /// dynamic state when dirty, graphics root arguments.
    pub(super) fn begin_mesh(
        &mut self,
        indirect: bool,
    ) -> Result<
        (
            Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>,
            Arc<crate::mesh::MeshPipeline>,
        ),
        String,
    > {
        self.begin_mesh_for(indirect, false, None).map(|(e, p, _)| (e, p))
    }

    /// Prepare the open render pass for a mesh-shader draw. When `icb_vtx_expand` is true,
    /// an in-pass `Point` vertex shader will read GPU-written `args` / `count` / `pred`
    /// buffers before dispatching mesh threadgroups, so buffer reads and `MTLStages::Vertex`
    /// are included in opening, mid-pass, and deferred pre-raster synchronization.
    pub(super) fn begin_mesh_for(
        &mut self,
        indirect: bool,
        icb_vtx_expand: bool,
        plain_grid: Option<u64>,
    ) -> Result<
        (
            Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>,
            Arc<crate::mesh::MeshPipeline>,
            Option<u64>,
        ),
        String,
    > {
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(true);
        }
        let p = self.gfx.mesh.clone().ok_or("DispatchMesh without a mesh PSO")?;
        self.pt_split();
        let root = self.flush_root(false)?;
        let writes_uav = self.mesh_pso_writes_uav(&p);
        if self.gfx.pass_uav_hazard {
            if self.opts.opt_rp_split_exact_keep {
                if (writes_uav || p.uses_uav) && self.mesh_uav_overlaps_pass_hazard(&p, indirect) {
                    stats::inc(&stats::c::rb_uav_split);
                    self.end_encoder();
                } else if writes_uav {
                    stats::inc(&stats::c::rp_split_exact_keep);
                }
            } else if writes_uav {
                stats::inc(&stats::c::rb_uav_split);
                self.end_encoder();
            }
        }
        let base_reads = if self.opts.opt_sm66_gfx_stage_exact {
            if p.sm66_narrowed {
                stats::inc(&stats::c::sm66_gfx_exact);
            }
            p.sm66_pre_raster_reads
        } else {
            p.pre_raster_reads
        };
        let need_vs_buf = self.vs_buf_defer_exact_active()
            && (!self.opts.opt_sm66_gfx_stage_exact
                || p.sm66_ms_as_reads_cbv
                || indirect
                || ((self.opts.opt_cs_to_ps_overlap
                    || self.opts.opt_cs_to_ps_overlap_v2
                    || self.gfx_to_ps_overlap_active())
                    && self.predication.is_some()));
        let mut eff_reads = base_reads | if need_vs_buf || icb_vtx_expand { READS_BUF } else { 0 };
        if p.ms_as_writes_uav && self.bar.list_unwaited_vtx_frag {
            eff_reads |= READS_TEX;
        }
        if self.need_pre_open_cur_draw_exact() {
            self.resolve_cur_draw_mesh_exact(&p, indirect || icb_vtx_expand);
        } else {
            self.rp_sync.cur_draw_exact_valid = false;
        }
        self.bar.opening_render_split_ok = !p.ms_as_writes_uav
            && (!self.has_frag_buf_write()
                || ((self.opts.opt_queue_start_stage_exact || self.list_rsplit_v2_active())
                    && self.occlusion.is_none()));
        let mesh_pre = if p.object_threads.is_some() {
            MTLStages::Object | MTLStages::Mesh
        } else {
            MTLStages::Mesh
        };
        let sync_pre = if icb_vtx_expand {
            mesh_pre | MTLStages::Vertex
        } else {
            mesh_pre
        };
        self.bar.opening_pre_raster_stages = sync_pre;
        let mut output = None;
        let preflight = plain_grid
            .filter(|_| p.fragment_visibility.is_some() || p.fragment_filters.is_some())
            .map(|grid| super::fragment_filters::Preflight { root, grid, output: &mut output });
        let enc_res = unsafe { self.open_draw_encoder(eff_reads, None, None, preflight) };
        self.bar.opening_pre_raster_stages = PRE_RASTER;
        self.bar.opening_render_split_ok = false;
        let (e, size) = match enc_res {
            Ok(v) => v,
            Err(err) => {
                self.rp_sync.cur_draw_exact_valid = false;
                return Err(err);
            }
        };
        self.rp_sync.enc_pre_raster_reads |= eff_reads;
        self.rp_sync.enc_pre_raster_srv_uav_reads |= base_reads;
        self.rp_sync.enc_ps_reads |= p.ps_read_classes;
        self.rp_sync.enc_ps_srv_uav_reads |= p.ps_srv_uav_classes;
        if self.hk_any_active() {
            let (pre_hk, ps_hk, pre_unb_hk, ps_unb_hk) = self.mesh_pso_stage_hk(&p);
            self.rp_sync.enc_pre_raster_hk |= pre_hk;
            self.rp_sync.enc_ps_hk |= ps_hk;
            if !self.opts.opt_gfx_desc_table_exact {
                self.rp_sync.enc_pre_raster_unb_hk |= pre_unb_hk | pre_hk;
                self.rp_sync.enc_ps_unb_hk |= ps_unb_hk | ps_hk;
            }
        }
        self.rp_sync.enc_uav_used |= writes_uav || p.uses_uav;
        if self.opts.opt_gfx_desc_table_exact {
            if self.rp_sync.cur_draw_exact_valid {
                self.commit_cur_draw_exact_to_enc();
            } else {
                self.record_mesh_stage_exact_binds(&p, indirect || icb_vtx_expand);
            }
        }
        if writes_uav && self.opts.opt_rp_split_exact_keep {
            self.record_mesh_uav_write_exact(&p, indirect || icb_vtx_expand);
        }
        self.render_mid_barrier(&e, sync_pre);
        self.record_gfx_draw_uav_writes(
            writes_uav,
            p.ms_as_writes_uav,
            p.ps_writes_uav,
            mesh_pre,
        );
        self.sync_pre_raster(&e, eff_reads, sync_pre);
        self.rp_sync.cur_draw_exact_valid = false;
        // The table must be visible to the object and mesh stages too
        // (Vertex stays bound for ordinary draws in the same pass).
        let fast = self.opts.opt_fast_enc_state;
        if fast && self.rp_sync.enc_render_cache.mesh_stages_bound {
            stats::inc(&stats::c::enc_state_skip);
        } else {
            e.setArgumentTable_atStages(&self.table, crate::mesh::STAGES);
            self.rp_sync.enc_render_cache.mesh_stages_bound = true;
        }
        let mut dirty = std::mem::replace(&mut self.gfx.dirty, 0);
        let mesh_spec = if !indirect && p.has_native_spec() {
            let af = p.amplification.as_deref().map_or(0, |s| {
                crate::metal::native::live_flags(&p.rs, &self.gfx_root, self.heaps, s)
            });
            let mf = crate::metal::native::live_flags(&p.rs, &self.gfx_root, self.heaps, &p.mesh);
            let pf = p.pixel.as_deref().map_or(0, |s| {
                crate::metal::native::live_flags(&p.rs, &self.gfx_root, self.heaps, s)
            });
            ((af | mf | pf) != 0).then_some((af, mf, pf))
        } else {
            None
        };
        if let Some((af, mf, pf)) = mesh_spec {
            let tag = (1u64 << 63) | (u64::from(af) << 32) | (u64::from(mf) << 16) | u64::from(pf);
            if self.rp_sync.enc_render_cache.pso_tbuf_gen != Some(tag) {
                dirty |= GFX_DIRTY_PSO;
            }
        } else if p.needs_tbuf_respec()
            || self.rp_sync.enc_render_cache.pso_tbuf_gen != Some(p.tbuf_spec_gen())
        {
            dirty |= GFX_DIRTY_PSO;
        }
        if dirty != 0 {
            if (dirty & GFX_DIRTY_PSO) != 0 {
                let (mtl_pso, gen) = if let Some((af, mf, pf)) = mesh_spec {
                    p.specialize_flags(af, mf, pf)?
                } else {
                    p.active_pso_with_gen()?
                };
                self.rp_sync.enc_render_cache.apply_pso(&e, &mtl_pso, fast);
                self.rp_sync.enc_render_cache.pso_tbuf_gen = Some(gen);
                self.rp_sync.enc_render_cache.apply_raster(&e, &p.raster, fast);
                self.rp_sync.enc_render_cache.apply_ds(&e, &p.depth_stencil, fast);
            }
            if (dirty & GFX_DIRTY_SHARED) != 0 {
                self.rp_sync.enc_render_cache.apply_shared_dirty(
                    &e,
                    size,
                    dirty,
                    &self.gfx.viewports,
                    &self.gfx.scissors,
                    self.gfx.blend_factor,
                    self.gfx.stencil_ref,
                    self.gfx.stencil_back_ref,
                    fast,
                );
            }
        }
        let mesh_shader_key = p.mesh.key as u64
            ^ p.pixel.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1))
            ^ p.amplification.as_ref().map_or(0, |s| (s.key as u64).rotate_left(2));
        self.pt_record_work(p.active_contrib_id(), mesh_shader_key, 1, 0, 0);
        self.bind_table(root);
        self.sync_fragment_rov_table(&e, root, p.ps_uses_rov)?;
        let mut ran = MTLStages::Mesh;
        if p.object_threads.is_some() {
            ran |= MTLStages::Object;
        }
        if !self.bar.pass_targets.is_empty()
            || self.gfx.dsv.is_some_and(|v| v.resource != 0)
            || p.pixel.is_some()
        {
            ran |= MTLStages::Fragment;
        }
        self.note_stage_ran(ran);
        Ok((e, p, output))
    }
}

#[cfg(test)]
mod excess_rtv_tests {
    use super::*;

    #[test]
    fn mask_rtvs_strips_excess_and_preserves_valid_slots() {
        const RGBA8: u32 = 28;
        let tv0 = TargetView { resource: 0x1000, format: RGBA8, mip: 0, plane: 0, first_slice: 0, slices: 1, ty: 2, flags: 0 };
        let tv1 = TargetView { resource: 0x2000, format: RGBA8, mip: 0, plane: 0, first_slice: 0, slices: 1, ty: 2, flags: 0 };

        // 2 RTVs bound, 1-RTV PSO -> slot 1 masked to NULL.
        let (m1, n1) = CommandList::mask_rtvs_for_formats(&[tv0, tv1], &[RGBA8]);
        assert_eq!(n1, 2);
        assert_eq!(m1[0].resource, 0x1000);
        assert_eq!(m1[1].resource, 0);

        // 2 RTVs bound, depth-only PSO (empty rtv_formats) -> all slots masked to NULL.
        let (m0, n0) = CommandList::mask_rtvs_for_formats(&[tv0, tv1], &[]);
        assert_eq!(n0, 2);
        assert_eq!(m0[0].resource, 0);
        assert_eq!(m0[1].resource, 0);

        // 2 RTVs bound, sparse PSO ([0, RGBA8]) -> slot 0 masked, slot 1 kept.
        let (ms, ns) = CommandList::mask_rtvs_for_formats(&[tv0, tv1], &[0, RGBA8]);
        assert_eq!(ns, 2);
        assert_eq!(ms[0].resource, 0);
        assert_eq!(ms[1].resource, 0x2000);

        // 1 RTV bound, 2-RTV PSO -> slot 0 kept, no panic.
        let (m2, n2) = CommandList::mask_rtvs_for_formats(&[tv0], &[RGBA8, RGBA8]);
        assert_eq!(n2, 1);
        assert_eq!(m2[0].resource, 0x1000);

        // Explicit override (used when flushing a deferred 2-RTV prepass batch after
        // `self.gfx.pso` has already switched to a 1-RTV PSO) preserves slot 1.
        if crate::metal::device().is_some() {
            let mut cl = CommandList::new(crate::metal::queue::ListType::Direct).unwrap();
            cl.set_render_targets(vec![tv0, tv1], None);
            let (ov, ov_n) = cl.effective_rtvs_for(Some(&[RGBA8, RGBA8]));
            assert_eq!(ov_n, 2);
            assert_eq!(ov[0].resource, 0x1000);
            assert_eq!(ov[1].resource, 0x2000);
            let (ov1, ov1_n) = cl.effective_rtvs_for(Some(&[RGBA8]));
            assert_eq!(ov1_n, 2);
            assert_eq!(ov1[0].resource, 0x1000);
            assert_eq!(ov1[1].resource, 0);
        }
    }
}
