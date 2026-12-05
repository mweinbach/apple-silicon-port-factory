//! The GPU chooses the absolute heap slot after final admission. Keep the
//! ordinary table at a different base and allow the whole recorded list,
//! descriptor heaps and input views to die behind a queue wait.
use super::*;
use d3d12_metal::metal::cmdlist::Barrier;
use descriptor::{resource_heap as tracked, sampler_heap as samplers};
use dxil_metal::{native::NativeBindings, native_dxil::indexed, root_signature::flags};

#[path = "indexed_volume/controls.rs"]
mod controls;

const UNIFORM: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_volume.dxil");
const VARYING: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_volume_more.dxil");
const N: u32 = 65;
const TABLE: u32 = 8;
const STEP: usize = size_of::<Entry>();
const EMPTY: [u32; 24] = [GUARD; 24];
const BAD: u32 = u32::MAX;
type Jobs = [[u32; 4]; 4];
const OFF: Jobs = [[0; 4], [BAD; 4], [BAD; 4], [BAD; 4]];
const CENTER: [f32; 4] = [2., 4., 8., 24.];
const SWAPPED: [f32; 4] = [4., 2., 8., 24.];

fn only(i: u32) -> Jobs {
    [[1; 4], [i; 4], [BAD; 4], [BAD; 4]]
}

fn expected(values: [[f32; 4]; 4]) -> [u32; 24] {
    let mut out = EMPTY;
    out[4..20].copy_from_slice(values.map(|v| v.map(f32::to_bits)).as_flattened());
    out
}

fn root_signature(extra: bool) -> Arc<RootSignature> {
    let mut params = vec![
        Param::DescriptorTable(vec![
            range(Class::Cbv, 0, 0, 1, 0),
            range(Class::Uav, 0, 0, 2, 1),
        ]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 1, 0)]),
    ];
    if extra {
        params.push(root(RootDescriptorKind::Cbv, 9));
    }
    let rs = signature(params, vec![]);
    RootSignature::new_deferred(RootSignatureDesc {
        flags: flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
        ..rs.desc().clone()
    })
}

fn volume_desc(format: u32) -> ResourceDesc {
    ResourceDesc {
        Dimension: dim::TEXTURE3D,
        Width: 4,
        Height: 4,
        DepthOrArraySize: 4,
        MipLevels: 2,
        SampleCount: 1,
        Format: format,
        Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn volume(format: u32) -> Arc<Resource> {
    Resource::new_committed_default(
        &volume_desc(format),
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "direct volume",
    )
    .unwrap()
    .into()
}

fn mip(mapping: u32) -> [u8; 40] {
    desc(&[10, 8, mapping, 0, 1, 1])
}

// Mip one is a 2x2x2 volume. Half endpoints (1,3), (2,6), (4,12)
// and (16,32) exercise all three spatial axes and the channel mapping.
fn fill(q: &Queue, image: &Resource) {
    let mut words = [0; 256];
    for z in 0..2 {
        for y in 0..2 {
            for x in 0..2 {
                let i = 64 * (2 * z + y) + 2 * x;
                words[i] = [0x3c00, 0x4200][x] | [0x4000, 0x4600][y] << 16;
                words[i + 1] = [0x4400, 0x4a00][z] | [0x4c00, 0x5000][x ^ y ^ z] << 16;
            }
        }
    }
    let src = buffer(&words);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    let src = CopyLoc::Footprint(
        &src,
        PlacedFootprint {
            format: 10,
            depth: 2,
            ..footprint(2, 2)
        },
    );
    l.copy_texture_region(CopyLoc::Subresource(image, 1), [0; 3], src, None)
        .unwrap();
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

struct Fixture {
    alloc: CommandAllocator,
    pso: Arc<ComputePipeline>,
    heap: DescriptorHeap,
    samplers: DescriptorHeap,
    upload: Arc<Resource>,
    cb: Arc<Resource>,
    output: Arc<Resource>,
    a: Arc<Resource>,
    target: Arc<Resource>,
}

impl Fixture {
    fn new(q: &Queue, code: &[u8]) -> Self {
        let pso = ComputePipeline::new(root_signature(false), code, "direct volume").unwrap();
        assert_eq!(pso.shader.producer, ShaderProducer::NativeDxil);
        let Some(NativeBindings::Dxil(rows)) = &pso.shader.native_bindings else {
            panic!()
        };
        let a = indexed::texture_range(rows).unwrap().unwrap();
        assert!(a.guarded_heap() && a.count.is_none());
        let f = Self {
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
            pso: Arc::new(pso),
            heap: tracked::new(N, true, "direct heap").unwrap(),
            samplers: samplers::new(1, true, "volume sampler").unwrap(),
            upload: buffer(&[0; 64]).into(),
            cb: buffer(&[BAD; 64]).into(),
            output: buffer(&EMPTY).into(),
            a: volume(10),
            target: volume(10),
        };
        fill(q, &f.a);
        f.fixed();
        f.sampler(0x15);
        f.srv(0, Some(&f.a), mip(0x1688));
        f.srv(31, Some(&f.a), mip(0x1688));
        f.srv(32, None, mip(0x1688));
        f.srv(64, Some(&f.a), mip(0x1688));
        f
    }

    fn addr(&self, i: u32) -> usize {
        assert!(i < N);
        self.heap.cpu_base + i as usize * STEP
    }

    fn entry(&self, i: u32) -> Entry {
        unsafe { (self.addr(i) as *const Entry).read_unaligned() }
    }

    fn fixed(&self) {
        self.buffers(TABLE, &self.cb, &self.output);
        self.uav(TABLE, &self.target, 0);
    }

    fn buffers(&self, base: u32, cb: &Resource, output: &Resource) {
        unsafe {
            tracked::write_cbv(self.addr(base), Some((cb.gpu_va, 256)));
            tracked::write_uav(
                self.addr(base + 1),
                Some(output),
                None,
                Some(&desc(&[3, 1, 1, 0, 4, 0, 0])),
            )
            .unwrap();
        }
    }

    fn uav(&self, base: u32, r: &Resource, level: u32) {
        unsafe {
            tracked::write_uav(
                self.addr(base + 2),
                Some(r),
                None,
                Some(&desc(&[10, 8, level, 0, BAD])),
            )
            .unwrap();
        }
    }

    fn srv(&self, i: u32, r: Option<&Resource>, d: [u8; 40]) {
        unsafe { tracked::write_srv(self.addr(i), r, Some(&d)).unwrap() }
    }

    fn sampler(&self, filter: u32) {
        let s = views::SamplerDesc {
            filter,
            address: [3; 3],
            max_anisotropy: 1,
            comparison: 1,
            max_lod: f32::MAX,
            ..Default::default()
        };
        unsafe { samplers::write(self.samplers.cpu_base, &s).unwrap() }
    }

    fn begin(&self) -> CommandList {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        l.copy_buffer(&self.cb, 0, &self.upload, 0, 64).unwrap();
        l.barrier_list(&[Barrier::Transition(
            Arc::as_ptr(&self.cb) as usize,
            0x400,
            1,
        )]);
        l.set_compute_pipeline(self.pso.clone());
        l.set_descriptor_heaps(self.heap.gpu_base, self.samplers.gpu_base);
        l.compute_root
            .set_root_signature(self.pso.rs.clone())
            .unwrap();
        l.compute_root
            .set_table(0, self.heap.gpu_base + (TABLE as usize * STEP) as u64)
            .unwrap();
        l.compute_root.set_table(1, self.samplers.gpu_base).unwrap();
        l
    }

    fn record(&self) -> CommandList {
        let mut l = self.begin();
        l.dispatch(1, 1, 1).unwrap();
        l.close().unwrap();
        l
    }

    fn check(&self, q: &Queue, l: CommandList, jobs: Jobs, want: [u32; 24], fault: Option<&str>) {
        write(&self.output, &EMPTY);
        let report = submit(q, l, || write(&self.upload, jobs.as_flattened()));
        match fault {
            Some(reason) => assert!(
                report.as_ref().is_some_and(|e| e.contains(reason)),
                "{report:?}"
            ),
            None => assert_eq!(report, None),
        }
        assert_eq!(read::<16>(&self.cb), jobs.as_flattened());
        assert_eq!(read::<24>(&self.output), want);
    }
}

fn submit(q: &Queue, mut l: CommandList, late: impl FnOnce()) -> Option<String> {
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
    drop(l);
    late();
    start.signal_cpu(1);
    submitted.unwrap();
    assert!(end.wait_cpu(1, 30000));
    let report = rx.try_recv().ok();
    q.wait_idle();
    assert!(
        rx.try_recv().is_err(),
        "fault delivered after the dependent fence"
    );
    assert_eq!(q.take_submission_error(), None);
    report
}

fn late_selection(q: &Queue) {
    for bad in [false, true] {
        let f = Fixture::new(q, UNIFORM);
        let l = f.record();
        let src = tracked::new(1, false, "late volume").unwrap();
        unsafe {
            tracked::write_srv(src.cpu_base, Some(&f.a), Some(&mip(0x1681))).unwrap();
            tracked::copy(f.addr(64), src.cpu_base, 1);
        }
        drop(src);
        let (upload, output) = (f.upload.clone(), f.output.clone());
        let jobs = [[7; 4], [31; 4], [32; 4], [if bad { 63 } else { 64 }; 4]];
        let report = submit(q, l, || {
            write(&upload, jobs.as_flattened());
            drop(f);
        });
        if bad {
            assert!(report.unwrap().contains("heap slot 63"));
            assert_eq!(read::<24>(&output), EMPTY);
        } else {
            assert_eq!(report, None);
            assert_eq!(read::<24>(&output), expected([[6., 6., 16., 48.]; 4]));
        }
    }
}

fn varying(q: &Queue) {
    let f = Fixture::new(q, VARYING);
    let l = f.record();
    f.srv(64, Some(&f.a), mip(0x1681));
    // A compatible null for both GetDimensions and Load contributes zero.
    // The other handle can still select either live mapping in this wave.
    let null_queries = [[1; 4], [31, 64, 32, 32], [BAD; 4], [BAD; 4]];
    f.check(
        q,
        f.record(),
        null_queries,
        expected([CENTER, SWAPPED, [0.; 4], [0.; 4]]),
        None,
    );
    // Each active iteration contributes dimensions (2,2,2,1) and
    // texel (0,0,1) = (1,2,12,32) in addition to its own sample.
    let mut jobs = [[5, 1, 4, 0], [31, 64, BAD, 0], [BAD; 4], [32, BAD, 64, 0]];
    f.check(
        q,
        l,
        jobs,
        expected([
            [8., 12., 36., 90.],
            [7., 6., 22., 57.],
            [7., 6., 22., 57.],
            [0.; 4],
        ]),
        None,
    );
    // Only lane 2 selects the bad sample. Lane 0 still takes the explicit
    // null. Independently fault the dimensions/load operand afterwards.
    jobs[3][2] = BAD;
    let mut want = expected([[8., 12., 36., 90.], [7., 6., 22., 57.], [0.; 4], [0.; 4]]);
    want[12..16].fill(GUARD);
    f.check(q, f.record(), jobs, want, Some("heap slot 4294967295"));
    jobs[3][2] = 64;
    jobs[3][3] = 65;
    want[4..8].fill(GUARD);
    f.check(q, f.record(), jobs, want, Some("heap slot 65"));
}

#[test]
fn final_heap_and_cache() {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        cache_children("indexed_volume::final_heap_and_cache");
        return;
    };
    portable::activate();
    let q = Queue::new(ListType::Direct, "direct heap checks").unwrap();
    late_selection(&q);
    varying(&q);
    controls::run(&q);
    q.wait_idle();
    let p = ShaderPipeline::global().unwrap();
    let replay = env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only";
    if replay {
        let error = ComputePipeline::new(root_signature(true), UNIFORM, "absent recipe")
            .err()
            .unwrap();
        assert!(error.contains("cache miss"), "{error}");
    }
    converters::assert_no_converters();
    let stats = p.stats();
    eprintln!(
        "{} conversions {} disk hits {} replay {replay}",
        p.converter_fingerprint(),
        stats.compiles,
        stats.disk_hits
    );
    if replay {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits >= 2);
    } else {
        assert!(stats.compiles >= 2);
        let file = std::path::PathBuf::from(file);
        portable::utility(file.parent().unwrap());
        fs::write(file, p.converter_fingerprint()).unwrap();
    }
}
