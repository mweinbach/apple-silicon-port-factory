use super::*;
use crate::runtime::DescriptorTableEntry as Slot;
use ir::Op;

const LINES: &[u8] = include_bytes!("../fixtures/texture1d.dxil");
const FRAGMENT: &[u8] = include_bytes!("../fixtures/lines_ps.dxil");
const ATOMIC: &[u8] = include_bytes!("../fixtures/lines_atomic.dxil");

fn operation(ir: &mut ir::Shader, opcode: u32) -> &mut ir::Inst {
    ir.blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: op, .. } if op == opcode))
        .unwrap()
}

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
    assert!(!sampler.zero_bias && sampler.sampler_lod == SamplerLod::DimensionAware);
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
        let i = operation(&mut ir, opcode);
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
fn offsets_are_signed_spatial_immediates() {
    let rs = image_root(3);
    for (opcode, index) in [(66, 5), (62, 6), (63, 6)] {
        let mut shader = imported(LINES);
        let lane = operation(&mut shader, 93).result.unwrap();
        operation(&mut shader, opcode).args[index] = lane;
        assert!(
            matches!(verify::check(&shader, Some(&rs)), Err(Error::Unsupported(s)) if s.contains("dynamic texture offset"))
        );
        for n in [-9i32, -8, 7, 8] {
            let id = shader.values.len();
            shader.values.push(ir::Value {
                ty: ir::UINT,
                data: ir::Data::Bits(u64::from(n as u32)),
            });
            operation(&mut shader, opcode).args[index] = id;
            let result = verify::check(&shader, Some(&rs));
            if (-8..=7).contains(&n) {
                result.unwrap();
            } else {
                assert!(
                    matches!(result, Err(Error::Unsupported(s)) if s.contains("outside Metal range"))
                );
            }
        }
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

#[test]
fn implicit_comparison_groups_varying_handles_and_requires_scalar_depth() {
    let mut desc = selections::direct_root().desc().clone();
    desc.parameters.push(RootParameter {
        visibility: 5,
        kind: Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 1,
        },
    });
    let rs = RootSignature::new_deferred(desc);
    let mut shader = imported(FRAGMENT);
    verify::check(&shader, Some(&rs)).unwrap();
    let code = &mut shader.blocks[0].code;
    let sampler = code
        .iter()
        .rposition(|i| matches!(i.op, Op::Dx { opcode: 218, .. }))
        .unwrap();
    // A provably uniform comparison sampler needs no grouping. Selecting
    // by pixel position must still compare with the actual sampler.
    code[sampler].args[2] = code[sampler].args[1];
    let plan = verify::check(&shader, Some(&rs)).unwrap();
    assert!(!emit::source(&shader, &plan, "lines")
        .unwrap()
        .contains("indexed=1"));
    let position = operation(&mut shader, 4).result.unwrap();
    let index = shader.values.len();
    shader.values.push(ir::Value {
        ty: ir::UINT,
        data: ir::Data::Result,
    });
    let code = &mut shader.blocks[0].code;
    code[sampler].args[0] = index;
    code.insert(
        sampler,
        ir::Inst {
            loc: code[sampler].loc,
            result: Some(index),
            op: Op::Cast(3),
            args: vec![position],
        },
    );
    let plan = verify::check(&shader, Some(&rs)).unwrap();
    let source = emit::source(&shader, &plan, "lines").unwrap();
    assert!(source.contains("indexed=1") && source.contains(".sample_compare("));
    assert!(source.contains(&format!("key{index} == pick{index}")));

    for (opcode, clamp, value) in [(60, 9, 2), (61, 10, 9), (64, 10, 9)] {
        let mut shader = imported(FRAGMENT);
        let i = operation(&mut shader, opcode);
        i.args[clamp] = i.args[value];
        if opcode == 64 {
            assert!(matches!(verify::check(&shader, Some(&rs)), Err(Error::Unsupported(s)) if s.contains("per-sample LOD clamp")));
        } else {
            let plan = verify::check(&shader, Some(&rs)).unwrap();
            assert!(plan.access.iter().any(|r| r.instruction_clamp == Some(true)));
            let source = emit::source(&shader, &plan, "clamped_line").unwrap();
            assert!(source.contains("pf_empty") && source.contains("t.tex.get_width()"));
        }
    }
    let mut shader = imported(FRAGMENT);
    let value = operation(&mut shader, 64).result.unwrap();
    let extract = shader
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Extract(0)) && i.args == [value])
        .unwrap();
    extract.op = Op::Extract(1);
    assert!(
        matches!(verify::check(&shader, Some(&rs)), Err(Error::Unsupported(s)) if s.contains("red component"))
    );
}

#[test]
fn interlocked_uses_only_the_declared_axes_and_needs_live_proof() {
    let rs = root(vec![Param::DescriptorTable(vec![range(
        Class::Uav,
        0,
        3,
        0,
    )])]);
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(ATOMIC, Some(&rs), &opts)).unwrap();
    for r in &t.access[..2] {
        assert!(r.atomic && r.read && r.write);
        r.check_descriptor(&Slot::NULL).unwrap();
        assert!(r.check_descriptor(&Slot::texture(17, 0., 0)).is_err());
    }
    for (opcode, extra, x) in [(78, 3, 2), (79, 3, 1)] {
        let mut shader = imported(ATOMIC);
        let i = operation(&mut shader, opcode);
        i.args[extra] = i.args[x];
        assert!(
            matches!(verify::check(&shader, Some(&rs)), Err(Error::Invalid(s)) if s.contains("unused atomic coordinates"))
        );
    }
}
