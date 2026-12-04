//! No Apple converter or GPU needed. See the unorm_precision replay example
//! for end-to-end checks of this same mixed precise/non-precise shader.
use dxil_metal::{
    native_dxil::{translate, translate_unoptimized, ResourceKind},
    CompileOptions, CompileRequest, DescriptorRangeType, RootSignature, RootSignatureDesc,
};

#[test]
fn preserve_split_arithmetic_and_float_texture_store_with_and_without_passes() {
    let dxil = include_bytes!("fixtures/unorm_precision.cs.dxil");
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(dxil).unwrap());
    let opts = CompileOptions::default();
    let request = CompileRequest::new(dxil, Some(&root), &opts);
    for t in [translate_unoptimized(&request).unwrap(), translate(&request).unwrap()] {
        assert_eq!(t.access.len(), 2);
        let output = t.access.iter().find(|a| a.class == DescriptorRangeType::Uav).unwrap();
        assert_eq!(output.kind, ResourceKind::Texture3d { component: 14 });
        assert!(output.write && !output.read && !output.atomic && !output.texel_load);
        let input = t.access.iter().find(|a| a.class == DescriptorRangeType::Cbv).unwrap();
        assert_eq!(input.kind, ResourceKind::ConstantBuffer { bytes: 32 });
        assert!(input.read && !input.write);

        assert!(t.msl.contains("#pragma clang fp contract(off)"));
        assert!(t.msl.contains("precise::log2(") && t.msl.contains("precise::exp2("));
        assert!(!t.msl.contains("fast::") && !t.msl.contains("fma("));
        assert!(t.msl.contains("texture3d<float, access::write>"));
        assert_eq!(t.msl.matches(".write(").count(), 1);
    }
}
