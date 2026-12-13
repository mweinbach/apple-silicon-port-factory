use super::*;

pub(super) const FRACTIONS: &[u8] = include_bytes!("../../fixtures/indexed_draw.fractions.dxil");

#[test]
fn fractions_require_a_finite_upper_bound_and_a_numeric_lower_bound() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(FRACTIONS, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for predicated_scalars in [false, true] {
            for (native_saturate, ordered_saturate) in
                [(false, false), (true, false), (false, true), (true, true)]
            {
                let lower = |coordinate_fractions, bounded_fraction| {
                    translate_with_passes(
                        &req,
                        Passes {
                            coordinate_fractions,
                            bounded_fraction,
                            coordinate_casts: false,
                            predicated_scalars,
                            native_saturate,
                            ordered_saturate,
                            ..base
                        },
                    )
                    .unwrap()
                };
                let mut a = lower(false, false);
                let mut b = lower(true, false);
                // The bounded lowering is confined to compute shaders.
                assert_eq!(a, lower(false, true));
                assert_eq!(b, lower(true, true));
                let count = if native_saturate { 1 } else { 3 };
                let general = if predicated_scalars {
                    " = pf_fract("
                } else {
                    " = (isfinite("
                };
                assert_eq!(a.msl.matches(general).count(), 4);
                assert_eq!(b.msl.matches(general).count(), 4 - count);
                assert_eq!(b.msl.matches(" = fract(").count(), count);
                let changed: Vec<_> = b
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "coordinate_fractions")
                    .map(|o| o.value.unwrap())
                    .collect();
                assert_eq!(changed.len(), count);
                if predicated_scalars {
                    let n = a.optimizations.len();
                    a.optimizations.retain(|o| {
                        !(o.pass == "predicated_scalars"
                            && o.value.is_some_and(|v| changed.contains(&v)))
                    });
                    assert_eq!(n - a.optimizations.len(), count);
                }
                b.optimizations.retain(|o| o.pass != "coordinate_fractions");
                b.msl.clone_from(&a.msl);
                assert_eq!(a, b);
            }
        }
    }
}
