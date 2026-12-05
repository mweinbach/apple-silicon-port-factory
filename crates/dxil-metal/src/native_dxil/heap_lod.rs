//! Per-image minima for ordinary samples. A gather can share
//! the exact same access flags as a sample. Prove every handle use on the
//! final IR and retain all sampler selections, even if they often coincide.
use super::{
    bindings::Plan,
    invalid,
    ir::{Op, Shader},
    Binding, ResourceAccess, ResourceKind as Kind, Result, SamplerLod,
};
use crate::{root_signature::flags, DescriptorRangeType as Class, ShaderReflection, ShaderStage};
use std::collections::BTreeSet;

fn selection(a: &ResourceAccess) -> bool {
    let fixed = a.count == Some(1) && a.index_value.is_none() && a.root_index.is_none();
    let bound = match a.binding {
        Binding::Heap { .. } => {
            (a.register, a.space) == (u32::MAX, u32::MAX)
                && a.flags == flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV
        }
        // The renderer can re-express the absolute minimum in a private
        // table only for a fixed image. Samplers keep their original slots.
        Binding::Table { .. } => fixed || a.class == Class::Sampler,
        Binding::StaticSampler { .. } => fixed && a.class == Class::Sampler && a.flags == 0,
        _ => false,
    };
    bound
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
        && selection(a)
        && a.sampled
        && a.sampler_lod == SamplerLod::Unknown
        && a.instruction_clamp.is_none()
}

fn sampler(image: &ResourceAccess, a: &ResourceAccess) -> bool {
    a.class == Class::Sampler
        && a.kind == Kind::Sampler
        && selection(a)
        && !a.sampled
        && a.instruction_clamp == Some(false)
        && match a.sampler_lod {
            SamplerLod::ImplicitGradient
            | SamplerLod::BiasedGradient
            | SamplerLod::DimensionAware => true,
            SamplerLod::Explicit | SamplerLod::Gradient => {
                // Before packed links, a direct image could only prove
                // implicit samples. Preserve that restriction on reload.
                matches!(image.binding, Binding::Table { .. }) || image.packed_samplers.is_some()
            }
            _ => false,
        }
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
            let image = &plan.access[n];
            // Both paths retain all levels. GetDimensions must keep the
            // view mip count and may return ordinary sizes below the floor
            // (D3D11.3 §22.4.14). A query alone supplies no link.
            if operand == 0 && matches!(i.op, Op::Dx { opcode: 72, .. }) {
                continue;
            }
            // All four verified operations use texture::lod::emit. The
            // sampler must also prove absence of instruction minima. Any
            // other consumer, including a gather on this handle, vetoes it.
            let sample = match i.op {
                Op::Dx { opcode: 60, .. } => ir.undef(i.args[9]),
                Op::Dx { opcode: 61, .. } => ir.undef(i.args[10]),
                Op::Dx { opcode: 62, .. } => true,
                Op::Dx { opcode: 63, .. } => ir.undef(i.args[15]),
                _ => false,
            };
            if operand == 0 && sample {
                let s = plan.handles[&i.args[1]];
                if sampler(image, &plan.access[s]) {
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
            a.fractional_lod = !states.is_empty();
            a.heap_lod_samplers = states.into_iter().collect();
        }
    }
}

pub(crate) fn contract(rows: &[ResourceAccess]) -> Result<()> {
    // The new emitter handles every linked image in the stage. Older
    // plans, including ones with the same packed links, have no such bit.
    let fractional = rows.iter().any(|a| a.fractional_lod);
    for a in rows {
        let linked = !a.heap_lod_samplers.is_empty();
        if a.fractional_lod != (fractional && linked)
            || a.fractional_lod
                && (!a.float16_filter
                    || a.packed_samplers.as_deref() != Some(&*a.heap_lod_samplers))
        {
            return Err(invalid("inconsistent fractional resource minimum proof"));
        }
        if !linked {
            continue;
        }
        if !image(a)
            || !a.heap_lod_samplers.windows(2).all(|w| w[0] < w[1])
            || !a
                .heap_lod_samplers
                .iter()
                .all(|&i| rows.get(i as usize).is_some_and(|s| sampler(a, s)))
        {
            return Err(invalid("inconsistent resource minimum links"));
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
    if !rows
        .iter()
        .any(|a| a.fractional_lod || !a.heap_lod_samplers.is_empty())
    {
        return Ok(());
    }
    if !super::packed_filter::ordinary_stage(stage, reflection) {
        return Err(invalid("resource minimum entry stage mismatch"));
    }
    contract(rows)?;
    if stage != ShaderStage::Fragment {
        // No legacy pre-raster or compute library applied image floors.
        // These stages only lower explicit levels and gradients. A stage
        // with line or volume samples marks all samplers DimensionAware.
        for a in rows.iter().filter(|a| !a.heap_lod_samplers.is_empty()) {
            if a.packed_samplers.as_deref() != Some(&*a.heap_lod_samplers)
                || !a.heap_lod_samplers.iter().all(|&i| {
                    matches!(
                        rows[i as usize].sampler_lod,
                        SamplerLod::Explicit | SamplerLod::Gradient | SamplerLod::DimensionAware
                    )
                })
            {
                return Err(invalid("missing explicit resource minimum proof"));
            }
        }
    }
    Ok(())
}
