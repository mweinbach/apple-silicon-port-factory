//! A texture or sampler can be rebound after compilation and even after
//! command recording. Link only actual ordinary sample operands in the
//! final IR. In particular a gather can set the same sampled bit.
//!
//! In strict native slots, the high texture metadata word identifies the
//! physical format and the mapped border colors. The sampler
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

pub(crate) const LOD_MSL: &str = include_str!(concat!(env!("OUT_DIR"), "/lod.metal"));
pub(super) const LOD_PLANE: &str = include_str!(concat!(env!("OUT_DIR"), "/lod_plane.metal"));
pub(crate) const PACKED_MSL: &str = include_str!(concat!(env!("OUT_DIR"), "/packed.metal"));
pub(crate) const CUBE_MSL: &str = include_str!(concat!(env!("OUT_DIR"), "/cube.metal"));
pub(super) const PACKED_RGB: &str = include_str!(concat!(env!("OUT_DIR"), "/packed_rgb.metal"));
pub(super) const PACKED_AXIS: &str = include_str!(concat!(env!("OUT_DIR"), "/packed_axis.metal"));
pub(super) const PACKED_RGB_AXIS: &str =
    include_str!(concat!(env!("OUT_DIR"), "/packed_rgb_axis.metal"));
pub(super) const PACKED_ZERO_AXIS: &str =
    include_str!(concat!(env!("OUT_DIR"), "/packed_axis_zero.metal"));
pub(super) const PACKED_RGB_ZERO_AXIS: &str =
    include_str!(concat!(env!("OUT_DIR"), "/packed_rgb_axis_zero.metal"));
pub(super) const CUBE_RGB: &str = include_str!(concat!(env!("OUT_DIR"), "/cube_rgb.metal"));
pub(super) const CUBE_CACHED: &str = include_str!(concat!(env!("OUT_DIR"), "/cube_cached.metal"));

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

/// Formats whose decoded taps fit the signed half accumulator. BC6H
/// finishes in binary16 (including SF16's possible negative infinity).
/// Each RGB9E5 component is m * 2^(e-24), m <= 511, e <= 31, also
/// exactly representable in binary16. D3D11.3 §§19.5.13, 19.3.2.
/// Keep the actual typed format in the word. R11G11B10 has its own ABI.
pub fn half_channels(dxgi: u32) -> Option<u8> {
    match dxgi {
        54 => Some(1),
        34 => Some(2),
        67 | 95 | 96 => Some(3),
        10 => Some(4),
        _ => None,
    }
}

/// Encode Metal's four selectors (zero, one, R, G, B, A) after resolving
/// channels absent in the physical view. This applies the SRV mapping to
/// all three border colors, their signed zeros and the empty interval.
pub fn half_image(dxgi: u32, swizzle: [u8; 4]) -> Option<u64> {
    let count = half_channels(dxgi)?;
    let mut word = u64::from(dxgi);
    for (i, channel) in swizzle.into_iter().enumerate() {
        let channel = match channel {
            0..=5 if channel < count + 2 => channel,
            2..=5 => u8::from(channel == 5),
            _ => return None,
        };
        word |= u64::from(channel) << (8 + 3 * i);
    }
    Some(word)
}

pub(super) fn valid_image(a: &ResourceAccess, word: u64) -> bool {
    if word & 255 != PACKED {
        let dxgi = (word & 255) as u32;
        if matches!(dxgi, 95 | 96)
            && matches!(a.kind, Kind::Texture1d { .. } | Kind::Texture1dArray { .. })
        {
            return false;
        }
        let channels = std::array::from_fn(|i| ((word >> (8 + 3 * i)) & 7) as u8);
        return (ordinary(a) || float_cube(a)) && half_image(dxgi, channels) == Some(word);
    }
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
        a.float16_filter = half_sample(a);
    }
}

fn half_sample(a: &ResourceAccess) -> bool {
    (ordinary(a) || float_cube(a)) && a.packed_samplers.as_ref().is_some_and(|s| !s.is_empty())
}

/// Match a freshly reconstructed *use* proof to the library that will
/// execute. An older packed object can consume the same rows without the
/// new arithmetic. Only downgrade the reconstruction, and only for a
/// whole old plan. Submission still checks the actual library per pair.
pub(super) fn match_consumers(source: &mut [ResourceAccess], library: &[ResourceAccess]) -> bool {
    let half = library.iter().any(|a| a.float16_filter);
    let fractional = library.iter().any(|a| a.fractional_lod);
    if fractional && !half {
        return false;
    }
    if !fractional {
        for a in source.iter_mut() {
            a.fractional_lod = false;
            a.float16_filter &= half;
        }
    }
    source == library
}

/// The token importer has already checked its three legal sample
/// shapes. Emit the identical view-relative reads in both frontends.
pub(crate) fn token_fetch(s: &mut String, cube: bool, array: bool, offset: &str, line: bool) {
    let kind = if cube {
        Kind::TextureCube { component: 9 }
    } else if array {
        Kind::Texture2dArray { component: 9 }
    } else {
        Kind::Texture2d { component: 9 }
    };
    let layer = if array {
        ", min(pf_ftou(rint(uv)).z, pf_tex.get_array_size() - 1u)"
    } else {
        ""
    };
    super::texture::shape(kind)
        .expect("token sample shape")
        .packed_fetch(
            s,
            if cube { "uv.xyz" } else { "uv.xy" },
            offset,
            layer,
            line,
            None,
        );
}

/// Append one separately lowered body, omitting unused or local rows.
/// Its sample operands are ordinals in that body's original plan. Never
/// coalesce equal-looking image rows across independently numbered bodies.
pub(crate) fn append(
    out: &mut Vec<ResourceAccess>,
    body: impl IntoIterator<Item = Option<ResourceAccess>>,
) -> Result<()> {
    let first = out.len();
    let mut remap = Vec::new();
    for row in body {
        if let Some(row) = row {
            if row.cube_samplers.is_some()
                || (!row.heap_lod_samplers.is_empty()
                    && row.packed_samplers.as_deref() != Some(&*row.heap_lod_samplers))
            {
                return Err(invalid(
                    "unexpected additional links in a linked shader body",
                ));
            }
            remap.push(u32::try_from(out.len()).ok());
            out.push(row);
        } else {
            remap.push(None);
        }
    }
    for image in &mut out[first..] {
        if let Some(links) = &mut image.packed_samplers {
            for i in links.iter_mut() {
                *i = remap
                    .get(*i as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| invalid("missing linked body sampler"))?;
            }
            // A hull and its patch body each number their own samplers.
            // Preserve the separate, positive floor proof across rebasing.
            if !image.heap_lod_samplers.is_empty() {
                image.heap_lod_samplers = links.clone();
            }
        }
    }
    Ok(())
}

/// Check the complete stage before any root selector narrows a row.
/// A legacy plan grants no permission to use the packed filtering path.
pub(crate) fn contract(rows: &[ResourceAccess]) -> Result<()> {
    let current = rows.iter().any(|a| a.packed_samplers.is_some());
    let half = rows.iter().any(|a| a.float16_filter);
    for a in rows {
        if current && (a.cube_samplers.is_some() || a.packed_samplers.is_some() != image(a)) {
            return Err(invalid("incomplete packed filter image links"));
        }
        if a.float16_filter != (half && half_sample(a)) {
            return Err(invalid("inconsistent float16 filtering proof"));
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

pub(super) fn ordinary_stage(
    stage: crate::ShaderStage,
    reflection: &crate::ShaderReflection,
) -> bool {
    use crate::{ShaderStage as S, StageInfo as I};
    reflection.stage == stage
        && matches!(
            (stage, &reflection.info),
            (S::Compute, I::Compute { .. })
                | (S::Vertex, I::Vertex { .. })
                | (S::Geometry, I::Geometry { .. })
                | (S::Hull, I::Hull { .. })
                | (S::Domain, I::Domain { .. })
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
        .any(|r| r.cube_samplers.is_some() || r.packed_samplers.is_some() || r.float16_filter)
    {
        return Ok(());
    }
    // A linked ray dispatch is a compute kernel with a reserved name
    // and no fixed threadgroup shape. Its global rows are already rebased.
    let dispatch = stage == S::Compute
        && reflection.stage == stage
        && matches!(reflection.info, I::None)
        && reflection.function_name == super::ray::ENTRY;
    if !dispatch && !ordinary_stage(stage, reflection) {
        return Err(invalid("packed filter entry stage mismatch"));
    }
    contract(rows)
}
