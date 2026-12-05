use super::*;
use ir::{Op, DOUBLE};

pub(super) const BINARY64: &[u8] = include_bytes!("../fixtures/binary64.dxil");
pub(super) const MINIMUM: &[u8] = include_bytes!("../fixtures/min_float.dxil");

fn without_feature(bytes: &[u8], mask: u64) -> Vec<u8> {
    let c = dxbc::Container::parse(bytes).unwrap();
    assert_eq!(c.feature_flags() & mask, mask);
    let offset = c.part(dxbc::FOURCC_SFI0).unwrap().as_ptr() as usize - bytes.as_ptr() as usize;
    let mut out = bytes.to_vec();
    out[offset..offset + 8].copy_from_slice(&(c.feature_flags() & !mask).to_le_bytes());
    out
}

#[test]
fn doubles_require_consistent_flags_and_supported_operations() {
    let rs = root(vec![storage::uav(0)]);
    let options = CompileOptions::default();
    let req = CompileRequest::new(BINARY64, Some(&rs), &options);
    for translate in [translate, translate_unoptimized] {
        let t = translate(&req).unwrap();
        assert!(t.msl.contains(" = pf_dmul("));
        assert!(t.msl.contains("0x3ff0000000000001ul"));
        let bad = without_feature(BINARY64, 1);
        let e = translate(&CompileRequest::new(&bad, Some(&rs), &options)).unwrap_err();
        assert!(matches!(e, Error::Invalid(s) if s.contains("Doubles")));
    }
    let mut c = dxbc::Container::parse(BINARY64).unwrap();
    c.parts.retain(|p| p.fourcc != dxbc::FOURCC_SFI0);
    let mut ir = imported(BINARY64);
    super::super::precision::check_profile(&ir, &c, 4).unwrap();
    let e = super::super::precision::check_profile(&ir, &c, 0).unwrap_err();
    assert!(matches!(e, Error::Invalid(s) if s.contains("omits Doubles")));

    // Even though multiply has an integer implementation, no other double
    // operation may fall through to the unsigned integer emitter.
    let mul = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| {
            matches!(i.op, Op::Binary { code: 2, .. }) && ir.values[i.result.unwrap()].ty == DOUBLE
        })
        .unwrap();
    mul.op = Op::Binary { code: 0, flags: 0 };
    let e = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(e.is_unsupported() && e.to_string().contains("F64"));
}

#[test]
fn minimum_float_keeps_word_layout_and_requires_legacy_precision() {
    use super::super::precision::check_profile;
    use memory::Access;
    let rs = root(vec![storage::uav(0)]);
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(MINIMUM, Some(&rs), &opts)).unwrap();
    assert!(t.msl.contains("threadgroup uint pf_mem"));
    assert!(t.msl.contains("threadgroup_barrier("));
    let mut ir = imported(MINIMUM);
    assert!(ir
        .globals
        .values()
        .any(|g| g.initial.is_none() && g.words == 128));
    let bias = ir
        .globals
        .values()
        .find_map(|g| g.initial.as_ref())
        .unwrap();
    assert_eq!(bias, &[-0.5f32, 0.25, 1.5, 0.125].map(f32::to_bits));
    let code = || ir.blocks.iter().flat_map(|b| &b.code);
    assert!(code().any(|i| matches!(i.op, Op::Memory(Access::Alloca { words: 4 }))));
    assert!(
        code().any(|i| matches!(i.op, Op::Compare { .. }) && ir.ty(i.args[0]) == Ok(ir::MIN_FLOAT))
    );
    assert!(
        code().any(|i| matches!(i.op, Op::Select) && ir.ty(i.result.unwrap()) == Ok(ir::MIN_FLOAT))
    );
    assert!(
        code().any(|i| matches!(i.op, Op::Phi(_)) && ir.ty(i.result.unwrap()) == Ok(ir::MIN_FLOAT))
    );
    let bad = without_feature(MINIMUM, 1 << 4);
    let e = translate(&CompileRequest::new(&bad, Some(&rs), &opts)).unwrap_err();
    assert!(matches!(e, Error::Invalid(s) if s.contains("MinimumPrecision")));
    let mut c = dxbc::Container::parse(MINIMUM).unwrap();
    c.parts.retain(|p| p.fourcc != dxbc::FOURCC_SFI0);
    check_profile(&ir, &c, 1 << 5).unwrap();
    assert!(matches!(check_profile(&ir, &c, 0), Err(Error::Invalid(_))));
    assert!(check_profile(&ir, &c, (1 << 5) | (1 << 23))
        .unwrap_err()
        .is_unsupported());
    // A real -enable-16bit-types version has the same source algorithm.
    // Its two-byte stride and required rounding preclude the wide lowering.
    let native = include_bytes!("../fixtures/native_half.dxil");
    for translate in [translate, translate_unoptimized] {
        let e = translate(&CompileRequest::new(native, Some(&rs), &opts)).unwrap_err();
        assert!(
            e.is_unsupported() && e.to_string().contains("storage type"),
            "{e}"
        );
    }
    // Changing only the data layout must also disable word promotion, even
    // with the original minimum-precision flags, constants and operations.
    let module = |bytes: &[u8]| {
        let c = dxbc::Container::parse(bytes).unwrap();
        let b = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
        stream::module(b).unwrap()
    };
    let mut changed = module(MINIMUM);
    let layout = module(native)
        .records
        .into_iter()
        .find(|r| r.code == 3)
        .unwrap();
    *changed.records.iter_mut().find(|r| r.code == 3).unwrap() = layout;
    let e = decode::import(&changed, &c, c.program().unwrap())
        .err()
        .unwrap();
    assert!(e.is_unsupported() && e.to_string().contains("storage type"));
    ir.globals
        .values_mut()
        .find(|g| g.initial.is_none())
        .unwrap()
        .words = 8193;
    let e = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(e.is_unsupported() && e.to_string().contains("32 KiB"));
}

#[test]
fn half_literals_expand_exactly() {
    use super::super::precision::widen;
    for h in 0..=u16::MAX {
        let m = (h & 1023) as f32;
        let magnitude = match (h >> 10) & 31 {
            0 => m * 2f32.powi(-24),
            31 if m == 0. => f32::INFINITY,
            31 => f32::NAN,
            e => (1024. + m) * 2f32.powi(i32::from(e) - 25),
        };
        let expected = if h >> 15 == 0 { magnitude } else { -magnitude };
        let bits = widen(h.into()).unwrap();
        if expected.is_nan() {
            assert!(f32::from_bits(bits).is_nan());
        } else {
            assert_eq!(bits, expected.to_bits(), "{h:#06x}");
        }
    }
    assert!(matches!(widen(1 << 16), Err(Error::Invalid(_))));
}
