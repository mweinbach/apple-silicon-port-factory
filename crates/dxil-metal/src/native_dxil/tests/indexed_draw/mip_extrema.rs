use super::*;

pub(super) const MIP_EXTREMA: &[u8] =
    include_bytes!("../../fixtures/indexed_draw.mip_extrema.dxil");

#[test]
fn mip_extrema_need_both_proofs_and_no_raw_consumer() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(MIP_EXTREMA, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let lower = |coordinate_casts, coordinate_fractions, mip_extrema| {
            translate_with_passes(
                &req,
                Passes {
                    coordinate_casts,
                    coordinate_fractions,
                    mip_extrema,
                    ..base
                },
            )
            .unwrap()
        };
        for (levels, weights) in [(false, false), (true, false), (false, true)] {
            assert_eq!(lower(levels, weights, false), lower(levels, weights, true));
        }
        // The second computation also supplies an original float output.
        // No numeric replacements are allowed in that chain.
        let old = lower(true, true, false);
        let mut checked = lower(true, true, true);
        let before = checked.optimizations.len();
        checked.optimizations.retain(|x| x.pass != "mip_extrema");
        assert_eq!(before, checked.optimizations.len() + 1);
        let mut ops = Vec::new();
        assert_eq!(old.msl.lines().count(), checked.msl.lines().count());
        for (a, b) in old.msl.lines().zip(checked.msl.lines()) {
            if a == b {
                continue;
            }
            let op = if a.contains(" = pf_max(") {
                "max"
            } else {
                "min"
            };
            assert_eq!(
                b,
                a.replace(&format!(" = pf_{op}("), &format!(" = metal::f{op}("))
            );
            ops.push(op);
        }
        assert_eq!(ops, ["max", "max", "min"]);
        assert_eq!(checked.msl.matches(" = pf_max(").count(), 2);
        assert_eq!(checked.msl.matches(" = pf_min(").count(), 1);
        checked.msl = old.msl.clone();
        assert_eq!(old, checked);
    }
}
