//! The same dispatch can need either, both or neither proof. Each control
//! is copied into GPU-only storage ahead of the shader on the same list.
use super::*;

pub(super) fn run(q: &Queue) {
    let f = Fixture::with_shader(INDEPENDENT);
    let Some(NativeBindings::Dxil(rows)) = &f.pso.shader.native_bindings else {
        panic!("expected DXIL")
    };
    let guards = inactive::contract(rows).unwrap();
    assert_eq!(guards.len(), 2);
    assert!(guards
        .iter()
        .any(|g| g.word == 5 && g.predicate == inactive::Predicate::FloatZero));
    assert!(guards
        .iter()
        .any(|g| g.word == 3 && g.predicate == inactive::Predicate::Zero));

    let dst = f.destination_cb();
    let record = || f.record_with_copy(false, Some(&dst));
    let active = 0.125f32.to_bits();
    for (array, stride, count, weight, expected) in [
        (false, 12, 0, 0, 10),
        (false, 12, 0, 0x8000_0000, 10),
        (false, 8, 2, 0, 83),
        (true, 12, 0, active, 19),
        (true, 8, 2, active, 92),
    ] {
        let list = record();
        f.texture(array);
        f.structured(stride);
        f.words(0, 2, count, weight);
        f.expect(q, &list, [expected, expected + 1]);
    }

    // A failed early check can leave another required report empty. Preserve
    // the actual fault, with no partial writes. Even subnormals that might
    // compare equal on this device lie outside the signed-zero proof.
    f.texture(false);
    f.structured(12);
    for bits in [
        active,
        0xbf80_0000,
        1,
        0x807f_ffff,
        0x7f80_0000,
        0xff80_0000,
        0x7fc0_1234,
    ] {
        let list = record();
        f.words(0, 2, 0, bits);
        fault(q, &f, list, 20, bits);
    }
    // The previous failures all addressed constant slice zero. The same
    // one-layer resource is legal when the application actually supplies a
    // one-layer array view. No data copy or change to the shader is needed.
    let array = desc(&[42, 5, 0x1688, 0, 0, 1, 0, 1]);
    unsafe { heap::write_srv(f.slot(1), Some(&f.one), Some(&array)).unwrap() };
    f.words(0, 2, 0, active);
    f.expect(q, &record(), [19, 20]);
    f.texture(false);
    // Thread zero skips the integer branch. Another invocation still vetoes
    // the dispatch after the signed-zero check passes.
    let list = record();
    f.words(1, 2, 1, 0x8000_0000);
    fault(q, &f, list, 12, 1);
    f.words(2, 2, 1, 0);
    f.expect(q, &record(), [GUARD; 2]);

    // The initial alias refusal must not leave either group disabled on retry.
    f.output(&f.terms);
    let list = record();
    rejected(q, &list, "overlap");
    f.output(&f.out);
    f.texture(true);
    f.structured(8);
    f.words(0, 2, 1, active);
    f.expect(q, &list, [50, 51]);

    // The indirect root has no private records. Ordinary compatible views
    // work and a mismatched view cannot borrow direct-dispatch evidence.
    f.bind_cb(&f.cb);
    let list = f.record(true);
    f.texture(false);
    f.words(0, 2, 0, 0);
    rejected(q, &list, "incompatible live view");
    f.texture(true);
    f.words(0, 2, 1, active);
    f.expect(q, &list, [50, 51]);
    eprintln!("verified independent integer and signed-zero SRV controls");
}

fn fault(q: &Queue, f: &Fixture, list: CommandList, byte: u32, bits: u32) {
    let slots = f.slots();
    let words = read::<128>(&f.cb);
    write(&f.out, &[GUARD; 4]);
    let mut list = list;
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut list, 0);
    let (tx, rx) = std::sync::mpsc::channel();
    let end = Fence::new(0).unwrap();
    q.try_submit_prepared_with_native_fault(batch, move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    q.signal(&end, 1);
    assert!(end.wait_cpu(1, 30000));
    let e = rx
        .try_recv()
        .expect("predicate fault must precede the fence");
    assert!(
        e.contains("rejected active SRV") && e.contains(&format!("byte {byte} was {bits:#010x}")),
        "{e}"
    );
    assert_eq!(read::<4>(&f.out), [GUARD; 4]);
    assert_eq!(read::<128>(&f.cb), words);
    assert_eq!(f.slots(), slots);
}
