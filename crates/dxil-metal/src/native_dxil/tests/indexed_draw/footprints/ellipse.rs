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
            bounded_ellipse: false,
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

#[test]
fn bound_the_shared_ellipse_only_after_derivative_normalization() {
    let rs = layout();
    let opts = CompileOptions::default();
    let lower = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    let plain = include_str!("../../../texture/ellipse.metal");
    let bounded = include_str!("../../../texture/ellipse_bounded.metal");
    let enable = |p| Passes {
        bounded_ellipse: true,
        ..p
    };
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
            bounded_ellipse: false,
            ..base
        };
        assert_eq!(lower(TWO_LINES, control), lower(TWO_LINES, enable(control)));
        let original = Passes {
            shared_ellipse: true,
            ..control
        };
        for code in [APART, LINES, packed_taps::PLANE, VS, MS] {
            assert_eq!(lower(code, original), lower(code, enable(original)));
        }
        // A valid cross-block plan also uses the same normalized helper.
        for (code, edges, compact) in [
            (TWO_LINES, false, false),
            (TWO_LINES, false, true),
            (APART, true, false),
            (CHAIN, true, true),
        ] {
            let passes = Passes {
                footprint_edges: edges,
                compact_footprints: compact,
                ..original
            };
            let before = lower(code, passes);
            let mut after = lower(code, enable(passes));
            assert_eq!(after.msl.matches(bounded).count(), 1);
            assert_eq!(after.msl.matches("auto eig = pf_eigen(x, y);").count(), 2);
            assert!(after.msl.contains("gap2 < 0x1p-103f"));
            after.msl = after.msl.replace(bounded, plain);
            let count = after.optimizations.len();
            after.optimizations.retain(|o| o.pass != "bounded_ellipse");
            assert_eq!(after.optimizations.len() + 1, count);
            assert_eq!(before, after);
        }
    }
}
