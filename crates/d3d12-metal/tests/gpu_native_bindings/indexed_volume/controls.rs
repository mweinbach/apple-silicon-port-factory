use super::*;
use d3d12_metal::{metal::heap::Heap, types::HeapDesc};

impl Fixture {
    fn denied(&self, q: &Queue, i: u32, why: &str) {
        let report = format!("heap slot {i} ({N} entries): {why}");
        self.check(q, self.record(), only(i), EMPTY, Some(&report));
    }
}

fn rejected_slots(q: &Queue) {
    let f = Fixture::new(q, UNIFORM);
    let missing = "no tracked compatible write";
    // Slot zero contains a real sample. Neither a hole on that page nor
    // the final page's unused bits nor a wrapped coordinate can reach it.
    for i in [1, TABLE, TABLE + 1, TABLE + 2, 33, 63] {
        f.denied(q, i, missing);
    }
    for i in [N, 95, 96, 1 << 31, BAD] {
        f.denied(q, i, "outside the bound heap");
    }
    f.check(q, f.record(), OFF, expected([[0.; 4]; 4]), None);
    f.check(q, f.record(), only(32), expected([[0.; 4]; 4]), None);

    // All of these explicit null descriptions have identical GPU bytes.
    for d in [
        desc(&[10, 4, 0x1688, 0, 0, 1]), // 2D
        desc(&[42, 8, 0x1688, 0, 0, 1]), // unsigned
        mip(0x1681),                     // unsupported null mapping
        desc(&[10, 8, 0x1688, 0, 12, 1]),
        desc(&[10, 8, 0x1688, 0, 11, 2]),
        desc(&[10, 8, 0x1688, 0, 0, 0]),
        desc(&[10, 8, 0x1688, 0, 0, 1, 1f32.to_bits()]),
    ] {
        f.srv(5, None, d);
        f.denied(q, 5, "");
    }
    // The 3D clamp is in DWORD six. The next word is outside the union arm.
    f.srv(5, None, desc(&[10, 8, 0x1688, 0, 11, BAD, 0, BAD]));
    f.check(q, f.record(), only(5), expected([[0.; 4]; 4]), None);

    let plane = texture(10, 1, 1, 0);
    f.srv(5, Some(&plane), desc(&[10, 4, 0x1688, 0, 0, 1]));
    f.denied(q, 5, missing);
    let uint = volume(42);
    f.srv(5, Some(&uint), desc(&[42, 8, 0x1688, 0, 0, 1]));
    f.denied(q, 5, "incompatible indexed texture format");
    f.srv(
        5,
        Some(&f.a),
        desc(&[10, 8, 0x1688, 0, 0, 2, 1f32.to_bits()]),
    );
    f.denied(q, 5, "invalid indexed texture encoding");
    unsafe { tracked::failed_view(f.addr(5), false) };
    f.denied(q, 5, missing);
    unsafe { tracked::copy(f.addr(5), f.addr(31), 1) };
    for byte in [7, 15, 23] {
        let mut damaged = f.entry(31);
        damaged[byte] ^= 1;
        put(&f.heap, 5, damaged);
        f.denied(q, 5, "live descriptor bytes disagree");
    }
    unsafe { tracked::copy(f.addr(6), f.addr(5), 1) };
    f.denied(q, 6, missing);
    let retired = volume(10);
    f.srv(5, Some(&retired), mip(0x1688));
    retired.retire_native_access();
    f.denied(q, 5, "D3D owner was released");
    drop(retired);
    f.denied(q, 5, missing);
    f.check(q, f.record(), only(31), expected([CENTER; 4]), None);

    // No live volume remains. Even the speculative address for an
    // out-of-range index must still point inside an allocation.
    for i in [0, 31, 32, 64] {
        unsafe { tracked::failed_view(f.addr(i), false) };
    }
    f.check(q, f.record(), OFF, expected([[0.; 4]; 4]), None);
    f.denied(q, 0, missing);
    f.denied(q, BAD, "outside the bound heap");
}

fn ordinary(q: &Queue) {
    let mut f = Fixture::new(q, UNIFORM);
    let l = f.record();
    // Ordinary inputs stay mandatory even with every dynamic arm off.
    put(&f.heap, TABLE as usize, NULL);
    rejected(q, &l, "bytes disagree");
    f.fixed();
    f.check(q, l, OFF, expected([[0.; 4]; 4]), None);
    let l = f.record();
    unsafe { samplers::failed_write(f.samplers.cpu_base) };
    rejected(q, &l, "Sampler");
    f.sampler(0x15);
    f.check(q, l, only(0), expected([CENTER; 4]), None);

    let l = f.record();
    f.heap.retire_native_access();
    rejected(q, &l, "released");
    f.heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, N, true, "unmanaged").unwrap();
    rejected(q, &f.record(), "requires a managed heap");

    // Simulate a readable older cache plan with no shader guard. It
    // cannot use the new ABI even though its row has the same type.
    let mut old = Fixture::new(q, UNIFORM);
    let p = Arc::get_mut(&mut old.pso).unwrap();
    let s = Arc::make_mut(&mut p.shader);
    let Some(NativeBindings::Dxil(rows)) = &mut s.native_bindings else {
        panic!()
    };
    for a in rows {
        a.guarded_texture = false;
    }
    assert!(old
        .begin()
        .dispatch(1, 1, 1)
        .unwrap_err()
        .contains("no provable stable extent"));
    let mut changed = Fixture::new(q, UNIFORM);
    Arc::get_mut(&mut changed.pso).unwrap().threadgroup = [8, 1, 1];
    assert!(changed
        .begin()
        .dispatch(1, 1, 1)
        .unwrap_err()
        .contains("no longer identifies"));
}

fn overlap(q: &Queue) {
    let f = Fixture::new(q, UNIFORM);
    let l = f.record();
    // One allocation, disjoint mips. The opposite overlap is introduced
    // only after Close. An unrelated write cannot legalize that read.
    f.uav(TABLE, &f.a, 0);
    f.check(q, l, only(31), expected([CENTER; 4]), None);
    let l = f.record();
    f.uav(TABLE, &f.a, 1);
    f.check(
        q,
        l,
        only(31),
        EMPTY,
        Some("incompatible overlapping texture access"),
    );
    f.check(q, f.record(), only(32), expected([[0.; 4]; 4]), None);

    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 1 << 20,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "overlapping 3D placement",
        )
        .unwrap(),
    );
    let placed =
        || Resource::new_placed_default(&heap, 0, &volume_desc(10), "placed volume").unwrap();
    let (a, b) = (placed(), placed());
    let first = Fixture::new(q, UNIFORM);
    let next = Fixture::new(q, UNIFORM);
    let l = first.record();
    first.srv(2, Some(&a), mip(0x1688));
    first.srv(3, Some(&b), mip(0x1688));
    rejected(q, &l, "overlapping placed allocations");

    first.srv(3, None, mip(0x1688));
    next.srv(3, Some(&b), mip(0x1688));
    let unordered = next.record();
    let e = q.try_submit(&[&l.cb, &unordered.cb]).unwrap_err();
    assert!(e.contains("without a matching aliasing barrier"), "{e}");
    assert_eq!(read::<24>(&first.output), EMPTY);
    assert_eq!(read::<24>(&next.output), EMPTY);
    // Retry after the first directory had already been built. Unselected
    // placed candidates still require the grant. Rebuild the selected view.
    first.srv(64, Some(&first.a), mip(0x1681));
    write(&first.upload, only(64).as_flattened());
    write(&next.upload, only(31).as_flattened());
    let mut ordered = next.begin();
    ordered.aliasing_barrier(Some(&a), Some(&b));
    ordered.dispatch(1, 1, 1).unwrap();
    ordered.close().unwrap();
    q.try_submit(&[&l.cb, &ordered.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(read::<24>(&first.output), expected([SWAPPED; 4]));
    assert_eq!(read::<24>(&next.output), expected([CENTER; 4]));
}

fn dependency(q: &Queue) {
    let f = Fixture::new(q, UNIFORM);
    fill(q, &f.target);
    let cb = buffer(&[0; 64]);
    let output = buffer(&EMPTY);
    let sink = volume(10);
    let other = TABLE + 3;
    f.buffers(other, &cb, &output);
    f.uav(other, &f.target, 1);
    f.uav(TABLE, &sink, 0);
    f.srv(64, Some(&f.a), mip(0x1681));
    write(&cb, only(64).as_flattened());

    let mut l = f.begin();
    let bind = |l: &mut CommandList, base: u32| {
        l.compute_root
            .set_table(0, f.heap.gpu_base + u64::from(base) * STEP as u64)
            .unwrap();
    };
    bind(&mut l, other);
    l.dispatch(1, 1, 1).unwrap();
    l.barrier_list(&[Barrier::Transition(
        Arc::as_ptr(&f.target) as usize,
        8,
        0x40,
    )]);
    bind(&mut l, TABLE);
    l.dispatch(1, 1, 1).unwrap();
    l.close().unwrap();
    // Only the second directory may contain this late view. Its first
    // voxel changes from (1,2,4,16) to SWAPPED in the first dispatch.
    f.srv(2, Some(&f.target), mip(0x1688));
    f.check(q, l, only(2), expected([[2.375, 4., 8.5, 25.]; 4]), None);
    assert_eq!(read::<24>(&output), expected([SWAPPED; 4]));
}

fn visibility(q: &Queue) {
    use d3d12_metal::metal::view_pool;
    use objc2_metal::MTLPixelFormat;
    let f = Fixture::new(q, UNIFORM);
    let late = volume(10);
    fill(q, &late);
    let older = f.record();
    let before = view_pool::stats();
    let fill = buffer(&vec![0; before.capacity * 64]);
    for i in 0..before.capacity {
        fill.buffer_texture_view_id(MTLPixelFormat::R32Uint, i as u64 * 256, 1, false)
            .unwrap();
    }
    f.srv(31, Some(&late), mip(0x1688));
    assert!(view_pool::stats().chunks > before.chunks);
    f.check(
        q,
        older,
        only(31),
        EMPTY,
        Some("not visible to this recording"),
    );
    f.check(q, f.record(), only(31), expected([CENTER; 4]), None);
}

fn indirect(q: &Queue) {
    let f = Fixture::new(q, UNIFORM);
    let args = buffer(&[0; 6]);
    let count = buffer(&[0]);
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
    for (n, i) in [(1, BAD), (2, 31), (2, BAD)] {
        let mut l = f.begin();
        l.execute_indirect(&layout, 2, args.gpu_va, None, Some(count.gpu_va))
            .unwrap();
        l.close().unwrap();
        write(&f.output, &EMPTY);
        let report = submit(q, l, || {
            write(&args, &[1, 0, 1, 1, 1, 1]);
            write(&count, &[n]);
            write(&f.upload, only(i).as_flattened());
        });
        if n == 2 && i == BAD {
            let e = report.unwrap();
            assert!(
                e.contains("indirect command 1") && e.contains("heap slot 4294967295"),
                "{e}"
            );
        } else {
            assert_eq!(report, None);
        }
        assert_eq!(
            read::<24>(&f.output),
            if n == 2 && i == 31 {
                expected([CENTER; 4])
            } else {
                EMPTY
            }
        );
    }

    let pred = buffer(&[0, 0]);
    for execute in [false, true] {
        let mut l = f.begin();
        l.set_predication(Some((pred.gpu_va, 0)));
        l.dispatch(1, 1, 1).unwrap();
        l.close().unwrap();
        write(&f.output, &EMPTY);
        let report = submit(q, l, || {
            write(&pred, &[0, u32::from(execute)]);
            write(&f.upload, only(BAD).as_flattened());
        });
        if execute {
            assert!(report.unwrap().contains("heap slot 4294967295"));
        } else {
            assert_eq!(report, None);
        }
        assert_eq!(read::<24>(&f.output), EMPTY);
    }
}

pub(super) fn run(q: &Queue) {
    rejected_slots(q);
    ordinary(q);
    overlap(q);
    dependency(q);
    indirect(q);
    visibility(q);
}

#[test]
#[ignore = "run in a fresh prefer-native process with a private shader cache"]
fn shared_filter() {
    let pipeline = ShaderPipeline::global().unwrap();
    assert_eq!(pipeline.policy(), dxil_metal::CompilerPolicy::PreferNative);
    let q = Queue::new(ListType::Direct, "shared volume sampler").unwrap();
    let f = Fixture::new(&q, UNIFORM);
    assert_eq!(&f.entry(31)[20..], &[0; 4]);
    f.sampler(0);
    let point = f.record();
    f.check(&q, point, only(31), expected([[3., 6., 12., 32.]; 4]), None);
    let l = f.record();
    f.sampler(0x15);
    f.check(
        &q,
        l,
        only(31),
        EMPTY,
        Some("checked native image and sampler metadata"),
    );
    f.check(&q, f.record(), only(32), expected([[0.; 4]; 4]), None);
    assert_eq!(&f.entry(31)[20..], &[0; 4]);
    let stats = pipeline.stats();
    if env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only" {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
        converters::assert_no_converters();
    } else {
        // PreferNative loads the reference library to fingerprint the mixed
        // namespace. Verify the native producer above and repeat without
        // either converter in a new cache-only process.
        assert!(Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "indexed_volume::controls::shared_filter",
                "--test-threads=1",
                "--nocapture"
            ])
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_FINGERPRINT", pipeline.converter_fingerprint())
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env_remove("PORT_SHADER_COMPILER")
            .status()
            .unwrap()
            .success());
    }
}
