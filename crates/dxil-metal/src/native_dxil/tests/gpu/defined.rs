//! Compare both native paths and the compatibility producer independently
//! against every expected word, including skipped groups and trailing guards.
use super::super::defined::{
    CARRY, EDGES, OPEN_FLAGS, OPEN_SELECTOR, PICK, PRECISION, PUBLISH, TINT,
};
use super::*;

const SENTINEL: u32 = 0xcdcd_cdcd;

fn check(g: &Gpu, shader: &[u8], groups: u32, input: &[u32], expected: &[u32], reference: bool) {
    let rs = guard_root();
    dispatch(
        g,
        g.kernels(shader, &rs, reference),
        groups,
        input,
        expected,
    );
}

fn dispatch(
    g: &Gpu,
    kernels: impl IntoIterator<Item = Kernel>,
    groups: u32,
    input: &[u32],
    expected: &[u32],
) {
    let rs = guard_root();
    let l = rs.layout();
    let src = g.buffer(&bytes(input));
    for k in kernels {
        let out = g.buffer(&bytes(&vec![SENTINEL; expected.len() + 8]));
        let table = g.table(&[
            Slot::buffer(src.gpuAddress(), src.length() as u64),
            Slot::buffer(out.gpuAddress(), out.length() as u64),
        ]);
        let mut root = l.new_argument_buffer();
        root.set_descriptor_table(l, 0, table.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&src, &out, &table], &[], [groups, 1, 1]);
        assert_eq!(read(&src), input);
        let got = read(&out);
        assert_eq!(&got[..expected.len()], expected);
        assert_eq!(got[expected.len()..], [SENTINEL; 8]);
    }
}

#[test]
#[ignore = "requires physical Metal 4 and Xcode Metal tools"]
fn standalone_integer_self_comparisons_preserve_distinct_operands_and_nan() {
    use crate::{BackendKind, CacheConfig, CompilerPolicy, ShaderPipeline, ShaderProducer};

    let g = Gpu::new();
    let rs = guard_root();
    let mut kernels = g.kernels(SELF_COMPARE, &rs, false);
    let writer = ShaderPipeline::with_policy(
        CacheConfig::memory_only(),
        BackendKind::InProcess,
        CompilerPolicy::Native,
    )
    .unwrap();
    let shader = writer
        .compile(&CompileRequest::new(
            SELF_COMPARE,
            Some(&rs),
            &CompileOptions::default(),
        ))
        .unwrap();
    assert_eq!(shader.producer, ShaderProducer::NativeDxil);
    kernels.push(g.metallib(&shader));

    let input = [
        0,
        0x8000_0000,
        1.0f32.to_bits(),
        (-1.0f32).to_bits(),
        f32::INFINITY.to_bits(),
        f32::NEG_INFINITY.to_bits(),
        0x7fc0_0001,
        0xffc0_0002,
    ];
    let expected = std::array::from_fn::<_, 8, _>(|lane| {
        let bits = input[lane];
        let less = (bits as i32) < lane as i32;
        let floating = if f32::from_bits(bits).is_nan() {
            1 << 11
        } else {
            1 << 12
        };
        // eq, uge, ule, sge and sle hold for identical integers.
        0x2a9 | (u32::from(less) << 10) | floating
    });
    dispatch(&g, kernels, 1, &input, &expected);
}

fn open_cases(exceptional: bool, mut run: impl FnMut(&[u8], &[u32], &[u32])) {
    let mut modes = [0., 1., 2., 1., 2., 0., 1., 2.];
    if exceptional {
        modes[3..].copy_from_slice(&[3., -1., 1.5, 99., -0.]);
    }
    let mut input = modes.map(f32::to_bits).to_vec();
    input.extend([10., -6., 17.].map(f32::to_bits));
    let expected = modes.map(|x| {
        let v = if x == 0. {
            5.
        } else if x == 1. {
            -3.
        } else if x == 2. {
            8.5
        } else {
            0.
        };
        f32::to_bits(v)
    });
    run(OPEN_SELECTOR, &input, &expected);

    let mut flags = [0, 1, 2, 5, 8, 9, 10, 13];
    if exceptional {
        flags[3] = 3;
        flags[7] = u32::MAX;
    }
    let mut input = flags.to_vec();
    input.extend((0..8).map(|n| ((n + 1) as f32 * 2.).to_bits()));
    let expected = std::array::from_fn::<_, 8, _>(|n| match flags[n] & 3 {
        1 => ((n + 1) as f32).to_bits(),
        3 => 0.0f32.to_bits(), // still a store, distinct from the sentinel
        _ => SENTINEL,
    });
    run(OPEN_FLAGS, &input, &expected);

    // Each bit selects the next incoming edge. The payload is reset on
    // every missing edge, but the sibling must copy the previous payload.
    // The flag selects one of two stores. The untouched word is observable.
    let masks = if exceptional {
        std::array::from_fn(|i| i as u32 | ((i as u32 & 1) << 3))
    } else {
        [7, 15, 7, 15, 7, 15, 7, 15]
    };
    let mut expected = [SENTINEL; 72];
    for (lane, &mask) in masks.iter().enumerate() {
        let (mut x, mut previous, mut high, mut flag) = (17, 204, 0x33, true);
        for i in 0..4 {
            let table = [0x4100_0000, 0x6200_0000];
            let value = x | (previous << 8) | (high << 16) | table[(x & 1) as usize];
            expected[8 * lane + 2 * i + usize::from(!flag)] = value;
            if i == 3 && flag && mask & 8 != 0 {
                expected[64 + lane] = 123;
            }
            previous = x;
            flag = mask & (1 << i) != 0;
            x = if flag { 32 + i as u32 } else { 0 };
            high = if flag { 0xa7 } else { 0 };
        }
    }
    run(EDGES, &masks, &expected);
}

fn native_cases(mut run: impl FnMut(&[u8], &[u32], &[u32])) {
    open_cases(true, &mut run);

    // The compatibility producer declines this binary64 program. Check
    // both products against exact CPU values, including each missing edge
    // separately and the case where both operands are missing.
    let selectors = [0u32, 5, 10, 1, 6, 7, 14, 15];
    let wide = [f64::from_bits(1f64.to_bits() + 1), -17.25, 0.125, 0.];
    let narrow = [6f32, -14., 31., 0.];
    let words = |x: f64| [x.to_bits() as u32, (x.to_bits() >> 32) as u32];
    let mut input = selectors.to_vec();
    input.extend(wide[..3].iter().copied().flat_map(words));
    input.extend(narrow[..3].iter().map(|x| x.to_bits()));
    let mut expected = vec![];
    for selector in selectors {
        expected.extend(words(wide[(selector & 3) as usize] * 2.));
        expected.push((narrow[(selector >> 2) as usize] * 0.5).to_bits());
    }
    run(PRECISION, &input, &expected);
}

#[test]
#[ignore = "requires physical Metal 4 and Xcode Metal tools"]
fn refined_selectors_and_disk_cache() {
    use crate::{BackendKind, CacheConfig, CompilerPolicy, ShaderPipeline, ShaderProducer};
    use std::{env, fs, process::Command};

    let g = Gpu::new();
    let rs = guard_root();
    let opts = CompileOptions::default();
    if BackendKind::from_env() == Some(BackendKind::CacheOnly) {
        let reader = ShaderPipeline::new(CacheConfig::from_env()).unwrap();
        assert_eq!(reader.backend(), BackendKind::CacheOnly);
        native_cases(|shader, input, expected| {
            let req = CompileRequest::new(shader, Some(&rs), &opts);
            let hit = reader.compile(&req).unwrap();
            assert_eq!(hit.producer, ShaderProducer::NativeDxil);
            assert_eq!(
                hit.native_bindings,
                Some(crate::translate_native(&req).unwrap().bindings)
            );
            dispatch(&g, [g.metallib(&hit)], 1, input, expected);
        });
        let miss = reader.compile(&CompileRequest::new(CARRY, Some(&rs), &opts));
        assert!(
            matches!(&miss, Err(crate::Error::Load(e)) if e.contains("precompiled shader cache miss")),
            "expected an uncached request to fail, got {miss:?}"
        );
        let stats = reader.stats();
        assert_eq!((stats.disk_hits, stats.compiles), (4, 0));
        eprintln!("Cold PHI readbacks passed with four hits, one miss and zero compiles");
        return;
    }

    let dir = env::temp_dir().join(format!("native-phi-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    let cache = dir.join("shaders");
    let writer = ShaderPipeline::with_policy(
        CacheConfig {
            disk_dir: Some(cache.clone()),
            memory_limit_bytes: 1 << 20,
        },
        BackendKind::InProcess,
        CompilerPolicy::Native,
    )
    .unwrap();
    native_cases(|shader, input, expected| {
        check(&g, shader, 1, input, expected, false);
        writer
            .compile(&CompileRequest::new(shader, Some(&rs), &opts))
            .unwrap();
    });
    drop(writer);

    // A fresh process cannot inherit compiler objects or memory cache hits.
    let child = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_BACKEND", "cache-only")
        .env("PORT_SHADER_CACHE", &cache)
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("AW2_SHADER_FINGERPRINT")
        .env("HOME", &empty)
        .env("PATH", &empty)
        .env("METAL_IRCONVERTER_DYLIB", empty.join("absent"))
        .output()
        .unwrap();
    let diagnostics = String::from_utf8_lossy(&child.stderr);
    eprint!("{diagnostics}");
    assert!(
        child.status.success() && diagnostics.contains("Cold PHI readbacks passed"),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires physical Metal 4 and the compatibility producer"]
fn compare_only_defined_selector_paths() {
    let g = Gpu::new();
    open_cases(false, |shader, input, expected| {
        check(&g, shader, 1, input, expected, true);
    });
}

fn run(reference: bool) {
    let g = Gpu::new();
    // All sixteen patterns of skip/define through four loop iterations.
    let mut input = vec![0; 64];
    input.extend([0, u32::MAX, 0x8123_4567, 71]);
    let mut expected = vec![];
    for lane in 0..16 {
        let mut sum = 13u32;
        for i in 0..4 {
            let key = if lane & (1 << i) != 0 { 64 + i } else { 0 };
            input[4 * lane + i] = key as u32;
            expected.push(key as u32);
            if key != 0 {
                sum = sum.wrapping_mul(31).wrapping_add(input[key]);
            }
        }
        expected.push(sum);
    }
    check(&g, CARRY, 2, &input, &expected, reference);

    let input = [0, 6, 0, 7, 8, 0, 0, u32::MAX, 0x8456_7123];
    let mut expected = vec![SENTINEL; 6 * 64];
    for (group, &key) in input[..6].iter().enumerate() {
        if key != 0 {
            for lane in 0..64 {
                expected[group * 64 + lane] = input[key as usize] ^ lane as u32;
            }
        }
    }
    check(&g, PUBLISH, 6, &input, &expected, reference);

    let input = [0, 1, 2, 3, u32::MAX, 0x8000_0002, 5, 0x40, 37, 99, 71, 0];
    let expected = input[..8]
        .iter()
        .map(|n| input[8 + (*n as usize & 3)])
        .collect::<Vec<_>>();
    check(&g, PICK, 1, &input, &expected, reference);

    let mut input = (0..8).collect::<Vec<u32>>();
    input.extend([7, 7, 5, 5, 7, 7, 5, 5]);
    let colors = [-2., 0., 0.5, 0.25, 2., 3., -0.25, 1.];
    input.extend(colors.map(f32::to_bits));
    let mut expected = vec![];
    for (lane, x) in colors.into_iter().enumerate() {
        expected.push(lane as u32);
        expected.push(if lane % 2 == 0 {
            (x * 0.5 + 0.25).clamp(0., 1.).to_bits()
        } else {
            19
        });
    }
    check(&g, TINT, 1, &input, &expected, reference);
}

#[test]
#[ignore = "requires physical Metal 4"]
fn native() {
    run(false);
}

#[test]
#[ignore = "requires physical Metal 4 and the compatibility producer"]
fn against_reference() {
    run(true);
}
