//! Native mobile exports use unsalted stage requests. Mixed producer
//! selection, linked emulation and device pipeline creation stay out of this path.
use super::{blend_from_portable, GraphicsDesc, PsoRecipe};
use crate::metal::pipeline;
use dxil_metal::{
    manifest::{Manifest, ManifestKind},
    precompiled::{Bundle, RECIPES},
    pso_manifest::PortablePsoManifest,
    CompileOptions, CompileRequest, GpuFamily, RootSignature, RootSignatureDesc, ShaderStage,
};
use std::collections::HashSet;

pub fn visit_mobile_stages(
    recipes: &PortablePsoManifest,
    recipe: &PsoRecipe,
    family: GpuFamily,
    mut visit: impl FnMut(&CompileRequest<'_>) -> Result<(), String>,
) -> Result<(), String> {
    let read = |hash| recipes.read_blob(hash);
    if let PsoRecipe::Raytracing { state } = recipe {
        let desc = crate::rt::recipe::restore(state, read)?;
        let _ = crate::rt::native::pipeline(&desc).map_err(|e| e.to_string())?;
        return Ok(());
    }
    let desc =
        RootSignatureDesc::from_blob(&read(recipe.root_sig_hash())?).map_err(|e| e.to_string())?;
    let rs = RootSignature::new_deferred(desc);
    let mut record = |bytes: &[u8], stage, mut opts: CompileOptions| {
        opts.min_gpu_family = family;
        visit(&CompileRequest::new(bytes, Some(&rs), &opts).stage(stage))
    };
    match recipe {
        PsoRecipe::Compute { cs_hash, .. } => record(
            &read(*cs_hash)?,
            ShaderStage::Compute,
            CompileOptions::default(),
        ),
        PsoRecipe::Graphics {
            vs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            ..
        } => {
            let vs = read(*vs_hash)?;
            let ps = ps_hash.map(read).transpose()?;
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster: Default::default(),
                depth_stencil: Default::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            pipeline::preflight_native_graphics(&gd).map_err(|e| e.to_string())?;
            let (v, p) = pipeline::portable_graphics_options(&gd)?;
            record(&vs, ShaderStage::Vertex, v)?;
            if let Some(ps) = ps {
                record(&ps, ShaderStage::Fragment, p)?;
            }
            Ok(())
        }
        PsoRecipe::Mesh {
            as_hash,
            ms_hash,
            ps_hash,
            blend,
            sample_mask,
            rtv_formats,
            dsv_format,
            sample_count,
            ..
        } => {
            let a = as_hash.map(read).transpose()?;
            let mesh = read(*ms_hash)?;
            let ps = ps_hash.map(read).transpose()?;
            dxil_metal::native_dxil::check_mesh_link(a.as_deref(), &mesh, ps.as_deref())
                .map_err(|e| e.to_string())?;
            let blend = blend_from_portable(*blend);
            pipeline::preflight_native_fragment(
                ps.as_deref(),
                &blend,
                rtv_formats,
                *dsv_format,
                *sample_count,
                *sample_mask,
            )
            .map_err(|e| e.to_string())?;
            if let Some(a) = a {
                record(&a, ShaderStage::Amplification, CompileOptions::default())?;
            }
            record(&mesh, ShaderStage::Mesh, pipeline::portable_mesh_options())?;
            if let Some(ps) = ps {
                record(
                    &ps,
                    ShaderStage::Fragment,
                    pipeline::portable_pixel_options(
                        &blend,
                        rtv_formats,
                        *sample_count,
                        *sample_mask,
                    )?,
                )?;
            }
            Ok(())
        }
        PsoRecipe::Geometry {
            vs_hash,
            gs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            ..
        } => {
            let vs = read(*vs_hash)?;
            let gs = read(*gs_hash)?;
            let ps = ps_hash.map(read).transpose()?;
            let blend_desc = blend_from_portable(*blend);
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_desc,
                sample_mask: *sample_mask,
                raster: Default::default(),
                depth_stencil: Default::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            pipeline::preflight_native_geometry(&gd, &gs).map_err(|e| e.to_string())?;
            let blend_state = pipeline::portable_blend_state(&blend_desc, rtv_formats, *sample_count)?;
            let reqs = pipeline::GeometryRequests::new(&gd, &gs, &rs, &blend_state, true);
            for (req, stage) in [
                (reqs.vertex(), ShaderStage::Vertex),
                (reqs.geometry(), ShaderStage::Geometry),
            ] {
                record(req.dxil, stage, req.options.clone())?;
            }
            if let Some(req) = reqs.fragment() {
                record(req.dxil, ShaderStage::Fragment, req.options.clone())?;
            }
            Ok(())
        }
        PsoRecipe::Tessellation {
            vs_hash,
            hs_hash,
            ds_hash,
            gs_hash,
            ps_hash,
            blend,
            sample_mask,
            input_layout,
            strip_cut,
            topology_type,
            rtv_formats,
            dsv_format,
            sample_count,
            ..
        } => {
            let vs = read(*vs_hash)?;
            let hs = read(*hs_hash)?;
            let ds = read(*ds_hash)?;
            let gs = gs_hash.map(read).transpose()?;
            let ps = ps_hash.map(read).transpose()?;
            let blend_desc = blend_from_portable(*blend);
            let gd = GraphicsDesc {
                vs: &vs,
                ps: ps.as_deref(),
                blend: blend_desc,
                sample_mask: *sample_mask,
                raster: Default::default(),
                depth_stencil: Default::default(),
                input_layout: input_layout.clone(),
                strip_cut: *strip_cut,
                topology_type: *topology_type,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            pipeline::preflight_native_tessellation(&gd, &hs, &ds, gs.as_deref())
                .map_err(|e| e.to_string())?;
            let blend_state = pipeline::portable_blend_state(&blend_desc, rtv_formats, *sample_count)?;
            let reqs = pipeline::TessellationRequests::new(
                &gd,
                &hs,
                &ds,
                gs.as_deref(),
                &rs,
                &blend_state,
                true,
            );
            for (req, stage) in [
                (reqs.vertex(), ShaderStage::Vertex),
                (reqs.hull(), ShaderStage::Hull),
                (reqs.domain(), ShaderStage::Domain),
            ] {
                record(req.dxil, stage, req.options.clone())?;
            }
            if let Some(req) = reqs.geometry() {
                record(req.dxil, ShaderStage::Geometry, req.options.clone())?;
            }
            if let Some(req) = reqs.fragment() {
                record(req.dxil, ShaderStage::Fragment, req.options.clone())?;
            }
            Ok(())
        }
        _ => Err("unsupported Direct3D mobile pipeline".into()),
    }
}

/// Call after inventory verification has matched every retained request to
/// its exact library, target and producer. Re-derive the edges from the PSOs.
pub fn verify_mobile_stages(bundle: &Bundle) -> Result<(), String> {
    if bundle.recipes == 0 {
        return Ok(());
    }
    let recipes = PortablePsoManifest::load(bundle.root.join(RECIPES))?;
    let mut keys = HashSet::new();
    if let Some(dir) = bundle.standalone_manifest() {
        for entry in Manifest::load_strict(dir)
            .map_err(|e| e.to_string())?
            .entries
        {
            if entry.kind == ManifestKind::Direct3D {
                keys.insert(entry.key);
            }
        }
    }
    for e in &recipes.entries {
        if dxil_metal::precompiled::uses_dxbc_inputs(&e.recipe)
            && !matches!(e.recipe, PsoRecipe::Raytracing { .. })
        {
            let family = GpuFamily::apple_target(bundle.gpu_family).ok_or("missing GPU family")?;
            visit_mobile_stages(&recipes, &e.recipe, family, |req| {
                let key = req.cache_key("");
                if !keys.contains(&key) {
                    return Err(format!(
                        "recipe {:032x} missing {:?} request {key:032x}",
                        e.key, req.expected_stage
                    ));
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}
