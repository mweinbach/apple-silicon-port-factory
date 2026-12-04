use super::super::*;
use crate::{RootSignature, RootSignatureDesc};

const ORIGINAL: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/rayquery.cs.dxil");

fn import(bytes: &[u8]) -> ir::Shader {
    let c = dxbc::Container::parse(bytes).unwrap();
    let bits = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&stream::module(bits).unwrap(), &c, c.program().unwrap()).unwrap()
}

#[test]
fn original_scene_declarations_use_header_addresses() {
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(ORIGINAL).unwrap());
    let ir = import(ORIGINAL);
    let plan = bindings::Plan::new(&ir.resources, Some(&root), 0).unwrap();
    let scenes: Vec<_> = plan
        .access
        .iter()
        .filter(|r| r.kind == ResourceKind::AccelerationStructure)
        .map(|r| (r.register, r.binding))
        .collect();
    assert_eq!(
        scenes,
        [
            (
                0,
                Binding::Table {
                    offset: 0,
                    index: 0
                }
            ),
            (1, Binding::Root { offset: 8 }),
        ]
    );
}
