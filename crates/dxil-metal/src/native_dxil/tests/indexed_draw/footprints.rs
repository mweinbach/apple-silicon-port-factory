use super::*;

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
