use dxil_metal::{
    native_dxil::{translate, TiledStores},
    CompileOptions, CompileRequest, DescriptorRangeType as Class, RootSignature, RootSignatureDesc,
};

const WRITE: &[u8] = include_bytes!("fixtures/tiled_gather_writeTile.cs.dxil");
const READ: &[u8] = include_bytes!("fixtures/tiled_gather_readTile.cs.dxil");
const SKIP: &[u8] = include_bytes!("fixtures/tiled_gather_skipLane.cs.dxil");
const STAMP: &[u8] = include_bytes!("fixtures/image_tiles_stamp.cs.dxil");

#[test]
fn gather_is_a_separate_proof_with_the_same_address_and_library_checks() {
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_bindings([
        (Class::Srv, 0, 0, 2),
        (Class::Srv, 0, 5, 1),
        (Class::Uav, 0, 3, 1),
        (Class::Uav, 0, 7, 1),
        (Class::Sampler, 0, 0, 1),
    ]));
    let proof = |s| TiledStores::including_gathers(s, &root).unwrap();
    assert_eq!(proof(STAMP), TiledStores::from_dxil(STAMP, &root).unwrap());
    assert!(!proof(STAMP).unwrap().uses_gather());
    assert!(proof(SKIP).is_none());
    for (code, writes) in [(WRITE, 1), (READ, 2)] {
        assert!(TiledStores::from_dxil(code, &root).unwrap().is_none());
        let mut rows = translate(&CompileRequest::new(
            code,
            Some(&root),
            &CompileOptions::default(),
        ))
        .unwrap()
        .access;
        let p = proof(code).unwrap().for_library(&rows).unwrap();
        assert!(p.uses_gather());
        assert_eq!(rows[p.list()].register, 5);
        assert_eq!(p.destinations().len(), writes);
        let sampler = rows.iter_mut().find(|a| a.class == Class::Sampler).unwrap();
        sampler.register += 1;
        assert!(proof(code).unwrap().for_library(&rows).is_none());
    }
}
