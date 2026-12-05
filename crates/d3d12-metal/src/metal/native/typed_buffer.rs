//! Additional read_write texture buffers. Apple's texture-buffer format
//! table lists separate reads and writes for RG32Uint. Qualify the actual
//! source of the pool copy, then check the execution device at submission.
use crate::metal::resource::{mtl_tex_id, unpack_swizzle, Resource, SWIZZLE_IDENTITY};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    runtime::{buffer_metadata, DescriptorTableEntry as Slot},
    DescriptorRangeType as Class,
};
use objc2_metal::{
    MTLBuffer, MTLPixelFormat, MTLTexture, MTLTextureType, MTLTextureUsage as Usage,
};

// Called for a writable view after checking the original D3D extent.
// Native registration retains this immutable source and its backing
// buffer through the last submission that uses the published ID.
pub(super) fn source(
    r: &Resource,
    slot: Slot,
    dxgi: u32,
    first: u64,
    count: u32,
) -> Option<u64> {
    if dxgi != 17 || slot.texture_view_id == 0 || !r.desc.is_buffer() || r.desc.Format != 0 {
        return None;
    }
    let offset = first.checked_mul(8)?;
    let bytes = u64::from(count) * 8;
    let b = r.buffer()?;
    let fmt = MTLPixelFormat::RG32Uint;
    if count == 0
        || slot.metadata != buffer_metadata(bytes, 0, true)
        || b.gpuAddress().checked_add(offset)? != slot.gpu_va
        || offset.checked_add(bytes)? > b.length() as u64
    {
        return None;
    }
    let t = r.buffer_texture_view(fmt, offset, count.into(), true)?;
    (t.textureType() == MTLTextureType::TypeTextureBuffer
        && t.pixelFormat() == fmt
        && t.width() == count as usize
        && t.bufferOffset() as u64 == offset
        && t.bufferBytesPerRow() as u64 == bytes
        && std::ptr::eq(&*t.buffer()?, b)
        && t.swizzle() == unpack_swizzle(SWIZZLE_IDENTITY)
        && t.usage().contains(Usage::ShaderRead | Usage::ShaderWrite))
    .then(|| mtl_tex_id(&t))
}

pub(super) fn fixed(a: &ResourceAccess) -> bool {
    a.class == Class::Uav
        && matches!(a.kind, ResourceKind::TypedBuffer { component: 5 })
        && matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && a.read
        && a.texel_load
        && a.write
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
        && !a.sampled
        && !a.comparison
}
