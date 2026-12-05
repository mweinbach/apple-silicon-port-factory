//! Raw addresses, multiple roots in one recording, late failure in an
//! overflow batch, and preparation that outlives the original list state.
use super::*;

#[path = "batches/placed.rs"]
mod placed;

pub(super) fn run(q: &Queue) {
    let rs = signature(
        vec![
            root(RootDescriptorKind::Srv, 0),
            root(RootDescriptorKind::Uav, 0),
        ],
        vec![],
    );
    let p = Arc::new(
        ComputePipeline::new(
            rs.clone(),
            include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/guard.dxil"),
            "native roots",
        )
        .unwrap(),
    );
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let src = buffer(&[1, 3, 0, 5, 0, 7, 0, 0]);
    let out = buffer(&[GUARD; 32]);
    let bind = |list: &mut CommandList| {
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_descriptor(0, src.gpu_va).unwrap();
        list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
    };
    let denied = buffer_with_flags(&[0; 8], resource_flags::DENY_SHADER_RESOURCE);
    for (va, why) in [
        (denied.gpu_va, "DENY_SHADER_RESOURCE"),
        (0, "null"),
        (src.gpu_va + 1, "misaligned"),
        (src.gpu_va + src.desc.Width - 2, "misaligned"),
    ] {
        let mut bad = CommandList::new(ListType::Direct).unwrap();
        bind(&mut bad);
        bad.compute_root.set_descriptor(0, va).unwrap();
        bad.dispatch(1, 1, 1).unwrap();
        bad.close().unwrap();
        rejected(q, &bad, why);
    }
    let mut first = CommandList::new(ListType::Direct).unwrap();
    first.begin(&alloc).unwrap();
    first.set_compute_pipeline(p.clone());
    assert!(first
        .dispatch(1, 1, 1)
        .unwrap_err()
        .contains("root signature"));
    first.compute_root.set_root_signature(rs.clone()).unwrap();
    first.compute_root.set_descriptor(0, src.gpu_va).unwrap();
    first.compute_root.set_descriptor(1, out.gpu_va).unwrap();
    first.dispatch(1, 1, 1).unwrap();
    first
        .compute_root
        .set_descriptor(1, out.gpu_va + 64)
        .unwrap();
    first.dispatch(1, 1, 1).unwrap();
    first.close().unwrap();
    assert!(q
        .try_submit(&[&first.cb, &first.cb])
        .unwrap_err()
        .contains("repeated"));

    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut first, 0);
    for i in 1..=8 {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        bind(&mut list);
        if i == 8 {
            list.compute_root.set_descriptor(0, 0).unwrap();
        }
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        q.prepare_list(&mut batch, &mut list, i);
    }
    let error = q.try_submit_prepared(batch).unwrap_err();
    assert!(
        error.contains("command buffer 8") && error.contains("null"),
        "{error}"
    );
    q.wait_idle();
    assert_eq!(read::<32>(&out), [GUARD; 32]);

    // The first reservation rolled back. Its prepared encoding and both
    // snapshots must survive a new begin on the original list.
    let mut retry = q.begin_prepare(0);
    q.prepare_list(&mut retry, &mut first, 0);
    bind(&mut first);
    first.compute_root.set_descriptor(0, 0).unwrap();
    first.dispatch(1, 1, 1).unwrap();
    first.close().unwrap();
    q.try_submit_prepared(retry).unwrap();
    q.wait_idle();
    let expected = [
        1, GUARD, 1, 25, 0, GUARD, 1, 49, 0, GUARD, 1, 0, 0, GUARD, 0, GUARD,
    ];
    assert_eq!(read::<32>(&out).as_slice(), expected.repeat(2));
    rejected(q, &first, "null");

    placed::roots(q, &p, &rs, &src, expected);

    // The count does not bound the argument reads of the GPU expander.
    let args = buffer(&[1, 1, 1]);
    let count = buffer(&[1]);
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
    bind(&mut first);
    first
        .execute_indirect(&layout, 2, args.gpu_va, None, Some(count.gpu_va))
        .unwrap();
    first.close().unwrap();
    let error = q.try_submit(&[&first.cb]).unwrap_err();
    assert!(
        error.contains("indirect arguments") && error.contains("outside"),
        "{error}"
    );

    // Both the caller's indirect buffers and the internally uploaded direct
    // arguments must stay live through a wait, including their predicate.
    write(&out, &[GUARD; 32]);
    let pred = buffer(&[1, 0]);
    bind(&mut first);
    first
        .execute_indirect(&layout, 1, args.gpu_va, None, Some(count.gpu_va))
        .unwrap();
    first
        .compute_root
        .set_descriptor(1, out.gpu_va + 64)
        .unwrap();
    first.set_predication(Some((pred.gpu_va, 0)));
    first.dispatch(1, 1, 1).unwrap();
    first.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let result = q.try_submit(&[&first.cb]);
    drop((args, count, pred));
    gate.signal_cpu(1);
    result.unwrap();
    q.wait_idle();
    assert_eq!(read::<32>(&out).as_slice(), expected.repeat(2));
}
