//! All DXIL fixtures here come from the adjacent authored HLSL.
use super::*;
use ir::{Data, Exit, Op, Value, UINT};

pub(super) const RENDEZVOUS: &[u8] = include_bytes!("../fixtures/rendezvous.dxil");
pub(super) const PUBLISHED: &[u8] = include_bytes!("../fixtures/published.dxil");
pub(super) const GRADIENTS: &[u8] = include_bytes!("../fixtures/quad_gradients.dxil");
pub(super) const TRIANGLES: &[u8] = include_bytes!("../fixtures/quad_triangles.dxil");

pub(super) fn pixel_root() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 3, 0)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
}

#[test]
fn both_modes_preserve_effects_at_the_source_sites() {
    let group = waves::wave_root();
    let pixel = pixel_root();
    for (dxil, rs) in [
        (RENDEZVOUS, &group),
        (PUBLISHED, &group),
        (GRADIENTS, &pixel),
        (TRIANGLES, &pixel),
    ] {
        let opts = CompileOptions::default();
        let req = CompileRequest::new(dxil, Some(rs), &opts);
        let raw = translate_unoptimized(&req).unwrap();
        let opt = translate(&req).unwrap();
        assert_eq!(raw.reflection, opt.reflection);
        assert_eq!(raw.access, opt.access);
        assert!(raw.optimizations.is_empty());
        if dxil == GRADIENTS {
            assert!(!opt.optimizations.is_empty());
            assert_ne!(raw.msl, opt.msl);
        }
        for t in [raw, opt] {
            let s = &t.msl;
            let barriers = s
                .matches(
                    "threadgroup_barrier(mem_flags::mem_threadgroup, thread_scope_threadgroup)",
                )
                .count();
            if dxil == RENDEZVOUS {
                assert_eq!(barriers, 2);
                assert!(s.contains("pf_width") && s.contains("simd_all("));
                assert!(s.rfind("threadgroup_barrier(") < s.rfind("simd_sum("));
            } else if dxil == PUBLISHED {
                assert_eq!(barriers, 4);
                assert!(s.matches("while (block_id").count() >= 2 && s.contains("switch ("));
            } else if dxil == GRADIENTS {
                assert!(t
                    .access
                    .iter()
                    .any(|r| r.nonuniform && r.index_value.is_some() && r.count == Some(2)));
                assert!(s.contains("block_id") && s.contains("switch ("));
                assert_eq!(s.matches("is_null_texture(").count(), 2);
                assert_eq!(s.matches(".sample(").count(), 2);
                assert!(s.contains("bias("));
                let sites = [
                    s.find("discard_fragment("),
                    s.find("dfdx("),
                    s.find(".sample("),
                    s.find("dfdy("),
                    s.rfind(".sample("),
                ];
                assert!(
                    sites.into_iter().all(|p| p.is_some()) && sites.windows(2).all(|p| p[0] < p[1])
                );
            }
        }
    }
}

fn rejected(ir: &ir::Shader, rs: &RootSignature, why: &str) {
    let err = verify::check(ir, Some(rs))
        .err()
        .expect("expected a decline");
    assert!(
        err.is_unsupported() && err.to_string().contains(why) && err.to_string().contains("block"),
        "{err}"
    );
}

#[test]
fn conditional_exit_needs_the_same_uniform_predicate_and_the_admitted_width() {
    let rs = waves::wave_root();
    let mut ir = imported(RENDEZVOUS);
    verify::check(&ir, Some(&rs)).unwrap();
    // The lane-varying skip is safe only on the path without a rendezvous.
    let b = ir
        .blocks
        .iter()
        .position(|b| b.code.iter().any(|i| matches!(i.op, Op::Phi(_))))
        .unwrap();
    let cond = ir.blocks[b].exit.operand().unwrap();
    let skip = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Compare { .. }))
        .unwrap()
        .result
        .unwrap();
    let Exit::Branch { yes, no, .. } = ir.blocks[b].exit else {
        unreachable!()
    };
    ir.blocks[b].exit = Exit::Branch {
        cond: skip,
        yes,
        no,
    };
    rejected(&ir, &rs, "nonuniform");
    ir.blocks[b].exit = Exit::Branch { cond, yes, no };
    ir.threads = [8, 8, 1];
    rejected(&ir, &rs, "nonuniform"); // votes can now differ between waves

    // A 64-lane width guard can never enter the exchange on an admitted
    // 32-lane pipeline. Keep the guard and both calls in the actual shader.
    let other = ir.values.len();
    ir.values.push(Value {
        ty: UINT,
        data: Data::Bits(64),
    });
    let cmp = ir
        .blocks
        .iter_mut()
        .find(|b| {
            b.code
                .iter()
                .any(|i| matches!(i.op, Op::Dx { opcode: 112, .. }))
        })
        .unwrap()
        .code
        .iter_mut()
        .find(|i| matches!(i.op, Op::Compare { .. }))
        .unwrap();
    cmp.args[1] = other;
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let text = emit::source(&ir, &plan, "exchange").unwrap();
    assert_eq!(text.matches("threadgroup_barrier(").count(), 2);
    assert!(text.contains("pf_width"));
    assert!(ComputeWaveRequirement::from_dxil(RENDEZVOUS)
        .unwrap()
        .check(64)
        .is_err());
}

#[test]
fn a_shared_publication_needs_initialization_visibility_and_no_later_writer() {
    use memory::Access;
    let rs = waves::wave_root();
    for change in 0..6 {
        let mut ir = imported(PUBLISHED);
        let mode = ir.values.len();
        ir.values.push(Value {
            ty: UINT,
            data: Data::Bits(if change == 0 { 8 } else { 5 }),
        });
        let code = &mut ir.blocks[0].code;
        let load = code
            .iter()
            .position(|i| matches!(i.op, Op::Memory(Access::Load)))
            .unwrap();
        let init = code
            .iter()
            .position(|i| matches!(i.op, Op::Memory(Access::Atomic(_))))
            .unwrap();
        let ptr = code[load].args[0];
        let value = code[load].result.unwrap();
        match change {
            0 | 1 => {
                // Remove shared ordering from *both* rendezvous, or remove
                // the rendezvous itself while retaining the shared fence.
                for i in &mut code[..load] {
                    if matches!(i.op, Op::Dx { opcode: 80, .. }) {
                        i.args[0] = mode;
                    }
                }
            }
            2 => {
                code.remove(init);
            }
            3 => {
                // Read the old value returned to an individual contributor.
                let old = code[..load]
                    .iter()
                    .rev()
                    .find(|i| matches!(i.op, Op::Memory(Access::Atomic(_))))
                    .unwrap()
                    .result
                    .unwrap();
                for a in code.iter_mut().skip(load + 1).flat_map(|i| &mut i.args) {
                    if *a == value {
                        *a = old;
                    }
                }
            }
            4 | 5 => {
                // A later alias store invalidates the proof, even in another block.
                let alias = ir.values.len();
                ir.values.push(Value {
                    ty: ir.values[ptr].ty,
                    data: Data::Result,
                });
                let loc = code[load].loc;
                let b = if change == 4 { 0 } else { ir.blocks.len() - 1 };
                ir.blocks[b].code.extend([
                    ir::Inst {
                        loc,
                        result: Some(alias),
                        op: Op::Memory(Access::Offset {
                            bytes: 0,
                            strides: vec![],
                        }),
                        args: vec![ptr],
                    },
                    ir::Inst {
                        loc,
                        result: None,
                        op: Op::Memory(Access::Store),
                        args: vec![alias, value],
                    },
                ]);
            }
            _ => unreachable!(),
        }
        rejected(&ir, &rs, "nonuniform");
    }
}

#[test]
fn reject_mutable_or_lane_indexed_descriptor_sources() {
    let rs = pixel_root();
    let mut ir = imported(GRADIENTS);
    let mut plan = verify::check(&ir, Some(&rs)).unwrap();
    // Even a flat address is insufficient when a writable buffer could
    // alias the selected read. Do not infer disjointness from registers.
    let mut writer = plan
        .access
        .iter()
        .find(|r| r.kind == ResourceKind::Raw)
        .unwrap()
        .clone();
    writer.class = Class::Uav;
    writer.write = true;
    plan.access.push(writer);
    let e = super::super::convergence::check_derivatives(&ir, &plan, false).unwrap_err();
    assert!(e.is_unsupported() && e.to_string().contains("implicit derivatives"));

    // Use the pixel X coordinate for the buffer address instead of the
    // flat primitive ID. The descriptor index still has exactly two slots.
    let code = &mut ir.blocks[0].code;
    let x = code.remove(
        code.iter()
            .position(|i| matches!(i.op, Op::Cast(_)))
            .unwrap(),
    );
    let shift = code
        .iter()
        .position(|i| matches!(i.op, Op::Binary { code: 7, .. }))
        .unwrap();
    code[shift].args[0] = x.result.unwrap();
    code.insert(shift, x);
    rejected(&ir, &rs, "implicit derivatives");
}

#[test]
fn reject_a_derivative_in_one_arm_of_the_guarded_schedule() {
    let rs = pixel_root();
    // Move the first explicit derivative into just the discard arm.
    // Keep its operand available and its users valid by using the second
    // derivative for the output. This changes the site, not the selector.
    let mut ir = imported(GRADIENTS);
    let arm = ir
        .blocks
        .iter()
        .position(|b| {
            b.code
                .iter()
                .any(|i| matches!(i.op, Op::Dx { opcode: 82, .. }))
        })
        .unwrap();
    let Exit::Jump(join) = ir.blocks[arm].exit else {
        unreachable!()
    };
    let code = &mut ir.blocks[join].code;
    let dx = code.remove(
        code.iter()
            .position(|i| matches!(i.op, Op::Dx { opcode: 85, .. }))
            .unwrap(),
    );
    let dy = code
        .iter()
        .find(|i| matches!(i.op, Op::Dx { opcode: 86, .. }))
        .unwrap()
        .result
        .unwrap();
    for arg in code.iter_mut().flat_map(|i| &mut i.args) {
        if Some(*arg) == dx.result {
            *arg = dy;
        }
    }
    ir.blocks[arm].code.push(dx);
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let err = emit::source(&ir, &plan, "divergent").unwrap_err();
    assert!(
        err.is_unsupported()
            && err
                .to_string()
                .contains("derivatives in potentially nonuniform"),
        "{err}"
    );
}

#[test]
fn a_postdominating_barrier_can_still_mix_loop_iterations() {
    // One lane can skip the site on its first trip around the header.
    // If the site itself can return to that header, the site lies inside
    // the loop. Its static postdominance does not guarantee a rendezvous
    // in the same iteration. If it only exits, the entire group rejoins.
    let rs = waves::wave_root();
    for repeat in [true, false] {
        let mut ir = imported(RENDEZVOUS);
        let site = ir
            .blocks
            .iter_mut()
            .find(|b| {
                b.code
                    .iter()
                    .any(|i| matches!(i.op, Op::Dx { opcode: 80, .. }))
            })
            .unwrap();
        let sync = site.code.remove(
            site.code
                .iter()
                .position(|i| matches!(i.op, Op::Dx { opcode: 80, .. }))
                .unwrap(),
        );
        let entry = &ir.blocks[0];
        let vote = entry.exit.operand().unwrap();
        let skip = entry
            .code
            .iter()
            .find(|i| matches!(i.op, Op::Compare { .. }))
            .unwrap()
            .result
            .unwrap();
        let zero = ir.values.len();
        ir.values.push(Value {
            ty: ir::BOOL,
            data: Data::Zero,
        });
        let cond = ir.values.len();
        ir.values.push(Value {
            ty: ir::BOOL,
            data: Data::Result,
        });
        let mut incoming = vec![0, 1];
        let mut args = vec![skip, zero];
        if repeat {
            incoming.push(2);
            args.push(zero);
        }
        ir.blocks.truncate(1);
        ir.blocks[0].exit = Exit::Jump(1);
        ir.blocks.extend([
            ir::Block {
                code: vec![ir::Inst {
                    loc: sync.loc,
                    result: Some(cond),
                    op: Op::Phi(incoming),
                    args,
                }],
                exit: Exit::Branch {
                    cond,
                    yes: 1,
                    no: 2,
                },
            },
            ir::Block {
                code: vec![sync],
                exit: if repeat {
                    Exit::Branch {
                        cond: vote,
                        yes: 1,
                        no: 3,
                    }
                } else {
                    Exit::Jump(3)
                },
            },
            ir::Block::default(),
        ]);
        let pred = cfg::predecessors(&ir.blocks).unwrap();
        assert_eq!(cfg::joins(&ir.blocks, &pred)[1], Some(2));
        if repeat {
            rejected(&ir, &rs, "nonuniform");
        } else {
            verify::check(&ir, Some(&rs)).unwrap();
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode macOS and iPhoneOS Metal toolchains"]
fn compile_convergence_for_both_platforms() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let group = waves::wave_root();
    let pixel = pixel_root();
    for target in [MetalTarget::macos(26, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (dxil, rs) in [
            (RENDEZVOUS, &group),
            (PUBLISHED, &group),
            (GRADIENTS, &pixel),
            (TRIANGLES, &pixel),
        ] {
            let req = CompileRequest::new(dxil, Some(rs), &opts);
            for passes in [Passes::NONE, Passes::default()] {
                let t = translate_with_passes(&req, passes).unwrap();
                let lib = tools
                    .compile(&t.msl)
                    .unwrap_or_else(|e| panic!("{target:?} {}: {e}", t.source_entry));
                assert!(lib.starts_with(b"MTLB"));
            }
        }
    }
}
