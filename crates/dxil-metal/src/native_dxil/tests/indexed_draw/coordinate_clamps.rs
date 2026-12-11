use super::*;

pub(super) const CLAMPS: &[u8] = include_bytes!("../../fixtures/indexed_draw.clamps.dxil");

#[test]
fn remove_only_proven_integer_clamps() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CLAMPS, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for ordered_saturate in [false, true] {
            let translate = |coordinate_casts, native_saturate, coordinate_clamps| {
                translate_with_passes(
                    &req,
                    Passes {
                        coordinate_clamps,
                        coordinate_casts,
                        native_saturate,
                        ordered_saturate,
                        ..base
                    },
                )
                .unwrap()
            };
            for (casts, hardware) in [(false, false), (true, true)] {
                assert_eq!(
                    translate(casts, hardware, false),
                    translate(casts, hardware, true)
                );
            }
            let a = translate(true, false, false);
            let mut b = translate(true, false, true);
            let count = b.optimizations.len();
            b.optimizations.retain(|o| o.pass != "coordinate_clamps");
            assert_eq!(count - b.optimizations.len(), 5);
            // Each change must only copy one operand of the old clamp.
            let mut changed = 0;
            assert_eq!(a.msl.lines().count(), b.msl.lines().count());
            for (old, new) in a.msl.lines().zip(b.msl.lines()) {
                if old == new {
                    continue;
                }
                let (dest, expr) = old.split_once(" = ").unwrap();
                let copy = new.strip_prefix(dest).unwrap().strip_prefix(" = ").unwrap();
                let value = copy.strip_suffix(';').unwrap();
                assert!(value.starts_with('v') && value[1..].parse::<u32>().is_ok());
                assert!(
                    expr.starts_with("as_type<uint>(max(")
                        || expr.starts_with("as_type<uint>(min(")
                        || expr.starts_with("min(")
                );
                assert!(
                    expr.contains(&format!("({value})"))
                        || expr.contains(&format!("({value}, "))
                        || expr.ends_with(&format!(", {value});"))
                );
                changed += 1;
            }
            assert_eq!(changed, 5);
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
    }
}
