use super::*;

const SPLIT: Passes = Passes {
    rgb_split: true,
    ..RGB_WORDS
};

#[test]
fn exact_spatial_products_and_fraction_carries() {
    // 2^-20 units: smallest packed value, middle exponent, largest
    // value, a mapped constant, and values just below and above one.
    let units = [
        1u64,
        2,
        63,
        64,
        127,
        127 << 13,
        1 << 20,
        65 << 14,
        127 << 29,
        0,
    ];
    let mut carries = 0;
    for corner in [false, true] {
        for x in 0..256u32 {
            for y in 0..256u32 {
                let (a, b) = (256 - x, 256 - y);
                let weights = if corner {
                    let k = x * y;
                    [3 * a * b + k, 3 * x * b + k, 3 * a * y + k, 0]
                } else {
                    [a * b, x * b, a * y, x * y]
                };
                assert_eq!(
                    weights.iter().sum::<u32>(),
                    if corner { 196608 } else { 65536 }
                );
                let mut whole = 0u32;
                let mut fraction = 0.0f32;
                let mut expected = 0u64;
                for (i, w) in weights.into_iter().enumerate() {
                    // A corner weight always has the low bit clear. This is
                    // needed for an exact product, even in the widest channel.
                    assert!(!corner || w & 1 == 0);
                    assert!(127 * (w >> u32::from(corner)) < 1 << 24);
                    let index = (x * 256 + y) as usize + i * 3;
                    let u = units[index % units.len()];
                    let q = (u as f32 / (1 << 20) as f32) * (w as f32 * 0.25);
                    let n = u * u64::from(w);
                    assert_eq!((q * (1 << 22) as f32) as u64, n);
                    whole = whole.checked_add(q as u32).unwrap();
                    fraction += q.fract();
                    expected += n;
                }
                let f = (fraction * (1 << 22) as f32) as u32;
                let low = (whole << 22).wrapping_add(f);
                let high = (whole + (f >> 22)) >> 10;
                carries += usize::from(high != whole >> 10);
                assert_eq!((u64::from(high) << 32) | u64::from(low), expected);
            }
        }
    }
    assert!(carries > 0);
    // A general normalized set of three integer weights has no such proof.
    let odd = 196607 * 127;
    assert_ne!(odd as f32 as u32, odd);
}

#[test]
fn split_only_changes_live_tagged_rgb_planes_and_cubes() {
    assert!(!Passes::NONE.rgb_split);
    assert_eq!(
        Passes::default().rgb_split,
        cfg!(feature = "experimental-rgb-split")
    );
    let opts = CompileOptions::default();
    for (code, outputs, sites, filter) in [
        (LAYERS, 3, 1, "pf_packed_spatial"),
        (CUBES, 1, 2, "pf_cube_spatial"),
    ] {
        let rs = image_root(outputs);
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let disabled = Passes {
            rgb_split: true,
            ..Passes::NONE
        };
        assert_eq!(
            translate_with_passes(&req, disabled).unwrap(),
            translate_unoptimized(&req).unwrap()
        );
        let mut old = translate_with_passes(&req, RGB_WORDS).unwrap();
        let mut new = translate_with_passes(&req, SPLIT).unwrap();
        assert!(!old.msl.contains("PFRgbSplit"));
        let guard = format!("if ((pf_image & 255u) == 26u) return {filter}<PFRgbSplit");
        assert_eq!(new.msl.matches(&guard).count(), sites);
        assert_eq!(new.msl.matches(&format!("return {filter}(")).count(), sites);
        assert_eq!(new.optimizations.len(), sites);
        assert!(new.optimizations.iter().all(|o| o.pass == "rgb_split"));
        old.msl.clear();
        new.msl.clear();
        old.optimizations.clear();
        new.optimizations.clear();
        assert_eq!(old, new);
        let mut ir = imported(code);
        ir.disable_optimizations = true;
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        assert!(link_access(&mut ir, Some(&rs), &mut plan, Some(SPLIT))
            .unwrap()
            .is_empty());
        assert!(!plan.rgb_split && !plan.rgb_words);
    }
    assert_eq!(shapes(SPLIT), shapes(RGB_WORDS));
    let rs = sample_run::layout();
    let req = CompileRequest::new(sample_run::CODE, Some(&rs), &opts);
    for sample_runs in [true, false] {
        let volume = |rgb_split| {
            translate_with_passes(
                &req,
                Passes {
                    rgb_split,
                    sample_runs,
                    volume_weights: true,
                    ..RGB_WORDS
                },
            )
            .unwrap()
        };
        assert_eq!(volume(true), volume(false));
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_split_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (code, outputs) in [(LAYERS, 3), (CUBES, 1)] {
            let rs = image_root(outputs);
            let req = CompileRequest::new(code, Some(&rs), &opts);
            for direct_zero_lod in [false, true] {
                let passes = Passes {
                    direct_zero_lod,
                    ..SPLIT
                };
                let t = translate_with_passes(&req, passes).unwrap();
                assert!(t.msl.contains("PFRgbSplit"));
                assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
            }
        }
    }
}
