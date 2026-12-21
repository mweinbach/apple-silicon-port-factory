//! D3D12 mesh-shader pipelines (amplification + mesh + pixel) on Metal 4 mesh render pipelines.
//!
//! * The selected compiler turns an amplification shader (`as_6_5`) into a Metal **object**
//!   function, and a mesh shader (`ms_6_5`) into a **mesh** function. The payload size and the
//!   threadgroup sizes come from their reflection.
//! * `ID3D12GraphicsCommandList6::DispatchMesh(x, y, z)` maps to
//!   `drawMeshThreadgroups(x,y,z, AS numthreads, MS numthreads)`. Without an amplification stage,
//!   the grid launches mesh threadgroups directly.
//! * Bindings are the same as for every other stage (heaps at 0/1, top-level argument buffer
//!   at 2). The argument table must be set for `STAGES` (object | mesh | fragment).
//!
//! The device reports `MeshShaderTier` 1 by default ([`enabled`]; set
//! `PORT_MESH_SHADERS=0` or `AW2_MESH_SHADERS=0` to disable).
//!
//! Limits that differ from D3D12:
//!
//! * An amplification shader may launch at most [`MAX_MESH_GRID_THREADGROUPS`] mesh
//!   threadgroups per object threadgroup. D3D12 allows 2^22, Metal 1024; larger grids are
//!   clamped by Metal. The native compiler requires a proven bound.
//! * The payload is capped at 16 KB on both APIs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use dxil_metal::root_signature::RootSignature;
use dxil_metal::{CompiledShader, MeshStages, StageInfo};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use crate::metal::indirect::{KernelPatch, MAX_PATCHES};
use crate::metal::indirect_icb::{MtlComputePso, MtlIcb};
use crate::metal::passtiming::{
    self, intern_pipeline_contributor, ContributorKey, PipelineVariantInputs,
};
use crate::metal::pipeline::lifecycle::{self, PipelineBuildReason};
use crate::metal::pipeline::{
    depth_stencil_state, effective_tbuf_masks, initial_tbuf_spec_masks, library,
    mix_tbuf_cache_key, needs_tbuf_spec_tracker, next_pso_uid, pso_cache,
    shader_function_descriptor_with_tbuf, MtlDepthStencil, MtlLibrary, MtlRenderPipeline, NativeDepth, PsoRef,
};
use crate::state::{BlendDesc, BlendState, DepthStencilState, RasterState};

/// `PORT_MESH_SHADERS` (legacy alias `AW2_MESH_SHADERS`, default **on**; `=0` disables):
/// report `D3D12_MESH_SHADER_TIER_1` and accept AS/MS pipelines on Metal 4.
pub fn enabled() -> bool {
    crate::metal::env_canonical_or_alias("PORT_MESH_SHADERS", "AW2_MESH_SHADERS")
        .is_none_or(|v| crate::metal::parse_bool_knob(&v))
}

/// Render stages that read the argument table in a mesh pass.
pub const STAGES: MTLRenderStages = MTLRenderStages::Object.union(MTLRenderStages::Mesh).union(MTLRenderStages::Fragment);

/// D3D12: each `DispatchMesh` dimension is at most 65535...
pub const MAX_DISPATCH_DIM: u32 = 65535;
/// ...and the product at most 2^22.
pub const MAX_DISPATCH_GROUPS: u64 = 1 << 22;
/// Metal's limit on mesh threadgroups launched by one object threadgroup.
pub const MAX_MESH_GRID_THREADGROUPS: u32 = 1024;
/// Payload limit on both APIs.
pub const MAX_PAYLOAD_BYTES: u32 = 16384;

/// Pipeline-stream subobjects of a mesh PSO (`D3D12_PIPELINE_STATE_STREAM_DESC` with AS/MS).
pub struct MeshDesc<'a> {
    /// Amplification shader (`D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS`, 24), optional.
    pub amplification: Option<&'a [u8]>,
    /// Mesh shader (`..._MS`, 25).
    pub mesh: &'a [u8],
    pub pixel: Option<&'a [u8]>,
    pub blend: BlendDesc,
    pub sample_mask: u32,
    pub raster: RasterState,
    pub depth_stencil: DepthStencilState,
    /// `NumRenderTargets` entries.
    pub rtv_formats: Vec<u32>,
    pub dsv_format: u32,
    pub sample_count: u32,
}

/// Distinct `PipelineCache` archive key salt for the ICB-capable mesh PSO variant
/// (`MTL4IndirectCommandBufferSupportState::Enabled`).
const MESH_ICB_PSO_KEY_SALT: u128 = 0x9b5a_2d41_e7c8_304f_61c2_88b0_4f19_a73d;

struct SendMeshIcbDesc(Retained<MTL4MeshRenderPipelineDescriptor>);
unsafe impl Send for SendMeshIcbDesc {}
unsafe impl Sync for SendMeshIcbDesc {}

struct MeshTbufSpec {
    has_read: bool,
    has_write: bool,
    read_volatile: bool,
    write_volatile: bool,
    as_has_fc: bool,
    ms_has_fc: bool,
    ps_has_fc: bool,
    has_as_native_spec: bool,
    has_ms_native_spec: bool,
    has_ps_native_spec: bool,
    base_primary_key: u128,
    base_icb_key: u128,
    base_contrib: ContributorKey,
    spec_read: AtomicU64,
    spec_write: AtomicU64,
    spec_gen: AtomicU64,
    icb_spec_read: AtomicU64,
    icb_spec_write: AtomicU64,
    has_override: AtomicBool,
    has_icb_override: AtomicBool,
    alib: Option<Retained<MtlLibrary>>,
    mlib: Retained<MtlLibrary>,
    plib: Option<Retained<MtlLibrary>>,
    primary_mu: Mutex<Retained<MTL4MeshRenderPipelineDescriptor>>,
    icb_mu: Mutex<Retained<MTL4MeshRenderPipelineDescriptor>>,
    override_pso: RwLock<Option<(Retained<MtlRenderPipeline>, u64)>>,
    override_icb_pso: RwLock<Option<Retained<MtlRenderPipeline>>>,
    retired: Mutex<Vec<Retained<MtlRenderPipeline>>>,
    admission_state: Arc<AtomicU8>,
    native_spec: RwLock<HashMap<(u32, u32, u32), Retained<MtlRenderPipeline>>>,
}
unsafe impl Send for MeshTbufSpec {}
unsafe impl Sync for MeshTbufSpec {}

pub struct MeshPipeline {
    pub(crate) uid: u64,
    pub(crate) contrib_id: AtomicU32,
    pub(crate) icb_contrib_id: AtomicU32,
    pub pso: Retained<MtlRenderPipeline>,
    /// Retained descriptor + archive key for lazy ICB-capable compilation ([`Self::icb_pso`]).
    icb_desc: Option<(SendMeshIcbDesc, u128, ContributorKey)>,
    icb_pso: OnceLock<Result<Retained<MtlRenderPipeline>, String>>,
    tbuf_spec: Option<Arc<MeshTbufSpec>>,
    waves: stages::Waves,
    pub rs: Arc<RootSignature>,
    pub raster: RasterState,
    pub blend: BlendState,
    pub depth_stencil: Retained<MtlDepthStencil>,
    pub(crate) native_depth: NativeDepth,
    /// Only installed on eligible read-only equality draws. Also prewarmed
    /// for the corresponding portable recipe, where depth state is absent.
    pub(crate) fragment_visibility: Option<Retained<MtlComputePso>>,
    /// Same raster state, one checked selector kernel, separate device keys.
    pub(crate) fragment_filters: Option<prepared::Pipelines>,
    pub depth_bounds: bool,
    pub rtv_formats: Vec<u32>,
    pub dsv_format: u32,
    pub sample_count: u32,
    /// Amplification `numthreads`, if there is an amplification stage.
    pub object_threads: Option<[u32; 3]>,
    /// Mesh `numthreads`.
    pub mesh_threads: [u32; 3],
    /// `payloadMemoryLength` (0 without an amplification stage).
    pub payload_bytes: u32,
    pub amplification: Option<Arc<CompiledShader>>,
    pub mesh: Arc<CompiledShader>,
    pub pixel: Option<Arc<CompiledShader>>,
    /// Resource classes the object or mesh stage may read through SRVs/UAVs
    /// ([`crate::metal::pipeline::stage_reads_resources`]).
    pub pre_raster_reads: u8,
    /// Whether the object, mesh, or pixel stage may write through UAVs.
    pub writes_uav: bool,
    /// Zero-salt MSC + AIR reflection exact stage flags (`AW2_SM66_GFX_STAGE_EXACT=1`).
    pub sm66_pre_raster_reads: u8,
    pub sm66_ms_as_reads_cbv: bool,
    pub sm66_writes_uav: bool,
    pub sm66_narrowed: bool,
    /// Whether the object or mesh stage alone may write through UAVs (`AW2_LIST_START_RENDER_SPLIT=1`).
    pub ms_as_writes_uav: bool,
    /// Whether the pixel stage alone may write through UAVs (`AW2_RP_KEEP_WRITE_EXACT=1`).
    pub ps_writes_uav: bool,
    /// Resource classes (`READS_TEX | READS_BUF`, including CBVs) the pixel stage may read
    /// (`0` for depth-only `pixel == None` passes; `AW2_RP_KEEP_WRITE_EXACT=1`).
    pub ps_read_classes: u8,
    /// SRV/UAV-only resource classes (`READS_TEX | READS_BUF`, excluding CBVs) the pixel stage
    /// may read (`AW2_PS_SRV_CLASS_EXACT=1`).
    pub ps_srv_uav_classes: u8,
    /// Whether object, mesh, or pixel stage may read or write any UAV (`AW2_RP_KEEP_WRITE_EXACT=1`).
    pub uses_uav: bool,
    /// True when the fragment shader declares MSC's ROV uniform buffer
    /// (`struct.UniformFramentStruct` / `bufROG` at fragment `buffer(5)`).
    pub ps_uses_rov: bool,
    /// Zero-salt per-stage binding profiles (`AW2_GFX_DESC_TABLE_EXACT=1`).
    pub as_access: Option<crate::metal::pipeline::ComputeAccess>,
    pub ms_access: crate::metal::pipeline::ComputeAccess,
    pub ps_access: Option<crate::metal::pipeline::ComputeAccess>,
    /// Precompiled per-stage slot-extraction plans.
    #[allow(dead_code)]
    pub(crate) as_plans: Option<crate::metal::pipeline::StageSlotPlans>,
    #[allow(dead_code)]
    pub(crate) ms_plans: crate::metal::pipeline::StageSlotPlans,
    #[allow(dead_code)]
    pub(crate) ps_plans: Option<crate::metal::pipeline::StageSlotPlans>,
    /// Embedded handle-kind profiles (eliminating `HK_PROFILE_REGISTRY.read()` on draw).
    pub as_hk_profile: Option<crate::metal::pipeline::HandleKindProfile>,
    pub ms_hk_profile: crate::metal::pipeline::HandleKindProfile,
    pub ps_hk_profile: Option<crate::metal::pipeline::HandleKindProfile>,
}
unsafe impl Send for MeshPipeline {}
unsafe impl Sync for MeshPipeline {}

fn product(t: [u32; 3]) -> u32 {
    t[0].saturating_mul(t[1]).saturating_mul(t[2])
}

fn mtl_size(t: [u32; 3]) -> MTLSize {
    MTLSize { width: t[0] as usize, height: t[1] as usize, depth: t[2] as usize }
}

mod stages;
mod visibility;
mod prepared;

impl MeshPipeline {
    #[inline(always)]
    pub(crate) fn active_contrib_id(&self) -> u32 {
        self.contrib_id.load(Ordering::Relaxed)
    }

    #[inline(always)]
    pub(crate) fn active_icb_contrib_id(&self) -> u32 {
        let id = self.icb_contrib_id.load(Ordering::Relaxed);
        if id != 0 { id } else { self.contrib_id.load(Ordering::Relaxed) }
    }

    pub fn new(rs: Arc<RootSignature>, d: &MeshDesc, label: &str) -> Result<MeshPipeline, String> {
        Self::new_with_all_opts(
            rs,
            d,
            label,
            crate::metal::pipeline::shader_immutable_opt(),
            crate::metal::pipeline::shader_pso_opt_v2(),
        )
    }

    pub fn new_with_opts(
        rs: Arc<RootSignature>,
        d: &MeshDesc,
        label: &str,
        immut_opt: bool,
    ) -> Result<MeshPipeline, String> {
        Self::new_with_all_opts(rs, d, label, immut_opt, crate::metal::pipeline::shader_pso_opt_v2())
    }

    pub fn new_with_all_opts(
        rs: Arc<RootSignature>,
        d: &MeshDesc,
        label: &str,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<MeshPipeline, String> {
        let rs_for_manifest = rs.clone();
        let out = Self::new_in_cache(pso_cache()?, rs, d, label, immut_opt, pso_opt_v2)?;
        crate::metal::pso_manifest::note_mesh(&rs_for_manifest, d, immut_opt, pso_opt_v2, out.pending_icb_key());
        Ok(out)
    }

    fn can_elide_pixel(
        d: &MeshDesc<'_>,
        pixel: Option<&CompiledShader>,
        rs: &RootSignature,
        blend: &BlendState,
        mtl_rtvs: &[MTLPixelFormat; 8],
        rtv_count: usize,
    ) -> bool {
        // Unlike `MTL4RenderPipelineDescriptor`, `MTL4MeshRenderPipelineDescriptor`
        // requires a non-nil `fragmentFunctionDescriptor` whenever any color
        // attachment has a non-`Invalid` pixel format (even with an empty write
        // mask). Only elide a side-effect-free pixel shader on depth/stencil-only
        // mesh pipelines where every color attachment is `Invalid`.
        if mtl_rtvs
            .iter()
            .take(rtv_count)
            .any(|&pf| pf != MTLPixelFormat::Invalid)
        {
            return false;
        }
        let full_mask = if d.sample_count >= 32 {
            u32::MAX
        } else {
            (1u32 << d.sample_count.max(1)) - 1
        };
        d.pixel.zip(pixel).is_some_and(|(b, p)| {
            crate::metal::pipeline::can_elide_null_fragment(
                b,
                p,
                rs,
                blend,
                mtl_rtvs,
                rtv_count,
                d.sample_mask & full_mask != full_mask,
            )
        })
    }

    fn mesh_pso_base_cache_key(
        amp_key: Option<u128>,
        mesh_key: u128,
        pixel_key: Option<u128>,
        blend: crate::state::BlendState,
        d: &MeshDesc,
        payload_bytes: u32,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> u128 {
        let mut key = dxil_metal::hash::KeyHasher::new("d3d12-metal mesh pso v2");
        if let Some(a) = amp_key {
            key.u128(a);
        }
        key.u128(mesh_key);
        if let Some(p) = pixel_key {
            key.u128(p);
        } else if let Some(mask) = crate::metal::pipeline::partial_sample_mask(d.sample_count, d.sample_mask) {
            key.u32(0x534d_534b).u32(mask);
        }
        crate::metal::pipeline::RenderPsoStateKey::new(blend, &d.rtv_formats, d.sample_count, payload_bytes)
            .write_to(&mut key);
        let mut pso_key = key.finish();
        if immut_opt {
            pso_key ^= crate::metal::pipeline::IMMUTABLE_OPT_KEY_SALT;
        }
        if pso_opt_v2 {
            pso_key ^= crate::metal::pipeline::SHADER_PSO_OPT_V2_SALT;
        }
        pso_key
    }

    /// Computes the exact `PipelineCache` render key(s) for a portable mesh recipe without
    /// creating any Metal libraries or pipelines. Call inside `run_cache_only`.
    pub(crate) fn expected_cache_keys(
        rs: &RootSignature,
        d: &MeshDesc,
        with_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<Vec<crate::metal::pso_manifest::ExpectedCacheKey>, String> {
        use crate::metal::pso_manifest::ExpectedCacheKey::{Compute, Render};
        let (blend, mtl_rtvs, rtv_count) =
            crate::metal::pipeline::resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        let MeshStages { amplification, mesh, mut pixel } =
            stages::compile(rs, d, &blend, immut_opt, pso_opt_v2)?;
        if Self::can_elide_pixel(d, pixel.as_deref(), rs, &blend, &mtl_rtvs, rtv_count) {
            pixel = None;
        }
        let (mesh_threads, mesh_payload) = match mesh.reflection.info {
            StageInfo::Mesh { threadgroup_size, max_payload_size_in_bytes, .. } => {
                (threadgroup_size, max_payload_size_in_bytes)
            }
            ref other => return Err(format!("mesh shader without mesh reflection: {other:?}")),
        };
        let (object_threads, payload_bytes) = match amplification.as_ref().map(|a| &a.reflection.info) {
            None => (None, 0),
            Some(StageInfo::Amplification { threadgroup_size, max_payload_size_in_bytes }) => {
                (Some(*threadgroup_size), (*max_payload_size_in_bytes).max(mesh_payload))
            }
            Some(other) => {
                return Err(format!("amplification shader without amplification reflection: {other:?}"));
            }
        };
        if payload_bytes > MAX_PAYLOAD_BYTES {
            return Err(format!("payload of {payload_bytes} bytes exceeds {MAX_PAYLOAD_BYTES}"));
        }
        if product(mesh_threads) == 0 || object_threads.is_some_and(|t| product(t) == 0) {
            return Err(format!("empty threadgroup (AS {object_threads:?}, MS {mesh_threads:?})"));
        }
        let (as_r, as_w) = amplification
            .as_ref()
            .map_or((false, false), |a| dxil_metal::air_tbuf::shader_tbuf_fc_flags(&a.reflection));
        let (ms_r, ms_w) = dxil_metal::air_tbuf::shader_tbuf_fc_flags(&mesh.reflection);
        let (ps_r, ps_w) = pixel
            .as_ref()
            .map_or((false, false), |p| dxil_metal::air_tbuf::shader_tbuf_fc_flags(&p.reflection));
        let has_tbuf_r = as_r || ms_r || ps_r;
        let has_tbuf_w = as_w || ms_w || ps_w;
        let (_, _, init_r, init_w) = initial_tbuf_spec_masks(rs, has_tbuf_r, has_tbuf_w);

        let pso_key = Self::mesh_pso_base_cache_key(
            amplification.as_ref().map(|a| a.key),
            mesh.key,
            pixel.as_ref().map(|p| p.key),
            blend,
            d,
            payload_bytes,
            immut_opt,
            pso_opt_v2,
        );
        let mix = |base| mix_tbuf_cache_key(base, has_tbuf_r, has_tbuf_w, init_r, init_w);
        let primary = mix(pso_key);
        let filters = prepared::Plan::for_draw(d, &mesh, pixel.as_deref(), primary)?;
        let mut out = vec![Render(filters.as_ref().map_or(primary, |plan| plan.ordinary))];
        if with_icb {
            out.push(Render(mix(pso_key ^ MESH_ICB_PSO_KEY_SALT)));
        }
        if let Some(check) = visibility::Companion::plan(d, &mesh, pixel.as_deref())? {
            out.push(Compute(check.key));
        }
        if let Some(plan) = filters {
            out.push(Compute(plan.check));
            out.push(Render(plan.render));
        }
        Ok(out)
    }

    pub(crate) fn new_in_cache(
        cache: &dxil_metal::pso_cache::PipelineCache,
        rs: Arc<RootSignature>,
        d: &MeshDesc,
        label: &str,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<MeshPipeline, String> {
        let (blend, mtl_rtvs, rtv_count) =
            crate::metal::pipeline::resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        if !blend.unsupported_logic_ops.is_empty() {
            log::warn!(target: "d3d", "mesh PSO: unsupported logic ops {:?} (blending off)", blend.unsupported_logic_ops.as_slice());
        }
        let MeshStages { amplification, mesh, mut pixel } =
            stages::compile(&rs, d, &blend, immut_opt, pso_opt_v2)?;
        let elided_null_ps =
            Self::can_elide_pixel(d, pixel.as_deref(), &rs, &blend, &mtl_rtvs, rtv_count);
        if elided_null_ps {
            pixel = None;
        }
        let (mesh_threads, mesh_payload) = match mesh.reflection.info {
            StageInfo::Mesh { threadgroup_size, max_payload_size_in_bytes, .. } => (threadgroup_size, max_payload_size_in_bytes),
            ref other => return Err(format!("mesh shader without mesh reflection: {other:?}")),
        };
        let (object_threads, payload_bytes) = match amplification.as_ref().map(|a| &a.reflection.info) {
            None => (None, 0),
            Some(StageInfo::Amplification { threadgroup_size, max_payload_size_in_bytes }) => {
                (Some(*threadgroup_size), (*max_payload_size_in_bytes).max(mesh_payload))
            }
            Some(other) => return Err(format!("amplification shader without amplification reflection: {other:?}")),
        };
        if payload_bytes > MAX_PAYLOAD_BYTES {
            return Err(format!("payload of {payload_bytes} bytes exceeds {MAX_PAYLOAD_BYTES}"));
        }
        if product(mesh_threads) == 0 || object_threads.is_some_and(|t| product(t) == 0) {
            return Err(format!("empty threadgroup (AS {object_threads:?}, MS {mesh_threads:?})"));
        }

        let alib = amplification.as_ref().map(|a| library(a)).transpose()?;
        let mlib = library(&mesh)?;
        let plib = pixel.as_ref().map(|p| library(p)).transpose()?;
        let (as_r, as_w) = amplification
            .as_ref()
            .map_or((false, false), |a| dxil_metal::air_tbuf::shader_tbuf_fc_flags(&a.reflection));
        let (ms_r, ms_w) = dxil_metal::air_tbuf::shader_tbuf_fc_flags(&mesh.reflection);
        let (ps_r, ps_w) = pixel
            .as_ref()
            .map_or((false, false), |p| dxil_metal::air_tbuf::shader_tbuf_fc_flags(&p.reflection));
        let has_tbuf_r = as_r || ms_r || ps_r;
        let has_tbuf_w = as_w || ms_w || ps_w;
        let (read_vol, write_vol, init_r, init_w) =
            initial_tbuf_spec_masks(&rs, has_tbuf_r, has_tbuf_w);
        let obj_fn = match (&amplification, &alib) {
            (Some(a), Some(l)) => Some(shader_function_descriptor_with_tbuf(l, a, (init_r, init_w))),
            _ => None,
        };
        let mesh_fn = shader_function_descriptor_with_tbuf(&mlib, &mesh, (init_r, init_w));
        let frag_fn = match (&pixel, &plib) {
            (Some(p), Some(l)) => Some(shader_function_descriptor_with_tbuf(l, p, (init_r, init_w))),
            _ => crate::metal::pipeline::partial_sample_mask(d.sample_count, d.sample_mask)
                .map(crate::metal::clear::static_sample_mask_fragment)
                .transpose()?,
        };
        let colors =
            crate::metal::pipeline::NativeFragment::linked_colors(&mesh, pixel.as_deref())?;
        let ds = if d.dsv_format == 0 { DepthStencilState::without_depth_stencil() } else { d.depth_stencil };
        let fragment_visibility = visibility::Companion::plan(d, &mesh, pixel.as_deref())?
            .map(|check| check.build(cache, plib.as_deref().ok_or("missing pixel library")?))
            .transpose()?
            .filter(|_| visibility::eligible(&ds, &d.raster, &blend));
        let build_desc = |icb_support: bool| -> Retained<MTL4MeshRenderPipelineDescriptor> {
            let desc = MTL4MeshRenderPipelineDescriptor::new();
            if let Some(f) = &obj_fn {
                desc.setObjectFunctionDescriptor(Some(f));
            }
            desc.setMeshFunctionDescriptor(Some(&mesh_fn));
            if let Some(f) = &frag_fn {
                desc.setFragmentFunctionDescriptor(Some(f));
            }
            if !label.is_empty() {
                desc.setLabel(Some(&NSString::from_str(label)));
            }
            if let Some(t) = object_threads {
                let obj_total = product(t) as usize;
                desc.setMaxTotalThreadsPerObjectThreadgroup(obj_total);
                desc.setRequiredThreadsPerObjectThreadgroup(mtl_size(t));
                if immut_opt {
                    desc.setObjectThreadgroupSizeIsMultipleOfThreadExecutionWidth(obj_total.is_multiple_of(32));
                }
                // Metal wants a multiple of 16 bytes.
                desc.setPayloadMemoryLength(payload_bytes.next_multiple_of(16) as usize);
                desc.setMaxTotalThreadgroupsPerMeshGrid(MAX_MESH_GRID_THREADGROUPS as usize);
            }
            let mesh_total = product(mesh_threads) as usize;
            desc.setMaxTotalThreadsPerMeshThreadgroup(mesh_total);
            desc.setRequiredThreadsPerMeshThreadgroup(mtl_size(mesh_threads));
            if immut_opt {
                desc.setMeshThreadgroupSizeIsMultipleOfThreadExecutionWidth(mesh_total.is_multiple_of(32));
                crate::metal::pipeline::apply_immutable_pipeline_options(&desc);
                desc.setSupportObjectBinaryLinking(false);
                desc.setSupportMeshBinaryLinking(false);
                desc.setSupportFragmentBinaryLinking(false);
                desc.setColorAttachmentMappingState(MTL4LogicalToPhysicalColorAttachmentMappingState::Identity);
            }
            if icb_support {
                desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Enabled);
            } else if immut_opt {
                desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
            }
            if pso_opt_v2 {
                unsafe { desc.setMaxVertexAmplificationCount(1) };
                desc.setAlphaToOneState(MTL4AlphaToOneState::Disabled);
            }
            let ca = desc.colorAttachments();
            crate::metal::pipeline::apply_color_attachments(
                &ca,
                &mtl_rtvs,
                &d.rtv_formats,
                &blend,
                pso_opt_v2,
                colors,
            );
            unsafe { desc.setRasterSampleCount(d.sample_count.max(1) as usize) };
            desc.setAlphaToCoverageState(if blend.alpha_to_coverage {
                MTL4AlphaToCoverageState::Enabled
            } else {
                MTL4AlphaToCoverageState::Disabled
            });
            desc
        };

        let pso_key = Self::mesh_pso_base_cache_key(
            amplification.as_ref().map(|a| a.key),
            mesh.key,
            pixel.as_ref().map(|p| p.key),
            blend,
            d,
            payload_bytes,
            immut_opt,
            pso_opt_v2,
        );

        let desc = build_desc(false);
        let icb_base_key = pso_key ^ MESH_ICB_PSO_KEY_SALT;
        let primary_key =
            mix_tbuf_cache_key(pso_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
        let filter_plan = prepared::Plan::for_draw(d, &mesh, pixel.as_deref(), primary_key)?;
        let (base_primary_key, primary_key) = if let Some(plan) = &filter_plan {
            prepared::request_bindings(&desc);
            // A filter plan excludes typed buffer specialization. Binding
            // reflection is part of the device identity even at generation 0.
            (plan.ordinary, plan.ordinary)
        } else {
            (pso_key, primary_key)
        };
        let build_tok = lifecycle::begin_build();
        let (pso, build_meta) = cache
            .render_pipeline_with_meta(Some(primary_key), &desc)
            .map_err(|e| format!("mesh render pipeline: {e}"))?;
        let waves = stages::Waves::new(d, mesh.producer.is_native())?;
        waves.check(&pso)?;
        let fragment_filters = filter_plan
            .map(|plan| {
                let lib = plib.as_deref().ok_or("missing filter library")?;
                let prepared = plan.build(cache, lib, &build_desc(false))?;
                waves.check(&prepared.render)?;
                Ok::<_, String>(prepared)
            })
            .transpose()?
            .filter(|pair| prepared::uses_root(&pso) && prepared::uses_root(&pair.render));
        let uid = next_pso_uid();
        let portable_recipe_key =
            (passtiming::enabled() || lifecycle::enabled() || cfg!(test)).then(|| {
                crate::metal::pso_manifest::mesh_recipe_key(&rs, d, false, immut_opt, pso_opt_v2)
            });
        let shader_key = mesh.key as u64
            ^ pixel.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1))
            ^ amplification.as_ref().map_or(0, |s| (s.key as u64).rotate_left(2));
        let stages = passtiming::StageArtifacts {
            as_: amplification.as_deref(),
            ms: Some(&mesh),
            ps: pixel.as_deref(),
            ..Default::default()
        };
        let contrib_key = ContributorKey {
            shader_key,
            tag: None,
            pso_kind: "mesh",
            pso_uid: uid,
            portable_recipe_key,
            base_device_key: Some(base_primary_key),
            device_key: Some(primary_key),
            stages: stages.keys(),
            stage_producers: stages.producers(),
            variant: PipelineVariantInputs {
                tbuf_has_read: has_tbuf_r,
                tbuf_has_write: has_tbuf_w,
                tbuf_read_volatile: read_vol,
                tbuf_write_volatile: write_vol,
                tbuf_read_mask: init_r,
                tbuf_write_mask: init_w,
                tbuf_spec_gen: 0,
                icb_enabled: false,
                lazy_icb: true,
                pin_tg: false,
                threadgroup: mesh_threads,
                immut_opt,
                pso_opt_v2,
                null_ps_elided: elided_null_ps,
                sched_salt: 0,
            },
        };
        let contrib_id = intern_pipeline_contributor(&contrib_key);
        lifecycle::finish_build(
            build_tok,
            uid,
            contrib_id,
            contrib_key.clone(),
            PipelineBuildReason::Create,
            build_meta,
        );
        let has_as_native_spec =
            amplification.as_deref().is_some_and(crate::metal::shader_has_native_spec);
        let has_ms_native_spec = crate::metal::shader_has_native_spec(&mesh);
        let has_ps_native_spec =
            pixel.as_deref().is_some_and(crate::metal::shader_has_native_spec);
        let ps_uses_rov = pixel
            .as_ref()
            .is_some_and(|p| crate::metal::pipeline::cached_metallib_uses_rov_uniform(p));
        let init_admission = crate::metal::native_policy::initial_graphics_admission(
            crate::metal::native_policy::AdmissionMode::active(),
            amplification
                .as_deref()
                .into_iter()
                .chain(std::iter::once(mesh.as_ref()))
                .chain(pixel.as_deref()),
            ps_uses_rov || fragment_visibility.is_some() || fragment_filters.is_some(),
        );
        let (icb_desc, tbuf_spec) =
            if needs_tbuf_spec_tracker(has_tbuf_r, has_tbuf_w, read_vol, write_vol)
                || has_as_native_spec
                || has_ms_native_spec
                || has_ps_native_spec
                || init_admission != crate::metal::native_policy::ADMIT_ALWAYS
            {
                (
                    None,
                    Some(Arc::new(MeshTbufSpec {
                        has_read: has_tbuf_r,
                        has_write: has_tbuf_w,
                        read_volatile: read_vol,
                        write_volatile: write_vol,
                        as_has_fc: as_r || as_w,
                        ms_has_fc: ms_r || ms_w,
                        ps_has_fc: ps_r || ps_w,
                        has_as_native_spec,
                        has_ms_native_spec,
                        has_ps_native_spec,
                        base_primary_key,
                        base_icb_key: icb_base_key,
                        base_contrib: contrib_key,
                        spec_read: AtomicU64::new(init_r),
                        spec_write: AtomicU64::new(init_w),
                        spec_gen: AtomicU64::new(0),
                        icb_spec_read: AtomicU64::new(if has_tbuf_r && read_vol {
                            u64::MAX
                        } else {
                            0
                        }),
                        icb_spec_write: AtomicU64::new(if has_tbuf_w && write_vol {
                            u64::MAX
                        } else {
                            0
                        }),
                        has_override: AtomicBool::new(false),
                        has_icb_override: AtomicBool::new(false),
                        alib,
                        mlib,
                        plib,
                        primary_mu: Mutex::new(desc),
                        icb_mu: Mutex::new(build_desc(true)),
                        override_pso: RwLock::new(None),
                        override_icb_pso: RwLock::new(None),
                        retired: Mutex::new(Vec::new()),
                        admission_state: Arc::new(AtomicU8::new(init_admission)),
                        native_spec: RwLock::new(HashMap::new()),
                    })),
                )
            } else {
                let icb_key =
                    mix_tbuf_cache_key(icb_base_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
                let mut icb_contrib = contrib_key;
                icb_contrib.base_device_key = Some(icb_base_key);
                icb_contrib.device_key = Some(icb_key);
                icb_contrib.variant.icb_enabled = true;
                (Some((SendMeshIcbDesc(build_desc(true)), icb_key, icb_contrib)), None)
            };
        let ms_sum = crate::metal::pipeline::ShaderStageSummary::new(d.mesh, &mesh, &rs);
        let as_sum = amplification
            .as_ref()
            .zip(d.amplification)
            .map(|(a, b)| (a, b, crate::metal::pipeline::ShaderStageSummary::new(b, a, &rs)));
        let ps_sum = pixel
            .as_ref()
            .zip(d.pixel)
            .map(|(p, b)| (p, b, crate::metal::pipeline::ShaderStageSummary::new(b, p, &rs)));
        let msc_usage = crate::metal::pipeline::msc_stage_usage();
        let sm66_gfx = crate::metal::pipeline::sm66_gfx_stage_exact();
        let base_use_msc = pso_opt_v2 || msc_usage;
        let dxil_pre_raster = ms_sum.stage_reads_resources(&mesh, false)
            | as_sum.as_ref().map_or(0, |(a, _, s)| s.stage_reads_resources(a, false));
        let base_pre_raster = if base_use_msc {
            ms_sum.stage_reads_resources(&mesh, true)
                | as_sum.as_ref().map_or(0, |(a, _, s)| s.stage_reads_resources(a, true))
        } else {
            dxil_pre_raster
        };
        let sm66_pre_raster_reads = ms_sum.stage_srv_uav_classes(&mesh, &rs, true)
            | as_sum.as_ref().map_or(0, |(a, _, s)| s.stage_srv_uav_classes(a, &rs, true));
        let dxil_ms_as_cbv = ms_sum.stage_may_read_cbv(&rs, false)
            || as_sum.as_ref().is_some_and(|(_, _, s)| s.stage_may_read_cbv(&rs, false));
        let sm66_ms_as_reads_cbv = ms_sum.stage_may_read_cbv(&rs, true)
            || as_sum.as_ref().is_some_and(|(_, _, s)| s.stage_may_read_cbv(&rs, true));
        let ms_as_writes_uav = ms_sum.shader_writes_uav(true)
            || as_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_uav(true));
        let ps_writes_uav = ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_uav(true));
        if ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_buf_uav()) {
            crate::metal::pipeline::note_frag_buf_write();
        }
        let sm66_writes_uav = ms_as_writes_uav || ps_writes_uav;
        let dxil_writes_uav = ms_sum.shader_writes_uav(false)
            || as_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_uav(false))
            || ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_uav(false));
        let base_writes_uav = if base_use_msc { sm66_writes_uav } else { dxil_writes_uav };
        let pre_raster_reads = if sm66_gfx { sm66_pre_raster_reads } else { base_pre_raster };
        let writes_uav = if sm66_gfx { sm66_writes_uav } else { base_writes_uav };
        let (ps_srv_uav_classes, ps_read_classes) = match &ps_sum {
            Some((p, _, s)) => {
                let srv_uav = s.stage_srv_uav_classes(p, &rs, true);
                let mut m = srv_uav;
                if s.stage_may_read_cbv(&rs, true) {
                    m |= crate::metal::pipeline::READS_BUF;
                }
                (srv_uav, m)
            }
            None => (0, 0),
        };
        let uses_uav = writes_uav
            || ms_sum.shader_uses_uav(&rs)
            || as_sum.as_ref().is_some_and(|(_, _, s)| s.shader_uses_uav(&rs))
            || ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_uses_uav(&rs));
        let both_classes = crate::metal::pipeline::READS_TEX | crate::metal::pipeline::READS_BUF;
        let msc_proven = ms_sum.msc_proven()
            && as_sum.as_ref().is_none_or(|(_, _, s)| s.msc_proven())
            && ps_sum.as_ref().is_none_or(|(_, _, s)| s.msc_proven());
        let sm66_narrowed = sm66_pre_raster_reads != dxil_pre_raster
            || sm66_ms_as_reads_cbv != dxil_ms_as_cbv
            || sm66_writes_uav != dxil_writes_uav
            || (msc_proven
                && (sm66_pre_raster_reads != both_classes
                    || !sm66_writes_uav
                    || ps_read_classes != both_classes
                    || !uses_uav));
        if msc_usage
            && !pso_opt_v2
            && (pre_raster_reads != both_classes || !writes_uav)
        {
            crate::metal::encstats::inc(&crate::metal::encstats::c::msc_stage_usage_hit);
        }
        let (as_access, as_hk_profile) = match &as_sum {
            Some((a, b, s)) => {
                let (acc, hk) = s.for_stage(b, &rs, a, false);
                (Some(acc), Some(hk))
            }
            None => (None, None),
        };
        let (ms_access, ms_hk_profile) = ms_sum.for_stage(d.mesh, &rs, &mesh, false);
        let (ps_access, ps_hk_profile) = match &ps_sum {
            Some((p, b, s)) => {
                let (acc, hk) = s.for_stage(b, &rs, p, false);
                (Some(acc), Some(hk))
            }
            None => (None, None),
        };
        let ps_writes_uav = ps_writes_uav || ps_uses_rov;
        let writes_uav = writes_uav || ps_uses_rov;
        let sm66_writes_uav = sm66_writes_uav || ps_uses_rov;
        let uses_uav = uses_uav || ps_uses_rov;
        let as_plans = as_access.as_ref().map(crate::metal::pipeline::StageSlotPlans::from_access);
        let ms_plans = crate::metal::pipeline::StageSlotPlans::from_access(&ms_access);
        let ps_plans = ps_access.as_ref().map(crate::metal::pipeline::StageSlotPlans::from_access);
        Ok(MeshPipeline {
            uid,
            waves,
            contrib_id: AtomicU32::new(contrib_id),
            icb_contrib_id: AtomicU32::new(0),
            pre_raster_reads,
            writes_uav,
            sm66_pre_raster_reads,
            sm66_ms_as_reads_cbv,
            sm66_writes_uav,
            sm66_narrowed,
            ms_as_writes_uav,
            ps_writes_uav,
            ps_read_classes,
            ps_srv_uav_classes,
            uses_uav,
            ps_uses_rov,
            as_access,
            ms_access,
            ps_access,
            as_plans,
            ms_plans,
            ps_plans,
            as_hk_profile,
            ms_hk_profile,
            ps_hk_profile,
            pso,
            icb_desc,
            icb_pso: OnceLock::new(),
            tbuf_spec,
            rs,
            raster: d.raster,
            blend,
            depth_stencil: depth_stencil_state(&ds)?,
            native_depth: NativeDepth::new(mesh.producer.is_native(), d.dsv_format, &ds),
            fragment_visibility,
            fragment_filters,
            depth_bounds: ds.depth_bounds,
            rtv_formats: d.rtv_formats.clone(),
            dsv_format: d.dsv_format,
            sample_count: d.sample_count.max(1),
            object_threads,
            mesh_threads,
            payload_bytes,
            amplification,
            mesh,
            pixel,
        })
    }

    /// Monotonic primary-specialization generation (`0` for the initial PSO; incremented on
    /// every `air_tbuf` primary re-specialization so render encoders sharing this
    /// `Arc<MeshPipeline>` rebind after another list re-specializes it).
    #[inline(always)]
    pub fn tbuf_spec_gen(&self) -> u64 {
        self.tbuf_spec.as_ref().map_or(0, |s| s.spec_gen.load(Ordering::Acquire))
    }

    /// Returns `(admit_native, probe)` for a direct `DispatchMesh`.
    /// `probe` is `Some` only on the first-draw projection probe under
    /// `AdmissionMode::Auto` for an unguarded `Profile::Compat` mesh pipeline.
    #[inline]
    pub(crate) fn admission_probe(&self) -> (bool, Option<Arc<AtomicU8>>) {
        use crate::metal::native_policy::{DIRECT_ALWAYS, PROBE_FIRST};
        if !self.mesh.producer.is_native() {
            return (false, None);
        }
        let Some(spec) = &self.tbuf_spec else {
            return (true, None);
        };
        match spec.admission_state.load(Ordering::Acquire) {
            DIRECT_ALWAYS => (false, None),
            PROBE_FIRST => (true, Some(spec.admission_state.clone())),
            _ => (true, None),
        }
    }

    /// True when ordinary direct `DispatchMesh` calls require native admission
    /// (zero `Arc` refcount traffic on the hot path).
    #[inline]
    pub(crate) fn admits_native(&self) -> bool {
        if !self.mesh.producer.is_native() {
            return false;
        }
        self.tbuf_spec.as_ref().is_none_or(|s| {
            s.admission_state.load(Ordering::Relaxed) != crate::metal::native_policy::DIRECT_ALWAYS
        })
    }

    /// Returns `true` when AS, MS, or PS declares the native `pf_spec_flags`
    /// function constant (and no `air_tbuf` re-specialization tracker is active).
    #[inline(always)]
    pub fn has_native_spec(&self) -> bool {
        self.tbuf_spec.as_ref().is_some_and(|s| {
            (s.has_as_native_spec || s.has_ms_native_spec || s.has_ps_native_spec)
                && !s.has_read
                && !s.has_write
        })
    }

    /// Return a cached primary mesh `MTLRenderPipelineState` specialized with
    /// `pf_spec_flags` for AS/MS/PS, along with a generation tag (bit 63 set).
    pub fn specialize_flags(
        &self,
        as_flags: u32,
        ms_flags: u32,
        ps_flags: u32,
    ) -> Result<(PsoRef<'_, MtlRenderPipeline>, u64), String> {
        let Some(ref spec) = self.tbuf_spec else {
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        };
        if spec.has_read || spec.has_write {
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        }
        let mask = crate::metal::PF_SPEC_ALL_MASK;
        let af = if spec.has_as_native_spec { as_flags & mask } else { 0 };
        let mf = if spec.has_ms_native_spec { ms_flags & mask } else { 0 };
        let pf = if spec.has_ps_native_spec { ps_flags & mask } else { 0 };
        if af == 0 && mf == 0 && pf == 0 {
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        }
        let tag = (1u64 << 63) | (u64::from(af) << 32) | (u64::from(mf) << 16) | u64::from(pf);
        if let Some(cached) = spec.native_spec.read().unwrap().get(&(af, mf, pf)) {
            return Ok((PsoRef::Owned(cached.clone()), tag));
        }
        let desc = spec.primary_mu.lock().unwrap();
        if let Some(cached) = spec.native_spec.read().unwrap().get(&(af, mf, pf)) {
            return Ok((PsoRef::Owned(cached.clone()), tag));
        }
        let make_fd = |lib: &MtlLibrary, shader: &CompiledShader, flags: u32| {
            let bytes = flags.to_le_bytes();
            let ov = [(
                dxil_metal::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                MTLDataType::UInt,
                bytes.as_slice(),
            )];
            crate::metal::pipeline::specialize_constants(
                lib,
                &shader.function_name,
                shader.reflection.needs_function_constants,
                &shader.reflection.function_constants,
                &ov,
                (0, 0),
            )
        };
        if spec.has_as_native_spec {
            if let (Some(a), Some(l)) = (&self.amplification, &spec.alib) {
                desc.setObjectFunctionDescriptor(Some(&make_fd(l, a, af)));
            }
        }
        if spec.has_ms_native_spec {
            desc.setMeshFunctionDescriptor(Some(&make_fd(&spec.mlib, &self.mesh, mf)));
        }
        if spec.has_ps_native_spec {
            if let (Some(p), Some(l)) = (&self.pixel, &spec.plib) {
                desc.setFragmentFunctionDescriptor(Some(&make_fd(l, p, pf)));
            }
        }
        let combined = (u128::from(af) << 64) | (u128::from(mf) << 32) | u128::from(pf);
        let salt = 0x5046_4d45_5348_5350_u128 ^ combined.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let key = spec.base_primary_key ^ salt;
        let (new_pso, _) = pso_cache()?
            .render_pipeline_with_meta(Some(key), &desc)
            .map_err(|e| format!("mesh render pipeline (native spec {af:#x}/{mf:#x}/{pf:#x}): {e}"))?;
        self.waves.check(&new_pso)?;
        spec.native_spec.write().unwrap().insert((af, mf, pf), new_pso.clone());
        Ok((PsoRef::Owned(new_pso), tag))
    }

    /// Returns `true` if a new software typed-buffer format or swizzle was created after this
    /// mesh pipeline's last primary specialization.
    #[inline(always)]
    pub fn needs_tbuf_respec(&self) -> bool {
        let Some(ref spec) = self.tbuf_spec else {
            return false;
        };
        if !spec.has_read && !spec.has_write {
            return false;
        }
        let (cur_r, cur_w) = crate::metal::views::active_sw_typed_masks();
        (spec.has_read && (cur_r & !spec.spec_read.load(Ordering::Acquire)) != 0)
            || (spec.has_write && (cur_w & !spec.spec_write.load(Ordering::Acquire)) != 0)
    }

    /// Returns the up-to-date primary mesh `MTLRenderPipelineState`, lazily re-specializing only
    /// when new software typed-buffer formats appear after PSO creation.
    #[inline(always)]
    pub fn active_pso(&self) -> Result<PsoRef<'_, MtlRenderPipeline>, String> {
        self.active_pso_with_gen().map(|(pso, _)| pso)
    }

    /// Like [`Self::active_pso`], also returning the exact primary specialization generation of
    /// the returned Metal PSO for per-encoder bind tracking across shared pipelines.
    #[inline(always)]
    pub fn active_pso_with_gen(&self) -> Result<(PsoRef<'_, MtlRenderPipeline>, u64), String> {
        let Some(ref spec) = self.tbuf_spec else {
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        };
        if !spec.has_read && !spec.has_write {
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        }
        let (cur_r, cur_w) = crate::metal::views::active_sw_typed_masks();
        let need_r = spec.has_read && (cur_r & !spec.spec_read.load(Ordering::Acquire)) != 0;
        let need_w = spec.has_write && (cur_w & !spec.spec_write.load(Ordering::Acquire)) != 0;
        if !need_r && !need_w {
            if !spec.has_override.load(Ordering::Acquire) {
                return Ok((PsoRef::Borrowed(&self.pso), 0));
            }
            if let Some((ref ov, gen)) = *spec.override_pso.read().unwrap() {
                return Ok((PsoRef::Owned(ov.clone()), gen));
            }
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        }
        self.respecialize_tbuf(spec, false)
    }

    /// Returns an up-to-date ICB-capable mesh `MTLRenderPipelineState`.
    #[inline(always)]
    pub fn active_icb_pso(&self) -> Result<PsoRef<'_, MtlRenderPipeline>, String> {
        let Some(ref spec) = self.tbuf_spec else {
            return self.icb_pso().map(PsoRef::Borrowed);
        };
        let (cur_r, cur_w) = crate::metal::views::active_sw_typed_masks();
        let compiled = spec.has_icb_override.load(Ordering::Acquire);
        let need_r = spec.has_read && (cur_r & !spec.icb_spec_read.load(Ordering::Acquire)) != 0;
        let need_w = spec.has_write && (cur_w & !spec.icb_spec_write.load(Ordering::Acquire)) != 0;
        if compiled && !need_r && !need_w {
            if let Some(ref ov) = *spec.override_icb_pso.read().unwrap() {
                return Ok(PsoRef::Owned(ov.clone()));
            }
        }
        self.respecialize_tbuf(spec, true).map(|(pso, _)| pso)
    }

    fn apply_tbuf_function_descriptors(
        &self,
        spec: &MeshTbufSpec,
        desc: &MTL4MeshRenderPipelineDescriptor,
        eff_r: u64,
        eff_w: u64,
    ) {
        if spec.as_has_fc {
            if let (Some(a), Some(l)) = (&self.amplification, &spec.alib) {
                desc.setObjectFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
                    l,
                    a,
                    (eff_r, eff_w),
                )));
            }
        }
        if spec.ms_has_fc {
            desc.setMeshFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
                &spec.mlib,
                &self.mesh,
                (eff_r, eff_w),
            )));
        }
        if spec.ps_has_fc {
            if let (Some(p), Some(l)) = (&self.pixel, &spec.plib) {
                desc.setFragmentFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
                    l,
                    p,
                    (eff_r, eff_w),
                )));
            }
        }
    }

    #[cold]
    fn respecialize_tbuf(
        &self,
        spec: &MeshTbufSpec,
        for_icb: bool,
    ) -> Result<(PsoRef<'_, MtlRenderPipeline>, u64), String> {
        let desc = if for_icb {
            spec.icb_mu.lock().unwrap()
        } else {
            spec.primary_mu.lock().unwrap()
        };
        let (cur_r, cur_w) = crate::metal::views::active_sw_typed_masks();
        let (eff_r, eff_w) = effective_tbuf_masks(
            spec.has_read,
            spec.has_write,
            spec.read_volatile,
            spec.write_volatile,
            cur_r,
            cur_w,
        );
        if for_icb {
            let compiled = spec.has_icb_override.load(Ordering::Acquire);
            let need_r = spec.has_read && (cur_r & !spec.icb_spec_read.load(Ordering::Acquire)) != 0;
            let need_w = spec.has_write && (cur_w & !spec.icb_spec_write.load(Ordering::Acquire)) != 0;
            if compiled && !need_r && !need_w {
                if let Some(ref ov) = *spec.override_icb_pso.read().unwrap() {
                    return Ok((PsoRef::Owned(ov.clone()), 0));
                }
            }
        } else {
            let need_r = spec.has_read && (cur_r & !spec.spec_read.load(Ordering::Acquire)) != 0;
            let need_w = spec.has_write && (cur_w & !spec.spec_write.load(Ordering::Acquire)) != 0;
            if !need_r && !need_w {
                if let Some((ref ov, gen)) = *spec.override_pso.read().unwrap() {
                    return Ok((PsoRef::Owned(ov.clone()), gen));
                }
                return Ok((PsoRef::Borrowed(&self.pso), 0));
            }
        }
        self.apply_tbuf_function_descriptors(spec, &desc, eff_r, eff_w);
        let base = if for_icb { spec.base_icb_key } else { spec.base_primary_key };
        let key = mix_tbuf_cache_key(base, spec.has_read, spec.has_write, eff_r, eff_w);
        let build_tok = lifecycle::begin_build();
        let (new_pso, build_meta) = pso_cache()?
            .render_pipeline_with_meta(Some(key), &desc)
            .map_err(|e| format!("mesh render pipeline (tbuf respec, icb={for_icb}): {e}"))?;
        self.waves.check(&new_pso)?;
        if for_icb {
            let first_icb = !spec.has_icb_override.load(Ordering::Acquire);
            if first_icb {
                crate::metal::pso_manifest::note_lazy_icb(spec.base_icb_key);
            }
            let mut variant_key = spec.base_contrib.clone();
            variant_key.base_device_key = Some(spec.base_icb_key);
            variant_key.device_key = Some(key);
            variant_key.variant.icb_enabled = true;
            variant_key.variant.tbuf_read_mask = eff_r;
            variant_key.variant.tbuf_write_mask = eff_w;
            let new_cid = intern_pipeline_contributor(&variant_key);
            self.icb_contrib_id.store(new_cid, Ordering::Release);
            lifecycle::finish_build(
                build_tok,
                self.uid,
                new_cid,
                variant_key,
                if first_icb { PipelineBuildReason::LazyIcb } else { PipelineBuildReason::TbufRespec },
                build_meta,
            );
            let prev = spec.override_icb_pso.write().unwrap().replace(new_pso.clone());
            if let Some(old) = prev {
                spec.retired.lock().unwrap().push(old);
            }
            spec.icb_spec_read.store(eff_r, Ordering::Release);
            spec.icb_spec_write.store(eff_w, Ordering::Release);
            spec.has_icb_override.store(true, Ordering::Release);
            Ok((PsoRef::Owned(new_pso), 0))
        } else {
            let next_gen = spec.spec_gen.load(Ordering::Relaxed).wrapping_add(1);
            let mut variant_key = spec.base_contrib.clone();
            variant_key.device_key = Some(key);
            variant_key.variant.tbuf_read_mask = eff_r;
            variant_key.variant.tbuf_write_mask = eff_w;
            variant_key.variant.tbuf_spec_gen = next_gen;
            let new_cid = intern_pipeline_contributor(&variant_key);
            self.contrib_id.store(new_cid, Ordering::Release);
            lifecycle::finish_build(
                build_tok,
                self.uid,
                new_cid,
                variant_key,
                PipelineBuildReason::TbufRespec,
                build_meta,
            );
            let prev = spec.override_pso.write().unwrap().replace((new_pso.clone(), next_gen));
            if let Some((old, _)) = prev {
                spec.retired.lock().unwrap().push(old);
            }
            // Publish override -> spec_gen -> spec_read/write (Release) so any encoder that
            // observes !needs_tbuf_respec() (Acquire) is guaranteed to see the bumped spec_gen.
            spec.has_override.store(true, Ordering::Release);
            spec.spec_gen.store(next_gen, Ordering::Release);
            spec.spec_read.store(eff_r, Ordering::Release);
            spec.spec_write.store(eff_w, Ordering::Release);
            Ok((PsoRef::Owned(new_pso), next_gen))
        }
    }

    /// Lazily compile and return the `MTL4IndirectCommandBufferSupportState::Enabled`
    /// variant of this mesh pipeline for GPU-encoded `ExecuteIndirect(DispatchMesh)` ICBs.
    pub fn icb_pso(&self) -> Result<&MtlRenderPipeline, String> {
        if let Some(ref spec) = self.tbuf_spec {
            return self
                .icb_pso
                .get_or_init(|| {
                    let desc = spec.icb_mu.lock().unwrap();
                    let (r, w) = crate::metal::views::active_sw_typed_masks();
                    let (eff_r, eff_w) = effective_tbuf_masks(
                        spec.has_read,
                        spec.has_write,
                        spec.read_volatile,
                        spec.write_volatile,
                        r,
                        w,
                    );
                    self.apply_tbuf_function_descriptors(spec, &desc, eff_r, eff_w);
                    let key = mix_tbuf_cache_key(
                        spec.base_icb_key,
                        spec.has_read,
                        spec.has_write,
                        eff_r,
                        eff_w,
                    );
                    let build_tok = lifecycle::begin_build();
                    let (pso, build_meta) = pso_cache()?
                        .render_pipeline_with_meta(Some(key), &desc)
                        .map_err(|e| format!("mesh ICB render pipeline: {e}"))?;
                    self.waves.check(&pso)?;
                    crate::metal::pso_manifest::note_lazy_icb(spec.base_icb_key);
                    let mut variant_key = spec.base_contrib.clone();
                    variant_key.base_device_key = Some(spec.base_icb_key);
                    variant_key.device_key = Some(key);
                    variant_key.variant.icb_enabled = true;
                    variant_key.variant.tbuf_read_mask = eff_r;
                    variant_key.variant.tbuf_write_mask = eff_w;
                    let new_cid = intern_pipeline_contributor(&variant_key);
                    self.icb_contrib_id.store(new_cid, Ordering::Release);
                    lifecycle::finish_build(
                        build_tok,
                        self.uid,
                        new_cid,
                        variant_key,
                        PipelineBuildReason::LazyIcb,
                        build_meta,
                    );
                    if !spec.has_icb_override.load(Ordering::Acquire) {
                        *spec.override_icb_pso.write().unwrap() = Some(pso.clone());
                        spec.icb_spec_read.store(eff_r, Ordering::Release);
                        spec.icb_spec_write.store(eff_w, Ordering::Release);
                        spec.has_icb_override.store(true, Ordering::Release);
                    }
                    Ok(pso)
                })
                .as_deref()
                .map_err(|e| e.clone());
        }
        let res = self.icb_pso.get_or_init(|| {
            let (desc, key, icb_contrib) = self
                .icb_desc
                .as_ref()
                .ok_or_else(|| "mesh pipeline missing ICB descriptor".to_string())?;
            let build_tok = lifecycle::begin_build();
            let (pso, build_meta) = pso_cache()?
                .render_pipeline_with_meta(Some(*key), &desc.0)
                .map_err(|e| format!("mesh ICB render pipeline: {e}"))?;
            self.waves.check(&pso)?;
            crate::metal::pso_manifest::note_lazy_icb(*key);
            let new_cid = intern_pipeline_contributor(&icb_contrib);
            self.icb_contrib_id.store(new_cid, Ordering::Release);
            lifecycle::finish_build(
                build_tok,
                self.uid,
                new_cid,
                icb_contrib.clone(),
                PipelineBuildReason::LazyIcb,
                build_meta,
            );
            Ok(pso)
        });
        res.as_deref().map_err(|e| e.clone())
    }
}

// ---------------------------------------------------------------------------
// GPU-encoded Mesh ExecuteIndirect ICB (`MTLIndirectCommandTypeDrawMeshThreadgroups`)
// ---------------------------------------------------------------------------

/// Parameters uploaded for the GPU mesh ICB expander (`aw2_ei_mesh_icb_vs` / `aw2_ei_mesh_icb`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MeshIcbParams {
    /// `MTLResourceID` of the mesh `MTLIndirectCommandBuffer`.
    pub icb: u64,
    pub args: u64,
    pub count: u64,
    pub tlab_out: u64,
    pub tlab_in: u64,
    pub pred: u64,
    /// `MTLIndirectCommandBufferExecutionRange` (`{ location, length }`) written by thread 0.
    pub range_out: u64,
    pub heap: u64,
    pub sampler_heap: u64,
    pub tlab_static: u64,
    pub stride: u32,
    pub max_count: u32,
    pub work_offset: u32,
    pub location: u32,
    pub tlab_size: u32,
    pub tlab_stride: u32,
    pub npatch: u32,
    pub pred_op: u32,
    pub obj_threads: [u32; 3],
    pub mesh_threads: [u32; 3],
    pub has_object: u32,
    pub has_ps: u32,
    pub patches: [KernelPatch; MAX_PATCHES],
}
const _: () = assert!(std::mem::size_of::<MeshIcbParams>() == 10 * 8 + 16 * 4 + MAX_PATCHES * 16);

impl Default for MeshIcbParams {
    fn default() -> Self {
        // SAFETY: plain-old-data.
        unsafe { std::mem::zeroed() }
    }
}

impl MeshIcbParams {
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: `MeshIcbParams` is `#[repr(C)]` with no padding bytes.
        unsafe {
            std::slice::from_raw_parts(self as *const Self as *const u8, std::mem::size_of::<Self>())
        }
    }
}

pub(crate) const MESH_ICB_SRC: &str = r#"
#include <metal_stdlib>
using namespace metal;

namespace mesh_expansion {
struct Patch { uint src; uint dst; uint dwords; uint kind; };
struct MeshIcbParams {
    command_buffer icb;
    ulong args, count, tlab_out, tlab_in, pred, range_out;
    ulong heap, sampler_heap, tlab_static;
    uint stride, max_count, work_offset, location, tlab_size, tlab_stride, npatch, pred_op;
    uint obj_x, obj_y, obj_z;
    uint mesh_x, mesh_y, mesh_z;
    uint has_object, has_ps;
    Patch patches[16];
};

template <typename T> static inline device T* ptr(ulong va) { return reinterpret_cast<device T*>(va); }
static inline uint rd(device const uchar* p, uint off) { return *(device const uint*)(p + off); }

static inline void bind_mesh_buf(thread render_command& rc, ulong va, uint index, uint has_object, uint has_ps) {
    if (va != 0ul) {
        if (has_object != 0u) rc.set_object_buffer(ptr<uchar>(va), index);
        rc.set_mesh_buffer(ptr<uchar>(va), index);
        if (has_ps != 0u) rc.set_fragment_buffer(ptr<uchar>(va), index);
    }
}

static void encode_mesh(constant MeshIcbParams& p, uint i) {
    uint n = p.count != 0ul ? min(ptr<uint>(p.count)[0], p.max_count) : p.max_count;
    if (p.pred != 0ul) {
        ulong pv = ptr<ulong>(p.pred)[0];
        if ((p.pred_op == 0u && pv == 0ul) || (p.pred_op != 0u && pv != 0ul)) n = 0u;
    }
    if (i == 0u) {
        device uint* r = ptr<uint>(p.range_out);
        r[0] = p.location;
        r[1] = n;
    }
    if (i >= n) return;
    device const uchar* cmd = ptr<uchar>(p.args) + (ulong)i * p.stride;
    uint gx = rd(cmd, p.work_offset);
    uint gy = rd(cmd, p.work_offset + 4u);
    uint gz = rd(cmd, p.work_offset + 8u);

    // Recycled StorageModePrivate ICB slots retain prior commands, so empty grids must reset.
    render_command rc(p.icb, p.location + i);
    if (gx == 0u || gy == 0u || gz == 0u) {
        rc.reset();
        return;
    }

    ulong tl = p.tlab_static;
    if (p.tlab_out != 0ul) {
        device uchar* t = ptr<uchar>(p.tlab_out) + (ulong)i * p.tlab_stride;
        device const uchar* tin = ptr<uchar>(p.tlab_in);
        uint b16 = p.tlab_size & ~15u;
        for (uint b = 0u; b < b16; b += 16u) *(device uint4*)(t + b) = *(device const uint4*)(tin + b);
        for (uint b = b16; b < p.tlab_size; b += 4u) *(device uint*)(t + b) = *(device const uint*)(tin + b);
        for (uint k = 0u; k < p.npatch; ++k) {
            Patch q = p.patches[k];
            for (uint w = 0u; w < q.dwords; ++w) {
                *(device uint*)(t + q.dst + 4u * w) = q.kind == 1u ? i : rd(cmd, q.src + 4u * w);
            }
        }
        tl = p.tlab_out + (ulong)i * p.tlab_stride;
    }

    bind_mesh_buf(rc, p.heap, 0u, p.has_object, p.has_ps);
    bind_mesh_buf(rc, p.sampler_heap, 1u, p.has_object, p.has_ps);
    bind_mesh_buf(rc, tl, 2u, p.has_object, p.has_ps);
    uint3 obj_tg = p.has_object != 0u ? uint3(p.obj_x, p.obj_y, p.obj_z) : uint3(1u, 1u, 1u);
    rc.draw_mesh_threadgroups(uint3(gx, gy, gz), obj_tg, uint3(p.mesh_x, p.mesh_y, p.mesh_z));
}

} // namespace mesh_expansion

kernel void aw2_ei_mesh_icb(constant mesh_expansion::MeshIcbParams& p [[buffer(0)]], uint i [[thread_position_in_grid]]) {
    mesh_expansion::encode_mesh(p, i);
}

vertex void aw2_ei_mesh_icb_vs(constant mesh_expansion::MeshIcbParams& p [[buffer(0)]], uint i [[vertex_id]]) {
    mesh_expansion::encode_mesh(p, i);
}
"#;

/// GPU compute expansion for mesh commands, including bundled archive replay.
pub fn mesh_icb_kernel() -> Result<&'static MtlComputePso, String> {
    crate::metal::indirect::utility::Kernel::Mesh.get()
}

/// Explicitly request the in-pass mesh expander for these attachments.
/// ExecuteIndirect can also use compute when the render descriptor misses.
pub fn mesh_icb_expander(
    rtv_formats: &[u32],
    sample_count: u32,
) -> Result<Retained<MtlRenderPipeline>, String> {
    crate::metal::indirect::utility::Expander::Mesh.get(rtv_formats, sample_count)
}

struct MeshIcbChunk {
    icb: Retained<MtlIcb>,
    cap: u32,
    off: u32,
    has_object: bool,
}
unsafe impl Send for MeshIcbChunk {}

impl Drop for MeshIcbChunk {
    fn drop(&mut self) {
        if let Some(d) = crate::metal::device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.icb));
        }
    }
}

/// Ref-counted owner of a [`MeshIcbChunk`].
///
/// Both the recording-level table ([`ACTIVE_MESH_ICBS`], held until `CommandList::begin`
/// or `CommandAllocator::reset`/`Drop`) and every outstanding GPU submission's
/// [`MeshIcbLease`] hold an [`Arc<MeshIcbChunkGuard>`]. The chunk is only recycled back
/// into [`MESH_ICB_POOL`] (or dropped to remove residency) once the recording is released
/// **and** every submitted GPU execution referencing it has completed.
struct MeshIcbChunkGuard {
    chunk: Mutex<Option<MeshIcbChunk>>,
}

impl Drop for MeshIcbChunkGuard {
    fn drop(&mut self) {
        let Some(mut c) = self.chunk.lock().unwrap().take() else {
            return;
        };
        c.off = 0;
        let mut pool = MESH_ICB_POOL.lock().unwrap();
        if pool.len() < MAX_POOLED_MESH_ICBS {
            pool.push(c);
        }
    }
}

struct RecordedMeshIcbs {
    alloc_key: usize,
    chunks: Vec<Arc<MeshIcbChunkGuard>>,
}

/// GPU-completion-guarded lease returned to [`Queue::defer_release`] on every submission
/// of a command buffer carrying mesh ICBs.
pub(crate) struct MeshIcbLease {
    _chunks: Vec<Arc<MeshIcbChunkGuard>>,
}
unsafe impl Send for MeshIcbLease {}

const MAX_POOLED_MESH_ICBS: usize = 16;

static MESH_ICB_POOL: Mutex<Vec<MeshIcbChunk>> = Mutex::new(Vec::new());
static ACTIVE_MESH_ICBS: OnceLock<Mutex<HashMap<usize, RecordedMeshIcbs>>> = OnceLock::new();
static ACTIVE_MESH_ICB_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Fast lock-free check used on queue submit and allocator/list reset so non-mesh paths
/// pay one atomic load.
#[inline]
pub(crate) fn has_active_mesh_icbs() -> bool {
    ACTIVE_MESH_ICB_COUNT.load(Ordering::Acquire) > 0
}

/// Retain a [`MeshIcbLease`] for one GPU submission of `cb_ptr` without releasing
/// recording-level ownership, so a closed command list submitted multiple times without
/// `Reset` tracks every outstanding execution and never recycles its ICBs prematurely.
pub(crate) fn retain_mesh_icbs_for_cb(cb_ptr: usize) -> Option<MeshIcbLease> {
    if !has_active_mesh_icbs() {
        return None;
    }
    let map = ACTIVE_MESH_ICBS.get()?;
    let guard = map.lock().unwrap();
    let rec = guard.get(&cb_ptr)?;
    if rec.chunks.is_empty() {
        None
    } else {
        Some(MeshIcbLease { _chunks: rec.chunks.clone() })
    }
}

/// Release recording-level mesh ICB ownership for `cb_ptr` when `CommandList::begin`
/// starts a new recording on `cb_ptr`. Any in-flight GPU submission still holds its own
/// [`MeshIcbLease`] clone until GPU completion.
pub(crate) fn release_mesh_icbs_for_cb(cb_ptr: usize) {
    if !has_active_mesh_icbs() {
        return;
    }
    let Some(map) = ACTIVE_MESH_ICBS.get() else {
        return;
    };
    let removed = map.lock().unwrap().remove(&cb_ptr);
    if removed.is_some() {
        ACTIVE_MESH_ICB_COUNT.fetch_sub(1, Ordering::AcqRel);
    }
    drop(removed);
}

/// Release recording-level mesh ICB ownership for every command buffer recorded on
/// `alloc_key` when `CommandAllocator::reset` or `Drop` runs. Any in-flight GPU
/// submission still holds its own [`MeshIcbLease`] clone until GPU completion.
pub(crate) fn release_mesh_icbs_for_alloc(alloc_key: usize) {
    if alloc_key == 0 || !has_active_mesh_icbs() {
        return;
    }
    let Some(map) = ACTIVE_MESH_ICBS.get() else {
        return;
    };
    let mut removed: Vec<RecordedMeshIcbs> = Vec::new();
    {
        let mut guard = map.lock().unwrap();
        let keys: Vec<usize> = guard
            .iter()
            .filter_map(|(&k, v)| (v.alloc_key == alloc_key).then_some(k))
            .collect();
        for k in keys {
            if let Some(rec) = guard.remove(&k) {
                ACTIVE_MESH_ICB_COUNT.fetch_sub(1, Ordering::AcqRel);
                removed.push(rec);
            }
        }
    }
    drop(removed);
}

/// Allocate `count` mesh ICB command slots (`MTLIndirectCommandTypeDrawMeshThreadgroups`)
/// for command buffer `cb_ptr` (recorded on `alloc_key`), packing multiple draws per
/// command buffer into one ICB and recycling completed chunks from [`MESH_ICB_POOL`].
pub(crate) fn alloc_mesh_icb(
    cb_ptr: usize,
    alloc_key: usize,
    count: u32,
    has_object: bool,
) -> Result<(Retained<MtlIcb>, u32), String> {
    let need = count.max(1);
    let map = ACTIVE_MESH_ICBS.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let guard = map.lock().unwrap();
        if let Some(rec) = guard.get(&cb_ptr) {
            if rec.alloc_key == alloc_key {
                for g in &rec.chunks {
                    if Arc::strong_count(g) == 1 {
                        let mut slot = g.chunk.lock().unwrap();
                        if let Some(c) = slot.as_mut() {
                            if c.has_object == has_object && c.cap.saturating_sub(c.off) >= need {
                                let loc = c.off;
                                c.off += need;
                                return Ok((c.icb.clone(), loc));
                            }
                        }
                    }
                }
            }
        }
    }

    // Try recycling a GPU-completed chunk from the pool.
    let reused = {
        let mut pool = MESH_ICB_POOL.lock().unwrap();
        let best = pool
            .iter()
            .enumerate()
            .filter(|(_, c)| c.has_object == has_object && c.cap >= need)
            .min_by_key(|(_, c)| c.cap)
            .map(|(i, _)| i);
        best.map(|i| pool.swap_remove(i))
    };

    let mut chunk = match reused {
        Some(mut c) => {
            c.off = 0;
            c
        }
        None => {
            let d = crate::metal::device().ok_or("no Metal device")?;
            let cap = need.next_power_of_two().max(256);
            let desc = MTLIndirectCommandBufferDescriptor::new();
            desc.setCommandTypes(MTLIndirectCommandType::DrawMeshThreadgroups);
            desc.setInheritPipelineState(true);
            desc.setInheritBuffers(false);
            desc.setInheritDepthStencilState(true);
            desc.setInheritDepthBias(true);
            desc.setInheritDepthClipMode(true);
            desc.setInheritCullMode(true);
            desc.setInheritFrontFacingWinding(true);
            desc.setInheritTriangleFillMode(true);
            unsafe {
                desc.setMaxObjectBufferBindCount(if has_object { 3 } else { 0 });
                desc.setMaxMeshBufferBindCount(3);
                desc.setMaxFragmentBufferBindCount(3);
            }
            let opts = MTLResourceOptions::StorageModePrivate
                | MTLResourceOptions::HazardTrackingModeUntracked;
            let icb = unsafe {
                d.dev
                    .newIndirectCommandBufferWithDescriptor_maxCommandCount_options(
                        &desc,
                        cap as usize,
                        opts,
                    )
            }
            .ok_or_else(|| format!("newIndirectCommandBuffer(DrawMeshThreadgroups, {cap}) failed"))?;
            icb.setLabel(Some(&NSString::from_str("aw2 ExecuteIndirect Mesh ICB")));
            d.add_resident(ProtocolObject::from_ref(&*icb));
            MeshIcbChunk { icb, cap, off: 0, has_object }
        }
    };

    let loc = chunk.off;
    chunk.off += need;
    let out = chunk.icb.clone();
    let wrapped = Arc::new(MeshIcbChunkGuard { chunk: Mutex::new(Some(chunk)) });
    let mut guard = map.lock().unwrap();
    match guard.entry(cb_ptr) {
        std::collections::hash_map::Entry::Vacant(v) => {
            v.insert(RecordedMeshIcbs { alloc_key, chunks: vec![wrapped] });
            ACTIVE_MESH_ICB_COUNT.fetch_add(1, Ordering::AcqRel);
        }
        std::collections::hash_map::Entry::Occupied(mut o) => {
            let rec = o.get_mut();
            if rec.alloc_key != alloc_key {
                rec.alloc_key = alloc_key;
                rec.chunks.clear();
            }
            rec.chunks.push(wrapped);
        }
    }
    Ok((out, loc))
}

/// Validates `DispatchMesh` arguments against the D3D12 limits. `Ok(false)` means an empty
/// dispatch, which is a no-op.
pub fn check_dispatch(x: u32, y: u32, z: u32) -> Result<bool, String> {
    if x == 0 || y == 0 || z == 0 {
        return Ok(false);
    }
    if x > MAX_DISPATCH_DIM || y > MAX_DISPATCH_DIM || z > MAX_DISPATCH_DIM {
        return Err(format!("DispatchMesh({x}, {y}, {z}): dimension over {MAX_DISPATCH_DIM}"));
    }
    if x as u64 * y as u64 * z as u64 > MAX_DISPATCH_GROUPS {
        return Err(format!("DispatchMesh({x}, {y}, {z}): more than 2^22 threadgroups"));
    }
    Ok(true)
}

/// Encodes `DispatchMesh(x, y, z)` with `p`, which the caller has set on `enc` (pipeline state,
/// raster and depth-stencil state, argument table for [`STAGES`]).
pub fn encode_dispatch(enc: &ProtocolObject<dyn MTL4RenderCommandEncoder>, p: &MeshPipeline, x: u32, y: u32, z: u32) -> Result<(), String> {
    if !check_dispatch(x, y, z)? {
        return Ok(());
    }
    let object = mtl_size(p.object_threads.unwrap_or([1, 1, 1]));
    enc.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(mtl_size([x, y, z]), object, mtl_size(p.mesh_threads));
    Ok(())
}

/// Encodes one indirect `DispatchMesh` (an `ExecuteIndirect` command with a
/// `D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH` argument). `args_va` is the GPU address of a
/// `D3D12_DISPATCH_MESH_ARGUMENTS` ({x, y, z} u32), which has the same layout as
/// `MTLDispatchThreadgroupsIndirectArguments`, so Metal reads it in place. It must be
/// 4-byte aligned, and resident. D3D12's limits aren't checked: the GPU writes the values.
pub fn encode_dispatch_indirect(enc: &ProtocolObject<dyn MTL4RenderCommandEncoder>, p: &MeshPipeline, args_va: u64) -> Result<(), String> {
    if !args_va.is_multiple_of(4) {
        return Err(format!("DispatchMesh indirect arguments at {args_va:#x} are not 4-byte aligned"));
    }
    let object = mtl_size(p.object_threads.unwrap_or([1, 1, 1]));
    enc.drawMeshThreadgroupsWithIndirectBuffer_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(args_va, object, mtl_size(p.mesh_threads));
    Ok(())
}

/// Sets `p`'s pipeline-level state on `enc`: the pipeline, rasterizer and depth-stencil
/// state. Dynamic state (viewports, scissors, stencil ref, blend factor) is the command
/// list's job, exactly as for graphics PSOs.
pub fn apply_pipeline(enc: &ProtocolObject<dyn MTL4RenderCommandEncoder>, p: &MeshPipeline) {
    enc.setRenderPipelineState(&p.pso);
    p.raster.apply(enc);
    enc.setDepthStencilState(Some(&p.depth_stencil));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_limits() {
        assert_eq!(check_dispatch(0, 1, 1), Ok(false));
        assert_eq!(check_dispatch(1, 1, 1), Ok(true));
        assert_eq!(check_dispatch(65535, 64, 1), Ok(true));
        assert!(check_dispatch(65536, 1, 1).is_err());
        assert!(check_dispatch(65535, 65535, 1).is_err());
        assert_eq!(check_dispatch(1 << 11, 1 << 11, 1), Ok(true));
        assert!(check_dispatch(1 << 11, 1 << 11, 2).is_err());
    }

    #[test]
    fn stages_cover_object_mesh_fragment() {
        assert!(STAGES.contains(MTLRenderStages::Object | MTLRenderStages::Mesh | MTLRenderStages::Fragment));
        assert!(!STAGES.contains(MTLRenderStages::Vertex));
    }

    #[test]
    fn enabled_default_on_and_env_precedence() {
        let _lock = crate::metal::env_test_lock();
        let prev_p = std::env::var_os("PORT_MESH_SHADERS");
        let prev_a = std::env::var_os("AW2_MESH_SHADERS");
        struct Restore(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_MESH_SHADERS", v),
                    None => std::env::remove_var("PORT_MESH_SHADERS"),
                }
                match &self.1 {
                    Some(v) => std::env::set_var("AW2_MESH_SHADERS", v),
                    None => std::env::remove_var("AW2_MESH_SHADERS"),
                }
            }
        }
        let _restore = Restore(prev_p, prev_a);

        std::env::remove_var("PORT_MESH_SHADERS");
        std::env::remove_var("AW2_MESH_SHADERS");
        assert!(enabled(), "mesh shaders must default ON");

        // Legacy alias can disable.
        std::env::set_var("AW2_MESH_SHADERS", "0");
        assert!(!enabled());

        // Canonical overrides legacy alias in both directions.
        std::env::set_var("PORT_MESH_SHADERS", "1");
        assert!(enabled());

        std::env::set_var("AW2_MESH_SHADERS", "1");
        std::env::set_var("PORT_MESH_SHADERS", "0");
        assert!(!enabled());

        // Empty canonical falls back to legacy alias.
        std::env::set_var("PORT_MESH_SHADERS", "");
        assert!(enabled());
    }

    #[test]
    fn execute_indirect_mesh_icb_in_pass_count_patches_and_excess_rtv() {
        use crate::metal::cmdlist::{CommandAllocator, CommandList, TargetView};
        use crate::metal::indirect::{arg, IndirectLayout};
        use crate::metal::queue::{ListType, Queue};
        use crate::metal::resource::Resource;
        use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};

        let needs_msc = dxil_metal::CompilerPolicy::from_env().unwrap() == dxil_metal::CompilerPolicy::Msc
            && !matches!(dxil_metal::BackendKind::from_env(), Some(dxil_metal::BackendKind::CacheOnly));
        if (needs_msc && !dxil_metal::converter_available()) || crate::metal::device().is_none() {
            assert!(std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none());
            return;
        }
        const AS_BLOB: &[u8] = include_bytes!("../tests/fixtures/mesh.as.dxil");
        const MS_BLOB: &[u8] = include_bytes!("../tests/fixtures/mesh.ms.dxil");
        const MS_DIRECT_BLOB: &[u8] = include_bytes!("../tests/fixtures/mesh_direct.ms.dxil");
        const PS_BLOB: &[u8] = include_bytes!("../tests/fixtures/mesh.ps.dxil");
        const SIZE: usize = 64;
        const RGBA8: u32 = 28;

        let signed = |b: &[u8]| -> Vec<u8> {
            let mut v = b.to_vec();
            dxil_metal::dxbc::sign_container(&mut v).unwrap();
            v
        };
        let as_s = signed(AS_BLOB);
        let ms_s = signed(MS_BLOB);
        let msd_s = signed(MS_DIRECT_BLOB);
        let ps_s = signed(PS_BLOB);
        let rs = RootSignature::new_deferred(dxil_metal::RootSignatureDesc::from_blob(&as_s).expect("mesh test root sig"));
        let mut blend = BlendDesc::default();
        blend.RenderTarget[0].RenderTargetWriteMask = 0xf;
        let mk_pso = |amp: Option<&[u8]>, ms: &[u8]| -> Arc<MeshPipeline> {
            let md = MeshDesc {
                amplification: amp,
                mesh: ms,
                pixel: Some(&ps_s),
                blend,
                sample_mask: u32::MAX,
                raster: RasterState { cull: MTLCullMode::None, ..Default::default() },
                depth_stencil: DepthStencilState::default(),
                rtv_formats: vec![RGBA8],
                dsv_format: 0,
                sample_count: 1,
            };
            Arc::new(MeshPipeline::new(rs.clone(), &md, "mesh icb test pso").unwrap())
        };
        let pso_as = mk_pso(Some(&as_s), &ms_s);
        let pso_ms = mk_pso(None, &msd_s);

        let mk_tex = |label: &str| -> Resource {
            let d = ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: SIZE as u64,
                Height: SIZE as u32,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: RGBA8,
                SampleCount: 1,
                Flags: resource_flags::ALLOW_RENDER_TARGET,
                ..Default::default()
            };
            let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
            Resource::new_committed_default(&d, &hp, label).unwrap()
        };
        let mk_buf = |ty: u32, bytes: u64, label: &str| -> Resource {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: bytes,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            Resource::new_committed_default(&d, &hp, label).unwrap()
        };

        let rtv0 = mk_tex("mesh icb rtv0");
        // Bind a SECOND RTV via OMSetRenderTargets while drawing with a 1-RTV mesh PSO
        // to exercise both Task 2 (in-pass mesh ICB) and Task 4 (MTL_DEBUG_LAYER excess-RTV fix).
        let rtv1 = mk_tex("mesh icb excess rtv1");
        let args_buf = mk_buf(heap_type::UPLOAD, 256, "mesh icb args");
        let count_buf = mk_buf(heap_type::UPLOAD, 64, "mesh icb count");
        let rb0 = mk_buf(heap_type::READBACK, (SIZE * SIZE * 4) as u64, "mesh icb rb0");
        let rb1 = mk_buf(heap_type::READBACK, (SIZE * SIZE * 4) as u64, "mesh icb rb1");

        // Command layout: 4 root constants (param 0, dest 0, 4 dwords) + DispatchMesh (12 bytes) = 28B, stride 32B.
        let layout = IndirectLayout::new(
            32,
            &[
                (arg::CONSTANT, [0, 0, 4]),
                (arg::DISPATCH_MESH, [0, 0, 0]),
            ],
        )
        .unwrap();
        // Cmd 0: empty grid (0, 1, 1) -> must be reset/skipped by GPU expander.
        // Cmd 1: AS+MS dispatch (4, 1, 1) with cull_mask = 0b0010 (cull Q1), grey = 180.
        // Cmd 2: beyond count (= 2) -> would draw all 4 quads with grey = 250 if count ignored!
        // Cmd 3: beyond count (= 2).
        let cmds: [[u32; 8]; 4] = [
            [0b0000, 250, 0, 0, 0, 1, 1, 0],
            [0b0010, 180, 0, 0, 4, 1, 1, 0],
            [0b0000, 250, 0, 0, 4, 1, 1, 0],
            [0b0000, 250, 0, 0, 4, 1, 1, 0],
        ];
        unsafe {
            std::ptr::copy_nonoverlapping(
                cmds.as_ptr().cast::<u8>(),
                args_buf.cpu_ptr().unwrap(),
                std::mem::size_of_val(&cmds),
            );
            *(count_buf.cpu_ptr().unwrap() as *mut u32) = 2;
        }

        let q = Queue::new(ListType::Direct, "mesh icb test q").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();

        let tv0 = TargetView::rtv(&rtv0, None).unwrap();
        let tv1 = TargetView::rtv(&rtv1, None).unwrap();

        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&tv0, [0.0, 0.0, 0.0, 1.0], &[]).unwrap();
            l.clear_rtv(&tv1, [0.0, 1.0, 0.0, 1.0], &[]).unwrap();
        }
        l.set_render_targets(vec![tv0, tv1], None);
        l.set_viewports_raw(&[(0.0, 0.0, SIZE as f32, SIZE as f32, 0.0, 1.0)]);
        l.gfx_root.set_root_signature(rs.clone()).unwrap();
        l.gfx_root.set_constants(0, 0, &[0, 0, 0, 0]).unwrap();
        l.set_mesh_pipeline(pso_as.clone());

        // ExecuteIndirect(DispatchMesh) with count buffer + root-constant patch (AS+MS+PS).
        l.execute_indirect(
            &layout,
            4,
            args_buf.gpu_va,
            None,
            Some(count_buf.gpu_va),
        )
        .unwrap();

        // Now test MS-only (`has_object == false`) in the SAME open render pass without splitting:
        // Cmd 0 only draws Q3 with grey = 96; actually mesh_direct draws all 4 quads with grey = const[1].
        let args_ms = mk_buf(heap_type::UPLOAD, 128, "mesh icb args ms-only");
        let count_ms = mk_buf(heap_type::UPLOAD, 64, "mesh icb count ms-only");
        let cmds_ms: [[u32; 8]; 2] = [
            // Empty grid (skipped) -> keeps AS+MS output intact!
            [0, 12, 0, 0, 0, 1, 1, 0],
            // Beyond count=1 -> would overwrite Q1 if count ignored!
            [0, 240, 0, 0, 4, 1, 1, 0],
        ];
        unsafe {
            std::ptr::copy_nonoverlapping(
                cmds_ms.as_ptr().cast::<u8>(),
                args_ms.cpu_ptr().unwrap(),
                std::mem::size_of_val(&cmds_ms),
            );
            *(count_ms.cpu_ptr().unwrap() as *mut u32) = 1;
        }
        l.set_mesh_pipeline(pso_ms.clone());
        l.execute_indirect(
            &layout,
            2,
            args_ms.gpu_va,
            None,
            Some(count_ms.gpu_va),
        )
        .unwrap();

        l.barrier_list(&[
            crate::metal::cmdlist::Barrier::Transition(&rtv0 as *const Resource as usize, 0x4, 0x800),
            crate::metal::cmdlist::Barrier::Transition(&rtv1 as *const Resource as usize, 0x4, 0x800),
        ]);
        let fp = crate::layout::PlacedFootprint {
            offset: 0,
            format: RGBA8,
            width: SIZE as u32,
            height: SIZE as u32,
            depth: 1,
            row_pitch: (SIZE * 4) as u32,
            _pad: 0,
        };
        l.copy_texture_region(
            crate::metal::cmdlist::CopyLoc::Footprint(&rb0, fp),
            [0, 0, 0],
            crate::metal::cmdlist::CopyLoc::Subresource(&rtv0, 0),
            None,
        )
        .unwrap();
        l.copy_texture_region(
            crate::metal::cmdlist::CopyLoc::Footprint(&rb1, fp),
            [0, 0, 0],
            crate::metal::cmdlist::CopyLoc::Subresource(&rtv1, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        q.try_execute_command_lists(&mut [&mut l]).expect("mesh ICB submission");
        q.wait_idle();

        let px0 = unsafe {
            std::slice::from_raw_parts(rb0.cpu_ptr().unwrap() as *const [u8; 4], SIZE * SIZE)
        };
        let px1 = unsafe {
            std::slice::from_raw_parts(rb1.cpu_ptr().unwrap() as *const [u8; 4], SIZE * SIZE)
        };
        let quad = |px: &[[u8; 4]], qi: usize| -> [u8; 4] {
            let x = if qi & 1 == 1 { SIZE * 3 / 4 } else { SIZE / 4 };
            let y = if qi & 2 == 2 { SIZE * 3 / 4 } else { SIZE / 4 };
            px[y * SIZE + x]
        };
        // Check GPU-written arguments, count and predicate in both encodings.
        // When ICBs are supported, retain a second lease across allocator reset.
        {
            alloc.reset();
            let rtv_ms = mk_tex("mesh icb rtv_ms");
            let rb_ms = mk_buf(heap_type::READBACK, (SIZE * SIZE * 4) as u64, "mesh icb rb_ms");
            let args_up = mk_buf(heap_type::UPLOAD, 64, "mesh icb args_up");
            let cnt_up = mk_buf(heap_type::UPLOAD, 64, "mesh icb cnt_up");
            let pred_up = mk_buf(heap_type::UPLOAD, 64, "mesh icb pred_up");
            let args_def = mk_buf(heap_type::DEFAULT, 64, "mesh icb args_def");
            let cnt_def = mk_buf(heap_type::DEFAULT, 64, "mesh icb cnt_def");
            let pred_def = mk_buf(heap_type::DEFAULT, 64, "mesh icb pred_def");
            let c_m: [[u32; 8]; 1] = [[0, 123, 0, 0, 4, 1, 1, 0]];
            unsafe {
                std::ptr::copy_nonoverlapping(c_m.as_ptr().cast::<u8>(), args_up.cpu_ptr().unwrap(), 32);
                *(cnt_up.cpu_ptr().unwrap() as *mut u32) = 1;
                // D3D12_PREDICATION_OP_EQUAL_ZERO (0): pred == 1 -> do NOT skip.
                *(pred_up.cpu_ptr().unwrap() as *mut u64) = 1;
            }
            let tvm = TargetView::rtv(&rtv_ms, None).unwrap();
            l.begin(&alloc).unwrap();
            l.copy_buffer(&args_def, 0, &args_up, 0, 32).unwrap();
            l.copy_buffer(&cnt_def, 0, &cnt_up, 0, 4).unwrap();
            l.copy_buffer(&pred_def, 0, &pred_up, 0, 8).unwrap();
            // Transition COPY_DEST (0x400) -> INDIRECT_ARGUMENT (0x200) before in-pass expansion.
            l.barrier_list(&[
                crate::metal::cmdlist::Barrier::Transition(&args_def as *const Resource as usize, 0x400, 0x200),
                crate::metal::cmdlist::Barrier::Transition(&cnt_def as *const Resource as usize, 0x400, 0x200),
                crate::metal::cmdlist::Barrier::Transition(&pred_def as *const Resource as usize, 0x400, 0x200),
            ]);
            unsafe { l.clear_rtv(&tvm, [0.0, 0.0, 0.0, 1.0], &[]).unwrap(); }
            l.set_render_targets(vec![tvm], None);
            l.set_viewports_raw(&[(0.0, 0.0, SIZE as f32, SIZE as f32, 0.0, 1.0)]);
            l.gfx_root.set_root_signature(rs.clone()).unwrap();
            l.gfx_root.set_constants(0, 0, &[0, 0, 0, 0]).unwrap();
            l.set_mesh_pipeline(pso_ms.clone());
            l.set_predication(Some((pred_def.gpu_va, 0)));
            l.execute_indirect(&layout, 1, args_def.gpu_va, None, Some(cnt_def.gpu_va)).unwrap();
            l.set_predication(None);
            l.barrier_list(&[crate::metal::cmdlist::Barrier::Transition(
                &rtv_ms as *const Resource as usize,
                0x4,
                0x800,
            )]);
            l.copy_texture_region(
                crate::metal::cmdlist::CopyLoc::Footprint(&rb_ms, fp),
                [0, 0, 0],
                crate::metal::cmdlist::CopyLoc::Subresource(&rtv_ms, 0),
                None,
            ).unwrap();
            l.close().unwrap();

            let expect_icb = crate::metal::indirect_icb::enabled()
                && !crate::metal::device::shader_validation_enabled();
            let cb_ptr = Retained::as_ptr(&l.cb) as usize;
            q.try_execute_command_lists(&mut [&mut l]).expect("indirect mesh submission");
            q.wait_idle();
            assert_eq!(has_active_mesh_icbs(), expect_icb);
            let pxm = unsafe { std::slice::from_raw_parts(rb_ms.cpu_ptr().unwrap() as *const [u8; 4], SIZE * SIZE) };
            assert_eq!(quad(pxm, 0), [255, 0, 0, 255], "MS-only Q0 red");
            assert_eq!(quad(pxm, 1), [0, 255, 0, 255], "MS-only Q1 green");
            assert_eq!(quad(pxm, 2), [0, 0, 255, 255], "MS-only Q2 blue");
            assert_eq!(quad(pxm, 3), [123, 123, 123, 255], "MS-only Q3 patched grey=123");

            // Simulate a second outstanding submission lease on the still-closed list:
            // resetting the allocator drops recording-level ownership, while the chunk must
            // stay out of `MESH_ICB_POOL` until the second lease drops too.
            let lease2 = retain_mesh_icbs_for_cb(cb_ptr);
            assert_eq!(lease2.is_some(), expect_icb);
            let pool_before_reset = MESH_ICB_POOL.lock().unwrap().len();
            alloc.reset();
            assert!(
                !has_active_mesh_icbs(),
                "CommandAllocator::reset must release recording-level mesh ICB ownership"
            );
            assert_eq!(
                MESH_ICB_POOL.lock().unwrap().len(),
                pool_before_reset,
                "chunk must not recycle while an outstanding submission lease is still alive"
            );
            drop(lease2);
            let recycled = MESH_ICB_POOL.lock().unwrap().len();
            if expect_icb {
                assert!(recycled > pool_before_reset || recycled == MAX_POOLED_MESH_ICBS);
            } else {
                assert_eq!(recycled, pool_before_reset);
            }
        }
        assert_eq!(quad(px0, 0), [255, 0, 0, 255], "Q0 red");
        assert_eq!(quad(px0, 1), [0, 0, 0, 255], "Q1 must stay culled (count=2 + cull_mask=0b0010)");
        assert_eq!(quad(px0, 2), [0, 0, 255, 255], "Q2 blue");
        assert_eq!(quad(px0, 3), [180, 180, 180, 255], "Q3 must have patched grey=180");
        // Excess RTV1 must preserve its deferred green clear untouched!
        assert_eq!(quad(px1, 0), [0, 255, 0, 255], "excess RTV1 must preserve its green clear");
    }
}
