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
