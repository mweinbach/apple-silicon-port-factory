use super::*;
use ir::{Data, Op, Shader, FLOAT, UINT};

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/guarded_floors.dxil");

pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![Param::DescriptorTable(vec![range(
        Class::Uav,
        0,
        1,
        0,
    )])])
}

fn compile(passes: Passes) -> Inspection {
    let opts = CompileOptions::default();
    let rs = layout();
    inspect(&CompileRequest::new(CODE, Some(&rs), &opts), passes).unwrap()
}

#[test]
fn remove_only_guarded_conversions_and_bounded_masks() {
    assert!(!Passes::NONE.guarded_floors);
    assert_eq!(
        Passes::default().guarded_floors,
        cfg!(feature = "experimental-guarded-floors")
    );
    for base in [Passes::NONE, Passes::default()] {
        let before = compile(Passes {
            guarded_floors: false,
            predicated_scalars: false,
            ..base
        });
        let mut after = compile(Passes {
            guarded_floors: true,
            predicated_scalars: false,
            ..base
        });
        let (a, b) = (&before.translation.msl, &after.translation.msl);
        assert_eq!(
            a.matches("pf_ftou(v").count(),
            b.matches("pf_ftou(v").count() + 6
        );
        assert_eq!(
            a.matches(" & 31u)").count(),
            b.matches(" & 31u)").count() + 1
        );
        for needle in ["floor(", " << ", " & 15u)", "block_id =", "dx.op 140"] {
            assert_eq!(
                a.matches(needle).count(),
                b.matches(needle).count(),
                "{needle}"
            );
        }
        let count = after.translation.optimizations.len();
        after
            .translation
            .optimizations
            .retain(|o| o.pass != "guarded_floors");
        assert_eq!(after.translation.optimizations.len() + 7, count);
        after.translation.msl = before.translation.msl.clone();
        assert_eq!(before, after);
    }
}

fn prepared() -> (Shader, bindings::Plan) {
    let rs = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    link_access(&mut ir, Some(&rs), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    (ir, plan)
}

fn check(change: impl FnOnce(&mut Shader), expected: usize) {
    let (mut ir, mut plan) = prepared();
    let mut log = Vec::new();
    plan.guarded_floors = optimize::GuardedFloors::derive(&ir, &plan, &mut log);
    assert_eq!(log.len(), 7);
    plan.guarded_floors.verify(&ir, &plan).unwrap();
    change(&mut ir);
    log.clear();
    optimize::GuardedFloors::derive(&ir, &plan, &mut log);
    assert_eq!(log.len(), expected);
    assert!(plan.guarded_floors.verify(&ir, &plan).is_err());
    assert!(emit::source(&ir, &plan, "changed").is_err());
}

#[test]
fn reject_missing_guards_and_stale_proofs() {
    for (old, new) in [(3, 11), (4, 12), (4, 5), (3, 5)] {
        check(
            |ir| {
                for i in ir.blocks.iter_mut().flat_map(|b| &mut b.code) {
                    if let Op::Compare { predicate, .. } = &mut i.op {
                        if *predicate == old {
                            *predicate = new;
                        }
                    }
                }
            },
            0,
        );
    }
    check(
        |ir| {
            let join = ir
                .blocks
                .iter()
                .flat_map(|b| &b.code)
                .find(|i| matches!(i.op, Op::Phi(_)) && ir.values[i.result.unwrap()].ty == ir::BOOL)
                .unwrap();
            let &zero = join
                .args
                .iter()
                .find(|&&id| optimize::bits(&ir.values, id) == Some(0))
                .unwrap();
            ir.values[zero].data = Data::Bits(1);
        },
        0,
    );
    check(
        |ir| {
            let ir::Exit::Branch { yes, no, .. } = &mut ir.blocks[0].exit else {
                panic!()
            };
            std::mem::swap(yes, no);
        },
        0,
    );
    check(
        |ir| {
            let lower = ir.blocks[0]
                .code
                .iter_mut()
                .find(|i| {
                    matches!(i.op, Op::Binary { code: 10, .. })
                        && ir.values[i.result.unwrap()].ty == ir::BOOL
                })
                .unwrap();
            lower.op = Op::Binary { code: 11, flags: 0 };
        },
        2,
    );
    check(
        |ir| {
            ir.disable_optimizations = true;
        },
        0,
    );
}

#[test]
fn reject_unproved_feedback_and_index_overflow() {
    for radix in [0.0f32, -1., 1.5, 33., f32::INFINITY, f32::NAN] {
        check(
            |ir| {
                let x = ir
                    .values
                    .iter_mut()
                    .find(|v| {
                        v.ty == FLOAT
                            && matches!(v.data,Data::Bits(k) if k == 3f32.to_bits() as u64)
                    })
                    .unwrap();
                x.data = Data::Bits(radix.to_bits().into());
            },
            3,
        );
    }
    check(
        |ir| {
            let i = ir
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.code)
                .find(|i| {
                    matches!(i.op, Op::Binary { code: 1, .. })
                        && ir.values[i.result.unwrap()].ty == FLOAT
                })
                .unwrap();
            i.args.swap(0, 1);
        },
        5,
    );
    check(
        |ir| {
            let mut iter =
                ir.blocks.iter_mut().flat_map(|b| &mut b.code).filter(|i| {
                    matches!(i.op, Op::Phi(_)) && ir.values[i.result.unwrap()].ty == FLOAT
                });
            let first = iter.next().unwrap();
            let next = iter.next().unwrap();
            std::mem::swap(&mut first.args[0], &mut next.args[0]);
        },
        4,
    );
    for (before, after) in [(9, u32::MAX), (9, 12), (31, 30), (31, 15)] {
        check(
            |ir| {
                let v = ir
                    .values
                    .iter_mut()
                    .find(|v| v.ty == UINT && matches!(v.data,Data::Bits(n) if n == before))
                    .unwrap();
                v.data = Data::Bits(after.into());
            },
            6,
        );
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_guarded_floors_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    for branch_regions in [false, true] {
        let code = compile(Passes {
            guarded_floors: true,
            branch_regions,
            ..Passes::default()
        });
        for target in [
            MetalTarget::macos(26, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            let tools = MetalToolchain::discover(target).unwrap();
            assert!(tools
                .compile(&code.translation.msl)
                .unwrap()
                .starts_with(b"MTLB"));
        }
    }
}
