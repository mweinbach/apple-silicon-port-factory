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
    let t = translate(&CompileRequest::new(TEXTURE, Some(&rs), &opts)).unwrap();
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
            (UAV, uav_root()),
            (TEXTURE, texture_root()),
        ] {
            let t = translate(&CompileRequest::new(dxil, Some(&rs), &opts)).unwrap();
            let library = tools.compile(&t.msl).unwrap();
            assert!(library.starts_with(b"MTLB"));
            eprintln!("{} {target:?}, {} bytes", t.source_entry, library.len());
        }
    }
}
