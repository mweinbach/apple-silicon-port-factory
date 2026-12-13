use super::*;

#[test]
fn plane_products_require_the_narrow_volume_accumulator() {
    assert!(!Passes::NONE.volume_planes);
    assert_eq!(
        Passes::default().volume_planes,
        cfg!(feature = "experimental-volume-planes")
    );
    let opts = CompileOptions::default();
    let root = layout();
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    for rgb_words in [false, true] {
        for volume_weights in [false, true] {
            for volume_fma in [false, true] {
                for interior in [false, true] {
                    let compile = |volume_planes, volume_terms| {
                        translate_with_passes(
                            &req,
                            Passes {
                                rgb_words,
                                volume_weights,
                                volume_fma,
                                volume_terms,
                                volume_planes,
                                volume_interior: interior,
                                fixed_axis: interior,
                                ..Passes::NONE
                            },
                        )
                        .unwrap()
                    };
                    let before = compile(false, false);
                    let mut after = compile(true, false);
                    if rgb_words && volume_weights {
                        assert_eq!(compile(true, true), after);
                        let src = &after.msl;
                        assert_eq!(src.contains("uint4 smallest = min("), volume_fma);
                        assert_eq!(src.contains("return fma(b - a, fz, a);"), volume_fma);
                        assert_eq!(src.matches("plane_add(t").count(), 8);
                        assert_eq!(src.matches("bottom >> 24u").count(), 1);
                        assert!(!src.contains("min(e + 9u, 142u)"));
                        assert!(!src.contains("pf_packed_add(sum, t111,"));
                        assert!(!src.contains("PF_VOLUME_PLANES"));
                        // Only the reduction changes. Both paths must use
                        // exactly the same texels and dynamic predicates.
                        for tok in [
                            "read_texel(",
                            " : t000;",
                            ".read(",
                            ".sample(",
                            "pf_dense_volume(",
                            "is_null_texture(",
                        ] {
                            assert_eq!(
                                src.matches(tok).count(),
                                before.msl.matches(tok).count(),
                                "{tok}"
                            );
                        }
                        let old = after.optimizations.len();
                        after.optimizations.retain(|o| o.pass != "volume_planes");
                        assert_eq!(old, after.optimizations.len() + 4);
                        after.msl = before.msl.clone();
                    }
                    assert_eq!(after, before);
                }
            }
        }
    }
}

// Evaluate the two-word carry in isolation against the full numerator.
// The limbs include extreme legal plane values, ties and the first bit
// discarded by the deliberately broken reduction.
#[test]
fn combine_volume_plane_limbs_without_rounding_away_the_carry() {
    const SCALE: u64 = 1 << 28;
    let mut rejected = 0;
    for whole in [0, 1, 255, 65535, 65024 * 256 - 4] {
        for frac in [
            0,
            1,
            0xff_ffff,
            0x100_0000,
            0xfff_ffff,
            0x1fff_ffff,
            0x3fff_fffc,
        ] {
            let a = whole * SCALE + frac;
            let b = (65024 * 256 - 4 - whole) * SCALE + (0x3fff_fffc - frac);
            for z in 0..=256u32 {
                let x = 256 - z;
                let f = frac as u32;
                let g = 0x3fff_fffc - f;
                let bottom = (f & 0xff_ffff) * x + (g & 0xff_ffff) * z;
                let join = |carry| {
                    let middle = (f >> 24) * x + (g >> 24) * z + carry;
                    let top =
                        whole as u32 * x + (65024 * 256 - 4 - whole as u32) * z + (middle >> 4);
                    let low = (top << 28) | ((middle & 15) << 24) | (bottom & 0xff_ffff);
                    (u64::from(top >> 4) << 32) | u64::from(low)
                };
                let expected = a * u64::from(x) + b * u64::from(z);
                assert_eq!(join(bottom >> 24), expected);
                let wrong = join(0);
                assert_eq!(wrong != expected, bottom >> 24 != 0);
                rejected += usize::from(wrong != expected);
            }
        }
    }
    assert!(rejected > 0);
}
