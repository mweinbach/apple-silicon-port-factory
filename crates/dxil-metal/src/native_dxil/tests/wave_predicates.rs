use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/wave_predicates.dxil");

fn passes(checked_wave_width: bool, wave_predicates: bool) -> Passes {
    Passes {
        checked_wave_width,
        wave_predicates,
        simplify: true,
        prune_control_flow: true,
        dead_values: true,
        ..Passes::NONE
    }
}

#[test]
fn only_absorb_votes_implied_by_the_participating_lane() {
    let opts = CompileOptions::default();
    let rs = waves::wave_root();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let requirement = ComputeWaveRequirement::from_dxil(CODE).unwrap();
    requirement.check(32).unwrap();
    for width in [0, 16, 64] {
        assert!(requirement.check(width).is_err());
    }
    for fixed in [false, true] {
        let before = translate_with_passes(&req, passes(fixed, false)).unwrap();
        let after = translate_with_passes(&req, passes(fixed, true)).unwrap();
        assert_eq!(before.access, after.access);
        assert_eq!(before.reflection, after.reflection);
        assert_eq!(before.uav_ordering, after.uav_ordering);
        assert_eq!(before.source_entry, after.source_entry);
        assert_eq!(before.msl.matches("threadgroup_barrier(").count(), 1);
        assert_eq!(after.msl.matches("threadgroup_barrier(").count(), 1);
        assert!(!before
            .optimizations
            .iter()
            .any(|o| o.pass == "wave_predicates"));
        assert!(after
            .optimizations
            .iter()
            .any(|o| o.pass == "wave_predicates"));
        assert!(before.msl.matches("simd_all(").count() > after.msl.matches("simd_all(").count());
        assert!(before.msl.matches("simd_any(").count() > after.msl.matches("simd_any(").count());
        // Reverse senses still need votes even after width specialization.
        assert!(after.msl.contains("simd_any("));
        assert!(after.msl.contains("simd_all("));
        assert_eq!(after.msl.contains("simd_broadcast_first("), !fixed);
    }

    let mut ir = imported(CODE);
    ir.disable_optimizations = true;
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    assert!(
        link_access(&mut ir, Some(&rs), &mut plan, Some(passes(true, true)))
            .unwrap()
            .is_empty()
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_wave_predicates_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = waves::wave_root();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for fixed in [false, true] {
            let t = translate_with_passes(&req, passes(fixed, true)).unwrap();
            assert!(t.optimizations.iter().any(|o| o.pass == "wave_predicates"));
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
