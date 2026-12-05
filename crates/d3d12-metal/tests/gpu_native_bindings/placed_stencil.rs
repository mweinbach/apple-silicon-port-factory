//! Independent D32S8 owners at a single heap offset. Clear both planes on
//! activation, read only the stencil plane, and keep guards at either end.
use super::*;
use d3d12_metal::metal::cmdlist::{Barrier, TargetView};

const DS_WRITE: u32 = 0x10;
const READ: u32 = 0x40;

fn transition(r: &Resource, from: u32, to: u32) -> Barrier {
    Barrier::Transition(r as *const _ as usize, from, to)
}

fn clear(list: &mut CommandList, r: &Resource, value: u8) {
    let view = TargetView::dsv(r, Some(&[20, 3, 0, 0, 0, 0])).unwrap();
    unsafe {
        list.clear_dsv(&view, true, 0.375, true, value, &[])
            .unwrap()
    }
}

pub(super) fn run(q: &Queue) {
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 0),
        ],
        vec![],
    );
    let shader = include_bytes!("../fixtures/placed_stencil.cs.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "placed stencil").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 65536,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "depth aliases",
        )
        .unwrap(),
    );
    let make = || {
        Resource::new_placed_default(
            &parent,
            0,
            &ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: 8,
                Height: 2,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 19,
                SampleCount: 1,
                Flags: resource_flags::ALLOW_DEPTH_STENCIL,
                ..Default::default()
            },
            "placed D32S8",
        )
        .unwrap()
    };
    let (a, b) = (make(), make());
    let heap = tracked::new(2, true, "stencil views").unwrap();
    let srv = desc(&[22, 4, 0x1688, 0, 0, 1, 1, 0]);
    let select = |i: usize, r: &Resource| unsafe {
        tracked::write_srv(heap.cpu_base + i * STEP, Some(r), Some(&srv)).unwrap()
    };
    let out = [buffer(&[GUARD; 10]), buffer(&[GUARD; 10])];
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |ordered: bool| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        for (i, r) in [&a, &b].into_iter().enumerate() {
            if i == 1 && ordered {
                list.aliasing_barrier(Some(&a), Some(&b));
            }
            clear(&mut list, r, [23, 211][i]);
            list.barrier_list(&[transition(r, DS_WRITE, READ)]);
            list.compute_root
                .set_table(0, heap.gpu_base + (STEP * i) as u64)
                .unwrap();
            list.compute_root.set_descriptor(1, out[i].gpu_va).unwrap();
            list.dispatch(1, 1, 1).unwrap();
        }
        list.close().unwrap();
        list
    };
    let valid = record(true);
    let missing = record(false);
    select(0, &a);
    select(1, &b);
    let error = q.try_submit(&[&missing.cb]).unwrap_err();
    assert!(error.contains("without a matching aliasing barrier"), "{error}");
    select(1, &a);
    rejected(q, &valid, "without a matching aliasing barrier");
    for r in &out {
        assert_eq!(read::<10>(r), [GUARD; 10]);
    }
    select(1, &b);
    q.try_submit(&[&valid.cb]).unwrap();
    q.wait_idle();
    for (r, n) in out.iter().zip([23, 211]) {
        assert_eq!(read::<10>(r), [GUARD, n, n, n, n, n, n, n, n, GUARD]);
    }
    eprintln!("placed depth/stencil clears and plane reads passed");
    dormant(q, &parent, &b, &rs, &p);
}

// The typeless stencil plane has already been initialized. Merely binding
// an overlapping typed DSV for a color draw with neither test enabled must
// leave the prior bytes intact. No alias handoff occurs in this case.
fn dormant(
    q: &Queue,
    parent: &Arc<Heap>,
    source: &Resource,
    cs: &Arc<RootSignature>,
    read_plane: &Arc<ComputePipeline>,
) {
    use d3d12_metal::{
        metal::pipeline::{GraphicsDesc, GraphicsPipeline},
        state::{BlendDesc, DepthStencilState, RasterState},
        types::Rect,
    };
    use objc2_metal::MTLCullMode;
    let make = || {
        Resource::new_placed_default(
            parent,
            0,
            &ResourceDesc {
                Format: 20,
                ..source.desc
            },
            "typed depth",
        )
        .unwrap()
    };
    let typed = make();
    let rs = signature(vec![], vec![]);
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let pipeline = |depth_stencil| {
        let d = GraphicsDesc {
            vs: include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"),
            ps: Some(include_bytes!("../fixtures/placed_stencil.ps.dxil")),
            blend,
            sample_mask: u32::MAX,
            raster: RasterState {
                cull: MTLCullMode::None,
                ..Default::default()
            },
            depth_stencil,
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![2],
            dsv_format: 20,
            sample_count: 1,
        };
        Arc::new(GraphicsPipeline::new(rs.clone(), &d, "color and depth").unwrap())
    };
    let off = pipeline(DepthStencilState::without_depth_stencil());
    let on = pipeline(DepthStencilState::default());
    let heap = tracked::new(1, true, "late stencil").unwrap();
    let srv = desc(&[22, 4, 0x1688, 0, 0, 1, 1, 0]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let output = buffer(&[GUARD; 10]);
    let colors = buffer(&[GUARD; 128]);
    let target = texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET);
    let rtv = TargetView::rtv(&target, None).unwrap();
    let args = buffer(&[3, 1, 0, 0]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    let record = |dsv: &Resource, enable: bool, explicit_clear: bool, indirect: bool| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.set_graphics_pipeline(if enable { on.clone() } else { off.clone() });
        list.gfx_root.set_root_signature(rs.clone()).unwrap();
        list.gfx.topology = 4;
        list.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        list.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        list.set_render_targets(vec![rtv], Some(TargetView::dsv(dsv, None).unwrap()));
        list.barrier_list(&[transition(dsv, 0, DS_WRITE)]);
        if explicit_clear {
            clear(&mut list, dsv, 42);
        }
        if indirect {
            list.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
            // The deferred prepass must retain the first pipeline's choice.
            list.set_graphics_pipeline(on.clone());
        } else {
            list.draw(3, 1, 0, 0).unwrap();
        }
        list.set_compute_pipeline(read_plane.clone());
        list.compute_root.set_root_signature(cs.clone()).unwrap();
        list.compute_root.set_descriptor(1, output.gpu_va).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.barrier_list(&[transition(&target, 4, 0x800)]);
        list.copy_texture_region(
            CopyLoc::Footprint(&colors, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(&target, 0),
            None,
        )
        .unwrap();
        list.barrier_list(&[transition(&target, 0x800, 4), transition(dsv, DS_WRITE, 0)]);
        list.close().unwrap();
        list
    };
    let direct = record(&typed, false, false, false);
    let indirect = record(&typed, false, false, true);
    unsafe {
        tracked::write_srv(heap.cpu_base, Some(source), Some(&srv)).unwrap();
    }
    rejected(
        q,
        &record(&typed, true, false, false),
        "without a matching aliasing barrier",
    );
    rejected(
        q,
        &record(&typed, false, true, false),
        "without a matching aliasing barrier",
    );
    let stale = {
        let gone = make();
        record(&gone, false, false, false)
    };
    rejected(q, &stale, "recorded resource is no longer live");
    assert_eq!(read::<10>(&output), [GUARD; 10]);
    assert_eq!(read::<128>(&colors), [GUARD; 128]);
    for list in [direct, indirect] {
        write(&output, &[GUARD; 10]);
        write(&colors, &[GUARD; 128]);
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        assert_eq!(
            read::<10>(&output),
            [GUARD, 211, 211, 211, 211, 211, 211, 211, 211, GUARD]
        );
        for row in read::<128>(&colors).chunks_exact(64) {
            for pixel in row[..16].chunks_exact(4) {
                assert_eq!(pixel, [2f32, 3., 5., 7.].map(f32::to_bits));
            }
            assert_eq!(row[16..], [GUARD; 48]);
        }
    }
    eprintln!("disabled placed DSV preserved stencil across direct and indirect color draws");
}
