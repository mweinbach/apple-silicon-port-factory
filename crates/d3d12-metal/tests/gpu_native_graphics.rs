//! Physical Metal 4 tests of original DXIL and SM4/5 programs, their linked
//! pipelines and sealed replay. A separate private cache isolates handwritten
//! Metal controls, including a deliberately unlinked stage interface.
#![cfg(target_os = "macos")]

#[path = "native_graphics/draw.rs"]
mod draw;
#[path = "native_graphics/exports.rs"]
mod exports;
#[path = "native_graphics/layered.rs"]
mod layered;
#[path = "native_graphics/legacy.rs"]
mod legacy;
#[path = "native_graphics/ordered.rs"]
mod ordered;
#[path = "native_graphics/ordered_capture.rs"]
mod ordered_capture;

use draw::*;
use std::{path::Path, process::Command, sync::Arc};

use d3d12_metal::{
    layout::PlacedFootprint,
    metal::{
        cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView},
        indirect::{arg, IndirectLayout},
        pipeline::{GraphicsDesc, GraphicsPipeline},
        pso_manifest::{
            prewarm_into_cache, verify_cache_hits_in_dir, warm_launch_prewarm_needed_in_cache,
            PsoManifest, PsoManifestWriter,
        },
        queue::{ListType, Queue},
        resource::Resource,
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    topology::{d3d, topology_type},
    types::{dim, heap_type, resource_flags, HeapProperties, Rect, ResourceDesc},
};
use dxil_metal::{
    pso_cache::{PipelineCache, PipelineCacheConfig},
    BackendKind, CacheConfig, CompileOptions, CompileRequest, CompiledShader, CompilerPolicy,
    InputElement, ResourceLocation, ResourceType, RootParameter, RootParameterKind, RootSignature,
    RootSignatureDesc, RootSignatureVersion, ShaderCache, ShaderPipeline, ShaderProducer,
    ShaderReflection, ShaderStage, StageInfo, VertexAttribute,
};
use objc2_metal::*;

const N: u32 = 8;
const PITCH: u32 = 256;
const RGBA32_FLOAT: u32 = 2;
const R32_UINT: u32 = 42;
const CONTROL_NS: &str = "pf2-native-0000000000000000000000000000ab10";
const TINT: [f32; 4] = [0.5, 0.25, 1.0, 0.5];

fn signed(bytes: &[u8]) -> Vec<u8> {
    let mut b = bytes.to_vec();
    dxil_metal::dxbc::sign_container(&mut b).unwrap();
    b
}

fn root() -> Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 1, // ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
        parameters: vec![RootParameter {
            visibility: 0,
            kind: RootParameterKind::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
        }],
        static_samplers: vec![],
    })
}

fn desc<'a>(vs: &'a [u8], ps: &'a [u8]) -> GraphicsDesc<'a> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let element = |name: &str, index, format, slot, class, offset| InputElement {
        semantic_name: name.into(),
        semantic_index: index,
        format,
        input_slot: slot,
        aligned_byte_offset: offset,
        input_slot_class: class,
        instance_data_step_rate: class,
    };
    GraphicsDesc {
        vs,
        ps: Some(ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState { cull: MTLCullMode::None, ..Default::default() },
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![
            element("position", 0, 16, 2, 0, 0),
            element("Texcoord", 2, 16, 5, 1, 0),
            element("COLOR", 1, 28, 2, 0, u32::MAX),
        ],
        strip_cut: 0,
        topology_type: topology_type::TRIANGLE,
        rtv_formats: vec![RGBA32_FLOAT],
        dsv_format: 0,
        sample_count: 1,
    }
}

fn seed_control(dir: &Path, vs: &[u8], ps: &[u8], mode: &str) {
    let cache = ShaderCache::new(
        CacheConfig { disk_dir: Some(dir.join("shaders")), memory_limit_bytes: 0 },
        CONTROL_NS,
    );
    let mut source = include_str!("fixtures/linked.metal").to_owned();
    if mode == "bad-link" {
        // Both functions still compile, but the first export no longer feeds the PS.
        source = source.replacen("pf_color_1", "pf_unlinked", 1);
    }
    let lib = dxil_metal::spirv_metal::compile_msl_to_metallib(&source)
        .expect("compile authored Metal control");
    let rs = root();
    let inputs = [("POSITION0", 0), ("COLOR1", 3), ("TEXCOORD2", 19)]
        .into_iter()
        .map(|(name, attribute_index)| VertexAttribute { name: name.into(), attribute_index })
        .collect();
    let vertex = StageInfo::Vertex {
        vertex_id_index: 3,
        instance_id_index: 4,
        vertex_output_size_in_bytes: 36,
        needs_draw_params: false,
        inputs,
    };
    let d = desc(vs, ps);
    let pixel = d3d12_metal::metal::pipeline::portable_pixel_options(
        &d.blend,
        &d.rtv_formats,
        d.sample_count,
        d.sample_mask,
    )
    .unwrap();
    let mut outputs = dxil_metal::FragmentOutputs::default();
    outputs.colors[0] = Some(dxil_metal::FragmentTarget {
        component: dxil_metal::FragmentComponent::Float,
        mask: 15,
        width: 4,
    });
    if mode == "bad-target" {
        // Same key, library, color count and integer mask. Only the slot is stale.
        outputs.colors.swap(0, 1);
    }
    let fragment = StageInfo::LinkedFragment { outputs, discards: false };
    for (bytes, stage, entry, info) in [
        (vs, ShaderStage::Vertex, "linked_vs", vertex),
        (ps, ShaderStage::Fragment, "linked_ps", fragment),
    ] {
        let vertex = CompileOptions::default();
        let opts = if stage == ShaderStage::Fragment { &pixel } else { &vertex };
        let req = CompileRequest::new(bytes, Some(&rs), opts).stage(stage);
        let key = req.cache_key(CONTROL_NS);
        cache
            .get_or_compile(key, || {
                Ok(CompiledShader {
                    // Model the emitter's *output contract* only, never persist in the user's cache.
                    producer: ShaderProducer::NativeDxil,
                    // Both versions read exactly the same inline b0 constants.
                    native_bindings: Some(dxil_metal::translate_native(&req).unwrap().bindings),
                    stage,
                    function_name: entry.into(),
                    key,
                    metallib: lib.clone(),
                    reflection: ShaderReflection {
                        stage,
                        function_name: entry.into(),
                        info,
                        json: String::new(),
                        resources: vec![ResourceLocation {
                            resource_type: ResourceType::Constant,
                            space: 0,
                            slot: 0,
                            top_level_offset: 0,
                            size_bytes: 16,
                            name: "Params".into(),
                        }],
                        needs_function_constants: false,
                        function_constants: vec![],
                    },
                })
            })
            .unwrap();
        assert!(cache.entry_path(key).unwrap().is_file());
    }
}

fn depth_only(dir: &Path, replay: bool, vs: &[u8], ps: &[u8]) {
    let mut d = desc(vs, ps);
    d.ps = None;
    d.dsv_format = 40;
    d.rtv_formats.clear();
    let p =
        GraphicsPipeline::new_with_pso_opts(root(), &d, "depth only", true, true, false).unwrap();
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert!(p.ps.is_none() && p.ps_access.is_none());
    if !replay {
        archive_round_trip(&dir.join("depth-only"), &d);
    }
}

fn archive_round_trip(dir: &Path, d: &GraphicsDesc<'_>) {
    let device = d3d12_metal::metal::device().unwrap();
    let archive = dir.join("cold");
    let cfg =
        PipelineCacheConfig { dir: Some(archive.clone()), max_archives: 16, flush_on_drop: false };
    let manifests = [dir.join("recipes")];
    let rs = root();
    let writer = PsoManifestWriter::open(&manifests[0]).unwrap();
    assert!(writer.record_graphics_with_icb(&rs, d, true, true, true, false, None).unwrap());
    let cold = PipelineCache::open(&device.dev, &cfg).unwrap();
    let rep = prewarm_into_cache(&cold, &manifests, 1).unwrap();
    assert_eq!((rep.pso_compiled, rep.pso_failed, cold.stats().compiles), (1, 0, 2), "{rep:?}");
    drop(cold);
    let verified = verify_cache_hits_in_dir(&archive, &manifests, 1).unwrap();
    assert!(verified.passed(), "{verified:?}");
    assert_eq!((verified.archive_hits, verified.compiles), (2, 0));
    // Change the manifest digest to require key prediction instead of a ledger hit.
    // The primary-only recipe must already be covered by the two indexed variants.
    assert!(writer.record_graphics_with_icb(&rs, d, true, false, true, false, None).unwrap());
    let warm = PipelineCache::open(&device.dev, &cfg).unwrap();
    assert!(!warm_launch_prewarm_needed_in_cache(&warm, &manifests, true, 1));
    assert_eq!(warm.stats().compiles, 0);
    eprintln!(
        "{}: cold primary + ICB compiled, strict archive replay hit both, predicted keys covered",
        verified.device_identity
    );
}

// The compiler and device cache are process globals. Exercise each policy (and a
// separate sealed reader) in a new process with a private directory and namespace.
fn assert_no_converters() {
    // <mach-o/dyld.h>, sampled after all compilation and GPU submissions finish.
    unsafe extern "C" {
        fn _dyld_image_count() -> u32;
        fn _dyld_get_image_name(index: u32) -> *const std::ffi::c_char;
    }
    for i in 0..unsafe { _dyld_image_count() } {
        let ptr = unsafe { _dyld_get_image_name(i) };
        if !ptr.is_null() {
            let name =
                unsafe { std::ffi::CStr::from_ptr(ptr) }.to_string_lossy().to_ascii_lowercase();
            assert!(
                !name.contains("libmetalirconverter") && !name.contains("libdxilconv"),
                "strict or cache-only process loaded {name}"
            );
        }
    }
    eprintln!("dyld has neither converter loaded");
}

fn rejection(d: &GraphicsDesc<'_>, needle: &str) {
    let e = GraphicsPipeline::new_with_pso_opts(root(), d, "reject", true, true, false)
        .err()
        .expect("invalid pipeline succeeded");
    assert!(e.contains(needle), "expected {needle:?}, got {e}");
    eprintln!("expected rejection: {e}");
}

fn invalid_link(vs: &[u8], ps: &[u8]) {
    let mut wrong = ps.to_vec();
    let i = wrong.windows(6).position(|s| s == b"Color\0").unwrap();
    wrong[i..i + 5].copy_from_slice(b"Other");
    let wrong = signed(&wrong);
    let mut d = legacy::desc(vs, &wrong, 4);
    // Even an earlier capability decline must not turn an invalid link into a retry.
    d.sample_mask = 0;
    rejection(&d, "has no vertex output");
}

fn strict_declines(vs: &[u8], ps: &[u8]) {
    let mut d = desc(vs, ps);
    let before = ShaderPipeline::global().unwrap().stats().compiles;
    d.input_layout[1].instance_data_step_rate = 2;
    rejection(&d, "instance step rate");
    d.input_layout[1].instance_data_step_rate = 1;
    d.sample_mask = 0;
    rejection(&d, "partial sample mask");
    d.sample_mask = u32::MAX;
    d.rtv_formats[0] = R32_UINT;
    rejection(&d, "reference integer export");
    d.rtv_formats[0] = RGBA32_FLOAT;
    d.input_layout.remove(0);
    rejection(&d, "missing IA element");
    assert_eq!(ShaderPipeline::global().unwrap().stats().compiles, before);
}

fn reference_integer_export(vs: &[u8], ps: &[u8]) {
    let mut d = desc(vs, ps);
    d.rtv_formats[0] = R32_UINT;
    let p = GraphicsPipeline::new_with_pso_opts(
        root(),
        &d,
        "reference integer export",
        true,
        true,
        false,
    )
    .unwrap();
    assert_eq!(p.vs.producer, ShaderProducer::Msc);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::Msc);
    render(Arc::new(p), Draw::Direct, Vertices::Linked);
}

// Approve just the primary lazy recipe, and one deliberately unsupported
// layout. Explicit approval must never be converted into permission to retry.
fn write_selection(dir: &Path, vs: &[u8], ps: &[u8]) {
    let mut d = desc(vs, ps);
    let writer = PsoManifestWriter::open(dir.join("approved")).unwrap();
    writer.record_graphics(&root(), &d, true, true, false).unwrap();
    d.input_layout[1].instance_data_step_rate = 2;
    writer.record_graphics(&root(), &d, true, true, false).unwrap();
    let recipes = PsoManifest::load(writer.dir()).unwrap();
    assert_eq!(recipes.entries.len(), 2);
    let fingerprint = ShaderPipeline::global().unwrap().converter_fingerprint();
    let mut text = format!("port-shader-selection-v1\ncompiler {fingerprint}\n");
    for e in recipes.entries {
        text.push_str(&format!("native {:032x}\n", e.key));
    }
    std::fs::write(dir.join("selection"), text).unwrap();
}

fn selected(dir: &Path, replay: bool, vs: &[u8], ps: &[u8]) {
    let mut d = desc(vs, ps);
    exercise(&d, ShaderProducer::NativeDxil, Vertices::Linked);
    if !replay {
        let before = ShaderPipeline::global().unwrap().stats().compiles;
        archive_round_trip(dir, &d);
        assert_eq!(ShaderPipeline::global().unwrap().stats().compiles, before);
    }
    // Changing immutable options makes this an unselected recipe for identical stages.
    let p =
        GraphicsPipeline::new_with_pso_opts(root(), &d, "unselected", true, false, false).unwrap();
    assert_eq!(p.vs.producer, ShaderProducer::Msc);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::Msc);
    render(Arc::new(p), Draw::CountedIndexed, Vertices::Linked);
    if !replay {
        d.input_layout[1].instance_data_step_rate = 2;
        rejection(&d, "instance step rate");
    }
}

fn mixed(dir: &Path, replay: bool, vs: &[u8], ps: &[u8]) {
    exercise(&desc(vs, ps), ShaderProducer::NativeDxil, Vertices::Linked);
    exports::run(dir, replay, vs);
    reference_integer_export(vs, ps);
    exports::reference_bits(vs);
    if !replay {
        write_selection(dir, vs, ps);
    }
    let (legacy_vs, legacy_ps) = legacy::pair(5);
    let d = legacy::desc(&legacy_vs, &legacy_ps, 4);
    exercise(&d, ShaderProducer::NativeDxbc, Vertices::Legacy(4));
    if !replay {
        archive_round_trip(&dir.join("native"), &d);
        invalid_link(&legacy_vs, &legacy_ps);
    }
    // This valid layout currently needs reference conversion. Both stages must
    // come from the same group even when the stage bytecode is already cached.
    let mut fallback = desc(vs, ps);
    fallback.input_layout[1].instance_data_step_rate = 2;
    let p = GraphicsPipeline::new_with_pso_opts(root(), &fallback, "fallback", true, true, false)
        .unwrap();
    assert_eq!(p.vs.producer, ShaderProducer::Msc);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::Msc);
    if !replay {
        archive_round_trip(&dir.join("reference"), &fallback);
    }
    if dir.join("dxilconv").exists() {
        // Same SM5 pair and options as the native draw. A different portable
        // state requests the reference ABI, even on a subsequent cache-only run.
        let mut fallback = legacy::desc(&legacy_vs, &legacy_ps, 4);
        fallback.blend.AlphaToCoverageEnable = 1;
        let other = GraphicsPipeline::new_with_pso_opts(
            root(),
            &fallback,
            "whole reference",
            true,
            true,
            false,
        )
        .unwrap();
        assert_eq!(other.vs.producer, ShaderProducer::Msc);
        assert_eq!(other.ps.as_ref().unwrap().producer, ShaderProducer::Msc);
        eprintln!("same SM5 stages resolved as native/native and MSC/MSC by recipe");
    }
}

fn run_child(dir: &Path, mode: &str, replay: bool, vs: &[u8], ps: &[u8]) {
    match mode {
        "ordered-capture" => ordered_capture::run(dir, replay),
        "ordered" | "ordered-instrumented" => {
            ordered::run(dir, replay, mode == "ordered-instrumented")
        }
        "ordered-stale" | "ordered-miss" => ordered::reject(mode == "ordered-stale"),
        "authored" => {
            exercise(&desc(vs, ps), ShaderProducer::NativeDxil, Vertices::Linked);
            archive_round_trip(dir, &desc(vs, ps));
        }
        // Require the missing varying in Metal's link diagnostic. An unrelated
        // failure to build or load the pipeline must fail this test.
        "bad-link" => rejection(&desc(vs, ps), "pf_color_1"),
        "bad-target" => {
            rejection(&desc(vs, ps), "fragment reflection does not match linked outputs")
        }
        "reference" => {
            exports::capture(dir, vs, ps, false);
            reference_integer_export(vs, ps);
            exports::reference_bits(vs);
            exercise(&desc(vs, ps), ShaderProducer::Msc, Vertices::Linked);
            archive_round_trip(dir, &desc(vs, ps));
        }
        "native" => {
            if replay {
                let mut absent = desc(vs, ps);
                absent.blend.RenderTarget[0].RenderTargetWriteMask = 10;
                rejection(&absent, "precompiled shader cache miss");
            } else {
                exports::capture(dir, vs, ps, true);
            }
            exercise(&desc(vs, ps), ShaderProducer::NativeDxil, Vertices::Linked);
            exports::run(dir, replay, vs);
            layered::run(ShaderProducer::NativeDxil);
            multisample(vs);
            depth_only(dir, replay, vs, ps);
            if !replay {
                archive_round_trip(&dir.join("dxil"), &desc(vs, ps));
            }
            for (model, components) in [(4, 2), (5, 3), (5, 4)] {
                eprintln!("original SM{model} with {components}-component IA");
                let (v, p) = legacy::pair(model);
                let d = legacy::desc(&v, &p, components);
                exercise(&d, ShaderProducer::NativeDxbc, Vertices::Legacy(components));
                if !replay && components == 3 {
                    archive_round_trip(dir, &d);
                    invalid_link(&v, &p);
                }
            }
            // SM4 uses a separate register emitter. Prove that an RGB return
            // links against four physical channels and preserves destination A.
            let (v, p) = legacy::pair_with_mask(4, 7);
            let mut d = legacy::desc(&v, &p, 2);
            rejection(&d, "needs lanes");
            d.blend.RenderTarget[0].RenderTargetWriteMask = 7;
            exercise(&d, ShaderProducer::NativeDxbc, Vertices::LegacyRgb);
            strict_declines(vs, ps);
        }
        "mixed" => mixed(dir, replay, vs, ps),
        "selected" => selected(dir, replay, vs, ps),
        _ => unreachable!(),
    }
    let pipeline = ShaderPipeline::global().unwrap();
    if replay {
        let stats = pipeline.stats();
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits >= if mode == "ordered-miss" { 1 } else { 2 });
        if mode.starts_with("ordered") {
            eprintln!(
                "ordered shader disk hits {}, compiles {}",
                stats.disk_hits, stats.compiles
            );
        }
        assert_no_converters();
    } else if matches!(
        mode,
        "native" | "ordered" | "ordered-capture" | "mixed" | "selected"
    ) {
        std::fs::write(dir.join("namespace"), pipeline.converter_fingerprint()).unwrap();
        if matches!(mode, "native" | "ordered" | "ordered-capture") {
            assert_no_converters();
        }
    }
}

fn child(dir: &Path, mode: &str, policy: &str, namespace: Option<&str>) {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "linked_graphics_control", "--nocapture", "--test-threads=1"])
        .env("PF_LINKED_CONTROL_CHILD", dir)
        .env("PF_LINKED_MODE", mode)
        .env("PORT_SHADER_COMPILER", policy)
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", dir.join("pso"))
        .env("PORT_SHADER_MANIFEST", "off")
        .env("PORT_PSO_MANIFEST", "off")
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env_remove("PORT_PSO_MANIFEST_FALLBACK")
        .env_remove("PORT_SHADER_MANIFEST_FALLBACK")
        .env("PORT_EI_ICB", "1")
        .env("PORT_ENC_STATS", "1")
        .env("MTL_DEBUG_LAYER", "1")
        .env_remove("PORT_SHADER_SELECTION")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("AW2_SHADER_FINGERPRINT");
    if mode == "ordered-instrumented" {
        cmd.env("MTL_SHADER_VALIDATION", "1")
            .env("PORT_PSO_CACHE", "off");
    }
    if mode.starts_with("ordered") && namespace.is_some() {
        cmd.env("PORT_SHADERD", dir.join("absent"))
            .env("PATH", dir.join("no-tools"));
    }
    if mode == "selected" && namespace.is_none() {
        cmd.env("PORT_SHADER_SELECTION", dir.with_file_name("mixed").join("selection"));
    }
    if let Some(ns) = namespace {
        cmd.env("PORT_SHADER_BACKEND", "cache-only").env("PORT_SHADER_FINGERPRINT", ns);
    }
    if namespace.is_some() || policy == "native" {
        cmd.env("METAL_IRCONVERTER_DYLIB", dir.join("absent"))
            .env("AW2_DXILCONV", dir.join("absent"));
    }
    eprintln!("running {mode} in isolation, cache-only={}", namespace.is_some());
    assert!(cmd.status().unwrap().success(), "failed {mode} child");
}

#[test]
fn linked_graphics_control() {
    let vs = signed(include_bytes!("fixtures/linked.vs.dxil"));
    let ps = signed(include_bytes!("fixtures/linked.ps.dxil"));
    let replay = BackendKind::from_env() == Some(BackendKind::CacheOnly);
    if let Some(dir) = std::env::var_os("PF_LINKED_CONTROL_CHILD") {
        run_child(Path::new(&dir), &std::env::var("PF_LINKED_MODE").unwrap(), replay, &vs, &ps);
        return;
    }
    if replay
        || d3d12_metal::metal::device().is_none()
        || !dxil_metal::spirv_metal::metal_toolchain_supports_4_0()
    {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "requires Metal 4 device and compiler"
        );
        eprintln!("skipping linked graphics control (need Metal 4 device and compiler)");
        return;
    }
    let tmp = std::env::temp_dir().join(format!(
        "pf-linked-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    for mode in ["authored", "bad-link", "bad-target"] {
        let dir = tmp.join(mode);
        std::fs::create_dir_all(&dir).unwrap();
        seed_control(&dir, &vs, &ps, mode);
        child(&dir, mode, "native", Some(CONTROL_NS));
    }
    let mut cases = vec![("native", "native")];
    if CompilerPolicy::from_env().unwrap() != CompilerPolicy::Native
        && dxil_metal::converter_available()
    {
        let reference = tmp.join("reference");
        std::fs::create_dir_all(&reference).unwrap();
        child(&reference, "reference", "msc", None);
        cases.extend([("mixed", "prefer-native"), ("selected", "prefer-native")]);
    } else {
        eprintln!("skipping MSC and mixed comparison in strict mode or without MSC");
    }
    for (mode, policy) in cases {
        let dir = tmp.join(mode);
        std::fs::create_dir_all(&dir).unwrap();
        if mode == "mixed" && dxil_metal::dxilconv::available() {
            std::fs::write(dir.join("dxilconv"), b"").unwrap();
        }
        child(&dir, mode, policy, None);
        let ns = std::fs::read_to_string(dir.join("namespace")).unwrap();
        child(&dir, mode, policy, Some(&ns));
    }
    std::fs::remove_dir_all(tmp).unwrap();
}
