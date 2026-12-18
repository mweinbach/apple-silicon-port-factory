//! Render two instances into the middle two slices of a four-slice array.
//! Each instance uses a different viewport, layer and exported depth.
use super::*;
use d3d12_metal::state::blend;

const D32: u32 = 40;
const SLICES: u32 = 4;
const SLICE_BYTES: u32 = PITCH * N;

pub(super) fn copy(list: &mut CommandList, texture: &Resource) -> Resource {
    let rb = buffer(u64::from(SLICES * SLICE_BYTES), heap_type::READBACK);
    for i in 0..SLICES {
        list.copy_texture_region(
            CopyLoc::Footprint(
                &rb,
                PlacedFootprint {
                    offset: u64::from(SLICE_BYTES * i),
                    format: texture.desc.Format,
                    width: N,
                    height: N,
                    depth: 1,
                    row_pitch: PITCH,
                    _pad: 0,
                },
            ),
            [0; 3],
            CopyLoc::Subresource(texture, i),
            None,
        )
        .unwrap();
    }
    rb
}

fn read<const C: usize>(rb: &Resource, layer: u32, x: u32, y: u32) -> [f32; C] {
    let base = rb.buffer().unwrap().contents().as_ptr().cast::<u8>();
    let offset = layer * SLICE_BYTES + y * PITCH + x * 4 * C as u32;
    unsafe { base.add(offset as usize).cast::<[f32; C]>().read_unaligned() }
}

pub(super) fn run(expected: ShaderProducer) {
    let vs = signed(include_bytes!("../fixtures/layered.vs.dxil"));
    let ps = signed(include_bytes!("../fixtures/layered.ps.dxil"));
    let mut d = desc(&vs, &ps);
    d.input_layout.truncate(1);
    d.dsv_format = D32;
    let blend = &mut d.blend.RenderTarget[0];
    blend.BlendEnable = 1;
    blend.SrcBlend = blend::ONE;
    blend.DestBlend = blend::ONE;
    blend.BlendOp = 1; // ADD
    blend.SrcBlendAlpha = blend::ONE;
    blend.DestBlendAlpha = blend::ONE;
    blend.BlendOpAlpha = 1;
    let p = Arc::new(
        GraphicsPipeline::new_with_pso_opts(root(), &d, "layered", false, false, true).unwrap(),
    );
    assert_eq!(p.vs.producer, expected);
    assert_eq!(p.ps.as_ref().unwrap().producer, expected);
    let color = target(RGBA32_FLOAT, resource_flags::ALLOW_RENDER_TARGET, 1, SLICES as u16);
    let depth = target(D32, resource_flags::ALLOW_DEPTH_STENCIL, 1, SLICES as u16);
    let rtv = TargetView::rtv(&color, Some(&[RGBA32_FLOAT, 5, 0, 1, 2, 0])).unwrap();
    let dsv = TargetView::dsv(&depth, Some(&[D32, 4, 0, 0, 1, 2])).unwrap();
    let vb = upload(&[-1f32, -1., 3., -1., -1., 3.].map(f32::to_bits));

    let q = Queue::new(ListType::Direct, "layers").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    unsafe {
        list.clear_rtv(&TargetView::rtv(&color, None).unwrap(), [0.25; 4], &[]).unwrap();
        list.clear_dsv(&TargetView::dsv(&depth, None).unwrap(), true, 1., false, 0, &[]).unwrap();
    }
    list.gfx_root.set_root_signature(p.rs.clone()).unwrap();
    let strict_native = admits_strict_native(&p);
    list.set_graphics_pipeline(p);
    list.gfx.topology = d3d::TRIANGLELIST;
    list.gfx.vbs[2] = (vb.gpu_va, 24, 8);
    list.set_viewports(
        [0., f64::from(N / 2)]
            .map(|x| MTLViewport {
                originX: x,
                originY: 0.,
                width: f64::from(N / 2),
                height: f64::from(N),
                znear: 0.,
                zfar: 1.,
            })
            .to_vec(),
    );
    let full = Rect { left: 0, top: 0, right: N as i32, bottom: N as i32 };
    list.set_scissors(vec![full; 2]);
    if strict_native {
        list.set_render_targets(vec![rtv], Some(TargetView::dsv(&depth, None).unwrap()));
        assert!(list.draw(3, 2, 0, 1).unwrap_err().contains("layered"));
        list.set_render_targets(vec![rtv], Some(dsv));
        list.set_scissors(vec![full]);
        assert!(list.draw(3, 2, 0, 1).unwrap_err().contains("scissors"));
        list.set_scissors(vec![full; 2]);
        list.set_sample_positions(&[(0.5, 0.5)]);
        assert!(list.draw(3, 2, 0, 1).unwrap_err().contains("sample positions"));
        list.set_sample_positions(&[]);
    }
    list.set_render_targets(vec![rtv], Some(dsv));
    list.draw(3, 2, 0, 1).unwrap();
    // Repeating the draw would add the same color again unless LESS rejects equal depth.
    list.draw(3, 2, 0, 1).unwrap();
    let colors = copy(&mut list, &color);
    let depths = copy(&mut list, &depth);
    list.close().unwrap();
    q.submit(&[&list.cb]);
    q.wait_idle();
    for slice in 0..SLICES {
        for y in 0..N {
            for x in 0..N {
                let covered = (slice == 1 && x < N / 2) || (slice == 2 && x >= N / 2);
                let (rgba, z) = if covered {
                    let a = slice as f32 + 0.25;
                    ([a, a, 1.25, 0.25], slice as f32 * 0.25)
                } else {
                    ([0.25; 4], 1.)
                };
                assert_eq!(read::<4>(&colors, slice, x, y), rgba, "color {slice}:{x},{y}");
                assert_eq!(read::<1>(&depths, slice, x, y), [z], "depth {slice}:{x},{y}");
            }
        }
    }
    eprintln!("layered: all color and depth pixels match across four slices");
}
