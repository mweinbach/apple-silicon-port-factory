use super::*;
use memory::Access;

pub(in super::super) const ITERATION: &[u8] =
    include_bytes!("../../fixtures/collective_iteration.dxil");
pub(in super::super) const BYPASS: &[u8] = include_bytes!("../../fixtures/collective_bypass.dxil");
pub(in super::super) const REPUBLISH: &[u8] =
    include_bytes!("../../fixtures/collective_republish.dxil");
pub(in super::super) const APPEND: &[u8] = include_bytes!("../../fixtures/collective_append.dxil");
pub(in super::super) const INITIALIZED: &[u8] =
    include_bytes!("../../fixtures/collective_initialized.dxil");

#[test]
fn group_only_single_entry_intervals_in_the_checked_iteration() {
    let rs = waves::wave_root();
    let opts = CompileOptions::default();
    for dxil in [ITERATION, BYPASS] {
        let req = CompileRequest::new(dxil, Some(&rs), &opts);
        let plain = translate_unoptimized(&req).unwrap();
        let grouped = translate_with_passes(
            &req,
            Passes {
                group_guards: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        let branches = translate_with_passes(
            &req,
            Passes {
                branch_regions: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(plain.access, branches.access);
        assert_eq!(plain.reflection, branches.reflection);
        assert_eq!(plain.group_refinements, branches.group_refinements);
        assert_eq!(plain.access, grouped.access);
        assert_eq!(plain.reflection, grouped.reflection);
        assert_eq!(plain.group_refinements, grouped.group_refinements);
        if dxil == BYPASS {
            // The padded barrier must stay outside its original pair of guards.
            assert_eq!(plain.msl, grouped.msl);
            assert_eq!(plain.msl, branches.msl);
        } else {
            let guards = |t: &Translation| t.msl.matches("if (block_id ==").count();
            assert!(guards(&grouped) < guards(&plain), "{}", grouped.msl);
            // Count the original transfers and loop boundaries too, including
            // parallel copies for phis and the switch's fall-through target.
            let sites = |t: &Translation| {
                t.msl
                    .lines()
                    .map(str::trim)
                    .filter(|l| *l != "}" && *l != "{" && !l.starts_with("if (block_id =="))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            assert_eq!(sites(&grouped), sites(&plain));
            let mut original = sites(&plain);
            let mut nested = sites(&branches);
            original.sort();
            nested.sort();
            assert_eq!(original, nested);
            assert!(guards(&branches) <= guards(&grouped));
            let mut ir = imported(ITERATION);
            ir.disable_optimizations = true;
            let mut plan = verify::check(&ir, Some(&rs)).unwrap();
            optimize::run(
                &mut ir,
                Some(&rs),
                &mut plan,
                Passes {
                    group_guards: true,
                    branch_regions: true,
                    ..Passes::NONE
                },
            )
            .unwrap();
            assert!(!plan.group_guards);
            assert!(!plan.branch_regions);
        }
    }
}

#[test]
fn schedules_preserve_the_original_sites_in_both_modes() {
    let rs = waves::wave_root();
    let opts = CompileOptions::default();
    for dxil in [ITERATION, BYPASS, REPUBLISH, APPEND, INITIALIZED] {
        let req = CompileRequest::new(dxil, Some(&rs), &opts);
        let raw = translate_unoptimized(&req).unwrap();
        let opt = translate(&req).unwrap();
        assert_eq!(raw.reflection, opt.reflection);
        assert_eq!(raw.access, opt.access);
        assert_eq!(raw.group_refinements, opt.group_refinements);
        assert_eq!(
            crate::translate_native(&req).unwrap().group_refinements,
            opt.group_refinements
        );
        assert!(check_sites(&req, &raw, &opt) > 0);
        for t in [raw, opt] {
            use GroupRefinement::*;
            let choices = t.group_refinements.as_slice();
            let s = &t.msl;
            assert_eq!(s.contains("unspecified initial append"), dxil == APPEND);
            if dxil == ITERATION {
                assert!(choices.is_empty());
                let start = s.find("do {").unwrap();
                let end = s.rfind("while (block_id").unwrap();
                for call in ["simd_sum(", "simd_max("] {
                    let site = s.find(call).unwrap();
                    assert!(start < site && site < end);
                }
            } else if dxil == BYPASS {
                assert!(matches!(choices, [PaddedBarrier { .. }]));
                assert_eq!(s.matches("threadgroup_barrier(").count(), 1);
                let (prefix, suffix) = s.split_once("  threadgroup_barrier(").unwrap();
                assert!(prefix.ends_with("  }\n"));
                assert!(suffix.contains("if (block_id =="));
                assert!(!prefix.contains("return;"));
            } else if dxil == REPUBLISH {
                assert!(matches!(choices, [SerializedStores { .. }]));
                assert_eq!(s.matches("threadgroup_barrier(").count(), 6);
                assert_eq!(s.matches("threadgroup atomic_uint pf_mem").count(), 1);
                assert_eq!(s.matches("atomic_store_explicit(&pf_mem").count(), 4);
                assert_eq!(s.matches("atomic_load_explicit(&pf_mem").count(), 2);
            } else if dxil == APPEND {
                assert!(
                    matches!(choices, [UnspecifiedSharedWord { word: 0, allocation: a }, UnspecifiedSharedWord { word: 0, allocation: b }] if a != b)
                );
                let entry = s
                    .split_once("unspecified initial append")
                    .unwrap()
                    .1
                    .split_once("threadgroup_barrier(")
                    .unwrap()
                    .0;
                assert_eq!(entry.matches("pf_mem").count(), 2);
                assert!(entry.contains("atomic_store_explicit("));
                assert!(entry.contains("[0] = 0u;"));
                assert!(s.contains("atomic_fetch_add_explicit("));
            } else {
                assert!(choices.is_empty());
            }
        }
    }
}

#[test]
fn another_loop_exit_still_requires_a_separate_mask_proof() {
    let rs = waves::wave_root();
    let mut ir = imported(ITERATION);
    let cond = ir.blocks[0].exit.operand().unwrap();
    let ret = ir
        .blocks
        .iter()
        .position(|b| matches!(b.exit, Exit::Return))
        .unwrap();
    let arm = ir
        .blocks
        .iter_mut()
        .find(|b| {
            matches!(b.exit, Exit::Jump(_))
                && b.code
                    .iter()
                    .any(|i| matches!(i.op, Op::Dx { opcode: 119, .. }))
        })
        .unwrap();
    let Exit::Jump(next) = arm.exit else {
        unreachable!()
    };
    arm.exit = Exit::Branch {
        cond,
        yes: ret,
        no: next,
    };
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let e = emit::source(&ir, &plan, "multi_exit").unwrap_err();
    assert!(e.is_unsupported() && e.to_string().contains("wave or quad"));
}

#[test]
fn a_bypass_cannot_move_a_device_fence_or_skip_a_return_effect() {
    let rs = waves::wave_root();
    let mut ir = imported(BYPASS);
    let (b, n) = verify::check(&ir, Some(&rs))
        .unwrap()
        .memory
        .masked_sync
        .unwrap();
    let mode = ir.blocks[b].code[n].args[0];
    ir.values[mode].data = Data::Bits(11);
    rejected(&ir, &rs, "nonuniform");
    let mut ir = imported(BYPASS);
    let ret = ir.blocks.len() - 1;
    // Move a store to the common return with operands available on both
    // edges. It must run even for lanes that skip the exchange.
    let store = ir.blocks[b]
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Memory(Access::Store)))
        .unwrap();
    let mut store = ir.blocks[b].code.remove(store);
    let base = *ir.globals.keys().next().unwrap();
    let ptr = ir.values.len();
    ir.values.push(Value {
        ty: ir.values[store.args[0]].ty,
        data: Data::Address { base, bytes: 0 },
    });
    store.args = vec![ptr, uint_literal(&ir, 0)];
    ir.blocks[ret].code.push(store);
    rejected(&ir, &rs, "nonuniform");
}

fn uint_literal(ir: &ir::Shader, x: u32) -> ir::Id {
    (0..ir.values.len())
        .find(|&v| ir.values[v].ty == UINT && ir.uint(v) == Ok(x))
        .unwrap()
}

#[test]
fn a_reused_flag_needs_a_reader_fence_before_overwrite() {
    let rs = waves::wave_root();
    for replace in [0, 8, 5] {
        let mut ir = imported(REPUBLISH);
        let (b, n) = ir
            .blocks
            .iter()
            .enumerate()
            .flat_map(|(b, block)| {
                block.code.iter().enumerate().filter_map(move |(n, i)| {
                    matches!(i.op, Op::Dx { opcode: 80, .. }).then_some((b, n))
                })
            })
            .nth(2)
            .unwrap();
        if replace == 0 {
            ir.blocks[b].code.remove(n);
        } else {
            let id = ir.values.len();
            ir.values.push(Value {
                ty: UINT,
                data: Data::Bits(replace),
            });
            ir.blocks[b].code[n].args[0] = id;
        }
        rejected(&ir, &rs, "nonuniform");
    }
}

#[test]
fn even_a_zero_offset_alias_must_be_accounted_for() {
    let rs = waves::wave_root();
    let mut ir = imported(REPUBLISH);
    let base = *ir.globals.iter().find(|(_, g)| g.words == 1).unwrap().0;
    let alias = ir.values.len();
    ir.values.push(Value {
        ty: ir.values[base].ty,
        data: Data::Address { base, bytes: 0 },
    });
    let store = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Memory(Access::Store)) && i.args[0] == base)
        .unwrap();
    store.args[0] = alias;
    rejected(&ir, &rs, "nonuniform");
}

#[test]
fn an_unspecified_ticket_needs_a_bounded_reservation_and_no_other_writer() {
    let rs = waves::wave_root();
    let mut ir = imported(APPEND);
    ir.globals
        .values_mut()
        .find(|g| g.words == 64)
        .unwrap()
        .words = 63;
    rejected(&ir, &rs, "nonuniform");
    let mut ir = imported(APPEND);
    let (b, n) = ir
        .blocks
        .iter()
        .enumerate()
        .find_map(|(b, block)| {
            block
                .code
                .iter()
                .position(|i| matches!(i.op, Op::Memory(Access::Atomic(_))))
                .map(|n| (b, n))
        })
        .unwrap();
    let add = &ir.blocks[b].code[n];
    let reset = ir::Inst {
        loc: add.loc,
        result: None,
        op: Op::Memory(Access::Store),
        args: vec![add.args[0], uint_literal(&ir, 0)],
    };
    ir.blocks[b].code.insert(n, reset);
    rejected(&ir, &rs, "nonuniform");

    // A ticket escaping as data is outside the bounded addressing proof.
    let mut ir = imported(APPEND);
    let ticket = ir.blocks[b].code[n].result.unwrap();
    let write = ir.blocks[b].code[n + 1..]
        .iter_mut()
        .find(|i| matches!(i.op, Op::Memory(Access::Store)))
        .unwrap();
    write.args[1] = ticket;
    rejected(&ir, &rs, "nonuniform");

    // Even a fixed address into the same record can conflict before the
    // publication fence. Use the original load pointer as a second writer.
    let mut ir = imported(APPEND);
    let ptr = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find_map(|i| {
            if !matches!(i.op, Op::Memory(Access::Load)) {
                return None;
            }
            let ptr = i.args[0];
            let Data::Address { base, bytes: 0 } = ir.values[ptr].data else {
                return None;
            };
            (ir.globals[&base].words == 64).then_some(ptr)
        })
        .unwrap();
    let overwrite = ir::Inst {
        loc: ir.blocks[b].code[n].loc,
        result: None,
        op: Op::Memory(Access::Store),
        args: vec![ptr, uint_literal(&ir, 0)],
    };
    ir.blocks[b].code.push(overwrite);
    rejected(&ir, &rs, "nonuniform");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires both Apple offline Metal toolchains"]
fn compile_collectives_offline() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = waves::wave_root();
    let opts = CompileOptions::default();
    for target in [MetalTarget::macos(26, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for dxil in [ITERATION, BYPASS, REPUBLISH, APPEND, INITIALIZED] {
            let req = CompileRequest::new(dxil, Some(&rs), &opts);
            for t in [
                translate_unoptimized(&req).unwrap(),
                translate(&req).unwrap(),
            ] {
                let lib = tools.compile(&t.msl).unwrap();
                assert!(lib.starts_with(b"MTLB"));
            }
        }
    }
}
