use super::*;

pub(super) const ROWS: &[u8] = include_bytes!("../fixtures/compute_root_rows.dxil");

fn enabled(base: Passes, compute_root_rows: bool) -> Passes {
    Passes {
        compute_root_rows,
        ..base
    }
}

#[test]
fn share_the_address_without_widening_or_moving_a_load() {
    assert!(!Passes::NONE.compute_root_rows);
    assert_eq!(
        Passes::default().compute_root_rows,
        cfg!(feature = "experimental-compute-root-rows")
    );
    let rs = waves::two_buffers(RootDescriptorKind::Cbv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ROWS, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let before = inspect(&req, enabled(base, false)).unwrap();
        let mut after = inspect(&req, enabled(base, true)).unwrap();
        assert_eq!(inspect(&req, enabled(base, true)).unwrap(), after);
        let src = &after.translation.msl;
        assert!(!before.translation.msl.contains("pf_zero_root"));
        assert_eq!(src.matches("p != nullptr ? p : pf_zero_root;").count(), 4);
        assert!(src.contains("constant uint pf_zero_root[512] = {};"));
        assert_eq!(src.matches(">(words[").count(), 6);
        for word in [65, 67, 504, 506] {
            assert!(src.contains(&format!("as_type<float>(words[{word}])")));
        }
        let sync = src.find("threadgroup_barrier(").unwrap();
        let sum = src.find("simd_sum(").unwrap();
        assert!(src.find("as_type<uint>(words[509])").unwrap() < sync);
        assert!(sync < sum && sum < src.find("as_type<uint>(words[508])").unwrap());
        assert_eq!(src.matches("threadgroup_barrier(").count(), 1);
        assert_eq!(src.matches("simd_sum(").count(), 1);
        let log = &mut after.translation.optimizations;
        let n = log.len();
        log.retain(|o| o.pass != "compute_root_rows");
        assert_eq!(n - log.len(), 4);
        after.translation.msl.clone_from(&before.translation.msl);
        // Includes original/optimized SSA, reflection, access footprints,
        // UAV ordering, group refinements and simultaneous phi refinements.
        assert_eq!(before, after);
    }
}

#[test]
fn keep_dynamic_roots_inline_constants_and_tables_on_the_original_path() {
    let opts = CompileOptions::default();
    for (code, rs) in [
        (
            waves::COUNTED_EXIT,
            waves::two_buffers(RootDescriptorKind::Cbv),
        ),
        (CONTROL, control_root()),
        (NUMERIC, numeric_root(false)),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for base in [Passes::NONE, Passes::default()] {
            let old = translate_with_passes(&req, enabled(base, false)).unwrap();
            let new = translate_with_passes(&req, enabled(base, true)).unwrap();
            assert_eq!(old, new);
        }
    }
}

#[test]
fn reject_lost_range_and_binding_proofs_before_emission() {
    let rs = waves::two_buffers(RootDescriptorKind::Cbv);
    let mut ir = imported(ROWS);
    let fresh = || verify::check(&ir, Some(&rs)).unwrap();
    let install = |plan: &mut bindings::Plan| {
        emit::ConstantRows::plan_compute(&ir, plan, &mut Vec::new());
        assert_eq!(plan.constant_cbv.len(), 4);
    };
    for case in 0..12 {
        let mut plan = fresh();
        install(&mut plan);
        assert!(emit::source(&ir, &plan, "valid")
            .unwrap()
            .contains("pf_zero_root"));
        let id = *plan.constant_cbv.last().unwrap();
        let r = plan
            .access
            .iter_mut()
            .find(|r| r.class == Class::Cbv)
            .unwrap();
        match case {
            0 => r.write = true,
            1 => r.atomic = true,
            2 => r.globally_coherent = true,
            3 => r.raster_ordered = true,
            4 => r.binding = Binding::Root { offset: 1 },
            5 => r.kind = ResourceKind::ConstantBuffer { bytes: 2039 },
            6 => r.kind = ResourceKind::ConstantBuffer { bytes: 65537 },
            7 => r.count = None,
            8 => r.read = false,
            9 => {
                plan.load_lanes.insert(id, 15);
            }
            10 => {
                plan.constant_cbv.remove(&id);
            }
            11 => {
                plan.prepared_reads.insert(id);
            }
            _ => unreachable!(),
        }
        let err = emit::source(&ir, &plan, "stale").unwrap_err();
        assert!(
            err.to_string().contains("compute root CBV rows changed"),
            "case {case}: {err}"
        );
    }
    let mut plan = fresh();
    ir.disable_optimizations = true;
    let mut changes = Vec::new();
    emit::ConstantRows::plan_compute(&ir, &mut plan, &mut changes);
    assert!(changes.is_empty() && plan.constant_cbv.is_empty());
    assert!(!emit::source(&ir, &plan, "disabled")
        .unwrap()
        .contains("pf_zero_root"));
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_compute_root_rows_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = waves::two_buffers(RootDescriptorKind::Cbv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ROWS, Some(&rs), &opts);
    let t = translate_with_passes(&req, enabled(Passes::default(), true)).unwrap();
    assert!(t.msl.contains("pf_zero_root[512]"));
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
    }
}
