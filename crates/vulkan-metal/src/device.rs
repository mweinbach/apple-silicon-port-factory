//! Vulkan instance, physical device, logical device, and global object registry.

use crate::command::{VkCommandBufferObj, VkCommandPoolObj};
use crate::descriptor::{
    VkDescriptorPoolObj, VkDescriptorSetLayoutObj, VkDescriptorSetObj,
    VkDescriptorUpdateTemplateObj, VkPipelineLayoutObj,
};
use crate::handles::HandleTable;
use crate::memory::VkDeviceMemoryObj;
use crate::pipeline::{
    VkFramebufferObj, VkPipelineCacheObj, VkPipelineObj, VkRenderPassObj, VkShaderModuleObj,
};
use crate::query::VkQueryPoolObj;
use crate::programs::statistics_programs_available;
use crate::queue::VkQueueObj;
use crate::raytracing::{VkAccelerationStructureObj, VkDeferredOperationObj};
use crate::resource::{VkBufferObj, VkImageObj, VkImageViewObj, VkSamplerObj};
use crate::swapchain::{VkSurfaceObj, VkSwapchainObj};
use crate::sync::{VkEventObj, VkFenceObj, VkSemaphoreObj};
use crate::texel_buffer::VkBufferViewObj;
use crate::vk::*;
use metal_core::{device, m41, Device};
use dxil_metal::hash::hash128;
use objc2_metal::MTLDevice;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{Arc, OnceLock};

pub const API_VERSION: u32 = make_api_version(0, 1, 3, 290);
pub const DRIVER_VERSION: u32 = make_api_version(0, 0, 1, 0);
pub const QUEUE_COUNT: u32 = 4;

pub const INSTANCE_EXTENSIONS: &[(&str, u32)] = &[
    ("VK_KHR_surface", 25),
    ("VK_EXT_metal_surface", 1),
    ("VK_KHR_get_surface_capabilities2", 1),
    ("VK_KHR_get_physical_device_properties2", 2),
    ("VK_KHR_portability_enumeration", 1),
    ("VK_KHR_device_group_creation", 1),
];

pub const DEVICE_EXTENSIONS: &[(&str, u32)] = &[
    ("VK_KHR_swapchain", 70),
    ("VK_KHR_dynamic_rendering", 1),
    ("VK_KHR_synchronization2", 1),
    ("VK_KHR_timeline_semaphore", 2),
    ("VK_KHR_copy_commands2", 1),
    ("VK_KHR_create_renderpass2", 1),
    ("VK_KHR_depth_stencil_resolve", 1),
    ("VK_KHR_maintenance1", 2),
    ("VK_KHR_maintenance2", 1),
    ("VK_KHR_maintenance3", 1),
    ("VK_KHR_maintenance4", 2),
    ("VK_KHR_dedicated_allocation", 3),
    ("VK_KHR_get_memory_requirements2", 1),
    ("VK_KHR_bind_memory2", 1),
    ("VK_KHR_driver_properties", 1),
    ("VK_KHR_shader_float_controls", 4),
    ("VK_KHR_spirv_1_4", 1),
    ("VK_KHR_sampler_mirror_clamp_to_edge", 3),
    ("VK_KHR_portability_subset", 1),
    ("VK_KHR_image_format_list", 1),
    ("VK_KHR_storage_buffer_storage_class", 1),
    ("VK_KHR_16bit_storage", 1),
    ("VK_KHR_8bit_storage", 1),
    ("VK_KHR_uniform_buffer_standard_layout", 1),
    ("VK_KHR_shader_non_semantic_info", 1),
    ("VK_KHR_device_group", 4),
    ("VK_EXT_extended_dynamic_state", 1),
    ("VK_EXT_extended_dynamic_state2", 1),
    ("VK_EXT_extended_dynamic_state3", 1),
    ("VK_EXT_scalar_block_layout", 1),
    ("VK_EXT_descriptor_indexing", 2),
    ("VK_EXT_host_query_reset", 1),
    ("VK_KHR_buffer_device_address", 1),
    ("VK_KHR_descriptor_update_template", 1),
    ("VK_KHR_deferred_host_operations", 4),
    ("VK_EXT_mesh_shader", 1),
    ("VK_KHR_sampler_ycbcr_conversion", 14),
];

pub const RT_DEVICE_EXTENSIONS: &[(&str, u32)] = &[
    ("VK_KHR_acceleration_structure", 13),
    ("VK_KHR_ray_query", 1),
    ("VK_KHR_ray_tracing_pipeline", 1),
];

/// `minLod` needs the Metal 4.1 texture view property, which `Apple9` and earlier ignore.
pub fn supports_image_view_min_lod(dev: &Device) -> bool {
    dev.apple10
        && m41::view_min_lod_selector_available()
        && m41::enabled_unless_disabled("PORT_METAL41_VIEW_MIN_LOD")
}

/// Every extension available on `dev`.
pub fn device_extensions(dev: &Device) -> Vec<(&'static str, u32)> {
    let mut all = DEVICE_EXTENSIONS.to_vec();
    if dev.dev.supportsRaytracing() {
        all.extend_from_slice(RT_DEVICE_EXTENSIONS);
    }
    if supports_image_view_min_lod(dev) {
        all.push(("VK_EXT_image_view_min_lod", 1));
    }
    all
}

/// SPIR-V `RoundingModeRTZ 16` compiles as an MSL 4.1 option. Sealed playback reports what
/// the bundle's target could have used, so an application makes the same choice there.
fn supports_rtz_half() -> bool {
    dxil_metal::native::native_target().is_ok_and(|t| t.msl.std_version == "metal4.1")
}

pub struct VkInstanceObj {
    pub physical_handle: usize,
    pub enabled_extensions: HashSet<String>,
}

pub struct VkPhysicalDeviceObj {
    pub dev: &'static Device,
}

impl VkPhysicalDeviceObj {
    pub fn properties(&self) -> VkPhysicalDeviceProperties {
        let mut p = VkPhysicalDeviceProperties {
            api_version: API_VERSION,
            driver_version: DRIVER_VERSION,
            vendor_id: 0x106B, // Apple Inc.
            device_id: (self.dev.registry_id & 0xFFFF_FFFF) as u32,
            device_type: 1, // VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU
            device_name: [0; VK_MAX_PHYSICAL_DEVICE_NAME_SIZE],
            pipeline_cache_uuid: hash128(
                format!("port-vulkan-metal/v1/{}/{}", self.dev.name, self.dev.apple_gpu_family)
                    .as_bytes(),
            )
            .to_le_bytes(),
            limits: VkPhysicalDeviceLimits::default(),
            sparse_properties: VkPhysicalDeviceSparseProperties::default(),
        };
        copy_cstr(&mut p.device_name, &format!("{} (vulkan-metal)", self.dev.name));
        let tg = self.dev.dev.maxThreadsPerThreadgroup();
        let l = &mut p.limits;
        l.max_image_dimension_1d = 16384;
        l.max_image_dimension_2d = 16384;
        l.max_image_dimension_3d = 2048;
        l.max_image_dimension_cube = 16384;
        l.max_image_array_layers = 2048;
        l.max_texel_buffer_elements = 65536;
        l.max_uniform_buffer_range = 65536;
        l.max_storage_buffer_range = (self.dev.dev.maxBufferLength() as u64).min(u32::MAX as u64) as u32;
        l.max_push_constants_size = 4096;
        l.max_memory_allocation_count = 65536;
        l.max_sampler_allocation_count = 4096;
        l.buffer_image_granularity = 256;
        l.max_bound_descriptor_sets = 8;
        l.max_per_stage_descriptor_samplers = 16;
        l.max_per_stage_descriptor_uniform_buffers = 29;
        l.max_per_stage_descriptor_storage_buffers = 29;
        l.max_per_stage_descriptor_sampled_images = 128;
        l.max_per_stage_descriptor_storage_images = 128;
        l.max_per_stage_descriptor_input_attachments = 8;
        l.max_per_stage_resources = 173;
        l.max_descriptor_set_samplers = 16;
        l.max_descriptor_set_uniform_buffers = 29;
        l.max_descriptor_set_uniform_buffers_dynamic = 16;
        l.max_descriptor_set_storage_buffers = 29;
        l.max_descriptor_set_storage_buffers_dynamic = 16;
        l.max_descriptor_set_sampled_images = 128;
        l.max_descriptor_set_storage_images = 128;
        l.max_descriptor_set_input_attachments = 8;
        l.max_vertex_input_attributes = 31;
        l.max_vertex_input_bindings = 16;
        l.max_vertex_input_attribute_offset = 4095;
        l.max_vertex_input_binding_stride = 4096;
        l.max_vertex_output_components = 124;
        l.max_fragment_input_components = 124;
        l.max_fragment_output_attachments = 8;
        l.max_fragment_dual_src_attachments = 1;
        l.max_fragment_combined_output_resources = 16;
        l.max_compute_shared_memory_size = self.dev.dev.maxThreadgroupMemoryLength() as u32;
        l.max_compute_work_group_count = [65535, 65535, 65535];
        l.max_compute_work_group_invocations = 1024;
        l.max_compute_work_group_size = [tg.width as u32, tg.height as u32, tg.depth as u32];
        l.sub_pixel_precision_bits = 8;
        l.sub_texel_precision_bits = 8;
        l.mipmap_precision_bits = 8;
        l.max_draw_indexed_index_value = u32::MAX;
        l.max_draw_indirect_count = 65535;
        l.max_sampler_lod_bias = 15.0;
        l.max_sampler_anisotropy = 16.0;
        l.max_viewports = 1;
        l.max_viewport_dimensions = [16384, 16384];
        l.viewport_bounds_range = [-32768.0, 32767.0];
        l.viewport_sub_pixel_bits = 8;
        l.min_memory_map_alignment = 256;
        l.min_texel_buffer_offset_alignment = 256;
        l.min_uniform_buffer_offset_alignment = 256;
        l.min_storage_buffer_offset_alignment = 256;
        l.min_texel_offset = -8;
        l.max_texel_offset = 7;
        l.min_texel_gather_offset = -8;
        l.max_texel_gather_offset = 7;
        l.min_interpolation_offset = -0.5;
        l.max_interpolation_offset = 0.4375;
        l.sub_pixel_interpolation_offset_bits = 4;
        l.max_framebuffer_width = 16384;
        l.max_framebuffer_height = 16384;
        l.max_framebuffer_layers = 2048;
        l.framebuffer_color_sample_counts = 0b101; // 1, 4
        l.framebuffer_depth_sample_counts = 0b101;
        l.framebuffer_stencil_sample_counts = 0b101;
        l.framebuffer_no_attachments_sample_counts = 0b101;
        l.max_color_attachments = 8;
        l.sampled_image_color_sample_counts = 0b101;
        l.sampled_image_integer_sample_counts = 0b101;
        l.sampled_image_depth_sample_counts = 0b101;
        l.sampled_image_stencil_sample_counts = 0b101;
        l.storage_image_sample_counts = 0b1;
        l.max_sample_mask_words = 1;
        let ts_freq = self.dev.dev.queryTimestampFrequency();
        if ts_freq > 0 {
            l.timestamp_compute_and_graphics = VK_TRUE;
            l.timestamp_period = (1_000_000_000.0 / ts_freq as f64) as f32;
        } else {
            l.timestamp_compute_and_graphics = VK_FALSE;
            l.timestamp_period = 1.0;
        }
        l.max_clip_distances = 8;
        l.discrete_queue_priorities = 2;
        l.point_size_range = [1.0, 511.0];
        l.line_width_range = [1.0, 1.0];
        l.point_size_granularity = 1.0;
        l.line_width_granularity = 1.0;
        l.standard_sample_locations = VK_TRUE;
        l.optimal_buffer_copy_offset_alignment = 16;
        l.optimal_buffer_copy_row_pitch_alignment = 16;
        l.non_coherent_atom_size = 64;
        p.sparse_properties.residency_aligned_mip_size = VK_FALSE;
        // Kept false: `dxil-metal` `sparse_texture_v1` requires non-strict filtering, Metal 4.1
        // defines no strict placement-sparse residency property, and live MSL 4.1 probes on
        // Apple M3 Ultra show (1) same-kernel writes to unmapped placement-sparse `MTLBuffer`
        // pages forward on the adjacent word `b[1]` (`0x22222222` / `0x44444444`) even under
        // `device volatile coherent(device) uint*` unless bracketed by `thread_scope_device`
        // `seq_cst` fences or `atomic_*`, (2) `texture2d::write` + `fence()` + `read` (and
        // `sparse_read().value()`, even while `resident() == 0`) forwards written values on
        // unmapped tiles, and (3) unmapped sampled `Depth32Float` reads `(0, 0, 0, 0)`.
        p.sparse_properties.residency_non_resident_strict = VK_FALSE;
        p
    }

    pub fn features(&self) -> VkPhysicalDeviceFeatures {
        let mut f = VkPhysicalDeviceFeatures::default();
        // Standard core 1.0 feature indices from VkPhysicalDeviceFeatures.
        f.fields[0] = VK_TRUE; // robustBufferAccess
        f.fields[1] = VK_TRUE; // fullDrawIndexUint32
        f.fields[2] = VK_TRUE; // imageCubeArray
        f.fields[3] = VK_TRUE; // independentBlend
        f.fields[4] = VK_TRUE; // geometryShader
        f.fields[5] = VK_TRUE; // tessellationShader
        f.fields[11] = VK_TRUE; // depthClamp
        f.fields[12] = VK_TRUE; // depthBiasClamp
        f.fields[13] = VK_TRUE; // fillModeNonSolid
        f.fields[14] = VK_TRUE; // depthBounds
        f.fields[15] = VK_FALSE; // wideLines
        f.fields[16] = VK_TRUE; // largePoints
        f.fields[17] = VK_FALSE; // alphaToOne
        f.fields[19] = VK_TRUE; // samplerAnisotropy
        f.fields[20] = VK_TRUE; // textureCompressionETC2
        f.fields[21] = VK_TRUE; // textureCompressionASTC_LDR
        #[cfg(target_os = "macos")]
        {
            f.fields[22] = VK_TRUE; // textureCompressionBC
        }
        #[cfg(not(target_os = "macos"))]
        {
            f.fields[22] = if self.dev.apple_gpu_family >= 6
                && self.dev.dev.supportsBCTextureCompression()
            {
                VK_TRUE
            } else {
                VK_FALSE
            };
        }
        f.fields[23] = VK_TRUE; // occlusionQueryPrecise
        // Enabled when unsealed: all 11 core bits (`0x07FF`) are measured directly without
        // `MTLCommonCounterSetStatistic` (bits 0..5 & 8..10 via exact draw/dispatch/stage
        // counters, bit 6 via GPU Sutherland-Hodgman clipping, bit 7 via a lazily-compiled
        // SIMD-reduced 64-bit fragment atomic counter). Sealed playback without the bundled
        // statistics programs (`PORT_VULKAN_SEALED_STATS`) keeps `VK_FALSE` and only allows
        // the 9 uninstrumented bits (`0x073F`).
        f.fields[24] = u32::from(statistics_programs_available()); // pipelineStatisticsQuery
        f.fields[25] = VK_TRUE; // vertexPipelineStoresAndAtomics
        f.fields[26] = VK_TRUE; // fragmentStoresAndAtomics
        f.fields[29] = VK_TRUE; // shaderStorageImageExtendedFormats
        f.fields[31] = VK_TRUE; // shaderStorageImageReadWithoutFormat
        f.fields[32] = VK_TRUE; // shaderStorageImageWriteWithoutFormat
        f.fields[33] = VK_TRUE; // shaderUniformBufferArrayDynamicIndexing
        f.fields[34] = VK_TRUE; // shaderSampledImageArrayDynamicIndexing
        f.fields[35] = VK_TRUE; // shaderStorageBufferArrayDynamicIndexing
        f.fields[36] = VK_TRUE; // shaderStorageImageArrayDynamicIndexing
        f.fields[37] = VK_TRUE; // shaderClipDistance
        f.fields[40] = VK_TRUE; // shaderInt64
        f.fields[41] = VK_TRUE; // shaderInt16
        f.fields[42] = VK_TRUE; // shaderResourceResidency
        f.fields[44] = VK_TRUE; // sparseBinding
        f.fields[45] = VK_TRUE; // sparseResidencyBuffer
        f.fields[46] = VK_TRUE; // sparseResidencyImage2D
        f.fields[52] = VK_TRUE; // sparseResidencyAliased
        f
    }

    pub unsafe fn fill_features_pnext(&self, mut p_next: *mut c_void) {
        let mut hops = 0usize;
        while !p_next.is_null() && hops < 64 {
            let hdr = rd(p_next as *const VkBaseOutStructure);
            match hdr.s_type {
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES
                | VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DYNAMIC_RENDERING_FEATURES
                | VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SYNCHRONIZATION_2_FEATURES
                | VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_4_FEATURES
                | VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_FEATURES_EXT
                | VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_UNIFORM_BUFFER_STANDARD_LAYOUT_FEATURES
                | VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SCALAR_BLOCK_LAYOUT_FEATURES
                | VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_HOST_QUERY_RESET_FEATURES
                | VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SAMPLER_YCBCR_CONVERSION_FEATURES => {
                    // Single VkBool32 at offset 16.
                    wr((p_next as *mut u8).add(16) as *mut u32, VK_TRUE);
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_IMAGE_VIEW_MIN_LOD_FEATURES_EXT => {
                    let v = u32::from(supports_image_view_min_lod(self.dev));
                    wr((p_next as *mut u8).add(16) as *mut u32, v);
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_2_FEATURES_EXT => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    wr(base.add(0), VK_TRUE);  // extendedDynamicState2
                    wr(base.add(1), VK_FALSE); // extendedDynamicState2LogicOp
                    wr(base.add(2), VK_TRUE);  // extendedDynamicState2PatchControlPoints
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_FEATURES_EXT => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    for i in 0..31 {
                        wr(base.add(i), VK_FALSE);
                    }
                    wr(base.add(1), VK_TRUE);  // extendedDynamicState3DepthClampEnable
                    wr(base.add(2), VK_TRUE);  // extendedDynamicState3PolygonMode
                    wr(base.add(14), VK_TRUE); // extendedDynamicState3DepthClipEnable
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    wr(base.add(0), VK_TRUE);  // bufferDeviceAddress
                    wr(base.add(1), VK_FALSE); // bufferDeviceAddressCaptureReplay
                    wr(base.add(2), VK_FALSE); // bufferDeviceAddressMultiDevice
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    for i in 0..20 {
                        wr(base.add(i), VK_FALSE);
                    }
                    wr(base.add(3), VK_TRUE);  // shaderUniformBufferArrayNonUniformIndexing
                    wr(base.add(4), VK_TRUE);  // shaderSampledImageArrayNonUniformIndexing
                    wr(base.add(5), VK_TRUE);  // shaderStorageBufferArrayNonUniformIndexing
                    wr(base.add(6), VK_TRUE);  // shaderStorageImageArrayNonUniformIndexing
                    wr(base.add(10), VK_TRUE); // descriptorBindingUniformBufferUpdateAfterBind
                    wr(base.add(11), VK_TRUE); // descriptorBindingSampledImageUpdateAfterBind
                    wr(base.add(12), VK_TRUE); // descriptorBindingStorageImageUpdateAfterBind
                    wr(base.add(13), VK_TRUE); // descriptorBindingStorageBufferUpdateAfterBind
                    wr(base.add(17), VK_TRUE); // descriptorBindingPartiallyBound
                    wr(base.add(18), VK_TRUE); // descriptorBindingVariableDescriptorCount
                    wr(base.add(19), VK_TRUE); // runtimeDescriptorArray
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_QUERY_FEATURES_KHR => {
                    let rt = u32::from(self.dev.dev.supportsRaytracing());
                    wr((p_next as *mut u8).add(16) as *mut u32, rt);
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_TRACING_PIPELINE_FEATURES_KHR => {
                    let rt = u32::from(self.dev.dev.supportsRaytracing());
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    wr(base.add(0), rt);       // rayTracingPipeline
                    wr(base.add(1), VK_FALSE); // captureReplay
                    wr(base.add(2), VK_FALSE); // captureReplayMixed
                    wr(base.add(3), rt);       // rayTracingPipelineTraceRaysIndirect
                    wr(base.add(4), rt);       // rayTraversalPrimitiveCulling
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_FEATURES_KHR => {
                    let rt = u32::from(self.dev.dev.supportsRaytracing());
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    wr(base.add(0), rt);       // accelerationStructure
                    wr(base.add(1), VK_FALSE); // captureReplay
                    wr(base.add(2), VK_FALSE); // indirectBuild
                    wr(base.add(3), VK_FALSE); // hostCommands
                    wr(base.add(4), rt);       // descriptorBindingAccelerationStructureUpdateAfterBind
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_FEATURES_EXT => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    wr(base.add(0), VK_TRUE);  // taskShader
                    wr(base.add(1), VK_TRUE);  // meshShader
                    wr(base.add(2), VK_FALSE); // multiviewMeshShader
                    wr(base.add(3), VK_FALSE); // primitiveFragmentShadingRateMeshShader
                    wr(base.add(4), VK_FALSE); // meshShaderQueries
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES => {
                    // Zero then mark supported subset (storageBuffer16BitAccess, uniformAndStorageBuffer16BitAccess, shaderDrawParameters).
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    for i in 0..12 {
                        wr(base.add(i), VK_FALSE);
                    }
                    wr(base.add(0), VK_TRUE);
                    wr(base.add(1), VK_TRUE);
                    wr(base.add(10), VK_TRUE); // samplerYcbcrConversion
                    wr(base.add(11), VK_TRUE);
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    for i in 0..47 {
                        wr(base.add(i), VK_FALSE);
                    }
                    wr(base.add(0), VK_TRUE);  // samplerMirrorClampToEdge
                    wr(base.add(2), VK_TRUE);  // storageBuffer8BitAccess
                    wr(base.add(3), VK_TRUE);  // uniformAndStorageBuffer8BitAccess
                    wr(base.add(7), VK_TRUE);  // shaderFloat16
                    wr(base.add(8), VK_TRUE);  // shaderInt8
                    wr(base.add(9), VK_TRUE);  // descriptorIndexing
                    wr(base.add(13), VK_TRUE); // shaderUniformBufferArrayNonUniformIndexing
                    wr(base.add(14), VK_TRUE); // shaderSampledImageArrayNonUniformIndexing
                    wr(base.add(15), VK_TRUE); // shaderStorageBufferArrayNonUniformIndexing
                    wr(base.add(16), VK_TRUE); // shaderStorageImageArrayNonUniformIndexing
                    wr(base.add(20), VK_TRUE); // descriptorBindingUniformBufferUpdateAfterBind
                    wr(base.add(21), VK_TRUE); // descriptorBindingSampledImageUpdateAfterBind
                    wr(base.add(22), VK_TRUE); // descriptorBindingStorageImageUpdateAfterBind
                    wr(base.add(23), VK_TRUE); // descriptorBindingStorageBufferUpdateAfterBind
                    wr(base.add(27), VK_TRUE); // descriptorBindingPartiallyBound
                    wr(base.add(28), VK_TRUE); // descriptorBindingVariableDescriptorCount
                    wr(base.add(29), VK_TRUE); // runtimeDescriptorArray
                    wr(base.add(31), VK_TRUE); // scalarBlockLayout
                    wr(base.add(33), VK_TRUE); // uniformBufferStandardLayout
                    wr(base.add(36), VK_TRUE); // hostQueryReset
                    wr(base.add(37), VK_TRUE); // timelineSemaphore
                    wr(base.add(38), VK_TRUE); // bufferDeviceAddress
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    for i in 0..15 {
                        wr(base.add(i), VK_FALSE);
                    }
                    wr(base.add(5), VK_TRUE);  // shaderZeroInitializeWorkgroupMemory
                    wr(base.add(6), VK_TRUE);  // dynamicRendering
                    wr(base.add(8), VK_TRUE);  // synchronization2
                    wr(base.add(14), VK_TRUE); // maintenance4
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PORTABILITY_SUBSET_FEATURES_KHR => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    for i in 0..15 {
                        wr(base.add(i), VK_FALSE);
                    }
                    wr(base.add(0), VK_TRUE); // constantAlphaColorBlendFactors
                    wr(base.add(1), VK_TRUE); // events
                    wr(base.add(3), VK_TRUE); // imageViewFormatReinterpretation
                    wr(base.add(4), VK_TRUE); // imageViewFormatSwizzle
                    wr(base.add(6), VK_TRUE); // mutableComparisonSamplers
                    wr(base.add(8), VK_TRUE); // pointPolygons
                    wr(base.add(10), VK_TRUE); // shaderSampleRateInterpolationFunctions
                }
                _ => {}
            }
            p_next = hdr.p_next as *mut c_void;
            hops += 1;
        }
    }

    pub unsafe fn fill_properties_pnext(&self, mut p_next: *mut c_void) {
        let mut hops = 0usize;
        while !p_next.is_null() && hops < 64 {
            let hdr = rd(p_next as *const VkBaseOutStructure);
            match hdr.s_type {
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_PROPERTIES => {
                    wr((p_next as *mut u8).add(16) as *mut u64, u64::MAX);
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_3_PROPERTIES => {
                    wr((p_next as *mut u8).add(16) as *mut u32, 128);
                    wr(
                        (p_next as *mut u8).add(24) as *mut u64,
                        self.dev.dev.maxBufferLength() as u64,
                    );
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_4_PROPERTIES => {
                    wr(
                        (p_next as *mut u8).add(16) as *mut u64,
                        self.dev.dev.maxBufferLength() as u64,
                    );
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PORTABILITY_SUBSET_PROPERTIES_KHR => {
                    wr((p_next as *mut u8).add(16) as *mut u32, 4);
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_PROPERTIES_KHR => {
                    let base = (p_next as *mut u8).add(16);
                    wr(base as *mut u64, (1u64 << 24) - 1);          // maxGeometryCount
                    wr(base.add(8) as *mut u64, (1u64 << 24) - 1);   // maxInstanceCount
                    wr(base.add(16) as *mut u64, (1u64 << 29) - 1);  // maxPrimitiveCount
                    wr(base.add(24) as *mut u32, 16);                // maxPerStageDescriptorAS
                    wr(base.add(28) as *mut u32, 16);                // maxPerStageDescriptorUAB_AS
                    wr(base.add(32) as *mut u32, 16);                // maxDescriptorSetAS
                    wr(base.add(36) as *mut u32, 16);                // maxDescriptorSetUAB_AS
                    wr(base.add(40) as *mut u32, 256);               // minScratchOffsetAlignment
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_TRACING_PIPELINE_PROPERTIES_KHR => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    wr(base.add(0), 32); // shaderGroupHandleSize
                    wr(base.add(1), self.dev.profile.max_ray_recursion_depth); // maxRayRecursionDepth
                    wr(base.add(2), 4096); // maxShaderGroupStride
                    wr(base.add(3), 64);       // shaderGroupBaseAlignment
                    wr(base.add(4), 0);        // shaderGroupHandleCaptureReplaySize
                    wr(base.add(5), 1 << 24);  // maxRayDispatchInvocationCount
                    wr(base.add(6), 32);       // shaderGroupHandleAlignment
                    wr(base.add(7), 32);       // maxRayHitAttributeSize
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_PROPERTIES_EXT => {
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    let prof = self.dev.profile;
                    let (mesh_total, mesh_dim) = (prof.max_mesh_grid_total, prof.max_mesh_grid_dim);
                    let vals: [u32; 35] = [
                        1 << 22,       // maxTaskWorkGroupTotalCount
                        65535, 65535, 65535, // maxTaskWorkGroupCount[3]
                        1024,          // maxTaskWorkGroupInvocations (Apple7+ Metal 4)
                        1024, 1024, 1024, // maxTaskWorkGroupSize[3]
                        16384 - 16,    // maxTaskPayloadSize (Metal 16 KiB minus grid dims)
                        32768,         // maxTaskSharedMemorySize
                        49136,         // maxTaskPayloadAndSharedMemorySize
                        mesh_total,    // maxMeshWorkGroupTotalCount (Apple9+: 2^20-1; Apple7/8: 1024)
                        mesh_dim, mesh_dim, mesh_dim, // maxMeshWorkGroupCount[3]
                        1024,          // maxMeshWorkGroupInvocations (Apple7+ Metal 4)
                        1024, 1024, 1024, // maxMeshWorkGroupSize[3]
                        32768,         // maxMeshSharedMemorySize
                        49136,         // maxMeshPayloadAndSharedMemorySize
                        16384,         // maxMeshOutputMemorySize
                        32752,         // maxMeshPayloadAndOutputMemorySize
                        128,           // maxMeshOutputComponents
                        256,           // maxMeshOutputVertices
                        256,           // maxMeshOutputPrimitives
                        2048,          // maxMeshOutputLayers
                        1,             // maxMeshMultiviewViewCount
                        1,             // meshOutputPerVertexGranularity
                        1,             // meshOutputPerPrimitiveGranularity
                        prof.preferred_task_workgroup_size, // maxPreferredTaskWorkGroupInvocations
                        prof.preferred_mesh_workgroup_size, // maxPreferredMeshWorkGroupInvocations
                        VK_FALSE,      // prefersLocalInvocationVertexOutput
                        VK_FALSE,      // prefersLocalInvocationPrimitiveOutput
                        VK_FALSE,      // prefersCompactVertexOutput
                    ];
                    for (i, &v) in vals.iter().enumerate() {
                        wr(base.add(i), v);
                    }
                    wr(base.add(35), VK_FALSE); // prefersCompactPrimitiveOutput
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_PROPERTIES_EXT => {
                    wr((p_next as *mut u8).add(16) as *mut u32, VK_FALSE); // dynamicPrimitiveTopologyUnrestricted
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES => {
                    let base = (p_next as *mut u8).add(16);
                    let dev_uuid = hash128(format!("vulkan-metal-dev/{}", self.dev.registry_id).as_bytes()).to_le_bytes();
                    let drv_uuid = hash128(b"vulkan-metal-driver/v1").to_le_bytes();
                    std::ptr::copy_nonoverlapping(dev_uuid.as_ptr(), base, 16);
                    std::ptr::copy_nonoverlapping(drv_uuid.as_ptr(), base.add(16), 16);
                    std::ptr::write_bytes(base.add(32), 0, 16);
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FLOAT_CONTROLS_PROPERTIES => {
                    // Only the modes `dxil-metal` accepts. It rejects the others.
                    let vals: [u32; 17] = [
                        2, // denormBehaviorIndependence: NONE
                        1, // roundingModeIndependence: ALL
                        VK_TRUE, VK_TRUE, VK_FALSE, // shaderSignedZeroInfNanPreserveFloat{16,32,64}
                        VK_FALSE, VK_FALSE, VK_FALSE, // shaderDenormPreserveFloat{16,32,64}
                        VK_FALSE, VK_FALSE, VK_FALSE, // shaderDenormFlushToZeroFloat{16,32,64}
                        VK_TRUE, VK_TRUE, VK_FALSE, // shaderRoundingModeRTEFloat{16,32,64}
                        u32::from(supports_rtz_half()), VK_FALSE, VK_FALSE, // shaderRoundingModeRTZFloat{16,32,64}
                    ];
                    let base = (p_next as *mut u8).add(16) as *mut u32;
                    for (i, v) in vals.into_iter().enumerate() {
                        wr(base.add(i), v);
                    }
                }
                VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES => {
                    #[repr(C)]
                    #[derive(Clone, Copy)]
                    struct DriverProps {
                        s_type: u32,
                        p_next: *mut c_void,
                        driver_id: u32,
                        driver_name: [std::ffi::c_char; VK_MAX_DRIVER_NAME_SIZE],
                        driver_info: [std::ffi::c_char; VK_MAX_DRIVER_INFO_SIZE],
                        conformance: [u8; 4],
                    }
                    let dp = p_next as *mut DriverProps;
                    let mut v = rd(dp);
                    v.driver_id = 0; // proprietary/in-house
                    copy_cstr(&mut v.driver_name, "Port Factory vulkan-metal");
                    copy_cstr(&mut v.driver_info, "Native Vulkan 1.3 on Metal 4 (dxil-metal)");
                    v.conformance = [0, 0, 0, 0];
                    wr(dp, v);
                }
                _ => {}
            }
            p_next = hdr.p_next as *mut c_void;
            hops += 1;
        }
    }
}

pub struct VkDeviceObj {
    pub dev: &'static Device,
    pub queue_handles: Vec<usize>,
    pub queues: Vec<Arc<VkQueueObj>>,
    pub enabled_extensions: HashSet<String>,
    pub memories: HandleTable<VkDeviceMemoryObj>,
    pub buffers: HandleTable<VkBufferObj>,
    pub images: HandleTable<VkImageObj>,
    pub image_views: HandleTable<VkImageViewObj>,
    pub buffer_views: HandleTable<VkBufferViewObj>,
    pub samplers: HandleTable<VkSamplerObj>,
    pub ycbcr_conversions: HandleTable<crate::resource::VkSamplerYcbcrConversionObj>,
    pub shader_modules: HandleTable<VkShaderModuleObj>,
    pub set_layouts: HandleTable<VkDescriptorSetLayoutObj>,
    pub pipeline_layouts: HandleTable<VkPipelineLayoutObj>,
    pub descriptor_pools: HandleTable<VkDescriptorPoolObj>,
    pub descriptor_sets: HandleTable<VkDescriptorSetObj>,
    pub update_templates: HandleTable<VkDescriptorUpdateTemplateObj>,
    pub query_pools: HandleTable<VkQueryPoolObj>,
    pub acceleration_structures: HandleTable<VkAccelerationStructureObj>,
    pub deferred_operations: HandleTable<VkDeferredOperationObj>,
    pub render_passes: HandleTable<VkRenderPassObj>,
    pub framebuffers: HandleTable<VkFramebufferObj>,
    pub pipelines: HandleTable<VkPipelineObj>,
    pub pipeline_caches: HandleTable<VkPipelineCacheObj>,
    pub command_pools: HandleTable<VkCommandPoolObj>,
    pub fences: HandleTable<VkFenceObj>,
    pub semaphores: HandleTable<VkSemaphoreObj>,
    pub events: HandleTable<VkEventObj>,
    pub swapchains: HandleTable<VkSwapchainObj>,
}

impl VkDeviceObj {
    pub fn wait_idle(&self) {
        for q in &self.queues {
            q.wait_idle();
        }
    }

    pub fn new(
        dev: &'static Device,
        queue_count: u32,
        enabled_extensions: HashSet<String>,
        reg: &Registry,
    ) -> Result<Self, VkResult> {
        let count = queue_count.clamp(1, QUEUE_COUNT) as usize;
        let mut queues = Vec::with_capacity(count);
        let mut queue_handles = Vec::with_capacity(count);
        for _ in 0..count {
            let q = Arc::new(VkQueueObj::new(dev).ok_or(VK_ERROR_INITIALIZATION_FAILED)?);
            let h = reg.queues.insert_usize(Arc::clone(&q));
            queues.push(q);
            queue_handles.push(h);
        }
        Ok(Self {
            dev,
            queue_handles,
            queues,
            enabled_extensions,
            memories: HandleTable::new(1),
            buffers: HandleTable::new(1),
            images: HandleTable::new(1),
            image_views: HandleTable::new(1),
            buffer_views: HandleTable::new(1),
            samplers: HandleTable::new(1),
            ycbcr_conversions: HandleTable::new(1),
            shader_modules: HandleTable::new(1),
            set_layouts: HandleTable::new(1),
            pipeline_layouts: HandleTable::new(1),
            descriptor_pools: HandleTable::new(1),
            descriptor_sets: HandleTable::new(1),
            update_templates: HandleTable::new(1),
            query_pools: HandleTable::new(1),
            acceleration_structures: HandleTable::new(1),
            deferred_operations: HandleTable::new(1),
            render_passes: HandleTable::new(1),
            framebuffers: HandleTable::new(1),
            pipelines: HandleTable::new(1),
            pipeline_caches: HandleTable::new(1),
            command_pools: HandleTable::new(1),
            fences: HandleTable::new(1),
            semaphores: HandleTable::new(1),
            events: HandleTable::new(1),
            swapchains: HandleTable::new(1),
        })
    }
}

pub struct CmdBufEntry {
    pub device: Arc<VkDeviceObj>,
    pub cmd: Arc<VkCommandBufferObj>,
}

pub struct Registry {
    pub instances: HandleTable<VkInstanceObj>,
    pub physical_devices: HandleTable<VkPhysicalDeviceObj>,
    pub surfaces: HandleTable<VkSurfaceObj>,
    pub devices: HandleTable<VkDeviceObj>,
    pub queues: HandleTable<VkQueueObj>,
    pub command_buffers: HandleTable<CmdBufEntry>,
}

impl Registry {
    fn new() -> Self {
        Self {
            instances: HandleTable::new(0x10_0000),
            physical_devices: HandleTable::new(0x20_0000),
            surfaces: HandleTable::new(1),
            devices: HandleTable::new(0x30_0000),
            queues: HandleTable::new(0x40_0000),
            command_buffers: HandleTable::new(0x50_0000),
        }
    }
}

static REGISTRY: OnceLock<Registry> = OnceLock::new();

pub fn registry() -> &'static Registry {
    REGISTRY.get_or_init(Registry::new)
}

pub fn registry_if_init() -> Option<&'static Registry> {
    REGISTRY.get()
}

pub fn metal_device() -> Option<&'static Device> {
    device()
}
