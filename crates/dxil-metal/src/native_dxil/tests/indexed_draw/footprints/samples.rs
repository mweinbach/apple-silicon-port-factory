use super::*;

#[test]
fn share_samples_only_with_both_checked_wrappers() {
    let rs = layout();
    let opts = CompileOptions::default();
    let lower = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    let signature = "static __attribute__((noinline)) float4 pf_short_apply(";
    let call = "  return pf_short_apply(t, smp, as_type<float>(uint(smp.meta)), pf_pos, fp, last);\n}\n";
    for base in [Passes::NONE, Passes::default()] {
        let control = Passes {
            share_gradients: true,
            short_gradient_lines: true,
            primary_mip: true,
            shared_sample_guards: true,
            linear_mip_pairs: true,
            shared_footprints: true,
            footprint_edges: true,
            shared_line_samples: false,
            ..base
        };
        let enable = |passes| Passes {
            shared_line_samples: true,
            ..passes
        };
        // Every sample planned, none planned or no valid candidate.
        for code in [TWO_LINES, PAIRED, CHAIN, LINES, packed_taps::PLANE, MS, VS] {
            assert_eq!(lower(code, control), lower(code, enable(control)));
        }
        for off in [
            Passes {
                footprint_edges: false,
                ..control
            },
            Passes {
                linear_mip_pairs: false,
                ..control
            },
            Passes {
                shared_sample_guards: false,
                ..control
            },
        ] {
            assert_eq!(lower(APART, off), lower(APART, enable(off)));
        }
        let before = lower(APART, control);
        let mut after = lower(APART, enable(control));
        assert_eq!(after.msl.matches(signature).count(), 1);
        assert_eq!(after.msl.matches(call).count(), 2);
        assert_eq!(after.msl.matches(" = pf_grad_plane(").count(), 2);
        assert_eq!(after.msl.matches(" = pf_planned(").count(), 2);
        let start = after.msl.find(signature).unwrap();
        let end = after.msl[start..].find("\n}\n").unwrap() + start + 3;
        let body = after.msl[start..end]
            .split_once(") {\n")
            .unwrap()
            .1
            .to_owned();
        assert!(body.contains("float lod = fp.lod + bias;"));
        assert!(!body.contains("smp.meta"));
        let body = body.replace(" + bias;", " + as_type<float>(uint(smp.meta));");
        assert_eq!(before.msl.matches(&body).count(), 2);
        assert!(body.contains("if (one) return a;"));
        assert!(body.contains("if (l == base) return a;"));
        assert_eq!(body.matches("t.tex.sample(").count(), 1);
        after.msl.replace_range(start..end, "");
        after.msl = after.msl.replace(call, &body);
        let count = after.optimizations.len();
        after
            .optimizations
            .retain(|o| o.pass != "shared_line_samples");
        assert_eq!(after.optimizations.len() + 1, count);
        assert_eq!(after, before);
    }
}
