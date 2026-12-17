use super::*;
use ir::{Exit, Op};

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/checked_cbv.dxil");

pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Cbv, 0, 2, 0)]),
        Param::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
    ])
}

#[test]
fn retain_the_guard_and_all_four_dominated_loads() {
    assert!(!Passes::NONE.checked_cbv);
    assert_eq!(
        Passes::default().checked_cbv,
        cfg!(feature = "experimental-checked-cbv")
    );
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let before = inspect(
            &req,
            Passes {
                checked_cbv: false,
                ..base
            },
        )
        .unwrap();
        let mut after = inspect(
            &req,
            Passes {
                checked_cbv: true,
                ..base
            },
        )
        .unwrap();
        let original = &before.translation.msl;
        let lowered = &after.translation.msl;
        // Keep the guard, the other buffer, the larger row and the
        // post-loop load reachable directly from the zero edge.
        // With optional narrowing off the source computes every lane
        // of all six rows. Keep those reads too, including the unused lanes.
        let (original_words, guarded_words) = if base.narrow_reads { (8, 4) } else { (24, 16) };
        assert_eq!(original.matches("pf_load(p, size,").count(), original_words);
        assert_eq!(lowered.matches("pf_load(p, size,").count(), guarded_words);
        assert_eq!(lowered.matches("constant uint* words = ").count(), 2);
        for word in 0..4 {
            for ty in ["uint", "float"] {
                let used = !base.narrow_reads || (ty == "uint") == (word == 3);
                assert_eq!(
                    lowered
                        .matches(&format!("as_type<{ty}>(words[{word}])"))
                        .count(),
                    usize::from(used)
                );
            }
        }
        let log = &mut after.translation.optimizations;
        let n = log.len();
        log.retain(|o| o.pass != "checked_cbv");
        assert_eq!(n - log.len(), 2);
        after.translation.msl.clone_from(original);
        assert_eq!(before, after);
    }
}

fn prepared() -> (ir::Shader, bindings::Plan) {
    let rs = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    let passes = Passes {
        narrow_reads: true,
        ..Passes::NONE
    };
    link_access(&mut ir, Some(&rs), &mut plan, Some(passes)).unwrap();
    compute_guards(&ir, &mut plan);
    (ir, plan)
}

fn count(ir: &ir::Shader, plan: &bindings::Plan) -> usize {
    let mut changes = Vec::new();
    emit::CheckedCbv::derive(ir, plan, &mut changes);
    changes.len()
}

#[test]
fn require_a_nonzero_edge_a_live_lane_and_an_unchanged_plan() {
    let (mut ir, mut plan) = prepared();
    assert_eq!(count(&ir, &plan), 2);
    plan.checked_cbv = emit::CheckedCbv::derive(&ir, &plan, &mut vec![]);
    assert!(emit::body(&mut String::new(), &ir, &plan, "").is_ok());

    let Exit::Branch { cond, yes, no } = ir.blocks[0].exit else {
        panic!()
    };
    let idx = ir.blocks[0]
        .code
        .iter()
        .position(|i| i.result == Some(cond))
        .unwrap();
    let cmp = &mut ir.blocks[0].code[idx];
    cmp.args.reverse();
    cmp.op = Op::Compare {
        predicate: 33,
        flags: 0,
    };
    // The wrong sense would prove the bound only for the bypassed arm.
    assert_eq!(count(&ir, &plan), 0);
    assert!(emit::body(&mut String::new(), &ir, &plan, "").is_err());
    ir.blocks[0].exit = Exit::Branch {
        cond,
        yes: no,
        no: yes,
    };
    assert_eq!(count(&ir, &plan), 2);
    ir.blocks[0].exit = Exit::Branch { cond, yes: no, no };
    assert_eq!(count(&ir, &plan), 0);
    ir.blocks[0].exit = Exit::Branch {
        cond,
        yes: no,
        no: yes,
    };
    // Two different edges into the same target are also a bypass.
    let saved = std::mem::replace(&mut ir.blocks[yes].exit, Exit::Jump(no));
    assert_eq!(count(&ir, &plan), 0);
    ir.blocks[yes].exit = saved;

    let lhs = ir.blocks[0].code[idx].args[1];
    let lane = ir.blocks[0]
        .code
        .iter()
        .position(|i| i.result == Some(lhs))
        .unwrap();
    let load = ir.blocks[0].code[lane].args[0];
    let handle = ir.blocks[0]
        .code
        .iter()
        .find(|i| i.result == Some(load))
        .unwrap()
        .args[0];
    let view = plan.handles[&handle];
    plan.access[view].nonuniform = true;
    assert_eq!(count(&ir, &plan), 0);
    plan.access[view].nonuniform = false;
    plan.access[view].guarded_raw = true;
    assert_eq!(count(&ir, &plan), 0);
    plan.access[view].guarded_raw = false;
    ir.disable_optimizations = true;
    assert_eq!(count(&ir, &plan), 0);
    ir.disable_optimizations = false;
    for (j, n) in [(0, 0), (1, 0), (2, 1), (3, 2)] {
        ir.blocks[0].code[lane].op = Op::Extract(j);
        plan.load_lanes.insert(load, 0);
        assert_eq!(count(&ir, &plan), 0);
        plan.load_lanes.insert(load, 1 << j);
        assert_eq!(count(&ir, &plan), n);
    }
    ir.blocks[0].code[idx].op = Op::Compare {
        predicate: 34,
        flags: 0,
    };
    assert_eq!(count(&ir, &plan), 0);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_checked_cbv_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for base in [Passes::NONE, Passes::default()] {
            let t = translate_with_passes(
                &req,
                Passes {
                    checked_cbv: true,
                    ..base
                },
            )
            .unwrap();
            assert!(t.optimizations.iter().any(|o| o.pass == "checked_cbv"));
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
