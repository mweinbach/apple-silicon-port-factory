use super::super::{decode, ir::*, stream, verify, Error};
use crate::dxbc::{Container, FOURCC_DXIL};

// Mutate parsed IR to exercise cases DXC deliberately does not produce.
fn fragment() -> Shader {
    let bytes = include_bytes!("../../../tests/fixtures/native_graphics_system.ps.dxil");
    let c = Container::parse(bytes).unwrap();
    let bits = crate::bitcode::dxil_part_bitcode(c.part(FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&stream::module(bits).unwrap(), &c, c.program().unwrap()).unwrap()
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
fn every_return_path_must_write_all_output_lanes() {
    let mut ir = fragment();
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
