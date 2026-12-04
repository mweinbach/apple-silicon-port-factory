use super::*;

pub(in crate::native_dxil::tests) const PUBLISH: [&[u8]; 3] = [
    include_bytes!("../../fixtures/publish65.dxil"),
    include_bytes!("../../fixtures/publish66.dxil"),
    include_bytes!("../../fixtures/publish68.dxil"),
];
pub(in crate::native_dxil::tests) const LOCAL: &[u8] =
    include_bytes!("../../fixtures/local_scope68.dxil");

pub(in crate::native_dxil::tests) fn publish_root() -> std::sync::Arc<RootSignature> {
    root(vec![
        storage::uav(0),
        Param::DescriptorTable(vec![range(Class::Uav, 1, 3, 0)]),
    ])
}

#[test]
fn coherent_access_and_execution_scope_are_independent() {
    let opts = CompileOptions::default();
    let rs = publish_root();
    for dxil in PUBLISH {
        let req = CompileRequest::new(dxil, Some(&rs), &opts);
        for t in [
            translate(&req).unwrap(),
            translate_unoptimized(&req).unwrap(),
        ] {
            assert!(t.access[..3]
                .iter()
                .all(|a| a.globally_coherent && !a.counter));
            assert!(t.access[2].atomic);
            assert!(!t.access[3].globally_coherent);
            assert!(t.access[1].needs_texture_read_write(&t.access));
            assert!(t.msl.contains("constant PFCoherentAddress*"));
            assert!(t.msl.contains("constant PFCoherentBuffer& slot"));
            assert!(t.msl.contains("coherent(device) device atomic_uint* cell"));
            assert!(t
                .msl
                .contains("access::read_write, memory_coherence_device"));
            assert_eq!(t.msl.matches("threadgroup_barrier(").count(), 1);
            assert_eq!(
                t.msl
                    .matches("memory_order_seq_cst, thread_scope_device")
                    .count(),
                3
            );
            let update = t.msl.find("atomic_fetch_add_explicit(cell").unwrap();
            assert!(t.msl[..update].contains("atomic_thread_fence("));
            assert!(t.msl[update..].contains("atomic_thread_fence("));
        }
    }
}

#[test]
fn coherent_storage_does_not_promote_a_group_scope_barrier() {
    let opts = CompileOptions::default();
    let rs = publish_root();
    let t = translate(&CompileRequest::new(LOCAL, Some(&rs), &opts)).unwrap();
    assert!(t.access.iter().any(|a| a.globally_coherent));
    assert!(t.msl.contains(
        "threadgroup_barrier(mem_flags::mem_device | mem_flags::mem_texture, thread_scope_threadgroup)"
    ));
    assert!(!t.msl.contains("thread_scope_device"));
}

#[test]
fn group_sync_group_uav_and_one_sided_fences_cannot_publish() {
    let opts = CompileOptions::default();
    let rs = publish_root();
    let negatives: [&[u8]; 4] = [
        include_bytes!("../../fixtures/group_only66.dxil"),
        include_bytes!("../../fixtures/handle_only68.dxil"),
        include_bytes!("../../fixtures/conditional66.dxil"),
        include_bytes!("../../fixtures/backedge66.dxil"),
    ];
    for bytes in negatives {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for e in [
            translate(&req).unwrap_err(),
            translate_unoptimized(&req).unwrap_err(),
        ] {
            assert!(
                e.is_unsupported() && e.to_string().contains("device-scope UAV fence before"),
                "{e}"
            );
        }
    }

    for (which, mode, why) in [(0, 4, "before"), (1, 13, "after"), (1, 9, "after")] {
        let mut ir = imported(PUBLISH[1]);
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .filter(|i| matches!(i.op, ir::Op::Dx { opcode: 80, .. }))
            .nth(which)
            .unwrap();
        i.args[0] = ir.values.len();
        ir.values.push(ir::Value {
            ty: ir::UINT,
            data: ir::Data::Bits(mode),
        });
        let e = verify::check(&ir, Some(&rs)).err().unwrap();
        assert!(e.is_unsupported() && e.to_string().contains(why), "{e}");
    }
}

#[test]
fn annotations_and_supported_coherent_shapes_are_checked() {
    let rs = publish_root();
    let mut ir = imported(PUBLISH[1]);
    ir.resources[0].globally_coherent = false;
    let e = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(e.to_string().contains("annotation"), "{e}");
    for (kind, counter) in [
        (ResourceKind::Structured { stride: 4 }, true),
        (ResourceKind::TypedBuffer { component: 5 }, false),
        (ResourceKind::Texture3d { component: 9 }, false),
    ] {
        assert!(memory::uav::check(Class::Uav, kind, true, counter)
            .unwrap_err()
            .is_unsupported());
    }
}
