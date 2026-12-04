use super::{bad, Error, Reader, StageInfo};
use crate::{FragmentComponent, FragmentDepth, FragmentOutputs, FragmentTarget, FragmentTargets};

pub(super) const OPTIONS_V1: u32 = u32::from_le_bytes(*b"PS01");

pub(super) fn targets(r: &mut Reader<'_>) -> Result<FragmentTargets, Error> {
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

pub(super) fn reflection(r: &mut Reader<'_>) -> Result<StageInfo, Error> {
    let colors = targets(r)?;
    if colors.iter().flatten().any(|t| t.mask == 0) {
        return Err(bad("empty emitted fragment target"));
    }
    let depth = match r.u8()? {
        0 => FragmentDepth::None,
        1 => FragmentDepth::Any,
        2 => FragmentDepth::LessEqual,
        3 => FragmentDepth::GreaterEqual,
        _ => return Err(bad("fragment depth mode")),
    };
    let mut flag = || match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(bad("fragment flag")),
    };
    Ok(StageInfo::LinkedFragment {
        outputs: FragmentOutputs {
            colors,
            depth,
            coverage: flag()?,
        },
        discards: flag()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{get_options, get_reflection, put_options, put_reflection, Writer};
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
        opts.native_fragment = Some(slots);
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
        assert_eq!(reflection(&mut Reader::new(&payload)).unwrap(), info);
        for (i, byte) in [(7, 0), (24, 4), (25, 2), (26, 2)] {
            let mut bad = payload.clone();
            bad[i] = byte;
            assert!(reflection(&mut Reader::new(&bad)).is_err());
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
                    native_fragment: Some(colors),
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
