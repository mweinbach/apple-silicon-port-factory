//! `VkBufferView` uniform and storage texel buffers on Metal texture buffers.

use crate::format::{vk_format_block_info, vk_format_to_mtl, vk_is_compressed, vk_is_depth_stencil, vk_is_srgb_format};
use crate::resource::VkBufferObj;
use crate::vk::*;
use metal_core::{m41, Device};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TexelFormat {
    pub mtl: MTLPixelFormat,
    pub bytes: u32,
    pub storage: bool,
}

/// Three-component formats (`MTLPixelFormatRGB{8,16,32}*`, Metal 4.1). Metal accepts them
/// only on read-only texture buffers, and creating one before `Apple10` aborts the process.
fn rgb_format(fmt: u32) -> Option<(MTLPixelFormat, u32)> {
    Some(match fmt {
        23 => (MTLPixelFormat(45), 3), // R8G8B8_UNORM
        24 => (MTLPixelFormat(46), 3), // R8G8B8_SNORM
        27 => (MTLPixelFormat(47), 3), // R8G8B8_UINT
        28 => (MTLPixelFormat(48), 3), // R8G8B8_SINT
        84 => (MTLPixelFormat(95), 6), // R16G16B16_UNORM
        85 => (MTLPixelFormat(96), 6), // R16G16B16_SNORM
        88 => (MTLPixelFormat(97), 6), // R16G16B16_UINT
        89 => (MTLPixelFormat(98), 6), // R16G16B16_SINT
        90 => (MTLPixelFormat(99), 6), // R16G16B16_SFLOAT
        104 => (MTLPixelFormat(120), 12), // R32G32B32_UINT
        105 => (MTLPixelFormat(121), 12), // R32G32B32_SINT
        106 => (MTLPixelFormat(122), 12), // R32G32B32_SFLOAT
        _ => return None,
    })
}

fn texel_format_with(fmt: u32, rgb: bool) -> Option<TexelFormat> {
    if let Some((mtl, bytes)) = rgb_format(fmt) {
        return rgb.then_some(TexelFormat { mtl, bytes, storage: false });
    }
    // R5G6B5 is only an approximate packed fallback, and Metal has no RGB9E5 texel buffer.
    if vk_is_compressed(fmt) || vk_is_depth_stencil(fmt) || vk_is_srgb_format(fmt) || matches!(fmt, 4 | 123) {
        return None;
    }
    let mtl = vk_format_to_mtl(fmt)?;
    let (bytes, 1, 1) = vk_format_block_info(fmt)? else {
        return None;
    };
    Some(TexelFormat { mtl, bytes, storage: true })
}

/// The Metal texel buffer format for `fmt`, or `None` when this GPU has none.
pub fn texel_format(dev: &Device, fmt: u32) -> Option<TexelFormat> {
    texel_format_with(
        fmt,
        dev.apple10 && m41::enabled_unless_disabled("PORT_METAL41_RGB32_TBUF"),
    )
}

pub struct VkBufferViewObj {
    pub texture: Retained<ProtocolObject<dyn MTLTexture>>,
    /// Keeps the backing allocation alive and resident.
    _buffer: Arc<VkBufferObj>,
}

unsafe impl Send for VkBufferViewObj {}
unsafe impl Sync for VkBufferViewObj {}

impl VkBufferViewObj {
    pub fn new(dev: &Device, buffer: Arc<VkBufferObj>, ci: &VkBufferViewCreateInfo) -> Result<Self, VkResult> {
        let format = texel_format(dev, ci.format).ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?;
        let bound = buffer.binding().ok_or(VK_ERROR_INITIALIZATION_FAILED)?;
        let visible = buffer
            .size
            .checked_sub(ci.offset)
            .ok_or(VK_ERROR_INITIALIZATION_FAILED)?;
        let range = if ci.range == VK_WHOLE_SIZE { visible } else { ci.range };
        let texels = range / u64::from(format.bytes);
        let offset = bound.offset + ci.offset;
        let align = dev.dev.minimumTextureBufferAlignmentForPixelFormat(format.mtl) as u64;
        if range > visible || texels == 0 || !offset.is_multiple_of(align) {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let usage = if format.storage {
            MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite
        } else {
            MTLTextureUsage::ShaderRead
        };
        let row = (texels * u64::from(format.bytes)).next_multiple_of(align);
        // SAFETY: the format, offset and visible range were checked against this device
        // and allocation above. Metal rejects anything else by returning nil.
        let texture = unsafe {
            let desc = MTLTextureDescriptor::textureBufferDescriptorWithPixelFormat_width_resourceOptions_usage(
                format.mtl,
                texels as usize,
                bound.mtl.resourceOptions(),
                usage,
            );
            bound.mtl.newTextureWithDescriptor_offset_bytesPerRow(&desc, offset as usize, row as usize)
        }
        .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
        Ok(Self { texture, _buffer: buffer })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_texel_formats_are_read_only_and_gated() {
        for fmt in [23, 24, 27, 28, 84, 85, 88, 89, 90, 104, 105, 106] {
            assert_eq!(texel_format_with(fmt, false), None);
            let f = texel_format_with(fmt, true).unwrap();
            assert!(!f.storage && f.bytes % 3 == 0, "{fmt}");
        }
        assert_eq!(texel_format_with(100, false).unwrap().bytes, 4);
        for fmt in [4, 43, 123, 126, 131] {
            assert_eq!(texel_format_with(fmt, true), None, "{fmt}");
        }
    }
}
