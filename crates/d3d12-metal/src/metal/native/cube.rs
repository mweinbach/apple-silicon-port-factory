//! A one-cube array bound to a non-array cube sampler has one possible set
//! of faces. Give the native shader a real cube over exactly those faces.
//! D3D does not promise this interpretation of mismatched view dimensions.
//! The guest descriptor stays an array for every other consumer.
use super::{record::Check, tables, Group, GroupKind};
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
    let [fmt, 10, mapping, _, first, levels, face, 1, clamp, _] = w else {
        return None;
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
        ty: MTLTextureType::TypeCubeArray.0,
        mips: (first, levels),
        slices: (face, 6),
        swizzle: views::swizzle(mapping, fmt),
        min_lod_bits: 0,
    })
}

pub(in crate::metal) fn sampled(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && matches!(a.kind, ResourceKind::TextureCube { component: 9 })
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

pub(super) fn eligible(check: &Check) -> bool {
    check.stage == ShaderStage::Compute
        && check.producer == ShaderProducer::NativeDxil
        && sampled(&check.access)
}

pub(super) fn record(
    group: &mut Group,
    checks: &[Check],
    root: u64,
    image: Option<&[u8]>,
) -> Result<u64, String> {
    if !checks.iter().any(eligible) {
        return Ok(root);
    }
    if root == 0 || group.kind != GroupKind::Compute || group.tables.is_some() {
        return Err("invalid native cube dispatch arguments".into());
    }
    // The final heap contents can change after Close. Reserve a private
    // address now, without inspecting a single volatile descriptor.
    let args = tables::Arguments::new(image.ok_or("missing native cube root image")?)?;
    let address = args.address();
    group.tables = Some(args);
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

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
