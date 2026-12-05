//! Keep integer layer bounds, floating layer selection and dimensions
//! independent. Another parameter can read the same descriptor as 2D.
use super::*;

const IMAGE: &[u32] = &[28, 4, 0x1688, 0, 0, 2];
const ARRAY: &[u32] = &[28, 5, 0x1688, 0, 0, 2, 0, 1];
const SHIFTED: &[u32] = &[28, 4, 0x160a, 0, 1, 1]; // BGR, second mip
const EMPTY: [u32; 50] = [GUARD; 50];

fn colors(q: &Queue, layers: u16) -> Resource {
    let r = texture(28, layers, 2, 0);
    let mut data = Vec::new();
    for rgba in [0xff0000ff, 0xff00ffff, 0xff00ff00, 0xffff0000] {
        data.extend([rgba; 128]);
    }
    let upload = buffer(&data);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    for i in 0..2 * u32::from(layers) {
        let fp = PlacedFootprint {
            format: 28,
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

fn verify(out: &Resource, layers: u32, shifted: bool) {
    let red = [1., 0., 0., 1.].map(f32::to_bits);
    let green = [0., 1., 0., 1.].map(f32::to_bits);
    let cyan = [0., 1., 1., 1.].map(f32::to_bits);
    let (dims, first) = if shifted {
        ([2, 1, 1, 1], cyan)
    } else {
        ([4, 2, layers, 2], red)
    };
    let mut want = EMPTY;
    for (i, lane) in want[1..49].chunks_exact_mut(16).enumerate() {
        let sample = if i == 2 && layers == 2 { green } else { first };
        let load = if i == 0 || i > layers as usize {
            [0; 4]
        } else {
            sample
        };
        lane.copy_from_slice([dims, sample, load, first].as_flattened());
    }
    assert_eq!(read::<50>(out), want);
}

pub(super) fn run(q: &Queue, native: bool) {
    exercise(q, native, None);
}

enum Observe {
    ArrayReader,
    ImageReader,
}

fn exercise(q: &Queue, native: bool, observe_only: Option<(Observe, bool)>) {
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![
                range(Class::Srv, 0, 0, 1, 1),
                range(Class::Uav, 0, 0, 1, 4),
            ]),
            Param::DescriptorTable(vec![range(Class::Srv, 1, 0, 1, 0)]),
        ],
        vec![StaticSampler {
            filter: 0,
            ..Default::default()
        }],
    );
    let shader = include_bytes!("../../fixtures/single_slice.cs.dxil");
    let p = Arc::new(ComputePipeline::new(rs, shader, "one-layer dispatch").unwrap());
    assert_eq!(p.shader.producer == ShaderProducer::NativeDxil, native);
    let one = colors(q, 1);
    let two = colors(q, 2);
    let wrong = texture(42, 1, 2, 0);
    let args = buffer(&[1; 3]);
    let out = buffer(&EMPTY);
    let heap = srv::new(if native { 10 } else { 5 }, true, "layers and output").unwrap();
    let cpu = srv::new(1, false, "late copy").unwrap();
    let set = |i: usize, r: &Resource, words: &[u32]| unsafe {
        srv::write_srv(cpu.cpu_base, Some(r), Some(&desc(words))).unwrap();
        srv::copy(heap.cpu_base + i * 24, cpu.cpu_base, 1);
    };
    let output = |i: usize, r: &Resource| unsafe {
        srv::write_uav(
            heap.cpu_base + i * 24,
            Some(r),
            None,
            Some(&desc(&[39, 1, 1, 0, 48, 0, 0, 0, 1])),
        )
        .unwrap();
    };
    set(0, &one, IMAGE);
    output(4, &out);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |indirect: bool, shared: bool| {
        write(&out, &EMPTY);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.compute_root.set_root_signature(p.rs.clone()).unwrap();
        l.compute_root.set_table(0, heap.gpu_base).unwrap();
        l.compute_root
            .set_table(1, heap.gpu_base + if shared { 24 } else { 0 })
            .unwrap();
        if indirect {
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
        } else {
            l.dispatch(1, 1, 1).unwrap();
        }
        l.close().unwrap();
        l
    };
    if let Some((reader, tracked)) = observe_only {
        match reader {
            Observe::ArrayReader => set(1, &one, IMAGE),
            Observe::ImageReader => set(1, &two, &[28, 5, 0x1688, 0, 0, 2, 1, 1]),
        }
        if !tracked {
            descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
        }
        let mut l = record(false, matches!(reader, Observe::ImageReader));
        l.begin(&alloc).unwrap();
        l.close().unwrap();
        assert_eq!(read::<50>(&out), EMPTY);
        return;
    }
    let check = |l: &CommandList, layers, shifted| {
        let slots = || {
            [0, 1, 4]
                .map(|i| unsafe { ((heap.cpu_base + i * 24) as *const Entry).read_unaligned() })
        };
        let before = slots();
        submit(q, l);
        assert_eq!(slots(), before);
        verify(&out, layers, shifted);
    };
    for indirect in [false, true] {
        set(1, &one, ARRAY);
        check(&record(indirect, false), 1, false);
        let both = &[28, 5, 0x1688, 0, 0, 2, 0, 2];
        set(1, &two, both);
        check(&record(indirect, false), 2, false);
        set(0, &one, SHIFTED);
        set(1, &one, &[28, 5, 0x160a, 0, 1, 1, 0, 1]);
        check(&record(indirect, false), 1, true);
        set(0, &one, IMAGE);
        if !native {
            continue;
        }
        // The 2D reader sees exactly slice 1, mip 1 (blue), remapped
        // to red. Reading slice 0, mip 0 or dropping the mapping differs.
        set(1, &one, ARRAY);
        let l = record(indirect, false);
        for (first, count) in [(1, 0), (2, 1), (u32::MAX, 1)] {
            let bad = desc(&[28, 5, 0x1688, 0, 0, 2, first, count]);
            assert!(views::srv_entry(Some(&two), Some(&bad))
                .unwrap_err()
                .contains("slice range"));
        }
        set(0, &two, both);
        rejected(q, &l, "incompatible live view");
        set(0, &two, &[28, 5, 0x160a, 0, 1, u32::MAX, 1, 1]);
        descriptor::bump_desc_heap_range(heap.cpu_base, 24);
        rejected(q, &l, "incompatible live view");
        assert_eq!(read::<50>(&out), EMPTY);
        set(0, &two, &[28, 5, 0x160a, 0, 1, u32::MAX, 1, 1]);
        check(&l, 1, false);
        set(0, &one, IMAGE);
        let l = record(indirect, true);
        set(1, &one, IMAGE);
        check(&l, 1, false);
        let l = record(indirect, true);
        set(1, &wrong, &[42, 4, 0x1688, 0, 0, 2]);
        // The unsigned format cannot supply this floating sample.
        rejected(q, &l, "incompatible live view");
        set(1, &one, SHIFTED);
        descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
        rejected(q, &l, "incompatible live view");
        assert_eq!(read::<50>(&out), EMPTY);
        set(1, &one, SHIFTED);
        check(&l, 1, true);

        // The first preparation publishes a private table. Its retry
        // must observe a real second layer and restore the original root.
        let l = record(indirect, false);
        assert!(q
            .try_submit(&[&l.cb, &l.cb])
            .unwrap_err()
            .contains("repeated"));
        assert_eq!(read::<50>(&out), EMPTY);
        set(1, &two, both);
        check(&l, 2, false);
    }
    if !native {
        return;
    }

    // Two private dispatch roots in one recording. After publishing both,
    // restore the direct pointer and reproject the indirect template. Each
    // dispatch must keep its own output and table base through completion.
    let second = buffer(&EMPTY);
    write(&out, &EMPTY);
    output(9, &second);
    set(1, &one, IMAGE);
    set(6, &one, IMAGE);
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    l.set_compute_pipeline(p.clone());
    l.set_descriptor_heaps(heap.gpu_base, 0);
    l.compute_root.set_root_signature(p.rs.clone()).unwrap();
    l.compute_root.set_table(0, heap.gpu_base).unwrap();
    l.compute_root.set_table(1, heap.gpu_base).unwrap();
    l.dispatch(1, 1, 1).unwrap();
    l.compute_root.set_table(0, heap.gpu_base + 5 * 24).unwrap();
    l.compute_root.set_table(1, heap.gpu_base + 6 * 24).unwrap();
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
    l.execute_indirect(&layout, 1, args.gpu_va, None, None)
        .unwrap();
    l.close().unwrap();
    assert!(q
        .try_submit(&[&l.cb, &l.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<50>(&out), EMPTY);
    assert_eq!(read::<50>(&second), EMPTY);
    set(1, &one, ARRAY);
    set(6, &one, SHIFTED);
    submit(q, &l);
    verify(&out, 1, false);
    verify(&second, 1, true);
}

#[path = "compute/replay.rs"]
mod replay;
