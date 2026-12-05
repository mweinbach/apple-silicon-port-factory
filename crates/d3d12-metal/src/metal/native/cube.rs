//! A one-cube array bound to a non-array cube sampler has one possible set
//! of faces. Give the native shader a real cube over exactly those faces.
//! D3D does not promise this interpretation of mismatched view dimensions.
//! The guest descriptor stays an array for every other consumer.
use super::{
    guarded::Shared,
    record::{Check, Source},
    registry::{Pins, Registry},
    Group, GroupKind,
};
use crate::{
    format::{self, support1},
    format_ext::{view_cast_ok, ViewKind},
    metal::{resource::ViewKey, views},
    types::{dim, resource_flags, ResourceDesc},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    runtime::DescriptorTableEntry as Slot,
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::{MTLBuffer, MTLTextureType};
use std::{
    collections::BTreeMap,
    sync::{Arc, Once},
};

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

pub(in crate::metal) struct Arguments {
    original: Box<[u8]>,
    root: Shared,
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
    if root == 0 || group.kind != GroupKind::Compute || group.cubes.is_some() {
        return Err("invalid native cube dispatch arguments".into());
    }
    // The final heap contents can change after Close. Reserve a private
    // address now, without inspecting a single volatile descriptor.
    let original = image.ok_or("missing native cube root image")?;
    let buffer = Shared::new(original.len())?;
    let address = buffer.0.gpuAddress();
    group.cubes = Some(Arc::new(Arguments {
        original: original.into(),
        root: buffer,
    }));
    Ok(address)
}

pub(super) struct Published {
    _args: Arc<Arguments>,
    _tables: Vec<Shared>,
}

// Root byte offset -> relative slot -> exact cube ID. Two root parameters
// can point into the same heap and still need different views.
#[derive(Default)]
pub(super) struct Selection(BTreeMap<u32, BTreeMap<u32, u64>>);

impl Selection {
    pub(super) fn insert(&mut self, binding: Binding, id: u64) -> Result<(), String> {
        let Binding::Table { offset, index } = binding else {
            return Err("a projected cube needs a root table".into());
        };
        if self
            .0
            .entry(offset)
            .or_default()
            .insert(index, id)
            .is_some_and(|old| old != id)
        {
            return Err("conflicting cube views at one table slot".into());
        }
        Ok(())
    }

    pub(super) fn publish(
        self,
        args: &Arc<Arguments>,
        checks: &[Check],
        live: &Registry,
        keep: &mut Pins,
    ) -> Result<(), String> {
        // The exclusive submission claim protects these bytes. Restore the
        // entire original image even on retry after a later group rejected
        // the batch. Its old private tables may already have been released.
        let image = unsafe {
            std::slice::from_raw_parts_mut(
                args.root.0.contents().as_ptr().cast::<u8>(),
                args.original.len(),
            )
        };
        image.copy_from_slice(&args.original);
        let mut tables = Vec::new();
        for (offset, ids) in self.0 {
            let rows = checks.iter().filter(|c| {
                matches!(c.access.binding,
                Binding::Table { offset: o, .. } if o == offset)
            });
            let mut count = 0;
            for c in rows.clone() {
                if c.access.guarded_index() {
                    return Err("cannot copy a guarded indexed range into a cube table".into());
                }
                let span = c
                    .access
                    .descriptor_range(u32::MAX)
                    .map_err(|e| e.to_string())?;
                if !eligible(c) && ids.range(span.clone()).next().is_some() {
                    return Err(
                        "another shader access requires the original cube-array slot".into(),
                    );
                }
                count = count.max(span.end);
            }
            let copy = Shared::new(count as usize * size_of::<Slot>())?;
            let dst = copy.0.contents().as_ptr().cast::<Slot>();
            // Still under the registry read lock. Copy only slots actually
            // admitted above. Holes between ranges can be concurrently
            // modified, so a memcpy of the entire table would be incorrect.
            for c in rows {
                let Source::Table { heap, table } = c.source else {
                    return Err("missing original cube table".into());
                };
                for (i, _, mut slot) in
                    live.slots(heap, table, &c.access, c.required_slots, keep)?
                {
                    if let Some(&id) = ids.get(&i) {
                        slot.texture_view_id = id;
                    }
                    if i >= count {
                        return Err("cube table index outside the admitted ranges".into());
                    }
                    // Fresh exclusive shared allocation with room for count slots.
                    unsafe { dst.add(i as usize).write(slot) };
                }
            }
            let at = offset as usize;
            image
                .get_mut(at..at + 8)
                .ok_or("cube table outside root image")?
                .copy_from_slice(&copy.0.gpuAddress().to_le_bytes());
            tables.push(copy);
        }
        if !tables.is_empty() {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| log::warn!(target: "d3d",
                "native compute uses an exact six-face Metal cube for a one-cube array SRV. D3D does not guarantee this dimension mismatch"));
        }
        keep.cubes.push(Published {
            _args: args.clone(),
            _tables: tables,
        });
        Ok(())
    }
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
