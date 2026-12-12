//! All DXIL fixtures here come from the adjacent authored HLSL.
use super::*;
use ir::{Data, Exit, Op, Value, UINT};

pub(super) mod collectives;
pub(super) mod gradients;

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

/// Compare the containing block, source location and opcode independently
/// of SSA operand renaming. Only explicit pruning can remove a whole block
/// and renumber its successors. Hardware readback checks dynamic behavior.
pub(super) fn check_sites(req: &CompileRequest<'_>, raw: &Translation, opt: &Translation) -> usize {
    let sites = |ir: &ir::Shader| {
        ir.blocks
            .iter()
            .enumerate()
            .flat_map(|(b, block)| block.code.iter().map(move |i| (b, i)))
            .filter_map(|(b, i)| {
                let Op::Dx { opcode, .. } = i.op else {
                    return None;
                };
                (graphics::derivative(i)
                    || wave::is_opcode(opcode)
                    || matches!(opcode, 80 | 82 | 244 | 245))
                .then_some((b, i.loc.block, i.loc.instruction, opcode))
            })
            .collect::<Vec<_>>()
    };
    let mut ir = imported(req.dxil);
    let mut expected = sites(&ir);
    // These ordinary, standalone requests also run the stage-specific
    // emission passes. Compare the entire report, including every site
    // added after SSA lowering, before checking the surviving effects.
    assert!(!req.options.native_ordered_routing);
    assert!(!req.options.geometry_tessellation_emulation);
    assert!(req.options.native_fragment.is_none());
    let passes = Passes::default();
    let stage = raw.reflection.stage;
    assert_eq!(stage, opt.reflection.stage);
    if stage == ShaderStage::Fragment {
        assert!(!crate::native_dxil::raster_order::requested(&ir).unwrap());
        ir.graphics
            .as_mut()
            .unwrap()
            .standalone_outputs(req.options.int_rt_mask)
            .unwrap();
    }
    let mut widths = Vec::new();
    if stage == ShaderStage::Compute && passes.checked_wave_width && !ir.disable_optimizations {
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if matches!(i.op, Op::Dx { opcode: 112, .. }) {
                widths.push((i.loc.block, i.loc.instruction, i.result.unwrap()));
            }
        }
    }
    let (mut plan, mut changes) = lower(&mut ir, req, passes, None).unwrap();
    if stage == ShaderStage::Fragment {
        graphics::Interface::finish_standalone(&mut ir).unwrap();
    }
    plan_emission(&mut ir, &mut plan, stage, true, passes, &mut changes);
    assert_eq!(plan.access, opt.access);
    assert_eq!(changes, opt.optimizations);
    // Check every source site and its replacement before removing exactly
    // those width queries from the dynamic effect comparison.
    assert_eq!(
        changes
            .iter()
            .filter(|c| c.pass == "checked_wave_width")
            .map(|c| (c.block, c.instruction.unwrap(), c.value.unwrap()))
            .collect::<Vec<_>>(),
        widths
    );
    for (block, instruction, id) in widths {
        assert!(matches!(ir.values[id].data, Data::Bits(32)));
        let pos = expected
            .iter()
            .position(|&(_, b, i, op)| (b, i, op) == (block, instruction, 112))
            .unwrap();
        expected.remove(pos);
    }
    let removed: std::collections::BTreeSet<_> = changes
        .iter()
        .filter(|c| c.pass == "prune_control_flow" && c.reason == "unreachable block")
        .map(|c| c.block)
        .collect();
    expected.retain(|&(b, ..)| !removed.contains(&b));
    for (b, ..) in &mut expected {
        *b -= removed.range(..*b).count();
    }
    assert_eq!(sites(&ir), expected);
    if changes.iter().all(|c| c.pass != "prune_control_flow") {
        // Include exact memory flags and scopes in the generated comparison.
        fn fences(s: &str) -> Vec<&str> {
            s.lines()
                .map(str::trim)
                .filter(|s| {
                    s.starts_with("threadgroup_barrier(") || s.starts_with("atomic_thread_fence(")
                })
                .collect()
        }
        assert_eq!(fences(&raw.msl), fences(&opt.msl));
    }
    expected.len()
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
        assert_eq!(check_sites(&req, &raw, &opt) == 0, dxil == TRIANGLES);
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
                // Each source site has a hardware and an explicit-level arm.
                assert_eq!(s.matches(".sample(").count(), 4);
                assert_eq!(s.matches("auto pf_fetch =").count(), 2);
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
    // 32-lane pipeline. Verification alone must retain the guard and calls.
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

    let mut plan = plan;
    let changes = optimize::run(
        &mut ir,
        Some(&rs),
        &mut plan,
        Passes {
            checked_wave_width: true,
            ..Passes::default()
        },
    )
    .unwrap();
    assert!(changes.iter().any(|c| c.pass == "checked_wave_width"));
    let specialized = emit::source(&ir, &plan, "exchange").unwrap();
    assert!(!specialized.contains(" = pf_width;"));
    assert!(!specialized.contains("threadgroup_barrier("));
    assert!(specialized.contains("simd_all("));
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
fn mutable_or_lane_indexed_sources_cannot_use_the_uniform_fast_path() {
    let rs = pixel_root();
    let mut ir = imported(GRADIENTS);
    let mut plan = verify::check(&ir, Some(&rs)).unwrap();
    let direct = emit::source(&ir, &plan, "gradients").unwrap();
    assert!(!direct.contains("PF_QUAD_GRADIENT"));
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
    let guarded = emit::source(&ir, &plan, "gradients").unwrap();
    assert_eq!(guarded.matches("indexed=1").count(), 2);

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
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let guarded = emit::source(&ir, &plan, "gradients").unwrap();
    assert_eq!(guarded.matches("indexed=1").count(), 2);
    assert_eq!(guarded.matches("quad_broadcast(key").count(), 2);
    assert_eq!(guarded.matches("is_null_texture(").count(), 2);
}

#[test]
fn implicit_samples_check_the_sampler_index_too() {
    let rs = root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 3, 0)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 4, 0)]),
    ]);
    let mut ir = imported(GRADIENTS);
    ir.resources
        .iter_mut()
        .find(|r| r.class == Class::Sampler)
        .unwrap()
        .upper = Some(3);
    let mut code = ir.blocks.iter().flat_map(|b| &b.code);
    let sample = code
        .clone()
        .find(|i| matches!(i.op, Op::Dx { opcode: 60, .. }))
        .unwrap();
    let (texture, sampler) = (sample.args[0], sample.args[1]);
    let marked = code.find(|i| i.result == Some(texture)).unwrap().args[3];
    let entry = &mut ir.blocks[0];
    let lane = entry.exit.operand().unwrap(); // uint(position.x) & 3
    let flat = entry
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Binary { code: 10, .. }))
        .unwrap()
        .result
        .unwrap(); // indices[primitive] & 1
    let mut sampler = entry.code.remove(
        entry
            .code
            .iter()
            .position(|i| i.result == Some(sampler))
            .unwrap(),
    );
    let unmarked = sampler.args[3];
    sampler.args[2] = flat;
    sampler.args[3] = marked;
    entry.code.push(sampler);
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    assert!(!emit::source(&ir, &plan, "gradients")
        .unwrap()
        .contains("indexed=1"));
    // The texture remains marked. Neither spelling of the sampler flag
    // proves quad agreement at a varying sampler index.
    for flag in [marked, unmarked] {
        let sampler = ir.blocks[0].code.last_mut().unwrap();
        sampler.args[2] = lane;
        sampler.args[3] = flag;
        let plan = verify::check(&ir, Some(&rs)).unwrap();
        let (text, sites) = emit::source_with_gradients(&ir, &plan, "gradients", false).unwrap();
        assert!(sites
            .iter()
            .any(|s| s.indexed && s.unmarked_index == (flag == unmarked)));
        let tex = plan.access[plan.handles[&texture]].index_value.unwrap();
        assert!(text.contains("indexed=1"));
        assert!(text.contains(&format!("key{lane} == pick{lane}")));
        assert!(text.contains(&format!("key{tex} == pick{tex}")));
    }
}

#[test]
fn widen_only_the_derivative_in_one_arm_of_the_guarded_schedule() {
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
    let text = emit::source(&ir, &plan, "divergent").unwrap();
    assert_eq!(
        text.matches("PF_QUAD_GRADIENT masked=1 temporary=1")
            .count(),
        1
    );
    assert!(text.contains("if (quad_any(pf_live))"));
    assert!(text.contains("if (pf_take)"));
    assert_eq!(text.matches("discard_fragment(").count(), 1);
    assert_eq!(text.matches("return pf_out;").count(), 1);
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
