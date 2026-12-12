use super::*;

const MATCH: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_match.dxil");
const SWIZZLE: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_swizzle.dxil");
const POSITION: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_position.dxil");
const ENDPOINT: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_endpoint.dxil");
const UNBOUNDED: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_unbounded.dxil");

#[test]
fn schedule_only_the_same_checked_neighborhood_with_covering_guards() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], mip_pairs, null_regions, coordinate_fractions, structured| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    null_regions,
                    mip_pairs,
                    coordinate_fractions,
                    reuse_texture_slots: true,
                    mip_extents: true,
                    group_texture_loads: true,
                    fragment_tail: structured,
                    quad_read_loops: structured,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(MATCH, false, true, true, true);
        let mut b = lower(MATCH, true, true, true, true);
        let marker = "// first required mip";
        assert_eq!(a.msl.matches(marker).count(), 0);
        assert_eq!(b.msl.matches(marker).count(), 1, "{:?}", b.optimizations);
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "mip_pairs")
                .count(),
            1
        );
        let (entry, reads) = b.msl.split_once(marker).unwrap();
        assert!(entry.contains("if (!is_null_texture(reinterpret_cast<constant"));
        assert_eq!(reads.matches("t.tex.read(").count(), 5);
        for token in [
            "pf_indexed_fault(",
            "quad_any(",
            "quad_ballot(",
            "is_null_texture(",
            ".get_num_mip_levels()",
            "t.tex.read(",
            "dfdx(",
        ] {
            assert_eq!(
                a.msl.matches(token).count(),
                b.msl.matches(token).count(),
                "{token}"
            );
        }
        // The ordered high and low blend operands and fault schedule stay
        // part of the original checked translation.
        b.optimizations.retain(|o| o.pass != "mip_pairs");
        b.msl.clone_from(&a.msl);
        assert_eq!(a, b);
        for code in [SWIZZLE, POSITION, ENDPOINT, UNBOUNDED] {
            let original = lower(code, false, true, true, true);
            let trial = lower(code, true, true, true, true);
            assert_eq!(original, trial);
        }
        for (nulls, fractions, structured) in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            let a = lower(MATCH, false, nulls, fractions, structured);
            assert_eq!(a, lower(MATCH, true, nulls, fractions, structured));
        }
    }
}

#[test]
fn compare_only_a_proven_finite_fraction_with_exactly_one() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        for code in [MATCH, ENDPOINT, UNBOUNDED] {
            for enabled in [false, true] {
                let out = translate_with_passes(
                    &CompileRequest::new(code, Some(&rs), &opts),
                    Passes {
                        coordinate_fractions: enabled,
                        ..base
                    },
                )
                .unwrap();
                let folded: Vec<_> = out
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "fraction_bounds")
                    .collect();
                let expect = enabled && code == MATCH;
                assert_eq!(folded.len(), usize::from(expect));
                if expect {
                    let id = folded[0].value.unwrap();
                    let use_site = format!("v{id} = ((void)v");
                    let line = out.msl.lines().find(|l| l.contains(&use_site)).unwrap();
                    assert!(line.ends_with(", true);"));
                    // An integral level must still skip the upper sample.
                    assert!(out.msl.contains(" > as_type<float>(0x00000000u)"));
                }
            }
        }
    }
}
