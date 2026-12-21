//! Fragment export checks shared by ordinary, mesh and emulated graphics groups.

use super::{
    check_stage, stage, Limits, NativeGraphicsError, Stage, FLOAT, MAX_RENDER_TARGETS, UINT,
};
use crate::state::{
    blend,
    fragment::{storage_mask, targets},
    BlendDesc, BlendState, ColorBlend,
};
use dxil_metal::{
    dxbc::ProgramKind, CompiledShader, FragmentComponent, FragmentDepth, FragmentOutputs,
    FragmentTarget, FragmentTargets, ShaderProducer, ShaderStage, StageInfo,
};
use objc2_metal::{MTLBlendFactor as Factor, MTLBlendOperation as Op, MTLColorWriteMask};

pub(super) fn portable_blend(
    desc: &BlendDesc,
    rtvs: &[u32],
    samples: u32,
) -> Result<BlendState, NativeGraphicsError> {
    crate::metal::pipeline::portable_blend_state(desc, rtvs, samples)
        .map_err(NativeGraphicsError::Invalid)
}

/// Validate the optional original fragment stage and portable output state without
/// a device or compiler. The group linker must separately check the preceding
/// stage's varyings, group producer, device capabilities and encoder-only state.
/// Mesh and emulated groups use this entry point. Ordered views also need a
/// primitive order check, available only in `preflight_native_graphics`.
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
    let fragment = NativeFragment::new(
        stage.as_ref(),
        blend_desc,
        &blend,
        rtvs,
        dsv,
        samples,
        sample_mask,
        &mut limits,
    )
    .map_err(NativeGraphicsError::Invalid)?;
    fragment.require_unordered(&mut limits);
    limits.finish(fragment)
}

/// Expectations from the original pixel signature, surviving DXIL stores and
/// merger state. An absent stage also has a distinct contract.
#[derive(Debug)]
pub struct NativeFragment {
    stage: Option<(ShaderProducer, FragmentOutputs)>,
    pub(super) raster_ordered: bool,
}

impl NativeFragment {
    pub(super) fn new(
        stage: Option<&Stage<'_>>,
        blend_desc: &BlendDesc,
        blend: &BlendState,
        rtvs: &[u32],
        dsv: u32,
        samples: u32,
        sample_mask: u32,
        limits: &mut Limits,
    ) -> Result<Self, String> {
        let raster_ordered = stage.is_some_and(|s| s.raster_ordered);
        let partial_mask =
            super::super::prepare::partial_sample_mask(samples, sample_mask).is_some();
        let mut stage = match stage {
            Some(stage) => Some((
                stage.producer,
                fragment_outputs(blend_desc, blend, rtvs, dsv, samples, stage, limits)?,
            )),
            None => None,
        };
        if raster_ordered && samples != 1 {
            limits.decline("raster order requires single-sample pixel coverage");
        }
        if raster_ordered
            && stage.as_ref().is_some_and(|(_, o)| {
                !matches!(o.depth, FragmentDepth::None | FragmentDepth::Any) || o.coverage
            })
        {
            limits.decline("raster order with conservative depth or explicit coverage export");
        }
        if partial_mask {
            if let Some((_, outputs)) = &mut stage {
                outputs.coverage = true;
            }
        }
        Ok(Self {
            stage,
            raster_ordered,
        })
    }

    pub(super) fn require_unordered(&self, limits: &mut Limits) {
        if self.raster_ordered {
            limits.decline("raster order needs an ordinary vertex/fragment primitive order proof");
        }
    }

    /// Validate reflected outputs and producer even on a cache hit, before Metal linking.
    pub fn validate(&self, ps: Option<&CompiledShader>) -> Result<(), String> {
        match (&self.stage, ps) {
            (Some((producer, targets)), Some(shader)) => {
                check_stage(shader, ShaderStage::Fragment, *producer)?;
                if super::ordered_bindings(shader) != self.raster_ordered {
                    return Err("fragment raster order differs from the original DXIL".into());
                }
                let StageInfo::LinkedFragment { outputs, .. } = shader.reflection.info else {
                    return Err("native pixel shader lacks exact linked fragment reflection".into());
                };
                if outputs != *targets {
                    return Err(format!(
                        "fragment reflection does not match linked outputs: got {outputs:?}, expected {targets:?}"
                    ));
                }
            }
            (None, None) => {}
            _ => return Err("missing or unexpected fragment stage".into()),
        }
        Ok(())
    }

    /// Called only after validation. Keep the physical attachment for the
    /// render pass even when this invocation of the PS cannot write it.
    pub(crate) fn linked_colors(
        raster: &CompiledShader,
        ps: Option<&CompiledShader>,
    ) -> Result<Option<FragmentTargets>, String> {
        if !raster.producer.is_native() {
            return Ok(None);
        }
        Ok(Some(match ps.map(|s| &s.reflection.info) {
            Some(StageInfo::LinkedFragment { outputs, .. }) => outputs.colors,
            None => [None; MAX_RENDER_TARGETS],
            _ => return Err("native PS lacks linked fragment reflection".into()),
        }))
    }

    pub(in crate::metal::pipeline::graphics) fn attachment(
        format: u32,
        mut blend: ColorBlend,
        export: Option<FragmentTarget>,
    ) -> ColorBlend {
        if export.is_none() {
            return ColorBlend { write_mask: MTLColorWriteMask::None, ..Default::default() };
        }
        blend.write_mask &= crate::state::write_mask(storage_mask(format));
        blend
    }
}

fn fragment_outputs(
    blend_desc: &BlendDesc,
    blend: &BlendState,
    rtvs: &[u32],
    dsv: u32,
    samples: u32,
    stage: &Stage<'_>,
    limits: &mut Limits,
) -> Result<FragmentOutputs, String> {
    let slots = targets(blend, rtvs);
    let mut outputs = FragmentOutputs::default();
    for p in &stage.outputs {
        let scalar = p.mask == 1 && p.register == u32::MAX;
        let depth = (p.matches("SV_Depth", 0) && matches!(p.system_value_type, 0 | 65))
            || (p.matches("SV_DepthGreaterEqual", 0) && p.system_value_type == 67)
            || (p.matches("SV_DepthLessEqual", 0) && p.system_value_type == 68);
        if depth {
            if outputs.depth != FragmentDepth::None || !scalar || p.component_type != FLOAT {
                return Err(format!("invalid or duplicate fragment depth output {p:?}"));
            }
            outputs.depth = match p.system_value_type {
                67 => FragmentDepth::GreaterEqual,
                68 => FragmentDepth::LessEqual,
                _ => FragmentDepth::Any,
            };
            if p.read_write_mask & 1 != 0 {
                limits.decline("unwritten fragment depth output");
            }
            if dsv == 0 {
                limits.decline("fragment depth output without depth attachment");
            }
            continue;
        }
        if p.matches("SV_Coverage", 0) && p.system_value_type == 66 {
            if outputs.coverage || !scalar || p.component_type != UINT {
                return Err(format!("invalid fragment coverage output {p:?}"));
            }
            outputs.coverage = true;
            if p.read_write_mask & 1 != 0 {
                limits.decline("unwritten fragment coverage output");
            }
            // Alpha-to-coverage requires separate composition with the shader
            // mask (declined by portable_state). Static sample_mask is ANDed
            // into the emitted [[sample_mask]] output.
            if samples == 1 {
                limits.decline("single-sample fragment coverage output");
            }
            continue;
        }
        if !p.semantic_name.eq_ignore_ascii_case("SV_Target") {
            limits.decline(format!("fragment output {p:?}"));
            continue;
        }
        if !matches!(p.system_value_type, 0 | 64)
            || p.semantic_index >= MAX_RENDER_TARGETS as u32
            || p.register != p.semantic_index
            || !matches!(p.mask, 1 | 3 | 7 | 15)
        {
            return Err(format!("invalid fragment output {p:?}"));
        }
        let i = p.semantic_index as usize;
        let format = rtvs.get(i).copied().unwrap_or(0);
        if format == 0 {
            continue;
        }
        let slot =
            slots.colors[i].ok_or_else(|| format!("unsupported render target format {format}"))?;
        let component = match p.component_type {
            FLOAT => FragmentComponent::Float,
            UINT => FragmentComponent::Uint,
            super::SINT => FragmentComponent::Sint,
            _ => return Err(format!("invalid fragment component for {p:?}")),
        };
        if !slots.accepts(i, component) {
            return Err(format!("incompatible render target {format} for {p:?}"));
        }
        let rt =
            &blend_desc.RenderTarget[if blend_desc.IndependentBlendEnable == 0 { 0 } else { i }];
        let a = blend.attachments[i];
        if rt.BlendEnable != 0 && !a.enabled {
            limits.decline(format!("unsupported blend on render target {i}"));
        }
        // The BGRA backing of BGRX has a physical alpha that need not be one.
        if matches!(format, 88 | 93)
            && a.enabled
            && slot.mask != 0
            && !matches!(a.op_rgb, Op::Min | Op::Max)
            && [a.src_rgb, a.dst_rgb].iter().any(|f| {
                matches!(
                    *f,
                    Factor::DestinationAlpha
                        | Factor::OneMinusDestinationAlpha
                        | Factor::SourceAlphaSaturated
                )
            })
        {
            limits.decline(format!("destination alpha blending on BGRX render target {i}"));
        }
        if let Err(reason) =
            slots.link_color(&mut outputs, i, component, p.mask, p.mask & !p.read_write_mask)
        {
            limits.decline(reason);
        }
    }
    if stage.producer == ShaderProducer::NativeDxil && outputs.colors.iter().any(Option::is_some) {
        use dxil_metal::native_dxil::{link_pixel_writes, Error};
        match link_pixel_writes(stage.bytes, &mut outputs) {
            Ok(()) => {}
            Err(Error::Unsupported(reason)) => limits.decline(reason),
            Err(Error::Invalid(reason)) => return Err(reason),
        }
    }
    Ok(outputs)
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
    let _ = sample_mask;
    if blend.alpha_to_coverage || blend.dual_source || !blend.unsupported_logic_ops.is_empty() {
        limits.decline("alpha-to-coverage, dual-source blending or logic operation");
    }
    if !blend.invalid.is_empty() {
        return Err(format!("invalid blend factors {:?}", blend.invalid.as_slice()));
    }
    for (i, &format) in rtvs.iter().enumerate() {
        let rt =
            &blend_desc.RenderTarget[if blend_desc.IndependentBlendEnable == 0 { 0 } else { i }];
        if rt.RenderTargetWriteMask & !15 != 0 {
            return Err(format!("invalid write mask on render target {i}"));
        }
        if rt.BlendEnable != 0 && rt.LogicOpEnable != 0 {
            return Err(format!("simultaneous blend and logic operation on render target {i}"));
        }
        // A broadcast blend can cover an integer slot with no PS declaration.
        // Such a slot is never modified. Check actual exports separately.
        if format != 0
            && rt.BlendEnable != 0
            && !blend.attachments[i].enabled
            && (i == 0 || blend_desc.IndependentBlendEnable != 0)
        {
            limits.decline(format!("unsupported blend on render target {i}"));
        }
        if rt.BlendEnable != 0
            && [rt.SrcBlendAlpha, rt.DestBlendAlpha].iter().any(|f| {
                matches!(
                    *f,
                    blend::SRC_COLOR
                        | blend::INV_SRC_COLOR
                        | blend::DEST_COLOR
                        | blend::INV_DEST_COLOR
                        | blend::SRC1_COLOR
                        | blend::INV_SRC1_COLOR
                )
            })
        {
            return Err(format!("color factor in alpha blend on render target {i}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPORTS: &[u8] =
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/exports.ps.dxil"));

    fn additive() -> BlendDesc {
        let mut d = BlendDesc::default();
        let a = &mut d.RenderTarget[0];
        a.BlendEnable = 1;
        a.SrcBlend = blend::ONE;
        a.DestBlend = blend::ONE;
        a.BlendOp = 1;
        a.SrcBlendAlpha = blend::ONE;
        a.DestBlendAlpha = blend::ZERO;
        a.BlendOpAlpha = 1;
        a.RenderTargetWriteMask = 7;
        d
    }

    #[test]
    fn require_only_lanes_observed_by_storage_or_blending() {
        let check = |d: &BlendDesc| preflight_native_fragment(Some(EXPORTS), d, &[10], 40, 1, !0);
        let mut d = additive();
        let (_, outputs) = check(&d).unwrap().stage.unwrap();
        assert_eq!(
            outputs.colors[0],
            Some(FragmentTarget { component: FragmentComponent::Float, mask: 7, width: 4 })
        );
        assert!(outputs.colors[1..].iter().all(Option::is_none));
        assert_eq!(outputs.unspecified_alpha, 0, "padding is unobservable");
        d.RenderTarget[0].RenderTargetWriteMask = 15;
        assert!(matches!(check(&d), Err(NativeGraphicsError::Unsupported(_))));
        for factor in [blend::SRC_ALPHA, blend::INV_SRC_ALPHA, blend::SRC_ALPHA_SAT] {
            for source in [true, false] {
                d = additive();
                if source {
                    d.RenderTarget[0].SrcBlend = factor;
                } else {
                    d.RenderTarget[0].DestBlend = factor;
                }
                let (_, outputs) = check(&d).unwrap().stage.unwrap();
                assert_eq!(outputs.unspecified_alpha, 1);
                assert_eq!(outputs.colors[0].unwrap().mask, 15);
                d.RenderTarget[0].RenderTargetWriteMask = 15;
                assert!(
                    matches!(check(&d), Err(NativeGraphicsError::Unsupported(_))),
                    "missing stored alpha must not be treated as blend-only"
                );
                d.RenderTarget[0].RenderTargetWriteMask = 0;
                let (_, outputs) = check(&d).unwrap().stage.unwrap();
                assert_eq!(outputs.colors, [None; 8]);
                assert_eq!(outputs.unspecified_alpha, 0);
                d.RenderTarget[0].RenderTargetWriteMask = 7;
                for op in [4, 5] {
                    // MIN/MAX ignore both factors.
                    d.RenderTarget[0].BlendOp = op;
                    assert_eq!(check(&d).unwrap().stage.unwrap().1.unspecified_alpha, 0);
                }
            }
        }
        d = additive();
        d.AlphaToCoverageEnable = 1;
        assert!(matches!(check(&d), Err(NativeGraphicsError::Unsupported(_))));
        d = additive();
        d.RenderTarget[0].SrcBlend = blend::SRC1_COLOR;
        assert!(matches!(check(&d), Err(NativeGraphicsError::Unsupported(_))));
        d = additive();
        d.RenderTarget[0].SrcBlendAlpha = blend::SRC_COLOR;
        assert!(matches!(check(&d), Err(NativeGraphicsError::Invalid(_))));
    }

    #[test]
    fn blend_only_alpha_requires_a_missing_declaration_and_all_stored_lanes() {
        let ps = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/export_pair.ps.dxil"
        ));
        let mut d = additive();
        d.RenderTarget[0].DestBlend = blend::INV_SRC_ALPHA;
        d.RenderTarget[0].RenderTargetWriteMask = 15;
        let check = |formats: &[u32]| preflight_native_fragment(Some(ps), &d, formats, 0, 1, !0);
        let (_, outputs) = check(&[54, 34, 54]).unwrap().stage.unwrap();
        assert_eq!(outputs.unspecified_alpha, 1);
        assert_eq!(outputs.colors[0].unwrap().mask, 9);
        assert_eq!(outputs.colors[1].unwrap().mask, 11);
        assert_eq!(outputs.colors[2], None);
        assert!(matches!(check(&[34]), Err(NativeGraphicsError::Unsupported(_))));
        let mut limits = Limits::default();
        let mut stage = stage(ps, ProgramKind::Pixel, &mut limits).unwrap();
        stage.outputs[1].read_write_mask |= 8;
        let b = portable_blend(&d, &[54, 34], 1).unwrap();
        NativeFragment::new(Some(&stage), &d, &b, &[54, 34], 0, 1, !0, &mut limits).unwrap();
        assert!(matches!(limits.finish(()), Err(NativeGraphicsError::Unsupported(_))));
    }

    #[test]
    fn raw_float_export_requires_exact_r32_uint_and_an_unblended_slot() {
        let check = |d: &BlendDesc, format| {
            preflight_native_fragment(Some(EXPORTS), d, &[0, format], 40, 1, !0)
        };
        let mut d = additive();
        assert!(matches!(check(&d, 42), Err(NativeGraphicsError::Unsupported(_))));
        d.RenderTarget[0].BlendEnable = 0;
        let (_, outputs) = check(&d, 42).unwrap().stage.unwrap();
        assert_eq!(outputs.float_bits_to_uint, 2);
        assert_eq!(
            outputs.colors[1],
            Some(FragmentTarget { component: FragmentComponent::Uint, mask: 1, width: 1 })
        );
        for mask in [1, 0] {
            d.RenderTarget[0].RenderTargetWriteMask = mask;
            for format in [3, 17, 43, 57, 62] {
                assert!(
                    matches!(check(&d, format), Err(NativeGraphicsError::Invalid(_))),
                    "format {format} mask {mask}"
                );
            }
        }
        let (_, outputs) = check(&d, 42).unwrap().stage.unwrap();
        assert_eq!(outputs.float_bits_to_uint, 0);
        assert_eq!(outputs.colors[1], None);
    }

    #[test]
    fn bgrx_padding_is_neither_storage_nor_a_known_destination_alpha() {
        for format in [88, 93] {
            let check = |d: &BlendDesc| {
                preflight_native_fragment(Some(EXPORTS), d, &[format], 40, 1, !0)
            };
            let mut d = additive();
            d.RenderTarget[0].RenderTargetWriteMask = 15;
            let (_, outputs) = check(&d).unwrap().stage.unwrap();
            let export = outputs.colors[0];
            assert_eq!(
                export,
                Some(FragmentTarget { component: FragmentComponent::Float, mask: 7, width: 4 })
            );
            let a = portable_blend(&d, &[format], 1).unwrap().attachments[0];
            let linked = NativeFragment::attachment(format, a, export);
            assert_eq!(linked.write_mask, crate::state::write_mask(7));
            d.RenderTarget[0].DestBlend = blend::DEST_ALPHA;
            assert!(matches!(check(&d), Err(NativeGraphicsError::Unsupported(_))));
            d.RenderTarget[0].BlendOp = 4; // MIN ignores the factor.
            check(&d).unwrap();
        }
    }

    #[test]
    fn holes_and_unused_broadcast_slots_do_not_disable_validation() {
        let check = |d: &BlendDesc, formats: &[u32]| {
            preflight_native_fragment(Some(EXPORTS), d, formats, 40, 1, !0)
        };
        let mut d = additive();
        let (_, outputs) = check(&d, &[0, 41, 0, 42]).unwrap().stage.unwrap();
        assert_eq!(outputs.colors[0], None);
        assert_eq!(
            outputs.colors[1],
            Some(FragmentTarget { component: FragmentComponent::Float, mask: 1, width: 1 })
        );
        assert_eq!(outputs.colors[3], None);
        assert!(matches!(check(&d, &[0, 41, 42]), Err(NativeGraphicsError::Unsupported(_))));
        d.IndependentBlendEnable = 1;
        d.RenderTarget[2].RenderTargetWriteMask = 1;
        check(&d, &[0, 0, 42]).unwrap();
        // Signedness is checked even when the write mask is zero.
        d.RenderTarget[2].RenderTargetWriteMask = 0;
        assert!(matches!(check(&d, &[0, 0, 43]), Err(NativeGraphicsError::Invalid(_))));
        assert!(matches!(check(&d, &[42, 0, 43]), Err(NativeGraphicsError::Invalid(_))));
        assert!(matches!(check(&d, &[0, 0, 0, u32::MAX]), Err(NativeGraphicsError::Invalid(_))));
    }

    #[test]
    fn depth_only_is_a_checked_absent_stage() {
        let check = preflight_native_fragment(None, &BlendDesc::default(), &[], 40, 4, 15).unwrap();
        check.validate(None).unwrap();
    }

    #[test]
    fn partial_sample_mask_sets_coverage_and_allows_absent_stage() {
        let mut d = additive();
        d.RenderTarget[0].RenderTargetWriteMask = 7;
        let frag = preflight_native_fragment(Some(EXPORTS), &d, &[10], 40, 4, 0b0101).unwrap();
        assert!(frag.stage.unwrap().1.coverage);
        let null_frag = preflight_native_fragment(None, &BlendDesc::default(), &[28], 0, 4, 3).unwrap();
        assert!(null_frag.stage.is_none());
        null_frag.validate(None).unwrap();
    }

    #[test]
    fn malformed_fragment_wins_over_unsupported_blend_state() {
        let mut d = BlendDesc::default();
        d.AlphaToCoverageEnable = 1;
        let check = |ps| preflight_native_fragment(ps, &d, &[28], 0, 4, !0);
        assert!(matches!(check(None), Err(NativeGraphicsError::Unsupported(_))));
        assert!(matches!(check(Some(b"bad PS")), Err(NativeGraphicsError::Invalid(_))));
    }
}
