use super::*;

pub(super) const BRANCH: &[u8] = include_bytes!("../fixtures/branch_math.dxil");
pub(super) const STRICT: &[u8] = include_bytes!("../fixtures/branch_math.precise.dxil");

#[test]
fn scope_fast_math_to_dynamic_fast_division() {
    let opts = CompileOptions::default();
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for base in [Passes::NONE, Passes::default()] {
        for fuse_products in [false, true] {
            let lower = |code, reciprocal| {
                translate_with_passes(
                    &CompileRequest::new(code, Some(&rs), &opts),
                    Passes {
                        reciprocal,
                        unit_ratio: false,
                        fuse_products,
                        ..base
                    },
                )
                .unwrap()
            };
            assert_eq!(lower(STRICT, false), lower(STRICT, true));
            assert_eq!(lower(fused::FAST, false), lower(fused::FAST, true));
            let mut direct = lower(BRANCH, false);
            let mut scoped = lower(BRANCH, true);
            assert!(!direct.msl.contains("pf_rcp"));
            assert_eq!(
                scoped
                    .msl
                    .matches("#pragma METAL fp math_mode(fast)")
                    .count(),
                1
            );
            assert_eq!(scoped.msl.matches(" = pf_ratio(").count(), 2);
            assert!(scoped.msl.contains(include_str!("../reciprocal.metal")));
            let count = |name| {
                scoped
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == name)
                    .count()
            };
            assert_eq!(count("reciprocal"), 2);
            assert_eq!(count("fuse_products"), usize::from(fuse_products));
            scoped.optimizations.retain(|o| o.pass != "reciprocal");
            scoped.msl.clear();
            direct.msl.clear();
            assert_eq!(scoped, direct);
        }
    }
}

#[test]
fn unit_ratio_needs_a_fast_unit_numerator_and_permission() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for compatibility_flags in [0, crate::compat::DISABLE_NAN_INF_OPTIMIZATION] {
        let opts = CompileOptions {
            compatibility_flags,
            ..Default::default()
        };
        for (code, reciprocal) in [(STRICT, true), (BRANCH, false), (BRANCH, true)] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            let lower = |unit_ratio| {
                translate_with_passes(
                    &req,
                    Passes {
                        reciprocal,
                        unit_ratio,
                        ..Passes::NONE
                    },
                )
                .unwrap()
            };
            let mut before = lower(false);
            let mut after = lower(true);
            if code == STRICT || !reciprocal || compatibility_flags != 0 {
                assert_eq!(before, after);
                continue;
            }
            assert_eq!(after.msl.matches(" = pf_ratio(").count(), 1);
            assert_eq!(after.msl.matches(" = pf_unit_ratio(").count(), 1);
            assert!(!after.msl.contains("pf_ratio(as_type<float>(0x3f800000u)"));
            assert_eq!(after.optimizations.len(), before.optimizations.len() + 1);
            after.optimizations.retain(|o| o.pass != "unit_ratio");
            after.msl.clear();
            before.msl.clear();
            assert_eq!(after, before);
        }
    }
}

pub(super) const QUANTIZED: &[u8] = include_bytes!("../fixtures/quantized.dxil");

#[test]
fn bounded_division_requires_permission() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let strict = include_bytes!("../fixtures/quantized.precise.dxil");
    for compatibility_flags in [0, crate::compat::DISABLE_NAN_INF_OPTIMIZATION] {
        let opts = CompileOptions {
            compatibility_flags,
            ..Default::default()
        };
        for code in [QUANTIZED, strict] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            for half_narrow in [false, true] {
                let lower = |quantized_divisions| {
                    translate_with_passes(
                        &req,
                        Passes {
                            half_narrow,
                            quantized_divisions,
                            ..Passes::NONE
                        },
                    )
                    .unwrap()
                };
                let mut before = lower(false);
                let mut after = lower(true);
                let count = |name| {
                    after
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == name)
                        .count()
                };
                assert_eq!(count("half_narrow"), if half_narrow { 4 } else { 0 });
                if compatibility_flags != 0 || code == strict {
                    assert_eq!(before, after);
                    continue;
                }
                assert_eq!(count("quantized_divisions"), 1);
                assert_eq!(after.msl.matches(" = pf_quant_ratio(").count(), 1);
                after
                    .optimizations
                    .retain(|o| o.pass != "quantized_divisions");
                after.msl.clear();
                before.msl.clear();
                assert_eq!(before, after);
            }
        }
    }
}

#[test]
fn extrema_needs_permission() {
    let rs = super::waves::two_buffers(RootDescriptorKind::Srv);
    let code = include_bytes!("../fixtures/extrema.dxil");
    let strict = include_bytes!("../fixtures/extrema.precise.dxil");
    for (bytes, locked) in [(code.as_slice(), true), (strict.as_slice(), false)] {
        let mut opts = CompileOptions::default();
        if locked {
            opts.compatibility_flags |= crate::compat::DISABLE_NAN_INF_OPTIMIZATION;
        }
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let t = translate_with_passes(
            &req,
            Passes {
                numeric_extrema: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(t, translate_with_passes(&req, Passes::NONE).unwrap());
    }
}
