use super::*;
use ir::{Data, Op, Ty};
use memory::{atomic::Order, Access};

pub(super) const SHARED: &[u8] = include_bytes!("../fixtures/shared_atomic.dxil");
pub(super) const UAV: &[u8] = include_bytes!("../fixtures/uav_atomic.dxil");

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
    for s in [original.msl, optimized.msl] {
        assert_eq!(s.matches(" interlocked\n").count(), 12);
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
