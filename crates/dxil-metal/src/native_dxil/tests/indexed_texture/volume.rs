use super::*;

const UNIFORM: &[u8] = include_bytes!("../../fixtures/indexed_volume.dxil");
const VARYING: &[u8] = include_bytes!("../../fixtures/indexed_volume_more.dxil");

fn signature() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Cbv, 0, 1, 0), range(Class::Uav, 0, 2, 1)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
}

#[test]
fn every_executed_heap_read_uses_the_absolute_gpu_index_and_private_view() {
    let rs = signature();
    let opts = CompileOptions::default();
    for (bytes, varying, sites) in [(UNIFORM, false, 1), (VARYING, true, 3)] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let source = indexed::source(bytes, &rs).unwrap();
        assert_eq!(source, translate_unoptimized(&req).unwrap().access);
        for t in [
            translate(&req).unwrap(),
            translate_unoptimized(&req).unwrap(),
        ] {
            indexed::check_entry(ShaderStage::Compute, &t.reflection.info, &t.access).unwrap();
            assert!(
                indexed::check_entry(ShaderStage::Fragment, &t.reflection.info, &t.access).is_err()
            );
            let range = indexed::texture_range(&t.access).unwrap().unwrap();
            assert!(range.guarded_heap() && range.sampled);
            assert_eq!(range.texel_load, varying);
            assert_eq!(range.nonuniform, varying);
            assert_eq!(range.count, None);
            assert!(range.descriptor_range(u32::MAX).is_err());
            assert!(t
                .access
                .iter()
                .any(|a| matches!(a.kind, ResourceKind::TypedBuffer { .. })
                    && a.write
                    && !a.guarded_index()));
            for a in t.access.iter().filter(|a| a.guarded_heap()) {
                let v = a.index_value.unwrap();
                assert!(t
                    .msl
                    .contains(&format!("inside = ulong(v{v}) < pf_textures->marker")));
                assert!(t.msl.contains(&format!("inside ? v{v} : 0u")));
                assert!(t
                    .msl
                    .contains(&format!("pf_indexed_fault(pf_textures, v{v})")));
            }
            assert!(!t.msl.contains("pf_resources"));
            assert_eq!(t.msl.matches("denied || empty ? 0u : slot").count(), sites);
            assert_eq!(t.msl.matches("*>(pf_texture_slot)").count(), sites);
            for site in t.msl.split("denied || empty ? 0u : slot").skip(1) {
                assert!(
                    site.find("if (denied) return;").unwrap()
                        < site.find("*>(pf_texture_slot)").unwrap()
                );
            }
        }
    }
}

#[test]
fn one_unchecked_consumer_or_dependent_writer_keeps_full_admission() {
    for bad_use in [true, false] {
        let mut ir = imported(UNIFORM);
        let rs = signature();
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        packed_filter::derive(&ir, &mut plan);
        if bad_use {
            let handle = *plan
                .handles
                .iter()
                .find(|(_, n)| matches!(plan.access[**n].binding, Binding::Heap { .. }))
                .unwrap()
                .0;
            let loc = ir.blocks[0].code[0].loc;
            ir.blocks[0].code.push(Inst {
                loc,
                result: None,
                op: Op::Dx {
                    opcode: 73,
                    callee: 0,
                },
                args: vec![handle],
            });
        } else {
            plan.access.iter_mut().find(|a| a.write).unwrap().read = true;
        }
        indexed::derive(&ir, &mut plan);
        assert!(indexed::contract(&plan.access).unwrap().is_none());
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Xcode with both Metal SDKs"]
fn compile_direct_volume_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = signature();
    let opts = CompileOptions::default();
    for target in [MetalTarget::macos(27, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for bytes in [UNIFORM, VARYING] {
            let req = CompileRequest::new(bytes, Some(&rs), &opts);
            for t in [
                translate(&req).unwrap(),
                translate_unoptimized(&req).unwrap(),
            ] {
                assert!(indexed::contract(&t.access)
                    .unwrap()
                    .unwrap()
                    .guarded_heap());
                tools.compile(&t.msl).unwrap();
            }
        }
    }
}
