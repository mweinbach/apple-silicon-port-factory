//! Optional integration survey of original DXIL stages with their recorded
//! root, input layout, attachments, blend state and pipeline options. Keep
//! source manifests read-only. The renderer may reject a pair of valid stages.
#![cfg(target_os = "macos")]

use d3d12_metal::{
    metal::{
        pipeline::{preflight_native_graphics, GraphicsDesc, NativeGraphicsError},
        pso_manifest::prewarm_into_cache,
    },
    state::{BlendDesc, RenderTargetBlendDesc},
};
use dxil_metal::{
    dxbc::Container,
    native_dxil,
    pso_cache::{PipelineCache, PipelineCacheConfig},
    pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, PortablePsoManifest, PsoRecipe,
        RECORDS_FILE,
    },
    BackendKind, CompileOptions, CompileRequest, CompilerPolicy, RootSignature, RootSignatureDesc,
    ShaderPipeline, ShaderStage,
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

struct Warnings;

impl log::Log for Warnings {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, r: &log::Record<'_>) {
        eprintln!("{}", r.args());
    }
    fn flush(&self) {}
}

fn select(subset: &Path) {
    let m = PortablePsoManifest::load(
        std::env::var_os("PORT_TEST_GRAPHICS_MANIFEST").expect("manifest directory"),
    )
    .unwrap();
    assert!(m.clean_tail);
    fs::create_dir(subset).unwrap();
    let mut records = Vec::new();
    let mut accepted = BTreeMap::new();
    let mut total = 0;
    let mut translatable = 0;
    let mut unsupported = 0;
    let mut invalid = 0;
    for e in &m.entries {
        let PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash: Some(ps_hash),
            blend,
            sample_mask,
            ref input_layout,
            strip_cut,
            topology_type,
            ref rtv_formats,
            dsv_format,
            sample_count,
            ..
        } = e.recipe
        else {
            continue;
        };
        total += 1;
        // Use the pure translator only to select candidates. Preserve every
        // recipe field and input byte for production prewarm and link checks.
        let mut accepts = |stage, hash| {
            *accepted.entry((stage, rs_hash, hash)).or_insert_with(|| {
                let bytes = m.read_blob(hash).unwrap();
                if Container::parse(&bytes).unwrap().is_sm4_bytecode() {
                    return false;
                }
                let desc = RootSignatureDesc::from_blob(&m.read_blob(rs_hash).unwrap()).unwrap();
                let root = RootSignature::new_deferred(desc);
                let opts = CompileOptions::default();
                match native_dxil::translate(
                    &CompileRequest::new(&bytes, Some(&root), &opts).stage(stage),
                ) {
                    Ok(_) => true,
                    Err(err) if err.is_unsupported() => false,
                    Err(err) => panic!("{hash:032x} {err}"),
                }
            })
        };
        if !accepts(ShaderStage::Vertex, vs_hash) || !accepts(ShaderStage::Fragment, ps_hash) {
            continue;
        }
        translatable += 1;
        // Check the same portable state as prewarm. Report known preflight
        // refusals separately so any subsequent compiler/link error fails.
        let vs = m.read_blob(vs_hash).unwrap();
        let ps = m.read_blob(ps_hash).unwrap();
        let desc = GraphicsDesc {
            vs: &vs,
            ps: Some(&ps),
            blend: BlendDesc {
                AlphaToCoverageEnable: blend.alpha_to_coverage_enable,
                IndependentBlendEnable: blend.independent_blend_enable,
                RenderTarget: blend.render_target.map(|b| RenderTargetBlendDesc {
                    BlendEnable: b.blend_enable,
                    LogicOpEnable: b.logic_op_enable,
                    SrcBlend: b.src_blend,
                    DestBlend: b.dest_blend,
                    BlendOp: b.blend_op,
                    SrcBlendAlpha: b.src_blend_alpha,
                    DestBlendAlpha: b.dest_blend_alpha,
                    BlendOpAlpha: b.blend_op_alpha,
                    LogicOp: b.logic_op,
                    RenderTargetWriteMask: b.render_target_write_mask,
                }),
            },
            sample_mask,
            raster: Default::default(),
            depth_stencil: Default::default(),
            input_layout: input_layout.clone(),
            strip_cut,
            topology_type,
            rtv_formats: rtv_formats.clone(),
            dsv_format,
            sample_count,
        };
        if let Err(err) = preflight_native_graphics(&desc) {
            let count = match err {
                NativeGraphicsError::Unsupported(_) => &mut unsupported,
                NativeGraphicsError::Invalid(_) => &mut invalid,
            };
            *count += 1;
            if *count <= 3 {
                eprintln!("preflight {:032x} {err}", e.key);
            }
            continue;
        }
        for hash in e.recipe.blob_hashes() {
            let dst = blob_path(subset, hash);
            if !dst.exists() {
                fs::create_dir_all(dst.parent().unwrap()).unwrap();
                fs::write(dst, m.read_blob(hash).unwrap()).unwrap();
            }
        }
        records.extend(encode_framed_payload(&encode_recipe(&e.recipe)));
    }
    eprintln!("manifest {:032x}, {total} recorded VS/PS entries, {translatable} translatable, preflight declined {unsupported} unsupported and {invalid} invalid", m.content_digest());
    fs::write(subset.join(RECORDS_FILE), records).unwrap();
    let selected = PortablePsoManifest::load(subset).unwrap();
    assert!(selected.clean_tail);
    assert_eq!(selected.entries.len(), translatable - unsupported - invalid);
}

fn replay(dir: &Path) {
    log::set_logger(&Warnings).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    let p = ShaderPipeline::global().unwrap();
    assert_eq!(p.policy(), CompilerPolicy::Native);
    assert!(!dxil_metal::converter_available() && !dxil_metal::dxilconv::available());
    let subset = dir.join("selected");
    if p.backend() == BackendKind::InProcess {
        select(&subset);
    } else {
        assert_eq!(p.backend(), BackendKind::CacheOnly);
    }
    let d = objc2_metal::MTLCreateSystemDefaultDevice().expect("Metal 4 device");
    let cache = PipelineCache::open(
        &d,
        &PipelineCacheConfig {
            dir: None,
            max_archives: 0,
            flush_on_drop: false,
        },
    )
    .unwrap();
    let expected = PortablePsoManifest::load(&subset).unwrap().entries.len();
    let report = prewarm_into_cache(&cache, &[subset], 1).unwrap();
    eprintln!("{:?} prewarm {report:#?}", p.backend());
    assert_eq!(report.tier1_failed, 0);
    assert_eq!(report.pso_total, expected);
    assert_eq!(report.pso_failed, 0);
    assert_eq!(report.pso_compiled, report.pso_total);
    if p.backend() == BackendKind::CacheOnly {
        eprintln!(
            "shader disk hits {}, compiles {}",
            p.stats().disk_hits,
            p.stats().compiles
        );
        assert_eq!(p.stats().compiles, 0);
        assert!(p.stats().disk_hits > 0);
    } else {
        assert!(p.stats().compiles > 0);
    }
    assert!(
        report.pso_compiled > 0 && report.pso_new_compiles > 0,
        "no new linked pipelines"
    );
}

#[test]
#[ignore = "requires a local portable PSO manifest, Metal 4 hardware and tools"]
fn recorded_dxil_graphics() {
    const CHILD: &str = "PORT_TEST_RECORDED_GRAPHICS_CHILD";
    if let Some(dir) = std::env::var_os(CHILD) {
        return replay(Path::new(&dir));
    }
    let dir = std::env::temp_dir().join(format!("recorded-graphics-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--ignored",
            "--exact",
            "recorded_dxil_graphics",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, &dir)
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env_remove("PORT_SHADER_TARGET") // Use the same deployment minimum as renderer requests.
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", dir.join("pipelines"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_MANIFEST", "0")
        .env("PORT_PSO_MANIFEST", "0")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("AW2_SHADER_FINGERPRINT");
    let result = child.status().and_then(|first| {
        if !first.success() {
            return Ok(first);
        }
        child
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_TARGET", "not-a-build-target")
            .env("PORT_SHADERD", dir.join("no-worker"))
            .env("PATH", dir.join("no-tools"))
            .status()
    });
    fs::remove_dir_all(dir).unwrap();
    assert!(result.unwrap().success());
}
