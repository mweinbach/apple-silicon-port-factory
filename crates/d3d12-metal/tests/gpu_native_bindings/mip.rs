//! A moving view-relative level, checked against descriptors at submission
//! and the actual root CBV at execution, in all three native cache modes.
use super::*;
use descriptor::{resource_heap, sampler_heap};
use dxil_metal::{
    native::NativeBindings,
    native_dxil::mip::{self, Level},
};
use views::SamplerDesc;

const CBV: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/mip.dxil");
const FIXED: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/mip_fixed.dxil");
const LOOP: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/mip_loop.dxil");
const LEVELS: usize = 5;
const SLICES: usize = 4;
const STRIDE: usize = 8 * 64; // words per subresource, 256-byte rows
const WORDS: usize = STRIDE * LEVELS * SLICES;

fn image_desc() -> ResourceDesc {
    ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 16,
        Height: 8,
        DepthOrArraySize: SLICES as u16,
        MipLevels: LEVELS as u16,
        Format: 2,
        SampleCount: 1,
        Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn image() -> Resource {
    Resource::new_committed_default(
        &image_desc(),
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "array with distinct mips and slices",
    )
    .unwrap()
}

fn regions() -> impl Iterator<Item = (usize, PlacedFootprint)> {
    (0..SLICES * LEVELS).map(|i| {
        let m = i % LEVELS;
        (
            i,
            PlacedFootprint {
                offset: (i * STRIDE * 4) as u64,
                ..footprint((16 >> m).max(1), (8 >> m).max(1))
            },
        )
    })
}

fn preimage() -> Vec<u32> {
    let mut words = vec![GUARD; WORDS];
    for (i, fp) in regions() {
        for y in 0..fp.height as usize {
            for x in 0..fp.width as usize {
                let red = (i / LEVELS * 1000 + i % LEVELS * 100 + y * 16 + x) as f32;
                let start = i * STRIDE + 64 * y + 4 * x;
                words[start..start + 4]
                    .copy_from_slice(&[red, red + 5., red + 10., red + 15.].map(f32::to_bits));
            }
        }
    }
    words
}

fn linear() -> SamplerDesc {
    SamplerDesc {
        filter: 0x15,
        address: [3; 3],
        max_anisotropy: 1,
        comparison: 1,
        max_lod: f32::MAX,
        ..Default::default()
    }
}

struct Fixture {
    rs: Arc<RootSignature>,
    pso: Arc<ComputePipeline>,
    fixed: bool,
    heap: DescriptorHeap,
    sampler: DescriptorHeap,
    texture: Resource,
    cb: Resource,
    upload: Resource,
    readback: Resource,
    indirect: Resource,
    alloc: CommandAllocator,
}

impl Fixture {
    fn new(shader: &[u8], fixed: bool) -> Self {
        let mut params = vec![
            Param::Descriptor(
                RootDescriptorKind::Cbv,
                RootDescriptor {
                    shader_register: 1,
                    register_space: 0,
                    flags: 2, // DATA_VOLATILE
                },
            ),
            Param::DescriptorTable(vec![
                range(Class::Srv, 2, 0, 1, 1),
                range(Class::Uav, 1, 0, 1, 3),
            ]),
        ];
        let samplers = if fixed {
            vec![StaticSampler {
                shader_register: 3,
                address_u: 3,
                address_v: 3,
                address_w: 3,
                ..Default::default()
            }]
        } else {
            params.push(Param::DescriptorTable(vec![range(
                Class::Sampler,
                3,
                0,
                1,
                0,
            )]));
            vec![]
        };
        let rs = signature(params, samplers);
        let pso = Arc::new(
            ComputePipeline::new_with_all_opts(rs.clone(), shader, "explicit mip", true, false)
                .unwrap(),
        );
        let Some(NativeBindings::Dxil(rows)) = &pso.shader.native_bindings else {
            panic!("expected native DXIL")
        };
        let (_, g) = mip::contract(rows).unwrap().unwrap();
        assert_eq!(
            g.level,
            if fixed {
                Level::Fixed(1)
            } else {
                Level::RootCbv { offset: 0, word: 6 }
            }
        );
        let f = Self {
            rs,
            pso,
            fixed,
            heap: resource_heap::new(4, true, "late mip slots").unwrap(),
            sampler: sampler_heap::new(1, true, "late sampler").unwrap(),
            texture: image(),
            cb: buffer_with_flags(&[GUARD; 128], 0),
            upload: buffer(&preimage()),
            readback: buffer(&[GUARD; WORDS]),
            indirect: buffer(&[1, 1, 1]),
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
        };
        f.sample(linear());
        f.source(0.);
        f.target(3);
        f
    }

    fn slot(&self, index: usize) -> usize {
        self.heap.cpu_base + self.heap.descriptor_size() as usize * index
    }

    fn sample(&self, d: SamplerDesc) {
        unsafe { sampler_heap::write(self.sampler.cpu_base, &d).unwrap() };
    }

    fn source(&self, clamp: f32) {
        // B, G, R, ONE, with both a nonzero MostDetailedMip and first slice.
        let d = desc(&[2, 5, 0x1a0a, 0, 1, 4, 1, 2, 0, clamp.to_bits()]);
        unsafe { resource_heap::write_srv(self.slot(1), Some(&self.texture), Some(&d)).unwrap() };
    }

    fn target(&self, mip: u32) {
        self.target_on(&self.texture, mip);
    }

    fn target_on(&self, image: &Resource, mip: u32) {
        let d = desc(&[2, 5, mip, 1, 2, 0]);
        unsafe { resource_heap::write_uav(self.slot(3), Some(image), None, Some(&d)).unwrap() };
    }

    fn level(&self, x: f32) {
        self.params(x, 2.);
    }

    fn params(&self, x: f32, iterations: f32) {
        let mut words = [GUARD; 128];
        words[64 + 6] = x.to_bits();
        words[64 + 7] = iterations.to_bits();
        write(&self.cb, &words);
    }

    fn record(&self, indirect: bool) -> CommandList {
        self.record_with(indirect, CommandList::barrier)
    }

    fn record_with(&self, indirect: bool, order: impl Fn(&mut CommandList)) -> CommandList {
        write(&self.readback, &[GUARD; WORDS]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        for (i, fp) in regions() {
            l.copy_texture_region(
                CopyLoc::Subresource(&self.texture, i as u32),
                [0; 3],
                CopyLoc::Footprint(&self.upload, fp),
                None,
            )
            .unwrap();
        }
        order(&mut l);
        l.set_compute_pipeline(self.pso.clone());
        l.set_descriptor_heaps(self.heap.gpu_base, self.sampler.gpu_base);
        l.compute_root.set_root_signature(self.rs.clone()).unwrap();
        l.compute_root
            .set_descriptor(0, self.cb.gpu_va + 256)
            .unwrap();
        l.compute_root.set_table(1, self.heap.gpu_base).unwrap();
        if !self.fixed {
            l.compute_root.set_table(2, self.sampler.gpu_base).unwrap();
        }
        if indirect {
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            l.execute_indirect(&layout, 1, self.indirect.gpu_va, None, None)
                .unwrap();
        } else {
            l.dispatch(1, 1, 1).unwrap();
        }
        order(&mut l);
        for (i, fp) in regions() {
            l.copy_texture_region(
                CopyLoc::Footprint(&self.readback, fp),
                [0; 3],
                CopyLoc::Subresource(&self.texture, i as u32),
                None,
            )
            .unwrap();
        }
        l.close().unwrap();
        l
    }

    fn check(&self, written: Option<(usize, usize)>) {
        Self::check_pixels(&self.readback, written);
    }

    fn check_pixels(readback: &Resource, written: Option<(usize, usize)>) {
        // Bilinear footprint at (.25, .5) plus texel offset (1,-1).
        // The four view levels are 8x4, 4x2, 2x1 and 1x1.
        let relative = written.map(|(source, target)| {
            let xy = [10.5, 1.5, 1., 0.][source - 1];
            ((source * 100) as f32 + xy, target)
        });
        Self::check_values(readback, relative);
    }

    fn check_values(readback: &Resource, written: Option<(f32, usize)>) {
        let mut expected = preimage();
        if let Some((sample, target)) = written {
            for layer in 1..=2 {
                let r = ((3 - layer) * 1000) as f32 + sample;
                let dst = (layer * LEVELS + target) * STRIDE;
                expected[dst..dst + 4].copy_from_slice(&[r + 10., r + 5., r, 1.].map(f32::to_bits));
            }
        }
        let actual = read::<WORDS>(readback);
        for (i, fp) in regions() {
            for y in 0..fp.height as usize {
                // D3D does not specify the row padding of a footprint copy.
                let start = i * STRIDE + y * 64;
                let row = start..start + fp.width as usize * 4;
                assert_eq!(
                    actual[row.clone()],
                    expected[row],
                    "subresource {i}, row {y}, {written:?}"
                );
            }
        }
    }

    fn guest_slots(&self) -> [Entry; 3] {
        [self.slot(1), self.slot(3), self.sampler.cpu_base]
            .map(|a| unsafe { (a as *const Entry).read_unaligned() })
    }
}

fn placement_and_retirement(q: &Queue) {
    use d3d12_metal::{
        metal::{heap::Heap, resource::allocation_info},
        types::HeapDesc,
    };
    let d = image_desc();
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "placed mip chain",
        )
        .unwrap(),
    );
    let mut f = Fixture::new(CBV, false);
    f.texture = Resource::new_placed_default(&heap, 0, &d, "chain").unwrap();
    f.source(0.);
    f.target(3);
    f.level(1.);
    let l = f.record(false);
    let stale = f.record(false);
    // A distinct object sharing this storage cannot use the same-object
    // subresource proof, even for a disjoint mip number.
    let other = Resource::new_placed_default(&heap, 0, &d, "alias").unwrap();
    f.target_on(&other, 3);
    rejected(q, &l, "overlapping placed allocations");
    f.target(3);
    drop(other);

    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&l.cb]);
    q.flush_timeline();
    f.texture.retire_native_access();
    let retired = q.try_submit(&[&stale.cb]);
    let weak = Arc::downgrade(&heap);
    drop((l, stale, f.texture, f.heap, f.sampler, heap));
    let pinned = weak.upgrade().is_some();
    gate.signal_cpu(1);
    accepted.unwrap();
    q.wait_idle();
    let error = retired.unwrap_err();
    assert!(
        error.contains("no longer live") || error.contains("released"),
        "{error}"
    );
    assert!(pinned);
    assert!(weak.upgrade().is_none());
    assert_eq!(q.take_submission_error(), None);
    Fixture::check_pixels(&f.readback, Some((2, 3)));
}

// Hold the queue behind a fence so neither the recording nor the CPU submit
// can know the final value. Check the completion error at the guest signal.
fn late(q: &Queue, f: &Fixture, lod: f32, target: u32, pass: bool) {
    f.level(if pass { (target - 1) as f32 } else { 0. });
    f.target(0); // disjoint during recording
    let mut l = f.record(false);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut l, 0);
    f.target(target);
    let slots = f.guest_slots();
    let start = Fence::new(0).unwrap();
    let end = Fence::new(0).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    q.wait(&start, 1);
    let submit = q.try_submit_prepared_with_native_fault(batch, move |e| {
        let _ = tx.send(e);
    });
    q.signal(&end, 1);
    f.level(lod);
    let cb = read::<128>(&f.cb);
    start.signal_cpu(1);
    submit.unwrap();
    assert!(end.wait_cpu(1, 30000));
    assert_eq!(slots, f.guest_slots());
    assert_eq!(cb, read::<128>(&f.cb));
    if pass {
        assert!(rx.try_recv().is_err());
        f.check(Some((lod as usize + 1, target as usize)));
    } else {
        let error = rx.try_recv().expect("fault must precede the guest fence");
        assert!(
            error.contains("rejected SampleLevel LOD")
                && error.contains(&format!("{:#010x}", lod.to_bits())),
            "{error}"
        );
        f.check(None);
    }
    q.wait_idle();
}

// Pair a real earlier write with a failing GPU report in the same Execute.
// The caller checks whether the earlier work was credited as lifetime proof.
pub(super) fn reject_after(q: &Queue, first: &CommandList) {
    reject_with(q, |fault| {
        q.try_submit(&[&first.cb, &fault.cb]).unwrap();
    });
}

pub(super) fn reject_with(q: &Queue, submit: impl FnOnce(&CommandList)) {
    let f = Fixture::new(CBV, false);
    f.level(1.5);
    // Scope the same Metal dependency to this committed texture. A global
    // alias grant would obscure which interval a later failure protects.
    let fault = f.record_with(false, |l| l.aliasing_barrier(Some(&f.texture), None));
    submit(&fault);
    q.wait_idle();
    let error = q.take_submission_error().expect("missing mip failure");
    assert!(error.contains("rejected SampleLevel LOD 1.5"), "{error}");
    f.check(None);
}

pub(super) fn run(q: &Queue) {
    placement_and_retirement(q);
    let f = Fixture::new(CBV, false);
    for (lod, target) in [(-0., 2), (1., 3), (2., 4), (3., 1)] {
        late(q, &f, lod, target, true);
    }
    for lod in [2., 1.5, -1., 4., f32::NAN, f32::INFINITY, f32::from_bits(1)] {
        late(q, &f, lod, 3, false);
    }

    // Reject late sampler and resource clamps. Reusing the same recording
    // proves that failures leave it repairable.
    f.level(1.);
    let clamped = SamplerDesc {
        min_lod: 1.,
        max_lod: 1.,
        ..linear()
    };
    let biased = SamplerDesc {
        mip_lod_bias: 1.,
        ..linear()
    };
    let rejected_samplers = [
        (biased, "MipLODBias"),
        (
            SamplerDesc {
                filter: 0x55,
                max_anisotropy: 4,
                ..linear()
            },
            "ordinary point/linear",
        ),
        (
            SamplerDesc {
                filter: 0x11,
                ..linear()
            },
            "equal spatial",
        ),
        (
            SamplerDesc {
                min_lod: 0.5,
                ..linear()
            },
            "unclamped",
        ),
        (
            SamplerDesc {
                max_lod: 0.75,
                ..linear()
            },
            "unclamped",
        ),
    ];
    // The slots remain mutable after Close. Publish the Metal states before
    // recording so these checks exercise their final descriptions.
    f.sample(clamped);
    for (s, _) in rejected_samplers {
        f.sample(s);
    }
    f.sample(linear());
    let l = f.record(false);
    for (s, why) in rejected_samplers {
        f.sample(s);
        rejected(q, &l, why);
    }
    f.sample(linear());
    f.source(1.25);
    rejected(q, &l, "ResourceMinLODClamp");
    f.source(0.);
    // Reject *after* the private arguments were populated. On retry the
    // descriptor is disjoint, so ordinary fractional LOD and clamps apply.
    assert!(q
        .try_submit(&[&l.cb, &l.cb])
        .unwrap_err()
        .contains("repeated"));
    f.level(0.5);
    f.sample(clamped);
    f.target(0);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    f.check(Some((2, 0)));

    // Without the clamp the same disjoint dispatch must interpolate the
    // two original levels. Both contribute, including their texel offsets.
    f.sample(linear());
    let l = f.record(false);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    Fixture::check_values(&f.readback, Some(((110.5 + 201.5) * 0.5, 0)));

    // An explicit bias rejected for the overlap still shifts an ordinary
    // disjoint sample by exactly one level, including in cache-only replay.
    f.level(0.);
    let l = f.record(false);
    f.sample(biased);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    f.check(Some((2, 0)));

    // Predication and indirect dispatch have the ordinary root ABI and retain
    // full alias checks. A repaired indirect command can still sample normally.
    f.level(1.);
    f.sample(linear());
    f.target(3);
    let l = f.record(true);
    rejected(q, &l, "incompatible overlapping texture");
    f.target(0);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    f.check(Some((2, 0)));

    // Thread zero exits without sampling. A fault on the other path must
    // still win. If the loop never runs, no checked operand is evaluated.
    let f = Fixture::new(LOOP, false);
    late(q, &f, 1., 3, true);
    late(q, &f, 2., 3, false);
    f.params(2., 0.);
    let l = f.record(false);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    f.check(None);

    let f = Fixture::new(FIXED, true);
    let l = f.record(false);
    f.target(2);
    rejected(q, &l, "No proved disjoint");
    f.target(3);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    f.check(Some((2, 3)));
    eprintln!(
        "verified projected mips, volatile GPU levels, repair, indirect and literal controls"
    );
}
