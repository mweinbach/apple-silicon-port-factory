//! Late ordinary, comparison and stencil reads from the active DSV.
use super::*;
use d3d12_metal::{
    layout::copyable_footprints,
    metal::{encstats, resource::allocation_info},
};
use std::sync::atomic::Ordering::Relaxed;

const SAMPLE: u32 = 0x20 | 0x40 | 0x80; // depth test, vertex and fragment reads

fn pipeline(rs: &Arc<RootSignature>, state: DepthStencilState) -> Arc<GraphicsPipeline> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: include_bytes!("../../fixtures/packed_depth.vs.dxil"),
        ps: Some(include_bytes!("../../fixtures/packed_depth.ps.dxil")),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: state,
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![2],
        dsv_format: 20,
        sample_count: 1,
    };
    let p = GraphicsPipeline::new(rs.clone(), &d, "shared packed depth").unwrap();
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    Arc::new(p)
}

// Mip one of layer one has depth 1/4 and stencil 23 on the left, depth
// 3/4 and stencil 211 on the right. Poison every other mip and layer.
fn initialize(q: &Queue, alloc: &CommandAllocator, r: &Resource) {
    let (levels, size) = copyable_footprints(&r.desc, 0, 8, 0).unwrap();
    let mut data = vec![GUARD; size.div_ceil(4) as usize];
    for (i, level) in levels.iter().enumerate() {
        let f = level.footprint;
        for y in 0..f.height {
            let row = (f.offset as usize + (y * f.row_pitch) as usize) / 4;
            let n = level.row_size as usize / 4;
            for x in 0..n {
                let left = x < n / 2;
                data[row + x] = match i {
                    3 => if left { 0.25f32 } else { 0.75f32 }.to_bits(),
                    7 => u32::from_ne_bytes([if left { 23 } else { 211 }; 4]),
                    0..=2 => 0.125f32.to_bits(),
                    _ => 0xabab_abab,
                };
            }
        }
    }
    let src = buffer(&data);
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(alloc).unwrap();
    l.barrier_list(&[transition(r, 0, 0x400)]);
    for (i, level) in levels.iter().enumerate() {
        if i == 4 {
            l.barrier();
        }
        l.copy_texture_region(
            CopyLoc::Subresource(r, i as u32),
            [0; 3],
            CopyLoc::Footprint(&src, level.footprint),
            None,
        )
        .unwrap();
    }
    l.barrier_list(&[transition(r, 0x400, SAMPLE)]);
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
}

pub(super) fn run(q: &Queue, base: ResourceDesc) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 3, 0)])],
        vec![
            StaticSampler {
                filter: 0,
                ..Default::default()
            },
            StaticSampler {
                shader_register: 1,
                filter: 0x80,
                comparison_func: 2,
                ..Default::default()
            },
        ],
    );
    let array = ResourceDesc {
        Width: 16,
        Height: 4,
        DepthOrArraySize: 2,
        MipLevels: 2,
        ..base
    };
    let (size, alignment) = allocation_info(&array).unwrap();
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: size,
                Alignment: alignment,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "packed aliases",
        )
        .unwrap(),
    );
    let make = || Resource::new_placed_default(&parent, 0, &array, "packed array").unwrap();
    let (source, alias) = (make(), make());
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    initialize(q, &alloc, &source);
    let target = color_target(base);
    let rtv = TargetView::rtv(&target, None).unwrap();
    let out = depth::readback();
    let planes = [depth::readback(), depth::readback()];
    let heap = tracked::new(3, true, "late plane reads").unwrap();
    let stage = tracked::new(1, false, "copied plane").unwrap();
    let select = |i: usize, r: &Resource, fmt, plane, layer| unsafe {
        let d = desc(&[fmt, 5, 0x1688, 0, 1, 1, layer, 1, plane]);
        tracked::write_srv(stage.cpu_base, Some(r), Some(&d)).unwrap();
        tracked::copy(heap.cpu_base + i * STEP, stage.cpu_base, 1);
    };
    let bind = |i, r: &Resource, fmt, plane| select(i, r, fmt, plane, 1);
    let dsv = |format, flags| TargetView::dsv(&source, Some(&[format, 4, flags, 1, 1, 1])).unwrap();
    let state = DepthStencilState {
        depth_write: false,
        depth_compare: MTLCompareFunction::LessEqual,
        ..Default::default()
    };
    let test = pipeline(&rs, state);
    let writer = pipeline(
        &rs,
        DepthStencilState {
            depth_write: true,
            ..state
        },
    );
    let replace = StencilFace {
        compare: MTLCompareFunction::Always,
        fail: MTLStencilOperation::Keep,
        depth_fail: MTLStencilOperation::Keep,
        pass: MTLStencilOperation::Replace,
        read_mask: 255,
        write_mask: 255,
    };
    let stencil_writer = pipeline(
        &rs,
        DepthStencilState {
            front: Some(replace),
            back: Some(replace),
            ..state
        },
    );
    let args = buffer(&[3, 1, 0, 0]);
    let ib = buffer(&[0, 1, 2]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    let record = |view, p: &Arc<GraphicsPipeline>, route| {
        let mut l = begin(&alloc, heap.gpu_base, &rs, rtv, view);
        l.barrier_list(&[transition(&target, 0, 4)]);
        unsafe { l.clear_rtv(&rtv, [-1.; 4], &[]).unwrap() };
        l.set_graphics_pipeline(p.clone());
        l.gfx_root.set_table(0, heap.gpu_base).unwrap();
        match route {
            "direct" => l.draw(3, 1, 0, 0).unwrap(),
            "indexed" => {
                l.gfx.ib = Some((ib.gpu_va, 12, 42));
                l.draw_indexed(3, 1, 0, 0, 0).unwrap();
            }
            "indirect" => l
                .execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap(),
            _ => unreachable!(),
        }
        read_color(&mut l, &target, &out);
        l.barrier_list(&[
            transition(&target, 4, 0),
            transition(&source, SAMPLE, 0x800),
        ]);
        for (i, dst) in planes.iter().enumerate() {
            l.copy_texture_region(
                CopyLoc::Footprint(
                    dst,
                    PlacedFootprint {
                        format: [39, 60][i],
                        ..footprint(8, 2)
                    },
                ),
                [0; 3],
                CopyLoc::Subresource(&source, [3, 7][i]),
                None,
            )
            .unwrap();
        }
        l.barrier_list(&[transition(&source, 0x800, SAMPLE)]);
        l.close().unwrap();
        l
    };
    let passes = encstats::c::draw_pass.load(Relaxed);
    let before = encstats::c::ro_dsv_dontcare.load(Relaxed);
    let direct = record(dsv(20, 3), &test, "direct");
    let indexed = record(dsv(20, 0), &test, "indexed");
    let indirect = record(dsv(20, 3), &test, "indirect");
    let changed = record(dsv(20, 3), &test, "direct");
    // A DontCare store can appear to preserve both planes on one device.
    // With encoder counters enabled check the actual store choices too.
    if encstats::active() {
        assert!(encstats::c::draw_pass.load(Relaxed) > passes);
        assert_eq!(encstats::c::ro_dsv_dontcare.load(Relaxed), before);
    }

    bind(0, &source, 21, 0);
    bind(1, &source, 21, 0);
    bind(2, &source, 22, 1);
    rejected(
        q,
        &record(dsv(20, 2), &writer, "direct"),
        "incompatible overlapping",
    );
    rejected(
        q,
        &record(dsv(20, 1), &stencil_writer, "indirect"),
        "incompatible overlapping",
    );
    // D24 has the same Metal format. It cannot prove a matching DSV.
    rejected(
        q,
        &record(dsv(45, 3), &test, "direct"),
        "incompatible overlapping",
    );
    let d11 = TargetView::dsv_for_d3d11(&source, &[20, 4, 1, 1, 1, 1]).unwrap();
    rejected(q, &record(d11, &test, "direct"), "incompatible overlapping");
    bind(2, &alias, 22, 1);
    rejected(q, &direct, "overlapping placed allocations");
    bind(2, &source, 22, 1);
    {
        let gone = make();
        bind(1, &gone, 21, 0);
    }
    rejected(q, &indexed, "no matching live view");
    // The comparison and ordinary descriptors can encode identical bytes.
    // A bad plane must fail for the exact copied generation. Repair in place.
    bind(1, &source, 21, 1);
    assert_eq!(bytes(heap.cpu_base), bytes(heap.cpu_base + STEP));
    rejected(q, &indirect, "plane 0");
    bind(1, &source, 21, 0);
    for dst in [&out, &planes[0], &planes[1]] {
        assert_eq!(read::<128>(dst), [GUARD; 128]);
    }
    // Change only the comparison SRV for the second closed direct list.
    // The other layer has depth 1/8, so LESS now fails.
    for (list, layer, cmp) in [
        (&direct, 1, 1.),
        (&indexed, 1, 1.),
        (&indirect, 1, 1.),
        (&changed, 0, 0.),
    ] {
        select(1, &source, 21, 0, layer);
        for dst in [&out, &planes[0], &planes[1]] {
            write(dst, &[GUARD; 128]);
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        for row in read::<128>(&out).chunks_exact(64) {
            for (x, pixel) in row[..32].chunks_exact(4).enumerate() {
                // z=1/2 fails the left depth test. The vertex still loaded
                // the first texel. The right fragment adds its own two planes
                // and the comparison result.
                let color = if x < 4 {
                    [-1f32; 4]
                } else {
                    [1., 234., cmp, 4.]
                };
                assert_eq!(pixel, color.map(f32::to_bits));
            }
            assert_eq!(row[32..], [GUARD; 32]);
        }
        for row in read::<128>(&planes[0]).chunks_exact(64) {
            assert_eq!(row[..4], [0.25f32.to_bits(); 4]);
            assert_eq!(row[4..8], [0.75f32.to_bits(); 4]);
            assert_eq!(row[8..], [GUARD; 56]);
        }
        for row in read::<128>(&planes[1]).chunks_exact(64) {
            assert_eq!(row[..2], [0x1717_1717, 0xd3d3_d3d3]);
            assert_eq!(row[2..], [GUARD; 62]);
        }
    }
    eprintln!("packed array vertex, fragment, depth test and both plane stores passed");
}
