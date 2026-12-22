//! One linked graphics description for both archive coverage and live Metal creation.
//! Keep this step independent of library loading and Metal descriptor allocation.

use super::*;
use dxil_metal::{hash::KeyHasher, CompileRequest, CompilerPolicy, VertexAttribute};

/// A resolved Metal fetch. The shader selects an attribute and the IA selects a buffer.
pub(super) struct Fetch {
    attribute: u8,
    format: u32,
    metal_format: MTLVertexFormat,
    slot: u32,
    offset: u32,
    class: u32,
    step: u32,
}

impl Fetch {
    pub(super) fn new(attribute: u8, e: &InputElement) -> Result<Self, String> {
        if e.input_slot >= MAX_VERTEX_SLOTS {
            return Err(format!("input slot {} (max {})", e.input_slot, MAX_VERTEX_SLOTS - 1));
        }
        let metal_format = crate::format_ext::vertex_format(e.format).ok_or_else(|| {
            format!("vertex format {} ({})", e.format, crate::format::info(e.format).name)
        })?;
        let index =
            dxil_metal::runtime::STAGE_IN_ATTRIBUTE_START_INDEX as usize + attribute as usize;
        if index >= MAX_VERTEX_ATTRIBUTES {
            return Err(format!(
                "vertex attribute index {index} (max {})",
                MAX_VERTEX_ATTRIBUTES - 1
            ));
        }
        Ok(Self {
            attribute,
            format: e.format,
            metal_format,
            slot: e.input_slot,
            offset: e.aligned_byte_offset,
            class: e.input_slot_class,
            step: e.instance_data_step_rate,
        })
    }

    fn write_key(&self, key: &mut KeyHasher) {
        // Preserve the v3 MSC byte sequence, including the relative attribute index.
        key.u32(self.attribute as u32)
            .u32(self.format)
            .u32(self.slot)
            .u32(self.offset)
            .u32(self.class)
            .u32(self.step);
    }
}

pub(super) fn install_fetches(desc: &MTL4RenderPipelineDescriptor, fetches: &[Fetch]) -> u32 {
    if fetches.is_empty() {
        return 0;
    }
    let vd = MTLVertexDescriptor::new();
    let mut slots = 0;
    for f in fetches {
        let index =
            dxil_metal::runtime::STAGE_IN_ATTRIBUTE_START_INDEX as usize + f.attribute as usize;
        let buffer = vertex_buffer_index(f.slot);
        let a = unsafe { vd.attributes().objectAtIndexedSubscript(index) };
        a.setFormat(f.metal_format);
        unsafe {
            a.setOffset(f.offset as usize);
            a.setBufferIndex(buffer);
        }
        let l = unsafe { vd.layouts().objectAtIndexedSubscript(buffer) };
        unsafe { l.setStride(usize::MAX) }; // MTLBufferLayoutStrideDynamic
        if f.class == 1 {
            l.setStepFunction(if f.step == 0 {
                MTLVertexStepFunction::Constant
            } else {
                MTLVertexStepFunction::PerInstance
            });
            unsafe { l.setStepRate(f.step as usize) };
        }
        slots |= 1 << f.slot;
    }
    desc.setVertexDescriptor(Some(&vd));
    slots
}

fn reference_fetches(
    d: &GraphicsDesc<'_>,
    inputs: &[VertexAttribute],
) -> Result<Vec<Fetch>, String> {
    let mut layout = d.input_layout.clone();
    dxil_metal::compiler::resolve_append_aligned(
        &mut layout,
        crate::format_ext::vertex_format_size,
    );
    inputs
        .iter()
        .map(|input| {
            // Retain the historical MSC constant-slot fallback for omitted attributes.
            let fallback;
            let e = match layout
                .iter()
                .find(|e| semantic_matches(&input.name, &e.semantic_name, e.semantic_index))
            {
                Some(e) => e,
                None => {
                    fallback = InputElement {
                        semantic_name: input.name.clone(),
                        semantic_index: 0,
                        format: infer_vertex_input_format(d.vs, &input.name),
                        input_slot: MAX_VERTEX_SLOTS - 1,
                        aligned_byte_offset: 0,
                        input_slot_class: 1,
                        instance_data_step_rate: 0,
                    };
                    &fallback
                }
            };
            Fetch::new(input.attribute_index, e)
        })
        .collect()
}

pub(super) fn full_sample_mask(samples: u32) -> u32 {
    if samples >= 32 {
        u32::MAX
    } else {
        (1u32 << samples.max(1)) - 1
    }
}

/// Returns `Some(mask & full)` when `mask` disables at least one active sample.
pub(crate) fn partial_sample_mask(samples: u32, mask: u32) -> Option<u32> {
    let full = full_sample_mask(samples);
    (mask & full != full).then_some(mask & full)
}

pub(crate) fn pixel_options(
    blend: &BlendState,
    formats: &[u32],
    samples: u32,
    mask: u32,
) -> CompileOptions {
    let mut opts = crate::state::pixel_compile_options(blend, formats);
    if let Some(m) = partial_sample_mask(samples, mask) {
        opts.sample_mask = Some(m);
    }
    opts
}

pub(crate) fn graphics_options(
    d: &GraphicsDesc<'_>,
    blend: &BlendState,
) -> (CompileOptions, CompileOptions) {
    let mut vs = CompileOptions::default();
    vs.compatibility_flags |= dxil_metal::compat::VERTEX_POSITION_INF_TO_NAN;
    let mut ps = pixel_options(blend, &d.rtv_formats, d.sample_count, d.sample_mask);
    let routed = native::needs_ordered_route(d);
    vs.native_ordered_routing = routed;
    ps.native_ordered_routing = routed;
    (vs, ps)
}

/// Emulated groups keep the historical request as their mixed lookup anchor.
/// Only the native variant specializes exports. Both requests enter the group key.
pub(super) fn emulated_pixel_options(
    d: &GraphicsDesc<'_>,
    blend: &BlendState,
    native: bool,
) -> CompileOptions {
    let mut opts = pixel_options(blend, &d.rtv_formats, d.sample_count, d.sample_mask);
    if !native {
        opts.native_fragment = None;
    } else if d.ps.is_some_and(native::geometry::reads_array_index) {
        // Both emulated pipelines preserve the raw leading indices for
        // PS while routing the primitive within the active attachments.
        opts.geometry_tessellation_emulation = true;
        opts.metal_function_name =
            Some(dxil_metal::native_dxil::geometry::ROUTED_FRAGMENT_ENTRY.into());
    }
    opts
}

struct LinkedStages {
    vs: Arc<CompiledShader>,
    ps: Option<Arc<CompiledShader>>,
    needs_draw_params: bool,
    fetches: Vec<Fetch>,
    ordered_route: Option<Box<native::OrderedRoute>>,
}

/// Single group request site for live, prewarm and coverage. The compiler owns
/// selection. Never recover from a stage failure by changing producer locally.
fn compile_pair(
    recipe_key: u128,
    rs: &RootSignature,
    d: &GraphicsDesc<'_>,
    blend: &BlendState,
    vs_opts: &CompileOptions,
    ps_opts: &CompileOptions,
) -> Result<LinkedStages, String> {
    let pipeline = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
    let vs = CompileRequest::new(d.vs, Some(rs), vs_opts).stage(ShaderStage::Vertex);
    let ps = d.ps.map(|b| CompileRequest::new(b, Some(rs), ps_opts).stage(ShaderStage::Fragment));
    // Retain the checked signatures and resolved layout through the group decision.
    // This also runs on a native cache hit. Direct heaps can require inspecting
    // original DXIL constants, but no compilation or converter is needed.
    let mut contract = None;
    let (vs, ps) = pipeline
        .compile_graphics(recipe_key, &vs, ps.as_ref(), || {
            let checked = native::inspect(d, blend)?;
            checked.check_device()?;
            contract = Some(checked);
            Ok(())
        })
        .map_err(|e| format!("graphics recipe {recipe_key:032x}: {e}"))?;
    let StageInfo::Vertex { needs_draw_params, inputs, .. } = &vs.reflection.info else {
        return Err(format!("vertex shader without vertex reflection: {:?}", vs.reflection.info));
    };
    // Check the complete group before eliding any stage or looking up a Metal pipeline.
    let (fetches, ordered_route) = if vs.producer.is_native() {
        let contract = contract.ok_or("native graphics group skipped layout validation")?;
        native::validate(d, contract, &vs, ps.as_deref())
            .map_err(|e| format!("native graphics link {recipe_key:032x}: {e}"))?
    } else {
        if !CompilerPolicy::Msc.accepts(vs.producer)
            || ps.as_ref().is_some_and(|p| !CompilerPolicy::Msc.accepts(p.producer))
        {
            return Err(format!(
                "incompatible graphics producers: vertex {}, fragment {}",
                vs.producer.as_str(),
                ps.as_ref().map_or("absent", |p| p.producer.as_str())
            ));
        }
        (reference_fetches(d, inputs)?, None)
    };
    Ok(LinkedStages { needs_draw_params: *needs_draw_params, vs, ps, fetches, ordered_route })
}

pub(super) struct PreparedGraphics {
    pub recipe_key: u128,
    pub vs: Arc<CompiledShader>,
    pub ps: Option<Arc<CompiledShader>>,
    pub needs_draw_params: bool,
    pub fetches: Vec<Fetch>,
    pub ordered_route: Option<Box<native::OrderedRoute>>,
    pub blend: BlendState,
    pub mtl_rtvs: [MTLPixelFormat; MAX_RENDER_TARGETS],
    pub elided_null_ps: bool,
    pub disable_elided_blend: bool,
    pub vs_has_fc: bool,
    pub ps_has_fc: bool,
    pub has_tbuf_r: bool,
    pub has_tbuf_w: bool,
    pub read_vol: bool,
    pub write_vol: bool,
    pub init_r: u64,
    pub init_w: u64,
    pub base_key: u128,
    pub primary_base_key: u128,
    pub primary_key: u128,
    pub icb_key: u128,
}

impl PreparedGraphics {
    pub(super) fn new(
        rs: &RootSignature,
        d: &GraphicsDesc<'_>,
        lazy_icb: bool,
        immut_opt: bool,
        pso_opt_v2: bool,
    ) -> Result<Self, String> {
        let (blend, mtl_rtvs, rtv_count) =
            resolve_render_targets_and_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
        let (vs_opts, ps_opts) = graphics_options(d, &blend);
        // A lazy with_icb=true record requests another Metal variant of this
        // same linked pair. Its producer selection belongs to the primary recipe.
        let recipe_key = crate::metal::pso_manifest::graphics_recipe_key(
            rs, d, lazy_icb, !lazy_icb, immut_opt, pso_opt_v2,
        );
        let LinkedStages { vs, mut ps, needs_draw_params, fetches, ordered_route } =
            compile_pair(recipe_key, rs, d, &blend, &vs_opts, &ps_opts)?;
        let elided_null_ps = d.ps.zip(ps.as_deref()).is_some_and(|(b, p)| {
            can_elide_null_fragment(
                b,
                p,
                rs,
                &blend,
                &mtl_rtvs,
                rtv_count,
                ps_opts.sample_mask.is_some(),
            )
        });
        if elided_null_ps {
            ps = None;
        }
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
        let (has_tbuf_r, has_tbuf_w) = (vs_r || ps_r, vs_w || ps_w);
        let (read_vol, write_vol, init_r, init_w) =
            initial_tbuf_spec_masks(rs, has_tbuf_r, has_tbuf_w);

        let mut key = if vs.producer.is_native() {
            let mut k = KeyHasher::new("d3d12-metal native graphics ABI v1");
            for stage in std::iter::once(vs.as_ref()).chain(ps.as_deref()) {
                k.u32(stage.producer as u32).bytes(stage.function_name.as_bytes());
            }
            k
        } else {
            KeyHasher::new("d3d12-metal graphics pso v3")
        };
        key.u128(vs.key).u128(ps.as_ref().map_or(0, |p| p.key));
        if ps.is_none() {
            if let Some(mask) = partial_sample_mask(d.sample_count, d.sample_mask) {
                key.u32(0x534d_534b).u32(mask);
            }
        }
        for fetch in &fetches {
            fetch.write_key(&mut key);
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
        let specialize = |k| mix_tbuf_cache_key(k, has_tbuf_r, has_tbuf_w, init_r, init_w);
        Ok(Self {
            recipe_key,
            needs_draw_params,
            vs,
            ps,
            fetches,
            ordered_route,
            blend,
            mtl_rtvs,
            elided_null_ps,
            disable_elided_blend,
            vs_has_fc: vs_r || vs_w,
            ps_has_fc: ps_r || ps_w,
            has_tbuf_r,
            has_tbuf_w,
            read_vol,
            write_vol,
            init_r,
            init_w,
            base_key,
            primary_base_key,
            primary_key: specialize(primary_base_key),
            icb_key: specialize(base_key),
        })
    }
}
