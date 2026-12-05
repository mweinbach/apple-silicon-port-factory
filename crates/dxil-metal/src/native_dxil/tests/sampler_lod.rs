use super::*;

fn shapes(passes: Passes) -> Translation {
    let rs = root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 8, 0)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]),
    ]);
    let opts = CompileOptions::default();
    let code = include_bytes!("../fixtures/sampler_shapes.dxil");
    translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
}

#[test]
fn instruction_clamp_covers_each_view_and_only_the_selected_sampler() {
    for passes in [Passes::NONE, Passes::default()] {
        let t = shapes(passes);
        let state = t
            .access
            .iter()
            .position(|a| a.kind == ResourceKind::Sampler && !a.comparison)
            .unwrap() as u32;
        assert_eq!(
            t.access
                .iter()
                .filter(|a| a.packed_samplers.is_some())
                .count(),
            7
        );
        for a in &t.access {
            let expected = (a.sampled && !a.comparison).then_some(std::slice::from_ref(&state));
            assert_eq!(a.packed_samplers.as_deref(), expected);
        }
        assert_eq!(t.msl.matches("bool pf_empty =").count(), 11);
        assert!(t.msl.contains("pf_isotropic_lod(dfdx("));
        assert!(t
            .msl
            .contains("float3(t.tex.get_width(), t.tex.get_height(), t.tex.get_depth())"));
        assert_eq!(
            t.msl.matches("float pf_requested = pf_cube_lod(").count(),
            4
        );
        let samplers = t
            .access
            .iter()
            .filter(|a| a.kind == ResourceKind::Sampler)
            .map(|a| (a.register, a.instruction_clamp, a.sampler_lod, a.zero_bias))
            .collect::<Vec<_>>();
        assert_eq!(
            samplers,
            [
                (0, Some(true), SamplerLod::DimensionAware, false),
                (1, Some(false), SamplerLod::DimensionAware, false),
            ]
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode macOS, iOS and Simulator Metal toolchains"]
fn offline_clamp_shapes() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for passes in [Passes::NONE, Passes::default()] {
            let library = tools.compile(&shapes(passes).msl).unwrap();
            assert!(library.starts_with(b"MTLB"));
        }
        eprintln!("compiled both clamp variants for {target:?}");
    }
}
