//! Fragment export checks shared by ordinary, mesh and emulated graphics groups.

use super::{
    check_stage, component, stage, Limits, NativeGraphicsError, Param, Stage, FLOAT,
    MAX_RENDER_TARGETS,
};
use crate::state::{BlendDesc, BlendState};
use dxil_metal::{dxbc::ProgramKind, CompiledShader, ShaderProducer, ShaderStage, StageInfo};

pub(super) fn portable_blend(
    desc: &BlendDesc,
    rtvs: &[u32],
    samples: u32,
) -> Result<BlendState, NativeGraphicsError> {
    super::super::resolve_render_targets_and_blend_with(desc, rtvs, samples, true, |n| {
        n.is_power_of_two() && n <= 32
    })
    .map(|(blend, _, _)| blend)
    .map_err(NativeGraphicsError::Invalid)
}

/// Validate the optional original fragment stage and portable output state without
/// a device or compiler. The group linker must separately check the preceding
/// stage's varyings, group producer, device capabilities and encoder-only state.
pub fn preflight_native_fragment(
    ps: Option<&[u8]>,
    blend_desc: &BlendDesc,
    rtvs: &[u32],
    dsv: u32,
    samples: u32,
    sample_mask: u32,
) -> Result<NativeFragment, NativeGraphicsError> {
    let blend = portable_blend(blend_desc, rtvs, samples)?;
    let mut limits = Limits::default();
    portable_state(blend_desc, &blend, rtvs, dsv, samples, sample_mask, &mut limits)
        .map_err(NativeGraphicsError::Invalid)?;
    let stage = ps
        .map(|b| stage(b, ProgramKind::Pixel, &mut limits))
        .transpose()
        .map_err(NativeGraphicsError::Invalid)?;
    let fragment = NativeFragment::new(stage.as_ref(), rtvs, dsv, &mut limits)
        .map_err(NativeGraphicsError::Invalid)?;
    limits.finish(fragment)
}

/// Checked expectations derived from the original PS signature, including stage absence.
#[derive(Debug)]
pub struct NativeFragment(Option<(ShaderProducer, Targets)>);

impl NativeFragment {
    pub(super) fn new(
        stage: Option<&Stage<'_>>,
        rtvs: &[u32],
        dsv: u32,
        limits: &mut Limits,
    ) -> Result<Self, String> {
        Ok(Self(match stage {
            Some(stage) => {
                Some((stage.producer, fragment_outputs(rtvs, dsv, &stage.outputs, limits)?))
            }
            None => None,
        }))
    }

    /// Validate reflected outputs and producer even on a cache hit, before Metal linking.
    pub fn validate(&self, ps: Option<&CompiledShader>) -> Result<(), String> {
        match (&self.0, ps) {
            (Some((producer, targets)), Some(shader)) => {
                check_stage(shader, ShaderStage::Fragment, *producer)?;
                let StageInfo::Fragment { num_render_targets, rt_index_int, .. } =
                    shader.reflection.info
                else {
                    return Err("fragment shader without fragment reflection".into());
                };
                if num_render_targets != targets.colors.count_ones() as i32
                    || rt_index_int != targets.integers
                {
                    return Err(format!("fragment reflection does not match color outputs (targets={:#x}, integer={:#x})",
                    targets.colors, targets.integers));
                }
            }
            (None, None) => {}
            _ => return Err("missing or unexpected fragment stage".into()),
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
struct Targets {
    colors: u8,
    integers: u8,
}

fn fragment_outputs(
    rtvs: &[u32],
    dsv: u32,
    outputs: &[Param<'_>],
    limits: &mut Limits,
) -> Result<Targets, String> {
    let mut targets = Targets::default();
    for p in outputs {
        if p.matches("SV_Depth", 0)
            && matches!(p.system_value_type, 0 | 65)
            && p.component_type == FLOAT
            && p.mask == 1
            && dsv != 0
        {
            continue;
        }
        if !p.semantic_name.eq_ignore_ascii_case("SV_Target") {
            limits.decline(format!("fragment output {p:?}"));
            continue;
        }
        if !matches!(p.system_value_type, 0 | 64)
            || p.semantic_index >= MAX_RENDER_TARGETS as u32
            || p.register != p.semantic_index
        {
            return Err(format!("invalid fragment output {p:?}"));
        }
        let format = rtvs.get(p.semantic_index as usize).copied().unwrap_or(0);
        if format == 0 {
            limits.decline(format!("unbound SV_Target{}", p.semantic_index));
        } else if component(format) != Some(p.component_type) {
            return Err(format!("incompatible render target {format} for {p:?}"));
        }
        targets.colors |= 1 << p.semantic_index;
        if p.component_type != FLOAT {
            targets.integers |= 1 << p.semantic_index;
        }
    }
    Ok(targets)
}

pub(super) fn portable_state(
    blend_desc: &BlendDesc,
    blend: &BlendState,
    rtvs: &[u32],
    dsv: u32,
    samples: u32,
    sample_mask: u32,
    limits: &mut Limits,
) -> Result<(), String> {
    if samples == 0 || !matches!(dsv, 0 | 20 | 40 | 45 | 55) {
        return Err("invalid sample count or depth/stencil format".into());
    }
    let mask = super::super::prepare::full_sample_mask(samples);
    if sample_mask & mask != mask {
        limits.decline("partial sample mask");
    }
    if blend.alpha_to_coverage || blend.dual_source || !blend.unsupported_logic_ops.is_empty() {
        limits.decline("alpha-to-coverage, dual-source blending or logic operation");
    }
    if !blend.invalid.is_empty() {
        return Err(format!("invalid blend factors {:?}", blend.invalid.as_slice()));
    }
    for (i, &format) in rtvs.iter().enumerate() {
        let rt =
            &blend_desc.RenderTarget[if blend_desc.IndependentBlendEnable == 0 { 0 } else { i }];
        if rt.BlendEnable != 0 && rt.LogicOpEnable != 0 {
            return Err(format!("simultaneous blend and logic operation on render target {i}"));
        }
        if format != 0 && rt.BlendEnable != 0 && !blend.attachments[i].enabled {
            limits.decline(format!("unsupported blend on render target {i}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_only_is_a_checked_absent_stage() {
        let check = preflight_native_fragment(None, &BlendDesc::default(), &[], 40, 4, 15).unwrap();
        check.validate(None).unwrap();
    }

    #[test]
    fn malformed_fragment_wins_over_unsupported_sample_mask() {
        let check = |ps| preflight_native_fragment(ps, &BlendDesc::default(), &[28], 0, 4, 3);
        assert!(matches!(check(None), Err(NativeGraphicsError::Unsupported(_))));
        assert!(matches!(check(Some(b"bad PS")), Err(NativeGraphicsError::Invalid(_))));
    }
}
