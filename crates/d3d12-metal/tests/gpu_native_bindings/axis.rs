//! Direct group counts must prove every unused entry afresh on each call.
//! Exercise the same PSO with larger grids, aliases and final writes.
use super::*;
use descriptor::resource_heap as heap;

const DXIL: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/dispatch_axis.cs.dxil");

struct Fixture {
    p: Arc<ComputePipeline>,
    h: DescriptorHeap,
    tex: Resource,
    upload: Resource,
    typed: Resource,
    out: Resource,
    indirect: Resource,
    alloc: CommandAllocator,
}

impl Fixture {
    fn new() -> Box<Self> {
        // t3 comes from another parameter. It can point into the first
        // table, and a query after the switch always needs its descriptor.
        let rs = signature(
            vec![
                Param::DescriptorTable(vec![
                    range(Class::Srv, 0, 0, 3, 0),
                    range(Class::Srv, 4, 0, 1, 4),
                    range(Class::Uav, 0, 0, 1, 5),
                ]),
                Param::DescriptorTable(vec![range(Class::Srv, 3, 0, 1, 0)]),
            ],
            vec![],
        );
        let f = Box::new(Self {
            p: Arc::new(ComputePipeline::new_with_all_opts(rs, DXIL, "axis", true, false).unwrap()),
            h: heap::new(6, true, "axis table").unwrap(),
            tex: texture(42, 1, 1, 0),
            upload: buffer(&[17, 31].into_iter().chain([0; 126]).collect::<Vec<_>>()),
            typed: buffer(&[53; 16]),
            out: buffer(&[GUARD; 16]),
            indirect: buffer(&[1, 1, 1, 0]),
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
        });
        f.image(0);
        f.image(3);
        f.typed(2, &f.typed);
        unsafe {
            heap::write_uav(
                f.addr(5),
                Some(&f.out),
                None,
                Some(&desc(&[39, 1, 0, 0, 16, 0, 0, 0, 1])),
            )
            .unwrap();
        }
        f
    }
    fn addr(&self, n: usize) -> usize {
        self.h.cpu_base + n * self.h.descriptor_size() as usize
    }
    fn image(&self, n: usize) {
        unsafe {
            heap::write_srv(
                self.addr(n),
                Some(&self.tex),
                Some(&desc(&[42, 4, 0x1688, 0, 0, 1])),
            )
            .unwrap()
        };
    }
    fn typed(&self, n: usize, r: &Resource) {
        // The CPU source heap dies before recording or submission. Only
        // the copied write and its live allocation can authorize the slot.
        let staging = heap::new(1, false, "typed staging").unwrap();
        unsafe {
            heap::write_srv(
                staging.cpu_base,
                Some(r),
                Some(&desc(&[42, 1, 0x1688, 0, 0, 0, 16])),
            )
            .unwrap();
            heap::copy(self.addr(n), staging.cpu_base, 1);
        }
    }
    fn record(&self, z: u32, t3: usize) -> CommandList {
        self.commands(t3, |l| l.dispatch(1, 1, z).unwrap())
    }
    fn commands(&self, t3: usize, encode: impl FnOnce(&mut CommandList)) -> CommandList {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        l.copy_texture_region(
            CopyLoc::Subresource(&self.tex, 0),
            [0; 3],
            CopyLoc::Footprint(
                &self.upload,
                PlacedFootprint {
                    format: 42,
                    ..footprint(4, 2)
                },
            ),
            None,
        )
        .unwrap();
        l.barrier();
        l.set_compute_pipeline(self.p.clone());
        l.set_descriptor_heaps(self.h.gpu_base, 0);
        l.compute_root
            .set_root_signature(self.p.rs.clone())
            .unwrap();
        l.compute_root.set_table(0, self.h.gpu_base).unwrap();
        l.compute_root
            .set_table(
                1,
                self.h.gpu_base + (self.addr(t3) - self.h.cpu_base) as u64,
            )
            .unwrap();
        encode(&mut l);
        l.close().unwrap();
        l
    }
    fn expect(&self, q: &Queue, l: &CommandList, expected: &[u32]) {
        write(&self.out, &[GUARD; 16]);
        let slots = || unsafe { (self.h.cpu_base as *const [Entry; 6]).read_unaligned() };
        let before = slots();
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(before, slots());
        assert_eq!(read::<16>(&self.typed), [53; 16]);
        let mut result = [GUARD; 16];
        result[..expected.len()].copy_from_slice(expected);
        assert_eq!(read::<16>(&self.out), result);
    }
}

fn run(q: &Queue) {
    let f = Fixture::new();
    assert_eq!(f.p.shader.producer, ShaderProducer::NativeDxil);
    let one = [419, 433, 430, 444];
    f.expect(q, &f.record(1, 3), &one);
    rejected(q, &f.record(1, 1), "explicit null");
    // Crossing z=2 selects t4. The first missing case (z=3) needs t1.
    // Neither a hole nor a typed write can pass as a reachable null.
    let larger = f.record(2, 3);
    rejected(q, &larger, "explicit null");
    unsafe { heap::write_srv(f.addr(1), None, Some(&desc(&[41, 4, 0x1688, 0, 0, 1]))).unwrap() };
    f.expect(q, &f.record(1, 3), &one);
    rejected(q, &larger, "explicit null");
    f.image(1);
    rejected(q, &larger, "explicit null");
    f.image(4);
    f.expect(q, &larger, &[419, 433, 430, 444, 419, 433, 419, 433]);
    let wrong = "required texture SRV contains a buffer address";
    rejected(q, &f.record(3, 3), wrong);
    rejected(q, &f.record(1, 2), wrong);
    let indirect = f.commands(3, |l| {
        let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
        l.execute_indirect(&layout, 1, f.indirect.gpu_va, None, None)
            .unwrap();
    });
    rejected(q, &indirect, wrong);
    let predicated = f.commands(3, |l| {
        l.set_predication(Some((f.indirect.gpu_va, 0)));
        l.dispatch(1, 1, 1).unwrap();
    });
    rejected(q, &predicated, wrong);
    // Same root image, same PSO, distinct recorded groups. An earlier
    // exclusion cannot excuse the second dispatch, even on a retry.
    let pair = f.commands(3, |l| {
        l.dispatch(1, 1, 1).unwrap();
        l.barrier();
        l.dispatch(1, 1, 3).unwrap();
    });
    rejected(q, &pair, wrong);
    // A live writable overlap still conflicts, including in a group whose
    // only apparent buffer operand is the UAV.
    let retry = f.record(1, 3);
    f.typed(2, &f.out);
    rejected(q, &retry, "overlap");
    let stale = Box::new(buffer(&[29; 16]));
    f.typed(2, &stale);
    drop(stale);
    let e = q.try_submit(&[&retry.cb]).unwrap_err();
    assert!(
        e.contains("Srv2")
            && (e.contains("no matching live view") || e.contains("generation is no longer live")),
        "{e}"
    );
    unsafe { heap::write_cbv(f.addr(2), None) };
    rejected(q, &retry, "descriptor class");
    unsafe {
        heap::write_srv(f.addr(2), Some(&f.typed), Some(&desc(&[42, 4, 0x1688]))).unwrap_err();
    }
    rejected(q, &retry, "descriptor creation failed");
    f.typed(2, &f.typed);
    let original = unsafe { (f.addr(2) as *const Entry).read_unaligned() };
    let mut altered = original;
    altered[16] ^= 1;
    put(&f.h, 2, altered);
    rejected(q, &retry, "bytes disagree");
    put(&f.h, 2, original);
    descriptor::bump_desc_heap_range(f.addr(2), 24);
    rejected(q, &retry, "exact original typed buffer write");
    // Exercise the repaired exclusion. Then retry the rejected list with
    // no incompatible slot left, so its earlier private copy must expire.
    f.typed(2, &f.typed);
    f.expect(q, &f.record(1, 3), &one);
    f.image(2);
    f.expect(q, &retry, &one);
    f.expect(
        q,
        &pair,
        &[419, 433, 430, 444, 419, 433, 419, 433, 419, 433, 419, 433],
    );
    unsafe { heap::write_srv(f.addr(1), None, Some(&desc(&[42, 4, 0x1688, 0, 0, 1]))).unwrap() };
    f.expect(
        q,
        &f.record(2, 3),
        &[419, 433, 430, 444, 419, 433, 402, 402],
    );

    // The final write can arrive after queue preparation. Hold the GPU,
    // retire its owner after submission and reject reuse on a later submit.
    let mut l = f.record(1, 3);
    let later = f.record(1, 3);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut l, 0);
    let last = Box::new(buffer(&[71; 16]));
    f.typed(2, &last);
    write(&f.out, &[GUARD; 16]);
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let submitted = q.try_submit_prepared(batch);
    q.flush_timeline();
    last.retire_native_access();
    drop(last);
    gate.signal_cpu(1);
    submitted.unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(read::<4>(&f.out), one);
    rejected(q, &later, "Srv2");
}

// t0, t2 and direct heap slot zero can all share one physical address.
// Both independent arguments must still see the typed write when the
// X switch omits t0. Neither may acquire a null from untyped zero bytes.
fn independent(q: &Queue) {
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![
                range(Class::Srv, 0, 0, 2, 0),
                range(Class::Uav, 0, 0, 1, 2),
            ]),
            Param::DescriptorTable(vec![range(Class::Srv, 2, 0, 1, 0)]),
        ],
        vec![],
    );
    let mut desc_rs = rs.desc().clone();
    desc_rs.flags = dxil_metal::root_signature::flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED;
    let rs = RootSignature::new_deferred(desc_rs);
    let bytes = include_bytes!("../../../dxil-metal/tests/fixtures/dispatch_axis_alias.cs.dxil");
    let p = Arc::new(ComputePipeline::new_with_all_opts(rs, bytes, "axes", true, false).unwrap());
    let h = heap::new(4, true, "shared typed entry").unwrap();
    let input = buffer(&[11, 23, 47, 2, 101]);
    let out = buffer(&[GUARD; 16]);
    let size = h.descriptor_size() as usize;
    unsafe {
        heap::write_srv(
            h.cpu_base,
            Some(&input),
            Some(&desc(&[42, 1, 0x1688, 0, 0, 0, 5])),
        )
        .unwrap();
        heap::write_uav(
            h.cpu_base + 2 * size,
            Some(&out),
            None,
            Some(&desc(&[39, 1, 0, 0, 16, 0, 0, 0, 1])),
        )
        .unwrap();
    }
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |x, y, index: u64| {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(h.gpu_base, 0);
        l.compute_root.set_root_signature(p.rs.clone()).unwrap();
        l.compute_root.set_table(0, h.gpu_base).unwrap();
        l.compute_root
            .set_table(1, h.gpu_base + index * size as u64)
            .unwrap();
        l.dispatch(x, y, 1).unwrap();
        l.close().unwrap();
        l
    };
    rejected(
        q,
        &record(3, 3, 0),
        "required texture SRV contains a buffer address",
    );
    rejected(q, &record(2, 4, 0), "explicit null");
    rejected(
        q,
        &record(2, 3, 1),
        "another access needs the excluded zero slot",
    );
    // t2 now has a separate valid write. Only the direct heap read can
    // observe the zero at t0. Restore the original tracked entry by copy.
    unsafe { heap::copy(h.cpu_base + 3 * size, h.cpu_base, 1) };
    put(&h, 0, NULL);
    descriptor::bump_desc_heap_range(h.cpu_base, size);
    rejected(
        q,
        &record(2, 3, 3),
        "another access needs the excluded zero slot",
    );
    unsafe { heap::copy(h.cpu_base, h.cpu_base + 3 * size, 1) };
    let list = record(2, 3, 0);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(
        read::<16>(&out),
        [
            126, 131, GUARD, GUARD, 121, 130, GUARD, GUARD, 134, 144, GUARD, GUARD, GUARD, GUARD,
            GUARD, GUARD,
        ]
    );
    assert_eq!(read::<5>(&input), [11, 23, 47, 2, 101]);
}

#[test]
fn dispatch_axis_submission() {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        return cache_children("axis::dispatch_axis_submission");
    };
    portable::activate();
    let q = Queue::new(ListType::Direct, "dispatch axis").unwrap();
    run(&q);
    independent(&q);
    samples(&q);
    converters::assert_no_converters();
    let pipeline = ShaderPipeline::global().unwrap();
    let stats = pipeline.stats();
    eprintln!(
        "axis compiles={} disk_hits={}",
        stats.compiles, stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only" {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
    } else {
        assert!(stats.compiles > 0);
        let file = std::path::Path::new(&file);
        portable::utility(file.parent().unwrap());
        fs::write(file, pipeline.converter_fingerprint()).unwrap();
    }
}

// A gather carries an empty list of ordinary sample links. A SampleLevel
// in a different case links the very same sampler. Reconstruct both on
// reload even when only the gather can run in the first dispatch.
fn samples(q: &Queue) {
    use descriptor::sampler_heap;
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)]),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 0),
        ],
        vec![],
    );
    let bytes = include_bytes!("../../../dxil-metal/tests/fixtures/dispatch_axis_samples.cs.dxil");
    let p = Arc::new(
        ComputePipeline::new_with_all_opts(rs, bytes, "gather and sample", true, false).unwrap(),
    );
    let h = heap::new(2, true, "images").unwrap();
    let s = sampler_heap::new(1, true, "shared sampler").unwrap();
    let t = texture(26, 1, 2, 0);
    let upload = buffer(&[packed::pack(15 << 6, 14 << 6, 13 << 5); 128]);
    let other = buffer(&[83; 16]);
    let out = buffer(&[GUARD; 2052]);
    let second = h.cpu_base + h.descriptor_size() as usize;
    let image = |dst| unsafe {
        heap::write_srv(dst, Some(&t), Some(&desc(&[26, 4, 0x1688, 0, 0, 1]))).unwrap()
    };
    image(h.cpu_base);
    unsafe {
        heap::write_srv(
            second,
            Some(&other),
            Some(&desc(&[42, 1, 0x1688, 0, 0, 0, 16])),
        )
        .unwrap();
    }
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |z| {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.copy_texture_region(
            CopyLoc::Subresource(&t, 0),
            [0; 3],
            CopyLoc::Footprint(
                &upload,
                PlacedFootprint {
                    format: 26,
                    ..footprint(4, 2)
                },
            ),
            None,
        )
        .unwrap();
        l.barrier();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(h.gpu_base, s.gpu_base);
        l.compute_root.set_root_signature(p.rs.clone()).unwrap();
        l.compute_root.set_table(0, h.gpu_base).unwrap();
        l.compute_root.set_table(1, s.gpu_base).unwrap();
        l.compute_root.set_descriptor(2, out.gpu_va).unwrap();
        l.dispatch(1, 1, z).unwrap();
        l.close().unwrap();
        l
    };
    rejected(q, &record(1), "Sampler");
    unsafe {
        sampler_heap::write(
            s.cpu_base,
            &views::SamplerDesc {
                address: [3; 3],
                comparison: 1,
                max_anisotropy: 1,
                max_lod: f32::MAX,
                ..Default::default()
            },
        )
        .unwrap();
    }
    let submit = |list: &CommandList| {
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(read::<16>(&other), [83; 16]);
    };
    // Publish the sampler state before recording a command that uses it.
    // A real clamp on the required gather still gets the texture diagnostic.
    let small = record(1);
    unsafe {
        heap::write_srv(
            h.cpu_base,
            Some(&t),
            Some(&desc(&[26, 4, 0x1688, 0, 0, 2, 0, 1f32.to_bits()])),
        )
        .unwrap();
    }
    rejected(q, &small, "ResourceMinLODClamp");
    image(h.cpu_base);
    submit(&small);
    let mut expected = [GUARD; 2052];
    expected[..4].fill(1f32.to_bits());
    assert_eq!(read::<2052>(&out), expected);
    let large = record(3);
    rejected(q, &large, "required texture SRV contains a buffer address");
    image(second);
    submit(&large);
    expected[1024..1028].copy_from_slice(&[1., 0.5, 0.25, 1.].map(f32::to_bits));
    expected[2048..].fill(0.25f32.to_bits());
    assert_eq!(read::<2052>(&out), expected);
}

#[path = "axis/replay.rs"]
mod replay;
