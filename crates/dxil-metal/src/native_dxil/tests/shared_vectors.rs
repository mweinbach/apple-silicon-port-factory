use super::*;
use ir::{Exit, Op, Shader};
use memory::Access;

pub(super) const EXCHANGE: &[u8] = include_bytes!("../fixtures/group_words.dxil");

#[test]
fn collect_only_complete_records_and_retain_the_sync() {
    let opts = CompileOptions::default();
    let rs = root(vec![storage::uav(0)]);
    let req = CompileRequest::new(EXCHANGE, Some(&rs), &opts);
    assert!(!Passes::NONE.shared_vectors);
    assert_eq!(
        Passes::default().shared_vectors,
        cfg!(feature = "experimental-shared-vectors")
    );
    for base in [Passes::NONE, Passes::default()] {
        let compile = |shared_vectors| {
            translate_with_passes(
                &req,
                Passes {
                    shared_vectors,
                    ..base
                },
            )
            .unwrap()
        };
        let plain = compile(false);
        let vector = compile(true);
        assert_eq!(vector, compile(true));
        assert_eq!(plain.reflection, vector.reflection);
        assert_eq!(plain.access, vector.access);
        assert_eq!(plain.group_refinements, vector.group_refinements);
        let count = |t: &Translation| {
            t.optimizations
                .iter()
                .filter(|o| o.pass == "shared_vectors")
                .count()
        };
        assert_eq!(count(&plain), 0);
        assert_eq!(count(&vector), 2);
        assert!(plain.msl.contains("threadgroup uint pf_mem"));
        assert!(vector.msl.contains("threadgroup uint4 pf_mem"));
        assert!(vector.msl.contains("[64];"));
        assert_eq!(plain.msl.matches("pf_mem").count(), 9);
        assert_eq!(vector.msl.matches("pf_mem").count(), 3);
        assert_eq!(vector.msl.matches("const uint4 pf_shared").count(), 1);
        let (before, after) = vector.msl.split_once("threadgroup_barrier(").unwrap();
        assert!(before.contains("] = uint4("));
        assert!(after.contains("const uint4 pf_shared"));
        assert_eq!(vector.msl.matches("threadgroup_barrier(").count(), 1);
        assert!(vector.msl.contains("0x3fffffffu"));
        assert!(vector.msl.contains(": uint4(0u)"));
        assert!(!vector.msl.contains("0u + 0u +"));
    }
}

fn planned(ir: &Shader, edit: impl FnOnce(&mut memory::Layout)) -> (memory::Layout, usize) {
    let mut layout = memory::layout(ir).unwrap();
    edit(&mut layout);
    let mut changes = Vec::new();
    layout.plan_vectors(ir, &mut changes);
    (layout, changes.len())
}

#[test]
fn never_mix_scalar_and_vector_views_of_one_allocation() {
    let ir = imported(EXCHANGE);
    assert_eq!(planned(&ir, |_| {}).1, 2);
    let mem = *ir.globals.keys().next().unwrap();
    assert_eq!(
        planned(&ir, |l| {
            l.atomics.insert(mem);
        })
        .1,
        0
    );
    assert_eq!(planned(&ir, |l| l.masked_sync = Some((0, 0))).1, 0);
    assert_eq!(planned(&ir, |l| l.payload = Some((mem, 0))).1, 0);
    for why in [
        "disable",
        "tail",
        "partial",
        "duplicate",
        "interrupted",
        "wrong-stride",
        "bad-lane",
        "overlap",
        "misaligned",
        "anonymous",
    ] {
        let mut ir = imported(EXCHANGE);
        let code = &mut ir.blocks[0].code;
        let stores: Vec<_> = code
            .iter()
            .enumerate()
            .filter(|(_, i)| matches!(i.op, Op::Memory(Access::Store)))
            .map(|(n, _)| n)
            .collect();
        assert_eq!(stores.len(), 4);
        let barrier = code
            .iter()
            .position(|i| matches!(i.op, Op::Dx { opcode: 80, .. }))
            .unwrap();
        let ptr = code[stores[0]].args[0];
        let gep = code.iter().position(|i| i.result == Some(ptr)).unwrap();
        let index = code[gep].args[1];
        let shift = code.iter().position(|i| i.result == Some(index)).unwrap();
        let other = code
            .iter()
            .position(|i| matches!(i.op, Op::Memory(Access::Load)))
            .unwrap();
        match why {
            "disable" => ir.disable_optimizations = true,
            "tail" => ir.globals.get_mut(&mem).unwrap().words -= 1,
            "partial" => {
                code.remove(stores[3]);
            }
            "duplicate" => code[stores[2]].args[0] = code[stores[1]].args[0],
            "interrupted" => {
                let sync = code.remove(barrier);
                code.insert(stores[1], sync);
            }
            "wrong-stride" => {
                code[gep].op = Op::Memory(Access::Offset {
                    bytes: 0,
                    strides: vec![8],
                })
            }
            "bad-lane" => code.swap(stores[1], stores[2]),
            "overlap" => code[stores[3]].args[0] = ptr,
            "misaligned" => code[gep].args[1] = code[shift].args[0],
            "anonymous" => code[stores[1]].loc = code[other].loc,
            _ => unreachable!(),
        }
        let (layout, count) = planned(&ir, |_| {});
        assert_eq!(count, 0, "{why}");
        assert!(
            !(0..ir.values.len()).any(|id| layout.omitted_address(id)),
            "{why}"
        );
    }
}

#[test]
fn retain_each_address_that_feeds_another_instruction_or_edge() {
    let mut ir = imported(EXCHANGE);
    let (layout, count) = planned(&ir, |_| {});
    assert_eq!(count, 2);
    let block = &mut ir.blocks[0];
    let ptr = block
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Memory(Access::Load)))
        .unwrap()
        .args[0];
    let last = block
        .code
        .iter()
        .filter(|i| matches!(i.op, Op::Memory(Access::Store)))
        .last()
        .unwrap()
        .args[0];
    let index = block
        .code
        .iter()
        .find(|i| i.result == Some(last))
        .unwrap()
        .args[1];
    assert!(layout.omitted_address(ptr));
    assert!(layout.omitted_address(last));
    assert!(layout.omitted_address(index));
    // Exercise a use outside the transfer without executing this synthetic CFG.
    block.exit = Exit::Switch {
        selector: index,
        default: 0,
        cases: vec![],
    };
    let (layout, count) = planned(&ir, |_| {});
    assert_eq!(count, 2);
    assert!(layout.omitted_address(last));
    assert!(!layout.omitted_address(index));
}

#[test]
fn grouped_guards_match_wrapping_scalar_offsets() {
    for words in [4u32, 8, 60, 256, 8188, 8192] {
        for offset in [0u32, 4, words - 4, words, words + 4, 0x3fff_fffc] {
            for high in 0u32..4 {
                let word = offset | (high << 30);
                let index = (word & 0x3fff_ffff) >> 2;
                for lane in 0..4 {
                    let scalar = (word + lane).wrapping_mul(4) >> 2;
                    assert_eq!(index * 4 + lane, scalar);
                    assert_eq!(index < words / 4, scalar < words);
                }
            }
        }
    }
}

#[test]
fn independently_computed_indices_must_agree() {
    use ir::{Data, Inst, Location, Value, UINT};
    for variant in ["same", "different-input", "different-flags"] {
        let mut ir = imported(EXCHANGE);
        let code = &mut ir.blocks[0].code;
        let definition = |id| code.iter().position(|i| i.result == Some(id)).unwrap();
        let mut stores = code
            .iter()
            .filter(|i| matches!(i.op, Op::Memory(Access::Store)));
        let first = definition(stores.next().unwrap().args[0]);
        let second = definition(stores.next().unwrap().args[0]);
        let aligned = code[first].args[1];
        let shift = &code[definition(aligned)];
        let Op::Binary { code: 7, flags } = shift.op else {
            panic!("fixture lost its aligned shift")
        };
        let mut args = shift.args.clone();
        let loc = Location {
            block: 0,
            instruction: code.len() + 1,
        };
        if variant == "different-input" {
            args[0] = code
                .iter()
                .find(|i| matches!(i.op, Op::Dx { opcode: 94, .. }))
                .unwrap()
                .result
                .unwrap();
        }
        let flags = if variant == "different-flags" {
            flags ^ 1
        } else {
            flags
        };
        let copy = ir.values.len();
        ir.values.push(Value {
            ty: UINT,
            data: Data::Result,
        });
        let lane = definition(code[second].args[1]);
        *code[lane].args.iter_mut().find(|k| **k == aligned).unwrap() = copy;
        code.insert(
            lane,
            Inst {
                loc,
                result: Some(copy),
                op: Op::Binary { code: 7, flags },
                args,
            },
        );
        let (layout, count) = planned(&ir, |_| {});
        assert_eq!(count, if variant == "same" { 2 } else { 0 }, "{variant}");
        assert_eq!(layout.omitted_address(copy), variant == "same");
    }
}
