use super::*;
use crate::standalone::CONDITIONAL;
use dxil_metal::native::translate_for_dispatch;

pub(super) const ORDERED_PS: &[u8] = include_bytes!("../fixtures/standalone_ordered.ps.dxil");
pub(super) const ROUTED_VS: &[u8] = include_bytes!("../fixtures/standalone_ordered.vs.dxil");
pub(super) const LAYER_VS: &[u8] = include_bytes!("../fixtures/standalone_layer.vs.dxil");
pub(super) const SWAPPED_VS: &[u8] = include_bytes!("../fixtures/standalone_swapped.vs.dxil");

pub(super) fn ordered_root() -> std::sync::Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: root_signature::flags::ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        parameters: vec![RootParameter {
            visibility: 5,
            kind: RootParameterKind::Descriptor(
                RootDescriptorKind::Uav,
                RootDescriptor {
                    shader_register: 0,
                    register_space: 0,
                    flags: 0,
                },
            ),
        }],
        static_samplers: vec![],
    })
}

#[test]
fn ordered_pixel_reports_its_partner_and_never_assumes_a_projected_route() {
    let root = ordered_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ORDERED_PS, Some(&root), &opts);
    let t = translate_for_dispatch(&req).unwrap();
    assert_eq!(
        t.reflection.function_name,
        native_dxil::STANDALONE_ORDERED_FRAGMENT_ENTRY
    );
    assert_eq!(
        t.reflection.info.standalone_ordered_inputs(),
        Some(OrderedFragmentInputs {
            layer: true,
            viewport: true,
            primitive_base: true,
        })
    );
    assert!(t.msl.contains("user(pf_sv_rendertargetarrayindex_0), flat"));
    assert!(t.msl.contains("user(pf_sv_viewportarrayindex_0), flat"));
    assert!(t.msl.contains("user(pf_ordered_primitive_base), flat"));
    assert!(t.msl.contains("raster_order_group(0)"));
    assert!(t.source_notes().is_empty());
    let explicit = CompileOptions {
        native_ordered_routing: true,
        ..opts.clone()
    };
    let linked = CompileRequest::new(ORDERED_PS, Some(&root), &explicit);
    assert_ne!(req.cache_key(""), linked.cache_key(""));
    let linked = translate_for_dispatch(&linked).unwrap();
    assert_eq!(
        linked.reflection.function_name,
        native_dxil::ORDERED_FRAGMENT_ENTRY
    );
    assert_eq!(linked.bindings, t.bindings);
    let projected = CompileOptions {
        native_fragment: Some(FragmentProjection::default()),
        ..opts.clone()
    };
    let err = translate_for_dispatch(&CompileRequest::new(ORDERED_PS, Some(&root), &projected))
        .unwrap_err();
    assert!(err.to_string().contains("layered inputs"), "{err}");
    let named = CompileOptions {
        metal_function_name: Some("unmarked".into()),
        ..opts.clone()
    };
    assert!(translate_for_dispatch(&CompileRequest::new(ORDERED_PS, Some(&root), &named)).is_err());
    let reserved = CompileOptions {
        metal_function_name: Some(native_dxil::STANDALONE_ORDERED_FRAGMENT_ENTRY.into()),
        ..opts
    };
    assert!(translate_for_dispatch(&CompileRequest::new(CONDITIONAL, None, &reserved)).is_err());
    for bytes in [ROUTED_VS, LAYER_VS, SWAPPED_VS] {
        let t =
            translate_for_dispatch(&CompileRequest::new(bytes, Some(&root), &explicit)).unwrap();
        assert_eq!(
            t.reflection.function_name,
            native_dxil::ORDERED_VERTEX_ENTRY
        );
    }
}
