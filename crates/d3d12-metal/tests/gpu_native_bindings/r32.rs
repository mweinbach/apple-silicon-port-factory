//! Observe both interpretations in one draw. The integer load is first in
//! register order. The float sample straddles two texels and reads defaults.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        descriptor::resource_heap as srv,
        heap::Heap,
        pipeline::{GraphicsDesc, GraphicsPipeline},
        resource::allocation_info,
    },
    state::{BlendDesc, RasterState},
    types::{HeapDesc, Rect},
};
use dxil_metal::native::NativeBindings;
use objc2_metal::{MTLCullMode, MTLDevice};

const INPUT: [f32; 4] = [1., -2., 4., 0.5];
const FILTERED: [f32; 4] = [-0.5, 1., 2.25, 0.5];
const IMAGE: &[u32] = &[42, 4, 0x1688, 0, 0, 1];
const RT: u32 = resource_flags::ALLOW_RENDER_TARGET;
const RW: u32 = RT | resource_flags::ALLOW_UNORDERED_ACCESS;

fn fp(format: u32) -> PlacedFootprint {
    PlacedFootprint {
        format,
        ..footprint(4, 2)
    }
}

fn submit(q: &Queue, l: &CommandList) {
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn image(q: &Queue, format: u32, flags: u32, row: [u32; 4]) -> Box<Resource> {
    let r = Box::new(texture(format, 1, 1, flags));
    upload(q, &r, row);
    r
}

fn upload(q: &Queue, r: &Resource, row: [u32; 4]) {
    let mut data = [GUARD; 128];
    for dst in data.chunks_exact_mut(64) {
        dst[..4].copy_from_slice(&row);
    }
    let upload = buffer(&data);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    l.copy_texture_region(
        CopyLoc::Subresource(r, 0),
        [0; 3],
        CopyLoc::Footprint(&upload, fp(r.desc.Format)),
        None,
    )
    .unwrap();
    l.close().unwrap();
    submit(q, &l);
}

#[derive(Clone, Copy)]
enum Layout {
    Pair,
    SameSlot,
    SeparateRoots,
    Indexed,
}

fn pipeline(layout: Layout, output: u32, native: bool) -> Arc<GraphicsPipeline> {
    let indexed = matches!(layout, Layout::Indexed);
    let mut rows = vec![range(Class::Srv, 3, 0, 1, 1)];
    let params = match layout {
        Layout::SeparateRoots => vec![
            Param::DescriptorTable(rows),
            Param::DescriptorTable(vec![range(Class::Srv, 6, 0, 1, 0)]),
        ],
        _ => {
            let slot = if matches!(layout, Layout::SameSlot) {
                1
            } else {
                4
            };
            rows.push(range(Class::Srv, 6, 0, 1, slot));
            if indexed {
                rows.push(range(Class::Srv, 8, 0, 1, 5));
                rows.push(range(Class::Srv, 9, 0, 4, 6));
            }
            vec![Param::DescriptorTable(rows)]
        }
    };
    let rs = signature(
        params,
        vec![StaticSampler {
            address_u: 3,
            address_v: 3,
            address_w: 3,
            ..Default::default()
        }],
    );
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: include_bytes!("../fixtures/single_slice.vs.dxil"),
        ps: Some(if indexed {
            include_bytes!("../fixtures/paired_r32.indexed.dxil")
        } else {
            include_bytes!("../fixtures/paired_r32.pair.dxil")
        }),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: Default::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![output, 3],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs, &d, "paired R32 reads").unwrap());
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

fn supported() -> bool {
    d3d12_metal::metal::device()
        .unwrap()
        .dev
        .supports32BitFloatFiltering()
}

pub(super) fn run(q: &Queue, native: bool) {
    if !supported() {
        eprintln!("skipping paired R32 reads (requires float32 filtering)");
        return;
    }
    let words = image(q, 42, RW, INPUT.map(f32::to_bits));
    let matching = image(q, 41, 0, INPUT.map(f32::to_bits));
    let red = Box::new(texture(42, 1, 1, RT));
    let observed = Box::new(texture(3, 1, 1, RT));
    let out = buffer(&[GUARD; 128]);
    let aux = buffer(&[GUARD; 128]);
    let heap = srv::new(10, true, "paired R32 views").unwrap();
    let cpu = srv::new(1, false, "staged R32").unwrap();
    let set = |i: usize, r: &Resource, w: Option<&[u32]>| unsafe {
        srv::write_srv(cpu.cpu_base, Some(r), w.map(desc).as_ref()).unwrap();
        srv::copy(heap.cpu_base + i * 24, cpu.cpu_base, 1);
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |p: &Arc<GraphicsPipeline>, target: &Resource| {
        write(&out, &[GUARD; 128]);
        write(&aux, &[GUARD; 128]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        // Mark both targets before every draw. Repeated cases can have
        // identical answers and must overwrite all the marks themselves.
        let copies = [(&out, target), (&aux, observed.as_ref())];
        for (src, dst) in copies {
            l.copy_texture_region(
                CopyLoc::Subresource(dst, 0),
                [0; 3],
                CopyLoc::Footprint(src, fp(dst.desc.Format)),
                None,
            )
            .unwrap();
        }
        l.barrier();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        l.set_render_targets(
            vec![
                TargetView::rtv(target, None).unwrap(),
                TargetView::rtv(&observed, None).unwrap(),
            ],
            None,
        );
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        l.gfx_root.set_table(0, heap.gpu_base).unwrap();
        if p.rs.desc().parameters.len() == 2 {
            l.gfx_root.set_table(1, heap.gpu_base + 24).unwrap();
        }
        l.draw(3, 1, 0, 0).unwrap();
        l.barrier();
        for (dst, src) in copies {
            l.copy_texture_region(
                CopyLoc::Footprint(dst, fp(src.desc.Format)),
                [0; 3],
                CopyLoc::Subresource(src, 0),
                None,
            )
            .unwrap();
        }
        l.close().unwrap();
        l
    };
    let verify = |expected: [f32; 4], stream: u32| {
        for row in read::<128>(&out).chunks_exact(64) {
            assert_eq!(row[..4], expected.map(f32::to_bits));
            assert!(row[4..].iter().all(|v| *v == GUARD));
        }
        for row in read::<128>(&aux).chunks_exact(64) {
            for (pixel, raw) in row[..16].chunks_exact(4).zip(INPUT) {
                assert_eq!(pixel, [raw.to_bits(), stream, 0, 1f32.to_bits()]);
            }
            assert!(row[16..].iter().all(|v| *v == GUARD));
        }
    };
    let check = |l: &CommandList, expected, stream| {
        let slots = || {
            [1, 4].map(|i| unsafe { ((heap.cpu_base + i * 24) as *const Entry).read_unaligned() })
        };
        let before = slots();
        submit(q, l);
        assert_eq!(slots(), before, "guest descriptors changed");
        verify(expected, stream);
    };

    set(1, &words, Some(IMAGE));
    set(4, &matching, None);
    let p = pipeline(Layout::Pair, 42, native);
    check(&record(&p, &red), FILTERED, 0);
    // A normally linked float output has no reason to admit a mismatch.
    let float = Box::new(texture(41, 1, 1, RT));
    let plain = pipeline(Layout::Pair, 41, native);
    check(&record(&plain, &float), FILTERED, 0);
    if !native {
        return;
    }
    let late = record(&p, &red);
    set(4, &words, Some(IMAGE));
    check(&late, FILTERED, 0);
    rejected(q, &record(&plain, &float), "incompatible numeric format");
    rejected(q, &record(&p, &words), "overlap");

    // An original and a projected slot may alias across two independent
    // root parameters. They cannot share a slot of a single private table.
    rejected(
        q,
        &record(&pipeline(Layout::SameSlot, 42, true), &red),
        "requires the original R32_UINT slot",
    );
    check(
        &record(&pipeline(Layout::SeparateRoots, 42, true), &red),
        FILTERED,
        0,
    );

    let retry = record(&p, &red);
    let d = ResourceDesc {
        Flags: RT,
        ..words.desc
    };
    let placement = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "placed R32",
        )
        .unwrap(),
    );
    let other = Box::new(Resource::new_placed_default(&placement, 0, &d, "other R32").unwrap());
    upload(q, &other, INPUT.map(f32::to_bits));
    set(1, &other, Some(IMAGE));
    rejected(q, &retry, "same tracked view");
    set(1, &words, Some(IMAGE));
    descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
    rejected(q, &retry, "same tracked view");
    set(1, &words, Some(IMAGE));
    descriptor::bump_desc_heap_range(heap.cpu_base + 4 * 24, 24);
    rejected(q, &retry, "incompatible numeric format");
    set(4, &words, Some(&[42, 4, 0x111d, 0, 0, 1]));
    rejected(q, &retry, "incompatible numeric format");
    set(
        4,
        &words,
        Some(&[42, 4, 0x1688, 0, 0, 1, 0, 0.5f32.to_bits()]),
    );
    rejected(
        q,
        &retry,
        "ResourceMinLODClamp leaves no supported mip interval",
    );
    set(4, &words, Some(&[42, 4, 0x1688, 0, 0, 2]));
    rejected(q, &retry, "mip range was clamped");
    for r in [
        texture(43, 1, 1, RT),
        texture(42, 1, 1, 0),
        texture(42, 1, 2, RT),
    ] {
        let r = Box::new(r);
        set(4, &r, None);
        rejected(q, &retry, "incompatible numeric format");
    }

    // A batch rejection comes after publication. Retry with a distinct
    // ordinary float image to make a stale projected pointer observable.
    set(4, &words, Some(IMAGE));
    assert!(q
        .try_submit(&[&retry.cb, &retry.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<128>(&out), [GUARD; 128]);
    assert_eq!(read::<128>(&aux), [GUARD; 128]);
    let alternate = image(q, 41, 0, [8f32.to_bits(); 4]);
    set(4, &alternate, None);
    check(&retry, [8.; 4], 0);

    // One parameter holds both private projections and a tagged sparse
    // directory. The array load selects the sole populated raw descriptor.
    let index = image(q, 42, 0, [1; 4]);
    let missing = image(q, 42, 0, [2; 4]);
    let stream = Box::new(buffer(&[19]));
    set(4, &words, Some(IMAGE));
    set(5, &index, Some(IMAGE));
    set(7, &stream, Some(&[39, 1, 0x1688, 0, 0, 0, 1, 0, 1]));
    let indexed = pipeline(Layout::Indexed, 42, true);
    check(&record(&indexed, &red), FILTERED, 19);
    let hole = record(&indexed, &red);
    set(5, &missing, Some(IMAGE));
    q.try_submit(&[&hole.cb]).unwrap();
    q.wait_idle();
    assert!(q
        .take_submission_error()
        .unwrap()
        .contains("no tracked compatible write"));

    // Retire a placed owner after admission but before execution. Its
    // original and float views must both survive the wait. A later
    // submission using that retired generation must fail.
    set(1, &other, Some(IMAGE));
    set(4, &other, Some(IMAGE));
    let last = record(&p, &red);
    let stale = record(&p, &red);
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&last.cb]);
    q.flush_timeline();
    other.retire_native_access();
    let retired = q.try_submit(&[&stale.cb]);
    drop((last, stale, other, placement, heap, cpu));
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
    verify(FILTERED, 0);
}

#[test]
#[ignore = "focused native or matching reference draws on Metal 4"]
fn physical() {
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    let q = Queue::new(ListType::Direct, "paired R32 draw").unwrap();
    assert!(supported(), "requires float32 filtering");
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
