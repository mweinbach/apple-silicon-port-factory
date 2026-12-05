//! Admission uses the actual volatile write. A byte lookup alone cannot
//! distinguish any of the raw and structured views in these tests.
use super::*;
use d3d12_metal::{
    metal::{cmdlist::DescriptorBindings, heap::Heap},
    types::HeapDesc,
};
use descriptor::{resource_heap as tracked, UavClearLookup};
use std::collections::HashMap;

#[path = "placed_counter.rs"]
mod placed_counter;
#[path = "placed_stencil.rs"]
mod placed_stencil;
#[path = "placed_views.rs"]
mod placed_views;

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
    typed(q);
    counters(q);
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
    placed_views::run(q, &p, &rs, &input);
    placed_stencil::run(q);
    let out = buffer(&[GUARD; 20]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let encode = |base: u64, bindings: DescriptorBindings| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_bound_descriptor_heaps(bindings);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, base + STEP as u64).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        list
    };
    let record =
        |h: &DescriptorHeap| encode(h.gpu_base, DescriptorBindings::capture(h.gpu_base, 0));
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

    // A deferred drop can still own CPU storage after the API owner dies.
    // Copies made before that point are independent, later copies fail.
    let retired = tracked::new(1, false, "retired staging").unwrap();
    unsafe { tracked::copy(retired.cpu_base, a, 1) };
    retired.retire_native_access();
    assert_eq!(
        descriptor::resolve_uav_for_clear(retired.cpu_base, &out, "retired"),
        UavClearLookup::MissingBufferView
    );
    unsafe { tracked::copy(dst, retired.cpu_base, 1) };
    rejected(q, &list, "copied from a released descriptor heap");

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

    // The Metal allocator can recycle a descriptor heap's entire GPU
    // address. Even a freshly populated heap with the same two valid
    // views must not satisfy the old command list's binding.
    let fresh = || {
        let h = tracked::new(4, true, "heap generation").unwrap();
        unsafe {
            tracked::write_srv(h.cpu_base + STEP, Some(&input), Some(&srv)).unwrap();
            tracked::copy(h.cpu_base + 2 * STEP, a + 7 * STEP, 1);
        }
        h
    };
    let old = fresh();
    let mut seen = HashMap::new();
    seen.insert(old.gpu_base, DescriptorBindings::capture(old.gpu_base, 0));
    let stale = record(&old);
    drop(old);
    rejected(q, &stale, "no live bound heap");
    let replacement = (0..512).find_map(|_| {
        let h = fresh();
        let bindings = DescriptorBindings::capture(h.gpu_base, 0);
        seen.insert(h.gpu_base, bindings)
            .map(|previous| (h, previous))
    });
    if let Some((h, previous)) = replacement {
        // A deferred encoder may only reach SetDescriptorHeaps *after*
        // the replacement was allocated. Its captured binding stays stale.
        rejected(q, &encode(h.gpu_base, previous), "recorded generation");
        drop(h);
        eprintln!("rejected recycled descriptor heap GPU address with identical valid views");
    } else {
        eprintln!("allocator did not reuse this particular heap address");
    }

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
    input.retire_native_access();
    heap.retire_native_access();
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

// A valid typed extent and a truncated one encode the same texture and
// metadata. Exercise both an aligned base and a one-texel offset.
fn typed(q: &Queue) {
    let rs = legacy::compute_root();
    let p = Arc::new(
        ComputePipeline::new(rs.clone(), &legacy::guest_cs(), "copied typed views").unwrap(),
    );
    let h = tracked::new(150, true, "typed table").unwrap();
    let cpu = tracked::new(3, false, "typed staging").unwrap();
    let color = [0.25, 0.5, 0.75, 1.].map(f32::to_bits);
    let constants = buffer(&[0; 64]);
    write(&constants, &color);
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    for first in [0, 1] {
        let out = buffer(&[GUARD; 264]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&a).unwrap();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(h.gpu_base, 0);
        l.compute_root.set_root_signature(rs.clone()).unwrap();
        l.compute_root.set_table(0, h.gpu_base).unwrap();
        l.dispatch(1, 1, 1).unwrap();
        l.close().unwrap();
        let src = cpu.cpu_base;
        let dst = h.cpu_base + 142 * STEP;
        let good = desc(&[2, 1, first, 0, 66 - first]);
        let over = desc(&[2, 1, first, 0, 67 - first]);
        unsafe {
            tracked::write_cbv(src, Some((constants.gpu_va, 256)));
            tracked::copy(h.cpu_base, src, 1);
            tracked::write_uav(src + STEP, Some(&out), None, Some(&good)).unwrap();
            tracked::write_uav(src + 2 * STEP, Some(&out), None, Some(&over)).unwrap();
            assert_eq!(bytes(src + STEP), bytes(src + 2 * STEP));
            tracked::copy(dst, src + 2 * STEP, 1);
        }
        rejected(q, &l, "truncated");
        assert_eq!(read::<264>(&out), [GUARD; 264]);
        unsafe { tracked::copy(dst, src + STEP, 1) };
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        let mut expected = [GUARD; 264];
        for i in first as usize..first as usize + 64 {
            expected[4 * i..4 * i + 4].copy_from_slice(&color);
        }
        assert_eq!(read::<264>(&out), expected);
    }
}

fn counters(q: &Queue) {
    placed_counter::run(q);
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: dxil_metal::root_signature::flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
        parameters: vec![],
        static_samplers: vec![],
    });
    let shader = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/direct_counter.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "copied counters").unwrap());
    let h = tracked::new(3, true, "counter table").unwrap();
    let cpu = tracked::new(4, false, "counter staging").unwrap();
    let src = cpu.cpu_base;
    let dst = h.cpu_base + STEP;
    let data = [buffer(&[GUARD; 20]), buffer(&[GUARD; 20])];
    let counts = [buffer(&[0, GUARD]), buffer(&[0, GUARD])];
    let good = desc(&[0, 1, 2, 0, 16, 4]);
    let wide = desc(&[0, 1, 1, 0, 8, 8]);
    let put = |i: usize, data: &Resource, count: &Resource, d: &[u8; 40]| unsafe {
        tracked::write_uav(src + i * STEP, Some(data), Some((count, 0)), Some(d)).unwrap()
    };
    put(0, &data[0], &counts[0], &good);
    put(1, &data[1], &counts[1], &good);
    put(2, &data[1], &counts[1], &wide);
    assert_eq!(bytes(src + STEP), bytes(src + 2 * STEP));
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&a).unwrap();
    l.set_compute_pipeline(p);
    l.set_descriptor_heaps(h.gpu_base, 0);
    l.compute_root.set_root_signature(rs).unwrap();
    l.dispatch(1, 1, 1).unwrap();
    l.close().unwrap();
    unsafe {
        tracked::copy(dst, src, 1);
        tracked::copy(dst + STEP, src + 2 * STEP, 1);
    }
    rejected(q, &l, "counter structure stride");
    let stale = buffer(&[0, GUARD]);
    put(3, &data[1], &stale, &good);
    unsafe { tracked::copy(dst + STEP, src + 3 * STEP, 1) };
    stale.retire_native_access();
    rejected(q, &l, "D3D owner was released");
    assert_eq!(
        descriptor::resolve_uav_for_clear(dst + STEP, &data[1], "expired counter"),
        UavClearLookup::MissingBufferView
    );
    drop(stale);
    rejected(q, &l, "no matching live atomic UAV counter");
    unsafe { tracked::copy(dst, src, 2) };
    drop(cpu);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    for i in 0..2 {
        assert_eq!(read::<2>(&counts[i]), [16, GUARD]);
        let mut result = read::<20>(&data[i]);
        assert_eq!(&result[..2], &[GUARD; 2]);
        assert_eq!(&result[18..], &[GUARD; 2]);
        // D3D specifies which lanes append, but leaves their order open.
        result[2..18].sort_unstable();
        assert!(result[2..18]
            .iter()
            .copied()
            .eq((0..16).map(|j| 2 * j + i as u32)));
    }
    eprintln!("copied typed extents, CBVs, counter owners and unordered append readbacks passed");
}
