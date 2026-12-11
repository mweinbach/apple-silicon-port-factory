use super::*;

#[test]
fn hardware_mip_endpoints_keep_the_sampler_checks_and_null_guard() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(FILTERS, Some(&rs), &opts);
    let enable = |p| Passes {
        prepared_endpoints: true,
        ..p
    };
    let plain = passes();
    for off in [
        Passes {
            prepared_gradients: false,
            ..plain
        },
        Passes {
            guarded_endpoints: false,
            ..plain
        },
    ] {
        assert_eq!(
            translate_with_passes(&req, off).unwrap(),
            translate_with_passes(&req, enable(off)).unwrap()
        );
    }
    let before = translate_with_passes(&req, plain).unwrap();
    let mut after = translate_with_passes(&req, enable(plain)).unwrap();
    let separate = "namespace pf_filtered {";
    let (a, old) = before.msl.split_once(separate).unwrap();
    let (b, selected) = after.msl.split_once(separate).unwrap();
    assert_eq!(a, b);
    let check = b.split_once("static uint pf_check_filters(").unwrap().1;
    for keep in [
        "if (levels == 0u || levels > 16u) return 13u;",
        "pf_last_lod(word, last) != last",
        "if (bias > 0.0f) return 17u;",
        "if (!(as_type<float>(0x40000000u) + bias >= last)) return 18u;",
    ] {
        assert!(check.contains(keep), "{keep}");
    }
    let helper = selected
        .split_once("float4 pf_ready_shared_level(")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    assert!(helper.contains("if (is_null_texture(t.tex)) return float4(0);"));
    assert!(!helper.contains("get_num_mip_levels"));
    assert!(helper.contains("level(pf_level)"));
    let mut expected = old.replace(
        "  float m = pf_level == 0.0f ? 0.0f : float(t.tex.get_num_mip_levels() - 1u);\n  return t.tex.sample(smp.state, pf_pos, level(m), int2(0));",
        "  return t.tex.sample(smp.state, pf_pos, level(pf_level), int2(0));"
    );
    let calls = old
        .lines()
        .filter(|l| l.contains(" = pf_ready_shared_level("))
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 4);
    for (call, literal) in calls.into_iter().zip([0.0f32, 2.0, 4.0, 3.0]) {
        let word = format!("as_type<float>(0x{:08x}u)", literal.to_bits());
        assert!(call.ends_with(&format!(", {word});")));
        expected = expected.replace(
            call,
            &call.replace(&word, if literal == 0.0 { "0.0f" } else { "15.0f" }),
        );
    }
    assert_eq!(expected, selected);
    let n = after.optimizations.len();
    after
        .optimizations
        .retain(|v| v.pass != "prepared_endpoints");
    assert_eq!(after.optimizations.len() + 1, n);
    after.msl = before.msl.clone();
    assert_eq!(before, after);
}
