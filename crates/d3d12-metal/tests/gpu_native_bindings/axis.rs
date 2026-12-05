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
            h: heap::new(7, true, "axis table").unwrap(),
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
        unsafe {
            heap::write_srv(
                self.addr(6),
                Some(r),
                Some(&desc(&[42, 1, 0x1688, 0, 0, 0, 16])),
            )
            .unwrap();
            heap::copy(self.addr(n), self.addr(6), 1);
        }
    }
    fn record(&self, z: u32, t3: usize) -> CommandList {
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
        if z == 0 {
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            l.execute_indirect(&layout, 1, self.indirect.gpu_va, None, None)
                .unwrap();
        } else {
            l.dispatch(1, 1, z).unwrap();
        }
        l.close().unwrap();
        l
    }
    fn expect(&self, q: &Queue, l: &CommandList, expected: &[u32]) {
        write(&self.out, &[GUARD; 16]);
        let slots = || unsafe { (self.h.cpu_base as *const [Entry; 7]).read_unaligned() };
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
    f.image(1);
    rejected(q, &larger, "explicit null");
    f.image(4);
    f.expect(q, &larger, &[419, 433, 430, 444, 419, 433, 419, 433]);
    rejected(
        q,
        &f.record(3, 3),
        "required texture SRV contains a buffer address",
    );
    rejected(
        q,
        &f.record(0, 3),
        "required texture SRV contains a buffer address",
    );
    rejected(
        q,
        &f.record(1, 2),
        "required texture SRV contains a buffer address",
    );
    // A live writable overlap still conflicts, including in a group whose
    // only apparent buffer operand is the UAV.
    let retry = f.record(1, 3);
    f.typed(2, &f.out);
    rejected(q, &retry, "overlap");
    let stale = Box::new(buffer(&[29; 16]));
    f.typed(2, &stale);
    drop(stale);
    rejected(q, &retry, "Srv2");
    f.typed(2, &f.typed);
    let original = unsafe { (f.addr(2) as *const Entry).read_unaligned() };
    let mut altered = original;
    altered[16] ^= 1;
    put(&f.h, 2, altered);
    rejected(q, &retry, "bytes disagree");
    // A new exact write repairs the same closed list.
    f.typed(2, &f.typed);
    f.expect(q, &retry, &one);
    f.image(2);
    f.expect(
        q,
        &f.record(3, 3),
        &[419, 433, 430, 444, 419, 433, 419, 433, 419, 433, 419, 433],
    );
    unsafe { heap::write_srv(f.addr(1), None, Some(&desc(&[42, 4, 0x1688, 0, 0, 1]))).unwrap() };
    f.expect(
        q,
        &f.record(2, 3),
        &[419, 433, 430, 444, 419, 433, 402, 402],
    );
}

#[test]
fn dispatch_axis_submission() {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        return cache_children("axis::dispatch_axis_submission");
    };
    portable::activate();
    let q = Queue::new(ListType::Direct, "dispatch axis").unwrap();
    run(&q);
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

#[path = "axis/replay.rs"]
mod replay;
