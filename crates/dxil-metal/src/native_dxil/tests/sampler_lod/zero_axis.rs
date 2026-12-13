//! One packed filter header serves every noncube site of a compute kernel.
use super::*;

const ZERO_AXIS: Passes = Passes {
    zero_offset_axis: true,
    ..FIXED_AXIS
};

#[test]
fn specialize_only_a_complete_set_of_zero_offsets() {
    let opts = CompileOptions::default();
    assert!(!Passes::NONE.zero_offset_axis);
    assert_eq!(
        Passes::default().zero_offset_axis,
        cfg!(feature = "experimental-zero-offset-axis")
    );
    for (code, rs, eligible) in [
        (LAYERS, image_root(3), true),
        (sample_run::CODE, sample_run::layout(), true),
        (shared_zero::CODE, sample_run::layout(), false),
        (CUBES, image_root(1), false),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for (rgb_words, original, compact) in [
            (
                false,
                packed_filter::PACKED_AXIS,
                packed_filter::PACKED_ZERO_AXIS,
            ),
            (
                true,
                packed_filter::PACKED_RGB_AXIS,
                packed_filter::PACKED_RGB_ZERO_AXIS,
            ),
        ] {
            let translate = |p| translate_with_passes(&req, Passes { rgb_words, ..p }).unwrap();
            let base = translate(FIXED_AXIS);
            let mut optimized = translate(ZERO_AXIS);
            if eligible {
                assert_eq!(optimized.msl.matches(compact).count(), 1);
                assert_eq!(
                    optimized.msl.matches("inline PFAxis pf_zero_axis(").count(),
                    1
                );
                assert!(!optimized.msl.contains("PF_ZERO_OFFSET_AXIS"));
                assert_eq!(
                    optimized
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == "zero_offset_axis")
                        .count(),
                    1
                );
                optimized
                    .optimizations
                    .retain(|o| o.pass != "zero_offset_axis");
                optimized.msl = optimized.msl.replace(compact, original);
            }
            assert_eq!(optimized, base);
            assert_eq!(
                translate(Passes {
                    zero_offset_axis: true,
                    ..Passes::NONE
                }),
                translate(Passes::NONE)
            );
        }
        let mut ir = imported(code);
        ir.disable_optimizations = true;
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        assert!(link_access(&mut ir, Some(&rs), &mut plan, Some(ZERO_AXIS))
            .unwrap()
            .is_empty());
        assert!(!plan.zero_offset_axis);
    }
    assert_eq!(shapes(ZERO_AXIS), shapes(FIXED_AXIS));
}

#[test]
fn keep_the_general_helper_when_an_offset_can_cross_a_period() {
    let opts = CompileOptions::default();
    let rs = sample_run::layout();
    let req = CompileRequest::new(shared_zero::CODE, Some(&rs), &opts);
    let t = translate_with_passes(&req, ZERO_AXIS).unwrap();
    assert!(t.msl.contains("int2(1, -1)"));
    assert!(t.msl.contains(packed_filter::PACKED_AXIS));
    assert!(!t.msl.contains("pf_zero_axis("));
    assert!(!t.optimizations.iter().any(|o| o.pass == "zero_offset_axis"));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_compact_plane_and_volume_coordinates() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for (code, rs) in [
        (LAYERS, image_root(3)),
        (sample_run::CODE, sample_run::layout()),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for rgb_words in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    rgb_words,
                    plane_words: true,
                    ..ZERO_AXIS
                },
            )
            .unwrap();
            assert!(t.msl.contains("pf_zero_axis("));
            for target in [
                MetalTarget::macos(26, 0),
                MetalTarget::ios(26, 0),
                MetalTarget::ios_simulator(26, 0),
            ] {
                let tools = MetalToolchain::discover(target).unwrap();
                assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
            }
        }
    }
}
