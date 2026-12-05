//! End-to-end geometry using original shader containers. The second process
//! rebuilds the device archive from the first process's portable recipes and
//! repeats the draws with both converter and native translation unavailable.
#![cfg(target_os = "macos")]

use std::{path::PathBuf, process::Command, sync::Arc};

use d3d12_metal::layout::PlacedFootprint;
use d3d12_metal::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView};
use d3d12_metal::metal::indirect::{arg, IndirectLayout};
use d3d12_metal::metal::pipeline::{
    preflight_native_geometry, GraphicsDesc, GraphicsPipeline, NativeGraphicsError,
};
use d3d12_metal::metal::pso_manifest;
use d3d12_metal::metal::queue::{ListType, Queue};
use d3d12_metal::metal::resource::Resource;
use d3d12_metal::state::{BlendDesc, DepthStencilState, RasterState};
use d3d12_metal::topology::{d3d as topo, topology_type};
use d3d12_metal::types::{dim, heap_type, resource_flags, HeapProperties, Rect, ResourceDesc};
use dxil_metal::{
    InputElement, RootParameter, RootParameterKind, RootSignature, RootSignatureDesc,
    RootSignatureVersion,
};
use objc2_metal::*;

#[allow(dead_code, unexpected_cfgs)]
#[path = "../../dxil-metal/tests/native_dxbc/fixtures.rs"]
mod legacy;

macro_rules! shader {
    ($name:literal) => {
        include_bytes!(concat!(
            "../../dxil-metal/tests/fixtures/geometry/",
            $name,
            ".dxil"
        ))
    };
}

const N: u32 = 32;
const CLEAR: [u8; 4] = [0; 4];

fn root() -> Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            visibility: 4,
            kind: RootParameterKind::Constants {
                shader_register: 1,
                register_space: 0,
                num_32bit_values: 1,
            },
        }],
        static_samplers: vec![],
        flags: 1,
    })
}

fn desc(class: u32) -> GraphicsDesc<'static> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let element = |name: &str, format, slot, offset, per_instance| InputElement {
        semantic_name: name.into(),
        semantic_index: 0,
        format,
        input_slot: slot,
        aligned_byte_offset: offset,
        input_slot_class: per_instance,
        instance_data_step_rate: per_instance,
    };
    GraphicsDesc {
        vs: shader!("VS"),
        ps: Some(shader!("Color")),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![
            element("position", 16, 2, 0, 0),
            element("TAG", 62, 2, u32::MAX, 0),
            element("Shift", 16, 5, 0, 1),
        ],
        strip_cut: 0,
        topology_type: class,
        rtv_formats: vec![28],
        dsv_format: 0,
        sample_count: 1,
    }
}

fn resource(d: ResourceDesc, heap: u32) -> Resource {
    Resource::new_committed(
        &d,
        &HeapProperties {
            Type: heap,
            ..Default::default()
        },
        MTLTextureUsage::empty(),
        "geometry test",
    )
    .unwrap()
}

fn buffer(size: usize, heap: u32) -> Resource {
    resource(
        ResourceDesc {
            Dimension: dim::BUFFER,
            Width: size as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        },
        heap,
    )
}

fn upload(bytes: &[u8]) -> Resource {
    let r = buffer(bytes.len(), heap_type::UPLOAD);
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            r.buffer().unwrap().contents().as_ptr().cast(),
            bytes.len(),
        );
    }
    r
}

fn frame(
    label: &str,
    draw: impl FnOnce(&mut CommandList),
    before_submit: impl FnOnce(&Queue, &CommandList),
    expected: impl Fn(u32, u32) -> [u8; 4],
) {
    pixels(label, 28, 1, draw, before_submit, |x, y, _| expected(x, y))
}

fn pixels<const BYTES: usize>(
    label: &str,
    format: u32,
    layers: u16,
    draw: impl FnOnce(&mut CommandList),
    before_submit: impl FnOnce(&Queue, &CommandList),
    expected: impl Fn(u32, u32, u32) -> [u8; BYTES],
) {
    let pitch = (N * BYTES as u32).next_multiple_of(256);
    let rt = resource(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: u64::from(N),
            Height: N,
            DepthOrArraySize: layers,
            MipLevels: 1,
            SampleCount: 1,
            Format: format,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        },
        heap_type::DEFAULT,
    );
    let rb = buffer(
        (u32::from(layers) * N * pitch) as usize,
        heap_type::READBACK,
    );
    let q = Queue::new(ListType::Direct, "geometry").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&a).unwrap();
    let rtv = TargetView::rtv(&rt, None).unwrap();
    unsafe { l.clear_rtv(&rtv, [0.0; 4], &[]).unwrap() };
    l.set_render_targets(vec![rtv], None);
    l.set_viewports(vec![MTLViewport {
        originX: 0.,
        originY: 0.,
        width: N.into(),
        height: N.into(),
        znear: 0.,
        zfar: 1.,
    }]);
    l.set_scissors(vec![Rect {
        left: 0,
        top: 0,
        right: N as i32,
        bottom: N as i32,
    }]);
    draw(&mut l);
    for layer in 0..u32::from(layers) {
        let fp = PlacedFootprint {
            offset: u64::from(layer * N * pitch),
            format,
            width: N,
            height: N,
            depth: 1,
            row_pitch: pitch,
            _pad: 0,
        };
        l.copy_texture_region(
            CopyLoc::Footprint(&rb, fp),
            [0; 3],
            CopyLoc::Subresource(&rt, layer),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    before_submit(&q, &l);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    let data = rb.buffer().unwrap().contents().as_ptr().cast::<u8>();
    for layer in 0..u32::from(layers) {
        for y in 0..N {
            let row = (layer * N + N - 1 - y) * pitch;
            for x in 0..N {
                let actual = unsafe {
                    data.add((row + x * BYTES as u32) as usize)
                        .cast::<[u8; BYTES]>()
                        .read()
                };
                assert_eq!(
                    actual,
                    expected(x, y, layer),
                    "{label} layer {layer} pixel ({x},{y})"
                );
            }
        }
    }
}

fn render(
    label: &str,
    d: &GraphicsDesc<'_>,
    gs: &[u8],
    vertices: &[(f32, f32, u8)],
    draw: impl FnOnce(&mut CommandList),
    expected: impl Fn(u32, u32) -> [u8; 4],
) {
    let rs = root();
    let pso = Arc::new(GraphicsPipeline::new_with_geometry(rs.clone(), d, gs, label).unwrap());
    assert!(pso.vs.producer.is_native() && pso.gs_emu.as_ref().unwrap().gs.producer.is_native());
    assert!(pso.gs_emu.as_ref().unwrap().stage_in.is_none());
    let contract = preflight_native_geometry(d, gs).unwrap();
    let mesh = &pso.gs_emu.as_ref().unwrap().gs;
    contract.validate(&pso.vs, mesh, pso.ps.as_deref()).unwrap();
    assert!(contract
        .validate(&pso.vs, &pso.vs, pso.ps.as_deref())
        .is_err());
    assert!(contract.validate(&pso.vs, mesh, None).is_err());
    let mut bytes = vec![];
    for &(x, y, tag) in vertices {
        // Pixel coordinates with lower-left origin. Poison padding and an
        // unused field exercise APPEND, byte loads and dynamic stride.
        bytes.extend((x / 16.0 - 1.0).to_le_bytes());
        bytes.extend((y / 16.0 - 1.0).to_le_bytes());
        bytes.extend([tag, 201, 202, 203, 204, 205, 206, 207]);
    }
    let vb = upload(&bytes);
    let shifts: Vec<_> = [9.0f32, 9.0, 0.0, 0.0, 0.0, 0.75]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let instance = upload(&shifts);
    frame(
        label,
        |l| {
            l.gfx_root.set_root_signature(rs.clone()).unwrap();
            l.set_graphics_pipeline(pso.clone());
            l.gfx.vbs[2] = (vb.gpu_va, bytes.len() as u32, 16);
            l.gfx.vbs[5] = (instance.gpu_va, shifts.len() as u32, 8);
            l.gfx_root.set_constants(0, 0, &[91]).unwrap();
            draw(l);
        },
        |_, _| {},
        expected,
    );
}

const STRIP: [(f32, f32, u8); 5] = [
    (99., 99., 244),
    (2., 2., 10),
    (2., 8., 20),
    (10., 2., 30),
    (10., 8., 40),
];

fn strip_pixel(x: u32, y: u32, indexed: bool, salt: u8, instance: u8) -> [u8; 4] {
    let copy = (x / 16) as u8;
    let x = x % 16;
    if !(2..10).contains(&x) || !(2..8).contains(&y) {
        return CLEAR;
    }
    // No pixel center lies on this diagonal. The odd triangle's input order
    // is 1,3,2 and its leading vertex supplies flat DATA.
    let first = (2 * x - 3) * 6 + (2 * y - 3) * 8 < 96;
    let base = if indexed { 5 } else { 0 } + instance * 8;
    if first {
        [10 + base, 21 + base, 1, salt + copy]
    } else {
        [21 + base, 43 + base, 2, salt + copy]
    }
}

fn triangles() {
    let vertices = STRIP;
    let d = desc(topology_type::TRIANGLE);
    for format in [0, 57, 42] {
        let indices: Vec<_> = [99u32, 5, 6, 7, 8]
            .into_iter()
            .flat_map(|i| i.to_le_bytes()[..if format == 57 { 2 } else { 4 }].to_vec())
            .collect();
        let ib = upload(&indices);
        render(
            &format!("triangle strip format {format}"),
            &d,
            shader!("Triangles"),
            &vertices,
            |l| {
                l.gfx.topology = topo::TRIANGLESTRIP;
                if format == 0 {
                    l.draw(4, 2, 1, 1).unwrap();
                } else {
                    l.gfx.ib = Some((ib.gpu_va, indices.len() as u32, format));
                    l.draw_indexed(4, 2, 1, -4, 1).unwrap();
                }
            },
            |x, y| {
                if y >= 24 {
                    CLEAR
                } else {
                    strip_pixel(x, y % 12, format != 0, 91, (y / 12) as u8)
                }
            },
        );
    }
    render(
        "empty stream",
        &d,
        shader!("Triangles"),
        &vertices,
        |l| {
            l.gfx.topology = topo::TRIANGLELIST;
            l.gfx_root.set_constants(0, 0, &[0]).unwrap();
            l.draw(4, 1, 1, 1).unwrap();
            l.gfx.topology = topo::LINELIST;
            assert!(l
                .draw(2, 1, 1, 1)
                .unwrap_err()
                .contains("conflicts with draw topology"));
        },
        |_, _| CLEAR,
    );
}

fn words(data: &[u32]) -> Resource {
    upload(
        &data
            .iter()
            .copied()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

// Every decoded input travels through the original VS, GS and PS to a uint4
// target. Each input primitive occupies one row and each register one pixel.
fn vertex_registers() {
    let element = |name: &str, format, slot, rate: Option<u32>| InputElement {
        semantic_name: name.into(),
        semantic_index: 0,
        format,
        input_slot: slot,
        aligned_byte_offset: 0,
        input_slot_class: u32::from(rate.is_some()),
        instance_data_step_rate: rate.unwrap_or(0),
    };
    let mut d = desc(1);
    d.vs = shader!("Pull");
    d.ps = Some(shader!("Bits"));
    d.rtv_formats = vec![3]; // R32G32B32A32_UINT
    d.input_layout = vec![
        element("normal", 51, 2, None),  // R8G8_SNORM
        element("VALUE", 38, 5, None),   // R16G16_SINT
        element("step", 34, 9, Some(2)), // R16G16_FLOAT
        element("pin", 42, 23, Some(0)), // R32_UINT
    ];
    let rs = root();
    let p = Arc::new(
        GraphicsPipeline::new_with_geometry(rs.clone(), &d, shader!("Dump"), "vertex bits")
            .unwrap(),
    );
    assert!(p.gs_emu.as_ref().unwrap().gs.producer.is_native());
    // Two views alias one buffer. The signed view ends before the last
    // element, which contains poison. Its missing W must still default to 1.
    let data = words(&[
        u32::MAX,
        u32::MAX,
        0xabcd_7f80,
        0x7fff_8000,
        0xabcd_8100,
        0xfffe_0001,
        0xabcd_007f,
        0xfeed_beef,
    ]);
    let step = words(&[u32::MAX, 0xc000_3c00, 0x3800_c200]);
    let pin = words(&[0, 0xfedc_2211, 0, 0]);
    let ib = words(&[999, 7, 5, 6]);
    let args = words(&[3, 3, 1, (-4i32) as u32, 1]);
    let layout = IndirectLayout::new(20, &[(arg::DRAW_INDEXED, [0; 3])]).unwrap();
    for indexed in [false, true] {
        pixels::<16>(
            "vertex register bits",
            3,
            1,
            |l| {
                l.set_graphics_pipeline(p.clone());
                l.gfx_root.set_root_signature(rs.clone()).unwrap();
                l.gfx.topology = topo::POINTLIST;
                l.gfx.vbs[2] = (data.gpu_va, 32, 8);
                l.gfx.vbs[5] = (data.gpu_va + 4, 20, 8);
                l.gfx.vbs[9] = (step.gpu_va, 12, 4);
                l.gfx.vbs[23] = (pin.gpu_va, 16, 4);
                if indexed {
                    l.gfx.ib = Some((ib.gpu_va, 16, 42));
                    l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                        .unwrap();
                } else {
                    l.draw(3, 3, 1, 1).unwrap();
                }
            },
            |_, _| {},
            |x, y, _| {
                let (instance, primitive) = (y / 4, y % 4);
                if x >= 5 || instance >= 3 || primitive >= 3 {
                    return [0; 16];
                }
                let n = if indexed {
                    [2, 0, 1][primitive as usize]
                } else {
                    primitive
                };
                let bits = match x {
                    0 => {
                        let (a, b) = [(-1., 1.), (0., -1.), (1., 0.)][n as usize];
                        [a, b, 0., 1.].map(f32::to_bits)
                    }
                    1 => {
                        let (a, b) = [(-32768, 32767), (1, -2), (0, 0)][n as usize];
                        [a as u32, b as u32, 0, 1]
                    }
                    2 => {
                        let (a, b) = if instance < 2 { (1., -2.) } else { (-3., 0.5) };
                        [a, b, 0., 1.].map(f32::to_bits)
                    }
                    3 => [0xfedc_2211, 0, 0, 1],
                    _ => [
                        if indexed { n + 5 } else { n },
                        instance,
                        primitive,
                        0x1357_9bdf,
                    ],
                };
                std::array::from_fn(|i| bits[i / 4].to_le_bytes()[i % 4])
            },
        );
    }
}

fn indirect() {
    let count = words(&[2]);
    let zero = words(&[0, 0]);
    for (indexed, restart) in [(false, false), (true, false), (true, true)] {
        let mut d = desc(3);
        d.strip_cut = u32::from(restart);
        let mut ids = vec![999u16];
        if restart {
            ids.extend([0xffff; 62]);
        }
        ids.extend([5, 6, 7, 8]);
        let next = ids.len() as u32;
        if restart {
            // This command reuses the prefix allocation with different cuts.
            ids.extend([8, 7, 0xffff]);
        }
        ids.extend([5, 6, 7, 8]);
        let ib_bytes: Vec<_> = ids.iter().copied().flat_map(u16::to_le_bytes).collect();
        let ib = upload(&ib_bytes);
        let (op, commands) = if indexed {
            (
                arg::DRAW_INDEXED,
                vec![
                    37,
                    next - 1,
                    1,
                    1,
                    (-4i32) as u32,
                    1,
                    63,
                    ids.len() as u32 - next,
                    1,
                    next,
                    (-4i32) as u32,
                    2,
                    200,
                    next - 1,
                    1,
                    1,
                    (-4i32) as u32,
                    1,
                ],
            )
        } else {
            (
                arg::DRAW,
                vec![
                    37, 4, 1, 1, 1, 999, 63, 4, 1, 1, 2, 999, 200, 4, 1, 1, 1, 999,
                ],
            )
        };
        let args = words(&commands);
        let layout = IndirectLayout::new(24, &[(arg::CONSTANT, [0, 0, 1]), (op, [0; 3])]).unwrap();
        render(
            &format!("indirect indexed {indexed} restart {restart}"),
            &d,
            shader!("Triangles"),
            &STRIP,
            |l| {
                l.gfx.topology = topo::TRIANGLESTRIP;
                if indexed {
                    l.gfx.ib = Some((ib.gpu_va, ib_bytes.len() as u32, 57));
                }
                // Command three would overwrite the first rectangle. First
                // suppress it by count, then by predicate in a separate call.
                l.execute_indirect(&layout, 3, args.gpu_va, None, Some(count.gpu_va))
                    .unwrap();
                l.set_predication(Some((zero.gpu_va, 0)));
                l.execute_indirect(&layout, 1, args.gpu_va + 48, None, None)
                    .unwrap();
                l.set_predication(None);
                // Patched constants reset to zero, so this must emit nothing.
                l.draw(4, 1, 1, 1).unwrap();
            },
            |x, y| {
                if y < 12 {
                    strip_pixel(x, y, indexed, 37, 0)
                } else {
                    strip_pixel(x, y - 12, indexed, 63, 0)
                }
            },
        );
    }

    // INCREMENTING_CONSTANT suppresses draw zero and supplies 1 to draw one.
    // The trailing fourth vertex in the list must never form a primitive.
    let args = words(&[4, 1, 1, 2, 4, 1, 1, 1]);
    let layout = IndirectLayout::new(
        16,
        &[(arg::INCREMENTING_CONSTANT, [0; 3]), (arg::DRAW, [0; 3])],
    )
    .unwrap();
    render(
        "incrementing geometry constant",
        &desc(3),
        shader!("Triangles"),
        &STRIP,
        |l| {
            l.gfx.topology = topo::TRIANGLELIST;
            let view = IndirectLayout::new(
                32,
                &[(arg::VERTEX_BUFFER_VIEW, [0; 3]), (arg::DRAW, [0; 3])],
            )
            .unwrap();
            assert!(l
                .execute_indirect(&view, 1, args.gpu_va, None, None)
                .unwrap_err()
                .contains("per-command"));
            let saved = std::mem::take(&mut l.gfx.vbs[5]);
            assert!(l.draw(3, 1, 1, 1).unwrap_err().contains("slot 5"));
            l.gfx.vbs[5] = saved;
            let mut bad = layout.clone();
            bad.patches[0].dest_dword = u32::MAX;
            assert!(l
                .execute_indirect(&bad, 1, args.gpu_va, None, None)
                .unwrap_err()
                .contains("constant patch"));
            l.execute_indirect(&layout, 2, args.gpu_va, None, None)
                .unwrap();
        },
        |x, y| {
            let pixel = strip_pixel(x, y, false, 1, 0);
            if pixel[2] == 1 {
                pixel
            } else {
                CLEAR
            }
        },
    );
}

// Every command rebuilds the same restart table. The first strip has only
// two vertices after 64 cuts. Reading the next strip's prefix for tile one
// can join them to a cut and write pixels that no later draw should cover.
// Repeat in one pass so even an early stray triangle remains observable.
fn indirect_restart_reuse() {
    let mut d = desc(3);
    d.strip_cut = 1;
    let mut indices = vec![u16::MAX; 64];
    indices.extend([5, 6, 8, 7, u16::MAX, 5, 6, 7, 8]);
    let bytes: Vec<_> = indices.into_iter().flat_map(u16::to_le_bytes).collect();
    let ib = upload(&bytes);
    // Keep many object groups reading tile one while the small second draw
    // replaces it with a sentinel. Supply a shift for every instance.
    const INSTANCES: u32 = 256;
    let mut shifts = vec![0u32; (INSTANCES as usize + 1) * 2];
    shifts[2 * 2 + 1] = 0.75f32.to_bits();
    let shift = words(&shifts);
    let base = (-4i32) as u32;
    let pair = [66, INSTANCES, 0, base, 1, 7, 1, 66, base, 2];
    let commands = pair.repeat(8);
    let args = words(&commands);
    let layout = IndirectLayout::new(20, &[(arg::DRAW_INDEXED, [0; 3])]).unwrap();
    render(
        "indirect strip restart map reuse",
        &d,
        shader!("Triangles"),
        &STRIP,
        |l| {
            l.gfx.topology = topo::TRIANGLESTRIP;
            l.gfx.vbs[5] = (shift.gpu_va, shifts.len() as u32 * 4, 8);
            l.gfx.ib = Some((ib.gpu_va, bytes.len() as u32, 57));
            l.execute_indirect(
                &layout,
                (commands.len() / 5) as u32,
                args.gpu_va,
                None,
                None,
            )
            .unwrap();
        },
        |x, y| {
            if y < 12 {
                CLEAR
            } else {
                strip_pixel(x, y - 12, true, 91, 0)
            }
        },
    );
}

fn index_restarts() {
    let vertices = [
        (99., 99., 244),
        (2., 2., 10),
        (2., 8., 20),
        (10., 2., 30),
        (10., 8., 40),
        (2., 14., 55),
        (2., 20., 66),
        (10., 14., 77),
    ];
    for (format, mode, cut, topology) in [
        (57, 1, 0xffff, topo::TRIANGLESTRIP),
        (42, 2, u32::MAX, topo::TRIANGLELIST),
    ] {
        let mut d = desc(3);
        d.strip_cut = mode;
        // Cross a scan tile, include adjacent cuts and abandon two vertices.
        // Raw indices are compared before applying the negative base.
        let mut ids = vec![cut; 64];
        if topology == topo::TRIANGLESTRIP {
            ids.extend([5, 6, 7, 8, cut, 8, 6, cut, 9, 10, 11, cut]);
        } else {
            ids.extend([5, 6, 7, 8, 5, cut, 6, 8, 7, 9, 10, 11, cut]);
        }
        ids.extend([cut; 70]);
        let bytes: Vec<_> = ids
            .iter()
            .flat_map(|i| i.to_le_bytes()[..if mode == 1 { 2 } else { 4 }].to_vec())
            .collect();
        let ib = upload(&bytes);
        render(
            "indexed primitive restart",
            &d,
            shader!("Triangles"),
            &vertices,
            |l| {
                l.gfx.topology = topology;
                l.gfx.ib = Some((ib.gpu_va, bytes.len() as u32, format));
                l.draw_indexed(ids.len() as u32 - 1, 1, 1, -4, 1).unwrap();
            },
            |x, y| {
                let copy = (x / 16) as u8;
                let x = x % 16;
                if !(2..10).contains(&x) || !(2..8).contains(&(y % 12)) || y >= 20 {
                    return CLEAR;
                }
                let first = (2 * x - 3) * 6 + (2 * (y % 12) - 3) * 8 < 96;
                match (y < 12, first) {
                    (true, true) => [15, 26, 1, 91 + copy],
                    (true, false) => [26, 48, 2, 91 + copy],
                    (false, true) => [64, 76, 3, 91 + copy],
                    _ => CLEAR,
                }
            },
        );
    }
}

// Exercise three visibility scopes, then replace the object and mesh tables
// with direct heap accesses. Change each view after close and submit the same
// command buffer again after repairing it.
fn stage_bindings(direct: bool) {
    use d3d12_metal::metal::{
        descriptor::{self, heap_kind, DescriptorHeap},
        views::{self, Entry},
    };
    use dxil_metal::{root_signature::flags, DescriptorRange, DescriptorRangeType};
    let tables = if direct { 2..3 } else { 0..3 };
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: tables
            .clone()
            .map(|slot| RootParameter {
                visibility: [1, 4, 5][slot],
                kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                    range_type: DescriptorRangeType::Srv,
                    num_descriptors: 1,
                    base_shader_register: 0,
                    register_space: 0,
                    flags: flags::DESCRIPTORS_VOLATILE,
                    offset_in_descriptors_from_table_start: 0,
                }]),
            })
            .collect(),
        static_samplers: vec![],
        flags: if direct {
            flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | flags::SAMPLER_HEAP_DIRECTLY_INDEXED
        } else {
            0
        },
    });
    let mut d = desc(3);
    d.vs = if direct {
        shader!("HeapValues")
    } else {
        shader!("Values")
    };
    d.ps = Some(shader!("Readback"));
    d.input_layout.clear();
    let p = Arc::new(
        GraphicsPipeline::new_with_geometry(
            rs.clone(),
            &d,
            if direct {
                shader!("HeapAdjacent")
            } else {
                shader!("Adjacent")
            },
            "triangle adjacency",
        )
        .unwrap(),
    );
    let heap =
        DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "three visibility scopes").unwrap();
    let views = [words(&[1, 2, 4, 8, 16, 32]), words(&[73]), words(&[149])];
    let wrong = words(&[100, 200]);
    let srv = |r: &Resource, stride: u32| {
        let mut bytes = [0; 40];
        let count = r.desc.Width as u32 / stride;
        for (dst, v) in bytes
            .chunks_exact_mut(4)
            .zip([0, 1, 0x1688, 0, 0, 0, count, stride])
        {
            dst.copy_from_slice(&v.to_le_bytes());
        }
        views::srv_entry(Some(r), Some(&bytes)).unwrap()
    };
    assert!(p.gs_emu.as_ref().unwrap().gs.producer.is_native());
    let mut slots = views.each_ref().map(|r| srv(r, 4));
    let wrong_slot = srv(&wrong, 8);
    let set = |heap: &DescriptorHeap, i: usize, slot: Entry| {
        assert!(i < heap.count as usize);
        unsafe { (heap.cpu_base as *mut Entry).add(i).write_unaligned(slot) };
        descriptor::bump_desc_heap_gen();
    };
    let sampled = direct.then(|| {
        let texture = resource(
            ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: 1,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Format: 2,
                Flags: resource_flags::ALLOW_RENDER_TARGET,
                ..Default::default()
            },
            heap_type::DEFAULT,
        );
        slots[1] = views::srv_entry(Some(&texture), None).unwrap();
        let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 1, true, "mesh sampler").unwrap();
        let sampler = views::sampler_entry(&views::SamplerDesc {
            address: [3; 3],
            max_anisotropy: 1,
            comparison: 1,
            max_lod: f32::MAX,
            ..Default::default()
        })
        .unwrap();
        set(&samplers, 0, sampler);
        (texture, samplers, sampler)
    });
    let args = words(&[6, 1, 0, 0]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    for indirect in [false, true] {
        for (i, &slot) in slots.iter().enumerate() {
            set(&heap, i, slot);
        }
        frame(
            "geometry descriptor admission",
            |l| {
                let sampler_heap = if let Some((texture, samplers, _)) = &sampled {
                    let rt = TargetView::rtv(texture, None).unwrap();
                    unsafe { l.clear_rtv(&rt, [73.0; 4], &[]).unwrap() };
                    l.barrier();
                    samplers.gpu_base
                } else {
                    0
                };
                l.set_graphics_pipeline(p.clone());
                l.gfx.topology = topo::TRIANGLELIST_ADJ;
                l.set_descriptor_heaps(heap.gpu_base, sampler_heap);
                l.gfx_root.set_root_signature(rs.clone()).unwrap();
                for (i, slot) in tables.clone().enumerate() {
                    l.gfx_root
                        .set_table(
                            i as u32,
                            heap.gpu_base
                                + u64::from(slot as u32 * descriptor::RESOURCE_DESCRIPTOR_SIZE),
                        )
                        .unwrap();
                }
                if indirect {
                    l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                        .unwrap();
                } else {
                    l.draw(6, 1, 0, 0).unwrap();
                }
            },
            |q, l| {
                for (i, stage) in ["Vertex", "Geometry", "Fragment"].into_iter().enumerate() {
                    set(&heap, i, wrong_slot);
                    let e = q.try_submit(&[&l.cb]).unwrap_err();
                    assert!(
                        e.contains("native descriptor admission") && e.contains(stage),
                        "{e}"
                    );
                    set(&heap, i, slots[i]);
                }
                if let Some((_, samplers, sampler)) = &sampled {
                    set(samplers, 0, [0; 24]);
                    let e = q.try_submit(&[&l.cb]).unwrap_err();
                    assert!(e.contains("Geometry") && e.contains("Sampler"), "{e}");
                    set(samplers, 0, *sampler);
                }
            },
            |x, y| {
                if (x, y) == (16, 15) {
                    [21, 42, 73, 149]
                } else {
                    CLEAR
                }
            },
        );
    }
}

fn adjacent_strips() {
    let vertices = [(0., 0., 0); 16];
    // D3D11 functional specification 13.10 gives the first three rows for
    // an eleven-vertex strip. Vertex ten is dangling and must be ignored.
    // In the indexed case a cut follows a dangling ninth vertex. The next
    // strip has exactly one triangle and two boundary neighbors.
    let ids = [0, 1, 2, 3, 4, 5, 6, 7, 8, u32::MAX, 10, 11, 12, 13, 14, 15];
    let ib = words(&ids);
    let args = words(&[ids.len() as u32, 1, 0, 0, 1]);
    let layout = IndirectLayout::new(20, &[(arg::DRAW_INDEXED, [0; 3])]).unwrap();
    for indexed in [false, true] {
        let mut d = desc(3);
        let rows: [[u8; 6]; 3] = if indexed {
            d.strip_cut = 2;
            [
                [0, 1, 2, 6, 4, 3],
                [2, 5, 6, 7, 4, 0],
                [10, 11, 12, 15, 14, 13],
            ]
        } else {
            [[0, 1, 2, 6, 4, 3], [2, 5, 6, 8, 4, 0], [4, 2, 6, 9, 8, 7]]
        };
        render(
            "triangle strip adjacency",
            &d,
            shader!("Ordered"),
            &vertices,
            |l| {
                l.gfx.topology = topo::TRIANGLESTRIP_ADJ;
                if indexed {
                    l.gfx.ib = Some((ib.gpu_va, std::mem::size_of_val(&ids) as u32, 42));
                    l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                        .unwrap();
                } else {
                    l.draw(11, 1, 0, 1).unwrap();
                }
            },
            |x, y| {
                if x < 6 && y < 3 {
                    [
                        rows[y as usize][x as usize] + 1,
                        x as u8 + 1,
                        y as u8 + 1,
                        255,
                    ]
                } else {
                    CLEAR
                }
            },
        );
    }
}

fn primitive_semantics() {
    let mut d = desc(3);
    d.ps = Some(shader!("PrimitiveColor"));
    render(
        "forwarded primitive ID",
        &d,
        shader!("Forward"),
        &[(2., 2., 10), (2., 8., 20), (10., 2., 30), (10., 8., 40)],
        |l| {
            l.gfx.topology = topo::TRIANGLESTRIP;
            l.draw(4, 1, 0, 1).unwrap();
        },
        |x, y| {
            if !(2..10).contains(&x) || !(2..8).contains(&y) {
                return CLEAR;
            }
            [
                if (2 * x - 3) * 6 + (2 * y - 3) * 8 < 96 {
                    50
                } else {
                    51
                },
                3,
                4,
                255,
            ]
        },
    );
    d.topology_type = 2;
    render(
        "line strip adjacency",
        &d,
        shader!("Neighbors"),
        &[
            (0., 0., 7),
            (2.5, 4.5, 8),
            (19.5, 17.5, 9),
            (3., 3., 10),
            (4., 4., 11),
        ],
        |l| {
            l.gfx.topology = topo::LINESTRIP_ADJ;
            l.draw(5, 1, 0, 1).unwrap();
        },
        |x, y| match (x, y) {
            (2, 4) => [20, 3, 4, 255],   // (7+0) + (10+3) + primitive 0
            (19, 17) => [25, 3, 4, 255], // (8+1) + (11+4) + primitive 1
            _ => CLEAR,
        },
    );
    let mut unlinked = desc(3);
    unlinked.ps = Some(shader!("PrimitiveColor"));
    assert!(matches!(
        preflight_native_geometry(&unlinked, shader!("Triangles")),
        Err(NativeGraphicsError::Invalid(_))
    ));
}

fn layered_strip<const BYTES: usize>(format: u32) {
    use d3d12_metal::state::blend;
    let mut d = desc(1);
    d.rtv_formats = vec![format];
    let scalar = matches!(format, 41 | 42);
    d.ps = if scalar {
        Some(include_bytes!("fixtures/export_routed.ps.dxil"))
    } else {
        Some(shader!("RoutedColor"))
    };
    if format == 41 {
        let a = &mut d.blend.RenderTarget[0];
        a.BlendEnable = 1;
        a.SrcBlend = blend::ONE;
        a.DestBlend = blend::SRC_ALPHA;
        a.BlendOp = 1;
        a.SrcBlendAlpha = blend::ONE;
        a.DestBlendAlpha = blend::ZERO;
        a.BlendOpAlpha = 1;
    }
    let rs = root();
    let p = Arc::new(
        GraphicsPipeline::new_with_geometry(rs.clone(), &d, shader!("Route"), "layered strip")
            .unwrap(),
    );
    assert!(p.gs_emu.as_ref().unwrap().gs.producer.is_native());
    let dxil_metal::StageInfo::LinkedFragment { outputs, .. } =
        p.ps.as_ref().unwrap().reflection.info
    else {
        panic!("routed fragment lost the pipeline export options");
    };
    let export = outputs.colors[0].unwrap();
    assert_eq!(outputs.unspecified_alpha, u8::from(format == 41));
    assert_eq!(outputs.float_bits_to_uint, u8::from(format == 42));
    let expected = match format {
        28 => (4, 15),
        41 => (4, 9),
        42 | 61 => (1, 1),
        _ => unreachable!(),
    };
    assert_eq!((export.width, export.mask), expected);
    let vb = words(&[0, 0, 23, 0]);
    let seed = words(&[0, 0, 7, 0]);
    let args = words(&[1, 1, 0, 0]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    for mode in 0..3 {
        pixels::<BYTES>(
            "leading layer, viewport and winding",
            format,
            2,
            |l| {
                l.set_graphics_pipeline(p.clone());
                l.gfx_root.set_root_signature(rs.clone()).unwrap();
                l.gfx_root.set_constants(0, 0, &[mode]).unwrap();
                l.gfx.topology = topo::POINTLIST;
                l.gfx.vbs[2] = (vb.gpu_va, 16, 16);
                l.gfx.vbs[5] = (vb.gpu_va, 8, 8);
                l.set_viewports(
                    [0., 16.]
                        .map(|origin| MTLViewport {
                            originX: origin,
                            originY: 0.,
                            width: 16.,
                            height: 32.,
                            znear: 0.,
                            zfar: 1.,
                        })
                        .to_vec(),
                );
                l.set_scissors(
                    [0, 16]
                        .map(|left| Rect {
                            left,
                            right: left + 16,
                            top: 0,
                            bottom: 32,
                        })
                        .to_vec(),
                );
                // Seed different nonzero red. The second draw must run and
                // give that destination zero weight in the blend.
                if format == 41 {
                    l.gfx.vbs[2] = (seed.gpu_va, 16, 16);
                    l.draw(1, 1, 0, 0).unwrap();
                    l.gfx.vbs[2] = (vb.gpu_va, 16, 16);
                }
                if mode == 1 {
                    l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                        .unwrap();
                } else {
                    l.draw(1, 1, 0, 0).unwrap();
                }
            },
            |_, _| {},
            |x, y, layer| {
                if !(2..10).contains(&(x % 16)) || !(2..8).contains(&y) {
                    return [0; BYTES];
                }
                let n = u32::from((2 * (x % 16) - 3) * 6 + (2 * y - 3) * 8 >= 96);
                // Outside the array or the 16 viewport slots, rasterize at
                // zero and preserve the shader value. An unbound slot drops
                // only its own primitive. The second triangle still completes.
                let (slice, viewport, raw_layer, raw_view) = match mode {
                    1 => (0, 0, 5 + n, 21 - n),
                    2 if n == 0 => return [0; BYTES],
                    _ => (n, 1 - n, n, 1 - n),
                };
                if layer != slice || x / 16 != viewport {
                    return [0; BYTES];
                }
                let bytes = if scalar {
                    let red = ((raw_layer + 1) * 32 + raw_view + 23 + n) as f32 / 64.;
                    red.to_le_bytes()
                } else {
                    [23 + n as u8, 1 + raw_layer as u8, 1 + raw_view as u8, 255]
                };
                std::array::from_fn(|i| bytes[i])
            },
        );
    }
}

fn legacy_instances(native: bool, combined: bool, format: u32) {
    draw_legacy_instances(native, combined, format, false)
}

fn draw_legacy_instances(native: bool, combined: bool, format: u32, verify_standalone: bool) {
    let vs = legacy::guest_vs();
    let gs = legacy::instanced_geometry(2, combined);
    let ps = legacy::solid_cyan();
    let mut d = desc(1);
    d.vs = &vs;
    d.ps = Some(&ps);
    d.input_layout.truncate(1);
    d.input_layout[0].format = format;
    d.input_layout[0].input_slot_class = 1;
    d.input_layout[0].instance_data_step_rate = 1;
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![],
        static_samplers: vec![],
        flags: 1,
    });
    let p = Arc::new(
        GraphicsPipeline::new_with_geometry(rs.clone(), &d, &gs, "SM5 instances").unwrap(),
    );
    let geometry = p.gs_emu.as_ref().unwrap();
    for stage in [&p.vs, &geometry.gs, p.ps.as_ref().unwrap()] {
        assert_eq!(stage.producer.is_native(), native);
    }
    assert_eq!(geometry.stage_in.is_none(), native);
    if verify_standalone {
        use dxil_metal::{
            CompileOptions, CompileRequest, InputTopology, ShaderPipeline, StageInMode,
        };
        let compiler = ShaderPipeline::global().unwrap();
        let mesh = CompileOptions {
            geometry_tessellation_emulation: true,
            ..Default::default()
        };
        let object = CompileOptions {
            stage_in_mode: StageInMode::SeparateFunction,
            input_topology: Some(InputTopology::Point),
            ..mesh.clone()
        };
        // Compile the original unnamed stages independently. Prove these
        // exact bytes and contracts are the ones exercised by the checked
        // renderer draw below. The two routes must retain distinct keys.
        for (bytes, opts, drawn) in [(&vs, &object, &p.vs), (&gs, &mesh, &geometry.gs)] {
            let request = CompileRequest::new(bytes, Some(&rs), opts).stage(drawn.stage);
            let standalone = compiler.compile(&request).unwrap();
            assert_ne!(standalone.key, drawn.key);
            assert_eq!(standalone.producer, drawn.producer);
            assert_eq!(standalone.reflection, drawn.reflection);
            assert_eq!(standalone.native_bindings, drawn.native_bindings);
            assert!(
                standalone.metallib == drawn.metallib,
                "different {:?} library",
                drawn.stage
            );
        }
    }
    // Draw instances move the triangles up by 0, 2 and 4 pixels. The two
    // GS instances move them up by 0 and 8, independently of the draw count.
    let mut data = [0; 12];
    (data[4], data[8]) = match format {
        2 => (0.5f32.to_bits(), 1f32.to_bits()),
        24 => (512, 1023),
        _ => unreachable!(),
    };
    let vb = words(&data);
    for instances in [1, 3] {
        frame(
            "SM5 primitive and instance registers",
            |l| {
                l.set_graphics_pipeline(p.clone());
                l.gfx.topology = topo::POINTLIST;
                l.gfx.vbs[2] = (vb.gpu_va, 48, 16);
                l.gfx_root.set_root_signature(rs.clone()).unwrap();
                l.draw(3, instances, 0, 0).unwrap();
            },
            |_, _| {},
            |x, y| {
                if matches!(x, 8 | 16 | 24)
                    && (0..instances).any(|i| y == 8 + 2 * i || y == 16 + 2 * i)
                {
                    [0, 255, 255, 255]
                } else {
                    CLEAR
                }
            },
        );
    }
}

#[test]
#[ignore = "requires a physical Metal 4 GPU and the Xcode Metal toolchain"]
fn standalone_geometry_readback() {
    if std::env::var_os("PF_GEOMETRY_TEST_CHILD").is_some() {
        draw_legacy_instances(true, false, 2, true);
        draw_legacy_instances(true, true, 2, true);
        return;
    }
    let dir = std::env::temp_dir().join(format!("standalone-geometry-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "standalone_geometry_readback",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("PF_GEOMETRY_TEST_CHILD", &dir)
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", "off")
        .env("PORT_SHADER_MANIFEST", "off")
        .env("PORT_PSO_MANIFEST", "off")
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_PSO_MANIFEST_FALLBACK", "0")
        .env("METAL_IRCONVERTER_DYLIB", dir.join("absent"))
        .env("AW2_DXILCONV", dir.join("absent"))
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("PORT_SHADER_SELECTION")
        .status()
        .unwrap();
    assert!(
        status.success(),
        "standalone geometry failed, artifacts in {}",
        dir.display()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

fn streams() {
    // DXIL opcode 99 completes the first triangle, then cuts before the
    // fourth vertex. An emit alone would fill the other half of this box.
    // The SM5 fragment stage also exercises a link across the two importers.
    let cyan = legacy::solid_cyan();
    let mut d = desc(1);
    d.ps = Some(&cyan);
    render(
        "DXIL emit then cut",
        &d,
        shader!("Combined"),
        &[(4., 2., 0)],
        |l| {
            l.gfx.topology = topo::POINTLIST;
            l.draw(1, 1, 0, 1).unwrap();
        },
        |x, y| {
            if (4..20).contains(&x)
                && (2..8).contains(&y)
                && (2 * x - 7) * 6 + (2 * y - 3) * 16 < 192
            {
                [0, 255, 255, 255]
            } else {
                CLEAR
            }
        },
    );
    render(
        "two restarted strips",
        &desc(1),
        shader!("Quads"),
        &[(2., 2., 13)],
        |l| {
            l.gfx.topology = topo::POINTLIST;
            l.draw(1, 1, 0, 1).unwrap();
        },
        |x, y| {
            if !(2..10).contains(&(x % 16)) || !(2..10).contains(&y) {
                return CLEAR;
            }
            [
                13,
                if x % 16 + y < 11 { 1 } else { 2 },
                (x / 16 + 1) as u8,
                255,
            ]
        },
    );
    render(
        "points",
        &desc(1),
        shader!("Points"),
        &[(2.5, 4.5, 13), (20.5, 17.5, 50)],
        |l| {
            l.gfx.topology = topo::POINTLIST;
            l.draw(2, 1, 0, 1).unwrap();
        },
        |x, y| match (x, y) {
            (2, 4) => [13, 1, 17, 255],
            (20, 17) => [51, 2, 17, 255],
            _ => CLEAR,
        },
    );
    render(
        "line with incomplete tail",
        &desc(2),
        shader!("Lines"),
        &[(2., 4.5, 13), (10., 4.5, 50), (14., 18., 7)],
        |l| {
            l.gfx.topology = topo::LINELIST;
            l.draw(3, 1, 0, 1).unwrap();
        },
        |x, y| {
            if (2..10).contains(&x) && y == 4 {
                [13, 1, 2, 255]
            } else {
                CLEAR
            }
        },
    );
}

fn rejects() {
    let reject = |d: &GraphicsDesc<'_>, gs, expected: &str| {
        let e = GraphicsPipeline::new_with_geometry(root(), d, gs, "negative")
            .err()
            .expect("must decline");
        assert!(e.contains(expected), "{e}");
    };
    let mut d = desc(3);
    d.input_layout.pop();
    reject(&d, shader!("Triangles"), "missing vertex input");
    let mut d = desc(3);
    d.ps = Some(shader!("VS"));
    reject(&d, shader!("Triangles"), "expected Pixel");
    reject(
        &desc(1),
        shader!("Triangles"),
        "conflicts with topology class",
    );
    let mut d = desc(1);
    d.ps = None;
    reject(&d, shader!("Multiple"), "stream");
}

#[test]
fn routing_preserves_the_group_pixel_options() {
    use d3d12_metal::metal::pipeline::GeometryRequests;
    use dxil_metal::native_dxil::geometry::ROUTED_FRAGMENT_ENTRY;

    let rs = root();
    let mut d = desc(1);
    d.sample_count = 4;
    d.sample_mask = 5;
    let blend = d3d12_metal::state::blend_state(&d.blend);
    let ordinary = |native| {
        GeometryRequests::new(&d, shader!("Quads"), &rs, &blend, native)
            .fragment()
            .unwrap()
            .options
            .clone()
    };
    let reference_options = ordinary(false);
    let mut native_options = ordinary(true);
    assert_eq!(reference_options.sample_mask, Some(5));
    assert_eq!(native_options.sample_mask, Some(5));
    assert_eq!(reference_options.native_fragment, None);
    assert_eq!(
        native_options.native_fragment.unwrap().colors[0]
            .unwrap()
            .mask,
        15
    );
    native_options.geometry_tessellation_emulation = true;
    native_options.metal_function_name = Some(ROUTED_FRAGMENT_ENTRY.into());

    d.ps = Some(shader!("RoutedColor"));
    let reference = GeometryRequests::new(&d, shader!("Route"), &rs, &blend, false);
    let native = GeometryRequests::new(&d, shader!("Route"), &rs, &blend, true);
    let pixel = reference.variants(&native).pixel.unwrap();
    assert_eq!(pixel.reference.options, &reference_options);
    assert_eq!(pixel.native_options, &native_options);
}

#[test]
fn original_links_are_checked_without_a_device_or_compiler() {
    let mut d = desc(3);
    let c = preflight_native_geometry(&d, shader!("Triangles")).unwrap();
    assert_eq!(c.vertex_fetch().slots, (1 << 2) | (1 << 5));
    // Unsupported packed conversion may select a reference group. A missing
    // semantic must still fail the original link in that same layout.
    d.input_layout[0].format = 24;
    assert!(matches!(
        preflight_native_geometry(&d, shader!("Triangles")),
        Err(NativeGraphicsError::Unsupported(_))
    ));
    d.input_layout.pop();
    assert!(matches!(
        preflight_native_geometry(&d, shader!("Triangles")),
        Err(NativeGraphicsError::Invalid(_))
    ));
    d.ps = None;
    d.input_layout = desc(3).input_layout;
    preflight_native_geometry(&d, shader!("Triangles")).unwrap();
    let mut broken = shader!("Triangles").to_vec();
    for s in broken
        .windows(4)
        .enumerate()
        .filter_map(|(i, w)| (w == b"TAG\0").then_some(i))
        .collect::<Vec<_>>()
    {
        broken[s] = b'X';
    }
    assert!(
        matches!(preflight_native_geometry(&d, &broken), Err(NativeGraphicsError::Invalid(reason)) if reason.contains("VS to GS"))
    );
}

// Optional private corpus. Only verified geometry recipes and their original
// blobs are copied, under this test's temporary directory. The input tree is
// never opened for writing or used as a cache fallback.
fn captured(dir: &std::path::Path) {
    use dxil_metal::pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, write_atomic_once, PortablePsoManifest,
        PsoRecipe, RECORDS_FILE,
    };
    let Some(source) = std::env::var_os("PORT_GEOMETRY_MANIFEST") else {
        return;
    };
    let m = PortablePsoManifest::load(PathBuf::from(source)).unwrap();
    assert!(m.clean_tail);
    let mut records = vec![];
    let mut keys = std::collections::HashSet::new();
    for e in &m.entries {
        if !matches!(e.recipe, PsoRecipe::Geometry { .. }) || !keys.insert(e.key) {
            continue;
        }
        for hash in e.recipe.blob_hashes() {
            write_atomic_once(&blob_path(dir, hash), &m.read_blob(hash).unwrap()).unwrap();
        }
        records.extend(encode_framed_payload(&encode_recipe(&e.recipe)));
    }
    let count = keys.len();
    assert!(count > 0, "no geometry recipes in PORT_GEOMETRY_MANIFEST");
    write_atomic_once(&dir.join(RECORDS_FILE), &records).unwrap();
    let p = pso_manifest::prewarm_for_current_device_dirs(Some(&[dir.to_owned()]), Some(1), false)
        .unwrap();
    assert_eq!(p.pso_total, count, "{p:?}");
    assert_eq!(p.pso_failed, 0, "{p:?}");
    eprintln!("Built {count} original geometry recipes");
}

#[test]
#[ignore = "requires a physical Metal 4 GPU and the Xcode Metal toolchain"]
fn native_geometry() {
    if let Ok(dir) = std::env::var("PF_GEOMETRY_TEST_CHILD") {
        let policy = std::env::var("PORT_SHADER_COMPILER").unwrap();
        let cached = std::env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only";
        if cached || policy == "native" {
            assert!(!dxil_metal::converter_available());
            assert!(!dxil_metal::dxilconv::available());
        }
        if cached {
            let dirs = [PathBuf::from(dir)];
            let recipes = dxil_metal::pso_manifest::PortablePsoManifest::load(&dirs[0])
                .unwrap()
                .inspect(true);
            let minimum = match policy.as_str() {
                "msc" => 1,
                "native" => 20,
                "prefer-native" => 21,
                _ => unreachable!(),
            };
            assert!(
                recipes.clean_tail && recipes.geometry >= minimum,
                "{recipes:?}"
            );
            assert_eq!(recipes.geometry, recipes.unique_recipes, "{recipes:?}");
            assert_eq!(
                recipes.missing_blobs + recipes.corrupt_blobs,
                0,
                "{recipes:?}"
            );
            let p =
                pso_manifest::prewarm_for_current_device_dirs(Some(&dirs), Some(1), false).unwrap();
            assert_eq!(p.pso_total, recipes.geometry, "{p:?}");
            assert_eq!(p.pso_failed, 0, "{p:?}");
            let v =
                pso_manifest::verify_cache_hits_for_current_device(Some(&dirs), Some(1)).unwrap();
            assert!(v.passed() && v.pso_hits == p.pso_total, "{v:?}");
            assert_eq!(v.archive_hits + v.memory_hits, v.pso_total as u64, "{v:?}");
            // Several portable descriptions can share one native PSO.
            // A fresh cache must open every distinct key from the archive.
            assert!(v.indexed_keys > 0, "{v:?}");
            assert_eq!(v.archive_hits as usize, v.indexed_keys, "{v:?}");
            if policy == "prefer-native" {
                // A linked selection is replayed only under the recipe's
                // group key. A standalone stage row would use a different key.
                assert_eq!(v.tier1_total, 0, "{v:?}");
            } else {
                assert!(v.tier1_total > 0 && v.tier1_hits == v.tier1_total, "{v:?}");
            }
            eprintln!("Geometry cache verification {v:?}");
        } else {
            captured(std::path::Path::new(&dir));
        }
        legacy_instances(policy != "msc", false, 2);
        // Both encodings must produce the same pixels. MSC 4.0.1
        // produces a blank image for the combined instruction on M3 Ultra.
        // Keep the CPU assertion intact when probing a newer converter.
        if policy != "msc" || std::env::var_os("PORT_GEOMETRY_TEST_MSC_COMBINED").is_some() {
            legacy_instances(policy != "msc", true, 2);
        }
        if policy == "prefer-native" {
            // R10G10B10A2_UNORM needs a reference stage-in. The original
            // shader bytes are identical to the native group above.
            legacy_instances(false, false, 24);
        }
        if policy == "msc" {
            return;
        }
        triangles();
        vertex_registers();
        index_restarts();
        indirect();
        indirect_restart_reuse();
        primitive_semantics();
        layered_strip::<4>(28); // RGBA8
        layered_strip::<1>(61); // Same PS, R8 only
        layered_strip::<4>(41); // Scalar PS, blend-only alpha
        layered_strip::<4>(42); // Same scalar PS, raw bits on R32_UINT
        adjacent_strips();
        stage_bindings(false);
        stage_bindings(true);
        streams();
        if policy == "native" {
            rejects();
        }
        return;
    }
    replay("native");
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and the reference converter for mixed selection"]
fn mixed_geometry() {
    replay("prefer-native");
}

#[test]
#[ignore = "requires Metal 4 and the reference SM5 and Metal converters"]
fn reference_geometry() {
    replay("msc");
}

fn replay(policy: &str) {
    let dir = std::env::temp_dir().join(format!(
        "pf-geometry-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let recipes = dir.join("recipes");
    for backend in ["inprocess", "cache-only"] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--ignored",
                "--exact",
                "native_geometry",
                "--test-threads=1",
                "--nocapture",
            ])
            .env("PF_GEOMETRY_TEST_CHILD", &recipes)
            .env("MTL_DEBUG_LAYER", "1")
            .env("PORT_SHADER_COMPILER", policy)
            .env("PORT_SHADER_BACKEND", backend)
            .env("PORT_SHADER_CACHE", dir.join("shaders"))
            .env("PORT_PSO_CACHE", dir.join(backend))
            .env("PORT_PSO_MANIFEST", &recipes)
            .env("PORT_SHADER_MANIFEST", dir.join("shader-recipes"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_PSO_MANIFEST_FALLBACK", "0")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("PORT_SHADER_SELECTION");
        if policy == "native" || backend == "cache-only" {
            child.env("METAL_IRCONVERTER_DYLIB", dir.join("missing-converter"));
        }
        let status = child.status().unwrap();
        assert!(
            status.success(),
            "{backend} child failed, artifacts in {}",
            dir.display()
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}
