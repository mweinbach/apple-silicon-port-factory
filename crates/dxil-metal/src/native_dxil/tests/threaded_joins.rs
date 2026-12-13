use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/threaded_joins.dxil");

pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    waves::two_buffers(RootDescriptorKind::Cbv)
}

#[test]
fn thread_only_the_second_decision_and_preserve_resources() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let before = inspect(
            &req,
            Passes {
                threaded_joins: false,
                ..base
            },
        )
        .unwrap();
        let passes = Passes {
            threaded_joins: true,
            ..base
        };
        let after = inspect(&req, passes).unwrap();
        assert_eq!(inspect(&req, passes).unwrap(), after);
        let a = &before.translation;
        let b = &after.translation;
        assert_eq!(a.access, b.access);
        assert_eq!(a.reflection, b.reflection);
        assert_eq!(a.source_entry, b.source_entry);
        assert_eq!(a.uav_ordering, b.uav_ordering);
        assert_eq!(a.phi_refinements, b.phi_refinements);
        assert_eq!(a.group_refinements, b.group_refinements);
        assert_eq!(
            a.optimizations
                .iter()
                .filter(|o| o.pass == "threaded_joins")
                .count(),
            0
        );
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "threaded_joins")
                .count(),
            1
        );
        assert_eq!(
            a.msl.matches("pf_load(p, size,").count(),
            b.msl.matches("pf_load(p, size,").count()
        );
        assert_eq!(
            a.msl.matches("pf_store(p, size,").count(),
            b.msl.matches("pf_store(p, size,").count()
        );
        assert_ne!(a.msl, b.msl);
    }
}
#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_threaded_joins_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for base in [Passes::NONE, Passes::default()] {
            let t = translate_with_passes(
                &req,
                Passes {
                    threaded_joins: true,
                    ..base
                },
            )
            .unwrap();
            assert!(t.optimizations.iter().any(|o| o.pass == "threaded_joins"));
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
