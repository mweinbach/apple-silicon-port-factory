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
