use super::*;
use crate::native_dxil::{emit, verify};

fn lower(r: &mut Import) -> Result<()> {
    super::lower(r, &stream::Block::default())
}

fn reader() -> Import {
    let mut r = Import::with_types(
        vec![
            Type::Plain(UINT),
            Type::Plain(BOOL),
            Type::Plain(ULONG),
            Type::Vector(0, 2),
            Type::Vector(1, 2),
            Type::Vector(0, 3),
            Type::Pointer(3, 0),
            Type::Plain(Ty::Void),
            Type::Plain(FLOAT),
            Type::Vector(8, 2),
        ],
        false,
    )
    .unwrap();
    r.ir.threads = [1, 1, 1];
    r.ir.blocks.push(Block::default());
    r
}

fn add(r: &mut Import, b: usize, ty: usize, op: Op, args: &[Id]) -> Id {
    let result = (ty != 7).then(|| r.push(ty, Data::Result).unwrap());
    let code = &mut r.ir.blocks[b].code;
    code.push(Inst {
        loc: Location {
            block: b,
            instruction: code.len(),
        },
        result,
        op,
        args: args.to_vec(),
    });
    result.unwrap_or(usize::MAX)
}

fn raw(r: &mut Import, code: u64, operands: &[Id], extra: &[u64]) -> Id {
    let base = r.ir.values.len();
    let data = operands
        .iter()
        .map(|&v| (base - v) as u64)
        .chain(extra.iter().copied())
        .collect();
    let loc = Location {
        block: 0,
        instruction: r.ir.blocks[0].code.len(),
    };
    let i = r.instruction(&stream::Record { code, data }, loc).unwrap();
    let result = i.result.unwrap();
    r.ir.blocks[0].code.push(i);
    result
}

#[test]
fn shuffle_comparison_select_and_memory_use_the_scalar_verifier() {
    let mut r = reader();
    let a = r.push(3, Data::Packed(vec![4, 8])).unwrap();
    let b = r.push(3, Data::Packed(vec![10, 12])).unwrap();
    let mask = r.push(3, Data::Packed(vec![3, 0])).unwrap();
    let swap = raw(&mut r, 8, &[a, b, mask], &[]);
    let cmp = raw(&mut r, 28, &[swap, b], &[34]); // unsigned greater than
    assert_eq!(r.value_types[cmp], 4);
    let chosen = raw(&mut r, 29, &[swap, b, cmp], &[]);
    let sum = raw(&mut r, 2, &[chosen, a], &[0, 1]);
    let bits = raw(&mut r, 3, &[sum], &[9, 11]);
    let value = raw(&mut r, 3, &[bits], &[3, 11]);
    let ptr = add(&mut r, 0, 6, Op::Memory(Access::Alloca { words: 2 }), &[]);
    add(&mut r, 0, 7, Op::Memory(Access::Store), &[ptr, value]);
    let read = add(&mut r, 0, 3, Op::Memory(Access::Load), &[ptr]);
    let one = r.push(2, Data::Bits(1)).unwrap();
    let lane = raw(&mut r, 6, &[read, one], &[]);
    let zero = r.push(0, Data::Zero).unwrap();
    raw(&mut r, 2, &[lane, zero], &[0]);
    lower(&mut r).unwrap();
    let plan = verify::check(&r.ir, None).unwrap();
    emit::source(&r.ir, &plan, "vectors").unwrap();
    let code = &r.ir.blocks[0].code;
    let pairs: Vec<_> = code
        .iter()
        .filter(|i| matches!(i.op, Op::Compare { .. }))
        .map(|i| {
            i.args
                .iter()
                .map(|&v| r.ir.uint(v).unwrap())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(pairs, [vec![12, 10], vec![4, 12]]);
    assert_eq!(
        code.iter()
            .filter(|i| matches!(i.op, Op::Binary { code: 0, flags: 1 }))
            .count(),
        2
    );
    assert_eq!(
        code.iter()
            .filter(|i| matches!(i.op, Op::Memory(Access::Offset { bytes: 4, .. })))
            .count(),
        2
    );
    let loads: Vec<_> = code
        .iter()
        .filter(|i| matches!(i.op, Op::Memory(Access::Load)))
        .collect();
    assert_eq!(loads.len(), 2);
    assert_eq!(code.last().unwrap().args[0], loads[1].result.unwrap());
}

#[test]
fn forward_inserts_in_loop_phis_and_extracted_branch_conditions() {
    let mut r = reader();
    let initial = r.push(3, Data::Zero).unwrap();
    let one = r.push(0, Data::Bits(1)).unwrap();
    let limit = r.push(3, Data::Packed(vec![2, 2])).unwrap();
    r.ir.blocks[0].exit = Exit::Jump(1);
    r.ir.blocks.extend([Block::default(), Block::default()]);
    let phi = add(&mut r, 1, 3, Op::Phi(vec![0, 1]), &[initial, 0]);
    let cmp = add(
        &mut r,
        1,
        4,
        Op::Compare {
            predicate: 36,
            flags: 0,
        },
        &[phi, limit],
    );
    let cond = add(&mut r, 1, 1, Op::Vector(Vector::Extract), &[cmp, one]);
    let lane = add(&mut r, 1, 0, Op::Vector(Vector::Extract), &[phi, one]);
    let inc = add(&mut r, 1, 0, Op::Binary { code: 0, flags: 0 }, &[lane, one]);
    let next = add(&mut r, 1, 3, Op::Vector(Vector::Insert), &[phi, inc, one]);
    r.ir.blocks[1].code[0].args[1] = next;
    r.ir.blocks[1].exit = Exit::Branch {
        cond,
        yes: 1,
        no: 2,
    };
    lower(&mut r).unwrap();
    let b = &r.ir.blocks[1];
    assert_eq!(b.code[0].args[1], b.code[0].result.unwrap());
    assert_eq!(b.code[1].args[1], inc);
    assert_eq!(b.exit.operand(), b.code[3].result);
    verify::check(&r.ir, None).unwrap();
}

#[test]
fn undefined_lanes_survive_until_used_and_indices_must_be_proven() {
    let make = |index: Data| {
        let mut r = reader();
        let empty = r.push(3, Data::Undef).unwrap();
        let value = r.push(0, Data::Bits(42)).unwrap();
        let zero = r.push(0, Data::Zero).unwrap();
        let index = r.push(2, index).unwrap();
        let v = raw(&mut r, 7, &[empty, value, zero], &[]);
        let x = raw(&mut r, 6, &[v, index], &[]);
        raw(&mut r, 2, &[x, zero], &[0]);
        r
    };
    let mut ok = make(Data::Zero);
    lower(&mut ok).unwrap();
    verify::check(&ok.ir, None).unwrap();
    let mut missing = make(Data::Bits(1));
    lower(&mut missing).unwrap();
    let e = verify::check(&missing.ir, None).err().unwrap();
    assert!(
        e.is_unsupported() && e.to_string().contains("live undef"),
        "{e}"
    );
    for index in [Data::Bits(2), Data::Bits(1 << 32), Data::Undef] {
        assert!(lower(&mut make(index)).unwrap_err().is_unsupported());
    }
    let mut dynamic = make(Data::Zero);
    let zero = dynamic.push(2, Data::Zero).unwrap();
    let index = add(
        &mut dynamic,
        0,
        2,
        Op::Binary { code: 0, flags: 0 },
        &[zero, zero],
    );
    dynamic.ir.blocks[0].code.rotate_right(1);
    dynamic.ir.blocks[0].code[2].args[1] = index;
    assert!(lower(&mut dynamic).unwrap_err().is_unsupported());
}

#[test]
fn reject_illegal_undef_before_erasing_a_vector_operand() {
    let mut r = reader();
    let v = r.push(3, Data::Zero).unwrap();
    let missing = r.push(0, Data::Undef).unwrap();
    let zero = r.push(0, Data::Zero).unwrap();
    raw(&mut r, 7, &[v, missing, zero], &[]);
    assert!(lower(&mut r)
        .unwrap_err()
        .to_string()
        .contains("illegal undef vector operand"));
}

#[test]
fn check_original_dominance_mask_and_bitcast_width_before_erasing_vectors() {
    let mut r = reader();
    let a = r.push(3, Data::Zero).unwrap();
    let mask = r.push(5, Data::Packed(vec![1, 2, 0])).unwrap();
    let v = raw(&mut r, 8, &[a, a, mask], &[]);
    assert_eq!(r.value_types[v], 5);
    let zero = r.push(0, Data::Zero).unwrap();
    raw(&mut r, 6, &[v, zero], &[]);
    r.ir.blocks[0].code.swap(0, 1);
    assert!(lower(&mut r).unwrap_err().to_string().contains("dominate"));
    r.ir.blocks[0].code.swap(0, 1);
    r.ir.values[mask].data = Data::Packed(vec![1, 4, 0]);
    assert!(lower(&mut r).unwrap_err().to_string().contains("mask"));
    let mut r = reader();
    let a = r.push(3, Data::Zero).unwrap();
    raw(&mut r, 3, &[a], &[2, 11]); // legal <2 x i32> to i64 needs a real repack
    assert!(lower(&mut r).unwrap_err().is_unsupported());
}

#[test]
fn vector_intrinsics_require_the_original_profile_name_and_result_shape() {
    let mut r = reader();
    let a = r.push(9, Data::Packed(vec![0, 0])).unwrap();
    let result = r.push(9, Data::Result).unwrap();
    let wrong = r.push(3, Data::Result).unwrap();
    let ty = r.intern(Type::Function(9, vec![0, 9])).unwrap();
    let callee = r
        .push(ty, Data::Function("dx.op.unary.v3f32".into()))
        .unwrap();
    let mut i = Inst {
        loc: Location {
            block: 0,
            instruction: 0,
        },
        result: Some(result),
        op: Op::Dx { opcode: 26, callee },
        args: vec![a],
    };
    let mut lanes = Lanes::default();
    assert!(lanes
        .intrinsic(&mut r, &i, 26, callee, &mut vec![])
        .unwrap_err()
        .to_string()
        .contains("expected dx.op.unary.v2f32"));
    r.ir.values[callee].data = Data::Function("dx.op.unary.v2f32".into());
    i.result = Some(wrong);
    assert!(!lanes
        .intrinsic(&mut r, &i, 26, callee, &mut vec![])
        .unwrap_err()
        .is_unsupported());
    i.result = Some(result);
    r.ir.blocks[0].code.push(i);
    // An apparent vector overload cannot opt an unversioned module into 1.9.
    assert!(lower(&mut r).is_err());
}
