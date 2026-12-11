use super::*;

mod compact;
mod ellipse;
mod samples;

pub(super) const PAIRED: &[u8] = include_bytes!("../../fixtures/indexed_draw.footprints.dxil");
pub(super) const APART: &[u8] = include_bytes!("../../fixtures/indexed_draw.apart.dxil");

#[test]
fn share_only_complete_equal_axes_in_one_block() {
    let rs = layout();
    let opts = CompileOptions::default();
    let translate = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    for base in [Passes::NONE, Passes::default()] {
        let on = Passes {
            share_gradients: true,
            short_gradient_lines: true,
            primary_mip: true,
            shared_sample_guards: true,
            linear_mip_pairs: true,
            shared_footprints: true,
            footprint_edges: false,
            compact_footprints: false,
            shared_ellipse: false,
            ..base
        };
        let off = |p| Passes {
            shared_footprints: false,
            ..p
        };
        for code in [APART, LINES, packed_taps::PLANE, MS, VS] {
            assert_eq!(translate(code, on), translate(code, off(on)));
        }
        for p in [
            Passes {
                linear_mip_pairs: false,
                ..on
            },
            Passes {
                primary_mip: false,
                ..on
            },
            Passes {
                shared_sample_guards: false,
                ..on
            },
            Passes {
                short_gradient_lines: false,
                ..on
            },
            Passes {
                share_gradients: false,
                ..on
            },
        ] {
            assert_eq!(translate(PAIRED, p), translate(PAIRED, off(p)));
        }
        let before = translate(PAIRED, off(on));
        let mut after = translate(PAIRED, on);
        assert_eq!(before.msl.matches(" = pf_grad_plane(").count(), 4);
        assert!(!before.msl.contains("PFPlanePlan"));
        let msl = &after.msl;
        assert_eq!(msl.matches("PFPlanePlan pf_line").count(), 1);
        assert_eq!(msl.matches(" = pf_plan(").count(), 1);
        assert_eq!(msl.matches(" = pf_planned(").count(), 4);
        assert!(!msl.contains("pf_grad_plane("));
        let body = msl.split_once("float4 pf_planned(").unwrap().1;
        let null = body.find("is_null_texture(t.tex)").unwrap();
        let sampler = body.find("->slots[pf_slot]").unwrap();
        let dimensions = body.find("t.tex.get_width()").unwrap();
        let fallback = body.find("return pf_grad_other(").unwrap();
        let scale = body.find("pf_rescale(line, size.x)").unwrap();
        assert!(
            null < sampler && sampler < dimensions && dimensions < fallback && fallback < scale
        );
        assert!(body.find(" = pf_plan(").unwrap() < body.find(" = pf_planned(").unwrap());
        for key in [
            "is_null_texture(",
            "pf_indexed_fault(",
            "discard_fragment()",
        ] {
            assert_eq!(msl.matches(key).count(), before.msl.matches(key).count());
        }
        let count = after.optimizations.len();
        after
            .optimizations
            .retain(|o| o.pass != "shared_footprints");
        assert_eq!(count - after.optimizations.len(), 3);
        after.msl.clone_from(&before.msl);
        assert_eq!(after, before);
    }
}

pub(super) const CHAIN: &[u8] = include_bytes!("../../fixtures/indexed_draw.chain.dxil");
pub(super) const BYPASS: &[u8] = include_bytes!("../../fixtures/indexed_draw.bypass.dxil");

#[test]
fn carry_only_an_identical_footprint_from_the_sole_predecessor() {
    let rs = layout();
    let opts = CompileOptions::default();
    let translate = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    for base in [Passes::NONE, Passes::default()] {
        let local = Passes {
            share_gradients: true,
            short_gradient_lines: true,
            primary_mip: true,
            shared_sample_guards: true,
            linear_mip_pairs: true,
            shared_footprints: true,
            footprint_edges: false,
            compact_footprints: false,
            shared_ellipse: false,
            shared_line_samples: false,
            ..base
        };
        let carry = |p| Passes {
            footprint_edges: true,
            ..p
        };
        for code in [BYPASS, PAIRED, LINES, packed_taps::PLANE, MS, VS] {
            assert_eq!(translate(code, carry(local)), translate(code, local));
        }
        for disabled in [
            Passes {
                shared_footprints: false,
                ..local
            },
            Passes {
                linear_mip_pairs: false,
                ..local
            },
            Passes {
                shared_sample_guards: false,
                ..local
            },
        ] {
            assert_eq!(
                translate(CHAIN, carry(disabled)),
                translate(CHAIN, disabled)
            );
        }
        for (code, edges, samples) in [(CHAIN, 2, 4), (APART, 1, 2)] {
            let before = translate(code, local);
            let mut after = translate(code, carry(local));
            let count = |s: &str, call: &str| s.matches(call).count();
            assert_eq!(count(&after.msl, " = pf_plan("), 1);
            assert_eq!(count(&after.msl, " = pf_planned("), samples);
            assert_eq!(count(&after.msl, " = pf_grad_plane("), 4 - samples);
            let line = after
                .msl
                .split_once("PFPlanePlan pf_line")
                .unwrap()
                .1
                .split_once(';')
                .unwrap()
                .0;
            assert_eq!(count(&after.msl, &format!(", pf_line{line});")), samples);
            assert!(
                after.msl.find(" = pf_plan(").unwrap() < after.msl.find(" = pf_planned(").unwrap()
            );
            let old = after.optimizations.len();
            after.optimizations.retain(|o| o.pass != "footprint_edges");
            assert_eq!(old - after.optimizations.len(), edges);
            after.msl.clone_from(&before.msl);
            assert_eq!(after, before);
        }
    }
}

pub(super) const TWO_LINES: &[u8] = include_bytes!("../../fixtures/indexed_draw.twolines.dxil");

#[test]
fn outline_the_builder_only_when_two_distinct_plans_exist() {
    let rs = layout();
    let opts = CompileOptions::default();
    let translate = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    for base in [Passes::NONE, Passes::default()] {
        let inline = Passes {
            share_gradients: true,
            short_gradient_lines: true,
            primary_mip: true,
            shared_sample_guards: true,
            linear_mip_pairs: true,
            shared_footprints: true,
            outline_footprints: false,
            ..base
        };
        let outline = |p| Passes {
            outline_footprints: true,
            ..p
        };
        for code in [CHAIN, BYPASS, PAIRED, APART, LINES, VS, MS] {
            assert_eq!(translate(code, inline), translate(code, outline(inline)));
        }
        let off = Passes {
            shared_footprints: false,
            ..inline
        };
        assert_eq!(
            translate(TWO_LINES, off),
            translate(TWO_LINES, outline(off))
        );
        let mut before = translate(TWO_LINES, inline);
        let mut after = translate(TWO_LINES, outline(inline));
        assert_eq!(before.msl.matches(" = pf_plan(").count(), 2);
        assert_eq!(before.msl.matches(" = pf_planned(").count(), 4);
        let signature = "inline PFPlanePlan pf_plan(";
        assert_eq!(before.msl.matches(signature).count(), 1);
        before.msl = before.msl.replace(
            signature,
            "static __attribute__((noinline)) PFPlanePlan pf_plan(",
        );
        let count = after.optimizations.len();
        after
            .optimizations
            .retain(|o| o.pass != "outline_footprints");
        assert_eq!(count - after.optimizations.len(), 1);
        assert_eq!(after, before);
    }
}
