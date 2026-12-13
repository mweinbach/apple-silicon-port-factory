use super::*;

const FUSED: Passes = Passes {
    plane_fma: true,
    ..RGB_WORDS
};

fn blend([a, b, c, d]: [f32; 4], x: u32, y: u32) -> (u32, u32) {
    let weights = [(256 - x) * (256 - y), x * (256 - y), (256 - x) * y, x * y];
    // These cases have at most 17 magnitude bits in a common scale.
    // The 16 weight bits and all intermediate sums fit binary64.
    let exact = [a, b, c, d]
        .into_iter()
        .zip(weights)
        .map(|(t, w)| f64::from(t) * f64::from(w))
        .sum::<f64>()
        / 65536.;
    let expected = if [a, b, c, d]
        .into_iter()
        .zip(weights)
        .all(|(t, w)| w == 0 || t.to_bits() == 0x8000_0000)
    {
        0x8000_0000
    } else {
        (exact as f32).to_bits()
    };
    let b = if x == 0 { a } else { b };
    let c = if y == 0 { a } else { c };
    let d = if x == 0 || y == 0 { a } else { d };
    let fx = x as f32 / 256.;
    let fy = y as f32 / 256.;
    let u = (b - a).mul_add(fx, a);
    let v = (d - c).mul_add(fx, c);
    let sign = a.to_bits() & b.to_bits() & c.to_bits() & d.to_bits() & 0x8000_0000;
    let result = (v - u).mul_add(fy, u).to_bits() | sign;
    (expected, result)
}

#[test]
fn require_an_exact_difference_between_rows() {
    for texels in [
        [-32736., -1024., 32736., 1024.],
        [64., 127., 65024., 512.],
        [0., 0., -0., -0.],
        [-0., -0., 0., 0.],
        [-1., 1., 1., -1.],
    ] {
        for x in 0..256 {
            for y in 0..256 {
                let (exact, rounded) = blend(texels, x, y);
                assert_eq!(rounded, exact);
            }
        }
    }
    assert_eq!(blend([-0.; 4], 4, 32).1, (-0.0f32).to_bits());
    // One extra bit of exponent spread on either side of the live tag
    // can lose precision in the difference before the final FMA.
    assert_eq!(
        blend([-34592., -1423., 51840., 63328.], 159, 98),
        (0x4659_d586, 0x4659_d584)
    );
    assert_eq!(
        blend([71., 68608., 119808., 86016.].map(|v| v * 0.25), 103, 184),
        (0x46a4_49b8, 0x46a4_49b7)
    );
}

#[test]
fn share_only_explicit_packed_planes_with_a_live_format_check() {
    assert!(!Passes::NONE.plane_fma);
    assert_eq!(
        Passes::default().plane_fma,
        cfg!(feature = "experimental-plane-fma")
    );
    let opts = CompileOptions::default();
    let rs = image_root(3);
    let req = CompileRequest::new(LAYERS, Some(&rs), &opts);
    let baseline = translate_unoptimized(&req).unwrap();
    assert_eq!(
        translate_with_passes(
            &req,
            Passes {
                plane_fma: true,
                ..Passes::NONE
            }
        )
        .unwrap(),
        baseline
    );
    let mut before = translate_with_passes(&req, RGB_WORDS).unwrap();
    assert!(!before.msl.contains("pf_plane_weights("));
    let mut after = translate_with_passes(
        &req,
        Passes {
            rgb_split: true,
            ..FUSED
        },
    )
    .unwrap();
    assert_eq!(after.msl.matches("return pf_plane_spatial(").count(), 1);
    assert!(after.msl.contains("read_texel, (pf_image & 255u) == 26u)"));
    assert!(after.msl.contains("rgb ? 9u : 4u"));
    assert!(after.msl.contains("PFPlaneSum sum = {};"));
    assert_eq!(after.optimizations.len(), 1);
    assert_eq!(after.optimizations[0].pass, "plane_fma");
    for t in [&mut before, &mut after] {
        t.msl.clear();
        t.optimizations.clear();
    }
    assert_eq!(before, after);
    let rs = image_root(1);
    let cube = CompileRequest::new(CUBES, Some(&rs), &opts);
    assert_eq!(
        translate_with_passes(&cube, FUSED).unwrap(),
        translate_with_passes(&cube, RGB_WORDS).unwrap()
    );
    assert_eq!(shapes(FUSED), shapes(RGB_WORDS));
    let mut ir = imported(LAYERS);
    ir.disable_optimizations = true;
    let rs = image_root(3);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    assert!(link_access(&mut ir, Some(&rs), &mut plan, Some(FUSED))
        .unwrap()
        .is_empty());
    assert!(!plan.plane_fma);
}

#[test]
#[ignore = "needs offline Apple Metal toolchains"]
fn compile_checked_plane_rows_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = image_root(3);
    let req = CompileRequest::new(LAYERS, Some(&rs), &opts);
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for words in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    plane_words: words,
                    fixed_axis: words,
                    direct_zero_lod: words,
                    ..FUSED
                },
            )
            .unwrap();
            assert!(t.msl.contains("return pf_plane_spatial("));
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
