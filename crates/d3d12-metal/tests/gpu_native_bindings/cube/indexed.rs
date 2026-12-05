//! A projected table and a sparse table share a root. The GPU changes
//! the root words and the command count. Every command still owns its
//! indexed fault report and sees the correct private cube.
use super::*;
use dxil_metal::native::NativeBindings;

const EMPTY: [u32; 18] = [GUARD; 18];
const COMMANDS: [[u32; 5]; 4] = [
    [1, 101, 1, 1, 1],
    [2, 102, 1, 1, 1],
    [0, 103, 1, 1, 1],
    [3, 104, 1, 1, 1],
];

fn pipeline(shared: bool, native: bool, filter: u32) -> Arc<ComputePipeline> {
    let mut fixed = vec![
        range(Class::Srv, 0, 0, 2, 0),
        range(Class::Uav, 0, 0, 1, 3),
        range(Class::Uav, 1, 0, 1, 2),
    ];
    let indexed = range(Class::Srv, 7, 3, 4, 4);
    let mut params = vec![Param::Constants {
        shader_register: 0,
        register_space: 0,
        num_32bit_values: 2,
    }];
    if shared {
        fixed.push(indexed);
        params.push(Param::DescriptorTable(fixed));
    } else {
        params.push(Param::DescriptorTable(fixed));
        params.push(Param::DescriptorTable(vec![indexed]));
    }
    let rs = signature(
        params,
        vec![StaticSampler {
            filter,
            address_u: 3,
            address_v: 3,
            address_w: 3,
            ..Default::default()
        }],
    );
    let p = Arc::new(
        ComputePipeline::new(
            rs,
            include_bytes!("../../fixtures/single_cube_indexed.cs.dxil"),
            "cube and indexed raw",
        )
        .unwrap(),
    );
    assert_eq!(p.shader.producer == ShaderProducer::NativeDxil, native);
    if native {
        let Some(NativeBindings::Dxil(rows)) = &p.shader.native_bindings else {
            panic!()
        };
        assert!(rows.iter().any(|a| a.guarded_raw));
    }
    p
}

fn verify(out: &Resource, jobs: &[(usize, u32)], shifted: bool) {
    let mut want = EMPTY;
    for &(job, salt) in jobs {
        // +Z is face 4. The shifted view starts at face 6, mip 1.
        let base = if shifted { (6 + 4) * 6 + 1 } else { 4 * 6 };
        let [r, _, b, _] = expected(base + job as u32, shifted);
        let start = 1 + job * 4;
        let source = if job == 0 { 73 } else { 82 };
        want[start..start + 4].copy_from_slice(&[r, b, source + 10 + job as u32, salt]);
    }
    assert_eq!(read::<18>(out), want);
}

pub(super) fn run(q: &Queue, native: bool) {
    exercise(q, native, Box::new(image(q)), false);
}

pub(crate) fn half(q: &Queue, cube: Box<Resource>) {
    exercise(q, true, cube, true);
}

fn exercise(q: &Queue, native: bool, cube: Box<Resource>, half: bool) {
    let heap = tracked::new(8, true, "independent tables").unwrap();
    let requests = buffer(&[0, 3, 1, u32::MAX]);
    let data = buffer(&[73, 82]);
    let out = buffer(&EMPTY);
    let set = |words: &[u32]| unsafe {
        tracked::write_srv(heap.cpu_base, Some(&cube), Some(&desc(words))).unwrap()
    };
    let bias = texture(42, 1, 1, resource_flags::ALLOW_UNORDERED_ACCESS);
    let set_bias = |words: &[u32]| unsafe {
        tracked::write_uav(heap.cpu_base + 48, Some(&bias), None, Some(&desc(words))).unwrap()
    };
    let array_bias = &[42, 5, 0, 0, 1];
    let image_bias = &[42, 4];
    set_bias(array_bias);
    unsafe {
        for (i, r, start, n) in [(1, &requests, 0, 4), (4, &data, 0, 1), (7, &data, 1, 1)] {
            tracked::write_srv(
                heap.cpu_base + 24 * i,
                Some(r),
                Some(&desc(&[39, 1, 0x1688, 0, start, 0, n, 0, 1])),
            )
            .unwrap();
        }
        tracked::write_uav(
            heap.cpu_base + 72,
            Some(&out),
            None,
            Some(&desc(&[39, 1, 1, 0, 16, 0, 0, 0, 1])),
        )
        .unwrap();
    }
    // The first two valid jobs are separated by a failing or suppressed
    // command. The last failure has a different selector.
    let mut commands = COMMANDS;
    commands[1][3] = 0;
    commands[3][3] = 0;
    let upload = buffer(commands.as_flattened());
    let args = buffer(&[0; 20]);
    let count = buffer(&[0]);
    let count_upload = buffer(&[4]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let values = buffer(&std::array::from_fn::<_, 128, _>(|i| 10 + i as u32));
    let mut init = CommandList::new(ListType::Direct).unwrap();
    init.begin(&alloc).unwrap();
    init.copy_texture_region(
        CopyLoc::Subresource(&bias, 0),
        [0; 3],
        CopyLoc::Footprint(
            &values,
            PlacedFootprint {
                format: 42,
                ..footprint(4, 2)
            },
        ),
        None,
    )
    .unwrap();
    init.close().unwrap();
    submit(q, &init);
    drop((init, values));
    let record = |p: &Arc<ComputePipeline>, indirect: bool| {
        write(&out, &EMPTY);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.compute_root.set_root_signature(p.rs.clone()).unwrap();
        l.compute_root.set_constants(0, 0, &[0, 99]).unwrap();
        for i in 1..p.rs.desc().parameters.len() {
            l.compute_root.set_table(i as u32, heap.gpu_base).unwrap();
        }
        if indirect {
            l.copy_buffer(&args, 0, &upload, 0, 80).unwrap();
            l.copy_buffer(&count, 0, &count_upload, 0, 4).unwrap();
            l.barrier();
            let sig =
                IndirectLayout::new(20, &[(arg::CONSTANT, [0, 0, 2]), (arg::DISPATCH, [0; 3])])
                    .unwrap();
            l.execute_indirect(&sig, 4, args.gpu_va, None, Some(count.gpu_va))
                .unwrap();
        } else {
            l.dispatch(1, 1, 1).unwrap();
        }
        l.close().unwrap();
        l
    };
    if half {
        // The fixed cube and the raw directory use one table pointer.
        // Leave two raw holes. Change both the dimensional projection
        // and the filter at the same root layout.
        for (filter, red) in [(0, 0.50048828125f32), (0x15, 0.500244140625)] {
            let p = pipeline(true, true, filter);
            for indirect in [false, true] {
                for view in [
                    &[10, 10, 0x1688, 0, 0, 1, 0, 1][..],
                    &[10, 9, 0x1688, 0, 0, 1],
                ] {
                    let l = record(&p, indirect);
                    set(view);
                    submit(q, &l);
                    let mut want = EMPTY;
                    let [r, b] = [red, -red].map(f32::to_bits);
                    want[1..5].copy_from_slice(&[r, b, 83, if indirect { 103 } else { 99 }]);
                    if indirect {
                        want[5..9].copy_from_slice(&[r, b, 93, 101]);
                    }
                    assert_eq!(read::<18>(&out), want);
                }
            }
        }
        return;
    }
    let p = pipeline(false, native, 0);
    set(CUBE);
    let good = [(0, 103), (1, 101)];
    submit(q, &record(&p, true));
    verify(&out, &good, false);
    if !native {
        return;
    }

    let l = record(&p, true);
    set(SHIFTED);
    // Reserving the cube template cannot authorize the direct-only
    // projection of a different UAV in the same table.
    set_bias(image_bias);
    rejected(q, &l, "Uav1 space 0");
    assert_eq!(read::<18>(&out), EMPTY);
    set_bias(array_bias);
    submit(q, &l);
    verify(&out, &good, true);
    assert_eq!(read::<20>(&args), read::<20>(&upload));
    drop(l);

    // The checked raw directory stays separate from the private table
    // even when both ranges use the same root parameter.
    let shared = pipeline(true, true, 0);
    let l = record(&shared, true);
    submit(q, &l);
    verify(&out, &good, true);
    drop(l);
    let l = record(&shared, true);
    set(CUBE);
    submit(q, &l);
    verify(&out, &good, false);
    drop(l);

    set(ARRAY);
    for pipeline in [&p, &shared] {
        for (skip_first, count_value, reason) in [
            (false, 4, Some("command 1:")),
            (true, 4, Some("command 3:")),
            (true, 3, None),
        ] {
            let l = record(pipeline, true);
            let mut actual = COMMANDS;
            actual[1][3] = u32::from(!skip_first);
            write(&upload, actual.as_flattened());
            write(&count_upload, &[count_value]);
            q.try_submit(&[&l.cb]).unwrap();
            q.wait_idle();
            let error = q.take_submission_error();
            assert_eq!(read::<1>(&count), [count_value]);
            if let Some(reason) = reason {
                let e = error.unwrap();
                assert!(
                    e.contains(reason)
                        && e.contains(if skip_first {
                            "outside the checked range"
                        } else {
                            "raw SRV t8 "
                        }),
                    "{e}"
                );
            } else {
                assert_eq!(error, None);
            }
            verify(&out, &good, false);
        }
    }
    drop(shared);

    // Direct dispatch can project the UAV too. Both views and the
    // sparse directory must survive releasing the inputs behind a fence.
    let l = record(&p, false);
    set_bias(image_bias);
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let submitted = q.try_submit(&[&l.cb]);
    q.flush_timeline();
    drop((l, cube, bias, heap, requests, data, p));
    gate.signal_cpu(1);
    submitted.unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    verify(&out, &[(0, 99)], false);
}
