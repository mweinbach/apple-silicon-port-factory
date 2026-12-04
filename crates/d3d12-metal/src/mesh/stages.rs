//! One group decision for live creation, portable prewarm and archive lookup.
use super::MeshDesc;
use crate::{
    metal::{pipeline, pso_manifest},
    state::BlendState,
};
use dxil_metal::{
    root_signature::RootSignature, CompileOptions, CompileRequest, CompilerPolicy, MeshStages,
    ShaderPipeline, ShaderStage,
};

pub(super) fn compile(
    rs: &RootSignature,
    d: &MeshDesc<'_>,
    blend: &BlendState,
    immut_opt: bool,
    pso_opt_v2: bool,
) -> Result<MeshStages, String> {
    let shaders = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
    // Only mixed selection needs a recipe salt. ICB and direct descriptors use
    // the same stage group, including when the manifest requested both.
    let recipe = if shaders.policy() == CompilerPolicy::PreferNative {
        pso_manifest::mesh_recipe_key(rs, d, false, immut_opt, pso_opt_v2)
    } else {
        0
    };
    let opts = CompileOptions::default();
    let ps_opts = pipeline::pixel_options(blend, &d.rtv_formats, d.sample_count, d.sample_mask);
    let a = d
        .amplification
        .map(|b| CompileRequest::new(b, Some(rs), &opts).stage(ShaderStage::Amplification));
    let m = CompileRequest::new(d.mesh, Some(rs), &opts).stage(ShaderStage::Mesh);
    let p = d
        .pixel
        .map(|b| CompileRequest::new(b, Some(rs), &ps_opts).stage(ShaderStage::Fragment));
    let mut fragment = None;
    let stages = shaders
        .compile_mesh(recipe, a.as_ref(), &m, p.as_ref(), || {
            fragment = Some(pipeline::preflight_native_fragment(
                d.pixel,
                &d.blend,
                &d.rtv_formats,
                d.dsv_format,
                d.sample_count,
                d.sample_mask,
            )?);
            Ok(())
        })
        .map_err(|e| format!("mesh shader group: {e}"))?;
    if stages.mesh.producer.is_native() {
        fragment
            .ok_or("native mesh group skipped fragment validation")?
            .validate(stages.pixel.as_deref())?;
        // Encoder-only state is absent from a portable recipe. Reject it after
        // selection so live and prewarm cannot choose different producers.
        if d.raster.unsupported_conservative
            || d.raster.non_aliased_lines
            || d.raster.forced_sample_count != 0
        {
            return Err(
                "unsupported native mesh conservative, wide/AA line or forced-sample rasterization"
                    .into(),
            );
        }
        if d.depth_stencil.depth_bounds {
            return Err("unsupported native mesh depth bounds".into());
        }
    }
    Ok(stages)
}
