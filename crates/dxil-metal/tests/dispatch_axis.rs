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

#[test]
fn complete_plan_includes_empty_gather_and_nonempty_sample_links() {
    use dxil_metal::native_dxil::indexed;
    let dxil = include_bytes!("fixtures/dispatch_axis_samples.cs.dxil");
    let mut desc = signature(false).desc().clone();
    desc.parameters.push(RootParameter {
        visibility: 0,
        kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
            range_type: Class::Sampler,
            base_shader_register: 0,
            register_space: 0,
            num_descriptors: 1,
            flags: 0,
            offset_in_descriptors_from_table_start: 0,
        }]),
    });
    let root = RootSignature::new_deferred(desc);
    let proof = DispatchUses::from_dxil(dxil, &root).unwrap().unwrap();
    let emitted = translate(&CompileRequest::new(
        dxil,
        Some(&root),
        &CompileOptions::default(),
    ))
    .unwrap();
    let rows = proof.bindings();
    assert_eq!(rows, emitted.access);
    assert!(indexed::matches_optimized_access(dxil, &root, rows).unwrap());
    let sampler = rows.iter().position(|a| a.class == Class::Sampler).unwrap() as u32;
    let srv = |n| {
        rows.iter()
            .find(|a| a.class == Class::Srv && a.register == n)
            .unwrap()
    };
    assert_eq!(srv(0).packed_samplers.as_deref(), Some([].as_slice()));
    assert!(!srv(0).float16_filter);
    assert!(srv(1).float16_filter);
    assert!(!srv(0).fractional_lod);
    assert!(srv(1).fractional_lod);
    assert_eq!(
        srv(1).packed_samplers.as_deref(),
        Some([sampler].as_slice())
    );
    assert_eq!(
        proof
            .unused([1; 3], [1; 3])
            .map(|(_, a)| a)
            .collect::<Vec<_>>(),
        [srv(1)]
    );
    let reconstructed = || DispatchUses::from_dxil(dxil, &root).unwrap().unwrap();
    assert_eq!(reconstructed().for_library(rows).unwrap().bindings(), rows);
    let mut old = rows.to_vec();
    for a in &mut old {
        a.fractional_lod = false;
    }
    assert_eq!(reconstructed().for_library(&old).unwrap().bindings(), old);
    assert!(indexed::matches_optimized_access(dxil, &root, &old).unwrap());
    let mut forged = old.clone();
    forged[0].register ^= 1;
    assert!(reconstructed().for_library(&forged).is_none());
    assert!(!indexed::matches_optimized_access(dxil, &root, &forged).unwrap());
    for a in &mut old {
        a.float16_filter = false;
    }
    assert_eq!(reconstructed().for_library(&old).unwrap().bindings(), old);
    assert!(indexed::matches_optimized_access(dxil, &root, &old).unwrap());
    old.iter_mut()
        .find(|a| a.packed_samplers.is_some())
        .unwrap()
        .packed_samplers = None;
    assert!(reconstructed().for_library(&old).is_none());
    assert!(!indexed::matches_optimized_access(dxil, &root, &old).unwrap());
}
