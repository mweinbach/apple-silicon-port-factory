//! Both directories are filled from final writes. The actual selectors arrive
//! on the GPU after admission, including inside a divergent source loop.
use super::*;
use d3d12_metal::metal::cmdlist::Barrier;
use descriptor::resource_heap as tracked;
use dxil_metal::{native::NativeBindings, native_dxil::indexed};

#[path = "indexed_texture/indirect.rs"]
mod indirect;
#[path = "indexed_texture/ordinary.rs"]
mod ordinary;
#[path = "indexed_texture/placement.rs"]
mod placement;
#[path = "indexed_texture/reuse.rs"]
mod reuse;

const TILES: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_texture.dxil");
const MIXED: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_mixed.dxil");
const STEP: usize = size_of::<Entry>();
const BASE: usize = 7;
const COUNT: usize = 65;
const EXTRA: usize = BASE + COUNT + 1;
const EMPTY: [u32; 40] = [GUARD; 40];
type Jobs = [[u32; 4]; 8];
const JOBS: Jobs = [
    [u32::MAX; 4], // returned
    [0, 3, 32, 0], // A, explicit null, B
    [31, 2, 1, 2],
    [64, 1, 0, 0],
    [u32::MAX, 0, 0, 2], // skipped
    [32, 1, 0, 0],
    [64, 2, u32::MAX - 63, 2], // B then A
    [31, 1, 0, 0],
];

fn mip(level: u32) -> [u8; 40] {
    desc(&[2, 4, 0x1688, 0, level, 1])
}

fn null() -> [u8; 40] {
    desc(&[87, 4, 0x1688, 0, 0, 1])
}

fn raw(first: u32, count: u32) -> [u8; 40] {
    desc(&[39, 1, 0x1688, 0, first, 0, count, 0, 1])
}

struct Fixture {
    mixed: bool,
    rs: Arc<RootSignature>,
    pipeline: Arc<ComputePipeline>,
    heap: DescriptorHeap,
    alloc: CommandAllocator,
    upload: Resource,
    requests: Arc<Resource>,
    indirect: Resource,
    extra: Arc<Resource>,
    a: Arc<Resource>,
    b: Arc<Resource>,
    output: Arc<Resource>,
    image: Arc<Resource>,
}

impl Fixture {
    fn new(q: &Queue, native: bool, mixed: bool) -> Self {
        Self::with_shader(q, native, if mixed { MIXED } else { TILES })
    }

    fn with_shader(q: &Queue, native: bool, shader: &[u8]) -> Self {
        let mixed = shader == MIXED || shader == indirect::SHADER;
        let mut params = vec![
            Param::DescriptorTable(vec![
                range(Class::Srv, 2, 0, 1, 0),
                range(Class::Uav, 0, 0, 2, 1),
            ]),
            Param::DescriptorTable(vec![range(Class::Srv, 0, 3, COUNT as u32, 4)]),
            Param::DescriptorTable(vec![range(Class::Srv, 7, 4, 9, 0)]),
        ];
        if shader == indirect::SHADER {
            params.push(Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 2,
            });
        }
        let rs = signature(
            params,
            vec![StaticSampler {
                filter: 0,
                ..Default::default()
            }],
        );
        let pipeline =
            Arc::new(ComputePipeline::new(rs.clone(), shader, "indexed textures").unwrap());
        if native {
            assert_eq!(pipeline.shader.producer, ShaderProducer::NativeDxil);
            let Some(NativeBindings::Dxil(rows)) = &pipeline.shader.native_bindings else {
                panic!()
            };
            assert_eq!(
                indexed::texture_range(rows).unwrap().unwrap().count,
                Some(COUNT as u32)
            );
            assert_eq!(indexed::contract(rows).unwrap().unwrap().guarded_raw, mixed);
        } else {
            assert_eq!(pipeline.shader.producer, ShaderProducer::Msc);
        }
        // Descriptor tracking can keep Resource addresses for barrier accounting.
        // Allocate published resources before returning the fixture by value.
        let f = Self {
            mixed,
            rs,
            pipeline,
            heap: tracked::new((EXTRA + 9) as u32, true, "indexed textures").unwrap(),
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
            upload: buffer(&[0; 32]),
            requests: buffer(&[0; 32]).into(),
            indirect: buffer(&[1, 1, 1]),
            extra: buffer(&[17, 19]).into(),
            a: colors_resource(q, [11., 22.]).into(),
            b: colors_resource(q, [33., 44.]).into(),
            output: buffer(&EMPTY).into(),
            image: texture(2, 1, 2, resource_flags::ALLOW_UNORDERED_ACCESS).into(),
        };
        f.fixed(0);
        // A real compatible heap tail must never enlarge the declared table.
        for i in [0, 1, 31, COUNT] {
            f.srv(i, Some(&f.a), mip(1));
        }
        f.srv(3, None, null());
        f.srv(64, Some(&f.a), mip(1)); // replaced after recording
        if mixed {
            for (i, word) in [(0, 0), (2, 1)] {
                unsafe {
                    tracked::write_srv(
                        f.heap.cpu_base + (EXTRA + i) * STEP,
                        Some(&f.extra),
                        Some(&raw(word, 1)),
                    )
                    .unwrap()
                };
            }
        }
        f
    }

    fn fixed(&self, index: usize) {
        let base = self.heap.cpu_base + index * STEP;
        unsafe {
            tracked::write_srv(base, Some(&self.requests), Some(&raw(0, 32))).unwrap();
            tracked::write_uav(
                base + STEP,
                Some(&self.output),
                None,
                Some(&desc(&[39, 1, 4, 0, 32, 0, 0, 0, 1])),
            )
            .unwrap();
            tracked::write_uav(
                base + 2 * STEP,
                Some(&self.image),
                None,
                Some(&desc(&[2, 4, 0, 0])),
            )
            .unwrap();
        }
    }

    fn slot(&self, i: usize) -> usize {
        self.heap.cpu_base + (BASE + i) * STEP
    }

    fn srv(&self, i: usize, r: Option<&Resource>, d: [u8; 40]) {
        unsafe { tracked::write_srv(self.slot(i), r, Some(&d)).unwrap() };
    }

    fn begin(&self) -> CommandList {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        l.copy_buffer(&self.requests, 0, &self.upload, 0, 128)
            .unwrap();
        // Order the request copy without granting alias reuse to unrelated
        // placed textures in the same submission.
        l.barrier_list(&[Barrier::Transition(
            Arc::as_ptr(&self.requests) as usize,
            0x400, // COPY_DEST
            0x40,  // NON_PIXEL_SHADER_RESOURCE
        )]);
        l.set_compute_pipeline(self.pipeline.clone());
        l.set_descriptor_heaps(self.heap.gpu_base, 0);
        l.compute_root.set_root_signature(self.rs.clone()).unwrap();
        for (param, index) in [(0, 0), (1, 3), (2, EXTRA)] {
            l.compute_root
                .set_table(param, self.heap.gpu_base + (index * STEP) as u64)
                .unwrap();
        }
        l
    }

    fn record(&self, indirect: bool) -> CommandList {
        let mut l = self.begin();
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

    fn submit(&self, q: &Queue, list: CommandList, jobs: Jobs) -> Option<String> {
        self.submit_after(q, list, jobs, || {})
    }

    fn submit_after(
        &self,
        q: &Queue,
        mut list: CommandList,
        jobs: Jobs,
        late: impl FnOnce(),
    ) -> Option<String> {
        write(&self.output, &EMPTY);
        write(&self.upload, &[0; 32]);
        let mut batch = q.begin_prepare(0);
        q.prepare_list(&mut batch, &mut list, 0);
        let start = Fence::new(0).unwrap();
        let end = Fence::new(0).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        q.wait(&start, 1);
        let submitted = q.try_submit_prepared_with_native_fault(batch, move |e| {
            let _ = tx.send(e);
        });
        q.signal(&end, 1);
        write(&self.upload, jobs.as_flattened());
        late();
        start.signal_cpu(1);
        submitted.unwrap();
        assert!(end.wait_cpu(1, 30000));
        let fault = rx.try_recv().ok();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(read::<32>(&self.requests), jobs.as_flattened());
        fault
    }

    fn positive(&self, q: &Queue, null_query: bool) {
        let list = self.record(false);
        if null_query {
            self.srv(3, None, null());
        } else {
            self.srv(3, Some(&self.b), mip(1));
        }
        let stage = tracked::new(2, false, "late tiles").unwrap();
        unsafe {
            tracked::write_srv(stage.cpu_base, Some(&self.b), Some(&mip(1))).unwrap();
            tracked::write_srv(stage.cpu_base + STEP, None, Some(&null())).unwrap();
            tracked::copy(self.slot(64), stage.cpu_base, 1);
            tracked::copy(self.slot(32), stage.cpu_base + STEP, 1);
        }
        drop(stage);
        assert_eq!(self.submit(q, list, JOBS), None);
        // Sample reads red and alpha. Dimensions and Load read the second
        // texel of A (2+1+1+22), B (2+1+1+44), or the explicit null. One wave
        // on this device, in increasing local lane order.
        let mut values = [
            0,
            1 + 12 + 34 + 26,
            2 + 12,
            3 + 34 + 26,
            4,
            5 + 26,
            6 + 34 + 12,
            7 + 12 + 26,
        ];
        for (v, job) in values.iter_mut().zip(JOBS).skip(1) {
            if job[3] == 2 && !null_query {
                *v += 48;
            }
            if self.mixed {
                *v += if job[3] == 0 { 17 } else { 19 };
            }
        }
        let total: u32 = values.iter().sum();
        let mut expected = EMPTY;
        let mut prefix = 0;
        for (i, &v) in values.iter().enumerate().skip(1) {
            expected[4 + i * 4..8 + i * 4].copy_from_slice(&[v, total, prefix, i as u32]);
            prefix += v;
        }
        assert_eq!(read::<40>(&self.output), expected);
        let pixels = buffer(&[0; 128]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        l.copy_texture_region(
            CopyLoc::Footprint(&pixels, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(&self.image, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(
            read::<4>(&pixels),
            [total as f32, values[1] as f32, 0., 1.].map(f32::to_bits)
        );
        eprintln!(
            "indexed texture mixed={} matched 40 words and pixel [{total}, {}, 0, 1]",
            self.mixed, values[1]
        );
    }

    fn fault(&self, q: &Queue, job: [u32; 4], reason: &str) {
        let mut jobs = JOBS;
        jobs[7] = job;
        let e = self
            .submit(q, self.record(false), jobs)
            .expect("ordered indexed fault");
        assert!(e.contains(reason), "{e}");
        eprintln!("{e}");
        // The check precedes all source stores in this shader.
        assert_eq!(read::<40>(&self.output), EMPTY);
    }
}

pub(super) fn run(q: &Queue) {
    let f = Fixture::new(q, true, false);
    f.positive(q, false);
    f.positive(q, true);
    for (i, reason) in [
        (5, "no tracked compatible write"),
        (65, "outside the checked range"),
        (u32::MAX, "outside the checked range"),
    ] {
        f.fault(q, [i, 1, 0, 0], reason);
    }
    // Fail only the second loop iteration, or only the later query/load.
    f.fault(q, [31, 2, 3, 0], "texture SRV t34 space 3");
    f.fault(q, [0, 0, 0, 4], "texture SRV t5 space 3");
    indirect::plain(q, &f);
    for d in [
        desc(&[42, 4, 0x1688, 0, 0, 1]),      // uint
        desc(&[2, 5, 0x1688, 0, 0, 1, 0, 1]), // array
        desc(&[2, 4, 0x1688, 0, 0, 1, 0, 1.0f32.to_bits()]),
        raw(0, 1),
    ] {
        f.srv(5, None, d);
        f.fault(q, [5, 1, 0, 0], "not a texture view or compatible null");
    }
    f.srv(5, Some(&f.image), mip(0));
    f.fault(q, [5, 1, 0, 0], "overlapping texture access");
    f.srv(5, Some(&f.extra), raw(0, 1));
    f.fault(q, [5, 1, 0, 0], "invalid indexed texture encoding");
    unsafe { tracked::failed_view(f.slot(5), false) };
    f.fault(q, [5, 1, 0, 0], "descriptor creation failed");
    unsafe {
        tracked::write_uav(f.slot(5), Some(&f.image), None, Some(&desc(&[2, 4, 0, 0]))).unwrap()
    };
    f.fault(q, [5, 1, 0, 0], "not an SRV");
    // A valid earlier slot may share the very same write record. The
    // destination still needs all three words checked independently.
    unsafe { tracked::copy(f.slot(5), f.slot(0), 1) };
    put(&f.heap, BASE + 5, NULL);
    f.fault(q, [5, 1, 0, 0], "bytes disagree");
    unsafe { tracked::copy(f.slot(5), f.slot(3), 1) };
    for last in [7, 15, 23] {
        let mut damaged = NULL;
        damaged[last] = 1;
        put(&f.heap, BASE + 5, damaged);
        f.fault(
            q,
            [5, 1, 0, 0],
            "table slot 9: live descriptor bytes disagree",
        );
    }
    let retired = colors_resource(q, [99., 101.]);
    f.srv(5, Some(&retired), mip(1));
    retired.retire_native_access();
    f.fault(q, [5, 1, 0, 0], "released");
    // All invalid slots stay unusable, but cannot poison other selections.
    f.srv(6, Some(&f.image), mip(0));
    f.positive(q, true);
    let f = Fixture::new(q, true, true);
    f.positive(q, false);
    f.positive(q, true);
    f.fault(q, [5, 1, 0, 0], "texture SRV t5");
    f.srv(5, None, null());
    f.fault(q, [0, 0, 0, 4], "raw SRV t11");
    indirect::run(q, true);
    placement::run(q);
    reuse::run(q);
    ordinary::run(q);
}

#[test]
#[ignore = "focused physical check with PORT_SHADER_COMPILER=native or msc"]
fn physical() {
    let q = Queue::new(ListType::Direct, "indexed texture checks").unwrap();
    if env::var("PORT_SHADER_COMPILER").as_deref() == Ok("msc") {
        // MSC 4.0.1 returned three extra units per null query/Load pair.
        // Cross-check bound queries and null samples. Native also checks
        // the required all-zero unbound resinfo result independently.
        for mixed in [false, true] {
            Fixture::new(&q, false, mixed).positive(&q, false);
        }
        indirect::run(&q, false);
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
            assert!(stats.disk_hits >= 4);
        }
    }
}
