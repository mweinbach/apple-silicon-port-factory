//! Reuse requires a real later write on the non-equivalent overlapping owner.
use super::*;
use d3d12_metal::{
    metal::clear::ClearValue,
    types::{heap_type, Rect},
};

// A submitted clear of the incoming owner rules out the fresh case.
// A later verified full store to the non-equivalent old image invalidates
// that clear. Its Metal feedback can arrive after the queue timeline.
fn prior_store(q: &Queue) {
    let f = Pair::new(q);
    let seed = Pair::new(q);
    define(q, &f);
    let mut pending = f.pair();
    pending.close().unwrap();
    decline(q, &pending, "prior accepted use");

    let write = Dispatch::new(
        UPDATE,
        &[&seed.old[0], &seed.old[1]],
        &[&seed.mid[0], &f.old[1]],
        None,
    );
    let mut old = begin(&f.a);
    seed.first.run(&mut old, GRID);
    old.aliasing_barrier(None, Some(&f.old[1]));
    old.barrier_list(&[
        transition(&f.old[1], 0x40, 4),
        transition(&seed.mid[0], 8, 0x40),
    ]);
    old.discard_resource(&f.old[1], None);
    old.barrier_list(&[
        transition(&f.old[1], 4, 8),
        transition(&seed.mid[0], 0x40, 8),
    ]);
    write.run(&mut old, GRID);
    old.barrier_list(&[transition(&f.old[1], 8, 0x40)]);
    old.close().unwrap();
    // Recording and closing do not make a write real.
    decline(q, &pending, "prior accepted use");
    q.try_submit(&[&old.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    let mut l = f.pair();
    l.barrier_list(&f.dst.each_ref().map(|r| transition(r, 8, 0x800)));
    let [c, w] = f.dst.each_ref().map(|r| Transfer::download(&mut l, r));
    l.close().unwrap();
    accept(q, &l, "unconditional direct store");
    check(&c, &w, 0);
}

fn accept(q: &Queue, l: &CommandList, proof: &str) {
    let before = q.last_submitted();
    let count = WARNINGS.lock().unwrap().len();
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while let Err(e) = q.try_submit(&[&l.cb]) {
        assert!(
            e.contains("no confirmed ordered invalidation") && std::time::Instant::now() < limit,
            "{e}"
        );
        assert_eq!(q.last_submitted(), before);
        assert_eq!(WARNINGS.lock().unwrap().len(), count);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    let warnings = WARNINGS.lock().unwrap();
    let got: Vec<_> = warnings[count..]
        .iter()
        .filter(|s| s.contains("compatibility placed image reuse"))
        .collect();
    assert_eq!(got.len(), 1);
    assert!(got[0].contains(proof), "{got:?}");
}

fn define(q: &Queue, f: &Pair) {
    let mut l = begin(&f.a);
    unsafe {
        l.clear_rtv(&TargetView::rtv(&f.dst[1], None).unwrap(), [0.25; 4], &[])
            .unwrap();
    }
    execute(q, l);
}

fn consume(q: &Queue, f: &Pair, proof: Option<&str>) {
    let mut l = f.pair();
    l.barrier_list(&f.dst.each_ref().map(|r| transition(r, 8, 0x800)));
    let [c, w] = f.dst.each_ref().map(|r| Transfer::download(&mut l, r));
    l.close().unwrap();
    if let Some(proof) = proof {
        accept(q, &l, proof);
        assert_eq!(c.read(), pixels(NEW, color));
        assert_eq!(w.read(), pixels(NEW, |_, _| [0, 0x3c]));
    } else {
        decline(q, &l, "no confirmed ordered invalidation");
    }
}

fn activate(f: &Pair, named: bool) -> CommandList {
    let mut l = begin(&f.a);
    l.aliasing_barrier(named.then_some(&*f.dst[1]), Some(&f.old[1]));
    l.barrier_list(&[transition(&f.old[1], 0x40, 4)]);
    l.discard_resource(&f.old[1], None);
    l
}

// Append an independent positive control as the last recorded clear.
// Consuming it proves the feedback handler has processed every earlier
// observation. A late callback cannot turn a negative into a false pass.
fn last_clear(q: &Queue, l: &mut CommandList) -> Pair {
    let f = Pair::new(q);
    define(q, &f);
    let old = &f.old[1];
    l.aliasing_barrier(None, Some(old));
    l.barrier_list(&[transition(old, 0x40, 4)]);
    l.discard_resource(old, None);
    l.barrier_list(&[transition(old, 4, 8)]);
    l.clear_uav(old, None, ClearValue::Float([1.; 4]), &[])
        .unwrap();
    l.barrier_list(&[transition(old, 8, 0x40)]);
    f
}

fn write_one(f: &Pair) -> CommandList {
    let mut l = activate(f, false);
    let old = &f.old[1];
    l.barrier_list(&[transition(old, 4, 8)]);
    l.clear_uav(old, None, ClearValue::Float([1.; 4]), &[])
        .unwrap();
    l.barrier_list(&[transition(old, 8, 0x40)]);
    l
}

fn publication(q: &Queue) {
    let other = Queue::new(ListType::Direct, "foreign clear queue").unwrap();
    let f = Pair::new(q);
    define(&other, &f);
    let mut write = write_one(&f);
    let control = last_clear(q, &mut write);
    execute(q, write);
    consume(q, &control, Some("encoded whole UAV clear"));
    consume(q, &f, None);

    let f = Pair::new(q);
    define(q, &f);
    let mut write = write_one(&f);
    let control = last_clear(q, &mut write);
    write.close().unwrap();
    let mut tail = begin(&f.a);
    let _forbidden = Transfer::download(&mut tail, &f.dst[1]);
    tail.close().unwrap();
    let before = q.last_submitted();
    let err = q.try_submit(&[&write.cb, &tail.cb]).unwrap_err();
    assert!(err.contains(MISSING), "{err}");
    assert_eq!(q.last_submitted(), before);
    consume(q, &f, None);

    // Accepted, but still blocked on a real queue wait. No feedback yet.
    let mut transfer = f.pair();
    transfer.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&write.cb]);
    let early = q.try_submit(&[&transfer.cb]);
    gate.signal_cpu(1);
    accepted.unwrap();
    assert!(early
        .unwrap_err()
        .contains("no confirmed ordered invalidation"));
    consume(q, &control, Some("encoded whole UAV clear"));

    // Both exact generations underpin a renewal. Neither endpoint may
    // be admitted on another queue before execution and diagnosis.
    let mut endpoints = begin(&f.a);
    endpoints.aliasing_barrier(None, Some(&f.old[1]));
    endpoints.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&transfer.cb]);
    let blocked = other.try_submit(&[&endpoints.cb]);
    gate.signal_cpu(1);
    accepted.unwrap();
    assert!(blocked
        .unwrap_err()
        .contains("reserved by an unordered submission"));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    other.try_submit(&[&endpoints.cb]).unwrap();
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
}

fn clears(q: &Queue) {
    let predicate = shared(256, heap_type::UPLOAD);
    for which in [
        "rtv",
        "uav",
        "rect",
        "predicated",
        "replaced",
        "named",
        "later",
    ] {
        eprintln!("old clear {which}");
        let f = Pair::new(q);
        define(q, &f);
        let mut l = activate(&f, which == "named");
        let old = &f.old[1];
        let rtv = TargetView::rtv(old, None).unwrap();
        match which {
            "rtv" | "replaced" => {
                unsafe {
                    l.clear_rtv(&rtv, [1.; 4], &[]).unwrap();
                }
                if which == "replaced" {
                    // Only the replacement survives to actual encoding.
                    l.set_predication(Some((predicate.gpu_va, 0)));
                    unsafe {
                        l.clear_rtv(&rtv, [0.5; 4], &[]).unwrap();
                    }
                    l.set_predication(None);
                }
                l.barrier_list(&[transition(old, 4, 0x40)]);
            }
            _ => {
                l.barrier_list(&[transition(old, 4, 8)]);
                let partial = [Rect {
                    left: 0,
                    top: 0,
                    right: 1,
                    bottom: 1,
                }];
                if which == "predicated" {
                    l.set_predication(Some((predicate.gpu_va, 0)));
                }
                l.clear_uav(
                    old,
                    None,
                    ClearValue::Float([1.; 4]),
                    if which == "rect" { &partial } else { &[] },
                )
                .unwrap();
                l.set_predication(None);
                l.barrier_list(&[transition(old, 8, 0x40)]);
            }
        }
        let control = last_clear(q, &mut l);
        execute(q, l);
        consume(q, &control, Some("encoded whole UAV clear"));
        if which == "later" {
            let mut l = begin(&f.a);
            l.aliasing_barrier(None, Some(&f.dst[1]));
            execute(q, l);
        }
        consume(
            q,
            &f,
            match which {
                "rtv" => Some("encoded whole RTV clear"),
                "uav" => Some("encoded whole UAV clear"),
                _ => None,
            },
        );
    }
}

fn handle_clears(q: &Queue) {
    for which in [
        "exact",
        "same default view",
        "late match",
        "late mismatch",
        "untracked cpu",
        "visible cpu",
        "foreign gpu",
        "unaligned",
        "released",
    ] {
        eprintln!("clear handles {which}");
        let f = Pair::new(q);
        define(q, &f);
        let mut l = activate(&f, false);
        let old = &f.old[1];
        let cpu = heap::new(1, which == "visible cpu", "clear CPU").unwrap();
        let gpu = heap::new(2, true, "clear GPU").unwrap();
        let slot = gpu.cpu_base + gpu.descriptor_size() as usize;
        let handle = gpu.gpu_base + gpu.descriptor_size() as u64 + u64::from(which == "unaligned");
        let mut desc = [0u8; 40];
        desc[0..4].copy_from_slice(&54u32.to_le_bytes());
        desc[4..8].copy_from_slice(&4u32.to_le_bytes());
        unsafe {
            heap::write_uav(cpu.cpu_base, Some(old), None, Some(&desc)).unwrap();
            heap::copy(slot, cpu.cpu_base, 1);
            if which == "late match" {
                heap::write_uav(slot, Some(&f.mid[1]), None, Some(&desc)).unwrap();
            }
        }
        let view = heap::ResolvedClear::capture(
            if which == "untracked cpu" {
                0
            } else {
                cpu.cpu_base
            },
            handle,
            old,
            "test",
        )
        .unwrap();
        // D3D consumes the staging handle at the call, before deferred encoding.
        unsafe {
            heap::write_uav(cpu.cpu_base, Some(&f.mid[1]), None, Some(&desc)).unwrap();
        }
        drop(cpu);
        l.set_descriptor_heaps(
            if which == "foreign gpu" {
                f.first.h.gpu_base
            } else {
                gpu.gpu_base
            },
            0,
        );
        l.barrier_list(&[transition(old, 4, 8)]);
        l.clear_uav_resolved(old, view, ClearValue::Uint([0x3c00; 4]), &[])
            .unwrap();
        l.barrier_list(&[transition(old, 8, 0x40)]);
        let control = last_clear(q, &mut l);
        l.close().unwrap();
        if which == "same default view" {
            unsafe {
                heap::write_uav(slot, Some(old), None, None).unwrap();
            }
        }
        if which.starts_with("late") {
            let r = if which == "late match" {
                old
            } else {
                &f.mid[1]
            };
            unsafe {
                heap::write_uav(slot, Some(r), None, Some(&desc)).unwrap();
            }
        }
        let _keep = (which != "released").then_some(gpu);
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        consume(q, &control, Some("encoded whole UAV clear"));
        consume(
            q,
            &f,
            matches!(which, "exact" | "same default view" | "late match")
                .then_some("encoded whole UAV clear"),
        );
    }
}

// On Apple family 9 this records a native prefix, two classic temporal
// passes and two native continuations. Put an independently required
// clear in each native part, plus ordinary lists on either side.
fn split_recording(q: &Queue) {
    use d3d12_metal::metal::metalfx::{self, TemporalUpscaleParams, UpscaleBackend};
    use objc2_metal::{MTLDevice, MTLGPUFamily};
    let device = &d3d12_metal::metal::device().unwrap().dev;
    if !device.supportsFamily(MTLGPUFamily::Apple9)
        || device.supportsFamily(MTLGPUFamily::Apple10)
        || !metalfx::is_temporal_enabled()
        || !metalfx::is_temporal_available()
    {
        eprintln!("skipping split recording (requires the classic temporal queue)");
        return;
    }

    let alloc = || CommandAllocator::new(ListType::Direct).unwrap();
    let (a, b, c) = (alloc(), alloc(), alloc());
    let mut first = begin(&a);
    let before = last_clear(q, &mut first);
    first.close().unwrap();
    let mut split = CommandList::new_for_queue(ListType::Direct).unwrap();
    split.begin(&b).unwrap();
    let tex = |fmt, n, flags| {
        Resource::new_committed_default(
            &image(fmt, [n, n, 1], flags),
            &d3d12_metal::types::HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            "temporal input",
        )
        .unwrap()
    };
    let color = tex(10, 64, RT);
    let depth = tex(41, 64, RT);
    let motion = tex(34, 64, RT);
    let output = tex(10, 128, RT | UAV);
    for (r, value) in [
        (&color, [0., 1., 0., 1.]),
        (&depth, [0.5; 4]),
        (&motion, [0.; 4]),
    ] {
        unsafe {
            split
                .clear_rtv(&TargetView::rtv(r, None).unwrap(), value, &[])
                .unwrap();
        }
        split.barrier_list(&[transition(r, 4, 0x40)]);
    }
    let mut targets = vec![last_clear(q, &mut split)];
    let mut reads = Vec::new();
    let mut params =
        TemporalUpscaleParams::new(&output, &color, &depth, &motion, [64, 64], [128, 128]);
    params.reset = true;
    for pass in 0..2 {
        if pass == 1 {
            // Distinguish both outputs even if a continuation were to
            // read the first pass again.
            split.barrier_list(&[transition(&color, 0x40, 4)]);
            unsafe {
                split
                    .clear_rtv(
                        &TargetView::rtv(&color, None).unwrap(),
                        [1., 0., 0., 1.],
                        &[],
                    )
                    .unwrap();
            }
            split.barrier_list(&[transition(&color, 4, 0x40)]);
        }
        assert_eq!(
            split.upscale_temporal_with_backend(&params).unwrap(),
            UpscaleBackend::TemporalMetalFx
        );
        split.barrier_list(&[transition(&output, 8, 0x800)]);
        reads.push(Transfer::download(&mut split, &output));
        split.barrier_list(&[transition(&output, 0x800, 8)]);
        targets.push(last_clear(q, &mut split));
    }
    split.close().unwrap();
    let mut last = begin(&c);
    let after = last_clear(q, &mut last);
    last.close().unwrap();
    q.try_submit(&[&first.cb, &split.cb, &last.cb]).unwrap();
    drop((first, split, last));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    for (read, channel) in reads.into_iter().zip([1, 0]) {
        let data = read.read();
        let center = 8 * (64 * 128 + 64);
        let component = |i: usize| {
            let at = center + 2 * i;
            u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
        };
        // Finite binary16, expected channel between 0.5 and 2.
        assert!((0x3800..0x4000).contains(&component(channel)));
        assert!((component(1 - channel) & 0x7fff) < 0x3400);
    }
    for f in [&before, &after] {
        consume(q, f, Some("encoded whole UAV clear"));
    }
    for f in &targets {
        consume(q, f, Some("encoded whole UAV clear"));
    }
    metalfx::evict_temporal_scaler_context(params.context_id);
    eprintln!("verified both temporal outputs and five independent clear histories");
}

pub(super) fn run(q: &Queue) {
    prior_store(q);
    publication(q);
    clears(q);
    handle_clears(q);
    split_recording(q);
}
