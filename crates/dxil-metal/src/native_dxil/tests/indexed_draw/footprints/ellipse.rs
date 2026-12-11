use super::*;

#[test]
fn share_only_an_identical_normalized_ellipse() {
    let rs = layout();
    let opts = CompileOptions::default();
    let lower = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    let body = include_str!("../../../texture/ellipse.metal");
    let call = include_str!("../../../texture/ellipse_call.metal");
    let definition = format!(
        "struct PFEigen {{ float2 axis; float major2; float area; }};\n\
         static __attribute__((noinline)) PFEigen pf_eigen(float2 x, float2 y) {{\n\
         {body}    return {{axis, major2, area}};\n}}\n"
    );
    for base in [Passes::NONE, Passes::default()] {
        let control = Passes {
            share_gradients: true,
            short_gradient_lines: true,
            primary_mip: true,
            shared_sample_guards: true,
            linear_mip_pairs: true,
            shared_footprints: true,
            footprint_edges: false,
            shared_ellipse: false,
            ..base
        };
        let enable = |passes| Passes {
            shared_ellipse: true,
            ..passes
        };
        for code in [APART, LINES, packed_taps::PLANE, VS, MS] {
            assert_eq!(lower(code, control), lower(code, enable(control)));
        }
        let off = Passes {
            shared_footprints: false,
            ..control
        };
        assert_eq!(lower(PAIRED, off), lower(PAIRED, enable(off)));
        for combination in 0..8 {
            let original = Passes {
                outline_footprints: combination & 1 != 0,
                compact_footprints: combination & 2 != 0,
                plane_words: combination & 4 != 0,
                ..control
            };
            let before = lower(TWO_LINES, original);
            let mut after = lower(TWO_LINES, enable(original));
            assert_eq!(before.msl.matches(body).count(), 2);
            assert_eq!(after.msl.matches(body).count(), 1);
            assert_eq!(after.msl.matches(call).count(), 2);
            assert_eq!(after.msl.matches(&definition).count(), 1);
            after.msl = after.msl.replace(&definition, "").replace(call, body);
            let count = after.optimizations.len();
            after.optimizations.retain(|o| o.pass != "shared_ellipse");
            assert_eq!(after.optimizations.len() + 1, count);
            assert_eq!(after, before);
        }
    }
}
