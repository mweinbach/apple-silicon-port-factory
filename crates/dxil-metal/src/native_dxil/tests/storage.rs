use super::*;
use ir::{Data, Op, Ty};
use memory::Access;

pub(super) const STORAGE: &[u8] = include_bytes!("../fixtures/storage.dxil");

pub(super) fn uav(register: u32) -> Param {
    Param::Descriptor(
        RootDescriptorKind::Uav,
        RootDescriptor {
            shader_register: register,
            register_space: 0,
            flags: 0,
        },
    )
}

#[test]
fn original_storage_through_production_translation() {
    let rs = root(vec![uav(0)]);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(STORAGE, Some(&rs), &opts);
    let t = crate::translate_native(&req).unwrap();
    assert_eq!(translate(&req).unwrap().source_entry, "Storage");
    assert!(t.msl.contains("threadgroup uint pf_mem"));
    assert!(t.msl.contains("namespace pf_lut_"));
    assert!(t.msl.contains("constant uint pf_mem"));
    assert!(!t.msl.contains("  const uint pf_mem"));
    assert!(t.msl.contains("0x80000000u")); // The original negative zero in LLVM DATA.
    assert_eq!(
        t.reflection.info,
        StageInfo::Compute {
            threadgroup_size: [8, 8, 1]
        }
    );
    let ir = imported(STORAGE);
    assert_eq!(ir.globals.len(), 2);
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let shared = ir
        .globals
        .iter()
        .find(|(_, g)| g.initial.is_none())
        .unwrap()
        .0;
    assert!(ir
        .values
        .iter()
        .any(|v| matches!(v.data,Data::Address{base,bytes:256} if base==*shared)));
    assert!(
        plan.memory
            .origins
            .values()
            .filter(|id| *id == shared)
            .count()
            >= 6
    );
}

#[test]
fn rejects_wrong_space_immutable_store_and_excess_shared_storage() {
    let rs = root(vec![uav(0)]);
    let err = |ir: &ir::Shader| {
        verify::check(ir, Some(&rs))
            .err()
            .expect("unverified storage")
            .to_string()
    };
    let mut ir = imported(STORAGE);
    let id = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Memory(Access::Bitcast)))
        .unwrap()
        .result
        .unwrap();
    let Ty::Pointer { space, .. } = &mut ir.values[id].ty else {
        panic!()
    };
    *space = 3;
    assert!(err(&ir).contains("storage operand"));
    let mut ir = imported(STORAGE);
    let load = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Memory(Access::Load)))
        .unwrap();
    let ptr = load.args[0];
    let value = load.result.unwrap();
    let store = ir.blocks[0]
        .code
        .iter_mut()
        .find(|i| matches!(i.op, Op::Memory(Access::Store)) && i.args[1] == value)
        .unwrap();
    store.args[0] = ptr;
    assert!(err(&ir).contains("immutable global"));
    let mut ir = imported(STORAGE);
    ir.globals
        .values_mut()
        .find(|g| g.initial.is_none())
        .unwrap()
        .words = 8193;
    assert!(err(&ir).contains("32 KiB"));
}

#[test]
fn malformed_global_initializer_is_a_hard_error() {
    let c = dxbc::Container::parse(STORAGE).unwrap();
    let bits = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    let mut m = stream::module(bits).unwrap();
    m.records.iter_mut().find(|r| r.code == 7).unwrap().data[2] = u64::MAX;
    assert!(
        matches!(decode::Import::module(&m),Err(Error::Invalid(msg)) if msg.contains("initializer type"))
    );
}

pub(super) const REDUCE: &[u8] = include_bytes!("../fixtures/reduce.dxil");
pub(super) const SCOPED: &[u8] = include_bytes!("../fixtures/barrier68.dxil");

#[test]
fn scoped_fences_and_rendezvous_are_distinct() {
    let rs = root(vec![uav(0)]);
    let opts = CompileOptions::default();
    let source = |dxil: &[u8]| {
        translate(&CompileRequest::new(dxil, Some(&rs), &opts))
            .unwrap()
            .msl
    };
    let s = source(REDUCE);
    assert_eq!(s.matches("threadgroup_barrier(").count(), 4);
    assert_eq!(s.matches("atomic_thread_fence(").count(), 2);
    assert!(s.contains("threadgroup_barrier(mem_flags::mem_threadgroup, thread_scope_threadgroup)"));
    assert!(s.contains("mem_flags::mem_device | mem_flags::mem_texture, thread_scope_device"));
    let s = source(SCOPED);
    assert!(s.contains("threadgroup_barrier(mem_flags::mem_none, thread_scope_threadgroup)"));
    assert!(s.contains("memory_order_seq_cst, thread_scope_thread)"));
    assert!(s.contains("mem_flags::mem_device | mem_flags::mem_texture, thread_scope_device"));
}

#[test]
fn rejects_divergent_sync_in_a_branch_or_loop_and_invalid_flags() {
    let rs = root(vec![uav(0)]);
    let verify_error =
        |ir: &ir::Shader| verify::check(ir, Some(&rs)).err().expect("invalid barrier");
    let mut ir = imported(REDUCE);
    let mode = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 80, .. }) && ir.uint(i.args[0]) == Ok(2))
        .unwrap()
        .args[0];
    ir.values[mode].data = Data::Bits(3);
    assert!(
        matches!(verify_error(&ir),Error::Unsupported(e) if e.contains("nonuniform") && e.contains("block"))
    );
    ir.values[mode].data = Data::Bits(6);
    assert!(matches!(verify_error(&ir),Error::Invalid(e) if e.contains("barrier mode")));
    let mut ir = imported(REDUCE);
    let lane_cond = ir.blocks[0].exit.operand().unwrap();
    let (b, latch) = ir
        .blocks
        .iter_mut()
        .enumerate()
        .find(|(n, b)| b.exit.targets().iter().any(|to| to <= n))
        .unwrap();
    let ir::Exit::Branch { cond, .. } = &mut latch.exit else {
        panic!("expected conditional loop latch")
    };
    *cond = lane_cond;
    assert!(
        matches!(verify_error(&ir),Error::Unsupported(e) if e.contains("nonuniform")),
        "loop latch {b}"
    );
}

#[test]
fn crossing_arms_rejoin_before_group_sync() {
    let rs = root(vec![uav(0)]);
    let mut ir = imported(REDUCE);
    let branch = ir
        .blocks
        .iter()
        .position(|b| b.exit.targets().len() == 2)
        .unwrap();
    let ir::Exit::Branch { cond, yes, no } = ir.blocks[branch].exit else {
        panic!()
    };
    let lane = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Dx { opcode: 96, .. }))
        .unwrap()
        .result
        .unwrap();
    ir.blocks[branch].exit = ir::Exit::Switch {
        selector: lane,
        default: yes,
        cases: vec![(0, no)],
    };
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let mut text = String::new();
    assert_eq!(
        emit::body(&mut text, &ir, &plan, "return;").unwrap(),
        emit::ControlFlow::Structured
    );
    assert!(text.contains("switch (") && text.contains("threadgroup_barrier("));

    // The default arm now branches into the middle of the other arm for
    // some lanes. Both arms still reach the group sync at the join. The
    // scoped schedule visits each block once per source iteration.
    let crossing = ir.blocks.len();
    ir.blocks.push(ir::Block {
        code: vec![],
        exit: ir::Exit::Branch { cond, yes, no },
    });
    ir.blocks[branch].exit = ir::Exit::Switch {
        selector: lane,
        default: crossing,
        cases: vec![(0, no)],
    };
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    text.clear();
    assert_eq!(
        emit::body(&mut text, &ir, &plan, "return;").unwrap(),
        emit::ControlFlow::Scoped
    );
    assert!(text.contains("block_id") && text.contains("threadgroup_barrier("));

    // Introduce an external entry to a cycle. No unique loop header can
    // be used to preserve the invocation masks.
    let other = ir.blocks.len();
    ir.blocks.push(ir::Block {
        code: vec![],
        exit: ir::Exit::Branch {
            cond,
            yes: crossing,
            no,
        },
    });
    ir.blocks[crossing].exit = ir::Exit::Branch {
        cond,
        yes,
        no: other,
    };
    ir.blocks[branch].exit = ir::Exit::Switch {
        selector: lane,
        default: crossing,
        cases: vec![(0, other), (1, no)],
    };
    assert!(
        matches!(verify::check(&ir, Some(&rs)), Err(Error::Unsupported(e)) if e.contains("reducible"))
    );
}

#[test]
fn divergent_incoming_edge_taints_a_join_phi_and_a_later_branch() {
    // Move a lane-selected value through a phi whose two operands are
    // individually constant. Only the incoming edge varies across the group.
    use ir::{Block, Exit, Inst, Location, Value, BOOL, UINT};
    let loc = Location {
        block: 0,
        instruction: 0,
    };
    let mut ir = ir::Shader {
        threads: [64, 1, 1],
        ..Default::default()
    };
    for (ty, data) in [
        (UINT, Data::Zero),
        (UINT, Data::Bits(1)),
        (UINT, Data::Result),
        (BOOL, Data::Result),
        (UINT, Data::Result),
        (BOOL, Data::Result),
    ] {
        ir.values.push(Value { ty, data });
    }
    let inst = |result, op, args| Inst {
        loc,
        result: Some(result),
        op,
        args,
    };
    let eq = || Op::Compare {
        predicate: 32,
        flags: 0,
    };
    ir.blocks = vec![
        Block {
            code: vec![
                inst(
                    2,
                    Op::Dx {
                        opcode: 96,
                        callee: 0,
                    },
                    vec![],
                ),
                inst(3, eq(), vec![2, 0]),
            ],
            exit: Exit::Branch {
                cond: 3,
                yes: 1,
                no: 2,
            },
        },
        Block {
            code: vec![],
            exit: Exit::Jump(2),
        },
        Block {
            code: vec![
                inst(4, Op::Phi(vec![0, 1]), vec![0, 1]),
                inst(5, eq(), vec![4, 0]),
            ],
            exit: Exit::Branch {
                cond: 5,
                yes: 3,
                no: 4,
            },
        },
        Block::default(),
        Block::default(),
    ];
    cfg::verify(&ir).unwrap();
    assert_eq!(
        memory::barrier::varying_blocks(&ir).unwrap(),
        [false, true, false, true, true]
    );
}
