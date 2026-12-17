use super::*;

const QUANTIZED: &[u8] = include_bytes!("../fixtures/quantized.dxil");
const QUANTIZED_PRECISE: &[u8] = include_bytes!("../fixtures/quantized.precise.dxil");
const SATURATE: &[u8] = include_bytes!("../fixtures/bounded_saturates.dxil");
const SATURATE_PRECISE: &[u8] = include_bytes!("../fixtures/bounded_saturates.precise.dxil");
const SAMPLER_SHAPES: &[u8] = include_bytes!("../fixtures/sampler_shapes.dxil");
const FLOAT_THRESHOLDS: &[u8] = include_bytes!("../fixtures/float_thresholds.dxil");

#[test]
fn profile_parses_strict_default_and_compat_and_rejects_unknown() {
    assert_eq!(Profile::default(), Profile::Strict);
    assert_eq!(Profile::parse("").unwrap(), Profile::Strict);
    assert_eq!(Profile::parse("strict").unwrap(), Profile::Strict);
    assert_eq!(Profile::parse(" STRICT ").unwrap(), Profile::Strict);
    assert_eq!(Profile::parse("compat").unwrap(), Profile::Compat);
    assert_eq!(Profile::parse("Compat").unwrap(), Profile::Compat);
    assert!(Profile::parse("fast").is_err());
    assert!(!Passes::NONE.compat);
    assert!(!Passes::default().compat);
    assert!(!Passes::default().rtz_half_pack);
    assert!(Passes::compat(false).compat);
    assert!(!Passes::compat(false).rtz_half_pack);
    assert!(Passes::compat(true).rtz_half_pack);
}

#[test]
fn compat_enables_fast_math_and_honors_precise_and_nan_guards() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let protected = CompileOptions {
        compatibility_flags: crate::compat::DISABLE_NAN_INF_OPTIMIZATION,
        ..Default::default()
    };

    let strict = translate_with_profile(&CompileRequest::new(fused::DOTS, Some(&rs), &opts), Profile::Strict, false).unwrap();
    assert_eq!(strict, translate(&CompileRequest::new(fused::DOTS, Some(&rs), &opts)).unwrap());
    assert!(!strict.msl.contains("math_mode(fast)"));

    let fast = translate_with_profile(&CompileRequest::new(fused::DOTS, Some(&rs), &opts), Profile::Compat, false).unwrap();
    assert!(fast.msl.contains("#pragma METAL fp math_mode(fast)"));
    assert!(fast.msl.contains("#pragma clang fp contract(fast)"));
    assert!(fast.msl.contains("dot(float"));
    // Fast-math pragma must follow strict fallback helpers so per-op precise scopes keep safe helpers.
    let pragma = fast.msl.find("#pragma METAL fp math_mode(fast)").unwrap();
    let helper = fast.msl.find("inline uint pf_ftou(").unwrap();
    assert!(pragma > helper);
    // Persisted descriptor/access metadata stays identical between strict and compat.
    assert_eq!(fast.access, strict.access);

    // DISABLE_NAN_INF_OPTIMIZATION disables module-wide fast-math.
    for (label, code) in [("dots_protected", fused::DOTS), ("sat_protected", SATURATE)] {
        let out = translate_with_profile(
            &CompileRequest::new(code, Some(&rs), &protected),
            Profile::Compat,
            true,
        )
        .unwrap();
        assert!(!out.msl.contains("math_mode(fast)"), "{label}");
        assert!(!out.msl.contains("dot(float"), "{label}");
    }

    // DXC `-Gis` attaches `!dx.precise` metadata (and/or DisableMathRefactoring);
    // every tagged instruction emits a safe-math scope and avoids fast `dot()`.
    let dots_p_ir = imported(fused::DOTS_PRECISE);
    assert!(dots_p_ir.disable_math_refactoring || !dots_p_ir.precise.is_empty());
    let dots_p = translate_with_profile(
        &CompileRequest::new(fused::DOTS_PRECISE, Some(&rs), &opts),
        Profile::Compat,
        true,
    )
    .unwrap();
    assert!(!dots_p.msl.contains("dot(float"));
    assert!(dots_p.msl.contains("#pragma METAL fp math_mode(safe)"));

    let sat_p_ir = imported(SATURATE_PRECISE);
    assert!(sat_p_ir.disable_math_refactoring || !sat_p_ir.precise.is_empty());
    let sat_p = translate_with_profile(
        &CompileRequest::new(SATURATE_PRECISE, Some(&rs), &opts),
        Profile::Compat,
        true,
    )
    .unwrap();
    assert!(
        !sat_p.msl.contains("math_mode(fast)") || sat_p.msl.contains("math_mode(safe)")
    );

    let sat_fast = translate_with_profile(&CompileRequest::new(SATURATE, Some(&rs), &opts), Profile::Compat, false).unwrap();
    assert!(sat_fast.msl.contains("saturate("));
    assert!(!sat_fast.msl.contains("metal::precise::saturate("));

    // Per-instruction `!dx.precise` on float_thresholds keeps safe-math scopes.
    let rs_uav = root(vec![storage::uav(0)]);
    let thresh_ir = imported(FLOAT_THRESHOLDS);
    assert!(thresh_ir.disable_math_refactoring || !thresh_ir.precise.is_empty());
    let thresh = translate_with_profile(&CompileRequest::new(FLOAT_THRESHOLDS, Some(&rs_uav), &opts), Profile::Compat, true).unwrap();
    assert!(
        !thresh.msl.contains("math_mode(fast)") || thresh.msl.contains("math_mode(safe)")
    );
    // `DisableMathRefactoring` / `DisableOptimizations` disables module-wide fast-math.
    let mut strict_flag_ir = imported(fused::DOTS);
    strict_flag_ir.disable_math_refactoring = true;
    let mut strict_flag_plan = verify::prepare(&mut strict_flag_ir, Some(&rs)).unwrap();
    strict_flag_plan.compat = true;
    strict_flag_plan.fast_math = !strict_flag_ir.disable_math_refactoring;
    let strict_flag_msl = emit::source(&strict_flag_ir, &strict_flag_plan, "main").unwrap();
    assert!(!strict_flag_msl.contains("math_mode(fast)"));
}

#[test]
fn compat_math_expressions_emit_fast_intrinsics_only_when_fast() {
    let x = ["x".to_string()];
    let xy = ["x".to_string(), "y".to_string()];
    for (op, name) in [(12, "fast::cos"), (13, "fast::sin"), (21, "fast::exp2"), (23, "fast::log2"), (24, "fast::sqrt"), (25, "fast::rsqrt")] {
        let fast = super::super::math::expression(op, &x, true).unwrap();
        let strict = super::super::math::expression(op, &x, false).unwrap();
        assert!(fast.contains(name), "op {op}: {fast}");
        assert!(strict.contains("precise::"), "op {op}: {strict}");
    }
    assert_eq!(super::super::math::expression(7, &x, true).unwrap(), "saturate(x)");
    assert_eq!(super::super::math::expression(35, &xy, true).unwrap(), "fmax(x, y)");
    assert_eq!(super::super::math::expression(36, &xy, true).unwrap(), "fmin(x, y)");
    assert_eq!(
        super::super::math::expression(131, &x, true).unwrap(),
        "float(as_type<half>(ushort(x)))"
    );
}

#[test]
fn compat_uses_rtz_half_pack_only_when_enabled_and_fast() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(QUANTIZED, Some(&rs), &opts);
    let no_rtz = translate_with_profile(&req, Profile::Compat, false).unwrap();
    let rtz = translate_with_profile(&req, Profile::Compat, true).unwrap();
    assert!(!no_rtz.msl.contains("ushort(half("));
    assert!(rtz.msl.contains("uint(as_type<ushort>(half("));
    assert!(!rtz.msl.contains(" = pf_pack_half("));

    let protected = CompileOptions {
        compatibility_flags: crate::compat::DISABLE_NAN_INF_OPTIMIZATION,
        ..Default::default()
    };
    let protected_out = translate_with_profile(
        &CompileRequest::new(QUANTIZED, Some(&rs), &protected),
        Profile::Compat,
        true,
    )
    .unwrap();
    assert!(!protected_out.msl.contains("ushort(half("));
    assert!(protected_out.msl.contains(" = pf_pack_half("));

    let precise = translate_with_profile(
        &CompileRequest::new(QUANTIZED_PRECISE, Some(&rs), &opts),
        Profile::Compat,
        true,
    )
    .unwrap();
    assert!(
        !precise.msl.contains("math_mode(fast)") || precise.msl.contains("math_mode(safe)")
    );
}

#[test]
fn compat_uses_hardware_sampling_and_direct_gather() {
    let rs = root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 8, 0)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]),
    ]);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(SAMPLER_SHAPES, Some(&rs), &opts);
    let strict = translate(&req).unwrap();
    let compat = translate_with_profile(&req, Profile::Compat, false).unwrap();
    assert!(strict.msl.contains("pf_packed_filter") || strict.msl.contains("pf_filter_lod"));
    assert!(!compat.msl.contains("pf_packed_filter"));
    assert!(!compat.msl.contains("pf_filter_lod"));
    assert!(compat.msl.contains(".sample(") || compat.msl.contains(".sample_compare("));
    assert_eq!(compat.access, strict.access);

    // Dynamic / out-of-range offsets retain the pf_gather_coord helper.
    let g_rs = gather::signature();
    let dyn_compat = translate_with_profile(
        &CompileRequest::new(gather::COLOR, Some(&g_rs), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(dyn_compat.msl.contains("pf_gather_coord"));

    // Constant offsets within [-8, 7] emit direct hardware gather with explicit int2 offset.
    let g_switch = include_bytes!("../fixtures/gather_switch.dxil");
    let g_strict = translate(&CompileRequest::new(g_switch, Some(&g_rs), &opts)).unwrap();
    let g_compat = translate_with_profile(
        &CompileRequest::new(g_switch, Some(&g_rs), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(g_strict.msl.contains("pf_gather_coord"));
    assert!(!g_compat.msl.contains("pf_gather_coord"));
    assert!(g_compat.msl.contains(".gather("));
    assert!(g_compat.msl.contains("int2(0, 0)"));
    assert!(g_compat.msl.contains("int2(-1, 1)"));
}

#[test]
fn native_cache_target_and_namespace_separate_compat_from_strict() {
    let strict_t = crate::native::target_for_profile(Profile::Strict).unwrap();
    let compat_t = crate::native::target_for_profile(Profile::Compat).unwrap();
    assert!(!strict_t.msl.rtz_fp_conversion);
    assert_eq!(compat_t.msl.rtz_fp_conversion, strict_t.min_os.0 >= 27);
    let k_strict = crate::native::recorded_native_namespace("b", 42);
    let k_compat = crate::native::recorded_native_namespace_for("b", 42, Profile::Compat);
    assert_ne!(k_strict, k_compat);
    assert_eq!(
        k_strict,
        crate::native::recorded_native_namespace_for("b", 42, Profile::Strict)
    );
}
