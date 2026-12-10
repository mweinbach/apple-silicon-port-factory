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
