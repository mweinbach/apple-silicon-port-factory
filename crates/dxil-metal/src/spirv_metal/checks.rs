use super::*;
use crate::{CacheConfig, StageInfo};
use fixtures::*;

mod fixtures;
#[cfg(all(target_os = "macos", feature = "metal"))]
mod gpu;

fn translate_test(
    source: ShaderSource<'_>,
    options: &ShaderOptions,
) -> Result<ShaderTranslation, Error> {
    translate(source, options, MetalTarget::macos(26, 0).msl)
}

fn selected(name: &str) -> ShaderOptions {
    ShaderOptions {
        entry_point: Some(name.into()),
        ..Default::default()
    }
}

#[test]
fn wgsl_specialization_changes_reachable_code_and_layout() {
    let source = ShaderSource::Wgsl(COMPUTE);
    assert_eq!(entry_points(source).unwrap().len(), 2);
    let err = translate_test(source, &ShaderOptions::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("ambiguous") && err.contains("second"), "{err}");
    assert_eq!(
        translate_wgsl_to_msl(COMPUTE, None)
            .unwrap()
            .entry_point_name,
        "main"
    );

    let mut opts = selected("main");
    opts.constants.insert("3".into(), 8.0);
    opts.bindings.slots.insert((2, 7), MetalSlot::Buffer(5));
    let t = translate_test(source, &opts).unwrap();
    assert_eq!(
        t.translation().reflection.threadgroup_size(),
        Some([8, 1, 1])
    );
    assert_eq!(t.optimization().branches_folded, 1);
    assert_eq!(t.optimization().functions_removed, 1);
    assert_eq!(t.optimization().globals_removed, 1);
    assert!(t.optimization().expressions_removed > 0);
    assert_eq!(t.bindings().resources.len(), 2);
    assert_eq!(t.bindings().sizes_buffer, Some(29));
    let output = t
        .bindings()
        .resources
        .iter()
        .find(|r| r.source.space == 2)
        .unwrap();
    assert_eq!(output.slot, MetalSlot::Buffer(5));
    assert_eq!(
        output.runtime_array,
        Some(RuntimeArray {
            size_index: 0,
            offset: 0,
            stride: 4
        })
    );
    assert!(output
        .access
        .contains(ResourceAccess::WRITE | ResourceAccess::QUERY));
    let msl = &t.translation().msl_source;
    assert!(
        msl.contains("[[buffer(5)]]") && msl.contains("[[buffer(29)]]"),
        "{msl}"
    );
    assert!(!msl.contains("from_input") && !msl.contains("second"));
    assert!(t
        .translation()
        .reflection
        .json
        .contains(r#""size_index":0"#));

    opts.optimize = false;
    let reference = translate_test(source, &opts).unwrap();
    assert_ne!(t.request_key(), reference.request_key());
    assert_eq!(reference.optimization(), OptimizationReport::default());
    assert_eq!(reference.bindings().resources.len(), 3);
    assert_eq!(
        reference
            .bindings()
            .resources
            .iter()
            .find(|r| r.source.space == 2)
            .unwrap()
            .runtime_array
            .unwrap()
            .size_index,
        1
    );

    opts.optimize = true;
    opts.constants.insert("extra".into(), 1.0);
    let other = translate_test(source, &opts).unwrap();
    assert_ne!(other.request_key(), t.request_key());
    assert!(other
        .bindings()
        .resources
        .iter()
        .any(|r| r.source.space == 1 && r.access.contains(ResourceAccess::READ)));
    assert!(!other
        .bindings()
        .resources
        .iter()
        .any(|r| r.source.space == 0));

    let mut second = selected("second");
    assert!(translate_test(source, &second)
        .unwrap_err()
        .to_string()
        .contains("unrelated"));
    second.constants.insert("unrelated".into(), 17.0);
    assert_eq!(
        translate_test(source, &second)
            .unwrap()
            .bindings()
            .resources
            .len(),
        1
    );
}

#[test]
fn invalid_overrides_capabilities_and_slots_are_diagnosed() {
    let source = ShaderSource::Wgsl(COMPUTE);
    for (key, value) in [
        ("03", 4.),
        ("width", 4.),
        ("3", 0.),
        ("3", 3.5),
        ("3", 2048.),
        ("3", -1.),
        ("extra", 2.),
        ("extra", f64::NAN),
    ] {
        let mut opts = selected("main");
        opts.constants.insert(key.into(), value);
        assert!(translate_test(source, &opts).is_err(), "{key}={value}");
    }
    for (binding, slot, expected) in [
        ((2, 7), MetalSlot::Buffer(29), "collision"),
        ((2, 7), MetalSlot::Buffer(31), "exceeds"),
        ((2, 7), MetalSlot::Texture(0), "needs a Metal buffer"),
        ((7, 7), MetalSlot::Buffer(2), "no active resource"),
    ] {
        let mut opts = selected("main");
        opts.bindings.slots.insert(binding, slot);
        let err = translate_test(source, &opts).unwrap_err().to_string();
        assert!(err.contains(expected), "{err}");
    }
    let mut opts = selected("main");
    opts.bindings.slots.insert((0, 3), MetalSlot::Buffer(0));
    let t = translate_test(source, &opts).unwrap();
    assert_eq!(
        t.bindings()
            .resources
            .iter()
            .find(|r| r.source.space == 2)
            .unwrap()
            .slot,
        MetalSlot::Buffer(1)
    );
    opts.limits.buffers = 1;
    opts.bindings.sizes_buffer = 0;
    assert!(translate_test(source, &opts).is_err());

    let spv = bytes(&compute_spirv());
    let mut opts = ShaderOptions::default();
    opts.capabilities.remove(ShaderCapabilities::IMMEDIATES);
    assert!(translate_test(ShaderSource::Spirv(&spv), &opts).is_err());
    let invalid = "@compute @workgroup_size(1) fn main(@location(1) bad: u32) {}";
    let err = translate_test(ShaderSource::Wgsl(invalid), &ShaderOptions::default()).unwrap_err();
    assert!(err.to_string().contains("validation"), "{err}");
}

#[test]
fn spirv_specialization_push_constants_endianness_and_errors() {
    let words = compute_spirv();
    let input = bytes(&words);
    let summary = summarize_spirv(&input).unwrap();
    assert_eq!(summary.entry_points[0].workgroup_size, [4, 1, 1]);
    assert_eq!(summary.push_constant_size, 4);
    let source = ShaderSource::Spirv(&input);
    let mut opts = ShaderOptions::default();
    let default = translate_test(source, &opts).unwrap();
    assert_eq!(default.spirv_capabilities(), &[1]);
    assert_eq!(
        default.translation().reflection.threadgroup_size(),
        Some([4, 1, 1])
    );
    opts.constants.insert("7".into(), 8.);
    opts.bindings.push_constant_buffer = 12;
    opts.bindings.sizes_buffer = 13;
    let specialized = translate_test(source, &opts).unwrap();
    assert_ne!(default.request_key(), specialized.request_key());
    assert_eq!(
        specialized.translation().reflection.threadgroup_size(),
        Some([8, 1, 1])
    );
    assert_eq!(
        specialized.bindings().push_constants,
        Some(PushConstants {
            buffer: 12,
            size: 4,
            alignment: 4
        })
    );
    assert_eq!(specialized.bindings().sizes_buffer, Some(13));
    assert!(specialized
        .translation()
        .msl_source
        .contains("[[buffer(12)]]"));
    let big: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    assert_eq!(
        translate_test(ShaderSource::Spirv(&big), &opts)
            .unwrap()
            .translation()
            .msl_source,
        specialized.translation().msl_source
    );
    opts.bindings.sizes_buffer = 12;
    assert!(translate_test(source, &opts)
        .unwrap_err()
        .to_string()
        .contains("collision"));

    let fail = |w: &[u32]| {
        translate_test(ShaderSource::Spirv(&bytes(w)), &ShaderOptions::default())
            .unwrap_err()
            .to_string()
    };
    let mut bad = words.clone();
    bad[5] = 0;
    assert!(fail(&bad).contains("word 5"));
    bad = words.clone();
    bad[9] = spirv::MemoryModel::Vulkan as u32;
    assert!(fail(&bad).contains("memory model"));
    bad = words.clone();
    bad.splice(
        7..7,
        [
            2 << 16 | spirv::Op::Capability as u32,
            spirv::Capability::Kernel as u32,
        ],
    );
    assert!(fail(&bad).contains("capability"));
    bad = words.clone();
    let at = spv::instructions(&bad)
        .find(|(_, op, _)| *op == Some(spirv::Op::Decorate))
        .unwrap()
        .0;
    bad[at + 2] = spirv::Decoration::Component as u32;
    assert!(fail(&bad).contains("Component"));
    let mut short = spv::words(&sample_vulkan_compute_spirv()).unwrap();
    let at = spv::instructions(&short)
        .find(|(_, op, _)| *op == Some(spirv::Op::ExecutionMode))
        .unwrap()
        .0;
    short[at] = 3 << 16 | spirv::Op::ExecutionMode as u32;
    short.drain(at + 3..at + 6);
    assert!(fail(&short).contains("workgroup size"));
}

#[test]
fn graphics_selects_by_stage_and_uses_disjoint_resource_namespaces() {
    let mut words = graphics_spirv();
    // Vulkan permits the same entry name at distinct execution stages.
    let entries: Vec<_> = spv::instructions(&words)
        .filter(|(_, op, _)| *op == Some(spirv::Op::EntryPoint))
        .map(|(i, _, _)| i)
        .collect();
    assert_eq!(entries.len(), 2);
    for i in entries {
        words[i + 3] = u32::from_le_bytes(*b"go\0\0");
    }
    let input = bytes(&words);
    let source = ShaderSource::Spirv(&input);
    assert!(translate_test(source, &selected("go"))
        .unwrap_err()
        .to_string()
        .contains("ambiguous"));
    let mut opts = selected("go");
    opts.stage = Some(ShaderStage::Vertex);
    let vs = translate_test(source, &opts).unwrap();
    assert!(vs.bindings().resources.is_empty());
    let StageInfo::Vertex { inputs, .. } = &vs.translation().reflection.info else {
        panic!("expected vertex reflection")
    };
    assert_eq!(inputs[0].attribute_index, 2);
    opts.stage = Some(ShaderStage::Fragment);
    opts.bindings.slots.insert((1, 4), MetalSlot::Texture(3));
    opts.bindings.slots.insert((2, 4), MetalSlot::Sampler(3));
    let fs = translate_test(source, &opts).unwrap();
    assert_eq!(fs.bindings().resources.len(), 2);
    assert_ne!(fs.request_key(), vs.request_key());
    assert!(fs.translation().msl_source.contains("[[texture(3)]]"));
    assert!(fs.translation().msl_source.contains("[[sampler(3)]]"));
    assert!(fs.bindings().resources.iter().any(|r| r.ty
        == MetalBindingType::Texture {
            dimension: ImageDimension::D2,
            arrayed: false,
            class: ImageClass::Sampled {
                kind: ScalarKind::Float,
                multi: false
            },
        }));
    assert!(fs
        .bindings()
        .resources
        .iter()
        .any(|r| r.ty == MetalBindingType::Sampler { comparison: false }));
    opts.stage = Some(ShaderStage::Compute);
    assert!(translate_test(source, &opts).is_err());
}

#[test]
fn fragment_reflects_integer_targets_and_transitive_discard() {
    let src = r#"
        struct Colors { @location(0) a: vec4<f32>, @location(3) b: vec4<u32> }
        fn reject_pixel(x: f32) { if x < 1.0 { discard; } }
        @fragment fn shade(@builtin(position) p: vec4<f32>) -> Colors {
            reject_pixel(p.x);
            return Colors(vec4<f32>(1.0), vec4<u32>(7u));
        }
    "#;
    let t = translate_test(ShaderSource::Wgsl(src), &ShaderOptions::default()).unwrap();
    assert_eq!(
        t.translation().reflection.info,
        StageInfo::Fragment {
            num_render_targets: 2,
            rt_index_int: 8,
            discards: true
        }
    );
}

#[test]
fn texture_narrowing_requires_transitive_write_only_use() {
    let src = r#"
        @group(0) @binding(0) var image: texture_storage_2d<rgba32uint, read_write>;
        fn read_pixel() -> vec4<u32> { return textureLoad(image, vec2<i32>(0)); }
        @compute @workgroup_size(1) fn copy() {
            textureStore(image, vec2<i32>(1), read_pixel());
        }
        @compute @workgroup_size(1) fn fill() {
            textureStore(image, vec2<i32>(0), vec4<u32>(9u));
        }
    "#;
    let source = ShaderSource::Wgsl(src);
    let copy = translate_test(source, &selected("copy")).unwrap();
    assert_eq!(copy.optimization().write_only_textures, 0);
    assert!(copy.translation().msl_source.contains("access::read_write"));
    let fill = translate_test(source, &selected("fill")).unwrap();
    assert_eq!(fill.optimization().write_only_textures, 1);
    assert!(fill.translation().msl_source.contains("access::write"));
    assert_eq!(
        fill.bindings().resources[0].ty,
        MetalBindingType::Texture {
            dimension: ImageDimension::D2,
            arrayed: false,
            class: ImageClass::Storage {
                format: StorageFormat::Rgba32Uint,
                access: StorageAccess::STORE
            },
        }
    );
    let mut opts = selected("fill");
    opts.optimize = false;
    assert!(translate_test(source, &opts)
        .unwrap()
        .translation()
        .msl_source
        .contains("access::read_write"));
}

#[test]
fn offline_glsl_requires_a_supported_stage_and_uses_the_same_layout() {
    for (stage, source) in [
        (ShaderStage::Compute, GLSL_COMPUTE),
        (ShaderStage::Vertex, GLSL_VERTEX),
        (ShaderStage::Fragment, GLSL_FRAGMENT),
    ] {
        let src = ShaderSource::Glsl { stage, source };
        assert_eq!(entry_points(src).unwrap(), vec![("main".into(), stage)]);
        let t = translate_test(src, &ShaderOptions::default()).unwrap();
        assert_eq!(t.translation().stage, stage);
        assert_eq!(
            t.bindings().resources.len(),
            match stage {
                ShaderStage::Compute => 1,
                ShaderStage::Vertex => 0,
                _ => 2,
            }
        );
    }
    for (stage, source) in [
        (ShaderStage::Mesh, GLSL_VERTEX),
        (ShaderStage::Fragment, "#version 450\nvoid main( {}"),
    ] {
        assert!(translate_test(
            ShaderSource::Glsl { stage, source },
            &ShaderOptions::default()
        )
        .is_err());
    }
}

#[test]
fn canonical_keys_cover_effective_options_and_cache_only_misses() {
    let spv = sample_vulkan_compute_spirv();
    let source = ShaderSource::Spirv(&spv);
    let mut opts = ShaderOptions::default();
    let key = translate_test(source, &opts).unwrap().request_key();
    opts.entry_point = Some("main".into());
    opts.stage = Some(ShaderStage::Compute);
    assert_eq!(translate_test(source, &opts).unwrap().request_key(), key);
    let check =
        |o: &ShaderOptions| assert_ne!(translate_test(source, o).unwrap().request_key(), key);
    opts.bounds = BoundsCheckPolicy::Unchecked;
    check(&opts);
    opts = ShaderOptions::default();
    opts.limits.textures -= 1;
    check(&opts);
    opts = ShaderOptions::default();
    opts.capabilities.remove(ShaderCapabilities::SHADER_FLOAT16);
    check(&opts);
    let cache = ShaderCache::new(CacheConfig::memory_only(), "test");
    assert!(load_cached(&cache, key)
        .unwrap_err()
        .to_string()
        .contains("cache-only miss"));
    assert_eq!(cache.stats().compiles, 0);
}

#[test]
#[ignore = "requires the macOS Metal toolchain and Python 3"]
fn library_keys_and_disk_replay_match_without_tools() {
    const REPLAY: &str = "PORT_TEST_SPIRV_REPLAY_KEY";
    if let Ok(value) = std::env::var(REPLAY) {
        let key = u128::from_str_radix(&value, 16).unwrap();
        assert!(toolchain::cache_only());
        assert!(MetalToolchain::discover(MetalTarget::macos(26, 0)).is_err());
        let config = CacheConfig {
            disk_dir: Some(std::env::current_dir().unwrap()),
            ..CacheConfig::memory_only()
        };
        let cache = ShaderCache::new(config, "native-test");
        let hit = load_cached(&cache, key).unwrap();
        assert_eq!(hit.key, key);
        assert!(load_cached(&cache, key ^ 1).is_err());
        assert_eq!(cache.stats().disk_hits, 1);
        assert_eq!(cache.stats().compiles, 0);
        std::fs::write("replayed.metallib", &hit.metallib).unwrap();
        return;
    }
    let dir = toolchain::Scratch::new().unwrap();
    let config = CacheConfig {
        disk_dir: Some(dir.0.clone()),
        ..CacheConfig::memory_only()
    };
    let cache = ShaderCache::new(config.clone(), "native-test");
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
    let source = ShaderSource::Wgsl(COMPUTE);
    let opts = selected("main");
    let shader = translate(source, &opts, tools.msl_options()).unwrap();
    let key = shader.key(&tools).unwrap();
    let compiled = shader.compile_cached(&cache, &tools).unwrap();
    assert_eq!(compiled.key, key);
    assert_eq!(cache.stats().compiles, 1);
    assert!(compiled.reflection.json.contains(tools.identity()));
    // Start with no process-local producer or cached value, no tool search
    // path and no fallback directory. Only the packaged key and namespace travel.
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "spirv_metal::checks::library_keys_and_disk_replay_match_without_tools",
            "--ignored",
            "--test-threads=1",
        ])
        .current_dir(&dir.0)
        .env("HOME", &dir.0)
        .env("PATH", &dir.0)
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_BACKEND", "cache-only")
        .env(REPLAY, format!("{key:032x}"))
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{} {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        std::fs::read(dir.0.join("replayed.metallib")).unwrap(),
        compiled.metallib
    );
    // Parse as an independent cache consumer, including the compiler identity
    // and both texture namespaces. Avoid a production JSON dependency.
    let fragment = translate_test(ShaderSource::Wgsl(GRAPHICS), &selected("fs")).unwrap();
    let parsed = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import json, sys
compute, fragment = map(json.loads, sys.argv[1:])
assert len(compute["request_key"]) == 32 and "compiler=" in compute["toolchain"]
assert compute["binding_abi"] == "direct-metal-v1"
assert compute["sizes_word_count"] == 1
assert any(r.get("size_index") == 0 and r["write"] for r in compute["bindings"])
by_slot = {r["metal"]: r for r in fragment["bindings"]}
assert by_slot["texture"]["sample_type"] == "Float"
assert by_slot["texture"]["dimension"] == "D2"
assert by_slot["sampler"]["comparison"] is False
"#,
        )
        .arg(&compiled.reflection.json)
        .arg(&fragment.translation().reflection.json)
        .output()
        .unwrap();
    assert!(
        parsed.status.success(),
        "{}",
        String::from_utf8_lossy(&parsed.stderr)
    );
    let other = ShaderCache::new(config, "native-test");
    crate::cache::run_cache_only(|| {
        let hit = load_cached(&other, key).unwrap();
        assert_eq!(hit.key, key);
        assert_eq!(hit.metallib, compiled.metallib);
        assert_eq!(hit.reflection, compiled.reflection);
        assert_eq!(other.stats().disk_hits, 1);
        assert_eq!(shader.compile_cached(&other, &tools).unwrap().key, key);
        assert!(load_cached(&other, key ^ 1).is_err());
        assert_eq!(other.stats().compiles, 0);
    });
    let legacy = MetalToolchain::discover_legacy(MslCompileOptions::legacy_msl31()).unwrap();
    assert!(shader.key(&legacy).is_err());
    let spv = sample_vulkan_compute_spirv();
    let (uncached, _) = compile_spirv_uncached(&spv, None).unwrap();
    let cached = compile_spirv_cached(&cache, &spv, Some("main")).unwrap();
    assert_eq!(uncached.key, cached.key);
    assert_eq!(uncached.metallib, cached.metallib);
    crate::cache::run_cache_only(|| {
        assert_eq!(
            compile_spirv_cached(&cache, &spv, None).unwrap().key,
            cached.key
        )
    });
}

#[test]
#[ignore = "requires Xcode Metal tools and both iOS 26.0 or newer SDKs"]
fn cross_compile_frontends() {
    let compute = bytes(&compute_spirv());
    let graphics = bytes(&graphics_spirv());
    for (target, platform) in [
        (MetalTarget::ios(26, 0), 0x82),
        (MetalTarget::ios_simulator(26, 0), 0x87),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (source, entry) in [
            (ShaderSource::Spirv(&compute), "main"),
            (ShaderSource::Spirv(&graphics), "vs"),
            (ShaderSource::Spirv(&graphics), "fs"),
            (ShaderSource::Wgsl(COMPUTE), "main"),
            (ShaderSource::Wgsl(GRAPHICS), "vs"),
            (ShaderSource::Wgsl(GRAPHICS), "fs"),
            (
                ShaderSource::Glsl {
                    source: GLSL_COMPUTE,
                    stage: ShaderStage::Compute,
                },
                "main",
            ),
            (
                ShaderSource::Glsl {
                    source: GLSL_VERTEX,
                    stage: ShaderStage::Vertex,
                },
                "main",
            ),
            (
                ShaderSource::Glsl {
                    source: GLSL_FRAGMENT,
                    stage: ShaderStage::Fragment,
                },
                "main",
            ),
        ] {
            let (lib, translated) = compile(source, &selected(entry), &tools).unwrap();
            assert_eq!(&lib.metallib[11..16], &[platform, 26, 0, 0, 0]);
            assert_eq!(lib.key, translated.key(&tools).unwrap());
            assert_eq!(
                lib.function_name,
                translated.translation().metal_function_name
            );
        }
    }
}

#[test]
fn binary_pass_preserves_original_words_and_references() {
    use spirv::Op;
    let mut original = compute_spirv();
    let bytes_le = bytes(&original);
    let embedded = extract_pe_spirv_shaders("fixture", &bytes_le);
    assert_eq!(embedded.len(), 1);
    assert_eq!(embedded[0].spirv_bytes, bytes_le);
    let result = optimize_spirv(&bytes_le).unwrap();
    assert!(result.changed());
    assert_eq!(
        (result.removed_nops, result.removed_dead_instructions),
        (1, 2)
    );

    // The last live instruction is the store. Preserve the exact header,
    // specialization, body through that store and the two terminating words.
    let store_end = spv::instructions(&original)
        .find_map(|(at, op, w)| (op == Some(Op::Store)).then_some(at + w.len()))
        .unwrap();
    let mut expected = original[..store_end].to_vec();
    expected.extend_from_slice(&original[original.len() - 2..]);
    assert_eq!(result.bytes, bytes(&expected));
    let again = optimize_spirv(&result.bytes).unwrap();
    assert!(!again.changed());
    assert_eq!(again.bytes, result.bytes);
    let be = |w: &[u32]| w.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<_>>();
    assert_eq!(optimize_spirv(&be(&original)).unwrap().bytes, be(&expected));

    // Renumber the dead sum to 28. The BuiltIn GlobalInvocationId literal
    // elsewhere in the module is also 28, so retain that sum conservatively.
    let mut collision = original.clone();
    collision[store_end + 2] = 28;
    collision[store_end + 5 + 3] = 28;
    let kept = optimize_spirv(&bytes(&collision)).unwrap();
    assert_eq!(kept.removed_dead_instructions, 1);

    // A debug name keeps the otherwise unreferenced final product and its
    // operand live. Only the Nop may be deleted.
    let first_decoration = spv::instructions(&original)
        .find(|(_, op, _)| *op == Some(Op::Decorate))
        .unwrap()
        .0;
    original.splice(
        first_decoration..first_decoration,
        [(3 << 16) | Op::Name as u32, 29, b'x' as u32],
    );
    let named = optimize_spirv(&bytes(&original)).unwrap();
    assert_eq!(
        (named.removed_nops, named.removed_dead_instructions),
        (1, 0)
    );
    assert_eq!(named.bytes.len(), original.len() * 4 - 4);

    let graphics = bytes(&graphics_spirv());
    let unchanged = optimize_spirv(&graphics).unwrap();
    assert!(!unchanged.changed());
    assert_eq!(unchanged.bytes, graphics);
    assert!(optimize_spirv(&bytes_le[..bytes_le.len() - 1]).is_err());
    original[5] = Op::Nop as u32;
    assert!(optimize_spirv(&bytes(&original)).is_err());
}

fn validate_spirv(module: &[u8]) {
    let dir = toolchain::Scratch::new().unwrap();
    let file = dir.0.join("shader.spv");
    std::fs::write(&file, module).unwrap();
    let check = Command::new("spirv-val")
        .args(["--target-env", "vulkan1.3"])
        .arg(&file)
        .output()
        .expect("install Khronos SPIRV-Tools and add spirv-val to PATH");
    assert!(
        check.status.success(),
        "spirv-val: {}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
#[ignore = "requires the Khronos SPIRV-Tools spirv-val executable on PATH"]
fn independent_spirv_validation() {
    for aliases in [false, true] {
        let mut words = combined_fragment(aliases);
        validate_spirv(&bytes(&words));
        spv::combined::lower(&mut words, []).unwrap();
        validate_spirv(&bytes(&words));
    }
    for original in [
        sample_vulkan_compute_spirv(),
        bytes(&compute_spirv()),
        bytes(&composite_spirv()),
        bytes(&graphics_spirv()),
    ] {
        let optimized = optimize_spirv(&original).unwrap();
        validate_spirv(&original);
        validate_spirv(&optimized.bytes);
    }
}

#[test]
fn legacy_entry_keeps_module_wide_slots_and_size_words() {
    let src = r#"
        @group(1) @binding(7) var<storage, read_write> first: array<u32>;
        @group(2) @binding(3) var<storage, read_write> second: array<u32>;
        @compute @workgroup_size(1) fn a() { first[0] = arrayLength(&first); }
        @compute @workgroup_size(1) fn b() { second[0] = arrayLength(&second); }
    "#;
    let old = translate_wgsl_to_msl(src, Some("b")).unwrap();
    assert!(
        old.msl_source.contains("[[buffer(1)]]"),
        "{}",
        old.msl_source
    );
    assert!(old.reflection.json.contains(r#""size_index":1"#));
    assert!(old.reflection.json.contains(r#""sizes_word_count":2"#));
    let compact = translate_test(ShaderSource::Wgsl(src), &selected("b")).unwrap();
    let plan = compact.bindings();
    assert_eq!(plan.sizes_word_count, 1);
    assert_eq!(plan.resources[0].slot, MetalSlot::Buffer(0));
    assert_eq!(plan.resources[0].runtime_array.unwrap().size_index, 0);
}

#[test]
fn atomic_buffer_access_and_effective_capabilities_are_reflected() {
    let src = ShaderSource::Wgsl(
        r#"
        struct Counters { count: array<atomic<u32>,4> }
        @group(0) @binding(0) var<storage,read_write> counters: Counters;
        fn increment() { atomicAdd(&counters.count[1], 1u); }
        @compute @workgroup_size(1) fn main() { increment(); }
    "#,
    );
    let mut options = ShaderOptions::default();
    let t = translate_test(src, &options).unwrap();
    assert!(t.bindings().resources[0]
        .access
        .contains(ResourceAccess::ATOMIC | ResourceAccess::READ | ResourceAccess::WRITE));
    assert!(t.translation().reflection.json.contains(r#""atomic":true"#));
    options.capabilities = ShaderCapabilities::all();
    assert_eq!(
        t.request_key(),
        translate_test(src, &options).unwrap().request_key()
    );
}

#[test]
fn point_topology_controls_the_vertex_interface() {
    let source = ShaderSource::Glsl {
        stage: ShaderStage::Vertex,
        source: "#version 450\nvoid main() { gl_Position = vec4(0,0,0,1); gl_PointSize = 5.; }",
    };
    let mut opts = ShaderOptions::default();
    let triangles = translate_test(source, &opts).unwrap();
    assert!(!triangles
        .translation()
        .msl_source
        .contains("[[point_size]]"));
    opts.point_size = true;
    let points = translate_test(source, &opts).unwrap();
    assert!(points.translation().msl_source.contains("[[point_size]]"));
    assert_ne!(triangles.request_key(), points.request_key());
}

#[test]
fn composite_workgroup_size_controls_dispatch_and_supports_specialization() {
    let mut words = composite_spirv();
    for with_mode in [true, false] {
        if !with_mode {
            let at = spv::instructions(&words)
                .find(|(_, op, _)| *op == Some(spirv::Op::ExecutionMode))
                .unwrap()
                .0;
            words.drain(at..at + 6);
        }
        let bytes = bytes(&words);
        assert_eq!(
            summarize_spirv(&bytes).unwrap().entry_points[0].workgroup_size,
            [4, 1, 1]
        );
        let mut options = ShaderOptions::default();
        options.constants.insert("7".into(), 8.);
        let t = translate_test(ShaderSource::Spirv(&bytes), &options).unwrap();
        assert_eq!(
            t.translation().reflection.threadgroup_size(),
            Some([8, 1, 1])
        );
        options.constants.insert("7".into(), 0.);
        assert!(translate_test(ShaderSource::Spirv(&bytes), &options).is_err());
    }
}

#[test]
fn memory_operations_are_preserved_or_rejected_before_emission() {
    use spirv::Op;
    let common = "@group(0) @binding(0) var<storage,read_write> v: atomic<u32>; @compute @workgroup_size(4) fn main()";
    let cas = wgsl_spirv(&format!(
        "{common} {{ _ = atomicCompareExchangeWeak(&v, 1u, 2u); }}"
    ));
    assert!(spv::instructions(&cas).any(|(_, op, _)| op == Some(Op::AtomicCompareExchange)));
    let source = bytes(&cas);
    let err = translate_test(ShaderSource::Spirv(&source), &ShaderOptions::default()).unwrap_err();
    assert!(err.to_string().contains("strong compare/exchange"), "{err}");

    let mut add = wgsl_spirv(&format!(
        "{common} {{ workgroupBarrier(); atomicAdd(&v, 2u); }}"
    ));
    let input = bytes(&add);
    let t = translate_test(ShaderSource::Spirv(&input), &ShaderOptions::default()).unwrap();
    assert!(t.translation().msl_source.contains("threadgroup_barrier"));
    assert!(t.bindings().resources[0]
        .access
        .contains(ResourceAccess::ATOMIC));
    let i = spv::instructions(&add)
        .find(|(_, op, _)| *op == Some(Op::AtomicIAdd))
        .unwrap()
        .0;
    add[i + 5] = add[i + 6]; // Reuse the constant 2 as Acquire semantics.
    let err =
        translate_test(ShaderSource::Spirv(&bytes(&add)), &ShaderOptions::default()).unwrap_err();
    assert!(err.to_string().contains("ordering"), "{err}");
}

#[test]
fn specialized_threadgroup_memory_is_padded_and_bounded() {
    let src = ShaderSource::Wgsl(
        r#"
        override count: u32 = 5;
        var<workgroup> sparse: array<u32, count>;
        var<workgroup> unused: u32;
        var<workgroup> counter: atomic<u32>;
        @compute @workgroup_size(1) fn main() {
            sparse[0] = 1u;
            atomicAdd(&counter, sparse[0]);
        }
    "#,
    );
    let mut opts = ShaderOptions::default();
    let t = translate_test(src, &opts).unwrap();
    assert_eq!(
        t.bindings().threadgroup_memory,
        [
            ThreadgroupMemory {
                name: "sparse".into(),
                index: 0,
                length: 32
            },
            ThreadgroupMemory {
                name: "counter".into(),
                index: 1,
                length: 16
            },
        ]
    );
    assert!(t
        .translation()
        .reflection
        .json
        .contains(r#""threadgroup_memory":[{"name":"sparse","index":0,"length":32}"#));
    opts.constants.insert("count".into(), 4.);
    assert_eq!(
        translate_test(src, &opts)
            .unwrap()
            .bindings()
            .threadgroup_memory[0]
            .length,
        16
    );
    opts.constants.insert("count".into(), 8192.);
    let err = translate_test(src, &opts).unwrap_err();
    assert!(err.to_string().contains("32 KiB"), "{err}");
}

#[test]
fn selected_switch_keeps_break_and_discards_only_unreachable_cases() {
    let source = ShaderSource::Wgsl(
        r#"
        @group(0) @binding(0) var<storage,read_write> a: u32;
        @group(0) @binding(1) var<storage,read_write> b: u32;
        override mode: i32 = -1;
        @compute @workgroup_size(1) fn main() {
            for (var i = 0u; i < 2u; i++) {
                switch mode {
                    case -1, 0: { a += 1u; break; }
                    default: { b += 1u; }
                }
            }
        }
    "#,
    );
    for (mode, binding) in [(-1., 0), (0., 0), (1., 1)] {
        let mut opts = ShaderOptions::default();
        opts.constants.insert("mode".into(), mode);
        let t = translate_test(source, &opts).unwrap();
        assert_eq!(t.optimization().branches_folded, 1);
        assert_eq!(t.bindings().resources.len(), 1);
        assert_eq!(t.bindings().resources[0].source.slot, binding);
        opts.optimize = false;
        assert_eq!(
            translate_test(source, &opts)
                .unwrap()
                .bindings()
                .resources
                .len(),
            2
        );
    }
}

#[test]
fn image_operands_and_lod_gaps_are_diagnostics() {
    let mut words = graphics_spirv();
    let at = spv::instructions(&words)
        .find(|(_, op, _)| *op == Some(spirv::Op::ImageSampleExplicitLod))
        .unwrap()
        .0;
    words[at + 5] |= spirv::ImageOperands::MIN_LOD.bits();
    let err = translate_test(ShaderSource::Spirv(&bytes(&words)), &selected("fs")).unwrap_err();
    assert!(err.to_string().contains("image operands"), "{err}");

    let source = ShaderSource::Wgsl(
        r#"
        @group(0) @binding(0) var tex: texture_1d<f32>;
        @group(0) @binding(1) var samp: sampler;
        @fragment fn fs() -> @location(0) vec4<f32> {
            return textureSampleLevel(tex, samp, 0.5, 2.0);
        }
    "#,
    );
    let err = translate_test(source, &selected("fs")).unwrap_err();
    assert!(err.to_string().contains("1D Metal texture"), "{err}");

    let mut words = projected_depth();
    let t = translate_test(ShaderSource::Spirv(&bytes(&words)), &selected("main")).unwrap();
    let msl = &t.translation().msl_source;
    assert_eq!(msl.matches(".sample_compare(").count(), 3, "{msl}");
    assert_eq!(msl.matches("metal::level(").count(), 2, "{msl}");
    let (at, _, w) = spv::instructions(&words)
        .find(|(_, op, _)| *op == Some(spirv::Op::ImageSampleProjDrefExplicitLod))
        .unwrap();
    words[at + 7] = w[5]; // nonzero reference in place of zero
    let err = translate_test(ShaderSource::Spirv(&bytes(&words)), &selected("main")).unwrap_err();
    assert!(err.to_string().contains("comparison LOD"), "{err}");
}

#[test]
fn inspect_specialized_ir_then_assign_slots_on_the_same_entry() {
    let source = ShaderSource::Wgsl(COMPUTE);
    let mut options = selected("main");
    options.constants.insert("3".into(), 8.0);
    let prepared = prepare(source, &options).unwrap();
    let [ep] = prepared.module().entry_points.as_slice() else {
        panic!("single entry")
    };
    assert_eq!(ep.workgroup_size, [8, 1, 1]);
    let uses = prepared.info().get_entry_point(0);
    let active = prepared
        .module()
        .global_variables
        .iter()
        .filter(|(h, _)| !uses[*h].is_empty())
        .filter_map(|(_, v)| v.binding)
        .collect::<Vec<_>>();
    assert_eq!(active.len(), 2);
    for rb in active {
        assert_eq!(prepared.original_binding(rb), rb);
        assert!(!prepared.is_combined(rb));
    }
    let msl = MetalTarget::macos(26, 0).msl;
    let first = prepared.emit(&options.bindings, msl).unwrap();
    options.bindings.slots.insert((2, 7), MetalSlot::Buffer(5));
    let second = prepared.emit(&options.bindings, msl).unwrap();
    let direct = translate(source, &options, msl).unwrap();
    assert_ne!(first.request_key(), second.request_key());
    assert_eq!(second.request_key(), direct.request_key());
    assert_eq!(
        second.translation().msl_source,
        direct.translation().msl_source
    );
    assert_eq!(second.bindings(), direct.bindings());
    options.bindings.combined_samplers.insert((2, 7), 1);
    assert!(prepared.emit(&options.bindings, msl).is_err());
}

#[test]
fn direct_vulkan_preserves_uninitialized_workgroup_storage() {
    let words =
        wgsl_spirv("var<workgroup> n: u32; @compute @workgroup_size(1) fn main() { n = 7u; }");
    let input = bytes(&words);
    let opts = ShaderOptions::default();
    let prepared = prepare(ShaderSource::Spirv(&input), &opts).unwrap();
    let msl = MslCompileOptions::default();
    let ordinary = prepared.emit(&opts.bindings, msl).unwrap();
    let direct = prepared.emit_vulkan(&opts.bindings, msl).unwrap();
    assert!(ordinary
        .translation()
        .msl_source
        .contains("threadgroup_barrier"));
    assert_eq!(
        ordinary
            .translation()
            .msl_source
            .matches("threadgroup_barrier")
            .count(),
        direct
            .translation()
            .msl_source
            .matches("threadgroup_barrier")
            .count()
            + 1
    );
    assert!(direct
        .translation()
        .reflection
        .json
        .contains(r#""zero_initialize_workgroup_memory":false"#));
    assert_eq!(ordinary.bindings(), direct.bindings());
    assert_ne!(ordinary.request_key(), direct.request_key());
}

#[test]
fn combined_resources_keep_source_bindings_and_have_independent_metal_slots() {
    for aliases in [false, true] {
        let data = bytes(&combined_fragment(aliases));
        let source = ShaderSource::Spirv(&data);
        let summary = summarize_spirv(&data).unwrap();
        assert_eq!(summary.resources.len(), 2);
        assert!(summary
            .resources
            .iter()
            .all(|r| (r.space, r.slot) == (1, 4)));
        let opts = selected("fs");
        let p = prepare(source, &opts).unwrap();
        let original = naga::ResourceBinding {
            group: 1,
            binding: 4,
        };
        let mut internal = None;
        for (_, var) in p.module().global_variables.iter() {
            if let Some(rb) = var.binding {
                assert!(p.is_combined(rb));
                assert_eq!(p.original_binding(rb), original);
                if rb != original {
                    internal = Some(rb);
                }
            }
        }
        let internal = internal.unwrap();
        let mut layout = BindingOptions::default();
        layout.slots.insert((1, 4), MetalSlot::Texture(3));
        layout.combined_samplers.insert((1, 4), 7);
        let emit = |layout: &BindingOptions| p.emit(layout, MslCompileOptions::default());
        let t = emit(&layout).unwrap();
        assert_eq!(t.bindings().resources.len(), 2);
        assert!(t
            .bindings()
            .resources
            .iter()
            .all(|r| r.combined && (r.source.space, r.source.slot) == (1, 4)));
        assert_eq!(
            t.translation()
                .reflection
                .json
                .matches(r#""combined":true"#)
                .count(),
            2
        );
        assert!(t.translation().msl_source.contains("[[texture(3)]]"));
        assert!(t.translation().msl_source.contains("[[sampler(7)]]"));
        layout.combined_samplers.insert((1, 4), 16);
        assert!(emit(&layout).is_err());
        layout.combined_samplers.clear();
        layout
            .slots
            .insert((internal.group, internal.binding), MetalSlot::Sampler(1));
        assert!(emit(&layout).is_err());
        assert_eq!(optimize_spirv(&data).unwrap().bytes, data);
        assert!(translate_spirv_to_msl(&data, None).is_ok());
    }
    let mut data = combined_fragment(false);
    data[3] = MAX_ID_BOUND;
    assert!(
        translate_test(ShaderSource::Spirv(&bytes(&data)), &selected("fs"))
            .unwrap_err()
            .to_string()
            .contains("bound exhausted")
    );
}

#[test]
fn aggregate_interfaces_preserve_columns_and_flat_integer_location() {
    for vertex in [false, true] {
        let words = interface_block(vertex);
        let t = translate_test(ShaderSource::Spirv(&bytes(&words)), &selected("main")).unwrap();
        let msl = &t.translation().msl_source;
        let json = &t.translation().reflection.json;
        assert!(json.contains(
            r#""ir_interface":{"before_extension_emission":true,"has_extensions":false"#
        ));
        assert!(json.contains(r#""location":7,"interpolation":"Flat""#));
        for loc in 3..=7 {
            assert!(msl.contains(&format!("user(loc{loc})")), "{msl}");
        }
        if !vertex {
            assert!(msl.contains("user(loc7), flat"), "{msl}");
        }
    }
    // The producer may omit Flat. A consumer with no Flat is invalid.
    let mut bad = interface_block(false);
    let (at, _, _) = spv::instructions(&bad)
        .find(|(_, o, _)| *o == Some(spirv::Op::MemberDecorate))
        .unwrap();
    bad.drain(at..at + 4);
    assert!(translate_test(ShaderSource::Spirv(&bytes(&bad)), &selected("main")).is_err());
}

#[test]
fn logical_copy_checks_nested_types_before_reconstruction() {
    let original = logical_fragment();
    translate_test(ShaderSource::Spirv(&bytes(&original)), &selected("main")).unwrap();
    let mut bad = original;
    let (at, _, _) = spv::instructions(&bad)
        .find(|(_, op, w)| *op == Some(spirv::Op::TypeStruct) && w[1] == 42)
        .unwrap();
    bad[at + 3] = 4;
    assert!(spv::logical::lower(&mut bad)
        .unwrap_err()
        .to_string()
        .contains("logically match"));
}

#[test]
fn inverse_and_smod_use_checked_ordinary_ir() {
    for n in 2..=4 {
        let source = bytes(&arithmetic_spirv(n));
        let t = translate_test(ShaderSource::Spirv(&source), &selected("main")).unwrap();
        assert!(!t.translation().msl_source.contains("metal::floor("));
    }
}

#[test]
fn triangle_records_are_bounded_and_outside_the_descriptor_namespace() {
    let source = bytes(&paired_weights());
    let t = translate_test(ShaderSource::Spirv(&source), &selected("main")).unwrap();
    assert!(t.bindings().resources.is_empty());
    let layout = t.triangle_table().unwrap();
    let mut record = Triangle {
        metal_lane: [2, 0, 1],
        clip_w: [1., 2., 4.],
        attributes: Default::default(),
    };
    let data = layout.pack(&[record.clone()]).unwrap();
    assert_eq!(
        data,
        [2, 0, 1, 1f32.to_bits(), 2f32.to_bits(), 4f32.to_bits()]
    );
    assert!(layout.set_size(&data, &mut []).is_err());
    assert!(layout.set_size(&data[..5], &mut [0]).is_err());
    record.clip_w[1] = 0.;
    assert!(layout.pack(&[record.clone()]).is_err());
    record.clip_w[1] = 1.;
    record.metal_lane = [0, 1, 1];
    assert!(layout.pack(&[record]).is_err());
    let mut opts = selected("main");
    opts.limits.buffers = 1;
    assert!(translate_test(ShaderSource::Spirv(&source), &opts).is_err());
}

#[test]
fn one_block_type_can_occupy_two_location_ranges() {
    for vertex in [false, true] {
        let words = relocated_block(vertex);
        let t = translate_test(ShaderSource::Spirv(&bytes(&words)), &selected("main")).unwrap();
        for location in 3..=12 {
            assert!(t
                .translation()
                .reflection
                .json
                .contains(&format!(r#""location":{location},"#)));
        }
    }
}

#[test]
fn texture_exchange_is_native_or_rejected() {
    let input = bytes(&signed_exchange(false));
    let source = ShaderSource::Spirv(&input);
    let opts = selected("main");
    let stage = prepare(source, &opts).unwrap();
    assert!(stage.has_extensions());
    let mut msl = MetalTarget::macos(26, 0).msl;
    msl.naga_lang_version = (3, 0);
    assert!(stage
        .emit(&opts.bindings, msl)
        .unwrap_err()
        .to_string()
        .contains("MSL 3.1"));
    let t = translate_test(source, &opts).unwrap();
    let code = &t.translation().msl_source;
    assert!(code.contains(".atomic_exchange("));
    assert!(!code.contains(".write(") && !code.contains(".read("));
    assert!(t.requirements()["image_exchange.v1"].contains("R32Sint"));
    assert!(
        translate_test(ShaderSource::Spirv(&bytes(&signed_exchange(true))), &opts)
            .unwrap_err()
            .to_string()
            .contains("device-scope relaxed")
    );
}

#[test]
fn forced_early_tests_are_explicit_and_reject_depth_writes() {
    let opts = selected("main");
    for early in [false, true] {
        let words = depth_side_effects(early);
        assert_eq!(
            spv::instructions(&words).any(|(_, op, w)| op == Some(spirv::Op::ExecutionMode)
                && w[2] == spirv::ExecutionMode::EarlyFragmentTests as u32),
            early
        );
        let input = bytes(&words);
        let source = ShaderSource::Spirv(&input);
        let t = translate_test(source, &opts).unwrap();
        assert_eq!(
            t.translation()
                .msl_source
                .matches("[[early_fragment_tests]]")
                .count(),
            usize::from(early)
        );
        assert_eq!(
            t.translation()
                .reflection
                .json
                .contains(r#""early_depth_test":"Force""#),
            early
        );
        let mut denied = opts.clone();
        denied
            .capabilities
            .remove(ShaderCapabilities::EARLY_DEPTH_TEST);
        assert_eq!(prepare(source, &denied).is_err(), early);
    }
    let depth =
        "@fragment @early_depth_test(force) fn main()->@builtin(frag_depth) f32 {return 0.25;}";
    assert!(
        translate_test(ShaderSource::Spirv(&bytes(&wgsl_spirv(depth))), &opts)
            .unwrap_err()
            .to_string()
            .contains("forbid depth")
    );
    let conservative = depth.replace("force", "less_equal");
    let t = translate_test(ShaderSource::Wgsl(&conservative), &opts).unwrap();
    assert!(t.translation().msl_source.contains("[[depth(any)]]"));
    assert!(!t
        .translation()
        .msl_source
        .contains("[[early_fragment_tests]]"));
}

#[test]
fn block_layout_tracks_physical_strides_and_rejects_short_rows() {
    let mut words = block_layout();
    let t = translate_test(ShaderSource::Spirv(&bytes(&words)), &selected("main")).unwrap();
    let plan = t.bindings();
    assert_eq!(plan.push_constants.as_ref().unwrap().size, 32);
    assert_eq!(plan.sizes_word_count, 1);
    let array = plan.resources.iter().find_map(|r| r.runtime_array).unwrap();
    assert_eq!((array.offset, array.stride), (128, 16));
    let (at, _, _) = spv::instructions(&words)
        .find(|(_, op, w)| {
            *op == Some(spirv::Op::MemberDecorate) && w[3] == spirv::Decoration::MatrixStride as u32
        })
        .unwrap();
    words[at + 4] = 4;
    assert!(
        translate_test(ShaderSource::Spirv(&bytes(&words)), &selected("main"))
            .unwrap_err()
            .to_string()
            .contains("non-native block stride")
    );
}

#[test]
#[ignore = "requires Khronos SPIRV-Tools spirv-val"]
fn independent_spirv_block_layout() {
    let mut words = block_layout();
    validate_spirv(&bytes(&words));
    spv::layout::lower(&mut words).unwrap();
    validate_spirv(&bytes(&words));
}

#[test]
fn writer_rejects_non_native_stride_if_ir_bypasses_normalization() {
    let mut words = compute_spirv();
    let (at, _, _) = spv::instructions(&words)
        .find(|(_, op, w)| {
            *op == Some(spirv::Op::Decorate) && w[2] == spirv::Decoration::ArrayStride as u32
        })
        .unwrap();
    words[at + 3] = 16;
    let input = bytes(&words);
    let source = ShaderSource::Spirv(&input);
    let imported = spv::inspect(&input).unwrap();
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        ShaderCapabilities::all(),
    );
    let info = validator.validate(&imported.module).unwrap();
    let opts = ShaderOptions::default();
    let mut layouts = naga::proc::Layouter::default();
    layouts.update(imported.module.to_ctx()).unwrap();
    assert!(
        bindings::layout::check(&imported.module, info.get_entry_point(0), &layouts)
            .unwrap_err()
            .to_string()
            .contains("Metal array stride")
    );
    let t = translate_test(source, &opts).unwrap();
    let array = t
        .bindings()
        .resources
        .iter()
        .find_map(|r| r.runtime_array)
        .unwrap();
    assert_eq!(array.stride, 16);
}

#[test]
fn interface_offsets_never_become_ordinary_locations() {
    use spirv::{Decoration, Op};
    for vertex in [false, true] {
        let mut words = interface_block(vertex);
        let (at, _, _) = spv::instructions(&words)
            .find(|(_, op, _)| *op == Some(Op::Decorate))
            .unwrap();
        words.splice(
            at..at,
            [
                (5 << 16) | Op::MemberDecorate as u32,
                10,
                0,
                Decoration::Offset as u32,
                0,
            ],
        );
        let input = bytes(&words);
        assert!(prepare(ShaderSource::Spirv(&input), &selected("main"))
            .err()
            .unwrap()
            .to_string()
            .contains("interface Offset"));
        assert!(optimize_spirv(&input).is_err());
    }
}

#[test]
fn checked_cleanup_shares_addresses_only_with_exact_proof() {
    use spirv::Op;
    for case in [
        AddressCase::Same,
        AddressCase::Block,
        AddressCase::InBounds,
        AddressCase::Named,
        AddressCase::DifferentIndex,
    ] {
        let original = repeated_address(case);
        let shared = case == AddressCase::Same;
        let result = optimize_spirv(&bytes(&original)).unwrap();
        assert_eq!(result.removed_dead_instructions, 2 + usize::from(shared));
        assert!(!optimize_spirv(&result.bytes).unwrap().changed());
        let cleaned = spv::words(&result.bytes).unwrap();
        assert_eq!(cleaned[..5], original[..5]);
        let instructions = spv::instructions(&cleaned).collect::<Vec<_>>();
        assert!(instructions
            .iter()
            .any(|(_, op, w)| *op == Some(Op::Store) && w[1..] == [54, 38]));
        assert!(instructions
            .iter()
            .any(|(_, op, w)| *op == Some(Op::Load)
                && w[1..] == [5, 63, if shared { 54 } else { 68 }]));
        let be = |w: &[u32]| w.iter().flat_map(|i| i.to_be_bytes()).collect::<Vec<_>>();
        assert_eq!(optimize_spirv(&be(&original)).unwrap().bytes, be(&cleaned));
    }
}

#[test]
#[ignore = "requires Khronos SPIRV-Tools spirv-val"]
fn independent_spirv_address_cleanup() {
    for case in [
        AddressCase::Same,
        AddressCase::Block,
        AddressCase::InBounds,
        AddressCase::Named,
        AddressCase::DifferentIndex,
    ] {
        let original = bytes(&repeated_address(case));
        validate_spirv(&original);
        validate_spirv(&optimize_spirv(&original).unwrap().bytes);
    }
}
