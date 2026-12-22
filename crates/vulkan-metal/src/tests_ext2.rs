//! Additional physical Metal 4 GPU tests covering:
//! - `StorageModePrivate` TLAS instance buffers & `array_of_pointers`
//! - `StorageModePrivate` `vkCmdDrawMeshTasksIndirectCountEXT` count buffers
//! - `VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT` (and strict rejection without it)
//! - Sparse boundary linear filtering & unmapped tile readbacks
//! - YCbCr multi-planar & packed 4:2:2 sampler conversion (NV12, I420, P010, YUYV,
//!   disjoint binding, linear host-visible binding, render-pass sampling)
//! - `VK_EXT_mesh_shader` with `workgroup_size = [512, 1, 1]` and push constants
//! - Vulkan geometry shader pipeline (`VS + GS + FS`)
//! - Vulkan tessellation shader pipeline (`VS + TCS + TES + FS` + dynamic patch count)
//! - Vulkan `VK_KHR_ray_tracing_pipeline` (`vkCreateRayTracingPipelinesKHR`,
//!   `vkGetRayTracingShaderGroupHandlesKHR`, `vkCmdTraceRaysKHR`,
//!   `StorageModePrivate` `vkCmdTraceRaysIndirectKHR`, SBT record data)

use super::tests_ext::{
    alloc_image_2d, create_device_with_exts, init_shader_env, make_sm, mesh_fullscreen_spirv,
    new_cmd, ray_query_spirv, spv_push, spv_str, submit_one_and_wait,
};
use super::*;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

fn validate_spv(words: &[u32]) {
    let tool = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../out/shaderkit-integration/tools/spirv-val");
    if !tool.is_file() {
        return;
    }
    let mut child = Command::new(&tool)
        .args(["--target-env", "vulkan1.3", "-"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn spirv-val");
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "spirv-val rejected test shader:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub(super) unsafe fn alloc_typed_buffer(dev: usize, size: u64, usage: u32, mem_type: u32) -> (u64, u64) {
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
        memory_type_index: mem_type,
    };
    let mut mem = 0u64;
    assert_eq!(vk_allocate_memory(dev, &mai, null(), &mut mem), VK_SUCCESS);
    assert_eq!(vk_bind_buffer_memory(dev, buf, mem, 0), VK_SUCCESS);
    (buf, mem)
}

unsafe fn buf_addr(dev: usize, buffer: u64) -> u64 {
    vk_get_buffer_device_address(
        dev,
        &VkBufferDeviceAddressInfo {
            s_type: 1_000_257_001,
            p_next: null(),
            buffer,
        },
    )
}

pub(super) unsafe fn write_mem(dev: usize, mem: u64, offset: u64, bytes: &[u8]) {
    let mut p = null_mut::<c_void>();
    assert_eq!(
        vk_map_memory(dev, mem, offset, bytes.len() as u64, 0, &mut p),
        VK_SUCCESS
    );
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
    vk_unmap_memory(dev, mem);
}

pub(super) unsafe fn read_mem_u32(dev: usize, mem: u64, count: usize) -> Vec<u32> {
    let mut p = null_mut::<c_void>();
    assert_eq!(
        vk_map_memory(dev, mem, 0, (count * 4) as u64, 0, &mut p),
        VK_SUCCESS
    );
    let out = std::slice::from_raw_parts(p as *const u32, count).to_vec();
    vk_unmap_memory(dev, mem);
    out
}

pub(super) unsafe fn read_mem_f32(dev: usize, mem: u64, count: usize) -> Vec<f32> {
    read_mem_u32(dev, mem, count)
        .into_iter()
        .map(f32::from_bits)
        .collect()
}

pub(super) unsafe fn copy_to_private(dev: usize, queue: usize, dst: u64, bytes: &[u8]) {
    let (stg, stg_mem) = alloc_host_buffer(dev, (bytes.len() as u64).max(4), 0x01);
    write_mem(dev, stg_mem, 0, bytes);
    let (pool, cmd) = new_cmd(dev);
    assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
    let reg = VkBufferCopy {
        src_offset: 0,
        dst_offset: 0,
        size: bytes.len() as u64,
    };
    vk_cmd_copy_buffer(cmd, stg, dst, 1, &reg);
    assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
    submit_one_and_wait(dev, queue, cmd);
    vk_destroy_command_pool(dev, pool, null());
    vk_destroy_buffer(dev, stg, null());
    vk_free_memory(dev, stg_mem, null());
}

unsafe fn supports_raytracing(phys: usize) -> bool {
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
    rqf.rq != 0
}

unsafe fn build_single_tri_blas(dev: usize, queue: usize) -> (u64, u64) {
    let verts: [[f32; 3]; 3] = [[-1.0, -1.0, 2.0], [3.0, -1.0, 2.0], [-1.0, 3.0, 2.0]];
    let (vb, _) = alloc_typed_buffer(dev, 64, 0x0008_0002, 2);
    copy_to_private(
        dev,
        queue,
        vb,
        std::slice::from_raw_parts(verts.as_ptr() as *const u8, 36),
    );
    let tri = VkAccelerationStructureGeometryKHR {
        s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
        p_next: null(),
        geometry_type: VK_GEOMETRY_TYPE_TRIANGLES_KHR,
        geometry: VkAccelerationStructureGeometryDataKHR {
            triangles: VkAccelerationStructureGeometryTrianglesDataKHR {
                s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_TRIANGLES_DATA_KHR,
                p_next: null(),
                vertex_format: 106,
                vertex_data: buf_addr(dev, vb),
                vertex_stride: 12,
                max_vertex: 2,
                index_type: VK_INDEX_TYPE_NONE_KHR,
                index_data: 0,
                transform_data: 0,
            },
        },
        flags: VK_GEOMETRY_OPAQUE_BIT_KHR,
    };
    let mut info = VkAccelerationStructureBuildGeometryInfoKHR {
        s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
        p_next: null(),
        ty: VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR,
        flags: 0,
        mode: VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR,
        src_acceleration_structure: 0,
        dst_acceleration_structure: 0,
        geometry_count: 1,
        p_geometries: &tri,
        pp_geometries: null(),
        scratch_data: 0,
    };
    let mut sizes = VkAccelerationStructureBuildSizesInfoKHR {
        s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR,
        p_next: null_mut(),
        acceleration_structure_size: 0,
        update_scratch_size: 0,
        build_scratch_size: 0,
    };
    let cnt = 1u32;
    vk_get_acceleration_structure_build_sizes_khr(dev, 1, &info, &cnt, &mut sizes);
    let (bbuf, _) = alloc_typed_buffer(dev, sizes.acceleration_structure_size.max(256), 0x0010_0000, 2);
    let (sbuf, _) = alloc_typed_buffer(dev, sizes.build_scratch_size.max(65536), 0x20, 2);
    let mut blas = 0u64;
    assert_eq!(
        vk_create_acceleration_structure_khr(
            dev,
            &VkAccelerationStructureCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
                p_next: null(),
                create_flags: 0,
                buffer: bbuf,
                offset: 0,
                size: sizes.acceleration_structure_size,
                ty: VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR,
                device_address: 0,
            },
            null(),
            &mut blas,
        ),
        VK_SUCCESS
    );
    info.dst_acceleration_structure = blas;
    info.scratch_data = buf_addr(dev, sbuf);
    let range = VkAccelerationStructureBuildRangeInfoKHR {
        primitive_count: 1,
        primitive_offset: 0,
        first_vertex: 0,
        transform_offset: 0,
    };
    let pr: *const VkAccelerationStructureBuildRangeInfoKHR = &range;
    let (_cp, cmd) = new_cmd(dev);
    assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
    vk_cmd_build_acceleration_structures_khr(cmd, 1, &info, &pr);
    assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
    submit_one_and_wait(dev, queue, cmd);
    let blas_addr = vk_get_acceleration_structure_device_address_khr(
        dev,
        &VkAccelerationStructureDeviceAddressInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR,
            p_next: null(),
            acceleration_structure: blas,
        },
    );
    (blas, blas_addr)
}

unsafe fn build_tlas_from_private_instances(
    dev: usize,
    queue: usize,
    blas_addr: u64,
    array_of_pointers: bool,
) -> u64 {
    let inst = VkAccelerationStructureInstanceKHR {
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        instance_custom_index_and_mask: 0xFF00_0000,
        sbt_offset_and_flags: 0,
        acceleration_structure_reference: blas_addr,
    };
    let (ibuf, _) = alloc_typed_buffer(dev, 256, 0x0008_0002, 2);
    copy_to_private(
        dev,
        queue,
        ibuf,
        std::slice::from_raw_parts(&inst as *const _ as *const u8, 64),
    );
    let data_addr = if array_of_pointers {
        let iaddr = buf_addr(dev, ibuf);
        let (pbuf, _) = alloc_typed_buffer(dev, 256, 0x0008_0002, 2);
        copy_to_private(dev, queue, pbuf, &iaddr.to_le_bytes());
        buf_addr(dev, pbuf)
    } else {
        buf_addr(dev, ibuf)
    };
    let geom = VkAccelerationStructureGeometryKHR {
        s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
        p_next: null(),
        geometry_type: VK_GEOMETRY_TYPE_INSTANCES_KHR,
        geometry: VkAccelerationStructureGeometryDataKHR {
            instances: VkAccelerationStructureGeometryInstancesDataKHR {
                s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_INSTANCES_DATA_KHR,
                p_next: null(),
                array_of_pointers: u32::from(array_of_pointers),
                data: data_addr,
            },
        },
        flags: 0,
    };
    let mut info = VkAccelerationStructureBuildGeometryInfoKHR {
        s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
        p_next: null(),
        ty: VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR,
        flags: 0,
        mode: VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR,
        src_acceleration_structure: 0,
        dst_acceleration_structure: 0,
        geometry_count: 1,
        p_geometries: &geom,
        pp_geometries: null(),
        scratch_data: 0,
    };
    let mut sizes = VkAccelerationStructureBuildSizesInfoKHR {
        s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR,
        p_next: null_mut(),
        acceleration_structure_size: 0,
        update_scratch_size: 0,
        build_scratch_size: 0,
    };
    let cnt = 1u32;
    vk_get_acceleration_structure_build_sizes_khr(dev, 1, &info, &cnt, &mut sizes);
    let (tbuf, _) = alloc_typed_buffer(dev, sizes.acceleration_structure_size.max(256), 0x0010_0000, 2);
    let (sbuf, _) = alloc_typed_buffer(dev, sizes.build_scratch_size.max(65536), 0x20, 2);
    let mut tlas = 0u64;
    assert_eq!(
        vk_create_acceleration_structure_khr(
            dev,
            &VkAccelerationStructureCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
                p_next: null(),
                create_flags: 0,
                buffer: tbuf,
                offset: 0,
                size: sizes.acceleration_structure_size,
                ty: VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR,
                device_address: 0,
            },
            null(),
            &mut tlas,
        ),
        VK_SUCCESS
    );
    info.dst_acceleration_structure = tlas;
    info.scratch_data = buf_addr(dev, sbuf);
    let range = VkAccelerationStructureBuildRangeInfoKHR {
        primitive_count: 1,
        primitive_offset: 0,
        first_vertex: 0,
        transform_offset: 0,
    };
    let pr: *const VkAccelerationStructureBuildRangeInfoKHR = &range;
    let (_cp, cmd) = new_cmd(dev);
    assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
    vk_cmd_build_acceleration_structures_khr(cmd, 1, &info, &pr);
    assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
    submit_one_and_wait(dev, queue, cmd);
    tlas
}

pub(super) unsafe fn make_simple_render_target(dev: usize, w: u32, h: u32) -> (u64, u64) {
    let (img, _, view) = alloc_image_2d(
        dev,
        w,
        h,
        37,
        1,
        VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        0,
    );
    (img, view)
}

unsafe fn readback_pixel_rgba8(
    dev: usize,
    queue: usize,
    img: u64,
    w: u32,
    h: u32,
    x: u32,
    y: u32,
) -> [u8; 4] {
    let bytes = (w as u64) * (h as u64) * 4;
    let (rb, rb_mem) = alloc_host_buffer(dev, bytes, 0x02);
    let (pool, cmd) = new_cmd(dev);
    assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
    vk_cmd_copy_image_to_buffer(
        cmd,
        img,
        6,
        rb,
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
                width: w,
                height: h,
                depth: 1,
            },
        },
    );
    assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
    submit_one_and_wait(dev, queue, cmd);
    let mut p = null_mut::<c_void>();
    assert_eq!(vk_map_memory(dev, rb_mem, 0, bytes, 0, &mut p), VK_SUCCESS);
    let px = std::slice::from_raw_parts(p as *const [u8; 4], (w * h) as usize)[(y * w + x) as usize];
    vk_unmap_memory(dev, rb_mem);
    vk_destroy_command_pool(dev, pool, null());
    vk_destroy_buffer(dev, rb, null());
    vk_free_memory(dev, rb_mem, null());
    px
}

pub(super) unsafe fn make_dsl(dev: usize, bindings: &[VkDescriptorSetLayoutBinding], p_next: *const c_void) -> u64 {
    let mut dsl = 0u64;
    assert_eq!(
        vk_create_descriptor_set_layout(
            dev,
            &VkDescriptorSetLayoutCreateInfo {
                s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                p_next,
                flags: 0,
                binding_count: bindings.len() as u32,
                p_bindings: if bindings.is_empty() { null() } else { bindings.as_ptr() },
            },
            null(),
            &mut dsl,
        ),
        VK_SUCCESS
    );
    dsl
}

pub(super) unsafe fn make_pl(dev: usize, dsls: &[u64], push_bytes: u32) -> u64 {
    let pcr = VkPushConstantRange {
        stage_flags: 0xFFFF_FFFF,
        offset: 0,
        size: push_bytes,
    };
    let mut pl = 0u64;
    assert_eq!(
        vk_create_pipeline_layout(
            dev,
            &VkPipelineLayoutCreateInfo {
                s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                p_next: null(),
                flags: 0,
                set_layout_count: dsls.len() as u32,
                p_set_layouts: if dsls.is_empty() { null() } else { dsls.as_ptr() },
                push_constant_range_count: u32::from(push_bytes > 0),
                p_push_constant_ranges: if push_bytes > 0 { &pcr } else { null() },
            },
            null(),
            &mut pl,
        ),
        VK_SUCCESS
    );
    pl
}

pub(super) unsafe fn alloc_set(dev: usize, dsl: u64) -> u64 {
    let mut pool = 0u64;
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
            &mut pool,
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
                descriptor_pool: pool,
                descriptor_set_count: 1,
                p_set_layouts: &dsl,
            },
            &mut set,
        ),
        VK_SUCCESS
    );
    set
}

#[test]
fn gpu_private_tlas_and_array_of_pointers() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("priv-tlas");
    let spv = ray_query_spirv();
    unsafe {
        let (inst, phys, dev, queue) = create_device_with_exts(&[
            c"VK_KHR_acceleration_structure".as_ptr(),
            c"VK_KHR_ray_query".as_ptr(),
            c"VK_KHR_deferred_host_operations".as_ptr(),
        ]);
        if !supports_raytracing(phys) {
            vk_destroy_device(dev, null());
            vk_destroy_instance(inst, null());
            return;
        }
        let (_blas, blas_addr) = build_single_tri_blas(dev, queue);
        let empty = make_dsl(dev, &[], null());
        let dsl3 = make_dsl(
            dev,
            &[VkDescriptorSetLayoutBinding {
                binding: 2,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            }],
            null(),
        );
        let dsl4 = make_dsl(
            dev,
            &[VkDescriptorSetLayoutBinding {
                binding: 7,
                descriptor_type: VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            }],
            null(),
        );
        let pl = make_pl(dev, &[empty, empty, empty, dsl3, dsl4], 0);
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
        for aop in [false, true] {
            let tlas = build_tlas_from_private_instances(dev, queue, blas_addr, aop);
            let (out_buf, out_mem) = alloc_host_buffer(dev, 64, 0x20);
            write_mem(dev, out_mem, 0, &[0u8; 16]);
            let set3 = alloc_set(dev, dsl3);
            let set4 = alloc_set(dev, dsl4);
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
                    p_next: (&was as *const _ as *const c_void),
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
            let (_cp, cmd) = new_cmd(dev);
            assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
            vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
            vk_cmd_bind_descriptor_sets(
                cmd,
                VK_PIPELINE_BIND_POINT_COMPUTE,
                pl,
                3,
                2,
                [set3, set4].as_ptr(),
                0,
                null(),
            );
            vk_cmd_dispatch(cmd, 1, 1, 1);
            assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
            submit_one_and_wait(dev, queue, cmd);
            let out = read_mem_u32(dev, out_mem, 3);
            assert_eq!(out[2], 1, "private TLAS (array_of_pointers={aop}) expected hit");
        }
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_private_mesh_indirect_count() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("priv-mesh-ic");
    let ms_spv = mesh_fullscreen_spirv();
    let fs_spv = wgsl_to_spirv(
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_EXT_mesh_shader".as_ptr()]);
        let ms_sm = make_sm(dev, &ms_spv);
        let fs_sm = make_sm(dev, &fs_spv);
        let pl = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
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
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: (&dr as *const _ as *const c_void),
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
                    p_color_blend_state: null(),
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
        let (ind_buf, _) = alloc_typed_buffer(dev, 64, 0x102, 2);
        let cmds_data: [u32; 6] = [1, 1, 1, 1, 1, 1];
        copy_to_private(
            dev,
            queue,
            ind_buf,
            std::slice::from_raw_parts(cmds_data.as_ptr() as *const u8, 24),
        );
        let (cnt_buf, _) = alloc_typed_buffer(dev, 64, 0x102, 2);
        let (img, view) = make_simple_render_target(dev, 8, 8);
        for (cnt, expected) in [(0u32, [0u8, 0, 255, 255]), (1u32, [255u8, 0, 0, 255])] {
            copy_to_private(dev, queue, cnt_buf, &cnt.to_le_bytes());
            let (_cp, cmd) = new_cmd(dev);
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
                        offset: VkOffset2D::default(),
                        extent: VkExtent2D { width: 8, height: 8 },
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
            vk_cmd_draw_mesh_tasks_indirect_count_ext(cmd, ind_buf, 0, cnt_buf, 0, 2, 12);
            vk_cmd_end_rendering(cmd);
            assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
            submit_one_and_wait(dev, queue, cmd);
            assert_eq!(
                readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4),
                expected,
                "mesh indirect count={cnt}"
            );
        }
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_descriptor_binding_partially_bound() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("part-bound");
    let wgsl = r#"
enable wgpu_binding_array;
@group(0) @binding(0) var texs: binding_array<texture_2d<f32>, 4>;
@group(0) @binding(1) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(1, 1, 1)
fn main() {
    out[0] = textureLoad(texs[1u], vec2<u32>(0u, 0u), 0);
    out[1] = textureLoad(texs[3u], vec2<u32>(0u, 0u), 0);
}
"#;
    let spv = wgsl_to_spirv(wgsl, naga::ShaderStage::Compute, "main");
    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_EXT_descriptor_indexing".as_ptr()]);
        let (t1, _, v1) = alloc_image_2d(dev, 1, 1, 37, 1, 0x06, 0);
        let (t3, _, v3) = alloc_image_2d(dev, 1, 1, 37, 1, 0x06, 0);
        let (up, up_mem) = alloc_host_buffer(dev, 64, 0x01);
        write_mem(dev, up_mem, 0, &[255, 0, 0, 255, 0, 255, 0, 255]);
        let (_cp, ucmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(ucmd, null()), VK_SUCCESS);
        for (img, off) in [(t1, 0u64), (t3, 4u64)] {
            vk_cmd_copy_buffer_to_image(
                ucmd,
                up,
                img,
                7,
                1,
                &VkBufferImageCopy {
                    buffer_offset: off,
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
                        width: 1,
                        height: 1,
                        depth: 1,
                    },
                },
            );
        }
        assert_eq!(vk_end_command_buffer(ucmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, ucmd);

        let bindings = [
            VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                descriptor_count: 4,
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
        let sm = make_sm(dev, &spv);
        for allow_partial in [false, true] {
            let flags = [
                if allow_partial {
                    VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT
                } else {
                    0
                },
                0,
            ];
            let bf = VkDescriptorSetLayoutBindingFlagsCreateInfo {
                s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO,
                p_next: null(),
                binding_count: 2,
                p_binding_flags: flags.as_ptr(),
            };
            let dsl = make_dsl(dev, &bindings, &bf as *const _ as *const c_void);
            let pl = make_pl(dev, &[dsl], 0);
            let set = alloc_set(dev, dsl);
            let (out_buf, out_mem) = alloc_host_buffer(dev, 64, 0x20);
            let i1 = VkDescriptorImageInfo {
                sampler: 0,
                image_view: v1,
                image_layout: 5,
            };
            let i3 = VkDescriptorImageInfo {
                sampler: 0,
                image_view: v3,
                image_layout: 5,
            };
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
                    dst_array_element: 1,
                    descriptor_count: 1,
                    descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                    p_image_info: &i1,
                    p_buffer_info: null(),
                    p_texel_buffer_view: null(),
                },
                VkWriteDescriptorSet {
                    s_type: 35,
                    p_next: null(),
                    dst_set: set,
                    dst_binding: 0,
                    dst_array_element: 3,
                    descriptor_count: 1,
                    descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                    p_image_info: &i3,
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
            vk_update_descriptor_sets(dev, 3, writes.as_ptr(), 0, null());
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
            let (_cp, cmd) = new_cmd(dev);
            assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
            vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
            vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, null());
            vk_cmd_dispatch(cmd, 1, 1, 1);
            assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
            if allow_partial {
                submit_one_and_wait(dev, queue, cmd);
                let out = read_mem_f32(dev, out_mem, 8);
                assert_eq!(&out[0..4], &[1.0, 0.0, 0.0, 1.0]);
                assert_eq!(&out[4..8], &[0.0, 1.0, 0.0, 1.0]);
            } else {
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
                assert_ne!(vk_queue_submit(queue, 1, &si, 0), VK_SUCCESS);
            }
        }
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_sparse_boundary_linear_filtering_probe() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("sparse-probe");
    let wgsl = r#"
@group(0) @binding(0) var t_r8: texture_2d<f32>;
@group(0) @binding(1) var t_rgba: texture_2d<f32>;
@group(0) @binding(2) var smp: sampler;
@group(0) @binding(3) var<uniform> uvs: vec4<f32>;
@group(0) @binding(4) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(1, 1, 1)
fn main() {
    out[0] = textureSampleLevel(t_r8, smp, vec2<f32>(uvs.x, 0.05), 0.0);
    out[1] = textureSampleLevel(t_r8, smp, vec2<f32>(uvs.y, 0.05), 0.0);
    out[2] = textureSampleLevel(t_r8, smp, vec2<f32>(uvs.z, 0.05), 0.0);
    out[3] = textureSampleLevel(t_rgba, smp, vec2<f32>(uvs.z, 0.05), 0.0);
}
"#;
    let spv = wgsl_to_spirv(wgsl, naga::ShaderStage::Compute, "main");
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let (r8, _, _) = alloc_image_2d(
            dev,
            512,
            256,
            9, // R8_UNORM
            1,
            VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
            VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT,
        );
        let (rgba, _, _) = alloc_image_2d(
            dev,
            512,
            256,
            37, // RGBA8_UNORM
            1,
            VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
            VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT,
        );
        let mut cnt = 1u32;
        let mut sr = VkSparseImageMemoryRequirements::default();
        vk_get_image_sparse_memory_requirements(dev, r8, &mut cnt, &mut sr);
        let tw = sr.format_properties.image_granularity.width;
        let th = sr.format_properties.image_granularity.height;
        assert!(tw < 512, "expected multiple sparse tiles across width=512, got tw={tw}");

        let mut mem = 0u64;
        assert_eq!(
            vk_allocate_memory(
                dev,
                &VkMemoryAllocateInfo {
                    s_type: 5,
                    p_next: null(),
                    allocation_size: 256 * 1024,
                    memory_type_index: 2,
                },
                null(),
                &mut mem,
            ),
            VK_SUCCESS
        );
        let bind = VkSparseImageMemoryBind {
            subresource: VkImageSubresource {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                mip_level: 0,
                array_layer: 0,
            },
            offset: VkOffset3D::default(),
            extent: VkExtent3D {
                width: tw,
                height: th,
                depth: 1,
            },
            memory: mem,
            memory_offset: 0,
            flags: 0,
        };
        let ib = VkSparseImageMemoryBindInfo {
            image: r8,
            bind_count: 1,
            p_binds: &bind,
        };
        let mut fence = 0u64;
        assert_eq!(
            vk_create_fence(dev, &VkFenceCreateInfo { s_type: 8, p_next: null(), flags: 0 }, null(), &mut fence),
            VK_SUCCESS
        );
        assert_eq!(
            vk_queue_bind_sparse(
                queue,
                1,
                &VkBindSparseInfo {
                    s_type: VK_STRUCTURE_TYPE_BIND_SPARSE_INFO,
                    p_next: null(),
                    wait_semaphore_count: 0,
                    p_wait_semaphores: null(),
                    buffer_bind_count: 0,
                    p_buffer_binds: null(),
                    image_opaque_bind_count: 0,
                    p_image_opaque_binds: null(),
                    image_bind_count: 1,
                    p_image_binds: &ib,
                    signal_semaphore_count: 0,
                    p_signal_semaphores: null(),
                },
                fence,
            ),
            VK_SUCCESS
        );
        assert_eq!(vk_wait_for_fences(dev, 1, &fence, VK_TRUE, 5_000_000_000), VK_SUCCESS);

        let tile_bytes = (tw * th) as usize;
        let (up, up_mem) = alloc_host_buffer(dev, tile_bytes as u64, 0x01);
        write_mem(dev, up_mem, 0, &vec![0xFFu8; tile_bytes]);
        let make_view = |img, fmt| {
            let mut v = 0u64;
            assert_eq!(
                vk_create_image_view(
                    dev,
                    &VkImageViewCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
                        p_next: null(),
                        flags: 0,
                        image: img,
                        view_type: 1,
                        format: fmt,
                        components: VkComponentMapping { r: 0, g: 0, b: 0, a: 0 },
                        subresource_range: VkImageSubresourceRange {
                            aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                            base_mip_level: 0,
                            level_count: 1,
                            base_array_layer: 0,
                            layer_count: 1,
                        },
                    },
                    null(),
                    &mut v,
                ),
                VK_SUCCESS
            );
            v
        };
        let vr8 = make_view(r8, 9);
        let vrgba = make_view(rgba, 37);
        let mut smp = 0u64;
        assert_eq!(
            vk_create_sampler(
                dev,
                &VkSamplerCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    mag_filter: 1,
                    min_filter: 1,
                    mipmap_mode: 0,
                    address_mode_u: 2,
                    address_mode_v: 2,
                    address_mode_w: 2,
                    mip_lod_bias: 0.0,
                    anisotropy_enable: 0,
                    max_anisotropy: 1.0,
                    compare_enable: 0,
                    compare_op: 0,
                    min_lod: 0.0,
                    max_lod: 0.0,
                    border_color: 0,
                    unnormalized_coordinates: 0,
                },
                null(),
                &mut smp,
            ),
            VK_SUCCESS
        );
        let (ub, umem) = alloc_host_buffer(dev, 16, 0x10);
        let uvs = [
            (tw as f32 - 0.5) / 512.0,
            (tw as f32) / 512.0,
            (tw as f32 + 0.5) / 512.0,
            0.0f32,
        ];
        write_mem(dev, umem, 0, std::slice::from_raw_parts(uvs.as_ptr() as *const u8, 16));
        let (ob, omem) = alloc_host_buffer(dev, 64, 0x20);
        let dsl = make_dsl(
            dev,
            &[
                VkDescriptorSetLayoutBinding { binding: 0, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_COMPUTE_BIT, p_immutable_samplers: null() },
                VkDescriptorSetLayoutBinding { binding: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_COMPUTE_BIT, p_immutable_samplers: null() },
                VkDescriptorSetLayoutBinding { binding: 2, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLER, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_COMPUTE_BIT, p_immutable_samplers: null() },
                VkDescriptorSetLayoutBinding { binding: 3, descriptor_type: VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_COMPUTE_BIT, p_immutable_samplers: null() },
                VkDescriptorSetLayoutBinding { binding: 4, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_COMPUTE_BIT, p_immutable_samplers: null() },
            ],
            null(),
        );
        let pl = make_pl(dev, &[dsl], 0);
        let set = alloc_set(dev, dsl);
        let ir8 = VkDescriptorImageInfo { sampler: 0, image_view: vr8, image_layout: 5 };
        let irgba = VkDescriptorImageInfo { sampler: 0, image_view: vrgba, image_layout: 5 };
        let ismp = VkDescriptorImageInfo { sampler: smp, image_view: 0, image_layout: 5 };
        let bu = VkDescriptorBufferInfo { buffer: ub, offset: 0, range: 16 };
        let bo = VkDescriptorBufferInfo { buffer: ob, offset: 0, range: 64 };
        let ws = [
            VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 0, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, p_image_info: &ir8, p_buffer_info: null(), p_texel_buffer_view: null() },
            VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 1, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, p_image_info: &irgba, p_buffer_info: null(), p_texel_buffer_view: null() },
            VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 2, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLER, p_image_info: &ismp, p_buffer_info: null(), p_texel_buffer_view: null() },
            VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 3, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, p_image_info: null(), p_buffer_info: &bu, p_texel_buffer_view: null() },
            VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 4, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, p_image_info: null(), p_buffer_info: &bo, p_texel_buffer_view: null() },
        ];
        vk_update_descriptor_sets(dev, 5, ws.as_ptr(), 0, null());
        let sm = make_sm(dev, &spv);
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_compute_pipelines(
                dev, 0, 1,
                &VkComputePipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, p_next: null(), flags: 0,
                    stage: VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_COMPUTE_BIT, module: sm, p_name: c"main".as_ptr(), p_specialization_info: null() },
                    layout: pl, base_pipeline_handle: 0, base_pipeline_index: -1,
                },
                null(), &mut pipe,
            ),
            VK_SUCCESS
        );
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_copy_buffer_to_image(
            cmd, up, r8, 7, 1,
            &VkBufferImageCopy {
                buffer_offset: 0, buffer_row_length: 0, buffer_image_height: 0,
                image_subresource: VkImageSubresourceLayers { aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT, mip_level: 0, base_array_layer: 0, layer_count: 1 },
                image_offset: VkOffset3D::default(),
                image_extent: VkExtent3D { width: tw, height: th, depth: 1 },
            },
        );
        vk_cmd_pipeline_barrier(cmd, 0, 0, 0, 0, null(), 0, null(), 0, null());
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, null());
        vk_cmd_dispatch(cmd, 1, 1, 1);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        let out = read_mem_f32(dev, omem, 16);
        eprintln!(
            "SPARSE_PROBE tw={tw} th={th} mapped={:?} boundary={:?} unmapped_r8={:?} unmapped_rgba={:?}",
            &out[0..4], &out[4..8], &out[8..12], &out[12..16]
        );
        assert!((out[0] - 1.0).abs() < 0.01);
        assert!((out[4] - 0.5).abs() < 0.02 && (out[7] - 1.0).abs() < 0.01);
        assert!((out[8] - 0.0).abs() < 0.01 && (out[11] - 1.0).abs() < 0.01);
        assert!(out[12..16].iter().all(|&v| v.abs() < 0.01));
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_ycbcr_nv12_i420_p010_packed_and_disjoint() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("ycbcr");
    let cs_spv = wgsl_to_spirv(
        r#"
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(1, 1, 1)
fn main() {
    out[0] = textureSampleLevel(tex, smp, vec2<f32>(0.125, 0.25), 0.0);
    out[1] = textureSampleLevel(tex, smp, vec2<f32>(0.375, 0.25), 0.0);
}
"#,
        naga::ShaderStage::Compute,
        "main",
    );
    let vs_spv = wgsl_to_spirv(
        r#"
@vertex fn main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4<f32>(pos[vi], 0.0, 1.0);
}
"#,
        naga::ShaderStage::Vertex,
        "main",
    );
    let fs_spv = wgsl_to_spirv(
        r#"
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;
@fragment fn main() -> @location(0) vec4<f32> {
    return textureSampleLevel(tex, smp, vec2<f32>(0.5, 0.5), 0.0);
}
"#,
        naga::ShaderStage::Fragment,
        "main",
    );
    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_KHR_sampler_ycbcr_conversion".as_ptr()]);

        let sample_ycbcr = |fmt: u32,
                            model: u32,
                            range: u32,
                            disjoint: bool,
                            planes: &[&[u8]]|
         -> Vec<f32> {
            let mut conv = 0u64;
                let yci = VkSamplerYcbcrConversionCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_CREATE_INFO,
                        p_next: null(),
                        format: fmt,
                        ycbcr_model: model,
                        ycbcr_range: range,
                        components: VkComponentMapping { r: 0, g: 0, b: 0, a: 0 },
                        x_chroma_offset: 1,
                        y_chroma_offset: 1,
                        chroma_filter: 0,
                        force_explicit_reconstruction: 0,
                    };
                assert_eq!(
                    vk_create_sampler_ycbcr_conversion(
                        dev,
                        &yci as *const _ as *const c_void,
                        null(),
                        &mut conv,
                    ),
                    VK_SUCCESS
                );
            let mut img = 0u64;
            assert_eq!(
                vk_create_image(
                    dev,
                    &VkImageCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
                        p_next: null(),
                        flags: if disjoint { VK_IMAGE_CREATE_DISJOINT_BIT } else { 0 },
                        image_type: 1,
                        format: fmt,
                        extent: VkExtent3D { width: 4, height: 4, depth: 1 },
                        mip_levels: 1,
                        array_layers: 1,
                        samples: 1,
                        tiling: VK_IMAGE_TILING_OPTIMAL,
                        usage: VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
                        sharing_mode: 0,
                        queue_family_index_count: 0,
                        p_queue_family_indices: null(),
                        initial_layout: 0,
                    },
                    null(),
                    &mut img,
                ),
                VK_SUCCESS
            );
            let aspects = [
                VK_IMAGE_ASPECT_PLANE_0_BIT,
                VK_IMAGE_ASPECT_PLANE_1_BIT,
                VK_IMAGE_ASPECT_PLANE_2_BIT,
            ];
            if disjoint {
                for (pi, &asp) in aspects.iter().take(planes.len()).enumerate() {
                    let pinfo = VkImagePlaneMemoryRequirementsInfo {
                        s_type: VK_STRUCTURE_TYPE_IMAGE_PLANE_MEMORY_REQUIREMENTS_INFO,
                        p_next: null(),
                        plane_aspect: asp,
                    };
                    let mut req2 = VkMemoryRequirements2 {
                        s_type: 1_000_146_003,
                        p_next: null_mut(),
                        memory_requirements: VkMemoryRequirements { size: 0, alignment: 0, memory_type_bits: 0 },
                    };
                    vk_get_image_memory_requirements2(
                        dev,
                        &VkImageMemoryRequirementsInfo2 {
                            s_type: 1_000_146_001,
                            p_next: (&pinfo as *const _ as *const c_void),
                            image: img,
                        },
                        &mut req2,
                    );
                    assert!(req2.memory_requirements.size > 0, "plane {pi}");
                    let mut mem = 0u64;
                    assert_eq!(
                        vk_allocate_memory(
                            dev,
                            &VkMemoryAllocateInfo {
                                s_type: 5, p_next: null(),
                                allocation_size: req2.memory_requirements.size,
                                memory_type_index: 2,
                            },
                            null(), &mut mem,
                        ),
                        VK_SUCCESS
                    );
                    let bp = VkBindImagePlaneMemoryInfo {
                        s_type: VK_STRUCTURE_TYPE_BIND_IMAGE_PLANE_MEMORY_INFO,
                        p_next: null(),
                        plane_aspect: asp,
                    };
                    assert_eq!(
                        vk_bind_image_memory2(
                            dev, 1,
                            &VkBindImageMemoryInfo {
                                s_type: 1_000_157_001,
                                p_next: (&bp as *const _ as *const c_void),
                                image: img, memory: mem, memory_offset: 0,
                            },
                        ),
                        VK_SUCCESS
                    );
                }
            } else {
                let mut req = VkMemoryRequirements { size: 0, alignment: 0, memory_type_bits: 0 };
                vk_get_image_memory_requirements(dev, img, &mut req);
                let mut mem = 0u64;
                assert_eq!(
                    vk_allocate_memory(
                        dev,
                        &VkMemoryAllocateInfo { s_type: 5, p_next: null(), allocation_size: req.size, memory_type_index: 2 },
                        null(), &mut mem,
                    ),
                    VK_SUCCESS
                );
                assert_eq!(vk_bind_image_memory(dev, img, mem, 0), VK_SUCCESS);
            }
            let cinfo = VkSamplerYcbcrConversionInfo {
                s_type: VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_INFO,
                p_next: null(),
                conversion: conv,
            };
            let mut view = 0u64;
            assert_eq!(
                vk_create_image_view(
                    dev,
                    &VkImageViewCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
                        p_next: (&cinfo as *const _ as *const c_void),
                        flags: 0, image: img, view_type: 1, format: fmt,
                        components: VkComponentMapping { r: 0, g: 0, b: 0, a: 0 },
                        subresource_range: VkImageSubresourceRange {
                            aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                            base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1,
                        },
                    },
                    null(), &mut view,
                ),
                VK_SUCCESS
            );
            let mut smp = 0u64;
            assert_eq!(
                vk_create_sampler(
                    dev,
                    &VkSamplerCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
                        p_next: (&cinfo as *const _ as *const c_void),
                        flags: 0, mag_filter: 0, min_filter: 0, mipmap_mode: 0,
                        address_mode_u: 2, address_mode_v: 2, address_mode_w: 2,
                        mip_lod_bias: 0.0, anisotropy_enable: 0, max_anisotropy: 1.0,
                        compare_enable: 0, compare_op: 0, min_lod: 0.0, max_lod: 0.0,
                        border_color: 0, unnormalized_coordinates: 0,
                    },
                    null(), &mut smp,
                ),
                VK_SUCCESS
            );
            let (ob, omem) = alloc_host_buffer(dev, 64, 0x20);
            let dsl = make_dsl(
                dev,
                &[
                    VkDescriptorSetLayoutBinding { binding: 0, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, descriptor_count: 1, stage_flags: 0x30, p_immutable_samplers: null() },
                    VkDescriptorSetLayoutBinding { binding: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLER, descriptor_count: 1, stage_flags: 0x30, p_immutable_samplers: null() },
                    VkDescriptorSetLayoutBinding { binding: 2, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptor_count: 1, stage_flags: 0x20, p_immutable_samplers: null() },
                ],
                null(),
            );
            let pl = make_pl(dev, &[dsl], 0);
            let set = alloc_set(dev, dsl);
            let ii = VkDescriptorImageInfo { sampler: 0, image_view: view, image_layout: 5 };
            let si = VkDescriptorImageInfo { sampler: smp, image_view: 0, image_layout: 5 };
            let bo = VkDescriptorBufferInfo { buffer: ob, offset: 0, range: 32 };
            vk_update_descriptor_sets(
                dev, 3,
                [
                    VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 0, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, p_image_info: &ii, p_buffer_info: null(), p_texel_buffer_view: null() },
                    VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 1, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLER, p_image_info: &si, p_buffer_info: null(), p_texel_buffer_view: null() },
                    VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 2, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, p_image_info: null(), p_buffer_info: &bo, p_texel_buffer_view: null() },
                ].as_ptr(),
                0, null(),
            );
            let sm = make_sm(dev, &cs_spv);
            let mut pipe = 0u64;
            assert_eq!(
                vk_create_compute_pipelines(
                    dev, 0, 1,
                    &VkComputePipelineCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, p_next: null(), flags: 0,
                        stage: VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_COMPUTE_BIT, module: sm, p_name: c"main".as_ptr(), p_specialization_info: null() },
                        layout: pl, base_pipeline_handle: 0, base_pipeline_index: -1,
                    },
                    null(), &mut pipe,
                ),
                VK_SUCCESS
            );
            let (_cp, cmd) = new_cmd(dev);
            assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
            for (pi, data) in planes.iter().enumerate() {
                let (up, umem) = alloc_host_buffer(dev, (data.len() as u64).max(4), 0x01);
                write_mem(dev, umem, 0, data);
                let (pw, ph) = if planes.len() == 1 || pi == 0 { (4, 4) } else { (2, 2) };
                let asp = if planes.len() == 1 { VK_IMAGE_ASPECT_COLOR_BIT } else { aspects[pi] };
                vk_cmd_copy_buffer_to_image(
                    cmd, up, img, 7, 1,
                    &VkBufferImageCopy {
                        buffer_offset: 0, buffer_row_length: 0, buffer_image_height: 0,
                        image_subresource: VkImageSubresourceLayers { aspect_mask: asp, mip_level: 0, base_array_layer: 0, layer_count: 1 },
                        image_offset: VkOffset3D::default(),
                        image_extent: VkExtent3D { width: pw, height: ph, depth: 1 },
                    },
                );
            }
            vk_cmd_pipeline_barrier(cmd, 0, 0, 0, 0, null(), 0, null(), 0, null());
            vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
            vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, null());
            vk_cmd_dispatch(cmd, 1, 1, 1);
            assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
            submit_one_and_wait(dev, queue, cmd);
            let out = read_mem_f32(dev, omem, 8);

            // Also verify sampling inside a dynamic render pass (pause/resume path) on NV12 disjoint.
            if disjoint && fmt == VK_FORMAT_G8_B8R8_2PLANE_420_UNORM {
                let rdsl = make_dsl(
                    dev,
                    &[
                        VkDescriptorSetLayoutBinding { binding: 0, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_FRAGMENT_BIT, p_immutable_samplers: null() },
                        VkDescriptorSetLayoutBinding { binding: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLER, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_FRAGMENT_BIT, p_immutable_samplers: null() },
                    ],
                    null(),
                );
                let rpl = make_pl(dev, &[rdsl], 0);
                let rset = alloc_set(dev, rdsl);
                vk_update_descriptor_sets(
                    dev, 2,
                    [
                        VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: rset, dst_binding: 0, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, p_image_info: &ii, p_buffer_info: null(), p_texel_buffer_view: null() },
                        VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: rset, dst_binding: 1, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLER, p_image_info: &si, p_buffer_info: null(), p_texel_buffer_view: null() },
                    ].as_ptr(),
                    0, null(),
                );
                let vsm = make_sm(dev, &vs_spv);
                let fsm = make_sm(dev, &fs_spv);
                let cfmt = 37u32;
                let dr = VkPipelineRenderingCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
                    p_next: null(), view_mask: 0, color_attachment_count: 1,
                    p_color_attachment_formats: &cfmt, depth_attachment_format: 0, stencil_attachment_format: 0,
                };
                let sts = [
                    VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_VERTEX_BIT, module: vsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
                    VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_FRAGMENT_BIT, module: fsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
                ];
                let mut rpipe = 0u64;
                assert_eq!(
                    vk_create_graphics_pipelines(
                        dev, 0, 1,
                        &VkGraphicsPipelineCreateInfo {
                            s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                            p_next: (&dr as *const _ as *const c_void), flags: 0, stage_count: 2, p_stages: sts.as_ptr(),
                            p_vertex_input_state: null(), p_input_assembly_state: null(), p_tessellation_state: null(),
                            p_viewport_state: null(), p_rasterization_state: null(), p_multisample_state: null(),
                            p_depth_stencil_state: null(), p_color_blend_state: null(), p_dynamic_state: null(),
                            layout: rpl, render_pass: 0, subpass: 0, base_pipeline_handle: 0, base_pipeline_index: -1,
                        },
                        null(), &mut rpipe,
                    ),
                    VK_SUCCESS
                );
                // Re-upload plane 0 inside command buffer before render pass so resolve runs inside render pass.
                let (up, umem) = alloc_host_buffer(dev, 16, 0x01);
                write_mem(dev, umem, 0, planes[0]);
                let (rt, rtv) = make_simple_render_target(dev, 4, 4);
                let (_cp2, rcmd) = new_cmd(dev);
                assert_eq!(vk_begin_command_buffer(rcmd, null()), VK_SUCCESS);
                vk_cmd_copy_buffer_to_image(
                    rcmd, up, img, 7, 1,
                    &VkBufferImageCopy {
                        buffer_offset: 0, buffer_row_length: 0, buffer_image_height: 0,
                        image_subresource: VkImageSubresourceLayers { aspect_mask: VK_IMAGE_ASPECT_PLANE_0_BIT, mip_level: 0, base_array_layer: 0, layer_count: 1 },
                        image_offset: VkOffset3D::default(),
                        image_extent: VkExtent3D { width: 4, height: 4, depth: 1 },
                    },
                );
                let att = VkRenderingAttachmentInfo {
                    s_type: 0, p_next: null(), image_view: rtv, image_layout: 2,
                    resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
                    load_op: 1, store_op: 0,
                    clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
                };
                vk_cmd_begin_rendering(
                    rcmd,
                    &VkRenderingInfo {
                        s_type: 0, p_next: null(), flags: 0,
                        render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 4, height: 4 } },
                        layer_count: 1, view_mask: 0, color_attachment_count: 1,
                        p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
                    },
                );
                vk_cmd_bind_pipeline(rcmd, VK_PIPELINE_BIND_POINT_GRAPHICS, rpipe);
                vk_cmd_bind_descriptor_sets(rcmd, VK_PIPELINE_BIND_POINT_GRAPHICS, rpl, 0, 1, &rset, 0, null());
                vk_cmd_draw(rcmd, 3, 1, 0, 0);
                vk_cmd_end_rendering(rcmd);
                assert_eq!(vk_end_command_buffer(rcmd), VK_SUCCESS);
                submit_one_and_wait(dev, queue, rcmd);
                let px = readback_pixel_rgba8(dev, queue, rt, 4, 4, 2, 2);
                assert!(px[0] > 250 && px[1] < 5 && px[2] < 5, "render-pass YCbCr red got {px:?}");
            }
            out
        };

        let near = |a: &[f32], b: [f32; 4], tol: f32, label: &str| {
            for i in 0..4 {
                assert!((a[i] - b[i]).abs() <= tol, "{label}: got {:?}, want {b:?}", &a[0..4]);
            }
        };
        // NV12 BT.709 narrow white (Y=235, Cb=128, Cr=128).
        near(
            &sample_ycbcr(VK_FORMAT_G8_B8R8_2PLANE_420_UNORM, 2, 1, false, &[&[235; 16], &[128; 8]]),
            [1.0, 1.0, 1.0, 1.0], 0.02, "nv12-709-white",
        );
        // NV12 BT.709 narrow red (Y=63, Cb=102, Cr=240), disjoint + render pass.
        near(
            &sample_ycbcr(VK_FORMAT_G8_B8R8_2PLANE_420_UNORM, 2, 1, true, &[&[63; 16], &[102, 240, 102, 240, 102, 240, 102, 240]]),
            [1.0, 0.0, 0.0, 1.0], 0.03, "nv12-709-red-disjoint",
        );
        // NV12 BT.709 full white (Y=255, Cb=128, Cr=128).
        near(
            &sample_ycbcr(VK_FORMAT_G8_B8R8_2PLANE_420_UNORM, 2, 0, false, &[&[255; 16], &[128; 8]]),
            [1.0, 1.0, 1.0, 1.0], 0.02, "nv12-709-full-white",
        );
        // I420 BT.601 narrow green (Y=145, Cb=54, Cr=34).
        near(
            &sample_ycbcr(VK_FORMAT_G8_B8_R8_3PLANE_420_UNORM, 3, 1, false, &[&[145; 16], &[54; 4], &[34; 4]]),
            [0.0, 1.0, 0.0, 1.0], 0.03, "i420-601-green",
        );
        // P010 BT.709 narrow white (Y=940<<6, Cb=Cr=512<<6).
        let py: Vec<u8> = [940u16 << 6; 16].iter().flat_map(|v| v.to_le_bytes()).collect();
        let puv: Vec<u8> = [512u16 << 6; 8].iter().flat_map(|v| v.to_le_bytes()).collect();
        near(
            &sample_ycbcr(VK_FORMAT_G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16, 2, 1, false, &[&py, &puv]),
            [1.0, 1.0, 1.0, 1.0], 0.02, "p010-709-white",
        );
        // Packed G8B8G8R8_422 (YUYV): pixel 0 white (Y=235), pixel 1 black (Y=16).
        let mut yuyv = Vec::new();
        for _ in 0..8 {
            yuyv.extend_from_slice(&[235, 128, 16, 128]);
        }
        let packed = sample_ycbcr(VK_FORMAT_G8B8G8R8_422_UNORM, 2, 1, false, &[&yuyv]);
        near(&packed[0..4], [1.0, 1.0, 1.0, 1.0], 0.02, "yuyv-p0-white");
        near(&packed[4..8], [0.0, 0.0, 0.0, 1.0], 0.02, "yuyv-p1-black");

        // Linear NV12 subresource layout query + host-visible mapping.
        let mut limg = 0u64;
        assert_eq!(
            vk_create_image(
                dev,
                &VkImageCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, p_next: null(), flags: 0,
                    image_type: 1, format: VK_FORMAT_G8_B8R8_2PLANE_420_UNORM,
                    extent: VkExtent3D { width: 4, height: 4, depth: 1 },
                    mip_levels: 1, array_layers: 1, samples: 1,
                    tiling: VK_IMAGE_TILING_LINEAR,
                    usage: VK_IMAGE_USAGE_SAMPLED_BIT,
                    sharing_mode: 0, queue_family_index_count: 0, p_queue_family_indices: null(), initial_layout: 0,
                },
                null(), &mut limg,
            ),
            VK_SUCCESS
        );
        let mut lay0 = std::mem::zeroed::<VkSubresourceLayout>();
        let mut lay1 = std::mem::zeroed::<VkSubresourceLayout>();
        vk_get_image_subresource_layout(dev, limg, &VkImageSubresource { aspect_mask: VK_IMAGE_ASPECT_PLANE_0_BIT, mip_level: 0, array_layer: 0 }, &mut lay0);
        vk_get_image_subresource_layout(dev, limg, &VkImageSubresource { aspect_mask: VK_IMAGE_ASPECT_PLANE_1_BIT, mip_level: 0, array_layer: 0 }, &mut lay1);
        assert!(lay0.row_pitch >= 4 && lay1.offset >= lay0.size && lay1.row_pitch >= 4);

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

/// SPIR-V 1.5 mesh shader (LocalSize 512 1 1) reading PushConstant { vec4 color; }
/// and emitting a fullscreen triangle with @location(0) vec4 color.
fn mesh_push_512_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0500, 0, 80, 0];
    spv_push(&mut w, 17, &[5283]); // MeshShadingEXT
    spv_push(&mut w, 10, &spv_str("SPV_EXT_mesh_shader"));
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![5365, 30];
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 50, 55, 60]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[30, 17, 512, 1, 1]); // LocalSize 512 1 1
    spv_push(&mut w, 16, &[30, 5298]); // OutputTrianglesEXT
    spv_push(&mut w, 16, &[30, 26, 3]); // OutputVertices 3
    spv_push(&mut w, 16, &[30, 5270, 1]); // OutputPrimitivesEXT 1
    spv_push(&mut w, 72, &[10, 0, 11, 0]); // BuiltIn Position
    spv_push(&mut w, 71, &[10, 2]); // Block
    spv_push(&mut w, 71, &[21, 11, 5296]); // PrimitiveTriangleIndicesEXT
    spv_push(&mut w, 71, &[50, 30, 0]); // Location 0 (out color[3])
    spv_push(&mut w, 71, &[52, 2]); // Block (push constant struct)
    spv_push(&mut w, 72, &[52, 0, 35, 0]); // Offset 0
    spv_push(&mut w, 71, &[60, 11, 29]); // BuiltIn LocalInvocationIndex
    spv_push(&mut w, 19, &[1]); // void
    spv_push(&mut w, 20, &[61]); // bool
    spv_push(&mut w, 33, &[2, 1]); // fn()
    spv_push(&mut w, 21, &[3, 32, 0]); // u32
    spv_push(&mut w, 22, &[4, 32]); // f32
    spv_push(&mut w, 23, &[5, 4, 4]); // vec4
    spv_push(&mut w, 23, &[6, 3, 3]); // uvec3
    spv_push(&mut w, 43, &[3, 7, 0]);
    spv_push(&mut w, 43, &[3, 8, 1]);
    spv_push(&mut w, 43, &[3, 9, 2]);
    spv_push(&mut w, 43, &[3, 15, 3]);
    spv_push(&mut w, 43, &[4, 16, (-1.0f32).to_bits()]);
    spv_push(&mut w, 43, &[4, 17, 3.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 18, 0.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 19, 1.0f32.to_bits()]);
    spv_push(&mut w, 44, &[5, 40, 16, 16, 18, 19]);
    spv_push(&mut w, 44, &[5, 41, 17, 16, 18, 19]);
    spv_push(&mut w, 44, &[5, 42, 16, 17, 18, 19]);
    spv_push(&mut w, 44, &[6, 43, 7, 8, 9]);
    spv_push(&mut w, 30, &[10, 5]);
    spv_push(&mut w, 28, &[11, 10, 15]);
    spv_push(&mut w, 32, &[12, 3, 11]);
    spv_push(&mut w, 32, &[13, 3, 5]);
    spv_push(&mut w, 28, &[22, 6, 8]);
    spv_push(&mut w, 32, &[23, 3, 22]);
    spv_push(&mut w, 32, &[24, 3, 6]);
    spv_push(&mut w, 28, &[48, 5, 15]); // array<vec4, 3>
    spv_push(&mut w, 32, &[49, 3, 48]); // ptr Output array<vec4, 3>
    spv_push(&mut w, 30, &[52, 5]); // struct { vec4 }
    spv_push(&mut w, 32, &[53, 9, 52]); // ptr PushConstant struct
    spv_push(&mut w, 32, &[54, 9, 5]); // ptr PushConstant vec4
    spv_push(&mut w, 32, &[59, 1, 3]); // ptr Input u32
    spv_push(&mut w, 59, &[12, 20, 3]);
    spv_push(&mut w, 59, &[23, 21, 3]);
    spv_push(&mut w, 59, &[49, 50, 3]);
    spv_push(&mut w, 59, &[53, 55, 9]);
    spv_push(&mut w, 59, &[59, 60, 1]);
    spv_push(&mut w, 54, &[1, 30, 0, 2]);
    spv_push(&mut w, 248, &[31]);
    spv_push(&mut w, 5295, &[15, 8]); // SetMeshOutputsEXT(3, 1)
    spv_push(&mut w, 61, &[3, 62, 60]); // lid
    spv_push(&mut w, 170, &[61, 63, 62, 7]); // lid == 0
    spv_push(&mut w, 247, &[65, 0]);
    spv_push(&mut w, 250, &[63, 64, 65]);
    spv_push(&mut w, 248, &[64]);
    spv_push(&mut w, 65, &[54, 66, 55, 7]);
    spv_push(&mut w, 61, &[5, 67, 66]); // color
    spv_push(&mut w, 65, &[13, 44, 20, 7, 7]);
    spv_push(&mut w, 62, &[44, 40]);
    spv_push(&mut w, 65, &[13, 45, 20, 8, 7]);
    spv_push(&mut w, 62, &[45, 41]);
    spv_push(&mut w, 65, &[13, 46, 20, 9, 7]);
    spv_push(&mut w, 62, &[46, 42]);
    spv_push(&mut w, 65, &[13, 68, 50, 7]);
    spv_push(&mut w, 62, &[68, 67]);
    spv_push(&mut w, 65, &[13, 69, 50, 8]);
    spv_push(&mut w, 62, &[69, 67]);
    spv_push(&mut w, 65, &[13, 70, 50, 9]);
    spv_push(&mut w, 62, &[70, 67]);
    spv_push(&mut w, 65, &[24, 47, 21, 7]);
    spv_push(&mut w, 62, &[47, 43]);
    spv_push(&mut w, 249, &[65]);
    spv_push(&mut w, 248, &[65]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_mesh_shader_push_constants_and_512_threads() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("mesh-pc-512");
    let ms_spv = mesh_push_512_spirv();
    let fs_spv = wgsl_to_spirv(
        "@fragment fn main(@location(0) c: vec4<f32>) -> @location(0) vec4<f32> { return c; }",
        naga::ShaderStage::Fragment,
        "main",
    );
    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_EXT_mesh_shader".as_ptr()]);
        let ms_sm = make_sm(dev, &ms_spv);
        let fs_sm = make_sm(dev, &fs_spv);
        let pl = make_pl(dev, &[], 16);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, p_next: null(), view_mask: 0,
            color_attachment_count: 1, p_color_attachment_formats: &fmt, depth_attachment_format: 0, stencil_attachment_format: 0,
        };
        let stages = [
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_MESH_BIT_EXT, module: ms_sm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_FRAGMENT_BIT, module: fs_sm, p_name: c"main".as_ptr(), p_specialization_info: null() },
        ];
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev, 0, 1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: (&dr as *const _ as *const c_void), flags: 0, stage_count: 2, p_stages: stages.as_ptr(),
                    p_vertex_input_state: null(), p_input_assembly_state: null(), p_tessellation_state: null(),
                    p_viewport_state: null(), p_rasterization_state: null(), p_multisample_state: null(),
                    p_depth_stencil_state: null(), p_color_blend_state: null(), p_dynamic_state: null(),
                    layout: pl, render_pass: 0, subpass: 0, base_pipeline_handle: 0, base_pipeline_index: -1,
                },
                null(), &mut pipe,
            ),
            VK_SUCCESS
        );
        let (img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let att = VkRenderingAttachmentInfo {
            s_type: 0, p_next: null(), image_view: view, image_layout: 2,
            resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
            load_op: 1, store_op: 0,
            clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
        };
        vk_cmd_begin_rendering(
            cmd,
            &VkRenderingInfo {
                s_type: 0, p_next: null(), flags: 0,
                render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 8, height: 8 } },
                layer_count: 1, view_mask: 0, color_attachment_count: 1,
                p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
            },
        );
        let green = [0.0f32, 1.0, 0.0, 1.0];
        vk_cmd_push_constants(cmd, pl, VK_SHADER_STAGE_MESH_BIT_EXT, 0, 16, green.as_ptr().cast());
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
        vk_cmd_draw_mesh_tasks_ext(cmd, 1, 1, 1);
        vk_cmd_end_rendering(cmd);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        assert_eq!(readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4), [0, 255, 0, 255]);
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

pub(super) fn geom_vs_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 30, 0];
    spv_push(&mut w, 17, &[1]); // Shader
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![0, 10]; // Vertex
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 71, &[20, 30, 0]); // Location 0
    spv_push(&mut w, 71, &[21, 11, 0]); // BuiltIn Position
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 32, &[5, 1, 4]); // Input vec4
    spv_push(&mut w, 32, &[6, 3, 4]); // Output vec4
    spv_push(&mut w, 59, &[5, 20, 1]);
    spv_push(&mut w, 59, &[6, 21, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[11]);
    spv_push(&mut w, 61, &[4, 12, 20]);
    spv_push(&mut w, 62, &[21, 12]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

pub(super) fn geom_gs_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 40, 0];
    spv_push(&mut w, 17, &[2]); // Geometry
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![3, 10]; // Geometry
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 22]); // InputTriangles (Triangles)
    spv_push(&mut w, 16, &[10, 29]); // OutputTriangleStrip
    spv_push(&mut w, 16, &[10, 26, 3]); // OutputVertices 3
    spv_push(&mut w, 16, &[10, 0, 1]); // Invocations 1
    spv_push(&mut w, 71, &[20, 11, 0]); // BuiltIn Position (in vec4[3])
    spv_push(&mut w, 71, &[21, 11, 0]); // BuiltIn Position (out vec4)
    spv_push(&mut w, 71, &[22, 30, 0]); // Location 0 (out vec4)
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 21, &[5, 32, 0]);
    spv_push(&mut w, 43, &[5, 6, 0]);
    spv_push(&mut w, 43, &[5, 7, 1]);
    spv_push(&mut w, 43, &[5, 8, 2]);
    spv_push(&mut w, 43, &[5, 9, 3]);
    spv_push(&mut w, 43, &[3, 12, 0.0f32.to_bits()]);
    spv_push(&mut w, 43, &[3, 13, 1.0f32.to_bits()]);
    spv_push(&mut w, 44, &[4, 14, 12, 13, 12, 13]); // (0, 1, 0, 1)
    spv_push(&mut w, 28, &[15, 4, 9]); // array<vec4, 3>
    spv_push(&mut w, 32, &[16, 1, 15]);
    spv_push(&mut w, 32, &[17, 1, 4]);
    spv_push(&mut w, 32, &[18, 3, 4]);
    spv_push(&mut w, 59, &[16, 20, 1]);
    spv_push(&mut w, 59, &[18, 21, 3]);
    spv_push(&mut w, 59, &[18, 22, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[25]);
    for (k, cid) in [(0u32, 6u32), (1, 7), (2, 8)] {
        let p = 26 + k * 2;
        spv_push(&mut w, 65, &[17, p, 20, cid]);
        spv_push(&mut w, 61, &[4, p + 1, p]);
        spv_push(&mut w, 62, &[21, p + 1]);
        spv_push(&mut w, 62, &[22, 14]);
        spv_push(&mut w, 218, &[]); // EmitVertex
    }
    spv_push(&mut w, 219, &[]); // EndPrimitive
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

pub(super) fn geom_fs_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 30, 0];
    spv_push(&mut w, 17, &[1]);
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![4, 10]; // Fragment
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 7]); // OriginUpperLeft
    spv_push(&mut w, 71, &[20, 30, 0]);
    spv_push(&mut w, 71, &[21, 30, 0]);
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 32, &[5, 1, 4]);
    spv_push(&mut w, 32, &[6, 3, 4]);
    spv_push(&mut w, 59, &[5, 20, 1]);
    spv_push(&mut w, 59, &[6, 21, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[11]);
    spv_push(&mut w, 61, &[4, 12, 20]);
    spv_push(&mut w, 62, &[21, 12]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_geometry_shader_pipeline() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("geom");
    let vs = geom_vs_spirv();
    let gs = geom_gs_spirv();
    let fs = geom_fs_spirv();
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let vsm = make_sm(dev, &vs);
        let gsm = make_sm(dev, &gs);
        let fsm = make_sm(dev, &fs);
        let pl = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, p_next: null(), view_mask: 0,
            color_attachment_count: 1, p_color_attachment_formats: &fmt, depth_attachment_format: 0, stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription { binding: 0, stride: 16, input_rate: 0 };
        let va_desc = VkVertexInputAttributeDescription { location: 0, binding: 0, format: 109, offset: 0 };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19, p_next: null(), flags: 0,
            vertex_binding_description_count: 1, p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1, p_vertex_attribute_descriptions: &va_desc,
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo { s_type: 20, p_next: null(), flags: 0, topology: 3, primitive_restart_enable: 0 };
        let stages = [
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_VERTEX_BIT, module: vsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_GEOMETRY_BIT, module: gsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_FRAGMENT_BIT, module: fsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
        ];
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev, 0, 1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: (&dr as *const _ as *const c_void), flags: 0, stage_count: 3, p_stages: stages.as_ptr(),
                    p_vertex_input_state: &vi, p_input_assembly_state: &ia, p_tessellation_state: null(),
                    p_viewport_state: null(), p_rasterization_state: null(), p_multisample_state: null(),
                    p_depth_stencil_state: null(), p_color_blend_state: null(), p_dynamic_state: null(),
                    layout: pl, render_pass: 0, subpass: 0, base_pipeline_handle: 0, base_pipeline_index: -1,
                },
                null(), &mut pipe,
            ),
            VK_SUCCESS
        );
        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [3.0, -1.0, 0.0, 1.0],
            [-1.0, 3.0, 0.0, 1.0],
        ];
        let (vb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(dev, queue, vb, std::slice::from_raw_parts(verts.as_ptr() as *const u8, 48));
        let (img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let att = VkRenderingAttachmentInfo {
            s_type: 0, p_next: null(), image_view: view, image_layout: 2,
            resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
            load_op: 1, store_op: 0,
            clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
        };
        vk_cmd_begin_rendering(
            cmd,
            &VkRenderingInfo {
                s_type: 0, p_next: null(), flags: 0,
                render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 8, height: 8 } },
                layer_count: 1, view_mask: 0, color_attachment_count: 1,
                p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
            },
        );
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_rendering(cmd);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        assert_eq!(readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4), [0, 255, 0, 255]);
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

pub(super) fn tess_tcs_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 50, 0];
    spv_push(&mut w, 17, &[3]); // Tessellation
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![1, 10]; // TessellationControl
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22, 23, 24]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 26, 3]); // OutputVertices 3
    spv_push(&mut w, 71, &[20, 11, 0]); // BuiltIn Position in vec4[3]
    spv_push(&mut w, 71, &[21, 11, 0]); // BuiltIn Position out vec4[3]
    spv_push(&mut w, 71, &[22, 11, 8]); // BuiltIn InvocationId
    spv_push(&mut w, 71, &[23, 15]); // Patch
    spv_push(&mut w, 71, &[23, 11, 11]); // TessLevelOuter
    spv_push(&mut w, 71, &[24, 15]); // Patch
    spv_push(&mut w, 71, &[24, 11, 12]); // TessLevelInner
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 21, &[5, 32, 1]); // i32
    spv_push(&mut w, 43, &[5, 6, 3]);
    spv_push(&mut w, 43, &[5, 7, 4]);
    spv_push(&mut w, 43, &[5, 8, 2]);
    spv_push(&mut w, 43, &[3, 9, 2.0f32.to_bits()]);
    spv_push(&mut w, 28, &[11, 4, 6]); // vec4[3]
    spv_push(&mut w, 28, &[12, 3, 7]); // f32[4]
    spv_push(&mut w, 28, &[13, 3, 8]); // f32[2]
    spv_push(&mut w, 32, &[14, 1, 11]);
    spv_push(&mut w, 32, &[15, 3, 11]);
    spv_push(&mut w, 32, &[16, 1, 4]);
    spv_push(&mut w, 32, &[17, 3, 4]);
    spv_push(&mut w, 32, &[18, 1, 5]);
    spv_push(&mut w, 32, &[25, 3, 12]);
    spv_push(&mut w, 32, &[26, 3, 13]);
    spv_push(&mut w, 59, &[14, 20, 1]);
    spv_push(&mut w, 59, &[15, 21, 3]);
    spv_push(&mut w, 59, &[18, 22, 1]);
    spv_push(&mut w, 59, &[25, 23, 3]);
    spv_push(&mut w, 59, &[26, 24, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 22]); // iid
    spv_push(&mut w, 65, &[16, 32, 20, 31]);
    spv_push(&mut w, 61, &[4, 33, 32]);
    spv_push(&mut w, 65, &[17, 34, 21, 31]);
    spv_push(&mut w, 62, &[34, 33]);
    spv_push(&mut w, 80, &[12, 35, 9, 9, 9, 9]);
    spv_push(&mut w, 80, &[13, 36, 9, 9]);
    spv_push(&mut w, 62, &[23, 35]);
    spv_push(&mut w, 62, &[24, 36]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

pub(super) fn tess_tes_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 60, 0];
    spv_push(&mut w, 17, &[3]); // Tessellation
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![2, 10]; // TessellationEvaluation
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 22]); // Triangles
    spv_push(&mut w, 16, &[10, 1]); // SpacingEqual
    spv_push(&mut w, 16, &[10, 5]); // VertexOrderCcw
    spv_push(&mut w, 71, &[20, 11, 0]); // BuiltIn Position in vec4[3]
    spv_push(&mut w, 71, &[21, 11, 13]); // BuiltIn TessCoord
    spv_push(&mut w, 71, &[22, 11, 0]); // BuiltIn Position out vec4
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 23, &[5, 3, 3]);
    spv_push(&mut w, 21, &[6, 32, 0]);
    spv_push(&mut w, 43, &[6, 7, 0]);
    spv_push(&mut w, 43, &[6, 8, 1]);
    spv_push(&mut w, 43, &[6, 9, 2]);
    spv_push(&mut w, 43, &[6, 11, 3]);
    spv_push(&mut w, 28, &[12, 4, 11]); // vec4[3]
    spv_push(&mut w, 32, &[13, 1, 12]);
    spv_push(&mut w, 32, &[14, 1, 4]);
    spv_push(&mut w, 32, &[15, 1, 5]);
    spv_push(&mut w, 32, &[16, 3, 4]);
    spv_push(&mut w, 59, &[13, 20, 1]);
    spv_push(&mut w, 59, &[15, 21, 1]);
    spv_push(&mut w, 59, &[16, 22, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 21]); // tc
    spv_push(&mut w, 81, &[3, 32, 31, 0]);
    spv_push(&mut w, 81, &[3, 33, 31, 1]);
    spv_push(&mut w, 81, &[3, 34, 31, 2]);
    spv_push(&mut w, 65, &[14, 35, 20, 7]);
    spv_push(&mut w, 61, &[4, 36, 35]);
    spv_push(&mut w, 65, &[14, 37, 20, 8]);
    spv_push(&mut w, 61, &[4, 38, 37]);
    spv_push(&mut w, 65, &[14, 39, 20, 9]);
    spv_push(&mut w, 61, &[4, 40, 39]);
    spv_push(&mut w, 142, &[4, 41, 36, 32]);
    spv_push(&mut w, 142, &[4, 42, 38, 33]);
    spv_push(&mut w, 142, &[4, 43, 40, 34]);
    spv_push(&mut w, 129, &[4, 44, 41, 42]);
    spv_push(&mut w, 129, &[4, 45, 44, 43]);
    spv_push(&mut w, 62, &[22, 45]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_tessellation_shader_pipeline() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("tess");
    let vs = geom_vs_spirv();
    let tcs = tess_tcs_spirv();
    let tes = tess_tes_spirv();
    let fs = wgsl_to_spirv(
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(0.0, 1.0, 1.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let vsm = make_sm(dev, &vs);
        let tcsm = make_sm(dev, &tcs);
        let tesm = make_sm(dev, &tes);
        let fsm = make_sm(dev, &fs);
        let pl = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, p_next: null(), view_mask: 0,
            color_attachment_count: 1, p_color_attachment_formats: &fmt, depth_attachment_format: 0, stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription { binding: 0, stride: 16, input_rate: 0 };
        let va_desc = VkVertexInputAttributeDescription { location: 0, binding: 0, format: 109, offset: 0 };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19, p_next: null(), flags: 0,
            vertex_binding_description_count: 1, p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1, p_vertex_attribute_descriptions: &va_desc,
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo { s_type: 20, p_next: null(), flags: 0, topology: 10, primitive_restart_enable: 0 };
        let ts = VkPipelineTessellationStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
            p_next: null(), flags: 0, patch_control_points: 1,
        };
        let dyn_st = VK_DYNAMIC_STATE_PATCH_CONTROL_POINTS_EXT;
        let ds = VkPipelineDynamicStateCreateInfo {
            s_type: 27, p_next: null(), flags: 0,
            dynamic_state_count: 1, p_dynamic_states: &dyn_st,
        };
        let stages = [
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_VERTEX_BIT, module: vsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, module: tcsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, module: tesm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_FRAGMENT_BIT, module: fsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
        ];
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev, 0, 1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: (&dr as *const _ as *const c_void), flags: 0, stage_count: 4, p_stages: stages.as_ptr(),
                    p_vertex_input_state: &vi, p_input_assembly_state: &ia,
                    p_tessellation_state: (&ts as *const _ as *const c_void),
                    p_viewport_state: null(), p_rasterization_state: null(), p_multisample_state: null(),
                    p_depth_stencil_state: null(), p_color_blend_state: null(), p_dynamic_state: &ds,
                    layout: pl, render_pass: 0, subpass: 0, base_pipeline_handle: 0, base_pipeline_index: -1,
                },
                null(), &mut pipe,
            ),
            VK_SUCCESS
        );
        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [3.0, -1.0, 0.0, 1.0],
            [-1.0, 3.0, 0.0, 1.0],
        ];
        let (vb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(dev, queue, vb, std::slice::from_raw_parts(verts.as_ptr() as *const u8, 48));
        let (img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let att = VkRenderingAttachmentInfo {
            s_type: 0, p_next: null(), image_view: view, image_layout: 2,
            resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
            load_op: 1, store_op: 0,
            clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
        };
        vk_cmd_begin_rendering(
            cmd,
            &VkRenderingInfo {
                s_type: 0, p_next: null(), flags: 0,
                render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 8, height: 8 } },
                layer_count: 1, view_mask: 0, color_attachment_count: 1,
                p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
            },
        );
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
        vk_cmd_set_patch_control_points_ext(cmd, 3);
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_rendering(cmd);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        assert_eq!(readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4), [0, 255, 255, 255]);
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

fn rt_rgen_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0400, 0, 80, 0];
    spv_push(&mut w, 17, &[4479]); // RayTracingKHR
    spv_push(&mut w, 10, &spv_str("SPV_KHR_ray_tracing"));
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![5313, 10]; // RayGenerationKHR
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22, 23]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 71, &[20, 34, 0]); // set 0
    spv_push(&mut w, 71, &[20, 33, 0]); // binding 0 (TLAS)
    spv_push(&mut w, 71, &[21, 34, 0]); // set 0
    spv_push(&mut w, 71, &[21, 33, 1]); // binding 1 (SSBO)
    spv_push(&mut w, 71, &[12, 2]); // Block
    spv_push(&mut w, 72, &[12, 0, 35, 0]); // Offset 0
    spv_push(&mut w, 71, &[11, 6, 4]); // ArrayStride 4
    spv_push(&mut w, 71, &[22, 11, 5319]); // LaunchIdKHR
    spv_push(&mut w, 71, &[23, 30, 0]); // Location 0 (payload)
    spv_push(&mut w, 19, &[1]); // void
    spv_push(&mut w, 20, &[60]); // bool
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 21, &[3, 32, 0]); // u32
    spv_push(&mut w, 22, &[4, 32]); // f32
    spv_push(&mut w, 23, &[5, 4, 3]); // vec3<f32>
    spv_push(&mut w, 23, &[6, 3, 3]); // uvec3
    spv_push(&mut w, 5341, &[7]); // TypeAccelerationStructureKHR
    spv_push(&mut w, 43, &[3, 8, 0]); // 0u
    spv_push(&mut w, 43, &[3, 9, 1]); // 1u
    spv_push(&mut w, 43, &[3, 13, 0xFF]); // cull mask
    spv_push(&mut w, 43, &[3, 14, 2]); // array len 2
    spv_push(&mut w, 43, &[4, 15, 0.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 16, 1.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 17, 10.0f32.to_bits()]);
    spv_push(&mut w, 44, &[5, 30, 15, 15, 15]); // (0,0,0)
    spv_push(&mut w, 44, &[5, 31, 17, 17, 15]); // (10,10,0)
    spv_push(&mut w, 44, &[5, 32, 15, 15, 16]); // (0,0,1)
    spv_push(&mut w, 28, &[11, 3, 14]); // u32[2]
    spv_push(&mut w, 30, &[12, 11]); // struct { u32[2] }
    spv_push(&mut w, 32, &[18, 0, 7]); // UniformConstant AS
    spv_push(&mut w, 32, &[19, 12, 12]); // StorageBuffer struct
    spv_push(&mut w, 32, &[24, 12, 3]); // StorageBuffer u32
    spv_push(&mut w, 32, &[25, 1, 6]); // Input uvec3
    spv_push(&mut w, 32, &[26, 5338, 3]); // RayPayloadKHR u32
    spv_push(&mut w, 59, &[18, 20, 0]);
    spv_push(&mut w, 59, &[19, 21, 12]);
    spv_push(&mut w, 59, &[25, 22, 1]);
    spv_push(&mut w, 59, &[26, 23, 5338]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[40]);
    spv_push(&mut w, 61, &[6, 41, 22]); // launch_id
    spv_push(&mut w, 81, &[3, 42, 41, 0]); // x
    spv_push(&mut w, 170, &[60, 43, 42, 8]); // x == 0
    spv_push(&mut w, 169, &[5, 44, 43, 30, 31]); // Select origin
    spv_push(&mut w, 62, &[23, 8]); // payload = 0
    spv_push(&mut w, 61, &[7, 45, 20]); // load AS
    spv_push(&mut w, 4445, &[45, 8, 13, 8, 8, 8, 44, 15, 32, 17, 23]); // OpTraceRayKHR
    spv_push(&mut w, 61, &[3, 46, 23]); // payload
    spv_push(&mut w, 65, &[24, 47, 21, 8, 42]);
    spv_push(&mut w, 62, &[47, 46]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

fn rt_record_copy_spirv(model: u32) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0400, 0, 40, 0];
    spv_push(&mut w, 17, &[4479]); // RayTracingKHR
    spv_push(&mut w, 10, &spv_str("SPV_KHR_ray_tracing"));
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![model, 10];
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 71, &[20, 30, 0]);
    spv_push(&mut w, 71, &[4, 2]); // Block
    spv_push(&mut w, 72, &[4, 0, 35, 0]); // Offset 0
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 21, &[3, 32, 0]);
    spv_push(&mut w, 43, &[3, 5, 0]);
    spv_push(&mut w, 30, &[4, 3]); // struct { u32 }
    spv_push(&mut w, 32, &[6, 5342, 3]); // IncomingRayPayloadKHR u32
    spv_push(&mut w, 32, &[7, 5343, 4]); // ShaderRecordBufferKHR struct
    spv_push(&mut w, 32, &[8, 5343, 3]); // ShaderRecordBufferKHR u32
    spv_push(&mut w, 59, &[6, 20, 5342]);
    spv_push(&mut w, 59, &[7, 21, 5343]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 65, &[8, 31, 21, 5]);
    spv_push(&mut w, 61, &[3, 32, 31]);
    spv_push(&mut w, 62, &[20, 32]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_ray_tracing_pipeline_and_indirect() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("rt-pipe");
    let rgen = rt_rgen_spirv();
    let miss = rt_record_copy_spirv(5317);
    let chit = rt_record_copy_spirv(5316);
    unsafe {
        let (inst, phys, dev, queue) = create_device_with_exts(&[
            c"VK_KHR_acceleration_structure".as_ptr(),
            c"VK_KHR_ray_query".as_ptr(),
            c"VK_KHR_ray_tracing_pipeline".as_ptr(),
            c"VK_KHR_deferred_host_operations".as_ptr(),
        ]);
        if !supports_raytracing(phys) {
            vk_destroy_device(dev, null());
            vk_destroy_instance(inst, null());
            return;
        }
        assert!(!vk_get_device_proc_addr(dev, c"vkCreateRayTracingPipelinesKHR".as_ptr()).is_null());
        assert!(!vk_get_device_proc_addr(dev, c"vkCmdTraceRaysKHR".as_ptr()).is_null());
        assert!(!vk_get_device_proc_addr(dev, c"vkCmdTraceRaysIndirectKHR".as_ptr()).is_null());

        let (_blas, blas_addr) = build_single_tri_blas(dev, queue);
        let tlas = build_tlas_from_private_instances(dev, queue, blas_addr, false);

        let dsl = make_dsl(
            dev,
            &[
                VkDescriptorSetLayoutBinding { binding: 0, descriptor_type: VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_RAYGEN_BIT_KHR, p_immutable_samplers: null() },
                VkDescriptorSetLayoutBinding { binding: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptor_count: 1, stage_flags: VK_SHADER_STAGE_RAYGEN_BIT_KHR, p_immutable_samplers: null() },
            ],
            null(),
        );
        let pl = make_pl(dev, &[dsl], 0);
        let set = alloc_set(dev, dsl);
        let (out_buf, out_mem) = alloc_host_buffer(dev, 64, 0x20);
        let was = VkWriteDescriptorSetAccelerationStructureKHR {
            s_type: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET_ACCELERATION_STRUCTURE_KHR,
            p_next: null(), acceleration_structure_count: 1, p_acceleration_structures: &tlas,
        };
        let bo = VkDescriptorBufferInfo { buffer: out_buf, offset: 0, range: 64 };
        vk_update_descriptor_sets(
            dev, 2,
            [
                VkWriteDescriptorSet { s_type: 35, p_next: (&was as *const _ as *const c_void), dst_set: set, dst_binding: 0, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR, p_image_info: null(), p_buffer_info: null(), p_texel_buffer_view: null() },
                VkWriteDescriptorSet { s_type: 35, p_next: null(), dst_set: set, dst_binding: 1, dst_array_element: 0, descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, p_image_info: null(), p_buffer_info: &bo, p_texel_buffer_view: null() },
            ].as_ptr(),
            0, null(),
        );

        let sm_rg = make_sm(dev, &rgen);
        let sm_m = make_sm(dev, &miss);
        let sm_ch = make_sm(dev, &chit);
        let stages = [
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_RAYGEN_BIT_KHR, module: sm_rg, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_MISS_BIT_KHR, module: sm_m, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_CLOSEST_HIT_BIT_KHR, module: sm_ch, p_name: c"main".as_ptr(), p_specialization_info: null() },
        ];
        let groups = [
            VkRayTracingShaderGroupCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_RAY_TRACING_SHADER_GROUP_CREATE_INFO_KHR, p_next: null(),
                ty: VK_RAY_TRACING_SHADER_GROUP_TYPE_GENERAL_KHR,
                general_shader: 0, closest_hit_shader: VK_SHADER_UNUSED_KHR,
                any_hit_shader: VK_SHADER_UNUSED_KHR, intersection_shader: VK_SHADER_UNUSED_KHR,
                p_shader_group_capture_replay_handle: null(),
            },
            VkRayTracingShaderGroupCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_RAY_TRACING_SHADER_GROUP_CREATE_INFO_KHR, p_next: null(),
                ty: VK_RAY_TRACING_SHADER_GROUP_TYPE_GENERAL_KHR,
                general_shader: 1, closest_hit_shader: VK_SHADER_UNUSED_KHR,
                any_hit_shader: VK_SHADER_UNUSED_KHR, intersection_shader: VK_SHADER_UNUSED_KHR,
                p_shader_group_capture_replay_handle: null(),
            },
            VkRayTracingShaderGroupCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_RAY_TRACING_SHADER_GROUP_CREATE_INFO_KHR, p_next: null(),
                ty: VK_RAY_TRACING_SHADER_GROUP_TYPE_TRIANGLES_HIT_GROUP_KHR,
                general_shader: VK_SHADER_UNUSED_KHR, closest_hit_shader: 2,
                any_hit_shader: VK_SHADER_UNUSED_KHR, intersection_shader: VK_SHADER_UNUSED_KHR,
                p_shader_group_capture_replay_handle: null(),
            },
        ];
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_ray_tracing_pipelines_khr(
                dev, 0, 0, 1,
                &VkRayTracingPipelineCreateInfoKHR {
                    s_type: VK_STRUCTURE_TYPE_RAY_TRACING_PIPELINE_CREATE_INFO_KHR, p_next: null(),
                    flags: 0, stage_count: 3, p_stages: stages.as_ptr(),
                    group_count: 3, p_groups: groups.as_ptr(),
                    max_pipeline_ray_recursion_depth: 1,
                    p_library_info: null(), p_library_interface: null(), p_dynamic_state: null(),
                    layout: pl, base_pipeline_handle: 0, base_pipeline_index: -1,
                },
                null(), &mut pipe,
            ),
            VK_SUCCESS
        );
        let mut handles = [0u8; 96];
        assert_eq!(
            vk_get_ray_tracing_shader_group_handles_khr(dev, pipe, 0, 3, 96, handles.as_mut_ptr().cast()),
            VK_SUCCESS
        );

        let mut sbt_bytes = [0u8; 256];
        sbt_bytes[0..32].copy_from_slice(&handles[0..32]);
        sbt_bytes[64..96].copy_from_slice(&handles[32..64]);
        sbt_bytes[96..100].copy_from_slice(&0x1111_2222u32.to_le_bytes());
        sbt_bytes[128..160].copy_from_slice(&handles[64..96]);
        sbt_bytes[160..164].copy_from_slice(&0x3333_4444u32.to_le_bytes());
        let (sbt_buf, _) = alloc_typed_buffer(dev, 256, 0x0402, 2); // StorageModePrivate SBT!
        copy_to_private(dev, queue, sbt_buf, &sbt_bytes);
        let sbt_addr = buf_addr(dev, sbt_buf);
        let r_rgen = VkStridedDeviceAddressRegionKHR { device_address: sbt_addr, stride: 64, size: 64 };
        let r_miss = VkStridedDeviceAddressRegionKHR { device_address: sbt_addr + 64, stride: 64, size: 64 };
        let r_hit = VkStridedDeviceAddressRegionKHR { device_address: sbt_addr + 128, stride: 64, size: 64 };
        let r_call = VkStridedDeviceAddressRegionKHR::default();

        // Direct traceRays.
        write_mem(dev, out_mem, 0, &[0u8; 16]);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pipe);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pl, 0, 1, &set, 0, null());
        vk_cmd_trace_rays_khr(cmd, &r_rgen, &r_miss, &r_hit, &r_call, 2, 1, 1);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        assert_eq!(read_mem_u32(dev, out_mem, 2), vec![0x3333_4444, 0x1111_2222]);

        // Indirect traceRays from StorageModePrivate indirect buffer.
        write_mem(dev, out_mem, 0, &[0u8; 16]);
        let (ind_buf, _) = alloc_typed_buffer(dev, 64, 0x102, 2);
        let dims = [2u32, 1, 1];
        copy_to_private(dev, queue, ind_buf, std::slice::from_raw_parts(dims.as_ptr() as *const u8, 12));
        let (_cp2, cmd2) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd2, null()), VK_SUCCESS);
        vk_cmd_bind_pipeline(cmd2, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pipe);
        vk_cmd_bind_descriptor_sets(cmd2, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pl, 0, 1, &set, 0, null());
        vk_cmd_trace_rays_indirect_khr(cmd2, &r_rgen, &r_miss, &r_hit, &r_call, buf_addr(dev, ind_buf));
        assert_eq!(vk_end_command_buffer(cmd2), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd2);
        assert_eq!(read_mem_u32(dev, out_mem, 2), vec![0x3333_4444, 0x1111_2222]);

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

pub(super) fn tess_quad_tcs_spirv(level: f32) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 50, 0];
    spv_push(&mut w, 17, &[3]); // Tessellation
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![1, 10]; // TessellationControl
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22, 23, 24]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 26, 4]); // OutputVertices 4
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 0]);
    spv_push(&mut w, 71, &[22, 11, 8]); // InvocationId
    spv_push(&mut w, 71, &[23, 15]); // Patch
    spv_push(&mut w, 71, &[23, 11, 11]); // TessLevelOuter
    spv_push(&mut w, 71, &[24, 15]); // Patch
    spv_push(&mut w, 71, &[24, 11, 12]); // TessLevelInner
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 21, &[5, 32, 1]);
    spv_push(&mut w, 43, &[5, 6, 4]);
    spv_push(&mut w, 43, &[5, 7, 2]);
    spv_push(&mut w, 43, &[3, 9, level.to_bits()]);
    spv_push(&mut w, 28, &[11, 4, 6]); // vec4[4]
    spv_push(&mut w, 28, &[12, 3, 6]); // f32[4]
    spv_push(&mut w, 28, &[13, 3, 7]); // f32[2]
    spv_push(&mut w, 32, &[14, 1, 11]);
    spv_push(&mut w, 32, &[15, 3, 11]);
    spv_push(&mut w, 32, &[16, 1, 4]);
    spv_push(&mut w, 32, &[17, 3, 4]);
    spv_push(&mut w, 32, &[18, 1, 5]);
    spv_push(&mut w, 32, &[25, 3, 12]);
    spv_push(&mut w, 32, &[26, 3, 13]);
    spv_push(&mut w, 59, &[14, 20, 1]);
    spv_push(&mut w, 59, &[15, 21, 3]);
    spv_push(&mut w, 59, &[18, 22, 1]);
    spv_push(&mut w, 59, &[25, 23, 3]);
    spv_push(&mut w, 59, &[26, 24, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 22]);
    spv_push(&mut w, 65, &[16, 32, 20, 31]);
    spv_push(&mut w, 61, &[4, 33, 32]);
    spv_push(&mut w, 65, &[17, 34, 21, 31]);
    spv_push(&mut w, 62, &[34, 33]);
    spv_push(&mut w, 80, &[12, 35, 9, 9, 9, 9]);
    spv_push(&mut w, 80, &[13, 36, 9, 9]);
    spv_push(&mut w, 62, &[23, 35]);
    spv_push(&mut w, 62, &[24, 36]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

pub(super) fn tess_quad_tes_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 80, 0];
    spv_push(&mut w, 17, &[3]); // Tessellation
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![2, 10]; // TessellationEvaluation
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 24]); // Quads
    spv_push(&mut w, 16, &[10, 1]); // SpacingEqual
    spv_push(&mut w, 16, &[10, 5]); // VertexOrderCcw
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 13]); // TessCoord
    spv_push(&mut w, 71, &[22, 11, 0]);
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 23, &[5, 3, 3]);
    spv_push(&mut w, 21, &[6, 32, 0]);
    spv_push(&mut w, 43, &[6, 7, 0]);
    spv_push(&mut w, 43, &[6, 8, 1]);
    spv_push(&mut w, 43, &[6, 9, 2]);
    spv_push(&mut w, 43, &[6, 11, 3]);
    spv_push(&mut w, 43, &[6, 12, 4]);
    spv_push(&mut w, 43, &[3, 13, 1.0f32.to_bits()]);
    spv_push(&mut w, 28, &[14, 4, 12]); // vec4[4]
    spv_push(&mut w, 32, &[15, 1, 14]);
    spv_push(&mut w, 32, &[16, 1, 4]);
    spv_push(&mut w, 32, &[17, 1, 5]);
    spv_push(&mut w, 32, &[18, 3, 4]);
    spv_push(&mut w, 59, &[15, 20, 1]);
    spv_push(&mut w, 59, &[17, 21, 1]);
    spv_push(&mut w, 59, &[18, 22, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 21]); // tc
    spv_push(&mut w, 81, &[3, 32, 31, 0]); // u
    spv_push(&mut w, 81, &[3, 33, 31, 1]); // v
    spv_push(&mut w, 131, &[3, 34, 13, 32]); // 1 - u
    spv_push(&mut w, 131, &[3, 35, 13, 33]); // 1 - v
    for (idx, cid) in [(0u32, 7u32), (1, 8), (2, 9), (3, 11)] {
        let p = 40 + idx * 2;
        spv_push(&mut w, 65, &[16, p, 20, cid]);
        spv_push(&mut w, 61, &[4, p + 1, p]);
    }
    // a = p0*(1-u) + p1*u, b = p3*(1-u) + p2*u, pos = a*(1-v) + b*v
    spv_push(&mut w, 142, &[4, 50, 41, 34]);
    spv_push(&mut w, 142, &[4, 51, 43, 32]);
    spv_push(&mut w, 129, &[4, 52, 50, 51]);
    spv_push(&mut w, 142, &[4, 53, 47, 34]);
    spv_push(&mut w, 142, &[4, 54, 45, 32]);
    spv_push(&mut w, 129, &[4, 55, 53, 54]);
    spv_push(&mut w, 142, &[4, 56, 52, 35]);
    spv_push(&mut w, 142, &[4, 57, 55, 33]);
    spv_push(&mut w, 129, &[4, 58, 56, 57]);
    spv_push(&mut w, 62, &[22, 58]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_tessellation_fragment_descriptor_array() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("tess-fs-da");
    let vs = geom_vs_spirv();
    let tcs = tess_tcs_spirv();
    let tes = tess_tes_spirv();
    let fs_wgsl = r#"
enable wgpu_binding_array;
@group(0) @binding(0) var texs: binding_array<texture_2d<f32>, 2>;
@fragment fn main() -> @location(0) vec4<f32> {
    let a = textureLoad(texs[0u], vec2<u32>(0u, 0u), 0);
    let b = textureLoad(texs[1u], vec2<u32>(0u, 0u), 0);
    return vec4<f32>(a.r, b.g, 1.0, 1.0);
}
"#;
    let fs = wgsl_to_spirv(fs_wgsl, naga::ShaderStage::Fragment, "main");
    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_EXT_descriptor_indexing".as_ptr()]);
        let (t0, _, v0) = alloc_image_2d(dev, 1, 1, 37, 1, 0x06, 0);
        let (t1, _, v1) = alloc_image_2d(dev, 1, 1, 37, 1, 0x06, 0);
        let (up, up_mem) = alloc_host_buffer(dev, 64, 0x01);
        write_mem(dev, up_mem, 0, &[255, 0, 0, 255, 0, 255, 0, 255]);
        let (_ucp, ucmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(ucmd, null()), VK_SUCCESS);
        for (img, off) in [(t0, 0u64), (t1, 4u64)] {
            vk_cmd_copy_buffer_to_image(
                ucmd,
                up,
                img,
                7,
                1,
                &VkBufferImageCopy {
                    buffer_offset: off,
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
                        width: 1,
                        height: 1,
                        depth: 1,
                    },
                },
            );
        }
        assert_eq!(vk_end_command_buffer(ucmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, ucmd);

        let binding = VkDescriptorSetLayoutBinding {
            binding: 0,
            descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
            descriptor_count: 2,
            stage_flags: VK_SHADER_STAGE_FRAGMENT_BIT,
            p_immutable_samplers: null(),
        };
        let dsl = make_dsl(dev, &[binding], null());
        let pl = make_pl(dev, &[dsl], 0);
        let set = alloc_set(dev, dsl);
        let infos = [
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
        let wr = VkWriteDescriptorSet {
            s_type: 35,
            p_next: null(),
            dst_set: set,
            dst_binding: 0,
            dst_array_element: 0,
            descriptor_count: 2,
            descriptor_type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
            p_image_info: infos.as_ptr(),
            p_buffer_info: null(),
            p_texel_buffer_view: null(),
        };
        vk_update_descriptor_sets(dev, 1, &wr, 0, null());

        let vsm = make_sm(dev, &vs);
        let tcsm = make_sm(dev, &tcs);
        let tesm = make_sm(dev, &tes);
        let fsm = make_sm(dev, &fs);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription {
            binding: 0,
            stride: 16,
            input_rate: 0,
        };
        let va_desc = VkVertexInputAttributeDescription {
            location: 0,
            binding: 0,
            format: 109,
            offset: 0,
        };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19,
            p_next: null(),
            flags: 0,
            vertex_binding_description_count: 1,
            p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1,
            p_vertex_attribute_descriptions: &va_desc,
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20,
            p_next: null(),
            flags: 0,
            topology: 10,
            primitive_restart_enable: 0,
        };
        let ts = VkPipelineTessellationStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            patch_control_points: 3,
        };
        let stages = [
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_VERTEX_BIT,
                module: vsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT,
                module: tcsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT,
                module: tesm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                module: fsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
        ];
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: &dr as *const _ as *const c_void,
                    flags: 0,
                    stage_count: 4,
                    p_stages: stages.as_ptr(),
                    p_vertex_input_state: &vi,
                    p_input_assembly_state: &ia,
                    p_tessellation_state: &ts as *const _ as *const c_void,
                    p_viewport_state: null(),
                    p_rasterization_state: null(),
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: null(),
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

        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [3.0, -1.0, 0.0, 1.0],
            [-1.0, 3.0, 0.0, 1.0],
        ];
        let (vb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(
            dev,
            queue,
            vb,
            std::slice::from_raw_parts(verts.as_ptr() as *const u8, 48),
        );
        let (img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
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
                    offset: VkOffset2D::default(),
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
        vk_cmd_bind_descriptor_sets(
            cmd,
            VK_PIPELINE_BIND_POINT_GRAPHICS,
            pl,
            0,
            1,
            &set,
            0,
            null(),
        );
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_rendering(cmd);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        assert_eq!(
            readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4),
            [255, 255, 255, 255]
        );
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_tessellation_and_geometry_combined_pipeline() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("tess-geom");
    let vs = geom_vs_spirv();
    let tri_tcs = tess_tcs_spirv();
    let tri_tes = tess_tes_spirv();
    let quad_tcs = tess_quad_tcs_spirv(2.0);
    let quad_tes = tess_quad_tes_spirv();
    let gs = geom_gs_spirv();
    let fs = geom_fs_spirv();
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let vsm = make_sm(dev, &vs);
        let gsm = make_sm(dev, &gs);
        let fsm = make_sm(dev, &fs);
        let pl = make_pl(dev, &[], 0);
        let mut qp = 0u64;
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS,
                    query_count: 2,
                    pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_SUPPORTED_MASK,
                },
                null(),
                &mut qp,
            ),
            VK_SUCCESS
        );
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription {
            binding: 0,
            stride: 16,
            input_rate: 0,
        };
        let va_desc = VkVertexInputAttributeDescription {
            location: 0,
            binding: 0,
            format: 109,
            offset: 0,
        };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19,
            p_next: null(),
            flags: 0,
            vertex_binding_description_count: 1,
            p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1,
            p_vertex_attribute_descriptions: &va_desc,
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20,
            p_next: null(),
            flags: 0,
            topology: 10,
            primitive_restart_enable: 0,
        };
        let cases: [(&[u32], &[u32], u32, &[[f32; 4]], u32, [u64; 10]); 2] = [
            (
                &tri_tcs,
                &tri_tes,
                3,
                &[
                    [-1.0, -1.0, 0.0, 1.0],
                    [3.0, -1.0, 0.0, 1.0],
                    [-1.0, 3.0, 0.0, 1.0],
                ],
                0,
                // IA_V, IA_P, VS, GS_I, GS_P, CLIP_I, TCS, TES(6*3), CS, avail
                [3, 1, 3, 6, 6, 6, 1, 18, 0, 1],
            ),
            (
                &quad_tcs,
                &quad_tes,
                4,
                &[
                    [-1.0, -1.0, 0.0, 1.0],
                    [1.0, -1.0, 0.0, 1.0],
                    [1.0, 1.0, 0.0, 1.0],
                    [-1.0, 1.0, 0.0, 1.0],
                ],
                1,
                // IA_V, IA_P, VS, GS_I, GS_P, CLIP_I, TCS, TES(8*3), CS, avail
                [4, 1, 4, 8, 8, 8, 1, 24, 0, 1],
            ),
        ];
        for (tcs_spv, tes_spv, pts, verts, q_idx, expected) in cases {
            let tcsm = make_sm(dev, tcs_spv);
            let tesm = make_sm(dev, tes_spv);
            let ts = VkPipelineTessellationStateCreateInfo {
                s_type: VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
                p_next: null(),
                flags: 0,
                patch_control_points: pts,
            };
            let stages = [
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_VERTEX_BIT,
                    module: vsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT,
                    module: tcsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT,
                    module: tesm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_GEOMETRY_BIT,
                    module: gsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                    module: fsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
            ];
            let mut pipe = 0u64;
            assert_eq!(
                vk_create_graphics_pipelines(
                    dev,
                    0,
                    1,
                    &VkGraphicsPipelineCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                        p_next: &dr as *const _ as *const c_void,
                        flags: 0,
                        stage_count: 5,
                        p_stages: stages.as_ptr(),
                        p_vertex_input_state: &vi,
                        p_input_assembly_state: &ia,
                        p_tessellation_state: &ts as *const _ as *const c_void,
                        p_viewport_state: null(),
                        p_rasterization_state: null(),
                        p_multisample_state: null(),
                        p_depth_stencil_state: null(),
                        p_color_blend_state: null(),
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
            let (vb, _) = alloc_typed_buffer(dev, 128, 0x82, 2);
            copy_to_private(
                dev,
                queue,
                vb,
                std::slice::from_raw_parts(
                    verts.as_ptr() as *const u8,
                    std::mem::size_of_val(verts),
                ),
            );
            let (img, view) = make_simple_render_target(dev, 8, 8);
            let (_cp, cmd) = new_cmd(dev);
            assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
            vk_cmd_reset_query_pool(cmd, qp, q_idx, 1);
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
                        offset: VkOffset2D::default(),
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
            vk_cmd_begin_query(cmd, qp, q_idx, 0);
            vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
            vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
            vk_cmd_draw(cmd, pts, 1, 0, 0);
            vk_cmd_end_query(cmd, qp, q_idx);
            vk_cmd_end_rendering(cmd);
            assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
            submit_one_and_wait(dev, queue, cmd);
            assert_eq!(
                readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4),
                [0, 255, 0, 255]
            );
            let mut got = [0u64; 10];
            assert_eq!(
                vk_get_query_pool_results(
                    dev,
                    qp,
                    q_idx,
                    1,
                    std::mem::size_of_val(&got),
                    got.as_mut_ptr() as *mut c_void,
                    80,
                    VK_QUERY_RESULT_64_BIT
                        | VK_QUERY_RESULT_WAIT_BIT
                        | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
                ),
                VK_SUCCESS
            );
            assert_eq!(got, expected, "tess+geom stats mismatch for pts={pts}");
        }
        vk_destroy_query_pool(dev, qp, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_pipeline_statistics_query_pool() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("pstats");
    let vs = wgsl_to_spirv(
        "@vertex fn main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }",
        naga::ShaderStage::Vertex,
        "main",
    );
    let fs = wgsl_to_spirv(
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    let cs = wgsl_to_spirv(
        "@compute @workgroup_size(4, 1, 1) fn main() {}",
        naga::ShaderStage::Compute,
        "main",
    );
    let gvs = geom_vs_spirv();
    let gs = geom_gs_spirv();
    let gfs = geom_fs_spirv();
    let tcs = tess_tcs_spirv();
    let tes = tess_tes_spirv();
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let mut qp = 0u64;
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS,
                    query_count: 5,
                    pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_SUPPORTED_MASK,
                },
                null(),
                &mut qp,
            ),
            VK_SUCCESS
        );
        let pl = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let vsm = make_sm(dev, &vs);
        let fsm = make_sm(dev, &fs);
        let csm = make_sm(dev, &cs);
        let gvsm = make_sm(dev, &gvs);
        let gsm = make_sm(dev, &gs);
        let gfsm = make_sm(dev, &gfs);
        let tcsm = make_sm(dev, &tcs);
        let tesm = make_sm(dev, &tes);

        let ia_tri = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20,
            p_next: null(),
            flags: 0,
            topology: 3,
            primitive_restart_enable: 0,
        };
        let gfx_stages = [
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_VERTEX_BIT,
                module: vsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                module: fsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
        ];
        let mut gfx_pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: &dr as *const _ as *const c_void,
                    flags: 0,
                    stage_count: 2,
                    p_stages: gfx_stages.as_ptr(),
                    p_vertex_input_state: null(),
                    p_input_assembly_state: &ia_tri,
                    p_tessellation_state: null(),
                    p_viewport_state: null(),
                    p_rasterization_state: null(),
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: null(),
                    p_dynamic_state: null(),
                    layout: pl,
                    render_pass: 0,
                    subpass: 0,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut gfx_pipe,
            ),
            VK_SUCCESS
        );
        let rs_discard = VkPipelineRasterizationStateCreateInfo {
            s_type: 23,
            p_next: null(),
            flags: 0,
            depth_clamp_enable: VK_FALSE,
            rasterizer_discard_enable: VK_TRUE,
            polygon_mode: 0,
            cull_mode: 0,
            front_face: 0,
            depth_bias_enable: VK_FALSE,
            depth_bias_constant_factor: 0.0,
            depth_bias_clamp: 0.0,
            depth_bias_slope_factor: 0.0,
            line_width: 1.0,
        };
        let mut discard_pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: &dr as *const _ as *const c_void,
                    flags: 0,
                    stage_count: 2,
                    p_stages: gfx_stages.as_ptr(),
                    p_vertex_input_state: null(),
                    p_input_assembly_state: &ia_tri,
                    p_tessellation_state: null(),
                    p_viewport_state: null(),
                    p_rasterization_state: &rs_discard,
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: null(),
                    p_dynamic_state: null(),
                    layout: pl,
                    render_pass: 0,
                    subpass: 0,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut discard_pipe,
            ),
            VK_SUCCESS
        );
        let vb_desc = VkVertexInputBindingDescription {
            binding: 0,
            stride: 16,
            input_rate: 0,
        };
        let va_desc = VkVertexInputAttributeDescription {
            location: 0,
            binding: 0,
            format: 109,
            offset: 0,
        };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19,
            p_next: null(),
            flags: 0,
            vertex_binding_description_count: 1,
            p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1,
            p_vertex_attribute_descriptions: &va_desc,
        };
        let ia_patch = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20,
            p_next: null(),
            flags: 0,
            topology: 10,
            primitive_restart_enable: 0,
        };
        let ts = VkPipelineTessellationStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            patch_control_points: 3,
        };
        let t_stages = [
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_VERTEX_BIT,
                module: gvsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT,
                module: tcsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT,
                module: tesm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                module: fsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
        ];
        let mut tess_pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: &dr as *const _ as *const c_void,
                    flags: 0,
                    stage_count: 4,
                    p_stages: t_stages.as_ptr(),
                    p_vertex_input_state: &vi,
                    p_input_assembly_state: &ia_patch,
                    p_tessellation_state: &ts as *const _ as *const c_void,
                    p_viewport_state: null(),
                    p_rasterization_state: null(),
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: null(),
                    p_dynamic_state: null(),
                    layout: pl,
                    render_pass: 0,
                    subpass: 0,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut tess_pipe,
            ),
            VK_SUCCESS
        );
        let g_stages = [
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_VERTEX_BIT,
                module: gvsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_GEOMETRY_BIT,
                module: gsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                module: gfsm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
        ];
        let mut geom_pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: &dr as *const _ as *const c_void,
                    flags: 0,
                    stage_count: 3,
                    p_stages: g_stages.as_ptr(),
                    p_vertex_input_state: &vi,
                    p_input_assembly_state: &ia_tri,
                    p_tessellation_state: null(),
                    p_viewport_state: null(),
                    p_rasterization_state: null(),
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: null(),
                    p_dynamic_state: null(),
                    layout: pl,
                    render_pass: 0,
                    subpass: 0,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut geom_pipe,
            ),
            VK_SUCCESS
        );
        let mut comp_pipe = 0u64;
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
                        module: csm,
                        p_name: c"main".as_ptr(),
                        p_specialization_info: null(),
                    },
                    layout: pl,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut comp_pipe,
            ),
            VK_SUCCESS
        );

        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [3.0, -1.0, 0.0, 1.0],
            [-1.0, 3.0, 0.0, 1.0],
        ];
        let (vb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(
            dev,
            queue,
            vb,
            std::slice::from_raw_parts(verts.as_ptr() as *const u8, 48),
        );
        let draw_ind: [[u32; 4]; 2] = [[3, 1, 0, 0], [6, 2, 0, 0]];
        let (draw_ind_buf, _) = alloc_typed_buffer(dev, 64, 0x102, 2);
        copy_to_private(
            dev,
            queue,
            draw_ind_buf,
            std::slice::from_raw_parts(draw_ind.as_ptr() as *const u8, 32),
        );
        let disp_ind: [u32; 3] = [3, 2, 2];
        let (disp_ind_buf, _) = alloc_typed_buffer(dev, 64, 0x102, 2);
        copy_to_private(
            dev,
            queue,
            disp_ind_buf,
            std::slice::from_raw_parts(disp_ind.as_ptr() as *const u8, 12),
        );
        let (copy_buf, copy_mem) = alloc_host_buffer(dev, 512, 0x02);
        write_mem(dev, copy_mem, 0, &[0u8; 512]);
        let (_img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_reset_query_pool(cmd, qp, 0, 5);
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
                    offset: VkOffset2D::default(),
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
        vk_cmd_begin_query(cmd, qp, 0, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, gfx_pipe);
        vk_cmd_draw(cmd, 3, 2, 0, 0);
        vk_cmd_draw_indirect(cmd, draw_ind_buf, 0, 2, 16);
        vk_cmd_end_query(cmd, qp, 0);

        vk_cmd_begin_query(cmd, qp, 1, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, discard_pipe);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 1);

        vk_cmd_begin_query(cmd, qp, 2, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, tess_pipe);
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 2);

        vk_cmd_begin_query(cmd, qp, 3, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, geom_pipe);
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 3);
        vk_cmd_end_rendering(cmd);

        vk_cmd_begin_query(cmd, qp, 4, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, comp_pipe);
        vk_cmd_dispatch(cmd, 2, 3, 1);
        vk_cmd_dispatch_indirect(cmd, disp_ind_buf, 0);
        vk_cmd_end_query(cmd, qp, 4);

        vk_cmd_copy_query_pool_results(
            cmd,
            qp,
            0,
            5,
            copy_buf,
            0,
            80,
            VK_QUERY_RESULT_64_BIT
                | VK_QUERY_RESULT_WAIT_BIT
                | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
        );
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        // Pure Metal 4 tessellation evaluates `TessEvalCompute` once per generated vertex
        // (`total_tris * 3`), matching `tess+geom` honestly.
        let expected: [[u64; 10]; 5] = [
            // IA_V, IA_P, VS, GS_I, GS_P, CLIP_I, TCS, TES, CS, avail
            [21, 7, 21, 0, 0, 7, 0, 0, 0, 1],
            [3, 1, 3, 0, 0, 0, 0, 0, 0, 1],
            [3, 1, 3, 0, 0, 6, 1, 18, 0, 1],
            [3, 1, 3, 1, 1, 1, 0, 0, 0, 1],
            [0, 0, 0, 0, 0, 0, 0, 0, 72, 1],
        ];
        let mut got = [[0u64; 10]; 5];
        assert_eq!(
            vk_get_query_pool_results(
                dev,
                qp,
                0,
                5,
                std::mem::size_of_val(&got),
                got.as_mut_ptr() as *mut c_void,
                80,
                VK_QUERY_RESULT_64_BIT
                    | VK_QUERY_RESULT_WAIT_BIT
                    | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
            ),
            VK_SUCCESS
        );
        assert_eq!(got, expected);

        let copied_u32 = read_mem_u32(dev, copy_mem, 100);
        let mut copied = [[0u64; 10]; 5];
        for s in 0..5 {
            for k in 0..10 {
                let lo = copied_u32[(s * 10 + k) * 2] as u64;
                let hi = copied_u32[(s * 10 + k) * 2 + 1] as u64;
                copied[s][k] = lo | (hi << 32);
            }
        }
        assert_eq!(copied, expected);

        vk_destroy_query_pool(dev, qp, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}


fn task_emit_grid_spirv(gx: u32, gy: u32, gz: u32) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0500, 0, 20, 0];
    spv_push(&mut w, 17, &[5283]); // MeshShadingEXT
    spv_push(&mut w, 10, &spv_str("SPV_EXT_mesh_shader"));
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![5364, 10]; // TaskEXT
    ep.extend(spv_str("main"));
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 17, 1, 1, 1]); // LocalSize 1 1 1
    spv_push(&mut w, 19, &[1]); // void
    spv_push(&mut w, 33, &[2, 1]); // fn()
    spv_push(&mut w, 21, &[3, 32, 0]); // u32
    spv_push(&mut w, 43, &[3, 4, gx]);
    spv_push(&mut w, 43, &[3, 5, gy]);
    spv_push(&mut w, 43, &[3, 6, gz]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[11]);
    spv_push(&mut w, 5294, &[4, 5, 6]); // OpEmitMeshTasksEXT
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

fn mesh_count_ssbo_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0500, 0, 70, 0];
    spv_push(&mut w, 17, &[5283]); // MeshShadingEXT
    spv_push(&mut w, 10, &spv_str("SPV_EXT_mesh_shader"));
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![5365, 30]; // MeshEXT
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 50]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[30, 17, 1, 1, 1]);
    spv_push(&mut w, 16, &[30, 5298]); // OutputTrianglesEXT
    spv_push(&mut w, 16, &[30, 26, 3]); // OutputVertices 3
    spv_push(&mut w, 16, &[30, 5270, 1]); // OutputPrimitivesEXT 1
    spv_push(&mut w, 72, &[10, 0, 11, 0]); // Position
    spv_push(&mut w, 71, &[10, 2]); // Block
    spv_push(&mut w, 71, &[21, 11, 5296]); // PrimitiveTriangleIndicesEXT
    spv_push(&mut w, 71, &[52, 2]); // Block (SSBO)
    spv_push(&mut w, 72, &[52, 0, 35, 0]); // Offset 0
    spv_push(&mut w, 71, &[50, 34, 0]); // DescriptorSet 0
    spv_push(&mut w, 71, &[50, 33, 0]); // Binding 0
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 21, &[3, 32, 0]);
    spv_push(&mut w, 22, &[4, 32]);
    spv_push(&mut w, 23, &[5, 4, 4]);
    spv_push(&mut w, 23, &[6, 3, 3]);
    spv_push(&mut w, 43, &[3, 7, 0]); // 0u
    spv_push(&mut w, 43, &[3, 8, 1]); // 1u (Device scope & value)
    spv_push(&mut w, 43, &[3, 9, 2]); // 2u
    spv_push(&mut w, 43, &[3, 15, 3]); // 3u
    spv_push(&mut w, 43, &[4, 16, 2.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 17, 4.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 18, 0.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 19, 1.0f32.to_bits()]);
    spv_push(&mut w, 44, &[5, 40, 16, 16, 18, 19]); // offscreen (2, 2, 0, 1)
    spv_push(&mut w, 44, &[5, 41, 17, 16, 18, 19]); // offscreen (4, 2, 0, 1)
    spv_push(&mut w, 44, &[5, 42, 16, 17, 18, 19]); // offscreen (2, 4, 0, 1)
    spv_push(&mut w, 44, &[6, 43, 7, 8, 9]); // (0, 1, 2)
    spv_push(&mut w, 30, &[10, 5]);
    spv_push(&mut w, 28, &[11, 10, 15]);
    spv_push(&mut w, 32, &[12, 3, 11]);
    spv_push(&mut w, 32, &[13, 3, 5]);
    spv_push(&mut w, 28, &[22, 6, 8]);
    spv_push(&mut w, 32, &[23, 3, 22]);
    spv_push(&mut w, 32, &[24, 3, 6]);
    spv_push(&mut w, 30, &[52, 3]); // struct { u32 }
    spv_push(&mut w, 32, &[53, 12, 52]); // ptr StorageBuffer struct
    spv_push(&mut w, 32, &[54, 12, 3]); // ptr StorageBuffer u32
    spv_push(&mut w, 59, &[12, 20, 3]);
    spv_push(&mut w, 59, &[23, 21, 3]);
    spv_push(&mut w, 59, &[53, 50, 12]);
    spv_push(&mut w, 54, &[1, 30, 0, 2]);
    spv_push(&mut w, 248, &[31]);
    spv_push(&mut w, 5295, &[15, 8]); // SetMeshOutputsEXT(3, 1)
    spv_push(&mut w, 65, &[54, 55, 50, 7]);
    spv_push(&mut w, 234, &[3, 56, 55, 8, 7, 8]); // AtomicIAdd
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
    validate_spv(&w);
    w
}

fn mesh_two_tri_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0500, 0, 80, 0];
    spv_push(&mut w, 17, &[5283]);
    spv_push(&mut w, 10, &spv_str("SPV_EXT_mesh_shader"));
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![5365, 30];
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[30, 17, 1, 1, 1]);
    spv_push(&mut w, 16, &[30, 5298]);
    spv_push(&mut w, 16, &[30, 26, 6]); // OutputVertices 6
    spv_push(&mut w, 16, &[30, 5270, 2]); // OutputPrimitivesEXT 2
    spv_push(&mut w, 72, &[10, 0, 11, 0]);
    spv_push(&mut w, 71, &[10, 2]);
    spv_push(&mut w, 71, &[21, 11, 5296]);
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 21, &[3, 32, 0]);
    spv_push(&mut w, 22, &[4, 32]);
    spv_push(&mut w, 23, &[5, 4, 4]);
    spv_push(&mut w, 23, &[6, 3, 3]);
    for (id, v) in [(7, 0u32), (8, 1), (9, 2), (14, 3), (15, 4), (25, 5), (26, 6)] {
        spv_push(&mut w, 43, &[3, id, v]);
    }
    spv_push(&mut w, 43, &[4, 16, (-1.0f32).to_bits()]);
    spv_push(&mut w, 43, &[4, 17, 3.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 18, 0.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 19, 1.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 27, 2.0f32.to_bits()]);
    spv_push(&mut w, 43, &[4, 28, 4.0f32.to_bits()]);
    spv_push(&mut w, 44, &[5, 40, 16, 16, 18, 19]); // (-1, -1, 0, 1)
    spv_push(&mut w, 44, &[5, 41, 17, 16, 18, 19]); // ( 3, -1, 0, 1)
    spv_push(&mut w, 44, &[5, 42, 16, 17, 18, 19]); // (-1,  3, 0, 1)
    spv_push(&mut w, 44, &[5, 43, 27, 27, 18, 19]); // ( 2,  2, 0, 1)
    spv_push(&mut w, 44, &[5, 44, 28, 27, 18, 19]); // ( 4,  2, 0, 1)
    spv_push(&mut w, 44, &[5, 45, 27, 28, 18, 19]); // ( 2,  4, 0, 1)
    spv_push(&mut w, 44, &[6, 46, 7, 8, 9]); // (0, 1, 2)
    spv_push(&mut w, 44, &[6, 47, 14, 15, 25]); // (3, 4, 5)
    spv_push(&mut w, 30, &[10, 5]);
    spv_push(&mut w, 28, &[11, 10, 26]); // array<struct, 6>
    spv_push(&mut w, 32, &[12, 3, 11]);
    spv_push(&mut w, 32, &[13, 3, 5]);
    spv_push(&mut w, 28, &[22, 6, 9]); // array<uvec3, 2>
    spv_push(&mut w, 32, &[23, 3, 22]);
    spv_push(&mut w, 32, &[24, 3, 6]);
    spv_push(&mut w, 59, &[12, 20, 3]);
    spv_push(&mut w, 59, &[23, 21, 3]);
    spv_push(&mut w, 54, &[1, 30, 0, 2]);
    spv_push(&mut w, 248, &[31]);
    spv_push(&mut w, 5295, &[26, 9]); // SetMeshOutputsEXT(6, 2)
    for (k, (idx_id, val_id)) in [
        (7, 40),
        (8, 41),
        (9, 42),
        (14, 43),
        (15, 44),
        (25, 45),
    ]
    .into_iter()
    .enumerate()
    {
        let pid = 50 + k as u32;
        spv_push(&mut w, 65, &[13, pid, 20, idx_id, 7]);
        spv_push(&mut w, 62, &[pid, val_id]);
    }
    spv_push(&mut w, 65, &[24, 60, 21, 7]);
    spv_push(&mut w, 62, &[60, 46]);
    spv_push(&mut w, 65, &[24, 61, 21, 8]);
    spv_push(&mut w, 62, &[61, 47]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

pub(super) fn tess_tri_tcs_level_spirv(level: f32) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 50, 0];
    spv_push(&mut w, 17, &[3]);
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![1, 10];
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22, 23, 24]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 26, 3]);
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 0]);
    spv_push(&mut w, 71, &[22, 11, 8]);
    spv_push(&mut w, 71, &[23, 15]);
    spv_push(&mut w, 71, &[23, 11, 11]);
    spv_push(&mut w, 71, &[24, 15]);
    spv_push(&mut w, 71, &[24, 11, 12]);
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 21, &[5, 32, 1]);
    spv_push(&mut w, 43, &[5, 6, 3]);
    spv_push(&mut w, 43, &[5, 7, 4]);
    spv_push(&mut w, 43, &[5, 8, 2]);
    spv_push(&mut w, 43, &[3, 9, level.to_bits()]);
    spv_push(&mut w, 28, &[11, 4, 6]);
    spv_push(&mut w, 28, &[12, 3, 7]);
    spv_push(&mut w, 28, &[13, 3, 8]);
    spv_push(&mut w, 32, &[14, 1, 11]);
    spv_push(&mut w, 32, &[15, 3, 11]);
    spv_push(&mut w, 32, &[16, 1, 4]);
    spv_push(&mut w, 32, &[17, 3, 4]);
    spv_push(&mut w, 32, &[18, 1, 5]);
    spv_push(&mut w, 32, &[25, 3, 12]);
    spv_push(&mut w, 32, &[26, 3, 13]);
    spv_push(&mut w, 59, &[14, 20, 1]);
    spv_push(&mut w, 59, &[15, 21, 3]);
    spv_push(&mut w, 59, &[18, 22, 1]);
    spv_push(&mut w, 59, &[25, 23, 3]);
    spv_push(&mut w, 59, &[26, 24, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 22]);
    spv_push(&mut w, 65, &[16, 32, 20, 31]);
    spv_push(&mut w, 61, &[4, 33, 32]);
    spv_push(&mut w, 65, &[17, 34, 21, 31]);
    spv_push(&mut w, 62, &[34, 33]);
    spv_push(&mut w, 80, &[12, 35, 9, 9, 9, 9]);
    spv_push(&mut w, 80, &[13, 36, 9, 9]);
    spv_push(&mut w, 62, &[23, 35]);
    spv_push(&mut w, 62, &[24, 36]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

pub(super) fn tess_tri_tes_spacing_spirv(spacing_mode: u32) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 60, 0];
    spv_push(&mut w, 17, &[3]);
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![2, 10];
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 22]); // Triangles
    spv_push(&mut w, 16, &[10, spacing_mode]); // 2=FractionalEven, 3=FractionalOdd
    spv_push(&mut w, 16, &[10, 5]); // VertexOrderCcw
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 13]);
    spv_push(&mut w, 71, &[22, 11, 0]);
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 23, &[5, 3, 3]);
    spv_push(&mut w, 21, &[6, 32, 0]);
    spv_push(&mut w, 43, &[6, 7, 0]);
    spv_push(&mut w, 43, &[6, 8, 1]);
    spv_push(&mut w, 43, &[6, 9, 2]);
    spv_push(&mut w, 43, &[6, 11, 3]);
    spv_push(&mut w, 28, &[12, 4, 11]);
    spv_push(&mut w, 32, &[13, 1, 12]);
    spv_push(&mut w, 32, &[14, 1, 4]);
    spv_push(&mut w, 32, &[15, 1, 5]);
    spv_push(&mut w, 32, &[16, 3, 4]);
    spv_push(&mut w, 59, &[13, 20, 1]);
    spv_push(&mut w, 59, &[15, 21, 1]);
    spv_push(&mut w, 59, &[16, 22, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 21]);
    spv_push(&mut w, 81, &[3, 32, 31, 0]);
    spv_push(&mut w, 81, &[3, 33, 31, 1]);
    spv_push(&mut w, 81, &[3, 34, 31, 2]);
    spv_push(&mut w, 65, &[14, 35, 20, 7]);
    spv_push(&mut w, 61, &[4, 36, 35]);
    spv_push(&mut w, 65, &[14, 37, 20, 8]);
    spv_push(&mut w, 61, &[4, 38, 37]);
    spv_push(&mut w, 65, &[14, 39, 20, 9]);
    spv_push(&mut w, 61, &[4, 40, 39]);
    spv_push(&mut w, 142, &[4, 41, 36, 32]);
    spv_push(&mut w, 142, &[4, 42, 38, 33]);
    spv_push(&mut w, 142, &[4, 43, 40, 34]);
    spv_push(&mut w, 129, &[4, 44, 41, 42]);
    spv_push(&mut w, 129, &[4, 45, 44, 43]);
    spv_push(&mut w, 62, &[22, 45]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_mesh_shader_apple9_large_grid() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("mesh-large-grid");
    let ts_spv = task_emit_grid_spirv(2048, 1, 1);
    let ms_spv = mesh_count_ssbo_spirv();
    let fs_spv = wgsl_to_spirv(
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(0.0, 0.0, 1.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    unsafe {
        let (inst, phys, dev, queue) =
            create_device_with_exts(&[c"VK_EXT_mesh_shader".as_ptr()]);
        #[repr(C)]
        struct MeshProps {
            s_type: u32,
            p_next: *mut c_void,
            vals: [u32; 35],
        }
        let mut mp = MeshProps {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_PROPERTIES_EXT,
            p_next: null_mut(),
            vals: [0; 35],
        };
        let mut p2 = VkPhysicalDeviceProperties2 {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
            p_next: (&mut mp as *mut MeshProps).cast(),
            properties: std::mem::zeroed(),
        };
        vk_get_physical_device_properties2(phys, &mut p2);
        if mp.vals[11] < 2048 {
            assert_eq!(mp.vals[11], 1024);
            vk_destroy_device(dev, null());
            vk_destroy_instance(inst, null());
            return;
        }
        assert_eq!(mp.vals[11], 1_048_575);
        assert_eq!([mp.vals[12], mp.vals[13], mp.vals[14]], [65_535; 3]);

        let (ssbo, ssbo_mem) = alloc_host_buffer(dev, 64, 0x20); // STORAGE_BUFFER
        write_mem(dev, ssbo_mem, 0, &0u32.to_le_bytes());
        let dsl = make_dsl(
            dev,
            &[VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_MESH_BIT_EXT,
                p_immutable_samplers: null(),
            }],
            null(),
        );
        let ds = alloc_set(dev, dsl);
        let bi = VkDescriptorBufferInfo {
            buffer: ssbo,
            offset: 0,
            range: 4,
        };
        let wd = VkWriteDescriptorSet {
            s_type: 35,
            p_next: null(),
            dst_set: ds,
            dst_binding: 0,
            dst_array_element: 0,
            descriptor_count: 1,
            descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            p_image_info: null(),
            p_buffer_info: &bi,
            p_texel_buffer_view: null(),
        };
        vk_update_descriptor_sets(dev, 1, &wd, 0, null());
        let pl = make_pl(dev, &[dsl], 0);
        let ts_sm = make_sm(dev, &ts_spv);
        let ms_sm = make_sm(dev, &ms_spv);
        let fs_sm = make_sm(dev, &fs_spv);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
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
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_TASK_BIT_EXT,
                module: ts_sm,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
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
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: &dr as *const _ as *const c_void,
                    flags: 0,
                    stage_count: 3,
                    p_stages: stages.as_ptr(),
                    p_vertex_input_state: null(),
                    p_input_assembly_state: null(),
                    p_tessellation_state: null(),
                    p_viewport_state: null(),
                    p_rasterization_state: null(),
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: null(),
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
        let (_img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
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
                    offset: VkOffset2D::default(),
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
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pl, 0, 1, &ds, 0, null());
        vk_cmd_draw_mesh_tasks_ext(cmd, 1, 1, 1);
        vk_cmd_end_rendering(cmd);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        assert_eq!(read_mem_u32(dev, ssbo_mem, 1)[0], 2048);
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_tessellation_fractional_spacing() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("tess-frac");
    let vs = geom_vs_spirv();
    let tcs = tess_tri_tcs_level_spirv(2.5);
    let tes_even = tess_tri_tes_spacing_spirv(2); // SpacingFractionalEven
    let tes_odd = tess_tri_tes_spacing_spirv(3); // SpacingFractionalOdd
    let gs = geom_gs_spirv();
    let gfs = geom_fs_spirv();
    let fs = wgsl_to_spirv(
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(0.0, 1.0, 0.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let vsm = make_sm(dev, &vs);
        let tcsm = make_sm(dev, &tcs);
        let gsm = make_sm(dev, &gs);
        let gfsm = make_sm(dev, &gfs);
        let fsm = make_sm(dev, &fs);
        let pl = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription {
            binding: 0,
            stride: 16,
            input_rate: 0,
        };
        let va_desc = VkVertexInputAttributeDescription {
            location: 0,
            binding: 0,
            format: 109,
            offset: 0,
        };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19,
            p_next: null(),
            flags: 0,
            vertex_binding_description_count: 1,
            p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1,
            p_vertex_attribute_descriptions: &va_desc,
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20,
            p_next: null(),
            flags: 0,
            topology: 10,
            primitive_restart_enable: 0,
        };
        let ts = VkPipelineTessellationStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            patch_control_points: 3,
        };
        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [3.0, -1.0, 0.0, 1.0],
            [-1.0, 3.0, 0.0, 1.0],
        ];
        let (vb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(
            dev,
            queue,
            vb,
            std::slice::from_raw_parts(verts.as_ptr() as *const u8, 48),
        );
        let mut qp = 0u64;
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS,
                    query_count: 4,
                    pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_ALL_CORE_MASK,
                },
                null(),
                &mut qp,
            ),
            VK_SUCCESS
        );
        let mut pipes = Vec::new();
        for tes_spv in [&tes_even, &tes_odd] {
            let tesm = make_sm(dev, tes_spv);
            let s4 = [
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_VERTEX_BIT,
                    module: vsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT,
                    module: tcsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT,
                    module: tesm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                    module: fsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
            ];
            let s5 = [
                s4[0],
                s4[1],
                s4[2],
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_GEOMETRY_BIT,
                    module: gsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
                VkPipelineShaderStageCreateInfo {
                    s_type: 18,
                    p_next: null(),
                    flags: 0,
                    stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                    module: gfsm,
                    p_name: c"main".as_ptr(),
                    p_specialization_info: null(),
                },
            ];
            for stages in [&s4[..], &s5[..]] {
                let mut p = 0u64;
                assert_eq!(
                    vk_create_graphics_pipelines(
                        dev,
                        0,
                        1,
                        &VkGraphicsPipelineCreateInfo {
                            s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                            p_next: &dr as *const _ as *const c_void,
                            flags: 0,
                            stage_count: stages.len() as u32,
                            p_stages: stages.as_ptr(),
                            p_vertex_input_state: &vi,
                            p_input_assembly_state: &ia,
                            p_tessellation_state: &ts as *const _ as *const c_void,
                            p_viewport_state: null(),
                            p_rasterization_state: null(),
                            p_multisample_state: null(),
                            p_depth_stencil_state: null(),
                            p_color_blend_state: null(),
                            p_dynamic_state: null(),
                            layout: pl,
                            render_pass: 0,
                            subpass: 0,
                            base_pipeline_handle: 0,
                            base_pipeline_index: -1,
                        },
                        null(),
                        &mut p,
                    ),
                    VK_SUCCESS
                );
                pipes.push(p);
            }
        }
        // (q_idx, expected_clip_inv, expected_tes_inv, expected_gs_prims)
        // Standalone Metal 4 tessellation invokes `TessEvalCompute` once per emitted vertex
        // (`24 * 3 = 72`, `13 * 3 = 39`), matching `tess+geom`.
        let checks = [(0u32, 24u64, 72u64, 0u64), (1, 24, 72, 24), (2, 13, 39, 0), (3, 13, 39, 13)];
        for (q_idx, exp_ci, exp_tes, exp_gp) in checks {
            let (img, view) = make_simple_render_target(dev, 8, 8);
            let (_cp, cmd) = new_cmd(dev);
            assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
            vk_cmd_reset_query_pool(cmd, qp, q_idx, 1);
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
                        offset: VkOffset2D::default(),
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
            vk_cmd_begin_query(cmd, qp, q_idx, 0);
            vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipes[q_idx as usize]);
            vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
            vk_cmd_draw(cmd, 3, 1, 0, 0);
            vk_cmd_end_query(cmd, qp, q_idx);
            vk_cmd_end_rendering(cmd);
            assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
            submit_one_and_wait(dev, queue, cmd);
            let px = readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4);
            assert_ne!(px, [0, 0, 0, 0], "fractional spacing case {q_idx} drew blank pixel");
            let mut got = [0u64; 11];
            assert_eq!(
                vk_get_query_pool_results(
                    dev,
                    qp,
                    q_idx,
                    1,
                    std::mem::size_of_val(&got),
                    got.as_mut_ptr().cast(),
                    88,
                    VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT,
                ),
                VK_SUCCESS
            );
            let mut lit = 0u32;
            for py in 0..8 {
                for px_i in 0..8 {
                    if readback_pixel_rgba8(dev, queue, img, 8, 8, px_i, py) != [0, 0, 0, 0] {
                        lit += 1;
                    }
                }
            }
            assert_eq!(lit, 64, "case {q_idx} lit={lit} got={got:?}");
            assert_eq!(got[4], exp_gp, "case {q_idx} gs_prims");
            assert_eq!(got[5], exp_ci, "case {q_idx} clip_inv");
            assert!(got[6] > 0, "case {q_idx} clip_prims should be > 0, got {}", got[6]);
            assert_eq!(got[7], 64, "case {q_idx} frag_inv (lit={lit} got={got:?})");
            assert_eq!(got[9], exp_tes, "case {q_idx} tes_inv");
        }
        vk_destroy_query_pool(dev, qp, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_pipeline_statistics_clip_and_fragment() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("pstats-all11");
    let vs_pos = geom_vs_spirv();
    let vs_idx = wgsl_to_spirv(
        r#"
@vertex fn main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>, 4>(
        vec2<f32>(9.0, 9.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0)
    );
    return vec4<f32>(p[i], 0.0, 1.0);
}
"#,
        naga::ShaderStage::Vertex,
        "main",
    );
    let fs_solid = wgsl_to_spirv(
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    let fs_discard = wgsl_to_spirv(
        "@fragment fn main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> { if (p.x < 4.0) { discard; } return vec4<f32>(0.0, 1.0, 0.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    let gs = geom_gs_spirv();
    let gfs = geom_fs_spirv();
    let qtcs = tess_quad_tcs_spirv(2.0);
    let qtes = tess_quad_tes_spirv();
    let ms2 = mesh_two_tri_spirv();

    unsafe {
        let (inst, _phys, dev, queue) =
            create_device_with_exts(&[c"VK_EXT_mesh_shader".as_ptr()]);
        let pl = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &fmt,
            depth_attachment_format: 126, // D32_SFLOAT
            stencil_attachment_format: 0,
        };
        let dr_nodepth = VkPipelineRenderingCreateInfo {
            depth_attachment_format: 0,
            ..dr
        };
        let vsm = make_sm(dev, &vs_pos);
        let vidxm = make_sm(dev, &vs_idx);
        let fsm = make_sm(dev, &fs_solid);
        let fdism = make_sm(dev, &fs_discard);
        let gsm = make_sm(dev, &gs);
        let gfsm = make_sm(dev, &gfs);
        let qtcsm = make_sm(dev, &qtcs);
        let qtesm = make_sm(dev, &qtes);
        let ms2m = make_sm(dev, &ms2);
        let vb_desc = VkVertexInputBindingDescription {
            binding: 0,
            stride: 16,
            input_rate: 0,
        };
        let va_desc = VkVertexInputAttributeDescription {
            location: 0,
            binding: 0,
            format: 109,
            offset: 0,
        };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19,
            p_next: null(),
            flags: 0,
            vertex_binding_description_count: 1,
            p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1,
            p_vertex_attribute_descriptions: &va_desc,
        };
        let ia_tri = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20,
            p_next: null(),
            flags: 0,
            topology: 3,
            primitive_restart_enable: 0,
        };
        let ia_patch = VkPipelineInputAssemblyStateCreateInfo {
            topology: 10,
            ..ia_tri
        };
        let ts_quad = VkPipelineTessellationStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            patch_control_points: 4,
        };
        let mk_stage = |stage: u32, module: u64| VkPipelineShaderStageCreateInfo {
            s_type: 18,
            p_next: null(),
            flags: 0,
            stage,
            module,
            p_name: c"main".as_ptr(),
            p_specialization_info: null(),
        };
        let mk_pipe = |stages: &[VkPipelineShaderStageCreateInfo],
                       vi_p: *const VkPipelineVertexInputStateCreateInfo,
                       ia_p: *const VkPipelineInputAssemblyStateCreateInfo,
                       ts_p: *const c_void,
                       rs_p: *const VkPipelineRasterizationStateCreateInfo,
                       ds_p: *const VkPipelineDepthStencilStateCreateInfo,
                       dr_r: &VkPipelineRenderingCreateInfo|
         -> u64 {
            let mut p = 0u64;
            assert_eq!(
                vk_create_graphics_pipelines(
                    dev,
                    0,
                    1,
                    &VkGraphicsPipelineCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                        p_next: dr_r as *const _ as *const c_void,
                        flags: 0,
                        stage_count: stages.len() as u32,
                        p_stages: stages.as_ptr(),
                        p_vertex_input_state: vi_p,
                        p_input_assembly_state: ia_p,
                        p_tessellation_state: ts_p,
                        p_viewport_state: null(),
                        p_rasterization_state: rs_p,
                        p_multisample_state: null(),
                        p_depth_stencil_state: ds_p,
                        p_color_blend_state: null(),
                        p_dynamic_state: null(),
                        layout: pl,
                        render_pass: 0,
                        subpass: 0,
                        base_pipeline_handle: 0,
                        base_pipeline_index: -1,
                    },
                    null(),
                    &mut p,
                ),
                VK_SUCCESS
            );
            p
        };
        let rs_clamp = VkPipelineRasterizationStateCreateInfo {
            s_type: 23,
            p_next: null(),
            flags: 0,
            depth_clamp_enable: VK_TRUE,
            rasterizer_discard_enable: VK_FALSE,
            polygon_mode: 0,
            cull_mode: 0,
            front_face: 0,
            depth_bias_enable: VK_FALSE,
            depth_bias_constant_factor: 0.0,
            depth_bias_clamp: 0.0,
            depth_bias_slope_factor: 0.0,
            line_width: 1.0,
        };
        let ds_less = VkPipelineDepthStencilStateCreateInfo {
            s_type: 25,
            p_next: null(),
            flags: 0,
            depth_test_enable: VK_TRUE,
            depth_write_enable: VK_FALSE,
            depth_compare_op: 1, // LESS
            depth_bounds_test_enable: VK_FALSE,
            stencil_test_enable: VK_FALSE,
            front: VkStencilOpState::default(),
            back: VkStencilOpState::default(),
            min_depth_bounds: 0.0,
            max_depth_bounds: 1.0,
        };
        let p_gfx = mk_pipe(
            &[mk_stage(VK_SHADER_STAGE_VERTEX_BIT, vsm), mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, fsm)],
            &vi, &ia_tri, null(), null(), null(), &dr,
        );
        let p_idx = mk_pipe(
            &[mk_stage(VK_SHADER_STAGE_VERTEX_BIT, vidxm), mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, fsm)],
            null(), &ia_tri, null(), null(), null(), &dr,
        );
        let p_dis = mk_pipe(
            &[mk_stage(VK_SHADER_STAGE_VERTEX_BIT, vsm), mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, fdism)],
            &vi, &ia_tri, null(), null(), null(), &dr,
        );
        let p_depth = mk_pipe(
            &[mk_stage(VK_SHADER_STAGE_VERTEX_BIT, vsm), mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, fsm)],
            &vi, &ia_tri, null(), null(), &ds_less, &dr,
        );
        let p_clamp = mk_pipe(
            &[mk_stage(VK_SHADER_STAGE_VERTEX_BIT, vsm), mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, fsm)],
            &vi, &ia_tri, null(), &rs_clamp, null(), &dr,
        );
        let p_geom = mk_pipe(
            &[
                mk_stage(VK_SHADER_STAGE_VERTEX_BIT, vsm),
                mk_stage(VK_SHADER_STAGE_GEOMETRY_BIT, gsm),
                mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, gfsm),
            ],
            &vi, &ia_tri, null(), null(), null(), &dr_nodepth,
        );
        let p_tess = mk_pipe(
            &[
                mk_stage(VK_SHADER_STAGE_VERTEX_BIT, vsm),
                mk_stage(VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, qtcsm),
                mk_stage(VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, qtesm),
                mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, fsm),
            ],
            &vi, &ia_patch, &ts_quad as *const _ as *const c_void, null(), null(), &dr_nodepth,
        );
        let p_tg = mk_pipe(
            &[
                mk_stage(VK_SHADER_STAGE_VERTEX_BIT, vsm),
                mk_stage(VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, qtcsm),
                mk_stage(VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, qtesm),
                mk_stage(VK_SHADER_STAGE_GEOMETRY_BIT, gsm),
                mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, gfsm),
            ],
            &vi, &ia_patch, &ts_quad as *const _ as *const c_void, null(), null(), &dr_nodepth,
        );
        let p_mesh = mk_pipe(
            &[mk_stage(VK_SHADER_STAGE_MESH_BIT_EXT, ms2m), mk_stage(VK_SHADER_STAGE_FRAGMENT_BIT, fsm)],
            null(), null(), null(), null(), null(), &dr_nodepth,
        );

        let verts: [[f32; 4]; 22] = [
            // 0..3: fullscreen triangle (clips to 2 tris)
            [-1.0, -1.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0],
            // 3..6: single pixel (0,0) center (-0.875, -0.875)
            [-0.98, -0.98, 0.0, 1.0], [-0.72, -0.98, 0.0, 1.0], [-0.98, -0.72, 0.0, 1.0],
            // 6..9: outside frustum
            [2.0, 2.0, 0.0, 1.0], [4.0, 2.0, 0.0, 1.0], [2.0, 4.0, 0.0, 1.0],
            // 9..12: behind depth 0.5 (z = 0.8)
            [-1.0, -1.0, 0.8, 1.0], [3.0, -1.0, 0.8, 1.0], [-1.0, 3.0, 0.8, 1.0],
            // 12..15: beyond far plane (z = 2.0)
            [-1.0, -1.0, 2.0, 1.0], [3.0, -1.0, 2.0, 1.0], [-1.0, 3.0, 2.0, 1.0],
            // 15..19: unit quad [-1, 1]^2
            [-1.0, -1.0, 0.0, 1.0], [1.0, -1.0, 0.0, 1.0], [1.0, 1.0, 0.0, 1.0], [-1.0, 1.0, 0.0, 1.0],
            // 19..22: single pixel (1,1) bottom-right of 2x2 quad (lane 0 is helper!)
            [-0.73, -0.73, 0.0, 1.0], [-0.47, -0.73, 0.0, 1.0], [-0.73, -0.47, 0.0, 1.0],
        ];
        let (vb, _) = alloc_typed_buffer(dev, 512, 0x82, 2);
        copy_to_private(
            dev,
            queue,
            vb,
            std::slice::from_raw_parts(verts.as_ptr() as *const u8, std::mem::size_of_val(&verts)),
        );
        let idxs: [u32; 3] = [0, 1, 2];
        let (ib, _) = alloc_typed_buffer(dev, 64, 0x42, 2);
        copy_to_private(dev, queue, ib, std::slice::from_raw_parts(idxs.as_ptr() as *const u8, 12));
        let ind: [u32; 4] = [3, 1, 0, 0];
        let (ind_buf, _) = alloc_typed_buffer(dev, 64, 0x102, 2);
        copy_to_private(dev, queue, ind_buf, std::slice::from_raw_parts(ind.as_ptr() as *const u8, 16));

        const NQ: u32 = 13;
        let mut qp = 0u64;
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS,
                    query_count: NQ,
                    pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_ALL_CORE_MASK,
                },
                null(),
                &mut qp,
            ),
            VK_SUCCESS
        );
        let (_cimg, cview) = make_simple_render_target(dev, 8, 8);
        let (_dimg, _, dview) =
            alloc_image_2d(dev, 8, 8, 126, 1, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, 0);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_reset_query_pool(cmd, qp, 0, NQ);
        let catt = VkRenderingAttachmentInfo {
            s_type: 0,
            p_next: null(),
            image_view: cview,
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
        let datt = VkRenderingAttachmentInfo {
            s_type: 0,
            p_next: null(),
            image_view: dview,
            image_layout: 3,
            resolve_mode: 0,
            resolve_image_view: 0,
            resolve_image_layout: 0,
            load_op: 1,
            store_op: 0,
            clear_value: VkClearValue {
                depth_stencil: VkClearDepthStencilValue {
                    depth: 0.5,
                    stencil: 0,
                },
            },
        };
        let ri = VkRenderingInfo {
            s_type: 0,
            p_next: null(),
            flags: 0,
            render_area: VkRect2D {
                offset: VkOffset2D::default(),
                extent: VkExtent2D {
                    width: 8,
                    height: 8,
                },
            },
            layer_count: 1,
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachments: &catt,
            p_depth_attachment: &datt,
            p_stencil_attachment: null(),
        };
        vk_cmd_begin_rendering(cmd, &ri);
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        // 0: fullscreen gfx
        vk_cmd_begin_query(cmd, qp, 0, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_gfx);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 0);
        // 1: single pixel gfx (excludes 2x2 quad helper threads)
        vk_cmd_begin_query(cmd, qp, 1, 0);
        vk_cmd_draw(cmd, 3, 1, 3, 0);
        vk_cmd_end_query(cmd, qp, 1);
        // 2: outside frustum gfx
        vk_cmd_begin_query(cmd, qp, 2, 0);
        vk_cmd_draw(cmd, 3, 1, 6, 0);
        vk_cmd_end_query(cmd, qp, 2);
        // 3: discard half of fullscreen (still counts all 64 invocations)
        vk_cmd_begin_query(cmd, qp, 3, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_dis);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 3);
        // 4: occluded by depth 0.5 (early depth reject -> 0 fragments)
        vk_cmd_begin_query(cmd, qp, 4, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_depth);
        vk_cmd_draw(cmd, 3, 1, 9, 0);
        vk_cmd_end_query(cmd, qp, 4);
        // 5: beyond far plane without clamp -> 0 clipped prims
        vk_cmd_begin_query(cmd, qp, 5, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_gfx);
        vk_cmd_draw(cmd, 3, 1, 12, 0);
        vk_cmd_end_query(cmd, qp, 5);
        // 6: beyond far plane with depth clamp -> 2 clipped prims, 64 fragments
        vk_cmd_begin_query(cmd, qp, 6, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_clamp);
        vk_cmd_draw(cmd, 3, 1, 12, 0);
        vk_cmd_end_query(cmd, qp, 6);
        // 7: indexed with vertex_offset = 1 via VertexIndex
        vk_cmd_begin_query(cmd, qp, 7, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_idx);
        vk_cmd_bind_index_buffer(cmd, ib, 0, 1); // UINT32
        vk_cmd_draw_indexed(cmd, 3, 1, 0, 1, 0);
        vk_cmd_end_query(cmd, qp, 7);
        // 8: indirect fullscreen draw
        vk_cmd_begin_query(cmd, qp, 8, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_gfx);
        vk_cmd_draw_indirect(cmd, ind_buf, 0, 1, 16);
        vk_cmd_end_query(cmd, qp, 8);
        // 12: single pixel (1,1) (bottom-right of 2x2 quad; lane 0 is a helper thread)
        vk_cmd_begin_query(cmd, qp, 12, 0);
        vk_cmd_draw(cmd, 3, 1, 19, 0);
        vk_cmd_end_query(cmd, qp, 12);
        vk_cmd_end_rendering(cmd);

        let ri_nd = VkRenderingInfo {
            p_depth_attachment: null(),
            ..ri
        };
        vk_cmd_begin_rendering(cmd, &ri_nd);
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        // 9: geometry fullscreen
        vk_cmd_begin_query(cmd, qp, 9, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_geom);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 9);
        // 10: tessellation unit quad (level 2 -> 8 tris inside frustum, 64 frags)
        vk_cmd_begin_query(cmd, qp, 10, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_tess);
        vk_cmd_draw(cmd, 4, 1, 15, 0);
        vk_cmd_end_query(cmd, qp, 10);
        // 11: mesh 2 tris (1 fullscreen -> 2 clipped, 1 outside -> 0 clipped)
        vk_cmd_begin_query(cmd, qp, 11, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_mesh);
        vk_cmd_draw_mesh_tasks_ext(cmd, 1, 1, 1);
        vk_cmd_end_query(cmd, qp, 11);
        vk_cmd_end_rendering(cmd);

        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        let mut got = [[0u64; 11]; NQ as usize];
        assert_eq!(
            vk_get_query_pool_results(
                dev,
                qp,
                0,
                NQ,
                std::mem::size_of_val(&got),
                got.as_mut_ptr().cast(),
                88,
                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT,
            ),
            VK_SUCCESS
        );
        // (clip_inv, clip_prim, frag_inv)
        let exp: [(u64, u64, u64); NQ as usize] = [
            (1, 2, 64), // 0: fullscreen gfx
            (1, 1, 1),  // 1: single pixel gfx
            (1, 0, 0),  // 2: outside gfx
            (1, 2, 64), // 3: discard half gfx
            (1, 2, 0),  // 4: occluded depth gfx
            (1, 0, 0),  // 5: beyond far no clamp
            (1, 2, 64), // 6: beyond far with clamp
            (1, 2, 64), // 7: indexed VertexIndex + vertex_offset
            (1, 2, 64), // 8: indirect fullscreen
            (1, 2, 64), // 9: geometry fullscreen
            (8, 8, 64), // 10: tessellation unit quad
            (2, 2, 64), // 11: mesh 2 tris
            (1, 1, 1),  // 12: single pixel (1,1) helper-lane-0 quad
        ];
        for (i, &(ci, cp, fi)) in exp.iter().enumerate() {
            assert_eq!(
                (got[i][5], got[i][6], got[i][7]),
                (ci, cp, fi),
                "query {i} mismatch (full={:?})",
                got[i]
            );
        }

        // Verify combined tess+geom (reuse query 0).
        let (_cp3, cmd3) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd3, null()), VK_SUCCESS);
        vk_cmd_reset_query_pool(cmd3, qp, 0, 1);
        vk_cmd_begin_rendering(cmd3, &ri_nd);
        vk_cmd_bind_vertex_buffers(cmd3, 0, 1, &vb, &0u64);
        vk_cmd_begin_query(cmd3, qp, 0, 0);
        vk_cmd_bind_pipeline(cmd3, VK_PIPELINE_BIND_POINT_GRAPHICS, p_tg);
        vk_cmd_draw(cmd3, 4, 1, 15, 0);
        vk_cmd_end_query(cmd3, qp, 0);
        vk_cmd_end_rendering(cmd3);
        assert_eq!(vk_end_command_buffer(cmd3), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd3);
        let mut tg_got = [0u64; 11];
        assert_eq!(
            vk_get_query_pool_results(
                dev,
                qp,
                0,
                1,
                std::mem::size_of_val(&tg_got),
                tg_got.as_mut_ptr().cast(),
                88,
                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT,
            ),
            VK_SUCCESS
        );
        assert_eq!((tg_got[5], tg_got[6], tg_got[7]), (8, 8, 64), "tess+geom={tg_got:?}");

        vk_destroy_query_pool(dev, qp, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}


#[test]
fn gpu_geometry_multi_prim_compaction_and_stats() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("geom-compact");
    let vs = geom_vs_spirv();
    let gs = geom_gs_spirv();
    let fs = geom_fs_spirv();
    let tcs0 = tess_tri_tcs_level_spirv(0.0);
    let tcs1 = tess_tri_tcs_level_spirv(1.0);
    let tes = tess_tes_spirv();
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let vsm = make_sm(dev, &vs);
        let gsm = make_sm(dev, &gs);
        let fsm = make_sm(dev, &fs);
        let tcs0m = make_sm(dev, &tcs0);
        let tcs1m = make_sm(dev, &tcs1);
        let tesm = make_sm(dev, &tes);
        let pl = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription {
            binding: 0,
            stride: 16,
            input_rate: 0,
        };
        let va_desc = VkVertexInputAttributeDescription {
            location: 0,
            binding: 0,
            format: 109,
            offset: 0,
        };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19,
            p_next: null(),
            flags: 0,
            vertex_binding_description_count: 1,
            p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1,
            p_vertex_attribute_descriptions: &va_desc,
        };
        let ia_tri = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20,
            p_next: null(),
            flags: 0,
            topology: 3,
            primitive_restart_enable: 0,
        };
        let ia_patch = VkPipelineInputAssemblyStateCreateInfo {
            topology: 10,
            ..ia_tri
        };
        let ts = VkPipelineTessellationStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            patch_control_points: 3,
        };
        let mk = |stage, module| VkPipelineShaderStageCreateInfo {
            s_type: 18,
            p_next: null(),
            flags: 0,
            stage,
            module,
            p_name: c"main".as_ptr(),
            p_specialization_info: null(),
        };
        let g_stages = [
            mk(VK_SHADER_STAGE_VERTEX_BIT, vsm),
            mk(VK_SHADER_STAGE_GEOMETRY_BIT, gsm),
            mk(VK_SHADER_STAGE_FRAGMENT_BIT, fsm),
        ];
        let mut p_geom = 0u64;
        assert_eq!(
            vk_create_graphics_pipelines(
                dev,
                0,
                1,
                &VkGraphicsPipelineCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                    p_next: &dr as *const _ as *const c_void,
                    flags: 0,
                    stage_count: 3,
                    p_stages: g_stages.as_ptr(),
                    p_vertex_input_state: &vi,
                    p_input_assembly_state: &ia_tri,
                    p_tessellation_state: null(),
                    p_viewport_state: null(),
                    p_rasterization_state: null(),
                    p_multisample_state: null(),
                    p_depth_stencil_state: null(),
                    p_color_blend_state: null(),
                    p_dynamic_state: null(),
                    layout: pl,
                    render_pass: 0,
                    subpass: 0,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut p_geom,
            ),
            VK_SUCCESS
        );
        let mk_tg = |tcsm| {
            let st = [
                mk(VK_SHADER_STAGE_VERTEX_BIT, vsm),
                mk(VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, tcsm),
                mk(VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, tesm),
                mk(VK_SHADER_STAGE_GEOMETRY_BIT, gsm),
                mk(VK_SHADER_STAGE_FRAGMENT_BIT, fsm),
            ];
            let mut p = 0u64;
            assert_eq!(
                vk_create_graphics_pipelines(
                    dev,
                    0,
                    1,
                    &VkGraphicsPipelineCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                        p_next: &dr as *const _ as *const c_void,
                        flags: 0,
                        stage_count: 5,
                        p_stages: st.as_ptr(),
                        p_vertex_input_state: &vi,
                        p_input_assembly_state: &ia_patch,
                        p_tessellation_state: &ts as *const _ as *const c_void,
                        p_viewport_state: null(),
                        p_rasterization_state: null(),
                        p_multisample_state: null(),
                        p_depth_stencil_state: null(),
                        p_color_blend_state: null(),
                        p_dynamic_state: null(),
                        layout: pl,
                        render_pass: 0,
                        subpass: 0,
                        base_pipeline_handle: 0,
                        base_pipeline_index: -1,
                    },
                    null(),
                    &mut p,
                ),
                VK_SUCCESS
            );
            p
        };
        let p_tg0 = mk_tg(tcs0m);
        let p_tg1 = mk_tg(tcs1m);

        // 600 triangles (> 256 to exercise multi-level prefix scan + single-draw compaction):
        // 300 fullscreen interleaved with 300 outside frustum.
        let mut verts: Vec<[f32; 4]> = Vec::with_capacity(600 * 3);
        for i in 0..600 {
            if i % 2 == 0 {
                verts.extend_from_slice(&[
                    [-1.0, -1.0, 0.0, 1.0],
                    [3.0, -1.0, 0.0, 1.0],
                    [-1.0, 3.0, 0.0, 1.0],
                ]);
            } else {
                verts.extend_from_slice(&[
                    [2.0, 2.0, 0.0, 1.0],
                    [4.0, 2.0, 0.0, 1.0],
                    [2.0, 4.0, 0.0, 1.0],
                ]);
            }
        }
        let vbytes = std::slice::from_raw_parts(verts.as_ptr() as *const u8, verts.len() * 16);
        let (vb, _) = alloc_typed_buffer(dev, vbytes.len() as u64, 0x82, 2);
        copy_to_private(dev, queue, vb, vbytes);

        let mut qp = 0u64;
        assert_eq!(
            vk_create_query_pool(
                dev,
                &VkQueryPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS,
                    query_count: 3,
                    pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_ALL_CORE_MASK,
                },
                null(),
                &mut qp,
            ),
            VK_SUCCESS
        );
        let (img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_reset_query_pool(cmd, qp, 0, 3);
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
                    offset: VkOffset2D::default(),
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
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        // 0: 600-tri geometry shader compaction + indirect clip stats
        vk_cmd_begin_query(cmd, qp, 0, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_geom);
        vk_cmd_draw(cmd, 600 * 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 0);
        // 1: 0-triangle culled tess+geom patch on zero-stall inline indirect path
        vk_cmd_begin_query(cmd, qp, 1, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_tg0);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 1);
        // 2: 600-patch tess+geom (level 1 -> exceeds inline worst-case budget; fallback + multi-level scan)
        vk_cmd_begin_query(cmd, qp, 2, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_tg1);
        vk_cmd_draw(cmd, 600 * 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 2);
        vk_cmd_end_rendering(cmd);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        assert_ne!(readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4), [0, 0, 0, 0]);

        let mut got = [[0u64; 11]; 3];
        assert_eq!(
            vk_get_query_pool_results(
                dev,
                qp,
                0,
                3,
                std::mem::size_of_val(&got),
                got.as_mut_ptr().cast(),
                88,
                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT,
            ),
            VK_SUCCESS
        );
        assert_eq!(
            (got[0][3], got[0][4], got[0][5], got[0][6], got[0][7]),
            (600, 600, 600, 600, 300 * 64),
            "600-tri geom={:?}",
            got[0]
        );
        assert_eq!(
            (got[1][3], got[1][4], got[1][5], got[1][6], got[1][7], got[1][8], got[1][9]),
            (0, 0, 0, 0, 0, 1, 0),
            "culled inline tess+geom={:?}",
            got[1]
        );
        assert_eq!(
            (got[2][3], got[2][4], got[2][5], got[2][6], got[2][7], got[2][8], got[2][9]),
            (600, 600, 600, 600, 300 * 64, 600, 1800),
            "600-patch fallback tess+geom={:?}",
            got[2]
        );
        vk_destroy_query_pool(dev, qp, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

fn rt_rgen_call_2d_spirv() -> Vec<u32> {
    // Raygen: call callable(0) with payload = 0; store payload into ssbo[id.y * size.x + id.x].
    let mut w = vec![0x0723_0203, 0x0001_0400, 0, 60, 0];
    spv_push(&mut w, 17, &[4479]); // RayTracingKHR
    spv_push(&mut w, 10, &spv_str("SPV_KHR_ray_tracing"));
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![5313, 10];
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22, 23]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 71, &[20, 34, 0]);
    spv_push(&mut w, 71, &[20, 33, 0]);
    spv_push(&mut w, 71, &[12, 2]); // Block
    spv_push(&mut w, 72, &[12, 0, 35, 0]);
    spv_push(&mut w, 71, &[11, 6, 4]); // ArrayStride 4
    spv_push(&mut w, 71, &[21, 11, 5319]); // LaunchIdKHR
    spv_push(&mut w, 71, &[22, 11, 5320]); // LaunchSizeKHR
    spv_push(&mut w, 71, &[23, 30, 0]); // Location 0
    spv_push(&mut w, 19, &[1]); // void
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 21, &[3, 32, 0]); // u32
    spv_push(&mut w, 23, &[4, 3, 3]); // uvec3
    spv_push(&mut w, 43, &[3, 5, 0]); // 0u
    spv_push(&mut w, 43, &[3, 6, 256]); // 256u
    spv_push(&mut w, 28, &[11, 3, 6]); // u32[256]
    spv_push(&mut w, 30, &[12, 11]); // struct { u32[256] }
    spv_push(&mut w, 32, &[13, 12, 12]); // ptr StorageBuffer struct
    spv_push(&mut w, 32, &[14, 12, 3]); // ptr StorageBuffer u32
    spv_push(&mut w, 32, &[15, 1, 4]); // ptr Input uvec3
    spv_push(&mut w, 32, &[16, 5328, 3]); // ptr CallableDataKHR u32
    spv_push(&mut w, 59, &[13, 20, 12]);
    spv_push(&mut w, 59, &[15, 21, 1]);
    spv_push(&mut w, 59, &[15, 22, 1]);
    spv_push(&mut w, 59, &[16, 23, 5328]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 62, &[23, 5]); // payload = 0
    spv_push(&mut w, 4446, &[5, 23]); // OpExecuteCallableKHR(0, payload)
    spv_push(&mut w, 61, &[3, 31, 23]); // res
    spv_push(&mut w, 61, &[4, 32, 21]); // id
    spv_push(&mut w, 61, &[4, 33, 22]); // size
    spv_push(&mut w, 81, &[3, 34, 32, 0]); // id.x
    spv_push(&mut w, 81, &[3, 35, 32, 1]); // id.y
    spv_push(&mut w, 81, &[3, 36, 33, 0]); // size.x
    spv_push(&mut w, 132, &[3, 37, 35, 36]); // id.y * size.x
    spv_push(&mut w, 128, &[3, 38, 37, 34]); // idx
    spv_push(&mut w, 65, &[14, 39, 20, 5, 38]);
    spv_push(&mut w, 62, &[39, 31]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

fn rt_callable_rec_spirv(target_depth: u32) -> Vec<u32> {
    // Callable: n = incoming + 1; if (n < target_depth) { out = n; call(0, out); incoming = out; } else { incoming = n; }
    let mut w = vec![0x0723_0203, 0x0001_0400, 0, 50, 0];
    spv_push(&mut w, 17, &[4479]);
    spv_push(&mut w, 10, &spv_str("SPV_KHR_ray_tracing"));
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![5318, 10]; // CallableKHR
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 71, &[20, 30, 0]); // IncomingCallableDataKHR loc 0
    spv_push(&mut w, 71, &[21, 30, 1]); // CallableDataKHR loc 1
    spv_push(&mut w, 19, &[1]); // void
    spv_push(&mut w, 20, &[2]); // bool
    spv_push(&mut w, 33, &[3, 1]); // fn()
    spv_push(&mut w, 21, &[4, 32, 0]); // u32
    spv_push(&mut w, 43, &[4, 5, 0]); // 0u
    spv_push(&mut w, 43, &[4, 6, 1]); // 1u
    spv_push(&mut w, 43, &[4, 7, target_depth]);
    spv_push(&mut w, 32, &[11, 5329, 4]); // ptr IncomingCallableDataKHR u32
    spv_push(&mut w, 32, &[12, 5328, 4]); // ptr CallableDataKHR u32
    spv_push(&mut w, 59, &[11, 20, 5329]);
    spv_push(&mut w, 59, &[12, 21, 5328]);
    spv_push(&mut w, 54, &[1, 10, 0, 3]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[4, 31, 20]); // incoming
    spv_push(&mut w, 128, &[4, 32, 31, 6]); // n = incoming + 1
    spv_push(&mut w, 176, &[2, 33, 32, 7]); // ULessThan n < target_depth
    spv_push(&mut w, 247, &[36, 0]); // SelectionMerge
    spv_push(&mut w, 250, &[33, 34, 35]);
    spv_push(&mut w, 248, &[34]);
    spv_push(&mut w, 62, &[21, 32]); // out = n
    spv_push(&mut w, 4446, &[5, 21]); // OpExecuteCallableKHR(0, out)
    spv_push(&mut w, 61, &[4, 37, 21]);
    spv_push(&mut w, 62, &[20, 37]);
    spv_push(&mut w, 249, &[36]);
    spv_push(&mut w, 248, &[35]);
    spv_push(&mut w, 62, &[20, 32]);
    spv_push(&mut w, 249, &[36]);
    spv_push(&mut w, 248, &[36]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_ray_tracing_recursive_depth_and_2d_tile() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("rt-depth-2d");
    unsafe {
        let (inst, phys, dev, queue) = create_device_with_exts(&[
            c"VK_KHR_acceleration_structure".as_ptr(),
            c"VK_KHR_ray_query".as_ptr(),
            c"VK_KHR_ray_tracing_pipeline".as_ptr(),
            c"VK_KHR_deferred_host_operations".as_ptr(),
        ]);
        if !supports_raytracing(phys) {
            vk_destroy_device(dev, null());
            vk_destroy_instance(inst, null());
            return;
        }
        #[repr(C)]
        struct RtProps {
            s_type: u32,
            p_next: *mut c_void,
            vals: [u32; 8],
        }
        let mut rtp = RtProps {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_TRACING_PIPELINE_PROPERTIES_KHR,
            p_next: null_mut(),
            vals: [0; 8],
        };
        let mut p2 = VkPhysicalDeviceProperties2 {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
            p_next: (&mut rtp as *mut RtProps).cast(),
            properties: std::mem::zeroed(),
        };
        vk_get_physical_device_properties2(phys, &mut p2);
        let max_depth = rtp.vals[1];
        assert!(max_depth >= 3, "unexpected maxRayRecursionDepth={max_depth}");
        let target_depth = if max_depth >= 6 {
            assert_eq!(max_depth, 8);
            5u32
        } else {
            2u32
        };

        let rgen = rt_rgen_call_2d_spirv();
        let call = rt_callable_rec_spirv(target_depth);
        let (out_buf, out_mem) = alloc_host_buffer(dev, 256 * 4, 0x20);
        let dsl = make_dsl(
            dev,
            &[VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_RAYGEN_BIT_KHR,
                p_immutable_samplers: null(),
            }],
            null(),
        );
        let pl = make_pl(dev, &[dsl], 0);
        let set = alloc_set(dev, dsl);
        let bo = VkDescriptorBufferInfo {
            buffer: out_buf,
            offset: 0,
            range: 256 * 4,
        };
        let wd = VkWriteDescriptorSet {
            s_type: 35,
            p_next: null(),
            dst_set: set,
            dst_binding: 0,
            dst_array_element: 0,
            descriptor_count: 1,
            descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            p_image_info: null(),
            p_buffer_info: &bo,
            p_texel_buffer_view: null(),
        };
        vk_update_descriptor_sets(dev, 1, &wd, 0, null());
        let sm_rg = make_sm(dev, &rgen);
        let sm_c = make_sm(dev, &call);
        let stages = [
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_RAYGEN_BIT_KHR,
                module: sm_rg,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            VkPipelineShaderStageCreateInfo {
                s_type: 18,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_CALLABLE_BIT_KHR,
                module: sm_c,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
        ];
        let groups = [
            VkRayTracingShaderGroupCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_RAY_TRACING_SHADER_GROUP_CREATE_INFO_KHR,
                p_next: null(),
                ty: VK_RAY_TRACING_SHADER_GROUP_TYPE_GENERAL_KHR,
                general_shader: 0,
                closest_hit_shader: VK_SHADER_UNUSED_KHR,
                any_hit_shader: VK_SHADER_UNUSED_KHR,
                intersection_shader: VK_SHADER_UNUSED_KHR,
                p_shader_group_capture_replay_handle: null(),
            },
            VkRayTracingShaderGroupCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_RAY_TRACING_SHADER_GROUP_CREATE_INFO_KHR,
                p_next: null(),
                ty: VK_RAY_TRACING_SHADER_GROUP_TYPE_GENERAL_KHR,
                general_shader: 1,
                closest_hit_shader: VK_SHADER_UNUSED_KHR,
                any_hit_shader: VK_SHADER_UNUSED_KHR,
                intersection_shader: VK_SHADER_UNUSED_KHR,
                p_shader_group_capture_replay_handle: null(),
            },
        ];
        let mut pipe = 0u64;
        assert_eq!(
            vk_create_ray_tracing_pipelines_khr(
                dev,
                0,
                0,
                1,
                &VkRayTracingPipelineCreateInfoKHR {
                    s_type: VK_STRUCTURE_TYPE_RAY_TRACING_PIPELINE_CREATE_INFO_KHR,
                    p_next: null(),
                    flags: 0,
                    stage_count: 2,
                    p_stages: stages.as_ptr(),
                    group_count: 2,
                    p_groups: groups.as_ptr(),
                    max_pipeline_ray_recursion_depth: target_depth,
                    p_library_info: null(),
                    p_library_interface: null(),
                    p_dynamic_state: null(),
                    layout: pl,
                    base_pipeline_handle: 0,
                    base_pipeline_index: -1,
                },
                null(),
                &mut pipe,
            ),
            VK_SUCCESS
        );
        let mut handles = [0u8; 64];
        assert_eq!(
            vk_get_ray_tracing_shader_group_handles_khr(
                dev,
                pipe,
                0,
                2,
                64,
                handles.as_mut_ptr().cast()
            ),
            VK_SUCCESS
        );
        let mut sbt = [0u8; 128];
        sbt[0..32].copy_from_slice(&handles[0..32]);
        sbt[64..96].copy_from_slice(&handles[32..64]);
        let (sbt_buf, _) = alloc_typed_buffer(dev, 128, 0x0402, 2);
        copy_to_private(dev, queue, sbt_buf, &sbt);
        let sbt_addr = buf_addr(dev, sbt_buf);
        let r_rgen = VkStridedDeviceAddressRegionKHR {
            device_address: sbt_addr,
            stride: 64,
            size: 64,
        };
        let r_call = VkStridedDeviceAddressRegionKHR {
            device_address: sbt_addr + 64,
            stride: 64,
            size: 64,
        };
        let empty = VkStridedDeviceAddressRegionKHR::default();
        let (w, h) = (19u32, 13u32); // non-multiple of 8x8 tile -> 247 rays
        let zeros = vec![0u8; 256 * 4];
        let want = vec![target_depth; (w * h) as usize];

        // Direct 2D tiled traceRays.
        write_mem(dev, out_mem, 0, &zeros);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pipe);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pl, 0, 1, &set, 0, null());
        vk_cmd_trace_rays_khr(cmd, &r_rgen, &empty, &empty, &r_call, w, h, 1);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        assert_eq!(read_mem_u32(dev, out_mem, (w * h) as usize), want);
        assert_eq!(read_mem_u32(dev, out_mem, 256)[(w * h) as usize], 0);

        // Indirect 2D tiled traceRays from StorageModePrivate indirect buffer.
        write_mem(dev, out_mem, 0, &zeros);
        let (ind_buf, _) = alloc_typed_buffer(dev, 64, 0x102, 2);
        let dims = [w, h, 1u32];
        copy_to_private(dev, queue, ind_buf, std::slice::from_raw_parts(dims.as_ptr() as *const u8, 12));
        let (_cp2, cmd2) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd2, null()), VK_SUCCESS);
        vk_cmd_bind_pipeline(cmd2, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pipe);
        vk_cmd_bind_descriptor_sets(cmd2, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pl, 0, 1, &set, 0, null());
        vk_cmd_trace_rays_indirect_khr(cmd2, &r_rgen, &empty, &empty, &r_call, buf_addr(dev, ind_buf));
        assert_eq!(vk_end_command_buffer(cmd2), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd2);
        assert_eq!(read_mem_u32(dev, out_mem, (w * h) as usize), want);
        assert_eq!(read_mem_u32(dev, out_mem, 256)[(w * h) as usize], 0);

        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

pub(super) fn tess_patch_exec_modes(base: &[u32], cw: bool, point_mode: bool) -> Vec<u32> {
    let mut out = Vec::with_capacity(base.len() + 3);
    out.extend_from_slice(&base[..5]);
    let mut i = 5usize;
    let mut inserted_pm = false;
    while i < base.len() {
        let len = (base[i] >> 16) as usize;
        let op = base[i] & 0xffff;
        if op == 16 && len == 3 && (base[i + 2] == 4 || base[i + 2] == 5) {
            out.push(base[i]);
            out.push(base[i + 1]);
            out.push(if cw { 4 } else { 5 });
            if point_mode && !inserted_pm {
                spv_push(&mut out, 16, &[base[i + 1], 10]); // PointMode
                inserted_pm = true;
            }
        } else {
            out.extend_from_slice(&base[i..i + len]);
        }
        i += len;
    }
    validate_spv(&out);
    out
}

pub(super) fn tess_isoline_tcs_spirv(lines: f32, segs: f32) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 50, 0];
    spv_push(&mut w, 17, &[3]); // Tessellation
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![1, 10]; // TessellationControl
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22, 23]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 26, 2]); // OutputVertices 2
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 0]);
    spv_push(&mut w, 71, &[22, 11, 8]); // InvocationId
    spv_push(&mut w, 71, &[23, 15]); // Patch
    spv_push(&mut w, 71, &[23, 11, 11]); // TessLevelOuter (no TessLevelInner needed for isolines)
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 21, &[5, 32, 1]);
    spv_push(&mut w, 43, &[5, 6, 4]);
    spv_push(&mut w, 43, &[5, 7, 2]);
    spv_push(&mut w, 43, &[3, 8, lines.to_bits()]);
    spv_push(&mut w, 43, &[3, 9, segs.to_bits()]);
    spv_push(&mut w, 43, &[3, 27, 1.0f32.to_bits()]);
    spv_push(&mut w, 28, &[11, 4, 7]); // vec4[2]
    spv_push(&mut w, 28, &[12, 3, 6]); // f32[4]
    spv_push(&mut w, 32, &[14, 1, 11]);
    spv_push(&mut w, 32, &[15, 3, 11]);
    spv_push(&mut w, 32, &[16, 1, 4]);
    spv_push(&mut w, 32, &[17, 3, 4]);
    spv_push(&mut w, 32, &[18, 1, 5]);
    spv_push(&mut w, 32, &[25, 3, 12]);
    spv_push(&mut w, 59, &[14, 20, 1]);
    spv_push(&mut w, 59, &[15, 21, 3]);
    spv_push(&mut w, 59, &[18, 22, 1]);
    spv_push(&mut w, 59, &[25, 23, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 22]);
    spv_push(&mut w, 65, &[16, 32, 20, 31]);
    spv_push(&mut w, 61, &[4, 33, 32]);
    spv_push(&mut w, 65, &[17, 34, 21, 31]);
    spv_push(&mut w, 62, &[34, 33]);
    spv_push(&mut w, 80, &[12, 35, 8, 9, 27, 27]);
    spv_push(&mut w, 62, &[23, 35]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

pub(super) fn tess_isoline_tes_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 60, 0];
    spv_push(&mut w, 17, &[3]); // Tessellation
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![2, 10]; // TessellationEvaluation
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 25]); // Isolines (winding optional)
    spv_push(&mut w, 16, &[10, 1]); // SpacingEqual
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 13]); // TessCoord
    spv_push(&mut w, 71, &[22, 11, 0]);
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 23, &[5, 3, 3]);
    spv_push(&mut w, 21, &[6, 32, 0]);
    spv_push(&mut w, 43, &[6, 7, 0]);
    spv_push(&mut w, 43, &[6, 8, 1]);
    spv_push(&mut w, 43, &[6, 9, 2]);
    spv_push(&mut w, 43, &[3, 11, 0.0f32.to_bits()]);
    spv_push(&mut w, 43, &[3, 12, 1.0f32.to_bits()]);
    spv_push(&mut w, 43, &[3, 13, 1.5f32.to_bits()]);
    spv_push(&mut w, 28, &[14, 4, 9]); // vec4[2]
    spv_push(&mut w, 32, &[15, 1, 14]);
    spv_push(&mut w, 32, &[16, 1, 4]);
    spv_push(&mut w, 32, &[17, 1, 5]);
    spv_push(&mut w, 32, &[18, 3, 4]);
    spv_push(&mut w, 59, &[15, 20, 1]);
    spv_push(&mut w, 59, &[17, 21, 1]);
    spv_push(&mut w, 59, &[18, 22, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 21]);
    spv_push(&mut w, 81, &[3, 32, 31, 0]); // u
    spv_push(&mut w, 81, &[3, 33, 31, 1]); // v
    spv_push(&mut w, 131, &[3, 34, 12, 32]); // 1 - u
    spv_push(&mut w, 65, &[16, 35, 20, 7]);
    spv_push(&mut w, 61, &[4, 36, 35]); // p0
    spv_push(&mut w, 65, &[16, 37, 20, 8]);
    spv_push(&mut w, 61, &[4, 38, 37]); // p1
    spv_push(&mut w, 142, &[4, 39, 36, 34]);
    spv_push(&mut w, 142, &[4, 40, 38, 32]);
    spv_push(&mut w, 129, &[4, 41, 39, 40]); // mix(p0, p1, u)
    spv_push(&mut w, 133, &[3, 42, 33, 13]); // v * 1.5
    spv_push(&mut w, 80, &[4, 43, 11, 42, 11, 11]);
    spv_push(&mut w, 129, &[4, 44, 41, 43]);
    spv_push(&mut w, 62, &[22, 44]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

fn tess_quad_tcs_storage_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 70, 0];
    spv_push(&mut w, 17, &[3]); // Tessellation
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![1, 10]; // TessellationControl
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22, 23, 24]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 26, 4]); // OutputVertices 4
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 0]);
    spv_push(&mut w, 71, &[22, 11, 8]); // InvocationId
    spv_push(&mut w, 71, &[23, 15]);
    spv_push(&mut w, 71, &[23, 11, 11]);
    spv_push(&mut w, 71, &[24, 15]);
    spv_push(&mut w, 71, &[24, 11, 12]);
    spv_push(&mut w, 71, &[40, 2]); // Block
    spv_push(&mut w, 72, &[40, 0, 35, 0]);
    spv_push(&mut w, 72, &[40, 1, 35, 4]);
    spv_push(&mut w, 71, &[43, 34, 0]); // DescriptorSet 0
    spv_push(&mut w, 71, &[43, 33, 0]); // Binding 0
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 21, &[5, 32, 0]); // u32
    spv_push(&mut w, 43, &[5, 6, 4]);
    spv_push(&mut w, 43, &[5, 7, 2]);
    spv_push(&mut w, 43, &[5, 44, 0]);
    spv_push(&mut w, 43, &[5, 45, 1]);
    spv_push(&mut w, 43, &[5, 46, 0x1234_5678]);
    spv_push(&mut w, 43, &[3, 9, 1.0f32.to_bits()]);
    spv_push(&mut w, 28, &[11, 4, 6]);
    spv_push(&mut w, 28, &[12, 3, 6]);
    spv_push(&mut w, 28, &[13, 3, 7]);
    spv_push(&mut w, 30, &[40, 5, 5]); // struct { u32 count; u32 val; }
    spv_push(&mut w, 32, &[14, 1, 11]);
    spv_push(&mut w, 32, &[15, 3, 11]);
    spv_push(&mut w, 32, &[16, 1, 4]);
    spv_push(&mut w, 32, &[17, 3, 4]);
    spv_push(&mut w, 32, &[18, 1, 5]);
    spv_push(&mut w, 32, &[25, 3, 12]);
    spv_push(&mut w, 32, &[26, 3, 13]);
    spv_push(&mut w, 32, &[41, 12, 40]); // ptr StorageBuffer struct
    spv_push(&mut w, 32, &[42, 12, 5]); // ptr StorageBuffer u32
    spv_push(&mut w, 59, &[14, 20, 1]);
    spv_push(&mut w, 59, &[15, 21, 3]);
    spv_push(&mut w, 59, &[18, 22, 1]);
    spv_push(&mut w, 59, &[25, 23, 3]);
    spv_push(&mut w, 59, &[26, 24, 3]);
    spv_push(&mut w, 59, &[41, 43, 12]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 22]);
    spv_push(&mut w, 65, &[16, 32, 20, 31]);
    spv_push(&mut w, 61, &[4, 33, 32]);
    spv_push(&mut w, 65, &[17, 34, 21, 31]);
    spv_push(&mut w, 62, &[34, 33]);
    spv_push(&mut w, 80, &[12, 35, 9, 9, 9, 9]);
    spv_push(&mut w, 80, &[13, 36, 9, 9]);
    spv_push(&mut w, 62, &[23, 35]);
    spv_push(&mut w, 62, &[24, 36]);
    spv_push(&mut w, 65, &[42, 47, 43, 44]); // &ssbo.count
    spv_push(&mut w, 234, &[5, 48, 47, 45, 44, 45]); // OpAtomicIAdd(count, Device=1, None=0, 1)
    spv_push(&mut w, 65, &[42, 49, 43, 45]); // &ssbo.val
    spv_push(&mut w, 62, &[49, 46]); // ssbo.val = 0x12345678
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

fn tess_quad_tes_storage_image_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 80, 0];
    spv_push(&mut w, 17, &[3]); // Tessellation
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![2, 10];
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 24]); // Quads
    spv_push(&mut w, 16, &[10, 1]); // SpacingEqual
    spv_push(&mut w, 16, &[10, 4]); // VertexOrderCw
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 13]);
    spv_push(&mut w, 71, &[22, 11, 0]);
    spv_push(&mut w, 71, &[62, 34, 0]); // DescriptorSet 0
    spv_push(&mut w, 71, &[62, 33, 1]); // Binding 1
    spv_push(&mut w, 71, &[62, 25]); // NonReadable
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 23, &[5, 3, 3]);
    spv_push(&mut w, 21, &[6, 32, 0]); // u32
    spv_push(&mut w, 21, &[63, 32, 1]); // i32
    spv_push(&mut w, 23, &[64, 63, 2]); // ivec2
    spv_push(&mut w, 25, &[60, 3, 1, 0, 0, 0, 2, 4]); // image2D rgba8 storage
    spv_push(&mut w, 32, &[61, 0, 60]); // ptr UniformConstant
    spv_push(&mut w, 43, &[6, 7, 0]);
    spv_push(&mut w, 43, &[6, 8, 1]);
    spv_push(&mut w, 43, &[6, 9, 2]);
    spv_push(&mut w, 43, &[6, 11, 3]);
    spv_push(&mut w, 43, &[6, 12, 4]);
    spv_push(&mut w, 43, &[63, 65, 0]);
    spv_push(&mut w, 44, &[64, 66, 65, 65]); // ivec2(0, 0)
    spv_push(&mut w, 43, &[3, 13, 1.0f32.to_bits()]);
    spv_push(&mut w, 43, &[3, 67, 0.5f32.to_bits()]);
    spv_push(&mut w, 43, &[3, 68, 0.25f32.to_bits()]);
    spv_push(&mut w, 44, &[4, 69, 13, 67, 68, 13]); // (1, 0.5, 0.25, 1)
    spv_push(&mut w, 28, &[14, 4, 12]);
    spv_push(&mut w, 32, &[15, 1, 14]);
    spv_push(&mut w, 32, &[16, 1, 4]);
    spv_push(&mut w, 32, &[17, 1, 5]);
    spv_push(&mut w, 32, &[18, 3, 4]);
    spv_push(&mut w, 59, &[15, 20, 1]);
    spv_push(&mut w, 59, &[17, 21, 1]);
    spv_push(&mut w, 59, &[18, 22, 3]);
    spv_push(&mut w, 59, &[61, 62, 0]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[30]);
    spv_push(&mut w, 61, &[5, 31, 21]);
    spv_push(&mut w, 81, &[3, 32, 31, 0]);
    spv_push(&mut w, 81, &[3, 33, 31, 1]);
    spv_push(&mut w, 131, &[3, 34, 13, 32]);
    spv_push(&mut w, 131, &[3, 35, 13, 33]);
    for (idx, cid) in [(0u32, 7u32), (1, 8), (2, 9), (3, 11)] {
        let p = 40 + idx * 2;
        spv_push(&mut w, 65, &[16, p, 20, cid]);
        spv_push(&mut w, 61, &[4, p + 1, p]);
    }
    spv_push(&mut w, 142, &[4, 50, 41, 34]);
    spv_push(&mut w, 142, &[4, 51, 43, 32]);
    spv_push(&mut w, 129, &[4, 52, 50, 51]);
    spv_push(&mut w, 142, &[4, 53, 47, 34]);
    spv_push(&mut w, 142, &[4, 54, 45, 32]);
    spv_push(&mut w, 129, &[4, 55, 53, 54]);
    spv_push(&mut w, 142, &[4, 56, 52, 35]);
    spv_push(&mut w, 142, &[4, 57, 55, 33]);
    spv_push(&mut w, 129, &[4, 58, 56, 57]);
    spv_push(&mut w, 62, &[22, 58]);
    spv_push(&mut w, 61, &[60, 70, 62]);
    spv_push(&mut w, 99, &[70, 66, 69]); // OpImageWrite
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_tessellation_metal4_winding_isoline_point_and_storage() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("tess-m4-ext");
    let vs = geom_vs_spirv();
    let fs = wgsl_to_spirv(
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(0.0, 1.0, 1.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    let qtcs1 = tess_quad_tcs_spirv(1.0);
    let qtcs2 = tess_quad_tcs_spirv(2.0);
    let qtes_base = tess_quad_tes_spirv();
    let qtes_cw = tess_patch_exec_modes(&qtes_base, true, false);
    let qtes_ccw = tess_patch_exec_modes(&qtes_base, false, false);
    let qtes_pt = tess_patch_exec_modes(&qtes_base, true, true);
    let ttcs1 = tess_tri_tcs_level_spirv(1.0);
    let ttes_base = tess_tes_spirv();
    let ttes_cw = tess_patch_exec_modes(&ttes_base, true, false);
    let ttes_ccw = tess_patch_exec_modes(&ttes_base, false, false);
    let itcs = tess_isoline_tcs_spirv(4.0, 2.0);
    let ites = tess_isoline_tes_spirv();
    let stcs = tess_quad_tcs_storage_spirv();
    let stes = tess_quad_tes_storage_image_spirv();

    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let vsm = make_sm(dev, &vs);
        let fsm = make_sm(dev, &fs);
        let pl_empty = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            p_next: null(),
            view_mask: 0,
            color_attachment_count: 1,
            p_color_attachment_formats: &fmt,
            depth_attachment_format: 0,
            stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription { binding: 0, stride: 16, input_rate: 0 };
        let va_desc = VkVertexInputAttributeDescription { location: 0, binding: 0, format: 109, offset: 0 };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19, p_next: null(), flags: 0,
            vertex_binding_description_count: 1, p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1, p_vertex_attribute_descriptions: &va_desc,
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20, p_next: null(), flags: 0, topology: 10, primitive_restart_enable: 0,
        };
        let mk_pipe = |tcs_w: &[u32], tes_w: &[u32], pts: u32, pl: u64, cull: u32, ff: u32| -> u64 {
            let tcsm = make_sm(dev, tcs_w);
            let tesm = make_sm(dev, tes_w);
            let ts = VkPipelineTessellationStateCreateInfo {
                s_type: VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_STATE_CREATE_INFO,
                p_next: null(), flags: 0, patch_control_points: pts,
            };
            let rs = VkPipelineRasterizationStateCreateInfo {
                s_type: 23, p_next: null(), flags: 0,
                depth_clamp_enable: 0, rasterizer_discard_enable: 0, polygon_mode: 0,
                cull_mode: cull, front_face: ff,
                depth_bias_enable: 0, depth_bias_constant_factor: 0.0,
                depth_bias_clamp: 0.0, depth_bias_slope_factor: 0.0, line_width: 1.0,
            };
            let stages = [
                VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_VERTEX_BIT, module: vsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
                VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, module: tcsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
                VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, module: tesm, p_name: c"main".as_ptr(), p_specialization_info: null() },
                VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_FRAGMENT_BIT, module: fsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            ];
            let mut p = 0u64;
            assert_eq!(
                vk_create_graphics_pipelines(
                    dev, 0, 1,
                    &VkGraphicsPipelineCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
                        p_next: &dr as *const _ as *const c_void, flags: 0, stage_count: 4, p_stages: stages.as_ptr(),
                        p_vertex_input_state: &vi, p_input_assembly_state: &ia,
                        p_tessellation_state: &ts as *const _ as *const c_void,
                        p_viewport_state: null(), p_rasterization_state: &rs, p_multisample_state: null(),
                        p_depth_stencil_state: null(), p_color_blend_state: null(), p_dynamic_state: null(),
                        layout: pl, render_pass: 0, subpass: 0, base_pipeline_handle: 0, base_pipeline_index: -1,
                    },
                    null(), &mut p,
                ),
                VK_SUCCESS
            );
            p
        };

        // 1. Winding parity (CW vs CCW × Quad vs Triangle × FrontFace CW/CCW with BACK culling).
        let quad_verts: [[f32; 4]; 4] = [
            [-1.0, -1.0, 0.0, 1.0],
            [1.0, -1.0, 0.0, 1.0],
            [1.0, 1.0, 0.0, 1.0],
            [-1.0, 1.0, 0.0, 1.0],
        ];
        // t0=(1,0,0)->(3,-1), t1=(0,1,0)->(-1,3), t2=(0,0,1)->(-1,-1): CW in Vulkan screen Y-down.
        let tri_verts: [[f32; 4]; 3] = [
            [3.0, -1.0, 0.0, 1.0],
            [-1.0, 3.0, 0.0, 1.0],
            [-1.0, -1.0, 0.0, 1.0],
        ];
        let (qvb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(dev, queue, qvb, std::slice::from_raw_parts(quad_verts.as_ptr() as *const u8, 64));
        let (tvb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(dev, queue, tvb, std::slice::from_raw_parts(tri_verts.as_ptr() as *const u8, 48));

        for (label, tcs_w, tes_w, pts, vb, is_cw) in [
            ("quad_cw", &qtcs1[..], &qtes_cw[..], 4u32, qvb, true),
            ("quad_ccw", &qtcs1[..], &qtes_ccw[..], 4u32, qvb, false),
            ("tri_cw", &ttcs1[..], &ttes_cw[..], 3u32, tvb, true),
            ("tri_ccw", &ttcs1[..], &ttes_ccw[..], 3u32, tvb, false),
        ] {
            for ff in [0u32, 1u32] {
                let p = mk_pipe(tcs_w, tes_w, pts, pl_empty, 2 /* BACK */, ff);
                let (img, view) = make_simple_render_target(dev, 8, 8);
                let (_cp, cmd) = new_cmd(dev);
                assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
                let att = VkRenderingAttachmentInfo {
                    s_type: 0, p_next: null(), image_view: view, image_layout: 2,
                    resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
                    load_op: 1, store_op: 0,
                    clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
                };
                vk_cmd_begin_rendering(cmd, &VkRenderingInfo {
                    s_type: 0, p_next: null(), flags: 0,
                    render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 8, height: 8 } },
                    layer_count: 1, view_mask: 0, color_attachment_count: 1,
                    p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
                });
                vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p);
                vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
                vk_cmd_draw(cmd, pts, 1, 0, 0);
                vk_cmd_end_rendering(cmd);
                assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
                submit_one_and_wait(dev, queue, cmd);
                let expect_visible = is_cw == (ff == 1);
                let px = readback_pixel_rgba8(dev, queue, img, 8, 8, 2, 2);
                assert_eq!(
                    px != [0, 0, 0, 0],
                    expect_visible,
                    "winding mismatch for {label} front_face={ff} px={px:?}"
                );
            }
        }

        // 2. PointMode (quad outer=2, inner=2 => 9 unique points) and Isolines (4 lines x 2 segs = 8 lines, 16 verts).
        let mut qp = 0u64;
        assert_eq!(
            vk_create_query_pool(dev, &VkQueryPoolCreateInfo {
                s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, p_next: null(), flags: 0,
                query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS, query_count: 2,
                pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_ALL_CORE_MASK,
            }, null(), &mut qp),
            VK_SUCCESS
        );
        let pt_verts: [[f32; 4]; 4] = [
            [-0.5, -0.5, 0.0, 1.0],
            [0.5, -0.5, 0.0, 1.0],
            [0.5, 0.5, 0.0, 1.0],
            [-0.5, 0.5, 0.0, 1.0],
        ];
        let (pvb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(dev, queue, pvb, std::slice::from_raw_parts(pt_verts.as_ptr() as *const u8, 64));
        let p_pt = mk_pipe(&qtcs2, &qtes_pt, 4, pl_empty, 0, 1);

        let iso_verts: [[f32; 4]; 2] = [[-0.8, -0.5, 0.0, 1.0], [0.8, -0.5, 0.0, 1.0]];
        let (ivb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(dev, queue, ivb, std::slice::from_raw_parts(iso_verts.as_ptr() as *const u8, 32));
        let p_iso = mk_pipe(&itcs, &ites, 2, pl_empty, 0, 1);

        for (qi, pipe, vb, pts, exp_ci, exp_cp, exp_tes) in [
            (0u32, p_pt, pvb, 4u32, 9u64, 9u64, 9u64),
            (1u32, p_iso, ivb, 2u32, 8u64, 8u64, 16u64),
        ] {
            let (img, view) = make_simple_render_target(dev, 8, 8);
            let (_cp, cmd) = new_cmd(dev);
            assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
            vk_cmd_reset_query_pool(cmd, qp, qi, 1);
            let att = VkRenderingAttachmentInfo {
                s_type: 0, p_next: null(), image_view: view, image_layout: 2,
                resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
                load_op: 1, store_op: 0,
                clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
            };
            vk_cmd_begin_rendering(cmd, &VkRenderingInfo {
                s_type: 0, p_next: null(), flags: 0,
                render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 8, height: 8 } },
                layer_count: 1, view_mask: 0, color_attachment_count: 1,
                p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
            });
            vk_cmd_begin_query(cmd, qp, qi, 0);
            vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
            vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
            vk_cmd_draw(cmd, pts, 1, 0, 0);
            vk_cmd_end_query(cmd, qp, qi);
            vk_cmd_end_rendering(cmd);
            assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
            submit_one_and_wait(dev, queue, cmd);
            let mut got = [0u64; 11];
            assert_eq!(
                vk_get_query_pool_results(dev, qp, qi, 1, 88, got.as_mut_ptr().cast(), 88, VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT),
                VK_SUCCESS
            );
            assert_eq!((got[5], got[6], got[9]), (exp_ci, exp_cp, exp_tes), "qi={qi} got={got:?}");
            let mut lit = 0u32;
            for py in 0..8 {
                for px_i in 0..8 {
                    if readback_pixel_rgba8(dev, queue, img, 8, 8, px_i, py) != [0, 0, 0, 0] {
                        lit += 1;
                    }
                }
            }
            assert!(lit > 0, "qi={qi} rendered 0 lit pixels");
        }

        // 3. Tessellation StorageBuffer + AtomicIAdd (TCS) + StorageImage2d write (TES).
        let (ssbo, ssbo_mem) = alloc_host_buffer(dev, 64, 0x20);
        write_mem(dev, ssbo_mem, 0, &[0u8; 64]);
        let (simg, _, sview) = alloc_image_2d(dev, 4, 4, 37, 1, 0x09 /* TRANSFER_SRC | STORAGE */, 0);
        let dsl = make_dsl(dev, &[
            VkDescriptorSetLayoutBinding {
                binding: 0, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1, stage_flags: VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT,
                p_immutable_samplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
                descriptor_count: 1, stage_flags: VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT,
                p_immutable_samplers: null(),
            },
        ], null());
        let pl_st = make_pl(dev, &[dsl], 0);
        let set = alloc_set(dev, dsl);
        let bi = VkDescriptorBufferInfo { buffer: ssbo, offset: 0, range: 64 };
        let ii = VkDescriptorImageInfo { sampler: 0, image_view: sview, image_layout: 1 };
        vk_update_descriptor_sets(dev, 2, [
            VkWriteDescriptorSet {
                s_type: 35, p_next: null(), dst_set: set, dst_binding: 0, dst_array_element: 0,
                descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(), p_buffer_info: &bi, p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: 35, p_next: null(), dst_set: set, dst_binding: 1, dst_array_element: 0,
                descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
                p_image_info: &ii, p_buffer_info: null(), p_texel_buffer_view: null(),
            },
        ].as_ptr(), 0, null());
        let p_st = mk_pipe(&stcs, &stes, 4, pl_st, 0, 1);
        let (_img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        let att = VkRenderingAttachmentInfo {
            s_type: 0, p_next: null(), image_view: view, image_layout: 2,
            resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
            load_op: 1, store_op: 0,
            clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
        };
        vk_cmd_begin_rendering(cmd, &VkRenderingInfo {
            s_type: 0, p_next: null(), flags: 0,
            render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 8, height: 8 } },
            layer_count: 1, view_mask: 0, color_attachment_count: 1,
            p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
        });
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p_st);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pl_st, 0, 1, &set, 0, null());
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &qvb, &0u64);
        vk_cmd_draw(cmd, 4, 1, 0, 0);
        vk_cmd_end_rendering(cmd);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);
        let words = read_mem_u32(dev, ssbo_mem, 2);
        assert_eq!(words, [4, 0x1234_5678], "tess SSBO mismatch");
        let spx = readback_pixel_rgba8(dev, queue, simg, 4, 4, 0, 0);
        assert_eq!(spx[0], 255);
        assert!((spx[1] as i32 - 128).abs() <= 1, "spx={spx:?}");
        assert!((spx[2] as i32 - 64).abs() <= 1, "spx={spx:?}");
        assert_eq!(spx[3], 255);

        vk_destroy_query_pool(dev, qp, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

fn geom_gs_resources_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 90, 0];
    spv_push(&mut w, 17, &[2]); // Geometry
    spv_push(&mut w, 17, &[56]); // StorageImageWriteWithoutFormat
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![3, 10]; // Geometry
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 22]); // Triangles
    spv_push(&mut w, 16, &[10, 29]); // OutputTriangleStrip
    spv_push(&mut w, 16, &[10, 26, 3]); // OutputVertices 3
    spv_push(&mut w, 16, &[10, 0, 1]); // Invocations 1
    spv_push(&mut w, 71, &[20, 11, 0]);
    spv_push(&mut w, 71, &[21, 11, 0]);
    spv_push(&mut w, 71, &[22, 30, 0]);
    // SSBO (0, 0): struct { uint counter; uint out_vals[]; }
    spv_push(&mut w, 71, &[40, 6, 4]); // ArrayStride 4
    spv_push(&mut w, 71, &[41, 2]); // Block
    spv_push(&mut w, 72, &[41, 0, 35, 0]);
    spv_push(&mut w, 72, &[41, 1, 35, 4]);
    spv_push(&mut w, 71, &[44, 34, 0]);
    spv_push(&mut w, 71, &[44, 33, 0]);
    // Combined sampler2D (0, 1)
    spv_push(&mut w, 71, &[52, 34, 0]);
    spv_push(&mut w, 71, &[52, 33, 1]);
    // Formatless writeonly image2D (0, 2)
    spv_push(&mut w, 71, &[55, 34, 0]);
    spv_push(&mut w, 71, &[55, 33, 2]);
    spv_push(&mut w, 71, &[55, 25]); // NonReadable

    spv_push(&mut w, 19, &[1]); // void
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]); // f32
    spv_push(&mut w, 23, &[4, 3, 4]); // vec4
    spv_push(&mut w, 23, &[56, 3, 2]); // vec2
    spv_push(&mut w, 21, &[5, 32, 0]); // u32
    spv_push(&mut w, 21, &[57, 32, 1]); // i32
    spv_push(&mut w, 23, &[58, 57, 2]); // ivec2
    spv_push(&mut w, 43, &[5, 6, 0]); // 0u
    spv_push(&mut w, 43, &[5, 7, 1]); // 1u
    spv_push(&mut w, 43, &[5, 8, 2]); // 2u
    spv_push(&mut w, 43, &[5, 9, 3]); // 3u
    spv_push(&mut w, 43, &[5, 45, 42]);
    spv_push(&mut w, 43, &[5, 46, 99]);
    spv_push(&mut w, 43, &[3, 59, 0.5f32.to_bits()]);
    spv_push(&mut w, 43, &[3, 60, 0.0f32.to_bits()]);
    spv_push(&mut w, 44, &[56, 61, 59, 59]); // vec2(0.5, 0.5)
    spv_push(&mut w, 43, &[57, 62, 0]);
    spv_push(&mut w, 44, &[58, 63, 62, 62]); // ivec2(0, 0)
    spv_push(&mut w, 28, &[15, 4, 9]); // vec4[3]
    spv_push(&mut w, 32, &[16, 1, 15]);
    spv_push(&mut w, 32, &[17, 1, 4]);
    spv_push(&mut w, 32, &[18, 3, 4]);
    spv_push(&mut w, 29, &[40, 5]); // runtime array u32
    spv_push(&mut w, 30, &[41, 5, 40]); // struct { u32; u32[]; }
    spv_push(&mut w, 32, &[42, 12, 41]);
    spv_push(&mut w, 32, &[43, 12, 5]);
    spv_push(&mut w, 25, &[49, 3, 1, 0, 0, 0, 1, 0]); // sampled 2D float
    spv_push(&mut w, 27, &[50, 49]); // sampled image
    spv_push(&mut w, 32, &[51, 0, 50]);
    spv_push(&mut w, 25, &[53, 3, 1, 0, 0, 0, 2, 0]); // formatless storage 2D float
    spv_push(&mut w, 32, &[54, 0, 53]);
    spv_push(&mut w, 59, &[16, 20, 1]);
    spv_push(&mut w, 59, &[18, 21, 3]);
    spv_push(&mut w, 59, &[18, 22, 3]);
    spv_push(&mut w, 59, &[42, 44, 12]);
    spv_push(&mut w, 59, &[51, 52, 0]);
    spv_push(&mut w, 59, &[54, 55, 0]);

    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[25]);
    spv_push(&mut w, 65, &[43, 64, 44, 6]); // &ssbo.counter
    spv_push(&mut w, 234, &[5, 65, 64, 7, 6, 7]); // atomicAdd(counter, 1)
    spv_push(&mut w, 65, &[43, 66, 44, 7, 6]); // &ssbo.out_vals[0]
    spv_push(&mut w, 62, &[66, 45]);
    spv_push(&mut w, 65, &[43, 67, 44, 7, 7]); // &ssbo.out_vals[1]
    spv_push(&mut w, 62, &[67, 46]);
    spv_push(&mut w, 61, &[50, 68, 52]); // load combined sampler
    spv_push(&mut w, 88, &[4, 69, 68, 61, 2, 60]); // sample explicit lod 0
    spv_push(&mut w, 61, &[53, 70, 55]);
    spv_push(&mut w, 99, &[70, 63, 69]); // imageStore(simg, (0,0), color)
    for (k, cid) in [(0u32, 6u32), (1, 7), (2, 8)] {
        let p = 26 + k * 2;
        spv_push(&mut w, 65, &[17, p, 20, cid]);
        spv_push(&mut w, 61, &[4, p + 1, p]);
        spv_push(&mut w, 62, &[21, p + 1]);
        spv_push(&mut w, 62, &[22, 69]);
        spv_push(&mut w, 218, &[]);
    }
    spv_push(&mut w, 219, &[]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

fn geom_fs_resources_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 60, 0];
    spv_push(&mut w, 17, &[1]); // Shader
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![4, 10]; // Fragment
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 16, &[10, 7]); // OriginUpperLeft
    spv_push(&mut w, 71, &[20, 30, 0]);
    spv_push(&mut w, 71, &[21, 30, 0]);
    spv_push(&mut w, 71, &[30, 6, 4]);
    spv_push(&mut w, 71, &[31, 2]);
    spv_push(&mut w, 72, &[31, 0, 35, 0]);
    spv_push(&mut w, 72, &[31, 1, 35, 4]);
    spv_push(&mut w, 71, &[34, 34, 0]);
    spv_push(&mut w, 71, &[34, 33, 0]);
    spv_push(&mut w, 71, &[42, 34, 0]);
    spv_push(&mut w, 71, &[42, 33, 1]);
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 23, &[43, 3, 2]);
    spv_push(&mut w, 21, &[35, 32, 0]);
    spv_push(&mut w, 43, &[35, 36, 1]);
    spv_push(&mut w, 43, &[35, 37, 2]);
    spv_push(&mut w, 43, &[35, 38, 777]);
    spv_push(&mut w, 43, &[3, 44, 0.5f32.to_bits()]);
    spv_push(&mut w, 44, &[43, 45, 44, 44]);
    spv_push(&mut w, 32, &[5, 1, 4]);
    spv_push(&mut w, 32, &[6, 3, 4]);
    spv_push(&mut w, 29, &[30, 35]);
    spv_push(&mut w, 30, &[31, 35, 30]);
    spv_push(&mut w, 32, &[32, 12, 31]);
    spv_push(&mut w, 32, &[33, 12, 35]);
    spv_push(&mut w, 25, &[39, 3, 1, 0, 0, 0, 1, 0]);
    spv_push(&mut w, 27, &[40, 39]);
    spv_push(&mut w, 32, &[41, 0, 40]);
    spv_push(&mut w, 59, &[5, 20, 1]);
    spv_push(&mut w, 59, &[6, 21, 3]);
    spv_push(&mut w, 59, &[32, 34, 12]);
    spv_push(&mut w, 59, &[41, 42, 0]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[11]);
    spv_push(&mut w, 65, &[33, 46, 34, 36, 37]); // &ssbo.out_vals[2]
    spv_push(&mut w, 62, &[46, 38]); // = 777
    spv_push(&mut w, 61, &[4, 12, 20]); // from GS
    spv_push(&mut w, 61, &[40, 47, 42]);
    spv_push(&mut w, 87, &[4, 48, 47, 45]); // implicit LOD sample
    spv_push(&mut w, 129, &[4, 49, 12, 48]); // sum = 2*color (clamped in RGBA8? wait use 0.25/0.75/0.125? or mul 0.5)
    spv_push(&mut w, 142, &[4, 50, 49, 44]); // avg = 0.5 * (gs + fs)
    spv_push(&mut w, 62, &[21, 50]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_geometry_storage_atomics_and_textures() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("geom-res");
    let vs = geom_vs_spirv();
    let gs = geom_gs_resources_spirv();
    let fs = geom_fs_resources_spirv();
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let (ssbo, ssbo_mem) = alloc_host_buffer(dev, 64, 0x20);
        write_mem(dev, ssbo_mem, 0, &[0u8; 64]);
        let (src_img, _, src_view) = alloc_image_2d(dev, 1, 1, 37, 1, 0x06, 0);
        let (dst_simg, _, dst_sview) = alloc_image_2d(dev, 2, 2, 37, 1, 0x09, 0);
        let (up, up_mem) = alloc_host_buffer(dev, 16, 0x01);
        write_mem(dev, up_mem, 0, &[64, 192, 32, 255]);
        let (_ucp, ucmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(ucmd, null()), VK_SUCCESS);
        vk_cmd_copy_buffer_to_image(ucmd, up, src_img, 7, 1, &VkBufferImageCopy {
            buffer_offset: 0, buffer_row_length: 0, buffer_image_height: 0,
            image_subresource: VkImageSubresourceLayers {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT, mip_level: 0, base_array_layer: 0, layer_count: 1,
            },
            image_offset: VkOffset3D::default(),
            image_extent: VkExtent3D { width: 1, height: 1, depth: 1 },
        });
        assert_eq!(vk_end_command_buffer(ucmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, ucmd);

        let mut smp = 0u64;
        assert_eq!(vk_create_sampler(dev, &VkSamplerCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, p_next: null(), flags: 0,
            mag_filter: 0, min_filter: 0, mipmap_mode: 0,
            address_mode_u: 2, address_mode_v: 2, address_mode_w: 2,
            mip_lod_bias: 0.0, anisotropy_enable: 0, max_anisotropy: 1.0,
            compare_enable: 0, compare_op: 0, min_lod: 0.0, max_lod: 0.0,
            border_color: 0, unnormalized_coordinates: 0,
        }, null(), &mut smp), VK_SUCCESS);

        let dsl = make_dsl(dev, &[
            VkDescriptorSetLayoutBinding {
                binding: 0, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_GEOMETRY_BIT | VK_SHADER_STAGE_FRAGMENT_BIT,
                p_immutable_samplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 1, descriptor_type: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_GEOMETRY_BIT | VK_SHADER_STAGE_FRAGMENT_BIT,
                p_immutable_samplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 2, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_GEOMETRY_BIT,
                p_immutable_samplers: null(),
            },
        ], null());
        let pl = make_pl(dev, &[dsl], 0);
        let set = alloc_set(dev, dsl);
        let bi = VkDescriptorBufferInfo { buffer: ssbo, offset: 0, range: 64 };
        let ii_comb = VkDescriptorImageInfo { sampler: smp, image_view: src_view, image_layout: 5 };
        let ii_stor = VkDescriptorImageInfo { sampler: 0, image_view: dst_sview, image_layout: 1 };
        vk_update_descriptor_sets(dev, 3, [
            VkWriteDescriptorSet {
                s_type: 35, p_next: null(), dst_set: set, dst_binding: 0, dst_array_element: 0,
                descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(), p_buffer_info: &bi, p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: 35, p_next: null(), dst_set: set, dst_binding: 1, dst_array_element: 0,
                descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
                p_image_info: &ii_comb, p_buffer_info: null(), p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: 35, p_next: null(), dst_set: set, dst_binding: 2, dst_array_element: 0,
                descriptor_count: 1, descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
                p_image_info: &ii_stor, p_buffer_info: null(), p_texel_buffer_view: null(),
            },
        ].as_ptr(), 0, null());

        let vsm = make_sm(dev, &vs);
        let gsm = make_sm(dev, &gs);
        let fsm = make_sm(dev, &fs);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, p_next: null(), view_mask: 0,
            color_attachment_count: 1, p_color_attachment_formats: &fmt,
            depth_attachment_format: 0, stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription { binding: 0, stride: 16, input_rate: 0 };
        let va_desc = VkVertexInputAttributeDescription { location: 0, binding: 0, format: 109, offset: 0 };
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19, p_next: null(), flags: 0,
            vertex_binding_description_count: 1, p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 1, p_vertex_attribute_descriptions: &va_desc,
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20, p_next: null(), flags: 0, topology: 3, primitive_restart_enable: 0,
        };
        let stages = [
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_VERTEX_BIT, module: vsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_GEOMETRY_BIT, module: gsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_FRAGMENT_BIT, module: fsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
        ];
        let mut pipe = 0u64;
        assert_eq!(vk_create_graphics_pipelines(dev, 0, 1, &VkGraphicsPipelineCreateInfo {
            s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
            p_next: &dr as *const _ as *const c_void, flags: 0, stage_count: 3, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vi, p_input_assembly_state: &ia, p_tessellation_state: null(),
            p_viewport_state: null(), p_rasterization_state: null(), p_multisample_state: null(),
            p_depth_stencil_state: null(), p_color_blend_state: null(), p_dynamic_state: null(),
            layout: pl, render_pass: 0, subpass: 0, base_pipeline_handle: 0, base_pipeline_index: -1,
        }, null(), &mut pipe), VK_SUCCESS);

        let mut qp = 0u64;
        assert_eq!(vk_create_query_pool(dev, &VkQueryPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, p_next: null(), flags: 0,
            query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS, query_count: 1,
            pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_ALL_CORE_MASK,
        }, null(), &mut qp), VK_SUCCESS);

        let verts: [[f32; 4]; 3] = [[-1.0, -1.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0]];
        let (vb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
        copy_to_private(dev, queue, vb, std::slice::from_raw_parts(verts.as_ptr() as *const u8, 48));
        let (img, view) = make_simple_render_target(dev, 8, 8);
        let (_cp, cmd) = new_cmd(dev);
        assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
        vk_cmd_reset_query_pool(cmd, qp, 0, 1);
        let att = VkRenderingAttachmentInfo {
            s_type: 0, p_next: null(), image_view: view, image_layout: 2,
            resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
            load_op: 1, store_op: 0,
            clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
        };
        vk_cmd_begin_rendering(cmd, &VkRenderingInfo {
            s_type: 0, p_next: null(), flags: 0,
            render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 8, height: 8 } },
            layer_count: 1, view_mask: 0, color_attachment_count: 1,
            p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
        });
        vk_cmd_begin_query(cmd, qp, 0, 0);
        vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
        vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pl, 0, 1, &set, 0, null());
        vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
        vk_cmd_draw(cmd, 3, 1, 0, 0);
        vk_cmd_end_query(cmd, qp, 0);
        vk_cmd_end_rendering(cmd);
        assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
        submit_one_and_wait(dev, queue, cmd);

        let px_rt = readback_pixel_rgba8(dev, queue, img, 8, 8, 4, 4);
        let px_st = readback_pixel_rgba8(dev, queue, dst_simg, 2, 2, 0, 0);
        let ssbo_words = read_mem_u32(dev, ssbo_mem, 4);
        let mut got = [0u64; 11];
        assert_eq!(
            vk_get_query_pool_results(dev, qp, 0, 1, 88, got.as_mut_ptr().cast(), 88, VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT),
            VK_SUCCESS
        );
        assert_eq!(
            px_rt,
            [64, 192, 32, 255],
            "rt={px_rt:?} st={px_st:?} ssbo={ssbo_words:?} stats={got:?}"
        );
        assert_eq!(px_st, [64, 192, 32, 255], "ssbo={ssbo_words:?} stats={got:?}");
        assert_eq!(ssbo_words, [1, 42, 99, 777], "stats={got:?}");
        assert_eq!(got[7], 64, "geom+res frag_inv={:?}", got);

        vk_destroy_query_pool(dev, qp, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

fn vs_clip_distance_spirv() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 40, 0];
    spv_push(&mut w, 17, &[1]); // Shader
    spv_push(&mut w, 17, &[32]); // ClipDistance
    spv_push(&mut w, 14, &[0, 1]);
    let mut ep = vec![0, 10]; // Vertex
    ep.extend(spv_str("main"));
    ep.extend_from_slice(&[20, 21, 22]);
    spv_push(&mut w, 15, &ep);
    spv_push(&mut w, 71, &[20, 30, 0]); // Location 0 (pos)
    spv_push(&mut w, 71, &[21, 30, 1]); // Location 1 (clip_dist)
    spv_push(&mut w, 71, &[12, 2]); // Block (gl_PerVertex)
    spv_push(&mut w, 72, &[12, 0, 11, 0]); // Position
    spv_push(&mut w, 72, &[12, 1, 11, 3]); // ClipDistance
    spv_push(&mut w, 19, &[1]);
    spv_push(&mut w, 33, &[2, 1]);
    spv_push(&mut w, 22, &[3, 32]);
    spv_push(&mut w, 23, &[4, 3, 4]);
    spv_push(&mut w, 21, &[5, 32, 0]);
    spv_push(&mut w, 43, &[5, 6, 0]);
    spv_push(&mut w, 43, &[5, 7, 1]);
    spv_push(&mut w, 28, &[11, 3, 7]); // float[1]
    spv_push(&mut w, 30, &[12, 4, 11]); // struct { vec4; float[1]; }
    spv_push(&mut w, 32, &[13, 1, 4]);
    spv_push(&mut w, 32, &[14, 1, 3]);
    spv_push(&mut w, 32, &[15, 3, 12]);
    spv_push(&mut w, 32, &[16, 3, 4]);
    spv_push(&mut w, 32, &[17, 3, 3]);
    spv_push(&mut w, 59, &[13, 20, 1]);
    spv_push(&mut w, 59, &[14, 21, 1]);
    spv_push(&mut w, 59, &[15, 22, 3]);
    spv_push(&mut w, 54, &[1, 10, 0, 2]);
    spv_push(&mut w, 248, &[25]);
    spv_push(&mut w, 61, &[4, 26, 20]);
    spv_push(&mut w, 61, &[3, 27, 21]);
    spv_push(&mut w, 65, &[16, 28, 22, 6]);
    spv_push(&mut w, 62, &[28, 26]);
    spv_push(&mut w, 65, &[17, 29, 22, 7, 6]);
    spv_push(&mut w, 62, &[29, 27]);
    spv_push(&mut w, 253, &[]);
    spv_push(&mut w, 56, &[]);
    validate_spv(&w);
    w
}

#[test]
fn gpu_pipeline_statistics_clip_distance() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("pstats-clipdist");
    let vs = vs_clip_distance_spirv();
    let fs = wgsl_to_spirv(
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }",
        naga::ShaderStage::Fragment,
        "main",
    );
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        let vsm = make_sm(dev, &vs);
        let fsm = make_sm(dev, &fs);
        let pl = make_pl(dev, &[], 0);
        let fmt = 37u32;
        let dr = VkPipelineRenderingCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, p_next: null(), view_mask: 0,
            color_attachment_count: 1, p_color_attachment_formats: &fmt,
            depth_attachment_format: 0, stencil_attachment_format: 0,
        };
        let vb_desc = VkVertexInputBindingDescription { binding: 0, stride: 20, input_rate: 0 };
        let va_desc = [
            VkVertexInputAttributeDescription { location: 0, binding: 0, format: 109 /* R32G32B32A32_SFLOAT */, offset: 0 },
            VkVertexInputAttributeDescription { location: 1, binding: 0, format: 100 /* R32_SFLOAT */, offset: 16 },
        ];
        let vi = VkPipelineVertexInputStateCreateInfo {
            s_type: 19, p_next: null(), flags: 0,
            vertex_binding_description_count: 1, p_vertex_binding_descriptions: &vb_desc,
            vertex_attribute_description_count: 2, p_vertex_attribute_descriptions: va_desc.as_ptr(),
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo {
            s_type: 20, p_next: null(), flags: 0, topology: 3, primitive_restart_enable: 0,
        };
        let stages = [
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_VERTEX_BIT, module: vsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
            VkPipelineShaderStageCreateInfo { s_type: 18, p_next: null(), flags: 0, stage: VK_SHADER_STAGE_FRAGMENT_BIT, module: fsm, p_name: c"main".as_ptr(), p_specialization_info: null() },
        ];
        let mut pipe = 0u64;
        assert_eq!(vk_create_graphics_pipelines(dev, 0, 1, &VkGraphicsPipelineCreateInfo {
            s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
            p_next: &dr as *const _ as *const c_void, flags: 0, stage_count: 2, p_stages: stages.as_ptr(),
            p_vertex_input_state: &vi, p_input_assembly_state: &ia, p_tessellation_state: null(),
            p_viewport_state: null(), p_rasterization_state: null(), p_multisample_state: null(),
            p_depth_stencil_state: null(), p_color_blend_state: null(), p_dynamic_state: null(),
            layout: pl, render_pass: 0, subpass: 0, base_pipeline_handle: 0, base_pipeline_index: -1,
        }, null(), &mut pipe), VK_SUCCESS);

        let mut qp = 0u64;
        assert_eq!(vk_create_query_pool(dev, &VkQueryPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, p_next: null(), flags: 0,
            query_type: VK_QUERY_TYPE_PIPELINE_STATISTICS, query_count: 4,
            pipeline_statistics: VK_QUERY_PIPELINE_STATISTIC_ALL_CORE_MASK,
        }, null(), &mut qp), VK_SUCCESS);

        let cases: [([f32; 3], u64, bool); 4] = [
            ([1.0, 1.0, 1.0], 1, true),
            ([-1.0, -1.0, -1.0], 0, false),
            ([1.0, -1.0, -1.0], 1, true),
            ([1.0, 1.0, -1.0], 2, true),
        ];
        for (qi, (cds, exp_cp, expect_lit)) in cases.into_iter().enumerate() {
            let verts: [[f32; 5]; 3] = [
                [-0.75, -0.75, 0.0, 1.0, cds[0]],
                [0.75, -0.75, 0.0, 1.0, cds[1]],
                [0.0, 0.75, 0.0, 1.0, cds[2]],
            ];
            let (vb, _) = alloc_typed_buffer(dev, 64, 0x82, 2);
            copy_to_private(dev, queue, vb, std::slice::from_raw_parts(verts.as_ptr() as *const u8, 60));
            let (img, view) = make_simple_render_target(dev, 8, 8);
            let (_cp, cmd) = new_cmd(dev);
            assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
            vk_cmd_reset_query_pool(cmd, qp, qi as u32, 1);
            let att = VkRenderingAttachmentInfo {
                s_type: 0, p_next: null(), image_view: view, image_layout: 2,
                resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0,
                load_op: 1, store_op: 0,
                clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
            };
            vk_cmd_begin_rendering(cmd, &VkRenderingInfo {
                s_type: 0, p_next: null(), flags: 0,
                render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 8, height: 8 } },
                layer_count: 1, view_mask: 0, color_attachment_count: 1,
                p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
            });
            vk_cmd_begin_query(cmd, qp, qi as u32, 0);
            vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
            vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
            vk_cmd_draw(cmd, 3, 1, 0, 0);
            vk_cmd_end_query(cmd, qp, qi as u32);
            vk_cmd_end_rendering(cmd);
            assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
            submit_one_and_wait(dev, queue, cmd);
            let mut got = [0u64; 11];
            assert_eq!(
                vk_get_query_pool_results(dev, qp, qi as u32, 1, 88, got.as_mut_ptr().cast(), 88, VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT),
                VK_SUCCESS
            );
            assert_eq!((got[5], got[6]), (1, exp_cp), "clipdist case {qi} got={got:?}");
            let mut lit = 0u32;
            for py in 0..8 {
                for px_i in 0..8 {
                    if readback_pixel_rgba8(dev, queue, img, 8, 8, px_i, py) != [0, 0, 0, 0] {
                        lit += 1;
                    }
                }
            }
            assert_eq!(lit > 0, expect_lit, "clipdist case {qi} lit={lit}");
        }

        vk_destroy_query_pool(dev, qp, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}
