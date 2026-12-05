//! Final tracked SRV writes, GPU-produced nonuniform selectors and ordered
//! faults. Also runs inside the ordinary loose and sealed descriptor players.
use super::*;
use descriptor::resource_heap as tracked;
use dxil_metal::{native::NativeBindings, native_dxil::indexed_raw};

const SHADER: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_raw.dxil");
const WAVE: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_wave.dxil");
const GROUP: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_group.dxil");
const NESTED: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_nested.dxil");
const STEP: usize = size_of::<Entry>();
const BASE: usize = 7; // table starts at 3, range starts at 4
const COUNT: usize = 65;
const EMPTY: [u32; 40] = [GUARD; 40];

fn raw(first: u32, words: u32) -> [u8; 40] {
    desc(&[39, 1, 0x1688, 0, first, 0, words, 0, 1])
}

fn structured(first: u32, elements: u32, stride: u32) -> [u8; 40] {
    desc(&[0, 1, 0x1688, 0, first, 0, elements, stride])
}

struct Fixture {
    rs: Arc<RootSignature>,
    pipeline: Arc<ComputePipeline>,
    heap: DescriptorHeap,
    alloc: CommandAllocator,
    upload: Resource,
    jobs: Arc<Resource>,
    indirect: Resource,
    input: Arc<Resource>,
    output: Arc<Resource>,
}

impl Fixture {
    fn new(native: bool, managed: bool) -> Self {
        Self::with_count(native, managed, COUNT as u32)
    }

    fn with_count(native: bool, managed: bool, count: u32) -> Self {
        Self::with_shader(native, managed, count, SHADER)
    }

    fn with_shader(native: bool, managed: bool, count: u32, shader: &'static [u8]) -> Self {
        let mut fixed = vec![range(Class::Srv, 2, 0, 1, 0), range(Class::Uav, 0, 0, 1, 1)];
        if shader == NESTED {
            fixed.extend([range(Class::Srv, 3, 0, 1, 2), range(Class::Uav, 1, 0, 1, 3)]);
        }
        let rs = signature(
            vec![
                Param::DescriptorTable(fixed),
                Param::DescriptorTable(vec![range(Class::Srv, 7, 3, count, 4)]),
            ],
            vec![],
        );
        let pipeline =
            Arc::new(ComputePipeline::new(rs.clone(), shader, "indexed raw reads").unwrap());
        if native {
            assert_eq!(pipeline.shader.producer, ShaderProducer::NativeDxil);
            let Some(NativeBindings::Dxil(rows)) = &pipeline.shader.native_bindings else {
                panic!()
            };
            assert_eq!(
                indexed_raw::contract(rows).unwrap().unwrap().count,
                Some(count)
            );
        } else {
            assert_eq!(pipeline.shader.producer, ShaderProducer::Msc);
        }
        // The heap has a real, readable slot just past the finite range.
        // Its presence must never enlarge the shader's selection.
        let n = (BASE + COUNT + 1) as u32;
        let heap = if managed {
            tracked::new(n, true, "indexed table")
        } else {
            DescriptorHeap::new(heap_kind::CBV_SRV_UAV, n, true, "ordinary table")
        }
        .unwrap();
        // Descriptor tracking can keep Resource addresses for barrier accounting.
        // Allocate published resources before returning the fixture by value.
        let f = Self {
            rs,
            pipeline,
            heap,
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
            upload: buffer(&[0; 32]),
            jobs: buffer(&[0; 32]).into(),
            indirect: buffer(&[1, 1, 1]),
            input: buffer(&[GUARD, GUARD, GUARD, GUARD, 11, 12, 13, 14, 21, 22, 23, 24]).into(),
            output: buffer(&EMPTY).into(),
        };
        unsafe {
            tracked::write_srv(f.heap.cpu_base, Some(&f.jobs), Some(&raw(0, 32))).unwrap();
            tracked::write_uav(
                f.heap.cpu_base + STEP,
                Some(&f.output),
                None,
                Some(&desc(&[39, 1, 4, 0, 32, 0, 0, 0, 1])),
            )
            .unwrap();
        }
        f.srv(COUNT, Some(&f.input), raw(4, 4));
        f
    }

    fn slot(&self, i: usize) -> usize {
        assert!(i <= COUNT);
        self.heap.cpu_base + (BASE + i) * STEP
    }

    fn srv(&self, i: usize, r: Option<&Resource>, d: [u8; 40]) {
        unsafe { tracked::write_srv(self.slot(i), r, Some(&d)).unwrap() };
    }

    fn begin(&self, shift: usize) -> CommandList {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        l.copy_buffer(&self.jobs, 0, &self.upload, 0, 128).unwrap();
        l.barrier();
        l.set_compute_pipeline(self.pipeline.clone());
        l.set_descriptor_heaps(self.heap.gpu_base, 0);
        l.compute_root.set_root_signature(self.rs.clone()).unwrap();
        l.compute_root.set_table(0, self.heap.gpu_base).unwrap();
        l.compute_root
            .set_table(1, self.heap.gpu_base + ((3 + shift) * STEP) as u64)
            .unwrap();
        l
    }

    fn record(&self, indirect: bool, shift: usize) -> CommandList {
        let mut l = self.begin(shift);
        if indirect {
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            l.execute_indirect(&layout, 1, self.indirect.gpu_va, None, None)
                .unwrap();
        } else {
            l.dispatch(1, 1, 1).unwrap();
        }
        l.close().unwrap();
        l
    }

    // The GPU copies the new requests *after* admission. Thread zero skips
    // its invalid selection. Queue faults must precede the next guest fence.
    fn submit(&self, q: &Queue, mut l: CommandList, jobs: [[u32; 4]; 8]) -> Option<String> {
        write(&self.output, &EMPTY);
        write(&self.upload, &[0; 32]);
        let mut batch = q.begin_prepare(0);
        q.prepare_list(&mut batch, &mut l, 0);
        let start = Fence::new(0).unwrap();
        let end = Fence::new(0).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        q.wait(&start, 1);
        let submitted = q.try_submit_prepared_with_native_fault(batch, move |e| {
            let _ = tx.send(e);
        });
        q.signal(&end, 1);
        write(&self.upload, jobs.as_flattened());
        start.signal_cpu(1);
        submitted.unwrap();
        assert!(end.wait_cpu(1, 30000));
        let fault = rx.try_recv().ok();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(read::<32>(&self.jobs), jobs.as_flattened());
        fault
    }

    fn positive(&self, q: &Queue, stride_four: bool, short: bool, indirect: bool) {
        let l = self.record(indirect, 0);
        // Copy a late exact view from a staging heap. Both descriptions
        // have the same first byte and length. In the short case three
        // components lie outside this volatile view but inside its backing.
        let stage = tracked::new(1, false, "staging").unwrap();
        let words = if short { 3 } else { 5 };
        let d = if stride_four {
            structured(4, words, 4)
        } else {
            raw(4, words)
        };
        unsafe {
            tracked::write_srv(stage.cpu_base, Some(&self.input), Some(&d)).unwrap();
            tracked::copy(self.slot(0), stage.cpu_base, 1);
        }
        self.srv(31, Some(&self.input), raw(8, 4));
        let null = if stride_four {
            structured(0, 0, 4)
        } else {
            raw(0, 1)
        };
        unsafe {
            tracked::write_srv(stage.cpu_base, None, Some(&null)).unwrap();
            tracked::copy(self.slot(32), stage.cpu_base, 1);
        }
        drop(stage);
        self.srv(64, Some(&self.input), raw(4, 4));
        self.srv(1, Some(&self.output), raw(4, 32));
        self.srv(2, Some(&self.input), structured(2, 2, 8));
        let jobs = [
            [65, 0, 0, 0],
            [0, 31, 2, 0],
            [31, 1, 2, 4],
            [64, 0, 1, 8],
            [0, 0, 1, 8],
            [0, 0, 1, 12],
            [32, 0, 1, 0],
            [31, 33, 2, 0],
        ];
        assert_eq!(self.submit(q, l, jobs), None);
        let mut expected = EMPTY;
        expected[8..12].copy_from_slice(&[11, 12, 21, 22]);
        expected[12..16].copy_from_slice(&[22, 23, 0, 0]);
        expected[16..18].copy_from_slice(&[13, 14]);
        expected[20..22].copy_from_slice(&[13, if short { 0 } else { 14 }]);
        expected[24..26].copy_from_slice(&if short { [0, 0] } else { [14, 21] });
        expected[28..30].copy_from_slice(&[0, 0]);
        expected[32..36].copy_from_slice(&[21, 22, 11, 12]);
        assert_eq!(read::<40>(&self.output), expected);
        eprintln!("indexed raw indirect={indirect} stride_four={stride_four} short={short}, all 40 words match");
    }

    fn fault(&self, q: &Queue, index: u32, reason: &str) {
        let mut jobs = [[0; 4]; 8];
        // Lane 3 writes a valid first pair, then must stop at the second
        // load. Another lane can still complete. There is no rollback.
        jobs[3] = [0, index, 2, 0];
        jobs[6] = [31, 0, 1, 0];
        let error = self
            .submit(q, self.record(false, 0), jobs)
            .expect("fault before guest fence");
        assert!(
            error.contains(reason)
                && error.contains(&format!("t{} space 3", index.wrapping_add(7))),
            "{error}"
        );
        let mut expected = EMPTY;
        expected[16..18].copy_from_slice(&[11, 12]);
        expected[28..30].copy_from_slice(&[21, 22]);
        assert_eq!(read::<40>(&self.output), expected);
        eprintln!("{error}");
    }
}

fn singleton(q: &Queue) {
    let f = Fixture::with_count(true, true, 1);
    f.srv(0, Some(&f.input), raw(4, 4));
    f.srv(1, Some(&f.input), raw(8, 4));
    let mut jobs = [[0; 4]; 8];
    jobs[3] = [0, 1, 2, 0];
    jobs[6] = [0, 0, 1, 4];
    let error = f
        .submit(q, f.record(false, 0), jobs)
        .expect("one-slot bound");
    assert!(
        error.contains("t8 space 3, outside the checked range"),
        "{error}"
    );
    let mut expected = EMPTY;
    expected[16..18].copy_from_slice(&[11, 12]);
    expected[28..30].copy_from_slice(&[12, 13]);
    assert_eq!(read::<40>(&f.output), expected);
    eprintln!("{error}");
}

fn collectives(q: &Queue, native: bool) {
    for (shader, group) in [(WAVE, false), (GROUP, true)] {
        let f = Fixture::with_shader(native, true, COUNT as u32, shader);
        f.srv(0, Some(&f.input), raw(4, 4));
        f.srv(3, Some(&f.output), raw(4, 1));
        let mut jobs = [[31; 4]; 8];
        jobs[0][0] = 0;
        let mut expected = EMPTY;
        if group {
            // The second wave reads too, but only the first writes.
            for (id, word) in expected[4..36].iter_mut().enumerate() {
                *word = 11 + id as u32;
            }
        } else {
            // Sixteen odd lanes sum 11 in iteration zero. Eight sum 21
            // in iteration one. Both results contribute per active lane.
            // The final reduction includes the even lanes that skipped both.
            let total: u32 = (1..32).sum::<u32>() + 16 * 16 * 11 + 8 * 8 * 21;
            expected[4] = GUARD.wrapping_add(total);
        }
        for view in [raw(8, 4), structured(8, 4, 4)] {
            f.srv(31, Some(&f.input), view);
            assert_eq!(f.submit(q, f.record(false, 0), jobs), None);
            assert_eq!(read::<40>(&f.output), expected);
        }
        eprintln!("indexed collective group={group}, both views match all 40 words");
        if !native {
            continue;
        }
        // Only the final lane fails on its second iteration. No partial
        // reduction, interlocked update or sibling wave output may escape.
        for (index, reason) in [
            (3, "overlapping buffer"),
            (2, "no tracked compatible write"),
            (COUNT as u32, "outside the checked range"),
            (u32::MAX, "outside the checked range"),
        ] {
            jobs[7][3] = index;
            let error = f
                .submit(q, f.record(false, 0), jobs)
                .expect("collective fault");
            assert!(
                error.contains(reason)
                    && error.contains(&format!("t{} space 3", index.wrapping_add(7))),
                "{error}"
            );
            assert_eq!(read::<40>(&f.output), EMPTY);
        }
    }
}

fn nested(q: &Queue, native: bool) {
    let f = Fixture::with_shader(native, true, COUNT as u32, NESTED);
    let source = colors_resource(q, [11., 22.]);
    let target = texture(2, 1, 1, resource_flags::ALLOW_UNORDERED_ACCESS);
    let srv = f.heap.cpu_base + 2 * STEP;
    let uav = f.heap.cpu_base + 3 * STEP;
    unsafe {
        tracked::write_srv(srv, Some(&source), Some(&desc(&[2, 4, 0x1688, 0, 1, 1]))).unwrap();
        tracked::write_uav(uav, Some(&target), None, Some(&desc(&[2, 4, 0, 0]))).unwrap();
    }
    f.srv(0, Some(&f.input), raw(4, 4));
    f.srv(31, Some(&f.input), structured(8, 4, 4));
    let mut jobs = [[31; 4]; 8];
    assert_eq!(f.submit(q, f.record(false, 0), jobs), None);
    // Each outer iteration reduces after its unequal inner trip counts.
    // The first has 31 participants, the second 16. Lane zero left before
    // the broadcast. Only the other lanes contribute the first texel.
    let total = 31 * (11 + 47 * 11) + 16 * (16 * 11 + 8 * 21);
    let mut expected = EMPTY;
    expected[4] = GUARD.wrapping_add(total);
    assert_eq!(read::<40>(&f.output), expected);
    let pixels = buffer(&[0; 128]);
    let mut copy = CommandList::new(ListType::Direct).unwrap();
    copy.begin(&f.alloc).unwrap();
    copy.copy_texture_region(
        CopyLoc::Footprint(&pixels, footprint(4, 2)),
        [0; 3],
        CopyLoc::Subresource(&target, 0),
        None,
    )
    .unwrap();
    copy.close().unwrap();
    q.try_submit(&[&copy.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(
        read::<4>(&pixels),
        [total as f32, 11., 1., 1.].map(f32::to_bits)
    );
    eprintln!("indexed nested loops match all 40 words and pixel [{total}, 11, 1, 1]");
    if native {
        jobs[7][3] = COUNT as u32;
        let error = f
            .submit(q, f.record(false, 0), jobs)
            .expect("inner loop fault");
        assert!(error.contains("outside the checked range"), "{error}");
        assert_eq!(read::<40>(&f.output), EMPTY);
        // A guard on the buffer range cannot excuse an independent
        // texture alias, even if no indexed read would have executed.
        unsafe {
            tracked::write_srv(srv, Some(&target), Some(&desc(&[2, 4, 0x1688, 0, 0, 1]))).unwrap();
        }
        rejected(q, &f.record(false, 0), "overlapping texture");
    }
}

fn ordinary(q: &Queue) {
    // Without tracked writes both paths must still admit the whole range.
    let f = Fixture::new(true, false);
    for i in 0..COUNT {
        f.srv(i, Some(&f.input), raw(4, 4));
    }
    f.srv(31, Some(&f.input), raw(8, 4));
    f.srv(64, Some(&f.output), raw(4, 4));
    for indirect in [false, true] {
        rejected(q, &f.record(indirect, 0), "overlapping buffer");
    }
    f.srv(64, Some(&f.input), raw(4, 4));
    f.srv(1, None, raw(0, 1));
    rejected(q, &f.record(true, 0), "unproven null in checked SRV range");
    f.srv(1, Some(&f.input), raw(4, 4));
    f.fault(q, COUNT as u32, "outside the checked range");
    f.fault(q, u32::MAX, "outside the checked range");
    // The private arguments also report a heap-tail selection here.
    let mut jobs = [[0; 4]; 8];
    jobs[1] = [64, 1, 2, 0];
    jobs[2] = [31, 0, 1, 0];
    let e = f.submit(q, f.record(true, 0), jobs).unwrap();
    assert!(
        e.contains("indirect command 0") && e.contains("outside the checked range"),
        "{e}"
    );
    let mut expected = EMPTY;
    expected[8..10].copy_from_slice(&[11, 12]);
    expected[12..14].copy_from_slice(&[21, 22]);
    assert_eq!(read::<40>(&f.output), expected);
}

fn skipped_and_faulted(q: &Queue, f: &Fixture) {
    let mut jobs = [[0; 4]; 8];
    jobs[3] = [0, 3, 2, 0]; // valid stride-four view followed by a hole
    jobs[6] = [31, 0, 1, 0];
    let mut partial = EMPTY;
    partial[16..18].copy_from_slice(&[11, 12]);
    partial[28..30].copy_from_slice(&[21, 22]);
    let pred = buffer(&[0; 2]);
    for predicated in [false, true] {
        for active in [false, true] {
            let list = if predicated {
                let mut l = f.begin(0);
                l.set_predication(Some((pred.gpu_va, 0)));
                l.dispatch(1, 1, 1).unwrap();
                l.close().unwrap();
                write(&pred, &[0, u32::from(active)]);
                l
            } else {
                let l = f.record(true, 0);
                write(&f.indirect, &[1, u32::from(active), 1]);
                l
            };
            let fault = f.submit(q, list, jobs);
            if active {
                let e = fault.expect("raw hole must fault before the fence");
                assert!(
                    e.contains("indirect command 0")
                        && e.contains("raw SRV t10 ")
                        && e.contains("no tracked"),
                    "{e}"
                );
                assert_eq!(read::<40>(&f.output), partial);
            } else {
                assert_eq!(fault, None);
                assert_eq!(read::<40>(&f.output), EMPTY);
            }
        }
    }
}

fn placed(q: &Queue, f: &Fixture) {
    use d3d12_metal::{metal::heap::Heap, types::HeapDesc};
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 65536,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "indexed placements",
        )
        .unwrap(),
    );
    let make = || Resource::new_placed_default(&heap, 0, &f.input.desc, "same placement").unwrap();
    let a = make();
    let b = make();
    f.srv(3, Some(&a), raw(0, 4));
    f.srv(4, Some(&b), raw(0, 4));
    // Both are otherwise readable. They cannot be resident as simultaneous
    // candidates in the same placement, even if their Metal addresses differ.
    rejected(q, &f.record(false, 0), "overlapping placed allocations");
    let same_address = a.gpu_va == b.gpu_va;
    drop(a);
    // The surviving allocation cannot revive a descriptor from its peer.
    f.fault(
        q,
        3,
        if same_address {
            "generation is no longer live"
        } else {
            "no live SRV publication"
        },
    );
}

pub(super) fn run(q: &Queue) {
    nested(q, true);
    collectives(q, true);
    singleton(q);
    ordinary(q);
    let f = Fixture::new(true, true);
    // No candidate is valid. A dispatch that executes no load is legal.
    assert_eq!(f.submit(q, f.record(false, 0), [[0; 4]; 8]), None);
    assert_eq!(read::<40>(&f.output), EMPTY);
    for indirect in [false, true] {
        for short in [false, true] {
            f.positive(q, false, short, indirect);
            f.positive(q, true, short, indirect);
        }
    }
    skipped_and_faulted(q, &f);
    f.fault(q, 1, "incompatible overlapping buffer");
    f.fault(q, 2, "incompatible live view");
    f.fault(q, 3, "no tracked");
    // The first slot beyond the span, and selectors producing absolute
    // registers UINT_MAX, zero and one below the base after DXIL arithmetic.
    for index in [COUNT as u32, u32::MAX - 7, u32::MAX - 6, u32::MAX] {
        f.fault(q, index, "outside the checked range");
    }
    unsafe { tracked::failed_view(f.slot(3), false) };
    f.fault(q, 3, "creation failed");
    f.srv(3, None, structured(0, 1, 8));
    f.fault(q, 3, "compatible null");
    f.srv(3, Some(&f.input), structured(4, 10, 4));
    f.fault(q, 3, "truncated");
    let mut remap = structured(4, 3, 4);
    remap[8..12].copy_from_slice(&0x1689u32.to_le_bytes());
    f.srv(3, Some(&f.input), remap);
    f.fault(q, 3, "component mapping");
    f.srv(3, Some(&f.input), raw(4, 3));
    unsafe { (f.slot(3) as *mut Entry).write_unaligned(NULL) };
    f.fault(q, 3, "bytes disagree");
    let denied = buffer_with_flags(&[0; 4], resource_flags::DENY_SHADER_RESOURCE);
    f.srv(3, Some(&denied), raw(0, 4));
    f.fault(q, 3, "resource flags");
    unsafe { tracked::write_cbv(f.slot(3), None) };
    f.fault(q, 3, "not an SRV");
    placed(q, &f);
    let stale = buffer(&[123; 4]);
    f.srv(3, Some(&stale), raw(0, 4));
    stale.retire_native_access();
    f.fault(q, 3, "released");
    rejected(q, &f.record(false, 2), "exceeds");
    rejected(q, &f.record(true, 2), "exceeds");
    // Fail after populating the arguments, then change the selected slot.
    // Retry must recompute the packed views and the original write set.
    let l = f.record(false, 0);
    assert!(q
        .try_submit(&[&l.cb, &l.cb])
        .unwrap_err()
        .contains("repeated"));
    f.srv(0, Some(&f.output), raw(3, 2)); // partial overlap
    let mut jobs = [[0; 4]; 8];
    jobs[1] = [0, 0, 1, 0];
    assert!(f.submit(q, l, jobs).unwrap().contains("overlapping"));
    assert_eq!(read::<40>(&f.output), EMPTY);

    let l = f.record(false, 0);
    f.heap.retire_native_access();
    rejected(q, &l, "released");
}

#[test]
#[ignore = "focused physical check with PORT_SHADER_COMPILER=native or msc"]
fn physical() {
    let q = Queue::new(ListType::Direct, "indexed raw checks").unwrap();
    if env::var("PORT_SHADER_COMPILER").as_deref() == Ok("msc") {
        nested(&q, false);
        collectives(&q, false);
        let f = Fixture::new(false, true);
        // Compare in-bounds loads. MSC 4.0.1 reads past a short raw view
        // into its backing here. The native short test checks the D3D
        // per-word result independently, including the untouched guards.
        for indirect in [false, true] {
            f.positive(&q, false, false, indirect);
            f.positive(&q, true, false, indirect);
        }
    } else {
        run(&q);
        converters::assert_no_converters();
        let p = ShaderPipeline::global().unwrap();
        let stats = p.stats();
        eprintln!(
            "namespace {} conversions {} disk hits {}",
            p.converter_fingerprint(),
            stats.compiles,
            stats.disk_hits
        );
        if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
            assert_eq!(stats.compiles, 0);
            assert!(stats.disk_hits > 0);
        }
    }
}
