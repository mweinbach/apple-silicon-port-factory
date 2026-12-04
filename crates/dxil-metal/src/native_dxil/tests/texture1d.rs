use super::*;
use crate::runtime::DescriptorTableEntry as Slot;
use ir::Op;

const LINES: &[u8] = include_bytes!("../fixtures/texture1d.dxil");

#[test]
fn logical_axes_survive_lowering_and_optimization() {
    let rs = image_root(3);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(LINES, Some(&rs), &opts);
    let t = translate(&req).unwrap();
    assert_eq!(translate_unoptimized(&req).unwrap().access, t.access);
    let [line, layers, dst, array, _, sampler] = t.access.as_slice() else {
        panic!("unexpected bindings {:?}", t.access)
    };
    for (r, kind, mask) in [
        (line, ResourceKind::Texture1d { component: 9 }, 0b1001),
        (
            layers,
            ResourceKind::Texture1dArray { component: 9 },
            0b1011,
        ),
        (dst, ResourceKind::Texture1d { component: 4 }, 0b0001),
        (array, ResourceKind::Texture1dArray { component: 5 }, 0b0011),
    ] {
        assert_eq!(r.kind, kind);
        assert_eq!(texture::dimension_mask(r), mask);
        assert!(r.read && r.texel_load);
        assert_eq!(r.write, r.class == Class::Uav);
        assert_eq!(r.sampled, r.class == Class::Srv);
        r.check_descriptor(&Slot::NULL).unwrap();
        r.check_descriptor(&Slot::texture(42, 0., 0)).unwrap();
        assert!(r.check_descriptor(&Slot::texture(42, 0.25, 0)).is_err());
    }
    assert!(sampler.zero_bias);
    assert!(sampler.check_descriptor(&Slot::sampler(7, 1.)).is_err());
    for expected in [
        "texture2d_array<float, access::sample>",
        "texture2d<int, access::read_write>",
        "gradient2d(",
        "int2(-1, 0)",
        ".y = t.tex.get_array_size()",
        ".fence()",
    ] {
        assert!(t.msl.contains(expected), "missing {expected}");
    }
    assert!(!t.msl.contains("get_height("));
}

#[test]
fn rejects_extra_axes_offsets_gradients_and_undefined_dimensions() {
    let rs = image_root(3);
    for (opcode, extra, defined) in [
        (66, 3, 2),
        (66, 6, 5),
        (67, 2, 1),
        (62, 3, 2),
        (62, 7, 6),
        (63, 10, 9),
        (63, 13, 12),
    ] {
        let mut ir = imported(LINES);
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode: op, .. } if op == opcode))
            .unwrap();
        i.args[extra] = i.args[defined];
        let err = verify::check(&ir, Some(&rs)).err().unwrap();
        assert!(
            matches!(&err, Error::Invalid(s) if s.contains("unexpected coordinate")),
            "{err}"
        );
    }
    for (query, lane) in [(0, 1), (1, 2), (2, 3), (3, 2)] {
        let mut ir = imported(LINES);
        let result = ir
            .blocks
            .iter()
            .flat_map(|b| &b.code)
            .filter(|i| matches!(i.op, Op::Dx { opcode: 72, .. }))
            .nth(query)
            .unwrap()
            .result
            .unwrap();
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Extract(_)) && i.args[0] == result)
            .unwrap();
        i.op = Op::Extract(lane);
        let err = verify::check(&ir, Some(&rs)).err().unwrap();
        assert!(matches!(err, Error::Invalid(s) if s.contains("unavailable resource lane")));
    }
}

#[test]
fn annotations_cannot_substitute_an_equivalent_metal_shape() {
    let rs = image_root(3);
    let mut ir = imported(LINES);
    ir.resources[0].kind = ResourceKind::Texture2d { component: 9 };
    let err = verify::check(&ir, Some(&rs)).err().unwrap();
    assert!(matches!(err, Error::Invalid(s) if s.contains("annotation")));
}
