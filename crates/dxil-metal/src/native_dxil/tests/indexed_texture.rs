use super::*;
use ir::{Inst, Op};

mod volume;

const TILES: &[u8] = include_bytes!("../fixtures/indexed_texture.dxil");
const MIXED: &[u8] = include_bytes!("../fixtures/indexed_mixed.dxil");
const COMMAND: &[u8] = include_bytes!("../fixtures/indexed_indirect.dxil");
const ORDINARY: &[u8] = include_bytes!("../fixtures/indexed_ordinary.dxil");

fn layout(count: u32) -> std::sync::Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: [
            vec![range(Class::Srv, 2, 1, 0), range(Class::Uav, 0, 2, 1)],
            vec![DescriptorRange {
                register_space: 3,
                flags: 3,
                ..range(Class::Srv, 0, count, 4)
            }],
            vec![DescriptorRange {
                register_space: 4,
                flags: 3,
                ..range(Class::Srv, 7, 9, 0)
            }],
        ]
        .into_iter()
        .map(|ranges| RootParameter {
            kind: Param::DescriptorTable(ranges),
            visibility: 0,
        })
        .collect(),
        static_samplers: vec![StaticSampler {
            filter: 0,
            ..Default::default()
        }],
    })
}

fn command_layout() -> std::sync::Arc<RootSignature> {
    let mut desc = layout(65).desc().clone();
    desc.parameters.push(RootParameter {
        kind: Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 2,
        },
        visibility: 0,
    });
    RootSignature::new_deferred(desc)
}

#[test]
fn a_fixed_read_inside_an_indexed_integer_table_keeps_ordinary_admission() {
    let rs = layout(65);
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(ORDINARY, Some(&rs), &opts)).unwrap();
    for rows in [&t.access, &indexed::source(ORDINARY, &rs).unwrap()] {
        let a = indexed::texture_range(rows).unwrap().unwrap();
        assert_eq!(a.kind, ResourceKind::Texture2d { component: 5 });
        assert_eq!((a.register, a.count), (0, Some(65)));
        assert!(a.nonuniform && a.texel_load && !a.sampled);
        assert!(rows.iter().any(|r| r.space == a.space
            && r.register == 5
            && r.count == Some(1)
            && r.kind == a.kind
            && !r.guarded_index()));
    }
}

#[test]
fn inline_words_address_the_request_and_cannot_predict_its_gpu_values() {
    let rs = command_layout();
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(COMMAND, Some(&rs), &opts)).unwrap();
    for rows in [&t.access, &indexed::source(COMMAND, &rs).unwrap()] {
        assert!(indexed::contract(rows).unwrap().unwrap().guarded_raw);
        let a = indexed::texture_range(rows).unwrap().unwrap();
        assert!(a.texel_load && !a.sampled && a.root_index.is_none());
        assert!(rows
            .iter()
            .any(|a| matches!(a.binding, Binding::Constants { .. }) && !a.guarded_index()));
    }
    assert!(t.msl.contains("if (denied) return;"));
    assert!(!t.msl.contains("simd_any(denied)"));
}

#[test]
fn check_each_source_interval_before_packing_and_voting() {
    let opts = CompileOptions::default();
    let rs = layout(65);
    for (bytes, raw) in [(TILES, false), (MIXED, true)] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let source = indexed::source(bytes, &rs).unwrap();
        assert_eq!(source, translate_unoptimized(&req).unwrap().access);
        assert!(source.iter().any(|a| a.space == 0 && !a.guarded_index()));
        for t in [
            translate(&req).unwrap(),
            translate_unoptimized(&req).unwrap(),
        ] {
            let first = indexed::contract(&t.access).unwrap().unwrap();
            assert_eq!(first.guarded_raw, raw);
            let range = indexed::texture_range(&t.access).unwrap().unwrap();
            assert_eq!(range.register, 0);
            assert_eq!(range.descriptor_range(69).unwrap(), 4..69);
            assert!(range.descriptor_range(68).is_err());
            assert!(range.sampled && range.texel_load && range.nonuniform);
            let mut starts = Vec::new();
            for a in t.access.iter().filter(|a| a.space == 3) {
                assert!(a.guarded_texture && !a.guarded_raw);
                starts.push(a.register);
                let n = 65 - a.register;
                assert_eq!(a.count, Some(n));
                let v = a.index_value.unwrap();
                let check = format!("if (v{v} < {}u || relative >= {n}u)", a.register);
                let body = &t.msl[t.msl.find(&check).unwrap()..];
                let lookup = body
                    .find(&format!(
                        "pf_indexed_slot(pf_textures, v{v} - pf_texture_base"
                    ))
                    .unwrap();
                let stop = body.find("if (simd_any(denied)) return;").unwrap();
                assert!(lookup < stop && stop < body.find("*>(pf_texture_slot)").unwrap());
            }
            starts.sort_unstable();
            starts.dedup();
            assert_eq!(starts, [0, 1]);
            assert_eq!(t.msl.contains("pf_indexed + 1"), raw);
            assert_eq!(t.msl.contains("pf_raw_view("), raw);
        }
    }
}

#[test]
fn no_private_table_without_a_finite_span_and_checked_consumers() {
    let opts = CompileOptions::default();
    let rs = layout(u32::MAX);
    // The second selector can span 1..=UINT_MAX. Adding the nonzero
    // table offset would overflow the physical slot number.
    let e = translate(&CompileRequest::new(TILES, Some(&rs), &opts)).unwrap_err();
    assert!(e.to_string().contains("descriptor selection span overflow"));
    let ir = imported(TILES);
    let mut plan = verify::check(&ir, Some(&layout(65))).unwrap();
    for row in plan.access.iter_mut().filter(|a| a.space == 3) {
        row.count = None;
    }
    indexed::derive(&ir, &mut plan);
    assert!(indexed::contract(&plan.access).unwrap().is_none());
    for op in [60, 64, 73, 139] {
        let mut ir = imported(TILES);
        let mut plan = verify::check(&ir, Some(&layout(65))).unwrap();
        let handle = *plan
            .handles
            .iter()
            .find(|(_, n)| plan.access[**n].space == 3)
            .unwrap()
            .0;
        let loc = ir.blocks[0].code[0].loc;
        ir.blocks[0].code.push(Inst {
            loc,
            result: None,
            op: Op::Dx {
                opcode: op,
                callee: 0,
            },
            args: vec![handle],
        });
        indexed::derive(&ir, &mut plan);
        assert!(plan.access.iter().all(|a| !a.guarded_index()));
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Xcode with both Metal SDKs"]
fn compile_indexed_texture_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = layout(65);
    let command = command_layout();
    for target in [MetalTarget::macos(27, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (bytes, root) in [
            (TILES, &rs),
            (MIXED, &rs),
            (COMMAND, &command),
            (ORDINARY, &rs),
        ] {
            let req = CompileRequest::new(bytes, Some(root), &opts);
            for t in [
                translate(&req).unwrap(),
                translate_unoptimized(&req).unwrap(),
            ] {
                assert!(indexed::texture_range(&t.access).unwrap().is_some());
                tools.compile(&t.msl).unwrap();
            }
        }
    }
}
