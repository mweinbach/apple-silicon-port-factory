//! Optional, read-only corpus check. Exercise actual shader bytes, deferred
//! root layouts, IA descriptors and attachment formats. Blend, depth tests,
//! resource contents and command streams are outside this link test.
use super::*;
use dxil_metal::{
    native_dxbc::Translation,
    pso_manifest::{PortablePsoManifest, PsoRecipe},
};
use std::collections::{HashMap, HashSet};

// Keep a small, explicit test-only mapping. The renderer owns full DXGI
// conversion and cannot be a dev dependency of its compiler.
fn vertex_format(f: u32) -> (MTLVertexFormat, u32) {
    match f {
        2 => (MTLVertexFormat::Float4, 16),
        6 => (MTLVertexFormat::Float3, 12),
        16 => (MTLVertexFormat::Float2, 8),
        41 => (MTLVertexFormat::Float, 4),
        _ => panic!("capture harness lacks DXGI vertex format {f}"),
    }
}
fn target_format(f: u32) -> MTLPixelFormat {
    match f {
        0 => MTLPixelFormat::Invalid,
        2 => MTLPixelFormat::RGBA32Float,
        10 => MTLPixelFormat::RGBA16Float,
        28 => MTLPixelFormat::RGBA8Unorm,
        29 => MTLPixelFormat::RGBA8Unorm_sRGB,
        34 => MTLPixelFormat::RG16Float,
        41 => MTLPixelFormat::R32Float,
        54 => MTLPixelFormat::R16Float,
        56 => MTLPixelFormat::R16Unorm,
        61 => MTLPixelFormat::R8Unorm,
        87 => MTLPixelFormat::BGRA8Unorm,
        _ => panic!("capture harness lacks DXGI target format {f}"),
    }
}

fn link(g: &Gpu, vs: &(Translation, Function), ps: Option<&(Translation, Function)>, recipe: &PsoRecipe) {
    let PsoRecipe::Graphics { input_layout, rtv_formats, sample_count, .. } = recipe else { unreachable!() };
    let d = MTL4RenderPipelineDescriptor::new();
    d.setVertexFunctionDescriptor(Some(&vs.1));
    if let Some(ps) = ps {
        validate_pair(&vs.0, &ps.0).unwrap();
        d.setFragmentFunctionDescriptor(Some(&ps.1));
    }
    let StageInfo::Vertex { inputs, .. } = &vs.0.reflection.info else { unreachable!() };
    let vd = MTLVertexDescriptor::new();
    let mut layout = input_layout.clone();
    resolve_append_aligned(&mut layout, |f| vertex_format(f).1);
    for attr in inputs {
        let e = layout
            .iter()
            .find(|e| format!("{}{}", e.semantic_name, e.semantic_index).eq_ignore_ascii_case(&attr.name))
            .unwrap_or_else(|| panic!("missing IA element {}", attr.name));
        assert!(e.input_slot < 24);
        let slot = 6 + e.input_slot as usize;
        let a = unsafe { vd.attributes().objectAtIndexedSubscript(11 + attr.attribute_index as usize) };
        a.setFormat(vertex_format(e.format).0);
        unsafe {
            a.setOffset(e.aligned_byte_offset as usize);
            a.setBufferIndex(slot);
        }
        let l = unsafe { vd.layouts().objectAtIndexedSubscript(slot) };
        unsafe {
            l.setStride(usize::MAX);
        }
        if e.input_slot_class == 1 {
            l.setStepFunction(if e.instance_data_step_rate == 0 {
                MTLVertexStepFunction::Constant
            } else {
                MTLVertexStepFunction::PerInstance
            });
            unsafe {
                l.setStepRate(e.instance_data_step_rate as usize);
            }
        }
    }
    d.setVertexDescriptor(Some(&vd));
    for (i, &format) in rtv_formats.iter().enumerate() {
        unsafe { d.colorAttachments().objectAtIndexedSubscript(i) }.setPixelFormat(target_format(format));
    }
    unsafe {
        d.setRasterSampleCount((*sample_count).max(1) as usize);
    }
    g.compiler.newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(&d, None).expect("native capture link");
}

#[test]
#[ignore = "set PORT_DXBC_PSO_MANIFEST to one or more local manifest directories (path list)"]
fn captured_shader_pipelines() {
    let dirs = std::env::var_os("PORT_DXBC_PSO_MANIFEST").expect("manifest directory");
    let g = Gpu::new().expect("Metal device");
    let mut seen = HashSet::new();
    let mut translated = HashMap::new();
    let (mut declined, mut compute, mut linked, mut skipped) = (0, 0, 0, 0);
    let mut unique = HashSet::new();
    let mut totals = native_dxbc::Optimizations::default();
    for dir in std::env::split_paths(&dirs) {
        let manifest = PortablePsoManifest::load(dir).unwrap();
        assert!(manifest.clean_tail, "incomplete capture");
        for e in &manifest.entries {
            let rs_hash = e.recipe.root_sig_hash();
            e.recipe.visit_blob_hashes(|h| {
                if h == rs_hash || !seen.insert((rs_hash, h)) {
                    return;
                }
                let bytes = manifest.read_blob(h).unwrap();
                if !dxbc::Container::parse(&bytes).unwrap().is_sm4_bytecode() {
                    return;
                }
                unique.insert(h);
                let root = manifest.read_blob(rs_hash).unwrap();
                let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&root).unwrap());
                let t = match run(&bytes, Some(&rs)) {
                    Ok(t) => t,
                    Err(e) if e.is_unsupported() => {
                        declined += 1;
                        eprintln!("{h:032x} {e}");
                        return;
                    }
                    Err(e) => panic!("{h:032x} {e}"),
                };
                totals.folded_instructions += t.optimizations.folded_instructions;
                totals.removed_instructions += t.optimizations.removed_instructions;
                totals.reused_constant_loads += t.optimizations.reused_constant_loads;
                totals.proven_gather_offsets += t.optimizations.proven_gather_offsets;
                let f = g.native(&t);
                if t.reflection.stage == ShaderStage::Compute {
                    g.compute_pso(&f);
                    compute += 1;
                }
                translated.insert((rs_hash, h), (t, f));
            });
            if let PsoRecipe::Graphics { vs_hash, ps_hash, .. } = &e.recipe {
                let Some(vs) = translated.get(&(rs_hash, *vs_hash)) else { continue };
                let ps = ps_hash.and_then(|h| translated.get(&(rs_hash, h)));
                if ps.is_none() && ps_hash.is_some() {
                    skipped += 1;
                    continue;
                }
                link(&g, vs, ps, &e.recipe);
                linked += 1;
            }
        }
    }
    assert!(!translated.is_empty(), "no supported legacy shaders");
    eprintln!("{totals:?}");
    eprintln!("{} unique legacy bytecodes, {} translated shader/root pairs, {declined} unsupported pairs, {compute} compute PSOs, {linked} graphics recipe links, {skipped} translated vertex recipes missing a native pixel stage",unique.len(),translated.len());
}
