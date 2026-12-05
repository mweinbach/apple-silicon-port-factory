//! One draw reads a layer, the view dimensions, the original 2D image
//! through a separate root, and a neighbor beyond a hole in the same table.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        descriptor::resource_heap as srv,
        heap::Heap,
        pipeline::{GraphicsDesc, GraphicsPipeline},
        resource::allocation_info,
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::{HeapDesc, Rect},
};
use dxil_metal::native::NativeBindings;
use objc2_metal::MTLCullMode;

#[path = "slice/compute.rs"]
mod compute;
#[path = "slice/gather.rs"]
mod gather;
#[path = "slice/roots.rs"]
mod roots;
#[path = "slice/vertex.rs"]
mod vertex;

const ARRAY: &[u32] = &[42, 5, 0x1688, 0, 0, 2, 0, 1];
const TWO: &[u32] = &[42, 5, 0x1688, 0, 0, 2, 0, 2];
const IMAGE: &[u32] = &[42, 4, 0x1688, 0, 0, 2];
// Force one, default alpha, force zero, red. Rebase to mip 1.
const MAPPED: &[u32] = &[42, 4, 0x111d, 0, 1, u32::MAX];
const ZERO: [u32; 4] = [0, 0, 0, 1];
const DIMS: [u32; 4] = [4, 2, 1, 2];
const PLAIN: [u32; 4] = [37, 0, 0, 1];

fn submit(q: &Queue, l: &CommandList) {
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn image(q: &Queue, layers: u16, first: u32, placed: bool) -> Box<Resource> {
    chains(q, 42, layers, 0, placed, |i, data| {
        data[..4].copy_from_slice(&[first + 10 * i, first + 10 * i + 1, 7, 8]);
    })
}

fn chains(
    q: &Queue,
    format: u32,
    layers: u16,
    flags: u32,
    placed: bool,
    fill: impl Fn(u32, &mut [u32]),
) -> Box<Resource> {
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 4,
        Height: 2,
        DepthOrArraySize: layers,
        MipLevels: 2,
        SampleCount: 1,
        Format: format,
        Flags: flags,
        ..Default::default()
    };
    let r = Box::new(if placed {
        let h = Arc::new(
            Heap::new(
                &HeapDesc {
                    SizeInBytes: allocation_info(&d).unwrap().0,
                    Properties: HeapProperties {
                        Type: heap_type::DEFAULT,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "one placed image",
            )
            .unwrap(),
        );
        Resource::new_placed_default(&h, 0, &d, "placed image").unwrap()
    } else {
        texture(format, layers, 2, flags)
    });
    let n = u32::from(layers) * 2;
    let mut data = vec![0; n as usize * 128];
    for (i, words) in data.chunks_exact_mut(128).enumerate() {
        fill(i as u32, words);
    }
    let upload = buffer(&data);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    for i in 0..n {
        let fp = PlacedFootprint {
            format,
            offset: u64::from(i) * 512,
            ..footprint(4 >> (i % 2), 2 >> (i % 2))
        };
        l.copy_texture_region(
            CopyLoc::Subresource(&r, i),
            [0; 3],
            CopyLoc::Footprint(&upload, fp),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    submit(q, &l);
    r
}

// Only slice 0, mip 0 is attached. Put different texels in the two
// neighboring subresources so a read proves both coordinates.
fn target(q: &Queue) -> Box<Resource> {
    chains(
        q,
        3,
        2,
        resource_flags::ALLOW_RENDER_TARGET,
        false,
        |i, data| match i {
            1 => data[..4].copy_from_slice(&[10, 11, 12, 13]),
            2 => data[..4].copy_from_slice(&[20, 21, 22, 23]),
            _ => {}
        },
    )
}

#[derive(Clone, Copy)]
enum Layout {
    Ordinary,
    Images,
    SameSlot,
    Indexed,
    SameTable,
    Mixed,
    Vertex,
}

fn pipeline(layout: Layout, native: bool) -> Arc<GraphicsPipeline> {
    let indexed = matches!(layout, Layout::Indexed | Layout::SameTable);
    let mixed = matches!(layout, Layout::Mixed);
    let vertex = matches!(layout, Layout::Vertex);
    let images = matches!(layout, Layout::Images);
    let mut rows = if mixed || vertex {
        vec![range(Class::Srv, 7, 0, 1, 2)]
    } else if images {
        vec![range(Class::Srv, 2, 0, 1, 5)]
    } else {
        vec![range(Class::Srv, 0, 0, 1, 2), range(Class::Srv, 2, 0, 1, 5)]
    };
    if matches!(layout, Layout::SameSlot) {
        rows.push(range(Class::Srv, 1, 0, 1, 2));
    }
    if matches!(layout, Layout::SameTable) {
        rows.push(range(Class::Srv, 3, 0, 4, 6));
    }
    let mut params = vec![
        Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 4,
        },
        Param::DescriptorTable(rows),
    ];
    if !matches!(layout, Layout::SameSlot | Layout::Mixed | Layout::Vertex) {
        params.push(Param::DescriptorTable(vec![range(Class::Srv, 1, 0, 1, 0)]));
    }
    if matches!(layout, Layout::Indexed) {
        params.push(Param::DescriptorTable(vec![range(Class::Srv, 3, 0, 4, 0)]));
    }
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: if vertex {
            include_bytes!("../fixtures/vertex_array.vs.dxil")
        } else if images {
            include_bytes!("../fixtures/selected_image.vs.dxil")
        } else {
            include_bytes!("../fixtures/single_slice.vs.dxil")
        },
        ps: Some(if vertex {
            include_bytes!("../fixtures/vertex_array.ps.dxil")
        } else if images {
            include_bytes!("../fixtures/selected_image.ps.dxil")
        } else if mixed {
            include_bytes!("../fixtures/single_slice.mixed.dxil")
        } else if indexed {
            include_bytes!("../fixtures/single_slice.checked.dxil")
        } else {
            include_bytes!("../fixtures/single_slice.ps.dxil")
        }),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![3],
        dsv_format: 0,
        sample_count: 1,
    };
    let samplers = if vertex {
        vec![StaticSampler {
            address_u: 3,
            address_v: 3,
            address_w: 3,
            ..Default::default()
        }]
    } else if mixed {
        vec![StaticSampler {
            filter: 0,
            ..Default::default()
        }]
    } else {
        vec![]
    };
    let p = Arc::new(GraphicsPipeline::new(signature(params, samplers), &d, "one layer").unwrap());
    assert_eq!(p.vs.producer == ShaderProducer::NativeDxil, native);
    let ps = p.ps.as_ref().unwrap();
    assert_eq!(ps.producer == ShaderProducer::NativeDxil, native);
    if native {
        let Some(NativeBindings::Dxil(access)) = &ps.native_bindings else {
            panic!()
        };
        assert_eq!(access.iter().any(|a| a.indexed_draw.is_some()), indexed);
    }
    p
}

pub(super) fn run(q: &Queue, native: bool) {
    compute::run(q, native);
    gather::run(q, native);
    let one = image(q, 1, 37, true);
    let two = image(q, 2, 37, true);
    let neighbor = image(q, 1, 1, false);
    let target = target(q);
    let out = buffer(&[GUARD; 128]);
    let stream = Box::new(buffer(&[19]));
    let heap = srv::new(10, true, "volatile layers").unwrap();
    let cpu = srv::new(1, false, "staged layer").unwrap();
    let set = |i: usize, r: &Resource, w: Option<&[u32]>| unsafe {
        srv::write_srv(cpu.cpu_base, Some(r), w.map(desc).as_ref()).unwrap();
        srv::copy(heap.cpu_base + i * 24, cpu.cpu_base, 1);
    };
    set(0, &one, Some(IMAGE));
    set(2, &one, Some(ARRAY));
    set(5, &neighbor, None);
    set(7, &stream, Some(&[39, 1, 0x1688, 0, 0, 0, 1, 0, 1]));
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let args = buffer(&[1, 3, 1, 0, 0]);
    let p = pipeline(Layout::Ordinary, native);
    let record = |p: &Arc<GraphicsPipeline>, words: [u32; 3], same: bool, indirect: bool| {
        write(&out, &[GUARD; 128]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        let rtv = TargetView::rtv(&target, Some(&[3, 5, 0, 0, 1, 0])).unwrap();
        l.set_render_targets(vec![rtv], None);
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        l.gfx_root
            .set_constants(0, 0, &[words[0], words[1], words[2], 0])
            .unwrap();
        l.gfx_root.set_table(1, heap.gpu_base).unwrap();
        if p.rs.desc().parameters.len() >= 3 {
            l.gfx_root
                .set_table(2, heap.gpu_base + if same { 2 * 24 } else { 0 })
                .unwrap();
        }
        if p.rs.desc().parameters.len() == 4 {
            l.gfx_root.set_table(3, heap.gpu_base + 6 * 24).unwrap();
        }
        if indirect {
            let layout =
                IndirectLayout::new(20, &[(arg::CONSTANT, [0, 0, 1]), (arg::DRAW, [0; 3])])
                    .unwrap();
            l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
        } else {
            l.draw(3, 1, 0, 0).unwrap();
        }
        l.barrier();
        l.copy_texture_region(
            CopyLoc::Footprint(
                &out,
                PlacedFootprint {
                    format: 3,
                    ..footprint(4, 2)
                },
            ),
            [0; 3],
            CopyLoc::Subresource(&target, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        l
    };
    let verify = |value, dims, plain, bias: u32| {
        let mut pixels = [value, dims, plain, [1, 0, 0, 1]];
        for px in &mut pixels {
            px[3] += bias;
        }
        let output = read::<128>(&out);
        for row in output.chunks_exact(64) {
            assert_eq!(row[..16], pixels.concat());
            assert!(row[16..].iter().all(|v| *v == GUARD));
        }
    };
    let check = |l: &CommandList, value, dims, plain, bias| {
        let slot = || unsafe { ((heap.cpu_base + 48) as *const Entry).read_unaligned() };
        let before = slot();
        submit(q, l);
        assert_eq!(slot(), before, "guest slot changed");
        verify(value, dims, plain, bias);
    };
    // Both producers see matching array dimensions. Check a missing
    // layer, a real second layer, and defaults under the same mapping
    // and mip rebasing used by the late 2D view below.
    check(&record(&p, [1, 0, 0], false, false), ZERO, DIMS, PLAIN, 0);
    set(2, &two, Some(TWO));
    check(
        &record(&p, [1, 0, 0], false, false),
        [57, 0, 0, 1],
        [4, 2, 2, 2],
        PLAIN,
        0,
    );
    let mapped = [1, 1, 0, 47];
    set(2, &one, Some(&[42, 5, 0x111d, 0, 1, 1, 0, 1]));
    for (layer, value) in [(0, mapped), (1, [1, 1, 0, 0])] {
        check(
            &record(&p, [layer, 0, 0], false, false),
            value,
            [2, 1, 1, 1],
            PLAIN,
            0,
        );
    }
    // Same descriptor, different rules. Sampling clamps the floating layer.
    // Loading an absent layer returns zero in all four *stored* channels.
    let mixed = pipeline(Layout::Mixed, native);
    let color = Box::new(colors_resource(q, [11., 22.]));
    for layer in [0i32, 1, -1, 65536] {
        let expected = if layer == 0 {
            [11., 1., 22., 1.]
        } else {
            [11., 1., 0., 0.]
        };
        for project in [false, true] {
            if project && !native {
                continue;
            }
            set(2, &color, Some(&[2, 5, 0x1688, 0, 1, 1, 0, 1]));
            let l = record(
                &mixed,
                [layer as u32, 0, (layer as f32).to_bits()],
                false,
                false,
            );
            if project {
                set(2, &color, Some(&[2, 4, 0x1688, 0, 1, 1]));
            }
            submit(q, &l);
            for row in read::<128>(&out).chunks_exact(64) {
                assert_eq!(row[..16], expected.map(f32::to_bits).repeat(4));
                assert!(row[16..].iter().all(|v| *v == GUARD));
            }
        }
    }
    let vs = pipeline(Layout::Vertex, native);
    vertex::run(q, native, &heap, &out, |words, indirect| {
        record(&vs, words, false, indirect)
    });
    // Both stages read one fixed 2D slot, with no other reason to
    // reserve a private table. The indirect command changes the VS mip.
    let images = pipeline(Layout::Images, native);
    let legal = image(q, 1, 57, false);
    let selected = [42, 5, 0x1688, 0, 0, 2, 1, 1];
    for indirect in [false, true] {
        let mip = u32::from(indirect);
        let value = [57 + 10 * mip, 0, 0, 1];
        let dims = [4, 2, 2, mip];
        let plain = [57, 0, 0, 1];
        set(2, &legal, Some(IMAGE));
        check(
            &record(&images, [0; 3], true, indirect),
            value,
            dims,
            plain,
            0,
        );
        if native {
            let l = record(&images, [0; 3], true, indirect);
            set(2, &two, Some(&selected));
            check(&l, value, dims, plain, 0);
        }
    }
    if !native {
        return;
    }

    roots::retry(q, &p);

    // The same allocation is safe only outside the attachment. The
    // whole selected interval counts, even if this draw reads mip zero.
    let l = record(&images, [0; 3], true, false);
    set(2, &target, Some(&[3, 5, 0x1688, 0, 0, 2, 0, 1]));
    rejected(q, &l, "overlap");
    for (mip, layer, dims, texel) in [
        (1, 0, [2, 1, 1, 0], [10, 11, 12, 13]),
        (0, 1, [4, 2, 1, 0], [20, 21, 22, 23]),
    ] {
        set(2, &target, Some(&[3, 5, 0x1688, 0, mip, 1, layer, 1]));
        check(&record(&images, [0; 3], true, false), texel, dims, texel, 0);
    }
    // Two root parameters can consume one slot differently. A single
    // root location cannot supply both views.
    let mapped_second = [1, 1, 0, 67];
    set(2, &two, Some(&[42, 5, 0x111d, 0, 1, u32::MAX, 1, 1]));
    check(
        &record(&p, [0; 3], true, false),
        mapped_second,
        [2, 1, 1, 1],
        mapped_second,
        0,
    );
    rejected(
        q,
        &record(&pipeline(Layout::SameSlot, true), [0; 3], false, false),
        "requires the original 2D array slot",
    );
    let alias = Box::new(
        Resource::new_placed_default(
            two.placed_in.as_ref().unwrap(),
            0,
            &two.desc,
            "other placement",
        )
        .unwrap(),
    );
    set(0, &alias, Some(&selected));
    rejected(
        q,
        &record(&p, [0; 3], false, false),
        "overlapping placed allocations",
    );
    set(0, &one, Some(IMAGE));
    drop(alias);

    // The first matching *2D* descriptor arrives after Close. Another
    // root must continue to see that very same heap slot as a 2D image.
    set(2, &two, Some(TWO));
    let l = record(&p, [0, 1, 1], true, false);
    set(2, &one, None);
    check(&l, [48, 0, 0, 1], DIMS, PLAIN, 0);
    for words in [
        [1, 0, 0],
        [u32::MAX, 0, 0],
        [65536, 0, 0],
        [0, 2, 0],
        [0, 0, 4],
    ] {
        check(&record(&p, words, true, false), ZERO, DIMS, PLAIN, 0);
    }
    let l = record(&p, [0, 0, 0], true, false);
    set(2, &one, Some(MAPPED));
    check(&l, mapped, [2, 1, 1, 1], mapped, 0);
    check(
        &record(&p, [0, 0, 0], true, true),
        [1, 1, 0, 0],
        [2, 1, 1, 1],
        mapped,
        0,
    );

    let l = record(&p, [1, 0, 0], false, false);
    set(2, &two, Some(IMAGE));
    rejected(q, &l, "incompatible live view");
    set(2, &target, None);
    rejected(q, &l, "overlap");
    set(2, &one, Some(IMAGE));
    descriptor::bump_desc_heap_range(heap.cpu_base + 48, 24);
    rejected(q, &l, "incompatible live view");
    let float = Box::new(texture(41, 1, 1, 0));
    set(2, &float, None);
    rejected(q, &l, "incompatible numeric format");
    // These bytes can match IMAGE after physical mip clamping. The
    // managed copy must select the rejected publication.
    set(2, &one, Some(&[42, 4, 0x1688, 0, 0, 3]));
    rejected(q, &l, "mip range was clamped");
    let placement = one.placed_in.as_ref().unwrap();
    let overlap =
        Box::new(Resource::new_placed_default(placement, 0, &one.desc, "late alias").unwrap());
    set(2, &overlap, Some(IMAGE));
    rejected(q, &l, "overlapping placed allocations");
    drop(overlap);
    set(2, &one, Some(IMAGE));
    assert!(q
        .try_submit(&[&l.cb, &l.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<128>(&out), [GUARD; 128]);
    // Restore the ordinary template after a later rejection of the batch.
    set(2, &two, Some(TWO));
    check(&l, [57, 0, 0, 1], [4, 2, 2, 2], PLAIN, 0);
    set(2, &one, Some(IMAGE));
    rejected(
        q,
        &record(&pipeline(Layout::SameSlot, true), [0; 3], false, false),
        "requires the original 2D slot",
    );
    let missing = image(q, 1, 2, false);
    for layout in [Layout::Indexed, Layout::SameTable] {
        // Exercise both images, including when the projected table
        // occupies the tag word itself. An indirect patch changes layer.
        let indexed = pipeline(layout, true);
        check(
            &record(&indexed, [0; 3], true, false),
            PLAIN,
            DIMS,
            PLAIN,
            19,
        );
        check(&record(&indexed, [0; 3], true, true), ZERO, DIMS, PLAIN, 19);
        set(2, &two, Some(&selected));
        check(
            &record(&indexed, [0; 3], true, true),
            ZERO,
            DIMS,
            [57, 0, 0, 1],
            19,
        );
        set(2, &one, Some(IMAGE));
        let l = record(&indexed, [0; 3], true, false);
        // Change the neighbor inside the private table. Its new value
        // selects an unwritten slot. The GPU report must reach the queue.
        set(5, &missing, None);
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert!(q
            .take_submission_error()
            .unwrap()
            .contains("no tracked compatible write"));
        set(5, &neighbor, None);

        // On retry even the tagged image and directory report must work
        // when the new write no longer needs a projected table.
        let retry = record(&indexed, [1, 0, 0], false, false);
        assert!(q
            .try_submit(&[&retry.cb, &retry.cb])
            .unwrap_err()
            .contains("repeated"));
        set(2, &two, Some(TWO));
        check(&retry, [57, 0, 0, 1], [4, 2, 2, 2], PLAIN, 19);
        set(2, &one, Some(IMAGE));
    }

    let stale = record(&p, [0; 3], true, false);
    let last = record(&p, [0; 3], true, false);
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&last.cb]);
    q.flush_timeline();
    one.retire_native_access();
    let retired = q.try_submit(&[&stale.cb]);
    drop((last, stale, one, two, neighbor, stream, heap, cpu));
    gate.signal_cpu(1);
    accepted.unwrap();
    let error = retired.unwrap_err();
    assert!(
        error.contains("no matching live view")
            || error.contains("no longer live")
            || error.contains("released"),
        "{error}"
    );
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    verify(PLAIN, DIMS, PLAIN, 0);
}

#[test]
#[ignore = "focused native or matching reference draws and dispatches on Metal 4"]
fn physical() {
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    let q = Queue::new(ListType::Direct, "one-layer draw").unwrap();
    run(&q, native);
    if native {
        converters::assert_no_converters();
        let pipeline = ShaderPipeline::global().unwrap();
        let stats = pipeline.stats();
        eprintln!(
            "namespace {} conversions {} disk hits {}",
            pipeline.converter_fingerprint(),
            stats.compiles,
            stats.disk_hits
        );
        if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
            assert_eq!(stats.compiles, 0);
            assert!(stats.disk_hits > 0);
        }
    }
}
