//! Project the exact final view onto one mip or a compatible type. Cache siblings
//! with that publication. Its allocation lease pins every view and pool slot.
use super::super::tables::Projection;
use super::{device, view_pool, MtlTexture, Pins};
use crate::metal::resource::{mtl_tex_id, unpack_swizzle, ViewKey};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSRange;
use objc2_metal::{
    MTLAllocation, MTLDevice, MTLPixelFormat as Format, MTLTexture, MTLTextureType as Ty,
    MTLTextureUsage,
};

pub(super) struct View {
    format: Format,
    ty: Ty,
    levels: NSRange,
    slices: NSRange,
    pooled: view_pool::PooledView,
    view: Retained<MtlTexture>,
    // Only a successful retype validates this full source description and
    // requested usage. Another path can create the same sibling.
    retype: Option<(ViewKey, Projection)>,
}

impl Drop for View {
    fn drop(&mut self) {
        if let Some(d) = device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.view));
        }
        // Only checked native commands can reach this private slot. They
        // pin its owner through completion, including asynchronous commits.
        view_pool::release_completed(self.pooled.slot);
    }
}

// minLOD is optional before Metal 4.1. Check the retained object, including
// the case where a view request fell back to a texture without a floor.
fn hardware_minimum(source: &MtlTexture) -> f32 {
    let getter: objc2::runtime::Bool =
        unsafe { objc2::msg_send![source, respondsToSelector: objc2::sel!(minLOD)] };
    if getter.as_bool() {
        unsafe { objc2::msg_send![source, minLOD] }
    } else {
        0.
    }
}

// An identical integral hardware minimum is redundant. A fractional
// one could clamp the lower tap a second time after the shader split.
fn compatible_minimum(hardware: f32, requested: u32) -> bool {
    hardware == 0. || (hardware.to_bits() == requested && hardware.fract() == 0.)
}

impl Pins {
    pub(in crate::metal::native) fn sample_line(
        &self,
        owner: usize,
        id: u64,
        expected: ViewKey,
    ) -> Result<u64, String> {
        let usage = MTLTextureUsage::ShaderRead;
        // Verify the whole source. Request just its first *visible* layer
        // from the parent, keeping the original mip origin and swizzle.
        self.sibling(
            owner,
            id,
            (expected.mips, (expected.slices.0, 1)),
            usage,
            None,
            |source| {
                if source.textureType() != Ty::Type2DArray
                    || source.textureType().0 != expected.ty
                    || source.pixelFormat().0 != expected.format
                    || source.arrayLength() != expected.slices.1 as usize
                    || source.sampleCount() != 1
                    || source.swizzle() != unpack_swizzle(expected.swizzle)
                    || expected.min_lod_bits != 0
                    || !source.usage().contains(usage)
                {
                    return Err("Metal view differs from the sampled line source".into());
                }
                if hardware_minimum(source) != 0. {
                    return Err("unexpected hardware minimum on sampled line source".into());
                }
                let (first, count) = expected.mips;
                Ok(Some((
                    source.pixelFormat(),
                    Ty::Type2D,
                    NSRange::new(first as usize, count as usize),
                )))
            },
        )
    }

    pub(in crate::metal::native) fn project(
        &self,
        owner: usize,
        id: u64,
        mips: (u32, u32),
        slices: (u32, u32),
        relative: u32,
    ) -> Result<u64, String> {
        if relative >= mips.1 {
            return Err("projected mip outside the source view".into());
        }
        self.sibling(
            owner,
            id,
            (mips, slices),
            MTLTextureUsage::ShaderRead,
            None,
            |source| {
                if source.arrayLength() != slices.1 as usize {
                    return Err("mip source differs from the checked SRV slice range".into());
                }
                Ok(Some((
                    source.pixelFormat(),
                    source.textureType(),
                    NSRange::new((mips.0 + relative) as usize, 1),
                )))
            },
        )
    }

    pub(in crate::metal::native) fn retype(
        &self,
        owner: usize,
        id: u64,
        expected: ViewKey,
        projection: Projection,
    ) -> Result<u64, String> {
        let mut usage = MTLTextureUsage::ShaderRead;
        if projection == Projection::ArrayUav {
            if expected.mips.1 != 1 {
                return Err("projected UAV must select a single mip".into());
            }
            usage |= MTLTextureUsage::ShaderWrite;
        }
        let key = Some((expected, projection));
        let range = (expected.mips, expected.slices);
        self.sibling(owner, id, range, usage, key, |source| {
            let ty = source.textureType();
            // Metal arrayLength counts cubes. The view creation API and
            // parentRelativeSlice count faces for both cube types.
            let (format, target) = match (projection, ty, expected.slices) {
                (Projection::Cube, Ty::TypeCubeArray, (_, 6))
                    if source.width() == source.height() =>
                {
                    (source.pixelFormat(), Ty::TypeCube)
                }
                (Projection::CubeArray, Ty::TypeCube, (0, 6))
                    if source.width() == source.height() =>
                {
                    (source.pixelFormat(), Ty::TypeCubeArray)
                }
                (Projection::Array | Projection::ArrayUav, Ty::Type2D, (0, 1)) => {
                    (source.pixelFormat(), Ty::Type2DArray)
                }
                (Projection::Image, Ty::Type2DArray, (_, 1)) => (source.pixelFormat(), Ty::Type2D),
                (Projection::Float(_), Ty::Type2D, (0, 1))
                    if source.pixelFormat() == Format::R32Uint && expected.mips == (0, 1) =>
                {
                    (Format::R32Float, Ty::Type2D)
                }
                _ => return Err("invalid texture projection shape".into()),
            };
            if ty.0 != expected.ty
                || source.arrayLength() != 1
                || source.sampleCount() != 1
                || source.pixelFormat().0 != expected.format
                || source.swizzle() != unpack_swizzle(expected.swizzle)
                || f32::from_bits(expected.min_lod_bits) != 0.
                || !source.usage().contains(usage)
            {
                return Err("Metal view differs from the projection source".into());
            }
            let (first, count) = expected.mips;
            Ok(Some((
                format,
                target,
                NSRange::new(first as usize, count as usize),
            )))
        })
    }

    // Only the fixed table path can ask for a different texture type.
    pub(in crate::metal::native) fn sampled_view(
        &self,
        owner: usize,
        id: u64,
        expected: ViewKey,
        requested: Ty,
    ) -> Result<u64, String> {
        let usage = MTLTextureUsage::ShaderRead;
        let range = (expected.mips, expected.slices);
        self.sibling(owner, id, range, usage, None, |source| {
            if source.textureType().0 != expected.ty
                || source.pixelFormat().0 != expected.format
                || source.arrayLength() != expected.slices.1 as usize
                || source.sampleCount() != 1
                || source.swizzle() != unpack_swizzle(expected.swizzle)
                || !source.usage().contains(usage)
            {
                return Err("Metal view differs from the clamped SRV".into());
            }
            if !compatible_minimum(hardware_minimum(source), expected.min_lod_bits) {
                return Err("unexpected hardware minimum on clamped SRV".into());
            }
            match (source.textureType(), requested) {
                (Ty::Type2DArray, Ty::Type2DArray) | (Ty::Type2D, Ty::Type2D) => return Ok(None),
                (Ty::Type2D, Ty::Type2DArray) if expected.slices == (0, 1) => {}
                (Ty::Type2DArray, Ty::Type2D) if expected.slices.1 == 1 => {}
                _ => return Err("invalid clamped texture source".into()),
            }
            let (first, count) = expected.mips;
            Ok(Some((
                source.pixelFormat(),
                requested,
                NSRange::new(first as usize, count as usize),
            )))
        })
    }

    fn sibling(
        &self,
        owner: usize,
        id: u64,
        (mips, slices): ((u32, u32), (u32, u32)),
        usage: MTLTextureUsage,
        retype: Option<(ViewKey, Projection)>,
        target: impl FnOnce(&MtlTexture) -> Result<Option<(Format, Ty, NSRange)>, String>,
    ) -> Result<u64, String> {
        let lease = self
            .allocations
            .get(&owner)
            .ok_or("unleased projection source")?;
        let mut published = lease.published.lock().unwrap();
        let entry = published
            .get_mut(&id)
            .ok_or("missing published projection source")?;
        // This publication owns both immutable Metal views and the pool
        // slot. Reuse only their checked relationship. The caller has
        // resolved the final write and pinned its placement for this group.
        // Even a hit must be visible to this particular recording.
        if retype.is_some() {
            if let Some(v) = entry.projections.iter().find(|v| v.retype == retype) {
                return self.visible_projection(v.pooled);
            }
        }
        let source = &entry.source;
        let base = source.parentTexture().unwrap_or_else(|| source.clone());
        let allocation = ProtocolObject::<dyn MTLAllocation>::from_ref(&*base);
        if !std::ptr::eq(allocation, &*lease.allocation)
            || mtl_tex_id(source) != entry.source_id
            || source.parentRelativeLevel() != mips.0 as usize
            || source.mipmapLevelCount() != mips.1 as usize
            || source.parentRelativeSlice() != slices.0 as usize
        {
            return Err("projection source differs from the checked range or allocation".into());
        }
        let Some((format, ty, levels)) = target(source)? else {
            return Ok(id);
        };
        // The driver can assert on an unsupported cast before returning
        // nil. Check the actual allocation and the execution device first.
        if format != source.pixelFormat()
            && (base.pixelFormat() != Format::R32Uint
                || !base.usage().contains(MTLTextureUsage::PixelFormatView)
                || !device().is_some_and(|d| d.dev.supports32BitFloatFiltering()))
        {
            return Err(
                "R32_UINT float sampling requires PixelFormatView and float32 filtering".into(),
            );
        }
        let slices = NSRange::new(slices.0 as usize, slices.1 as usize);
        let pooled = if let Some(v) = entry
            .projections
            .iter_mut()
            .find(|v| v.format == format && v.ty == ty && v.levels == levels && v.slices == slices)
        {
            // The same source ID can have an SRV and a UAV publication.
            if !v.view.usage().contains(usage) {
                return Err("cached Metal projection lacks required usage".into());
            }
            if retype.is_some() {
                v.retype = retype;
            }
            v.pooled
        } else {
            let view = unsafe {
                base.newTextureViewWithPixelFormat_textureType_levels_slices_swizzle(
                    format,
                    ty,
                    levels,
                    slices,
                    source.swizzle(),
                )
            }
            .ok_or("cannot create projected Metal view")?;
            // Only an array-to-image projection can shorten the slice
            // range. Preserve Metal's cube count for both cube types.
            let length = if source.textureType() == Ty::Type2DArray && ty == Ty::Type2D {
                slices.length
            } else {
                source.arrayLength()
            };
            if view
                .parentTexture()
                .is_none_or(|p| mtl_tex_id(&p) != mtl_tex_id(&base))
                || view.parentRelativeLevel() != levels.location
                || view.mipmapLevelCount() != levels.length
                || view.parentRelativeSlice() != slices.location
                || view.arrayLength() != length
                || view.sampleCount() != source.sampleCount()
                || view.width() != (base.width() >> levels.location).max(1)
                || view.height() != (base.height() >> levels.location).max(1)
                || view.textureType() != ty
                || view.pixelFormat() != format
                || view.swizzle() != source.swizzle()
                || !view.usage().contains(usage)
            {
                return Err("Metal projection lost its view contract".into());
            }
            let d = device().ok_or("no Metal device for projection")?;
            let pooled = view_pool::copy_native(&view).ok_or("cannot publish projected view")?;
            d.add_resident(ProtocolObject::from_ref(&*view));
            entry.projections.push(View {
                format,
                ty,
                levels,
                slices,
                pooled,
                view,
                retype,
            });
            pooled
        };
        self.visible_projection(pooled)
    }

    fn visible_projection(&self, pooled: view_pool::PooledView) -> Result<u64, String> {
        if pooled.slot.chunk as usize >= self.visible_chunks {
            return Err(
                "projected view pool was created after recording began. Record the list again"
                    .into(),
            );
        }
        Ok(pooled.id)
    }
}

#[test]
fn physical_minimum_must_leave_both_taps_available() {
    assert!(compatible_minimum(0., 1.25f32.to_bits()));
    assert!(compatible_minimum(1., 1f32.to_bits()));
    assert!(!compatible_minimum(1.25, 1.25f32.to_bits()));
    assert!(!compatible_minimum(1., 1.25f32.to_bits()));
    assert!(!compatible_minimum(2., 1f32.to_bits()));
    assert!(!compatible_minimum(f32::NAN, 1f32.to_bits()));
}
