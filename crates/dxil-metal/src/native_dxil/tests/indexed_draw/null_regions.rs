use super::*;

pub(super) const PAIR: &[u8] = include_bytes!("../../fixtures/indexed_draw.null_pair.dxil");
pub(super) const LOOP: &[u8] = include_bytes!("../../fixtures/indexed_draw.null_loop.dxil");
pub(super) const NEXT: &[u8] = include_bytes!("../../fixtures/indexed_draw.null_next.dxil");
const ESCAPE: &[u8] = include_bytes!("../../fixtures/indexed_draw.null_escape.dxil");
const PRODUCT: &[u8] = include_bytes!("../../fixtures/indexed_draw.null_product.dxil");
const SIGN: &[u8] = include_bytes!("../../fixtures/indexed_draw.null_sign.dxil");
const VIEW: &[u8] = include_bytes!("../../fixtures/indexed_draw.null_view.dxil");
const KILL: &[u8] = include_bytes!("../../fixtures/indexed_draw.null_kill.dxil");

#[test]
fn skip_only_the_closed_positive_zero_path_after_a_successful_selection() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], null_regions, mip_extents, structured| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    null_regions,
                    mip_extents,
                    reuse_texture_slots: true,
                    group_texture_loads: true,
                    quad_read_loops: structured,
                    fragment_tail: structured,
                    ..base
                },
            )
            .unwrap()
        };
        for (code, reads) in [(PAIR, 4), (LOOP, 4), (NEXT, 3)] {
            let a = lower(code, false, true, true);
            let mut b = lower(code, true, true, true);
            let guards = "if (!is_null_texture(reinterpret_cast<constant PFTexture<";
            assert_eq!(a.msl.matches(guards).count(), 0);
            assert_eq!(b.msl.matches(guards).count(), 1, "{:?}", b.optimizations);
            let (prefix, rest) = b.msl.split_once(guards).unwrap();
            assert!(prefix.contains("pf_texture_slot = "));
            assert!(rest.contains("t.tex.get_num_mip_levels()"));
            assert_eq!(b.msl.matches("t.tex.read(").count(), reads);
            for token in [
                "t.tex.read(",
                "pf_indexed_fault(",
                "pf_indexed_slot(",
                "t.tex.get_",
                "quad_ballot(",
                "quad_any(",
                "dfdx(",
                "discard_fragment()",
            ] {
                let lines = |t: &Translation| {
                    t.msl
                        .lines()
                        .filter(|s| s.contains(token))
                        .map(|s| s.trim().to_owned())
                        .collect::<Vec<_>>()
                };
                assert_eq!(lines(&a), lines(&b), "{token}");
            }
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|o| o.pass == "null_regions")
                    .count(),
                1
            );
            b.optimizations.retain(|o| o.pass != "null_regions");
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
            assert_eq!(
                lower(code, true, false, true),
                lower(code, false, false, true)
            );
            assert_eq!(
                lower(code, true, true, false),
                lower(code, false, true, false)
            );
        }
        // Respect extra live values, unknown weights, negative zero, a
        // second handle and a late kill. No changes even to reporting.
        for code in [ESCAPE, PRODUCT, SIGN, VIEW, KILL] {
            assert_eq!(
                lower(code, true, true, true),
                lower(code, false, true, true)
            );
        }
    }
}
