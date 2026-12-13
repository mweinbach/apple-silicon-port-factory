//! Read the real reducer and its decision independently. The reference
//! uses one 60-bit numerator, with no float subtractions or plane rounding.
use super::*;

type Input = [[u32; 4]; 9];
const INF: u32 = f32::INFINITY.to_bits();
const NAN: u32 = 0x7fc0_0000;
const ONE: u32 = 1.0f32.to_bits();

const PROBE: &str = r#"
struct Probe { device const uint4* input; device uint4* output; };
struct Axis { int2 p; uint f; };
kernel void probe(constant Probe& root [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    device const uint4* data = root.input + 9*i;
    uint4 q = data[0];
    Axis x{int2(0,1), q.x}, y{int2(0,1), q.y}, z{int2(0,1), q.z};
    auto read_texel = [&](uint3 p) {
        uint slot = 1 + p.x + 2*p.y + 4*p.z;
        uint4 v = data[slot];
        return as_type<float4>(v);
    };
    auto value = pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(-2), read_texel);
    auto route = tag::pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(-2), read_texel);
    root.output[1 + 2*i] = as_type<uint4>(value);
    root.output[2 + 2*i] = uint4(uint(route.x), q.w, i, ~i);
}
"#;

fn input(i: u32) -> Input {
    let mut state = i ^ 0x7414_d91b;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state >> 8
    };
    let mut f = || match next() & 7 {
        0 => 0,
        1 => 1,
        2 => 128,
        3 => 255,
        _ => next() & 255,
    };
    let mut q = [[0; 4]; 9];
    q[0] = [f(), f(), f(), i];
    let center = next() % 30;
    let pack = |units: u64| (units as f32 * f32::from_bits((127 - 20) << 23)).to_bits();
    for t in &mut q[1..] {
        for (c, v) in t[..3].iter_mut().enumerate() {
            let e = match i % 4 {
                0 => next() % 30,
                1 => (center + next() % 6).min(29),
                _ => (center + next() % 2).min(29),
            };
            let mut m = (if e == 0 { 0 } else { 64 }) | (next() & 127);
            if c == 2 {
                m &= !1;
            }
            *v = pack(u64::from(m) << e);
        }
        t[3] = ONE;
    }
    match i & 31 {
        0 => {
            q[0] = [1, 1, 1, i];
            for (v, m) in q[1..].iter_mut().zip([256, 512, 1, 2, 0, 0, 0, 0]) {
                v[0] = pack(m);
            }
        }
        1 => {
            q[1][1] = INF;
            q[2][1] = NAN;
        }
        2 => {
            q[1][2] = NAN;
            q[2][2] = INF;
        }
        3 => {
            q[0] = [0, 0, 0, i];
            q[8] = [NAN, INF, NAN, ONE];
        }
        4 => {
            q[1..].fill([0, 0, 0, ONE]);
        }
        _ => {}
    }
    q
}

fn expected(q: &Input) -> ([u32; 4], bool) {
    let [x, y, z, _] = q[0];
    let mut fast = true;
    let values = std::array::from_fn(|c| {
        let mut planes = [0u64; 2];
        let mut low = u32::MAX;
        let mut high = 0;
        for i in 0..8 {
            let wx = if i & 1 == 0 { 256 - x } else { x };
            let wy = if i & 2 == 0 { 256 - y } else { y };
            // Empty positions alias the first tap without a load.
            let index = if wx * wy == 0 || (i >= 4 && z == 0) {
                1
            } else {
                i + 1
            };
            let bits = q[index][c];
            low = low.min(bits);
            high = high.max(bits);
            if bits < INF {
                let units = (f64::from(f32::from_bits(bits)) * 1048576.0) as u64;
                planes[i / 4] += units * u64::from(wx * wy);
            }
        }
        if high >= INF {
            fast = false;
            return if high > INF { NAN } else { INF };
        }
        // A plane numerator counts units of 2^-36. The first excluded
        // raw exponent is p+1, or 2^(p-90) numerator units.
        let p = (low >> 23).max(113) + 1 + (x | 256).trailing_zeros() + (y | 256).trailing_zeros();
        fast &= planes.iter().all(|&v| v < (1u64 << (p.min(142) - 90)));
        let n = planes[0] * u64::from(256 - z) + planes[1] * u64::from(z);
        (n as f32 * f32::from_bits((127 - 44) << 23)).to_bits()
    });
    (values, fast)
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn projected_planes_match_exact_sums_and_reject_rounded_boundaries() {
    check_planes(
        include_str!(concat!(
            env!("OUT_DIR"),
            "/volume_weights_fma_planes_projected.metal"
        )),
        true,
    );
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn exact_unscaled_fractions_with_and_without_projection() {
    check_planes(
        include_str!(concat!(
            env!("OUT_DIR"),
            "/volume_weights_planes_unscaled.metal"
        )),
        false,
    );
    check_planes(
        include_str!(concat!(
            env!("OUT_DIR"),
            "/volume_weights_fma_planes_projected_unscaled.metal"
        )),
        true,
    );
}

fn check_planes(header: &str, projected: bool) {
    let g = Gpu::new();
    let rgb = include_str!(concat!(env!("OUT_DIR"), "/rgb_fold.metal"));
    let tagged = header
        .replace(
            "return float4(n) * as_type<float4>((p - 31u) << 23);",
            "(void)n; return float4(1.0f);",
        )
        .replace("return pf_packed_result(sum);", "return float4(0.0f);");
    assert_eq!(
        tagged.matches("return float4(1.0f);").count(),
        usize::from(projected)
    );
    assert_eq!(tagged.matches("return float4(0.0f);").count(), 1);
    let k=g.probe(format!(
        "#include <metal_stdlib>\nusing namespace metal;\n{rgb}\n{header}\nnamespace tag {{\n{tagged}\n}}\n{PROBE}"
    ));
    const N: u32 = 32768;
    let cases: Vec<_> = (0..N).map(input).collect();
    let inputs = g.buffer(&bytes(cases.as_flattened().as_flattened()));
    let result = g.buffer(&vec![0xae; (2 * N as usize + 2) * 16]);
    let root: Vec<_> = [inputs.gpuAddress(), result.gpuAddress()]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .collect();
    g.dispatch(&k, &root, &[&inputs, &result], &[], [N / 32, 1, 1]);
    let got = read(&result);
    assert_eq!(&got[..4], &[0xaeaeaeae; 4]);
    assert_eq!(&got[got.len() - 4..], &[0xaeaeaeae; 4]);
    let mut admitted = 0;
    for (i, q) in cases.iter().enumerate() {
        let (value, fast) = expected(q);
        admitted += u32::from(projected && fast);
        let j = 4 + 8 * i;
        assert_eq!(&got[j..j + 4], &value, "value {i} {q:?}");
        assert_eq!(
            &got[j + 4..j + 8],
            &[
                u32::from(projected && fast),
                i as u32,
                i as u32,
                !(i as u32)
            ],
            "guard {i} {q:?}"
        );
        if i & 31 == 0 {
            assert!(!fast);
            assert_eq!(value[0], 0x397f0001);
        }
    }
    assert_eq!(admitted > 0, projected);
    assert!(admitted < N);
    eprintln!("{N} checked volume footprints, {admitted} projected blends");
}
