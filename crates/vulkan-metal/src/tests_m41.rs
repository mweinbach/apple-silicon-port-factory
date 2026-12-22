//! Texel buffers, `SPV_KHR_float_controls` and the Metal 4.1 feature gates.

use super::tests_ext::{create_device_with_exts, init_shader_env, make_sm, new_cmd, submit_one_and_wait};
use super::tests_ext2::{alloc_set, make_dsl, make_pl, read_mem_u32, write_mem};
use super::*;
use crate::device::{device_extensions, metal_device, supports_image_view_min_lod};

/// Rewrites every instruction of `words` through `edit(opcode, instruction, output)`.
/// `edit` returns false to copy the instruction unchanged.
fn rewrite(words: &[u32], mut edit: impl FnMut(u32, &[u32], &mut Vec<u32>) -> bool) -> Vec<u32> {
    let mut out = words[..5].to_vec();
    let mut at = 5;
    while at < words.len() {
        let n = (words[at] >> 16) as usize;
        let inst = &words[at..at + n];
        if !edit(words[at] & 0xffff, inst, &mut out) {
            out.extend_from_slice(inst);
        }
        at += n;
    }
    out
}

/// WGSL has no texel buffers: turn 1D images into `Dim = Buffer` ones.
fn into_texel_buffers(words: &[u32]) -> Vec<u32> {
    rewrite(words, |op, w, out| match op {
        17 if w[1] == 43 || w[1] == 44 => {
            out.extend([w[0], w[1] + 3]); // Sampled1D/Image1D -> SampledBuffer/ImageBuffer
            true
        }
        25 => {
            out.extend_from_slice(w);
            let dim = out.len() - w.len() + 3;
            out[dim] = 5;
            true
        }
        95 => {
            out.push((5 << 16) | 95); // OpImageFetch without its Lod operand
            out.extend_from_slice(&w[1..5]);
            true
        }
        103 => {
            out.push((4 << 16) | 104); // OpImageQuerySizeLod -> OpImageQuerySize
            out.extend_from_slice(&w[1..4]);
            true
        }
        _ => false,
    })
}

fn with_rtz_half(words: &[u32]) -> Vec<u32> {
    let mut entry = 0;
    let mut declared = false;
    rewrite(words, |op, w, out| {
        if op == 17 && !declared {
            declared = true;
            out.extend([(2 << 16) | 17, 4468]); // RoundingModeRTZ
        } else if op == 14 {
            let mut name = b"SPV_KHR_float_controls".to_vec();
            name.resize(24, 0);
            out.push((7 << 16) | 10);
            out.extend(name.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())));
        } else if op == 15 {
            entry = w[2];
        } else if op == 16 {
            out.extend([(4 << 16) | 16, entry, 4463, 16]);
        }
        false
    })
}

enum Bind {
    Buffer(u64),
    Texel(u32, u64),
}

unsafe fn run_compute(dev: usize, queue: usize, spv: &[u32], binds: &[Bind]) {
    let kinds: Vec<u32> = binds
        .iter()
        .map(|b| match b {
            Bind::Buffer(_) => VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            Bind::Texel(k, _) => *k,
        })
        .collect();
    let layout: Vec<_> = kinds
        .iter()
        .enumerate()
        .map(|(i, &k)| VkDescriptorSetLayoutBinding {
            binding: i as u32,
            descriptor_type: k,
            descriptor_count: 1,
            stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
            p_immutable_samplers: null(),
        })
        .collect();
    let dsl = make_dsl(dev, &layout, null());
    let pl = make_pl(dev, &[dsl], 0);
    let set = alloc_set(dev, dsl);
    for (i, b) in binds.iter().enumerate() {
        let mut info = VkDescriptorBufferInfo { buffer: 0, offset: 0, range: VK_WHOLE_SIZE };
        let mut write = VkWriteDescriptorSet {
            s_type: 35,
            p_next: null(),
            dst_set: set,
            dst_binding: i as u32,
            dst_array_element: 0,
            descriptor_count: 1,
            descriptor_type: kinds[i],
            p_image_info: null(),
            p_buffer_info: null(),
            p_texel_buffer_view: null(),
        };
        match b {
            Bind::Buffer(h) => {
                info.buffer = *h;
                write.p_buffer_info = &info;
            }
            Bind::Texel(_, view) => write.p_texel_buffer_view = view,
        }
        vk_update_descriptor_sets(dev, 1, &write, 0, null());
    }
    let mut pipe = 0u64;
    let ci = VkComputePipelineCreateInfo {
        s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        p_next: null(),
        flags: 0,
        stage: VkPipelineShaderStageCreateInfo {
            s_type: 18,
            p_next: null(),
            flags: 0,
            stage: VK_SHADER_STAGE_COMPUTE_BIT,
            module: make_sm(dev, spv),
            p_name: c"main".as_ptr(),
            p_specialization_info: null(),
        },
        layout: pl,
        base_pipeline_handle: 0,
        base_pipeline_index: -1,
    };
    assert_eq!(vk_create_compute_pipelines(dev, 0, 1, &ci, null(), &mut pipe), VK_SUCCESS);
    let (_pool, cmd) = new_cmd(dev);
    assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
    vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
    vk_cmd_bind_descriptor_sets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, null());
    vk_cmd_dispatch(cmd, 4, 1, 1);
    assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
    submit_one_and_wait(dev, queue, cmd);
}

#[test]
fn gpu_uniform_and_storage_texel_buffers() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("texel");
    let spv = into_texel_buffers(&wgsl_to_spirv(
        "@group(0) @binding(0) var src: texture_1d<f32>;
         @group(0) @binding(1) var dst: texture_storage_1d<r32uint, write>;
         @compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
             let t = textureLoad(src, id.x, 0);
             textureStore(dst, id.x, vec4(u32(t.x * 10.0 + t.y) + textureDimensions(src) * 1000u));
         }",
        naga::ShaderStage::Compute,
        "main",
    ));
    unsafe {
        let (inst, phys, dev, queue) = create_device_with_exts(&[]);
        let (src, src_mem) = alloc_host_buffer(dev, 1024, 0x04);
        let (dst, dst_mem) = alloc_host_buffer(dev, 1024, 0x08);
        // The view starts at the advertised alignment, not at the start of the buffer.
        let texels: Vec<u8> = (0..4)
            .flat_map(|i| [i as f32 + 1.0, i as f32])
            .flat_map(f32::to_le_bytes)
            .collect();
        write_mem(dev, src_mem, 256, &texels);
        let view = |buffer, format, offset, range| {
            let ci = VkBufferViewCreateInfo {
                s_type: VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO,
                p_next: null(),
                flags: 0,
                buffer,
                format,
                offset,
                range,
            };
            let mut h = 0u64;
            (vk_create_buffer_view(dev, &ci, null(), &mut h), h)
        };
        let (ok, sv) = view(src, 103, 256, 32);
        assert_eq!(ok, VK_SUCCESS);
        let (ok, dv) = view(dst, 98, 0, VK_WHOLE_SIZE);
        assert_eq!(ok, VK_SUCCESS);
        assert_ne!(view(src, 103, 256, 1024).0, VK_SUCCESS, "range past the buffer");
        run_compute(
            dev,
            queue,
            &spv,
            &[
                Bind::Texel(VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, sv),
                Bind::Texel(VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, dv),
            ],
        );
        assert_eq!(read_mem_u32(dev, dst_mem, 5), [4010, 4021, 4032, 4043, 0]);

        // RGB texel buffers must agree with what the format query advertised.
        let mut props = std::mem::zeroed::<VkFormatProperties>();
        vk_get_physical_device_format_properties(phys, 106, &mut props);
        let rgb = props.buffer_features & VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT != 0;
        assert_eq!(rgb, metal_device().unwrap().apple10);
        assert_eq!(props.buffer_features & VK_FORMAT_FEATURE_STORAGE_TEXEL_BUFFER_BIT, 0);
        assert_eq!(view(src, 106, 0, 48).0 == VK_SUCCESS, rgb);
        vk_destroy_buffer_view(dev, sv, null());
        vk_destroy_buffer_view(dev, dv, null());
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn gpu_float_controls_round_half_toward_zero() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("rtz");
    let base = wgsl_to_spirv(
        "enable f16;
         @group(0) @binding(0) var<storage, read> src: array<f32>;
         @group(0) @binding(1) var<storage, read_write> dst: array<f16>;
         @compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
             dst[id.x] = f16(src[id.x]);
         }",
        naga::ShaderStage::Compute,
        "main",
    );
    // 70000 overflows binary16. The others lie above the midpoint of two neighbors.
    let inputs = [70000.0f32, 1.0 + 1.5 / 1024.0 + 1e-5, -(1.0 + 1.5 / 1024.0 + 1e-5), 0.5];
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[c"VK_KHR_shader_float_controls".as_ptr()]);
        for (spv, expected) in [
            (base.clone(), [0x3c02_7c00, 0x3800_bc02]),
            (with_rtz_half(&base), [0x3c01_7bff, 0x3800_bc01]),
        ] {
            let (src, mem) = alloc_host_buffer(dev, 64, 0x20);
            let (dst, out) = alloc_host_buffer(dev, 64, 0x20);
            let bytes: Vec<u8> = inputs.iter().flat_map(|v| v.to_le_bytes()).collect();
            write_mem(dev, mem, 0, &bytes);
            run_compute(dev, queue, &spv, &[Bind::Buffer(src), Bind::Buffer(dst)]);
            assert_eq!(read_mem_u32(dev, out, 2), expected, "{expected:x?}");
        }
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

#[test]
fn min_lod_extension_follows_hardware_support() {
    let Some(dev) = metal_device() else {
        return;
    };
    let listed = device_extensions(dev)
        .iter()
        .any(|&(n, _)| n == "VK_EXT_image_view_min_lod");
    assert_eq!(listed, supports_image_view_min_lod(dev));
    assert!(dev.apple10 || !listed, "Apple9 and earlier ignore minLOD");
}
