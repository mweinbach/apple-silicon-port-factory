//! A texture or sampler can be rebound after compilation and even after
//! command recording. Link only actual ordinary sample operands in the
//! final IR. In particular a gather can set the same sampled bit.
//!
//! In strict native slots, the high texture metadata word identifies the
//! physical packed cube format and the spare sampler word identifies equal
//! linear spatial filters with representable limits. Authenticate both
//! against the final live descriptions. Shared MSC layouts leave both zero.
use super::{
    bindings::Plan,
    invalid,
    ir::{Op, Shader},
    Binding, ResourceAccess, ResourceKind as Kind, Result, SamplerLod,
};
use crate::DescriptorRangeType as Class;
use std::collections::BTreeSet;

/// DXGI_FORMAT_R11G11B10_FLOAT. The low word remains ResourceMinLODClamp.
pub const PACKED: u64 = 26;
/// In the second word of a sampler, independent of its mip interpolation.
pub const LINEAR: u64 = 1;

pub(super) fn float_cube(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && !a.comparison
        && matches!(
            a.kind,
            Kind::TextureCube { component: 9 } | Kind::TextureCubeArray { component: 9 }
        )
}

fn image(a: &ResourceAccess) -> bool {
    float_cube(a)
        && a.sampled
        && a.read
        && matches!(a.binding, Binding::Table { .. } | Binding::Heap { .. })
}

fn sampler(a: &ResourceAccess) -> bool {
    a.class == Class::Sampler
        && a.kind == Kind::Sampler
        && a.read
        && !a.write
        && !a.comparison
        && a.instruction_clamp.is_some()
        && a.sampler_lod != SamplerLod::Unknown
        && matches!(
            a.binding,
            Binding::Table { .. } | Binding::Heap { .. } | Binding::StaticSampler { .. }
        )
}

pub(super) fn derive(ir: &Shader, plan: &mut Plan) {
    if !plan.access.iter().any(image) {
        return;
    }
    let mut links: Vec<_> = plan
        .access
        .iter()
        .map(|a| image(a).then(BTreeSet::new))
        .collect();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        // Verified Sample, SampleBias, SampleLevel and SampleGrad all pass
        // the first two operands through texture::lod::emit.
        if matches!(
            i.op,
            Op::Dx {
                opcode: 60..=63,
                ..
            }
        ) {
            if let Some(rows) = &mut links[plan.handles[&i.args[0]]] {
                rows.insert(plan.handles[&i.args[1]] as u32);
            }
        }
    }
    for (a, rows) in plan.access.iter_mut().zip(links) {
        a.cube_samplers = rows.map(|s| s.into_iter().collect());
    }
}

/// Check the complete stage before any root selector narrows a row.
/// A legacy plan grants no permission to use the packed filtering path.
pub(crate) fn contract(rows: &[ResourceAccess]) -> Result<()> {
    for a in rows {
        let Some(links) = &a.cube_samplers else {
            continue;
        };
        if !image(a)
            || a.write
            || !links.windows(2).all(|w| w[0] < w[1])
            || !links
                .iter()
                .all(|&i| rows.get(i as usize).is_some_and(sampler))
        {
            return Err(invalid("inconsistent packed cube filter sampler links"));
        }
    }
    Ok(())
}

/// A sampler row is meaningful only inside its own complete entry. Reject
/// mismatched stage records even when two neighboring plans share a layout.
pub fn check_entry(
    stage: crate::ShaderStage,
    reflection: &crate::ShaderReflection,
    rows: &[ResourceAccess],
) -> Result<()> {
    use crate::{ShaderStage as S, StageInfo as I};
    if !rows.iter().any(|r| r.cube_samplers.is_some()) {
        return Ok(());
    }
    if reflection.stage != stage
        || !matches!(
            (stage, &reflection.info),
            (S::Compute, I::Compute { .. })
                | (S::Vertex, I::Vertex { .. })
                | (S::Mesh, I::Mesh { .. })
                | (S::Amplification, I::Amplification { .. })
                | (
                    S::Fragment,
                    I::Fragment { .. }
                        | I::LinkedFragment { .. }
                        | I::StandaloneFragment { .. }
                        | I::OrderedStandaloneFragment { .. }
                )
        )
    {
        return Err(invalid("packed cube filter entry stage mismatch"));
    }
    contract(rows)
}
