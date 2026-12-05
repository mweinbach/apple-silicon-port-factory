use super::super::{decode, ir::*, stream, verify, Error};
use crate::dxbc::{Container, FOURCC_DXIL};

// Mutate parsed IR to exercise cases DXC deliberately does not produce.
fn fragment() -> Shader {
    import(include_bytes!(
        "../../../tests/fixtures/native_graphics_system.ps.dxil"
    ))
}

fn import(bytes: &[u8]) -> Shader {
    let c = Container::parse(bytes).unwrap();
    let bits = crate::bitcode::dxil_part_bitcode(c.part(FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&stream::module(bits).unwrap(), &c, c.program().unwrap()).unwrap()
}

#[test]
fn declared_blend_alpha_still_needs_a_store_and_dropped_lanes_still_need_valid_columns() {
    use crate::{FragmentComponent, FragmentProjection, FragmentTarget};
    let mut ir = import(include_bytes!(
        "../../../tests/fixtures/native_graphics.ps.dxil"
    ));
    let mut projection = FragmentProjection::default();
    projection.colors[0] = Some(FragmentTarget {
        component: FragmentComponent::Float,
        mask: 9,
        width: 4,
    });
    projection.blend_alpha_only = 1;
    ir.graphics
        .as_mut()
        .unwrap()
        .project_outputs(&projection)
        .unwrap();
    let ps = ir.graphics.as_ref().unwrap();
    assert_eq!(ps.linked.unwrap().unspecified_alpha, 0);
    ps.check_stage(&ir).unwrap();
    let index = ir.blocks[0]
        .code
        .iter()
        .position(|i| {
            matches!(i.op, Op::Dx { opcode: 5, .. })
                && ir.uint(i.args[0]) == Ok(0)
                && ir.uint(i.args[2]) == Ok(3)
        })
        .unwrap();
    ir.blocks[0].code.remove(index);
    let err = ps.check_stage(&ir).unwrap_err();
    assert!(
        matches!(&err, Error::Unsupported(s) if s.contains("incomplete SV_TARGET0")),
        "{err}"
    );
    let err = super::Interface::link_writes(&mut ir).unwrap_err();
    assert!(
        matches!(&err, Error::Unsupported(s) if s.contains("no source store for required lanes 0x8")),
        "{err}"
    );

    projection.colors[0] = Some(FragmentTarget {
        component: FragmentComponent::Uint,
        mask: 1,
        width: 1,
    });
    projection.blend_alpha_only = 0;
    projection.r32_uint = 1;
    ir.graphics
        .as_mut()
        .unwrap()
        .project_outputs(&projection)
        .unwrap();
    let ps = ir.graphics.as_ref().unwrap();
    ps.check_stage(&ir).unwrap();
    let green = ir.blocks[0]
        .code
        .iter()
        .position(|i| {
            matches!(i.op, Op::Dx { opcode: 5, .. })
                && ir.uint(i.args[0]) == Ok(0)
                && ir.uint(i.args[2]) == Ok(1)
        })
        .unwrap();
    ir.blocks[0].code[green].args[2] = ir.values.len();
    ir.values.push(Value {
        ty: BYTE,
        data: Data::Bits(4),
    });
    let err = ps.check_stage(&ir).unwrap_err();
    assert!(
        matches!(&err, Error::Invalid(s) if s.contains("column 4 outside")),
        "{err}"
    );
}

#[test]
fn no_threadgroup_storage_in_raster_stages() {
    use super::super::memory::{Global, SHARED};
    let mut ir = fragment();
    let base = ir.values.len();
    ir.values.push(Value {
        ty: Ty::Pointer {
            space: SHARED,
            scalar: Some(Scalar::U32),
        },
        data: Data::Address { base, bytes: 0 },
    });
    ir.globals.insert(
        base,
        Global {
            name: "scratch".into(),
            words: 1,
            initial: None,
        },
    );
    let err = verify::check(&ir, None).err().unwrap();
    assert!(
        matches!(err, Error::Unsupported(ref s) if s.contains("threadgroup")),
        "{err}"
    );
}

#[test]
fn standalone_depth_and_coverage_still_require_stores_on_every_surviving_path() {
    let mut ir = fragment();
    ir.graphics.as_mut().unwrap().standalone_outputs(0).unwrap();
    verify::check(&ir, None).unwrap();
    let index = ir.blocks[2]
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 5, .. }) && ir.uint(i.args[0]).unwrap() == 0)
        .unwrap();
    // Move the depth store out of the join, leaving one path unwritten.
    let store = ir.blocks[2].code.remove(index);
    ir.blocks[1].code.push(store);
    let err = verify::check(&ir, None).err().unwrap();
    assert!(
        matches!(err, Error::Unsupported(ref s) if s.contains("incomplete SV_DEPTHLESSEQUAL")),
        "{err}"
    );

    // The same write in the entry block reaches both arms.
    let store = ir.blocks[1].code.pop().unwrap();
    ir.blocks[0].code.push(store);
    verify::check(&ir, None).unwrap();

    let coverage = ir.blocks[2]
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 5, .. }) && ir.uint(i.args[0]) == Ok(1))
        .unwrap();
    let store = ir.blocks[2].code.remove(coverage);
    ir.blocks[1].code.push(store);
    let err = verify::check(&ir, None).err().unwrap();
    assert!(
        matches!(err, Error::Unsupported(ref s) if s.contains("incomplete SV_COVERAGE")),
        "{err}"
    );
}

#[test]
fn discard_only_relaxes_writes_when_proven_and_never_hides_bad_ir() {
    let mut ir = fragment();
    let stores = &ir.blocks[2].code;
    let index = stores
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 5, .. }) && ir.uint(i.args[0]) == Ok(0))
        .unwrap();
    // One branch still reaches the join without a depth write.
    let store = ir.blocks[2].code.remove(index);
    ir.blocks[1].code.push(store);
    let callee = ir.values.len();
    ir.values.push(Value {
        ty: Ty::Other,
        data: Data::Function("dx.op.discard".into()),
    });
    let condition = ir.values.len();
    ir.values.push(Value {
        ty: BOOL,
        data: Data::Zero,
    });
    let dynamic = ir.blocks[0].exit.operand().unwrap();
    ir.blocks[0].code.push(Inst {
        loc: Location {
            block: 0,
            instruction: 100,
        },
        result: None,
        op: Op::Dx { opcode: 82, callee },
        args: vec![condition],
    });
    for arg in [condition, dynamic] {
        ir.blocks[0].code.last_mut().unwrap().args[0] = arg;
        let e = verify::check(&ir, None).err().unwrap();
        assert!(
            matches!(e, Error::Unsupported(ref s) if s.contains("incomplete SV_DEPTH")),
            "{e}"
        );
    }
    ir.blocks[0].code.last_mut().unwrap().args[0] = condition;
    ir.values[condition].data = Data::Bits(1);
    verify::check(&ir, None).unwrap();
    let bad_column = ir.values.len();
    ir.values.push(Value {
        ty: BYTE,
        data: Data::Bits(9),
    });
    ir.blocks[1].code.last_mut().unwrap().args[2] = bad_column;
    let e = verify::check(&ir, None).err().unwrap();
    assert!(
        matches!(e, Error::Invalid(ref s) if s.contains("column 9 outside")),
        "{e}"
    );
}

#[test]
fn reject_missing_row_and_column_without_reading_adjacent_semantics() {
    for (operand, ty, value, reason) in [
        (1, UINT, 99, "unknown signature element"),
        (2, BYTE, 1, "column 1 outside SV_PRIMITIVEID"),
    ] {
        let mut ir = fragment();
        let bad = ir.values.len();
        ir.values.push(Value {
            ty,
            data: Data::Bits(value),
        });
        let load = &mut ir.blocks[0].code[0];
        assert!(matches!(load.op, Op::Dx { opcode: 4, .. }));
        load.args[operand] = bad;
        let err = verify::check(&ir, None).err().unwrap();
        assert!(
            matches!(err, Error::Invalid(ref s) if s.contains(reason)),
            "{err}"
        );
        assert!(err.to_string().contains("block 0 instruction 0"));
    }
}
