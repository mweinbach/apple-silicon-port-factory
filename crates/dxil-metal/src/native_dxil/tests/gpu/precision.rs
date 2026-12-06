//! Authored GPU oracles. Compare NaNs by class because payloads may differ.
//! Require exact bits for every other value, including signed zero.
use super::super::precision::{BINARY64, MINIMUM};
use super::*;
use crate::{BackendKind, CacheConfig, CompilerPolicy, ShaderPipeline, ShaderProducer};

fn run_words(g: &Gpu, k: &Kernel, input: &[u32], groups: u32) -> Vec<u32> {
    let rs = root(vec![super::super::storage::uav(0)]);
    let layout = rs.layout();
    let buffer = g.buffer(&bytes(input));
    let mut args = layout.new_argument_buffer();
    args.set_root_descriptor(layout, 0, buffer.gpuAddress());
    g.dispatch(k, &args.bytes, &[&buffer], &[], [groups, 1, 1]);
    read(&buffer)
}

fn double(words: &[u32]) -> f64 {
    f64::from_bits(u64::from(words[0]) | (u64::from(words[1]) << 32))
}

fn check_double(actual: f64, expected: f64, lane: usize) {
    if expected.is_nan() {
        assert!(actual.is_nan(), "lane {lane}");
    } else {
        assert_eq!(actual.to_bits(), expected.to_bits(), "lane {lane}");
    }
}

fn binary64(g: &Gpu, k: &Kernel) {
    const GUARD: u32 = 0xcdcd_cdcd;
    const N: usize = 32768;
    let edge = [
        0,
        1 << 63,
        1,
        3,
        0x000f_ffff_ffff_ffff,
        f64::MIN_POSITIVE.to_bits(),
        0.5f64.to_bits(),
        1f64.to_bits(),
        1f64.to_bits() + 1,
        (-2f64).to_bits(),
        f64::MAX.to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        f64::NAN.to_bits(),
        0x7ff0_0000_0000_0001,
        2f64.powi(-150).to_bits(),
        2f64.powi(-150).to_bits() + 1,
        f64::from(f32::MIN_POSITIVE).to_bits(),
        f64::from(f32::MAX).to_bits(),
        // Multiplication by 1 + 2^-52 crosses the binary32 midpoint
        // by less than half a binary64 ulp. The product rounds back to
        // the midpoint before the second tie rounds down to 1.0f.
        0x3ff0_0000_0fff_ffff,
        0x3ff0_0000_1000_0000,
        0x3ff0_0000_3000_0000,
    ];
    let singles = [
        0,
        1 << 31,
        1,
        0x007f_ffff,
        f32::MIN_POSITIVE.to_bits(),
        f32::MAX.to_bits(),
        f32::INFINITY.to_bits(),
        f32::NEG_INFINITY.to_bits(),
        f32::NAN.to_bits(),
        0x7f80_0001,
    ];
    let mut seed = 0xc379_f571_b481_b2d5u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut input = vec![GUARD; 12 * N + 7];
    for (lane, row) in input.chunks_exact_mut(12).enumerate() {
        let (a, b) = if lane < edge.len().pow(2) {
            (edge[lane / edge.len()], edge[lane % edge.len()])
        } else {
            (random(), random())
        };
        row[..4].copy_from_slice(&[a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32]);
        row[4] = singles
            .get(lane)
            .copied()
            .unwrap_or_else(|| random() as u32);
    }
    let result = run_words(g, k, &input, (N / 64) as u32);
    assert_eq!(&result[12 * N..], &[GUARD; 7]);
    for (lane, row) in result.chunks_exact(12).enumerate() {
        assert_eq!(&row[..5], &input[12 * lane..12 * lane + 5]);
        assert_eq!(row[11], GUARD);
        let product = double(row) * double(&row[2..]);
        check_double(double(&row[5..]), product, lane);
        if product.is_nan() {
            assert!(f32::from_bits(row[7]).is_nan());
        } else {
            assert_eq!(row[7], (product as f32).to_bits(), "narrow lane {lane}");
        }
        let sign = if lane & 1 == 0 { 1 << 31 } else { 0 };
        assert_eq!(row[8], sign | 0x3f80_0000 | ((lane as u32 >> 1) & 1));
        check_double(double(&row[9..]), f64::from(f32::from_bits(row[4])), lane);
    }
    eprintln!("checked {N} binary64 products, conversions, midpoint selects and guards");
}

fn minimum(g: &Gpu, k: &Kernel) {
    // Exact binary32 values. The low bits would be lost by rounding each
    // temporary to binary16. Other devices may choose that precision.
    const GROUPS: usize = 5;
    let mut input = vec![0xcdcd_cdcd; GROUPS * 64 * 4 + 7];
    let x = |id: usize| 4. + (id * 3 + 1) as f32 / 65536.;
    for id in 0..GROUPS * 64 {
        input[4 * id] = x(id).to_bits();
    }
    let mut expected = input.clone();
    for group in 0..GROUPS {
        let mut rows = [[0f32; 64]; 2];
        let mut carry = [0f32; 64];
        for lane in 0..64 {
            let f = x(group * 64 + lane);
            let bias = [-0.5, 0.25, 1.5, 0.125][lane % 4];
            let private = [f + bias, f - 0.25, f * 0.5, f];
            rows[0][lane] = f + private[lane % 4];
            rows[1][lane] = private[(lane + 2) % 4] * 0.25 + private[(lane + 1) % 4];
            carry[lane] = private[(lane + 3) % 4] * 0.25;
        }
        for lane in 0..64 {
            let i = 4 * (group * 64 + lane);
            let left = rows[0][lane ^ 32];
            let right = rows[1][63 - lane];
            expected[i + 1] = left.to_bits();
            expected[i + 2] = right.to_bits();
            expected[i + 3] = if left < 7.0 {
                input[i]
            } else {
                carry[lane].to_bits()
            };
        }
    }
    let actual = run_words(g, k, &input, GROUPS as u32);
    assert_eq!(actual.len(), expected.len());
    for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(*a, b, "minimum-precision word {i}");
    }
    eprintln!("checked 320 lanes of private storage and cross-SIMD exchange, inputs and guards");
}

const FLOAT_THRESHOLDS: &[u8] = include_bytes!("../../fixtures/float_thresholds.dxil");

fn float_thresholds(g: &Gpu, k: &Kernel) {
    // Each row observes the arithmetic and the decision or encoding it feeds.
    // The native regression targets on this device are separately rounded
    // products in both scalar arithmetic and dot2, and the nearest sqrt.
    // Other implementations can make different precision choices.
    const STRIDE: usize = 14;
    let e = 1.0f32 / 16384.0;
    let planes = [
        // Rounding 4097² before the subtraction gives 2. Fusing gives 3.
        ([4097., 4097., -16785406., 4.], 0x4000),
        // Separate operations give 1. Fusing gives its predecessor, which
        // truncates to the lower half word checked directly in the next row.
        ([1. + 12. * e, 1. - e, -11. * e, 1.], 0x3c00),
        ([f32::from_bits(0x3f7f_ffff), 1., 0., 1.], 0x3bff),
        // One float step above the nearest sqrt(51) changes the plane test.
        ([f32::from_bits(0x40e4_8696), 1., 0., 51.], 0x4724),
    ];
    let mut words = vec![0xcdcd_cdcd; 32 * STRIDE + 7];
    let mut expected = words.clone();
    for lane in 0..32 {
        let (p, half) = planes[lane / 8];
        // Exercise both sides of the signed 16-bit wrap for both signs.
        // At 0x3f804100, moving the scale into the numerator changes
        // the truncated positive value from 32768 to 32767.
        let x = f32::from_bits(0x3f80_40fe + (lane % 4) as u32);
        let x = if lane & 4 == 0 { x } else { -x };
        let y = f32::from_bits(0x3f80_4000);
        let i = lane * STRIDE;
        words[i..i + 4].copy_from_slice(&p.map(f32::to_bits));
        words[i + 4..i + 6].copy_from_slice(&[x.to_bits(), y.to_bits()]);
        let distance = p[0] * p[1] + p[2];
        let radius = p[3].sqrt();
        let value = (x / y) * 32767.;
        expected[i..i + 6].copy_from_slice(&words[i..i + 6]);
        expected[i + 6..i + STRIDE].copy_from_slice(&[
            distance.to_bits(),
            radius.to_bits(),
            u32::from(distance <= radius),
            value.to_bits(),
            (value as i32 as u32) & 0xffff,
            half,
            // The same projection expressed with a precise dot2 intrinsic.
            distance.to_bits(),
            u32::from(distance <= radius),
        ]);
    }
    let got = run_words(g, k, &words, 1);
    assert_eq!(got.len(), expected.len());
    for (i, (a, b)) in got.iter().zip(&expected).enumerate() {
        assert_eq!(
            a,
            b,
            "float threshold lane {}, word {}",
            i / STRIDE,
            i % STRIDE
        );
    }
    eprintln!("checked 32 lanes of plane comparisons, signed packing, half conversion and guards");
}

const AFFINE_ROUND: &[u8] = include_bytes!("../../fixtures/affine_round.dxil");

fn affine_round(g: &Gpu, k: &Kernel) {
    // A translation cancels the largest product. The two orders retain
    // different small terms. Interpolation moves those terms across a
    // signed nearest-even packing boundary, including ties on either side.
    const STRIDE: usize = 16;
    let mut input = vec![0xcdcd_cdcd; 32 * STRIDE + 7];
    let mut expected = input.clone();
    let mut distinct = 0;
    let mut ties = 0;
    for lane in 0..32 {
        let sign = if lane & 1 == 0 { 1.0f32 } else { -1.0f32 };
        let base = sign * 4096.0;
        let point = [base, sign / 8192.0, sign / 16384.0, sign / 16.0];
        let axis = [1.0, 1.0, 1.0 + (lane >> 3) as f32, -base];
        let alpha = [0.0f32, 0.25, 0.5, 0.75][(lane >> 1) & 3];
        let scale = 8192.0f32;
        let i = lane * STRIDE;
        input[i..i + 4].copy_from_slice(&point.map(f32::to_bits));
        input[i + 4..i + 8].copy_from_slice(&axis.map(f32::to_bits));
        input[i + 8..i + 10].copy_from_slice(&[alpha.to_bits(), scale.to_bits()]);
        let x = point[0] * axis[0];
        let y = point[1] * axis[1];
        let z = point[2] * axis[2];
        let a = ((x + y) + z) + axis[3];
        let b = ((axis[3] + x) + y) + z;
        let [p, q] = [a, b].map(|v| (v + (point[3] - v) * alpha) * scale);
        let packed = [p, q].map(|v| v.round_ties_even() as i32 as u32 & 65535);
        distinct += usize::from(packed[0] != packed[1]);
        ties += usize::from(q.fract().abs() == 0.5);
        expected[i..i + 10].copy_from_slice(&input[i..i + 10]);
        expected[i + 10..i + 14].copy_from_slice(&[a, b, p, q].map(f32::to_bits));
        expected[i + 14..i + 16].copy_from_slice(&packed);
    }
    assert!(distinct > 0 && ties > 0);
    let actual = run_words(g, k, &input, 1);
    assert_eq!(actual.len(), expected.len());
    for (i, (x, y)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(x, y, "affine lane {} word {}", i / STRIDE, i % STRIDE);
    }
    eprintln!("checked 32 affine rows with {distinct} distinct encodings and {ties} ties");
}

type Oracle = fn(&Gpu, &Kernel);
const CASES: &[(&[u8], Oracle)] = &[
    (BINARY64, binary64),
    (MINIMUM, minimum),
    (FLOAT_THRESHOLDS, float_thresholds),
    (AFFINE_ROUND, affine_round),
];

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn both_native_modes() {
    let g = Gpu::new();
    let rs = root(vec![super::super::storage::uav(0)]);
    for &(dxil, check) in CASES {
        for k in g.kernels(dxil, &rs, false) {
            check(&g, &k);
        }
    }
}

#[test]
#[ignore = "requires the macOS and iPhoneOS Metal toolchains"]
fn offline_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = root(vec![super::super::storage::uav(0)]);
    let options = CompileOptions::default();
    for target in [MetalTarget::macos(26, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for &(dxil, _) in CASES {
            let req = CompileRequest::new(dxil, Some(&rs), &options);
            for translate in [translate, translate_unoptimized] {
                let t = translate(&req).unwrap();
                assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
            }
        }
        eprintln!("both modes compiled for {target:?}");
    }
}

#[test]
#[ignore = "requires macOS Metal tools and a physical Metal 4 device"]
fn cached_precision() {
    let player = std::env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only");
    let dir = if player {
        std::path::PathBuf::from(std::env::var_os("PORT_SHADER_CACHE").unwrap())
    } else {
        let dir = std::env::temp_dir().join(format!("precision-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    };
    let backend = if player {
        BackendKind::CacheOnly
    } else {
        BackendKind::InProcess
    };
    let p = ShaderPipeline::with_policy(
        CacheConfig {
            disk_dir: Some(dir.clone()),
            memory_limit_bytes: 1 << 20,
        },
        backend,
        CompilerPolicy::Native,
    )
    .unwrap();
    let g = Gpu::new();
    let rs = root(vec![super::super::storage::uav(0)]);
    let opts = CompileOptions {
        min_macos: None,
        ..Default::default()
    };
    for &(dxil, check) in CASES {
        let req = CompileRequest::new(dxil, Some(&rs), &opts);
        let s = p.compile(&req).unwrap();
        assert_eq!(s.producer, ShaderProducer::NativeDxil);
        assert_eq!(s.key, req.cache_key(p.converter_fingerprint()));
        // The player uses only the serialized contract. Check it against
        // the authored root layout without invoking the translator again.
        let Some(crate::native::NativeBindings::Dxil(access)) = &s.native_bindings else {
            panic!("missing DXIL binding contract");
        };
        let [a] = access.as_slice() else {
            panic!("expected a single raw UAV");
        };
        assert_eq!((a.class, a.space, a.register), (Class::Uav, 0, 0));
        assert_eq!(a.kind, ResourceKind::Raw);
        assert_eq!(a.binding, Binding::Root { offset: 0 });
        assert!(a.read && a.write);
        check(&g, &g.metallib(&s));
        if player {
            let other = CompileOptions {
                metal_function_name: Some("absent".into()),
                ..opts.clone()
            };
            assert!(matches!(
                p.compile(&CompileRequest::new(dxil, Some(&rs), &other)),
                Err(crate::Error::Load(_))
            ));
        }
    }
    let stats = p.stats();
    eprintln!(
        "{backend:?} disk hits {}, compiles {}",
        stats.disk_hits, stats.compiles
    );
    if player {
        assert_eq!(stats.disk_hits as usize, CASES.len());
        assert_eq!(stats.compiles, 0);
        return;
    }
    assert_eq!(stats.compiles as usize, CASES.len());
    drop(p);
    let home = dir.join("empty");
    std::fs::create_dir(&home).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "native_dxil::tests::gpu::precision::cached_precision",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("HOME", &home)
        .env("PATH", &home)
        .env("METAL_IRCONVERTER_DYLIB", home.join("missing"))
        .env("PORT_SHADERD", home.join("missing"))
        .env("PORT_NATIVE_DXIL_ASSERT_NO_CONVERTER", "1")
        .env("PORT_SHADER_BACKEND", "cache-only")
        .env("PORT_SHADER_CACHE", &dir)
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_TARGET", "unavailable")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("AW2_SHADER_FINGERPRINT")
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::remove_dir_all(dir).unwrap();
}
