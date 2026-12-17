//! A 2D/array SRV mismatch has no portable D3D result. For a single
//! selected image, give a fixed reader the Metal type it declares. An
//! array reader keeps its layer coordinate and a 2D reader sees exactly
//! the selected slice at every visible mip.
use super::{record::Check, tables::Projection};
use crate::{
    format::{self, support1},
    format_ext::{view_cast_ok, ViewKind},
    metal::views::swizzle,
    types::{dim, resource_flags, ResourceDesc},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};

pub(super) fn fixed_read(a: &ResourceAccess) -> bool {
    // A guarded dimension mismatch still needs the existing proof
    // that the read is inactive before any shader effects.
    a.inactive.is_none()
        && a.class == Class::Srv
        && matches!(
            a.kind,
            ResourceKind::Texture2d { .. } | ResourceKind::Texture2dArray { .. }
        )
        && matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && !a.guarded_index()
        && a.indexed_draw.is_none()
        && a.read
        && (a.texel_load || a.sampled)
        && !a.comparison
        && !a.write
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
}

pub(super) fn projection(c: &Check) -> Option<Projection> {
    if c.producer != ShaderProducer::NativeDxil
        || !matches!(
            c.stage,
            ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Fragment
        )
        || !fixed_read(&c.access)
    {
        return None;
    }
    match c.access.kind {
        ResourceKind::Texture2d { .. } => Some(Projection::Image),
        ResourceKind::Texture2dArray { .. } => Some(Projection::Array),
        _ => None,
    }
}

// The vertex array interpretation uses the ordinary zero-minimum sibling.
// Keep the separate clamped sample contract and matching array views unchanged.
pub(super) fn clamped_projection(c: &Check) -> Option<Projection> {
    projection(c).filter(|p| c.stage != ShaderStage::Vertex || *p != Projection::Array)
}

pub(in crate::metal) fn readable(a: &ResourceAccess, dxgi: u32) -> bool {
    fixed_read(a) && sample_supported(a, dxgi)
}

fn sample_supported(a: &ResourceAccess, dxgi: u32) -> bool {
    !a.sampled || format::support(dxgi).0 & support1::SHADER_SAMPLE != 0
}

pub(super) fn compatible(c: &Check, dxgi: u32) -> Option<Projection> {
    projection(c).filter(|_| sample_supported(&c.access, dxgi))
}

// Check the original D3D description before accepting a physical 2D
// publication. In particular, a one-row emulated 1D texture and the
// first slice of a larger allocation cannot supply this proof.
pub(in crate::metal) fn mapping(
    d: ResourceDesc,
    desc: Option<&[u8; 40]>,
    dxgi: u32,
    mips: (u32, u32),
) -> Option<u32> {
    color_mapping(d, desc, dxgi, mips, None, 0)
}

// A clamped sample has a separate submission proof. Authenticate the
// exact bits and the original 2D or array interval here, before discarding
// the D3D description. The ordinary projection still requires zero.
pub(in crate::metal) fn color_mapping(
    d: ResourceDesc,
    desc: Option<&[u8; 40]>,
    dxgi: u32,
    mips: (u32, u32),
    array: Option<(u32, u32)>,
    clamp_bits: u32,
) -> Option<u32> {
    let shape = array.map_or(Shape::Image, Shape::Array);
    checked_mapping(d, desc, dxgi, mips, shape, clamp_bits)
}

// A Texture2D SRV names plane zero and has no array selector. On an
// array-backed allocation its explicit view reads just the first slice.
// This is a same-type proof, never permission to project a sibling.
pub(super) fn clamped_first_slice(
    d: ResourceDesc,
    desc: &[u8; 40],
    dxgi: u32,
    mips: (u32, u32),
    clamp_bits: u32,
) -> Option<u32> {
    let floor = f32::from_bits(clamp_bits);
    if !floor.is_finite() || floor <= 0. {
        return None;
    }
    checked_mapping(d, Some(desc), dxgi, mips, Shape::FirstSlice, clamp_bits)
}

#[derive(Clone, Copy)]
enum Shape {
    Image,
    FirstSlice,
    Array((u32, u32)),
}

fn checked_mapping(
    d: ResourceDesc,
    desc: Option<&[u8; 40]>,
    dxgi: u32,
    mips: (u32, u32),
    shape: Shape,
    clamp_bits: u32,
) -> Option<u32> {
    let need = support1::TEXTURE2D | support1::SHADER_LOAD;
    let info = format::info(dxgi);
    let valid_shape = match shape {
        Shape::Image => d.DepthOrArraySize == 1,
        Shape::FirstSlice => d.DepthOrArraySize > 1,
        Shape::Array((first, count)) => {
            count != 0
                && first
                    .checked_add(count)
                    .is_some_and(|n| n <= d.array_size())
        }
    };
    if d.Dimension != dim::TEXTURE2D
        || !valid_shape
        || d.SampleCount != 1
        || d.Flags & resource_flags::DENY_SHADER_RESOURCE != 0
        || !view_cast_ok(d.Format, dxgi, ViewKind::Srv)
        || info.planes != 1
        || info.is_depth_stencil()
        || format::support(dxgi).0 & need != need
    {
        return None;
    }
    let mapping = if let Some(raw) = desc {
        let words =
            std::array::from_fn(|i| u32::from_le_bytes(raw[4 * i..4 * i + 4].try_into().unwrap()));
        let (fmt, mapping, first, count, clamp) = match (shape, words) {
            (
                Shape::Image | Shape::FirstSlice,
                [fmt, 4, mapping, _, first, count, 0, clamp, _, _],
            ) => (fmt, mapping, first, count, clamp),
            (Shape::Array(slices), [fmt, 5, mapping, _, first, count, start, len, 0, clamp])
                if (start, len) == slices =>
            {
                (fmt, mapping, first, count, clamp)
            }
            _ => return None,
        };
        let remaining = d.mip_levels().checked_sub(first)?;
        let count = if count == u32::MAX { remaining } else { count };
        if (if fmt == 0 { d.Format } else { fmt }) != dxgi
            || !super::views::valid_mapping(mapping)
            || f32::from_bits(clamp) != f32::from_bits(clamp_bits)
            || count == 0
            || count > remaining
            || (first, count) != mips
        {
            return None;
        }
        mapping
    } else {
        if !matches!(shape, Shape::Image)
            || clamp_bits != 0
            || dxgi != d.Format
            || mips != (0, d.mip_levels())
        {
            return None;
        }
        0x1688
    };
    Some(swizzle(mapping, dxgi))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::resource::SWIZZLE_IDENTITY;

    #[test]
    fn selected_image_checks_the_typed_view_and_absolute_subresources() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 16,
            Height: 8,
            DepthOrArraySize: 4,
            MipLevels: 4,
            SampleCount: 1,
            Format: 27, // R8G8B8A8_TYPELESS
            ..Default::default()
        };
        let words = [29u32, 5, 0x160a, 0, 1, u32::MAX, 3, 1, 0, 0];
        let raw = std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
        let check =
            |d, format, mips, slices| color_mapping(d, Some(&raw), format, mips, Some(slices), 0);
        assert_eq!(check(d, 29, (1, 3), (3, 1)), Some(swizzle(0x160a, 29)));
        assert_eq!(check(d, 28, (1, 3), (3, 1)), None); // linear sibling
        assert_eq!(check(d, 29, (0, 3), (3, 1)), None);
        assert_eq!(check(d, 29, (1, 3), (0, 1)), None);
        let shorter = ResourceDesc {
            DepthOrArraySize: 3,
            ..d
        };
        assert_eq!(check(shorter, 29, (1, 3), (3, 1)), None);
        assert_eq!(color_mapping(d, None, 29, (1, 3), Some((3, 1)), 0), None);
    }

    #[test]
    fn clamped_array_authenticates_both_ranges_plane_and_floor() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 3,
            MipLevels: 7,
            SampleCount: 1,
            Format: 72,
            ..Default::default()
        };
        let floor = 4f32.to_bits();
        let words = [72, 5, 0x1688, 0, 2, u32::MAX, 1, 2, 0, floor];
        let check = |w: [u32; 10]| {
            let raw = std::array::from_fn(|i| w[i / 4].to_le_bytes()[i % 4]);
            color_mapping(d, Some(&raw), 72, (2, 5), Some((1, 2)), floor)
        };
        assert_eq!(check(words), Some(SWIZZLE_IDENTITY));
        for (i, value) in [(1, 4), (4, 1), (5, 6), (6, 0), (7, 3), (8, 1), (9, 0)] {
            let mut bad = words;
            bad[i] = value;
            assert_eq!(check(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn clamped_first_slice_is_not_an_array_projection() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 4096,
            Height: 4096,
            DepthOrArraySize: 3,
            MipLevels: 10,
            SampleCount: 1,
            Format: 72,
            ..Default::default()
        };
        let floor = 4f32.to_bits();
        let words = [72, 4, 0x1688, 0, 0, 10, 0, floor, 0, 0];
        let raw = |w: [u32; 10]| std::array::from_fn(|i| w[i / 4].to_le_bytes()[i % 4]);
        let check = |d, w| clamped_first_slice(d, &raw(w), 72, (0, 10), floor);
        assert_eq!(check(d, words), Some(SWIZZLE_IDENTITY));
        assert_eq!(
            color_mapping(d, Some(&raw(words)), 72, (0, 10), None, floor),
            None
        );
        for (i, x) in [(0, 80), (1, 5), (2, 0x168f), (4, 1), (5, 9), (6, 1), (7, 0)] {
            let mut bad = words;
            bad[i] = x;
            assert_eq!(check(d, bad), None, "{bad:?}");
        }
        for desc in [
            ResourceDesc {
                DepthOrArraySize: 1,
                ..d
            },
            ResourceDesc {
                Dimension: dim::TEXTURE1D,
                ..d
            },
            ResourceDesc {
                SampleCount: 4,
                ..d
            },
            ResourceDesc {
                Flags: resource_flags::DENY_SHADER_RESOURCE,
                ..d
            },
        ] {
            assert_eq!(check(desc, words), None);
        }
        for value in [0., -0., -1., f32::NAN, f32::INFINITY] {
            let mut bad = words;
            bad[7] = value.to_bits();
            assert_eq!(clamped_first_slice(d, &raw(bad), 72, (0, 10), bad[7]), None);
        }
    }

    #[test]
    fn only_an_exact_color_image_can_supply_an_array_view() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 4,
            DepthOrArraySize: 1,
            MipLevels: 4,
            SampleCount: 1,
            Format: 42,
            ..Default::default()
        };
        assert_eq!(mapping(d, None, 42, (0, 4)), Some(SWIZZLE_IDENTITY));
        assert_eq!(mapping(d, None, 42, (0, 1)), None);
        let w = [42, 4, 0x1688, 0, 1, u32::MAX, 0, 0, 0, 0];
        let raw = |words: [u32; 10]| std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
        let typeless = ResourceDesc { Format: 39, ..d };
        assert_eq!(
            mapping(typeless, Some(&raw(w)), 42, (1, 3)),
            Some(SWIZZLE_IDENTITY)
        );
        assert_eq!(mapping(typeless, None, 39, (0, 4)), None);
        for (i, value) in [
            (0, 41),
            (1, 5),
            (2, 0x168f),
            (4, 0),
            (4, u32::MAX),
            (5, 0),
            (5, 1),
            (5, 4),
            (6, 1),
            (7, 1f32.to_bits()),
            (7, f32::NAN.to_bits()),
        ] {
            let mut bad = w;
            bad[i] = value;
            assert_eq!(mapping(d, Some(&raw(bad)), 42, (1, 3)), None, "{bad:?}");
        }
        for bad in [
            ResourceDesc {
                Dimension: dim::TEXTURE1D,
                Height: 1,
                ..d
            },
            ResourceDesc {
                DepthOrArraySize: 2,
                ..d
            },
            ResourceDesc {
                SampleCount: 4,
                ..d
            },
            ResourceDesc {
                Flags: resource_flags::DENY_SHADER_RESOURCE,
                ..d
            },
            ResourceDesc { Format: 28, ..d },
        ] {
            assert_eq!(mapping(bad, Some(&raw(w)), 42, (1, 3)), None);
        }
    }
}
