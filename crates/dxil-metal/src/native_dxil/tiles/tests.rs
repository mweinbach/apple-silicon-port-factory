use super::*;
use crate::{native_dxil as dx, CompileOptions, CompileRequest, RootSignatureDesc};
use std::sync::Arc;

const PAINT: &[u8] = include_bytes!("../../../tests/fixtures/image_tiles_paint.cs.dxil");
const STAMP: &[u8] = include_bytes!("../../../tests/fixtures/image_tiles_stamp.cs.dxil");
const CONDITIONAL: &[u8] =
    include_bytes!("../../../tests/fixtures/image_tiles_conditional.cs.dxil");

fn root() -> Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc::covering_bindings([
        (Class::Srv, 0, 5, 1),
        (Class::Uav, 0, 3, 1),
        (Class::Uav, 0, 7, 1),
    ]))
}

#[test]
fn require_both_unconditional_stores_and_the_complete_loaded_plan() {
    let root = root();
    let source = || TiledStores::from_dxil(PAINT, &root).unwrap().unwrap();
    let mut rows = dx::translate(&CompileRequest::new(
        PAINT,
        Some(&root),
        &CompileOptions::default(),
    ))
    .unwrap()
    .access;
    let proof = source().for_library(&rows).unwrap();
    assert_eq!(proof.bindings(), rows);
    assert_eq!(rows[proof.list()].register, 5);
    let mut outputs: Vec<_> = proof
        .destinations()
        .iter()
        .map(|&n| rows[n].register)
        .collect();
    outputs.sort();
    assert_eq!(outputs, [3, 7]);
    rows.swap(0, 1);
    assert!(source().for_library(&rows).is_none());
    rows.swap(0, 1);
    rows[proof.list()].register += 1;
    assert!(source().for_library(&rows).is_none());
    rows[proof.list()].register -= 1;
    rows[proof.destinations()[1]].float16_filter = true;
    assert!(source().for_library(&rows).is_none());
    assert_eq!(TiledStores::from_dxil(CONDITIONAL, &root).unwrap(), None);
    assert!(TiledStores::from_dxil(&PAINT[..40], &root).is_err());
}

#[test]
fn a_single_output_still_requires_its_exact_whole_store() {
    let root = root();
    let source = || TiledStores::from_dxil(STAMP, &root).unwrap().unwrap();
    let mut rows = dx::translate(&CompileRequest::new(
        STAMP,
        Some(&root),
        &CompileOptions::default(),
    ))
    .unwrap()
    .access;
    let proof = source().for_library(&rows).unwrap();
    let &[out] = proof.destinations() else {
        panic!("expected one destination")
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[out].register, 3);
    assert_eq!(rows[proof.list()].register, 5);
    rows[out].read = true;
    assert!(source().for_library(&rows).is_none());

    let (c, profile, _, _, module) = dx::checked_module(STAMP, Some(ShaderStage::Compute)).unwrap();
    let mut ir = dx::decode::import(&module, &c, profile).unwrap();
    let plan = dx::verify::prepare(&mut ir, Some(&root)).unwrap();
    assert!(derive(&ir, &plan).is_some());
    let store = ir.blocks[0]
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 67, .. }))
        .unwrap();
    ir.blocks[0].code[store].args.swap(1, 2);
    assert!(derive(&ir, &plan).is_none());
    ir.blocks[0].code.remove(store);
    assert!(derive(&ir, &plan).is_none());
}

// Perturb one edge or operation of the already imported graph. All
// variants still have exactly the original reflection and binding plan.
#[test]
fn refuse_nearby_coordinate_and_write_patterns() {
    let root = root();
    let (c, profile, _, _, module) = dx::checked_module(PAINT, Some(ShaderStage::Compute)).unwrap();
    for change in 0..11 {
        let mut ir = dx::decode::import(&module, &c, profile).unwrap();
        let plan = dx::verify::prepare(&mut ir, Some(&root)).unwrap();
        assert!(derive(&ir, &plan).is_some());
        let constant = |n| {
            (0..ir.values.len())
                .find(|&id| ir.uint(id).ok() == Some(n))
                .unwrap()
        };
        let (zero, one, three, seven) = (constant(0), constant(1), constant(3), constant(7));
        let code = &mut ir.blocks[0].code;
        let op = |k| {
            code.iter()
                .position(|i| matches!(i.op, Op::Dx { opcode, .. } if opcode == k))
                .unwrap()
        };
        let (thread, load, store) = (op(93), op(139), op(67));
        let low = code
            .iter()
            .position(|i| matches!(i.op, Op::Binary { code: 7, flags: 0 }))
            .unwrap();
        match change {
            0 => ir.threads = [32, 2, 1],
            1 => code[thread].args[0] = one,
            2 => code[load].args[1] = zero,
            3 => code[load].args[2] = three,
            4 => code[low].args[1] = seven,
            5 => code[low].op = Op::Binary { code: 7, flags: 1 },
            6 => code[store].args.swap(1, 2),
            7 => code[store].args[8] = one,
            8 => {
                code.remove(store);
            }
            9 => {
                let dest = code[store].args[0];
                code.iter_mut()
                    .rfind(|i| matches!(i.op, Op::Dx { opcode: 67, .. }))
                    .unwrap()
                    .args[0] = dest;
            }
            _ => {
                for i in code
                    .iter_mut()
                    .filter(|i| matches!(i.op, Op::Dx { opcode: 67, .. }))
                {
                    i.args.swap(1, 2);
                }
            }
        }
        assert_eq!(derive(&ir, &plan), None, "accepted change {change}");
    }
}
