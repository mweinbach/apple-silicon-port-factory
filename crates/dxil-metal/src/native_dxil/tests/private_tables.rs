use super::*;
use ir::{Data, Exit, Id, Op, Shader, Value, UINT};
use memory::Access;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/private_tables.dxil");

pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 2, 1), range(Class::Uav, 0, 1, 3)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
}

fn compile(passes: Passes) -> Inspection {
    let opts = CompileOptions::default();
    let rs = layout();
    inspect(&CompileRequest::new(CODE, Some(&rs), &opts), passes).unwrap()
}

#[test]
fn elide_only_the_two_backedge_checks_and_offsets() {
    assert!(!Passes::NONE.private_loop_bounds);
    assert_eq!(
        Passes::default().private_loop_bounds,
        cfg!(feature = "experimental-private-loop-bounds")
    );
    for base in [Passes::NONE, Passes::default()] {
        let before = compile(Passes {
            private_loop_bounds: false,
            ..base
        });
        let mut after = compile(Passes {
            private_loop_bounds: true,
            ..base
        });
        let a = &before.translation.msl;
        let b = &after.translation.msl;
        assert_eq!(a.matches(" < 4u ? pf_mem").count(), 2);
        assert_eq!(b.matches(" < 4u ? pf_mem").count(), 0);
        assert_eq!(b.matches("as_type<float>(pf_mem").count(), 2);
        assert_eq!(a.matches(" * 4u").count(), b.matches(" * 4u").count() + 2);
        for needle in [
            "if (",
            " == 4u",
            "is_null_texture(",
            "dx.op 62",
            "block_id =",
        ] {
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
            .retain(|o| o.pass != "private_loop_bounds");
        assert_eq!(after.translation.optimizations.len() + 2, count);
        after.translation.msl = before.translation.msl.clone();
        assert_eq!(before, after);
    }
}

fn loop_blocks(ir: &Shader) -> (usize, usize, Id) {
    let (latch, body) = ir
        .blocks
        .iter()
        .enumerate()
        .find(|(_, b)| {
            matches!(
                b.code.first().map(|i| &i.op),
                Some(Op::Memory(Access::Offset { .. }))
            )
        })
        .unwrap();
    let Exit::Jump(header) = body.exit else {
        panic!("expected return edge")
    };
    (header, latch, body.code[0].args[1])
}

fn uint(ir: &mut Shader, value: u32) -> Id {
    let id = ir.values.len();
    ir.values.push(Value {
        ty: UINT,
        data: Data::Bits(value.into()),
    });
    id
}

fn derive(ir: &Shader, mut mem: memory::Layout) -> (usize, memory::Layout) {
    let mut changes = Vec::new();
    mem.plan_private_tables(ir, &mut changes);
    (changes.len(), mem)
}

#[test]
fn require_exact_induction_and_immutable_unaliased_words() {
    for reason in 0..21 {
        let mut ir = imported(CODE);
        let (h, l, next) = loop_blocks(&ir);
        let Exit::Branch {
            cond, yes: exit, ..
        } = ir.blocks[h].exit
        else {
            panic!()
        };
        let def = |id| {
            ir.blocks[h]
                .code
                .iter()
                .position(|i| i.result == Some(id))
                .unwrap()
        };
        let add = def(next);
        let compare = def(cond);
        let phi = def(ir.blocks[h].code[add].args[0]);
        let Op::Phi(edges) = &ir.blocks[h].code[phi].op else {
            panic!()
        };
        let back = edges.iter().position(|&n| n == l).unwrap();
        let addr = ir.blocks[l].code[0].result.unwrap();
        let base = ir.blocks[l].code[0].args[0];
        let mut mem = memory::layout(&ir).unwrap();
        let two = uint(&mut ir, 2);
        match reason {
            0 => ir.disable_optimizations = true,
            1 => ir.blocks[h].code[phi].args[1 - back] = two,
            2 => ir.blocks[h].code[phi].args[back] = two,
            3 => ir.blocks[h].code[add].args[1] = two,
            4 => ir.blocks[h].code[compare].args[1] = uint(&mut ir, 5),
            5 => ir.blocks[h].code[compare].args[1] = uint(&mut ir, 1),
            6 => ir.blocks[h].code[compare].args[1] = next,
            7 => {
                ir.blocks[h].exit = Exit::Branch {
                    cond,
                    yes: l,
                    no: exit,
                }
            }
            8 => ir.blocks[l].exit = Exit::Jump(l),
            9 => ir.blocks[l].code[0].args[1] = two,
            10 => {
                ir.blocks[l].code[0].op = Op::Memory(Access::Offset {
                    bytes: 4,
                    strides: vec![4],
                })
            }
            11 => {
                ir.blocks[l].code[0].op = Op::Memory(Access::Offset {
                    bytes: 0,
                    strides: vec![8],
                })
            }
            12 => ir.blocks[l].code[3].args[0] = addr,
            13 => ir.globals.get_mut(&base).unwrap().initial = None,
            14 => {
                ir.globals
                    .get_mut(&base)
                    .unwrap()
                    .initial
                    .as_mut()
                    .unwrap()
                    .pop();
            }
            15 => {
                mem.atomics.insert(base);
            }
            16 => mem.masked_sync = Some((h, 0)),
            17 => {
                mem.origins.remove(&addr);
            }
            18 => {
                ir.blocks[h].code[compare].op = Op::Compare {
                    predicate: 33,
                    flags: 0,
                }
            }
            19 => {
                ir.blocks[h].code[0].op = Op::Dx {
                    opcode: 80,
                    callee: 0,
                }
            }
            20 => ir.blocks[h].code[compare].args[1] = uint(&mut ir, u32::MAX),
            _ => unreachable!(),
        }
        assert_eq!(derive(&ir, mem).0, 0, "reason {reason}");
    }
}

#[test]
fn reprove_the_loop_after_planning() {
    for size in [2, 4, 16] {
        let mut ir = imported(CODE);
        let (h, l, _) = loop_blocks(&ir);
        let Exit::Branch { cond, .. } = ir.blocks[h].exit else {
            panic!()
        };
        let stop = uint(&mut ir, size);
        ir.blocks[h]
            .code
            .iter_mut()
            .find(|i| i.result == Some(cond))
            .unwrap()
            .args[1] = stop;
        for g in ir.globals.values_mut() {
            if let Some(data) = &mut g.initial {
                g.words = g.words.max(size);
                data.resize(g.words as usize, 0);
            }
        }
        let (count, mem) = derive(&ir, memory::layout(&ir).unwrap());
        assert_eq!(count, 2);
        mem.verify_private_tables(&ir).unwrap();
        assert!(mem.omitted_address(ir.blocks[l].code[0].result.unwrap()));
        ir.values[stop].data = Data::Bits(17);
        assert!(mem.verify_private_tables(&ir).is_err());
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_private_tables_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    for branch_regions in [false, true] {
        let code = compile(Passes {
            private_loop_bounds: true,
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
