//! A cube and a one-cube array can expose the same six faces. Give each
//! eligible reader its declared Metal type without changing the guest SRV.
//! D3D does not promise this interpretation of mismatched dimensions.
use super::{record::Check, tables::Projection};
use crate::{
    format::{self, support1},
    format_ext::{view_cast_ok, ViewKind},
    metal::{resource::ViewKey, views},
    types::{dim, resource_flags, ResourceDesc},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::MTLTextureType;

// Rebuild the physical key from the *original* SRV. A clamped interval,
// clamped LOD, or overflowing NumCubes must never qualify as one cube.
pub(in crate::metal) fn single_view(d: ResourceDesc, w: [u32; 10]) -> Option<ViewKey> {
    let [fmt, _, mapping, _, first, levels, ..] = w;
    let (ty, face, clamp) = match w {
        // Cube has no face offset or count. Its clamp is in word 6.
        [_, 9, _, _, _, _, clamp, ..] => (MTLTextureType::TypeCube, 0, clamp),
        [_, 10, _, _, _, _, face, 1, clamp, _] => (MTLTextureType::TypeCubeArray, face, clamp),
        _ => return None,
    };
    let levels = if levels == u32::MAX {
        d.mip_levels().checked_sub(first)?
    } else {
        levels
    };
    let need = support1::TEXTURECUBE | support1::SHADER_SAMPLE;
    if d.Dimension != dim::TEXTURE2D
        || d.Width != u64::from(d.Height)
        || d.SampleCount != 1
        || d.Flags & resource_flags::DENY_SHADER_RESOURCE != 0
        || !face.is_multiple_of(6)
        || face.checked_add(6)? > d.array_size()
        || levels == 0
        || first.checked_add(levels)? > d.mip_levels()
        || f32::from_bits(clamp) != 0.
        || !super::views::valid_mapping(mapping)
        || !view_cast_ok(d.Format, fmt, ViewKind::Srv)
        || format::support(fmt).0 & need != need
        || format::info(fmt).is_depth_stencil()
    {
        return None;
    }
    Some(ViewKey {
        format: format::info(fmt).mtl.0,
        ty: ty.0,
        mips: (first, levels),
        slices: (face, 6),
        swizzle: views::swizzle(mapping, fmt),
        min_lod_bits: 0,
    })
}

fn fixed_sample(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && a.read
        && a.sampled
        && !a.texel_load
        && !a.comparison
        && !a.write
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
}

pub(in crate::metal) fn sampled(a: &ResourceAccess) -> bool {
    matches!(a.kind, ResourceKind::TextureCube { component: 9 }) && fixed_sample(a)
}

pub(in crate::metal) fn array_sampled(a: &ResourceAccess) -> bool {
    matches!(a.kind, ResourceKind::TextureCubeArray { component: 9 })
        && fixed_sample(a)
        && a.inactive.is_none()
        && a.mip_guard.is_none()
        && !a.guarded_index()
        && a.indexed_draw.is_none()
}

pub(super) fn projection(check: &Check) -> Option<Projection> {
    if !matches!(
        check.stage,
        ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Fragment
    ) || check.producer != ShaderProducer::NativeDxil
    {
        return None;
    }
    if sampled(&check.access) {
        Some(Projection::Cube)
    } else if array_sampled(&check.access) {
        Some(Projection::CubeArray)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_selects_only_the_first_six_faces_and_uses_its_own_clamp() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 12,
            MipLevels: 6,
            SampleCount: 1,
            Format: 26,
            ..Default::default()
        };
        // Padding and the unused tail of the union are not descriptor fields.
        let w = [26, 9, 0x1688, 77, 1, u32::MAX, 0, 2, 3, 4];
        let key = single_view(d, w).unwrap();
        assert_eq!(key.ty, MTLTextureType::TypeCube.0);
        assert_eq!(key.mips, (1, 5));
        assert_eq!(key.slices, (0, 6));
        for (i, value) in [
            (0, 28),
            (1, 5),
            (2, 0x168f),
            (4, 6),
            (5, 0),
            (5, 6),
            (6, 0.25f32.to_bits()),
            (6, f32::NAN.to_bits()),
        ] {
            let mut bad = w;
            bad[i] = value;
            assert_eq!(single_view(d, bad), None, "{bad:?}");
        }
        assert_eq!(
            single_view(
                ResourceDesc {
                    DepthOrArraySize: 5,
                    ..d
                },
                w
            ),
            None
        );
    }

    #[test]
    fn only_a_complete_unclamped_single_cube_qualifies() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 32,
            Height: 32,
            DepthOrArraySize: 12,
            MipLevels: 6,
            SampleCount: 1,
            Format: 94, // BC6H_TYPELESS
            ..Default::default()
        };
        let w = [95, 10, 0x1688, 0, 1, u32::MAX, 6, 1, 0, 0];
        let key = single_view(d, w).unwrap();
        assert_eq!(key.mips, (1, 5));
        assert_eq!(key.slices, (6, 6));
        for (i, value) in [
            (0, 98),
            (1, 5),
            (2, 0x168f),
            (4, 6),
            (5, 0),
            (5, 6),
            (6, 1),
            (6, 12),
            (6, u32::MAX - 3),
            (7, 0),
            (7, 2),
            (7, 0x8000_0001),
            (8, 0.25f32.to_bits()),
            (8, f32::NAN.to_bits()),
        ] {
            let mut bad = w;
            bad[i] = value;
            assert_eq!(single_view(d, bad), None, "{bad:?}");
        }
        for bad in [
            ResourceDesc { Width: 64, ..d },
            ResourceDesc {
                SampleCount: 4,
                ..d
            },
            ResourceDesc {
                Flags: resource_flags::DENY_SHADER_RESOURCE,
                ..d
            },
        ] {
            assert_eq!(single_view(bad, w), None);
        }
    }
}
