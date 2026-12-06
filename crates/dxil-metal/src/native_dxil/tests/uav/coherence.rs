use super::*;

pub(in crate::native_dxil::tests) const PUBLISH: [&[u8]; 3] = [
    include_bytes!("../../fixtures/publish65.dxil"),
    include_bytes!("../../fixtures/publish66.dxil"),
    include_bytes!("../../fixtures/publish68.dxil"),
];
pub(in crate::native_dxil::tests) const LOCAL: &[u8] =
    include_bytes!("../../fixtures/local_scope68.dxil");
pub(in crate::native_dxil::tests) const GROUP_ONLY: &[u8] =
    include_bytes!("../../fixtures/group_only66.dxil");
pub(in crate::native_dxil::tests) const TICKET: &[u8] =
    include_bytes!("../../fixtures/coherent_ticket.dxil");
pub(in crate::native_dxil::tests) const MIP: &[u8] =
    include_bytes!("../../fixtures/coherent_mip.dxil");

pub(in crate::native_dxil::tests) fn ticket_root() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Uav, 0, 2, 0)]),
        storage::uav(2),
        Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 3,
        },
    ])
}

const FENCE: &str = "atomic_thread_fence(mem_flags::mem_device | mem_flags::mem_texture, memory_order_seq_cst, thread_scope_device)";
const SYNC: &str = "threadgroup_barrier(mem_flags::mem_threadgroup | mem_flags::mem_device | mem_flags::mem_texture, thread_scope_device)";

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
            assert_eq!(t.uav_ordering, UavOrdering::default());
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
                5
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
fn strengthen_at_the_update_even_on_conditional_and_repeated_paths() {
    let opts = CompileOptions::default();
    let rs = publish_root();
    let cases: [(&[u8], usize, bool); 4] = [
        (GROUP_ONLY, 1, true),
        (
            include_bytes!("../../fixtures/handle_only68.dxil"),
            1,
            false,
        ),
        (
            include_bytes!("../../fixtures/conditional66.dxil"),
            0,
            false,
        ),
        (include_bytes!("../../fixtures/backedge66.dxil"), 0, false),
    ];
    for (bytes, syncs, observe) in cases {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for t in [
            translate(&req).unwrap(),
            translate_unoptimized(&req).unwrap(),
        ] {
            let s = &t.msl;
            assert_eq!(
                t.uav_ordering,
                UavOrdering {
                    may_signal_without_device_fence: true,
                    may_observe_without_device_fence: observe,
                }
            );
            assert_eq!(s.matches("threadgroup_barrier(").count(), syncs);
            assert_eq!(s.matches(SYNC).count(), syncs);
            let (before, after) = s.split_once("atomic_fetch_add_explicit(cell").unwrap();
            // The release and acquire are in the same region as the RMW,
            // inside the loop and independent of any optional source fence.
            let (_, release) = before.rsplit_once(FENCE).unwrap();
            let (acquire, _) = after.split_once(FENCE).unwrap();
            assert!(release.lines().nth(1).unwrap().ends_with(" interlocked"));
            // Only the bounds check and the update's local scope may close.
            assert!(acquire.trim().lines().skip(1).map(str::trim).eq(["}", "}"]));
        }
    }
}

#[test]
fn mip_handoff_has_a_device_fence_on_both_sides_of_the_ticket() {
    let rs = table_root(4);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(MIP, Some(&rs), &opts);
    for t in [
        translate_unoptimized(&req).unwrap(),
        translate(&req).unwrap(),
    ] {
        assert_eq!(t.uav_ordering, UavOrdering::default());
        let mip = t.access.iter().find(|a| a.register == 1).unwrap();
        assert!(mip.read && mip.write && mip.globally_coherent);
        let counter = t.access.iter().find(|a| a.register == 2).unwrap();
        assert!(counter.atomic && counter.globally_coherent);
        let mut tail = t.msl.as_str();
        for part in [
            ".write(",
            "threadgroup_barrier(mem_flags::mem_device | mem_flags::mem_texture, thread_scope_device)",
            "atomic_fetch_add_explicit(cell",
            SYNC,
            ".read(",
        ] {
            tail = tail
                .split_once(part)
                .unwrap_or_else(|| panic!("missing {part}"))
                .1;
        }
    }
}

#[test]
fn texture_ticket_keeps_atomic_resets_and_the_two_group_rendezvous() {
    let rs = ticket_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TICKET, Some(&rs), &opts);
    let dispatch = crate::native::translate_for_dispatch(&req).unwrap();
    assert_eq!(
        dispatch.uav_ordering,
        UavOrdering {
            may_signal_without_device_fence: true,
            may_observe_without_device_fence: true,
        }
    );
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        let a = t.access.iter().find(|a| a.atomic).unwrap();
        assert_eq!(t.uav_ordering, dispatch.uav_ordering);
        assert!(a.globally_coherent && a.needs_texture_read_write(&t.access));
        assert!(a
            .check_descriptor(&crate::runtime::DescriptorTableEntry::texture(7, 0., 0))
            .is_err());
        let s = &t.msl;
        assert!(s.contains("texture2d<uint, access::read_write, memory_coherence_device>"));
        assert_eq!(s.matches(".atomic_fetch_add(").count(), 1);
        assert_eq!(s.matches(".atomic_store(").count(), 1);
        assert_eq!(s.matches(FENCE).count(), 2);
        assert_eq!(s.matches("threadgroup_barrier(").count(), 2);
        assert_eq!(s.matches(SYNC).count(), 2);
        let mut tail = s.as_str();
        for part in [
            ".write(",
            ".fence()",
            FENCE,
            ".atomic_fetch_add(",
            FENCE,
            SYNC,
            SYNC,
            ".atomic_store(",
            ".read(",
        ] {
            tail = tail
                .split_once(part)
                .unwrap_or_else(|| panic!("missing {part}"))
                .1;
        }
    }
}

#[test]
fn reject_inconsistent_coherent_atomic_texture_contracts() {
    let rs = ticket_root();
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(TICKET, Some(&rs), &opts)).unwrap();
    let a = t.access.iter().find(|a| a.atomic).unwrap();
    a.check_uav_requirements().unwrap();
    for bad in [
        ResourceAccess {
            kind: ResourceKind::Texture2d { component: 9 },
            ..a.clone()
        },
        ResourceAccess {
            read: false,
            ..a.clone()
        },
        ResourceAccess {
            write: false,
            ..a.clone()
        },
        ResourceAccess {
            sampled: true,
            ..a.clone()
        },
        ResourceAccess {
            binding: Binding::Root { offset: 0 },
            ..a.clone()
        },
    ] {
        bad.check_uav_requirements().unwrap_err();
    }
}

#[test]
fn an_axis_elects_one_lane_only_if_the_other_axes_are_singletons() {
    use ir::{Data, Exit, Op, Value, UINT};
    let rs = ticket_root();
    let mut ir = imported(TICKET);
    let axis = ir.values.len();
    ir.values.push(Value {
        ty: UINT,
        data: Data::Bits(1),
    });
    let Exit::Branch { cond, yes, no } = ir.blocks[0].exit else {
        unreachable!()
    };
    // Also test the reversed operands and the false arm of !=.
    ir.blocks[0].exit = Exit::Branch {
        cond,
        yes: no,
        no: yes,
    };
    for i in &mut ir.blocks[0].code {
        if let Op::Dx { opcode: 96, callee } = i.op {
            ir.values[callee].data = Data::Function("dx.op.threadIdInGroup.i32".into());
            i.op = Op::Dx { opcode: 95, callee };
            i.args.push(axis);
        }
        if i.result == Some(cond) {
            i.op = Op::Compare {
                predicate: 33,
                flags: 0,
            };
            i.args.swap(0, 1);
        }
    }
    ir.threads = [1, 64, 1];
    verify::check(&ir, Some(&rs)).unwrap();
    ir.threads = [1, 64, 2];
    let err = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(err.to_string().contains("nonuniform"), "{err}");
}

#[test]
fn a_ticket_needs_exactly_one_writer_shared_visibility_and_a_stable_word() {
    use ir::{Data, Inst, Op, Value, UINT};
    use memory::Access;
    let rs = ticket_root();
    for case in 0..9 {
        let mut ir = imported(TICKET);
        let cond = ir.blocks[0].exit.operand().unwrap();
        let guard = ir.blocks[0]
            .code
            .iter()
            .position(|i| i.result == Some(cond))
            .unwrap();
        let writer = ir
            .blocks
            .iter()
            .position(|b| {
                b.code
                    .iter()
                    .any(|i| matches!(i.op, Op::Memory(Access::Store)))
            })
            .unwrap();
        let store = ir.blocks[writer]
            .code
            .iter()
            .position(|i| matches!(i.op, Op::Memory(Access::Store)))
            .unwrap();
        let base = ir.blocks[writer].code[store].args[0];
        let join = ir.blocks[writer].exit.targets()[0];
        let loc = ir.blocks[writer].code[store].loc;
        let literal = ir.values.len();
        ir.values.push(Value {
            ty: UINT,
            data: Data::Bits(match case {
                0 => 8,
                1 => 5,
                _ => 64,
            }),
        });
        match case {
            0 | 1 => ir.blocks[join].code[0].args[0] = literal, // no sync or no shared fence
            2 => ir.blocks[0].code[guard].args[1] = literal,    // no such invocation
            3 => {
                ir.blocks[0].code[guard].op = Op::Compare {
                    predicate: 36,
                    flags: 0,
                }
            } // many writers
            4 => {
                ir.blocks[writer].code.remove(store);
            }
            5 => ir.blocks[join].code.swap(0, 1), // read before sync
            6 => {
                let alias = ir.values.len();
                ir.values.push(Value {
                    ty: ir.values[base].ty,
                    data: Data::Result,
                });
                ir.blocks[join].code.extend([
                    Inst {
                        loc,
                        result: Some(alias),
                        op: Op::Memory(Access::Offset {
                            bytes: 0,
                            strides: vec![],
                        }),
                        args: vec![base],
                    },
                    Inst {
                        loc,
                        result: None,
                        op: Op::Memory(Access::Store),
                        args: vec![alias, literal],
                    },
                ]);
            }
            7 => {
                // Make the elected store repeat. The second iteration could
                // overwrite the ticket while another wave is still reading.
                let end = ir
                    .blocks
                    .iter()
                    .position(|b| matches!(b.exit, ir::Exit::Return))
                    .unwrap();
                let group = ir.blocks[0]
                    .code
                    .iter()
                    .find(|i| matches!(i.op, Op::Dx { opcode: 94, .. }))
                    .unwrap()
                    .result
                    .unwrap();
                let repeat = ir.values.len();
                ir.values.push(Value {
                    ty: ir::BOOL,
                    data: Data::Result,
                });
                ir.blocks[0].code.push(Inst {
                    loc,
                    result: Some(repeat),
                    op: Op::Compare {
                        predicate: 32,
                        flags: 0,
                    },
                    args: vec![group, literal],
                });
                let header = ir.blocks.len();
                ir.blocks.push(ir::Block {
                    code: vec![],
                    exit: ir.blocks[0].exit.clone(),
                });
                ir.blocks[0].exit = ir::Exit::Jump(header);
                ir.blocks.push(ir::Block {
                    code: vec![],
                    exit: ir::Exit::Return,
                });
                ir.blocks[end].exit = ir::Exit::Branch {
                    cond: repeat,
                    yes: header,
                    no: header + 1,
                };
            }
            8 => {
                // Keep the writer diamond intact but let some lanes skip
                // the publishing barrier itself. It must still converge.
                let header = ir.blocks.len();
                ir.blocks.push(ir::Block {
                    code: vec![],
                    exit: ir.blocks[0].exit.clone(),
                });
                ir.blocks.push(ir::Block {
                    code: vec![],
                    exit: ir::Exit::Return,
                });
                ir.blocks[0].exit = ir::Exit::Branch {
                    cond,
                    yes: header,
                    no: header + 1,
                };
            }
            _ => unreachable!(),
        }
        let e = verify::check(&ir, Some(&rs))
            .err()
            .expect("must not prove the ticket uniform");
        assert!(
            e.is_unsupported() && e.to_string().contains("nonuniform"),
            "{case}: {e}"
        );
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
