//! The producer runs the offline toolchain once. Only the fresh, cache-only
//! process loads libraries into Metal, links pipelines and submits work.

use super::*;
use crate::{hash::hash128, CacheConfig, ShaderCache};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

mod hardware;
mod originals;

use hardware::*;

const FULLSCREEN: &str = "
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = array(vec2(-1., -1.), vec2(3., -1.), vec2(-1., 3.));
    return vec4(p[i], 0., 1.);
}";

fn cache(dir: &Path) -> ShaderCache {
    ShaderCache::new(
        CacheConfig {
            disk_dir: Some(dir.into()),
            ..CacheConfig::memory_only()
        },
        "physical-tests",
    )
}

type Index = BTreeMap<String, [String; 3]>;

fn export(dir: &Path, originals: bool) {
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
    eprintln!("offline producer {}", tools.identity());
    let cache = cache(dir);
    let mut index = Index::new();
    let mut save = |label: &str, source: ShaderSource<'_>, opts: &ShaderOptions| {
        let prepared = prepare(source, opts).unwrap_or_else(|e| panic!("{label}: {e}"));
        let shader = if matches!(source, ShaderSource::Spirv(_)) {
            prepared.emit_vulkan(&opts.bindings, tools.msl_options())
        } else {
            prepared.emit(&opts.bindings, tools.msl_options())
        }
        .unwrap_or_else(|e| panic!("{label}: {e}"));
        let built = shader
            .compile_cached(&cache, &tools)
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        MetalTarget::macos(26, 0)
            .check_deployment(&built.metallib)
            .unwrap();
        eprintln!(
            "offline {label} {:032x} {} bytes",
            built.key,
            built.metallib.len()
        );
        assert!(index
            .insert(
                label.into(),
                [
                    format!("{:032x}", built.key),
                    format!("{:032x}", hash128(&built.metallib)),
                    format!("{:032x}", hash128(built.reflection.json.as_bytes())),
                ]
            )
            .is_none());
    };
    let mut opts = ShaderOptions::default();
    opts.bindings.push_constant_buffer = 7;
    if originals {
        for name in SAMPLES.into_iter().chain(FRAGMENTS) {
            let data = original(name);
            validate(&data, false);
            let mut options = opts.clone();
            if name == SAMPLES[6] {
                for (binding, slot) in [(0, 5), (2, 9), (4, 3)] {
                    options
                        .bindings
                        .slots
                        .insert((0, binding), MetalSlot::Buffer(slot));
                }
                options.bindings.sizes_buffer = 12;
            }
            save(name, ShaderSource::Spirv(&data), &options);
        }
    } else {
        save(
            "vs",
            ShaderSource::Wgsl(FULLSCREEN),
            &ShaderOptions::default(),
        );
        save(
            "fragment",
            ShaderSource::Spirv(&bytes(&fixtures::fragment())),
            &opts,
        );
        for stride in [8, 16] {
            save(
                &format!("linked-{stride}"),
                ShaderSource::Spirv(&bytes(&fixtures::linked(stride))),
                &opts,
            );
        }
        for optimize in [false, true] {
            for custom in [false, true] {
                let mut a = opts.clone();
                let mut p = opts.clone();
                a.optimize = optimize;
                p.optimize = optimize;
                if custom {
                    a.constants = [("5".into(), 1.), ("6".into(), 0.)].into();
                    p.constants = [("7".into(), 0.)].into();
                }
                save(
                    &format!("alias-{optimize}-{custom}"),
                    ShaderSource::Spirv(&bytes(&fixtures::alias())),
                    &a,
                );
                save(
                    &format!("packed-{optimize}-{custom}"),
                    ShaderSource::Spirv(&bytes(&fixtures::packed())),
                    &p,
                );
            }
        }
    }
    assert_eq!(cache.stats().disk_errors, 0);
    fs::write(dir.join("index.json"), serde_json::to_vec(&index).unwrap()).unwrap();
}

fn exercise(name: &str, originals: bool) {
    if std::env::var("PORT_SHADER_BACKEND").as_deref() != Ok("cache-only") {
        let temp = toolchain::Scratch::new().unwrap();
        let dir = temp.0.canonicalize().unwrap();
        export(&dir, originals);
        let home = dir.join("home");
        fs::create_dir(&home).unwrap();
        let test = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
        let run = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &test,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("HOME", &home)
            .env("PATH", &home)
            .env("PORT_SHADER_CACHE", &dir)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env_remove("PORT_TEST_VULKAN_SAMPLES")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        eprintln!("{}\n{stderr}", String::from_utf8_lossy(&run.stdout));
        assert!(run.status.success() && dir.join("ran").is_file());
        for (key, marker) in [
            ("MTL_DEBUG_LAYER", "Metal API Validation Enabled"),
            ("MTL_SHADER_VALIDATION", "Metal GPU Validation Enabled"),
        ] {
            if std::env::var(key).as_deref() == Ok("1") {
                assert!(
                    stderr.contains(marker),
                    "{key} requested but missing {marker}"
                );
            }
        }
        for line in stderr.lines().map(str::to_lowercase) {
            assert!(
                ![
                    "failed assertion",
                    "validation error",
                    "gpu fault",
                    "invalid device",
                    "error:"
                ]
                .iter()
                .any(|s| line.contains(s)),
                "{line}"
            );
        }
        return;
    }
    let dir = PathBuf::from(std::env::var_os("PORT_SHADER_CACHE").unwrap());
    assert!(MetalToolchain::discover(MetalTarget::macos(26, 0)).is_err());
    let cache = cache(&dir);
    assert!(load_cached(&cache, 0).is_err());
    let index: Index = serde_json::from_slice(&fs::read(dir.join("index.json")).unwrap()).unwrap();
    let gpu = Gpu::new();
    let mut stages = BTreeMap::new();
    for (label, [key, library, reflection]) in index {
        let key = u128::from_str_radix(&key, 16).unwrap();
        let built = load_cached(&cache, key).unwrap();
        assert_eq!(built.key, key);
        assert_eq!(format!("{:032x}", hash128(&built.metallib)), library);
        assert_eq!(
            format!("{:032x}", hash128(built.reflection.json.as_bytes())),
            reflection
        );
        stages.insert(label, gpu.stage(&dir, &built));
    }
    if originals {
        originals::run(&gpu, &stages);
    } else {
        for optimize in [false, true] {
            for custom in [false, true] {
                alias(&gpu, &stages[&format!("alias-{optimize}-{custom}")], custom);
                packed(
                    &gpu,
                    &stages[&format!("packed-{optimize}-{custom}")],
                    custom,
                );
            }
        }
        fragment(&gpu, &stages["vs"], &stages["fragment"]);
        linked(&gpu, &stages["linked-8"], &stages["linked-16"]);
        eprintln!("verified four alias/control-flow runs, four packed aggregate runs and 16 fragment pixels");
    }
    let stats = cache.stats();
    eprintln!("cache-only replay {stats:?}");
    assert!(stats.disk_hits > 0 && stats.compiles == 0 && stats.disk_errors == 0);
    assert_eq!(stats.disk_hits + stats.memory_hits, stages.len() as u64);
    fs::write(dir.join("ran"), b"completed").unwrap();
}

#[test]
#[ignore = "requires offline Metal tools and a physical Metal 4 GPU"]
fn authored_readback() {
    exercise("authored_readback", false);
}

#[test]
#[ignore = "requires the tagged Vulkan-Samples shaders, spirv-val, offline Metal tools and a physical Metal 4 GPU"]
fn original_readback() {
    exercise("original_readback", true);
}

fn alias(gpu: &Gpu, stage: &Stage, custom: bool) {
    let mut expected = [GUARD; 24];
    expected[5] = 1001;
    expected[11] = 2003;
    let data = gpu.buffer(&expected);
    let cell = gpu.buffer(&[GUARD; 6]);
    let set = gpu.resident(&[&data, &cell]);
    let ops = stage.accesses();
    let dst = set.address(&data, 20, &ops[3]).unwrap();
    assert!(dst > u32::MAX.into());
    assert!(set.address(&data, 22, &ops[3]).is_err());
    assert!(set.address(&data, data.length() as u64, &ops[3]).is_err());
    let slot = set.address(&cell, 8, &ops[1]).unwrap();
    assert_eq!(set.address(&cell, 8, &ops[2]).unwrap(), slot);
    let mut words = pair(data.gpuAddress() + 32, dst).to_vec();
    words.extend([slot as u32, (slot >> 32) as u32]);
    let push = gpu.buffer(&words);
    assert!(set.address(&push, 0, &ops[3]).is_err());
    gpu.push_dispatch(stage, &push, &set, [1, 1, 1]);
    if custom {
        expected[5] = 2004;
        expected[14] = 2004;
    } else {
        expected[5] = 1002;
        expected[8] = 1002; // Aliased second load observes the preceding write.
        expected[11] = 1002;
    }
    assert_eq!(read(&data), expected);
    assert_eq!(
        read(&cell),
        [GUARD, GUARD, dst as u32, (dst >> 32) as u32, GUARD, GUARD]
    );
}

fn packed(gpu: &Gpu, stage: &Stage, custom: bool) {
    let input: Vec<_> = (0..48).map(|i| (i as f32 + 0.25).to_bits()).collect();
    let src = gpu.buffer(&input);
    let dst = gpu.buffer(&[GUARD; 48]);
    let set = gpu.resident(&[&src, &dst]);
    let push = gpu.buffer(&pair(src.gpuAddress() + 4, dst.gpuAddress() + 12));
    gpu.push_dispatch(stage, &push, &set, [1, 1, 1]);
    let mut expected = [GUARD; 48];
    for row in 0..3 {
        for col in 0..2 {
            expected[3 + 4 + col * 4 + row] = input[1 + 4 + row * 3 + col];
        }
        expected[3 + 1 + row] = input[1 + 4 + row * 3 + 1];
    }
    for record in 0..if custom { 1 } else { 2 } {
        let base = 16 + record * 8;
        expected[3 + base..3 + base + 7].copy_from_slice(&input[1 + base..1 + base + 7]);
    }
    assert_eq!(read(&src), input);
    assert_eq!(read(&dst), expected);
}

fn fragment(gpu: &Gpu, vs: &Stage, fs: &Stage) {
    let mut words = vec![GUARD];
    let colors: Vec<_> = (0..16)
        .map(|i| [i as f32, 16. - i as f32, 0.25, 1.])
        .collect();
    for color in &colors {
        words.extend(color.map(f32::to_bits));
    }
    words.push(GUARD);
    let src = gpu.buffer(&words);
    let set = gpu.resident(&[&src]);
    let address = set.address(&src, 4, &fs.accesses()[0]).unwrap();
    let push = gpu.buffer(&pair(address, 0));
    assert_eq!(gpu.draw(vs, fs, &push, &set, false), colors);
    assert_eq!(read(&src), words);
}

fn linked(gpu: &Gpu, tight: &Stage, padded: &Stage) {
    assert_eq!(tight.json["push_constant_size"], 16);
    assert_eq!(padded.json["push_constant_size"], 32);
    assert_eq!(tight.accesses(), padded.accesses());
    let dst = gpu.buffer(&[GUARD; 10]);
    let target = dst.gpuAddress() + 8;
    let lo = target as u32;
    let hi = (target >> 32) as u32;
    let nodes = [
        [lo, hi, 0xfdb9_1234, 0x7788_c100, 0x789a_abcd, 0xba98_7654],
        [lo, hi, 0x12ae_5678, 0x99aa_3c00, 0x0123_4567, 0x89ab_cdef],
    ];
    let src = nodes.each_ref().map(|words| gpu.buffer(words));
    let set = gpu.resident(&[&src[0], &src[1], &dst]);
    let addresses = src
        .each_ref()
        .map(|b| set.address(b, 0, &tight.accesses()[0]).unwrap());
    assert_eq!(set.address(&dst, 8, &tight.accesses()[1]).unwrap(), target);
    for i in 0..2 {
        // Run both layouts against the same bytes. The tight stage reads
        // byte 8 (padding for the other stage), the padded stage byte 16.
        // Both nodes write to the same destination. Alternate the expected
        // payload on every dispatch so even a skipped store is visible.
        let other = addresses[1 - i];
        let short = pair(other, addresses[i]);
        let table = [pair(other, other), pair(addresses[i], other)].concat();
        let exact = gpu.buffer(&short);
        let shared = gpu.buffer(&table);
        for (stage, push, node) in [
            (tight, &exact, i),
            (tight, &shared, 1 - i),
            (padded, &shared, i),
        ] {
            gpu.push_dispatch(stage, push, &set, [1, 1, 1]);
            let words = &nodes[node];
            let mut expected = [GUARD; 10];
            expected[2..8].copy_from_slice(words);
            expected[4] = (GUARD & 0xffff) | (words[2] & 0xffff_0000);
            expected[5] = (GUARD & 0xffff_0000) | (words[3] & 0xffff);
            assert_eq!(
                read(&dst),
                expected,
                "push size {}, node {node}",
                stage.json["push_constant_size"]
            );
            assert_eq!(read(&exact), short);
            assert_eq!(read(&shared), table);
            for (buffer, node) in src.iter().zip(&nodes) {
                assert_eq!(read(buffer), *node);
            }
        }
    }
    eprintln!("verified six recursive mixed-width copies, including distinct reads at push array strides 8 and 16 in the same resident table");
}
