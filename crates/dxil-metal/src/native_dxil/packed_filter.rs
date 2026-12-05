//! A texture or sampler can be rebound after compilation and even after
//! command recording. Link only actual ordinary sample operands in the
//! final IR. In particular a gather can set the same sampled bit.
//!
//! In strict native slots, the high texture metadata word identifies the
//! physical packed format and the two mapped border colors. The sampler
//! carries addressing, filter and limits. Authenticate these against the
//! final live descriptions. Shared MSC layouts leave the extensions zero.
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
/// Equal linear spatial filters. Legacy cube libraries compare the whole
/// word, current libraries test the low two bits.
pub const LINEAR: u64 = 1;

pub(super) fn float_cube(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && !a.comparison
        && matches!(
            a.kind,
            Kind::TextureCube { component: 9 } | Kind::TextureCubeArray { component: 9 }
        )
}

fn ordinary(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && !a.comparison
        && matches!(
            a.kind,
            Kind::Texture1d { component: 9 }
                | Kind::Texture1dArray { component: 9 }
                | Kind::Texture2d { component: 9 }
                | Kind::Texture2dArray { component: 9 }
                | Kind::Texture3d { component: 9 }
        )
}

/// In the high texture word, bits 8..11 and 12..15 select channels
/// that are one at a black and a white border respectively. The absent
/// alpha is one before the SRV mapping, even for transparent black.
pub fn mapped_image(black: u8, white: u8) -> u64 {
    PACKED | (u64::from(black) << 8) | (u64::from(white) << 12)
}

pub(super) fn valid_image(a: &ResourceAccess, word: u64) -> bool {
    let black = ((word >> 8) & 15) as u8;
    let white = ((word >> 12) & 15) as u8;
    (float_cube(a) && word == PACKED)
        || (ordinary(a) && black & !white == 0 && word == mapped_image(black, white))
}

fn image(a: &ResourceAccess) -> bool {
    // A normalized-only view can share an extended sampler with a
    // packed image. Link it too, so admission checks precisely the
    // states that take its original hardware path.
    a.class == Class::Srv
        && !a.comparison
        && matches!(a.kind.texture_component(), Some(9 | 13 | 14))
        && super::texture::shape(a.kind).is_ok()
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
        a.packed_samplers = rows.map(|s| s.into_iter().collect());
    }
}

/// Check the complete stage before any root selector narrows a row.
/// A legacy plan grants no permission to use the packed filtering path.
pub(crate) fn contract(rows: &[ResourceAccess]) -> Result<()> {
    let current = rows.iter().any(|a| a.packed_samplers.is_some());
    for a in rows {
        if current && (a.cube_samplers.is_some() || a.packed_samplers.is_some() != image(a)) {
            return Err(invalid("incomplete packed filter image links"));
        }
        let Some(links) = a.packed_samplers.as_ref().or(a.cube_samplers.as_ref()) else {
            continue;
        };
        if !image(a)
            || (!current && !float_cube(a))
            || a.write
            || (!a.heap_lod_samplers.is_empty() && a.heap_lod_samplers != *links)
            || !links.windows(2).all(|w| w[0] < w[1])
            || !links
                .iter()
                .all(|&i| rows.get(i as usize).is_some_and(sampler))
        {
            return Err(invalid("inconsistent packed filter sampler links"));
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
    if !rows
        .iter()
        .any(|r| r.cube_samplers.is_some() || r.packed_samplers.is_some())
    {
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
        return Err(invalid("packed filter entry stage mismatch"));
    }
    contract(rows)
}
