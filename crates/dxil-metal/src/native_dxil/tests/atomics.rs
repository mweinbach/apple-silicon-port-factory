use super::*;
use ir::{Data, Op, Ty};
use memory::{atomic::Order, Access};

pub(super) const SHARED: &[u8] = include_bytes!("../fixtures/shared_atomic.dxil");
pub(super) const UAV: &[u8] = include_bytes!("../fixtures/uav_atomic.dxil");
pub(super) const ALIAS: &[u8] = include_bytes!("../fixtures/alias.dxil");
pub(super) const LAYERS: &[u8] = include_bytes!("../fixtures/layers_atomic.dxil");
pub(super) const PUBLISH: &[u8] = include_bytes!("../fixtures/publish.dxil");

pub(super) fn alias_root() -> std::sync::Arc<RootSignature> {
    root(vec![
        storage::uav(0),
        Param::DescriptorTable(vec![range(Class::Uav, 1, 1, 0)]),
    ])
}

pub(super) fn uav_root() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Uav, 0, 1, 0)]),
        storage::uav(1),
        storage::uav(2),
    ])
}

#[test]
fn preserves_interlocked_updates_even_with_dead_results() {
    let rs = uav_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(UAV, Some(&rs), &opts);
    let original = translate_unoptimized(&req).unwrap();
    let optimized = translate(&req).unwrap();
    assert_eq!(optimized.access, original.access);
    for r in &optimized.access {
        assert!(r.write);
        assert_eq!(r.atomic, r.register != 2);
        assert_eq!(r.read, r.atomic);
    }
    // The first add returns a ticket. The last add never uses its
    // original value, including when the short view rejects the access.
    for (s, destinations) in [(original.msl, 2), (optimized.msl, 1)] {
        assert_eq!(s.matches(" interlocked\n").count(), 12);
        assert_eq!(s.matches("atomic_fetch_add_explicit(cell,").count(), 2);
        assert_eq!(
            s.matches(" = atomic_fetch_add_explicit(cell,").count(),
            destinations
        );
        assert!(s.contains("pf_atomic_load(p, size"));
        assert!(s.contains("pf_atomic_store(p, size"));
        assert!(s.contains("while (!ok && old =="));
        assert!(!s.contains("atomic_thread_fence("));
    }
}

#[test]
fn llvm_atomics_keep_order_and_all_aliases_use_the_atomic_allocation() {
    let rs = root(vec![storage::uav(0)]);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(SHARED, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert!(!t.access[0].atomic);
        assert_eq!(t.msl.matches("threadgroup atomic_uint pf_mem").count(), 3);
        assert!(t.msl.contains("atomic_store_explicit(&pf_mem"));
        assert!(t.msl.contains("atomic_load_explicit(&pf_mem"));
        assert_eq!(t.msl.matches("memory_order_seq_cst").count(), 24);
        assert_eq!(t.msl.matches("threadgroup_barrier(").count(), 2);
        assert!(t.msl.contains("uint2(old, uint(ok))"));
    }
}

#[test]
fn unobserved_shared_results_keep_the_operation_and_its_fences() {
    let rs = root(vec![storage::uav(0)]);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(SHARED, Some(&rs), &opts);
    let original = translate_unoptimized(&req).unwrap();
    let optimized = translate_with_passes(
        &req,
        Passes {
            dead_values: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert_eq!(original.access, optimized.access);
    let updates = |msl: &str| {
        msl.lines()
            .filter_map(|line| {
                let (_, op) = line.split_once("atomic_")?;
                (op.contains("_explicit(cell,") || op.starts_with("thread_fence("))
                    .then(|| op.to_owned())
            })
            .collect::<Vec<_>>()
    };
    let before = updates(&original.msl);
    assert!(!before.is_empty());
    assert_eq!(updates(&optimized.msl), before);
    assert_eq!(
        original
            .msl
            .matches(" = atomic_fetch_add_explicit(cell,")
            .count(),
        2
    );
    assert_eq!(
        optimized
            .msl
            .matches(" = atomic_fetch_add_explicit(cell,")
            .count(),
        1
    );
    assert_eq!(
        optimized
            .msl
            .matches(" = atomic_fetch_min_explicit(cell,")
            .count(),
        0
    );
    assert_eq!(
        optimized
            .msl
            .matches(" = atomic_exchange_explicit(cell,")
            .count(),
        1
    );
    assert_eq!(optimized.msl.matches("uint2(old, uint(ok))").count(), 2);
    assert_eq!(optimized.msl.matches("memory_order_seq_cst").count(), 24);
    assert_eq!(optimized.msl.matches("threadgroup_barrier(").count(), 2);
    // The signed extrema still need the CAS loop's old value internally.
    assert_eq!(
        optimized
            .msl
            .matches("while (!atomic_compare_exchange_weak_explicit(cell")
            .count(),
        2
    );
    assert_eq!(optimized.msl.matches(" = old;").count(), 0);
}

#[test]
fn shared_order_fences_surround_only_the_requested_edges() {
    use memory::atomic::Operation;
    let rs = root(vec![storage::uav(0)]);
    for (order, before, after) in [
        (Order::Monotonic, false, false),
        (Order::Acquire, false, true),
        (Order::Release, true, false),
        (Order::AcqRel, true, true),
        (Order::SeqCst, true, true),
    ] {
        // DXC emits seq_cst. Exercise the other verified LLVM orders on
        // the same graph, independently of the two explicit HLSL fences.
        let mut ir = imported(PUBLISH);
        let a = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find_map(|i| match &mut i.op {
                Op::Memory(Access::Atomic(a)) if a.op == Operation::Exchange => Some(a),
                _ => None,
            })
            .unwrap();
        assert_eq!(a.order, Order::SeqCst);
        a.order = order;
        let plan = verify::check(&ir, Some(&rs)).unwrap();
        let s = emit::source(&ir, &plan, "publish").unwrap();
        let (_, scope) = s.split_once("threadgroup atomic_uint* cell = ").unwrap();
        let (scope, _) = scope.split_once("\n  }\n").unwrap();
        let (release, acquire) = scope.split_once("atomic_exchange_explicit(").unwrap();
        let fence = "atomic_thread_fence(mem_flags::mem_threadgroup | mem_flags::mem_device | mem_flags::mem_texture, memory_order_seq_cst, thread_scope_threadgroup)";
        assert_eq!(
            release.matches(fence).count(),
            usize::from(before),
            "{order:?}"
        );
        assert_eq!(
            acquire.matches(fence).count(),
            usize::from(after),
            "{order:?}"
        );
        assert_eq!(s.matches("threadgroup_barrier(").count(), 2);
    }
}

#[test]
fn rejects_invalid_failure_order_and_result_extraction() {
    let rs = root(vec![storage::uav(0)]);
    let mut ir = imported(SHARED);
    let cmp = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(&i.op, Op::Memory(Access::Atomic(a)) if a.failure.is_some()))
        .unwrap();
    let Op::Memory(Access::Atomic(a)) = &mut cmp.op else {
        unreachable!()
    };
    a.order = Order::Release;
    let err = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(matches!(err, Error::Invalid(s) if s.contains("failure ordering")));

    let mut ir = imported(SHARED);
    let inst = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Extract(_)) && ir.values[i.args[0]].ty == Ty::CompareExchange)
        .unwrap();
    inst.op = Op::Extract(1); // still i32
    let err = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(matches!(err, Error::Invalid(s) if s.contains("cmpxchg extraction")));
}

#[test]
fn rejects_bad_uav_coordinates_operation_and_overload() {
    let rs = uav_root();
    for (case, diagnostic) in [
        "unused atomic coordinates",
        "atomic operation",
        "expected dx.op.atomicBinOp",
        "atomic byte offset",
    ]
    .iter()
    .enumerate()
    {
        let mut ir = imported(UAV);
        let inst = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode: 78, .. }))
            .unwrap();
        let Op::Dx { callee, .. } = inst.op else {
            unreachable!()
        };
        match case {
            0 => inst.args[4] = inst.args[2],
            1 | 3 => {
                let operand = if case == 1 { 1 } else { 2 };
                inst.args[operand] = ir.values.len();
                ir.values.push(ir::Value {
                    ty: ir::UINT,
                    data: Data::Bits(23),
                });
            }
            _ => ir.values[callee].data = Data::Function("dx.op.atomicBinOp.f32".into()),
        }
        let err = verify::check(&ir, Some(&rs)).err().unwrap();
        assert!(err.to_string().contains(diagnostic), "{err}");
    }
}

pub(super) const TEXTURE: &[u8] = include_bytes!("../fixtures/texture_atomic.dxil");

pub(super) fn texture_root() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Uav, 0, 2, 0)]),
        storage::uav(2),
    ])
}

#[test]
fn texture_atomics_require_live_view_proof_even_for_write_only_source() {
    use crate::runtime::DescriptorTableEntry as Slot;
    let rs = texture_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TEXTURE, Some(&rs), &opts);
    let t = translate(&req).unwrap();
    let original = translate_unoptimized(&req).unwrap();
    assert_eq!(t.access, original.access);
    // One add returns a ticket. Its out-of-bounds sibling retains the
    // same guard and update, without copying the unused previous value.
    for (msl, destinations) in [(&original.msl, 2), (&t.msl, 1)] {
        assert_eq!(msl.matches("t.tex.atomic_fetch_add(").count(), 2);
        assert_eq!(
            msl.matches(" = as_type<uint>(t.tex.atomic_fetch_add(")
                .count(),
            destinations
        );
        assert_eq!(msl.matches("if (in_range) {").count(), 11);
    }
    assert!(crate::translate_native(&req).is_ok());
    let dispatch = crate::native::translate_for_dispatch(&req).unwrap();
    assert_eq!(
        dispatch.bindings,
        crate::native::NativeBindings::Dxil(t.access.clone())
    );
    let mut checked = 0;
    for r in &t.access {
        if r.register < 2 {
            assert!(r.atomic && r.read && r.write);
            assert_eq!(r.texel_load, r.register == 0);
            r.check_descriptor(&Slot::NULL).unwrap();
            let err = r.check_descriptor(&Slot::texture(7, 0., 0)).unwrap_err();
            assert!(err.is_unsupported() && err.to_string().contains("ShaderAtomic"));
            checked += 1;
        }
    }
    assert_eq!(checked, 2);
    for part in [
        "texture2d<uint, access::read_write>",
        "texture2d<int, access::read_write>",
        ".atomic_load(",
        ".atomic_store(",
        ".atomic_compare_exchange_weak(",
    ] {
        assert!(t.msl.contains(part), "{part}");
    }
}

#[test]
#[cfg(target_os = "macos")]
#[ignore = "requires macOS and iOS Metal 4 SDKs"]
fn compile_memory_sdks() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let single = root(vec![storage::uav(0)]);
    for target in [MetalTarget::macos(26, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (dxil, rs) in [
            (storage::STORAGE, single.clone()),
            (storage::REDUCE, single.clone()),
            (storage::SCOPED, single.clone()),
            (SHARED, single.clone()),
            (PUBLISH, single.clone()),
            (UAV, uav_root()),
            (TEXTURE, texture_root()),
            (ALIAS, alias_root()),
            (LAYERS, texture_root()),
        ] {
            let t = translate(&CompileRequest::new(dxil, Some(&rs), &opts)).unwrap();
            let library = tools.compile(&t.msl).unwrap();
            assert!(library.starts_with(b"MTLB"));
            eprintln!("{} {target:?}, {} bytes", t.source_entry, library.len());
        }
    }
}

#[test]
fn atomic_aliases_and_texture_coordinates() {
    let opts = CompileOptions::default();
    let rs = alias_root();
    let t = translate(&CompileRequest::new(ALIAS, Some(&rs), &opts)).unwrap();
    assert_eq!(t.access.iter().filter(|r| r.atomic).count(), 1);
    // The other binding can alias that allocation even with a different
    // descriptor type, offset and size.
    assert!(t.msl.contains("pf_atomic_load(p, size") && t.msl.contains("pf_atomic_store(p, size"));
    let rs = texture_root();
    let t = translate(&CompileRequest::new(LAYERS, Some(&rs), &opts)).unwrap();
    assert_eq!(t.access.iter().filter(|r| r.atomic).count(), 2);
    assert!(t.msl.contains("pos.z < t.tex.get_array_size()"));
    assert!(t.msl.contains("pos.z < t.tex.get_depth()"));
    assert!(t
        .msl
        .contains("atomic_compare_exchange_weak(pos.xy, pos.z,"));
    assert!(t.msl.contains("atomic_fetch_add(pos, desired)"));
}

#[test]
fn loop_carried_pointer_keeps_one_allocation_across_bitcasts_and_cmpxchg() {
    use ir::{Block, Exit, Inst, Location, Scalar, Value, BOOL, FLOAT, UINT};
    use memory::{
        atomic::{Operation, Shared},
        Global, SHARED as SPACE,
    };
    let ptr = |s| Ty::Pointer {
        space: SPACE,
        scalar: Some(s),
    };
    let uint_ptr = ptr(Scalar::U32);
    let object = || Global {
        name: String::new(),
        words: 2,
        initial: None,
    };
    let values = [
        (uint_ptr, Data::Address { base: 0, bytes: 0 }),
        (uint_ptr, Data::Address { base: 0, bytes: 4 }),
        (BOOL, Data::Bits(1)),
        (UINT, Data::Zero),
        (UINT, Data::Bits(1)),
        (uint_ptr, Data::Result), // select
        (uint_ptr, Data::Result), // loop phi
        (ptr(Scalar::F32), Data::Result),
        (FLOAT, Data::Result),
        (uint_ptr, Data::Result),
        (Ty::CompareExchange, Data::Result),
        (BOOL, Data::Result),
    ]
    .into_iter()
    .map(|(ty, data)| Value { ty, data })
    .collect();
    let inst = |block, instruction, id, op, args| Inst {
        loc: Location { block, instruction },
        result: Some(id),
        op,
        args,
    };
    let cmp = Access::Atomic(Shared {
        op: Operation::CompareExchange,
        order: Order::AcqRel,
        failure: Some(Order::Acquire),
    });
    let mut ir = ir::Shader {
        threads: [64, 1, 1],
        globals: [(0, object())].into(),
        values,
        blocks: vec![
            Block {
                code: vec![inst(0, 0, 5, Op::Select, vec![2, 0, 1])],
                exit: Exit::Jump(1),
            },
            Block {
                code: vec![
                    inst(1, 0, 6, Op::Phi(vec![0, 1]), vec![5, 9]),
                    inst(1, 1, 7, Op::Memory(Access::Bitcast), vec![6]),
                    inst(1, 2, 8, Op::Memory(Access::Load), vec![7]),
                    inst(1, 3, 9, Op::Memory(Access::Bitcast), vec![7]),
                    inst(1, 4, 10, Op::Memory(cmp), vec![9, 3, 4]),
                    inst(1, 5, 11, Op::Extract(1), vec![10]),
                ],
                exit: Exit::Branch {
                    cond: 11,
                    yes: 1,
                    no: 2,
                },
            },
            Block::default(),
        ],
        ..Default::default()
    };
    // Inspect emission only. This graph tests type and alias tracking and
    // makes no assertion about the initial contents of shared storage.
    let plan = verify::check(&ir, None).unwrap();
    let text = emit::source(&ir, &plan, "entry").unwrap();
    assert!(text.contains("as_type<float>(") && text.contains("atomic_load_explicit(&pf_mem0"));
    assert!(text.contains("v11 = (v10.y != 0u)"));
    assert_eq!(text.matches("memory_order_seq_cst").count(), 2);
    ir.values[1].data = Data::Address { base: 1, bytes: 0 };
    ir.globals.insert(1, object());
    assert!(
        matches!(verify::check(&ir,None),Err(Error::Unsupported(e)) if e.contains("merges distinct allocations"))
    );
}
