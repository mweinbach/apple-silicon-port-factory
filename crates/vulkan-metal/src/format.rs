//! Vulkan-to-Metal 4 pixel format, vertex format, sampler, and state enum conversions.

use crate::texel_buffer::texel_format;
use crate::vk::*;
use metal_core::Device;
use objc2_metal::*;

pub fn vk_format_to_mtl(fmt: u32) -> Option<MTLPixelFormat> {
    Some(match fmt {
        4 => MTLPixelFormat::B5G6R5Unorm, // R5G6B5_UNORM_PACK16 (packed fallback)
        9 => MTLPixelFormat::R8Unorm,
        10 => MTLPixelFormat::R8Snorm,
        13 => MTLPixelFormat::R8Uint,
        14 => MTLPixelFormat::R8Sint,
        15 => MTLPixelFormat::R8Unorm_sRGB,
        16 => MTLPixelFormat::RG8Unorm,
        17 => MTLPixelFormat::RG8Snorm,
        20 => MTLPixelFormat::RG8Uint,
        21 => MTLPixelFormat::RG8Sint,
        22 => MTLPixelFormat::RG8Unorm_sRGB,
        37 => MTLPixelFormat::RGBA8Unorm,
        38 => MTLPixelFormat::RGBA8Snorm,
        41 => MTLPixelFormat::RGBA8Uint,
        42 => MTLPixelFormat::RGBA8Sint,
        43 => MTLPixelFormat::RGBA8Unorm_sRGB,
        44 => MTLPixelFormat::BGRA8Unorm,
        50 => MTLPixelFormat::BGRA8Unorm_sRGB,
        51 => MTLPixelFormat::RGBA8Unorm,      // A8B8G8R8_UNORM_PACK32
        52 => MTLPixelFormat::RGBA8Snorm,      // A8B8G8R8_SNORM_PACK32
        55 => MTLPixelFormat::RGBA8Uint,       // A8B8G8R8_UINT_PACK32
        56 => MTLPixelFormat::RGBA8Sint,       // A8B8G8R8_SINT_PACK32
        57 => MTLPixelFormat::RGBA8Unorm_sRGB, // A8B8G8R8_SRGB_PACK32
        58 => MTLPixelFormat::BGR10A2Unorm,    // A2R10G10B10_UNORM_PACK32
        64 => MTLPixelFormat::RGB10A2Unorm,    // A2B10G10R10_UNORM_PACK32
        68 => MTLPixelFormat::RGB10A2Uint,     // A2B10G10R10_UINT_PACK32
        70 => MTLPixelFormat::R16Unorm,
        71 => MTLPixelFormat::R16Snorm,
        74 => MTLPixelFormat::R16Uint,
        75 => MTLPixelFormat::R16Sint,
        76 => MTLPixelFormat::R16Float,
        77 => MTLPixelFormat::RG16Unorm,
        78 => MTLPixelFormat::RG16Snorm,
        81 => MTLPixelFormat::RG16Uint,
        82 => MTLPixelFormat::RG16Sint,
        83 => MTLPixelFormat::RG16Float,
        91 => MTLPixelFormat::RGBA16Unorm,
        92 => MTLPixelFormat::RGBA16Snorm,
        95 => MTLPixelFormat::RGBA16Uint,
        96 => MTLPixelFormat::RGBA16Sint,
        97 => MTLPixelFormat::RGBA16Float,
        98 => MTLPixelFormat::R32Uint,
        99 => MTLPixelFormat::R32Sint,
        100 => MTLPixelFormat::R32Float,
        101 => MTLPixelFormat::RG32Uint,
        102 => MTLPixelFormat::RG32Sint,
        103 => MTLPixelFormat::RG32Float,
        107 => MTLPixelFormat::RGBA32Uint,
        108 => MTLPixelFormat::RGBA32Sint,
        109 => MTLPixelFormat::RGBA32Float,
        122 => MTLPixelFormat::RG11B10Float,
        123 => MTLPixelFormat::RGB9E5Float,
        124 => MTLPixelFormat::Depth16Unorm,
        126 => MTLPixelFormat::Depth32Float,
        127 => MTLPixelFormat::Stencil8,
        #[cfg(target_os = "macos")]
        129 => MTLPixelFormat::Depth24Unorm_Stencil8,
        130 => MTLPixelFormat::Depth32Float_Stencil8,
        // BC1-BC7
        131 => MTLPixelFormat::BC1_RGBA,
        132 => MTLPixelFormat::BC1_RGBA_sRGB,
        133 => MTLPixelFormat::BC1_RGBA,
        134 => MTLPixelFormat::BC1_RGBA_sRGB,
        135 => MTLPixelFormat::BC2_RGBA,
        136 => MTLPixelFormat::BC2_RGBA_sRGB,
        137 => MTLPixelFormat::BC3_RGBA,
        138 => MTLPixelFormat::BC3_RGBA_sRGB,
        139 => MTLPixelFormat::BC4_RUnorm,
        140 => MTLPixelFormat::BC4_RSnorm,
        141 => MTLPixelFormat::BC5_RGUnorm,
        142 => MTLPixelFormat::BC5_RGSnorm,
        143 => MTLPixelFormat::BC6H_RGBUfloat,
        144 => MTLPixelFormat::BC6H_RGBFloat,
        145 => MTLPixelFormat::BC7_RGBAUnorm,
        146 => MTLPixelFormat::BC7_RGBAUnorm_sRGB,
        // ETC2 / EAC / ASTC
        147 => MTLPixelFormat::ETC2_RGB8,
        148 => MTLPixelFormat::ETC2_RGB8_sRGB,
        149 => MTLPixelFormat::ETC2_RGB8A1,
        150 => MTLPixelFormat::ETC2_RGB8A1_sRGB,
        151 => MTLPixelFormat::EAC_RGBA8,
        152 => MTLPixelFormat::EAC_RGBA8_sRGB,
        153 => MTLPixelFormat::EAC_R11Unorm,
        154 => MTLPixelFormat::EAC_R11Snorm,
        155 => MTLPixelFormat::EAC_RG11Unorm,
        156 => MTLPixelFormat::EAC_RG11Snorm,
        157 => MTLPixelFormat::ASTC_4x4_LDR,
        158 => MTLPixelFormat::ASTC_4x4_sRGB,
        165 => MTLPixelFormat::ASTC_6x6_LDR,
        166 => MTLPixelFormat::ASTC_6x6_sRGB,
        171 => MTLPixelFormat::ASTC_8x8_LDR,
        172 => MTLPixelFormat::ASTC_8x8_sRGB,
        _ => return None,
    })
}

/// Returns `(bytes_per_block, block_width, block_height)` for a Vulkan format.
pub fn vk_format_block_info(fmt: u32) -> Option<(u32, u32, u32)> {
    Some(match fmt {
        9 | 10 | 13 | 14 | 15 | 127 => (1, 1, 1),
        4 | 16 | 17 | 20 | 21 | 22 | 70 | 71 | 74 | 75 | 76 | 124 => (2, 1, 1),
        37 | 38 | 41 | 42 | 43 | 44 | 50 | 51 | 52 | 55 | 56 | 57 | 58 | 64 | 68 | 77 | 78
        | 81 | 82 | 83 | 98 | 99 | 100 | 122 | 123 | 126 | 129 => (4, 1, 1),
        91 | 92 | 95 | 96 | 97 | 101 | 102 | 103 | 130 => (8, 1, 1),
        107 | 108 | 109 => (16, 1, 1),
        131..=134 | 139 | 140 | 147..=150 | 153 | 154 => (8, 4, 4),
        135..=138 | 141..=146 | 151 | 152 | 155..=158 => (16, 4, 4),
        165 | 166 => (16, 6, 6),
        171 | 172 => (16, 8, 8),
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug)]
pub struct YcbcrPlane {
    pub mtl_format: MTLPixelFormat,
    pub bpb: u32,
    pub div_x: u32,
    pub div_y: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct YcbcrFormatInfo {
    pub fmt_kind: u32,
    pub bit_depth: u32,
    pub sub_x: u32,
    pub sub_y: u32,
    pub plane_count: usize,
    pub planes: [YcbcrPlane; 3],
}

const DUMMY_PLANE: YcbcrPlane = YcbcrPlane {
    mtl_format: MTLPixelFormat::Invalid,
    bpb: 0,
    div_x: 1,
    div_y: 1,
};

pub fn vk_ycbcr_format_info(fmt: u32) -> Option<YcbcrFormatInfo> {
    let r8 = |dx, dy| YcbcrPlane {
        mtl_format: MTLPixelFormat::R8Unorm,
        bpb: 1,
        div_x: dx,
        div_y: dy,
    };
    let rg8 = |dx, dy| YcbcrPlane {
        mtl_format: MTLPixelFormat::RG8Unorm,
        bpb: 2,
        div_x: dx,
        div_y: dy,
    };
    let r16 = |dx, dy| YcbcrPlane {
        mtl_format: MTLPixelFormat::R16Unorm,
        bpb: 2,
        div_x: dx,
        div_y: dy,
    };
    let rg16 = |dx, dy| YcbcrPlane {
        mtl_format: MTLPixelFormat::RG16Unorm,
        bpb: 4,
        div_x: dx,
        div_y: dy,
    };
    let packed422 = YcbcrPlane {
        mtl_format: MTLPixelFormat::RGBA8Unorm,
        bpb: 4,
        div_x: 2,
        div_y: 1,
    };
    Some(match fmt {
        VK_FORMAT_G8B8G8R8_422_UNORM => YcbcrFormatInfo {
            fmt_kind: 2,
            bit_depth: 8,
            sub_x: 2,
            sub_y: 1,
            plane_count: 1,
            planes: [packed422, DUMMY_PLANE, DUMMY_PLANE],
        },
        VK_FORMAT_B8G8R8G8_422_UNORM => YcbcrFormatInfo {
            fmt_kind: 3,
            bit_depth: 8,
            sub_x: 2,
            sub_y: 1,
            plane_count: 1,
            planes: [packed422, DUMMY_PLANE, DUMMY_PLANE],
        },
        VK_FORMAT_G8_B8_R8_3PLANE_420_UNORM => YcbcrFormatInfo {
            fmt_kind: 1,
            bit_depth: 8,
            sub_x: 2,
            sub_y: 2,
            plane_count: 3,
            planes: [r8(1, 1), r8(2, 2), r8(2, 2)],
        },
        VK_FORMAT_G8_B8R8_2PLANE_420_UNORM => YcbcrFormatInfo {
            fmt_kind: 0,
            bit_depth: 8,
            sub_x: 2,
            sub_y: 2,
            plane_count: 2,
            planes: [r8(1, 1), rg8(2, 2), DUMMY_PLANE],
        },
        VK_FORMAT_G8_B8_R8_3PLANE_422_UNORM => YcbcrFormatInfo {
            fmt_kind: 1,
            bit_depth: 8,
            sub_x: 2,
            sub_y: 1,
            plane_count: 3,
            planes: [r8(1, 1), r8(2, 1), r8(2, 1)],
        },
        VK_FORMAT_G8_B8R8_2PLANE_422_UNORM => YcbcrFormatInfo {
            fmt_kind: 0,
            bit_depth: 8,
            sub_x: 2,
            sub_y: 1,
            plane_count: 2,
            planes: [r8(1, 1), rg8(2, 1), DUMMY_PLANE],
        },
        VK_FORMAT_G8_B8_R8_3PLANE_444_UNORM => YcbcrFormatInfo {
            fmt_kind: 1,
            bit_depth: 8,
            sub_x: 1,
            sub_y: 1,
            plane_count: 3,
            planes: [r8(1, 1), r8(1, 1), r8(1, 1)],
        },
        VK_FORMAT_G8_B8R8_2PLANE_444_UNORM => YcbcrFormatInfo {
            fmt_kind: 0,
            bit_depth: 8,
            sub_x: 1,
            sub_y: 1,
            plane_count: 2,
            planes: [r8(1, 1), rg8(1, 1), DUMMY_PLANE],
        },
        VK_FORMAT_G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16 => YcbcrFormatInfo {
            fmt_kind: 0,
            bit_depth: 10,
            sub_x: 2,
            sub_y: 2,
            plane_count: 2,
            planes: [r16(1, 1), rg16(2, 2), DUMMY_PLANE],
        },
        VK_FORMAT_G16_B16_R16_3PLANE_420_UNORM => YcbcrFormatInfo {
            fmt_kind: 1,
            bit_depth: 16,
            sub_x: 2,
            sub_y: 2,
            plane_count: 3,
            planes: [r16(1, 1), r16(2, 2), r16(2, 2)],
        },
        VK_FORMAT_G16_B16R16_2PLANE_420_UNORM => YcbcrFormatInfo {
            fmt_kind: 0,
            bit_depth: 16,
            sub_x: 2,
            sub_y: 2,
            plane_count: 2,
            planes: [r16(1, 1), rg16(2, 2), DUMMY_PLANE],
        },
        _ => return None,
    })
}

pub fn vk_is_depth_format(fmt: u32) -> bool {
    matches!(fmt, 124 | 126 | 129 | 130)
}

pub fn vk_is_stencil_format(fmt: u32) -> bool {
    matches!(fmt, 127 | 129 | 130)
}

pub fn vk_is_depth_stencil(fmt: u32) -> bool {
    vk_is_depth_format(fmt) || vk_is_stencil_format(fmt)
}

pub fn vk_is_compressed(fmt: u32) -> bool {
    (131..=184).contains(&fmt)
}

pub fn vk_is_uint_format(fmt: u32) -> bool {
    matches!(fmt, 13 | 20 | 41 | 55 | 68 | 74 | 81 | 95 | 98 | 101 | 107)
}

pub fn vk_is_sint_format(fmt: u32) -> bool {
    matches!(fmt, 14 | 21 | 42 | 56 | 75 | 82 | 96 | 99 | 102 | 108)
}

pub fn vk_is_integer_format(fmt: u32) -> bool {
    vk_is_uint_format(fmt) || vk_is_sint_format(fmt)
}

pub fn vk_format_to_mtl_attribute(fmt: u32) -> Option<(MTLAttributeFormat, u64)> {
    Some(match fmt {
        106 => (MTLAttributeFormat::Float3, 12), // R32G32B32_SFLOAT
        109 => (MTLAttributeFormat::Float4, 16), // R32G32B32A32_SFLOAT
        103 => (MTLAttributeFormat::Float2, 8),  // R32G32_SFLOAT
        90 => (MTLAttributeFormat::Half3, 6),    // R16G16B16_SFLOAT
        97 => (MTLAttributeFormat::Half4, 8),    // R16G16B16A16_SFLOAT
        83 => (MTLAttributeFormat::Half2, 4),    // R16G16_SFLOAT
        92 => (MTLAttributeFormat::Short4Normalized, 8),
        78 => (MTLAttributeFormat::Short2Normalized, 4),
        91 => (MTLAttributeFormat::UShort4Normalized, 8),
        77 => (MTLAttributeFormat::UShort2Normalized, 4),
        _ => return None,
    })
}

pub fn vk_is_srgb_format(fmt: u32) -> bool {
    matches!(fmt, 15 | 22 | 43 | 50 | 57 | 132 | 134 | 136 | 138 | 146 | 148 | 150 | 152 | 158 | 166 | 172)
}

pub fn vk_format_to_mtl_vertex(fmt: u32) -> Option<MTLVertexFormat> {
    Some(match fmt {
        9 => MTLVertexFormat::UCharNormalized,
        10 => MTLVertexFormat::CharNormalized,
        13 => MTLVertexFormat::UChar,
        14 => MTLVertexFormat::Char,
        16 => MTLVertexFormat::UChar2Normalized,
        17 => MTLVertexFormat::Char2Normalized,
        20 => MTLVertexFormat::UChar2,
        21 => MTLVertexFormat::Char2,
        23 => MTLVertexFormat::UChar3Normalized,
        24 => MTLVertexFormat::Char3Normalized,
        27 => MTLVertexFormat::UChar3,
        28 => MTLVertexFormat::Char3,
        37 => MTLVertexFormat::UChar4Normalized,
        38 => MTLVertexFormat::Char4Normalized,
        41 => MTLVertexFormat::UChar4,
        42 => MTLVertexFormat::Char4,
        44 => MTLVertexFormat::UChar4Normalized_BGRA,
        64 => MTLVertexFormat::UInt1010102Normalized,
        65 => MTLVertexFormat::Int1010102Normalized,
        70 => MTLVertexFormat::UShortNormalized,
        71 => MTLVertexFormat::ShortNormalized,
        74 => MTLVertexFormat::UShort,
        75 => MTLVertexFormat::Short,
        76 => MTLVertexFormat::Half,
        77 => MTLVertexFormat::UShort2Normalized,
        78 => MTLVertexFormat::Short2Normalized,
        81 => MTLVertexFormat::UShort2,
        82 => MTLVertexFormat::Short2,
        83 => MTLVertexFormat::Half2,
        84 => MTLVertexFormat::UShort3Normalized,
        85 => MTLVertexFormat::Short3Normalized,
        88 => MTLVertexFormat::UShort3,
        89 => MTLVertexFormat::Short3,
        90 => MTLVertexFormat::Half3,
        91 => MTLVertexFormat::UShort4Normalized,
        92 => MTLVertexFormat::Short4Normalized,
        95 => MTLVertexFormat::UShort4,
        96 => MTLVertexFormat::Short4,
        97 => MTLVertexFormat::Half4,
        98 => MTLVertexFormat::UInt,
        99 => MTLVertexFormat::Int,
        100 => MTLVertexFormat::Float,
        101 => MTLVertexFormat::UInt2,
        102 => MTLVertexFormat::Int2,
        103 => MTLVertexFormat::Float2,
        104 => MTLVertexFormat::UInt3,
        105 => MTLVertexFormat::Int3,
        106 => MTLVertexFormat::Float3,
        107 => MTLVertexFormat::UInt4,
        108 => MTLVertexFormat::Int4,
        109 => MTLVertexFormat::Float4,
        _ => return None,
    })
}

pub fn vk_format_properties(dev: &Device, fmt: u32) -> VkFormatProperties {
    let mut optimal = 0u32;
    let mut linear = 0u32;
    if let Some(yi) = vk_ycbcr_format_info(fmt) {
        let mut feat = VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT
            | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT
            | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT
            | VK_FORMAT_FEATURE_TRANSFER_DST_BIT
            | VK_FORMAT_FEATURE_MIDPOINT_CHROMA_SAMPLES_BIT
            | VK_FORMAT_FEATURE_COSITED_CHROMA_SAMPLES_BIT
            | VK_FORMAT_FEATURE_SAMPLED_IMAGE_YCBCR_CONVERSION_LINEAR_FILTER_BIT
            | VK_FORMAT_FEATURE_SAMPLED_IMAGE_YCBCR_CONVERSION_SEPARATE_RECONSTRUCTION_FILTER_BIT;
        if yi.plane_count > 1 {
            feat |= VK_FORMAT_FEATURE_DISJOINT_BIT;
        }
        return VkFormatProperties {
            linear_tiling_features: feat,
            optimal_tiling_features: feat,
            buffer_features: 0,
        };
    }
    if let Some(_pf) = vk_format_to_mtl(fmt) {
        if vk_is_compressed(fmt) {
            let bc = (131..=146).contains(&fmt);
            let supported = if bc {
                #[cfg(target_os = "macos")]
                {
                    true
                }
                #[cfg(not(target_os = "macos"))]
                {
                    dev.apple_gpu_family >= 6 && dev.dev.supportsBCTextureCompression()
                }
            } else {
                true
            };
            if supported {
                optimal = VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT
                    | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT
                    | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT
                    | VK_FORMAT_FEATURE_TRANSFER_DST_BIT;
            }
        } else if vk_is_depth_stencil(fmt) {
            optimal = VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT
                | VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT
                | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT
                | VK_FORMAT_FEATURE_TRANSFER_DST_BIT;
        } else {
            let mut flags = VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT
                | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT
                | VK_FORMAT_FEATURE_TRANSFER_DST_BIT
                | VK_FORMAT_FEATURE_BLIT_SRC_BIT;
            let is_f32 = matches!(fmt, 100 | 103 | 109);
            let is_int = vk_is_integer_format(fmt);
            if !is_int && (!is_f32 || dev.float32_blend) {
                flags |= VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT;
            }
            if fmt != 123 {
                flags |= VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_BLIT_DST_BIT;
                if !is_int && (!is_f32 || dev.float32_blend) {
                    flags |= VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT;
                }
                if !vk_is_srgb_format(fmt) && fmt != 4 {
                    flags |= VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT;
                }
            }
            optimal = flags;
            linear = flags;
        }
    }
    let mut buffer = 0u32;
    if let Some(t) = texel_format(dev, fmt) {
        buffer |= VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT;
        if t.storage {
            buffer |= VK_FORMAT_FEATURE_STORAGE_TEXEL_BUFFER_BIT;
        }
    }
    if vk_format_to_mtl_vertex(fmt).is_some() {
        buffer |= VK_FORMAT_FEATURE_VERTEX_BUFFER_BIT;
    }
    VkFormatProperties {
        linear_tiling_features: linear,
        optimal_tiling_features: optimal,
        buffer_features: buffer,
    }
}

pub fn vk_topology_to_mtl(topology: u32) -> Option<MTLPrimitiveType> {
    Some(match topology {
        0 => MTLPrimitiveType::Point,
        1 => MTLPrimitiveType::Line,
        2 => MTLPrimitiveType::LineStrip,
        3 => MTLPrimitiveType::Triangle,
        4 => MTLPrimitiveType::TriangleStrip,
        _ => return None,
    })
}

pub fn vk_topology_class(topology: u32) -> u8 {
    match topology {
        0 => 1, // Point
        1 | 2 => 2, // Line
        _ => 3, // Triangle
    }
}

pub fn topology_class_to_mtl(cls: u8) -> MTLPrimitiveTopologyClass {
    match cls {
        1 => MTLPrimitiveTopologyClass::Point,
        2 => MTLPrimitiveTopologyClass::Line,
        _ => MTLPrimitiveTopologyClass::Triangle,
    }
}

pub fn vk_cull_mode(mask: u32) -> MTLCullMode {
    match mask & 3 {
        1 => MTLCullMode::Front,
        2 => MTLCullMode::Back,
        _ => MTLCullMode::None,
    }
}

pub fn vk_front_face(ff: u32) -> MTLWinding {
    // Vulkan clip Y is flipped in vertex shaders (or matches Metal screen Y-down),
    // so clockwise screen winding equals MTLWinding::Clockwise.
    if ff == 1 {
        MTLWinding::Clockwise
    } else {
        MTLWinding::CounterClockwise
    }
}

pub fn vk_compare_op(op: u32) -> MTLCompareFunction {
    match op {
        0 => MTLCompareFunction::Never,
        1 => MTLCompareFunction::Less,
        2 => MTLCompareFunction::Equal,
        3 => MTLCompareFunction::LessEqual,
        4 => MTLCompareFunction::Greater,
        5 => MTLCompareFunction::NotEqual,
        6 => MTLCompareFunction::GreaterEqual,
        _ => MTLCompareFunction::Always,
    }
}

pub fn vk_stencil_op(op: u32) -> MTLStencilOperation {
    match op {
        0 => MTLStencilOperation::Keep,
        1 => MTLStencilOperation::Zero,
        2 => MTLStencilOperation::Replace,
        3 => MTLStencilOperation::IncrementClamp,
        4 => MTLStencilOperation::DecrementClamp,
        5 => MTLStencilOperation::Invert,
        6 => MTLStencilOperation::IncrementWrap,
        7 => MTLStencilOperation::DecrementWrap,
        _ => MTLStencilOperation::Keep,
    }
}

pub fn vk_blend_factor(f: u32) -> MTLBlendFactor {
    match f {
        0 => MTLBlendFactor::Zero,
        1 => MTLBlendFactor::One,
        2 => MTLBlendFactor::SourceColor,
        3 => MTLBlendFactor::OneMinusSourceColor,
        4 => MTLBlendFactor::DestinationColor,
        5 => MTLBlendFactor::OneMinusDestinationColor,
        6 => MTLBlendFactor::SourceAlpha,
        7 => MTLBlendFactor::OneMinusSourceAlpha,
        8 => MTLBlendFactor::DestinationAlpha,
        9 => MTLBlendFactor::OneMinusDestinationAlpha,
        10 => MTLBlendFactor::BlendColor,
        11 => MTLBlendFactor::OneMinusBlendColor,
        12 => MTLBlendFactor::BlendAlpha,
        13 => MTLBlendFactor::OneMinusBlendAlpha,
        14 => MTLBlendFactor::SourceAlphaSaturated,
        15 => MTLBlendFactor::Source1Color,
        16 => MTLBlendFactor::OneMinusSource1Color,
        17 => MTLBlendFactor::Source1Alpha,
        18 => MTLBlendFactor::OneMinusSource1Alpha,
        _ => MTLBlendFactor::One,
    }
}

pub fn vk_blend_op(op: u32) -> MTLBlendOperation {
    match op {
        0 => MTLBlendOperation::Add,
        1 => MTLBlendOperation::Subtract,
        2 => MTLBlendOperation::ReverseSubtract,
        3 => MTLBlendOperation::Min,
        4 => MTLBlendOperation::Max,
        _ => MTLBlendOperation::Add,
    }
}

pub fn vk_color_write_mask(mask: u8) -> MTLColorWriteMask {
    let mut out = MTLColorWriteMask::empty();
    if mask & 1 != 0 {
        out |= MTLColorWriteMask::Red;
    }
    if mask & 2 != 0 {
        out |= MTLColorWriteMask::Green;
    }
    if mask & 4 != 0 {
        out |= MTLColorWriteMask::Blue;
    }
    if mask & 8 != 0 {
        out |= MTLColorWriteMask::Alpha;
    }
    out
}

pub fn vk_load_op(op: u32) -> MTLLoadAction {
    match op {
        0 => MTLLoadAction::Load,
        1 => MTLLoadAction::Clear,
        _ => MTLLoadAction::DontCare,
    }
}

pub fn vk_store_op(op: u32) -> MTLStoreAction {
    match op {
        // 0 = VK_ATTACHMENT_STORE_OP_STORE, 1000301000 = VK_ATTACHMENT_STORE_OP_NONE
        // (must not discard unmodified read-only attachments on TBDR).
        0 | 1_000_301_000 => MTLStoreAction::Store,
        _ => MTLStoreAction::DontCare,
    }
}

pub fn vk_address_mode(m: u32) -> MTLSamplerAddressMode {
    match m {
        0 => MTLSamplerAddressMode::Repeat,
        1 => MTLSamplerAddressMode::MirrorRepeat,
        2 => MTLSamplerAddressMode::ClampToEdge,
        #[cfg(target_os = "macos")]
        3 => MTLSamplerAddressMode::ClampToBorderColor,
        #[cfg(not(target_os = "macos"))]
        3 => MTLSamplerAddressMode::ClampToZero,
        4 => MTLSamplerAddressMode::MirrorClampToEdge,
        _ => MTLSamplerAddressMode::ClampToEdge,
    }
}

pub fn vk_min_mag_filter(f: u32) -> MTLSamplerMinMagFilter {
    if f == 1 {
        MTLSamplerMinMagFilter::Linear
    } else {
        MTLSamplerMinMagFilter::Nearest
    }
}

pub fn vk_mip_filter(m: u32) -> MTLSamplerMipFilter {
    if m == 1 {
        MTLSamplerMipFilter::Linear
    } else {
        MTLSamplerMipFilter::Nearest
    }
}

pub fn vk_swizzle(s: u32, identity: MTLTextureSwizzle) -> MTLTextureSwizzle {
    match s {
        0 => identity,
        1 => MTLTextureSwizzle::Zero,
        2 => MTLTextureSwizzle::One,
        3 => MTLTextureSwizzle::Red,
        4 => MTLTextureSwizzle::Green,
        5 => MTLTextureSwizzle::Blue,
        6 => MTLTextureSwizzle::Alpha,
        _ => identity,
    }
}

pub fn vk_swizzle_is_identity(c: VkComponentMapping) -> bool {
    matches!(c.r, 0 | 3) && matches!(c.g, 0 | 4) && matches!(c.b, 0 | 5) && matches!(c.a, 0 | 6)
}
