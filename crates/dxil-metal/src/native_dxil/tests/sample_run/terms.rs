use super::*;

#[test]
fn reuse_only_prefetched_terms_on_a_verified_rgb_volume() {
    assert!(!Passes::NONE.volume_terms);
    assert_eq!(
        Passes::default().volume_terms,
        cfg!(feature = "experimental-volume-terms")
    );
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);

    for rgb_words in [false, true] {
        for volume_weights in [false, true] {
            for volume_fma in [false, true] {
                for volume_interior in [false, true] {
                    let build = |volume_terms| {
                        translate_with_passes(
                            &req,
                            Passes {
                                rgb_words,
                                volume_weights,
                                volume_fma,
                                volume_interior,
                                volume_terms,
                                fixed_axis: true,
                                ..Passes::NONE
                            },
                        )
                        .unwrap()
                    };
                    let before = build(false);
                    let mut after = build(true);
                    if rgb_words && volume_weights {
                        let line = "    if (x.f) pf_packed_add(sum, t100, wx[1] * wy[0] * wz[0]);";
                        assert_eq!(before.msl.matches(line).count(), 1);
                        assert!(!after.msl.contains(line));
                        let mut expected = before.msl.clone();
                        let mut removed = 0;
                        // The only change is in the final exact accumulation.
                        // In particular, every predicate on a load remains.
                        for l in before.msl.lines().filter(|l| {
                            l.starts_with("    if (")
                                && l.contains(") pf_packed_add(sum, t")
                                && l.contains(" * wz[")
                        }) {
                            let (_, call) = l.split_once(") pf_packed_add(").unwrap();
                            expected =
                                expected.replacen(l, &format!("    pf_packed_add({call}"), 1);
                            removed += 1;
                        }
                        assert_eq!(removed, 7);
                        assert_eq!(after.msl, expected);
                        let old = after.optimizations.len();
                        after.optimizations.retain(|o| o.pass != "volume_terms");
                        assert_eq!(old, after.optimizations.len() + 4);
                        after.msl.clone_from(&before.msl);
                    }
                    assert_eq!(after, before);
                }
            }
        }
    }
}

#[test]
fn inactive_volume_terms_must_alias_the_first_positive_tap() {
    // Both readers are part of the proof. Every inactive value must be
    // identical to the first tap before the maximum can be reused.
    let generic = include_str!("../../texture/volume_weights.metal");
    let interior = include_str!("../../texture/volume_interior.metal");
    for src in [generic, interior] {
        for k in 1..8 {
            let bit = |n: i32| (k >> n) & 1;
            let name = format!("t{}{}{}", bit(0), bit(1), bit(2));
            let guard = ["x.f", "y.f", "z.f"]
                .into_iter()
                .enumerate()
                .filter_map(|(j, axis)| (k & (1 << j) != 0).then_some(axis))
                .collect::<Vec<_>>()
                .join(" && ");
            let tap = format!(
                "{name} = {guard} ? tap({}, {}, {}) : t000;",
                bit(0),
                bit(1),
                bit(2)
            );
            assert!(src.contains(&tap), "{tap}");
        }
    }
    assert!(interior.contains("(fraction != 0u)"));
}
