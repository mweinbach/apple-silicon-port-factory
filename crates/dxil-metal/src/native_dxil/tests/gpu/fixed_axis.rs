//! Addressing must choose the same texels before it is safe to optimize the sum.
//! Read both indices, even when a zero weight makes one neighbor dormant.
use super::*;

const PROBE: &str = r#"
struct Probe { device const uint4* cases; device uint4* result; };
kernel void probe(constant Probe& root [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    uint4 q = root.cases[i];
    float u = as_type<float>(q.x);
    int n = int(q.y), offset = as_type<int>(q.z);
    uint encoded = q.w >> 1;
    bool linear = bool(q.w & 1u);
    auto a = original::pf_axis(u, n, offset, encoded, linear);
    auto b = fused::pf_axis(u, n, offset, encoded, linear);
    auto c = compact::pf_axis(u, n, offset, encoded, linear);
    root.result[1 + 3*i] = uint4(as_type<uint2>(a.p), a.f, i);
    root.result[2 + 3*i] = uint4(as_type<uint2>(b.p), b.f, i);
    root.result[3 + 3*i] = uint4(as_type<uint2>(c.p), c.f, i);
}
"#;

fn header(s: &str) -> &str {
    s.split_once("template<class Read>").unwrap().0
}

fn index(i: i32, n: i32, mode: u32) -> i32 {
    match mode {
        1 => i.rem_euclid(n),
        2 => {
            let p = i.rem_euclid(n * 2);
            p.min(2 * n - 1 - p)
        }
        3 => i.clamp(0, n - 1),
        4 => {
            if (0..n).contains(&i) {
                i
            } else {
                -1
            }
        }
        5 => ((2 * i + 1).abs() / 2).min(n - 1),
        _ => unreachable!(),
    }
}

/// The product of the input binary32 and the integer extent has at most
/// 38 significant bits. Remove complete periods before scaling. The shift
/// is an even number of fixed units so it may follow ties-to-even rounding.
fn reference([bits, n, offset, state]: [u32; 4], pre_round: bool) -> [u32; 3] {
    let linear = state & 1 != 0;
    let mode = (state >> 1 & 7) ^ 3;
    let n = n as i32;
    let u = f64::from(f32::from_bits(bits));
    let u = if mode <= 2 {
        let period = f64::from(mode);
        u - (u / period).round_ties_even() * period
    } else {
        u.clamp(-10., 10.)
    };
    let scaled = u * f64::from(n * 256);
    let scaled = if pre_round {
        f64::from(scaled as f32)
    } else {
        scaled
    };
    let fixed = if scaled.is_nan() {
        0
    } else {
        scaled.round_ties_even() as i32 - if linear { 128 } else { 0 }
    };
    let i = fixed.div_euclid(256) + offset as i32;
    let a = index(i, n, mode);
    let mut b = index(i + 1, n, mode);
    let weight = if linear {
        fixed.rem_euclid(256) as u32
    } else {
        0
    };
    if weight == 0 && !(0..n - 1).contains(&i) {
        b = a;
    }
    [a as u32, b as u32, if a == b { 0 } else { weight }]
}

fn case(id: u32) -> [u32; 4] {
    let series = id / 16384;
    let slot = series / 10;
    // Exercise the edges of the fused rounding interval and the
    // arithmetic fallback beyond the largest normal D3D width.
    let n = match slot {
        36 => 16384,
        37 => 16385,
        38 => 32768,
        39 => 1,
        _ => id % 16384 + 1,
    };
    let mode = series % 5 + 1;
    let linear = series / 5 % 2;
    let bits = id.wrapping_mul(0x9e3779b1).rotate_left(9);
    let offset = if (16..32).contains(&slot) {
        (bits & 15) as i32 - 8
    } else {
        0
    };
    let point = (bits % n) as i32 - offset;
    let frac = f64::from((bits >> 16 & 255) + 128 * linear) + 0.5;
    let tie = ((f64::from(point) + frac / 256.) / f64::from(n)) as f32;
    let u = if slot >= 32 {
        let delta = (f64::from(bits % 1025) - 512.5) / (256. * f64::from(n));
        let edge = (1. + delta) as f32;
        let edge = match (bits >> 12) % 3 {
            0 => edge.next_down(),
            1 => edge.next_up(),
            _ => edge,
        };
        if bits & 0x400000 != 0 {
            edge
        } else {
            -edge
        }
    } else {
        match slot % 16 {
            0 => 0.,
            1 => 1.,
            2 => -1.,
            3 => f32::INFINITY,
            4 => f32::NEG_INFINITY,
            5 => f32::from_bits(0x7fc00000 | (bits & 0x3fffff)),
            6 => f32::from_bits(bits),
            7 => f32::from_bits(bits & 0x807fffff),
            8 => tie,
            9 => tie.next_down(),
            10 => tie.next_up(),
            11 => -tie,
            12 => 1.0 + tie,
            13 => -2.0 + tie,
            14 => -0.0,
            _ => f32::MAX,
        }
    };
    [
        u.to_bits(),
        n,
        offset as u32,
        (bits & !15) | (mode ^ 3) << 1 | linear,
    ]
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn fixed_axis_matches_independent_addressing() {
    let g = Gpu::new();
    let original = header(packed_filter::PACKED_MSL);
    let fused = header(packed_filter::PACKED_AXIS);
    assert_ne!(original, fused);
    assert_eq!(fused, header(packed_filter::PACKED_RGB_AXIS));
    let compact = header(packed_filter::PACKED_ZERO_AXIS);
    assert_ne!(fused, compact);
    assert_eq!(compact, header(packed_filter::PACKED_RGB_ZERO_AXIS));
    let k = g.probe(format!(
        "#include <metal_stdlib>\nusing namespace metal;\nnamespace original {{\n{original}\n}}\nnamespace fused {{\n{fused}\n}}\nnamespace compact {{\n{compact}\n}}\n{PROBE}"
    ));
    const BATCH: u32 = 65536;
    const TOTAL: u32 = 16384 * 10 * 40;
    let mut disagreements = 0;
    for start in (0..TOTAL).step_by(BATCH as usize) {
        let cases: Vec<_> = (start..start + BATCH).map(case).collect();
        let inputs = g.buffer(&bytes(cases.as_flattened()));
        let output = g.buffer(&vec![0xae; (BATCH as usize * 3 + 2) * 16]);
        let root: Vec<_> = [inputs.gpuAddress(), output.gpuAddress()]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        g.dispatch(&k, &root, &[&inputs, &output], &[], [BATCH / 32, 1, 1]);
        let got = read(&output);
        assert_eq!(&got[..4], &[0xaeaeaeae; 4]);
        assert_eq!(&got[got.len() - 4..], &[0xaeaeaeae; 4]);
        for (i, &q) in cases.iter().enumerate() {
            let [a, b, f] = reference(q, false);
            if [a, b, f] != reference(q, true) {
                disagreements += 1;
            }
            let want = [a, b, f, i as u32];
            for j in [4 + 12 * i, 8 + 12 * i, 12 + 12 * i] {
                assert_eq!(&got[j..j + 4], &want, "input {q:?}, output {j}");
            }
        }
    }
    assert!(
        disagreements > 0,
        "did not catch rounding the product too early"
    );
    eprintln!("{TOTAL} packed axes, {disagreements} pre-rounded controls differed");
}
