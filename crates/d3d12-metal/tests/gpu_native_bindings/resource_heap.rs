//! Admission uses the actual volatile write. A byte lookup alone cannot
//! distinguish any of the raw and structured views in these tests.
use super::*;
use d3d12_metal::{metal::heap::Heap, types::HeapDesc};
use descriptor::{resource_heap as tracked, UavClearLookup};

const STEP: usize = size_of::<Entry>();
const SHADER: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/guard.dxil");

fn bytes(cpu: usize) -> Entry {
    unsafe { (cpu as *const Entry).read_unaligned() }
}

fn stale_copy(q: &Queue, list: &CommandList, dst: usize, d: &[u8; 40]) {
    // Reusing the same placement gives two generations with identical VAs.
    // Neither a copy made before retirement nor one made afterwards may
    // borrow the new generation's facts.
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
            "reuse placement",
        )
        .unwrap(),
    );
    let make = || {
        Resource::new_placed_default(
            &parent,
            0,
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 80,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            "same VA",
        )
        .unwrap()
    };
    let staging = tracked::new(2, false, "stale copy").unwrap();
    let src = staging.cpu_base;
    let first = make();
    unsafe {
        tracked::write_uav(src, Some(&first), None, Some(d)).unwrap();
        tracked::copy(dst, src, 1);
    }
    drop(first);
    rejected(q, list, "no matching live view");
    let second = make();
    unsafe { tracked::write_uav(src + STEP, Some(&second), None, Some(d)).unwrap() };
    assert_eq!(bytes(src), bytes(src + STEP));
    rejected(q, list, "generation is no longer live");
    unsafe { tracked::copy(dst, src, 1) };
    rejected(q, list, "generation is no longer live");
    assert_eq!(
        descriptor::resolve_uav_for_clear(src, &second, "stale"),
        UavClearLookup::MissingBufferView
    );
    assert_eq!(
        descriptor::resolve_uav_for_clear(src + STEP, &second, "fresh"),
        UavClearLookup::Found(Some(*d))
    );
}

pub(super) fn run(q: &Queue) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![
            range(Class::Srv, 0, 0, 1, 0),
            range(Class::Uav, 0, 0, 1, 1),
        ])],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "exact volatile slots").unwrap());
    let heap = tracked::new(4, true, "late resource views").unwrap();
    let raw_heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "raw writes").unwrap();
    let input = buffer(&[1, 3, 0, 5, 0, 7, 0, 0]);
    let out = buffer(&[GUARD; 20]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |h: &DescriptorHeap| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(h.gpu_base, 0);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root
            .set_table(0, h.gpu_base + STEP as u64)
            .unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        list
    };
    let mut list = record(&heap);
    let src = heap.cpu_base + STEP;
    let dst = src + STEP;
    let srv = desc(&[0, 1, 0x1688, 0, 0, 0, 8, 4]);
    let good = desc(&[0, 1, 2, 0, 16, 4]);
    let wide = desc(&[0, 1, 1, 0, 8, 8]);
    let raw = desc(&[39, 1, 2, 0, 16, 0, 0, 0, 1]);
    let stage = tracked::new(8, false, "parallel staging").unwrap();
    let a = stage.cpu_base;
    // Different threads can publish different interpretations at the same
    // time. Copies must still identify the exact write to each source.
    std::thread::scope(|scope| {
        for (i, d) in [good, wide, raw, good].into_iter().enumerate() {
            let r = &out;
            scope.spawn(move || unsafe {
                for _ in 0..32 {
                    tracked::write_uav(a + i * STEP, Some(r), None, Some(&d)).unwrap();
                    tracked::copy(a + (i + 4) * STEP, a + i * STEP, 1);
                }
            });
        }
    });
    for (i, d) in [good, wide, raw, good].into_iter().enumerate() {
        assert_eq!(bytes(a + i * STEP), bytes(a));
        assert_eq!(
            descriptor::resolve_uav_for_clear(a + (i + 4) * STEP, &out, "copy"),
            UavClearLookup::Found(Some(d))
        );
    }
    unsafe {
        tracked::write_srv(src, Some(&input), Some(&srv)).unwrap();
        tracked::copy(dst, a + STEP, 1);
    }
    rejected(q, &list, "incompatible live view Structured(8)");
    unsafe { tracked::copy(dst, a + STEP * 2, 1) };
    rejected(q, &list, "incompatible live view Raw");

    // Raw Rust heaps keep conservative admission. Copying unknown bytes
    // onto a previously proved entry must also discard the old proof.
    put(&raw_heap, 1, bytes(src));
    put(&raw_heap, 2, bytes(a));
    rejected(q, &record(&raw_heap), "ambiguous descriptor encoding");
    let raw_source =
        DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, false, "unknown source").unwrap();
    put(&raw_source, 0, bytes(a));
    unsafe {
        tracked::copy(dst, a, 1);
        tracked::copy(dst, raw_source.cpu_base, 1);
    }
    rejected(q, &list, "ambiguous descriptor encoding");
    unsafe { tracked::copy(dst, a, 1) };
    descriptor::bump_desc_heap_range(dst + 7, 1);
    rejected(q, &list, "ambiguous descriptor encoding");

    // Destroying the resource, even with its original staging slot still
    // alive, invalidates the registration. Reusing the VA cannot revive it.
    stale_copy(q, &list, dst, &good);
    unsafe { tracked::copy(dst, a, 1) };
    let original = bytes(dst);
    unsafe { (dst as *mut Entry).write_unaligned(NULL) };
    rejected(q, &list, "live descriptor bytes disagree");
    unsafe {
        (a as *mut Entry).write_unaligned(NULL);
        tracked::copy(dst, a, 1);
    }
    rejected(q, &list, "copied descriptor bytes disagree");
    unsafe { tracked::write_cbv(dst, Some((out.gpu_va + 8, 64))) };
    assert_eq!(bytes(dst), original);
    rejected(q, &list, "descriptor class");
    unsafe { tracked::failed_view(dst, true) };
    rejected(q, &list, "descriptor creation failed");
    unsafe {
        tracked::write_uav(dst, Some(&out), None, Some(&desc(&[0, 1, 999, 0, 1, 4]))).unwrap();
    }
    rejected(q, &list, "non-null resource encoded an empty view");
    unsafe {
        assert!(tracked::write_uav(a, Some(&out), None, None).is_err());
        tracked::copy(dst, a, 1);
    }
    rejected(q, &list, "descriptor creation failed");
    unsafe {
        tracked::copy(dst, a + 7 * STEP, 1);
        tracked::write_srv(
            src,
            Some(&input),
            Some(&desc(&[0, 1, 0x1688, 0, 0, 0, 9, 4])),
        )
        .unwrap();
    }
    assert_eq!(bytes(src), bytes(raw_heap.cpu_base + STEP));
    rejected(q, &list, "truncated");
    unsafe { tracked::write_srv(src, Some(&input), Some(&srv)).unwrap() };
    assert_eq!(read::<20>(&out), [GUARD; 20]);

    // An actual null write is still a legal discarded store. A later valid
    // copy after queue preparation survives both overwriting and freeing
    // the staging heap. Drop the input and visible heap while the GPU waits.
    let null = record(&heap);
    unsafe { tracked::write_uav(dst, None, None, Some(&good)).unwrap() };
    q.try_submit(&[&null.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<20>(&out), [GUARD; 20]);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut list, 0);
    unsafe {
        tracked::copy(dst, a + 7 * STEP, 1);
        tracked::write_uav(a + 7 * STEP, Some(&out), None, Some(&raw)).unwrap();
    }
    drop(stage);
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let result = q.try_submit_prepared(batch);
    q.flush_timeline();
    drop((input, heap));
    gate.signal_cpu(1);
    result.unwrap();
    q.wait_idle();
    assert_eq!(
        read::<20>(&out),
        [
            GUARD, GUARD, 1, GUARD, 1, 25, 0, GUARD, 1, 49, 0, GUARD, 1, 0, 0, GUARD, 0, GUARD,
            GUARD, GUARD,
        ]
    );
    eprintln!("native exact volatile views, stale placement, copied null/error, raw rejection and guarded readback passed");
}
