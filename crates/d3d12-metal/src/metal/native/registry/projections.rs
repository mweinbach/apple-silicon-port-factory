//! Project the exact final SRV onto individual levels. Cache these siblings
//! with that publication. Its allocation lease pins every view and pool slot.
use super::{device, view_pool, MtlTexture, Pins};
use crate::metal::resource::mtl_tex_id;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSRange;
use objc2_metal::{MTLAllocation, MTLTexture, MTLTextureUsage};

pub(super) struct Level {
    relative: u32,
    pooled: view_pool::PooledView,
    view: Retained<MtlTexture>,
}

impl Drop for Level {
    fn drop(&mut self) {
        if let Some(d) = device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.view));
        }
        // Only guarded native dispatches can reach this private slot. They
        // pin its owner through completion, including asynchronous commits.
        view_pool::release_completed(self.pooled.slot);
    }
}

impl Pins {
    pub(in crate::metal::native) fn project(
        &self,
        owner: usize,
        id: u64,
        mips: (u32, u32),
        slices: (u32, u32),
        relative: u32,
    ) -> Result<u64, String> {
        let lease = self.allocations.get(&owner).ok_or("unleased mip source")?;
        let mut published = lease.published.lock().unwrap();
        let entry = published
            .get_mut(&id)
            .ok_or("missing published mip source")?;
        let source = &entry.source;
        let base = source.parentTexture().unwrap_or_else(|| source.clone());
        let allocation = ProtocolObject::<dyn MTLAllocation>::from_ref(&*base);
        if !std::ptr::eq(allocation, &*lease.allocation)
            || mtl_tex_id(source) != entry.source_id
            || source.parentRelativeLevel() != mips.0 as usize
            || source.mipmapLevelCount() != mips.1 as usize
            || source.parentRelativeSlice() != slices.0 as usize
            || source.arrayLength() != slices.1 as usize
            || relative >= mips.1
        {
            return Err("mip source differs from the checked SRV range or allocation".into());
        }
        let pooled = if let Some(v) = entry.levels.iter().find(|v| v.relative == relative) {
            v.pooled
        } else {
            let level = (mips.0 + relative) as usize;
            let view = unsafe {
                base.newTextureViewWithPixelFormat_textureType_levels_slices_swizzle(
                    source.pixelFormat(),
                    source.textureType(),
                    NSRange::new(level, 1),
                    NSRange::new(slices.0 as usize, slices.1 as usize),
                    source.swizzle(),
                )
            }
            .ok_or("cannot create projected Metal mip view")?;
            if view
                .parentTexture()
                .is_none_or(|p| mtl_tex_id(&p) != mtl_tex_id(&base))
                || view.parentRelativeLevel() != level
                || view.mipmapLevelCount() != 1
                || view.parentRelativeSlice() != slices.0 as usize
                || view.arrayLength() != slices.1 as usize
                || view.textureType() != source.textureType()
                || view.pixelFormat() != source.pixelFormat()
                || view.swizzle() != source.swizzle()
                || !view.usage().contains(MTLTextureUsage::ShaderRead)
            {
                return Err("Metal mip projection lost its view contract".into());
            }
            let d = device().ok_or("no Metal device for mip projection")?;
            let pooled = view_pool::copy_native(&view).ok_or("cannot publish projected mip")?;
            d.add_resident(ProtocolObject::from_ref(&*view));
            entry.levels.push(Level {
                relative,
                pooled,
                view,
            });
            pooled
        };
        if pooled.slot.chunk as usize >= self.visible_chunks {
            return Err(
                "projected mip pool was created after recording began. Record the list again"
                    .into(),
            );
        }
        Ok(pooled.id)
    }
}
