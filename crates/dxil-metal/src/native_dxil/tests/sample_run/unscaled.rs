use super::*;

const SPLIT: &str =
    "uint4 middle = (whole0 & 4095u) * wz.x + (whole1 & 4095u) * wz.y + (bottom >> 20u);";
const SCALED: &str = "uint4 top = whole0 * wz.x + whole1 * wz.y + (middle >> 4u);";

#[test]
fn require_exact_packed_volume_plane_plan() {
    assert!(!Passes::NONE.unscaled_planes);
    assert_eq!(
        Passes::default().unscaled_planes,
        cfg!(feature = "experimental-unscaled-planes")
    );
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for flags in 0u8..64 {
        let compile = |unscaled_planes| {
            translate_with_passes(
                &req,
                Passes {
                    rgb_words: flags & 1 != 0,
                    volume_weights: flags & 2 != 0,
                    volume_planes: flags & 4 != 0,
                    volume_fma: flags & 8 != 0,
                    projected_planes: flags & 16 != 0,
                    fixed_axis: flags & 32 != 0,
                    volume_interior: flags & 32 != 0,
                    unscaled_planes,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = compile(false);
        let mut after = compile(true);
        assert!(!before.msl.contains(SPLIT));
        assert!(!after.msl.contains("PF_VOLUME_UNSCALED"));
        if flags & 7 == 7 {
            assert_eq!(before.msl.matches(SCALED).count(), 1);
            assert_eq!(after.msl.matches(SPLIT).count(), 1);
            assert!(!after.msl.contains(SCALED));
            // Check all descriptor and tap acquisition code, earlier fast
            // paths, result rounding, reflection and the calling shader.
            let region = |s: &str, start: &str| {
                let from = s.find(start).unwrap();
                let to = from + s[from..].find("    return pf_packed_result(sum);").unwrap();
                from..to
            };
            let new = region(&after.msl, "    // Each packed component has at most seven");
            let old = region(&before.msl, "    // Split each exact XY product");
            after.msl.replace_range(new, &before.msl[old]);
            let n = after.optimizations.len();
            after.optimizations.retain(|o| o.pass != "unscaled_planes");
            assert_eq!(n, after.optimizations.len() + 4);
        }
        assert_eq!(before, after, "pass mask {flags}");
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Apple Metal 4.0 and 4.1 toolchains"]
fn compile_unscaled_planes_across_routing_options() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain, MslCompileOptions};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for interior in [false, true] {
        for (volume_fma, projected_planes) in [(false, false), (true, false), (true, true)] {
            let t = translate_with_passes(
                &req,
                Passes {
                    rgb_words: true,
                    volume_weights: true,
                    volume_planes: true,
                    unscaled_planes: true,
                    volume_fma,
                    projected_planes,
                    sample_runs: interior,
                    volume_interior: interior,
                    volume_offsets: interior,
                    fixed_axis: interior,
                    rgb_fold: interior,
                    ..Passes::NONE
                },
            )
            .unwrap();
            assert!(t.msl.contains(SPLIT));
            for mut target in [
                MetalTarget::macos(26, 0),
                MetalTarget::ios(26, 0),
                MetalTarget::ios_simulator(26, 0),
            ] {
                for modern in [false, true] {
                    if modern {
                        target.min_os = (27, 0);
                        target.msl = MslCompileOptions::metal41(false);
                    }
                    let tools = MetalToolchain::discover(target).unwrap();
                    assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
                }
            }
        }
    }
}
