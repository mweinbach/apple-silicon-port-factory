//! Direct heap image minima for ordinary pixel samples. A gather can share
//! the exact same access flags as a sample. Prove every handle use on the
//! final IR and retain all sampler selections, even if they often coincide.
use super::{
    bindings::Plan,
    invalid,
    ir::{Op, Shader},
    Binding, ResourceAccess, ResourceKind as Kind, Result, SamplerLod,
};
use crate::{
    root_signature::flags, DescriptorRangeType as Class, ShaderReflection, ShaderStage, StageInfo,
};
use std::collections::BTreeSet;

fn direct(a: &ResourceAccess) -> bool {
    matches!(a.binding, Binding::Heap { .. })
        && (a.register, a.space) == (u32::MAX, u32::MAX)
        && a.flags == flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV
        && a.read
        && !a.write
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
        && !a.comparison
        && !a.zero_bias
        && !a.texel_load
        && !a.nonuniform
        && !a.guarded_index()
        && a.indexed_draw.is_none()
        && a.inactive.is_none()
        && a.mip_guard.is_none()
}

fn image(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && matches!(
            a.kind,
            Kind::Texture2d { component: 9 } | Kind::Texture2dArray { component: 9 }
        )
        && direct(a)
        && a.sampled
        && a.sampler_lod == SamplerLod::Unknown
        && a.instruction_clamp.is_none()
}

fn sampler(a: &ResourceAccess) -> bool {
    a.class == Class::Sampler
        && a.kind == Kind::Sampler
        && direct(a)
        && !a.sampled
        && a.instruction_clamp == Some(false)
        && matches!(
            a.sampler_lod,
            SamplerLod::ImplicitGradient | SamplerLod::BiasedGradient | SamplerLod::DimensionAware
        )
}

pub(super) fn derive(ir: &Shader, plan: &mut Plan) {
    if !plan.access.iter().any(image) {
        return;
    }
    let mut uses: Vec<_> = plan
        .access
        .iter()
        .map(|a| image(a).then(BTreeSet::new))
        .collect();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        for (operand, id) in i.args.iter().enumerate() {
            let Some(&n) = plan.handles.get(id) else {
                continue;
            };
            let Some(states) = &mut uses[n] else { continue };
            // Verification has checked the signature. Exclude every other
            // consumer, including a second use that has no separate flags.
            if operand == 0 && matches!(i.op, Op::Dx { opcode: 60, .. }) && ir.undef(i.args[9]) {
                let s = plan.handles[&i.args[1]];
                if sampler(&plan.access[s]) {
                    if let Ok(row) = u32::try_from(s) {
                        states.insert(row);
                        continue;
                    }
                }
            }
            uses[n] = None;
        }
    }
    for (a, states) in plan.access.iter_mut().zip(uses) {
        if let Some(states) = states {
            a.heap_lod_samplers = states.into_iter().collect();
        }
    }
}

pub(crate) fn contract(rows: &[ResourceAccess]) -> Result<()> {
    for a in rows.iter().filter(|a| !a.heap_lod_samplers.is_empty()) {
        if !image(a)
            || !a.heap_lod_samplers.windows(2).all(|w| w[0] < w[1])
            || !a
                .heap_lod_samplers
                .iter()
                .all(|&i| rows.get(i as usize).is_some_and(sampler))
        {
            return Err(invalid("inconsistent direct heap resource minimum links"));
        }
    }
    Ok(())
}

/// Check the complete stage before narrowing any selector. Empty lists
/// confer no permission, including when loading a legacy library.
pub fn check_entry(
    stage: ShaderStage,
    reflection: &ShaderReflection,
    rows: &[ResourceAccess],
) -> Result<()> {
    if !rows.iter().any(|a| !a.heap_lod_samplers.is_empty()) {
        return Ok(());
    }
    if stage != ShaderStage::Fragment
        || reflection.stage != stage
        || !matches!(
            reflection.info,
            StageInfo::LinkedFragment { .. }
                | StageInfo::StandaloneFragment { .. }
                | StageInfo::OrderedStandaloneFragment { .. }
                | StageInfo::Fragment { .. }
        )
    {
        return Err(invalid(
            "direct heap resource minima require a fragment entry",
        ));
    }
    contract(rows)
}
