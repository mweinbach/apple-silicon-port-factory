use super::*;
use d3d12_metal::types::Rect;

const HANDLES: &str = "matching final handles";

pub(super) fn reject(q: &Queue, mut l: CommandList, reason: &str) {
    l.close().unwrap();
    decline(q, &l, reason);
}

// Keep the recorded pair unchanged. The final read must be an eligible
// whole view and the clear must still name the same live typed owner.
fn volatile(q: &Queue) {
    let f = Case::new(q, 10);
    let mut l = f.pair();
    let got = snapshot(&mut l, &f.new, 8);
    let out = snapshot(&mut l, &f.mirror, 8);
    l.close().unwrap();
    let src = heap::new(1, false, "valid copy source").unwrap();
    publish(&src, &f.new);
    let twin = placed(f.new.desc, Some(&f.new));
    publish(&f.gpu, &twin);
    decline(q, &l, HANDLES);
    drop(twin);
    decline(q, &l, HANDLES);

    let dst = f.gpu.cpu_base;
    // Raw bytes after a failed view lack managed creation provenance.
    unsafe {
        heap::failed_view(dst, true);
        std::ptr::copy_nonoverlapping(src.cpu_base as *const Entry, dst as *mut Entry, 1);
    }
    decline(q, &l, HANDLES);
    unsafe { heap::copy(dst, src.cpu_base, 1) };

    // A simultaneous output cannot share this physical placement.
    f.read.uav(1, &f.new);
    decline(q, &l, "overlapping placed allocations in one operation");
    f.read.uav(1, &f.mirror);
    // A final same-sized owner at the old slot cannot use the recording's
    // former dimensions to justify a transfer.
    let peer = placed(f.new.desc, Some(&f.new));
    f.read.srv(0, &peer);
    decline(q, &l, MISSING);
    peer.retire_native_access();
    decline(q, &l, "released before submission");
    drop(peer);
    // Even on the correct owner this view swaps the first two channels.
    unsafe {
        heap::write_srv(
            f.read.addr(0),
            Some(&f.old),
            Some(&desc(&[10, 4, 0x1681, 0, 0, 1])),
        )
        .unwrap();
    }
    decline(q, &l, MISSING);
    f.read.srv(0, &f.old);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert!(got.read() == fill(&f.new, UINT));
    assert!(out.read() == input(&f.old));
}

fn handles(q: &Queue) {
    let f = Case::new(q, 10);
    let cpu = heap::new(1, false, "staging").unwrap();
    let other = heap::new(1, true, "another bound heap").unwrap();
    let staging = cpu.cpu_base;
    let gpu = f.gpu.gpu_base;
    publish(&cpu, &f.old);
    let capture = |src, dst| heap::ResolvedClear::capture(src, dst, &f.new, "negative");
    assert!(capture(staging, gpu).is_none());
    for h in [&cpu, &f.gpu, &other] {
        publish(h, &f.new);
    }
    let stride = u64::from(f.gpu.descriptor_size());
    for (src, dst, bound, why) in [
        (staging, gpu, other.gpu_base, HANDLES),
        (staging, gpu + 1, gpu, HANDLES),
        (staging, gpu + stride, gpu, HANDLES),
        (staging, 0, gpu, MISSING),
        (f.gpu.cpu_base, gpu, gpu, MISSING),
    ] {
        let mut l = begin(&f.a);
        f.reader(&mut l);
        l.set_descriptor_heaps(bound, 0);
        l.clear_uav_resolved(&f.new, capture(src, dst).unwrap(), UINT, &[])
            .unwrap();
        reject(q, l, why);
    }
    let mut l = begin(&f.a);
    f.reader(&mut l);
    l.set_descriptor_heaps(gpu, 0);
    l.clear_uav(&f.new, Some(&desc(&[10, 4])), UINT, &[])
        .unwrap();
    reject(q, l, MISSING);
}

fn requests(q: &Queue) {
    let f = Case::new(q, 10);
    publish(&f.gpu, &f.new);
    let full = Rect {
        left: 0,
        top: 0,
        right: NEW[0] as i32,
        bottom: NEW[1] as i32,
    };
    let pred = buffer_with_flags(&[1, 0], 0);
    for (value, rect, conditional) in [
        (UINT, Some(Rect { left: 1, ..full }), false),
        (UINT, Some(full), false),
        (UINT, None, true),
        (ClearValue::Float([1.; 4]), None, false),
        (ClearValue::Uint([0x8000; 4]), None, false),
        (ClearValue::Uint([1; 4]), None, false),
        (ClearValue::Uint([0x7e01; 4]), None, false),
    ] {
        let mut l = begin(&f.a);
        f.reader(&mut l);
        if conditional {
            l.set_predication_buffer(IndirectBuffer::new(&pred, 0).unwrap(), 0)
                .unwrap();
        }
        l.set_descriptor_heaps(f.gpu.gpu_base, 0);
        l.clear_uav_resolved(&f.new, f.view(), value, rect.as_slice())
            .unwrap();
        reject(q, l, MISSING);
    }
    let r = Case::new(q, 26);
    let mut l = begin(&r.a);
    r.reader(&mut l);
    let v = TargetView::rtv(&r.new, None).unwrap();
    unsafe { l.clear_rtv(&v, COLOR, &[Rect { top: 1, ..full }]).unwrap() };
    reject(q, l, MISSING);
}

fn order(q: &Queue) {
    let f = Case::new(q, 10);
    publish(&f.gpu, &f.new);
    let mut a = begin(&f.a);
    f.reader(&mut a);
    a.close().unwrap();
    let mut b = begin(&f.a);
    f.clear(&mut b);
    b.close().unwrap();
    reject_batch(q, &a, &b, MISSING);

    let mut l = begin(&f.a);
    f.read.run(&mut l, OLD);
    f.clear(&mut l);
    reject(q, l, MISSING);

    let args = buffer_with_flags(&[OLD[0], OLD[1], 1, 0], 0);
    let count = buffer_with_flags(&[1], 0);
    for (stride, counted) in [(16, false), (12, true)] {
        let mut l = begin(&f.a);
        f.read.bind(&mut l);
        let sig = IndirectLayout::new(stride, &[(arg::DISPATCH, [0; 3])]).unwrap();
        l.execute_indirect_buffers(
            &sig,
            1,
            IndirectBuffer::new(&args, 0).unwrap(),
            None,
            counted.then(|| IndirectBuffer::new(&count, 0).unwrap()),
        )
        .unwrap();
        f.clear(&mut l);
        reject(q, l, MISSING);
    }

    let mut l = begin(&f.a);
    f.reader(&mut l);
    l.aliasing_barrier(Some(&f.old), Some(&f.mirror));
    f.clear(&mut l);
    reject(q, l, MISSING);

    let mut l = begin(&f.a);
    f.reader(&mut l);
    let _again = snapshot(&mut l, &f.old, 0x40);
    f.clear(&mut l);
    reject(q, l, MISSING);

    let mut l = begin(&f.a);
    f.clear(&mut l);
    l.aliasing_barrier(Some(&f.new), Some(&f.old));
    f.reader(&mut l);
    f.clear(&mut l);
    reject(q, l, MISSING);
}

pub(super) fn run(q: &Queue) {
    volatile(q);
    handles(q);
    requests(q);
    order(q);
}

#[test]
#[ignore = "requires Metal 4, the reference converter and PORT_SHADER_COMPILER=prefer-native"]
fn mixed_requires_barrier() {
    assert_eq!(env::var("PORT_SHADER_COMPILER").unwrap(), "prefer-native");
    let q = Queue::new(ListType::Direct, "mixed compiler").unwrap();
    for fmt in [10, 26] {
        let f = Case::new(&q, fmt);
        if fmt == 10 {
            publish(&f.gpu, &f.new);
        }
        reject(&q, f.pair(), MISSING);
    }
}
