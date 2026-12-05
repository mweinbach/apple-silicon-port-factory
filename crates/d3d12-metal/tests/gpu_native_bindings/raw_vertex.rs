//! Compare a genuine raw SRV with a tracked RG16Sint SRV over the same
//! window. The latter is a deliberate choice for a D3D binding mismatch.
//! A pixel reader still needs the original typed image and sign extension.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::{Barrier, TargetView},
        descriptor::resource_heap as tracked,
        heap::Heap,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, RasterState},
    types::{HeapDesc, Rect},
};
use objc2_metal::MTLCullMode;

const STEP: usize = size_of::<Entry>();
const FIRST: u32 = 64;
const DATA: [u32; 6] = [
    0x8123_fedc,
    0x8000_7fff,
    0x3ff0_0100,
    0xfe01_2345,
    0xabcd_0123,
    0x4567_89ab,
];

fn srv(format: u32) -> [u8; 40] {
    desc(&[
        format,
        1,
        0x1688,
        0,
        FIRST,
        0,
        DATA.len() as u32,
        0,
        u32::from(format == 39),
    ])
}

fn pipeline() -> Arc<GraphicsPipeline> {
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
            Param::DescriptorTable(vec![
                range(Class::Srv, 3, 1, 2, 0),
                range(Class::Uav, 0, 0, 1, 2),
            ]),
        ],
        vec![],
    );
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: include_bytes!("../fixtures/raw_vertex.vs.dxil"),
        ps: Some(include_bytes!("../fixtures/raw_vertex.ps.dxil")),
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
        rtv_formats: vec![3],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs, &d, "packed vertex words").unwrap());
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    p
}

fn slots(h: &DescriptorHeap) -> [Entry; 3] {
    unsafe { (h.cpu_base as *const [Entry; 3]).read_unaligned() }
}

fn pixels(out: &Resource, bits: [u32; 4], part: u32) {
    for row in read::<128>(out).chunks_exact(64) {
        for pixel in row[..8].chunks_exact(4) {
            assert_eq!(pixel, bits);
        }
        for pixel in row[8..16].chunks_exact(4) {
            assert_eq!(pixel, [0xffff_fedc, 0xffff_8123, part, 77]);
        }
        assert_eq!(row[16..], [GUARD; 48]);
    }
}

pub(super) fn run(q: &Queue) {
    let p = pipeline();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let heap = tracked::new(3, true, "volatile packed words").unwrap();
    let cpu = tracked::new(1, false, "copy source").unwrap();
    let dst = heap.cpu_base;
    let mut words = [GUARD; 80];
    words[FIRST as usize..][..DATA.len()].copy_from_slice(&DATA);
    let input = buffer(&words);
    let marker = buffer(&[GUARD; 4]);
    let rt = texture(3, 1, 1, resource_flags::ALLOW_RENDER_TARGET);
    let out = buffer(&[GUARD; 128]);
    let record = |address, half, mask| {
        write(&marker, &[GUARD; 4]);
        write(&out, &[GUARD; 128]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        l.set_render_targets(vec![TargetView::rtv(&rt, None).unwrap()], None);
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
            .set_constants(0, 0, &[address, half, mask, 0])
            .unwrap();
        l.gfx_root.set_table(1, heap.gpu_base).unwrap();
        l.draw(3, 1, 0, 0).unwrap();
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
            CopyLoc::Subresource(&rt, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        l
    };
    let set = |r: &Resource, d: [u8; 40]| unsafe {
        tracked::write_srv(cpu.cpu_base, Some(r), Some(&d)).unwrap();
        tracked::copy(dst, cpu.cpu_base, 1);
    };
    let output = |r: &Resource, first: u32| unsafe {
        tracked::write_uav(
            dst + 2 * STEP,
            Some(r),
            None,
            Some(&desc(&[39, 1, first, 0, 1, 0, 0, 0, 1])),
        )
        .unwrap();
    };
    unsafe { tracked::write_srv(dst + STEP, Some(&input), Some(&srv(38))).unwrap() };
    output(&marker, 0);
    for format in [39, 38] {
        for (address, half, mask, bits, part) in [
            (0, 0, 3, [DATA[0], DATA[1], DATA[2], DATA[3]], 0xfedc),
            (16, 11, 3, [DATA[4], DATA[5], 0, 0], 0x4567),
            (24, 12, 3, [0; 4], 0),
            (u32::MAX - 3, 1, 1, [0; 4], 0x12345678),
            (0, 1, 2, [11, 22, 33, 44], 0x8123),
            (0, 0, 0, [11, 22, 33, 44], 0x12345678),
        ] {
            let l = record(address, half, mask);
            set(&input, srv(format));
            let before = slots(&heap);
            assert_eq!(before[0] == before[1], format == 38);
            q.try_submit(&[&l.cb]).unwrap();
            q.wait_idle();
            assert_eq!(q.take_submission_error(), None);
            assert_eq!(slots(&heap), before);
            assert_eq!(read::<4>(&marker), [part, GUARD, GUARD, GUARD]);
            pixels(&out, bits, part);
            assert_eq!(read::<80>(&input), words);
        }
    }

    let l = record(0, 0, 3);
    set(&input, srv(37));
    rejected(q, &l, "incompatible live view");
    set(&input, desc(&[38, 1, 0x1601, 0, FIRST, 0, 6]));
    rejected(q, &l, "incompatible live view");
    set(&input, desc(&[38, 1, 0x1688, 0, FIRST, 0, 17]));
    rejected(q, &l, "truncated");
    set(&input, desc(&[38, 1, 0x1688, 0, FIRST, 0, 0]));
    rejected(q, &l, "non-null resource encoded an empty view");
    // Adding RAW to a typed description is still an invalid creation.
    let invalid = desc(&[38, 1, 0x1688, 0, FIRST, 0, 6, 0, 1]);
    assert!(unsafe { tracked::write_srv(dst, Some(&input), Some(&invalid)) }.is_err());
    rejected(q, &l, "descriptor creation failed");
    unsafe {
        tracked::write_uav(dst, Some(&input), None, Some(&desc(&[38, 1, FIRST, 0, 6]))).unwrap()
    };
    rejected(q, &l, "descriptor class");
    let denied = buffer_with_flags(&words, resource_flags::DENY_SHADER_RESOURCE);
    set(&denied, srv(38));
    rejected(q, &l, "DENY_SHADER_RESOURCE");
    set(&input, srv(38));
    // Corrupt each field separately, leaving the recorded write in place.
    for byte in [0, 8, 16, 23] {
        unsafe { *(dst as *mut u8).add(byte) ^= 4 };
        rejected(q, &l, "live descriptor bytes disagree");
        unsafe { *(dst as *mut u8).add(byte) ^= 4 };
    }
    descriptor::bump_desc_heap_range(dst, STEP);
    rejected(q, &l, "descriptor encoding for Raw");
    // Isolate the vertex alias by moving the pixel reader to a disjoint buffer.
    let peer = buffer(&words);
    unsafe { tracked::write_srv(dst + STEP, Some(&peer), Some(&srv(38))).unwrap() };
    set(&input, srv(38));
    // Even the unread tail of the vertex view participates in alias checks.
    output(&input, FIRST + 4);
    rejected(q, &l, "incompatible overlapping buffer");
    output(&marker, 0);
    let stale = buffer(&words);
    set(&stale, srv(38));
    stale.retire_native_access();
    rejected(q, &l, "released before submission");
    assert_eq!(read::<80>(&input), words);
    assert_eq!(read::<128>(&out), [GUARD; 128]);
    assert_eq!(read::<4>(&marker), [GUARD; 4]);

    // A disjoint writable span in the same Metal buffer remains usable.
    set(&input, srv(38));
    output(&input, 0);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    words[0] = 0xfedc;
    assert_eq!(read::<80>(&input), words);
    pixels(&out, DATA[..4].try_into().unwrap(), 0xfedc);
    output(&marker, 0);

    // The two placed owners cover the same heap range. Neither matching
    // reads in one draw nor a prior copy permits switching owners implicitly.
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 131072,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "placed vertex input",
        )
        .unwrap(),
    );
    let make = || {
        Resource::new_placed_default(&parent, 65536, &input.desc, "overlapping placement").unwrap()
    };
    let placed = make();
    let other = make();
    let draw = record(0, 1, 3);
    set(&placed, srv(38));
    unsafe { tracked::write_srv(dst + STEP, Some(&other), Some(&srv(38))).unwrap() };
    rejected(q, &draw, "overlapping placed allocations in one operation");
    unsafe { tracked::write_srv(dst + STEP, Some(&peer), Some(&srv(38))).unwrap() };
    let upload = buffer(&[GUARD; 80]);
    let copy = || {
        let mut seed = CommandList::new(ListType::Direct).unwrap();
        seed.begin(&alloc).unwrap();
        seed.copy_buffer(&placed, 0, &upload, 0, placed.desc.Width)
            .unwrap();
        // COPY_DEST to NON_PIXEL_SHADER_RESOURCE. A full aliasing barrier
        // here would already permit switching to the other placement.
        seed.barrier_list(&[Barrier::Transition(
            &placed as *const Resource as usize,
            0x400,
            0x40,
        )]);
        seed.close().unwrap();
        seed
    };
    let seed = copy();
    set(&other, srv(38));
    let e = q.try_submit(&[&seed.cb, &draw.cb]).unwrap_err();
    assert!(e.contains("without a matching aliasing barrier"), "{e}");
    assert_eq!(read::<128>(&out), [GUARD; 128]);

    // The same copy and draw work with a matching handoff. Both placed
    // buffers have the same description and inherit the same storage.
    let mut handoff = CommandList::new(ListType::Direct).unwrap();
    handoff.begin(&alloc).unwrap();
    handoff.aliasing_barrier(Some(&placed), Some(&other));
    handoff.close().unwrap();
    write(&upload, &words);
    q.try_submit(&[&seed.cb, &handoff.cb, &draw.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    pixels(&out, DATA[..4].try_into().unwrap(), 0x8123);
    drop((seed, handoff, draw));

    // Change the final descriptor and upload after queue preparation.
    // Release the staging slot before submission, then retire the live
    // resources and bound heap while a GPU wait holds up the draw.
    let mut seed = copy();
    let mut draw = record(0, 1, 3);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut seed, 0);
    q.prepare_list(&mut batch, &mut draw, 1);
    words[FIRST as usize] = 0x2468_ace0;
    write(&upload, &words);
    set(&placed, srv(38));
    let before = slots(&heap);
    drop(cpu);
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let result = q.try_submit_prepared(batch);
    q.flush_timeline();
    let unchanged = slots(&heap) == before;
    placed.retire_native_access();
    heap.retire_native_access();
    drop((seed, draw, heap, placed, other, parent, peer));
    gate.signal_cpu(1);
    result.unwrap();
    assert!(unchanged);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(read::<4>(&marker), [0x2468, GUARD, GUARD, GUARD]);
    pixels(&out, [0x2468_ace0, DATA[1], DATA[2], DATA[3]], 0x2468);
}

#[test]
#[ignore = "focused native or cache-only draw on physical Metal 4"]
fn physical() {
    let q = Queue::new(ListType::Direct, "raw vertex reads").unwrap();
    run(&q);
    converters::assert_no_converters();
    let stats = ShaderPipeline::global().unwrap().stats();
    eprintln!(
        "{} conversions, {} shader disk hits",
        stats.compiles, stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        assert_eq!(stats.compiles, 0);
        assert_eq!(stats.disk_hits, 2);
    }
}
