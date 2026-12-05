use dxil_metal::{
    native_dxil::{translate, DispatchUses},
    CompileOptions, CompileRequest, DescriptorRange, DescriptorRangeType as Class, RootParameter,
    RootParameterKind, RootSignature, RootSignatureDesc, RootSignatureVersion,
};

const DXIL: &[u8] = include_bytes!("fixtures/dispatch_axis.cs.dxil");

fn signature(alias: bool) -> std::sync::Arc<RootSignature> {
    let range = |range_type, base_shader_register, offset| DescriptorRange {
        range_type,
        base_shader_register,
        register_space: 0,
        num_descriptors: 1,
        flags: 0,
        offset_in_descriptors_from_table_start: offset,
    };
    let mut ranges = (0..5)
        .map(|n| range(Class::Srv, n, if alias && n == 1 { 0 } else { n }))
        .collect::<Vec<_>>();
    ranges.push(range(Class::Uav, 0, 5));
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_0,
        flags: 0,
        parameters: vec![RootParameter {
            visibility: 0,
            kind: RootParameterKind::DescriptorTable(ranges),
        }],
        static_samplers: vec![],
    })
}

#[test]
fn original_and_compiled_consumers_agree_for_the_actual_grid() {
    let root = signature(false);
    let proof = DispatchUses::from_dxil(DXIL, &root).unwrap().unwrap();
    let translated = translate(&CompileRequest::new(
        DXIL,
        Some(&root),
        &CompileOptions::default(),
    ))
    .unwrap();
    assert_eq!(proof.bindings(), translated.access);
    let unused = |threads, groups| {
        proof
            .unused(threads, groups)
            .map(|(n, a)| {
                assert_eq!(&translated.access[n], a);
                assert_eq!(a.class, Class::Srv);
                a.register
            })
            .collect::<Vec<_>>()
    };
    // Case 5 shares t3 with a query after the join. The first uncovered
    // label is 3. The second group contains both case 2 and the default.
    let threads = [2, 1, 2];
    assert_eq!(unused(threads, [1, 1, 1]), [1, 2, 4]);
    assert_eq!(unused(threads, [1, 1, 2]), [2]);
    assert!(unused(threads, [1, 1, 3]).is_empty());
    assert!(unused([2, 1, 1], [1; 3]).is_empty());
    assert!(unused(threads, [1, 0, 1]).is_empty());
    assert!(unused(threads, [65536, 1, 1]).is_empty());
    assert!(unused(threads, [u32::MAX, 1, 1]).is_empty());
    assert!(DispatchUses::from_dxil(&DXIL[..DXIL.len() / 2], &root).is_err());
}

#[test]
fn a_second_range_at_the_same_root_offset_blocks_exclusion() {
    let root = signature(true);
    let proof = DispatchUses::from_dxil(DXIL, &root).unwrap().unwrap();
    assert_eq!(
        proof
            .unused([2, 1, 2], [1; 3])
            .map(|(_, a)| a.register)
            .collect::<Vec<_>>(),
        [2, 4]
    );
}
