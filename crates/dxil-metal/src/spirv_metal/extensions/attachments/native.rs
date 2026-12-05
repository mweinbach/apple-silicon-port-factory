//! Bind resolved Vulkan input views on a native Metal 4 render pass.
//!
//! The caller establishes the Vulkan mapping, synchronization and aliasing
//! rules. Check the actual Metal shape, subresource and target before writing
//! any argument. Keep the snapshot and backing allocations through completion.

use std::collections::BTreeMap;

use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_metal::*;

use super::{unsupported, Error, Numeric, Pass, Requirements, Source};

type Texture = Retained<Obj<dyn MTLTexture>>;

/// The descriptors used for this draw. Extent includes the framebuffer
/// origin, even when only an offset subrectangle is rendered.
pub struct RenderTargets<'a> {
    pub pass: &'a MTL4RenderPassDescriptor,
    pub pipeline: &'a MTL4RenderPipelineDescriptor,
    pub extent: [usize; 2],
}

/// Retains the selected views. Framebuffer reads use the render pass itself.
pub struct Snapshot {
    views: Vec<(Option<u8>, Texture)>,
}

impl Snapshot {
    /// Add the backing allocations, including parent textures of rebased
    /// views. The host remains responsible for heaps and other resources.
    pub fn add_residency(&self, set: &Obj<dyn MTLResidencySet>) {
        for (_, texture) in &self.views {
            set.addAllocation(Obj::from_ref(&*root(texture)));
        }
    }

    /// Bind stored views in the fragment argument table.
    ///
    /// # Safety
    /// The table must be on the same device, writable and large enough for
    /// every reflected texture slot. Preserve bindings and resource lifetime
    /// through completion.
    pub unsafe fn bind(&self, table: &Obj<dyn MTL4ArgumentTable>) {
        for (slot, texture) in &self.views {
            if let Some(slot) = slot {
                unsafe { table.setTexture_atIndex(texture.gpuResourceID(), (*slot).into()) };
            }
        }
    }
}

fn root(texture: &Texture) -> Texture {
    let mut t = texture.clone();
    while let Some(parent) = t.parentTexture() {
        t = parent;
    }
    t
}

// Require identity views and known format conversions. For framebuffer
// fetch only accept complete RGBA values. For stored reads ordinary Metal
// texture reads supply missing components, and the shader expands depth.
fn numeric(format: MTLPixelFormat, source: Source) -> Option<Numeric> {
    use MTLPixelFormat as F;
    use Numeric::*;
    if source == Source::StoredDepth {
        return matches!(
            format,
            F::Depth32Float | F::Depth16Unorm | F::Depth32Float_Stencil8
        )
        .then_some(Float);
    }
    let n = match format {
        F::RGBA32Float
        | F::RGBA16Float
        | F::RGBA16Unorm
        | F::RGBA16Snorm
        | F::RGBA8Unorm
        | F::BGRA8Unorm
        | F::RGBA8Snorm => Float,
        F::RGBA32Sint | F::RGBA16Sint | F::RGBA8Sint => Sint,
        F::RGBA32Uint | F::RGBA16Uint | F::RGBA8Uint => Uint,
        _ if matches!(source, Source::FramebufferColor(_)) => return None,
        F::R32Float
        | F::RG32Float
        | F::R16Float
        | F::RG16Float
        | F::R8Unorm
        | F::RG8Unorm
        | F::R16Unorm
        | F::RG16Unorm
        | F::R8Snorm
        | F::RG8Snorm
        | F::R16Snorm
        | F::RG16Snorm
        | F::RGBA8Unorm_sRGB
        | F::BGRA8Unorm_sRGB => Float,
        F::R32Sint | F::RG32Sint | F::R16Sint | F::RG16Sint | F::R8Sint | F::RG8Sint => Sint,
        F::R32Uint | F::RG32Uint | F::R16Uint | F::RG16Uint | F::R8Uint | F::RG8Uint => Uint,
        _ => return None,
    };
    Some(n)
}

fn attached(pass: &MTL4RenderPassDescriptor, texture: &Texture) -> bool {
    let id = root(texture).gpuResourceID();
    let same = |t: Option<Texture>| t.is_some_and(|t| root(&t).gpuResourceID() == id);
    let depth = pass.depthAttachment();
    let stencil = pass.stencilAttachment();
    same(depth.texture())
        || same(depth.resolveTexture())
        || same(stencil.texture())
        || same(stencil.resolveTexture())
        || (0..8).any(|i| {
            let a = unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
            same(a.texture()) || same(a.resolveTexture())
        })
}

impl Requirements {
    /// Validate the final mappings and retain the actual descriptor views.
    /// Rebase mip and slice ranges with texture views before calling. The
    /// supplied pass state must describe these views. Include any aliasing
    /// through heaps or other resources that Metal object identity cannot see.
    pub fn snapshot(
        &self,
        device: &Obj<dyn MTLDevice>,
        state: &Pass,
        targets: RenderTargets<'_>,
        textures: &BTreeMap<(u32, u32), Texture>,
    ) -> Result<Snapshot, Error> {
        self.check_pass(state)?;
        let RenderTargets {
            pass,
            pipeline,
            extent: [width, height],
        } = targets;
        if width == 0
            || height == 0
            || pass.renderTargetArrayLength().max(1) != state.layers as usize
            || pipeline.rasterSampleCount() != state.raster_samples as usize
        {
            return Err(unsupported(
                "input attachment render dimensions or sample count",
            ));
        }
        use MTLTextureSwizzle as S;
        let identity = MTLTextureSwizzleChannels {
            red: S::Red,
            green: S::Green,
            blue: S::Blue,
            alpha: S::Alpha,
        };
        let mut views = Vec::new();
        for i in &self.inputs {
            let key = (i.set, i.binding);
            let bad = || unsupported(format!("incompatible Metal input attachment at {key:?}"));
            let view = &state.views[&key];
            let t = textures.get(&key).ok_or_else(bad)?;
            let ty = match (view.arrayed, i.multisampled) {
                (false, false) => MTLTextureType::Type2D,
                (true, false) => MTLTextureType::Type2DArray,
                (false, true) => MTLTextureType::Type2DMultisample,
                (true, true) => MTLTextureType::Type2DMultisampleArray,
            };
            if t.device().registryID() != device.registryID()
                || t.textureType() != ty
                || t.width() < width
                || t.height() < height
                || t.arrayLength() != view.layers as usize
                || t.sampleCount() != view.samples as usize
                || t.swizzle() != identity
                || numeric(t.pixelFormat(), i.source) != Some(i.numeric)
            {
                return Err(bad());
            }
            match i.source {
                Source::FramebufferColor(slot) => {
                    // check_pass bounded slot to the eight color descriptors.
                    let a = unsafe {
                        pass.colorAttachments()
                            .objectAtIndexedSubscript(slot.into())
                    };
                    let p = unsafe {
                        pipeline
                            .colorAttachments()
                            .objectAtIndexedSubscript(slot.into())
                    };
                    if a.texture()
                        .is_none_or(|a| a.gpuResourceID() != t.gpuResourceID())
                        || a.level() != 0
                        || a.slice() != 0
                        || !matches!(a.loadAction(), MTLLoadAction::Load | MTLLoadAction::Clear)
                        || p.pixelFormat() != t.pixelFormat()
                        || (!p.writeMask().is_empty() && !state.ordered_color_access)
                    {
                        return Err(bad());
                    }
                }
                Source::StoredColor | Source::StoredDepth => {
                    if !t.usage().contains(MTLTextureUsage::ShaderRead)
                        || t.isFramebufferOnly()
                        || t.storageMode() == MTLStorageMode::Memoryless
                        || attached(pass, t)
                    {
                        return Err(bad());
                    }
                }
            }
            views.push((i.texture_slot, t.clone()));
        }
        Ok(Snapshot { views })
    }
}
