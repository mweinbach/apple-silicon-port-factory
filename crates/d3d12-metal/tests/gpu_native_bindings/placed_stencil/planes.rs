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
    l.aliasing_barrier(None, Some(r));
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
    let equal = StencilFace {
        compare: MTLCompareFunction::Equal,
        pass: MTLStencilOperation::Keep,
        write_mask: 0,
        ..replace
    };
    let stencil_test = pipeline(
        &rs,
        DepthStencilState {
            front: Some(equal),
            back: Some(equal),
            ..state
        },
    );
    enum Draw {
        Direct,
        Indexed,
        Indirect,
        AfterClear(u32),
    }
    use Draw::*;
    let args = buffer(&[3, 1, 0, 0]);
    let ib = buffer(&[0, 1, 2]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    let record = |view, p: &Arc<GraphicsPipeline>, route| {
        let mut l = begin(&alloc, heap.gpu_base, &rs, rtv, view);
        l.barrier_list(&[transition(&target, 0, 4)]);
        unsafe { l.clear_rtv(&rtv, [-1.; 4], &[]).unwrap() };
        // A clear queued before a simultaneous read must reach the texture
        // before either shader fetches from it, even on an otherwise new pass.
        if let AfterClear(reference) = route {
            l.barrier_list(&[transition(&source, SAMPLE, DS_WRITE)]);
            unsafe {
                l.clear_dsv(&dsv(20, 0), true, 0.625, true, 41, &[])
                    .unwrap()
            };
            l.barrier_list(&[transition(&source, DS_WRITE, SAMPLE)]);
            l.set_stencil_ref(reference);
        }
        l.set_graphics_pipeline(p.clone());
        l.gfx_root.set_table(0, heap.gpu_base).unwrap();
        match route {
            Direct | AfterClear(_) => l.draw(3, 1, 0, 0).unwrap(),
            Indexed => {
                l.gfx.ib = Some((ib.gpu_va, 12, 42));
                l.draw_indexed(3, 1, 0, 0, 0).unwrap();
            }
            Indirect => l
                .execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap(),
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
    let direct = record(dsv(20, 3), &test, Direct);
    let indexed = record(dsv(20, 0), &test, Indexed);
    let indirect = record(dsv(20, 3), &test, Indirect);
    let changed = record(dsv(20, 3), &test, Direct);
    let pass = record(dsv(20, 3), &stencil_test, AfterClear(41));
    let fail = record(dsv(20, 3), &stencil_test, AfterClear(42));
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
        &record(dsv(20, 2), &writer, Direct),
        "incompatible overlapping",
    );
    rejected(
        q,
        &record(dsv(20, 1), &stencil_writer, Indirect),
        "incompatible overlapping",
    );
    // D24 has the same Metal format. It cannot prove a matching DSV.
    rejected(
        q,
        &record(dsv(45, 3), &test, Direct),
        "incompatible overlapping",
    );
    let d11 = TargetView::dsv_for_d3d11(&source, &[20, 4, 1, 1, 1, 1]).unwrap();
    rejected(q, &record(d11, &test, Direct), "incompatible overlapping");
    // Individually valid views must also match how each stage uses them.
    bind(0, &source, 22, 1);
    rejected(q, &direct, "D32S8 requires a native DXIL");
    bind(0, &source, 21, 0);
    bind(2, &source, 21, 0);
    rejected(q, &direct, "D32S8 requires a native DXIL");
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
    // Initially z=1/2 fails on the left. On the right the fragment adds
    // its two planes to the first texel fetched in the vertex stage.
    // Move just the comparison SRV to layer zero to make LESS fail.
    let untouched = [-1f32; 4];
    let right = [1., 234., 1., 4.];
    let cleared = [1.25, 82., 1., 4.];
    for (list, layer, colors, after_clear) in [
        (&direct, 1, [untouched, right], false),
        (&indexed, 1, [untouched, right], false),
        (&indirect, 1, [untouched, right], false),
        (&changed, 0, [untouched, [1., 234., 0., 4.]], false),
        (&pass, 1, [cleared; 2], true),
        (&fail, 1, [untouched; 2], true),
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
                assert_eq!(pixel, colors[x / 4].map(f32::to_bits));
            }
            assert_eq!(row[32..], [GUARD; 32]);
        }
        let (depth, stencil) = if after_clear {
            ([0.625f32; 2], [41u8; 2])
        } else {
            ([0.25, 0.75], [23, 211])
        };
        for row in read::<128>(&planes[0]).chunks_exact(64) {
            assert_eq!(row[..4], [depth[0].to_bits(); 4]);
            assert_eq!(row[4..8], [depth[1].to_bits(); 4]);
            assert_eq!(row[8..], [GUARD; 56]);
        }
        for row in read::<128>(&planes[1]).chunks_exact(64) {
            assert_eq!(row[..2], stencil.map(|s| u32::from_ne_bytes([s; 4])));
            assert_eq!(row[2..], [GUARD; 62]);
        }
    }
    eprintln!("packed array vertex, fragment, depth test and both plane stores passed");
}
