//! Compatibility for an explicit same-image sample and writable color output.
//! Ordinary D3D12 textures cannot be in both states. For a complete direct
//! draw, every invocation can instead sample the image just before that draw.
//! The output remains bound and all source operands still require admission.
use super::{
    device, registry, strict_native, view_pool, Generation, MtlTexture, Pins, RecordedResource,
    Resident, Slot,
};
use crate::{
    metal::{
        native::{
            aliases::Aliases,
            record::Check,
            slice,
            tables::{Arguments, Projection, Selection},
            Input,
        },
        pipeline::GraphicsPipeline,
        resource::{mtl_tex_id, unpack_swizzle, Resource, SWIZZLE_IDENTITY},
    },
    types::{dim, resource_flags as flags, ResourceDesc},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceKind as Kind},
    ShaderProducer, ShaderStage, StageInfo,
};
use objc2::{rc::Retained, runtime::ProtocolObject, Message};
use objc2_metal::{
    MTLColorWriteMask, MTLDevice, MTLPixelFormat, MTLResource, MTLStorageMode, MTLTexture,
    MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use std::sync::{Arc, Once};

pub(in crate::metal) fn eligible(d: &ResourceDesc) -> bool {
    d.Format == 41
        && d.Dimension == dim::TEXTURE2D
        && d.DepthOrArraySize == 1
        && d.mip_levels() == 1
        && d.SampleCount == 1
        && d.SampleQuality == 0
        && d.Layout == 0
        && d.Flags & flags::ALLOW_RENDER_TARGET != 0
        && d.Flags & !(flags::ALLOW_RENDER_TARGET | flags::ALLOW_UNORDERED_ACCESS) == 0
}

pub(in crate::metal::native) fn sample(c: &Check) -> bool {
    c.stage == ShaderStage::Fragment
        && c.access.kind == Kind::Texture2d { component: 9 }
        && c.access.sampled
        && !c.access.texel_load
        && c.access.mip_guard.is_none()
        && slice::projection(c) == Some(Projection::Image)
}

// This private ID never appears in the guest registry. Retain it through the
// queue timeline even if a late edit selects an ordinary input instead.
pub(in crate::metal) struct Image {
    pub(in crate::metal) texture: Retained<MtlTexture>,
    view: view_pool::PooledView,
}
// The texture is immutable on the CPU. Only the exclusively claimed recording
// encodes writes, ordered against every earlier use including prior snapshots.
unsafe impl Send for Image {}
unsafe impl Sync for Image {}
impl Drop for Image {
    fn drop(&mut self) {
        if let Some(d) = device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.texture));
        }
        view_pool::release_completed(self.view.slot);
    }
}
impl Image {
    fn new(t: &MtlTexture) -> Option<Arc<Self>> {
        let d = device()?;
        let desc = MTLTextureDescriptor::new();
        desc.setPixelFormat(t.pixelFormat());
        // Same valid, nonempty extent as the source. Defaults give one 2D
        // level, one slice, and one sample.
        unsafe {
            desc.setWidth(t.width());
            desc.setHeight(t.height());
        }
        desc.setStorageMode(MTLStorageMode::Private);
        desc.setUsage(MTLTextureUsage::ShaderRead);
        let texture = d.dev.newTextureWithDescriptor(&desc)?;
        let view = view_pool::copy_native(&texture)?;
        d.add_resident(ProtocolObject::from_ref(&*texture));
        Some(Arc::new(Self { texture, view }))
    }
}

pub(in crate::metal::native) struct Copy {
    owner: RecordedResource,
    source: u64,
    image: Arc<Image>,
}

impl Copy {
    // The fixed operand was admitted normally, including placement, lifetime
    // and generation. Even a late disjoint edit still executes this blit.
    pub(in crate::metal::native) fn check(
        &self,
        inputs: &[Input],
        keep: &Pins,
    ) -> Result<(), String> {
        if !matches!(inputs.first(), Some(Input::Attachment {
            resource, mip: 0, slices: (0, 1), slot: 0, read_only: false, accesses_storage: true
        }) if self.owner.same_registration(resource))
            || self.image.view.slot.chunk as usize >= keep.visible_chunks
        {
            return Err(
                "native draw input copy lost its writable attachment or private view".into(),
            );
        }
        Ok(())
    }
}

// Only the recording-time write *log* is a cost hint. Never read volatile
// memory here. If an unarmed slot later becomes feedback it still fails.
pub(in crate::metal) fn prepare(
    images: &mut Vec<Arc<Image>>,
    tables: &mut Arguments,
    checks: &[Check],
    p: &GraphicsPipeline,
    r: &Resource,
    visible: usize,
) -> Option<(Retained<MtlTexture>, Arc<Image>)> {
    let ps = p.ps.as_ref()?;
    if p.rtv_formats.first() != Some(&41)
        || p.sample_count != 1
        || p.gs_emu.is_some()
        || p.tess_emu.is_some()
        || p.ps_uses_rov
        || p.ordered_route.is_some()
        || p.vertex_check.is_some()
        || p.vs.producer != ShaderProducer::NativeDxil
        || ps.producer != ShaderProducer::NativeDxil
        || p.blend.attachments[0].enabled
        || !p.blend.attachments[0]
            .write_mask
            .contains(MTLColorWriteMask::Red)
        || !matches!(&ps.reflection.info, StageInfo::LinkedFragment { outputs, .. }
            if outputs.colors[0].is_some_and(|c| c.mask & 1 != 0) && outputs.possibly_unwritten[0] & 1 == 0)
        || !eligible(&r.desc)
        || !strict_native()
        || checks.iter().any(|c| {
            !c.read_only_draw() || c.access.guarded_index() || c.access.indexed_draw.is_some()
        })
    {
        return None;
    }
    let owner = &r.native.as_ref()?.owner;
    {
        let mut samples = checks.iter().filter(|c| sample(c)).peekable();
        samples.peek()?;
        let live = registry().read().unwrap();
        if !samples.any(|c| live.copy_hint(c, owner)) {
            return None;
        }
    }
    let t = r.texture()?;
    if t.pixelFormat() != MTLPixelFormat::R32Float
        || t.textureType() != MTLTextureType::Type2D
        || t.width() as u64 != r.desc.Width
        || t.height() != r.desc.Height as usize
        || t.depth() != 1
        || t.arrayLength() != 1
        || t.mipmapLevelCount() != 1
        || t.sampleCount() != 1
        || t.storageMode() != MTLStorageMode::Private
        || !t
            .usage()
            .contains(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead)
        || t.swizzle() != unpack_swizzle(SWIZZLE_IDENTITY)
        || !std::ptr::eq(&*owner.allocation, ProtocolObject::from_ref(t))
    {
        return None;
    }
    let image = if let Some(old) = images
        .iter()
        .find(|x| x.texture.width() == t.width() && x.texture.height() == t.height())
    {
        old.clone()
    } else {
        let x = Image::new(t)?;
        if x.view.slot.chunk as usize >= visible {
            return None;
        }
        images.push(x.clone());
        x
    };
    tables.copy = Some(Arc::new(Copy {
        owner: RecordedResource::capture(r),
        source: mtl_tex_id(t),
        image: image.clone(),
    }));
    Some((t.retain(), image))
}

impl Copy {
    // Mark only the tracked identity view of this very attachment. The
    // remaining format and filter checks still see its original descriptor.
    pub(in crate::metal::native) fn matches(
        &self,
        c: &Check,
        owner: &Arc<Resident>,
        source: Slot,
    ) -> bool {
        source.texture_view_id == self.source
            && source.metadata == 0
            && source.gpu_va == 0
            && std::ptr::eq(self.owner.0.as_ptr(), Arc::as_ptr(owner))
            && sample(c)
    }

    pub(in crate::metal::native) fn select(
        &self,
        tables: &mut Selection,
        aliases: &mut Aliases,
        group: &[Check],
        keep: &mut Pins,
    ) -> Result<(), String> {
        // Both allocations remain pinned. The private image has a distinct
        // identity for this operation but grants no guest placement rights.
        let source = self.owner.0.as_ptr() as usize;
        let private = Arc::as_ptr(&self.image) as usize;
        let Some(c) = aliases.copy_read(group, source, private) else {
            return Ok(());
        };
        let owner = keep
            .allocations
            .get(&source)
            .ok_or("missing draw copy attachment")?;
        let binding = c.access.binding;
        tables.insert(binding, Projection::DrawCopy, self.image.view.id)?;
        keep.copy_warning.get_or_insert_with(|| {
            Box::new(Warning {
                key: c.key,
                register: c.access.register,
                space: c.access.space,
                binding,
                generation: owner.generation,
                width: self.image.texture.width(),
                height: self.image.texture.height(),
            })
        });
        Ok(())
    }
}

pub(super) struct Warning {
    key: u128,
    register: u32,
    space: u32,
    binding: Binding,
    generation: Generation,
    width: usize,
    height: usize,
}

impl Pins {
    pub(in crate::metal::native) fn warn_copy(&self) {
        if let Some(Warning {
            key,
            register,
            space,
            binding,
            generation,
            width,
            height,
        }) = self.copy_warning.as_deref()
        {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| log::warn!(target: "d3d",
                "native fragment {key:032x} binds writable R32_FLOAT target 0 ({generation:?}, {width}x{height}) at t{register} space {space} {binding:?}. D3D12 does not define this feedback. Using a fresh copy from before each draw. This warning appears once"));
        }
    }
}
