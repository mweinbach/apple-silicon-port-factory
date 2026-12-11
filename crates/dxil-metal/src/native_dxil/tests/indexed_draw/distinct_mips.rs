use super::*;

pub(super) const PAIR: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_pair.dxil");
pub(super) const WRAP: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_wrap.dxil");
pub(super) const OTHER: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_other.dxil");
pub(super) const UNION: &[u8] = include_bytes!("../../fixtures/indexed_draw.mip_union.dxil");

#[test]
fn only_the_proven_view_on_the_true_edge_can_skip_its_group_guard() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], distinct_mips, mip_extents, group_texture_loads| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    reuse_texture_slots: true,
                    group_texture_loads,
                    mip_extents,
                    distinct_mips,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(PAIR, false, true, true);
        let mut b = lower(PAIR, true, true, true);
        assert_eq!(a.msl.matches("!is_null_texture(").count(), 2);
        assert_eq!(b.msl.matches("!is_null_texture(").count(), 1);
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "distinct_mips")
                .count(),
            1
        );
        let original_reads = |msl: &str| {
            msl.lines()
                .filter(|s| {
                    s.contains(".read(")
                        || s.contains("pf_indexed_fault(")
                        || s.contains("dfdx(")
                        || s.contains("t.tex.get_")
                })
                .map(|s| s.trim().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(b.msl.matches("t.tex.read(").count(), 2);
        assert_eq!(original_reads(&a.msl), original_reads(&b.msl));
        b.msl = a.msl.clone();
        b.optimizations.retain(|o| o.pass != "distinct_mips");
        assert_eq!(a, b);

        for (bytes, extents, group) in [
            (PAIR, false, true),
            (PAIR, true, false),
            (WRAP, true, true),
            (OTHER, true, true),
            (UNION, true, true),
        ] {
            let before = lower(bytes, false, extents, group);
            let after = lower(bytes, true, extents, group);
            // All negative programs must still issue both texel reads.
            assert_eq!(before.msl.matches("t.tex.read(").count(), 2);
            assert!(before.msl.matches("!is_null_texture(").count() >= 2);
            assert_eq!(before, after);
        }
    }
}

#[test]
fn cap_must_come_from_the_same_level_zero_query() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], mip_extents, capped_mips| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    reuse_texture_slots: true,
                    mip_extents,
                    capped_mips,
                    ..base
                },
            )
            .unwrap()
        };
        for bytes in [PAIR, UNION] {
            let a = lower(bytes, true, false);
            let mut b = lower(bytes, true, true);
            let count = b.optimizations.len();
            b.optimizations.retain(|o| o.pass != "capped_mips");
            assert_eq!(count - b.optimizations.len(), 1);
            assert_eq!(a.msl.matches(" >> min(mip, 31u)").count(), 1);
            assert!(!b.msl.contains(" >> min(mip, 31u)"));
            assert_eq!(b.msl.matches(".xy >> mip").count(), 1);
            assert!(b.msl.contains(".w != 0u));"));
            for op in [
                "t.tex.read(",
                "get_num_mip_levels(",
                "is_null_texture(",
                "pf_indexed_fault(",
                "dfdx(",
            ] {
                assert_eq!(a.msl.matches(op).count(), b.msl.matches(op).count());
            }
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
        for (bytes, extents) in [(PAIR, false), (UNION, false), (WRAP, true), (OTHER, true)] {
            assert_eq!(lower(bytes, extents, false), lower(bytes, extents, true));
        }
    }
}
