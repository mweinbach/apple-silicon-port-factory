use super::*;

const CUTOUT: &[u8] = include_bytes!("../../../fixtures/indexed_draw.cutout.dxil");

fn cutout_passes() -> Passes {
    Passes {
        prepared_single_lines: true,
        prepared_cutouts: true,
        ..passes()
    }
}

#[test]
fn late_discard_stays_in_the_fragment_and_cannot_admit_visibility() {
    let rs = dual_sampler_layout();
    let opts = options();
    let flags = cutout_passes();
    let req = CompileRequest::new(CUTOUT, Some(&rs), &opts);
    let control = translate_with_passes(
        &req,
        Passes {
            prepared_gradients: false,
            ..flags
        },
    )
    .unwrap();
    assert!(matches!(
        control.reflection.info,
        crate::StageInfo::LinkedFragment { discards: true, .. }
    ));
    for off in [
        Passes {
            prepared_single_lines: false,
            ..flags
        },
        Passes {
            prepared_cutouts: false,
            ..flags
        },
        Passes {
            fragment_visibility: true,
            prepared_cutouts: false,
            ..flags
        },
    ] {
        assert_eq!(translate_with_passes(&req, off).unwrap(), control);
    }
    let selected = translate_with_passes(&req, flags).unwrap();
    assert_eq!(selected.reflection, control.reflection);
    assert_eq!(selected.fragment_gradients, control.fragment_gradients);
    assert_eq!(selected.access, control.access);
    assert_eq!(
        selected,
        translate_with_passes(
            &req,
            Passes {
                fragment_visibility: true,
                ..flags
            }
        )
        .unwrap()
    );
    assert!(!selected.msl.contains("pf_hidden_quad"));
    assert!(!selected.msl.contains("[[early_fragment_tests]]"));
    assert_eq!(
        selected
            .optimizations
            .iter()
            .filter(|x| x.pass == "prepared_cutouts")
            .count(),
        1
    );
    let (base, pair) = selected
        .msl
        .split_once("\nstatic uint pf_check_filters(")
        .unwrap();
    let (check, fast) = pair.split_once("namespace pf_filtered {").unwrap();
    assert_eq!(base, control.msl);
    assert!(check.contains("paint_pf_cutout_filters_v1"));
    assert!(!check.contains("discard_fragment();"));
    assert!(fast.contains("paint_pf_cutout_filtered_v1"));
    // Include the original predicate and everything through the return.
    let tail = |src: &str| {
        let at = src.rfind(") discard_fragment();").unwrap();
        let from = src[..at].rfind('\n').unwrap();
        src[from..]
            .strip_suffix("} // namespace pf_filtered\n")
            .unwrap_or(&src[from..])
            .trim()
            .to_owned()
    };
    assert_eq!(tail(fast), tail(base));
    assert_eq!(
        fast.matches("discard_fragment();").count(),
        base.matches("discard_fragment();").count()
    );
    assert!(
        fast.rfind(" = pf_ready_single_line(").unwrap()
            < fast.rfind("discard_fragment();").unwrap()
    );
    for binary in [
        include_bytes!("../../../fixtures/indexed_draw.early_cutout.dxil").as_slice(),
        include_bytes!("../../../fixtures/indexed_draw.after_cutout.dxil").as_slice(),
        include_bytes!("../../../fixtures/indexed_draw.loop_cutout.dxil").as_slice(),
    ] {
        let r = CompileRequest::new(binary, Some(&rs), &opts);
        let reject = translate_with_passes(&r, flags).unwrap();
        assert!(reject.msl.contains("discard_fragment();"));
        assert!(!reject.msl.contains("pf_check_filters("));
        assert_eq!(
            reject,
            translate_with_passes(
                &r,
                Passes {
                    prepared_cutouts: false,
                    ..flags
                }
            )
            .unwrap()
        );
    }
    // The new pass cannot change previously eligible non-discard pairs.
    let req = CompileRequest::new(MIXED, Some(&rs), &opts);
    assert_eq!(
        translate_with_passes(&req, flags).unwrap(),
        translate_with_passes(
            &req,
            Passes {
                prepared_cutouts: false,
                ..flags
            }
        )
        .unwrap()
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires offline Metal toolchains for macOS and iPhoneOS"]
fn offline_cutout_pair_checks_reflection_and_entry_kinds() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(CUTOUT, Some(&rs), &opts);
    let output = translate_with_passes(&req, cutout_passes()).unwrap();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::macos(27, 0),
        MetalTarget::ios(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        let bytes = tools.compile(&output.msl).unwrap();
        let exports = crate::formats::metal_exports(&bytes).unwrap();
        assert_eq!(exports.len(), 3);
        assert_eq!(exports.get("paint"), Some(&1));
        assert_eq!(exports.get("paint_pf_cutout_filters_v1"), Some(&2));
        assert_eq!(exports.get("paint_pf_cutout_filtered_v1"), Some(&1));
        let mut shader = crate::CompiledShader {
            producer: crate::ShaderProducer::NativeDxil,
            native_bindings: Some(crate::native::NativeBindings::Dxil(output.access.clone())),
            metallib: bytes,
            function_name: output.reflection.function_name.clone(),
            stage: ShaderStage::Fragment,
            reflection: output.reflection.clone(),
            key: 1,
        };
        let entries = prepared::companion(&shader).unwrap();
        if cfg!(feature = "experimental-prepared-cutouts") {
            let entries = entries.unwrap();
            assert_eq!(entries.check, "paint_pf_cutout_filters_v1");
            assert_eq!(entries.fragment, "paint_pf_cutout_filtered_v1");
        } else {
            assert!(entries.is_none());
        }
        if cfg!(feature = "experimental-prepared-gradients") {
            let crate::StageInfo::LinkedFragment { discards, .. } = &mut shader.reflection.info
            else {
                panic!()
            };
            *discards = false;
            assert!(prepared::companion(&shader).is_err());
            shader.reflection = output.reflection.clone();
            for name in ["paint_pf_cutout_filters_v1", "paint_pf_cutout_filtered_v1"] {
                let msl = output.msl.replace(name, "absent");
                assert_ne!(msl, output.msl);
                shader.metallib = tools.compile(&msl).unwrap();
                assert!(prepared::companion(&shader).is_err());
            }
            // Distinct full pairs cannot authorize the same ordinary
            // entry even when their function kinds all match.
            let mut both = output.msl.clone();
            both.push_str(
                "\nkernel void paint_pf_filters_v1(uint tid [[thread_position_in_grid]]) {}\n",
            );
            both.push_str("fragment float4 paint_pf_filtered_v1() { return float4(1); }\n");
            shader.metallib = tools.compile(&both).unwrap();
            assert!(prepared::companion(&shader).is_err());
        }
    }
}
