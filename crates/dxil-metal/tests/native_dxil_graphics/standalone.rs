use super::*;
use dxil_metal::native::{translate_for_dispatch, SourceNote};

pub(super) const CONDITIONAL: &[u8] = include_bytes!("../fixtures/standalone_outputs.ps.dxil");

fn color(component: FragmentComponent, mask: u8) -> Option<FragmentTarget> {
    Some(FragmentTarget {
        component,
        mask,
        width: 4,
    })
}

#[test]
fn standalone_keeps_all_declared_channels_and_identifies_only_missing_stores() {
    use FragmentComponent::{Float, Uint};
    let opts = CompileOptions {
        int_rt_mask: 2,
        ..Default::default()
    };
    let req = CompileRequest::new(CONDITIONAL, None, &opts);
    let t = translate_for_dispatch(&req).unwrap();
    let mut outputs = StandaloneOutputs {
        float_bits_to_uint: 2,
        ..Default::default()
    };
    outputs.colors[..3].copy_from_slice(&[color(Float, 15), color(Uint, 15), color(Float, 15)]);
    outputs.possibly_unwritten[2] = 10;
    assert_eq!(
        t.reflection.info,
        StageInfo::StandaloneFragment {
            outputs,
            discards: false
        }
    );
    assert_eq!(t.reflection.info.fragment_summary(), Some((3, 2, false)));
    assert_eq!(
        t.source_notes(),
        [
            SourceNote::StandaloneFloatBitsToUint { slot: 1, mask: 15 },
            SourceNote::UnwrittenColor {
                slot: 2,
                mask: 10,
                bits: 0
            },
        ]
    );
    assert!(t.msl.contains("uint4 s1_0 [[color(1)]]"));
    assert!(t.msl.contains("pf_out.s1_0[3] = as_type<uint>("));
    assert!(!t.msl.contains("PFOutput pf_out = {}"));
    assert_eq!(t.msl.matches("// possibly unwritten color").count(), 2);
    for lane in [1, 3] {
        assert!(t.msl.contains(&format!("pf_out.s2_0[{lane}] = 0;")));
    }
    let plain = CompileOptions::default();
    let float = CompileRequest::new(CONDITIONAL, None, &plain);
    assert_ne!(req.cache_key(""), float.cache_key(""));
    let t = translate_for_dispatch(&float).unwrap();
    assert_eq!(
        t.source_notes(),
        [SourceNote::UnwrittenColor {
            slot: 2,
            mask: 10,
            bits: 0
        }]
    );
    assert!(t.msl.contains("float4 s1_0 [[color(1)]]"));
}

#[test]
fn standalone_integer_mask_preserves_width_without_inventing_an_attachment() {
    let root = RootSignature::new_deferred(root_desc());
    // Target 0 is float4, target 1 is already uint4, and 7 is undeclared.
    let opts = CompileOptions {
        int_rt_mask: 0x83,
        ..Default::default()
    };
    let t = translate_for_dispatch(&CompileRequest::new(PS, Some(&root), &opts)).unwrap();
    assert_eq!(t.reflection.info.fragment_summary(), Some((3, 3, true)));
    assert_eq!(
        t.source_notes(),
        [SourceNote::StandaloneFloatBitsToUint { slot: 0, mask: 15 }]
    );
    let StageInfo::StandaloneFragment { outputs, .. } = t.reflection.info else {
        panic!()
    };
    assert_eq!(outputs.colors[0], color(FragmentComponent::Uint, 15));
    assert_eq!(outputs.colors[7], None);
    assert_eq!(outputs.possibly_unwritten, [0; 8]);
    assert!(!t.msl.contains("[[color(7)]]"));
}

#[test]
fn linked_projection_reports_only_live_conditional_lanes_and_checks_integer_storage() {
    let mut projection = FragmentProjection::default();
    let mut check = |mask, cast: bool| {
        projection.colors[2] = color(FragmentComponent::Float, mask);
        projection.colors[1] = cast.then(|| color(FragmentComponent::Uint, 15).unwrap());
        let opts = CompileOptions {
            int_rt_mask: if cast { 2 } else { 0 },
            native_fragment: Some(projection),
            ..Default::default()
        };
        translate_for_dispatch(&CompileRequest::new(CONDITIONAL, None, &opts))
    };
    for (mask, missing) in [(15, 10), (3, 2), (9, 8), (5, 0), (0, 0)] {
        let t = check(mask, false).unwrap();
        let StageInfo::LinkedFragment { outputs, .. } = t.reflection.info else {
            panic!()
        };
        assert_eq!(outputs.possibly_unwritten, [0, 0, missing, 0, 0, 0, 0, 0]);
        assert_eq!(outputs.unspecified_alpha, 0);
        assert_eq!(outputs.colors[2].is_some(), mask != 0);
        let notes = if missing != 0 {
            vec![SourceNote::UnwrittenColor {
                slot: 2,
                mask: missing,
                bits: 0,
            }]
        } else {
            Vec::new()
        };
        assert_eq!(t.source_notes(), notes);
        assert!(!t.msl.contains("PFOutput pf_out = {}"));
        assert_eq!(
            t.msl.matches("// possibly unwritten color").count(),
            missing.count_ones() as usize
        );
        // Reconstruct independently, as the renderer does on cache hits.
        let mut expected = outputs;
        expected.possibly_unwritten = [0; 8];
        native_dxil::link_pixel_writes(CONDITIONAL, &mut expected).unwrap();
        assert_eq!(outputs, expected);
    }
    assert!(check(5, true)
        .unwrap_err()
        .to_string()
        .contains("attachment needs"));
}
