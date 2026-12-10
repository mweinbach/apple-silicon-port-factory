//! The companion may reject too much. It cannot waive a normal selection,
//! copy pixels, modify reflection or invent a range for a lane-varying index.
use super::*;

const DRAW: &[u8] = include_bytes!("../../fixtures/indexed_draw.visibility.dxil");
const DISCARD: &[u8] = include_bytes!("../../fixtures/indexed_draw.latekill.dxil");
const EARLY: &[u8] = include_bytes!("../../fixtures/indexed_draw.eager.dxil");
const VARYING: &[u8] = include_bytes!("../../fixtures/indexed_draw.fromlane.dxil");
const STRIDE: &[u8] = include_bytes!("../../fixtures/indexed_draw.stride2.dxil");

fn options() -> CompileOptions {
    let mut targets = [None; 8];
    targets[0] = Some(crate::FragmentTarget {
        component: crate::FragmentComponent::Float,
        mask: 15,
        width: 4,
    });
    CompileOptions {
        native_fragment: Some(targets.into()),
        ..CompileOptions::default()
    }
}

fn passes() -> Passes {
    Passes {
        constant_cbv: true,
        constant_srvs: true,
        fragment_visibility: true,
        ..Passes::default()
    }
}

#[test]
fn bounded_nested_selectors_keep_the_original_guest_and_checked_fallback() {
    for shared in [false, true] {
        let rs = cbv_layout();
        let mut opts = options();
        opts.metal_function_name = Some("shade_visibility_test".into());
        let req = CompileRequest::new(DRAW, Some(&rs), &opts);
        let mut flags = Passes {
            share_texture_base: shared,
            predicated_pages: shared,
            ..passes()
        };
        let mut candidate = translate_with_passes(&req, flags).unwrap();
        flags.fragment_visibility = false;
        let control = translate_with_passes(&req, flags).unwrap();
        let msl = &candidate.msl;
        let (pixel, kernel) = msl
            .split_once("\nstatic uint pf_check_visibility(")
            .unwrap();
        assert!(pixel.contains("pf_hidden_quad(pf_textures, pf_position)"));
        assert!(pixel.contains("!quad_any(!quad_is_helper_thread()"));
        assert!(pixel.contains("v.decision !="));
        assert!(pixel.contains("v.version !="));
        assert!(pixel.contains("is_null_texture(v.depth)"));
        assert!(!pixel.contains("early_fragment_tests"));
        assert!(!pixel.contains("[[depth("));
        assert_eq!(kernel.matches("for (uint counter").count(), 2);
        assert_eq!(kernel.matches("++iterations").count(), 2);
        assert!(kernel.contains("pf_const_load(field"));
        assert!(kernel.contains("pf_const_load(reinterpret_cast<constant PFConstantAddress*>"));
        assert!(kernel.contains("pf_indexed_slot(d, reg - "));
        assert!(kernel.contains("[[host_name(\"shade_visibility_test_pf_visibility_v1\")]]"));
        assert!(kernel.contains("uint3(grid[0], grid[1], grid[2])"));
        assert!(!kernel.contains("pf_indexed_fault"));
        assert!(!kernel.contains("discard_fragment"));
        assert_eq!(kernel.matches("*decision =").count(), 1);
        // Remove precisely the two additions and compare the complete original
        // translation, including resource metadata, derivatives and fault sites.
        let declaration = pixel.find("struct PFVisibility {").unwrap();
        let entry = pixel[declaration..].find("[[host_name(").unwrap() + declaration;
        let guard =
            "  if (pf_hidden_quad(pf_textures, pf_position)) { discard_fragment(); return {}; }\n";
        assert_eq!(pixel.matches(guard).count(), 1);
        candidate.msl = format!("{}{}", &pixel[..declaration], &pixel[entry..]).replace(guard, "");
        assert_eq!(
            candidate.optimizations.pop().unwrap().pass,
            "fragment_visibility"
        );
        assert_eq!(control, candidate);
    }
}

#[test]
fn no_sidecar_for_unproven_iteration_access_or_fragment_state() {
    let rs = cbv_layout();
    let opts = options();
    let unchanged =
        |bytes: &[u8], root: &RootSignature, options: &CompileOptions, mut flags: Passes| {
            let request = CompileRequest::new(bytes, Some(root), options);
            let candidate = translate_with_passes(&request, flags).unwrap();
            flags.fragment_visibility = false;
            assert!(!candidate.msl.contains("pf_hidden_quad"));
            assert_eq!(candidate, translate_with_passes(&request, flags).unwrap());
        };
    for code in [DISCARD, EARLY, VARYING, STRIDE] {
        unchanged(code, &rs, &opts, passes());
    }
    unchanged(DRAW, &layout(), &opts, passes());
    unchanged(DRAW, &rs, &CompileOptions::default(), passes());
    unchanged(
        DRAW,
        &rs,
        &opts,
        Passes {
            constant_cbv: false,
            ..passes()
        },
    );
    unchanged(
        DRAW,
        &rs,
        &opts,
        Passes {
            constant_srvs: false,
            ..passes()
        },
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires offline Metal toolchains for macOS and iPhoneOS"]
fn offline_visibility_companion_is_a_kernel_in_the_original_library() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = cbv_layout();
    let opts = options();
    let req = CompileRequest::new(DRAW, Some(&rs), &opts);
    let output = translate_with_passes(&req, passes()).unwrap();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::macos(27, 0),
        MetalTarget::ios(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        let bytes = tools.compile(&output.msl).unwrap();
        let exports = crate::formats::metal_exports(&bytes).unwrap();
        assert_eq!(exports.len(), 2);
        assert_eq!(exports.get("port_fragment"), Some(&1));
        let name = "port_fragment_pf_visibility_v1";
        assert_eq!(exports.get(name), Some(&2));
        let mut shader = crate::CompiledShader {
            producer: crate::ShaderProducer::NativeDxil,
            native_bindings: Some(crate::native::NativeBindings::Dxil(output.access.clone())),
            metallib: bytes,
            function_name: output.reflection.function_name.clone(),
            stage: ShaderStage::Fragment,
            reflection: output.reflection.clone(),
            key: 1,
        };
        let companion = indexed::draw::visibility::companion;
        if cfg!(feature = "experimental-fragment-visibility") {
            assert_eq!(companion(&shader).unwrap().as_deref(), Some(name));
            let Some(crate::native::NativeBindings::Dxil(rows)) = &mut shader.native_bindings
            else {
                unreachable!()
            };
            rows[0].write = true;
            assert!(companion(&shader).is_err());
            shader.native_bindings =
                Some(crate::native::NativeBindings::Dxil(output.access.clone()));
            shader.reflection.function_name.push('_');
            assert!(companion(&shader).is_err());
            shader.reflection = output.reflection.clone();
            shader.metallib.truncate(32);
            assert!(companion(&shader).is_err());
        } else {
            assert_eq!(companion(&shader).unwrap(), None);
        }
    }
}
