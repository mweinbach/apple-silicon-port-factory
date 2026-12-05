//! Placed DSVs. Check real plane handoffs, inactive attachments and
//! simultaneous shader reads with guarded color and stencil readbacks.
use super::*;
#[path = "placed_stencil/depth.rs"]
mod depth;
#[path = "placed_stencil/planes.rs"]
mod planes;
#[path = "placed_stencil/reuse.rs"]
mod reuse;
#[path = "placed_stencil/shape.rs"]
mod shape;
use d3d12_metal::metal::cmdlist::{Barrier, TargetView};

use d3d12_metal::{
    metal::pipeline::{GraphicsDesc, GraphicsPipeline},
    state::{BlendDesc, DepthStencilState, RasterState, StencilFace},
    types::Rect,
};
use objc2_metal::{MTLCompareFunction, MTLCullMode, MTLStencilOperation};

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
    assert!(
        error.contains("without a matching aliasing barrier"),
        "{error}"
    );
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
    sample_bound_depth(q, &parent, b.desc, (19, 20, 21), 0.875);
    sample_bound_depth(q, &parent, b.desc, (39, 40, 41), 0.625);
    // 26214 / 65535 is the D16 value nearest 0.4.
    sample_bound_depth(q, &parent, b.desc, (53, 55, 56), 0.4);
    planes::run(q, b.desc);
    shape::run(q, b.desc);
}

fn pipeline(
    root: &Arc<RootSignature>,
    ps: &[u8],
    depth_stencil: DepthStencilState,
    dsv_format: u32,
    sample_count: u32,
) -> Arc<GraphicsPipeline> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;

    let d = GraphicsDesc {
        vs: include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"),
        ps: Some(ps),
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
        dsv_format,
        sample_count,
    };
    Arc::new(GraphicsPipeline::new(root.clone(), &d, "color and depth").unwrap())
}

fn color_target(desc: ResourceDesc) -> Resource {
    Resource::new_committed_default(
        &ResourceDesc {
            Format: 2,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..desc
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "matching color",
    )
    .unwrap()
}

fn scissor(right: i32) -> Rect {
    Rect {
        left: 0,
        top: 0,
        right,
        bottom: 2,
    }
}

fn begin(
    alloc: &CommandAllocator,
    heap: u64,
    rs: &Arc<RootSignature>,
    rtv: TargetView,
    view: TargetView,
) -> CommandList {
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(alloc).unwrap();
    list.set_descriptor_heaps(heap, 0);
    list.gfx_root.set_root_signature(rs.clone()).unwrap();
    list.gfx.topology = 4;
    list.set_viewports_raw(&[(0., 0., 8., 2., 0., 1.)]);
    list.set_scissors(vec![scissor(8)]);
    list.set_render_targets(vec![rtv], Some(view));
    list
}

fn read_color(list: &mut CommandList, target: &Resource, colors: &Resource) {
    list.barrier_list(&[transition(target, 4, 0x800)]);
    list.copy_texture_region(
        CopyLoc::Footprint(colors, footprint(8, 2)),
        [0; 3],
        CopyLoc::Subresource(target, 0),
        None,
    )
    .unwrap();
    list.barrier_list(&[transition(target, 0x800, 4)]);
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
    let color = |ds| {
        pipeline(
            &rs,
            include_bytes!("../fixtures/placed_stencil.ps.dxil"),
            ds,
            20,
            1,
        )
    };
    let off = color(DepthStencilState::without_depth_stencil());
    let on = color(DepthStencilState::default());
    let replace = StencilFace {
        compare: MTLCompareFunction::Always,
        fail: MTLStencilOperation::Keep,
        depth_fail: MTLStencilOperation::Keep,
        pass: MTLStencilOperation::Replace,
        read_mask: 255,
        write_mask: 255,
    };
    let stencil = color(DepthStencilState {
        front: Some(replace),
        back: Some(replace),
        ..DepthStencilState::without_depth_stencil()
    });
    let heap = tracked::new(1, true, "late stencil").unwrap();
    let srv = desc(&[22, 4, 0x1688, 0, 0, 1, 1, 0]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let output = buffer(&[GUARD; 10]);
    let colors = buffer(&[GUARD; 128]);
    let target = color_target(source.desc);
    let rtv = TargetView::rtv(&target, None).unwrap();
    // A single executed draw with enough possible records to exercise
    // deferred compute expansion when the ICB prepass is enabled.
    const MAX: u32 = 65;
    let args = buffer(&[3, 1, 0, 0].repeat(MAX as usize));
    let count = buffer(&[1]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    let begin = |view| begin(&alloc, heap.gpu_base, &rs, rtv, view);
    let draw = |list: &mut CommandList, indirect| {
        if indirect {
            list.execute_indirect(&layout, MAX, args.gpu_va, None, Some(count.gpu_va))
                .unwrap();
        } else {
            list.draw(3, 1, 0, 0).unwrap();
        }
    };
    let read_stencil = |list: &mut CommandList| {
        list.set_compute_pipeline(read_plane.clone());
        list.compute_root.set_root_signature(cs.clone()).unwrap();
        list.compute_root.set_descriptor(1, output.gpu_va).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.dispatch(1, 1, 1).unwrap();
    };
    // All of these can normalize to the same legacy Metal view as a
    // valid D32S8 DSV. None can establish a matching native attachment.
    for invalid in [
        [45, 3, 0, 0, 0, 0],     // D24S8
        [20, 3, 0, 65536, 0, 0], // truncated mip
        [20, 4, 0, 0, 0, 2],     // clamped array size
        [20, 5, 0, 0, 0, 0],     // multisample view
    ] {
        let mut list = begin(TargetView::dsv(&typed, Some(&invalid)).unwrap());
        list.set_graphics_pipeline(off.clone());
        let error = list.draw(3, 1, 0, 0).unwrap_err();
        assert!(
            error.contains("invalid inactive depth/stencil view"),
            "{error}"
        );
        list.close().unwrap();
    }
    let mut list = begin(TargetView::dsv(&typed, Some(&[20, 3, 2, 0, 0, 0])).unwrap());
    list.set_graphics_pipeline(stencil.clone());
    assert!(list
        .draw(3, 1, 0, 0)
        .unwrap_err()
        .contains("enabled stencil writes"));
    list.close().unwrap();
    let record =
        |dsv: &Resource, pso: &Arc<GraphicsPipeline>, explicit_clear: bool, indirect: bool| {
            let mut list = begin(TargetView::dsv(dsv, None).unwrap());
            list.set_graphics_pipeline(pso.clone());
            list.barrier_list(&[transition(dsv, 0, DS_WRITE)]);
            if explicit_clear {
                clear(&mut list, dsv, 42);
            }
            draw(&mut list, indirect);
            // A deferred prepass must retain the first pipeline's choice.
            list.set_graphics_pipeline(on.clone());
            read_stencil(&mut list);
            read_color(&mut list, &target, &colors);
            list.barrier_list(&[transition(dsv, DS_WRITE, 0)]);
            list.close().unwrap();
            list
        };
    let prepasses = || {
        d3d12_metal::metal::encstats::c::icb_prepass_cs.load(std::sync::atomic::Ordering::Relaxed)
    };
    let before = prepasses();
    let direct = record(&typed, &off, false, false);
    let indirect = record(&typed, &off, false, true);
    if d3d12_metal::metal::encstats::active() {
        eprintln!(
            "disabled placed DSV compute prepasses: {}",
            prepasses() - before
        );
    }
    unsafe {
        tracked::write_srv(heap.cpu_base, Some(source), Some(&srv)).unwrap();
    }
    rejected(
        q,
        &record(&typed, &on, false, false),
        "without a matching aliasing barrier",
    );
    rejected(
        q,
        &record(&typed, &stencil, false, true),
        "without a matching aliasing barrier",
    );
    rejected(
        q,
        &record(&typed, &off, true, false),
        "without a matching aliasing barrier",
    );
    let stale = {
        let gone = make();
        record(&gone, &off, false, false)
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
            for pixel in row[..32].chunks_exact(4) {
                assert_eq!(pixel, [2f32, 3., 5., 7.].map(f32::to_bits));
            }
            assert_eq!(row[32..], [GUARD; 32]);
        }
    }
    eprintln!("disabled placed DSV preserved stencil across direct and indirect color draws");

    // Keep one DSV bound. Its real clear must survive outside the active
    // scissor, and only the middle draw may write its stencil values.
    for indirect in [false, true] {
        write(&output, &[GUARD; 10]);
        let mut list = begin(TargetView::dsv(source, Some(&[20, 3, 0, 0, 0, 0])).unwrap());
        list.barrier_list(&[transition(source, READ, DS_WRITE)]);
        clear(&mut list, source, 41);
        list.set_graphics_pipeline(off.clone());
        draw(&mut list, indirect);
        list.set_graphics_pipeline(stencil.clone());
        list.set_stencil_ref(73);
        list.set_scissors(vec![scissor(4)]);
        draw(&mut list, indirect);
        list.set_graphics_pipeline(off.clone());
        list.set_scissors(vec![scissor(8)]);
        draw(&mut list, indirect);
        list.barrier_list(&[transition(source, DS_WRITE, READ)]);
        read_stencil(&mut list);
        list.close().unwrap();
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        assert_eq!(
            read::<10>(&output),
            [GUARD, 73, 73, 73, 73, 41, 41, 41, 41, GUARD]
        );
    }
    eprintln!("placed stencil writes and explicit clear survived both pipeline switches");
}

// A depth shader read touches real heap storage even when the same draw
// needs the bound DSV only for its shape.
fn sample_bound_depth(
    q: &Queue,
    parent: &Arc<Heap>,
    base: ResourceDesc,
    (storage, dsv, srv_format): (u32, u32, u32),
    value: f32,
) {
    let depth = ResourceDesc {
        Format: storage,
        ..base
    };
    let make = || Resource::new_placed_default(parent, 0, &depth, "sampled depth").unwrap();
    let (source, other) = (make(), make());
    let heap = tracked::new(1, true, "sampled depth").unwrap();
    let srv = desc(&[srv_format, 4, 0x1688, 0, 0, 1, 0, 0]);
    let select =
        |r: &Resource| unsafe { tracked::write_srv(heap.cpu_base, Some(r), Some(&srv)).unwrap() };
    let table = signature(
        vec![Param::DescriptorTable(vec![range(Class::Srv, 1, 0, 1, 0)])],
        vec![],
    );
    let ps = include_bytes!("../fixtures/placed_stencil.read.ps.dxil");
    let off = pipeline(
        &table,
        ps,
        DepthStencilState::without_depth_stencil(),
        dsv,
        1,
    );
    let test = pipeline(
        &table,
        ps,
        DepthStencilState {
            depth_write: false,
            depth_compare: MTLCompareFunction::LessEqual,
            ..Default::default()
        },
        dsv,
        1,
    );
    let writer = pipeline(
        &table,
        include_bytes!("../fixtures/placed_stencil.ps.dxil"),
        DepthStencilState::default(),
        dsv,
        1,
    );
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let target = color_target(depth);
    let colors = depth::readback();
    let rtv = TargetView::rtv(&target, None).unwrap();
    let words = |flags| [dsv, 3, flags, 0, 0, 0];
    let view = |r: &Resource, flags| TargetView::dsv(r, Some(&words(flags))).unwrap();
    let d3d11 = |flags| TargetView::dsv_for_d3d11(&source, &words(flags)).unwrap();
    let clear_depth = |list: &mut CommandList, r: &Resource, value| unsafe {
        list.clear_dsv(&view(r, 0), true, value, storage == 19, 17, &[])
            .unwrap()
    };
    const SAMPLE: u32 = 0x20 | 0x80; // DEPTH_READ | PIXEL_SHADER_RESOURCE
    let mut init = CommandList::new(ListType::Direct).unwrap();
    init.begin(&alloc).unwrap();
    init.aliasing_barrier(None, Some(&source));
    init.barrier_list(&[transition(&source, 0, DS_WRITE)]);
    clear_depth(&mut init, &source, value);
    init.barrier_list(&[transition(&source, DS_WRITE, SAMPLE)]);
    init.close().unwrap();
    q.try_submit(&[&init.cb]).unwrap();
    q.wait_idle();

    let record = |attachment, pso: &Arc<GraphicsPipeline>, prior_clear, switch| {
        let mut list = begin(&alloc, heap.gpu_base, &table, rtv, attachment);
        list.barrier_list(&[transition(&target, 0, 4)]);
        unsafe { list.clear_rtv(&rtv, [-1.; 4], &[]).unwrap() };
        if prior_clear {
            list.barrier_list(&[transition(&other, 0, DS_WRITE)]);
            clear_depth(&mut list, &other, 0.125);
        }
        list.set_graphics_pipeline(pso.clone());
        list.gfx_root.set_table(0, heap.gpu_base).unwrap();
        list.draw(3, 1, 0, 0).unwrap();
        if switch {
            // Unchanged views. A descriptor-free writer stores z=0 in
            // the first two columns. Both the test and load must see it.
            list.barrier_list(&[transition(&source, SAMPLE, DS_WRITE)]);
            list.set_graphics_pipeline(writer.clone());
            list.set_scissors(vec![scissor(2)]);
            list.draw(3, 1, 0, 0).unwrap();
            list.barrier_list(&[transition(&source, DS_WRITE, SAMPLE)]);
            list.set_graphics_pipeline(pso.clone());
            list.set_scissors(vec![scissor(8)]);
            list.draw(3, 1, 0, 0).unwrap();
        }
        read_color(&mut list, &target, &colors);
        list.barrier_list(&[transition(&target, 4, 0)]);
        list.close().unwrap();
        list
    };
    let read_only = if storage == 19 { 3 } else { 1 };
    let flagged = view(&source, read_only);
    let normal = view(&source, 0);
    let valid = record(flagged, &off, false, false);
    let active = record(normal, &test, false, true);
    select(&source);
    rejected(
        q,
        &record(normal, &off, false, false),
        "incompatible overlapping",
    );
    rejected(
        q,
        &record(d3d11(0), &test, false, false),
        "incompatible overlapping",
    );
    rejected(
        q,
        &record(flagged, &off, true, false),
        "without a matching aliasing barrier",
    );
    let stale = {
        let gone = make();
        record(view(&gone, 0), &test, false, false)
    };
    rejected(q, &stale, "recorded resource is no longer live");
    select(&other);
    rejected(q, &valid, "overlapping placed allocations in one operation");
    rejected(
        q,
        &active,
        "overlapping placed allocations in one operation",
    );
    assert_eq!(read::<128>(&colors), [GUARD; 128]);
    select(&source);
    for (list, switched) in [
        (valid, false),
        (record(d3d11(read_only), &test, false, false), false),
        (active, true),
    ] {
        write(&colors, &[GUARD; 128]);
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        for row in read::<128>(&colors).chunks_exact(64) {
            for (x, pixel) in row[..32].chunks_exact(4).enumerate() {
                let expected = if switched && x < 2 { 0.0 } else { value };
                assert_eq!(pixel, [expected, 3., 5., 7.].map(f32::to_bits));
            }
            assert_eq!(row[32..], [GUARD; 32]);
        }
    }
    eprintln!("DSV {dsv} checked D3D11 flags, D3D12 write switches, placement and lifetime");
}
