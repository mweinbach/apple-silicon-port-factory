//! Equal physical ranges can have different root mappings, ordinary writes,
//! visible texture pools and reports. Run these in both cache players too.
use super::*;

pub(super) fn run(q: &Queue) {
    let f = Fixture::with_shader(q, true, indirect::SHADER);
    rebase(q, &f);
    visibility(q, &f);
    eviction(q, &f);
}

fn eviction(q: &Queue, f: &Fixture) {
    // More distinct intervals than the admission cache holds. Only the
    // first reaches this owner. Drop the API object after admission while
    // the queue is gated. The submitted pages and lease must still work.
    let first = Box::new(colors_resource(q, [77., 88.]));
    f.srv(0, Some(&first), mip(1));
    for i in 1..8 {
        f.srv(i, Some(&f.a), mip(1));
    }
    let mut l = f.begin();
    let mut expected = EMPTY;
    for i in 0..8 {
        l.compute_root
            .set_table(1, f.heap.gpu_base + ((3 + i) * STEP) as u64)
            .unwrap();
        let salt = 111 + i as u32;
        l.compute_root
            .set_constants(3, 0, &[i as u32, salt])
            .unwrap();
        l.dispatch(1, 1, 1).unwrap();
        let red = if i == 0 { 88f32 } else { 22f32 };
        expected[4 + 4 * i..8 + 4 * i].copy_from_slice(&[red.to_bits(), 1f32.to_bits(), 17, salt]);
    }
    l.close().unwrap();
    let fault = f.submit_after(q, l, [[0; 4]; 8], || {
        first.retire_native_access();
        drop(first);
    });
    assert_eq!(fault, None);
    assert_eq!(read::<40>(&f.output), expected);
    eprintln!("eight shifted ranges retained their pages and submitted owners through completion");
}

fn rebase(q: &Queue, f: &Fixture) {
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![
                range(Class::Srv, 2, 0, 1, 0),
                range(Class::Uav, 0, 0, 1, 1),
            ]),
            Param::DescriptorTable(vec![range(Class::Srv, 0, 3, COUNT as u32, 2)]),
            Param::DescriptorTable(vec![range(Class::Srv, 7, 4, 9, 1)]),
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 2,
            },
        ],
        vec![],
    );
    let next =
        Arc::new(ComputePipeline::new(rs.clone(), indirect::SHADER, "rebased reads").unwrap());
    assert_ne!(next.shader.key, f.pipeline.shader.key);
    let other = buffer(&EMPTY);
    f.fixed(3);
    unsafe {
        tracked::write_uav(
            f.heap.cpu_base + 4 * STEP,
            Some(&other),
            None,
            Some(&desc(&[39, 1, 4, 0, 32, 0, 0, 0, 1])),
        )
        .unwrap();
    }
    let record = || {
        let mut l = f.begin();
        l.compute_root.set_constants(3, 0, &[0, 101]).unwrap();
        l.dispatch(1, 1, 1).unwrap();
        l.barrier();
        l.set_compute_pipeline(next.clone());
        l.compute_root.set_root_signature(rs.clone()).unwrap();
        for (param, offset) in [(0, 3), (1, BASE - 2), (2, EXTRA - 1)] {
            l.compute_root
                .set_table(param, f.heap.gpu_base + (offset * STEP) as u64)
                .unwrap();
        }
        l.compute_root.set_constants(3, 0, &[1, 102]).unwrap();
        l.dispatch(1, 1, 1).unwrap();
        l.close().unwrap();
        l
    };
    let mut jobs = [[0; 4]; 8];
    jobs[0] = [64, 2, 0, 0];
    jobs[1] = [0, 4, 0, 0];
    let extra = f.heap.cpu_base + (EXTRA + 4) * STEP;
    // The first output is excluded from its own raw reads. The next
    // dispatch must read its newly written salt through that very slot.
    let list = record();
    f.srv(64, Some(&f.b), mip(1));
    unsafe { tracked::write_srv(extra, Some(&f.output), Some(&raw(7, 1))).unwrap() };
    assert_eq!(f.submit(q, list, jobs), None);
    let mut a = EMPTY;
    a[4..8].copy_from_slice(&[44f32.to_bits(), 1f32.to_bits(), 19, 101]);
    let mut b = EMPTY;
    b[8..12].copy_from_slice(&[22f32.to_bits(), 1f32.to_bits(), 101, 102]);
    assert_eq!(read::<40>(&f.output), a);
    assert_eq!(read::<40>(&other), b);

    // Reverse the overlap. The second operation alone must now fault,
    // with its own shader key and table-relative slot.
    let list = record();
    write(&other, &EMPTY);
    unsafe { tracked::write_srv(extra, Some(&other), Some(&raw(8, 1))).unwrap() };
    let fault = f.submit(q, list, jobs).unwrap();
    assert!(fault.contains(&format!("{:032x} rejected indexed raw SRV t11 space 4, table slot 5: incompatible overlapping buffer access", next.shader.key)), "{fault}");
    assert_eq!(read::<40>(&f.output), a);
    assert_eq!(read::<40>(&other), EMPTY);

    // Both directories can now be identical. The first operation fails
    // only its texture lookup. The second fails only its raw lookup. If
    // they shared mutable reports, the earlier raw report would win.
    unsafe { tracked::failed_view(extra, false) };
    jobs[0][0] = 5;
    let fault = f.submit(q, record(), jobs).unwrap();
    assert!(fault.contains(&format!("{:032x} rejected indexed texture SRV t5 space 3, table slot 9: no tracked compatible write", f.pipeline.shader.key)), "{fault}");
    assert_eq!(read::<40>(&f.output), EMPTY);
    assert_eq!(read::<40>(&other), EMPTY);
    eprintln!(
        "rebased compute roots, changed exclusions, ordered data and private reports matched"
    );
}

fn visibility(q: &Queue, f: &Fixture) {
    use d3d12_metal::metal::view_pool;
    use objc2_metal::MTLPixelFormat;

    let late = colors_resource(q, [55., 66.]);
    let record = |job| {
        let mut l = f.begin();
        l.compute_root.set_constants(3, 0, &[job, 103]).unwrap();
        l.dispatch(1, 1, 1).unwrap();
        l.barrier();
        l.close().unwrap();
        l
    };
    let older = record(1);
    // Occupy at least every ID visible to the older recording. Keep
    // these views alive while the new publication and both lists run.
    let before = view_pool::stats();
    let fill = buffer(&vec![0; before.capacity * 64]);
    for i in 0..before.capacity {
        fill.buffer_texture_view_id(MTLPixelFormat::R32Uint, i as u64 * 256, 1, false)
            .unwrap();
    }
    f.srv(64, Some(&late), mip(1));
    assert!(view_pool::stats().chunks > before.chunks);
    let newer = record(0);

    // Submit in reverse recording order. The first succeeds. Reusing its
    // visibility proof for the second would let it access an invisible ID.
    write(&f.upload, &[64, 2, 0, 0, 64, 2, 0, 0]);
    write(&f.output, &EMPTY);
    q.try_submit(&[&newer.cb, &older.cb]).unwrap();
    q.wait_idle();
    let fault = q.take_submission_error().unwrap();
    assert!(fault.contains("texture SRV t64 space 3, table slot 68: indexed texture view is not visible to this recording"), "{fault}");
    let mut expected = EMPTY;
    expected[4..8].copy_from_slice(&[66f32.to_bits(), 1f32.to_bits(), 19, 103]);
    assert_eq!(read::<40>(&f.output), expected);
    eprintln!("two recordings of the same table retained different pool visibility");
}
