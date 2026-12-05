use super::*;
use d3d12_metal::metal::metalfx::{self, TemporalUpscaleParams, UpscaleBackend};
use objc2_metal::{MTLDevice, MTLGPUFamily};

// Keep every scaler allocation alive through the whole submission.
pub(super) struct Temporal {
    color: Resource,
    depth: Resource,
    motion: Resource,
    output: Resource,
}

impl Temporal {
    pub(super) fn new() -> Self {
        let tex = |fmt, n, flags| {
            Resource::new_committed_default(
                &image(fmt, [n, n, 1], flags),
                &HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                "separate temporal image",
            )
            .unwrap()
        };
        Self {
            color: tex(10, 64, RT),
            depth: tex(41, 64, RT),
            motion: tex(34, 64, RT),
            output: tex(10, 128, RT | UAV),
        }
    }

    pub(super) fn encode(&self, l: &mut CommandList, split: bool) -> Transfer {
        for (r, v) in [
            (&self.color, [0., 1., 0., 1.]),
            (&self.depth, [0.5; 4]),
            (&self.motion, [0.; 4]),
        ] {
            unsafe {
                l.clear_rtv(&TargetView::rtv(r, None).unwrap(), v, &[])
                    .unwrap()
            }
            l.barrier_list(&[transition(r, 4, 0x40)]);
        }
        let mut p = TemporalUpscaleParams::new(
            &self.output,
            &self.color,
            &self.depth,
            &self.motion,
            [64; 2],
            [128; 2],
        );
        p.reset = true;
        let prefix = l.cb.clone();
        assert_eq!(
            l.upscale_temporal_with_backend(&p).unwrap(),
            UpscaleBackend::TemporalMetalFx
        );
        assert_eq!(!std::ptr::eq(&*prefix, &*l.cb), split);
        snapshot(l, &self.output, 8)
    }

    pub(super) fn check(t: Transfer) {
        let bytes = t.read();
        let at = 8 * (64 * 128 + 64);
        let half = |i: usize| u16::from_le_bytes(bytes[at + i..at + i + 2].try_into().unwrap());
        assert!((0x3800..0x4000).contains(&half(2)));
        assert!(half(0) & 0x7fff < 0x3400 && half(4) & 0x7fff < 0x3400);
        metalfx::evict_temporal_scaler_context(0);
    }
}

// A whole depth copy followed by a real replacement on independent
// placements is flushed just before the scaler. Read back both planes of
// both allocations to verify that its own admission and ordering survived.
pub(super) struct Depth {
    src: Resource,
    copy: Resource,
    next: Resource,
}

impl Depth {
    pub(super) fn new() -> Self {
        use d3d12_metal::{metal::heap::Heap, types::HeapDesc};
        let small = image(19, [17, 13, 1], resource_flags::ALLOW_DEPTH_STENCIL);
        let large = image(20, [161, 153, 1], resource_flags::ALLOW_DEPTH_STENCIL);
        let heap = || {
            Arc::new(
                Heap::new(
                    &HeapDesc {
                        SizeInBytes: allocation_info(&large).unwrap().0,
                        Properties: HeapProperties {
                            Type: heap_type::DEFAULT,
                            ..Default::default()
                        },
                        Flags: 0x84,
                        ..Default::default()
                    },
                    "independent depth",
                )
                .unwrap(),
            )
        };
        let h = heap();
        let make = |h: &Arc<Heap>, d: &ResourceDesc| {
            Resource::new_placed_default(h, 0, d, "depth").unwrap()
        };
        Self {
            src: make(&h, &small),
            copy: make(&heap(), &small),
            next: make(&h, &large),
        }
    }

    pub(super) fn encode(&self, l: &mut CommandList) {
        self.encode_replacement(l, false);
    }

    pub(super) fn encode_replacement(&self, l: &mut CommandList, explicit: bool) {
        let clear = |l: &mut CommandList, r: &Resource, d, s| {
            let v = TargetView::dsv(r, Some(&[20, 3, 0, 0, 0, 0])).unwrap();
            unsafe { l.clear_dsv(&v, true, d, true, s, &[]).unwrap() }
        };
        clear(l, &self.src, 0.25, 17);
        l.barrier_list(&[transition(&self.src, 0x10, 0x800)]);
        l.copy_resource(&self.copy, &self.src).unwrap();
        if explicit {
            l.aliasing_barrier(Some(&self.src), Some(&self.next));
        }
        clear(l, &self.next, 0.75, 29);
    }

    pub(super) fn read(&self, l: &mut CommandList) -> [Transfer; 2] {
        [
            snapshot(l, &self.copy, 0x400),
            snapshot(l, &self.next, 0x10),
        ]
    }

    pub(super) fn check(&self, reads: [Transfer; 2]) {
        for (t, r, d, s) in [(0, &self.copy, 0.25f32, 17), (1, &self.next, 0.75f32, 29)] {
            let n = r.desc.Width as usize * r.desc.Height as usize;
            let mut expected = d.to_le_bytes().repeat(n);
            expected.extend(vec![s; n]);
            assert!(reads[t].read() == expected);
        }
    }
}

pub(super) fn supported() -> bool {
    let device = &d3d12_metal::metal::device().unwrap().dev;
    device.supportsFamily(MTLGPUFamily::Apple9)
        && !device.supportsFamily(MTLGPUFamily::Apple10)
        && metalfx::is_temporal_enabled()
}

// Both actual clears are adjacent in one continuation. Rejecting the second
// must also discard the first provisional transfer and both lease requests.
pub(super) fn run(q: &Queue) {
    if !supported() {
        eprintln!("skipping classic temporal split (unavailable)");
        return;
    }
    let rtv = Case::sized(q, 26, NEW, OLD);
    let uav = Case::new(q, 10);
    let fx = Temporal::new();
    // An ordinary opaque pass still cuts the window.
    let mut opaque = begin(&rtv.a);
    rtv.reader(&mut opaque);
    let _unused = fx.encode(&mut opaque, false);
    rtv.clear(&mut opaque);
    opaque.close().unwrap();
    decline(q, &opaque, MISSING);
    drop(opaque);
    let mut l = CommandList::new_for_queue(ListType::Direct).unwrap();
    l.begin(&uav.a).unwrap();
    rtv.reader(&mut l);
    uav.reader(&mut l);
    let depth = Depth::new();
    depth.encode(&mut l);
    let temporal = fx.encode(&mut l, true);
    let (_, color) = rtv.clear(&mut l);
    uav.clear(&mut l);
    let planes = depth.read(&mut l);
    let a = snapshot(&mut l, &rtv.new, 4);
    let b = snapshot(&mut l, &uav.new, 8);
    let c = snapshot(&mut l, &rtv.mirror, 8);
    let d = snapshot(&mut l, &uav.mirror, 8);
    l.close().unwrap();
    let before = WARNINGS.lock().unwrap().len();
    decline(q, &l, "matching final handles");
    publish(&uav.gpu, &uav.new);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(WARNINGS.lock().unwrap().len(), before + 2);
    assert!(a.read() == fill(&rtv.new, color));
    assert!(b.read() == fill(&uav.new, UINT));
    assert!(c.read() == input(&rtv.old));
    assert!(d.read() == input(&uav.old));
    depth.check(planes);
    Temporal::check(temporal);
    eprintln!("verified prefix reads, classic temporal result and both continuation clears");
}
