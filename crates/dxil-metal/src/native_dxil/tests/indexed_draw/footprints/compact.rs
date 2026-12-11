use super::*;

#[test]
fn compact_only_a_proved_shared_footprint() {
    let rs = layout();
    let opts = CompileOptions::default();
    let translate = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    for base in [Passes::NONE, Passes::default()] {
        for outline in [true, false] {
            let control = Passes {
                share_gradients: true,
                short_gradient_lines: true,
                primary_mip: true,
                shared_sample_guards: true,
                linear_mip_pairs: true,
                shared_footprints: true,
                footprint_edges: false,
                outline_footprints: outline,
                compact_footprints: false,
                ..base
            };
            let enable = |p| Passes {
                compact_footprints: true,
                ..p
            };
            for code in [APART, LINES, packed_taps::PLANE, MS, VS] {
                assert_eq!(translate(code, control), translate(code, enable(control)));
            }
            for off in [
                Passes {
                    linear_mip_pairs: false,
                    ..control
                },
                Passes {
                    shared_footprints: false,
                    ..control
                },
            ] {
                assert_eq!(translate(PAIRED, off), translate(PAIRED, enable(off)));
            }
            for code in [PAIRED, TWO_LINES] {
                let before = translate(code, control);
                let mut after = translate(code, enable(control));
                let parts = |s: &str| {
                    let (head, rest) = s.split_once("struct PFPlanePlan {").unwrap();
                    let (_, tail) = rest.split_once("float4 pf_planned(").unwrap();
                    (head.to_owned(), tail.to_owned())
                };
                assert_eq!(parts(&before.msl), parts(&after.msl));
                assert!(before.msl.contains("ldexp(line.axis, int2(line.power))"));
                assert!(!before.msl.contains("plan.scales"));
                assert!(!after.msl.contains("ldexp(line.axis"));
                assert!(after
                    .msl
                    .contains("line.axis * as_type<float>(uint(line.power + 127) << 23)"));
                assert_eq!(
                    after.msl.matches("return {float2(0), 0.0f, 0u};").count(),
                    2
                );
                assert!(after.msl.contains("plan.scales != 0u"));
                assert!(after.msl.contains("uint(exp + 64) > (plan.scales >> 8)"));
                assert_eq!(
                    after.msl.contains("noinline)) PFPlanePlan pf_plan("),
                    outline && code == TWO_LINES
                );
                let count = after.optimizations.len();
                after
                    .optimizations
                    .retain(|o| o.pass != "compact_footprints");
                assert_eq!(after.optimizations.len() + 1, count);
                after.msl.clone_from(&before.msl);
                assert_eq!(before, after);
            }
        }
    }
}

#[test]
fn packed_threshold_keeps_ties_and_the_one_tap_sentinel() {
    for power in -63i32..=33 {
        for threshold in [128, -power - 1, -power, 1 - power] {
            let scales = (power + 64) as u32 | (((threshold + 64) as u32) << 8);
            assert_ne!(scales, 0);
            for exp in 0i32..=15 {
                assert_eq!((scales & 255) as i32 - 64 + exp, power + exp);
                assert_eq!((exp + 64) as u32 > (scales >> 8), exp > threshold);
            }
        }
        let scale = f32::from_bits(((power + 127) as u32) << 23);
        for raw in [0u32, 0x2180_0000, 0x2180_0001, 0x3f7f_ffff, 0x4080_0000] {
            for sign in [0, 1u32 << 31] {
                let value = f32::from_bits(raw | sign);
                let exact = f64::from(value) * 2f64.powi(power);
                let actual = value * scale;
                assert!(actual.is_normal() || raw == 0);
                assert_eq!(f64::from(actual).to_bits(), exact.to_bits());
            }
        }
    }
}
