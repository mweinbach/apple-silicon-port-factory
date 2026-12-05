//! Compare an ordinary cube, a privately projected one-cube array, and the
//! same array as seen by a second root parameter, against decoded BC6H.
use super::*;
use descriptor::resource_heap as tracked;

const SHADER: &[u8] = include_bytes!("../fixtures/single_cube.cs.dxil");
const CUBE: &[u32] = &[95, 9, 0x1688, 0, 0, 6];
const ARRAY: &[u32] = &[95, 10, 0x1688, 0, 0, 6, 0, 1];
const SHIFTED: &[u32] = &[95, 10, 0x1a0a, 0, 1, u32::MAX, 6, 1];
const WORDS: usize = 6 * 6 * 8 + 2;

fn endpoints(i: u32) -> [u32; 3] {
    [400 + i, 480 + i, 560 + i]
}

fn expected(i: u32, bgr: bool) -> [u32; 4] {
    // BC6H unsigned, 10-bit interior endpoints, weight zero. Finish the
    // unsigned unquantization and widen these positive normal half values.
    let [r, g, b] = endpoints(i).map(|v| {
        let half = ((v * 64 + 32) * 31) >> 6;
        (half + (112 << 10)) << 13
    });
    if bgr {
        [b, g, r, 1f32.to_bits()]
    } else {
        [r, g, b, 1f32.to_bits()]
    }
}

fn image(q: &Queue) -> Resource {
    let r = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 32,
            Height: 32,
            DepthOrArraySize: 12,
            MipLevels: 6,
            SampleCount: 1,
            Format: 95,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "two BC6H cubes",
    )
    .unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    let mut data = vec![];
    for i in 0..72 {
        // Mode 11, endpoint 0 RGB, zero second endpoint and indices.
        let [r, g, b] = endpoints(i).map(u64::from);
        let bits = 3 | (r << 5) | (g << 15) | (b << 25);
        data.extend([bits as u32, (bits >> 32) as u32, 0, 0].repeat(2048 / 16));
    }
    let upload = buffer(&data);
    for i in 0..72 {
        let size = 32 >> (i % 6);
        let fp = PlacedFootprint {
            offset: u64::from(i) * 2048,
            format: 95,
            ..footprint(size, size)
        };
        l.copy_texture_region(
            CopyLoc::Subresource(&r, i),
            [0; 3],
            CopyLoc::Footprint(&upload, fp),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    submit(q, &l);
    r
}

fn submit(q: &Queue, l: &CommandList) {
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

pub(super) fn run(q: &Queue, native: bool) {
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 1,
            },
            Param::DescriptorTable(vec![
                range(Class::Srv, 0, 1, 1, 1),
                range(Class::Uav, 0, 0, 1, 4),
            ]),
            Param::DescriptorTable(vec![range(Class::Srv, 1, 1, 1, 0)]),
        ],
        vec![StaticSampler {
            filter: 0,
            address_u: 3,
            address_v: 3,
            address_w: 3,
            ..Default::default()
        }],
    );
    let pso = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "cube and array").unwrap());
    assert_eq!(pso.shader.producer == ShaderProducer::NativeDxil, native);
    let texture = image(q);
    let out = buffer(&[GUARD; WORDS]);
    let heap = tracked::new(5, true, "volatile cube and output").unwrap();
    let cpu = tracked::new(1, false, "copied source").unwrap();
    let srv = |i: usize, words: &[u32]| unsafe {
        tracked::write_srv(cpu.cpu_base, Some(&texture), Some(&desc(words))).unwrap();
        tracked::copy(heap.cpu_base + 24 * i, cpu.cpu_base, 1);
    };
    srv(0, ARRAY);
    srv(1, CUBE);
    unsafe {
        tracked::write_uav(
            heap.cpu_base + 4 * 24,
            Some(&out),
            None,
            Some(&desc(&[39, 1, 1, 0, (WORDS - 2) as u32, 0, 0, 0, 1])),
        )
        .unwrap()
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |same_slot: bool| {
        write(&out, &[GUARD; WORDS]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_compute_pipeline(pso.clone());
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.compute_root.set_root_signature(rs.clone()).unwrap();
        l.compute_root.set_constants(0, 0, &[6]).unwrap();
        l.compute_root.set_table(1, heap.gpu_base).unwrap();
        l.compute_root
            .set_table(2, heap.gpu_base + if same_slot { 24 } else { 0 })
            .unwrap();
        l.dispatch(1, 6, 1).unwrap();
        l.close().unwrap();
        l
    };
    let check = |l: &CommandList, shifted: bool| {
        let slots = || unsafe { (heap.cpu_base as *const [Entry; 5]).read_unaligned() };
        let before = slots();
        submit(q, l);
        assert_eq!(slots(), before, "guest descriptors changed");
        let result = read::<WORDS>(&out);
        assert_eq!((result[0], result[WORDS - 1]), (GUARD, GUARD));
        for mip in 0..6 {
            for face in 0..6 {
                let i = if shifted {
                    6 * (6 + face) + (1 + mip).min(5)
                } else {
                    6 * face + mip
                };
                let want = expected(i, shifted);
                let start = 1 + (mip * 6 + face) as usize * 8;
                assert_eq!(
                    result[start..start + 4],
                    want,
                    "cube face {face}, level {mip}"
                );
                assert_eq!(
                    result[start + 4..start + 8],
                    want,
                    "array face {face}, level {mip}"
                );
            }
        }
    };
    // This pair uses the declared D3D dimensions on both producers.
    check(&record(false), false);
    if !native {
        return;
    }
    let l = record(true);
    srv(1, ARRAY);
    check(&l, false);
    let l = record(true);
    srv(1, SHIFTED);
    check(&l, true);

    let l = record(false);
    for wrong in [
        &[95, 10, 0x1688, 0, 0, 6, 0, 2][..], // two cubes
        &[95, 5, 0x1688, 0, 0, 6, 0, 6],      // six unrelated slices
    ] {
        srv(1, wrong);
        rejected(q, &l, "incompatible live view");
    }
    srv(1, ARRAY);
    // Identical Metal bytes without an exact tracked D3D write are insufficient.
    descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
    rejected(q, &l, "incompatible live view");
    srv(1, SHIFTED);
    assert!(q
        .try_submit(&[&l.cb, &l.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<WORDS>(&out), [GUARD; WORDS]);
    // A rejected batch may already have populated the private table. A
    // retry with an ordinary cube must see the current volatile binding.
    srv(1, CUBE);
    check(&l, false);
}

#[test]
#[ignore = "focused physical check with PORT_SHADER_COMPILER=native or msc"]
fn physical() {
    let q = Queue::new(ListType::Direct, "cube checks").unwrap();
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    run(&q, native);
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
