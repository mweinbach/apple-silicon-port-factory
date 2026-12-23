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
    assert_eq!(Profile::parse("auto").unwrap(), Profile::Compat);
    assert_eq!(Profile::parse("debug-faults").unwrap(), Profile::DebugFaults);
    assert_eq!(Profile::parse("debug_faults").unwrap(), Profile::DebugFaults);
    assert!(Profile::parse("fast").is_err());
    assert!(!Profile::Strict.is_compat());
    assert!(Profile::Compat.is_compat());
    assert!(Profile::DebugFaults.is_compat());
    assert_eq!(Profile::DebugFaults.as_str(), "debug-faults");
    assert!(!Passes::NONE.compat);
    assert!(!Passes::default().compat);
    assert!(!Passes::default().rtz_half_pack);
    assert!(!Passes::default().function_constants);
    assert!(!Passes::default().no_fragment_faults);
    assert!(Passes::compat(false).compat);
    assert!(!Passes::compat(false).rtz_half_pack);
    assert!(Passes::compat(false).function_constants);
    assert!(Passes::compat(false).no_fragment_faults);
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
    let debug_t = crate::native::target_for_profile(Profile::DebugFaults).unwrap();
    assert!(!strict_t.msl.rtz_fp_conversion);
    assert_eq!(compat_t.msl.rtz_fp_conversion, strict_t.min_os.0 >= 27);
    assert_eq!(debug_t.msl.rtz_fp_conversion, compat_t.msl.rtz_fp_conversion);
    let k_strict = crate::native::recorded_native_namespace("b", 42);
    let k_compat = crate::native::recorded_native_namespace_for("b", 42, Profile::Compat);
    let k_debug = crate::native::recorded_native_namespace_for("b", 42, Profile::DebugFaults);
    assert_ne!(k_strict, k_compat);
    assert_ne!(k_strict, k_debug);
    assert_ne!(k_compat, k_debug);
    assert_eq!(
        k_strict,
        crate::native::recorded_native_namespace_for("b", 42, Profile::Strict)
    );
}

fn indexed_draw_layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 4,
        },
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
        Param::DescriptorTable(vec![DescriptorRange {
            register_space: 2,
            ..range(Class::Srv, 0, 65, 2)
        }]),
        Param::DescriptorTable(vec![DescriptorRange {
            register_space: 1,
            ..range(Class::Srv, 0, 65, 1)
        }]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
}

#[test]
fn spec_flags_constant_gates_checks_and_preserves_root_unwrapping() {
    let opts = CompileOptions::default();

    // Helper contract for provenance / pipeline validators.
    let mut r = ShaderReflection {
        stage: ShaderStage::Compute,
        function_name: "main".into(),
        resources: vec![],
        needs_function_constants: false,
        function_constants: vec![],
        info: StageInfo::None,
        json: String::new(),
    };
    assert!(allows_native_function_constants(&r));
    r.needs_function_constants = true;
    assert!(!allows_native_function_constants(&r));
    r.function_constants.push(crate::FunctionConstant {
        name: PF_SPEC_FLAGS_FC_NAME.into(),
        ty: PF_SPEC_FLAGS_MTL_TYPE,
    });
    assert!(allows_native_function_constants(&r));
    r.function_constants.push(crate::FunctionConstant {
        name: PF_SPEC_NON_NULL_FC_NAME.into(),
        ty: PF_SPEC_MASK_MTL_TYPE,
    });
    r.function_constants.push(crate::FunctionConstant {
        name: PF_SPEC_NULL_FC_NAME.into(),
        ty: PF_SPEC_MASK_MTL_TYPE,
    });
    assert!(allows_native_function_constants(&r));
    // Duplicate constant names and mismatched types are rejected.
    r.function_constants[2].name = PF_SPEC_NON_NULL_FC_NAME.into();
    assert!(!allows_native_function_constants(&r));
    r.function_constants.truncate(1);
    r.function_constants[0].ty = 29;
    assert!(!allows_native_function_constants(&r));
    r.function_constants[0].ty = PF_SPEC_FLAGS_MTL_TYPE;
    r.function_constants[0].name = "other".into();
    assert!(!allows_native_function_constants(&r));

    // A singleton UAV buffer shader declares `pf_spec_flags` in compat for `PF_SPEC_UAV_NON_NULL`
    // (and stays free of function constants in strict mode).
    let rs_uav = root(vec![storage::uav(0)]);
    let uav_strict = translate(&CompileRequest::new(FLOAT_THRESHOLDS, Some(&rs_uav), &opts)).unwrap();
    assert!(!uav_strict.reflection.needs_function_constants);
    assert!(!uav_strict.msl.contains(PF_SPEC_FLAGS_FC_NAME));
    let uav_only = translate_with_profile(
        &CompileRequest::new(FLOAT_THRESHOLDS, Some(&rs_uav), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(uav_only.reflection.needs_function_constants);
    assert!(allows_native_function_constants(&uav_only.reflection));
    assert!(uav_only.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_UAV_NON_NULL}u) != 0u"
    )));

    // Mip-projected shader gates `pf_project` while still unwrapping `pf_mips->original`.
    let mip_rs = root(vec![
        Param::Descriptor(
            RootDescriptorKind::Cbv,
            RootDescriptor {
                shader_register: 1,
                register_space: 0,
                flags: 2,
            },
        ),
        Param::DescriptorTable(vec![range(Class::Srv, 2, 1, 1), range(Class::Uav, 1, 1, 3)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 3, 1, 0)]),
    ]);
    let mip_dxil = include_bytes!("../fixtures/mip_fixed.dxil");
    let mip_strict = translate(&CompileRequest::new(mip_dxil, Some(&mip_rs), &opts)).unwrap();
    assert!(!mip_strict.reflection.needs_function_constants);
    let mip_compat = translate_with_profile(
        &CompileRequest::new(mip_dxil, Some(&mip_rs), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(mip_compat.reflection.needs_function_constants);
    assert!(allows_native_function_constants(&mip_compat.reflection));
    assert!(mip_compat
        .msl
        .contains("constant uint pf_spec_flags [[function_constant(0)]];"));
    assert!(mip_compat.msl.contains("root = pf_mips->original;"));
    assert!(mip_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_NO_MIP_PROJECT}u) == 0u"
    )));
    assert!(mip_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_ALL_NON_NULL}u) != 0u"
    )));
    assert!(mip_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_ZERO_BIAS}u) != 0u"
    )));
    assert!(mip_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_ZERO_MIN_LOD}u) != 0u"
    )));

    // Dynamic CBV mip projection uses O(1) float->uint round-trip in compat instead of a scan loop.
    let mip_dyn = include_bytes!("../fixtures/mip.dxil");
    let mip_dyn_strict = translate(&CompileRequest::new(mip_dyn, Some(&mip_rs), &opts)).unwrap();
    let mip_dyn_compat = translate_with_profile(
        &CompileRequest::new(mip_dyn, Some(&mip_rs), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(mip_dyn_strict.msl.contains("while (pf_level <"));
    assert!(!mip_dyn_compat.msl.contains("while (pf_level <"));
    assert!(mip_dyn_compat.msl.contains("as_type<uint>(float(pf_cand)) == canonical"));

    // Strict mode with opt-in `function_constants` gates packed filter & sampler limits too.
    let mip_strict_fc = translate_with_passes(
        &CompileRequest::new(mip_dxil, Some(&mip_rs), &opts),
        Passes {
            function_constants: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert!(mip_strict_fc.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_NO_PACKED_FILTER}u)"
    )));
    assert!(mip_strict_fc.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_ORDINARY_SAMPLER}u)"
    )));

    // Inactive-SRV shader gates `pf_exclude0` while still unwrapping `pf_args->original`.
    let inactive_rs = root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 5, 2, 1), range(Class::Uav, 0, 1, 4)]),
        Param::DescriptorTable(vec![range(Class::Cbv, 2, 1, 3)]),
    ]);
    let inactive_dxil = include_bytes!("../fixtures/inactive.dxil");
    let inactive_compat = translate_with_profile(
        &CompileRequest::new(inactive_dxil, Some(&inactive_rs), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(inactive_compat.msl.contains("root = pf_args->original;"));
    let group0_mask = PF_SPEC_NO_INACTIVE | PF_SPEC_NO_INACTIVE_0;
    assert!(inactive_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {group0_mask}u) == 0u"
    )));
    assert!(inactive_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_ALL_NON_NULL}u) != 0u && !pf_exclude0"
    )));
    assert!(inactive_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_CBV_IN_BOUNDS}u) != 0u"
    )));
}

#[test]
fn compat_fences_records_luts_min_float_and_debug_faults() {
    let opts = CompileOptions::default();

    // Shared (groupshared) atomics keep seq_cst fences in strict, drop them in compat.
    let uav0 = root(vec![storage::uav(0)]);
    let shared_strict = translate(&CompileRequest::new(atomics::SHARED, Some(&uav0), &opts)).unwrap();
    let shared_compat =
        translate_with_profile(&CompileRequest::new(atomics::SHARED, Some(&uav0), &opts), Profile::Compat, false)
            .unwrap();
    assert!(shared_strict.msl.contains("atomic_thread_fence("));
    assert!(!shared_compat.msl.contains("atomic_thread_fence("));

    // Terminal UAV texture writes drop fences when no later UAV read/barrier follows,
    // while keeping the fence before a subsequent read.
    let tile_rs = texel_root();
    let tile_strict = translate(&CompileRequest::new(TERMINAL_TILE, Some(&tile_rs), &opts)).unwrap();
    let tile_compat = translate_with_profile(
        &CompileRequest::new(TERMINAL_TILE, Some(&tile_rs), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(tile_strict.msl.matches(".fence()").count() >= 4);
    assert_eq!(tile_compat.msl.matches(".fence()").count(), 1);

    // Structured record reads use PF_SPEC_WHOLE_RECORDS zero fallback, non-null bits, and vector loads.
    let rec_rs = guard_root();
    let rec_compat = translate_with_profile(
        &CompileRequest::new(structured_words::RECORD, Some(&rec_rs), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(rec_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_WHOLE_RECORDS}u) != 0u"
    )));
    assert!(rec_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_SRV_NON_NULL}u) != 0u"
    )));
    assert!(rec_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_UAV_NON_NULL}u) != 0u"
    )));

    // Legacy min16float stays native `half` under compat fast-math (while keeping uint storage),
    // and immutable LUT reads are unchecked `pf_mem...[idx]` (matching MSC).
    let mf_strict = translate(&CompileRequest::new(precision::MINIMUM, Some(&uav0), &opts)).unwrap();
    let mf_compat = translate_with_profile(
        &CompileRequest::new(precision::MINIMUM, Some(&uav0), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(!mf_strict.msl.contains("  half v"));
    assert!(mf_compat.msl.contains("  half v"));
    assert!(mf_compat.msl.contains("half(as_type<float>("));
    assert!(mf_compat.msl.contains("as_type<uint>(float("));
    assert!(!mf_compat.msl.contains("select(0u, pf_mem"));
    assert!(mf_compat.msl.contains("pf_mem"));

    // DebugFaults keeps fragment fault reporting while retaining compat fast-math & spec constants.
    let draw_rs = indexed_draw_layout();
    let coords = include_bytes!("../fixtures/indexed_draw.coordinates.dxil");
    let dbg = translate_with_profile(
        &CompileRequest::new(coords, Some(&draw_rs), &opts),
        Profile::DebugFaults,
        false,
    )
    .unwrap();
    assert!(dbg.msl.contains("pf_indexed_fault"));
    assert!(!dbg.msl.contains("[[early_fragment_tests]]"));
    let dbg_uav = translate_with_profile(
        &CompileRequest::new(structured_words::RECORD, Some(&rec_rs), &opts),
        Profile::DebugFaults,
        false,
    )
    .unwrap();
    assert_ne!(dbg_uav.msl, rec_compat.msl);
    assert!(rec_compat.msl.contains("PF_SPEC_FLAGS_BAKED") || rec_compat.msl.contains("#define pf_spec_flags"));
    assert!(dbg_uav.msl.contains("constant uint pf_spec_flags [[function_constant(0)]];"));
    assert!(!dbg_uav.msl.contains("PF_SPEC_FLAGS_BAKED"));

    assert_eq!(pf_spec_structured_align(4), 4);
    assert_eq!(pf_spec_structured_align(8), 8);
    assert_eq!(pf_spec_structured_align(12), 4);
    assert_eq!(pf_spec_structured_align(16), 16);
    assert_eq!(pf_spec_structured_align(24), 8);
    assert_eq!(pf_spec_structured_align(32), 16);
    assert_eq!(pf_spec_no_inactive_bit(0), Some(PF_SPEC_NO_INACTIVE_0));
    assert_eq!(pf_spec_no_inactive_bit(3), Some(PF_SPEC_NO_INACTIVE_3));
    assert_eq!(pf_spec_no_inactive_bit(4), None);
    assert_eq!(pf_spec_excluded_bit(0), Some(PF_SPEC_EXCLUDED_0));
    assert_eq!(pf_spec_excluded_bit(3), Some(PF_SPEC_EXCLUDED_3));
    assert_eq!(pf_spec_excluded_bit(4), None);
    assert_ne!(PF_SPEC_MIP_PROJECTED, 0);
    assert_ne!(PF_SPEC_NATIVE_TYPED_BUFFERS, 0);
    assert_ne!(PF_SPEC_DIRECT_ROOT, 0);
    assert!(rec_compat.msl.contains(&format!(
        "({PF_SPEC_FLAGS_FC_NAME} & {PF_SPEC_UNCHECKED_BUFFERS}u) != 0u"
    )));
    assert!(rec_compat.msl.contains(PF_SPEC_NON_NULL_FC_NAME));
    assert!(rec_compat.msl.contains(PF_SPEC_NULL_FC_NAME));
    assert!(!crate::native::target_for_profile(Profile::Strict).unwrap().msl.fast_math);
    assert!(crate::native::target_for_profile(Profile::Compat).unwrap().msl.fast_math);
}

#[test]
fn compat_fragment_drops_fault_atomics_and_enables_early_z_when_safe() {
    let rs = indexed_draw_layout();
    let opts = CompileOptions::default();

    // Indexed-texture fragment shader without discard -> early-Z enabled, no faults/atomics/votes.
    for (name, bytes) in [
        ("coordinates", include_bytes!("../fixtures/indexed_draw.coordinates.dxil").as_slice()),
        ("levels", include_bytes!("../fixtures/indexed_draw.levels.dxil").as_slice()),
        ("gradients", include_bytes!("../fixtures/indexed_draw.gradients.dxil").as_slice()),
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let strict = translate(&req).unwrap();
        assert!(strict.msl.contains("pf_indexed_fault"), "{name} strict");
        assert!(!strict.msl.contains("[[early_fragment_tests]]"), "{name} strict");

        let compat = translate_with_profile(&req, Profile::Compat, false).unwrap();
        assert!(compat.msl.contains("[[early_fragment_tests]]"), "{name} compat");
        assert!(!compat.msl.contains("pf_indexed_fault"), "{name} compat");
        assert!(!compat.msl.contains("PFIndexedDispatch"), "{name} compat");
        assert!(!compat.msl.contains("atomic_fetch_"), "{name} compat");
        assert!(!compat.msl.contains("quad_any("), "{name} compat");
        assert!(!compat.msl.contains("quad_ballot("), "{name} compat");
        assert!(!compat.msl.contains("discard_fragment()"), "{name} compat");
        assert!(!compat.reflection.needs_function_constants, "{name} compat");
        assert!(compat.fragment_gradients.is_empty(), "{name} compat");
    }

    // Fragment shader with `discard` keeps no `[[early_fragment_tests]]`, still drops fault atomics.
    let ps = include_bytes!("../fixtures/indexed_draw.ps.dxil");
    let ps_compat = translate_with_profile(
        &CompileRequest::new(ps, Some(&rs), &opts),
        Profile::Compat,
        false,
    )
    .unwrap();
    assert!(!ps_compat.msl.contains("[[early_fragment_tests]]"));
    assert!(!ps_compat.msl.contains("pf_indexed_fault"));
    assert!(!ps_compat.msl.contains("atomic_fetch_"));
    assert!(!ps_compat.msl.contains("quad_any("));
    assert!(!ps_compat.msl.contains("quad_ballot("));
    assert!(!ps_compat.msl.contains("PFIndexedDispatch"));
    assert!(!ps_compat.reflection.needs_function_constants);
    assert!(ps_compat.msl.contains("constant ulong2* pf_root_raw [[buffer(2)]]"));
    assert!(ps_compat.msl.contains("constant uint* root = reinterpret_cast<constant uint*>(pf_root_raw);"));
    assert_eq!(ps_compat.reflection.json, "{\"compat\":true}");
    assert!(is_compat_reflection_json(&ps_compat.reflection.json));
    assert!(allows_native_reflection_json(ShaderStage::Fragment, &ps_compat.reflection.json));
    let ps_strict = translate(&CompileRequest::new(ps, Some(&rs), &opts)).unwrap();
    assert!(ps_strict.msl.contains("constant uint* root [[buffer(2)]]"));
    assert_eq!(ps_strict.reflection.json, "");
    let ps_dbg = translate_with_profile(
        &CompileRequest::new(ps, Some(&rs), &opts),
        Profile::DebugFaults,
        false,
    )
    .unwrap();
    assert_eq!(ps_dbg.reflection.json, "");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode macOS Metal 4 toolchain"]
fn compile_compat_fixtures_with_metal_toolchain() {
    use crate::spirv_metal::MetalToolchain;
    let target = crate::native::target_for_profile(Profile::Compat).unwrap();
    let tools = MetalToolchain::discover(target).unwrap();
    let opts = CompileOptions::default();
    let draw_rs = indexed_draw_layout();
    let uav0 = root(vec![storage::uav(0)]);
    let tile_rs = texel_root();
    let rec_rs = guard_root();
    let inactive_rs = root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 5, 2, 1), range(Class::Uav, 0, 1, 4)]),
        Param::DescriptorTable(vec![range(Class::Cbv, 2, 1, 3)]),
    ]);
    for (name, bytes, rs) in [
        ("coordinates", include_bytes!("../fixtures/indexed_draw.coordinates.dxil").as_slice(), &draw_rs),
        ("levels", include_bytes!("../fixtures/indexed_draw.levels.dxil").as_slice(), &draw_rs),
        ("gradients", include_bytes!("../fixtures/indexed_draw.gradients.dxil").as_slice(), &draw_rs),
        ("ps", include_bytes!("../fixtures/indexed_draw.ps.dxil").as_slice(), &draw_rs),
        ("gather_switch", include_bytes!("../fixtures/gather_switch.dxil").as_slice(), &gather::signature()),
        ("gather_color", gather::COLOR, &gather::signature()),
        ("min_float", precision::MINIMUM, &uav0),
        ("shared_atomic", atomics::SHARED, &uav0),
        ("terminal_tile", TERMINAL_TILE, &tile_rs),
        ("read_record", structured_words::RECORD, &rec_rs),
        ("inactive", include_bytes!("../fixtures/inactive.dxil").as_slice(), &inactive_rs),
        ("mip_dyn", include_bytes!("../fixtures/mip.dxil").as_slice(), &root(vec![
            Param::Descriptor(RootDescriptorKind::Cbv, RootDescriptor { shader_register: 1, register_space: 0, flags: 2 }),
            Param::DescriptorTable(vec![range(Class::Srv, 2, 1, 1), range(Class::Uav, 1, 1, 3)]),
            Param::DescriptorTable(vec![range(Class::Sampler, 3, 1, 0)]),
        ])),
    ] {
        let out = translate_with_profile(
            &CompileRequest::new(bytes, Some(rs), &opts),
            Profile::Compat,
            target.msl.rtz_fp_conversion,
        )
        .unwrap();
        let lib = tools
            .compile(&out.msl)
            .unwrap_or_else(|e| panic!("{name} failed to compile: {e}"));
        assert!(lib.starts_with(b"MTLB"), "{name}");
    }
    let shapes_rs = root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 8, 0)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]),
    ]);
    let shapes = translate_with_profile(
        &CompileRequest::new(SAMPLER_SHAPES, Some(&shapes_rs), &opts),
        Profile::Compat,
        target.msl.rtz_fp_conversion,
    )
    .unwrap();
    let lib = tools.compile(&shapes.msl).unwrap();
    assert!(lib.starts_with(b"MTLB"));
}

#[test]
fn tg_coalesce_contract_round_trips_and_checks_cfg() {
    assert_eq!(PF_SPEC_COALESCE_TG, 1 << 23);
    for (mode, json, orig, max_t) in [
        (TgCoalesce::None, "", 64, 0),
        (TgCoalesce::Any(1024), "{\"tg_coalesce\":\"any1024\"}", 64, 1024),
        (TgCoalesce::Any(256), "{\"tg_coalesce\":\"any256\"}", 64, 256),
        (TgCoalesce::Outer(512), "{\"tg_coalesce\":\"outer512\"}", 64, 512),
        (TgCoalesce::SimdPacked(4), "{\"tg_coalesce\":\"simd4\"}", 32, 128),
        (TgCoalesce::GroupPacked(8), "{\"tg_coalesce\":\"group8\"}", 64, 512),
        (TgCoalesce::GroupPacked(16), "{\"tg_coalesce\":\"group16\"}", 64, 1024),
    ] {
        assert_eq!(mode.to_reflection_json(), json);
        assert_eq!(TgCoalesce::from_reflection_json(json), mode);
        assert_eq!(mode.max_threads(orig), max_t);
    }
    for bad in [
        "{\"tg_coalesce\":\"any\"}",
        "{\"tg_coalesce\":\"any300\"}",
        "{\"tg_coalesce\":\"simd3\"}",
        "{\"tg_coalesce\":\"simd32\"}",
        "{\"tg_coalesce\":\"group1\"}",
        "{\"tg_coalesce\":\"group17\"}",
        "{}",
    ] {
        assert_eq!(TgCoalesce::from_reflection_json(bad), TgCoalesce::None, "{bad}");
    }

    let uav0 = root(vec![Param::Descriptor(
        RootDescriptorKind::Uav,
        RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
    )]);
    let opts = CompileOptions::default();
    let ft_req = CompileRequest::new(FLOAT_THRESHOLDS, Some(&uav0), &opts);
    let ft_strict = translate(&ft_req).unwrap();
    assert_eq!(ft_strict.reflection.json, "");
    assert!(!is_compat_reflection_json(&ft_strict.reflection.json));
    assert!(ft_strict.msl.contains("constant uint* root [[buffer(2)]]"));
    let ft_compat = translate_with_profile(&ft_req, Profile::Compat, false).unwrap();
    assert_eq!(TgCoalesce::from_reflection_json(&ft_compat.reflection.json), TgCoalesce::Any(1024));
    assert!(is_compat_reflection_json(&ft_compat.reflection.json));
    assert!(allows_native_reflection_json(ShaderStage::Compute, &ft_compat.reflection.json));
    assert!(!allows_native_reflection_json(ShaderStage::Fragment, &ft_compat.reflection.json));
    assert!(ft_compat.msl.contains("constant ulong2* pf_root_raw [[buffer(2)]]"));
    assert!(ft_compat.msl.contains("constant uint* root = reinterpret_cast<constant uint*>(pf_root_raw);"));
    let ft_dbg = translate_with_profile(&ft_req, Profile::DebugFaults, false).unwrap();
    assert!(!is_compat_reflection_json(&ft_dbg.reflection.json));
    assert_eq!(TgCoalesce::from_reflection_json(&ft_dbg.reflection.json), TgCoalesce::Any(1024));
    assert!(allows_native_reflection_json(ShaderStage::Compute, "{\"compat\":true}"));
    assert!(allows_native_reflection_json(ShaderStage::Vertex, "{\"compat\":true}"));
    assert!(allows_native_reflection_json(ShaderStage::Mesh, "{\"compat\":true}"));
    assert!(!allows_native_reflection_json(ShaderStage::Fragment, "{\"tg_coalesce\":\"any1024\"}"));
    assert!(!allows_native_reflection_json(ShaderStage::Compute, "{\"compat\":true,\"tg_coalesce\":\"any300\"}"));
    assert!(!allows_native_reflection_json(ShaderStage::Compute, "{\"compat\":false}"));
    assert!(!allows_native_reflection_json(ShaderStage::Compute, "{}"));
    // Pure SV_DispatchThreadID kernel needs no remap prologue.
    assert!(!ft_compat.msl.contains("group = uint3(tid.x"));

    // Shaders with device/UAV barriers or loop barriers must not pack groups.
    for bytes in [
        include_bytes!("../fixtures/reduce.dxil").as_slice(),
        include_bytes!("../fixtures/barrier68.dxil").as_slice(),
    ] {
        let out = translate_with_profile(&CompileRequest::new(bytes, Some(&uav0), &opts), Profile::Compat, false).unwrap();
        assert_eq!(TgCoalesce::from_reflection_json(&out.reflection.json), TgCoalesce::None);
    }

    // Cut-vertex check separating block 0 from every Exit::Return.
    let blk = |exit| ir::Block { code: Vec::new(), exit };
    // 0 -> {1, 2} -> 3 (return): 0 and 3 separate entry from return; 1 and 2 do not.
    let diamond = vec![
        blk(ir::Exit::Branch { cond: 0, yes: 1, no: 2 }),
        blk(ir::Exit::Jump(3)),
        blk(ir::Exit::Jump(3)),
        blk(ir::Exit::Return),
    ];
    assert!(separates_entry_from_returns(&diamond, 0));
    assert!(!separates_entry_from_returns(&diamond, 1));
    assert!(!separates_entry_from_returns(&diamond, 2));
    assert!(separates_entry_from_returns(&diamond, 3));
    // 0 -> {1 (return), 2 -> 3 (return)}: 2 does not separate 0 from block 1.
    let early = vec![
        blk(ir::Exit::Branch { cond: 0, yes: 1, no: 2 }),
        blk(ir::Exit::Return),
        blk(ir::Exit::Jump(3)),
        blk(ir::Exit::Return),
    ];
    assert!(!separates_entry_from_returns(&early, 2));
    assert!(!separates_entry_from_returns(&early, 3));
}

#[test]
fn compat_scalar_local_select_promotes_const_written_small_alloca() {
    use crate::native_dxil::{ir::*, memory};

    let make_ir = |words: u32, dyn_store: bool| {
        let ptr_ty = Ty::Pointer { space: memory::PRIVATE, scalar: Some(Scalar::U32) };
        let values = vec![
            Value { ty: UINT, data: Data::Result },         // 0: dynamic index
            Value { ty: UINT, data: Data::Bits(0x11) },     // 1: const val 0
            Value { ty: UINT, data: Data::Bits(0x22) },     // 2: const val 1
            Value { ty: ptr_ty, data: Data::Result },       // 3: alloca
            Value { ty: ptr_ty, data: Data::Result },       // 4: off 0
            Value { ty: ptr_ty, data: Data::Result },       // 5: off 4
            Value { ty: ptr_ty, data: Data::Result },       // 6: dyn off
            Value { ty: UINT, data: Data::Result },         // 7: load result
        ];
        let loc = |n| Location { block: 0, instruction: n };
        let mut code = vec![
            Inst { loc: loc(0), op: Op::Memory(memory::Access::Alloca { words }), args: vec![], result: Some(3) },
            Inst { loc: loc(1), op: Op::Memory(memory::Access::Offset { bytes: 0, strides: vec![] }), args: vec![3], result: Some(4) },
            Inst { loc: loc(2), op: Op::Memory(memory::Access::Offset { bytes: 4, strides: vec![] }), args: vec![3], result: Some(5) },
            Inst { loc: loc(3), op: Op::Memory(memory::Access::Store), args: vec![4, 1], result: None },
            Inst { loc: loc(4), op: Op::Memory(memory::Access::Offset { bytes: 0, strides: vec![4] }), args: vec![3, 0], result: Some(6) },
        ];
        if dyn_store {
            code.push(Inst { loc: loc(5), op: Op::Memory(memory::Access::Store), args: vec![6, 2], result: None });
        } else {
            code.push(Inst { loc: loc(5), op: Op::Memory(memory::Access::Store), args: vec![5, 2], result: None });
        }
        code.push(Inst { loc: loc(6), op: Op::Memory(memory::Access::Load), args: vec![6], result: Some(7) });
        Shader {
            entry: "main".into(),
            values,
            blocks: vec![Block { code, exit: Exit::Return }],
            ..Shader::default()
        }
    };

    let ir3 = make_ir(3, false);
    let mut l3 = memory::layout(&ir3).unwrap();
    let mut changes = Vec::new();
    l3.plan_scalar_locals(&ir3, &mut changes);
    assert_eq!(l3.scalar_locals.get(&3), Some(&3));
    assert!(changes.iter().any(|c| c.pass == "scalar_local_select"));
    let mut decls = String::new();
    memory::declarations_in(&mut decls, &ir3, &l3, None);
    assert!(decls.contains("uint pf_mem3_0 = 0u;") && decls.contains("uint pf_mem3_2 = 0u;"));
    assert!(!decls.contains("pf_mem3["));
    let mut body = String::new();
    for inst in &ir3.blocks[0].code {
        if let Op::Memory(ref acc) = inst.op {
            memory::emit(&mut body, &ir3, &l3, inst, acc, true, false).unwrap();
        }
    }
    assert!(body.contains("pf_mem3_0 ="));
    assert!(body.contains("pf_mem3_1 ="));
    assert!(body.contains("select(select(pf_mem3_0, pf_mem3_1,"));

    // Dynamic stores and arrays > 4 words stay untouched.
    let ir_ds = make_ir(3, true);
    let mut l_ds = memory::layout(&ir_ds).unwrap();
    l_ds.plan_scalar_locals(&ir_ds, &mut Vec::new());
    assert!(l_ds.scalar_locals.is_empty());

    let ir_big = make_ir(8, false);
    let mut l_big = memory::layout(&ir_big).unwrap();
    l_big.plan_scalar_locals(&ir_big, &mut Vec::new());
    assert!(l_big.scalar_locals.is_empty());
}

#[test]
fn fast_math_pragma_follows_strict_shared_helpers() {
    let pre = emit::preamble_with_fast_math(true);
    let pragma = pre
        .find("#pragma METAL fp math_mode(fast)\n#pragma clang fp contract(fast)\n")
        .expect("compat preamble must emit file-scope fast-math pragma");
    for helper in ["inline uint pf_ftou(", "width_sw(", "pf_filter_lod("] {
        let pos = pre
            .find(helper)
            .unwrap_or_else(|| panic!("missing helper {helper} in preamble"));
        assert!(
            pragma > pos,
            "file-scope fast-math pragma at {pragma} must follow strict helper {helper} at {pos}"
        );
    }
    let safe = pre
        .find("#pragma METAL fp math_mode(safe)")
        .expect("compat preamble must guard helpers with math_mode(safe)");
    assert!(safe < pragma);
}
