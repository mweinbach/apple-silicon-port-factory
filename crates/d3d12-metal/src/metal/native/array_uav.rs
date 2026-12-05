//! Interpret a single 2D UAV as a one-layer array at a fixed DXIL slot.
//! D3D diagnoses this dimension mismatch. The shader still addresses a
//! real array, including out-of-range layers and device-coherent accesses.
use super::{aliases::Mode, record::Check, registry::Generation};
use crate::{
    format::{self, support1},
    format_ext::{view_cast_ok, ViewKind},
    metal::resource::{ViewKey, SWIZZLE_IDENTITY},
    types::{dim, resource_flags, ResourceDesc},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::MTLTextureType;
use std::collections::HashMap;

// A constant selection inside a descriptor array also names one exact
// register. Do not extrapolate from a runtime index or a dispatch size.
pub(in crate::metal) fn fixed(a: &ResourceAccess) -> bool {
    a.class == Class::Uav
        && matches!(a.kind, ResourceKind::Texture2dArray { .. })
        && matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && (a.read || a.write)
        && !a.sampled
        && !a.comparison
        && !a.atomic
        && !a.counter
        && !a.raster_ordered
}

pub(super) fn eligible(c: &Check) -> bool {
    c.producer == ShaderProducer::NativeDxil && c.stage == ShaderStage::Compute && fixed(&c.access)
}

// Source-side candidate only. A capture cannot vouch for the execution
// device, the final managed slot, or the Metal view copied into that slot.
pub(in crate::metal) fn rg8(dxgi: u32, a: &ResourceAccess) -> bool {
    dxgi == 49
        && fixed(a)
        && matches!(a.kind, ResourceKind::Texture2dArray { component: 9 | 14 })
        && (a.texel_load || a.write)
}

// The shader loads one opaque texture ID through the same root table.
// Both accesses must already use read_write and agree on the texel type.
// The ordinary store has group scope in both languages. Device visibility
// still requires coherent accesses and synchronization. Never infer a
// publication edge from a shared ID, a ticket or the dispatch dimensions.
pub(in crate::metal) fn shared_key(a: &ResourceAccess, read_write: bool) -> Option<(u32, u32)> {
    let Binding::Table { offset, .. } = a.binding else {
        return None;
    };
    (fixed(a) && read_write && (a.globally_coherent || (a.write && !a.read)))
        .then(|| (offset, a.kind.texture_component().unwrap()))
}

// Qualify every use of the actual pool ID before combining modes. A
// pairwise exception in the interval sweep could hide an incompatible
// third access behind an equal or longer span.
#[derive(Default)]
pub(super) struct Shared {
    images: HashMap<u64, Option<(Generation, u32, u32)>>,
}

impl Shared {
    pub(super) fn note(&mut self, c: &Check, id: u64, exact: Option<Generation>) {
        let key = exact.and_then(|g| {
            if !eligible(c) {
                return None;
            }
            shared_key(&c.access, c.needs_read_write).map(|(table, ty)| (g, table, ty))
        });
        let previous = self.images.entry(id).or_insert(key);
        if *previous != key {
            *previous = None;
        }
    }

    pub(super) fn mode(&self, mode: Mode) -> Mode {
        match mode {
            Mode::CoherentTexture(id) if matches!(self.images.get(&id), Some(Some(_))) => {
                Mode::TextureUav(id, ShaderStage::Compute)
            }
            Mode::ArrayReadWrite(id, _) if matches!(self.images.get(&id), Some(Some(_))) => {
                Mode::ArrayReadWrite(id, None)
            }
            _ => mode,
        }
    }
}

// Check the meaningful fields of an explicit null. No texture is
// created. Only a store can use the 2D interpretation here, and the
// native null check discards it regardless of coordinates.
pub(in crate::metal) fn null_matches(w: [u32; 6], a: &ResourceAccess) -> bool {
    let [dxgi, dimension, mip, first, count, plane] = w;
    let shape = match dimension {
        4 => first == 0 && a.write && !a.read && !a.globally_coherent,
        5 => {
            plane == 0 && first < 2048 && (count == u32::MAX || (1..=2048 - first).contains(&count))
        }
        _ => false,
    };
    let (support, extra) = format::support(dxgi);
    let need = support1::TEXTURE2D | support1::TYPED_UNORDERED_ACCESS_VIEW;
    shape
        && fixed(a)
        && mip < 15
        && view_cast_ok(dxgi, dxgi, ViewKind::Uav)
        && format::info(dxgi).planes == 1
        && support & need == need
        && (!a.write || extra & format::support2::UAV_TYPED_STORE != 0)
        && (!a.texel_load || extra & format::support2::UAV_TYPED_LOAD != 0 || rg8(dxgi, a))
        && super::validate::check_component(a.kind.texture_component().unwrap(), dxgi).is_ok()
}

// Reconstruct the source independently of the Metal descriptor. Unused
// union bytes do not belong to D3D12_TEX2D_UAV. A default UAV selects mip 0.
pub(in crate::metal) fn view_key(
    d: ResourceDesc,
    words: Option<[u32; 6]>,
) -> Option<(u32, ViewKey)> {
    let layers = d.array_size();
    let default = if layers == 1 { 4 } else { 5 };
    let [fmt, dimension, mip, first, count, plane] =
        words.unwrap_or([d.Format, default, 0, 0, layers, 0]);
    let (ty, slices) = match dimension {
        4 if layers == 1 && first == 0 => (MTLTextureType::Type2D, (0, 1)),
        5 if plane == 0 && first < layers && (1..=layers - first).contains(&count) => {
            (MTLTextureType::Type2DArray, (first, count))
        }
        _ => return None,
    };
    let dxgi = if fmt == 0 { d.Format } else { fmt };
    let need = support1::TEXTURE2D | support1::TYPED_UNORDERED_ACCESS_VIEW;
    if d.Dimension != dim::TEXTURE2D
        || d.DepthOrArraySize == 0
        || d.SampleCount != 1
        || d.SampleQuality != 0
        || d.Flags & resource_flags::ALLOW_UNORDERED_ACCESS == 0
        || d.Flags & resource_flags::ALLOW_DEPTH_STENCIL != 0
        || mip >= d.mip_levels()
        || !view_cast_ok(d.Format, dxgi, ViewKind::Uav)
        || format::info(dxgi).planes != 1
        || format::support(dxgi).0 & need != need
    {
        return None;
    }
    Some((
        dxgi,
        ViewKey {
            format: format::info(dxgi).mtl.0,
            ty: ty.0,
            mips: (mip, 1),
            slices,
            swizzle: SWIZZLE_IDENTITY,
            min_lod_bits: 0,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_one_color_image_and_an_exact_writable_mip() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 16,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 5,
            SampleCount: 1,
            Format: 10,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let (fmt, key) = view_key(d, None).unwrap();
        assert_eq!(fmt, 10);
        assert_eq!(key.mips, (0, 1));
        assert_eq!(view_key(d, Some([0, 4, 0, 0, 123, 456])), Some((fmt, key)));
        let typed = Some([10, 4, 4, 0, 0, 0]);
        let family = ResourceDesc { Format: 9, ..d };
        assert_eq!(view_key(family, typed).unwrap().1.mips, (4, 1));
        assert_eq!(view_key(family, None), None);
        for w in [[10, 5, 0, 0], [10, 4, 5, 0], [10, 4, 0, 1], [41, 4, 0, 0]] {
            assert_eq!(view_key(d, Some([w[0], w[1], w[2], w[3], 0, 0])), None);
        }
        let two = ResourceDesc {
            DepthOrArraySize: 2,
            ..d
        };
        assert_eq!(view_key(two, typed), None);
        assert_eq!(view_key(two, None).unwrap().1.slices, (0, 2));
        assert_eq!(
            view_key(two, Some([10, 5, 4, 1, 1, 0])).unwrap().1.slices,
            (1, 1)
        );
        assert_eq!(view_key(two, Some([10, 5, 4, 1, 2, 0])), None);
        for bad in [
            ResourceDesc {
                Dimension: dim::TEXTURE1D,
                ..d
            },
            ResourceDesc {
                DepthOrArraySize: 0,
                ..d
            },
            ResourceDesc {
                SampleCount: 4,
                ..d
            },
            ResourceDesc {
                SampleQuality: 1,
                ..d
            },
            ResourceDesc { Flags: 0, ..d },
            ResourceDesc { Format: 40, ..d },
            ResourceDesc { Format: 29, ..d },
        ] {
            assert_eq!(view_key(bad, None), None);
        }
    }
}
