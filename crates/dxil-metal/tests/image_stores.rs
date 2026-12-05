use dxil_metal::{
    native_dxil::{translate, ImageOffset, ImageStore, ImageStores},
    CompileOptions, CompileRequest, DescriptorRange, DescriptorRangeType as Class, RootParameter,
    RootParameterKind, RootSignature, RootSignatureDesc, RootSignatureVersion,
};

fn root(overlap: bool) -> std::sync::Arc<RootSignature> {
    let table = [Class::Srv, Class::Uav, Class::Cbv]
        .into_iter()
        .enumerate()
        .map(|(i, range_type)| DescriptorRange {
            range_type,
            register_space: 0,
            base_shader_register: 0,
            num_descriptors: 1,
            flags: 0,
            offset_in_descriptors_from_table_start: if overlap && i == 1 { 0 } else { i as u32 },
        })
        .collect();
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_0,
        flags: 0,
        parameters: vec![RootParameter {
            visibility: 0,
            kind: RootParameterKind::DescriptorTable(table),
        }],
        static_samplers: vec![],
    })
}

#[test]
fn prove_the_actual_coordinates_and_complete_plan() {
    let root = root(false);
    for (dxil, shifted) in [
        (&include_bytes!("fixtures/volume_shifted.cs.dxil")[..], true),
        (&include_bytes!("fixtures/volume_fixed.cs.dxil")[..], false),
    ] {
        let copy = ImageStores::from_dxil(dxil, &root).unwrap().unwrap();
        let t = translate(&CompileRequest::new(
            dxil,
            Some(&root),
            &CompileOptions::default(),
        ))
        .unwrap();
        assert_eq!(copy.bindings(), t.access);
        let row = |class| t.access.iter().position(|a| a.class == class).unwrap();
        assert_eq!(
            copy.stores(),
            [ImageStore {
                volume_source: Some(row(Class::Srv)),
                destination: row(Class::Uav),
                unconditional: true
            }]
        );
        let word = |byte| {
            shifted.then(|| ImageOffset {
                row: row(Class::Cbv),
                byte,
            })
        };
        assert_eq!(copy.offsets(), [word(24), None, word(16)]);
        assert_eq!(copy.extent([3, 2, 2], [2, 3, 4]), Some([6, 6, 8]));
        assert_eq!(copy.extent([3, 2, 2], [1, 1, 0]), None);
        assert_eq!(copy.extent([3, 2, 2], [65536, 1, 1]), None);
        assert_eq!(copy.extent([3, 2, 1], [2, 3, 4]), None);
        let mut rows = t.access;
        let copy = copy.for_library(&rows).unwrap();
        rows[0].register += 1;
        assert!(copy.for_library(&rows).is_none());
    }
}

#[test]
fn decline_partial_nonidentity_or_dependent_stores() {
    for dxil in [
        &include_bytes!("fixtures/volume_conditional.cs.dxil")[..],
        &include_bytes!("fixtures/volume_permuted.cs.dxil")[..],
        &include_bytes!("fixtures/volume_readsDestination.cs.dxil")[..],
    ] {
        assert_eq!(ImageStores::from_dxil(dxil, &root(false)).unwrap(), None);
    }
    let dxil = include_bytes!("fixtures/volume_fixed.cs.dxil");
    assert_eq!(ImageStores::from_dxil(dxil, &root(true)).unwrap(), None);
    assert!(ImageStores::from_dxil(&dxil[..40], &root(false)).is_err());
}

#[test]
fn distinguish_conditional_stores_from_full_coverage() {
    let table = [Class::Srv, Class::Srv, Class::Uav, Class::Uav]
        .into_iter()
        .enumerate()
        .map(|(i, range_type)| DescriptorRange {
            range_type,
            register_space: 0,
            base_shader_register: i as u32 % 2,
            num_descriptors: 1,
            flags: 0,
            offset_in_descriptors_from_table_start: i as u32,
        })
        .collect();
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_0,
        flags: 0,
        parameters: vec![RootParameter {
            visibility: 0,
            kind: RootParameterKind::DescriptorTable(table),
        }],
        static_samplers: vec![],
    });
    let dxil = include_bytes!("fixtures/image_stores_update.cs.dxil");
    let proof = ImageStores::from_dxil(dxil, &rs).unwrap().unwrap();
    let t = translate(&CompileRequest::new(
        dxil,
        Some(&rs),
        &CompileOptions::default(),
    ))
    .unwrap();
    assert_eq!(proof.bindings(), t.access);
    assert_eq!(proof.stores().len(), 2);
    for store in proof.stores() {
        assert_eq!(store.volume_source, None);
        let b = &t.access[store.destination];
        assert_eq!(b.class, Class::Uav);
        assert_eq!(store.unconditional, b.register == 1);
    }
    assert_eq!(proof.offsets(), [None; 3]);
    assert_eq!(proof.extent([4, 3, 1], [2, 2, 1]), Some([8, 6, 1]));
    assert_eq!(proof.extent([4, 3, 1], [2, 2, 2]), None);
    assert_eq!(proof.for_library(&t.access).unwrap().bindings(), t.access);
    // Matching an older plan may discard a filter permission. It must
    // never mint one for a store or hide a changed binding.
    let mut forged = t.access.to_vec();
    let i = forged.iter().position(|a| a.class == Class::Uav).unwrap();
    forged[i].float16_filter = true;
    let derive = || ImageStores::from_dxil(dxil, &rs).unwrap().unwrap();
    assert!(derive().for_library(&forged).is_none());
    forged[i].float16_filter = false;
    forged[i].register += 1;
    assert!(derive().for_library(&forged).is_none());
    let duplicate = include_bytes!("fixtures/image_stores_duplicate.cs.dxil");
    assert_eq!(ImageStores::from_dxil(duplicate, &rs).unwrap(), None);
}
