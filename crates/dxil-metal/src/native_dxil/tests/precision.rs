use super::*;
use ir::{Op, DOUBLE};

pub(super) const BINARY64: &[u8] = include_bytes!("../fixtures/binary64.dxil");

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
