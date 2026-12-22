//! Geometry and tessellation inside the render pass, compared with the compute fallback.

use super::tests_ext::{create_device_with_exts, init_shader_env, make_sm, new_cmd, submit_one_and_wait};
use super::tests_ext2::*;
use super::*;
use crate::command::mesh_stages::MESH_STAGE_DRAWS;
use crate::mesh_programs::FORCE_COMPUTE;
use std::sync::atomic::Ordering;

const SIDE: u32 = 128;

/// One pipeline and draw. Vertices are `vec4` positions at location 0.
struct Scene<'a> {
    stages: Vec<(u32, &'a [u32])>,
    topology: u32,
    patch_points: u32,
    vertices: &'a [[f32; 4]],
    indices: Option<&'a [u32]>,
    instances: u32,
}

unsafe fn upload<T: Copy>(dev: usize, data: &[T]) -> u64 {
    let bytes = std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data));
    let (buf, mem) = alloc_host_buffer(dev, (bytes.len() as u64).max(64), 0xc0);
    write_mem(dev, mem, 0, bytes);
    buf
}

unsafe fn pipeline(dev: usize, scene: &Scene) -> u64 {
    let format = 37u32;
    let rendering = VkPipelineRenderingCreateInfo {
        s_type: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, p_next: null(), view_mask: 0,
        color_attachment_count: 1, p_color_attachment_formats: &format, depth_attachment_format: 0, stencil_attachment_format: 0,
    };
    let binding = VkVertexInputBindingDescription { binding: 0, stride: 16, input_rate: 0 };
    let attr = VkVertexInputAttributeDescription { location: 0, binding: 0, format: 109, offset: 0 };
    let input = VkPipelineVertexInputStateCreateInfo {
        s_type: 19, p_next: null(), flags: 0,
        vertex_binding_description_count: 1, p_vertex_binding_descriptions: &binding,
        vertex_attribute_description_count: 1, p_vertex_attribute_descriptions: &attr,
    };
    let assembly = VkPipelineInputAssemblyStateCreateInfo {
        s_type: 20, p_next: null(), flags: 0, topology: scene.topology, primitive_restart_enable: 0,
    };
    let tess = VkPipelineTessellationStateCreateInfo {
        s_type: 21, p_next: null(), flags: 0, patch_control_points: scene.patch_points,
    };
    let stages: Vec<_> = scene.stages.iter().map(|&(stage, spv)| VkPipelineShaderStageCreateInfo {
        s_type: 18, p_next: null(), flags: 0, stage, module: make_sm(dev, spv),
        p_name: c"main".as_ptr(), p_specialization_info: null(),
    }).collect();
    let mut pipe = 0u64;
    let ci = VkGraphicsPipelineCreateInfo {
        s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        p_next: (&rendering as *const _ as *const c_void), flags: 0,
        stage_count: stages.len() as u32, p_stages: stages.as_ptr(),
        p_vertex_input_state: &input, p_input_assembly_state: &assembly,
        p_tessellation_state: if scene.patch_points > 0 { &tess as *const _ as _ } else { null() },
        p_viewport_state: null(), p_rasterization_state: null(), p_multisample_state: null(),
        p_depth_stencil_state: null(), p_color_blend_state: null(), p_dynamic_state: null(),
        layout: make_pl(dev, &[], 0), render_pass: 0, subpass: 0, base_pipeline_handle: 0, base_pipeline_index: -1,
    };
    assert_eq!(vk_create_graphics_pipelines(dev, 0, 1, &ci, null(), &mut pipe), VK_SUCCESS);
    pipe
}

unsafe fn render(dev: usize, queue: usize, scene: &Scene, pipe: u64) -> Vec<u32> {
    let (img, view) = make_simple_render_target(dev, SIDE, SIDE);
    let vb = upload(dev, scene.vertices);
    let (_pool, cmd) = new_cmd(dev);
    assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
    let att = VkRenderingAttachmentInfo {
        s_type: 0, p_next: null(), image_view: view, image_layout: 2,
        resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0, load_op: 1, store_op: 0,
        clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
    };
    vk_cmd_begin_rendering(cmd, &VkRenderingInfo {
        s_type: 0, p_next: null(), flags: 0,
        render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: SIDE, height: SIDE } },
        layer_count: 1, view_mask: 0, color_attachment_count: 1,
        p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
    });
    vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
    vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
    if let Some(indices) = scene.indices {
        vk_cmd_bind_index_buffer(cmd, upload(dev, indices), 0, 1);
        vk_cmd_draw_indexed(cmd, indices.len() as u32, scene.instances, 0, 0, 0);
    } else {
        vk_cmd_draw(cmd, scene.vertices.len() as u32, scene.instances, 0, 0);
    }
    vk_cmd_end_rendering(cmd);
    let size = SIDE as usize * SIDE as usize;
    let (out, out_mem) = alloc_host_buffer(dev, size as u64 * 4, 0x02);
    vk_cmd_copy_image_to_buffer(cmd, img, 6, out, 1, &VkBufferImageCopy {
        buffer_offset: 0, buffer_row_length: 0, buffer_image_height: 0,
        image_subresource: VkImageSubresourceLayers { aspect_mask: 1, mip_level: 0, base_array_layer: 0, layer_count: 1 },
        image_offset: VkOffset3D::default(), image_extent: VkExtent3D { width: SIDE, height: SIDE, depth: 1 },
    });
    assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
    submit_one_and_wait(dev, queue, cmd);
    read_mem_u32(dev, out_mem, size)
}

/// Render through both paths and require equal images. Returns the covered pixel count.
unsafe fn compare(dev: usize, queue: usize, label: &str, scene: &Scene) -> usize {
    let pipe = pipeline(dev, scene);
    let before = MESH_STAGE_DRAWS.load(Ordering::Relaxed);
    let mesh = render(dev, queue, scene, pipe);
    assert_eq!(MESH_STAGE_DRAWS.load(Ordering::Relaxed), before + 1, "{label}: no mesh pipeline ran");
    FORCE_COMPUTE.store(true, Ordering::Relaxed);
    let compute = render(dev, queue, scene, pipe);
    FORCE_COMPUTE.store(false, Ordering::Relaxed);
    assert_eq!(MESH_STAGE_DRAWS.load(Ordering::Relaxed), before + 1, "{label}: compute path not used");
    let diff = mesh.iter().zip(&compute).filter(|(a, b)| a != b).count();
    let covered = compute.iter().filter(|&&p| p != 0).count();
    eprintln!("{label}: {covered} covered, {diff} different");
    assert_eq!(diff, 0, "{label}");
    covered
}

/// The pass-through geometry shader, with each vertex position as its color.
fn position_colored_gs() -> Vec<u32> {
    let mut words = geom_gs_spirv();
    let mut at = 5;
    let mut position = 0;
    while at < words.len() {
        let n = (words[at] >> 16) as usize;
        if words[at] & 0xffff == 62 {
            if words[at + 1] == 21 {
                position = words[at + 2];
            } else if words[at + 1] == 22 {
                words[at + 2] = position;
            }
        }
        at += n;
    }
    words
}

/// Overlapping triangles in a deterministic order, colored by their corners.
fn scattered(triangles: usize) -> Vec<[f32; 4]> {
    let mut seed = 0x2545_f491u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed >> 8) as f32 / (1 << 24) as f32
    };
    (0..triangles * 3)
        .map(|_| [next() * 2.0 - 1.0, next() * 2.0 - 1.0, next(), 1.0])
        .collect()
}

#[test]
fn gpu_geometry_mesh_matches_compute() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("geom-mesh");
    let (vs, gs, fs) = (geom_vs_spirv(), position_colored_gs(), geom_fs_spirv());
    let stages = || {
        vec![
            (VK_SHADER_STAGE_VERTEX_BIT, &vs[..]),
            (VK_SHADER_STAGE_GEOMETRY_BIT, &gs[..]),
            (VK_SHADER_STAGE_FRAGMENT_BIT, &fs[..]),
        ]
    };
    let vertices = scattered(400);
    let indices: Vec<u32> = (0..900u32).map(|i| (i * 7919) % 1200).collect();
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        for (label, topology, indices, instances) in [
            ("list", 3, None, 1),
            ("strip", 4, None, 1),
            ("fan", 5, None, 1),
            ("indexed list", 3, Some(&indices[..]), 2),
            ("indexed strip", 4, Some(&indices[..]), 1),
        ] {
            let scene = Scene {
                stages: stages(), topology, patch_points: 0, vertices: &vertices, indices, instances,
            };
            assert!(compare(dev, queue, label, &scene) > 1000);
        }
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

/// Also write the position of an evaluation shader to `Location 0`, as a color.
fn with_position_color(words: &[u32]) -> Vec<u32> {
    let color = words[3];
    let mut out = words[..5].to_vec();
    out[3] += 1;
    let mut at = 5;
    while at < words.len() {
        let n = (words[at] >> 16) as usize;
        let inst = &words[at..at + n];
        let op = words[at] & 0xffff;
        if op == 15 {
            out.push(((n as u32 + 1) << 16) | op);
            out.extend_from_slice(&inst[1..]);
            out.push(color);
        } else {
            out.extend_from_slice(inst);
        }
        match op {
            71 if inst[1..] == [22, 11, 0] => out.extend([(4 << 16) | 71, color, 30, 0]),
            59 if inst[2] == 22 => out.extend([(4 << 16) | 59, inst[1], color, 3]),
            62 if inst[1] == 22 => out.extend([(3 << 16) | 62, color, inst[2]]),
            _ => {}
        }
        at += n;
    }
    out
}

#[test]
fn gpu_tessellation_mesh_matches_compute() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("tess-mesh");
    let (vs, fs) = (geom_vs_spirv(), geom_fs_spirv());
    let quad = |level| (tess_quad_tcs_spirv(level), with_position_color(&tess_quad_tes_spirv()));
    let tri = |level, spacing, cw, points| {
        let tes = tess_patch_exec_modes(&tess_tri_tes_spacing_spirv(spacing), cw, points);
        (tess_tri_tcs_level_spirv(level), with_position_color(&tes))
    };
    let vertices = scattered(80);
    let indices: Vec<u32> = (0..240u32).map(|i| (i * 7919) % 240).collect();
    unsafe {
        let (inst, _phys, dev, queue) = create_device_with_exts(&[]);
        for (label, points, (tcs, tes), indices, instances) in [
            ("quads, unit level", 4, quad(1.0), None, 1),
            ("quads, level 5", 4, quad(5.0), None, 1),
            ("quads, many meshlets", 4, quad(64.0), Some(&indices[..24]), 1),
            ("triangles, equal", 3, tri(6.0, 1, false, false), None, 2),
            ("triangles, fractional even", 3, tri(5.3, 2, true, false), None, 1),
            ("triangles, fractional odd", 3, tri(12.6, 3, false, false), Some(&indices[..]), 1),
            ("triangles, many meshlets", 3, tri(64.0, 1, true, false), Some(&indices[..24]), 1),
            ("triangles, points", 3, tri(20.0, 1, false, true), None, 1),
            (
                "isolines",
                2,
                (tess_isoline_tcs_spirv(9.0, 30.0), with_position_color(&tess_isoline_tes_spirv())),
                None,
                1,
            ),
        ] {
            let scene = Scene {
                stages: vec![
                    (VK_SHADER_STAGE_VERTEX_BIT, &vs[..]),
                    (VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, &tcs[..]),
                    (VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, &tes[..]),
                    (VK_SHADER_STAGE_FRAGMENT_BIT, &fs[..]),
                ],
                topology: 10,
                patch_points: points,
                vertices: &vertices,
                indices,
                instances,
            };
            assert!(compare(dev, queue, label, &scene) > 500);
        }
        vk_destroy_device(dev, null());
        vk_destroy_instance(inst, null());
    }
}

/// Submit-to-fence time of many small draws in one render pass, for both paths.
#[test]
#[ignore = "timing observation, run alone in a release build"]
fn observe_mesh_and_compute_pass_times() {
    if !is_available() {
        return;
    }
    let _tmp = init_shader_env("mesh-time");
    let (vs, gs, fs) = (geom_vs_spirv(), position_colored_gs(), geom_fs_spirv());
    let tes = with_position_color(&tess_quad_tes_spirv());
    let tcs = tess_quad_tcs_spirv(8.0);
    let vertices = scattered(400);
    unsafe {
        let (_inst, _phys, dev, queue) = create_device_with_exts(&[]);
        for (label, topology, points, stages) in [
            ("geometry", 3, 0, vec![
                (VK_SHADER_STAGE_VERTEX_BIT, &vs[..]),
                (VK_SHADER_STAGE_GEOMETRY_BIT, &gs[..]),
                (VK_SHADER_STAGE_FRAGMENT_BIT, &fs[..]),
            ]),
            ("tessellation", 10, 4, vec![
                (VK_SHADER_STAGE_VERTEX_BIT, &vs[..]),
                (VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, &tcs[..]),
                (VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT, &tes[..]),
                (VK_SHADER_STAGE_FRAGMENT_BIT, &fs[..]),
            ]),
        ] {
            let scene = Scene { stages, topology, patch_points: points, vertices: &vertices, indices: None, instances: 1 };
            let pipe = pipeline(dev, &scene);
            let (_img, view) = make_simple_render_target(dev, 1024, 1024);
            let vb = upload(dev, &vertices);
            for compute in [false, true, false, true] {
                FORCE_COMPUTE.store(compute, Ordering::Relaxed);
                let mut best = f64::MAX;
                for _ in 0..8 {
                    let (_pool, cmd) = new_cmd(dev);
                    assert_eq!(vk_begin_command_buffer(cmd, null()), VK_SUCCESS);
                    let att = VkRenderingAttachmentInfo {
                        s_type: 0, p_next: null(), image_view: view, image_layout: 2,
                        resolve_mode: 0, resolve_image_view: 0, resolve_image_layout: 0, load_op: 1, store_op: 0,
                        clear_value: VkClearValue { color: VkClearColorValue { float32: [0.0; 4] } },
                    };
                    vk_cmd_begin_rendering(cmd, &VkRenderingInfo {
                        s_type: 0, p_next: null(), flags: 0,
                        render_area: VkRect2D { offset: VkOffset2D::default(), extent: VkExtent2D { width: 1024, height: 1024 } },
                        layer_count: 1, view_mask: 0, color_attachment_count: 1,
                        p_color_attachments: &att, p_depth_attachment: null(), p_stencil_attachment: null(),
                    });
                    vk_cmd_bind_pipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
                    vk_cmd_bind_vertex_buffers(cmd, 0, 1, &vb, &0u64);
                    for i in 0..100 {
                        vk_cmd_draw(cmd, 12, 1, i * 12, 0);
                    }
                    vk_cmd_end_rendering(cmd);
                    assert_eq!(vk_end_command_buffer(cmd), VK_SUCCESS);
                    let start = std::time::Instant::now();
                    submit_one_and_wait(dev, queue, cmd);
                    best = best.min(start.elapsed().as_secs_f64() * 1e3);
                }
                eprintln!("{label}: 100 draws, {} {best:.2} ms", if compute { "compute" } else { "mesh" });
            }
            FORCE_COMPUTE.store(false, Ordering::Relaxed);
        }
    }
}
