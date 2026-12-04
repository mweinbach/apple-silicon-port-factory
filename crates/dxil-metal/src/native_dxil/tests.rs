use super::*;
use crate::{
    CompileOptions, DescriptorRange, DescriptorRangeType as Class, RootDescriptor,
    RootDescriptorKind, RootParameter, RootParameterKind as Param, RootSignature,
    RootSignatureDesc, RootSignatureVersion, StaticSampler,
};

const SAMPLERS: &[u8] = include_bytes!("../../tests/fixtures/static_samplers.cs.dxil");

fn range(class: Class, reg: u32, count: u32, offset: u32) -> DescriptorRange {
    DescriptorRange {
        range_type: class,
        num_descriptors: count,
        base_shader_register: reg,
        register_space: 0,
        flags: 0,
        offset_in_descriptors_from_table_start: offset,
    }
}

fn sampler_root(static_order: bool) -> std::sync::Arc<RootSignature> {
    let mut params = vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
        Param::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
    ];
    let mut samplers = vec![];
    if static_order {
        for shader_register in [1, 0] {
            samplers.push(StaticSampler {
                shader_register,
                ..Default::default()
            });
        }
    } else {
        params.push(Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]));
    }
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: params
            .into_iter()
            .map(|kind| RootParameter {
                kind,
                visibility: 0,
            })
            .collect(),
        static_samplers: samplers,
    })
}

#[test]
fn original_dxil_implicit_entry_and_sampler_abi() {
    for statics in [false, true] {
        let rs = sampler_root(statics);
        let opts = CompileOptions::default();
        let req = CompileRequest::new(SAMPLERS, Some(&rs), &opts);
        let t = translate(&req).unwrap();
        assert_eq!(
            t,
            translate(&req.entry_point("main").stage(ShaderStage::Compute)).unwrap()
        );
        assert_eq!(
            t.reflection.info,
            StageInfo::Compute {
                threadgroup_size: [16, 1, 1]
            }
        );
        assert_eq!(t.reflection.stage, ShaderStage::Compute);
        assert!(t.reflection.json.is_empty());
        assert_eq!(t.reflection.resources.len(), 3);
        assert_eq!(t.access.len(), 4);
        assert!(t.access[0].read && t.access[1].write);
        assert_eq!(
            t.access[2].binding,
            if statics {
                Binding::StaticSampler {
                    offset: 16,
                    index: 1,
                }
            } else {
                Binding::Table {
                    offset: 16,
                    index: 0,
                }
            }
        );
        assert!(t.msl.contains(".sample(") && t.msl.contains("[[buffer(2)]]"));
    }
}

#[test]
fn only_capability_declines_can_fall_back() {
    let rs = sampler_root(false);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(SAMPLERS, Some(&rs), &opts);
    assert!(!translate(&req.entry_point("absent"))
        .unwrap_err()
        .is_unsupported());
    assert!(!translate(&req.stage(ShaderStage::Vertex))
        .unwrap_err()
        .is_unsupported());
    assert!(
        !translate(&CompileRequest::new(&SAMPLERS[..80], None, &opts))
            .unwrap_err()
            .is_unsupported()
    );
    assert!(translate(&CompileRequest::new(SAMPLERS, None, &opts))
        .unwrap_err()
        .is_unsupported());
}
