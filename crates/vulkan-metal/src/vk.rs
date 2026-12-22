//! Vulkan 1.0–1.3 + KHR/EXT C-ABI constants and `#[repr(C)]` structs (LP64 / Win64 compatible).
//! Every caller pointer is accessed via `read_unaligned` / `write_unaligned`.
#![allow(dead_code, non_camel_case_types)]

use std::ffi::{c_char, c_void};

pub type VkResult = i32;
pub type VkBool32 = u32;
pub type VkFlags = u32;
pub type VkFlags64 = u64;
pub type VkDeviceSize = u64;

pub const VK_FALSE: VkBool32 = 0;
pub const VK_TRUE: VkBool32 = 1;
pub const VK_WHOLE_SIZE: VkDeviceSize = u64::MAX;
pub const VK_REMAINING_MIP_LEVELS: u32 = u32::MAX;
pub const VK_REMAINING_ARRAY_LAYERS: u32 = u32::MAX;
pub const VK_ATTACHMENT_UNUSED: u32 = u32::MAX;
pub const VK_MAX_PHYSICAL_DEVICE_NAME_SIZE: usize = 256;
pub const VK_UUID_SIZE: usize = 16;
pub const VK_LUID_SIZE: usize = 8;
pub const VK_MAX_EXTENSION_NAME_SIZE: usize = 256;
pub const VK_MAX_DESCRIPTION_SIZE: usize = 256;
pub const VK_MAX_MEMORY_TYPES: usize = 32;
pub const VK_MAX_MEMORY_HEAPS: usize = 16;
pub const VK_MAX_DRIVER_NAME_SIZE: usize = 256;
pub const VK_MAX_DRIVER_INFO_SIZE: usize = 256;

// VkResult
pub const VK_SUCCESS: VkResult = 0;
pub const VK_NOT_READY: VkResult = 1;
pub const VK_TIMEOUT: VkResult = 2;
pub const VK_EVENT_SET: VkResult = 3;
pub const VK_EVENT_RESET: VkResult = 4;
pub const VK_INCOMPLETE: VkResult = 5;
pub const VK_ERROR_OUT_OF_HOST_MEMORY: VkResult = -1;
pub const VK_ERROR_OUT_OF_DEVICE_MEMORY: VkResult = -2;
pub const VK_ERROR_INITIALIZATION_FAILED: VkResult = -3;
pub const VK_ERROR_DEVICE_LOST: VkResult = -4;
pub const VK_ERROR_LAYER_NOT_PRESENT: VkResult = -6;
pub const VK_ERROR_EXTENSION_NOT_PRESENT: VkResult = -7;
pub const VK_ERROR_FEATURE_NOT_PRESENT: VkResult = -8;
pub const VK_ERROR_INCOMPATIBLE_DRIVER: VkResult = -9;
pub const VK_ERROR_FORMAT_NOT_SUPPORTED: VkResult = -11;
pub const VK_ERROR_UNKNOWN: VkResult = -13;
pub const VK_SUBOPTIMAL_KHR: VkResult = 1_000_001_003;
pub const VK_ERROR_OUT_OF_DATE_KHR: VkResult = -1_000_001_004;
pub const VK_THREAD_IDLE_KHR: VkResult = 1_000_268_000;
pub const VK_THREAD_DONE_KHR: VkResult = 1_000_268_001;
pub const VK_OPERATION_DEFERRED_KHR: VkResult = 1_000_268_002;
pub const VK_OPERATION_NOT_DEFERRED_KHR: VkResult = 1_000_268_003;

pub const fn make_api_version(variant: u32, major: u32, minor: u32, patch: u32) -> u32 {
    (variant << 29) | (major << 22) | (minor << 12) | patch
}

// VkStructureType
pub const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
pub const VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO: u32 = 3;
pub const VK_STRUCTURE_TYPE_SUBMIT_INFO: u32 = 4;
pub const VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO: u32 = 9;
pub const VK_STRUCTURE_TYPE_EVENT_CREATE_INFO: u32 = 10;
pub const VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO: u32 = 11;
pub const VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO: u32 = 12;
pub const VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO: u32 = 13;
pub const VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO: u32 = 14;
pub const VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO: u32 = 15;
pub const VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO: u32 = 16;
pub const VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO: u32 = 17;
pub const VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO: u32 = 28;
pub const VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO: u32 = 29;
pub const VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO: u32 = 30;
pub const VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO: u32 = 31;
pub const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO: u32 = 32;
pub const VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO: u32 = 33;
pub const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO: u32 = 34;
pub const VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO: u32 = 37;
pub const VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO: u32 = 38;
pub const VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO: u32 = 39;
pub const VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO: u32 = 40;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2: u32 = 1_000_059_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2: u32 = 1_000_059_001;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES: u32 = 49;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_PROPERTIES: u32 = 50;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES: u32 = 51;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_PROPERTIES: u32 = 52;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES: u32 = 53;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_PROPERTIES: u32 = 54;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DYNAMIC_RENDERING_FEATURES: u32 = 1_000_044_003;
pub const VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO: u32 = 1_000_044_002;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES: u32 = 1_000_071_004;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_3_PROPERTIES: u32 = 1_000_168_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES: u32 = 1_000_196_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FLOAT_CONTROLS_PROPERTIES: u32 = 1_000_197_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_IMAGE_VIEW_MIN_LOD_FEATURES_EXT: u32 = 1_000_391_000;
pub const VK_STRUCTURE_TYPE_IMAGE_VIEW_MIN_LOD_CREATE_INFO_EXT: u32 = 1_000_391_001;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES: u32 = 1_000_207_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_PROPERTIES: u32 = 1_000_207_001;
pub const VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO: u32 = 1_000_207_002;
pub const VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO: u32 = 1_000_207_003;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_FEATURES_EXT: u32 =
    1_000_267_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SYNCHRONIZATION_2_FEATURES: u32 = 1_000_314_002;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_4_FEATURES: u32 = 1_000_413_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_4_PROPERTIES: u32 = 1_000_413_001;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PORTABILITY_SUBSET_FEATURES_KHR: u32 = 1_000_163_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PORTABILITY_SUBSET_PROPERTIES_KHR: u32 = 1_000_163_001;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES: u32 = 1_000_161_001;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES: u32 = 1_000_257_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SCALAR_BLOCK_LAYOUT_FEATURES: u32 = 1_000_221_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_UNIFORM_BUFFER_STANDARD_LAYOUT_FEATURES: u32 =
    1_000_253_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_IMAGELESS_FRAMEBUFFER_FEATURES: u32 = 1_000_108_000;
pub const VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS: u32 = 1_000_127_000;
pub const VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO: u32 = 21;
pub const VK_STRUCTURE_TYPE_BIND_SPARSE_INFO: u32 = 7;
pub const VK_STRUCTURE_TYPE_DESCRIPTOR_UPDATE_TEMPLATE_CREATE_INFO: u32 = 1_000_085_000;
pub const VK_STRUCTURE_TYPE_IMAGE_SPARSE_MEMORY_REQUIREMENTS_INFO_2: u32 = 1_000_146_002;
pub const VK_STRUCTURE_TYPE_SPARSE_IMAGE_MEMORY_REQUIREMENTS_2: u32 = 1_000_146_004;
pub const VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_CREATE_INFO: u32 = 1_000_156_000;
pub const VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_INFO: u32 = 1_000_156_001;
pub const VK_STRUCTURE_TYPE_BIND_IMAGE_PLANE_MEMORY_INFO: u32 = 1_000_156_002;
pub const VK_STRUCTURE_TYPE_IMAGE_PLANE_MEMORY_REQUIREMENTS_INFO: u32 = 1_000_156_003;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SAMPLER_YCBCR_CONVERSION_FEATURES: u32 = 1_000_156_004;
pub const VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_IMAGE_FORMAT_PROPERTIES: u32 = 1_000_156_005;
pub const VK_STRUCTURE_TYPE_RAY_TRACING_PIPELINE_CREATE_INFO_KHR: u32 = 1_000_150_015;
pub const VK_STRUCTURE_TYPE_RAY_TRACING_SHADER_GROUP_CREATE_INFO_KHR: u32 = 1_000_150_016;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_TRACING_PIPELINE_FEATURES_KHR: u32 = 1_000_347_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_TRACING_PIPELINE_PROPERTIES_KHR: u32 =
    1_000_347_001;
pub const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO: u32 = 1_000_161_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_PROPERTIES: u32 = 1_000_161_002;
pub const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_VARIABLE_DESCRIPTOR_COUNT_ALLOCATE_INFO: u32 =
    1_000_161_003;
pub const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_VARIABLE_DESCRIPTOR_COUNT_LAYOUT_SUPPORT: u32 =
    1_000_161_004;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_HOST_QUERY_RESET_FEATURES: u32 = 1_000_261_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_2_FEATURES_EXT: u32 =
    1_000_377_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_FEATURES_EXT: u32 =
    1_000_455_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_PROPERTIES_EXT: u32 =
    1_000_455_001;
pub const VK_STRUCTURE_TYPE_RESOLVE_IMAGE_INFO_2: u32 = 1_000_337_005;
pub const VK_STRUCTURE_TYPE_IMAGE_RESOLVE_2: u32 = 1_000_337_010;
pub const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR: u32 = 1_000_150_000;
pub const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR: u32 = 1_000_150_002;
pub const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_AABBS_DATA_KHR: u32 = 1_000_150_003;
pub const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_INSTANCES_DATA_KHR: u32 =
    1_000_150_004;
pub const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_TRIANGLES_DATA_KHR: u32 =
    1_000_150_005;
pub const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR: u32 = 1_000_150_006;
pub const VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET_ACCELERATION_STRUCTURE_KHR: u32 = 1_000_150_007;
pub const VK_STRUCTURE_TYPE_COPY_ACCELERATION_STRUCTURE_INFO_KHR: u32 = 1_000_150_010;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_FEATURES_KHR: u32 =
    1_000_150_013;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_PROPERTIES_KHR: u32 =
    1_000_150_014;
pub const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR: u32 = 1_000_150_017;
pub const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR: u32 = 1_000_150_020;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_QUERY_FEATURES_KHR: u32 = 1_000_348_013;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_FEATURES_EXT: u32 = 1_000_328_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_PROPERTIES_EXT: u32 = 1_000_328_001;

// Shader stage bits
pub const VK_SHADER_STAGE_VERTEX_BIT: u32 = 0x0000_0001;
pub const VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT: u32 = 0x0000_0002;
pub const VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT: u32 = 0x0000_0004;
pub const VK_SHADER_STAGE_GEOMETRY_BIT: u32 = 0x0000_0008;
pub const VK_SHADER_STAGE_FRAGMENT_BIT: u32 = 0x0000_0010;
pub const VK_SHADER_STAGE_COMPUTE_BIT: u32 = 0x0000_0020;
pub const VK_SHADER_STAGE_TASK_BIT_EXT: u32 = 0x0000_0040;
pub const VK_SHADER_STAGE_MESH_BIT_EXT: u32 = 0x0000_0080;
pub const VK_SHADER_STAGE_RAYGEN_BIT_KHR: u32 = 0x0000_0100;
pub const VK_SHADER_STAGE_ANY_HIT_BIT_KHR: u32 = 0x0000_0200;
pub const VK_SHADER_STAGE_CLOSEST_HIT_BIT_KHR: u32 = 0x0000_0400;
pub const VK_SHADER_STAGE_MISS_BIT_KHR: u32 = 0x0000_0800;
pub const VK_SHADER_STAGE_INTERSECTION_BIT_KHR: u32 = 0x0000_1000;
pub const VK_SHADER_STAGE_CALLABLE_BIT_KHR: u32 = 0x0000_2000;
pub const VK_SHADER_UNUSED_KHR: u32 = !0u32;

// Pipeline bind point
pub const VK_PIPELINE_BIND_POINT_GRAPHICS: u32 = 0;
pub const VK_PIPELINE_BIND_POINT_COMPUTE: u32 = 1;
pub const VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR: u32 = 1_000_165_000;

// Descriptor types
pub const VK_DESCRIPTOR_TYPE_SAMPLER: u32 = 0;
pub const VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER: u32 = 1;
pub const VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE: u32 = 2;
pub const VK_DESCRIPTOR_TYPE_STORAGE_IMAGE: u32 = 3;
pub const VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER: u32 = 6;
pub const VK_DESCRIPTOR_TYPE_STORAGE_BUFFER: u32 = 7;
pub const VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC: u32 = 8;
pub const VK_DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC: u32 = 9;
pub const VK_DESCRIPTOR_TYPE_INPUT_ATTACHMENT: u32 = 10;
pub const VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR: u32 = 1_000_150_000;

// Descriptor binding flags
pub const VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT: u32 = 0x04;
pub const VK_DESCRIPTOR_BINDING_VARIABLE_DESCRIPTOR_COUNT_BIT: u32 = 0x08;

// Memory properties
pub const VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT: u32 = 0x01;
pub const VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT: u32 = 0x02;
pub const VK_MEMORY_PROPERTY_HOST_COHERENT_BIT: u32 = 0x04;
pub const VK_MEMORY_PROPERTY_HOST_CACHED_BIT: u32 = 0x08;
pub const VK_MEMORY_PROPERTY_LAZILY_ALLOCATED_BIT: u32 = 0x10;
pub const VK_MEMORY_HEAP_DEVICE_LOCAL_BIT: u32 = 0x01;

// Queue flags
pub const VK_QUEUE_GRAPHICS_BIT: u32 = 0x01;
pub const VK_QUEUE_COMPUTE_BIT: u32 = 0x02;
pub const VK_QUEUE_TRANSFER_BIT: u32 = 0x04;
pub const VK_QUEUE_SPARSE_BINDING_BIT: u32 = 0x08;

// Buffer create flags
pub const VK_BUFFER_CREATE_SPARSE_BINDING_BIT: u32 = 0x01;
pub const VK_BUFFER_CREATE_SPARSE_RESIDENCY_BIT: u32 = 0x02;
pub const VK_BUFFER_CREATE_SPARSE_ALIASED_BIT: u32 = 0x04;

// Image usage & flags
pub const VK_IMAGE_CREATE_SPARSE_BINDING_BIT: u32 = 0x01;
pub const VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT: u32 = 0x02;
pub const VK_IMAGE_CREATE_SPARSE_ALIASED_BIT: u32 = 0x04;
pub const VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT: u32 = 0x08;
pub const VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT: u32 = 0x10;
pub const VK_IMAGE_CREATE_DISJOINT_BIT: u32 = 0x200;
pub const VK_SPARSE_IMAGE_FORMAT_SINGLE_MIPTAIL_BIT: u32 = 0x01;
pub const VK_SPARSE_MEMORY_BIND_METADATA_BIT: u32 = 0x01;
pub const VK_IMAGE_USAGE_TRANSFER_SRC_BIT: u32 = 0x01;
pub const VK_IMAGE_USAGE_TRANSFER_DST_BIT: u32 = 0x02;
pub const VK_IMAGE_USAGE_SAMPLED_BIT: u32 = 0x04;
pub const VK_IMAGE_USAGE_STORAGE_BIT: u32 = 0x08;
pub const VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT: u32 = 0x10;
pub const VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT: u32 = 0x20;
pub const VK_IMAGE_USAGE_TRANSIENT_ATTACHMENT_BIT: u32 = 0x40;
pub const VK_IMAGE_USAGE_INPUT_ATTACHMENT_BIT: u32 = 0x80;
pub const VK_IMAGE_TILING_OPTIMAL: u32 = 0;
pub const VK_IMAGE_TILING_LINEAR: u32 = 1;
pub const VK_IMAGE_ASPECT_COLOR_BIT: u32 = 0x01;
pub const VK_IMAGE_ASPECT_DEPTH_BIT: u32 = 0x02;
pub const VK_IMAGE_ASPECT_STENCIL_BIT: u32 = 0x04;
pub const VK_IMAGE_ASPECT_PLANE_0_BIT: u32 = 0x10;
pub const VK_IMAGE_ASPECT_PLANE_1_BIT: u32 = 0x20;
pub const VK_IMAGE_ASPECT_PLANE_2_BIT: u32 = 0x40;

// Dynamic state bits (internal bitmask)
pub const DYN_VIEWPORT: u64 = 1 << 0;
pub const DYN_SCISSOR: u64 = 1 << 1;
pub const DYN_LINE_WIDTH: u64 = 1 << 2;
pub const DYN_DEPTH_BIAS: u64 = 1 << 3;
pub const DYN_BLEND_CONSTANTS: u64 = 1 << 4;
pub const DYN_STENCIL_REFERENCE: u64 = 1 << 5;
pub const DYN_CULL_MODE: u64 = 1 << 6;
pub const DYN_FRONT_FACE: u64 = 1 << 7;
pub const DYN_PRIMITIVE_TOPOLOGY: u64 = 1 << 8;
pub const DYN_DEPTH_TEST_ENABLE: u64 = 1 << 9;
pub const DYN_DEPTH_WRITE_ENABLE: u64 = 1 << 10;
pub const DYN_DEPTH_COMPARE_OP: u64 = 1 << 11;
pub const DYN_STENCIL_TEST_ENABLE: u64 = 1 << 12;
pub const DYN_DEPTH_BIAS_ENABLE: u64 = 1 << 13;
pub const DYN_RASTERIZER_DISCARD_ENABLE: u64 = 1 << 14;
pub const DYN_DEPTH_BOUNDS: u64 = 1 << 15;
pub const DYN_DEPTH_BOUNDS_TEST_ENABLE: u64 = 1 << 16;
pub const DYN_STENCIL_OP: u64 = 1 << 17;
pub const DYN_POLYGON_MODE: u64 = 1 << 18;
pub const DYN_DEPTH_CLAMP_ENABLE: u64 = 1 << 19;
pub const DYN_DEPTH_CLIP_ENABLE: u64 = 1 << 20;
pub const DYN_PATCH_CONTROL_POINTS: u64 = 1 << 21;

pub const VK_DYNAMIC_STATE_VIEWPORT: u32 = 0;
pub const VK_DYNAMIC_STATE_SCISSOR: u32 = 1;
pub const VK_DYNAMIC_STATE_LINE_WIDTH: u32 = 2;
pub const VK_DYNAMIC_STATE_DEPTH_BIAS: u32 = 3;
pub const VK_DYNAMIC_STATE_BLEND_CONSTANTS: u32 = 4;
pub const VK_DYNAMIC_STATE_DEPTH_BOUNDS: u32 = 5;
pub const VK_DYNAMIC_STATE_STENCIL_COMPARE_MASK: u32 = 6;
pub const VK_DYNAMIC_STATE_STENCIL_WRITE_MASK: u32 = 7;
pub const VK_DYNAMIC_STATE_STENCIL_REFERENCE: u32 = 8;
pub const VK_DYNAMIC_STATE_CULL_MODE: u32 = 1_000_267_000;
pub const VK_DYNAMIC_STATE_FRONT_FACE: u32 = 1_000_267_001;
pub const VK_DYNAMIC_STATE_PRIMITIVE_TOPOLOGY: u32 = 1_000_267_002;
pub const VK_DYNAMIC_STATE_VIEWPORT_WITH_COUNT: u32 = 1_000_267_003;
pub const VK_DYNAMIC_STATE_SCISSOR_WITH_COUNT: u32 = 1_000_267_004;
pub const VK_DYNAMIC_STATE_VERTEX_INPUT_BINDING_STRIDE: u32 = 1_000_267_005;
pub const VK_DYNAMIC_STATE_DEPTH_TEST_ENABLE: u32 = 1_000_267_006;
pub const VK_DYNAMIC_STATE_DEPTH_WRITE_ENABLE: u32 = 1_000_267_007;
pub const VK_DYNAMIC_STATE_DEPTH_COMPARE_OP: u32 = 1_000_267_008;
pub const VK_DYNAMIC_STATE_DEPTH_BOUNDS_TEST_ENABLE: u32 = 1_000_267_009;
pub const VK_DYNAMIC_STATE_STENCIL_TEST_ENABLE: u32 = 1_000_267_010;
pub const VK_DYNAMIC_STATE_STENCIL_OP: u32 = 1_000_267_011;
pub const VK_DYNAMIC_STATE_RASTERIZER_DISCARD_ENABLE: u32 = 1_000_377_001;
pub const VK_DYNAMIC_STATE_DEPTH_BIAS_ENABLE: u32 = 1_000_377_002;
pub const VK_DYNAMIC_STATE_PRIMITIVE_RESTART_ENABLE: u32 = 1_000_377_004;
pub const VK_DYNAMIC_STATE_DEPTH_CLAMP_ENABLE_EXT: u32 = 1_000_455_003;
pub const VK_DYNAMIC_STATE_POLYGON_MODE_EXT: u32 = 1_000_455_004;
pub const VK_DYNAMIC_STATE_DEPTH_CLIP_ENABLE_EXT: u32 = 1_000_455_016;

// Queries
pub const VK_QUERY_TYPE_OCCLUSION: u32 = 0;
pub const VK_QUERY_TYPE_PIPELINE_STATISTICS: u32 = 1;
pub const VK_QUERY_TYPE_TIMESTAMP: u32 = 2;
pub const VK_QUERY_TYPE_ACCELERATION_STRUCTURE_COMPACTED_SIZE_KHR: u32 = 1_000_150_000;
pub const VK_QUERY_CONTROL_PRECISE_BIT: u32 = 0x01;
pub const VK_QUERY_RESULT_64_BIT: u32 = 0x01;
pub const VK_QUERY_RESULT_WAIT_BIT: u32 = 0x02;
pub const VK_QUERY_RESULT_WITH_AVAILABILITY_BIT: u32 = 0x04;
pub const VK_QUERY_RESULT_PARTIAL_BIT: u32 = 0x08;
pub const VK_QUERY_PIPELINE_STATISTIC_INPUT_ASSEMBLY_VERTICES_BIT: u32 = 1 << 0;
pub const VK_QUERY_PIPELINE_STATISTIC_INPUT_ASSEMBLY_PRIMITIVES_BIT: u32 = 1 << 1;
pub const VK_QUERY_PIPELINE_STATISTIC_VERTEX_SHADER_INVOCATIONS_BIT: u32 = 1 << 2;
pub const VK_QUERY_PIPELINE_STATISTIC_GEOMETRY_SHADER_INVOCATIONS_BIT: u32 = 1 << 3;
pub const VK_QUERY_PIPELINE_STATISTIC_GEOMETRY_SHADER_PRIMITIVES_BIT: u32 = 1 << 4;
pub const VK_QUERY_PIPELINE_STATISTIC_CLIPPING_INVOCATIONS_BIT: u32 = 1 << 5;
pub const VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT: u32 = 1 << 6;
pub const VK_QUERY_PIPELINE_STATISTIC_FRAGMENT_SHADER_INVOCATIONS_BIT: u32 = 1 << 7;
pub const VK_QUERY_PIPELINE_STATISTIC_TESSELLATION_CONTROL_SHADER_PATCHES_BIT: u32 = 1 << 8;
pub const VK_QUERY_PIPELINE_STATISTIC_TESSELLATION_EVALUATION_SHADER_INVOCATIONS_BIT: u32 = 1 << 9;
pub const VK_QUERY_PIPELINE_STATISTIC_COMPUTE_SHADER_INVOCATIONS_BIT: u32 = 1 << 10;
/// Core pipeline-statistic bits observable without shader instrumentation or
/// `MTLCommonCounterSetStatistic` (bits 0..=5 and 8..=10; used in sealed playback
/// where on-demand instrumentation variants are not compiled).
pub const VK_QUERY_PIPELINE_STATISTIC_SUPPORTED_MASK: u32 = 0x073F;
/// All 11 core pipeline-statistic bits (`0..=10`).
pub const VK_QUERY_PIPELINE_STATISTIC_ALL_CORE_MASK: u32 = 0x07FF;

// Acceleration structures
pub const VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR: u32 = 0;
pub const VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR: u32 = 1;
pub const VK_ACCELERATION_STRUCTURE_TYPE_GENERIC_KHR: u32 = 2;
pub const VK_BUILD_ACCELERATION_STRUCTURE_ALLOW_UPDATE_BIT_KHR: u32 = 0x01;
pub const VK_BUILD_ACCELERATION_STRUCTURE_ALLOW_COMPACTION_BIT_KHR: u32 = 0x02;
pub const VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR: u32 = 0x04;
pub const VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_BUILD_BIT_KHR: u32 = 0x08;
pub const VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR: u32 = 0;
pub const VK_BUILD_ACCELERATION_STRUCTURE_MODE_UPDATE_KHR: u32 = 1;
pub const VK_COPY_ACCELERATION_STRUCTURE_MODE_CLONE_KHR: u32 = 0;
pub const VK_COPY_ACCELERATION_STRUCTURE_MODE_COMPACT_KHR: u32 = 1;
pub const VK_GEOMETRY_TYPE_TRIANGLES_KHR: u32 = 0;
pub const VK_GEOMETRY_TYPE_AABBS_KHR: u32 = 1;
pub const VK_GEOMETRY_TYPE_INSTANCES_KHR: u32 = 2;
pub const VK_GEOMETRY_OPAQUE_BIT_KHR: u32 = 0x01;
pub const VK_GEOMETRY_NO_DUPLICATE_ANY_HIT_INVOCATION_BIT_KHR: u32 = 0x02;
pub const VK_INDEX_TYPE_UINT16: u32 = 0;
pub const VK_INDEX_TYPE_UINT32: u32 = 1;
pub const VK_INDEX_TYPE_NONE_KHR: u32 = 1_000_165_000;
pub const VK_INDEX_TYPE_UINT8: u32 = 1_000_265_000;

// Fence / semaphore / command
pub const VK_FENCE_CREATE_SIGNALED_BIT: u32 = 0x01;
pub const VK_SEMAPHORE_TYPE_BINARY: u32 = 0;
pub const VK_SEMAPHORE_TYPE_TIMELINE: u32 = 1;
pub const VK_SEMAPHORE_WAIT_ANY_BIT: u32 = 0x01;
pub const VK_COMMAND_BUFFER_LEVEL_PRIMARY: u32 = 0;
pub const VK_COMMAND_BUFFER_LEVEL_SECONDARY: u32 = 1;

// Surface / swapchain
pub const VK_COLOR_SPACE_SRGB_NONLINEAR_KHR: u32 = 0;
pub const VK_PRESENT_MODE_IMMEDIATE_KHR: u32 = 0;
pub const VK_PRESENT_MODE_MAILBOX_KHR: u32 = 1;
pub const VK_PRESENT_MODE_FIFO_KHR: u32 = 2;
pub const VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR: u32 = 0x01;
pub const VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR: u32 = 0x01;

// Format feature flags
pub const VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT: u32 = 0x0001;
pub const VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT: u32 = 0x0002;
pub const VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER: u32 = 4;
pub const VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER: u32 = 5;
pub const VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT: u32 = 0x0008;
pub const VK_FORMAT_FEATURE_STORAGE_TEXEL_BUFFER_BIT: u32 = 0x0010;
pub const VK_FORMAT_FEATURE_VERTEX_BUFFER_BIT: u32 = 0x0040;
pub const VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT: u32 = 0x0080;
pub const VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT: u32 = 0x0100;
pub const VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT: u32 = 0x0200;
pub const VK_FORMAT_FEATURE_BLIT_SRC_BIT: u32 = 0x0400;
pub const VK_FORMAT_FEATURE_BLIT_DST_BIT: u32 = 0x0800;
pub const VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT: u32 = 0x1000;
pub const VK_FORMAT_FEATURE_TRANSFER_SRC_BIT: u32 = 0x4000;
pub const VK_FORMAT_FEATURE_TRANSFER_DST_BIT: u32 = 0x8000;
pub const VK_FORMAT_FEATURE_MIDPOINT_CHROMA_SAMPLES_BIT: u32 = 0x0002_0000;
pub const VK_FORMAT_FEATURE_SAMPLED_IMAGE_YCBCR_CONVERSION_LINEAR_FILTER_BIT: u32 = 0x0004_0000;
pub const VK_FORMAT_FEATURE_SAMPLED_IMAGE_YCBCR_CONVERSION_SEPARATE_RECONSTRUCTION_FILTER_BIT: u32 =
    0x0008_0000;
pub const VK_FORMAT_FEATURE_DISJOINT_BIT: u32 = 0x0040_0000;
pub const VK_FORMAT_FEATURE_COSITED_CHROMA_SAMPLES_BIT: u32 = 0x0080_0000;

pub const VK_FORMAT_G8B8G8R8_422_UNORM: u32 = 1_000_156_000;
pub const VK_FORMAT_B8G8R8G8_422_UNORM: u32 = 1_000_156_001;
pub const VK_FORMAT_G8_B8_R8_3PLANE_420_UNORM: u32 = 1_000_156_002;
pub const VK_FORMAT_G8_B8R8_2PLANE_420_UNORM: u32 = 1_000_156_003;
pub const VK_FORMAT_G8_B8_R8_3PLANE_422_UNORM: u32 = 1_000_156_004;
pub const VK_FORMAT_G8_B8R8_2PLANE_422_UNORM: u32 = 1_000_156_005;
pub const VK_FORMAT_G8_B8_R8_3PLANE_444_UNORM: u32 = 1_000_156_006;
pub const VK_FORMAT_G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16: u32 = 1_000_156_013;
pub const VK_FORMAT_G16_B16_R16_3PLANE_420_UNORM: u32 = 1_000_156_029;
pub const VK_FORMAT_G16_B16R16_2PLANE_420_UNORM: u32 = 1_000_156_030;
pub const VK_FORMAT_G8_B8R8_2PLANE_444_UNORM: u32 = 1_000_330_000;

pub const VK_DYNAMIC_STATE_PATCH_CONTROL_POINTS_EXT: u32 = 1_000_377_000;
pub const VK_RAY_TRACING_SHADER_GROUP_TYPE_GENERAL_KHR: u32 = 0;
pub const VK_RAY_TRACING_SHADER_GROUP_TYPE_TRIANGLES_HIT_GROUP_KHR: u32 = 1;
pub const VK_RAY_TRACING_SHADER_GROUP_TYPE_PROCEDURAL_HIT_GROUP_KHR: u32 = 2;

#[inline]
pub unsafe fn rd<T: Copy>(p: *const T) -> T {
    std::ptr::read_unaligned(p)
}

#[inline]
pub unsafe fn wr<T>(p: *mut T, v: T) {
    std::ptr::write_unaligned(p, v);
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBaseInStructure {
    pub s_type: u32,
    pub p_next: *const VkBaseInStructure,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBaseOutStructure {
    pub s_type: u32,
    pub p_next: *mut VkBaseOutStructure,
}

pub unsafe fn find_pnext<T: Copy>(mut p_next: *const c_void, s_type: u32) -> Option<T> {
    let mut hops = 0usize;
    while !p_next.is_null() && hops < 128 {
        let hdr = rd(p_next as *const VkBaseInStructure);
        if hdr.s_type == s_type {
            return Some(rd(p_next as *const T));
        }
        p_next = hdr.p_next as *const c_void;
        hops += 1;
    }
    None
}

pub fn copy_cstr<const N: usize>(dst: &mut [c_char; N], s: &str) {
    dst.fill(0);
    for (d, b) in dst.iter_mut().take(N - 1).zip(s.bytes()) {
        *d = b as c_char;
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkExtent2D {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkExtent3D {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkOffset2D {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkOffset3D {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkRect2D {
    pub offset: VkOffset2D,
    pub extent: VkExtent2D,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkViewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkComponentMapping {
    pub r: u32,
    pub g: u32,
    pub b: u32,
    pub a: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkImageSubresourceRange {
    pub aspect_mask: VkFlags,
    pub base_mip_level: u32,
    pub level_count: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkImageSubresourceLayers {
    pub aspect_mask: VkFlags,
    pub mip_level: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union VkClearColorValue {
    pub float32: [f32; 4],
    pub int32: [i32; 4],
    pub uint32: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkClearDepthStencilValue {
    pub depth: f32,
    pub stencil: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union VkClearValue {
    pub color: VkClearColorValue,
    pub depth_stencil: VkClearDepthStencilValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkExtensionProperties {
    pub extension_name: [c_char; VK_MAX_EXTENSION_NAME_SIZE],
    pub spec_version: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkLayerProperties {
    pub layer_name: [c_char; VK_MAX_EXTENSION_NAME_SIZE],
    pub spec_version: u32,
    pub implementation_version: u32,
    pub description: [c_char; VK_MAX_DESCRIPTION_SIZE],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkApplicationInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub p_application_name: *const c_char,
    pub application_version: u32,
    pub p_engine_name: *const c_char,
    pub engine_version: u32,
    pub api_version: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkInstanceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub p_application_info: *const VkApplicationInfo,
    pub enabled_layer_count: u32,
    pub pp_enabled_layer_names: *const *const c_char,
    pub enabled_extension_count: u32,
    pub pp_enabled_extension_names: *const *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDeviceQueueCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub queue_family_index: u32,
    pub queue_count: u32,
    pub p_queue_priorities: *const f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDeviceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub queue_create_info_count: u32,
    pub p_queue_create_infos: *const VkDeviceQueueCreateInfo,
    pub enabled_layer_count: u32,
    pub pp_enabled_layer_names: *const *const c_char,
    pub enabled_extension_count: u32,
    pub pp_enabled_extension_names: *const *const c_char,
    pub p_enabled_features: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDeviceQueueInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub queue_family_index: u32,
    pub queue_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkQueueFamilyProperties {
    pub queue_flags: VkFlags,
    pub queue_count: u32,
    pub timestamp_valid_bits: u32,
    pub min_image_transfer_granularity: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkQueueFamilyProperties2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub queue_family_properties: VkQueueFamilyProperties,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkMemoryType {
    pub property_flags: VkFlags,
    pub heap_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkMemoryHeap {
    pub size: VkDeviceSize,
    pub flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkPhysicalDeviceMemoryProperties {
    pub memory_type_count: u32,
    pub memory_types: [VkMemoryType; VK_MAX_MEMORY_TYPES],
    pub memory_heap_count: u32,
    pub memory_heaps: [VkMemoryHeap; VK_MAX_MEMORY_HEAPS],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceMemoryProperties2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub memory_properties: VkPhysicalDeviceMemoryProperties,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkPhysicalDeviceLimits {
    pub max_image_dimension_1d: u32,
    pub max_image_dimension_2d: u32,
    pub max_image_dimension_3d: u32,
    pub max_image_dimension_cube: u32,
    pub max_image_array_layers: u32,
    pub max_texel_buffer_elements: u32,
    pub max_uniform_buffer_range: u32,
    pub max_storage_buffer_range: u32,
    pub max_push_constants_size: u32,
    pub max_memory_allocation_count: u32,
    pub max_sampler_allocation_count: u32,
    pub buffer_image_granularity: VkDeviceSize,
    pub sparse_address_space_size: VkDeviceSize,
    pub max_bound_descriptor_sets: u32,
    pub max_per_stage_descriptor_samplers: u32,
    pub max_per_stage_descriptor_uniform_buffers: u32,
    pub max_per_stage_descriptor_storage_buffers: u32,
    pub max_per_stage_descriptor_sampled_images: u32,
    pub max_per_stage_descriptor_storage_images: u32,
    pub max_per_stage_descriptor_input_attachments: u32,
    pub max_per_stage_resources: u32,
    pub max_descriptor_set_samplers: u32,
    pub max_descriptor_set_uniform_buffers: u32,
    pub max_descriptor_set_uniform_buffers_dynamic: u32,
    pub max_descriptor_set_storage_buffers: u32,
    pub max_descriptor_set_storage_buffers_dynamic: u32,
    pub max_descriptor_set_sampled_images: u32,
    pub max_descriptor_set_storage_images: u32,
    pub max_descriptor_set_input_attachments: u32,
    pub max_vertex_input_attributes: u32,
    pub max_vertex_input_bindings: u32,
    pub max_vertex_input_attribute_offset: u32,
    pub max_vertex_input_binding_stride: u32,
    pub max_vertex_output_components: u32,
    pub max_tessellation_generation_level: u32,
    pub max_tessellation_patch_size: u32,
    pub max_tessellation_control_per_vertex_input_components: u32,
    pub max_tessellation_control_per_vertex_output_components: u32,
    pub max_tessellation_control_per_patch_output_components: u32,
    pub max_tessellation_control_total_output_components: u32,
    pub max_tessellation_evaluation_input_components: u32,
    pub max_tessellation_evaluation_output_components: u32,
    pub max_geometry_shader_invocations: u32,
    pub max_geometry_input_components: u32,
    pub max_geometry_output_components: u32,
    pub max_geometry_output_vertices: u32,
    pub max_geometry_total_output_components: u32,
    pub max_fragment_input_components: u32,
    pub max_fragment_output_attachments: u32,
    pub max_fragment_dual_src_attachments: u32,
    pub max_fragment_combined_output_resources: u32,
    pub max_compute_shared_memory_size: u32,
    pub max_compute_work_group_count: [u32; 3],
    pub max_compute_work_group_invocations: u32,
    pub max_compute_work_group_size: [u32; 3],
    pub sub_pixel_precision_bits: u32,
    pub sub_texel_precision_bits: u32,
    pub mipmap_precision_bits: u32,
    pub max_draw_indexed_index_value: u32,
    pub max_draw_indirect_count: u32,
    pub max_sampler_lod_bias: f32,
    pub max_sampler_anisotropy: f32,
    pub max_viewports: u32,
    pub max_viewport_dimensions: [u32; 2],
    pub viewport_bounds_range: [f32; 2],
    pub viewport_sub_pixel_bits: u32,
    pub min_memory_map_alignment: usize,
    pub min_texel_buffer_offset_alignment: VkDeviceSize,
    pub min_uniform_buffer_offset_alignment: VkDeviceSize,
    pub min_storage_buffer_offset_alignment: VkDeviceSize,
    pub min_texel_offset: i32,
    pub max_texel_offset: u32,
    pub min_texel_gather_offset: i32,
    pub max_texel_gather_offset: u32,
    pub min_interpolation_offset: f32,
    pub max_interpolation_offset: f32,
    pub sub_pixel_interpolation_offset_bits: u32,
    pub max_framebuffer_width: u32,
    pub max_framebuffer_height: u32,
    pub max_framebuffer_layers: u32,
    pub framebuffer_color_sample_counts: VkFlags,
    pub framebuffer_depth_sample_counts: VkFlags,
    pub framebuffer_stencil_sample_counts: VkFlags,
    pub framebuffer_no_attachments_sample_counts: VkFlags,
    pub max_color_attachments: u32,
    pub sampled_image_color_sample_counts: VkFlags,
    pub sampled_image_integer_sample_counts: VkFlags,
    pub sampled_image_depth_sample_counts: VkFlags,
    pub sampled_image_stencil_sample_counts: VkFlags,
    pub storage_image_sample_counts: VkFlags,
    pub max_sample_mask_words: u32,
    pub timestamp_compute_and_graphics: VkBool32,
    pub timestamp_period: f32,
    pub max_clip_distances: u32,
    pub max_cull_distances: u32,
    pub max_combined_clip_and_cull_distances: u32,
    pub discrete_queue_priorities: u32,
    pub point_size_range: [f32; 2],
    pub line_width_range: [f32; 2],
    pub point_size_granularity: f32,
    pub line_width_granularity: f32,
    pub strict_lines: VkBool32,
    pub standard_sample_locations: VkBool32,
    pub optimal_buffer_copy_offset_alignment: VkDeviceSize,
    pub optimal_buffer_copy_row_pitch_alignment: VkDeviceSize,
    pub non_coherent_atom_size: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkPhysicalDeviceSparseProperties {
    pub residency_standard_2d_block_shape: VkBool32,
    pub residency_standard_2d_multisample_block_shape: VkBool32,
    pub residency_standard_3d_block_shape: VkBool32,
    pub residency_aligned_mip_size: VkBool32,
    pub residency_non_resident_strict: VkBool32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceProperties {
    pub api_version: u32,
    pub driver_version: u32,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: u32,
    pub device_name: [c_char; VK_MAX_PHYSICAL_DEVICE_NAME_SIZE],
    pub pipeline_cache_uuid: [u8; VK_UUID_SIZE],
    pub limits: VkPhysicalDeviceLimits,
    pub sparse_properties: VkPhysicalDeviceSparseProperties,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceProperties2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub properties: VkPhysicalDeviceProperties,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceFeatures {
    pub fields: [VkBool32; 55],
}

impl Default for VkPhysicalDeviceFeatures {
    fn default() -> Self {
        Self { fields: [0; 55] }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceFeatures2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub features: VkPhysicalDeviceFeatures,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceGroupProperties {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub physical_device_count: u32,
    pub physical_devices: [usize; 32],
    pub subset_allocation: VkBool32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkFormatProperties {
    pub linear_tiling_features: VkFlags,
    pub optimal_tiling_features: VkFlags,
    pub buffer_features: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkFormatProperties2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub format_properties: VkFormatProperties,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkImageFormatProperties {
    pub max_extent: VkExtent3D,
    pub max_mip_levels: u32,
    pub max_array_layers: u32,
    pub sample_counts: VkFlags,
    pub max_resource_size: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageFormatProperties2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub image_format_properties: VkImageFormatProperties,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceImageFormatInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub format: u32,
    pub image_type: u32,
    pub tiling: u32,
    pub usage: VkFlags,
    pub flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkMemoryAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub allocation_size: VkDeviceSize,
    pub memory_type_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkMemoryRequirements {
    pub size: VkDeviceSize,
    pub alignment: VkDeviceSize,
    pub memory_type_bits: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkMemoryRequirements2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub memory_requirements: VkMemoryRequirements,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBufferCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub size: VkDeviceSize,
    pub usage: VkFlags,
    pub sharing_mode: u32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub image_type: u32,
    pub format: u32,
    pub extent: VkExtent3D,
    pub mip_levels: u32,
    pub array_layers: u32,
    pub samples: u32,
    pub tiling: u32,
    pub usage: VkFlags,
    pub sharing_mode: u32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
    pub initial_layout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBufferViewCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub buffer: u64,
    pub format: u32,
    pub offset: VkDeviceSize,
    pub range: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageViewMinLodCreateInfoEXT {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub min_lod: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageViewCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub image: u64,
    pub view_type: u32,
    pub format: u32,
    pub components: VkComponentMapping,
    pub subresource_range: VkImageSubresourceRange,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageSubresource {
    pub aspect_mask: VkFlags,
    pub mip_level: u32,
    pub array_layer: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSubresourceLayout {
    pub offset: VkDeviceSize,
    pub size: VkDeviceSize,
    pub row_pitch: VkDeviceSize,
    pub array_pitch: VkDeviceSize,
    pub depth_pitch: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBindBufferMemoryInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub buffer: u64,
    pub memory: u64,
    pub memory_offset: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBindImageMemoryInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub image: u64,
    pub memory: u64,
    pub memory_offset: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBufferMemoryRequirementsInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub buffer: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageMemoryRequirementsInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub image: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDeviceBufferMemoryRequirements {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub p_create_info: *const VkBufferCreateInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDeviceImageMemoryRequirements {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub p_create_info: *const VkImageCreateInfo,
    pub plane_aspect: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkMemoryMapInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub memory: u64,
    pub offset: VkDeviceSize,
    pub size: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkMemoryUnmapInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub memory: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSamplerCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub mag_filter: u32,
    pub min_filter: u32,
    pub mipmap_mode: u32,
    pub address_mode_u: u32,
    pub address_mode_v: u32,
    pub address_mode_w: u32,
    pub mip_lod_bias: f32,
    pub anisotropy_enable: VkBool32,
    pub max_anisotropy: f32,
    pub compare_enable: VkBool32,
    pub compare_op: u32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub border_color: u32,
    pub unnormalized_coordinates: VkBool32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkShaderModuleCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub code_size: usize,
    pub p_code: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSpecializationMapEntry {
    pub constant_id: u32,
    pub offset: u32,
    pub size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSpecializationInfo {
    pub map_entry_count: u32,
    pub p_map_entries: *const VkSpecializationMapEntry,
    pub data_size: usize,
    pub p_data: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineShaderStageCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub stage: u32,
    pub module: u64,
    pub p_name: *const c_char,
    pub p_specialization_info: *const VkSpecializationInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorSetLayoutBinding {
    pub binding: u32,
    pub descriptor_type: u32,
    pub descriptor_count: u32,
    pub stage_flags: VkFlags,
    pub p_immutable_samplers: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorSetLayoutCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub binding_count: u32,
    pub p_bindings: *const VkDescriptorSetLayoutBinding,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorSetLayoutSupport {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub supported: VkBool32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPushConstantRange {
    pub stage_flags: VkFlags,
    pub offset: u32,
    pub size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineLayoutCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub set_layout_count: u32,
    pub p_set_layouts: *const u64,
    pub push_constant_range_count: u32,
    pub p_push_constant_ranges: *const VkPushConstantRange,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorPoolCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub max_sets: u32,
    pub pool_size_count: u32,
    pub p_pool_sizes: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorSetAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub descriptor_pool: u64,
    pub descriptor_set_count: u32,
    pub p_set_layouts: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorImageInfo {
    pub sampler: u64,
    pub image_view: u64,
    pub image_layout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorBufferInfo {
    pub buffer: u64,
    pub offset: VkDeviceSize,
    pub range: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkWriteDescriptorSet {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub dst_set: u64,
    pub dst_binding: u32,
    pub dst_array_element: u32,
    pub descriptor_count: u32,
    pub descriptor_type: u32,
    pub p_image_info: *const VkDescriptorImageInfo,
    pub p_buffer_info: *const VkDescriptorBufferInfo,
    pub p_texel_buffer_view: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCopyDescriptorSet {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_set: u64,
    pub src_binding: u32,
    pub src_array_element: u32,
    pub dst_set: u64,
    pub dst_binding: u32,
    pub dst_array_element: u32,
    pub descriptor_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAttachmentDescription {
    pub flags: VkFlags,
    pub format: u32,
    pub samples: u32,
    pub load_op: u32,
    pub store_op: u32,
    pub stencil_load_op: u32,
    pub stencil_store_op: u32,
    pub initial_layout: u32,
    pub final_layout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAttachmentReference {
    pub attachment: u32,
    pub layout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSubpassDescription {
    pub flags: VkFlags,
    pub pipeline_bind_point: u32,
    pub input_attachment_count: u32,
    pub p_input_attachments: *const VkAttachmentReference,
    pub color_attachment_count: u32,
    pub p_color_attachments: *const VkAttachmentReference,
    pub p_resolve_attachments: *const VkAttachmentReference,
    pub p_depth_stencil_attachment: *const VkAttachmentReference,
    pub preserve_attachment_count: u32,
    pub p_preserve_attachments: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkRenderPassCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub attachment_count: u32,
    pub p_attachments: *const VkAttachmentDescription,
    pub subpass_count: u32,
    pub p_subpasses: *const VkSubpassDescription,
    pub dependency_count: u32,
    pub p_dependencies: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAttachmentDescription2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub format: u32,
    pub samples: u32,
    pub load_op: u32,
    pub store_op: u32,
    pub stencil_load_op: u32,
    pub stencil_store_op: u32,
    pub initial_layout: u32,
    pub final_layout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAttachmentReference2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub attachment: u32,
    pub layout: u32,
    pub aspect_mask: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSubpassDescription2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub pipeline_bind_point: u32,
    pub view_mask: u32,
    pub input_attachment_count: u32,
    pub p_input_attachments: *const VkAttachmentReference2,
    pub color_attachment_count: u32,
    pub p_color_attachments: *const VkAttachmentReference2,
    pub p_resolve_attachments: *const VkAttachmentReference2,
    pub p_depth_stencil_attachment: *const VkAttachmentReference2,
    pub preserve_attachment_count: u32,
    pub p_preserve_attachments: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkRenderPassCreateInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub attachment_count: u32,
    pub p_attachments: *const VkAttachmentDescription2,
    pub subpass_count: u32,
    pub p_subpasses: *const VkSubpassDescription2,
    pub dependency_count: u32,
    pub p_dependencies: *const c_void,
    pub correlated_view_mask_count: u32,
    pub p_correlated_view_masks: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkFramebufferCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub render_pass: u64,
    pub attachment_count: u32,
    pub p_attachments: *const u64,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkVertexInputBindingDescription {
    pub binding: u32,
    pub stride: u32,
    pub input_rate: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkVertexInputAttributeDescription {
    pub location: u32,
    pub binding: u32,
    pub format: u32,
    pub offset: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineVertexInputStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub vertex_binding_description_count: u32,
    pub p_vertex_binding_descriptions: *const VkVertexInputBindingDescription,
    pub vertex_attribute_description_count: u32,
    pub p_vertex_attribute_descriptions: *const VkVertexInputAttributeDescription,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineInputAssemblyStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub topology: u32,
    pub primitive_restart_enable: VkBool32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineViewportStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub viewport_count: u32,
    pub p_viewports: *const VkViewport,
    pub scissor_count: u32,
    pub p_scissors: *const VkRect2D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineRasterizationStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub depth_clamp_enable: VkBool32,
    pub rasterizer_discard_enable: VkBool32,
    pub polygon_mode: u32,
    pub cull_mode: VkFlags,
    pub front_face: u32,
    pub depth_bias_enable: VkBool32,
    pub depth_bias_constant_factor: f32,
    pub depth_bias_clamp: f32,
    pub depth_bias_slope_factor: f32,
    pub line_width: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineMultisampleStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub rasterization_samples: u32,
    pub sample_shading_enable: VkBool32,
    pub min_sample_shading: f32,
    pub p_sample_mask: *const u32,
    pub alpha_to_coverage_enable: VkBool32,
    pub alpha_to_one_enable: VkBool32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct VkStencilOpState {
    pub fail_op: u32,
    pub pass_op: u32,
    pub depth_fail_op: u32,
    pub compare_op: u32,
    pub compare_mask: u32,
    pub write_mask: u32,
    pub reference: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineDepthStencilStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub depth_test_enable: VkBool32,
    pub depth_write_enable: VkBool32,
    pub depth_compare_op: u32,
    pub depth_bounds_test_enable: VkBool32,
    pub stencil_test_enable: VkBool32,
    pub front: VkStencilOpState,
    pub back: VkStencilOpState,
    pub min_depth_bounds: f32,
    pub max_depth_bounds: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineColorBlendAttachmentState {
    pub blend_enable: VkBool32,
    pub src_color_blend_factor: u32,
    pub dst_color_blend_factor: u32,
    pub color_blend_op: u32,
    pub src_alpha_blend_factor: u32,
    pub dst_alpha_blend_factor: u32,
    pub alpha_blend_op: u32,
    pub color_write_mask: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineColorBlendStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub logic_op_enable: VkBool32,
    pub logic_op: u32,
    pub attachment_count: u32,
    pub p_attachments: *const VkPipelineColorBlendAttachmentState,
    pub blend_constants: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineDynamicStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub dynamic_state_count: u32,
    pub p_dynamic_states: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineRenderingCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub view_mask: u32,
    pub color_attachment_count: u32,
    pub p_color_attachment_formats: *const u32,
    pub depth_attachment_format: u32,
    pub stencil_attachment_format: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkGraphicsPipelineCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub stage_count: u32,
    pub p_stages: *const VkPipelineShaderStageCreateInfo,
    pub p_vertex_input_state: *const VkPipelineVertexInputStateCreateInfo,
    pub p_input_assembly_state: *const VkPipelineInputAssemblyStateCreateInfo,
    pub p_tessellation_state: *const c_void,
    pub p_viewport_state: *const VkPipelineViewportStateCreateInfo,
    pub p_rasterization_state: *const VkPipelineRasterizationStateCreateInfo,
    pub p_multisample_state: *const VkPipelineMultisampleStateCreateInfo,
    pub p_depth_stencil_state: *const VkPipelineDepthStencilStateCreateInfo,
    pub p_color_blend_state: *const VkPipelineColorBlendStateCreateInfo,
    pub p_dynamic_state: *const VkPipelineDynamicStateCreateInfo,
    pub layout: u64,
    pub render_pass: u64,
    pub subpass: u32,
    pub base_pipeline_handle: u64,
    pub base_pipeline_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkComputePipelineCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub stage: VkPipelineShaderStageCreateInfo,
    pub layout: u64,
    pub base_pipeline_handle: u64,
    pub base_pipeline_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCommandPoolCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub queue_family_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCommandBufferAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub command_pool: u64,
    pub level: u32,
    pub command_buffer_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkRenderPassBeginInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub render_pass: u64,
    pub framebuffer: u64,
    pub render_area: VkRect2D,
    pub clear_value_count: u32,
    pub p_clear_values: *const VkClearValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkRenderingAttachmentInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub image_view: u64,
    pub image_layout: u32,
    pub resolve_mode: u32,
    pub resolve_image_view: u64,
    pub resolve_image_layout: u32,
    pub load_op: u32,
    pub store_op: u32,
    pub clear_value: VkClearValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkRenderingInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub render_area: VkRect2D,
    pub layer_count: u32,
    pub view_mask: u32,
    pub color_attachment_count: u32,
    pub p_color_attachments: *const VkRenderingAttachmentInfo,
    pub p_depth_attachment: *const VkRenderingAttachmentInfo,
    pub p_stencil_attachment: *const VkRenderingAttachmentInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkFenceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSemaphoreCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSemaphoreTypeCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub semaphore_type: u32,
    pub initial_value: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkTimelineSemaphoreSubmitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_value_count: u32,
    pub p_wait_semaphore_values: *const u64,
    pub signal_semaphore_value_count: u32,
    pub p_signal_semaphore_values: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSemaphoreWaitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub semaphore_count: u32,
    pub p_semaphores: *const u64,
    pub p_values: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSemaphoreSignalInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub semaphore: u64,
    pub value: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSubmitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_count: u32,
    pub p_wait_semaphores: *const u64,
    pub p_wait_dst_stage_mask: *const VkFlags,
    pub command_buffer_count: u32,
    pub p_command_buffers: *const usize,
    pub signal_semaphore_count: u32,
    pub p_signal_semaphores: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSemaphoreSubmitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub semaphore: u64,
    pub value: u64,
    pub stage_mask: VkFlags64,
    pub device_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCommandBufferSubmitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub command_buffer: usize,
    pub device_mask: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSubmitInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub wait_semaphore_info_count: u32,
    pub p_wait_semaphore_infos: *const VkSemaphoreSubmitInfo,
    pub command_buffer_info_count: u32,
    pub p_command_buffer_infos: *const VkCommandBufferSubmitInfo,
    pub signal_semaphore_info_count: u32,
    pub p_signal_semaphore_infos: *const VkSemaphoreSubmitInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBufferCopy {
    pub src_offset: VkDeviceSize,
    pub dst_offset: VkDeviceSize,
    pub size: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBufferCopy2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_offset: VkDeviceSize,
    pub dst_offset: VkDeviceSize,
    pub size: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCopyBufferInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_buffer: u64,
    pub dst_buffer: u64,
    pub region_count: u32,
    pub p_regions: *const VkBufferCopy2,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageCopy {
    pub src_subresource: VkImageSubresourceLayers,
    pub src_offset: VkOffset3D,
    pub dst_subresource: VkImageSubresourceLayers,
    pub dst_offset: VkOffset3D,
    pub extent: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageCopy2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_subresource: VkImageSubresourceLayers,
    pub src_offset: VkOffset3D,
    pub dst_subresource: VkImageSubresourceLayers,
    pub dst_offset: VkOffset3D,
    pub extent: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCopyImageInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_image: u64,
    pub src_image_layout: u32,
    pub dst_image: u64,
    pub dst_image_layout: u32,
    pub region_count: u32,
    pub p_regions: *const VkImageCopy2,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBufferImageCopy {
    pub buffer_offset: VkDeviceSize,
    pub buffer_row_length: u32,
    pub buffer_image_height: u32,
    pub image_subresource: VkImageSubresourceLayers,
    pub image_offset: VkOffset3D,
    pub image_extent: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBufferImageCopy2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub buffer_offset: VkDeviceSize,
    pub buffer_row_length: u32,
    pub buffer_image_height: u32,
    pub image_subresource: VkImageSubresourceLayers,
    pub image_offset: VkOffset3D,
    pub image_extent: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCopyBufferToImageInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_buffer: u64,
    pub dst_image: u64,
    pub dst_image_layout: u32,
    pub region_count: u32,
    pub p_regions: *const VkBufferImageCopy2,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCopyImageToBufferInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_image: u64,
    pub src_image_layout: u32,
    pub dst_buffer: u64,
    pub region_count: u32,
    pub p_regions: *const VkBufferImageCopy2,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageBlit {
    pub src_subresource: VkImageSubresourceLayers,
    pub src_offsets: [VkOffset3D; 2],
    pub dst_subresource: VkImageSubresourceLayers,
    pub dst_offsets: [VkOffset3D; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageBlit2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_subresource: VkImageSubresourceLayers,
    pub src_offsets: [VkOffset3D; 2],
    pub dst_subresource: VkImageSubresourceLayers,
    pub dst_offsets: [VkOffset3D; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBlitImageInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_image: u64,
    pub src_image_layout: u32,
    pub dst_image: u64,
    pub dst_image_layout: u32,
    pub region_count: u32,
    pub p_regions: *const VkImageBlit2,
    pub filter: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageResolve {
    pub src_subresource: VkImageSubresourceLayers,
    pub src_offset: VkOffset3D,
    pub dst_subresource: VkImageSubresourceLayers,
    pub dst_offset: VkOffset3D,
    pub extent: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkMetalSurfaceCreateInfoEXT {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub p_layer: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSurfaceCapabilitiesKHR {
    pub min_image_count: u32,
    pub max_image_count: u32,
    pub current_extent: VkExtent2D,
    pub min_image_extent: VkExtent2D,
    pub max_image_extent: VkExtent2D,
    pub max_image_array_layers: u32,
    pub supported_transforms: VkFlags,
    pub current_transform: VkFlags,
    pub supported_composite_alpha: VkFlags,
    pub supported_usage_flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSurfaceCapabilities2KHR {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub surface_capabilities: VkSurfaceCapabilitiesKHR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceSurfaceInfo2KHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub surface: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSurfaceFormatKHR {
    pub format: u32,
    pub color_space: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSurfaceFormat2KHR {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub surface_format: VkSurfaceFormatKHR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSwapchainCreateInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub surface: u64,
    pub min_image_count: u32,
    pub image_format: u32,
    pub image_color_space: u32,
    pub image_extent: VkExtent2D,
    pub image_array_layers: u32,
    pub image_usage: VkFlags,
    pub image_sharing_mode: u32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
    pub pre_transform: VkFlags,
    pub composite_alpha: VkFlags,
    pub present_mode: u32,
    pub clipped: VkBool32,
    pub old_swapchain: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAcquireNextImageInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub swapchain: u64,
    pub timeout: u64,
    pub semaphore: u64,
    pub fence: u64,
    pub device_mask: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPresentInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_count: u32,
    pub p_wait_semaphores: *const u64,
    pub swapchain_count: u32,
    pub p_swapchains: *const u64,
    pub p_image_indices: *const u32,
    pub p_results: *mut VkResult,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBufferDeviceAddressInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub buffer: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageResolve2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_subresource: VkImageSubresourceLayers,
    pub src_offset: VkOffset3D,
    pub dst_subresource: VkImageSubresourceLayers,
    pub dst_offset: VkOffset3D,
    pub extent: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkResolveImageInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_image: u64,
    pub src_image_layout: u32,
    pub dst_image: u64,
    pub dst_image_layout: u32,
    pub region_count: u32,
    pub p_regions: *const VkImageResolve2,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorUpdateTemplateEntry {
    pub dst_binding: u32,
    pub dst_array_element: u32,
    pub descriptor_count: u32,
    pub descriptor_type: u32,
    pub offset: usize,
    pub stride: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorUpdateTemplateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub descriptor_update_entry_count: u32,
    pub p_descriptor_update_entries: *const VkDescriptorUpdateTemplateEntry,
    pub template_type: u32,
    pub descriptor_set_layout: u64,
    pub pipeline_bind_point: u32,
    pub pipeline_layout: u64,
    pub set: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorSetLayoutBindingFlagsCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub binding_count: u32,
    pub p_binding_flags: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDescriptorSetVariableDescriptorCountAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub descriptor_set_count: u32,
    pub p_descriptor_counts: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkQueryPoolCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub query_type: u32,
    pub query_count: u32,
    pub pipeline_statistics: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSparseMemoryBind {
    pub resource_offset: VkDeviceSize,
    pub size: VkDeviceSize,
    pub memory: u64,
    pub memory_offset: VkDeviceSize,
    pub flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSparseBufferMemoryBindInfo {
    pub buffer: u64,
    pub bind_count: u32,
    pub p_binds: *const VkSparseMemoryBind,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSparseImageOpaqueMemoryBindInfo {
    pub image: u64,
    pub bind_count: u32,
    pub p_binds: *const VkSparseMemoryBind,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSparseImageMemoryBind {
    pub subresource: VkImageSubresource,
    pub offset: VkOffset3D,
    pub extent: VkExtent3D,
    pub memory: u64,
    pub memory_offset: VkDeviceSize,
    pub flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSparseImageMemoryBindInfo {
    pub image: u64,
    pub bind_count: u32,
    pub p_binds: *const VkSparseImageMemoryBind,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBindSparseInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_count: u32,
    pub p_wait_semaphores: *const u64,
    pub buffer_bind_count: u32,
    pub p_buffer_binds: *const VkSparseBufferMemoryBindInfo,
    pub image_opaque_bind_count: u32,
    pub p_image_opaque_binds: *const VkSparseImageOpaqueMemoryBindInfo,
    pub image_bind_count: u32,
    pub p_image_binds: *const VkSparseImageMemoryBindInfo,
    pub signal_semaphore_count: u32,
    pub p_signal_semaphores: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkSparseImageFormatProperties {
    pub aspect_mask: VkFlags,
    pub image_granularity: VkExtent3D,
    pub flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkSparseImageMemoryRequirements {
    pub format_properties: VkSparseImageFormatProperties,
    pub image_mip_tail_first_lod: u32,
    pub image_mip_tail_size: VkDeviceSize,
    pub image_mip_tail_offset: VkDeviceSize,
    pub image_mip_tail_stride: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImageSparseMemoryRequirementsInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub image: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSparseImageMemoryRequirements2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub memory_requirements: VkSparseImageMemoryRequirements,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkDeviceImageMemoryRequirementsSparse {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub p_create_info: *const VkImageCreateInfo,
    pub plane_aspect: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkWriteDescriptorSetAccelerationStructureKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub acceleration_structure_count: u32,
    pub p_acceleration_structures: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureCreateInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub create_flags: VkFlags,
    pub buffer: u64,
    pub offset: VkDeviceSize,
    pub size: VkDeviceSize,
    pub ty: u32,
    pub device_address: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureBuildSizesInfoKHR {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub acceleration_structure_size: VkDeviceSize,
    pub update_scratch_size: VkDeviceSize,
    pub build_scratch_size: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureDeviceAddressInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub acceleration_structure: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureGeometryTrianglesDataKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub vertex_format: u32,
    pub vertex_data: u64,
    pub vertex_stride: VkDeviceSize,
    pub max_vertex: u32,
    pub index_type: u32,
    pub index_data: u64,
    pub transform_data: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureGeometryAabbsDataKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub data: u64,
    pub stride: VkDeviceSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureGeometryInstancesDataKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub array_of_pointers: VkBool32,
    pub data: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union VkAccelerationStructureGeometryDataKHR {
    pub triangles: VkAccelerationStructureGeometryTrianglesDataKHR,
    pub aabbs: VkAccelerationStructureGeometryAabbsDataKHR,
    pub instances: VkAccelerationStructureGeometryInstancesDataKHR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureGeometryKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub geometry_type: u32,
    pub geometry: VkAccelerationStructureGeometryDataKHR,
    pub flags: VkFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureBuildGeometryInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub ty: u32,
    pub flags: VkFlags,
    pub mode: u32,
    pub src_acceleration_structure: u64,
    pub dst_acceleration_structure: u64,
    pub geometry_count: u32,
    pub p_geometries: *const VkAccelerationStructureGeometryKHR,
    pub pp_geometries: *const *const VkAccelerationStructureGeometryKHR,
    pub scratch_data: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureBuildRangeInfoKHR {
    pub primitive_count: u32,
    pub primitive_offset: u32,
    pub first_vertex: u32,
    pub transform_offset: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkAccelerationStructureInstanceKHR {
    pub transform: [[f32; 4]; 3],
    pub instance_custom_index_and_mask: u32,
    pub sbt_offset_and_flags: u32,
    pub acceleration_structure_reference: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkCopyAccelerationStructureInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src: u64,
    pub dst: u64,
    pub mode: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPipelineTessellationStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub patch_control_points: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSamplerYcbcrConversionCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub format: u32,
    pub ycbcr_model: u32,
    pub ycbcr_range: u32,
    pub components: VkComponentMapping,
    pub x_chroma_offset: u32,
    pub y_chroma_offset: u32,
    pub chroma_filter: u32,
    pub force_explicit_reconstruction: VkBool32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkSamplerYcbcrConversionInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub conversion: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkBindImagePlaneMemoryInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub plane_aspect: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkImagePlaneMemoryRequirementsInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub plane_aspect: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkRayTracingShaderGroupCreateInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub ty: u32,
    pub general_shader: u32,
    pub closest_hit_shader: u32,
    pub any_hit_shader: u32,
    pub intersection_shader: u32,
    pub p_shader_group_capture_replay_handle: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkRayTracingPipelineCreateInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: VkFlags,
    pub stage_count: u32,
    pub p_stages: *const VkPipelineShaderStageCreateInfo,
    pub group_count: u32,
    pub p_groups: *const VkRayTracingShaderGroupCreateInfoKHR,
    pub max_pipeline_ray_recursion_depth: u32,
    pub p_library_info: *const c_void,
    pub p_library_interface: *const c_void,
    pub p_dynamic_state: *const VkPipelineDynamicStateCreateInfo,
    pub layout: u64,
    pub base_pipeline_handle: u64,
    pub base_pipeline_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VkStridedDeviceAddressRegionKHR {
    pub device_address: u64,
    pub stride: u64,
    pub size: u64,
}
