use super::*;
use ir::Op;
pub(super) const FAST: &[u8] = include_bytes!("../fixtures/products.dxil");
pub(super) const PRECISE: &[u8] = include_bytes!("../fixtures/products.precise.dxil");

#[test]
fn contract_only_refactorable_output_trees() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let tr = |code, ordered_products, fuse_products| {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            translate_with_passes(
                &req,
                Passes {
                    ordered_products,
                    fuse_products,
                    ..base
                },
            )
            .unwrap()
        };
        assert_eq!(tr(PRECISE, false, false), tr(PRECISE, true, false));
        assert_eq!(tr(FAST, false, true), tr(FAST, true, true));
        let mut before = tr(FAST, false, false);
        let mut after = tr(FAST, true, false);
        assert_eq!(
            after.msl.matches("fma(").count(),
            before.msl.matches("fma(").count() + 7
        );
        assert_eq!(
            after.msl.matches(" * ").count() + 7,
            before.msl.matches(" * ").count()
        );
        let n = after.optimizations.len();
        after.optimizations.retain(|o| o.pass != "ordered_products");
        assert_eq!(after.optimizations.len() + 4, n);
        before.msl.clear();
        after.msl.clear();
        assert_eq!(before, after);
    }
}

#[test]
fn reject_address_uses_shared_terms_and_nonfast_edges() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for case in 0..9 {
        let mut ir = imported(FAST);
        let code = &mut ir.blocks[0].code;
        let store = code
            .iter()
            .position(|i| matches!(i.op, Op::Dx { opcode: 140, .. }))
            .unwrap();
        let bits = code[store].args[3];
        let add = code
            .iter()
            .rposition(|i| matches!(i.op, Op::Binary { code: 0, .. }))
            .unwrap();
        let product = code
            .iter()
            .rposition(|i| matches!(i.op, Op::Binary { code: 2, .. }))
            .unwrap();
        match case {
            0 => code[store].args[1] = bits,
            1 => code[add].op = Op::Binary { code: 0, flags: 2 },
            2 => code[product].op = Op::Binary { code: 2, flags: 0 },
            3 => {
                let shared = code[product].result.unwrap();
                code[add].args[1] = shared;
            }
            4 => ir.can_refactor_float = false,
            5 => ir.disable_optimizations = true,
            7 => {
                // A reload of the output can expose its rounding to later
                // control flow. The SSA use chain ends at the store.
                let load = code
                    .iter()
                    .find(|i| matches!(i.op, Op::Dx { opcode: 139, .. }))
                    .unwrap();
                let Op::Dx { opcode, callee } = load.op else {
                    unreachable!()
                };
                let mut args = load.args.clone();
                args[..2].copy_from_slice(&code[store].args[..2]);
                args[3] = code[store].args[7];
                let id = ir.values.len();
                ir.values.push(ir::Value {
                    ty: ir.values[load.result.unwrap()].ty,
                    data: ir::Data::Result,
                });
                code.push(ir::Inst {
                    loc: ir::Location {
                        block: 0,
                        instruction: code.len(),
                    },
                    result: Some(id),
                    op: Op::Dx { opcode, callee },
                    args,
                });
            }
            8 => {
                // Move the sum to a masked-out operand only.
                assert!(matches!(
                    ir.values[code[store].args[7]].data,
                    ir::Data::Bits(1)
                ));
                code[store].args[4] = bits;
                code[store].args[3] = code[store].args[1];
            }
            _ => {
                let cond = ir.values.len();
                ir.values.push(ir::Value {
                    ty: ir::BOOL,
                    data: ir::Data::Result,
                });
                let x = code[add].result.unwrap();
                let y = code[product].args[0];
                code.push(ir::Inst {
                    loc: ir::Location {
                        block: 0,
                        instruction: code.len(),
                    },
                    result: Some(cond),
                    op: Op::Compare {
                        predicate: 2,
                        flags: 0,
                    },
                    args: vec![x, y],
                });
                ir.blocks[0].exit = ir::Exit::Branch {
                    cond,
                    yes: 1,
                    no: 2,
                };
                ir.blocks
                    .extend([ir::Block::default(), ir::Block::default()]);
            }
        }
        let plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        if case == 7 {
            assert!(plan
                .access
                .iter()
                .any(|r| r.class == Class::Uav && r.read && r.write));
        }
        let mut changes = vec![];
        assert!(
            crate::native_dxil::fused::weighted::derive(&ir, &plan, &mut changes).is_empty(),
            "case {case}"
        );
        assert!(changes.is_empty());
    }
}

#[test]
fn preserve_intermediate_overflow_when_requested() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions {
        compatibility_flags: crate::compat::DISABLE_NAN_INF_OPTIMIZATION,
        ..Default::default()
    };
    let req = CompileRequest::new(FAST, Some(&rs), &opts);
    let split = translate_with_passes(&req, Passes::NONE).unwrap();
    for (ordered_products, fuse_products) in [(true, false), (false, true), (true, true)] {
        let passes = Passes {
            ordered_products,
            fuse_products,
            ..Passes::NONE
        };
        assert_eq!(translate_with_passes(&req, passes).unwrap(), split);
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Apple Metal toolchains"]
fn compile_ordered_products_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (code, ordered_products) in [(FAST, false), (FAST, true), (PRECISE, true)] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            let t = translate_with_passes(
                &req,
                Passes {
                    ordered_products,
                    ..Passes::NONE
                },
            )
            .unwrap();
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
