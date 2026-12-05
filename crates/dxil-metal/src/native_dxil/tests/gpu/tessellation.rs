//! Exercise the same fixed-function MSL used between hull and domain. The
//! optional external CPU reference reports the first differing primitive.
//! The digest keeps the full comparison reproducible without third-party code.
use super::*;
use std::{
    io::Write,
    process::{Command, Stdio},
};

const PROBE: &str = r#"
struct Probe { constant uint* cases; device uint* result; };
kernel void probe(constant Probe& root [[buffer(2)]], uint2 id [[thread_position_in_grid]]) {
    constant uint* c = root.cases + id.y * 9;
    float f[6];
    for (uint j = 0; j < 6; ++j) f[j] = as_type<float>(c[3 + j]);
    PFPattern pattern = pf_pattern(c[0], c[1], c[2], 64.0f, f);
    device uint* out = root.result + id.y * (2 + 8192 * 6);
    if (!id.x) out[0] = pattern.count;
    if (pattern.count > 8192 || id.x >= pattern.count) return;
    PFPrimitive p = pf_primitive(&pattern, id.x);
    uint width = min(3u, c[2]);
    for (uint i = 0; i < width; ++i) {
        out[1 + 2 * (width * id.x + i)] = p.v[i].x;
        out[2 + 2 * (width * id.x + i)] = p.v[i].y;
    }
}
"#;

fn cases() -> Vec<[u32; 9]> {
    let mut cases = vec![];
    let mut seed = 0x45ab913u32;
    for domain in 1..=3 {
        for mode in 1..=4 {
            let mut add = |f: [f32; 6]| {
                for topology in 1..=4 {
                    if topology != 1 && (topology == 2) != (domain == 1) {
                        continue;
                    }
                    let [a, b, c, d, u, v] = f.map(f32::to_bits);
                    cases.push([domain, mode, topology, a, b, c, d, u, v]);
                }
            };
            for n in [
                1.,
                1.0 + 1. / 131072.,
                1.0 + 1. / 65536.,
                2.,
                3.,
                4.5,
                63.,
                64.,
                128.,
            ] {
                add([n; 6]);
            }
            add([2., 1., 3., 4., 1., 1.]);
            add([2., 64., 3., 1., 63., 2.]);
            add([1., 2., 3., 4., f32::NAN, -1.]);
            add([1., f32::INFINITY, 1., 1., 2., 63.]);
            for culled in [0., -0., -1., f32::NAN] {
                for i in 0..=domain {
                    let mut f = [2.; 6];
                    f[i as usize] = culled;
                    add(f);
                }
            }
            // Across all half-edge cut levels, including mixed parity and
            // one-cell centre strips. Perturb points around fixed-point ties.
            for n in 1..=64 {
                let mut f = [0.; 6];
                for x in &mut f {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *x = 0.25 + (seed >> 9) as f32 / 131072.;
                }
                f[0] = n as f32;
                if n % 3 == 0 {
                    f[4] = 1.;
                }
                if n % 5 == 0 {
                    f[5] = 1.;
                }
                add(f);
            }
        }
    }
    cases
}

fn oracle(input: &[u8]) -> Option<Vec<u32>> {
    let exe = std::env::var_os("PORT_TESS_REFERENCE")?;
    let mut child = Command::new(exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Drain the reply concurrently. Both pipes can fill on large cases.
    let mut stdin = child.stdin.take().unwrap();
    let out = std::thread::scope(|s| {
        s.spawn(move || stdin.write_all(input).unwrap());
        child.wait_with_output().unwrap()
    });
    assert!(out.status.success());
    assert_eq!(out.stdout.len() % 4, 0);
    Some(
        out.stdout
            .chunks_exact(4)
            .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
            .collect(),
    )
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn tessellation_pattern_against_d3d() {
    let g = Gpu::new();
    let source = concat!(
        "#include <metal_stdlib>\nusing namespace metal;\n",
        include_str!("../../tessellation/pattern.metal")
    );
    let k = g.native(&Translation {
        group_refinements: vec![],
        msl: format!("{source}\n{PROBE}"),
        source_entry: "probe".into(),
        phi_refinements: vec![],
        optimizations: vec![],
        fragment_gradients: vec![],
        access: vec![],
        uav_ordering: Default::default(),
        reflection: ShaderReflection {
            stage: ShaderStage::Compute,
            function_name: "probe".into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: StageInfo::Compute {
                threadgroup_size: [32, 1, 1],
            },
            json: String::new(),
        },
    });
    let cases = cases();
    let mut digest = crate::hash::KeyHasher::new("D3D11.3 tessellator indexed UVs");
    let mut primitives = 0;
    const WORDS: usize = 2 + 8192 * 6;
    for batch in cases.chunks(32) {
        let data = bytes(batch.as_flattened());
        let inputs = g.buffer(&data);
        let output = g.buffer(&vec![255; 4 * WORDS * batch.len()]);
        let root: Vec<u8> = [inputs.gpuAddress(), output.gpuAddress()]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        g.dispatch(
            &k,
            &root,
            &[&inputs, &output],
            &[],
            [256, batch.len() as u32, 1],
        );
        let reference = oracle(&data);
        let mut rest = reference.as_deref().unwrap_or_default();
        for (c, row) in batch.iter().zip(read(&output).chunks_exact(WORDS)) {
            let state = &c[..3];
            let factors: Vec<_> = c[3..].iter().copied().map(f32::from_bits).collect();
            let width = c[2].min(3) as usize * 2;
            assert!(row[0] <= 8192, "{state:?} {factors:?}: count {}", row[0]);
            primitives += row[0];
            let len = 1 + row[0] as usize * width;
            assert!(row[len..].iter().all(|&x| x == u32::MAX), "overrun");
            assert!(
                row[1..len].iter().all(|&x| x <= 65536),
                "{state:?} {factors:?}: invalid UV"
            );
            if reference.is_some() {
                assert_eq!(row[0], rest[0], "{state:?} {factors:?}: count");
                for (i, (a, b)) in row[1..len]
                    .chunks_exact(width)
                    .zip(rest[1..len].chunks_exact(width))
                    .enumerate()
                {
                    assert_eq!(a, b, "{state:?} {factors:?}: primitive {i}");
                }
                rest = &rest[len..];
            }
            digest.bytes(&bytes(&row[..len]));
        }
        assert!(rest.is_empty());
    }
    let hash = digest.finish();
    eprintln!(
        "{} cases, {primitives} primitives, reference digest {hash:032x}",
        cases.len()
    );
    assert_eq!((cases.len(), primitives), (2864, 2_769_529));
    assert_eq!(hash, 0xb821e8415609c6f9896ec274ac7a01c4);
}
