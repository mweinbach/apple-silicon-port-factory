//! Extended unit and physical Metal 4 GPU tests for `vulkan-metal`:
//! blit (scaling/flip/format conversion/integer), MSAA resolve (whole + sub-rect),
//! occlusion & timestamp query pools, descriptor update templates, BDA in shaders,
//! descriptor array indexing, inline ray query + BLAS/TLAS + compacted size,
//! sparse buffer & image binding, EDS3 dynamic state, mesh shaders, and honest
//! YCbCr rejection.

use super::*;
use std::ffi::{c_char, CStr};

pub(super) fn spv_push(w: &mut Vec<u32>, op: u32, args: &[u32]) {
    w.push((((args.len() + 1) as u32) << 16) | op);
    w.extend_from_slice(args);
}

pub(super) fn spv_str(s: &str) -> Vec<u32> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    b.chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

/// SPIR-V 1.5 compute shader (1,1,1) using `PhysicalStorageBuffer64`:
/// PushConstant { uint64_t src; uint64_t dst; };
/// *dst = *src + 42u;
fn bda_add42_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0500, 0, 64, 0];
    spv_push(&mut w, 17, &[1]); // OpCapability Shader
    spv_push(&mut w, 17, &[11]); // OpCapability Int64
    spv_push(&mut w, 17, &[5347]); // OpCapability PhysicalStorageBufferAddresses
    spv_push(&mut w, 14, &[5348, 1]); // OpMemoryModel PhysicalStorageBuffer64 GLSL450
    let mut ep = vec![5, 30]; // GLCompute, %30
    ep.extend(spv_str("main"));
    ep.push(20); // push constant var %20
    spv_push(&mut w, 15, &ep); // OpEntryPoint
    spv_push(&mut w, 16, &[30, 17, 1, 1, 1]); // OpExecutionMode LocalSize 1 1 1
    spv_push(&mut w, 71, &[12, 2]); // OpDecorate %12 Block
    spv_push(&mut w, 72, &[12, 0, 35, 0]); // MemberDecorate %12 0 Offset 0
    spv_push(&mut w, 72, &[12, 1, 35, 8]); // MemberDecorate %12 1 Offset 8
    spv_push(&mut w, 71, &[13, 2]); // Block? no, %10 is ptr to u32 struct
    w.truncate(w.len() - 3);
    spv_push(&mut w, 71, &[10, 6, 4]); // ArrayStride 4 on %10 (PhysicalStorageBuffer ptr)
    spv_push(&mut w, 71, &[11, 2]); // Block on %11 { u32 }
    spv_push(&mut w, 72, &[11, 0, 35, 0]); // Offset 0
    spv_push(&mut w, 19, &[1]); // TypeVoid
    spv_push(&mut w, 33, &[2, 1]); // TypeFunction void()
    spv_push(&mut w, 21, &[3, 32, 0]); // u32
    spv_push(&mut w, 21, &[4, 64, 0]); // u64
    spv_push(&mut w, 43, &[3, 6, 0]); // 0u
    spv_push(&mut w, 43, &[3, 7, 1]); // 1u
    spv_push(&mut w, 43, &[3, 8, 42]); // 42u
    spv_push(&mut w, 30, &[11, 3]); // struct { u32 }
    spv_push(&mut w, 32, &[10, 5349, 11]); // ptr PhysicalStorageBuffer { u32 }
    spv_push(&mut w, 32, &[16, 5349, 3]); // ptr PhysicalStorageBuffer u32
    spv_push(&mut w, 30, &[12, 4, 4]); // struct { u64, u64 }
    spv_push(&mut w, 32, &[13, 9, 12]); // ptr PushConstant { u64, u64 }
    spv_push(&mut w, 32, &[14, 9, 4]); // ptr PushConstant u64
    spv_push(&mut w, 59, &[13, 20, 9]); // Variable PushConstant %20
    spv_push(&mut w, 54, &[1, 30, 0, 2]); // Function
    spv_push(&mut w, 248, &[31]); // Label
    spv_push(&mut w, 65, &[14, 32, 20, 6]); // AccessChain src_addr
    spv_push(&mut w, 61, &[4, 33, 32]); // Load u64
    spv_push(&mut w, 65, &[14, 34, 20, 7]); // AccessChain dst_addr
    spv_push(&mut w, 61, &[4, 35, 34]); // Load u64
    spv_push(&mut w, 120, &[10, 36, 33]); // ConvertUToPtr src
    spv_push(&mut w, 120, &[10, 37, 35]); // ConvertUToPtr dst
    spv_push(&mut w, 65, &[16, 38, 36, 6]); // AccessChain src.val
    spv_push(&mut w, 61, &[3, 39, 38, 2, 4]); // Load Aligned 4
    spv_push(&mut w, 128, &[3, 40, 39, 8]); // IAdd + 42
    spv_push(&mut w, 65, &[16, 41, 37, 6]); // AccessChain dst.val
    spv_push(&mut w, 62, &[41, 40, 2, 4]); // Store Aligned 4
    spv_push(&mut w, 253, &[]); // Return
    spv_push(&mut w, 56, &[]); // FunctionEnd
    w
}

/// SPIR-V 1.3 compute shader (1,1,1) using `SPV_KHR_ray_query` (same layout as
/// `dxil-metal/src/spirv_metal/extensions/query/tests/fixture.rs`):
/// set=4, binding=7: accelerationStructureEXT tlas;
/// set=3, binding=2: buffer Out { uvec2 unused; uint result; };
/// Casts ray from (0,0,0) dir (0,0,1) tmin=0 tmax=10 and stores committed hit type.
pub(super) fn ray_query_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 64, 0];
    spv_push(&mut w, 17, &[4472]); // Capability RayQueryKHR
    spv_push(&mut w, 10, &spv_str("SPV_KHR_ray_query")); // Extension
    spv_push(&mut w, 14, &[0, 1]); // MemoryModel Logical GLSL450
    let mut ep = vec![5, 30];
    ep.extend(spv_str("main"));
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[30, 17, 1, 1, 1]);
    spv_push(&mut w, 71, &[17, 2]); // Block
    spv_push(&mut w, 72, &[17, 0, 35, 0]);
    spv_push(&mut w, 72, &[17, 1, 35, 8]);
    spv_push(&mut w, 71, &[23, 34, 3]); // DescriptorSet 3
    spv_push(&mut w, 71, &[23, 33, 2]); // Binding 2
    spv_push(&mut w, 71, &[24, 34, 4]); // DescriptorSet 4
    spv_push(&mut w, 71, &[24, 33, 7]); // Binding 7
    spv_push(&mut w, 19, &[1]); // void
    spv_push(&mut w, 20, &[2]); // bool
    spv_push(&mut w, 21, &[3, 32, 0]); // u32
    spv_push(&mut w, 22, &[4, 32]); // f32
    spv_push(&mut w, 23, &[5, 4, 3]); // vec3<f32>
    spv_push(&mut w, 4472, &[6]); // TypeRayQueryKHR
    spv_push(&mut w, 5341, &[7]); // TypeAccelerationStructureKHR
    spv_push(&mut w, 23, &[8, 3, 2]); // uvec2
    spv_push(&mut w, 43, &[3, 9, 0]); // 0u
    spv_push(&mut w, 43, &[3, 10, 1]); // 1u
    spv_push(&mut w, 43, &[3, 11, 255]); // 0xFF
    spv_push(&mut w, 43, &[4, 12, 0]); // 0.0
    spv_push(&mut w, 43, &[4, 13, 1f32.to_bits()]); // 1.0
    spv_push(&mut w, 44, &[5, 14, 12, 12, 12]); // (0,0,0)
    spv_push(&mut w, 44, &[5, 15, 12, 12, 13]); // (0,0,1)
    spv_push(&mut w, 43, &[4, 16, 10f32.to_bits()]); // 10.0
    spv_push(&mut w, 30, &[17, 8, 3]);
    spv_push(&mut w, 32, &[18, 12, 17]); // StorageBuffer
    spv_push(&mut w, 32, &[20, 12, 3]);
    spv_push(&mut w, 32, &[21, 7, 6]); // Function ptr RayQueryKHR
    spv_push(&mut w, 33, &[22, 1]);
    spv_push(&mut w, 59, &[18, 23, 12]);
    spv_push(&mut w, 32, &[25, 0, 7]); // UniformConstant
    spv_push(&mut w, 59, &[25, 24, 0]);
    spv_push(&mut w, 54, &[1, 30, 0, 22]);
    spv_push(&mut w, 248, &[31]);
    spv_push(&mut w, 59, &[21, 32, 7]); // local rayQueryEXT q
    spv_push(&mut w, 61, &[7, 34, 24]); // load tlas
    spv_push(&mut w, 4473, &[32, 34, 10, 11, 14, 12, 15, 16]); // RayQueryInitializeKHR
    spv_push(&mut w, 4477, &[2, 43, 32]); // RayQueryProceedKHR
    spv_push(&mut w, 4479, &[3, 44, 32, 10]); // RayQueryGetIntersectionTypeKHR(COMMITTED=1)
    spv_push(&mut w, 65, &[20, 38, 23, 10]); // &out.result
    spv_push(&mut w, 62, &[38, 44]); // store
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    w
}

struct TestStderrLogger;
impl log::Log for TestStderrLogger {
    fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
        meta.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("[{} {}] {}", record.level(), record.target(), record.args());
        }
    }
    fn flush(&self) {}
}
static TEST_LOGGER: TestStderrLogger = TestStderrLogger;

pub(super) unsafe fn create_device_with_exts(exts: &[*const c_char]) -> (usize, usize, usize, usize) {
    let _ = log::set_logger(&TEST_LOGGER);
    log::set_max_level(log::LevelFilter::Warn);
    register_pso_hooks();
    let app = VkApplicationInfo {
        s_type: 0,
        p_next: null(),
        p_application_name: c"vulkan-metal-ext-test".as_ptr(),
        application_version: 1,
        p_engine_name: c"port-factory".as_ptr(),
        engine_version: 1,
        api_version: make_api_version(0, 1, 3, 0),
    };
    let ici = VkInstanceCreateInfo {
        s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        p_next: null(),
        flags: 0,
        p_application_info: &app,
        enabled_layer_count: 0,
        pp_enabled_layer_names: null(),
        enabled_extension_count: 0,
        pp_enabled_extension_names: null(),
    };
    let mut inst = 0usize;
    assert_eq!(vk_create_instance(&ici, null(), &mut inst), VK_SUCCESS);
    let mut count = 1u32;
    let mut phys = 0usize;
    assert_eq!(
        vk_enumerate_physical_devices(inst, &mut count, &mut phys),
        VK_SUCCESS
    );
    let prio = 1.0f32;
    let qci = VkDeviceQueueCreateInfo {
        s_type: 2,
        p_next: null(),
        flags: 0,
        queue_family_index: 0,
        queue_count: 1,
        p_queue_priorities: &prio,
    };
    let dci = VkDeviceCreateInfo {
        s_type: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        p_next: null(),
        flags: 0,
        queue_create_info_count: 1,
        p_queue_create_infos: &qci,
        enabled_layer_count: 0,
        pp_enabled_layer_names: null(),
        enabled_extension_count: exts.len() as u32,
        pp_enabled_extension_names: exts.as_ptr(),
        p_enabled_features: null(),
    };
    let mut dev = 0usize;
    assert_eq!(vk_create_device(phys, &dci, null(), &mut dev), VK_SUCCESS);
    let mut queue = 0usize;
    vk_get_device_queue(dev, 0, 0, &mut queue);
    (inst, phys, dev, queue)
}

pub(super) unsafe fn alloc_image_2d(
    dev: usize,
    w: u32,
    h: u32,
    format: u32,
    samples: u32,
    usage: u32,
    flags: u32,
) -> (u64, u64, u64) {
    let ici = VkImageCreateInfo {
        s_type: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        p_next: null(),
        flags,
        image_type: 1,
        format,
        extent: VkExtent3D {
            width: w,
            height: h,
            depth: 1,
        },
        mip_levels: 1,
        array_layers: 1,
        samples,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage,
        sharing_mode: 0,
        queue_family_index_count: 0,
        p_queue_family_indices: null(),
        initial_layout: 0,
    };
    let mut img = 0u64;
    assert_eq!(vk_create_image(dev, &ici, null(), &mut img), VK_SUCCESS);
    let mut req = VkMemoryRequirements {
        size: 0,
        alignment: 0,
        memory_type_bits: 0,
    };
    vk_get_image_memory_requirements(dev, img, &mut req);
    let mem = if flags & VK_IMAGE_CREATE_SPARSE_BINDING_BIT != 0 {
        0
    } else {
        let mut m = 0u64;
        let mai = VkMemoryAllocateInfo {
            s_type: 5,
            p_next: null(),
            allocation_size: req.size,
            memory_type_index: 0,
        };
        assert_eq!(vk_allocate_memory(dev, &mai, null(), &mut m), VK_SUCCESS);
        assert_eq!(vk_bind_image_memory(dev, img, m, 0), VK_SUCCESS);
        m
    };
    let mut view = 0u64;
    if mem != 0 {
        let ivci = VkImageViewCreateInfo {
            s_type: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            p_next: null(),
            flags: 0,
            image: img,
            view_type: 1,
            format,
            components: VkComponentMapping {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
            subresource_range: VkImageSubresourceRange {
                aspect_mask: if format == 126 {
                    VK_IMAGE_ASPECT_DEPTH_BIT
                } else {
                    VK_IMAGE_ASPECT_COLOR_BIT
                },
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            },
        };
        assert_eq!(
            vk_create_image_view(dev, &ivci, null(), &mut view),
            VK_SUCCESS
        );
    }
    (img, mem, view)
}

pub(super) unsafe fn submit_one_and_wait(dev: usize, queue: usize, cmd: usize) {
    let mut fence = 0u64;
    assert_eq!(
        vk_create_fence(
            dev,
            &VkFenceCreateInfo {
                s_type: 8,
                p_next: null(),
                flags: 0,
            },
            null(),
            &mut fence,
        ),
        VK_SUCCESS
    );
    let si = VkSubmitInfo {
        s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
        p_next: null(),
        wait_semaphore_count: 0,
        p_wait_semaphores: null(),
        p_wait_dst_stage_mask: null(),
        command_buffer_count: 1,
        p_command_buffers: &cmd,
        signal_semaphore_count: 0,
        p_signal_semaphores: null(),
    };
    assert_eq!(vk_queue_submit(queue, 1, &si, fence), VK_SUCCESS);
    assert_eq!(
        vk_wait_for_fences(dev, 1, &fence, VK_TRUE, 5_000_000_000),
        VK_SUCCESS
    );
    vk_destroy_fence(dev, fence, null());
}

pub(super) unsafe fn new_cmd(dev: usize) -> (u64, usize) {
    let mut pool = 0u64;
    assert_eq!(
        vk_create_command_pool(
            dev,
            &VkCommandPoolCreateInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                p_next: null(),
                flags: 0,
                queue_family_index: 0,
            },
            null(),
            &mut pool,
        ),
        VK_SUCCESS
    );
    let mut cmd = 0usize;
    assert_eq!(
        vk_allocate_command_buffers(
            dev,
            &VkCommandBufferAllocateInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                p_next: null(),
                command_pool: pool,
                level: 0,
                command_buffer_count: 1,
            },
            &mut cmd,
        ),
        VK_SUCCESS
    );
    (pool, cmd)
}

pub(super) unsafe fn make_sm(dev: usize, spv: &[u32]) -> u64 {
    let mut sm = 0u64;
    assert_eq!(
        vk_create_shader_module(
            dev,
            &VkShaderModuleCreateInfo {
                s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                p_next: null(),
                flags: 0,
                code_size: spv.len() * 4,
                p_code: spv.as_ptr(),
            },
            null(),
            &mut sm,
        ),
        VK_SUCCESS
    );
    sm
}

pub(super) fn init_shader_env(tag: &str) -> std::path::PathBuf {
    let tmp = std::env::temp_dir().join(format!("vk-mtl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::env::set_var("PORT_SHADER_COMPILER", "native");
    if std::env::var_os("PORT_SHADER_CACHE").is_none() {
        std::env::set_var("PORT_SHADER_CACHE", tmp.join("cache"));
    }
    if std::env::var_os("PORT_PSO_CACHE").is_none() {
        std::env::set_var("PORT_PSO_CACHE", tmp.join("pso"));
    }
    tmp
}

#[test]
fn feature_queries_ycbcr_and_eds3() {
    if !is_available() {
        return;
    }
    unsafe {
        let (inst, phys, dev, _queue) = create_device_with_exts(&[]);

        // Enumerate device extensions and confirm new extensions are advertised.
        let mut ext_count = 0u32;
        assert_eq!(
            vk_enumerate_device_extension_properties(phys, null(), &mut ext_count, null_mut()),
            VK_SUCCESS
        );
        let mut exts = vec![
            VkExtensionProperties {
                extension_name: [0; VK_MAX_EXTENSION_NAME_SIZE],
                spec_version: 0,
            };
            ext_count as usize
        ];
        assert_eq!(
            vk_enumerate_device_extension_properties(
                phys,
                null(),
                &mut ext_count,
                exts.as_mut_ptr()
            ),
            VK_SUCCESS
        );
        let names: Vec<String> = exts
            .iter()
            .map(|e| CStr::from_ptr(e.extension_name.as_ptr()).to_string_lossy().into_owned())
            .collect();
        for required in [
            "VK_EXT_descriptor_indexing",
            "VK_EXT_host_query_reset",
            "VK_KHR_buffer_device_address",
            "VK_KHR_descriptor_update_template",
            "VK_KHR_deferred_host_operations",
            "VK_EXT_mesh_shader",
            "VK_EXT_extended_dynamic_state3",
            "VK_KHR_sampler_ycbcr_conversion",
        ] {
            assert!(names.iter().any(|n| n == required), "missing ext {required}");
        }

        // Core features (exact Vulkan spec indices).
        let mut feats = VkPhysicalDeviceFeatures::default();
        vk_get_physical_device_features(phys, &mut feats);
        assert_eq!(feats.fields[4], VK_TRUE); // geometryShader
        assert_eq!(feats.fields[5], VK_TRUE); // tessellationShader
        assert_eq!(feats.fields[14], VK_TRUE); // depthBounds
        assert_eq!(feats.fields[23], VK_TRUE); // occlusionQueryPrecise
        assert_eq!(feats.fields[24], VK_FALSE); // pipelineStatisticsQuery
        assert_eq!(feats.fields[33], VK_TRUE); // shaderUniformBufferArrayDynamicIndexing
        assert_eq!(feats.fields[44], VK_TRUE); // sparseBinding
        assert_eq!(feats.fields[45], VK_TRUE); // sparseResidencyBuffer
        assert_eq!(feats.fields[46], VK_TRUE); // sparseResidencyImage2D

        // Vulkan 1.2 + EDS3 features via pNext.
        #[repr(C)]
        struct FeatBlock<const N: usize> {
            s_type: u32,
            p_next: *mut c_void,
            fields: [u32; N],
        }
        let mut eds3 = FeatBlock {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_FEATURES_EXT,
            p_next: null_mut(),
            fields: [VK_TRUE; 31],
        };
        let mut v12 = FeatBlock {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
            p_next: (&mut eds3 as *mut FeatBlock<31>).cast(),
            fields: [0; 47],
        };
        let mut f2 = VkPhysicalDeviceFeatures2 {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
            p_next: (&mut v12 as *mut FeatBlock<47>).cast(),
            features: VkPhysicalDeviceFeatures::default(),
        };
        vk_get_physical_device_features2(phys, &mut f2);
        assert_eq!(v12.fields[9], VK_TRUE);  // descriptorIndexing
        assert_eq!(v12.fields[27], VK_TRUE); // descriptorBindingPartiallyBound
        assert_eq!(v12.fields[29], VK_TRUE); // runtimeDescriptorArray
        assert_eq!(v12.fields[31], VK_TRUE); // scalarBlockLayout
        assert_eq!(v12.fields[33], VK_TRUE); // uniformBufferStandardLayout
        assert_eq!(v12.fields[36], VK_TRUE); // hostQueryReset
        assert_eq!(v12.fields[37], VK_TRUE); // timelineSemaphore
        assert_eq!(v12.fields[38], VK_TRUE); // bufferDeviceAddress
        assert_eq!(eds3.fields[1], VK_TRUE); // depthClampEnable
        assert_eq!(eds3.fields[2], VK_TRUE); // polygonMode
        assert_eq!(eds3.fields[14], VK_TRUE); // depthClipEnable
        assert_eq!(eds3.fields[0], VK_FALSE); // tessellationDomainOrigin
        assert_eq!(eds3.fields[30], VK_FALSE); // shadingRateImageEnable

        // Queue family & timestamp properties.
        let mut props = std::mem::zeroed::<VkPhysicalDeviceProperties>();
        vk_get_physical_device_properties(phys, &mut props);
        assert_eq!(props.limits.timestamp_compute_and_graphics, VK_TRUE);
        assert!(props.limits.timestamp_period > 0.0);
        let mut qn = 1u32;
        let mut qp = std::mem::zeroed::<VkQueueFamilyProperties>();
        vk_get_physical_device_queue_family_properties(phys, &mut qn, &mut qp);
        assert_ne!(qp.queue_flags & VK_QUEUE_SPARSE_BINDING_BIT, 0);
        assert_eq!(qp.timestamp_valid_bits, 64);

        // YCbCr conversion supports NV12 and rejects unknown/null inputs; pipeline statistics stay rejected.
        let mut ycbcr = 123u64;
        assert_ne!(
            vk_create_sampler_ycbcr_conversion(dev, null(), null(), &mut ycbcr),
            VK_SUCCESS
        );
        let yci = VkSamplerYcbcrConversionCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_CREATE_INFO,
            p_next: null(),
            format: VK_FORMAT_G8_B8R8_2PLANE_420_UNORM,
            ycbcr_model: 2, // BT.709
            ycbcr_range: 1, // ITU_NARROW
            components: VkComponentMapping {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
            x_chroma_offset: 1, // MIDPOINT
            y_chroma_offset: 1,
            chroma_filter: 1, // LINEAR
            force_explicit_reconstruction: VK_FALSE,
        };
        assert_eq!(
            vk_create_sampler_ycbcr_conversion(dev, &yci as *const _ as *const c_void, null(), &mut ycbcr),
            VK_SUCCESS
        );
        assert_ne!(ycbcr, 0);
        vk_destroy_sampler_ycbcr_conversion(dev, ycbcr, null());
        let bad_yci = VkSamplerYcbcrConversionCreateInfo {
            format: 37, // RGBA8_UNORM (not YCbCr)
            ..yci
        };
        let mut bad_y = 0u64;
        assert_ne!(
            vk_create_sampler_ycbcr_conversion(dev, &bad_yci as *const _ as *const c_void, null(), &mut bad_y),
            VK_SUCCESS
        );

        let mut pstats = 0u64;
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS,
                    query_count: 1,
                    pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_SUPPORTED_MASK,
                },
                null(),
                &mut pstats,
            ),
            VK_SUCCESS
        );
        vk_destroy_query_pool(dev, pstats, null());
        for bad_bit in [
            VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT,
            VK_QUERY_PIPELINE_STATISTIC_FRAGMENT_SHADER_INVOCATIONS_BIT,
        ] {
            assert_eq!(
                vk_create_query_pool(
                    dev,
                    &VkQueryPoolCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                        p_next: null(),
                        flags: 0,
                        query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS,
                        query_count: 1,
                        pipeline_statistics: bad_bit,
                    },
                    null(),
                    &mut pstats,
                ),
                VK_ERROR_FEATURE_NOT_PRESENT
            );
        }

        // Extension-gated procs return null when extension is not enabled.
        assert!(vk_get_device_proc_addr(dev, c"vkCmdDrawMeshTasksEXT".as_ptr()).is_null());
        assert!(vk_get_device_proc_addr(dev, c"vkCreateAccelerationStructureKHR".as_ptr()).is_null());
        assert!(!vk_get_device_proc_addr(dev, c"vkCreateQueryPool".as_ptr()).is_null());
        assert!(!vk_get_device_proc_addr(dev, c"vkQueueBindSparse".as_ptr()).is_null());
        assert!(!vk_get_device_proc_addr(dev, c"vkCmdResolveImage2".as_ptr()).is_null());
        assert!(!vk_get_device_proc_addr(dev, c"vkCreateDescriptorUpdateTemplate".as_ptr()).is_null());

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_blit_scale_flip_and_format_conversion() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("blit");
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        // 2x2 RGBA8_UNORM -> 4x4 BGRA8_UNORM (2x scale + Y flip + RGBA->BGRA swizzle).
        let (src_img, _, _) = alloc_image_2d(
            dev,
            2,
            2,
            37,
            1,
            VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
            0,
        );
        let (dst_img, _, _) = alloc_image_2d(
            dev,
            4,
            4,
            44,
            1,
            VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
            0,
        );
        let (up_buf, up_mem) = alloc_host_buffer(dev, 64, 0x01);
        let (rb_buf, rb_mem) = alloc_host_buffer(dev, 4 * 4 * 4, 0x02);

        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, up_mem, 0, 16, 0, &mut p), VK_SUCCESS);
        // Row 0: Red (255,0,0,255), Green (0,255,0,255)
        // Row 1: Blue (0,0,255,255), White (255,255,255,255)
        let texels: [[u8; 4]; 4] = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 255, 255],
        ];
        std::ptr::copy_nonoverlapping(texels.as_ptr() as *const u8, p as *mut u8, 16);
        vk_unmap_memory(dev, up_mem);

        let (_pool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let copy_up = VkBufferImageCopy {
            buffer_offset: 0,
            buffer_row_length: 0,
            buffer_image_height: 0,
            image_subresource: VkImageSubresourceLayers {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            image_offset: VkOffset3D::default(),
            image_extent: VkExtent3D {
                width: 2,
                height: 2,
                depth: 1,
            },
        };
        vk_cmd_copy_buffer_to_image(cmd, up_buf, src_img, 7, 1, &copy_up);
        let blit = VkImageBlit {
            src_subresource: copy_up.image_subresource,
            src_offsets: [
                VkOffset3D { x: 0, y: 0, z: 0 },
                VkOffset3D { x: 2, y: 2, z: 1 },
            ],
            dst_subresource: copy_up.image_subresource,
            // Flip Y: dst y goes 4 -> 0.
            dst_offsets: [
                VkOffset3D { x: 0, y: 4, z: 0 },
                VkOffset3D { x: 4, y: 0, z: 1 },
            ],
        };
        vk_cmd_blit_image(cmd, src_img, 6, dst_img, 7, 1, &blit, 0 /* NEAREST */);
        let copy_dn = VkBufferImageCopy {
            image_extent: VkExtent3D {
                width: 4,
                height: 4,
                depth: 1,
            },
            ..copy_up
        };
        vk_cmd_copy_image_to_buffer(cmd, dst_img, 6, rb_buf, 1, &copy_dn);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        assert_eq!(vk_map_memory(dev, rb_mem, 0, 64, 0, &mut p), VK_SUCCESS);
        let out = std::slice::from_raw_parts(p as *const [u8; 4], 16);
        // After Y flip + RGBA->BGRA:
        // top-left (0,0) = Blue in BGRA = (255, 0, 0, 255)
        // top-right (3,0) = White in BGRA = (255, 255, 255, 255)
        // bottom-left (0,3) = Red in BGRA = (0, 0, 255, 255)
        // bottom-right (3,3) = Green in BGRA = (0, 255, 0, 255)
        assert_eq!(out[0], [255, 0, 0, 255], "TL");
        assert_eq!(out[3], [255, 255, 255, 255], "TR");
        assert_eq!(out[12], [0, 0, 255, 255], "BL");
        assert_eq!(out[15], [0, 255, 0, 255], "BR");
        vk_unmap_memory(dev, rb_mem);

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_resolve_msaa_4x_and_subrect() {
    if !is_available() {
        return;
    }
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let (msaa_img, _, msaa_view) = alloc_image_2d(
            dev,
            8,
            8,
            37,
            4,
            VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
            0,
        );
        let (res_img, _, _) = alloc_image_2d(
            dev,
            8,
            8,
            37,
            1,
            VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
            0,
        );
        let (sub_img, _, _) = alloc_image_2d(
            dev,
            16,
            16,
            37,
            1,
            VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
            0,
        );
        let (rb_whole, rb_whole_mem) = alloc_host_buffer(dev, 8 * 8 * 4, 0x02);
        let (rb_sub, rb_sub_mem) = alloc_host_buffer(dev, 16 * 16 * 4, 0x02);

        let (_pool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let att = VkRenderingAttachmentInfo {
            s_type: 0,
            p_next: null(),
            image_view: msaa_view,
            image_layout: 2,
            resolve_mode: 0,
            resolve_image_view: 0,
            resolve_image_layout: 0,
            load_op: 1,
            store_op: 0,
            clear_value: VkClearValue {
                color: VkClearColorValue {
                    float32: [0.0, 1.0, 0.0, 1.0],
                },
            },
        };
        let ri = VkRenderingInfo {
            s_type: 0,
            p_next: null(),
            flags: 0,
            render_area: VkRect2D {
                offset: VkOffset2D { x: 0, y: 0 },
                extent: VkExtent2D {
                    width: 8,
                    height: 8,
                },
            },
            layer_count: 1,
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachments: &att,
            p_depth_attachment: null(),
            p_stencil_attachment: null(),
        };
        vk_cmd_begin_rendering(cmd, &ri);
        vk_cmd_end_rendering(cmd);

        let subres = VkImageSubresourceLayers {
            aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        };
        let r_whole = VkImageResolve {
            src_subresource: subres,
            src_offset: VkOffset3D::default(),
            dst_subresource: subres,
            dst_offset: VkOffset3D::default(),
            extent: VkExtent3D {
                width: 8,
                height: 8,
                depth: 1,
            },
        };
        vk_cmd_resolve_image(cmd, msaa_img, 6, res_img, 7, 1, &r_whole);

        // Sub-rect resolve2 into (4, 4) of 16x16 target.
        let r_sub = VkImageResolve2 {
            s_type: VK_STRUCTURE_TYPE_IMAGE_RESOLVE_2,
            p_next: null(),
            src_subresource: subres,
            src_offset: VkOffset3D { x: 2, y: 2, z: 0 },
            dst_subresource: subres,
            dst_offset: VkOffset3D { x: 4, y: 4, z: 0 },
            extent: VkExtent3D {
                width: 4,
                height: 4,
                depth: 1,
            },
        };
        let rinfo2 = VkResolveImageInfo2 {
            s_type: VK_STRUCTURE_TYPE_RESOLVE_IMAGE_INFO_2,
            p_next: null(),
            src_image: msaa_img,
            src_image_layout: 6,
            dst_image: sub_img,
            dst_image_layout: 7,
            region_count: 1,
            p_regions: &r_sub,
        };
        vk_cmd_resolve_image2(cmd, &rinfo2);

        vk_cmd_copy_image_to_buffer(
            cmd,
            res_img,
            6,
            rb_whole,
            1,
            &VkBufferImageCopy {
                buffer_offset: 0,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: subres,
                image_offset: VkOffset3D::default(),
                image_extent: VkExtent3D {
                    width: 8,
                    height: 8,
                    depth: 1,
                },
            },
        );
        vk_cmd_copy_image_to_buffer(
            cmd,
            sub_img,
            6,
            rb_sub,
            1,
            &VkBufferImageCopy {
                buffer_offset: 0,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: subres,
                image_offset: VkOffset3D::default(),
                image_extent: VkExtent3D {
                    width: 16,
                    height: 16,
                    depth: 1,
                },
            },
        );
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, rb_whole_mem, 0, 256, 0, &mut p), VK_SUCCESS);
        let px = std::slice::from_raw_parts(p as *const [u8; 4], 64);
        assert!(px.iter().all(|&c| c == [0, 255, 0, 255]));
        vk_unmap_memory(dev, rb_whole_mem);

        assert_eq!(vk_map_memory(dev, rb_sub_mem, 0, 1024, 0, &mut p), VK_SUCCESS);
        let px = std::slice::from_raw_parts(p as *const [u8; 4], 256);
        assert_eq!(px[4 * 16 + 4], [0, 255, 0, 255]);
        assert_eq!(px[7 * 16 + 7], [0, 255, 0, 255]);
        vk_unmap_memory(dev, rb_sub_mem);

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_query_pools_occlusion_and_timestamp() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("queries");
    let vs_wgsl = r#"
@vertex
fn main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4<f32>(pos[vi], 0.0, 1.0);
}
"#;
    let fs_wgsl = r#"
@fragment
fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }
"#;
    let vs_spv = wgsl_to_spirv(vs_wgsl, naga::ShaderStage::Vertex, "main");
    let fs_spv = wgsl_to_spirv(fs_wgsl, naga::ShaderStage::Fragment, "main");
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let vs_sm = make_sm(dev, &vs_spv);
        let fs_sm = make_sm(dev, &fs_spv);
        let mut pl = 0u64;
        assert_eq!(
            vk_create_pipeline_layout(
                dev,
                &VkPipelineLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    set_layout_count: 0,
                    p_set_layouts: null(),
                    push_constant_range_count: 0,
                    p_push_constant_ranges: null(),
                },
                null(),
                &mut pl,
            ),
            VK_SUCCESS
        );
        let color_fmt = 37u32;
        let dyn_ren = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &color_fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let stages = [
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_VERTEX_BIT,
                module: vs_sm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                module: fs_sm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
        ];
        let cba = VkPipelineColorBlendAttachmentState {
            blend_enable: 0,
            src_color_blend_factor: 1,
            dst_color_blend_factor: 0,
            color_blend_op: 0,
            src_alpha_blend_factor: 1,
            dst_alpha_blend_factor: 0,
            alpha_blend_op: 0,
            color_write_mask: 0xF,
        };
        let blend = VkPipelineColorBlendStateCreateInfo {
            s_type: 26,
            p_next: null(),
            flags: 0,
            logic_op_enable: 0,
            logic_op: 0,
            attachment_count: 1,
            p_attachments: &cba,
            blend_constants: [0.0; 4],
        };
        let dyn_states = [
            VK_DYNAMIC_STATE_POLYGON_MODE_EXT,
            VK_DYNAMIC_STATE_DEPTH_CLAMP_ENABLE_EXT,
            VK_DYNAMIC_STATE_DEPTH_CLIP_ENABLE_EXT,
            VK_DYNAMIC_STATE_DEPTH_BOUNDS,
            VK_DYNAMIC_STATE_DEPTH_BOUNDS_TEST_ENABLE,
            VK_DYNAMIC_STATE_STENCIL_OP,
        ];
        let dsci = VkPipelineDynamicStateCreateInfo {
            s_type: 27,
            p_next: null(),
            flags: 0,
            dynamic_state_count: dyn_states.len() as u32,
            p_dynamic_states: dyn_states.as_ptr(),
        };
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: (&dyn_ren as *const VkPipelineRenderingCreateInfo).cast(),
                    flags: 0,
                    stage_count: 2,
                    p_stages: stages.as_ptr(),
                    p_vertex_input_state: null(),
                    p_input_assembly_state: null(),
                    p_tessellation_state: null(),
                    p_viewport_state: null(),
                    p_rasterization_state: null(),
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: &blend,
                    p_dynamic_state: &dsci,
                    layout: pl,
                    render_pass: 0,
                    subpass: 0,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut pipe,
            ),
            VK_SUCCESS
        );

        let (_, _, view) = alloc_image_2d(dev, 16, 16, 37, 1, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, 0);
        let mut occ_pool = 0u64;
        let mut ts_pool = 0u64;
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_OCCLUSION,
                    query_count: 4,
                    pipeline_statistics: 0,
                },
                null(),
                &mut occ_pool,
            ),
            VK_SUCCESS
        );
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_TIMESTAMP,
                    query_count: 4,
                    pipeline_statistics: 0,
                },
                null(),
                &mut ts_pool,
            ),
            VK_SUCCESS
        );
        let (copy_buf, copy_mem) = alloc_host_buffer(dev, 128, 0x02);
        let (_cpool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_reset_query_pool(cmd, occ_pool, 0, 4);
        vk_cmd_reset_query_pool(cmd, ts_pool, 0, 4);
        vk_cmd_write_timestamp(cmd, 1 /* TOP_OF_PIPE */, ts_pool, 0);

        let att = VkRenderingAttachmentInfo {
            s_type: 0,
            p_next: null(),
            image_view: view,
            image_layout: 2,
            resolve_mode: 0,
            resolve_image_view: 0,
            resolve_image_layout: 0,
            load_op: 1,
            store_op: 0,
            clear_value: VkClearValue {
                color: VkClearColorValue { float32: [0.0; 4] },
            },
        };
        vk_cmd_begin_rendering(
            cmd,
            &VkRenderingInfo {
                s_type: 0,
                p_next: null(),
                flags: 0,
                render_area: VkRect2D {
                    offset: VkOffset2D { x: 0, y: 0 },
                    extent: VkExtent2D {
                        width: 16,
                        height: 16,
                    },
                },
                layer_count: 1,
                view_mask: 0,
                color_attachment_count: 1,
                p_color_attachments: &att,
                p_depth_attachment: null(),
                p_stencil_attachment: null(),
            },
        );
        // Exercise EDS3 & EDS1 setters.
        vk_cmd_set_polygon_mode_ext(cmd, 0); // Fill
        vk_cmd_set_depth_clamp_enable_ext(cmd, VK_FALSE);
        vk_cmd_set_depth_clip_enable_ext(cmd, VK_TRUE);
        vk_cmd_set_depth_bounds(cmd, 0.0, 1.0);
        vk_cmd_set_depth_bounds_test_enable(cmd, VK_FALSE);
        vk_cmd_set_stencil_op(cmd, 3, 0, 0, 0, 7);

        vk_cmd_begin_query(cmd, occ_pool, 0, VK_QUERY_CONTROL_PRECISE_BIT);
        vk_cmd_end_query(cmd, occ_pool, 0);

        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
        vk_cmd_begin_query(cmd, occ_pool, 1, VK_QUERY_CONTROL_PRECISE_BIT);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, occ_pool, 1);
        vk_cmd_write_timestamp2(cmd, 0x2000 /* BOTTOM_OF_PIPE */, ts_pool, 1);
        vk_cmd_end_rendering(cmd);
        vk_cmd_write_timestamp(cmd, 0x2000, ts_pool, 2);

        vk_cmd_copy_query_pool_results(
            cmd,
            occ_pool,
            0,
            2,
            copy_buf,
            0,
            16,
            VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
        );
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        let mut occ = [[0u64; 2]; 2];
        assert_eq!(
            vk_get_query_pool_results(
                dev,
                occ_pool,
                0,
                2,
                32,
                occ.as_mut_ptr().cast(),
                16,
                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
            ),
            VK_SUCCESS
        );
        assert_eq!(occ[0], [0, 1], "empty occlusion query");
        assert_eq!(occ[1][0], 256, "16x16 fullscreen triangle sample count");
        assert_eq!(occ[1][1], 1, "availability");

        let mut ts = [[0u64; 2]; 3];
        assert_eq!(
            vk_get_query_pool_results(
                dev,
                ts_pool,
                0,
                3,
                48,
                ts.as_mut_ptr().cast(),
                16,
                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
            ),
            VK_SUCCESS
        );
        assert!(ts[0][0] > 0 && ts[0][1] == 1);
        assert!(ts[2][0] >= ts[0][0] && ts[2][1] == 1);

        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, copy_mem, 0, 32, 0, &mut p), VK_SUCCESS);
        let copied = std::slice::from_raw_parts(p as *const [u64; 2], 2);
        assert_eq!(copied, &occ);
        vk_unmap_memory(dev, copy_mem);

        // Host reset flips availability back to VK_NOT_READY.
        vk_reset_query_pool(dev, occ_pool, 1, 1);
        let mut one = [0u64; 2];
        assert_eq!(
            vk_get_query_pool_results(
                dev,
                occ_pool,
                1,
                1,
                16,
                one.as_mut_ptr().cast(),
                16,
                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
            ),
            VK_NOT_READY
        );
        assert_eq!(one[1], 0);

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_descriptor_update_template() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("tmpl");
    let wgsl = r#"
@group(0) @binding(0) var<storage, read> src: array<u32>;
@group(0) @binding(1) var<storage, read_write> dst: array<u32>;
@compute @workgroup_size(4, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    dst[gid.x] = src[gid.x] + 7u;
}
"#;
    let spv = wgsl_to_spirv(wgsl, naga::ShaderStage::Compute, "main");
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let (src_buf, src_mem) = alloc_host_buffer(dev, 64, 0x20);
        let (dst_buf, dst_mem) = alloc_host_buffer(dev, 64, 0x20);
        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, src_mem, 0, 16, 0, &mut p), VK_SUCCESS);
        std::slice::from_raw_parts_mut(p as *mut u32, 4).copy_from_slice(&[10, 20, 30, 40]);
        vk_unmap_memory(dev, src_mem);

        let bindings = [
            VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
        ];
        let mut dsl = 0u64;
        assert_eq!(
            vk_create_descriptor_set_layout(
                dev,
                &VkDescriptorSetLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    binding_count: 2,
                    p_bindings: bindings.as_ptr(),
                },
                null(),
                &mut dsl,
            ),
            VK_SUCCESS
        );
        let mut pl = 0u64;
        assert_eq!(
            vk_create_pipeline_layout(
                dev,
                &VkPipelineLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    set_layout_count: 1,
                    p_set_layouts: &dsl,
                    push_constant_range_count: 0,
                    p_push_constant_ranges: null(),
                },
                null(),
                &mut pl,
            ),
            VK_SUCCESS
        );
        let mut dpool = 0u64;
        assert_eq!(
            vk_create_descriptor_pool(
                dev,
                &VkDescriptorPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    max_sets: 1,
                    pool_size_count: 0,
                    p_pool_sizes: null(),
                },
                null(),
                &mut dpool,
            ),
            VK_SUCCESS
        );
        let mut set = 0u64;
        assert_eq!(
            vk_allocate_descriptor_sets(
                dev,
                &VkDescriptorSetAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
                    p_next: null(),
                    descriptor_pool: dpool,
                    descriptor_set_count: 1,
                    p_set_layouts: &dsl,
                },
                &mut set,
            ),
            VK_SUCCESS
        );

        #[repr(C)]
        struct TmplPayload {
            a: VkDescriptorBufferInfo,
            b: VkDescriptorBufferInfo,
        }
        let entries = [
            VkDescriptorUpdateTemplateEntry {
                dst_binding: 0,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                offset: 0,
                stride: 0,
            },
            VkDescriptorUpdateTemplateEntry {
                dst_binding: 1,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                offset: std::mem::size_of::<VkDescriptorBufferInfo>(),
                stride: 0,
            },
        ];
        let mut tmpl = 0u64;
        assert_eq!(
            vk_create_descriptor_update_template(
                dev,
                &VkDescriptorUpdateTemplateCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_UPDATE_TEMPLATE_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    descriptor_update_entry_count: 2,
                    p_descriptor_update_entries: entries.as_ptr(),
                    template_type: 0,
                    descriptor_set_layout: dsl,
                    pipeline_bind_point: VK_PIPELINE_BIND_POINT_COMPUTE,
                    pipeline_layout: pl,
                    set: 0,
                },
                null(),
                &mut tmpl,
            ),
            VK_SUCCESS
        );
        let payload = TmplPayload {
            a: VkDescriptorBufferInfo {
                buffer: src_buf,
                offset: 0,
                range: 16,
            },
            b: VkDescriptorBufferInfo {
                buffer: dst_buf,
                offset: 0,
                range: 16,
            },
        };
        vk_update_descriptor_set_with_template(dev, set, tmpl, (&payload as *const TmplPayload).cast());

        let sm = make_sm(dev, &spv);
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_compute_pipelines(
                dev,
                0,
                1,
                &VkComputePipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    stage: VkPipelineShaderStageCreateInfo {
                        s_type: 18,
                        p_next: null(),
                        flags: 0,
                        stage: VK_SHADER_STAGE_COMPUTE_BIT,
                        module: sm,
                        p_name: c"main".as_ptr(),
                        p_specialization_info: null(),
                    },
                    layout: pl,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut pipe,
            ),
            VK_SUCCESS
        );
        let (_cpool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, null());
        vk_cmd_dispatch(cmd, 1, 1, 1);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        assert_eq!(vk_map_memory(dev, dst_mem, 0, 16, 0, &mut p), VK_SUCCESS);
        assert_eq!(std::slice::from_raw_parts(p as *const u32, 4), &[17, 27, 37, 47]);
        vk_unmap_memory(dev, dst_mem);
        vk_destroy_descriptor_update_template(dev, tmpl, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_buffer_device_address_shader() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("bda");
    let spv = bda_add42_spirv();
    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_KHR_buffer_device_address".as_ptr()]);
        let (src_buf, src_mem) = alloc_host_buffer(dev, 64, 0x20 | 0x0002_0000);
        let (dst_buf, dst_mem) = alloc_host_buffer(dev, 64, 0x20 | 0x0002_0000);
        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, src_mem, 0, 4, 0, &mut p), VK_SUCCESS);
        *(p as *mut u32) = 100;
        vk_unmap_memory(dev, src_mem);

        let src_addr = vk_get_buffer_device_address(
            dev,
            &VkBufferDeviceAddressInfo {
                s_type: 1_000_257_001,
                p_next: null(),
                buffer: src_buf,
            },
        );
        let dst_addr = vk_get_buffer_device_address(
            dev,
            &VkBufferDeviceAddressInfo {
                s_type: 1_000_257_001,
                p_next: null(),
                buffer: dst_buf,
            },
        );
        assert!(src_addr != 0 && dst_addr != 0);

        let pcr = VkPushConstantRange {
            stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
            offset: 0,
            size: 16,
        };
        let mut pl = 0u64;
        assert_eq!(
            vk_create_pipeline_layout(
                dev,
                &VkPipelineLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    set_layout_count: 0,
                    p_set_layouts: null(),
                    push_constant_range_count: 1,
                    p_push_constant_ranges: &pcr,
                },
                null(),
                &mut pl,
            ),
            VK_SUCCESS
        );
        let sm = make_sm(dev, &spv);
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_compute_pipelines(
                dev,
                0,
                1,
                &VkComputePipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    stage: VkPipelineShaderStageCreateInfo {
                        s_type: 18,
                        p_next: null(),
                        flags: 0,
                        stage: VK_SHADER_STAGE_COMPUTE_BIT,
                        module: sm,
                        p_name: c"main".as_ptr(),
                        p_specialization_info: null(),
                    },
                    layout: pl,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut pipe,
            ),
            VK_SUCCESS
        );
        let (_cpool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
        let addrs = [src_addr, dst_addr];
        vk_cmd_push_constants(cmd, pl, VK_SHADER_STAGE_COMPUTE_BIT, 0, 16, addrs.as_ptr().cast());
        vk_cmd_dispatch(cmd, 1, 1, 1);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        assert_eq!(vk_map_memory(dev, dst_mem, 0, 4, 0, &mut p), VK_SUCCESS);
        assert_eq!(*(p as *const u32), 142);
        vk_unmap_memory(dev, dst_mem);
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_descriptor_array_indexing() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("descarr");
    let wgsl = r#"
enable wgpu_binding_array;
@group(0) @binding(0) var texs: binding_array<texture_2d<f32>, 2>;
@group(0) @binding(1) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(2, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    out[gid.x] = textureLoad(texs[1u - gid.x], vec2<u32>(0u, 0u), 0);
}
"#;
    let spv = wgsl_to_spirv(wgsl, naga::ShaderStage::Compute, "main");
    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_EXT_descriptor_indexing".as_ptr()]);
        let (t0, _, v0) = alloc_image_2d(
            dev,
            1,
            1,
            37,
            1,
            VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
            0,
        );
        let (t1, _, v1) = alloc_image_2d(
            dev,
            1,
            1,
            37,
            1,
            VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
            0,
        );
        let (out_buf, out_mem) = alloc_host_buffer(dev, 64, 0x20);
        let (up_buf, up_mem) = alloc_host_buffer(dev, 64, 0x01);
        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, up_mem, 0, 8, 0, &mut p), VK_SUCCESS);
        std::ptr::copy_nonoverlapping([255u8, 0, 0, 255, 0, 0, 255, 255].as_ptr(), p as *mut u8, 8);
        vk_unmap_memory(dev, up_mem);

        let bindings = [
            VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                descriptor_count: 2,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
        ];
        let mut dsl = 0u64;
        assert_eq!(
            vk_create_descriptor_set_layout(
                dev,
                &VkDescriptorSetLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    binding_count: 2,
                    p_bindings: bindings.as_ptr(),
                },
                null(),
                &mut dsl,
            ),
            VK_SUCCESS
        );
        let mut pl = 0u64;
        assert_eq!(
            vk_create_pipeline_layout(
                dev,
                &VkPipelineLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    set_layout_count: 1,
                    p_set_layouts: &dsl,
                    push_constant_range_count: 0,
                    p_push_constant_ranges: null(),
                },
                null(),
                &mut pl,
            ),
            VK_SUCCESS
        );
        let mut dpool = 0u64;
        assert_eq!(
            vk_create_descriptor_pool(
                dev,
                &VkDescriptorPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    max_sets: 1,
                    pool_size_count: 0,
                    p_pool_sizes: null(),
                },
                null(),
                &mut dpool,
            ),
            VK_SUCCESS
        );
        let mut set = 0u64;
        assert_eq!(
            vk_allocate_descriptor_sets(
                dev,
                &VkDescriptorSetAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
                    p_next: null(),
                    descriptor_pool: dpool,
                    descriptor_set_count: 1,
                    p_set_layouts: &dsl,
                },
                &mut set,
            ),
            VK_SUCCESS
        );
        let imgs = [
            VkDescriptorImageInfo {
                sampler: 0,
                image_view: v0,
                image_layout: 5,
            },
            VkDescriptorImageInfo {
                sampler: 0,
                image_view: v1,
                image_layout: 5,
            },
        ];
        let bi = VkDescriptorBufferInfo {
            buffer: out_buf,
            offset: 0,
            range: 32,
        };
        let writes = [
            VkWriteDescriptorSet {
                s_type: 35,
                p_next: null(),
                dst_set: set,
                dst_binding: 0,
                dst_array_element: 0,
                descriptor_count: 2,
                descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                p_image_info: imgs.as_ptr(),
                p_buffer_info: null(),
                p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: 35,
                p_next: null(),
                dst_set: set,
                dst_binding: 1,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(),
                p_buffer_info: &bi,
                p_texel_buffer_view: null(),
            },
        ];
        vk_update_descriptor_sets(dev, 2, writes.as_ptr(), 0, null());

        let sm = make_sm(dev, &spv);
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_compute_pipelines(
                dev,
                0,
                1,
                &VkComputePipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    stage: VkPipelineShaderStageCreateInfo {
                        s_type: 18,
                        p_next: null(),
                        flags: 0,
                        stage: VK_SHADER_STAGE_COMPUTE_BIT,
                        module: sm,
                        p_name: c"main".as_ptr(),
                        p_specialization_info: null(),
                    },
                    layout: pl,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut pipe,
            ),
            VK_SUCCESS
        );
        let (_cpool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let subres = VkImageSubresourceLayers {
            aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        };
        vk_cmd_copy_buffer_to_image(
            cmd,
            up_buf,
            t0,
            7,
            1,
            &VkBufferImageCopy {
                buffer_offset: 0,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: subres,
                image_offset: VkOffset3D::default(),
                image_extent: VkExtent3D {
                    width: 1,
                    height: 1,
                    depth: 1,
                },
            },
        );
        vk_cmd_copy_buffer_to_image(
            cmd,
            up_buf,
            t1,
            7,
            1,
            &VkBufferImageCopy {
                buffer_offset: 4,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: subres,
                image_offset: VkOffset3D::default(),
                image_extent: VkExtent3D {
                    width: 1,
                    height: 1,
                    depth: 1,
                },
            },
        );
        vk_cmd_pipeline_barrier(cmd, 0, 0, 0, 0, null(), 0, null(), 0, null());
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, null());
        vk_cmd_dispatch(cmd, 1, 1, 1);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        assert_eq!(vk_map_memory(dev, out_mem, 0, 32, 0, &mut p), VK_SUCCESS);
        let out = std::slice::from_raw_parts(p as *const [f32; 4], 2);
        assert_eq!(out[0], [0.0, 0.0, 1.0, 1.0]); // texs[1] = blue
        assert_eq!(out[1], [1.0, 0.0, 0.0, 1.0]); // texs[0] = red
        vk_unmap_memory(dev, out_mem);
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_ray_query_inline_triangle() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("rq");
    let spv = ray_query_spirv();
    unsafe {
        let (inst, phys, dev, queue) = create_device_with_exts(&[
            c"VK_KHR_acceleration_structure".as_ptr(),
            c"VK_KHR_ray_query".as_ptr(),
            c"VK_KHR_deferred_host_operations".as_ptr(),
        ]);
        #[repr(C)]
        struct RqFeat {
            s_type: u32,
            p_next: *mut c_void,
            rq: u32,
        }
        let mut rqf = RqFeat {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_QUERY_FEATURES_KHR,
            p_next: null_mut(),
            rq: 0,
        };
        let mut f2 = VkPhysicalDeviceFeatures2 {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
            p_next: (&mut rqf as *mut RqFeat).cast(),
            features: VkPhysicalDeviceFeatures::default(),
        };
        vk_get_physical_device_features2(phys, &mut f2);
        if rqf.rq == 0 {
            vk_destroy_device(dev, null());
            vk_destroy_instance(inst, null());
            return;
        }

        // Triangle at z=2 covering (0,0,2).
        let (vb, vb_mem) = alloc_host_buffer(dev, 64, 0x0008_0000);
        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, vb_mem, 0, 36, 0, &mut p), VK_SUCCESS);
        let verts: [[f32; 3]; 3] = [[-1.0, -1.0, 2.0], [3.0, -1.0, 2.0], [-1.0, 3.0, 2.0]];
        std::ptr::copy_nonoverlapping(verts.as_ptr() as *const u8, p as *mut u8, 36);
        vk_unmap_memory(dev, vb_mem);
        let vb_addr = vk_get_buffer_device_address(
            dev,
            &VkBufferDeviceAddressInfo {
                s_type: 1_000_257_001,
                p_next: null(),
                buffer: vb,
            },
        );

        let tri_geom = VkAccelerationStructureGeometryKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
            p_next: null(),
            geometry_type: VK_GEOMETRY_TYPE_TRIANGLES_KHR,
            geometry: VkAccelerationStructureGeometryDataKHR {
                triangles: VkAccelerationStructureGeometryTrianglesDataKHR {
                    s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_TRIANGLES_DATA_KHR,
                    p_next: null(),
                    vertex_format: 106, // R32G32B32_SFLOAT
                    vertex_data: vb_addr,
                    vertex_stride: 12,
                    max_vertex: 2,
                    index_type: VK_INDEX_TYPE_NONE_KHR,
                    index_data: 0,
                    transform_data: 0,
                },
            },
            flags: VK_GEOMETRY_OPAQUE_BIT_KHR,
        };
        let mut blas_info = VkAccelerationStructureBuildGeometryInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
            p_next: null(),
            ty: VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR,
            flags: VK_BUILD_ACCELERATION_STRUCTURE_ALLOW_COMPACTION_BIT_KHR,
            mode: VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR,
            src_acceleration_structure: 0,
            dst_acceleration_structure: 0,
            geometry_count: 1,
            p_geometries: &tri_geom,
            pp_geometries: null(),
            scratch_data: 0,
        };
        let mut blas_sizes = VkAccelerationStructureBuildSizesInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR,
            p_next: null_mut(),
            acceleration_structure_size: 0,
            update_scratch_size: 0,
            build_scratch_size: 0,
        };
        let prim_cnt = 1u32;
        vk_get_acceleration_structure_build_sizes_khr(dev, 1, &blas_info, &prim_cnt, &mut blas_sizes);
        assert!(blas_sizes.acceleration_structure_size > 0);

        let (blas_buf, _) = alloc_host_buffer(dev, blas_sizes.acceleration_structure_size, 0x0010_0000);
        let (scratch_buf, _) = alloc_host_buffer(dev, blas_sizes.build_scratch_size.max(65536), 0x20);
        let scratch_addr = vk_get_buffer_device_address(
            dev,
            &VkBufferDeviceAddressInfo {
                s_type: 1_000_257_001,
                p_next: null(),
                buffer: scratch_buf,
            },
        );
        let mut blas = 0u64;
        assert_eq!(
            vk_create_acceleration_structure_khr(
                dev,
                &VkAccelerationStructureCreateInfoKHR {
                    s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
                    p_next: null(),
                    create_flags: 0,
                    buffer: blas_buf,
                    offset: 0,
                    size: blas_sizes.acceleration_structure_size,
                    ty: VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR,
                    device_address: 0,
                },
                null(),
                &mut blas,
            ),
            VK_SUCCESS
        );
        blas_info.dst_acceleration_structure = blas;
        blas_info.scratch_data = scratch_addr;
        let blas_addr = vk_get_acceleration_structure_device_address_khr(
            dev,
            &VkAccelerationStructureDeviceAddressInfoKHR {
                s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR,
                p_next: null(),
                acceleration_structure: blas,
            },
        );
        assert_ne!(blas_addr, 0);

        // Instance buffer with identity transform & mask 0xFF.
        let (inst_buf, inst_mem) = alloc_host_buffer(dev, 256, 0x0008_0000);
        assert_eq!(vk_map_memory(dev, inst_mem, 0, 64, 0, &mut p), VK_SUCCESS);
        wr(
            p as *mut VkAccelerationStructureInstanceKHR,
            VkAccelerationStructureInstanceKHR {
                transform: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ],
                instance_custom_index_and_mask: 0xFF00_0000,
                sbt_offset_and_flags: 0,
                acceleration_structure_reference: blas_addr,
            },
        );
        vk_unmap_memory(dev, inst_mem);
        let inst_addr = vk_get_buffer_device_address(
            dev,
            &VkBufferDeviceAddressInfo {
                s_type: 1_000_257_001,
                p_next: null(),
                buffer: inst_buf,
            },
        );
        let inst_geom = VkAccelerationStructureGeometryKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
            p_next: null(),
            geometry_type: VK_GEOMETRY_TYPE_INSTANCES_KHR,
            geometry: VkAccelerationStructureGeometryDataKHR {
                instances: VkAccelerationStructureGeometryInstancesDataKHR {
                    s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_INSTANCES_DATA_KHR,
                    p_next: null(),
                    array_of_pointers: VK_FALSE,
                    data: inst_addr,
                },
            },
            flags: 0,
        };
        let mut tlas_info = VkAccelerationStructureBuildGeometryInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
            p_next: null(),
            ty: VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR,
            flags: 0,
            mode: VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR,
            src_acceleration_structure: 0,
            dst_acceleration_structure: 0,
            geometry_count: 1,
            p_geometries: &inst_geom,
            pp_geometries: null(),
            scratch_data: 0,
        };
        let mut tlas_sizes = blas_sizes;
        vk_get_acceleration_structure_build_sizes_khr(dev, 1, &tlas_info, &prim_cnt, &mut tlas_sizes);
        let (tlas_buf, _) = alloc_host_buffer(dev, tlas_sizes.acceleration_structure_size, 0x0010_0000);
        let mut tlas = 0u64;
        assert_eq!(
            vk_create_acceleration_structure_khr(
                dev,
                &VkAccelerationStructureCreateInfoKHR {
                    s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
                    p_next: null(),
                    create_flags: 0,
                    buffer: tlas_buf,
                    offset: 0,
                    size: tlas_sizes.acceleration_structure_size,
                    ty: VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR,
                    device_address: 0,
                },
                null(),
                &mut tlas,
            ),
            VK_SUCCESS
        );
        tlas_info.dst_acceleration_structure = tlas;
        tlas_info.scratch_data = scratch_addr;

        // Compacted size query pool.
        let mut cq_pool = 0u64;
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_ACCELERATION_STRUCTURE_COMPACTED_SIZE_KHR,
                    query_count: 1,
                    pipeline_statistics: 0,
                },
                null(),
                &mut cq_pool,
            ),
            VK_SUCCESS
        );

        let (_cpool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let range = VkAccelerationStructureBuildRangeInfoKHR {
            primitive_count: 1,
            primitive_offset: 0,
            first_vertex: 0,
            transform_offset: 0,
        };
        let pr: *const VkAccelerationStructureBuildRangeInfoKHR = &range;
        vk_cmd_build_acceleration_structures_khr(cmd, 1, &blas_info, &pr);
        vk_cmd_write_acceleration_structures_properties_khr(
            cmd,
            1,
            &blas,
            VK_QUERY_TYPE_ACCELERATION_STRUCTURE_COMPACTED_SIZE_KHR,
            cq_pool,
            0,
        );
        vk_cmd_build_acceleration_structures_khr(cmd, 1, &tlas_info, &pr);

        // Descriptors: set 3 binding 2 = SSBO, set 4 binding 7 = TLAS.
        let (out_buf, out_mem) = alloc_host_buffer(dev, 64, 0x20);
        let mut empty_dsl = 0u64;
        assert_eq!(
            vk_create_descriptor_set_layout(
                dev,
                &VkDescriptorSetLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    binding_count: 0,
                    p_bindings: null(),
                },
                null(),
                &mut empty_dsl,
            ),
            VK_SUCCESS
        );
        let b3 = VkDescriptorSetLayoutBinding {
            binding: 2,
            descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            descriptor_count: 1,
            stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
            p_immutable_samplers: null(),
        };
        let mut dsl3 = 0u64;
        assert_eq!(
            vk_create_descriptor_set_layout(
                dev,
                &VkDescriptorSetLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    binding_count: 1,
                    p_bindings: &b3,
                },
                null(),
                &mut dsl3,
            ),
            VK_SUCCESS
        );
        let b4 = VkDescriptorSetLayoutBinding {
            binding: 7,
            descriptor_type: VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR,
            descriptor_count: 1,
            stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
            p_immutable_samplers: null(),
        };
        let mut dsl4 = 0u64;
        assert_eq!(
            vk_create_descriptor_set_layout(
                dev,
                &VkDescriptorSetLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    binding_count: 1,
                    p_bindings: &b4,
                },
                null(),
                &mut dsl4,
            ),
            VK_SUCCESS
        );
        let dsls = [empty_dsl, empty_dsl, empty_dsl, dsl3, dsl4];
        let mut pl = 0u64;
        assert_eq!(
            vk_create_pipeline_layout(
                dev,
                &VkPipelineLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    set_layout_count: 5,
                    p_set_layouts: dsls.as_ptr(),
                    push_constant_range_count: 0,
                    p_push_constant_ranges: null(),
                },
                null(),
                &mut pl,
            ),
            VK_SUCCESS
        );
        let mut dpool = 0u64;
        assert_eq!(
            vk_create_descriptor_pool(
                dev,
                &VkDescriptorPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    max_sets: 2,
                    pool_size_count: 0,
                    p_pool_sizes: null(),
                },
                null(),
                &mut dpool,
            ),
            VK_SUCCESS
        );
        let mut set3 = 0u64;
        let mut set4 = 0u64;
        assert_eq!(
            vk_allocate_descriptor_sets(
                dev,
                &VkDescriptorSetAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
                    p_next: null(),
                    descriptor_pool: dpool,
                    descriptor_set_count: 1,
                    p_set_layouts: &dsl3,
                },
                &mut set3,
            ),
            VK_SUCCESS
        );
        assert_eq!(
            vk_allocate_descriptor_sets(
                dev,
                &VkDescriptorSetAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
                    p_next: null(),
                    descriptor_pool: dpool,
                    descriptor_set_count: 1,
                    p_set_layouts: &dsl4,
                },
                &mut set4,
            ),
            VK_SUCCESS
        );
        let bi = VkDescriptorBufferInfo {
            buffer: out_buf,
            offset: 0,
            range: 16,
        };
        let was = VkWriteDescriptorSetAccelerationStructureKHR {
            s_type: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET_ACCELERATION_STRUCTURE_KHR,
            p_next: null(),
            acceleration_structure_count: 1,
            p_acceleration_structures: &tlas,
        };
        let writes = [
            VkWriteDescriptorSet {
                s_type: 35,
                p_next: null(),
                dst_set: set3,
                dst_binding: 2,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(),
                p_buffer_info: &bi,
                p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: 35,
                p_next: (&was as *const VkWriteDescriptorSetAccelerationStructureKHR).cast(),
                dst_set: set4,
                dst_binding: 7,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR,
                p_image_info: null(),
                p_buffer_info: null(),
                p_texel_buffer_view: null(),
            },
        ];
        vk_update_descriptor_sets(dev, 2, writes.as_ptr(), 0, null());

        let sm = make_sm(dev, &spv);
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_compute_pipelines(
                dev,
                0,
                1,
                &VkComputePipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    stage: VkPipelineShaderStageCreateInfo {
                        s_type: 18,
                        p_next: null(),
                        flags: 0,
                        stage: VK_SHADER_STAGE_COMPUTE_BIT,
                        module: sm,
                        p_name: c"main".as_ptr(),
                        p_specialization_info: null(),
                    },
                    layout: pl,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut pipe,
            ),
            VK_SUCCESS
        );
        let sets = [set3, set4];
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 3, 2, sets.as_ptr(), 0, null());
        vk_cmd_dispatch(cmd, 1, 1, 1);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        let mut compact_sz = 0u64;
        assert_eq!(
            vk_get_query_pool_results(
                dev,
                cq_pool,
                0,
                1,
                8,
                (&mut compact_sz as *mut u64).cast(),
                8,
                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT,
            ),
            VK_SUCCESS
        );
        assert!(compact_sz > 0, "compacted BLAS size");

        assert_eq!(vk_map_memory(dev, out_mem, 0, 16, 0, &mut p), VK_SUCCESS);
        let hit = *((p as *const u32).add(2));
        vk_unmap_memory(dev, out_mem);
        assert_eq!(hit, 1, "expected RayQueryCommittedIntersectionTriangleKHR (1)");

        // Rebuild TLAS with mask=0 -> miss (0).
        assert_eq!(vk_map_memory(dev, inst_mem, 0, 64, 0, &mut p), VK_SUCCESS);
        wr(
            p as *mut VkAccelerationStructureInstanceKHR,
            VkAccelerationStructureInstanceKHR {
                transform: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ],
                instance_custom_index_and_mask: 0,
                sbt_offset_and_flags: 0,
                acceleration_structure_reference: blas_addr,
            },
        );
        vk_unmap_memory(dev, inst_mem);
        let (_cpool2, cmd2) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd2, null()), VK_SUCCESS);
        vk_cmd_build_acceleration_structures_khr(cmd2, 1, &tlas_info, &pr);
        vk_cmd_bind_pipeline(cmd2, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
        vk_cmd_bind_descriptor_sets(cmd2, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 3, 2, sets.as_ptr(), 0, null());
        vk_cmd_dispatch(cmd2, 1, 1, 1);
        assert_eq!(vk_end_command_buffer(cmd2), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd2);

        assert_eq!(vk_map_memory(dev, out_mem, 0, 16, 0, &mut p), VK_SUCCESS);
        let miss = *((p as *const u32).add(2));
        vk_unmap_memory(dev, out_mem);
        assert_eq!(miss, 0, "expected miss (0) when mask=0");

        vk_destroy_acceleration_structure_khr(dev, tlas, null());
        vk_destroy_acceleration_structure_khr(dev, blas, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_sparse_buffer_and_image_binding() {
    if !is_available() {
        return;
    }
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let mut sbuf = 0u64;
        assert_eq!(
            vk_create_buffer(
                dev,
                &VkBufferCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
                    p_next: null(),
                    flags: VK_BUFFER_CREATE_SPARSE_BINDING_BIT
                        | VK_BUFFER_CREATE_SPARSE_RESIDENCY_BIT,
                    size: 128 * 1024,
                    usage: 0x03, // TRANSFER_SRC | TRANSFER_DST
                    sharing_mode: 0,
                    queue_family_index_count: 0,
                    p_queue_family_indices: null(),
                },
                null(),
                &mut sbuf,
            ),
            VK_SUCCESS
        );
        let mut req = VkMemoryRequirements {
            size: 0,
            alignment: 0,
            memory_type_bits: 0,
        };
        vk_get_buffer_memory_requirements(dev, sbuf, &mut req);
        assert_eq!(req.alignment, 64 * 1024);

        let (simg, _, _) = alloc_image_2d(
            dev,
            256,
            256,
            37,
            1,
            VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
            VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT,
        );
        let mut sr_cnt = 1u32;
        let mut sr = VkSparseImageMemoryRequirements::default();
        vk_get_image_sparse_memory_requirements(dev, simg, &mut sr_cnt, &mut sr);
        assert_eq!(sr_cnt, 1);
        assert!(sr.format_properties.image_granularity.width > 0);
        assert!(sr.format_properties.image_granularity.height > 0);

        // Allocate 256 KiB DEVICE_LOCAL memory for placement-sparse heap tiles.
        let mut mem = 0u64;
        assert_eq!(
            vk_allocate_memory(
                dev,
                &VkMemoryAllocateInfo {
                    s_type: 5,
                    p_next: null(),
                    allocation_size: 256 * 1024,
                    memory_type_index: req.memory_type_bits.trailing_zeros(),
                },
                null(),
                &mut mem,
            ),
            VK_SUCCESS
        );

        let b_bind = VkSparseMemoryBind {
            resource_offset: 0,
            size: 64 * 1024,
            memory: mem,
            memory_offset: 0,
            flags: 0,
        };
        let b_info = VkSparseBufferMemoryBindInfo {
            buffer: sbuf,
            bind_count: 1,
            p_binds: &b_bind,
        };
        let i_bind = VkSparseImageMemoryBind {
            subresource: VkImageSubresource {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                mip_level: 0,
                array_layer: 0,
            },
            offset: VkOffset3D::default(),
            extent: sr.format_properties.image_granularity,
            memory: mem,
            memory_offset: 64 * 1024,
            flags: 0,
        };
        let i_info = VkSparseImageMemoryBindInfo {
            image: simg,
            bind_count: 1,
            p_binds: &i_bind,
        };
        let mut fence = 0u64;
        assert_eq!(
            vk_create_fence(
                dev,
                &VkFenceCreateInfo {
                    s_type: 8,
                    p_next: null(),
                    flags: 0,
                },
                null(),
                &mut fence,
            ),
            VK_SUCCESS
        );
        let bsi = VkBindSparseInfo {
            s_type: VK_STRUCTURE_TYPE_BIND_SPARSE_INFO,
            p_next: null(),
            wait_semaphore_count: 0,
            p_wait_semaphores: null(),
            buffer_bind_count: 1,
            p_buffer_binds: &b_info,
            image_opaque_bind_count: 0,
            p_image_opaque_binds: null(),
            image_bind_count: 1,
            p_image_binds: &i_info,
            signal_semaphore_count: 0,
            p_signal_semaphores: null(),
        };
        assert_eq!(vk_queue_bind_sparse(queue, 1, &bsi, fence), VK_SUCCESS);
        assert_eq!(
            vk_wait_for_fences(dev, 1, &fence, VK_TRUE, 5_000_000_000),
            VK_SUCCESS
        );

        // Fill & read back the mapped tile of the sparse buffer.
        let (rb_buf, rb_mem) = alloc_host_buffer(dev, 256, 0x02);
        let (_cpool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_fill_buffer(cmd, sbuf, 0, 256, 0x5A5A_5A5A);
        vk_cmd_pipeline_barrier(cmd, 0, 0, 0, 0, null(), 0, null(), 0, null());
        let region = VkBufferCopy {
            src_offset: 0,
            dst_offset: 0,
            size: 256,
        };
        vk_cmd_copy_buffer(cmd, sbuf, rb_buf, 1, &region);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, rb_mem, 0, 16, 0, &mut p), VK_SUCCESS);
        assert_eq!(
            std::slice::from_raw_parts(p as *const u32, 4),
            &[0x5A5A_5A5A; 4]
        );
        vk_unmap_memory(dev, rb_mem);

        // Unmap buffer tile.
        let b_unmap = VkSparseMemoryBind {
            memory: 0,
            memory_offset: 0,
            ..b_bind
        };
        let b_info_u = VkSparseBufferMemoryBindInfo {
            buffer: sbuf,
            bind_count: 1,
            p_binds: &b_unmap,
        };
        let bsi_u = VkBindSparseInfo {
            buffer_bind_count: 1,
            p_buffer_binds: &b_info_u,
            image_bind_count: 0,
            p_image_binds: null(),
            ..bsi
        };
        vk_reset_fences(dev, 1, &fence);
        assert_eq!(vk_queue_bind_sparse(queue, 1, &bsi_u, fence), VK_SUCCESS);
        assert_eq!(
            vk_wait_for_fences(dev, 1, &fence, VK_TRUE, 5_000_000_000),
            VK_SUCCESS
        );

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

/// SPIR-V 1.5 mesh shader (1,1,1, OutputTrianglesEXT, OutputVertices 3, OutputPrimitivesEXT 1)
/// emitting a fullscreen triangle covering clip space.
pub(super) fn mesh_fullscreen_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0500, 0, 64, 0];
    spv_push(&mut w, 17, &[5283]); // Capability MeshShadingEXT (implies Shader)
    spv_push(&mut w, 10, &spv_str("SPV_EXT_mesh_shader"));
    spv_push(&mut w, 14, &[0, 1]); // MemoryModel Logical GLSL450
    let mut ep = vec![5365, 30]; // ExecutionModel::MeshEXT = 5365
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21]); // gl_MeshVerticesEXT, gl_PrimitiveTriangleIndicesEXT
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[30, 17, 1, 1, 1]); // LocalSize 1 1 1
    spv_push(&mut w, 16, &[30, 5298]); // OutputTrianglesEXT = 5298
    spv_push(&mut w, 16, &[30, 26, 3]); // OutputVertices = 26, 3
    spv_push(&mut w, 16, &[30, 5270, 1]); // OutputPrimitivesEXT = 5270, 1
    spv_push(&mut w, 72, &[10, 0, 11, 0]); // MemberDecorate %10 0 BuiltIn Position
    spv_push(&mut w, 71, &[10, 2]); // Decorate %10 Block
    spv_push(&mut w, 71, &[21, 11, 5296]); // BuiltIn PrimitiveTriangleIndicesEXT = 5296
    spv_push(&mut w, 19, &[1]); // void
    spv_push(&mut w, 33, &[2, 1]); // fn()
    spv_push(&mut w, 21, &[3, 32, 0]); // u32
    spv_push(&mut w, 22, &[4, 32]); // f32
    spv_push(&mut w, 23, &[5, 4, 4]); // vec4<f32>
    spv_push(&mut w, 23, &[6, 3, 3]); // uvec3
    spv_push(&mut w, 43, &[3, 7, 0]); // 0u
    spv_push(&mut w, 43, &[3, 8, 1]); // 1u
    spv_push(&mut w, 43, &[3, 9, 2]); // 2u
    spv_push(&mut w, 43, &[3, 15, 3]); // 3u
    spv_push(&mut w, 43, &[4, 16, (-1.0f32).to_bits()]);
    spv_push(&mut w, 43, &[4, 17, 3.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 18, 0.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 19, 1.0f32.to_bits()]);
    spv_push(&mut w, 44, &[5, 40, 16, 16, 18, 19]); // (-1, -1, 0, 1)
    spv_push(&mut w, 44, &[5, 41, 17, 16, 18, 19]); // ( 3, -1, 0, 1)
    spv_push(&mut w, 44, &[5, 42, 16, 17, 18, 19]); // (-1,  3, 0, 1)
    spv_push(&mut w, 44, &[6, 43, 7, 8, 9]); // (0, 1, 2)
    spv_push(&mut w, 30, &[10, 5]); // struct { vec4 pos }
    spv_push(&mut w, 28, &[11, 10, 15]); // array<struct, 3>
    spv_push(&mut w, 32, &[12, 3, 11]); // ptr Output array<struct, 3>
    spv_push(&mut w, 32, &[13, 3, 5]); // ptr Output vec4
    spv_push(&mut w, 28, &[22, 6, 8]); // array<uvec3, 1>
    spv_push(&mut w, 32, &[23, 3, 22]); // ptr Output array<uvec3, 1>
    spv_push(&mut w, 32, &[24, 3, 6]); // ptr Output uvec3
    spv_push(&mut w, 59, &[12, 20, 3]); // var Output verts[3]
    spv_push(&mut w, 59, &[23, 21, 3]); // var Output indices[1]
    spv_push(&mut w, 54, &[1, 30, 0, 2]);
    spv_push(&mut w, 248, &[31]);
    spv_push(&mut w, 5295, &[15, 8]); // OpSetMeshOutputsEXT = 5295, (3, 1)
    spv_push(&mut w, 65, &[13, 44, 20, 7, 7]);
    spv_push(&mut w, 62, &[44, 40]);
    spv_push(&mut w, 65, &[13, 45, 20, 8, 7]);
    spv_push(&mut w, 62, &[45, 41]);
    spv_push(&mut w, 65, &[13, 46, 20, 9, 7]);
    spv_push(&mut w, 62, &[46, 42]);
    spv_push(&mut w, 65, &[24, 47, 21, 7]);
    spv_push(&mut w, 62, &[47, 43]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    w
}

#[test]
fn gpu_mesh_shader_triangle() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("mesh");
    let ms_spv = mesh_fullscreen_spirv();
    let fs_wgsl = r#"
@fragment
fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }
"#;
    let fs_spv = wgsl_to_spirv(fs_wgsl, naga::ShaderStage::Fragment, "main");
    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_EXT_mesh_shader".as_ptr()]);
        assert!(!vk_get_device_proc_addr(dev, c"vkCmdDrawMeshTasksEXT".as_ptr()).is_null());
        let ms_sm = make_sm(dev, &ms_spv);
        let fs_sm = make_sm(dev, &fs_spv);
        let mut pl = 0u64;
        assert_eq!(
            vk_create_pipeline_layout(
                dev,
                &VkPipelineLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    set_layout_count: 0,
                    p_set_layouts: null(),
                    push_constant_range_count: 0,
                    p_push_constant_ranges: null(),
                },
                null(),
                &mut pl,
            ),
            VK_SUCCESS
        );
        let color_fmt = 37u32;
        let dyn_ren = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &color_fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let stages = [
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_MESH_BIT_EXT,
                module: ms_sm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                module: fs_sm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
        ];
        let cba = VkPipelineColorBlendAttachmentState {
            blend_enable: 0,
            src_color_blend_factor: 1,
            dst_color_blend_factor: 0,
            color_blend_op: 0,
            src_alpha_blend_factor: 1,
            dst_alpha_blend_factor: 0,
            alpha_blend_op: 0,
            color_write_mask: 0xF,
        };
        let blend = VkPipelineColorBlendStateCreateInfo {
            s_type: 26,
            p_next: null(),
            flags: 0,
            logic_op_enable: 0,
            logic_op: 0,
            attachment_count: 1,
            p_attachments: &cba,
            blend_constants: [0.0; 4],
        };
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: (&dyn_ren as *const VkPipelineRenderingCreateInfo).cast(),
                    flags: 0,
                    stage_count: 2,
                    p_stages: stages.as_ptr(),
                    p_vertex_input_state: null(),
                    p_input_assembly_state: null(),
                    p_tessellation_state: null(),
                    p_viewport_state: null(),
                    p_rasterization_state: null(),
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: &blend,
                    p_dynamic_state: null(),
                    layout: pl,
                    render_pass: 0,
                    subpass: 0,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut pipe,
            ),
            VK_SUCCESS
        );
        let (img, _, view) = alloc_image_2d(
            dev,
            8,
            8,
            37,
            1,
            VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
            0,
        );
        let (rb_buf, rb_mem) = alloc_host_buffer(dev, 8 * 8 * 4, 0x02);
        let (_cpool, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let att = VkRenderingAttachmentInfo {
            s_type: 0,
            p_next: null(),
            image_view: view,
            image_layout: 2,
            resolve_mode: 0,
            resolve_image_view: 0,
            resolve_image_layout: 0,
            load_op: 1,
            store_op: 0,
            clear_value: VkClearValue {
                color: VkClearColorValue {
                    float32: [0.0, 0.0, 1.0, 1.0],
                },
            },
        };
        vk_cmd_begin_rendering(
            cmd,
            &VkRenderingInfo {
                s_type: 0,
                p_next: null(),
                flags: 0,
                render_area: VkRect2D {
                    offset: VkOffset2D { x: 0, y: 0 },
                    extent: VkExtent2D {
                        width: 8,
                        height: 8,
                    },
                },
                layer_count: 1,
                view_mask: 0,
                color_attachment_count: 1,
                p_color_attachments: &att,
                p_depth_attachment: null(),
                p_stencil_attachment: null(),
            },
        );
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
        vk_cmd_draw_mesh_tasks_ext(cmd, 1, 1, 1);
        vk_cmd_end_rendering(cmd);
        vk_cmd_copy_image_to_buffer(
            cmd,
            img,
            6,
            rb_buf,
            1,
            &VkBufferImageCopy {
                buffer_offset: 0,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: VkImageSubresourceLayers {
                    aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                },
                image_offset: VkOffset3D::default(),
                image_extent: VkExtent3D {
                    width: 8,
                    height: 8,
                    depth: 1,
                },
            },
        );
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, rb_mem, 0, 256, 0, &mut p), VK_SUCCESS);
        let px = std::slice::from_raw_parts(p as *const [u8; 4], 64);
        assert_eq!(px[4 * 8 + 4], [255, 0, 0, 255]);
        vk_unmap_memory(dev, rb_mem);
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}
