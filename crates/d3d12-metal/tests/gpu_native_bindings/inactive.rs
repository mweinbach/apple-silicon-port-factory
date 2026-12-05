//! The final table may hold incompatible SRVs only when the executed CBV
//! comparison keeps every read inactive. All ordinary checks still apply.
use super::*;
use descriptor::resource_heap as heap;
use dxil_metal::{native::NativeBindings, native_dxil::inactive};

#[path = "inactive/independent.rs"]
mod independent;
#[path = "inactive/replay.rs"]
mod replay;

const DXIL: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/inactive.dxil");
const INDEPENDENT: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/independent.dxil");

fn signature_for_test() -> Arc<RootSignature> {
    let mut cb = range(Class::Cbv, 2, 0, 1, 3);
    cb.flags |= 2; // DATA_VOLATILE
    signature(
        vec![
            Param::DescriptorTable(vec![
                range(Class::Srv, 5, 0, 2, 1),
                range(Class::Uav, 0, 0, 1, 4),
            ]),
            Param::DescriptorTable(vec![cb]),
        ],
        vec![],
    )
}

struct Fixture {
    rs: Arc<RootSignature>,
    pso: Arc<ComputePipeline>,
    h: DescriptorHeap,
    one: Resource,
    array: Resource,
    cb: Resource,
    terms: Resource,
    out: Resource,
    upload: Resource,
    indirect: Resource,
    alloc: CommandAllocator,
}

impl Fixture {
    fn new() -> Self {
        Self::with_shader(DXIL)
    }

    fn with_shader(dxil: &[u8]) -> Self {
        let rs = signature_for_test();
        let pso = Arc::new(
            ComputePipeline::new_with_all_opts(rs.clone(), dxil, "conditional", true, false)
                .unwrap(),
        );
        let f = Self {
            rs,
            pso,
            h: heap::new(6, true, "conditional tables").unwrap(),
            one: texture(42, 1, 1, 0),
            array: texture(42, 2, 1, 0),
            cb: buffer(&[0; 128]),
            terms: buffer(&[21, 31, 32, 42]),
            out: buffer(&[GUARD; 4]),
            upload: buffer(&[9; 128]),
            indirect: buffer(&[1; 3]),
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
        };
        f.params(0, 2, 0);
        f.bind_cb(&f.cb);
        f.texture(true);
        f.structured(8);
        f.output(&f.out);
        f
    }

    fn slot(&self, i: usize) -> usize {
        self.h.cpu_base + i * self.h.descriptor_size() as usize
    }
    fn slots(&self) -> [Entry; 6] {
        unsafe { (self.h.cpu_base as *const [Entry; 6]).read_unaligned() }
    }

    fn params(&self, first: u32, end: u32, count: u32) {
        self.words(first, end, count, 0);
    }

    fn words(&self, first: u32, end: u32, count: u32, weight: u32) {
        let mut words = [GUARD; 128];
        words[64..70].copy_from_slice(&[first, end, 10, count, 2f32.to_bits(), weight]);
        write(&self.cb, &words);
    }

    fn bind_cb(&self, r: &Resource) {
        unsafe { heap::write_cbv(self.slot(3), Some((r.gpu_va + 256, 256))) };
    }

    fn destination_cb(&self) -> Resource {
        let r = Resource::new_committed_default(
            &ResourceDesc {
                Flags: 0,
                ..self.cb.desc
            },
            &HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            "GPU-written predicate",
        )
        .unwrap();
        self.bind_cb(&r);
        r
    }

    fn texture(&self, array: bool) {
        let (r, d) = if array {
            (&self.array, desc(&[42, 5, 0x1688, 0, 0, 1, 0, 2]))
        } else {
            (&self.one, desc(&[42, 4, 0x1688, 0, 0, 1]))
        };
        unsafe {
            heap::write_srv(self.slot(5), Some(r), Some(&d)).unwrap();
            heap::copy(self.slot(1), self.slot(5), 1);
        }
    }

    fn structured(&self, stride: u32) {
        let d = desc(&[0, 1, 0x1688, 0, 0, 0, 16 / stride, stride]);
        unsafe { heap::write_srv(self.slot(2), Some(&self.terms), Some(&d)).unwrap() };
    }

    fn output(&self, r: &Resource) {
        let d = desc(&[39, 1, 0, 0, 4, 0, 0, 0, 1]);
        unsafe { heap::write_uav(self.slot(4), Some(r), None, Some(&d)).unwrap() };
    }

    fn record(&self, indirect: bool) -> CommandList {
        self.record_with_copy(indirect, None)
    }

    fn record_with_copy(&self, indirect: bool, destination: Option<&Resource>) -> CommandList {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        if let Some(dst) = destination {
            l.copy_buffer(dst, 0, &self.cb, 0, self.cb.desc.Width)
                .unwrap();
        }
        for (r, i) in [(&self.one, 0), (&self.array, 0), (&self.array, 1)] {
            l.copy_texture_region(
                CopyLoc::Subresource(r, i),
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
        }
        l.barrier();
        l.set_compute_pipeline(self.pso.clone());
        l.set_descriptor_heaps(self.h.gpu_base, 0);
        l.compute_root.set_root_signature(self.rs.clone()).unwrap();
        for p in 0..2 {
            l.compute_root.set_table(p, self.h.gpu_base).unwrap();
        }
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

    fn expect(&self, q: &Queue, l: &CommandList, expected: [u32; 2]) {
        write(&self.out, &[GUARD; 4]);
        let slots = self.slots();
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(slots, self.slots());
        assert_eq!(
            read::<4>(&self.out),
            [expected[0], expected[1], GUARD, GUARD]
        );
        assert_eq!(read::<4>(&self.terms), [21, 31, 32, 42]);
    }
}

fn gpu_predicate(q: &Queue, f: &Fixture) {
    f.texture(false);
    let dst = f.destination_cb();
    let record = || f.record_with_copy(false, Some(&dst));
    // Every submission overwrites the last dispatch's predicate on the GPU.
    // The second and third executions must disagree with the old value.
    let l = record();
    f.params(0, 2, 0);
    f.expect(q, &l, [10, 11]);
    let l = record();
    f.params(0, 2, 1);
    write(&f.out, &[GUARD; 4]);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert!(q
        .take_submission_error()
        .unwrap()
        .contains("rejected active SRV"));
    assert_eq!(read::<4>(&f.out), [GUARD; 4]);
    let l = record();
    f.params(0, 2, 0);
    f.expect(q, &l, [10, 11]);
    f.bind_cb(&f.cb);
}

fn late(q: &Queue, f: &Fixture, first: u32, count: u32) {
    let original = buffer(&[0; 128]);
    f.bind_cb(&original);
    f.texture(true);
    f.structured(8);
    f.params(first, 2, u32::from(count == 0));
    let mut l = f.record(false);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut l, 0);
    // Both the CBV and the texture can be replaced after recording.
    f.bind_cb(&f.cb);
    f.texture(false);
    let slots = f.slots();
    write(&f.out, &[GUARD; 4]);
    let start = Fence::new(0).unwrap();
    let end = Fence::new(0).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    q.wait(&start, 1);
    let submitted = q.try_submit_prepared_with_native_fault(batch, move |e| {
        let _ = tx.send(e);
    });
    q.signal(&end, 1);
    f.params(first, 2, count);
    let words = read::<128>(&f.cb);
    start.signal_cpu(1);
    submitted.unwrap();
    assert!(end.wait_cpu(1, 30000));
    assert_eq!(slots, f.slots());
    assert_eq!(words, read::<128>(&f.cb));
    if count == 0 {
        assert!(rx.try_recv().is_err());
        assert_eq!(
            read::<4>(&f.out),
            [if first == 0 { 10 } else { GUARD }, 11, GUARD, GUARD]
        );
    } else {
        let e = rx
            .try_recv()
            .expect("a failed lane must fault before the guest fence");
        assert!(
            e.contains("rejected active SRV") && e.contains(&format!("{count:#010x}")),
            "{e}"
        );
        assert_eq!(read::<4>(&f.out), [GUARD; 4]);
    }
}

pub(super) fn run(q: &Queue) {
    bypass(q, true);
    independent::run(q);
    let f = Fixture::new();
    let Some(NativeBindings::Dxil(rows)) = &f.pso.shader.native_bindings else {
        panic!("expected DXIL")
    };
    let g = inactive::contract(rows).unwrap()[0];
    assert_eq!(g.predicate, inactive::Predicate::Zero);
    assert_eq!((g.offset, g.index, g.word), (8, 3, 3));
    assert_eq!(rows.iter().filter(|a| a.inactive.is_some()).count(), 2);
    gpu_predicate(q, &f);
    for first in [0, 1] {
        late(q, &f, first, 0);
        late(q, &f, first, 2);
    }
    late(q, &f, 1, 0x8000_0000);
    // No invocation reaches the predicate. The mismatched view has no use.
    f.params(2, 2, 1);
    f.expect(q, &f.record(false), [GUARD; 2]);
    f.params(0, 2, 0);
    f.texture(true);
    // One 12-byte element also has an extent indivisible by the declared
    // stride. The physical descriptor must still describe complete elements.
    for stride in [16, 12] {
        f.structured(stride);
        f.expect(q, &f.record(false), [10, 11]);
    }
    f.params(0, 2, 1);
    write(&f.out, &[GUARD; 4]);
    let l = f.record(false);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert!(q
        .take_submission_error()
        .unwrap()
        .contains("rejected active SRV"));
    assert_eq!(read::<4>(&f.out), [GUARD; 4]);

    // An inactive declaration still needs exact live provenance. Reject a
    // released backing, a null predicate and an alias with a writable view.
    f.structured(8);
    f.texture(false);
    f.params(0, 2, 0);
    let l = f.record(false);
    let retired = buffer(&[0; 128]);
    f.bind_cb(&retired);
    drop(retired);
    rejected(q, &l, "backing allocation generation is no longer live");
    unsafe { heap::write_cbv(f.slot(3), None) };
    rejected(q, &l, "requires a live, exact table CBV");
    unsafe { heap::write_cbv(f.slot(3), Some((f.cb.gpu_va + 256, 16))) };
    rejected(q, &l, "requires a live, exact table CBV");
    f.bind_cb(&f.cb);
    let alias = desc(&[39, 1, 64, 0, 4, 0, 0, 0, 1]);
    unsafe { heap::write_uav(f.slot(4), Some(&f.cb), None, Some(&alias)).unwrap() };
    rejected(q, &l, "overlap");
    f.output(&f.terms);
    rejected(q, &l, "overlap");
    // The alias failed after publication. A repaired retry runs the full
    // nonzero branch, reads both original inputs and uses no stale exclusion.
    f.output(&f.out);
    f.texture(true);
    f.params(0, 2, 2);
    f.expect(q, &l, [101, 102]);

    let l = f.record(true);
    f.texture(false);
    f.params(0, 2, 0);
    rejected(q, &l, "incompatible live view");
    f.texture(true);
    f.params(0, 2, 2);
    f.expect(q, &l, [101, 102]);
    eprintln!("verified conditional SRVs, executed CBV, ordered faults, repaired reuse and indirect refusal");
}

fn bypass(q: &Queue, native: bool) {
    let f = Fixture::with_shader(include_bytes!(
        "../../../dxil-metal/src/native_dxil/fixtures/inactive_bypass.dxil"
    ));
    // Lane zero writes and exits before the other lane tests count. Ordinary
    // matching views must keep both the skipped and the active paths.
    f.words(1, 2, 0, 0);
    f.expect(q, &f.record(false), [77, 11]);
    f.words(1, 2, 0, 1);
    f.expect(q, &f.record(false), [77, 11 + 9 + 31]);
    if !native {
        return;
    }

    let dst = f.destination_cb();
    let record = || f.record_with_copy(false, Some(&dst));
    let l = record();
    f.texture(false);
    f.structured(4);
    f.words(1, 2, 0, 0);
    f.expect(q, &l, [77, 11]);
    let l = record();
    f.words(1, 2, 0, 1);
    write(&f.out, &[GUARD; 4]);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    let error = q.take_submission_error().unwrap();
    assert!(
        error.contains("rejected active SRV") && error.contains("byte 20 was 0x00000001"),
        "{error}"
    );
    // No partial store by the bypassing lane on failure.
    assert_eq!(read::<4>(&f.out), [GUARD; 4]);
    f.words(1, 2, 0, 0);
    f.expect(q, &record(), [77, 11]);
    let l = f.record(true);
    rejected(q, &l, "incompatible live view");
}

#[test]
#[ignore = "focused physical check with PORT_SHADER_COMPILER=native or msc"]
fn physical_bypass() {
    let q = Queue::new(ListType::Direct, "divergent output").unwrap();
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    bypass(&q, native);
    if native {
        converters::assert_no_converters();
        let p = ShaderPipeline::global().unwrap();
        let s = p.stats();
        eprintln!(
            "namespace {} conversions {} disk hits {}",
            p.converter_fingerprint(),
            s.compiles,
            s.disk_hits
        );
        if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
            assert_eq!(s.compiles, 0);
            assert!(s.disk_hits > 0);
        }
    }
}
