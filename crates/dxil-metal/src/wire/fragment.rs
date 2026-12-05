use super::{bad, Error, Reader, StageInfo, Writer};
use crate::{
    FragmentComponent, FragmentDepth, FragmentOutputs, FragmentProjection, FragmentTarget,
    FragmentTargets,
};

const OPTIONS_V1: u32 = u32::from_le_bytes(*b"PS01");
const OPTIONS_V2: u32 = u32::from_le_bytes(*b"PS02");

pub(super) fn put_projection(w: &mut Writer, p: &FragmentProjection) {
    if p.blend_alpha_only != 0 || p.r32_uint != 0 {
        w.u32(OPTIONS_V2).u8(p.blend_alpha_only).u8(p.r32_uint);
    } else {
        w.u32(OPTIONS_V1);
    }
    w.buf.extend_from_slice(&crate::fragment::encode(&p.colors));
}

pub(super) fn projection(
    r: &mut Reader<'_>,
    first: u32,
) -> Result<(Option<FragmentProjection>, u32), Error> {
    let (blend_alpha_only, r32_uint) = match first {
        OPTIONS_V1 => (0, 0),
        OPTIONS_V2 => (r.u8()?, r.u8()?),
        family => return Ok((None, family)),
    };
    let projection = FragmentProjection {
        colors: targets(r)?,
        blend_alpha_only,
        r32_uint,
    };
    Ok((Some(projection), r.u32()?))
}

fn targets(r: &mut Reader<'_>) -> Result<FragmentTargets, Error> {
    let mut slots = [None; 8];
    for slot in &mut slots {
        let (kind, mask, width) = (r.u8()?, r.u8()?, r.u8()?);
        let component = match kind {
            0 if mask == 0 && width == 0 => continue,
            1 => FragmentComponent::Float,
            2 => FragmentComponent::Uint,
            3 => FragmentComponent::Sint,
            _ => return Err(bad("fragment component")),
        };
        let target = FragmentTarget {
            component,
            mask,
            width,
        };
        if !target.valid() {
            return Err(bad("fragment mask or width"));
        }
        *slot = Some(target);
    }
    Ok(slots)
}

pub(super) fn reflection(r: &mut Reader<'_>, tag: u8) -> Result<StageInfo, Error> {
    let (unspecified_alpha, float_bits_to_uint) = if tag == 10 {
        (0, 0)
    } else {
        (r.u8()?, r.u8()?)
    };
    let mut possibly_unwritten = [0; 8];
    if tag == 13 {
        for mask in &mut possibly_unwritten {
            *mask = r.u8()?;
        }
        if possibly_unwritten == [0; 8] {
            return Err(bad("empty conditional color masks"));
        }
    }
    let colors = targets(r)?;
    crate::fragment::validate_fields(&colors, unspecified_alpha, float_bits_to_uint)
        .map_err(|s| bad(&s))?;
    if colors.iter().flatten().any(|t| t.mask == 0) {
        return Err(bad("empty emitted fragment target"));
    }
    let (depth, coverage, discards) = flags(r)?;
    let outputs = FragmentOutputs {
        colors,
        depth,
        coverage,
        unspecified_alpha,
        float_bits_to_uint,
        possibly_unwritten,
    };
    for (slot, mask) in possibly_unwritten.into_iter().enumerate() {
        if mask & !outputs.source_mask(slot) != 0 {
            return Err(bad("conditional color outside linked source lanes"));
        }
    }
    Ok(StageInfo::LinkedFragment { outputs, discards })
}

pub(super) fn put_standalone(w: &mut Writer, outputs: &crate::StandaloneOutputs, discards: bool) {
    w.u8(outputs.float_bits_to_uint);
    w.buf.extend_from_slice(&outputs.possibly_unwritten);
    w.buf
        .extend_from_slice(&crate::fragment::encode(&outputs.colors));
    w.u8(outputs.depth as u8)
        .bool(outputs.coverage)
        .bool(discards);
}

fn full_outputs(r: &mut Reader<'_>) -> Result<(crate::StandaloneOutputs, bool), Error> {
    let float_bits_to_uint = r.u8()?;
    let mut possibly_unwritten = [0; 8];
    for mask in &mut possibly_unwritten {
        *mask = r.u8()?;
    }
    let colors = targets(r)?;
    let (depth, coverage, discards) = flags(r)?;
    let outputs = crate::StandaloneOutputs {
        colors,
        depth,
        coverage,
        possibly_unwritten,
        float_bits_to_uint,
    };
    if !outputs.valid_fields() {
        return Err(bad("invalid standalone fragment adaptations"));
    }
    Ok((outputs, discards))
}

pub(super) fn standalone(r: &mut Reader<'_>) -> Result<StageInfo, Error> {
    let (outputs, discards) = full_outputs(r)?;
    if !outputs.adapted() {
        return Err(bad("missing standalone fragment adaptations"));
    }
    Ok(StageInfo::StandaloneFragment { outputs, discards })
}

pub(super) fn ordered_standalone(r: &mut Reader<'_>) -> Result<StageInfo, Error> {
    let inputs = crate::OrderedFragmentInputs {
        layer: flag(r)?,
        viewport: flag(r)?,
        primitive_base: flag(r)?,
    };
    let (outputs, discards) = full_outputs(r)?;
    if !(inputs.layer || inputs.viewport)
        || outputs.coverage
        || !matches!(outputs.depth, FragmentDepth::None | FragmentDepth::Any)
    {
        return Err(bad("invalid standalone ordered fragment interface"));
    }
    Ok(StageInfo::OrderedStandaloneFragment {
        inputs,
        outputs,
        discards,
    })
}

fn flag(r: &mut Reader<'_>) -> Result<bool, Error> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(bad("fragment flag")),
    }
}

fn flags(r: &mut Reader<'_>) -> Result<(FragmentDepth, bool, bool), Error> {
    let depth = match r.u8()? {
        0 => FragmentDepth::None,
        1 => FragmentDepth::Any,
        2 => FragmentDepth::LessEqual,
        3 => FragmentDepth::GreaterEqual,
        _ => return Err(bad("fragment depth mode")),
    };
    Ok((depth, flag(r)?, flag(r)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{get_options, get_reflection, put_options, put_reflection};
    use crate::{CompileOptions, CompileRequest, ShaderReflection, ShaderStage};
    use FragmentComponent::{Float, Sint, Uint};

    fn field(component: FragmentComponent, mask: u8, width: u8) -> Option<FragmentTarget> {
        Some(FragmentTarget {
            component,
            mask,
            width,
        })
    }

    #[test]
    fn standalone_ordered_inputs_require_canonical_flags_and_a_supported_fragment() {
        let mut outputs = crate::StandaloneOutputs::default();
        outputs.colors[0] = field(Float, 3, 2);
        let mut w = Writer::default();
        w.bool(true).bool(false).bool(false);
        put_standalone(&mut w, &outputs, false);
        let decode = |bytes: &[u8]| ordered_standalone(&mut Reader::new(bytes));
        let info = decode(&w.buf).unwrap();
        assert_eq!(info.fragment_summary(), Some((1, 0, false)));
        assert_eq!(
            info.standalone_ordered_inputs(),
            Some(crate::OrderedFragmentInputs {
                layer: true,
                viewport: false,
                primitive_base: false,
            })
        );
        // The ordinary adaptation tag cannot stand in for the link requirement.
        assert!(standalone(&mut Reader::new(&w.buf[3..])).is_err());
        for n in 0..w.buf.len() {
            assert!(decode(&w.buf[..n]).is_err());
        }
        let depth = w.buf.len() - 3;
        for (index, byte) in [(0, 0), (0, 2), (1, 2), (2, 2), (depth, 2), (depth + 1, 1)] {
            let mut bad = w.buf.clone();
            bad[index] = byte;
            assert!(decode(&bad).is_err(), "byte {index}");
        }
        // Viewport alone, ordinary depth and a missing color lane can coexist.
        outputs.depth = FragmentDepth::Any;
        outputs.possibly_unwritten[0] = 2;
        let mut w = Writer::default();
        w.bool(false).bool(true).bool(true);
        put_standalone(&mut w, &outputs, true);
        assert_eq!(
            decode(&w.buf).unwrap(),
            StageInfo::OrderedStandaloneFragment {
                inputs: crate::OrderedFragmentInputs {
                    layer: false,
                    viewport: true,
                    primitive_base: true,
                },
                outputs,
                discards: true,
            }
        );
    }

    #[test]
    fn standalone_wire_keeps_full_widths_and_rejects_malformed_or_linked_masks() {
        let mut outputs = crate::StandaloneOutputs {
            float_bits_to_uint: 4,
            depth: FragmentDepth::GreaterEqual,
            coverage: true,
            ..Default::default()
        };
        outputs.colors[2] = field(Uint, 15, 4);
        outputs.colors[7] = field(Sint, 3, 2);
        outputs.possibly_unwritten[2] = 10;
        outputs.possibly_unwritten[7] = 1;
        let mut r = ShaderReflection {
            stage: ShaderStage::Fragment,
            function_name: "pixel".into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: StageInfo::StandaloneFragment {
                outputs,
                discards: true,
            },
            json: String::new(),
        };
        let mut w = Writer::default();
        put_reflection(&mut w, &r);
        assert_eq!(get_reflection(&mut Reader::new(&w.buf)).unwrap(), r);
        for n in 0..w.buf.len() {
            assert!(get_reflection(&mut Reader::new(&w.buf[..n])).is_err());
        }
        r.stage = ShaderStage::Vertex;
        let mut wrong = Writer::default();
        put_reflection(&mut wrong, &r);
        assert!(get_reflection(&mut Reader::new(&wrong.buf)).is_err());

        let mut payload = vec![outputs.float_bits_to_uint];
        payload.extend(outputs.possibly_unwritten);
        payload.extend(crate::fragment::encode(&outputs.colors));
        payload.extend([3, 1, 1]);
        assert_eq!(standalone(&mut Reader::new(&payload)).unwrap(), r.info);
        // Wrong slot or class, nonexistent or out-of-range missing lanes,
        // a linked partial mask, noncanonical depth and flags.
        for (index, byte) in [
            (0, 1),
            (0, 128),
            (1, 1),
            (8, 4),
            (16, 7),
            (33, 4),
            (34, 2),
            (35, 2),
        ] {
            let mut bad = payload.clone();
            bad[index] = byte;
            assert!(standalone(&mut Reader::new(&bad)).is_err(), "byte {index}");
        }
        payload[..9].fill(0);
        assert!(standalone(&mut Reader::new(&payload)).is_err());
    }

    #[test]
    fn linked_conditional_masks_require_observable_declared_source_lanes() {
        let mut outputs = FragmentOutputs::default();
        outputs.colors[1] = field(Float, 9, 4);
        outputs.unspecified_alpha = 2;
        outputs.colors[6] = field(Uint, 1, 1);
        outputs.float_bits_to_uint = 64;
        outputs.possibly_unwritten[1] = 1;
        outputs.possibly_unwritten[6] = 1;
        let mut r = ShaderReflection {
            stage: ShaderStage::Fragment,
            function_name: "pixel".into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: StageInfo::LinkedFragment {
                outputs,
                discards: true,
            },
            json: String::new(),
        };
        let mut w = Writer::default();
        put_reflection(&mut w, &r);
        assert_eq!(get_reflection(&mut Reader::new(&w.buf)).unwrap(), r);
        for n in 0..w.buf.len() {
            assert!(get_reflection(&mut Reader::new(&w.buf[..n])).is_err());
        }
        r.stage = ShaderStage::Vertex;
        let mut w = Writer::default();
        put_reflection(&mut w, &r);
        assert!(get_reflection(&mut Reader::new(&w.buf)).is_err());

        let mut payload = vec![2, 64];
        payload.extend(outputs.possibly_unwritten);
        payload.extend(crate::fragment::encode(&outputs.colors));
        payload.extend([0, 0, 1]);
        assert_eq!(reflection(&mut Reader::new(&payload), 13).unwrap(), r.info);
        // Absent slot, padding, undeclared blend alpha and narrowed integer.
        for (slot, lanes) in [(0, 1), (1, 2), (1, 8), (6, 2)] {
            let mut bad = payload.clone();
            bad[2 + slot] = lanes;
            assert!(reflection(&mut Reader::new(&bad), 13).is_err());
        }
        payload[2..10].fill(0);
        assert!(reflection(&mut Reader::new(&payload), 13).is_err());
    }

    #[test]
    fn optional_request_prefix_preserves_legacy_frames_and_checks_every_slot() {
        let mut opts = CompileOptions {
            int_rt_mask: 8,
            ..Default::default()
        };
        let mut old = Writer::default();
        put_options(&mut old, &opts);
        assert_eq!(old.buf[..4], (opts.min_gpu_family as u32).to_le_bytes());
        assert_eq!(get_options(&mut Reader::new(&old.buf)).unwrap(), opts);

        let mut slots = [None; 8];
        slots[0] = field(Float, 7, 4);
        slots[3] = field(Sint, 0, 2);
        opts.native_fragment = Some(slots.into());
        let mut w = Writer::default();
        put_options(&mut w, &opts);
        assert_eq!(&w.buf[..4], b"PS01");
        assert_eq!(w.buf[28..], old.buf);
        assert_eq!(get_options(&mut Reader::new(&w.buf)).unwrap(), opts);
        for n in 0..w.buf.len() {
            assert!(get_options(&mut Reader::new(&w.buf[..n])).is_err());
        }
        // Unknown component, invalid mask/width, noncanonical empty slot, wrong integer mask.
        for (i, byte) in [
            (4, 9),
            (5, 16),
            (6, 0),
            (6, 2),
            (6, 5),
            (9, 1),
            (13, Float as u8),
        ] {
            let mut bad = w.buf.clone();
            bad[i] = byte;
            assert!(
                get_options(&mut Reader::new(&bad)).is_err(),
                "byte {i}={byte}"
            );
        }
    }

    #[test]
    fn reflection_preserves_sparse_signed_padded_outputs_and_checks_flags() {
        let mut colors = [None; 8];
        colors[2] = field(Sint, 1, 4);
        colors[7] = field(Uint, 3, 2);
        let outputs = FragmentOutputs {
            colors,
            depth: FragmentDepth::LessEqual,
            coverage: true,
            ..Default::default()
        };
        let info = StageInfo::LinkedFragment {
            outputs,
            discards: true,
        };
        assert_eq!(info.fragment_summary(), Some((2, 0x84, true)));
        let r = ShaderReflection {
            stage: ShaderStage::Fragment,
            function_name: "pixel".into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: info.clone(),
            json: String::new(),
        };
        let mut w = Writer::default();
        put_reflection(&mut w, &r);
        assert_eq!(get_reflection(&mut Reader::new(&w.buf)).unwrap(), r);

        let mut payload = crate::fragment::encode(&colors).to_vec();
        payload.extend([2, 1, 1]);
        assert_eq!(reflection(&mut Reader::new(&payload), 10).unwrap(), info);
        for (i, byte) in [(7, 0), (24, 4), (25, 2), (26, 2)] {
            let mut bad = payload.clone();
            bad[i] = byte;
            assert!(reflection(&mut Reader::new(&bad), 10).is_err());
        }
    }

    #[test]
    fn projection_and_actual_specializations_survive_wire_and_reject_wrong_slots() {
        let mut colors = [None; 8];
        colors[1] = field(Float, 9, 4);
        colors[4] = field(Uint, 1, 1);
        let projection = FragmentProjection {
            colors,
            blend_alpha_only: 2,
            r32_uint: 16,
        };
        let opts = CompileOptions {
            int_rt_mask: 16,
            native_fragment: Some(projection),
            ..Default::default()
        };
        let mut w = Writer::default();
        put_options(&mut w, &opts);
        assert_eq!(&w.buf[..6], b"PS02\x02\x10");
        assert_eq!(get_options(&mut Reader::new(&w.buf)).unwrap(), opts);
        for (i, byte) in [(4, 1), (5, 2), (10, 8), (20, 2)] {
            let mut bad = w.buf.clone();
            bad[i] = byte;
            assert!(get_options(&mut Reader::new(&bad)).is_err(), "byte {i}");
        }

        let mut outputs = FragmentOutputs::default();
        projection.link_color(&mut outputs, 1, Float, 1, 1).unwrap();
        projection
            .link_color(&mut outputs, 4, Float, 15, 1)
            .unwrap();
        assert_eq!(outputs.colors, colors);
        assert_eq!(
            (outputs.unspecified_alpha, outputs.float_bits_to_uint),
            (2, 16)
        );
        let r = ShaderReflection {
            stage: ShaderStage::Fragment,
            function_name: "pixel".into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: StageInfo::LinkedFragment {
                outputs,
                discards: false,
            },
            json: String::new(),
        };
        let mut w = Writer::default();
        put_reflection(&mut w, &r);
        assert_eq!(get_reflection(&mut Reader::new(&w.buf)).unwrap(), r);
        for n in 0..w.buf.len() {
            assert!(get_reflection(&mut Reader::new(&w.buf[..n])).is_err());
        }
        for flags in [[1, 16], [16, 16], [2, 2], [2, 8]] {
            let mut payload = flags.to_vec();
            payload.extend(crate::fragment::encode(&colors));
            payload.extend([0; 3]);
            assert!(reflection(&mut Reader::new(&payload), 11).is_err());
        }
    }

    #[test]
    fn same_metal_fields_with_different_input_rules_only_split_native_keys() {
        let mut colors = [None; 8];
        colors[0] = field(Float, 9, 4);
        colors[3] = field(Uint, 1, 1);
        let mut keys = std::collections::HashSet::new();
        let plain = CompileOptions {
            int_rt_mask: 8,
            ..Default::default()
        };
        let old = CompileRequest::new(b"pixel", None, &plain);
        for blend_alpha_only in [0, 1] {
            for r32_uint in [0, 8] {
                let opts = CompileOptions {
                    native_fragment: Some(FragmentProjection {
                        colors,
                        blend_alpha_only,
                        r32_uint,
                    }),
                    ..plain.clone()
                };
                let req = CompileRequest::new(b"pixel", None, &opts);
                assert_eq!(req.cache_key("msc"), old.cache_key("msc"));
                for ns in [
                    "",
                    "pf2-native-00000000000000000000000000000000",
                    "pf2-mixed-00000000000000000000000000000000",
                ] {
                    assert!(keys.insert(req.cache_key(ns)));
                }
            }
        }
    }

    #[test]
    fn native_and_mixed_groups_commit_to_exact_exports_but_msc_keys_do_not_change() {
        use crate::cache::{graphics_group_key, mesh_group_key};
        let plain = CompileOptions::default();
        let vs = CompileRequest::new(b"vertex", None, &plain);
        let base = CompileRequest::new(b"pixel", None, &plain);
        for ns in [
            "",
            "pf2-native-00000000000000000000000000000000",
            "pf2-mixed-00000000000000000000000000000000",
        ] {
            let mut keys = std::collections::HashSet::from([base.cache_key(ns)]);
            let mut graphics = std::collections::HashSet::new();
            let mut mesh = std::collections::HashSet::new();
            for (slot, target) in [
                (0, None),
                (0, field(Float, 0, 4)),
                (0, field(Float, 7, 3)),
                (0, field(Float, 7, 4)),
                (0, field(Float, 15, 4)),
                (1, field(Float, 7, 4)),
                (2, field(Uint, 1, 1)),
                (2, field(Sint, 1, 1)),
            ] {
                let mut colors = [None; 8];
                colors[slot] = target;
                let old = CompileOptions {
                    int_rt_mask: crate::fragment::integer_mask(&colors),
                    ..Default::default()
                };
                let linked = CompileOptions {
                    native_fragment: Some(colors.into()),
                    ..old.clone()
                };
                let ps = CompileRequest::new(b"pixel", None, &linked);
                assert_eq!(
                    ps.cache_key("msc"),
                    CompileRequest::new(b"pixel", None, &old).cache_key("msc")
                );
                assert!(keys.insert(ps.cache_key(ns)));
                assert!(graphics.insert(graphics_group_key(5, ns, &vs, Some(&ps))));
                assert!(mesh.insert(mesh_group_key(5, ns, None, &vs, Some(&ps))));
            }
        }
    }
}
