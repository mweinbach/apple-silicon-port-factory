//! CPU-side mirror of `metal_irconverter_runtime.h`: bind points, descriptor table entry
//! encoding (`IRDescriptorTableSet*`), and draw-parameter structs the converted shaders read.
//!
//! Metal objects are represented by the raw values the shaders consume (`gpuAddress`,
//! `gpuResourceID._impl`), so this module needs no Metal bindings and works in the x86_64 loader.

/// Buffer index of the SM 6.6 `ResourceDescriptorHeap` (`kIRDescriptorHeapBindPoint`).
pub const DESCRIPTOR_HEAP_BIND_POINT: u64 = 0;
/// Buffer index of the SM 6.6 `SamplerDescriptorHeap` (`kIRSamplerHeapBindPoint`).
pub const SAMPLER_HEAP_BIND_POINT: u64 = 1;
/// Buffer index of the top-level argument buffer (`kIRArgumentBufferBindPoint`).
pub const ARGUMENT_BUFFER_BIND_POINT: u64 = 2;
pub const ARGUMENT_BUFFER_HULL_DOMAIN_BIND_POINT: u64 = 3;
/// `IRRuntimeDrawParams` (vertex stage, `kIRArgumentBufferDrawArgumentsBindPoint`).
pub const ARGUMENT_BUFFER_DRAW_ARGUMENTS_BIND_POINT: u64 = 4;
/// `uint16_t` index type (vertex stage, `kIRArgumentBufferUniformsBindPoint`).
pub const ARGUMENT_BUFFER_UNIFORMS_BIND_POINT: u64 = 5;
/// `IRRuntimeVertexBuffers` for geometry emulation (`kIRVertexBufferBindPoint`).
pub const VERTEX_BUFFER_BIND_POINT: u64 = 6;
/// Tessellator lookup tables buffer (`kIRRuntimeTessellatorTablesBindPoint`).
pub const TESSELLATOR_TABLES_BIND_POINT: u64 = 7;
/// First Metal vertex attribute index used for stage-in (`kIRStageInAttributeStartIndex`).
pub const STAGE_IN_ATTRIBUTE_START_INDEX: u64 = 11;

pub const INDIRECT_TRIANGLE_INTERSECTION_FUNCTION_NAME: &str = "irconverter.wrapper.intersection.function.triangle";
pub const INDIRECT_PROCEDURAL_INTERSECTION_FUNCTION_NAME: &str = "irconverter.wrapper.intersection.function.procedural";
pub const TRIANGLE_PASSTHROUGH_GEOMETRY_SHADER: &str = "irconverter_domain_shader_triangle_passthrough";
pub const LINE_PASSTHROUGH_GEOMETRY_SHADER: &str = "irconverter_domain_shader_line_passthrough";
pub const POINT_PASSTHROUGH_GEOMETRY_SHADER: &str = "irconverter_domain_shader_point_passthrough";
pub const FUNCTION_GROUP_RAY_GENERATION: &str = "rayGen";
pub const FUNCTION_GROUP_CLOSEST_HIT: &str = "closestHit";
pub const FUNCTION_GROUP_MISS: &str = "miss";

/// `kIRNonIndexedDraw`.
pub const NON_INDEXED_DRAW: u16 = 0;

/// Size of one descriptor in a descriptor heap / table (`sizeof(IRDescriptorTableEntry)`), i.e.
/// the `GetDescriptorHandleIncrementSize` the D3D12 layer should report for shader-visible heaps.
pub const DESCRIPTOR_TABLE_ENTRY_SIZE: usize = 24;

pub(crate) const BUF_SIZE_MASK: u64 = 0xffff_ffff;
pub(crate) const TEX_VIEW_OFFSET: u64 = 32;
pub(crate) const TEX_VIEW_MASK: u64 = 0xff;
/// Bits `40..46` of `IRDescriptorTableEntry.metadata` carry [`SwTypedFormat`] (`0` = native
/// Metal hardware `MTLTextureTypeTextureBuffer`, non-zero = software raw-buffer decode/encode
/// in [`crate::air_tbuf`] for views exceeding Metal's `maxTextureBufferWidth` or lacking
/// hardware pixel-format support such as `R32G32B32_*` on Apple7–9).
pub const SW_FORMAT_OFFSET: u64 = 40;
pub const SW_FORMAT_MASK: u64 = 0x3f;
/// Bits `48..60` of `IRDescriptorTableEntry.metadata` carry the 12-bit D3D12
/// `Shader4ComponentMapping` swizzle when [`SW_FORMAT_OFFSET`] is non-zero.
pub const SWIZZLE_OFFSET: u64 = 48;
pub const SWIZZLE_MASK: u64 = 0xfff;
/// 12-bit identity `Shader4ComponentMapping` (`R=0, G=1, B=2, A=3`, i.e., `0x1688 & 0xfff`).
pub const DEFAULT_SWIZZLE: u32 = 0x0688;
/// Bit `63` of `IRDescriptorTableEntry.metadata` marks a typed buffer view.
pub const TYPED_BUFFER_OFFSET: u64 = 63;

/// Software typed-buffer format tag packed in bits `40..46` of
/// `IRDescriptorTableEntry.metadata`. `Native` (`0`) selects the unmodified Metal
/// `texture_buffer_1d` hardware fast path.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwTypedFormat {
    Native = 0,
    // 32-bit float
    R32Float = 1,
    R32G32Float = 2,
    R32G32B32Float = 3,
    R32G32B32A32Float = 4,
    // 16-bit float
    R16Float = 5,
    R16G16Float = 6,
    R16G16B16A16Float = 7,
    // 8-bit UNORM / SNORM
    R8Unorm = 8,
    R8G8Unorm = 9,
    R8G8B8A8Unorm = 10,
    B8G8R8A8Unorm = 11,
    R8Snorm = 12,
    R8G8Snorm = 13,
    R8G8B8A8Snorm = 14,
    // 16-bit UNORM / SNORM
    R16Unorm = 15,
    R16G16Unorm = 16,
    R16G16B16A16Unorm = 17,
    R16Snorm = 18,
    R16G16Snorm = 19,
    R16G16B16A16Snorm = 20,
    // Packed float / unorm
    R10G10B10A2Unorm = 21,
    R11G11B10Float = 22,
    // 32-bit UINT / SINT
    R32Uint = 23,
    R32G32Uint = 24,
    R32G32B32Uint = 25,
    R32G32B32A32Uint = 26,
    R32Sint = 27,
    R32G32Sint = 28,
    R32G32B32Sint = 29,
    R32G32B32A32Sint = 30,
    // 16-bit UINT / SINT
    R16Uint = 31,
    R16G16Uint = 32,
    R16G16B16A16Uint = 33,
    R16Sint = 34,
    R16G16Sint = 35,
    R16G16B16A16Sint = 36,
    // 8-bit UINT / SINT
    R8Uint = 37,
    R8G8Uint = 38,
    R8G8B8A8Uint = 39,
    R8Sint = 40,
    R8G8Sint = 41,
    R8G8B8A8Sint = 42,
    // Packed UINT
    R10G10B10A2Uint = 43,
    // Extra 8-bit variants
    B8G8R8X8Unorm = 44,
    A8Unorm = 45,
    R8G8B8A8UnormSrgb = 46,
    B8G8R8A8UnormSrgb = 47,
}

impl SwTypedFormat {
    /// Map a `DXGI_FORMAT` enum value to its software typed-buffer format tag and bytes-per-element.
    pub const fn from_dxgi(dxgi: u32) -> Option<(Self, u64)> {
        Some(match dxgi {
            2 => (Self::R32G32B32A32Float, 16),
            3 => (Self::R32G32B32A32Uint, 16),
            4 => (Self::R32G32B32A32Sint, 16),
            6 => (Self::R32G32B32Float, 12),
            7 => (Self::R32G32B32Uint, 12),
            8 => (Self::R32G32B32Sint, 12),
            10 => (Self::R16G16B16A16Float, 8),
            11 => (Self::R16G16B16A16Unorm, 8),
            12 => (Self::R16G16B16A16Uint, 8),
            13 => (Self::R16G16B16A16Snorm, 8),
            14 => (Self::R16G16B16A16Sint, 8),
            16 => (Self::R32G32Float, 8),
            17 => (Self::R32G32Uint, 8),
            18 => (Self::R32G32Sint, 8),
            24 => (Self::R10G10B10A2Unorm, 4),
            25 => (Self::R10G10B10A2Uint, 4),
            26 => (Self::R11G11B10Float, 4),
            28 => (Self::R8G8B8A8Unorm, 4),
            29 => (Self::R8G8B8A8UnormSrgb, 4),
            30 => (Self::R8G8B8A8Uint, 4),
            31 => (Self::R8G8B8A8Snorm, 4),
            32 => (Self::R8G8B8A8Sint, 4),
            34 => (Self::R16G16Float, 4),
            35 => (Self::R16G16Unorm, 4),
            36 => (Self::R16G16Uint, 4),
            37 => (Self::R16G16Snorm, 4),
            38 => (Self::R16G16Sint, 4),
            41 => (Self::R32Float, 4),
            42 => (Self::R32Uint, 4),
            43 => (Self::R32Sint, 4),
            49 => (Self::R8G8Unorm, 2),
            50 => (Self::R8G8Uint, 2),
            51 => (Self::R8G8Snorm, 2),
            52 => (Self::R8G8Sint, 2),
            54 => (Self::R16Float, 2),
            56 => (Self::R16Unorm, 2),
            57 => (Self::R16Uint, 2),
            58 => (Self::R16Snorm, 2),
            59 => (Self::R16Sint, 2),
            61 => (Self::R8Unorm, 1),
            62 => (Self::R8Uint, 1),
            63 => (Self::R8Snorm, 1),
            64 => (Self::R8Sint, 1),
            65 => (Self::A8Unorm, 1),
            87 => (Self::B8G8R8A8Unorm, 4),
            88 => (Self::B8G8R8X8Unorm, 4),
            91 => (Self::B8G8R8A8UnormSrgb, 4),
            _ => return None,
        })
    }

    /// Bytes per element for a software typed-buffer format (`0` for [`Self::Native`]).
    pub const fn bpe(self) -> u64 {
        match self {
            Self::Native => 0,
            Self::R8Unorm | Self::R8Snorm | Self::R8Uint | Self::R8Sint | Self::A8Unorm => 1,
            Self::R16Float
            | Self::R16Unorm
            | Self::R16Snorm
            | Self::R16Uint
            | Self::R16Sint
            | Self::R8G8Unorm
            | Self::R8G8Snorm
            | Self::R8G8Uint
            | Self::R8G8Sint => 2,
            Self::R32Float
            | Self::R32Uint
            | Self::R32Sint
            | Self::R16G16Float
            | Self::R16G16Unorm
            | Self::R16G16Snorm
            | Self::R16G16Uint
            | Self::R16G16Sint
            | Self::R8G8B8A8Unorm
            | Self::B8G8R8A8Unorm
            | Self::B8G8R8X8Unorm
            | Self::R8G8B8A8UnormSrgb
            | Self::B8G8R8A8UnormSrgb
            | Self::R8G8B8A8Snorm
            | Self::R8G8B8A8Uint
            | Self::R8G8B8A8Sint
            | Self::R10G10B10A2Unorm
            | Self::R10G10B10A2Uint
            | Self::R11G11B10Float => 4,
            Self::R32G32Float
            | Self::R32G32Uint
            | Self::R32G32Sint
            | Self::R16G16B16A16Float
            | Self::R16G16B16A16Unorm
            | Self::R16G16B16A16Snorm
            | Self::R16G16B16A16Uint
            | Self::R16G16B16A16Sint => 8,
            Self::R32G32B32Float | Self::R32G32B32Uint | Self::R32G32B32Sint => 12,
            Self::R32G32B32A32Float | Self::R32G32B32A32Uint | Self::R32G32B32A32Sint => 16,
        }
    }
}

/// `IRDescriptorTableEntry`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DescriptorTableEntry {
    pub gpu_va: u64,
    pub texture_view_id: u64,
    pub metadata: u64,
}

/// `IRBufferView` without Metal objects: addresses/IDs supplied by the caller.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BufferView {
    /// `buffer.gpuAddress + bufferOffset`.
    pub gpu_va: u64,
    /// Size in bytes visible to the shader (bounds checks use the low 32 bits).
    pub size: u64,
    /// `gpuResourceID._impl` of a texture-buffer view for typed buffers / append counters (0 if none).
    pub texture_buffer_view_id: u64,
    /// Element offset of the view inside the texture buffer (8 bits).
    pub texture_view_offset_in_elements: u32,
    /// True for typed buffers (`Buffer<T>` / `RWBuffer<T>`) accessed through the texture view.
    pub typed_buffer: bool,
}

/// `IRDescriptorTableGetBufferMetadata`.
pub fn buffer_metadata(size: u64, texture_view_offset_in_elements: u32, typed_buffer: bool) -> u64 {
    (size & BUF_SIZE_MASK)
        | ((texture_view_offset_in_elements as u64 & TEX_VIEW_MASK) << TEX_VIEW_OFFSET)
        | ((typed_buffer as u64) << TYPED_BUFFER_OFFSET)
}

/// Native texture buffer with a non-identity SRV mapping. Metal applies that
/// mapping even to out-of-range reads. Preserve the underlying format so
/// native DXIL can return the unmapped missing-channel defaults. The software
/// format field remains zero and MSC still reads the texture. Bits 48..54
/// overlap the mapping field used only by software descriptors. The native
/// width comes from the texture, so saturate the auxiliary byte count.
pub fn buffer_metadata_mapped(size: u64, format: SwTypedFormat) -> u64 {
    buffer_metadata_mapped_with_prefix(size, format, 0)
}

/// [`buffer_metadata_mapped`] with an 8-bit element bias (`0..=255`) inside an
/// aligned texture-buffer view (native-only; MSC 4.0.1 ignores the prefix on
/// ordinary typed buffers).
pub fn buffer_metadata_mapped_with_prefix(size: u64, format: SwTypedFormat, prefix: u32) -> u64 {
    debug_assert!(format != SwTypedFormat::Native);
    buffer_metadata(size.min(BUF_SIZE_MASK), prefix, true) | ((format as u64) << SWIZZLE_OFFSET)
}

/// Native R32 integer UAV. Its exact word range is also accessible through
/// gpu_va. Bit 54 distinguishes this from a mapped native SRV of the same
/// format. Only interpret this bit when the software format field is zero.
pub fn buffer_metadata_word_uav(size: u64, signed: bool) -> u64 {
    buffer_metadata_word_uav_with_prefix(size, signed, 0)
}

/// [`buffer_metadata_word_uav`] with an 8-bit element bias (`0..=255`) inside
/// an aligned texture-buffer view while `gpu_va` and `size` retain the exact
/// unaligned writable word range (native-only).
pub fn buffer_metadata_word_uav_with_prefix(size: u64, signed: bool, prefix: u32) -> u64 {
    let format = if signed {
        SwTypedFormat::R32Sint
    } else {
        SwTypedFormat::R32Uint
    };
    buffer_metadata_mapped_with_prefix(size, format, prefix) | (1 << (SWIZZLE_OFFSET + 6))
}

/// Metadata encoding for a software-emulated typed buffer view (oversized `> 2^28` elements or
/// format unsupported by native Metal texture buffers such as `R32G32B32_*` on Apple7–9).
pub fn buffer_metadata_sw(size: u64, sw_format: SwTypedFormat, swizzle_12bit: u32) -> u64 {
    (size & BUF_SIZE_MASK)
        | (((sw_format as u64) & SW_FORMAT_MASK) << SW_FORMAT_OFFSET)
        | (((swizzle_12bit as u64) & SWIZZLE_MASK) << SWIZZLE_OFFSET)
        | (1u64 << TYPED_BUFFER_OFFSET)
}

impl DescriptorTableEntry {
    /// Null descriptor.
    pub const NULL: Self = Self { gpu_va: 0, texture_view_id: 0, metadata: 0 };

    /// `IRDescriptorTableSetBuffer` (raw buffers, structured buffers, CBVs).
    pub fn buffer(gpu_va: u64, metadata: u64) -> Self {
        Self { gpu_va, texture_view_id: 0, metadata }
    }

    /// `IRDescriptorTableSetBufferView`.
    pub fn buffer_view(v: &BufferView) -> Self {
        Self {
            gpu_va: v.gpu_va,
            texture_view_id: v.texture_buffer_view_id,
            metadata: buffer_metadata(v.size, v.texture_view_offset_in_elements, v.typed_buffer),
        }
    }

    /// `IRDescriptorTableSetTexture(entry, texture, minLODClamp, metadata)`;
    /// `texture_resource_id` is `texture.gpuResourceID._impl`. `metadata` must currently be 0.
    pub fn texture(texture_resource_id: u64, min_lod_clamp: f32, metadata: u32) -> Self {
        Self {
            gpu_va: 0,
            texture_view_id: texture_resource_id,
            metadata: min_lod_clamp.to_bits() as u64 | ((metadata as u64) << 32),
        }
    }

    /// `IRDescriptorTableSetSampler(entry, sampler, lodBias)`;
    /// `sampler_resource_id` is `sampler.gpuResourceID._impl`.
    pub fn sampler(sampler_resource_id: u64, lod_bias: f32) -> Self {
        Self { gpu_va: sampler_resource_id, texture_view_id: 0, metadata: lod_bias.to_bits() as u64 }
    }

    pub fn to_bytes(&self) -> [u8; 24] {
        let mut b = [0u8; 24];
        b[0..8].copy_from_slice(&self.gpu_va.to_le_bytes());
        b[8..16].copy_from_slice(&self.texture_view_id.to_le_bytes());
        b[16..24].copy_from_slice(&self.metadata.to_le_bytes());
        b
    }
}

/// `IRRuntimeVertexBuffer`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuntimeVertexBuffer {
    pub addr: u64,
    pub length: u32,
    pub stride: u32,
}

impl RuntimeVertexBuffer {
    pub fn to_bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0..8].copy_from_slice(&self.addr.to_le_bytes());
        b[8..12].copy_from_slice(&self.length.to_le_bytes());
        b[12..16].copy_from_slice(&self.stride.to_le_bytes());
        b
    }
}

/// `IRRuntimeDrawArgument`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuntimeDrawArgument {
    pub vertex_count_per_instance: u32,
    pub instance_count: u32,
    pub start_vertex_location: u32,
    pub start_instance_location: u32,
}

/// `IRRuntimeDrawIndexedArgument`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuntimeDrawIndexedArgument {
    pub index_count_per_instance: u32,
    pub instance_count: u32,
    pub start_index_location: u32,
    pub base_vertex_location: i32,
    pub start_instance_location: u32,
}

/// `IRRuntimeDrawParams` (a union; 20 bytes). Bind with `setVertexBytes` at
/// [`ARGUMENT_BUFFER_DRAW_ARGUMENTS_BIND_POINT`] when the vertex shader reflection says
/// `needs_draw_params`.
#[repr(C)]
#[derive(Clone, Copy)]
pub union RuntimeDrawParams {
    pub draw: RuntimeDrawArgument,
    pub draw_indexed: RuntimeDrawIndexedArgument,
}

impl RuntimeDrawParams {
    pub fn to_bytes(&self) -> [u8; 20] {
        // SAFETY: both variants are plain u32 data; the union is 20 bytes.
        unsafe { std::mem::transmute_copy(self) }
    }
}

/// `IRMetalIndexToIRIndex`: `MTLIndexType` (UInt16 = 0, UInt32 = 1) to the value bound at
/// [`ARGUMENT_BUFFER_UNIFORMS_BIND_POINT`]; non-indexed draws bind [`NON_INDEXED_DRAW`].
pub fn metal_index_type_to_ir(mtl_index_type: u64) -> u16 {
    (mtl_index_type + 1) as u16
}

/// `IRRuntimeDrawInfo` (geometry/tessellation emulation and mesh pipelines).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuntimeDrawInfo {
    pub index_type: u16,
    pub primitive_topology: u8,
    pub threads_per_patch: u8,
    pub max_input_primitives_per_mesh_threadgroup: u16,
    pub object_threadgroup_vertex_stride: u16,
    pub mesh_threadgroup_primitive_stride: u16,
    pub gs_instance_count: u16,
    pub patches_per_object_threadgroup: u16,
    pub input_control_points_per_patch: u16,
    pub index_buffer: u64,
}

impl RuntimeDrawInfo {
    pub fn to_bytes(&self) -> [u8; 24] {
        let mut b = [0u8; 24];
        b[0..2].copy_from_slice(&self.index_type.to_le_bytes());
        b[2] = self.primitive_topology;
        b[3] = self.threads_per_patch;
        b[4..6].copy_from_slice(&self.max_input_primitives_per_mesh_threadgroup.to_le_bytes());
        b[6..8].copy_from_slice(&self.object_threadgroup_vertex_stride.to_le_bytes());
        b[8..10].copy_from_slice(&self.mesh_threadgroup_primitive_stride.to_le_bytes());
        b[10..12].copy_from_slice(&self.gs_instance_count.to_le_bytes());
        b[12..14].copy_from_slice(&self.patches_per_object_threadgroup.to_le_bytes());
        b[14..16].copy_from_slice(&self.input_control_points_per_patch.to_le_bytes());
        b[16..24].copy_from_slice(&self.index_buffer.to_le_bytes());
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn layouts_match_runtime_header() {
        assert_eq!(size_of::<DescriptorTableEntry>(), DESCRIPTOR_TABLE_ENTRY_SIZE);
        assert_eq!(size_of::<RuntimeDrawParams>(), 20);
        assert_eq!(size_of::<RuntimeVertexBuffer>(), 16);
        assert_eq!(size_of::<RuntimeDrawInfo>(), 24);
    }

    #[test]
    fn encodings_match_runtime_header() {
        let e = DescriptorTableEntry::buffer_view(&BufferView {
            gpu_va: 0x1000,
            size: 0x1_0000_0040,
            texture_buffer_view_id: 7,
            texture_view_offset_in_elements: 0x1ff,
            typed_buffer: true,
        });
        assert_eq!(e.metadata, 0x40 | (0xff << 32) | (1 << 63));
        assert_eq!(e.texture_view_id, 7);
        let t = DescriptorTableEntry::texture(42, 1.5, 0);
        assert_eq!(t, DescriptorTableEntry { gpu_va: 0, texture_view_id: 42, metadata: 1.5f32.to_bits() as u64 });
        let s = DescriptorTableEntry::sampler(9, -0.5);
        assert_eq!(s, DescriptorTableEntry { gpu_va: 9, texture_view_id: 0, metadata: (-0.5f32).to_bits() as u64 });
        assert_eq!(metal_index_type_to_ir(1), 2);
    }
}
