//! Unit and real Metal 4 GPU integration tests for `vulkan-metal` (zero MoltenVK).

use crate::dispatch::*;
use crate::format::{vk_format_to_mtl, vk_format_to_mtl_vertex};
use crate::vk::*;
use crate::{drain_all_devices, is_available, register_pso_hooks};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

#[path = "tests_ext.rs"]
mod tests_ext;
#[path = "tests_ext2.rs"]
mod tests_ext2;
#[path = "tests_m41.rs"]
mod tests_m41;
#[path = "tests_mesh_stages.rs"]
mod tests_mesh_stages;

fn wgsl_to_spirv(wgsl: &str, stage: naga::ShaderStage, entry: &str) -> Vec<u32> {
    let module = naga::front::wgsl::parse_str(wgsl).expect("parse wgsl");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("validate wgsl");
    let opts = naga::back::spv::Options {
        lang_version: (1, 3),
        flags: naga::back::spv::WriterFlags::ADJUST_COORDINATE_SPACE,
        ..Default::default()
    };
    let pipe = naga::back::spv::PipelineOptions {
        shader_stage: stage,
        entry_point: entry.to_owned(),
    };
    naga::back::spv::write_vec(&module, &info, &opts, Some(&pipe)).expect("emit spirv")
}

#[test]
fn format_tables_cover_common_vulkan_formats() {
    for fmt in [9, 16, 37, 43, 44, 50, 76, 83, 97, 100, 103, 109, 122, 124, 126, 127, 130, 131, 145] {
        assert!(vk_format_to_mtl(fmt).is_some(), "missing pixel format {fmt}");
    }
    for fmt in [37, 44, 97, 98, 99, 100, 103, 106, 109] {
        assert!(
            vk_format_to_mtl_vertex(fmt).is_some(),
            "missing vertex format {fmt}"
        );
    }
    assert!(vk_format_to_mtl(0).is_none());
}

unsafe fn create_test_device() -> (usize, usize, usize, usize) {
    register_pso_hooks();
    let app = VkApplicationInfo {
        s_type: 0,
        p_next: null(),
        p_application_name: c"vulkan-metal-test".as_ptr(),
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
    assert_eq!(count, 1);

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
        enabled_extension_count: 0,
        pp_enabled_extension_names: null(),
        p_enabled_features: null(),
    };
    let mut dev = 0usize;
    assert_eq!(vk_create_device(phys, &dci, null(), &mut dev), VK_SUCCESS);
    let mut queue = 0usize;
    vk_get_device_queue(dev, 0, 0, &mut queue);
    assert_ne!(queue, 0);
    (inst, phys, dev, queue)
}

unsafe fn alloc_host_buffer(dev: usize, size: u64, usage: u32) -> (u64, u64) {
    let bci = VkBufferCreateInfo {
        s_type: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        p_next: null(),
        flags: 0,
        size,
        usage,
        sharing_mode: 0,
        queue_family_index_count: 0,
        p_queue_family_indices: null(),
    };
    let mut buf = 0u64;
    assert_eq!(vk_create_buffer(dev, &bci, null(), &mut buf), VK_SUCCESS);
    let mut req = VkMemoryRequirements {
        size: 0,
        alignment: 0,
        memory_type_bits: 0,
    };
    vk_get_buffer_memory_requirements(dev, buf, &mut req);
    let mai = VkMemoryAllocateInfo {
        s_type: 5,
        p_next: null(),
        allocation_size: req.size,
        memory_type_index: 0, // DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT
    };
    let mut mem = 0u64;
    assert_eq!(vk_allocate_memory(dev, &mai, null(), &mut mem), VK_SUCCESS);
    assert_eq!(vk_bind_buffer_memory(dev, buf, mem, 0), VK_SUCCESS);
    (buf, mem)
}

#[test]
fn gpu_compute_ssbo_and_timeline_semaphore_roundtrip() {
    if !is_available() {
        eprintln!("skipping gpu test: no Metal 4 device");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("vk-mtl-cs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::env::set_var("PORT_SHADER_COMPILER", "native");
    std::env::set_var("PORT_SHADER_CACHE", tmp.join("cache"));
    std::env::set_var("PORT_PSO_CACHE", tmp.join("pso"));

    let wgsl = r#"
@group(0) @binding(0) var<storage, read> src: array<u32>;
@group(0) @binding(1) var<storage, read_write> dst: array<u32>;
@group(0) @binding(2) var<uniform> params: vec4<u32>;

@compute @workgroup_size(4, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < arrayLength(&dst)) {
        dst[i] = src[i] * params.x + params.y;
    }
}
"#;
    let spv = wgsl_to_spirv(wgsl, naga::ShaderStage::Compute, "main");
    unsafe {
        let (inst, _phys, dev, queue) = create_test_device();

        let (src_buf, src_mem) = alloc_host_buffer(dev, 64, 0x20);
        let (dst_buf, dst_mem) = alloc_host_buffer(dev, 64, 0x20);
        let (ubo_buf, ubo_mem) = alloc_host_buffer(dev, 64, 0x10);

        let mut p = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, src_mem, 0, 64, 0, &mut p), VK_SUCCESS);
        let src_slice = std::slice::from_raw_parts_mut(p as *mut u32, 16);
        for (i, v) in src_slice.iter_mut().enumerate() {
            *v = (i as u32) + 1;
        }
        vk_unmap_memory(dev, src_mem);

        assert_eq!(vk_map_memory(dev, ubo_mem, 0, 64, 0, &mut p), VK_SUCCESS);
        let ubo_slice = std::slice::from_raw_parts_mut(p as *mut u32, 4);
        ubo_slice.copy_from_slice(&[3, 10, 0, 0]);
        vk_unmap_memory(dev, ubo_mem);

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
            VkDescriptorSetLayoutBinding {
                binding: 2,
                descriptor_type: VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
        ];
        let dsl_ci = VkDescriptorSetLayoutCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            p_next: null(),
            flags: 0,
            binding_count: bindings.len() as u32,
            p_bindings: bindings.as_ptr(),
        };
        let mut dsl = 0u64;
        assert_eq!(
            vk_create_descriptor_set_layout(dev, &dsl_ci, null(), &mut dsl),
            VK_SUCCESS
        );
        let pl_ci = VkPipelineLayoutCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            p_next: null(),
            flags: 0,
            set_layout_count: 1,
            p_set_layouts: &dsl,
            push_constant_range_count: 0,
            p_push_constant_ranges: null(),
        };
        let mut pl = 0u64;
        assert_eq!(
            vk_create_pipeline_layout(dev, &pl_ci, null(), &mut pl),
            VK_SUCCESS
        );

        let sm_ci = VkShaderModuleCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            code_size: spv.len() * 4,
            p_code: spv.as_ptr(),
        };
        let mut sm = 0u64;
        assert_eq!(vk_create_shader_module(dev, &sm_ci, null(), &mut sm), VK_SUCCESS);

        let cp_ci = VkComputePipelineCreateInfo {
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
        };
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_compute_pipelines(dev, 0, 1, &cp_ci, null(), &mut pipe),
            VK_SUCCESS
        );

        let dp_ci = VkDescriptorPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
            p_next: null(),
            flags: 0,
            max_sets: 1,
            pool_size_count: 0,
            p_pool_sizes: null(),
        };
        let mut dpool = 0u64;
        assert_eq!(vk_create_descriptor_pool(dev, &dp_ci, null(), &mut dpool), VK_SUCCESS);
        let dsa = VkDescriptorSetAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            p_next: null(),
            descriptor_pool: dpool,
            descriptor_set_count: 1,
            p_set_layouts: &dsl,
        };
        let mut dset = 0u64;
        assert_eq!(vk_allocate_descriptor_sets(dev, &dsa, &mut dset), VK_SUCCESS);

        let b0 = VkDescriptorBufferInfo { buffer: src_buf, offset: 0, range: VK_WHOLE_SIZE };
        let b1 = VkDescriptorBufferInfo { buffer: dst_buf, offset: 0, range: VK_WHOLE_SIZE };
        let b2 = VkDescriptorBufferInfo { buffer: ubo_buf, offset: 0, range: VK_WHOLE_SIZE };
        let writes = [
            VkWriteDescriptorSet {
                s_type: 35, p_next: null(), dst_set: dset, dst_binding: 0, dst_array_element: 0,
                descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(), p_buffer_info: &b0, p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: 35, p_next: null(), dst_set: dset, dst_binding: 1, dst_array_element: 0,
                descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(), p_buffer_info: &b1, p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: 35, p_next: null(), dst_set: dset, dst_binding: 2, dst_array_element: 0,
                descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
                p_image_info: null(), p_buffer_info: &b2, p_texel_buffer_view: null(),
            },
        ];
        vk_update_descriptor_sets(dev, 3, writes.as_ptr(), 0, null());

        let cpool_ci = VkCommandPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            p_next: null(),
            flags: 0,
            queue_family_index: 0,
        };
        let mut cpool = 0u64;
        assert_eq!(vk_create_command_pool(dev, &cpool_ci, null(), &mut cpool), VK_SUCCESS);
        let cba = VkCommandBufferAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            p_next: null(),
            command_pool: cpool,
            level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
            command_buffer_count: 1,
        };
        let mut cmd = 0usize;
        assert_eq!(vk_allocate_command_buffers(dev, &cba, &mut cmd), VK_SUCCESS);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &dset, 0, null());
        vk_cmd_dispatch(cmd, 4, 1, 1);
        vk_cmd_pipeline_barrier2(cmd, null());
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);

        // Timeline semaphore + vkQueueSubmit2
        let tl_type = VkSemaphoreTypeCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
            p_next: null(),
            semaphore_type: VK_SEMAPHORE_TYPE_TIMELINE,
            initial_value: 0,
        };
        let sci = VkSemaphoreCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            p_next: &tl_type as *const _ as *const c_void,
            flags: 0,
        };
        let mut sem = 0u64;
        assert_eq!(vk_create_semaphore(dev, &sci, null(), &mut sem), VK_SUCCESS);

        let cb_info = VkCommandBufferSubmitInfo { s_type: 0, p_next: null(), command_buffer: cmd, device_mask: 0 };
        let sig_info = VkSemaphoreSubmitInfo { s_type: 0, p_next: null(), semaphore: sem, value: 42, stage_mask: 0, device_index: 0 };
        let s2 = VkSubmitInfo2 {
            s_type: 0, p_next: null(), flags: 0,
            wait_semaphore_info_count: 0, p_wait_semaphore_infos: null(),
            command_buffer_info_count: 1, p_command_buffer_infos: &cb_info,
            signal_semaphore_info_count: 1, p_signal_semaphore_infos: &sig_info,
        };
        assert_eq!(vk_queue_submit2(queue, 1, &s2, 0), VK_SUCCESS);
        let wait_val = 42u64;
        let wi = VkSemaphoreWaitInfo {
            s_type: 0, p_next: null(), flags: 0,
            semaphore_count: 1, p_semaphores: &sem, p_values: &wait_val,
        };
        assert_eq!(vk_wait_semaphores(dev, &wi, 5_000_000_000), VK_SUCCESS);
        let mut cur = 0u64;
        assert_eq!(vk_get_semaphore_counter_value(dev, sem, &mut cur), VK_SUCCESS);
        assert!(cur >= 42);

        assert_eq!(vk_map_memory(dev, dst_mem, 0, 64, 0, &mut p), VK_SUCCESS);
        let dst_slice = std::slice::from_raw_parts(p as *const u32, 16);
        for (i, &v) in dst_slice.iter().enumerate() {
            assert_eq!(v, ((i as u32) + 1) * 3 + 10, "mismatch at index {i}");
        }
        vk_unmap_memory(dev, dst_mem);

        drain_all_devices();
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn gpu_graphics_dynamic_rendering_and_readback() {
    if !is_available() {
        eprintln!("skipping gpu test: no Metal 4 device");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("vk-mtl-gfx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::env::set_var("PORT_SHADER_COMPILER", "native");
    std::env::set_var("PORT_SHADER_CACHE", tmp.join("cache"));
    std::env::set_var("PORT_PSO_CACHE", tmp.join("pso"));

    let vs_wgsl = r#"
@vertex
fn main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-0.8, -0.8),
        vec2<f32>( 0.8, -0.8),
        vec2<f32>( 0.0,  0.8),
    );
    return vec4<f32>(pos[vid], 0.0, 1.0);
}
"#;
    let fs_wgsl = r#"
@fragment
fn main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 0.0, 0.0, 1.0);
}
"#;
    let vs_spv = wgsl_to_spirv(vs_wgsl, naga::ShaderStage::Vertex, "main");
    let fs_spv = wgsl_to_spirv(fs_wgsl, naga::ShaderStage::Fragment, "main");
    unsafe {
        let (inst, _phys, dev, queue) = create_test_device();
        let ici = VkImageCreateInfo {
            s_type: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            image_type: 1,
            format: 37, // RGBA8_UNORM
            extent: VkExtent3D { width: 64, height: 64, depth: 1 },
            mip_levels: 1,
            array_layers: 1,
            samples: 1,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
            sharing_mode: 0,
            queue_family_index_count: 0,
            p_queue_family_indices: null(),
            initial_layout: 0,
        };
        let mut img = 0u64;
        assert_eq!(vk_create_image(dev, &ici, null(), &mut img), VK_SUCCESS);
        let mut req = VkMemoryRequirements { size: 0, alignment: 0, memory_type_bits: 0 };
        vk_get_image_memory_requirements(dev, img, &mut req);
        let mai = VkMemoryAllocateInfo { s_type: 5, p_next: null(), allocation_size: req.size, memory_type_index: 0 };
        let mut imem = 0u64;
        assert_eq!(vk_allocate_memory(dev, &mai, null(), &mut imem), VK_SUCCESS);
        assert_eq!(vk_bind_image_memory(dev, img, imem, 0), VK_SUCCESS);

        let ivci = VkImageViewCreateInfo {
            s_type: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            p_next: null(),
            flags: 0,
            image: img,
            view_type: 1,
            format: 37,
            components: VkComponentMapping::default(),
            subresource_range: VkImageSubresourceRange {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1,
            },
        };
        let mut view = 0u64;
        assert_eq!(vk_create_image_view(dev, &ivci, null(), &mut view), VK_SUCCESS);

        let (rb_buf, rb_mem) = alloc_host_buffer(dev, 64 * 64 * 4, 0x02);

        let mut vs_mod = 0u64;
        let mut fs_mod = 0u64;
        assert_eq!(vk_create_shader_module(dev, &VkShaderModuleCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, p_next: null(), flags: 0,
            code_size: vs_spv.len() * 4, p_code: vs_spv.as_ptr(),
        }, null(), &mut vs_mod), VK_SUCCESS);
        assert_eq!(vk_create_shader_module(dev, &VkShaderModuleCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, p_next: null(), flags: 0,
            code_size: fs_spv.len() * 4, p_code: fs_spv.as_ptr(),
        }, null(), &mut fs_mod), VK_SUCCESS);

        let mut pl = 0u64;
        assert_eq!(vk_create_pipeline_layout(dev, &VkPipelineLayoutCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, p_next: null(), flags: 0,
            set_layout_count: 0, p_set_layouts: null(), push_constant_range_count: 0, p_push_constant_ranges: null(),
        }, null(), &mut pl), VK_SUCCESS);

        let fmt = 37u32;
        let prci = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let stages = [
            VkPipelineShaderStageCreateInfo {
                s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_VERTEX_BIT,
                module: vs_mod, p_name: c"main".as_ptr(), p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                module: fs_mod, p_name: c"main".as_ptr(), p_specialization_info: null(),
            },
        ];
        let blend_att = VkPipelineColorBlendAttachmentState {
            blend_enable: 0, src_color_blend_factor: 1, dst_color_blend_factor: 0, color_blend_op: 0,
            src_alpha_blend_factor: 1, dst_alpha_blend_factor: 0, alpha_blend_op: 0, color_write_mask: 0xF,
        };
        let blend = VkPipelineColorBlendStateCreateInfo {
            s_type: 26, p_next: null(), flags: 0, logic_op_enable: 0, logic_op: 0,
            attachment_count: 1, p_attachments: &blend_att, blend_constants: [0.0; 4],
        };
        let gp_ci = VkGraphicsPipelineCreateInfo {
            s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
            p_next: &prci as *const _ as *const c_void,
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
        };
        let mut pipe = 0u64;
        assert_eq!(vk_create_graphics_pipelines(dev, 0, 1, &gp_ci, null(), &mut pipe), VK_SUCCESS);

        let mut cpool = 0u64;
        assert_eq!(vk_create_command_pool(dev, &VkCommandPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, p_next: null(), flags: 0, queue_family_index: 0,
        }, null(), &mut cpool), VK_SUCCESS);
        let mut cmd = 0usize;
        assert_eq!(vk_allocate_command_buffers(dev, &VkCommandBufferAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, p_next: null(),
            command_pool: cpool, level: 0, command_buffer_count: 1,
        }, &mut cmd), VK_SUCCESS);
        let mut fence = 0u64;
        assert_eq!(vk_create_fence(dev, &VkFenceCreateInfo {
            s_type: 8, p_next: null(), flags: 0,
        }, null(), &mut fence), VK_SUCCESS);

        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let color_att = VkRenderingAttachmentInfo {
            s_type: 0, p_next: null(), image_view: view, image_layout: 2,
            resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
            load_op: 1, store_op: 0,
            clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0, 0.0, 1.0, 1.0] } },
        };
        let ri = VkRenderingInfo {
            s_type: 0, p_next: null(), flags: 0,
            render_area: VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: 64, height: 64 } },
            layer_count: 1, view_mask: 0,
            color_attachment_count: 1, p_color_attachments: &color_att,
            p_depth_attachment: null(), p_stencil_attachment: null(),
        };
        vk_cmd_begin_rendering(cmd, &ri);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_rendering(cmd);
        let copy = VkBufferImageCopy {
            buffer_offset: 0, buffer_row_length: 0, buffer_image_height: 0,
            image_subresource: VkImageSubresourceLayers {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT, mip_level: 0, base_array_layer: 0, layer_count: 1,
            },
            image_offset: VkOffset3D::default(),
            image_extent: VkExtent3D { width: 64, height: 64, depth: 1 },
        };
        vk_cmd_copy_image_to_buffer(cmd, img, 6, rb_buf, 1, &copy);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);

        let si = VkSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO, p_next: null(),
            wait_semaphore_count: 0, p_wait_semaphores: null(), p_wait_dst_stage_mask: null(),
            command_buffer_count: 1, p_command_buffers: &cmd,
            signal_semaphore_count: 0, p_signal_semaphores: null(),
        };
        assert_eq!(vk_queue_submit(queue, 1, &si, fence), VK_SUCCESS);
        assert_eq!(vk_wait_for_fences(dev, 1, &fence, VK_TRUE, 5_000_000_000), VK_SUCCESS);

        let mut ptr = null_mut::<c_void>();
        assert_eq!(vk_map_memory(dev, rb_mem, 0, 64 * 64 * 4, 0, &mut ptr), VK_SUCCESS);
        let pixels = std::slice::from_raw_parts(ptr as *const u8, 64 * 64 * 4);
        let corner = &pixels[0..4];
        let center_idx = (32 * 64 + 32) * 4;
        let center = &pixels[center_idx..center_idx + 4];
        assert_eq!(corner, &[0, 0, 255, 255], "expected blue clear at corner");
        assert_eq!(center, &[255, 0, 0, 255], "expected red triangle at center");
        vk_unmap_memory(dev, rb_mem);

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
