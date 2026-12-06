use super::*;
pub(super) mod coherence;

#[test]
fn decline_ambiguous_extension_slots() {
    let opts = CompileOptions::default();
    let bytes = include_bytes!("../fixtures/extension_sized.dxil");
    let e = translate(&CompileRequest::new(bytes, None, &opts)).unwrap_err();
    assert!(e.is_unsupported() && e.to_string().contains("NVAPI"), "{e}");
}

pub(super) const COUNTERS: [&[u8]; 2] = [
    include_bytes!("../fixtures/counters65.dxil"),
    include_bytes!("../fixtures/counters66.dxil"),
];
pub(super) const DIRECT: &[u8] = include_bytes!("../fixtures/direct_counter.dxil");
pub(super) const DATA_RMW: &[u8] = include_bytes!("../fixtures/counter_data.dxil");

pub(super) fn table_root(count: u32) -> std::sync::Arc<RootSignature> {
    root(vec![Param::DescriptorTable(vec![range(
        Class::Uav,
        0,
        count,
        0,
    )])])
}

#[test]
fn table_and_heap_counters_are_effectful_and_require_live_proof() {
    let opts = CompileOptions::default();
    let rs = table_root(5);
    for bytes in COUNTERS {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let original = translate_unoptimized(&req).unwrap();
        let optimized = translate(&req).unwrap();
        assert_eq!(original.access, optimized.access);
        // The increment in the last conditional has no consumer. It
        // must still execute independently of the two returned tickets.
        for (t, destinations) in [(original, 3), (optimized, 2)] {
            assert_eq!(
                t.msl.matches(" = slot.counter.atomic_fetch_add(").count(),
                destinations
            );
            assert_eq!(t.access.len(), 5);
            for r in &t.access[..4] {
                assert!(r.counter && !r.globally_coherent && r.read && r.write && !r.atomic);
                assert!(!r.uses_atomic_buffer_words(&t.access, None));
                assert!(r
                    .check_descriptor(&crate::runtime::DescriptorTableEntry::NULL)
                    .is_err());
            }
            assert!(!t.access[4].counter);
            assert_eq!(t.msl.matches("slot.counter.atomic_fetch_add(").count(), 3);
            assert_eq!(t.msl.matches("slot.counter.atomic_fetch_sub(").count(), 2);
            assert_eq!(t.msl.matches(")).x - 1u;").count(), 2);
            assert!(!t.msl.contains("pf_atomic_store(p,"));
            assert!(!t.msl.contains("pf_atomic_load(p,"));
        }
    }
    let rs = selections::direct_root();
    let t = translate(&CompileRequest::new(DIRECT, Some(&rs), &opts)).unwrap();
    assert!(t.access.iter().any(|r| r.counter
        && r.nonuniform
        && !r.atomic
        && matches!(r.binding, Binding::Heap { .. })));
}

#[test]
fn counter_and_data_interlocked_paths_are_independent() {
    let opts = CompileOptions::default();
    let rs = table_root(1);
    let req = CompileRequest::new(DATA_RMW, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        let a = &t.access[0];
        assert!(a.counter && a.atomic && a.uses_atomic_buffer_words(&t.access, None));
        assert!(t.msl.contains("slot.counter.atomic_fetch_add("));
        assert!(t.msl.contains("atomic_fetch_add_explicit(cell"));
        assert!(t.msl.contains("pf_atomic_store(p,"));
    }

    // The counter still participates in device publication checks. Mark
    // the independent raw output coherent on the legacy (unannotated) IR.
    let mut ir = imported(COUNTERS[0]);
    ir.resources
        .iter_mut()
        .find(|r| r.register == 4)
        .unwrap()
        .globally_coherent = true;
    let e = verify::check(&ir, Some(&table_root(5))).err().unwrap();
    assert!(
        e.is_unsupported() && e.to_string().contains("noncoherent interlocked"),
        "{e}"
    );
}

#[test]
fn counter_declarations_psv_annotations_and_deltas_must_agree() {
    let opts = CompileOptions::default();
    let rs = table_root(5);
    let wrong_root = root(vec![
        storage::uav(0),
        Param::DescriptorTable(vec![range(Class::Uav, 1, 4, 0)]),
    ]);
    let err = translate(&CompileRequest::new(COUNTERS[0], Some(&wrong_root), &opts)).unwrap_err();
    assert!(err.to_string().contains("root address"), "{err}");

    let mut ir = imported(COUNTERS[0]);
    let inst = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, ir::Op::Dx { opcode: 70, .. }))
        .unwrap();
    ir.values[inst.args[1]].data = ir::Data::Bits(0);
    let err = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(err.to_string().contains("delta"), "{err}");

    // DXC annotates GetDimensions on u2 without the counter bit. Reusing
    // that handle for the following ignored increment must fail even though
    // another annotation and the declaration both have a counter.
    let mut ir = imported(COUNTERS[1]);
    let plain = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, ir::Op::Dx { opcode: 72, .. }))
        .unwrap()
        .args[0];
    let update = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .filter(|i| matches!(i.op, ir::Op::Dx { opcode: 70, .. }))
        .last()
        .unwrap();
    update.args[0] = plain;
    let err = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(
        err.to_string().contains("bufferUpdateCounter requires"),
        "{err}"
    );

    for bytes in COUNTERS {
        let mut ir = imported(bytes);
        ir.resources[0].counter = false;
        let err = verify::check(&ir, Some(&rs)).err().unwrap();
        assert!(
            err.to_string().contains("counter") || err.to_string().contains("annotation"),
            "{err}"
        );
        let mut bad = bytes.to_vec();
        let psv = bad.windows(4).position(|b| b == b"PSV0").unwrap() + 8;
        let first = psv + 12 + u32::from_le_bytes(bad[psv..psv + 4].try_into().unwrap()) as usize;
        assert_eq!(bad[first], 9);
        bad[first] = 8;
        let err = translate(&CompileRequest::new(&bad, Some(&rs), &opts)).unwrap_err();
        assert!(err.to_string().contains("PSV"), "{err}");
    }
}
