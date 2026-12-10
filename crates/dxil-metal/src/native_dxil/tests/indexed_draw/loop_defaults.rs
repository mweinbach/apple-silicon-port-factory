use super::*;

pub(super) const FIXED: &[u8] = include_bytes!("../../fixtures/indexed_draw.prefill.dxil");
pub(super) const VARY: &[u8] = include_bytes!("../../fixtures/indexed_draw.varyfirst.dxil");

#[test]
fn only_literal_bypass_values_move_to_the_loop_guard() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let translate = |code: &[u8], fragment_tail, loop_defaults| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    fragment_tail,
                    loop_defaults,
                    ..base
                },
            )
            .unwrap()
        };
        for code in [FIXED, VARY] {
            assert_eq!(translate(code, false, false), translate(code, false, true));
        }
        assert_eq!(translate(VARY, true, false), translate(VARY, true, true));
        let a = translate(FIXED, true, false);
        let mut b = translate(FIXED, true, true);
        let candidates: Vec<_> = b
            .optimizations
            .iter()
            .filter(|o| o.pass == "loop_defaults")
            .collect();
        assert_eq!(candidates.len(), 1);
        let site = format!("// block {}\n", candidates[0].block);
        let window = |msl: &str| {
            let src = msl.split_once(&site).unwrap().1;
            let at = src.find("if (").unwrap();
            ["0xc0400000u", "0x40a00000u", "0x40e00000u"].map(|v| src.find(v).unwrap() < at)
        };
        assert_eq!(window(&a.msl), [false; 3]);
        assert_eq!(window(&b.msl), [true; 3]);
        let (guard, _) = b
            .msl
            .split_once(&site)
            .unwrap()
            .1
            .split_once("if (")
            .unwrap();
        for literal in ["0xc0400000u", "0x40a00000u", "0x40e00000u"] {
            let line = guard.lines().find(|l| l.contains(literal)).unwrap();
            assert!(line.trim_start().starts_with('v') && !line.contains("next"));
        }
        for marker in [
            ".read(",
            "discard_fragment();",
            "pf_indexed_fault(",
            "dfdx(",
            "while (block_id ==",
        ] {
            let n = a.msl.matches(marker).count();
            assert!(n > 0, "{marker}");
            assert_eq!(b.msl.matches(marker).count(), n, "{marker}");
        }
        b.msl.clone_from(&a.msl);
        b.optimizations.retain(|o| o.pass != "loop_defaults");
        assert_eq!(a, b);
    }
}
