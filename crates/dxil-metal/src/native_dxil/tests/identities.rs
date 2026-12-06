use super::*;

pub(super) const SAT: &[u8] = include_bytes!("../fixtures/saturate.dxil");
pub(super) const PRECISE: &[u8] = include_bytes!("../fixtures/saturate.precise.dxil");

#[test]
fn retain_inputs_stores_and_one_saturation_per_component() {
    let opts = CompileOptions::default();
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for code in [SAT, PRECISE] {
        for base in [Passes::NONE, Passes::default()] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            let lower = |scalar_identities| {
                translate_with_passes(
                    &req,
                    Passes {
                        scalar_identities,
                        native_saturate: false,
                        ..base
                    },
                )
                .unwrap()
            };
            let direct = lower(false);
            let mut simple = lower(true);
            let prefix = "pf_min(1.0f, pf_max(0.0f, ";
            assert_eq!(direct.msl.matches(prefix).count(), 5);
            assert_eq!(simple.msl.matches(prefix).count(), 4);
            assert_eq!(direct.msl.matches(" = fabs(").count(), 1);
            assert!(!simple.msl.contains(" = fabs("));
            assert_eq!(
                simple
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "scalar_identities")
                    .count(),
                2
            );
            simple
                .optimizations
                .retain(|o| o.pass != "scalar_identities");
            simple.msl = direct.msl.clone();
            assert_eq!(simple, direct);
        }
    }
}

#[test]
fn narrow_only_saturate_to_the_precise_metal_operation() {
    let opts = CompileOptions::default();
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for code in [SAT, PRECISE] {
        for scalar_identities in [false, true] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            let lower = |native_saturate| {
                translate_with_passes(
                    &req,
                    Passes {
                        scalar_identities,
                        native_saturate,
                        ..Passes::default()
                    },
                )
                .unwrap()
            };
            let control = lower(false);
            let mut scoped = lower(true);
            let count = if scalar_identities { 4 } else { 5 };
            assert_eq!(
                scoped
                    .optimizations
                    .iter()
                    .filter(|x| x.pass == "native_saturate")
                    .count(),
                count
            );
            assert_eq!(
                scoped.msl.matches("metal::precise::saturate(").count(),
                count
            );
            assert!(!scoped.msl.contains("fast::saturate"));
            assert!(!scoped.msl.contains("pf_min(1.0f, pf_max(0.0f, "));
            scoped.optimizations.retain(|x| x.pass != "native_saturate");
            scoped.msl = control.msl.clone();
            assert_eq!(control, scoped);
        }
    }
}
