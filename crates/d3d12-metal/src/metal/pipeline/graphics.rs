//! Graphics and geometry-emulated pipelines, depth-stencil state cache, and
//! input-layout vertex format helpers.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use dxil_metal::pso_cache::PipelineCache;
use dxil_metal::root_signature::RootSignature;
use dxil_metal::{
    CompileOptions, CompiledShader, InputElement, ShaderPipeline, ShaderStage, StageInMode,
    StageInfo,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSArray, NSString};
use objc2_metal::*;

use crate::state::{BlendDesc, BlendState, DepthStencilState, RasterState};

use super::dxil_hk::HandleKindProfile;
use super::lifecycle::{self, PipelineBuildReason};
use super::opts::{
    gfx_lazy_icb, msc_stage_usage, note_frag_buf_write, shader_immutable_opt, shader_pso_opt_v2,
    sm66_gfx_stage_exact, RenderPsoStateKey, IMMUTABLE_OPT_KEY_SALT, SHADER_PSO_OPT_V2_SALT,
};
use super::reflection::{ComputeAccess, ShaderStageSummary, READS_BUF, READS_TEX};
use super::{
    apply_immutable_pipeline_options, compile, effective_tbuf_masks, function_descriptor,
    initial_tbuf_spec_masks, library, mix_tbuf_cache_key, needs_tbuf_spec_tracker, pso_cache,
    shader_function_descriptor, shader_function_descriptor_with_tbuf,
    specialized_function_descriptor, MtlLibrary, MtlRenderPipeline, PsoRef,
};
use crate::metal::passtiming::{
    self, intern_pipeline_contributor, ContributorKey, PipelineStageKeys, PipelineVariantInputs,
};

pub type MtlDepthStencil = ProtocolObject<dyn MTLDepthStencilState>;

/// Metal buffer index of input-assembler slot `slot` (converter
/// `kIRVertexBufferBindPoint` convention).
pub fn vertex_buffer_index(slot: u32) -> usize {
    dxil_metal::runtime::VERTEX_BUFFER_BIND_POINT as usize + slot as usize
}

/// Highest usable IA slot (Metal has 31 buffer bind points).
pub const MAX_VERTEX_SLOTS: u32 = 24;

/// Maximum number of simultaneous color render targets in D3D12 and Metal.
pub const MAX_RENDER_TARGETS: usize = 8;

/// Maximum Metal vertex attribute index (`0..=30`).
const MAX_VERTEX_ATTRIBUTES: usize = 31;

/// Validates D3D12 render-target formats, MSAA sample count, and dual-source blend rules,
/// and disables fixed-function blending on non-blendable attachments (e.g. `UINT`/`SINT`
/// integer MRTs when `IndependentBlendEnable = FALSE` broadcasts RT0's blend state, or
/// 32-bit float attachments on devices without `float32_blend`) while preserving each
/// attachment's color write mask.
pub(crate) fn resolve_render_targets_and_blend_with(
    blend_desc: &BlendDesc,
    rtv_formats: &[u32],
    sample_count: u32,
    float32_blend: bool,
    supports_sample_count: impl FnOnce(u32) -> bool,
) -> Result<(BlendState, [MTLPixelFormat; MAX_RENDER_TARGETS], usize), String> {
    if rtv_formats.len() > MAX_RENDER_TARGETS {
        return Err(format!(
            "too many render targets: {} (max {MAX_RENDER_TARGETS})",
            rtv_formats.len()
        ));
    }
    let samples = sample_count.max(1);
    if !supports_sample_count(samples) {
        return Err(format!("unsupported raster sample count {samples}"));
    }

    let mut mtl_formats = [MTLPixelFormat::Invalid; MAX_RENDER_TARGETS];
    let mut active_rtvs = 0usize;
    for (i, &dxgi) in rtv_formats.iter().enumerate() {
        if dxgi == 0 {
            continue;
        }
        if !crate::format::is_render_target_format(dxgi) {
            return Err(format!(
                "render target {i} format {dxgi} ({}) is not color-renderable",
                crate::format::name(dxgi)
            ));
        }
        mtl_formats[i] = crate::format::info(dxgi).mtl;
        active_rtvs += 1;
    }

    let mut blend = crate::state::blend_state(blend_desc);
    let mut sanitized = false;
    for (i, &dxgi) in rtv_formats.iter().enumerate() {
        if mtl_formats[i] == MTLPixelFormat::Invalid || !blend.attachments[i].enabled {
            continue;
        }
        if !crate::format::is_blendable_format(dxgi, float32_blend) {
            let info = crate::format::info(dxgi);
            let is_integer = matches!(info.num, crate::format::Num::Uint | crate::format::Num::Sint);
            if !is_integer {
                return Err(format!(
                    "render target {i} format {dxgi} ({}) does not support color blending on this device (float32_blend={float32_blend})",
                    crate::format::name(dxgi)
                ));
            }
            let write_mask = blend.attachments[i].write_mask;
            blend.attachments[i] = crate::state::ColorBlend {
                write_mask,
                ..crate::state::ColorBlend::default()
            };
            sanitized = true;
            if blend_desc.IndependentBlendEnable == 0 {
                log::debug!(
                    target: "d3d",
                    "render PSO: disabling broadcast blend on integer RT {i} ({})",
                    crate::format::name(dxgi)
                );
            } else {
                log::warn!(
                    target: "d3d",
                    "render PSO: disabling blend on integer RT {i} ({}, independent=true)",
                    crate::format::name(dxgi)
                );
            }
        }
    }

    if sanitized || blend.dual_source {
        let mut dual_source = false;
        let mut uses_blend_constant = false;
        for (i, &pf) in mtl_formats.iter().enumerate().take(rtv_formats.len()) {
            if pf != MTLPixelFormat::Invalid && blend.attachments[i].enabled {
                dual_source |= blend.attachments[i].uses_dual_source();
                uses_blend_constant |= blend.attachments[i].uses_blend_constant();
            }
        }
        blend.dual_source = dual_source;
        if sanitized {
            blend.uses_blend_constant = uses_blend_constant;
        }
    }

    for (i, &pf) in mtl_formats.iter().enumerate().take(rtv_formats.len()) {
        if pf != MTLPixelFormat::Invalid
            && blend.attachments[i].enabled
            && blend.attachments[i].uses_dual_source()
            && (i != 0 || active_rtvs > 1)
        {
            return Err(format!(
                "dual-source blending is only valid on render target 0 with a single active color attachment (rt {i}, active_rtvs {active_rtvs})"
            ));
        }
    }

    Ok((blend, mtl_formats, rtv_formats.len()))
}

/// Device-backed wrapper around [`resolve_render_targets_and_blend_with`].
pub(crate) fn resolve_render_targets_and_blend(
    blend_desc: &BlendDesc,
    rtv_formats: &[u32],
    sample_count: u32,
) -> Result<(BlendState, [MTLPixelFormat; MAX_RENDER_TARGETS], usize), String> {
    let dev = crate::metal::device();
    let float32_blend = dev.map_or(cfg!(target_os = "macos"), |d| d.float32_blend);
    resolve_render_targets_and_blend_with(blend_desc, rtv_formats, sample_count, float32_blend, |s| {
        dev.map_or(matches!(s, 1 | 2 | 4), |d| d.supports_sample_count(s))
    })
}

/// PSO-cache key salt applied only when null-fragment elision disables a masked-out
/// (`write_mask == None`) attachment's fixed-function blend state under `pso_opt_v2 == false`,
/// ensuring archive keys stay bijective with the Metal descriptor (`"NULLPSB1"`).
pub(crate) const NULL_PS_BLEND_DISABLE_SALT: u128 = 0x4e55_4c4c_5053_4231_u128;

/// Fail-closed check proving that a compiled pixel shader has zero observable GPU side
/// effects for the given pipeline state and can be elided (`fragmentFunctionDescriptor = None`)
/// to enable Apple Silicon hardware depth/stencil-only rasterization throughput:
/// - Every active color attachment has `write_mask == None` (or there are zero active RTVs).
/// - Alpha-to-coverage, unsupported logic ops, and static `sample_mask` are inactive.
/// - The fragment shader never discards/clips (`StageInfo::Fragment { discards: false, .. }`).
/// - MSC reflection proves zero buffer/texture UAV writes (`ResourceUsages & (4 | 16) == 0`
///   and `!shader_writes_uav(true)`).
/// - DXBC container inspection (`Container::ps_has_only_target_outputs`) proves pixel stage,
///   zero `PSV0` `DepthOutput`, zero `StencilRef`/`ROVs`/`SamplerFeedback`/int64-atomic SFI0
///   bits, and strictly `SV_Target`-only (or empty) `OSG1`/`OSG5`/`OSGN` output signature.
pub(crate) fn can_elide_null_fragment(
    ps_dxil: &[u8],
    ps: &CompiledShader,
    rs: &RootSignature,
    blend: &BlendState,
    mtl_rtvs: &[MTLPixelFormat; MAX_RENDER_TARGETS],
    rtv_count: usize,
    sample_mask_active: bool,
) -> bool {
    if blend.alpha_to_coverage
        || blend.dual_source
        || !blend.unsupported_logic_ops.is_empty()
        || sample_mask_active
    {
        return false;
    }
    for (i, &pf) in mtl_rtvs.iter().enumerate().take(rtv_count) {
        if pf != MTLPixelFormat::Invalid && blend.attachments[i].write_mask != MTLColorWriteMask::None {
            return false;
        }
    }
    if !matches!(ps.reflection.info, StageInfo::Fragment { discards: false, .. }) {
        return false;
    }
    let Some(ru) = super::reflection::msc_resource_usages(ps) else {
        return false;
    };
    if (ru & (4 | 16)) != 0 {
        return false;
    }
    let ps_sum = ShaderStageSummary::new(ps_dxil, ps, rs);
    if ps_sum.shader_writes_uav(true) {
        return false;
    }
    dxil_metal::dxbc::Container::parse(ps_dxil)
        .is_ok_and(|c| c.ps_has_only_target_outputs())
}

#[inline]
pub(crate) fn elided_null_ps_needs_blend_disable(
    elided_null_ps: bool,
    pso_opt_v2: bool,
    blend: &BlendState,
    mtl_rtvs: &[MTLPixelFormat; MAX_RENDER_TARGETS],
    rtv_count: usize,
) -> bool {
    elided_null_ps
        && !pso_opt_v2
        && mtl_rtvs
            .iter()
            .enumerate()
            .take(rtv_count)
            .any(|(i, &pf)| pf != MTLPixelFormat::Invalid && blend.attachments[i].enabled)
}

/// Applies validated color-attachment pixel formats and blend states to a Metal 4
/// render or mesh pipeline descriptor's color attachment array.
pub(crate) fn apply_color_attachments(
    ca: &MTL4RenderPipelineColorAttachmentDescriptorArray,
    mtl_formats: &[MTLPixelFormat; MAX_RENDER_TARGETS],
    rtv_count: usize,
    blend: &BlendState,
    pso_opt_v2: bool,
) {
    for (i, &pf) in mtl_formats.iter().enumerate().take(rtv_count) {
        let a = unsafe { ca.objectAtIndexedSubscript(i) };
        a.setPixelFormat(pf);
        if pf != MTLPixelFormat::Invalid {
            blend.attachments[i].apply_to_with_opt(&a, pso_opt_v2);
        }
    }
}

/// `D3D12_GRAPHICS_PIPELINE_STATE_DESC` (or a flattened stream), parsed.
pub struct GraphicsDesc<'a> {
    pub vs: &'a [u8],
    pub ps: Option<&'a [u8]>,
    pub blend: BlendDesc,
    pub sample_mask: u32,
    pub raster: RasterState,
    pub depth_stencil: DepthStencilState,
    pub input_layout: Vec<InputElement>,
    pub strip_cut: u32,
    pub topology_type: u32,
    /// `NumRenderTargets` entries.
    pub rtv_formats: Vec<u32>,
    pub dsv_format: u32,
    pub sample_count: u32,
}

/// Metal 4 object+mesh geometry shader emulation metadata attached to a [`GraphicsPipeline`]
/// built via [`GraphicsPipeline::new_with_geometry`].
pub struct GeometryEmulation {
    pub gs: Arc<CompiledShader>,
    pub stage_in: Option<Arc<CompiledShader>>,
    pub vertex_output_size_in_bytes: u32,
    pub max_input_primitives_per_mesh_threadgroup: u32,
    pub instance_count: u32,
}

/// Metal 4 object+mesh tessellation emulation metadata attached to a [`GraphicsPipeline`]
/// built via [`GraphicsPipeline::new_with_tessellation`] (VS+HS in object stage,
/// tessellator+DS+(optional GS or passthrough) in mesh stage, optional PS in fragment stage).
pub struct TessellationEmulation {
    pub hs: Arc<CompiledShader>,
    pub ds: Arc<CompiledShader>,
    pub gs: Option<Arc<CompiledShader>>,
    pub stage_in: Option<Arc<CompiledShader>>,
    /// `IRTessellatorOutputPrimitive`: 1=Point, 2=Line, 3=TriangleCW, 4=TriangleCCW.
    pub output_primitive: u32,
    pub vs_output_size_in_bytes: u32,
    pub gs_max_input_primitives_per_mesh_threadgroup: u32,
    pub hs_max_patches_per_object_threadgroup: u32,
    pub hs_input_control_point_count: u32,
    pub hs_max_object_threads_per_patch: u32,
    pub hs_max_tessellation_factor: f32,
    pub gs_instance_count: u32,
}

/// Lazy re-specialization state for graphics pipelines whose VS or PS uses `dxil_metal::air_tbuf`
/// function constants. Allocated only when at least one stage touches typed buffers.
pub(crate) struct GraphicsTbufSpec {
    has_read: bool,
    has_write: bool,
    read_volatile: bool,
    write_volatile: bool,
    vs_has_fc: bool,
    ps_has_fc: bool,
    lazy_icb: bool,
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
    vlib: Retained<MtlLibrary>,
    plib: Option<Retained<MtlLibrary>>,
    compile_mu: Mutex<Retained<MTL4RenderPipelineDescriptor>>,
    override_pso: RwLock<Option<(Retained<MtlRenderPipeline>, u64)>>,
    override_icb_pso: RwLock<Option<Retained<MtlRenderPipeline>>>,
    retired: Mutex<Vec<Retained<MtlRenderPipeline>>>,
}
unsafe impl Send for GraphicsTbufSpec {}
unsafe impl Sync for GraphicsTbufSpec {}

pub struct GraphicsPipeline {
    pub(crate) uid: u64,
    pub(crate) contrib_id: AtomicU32,
    pub(crate) icb_contrib_id: AtomicU32,
    pub pso: Retained<MtlRenderPipeline>,
    pub rs: Arc<RootSignature>,
    pub raster: RasterState,
    pub blend: BlendState,
    pub depth_stencil: Retained<MtlDepthStencil>,
    pub depth_bounds: bool,
    pub needs_draw_params: bool,
    pub topology_type: u32,
    pub strip_cut: u32,
    pub rtv_formats: Vec<u32>,
    pub dsv_format: u32,
    pub sample_count: u32,
    /// IA slots the vertex descriptor reads (bit per slot).
    pub vertex_slots: u32,
    pub vs: Arc<CompiledShader>,
    pub ps: Option<Arc<CompiledShader>>,
    /// Resource classes the vertex stage may read through SRVs/UAVs
    /// ([`super::stage_reads_resources`]).
    pub pre_raster_reads: u8,
    /// Whether the vertex stage reads any IA vertex buffer slot (`vertex_slots != 0`)
    /// or any non-inline CBV resource (`AW2_VS_BUF_DEFER_EXACT=1`).
    pub vs_reads_cbv_or_ia: bool,
    /// The vertex or pixel stage may write through UAVs ([`super::stage_writes_uav`]).
    pub writes_uav: bool,
    /// Zero-salt MSC + AIR reflection exact stage flags (`AW2_SM66_GFX_STAGE_EXACT=1`).
    pub sm66_pre_raster_reads: u8,
    pub sm66_vs_reads_cbv_or_ia: bool,
    pub sm66_writes_uav: bool,
    pub sm66_narrowed: bool,
    /// Whether the vertex stage alone may write through UAVs (`AW2_LIST_START_RENDER_SPLIT=1`).
    pub vs_writes_uav: bool,
    /// Whether the pixel stage alone may write through UAVs (`AW2_RP_KEEP_WRITE_EXACT=1`).
    pub ps_writes_uav: bool,
    /// Resource classes (`READS_TEX | READS_BUF`, including CBVs) the pixel stage may read
    /// (`0` for depth-only `ps == None` passes; `AW2_RP_KEEP_WRITE_EXACT=1`).
    pub ps_read_classes: u8,
    /// SRV/UAV-only resource classes (`READS_TEX | READS_BUF`, excluding CBVs) the pixel stage
    /// may read (`AW2_PS_SRV_CLASS_EXACT=1`).
    pub ps_srv_uav_classes: u8,
    /// Whether either stage may read or write any UAV (`AW2_RP_KEEP_WRITE_EXACT=1`).
    pub uses_uav: bool,
    /// True when the fragment shader declares MSC's ROV uniform buffer
    /// (`struct.UniformFramentStruct` / `bufROG` at fragment `buffer(5)`).
    pub ps_uses_rov: bool,
    /// Zero-salt per-stage binding profiles (`AW2_GFX_DESC_TABLE_EXACT=1`).
    pub vs_access: ComputeAccess,
    pub ps_access: Option<ComputeAccess>,
    /// Precompiled per-stage slot-extraction plans (eliminates per-`CommandList` `SlotPlanCache`).
    pub(crate) vs_plans: super::StageSlotPlans,
    pub(crate) ps_plans: Option<super::StageSlotPlans>,
    /// Embedded handle-kind profiles (eliminating `HK_PROFILE_REGISTRY.read()` on draw).
    pub vs_hk_profile: HandleKindProfile,
    pub ps_hk_profile: Option<HandleKindProfile>,
    /// Present when this pipeline emulates a D3D11/D3D12 geometry shader on a Metal 4
    /// mesh render pipeline (object = VS + linked stage-in, mesh = GS, fragment = PS).
    pub gs_emu: Option<GeometryEmulation>,
    /// Present when this pipeline emulates D3D11/D3D12 Hull+Domain tessellation (+ optional GS)
    /// on a Metal 4 mesh render pipeline.
    pub tess_emu: Option<TessellationEmulation>,
    pub(crate) icb_desc: Option<(Retained<MTL4RenderPipelineDescriptor>, u128, ContributorKey)>,
    pub(crate) icb_pso: OnceLock<Result<Retained<MtlRenderPipeline>, String>>,
    pub(crate) tbuf_spec: Option<Arc<GraphicsTbufSpec>>,
}
unsafe impl Send for GraphicsPipeline {}
unsafe impl Sync for GraphicsPipeline {}

struct DsCache(Mutex<HashMap<DepthStencilState, Retained<MtlDepthStencil>>>);
unsafe impl Send for DsCache {}
unsafe impl Sync for DsCache {}

/// The `MTLDepthStencilState` for `s` (cached for the process lifetime).
pub fn depth_stencil_state(s: &DepthStencilState) -> Result<Retained<MtlDepthStencil>, String> {
    static C: OnceLock<DsCache> = OnceLock::new();
    let c = C.get_or_init(|| DsCache(Mutex::new(HashMap::new())));
    {
        let m = c.0.lock().unwrap();
        if let Some(d) = m.get(s) {
            return Ok(d.clone());
        }
    }
    let d = crate::metal::device().ok_or("no device")?;
    let desc = MTLDepthStencilDescriptor::new();
    s.apply_to(&desc);
    let st = d
        .dev
        .newDepthStencilStateWithDescriptor(&desc)
        .ok_or_else(|| format!("newDepthStencilState({s:?})"))?;
    let mut m = c.0.lock().unwrap();
    Ok(m.entry(*s).or_insert(st).clone())
}

fn semantic_matches(reflected: &str, name: &str, index: u32) -> bool {
    // The converter reports e.g. "TEXCOORD3" (index appended).
    let n = name.len();
    reflected.len() >= n
        && reflected[..n].eq_ignore_ascii_case(name)
        && reflected[n..].parse::<u32>().unwrap_or(0) == index
        && (reflected.len() > n || index == 0)
}

/// Infers a 4-component DXGI format (`R32G32B32A32_FLOAT` = 2, `_UINT` = 3, `_SINT` = 4)
/// for a vertex shader input from the DXBC `ISG1` / `ISGN` input signature chunk when the
/// PSO's `input_layout` omits that attribute.
pub fn infer_vertex_input_format(vs_dxil: &[u8], reflected_name: &str) -> u32 {
    let rd32 = |b: &[u8], o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()));
    if let Ok(c) = dxil_metal::dxbc::Container::parse(vs_dxil) {
        for (fcc, stride, name_off_pos, idx_pos, comp_pos) in [
            (*b"ISG1", 32usize, 4usize, 8usize, 16usize),
            (*b"ISGN", 24usize, 0usize, 4usize, 12usize),
        ] {
            if let Some(d) = c.part(fcc) {
                let count = rd32(d, 0).unwrap_or(0) as usize;
                for i in 0..count {
                    let base = 8 + i * stride;
                    let (Some(noff), Some(idx), Some(comp)) = (
                        rd32(d, base + name_off_pos),
                        rd32(d, base + idx_pos),
                        rd32(d, base + comp_pos),
                    ) else {
                        break;
                    };
                    if let Some(tail) = d.get(noff as usize..) {
                        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
                        let sem = std::str::from_utf8(&tail[..end]).unwrap_or("");
                        if semantic_matches(reflected_name, sem, idx) {
                            return match comp {
                                1 => 3, // DXGI_FORMAT_R32G32B32A32_UINT
                                2 => 4, // DXGI_FORMAT_R32G32B32A32_SINT
                                _ => 2, // DXGI_FORMAT_R32G32B32A32_FLOAT
                            };
                        }
                    }
                }
            }
        }
    }
    2 // DXGI_FORMAT_R32G32B32A32_FLOAT
}

impl GraphicsPipeline {
    /// Active interned GPU pass-timing / lifecycle contributor ID for direct draws.
    #[inline(always)]
    pub(crate) fn active_contrib_id(&self) -> u32 {
        self.contrib_id.load(Ordering::Relaxed)
    }

    /// Active interned GPU pass-timing / lifecycle contributor ID for ICB indirect draws.
    #[inline(always)]
    pub(crate) fn active_icb_contrib_id(&self) -> u32 {
        let id = self.icb_contrib_id.load(Ordering::Relaxed);
        if id != 0 { id } else { self.contrib_id.load(Ordering::Relaxed) }
    }

    #[inline(always)]
    pub(crate) fn vs_plans(&self) -> super::PlansRef<'_> {
        super::PlansRef::resolve(&self.vs_plans, &self.vs_access)
    }

    #[inline(always)]
    pub(crate) fn ps_plans(&self) -> Option<super::PlansRef<'_>> {
        super::PlansRef::resolve_opt(self.ps_plans.as_ref(), self.ps_access.as_ref())
    }

    pub fn new(
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        label: &str,
    ) -> Result<GraphicsPipeline, String> {
        Self::new_with_pso_opts(
            rs,
            d,
            label,
            gfx_lazy_icb(),
            shader_immutable_opt(),
            shader_pso_opt_v2(),
        )
    }

    /// Build a graphics pipeline that includes a D3D11/D3D12 Geometry Shader (`gs`) using
    /// Apple Metal Shader Converter geometry emulation on a Metal 4 mesh render pipeline:
    /// VS (`<name>.dxil_irconverter_object_shader`) + linked stage-in function in the object
    /// stage, GS in the mesh stage, and optional PS in the fragment stage.
    pub fn new_with_geometry(
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        gs_dxil: &[u8],
        label: &str,
    ) -> Result<GraphicsPipeline, String> {
        let immut_opt = shader_immutable_opt();
        let pso_opt_v2 = shader_pso_opt_v2();
        let rs_for_manifest = rs.clone();
        let out = Self::new_geometry_in_cache(
            pso_cache()?,
            rs,
            d,
            gs_dxil,
            label,
            immut_opt,
            pso_opt_v2,
        )?;
        crate::metal::pso_manifest::note_geometry(
            &rs_for_manifest,
            d,
            gs_dxil,
            immut_opt,
            pso_opt_v2,
        );
        Ok(out)
    }

    fn geometry_pso_cache_key(
        vs_key: u128,
        gs_key: u128,
        stage_in_key: u128,
        ps_key: u128,
        vertex_output_size: u32,
        blend: crate::state::BlendState,
        d: &GraphicsDesc,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> u128 {
        let mut key = dxil_metal::hash::KeyHasher::new("d3d12-metal gs-emu pso v2");
        key.u128(vs_key)
            .u128(gs_key)
            .u128(stage_in_key)
            .u128(ps_key)
            .u32(vertex_output_size);
        RenderPsoStateKey::new(blend, &d.rtv_formats, d.sample_count, d.topology_type)
            .write_to(&mut key);
        let mut pso_key = key.finish();
        if immut_opt {
            pso_key ^= IMMUTABLE_OPT_KEY_SALT;
        }
        if pso_opt_v2 {
            pso_key ^= SHADER_PSO_OPT_V2_SALT;
        }
        pso_key
    }

    /// Computes the exact `PipelineCache` render key for a geometry-emulation recipe without
    /// creating any Metal libraries or pipelines. Call inside `run_cache_only`.
    pub(crate) fn expected_geometry_cache_key(
        rs: &RootSignature,
        d: &GraphicsDesc,
        gs_dxil: &[u8],
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<u128, String> {
        let (blend, _mtl_rtvs, _rtv_count) =
            resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        let mut vs_opts = CompileOptions::default();
        vs_opts.geometry_tessellation_emulation = true;
        vs_opts.stage_in_mode = StageInMode::SeparateFunction;
        vs_opts.input_topology = Some(crate::topology::input_topology(d.topology_type));
        let vs = compile(ShaderStage::Vertex, d.vs, rs, &vs_opts)?;
        let StageInfo::Vertex { vertex_output_size_in_bytes, inputs, .. } = &vs.reflection.info
        else {
            return Err(format!(
                "geometry PSO: vertex shader without vertex reflection: {:?}",
                vs.reflection.info
            ));
        };
        let vertex_output_size = *vertex_output_size_in_bytes;
        let mut layout = d.input_layout.clone();
        dxil_metal::compiler::resolve_append_aligned(
            &mut layout,
            crate::format_ext::vertex_format_size,
        );
        for inp in inputs {
            if layout
                .iter()
                .all(|e| !semantic_matches(&inp.name, &e.semantic_name, e.semantic_index))
            {
                layout.push(InputElement {
                    semantic_name: inp.name.clone(),
                    semantic_index: 0,
                    format: infer_vertex_input_format(d.vs, &inp.name),
                    input_slot: MAX_VERTEX_SLOTS - 1,
                    aligned_byte_offset: 0,
                    input_slot_class: 1,
                    instance_data_step_rate: 0,
                });
            }
        }
        let sp = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
        let stage_in = if !inputs.is_empty() || !layout.is_empty() {
            Some(
                sp.stage_in(&vs, &layout, &vs_opts)
                    .map_err(|e| format!("stage-in synthesis: {e}"))?,
            )
        } else {
            match sp.stage_in(&vs, &[], &vs_opts) {
                Ok(si) => Some(si),
                Err(dxil_metal::Error::Load(msg)) => return Err(msg),
                Err(_) => None,
            }
        };
        let mut gs_opts = CompileOptions::default();
        gs_opts.geometry_tessellation_emulation = true;
        let gs = compile(ShaderStage::Geometry, gs_dxil, rs, &gs_opts)?;
        if !matches!(gs.reflection.info, StageInfo::Geometry { .. }) {
            return Err(format!(
                "geometry PSO: geometry shader without geometry reflection: {:?}",
                gs.reflection.info
            ));
        }
        let mut ps_opts = crate::state::pixel_compile_options(&blend, &d.rtv_formats);
        let full =
            if d.sample_count >= 32 { u32::MAX } else { (1u32 << d.sample_count.max(1)) - 1 };
        if d.sample_mask & full != full {
            ps_opts.sample_mask = Some(d.sample_mask);
        }
        let ps = match d.ps {
            Some(b) => Some(compile(ShaderStage::Fragment, b, rs, &ps_opts)?),
            None => None,
        };
        Ok(Self::geometry_pso_cache_key(
            vs.key,
            gs.key,
            stage_in.as_ref().map_or(0, |s| s.key),
            ps.as_ref().map_or(0, |p| p.key),
            vertex_output_size,
            blend,
            d,
            immut_opt,
            pso_opt_v2,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_geometry_in_cache(
        cache: &PipelineCache,
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        gs_dxil: &[u8],
        label: &str,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<GraphicsPipeline, String> {
        let (blend, mtl_rtvs, rtv_count) =
            resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        if !blend.unsupported_logic_ops.is_empty() {
            log::warn!(
                target: "d3d",
                "geometry PSO: unsupported logic ops {:?} (blending off)",
                blend.unsupported_logic_ops.as_slice()
            );
        }
        let mut vs_opts = CompileOptions::default();
        vs_opts.geometry_tessellation_emulation = true;
        vs_opts.stage_in_mode = StageInMode::SeparateFunction;
        vs_opts.input_topology = Some(crate::topology::input_topology(d.topology_type));
        let vs = compile(ShaderStage::Vertex, d.vs, &rs, &vs_opts)?;
        let StageInfo::Vertex { needs_draw_params, vertex_output_size_in_bytes, inputs, .. } =
            &vs.reflection.info
        else {
            return Err(format!(
                "geometry PSO: vertex shader without vertex reflection: {:?}",
                vs.reflection.info
            ));
        };
        let vertex_output_size = *vertex_output_size_in_bytes;

        let mut layout = d.input_layout.clone();
        dxil_metal::compiler::resolve_append_aligned(
            &mut layout,
            crate::format_ext::vertex_format_size,
        );
        let mut vertex_slots = 0u32;
        for inp in inputs {
            if let Some(e) = layout
                .iter()
                .find(|e| semantic_matches(&inp.name, &e.semantic_name, e.semantic_index))
            {
                if e.input_slot < MAX_VERTEX_SLOTS {
                    vertex_slots |= 1 << e.input_slot;
                }
            } else {
                layout.push(InputElement {
                    semantic_name: inp.name.clone(),
                    semantic_index: 0,
                    format: infer_vertex_input_format(d.vs, &inp.name),
                    input_slot: MAX_VERTEX_SLOTS - 1,
                    aligned_byte_offset: 0,
                    input_slot_class: 1,
                    instance_data_step_rate: 0,
                });
                vertex_slots |= 1 << (MAX_VERTEX_SLOTS - 1);
            }
        }
        let stage_in = if !inputs.is_empty() || !layout.is_empty() {
            let sp = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
            Some(
                sp.stage_in(&vs, &layout, &vs_opts)
                    .map_err(|e| format!("stage-in synthesis: {e}"))?,
            )
        } else {
            // Even for input-less VS, synthesize stage-in if MSC succeeds (mirrors IRRuntimeNewGeometryEmulationPipeline).
            ShaderPipeline::global().ok().and_then(|sp| sp.stage_in(&vs, &[], &vs_opts).ok())
        };

        let mut gs_opts = CompileOptions::default();
        gs_opts.geometry_tessellation_emulation = true;
        let gs = compile(ShaderStage::Geometry, gs_dxil, &rs, &gs_opts)?;
        let (max_input_prims, gs_instance_count) = match &gs.reflection.info {
            StageInfo::Geometry {
                max_input_primitives_per_mesh_threadgroup,
                instance_count,
                ..
            } => ((*max_input_primitives_per_mesh_threadgroup).max(1), (*instance_count).max(1)),
            other => {
                return Err(format!(
                    "geometry PSO: geometry shader without geometry reflection: {other:?}"
                ));
            }
        };

        let mut ps_opts = crate::state::pixel_compile_options(&blend, &d.rtv_formats);
        let full =
            if d.sample_count >= 32 { u32::MAX } else { (1u32 << d.sample_count.max(1)) - 1 };
        if d.sample_mask & full != full {
            ps_opts.sample_mask = Some(d.sample_mask);
        }
        let ps = match d.ps {
            Some(b) => Some(compile(ShaderStage::Fragment, b, &rs, &ps_opts)?),
            None => None,
        };

        let desc = MTL4MeshRenderPipelineDescriptor::new();
        let vlib = library(&vs)?;
        let obj_name = format!("{}.dxil_irconverter_object_shader", vs.function_name);
        let tess_off: [u8; 1] = [0];
        let obj_fn = specialized_function_descriptor(
            &vlib,
            &obj_name,
            &vs,
            &[("tessellationEnabled", MTLDataType::Bool, &tess_off)],
        );
        desc.setObjectFunctionDescriptor(Some(&obj_fn));

        if let Some(si) = &stage_in {
            let silib = library(si)?;
            let sifn: Retained<MTL4FunctionDescriptor> =
                Retained::into_super(function_descriptor(&silib, &si.function_name));
            let linked = NSArray::from_retained_slice(&[sifn]);
            let linking = MTL4StaticLinkingDescriptor::new();
            linking.setFunctionDescriptors(Some(&linked));
            desc.setObjectStaticLinkingDescriptor(Some(&linking));
        }

        let glib = library(&gs)?;
        let vs_out_bytes = (vertex_output_size as i32).to_ne_bytes();
        let so_off: [u8; 1] = [0];
        let mesh_fn = specialized_function_descriptor(
            &glib,
            &gs.function_name,
            &gs,
            &[
                ("tessellationEnabled", MTLDataType::Bool, &tess_off),
                ("streamOutEnabled", MTLDataType::Bool, &so_off),
                ("vertex_shader_output_size_fc", MTLDataType::Int, &vs_out_bytes),
            ],
        );
        desc.setMeshFunctionDescriptor(Some(&mesh_fn));

        if let Some(ps) = &ps {
            let plib = library(ps)?;
            desc.setFragmentFunctionDescriptor(Some(&shader_function_descriptor(&plib, ps)));
        }

        if !label.is_empty() {
            desc.setLabel(Some(&NSString::from_str(label)));
        }
        desc.setPayloadMemoryLength(16384);
        desc.setMaxTotalThreadgroupsPerMeshGrid(crate::mesh::MAX_MESH_GRID_THREADGROUPS as usize);
        if immut_opt {
            apply_immutable_pipeline_options(&desc);
            desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
            desc.setSupportObjectBinaryLinking(false);
            desc.setSupportMeshBinaryLinking(false);
            desc.setSupportFragmentBinaryLinking(false);
            desc.setColorAttachmentMappingState(
                MTL4LogicalToPhysicalColorAttachmentMappingState::Identity,
            );
        }
        if pso_opt_v2 {
            unsafe { desc.setMaxVertexAmplificationCount(1) };
            desc.setAlphaToOneState(MTL4AlphaToOneState::Disabled);
        }

        let ca = desc.colorAttachments();
        apply_color_attachments(&ca, &mtl_rtvs, rtv_count, &blend, pso_opt_v2);
        unsafe { desc.setRasterSampleCount(d.sample_count.max(1) as usize) };
        desc.setAlphaToCoverageState(if blend.alpha_to_coverage {
            MTL4AlphaToCoverageState::Enabled
        } else {
            MTL4AlphaToCoverageState::Disabled
        });

        let pso_key = Self::geometry_pso_cache_key(
            vs.key,
            gs.key,
            stage_in.as_ref().map_or(0, |s| s.key),
            ps.as_ref().map_or(0, |p| p.key),
            vertex_output_size,
            blend,
            d,
            immut_opt,
            pso_opt_v2,
        );
        let build_tok = lifecycle::begin_build();
        let (pso, build_meta) = cache
            .render_pipeline_with_meta(Some(pso_key), &desc)
            .map_err(|e| format!("geometry render pipeline: {e}"))?;
        let uid = super::next_pso_uid();
        let portable_recipe_key =
            (passtiming::enabled() || lifecycle::enabled() || cfg!(test)).then(|| {
                crate::metal::pso_manifest::geometry_recipe_key(
                    &rs,
                    d,
                    gs_dxil,
                    immut_opt,
                    pso_opt_v2,
                )
            });
        let shader_key = vs.key as u64
            ^ (gs.key as u64).rotate_left(2)
            ^ ps.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1));
        let contrib_key = ContributorKey {
            shader_key,
            tag: None,
            pso_kind: "geometry",
            pso_uid: uid,
            portable_recipe_key,
            base_device_key: Some(pso_key),
            device_key: Some(pso_key),
            stages: PipelineStageKeys {
                vs: Some(vs.key),
                gs: Some(gs.key),
                ps: ps.as_ref().map(|p| p.key),
                ..Default::default()
            },
            variant: PipelineVariantInputs {
                immut_opt,
                pso_opt_v2,
                ..Default::default()
            },
        };
        let contrib_id = intern_pipeline_contributor(&contrib_key);
        lifecycle::finish_build(
            build_tok,
            uid,
            contrib_id,
            contrib_key,
            PipelineBuildReason::Create,
            build_meta,
        );
        let ds = if d.dsv_format == 0 {
            DepthStencilState::without_depth_stencil()
        } else {
            d.depth_stencil
        };
        let vs_sum = ShaderStageSummary::new(d.vs, &vs, &rs);
        let gs_sum = ShaderStageSummary::new(gs_dxil, &gs, &rs);
        let ps_sum = ps.as_ref().zip(d.ps).map(|(p, b)| (p, b, ShaderStageSummary::new(b, p, &rs)));
        let pre_raster_reads = vs_sum.stage_reads_resources(&vs, pso_opt_v2)
            | gs_sum.stage_reads_resources(&gs, pso_opt_v2);
        let vs_writes_uav = vs_sum.shader_writes_uav(true) || gs_sum.shader_writes_uav(true);
        let ps_writes_uav = ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_uav(true));
        let writes_uav = vs_writes_uav || ps_writes_uav;
        let (ps_srv_uav_classes, ps_read_classes) = match &ps_sum {
            Some((p, _, s)) => {
                let srv_uav = s.stage_srv_uav_classes(p, &rs, true);
                let mut m = srv_uav;
                if s.stage_may_read_cbv(&rs, true) {
                    m |= READS_BUF;
                }
                (srv_uav, m)
            }
            None => (0, 0),
        };
        let uses_uav = writes_uav
            || vs_sum.shader_uses_uav(&rs)
            || gs_sum.shader_uses_uav(&rs)
            || ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_uses_uav(&rs));
        let (vs_access, vs_hk_profile) = vs_sum.for_stage(d.vs, &rs, &vs, true);
        let (ps_access, ps_hk_profile) = match &ps_sum {
            Some((p, b, s)) => {
                let (acc, hk) = s.for_stage(b, &rs, p, false);
                (Some(acc), Some(hk))
            }
            None => (None, None),
        };
        let ps_uses_rov = ps
            .as_ref()
            .is_some_and(|p| super::reflection::cached_metallib_uses_rov_uniform(p));
        let ps_writes_uav = ps_writes_uav || ps_uses_rov;
        let writes_uav = writes_uav || ps_uses_rov;
        let uses_uav = uses_uav || ps_uses_rov;
        let vs_plans = super::StageSlotPlans::from_access(&vs_access);
        let ps_plans = ps_access.as_ref().map(super::StageSlotPlans::from_access);
        Ok(GraphicsPipeline {
            uid,
            contrib_id: AtomicU32::new(contrib_id),
            icb_contrib_id: AtomicU32::new(contrib_id),
            pso,
            rs,
            raster: d.raster,
            blend,
            depth_stencil: depth_stencil_state(&ds)?,
            depth_bounds: ds.depth_bounds,
            needs_draw_params: *needs_draw_params,
            topology_type: d.topology_type,
            strip_cut: d.strip_cut,
            rtv_formats: d.rtv_formats.clone(),
            dsv_format: d.dsv_format,
            sample_count: d.sample_count.max(1),
            vertex_slots,
            pre_raster_reads,
            vs_reads_cbv_or_ia: true,
            writes_uav,
            sm66_pre_raster_reads: pre_raster_reads,
            sm66_vs_reads_cbv_or_ia: true,
            sm66_writes_uav: writes_uav,
            sm66_narrowed: false,
            vs_writes_uav,
            ps_writes_uav,
            ps_read_classes,
            ps_srv_uav_classes,
            uses_uav,
            ps_uses_rov,
            vs_access,
            ps_access,
            vs_plans,
            ps_plans,
            vs_hk_profile,
            ps_hk_profile,
            vs,
            ps,
            gs_emu: Some(GeometryEmulation {
                gs,
                stage_in,
                vertex_output_size_in_bytes: vertex_output_size,
                max_input_primitives_per_mesh_threadgroup: max_input_prims,
                instance_count: gs_instance_count,
            }),
            tess_emu: None,
            icb_desc: None,
            icb_pso: OnceLock::new(),
            tbuf_spec: None,
        })
    }

    /// Build a graphics pipeline that emulates D3D11/D3D12 Hull + Domain tessellation
    /// (with an optional Geometry Shader) using Apple Metal Shader Converter's Metal 4
    /// object+mesh tessellation emulation pipeline.
    pub fn new_with_tessellation(
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        hs_dxil: &[u8],
        ds_dxil: &[u8],
        gs_dxil: Option<&[u8]>,
        label: &str,
    ) -> Result<GraphicsPipeline, String> {
        let immut_opt = shader_immutable_opt();
        let pso_opt_v2 = shader_pso_opt_v2();
        let rs_for_manifest = rs.clone();
        let out = Self::new_tessellation_in_cache(
            pso_cache()?,
            rs,
            d,
            hs_dxil,
            ds_dxil,
            gs_dxil,
            label,
            immut_opt,
            pso_opt_v2,
        )?;
        crate::metal::pso_manifest::note_tessellation(
            &rs_for_manifest,
            d,
            hs_dxil,
            ds_dxil,
            gs_dxil,
            immut_opt,
            pso_opt_v2,
        );
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn tessellation_pso_cache_key(
        vs_key: u128,
        hs_key: u128,
        ds_key: u128,
        gs_key: u128,
        stage_in_key: u128,
        ps_key: u128,
        vertex_output_size: u32,
        output_primitive: u32,
        max_tess_factor: f32,
        blend: crate::state::BlendState,
        d: &GraphicsDesc,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> u128 {
        let mut key = dxil_metal::hash::KeyHasher::new("d3d12-metal tess-emu pso v1");
        key.u128(vs_key)
            .u128(hs_key)
            .u128(ds_key)
            .u128(gs_key)
            .u128(stage_in_key)
            .u128(ps_key)
            .u32(vertex_output_size)
            .u32(output_primitive)
            .u32(max_tess_factor.to_bits());
        RenderPsoStateKey::new(blend, &d.rtv_formats, d.sample_count, d.topology_type)
            .write_to(&mut key);
        let mut pso_key = key.finish();
        if immut_opt {
            pso_key ^= IMMUTABLE_OPT_KEY_SALT;
        }
        if pso_opt_v2 {
            pso_key ^= SHADER_PSO_OPT_V2_SALT;
        }
        pso_key
    }

    /// Computes the exact `PipelineCache` render key for a tessellation-emulation recipe without
    /// creating any Metal libraries or pipelines. Call inside `run_cache_only`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn expected_tessellation_cache_key(
        rs: &RootSignature,
        d: &GraphicsDesc,
        hs_dxil: &[u8],
        ds_dxil: &[u8],
        gs_dxil: Option<&[u8]>,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<u128, String> {
        let (blend, _mtl_rtvs, _rtv_count) =
            resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        let mut vs_opts = CompileOptions::default();
        vs_opts.geometry_tessellation_emulation = true;
        vs_opts.stage_in_mode = StageInMode::SeparateFunction;
        vs_opts.input_topology = Some(dxil_metal::InputTopology::Patch);
        let vs = compile(ShaderStage::Vertex, d.vs, rs, &vs_opts)?;
        let StageInfo::Vertex { vertex_output_size_in_bytes, inputs, .. } = &vs.reflection.info
        else {
            return Err(format!(
                "tessellation PSO: vertex shader without vertex reflection: {:?}",
                vs.reflection.info
            ));
        };
        let vertex_output_size = *vertex_output_size_in_bytes;
        let mut layout = d.input_layout.clone();
        dxil_metal::compiler::resolve_append_aligned(
            &mut layout,
            crate::format_ext::vertex_format_size,
        );
        for inp in inputs {
            if layout
                .iter()
                .all(|e| !semantic_matches(&inp.name, &e.semantic_name, e.semantic_index))
            {
                layout.push(InputElement {
                    semantic_name: inp.name.clone(),
                    semantic_index: 0,
                    format: infer_vertex_input_format(d.vs, &inp.name),
                    input_slot: MAX_VERTEX_SLOTS - 1,
                    aligned_byte_offset: 0,
                    input_slot_class: 1,
                    instance_data_step_rate: 0,
                });
            }
        }
        let sp = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
        let stage_in = if !inputs.is_empty() || !layout.is_empty() {
            Some(
                sp.stage_in(&vs, &layout, &vs_opts)
                    .map_err(|e| format!("stage-in synthesis: {e}"))?,
            )
        } else {
            match sp.stage_in(&vs, &[], &vs_opts) {
                Ok(si) => Some(si),
                Err(dxil_metal::Error::Load(msg)) => return Err(msg),
                Err(_) => None,
            }
        };
        let mut hs_opts = CompileOptions::default();
        hs_opts.geometry_tessellation_emulation = true;
        hs_opts.input_topology = Some(dxil_metal::InputTopology::Patch);
        let hs = compile(ShaderStage::Hull, hs_dxil, rs, &hs_opts)?;
        let StageInfo::Hull { tessellator_output_primitive, max_tessellation_factor, .. } =
            &hs.reflection.info
        else {
            return Err(format!(
                "tessellation PSO: hull shader without hull reflection: {:?}",
                hs.reflection.info
            ));
        };
        let output_primitive = *tessellator_output_primitive;
        let max_tess_factor =
            if max_tessellation_factor.is_finite() && *max_tessellation_factor > 0.0 {
                *max_tessellation_factor
            } else {
                64.0
            };
        let mut ds_opts = CompileOptions::default();
        ds_opts.geometry_tessellation_emulation = true;
        let ds = compile(ShaderStage::Domain, ds_dxil, rs, &ds_opts)?;
        if !matches!(ds.reflection.info, StageInfo::Domain { .. }) {
            return Err(format!(
                "tessellation PSO: domain shader without domain reflection: {:?}",
                ds.reflection.info
            ));
        }
        let gs = match gs_dxil {
            Some(gb) => {
                let mut gs_opts = CompileOptions::default();
                gs_opts.geometry_tessellation_emulation = true;
                let g = compile(ShaderStage::Geometry, gb, rs, &gs_opts)?;
                if !matches!(g.reflection.info, StageInfo::Geometry { .. }) {
                    return Err(format!(
                        "tessellation PSO: geometry shader without geometry reflection: {:?}",
                        g.reflection.info
                    ));
                }
                Some(g)
            }
            None => None,
        };
        let mut ps_opts = crate::state::pixel_compile_options(&blend, &d.rtv_formats);
        let full =
            if d.sample_count >= 32 { u32::MAX } else { (1u32 << d.sample_count.max(1)) - 1 };
        if d.sample_mask & full != full {
            ps_opts.sample_mask = Some(d.sample_mask);
        }
        let ps = match d.ps {
            Some(b) => Some(compile(ShaderStage::Fragment, b, rs, &ps_opts)?),
            None => None,
        };
        Ok(Self::tessellation_pso_cache_key(
            vs.key,
            hs.key,
            ds.key,
            gs.as_ref().map_or(0, |g| g.key),
            stage_in.as_ref().map_or(0, |s| s.key),
            ps.as_ref().map_or(0, |p| p.key),
            vertex_output_size,
            output_primitive,
            max_tess_factor,
            blend,
            d,
            immut_opt,
            pso_opt_v2,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_tessellation_in_cache(
        cache: &PipelineCache,
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        hs_dxil: &[u8],
        ds_dxil: &[u8],
        gs_dxil: Option<&[u8]>,
        label: &str,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<GraphicsPipeline, String> {
        let (blend, mtl_rtvs, rtv_count) =
            resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        if !blend.unsupported_logic_ops.is_empty() {
            log::warn!(
                target: "d3d",
                "tessellation PSO: unsupported logic ops {:?} (blending off)",
                blend.unsupported_logic_ops.as_slice()
            );
        }
        let mut vs_opts = CompileOptions::default();
        vs_opts.geometry_tessellation_emulation = true;
        vs_opts.stage_in_mode = StageInMode::SeparateFunction;
        vs_opts.input_topology = Some(dxil_metal::InputTopology::Patch);
        let vs = compile(ShaderStage::Vertex, d.vs, &rs, &vs_opts)?;
        let StageInfo::Vertex { needs_draw_params, vertex_output_size_in_bytes, inputs, .. } =
            &vs.reflection.info
        else {
            return Err(format!(
                "tessellation PSO: vertex shader without vertex reflection: {:?}",
                vs.reflection.info
            ));
        };
        let vertex_output_size = *vertex_output_size_in_bytes;

        let mut layout = d.input_layout.clone();
        dxil_metal::compiler::resolve_append_aligned(
            &mut layout,
            crate::format_ext::vertex_format_size,
        );
        let mut vertex_slots = 0u32;
        for inp in inputs {
            if let Some(e) = layout
                .iter()
                .find(|e| semantic_matches(&inp.name, &e.semantic_name, e.semantic_index))
            {
                if e.input_slot < MAX_VERTEX_SLOTS {
                    vertex_slots |= 1 << e.input_slot;
                }
            } else {
                layout.push(InputElement {
                    semantic_name: inp.name.clone(),
                    semantic_index: 0,
                    format: infer_vertex_input_format(d.vs, &inp.name),
                    input_slot: MAX_VERTEX_SLOTS - 1,
                    aligned_byte_offset: 0,
                    input_slot_class: 1,
                    instance_data_step_rate: 0,
                });
                vertex_slots |= 1 << (MAX_VERTEX_SLOTS - 1);
            }
        }
        let stage_in = if !inputs.is_empty() || !layout.is_empty() {
            let sp = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
            Some(
                sp.stage_in(&vs, &layout, &vs_opts)
                    .map_err(|e| format!("stage-in synthesis: {e}"))?,
            )
        } else {
            ShaderPipeline::global().ok().and_then(|sp| sp.stage_in(&vs, &[], &vs_opts).ok())
        };

        let mut hs_opts = CompileOptions::default();
        hs_opts.geometry_tessellation_emulation = true;
        hs_opts.input_topology = Some(dxil_metal::InputTopology::Patch);
        let hs = compile(ShaderStage::Hull, hs_dxil, &rs, &hs_opts)?;
        let StageInfo::Hull {
            max_patches_per_object_threadgroup,
            max_object_threads_per_patch,
            input_control_point_count,
            tessellator_output_primitive,
            max_tessellation_factor,
            ..
        } = &hs.reflection.info
        else {
            return Err(format!(
                "tessellation PSO: hull shader without hull reflection: {:?}",
                hs.reflection.info
            ));
        };
        let hs_max_patches = (*max_patches_per_object_threadgroup).max(1);
        let hs_threads_per_patch = (*max_object_threads_per_patch).max(1);
        let hs_input_cps = (*input_control_point_count).max(1);
        let output_primitive = *tessellator_output_primitive;
        let max_tess_factor = if max_tessellation_factor.is_finite() && *max_tessellation_factor > 0.0 {
            *max_tessellation_factor
        } else {
            64.0
        };

        let mut ds_opts = CompileOptions::default();
        ds_opts.geometry_tessellation_emulation = true;
        let ds = compile(ShaderStage::Domain, ds_dxil, &rs, &ds_opts)?;
        let ds_max_input_prims = match &ds.reflection.info {
            StageInfo::Domain { max_input_prims_per_mesh_threadgroup, .. } => {
                (*max_input_prims_per_mesh_threadgroup).max(1)
            }
            other => {
                return Err(format!(
                    "tessellation PSO: domain shader without domain reflection: {other:?}"
                ));
            }
        };

        let (gs, gs_max_input_prims, gs_instance_count) = match gs_dxil {
            Some(gb) => {
                let mut gs_opts = CompileOptions::default();
                gs_opts.geometry_tessellation_emulation = true;
                let g = compile(ShaderStage::Geometry, gb, &rs, &gs_opts)?;
                let (mp, ic) = match &g.reflection.info {
                    StageInfo::Geometry {
                        max_input_primitives_per_mesh_threadgroup,
                        instance_count,
                        ..
                    } => ((*max_input_primitives_per_mesh_threadgroup).max(1), (*instance_count).max(1)),
                    other => {
                        return Err(format!(
                            "tessellation PSO: geometry shader without geometry reflection: {other:?}"
                        ));
                    }
                };
                (Some(g), mp, ic)
            }
            None => (None, ds_max_input_prims, 1),
        };

        let mut ps_opts = crate::state::pixel_compile_options(&blend, &d.rtv_formats);
        let full =
            if d.sample_count >= 32 { u32::MAX } else { (1u32 << d.sample_count.max(1)) - 1 };
        if d.sample_mask & full != full {
            ps_opts.sample_mask = Some(d.sample_mask);
        }
        let ps = match d.ps {
            Some(b) => Some(compile(ShaderStage::Fragment, b, &rs, &ps_opts)?),
            None => None,
        };

        let desc = MTL4MeshRenderPipelineDescriptor::new();
        let vlib = library(&vs)?;
        let hlib = library(&hs)?;
        let dlib = library(&ds)?;

        // Object stage: VS wrapper specialized with tessellationEnabled = true,
        // statically linked with stage-in function + irconverter_hull_shader.
        let tess_on: [u8; 1] = [1];
        let obj_name = format!("{}.dxil_irconverter_object_shader", vs.function_name);
        let obj_fn = specialized_function_descriptor(
            &vlib,
            &obj_name,
            &vs,
            &[("tessellationEnabled", MTLDataType::Bool, &tess_on)],
        );
        desc.setObjectFunctionDescriptor(Some(&obj_fn));

        let vs_out_bytes = (vertex_output_size as i32).to_ne_bytes();
        let max_tess_bytes = max_tess_factor.to_ne_bytes();
        let hull_fn = specialized_function_descriptor(
            &hlib,
            "irconverter_hull_shader",
            &hs,
            &[
                ("vertex_shader_output_size_fc", MTLDataType::Int, &vs_out_bytes),
                ("max_tessellation_factor_fc", MTLDataType::Float, &max_tess_bytes),
            ],
        );
        let mut obj_linked: Vec<Retained<MTL4FunctionDescriptor>> = Vec::with_capacity(2);
        if let Some(si) = &stage_in {
            let silib = library(si)?;
            obj_linked.push(Retained::into_super(function_descriptor(&silib, &si.function_name)));
        }
        obj_linked.push(hull_fn);
        let obj_linking = MTL4StaticLinkingDescriptor::new();
        obj_linking.setFunctionDescriptors(Some(&NSArray::from_retained_slice(&obj_linked)));
        desc.setObjectStaticLinkingDescriptor(Some(&obj_linking));

        // Mesh stage: either real GS (tessellationEnabled = true) or MSC's passthrough
        // geometry shader inside domainLibrary, statically linked with irconverter_tessellator
        // + irconverter_dxil_domain_shader.
        let mesh_fn = if let Some(g) = &gs {
            let glib = library(g)?;
            let so_off: [u8; 1] = [0];
            specialized_function_descriptor(
                &glib,
                &g.function_name,
                g,
                &[
                    ("tessellationEnabled", MTLDataType::Bool, &tess_on),
                    ("streamOutEnabled", MTLDataType::Bool, &so_off),
                    ("vertex_shader_output_size_fc", MTLDataType::Int, &vs_out_bytes),
                ],
            )
        } else {
            let passthrough_name = match output_primitive {
                1 => dxil_metal::runtime::POINT_PASSTHROUGH_GEOMETRY_SHADER,
                2 => dxil_metal::runtime::LINE_PASSTHROUGH_GEOMETRY_SHADER,
                _ => dxil_metal::runtime::TRIANGLE_PASSTHROUGH_GEOMETRY_SHADER,
            };
            Retained::into_super(function_descriptor(&dlib, passthrough_name))
        };
        desc.setMeshFunctionDescriptor(Some(&mesh_fn));

        let tess_fn = specialized_function_descriptor(
            &hlib,
            "irconverter_tessellator",
            &hs,
            &[
                ("vertex_shader_output_size_fc", MTLDataType::Int, &vs_out_bytes),
                ("max_tessellation_factor_fc", MTLDataType::Float, &max_tess_bytes),
            ],
        );
        let domain_fn = specialized_function_descriptor(
            &dlib,
            "irconverter_dxil_domain_shader",
            &ds,
            &[],
        );
        let mesh_linked = NSArray::from_retained_slice(&[tess_fn, domain_fn]);
        let mesh_linking = MTL4StaticLinkingDescriptor::new();
        mesh_linking.setFunctionDescriptors(Some(&mesh_linked));
        desc.setMeshStaticLinkingDescriptor(Some(&mesh_linking));

        if let Some(ps) = &ps {
            let plib = library(ps)?;
            desc.setFragmentFunctionDescriptor(Some(&shader_function_descriptor(&plib, ps)));
        }

        if !label.is_empty() {
            desc.setLabel(Some(&NSString::from_str(label)));
        }
        desc.setPayloadMemoryLength(16384);
        desc.setMaxTotalThreadgroupsPerMeshGrid(crate::mesh::MAX_MESH_GRID_THREADGROUPS as usize);
        if immut_opt {
            apply_immutable_pipeline_options(&desc);
            desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
            desc.setSupportObjectBinaryLinking(false);
            desc.setSupportMeshBinaryLinking(false);
            desc.setSupportFragmentBinaryLinking(false);
            desc.setColorAttachmentMappingState(
                MTL4LogicalToPhysicalColorAttachmentMappingState::Identity,
            );
        }
        if pso_opt_v2 {
            unsafe { desc.setMaxVertexAmplificationCount(1) };
            desc.setAlphaToOneState(MTL4AlphaToOneState::Disabled);
        }

        let ca = desc.colorAttachments();
        apply_color_attachments(&ca, &mtl_rtvs, rtv_count, &blend, pso_opt_v2);
        unsafe { desc.setRasterSampleCount(d.sample_count.max(1) as usize) };
        desc.setAlphaToCoverageState(if blend.alpha_to_coverage {
            MTL4AlphaToCoverageState::Enabled
        } else {
            MTL4AlphaToCoverageState::Disabled
        });

        let pso_key = Self::tessellation_pso_cache_key(
            vs.key,
            hs.key,
            ds.key,
            gs.as_ref().map_or(0, |g| g.key),
            stage_in.as_ref().map_or(0, |s| s.key),
            ps.as_ref().map_or(0, |p| p.key),
            vertex_output_size,
            output_primitive,
            max_tess_factor,
            blend,
            d,
            immut_opt,
            pso_opt_v2,
        );
        let build_tok = lifecycle::begin_build();
        let (pso, build_meta) = cache
            .render_pipeline_with_meta(Some(pso_key), &desc)
            .map_err(|e| format!("tessellation render pipeline: {e}"))?;
        let uid = super::next_pso_uid();
        let portable_recipe_key =
            (passtiming::enabled() || lifecycle::enabled() || cfg!(test)).then(|| {
                crate::metal::pso_manifest::tessellation_recipe_key(
                    &rs,
                    d,
                    hs_dxil,
                    ds_dxil,
                    gs_dxil,
                    immut_opt,
                    pso_opt_v2,
                )
            });
        let shader_key = vs.key as u64
            ^ (hs.key as u64).rotate_left(2)
            ^ (ds.key as u64).rotate_left(3)
            ^ gs.as_ref().map_or(0, |g| (g.key as u64).rotate_left(4))
            ^ ps.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1));
        let contrib_key = ContributorKey {
            shader_key,
            tag: None,
            pso_kind: "tessellation",
            pso_uid: uid,
            portable_recipe_key,
            base_device_key: Some(pso_key),
            device_key: Some(pso_key),
            stages: PipelineStageKeys {
                vs: Some(vs.key),
                hs: Some(hs.key),
                ds: Some(ds.key),
                gs: gs.as_ref().map(|g| g.key),
                ps: ps.as_ref().map(|p| p.key),
                ..Default::default()
            },
            variant: PipelineVariantInputs {
                immut_opt,
                pso_opt_v2,
                ..Default::default()
            },
        };
        let contrib_id = intern_pipeline_contributor(&contrib_key);
        lifecycle::finish_build(
            build_tok,
            uid,
            contrib_id,
            contrib_key,
            PipelineBuildReason::Create,
            build_meta,
        );

        let ds_state = if d.dsv_format == 0 {
            DepthStencilState::without_depth_stencil()
        } else {
            d.depth_stencil
        };
        let vs_sum = ShaderStageSummary::new(d.vs, &vs, &rs);
        let hs_sum = ShaderStageSummary::new(hs_dxil, &hs, &rs);
        let ds_sum = ShaderStageSummary::new(ds_dxil, &ds, &rs);
        let gs_sum = gs.as_ref().zip(gs_dxil).map(|(g, b)| (g, ShaderStageSummary::new(b, g, &rs)));
        let ps_sum = ps.as_ref().zip(d.ps).map(|(p, b)| (p, b, ShaderStageSummary::new(b, p, &rs)));
        let pre_raster_reads = vs_sum.stage_reads_resources(&vs, pso_opt_v2)
            | hs_sum.stage_reads_resources(&hs, pso_opt_v2)
            | ds_sum.stage_reads_resources(&ds, pso_opt_v2)
            | gs_sum.as_ref().map_or(0, |(g, s)| s.stage_reads_resources(g, pso_opt_v2));
        let vs_writes_uav = vs_sum.shader_writes_uav(true)
            || hs_sum.shader_writes_uav(true)
            || ds_sum.shader_writes_uav(true)
            || gs_sum.as_ref().is_some_and(|(_, s)| s.shader_writes_uav(true));
        let ps_writes_uav = ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_uav(true));
        let writes_uav = vs_writes_uav || ps_writes_uav;
        let (ps_srv_uav_classes, ps_read_classes) = match &ps_sum {
            Some((p, _, s)) => {
                let srv_uav = s.stage_srv_uav_classes(p, &rs, true);
                let mut m = srv_uav;
                if s.stage_may_read_cbv(&rs, true) {
                    m |= READS_BUF;
                }
                (srv_uav, m)
            }
            None => (0, 0),
        };
        let uses_uav = writes_uav
            || vs_sum.shader_uses_uav(&rs)
            || hs_sum.shader_uses_uav(&rs)
            || ds_sum.shader_uses_uav(&rs)
            || gs_sum.as_ref().is_some_and(|(_, s)| s.shader_uses_uav(&rs))
            || ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_uses_uav(&rs));
        let (vs_access, vs_hk_profile) = vs_sum.for_stage(d.vs, &rs, &vs, true);
        let (ps_access, ps_hk_profile) = match &ps_sum {
            Some((p, b, s)) => {
                let (acc, hk) = s.for_stage(b, &rs, p, false);
                (Some(acc), Some(hk))
            }
            None => (None, None),
        };
        let ps_uses_rov = ps
            .as_ref()
            .is_some_and(|p| super::reflection::cached_metallib_uses_rov_uniform(p));
        let ps_writes_uav = ps_writes_uav || ps_uses_rov;
        let writes_uav = writes_uav || ps_uses_rov;
        let uses_uav = uses_uav || ps_uses_rov;
        let vs_plans = super::StageSlotPlans::from_access(&vs_access);
        let ps_plans = ps_access.as_ref().map(super::StageSlotPlans::from_access);
        Ok(GraphicsPipeline {
            uid,
            contrib_id: AtomicU32::new(contrib_id),
            icb_contrib_id: AtomicU32::new(contrib_id),
            pso,
            rs,
            raster: d.raster,
            blend,
            depth_stencil: depth_stencil_state(&ds_state)?,
            depth_bounds: ds_state.depth_bounds,
            needs_draw_params: *needs_draw_params,
            topology_type: d.topology_type,
            strip_cut: d.strip_cut,
            rtv_formats: d.rtv_formats.clone(),
            dsv_format: d.dsv_format,
            sample_count: d.sample_count.max(1),
            vertex_slots,
            pre_raster_reads,
            vs_reads_cbv_or_ia: true,
            writes_uav,
            sm66_pre_raster_reads: pre_raster_reads,
            sm66_vs_reads_cbv_or_ia: true,
            sm66_writes_uav: writes_uav,
            sm66_narrowed: false,
            vs_writes_uav,
            ps_writes_uav,
            ps_read_classes,
            ps_srv_uav_classes,
            uses_uav,
            ps_uses_rov,
            vs_access,
            ps_access,
            vs_plans,
            ps_plans,
            vs_hk_profile,
            ps_hk_profile,
            vs,
            ps,
            gs_emu: None,
            tess_emu: Some(TessellationEmulation {
                hs,
                ds,
                gs,
                stage_in,
                output_primitive,
                vs_output_size_in_bytes: vertex_output_size,
                gs_max_input_primitives_per_mesh_threadgroup: gs_max_input_prims,
                hs_max_patches_per_object_threadgroup: hs_max_patches,
                hs_input_control_point_count: hs_input_cps,
                hs_max_object_threads_per_patch: hs_threads_per_patch,
                hs_max_tessellation_factor: max_tess_factor,
                gs_instance_count,
            }),
            icb_desc: None,
            icb_pso: OnceLock::new(),
            tbuf_spec: None,
        })
    }

    pub fn new_with_opts(
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        label: &str,
        lazy_icb: bool,
    ) -> Result<GraphicsPipeline, String> {
        Self::new_with_pso_opts(
            rs,
            d,
            label,
            lazy_icb,
            shader_immutable_opt(),
            shader_pso_opt_v2(),
        )
    }

    pub fn new_with_all_opts(
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        label: &str,
        lazy_icb: bool,
        immut_opt: bool,
    ) -> Result<GraphicsPipeline, String> {
        Self::new_with_pso_opts(rs, d, label, lazy_icb, immut_opt, shader_pso_opt_v2())
    }

    pub fn new_with_pso_opts(
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        label: &str,
        lazy_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<GraphicsPipeline, String> {
        let rs_for_manifest = rs.clone();
        let out = Self::new_in_cache(pso_cache()?, rs, d, label, lazy_icb, immut_opt, pso_opt_v2)?;
        let icb_manifest_key = out.icb_desc.as_ref().map(|(_, k, _)| *k).or_else(|| {
            out.tbuf_spec.as_ref().and_then(|s| s.lazy_icb.then_some(s.base_icb_key))
        });
        crate::metal::pso_manifest::note_graphics(
            &rs_for_manifest,
            d,
            lazy_icb,
            immut_opt,
            pso_opt_v2,
            icb_manifest_key,
        );
        Ok(out)
    }

    /// Computes the exact `PipelineCache` render key(s) (primary + optional ICB variant) for a
    /// portable graphics recipe without creating any Metal libraries, vertex descriptors, or
    /// pipeline states. Call inside `run_cache_only`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn expected_cache_keys(
        rs: &RootSignature,
        d: &GraphicsDesc,
        lazy_icb: bool,
        with_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<Vec<u128>, String> {
        let (blend, mtl_rtvs, rtv_count) =
            resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        let vs = compile(ShaderStage::Vertex, d.vs, rs, &CompileOptions::default())?;
        let StageInfo::Vertex { inputs, .. } = &vs.reflection.info else {
            return Err(format!("vertex shader without vertex reflection: {:?}", vs.reflection.info));
        };
        let mut ps_opts = crate::state::pixel_compile_options(&blend, &d.rtv_formats);
        let full =
            if d.sample_count >= 32 { u32::MAX } else { (1u32 << d.sample_count.max(1)) - 1 };
        if d.sample_mask & full != full {
            ps_opts.sample_mask = Some(d.sample_mask);
        }
        let (ps, elided_null_ps) = match d.ps {
            Some(b) => {
                let compiled = compile(ShaderStage::Fragment, b, rs, &ps_opts)?;
                if can_elide_null_fragment(
                    b,
                    &compiled,
                    rs,
                    &blend,
                    &mtl_rtvs,
                    rtv_count,
                    ps_opts.sample_mask.is_some(),
                ) {
                    (None, true)
                } else {
                    (Some(compiled), false)
                }
            }
            None => (None, false),
        };
        let disable_elided_blend = elided_null_ps_needs_blend_disable(
            elided_null_ps,
            pso_opt_v2,
            &blend,
            &mtl_rtvs,
            rtv_count,
        );
        let (vs_r, vs_w) = dxil_metal::air_tbuf::shader_tbuf_fc_flags(&vs.reflection);
        let (ps_r, ps_w) = ps
            .as_ref()
            .map_or((false, false), |p| dxil_metal::air_tbuf::shader_tbuf_fc_flags(&p.reflection));
        let has_tbuf_r = vs_r || ps_r;
        let has_tbuf_w = vs_w || ps_w;
        let (_, _, init_r, init_w) = initial_tbuf_spec_masks(rs, has_tbuf_r, has_tbuf_w);

        let mut layout = d.input_layout.clone();
        dxil_metal::compiler::resolve_append_aligned(
            &mut layout,
            crate::format_ext::vertex_format_size,
        );
        let mut key = dxil_metal::hash::KeyHasher::new("d3d12-metal graphics pso v3");
        key.u128(vs.key).u128(ps.as_ref().map_or(0, |p| p.key));
        for inp in inputs {
            let fallback;
            let e = match layout
                .iter()
                .find(|e| semantic_matches(&inp.name, &e.semantic_name, e.semantic_index))
            {
                Some(e) => e,
                None => {
                    fallback = InputElement {
                        semantic_name: inp.name.clone(),
                        semantic_index: 0,
                        format: infer_vertex_input_format(d.vs, &inp.name),
                        input_slot: MAX_VERTEX_SLOTS - 1,
                        aligned_byte_offset: 0,
                        input_slot_class: 1,
                        instance_data_step_rate: 0,
                    };
                    &fallback
                }
            };
            if e.input_slot >= MAX_VERTEX_SLOTS {
                return Err(format!(
                    "input slot {} (max {})",
                    e.input_slot,
                    MAX_VERTEX_SLOTS - 1
                ));
            }
            let _fmt = crate::format_ext::vertex_format(e.format).ok_or_else(|| {
                format!("vertex format {} ({})", e.format, crate::format::info(e.format).name)
            })?;
            let attr_idx = dxil_metal::runtime::STAGE_IN_ATTRIBUTE_START_INDEX as usize
                + inp.attribute_index as usize;
            if attr_idx >= MAX_VERTEX_ATTRIBUTES {
                return Err(format!(
                    "vertex attribute index {attr_idx} (max {})",
                    MAX_VERTEX_ATTRIBUTES - 1
                ));
            }
            key.u32(inp.attribute_index as u32)
                .u32(e.format)
                .u32(e.input_slot)
                .u32(e.aligned_byte_offset)
                .u32(e.input_slot_class)
                .u32(e.instance_data_step_rate);
        }
        RenderPsoStateKey::new(blend, &d.rtv_formats, d.sample_count, d.topology_type)
            .write_to(&mut key);

        let mut base_key = key.finish();
        if immut_opt {
            base_key ^= IMMUTABLE_OPT_KEY_SALT;
        }
        if pso_opt_v2 {
            base_key ^= SHADER_PSO_OPT_V2_SALT;
        }
        if disable_elided_blend {
            base_key ^= NULL_PS_BLEND_DISABLE_SALT;
        }
        let primary_base_key =
            if lazy_icb { base_key ^ 0x4e4f_5f49_4342_5f31_u128 } else { base_key };
        let primary_key =
            mix_tbuf_cache_key(primary_base_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
        let mut out = Vec::with_capacity(if with_icb && lazy_icb { 2 } else { 1 });
        out.push(primary_key);
        if with_icb && lazy_icb {
            out.push(mix_tbuf_cache_key(base_key, has_tbuf_r, has_tbuf_w, init_r, init_w));
        }
        Ok(out)
    }

    pub(crate) fn new_in_cache(
        cache: &PipelineCache,
        rs: Arc<RootSignature>,
        d: &GraphicsDesc,
        label: &str,
        lazy_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<GraphicsPipeline, String> {
        let (blend, mtl_rtvs, rtv_count) =
            resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        if !blend.unsupported_logic_ops.is_empty() {
            log::warn!(
                target: "d3d",
                "graphics PSO: unsupported logic ops {:?} (blending off)",
                blend.unsupported_logic_ops.as_slice()
            );
        }
        let vs = compile(ShaderStage::Vertex, d.vs, &rs, &CompileOptions::default())?;
        let StageInfo::Vertex { needs_draw_params, inputs, .. } = &vs.reflection.info else {
            return Err(format!("vertex shader without vertex reflection: {:?}", vs.reflection.info));
        };
        let mut ps_opts = crate::state::pixel_compile_options(&blend, &d.rtv_formats);
        let full =
            if d.sample_count >= 32 { u32::MAX } else { (1u32 << d.sample_count.max(1)) - 1 };
        if d.sample_mask & full != full {
            ps_opts.sample_mask = Some(d.sample_mask);
        }
        let (ps, elided_null_ps) = match d.ps {
            Some(b) => {
                let compiled = compile(ShaderStage::Fragment, b, &rs, &ps_opts)?;
                if can_elide_null_fragment(
                    b,
                    &compiled,
                    &rs,
                    &blend,
                    &mtl_rtvs,
                    rtv_count,
                    ps_opts.sample_mask.is_some(),
                ) {
                    (None, true)
                } else {
                    (Some(compiled), false)
                }
            }
            None => (None, false),
        };
        let disable_elided_blend = elided_null_ps_needs_blend_disable(
            elided_null_ps,
            pso_opt_v2,
            &blend,
            &mtl_rtvs,
            rtv_count,
        );

        let desc = MTL4RenderPipelineDescriptor::new();
        let vlib = library(&vs)?;
        let plib = ps.as_ref().map(|p| library(p)).transpose()?;
        let (vs_r, vs_w) = dxil_metal::air_tbuf::shader_tbuf_fc_flags(&vs.reflection);
        let (ps_r, ps_w) = ps
            .as_ref()
            .map_or((false, false), |p| dxil_metal::air_tbuf::shader_tbuf_fc_flags(&p.reflection));
        let has_tbuf_r = vs_r || ps_r;
        let has_tbuf_w = vs_w || ps_w;
        let (read_vol, write_vol, init_r, init_w) =
            initial_tbuf_spec_masks(&rs, has_tbuf_r, has_tbuf_w);
        desc.setVertexFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
            &vlib,
            &vs,
            (init_r, init_w),
        )));
        if let (Some(ps), Some(plib)) = (&ps, &plib) {
            desc.setFragmentFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
                plib,
                ps,
                (init_r, init_w),
            )));
        }
        if !label.is_empty() {
            desc.setLabel(Some(&NSString::from_str(label)));
        } else if let Some(l) = crate::metal::gpucapture::pipeline_label(
            label,
            "gfx",
            vs.key as u64 ^ ps.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1)),
        ) {
            desc.setLabel(Some(&NSString::from_str(&l)));
        }
        if immut_opt {
            apply_immutable_pipeline_options(&desc);
            desc.setSupportVertexBinaryLinking(false);
            desc.setSupportFragmentBinaryLinking(false);
            desc.setColorAttachmentMappingState(
                MTL4LogicalToPhysicalColorAttachmentMappingState::Identity,
            );
        }
        if pso_opt_v2 {
            unsafe { desc.setMaxVertexAmplificationCount(1) };
            desc.setAlphaToOneState(MTL4AlphaToOneState::Disabled);
        }

        // Vertex fetch: match the layout's elements to the shader's inputs.
        // If a PSO's input layout omits a declared VS input (e.g. an unused attribute or a
        // synthesized default layout), bind a constant step-rate fallback on slot MAX_VERTEX_SLOTS - 1
        // with the scalar format inferred from the DXBC input signature.
        let mut layout = d.input_layout.clone();
        dxil_metal::compiler::resolve_append_aligned(
            &mut layout,
            crate::format_ext::vertex_format_size,
        );
        desc.setSupportIndirectCommandBuffers(if lazy_icb {
            MTL4IndirectCommandBufferSupportState::Disabled
        } else {
            MTL4IndirectCommandBufferSupportState::Enabled
        });
        let mut key = dxil_metal::hash::KeyHasher::new("d3d12-metal graphics pso v3");
        key.u128(vs.key).u128(ps.as_ref().map_or(0, |p| p.key));
        let mut vertex_slots = 0u32;
        if !inputs.is_empty() {
            let vd = MTLVertexDescriptor::new();
            for inp in inputs {
                let fallback;
                let e = match layout
                    .iter()
                    .find(|e| semantic_matches(&inp.name, &e.semantic_name, e.semantic_index))
                {
                    Some(e) => e,
                    None => {
                        fallback = InputElement {
                            semantic_name: inp.name.clone(),
                            semantic_index: 0,
                            format: infer_vertex_input_format(d.vs, &inp.name),
                            input_slot: MAX_VERTEX_SLOTS - 1,
                            aligned_byte_offset: 0,
                            input_slot_class: 1,
                            instance_data_step_rate: 0,
                        };
                        &fallback
                    }
                };
                if e.input_slot >= MAX_VERTEX_SLOTS {
                    return Err(format!(
                        "input slot {} (max {})",
                        e.input_slot,
                        MAX_VERTEX_SLOTS - 1
                    ));
                }
                let fmt = crate::format_ext::vertex_format(e.format).ok_or_else(|| {
                    format!("vertex format {} ({})", e.format, crate::format::info(e.format).name)
                })?;
                let attr_idx = dxil_metal::runtime::STAGE_IN_ATTRIBUTE_START_INDEX as usize
                    + inp.attribute_index as usize;
                if attr_idx >= MAX_VERTEX_ATTRIBUTES {
                    return Err(format!(
                        "vertex attribute index {attr_idx} (max {})",
                        MAX_VERTEX_ATTRIBUTES - 1
                    ));
                }
                let a = unsafe { vd.attributes().objectAtIndexedSubscript(attr_idx) };
                a.setFormat(fmt);
                unsafe {
                    a.setOffset(e.aligned_byte_offset as usize);
                    a.setBufferIndex(vertex_buffer_index(e.input_slot));
                }
                let l = unsafe {
                    vd.layouts().objectAtIndexedSubscript(vertex_buffer_index(e.input_slot))
                };
                unsafe { l.setStride(usize::MAX) }; // MTLBufferLayoutStrideDynamic
                if e.input_slot_class == 1 {
                    if e.instance_data_step_rate == 0 {
                        l.setStepFunction(MTLVertexStepFunction::Constant);
                        unsafe { l.setStepRate(0) };
                    } else {
                        l.setStepFunction(MTLVertexStepFunction::PerInstance);
                        unsafe { l.setStepRate(e.instance_data_step_rate as usize) };
                    }
                }
                vertex_slots |= 1 << e.input_slot;
                key.u32(inp.attribute_index as u32)
                    .u32(e.format)
                    .u32(e.input_slot)
                    .u32(e.aligned_byte_offset)
                    .u32(e.input_slot_class)
                    .u32(e.instance_data_step_rate);
            }
            desc.setVertexDescriptor(Some(&vd));
        }

        let ca = desc.colorAttachments();
        apply_color_attachments(&ca, &mtl_rtvs, rtv_count, &blend, pso_opt_v2 || disable_elided_blend);
        unsafe { desc.setRasterSampleCount(d.sample_count.max(1) as usize) };
        desc.setAlphaToCoverageState(if blend.alpha_to_coverage {
            MTL4AlphaToCoverageState::Enabled
        } else {
            MTL4AlphaToCoverageState::Disabled
        });
        desc.setInputPrimitiveTopology(crate::topology::topology_class(d.topology_type));
        RenderPsoStateKey::new(blend, &d.rtv_formats, d.sample_count, d.topology_type)
            .write_to(&mut key);

        let mut base_key = key.finish();
        if immut_opt {
            base_key ^= IMMUTABLE_OPT_KEY_SALT;
        }
        if pso_opt_v2 {
            base_key ^= SHADER_PSO_OPT_V2_SALT;
        }
        if disable_elided_blend {
            base_key ^= NULL_PS_BLEND_DISABLE_SALT;
        }
        let primary_base_key =
            if lazy_icb { base_key ^ 0x4e4f_5f49_4342_5f31_u128 } else { base_key };
        let primary_key =
            mix_tbuf_cache_key(primary_base_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
        let build_tok = lifecycle::begin_build();
        let (pso, build_meta) = cache
            .render_pipeline_with_meta(Some(primary_key), &desc)
            .map_err(|e| format!("render pipeline: {e}"))?;
        let uid = super::next_pso_uid();
        let portable_recipe_key =
            (passtiming::enabled() || lifecycle::enabled() || cfg!(test)).then(|| {
                crate::metal::pso_manifest::graphics_recipe_key(
                    &rs,
                    d,
                    lazy_icb,
                    !lazy_icb,
                    immut_opt,
                    pso_opt_v2,
                )
            });
        let shader_key = vs.key as u64 ^ ps.as_ref().map_or(0, |s| (s.key as u64).rotate_left(1));
        let contrib_key = ContributorKey {
            shader_key,
            tag: None,
            pso_kind: "graphics",
            pso_uid: uid,
            portable_recipe_key,
            base_device_key: Some(primary_base_key),
            device_key: Some(primary_key),
            stages: PipelineStageKeys {
                vs: Some(vs.key),
                ps: ps.as_ref().map(|p| p.key),
                ..Default::default()
            },
            variant: PipelineVariantInputs {
                tbuf_has_read: has_tbuf_r,
                tbuf_has_write: has_tbuf_w,
                tbuf_read_volatile: read_vol,
                tbuf_write_volatile: write_vol,
                tbuf_read_mask: init_r,
                tbuf_write_mask: init_w,
                tbuf_spec_gen: 0,
                icb_enabled: !lazy_icb,
                lazy_icb,
                pin_tg: false,
                threadgroup: [0; 3],
                immut_opt,
                pso_opt_v2,
                null_ps_elided: elided_null_ps,
                sched_salt: 0,
            },
        };
        let contrib_id = intern_pipeline_contributor(&contrib_key);
        let init_icb_cid = if !lazy_icb { contrib_id } else { 0 };
        lifecycle::finish_build(
            build_tok,
            uid,
            contrib_id,
            contrib_key.clone(),
            PipelineBuildReason::Create,
            build_meta,
        );
        let (icb_desc, tbuf_spec) =
            if needs_tbuf_spec_tracker(has_tbuf_r, has_tbuf_w, read_vol, write_vol) {
                (
                    None,
                    Some(Arc::new(GraphicsTbufSpec {
                        has_read: has_tbuf_r,
                        has_write: has_tbuf_w,
                        read_volatile: read_vol,
                        write_volatile: write_vol,
                        vs_has_fc: vs_r || vs_w,
                        ps_has_fc: ps_r || ps_w,
                        lazy_icb,
                        base_primary_key: primary_base_key,
                        base_icb_key: base_key,
                        base_contrib: contrib_key,
                        spec_read: AtomicU64::new(init_r),
                        spec_write: AtomicU64::new(init_w),
                        spec_gen: AtomicU64::new(0),
                        icb_spec_read: AtomicU64::new(if lazy_icb {
                            if has_tbuf_r && read_vol { u64::MAX } else { 0 }
                        } else {
                            init_r
                        }),
                        icb_spec_write: AtomicU64::new(if lazy_icb {
                            if has_tbuf_w && write_vol { u64::MAX } else { 0 }
                        } else {
                            init_w
                        }),
                        has_override: AtomicBool::new(false),
                        has_icb_override: AtomicBool::new(false),
                        vlib,
                        plib,
                        compile_mu: Mutex::new(desc),
                        override_pso: RwLock::new(None),
                        override_icb_pso: RwLock::new(None),
                        retired: Mutex::new(Vec::new()),
                    })),
                )
            } else {
                let icb_key =
                    mix_tbuf_cache_key(base_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
                let mut icb_contrib = contrib_key;
                icb_contrib.base_device_key = Some(base_key);
                icb_contrib.device_key = Some(icb_key);
                icb_contrib.variant.icb_enabled = true;
                (lazy_icb.then_some((desc, icb_key, icb_contrib)), None)
            };
        let ds = if d.dsv_format == 0 {
            DepthStencilState::without_depth_stencil()
        } else {
            d.depth_stencil
        };
        if ds.depth_bounds {
            log::warn!(
                target: "d3d",
                "graphics PSO enables the depth bounds test, which is reported unsupported; ignored"
            );
        }
        let vs_sum = ShaderStageSummary::new(d.vs, &vs, &rs);
        let ps_sum = ps.as_ref().zip(d.ps).map(|(p, b)| (p, b, ShaderStageSummary::new(b, p, &rs)));
        let msc_usage = msc_stage_usage();
        let sm66_gfx = sm66_gfx_stage_exact();
        let base_use_msc = pso_opt_v2 || msc_usage;
        let dxil_pre_raster = vs_sum.stage_reads_resources(&vs, false);
        let base_pre_raster = if base_use_msc {
            vs_sum.stage_reads_resources(&vs, true)
        } else {
            dxil_pre_raster
        };
        let sm66_pre_raster_reads = vs_sum.stage_srv_uav_classes(&vs, &rs, true);
        let dxil_vs_cbv = vertex_slots != 0 || vs_sum.stage_may_read_cbv(&rs, false);
        let base_vs_cbv = dxil_vs_cbv;
        let sm66_vs_reads_cbv_or_ia = vertex_slots != 0 || vs_sum.stage_may_read_cbv(&rs, true);
        let dxil_writes_uav = vs_sum.shader_writes_uav(false)
            || ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_uav(false));
        let vs_writes_uav = vs_sum.shader_writes_uav(true);
        let ps_writes_uav = ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_uav(true));
        let base_writes_uav = if base_use_msc {
            vs_writes_uav || ps_writes_uav
        } else {
            dxil_writes_uav
        };
        if ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_writes_buf_uav()) {
            note_frag_buf_write();
        }
        let sm66_writes_uav = vs_writes_uav || ps_writes_uav;
        let pre_raster_reads = if sm66_gfx { sm66_pre_raster_reads } else { base_pre_raster };
        let vs_reads_cbv_or_ia = if sm66_gfx { sm66_vs_reads_cbv_or_ia } else { base_vs_cbv };
        let writes_uav = if sm66_gfx { sm66_writes_uav } else { base_writes_uav };
        let (ps_srv_uav_classes, ps_read_classes) = match &ps_sum {
            Some((p, _, s)) => {
                let srv_uav = s.stage_srv_uav_classes(p, &rs, true);
                let mut m = srv_uav;
                if s.stage_may_read_cbv(&rs, true) {
                    m |= READS_BUF;
                }
                (srv_uav, m)
            }
            None => (0, 0),
        };
        let uses_uav = writes_uav
            || vs_sum.shader_uses_uav(&rs)
            || ps_sum.as_ref().is_some_and(|(_, _, s)| s.shader_uses_uav(&rs));
        let both_classes = READS_TEX | READS_BUF;
        let msc_proven =
            vs_sum.msc_proven() && ps_sum.as_ref().is_none_or(|(_, _, s)| s.msc_proven());
        let sm66_narrowed = sm66_pre_raster_reads != dxil_pre_raster
            || sm66_vs_reads_cbv_or_ia != dxil_vs_cbv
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
        let (vs_access, vs_hk_profile) = vs_sum.for_stage(d.vs, &rs, &vs, true);
        let (ps_access, ps_hk_profile) = match &ps_sum {
            Some((p, b, s)) => {
                let (acc, hk) = s.for_stage(b, &rs, p, false);
                (Some(acc), Some(hk))
            }
            None => (None, None),
        };
        let ps_uses_rov = ps
            .as_ref()
            .is_some_and(|p| super::reflection::cached_metallib_uses_rov_uniform(p));
        let ps_writes_uav = ps_writes_uav || ps_uses_rov;
        let writes_uav = writes_uav || ps_uses_rov;
        let sm66_writes_uav = sm66_writes_uav || ps_uses_rov;
        let uses_uav = uses_uav || ps_uses_rov;
        let vs_plans = super::StageSlotPlans::from_access(&vs_access);
        let ps_plans = ps_access.as_ref().map(super::StageSlotPlans::from_access);
        Ok(GraphicsPipeline {
            uid,
            contrib_id: AtomicU32::new(contrib_id),
            icb_contrib_id: AtomicU32::new(init_icb_cid),
            pso,
            rs,
            raster: d.raster,
            blend,
            depth_stencil: depth_stencil_state(&ds)?,
            depth_bounds: ds.depth_bounds,
            needs_draw_params: *needs_draw_params,
            topology_type: d.topology_type,
            strip_cut: d.strip_cut,
            rtv_formats: d.rtv_formats.clone(),
            dsv_format: d.dsv_format,
            sample_count: d.sample_count.max(1),
            vertex_slots,
            pre_raster_reads,
            vs_reads_cbv_or_ia,
            writes_uav,
            sm66_pre_raster_reads,
            sm66_vs_reads_cbv_or_ia,
            sm66_writes_uav,
            sm66_narrowed,
            vs_writes_uav,
            ps_writes_uav,
            ps_read_classes,
            ps_srv_uav_classes,
            uses_uav,
            ps_uses_rov,
            vs_access,
            ps_access,
            vs_plans,
            ps_plans,
            vs_hk_profile,
            ps_hk_profile,
            vs: vs.clone(),
            ps,
            gs_emu: None,
            tess_emu: None,
            icb_desc,
            icb_pso: OnceLock::new(),
            tbuf_spec,
        })
    }

    /// Monotonic primary-specialization generation (`0` for the initial PSO; incremented on
    /// every `air_tbuf` primary re-specialization so render encoders sharing this
    /// `Arc<GraphicsPipeline>` rebind after another list re-specializes it).
    #[inline(always)]
    pub fn tbuf_spec_gen(&self) -> u64 {
        self.tbuf_spec.as_ref().map_or(0, |s| s.spec_gen.load(Ordering::Acquire))
    }

    /// Returns `true` if a new software typed-buffer format or swizzle was created after this
    /// pipeline's last primary specialization.
    #[inline(always)]
    pub fn needs_tbuf_respec(&self) -> bool {
        let Some(ref spec) = self.tbuf_spec else {
            return false;
        };
        let (cur_r, cur_w) = crate::metal::views::active_sw_typed_masks();
        (spec.has_read && (cur_r & !spec.spec_read.load(Ordering::Acquire)) != 0)
            || (spec.has_write && (cur_w & !spec.spec_write.load(Ordering::Acquire)) != 0)
    }

    /// Returns the up-to-date primary `MTLRenderPipelineState`, borrowing `&self.pso` on the
    /// steady-state path and lazily re-specializing only when new software typed-buffer formats
    /// appear after PSO creation.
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

    /// Returns an up-to-date ICB-capable `MTLRenderPipelineState`, handling both `AW2_GFX_LAZY_ICB`
    /// and lazy `air_tbuf` function-constant re-specialization.
    #[inline(always)]
    pub fn active_icb_pso(&self) -> Result<PsoRef<'_, MtlRenderPipeline>, String> {
        let Some(ref spec) = self.tbuf_spec else {
            return self.icb_pso().map(PsoRef::Borrowed);
        };
        if !spec.lazy_icb {
            return self.active_pso();
        }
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
        spec: &GraphicsTbufSpec,
        desc: &MTL4RenderPipelineDescriptor,
        eff_r: u64,
        eff_w: u64,
    ) {
        if spec.vs_has_fc {
            desc.setVertexFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
                &spec.vlib,
                &self.vs,
                (eff_r, eff_w),
            )));
        }
        if spec.ps_has_fc {
            if let (Some(ps), Some(plib)) = (&self.ps, &spec.plib) {
                desc.setFragmentFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
                    plib,
                    ps,
                    (eff_r, eff_w),
                )));
            }
        }
    }

    #[cold]
    fn respecialize_tbuf(
        &self,
        spec: &GraphicsTbufSpec,
        for_icb: bool,
    ) -> Result<(PsoRef<'_, MtlRenderPipeline>, u64), String> {
        let desc = spec.compile_mu.lock().unwrap();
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
        desc.setSupportIndirectCommandBuffers(if for_icb || !spec.lazy_icb {
            MTL4IndirectCommandBufferSupportState::Enabled
        } else {
            MTL4IndirectCommandBufferSupportState::Disabled
        });
        let base = if for_icb { spec.base_icb_key } else { spec.base_primary_key };
        let key = mix_tbuf_cache_key(base, spec.has_read, spec.has_write, eff_r, eff_w);
        let build_tok = lifecycle::begin_build();
        let (new_pso, build_meta) = pso_cache()?
            .render_pipeline_with_meta(Some(key), &desc)
            .map_err(|e| format!("render pipeline (tbuf respec, icb={for_icb}): {e}"))?;
        if for_icb {
            let first_icb = !spec.has_icb_override.load(Ordering::Acquire);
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
            if first_icb {
                crate::metal::pso_manifest::note_graphics_icb(spec.base_icb_key);
            }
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
            if !spec.lazy_icb {
                self.icb_contrib_id.store(new_cid, Ordering::Release);
            }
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

    /// Returns an ICB-capable `MTLRenderPipelineState` (`supportIndirectCommandBuffers == Enabled`),
    /// compiling and caching it on first demand when `AW2_GFX_LAZY_ICB=1` is active.
    pub fn icb_pso(&self) -> Result<&MtlRenderPipeline, String> {
        if let Some(ref spec) = self.tbuf_spec {
            if !spec.lazy_icb {
                return Ok(&self.pso);
            }
            return self
                .icb_pso
                .get_or_init(|| {
                    let desc = spec.compile_mu.lock().unwrap();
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
                    desc.setSupportIndirectCommandBuffers(
                        MTL4IndirectCommandBufferSupportState::Enabled,
                    );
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
                        .map_err(|e| format!("render pipeline (icb): {e}"))?;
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
                    // Seed override_icb_pso if not already populated so active_icb_pso() reuses
                    // this exact specialization without redundant cache lookups.
                    if !spec.has_icb_override.load(Ordering::Acquire) {
                        *spec.override_icb_pso.write().unwrap() = Some(pso.clone());
                        spec.icb_spec_read.store(eff_r, Ordering::Release);
                        spec.icb_spec_write.store(eff_w, Ordering::Release);
                        spec.has_icb_override.store(true, Ordering::Release);
                    }
                    crate::metal::pso_manifest::note_graphics_icb(spec.base_icb_key);
                    Ok(pso)
                })
                .as_deref()
                .map_err(Clone::clone);
        }
        let Some((desc, icb_key, icb_contrib)) = &self.icb_desc else {
            return Ok(&self.pso);
        };
        self.icb_pso
            .get_or_init(|| {
                desc.setSupportIndirectCommandBuffers(
                    MTL4IndirectCommandBufferSupportState::Enabled,
                );
                let build_tok = lifecycle::begin_build();
                let (pso, build_meta) = pso_cache()?
                    .render_pipeline_with_meta(Some(*icb_key), desc)
                    .map_err(|e| format!("render pipeline (icb): {e}"))?;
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
                crate::metal::pso_manifest::note_graphics_icb(*icb_key);
                Ok(pso)
            })
            .as_deref()
            .map_err(Clone::clone)
    }

    /// Prewarms the ICB-capable `MTLRenderPipelineState` variant directly into `cache`
    /// during cold-device shader prewarming so `icb_pso()` never compiles on demand mid-gameplay.
    pub(crate) fn prewarm_icb_in_cache(&self, cache: &PipelineCache) -> Result<(), String> {
        if let Some(ref spec) = self.tbuf_spec {
            if !spec.lazy_icb {
                return Ok(());
            }
            let desc = spec.compile_mu.lock().unwrap();
            let eff_r = spec.spec_read.load(Ordering::Acquire);
            let eff_w = spec.spec_write.load(Ordering::Acquire);
            self.apply_tbuf_function_descriptors(spec, &desc, eff_r, eff_w);
            desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Enabled);
            let key = mix_tbuf_cache_key(
                spec.base_icb_key,
                spec.has_read,
                spec.has_write,
                eff_r,
                eff_w,
            );
            return cache
                .render_pipeline(Some(key), &desc)
                .map(|_| ())
                .map_err(|e| format!("render pipeline (icb prewarm): {e}"));
        }
        let Some((desc, icb_key, _)) = &self.icb_desc else {
            return Ok(());
        };
        desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Enabled);
        cache
            .render_pipeline(Some(*icb_key), desc)
            .map(|_| ())
            .map_err(|e| format!("render pipeline (icb prewarm): {e}"))
    }

    /// Test-only helper: build a real Metal 4 `GraphicsPipeline` from inline MSL
    /// without requiring `libmetalirconverter.dylib` on the test host.
    #[cfg(test)]
    pub(crate) fn new_test_msl(
        msl: &str,
        vs_name: &str,
        fs_name: &str,
        rtv_format_dxgi: u32,
        sample_count: u32,
        label: &str,
    ) -> Result<Self, String> {
        use dxil_metal::root_signature::{RootSignatureDesc, RootSignatureVersion};
        use dxil_metal::{ShaderReflection, ShaderStage, StageInfo};

        let d = crate::metal::device().ok_or("no Metal 4 device")?;
        let lib = d
            .dev
            .newLibraryWithSource_options_error(&NSString::from_str(msl), None)
            .map_err(|e| format!("newLibraryWithSource({label}): {e}"))?;
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&super::function_descriptor(&lib, vs_name)));
        desc.setFragmentFunctionDescriptor(Some(&super::function_descriptor(&lib, fs_name)));
        unsafe { desc.setRasterSampleCount(sample_count.max(1) as usize) };
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
        let mtl_fmt = crate::format::info(rtv_format_dxgi).mtl;
        let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        ca.setPixelFormat(mtl_fmt);
        desc.setLabel(Some(&NSString::from_str(label)));
        let pso = pso_cache()?
            .render_pipeline(None, &desc)
            .map_err(|e| format!("render_pipeline({label}): {e}"))?;
        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: Vec::new(),
            static_samplers: Vec::new(),
            flags: 0,
        });
        let vs_key = dxil_metal::hash::hash128(
            format!("test-msl-vs:{label}:{vs_name}:{msl}").as_bytes(),
        );
        let ps_key = dxil_metal::hash::hash128(
            format!("test-msl-ps:{label}:{fs_name}:{msl}").as_bytes(),
        );
        let dummy_vs = Arc::new(CompiledShader {
            producer: dxil_metal::ShaderProducer::Msc,
            metallib: Vec::new(),
            function_name: vs_name.to_string(),
            stage: ShaderStage::Vertex,
            reflection: ShaderReflection {
                stage: ShaderStage::Vertex,
                function_name: vs_name.to_string(),
                resources: Vec::new(),
                needs_function_constants: false,
                function_constants: Vec::new(),
                info: StageInfo::Vertex {
                    instance_id_index: -1,
                    vertex_id_index: -1,
                    vertex_output_size_in_bytes: 16,
                    needs_draw_params: false,
                    inputs: Vec::new(),
                },
                json: String::new(),
            },
            key: vs_key,
        });
        let dummy_ps = Arc::new(CompiledShader {
            producer: dxil_metal::ShaderProducer::Msc,
            metallib: Vec::new(),
            function_name: fs_name.to_string(),
            stage: ShaderStage::Fragment,
            reflection: ShaderReflection {
                stage: ShaderStage::Fragment,
                function_name: fs_name.to_string(),
                resources: Vec::new(),
                needs_function_constants: false,
                function_constants: Vec::new(),
                info: StageInfo::Fragment {
                    num_render_targets: 1,
                    rt_index_int: 0,
                    discards: false,
                },
                json: String::new(),
            },
            key: ps_key,
        });
        let uid = super::next_pso_uid();
        let contrib_key = ContributorKey {
            shader_key: (vs_key as u64) ^ (ps_key as u64).rotate_left(1),
            tag: None,
            pso_kind: "graphics",
            pso_uid: uid,
            portable_recipe_key: None,
            base_device_key: None,
            device_key: None,
            stages: PipelineStageKeys { vs: Some(vs_key), ps: Some(ps_key), ..Default::default() },
            variant: PipelineVariantInputs::default(),
        };
        let contrib_id = passtiming::intern_contributor(contrib_key);
        let ds = depth_stencil_state(&DepthStencilState::default())?;
        Ok(GraphicsPipeline {
            uid,
            contrib_id: AtomicU32::new(contrib_id),
            icb_contrib_id: AtomicU32::new(contrib_id),
            pso,
            rs,
            raster: RasterState {
                cull: MTLCullMode::None,
                ..RasterState::default()
            },
            blend: crate::state::blend_state(&BlendDesc::default()),
            depth_stencil: ds,
            depth_bounds: false,
            needs_draw_params: false,
            topology_type: 3,
            strip_cut: 0,
            rtv_formats: vec![rtv_format_dxgi],
            dsv_format: 0,
            sample_count: sample_count.max(1),
            vertex_slots: 0,
            pre_raster_reads: 0,
            vs_reads_cbv_or_ia: false,
            writes_uav: false,
            sm66_pre_raster_reads: 0,
            sm66_vs_reads_cbv_or_ia: false,
            sm66_writes_uav: false,
            sm66_narrowed: false,
            vs_writes_uav: false,
            ps_writes_uav: false,
            ps_read_classes: 0,
            ps_srv_uav_classes: 0,
            uses_uav: false,
            ps_uses_rov: false,
            vs_access: ComputeAccess::opaque(),
            ps_access: Some(ComputeAccess::opaque()),
            vs_plans: super::StageSlotPlans::from_access(&ComputeAccess::opaque()),
            ps_plans: Some(super::StageSlotPlans::from_access(&ComputeAccess::opaque())),
            vs_hk_profile: HandleKindProfile::OPAQUE,
            ps_hk_profile: Some(HandleKindProfile::OPAQUE),
            vs: dummy_vs,
            ps: Some(dummy_ps),
            gs_emu: None,
            tess_emu: None,
            icb_desc: None,
            icb_pso: OnceLock::new(),
            tbuf_spec: None,
        })
    }

    /// Test-only helper: build a real Metal 4 `GraphicsPipeline` from pre-compiled
    /// `CompiledShader`s (e.g. rewritten by `dxil_metal::air_tbuf`) with full function-constant
    /// specialization, lazy ICB support, and lazy re-specialization support.
    #[cfg(test)]
    pub(crate) fn new_test_from_shaders(
        rs: Arc<RootSignature>,
        vs: Arc<CompiledShader>,
        ps: Arc<CompiledShader>,
        rtv_format_dxgi: u32,
        lazy_icb: bool,
        label: &str,
    ) -> Result<Self, String> {
        let vlib = library(&vs)?;
        let plib = library(&ps)?;
        let (vs_r, vs_w) = dxil_metal::air_tbuf::shader_tbuf_fc_flags(&vs.reflection);
        let (ps_r, ps_w) = dxil_metal::air_tbuf::shader_tbuf_fc_flags(&ps.reflection);
        let has_tbuf_r = vs_r || ps_r;
        let has_tbuf_w = vs_w || ps_w;
        let (read_vol, write_vol, init_r, init_w) =
            initial_tbuf_spec_masks(&rs, has_tbuf_r, has_tbuf_w);
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
            &vlib,
            &vs,
            (init_r, init_w),
        )));
        desc.setFragmentFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
            &plib,
            &ps,
            (init_r, init_w),
        )));
        unsafe { desc.setRasterSampleCount(1) };
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
        let mtl_fmt = crate::format::info(rtv_format_dxgi).mtl;
        let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        ca.setPixelFormat(mtl_fmt);
        desc.setSupportIndirectCommandBuffers(if lazy_icb {
            MTL4IndirectCommandBufferSupportState::Disabled
        } else {
            MTL4IndirectCommandBufferSupportState::Enabled
        });
        if !label.is_empty() {
            desc.setLabel(Some(&NSString::from_str(label)));
        }
        let mut kh = dxil_metal::hash::KeyHasher::new("d3d12-metal test gfx tbuf pso v1");
        kh.u128(vs.key).u128(ps.key).u32(rtv_format_dxgi).bytes(label.as_bytes());
        let base_key = kh.finish();
        let primary_base_key = if lazy_icb {
            base_key ^ 0x4c41_5a59_5f49_4342_5f44_4953_0000_0001_u128
        } else {
            base_key
        };
        let primary_key =
            mix_tbuf_cache_key(primary_base_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
        let build_tok = lifecycle::begin_build();
        let (pso, build_meta) = pso_cache()?
            .render_pipeline_with_meta(Some(primary_key), &desc)
            .map_err(|e| format!("render pipeline ({label}): {e}"))?;
        let uid = super::next_pso_uid();
        let contrib_key = ContributorKey {
            shader_key: (vs.key as u64) ^ (ps.key as u64).rotate_left(1),
            tag: None,
            pso_kind: "graphics",
            pso_uid: uid,
            portable_recipe_key: None,
            base_device_key: Some(primary_base_key),
            device_key: Some(primary_key),
            stages: PipelineStageKeys { vs: Some(vs.key), ps: Some(ps.key), ..Default::default() },
            variant: PipelineVariantInputs {
                tbuf_has_read: has_tbuf_r,
                tbuf_has_write: has_tbuf_w,
                tbuf_read_volatile: read_vol,
                tbuf_write_volatile: write_vol,
                tbuf_read_mask: init_r,
                tbuf_write_mask: init_w,
                tbuf_spec_gen: 0,
                icb_enabled: !lazy_icb,
                lazy_icb,
                ..Default::default()
            },
        };
        let contrib_id = intern_pipeline_contributor(&contrib_key);
        let init_icb_cid = if !lazy_icb { contrib_id } else { 0 };
        lifecycle::finish_build(
            build_tok,
            uid,
            contrib_id,
            contrib_key.clone(),
            PipelineBuildReason::Create,
            build_meta,
        );
        let (icb_desc, tbuf_spec) =
            if needs_tbuf_spec_tracker(has_tbuf_r, has_tbuf_w, read_vol, write_vol) {
                (
                    None,
                    Some(Arc::new(GraphicsTbufSpec {
                        has_read: has_tbuf_r,
                        has_write: has_tbuf_w,
                        read_volatile: read_vol,
                        write_volatile: write_vol,
                        vs_has_fc: vs_r || vs_w,
                        ps_has_fc: ps_r || ps_w,
                        lazy_icb,
                        base_primary_key: primary_base_key,
                        base_icb_key: base_key,
                        base_contrib: contrib_key,
                        spec_read: AtomicU64::new(init_r),
                        spec_write: AtomicU64::new(init_w),
                        spec_gen: AtomicU64::new(0),
                        icb_spec_read: AtomicU64::new(if lazy_icb {
                            if has_tbuf_r && read_vol { u64::MAX } else { 0 }
                        } else {
                            init_r
                        }),
                        icb_spec_write: AtomicU64::new(if lazy_icb {
                            if has_tbuf_w && write_vol { u64::MAX } else { 0 }
                        } else {
                            init_w
                        }),
                        has_override: AtomicBool::new(false),
                        has_icb_override: AtomicBool::new(false),
                        vlib,
                        plib: Some(plib),
                        compile_mu: Mutex::new(desc),
                        override_pso: RwLock::new(None),
                        override_icb_pso: RwLock::new(None),
                        retired: Mutex::new(Vec::new()),
                    })),
                )
            } else {
                let icb_key =
                    mix_tbuf_cache_key(base_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
                let mut icb_contrib = contrib_key;
                icb_contrib.base_device_key = Some(base_key);
                icb_contrib.device_key = Some(icb_key);
                icb_contrib.variant.icb_enabled = true;
                (lazy_icb.then_some((desc, icb_key, icb_contrib)), None)
            };
        let ds = depth_stencil_state(&DepthStencilState::default())?;
        Ok(GraphicsPipeline {
            uid,
            contrib_id: AtomicU32::new(contrib_id),
            icb_contrib_id: AtomicU32::new(init_icb_cid),
            pso,
            rs,
            raster: RasterState {
                cull: MTLCullMode::None,
                ..RasterState::default()
            },
            blend: crate::state::blend_state(&BlendDesc::default()),
            depth_stencil: ds,
            depth_bounds: false,
            needs_draw_params: false,
            topology_type: 3,
            strip_cut: 0,
            rtv_formats: vec![rtv_format_dxgi],
            dsv_format: 0,
            sample_count: 1,
            vertex_slots: 0,
            pre_raster_reads: 0,
            vs_reads_cbv_or_ia: false,
            writes_uav: false,
            sm66_pre_raster_reads: 0,
            sm66_vs_reads_cbv_or_ia: false,
            sm66_writes_uav: false,
            sm66_narrowed: false,
            vs_writes_uav: false,
            ps_writes_uav: false,
            ps_read_classes: 0,
            ps_srv_uav_classes: 0,
            uses_uav: false,
            ps_uses_rov: super::reflection::cached_metallib_uses_rov_uniform(&ps),
            vs_access: ComputeAccess::opaque(),
            ps_access: Some(ComputeAccess::opaque()),
            vs_plans: super::StageSlotPlans::from_access(&ComputeAccess::opaque()),
            ps_plans: Some(super::StageSlotPlans::from_access(&ComputeAccess::opaque())),
            vs_hk_profile: HandleKindProfile::OPAQUE,
            ps_hk_profile: Some(HandleKindProfile::OPAQUE),
            vs,
            ps: Some(ps),
            gs_emu: None,
            tess_emu: None,
            icb_desc,
            icb_pso: OnceLock::new(),
            tbuf_spec,
        })
    }
}
