//! An unused depth/stencil attachment still determines the Metal pass shape.
//! A memoryless texture provides that shape without reading or writing the
//! placed heap. Its contents are local to one pass, even across concurrent
//! recordings. Metal forbids adding memoryless textures to a residency set.
use super::{device, MtlTexture, Pins, RecordedResource, Resource};
use objc2::rc::Retained;
use objc2_metal::{
    MTLDevice, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use std::{collections::HashMap, sync::Mutex};

// One parent fixes the format, base dimensions and sample count. A view
// selects the mip dimensions and the pass supplies the rendered layer count.
pub(super) type Attachments = Mutex<HashMap<(usize, usize), Retained<MtlTexture>>>;

impl RecordedResource {
    pub(in crate::metal::native) fn retain_attachment(
        &self,
        keep: &mut Pins,
    ) -> Result<(), String> {
        self.retain(keep).map(|_| ())
    }
}

impl Resource {
    pub(in crate::metal) fn transient_depth(
        &self,
        mip: usize,
        layers: usize,
    ) -> Result<Retained<MtlTexture>, String> {
        let t = self.texture().ok_or("expected a depth/stencil texture")?;
        let owner = &self
            .native
            .as_ref()
            .ok_or("unregistered depth/stencil attachment")?
            .owner;
        let mut cache = owner
            .transient_depth
            .get_or_init(Default::default)
            .lock()
            .unwrap();
        if let Some(tex) = cache.get(&(mip, layers)) {
            return Ok(tex.clone());
        }
        if mip >= t.mipmapLevelCount() || layers == 0 || layers > t.arrayLength() {
            return Err("invalid depth/stencil pass dimensions".into());
        }
        let desc = MTLTextureDescriptor::new();
        desc.setPixelFormat(t.pixelFormat());
        desc.setTextureType(match (layers > 1, t.sampleCount() > 1) {
            (false, false) => MTLTextureType::Type2D,
            (true, false) => MTLTextureType::Type2DArray,
            (false, true) => MTLTextureType::Type2DMultisample,
            (true, true) => MTLTextureType::Type2DMultisampleArray,
        });
        // SAFETY: These dimensions describe a nonempty mip and a bounded
        // set of slices of the existing texture, at its own sample count.
        unsafe {
            desc.setWidth((t.width() >> mip).max(1));
            desc.setHeight((t.height() >> mip).max(1));
            desc.setArrayLength(layers);
            desc.setSampleCount(t.sampleCount());
        }
        desc.setUsage(MTLTextureUsage::RenderTarget);
        desc.setStorageMode(MTLStorageMode::Memoryless);
        let tex = device()
            .ok_or("no device")?
            .dev
            .newTextureWithDescriptor(&desc)
            .ok_or("could not allocate a memoryless depth/stencil attachment")?;
        cache.insert((mip, layers), tex.clone());
        Ok(tex)
    }
}
